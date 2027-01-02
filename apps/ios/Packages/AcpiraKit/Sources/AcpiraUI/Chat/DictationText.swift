import Foundation

/// The text of one dictation (acpira-desktop speech.rs `Transcript`). On-device recognition starts its text over after a
/// pause, so a finished utterance is kept and the next result continues it; a recognizer that repeats everything so far
/// is taken at its word
nonisolated struct DictationText {
  private var done = ""
  private var live = ""

  var text: String { done + Self.leadIn(before: done, live) }

  /// `last`: the final result, which may repeat the utterance that just ended or carry nothing at all
  mutating func update(_ result: String, utteranceEnd: Bool, last: Bool) {
    let result = result.trimmingCharacters(in: .whitespacesAndNewlines)
    if result.isEmpty || (last && live.isEmpty && done.hasSuffix(result)) { return }
    if result.hasPrefix(done) { done = "" }
    live = result
    if utteranceEnd {
      done = text
      live = ""
    }
  }

  /// `text` as it goes after `before`: with a space, except in CJK, which is written without
  static func leadIn(before: String, _ text: String) -> String {
    guard let last = before.last, let first = text.first, !last.isWhitespace, !unspaced(last), !unspaced(first) else { return text }
    return " " + text
  }

  /// Inserts dictated `spoken` into `draft` at character-offset `range`, adding spaces only across spaced scripts.
  static func insert(_ spoken: String, into draft: String, range: Range<Int>) -> (text: String, caret: Int) {
    let count = draft.count
    let start = max(0, min(range.lowerBound, count))
    let end = max(start, min(range.upperBound, count))
    let from = draft.index(draft.startIndex, offsetBy: start)
    let to = draft.index(draft.startIndex, offsetBy: end)
    let before = String(draft[..<from])
    let after = String(draft[to...])
    let piece = leadIn(before: before, spoken)
    let trail: String
    if let firstAfter = after.first, !firstAfter.isWhitespace, !trailingPunct.contains(firstAfter),
       let lastSpoken = piece.last, !lastSpoken.isWhitespace, !unspaced(lastSpoken), !unspaced(firstAfter) {
      trail = " "
    } else {
      trail = ""
    }
    return (before + piece + trail + after, start + piece.count)
  }

  private static let trailingPunct: Set<Character> = Set(",.?!:;)]}\"'，。、？！：；…》」』）】”’")

  private static func unspaced(_ c: Character) -> Bool {
    switch c.unicodeScalars.first?.value ?? 0 {
    case 0x2E80...0x9FFF, 0xF900...0xFAFF, 0xFF00...0xFFEF, 0x20000...0x3FFFF: true
    default: false
    }
  }

  /// The user's languages the recognizer knows, in the system's order, one per language: `preferred` are the system's
  /// (`en-US`, `zh-Hans-US`), `supported` the recognizer's (`en-US`, `zh-CN`)
  static func languages(preferred: [String], supported: [String]) -> [String] {
    let supported = supported.map { $0.replacingOccurrences(of: "_", with: "-") }.sorted()
    var out: [String] = []
    for id in preferred {
      let id = id.replacingOccurrences(of: "_", with: "-")
      let parts = id.split(separator: "-").map(String.init)
      guard let code = parts.first else { continue }
      let region = parts.count > 1 ? parts.last : nil
      var tries = [id, region.map { "\(code)-\($0)" }, usual[code]].compactMap(\.self)
      // Chinese is told apart by script in the system's list and by region in the recognizer's
      if code == "zh" {
        let traditional = parts.contains("Hant") || region == "TW" || region == "HK"
        tries.insert(!traditional ? "zh-CN" : region == "HK" ? "zh-HK" : "zh-TW", at: 0)
      }
      let hit = tries.first(where: supported.contains) ?? supported.first { $0.split(separator: "-").first.map(String.init) == code }
      if let hit, !out.contains(hit) { out.append(hit) }
    }
    return out
  }

  private static let usual = ["en": "en-US", "es": "es-ES", "fr": "fr-FR", "de": "de-DE", "pt": "pt-BR"]
}
