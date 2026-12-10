import XCTest

@testable import AgentKit

/// The process transport against a tiny engine written in shell: real
/// pipes, real lines, a real exit.
final class ProcessEngineTransportTests: XCTestCase {
    private var folder: URL!

    override func setUpWithError() throws {
        folder = FileManager.default.temporaryDirectory
            .appendingPathComponent("bookworm-transport-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: folder)
    }

    /// Writes the script and returns a transport that runs it with /bin/sh.
    @MainActor
    private func engine(_ script: String) throws -> ProcessEngineTransport {
        let url = folder.appendingPathComponent("engine.sh")
        try script.write(to: url, atomically: true, encoding: .utf8)
        return ProcessEngineTransport(executableURL: URL(fileURLWithPath: "/bin/sh"), arguments: [url.path])
    }

    /// Sends `ready`, then answers each request with an empty result until
    /// its input closes. `shutdown` makes it exit at once.
    private let echoEngine = #"""
        echo 'engine starting' >&2
        printf '{"event":"ready","data":{"engine":"0.0.0","protocol":1,"dataDir":"/tmp"}}\n'
        while IFS= read -r line; do
          id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
          printf '{"id":"%s","result":{"echo":true}}\n' "$id"
          case "$line" in *'"shutdown"'*) exit 0 ;; esac
        done
        exit 0
        """#

    @MainActor
    func testTalksToAProcess() async throws {
        let transport = try engine(echoEngine)
        let connection = EngineConnection(transport: transport)
        var events: [EngineEvent] = []
        var logs: [String] = []
        var exitStatus: Int32?
        connection.onEvent = { events.append($0) }
        connection.onLog = { logs.append($0) }
        connection.onExit = { exitStatus = $0 }
        try connection.start()

        await waitUntil(timeout: 10) { !events.isEmpty }
        XCTAssertEqual(events.first, .ready(ReadyInfo(engine: "0.0.0", protocolVersion: 1, dataDir: "/tmp")))

        let result = try await connection.call("status")
        XCTAssertEqual(result, ["echo": true])
        await waitUntil(timeout: 10) { logs.contains("engine starting") }

        connection.closeInput()
        await waitUntil(timeout: 10) { exitStatus != nil }
        XCTAssertEqual(exitStatus, 0)
        XCTAssertFalse(connection.isOpen)
    }

    @MainActor
    func testReportsAnExitAndFailsTheWaitingCall() async throws {
        // Reads one request and exits with 7 without replying.
        let transport = try engine("read -r line\nexit 7\n")
        let connection = EngineConnection(transport: transport)
        var exitStatus: Int32?
        connection.onExit = { exitStatus = $0 }
        try connection.start()

        do {
            _ = try await connection.call("snapshot")
            XCTFail("Expected an error")
        } catch {
            XCTAssertEqual(error as? EngineClientError, .exited(code: 7))
        }
        XCTAssertEqual(exitStatus, 7)
    }

    @MainActor
    func testSplitsLinesWrittenInPieces() async throws {
        let transport = try engine(#"""
            printf '{"event":"warning","da'
            sleep 0.2
            printf 'ta":{"message":"one"}}\n{"event":"warning","data":{"message":"two"}}\n'
            read -r line
            """#)
        let connection = EngineConnection(transport: transport)
        var events: [EngineEvent] = []
        connection.onEvent = { events.append($0) }
        try connection.start()
        await waitUntil(timeout: 10) { events.count == 2 }
        XCTAssertEqual(events, [.warning(EngineWarning(message: "one")), .warning(EngineWarning(message: "two"))])
        connection.closeInput()
    }

    @MainActor
    func testFailsToStartAMissingBinary() async {
        let transport = ProcessEngineTransport(executableURL: folder.appendingPathComponent("no-such-engine"))
        XCTAssertThrowsError(try transport.start())
        XCTAssertThrowsError(try transport.send("{}"))
    }
}
