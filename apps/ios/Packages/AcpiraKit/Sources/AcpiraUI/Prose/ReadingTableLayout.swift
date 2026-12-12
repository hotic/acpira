import AcpiraDesign
import AcpiraMarkdown
import SwiftUI

/// A horizontal scroll view offers unbounded width. Lay out against its viewport: short columns take only
/// their widest cell, prose columns share what remains, and only their combined readable minima may overflow.
struct ReadingTableLayout: Layout {
  let columns: Int
  let viewport: CGFloat
  let alignment: [MDAlign]

  struct Geometry {
    var frames: [CGRect] = []
    var size = CGSize.zero
  }

  struct Cache {
    var geometry: Geometry?
    var viewport: CGFloat = -1
    var floor: CGFloat = -1
    var alignment: [MDAlign] = []
  }

  func makeCache(subviews: Subviews) -> Cache { Cache() }
  func updateCache(_ cache: inout Cache, subviews: Subviews) { cache = Cache() }

  private func measure(_ cells: Subviews, _ cache: inout Cache) -> Geometry {
    let pad = Metrics.pad * 2
    let floor = WebMetrics.tableReadingMin + pad
    if cache.viewport == viewport, cache.floor == floor, cache.alignment == alignment, let geometry = cache.geometry { return geometry }
    guard columns > 0 else { return Geometry() }
    let stride = columns + 1 // The first child in each row paints its background and rule.
    let rows = cells.count / stride
    let cap = max(viewport, Metrics.tableCellMax + pad, floor)
    var ideal = Array(repeating: CGFloat.zero, count: columns)
    for r in 0..<rows {
      for c in 0..<columns where ideal[c] < cap {
        ideal[c] = max(ideal[c], min(cap, ceil(cells[r * stride + c + 1].sizeThatFits(.init(width: cap, height: nil)).width)))
      }
    }
    var widths = ideal.map { min($0, floor) }
    let spare = max(0, (viewport > 0 ? viewport : ideal.reduce(0, +)) - widths.reduce(0, +))
    let weights = ideal.contains(where: { $0 > floor }) ? zip(ideal, widths).map(-) : ideal
    let total = weights.reduce(0, +)
    if total > 0 {
      for c in 0..<columns { widths[c] += spare * weights[c] / total }
    }
    var out = Geometry()
    out.size.width = widths.reduce(0, +)
    out.frames.reserveCapacity(cells.count)
    for r in 0..<rows {
      let start = out.frames.count, y = out.size.height
      out.frames.append(.zero)
      var x: CGFloat = 0, height: CGFloat = 0
      for c in 0..<columns {
        let width = widths[c]
        let size = cells[r * stride + c + 1].sizeThatFits(.init(width: width, height: nil))
        let slack = max(0, width - size.width)
        let align = c < alignment.count ? alignment[c] : MDAlign.none
        let dx = align == .right ? slack : align == .center ? slack / 2 : 0
        // Preserve the measured proposal when placing wrapped rich text, down to the fractional point.
        out.frames.append(CGRect(x: x + dx, y: y, width: width, height: size.height))
        height = max(height, size.height)
        x += width
      }
      height += r < rows - 1 ? Metrics.hairline : 0
      out.frames[start] = CGRect(x: 0, y: y, width: out.size.width, height: height)
      out.size.height += height
    }
    cache.viewport = viewport
    cache.floor = floor
    cache.alignment = alignment
    cache.geometry = out
    return out
  }

  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) -> CGSize {
    measure(subviews, &cache).size
  }

  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) {
    let geometry = measure(subviews, &cache)
    for (cell, frame) in zip(subviews, geometry.frames) {
      cell.place(at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY), anchor: .topLeading,
                 proposal: ProposedViewSize(frame.size))
    }
  }
}
