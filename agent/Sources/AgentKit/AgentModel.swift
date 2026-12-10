import Combine
import Foundation

/// Whether the InDesign plugin is connected to the engine.
public enum PluginState: Equatable, Sendable {
    case notConnected
    case connected(PluginInfo)
}

/// A short message for the menu: the outcome of the last action, or what
/// went wrong.
public struct AgentNotice: Equatable, Sendable {
    public enum Kind: Equatable, Sendable {
        case info
        case warning
        case error
    }

    public var kind: Kind
    public var text: String

    public init(_ kind: Kind, _ text: String) {
        self.kind = kind
        self.text = text
    }
}

/// What the menu shows, driven by the engine.
@MainActor
public final class AgentModel: ObservableObject {
    @Published public private(set) var engineState: EngineState
    @Published public private(set) var plugin: PluginState = .notConnected
    @Published public private(set) var projects: [ProjectStatus] = []
    /// The engine's `busy` from the last status, or true from a snapshot
    /// request until the next status.
    @Published public private(set) var engineBusy = false
    /// Snapshots under way, by project ID.
    @Published public private(set) var progress: [String: SnapshotProgress] = [:]
    /// The latest finished snapshot of each project, by project ID.
    @Published public private(set) var lastResults: [String: SnapshotResult] = [:]
    @Published public private(set) var notice: AgentNotice?

    /// The engine's standard error, newest last, for diagnosis.
    public private(set) var engineLog: [String] = []
    public static let engineLogLimit = 200

    private let supervisor: EngineSupervisor
    /// A `fatal` event's message, shown when the exit that follows comes.
    private var fatalMessage: String?

    public init(supervisor: EngineSupervisor) {
        self.supervisor = supervisor
        engineState = supervisor.state
        supervisor.onStateChange = { [weak self] state in
            self?.engineStateChanged(state)
        }
        supervisor.onEvent = { [weak self] event in
            self?.handle(event)
        }
        supervisor.onExit = { [weak self] status in
            self?.engineExited(status: status)
        }
        supervisor.onLog = { [weak self] line in
            self?.appendLog(line)
        }
    }

    /// A model over the real engine binary.
    public convenience init() {
        self.init(supervisor: EngineSupervisor.live())
    }

    // MARK: Lines for the menu

    public var engineLine: String {
        AgentText.engineLine(engineState)
    }

    public var pluginLine: String {
        AgentText.pluginLine(plugin)
    }

    public var projectsLine: String {
        AgentText.projectsLine(count: projects.count)
    }

    public func projectLine(_ project: ProjectStatus) -> String {
        AgentText.projectLine(project, progress: progress[project.id])
    }

    /// True when the engine can take requests.
    public var canAct: Bool {
        engineState == .running
    }

    /// True while a snapshot runs or waits.
    public var isBusy: Bool {
        engineBusy || !progress.isEmpty
    }

    // MARK: Actions

    /// Starts the engine. After `missing` it looks for the binary again.
    public func start() {
        supervisor.start()
    }

    /// Reads `status` and shows it.
    public func refresh() async {
        do {
            let status = try await supervisor.call("status", as: EngineStatus.self)
            apply(status)
        } catch EngineClientError.exited, EngineClientError.notRunning {
            // The exit itself is shown; a restart refreshes again on ready.
        } catch {
            show(error)
        }
    }

    /// Takes a snapshot of one project, or of every project that is not
    /// paused.
    public func snapshotNow(project: String? = nil) async {
        var params: JSONValue?
        if let project {
            params = .object(["projects": .array([.string(project)])])
        }
        engineBusy = true
        do {
            let reply = try await supervisor.call("snapshot", params: params, as: SnapshotReply.self)
            notice = AgentText.snapshotNotice(reply.results, names: projectNames)
        } catch {
            // The status read below corrects this when the engine is busy.
            engineBusy = !progress.isEmpty
            show(error)
        }
        await refresh()
    }

    /// Makes a folder a project.
    public func addProject(folder: URL) async {
        do {
            let reply = try await supervisor.call(
                "projects.add", params: .object(["folder": .string(folder.path)]), as: AddedProject.self)
            upsert(reply.project)
            if reply.warnings.isEmpty {
                notice = AgentNotice(.info, "Tracking \(reply.project.name)")
            } else {
                let warnings = reply.warnings.joined(separator: " ")
                notice = AgentNotice(.warning, "Tracking \(reply.project.name). \(warnings)")
            }
        } catch {
            show(error)
        }
    }

    /// Compares a project's latest snapshot with the one before it and
    /// returns the Markdown report, or nil when that failed.
    public func compareLastTwo(project: String) async -> URL? {
        do {
            let reply = try await supervisor.call(
                "compare",
                params: .object(["project": .string(project), "old": "previous", "new": "latest"]),
                as: CompareReply.self)
            let name = projectNames[project] ?? project
            notice = AgentNotice(.info, "\(name): report ready")
            return URL(fileURLWithPath: reply.markdown)
        } catch {
            show(error)
            return nil
        }
    }

    /// Asks the engine to shut down and waits until it has.
    public func quit() async {
        await supervisor.shutdown()
    }

    // MARK: Engine callbacks

    private func engineStateChanged(_ state: EngineState) {
        engineState = state
        if state == .missing {
            notice = AgentNotice(
                .error,
                "The bookworm engine was not found. Reinstall BookWorm, or set \(EngineLocator.environmentKey).")
        }
    }

    private func handle(_ event: EngineEvent) {
        switch event {
        case let .ready(info):
            fatalMessage = nil
            if notice?.kind == .error {
                notice = nil
            }
            if let version = info.protocolVersion, version != EngineProtocol.version {
                notice = AgentNotice(
                    .warning,
                    "The engine speaks protocol \(version); this app expects \(EngineProtocol.version).")
            }
            Task { await self.refresh() }
        case let .plugin(event):
            plugin = event.connected ? .connected(event.info) : .notConnected
        case let .snapshotStarted(started):
            engineBusy = true
            progress[started.project] = SnapshotProgress(project: started.project, stage: "start")
        case let .snapshotProgress(update):
            progress[update.project] = update
        case let .snapshotFinished(result):
            progress[result.project] = nil
            lastResults[result.project] = result
            if let error = result.error {
                let name = projectNames[result.project] ?? result.project
                notice = AgentNotice(.error, "\(name): snapshot failed: \(error)")
            }
            Task { await self.refresh() }
        case let .warning(warning):
            notice = AgentNotice(.warning, warning.message)
        case let .fatal(message):
            fatalMessage = message
            notice = AgentNotice(.error, "The engine stopped: \(message)")
        case .other:
            break
        }
    }

    private func engineExited(status: Int32) {
        plugin = .notConnected
        progress = [:]
        engineBusy = false
        if supervisor.isStopping {
            return
        }
        if let fatalMessage {
            notice = AgentNotice(.error, "The engine stopped: \(fatalMessage)")
        } else {
            notice = AgentNotice(.error, "The engine stopped (exit code \(status)). BookWorm starts it again.")
        }
        fatalMessage = nil
    }

    private func appendLog(_ line: String) {
        engineLog.append(line)
        if engineLog.count > Self.engineLogLimit {
            engineLog.removeFirst(engineLog.count - Self.engineLogLimit)
        }
    }

    // MARK: Helpers

    private var projectNames: [String: String] {
        var names: [String: String] = [:]
        for project in projects {
            names[project.id] = project.name
        }
        return names
    }

    private func apply(_ status: EngineStatus) {
        projects = status.projects
        engineBusy = status.busy
        plugin = status.plugin.map { PluginState.connected($0) } ?? .notConnected
        if !status.busy {
            progress = [:]
        }
    }

    private func upsert(_ project: ProjectStatus) {
        if let index = projects.firstIndex(where: { $0.id == project.id }) {
            projects[index] = project
        } else {
            projects.append(project)
        }
    }

    private func show(_ error: Error) {
        if case .exited? = error as? EngineClientError {
            // The exit is shown already, with a fatal message if there was one.
            return
        }
        notice = AgentNotice(.error, error.localizedDescription)
    }
}
