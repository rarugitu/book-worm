import Foundation
import XCTest

@testable import AgentKit

/// An engine in memory: records what the app sends and plays the engine's
/// lines and exit on demand.
@MainActor
final class FakeEngineTransport: EngineTransport {
    var onLine: (@MainActor (String) -> Void)?
    var onLog: (@MainActor (String) -> Void)?
    var onExit: (@MainActor (Int32) -> Void)?

    /// Thrown by `start()` when set.
    var startError: Error?
    /// When true, closing the input makes the engine exit with 0 at once.
    var exitsWhenInputCloses = false

    private(set) var started = false
    private(set) var inputClosed = false
    private(set) var terminated = false
    private(set) var exited = false
    private(set) var sent: [String] = []

    func start() throws {
        if let startError {
            throw startError
        }
        started = true
    }

    func send(_ line: String) throws {
        guard started, !inputClosed, !exited else {
            throw EngineClientError.notRunning
        }
        sent.append(line)
    }

    func closeInput() {
        inputClosed = true
        if exitsWhenInputCloses {
            exit(status: 0)
        }
    }

    func terminate() {
        terminated = true
    }

    /// Plays one line on the engine's standard output.
    func emit(_ line: String) {
        onLine?(line)
    }

    /// Plays a line on the engine's standard error.
    func log(_ line: String) {
        onLog?(line)
    }

    func exit(status: Int32) {
        guard !exited else { return }
        exited = true
        onExit?(status)
    }

    /// The request at `index`, parsed.
    func request(_ index: Int) throws -> JSONValue {
        guard sent.indices.contains(index) else {
            throw EngineClientError.invalidMessage("no request \(index)")
        }
        return try JSONDecoder().decode(JSONValue.self, from: Data(sent[index].utf8))
    }

    /// Methods of all requests so far, in order.
    var methods: [String] {
        sent.indices.compactMap { try? self.request($0)["method"]?.stringValue }
    }

    /// Replies to the latest request with this method.
    func reply(to method: String, result: String) throws {
        let id = try latestID(of: method)
        emit(#"{"id":"\#(id)","result":\#(result)}"#)
    }

    /// Sends an error reply to the latest request with this method.
    func fail(_ method: String, code: String, message: String) throws {
        let id = try latestID(of: method)
        emit(#"{"id":"\#(id)","error":{"code":"\#(code)","message":"\#(message)"}}"#)
    }

    private func latestID(of method: String) throws -> String {
        for index in sent.indices.reversed() {
            let parsed = try self.request(index)
            if parsed["method"]?.stringValue == method, let id = parsed["id"]?.stringValue {
                return id
            }
        }
        throw EngineClientError.invalidMessage("no \(method) request")
    }
}

/// A timer that runs nothing until a test fires it.
@MainActor
final class ManualTimer: EngineTimer {
    /// Every delay asked for, fired or not.
    private(set) var delays: [TimeInterval] = []
    private var actions: [@MainActor @Sendable () -> Void] = []

    func schedule(after delay: TimeInterval, _ action: @escaping @MainActor @Sendable () -> Void) {
        delays.append(delay)
        actions.append(action)
    }

    var pending: Int {
        actions.count
    }

    /// Runs the oldest scheduled action.
    func fireNext() {
        guard !actions.isEmpty else { return }
        let action = actions.removeFirst()
        action()
    }
}

/// A supervisor over fake transports, with a manual timer and clock.
@MainActor
final class EngineHarness {
    let timer = ManualTimer()
    var engineURL: URL? = URL(fileURLWithPath: "/Applications/BookWorm.app/Contents/MacOS/bookworm")
    var now = Date(timeIntervalSince1970: 1_800_000_000)
    /// Set on each new transport before it starts.
    var prepare: (@MainActor (FakeEngineTransport) -> Void)?
    private(set) var transports: [FakeEngineTransport] = []
    private(set) var supervisor: EngineSupervisor!

    init() {
        supervisor = EngineSupervisor(
            locate: { [unowned self] in self.engineURL },
            makeTransport: { [unowned self] _ in
                let transport = FakeEngineTransport()
                self.prepare?(transport)
                self.transports.append(transport)
                return transport
            },
            timer: timer,
            now: { [unowned self] in self.now })
    }

    /// The transport of the latest launch.
    var engine: FakeEngineTransport {
        transports[transports.count - 1]
    }

    func sendReady(protocolVersion: Int = 1) {
        engine.emit(#"{"event":"ready","data":{"engine":"0.1.0","protocol":\#(protocolVersion),"dataDir":"/d"}}"#)
    }
}

/// Waits, letting other main-actor work run, until `condition` holds.
@MainActor
func waitUntil(
    timeout: TimeInterval = 2,
    file: StaticString = #filePath,
    line: UInt = #line,
    _ condition: () -> Bool
) async {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        if Date() > deadline {
            XCTFail("Timed out waiting", file: file, line: line)
            return
        }
        try? await Task.sleep(nanoseconds: 2_000_000)
    }
}
