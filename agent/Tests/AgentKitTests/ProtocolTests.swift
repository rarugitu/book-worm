import XCTest

@testable import AgentKit

/// Messages and shapes against the examples in prd/engine-protocol.md.
final class ProtocolTests: XCTestCase {
    // MARK: Requests

    func testEncodesARequestWithParams() throws {
        let request = EngineRequest(id: "r1", method: "snapshot", params: ["label": "Sent to editor"])
        XCTAssertEqual(
            try request.encodedLine(),
            #"{"id":"r1","method":"snapshot","params":{"label":"Sent to editor"}}"#)
    }

    func testLeavesOutMissingParams() throws {
        let request = EngineRequest(id: "r2", method: "status")
        XCTAssertEqual(try request.encodedLine(), #"{"id":"r2","method":"status"}"#)
    }

    func testKeepsARequestOnOneLine() throws {
        let request = EngineRequest(
            id: "r3", method: "labels.set",
            params: ["project": "novel-3f2a1c", "snapshot": "s1", "note": "Line one\nLine two", "limit": 50])
        let line = try request.encodedLine()
        XCTAssertFalse(line.contains("\n"))
        XCTAssertTrue(line.contains(#""limit":50"#), line)
        XCTAssertTrue(line.contains(#""note":"Line one\nLine two""#), line)
    }

    func testEncodesPathsWithoutEscapingSlashes() throws {
        let request = EngineRequest(id: "r4", method: "projects.add", params: ["folder": "/Users/me/Books/Novel"])
        XCTAssertEqual(
            try request.encodedLine(),
            #"{"id":"r4","method":"projects.add","params":{"folder":"/Users/me/Books/Novel"}}"#)
    }

    // MARK: Replies

    func testDecodesAResult() throws {
        let message = try EngineMessage.parse(#"{"id": "r1", "result": { }}"#)
        XCTAssertEqual(message, .reply(id: "r1", result: .success(.object([:]))))
    }

    func testDecodesAnError() throws {
        let message = try EngineMessage.parse(
            #"{"id": "r1", "error": {"code": "not_found", "message": "No project with ID novel-3f2a1c"}}"#)
        XCTAssertEqual(
            message,
            .reply(
                id: "r1",
                result: .failure(EngineError(code: .notFound, message: "No project with ID novel-3f2a1c"))))
    }

    func testDecodesEveryErrorCode() throws {
        let codes: [(String, EngineErrorCode)] = [
            ("bad_request", .badRequest),
            ("unknown_method", .unknownMethod),
            ("not_found", .notFound),
            ("conflict", .conflict),
            ("refused", .refused),
            ("failed", .failed),
            ("something_new", .other("something_new")),
        ]
        for (raw, code) in codes {
            let message = try EngineMessage.parse(#"{"id":"r9","error":{"code":"\#(raw)","message":"m"}}"#)
            XCTAssertEqual(message, .reply(id: "r9", result: .failure(EngineError(code: code, message: "m"))), raw)
            XCTAssertEqual(code.rawValue, raw)
        }
    }

    func testIgnoresUnknownFields() throws {
        let message = try EngineMessage.parse(
            #"{"id":"r1","result":{"busy":true,"later":[1,2]},"trace":"x","version":2}"#)
        XCTAssertEqual(message, .reply(id: "r1", result: .success(["busy": true, "later": [1, 2]])))
    }

    func testDecodesAnEvent() throws {
        let message = try EngineMessage.parse(
            #"{"event": "snapshot.progress", "data": {"project": "novel-3f2a1c", "stage": "extract", "done": 2, "total": 5}}"#)
        guard case let .event(name, data) = message else {
            return XCTFail("Not an event: \(message)")
        }
        XCTAssertEqual(name, "snapshot.progress")
        XCTAssertEqual(
            EngineEvent(name: name, data: data),
            .snapshotProgress(SnapshotProgress(project: "novel-3f2a1c", stage: "extract", done: 2, total: 5)))
    }

    func testAnEventWithoutDataHasAnEmptyObject() throws {
        XCTAssertEqual(try EngineMessage.parse(#"{"event":"ping"}"#), .event(name: "ping", data: .object([:])))
    }

    func testRejectsLinesThatAreNotMessages() {
        for line in ["not json", "[1,2]", #"{"result":{}}"#, #"{"id":7,"result":{}}"#, "42"] {
            XCTAssertThrowsError(try EngineMessage.parse(line), line) { error in
                XCTAssertEqual(error as? EngineClientError, .invalidMessage(line))
            }
        }
    }

    // MARK: Shapes

    func testDecodesProjectStatus() throws {
        let json = """
            {
              "id": "novel-3f2a1c",
              "name": "Novel",
              "folder": "/Users/me/Books/Novel",
              "paused": false,
              "lastSnapshot": {"id": "20261210T080000Z-a1b2c3", "time": "2026-12-10T08:00:00Z", "trigger": "daily", "label": null},
              "nextDue": "2026-12-11T07:00:00Z",
              "textPending": 0,
              "lastError": null,
              "remote": {"configured": true, "lastPush": "2026-12-10T08:00:04Z", "lastPushOk": true},
              "colour": "green"
            }
            """
        let project = try JSONDecoderForTests.decode(ProjectStatus.self, json)
        XCTAssertEqual(project.id, "novel-3f2a1c")
        XCTAssertEqual(project.name, "Novel")
        XCTAssertEqual(project.folder, "/Users/me/Books/Novel")
        XCTAssertFalse(project.paused)
        XCTAssertEqual(
            project.lastSnapshot,
            SnapshotSummary(id: "20261210T080000Z-a1b2c3", time: utc(2026, 12, 10, 8, 0, 0), trigger: "daily"))
        XCTAssertEqual(project.nextDue, utc(2026, 12, 11, 7, 0, 0))
        XCTAssertEqual(project.textPending, 0)
        XCTAssertNil(project.lastError)
        XCTAssertEqual(
            project.remote,
            RemoteStatus(configured: true, lastPush: utc(2026, 12, 10, 8, 0, 4), lastPushOk: true))
    }

    func testDecodesAProjectWithoutSnapshotsOrRemote() throws {
        let json = """
            {"id": "atlas-00aa11", "name": "Atlas", "folder": "/B/Atlas", "paused": true,
             "lastSnapshot": null, "nextDue": null, "textPending": 2, "lastError": "Folder is missing", "remote": null}
            """
        let project = try JSONDecoderForTests.decode(ProjectStatus.self, json)
        XCTAssertTrue(project.paused)
        XCTAssertNil(project.lastSnapshot)
        XCTAssertNil(project.nextDue)
        XCTAssertNil(project.remote)
        XCTAssertEqual(project.textPending, 2)
        XCTAssertEqual(project.lastError, "Folder is missing")
    }

    func testDecodesSnapshotResult() throws {
        let json = """
            {
              "project": "novel-3f2a1c",
              "snapshot": "20261210T080000Z-a1b2c3",
              "unchanged": false,
              "files": 12,
              "changed": 3,
              "textPending": 1,
              "pushed": true,
              "warnings": ["Chapters/ch09.indd is online only; it was skipped"],
              "error": null
            }
            """
        XCTAssertEqual(
            try JSONDecoderForTests.decode(SnapshotResult.self, json),
            SnapshotResult(
                project: "novel-3f2a1c", snapshot: "20261210T080000Z-a1b2c3", unchanged: false,
                files: 12, changed: 3, textPending: 1, pushed: true,
                warnings: ["Chapters/ch09.indd is online only; it was skipped"], error: nil))
    }

    func testDecodesAnUnchangedOrFailedSnapshot() throws {
        let unchanged = try JSONDecoderForTests.decode(
            SnapshotResult.self,
            #"{"project":"p","snapshot":null,"unchanged":true,"files":12,"changed":0,"textPending":0,"pushed":null,"warnings":[],"error":null}"#)
        XCTAssertTrue(unchanged.unchanged)
        XCTAssertNil(unchanged.snapshot)
        XCTAssertNil(unchanged.pushed)

        let failed = try JSONDecoderForTests.decode(
            SnapshotResult.self,
            #"{"project":"p","snapshot":null,"unchanged":false,"files":0,"changed":0,"textPending":0,"pushed":false,"warnings":[],"error":"Disk full"}"#)
        XCTAssertEqual(failed.error, "Disk full")
        XCTAssertEqual(failed.pushed, false)
    }

    func testDecodesStatus() throws {
        let json = """
            {"engine": "0.1.0", "protocol": 1, "dataDir": "/Users/me/Library/Application Support/BookWorm",
             "plugin": {"transport": "websocket", "plugin": "0.1.0", "indesign": "21.0"},
             "projects": [{"id": "novel-3f2a1c", "name": "Novel", "folder": "/B/Novel", "paused": false,
                           "lastSnapshot": null, "nextDue": null, "textPending": 0, "lastError": null, "remote": null}],
             "busy": true}
            """
        let status = try JSONDecoderForTests.decode(EngineStatus.self, json)
        XCTAssertEqual(status.engine, "0.1.0")
        XCTAssertEqual(status.protocolVersion, 1)
        XCTAssertEqual(status.plugin, PluginInfo(transport: "websocket", plugin: "0.1.0", indesign: "21.0"))
        XCTAssertEqual(status.projects.map(\.id), ["novel-3f2a1c"])
        XCTAssertTrue(status.busy)

        let idle = try JSONDecoderForTests.decode(
            EngineStatus.self, #"{"engine":"0.1.0","protocol":1,"dataDir":"/d","plugin":null,"projects":[],"busy":false}"#)
        XCTAssertNil(idle.plugin)
        XCTAssertFalse(idle.busy)
    }

    func testDecodesCompareAndAddReplies() throws {
        let compare = try JSONDecoderForTests.decode(
            CompareReply.self,
            #"{"markdown":"/d/reports/novel-3f2a1c/a.md","json":"/d/reports/novel-3f2a1c/a.json","summary":{"words":{"added":3}}}"#)
        XCTAssertEqual(compare.markdown, "/d/reports/novel-3f2a1c/a.md")
        XCTAssertEqual(compare.json, "/d/reports/novel-3f2a1c/a.json")
        XCTAssertEqual(compare.summary, ["words": ["added": 3]])

        let added = try JSONDecoderForTests.decode(
            AddedProject.self,
            #"{"project":{"id":"novel-3f2a1c","name":"Novel","folder":"/B/Novel"},"warnings":["Overlaps Atlas"]}"#)
        XCTAssertEqual(added.project.id, "novel-3f2a1c")
        XCTAssertEqual(added.warnings, ["Overlaps Atlas"])
    }

    func testReadsFractionalSecondsAndOffsets() {
        XCTAssertEqual(EngineCoding.parseDate("2026-12-10T08:00:00Z"), utc(2026, 12, 10, 8, 0, 0))
        XCTAssertEqual(
            EngineCoding.parseDate("2026-12-10T08:00:00.250Z")?.timeIntervalSince1970 ?? 0,
            utc(2026, 12, 10, 8, 0, 0).timeIntervalSince1970 + 0.25, accuracy: 0.001)
        XCTAssertEqual(EngineCoding.parseDate("2026-12-10T09:00:00+01:00"), utc(2026, 12, 10, 8, 0, 0))
        XCTAssertNil(EngineCoding.parseDate("10 Dec 2026"))
        XCTAssertEqual(EngineCoding.formatDate(utc(2026, 12, 10, 8, 0, 0)), "2026-12-10T08:00:00Z")
    }

    // MARK: Events

    func testTypesEachEvent() {
        XCTAssertEqual(
            event(#"{"event":"ready","data":{"engine":"0.1.0","protocol":1,"dataDir":"/d"}}"#),
            .ready(ReadyInfo(engine: "0.1.0", protocolVersion: 1, dataDir: "/d")))
        XCTAssertEqual(
            event(#"{"event":"plugin","data":{"connected":true,"transport":"http","plugin":"0.1.0","indesign":"20.4"}}"#),
            .plugin(PluginEvent(connected: true, info: PluginInfo(transport: "http", plugin: "0.1.0", indesign: "20.4"))))
        XCTAssertEqual(
            event(#"{"event":"plugin","data":{"connected":false}}"#),
            .plugin(PluginEvent(connected: false)))
        XCTAssertEqual(
            event(#"{"event":"snapshot.started","data":{"project":"p","trigger":"catch-up"}}"#),
            .snapshotStarted(SnapshotStarted(project: "p", trigger: "catch-up")))
        XCTAssertEqual(
            event(#"{"event":"snapshot.progress","data":{"project":"p","stage":"stage","file":"ch01.indd"}}"#),
            .snapshotProgress(SnapshotProgress(project: "p", stage: "stage", file: "ch01.indd")))
        XCTAssertEqual(
            event(#"{"event":"snapshot.finished","data":{"result":{"project":"p","snapshot":"s","unchanged":false,"files":2,"changed":1,"textPending":0,"pushed":null,"warnings":[],"error":null}}}"#),
            .snapshotFinished(SnapshotResult(project: "p", snapshot: "s", files: 2, changed: 1)))
        XCTAssertEqual(
            event(#"{"event":"warning","data":{"message":"Unreadable line"}}"#),
            .warning(EngineWarning(message: "Unreadable line")))
        XCTAssertEqual(
            event(#"{"event":"fatal","data":{"message":"Another engine holds the lock"}}"#),
            .fatal(message: "Another engine holds the lock"))
    }

    func testKeepsUnknownAndMalformedEventsAsOther() {
        XCTAssertEqual(
            event(#"{"event":"remote.pushed","data":{"project":"p"}}"#),
            .other(name: "remote.pushed", data: ["project": "p"]))
        XCTAssertEqual(
            event(#"{"event":"plugin","data":{"transport":"http"}}"#),
            .other(name: "plugin", data: ["transport": "http"]))
    }

    // MARK: Helpers

    private func event(_ line: String, file: StaticString = #filePath, line number: UInt = #line) -> EngineEvent? {
        guard case let .event(name, data)? = try? EngineMessage.parse(line) else {
            XCTFail("Not an event: \(line)", file: file, line: number)
            return nil
        }
        return EngineEvent(name: name, data: data)
    }
}

enum JSONDecoderForTests {
    static func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try EngineCoding.makeDecoder().decode(type, from: Data(json.utf8))
    }
}

func utc(_ year: Int, _ month: Int, _ day: Int, _ hour: Int, _ minute: Int, _ second: Int) -> Date {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = TimeZone(identifier: "UTC")!
    let components = DateComponents(year: year, month: month, day: day, hour: hour, minute: minute, second: second)
    return calendar.date(from: components)!
}
