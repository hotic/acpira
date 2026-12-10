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
    let text = String(body)
    if indent == 0 { return text.utf8.contains(13) ? text.replacingOccurrences(of: "\r\n", with: "\n") : text }
    return Markdown.lines(text).enumerated().map { i, line in
      i == 0 && !startsLine ? Substring(line) : stripIndent(line[...])
    }.joined(separator: "\n")
  }

  func code(_ lines: [Substring]) -> MDBlock { .code(lang: lang, text: lines.joined(separator: "\n")) }
}
