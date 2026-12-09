// swift-tools-version: 5.9
//
// BookWorm's Mac agent: a menu-bar app (PRD §8.1, §12.9). This skeleton
// shows the menu; the Rust core, the plugin link and storage come next
// (prd/plan.md). It builds on macOS only, in CI's macos job.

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
