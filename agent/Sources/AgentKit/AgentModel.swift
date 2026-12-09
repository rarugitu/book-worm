import Combine
import Foundation

/// Names BookWorm registers with macOS (decision 27 in prd/research.md).
public enum AgentIdentity {
    public static let bundleIdentifier = "dev.pieszy.bookworm"
    public static let keychainService = "dev.pieszy.bookworm"
    public static let launchAgentLabel = "dev.pieszy.bookworm.agent"
}

/// The plugin link's fixed settings. Keep in step with
/// plugin/src/protocol.js and plugin/src/config.js.
public enum LinkSettings {
    public static let ports = [47811, 47812, 47813]
    /// Relative to the home folder; readable by the owner only.
    public static let linkFile = "Library/Application Support/BookWorm/link.json"
    public static let subprotocol = "bookworm.v1"
}

/// What the menu shows.
@MainActor
public final class AgentModel: ObservableObject {
    public enum PluginState: Equatable {
        case notConnected
        case connected(transport: String, inDesignVersion: String)
    }

    @Published public private(set) var trackedBooks: [String] = []
    @Published public private(set) var plugin: PluginState = .notConnected

    public init() {}

    public var statusLine: String {
        switch trackedBooks.count {
        case 0:
            return "No books tracked yet"
        case 1:
            return "Tracking 1 book"
        default:
            return "Tracking \(trackedBooks.count) books"
        }
    }

    public var pluginLine: String {
        switch plugin {
        case .notConnected:
            return "InDesign plugin: not connected"
        case let .connected(transport, version):
            return "InDesign plugin: connected over \(transport) (InDesign \(version))"
        }
    }

    public func track(book: String) {
        if !trackedBooks.contains(book) {
            trackedBooks.append(book)
        }
    }

    public func pluginConnected(transport: String, inDesignVersion: String) {
        plugin = .connected(transport: transport, inDesignVersion: inDesignVersion)
    }

    public func pluginDisconnected() {
        plugin = .notConnected
    }
}
