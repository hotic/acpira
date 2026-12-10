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

/// A leading fenced block, or the suffix left after some of its body moved to frozen rows.
struct FencedCodeTail {
  static let chunkSize = 4 * 1024

  struct Continuation: Equatable, Sendable {
    let fence: MarkdownFence
    /// A virtual row may begin inside a real code line: no indentation or closer syntax applies there.
    var midLine = false
  }

  private let context: Continuation
  private let body: Substring

  init?(_ text: Substring, continuing: Continuation?) {
    if let continuing {
      context = continuing
      body = text
      return
    }
    let significant = text.drop { $0 == " " || $0 == "\t" || $0 == "\n" || $0 == "\r\n" }
    guard significant.hasPrefix("```") || significant.hasPrefix("~~~") else { return nil }
    let bytes = text.utf8
    let start = bytes[..<significant.startIndex].lastIndex(of: 10).map { bytes.index(after: $0) } ?? text.startIndex
    var lines = FenceLines(text, from: start)
    guard let opener = lines.line(), let fence = MarkdownFence(opener.text) else { return nil }
    context = Continuation(fence: fence)
    body = text[opener.end...]
  }

  struct Prefix {
    let blocks: [MDBlock]
    let end: String.Index
    let continuation: Continuation?
  }

  func promote(through limit: String.Index) -> Prefix? {
    guard limit >= body.startIndex else { return nil }
    let ceiling = graphemeBoundary(in: body, at: limit, from: body.endIndex)
    let settled = ceiling == limit ? limit : body.index(before: ceiling)
    let fence = context.fence
    var lines = FenceLines(body, through: settled)
    var blocks: [MDBlock] = [], start = body.startIndex
    var startsLine = !context.midLine, atLineStart = startsLine
    while let line = lines.line(includePartial: true) {
      let complete = line.text.endIndex < line.end
      let lineStart = line.text.startIndex
      let lineEnd = line.text.endIndex
      if atLineStart {
        // A partial closer may still acquire non-fence text. Do not freeze it or the preceding newline.
        if !complete && fence.mayClose(line.text) { break }
        if complete && fence.closes(line.text) {
          blocks.append(fence.code(beforeFenceClose(body[start..<lineStart]), startsLine: startsLine))
          return Prefix(blocks: blocks, end: line.end, continuation: nil)
        }
      }
      if !fence.isMermaid {
        // This is another body line, so the newline before it is now safe to keep.
        if body.utf8.distance(from: start, to: lineStart) >= Self.chunkSize {
          blocks.append(fence.code(body[start..<lineStart], startsLine: startsLine))
          start = lineStart
          startsLine = atLineStart
        }
        while body.utf8.distance(from: start, to: lineEnd) > Self.chunkSize {
          let goal = body.utf8.index(start, offsetBy: Self.chunkSize)
          let cut = graphemeBoundary(in: body, at: goal, from: start)
          // Keep the last cluster live, as well as the newline that a following closer may remove.
          guard cut < lineEnd else { break }
          blocks.append(fence.code(body[start..<cut], startsLine: startsLine))
          start = cut
          startsLine = false
        }
      }
      atLineStart = true
    }
    let continuation = Continuation(fence: fence, midLine: !startsLine)
    return blocks.isEmpty ? nil : Prefix(blocks: blocks, end: start, continuation: continuation)
  }

  func blocks(parseProse: (String) -> [MDBlock]) -> [MDBlock] {
    let fence = context.fence
    let startsLine = !context.midLine
    var atLineStart = startsLine
    var lines = FenceLines(body)
    while let line = lines.line(includePartial: true) {
      if atLineStart && fence.closes(line.text) {
        let text = beforeFenceClose(body[..<line.text.startIndex])
        return [fence.code(text, startsLine: startsLine)] + parseProse(String(body[line.end...]))
      }
      atLineStart = true
    }
    return [fence.code(body, startsLine: startsLine)]
  }
}
