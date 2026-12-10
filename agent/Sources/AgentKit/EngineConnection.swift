import Foundation

/// One running engine: sends requests, matches replies to them by `id`,
/// and passes events on. When the engine exits, every call still waiting
/// fails with `EngineClientError.exited`.
@MainActor
public final class EngineConnection {
    public var onEvent: (@MainActor (EngineEvent) -> Void)?
    public var onLog: (@MainActor (String) -> Void)?
    public var onExit: (@MainActor (Int32) -> Void)?

    /// True from `start()` until the engine exits.
    public private(set) var isOpen = false

    private let transport: any EngineTransport
    private var pending: [String: CheckedContinuation<JSONValue, Error>] = [:]
    private var lastID = 0

    public init(transport: any EngineTransport) {
        self.transport = transport
        transport.onLine = { [weak self] line in
            self?.receive(line)
        }
        transport.onLog = { [weak self] line in
            self?.onLog?(line)
        }
        transport.onExit = { [weak self] status in
            self?.closed(status: status)
        }
    }

    public func start() throws {
        try transport.start()
        isOpen = true
    }

    /// Sends a request and waits for its reply's `result`. An error reply
    /// throws `EngineError`.
    public func call(_ method: String, params: JSONValue? = nil) async throws -> JSONValue {
        guard isOpen else {
            throw EngineClientError.notRunning
        }
        let id = nextID()
        let line = try EngineRequest(id: id, method: method, params: params).encodedLine()
        return try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<JSONValue, Error>) in
            pending[id] = continuation
            do {
                try transport.send(line)
            } catch {
                pending[id] = nil
                continuation.resume(throwing: error)
            }
        }
    }

    /// Like `call`, and decodes the result.
    public func call<T: Decodable>(_ method: String, params: JSONValue? = nil, as type: T.Type) async throws -> T {
        let result = try await call(method, params: params)
        do {
            return try result.decode(type)
        } catch {
            throw EngineClientError.unexpectedResult(method: method, detail: String(describing: error))
        }
    }

    /// Sends a request without waiting for its reply, which is dropped.
    public func notify(_ method: String, params: JSONValue? = nil) throws {
        guard isOpen else {
            throw EngineClientError.notRunning
        }
        try transport.send(EngineRequest(id: nextID(), method: method, params: params).encodedLine())
    }

    public func closeInput() {
        transport.closeInput()
    }

    public func terminate() {
        transport.terminate()
    }

    private func nextID() -> String {
        lastID += 1
        return "r\(lastID)"
    }

    private func receive(_ line: String) {
        let message: EngineMessage
        do {
            message = try EngineMessage.parse(line)
        } catch {
            onLog?("Unreadable line from the engine: \(line)")
            return
        }
        switch message {
        case let .reply(id, result):
            guard let continuation = pending.removeValue(forKey: id) else {
                return
            }
            switch result {
            case let .success(value):
                continuation.resume(returning: value)
            case let .failure(error):
                continuation.resume(throwing: error)
            }
        case let .event(name, data):
            onEvent?(EngineEvent(name: name, data: data))
        }
    }

    private func closed(status: Int32) {
        isOpen = false
        let waiting = pending
        pending = [:]
        for continuation in waiting.values {
            continuation.resume(throwing: EngineClientError.exited(code: status))
        }
        onExit?(status)
    }
}
