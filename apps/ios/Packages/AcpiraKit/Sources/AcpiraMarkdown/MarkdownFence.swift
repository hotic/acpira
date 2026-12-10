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

  package func closes(_ line: Substring) -> Bool {
    let start = line.drop(while: \.isWhitespace)
    guard start.first == marker else { return false }
    let run = start.prefix { $0 == marker }
    return run.count >= count && start[run.endIndex...].allSatisfy(\.isWhitespace)
  }

  func stripIndent(_ line: Substring) -> Substring {
    var line = line
    for _ in 0..<indent where line.first == " " { line.removeFirst() }
    return line
  }

  package func code(_ body: Substring, startsLine: Bool = true) -> MDBlock {
    if indent == 0 {
      let text = String(body)
      return .code(lang: lang, text: text.utf8.contains(13) ? text.replacingOccurrences(of: "\r\n", with: "\n") : text)
    }
    let lines = Markdown.lines(String(body))
    let text = lines.enumerated().map { i, line in
      i == 0 && !startsLine ? Substring(line) : stripIndent(line[...])
    }.joined(separator: "\n")
    return .code(lang: lang, text: text)
  }

  func code(_ lines: [Substring]) -> MDBlock { .code(lang: lang, text: lines.joined(separator: "\n")) }
}
