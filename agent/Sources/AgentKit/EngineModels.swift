import Foundation

// Typed models of the shapes in prd/engine-protocol.md that the app uses.
// Decoding is lenient: unknown fields are ignored, and a missing or odd
// optional field takes a default instead of failing the whole reply.

extension KeyedDecodingContainer {
    /// The value under `key`, or nil when it is missing, null or of
    /// another type.
    fileprivate func lenient<T: Decodable>(_ type: T.Type, _ key: Key) -> T? {
        try? decodeIfPresent(type, forKey: key)
    }

    /// The value under `key` as words for people (see `JSONValue.text`).
    fileprivate func text(_ key: Key) -> String? {
        lenient(JSONValue.self, key)?.text
    }
}

/// A project's latest snapshot, as `lastSnapshot` in `ProjectStatus`.
public struct SnapshotSummary: Decodable, Equatable, Sendable {
    public var id: String
    public var time: Date
    /// `daily`, `request` or `catch-up`.
    public var trigger: String
    public var label: String?

    public init(id: String, time: Date, trigger: String, label: String? = nil) {
        self.id = id
        self.time = time
        self.trigger = trigger
        self.label = label
    }

    private enum CodingKeys: String, CodingKey {
        case id, time, trigger, label
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        time = try container.decode(Date.self, forKey: .time)
        trigger = container.lenient(String.self, .trigger) ?? ""
        label = container.lenient(String.self, .label)
    }
}

/// A project's remote, as `remote` in `ProjectStatus`.
public struct RemoteStatus: Decodable, Equatable, Sendable {
    public var configured: Bool
    public var lastPush: Date?
    public var lastPushOk: Bool?

    public init(configured: Bool, lastPush: Date? = nil, lastPushOk: Bool? = nil) {
        self.configured = configured
        self.lastPush = lastPush
        self.lastPushOk = lastPushOk
    }

    private enum CodingKeys: String, CodingKey {
        case configured, lastPush, lastPushOk
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        configured = container.lenient(Bool.self, .configured) ?? false
        lastPush = container.lenient(Date.self, .lastPush)
        lastPushOk = container.lenient(Bool.self, .lastPushOk)
    }
}

/// `ProjectStatus` in the contract.
public struct ProjectStatus: Decodable, Equatable, Sendable, Identifiable {
    public var id: String
    public var name: String
    public var folder: String
    public var paused: Bool
    public var lastSnapshot: SnapshotSummary?
    public var nextDue: Date?
    public var textPending: Int
    public var lastError: String?
    public var remote: RemoteStatus?

    public init(
        id: String,
        name: String,
        folder: String,
        paused: Bool = false,
        lastSnapshot: SnapshotSummary? = nil,
        nextDue: Date? = nil,
        textPending: Int = 0,
        lastError: String? = nil,
        remote: RemoteStatus? = nil
    ) {
        self.id = id
        self.name = name
        self.folder = folder
        self.paused = paused
        self.lastSnapshot = lastSnapshot
        self.nextDue = nextDue
        self.textPending = textPending
        self.lastError = lastError
        self.remote = remote
    }

    private enum CodingKeys: String, CodingKey {
        case id, name, folder, paused, lastSnapshot, nextDue, textPending, lastError, remote
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        name = container.lenient(String.self, .name) ?? id
        folder = container.lenient(String.self, .folder) ?? ""
        paused = container.lenient(Bool.self, .paused) ?? false
        lastSnapshot = container.lenient(SnapshotSummary.self, .lastSnapshot)
        nextDue = container.lenient(Date.self, .nextDue)
        textPending = container.lenient(Int.self, .textPending) ?? 0
        lastError = container.text(.lastError)
        remote = container.lenient(RemoteStatus.self, .remote)
    }
}

/// `SnapshotResult` in the contract.
public struct SnapshotResult: Decodable, Equatable, Sendable {
    public var project: String
    /// Nil when nothing changed or the snapshot failed.
    public var snapshot: String?
    public var unchanged: Bool
    public var files: Int
    public var changed: Int
    public var textPending: Int
    /// Nil when no remote is set; false when the push failed.
    public var pushed: Bool?
    public var warnings: [String]
    public var error: String?

    public init(
        project: String,
        snapshot: String? = nil,
        unchanged: Bool = false,
        files: Int = 0,
        changed: Int = 0,
        textPending: Int = 0,
        pushed: Bool? = nil,
        warnings: [String] = [],
        error: String? = nil
    ) {
        self.project = project
        self.snapshot = snapshot
        self.unchanged = unchanged
        self.files = files
        self.changed = changed
        self.textPending = textPending
        self.pushed = pushed
        self.warnings = warnings
        self.error = error
    }

    private enum CodingKeys: String, CodingKey {
        case project, snapshot, unchanged, files, changed, textPending, pushed, warnings, error
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        project = try container.decode(String.self, forKey: .project)
        snapshot = container.lenient(String.self, .snapshot)
        unchanged = container.lenient(Bool.self, .unchanged) ?? false
        files = container.lenient(Int.self, .files) ?? 0
        changed = container.lenient(Int.self, .changed) ?? 0
        textPending = container.lenient(Int.self, .textPending) ?? 0
        pushed = container.lenient(Bool.self, .pushed)
        warnings = container.lenient([String].self, .warnings) ?? []
        error = container.text(.error)
    }
}

/// The connected plugin, as `plugin` in `status` and in the `plugin` event.
public struct PluginInfo: Decodable, Equatable, Sendable {
    /// `websocket` or `http`.
    public var transport: String?
    /// The plugin's version.
    public var plugin: String?
    /// InDesign's version.
    public var indesign: String?

    public init(transport: String? = nil, plugin: String? = nil, indesign: String? = nil) {
        self.transport = transport
        self.plugin = plugin
        self.indesign = indesign
    }

    private enum CodingKeys: String, CodingKey {
        case transport, plugin, indesign
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        transport = container.text(.transport)
        plugin = container.text(.plugin)
        indesign = container.text(.indesign)
    }
}

/// The `status` result.
public struct EngineStatus: Decodable, Equatable, Sendable {
    public var engine: String?
    public var protocolVersion: Int?
    public var dataDir: String?
    /// Nil when no plugin is connected.
    public var plugin: PluginInfo?
    public var projects: [ProjectStatus]
    public var busy: Bool

    public init(
        engine: String? = nil,
        protocolVersion: Int? = nil,
        dataDir: String? = nil,
        plugin: PluginInfo? = nil,
        projects: [ProjectStatus] = [],
        busy: Bool = false
    ) {
        self.engine = engine
        self.protocolVersion = protocolVersion
        self.dataDir = dataDir
        self.plugin = plugin
        self.projects = projects
        self.busy = busy
    }

    private enum CodingKeys: String, CodingKey {
        case engine
        case protocolVersion = "protocol"
        case dataDir, plugin, projects, busy
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        engine = container.text(.engine)
        protocolVersion = container.lenient(Int.self, .protocolVersion)
        dataDir = container.lenient(String.self, .dataDir)
        plugin = container.lenient(PluginInfo.self, .plugin)
        projects = try container.decodeIfPresent([ProjectStatus].self, forKey: .projects) ?? []
        busy = container.lenient(Bool.self, .busy) ?? false
    }
}

/// The `projects.list` result.
public struct ProjectList: Decodable, Equatable, Sendable {
    public var projects: [ProjectStatus]
}

/// The `projects.add` result.
public struct AddedProject: Decodable, Equatable, Sendable {
    public var project: ProjectStatus
    public var warnings: [String]

    private enum CodingKeys: String, CodingKey {
        case project, warnings
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        project = try container.decode(ProjectStatus.self, forKey: .project)
        warnings = container.lenient([String].self, .warnings) ?? []
    }
}

/// The `snapshot` result.
public struct SnapshotReply: Decodable, Equatable, Sendable {
    public var results: [SnapshotResult]
}

/// The `compare` result. `summary` stays raw: it is `bookworm.diff/1`'s.
public struct CompareReply: Decodable, Equatable, Sendable {
    /// Path of the Markdown report.
    public var markdown: String
    /// Path of the JSON report.
    public var json: String?
    public var summary: JSONValue?
}

/// The `ready` event.
public struct ReadyInfo: Decodable, Equatable, Sendable {
    public var engine: String?
    public var protocolVersion: Int?
    public var dataDir: String?

    public init(engine: String? = nil, protocolVersion: Int? = nil, dataDir: String? = nil) {
        self.engine = engine
        self.protocolVersion = protocolVersion
        self.dataDir = dataDir
    }

    private enum CodingKeys: String, CodingKey {
        case engine
        case protocolVersion = "protocol"
        case dataDir
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        engine = container.text(.engine)
        protocolVersion = container.lenient(Int.self, .protocolVersion)
        dataDir = container.lenient(String.self, .dataDir)
    }
}

/// The `plugin` event.
public struct PluginEvent: Decodable, Equatable, Sendable {
    public var connected: Bool
    public var info: PluginInfo

    public init(connected: Bool, info: PluginInfo = PluginInfo()) {
        self.connected = connected
        self.info = info
    }

    private enum CodingKeys: String, CodingKey {
        case connected
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        connected = try container.decode(Bool.self, forKey: .connected)
        info = try PluginInfo(from: decoder)
    }
}

/// The `snapshot.started` event.
public struct SnapshotStarted: Decodable, Equatable, Sendable {
    public var project: String
    /// `daily`, `request` or `catch-up`.
    public var trigger: String?

    public init(project: String, trigger: String? = nil) {
        self.project = project
        self.trigger = trigger
    }
}

/// The `snapshot.progress` event.
public struct SnapshotProgress: Decodable, Equatable, Sendable {
    public var project: String
    /// `scan`, `stage`, `extract`, `commit` or `push`. The app uses `start`
    /// itself between `snapshot.started` and the first progress event.
    public var stage: String
    public var done: Int?
    public var total: Int?
    public var file: String?

    public init(project: String, stage: String, done: Int? = nil, total: Int? = nil, file: String? = nil) {
        self.project = project
        self.stage = stage
        self.done = done
        self.total = total
        self.file = file
    }

    private enum CodingKeys: String, CodingKey {
        case project, stage, done, total, file
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        project = try container.decode(String.self, forKey: .project)
        stage = container.lenient(String.self, .stage) ?? ""
        done = container.lenient(Int.self, .done)
        total = container.lenient(Int.self, .total)
        file = container.lenient(String.self, .file)
    }
}

/// The `warning` event.
public struct EngineWarning: Decodable, Equatable, Sendable {
    public var project: String?
    public var message: String

    public init(project: String? = nil, message: String) {
        self.project = project
        self.message = message
    }
}

private struct SnapshotFinishedData: Decodable {
    var result: SnapshotResult
}

private struct FatalData: Decodable {
    var message: String
}

/// An event, typed. An event this app does not know, or a known one whose
/// data does not decode, is kept as `other`.
public enum EngineEvent: Equatable, Sendable {
    case ready(ReadyInfo)
    case plugin(PluginEvent)
    case snapshotStarted(SnapshotStarted)
    case snapshotProgress(SnapshotProgress)
    case snapshotFinished(SnapshotResult)
    case warning(EngineWarning)
    case fatal(message: String)
    case other(name: String, data: JSONValue)

    public init(name: String, data: JSONValue) {
        do {
            switch name {
            case "ready":
                self = try .ready(data.decode(ReadyInfo.self))
            case "plugin":
                self = try .plugin(data.decode(PluginEvent.self))
            case "snapshot.started":
                self = try .snapshotStarted(data.decode(SnapshotStarted.self))
            case "snapshot.progress":
                self = try .snapshotProgress(data.decode(SnapshotProgress.self))
            case "snapshot.finished":
                self = try .snapshotFinished(data.decode(SnapshotFinishedData.self).result)
            case "warning":
                self = try .warning(data.decode(EngineWarning.self))
            case "fatal":
                self = try .fatal(message: data.decode(FatalData.self).message)
            default:
                self = .other(name: name, data: data)
            }
        } catch {
            self = .other(name: name, data: data)
        }
    }
}
