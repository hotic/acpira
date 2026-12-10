import Foundation

/// The parser and sliced replies must agree on the delimiter, info string and body indentation.
package struct MarkdownFence: Equatable, Sendable {
  private let marker: Character
  private let count: Int
  private let indent: Int
  private let lang: String?

  package init?(_ line: Substring) {
    let trimmed = line.drop { $0 == " " }
    let indent = line.distance(from: line.startIndex, to: trimmed.startIndex)
    guard indent < 4, let marker = trimmed.first, marker == "`" || marker == "~" else { return nil }
    let run = trimmed.prefix { $0 == marker }
    guard run.count >= 3 else { return nil }
    let info = trimmed[run.endIndex...].trimmingCharacters(in: .whitespaces)
    guard marker != "`" || !info.contains("`") else { return nil }
    self.marker = marker
    self.count = run.count
    self.indent = indent
    self.lang = info.split(separator: " ").first.map(String.init)
  }

  package var isMermaid: Bool { lang == "mermaid" }

  private func closingRun(_ line: Substring) -> (width: Int, suffix: Substring) {
    var start = line
    for _ in 0..<3 where start.first == " " { start.removeFirst() }
    let run = start.prefix { $0 == marker }
    return (run.count, start[run.endIndex...])
  }

  package func closes(_ line: Substring) -> Bool {
    guard let first = line.first, first == marker || first == " " else { return false }
    let (width, suffix) = closingRun(line)
    return width >= count && suffix.allSatisfy { $0 == " " || $0 == "\t" }
  }

  /// Whether more bytes (including a possible LF after a CR) can still make this line a closer.
  package func mayClose(_ partialLine: Substring) -> Bool {
    let line = partialLine.last == "\r" ? partialLine.dropLast() : partialLine
    let (width, suffix) = closingRun(line)
    return suffix.isEmpty || (width >= count && suffix.allSatisfy { $0 == " " || $0 == "\t" })
  }

  func stripIndent(_ line: Substring) -> Substring {
    var line = line
    for _ in 0..<indent where line.first == " " { line.removeFirst() }
    return line
  }

  package func code(_ body: Substring, startsLine: Bool = true) -> MDBlock {
    .code(lang: lang, text: bodyText(body, startsLine: startsLine))
  }

  package func bodyText(_ body: Substring, startsLine: Bool = true) -> String {
    if indent == 0 && !body.utf8.contains(13) { return String(body) }
    var text = String(body)
    return text.withUTF8 { bytes in
      guard let base = bytes.baseAddress else { return "" }
      var out: [UInt8] = []
      out.reserveCapacity(bytes.count)
      var offset = 0
      var first = true
      while true {
        let rem = bytes.count - offset
        let nl = rem > 0 ? memchr(base + offset, 10, rem) : nil
        let lfOffset = nl.map { UnsafeRawPointer(base).distance(to: $0) } ?? bytes.count
        var lineEnd = lfOffset
        if nl != nil && lineEnd > offset && bytes[lineEnd - 1] == 13 { lineEnd -= 1 }
        var lineStart = offset
        if (!first || startsLine) && indent > 0 {
          var stripped = 0
          while stripped < indent && lineStart < lineEnd && bytes[lineStart] == 32 {
            // Check Swift grapheme semantics only when a non-ASCII scalar immediately follows the space.
            if lineStart + 1 < lineEnd && bytes[lineStart + 1] >= 0x80 {
              let probe = String(decoding: UnsafeBufferPointer(start: base + lineStart, count: min(32, lineEnd - lineStart)), as: UTF8.self)
              if probe.first != " " { break }
            }
            lineStart += 1
            stripped += 1
          }
        }
        if !first { out.append(10) }
        if lineStart < lineEnd {
          out.append(contentsOf: UnsafeBufferPointer(start: base + lineStart, count: lineEnd - lineStart))
        }
        first = false
        if nl == nil { break }
        offset = lfOffset + 1
      }
      return String(decoding: out, as: UTF8.self)
    }
  }

  func code(_ lines: [Substring]) -> MDBlock { .code(lang: lang, text: lines.joined(separator: "\n")) }
}
