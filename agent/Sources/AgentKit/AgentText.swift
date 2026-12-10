import Foundation

/// The words the menu shows. Pure functions, so tests can check them.
public enum AgentText {
    public static func engineLine(_ state: EngineState) -> String {
        switch state {
        case .idle, .starting:
            return "Engine: starting…"
        case .running:
            return "Engine: running"
        case let .restarting(delay, exitCode):
            let seconds = Int(delay.rounded())
            if let exitCode {
                return "Engine: stopped (exit code \(exitCode)), restarting in \(seconds) s"
            }
            return "Engine: could not start, trying again in \(seconds) s"
        case .missing:
            return "Engine: not found"
        case .stopped:
            return "Engine: stopped"
        }
    }

    public static func pluginLine(_ plugin: PluginState) -> String {
        switch plugin {
        case .notConnected:
            return "InDesign plugin: not connected"
        case let .connected(info):
            var line = "InDesign plugin: connected"
            if let transport = info.transport {
                line += " over \(transportName(transport))"
            }
            if let indesign = info.indesign {
                line += " (InDesign \(indesign))"
            }
            return line
        }
    }

    public static func transportName(_ transport: String) -> String {
        switch transport.lowercased() {
        case "websocket": return "WebSocket"
        case "http": return "HTTP"
        default: return transport
        }
    }

    public static func projectsLine(count: Int) -> String {
        switch count {
        case 0: return "No books tracked yet"
        case 1: return "Tracking 1 book"
        default: return "Tracking \(count) books"
        }
    }

    /// One project's line: its name, then what it is doing, its error, or
    /// when it was last saved.
    public static func projectLine(
        _ project: ProjectStatus,
        progress: SnapshotProgress?,
        timeZone: TimeZone = .current,
        locale: Locale = .current
    ) -> String {
        var line = "\(project.name) — "
        if let progress {
            line += progressText(progress)
        } else if let error = project.lastError {
            line += "error: \(error)"
        } else if let last = project.lastSnapshot {
            line += time(last.time, timeZone: timeZone, locale: locale)
        } else {
            line += "no snapshot yet"
        }
        if project.paused {
            line += " · paused"
        }
        if project.remote?.lastPushOk == false {
            line += " · push failed"
        }
        return line
    }

    public static func progressText(_ progress: SnapshotProgress) -> String {
        let stage: String
        switch progress.stage {
        case "start": stage = "Starting"
        case "scan": stage = "Scanning"
        case "stage": stage = "Copying files"
        case "extract": stage = "Extracting text"
        case "commit": stage = "Saving"
        case "push": stage = "Pushing"
        default: stage = progress.stage.isEmpty ? "Working" : progress.stage
        }
        if let done = progress.done, let total = progress.total {
            return "\(stage) \(done) of \(total)"
        }
        return "\(stage)…"
    }

    public static func time(_ date: Date, timeZone: TimeZone = .current, locale: Locale = .current) -> String {
        let formatter = DateFormatter()
        formatter.locale = locale
        formatter.timeZone = timeZone
        formatter.dateStyle = .medium
        formatter.timeStyle = .short
        formatter.doesRelativeDateFormatting = true
        return formatter.string(from: date)
    }

    /// What a finished `snapshot` request says, given project names by ID.
    public static func snapshotNotice(_ results: [SnapshotResult], names: [String: String]) -> AgentNotice {
        if results.isEmpty {
            return AgentNotice(.info, "No books to snapshot.")
        }
        if results.count == 1 {
            let result = results[0]
            let name = names[result.project] ?? result.project
            return AgentNotice(result.error == nil ? .info : .error, "\(name): \(resultText(result))")
        }
        let failed = results.filter { $0.error != nil }.count
        let unchanged = results.filter { $0.error == nil && $0.unchanged }.count
        let saved = results.count - failed - unchanged
        var parts: [String] = []
        if saved > 0 { parts.append("\(saved) saved") }
        if unchanged > 0 { parts.append("\(unchanged) unchanged") }
        if failed > 0 { parts.append("\(failed) failed") }
        return AgentNotice(failed == 0 ? .info : .error, "Snapshot done: " + parts.joined(separator: ", "))
    }

    /// One snapshot result in words.
    public static func resultText(_ result: SnapshotResult) -> String {
        if let error = result.error {
            return "snapshot failed: \(error)"
        }
        if result.unchanged {
            return "nothing changed"
        }
        var text = "saved, \(result.changed) of \(result.files) files changed"
        if result.textPending > 0 {
            text += ", text pending for \(result.textPending)"
        }
        if result.pushed == false {
            text += ", push failed (tried again next time)"
        }
        if !result.warnings.isEmpty {
            text += result.warnings.count == 1 ? ", 1 warning" : ", \(result.warnings.count) warnings"
        }
        return text
    }
}
