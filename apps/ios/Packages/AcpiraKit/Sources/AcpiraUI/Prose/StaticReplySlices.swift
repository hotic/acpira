import AcpiraMarkdown
import Foundation

/// Tail-first slicing mirrors oversizedStatic.ts. Keep ranges into the original backing store;
/// row construction needs the boundaries, while only a displayed row needs an AST.
enum StaticReplySlices {
  static let threshold = 48 * 1024
  private static let target = 20 * 1024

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
    guard end > target * 5 / 4 else { return 0 }
    let goal = end - target, floor = max(0, end - 64 * 1024)
    var oddFence = false, lines = 0
    var nearest: Int?, balanced: Int?
    for start in stride(from: end - 1, through: floor, by: -1) {
      if start > 0 && bytes[start - 1] != 10 { continue }
      var i = start
      while i < min(start + 3, end) && bytes[i] == 32 { i += 1 }
      if i + 2 < end && (bytes[i] == 96 || bytes[i] == 126)
          && bytes[i] == bytes[i + 1] && bytes[i] == bytes[i + 2] { oddFence.toggle() }
      lines += 1
      if lines < 64 && start > goal { continue }
      if start == 0 {
        if !oddFence && nearest != nil && balanced == nil { return 0 }
        break
      }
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

/// Keep list numbering and item spacing across virtual cells. A dense head slice can contain
/// more items than ProseList displays at once, even when it meets the byte budget.
struct StaticReplySlice: Equatable, Sendable {
  let text: Substring
  let listStart: Int?
  let continuesList: Bool

  var blocks: [MDBlock] {
    var blocks = ReplyParses.shared.parseChunk(String(text)).blocks
    if let listStart, case .list(true, let raw, let items)? = blocks.first, raw != listStart {
      blocks[0] = .list(ordered: true, start: listStart, items: items)
    }
    return blocks
  }

  static func layout(_ source: String) -> [Self] {
    var out: [Self] = [], nextNumber: Int?
    for slice in StaticReplySlices.split(source) {
      guard let list = numberedLines(slice) else {
        out.append(Self(text: slice, listStart: nil, continuesList: false))
        nextNumber = nil
        continue
      }
      let first = nextNumber ?? list.start
      let groupSize = 32
      for i in stride(from: 0, to: list.offsets.count, by: groupSize) {
        let lo = i == 0 ? slice.startIndex : slice.utf8.index(slice.startIndex, offsetBy: list.offsets[i])
        let hi = i + groupSize < list.offsets.count
          ? slice.utf8.index(slice.startIndex, offsetBy: list.offsets[i + groupSize]) : slice.endIndex
        out.append(Self(text: slice[lo..<hi], listStart: first + i, continuesList: nextNumber != nil || i > 0))
      }
      nextNumber = first + list.offsets.count
    }
    return out
  }

  /// Recognize only complete, unindented one-line items. Leave mixed or nested Markdown to its parser.
  private static func numberedLines(_ slice: Substring) -> (start: Int, offsets: [Int])? {
    slice.utf8.withContiguousStorageIfAvailable { bytes -> (Int, [Int])? in
      var i = 0, first = 0, offsets: [Int] = []
      while i < bytes.count {
        if bytes[i] == 10 || bytes[i] == 13 { i += 1; continue }
        let start = i
        var number = 0
        while i < bytes.count && (48...57).contains(bytes[i]) {
          guard i - start < 9 else { return nil }
          number = number * 10 + Int(bytes[i] - 48)
          i += 1
        }
        guard i > start, i + 1 < bytes.count, (bytes[i] == 46 || bytes[i] == 41), bytes[i + 1] == 32 else { return nil }
        if offsets.isEmpty { first = number }
        offsets.append(start)
        let pointer = bytes.baseAddress! + i
        guard let lf = memchr(pointer, 10, bytes.count - i) else { break }
        i += UnsafeRawPointer(pointer).distance(to: lf) + 1
      }
      return offsets.isEmpty ? nil : (first, offsets)
    } ?? nil
  }
}
