import XCTest

@testable import AgentKit

final class AgentModelTests: XCTestCase {
    private static let status = """
        {"engine":"0.1.0","protocol":1,"dataDir":"/d",
         "plugin":{"transport":"websocket","plugin":"0.1.0","indesign":"21.0"},
         "projects":[{"id":"novel-3f2a1c","name":"Novel","folder":"/B/Novel","paused":false,
                      "lastSnapshot":{"id":"s1","time":"2026-12-10T08:00:00Z","trigger":"daily","label":null},
                      "nextDue":null,"textPending":0,"lastError":null,"remote":null}],
         "busy":false}
        """

    /// A model whose engine has sent `ready` and answered the first status.
    @MainActor
    private func runningModel() async throws -> (AgentModel, EngineHarness) {
        let harness = EngineHarness()
        let model = AgentModel(supervisor: harness.supervisor)
        model.start()
        harness.sendReady()
        await waitUntil { harness.engine.methods == ["status"] }
        try harness.engine.reply(to: "status", result: Self.status)
        await waitUntil { !model.projects.isEmpty }
        return (model, harness)
    }

    @MainActor
    private func statusRequests(_ harness: EngineHarness) -> Int {
        harness.engine.methods.filter { $0 == "status" }.count
    }

    @MainActor
    func testStartsWithNothing() async {
        let harness = EngineHarness()
        let model = AgentModel(supervisor: harness.supervisor)
        XCTAssertEqual(model.engineLine, "Engine: starting…")
        XCTAssertEqual(model.pluginLine, "InDesign plugin: not connected")
        XCTAssertEqual(model.projectsLine, "No books tracked yet")
        XCTAssertFalse(model.canAct)
        XCTAssertFalse(model.isBusy)
    }

    @MainActor
    func testShowsAMissingEngine() async {
        let harness = EngineHarness()
        harness.engineURL = nil
        let model = AgentModel(supervisor: harness.supervisor)
        model.start()
        XCTAssertEqual(model.engineState, .missing)
        XCTAssertEqual(model.engineLine, "Engine: not found")
        XCTAssertEqual(model.notice?.kind, .error)
        XCTAssertTrue(model.notice?.text.contains("BOOKWORM_ENGINE") ?? false)
        XCTAssertFalse(model.canAct)
    }

    @MainActor
    func testRefreshesStatusOnReady() async throws {
        let (model, _) = try await runningModel()
        XCTAssertEqual(model.engineState, .running)
        XCTAssertEqual(model.engineLine, "Engine: running")
        XCTAssertTrue(model.canAct)
        XCTAssertEqual(model.projectsLine, "Tracking 1 book")
        XCTAssertEqual(model.projects.first?.name, "Novel")
        XCTAssertEqual(model.pluginLine, "InDesign plugin: connected over WebSocket (InDesign 21.0)")
        XCTAssertFalse(model.isBusy)
    }

    @MainActor
    func testWarnsOfAnotherProtocolVersion() async {
        let harness = EngineHarness()
        let model = AgentModel(supervisor: harness.supervisor)
        model.start()
        harness.sendReady(protocolVersion: 2)
        XCTAssertEqual(model.notice?.kind, .warning)
        XCTAssertEqual(model.notice?.text, "The engine speaks protocol 2; this app expects 1.")
    }

    @MainActor
    func testFollowsThePlugin() async throws {
        let (model, harness) = try await runningModel()
        harness.engine.emit(#"{"event":"plugin","data":{"connected":false}}"#)
        XCTAssertEqual(model.plugin, .notConnected)
        XCTAssertEqual(model.pluginLine, "InDesign plugin: not connected")
        harness.engine.emit(#"{"event":"plugin","data":{"connected":true,"transport":"http","plugin":"0.1.0","indesign":"20.4"}}"#)
        XCTAssertEqual(model.pluginLine, "InDesign plugin: connected over HTTP (InDesign 20.4)")
    }

    @MainActor
    func testShowsSnapshotProgressAndRefreshesWhenItEnds() async throws {
        let (model, harness) = try await runningModel()
        let project = try XCTUnwrap(model.projects.first)

        harness.engine.emit(#"{"event":"snapshot.started","data":{"project":"novel-3f2a1c","trigger":"daily"}}"#)
        XCTAssertTrue(model.isBusy)
        XCTAssertEqual(model.projectLine(project), "Novel — Starting…")

        harness.engine.emit(#"{"event":"snapshot.progress","data":{"project":"novel-3f2a1c","stage":"extract","done":2,"total":5}}"#)
        XCTAssertEqual(model.projectLine(project), "Novel — Extracting text 2 of 5")

        harness.engine.emit(#"{"event":"snapshot.finished","data":{"result":{"project":"novel-3f2a1c","snapshot":"s2","unchanged":false,"files":12,"changed":3,"textPending":0,"pushed":null,"warnings":[],"error":null}}}"#)
        XCTAssertNil(model.progress["novel-3f2a1c"])
        XCTAssertEqual(model.lastResults["novel-3f2a1c"]?.snapshot, "s2")
        XCTAssertTrue(model.isBusy, "busy until the engine's status says otherwise")

        await waitUntil { self.statusRequests(harness) == 2 }
        try harness.engine.reply(to: "status", result: Self.status)
        await waitUntil { !model.isBusy }
    }

    @MainActor
    func testShowsAFailedSnapshot() async throws {
        let (model, harness) = try await runningModel()
        harness.engine.emit(#"{"event":"snapshot.finished","data":{"result":{"project":"novel-3f2a1c","snapshot":null,"unchanged":false,"files":0,"changed":0,"textPending":0,"pushed":null,"warnings":[],"error":"Folder is missing"}}}"#)
        XCTAssertEqual(model.notice, AgentNotice(.error, "Novel: snapshot failed: Folder is missing"))
    }

    @MainActor
    func testSnapshotNowAsksForOneProject() async throws {
        let (model, harness) = try await runningModel()
        let snapshot = Task { await model.snapshotNow(project: "novel-3f2a1c") }
        await waitUntil { harness.engine.methods.last == "snapshot" }
        XCTAssertTrue(model.isBusy)
        let request = try harness.engine.request(harness.engine.sent.count - 1)
        XCTAssertEqual(request["params"], ["projects": ["novel-3f2a1c"]])

        try harness.engine.reply(
            to: "snapshot",
            result: #"{"results":[{"project":"novel-3f2a1c","snapshot":"s2","unchanged":false,"files":12,"changed":3,"textPending":0,"pushed":true,"warnings":[],"error":null}]}"#)
        await waitUntil { self.statusRequests(harness) == 2 }
        try harness.engine.reply(to: "status", result: Self.status)
        await snapshot.value
        XCTAssertEqual(model.notice, AgentNotice(.info, "Novel: saved, 3 of 12 files changed"))
        XCTAssertFalse(model.isBusy)
    }

    @MainActor
    func testSnapshotNowForAllSendsNoParams() async throws {
        let (model, harness) = try await runningModel()
        let snapshot = Task { await model.snapshotNow() }
        await waitUntil { harness.engine.methods.last == "snapshot" }
        let request = try harness.engine.request(harness.engine.sent.count - 1)
        XCTAssertNil(request["params"])
        try harness.engine.reply(to: "snapshot", result: #"{"results":[]}"#)
        await waitUntil { self.statusRequests(harness) == 2 }
        try harness.engine.reply(to: "status", result: Self.status)
        await snapshot.value
        XCTAssertEqual(model.notice, AgentNotice(.info, "No books to snapshot."))
    }

    @MainActor
    func testAddsAProject() async throws {
        let (model, harness) = try await runningModel()
        let add = Task { await model.addProject(folder: URL(fileURLWithPath: "/B/Atlas")) }
        await waitUntil { harness.engine.methods.last == "projects.add" }
        let request = try harness.engine.request(harness.engine.sent.count - 1)
        XCTAssertEqual(request["params"], ["folder": "/B/Atlas"])
        try harness.engine.reply(
            to: "projects.add",
            result: #"{"project":{"id":"atlas-00aa11","name":"Atlas","folder":"/B/Atlas","paused":false,"lastSnapshot":null,"nextDue":null,"textPending":0,"lastError":null,"remote":null},"warnings":[]}"#)
        await add.value
        XCTAssertEqual(model.projects.map(\.id), ["novel-3f2a1c", "atlas-00aa11"])
        XCTAssertEqual(model.notice, AgentNotice(.info, "Tracking Atlas"))
    }

    @MainActor
    func testShowsTheEnginesErrorWhenAddingFails() async throws {
        let (model, harness) = try await runningModel()
        let add = Task { await model.addProject(folder: URL(fileURLWithPath: "/B/Novel")) }
        await waitUntil { harness.engine.methods.last == "projects.add" }
        try harness.engine.fail("projects.add", code: "conflict", message: "/B/Novel is already the project Novel")
        await add.value
        XCTAssertEqual(model.notice, AgentNotice(.error, "/B/Novel is already the project Novel"))
        XCTAssertEqual(model.projects.count, 1)
    }

    @MainActor
    func testComparesTheLastTwoSnapshots() async throws {
        let (model, harness) = try await runningModel()
        let compare = Task { await model.compareLastTwo(project: "novel-3f2a1c") }
        await waitUntil { harness.engine.methods.last == "compare" }
        let request = try harness.engine.request(harness.engine.sent.count - 1)
        XCTAssertEqual(request["params"], ["project": "novel-3f2a1c", "old": "previous", "new": "latest"])
        try harness.engine.reply(
            to: "compare",
            result: #"{"markdown":"/d/reports/novel-3f2a1c/s1-s2.md","json":"/d/reports/novel-3f2a1c/s1-s2.json","summary":{}}"#)
        let report = await compare.value
        XCTAssertEqual(report, URL(fileURLWithPath: "/d/reports/novel-3f2a1c/s1-s2.md"))
        XCTAssertEqual(model.notice, AgentNotice(.info, "Novel: report ready"))
    }

    @MainActor
    func testCompareWithOneSnapshotShowsTheError() async throws {
        let (model, harness) = try await runningModel()
        let compare = Task { await model.compareLastTwo(project: "novel-3f2a1c") }
        await waitUntil { harness.engine.methods.last == "compare" }
        try harness.engine.fail("compare", code: "not_found", message: "Novel has only one snapshot")
        let report = await compare.value
        XCTAssertNil(report)
        XCTAssertEqual(model.notice, AgentNotice(.error, "Novel has only one snapshot"))
    }

    @MainActor
    func testEngineExitClearsLiveStateAndRestarts() async throws {
        let (model, harness) = try await runningModel()
        harness.engine.emit(#"{"event":"snapshot.started","data":{"project":"novel-3f2a1c","trigger":"request"}}"#)
        let snapshot = Task { await model.snapshotNow() }
        await waitUntil { harness.engine.methods.last == "snapshot" }

        harness.engine.exit(status: 101)
        await snapshot.value

        XCTAssertEqual(model.engineState, .restarting(delay: 1, exitCode: 101))
        XCTAssertEqual(model.engineLine, "Engine: stopped (exit code 101), restarting in 1 s")
        XCTAssertEqual(model.plugin, .notConnected)
        XCTAssertTrue(model.progress.isEmpty)
        XCTAssertFalse(model.isBusy)
        XCTAssertFalse(model.canAct)
        XCTAssertEqual(model.projects.count, 1, "the last known projects stay listed")
        XCTAssertEqual(model.notice, AgentNotice(.error, "The engine stopped (exit code 101). BookWorm starts it again."))

        // The restarted engine sends ready; the model reads status again.
        harness.timer.fireNext()
        harness.sendReady()
        XCTAssertNil(model.notice)
        await waitUntil { harness.engine.methods == ["status"] }
        try harness.engine.reply(to: "status", result: Self.status)
        await waitUntil { model.plugin != .notConnected }
        XCTAssertTrue(model.canAct)
    }

    @MainActor
    func testShowsAFatalMessageWhenTheEngineExits() async throws {
        let (model, harness) = try await runningModel()
        harness.engine.emit(#"{"event":"fatal","data":{"message":"Another engine holds the lock"}}"#)
        harness.engine.exit(status: 3)
        XCTAssertEqual(model.notice, AgentNotice(.error, "The engine stopped: Another engine holds the lock"))
    }

    @MainActor
    func testQuitShutsTheEngineDownQuietly() async throws {
        let (model, harness) = try await runningModel()
        let engine = harness.engine
        let quit = Task { await model.quit() }
        await waitUntil { engine.inputClosed }
        XCTAssertEqual(engine.methods.last, "shutdown")
        engine.exit(status: 0)
        await quit.value
        XCTAssertEqual(model.engineState, .stopped)
        XCTAssertNil(model.notice)
        XCTAssertEqual(harness.transports.count, 1)
    }

    @MainActor
    func testKeepsTheEnginesLog() async {
        let harness = EngineHarness()
        let model = AgentModel(supervisor: harness.supervisor)
        model.start()
        for index in 1...(AgentModel.engineLogLimit + 5) {
            harness.engine.log("line \(index)")
        }
        XCTAssertEqual(model.engineLog.count, AgentModel.engineLogLimit)
        XCTAssertEqual(model.engineLog.last, "line \(AgentModel.engineLogLimit + 5)")
    }

    func testIdentifiers() {
        XCTAssertEqual(AgentIdentity.bundleIdentifier, "dev.pieszy.bookworm")
        XCTAssertEqual(AgentIdentity.launchAgentLabel, "dev.pieszy.bookworm.agent")
    }
}

final class AgentTextTests: XCTestCase {
    private let novel = ProjectStatus(id: "novel-3f2a1c", name: "Novel", folder: "/B/Novel")

    func testEngineLines() {
        XCTAssertEqual(AgentText.engineLine(.starting), "Engine: starting…")
        XCTAssertEqual(AgentText.engineLine(.running), "Engine: running")
        XCTAssertEqual(
            AgentText.engineLine(.restarting(delay: 30, exitCode: 3)),
            "Engine: stopped (exit code 3), restarting in 30 s")
        XCTAssertEqual(
            AgentText.engineLine(.restarting(delay: 2, exitCode: nil)),
            "Engine: could not start, trying again in 2 s")
        XCTAssertEqual(AgentText.engineLine(.missing), "Engine: not found")
        XCTAssertEqual(AgentText.engineLine(.stopped), "Engine: stopped")
    }

    func testPluginLines() {
        XCTAssertEqual(AgentText.pluginLine(.notConnected), "InDesign plugin: not connected")
        XCTAssertEqual(
            AgentText.pluginLine(.connected(PluginInfo(transport: "websocket", indesign: "21.0"))),
            "InDesign plugin: connected over WebSocket (InDesign 21.0)")
        XCTAssertEqual(AgentText.pluginLine(.connected(PluginInfo())), "InDesign plugin: connected")
    }

    func testCountsBooks() {
        XCTAssertEqual(AgentText.projectsLine(count: 0), "No books tracked yet")
        XCTAssertEqual(AgentText.projectsLine(count: 1), "Tracking 1 book")
        XCTAssertEqual(AgentText.projectsLine(count: 2), "Tracking 2 books")
    }

    func testProjectLines() {
        XCTAssertEqual(AgentText.projectLine(novel, progress: nil), "Novel — no snapshot yet")

        var failing = novel
        failing.lastError = "Folder is missing"
        failing.paused = true
        XCTAssertEqual(AgentText.projectLine(failing, progress: nil), "Novel — error: Folder is missing · paused")

        var saved = novel
        saved.lastSnapshot = SnapshotSummary(id: "s1", time: utc(2026, 12, 10, 8, 0, 0), trigger: "daily")
        saved.remote = RemoteStatus(configured: true, lastPushOk: false)
        let line = AgentText.projectLine(saved, progress: nil, timeZone: TimeZone(identifier: "UTC")!)
        XCTAssertTrue(line.hasPrefix("Novel — "), line)
        XCTAssertTrue(line.hasSuffix(" · push failed"), line)

        XCTAssertEqual(
            AgentText.projectLine(novel, progress: SnapshotProgress(project: "novel-3f2a1c", stage: "push")),
            "Novel — Pushing…")
    }

    func testSnapshotNotices() {
        let names = ["a": "Atlas", "n": "Novel"]
        XCTAssertEqual(
            AgentText.snapshotNotice([SnapshotResult(project: "n", unchanged: true, files: 12)], names: names),
            AgentNotice(.info, "Novel: nothing changed"))
        XCTAssertEqual(
            AgentText.snapshotNotice(
                [SnapshotResult(project: "n", snapshot: "s", files: 12, changed: 3, textPending: 1, pushed: false,
                                warnings: ["ch09.indd is online only"])],
                names: names),
            AgentNotice(.info, "Novel: saved, 3 of 12 files changed, text pending for 1, push failed (tried again next time), 1 warning"))
        XCTAssertEqual(
            AgentText.snapshotNotice([SnapshotResult(project: "x", error: "Disk full")], names: names),
            AgentNotice(.error, "x: snapshot failed: Disk full"))
        XCTAssertEqual(
            AgentText.snapshotNotice(
                [
                    SnapshotResult(project: "n", snapshot: "s", files: 2, changed: 1),
                    SnapshotResult(project: "a", unchanged: true),
                    SnapshotResult(project: "x", error: "Disk full"),
                ],
                names: names),
            AgentNotice(.error, "Snapshot done: 1 saved, 1 unchanged, 1 failed"))
    }
}
