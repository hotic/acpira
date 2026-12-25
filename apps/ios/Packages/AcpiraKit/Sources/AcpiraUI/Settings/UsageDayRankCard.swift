import AcpiraDesign
import SwiftUI

/// A segment and its list row share an index; the unranked remainder keeps its true width.
struct UsageDayRankCard: View {
  let tokens: Int64
  let date: String
  let parts: [UsagePart]
  let labels: UsageModelLabels

  static let rowHeight = Metrics.usageSegH + Metrics.usageSegPad
  static let scaleHeight = Metrics.usageSegH
  static func height(_ count: Int) -> CGFloat {
    Metrics.barCtl + (count == 0 ? 0 : Metrics.s3 + scaleHeight + Metrics.s2 + CGFloat(count) * rowHeight)
  }

  var body: some View {
    let figure = UsageStats.figure(tokens)
    VStack(alignment: .leading, spacing: 0) {
      HStack(alignment: .firstTextBaseline, spacing: Metrics.s1) {
        Text(verbatim: figure.value).textStyle(TypeScale.text1, weight: .semibold).foregroundStyle(Palette.fg1)
        Text(verbatim: [figure.unit, "Token"].compactMap { $0 }.joined(separator: " "))
          .textStyle(TypeScale.text4).foregroundStyle(Palette.fg2)
        Spacer(minLength: Metrics.s1)
        Text(verbatim: date).textStyle(TypeScale.text4).foregroundStyle(Palette.fg3)
      }
      .lineLimit(1).frame(height: Metrics.barCtl - 2 * Metrics.s3)
      if !parts.isEmpty {
        scale.frame(height: Self.scaleHeight).padding(.top, Metrics.s3).padding(.bottom, Metrics.s2)
        ForEach(Array(parts.enumerated()), id: \.element.key) { i, part in
          HStack(spacing: Metrics.s2) {
            Text(verbatim: String(i + 1)).textStyle(TypeScale.text4).foregroundStyle(Palette.fg3)
              .frame(width: Metrics.s3, alignment: .leading)
            Text(verbatim: labels.label[part.key]?.name ?? part.key).textStyle(TypeScale.text3)
              .foregroundStyle(Palette.fg1).lineLimit(1).truncationMode(.tail)
            Spacer(minLength: 0)
            Text(verbatim: Self.percent(part.share)).textStyle(TypeScale.text4).foregroundStyle(Palette.fg2)
              .fixedSize()
          }
          .frame(height: Self.rowHeight).accessibilityElement(children: .combine)
        }
      }
    }
    .monospacedDigit().padding(.horizontal, Metrics.pad).padding(.vertical, Metrics.s3)
  }

  static func percent(_ share: Double) -> String {
    let format = FloatingPointFormatStyle<Double>.Percent(locale: Locale(identifier: L10n.locale)).precision(.fractionLength(1))
    return share < 0.001 ? "<" + format.format(0.001) : format.format(share)
  }

  private var scale: some View {
    Canvas { ctx, size in
      let w = size.width, h = Metrics.usageTrackH, labelW = Metrics.s3
      let rail = Path(roundedRect: CGRect(x: 0, y: 0, width: w, height: h), cornerRadius: h / 2)
      var track = ctx
      track.clip(to: rail)
      track.fill(rail, with: .color(Palette.fg3.opacity(0.28)))
      var left: CGFloat = 0, previous = -labelW / 2
      for (i, part) in parts.enumerated() {
        let span = CGFloat(part.share) * w, center = left + span / 2
        let x = min(w - labelW / 2 - CGFloat(parts.count - i - 1) * labelW, max(previous + labelW, center))
        let gap = i == 0 ? 0 : min(Metrics.hairline, span / 3)
        track.fill(Path(CGRect(x: left + gap, y: 0, width: span - gap, height: h)),
                   with: .color(Palette.fg1.opacity(0.92 - Double(i) * 0.13)))
        if abs(x - center) > Metrics.hairline {
          var link = Path(); link.move(to: CGPoint(x: center, y: h)); link.addLine(to: CGPoint(x: x, y: h + Metrics.s1))
          ctx.stroke(link, with: .color(Palette.fg3), lineWidth: Metrics.hairline)
        }
        ctx.draw(Text(verbatim: String(i + 1)).font(.caption2).foregroundStyle(Palette.fg2),
                 at: CGPoint(x: x, y: h + Metrics.s1), anchor: .top)
        previous = x; left += span
      }
    }
    .accessibilityHidden(true)
  }
}
