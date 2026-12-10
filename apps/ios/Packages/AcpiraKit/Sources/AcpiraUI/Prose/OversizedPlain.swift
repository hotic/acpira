import AcpiraMarkdown
import Foundation

/// Byte equality matters here: canonically equivalent strings can have different slicing offsets.
func startsWithBytes(_ text: String, _ prefix: String, at offset: Int = 0) -> Bool {
  guard offset <= text.utf8.count, text.utf8.count - offset >= prefix.utf8.count else { return false }
  if prefix.isEmpty { return true }
  var lhs = text, rhs = prefix
  return lhs.withUTF8 { a in
    let start = a.baseAddress! + offset
    return rhs.withUTF8 { b in start == b.baseAddress || memcmp(start, b.baseAddress!, b.count) == 0 }
  }
}

/// The single-paragraph grammar of oversizedPlain.ts. Keep the line state and the last three
/// token bytes across appends, including an underscore still waiting for its right neighbor.
struct OversizedPlain {
  static let chunkSize = 4096
  private enum Line { case start, digits, marker, body }
  private var line = Line.start
  private var source = ""
  private var checked = 0
  private var rejected = false

  mutating func accepts(_ text: String, knownAppend: Bool = false) -> Bool {
    if !knownAppend && !startsWithBytes(text, source) { self = Self() }
    source = text
    guard !rejected else { return false }
    var contiguous = text
    return contiguous.withUTF8 { bytes in
      while checked < bytes.count {
        let i = checked, b = bytes[i]
        let space = b == 32 || b == 9
        let prev = i > 0 ? bytes[i - 1] : 0
        let prev2 = i > 1 ? bytes[i - 2] : 0
        switch b {
        case 42, 96, 126, 35, 60, 62, 124, 36, 92, 38, 64, 91, 13, 0: rejected = true
        case 40, 58: rejected = prev == 93
        case 47: rejected = prev == 47 && prev2 == 58
        case 46: rejected = i >= 3 && (prev | 32) == 119 && (prev2 | 32) == 119 && (bytes[i - 3] | 32) == 119
        case 45, 61: rejected = prev == b && prev2 == b
        case 95:
          guard i + 1 < bytes.count else { return false }
          rejected = !Self.alnum(prev) || !Self.alnum(bytes[i + 1])
        default: break
        }
        if b == 10 {
          if line == .start || line == .marker || (prev == 32 && prev2 == 32) { rejected = true }
          line = .start
        } else {
          switch line {
          case .start:
            if space {
              if i < 4 && (b == 9 || i == 3) { rejected = true }
            } else if b == 61 || b == 45 { rejected = true }
            else if b == 43 { line = .marker }
            else { line = (48...57).contains(b) ? .digits : .body }
          case .digits:
            if b == 46 || b == 41 { line = .marker }
            else if !(48...57).contains(b) { line = .body }
          case .marker:
            if space { rejected = true }
            line = .body
          case .body: break
          }
        }
        if rejected { return false }
        checked += 1
      }
      return line != .marker
    }
  }

  /// A late opening bracket still needs full Markdown repair, but it cannot change already frozen text if its
  /// suffix is inline and the cut leaves a plain word at the start of the tail. A later line can reclassify the
  /// paragraph (for example as a Setext heading), so the caller must check again on each append.
  func keepsFrozenPrefix(endingAt offset: Int) -> Bool {
    guard rejected, offset > 0, offset < checked else { return false }
    var text = source
    return text.withUTF8 { bytes in
      guard checked < bytes.count, bytes[checked] == 91, Self.wordByte(bytes[offset]) else { return false }
      let firstLink = bytes.baseAddress! + checked
      return memchr(firstLink, 10, bytes.count - checked) == nil && memchr(firstLink, 13, bytes.count - checked) == nil
        && bytes[offset..<checked].allSatisfy { Self.wordByte($0) || $0 == 32 || $0 == 10 }
    }
  }

  private static func wordByte(_ byte: UInt8) -> Bool { byte >= 128 || alnum(byte) }

  private static func alnum(_ byte: UInt8) -> Bool {
    (48...57).contains(byte) || (97...122).contains(byte | 32)
  }

  /// Leave the final cluster live: even a new Unicode scalar can extend it.
  static func cut(_ text: String, from start: Int, settled: Int) -> String.Index? {
    let size = chunkSize
    guard start + size < text.utf8.count, start + size <= settled else { return nil }
    let proposed = text.utf8.index(text.startIndex, offsetBy: start + size)
    var end = graphemeBoundary(in: text, at: proposed, from: text.utf8.index(text.startIndex, offsetBy: start))
    let spaces: (Character) -> Bool = { $0 == " " || $0 == "\t" || $0 == "\n" || $0 == "\u{c}" }
    for _ in 0..<32 where end < text.endIndex {
      if !spaces(text[end]) && !spaces(text[text.index(before: end)]) { break }
      end = text.index(after: end)
    }
    guard end < text.endIndex, text.utf8.distance(from: text.startIndex, to: end) <= settled else { return nil }
    return end
  }

  /// Plain sources still follow Markdown's soft-break and indentation rules.
  static func paragraph(_ slice: Substring, first: Bool, last: Bool = false) -> MDBlock {
    var text = slice
    if first { text = text.drop(while: { $0 == " " }) }
    if last {
      while text.last == "\n" { text.removeLast() }
    }
    guard text.utf8.contains(10) else { return .paragraph([.text(String(text))]) }
    var out = ""
    out.reserveCapacity(text.utf8.count)
    var afterBreak = false
    for c in text {
      if c == "\n" {
        while out.last == " " { out.removeLast() }
        out.append(" ")
        afterBreak = true
      } else if c != " " || !afterBreak {
        out.append(c)
        afterBreak = false
      }
    }
    return .paragraph([.text(out)])
  }
}

/// Usually the byte offset is already a boundary. For an unusually long combining sequence,
/// walk by whole characters from the nearest known chunk edge.
func graphemeBoundary(in text: some StringProtocol, at goal: String.Index, from start: String.Index) -> String.Index {
  var at = goal
  for _ in 0..<16 {
    if let exact = String.Index(at, within: text) { return exact }
    guard at < text.endIndex else { return text.endIndex }
    at = text.utf8.index(after: at)
  }
  at = start
  if at > goal {
    while at > goal {
      let previous = text.index(before: at)
      if previous < goal { break }
      at = previous
    }
    return at
  }
  while at < goal { at = text.index(after: at) }
  return at
}
