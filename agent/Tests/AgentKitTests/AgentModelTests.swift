import XCTest

@testable import AgentKit

final class AgentModelTests: XCTestCase {
    @MainActor
    func testStartsWithNothingTracked() {
        let model = AgentModel()
        XCTAssertEqual(model.statusLine, "No books tracked yet")
        XCTAssertEqual(model.pluginLine, "InDesign plugin: not connected")
    }

    @MainActor
    func testCountsEachBookOnce() {
        let model = AgentModel()
        model.track(book: "/Books/Przyjazd/Przyjazd.indb")
        XCTAssertEqual(model.statusLine, "Tracking 1 book")
        model.track(book: "/Books/Przyjazd/Przyjazd.indb")
        model.track(book: "/Books/Atlas/Atlas.indb")
        XCTAssertEqual(model.statusLine, "Tracking 2 books")
    }

    @MainActor
    func testShowsThePluginTransport() {
        let model = AgentModel()
        model.pluginConnected(transport: "WebSocket", inDesignVersion: "21.0")
        XCTAssertEqual(model.pluginLine, "InDesign plugin: connected over WebSocket (InDesign 21.0)")
        model.pluginDisconnected()
        XCTAssertEqual(model.plugin, .notConnected)
    }

    func testIdentifiers() {
        XCTAssertEqual(AgentIdentity.bundleIdentifier, "dev.pieszy.bookworm")
        XCTAssertEqual(AgentIdentity.launchAgentLabel, "dev.pieszy.bookworm.agent")
        XCTAssertEqual(LinkSettings.ports, [47811, 47812, 47813])
    }
}
