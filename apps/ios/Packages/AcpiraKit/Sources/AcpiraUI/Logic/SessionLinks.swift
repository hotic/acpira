import AcpiraModels
import Foundation

// shared/sessionLinks.ts: `acpira://session/<id>` and the shells' clickable forms (`vscode://hotic.acpira/session/<id>`
// …) name a session; the TypeScript, the Rust mirror and this one agree on every case of test/fixtures/session-links.json.

enum SessionLinks {
  /// Compiled once: a regex literal is compiled again each time it is evaluated, and every link and code span of a
  /// paragraph is asked about each time the paragraph is built
  private enum Patterns {
    nonisolated(unsafe) static let schemed = /([A-Za-z][A-Za-z0-9+.\-]*):\/\/(.*)/
  }

  static let prefix = "acpira://session/"
  static let maxExcerptChars = 200
  private static let reserved: Set<String> = ["index", "prefs", "categories", "trash"]

  struct Locator: Equatable, Decodable {
    var turn: Int?
    var to: Int?
    var text: String?
    var end: String?
  }

  struct Parsed: Equatable {
    var id: String
    var locator: Locator
  }

  /// A session id names files under the store root: ASCII letters, digits, `_` and `-` only
  static func isSessionId(_ id: String) -> Bool {
    !id.isEmpty && !reserved.contains(id) && id.unicodeScalars.allSatisfy { $0.isASCII && (CharacterSet.alphanumerics.contains($0) || $0 == "_" || $0 == "-") }
  }

  static func link(_ id: String, locator: Locator? = nil) -> String {
    guard let locator else { return prefix + id }
    var parts: [String] = []
    if let turn = locator.turn, turn >= 1 {
      if let rawTo = locator.to, rawTo >= 1 {
        let lo = min(turn, rawTo), hi = max(turn, rawTo)
        parts.append(hi > lo ? "turn=\(lo)-\(hi)" : "turn=\(lo)")
      } else {
        parts.append("turn=\(turn)")
      }
    }
    if let text = cleanExcerpt(locator.text) {
      parts.append("t64=\(encodeB64Url(text))")
      if let end = cleanExcerpt(locator.end) {
        parts.append("e64=\(encodeB64Url(end))")
      }
    }
    return parts.isEmpty ? prefix + id : "\(prefix)\(id)?\(parts.joined(separator: "&"))"
  }

  private static func cleanExcerpt(_ raw: String?) -> String? {
    guard let raw else { return nil }
    let collapsed = raw.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    if collapsed.isEmpty { return nil }
    let scalars = collapsed.unicodeScalars
    let capped = scalars.count > maxExcerptChars ? String(String.UnicodeScalarView(scalars.prefix(maxExcerptChars))) : collapsed
    let trimmed = capped.trimmingCharacters(in: .whitespacesAndNewlines)
    return trimmed.isEmpty ? nil : trimmed
  }

  private static let b64UrlAlphabet = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_".utf8)

  private static func encodeB64Url(_ value: String) -> String {
    let bytes = Array(value.utf8)
    var out: [UInt8] = []
    out.reserveCapacity(((bytes.count + 2) / 3) * 4)
    var i = 0
    while i < bytes.count {
      let b0 = bytes[i]
      let b1 = i + 1 < bytes.count ? bytes[i + 1] : 0
      let b2 = i + 2 < bytes.count ? bytes[i + 2] : 0
      out.append(b64UrlAlphabet[Int(b0 >> 2)])
      out.append(b64UrlAlphabet[Int(((b0 & 0x03) << 4) | (b1 >> 4))])
      if i + 1 < bytes.count { out.append(b64UrlAlphabet[Int(((b1 & 0x0f) << 2) | (b2 >> 6))]) }
      if i + 2 < bytes.count { out.append(b64UrlAlphabet[Int(b2 & 0x3f)]) }
      i += 3
    }
    return String(bytes: out, encoding: .ascii) ?? ""
  }

  private static func b64UrlVal(_ b: UInt8) -> UInt8? {
    switch b {
    case 0x41...0x5A: b - 0x41
    case 0x61...0x7A: b - 0x61 + 26
    case 0x30...0x39: b - 0x30 + 52
    case 0x2D: 62
    case 0x5F: 63
    default: nil
    }
  }

  private static func decodeB64Url(_ raw: String) -> String? {
    let bytes = Array(raw.utf8)
    guard !bytes.isEmpty, bytes.count % 4 != 1 else { return nil }
    var out: [UInt8] = []
    out.reserveCapacity((bytes.count * 3) / 4)
    var i = 0
    while i < bytes.count {
      let rem = bytes.count - i
      guard let a = b64UrlVal(bytes[i]), let b = b64UrlVal(bytes[i + 1]) else { return nil }
      if rem == 2 {
        guard (b & 0x0f) == 0 else { return nil }
        out.append((a << 2) | (b >> 4))
        break
      }
      guard let c = b64UrlVal(bytes[i + 2]) else { return nil }
      if rem == 3 {
        guard (c & 0x03) == 0 else { return nil }
        out.append((a << 2) | (b >> 4))
        out.append((b << 4) | (c >> 2))
        break
      }
      guard let d = b64UrlVal(bytes[i + 3]) else { return nil }
      out.append((a << 2) | (b >> 4))
      out.append((b << 4) | (c >> 2))
      out.append((c << 6) | d)
      i += 4
    }
    return String(bytes: out, encoding: .utf8)
  }

  private static func hexVal(_ b: UInt8) -> UInt8? {
    switch b {
    case 0x30...0x39: b - 0x30
    case 0x41...0x46: b - 0x41 + 10
    case 0x61...0x66: b - 0x61 + 10
    default: nil
    }
  }

  private static func decodeQueryValue(_ raw: String) -> String? {
    let bytes = Array(raw.utf8)
    var out: [UInt8] = []
    out.reserveCapacity(bytes.count)
    var i = 0
    while i < bytes.count {
      if bytes[i] == 0x2B {
        out.append(0x20)
        i += 1
      } else if bytes[i] == 0x25 {
        guard i + 2 < bytes.count, let hi = hexVal(bytes[i + 1]), let lo = hexVal(bytes[i + 2]) else { return nil }
        out.append((hi << 4) | lo)
        i += 3
      } else {
        out.append(bytes[i])
        i += 1
      }
    }
    return String(bytes: out, encoding: .utf8)
  }

  private static func parsePositiveU32(_ raw: String) -> Int? {
    guard !raw.isEmpty, raw.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }),
          let n = UInt32(raw), n >= 1 else { return nil }
    return Int(n)
  }

  private static func parseTurnParam(_ raw: String) -> (Int, Int?)? {
    if let dash = raw.firstIndex(of: "-") {
      guard let a = parsePositiveU32(String(raw[..<dash])),
            let b = parsePositiveU32(String(raw[raw.index(after: dash)...])) else { return nil }
      let lo = min(a, b), hi = max(a, b)
      return (lo, hi > lo ? hi : nil)
    }
    guard let a = parsePositiveU32(raw) else { return nil }
    return (a, nil)
  }

  private static func parseQuery(_ query: String) -> Locator {
    var turnRaw: String?
    var t64Raw: String?
    var textRaw: String?
    var e64Raw: String?
    var endRaw: String?
    for part in query.split(separator: "&", omittingEmptySubsequences: true) {
      let key: Substring
      let val: Substring
      if let eq = part.firstIndex(of: "=") {
        key = part[..<eq]
        val = part[part.index(after: eq)...]
      } else {
        key = part
        val = ""
      }
      if key == "turn", turnRaw == nil { turnRaw = String(val) }
      else if key == "t64", t64Raw == nil { t64Raw = String(val) }
      else if key == "text", textRaw == nil { textRaw = String(val) }
      else if key == "e64", e64Raw == nil { e64Raw = String(val) }
      else if key == "end", endRaw == nil { endRaw = String(val) }
    }
    let parsedTurn = turnRaw.flatMap(parseTurnParam)
    let text = t64Raw.flatMap(decodeB64Url).flatMap(cleanExcerpt)
      ?? textRaw.flatMap(decodeQueryValue).flatMap(cleanExcerpt)
    let end = text != nil
      ? (e64Raw.flatMap(decodeB64Url).flatMap(cleanExcerpt) ?? endRaw.flatMap(decodeQueryValue).flatMap(cleanExcerpt))
      : nil
    return Locator(turn: parsedTurn?.0, to: parsedTurn?.1, text: text, end: end)
  }

  /// Surrounding `<…>` or backticks are what models and chat clients wrap links in
  private static func unwrap(_ input: String) -> String {
    let s = input.trimmingCharacters(in: .whitespacesAndNewlines)
    if s.count >= 2, (s.hasPrefix("<") && s.hasSuffix(">")) || (s.hasPrefix("`") && s.hasSuffix("`")) {
      return String(s.dropFirst().dropLast()).trimmingCharacters(in: .whitespacesAndNewlines)
    }
    return s
  }

  /// Parse a session link into its session id and optional turn / excerpt locator; bare ids return nil
  static func parse(_ href: String) -> Parsed? {
    let unwrapped = unwrap(href)
    let beforeHash = unwrapped.firstIndex(of: "#").map { String(unwrapped[..<$0]) } ?? unwrapped
    var s: String
    let query: String?
    if let q = beforeHash.firstIndex(of: "?") {
      s = String(beforeHash[..<q])
      query = String(beforeHash[beforeHash.index(after: q)...])
    } else {
      s = beforeHash
      query = nil
    }
    if s.hasSuffix("/") { s.removeLast() }
    guard let m = s.wholeMatch(of: Patterns.schemed) else { return nil }
    let scheme = m.1.lowercased()
    let rest = String(m.2)
    let slash = rest.firstIndex(of: "/")
    let authority = slash.map { String(rest[..<$0]) } ?? rest
    let path = slash.map { String(rest[$0...]) } ?? ""
    let id: String
    if scheme == "acpira" && authority.lowercased() == "session" {
      let candidate = String(path.dropFirst())
      guard isSessionId(candidate) else { return nil }
      id = candidate
    } else {
      // `/session/` sits in the path, and "acpira" anywhere before it (scheme, authority or an earlier path segment)
      guard let at = path.range(of: "/session/", options: .backwards) else { return nil }
      let candidate = String(path[at.upperBound...])
      let before = "\(scheme)://\(authority)\(path[..<at.lowerBound])".lowercased()
      guard isSessionId(candidate) && before.contains("acpira") else { return nil }
      id = candidate
    }
    return Parsed(id: id, locator: query.map(parseQuery) ?? Locator())
  }

  /// Like a sidebar drag: only a paste made entirely of session links becomes attachments.
  static func pasted(_ value: String, title: (String) -> String) -> [Attachment]? {
    guard value.contains("://") else { return nil }
    var files: [Attachment] = []
    var seen: Set<String> = []
    for part in value.split(whereSeparator: \.isWhitespace) {
      guard let parsed = parse(String(part)) else { return nil }
      let uri = link(parsed.id, locator: parsed.locator)
      if seen.insert(uri).inserted { files.append(.file(uri: uri, name: title(parsed.id))) }
    }
    return files
  }

  static func chipLabel(_ name: String, _ locator: Locator) -> String {
    guard let turn = locator.turn else { return name }
    let range = locator.to.map { "-\($0)" } ?? ""
    return "\(name) (#\(turn)\(range))"
  }

  /// The session a link points at; query, fragment and one trailing slash are ignored, and bare ids are no links
  static func id(ofLink href: String) -> String? {
    parse(href)?.id
  }

  /// A session reference as a tool or the composer takes it: a link, else a bare id
  static func ref(_ input: String) -> String? {
    let s = unwrap(input)
    return id(ofLink: s) ?? (isSessionId(s) ? s : nil)
  }

  /// Session tools carry a canonical link followed by a turn range or search query.
  static func splitTarget(_ target: String?) -> (id: String?, rest: String?) {
    let text = (target ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    let space = text.firstIndex(of: " ")
    let head = space.map { String(text[..<$0]) } ?? text
    let id = id(ofLink: head)
    let rest = (id == nil ? text : space.map { String(text[text.index(after: $0)...]) } ?? "")
      .trimmingCharacters(in: .whitespacesAndNewlines)
    return (id, rest.isEmpty ? nil : rest)
  }

  static func isTool(_ block: ToolCallBlock) -> Bool {
    block.verbKey == "verb.readSession" || block.verbKey == "verb.searchSessions"
  }

  /// Local ids win over native aliases; an unknown session keeps its id rather than its URI.
  static func title(_ id: String, in summaries: [SessionSummary]) -> String {
    guard let session = summaries.first(where: { $0.id == id }) ?? summaries.first(where: { $0.acpSessionId == id }) else {
      return id
    }
    return session.title.isEmpty ? t("session.fallbackTitle") : session.title
  }

  /// Match folding.ts sessionReadLabel without allocating a long list of turns.
  static func readLabel(_ range: String?) -> String {
    guard let match = (range ?? "").wholeMatch(of: /(\d*)-(\d*)/),
          !match.1.isEmpty || !match.2.isEmpty,
          let from = match.1.isEmpty ? 1 : Int(match.1) else { return t("tool.sessionOutline") }
    if match.2.isEmpty { return t("tool.sessionTurnsFrom", ["n": "\(from)"]) }
    guard let end = Int(match.2) else { return t("tool.sessionOutline") }
    let lo = min(from, end), hi = max(from, end)
    let label = hi - lo < 5
      ? (lo...hi).map(String.init).joined(separator: t("turns.nameSep"))
      : "\(lo)\u{2013}\(hi)"
    return t("tool.sessionTurns", ["range": label])
  }
}
