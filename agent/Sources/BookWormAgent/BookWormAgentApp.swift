import AgentKit
import AppKit
import SwiftUI

@main
struct BookWormAgentApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var model = AgentModel()

    var body: some Scene {
        MenuBarExtra("BookWorm", systemImage: "book.closed") {
            MenuContent(model: model)
        }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        // A menu-bar app: no Dock icon and no main window. The packaged app
        // also sets LSUIElement (Packaging/Info.plist).
        NSApp.setActivationPolicy(.accessory)
    }
}
