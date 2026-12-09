import AcpiraDesign
import SwiftUI
#if os(iOS)
import ActivityKit
import WidgetKit
#endif

/// Display fields shared across the lock screen card, Dynamic Island and Watch Smart Stack
public struct LiveDisplay: Hashable, Sendable {
  public var agent: String
  public var agentName: String
  public var subtitle: String

  public init(agent: String, agentName: String, subtitle: String) {
    self.agent = agent; self.agentName = agentName; self.subtitle = subtitle
  }
}

#if os(iOS)
/// What stays the same for an activity's whole life: the session and how its agent reads
public struct LiveAttributes: ActivityAttributes {
  public typealias ContentState = LiveState

  public var session: String
  /// The paired computer the session runs on; nil for a development engine
  public var computer: String?
  /// The agent's id, which is its mark's key, and its name
  public var agent: String
  public var agentName: String
  /// The second line while the turn runs: the agent and the computer
  public var subtitle: String

  public init(session: String, computer: String?, agent: String, agentName: String, subtitle: String) {
    self.session = session; self.computer = computer; self.agent = agent; self.agentName = agentName; self.subtitle = subtitle
  }

  var display: LiveDisplay { LiveDisplay(agent: agent, agentName: agentName, subtitle: subtitle) }
}

/// The activity's lock screen card and its Dynamic Island: the widget extension's only widget
public struct LiveWidget: Widget {
  public init() {}

  public var body: some WidgetConfiguration {
    ActivityConfiguration(for: LiveAttributes.self) { context in
      LiveLockScreenSurface(display: context.attributes.display, state: context.state)
        .widgetURL(LiveLink.url(session: context.attributes.session, computer: context.attributes.computer))
    } dynamicIsland: { context in
      let display = context.attributes.display
      let state = context.state
      return DynamicIsland {
        // Flanking the camera cutout: a concentric circular badge on the left (carrying the progress ring) and a quiet
        // status/count badge on the right, hiding the hardware cutout naturally in the dark centre
        DynamicIslandExpandedRegion(.leading) {
          LiveIslandOrb(display: display, state: state)
        }
        .contentMargins(.leading, LiveMetrics.islandMarginX)
        .contentMargins(.top, LiveMetrics.islandMarginTop)
        DynamicIslandExpandedRegion(.trailing) {
          LiveIslandTrailing(state: state)
            .frame(height: LiveMetrics.orbSize, alignment: .center)
        }
        .contentMargins(.trailing, LiveMetrics.islandMarginX)
        .contentMargins(.top, LiveMetrics.islandMarginTop)
        DynamicIslandExpandedRegion(.bottom) {
          // The system masks the lower corners inside the region's margins. Inset the text within the region too.
          LiveIslandBottom(display: display, state: state)
            .padding([.horizontal, .bottom], LiveMetrics.islandTextInset)
        }
        .contentMargins(.horizontal, LiveMetrics.islandMarginX)
        .contentMargins(.bottom, LiveMetrics.islandMarginBottom)
      } compactLeading: {
        LiveRingMark(display: display, state: state, compactLeading: true)
      } compactTrailing: {
        LiveCompactTrailing(state: state)
      } minimal: {
        LiveRingMark(display: display, state: state)
      }
      .keylineTint(state.isWaiting ? Palette.warn : nil)
      .widgetURL(LiveLink.url(session: context.attributes.session, computer: context.attributes.computer))
    }
    .supplementalActivityFamilies([.small])
  }
}

/// Chooses the lock screen card or the compact Watch Smart Stack layout, and opts into translucent Liquid Glass on iOS 26+
private struct LiveLockScreenSurface: View {
  @Environment(\.activityFamily) private var family
  let display: LiveDisplay
  let state: LiveState

  var body: some View {
    Group {
      if family == .small {
        LiveSmallCard(display: display, state: state)
          .padding(.horizontal, LiveMetrics.smallPadX)
          .padding(.vertical, LiveMetrics.smallPadY)
      } else {
        LiveCard(display: display, state: state)
          .padding(.horizontal, LiveMetrics.padX)
          .padding(.vertical, LiveMetrics.padY)
      }
    }
    .liveCardSurface()
  }
}

private extension View {
  /// Clears the opaque dark default platter on iOS 26+ so the card uses the lock screen's translucent Liquid Glass
  @ViewBuilder func liveCardSurface() -> some View {
    if #available(iOS 26, *) {
      activityBackgroundTint(.clear)
        .activitySystemActionForegroundColor(.primary)
    } else {
      activitySystemActionForegroundColor(.primary)
    }
  }
}
#endif

/// Sizes for the Live Activity surfaces: drawn on system chrome rather than the app's own type scale
enum LiveMetrics {
  static let padX: CGFloat = 16
  static let padY: CGFloat = 14
  static let smallPadX: CGFloat = 12
  static let smallPadY: CGFloat = 10
  static let colGap: CGFloat = 12
  static let rowGap: CGFloat = 4
  static let tightGap: CGFloat = 6
  /// Left-column rounded tile on the lock screen matching native iOS notification icons
  static let tile: CGFloat = 38
  static let tileRadius: CGFloat = 10
  static let mark: CGFloat = 20
  static let smallTile: CGFloat = 26
  static let smallMark: CGFloat = 14
  /// Dynamic Island expanded concentric orb & aligned margins (orb radius 22 + margin 20 ≈ 42pt island corner)
  static let orbSize: CGFloat = 44
  static let orbStroke: CGFloat = 2.5
  static let orbGlyph: CGFloat = 20
  static let islandMarginX: CGFloat = 20
  static let islandMarginTop: CGFloat = 18
  static let islandMarginBottom: CGFloat = 18
  static let islandTextInset: CGFloat = 8
  /// Compact / minimal ring around the mark when a to-do list is active
  static let ringSize: CGFloat = 20
  static let compactLeadingRingSize: CGFloat = 18
  static let ringStroke: CGFloat = 1.8
  static let ringGlyph: CGFloat = 10
  static let compactMark: CGFloat = 16
  static let compactGlyph = Font.system(size: 12, weight: .semibold)
  /// Hairline progress bar inside the lock screen card's right column
  static let barHeight: CGFloat = 2.5
  static let barTopPad: CGFloat = 4
  /// Opacities
  static let tileNeutralOpacity: Double = 0.11
  static let tileTintOpacity: Double = 0.16
  static let orbIdleStroke: CGFloat = 1
  static let orbIdleStrokeOpacity: Double = 0.28
  static let barTrackOpacity: Double = 0.14
  static let barFillOpacity: Double = 0.78
  static let ringTrackOpacity: Double = 0.22
  static let waitingLineOpacity: Double = 0.9
}

/// Optical scale correction so spiky/thin marks (Claude, Gemini) read at the same visual size as dense solid marks (Antigravity)
private func opticalScale(for agent: String) -> CGFloat {
  switch agent {
  case "claude", "gemini": 1.12
  case "antigravity": 0.90
  default: 1.0
  }
}

/// A vendor's own brand colour stays consistent across every state (running or waiting)
private func brandAccent(agent: String) -> Color? {
  VendorBrand.color(agent)
}

/// Classic iOS notification two-column grid on the lock screen: icon tile on the left; title, status/step and hairline progress on the right
public struct LiveCard: View {
  let display: LiveDisplay
  let state: LiveState

  public init(display: LiveDisplay, state: LiveState) {
    self.display = display; self.state = state
  }

  public var body: some View {
    HStack(alignment: .center, spacing: LiveMetrics.colGap) {
      LiveTile(display: display, size: LiveMetrics.tile, mark: LiveMetrics.mark)
      VStack(alignment: .leading, spacing: LiveMetrics.rowGap) {
        HStack(alignment: .firstTextBaseline, spacing: LiveMetrics.tightGap) {
          Text(verbatim: state.title)
            .font(.subheadline.weight(.semibold))
            .lineLimit(1)
          Spacer(minLength: LiveMetrics.tightGap)
          LiveMetaBadge(state: state, font: .caption.weight(.medium))
        }
        LiveBodyLine(display: display, state: state)
        if let progress = state.progress, !state.isWaiting {
          LiveProgressBar(done: progress.done, total: progress.total, accent: brandAccent(agent: display.agent))
            .padding(.top, LiveMetrics.barTopPad)
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading)
    }
  }
}

/// Dynamic Island expanded leading orb: concentric with the island's top-left corner and always keeps the vendor's true colour
public struct LiveIslandOrb: View {
  let display: LiveDisplay
  let state: LiveState

  public init(display: LiveDisplay, state: LiveState) {
    self.display = display; self.state = state
  }

  public var body: some View {
    let accent = brandAccent(agent: display.agent)
    let fill = accent.map { $0.opacity(LiveMetrics.tileTintOpacity) } ?? Color.primary.opacity(LiveMetrics.tileNeutralOpacity)

    ZStack {
      Circle().fill(fill)
      if let progress = state.progress, !state.isWaiting {
        let ratio = Double(progress.done) / Double(progress.total)
        let stroke = accent ?? .primary
        Circle()
          .stroke(.primary.opacity(LiveMetrics.ringTrackOpacity), lineWidth: LiveMetrics.orbStroke)
        Circle()
          .trim(from: 0, to: max(ratio, 0.06))
          .stroke(stroke, style: StrokeStyle(lineWidth: LiveMetrics.orbStroke, lineCap: .round))
          .rotationEffect(.degrees(-90))
      } else {
        let stroke = accent.map { AnyShapeStyle($0.opacity(LiveMetrics.orbIdleStrokeOpacity)) }
          ?? AnyShapeStyle(.primary.opacity(LiveMetrics.ringTrackOpacity))
        Circle()
          .stroke(stroke, lineWidth: LiveMetrics.orbIdleStroke)
      }
      LiveGlyph(display: display, size: LiveMetrics.orbGlyph)
    }
    .frame(width: LiveMetrics.orbSize, height: LiveMetrics.orbSize)
  }
}

/// Dynamic Island expanded trailing slot flanking the camera: quiet ratio or amber waiting label
public struct LiveIslandTrailing: View {
  let state: LiveState

  public init(state: LiveState) {
    self.state = state
  }

  public var body: some View {
    LiveMetaBadge(state: state, font: state.isWaiting ? .caption.weight(.medium) : .subheadline.weight(.medium))
  }
}

/// Right-aligned status label when waiting, or to-do ratio when running
private struct LiveMetaBadge: View {
  let state: LiveState
  let font: Font

  var body: some View {
    if let status = state.status {
      Text(verbatim: status)
        .font(font)
        .foregroundStyle(Palette.warn)
        .lineLimit(1)
        .layoutPriority(1)
    } else if let badge = state.progressBadge {
      Text(verbatim: badge)
        .font(font)
        .monospacedDigit()
        .foregroundStyle(.secondary)
        .contentTransition(.numericText())
        .layoutPriority(1)
    }
  }
}

/// Dynamic Island expanded bottom region: title and current step or request
public struct LiveIslandBottom: View {
  let display: LiveDisplay
  let state: LiveState

  public init(display: LiveDisplay, state: LiveState) {
    self.display = display; self.state = state
  }

  public var body: some View {
    VStack(alignment: .leading, spacing: LiveMetrics.rowGap) {
      Text(verbatim: state.title)
        .font(.subheadline.weight(.semibold))
        .lineLimit(1)
      LiveBodyLine(display: display, state: state)
    }
    .frame(maxWidth: .infinity, alignment: .leading)
  }
}

/// Second line: waiting prompt when blocked, current step while running, else quiet subtitle
private struct LiveBodyLine: View {
  let display: LiveDisplay
  let state: LiveState

  var body: some View {
    if state.isWaiting {
      Text(verbatim: state.line ?? display.subtitle)
        .font(.footnote)
        .foregroundStyle(.primary.opacity(LiveMetrics.waitingLineOpacity))
        .lineLimit(2)
    } else if let line = state.line {
      Text(verbatim: line)
        .font(.footnote)
        .foregroundStyle(.secondary)
        .lineLimit(1)
    } else {
      Text(verbatim: display.subtitle)
        .font(.footnote)
        .foregroundStyle(.secondary)
        .lineLimit(1)
    }
  }
}

/// Compact layout for Apple Watch Smart Stack (`.small` supplemental activity family)
public struct LiveSmallCard: View {
  let display: LiveDisplay
  let state: LiveState

  public init(display: LiveDisplay, state: LiveState) {
    self.display = display; self.state = state
  }

  public var body: some View {
    HStack(alignment: .center, spacing: LiveMetrics.tightGap) {
      LiveTile(display: display, size: LiveMetrics.smallTile, mark: LiveMetrics.smallMark)
      VStack(alignment: .leading, spacing: LiveMetrics.rowGap) {
        HStack(spacing: LiveMetrics.tightGap) {
          Text(verbatim: state.title)
            .font(.footnote.weight(.semibold))
            .lineLimit(1)
          Spacer(minLength: 0)
          LiveMetaBadge(state: state, font: .caption2.weight(.medium))
        }
        LiveBodyLine(display: display, state: state)
        if let progress = state.progress, !state.isWaiting {
          LiveProgressBar(done: progress.done, total: progress.total, accent: brandAccent(agent: display.agent))
        }
      }
    }
  }
}

/// Left-column rounded square tile carrying the vendor glyph in its own brand colour
public struct LiveTile: View {
  let display: LiveDisplay
  let size: CGFloat
  let mark: CGFloat

  public init(display: LiveDisplay, size: CGFloat, mark: CGFloat) {
    self.display = display; self.size = size; self.mark = mark
  }

  public var body: some View {
    let accent = brandAccent(agent: display.agent)
    let radius = size * (LiveMetrics.tileRadius / LiveMetrics.tile)
    let fill = accent.map { $0.opacity(LiveMetrics.tileTintOpacity) } ?? Color.primary.opacity(LiveMetrics.tileNeutralOpacity)
    LiveGlyph(display: display, size: mark)
      .frame(width: size, height: size)
      .background(fill, in: RoundedRectangle(cornerRadius: radius, style: .continuous))
  }
}

/// Compact / minimal Dynamic Island badge: wraps the vendor mark in a thin circular progress ring whenever a to-do list runs
public struct LiveRingMark: View {
  let display: LiveDisplay
  let state: LiveState
  let compactLeading: Bool

  public init(display: LiveDisplay, state: LiveState, compactLeading: Bool = false) {
    self.display = display; self.state = state; self.compactLeading = compactLeading
  }

  public var body: some View {
    if let progress = state.progress, !state.isWaiting {
      let ratio = Double(progress.done) / Double(progress.total)
      let stroke = brandAccent(agent: display.agent) ?? .primary
      let size = compactLeading ? LiveMetrics.compactLeadingRingSize : LiveMetrics.ringSize
      // Keep the compact slot's footprint, but keep all ink inside its leading side, clear of the camera.
      let ring = Circle().inset(by: compactLeading ? LiveMetrics.ringStroke / 2 : 0)
      ZStack {
        ring.stroke(.primary.opacity(LiveMetrics.ringTrackOpacity), lineWidth: LiveMetrics.ringStroke)
        ring.trim(from: 0, to: max(ratio, 0.06))
          .stroke(stroke, style: StrokeStyle(lineWidth: LiveMetrics.ringStroke, lineCap: .round))
          .rotationEffect(.degrees(-90))
        LiveGlyph(display: display, size: LiveMetrics.ringGlyph)
      }
      .frame(width: size, height: size)
      .frame(width: LiveMetrics.ringSize, height: LiveMetrics.ringSize, alignment: compactLeading ? .leading : .center)
    } else {
      LiveGlyph(display: display, size: LiveMetrics.compactMark)
    }
  }
}

/// Quiet trailing indicator on the compact Dynamic Island: ratio when tracking to-dos, subtle mark when waiting or idle
public struct LiveCompactTrailing: View {
  let state: LiveState

  public init(state: LiveState) {
    self.state = state
  }

  public var body: some View {
    if state.isWaiting {
      Image(systemName: "exclamationmark")
        .font(LiveMetrics.compactGlyph)
        .foregroundStyle(Palette.warn)
    } else if let badge = state.progressBadge {
      Text(verbatim: badge)
        .font(.caption.weight(.medium))
        .monospacedDigit()
        .foregroundStyle(.secondary)
        .contentTransition(.numericText())
    } else {
      Image(systemName: "ellipsis")
        .font(LiveMetrics.compactGlyph)
        .foregroundStyle(.secondary)
    }
  }
}

/// Draws the vendor mark in its own official brand colour (or neutral ink when monochrome)
public struct LiveGlyph: View {
  let display: LiveDisplay
  let size: CGFloat

  public init(display: LiveDisplay, size: CGFloat) {
    self.display = display; self.size = size
  }

  public var body: some View {
    let layered = VendorMarks.layers[display.agent] != nil
    let tint: AnyShapeStyle = brandAccent(agent: display.agent).map(AnyShapeStyle.init) ?? AnyShapeStyle(.primary)
    let optical = size * opticalScale(for: display.agent)
    VendorMark(brand: display.agent, name: display.agentName, size: optical, fit: !layered, colored: layered)
      .foregroundStyle(tint)
      .frame(width: size, height: size)
  }
}

/// Quiet hairline progress bar for the lock screen card
public struct LiveProgressBar: View {
  let done: Int
  let total: Int
  let accent: Color?

  public init(done: Int, total: Int, accent: Color?) {
    self.done = done; self.total = total; self.accent = accent
  }

  public var body: some View {
    GeometryReader { geo in
      let ratio = CGFloat(done) / CGFloat(max(total, 1))
      ZStack(alignment: .leading) {
        Capsule().fill(.primary.opacity(LiveMetrics.barTrackOpacity))
        Capsule()
          .fill(accent.map(AnyShapeStyle.init) ?? AnyShapeStyle(.primary.opacity(LiveMetrics.barFillOpacity)))
          .frame(width: max(LiveMetrics.barHeight, geo.size.width * ratio))
      }
    }
    .frame(height: LiveMetrics.barHeight)
  }
}

private extension LiveState {
  /// Compact ratio (`"3/7"`) when structured progress is known, else the localized `count`
  var progressBadge: String? {
    if let progress { return "\(progress.done)/\(progress.total)" }
    return count
  }
}
