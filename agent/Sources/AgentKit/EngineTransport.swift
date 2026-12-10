import Foundation

/// How the app reaches one engine process: send lines, receive lines and
/// learn of its exit. Tests use an in-memory one. Each callback runs on
/// the main actor. A transport is used once: start, talk, exit.
@MainActor
public protocol EngineTransport: AnyObject {
    /// A line from the engine's standard output, without its newline.
    var onLine: (@MainActor (String) -> Void)? { get set }
    /// A line from the engine's standard error, for people.
    var onLog: (@MainActor (String) -> Void)? { get set }
    /// The engine exited with this status. Called once, after the last line.
    var onExit: (@MainActor (Int32) -> Void)? { get set }

    func start() throws
    /// Sends one line; the transport adds the newline.
    func send(_ line: String) throws
    /// Closes the engine's standard input, which asks it to exit.
    func closeInput()
    /// Stops the engine at once.
    func terminate()
}

/// Runs the engine binary as a child process with three pipes.
@MainActor
public final class ProcessEngineTransport: EngineTransport {
    public let executableURL: URL
    public let arguments: [String]

    public var onLine: (@MainActor (String) -> Void)?
    public var onLog: (@MainActor (String) -> Void)?
    public var onExit: (@MainActor (Int32) -> Void)?

    private var process: Process?
    private var input: FileHandle?
    private var outputHandle: FileHandle?
    private var errorHandle: FileHandle?
    private var outputLines = LineSplitter()
    private var errorLines = LineSplitter()
    private var outputClosed = false
    private var exitStatus: Int32?
    private var exitReported = false

    /// How long to wait for the end of standard output once the process
    /// has exited. A child of the engine can hold the pipe open.
    private let outputGrace: TimeInterval = 2

    public init(executableURL: URL, arguments: [String] = [EngineProtocol.engineArgument]) {
        self.executableURL = executableURL
        self.arguments = arguments
    }

    public func start() throws {
        // Writing to a pipe whose reader has gone must fail with EPIPE,
        // not kill the app with SIGPIPE.
        _ = signal(SIGPIPE, SIG_IGN)

        let process = Process()
        process.executableURL = executableURL
        process.arguments = arguments
        let inputPipe = Pipe()
        let outputPipe = Pipe()
        let errorPipe = Pipe()
        process.standardInput = inputPipe
        process.standardOutput = outputPipe
        process.standardError = errorPipe

        // Pipe reads arrive on a background queue. Each chunk goes to the
        // main queue in order, where it is split into lines.
        outputPipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
            }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.receiveOutput(data)
                }
            }
        }
        errorPipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            if data.isEmpty {
                handle.readabilityHandler = nil
            }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.receiveError(data)
                }
            }
        }
        process.terminationHandler = { finished in
            let status = finished.terminationStatus
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    self.processExited(status)
                }
            }
        }

        do {
            try process.run()
        } catch {
            outputPipe.fileHandleForReading.readabilityHandler = nil
            errorPipe.fileHandleForReading.readabilityHandler = nil
            process.terminationHandler = nil
            throw error
        }
        self.process = process
        input = inputPipe.fileHandleForWriting
        outputHandle = outputPipe.fileHandleForReading
        errorHandle = errorPipe.fileHandleForReading
    }

    public func send(_ line: String) throws {
        guard let input, !exitReported else {
            throw EngineClientError.notRunning
        }
        try input.write(contentsOf: Data((line + "\n").utf8))
    }

    public func closeInput() {
        try? input?.close()
        input = nil
    }

    public func terminate() {
        if let process, process.isRunning {
            process.terminate()
        }
    }

    private func receiveOutput(_ data: Data) {
        guard !exitReported else { return }
        if data.isEmpty {
            outputClosed = true
            for line in outputLines.finish() {
                onLine?(line)
            }
            if exitStatus != nil {
                reportExit()
            }
            return
        }
        for line in outputLines.append(data) {
            onLine?(line)
        }
    }

    private func receiveError(_ data: Data) {
        let lines = data.isEmpty ? errorLines.finish() : errorLines.append(data)
        for line in lines {
            onLog?(line)
        }
    }

    private func processExited(_ status: Int32) {
        exitStatus = status
        if outputClosed {
            reportExit()
        } else {
            DispatchQueue.main.asyncAfter(deadline: .now() + outputGrace) {
                MainActor.assumeIsolated {
                    self.reportExit()
                }
            }
        }
    }

    private func reportExit() {
        guard let status = exitStatus, !exitReported else { return }
        exitReported = true
        outputHandle?.readabilityHandler = nil
        errorHandle?.readabilityHandler = nil
        for line in errorLines.finish() {
            onLog?(line)
        }
        try? input?.close()
        input = nil
        process = nil
        onExit?(status)
    }
}
