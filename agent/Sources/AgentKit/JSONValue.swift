import Foundation

/// Any JSON value. Requests carry their parameters as one, and replies and
/// events arrive as one before they are decoded into typed models.
public enum JSONValue: Equatable, Sendable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    /// The value under `key` when this is an object.
    public subscript(key: String) -> JSONValue? {
        if case let .object(fields) = self {
            return fields[key]
        }
        return nil
    }

    public var stringValue: String? {
        if case let .string(text) = self {
            return text
        }
        return nil
    }

    /// The value as words for people: a string as it is, an object by its
    /// `message` or `version` field, anything else as compact JSON. Nil
    /// for `null`.
    public var text: String? {
        switch self {
        case .null:
            return nil
        case let .string(text):
            return text
        case let .bool(flag):
            return flag ? "true" : "false"
        case .number, .array:
            return compactJSON
        case let .object(fields):
            if let message = fields["message"]?.stringValue {
                return message
            }
            if let version = fields["version"]?.stringValue {
                return version
            }
            return compactJSON
        }
    }

    /// The value as one line of JSON with sorted keys.
    public var compactJSON: String {
        guard let data = try? EngineCoding.makeEncoder().encode(self) else {
            return ""
        }
        return String(decoding: data, as: UTF8.self)
    }

    /// Decodes a typed model from this value, with the protocol's dates.
    public func decode<T: Decodable>(_ type: T.Type) throws -> T {
        let data = try EngineCoding.makeEncoder().encode(self)
        return try EngineCoding.makeDecoder().decode(type, from: data)
    }
}

extension JSONValue: Codable {
    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() {
            self = .null
        } else if let flag = try? container.decode(Bool.self) {
            self = .bool(flag)
        } else if let number = try? container.decode(Double.self) {
            self = .number(number)
        } else if let text = try? container.decode(String.self) {
            self = .string(text)
        } else if let items = try? container.decode([JSONValue].self) {
            self = .array(items)
        } else if let fields = try? container.decode([String: JSONValue].self) {
            self = .object(fields)
        } else {
            throw DecodingError.dataCorruptedError(
                in: container, debugDescription: "Not a JSON value")
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .null:
            try container.encodeNil()
        case let .bool(flag):
            try container.encode(flag)
        case let .number(number):
            // Whole numbers go out without a decimal point, so `limit: 50`
            // stays an integer on the engine's side.
            if number.rounded() == number, abs(number) < 9_007_199_254_740_992 {
                try container.encode(Int64(number))
            } else {
                try container.encode(number)
            }
        case let .string(text):
            try container.encode(text)
        case let .array(items):
            try container.encode(items)
        case let .object(fields):
            try container.encode(fields)
        }
    }
}

extension JSONValue: ExpressibleByBooleanLiteral {
    public init(booleanLiteral value: Bool) {
        self = .bool(value)
    }
}

extension JSONValue: ExpressibleByIntegerLiteral {
    public init(integerLiteral value: Int) {
        self = .number(Double(value))
    }
}

extension JSONValue: ExpressibleByFloatLiteral {
    public init(floatLiteral value: Double) {
        self = .number(value)
    }
}

extension JSONValue: ExpressibleByStringLiteral {
    public init(stringLiteral value: String) {
        self = .string(value)
    }
}

extension JSONValue: ExpressibleByArrayLiteral {
    public init(arrayLiteral elements: JSONValue...) {
        self = .array(elements)
    }
}

extension JSONValue: ExpressibleByDictionaryLiteral {
    public init(dictionaryLiteral elements: (String, JSONValue)...) {
        var fields: [String: JSONValue] = [:]
        for (key, value) in elements {
            fields[key] = value
        }
        self = .object(fields)
    }
}

/// Encoders, decoders and dates as the engine protocol uses them.
public enum EngineCoding {
    /// One line, sorted keys, slashes left as they are.
    public static func makeEncoder() -> JSONEncoder {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return encoder
    }

    /// Reads times as RFC 3339, as `2026-12-10T08:00:00Z`.
    public static func makeDecoder() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .custom { decoder in
            let container = try decoder.singleValueContainer()
            let text = try container.decode(String.self)
            guard let date = parseDate(text) else {
                throw DecodingError.dataCorruptedError(
                    in: container, debugDescription: "Not an RFC 3339 time: \(text)")
            }
            return date
        }
        return decoder
    }

    /// Parses an RFC 3339 time, with or without fractional seconds.
    public static func parseDate(_ text: String) -> Date? {
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        if let date = plain.date(from: text) {
            return date
        }
        let fractional = ISO8601DateFormatter()
        fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return fractional.date(from: text)
    }

    /// Formats a time in UTC with a `Z`.
    public static func formatDate(_ date: Date) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        return formatter.string(from: date)
    }
}
