import Foundation

/// The engine's restart policy (prd/engine-protocol.md, "The process"):
/// after an unexpected exit, wait 1, 2, 5, 10 and then 30 seconds. A run
/// of at least 60 seconds starts the sequence again.
public struct RestartBackoff: Equatable, Sendable {
    public static let delays: [TimeInterval] = [1, 2, 5, 10, 30]
    public static let resetUptime: TimeInterval = 60

    /// Exits since the last long enough run.
    public private(set) var failures = 0

    public init() {}

    /// The wait after the given number of exits in a row, counted from 1.
    public static func delay(afterFailures failures: Int) -> TimeInterval {
        let index = min(max(failures, 1), delays.count) - 1
        return delays[index]
    }

    /// Records an exit after a run of `uptime` seconds and returns how long
    /// to wait before the next start.
    public mutating func nextDelay(uptime: TimeInterval) -> TimeInterval {
        if uptime >= Self.resetUptime {
            failures = 0
        }
        failures += 1
        return Self.delay(afterFailures: failures)
    }
}

/// Where the engine binary is.
public enum EngineLocator {
    /// Points at a development build of `bookworm`.
    public static let environmentKey = "BOOKWORM_ENGINE"
    /// The binary's name inside the app bundle (Contents/MacOS).
    public static let executableName = "bookworm"

    /// `BOOKWORM_ENGINE` when set, otherwise the bundle's auxiliary
    /// executable. Nil when the chosen file is missing or not executable.
    /// A set but wrong `BOOKWORM_ENGINE` does not fall back to the bundle,
    /// so a developer sees the mistake.
    public static func locate(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        bundledExecutable: () -> URL? = { Bundle.main.url(forAuxiliaryExecutable: EngineLocator.executableName) },
        isExecutable: (String) -> Bool = { FileManager.default.isExecutableFile(atPath: $0) }
    ) -> URL? {
        if let path = environment[environmentKey], !path.isEmpty {
            return isExecutable(path) ? URL(fileURLWithPath: path) : nil
        }
        if let url = bundledExecutable(), isExecutable(url.path) {
            return url
        }
        return nil
    }
}

/// What the app knows about its engine.
public enum EngineState: Equatable, Sendable {
    /// Not started yet.
    case idle
    /// Started, waiting for `ready`.
    case starting
    /// Sent `ready`.
    case running
    /// Exited unexpectedly, or failed to start; starts again after `delay`.
    /// `exitCode` is nil when it could not be started at all.
    case restarting(delay: TimeInterval, exitCode: Int32?)
    /// No engine binary was found.
    case missing
    /// Stopped on purpose, as when the app quits.
    case stopped
}

/// Runs something on the main actor after a delay. Tests fire it by hand.
@MainActor
public protocol EngineTimer: AnyObject {
    func schedule(after delay: TimeInterval, _ action: @escaping @MainActor @Sendable () -> Void)
}

/// The timer the app uses: the main dispatch queue.
@MainActor
public final class DispatchEngineTimer: EngineTimer {
    public init() {}

    public func schedule(after delay: TimeInterval, _ action: @escaping @MainActor @Sendable () -> Void) {
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
            MainActor.assumeIsolated {
                action()
            }
        }
    }
}

/// Keeps one engine running: starts it, restarts it after an unexpected
/// exit as `RestartBackoff` says, and shuts it down when the app quits.
@MainActor
public final class EngineSupervisor {
    public typealias TransportFactory = @MainActor (URL) -> any EngineTransport

    public private(set) var state: EngineState = .idle {
        didSet {
            if state != oldValue {
                onStateChange?(state)
            }
        }
    }

    /// The binary in use, or nil when it is missing.
    public private(set) var engineURL: URL?
    /// True once `shutdown()` has begun.
    public private(set) var isStopping = false

    public var onStateChange: (@MainActor (EngineState) -> Void)?
    public var onEvent: (@MainActor (EngineEvent) -> Void)?
    public var onLog: (@MainActor (String) -> Void)?
    /// The engine exited, on purpose or not. Calls waiting on it have
    /// already failed.
    public var onExit: (@MainActor (Int32) -> Void)?

    private let locate: @MainActor () -> URL?
    private let makeTransport: TransportFactory
    private let timer: any EngineTimer
    private let now: @MainActor () -> Date
    private var connection: EngineConnection?
    private var backoff = RestartBackoff()
    private var launchedAt: Date?
    /// Counts launches, so that callbacks from an old engine are ignored.
    private var generation = 0
    private var exitWaiters: [CheckedContinuation<Void, Never>] = []

    public init(
        locate: @escaping @MainActor () -> URL?,
        makeTransport: @escaping TransportFactory,
        timer: any EngineTimer,
        now: @escaping @MainActor () -> Date = { Date() }
    ) {
        self.locate = locate
        self.makeTransport = makeTransport
        self.timer = timer
        self.now = now
    }

    /// The supervisor the app uses: the located binary, run as a process.
    public static func live() -> EngineSupervisor {
        EngineSupervisor(
            locate: { EngineLocator.locate() },
            makeTransport: { url in ProcessEngineTransport(executableURL: url) },
            timer: DispatchEngineTimer())
    }

    /// Starts the engine, unless one is running or about to start again.
    /// After `missing` or `stopped` it looks for the binary again.
    public func start() {
        switch state {
        case .idle, .missing, .stopped:
            isStopping = false
            backoff = RestartBackoff()
            launch()
        case .starting, .running, .restarting:
            return
        }
    }

    public func call(_ method: String, params: JSONValue? = nil) async throws -> JSONValue {
        guard let connection else {
            throw EngineClientError.notRunning
        }
        return try await connection.call(method, params: params)
    }

    public func call<T: Decodable>(_ method: String, params: JSONValue? = nil, as type: T.Type) async throws -> T {
        guard let connection else {
            throw EngineClientError.notRunning
        }
        return try await connection.call(method, params: params, as: type)
    }

    /// Sends `shutdown`, closes the engine's input and waits for it to exit.
    /// After `timeout` seconds it terminates the engine and stops waiting.
    public func shutdown(timeout: TimeInterval = 5) async {
        isStopping = true
        guard let connection else {
            if state != .missing {
                state = .stopped
            }
            return
        }
        try? connection.notify("shutdown")
        connection.closeInput()
        // A transport may report the exit at once.
        guard self.connection != nil else {
            return
        }
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            exitWaiters.append(continuation)
            timer.schedule(after: timeout) { [weak self] in
                self?.stopWaiting()
            }
        }
    }

    private func launch() {
        generation += 1
        let thisLaunch = generation
        guard let url = locate() else {
            engineURL = nil
            state = .missing
            return
        }
        engineURL = url
        let connection = EngineConnection(transport: makeTransport(url))
        connection.onEvent = { [weak self] event in
            guard let self, self.generation == thisLaunch else { return }
            self.received(event)
        }
        connection.onLog = { [weak self] line in
            self?.onLog?(line)
        }
        connection.onExit = { [weak self] status in
            guard let self, self.generation == thisLaunch else { return }
            self.exited(status: status)
        }
        self.connection = connection
        launchedAt = now()
        state = .starting
        do {
            try connection.start()
        } catch {
            self.connection = nil
            onLog?("Could not start the engine at \(url.path): \(error.localizedDescription)")
            scheduleRestart(uptime: 0, exitCode: nil)
        }
    }

    private func received(_ event: EngineEvent) {
        if case .ready = event, state == .starting {
            state = .running
        }
        onEvent?(event)
    }

    private func exited(status: Int32) {
        connection = nil
        let uptime = launchedAt.map { now().timeIntervalSince($0) } ?? 0
        launchedAt = nil
        onExit?(status)
        if isStopping {
            state = .stopped
            resumeExitWaiters()
        } else {
            scheduleRestart(uptime: uptime, exitCode: status)
        }
    }

    private func scheduleRestart(uptime: TimeInterval, exitCode: Int32?) {
        let delay = backoff.nextDelay(uptime: uptime)
        state = .restarting(delay: delay, exitCode: exitCode)
        let thisLaunch = generation
        timer.schedule(after: delay) { [weak self] in
            guard let self, self.generation == thisLaunch, !self.isStopping else { return }
            self.launch()
        }
    }

    /// The shutdown timeout ran out: terminate the engine and stop waiting.
    private func stopWaiting() {
        guard !exitWaiters.isEmpty else { return }
        connection?.terminate()
        state = .stopped
        resumeExitWaiters()
    }

    private func resumeExitWaiters() {
        let waiters = exitWaiters
        exitWaiters = []
        for waiter in waiters {
            waiter.resume()
        }
    }
}
