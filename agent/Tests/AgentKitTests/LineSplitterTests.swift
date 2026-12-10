import XCTest

@testable import AgentKit

final class LineSplitterTests: XCTestCase {
    func testJoinsALineReadInPieces() {
        var splitter = LineSplitter()
        XCTAssertEqual(splitter.append(Data(#"{"id":"r1","#.utf8)), [])
        XCTAssertEqual(splitter.append(Data(#""result""#.utf8)), [])
        XCTAssertEqual(splitter.append(Data(":{}}\n".utf8)), [#"{"id":"r1","result":{}}"#])
    }

    func testSplitsSeveralLinesInOneRead() {
        var splitter = LineSplitter()
        XCTAssertEqual(splitter.append(Data("one\ntwo\nthr".utf8)), ["one", "two"])
        XCTAssertEqual(splitter.append(Data("ee\n".utf8)), ["three"])
    }

    func testDropsCarriageReturnsAndBlankLines() {
        var splitter = LineSplitter()
        XCTAssertEqual(splitter.append(Data("a\r\n\n  \nb\n".utf8)), ["a", "b"])
    }

    func testKeepsACharacterSplitBetweenReads() {
        var splitter = LineSplitter()
        let bytes = Array("Łódź\n".utf8)
        XCTAssertEqual(splitter.append(Data(bytes[0..<1])), [])
        XCTAssertEqual(splitter.append(Data(bytes[1...])), ["Łódź"])
    }

    func testReturnsTheLastLineAtTheEnd() {
        var splitter = LineSplitter()
        XCTAssertEqual(splitter.append(Data("done\nhalf".utf8)), ["done"])
        XCTAssertEqual(splitter.finish(), ["half"])
        XCTAssertEqual(splitter.finish(), [])
    }

    func testHandlesManyLinesInOneRead() {
        var splitter = LineSplitter()
        let text = (1...1000).map { "line \($0)\n" }.joined()
        let lines = splitter.append(Data(text.utf8))
        XCTAssertEqual(lines.count, 1000)
        XCTAssertEqual(lines.last, "line 1000")
        XCTAssertEqual(splitter.finish(), [])
    }
}
