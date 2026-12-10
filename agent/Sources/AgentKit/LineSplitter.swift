import Foundation

/// Splits a byte stream into lines. Reads from a pipe end anywhere: in the
/// middle of a line, or several lines at once. A line is complete at `\n`;
/// a `\r` before it is dropped, and blank lines are skipped.
public struct LineSplitter: Sendable {
    private var buffer = Data()

    public init() {}

    /// Adds bytes and returns the lines they complete.
    public mutating func append(_ chunk: Data) -> [String] {
        buffer.append(chunk)
        var lines: [String] = []
        var start = buffer.startIndex
        while let newline = buffer[start...].firstIndex(of: 0x0A) {
            if let line = Self.line(from: buffer[start..<newline]) {
                lines.append(line)
            }
            start = buffer.index(after: newline)
        }
        if start > buffer.startIndex {
            buffer = Data(buffer[start...])
        }
        return lines
    }

    /// Returns what is left once the stream has ended: a last line without
    /// its newline, if any.
    public mutating func finish() -> [String] {
        defer { buffer = Data() }
        guard let line = Self.line(from: buffer[...]) else {
            return []
        }
        return [line]
    }

    private static func line(from bytes: Data) -> String? {
        var text = String(decoding: bytes, as: UTF8.self)
        if text.hasSuffix("\r") {
            text.removeLast()
        }
        if text.allSatisfy({ $0 == " " || $0 == "\t" }) {
            return nil
        }
        return text
    }
}
