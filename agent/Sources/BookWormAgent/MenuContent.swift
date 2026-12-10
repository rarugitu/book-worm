import AgentKit
import AppKit
import SwiftUI

/// The menu-bar menu: the engine and plugin, each book with its own
/// submenu, and the actions.
@MainActor
struct MenuContent: View {
    @ObservedObject var model: AgentModel

    var body: some View {
        Group {
            Text(model.engineLine)
            Text(model.pluginLine)
            if model.engineState == .missing || model.engineState == .stopped {
                Button("Start Engine") {
                    model.start()
                }
            }
        }
        Divider()
        Group {
            Text(model.projectsLine)
            ForEach(model.projects) { project in
                projectMenu(project)
            }
        }
        Divider()
        Group {
            Button("Snapshot Now") {
                Task { await model.snapshotNow() }
            }
            .disabled(!model.canAct || model.isBusy || model.projects.isEmpty)
            Button("Add Book Folder…") {
                chooseFolder()
            }
            .disabled(!model.canAct)
        }
        if let notice = model.notice {
            Divider()
            Text(notice.text)
        }
        Divider()
        Button("Quit BookWorm") {
            // The app delegate shuts the engine down first.
            NSApplication.shared.terminate(nil)
        }
        .keyboardShortcut("q")
    }

    private func projectMenu(_ project: ProjectStatus) -> some View {
        Menu(model.projectLine(project)) {
            Text(project.folder)
            if let error = project.lastError {
                Text("Error: " + error)
            }
            if let result = model.lastResults[project.id] {
                Text("Last snapshot: " + AgentText.resultText(result))
            }
            Divider()
            Button("Snapshot Now") {
                Task { await model.snapshotNow(project: project.id) }
            }
            .disabled(!model.canAct || model.isBusy)
            Button("Compare Last Two") {
                Task { await compare(project) }
            }
            .disabled(!model.canAct || project.lastSnapshot == nil)
        }
    }

    private func compare(_ project: ProjectStatus) async {
        if let report = await model.compareLastTwo(project: project.id) {
            _ = NSWorkspace.shared.open(report)
        }
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.title = "Add Book Folder"
        panel.message = "Choose the folder that holds a book's InDesign files."
        panel.prompt = "Add"
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = false
        panel.allowsMultipleSelection = false
        // A menu-bar app is not active; bring the panel to the front.
        NSApp.activate()
        guard panel.runModal() == .OK, let folder = panel.url else { return }
        Task { await model.addProject(folder: folder) }
    }
}
