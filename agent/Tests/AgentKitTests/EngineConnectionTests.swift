import XCTest

@testable import AgentKit

final class EngineConnectionTests: XCTestCase {
    @MainActor
    private func makeConnection() throws -> (EngineConnection, FakeEngineTransport) {
        let transport = FakeEngineTransport()
        let connection = EngineConnection(transport: transport)
        try connection.start()
        return (connection, transport)
    }

    @MainActor
    func testSendsARequestAndReturnsItsResult() async throws {
        let (connection, transport) = try makeConnection()
        let call = Task { try await connection.call("projects.list") }
        await waitUntil { transport.sent.count == 1 }
        XCTAssertEqual(transport.sent[0], #"{"id":"r1","method":"projects.list"}"#)
        transport.emit(#"{"id":"r1","result":{"projects":[]}}"#)
        let result = try await call.value
        XCTAssertEqual(result, ["projects": []])
    }

    @MainActor
    func testMatchesRepliesThatArriveOutOfOrder() async throws {
        let (connection, transport) = try makeConnection()
        let first = Task { try await connection.call("snapshot") }
        await waitUntil { transport.sent.count == 1 }
        let second = Task { try await connection.call("status") }
        await waitUntil { transport.sent.count == 2 }
        XCTAssertEqual(transport.methods, ["snapshot", "status"])

        try transport.reply(to: "status", result: #"{"busy":true}"#)
        let status = try await second.value
        XCTAssertEqual(status["busy"], true)

        try transport.reply(to: "snapshot", result: #"{"results":[]}"#)
        let snapshot = try await first.value
        XCTAssertEqual(snapshot["results"], [])
    }

    @MainActor
    func testDecodesATypedResult() async throws {
        let (connection, transport) = try makeConnection()
        let call = Task {
            try await connection.call("compare", params: ["project": "p", "old": "previous", "new": "latest"], as: CompareReply.self)
        }
        await waitUntil { transport.sent.count == 1 }
        let request = try transport.request(0)
        XCTAssertEqual(request["params"], ["project": "p", "old": "previous", "new": "latest"])
        try transport.reply(to: "compare", result: #"{"markdown":"/d/r.md","json":"/d/r.json","summary":{}}"#)
        let reply = try await call.value
        XCTAssertEqual(reply.markdown, "/d/r.md")
    }

    @MainActor
    func testThrowsTheEnginesError() async throws {
        let (connection, transport) = try makeConnection()
        let call = Task { try await connection.call("projects.add", params: ["folder": "/B/Novel"]) }
        await waitUntil { transport.sent.count == 1 }
        try transport.fail("projects.add", code: "conflict", message: "Already a project")
        do {
            _ = try await call.value
            XCTFail("Expected an error")
        } catch {
            XCTAssertEqual(error as? EngineError, EngineError(code: .conflict, message: "Already a project"))
        }
    }

    @MainActor
    func testAResultOfTheWrongShapeIsAnError() async throws {
        let (connection, transport) = try makeConnection()
        let call = Task { try await connection.call("compare", as: CompareReply.self) }
        await waitUntil { transport.sent.count == 1 }
        try transport.reply(to: "compare", result: #"{"json":"/d/r.json"}"#)
        do {
            _ = try await call.value
            XCTFail("Expected an error")
        } catch let EngineClientError.unexpectedResult(method, _) {
            XCTAssertEqual(method, "compare")
        }
    }

    @MainActor
    func testFailsWaitingCallsWhenTheEngineExits() async throws {
        let (connection, transport) = try makeConnection()
        var exitStatus: Int32?
        connection.onExit = { status in exitStatus = status }
        let first = Task { try await connection.call("snapshot") }
        let second = Task { try await connection.call("status") }
        await waitUntil { transport.sent.count == 2 }

        transport.exit(status: 101)

        for call in [first, second] {
            do {
                _ = try await call.value
                XCTFail("Expected an error")
            } catch {
                XCTAssertEqual(error as? EngineClientError, .exited(code: 101))
            }
        }
        XCTAssertEqual(exitStatus, 101)
        XCTAssertFalse(connection.isOpen)
        do {
            _ = try await connection.call("status")
            XCTFail("Expected an error")
        } catch {
            XCTAssertEqual(error as? EngineClientError, .notRunning)
        }
    }

    @MainActor
    func testRefusesCallsBeforeStart() async {
        let connection = EngineConnection(transport: FakeEngineTransport())
        do {
            _ = try await connection.call("status")
            XCTFail("Expected an error")
        } catch {
            XCTAssertEqual(error as? EngineClientError, .notRunning)
        }
    }

    @MainActor
    func testPassesEventsOnAndIgnoresStrayLines() async throws {
        let (connection, transport) = try makeConnection()
        var events: [EngineEvent] = []
        var logs: [String] = []
        connection.onEvent = { events.append($0) }
        connection.onLog = { logs.append($0) }

        transport.emit(#"{"event":"plugin","data":{"connected":false}}"#)
        transport.emit("garbage")
        transport.emit(#"{"id":"r99","result":{}}"#)
        transport.log("engine: listening on 127.0.0.1:47811")

        XCTAssertEqual(events, [.plugin(PluginEvent(connected: false))])
        XCTAssertEqual(logs, ["Unreadable line from the engine: garbage", "engine: listening on 127.0.0.1:47811"])
    }

    @MainActor
    func testNotifyDoesNotWait() async throws {
        let (connection, transport) = try makeConnection()
        try connection.notify("shutdown")
        XCTAssertEqual(transport.sent, [#"{"id":"r1","method":"shutdown"}"#])
        // Its reply has nobody waiting and is dropped.
        transport.emit(#"{"id":"r1","result":{}}"#)
    }
}
