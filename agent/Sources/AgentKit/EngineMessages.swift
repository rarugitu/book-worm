import Foundation

/// The engine protocol's fixed values (prd/engine-protocol.md).
public enum EngineProtocol {
    /// The protocol version this app speaks.
    public static let version = 1
    /// The engine binary's argument that starts the stdio host.
    public static let engineArgument = "engine"
}

/// A request from the app: `{"id", "method", "params"?}`.
public struct EngineRequest: Encodable, Equatable, Sendable {
    public var id: String
    public var method: String
    /// Left out of the line when nil.
    public var params: JSONValue?

    public init(id: String, method: String, params: JSONValue? = nil) {
        self.id = id
        self.method = method
        self.params = params
    }

    /// The request as one line of JSON, without the ending newline.
    public func encodedLine() throws -> String {
        let data = try EngineCoding.makeEncoder().encode(self)
        return String(decoding: data, as: UTF8.self)
    }
}

/// An error code from the engine. Codes this app does not know are kept
/// as `other`.
public enum EngineErrorCode: Equatable, Sendable {
    case badRequest
    case unknownMethod
    case notFound
    case conflict
    case refused
    case failed
    case other(String)

    public init(_ rawValue: String) {
        switch rawValue {
        case "bad_request": self = .badRequest
        case "unknown_method": self = .unknownMethod
        case "not_found": self = .notFound
        case "conflict": self = .conflict
        case "refused": self = .refused
        case "failed": self = .failed
        default: self = .other(rawValue)
        }
    }

    public var rawValue: String {
        switch self {
        case .badRequest: return "bad_request"
        case .unknownMethod: return "unknown_method"
        case .notFound: return "not_found"
        case .conflict: return "conflict"
        case .refused: return "refused"
        case .failed: return "failed"
        case let .other(code): return code
        }
    }
}

/// An error reply from the engine: `{"code", "message"}`.
public struct EngineError: Error, Equatable, Sendable {
    public var code: EngineErrorCode
    public var message: String

    public init(code: EngineErrorCode, message: String) {
        self.code = code
        self.message = message
    }
}

extension EngineError: LocalizedError {
    public var errorDescription: String? {
        message.isEmpty ? "The engine refused the request (\(code.rawValue))." : message
    }
}

/// Errors on the app's side of the link.
public enum EngineClientError: Error, Equatable, Sendable {
    /// No engine is running to take the request.
    case notRunning
    /// The engine exited before it replied.
    case exited(code: Int32)
    /// A line on the engine's output that is neither a reply nor an event.
    case invalidMessage(String)
    /// A reply whose result does not have the shape the contract gives.
    case unexpectedResult(method: String, detail: String)
}

extension EngineClientError: LocalizedError {
    public var errorDescription: String? {
        switch self {
        case .notRunning:
            return "The engine is not running."
        case let .exited(code):
            return "The engine stopped (exit code \(code))."
        case let .invalidMessage(line):
            return "The engine sent a line BookWorm cannot read: \(line)"
        case let .unexpectedResult(method, detail):
            return "The engine's reply to \(method) was not understood: \(detail)"
        }
    }
}

/// One line from the engine's standard output.
public enum EngineMessage: Equatable, Sendable {
    /// The reply to the request with this ID.
    case reply(id: String, result: Result<JSONValue, EngineError>)
    /// An unprompted event.
    case event(name: String, data: JSONValue)

    /// Reads one line. Fields this app does not know are ignored.
    public static func parse(_ line: String) throws -> EngineMessage {
        let value: JSONValue
        do {
            value = try EngineCoding.makeDecoder().decode(JSONValue.self, from: Data(line.utf8))
        } catch {
            throw EngineClientError.invalidMessage(line)
        }
        guard case .object = value else {
            throw EngineClientError.invalidMessage(line)
        }
        if let name = value["event"]?.stringValue {
            return .event(name: name, data: value["data"] ?? .object([:]))
        }
        if let id = value["id"]?.stringValue {
            if let error = value["error"], case .object = error {
                let code = EngineErrorCode(error["code"]?.stringValue ?? "failed")
                let message = error["message"]?.stringValue ?? ""
                return .reply(id: id, result: .failure(EngineError(code: code, message: message)))
            }
            return .reply(id: id, result: .success(value["result"] ?? .object([:])))
        }
        throw EngineClientError.invalidMessage(line)
    }
}
