import AppKit
import SwiftUI

/// The menu-bar menu. Actions that need the Rust core stay disabled until
/// it is wired in.
public struct MenuContent: View {
    @ObservedObject private var model: AgentModel

    public init(model: AgentModel) {
        self.model = model
    }

    public var body: some View {
        Text(model.statusLine)
        Text(model.pluginLine)
        Divider()
        Button("Snapshot Now") {}
            .disabled(true)
        Button("Track a Book…") {}
            .disabled(true)
        Button("Compare Versions…") {}
            .disabled(true)
        Divider()
        Button("Quit BookWorm") {
            NSApplication.shared.terminate(nil)
        }
        .keyboardShortcut("q")
    }
}
