import AcpiraDesign
import AcpiraModels
import SwiftUI

// chat/Notice.tsx (Notice, ConnectingNotice): what the session itself is doing when it is not ready. Signing in and
// unlocking the credential store happen on the computer the engine runs on (a terminal there, the keychain's
// password), so the phone says so and offers only what the engine can do by itself: a sign-in method that needs no
// terminal, a restart, taking the session over, or a fresh session.

extension EnvironmentValues {
  /// The agent the open chat runs (name for the notices, the account layer and keychain state)
  @Entry var chatAgent: AgentInfo?
}

/// One way out of the state
enum NoticeWay: Hashable {
  case restart
  case takeOver
  case newSession
  /// A sign-in method the engine runs without a terminal: its id and its (localized) name
  case login(id: String, name: String)

  var label: String {
    switch self {
    case .restart: t("common.retry")
    case .takeOver: t("notice.takeOver")
    case .newSession: t("notice.continueNew")
    case .login(_, let name): name
    }
  }
}

/// The card for a session that is not ready: glyph, title and one line, the copyable agent error, the one primary
/// way, the other ways (one plain button, or several behind a menu), and retry as an icon when it is not the primary
struct NoticeState: Equatable {
  var icon: LucideIcon
  var title: String
  var text: String
  /// The agent's own error (English, whatever the locale) next to a localized explanation: behind "Copy details"
  var detail: String?
  var primary: NoticeWay?
  var others: [NoticeWay] = []
  var showRetry = false
}

/// Notice.tsx's state table for the phone; nil while the session is ready or starting
func noticeState(_ session: SessionView, agent: AgentInfo?) -> NoticeState? {
  let status = session.status
  guard status != .ready, status != .starting, status != .unknown else { return nil }
  let name = agent?.name ?? session.agent
  let error = session.error
  let takeOver = (status == .error || status == .readonly) && session.canTakeOver == true
  if status == .auth_required {
    if agent?.accounts == true && agent?.credentialsLocked == true {
      return NoticeState(icon: .keyRound, title: t("notice.locked.title", ["agent": name]),
                         text: t("mobile.notice.unlockOnComputer"), detail: error, showRetry: true)
    }
    // A method with a terminal opens it on the computer; the rest the engine runs itself, then reconnects
    let methods = (session.authMethods ?? []).filter { $0.terminal == nil }.map { method in
      let key = "notice.method.\(session.agent):\(method.id)"
      let known = t(key)
      return NoticeWay.login(id: method.id, name: known == key ? method.name : known)
    }
    return NoticeState(icon: .lockKeyhole, title: t("notice.login.title", ["agent": name]),
                       text: t("mobile.notice.loginOnComputer"), detail: error, primary: methods.first,
                       others: Array(methods.dropFirst()), showRetry: true)
  }
  if status == .readonly || status == .closed {
    let readonly = status == .readonly
    if readonly, let device = session.runDevice, device.state != "snapshot" {
      return NoticeState(icon: .eye, title: device.name.isEmpty ? t("host.sessionCopyAnother") : device.name,
                         text: t("session.follow.\(device.state)"), primary: takeOver ? .takeOver : nil)
    }
    let noteText = readonly ? resolveViewNote(session.errorNote, fallback: error) : nil
    return NoticeState(icon: readonly ? .eye : .circlePause,
                       title: t(readonly ? "notice.readonly.title" : "notice.closed.title"),
                       text: readonly ? noteText ?? t("notice.readonly.text") : t("notice.closed.text"),
                       primary: takeOver ? .takeOver : .newSession, others: takeOver ? [.newSession] : [])
  }
  if takeOver {
    return NoticeState(icon: .triangleAlert, title: t("notice.takeOver.title"), text: t("notice.takeOver.text"),
                       detail: error, primary: .takeOver, showRetry: true)
  }
  return NoticeState(icon: .triangleAlert, title: t("notice.error.title"), text: error ?? t("notice.error.unknown"),
                     primary: .restart)
}

/// Render a structured engine notice in this app's locale, falling back to `error` for older hosts or unknown keys.
private func resolveViewNote(_ note: ViewNote?, fallback: String?) -> String? {
  guard let note else { return fallback }
  if note.key == "host.sessionCopy", (note.params?["machine"] ?? "").trimmingCharacters(in: .whitespaces).isEmpty {
    return t("host.sessionCopy", ["machine": t("host.sessionCopyAnother")])
  }
  let params: [String: CustomStringConvertible] = (note.params ?? [:]).mapValues { $0 }
  let text = t(note.key, params)
  return text == note.key ? fallback : text
}

/// The session card above the composer, in the failure card's phone layout: what is wrong and retry on the first
/// line, the explanation under it, then the actions on their own row, the copyable detail first and the way on last
struct SessionNotice: View {
  let session: SessionView
  @Environment(\.chatAgent) private var agent
  @Environment(\.sessionActions) private var actions
  @State private var copied = false

  var body: some View {
    if let state = noticeState(session, agent: agent) {
      card(state)
    }
  }

  private func card(_ state: NoticeState) -> some View {
    VStack(alignment: .leading, spacing: Metrics.s2) {
      HStack(spacing: Metrics.s2) {
        Icon(state.icon, size: Metrics.icon, strokeWidth: 1.75).foregroundStyle(Palette.popFg3)
        Text(web: state.title)
          .textStyle(TypeScale.text2, weight: .semibold)
          .foregroundStyle(Palette.fgStrong)
          .lineLimit(1)
          .frame(maxWidth: .infinity, alignment: .leading)
        if state.showRetry {
          CardCornerButton(icon: .rotateCw, label: t("common.retry"), action: actions.restart)
            .padding(.vertical, -Metrics.s2)
            .padding(.trailing, -Metrics.s1)
        }
      }
      Text(web: state.text)
        .textStyle(TypeScale.text3)
        .foregroundStyle(Palette.popFg2)
        .fixedSize(horizontal: false, vertical: true)
      if state.detail != nil || state.primary != nil || !state.others.isEmpty {
        CardActions(copy: state.detail == nil ? [] : [copied ? t("alert.copied") : t("alert.copy")]) {
          UIPasteboardBridge.copy(state.detail ?? "")
          copied = true
        } ways: {
          if state.others.count == 1, let other = state.others.first {
            Button(web: other.label) { run(other) }.modifier(CardButton(primary: false))
          } else if state.others.count > 1 {
            PopupMenu {
              ForEach(state.others, id: \.self) { way in Button(web: way.label) { run(way) } }
            } label: {
              Text(web: t("notice.moreWays"))
              Icon(.chevronDown, size: Metrics.chevron, strokeWidth: 1.75).foregroundStyle(Palette.popFg3)
            }
            .modifier(CardButton(primary: false))
            .menuStyle(.button)
          }
          if let primary = state.primary {
            Button(web: primary.label) { run(primary) }.modifier(CardButton(primary: true))
          }
        }
        .padding(.top, Metrics.s1)
      }
    }
    .padding(.horizontal, Metrics.pad)
    .padding(.vertical, Metrics.s3)
    .modifier(CardSurface())
    .task(id: copied) {
      guard copied else { return }
      try? await Task.sleep(for: .milliseconds(1500))
      copied = false
    }
  }

  private func run(_ way: NoticeWay) {
    switch way {
    case .restart: actions.restart()
    case .takeOver: actions.takeOver()
    case .newSession: actions.newSession()
    case .login(let id, _): actions.login(id)
    }
  }
}

/// What floats over the thread's lower edge rather than taking a dock slot, so neither shrinks the thread or pushes
/// its history up: the docked to-do card
struct ThreadDock: View {
  let session: SessionView
  // Values rather than the session: a streamed chunk leaves them equal and the card is not rebuilt with it
  var body: some View {
    PlanDock(entries: dockPlan(session.turns, running: session.running), running: session.running,
             goal: session.goal, goalActions: session.goalActions)
  }
}

extension EnvironmentValues {
  /// The stage holding the reply the thread draws for a held prompt (`heldStage`): its working row says it in place
  /// of "Working"
  @Entry var liveStage: String?
}

/// How long the start may last before the pill shows
private let startingDelay = Duration.milliseconds(400)

/// The chat bar's title-slot pill: shows "Starting…" (ConnectingNotice at phone width) while a session starts with no
/// reply to say it on once the start has taken a moment, and otherwise shows the machine running the session's engine
/// (`RunLocation`) with a popover detailing the full topology (including SSH hops and local takeover). Sharing one slot
/// keeps the two from colliding and lets a slow start settle into the engine pill in place.
/// iOS 26 lays the title slot out beside the back button, not centred
struct StartingTitle: ViewModifier {
  /// The session is starting with no reply to say it on (status starting, not running, not a mirror). A flag rather
  /// than the session, so a streamed chunk does not rebuild the bar's items
  let active: Bool
  /// The session's agent, named when the chat's agent is unknown
  let agent: AgentId
  /// Where the session's engine runs; nil hides the resting pill (demo / dev engine non-SSH sessions)
  var location: RunLocation?
  /// Moves an SSH host-run session onto the connected computer when offered
  var onTakeOverLocal: (() -> Void)?
  /// A composer picker is out: the pill leaves the bar with its other items (`barAside`)
  var aside = false
  @Environment(\.chatAgent) private var chatAgent
  @Environment(\.snapshot) private var snapshot
  @Environment(\.motionEnabled) private var motion
  @State private var late = false
  @State private var locationOpen = false

  private enum PillState: Hashable {
    case starting
    case location(symbol: String, engine: String)
  }

  /// Wait-to-device morph: zero bounce, matching the app's fold and composer morph pace
  private var pillAnimation: Animation? { motion ? Motion.open : nil }

  func body(content: Content) -> some View {
    let starting = active && (late || snapshot)
    let pillState: PillState? = starting
      ? .starting
      : location.map { .location(symbol: $0.symbol, engine: $0.engine) }
    let shown = !aside && pillState != nil
    content
      #if os(iOS)
      // Its own glass, the height of the bar's buttons; the shared one would draw a second capsule around it.
      // Keeping one capsule mounted lets its width morph smoothly between "Starting…" and the run-location label
      // while the faces cross-blur inside, without tearing down the toolbar item or its glass layer.
      .bareToolbarItem(placement: .title, shown: shown) {
        if let pillState {
          Button {
            if !starting { locationOpen.toggle() }
          } label: {
            ZStack {
              switch pillState {
              case .starting:
                HStack(spacing: Metrics.s2) {
                  Orb()
                  Text(web: t("devices.starting"), paragraph: false).lineLimit(1)
                }
                .padding(.horizontal, Metrics.pad)
                .fixedSize()
                .pillFaceTransition(motion)
              case .location(let symbol, let engine):
                HStack(spacing: Metrics.s1_5) {
                  Image(systemName: symbol)
                    .font(.system(size: Metrics.chevron, weight: .medium))
                    .fixedSize()
                  Text(verbatim: engine)
                    .lineLimit(1)
                    .truncationMode(.tail)
                }
                .id(pillState)
                .padding(.horizontal, Metrics.s3)
                .pillFaceTransition(motion)
              }
            }
            .textStyle(TypeScale.text3, weight: .medium)
            .foregroundStyle(Palette.popFg2)
            .frame(height: Metrics.glassCtl)
            // Keep cross-blurring glyphs inside the morphing pill without clipping the glass edge or shadow
            .clipShape(Capsule())
          }
          .buttonStyle(.plain)
          .allowsHitTesting(!starting)
          .glassSurface(starting ? .regular : .regular.interactive(), in: Capsule())
          .contentShape(Capsule())
          .animation(pillAnimation, value: pillState)
          .accessibilityElement(children: .ignore)
          .accessibilityLabel(Text(web: starting
            ? t("notice.connecting", ["agent": chatAgent?.name ?? agent])
            : (location?.spoken ?? "")))
          .accessibilityAddTraits(starting ? .updatesFrequently : .isButton)
          .accessibilityRemoveTraits(starting ? .isButton : .updatesFrequently)
          .popover(isPresented: $locationOpen) {
            if let location {
              RunLocationCard(location: location, onTakeOverLocal: onTakeOverLocal.map { act in
                {
                  locationOpen = false
                  act()
                }
              })
              .presentationCompactAdaptation(.popover)
            }
          }
        }
      }
      #endif
      .onChange(of: aside) { _, isAside in if isAside { locationOpen = false } }
      .onChange(of: starting) { _, isStarting in if isStarting { locationOpen = false } }
      .task(id: active) {
        late = false
        guard active else { return }
        try? await Task.sleep(for: startingDelay)
        withAnimation(pillAnimation) { late = true }
      }
  }
}

private extension View {
  @ViewBuilder
  func pillFaceTransition(_ motion: Bool) -> some View {
    if motion {
      transition(.blurReplace)
    } else {
      transition(.identity)
    }
  }
}

/// Popover card anchored to the chat bar's run-location pill: names the machine running the engine, any SSH split or
/// paired-computer bridge, and offers taking an SSH host session over onto the connected computer when capable
struct RunLocationCard: View {
  let location: RunLocation
  var onTakeOverLocal: (() -> Void)?

  var body: some View {
    VStack(alignment: .leading, spacing: Metrics.s2) {
      HStack(spacing: Metrics.s2) {
        Image(systemName: location.symbol)
          .font(.system(size: Metrics.icon, weight: .medium))
          .foregroundStyle(Palette.fg2)
        Text(verbatim: location.engine)
          .textStyle(TypeScale.text2, weight: .medium)
          .foregroundStyle(Palette.fg1)
          .lineLimit(1)
          .truncationMode(.tail)
      }
      Text(web: location.summary)
        .textStyle(TypeScale.text3)
        .foregroundStyle(Palette.fg3)
        .fixedSize(horizontal: false, vertical: true)
      if let viaLine = location.viaLine {
        Text(web: viaLine)
          .textStyle(TypeScale.text3)
          .foregroundStyle(Palette.fg3)
          .fixedSize(horizontal: false, vertical: true)
      }
      if location.canTakeOverLocal, let onTakeOverLocal {
        Button(action: onTakeOverLocal) {
          HStack(spacing: Metrics.s1_5) {
            Image(systemName: location.viaSymbol)
              .font(.system(size: Metrics.chevron, weight: .medium))
            Text(web: location.takeOverLabel, paragraph: false)
          }
        }
        .modifier(CardButton(primary: false))
        .padding(.top, Metrics.s1)
      }
    }
    .padding(Metrics.s3)
    .frame(width: Metrics.popLg, alignment: .leading)
  }
}
