import AcpiraMarkdown
import Foundation

/// Kept by the view between pacing ticks so only the unsettled tail is parsed again.
final class StreamParse {
  private var stream = MarkdownStream()
  private var last: (text: String, fence: FencedCodeTail.Continuation?, blocks: [MDBlock])?
  private var settledUTF8 = 0
  private var settledBlocks: [MDBlock] = []
  private var settledFence: FencedCodeTail.Continuation?

  private var visibleGeneration: UUID?
  private(set) var drawsPlain = false
  private var plain = OversizedPlain()
  private var plainEnd = 0
  private var plainBlocks: [MDBlock] = []

  func reset() {
    drawsPlain = false
    visibleGeneration = nil
    plain = OversizedPlain()
    plainEnd = 0
    plainBlocks = []
    stream = MarkdownStream()
    last = nil
    settledUTF8 = 0
    settledBlocks = []
    settledFence = nil
  }

  func callAsFunction(_ text: String, generation: UUID? = nil, knownPlain: Bool = false,
                      continuing fence: FencedCodeTail.Continuation? = nil) -> [MDBlock] {
    let proven = generation != nil && generation == visibleGeneration
    let appended = last.map {
      $0.fence == fence && (proven ? text.utf8.count >= $0.text.utf8.count : startsWithBytes(text, $0.text))
    } ?? false
    if appended, let last, last.text.utf8.count == text.utf8.count { return last.blocks }
    if !appended {
      reset()
      settledFence = fence
    }
    visibleGeneration = generation
    drawsPlain = fence == nil && (knownPlain || (text.utf8.count >= OversizedPlain.chunkSize && plain.accepts(text, knownAppend: appended)))
    let blocks = drawsPlain ? plainText(text) : markdown(text)
    last = (text, fence, blocks)
    return blocks
  }

  private func plainText(_ text: String) -> [MDBlock] {
    var start = text.utf8.index(text.startIndex, offsetBy: plainEnd)
    while let cut = OversizedPlain.cut(text, from: plainEnd, settled: text.utf8.count) {
      plainBlocks.append(OversizedPlain.paragraph(text[start..<cut], first: plainEnd == 0))
      start = cut
      plainEnd = text.utf8.distance(from: text.startIndex, to: cut)
    }
    var tail = text[start...]
    if tail.last == " ", !tail.hasSuffix("  ") { tail.removeLast() }
    return plainBlocks + [OversizedPlain.paragraph(tail, first: plainEnd == 0, last: true)]
  }

  private func markdown(_ text: String) -> [MDBlock] {
    func parse(_ suffix: String) -> [MDBlock] {
      stream.parse(Remend.repair(suffix).trimmingCharacters(in: .newlines))
    }
    var tail = text[text.utf8.index(text.startIndex, offsetBy: settledUTF8)...]
    if let code = FencedCodeTail(tail, continuing: settledFence) {
      guard let prefix = code.promote(through: tail.endIndex) else {
        return settledBlocks + code.blocks(parseProse: parse)
      }
      settledUTF8 += tail[..<prefix.end].utf8.count
      settledBlocks += prefix.blocks
      settledFence = prefix.continuation
      tail = tail[prefix.end...]
      if let settledFence, let rest = FencedCodeTail(tail, continuing: settledFence) {
        return settledBlocks + rest.blocks(parseProse: parse)
      }
      stream = MarkdownStream()
    }
    let source = String(tail)
    let tailBlocks = parse(source)
    // Long unsplit streams also keep safe top-level prose out of subsequent Remend passes.
    if source.utf8.count > 2048, let (prefix, cut) = Self.promoteSafePrefix(source) {
      settledUTF8 += prefix.utf8.count
      settledBlocks += Markdown.parse(Remend.repair(prefix).trimmingCharacters(in: .newlines))
      stream = MarkdownStream()
      return settledBlocks + parse(String(source[cut...]))
    }
    return settledBlocks.isEmpty ? tailBlocks : settledBlocks + tailBlocks
  }

  /// Finds a safe block boundary where fences, math and inline delimiters are balanced.
  private static func promoteSafePrefix(_ tail: String) -> (prefix: String, cut: String.Index)? {
    let layout = Markdown.parseLayout(tail)
    guard layout.blocks.count >= 3 else { return nil }
    var safe = 0
    while safe + 1 < layout.blocks.count && layout.starts[safe + 1] + 1 < layout.lineCount { safe += 1 }
    guard safe > 0 else { return nil }
    let cutByte = layout.lineOffsets[layout.starts[safe]]
    guard cutByte >= 512, cutByte < tail.utf8.count else { return nil }
    let cut = tail.utf8.index(tail.utf8.startIndex, offsetBy: cutByte)
    let prefix = String(tail[..<cut])
    guard isRemendNeutral(prefix) else { return nil }
    return (prefix, cut)
  }

  private static func isRemendNeutral(_ s: String) -> Bool {
    var fences = 0
    var dollars = 0
    var ticks = 0
    var stars2 = 0
    var tildes2 = 0
    var openBrackets = 0
    let bytes = Array(s.utf8)
    var i = 0
    while i < bytes.count {
      let b = bytes[i]
      if b == 0x5C { i += 2; continue } // backslash escape
      if b == 0x60 { // `
        if i + 2 < bytes.count && bytes[i + 1] == 0x60 && bytes[i + 2] == 0x60 {
          fences += 1; i += 3; continue
        }
        if fences % 2 == 0 { ticks += 1 }
      } else if fences % 2 == 0 {
        if b == 0x24 && i + 1 < bytes.count && bytes[i + 1] == 0x24 && ticks % 2 == 0 {
          dollars += 1; i += 2; continue
        }
        if ticks % 2 == 0 {
          if b == 0x2A && i + 1 < bytes.count && bytes[i + 1] == 0x2A { stars2 += 1; i += 2; continue }
          if b == 0x7E && i + 1 < bytes.count && bytes[i + 1] == 0x7E { tildes2 += 1; i += 2; continue }
          if b == 0x5B { openBrackets += 1 }
          else if b == 0x5D { openBrackets = max(0, openBrackets - 1) }
        }
      }
      i += 1
    }
    return fences % 2 == 0 && dollars % 2 == 0 && ticks % 2 == 0 && stars2 % 2 == 0
      && tildes2 % 2 == 0 && openBrackets == 0
  }
}
