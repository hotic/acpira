#if os(iOS)
import AcpiraDesign
import ActivityKit
import SwiftUI
import WidgetKit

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
}

/// The activity's lock screen card and its Dynamic Island: the widget extension's only widget
public struct LiveWidget: Widget {
  public init() {}

  public var body: some WidgetConfiguration {
    ActivityConfiguration(for: LiveAttributes.self) { context in
      LiveCard(attributes: context.attributes, state: context.state)
        .padding(LiveMetrics.pad)
        .widgetURL(LiveLink.url(session: context.attributes.session, computer: context.attributes.computer))
    } dynamicIsland: { context in
      let (attributes, state) = (context.attributes, context.state)
      return DynamicIsland {
        // One row under the camera, as the lock screen card has it: the regions beside the camera sit higher than
        // the centre one, and a mark there never lines up with its title
        DynamicIslandExpandedRegion(.center) { LiveRow(attributes: attributes, state: state) }
        DynamicIslandExpandedRegion(.bottom) { LiveLine(state: state) }
      } compactLeading: {
        VendorMark(brand: attributes.agent, name: attributes.agentName, size: LiveMetrics.compactMark, fit: true)
      } compactTrailing: {
        LiveClock(state: state, font: LiveMetrics.compactClock)
      } minimal: {
        VendorMark(brand: attributes.agent, name: attributes.agentName, size: LiveMetrics.compactMark, fit: true)
          .foregroundStyle(state.status == nil ? AnyShapeStyle(.primary) : AnyShapeStyle(Palette.warn))
      }
      .widgetURL(LiveLink.url(session: attributes.session, computer: attributes.computer))
    }
  }
}

/// The card's own sizes: it is drawn by the system's surfaces in the system's type, not on the app's scale
enum LiveMetrics {
  static let pad: CGFloat = 16
  static let gap: CGFloat = 10
  /// The agent mark's tile, and the mark in it
  static let tile: CGFloat = 36
  static let tileRadius: CGFloat = 9
  static let mark: CGFloat = 20
  static let compactMark: CGFloat = 18
  static let clock = Font.system(size: 22, weight: .medium)
  static let compactClock = Font.system(size: 14, weight: .medium)
}

/// The lock screen card: mark, title over the agent and computer, the clock, then the line under way
struct LiveCard: View {
  let attributes: LiveAttributes
  let state: LiveState

  var body: some View {
    VStack(alignment: .leading, spacing: LiveMetrics.gap) {
      LiveRow(attributes: attributes, state: state)
      LiveLine(state: state)
    }
  }
}

/// The card's first row: the mark, the title over its second line, and the clock at the end
struct LiveRow: View {
  let attributes: LiveAttributes
  let state: LiveState

  var body: some View {
    HStack(spacing: LiveMetrics.gap) {
      LiveMark(attributes: attributes)
      LiveHead(attributes: attributes, state: state)
      Spacer(minLength: LiveMetrics.gap)
      LiveClock(state: state, font: LiveMetrics.clock)
    }
  }
}

/// The agent's mark in one ink on a faint tile, as the app's lists draw it
struct LiveMark: View {
  let attributes: LiveAttributes

  var body: some View {
    VendorMark(brand: attributes.agent, name: attributes.agentName, size: LiveMetrics.mark, fit: true)
      .frame(width: LiveMetrics.tile, height: LiveMetrics.tile)
      .background(.primary.opacity(0.12), in: RoundedRectangle(cornerRadius: LiveMetrics.tileRadius, style: .continuous))
  }
}

/// The title over the second line: the agent and computer, or why the turn waits
struct LiveHead: View {
  let attributes: LiveAttributes
  let state: LiveState

  var body: some View {
    VStack(alignment: .leading, spacing: 2) {
      Text(verbatim: state.title).font(.headline).lineLimit(1)
      if let status = state.status {
        Text(verbatim: status).font(.subheadline).foregroundStyle(Palette.warn).lineLimit(1)
      } else {
        Text(verbatim: attributes.subtitle).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
      }
    }
  }
}

/// The to-do under way with the list's count at its end, or a waiting card's request on its own
struct LiveLine: View {
  let state: LiveState

  var body: some View {
    if let line = state.line {
      HStack(spacing: LiveMetrics.gap) {
        Text(verbatim: line).font(.subheadline).lineLimit(state.status == nil ? 1 : 2)
        Spacer(minLength: 0)
        if let count = state.count {
          Text(verbatim: count).font(.subheadline).monospacedDigit().foregroundStyle(.secondary).layoutPriority(1)
        }
      }
    }
  }
}

/// The turn's clock, counting up in minutes and seconds; amber while it waits on the user. A timer text asks for all
/// the width there is, so it is laid over a hidden text of its own widest reading
struct LiveClock: View {
  let state: LiveState
  let font: Font

  var body: some View {
    if let since = state.since {
      let start = Date(timeIntervalSince1970: since / 1000)
      Text(verbatim: Date.now.timeIntervalSince(start) >= 6000 ? "000:00" : "00:00")
        .hidden()
        .overlay(alignment: .trailing) {
          Text(timerInterval: start...Date.distantFuture, countsDown: false, showsHours: false)
            .multilineTextAlignment(.trailing)
            .foregroundStyle(state.status == nil ? AnyShapeStyle(.primary) : AnyShapeStyle(Palette.warn))
        }
        .font(font)
        .monospacedDigit()
    }
  }
}
#endif
