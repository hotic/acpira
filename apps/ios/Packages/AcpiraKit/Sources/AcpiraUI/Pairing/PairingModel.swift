import AcpiraSync
import Foundation
import Observation
import SwiftUI
import Synchronization

// The phone's paired computers as the screens see them: the list, the one the session list follows, every computer's
// state, and the add-computer sheet. Everything goes through `PairingService`; the app model is not wired to it yet, it
// takes the selected computer's wire from `onConnection` once integrated.

/// The followed computer's wire
enum PairLink: Equatable {
  case idle, connecting
  case online(PathKind)
  case failed(ConnectionError)

  /// Whether returning to the foreground should automatically dial again.
  var canAutoRedial: Bool {
    switch self {
    case .connecting, .failed(.revoked), .failed(.incompatible): false
    case .idle, .online, .failed(.offline), .failed(.other), .failed(.suspended): true
    }
  }
}

/// The camera card's state pinned for screenshots (`-pairing.camera`); `auto` scans with the camera where the device has
/// one and access is granted
enum PairCamera: String {
  case auto, unavailable, denied
}

@Observable
final class PairingModel {
  let service: any PairingService
  /// The camera card's source on this run
  let camera: PairCamera
  /// Paired computers, most recently paired first
  private(set) var computers: [PairedComputer] = []
  /// The service returned the list at least once (including a genuinely empty list).
  private(set) var loaded = false
  private(set) var loadError: String?
  /// What a probe (or the followed computer's live wire) last said about each computer
  private(set) var presence: [String: Presence] = [:]
  private(set) var link: PairLink = .idle
  /// Where the followed computer's last dial stopped, while its failure shows
  private(set) var diagnosis: ConnectionDiagnosis?
  /// The followed computer, kept across launches
  private(set) var selectedId: String?
  /// The add-computer sheet over the list
  var addOpen = false
  /// The first-run flow is on screen and pairs in place: the add-computer sheet stays down meanwhile
  var onboarding = false
  /// An `acpira://pair/…` link waiting for confirmation in the sheet
  var pendingLink: String?

  /// The followed computer's open wire. Integration point: the app model takes it in `onConnection` and reports its
  /// end with `connectionEnded`
  @ObservationIgnored private(set) var connection: (any PairedConnection)?
  @ObservationIgnored var onConnection: ((PairedComputer, any PairedConnection) -> Void)?
  @ObservationIgnored var onDemo: (() -> Void)?
  @ObservationIgnored private var dialing: Task<Void, Never>?
  @ObservationIgnored private var dialingId: UUID?
  @ObservationIgnored private var watching: Task<Void, Never>?
  /// Pending debounced path update for the current wire
  @ObservationIgnored private var pathPending: Task<Void, Never>?
  /// Last path published to `link` / `presence` for the current wire
  @ObservationIgnored private var publishedPath: PathKind?
  /// The next dial after a wire that ended on its own (`ended`)
  @ObservationIgnored private var redial: Task<Void, Never>?
  @ObservationIgnored private var redialId: UUID?
  /// In-flight foreground recovery coordinating `service.enterForeground()` with auto-redial
  @ObservationIgnored private var resumingTask: Task<Void, Never>?
  @ObservationIgnored private var resumingId: UUID?
  /// Listens to `service.networkRestored()` to wake backed-off redials as soon as connectivity returns
  @ObservationIgnored private var networkObserver: Task<Void, Never>?
  /// Wires in a row that failed or ended before they settled
  @ObservationIgnored private var failures = 0
  /// Dialing again after a wire that was up got lost, as opposed to a computer that never answered
  @ObservationIgnored private var reconnecting = false
  /// The app is in front (RootView's scene phase): a wire or a dial ending as suspended there is dialed again
  @ObservationIgnored var front = true {
    didSet {
      guard !front, oldValue else { return }
      // Never dial or hold stale pre-background dials / backoff timers in the background: clearing `.connecting`
      // ensures returning to the foreground redials immediately on the fresh foreground endpoint.
      resumingTask?.cancel()
      resumingTask = nil
      resumingId = nil
      redial?.cancel()
      redial = nil
      redialId = nil
      if let activeDial = dialing {
        activeDial.cancel()
        dialing = nil
        dialingId = nil
      }
      if connection == nil, link == .connecting {
        link = .idle
      }
    }
  }
  /// When the current wire came up
  @ObservationIgnored private var wiredAt: ContinuousClock.Instant?
  /// Whether the followed computer survives a relaunch (the preview service starts from its scenario every time)
  @ObservationIgnored private let remembers: Bool
  @ObservationIgnored private let timing: Timing

  /// Configurable timing knobs (production defaults match the static constants; tests can shorten or zero them).
  struct Timing: Sendable {
    var quickRedials: [Duration] = PairingModel.quickRedials
    var firstQuietRedial: Duration = PairingModel.firstQuietRedial
    var firstQuietRedials: Int = PairingModel.firstQuietRedials
    var slowRedial: Duration = PairingModel.slowRedial
    var settled: Duration = PairingModel.settled
    var pathDebounce: Duration = PairingModel.pathDebounce
    var refreshProbeMs: UInt64 = PairingModel.refreshProbeMs
    var refreshWaitCap: Duration = PairingModel.refreshWaitCap
  }

  static let selectedKey = "acpira.pair.selected"
  /// The waits before dialing again after a wire was lost (a network switch, a relay gone quiet). The screens stay as
  /// they were meanwhile, and the link reads as connecting
  static let quickRedials: [Duration] = [.milliseconds(300), .seconds(1), .seconds(2), .seconds(4), .seconds(8)]
  /// Past those the offline page shows with its Retry, and a quiet dial every so often brings the computer back by
  /// itself once it answers: soon for the first few (a node that just started may not have reached its relay yet),
  /// then seldom
  static let slowRedial: Duration = .seconds(15)
  static let firstQuietRedial: Duration = .seconds(3)
  static let firstQuietRedials = 2
  /// A wire up this long counts as a success, so the next loss starts the quick dials over; one that keeps dropping
  /// sooner (an engine that fails right away) runs out of them
  static let settled: Duration = .seconds(10)
  /// Debounce window for subsequent path changes on the same wire so transient Direct <-> Relay blips do not flicker
  static let pathDebounce: Duration = .milliseconds(1_500)
  /// Fast probe timeout used during manual pull-to-refresh on an already-connected wire
  static let refreshProbeMs: UInt64 = 2_000
  /// Maximum time manual pull-to-refresh holds the spinner while waiting for a fresh dial or presence update
  static let refreshWaitCap: Duration = .seconds(3)

  init(service: any PairingService, camera: PairCamera = .auto, remembers: Bool = true, timing: Timing = Timing()) {
    self.service = service
    self.camera = camera
    self.remembers = remembers
    self.timing = timing
  }

  isolated deinit {
    networkObserver?.cancel()
  }

  /// Whether a foreground recovery, dial, or redial timer is active (used by lifecycle soak tests)
  var hasActiveTask: Bool {
    resumingTask != nil || dialing != nil || redial != nil
  }

  /// The computer the session list follows: the chosen one, else the most recently paired
  var selected: PairedComputer? { computers.first { $0.id == selectedId } ?? computers.first }

  /// Reads the paired computers, probes them and dials the followed one
  func load() async {
    guard !loaded else { return }
    do {
      let list = try await service.computers()
      // Unlock, scene activation and the initial task can all request the first load; only one starts the dial.
      guard !loaded, !Task.isCancelled else { return }
      computers = list
    } catch {
      if !loaded, !Task.isCancelled { loadError = error.localizedDescription }
      return
    }
    if remembers { selectedId = UserDefaults.standard.string(forKey: Self.selectedKey) }
    loadError = nil
    loaded = true
    startNetworkObserver()
    guard front else { return }
    connectSelected()
    await refreshPresence()
  }

  private func startNetworkObserver() {
    guard networkObserver == nil else { return }
    let stream = service.networkRestored()
    networkObserver = Task { [weak self] in
      for await _ in stream {
        guard !Task.isCancelled, let self else { return }
        self.handleNetworkRestored()
      }
    }
  }

  private func handleNetworkRestored() {
    guard front, connection == nil, selected != nil, resumingTask == nil, link.canAutoRedial else { return }
    connectSelected(resuming: reconnecting)
  }

  /// Every computer's state, probed side by side; the followed one keeps its live wire's word. It is not probed while
  /// its own dial or wire is up: the gateway keeps one connection per device, so a probe landing after the dial
  /// replaced the app's wire
  func refreshPresence() async {
    guard loaded else { return }
    if let resumingTask { await resumingTask.value }
    let service = service
    let probing = computers.filter { !($0.id == selected?.id && wired) }
    let probed = await withTaskGroup(of: (String, Presence?).self) { group in
      for computer in probing { group.addTask { (computer.id, await service.presence(of: computer)) } }
      var out: [String: Presence] = [:]
      for await (id, state) in group { if let state { out[id] = state } }
      return out
    }
    for (id, state) in probed where !(id == selected?.id && link != .idle && link != .connecting) { presence[id] = state }
    if let updated = try? await service.computers() { computers = updated }
  }

  /// The followed computer is being dialed or its wire is up
  var wired: Bool {
    if resumingTask != nil { return true }
    return switch link {
    case .connecting, .online: true
    case .idle, .failed: false
    }
  }

  /// Coordinates returning to the foreground: awaits `service.enterForeground()` before inspecting `connection` and
  /// dialing, eliminating the race between `willEnterForegroundNotification` and SwiftUI's `scenePhase == .active`.
  func resumeFromForeground() {
    guard front, selected != nil else { return }
    guard resumingTask == nil else { return }
    let id = UUID()
    resumingId = id
    resumingTask = Task {
      defer {
        if resumingId == id {
          resumingTask = nil
          resumingId = nil
        }
      }
      await service.enterForeground()
      guard !Task.isCancelled, front, selected != nil else { return }
      if let wire = connection {
        if wire.endReason() != nil {
          // The wire was closed during foreground recovery (long-background node rebuild or failed fast probe).
          reconnecting = true
          connectSelected(resuming: true)
        }
      } else if link.canAutoRedial || redial != nil {
        connectSelected(resuming: true)
      }
    }
  }

  /// User-initiated refresh (home pull-to-refresh or Retry): fast-probes a live wire and verifies application-layer
  /// health via `checkAlive` (e.g. `model.resyncSessions()`). If transport probing passes but the application protocol
  /// fails to respond in time, forces a fresh dial instead of stranding the user on a zombie wire.
  func manualRefreshChecking(_ checkAlive: @escaping () async -> Bool) async {
    guard let computer = selected else { return }
    if let wire = connection, wire.endReason() == nil {
      let alive = await wire.probe(withinMs: timing.refreshProbeMs)
      guard selected?.id == computer.id else { return }
      if connection as AnyObject === wire as AnyObject {
        if alive && wire.endReason() == nil {
          let healthy = await checkAlive()
          guard selected?.id == computer.id else { return }
          if healthy || connection as AnyObject !== wire as AnyObject {
            Task { await self.refreshPresence() }
            return
          }
        }
        await forceFreshDial(preserveReconnecting: true)
        return
      }
      if let newer = connection, newer.endReason() == nil {
        let healthy = await checkAlive()
        guard selected?.id == computer.id else { return }
        if healthy || connection as AnyObject !== newer as AnyObject {
          Task { await self.refreshPresence() }
          return
        }
      }
      await forceFreshDial(preserveReconnecting: true)
      return
    }
    await forceFreshDial(preserveReconnecting: reconnecting)
  }

  func manualRefresh(onAlive: @escaping () async -> Void = {}) async {
    await manualRefreshChecking {
      await onAlive()
      return true
    }
  }

  private func forceFreshDial(preserveReconnecting: Bool) async {
    resumingTask?.cancel()
    resumingTask = nil
    resumingId = nil
    redial?.cancel()
    redial = nil
    redialId = nil
    dialing?.cancel()
    dialing = nil
    dialingId = nil
    watching?.cancel()
    watching = nil
    pathPending?.cancel()
    pathPending = nil
    publishedPath = nil
    connection?.close()
    connection = nil
    wiredAt = nil
    failures = 0
    if !preserveReconnecting { reconnecting = false }
    diagnosis = nil
    guard let computer = selected else {
      link = .idle
      return
    }
    link = .connecting
    await service.resetNode()
    guard front, selected?.id == computer.id else {
      if !front, connection == nil, link == .connecting { link = .idle }
      return
    }
    dial(quiet: false)
    if let activeDial = dialing {
      await waitUpTo(timing.refreshWaitCap, for: activeDial)
    }
  }

  /// Waits for `task` to finish or `limit` to elapse without cancelling `task`, so pull-to-refresh never hangs forever
  /// while still letting a slow dial finish in the background.
  private func waitUpTo(_ limit: Duration, for task: Task<Void, Never>) async {
    struct Gate {
      var continuation: CheckedContinuation<Void, Never>?
      var finished = false
    }
    let gate = Mutex(Gate())
    let finish: @Sendable () -> Void = {
      let cont = gate.withLock { g -> CheckedContinuation<Void, Never>? in
        guard !g.finished else { return nil }
        g.finished = true
        defer { g.continuation = nil }
        return g.continuation
      }
      cont?.resume()
    }
    await withTaskCancellationHandler {
      await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
        let alreadyDone = gate.withLock { g -> Bool in
          if g.finished { return true }
          g.continuation = continuation
          return false
        }
        if alreadyDone {
          continuation.resume()
          return
        }
        let timer = Task {
          try? await Task.sleep(for: limit)
          finish()
        }
        Task {
          await task.value
          timer.cancel()
          finish()
        }
      }
    } onCancel: {
      finish()
    }
  }

  /// Follows another computer
  func select(_ id: String) {
    guard id != selected?.id, computers.contains(where: { $0.id == id }) else { return }
    selectedId = id
    if remembers { UserDefaults.standard.set(id, forKey: Self.selectedKey) }
    connectSelected()
  }

  /// Dials the followed computer, dropping any wire to the previous one. resuming: the app came back from the
  /// background; a wire the service closed there was up, so a dial that fails now gets the quick dials of a lost wire
  /// (connecting) rather than the offline page of a computer that never answered
  func connectSelected(resuming: Bool = false) {
    failures = 0
    if !resuming { reconnecting = false }
    // Another computer's, or a tap on Retry: the dial about to run tells anew
    diagnosis = nil
    dial(quiet: false)
  }

  /// quiet: keep the offline page up while it dials (the slow redial), so a computer still away changes nothing
  private func dial(quiet: Bool) {
    redial?.cancel()
    redial = nil
    redialId = nil
    dialing?.cancel()
    dialing = nil
    dialingId = nil
    watching?.cancel()
    watching = nil
    pathPending?.cancel()
    pathPending = nil
    publishedPath = nil
    connection?.close()
    connection = nil
    // The up time was the closed wire's: a switch to another computer (or a new pairing) whose first dial fails is a
    // computer that did not answer, not a lost wire, so it shows offline instead of minutes of quick redials
    wiredAt = nil
    guard let computer = selected else {
      link = .idle
      return
    }
    if !quiet { link = .connecting }
    let service = service
    let dialId = UUID()
    dialingId = dialId
    dialing = Task {
      defer {
        if dialingId == dialId {
          dialing = nil
          dialingId = nil
        }
      }
      do {
        let wire = try await service.connect(computer)
        let updated = try? await service.computers()
        guard !Task.isCancelled, selected?.id == computer.id, front else {
          wire.close()
          if !front, selected?.id == computer.id, connection == nil, link == .connecting { link = .idle }
          return
        }
        if let updated { computers = updated }
        diagnosis = nil
        connection = wire
        wiredAt = .now
        onConnection?(computer, wire)
        watch(wire, of: computer)
      } catch {
        guard !Task.isCancelled else { return }
        let stopped = await service.diagnosis(of: computer)
        guard !Task.isCancelled, selected?.id == computer.id else { return }
        diagnosis = stopped
        ended(error as? ConnectionError ?? .other(error.localizedDescription), computer.id)
      }
    }
  }

  /// The wire's path as it changes; the stream ends with the connection. The first path publishes immediately;
  /// subsequent changes wait for `timing.pathDebounce` so transient Direct <-> Relay blips do not flicker the badge.
  private func watch(_ wire: any PairedConnection, of computer: PairedComputer) {
    pathPending?.cancel()
    pathPending = nil
    publishedPath = nil
    watching = Task {
      for await path in wire.paths() {
        guard !Task.isCancelled, selected?.id == computer.id,
              let current = connection, current as AnyObject === wire as AnyObject else { break }
        pathPending?.cancel()
        pathPending = nil
        if publishedPath == nil || timing.pathDebounce <= .zero {
          publishedPath = path
          link = .online(path)
          presence[computer.id] = .online(path)
        } else if path != publishedPath {
          let delay = timing.pathDebounce
          pathPending = Task {
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, selected?.id == computer.id,
                  let current = connection, current as AnyObject === wire as AnyObject else { return }
            publishedPath = path
            link = .online(path)
            presence[computer.id] = .online(path)
            pathPending = nil
          }
        }
      }
      // Only the current wire: an exiting watcher from a superseded wire must not cancel the new wire's path publish.
      guard !Task.isCancelled, selected?.id == computer.id, let connection, connection as AnyObject === wire as AnyObject else { return }
      pathPending?.cancel()
      pathPending = nil
      publishedPath = nil
      // The paths can end before the frames report why (a background close is not the computer going offline)
      ended(wire.endReason() ?? .offline, computer.id)
    }
  }

  /// Integration point: the app model reports how the followed computer's wire ended (its frames finishing or failing).
  /// Only the current wire counts: a wire closed by a switch or a new pairing ends after the next one is dialed
  func connectionEnded(_ error: ConnectionError, of wire: any PairedConnection) {
    guard let id = selected?.id, let connection, connection as AnyObject === wire as AnyObject else { return }
    watching?.cancel()
    watching = nil
    pathPending?.cancel()
    pathPending = nil
    publishedPath = nil
    // A wire that opened and then failed in words of its own (the computer's engine ended) left no failed dial to
    // tell: the computer answered, its Acpira did not carry on
    if case .other(let said) = error { diagnosis = ConnectionDiagnosis(stop: .notReady, detail: said) }
    ended(error, id)
  }

  private func ended(_ error: ConnectionError, _ id: String) {
    connection = nil
    if let up = wiredAt {
      // A wire that was up and is lost: the quick dials, counted afresh once it had settled
      reconnecting = true
      if ContinuousClock.now - up >= timing.settled { failures = 0 }
    }
    wiredAt = nil
    // The app's own background close: coming back dials again (RootView), so nothing failed and the screens wait as for
    // a dial rather than offer Retry on every return. `reconnecting` stays as set above, for that dial
    // (`connectSelected(resuming:)`): the first one on a fresh node often outlasts its deadline on a slow relay
    if error == .suspended {
      // While `resumeFromForeground()` is awaiting `service.enterForeground()`, the service's own long-background
      // rebuild ends the previous wire with `.suspended`. Never penalize it with backoff: `resumeFromForeground()`
      // dials immediately on the fresh node once `enterForeground()` returns.
      if resumingTask != nil {
        link = .idle
        return
      }
      // In front it was not the background's close: a dial that ran before the service heard of the return, or a wire
      // that return closed. Dialed again from here: a view watching the link misses one that went connecting and back
      // to idle between two renders, which left the screens syncing for good
      if front, failures < timing.quickRedials.count {
        failures += 1
        link = .connecting
        scheduleRedial(after: timing.quickRedials[failures - 1], quiet: false, id)
      } else {
        link = .idle
      }
      return
    }
    // A lost wire (the network moved, the relay went quiet, no network for a moment) is dialed again at once, then
    // with growing waits, and the screens keep what they showed. A computer that did not answer in the first place
    // shows as offline at once and is dialed quietly. A removal or another protocol version will not mend itself
    let transient = switch error {
    case .offline, .other: true
    case .revoked, .incompatible, .suspended: false
    }
    if transient {
      // A wire lost in the background (sleep, Wi-Fi drop, socket killed before grace) is not redialed there:
      // burning quick redials while away flipped the list to the offline page before the user returned.
      // Returning to the foreground dials again via `connectSelected(resuming: true)` with `reconnecting` intact.
      if !front {
        link = .idle
        return
      }
      failures += 1
      if reconnecting, failures <= timing.quickRedials.count {
        link = .connecting
        scheduleRedial(after: timing.quickRedials[failures - 1], quiet: false, id)
        return
      }
      reconnecting = false
      scheduleRedial(after: failures <= timing.firstQuietRedials ? timing.firstQuietRedial : timing.slowRedial, quiet: true, id)
    } else {
      reconnecting = false
    }
    link = .failed(error)
    switch error {
    case .offline: presence[id] = .offline
    case .revoked: presence[id] = .revoked
    case .incompatible, .suspended, .other: presence[id] = nil
    }
  }

  private func scheduleRedial(after wait: Duration, quiet: Bool, _ id: String) {
    redial?.cancel()
    let redialId = UUID()
    self.redialId = redialId
    redial = Task {
      defer {
        if self.redialId == redialId {
          self.redial = nil
          self.redialId = nil
        }
      }
      try? await Task.sleep(for: wait)
      // Another computer followed, a Retry tap or a new wire meanwhile
      guard !Task.isCancelled, selected?.id == id, connection == nil else { return }
      // Never dial from the background: clear `.connecting` so returning to the foreground redials immediately.
      if !front {
        if !quiet { link = .idle }
        return
      }
      dial(quiet: quiet)
    }
  }

  /// A pairing finished: the list follows the new computer at once, so its wire is up by the time the sheet goes
  func paired(_ computer: PairedComputer) async {
    if let updated = try? await service.computers() { computers = updated }
    if !computers.contains(where: { $0.id == computer.id }) { computers.insert(computer, at: 0) }
    selectedId = computer.id
    if remembers { UserDefaults.standard.set(computer.id, forKey: Self.selectedKey) }
    connectSelected()
  }

  /// Forgets a computer here; the list then follows the next one, or shows the empty state
  func remove(_ id: String) async {
    let wasSelected = selected?.id == id
    await service.remove(id)
    computers.removeAll { $0.id == id }
    presence[id] = nil
    if wasSelected {
      selectedId = computers.first?.id
      if remembers { UserDefaults.standard.set(selectedId, forKey: Self.selectedKey) }
      connectSelected()
    }
  }

  /// `acpira://pair/…` opened from outside (the camera app, AirDrop, a tapped link): the sheet asks before pairing.
  /// False for any other link
  @discardableResult
  func open(_ url: URL) -> Bool {
    if Self.isDemoLink(url.absoluteString) {
      onDemo?()
      return true
    }
    guard Self.isPairingLink(url.absoluteString) else { return false }
    pendingLink = url.absoluteString
    addOpen = true
    return true
  }

  static func isDemoLink(_ text: String) -> Bool {
    text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased().hasPrefix("acpira://pair/demo")
  }

  static func isPairingLink(_ text: String) -> Bool {
    text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased().hasPrefix("acpira://pair")
  }

  /// A computer's state in one or two words (the menu's subtitle, the settings' value): the path, offline or removed;
  /// nil while nothing is known
  func status(_ computer: PairedComputer) -> String? {
    if computer.id == selected?.id {
      switch link {
      case .online(let path): return pathLabel(path)
      case .failed(.offline): return t("mobile.pair.state.offline")
      case .failed(.revoked): return t("mobile.pair.state.revoked")
      default: break
      }
    }
    return switch presence[computer.id] {
    case .online(let path): pathLabel(path)
    case .offline: t("mobile.pair.state.offline")
    case .revoked: t("mobile.pair.state.revoked")
    case nil: nil
    }
  }

  /// Whether the computer answers (nil: not known), for the settings' dot
  func online(_ computer: PairedComputer) -> Bool? {
    if computer.id == selected?.id, case .online = link { return true }
    return switch presence[computer.id] {
    case .online: true
    case .offline, .revoked: false
    case nil: nil
    }
  }
}

/// The path's plain name: 局域网 / Tailscale / 直连 / 中继
func pathLabel(_ path: PathKind) -> String { t("mobile.pair.path.\(path.rawValue)") }

/// A computer's SF Symbol from its `hw.model`. Newer Macs report `MacNN,N`, which says nothing of the shape; most of them
/// are laptops. A computer without a Mac model (Windows, Linux) gets a display
func computerSymbol(_ model: String?) -> String {
  guard let model else { return "display" }
  if model.hasPrefix("MacBook") { return "laptopcomputer" }
  if model.hasPrefix("Macmini") { return "macmini" }
  if model.hasPrefix("iMac") { return "desktopcomputer" }
  if model.hasPrefix("MacPro") { return "macpro.gen3" }
  if model.hasPrefix("Mac") { return "laptopcomputer" }
  return "display"
}

extension EnvironmentValues {
  /// The pairing model; nil while the app has no pairing service (the demo without `-pairing preview`)
  @Entry var pairing: PairingModel? = nil
}

extension PairingModel {
  /// `-pairing preview[.paired|.offline|.removed]` selects the preview service and its starting point,
  /// `-pairing.pace N` stretches its delays, `-pairing.camera unavailable|denied` pins the camera card.
  /// Nil without `-pairing`: this build has no real service yet
  static func launch(_ arguments: [String] = ProcessInfo.processInfo.arguments) -> PairingModel? {
    func value(_ flag: String) -> String? {
      guard let at = arguments.firstIndex(of: flag), at + 1 < arguments.count else { return nil }
      return arguments[at + 1]
    }
    guard let mode = value("-pairing"), mode == "preview" || mode.hasPrefix("preview.") else { return nil }
    let scenario = PreviewPairingService.Scenario(rawValue: String(mode.dropFirst("preview".count).drop { $0 == "." }))
    let pace = value("-pairing.pace").flatMap(Double.init) ?? 1
    let service = PreviewPairingService(scenario: scenario ?? .fresh, pace: pace)
    return PairingModel(service: service, camera: value("-pairing.camera").flatMap(PairCamera.init) ?? .auto, remembers: false)
  }
}
