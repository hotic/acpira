import AcpiraMarkdown
import Foundation
import Synchronization

/// Tail-first slicing mirrors oversizedStatic.ts. Keep ranges into the original backing store;
/// row construction needs the boundaries, while only a displayed row needs an AST.
enum StaticReplySlices {
  static let threshold = 48 * 1024
  static let target = 20 * 1024

  static func split(_ source: String) -> [Substring] {
    var text = source
    return text.withUTF8 { bytes in
      var end = bytes.count
      var slices: [Substring] = []
      while end > 0 {
        let start = boundary(source, bytes, end: end)
        let lo = source.utf8.index(source.startIndex, offsetBy: start)
        let hi = source.utf8.index(source.startIndex, offsetBy: end)
        slices.append(source[lo..<hi])
        end = start
      }
      return slices.reversed()
    }
  }

  private static func boundary(_ text: String, _ bytes: UnsafeBufferPointer<UInt8>, end: Int) -> Int {
    let cap = target * 5 / 4
    guard end > cap else { return 0 }
    let goal = end - target, floor = end - cap
    var oddFence = false, lines = 0
    var nearest: Int?, balanced: Int?
    for start in stride(from: end - 1, through: floor, by: -1) {
      if bytes[start - 1] != 10 { continue }
      var i = start
      while i < min(start + 3, end) && bytes[i] == 32 { i += 1 }
      if i + 2 < end && (bytes[i] == 96 || bytes[i] == 126)
          && bytes[i] == bytes[i + 1] && bytes[i] == bytes[i + 2] { oddFence.toggle() }
      lines += 1
      if lines < 64 && start > goal { continue }
      if nearest == nil { nearest = start }
      if oddFence { continue }
      i = start - 2
      if i >= floor && bytes[i] == 13 { i -= 1 }
      while i >= floor && (bytes[i] == 32 || bytes[i] == 9) { i -= 1 }
      if i >= floor && bytes[i] == 10 { return start }
      if balanced == nil { balanced = start }
      if lines >= 88 { break }
    }
    if let line = balanced ?? nearest { return line }
    let proposed = text.utf8.index(text.startIndex, offsetBy: goal)
    let edge = text.utf8.index(text.startIndex, offsetBy: end)
    let cut = graphemeBoundary(in: text, at: proposed, from: edge)
    let offset = text.utf8.distance(from: text.startIndex, to: cut)
    if offset < end { return offset }
    // The last grapheme spans the goal. Keep it whole and guarantee progress.
    let previous = text.index(before: cut)
    return text.utf8.distance(from: text.startIndex, to: previous)
  }
}

/// Shared by every rendered page of a split fence. Materialize the normalized body only for a whole-block action.
final class FenceCopySource: Equatable, Sendable {
  let fence: MarkdownFence
  let body: Substring
  private let cached = Mutex<String?>(nil)

  init(fence: MarkdownFence, body: Substring) {
    self.fence = fence
    self.body = body
  }

  static func == (lhs: FenceCopySource, rhs: FenceCopySource) -> Bool { lhs === rhs }
  var text: String {
    cached.withLock { value in
      if let value { return value }
      let built = fence.bodyText(body)
      value = built
      return built
    }
  }
}

struct StaticReplySlice: Equatable, Sendable {
  let text: Substring
  var listStart: Int? = nil
  var continuesList = false
  private var tableHead: Substring? = nil

  private struct Code: Equatable, Sendable {
    let full: FenceCopySource
    let body: Substring
    let startsLine: Bool
  }

  private var code: Code? = nil
  var fenceCopySource: FenceCopySource? { code?.full }

  var blocks: [MDBlock] {
    if let code { return [code.full.fence.code(code.body, startsLine: code.startsLine)] }
    let source = tableHead.map { String($0) + String(text) } ?? String(text)
    var blocks = ReplyParses.shared.parseChunk(source).blocks
    if let listStart, case .list(true, let raw, let items)? = blocks.first, raw != listStart {
      blocks[0] = .list(ordered: true, start: listStart, items: items)
    }
    return blocks
  }

  static func layout(_ source: String) -> [Self] {
    var out: [Self] = [], nextNumber: Int?
    for slice in blockSlices(source) {
      guard slice.code == nil, slice.tableHead == nil else {
        out.append(slice)
        nextNumber = nil
        continue
      }
      let inherited = startsLine(slice.text.startIndex, in: source) ? nextNumber : nil
      nextNumber = nil
      let text = slice.text
      let groupSize = 32
      func appendList(start: Int, offsets: [Int], end: Int, inherited: Int?) -> Int {
        let first = inherited ?? start
        for i in stride(from: 0, to: offsets.count, by: groupSize) {
          let lo = text.utf8.index(text.startIndex, offsetBy: offsets[i])
          let hi = text.utf8.index(text.startIndex, offsetBy: i + groupSize < offsets.count ? offsets[i + groupSize] : end)
          out.append(Self(text: text[lo..<hi], listStart: first + i, continuesList: inherited != nil || i > 0))
        }
        return first + offsets.count
      }
      switch numberedLines(text) {
      case .none:
        out.append(slice)
      case .simple(let start, var offsets):
        offsets[0] = 0 // Keep any leading blank lines in the first page.
        nextNumber = appendList(start: start, offsets: offsets, end: text.utf8.count, inherited: inherited)
      case .mixed:
        // Only ambiguous, bounded pages need the block parser. Its item offsets keep nested blocks and lazy
        // continuation lines with their own items. A heading earlier in the page does not end the trailing list.
        let layout = Markdown.parseLayout(String(text))
        var cursor = text.startIndex
        func appendProse(to end: String.Index) {
          if cursor < end { out.append(Self(text: text[cursor..<end])) }
          cursor = end
        }
        for (i, block) in layout.blocks.enumerated() {
          guard case .list(true, let start, _) = block, let items = layout.listItemStarts[i] else { continue }
          let offsets = items.map { layout.lineOffsets[$0] }
          appendProse(to: text.utf8.index(text.startIndex, offsetBy: offsets[0]))
          let end = layout.lineOffsets[layout.ends[i]]
          let after = appendList(start: start, offsets: offsets, end: end, inherited: i == 0 ? inherited : nil)
          if end == text.utf8.count { nextNumber = after }
          cursor = text.utf8.index(text.startIndex, offsetBy: end)
        }
        appendProse(to: text.endIndex)
      }
    }
    return out
  }

  private static func startsLine(_ at: String.Index, in source: String) -> Bool {
    at == source.startIndex || source.utf8[source.utf8.index(before: at)] == 10
  }

  private struct Span {
    enum Kind {
      case fence(MarkdownFence, body: Range<String.Index>)
      case table(bodyStart: String.Index)
      case math
    }
    let range: Range<String.Index>
    let kind: Kind
  }

  private static func blockSlices(_ source: String) -> [Self] {
    let slices = StaticReplySlices.split(source)
    guard slices.count > 1 else { return slices.map { Self(text: $0) } }
    var cuts = slices.dropFirst().map(\.startIndex)
    let spans = blockSpans(source)
    var proseStart = source.startIndex, cut = 0
    for span in spans {
      let first = cut
      while cut < cuts.count && cuts[cut] <= span.range.lowerBound { cut += 1 }
      StaticInlineCuts.adjust(&cuts, indices: first..<cut, in: source, prose: proseStart..<span.range.lowerBound)
      while cut < cuts.count && cuts[cut] < span.range.upperBound { cut += 1 }
      proseStart = span.range.upperBound
    }
    let moved = StaticInlineCuts.adjust(&cuts, indices: cut..<cuts.count, in: source, prose: proseStart..<source.endIndex)
    if spans.isEmpty && !moved { return slices.map { Self(text: $0) } }

    var out: [Self] = [], start = source.startIndex, probe = 0
    cut = 0
    func appendProse(to end: String.Index) {
      while cut < cuts.count && cuts[cut] <= end {
        if start < cuts[cut] {
          out.append(Self(text: source[start..<cuts[cut]]))
          start = cuts[cut]
        }
        cut += 1
      }
      if start < end { out.append(Self(text: source[start..<end])); start = end }
    }
    for span in spans {
      while probe < cuts.count && cuts[probe] <= span.range.lowerBound { probe += 1 }
      guard probe < cuts.count && cuts[probe] < span.range.upperBound else { continue }
      appendProse(to: span.range.lowerBound)
      let end = span.range.upperBound
      switch span.kind {
      case .fence(let fence, let body):
        let full = FenceCopySource(fence: fence, body: source[body])
        func appendCode(to stop: String.Index) {
          let lo = max(start, body.lowerBound), hi = max(lo, min(stop, body.upperBound))
          let code = Code(full: full, body: source[lo..<hi], startsLine: startsLine(lo, in: source))
          out.append(Self(text: source[start..<stop], code: code))
          start = stop
        }
        // A diagram's header and edges must reach the renderer together. Only ordinary source fences are paged.
        if !fence.isMermaid {
          while cut < cuts.count && cuts[cut] < body.upperBound {
            let stop = cuts[cut]
            if stop > body.lowerBound && stop > start { appendCode(to: stop) }
            cut += 1
          }
        }
        appendCode(to: end)
      case .table(let bodyStart):
        let head = source[start..<bodyStart]
        var lines = FenceLines(source[...], from: bodyStart, through: end), rows = 0
        func appendTable(to stop: String.Index) {
          out.append(Self(text: source[start..<stop], tableHead: start == span.range.lowerBound ? nil : head))
          start = stop
          rows = 0
        }
        while let row = lines.line(includePartial: true) {
          if rows > 0 && (rows == 64 || source.utf8.distance(from: start, to: row.end) > StaticReplySlices.target) {
            appendTable(to: row.text.startIndex)
          }
          rows += 1
        }
        appendTable(to: end)
      case .math:
        out.append(Self(text: source[start..<end]))
        start = end
      }
      while cut < cuts.count && cuts[cut] <= end { cut += 1 }
    }
    appendProse(to: source.endIndex)
    return out
  }

  /// Walk only source lines, skipping the interiors of fences, math and tables. The common plain/list path
  /// does not need a line pass at all. Spans also keep the inline scan out of these other grammars.
  private static func blockSpans(_ source: String) -> [Span] {
    var contiguous = source
    let (mayFence, mayTable, mayMath) = contiguous.withUTF8 { bytes in
      func has(_ byte: Int32) -> Bool { memchr(bytes.baseAddress!, byte, bytes.count) != nil }
      let fence = has(96) || has(126), table = has(124)
      return (fence, table, (fence || table) && (has(36) || has(92)))
    }
    guard mayFence || mayTable else { return [] }
    var lines = FenceLines(source[...]), spans: [Span] = []
    var fence: (fence: MarkdownFence, start: String.Index, body: String.Index)?
    var math: (start: String.Index, close: String)?
    var header: Substring?
    var table: (start: String.Index, body: String.Index)?
    while let line = lines.line(includePartial: true) {
      let start = line.text.startIndex
      if let block = fence {
        if block.fence.closes(line.text) {
          let bodyEnd = beforeFenceClose(source[block.body..<start]).endIndex
          spans.append(Span(range: block.start..<line.end, kind: .fence(block.fence, body: block.body..<bodyEnd)))
          fence = nil
        }
        continue
      }
      if let active = math {
        let trimmed = line.text.trimmingCharacters(in: .whitespaces)
        if active.close == "\\]" && (trimmed.isEmpty || trimmed.hasPrefix("\\[") || MarkdownFence(line.text) != nil) {
          math = nil
        } else if trimmed.hasSuffix(active.close) {
          spans.append(Span(range: active.start..<line.end, kind: .math))
          math = nil
          continue
        } else { continue }
      }
      if let block = table {
        if Markdown.continuesTable(row: line.text) { continue }
        spans.append(Span(range: block.start..<start, kind: .table(bodyStart: block.body)))
        table = nil
      }
      if mayFence, let opener = MarkdownFence(line.text) {
        fence = (opener, start, line.end)
        header = nil
      } else if mayMath, let close = Markdown.mathCloser(line.text) {
        let rest = line.text.trimmingCharacters(in: .whitespaces).dropFirst(2)
        if !rest.hasSuffix(close) { math = (start, close) }
        else { spans.append(Span(range: start..<line.end, kind: .math)) }
        header = nil
      } else if mayTable, let pending = header, Markdown.startsTable(header: pending, delimiter: line.text) {
        table = (pending.startIndex, line.end)
        header = nil
      } else {
        header = mayTable && line.text.utf8.contains(124) ? line.text : nil
      }
    }
    let end = source.endIndex
    if let block = fence { spans.append(Span(range: block.start..<end, kind: .fence(block.fence, body: block.body..<end))) }
    if let math { spans.append(Span(range: math.start..<end, kind: .math)) }
    if let table { spans.append(Span(range: table.start..<end, kind: .table(bodyStart: table.body))) }
    return spans
  }

  private enum NumberedLines {
    case none, simple(start: Int, offsets: [Int]), mixed
  }

  /// Fast path for dense one-line lists. Spot ordered markers even after other blocks so mixed pages can
  /// use the parser to locate their trailing list (and never treat a heading as a list boundary reset).
  private static func numberedLines(_ slice: Substring) -> NumberedLines {
    slice.utf8.withContiguousStorageIfAvailable { bytes -> NumberedLines in
      var i = 0, first = 0, offsets: [Int] = [], sawOther = false
      while i < bytes.count {
        let start = i
        while i < bytes.count && bytes[i] == 32 { i += 1 }
        if i == bytes.count || bytes[i] == 10 || bytes[i] == 13 { i += 1; continue }
        let digits = i
        var number = 0
        while i < bytes.count && i - digits < 9 && (48...57).contains(bytes[i]) {
          number = number * 10 + Int(bytes[i] - 48)
          i += 1
        }
        let markerEnd = i + 1 < bytes.count ? bytes[i + 1] : 10
        let ordered = i > digits && i < bytes.count && (bytes[i] == 46 || bytes[i] == 41)
          && (markerEnd == 32 || markerEnd == 10 || markerEnd == 13)
        if ordered {
          if sawOther || start != digits { return .mixed }
          if offsets.isEmpty { first = number }
          offsets.append(start)
        } else {
          if !offsets.isEmpty { return .mixed }
          sawOther = true
        }
        let pointer = bytes.baseAddress! + i
        guard let lf = memchr(pointer, 10, bytes.count - i) else { break }
        i += UnsafeRawPointer(pointer).distance(to: lf) + 1
      }
      return offsets.isEmpty ? .none : .simple(start: first, offsets: offsets)
    } ?? .none
  }
}
