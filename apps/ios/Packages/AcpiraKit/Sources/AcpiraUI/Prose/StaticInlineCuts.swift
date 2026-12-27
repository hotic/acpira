import Foundation

/// Prose pages parse independently. Move cuts that fall inside an inline atom to its end, rather than
/// reparsing the whole reply to find those few cuts. Fence and table bodies are handled separately.
enum StaticInlineCuts {
  @discardableResult
  static func adjust(_ cuts: inout [String.Index], indices: Range<Int>, in source: String,
                     prose: Range<String.Index>) -> Bool {
    guard !indices.isEmpty else { return false }
    var contiguous = source
    return contiguous.withUTF8 { raw in
      let lo = source.utf8.distance(from: source.startIndex, to: prose.lowerBound)
      let hi = source.utf8.distance(from: source.startIndex, to: prose.upperBound)
      guard lo < hi else { return false }
      // Common settled history already cuts between paragraphs or list items separated by blank lines.
      if indices.allSatisfy({ followsBlankLine(source.utf8.distance(from: source.startIndex, to: cuts[$0]), in: raw) }) {
        return false
      }
      let bytes = UnsafeBufferPointer(rebasing: raw[lo..<hi])
      let hasBrackets = contains(91, in: bytes)
      let hasTicks = contains(96, in: bytes)
      guard hasBrackets || hasTicks || contains(60, in: bytes) || contains(92, in: bytes)
              || contains(58, in: bytes) || "www.".utf8.withContiguousStorageIfAvailable({
                memmem(bytes.baseAddress!, bytes.count, $0.baseAddress!, $0.count) != nil
              }) == true else { return false }
      let brackets = hasBrackets ? pairs(bytes, open: 91, close: 93, escapes: true) : [:]
      let targets = brackets.isEmpty ? [:] : pairs(bytes, open: 40, close: 41, escapes: false)
      let ticks = hasTicks ? tickRuns(bytes) : [:]
      var moved = false
      var i = 0, cut = indices.lowerBound
      func cutOffset() -> Int { source.utf8.distance(from: prose.lowerBound, to: cuts[cut]) }
      var offset = cutOffset()
      func advanceCut() {
        cut += 1
        if cut < indices.upperBound { offset = cutOffset() }
      }
      while i < bytes.count && cut < indices.upperBound {
        guard offset > i else { advanceCut(); continue }
        let end: Int
        switch bytes[i] {
        case 92 where i + 1 < bytes.count && bytes[i + 1] < 128:
          end = i + 2
        case 96:
          var next = i + 1
          while next < bytes.count && bytes[next] == 96 { next += 1 }
          if let runs = ticks[next - i], let close = first(after: i, in: runs) { end = close + next - i }
          else { i = next; continue }
        case 91, 33:
          let start = bytes[i] == 33 ? i + 1 : i
          guard let labelEnd = brackets[start] else { i += 1; continue }
          let suffix = labelEnd + 1
          if let target = targets[suffix] { end = target + 1 }
          else if let reference = brackets[suffix] { end = reference + 1 }
          else if suffix < bytes.count && bytes[suffix] == 58 {
            end = bytes[suffix...].firstIndex(of: 10) ?? bytes.count
          } else { end = suffix }
        case 60:
          var next = i + 1
          while next < bytes.count && bytes[next] != 62 && bytes[next] != 60 && !isSpace(bytes[next]) { next += 1 }
          guard next < bytes.count && bytes[next] == 62 else { i += 1; continue }
          end = next + 1
        case 97 where bytes[i...].starts(with: SessionLinks.prefix.utf8),
             104 where bytes[i...].starts(with: "https://".utf8) || bytes[i...].starts(with: "http://".utf8),
             119 where bytes[i...].starts(with: "www.".utf8):
          var next = i + 1
          while next < bytes.count && bytes[next] != 60 && !isSpace(bytes[next]) { next += 1 }
          end = next
        default:
          i += 1
          continue
        }
        if offset < end {
          let goal = source.utf8.index(prose.lowerBound, offsetBy: end)
          let edge = graphemeBoundary(in: source, at: goal, from: cuts[cut])
          while cut < indices.upperBound && cuts[cut] < edge {
            cuts[cut] = edge
            moved = true
            advanceCut()
          }
        }
        i = end
      }
      return moved
    }
  }

  private static func followsBlankLine(_ offset: Int, in bytes: UnsafeBufferPointer<UInt8>) -> Bool {
    guard offset >= 2, bytes[offset - 1] == 10 else { return false }
    var i = offset - 2
    if bytes[i] == 13 { i -= 1 }
    while i >= 0 && (bytes[i] == 32 || bytes[i] == 9) { i -= 1 }
    return i >= 0 && bytes[i] == 10
  }

  private static func contains(_ byte: Int32, in bytes: UnsafeBufferPointer<UInt8>) -> Bool {
    memchr(bytes.baseAddress!, byte, bytes.count) != nil
  }

  private static func isSpace(_ byte: UInt8) -> Bool { byte == 32 || (9...13).contains(byte) }

  private static func pairs(_ bytes: UnsafeBufferPointer<UInt8>, open: UInt8, close: UInt8,
                            escapes: Bool) -> [Int: Int] {
    var stack: [Int] = [], ends: [Int: Int] = [:]
    var i = 0, previousLF = false
    while i < bytes.count {
      let byte = bytes[i]
      // Blank lines end the inline context, including for unmatched brackets.
      if byte == 10 {
        if previousLF { stack.removeAll(keepingCapacity: true) }
        previousLF = true
      } else if !isSpace(byte) {
        previousLF = false
      }
      if escapes && byte == 92 { i += 2; continue }
      if byte == open { stack.append(i) }
      else if byte == close, let start = stack.popLast() { ends[start] = i }
      i += 1
    }
    return ends
  }

  private static func tickRuns(_ bytes: UnsafeBufferPointer<UInt8>) -> [Int: [Int]] {
    var runs: [Int: [Int]] = [:], i = 0
    while i < bytes.count {
      guard bytes[i] == 96 else { i += 1; continue }
      let start = i
      repeat { i += 1 } while i < bytes.count && bytes[i] == 96
      runs[i - start, default: []].append(start)
    }
    return runs
  }

  private static func first(after offset: Int, in sorted: [Int]) -> Int? {
    var lo = 0, hi = sorted.count
    while lo < hi {
      let mid = (lo + hi) / 2
      if sorted[mid] <= offset { lo = mid + 1 } else { hi = mid }
    }
    return lo < sorted.count ? sorted[lo] : nil
  }
}
