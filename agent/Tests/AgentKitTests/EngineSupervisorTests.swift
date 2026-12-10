import XCTest

@testable import AgentKit

final class RestartBackoffTests: XCTestCase {
    func testWaitsOneTwoFiveTenThenThirtySeconds() {
        var backoff = RestartBackoff()
        let delays = (0..<7).map { _ in backoff.nextDelay(uptime: 3) }
        XCTAssertEqual(delays, [1, 2, 5, 10, 30, 30, 30])
        XCTAssertEqual(backoff.failures, 7)
    }

    func testALongRunStartsTheSequenceAgain() {
        var backoff = RestartBackoff()
        XCTAssertEqual(backoff.nextDelay(uptime: 1), 1)
        XCTAssertEqual(backoff.nextDelay(uptime: 1), 2)
        XCTAssertEqual(backoff.nextDelay(uptime: 59.9), 5)
        XCTAssertEqual(backoff.nextDelay(uptime: 60), 1)
        XCTAssertEqual(backoff.nextDelay(uptime: 0), 2)
        XCTAssertEqual(backoff.nextDelay(uptime: 3600), 1)
    }

    func testDelayForEachFailureCount() {
        XCTAssertEqual(RestartBackoff.delay(afterFailures: 0), 1)
        XCTAssertEqual(RestartBackoff.delay(afterFailures: 1), 1)
        XCTAssertEqual(RestartBackoff.delay(afterFailures: 4), 10)
        XCTAssertEqual(RestartBackoff.delay(afterFailures: 5), 30)
        XCTAssertEqual(RestartBackoff.delay(afterFailures: 100), 30)
    }
}

final class EngineLocatorTests: XCTestCase {
    private let bundled = URL(fileURLWithPath: "/Applications/BookWorm.app/Contents/MacOS/bookworm")

    func testPrefersTheEnvironmentVariable() {
        let url = EngineLocator.locate(
            environment: ["BOOKWORM_ENGINE": "/dev/target/debug/bookworm"],
            bundledExecutable: { self.bundled },
            isExecutable: { _ in true })
        XCTAssertEqual(url, URL(fileURLWithPath: "/dev/target/debug/bookworm"))
    }

    func testAWrongEnvironmentVariableMeansMissing() {
        let url = EngineLocator.locate(
            environment: ["BOOKWORM_ENGINE": "/nowhere/bookworm"],
            bundledExecutable: { self.bundled },
            isExecutable: { $0 != "/nowhere/bookworm" })
        XCTAssertNil(url)
    }

    func testFallsBackToTheBundle() {
        let url = EngineLocator.locate(
            environment: [:],
            bundledExecutable: { self.bundled },
            isExecutable: { _ in true })
        XCTAssertEqual(url, bundled)
    }

    func testMissingWhenNeitherExists() {
        XCTAssertNil(EngineLocator.locate(environment: [:], bundledExecutable: { nil }, isExecutable: { _ in true }))
        XCTAssertNil(EngineLocator.locate(environment: [:], bundledExecutable: { self.bundled }, isExecutable: { _ in false }))
    }
}

final class EngineSupervisorTests: XCTestCase {
    @MainActor
    func testMissingEngine() async {
        let harness = EngineHarness()
        harness.engineURL = nil
        harness.supervisor.start()
        XCTAssertEqual(harness.supervisor.state, .missing)
        XCTAssertTrue(harness.transports.isEmpty)
        XCTAssertEqual(harness.timer.pending, 0)
    }

    @MainActor
    func testStartsThenRunsOnReady() async {
        let harness = EngineHarness()
        var states: [EngineState] = []
        harness.supervisor.onStateChange = { states.append($0) }
        harness.supervisor.start()
        XCTAssertTrue(harness.engine.started)
        XCTAssertEqual(harness.supervisor.state, .starting)
        harness.sendReady()
        XCTAssertEqual(harness.supervisor.state, .running)
        XCTAssertEqual(states, [.starting, .running])

        // A second start while running does nothing.
        harness.supervisor.start()
        XCTAssertEqual(harness.transports.count, 1)
    }

    @MainActor
    func testRestartsAfterAnExitWithTheBackoff() async {
        let harness = EngineHarness()
        var exits: [Int32] = []
        harness.supervisor.onExit = { exits.append($0) }
        harness.supervisor.start()
        harness.sendReady()

        harness.now += 5
        harness.engine.exit(status: 101)
        XCTAssertEqual(exits, [101])
        XCTAssertEqual(harness.supervisor.state, .restarting(delay: 1, exitCode: 101))
        XCTAssertEqual(harness.timer.delays, [1])

        harness.timer.fireNext()
        XCTAssertEqual(harness.transports.count, 2)
        XCTAssertEqual(harness.supervisor.state, .starting)

        harness.engine.exit(status: 3)
        XCTAssertEqual(harness.supervisor.state, .restarting(delay: 2, exitCode: 3))
        harness.timer.fireNext()
        harness.engine.exit(status: 3)
        XCTAssertEqual(harness.timer.delays, [1, 2, 5])
        harness.timer.fireNext()

        // This run lasts a minute, so the next wait is 1 second again.
        harness.sendReady()
        harness.now += 60
        harness.engine.exit(status: 9)
        XCTAssertEqual(harness.timer.delays, [1, 2, 5, 1])
        XCTAssertEqual(harness.transports.count, 4)
    }

    @MainActor
    func testRestartsWhenTheEngineCannotStart() async {
        let harness = EngineHarness()
        harness.prepare = { transport in
            transport.startError = CocoaError(.fileReadNoPermission)
        }
        var logs: [String] = []
        harness.supervisor.onLog = { logs.append($0) }
        harness.supervisor.start()
        XCTAssertEqual(harness.supervisor.state, .restarting(delay: 1, exitCode: nil))
        XCTAssertEqual(logs.count, 1)

        harness.prepare = nil
        harness.timer.fireNext()
        XCTAssertEqual(harness.supervisor.state, .starting)
        XCTAssertTrue(harness.engine.started)
    }

    @MainActor
    func testIgnoresAnOldEnginesLateCallbacks() async {
        let harness = EngineHarness()
        harness.supervisor.start()
        let old = harness.engine
        old.exit(status: 1)
        harness.timer.fireNext()
        XCTAssertEqual(harness.transports.count, 2)

        old.emit(#"{"event":"ready","data":{"protocol":1}}"#)
        XCTAssertEqual(harness.supervisor.state, .starting)
    }

    @MainActor
    func testShutdownSendsShutdownAndWaitsForTheExit() async {
        let harness = EngineHarness()
        harness.supervisor.start()
        harness.sendReady()
        let engine = harness.engine

        let shutdown = Task { await harness.supervisor.shutdown() }
        await waitUntil { engine.inputClosed }
        XCTAssertEqual(engine.methods, ["shutdown"])
        XCTAssertEqual(harness.supervisor.state, .running)

        engine.exit(status: 0)
        await shutdown.value
        XCTAssertEqual(harness.supervisor.state, .stopped)
        XCTAssertFalse(engine.terminated)
        // The timeout fires later and changes nothing; no restart is due.
        harness.timer.fireNext()
        XCTAssertEqual(harness.timer.pending, 0)
        XCTAssertEqual(harness.transports.count, 1)
        XCTAssertEqual(harness.supervisor.state, .stopped)
    }

    @MainActor
    func testShutdownWhenTheEngineExitsAtOnce() async {
        let harness = EngineHarness()
        harness.prepare = { $0.exitsWhenInputCloses = true }
        harness.supervisor.start()
        await harness.supervisor.shutdown()
        XCTAssertEqual(harness.supervisor.state, .stopped)
    }

    @MainActor
    func testShutdownTerminatesAnEngineThatDoesNotExit() async {
        let harness = EngineHarness()
        harness.supervisor.start()
        let engine = harness.engine

        let shutdown = Task { await harness.supervisor.shutdown(timeout: 5) }
        await waitUntil { harness.timer.pending == 1 }
        XCTAssertEqual(harness.timer.delays, [5])
        harness.timer.fireNext()
        await shutdown.value
        XCTAssertTrue(engine.terminated)
        XCTAssertEqual(harness.supervisor.state, .stopped)
    }

    @MainActor
    func testShutdownCancelsAPendingRestart() async {
        let harness = EngineHarness()
        harness.supervisor.start()
        harness.engine.exit(status: 1)
        await harness.supervisor.shutdown()
        XCTAssertEqual(harness.supervisor.state, .stopped)
        harness.timer.fireNext()
        XCTAssertEqual(harness.transports.count, 1)

        // Starting again after a stop launches a new engine.
        harness.supervisor.start()
        XCTAssertEqual(harness.transports.count, 2)
        XCTAssertEqual(harness.supervisor.state, .starting)
    }

    @MainActor
    func testCallsFailWhenNoEngineRuns() async {
        let harness = EngineHarness()
        do {
            _ = try await harness.supervisor.call("status")
            XCTFail("Expected an error")
        } catch {
            XCTAssertEqual(error as? EngineClientError, .notRunning)
        }
    }
}
