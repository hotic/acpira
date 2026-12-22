import AcpiraDesign
import SwiftUI

// ui/Shimmer.tsx: a soft band sweeps over the running verb. Under motion = none (and reduced motion) the label is plain fg-2.

public struct Shimmer: View {
  @Environment(\.motionEnabled) private var motion
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.actionTone) private var action
  let text: String
  var active: Bool

  public init(_ text: String, active: Bool = true) { self.text = text; self.active = active }

  public var body: some View {
    if !active {
      Text(web: text)
    } else if !motion || reduceMotion {
      // --fg-2, which an action row redefines as its own ink
      Text(web: text).foregroundStyle(action ? Palette.actionFg : Palette.fg2)
    } else {
      Text(web: text)
        .foregroundStyle(Palette.shimmerBase)
        .overlay {
          GeometryReader { geo in
            Loop(period: Motion.shimmerCycle) {
              LinearGradient(colors: [.clear, Palette.fgStrong, .clear], startPoint: .leading, endPoint: .trailing)
                .frame(width: geo.size.width)
            } move: { band, far in
              band.offset(x: (far ? 1 : -1) * geo.size.width)
            }
            .id(geo.size.width)
          }
          // Tint the existing glyphs: a separately laid-out highlight can land off the base text.
          .blendMode(.sourceAtop)
          .allowsHitTesting(false)
          .accessibilityHidden(true)
        }
        .compositingGroup()
    }
  }
}
