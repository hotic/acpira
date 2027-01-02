import Foundation

// Markdown → block AST, the subset the webview's streamdown pipeline renders for agent prose: GFM blocks (headings,
// paragraphs, nested lists, quotes, fenced code, tables, rules), display math and the inline set (code, strong,
// emphasis, strike, links, images, autolinks, breaks). It is safe against half-streamed syntax: an unclosed fence runs
// to the end, an unclosed delimiter stays literal text. Single-dollar math stays off ("$5 and $10").

public indirect enum MDInline: Hashable, Sendable {
  case text(String)
  case code(String)
  case strong([MDInline])
  case emphasis([MDInline])
  case strike([MDInline])
  case link(url: String, [MDInline])
  /// `![alt](src)`: the source as written (angle brackets dropped), the alt text plain
  case image(url: String, alt: String)
  case lineBreak
}

public enum MDAlign: Hashable, Sendable { case none, left, center, right }

/// GitHub-style blockquote alerts (`> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`, `> [!WARNING]`, `> [!CAUTION]`)
public enum MDAlert: String, Hashable, Sendable { case note, tip, important, warning, caution }

public indirect enum MDBlock: Hashable, Sendable {
  case heading(level: Int, [MDInline])
  case paragraph([MDInline])
  /// Items are block lists; `start` is the first number of an ordered list
  case list(ordered: Bool, start: Int, items: [[MDBlock]])
  case quote([MDBlock])
  case alert(MDAlert, [MDBlock])
  case code(lang: String?, text: String)
  case table(align: [MDAlign], header: [[MDInline]], rows: [[[MDInline]]])
  case rule
  case math(String)
}

public enum Markdown {
  /// Only a standalone opener or a complete line can start a TeX display. Leave escaped prose to Inline.
  package static func mathCloser(_ line: Substring) -> String? {
    let head = line.drop { $0 == " " || $0 == "\t" }
    if head.hasPrefix("$$") { return "$$" }
    guard head.hasPrefix("\\[") else { return nil }
    let rest = head.dropFirst(2).trimmingCharacters(in: .whitespaces)
    return rest.isEmpty || rest.hasSuffix("\\]") ? "\\]" : nil
  }

  public static func parse(_ source: String) -> [MDBlock] {
    var parser = BlockParser(lines: lines(source))
    return parser.blocks()
  }

  static func lines(_ source: String) -> [String] {
    let normalized = source.utf8.contains(0x0D) ? source.replacingOccurrences(of: "\r\n", with: "\n") : source
    return normalized.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
  }

  /// Line boundaries (UTF-8 start offset of each line) alongside top-level blocks and list-item line starts, used
  /// by streaming row splitting to freeze settled prefixes at exact source offsets without diverging from `BlockParser`
  public struct SourceLayout: Sendable {
    public let blocks: [MDBlock]
    /// Start line index of each top-level block
    public let starts: [Int]
    /// End line index (exclusive) of each top-level block
    public let ends: [Int]
    /// For each top-level list block (keyed by block index), the start line index of each top-level item
    public let listItemStarts: [Int: [Int]]
    /// UTF-8 byte offset in the input string where each line starts, plus a sentinel at `source.utf8.count`
    public let lineOffsets: [Int]
    public let lineCount: Int
  }

  public static func parseLayout(_ source: String) -> SourceLayout {
    // Compute UTF-8 byte start offsets for each line (preserving exact offsets even with CRLF)
    var lineOffsets: [Int] = [0]
    let utf8 = source.utf8
    var idx = utf8.startIndex
    var bytePos = 0
    while idx < utf8.endIndex {
      let b = utf8[idx]
      idx = utf8.index(after: idx)
      bytePos += 1
      if b == 0x0A { lineOffsets.append(bytePos) }
    }
    lineOffsets.append(bytePos)
    let rawLines = lines(source)
    var parser = BlockParser(lines: rawLines)
    let blocks = parser.blocks()
    return SourceLayout(blocks: blocks, starts: parser.starts, ends: parser.ends,
                        listItemStarts: parser.listItemStarts, lineOffsets: lineOffsets, lineCount: rawLines.count)
  }

  /// The source-only table scan used before history pages are parsed on demand.
  package static func startsTable(header: Substring, delimiter: Substring) -> Bool {
    guard delimiter.utf8.contains(45), BlockParser.isTableDelimiter(String(delimiter)) else { return false }
    let line = String(header)
    return line.contains("|") && !BlockParser.startsBlock(line) && BlockParser.listMarker(line) == nil
  }

  package static func continuesTable(row: Substring) -> Bool { BlockParser.continuesTable(String(row)) }

  /// Plain text of inline content (copy, accessibility)
  public static func plain(_ inlines: [MDInline]) -> String {
    inlines.map { inline in
      switch inline {
      case .text(let s), .code(let s): s
      case .strong(let c), .emphasis(let c), .strike(let c), .link(_, let c): plain(c)
      case .image(_, let alt): alt
      case .lineBreak: "\n"
      }
    }.joined()
  }
}

// MARK: - Blocks

/// The parser's patterns, compiled once: a regex literal is compiled again each time it is evaluated, and these run on
/// every line of a streamed reply on every pacing tick
private enum Patterns {
  nonisolated(unsafe) static let heading = /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*#*[ \t]*$/
  nonisolated(unsafe) static let rule = /^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})$/
  nonisolated(unsafe) static let listMarker = /^( *)([-*+]|\d{1,9}[.)])( +|$)/
  nonisolated(unsafe) static let tableDelimiter = /^ {0,3}\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$/
  nonisolated(unsafe) static let autolink = /^[a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\s<>]*$/
  nonisolated(unsafe) static let alertMarker = /^\[!(?i)(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:[ \t]+(.*)|[ \t]*)$/
}

/// A growing text parsed again from its unsettled tail only (a streamed reply re-parses on every pacing tick). Top-level
/// blocks are independent (the parser's only state between them is the line it is on), and a block's extent is decided
/// by the lines up to the line after the next block's start (a table's delimiter row). Every block whose deciding lines
/// are unchanged is kept as it was, and parsing resumes at the first block start after them, so the result always
/// equals `Markdown.parse` of the whole text
public struct MarkdownStream: Sendable {
  private var lines: [String] = []
  private var blocks: [MDBlock] = []
  /// The first line of each top-level block in `blocks`
  private var starts: [Int] = []

  public init() {}

  public mutating func parse(_ source: String) -> [MDBlock] {
    let next = Markdown.lines(source)
    var same = 0
    let common = min(next.count, lines.count)
    while same < common && next[same] == lines[same] { same += 1 }
    var keep = 0
    while keep + 1 < starts.count && starts[keep + 1] + 1 < same { keep += 1 }
    var parser = BlockParser(lines: next)
    parser.i = keep < starts.count ? starts[keep] : 0
    let tail = parser.blocks()
    lines = next
    blocks = Array(blocks.prefix(keep)) + tail
    starts = Array(starts.prefix(keep)) + parser.starts
    return blocks
  }
}

struct BlockParser {
  let lines: [String]
  var i = 0
  /// The first line of each block `blocks()` returned
  private(set) var starts: [Int] = []
  /// The exclusive end line of each block `blocks()` returned
  private(set) var ends: [Int] = []
  /// Top-level list item line starts, keyed by block index in `blocks()`
  private(set) var listItemStarts: [Int: [Int]] = [:]

  init(lines: [String]) { self.lines = lines }

  static func indentWidth(_ line: Substring) -> Int {
    var n = 0
    for c in line { if c == " " { n += 1 } else if c == "\t" { n += 4 } else { break } }
    return n
  }

  static func isBlank(_ line: String) -> Bool { line.allSatisfy { $0 == " " || $0 == "\t" } }

  static func heading(_ line: String) -> (Int, String)? {
    guard line.drop(while: { $0 == " " }).first == "#", let m = line.firstMatch(of: Patterns.heading) else { return nil }
    return (m.1.count, String(m.2 ?? ""))
  }

  static func isRule(_ line: String) -> Bool {
    guard let first = line.drop(while: { $0 == " " }).first, first == "*" || first == "-" || first == "_" else { return false }
    return line.wholeMatch(of: Patterns.rule) != nil
  }

  /// A list marker: indent, ordered, number, content column
  static func listMarker(_ line: String) -> (indent: Int, ordered: Bool, number: Int, content: Int)? {
    guard let first = line.drop(while: { $0 == " " }).first,
          first == "-" || first == "*" || first == "+" || first.isNumber,
          let m = line.firstMatch(of: Patterns.listMarker) else { return nil }
    let indent = m.1.count
    let marker = String(m.2)
    let ordered = marker.first!.isNumber
    let spaces = min(max(m.3.count, 1), 4)
    return (indent, ordered, ordered ? Int(marker.dropLast()) ?? 1 : 1, indent + marker.count + spaces)
  }

  static func isTableDelimiter(_ line: String) -> Bool {
    line.wholeMatch(of: Patterns.tableDelimiter) != nil && line.contains("-")
  }

  static func cells(_ line: String) -> [String] {
    var s = line.trimmingCharacters(in: .whitespaces)
    if s.hasPrefix("|") { s.removeFirst() }
    if s.hasSuffix("|") && !s.hasSuffix("\\|") { s.removeLast() }
    // Split on unescaped pipes outside inline code
    var out: [String] = []
    var cell = ""
    var inCode = false
    var prev: Character = " "
    for c in s {
      if c == "`" { inCode.toggle() }
      if c == "|" && !inCode && prev != "\\" { out.append(cell); cell = "" } else { cell.append(c) }
      prev = c
    }
    out.append(cell)
    return out.map { $0.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: "\\|", with: "|") }
  }

  /// Whether a line can interrupt a paragraph
  static func startsBlock(_ line: String) -> Bool {
    MarkdownFence(line[...]) != nil || BlockParser.heading(line) != nil || BlockParser.isRule(line)
      || line.drop { $0 == " " }.hasPrefix(">") || Markdown.mathCloser(line[...]) != nil
      || (BlockParser.listMarker(line).map { m in
        // An ordered list interrupts a paragraph only from 1; an empty item never does
        (!m.ordered || m.number == 1) && !BlockParser.isBlank(String(line.dropFirst(min(m.content, line.count))))
      } ?? false)
  }

  static func continuesTable(_ line: String) -> Bool { !isBlank(line) && !Self.startsBlock(line) }

  mutating func blocks() -> [MDBlock] {
    var out: [MDBlock] = []
    while i < lines.count {
      let line = lines[i]
      if BlockParser.isBlank(line) { i += 1; continue }
      // Every branch below adds exactly one block; one that adds none takes its start back
      starts.append(i)
      if let f = MarkdownFence(line[...]) { out.append(fencedCode(f)); ends.append(i); continue }
      if let close = Markdown.mathCloser(line[...]) { out.append(math(close)); ends.append(i); continue }
      if let (level, text) = BlockParser.heading(line) { out.append(.heading(level: level, Inline.parse(text))); i += 1; ends.append(i); continue }
      if BlockParser.isRule(line) { out.append(.rule); i += 1; ends.append(i); continue }
      if line.drop(while: { $0 == " " }).hasPrefix(">") { out.append(quote()); ends.append(i); continue }
      if BlockParser.listMarker(line) != nil {
        let blockIdx = out.count
        let (listBlock, itemLines) = listWithLines()
        out.append(listBlock)
        listItemStarts[blockIdx] = itemLines
        ends.append(i)
        continue
      }
      if i + 1 < lines.count, line.contains("|"), BlockParser.isTableDelimiter(lines[i + 1]) { out.append(table()); ends.append(i); continue }
      let block = paragraph()
      // A paragraph of nothing but `<br>` tags adds no block: a model stuck repeating the tag until its output limit
      // filled one reply with thousands of them, and each stood as a paragraph of its own
      if case .paragraph(let inlines) = block, inlines.allSatisfy(Inline.isBlank) { starts.removeLast(); continue }
      out.append(block)
      ends.append(i)
    }
    return out
  }

  mutating func fencedCode(_ fence: MarkdownFence) -> MDBlock {
    i += 1
    var body: [Substring] = []
    while i < lines.count {
      let line = lines[i][...]
      i += 1
      if fence.closes(line) { break }
      body.append(fence.stripIndent(line))
    }
    return fence.code(body)
  }

  mutating func math(_ close: String) -> MDBlock {
    let start = i
    var first = lines[i].trimmingCharacters(in: .whitespaces).dropFirst(2)
    if first.hasSuffix(close) {
      first = first.dropLast(2)
      i += 1
      return .math(first.trimmingCharacters(in: .whitespaces))
    }
    var body = first.isEmpty ? [] : [String(first)]
    i += 1
    while i < lines.count {
      let t = lines[i].trimmingCharacters(in: .whitespaces)
      if close == "\\]" && (t.isEmpty || t.hasPrefix("\\[") || MarkdownFence(lines[i][...]) != nil) { break }
      if t.hasSuffix(close) {
        let rest = t.dropLast(2)
        if !rest.isEmpty { body.append(String(rest)) }
        i += 1
        return .math(body.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines))
      }
      body.append(lines[i]); i += 1
    }
    if close == "\\]" { i = start; return paragraph() }
    return .math(body.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines))
  }

  mutating func quote() -> MDBlock {
    var inner: [String] = []
    while i < lines.count {
      let line = lines[i]
      let stripped = line.drop { $0 == " " }
      if stripped.hasPrefix(">") {
        var rest = stripped.dropFirst()
        if rest.first == " " { rest = rest.dropFirst() }
        inner.append(String(rest)); i += 1
      } else if !BlockParser.isBlank(line), let last = inner.last, !BlockParser.isBlank(last), !Self.startsBlock(line) {
        // Lazy continuation of the quoted paragraph
        inner.append(line); i += 1
      } else { break }
    }
    if let first = inner.firstIndex(where: { !BlockParser.isBlank($0) }),
       let match = inner[first].wholeMatch(of: Patterns.alertMarker),
       let kind = MDAlert(rawValue: match.1.lowercased()) {
      let rest = match.2.map(String.init) ?? ""
      if BlockParser.isBlank(rest) {
        inner.remove(at: first)
      } else {
        inner[first] = rest
      }
      var sub = BlockParser(lines: inner)
      return .alert(kind, sub.blocks())
    }
    var sub = BlockParser(lines: inner)
    return .quote(sub.blocks())
  }

  mutating func listWithLines() -> (MDBlock, [Int]) {
    let first = BlockParser.listMarker(lines[i])!
    var items: [[MDBlock]] = []
    var itemLines: [Int] = []
    while i < lines.count, let m = BlockParser.listMarker(lines[i]), m.ordered == first.ordered,
          m.indent < first.content, m.indent <= first.indent + 3 {
      itemLines.append(i)
      // The item's first line, dedented to its content column
      var body = [String(lines[i].dropFirst(min(m.content, lines[i].count)))]
      i += 1
      var blankRun = false
      while i < lines.count {
        let line = lines[i]
        if BlockParser.isBlank(line) { body.append(""); blankRun = true; i += 1; continue }
        let width = BlockParser.indentWidth(Substring(line))
        if width >= m.content {
          body.append(String(line.dropFirst(min(m.content, line.count)))); blankRun = false; i += 1; continue
        }
        // A sibling or an outer block ends the item; a lazy line continues its paragraph
        if blankRun || BlockParser.listMarker(line) != nil || Self.startsBlock(line) { break }
        body.append(line.trimmingCharacters(in: .whitespaces)); i += 1
      }
      while body.last.map(BlockParser.isBlank) == true { body.removeLast() }
      var sub = BlockParser(lines: body)
      items.append(sub.blocks())
      // A blank line between items keeps the list going; anything else stops it
      var j = i
      while j < lines.count && BlockParser.isBlank(lines[j]) { j += 1 }
      if j < lines.count, let next = BlockParser.listMarker(lines[j]), next.ordered == first.ordered, next.indent < first.content { i = j } else { break }
    }
    return (.list(ordered: first.ordered, start: first.number, items: items), itemLines)
  }

  mutating func table() -> MDBlock {
    let header = BlockParser.cells(lines[i]).map(Inline.parse)
    let align: [MDAlign] = BlockParser.cells(lines[i + 1]).map { spec in
      switch (spec.hasPrefix(":"), spec.hasSuffix(":")) {
      case (true, true): .center
      case (true, false): .left
      case (false, true): .right
      default: .none
      }
    }
    i += 2
    var rows: [[[MDInline]]] = []
    while i < lines.count, Self.continuesTable(lines[i]) {
      var row = BlockParser.cells(lines[i]).map(Inline.parse)
      // Rows take the header's width
      if row.count < header.count { row += Array(repeating: [], count: header.count - row.count) }
      rows.append(Array(row.prefix(header.count)))
      i += 1
    }
    return .table(align: align, header: header, rows: rows)
  }

  mutating func paragraph() -> MDBlock {
    var text: [String] = [lines[i]]
    i += 1
    while i < lines.count, !BlockParser.isBlank(lines[i]), !Self.startsBlock(lines[i]) {
      if i + 1 < lines.count, lines[i].contains("|"), BlockParser.isTableDelimiter(lines[i + 1]) { break }
      text.append(lines[i]); i += 1
    }
    return .paragraph(Inline.parse(text.map { $0.drop { $0 == " " } }.joined(separator: "\n")))
  }
}

// MARK: - Inline

enum Inline {
  static func parse(_ text: String) -> [MDInline] {
    var source = text
    let syntax = source.withUTF8 { bytes in
      for i in bytes.indices {
        switch bytes[i] {
        case 10, 92, 96, 33, 91, 60, 42, 95, 126: return true
        case 97 where bytes[i...].starts(with: "acpira://session/".utf8): return true
        case 104 where bytes[i...].starts(with: "http".utf8): return true
        case 119 where bytes[i...].starts(with: "www.".utf8): return true
        default: continue
        }
      }
      return false
    }
    guard syntax else { return text.isEmpty ? [] : [.text(text)] }
    var p = InlineParser(chars: Array(text))
    return merge(p.parse(until: nil))
  }

  /// Adjacent text runs joined into one
  static func merge(_ items: [MDInline]) -> [MDInline] {
    var out: [MDInline] = []
    for item in items {
      if case .text(let s) = item, case .text(let prev)? = out.last { out[out.count - 1] = .text(prev + s) }
      else if case .text(let s) = item, s.isEmpty { continue }
      else { out.append(item) }
    }
    return out
  }

  /// A break or whitespace: shows nothing on its own
  static func isBlank(_ inline: MDInline) -> Bool {
    switch inline {
    case .lineBreak: true
    case .text(let s): s.allSatisfy(\.isWhitespace)
    default: false
    }
  }
}

struct InlineParser {
  let chars: [Character]
  var i = 0

  var bracketPairs: [Int: Int]?
  var parenPairs: [Int: Int]?
  var ticks: [Int: [Int]]?
  var tickEnds: [Int: Int] = [:]
  var lastRun: (start: Int, end: Int, marker: Character)?
  var failedClosers: [String: Set<Int>] = [:]

  static let punctuation = Set("!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~")

  /// Parses until the closing delimiter `close` (consumed) or the end; returns nil content when `close` never came
  mutating func parse(until close: String?) -> [MDInline] {
    var out: [MDInline] = []
    var text = ""
    func flush() { if !text.isEmpty { out.append(.text(text)); text = "" } }
    while i < chars.count {
      if let close, matches(close, at: i) { flush(); return out }
      let c = chars[i]
      // Escapes
      if c == "\\", i + 1 < chars.count {
        let n = chars[i + 1]
        if n == "\n" { flush(); out.append(.lineBreak); i += 2; continue }
        if InlineParser.punctuation.contains(n) { text.append(n); i += 2; continue }
      }
      // Hard break: two trailing spaces; a soft break renders as a space
      if c == "\n" {
        if text.hasSuffix("  ") { text.removeLast(2); flush(); out.append(.lineBreak) }
        // A newline right after a break starts the next line without a leading space
        else if text.isEmpty && out.last == .lineBreak {}
        else { while text.last == " " { text.removeLast() }; text.append(" ") }
        i += 1
        while i < chars.count && chars[i] == " " { i += 1 }
        continue
      }
      if c == "`", let code = codeSpan() { flush(); out.append(.code(code)); continue }
      if c == "!", i + 1 < chars.count, chars[i + 1] == "[", let image = imageAt() { flush(); out.append(image); continue }
      if c == "[", let link = linkAt() { flush(); out.append(link); continue }
      if c == "<", let width = htmlBreak() { flush(); out.append(.lineBreak); i += width; continue }
      if c == "<", let image = htmlImage() { flush(); out.append(image); continue }
      if c == "<", let auto = autolink() { flush(); out.append(auto); continue }
      if (c == "h" || c == "w" || c == "a"), let bare = bareURL() { flush(); out.append(bare); continue }
      if c == "*" || c == "_" || c == "~" {
        if let styled = delimited() { flush(); out.append(styled); continue }
        // A run that opens nothing stays literal
        let run = runLength(at: i, of: c)
        text.append(String(repeating: c, count: run)); i += run; continue
      }
      text.append(c); i += 1
    }
    flush()
    return out
  }

  func matches(_ s: String, at index: Int) -> Bool {
    chars[index...].starts(with: s)
  }

  /// Balanced pairs can be reused even after an outer link fails to close.
  func pairs(open: Character, close: Character, escapes: Bool) -> [Int: Int] {
    var stack: [Int] = []
    var pairs: [Int: Int] = [:]
    var at = 0
    while at < chars.count {
      if escapes && chars[at] == "\\" { at += 2; continue }
      if chars[at] == open { stack.append(at) }
      else if chars[at] == close, let start = stack.popLast() { pairs[start] = at }
      at += 1
    }
    return pairs
  }

  mutating func tickRun(at start: Int) -> (width: Int, close: Int?) {
    if ticks == nil {
      var runs: [Int: [Int]] = [:]
      var j = 0
      while j < chars.count {
        guard chars[j] == "`" else { j += 1; continue }
        let end = j + runLength(at: j, of: "`")
        runs[end - j, default: []].append(j)
        for k in j..<end { tickEnds[k] = end }
        j = end
      }
      ticks = runs
    }
    let width = tickEnds[start]! - start
    guard let candidates = ticks?[width] else { return (width, nil) }
    var lo = 0, hi = candidates.count
    while lo < hi {
      let mid = (lo + hi) / 2
      if candidates[mid] <= start { lo = mid + 1 } else { hi = mid }
    }
    return (width, lo < candidates.count ? candidates[lo] : nil)
  }

  mutating func runLength(at index: Int, of c: Character) -> Int {
    if let lastRun, lastRun.marker == c, index >= lastRun.start && index < lastRun.end { return lastRun.end - index }
    var n = 0
    while index + n < chars.count && chars[index + n] == c { n += 1 }
    lastRun = (index, index + n, c)
    return n
  }

  mutating func codeSpan() -> String? {
    let (width, closer) = tickRun(at: i)
    guard let closer else { return nil }
    var body = String(chars[(i + width)..<closer]).replacingOccurrences(of: "\n", with: " ")
    if body.count >= 2, body.first == " ", body.last == " ", body.contains(where: { $0 != " " }) {
      body = String(body.dropFirst().dropLast())
    }
    i = closer + width
    return body
  }

  /// `**strong**`, `*em*`, `_em_`, `__strong__`, `~~strike~~`, `***both***`
  mutating func delimited() -> MDInline? {
    let c = chars[i]
    let run = runLength(at: i, of: c)
    // The opener must be followed by non-space
    guard i + run < chars.count, !chars[i + run].isWhitespace else { return nil }
    // Intraword underscores stay literal
    if c == "_", i > 0, chars[i - 1].isLetter || chars[i - 1].isNumber { return nil }
    if c == "~" && run != 2 { return nil }
    let width = c == "~" ? 2 : min(run, 3)
    let delimiter = String(repeating: c, count: width)
    // Find a closer that is preceded by non-space
    var j = i + width
    var visited: [Int] = []
    while j < chars.count {
      if failedClosers[delimiter]?.contains(j) == true { break }
      visited.append(j)
      if chars[j] == "`" {
        let (width, close) = tickRun(at: j)
        j = (close ?? j) + width
        continue
      }
      if chars[j] == "\\" { j += 2; continue }
      if chars[j] == c, matches(delimiter, at: j), !chars[j - 1].isWhitespace {
        let after = j + width
        // For a single delimiter, a longer run is a different (strong) closer unless it is the outer one
        if width == 1 && j + 1 < chars.count && chars[j + 1] == c && (j + 2 == chars.count || chars[j + 2] != c) { j += 2; continue }
        if c == "_" && after < chars.count && (chars[after].isLetter || chars[after].isNumber) { j += 1; continue }
        let inner = String(chars[(i + width)..<j])
        i = after
        let content = Inline.parse(inner)
        switch (c, width) {
        case ("~", _): return .strike(content)
        case (_, 3): return .strong([.emphasis(content)])
        case (_, 2): return .strong(content)
        default: return .emphasis(content)
        }
      }
      j += 1
    }
    failedClosers[delimiter, default: []].formUnion(visited)
    return nil
  }

  mutating func linkAt() -> MDInline? {
    // [label](url "title")
    if bracketPairs == nil { bracketPairs = pairs(open: "[", close: "]", escapes: true) }
    guard let j = bracketPairs?[i], j + 1 < chars.count, chars[j + 1] == "(" else { return nil }
    if parenPairs == nil { parenPairs = pairs(open: "(", close: ")", escapes: false) }
    guard let k = parenPairs?[j + 1] else { return nil }
    let label = String(chars[(i + 1)..<j])
    var target = String(chars[(j + 2)..<k]).trimmingCharacters(in: .whitespaces)
    // `<a path with spaces>` keeps its spaces; otherwise a space starts the title
    if target.hasPrefix("<"), let close = target.firstIndex(of: ">") {
      target = String(target[target.index(after: target.startIndex)..<close])
    } else if let space = target.firstIndex(of: " ") {
      target = String(target[..<space])
    }
    i = k + 1
    return .link(url: target, Inline.parse(label))
  }

  /// `![alt](src "title")`: a link's syntax after the bang; the bang stays text when no link follows
  mutating func imageAt() -> MDInline? {
    let start = i
    i += 1
    guard case .link(let url, let label)? = linkAt() else { i = start; return nil }
    return .image(url: url, alt: Markdown.plain(label))
  }

  /// The length of a `<br>`, `<br/>` or `<br />` tag at `i`, any case. The webview renders raw HTML in prose, and a
  /// line break is the tag agents write there; other tags stay literal text
  func htmlBreak() -> Int? {
    guard i + 3 < chars.count, chars[i + 1] == "b" || chars[i + 1] == "B", chars[i + 2] == "r" || chars[i + 2] == "R" else {
      return nil
    }
    var j = i + 3
    while j < chars.count && chars[j] == " " { j += 1 }
    if j < chars.count && chars[j] == "/" { j += 1 }
    guard j < chars.count, chars[j] == ">" else { return nil }
    return j + 1 - i
  }

  /// An inline HTML `<img src="…" alt="…">` tag (any case, optional self-closing `/>`).
  /// Extracts `src` and `alt` so raw HTML images in Markdown render alongside `![alt](src)`.
  mutating func htmlImage() -> MDInline? {
    guard i + 5 < chars.count,
          chars[i + 1].lowercased() == "i", chars[i + 2].lowercased() == "m", chars[i + 3].lowercased() == "g",
          chars[i + 4].isWhitespace else { return nil }
    var j = i + 4
    var src: String?
    var alt = ""
    while j < chars.count {
      while j < chars.count && chars[j].isWhitespace { j += 1 }
      guard j < chars.count else { return nil }
      if chars[j] == ">" { break }
      if chars[j] == "/", j + 1 < chars.count, chars[j + 1] == ">" { j += 1; break }
      if chars[j] == "<" { return nil }
      let nameStart = j
      while j < chars.count, !chars[j].isWhitespace, chars[j] != "=", chars[j] != ">", chars[j] != "/", chars[j] != "<" { j += 1 }
      guard j > nameStart else { return nil }
      let name = String(chars[nameStart..<j]).lowercased()
      while j < chars.count && chars[j].isWhitespace { j += 1 }
      var value = ""
      if j < chars.count, chars[j] == "=" {
        j += 1
        while j < chars.count && chars[j].isWhitespace { j += 1 }
        guard j < chars.count else { return nil }
        if chars[j] == "\"" || chars[j] == "'" {
          let quote = chars[j]
          j += 1
          let valueStart = j
          while j < chars.count && chars[j] != quote { j += 1 }
          guard j < chars.count else { return nil }
          value = String(chars[valueStart..<j])
          j += 1
        } else {
          let valueStart = j
          while j < chars.count, !chars[j].isWhitespace, chars[j] != ">", chars[j] != "<" {
            if chars[j] == "/", j + 1 < chars.count, chars[j + 1] == ">" { break }
            j += 1
          }
          value = String(chars[valueStart..<j])
        }
      }
      if name == "src" { src = decodeHtmlEntities(value).trimmingCharacters(in: .whitespacesAndNewlines) }
      else if name == "alt" { alt = decodeHtmlEntities(value) }
    }
    guard j < chars.count, chars[j] == ">", let url = src, !url.isEmpty else { return nil }
    i = j + 1
    return .image(url: url, alt: alt)
  }

  private func decodeHtmlEntities(_ s: String) -> String {
    guard s.contains("&") else { return s }
    return s
      .replacingOccurrences(of: "&quot;", with: "\"")
      .replacingOccurrences(of: "&#39;", with: "'")
      .replacingOccurrences(of: "&apos;", with: "'")
      .replacingOccurrences(of: "&lt;", with: "<")
      .replacingOccurrences(of: "&gt;", with: ">")
      .replacingOccurrences(of: "&amp;", with: "&")
  }

  mutating func autolink() -> MDInline? {
    var close = i + 1
    while close < chars.count && chars[close] != ">" {
      if chars[close] == "<" || chars[close].isWhitespace { return nil }
      close += 1
    }
    guard close < chars.count else { return nil }
    let body = String(chars[(i + 1)..<close])
    guard body.firstMatch(of: Patterns.autolink) != nil else { return nil }
    i = close + 1
    return .link(url: body, [.text(body)])
  }

  /// GFM bare `https://…` / `www.…` links, trailing punctuation excluded
  mutating func bareURL() -> MDInline? {
    if i > 0, chars[i - 1].isLetter || chars[i - 1].isNumber { return nil }
    let width: Int
    if matches("https://", at: i) { width = 8 }
    else if matches("http://", at: i) { width = 7 }
    else if matches("acpira://session/", at: i) { width = "acpira://session/".count }
    else if matches("www.", at: i) { width = 4 }
    else { return nil }
    var end = i + width
    guard end < chars.count && !chars[end].isWhitespace && chars[end] != "<" else { return nil }
    var cutAtPunctuation = false
    var balance = 0
    while end < chars.count && !chars[end].isWhitespace && chars[end] != "<" {
      if !chars[end].isASCII && "，。；：！？、）》」』".contains(chars[end]) {
        cutAtPunctuation = true
        break
      }
      if chars[end] == "(" { balance += 1 }
      if chars[end] == ")" { balance -= 1 }
      end += 1
    }
    var url = String(chars[i..<end])
    while !cutAtPunctuation, let last = url.last, ".,:;!?)\"'*_~".contains(last) {
      if last == ")" {
        if balance >= 0 { break }
        balance += 1
      }
      url.removeLast()
    }
    guard !url.isEmpty else { return nil }
    i += url.count
    return .link(url: url.hasPrefix("www.") ? "http://\(url)" : url, [.text(url)])
  }
}
