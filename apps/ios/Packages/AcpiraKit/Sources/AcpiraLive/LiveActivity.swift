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
        // Keep identity and status on the same sides of the camera when the island expands.
        DynamicIslandExpandedRegion(.leading) {
          LiveIslandMark(display: display, expanded: true)
        }
        .contentMargins(.leading, LiveMetrics.islandMarginX)
        .contentMargins(.top, LiveMetrics.islandMarginTop)
        DynamicIslandExpandedRegion(.trailing) {
          LiveIslandTrailing(state: state, expanded: true)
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
        LiveIslandMark(display: display, expanded: false)
      } compactTrailing: {
        LiveIslandTrailing(state: state, expanded: false)
      } minimal: {
        // The detached island keeps the same mark, with the current reading available to VoiceOver.
        LiveIslandMark(display: display, expanded: false)
          .accessibilityValue(Text(verbatim: state.status ?? state.progressBadge ?? state.title))
      }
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
  /// Expanded header: align both ends with the text below the camera
  static let islandHeader: CGFloat = 32
  static let islandMark: CGFloat = 24
  static let islandMarginX: CGFloat = 20
  static let islandMarginTop: CGFloat = 18
  static let islandMarginBottom: CGFloat = 18
  static let islandTextInset: CGFloat = 8
  static let islandReading = Font.system(size: 19, weight: .medium, design: .rounded)
  static let compactReading = Font.system(size: 14, weight: .medium, design: .rounded)
  static let compactSlot: CGFloat = 20
  static let compactMark: CGFloat = 16
  /// A third minute digit can appear without a new update to lay out the timer
  static let timerMinScale: CGFloat = 0.8
  /// Hairline progress bar on the lock screen and Smart Stack cards
  static let barHeight: CGFloat = 2.5
  static let barTopPad: CGFloat = 4
  /// Opacities
  static let tileNeutralOpacity: Double = 0.11
  static let tileTintOpacity: Double = 0.16
  static let barTrackOpacity: Double = 0.14
  static let barFillOpacity: Double = 0.78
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

/// Leave room for the optical correction even in the compact slot next to the camera.
struct LiveIslandMark: View {
  let display: LiveDisplay
  let expanded: Bool

  var body: some View {
    LiveGlyph(display: display, size: expanded ? LiveMetrics.islandMark : LiveMetrics.compactMark)
      .frame(width: expanded ? LiveMetrics.islandMark : LiveMetrics.compactSlot,
             height: expanded ? LiveMetrics.islandHeader : LiveMetrics.compactSlot)
      .padding(.leading, expanded ? LiveMetrics.islandTextInset : 0)
      .accessibilityElement(children: .ignore)
      .accessibilityLabel(Text(verbatim: display.agentName))
  }
}

/// Show one reading alongside the mark. In narrow presentations a small graphic replaces the full reading.
struct LiveIslandTrailing: View {
  let state: LiveState
  let expanded: Bool

  var body: some View {
    Group {
      if let status = state.status {
        if expanded {
          Text(verbatim: status)
            .font(LiveMetrics.compactReading)
            .multilineTextAlignment(.trailing)
            .lineLimit(2)
            .foregroundStyle(Palette.warn)
        } else {
          Image(systemName: "ellipsis.bubble.fill")
            .foregroundStyle(Palette.warn)
            .accessibilityLabel(Text(verbatim: status))
        }
      } else if let progress = state.progress {
        // A checked list means the to-dos are done. The turn itself can still be running.
        let checked = progress.done == progress.total
        ViewThatFits(in: .horizontal) {
          if expanded || !checked {
            HStack(spacing: 0) {
              Text(verbatim: String(progress.done))
                .contentTransition(.numericText(value: Double(progress.done)))
              Text(verbatim: "/\(progress.total)").foregroundStyle(.secondary)
            }
            .lineLimit(1)
          }
          Image(systemName: checked ? "checklist.checked" : "checklist")
            .foregroundStyle(checked ? Palette.ok : Color.primary)
            .contentTransition(.symbolEffect(.replace))
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: state.count ?? "\(progress.done)/\(progress.total)"))
      } else if let count = state.count {
        ViewThatFits(in: .horizontal) {
          Text(verbatim: count).lineLimit(1)
          Image(systemName: "checklist").accessibilityLabel(Text(verbatim: count))
        }
      } else {
        ViewThatFits(in: .horizontal) {
          if let since = state.since, since > 0, since <= Date.now.timeIntervalSince1970 * 1000 {
            let start = Date(timeIntervalSince1970: since / 1000)
            // Timer text takes all offered space. Reserve the width of the digits instead.
            Text(verbatim: "00:00").hidden().overlay(alignment: .trailing) {
              Text(timerInterval: start...Date.distantFuture, countsDown: false, showsHours: false)
                .multilineTextAlignment(.trailing)
                .lineLimit(1)
                .minimumScaleFactor(LiveMetrics.timerMinScale)
            }
          }
          Image(systemName: "hourglass").foregroundStyle(.secondary)
        }
      }
    }
    .font(expanded ? LiveMetrics.islandReading : LiveMetrics.compactReading)
    .monospacedDigit()
    .frame(minHeight: expanded ? LiveMetrics.islandHeader : LiveMetrics.compactSlot)
    .padding(.trailing, expanded ? LiveMetrics.islandTextInset : 0)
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
        .font(.headline)
        .lineLimit(1)
      // Only the cards use the agent and computer as a fallback. Let the island shrink without a step or request.
      if let line = state.line, line.contains(where: { !$0.isWhitespace }) {
        LiveBodyLine(display: display, state: state)
      }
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

/// Continuous progress on the lock screen and Smart Stack cards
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
        if done > 0 {
          Capsule()
            .fill(accent.map(AnyShapeStyle.init) ?? AnyShapeStyle(.primary.opacity(LiveMetrics.barFillOpacity)))
            .frame(width: max(LiveMetrics.barHeight, geo.size.width * ratio))
        }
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
