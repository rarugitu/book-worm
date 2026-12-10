// swift-tools-version: 5.9
//
// BookWorm's Mac agent: a menu-bar app (PRD §8.1, §12.9). It runs the
// Rust core as a helper process, `bookworm engine`, and talks to it over
// JSON lines (prd/engine-protocol.md).
//
// - AgentKit: the protocol, the engine client and supervisor, and the
//   menu's model. It needs no running app, so the tests cover it.
// - BookWormAgent: the app and its menu, with the open panel and opening
//   reports.
//
// The engine binary is found through BOOKWORM_ENGINE, for development,
// or as the app bundle's auxiliary executable `bookworm`. It builds on
// macOS only, in CI's macos job.

import PackageDescription

let package = Package(
    name: "BookWormAgent",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "BookWormAgent", targets: ["BookWormAgent"]),
    ],
    targets: [
        .target(name: "AgentKit"),
        .executableTarget(name: "BookWormAgent", dependencies: ["AgentKit"]),
        .testTarget(name: "AgentKitTests", dependencies: ["AgentKit"]),
    ]
)
