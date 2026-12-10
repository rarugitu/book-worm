import AgentKit
import AppKit
import SwiftUI

/// The app's one model, shared by the menu and the app delegate.
@MainActor
enum AppState {
    static let model = AgentModel()
}

@main
struct BookWormAgentApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    var body: some Scene {
        MenuBarExtra("BookWorm", systemImage: "book.closed") {
            MenuContent(model: AppState.model)
        }
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var quitting = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        // A menu-bar app: no Dock icon and no main window. The packaged app
        // also sets LSUIElement (Packaging/Info.plist).
        NSApp.setActivationPolicy(.accessory)
        AppState.model.start()
    }

    /// Quitting, from the menu or at logout, first shuts the engine down:
    /// `shutdown`, then a closed input, then a wait of up to 5 seconds.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if quitting {
            return .terminateLater
        }
        quitting = true
        let model = AppState.model
        Task { @MainActor in
            await model.quit()
            NSApp.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }
}
