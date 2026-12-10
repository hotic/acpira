import AcpiraMarkdown
import Foundation

/// Walk LF-delimited lines at exact source offsets, without building a line array or an AST.
struct FenceLines {
  private let source: Substring
  private let limit: String.Index
  private var next: String.Index

  init(_ source: Substring, from start: String.Index? = nil, through limit: String.Index? = nil) {
    self.source = source
    self.next = start ?? source.startIndex
    self.limit = limit ?? source.endIndex
  }

  mutating func line(includePartial: Bool = false) -> (text: Substring, end: String.Index)? {
    guard next < limit else { return nil }
    let start = next, bytes = source.utf8
    if let lf = bytes[start..<limit].firstIndex(of: 10) {
      next = bytes.index(after: lf)
      return (source[start..<next].dropLast(), next)
    }
    guard includePartial else { return nil }
    next = limit
    return (source[start..<limit], next)
  }
}

/// Markdown omits the line break separating a fence's last body line from its closer.
func beforeFenceClose(_ body: Substring) -> Substring {
  body.utf8.last == 10 ? body.dropLast() : body
}

/// A leading fenced block, or the suffix left after some of its complete lines moved to frozen rows.
struct FencedCodeTail {
  static let chunkSize = 4 * 1024
  let fence: MarkdownFence
  private let body: Substring

  init?(_ text: Substring, continuing: MarkdownFence?) {
    if let continuing {
      fence = continuing
      body = text
      return
    }
    let significant = text.drop { $0 == " " || $0 == "\t" || $0 == "\n" || $0 == "\r\n" }
    guard significant.hasPrefix("```") || significant.hasPrefix("~~~") else { return nil }
    let bytes = text.utf8
    let start = bytes[..<significant.startIndex].lastIndex(of: 10).map { bytes.index(after: $0) } ?? text.startIndex
    var lines = FenceLines(text, from: start)
    guard let opener = lines.line(), let fence = MarkdownFence(opener.text) else { return nil }
    self.fence = fence
    body = text[opener.end...]
  }

  struct Prefix {
    let blocks: [MDBlock]
    let end: String.Index
    let continuation: MarkdownFence?
  }

  func promote(through limit: String.Index) -> Prefix? {
    var lines = FenceLines(body, through: limit)
    var blocks: [MDBlock] = [], start = body.startIndex
    while let line = lines.line() {
      let chunk = body[start..<line.text.startIndex]
      if fence.closes(line.text) {
        blocks.append(fence.code(beforeFenceClose(chunk)))
        return Prefix(blocks: blocks, end: line.end, continuation: nil)
      }
      // Hold one complete body line live: the newline after it disappears if the next line closes the fence.
      if chunk.utf8.count >= Self.chunkSize {
        blocks.append(fence.code(chunk))
        start = line.text.startIndex
      }
    }
    return blocks.isEmpty ? nil : Prefix(blocks: blocks, end: start, continuation: fence)
  }

  func blocks(from start: String.Index? = nil, parseProse: (String) -> [MDBlock]) -> [MDBlock] {
    let start = start ?? body.startIndex
    var lines = FenceLines(body, from: start)
    while let line = lines.line(includePartial: true) {
      if fence.closes(line.text) {
        return [fence.code(beforeFenceClose(body[start..<line.text.startIndex]))] + parseProse(String(body[line.end...]))
      }
    }
    return [fence.code(body[start...])]
  }
}
