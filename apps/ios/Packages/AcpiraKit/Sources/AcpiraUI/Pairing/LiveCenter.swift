import AcpiraLive
import AcpiraModels
import AcpiraSync
import Foundation
import Observation
#if os(iOS)
import ActivityKit
#endif

// The running turn as a Live Activity (AcpiraLive). The app starts one for the turn the list leads with and keeps it
// true while its wire is up; the activity's own APNs token goes to the computer (`PairedConnection.registerLive`),
// whose gateway updates and ends it once iOS suspended the app. A computer that cannot push gets none: its activity
// would stand as it was at the suspension, a clock running on a turn long over.

/// What a list's activity shows, and for which session
struct LiveShown: Equatable {
  var session: String
  var agent: AgentId
  var agentName: String
  var state: LiveState

  /// The turn started last among those running (most likely the one just sent), a waiting one when none runs; nil
  /// when nothing runs or waits. The words are the engine's `live_state` (session_manager/changes.rs) in the phone's
  /// language: its to-do under way with the list's count, or why it waits with the card's request
  static func of(_ summaries: [SessionSummary], agentName: (AgentId) -> String) -> LiveShown? {
    let held = summaries.filter { $0.live != nil && ($0.state == .working || $0.state == .waiting) }
    let running = held.filter { $0.state == .working }.max { ($0.live?.since ?? 0) < ($1.live?.since ?? 0) }
    guard let lead = running ?? held.first, let live = lead.live else { return nil }
    let name = agentName(lead.agent)
    let waiting = lead.state == .waiting
    let ask = waiting ? live.ask : nil
    let todo = ask == nil ? live.todo : nil
    let status = ask != nil ? t("host.awaitingApproval") : waiting ? t("host.attention.waiting", ["agent": name]) : nil
    let count = todo.map { t("mobile.live.todoCount", ["done": $0.done, "total": $0.total]) }
    return LiveShown(session: lead.id, agent: lead.agent, agentName: name,
                     state: LiveState(title: lead.title, status: status, line: ask?.text ?? todo?.current,
                                      count: count, done: todo?.done, total: todo?.total, since: live.since))
  }
}

final class LiveCenter {
  static let shared = LiveCenter()

  private weak var model: AppModel?
  private var wire: (any PairedConnection)?
  private var computerName: String?
  /// The turn an activity was last started for (its session and start): one the user swiped away does not come back
  private var asked: (session: String, since: Double?)?
  /// The activity calls, one after another
  private var chain: Task<Void, Never>?
  /// What follows each activity's token, by session
  private var tokens: [String: Task<Void, Never>] = [:]
  /// A new wire: its computer is told the tokens again (its gateway keeps them in memory)
  private var rewire = false

  /// The app model the screens follow now, and the paired wire it came over (nil: a development engine or the demo)
  func follow(_ model: AppModel, wire: (any PairedConnection)?, computerName: String?) {
    self.model = model
    self.wire = wire
    self.computerName = computerName
    rewire = true
    track(model)
  }

  /// Applies the list's activity now and again at its next change
  private func track(_ model: AppModel) {
    guard self.model === model else { return }
    let shown: LiveShown?? = withObservationTracking {
      // Only the engine's own list says a turn is over: one carried over from a wire that ended does not
      model.live && model.current ? .some(LiveShown.of(model.summaries) { model.agent($0).name }) : nil
    } onChange: { [weak self, weak model] in
      Task { @MainActor in
        if let self, let model { self.track(model) }
      }
    }
    guard let shown else { return }
    apply(shown, computer: model.computer)
  }

  private func apply(_ want: LiveShown?, computer: String?) {
    #if os(iOS)
    let (wire, computerName, earlier, fresh) = (wire, computerName, chain, rewire)
    rewire = false
    chain = Task {
      await earlier?.value
      let mine = Activity<LiveAttributes>.activities.filter { $0.attributes.computer == computer }
      // Over, or another turn leads now
      for activity in mine where activity.attributes.session != want?.session {
        // An activity is not Sendable to the compiler; ActivityKit's own calls are made for any context
        nonisolated(unsafe) let activity = activity
        tokens.removeValue(forKey: activity.attributes.session)?.cancel()
        await activity.end(nil, dismissalPolicy: .immediate)
        await wire?.registerLive(session: activity.attributes.session, nil)
      }
      guard let want else { return }
      if let found = mine.first(where: { $0.attributes.session == want.session }) {
        nonisolated(unsafe) let activity = found
        if activity.content.state != want.state { await activity.update(ActivityContent(state: want.state, staleDate: nil)) }
        if fresh || tokens[want.session] == nil { followToken(of: activity, wire: wire) }
        return
      }
      guard asked?.session != want.session || asked?.since != want.state.since else { return }
      // A paired computer must be able to update what the app starts; a development engine's is the developer's own
      guard ActivityAuthorizationInfo().areActivitiesEnabled, wire?.liveUpdates ?? (computer == nil) else { return }
      asked = (want.session, want.state.since)
      let subtitle = computerName.map { t("mobile.live.agentOn", ["agent": want.agentName, "computer": $0]) } ?? want.agentName
      let attributes = LiveAttributes(session: want.session, computer: computer, agent: want.agent, agentName: want.agentName,
                                      subtitle: subtitle)
      // In the background a request fails: the activity then starts with the app's next time in front
      guard let activity = try? Activity.request(attributes: attributes, content: ActivityContent(state: want.state, staleDate: nil),
                                                 pushType: wire == nil ? nil : .token) else {
        asked = nil
        return
      }
      followToken(of: activity, wire: wire)
    }
    #endif
  }

  #if os(iOS)
  /// Tells the computer where the activity's updates go: its token now, and each one ActivityKit replaces it with
  private func followToken(of activity: Activity<LiveAttributes>, wire: (any PairedConnection)?) {
    let session = activity.attributes.session
    tokens[session]?.cancel()
    guard let wire else { return }
    tokens[session] = Task {
      if let token = activity.pushToken { await wire.registerLive(session: session, PushCenter.target(token: token)) }
      for await token in activity.pushTokenUpdates {
        await wire.registerLive(session: session, PushCenter.target(token: token))
      }
    }
  }
  #endif
}
