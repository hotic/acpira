import AcpiraModels
import Foundation

/// A change of filter is a new request even when the search field has not changed.
struct SessionQuery: Equatable {
  let text: String
  let find: SessionFindOptions?

  init(_ query: String, find: SessionFindOptions? = nil) {
    self.find = find
    let trimmed = String(query.trimmingCharacters(in: .whitespacesAndNewlines).unicodeScalars.prefix(200))
    text = find == nil ? searchTerms(trimmed).joined(separator: " ") : trimmed
  }

  var needsSearch: Bool { !text.isEmpty || find?.source != nil }
  var needsEngineMatch: Bool {
    find?.source != nil || find?.matchCase == true || find?.wholeWord == true || find?.regex == true
  }

  var terms: [String] {
    if find?.regex == true { return [] }
    if find?.matchCase == true { return text.split(whereSeparator: \.isWhitespace).map(String.init) }
    return searchTerms(text)
  }
}

/// A blank snippet is a title-only match or a filter without text. It must not add a line to the row.
struct SessionHits: Equatable {
  var query: String
  var snippets: [String: String]
  var summaries: [SessionSummary] = []
  var find: SessionFindOptions?
  var literals: [String: String] = [:]
  var locations: [String: SearchLocation] = [:]
  var invalid = false

  func answers(_ request: SessionQuery) -> Bool { query == request.text && find == request.find }
}

/// The distinct lower-cased terms of a query
func searchTerms(_ query: String) -> [String] {
  var seen = Set<String>()
  return query.lowercased().split(whereSeparator: \.isWhitespace).map(String.init).filter { seen.insert($0).inserted }
}

enum SessionSearch {
  /// Every term occurs in one of the row's own words: the title, the agent's name or the project's
  static func matches(_ fields: [String], terms: [String]) -> Bool {
    let hay = fields.joined(separator: "\n").lowercased()
    return terms.allSatisfy { hay.contains($0) }
  }

  /// `text` split around every occurrence of the terms, longest first; matches sit at the odd
  /// indices (markParts)
  static func parts(_ text: String, terms: [String], exact: Bool = false) -> [String] {
    let sorted = terms.filter { !$0.isEmpty }.sorted { $0.count > $1.count }
    guard !sorted.isEmpty else { return [text] }
    var out: [String] = []
    var plain = ""
    var rest = text[...]
    outer: while !rest.isEmpty {
      for term in sorted {
        if let r = rest.range(of: term, options: exact ? [.anchored] : [.caseInsensitive, .anchored]) {
          out.append(plain)
          out.append(String(rest[r]))
          plain = ""
          rest = rest[r.upperBound...]
          continue outer
        }
      }
      plain.append(rest.removeFirst())
    }
    out.append(plain)
    return out
  }

  /// Fixture searches use only escaped literals. User regex patterns run exclusively in the engine.
  static func snippet(_ view: SessionView, request: SessionQuery, agent: String) -> String? {
    let source = request.find?.source
    var messages: [String] = []
    for turn in view.turns {
      switch turn {
      case .user(let u):
        if source == nil || source == .user { messages.append(u.text) }
      case .agent(let a):
        for block in a.blocks {
          switch block {
          case .text(let b) where source == nil || source == .reply: messages.append(b.markdown)
          case .steer(let b) where source == nil || source == .user: messages.append(b.text)
          case .toolCall(let b) where source == .tool:
            let target = b.target?.components(separatedBy: .newlines).first
            let labels = [target, b.mcpServer].compactMap { $0 } + (b.locations ?? []).map(\.path)
            if !labels.isEmpty { messages.append(labels.joined(separator: " ")) }
          default: break
          }
        }
      }
    }
    if request.text.isEmpty { return messages.isEmpty ? nil : "" }
    let patterns = request.terms.map { term in
      request.find?.wholeWord == true ? #"\b"# + NSRegularExpression.escapedPattern(for: term) + #"\b"# : term
    }
    var options: String.CompareOptions = request.find?.matchCase == true ? [] : .caseInsensitive
    if request.find?.wholeWord == true { options.insert(.regularExpression) }
    let title = view.title + "\n" + agent
    if source == nil, patterns.allSatisfy({ title.range(of: $0, options: options) != nil }) { return "" }
    let all = messages.joined(separator: "\n")
    guard patterns.allSatisfy({ all.range(of: $0, options: options) != nil }) else { return nil }
    for message in messages {
      let flat = message.split(whereSeparator: \.isNewline).joined(separator: " ")
      let hits = patterns.compactMap { flat.range(of: $0, options: options) }
      guard let first = hits.min(by: { $0.lowerBound < $1.lowerBound }) else { continue }
      return excerpt(flat, at: first)
    }
    return nil
  }

  /// A short lead before the match and the rest of the line after it, as the engine cuts it (the row truncates the tail)
  private static func excerpt(_ text: String, at match: Range<String.Index>) -> String {
    let lead = 8
    let start = text.index(match.lowerBound, offsetBy: -lead, limitedBy: text.startIndex) ?? text.startIndex
    let end = text.index(start, offsetBy: 160, limitedBy: text.endIndex) ?? text.endIndex
    return (start > text.startIndex ? "…" : "") + text[start..<max(end, match.upperBound)] + (end < text.endIndex ? "…" : "")
  }
}
