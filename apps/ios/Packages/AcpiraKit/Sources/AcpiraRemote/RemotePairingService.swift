import AcpiraModels
import AcpiraNet
import AcpiraSync
import Foundation
import Synchronization

#if canImport(UIKit)
  import UIKit
#endif

/// `PairingService` over acpira-mobile (rust/crates/acpira-mobile): the identity key in the Keychain, the paired
/// computers in Application Support, Bonjour for the computers nearby, and one iroh node shared by every connection.
///
/// Lifecycle (the paired-remote plan): going to the background keeps every connection for `backgroundGrace` under a
/// background task, so a glance at another app or the lock screen comes back to the same wire; past it the connections
/// end and the node closes, since iOS suspends its sockets anyway and an endpoint can come back silently dead. Coming
/// back after that rebuilds the node from the same key. Connections are not resumed: their `frames()` end with
/// `ConnectionError.suspended`, and whoever owns the reconnect connects again, which probes first (`probeMs`). A network
/// change (NWPathMonitor) tells iroh at once and probes every live connection, ending the ones that neither answer nor
/// bring anything in as `.offline`; a network that drops away entirely ends them only once it stayed away
public actor RemotePairingService: PairingService {
  /// What a connection reports while the device has no network at all
  public static let noNetwork = "no network"
  /// How long connections outlive the app going to the background. iOS grants a background task about 30 s, and the
  /// close has to run before that ends
  public static let backgroundGrace: Duration = .seconds(20)
  /// Probe deadline for live wires on return within `backgroundGrace`
  public static let foregroundProbeMs: UInt64 = 1_500
  /// Probe deadline for live wires after an interface or gateway change
  public static let networkProbeMs: UInt64 = 4_000
  /// How long a network that dropped away entirely may stay away before the connections end: walking out of Wi-Fi
  /// before cellular takes over, or a lift, comes back within seconds, and QUIC outlives the gap
  static let offlineGrace: Duration = .seconds(10)
  /// The dial deadline when reaching a computer over a relay or punching a hole
  static let relayProbeMs: UInt64 = 15_000

  /// How this device introduces itself to a computer; nil fields are read from the system when pairing
  public struct Device: Sendable {
    public var name: String?
    public var version: String?

    public init(name: String? = nil, version: String? = nil) {
      self.name = name
      self.version = version
    }
  }

  typealias NodeFactory = @Sendable (Data, RelayChoice) async throws -> Node

  private let keys: any IdentityStore
  private let store: ComputerStore
  private let relays: RelayChoice
  private let device: Device
  private let makeNode: NodeFactory
  private let foregroundProbeMs: UInt64
  private let networkProbeMs: UInt64
  private let now: @Sendable () -> ContinuousClock.Instant
  private let watchesNetwork: Bool
  private var list: [PairedComputer] = []
  private var listLoaded = false
  private var node: Node?
  private var starting: Task<Node, any Error>?
  /// Rebuild the node on the way back from the background (it was in use before)
  private var rebuild = false
  private var background = false
  /// When the app last went to the background; the close at the end of the grace belongs to that trip only
  private var backgroundSince: ContinuousClock.Instant?
  /// Network snapshot taken when entering the background, so returning on the same Wi-Fi preserves LAN hints
  private var backgroundNetwork: NetworkState?
  /// In-flight foreground recovery task, coalescing `willEnterForeground` and `scenePhase == .active`
  private var foregroundTask: (id: UUID, task: Task<Void, Never>)?
  /// When the network last dropped away entirely, while it stays away
  private var offlineSince: ContinuousClock.Instant?
  private var live: [UUID: RemoteConnection] = [:]
  /// Where the last failed `connect` to each computer stopped, dropped by the next one that opens a wire
  private var diagnoses: [String: ConnectionDiagnosis] = [:]
  /// Computers being dialed now. The gateway keeps one connection per device and a new one replaces the old, so a
  /// presence probe must never dial a computer this app is connecting to or connected to
  private var dialing: [String: Int] = [:]
  /// Active presence probe tasks per computer id, cancelled immediately when `connect(_:)` begins dialing that computer
  private var presenceTasks: [String: [UUID: Task<Presence?, Never>]] = [:]
  /// Listeners notified when network reachability returns (`!before.satisfied -> state.satisfied`)
  private let networkRestoredListeners = Mutex<[UUID: AsyncStream<Void>.Continuation]>([:])
  /// The path each computer was last reached on, for the probe deadline
  private var lastPath: [String: PathKind] = [:]
  private var network: NetworkState?
  private var watchers: [AnyObject] = []
  private let observesLifecycle: Bool

  /// directory: where the paired computers are kept (default `<Application Support>/Acpira/Remote`).
  /// observesLifecycle: follow UIApplication's background and foreground notifications; without it the app calls
  /// `enterBackground()` / `enterForeground()` itself
  public init(directory: URL? = nil, keys: any IdentityStore = KeychainIdentityStore(), relays: RelayChoice = .n0,
              device: Device = Device(), observesLifecycle: Bool = true) {
    self.init(directory: directory, keys: keys, relays: relays, device: device, observesLifecycle: observesLifecycle,
              watchesNetwork: true, foregroundProbeMs: Self.foregroundProbeMs, networkProbeMs: Self.networkProbeMs,
              now: { .now }, makeNode: { try await startNode(secret: $0, relays: $1) })
  }

  /// Internal initializer allowing tests to inject mock nodes, timing thresholds, and deterministic clocks.
  init(directory: URL? = nil, keys: any IdentityStore = KeychainIdentityStore(), relays: RelayChoice = .n0,
       device: Device = Device(), observesLifecycle: Bool = false, watchesNetwork: Bool = false,
       foregroundProbeMs: UInt64 = RemotePairingService.foregroundProbeMs,
       networkProbeMs: UInt64 = RemotePairingService.networkProbeMs,
       now: @escaping @Sendable () -> ContinuousClock.Instant = { .now },
       makeNode: @escaping NodeFactory = { try await startNode(secret: $0, relays: $1) }) {
    store = ComputerStore(directory: directory ?? ComputerStore.defaultDirectory())
    self.keys = keys
    self.relays = relays
    self.device = device
    self.observesLifecycle = observesLifecycle
    self.watchesNetwork = watchesNetwork
    self.foregroundProbeMs = foregroundProbeMs
    self.networkProbeMs = networkProbeMs
    self.now = now
    self.makeNode = makeNode
  }

  deinit {
    let listeners = networkRestoredListeners.withLock { map -> [AsyncStream<Void>.Continuation] in
      let values = Array(map.values)
      map.removeAll()
      return values
    }
    for continuation in listeners { continuation.finish() }
  }

  // MARK: PairingService

  /// The process may start before the first unlock. Cache only a successful read, also before any pairing can write.
  private func loadList() throws {
    guard !listLoaded else { return }
    list = try store.load()
    listLoaded = true
  }

  public func computers() throws -> [PairedComputer] {
    try loadList()
    return list.sorted { $0.pairedAt > $1.pairedAt }
  }

  public nonisolated func computerName(link: String) throws -> String {
    do {
      return try decodeLink(link: link).name
    } catch {
      throw PairingError.invalidLink
    }
  }

  public func pair(link: String) async throws -> PairedComputer {
    let node = try await pairingNode()
    let me = await introduction()
    do {
      let p = try await node.pairLink(link: link, name: me.name, kind: me.kind, version: me.version, withinMs: 20_000)
      return try keep(PairedComputer(id: p.id, name: p.name, relay: p.relay, relayTokens: Self.kept(p.relayTokens), addrs: p.addrs))
    } catch {
      let e = PairingError(error)
      guard e == .unreachable, relays != .off else { throw e }
      // No answer and no relay to carry it: the link names none (the computer's relay was down when it drew the
      // code), or this device never reached its own (blocked, or no route abroad). Only a LAN path was left
      if (try? decodeLink(link: link))?.relay == nil || !node.relayConnected() { throw PairingError.noRelay }
      throw e
    }
  }

  public func pair(nearby: NearbyComputer, code: String) async throws -> PairedComputer {
    let node = try await pairingNode()
    let me = await introduction()
    do {
      let at = ComputerAddr(id: nearby.id, relay: nil, addrs: nearby.addrs)
      let p = try await node.pairCode(computer: at, code: code, name: me.name, kind: me.kind, version: me.version, withinMs: 20_000)
      return try keep(PairedComputer(id: p.id, name: p.name, model: nearby.model, relay: p.relay, relayTokens: Self.kept(p.relayTokens), addrs: p.addrs))
    } catch {
      throw PairingError(error)
    }
  }

  public nonisolated func nearby() -> AsyncStream<[NearbyComputer]> {
    NearbyBrowser.stream()
  }

  public func remove(_ id: String) {
    guard (try? loadList()) != nil else { return }
    cancelPresence(for: id)
    list.removeAll { $0.id == id }
    try? store.save(list)
    for c in live.values where c.computerId == id { c.close() }
  }

  public func connect(_ computer: PairedComputer) async throws -> any PairedConnection {
    if background { throw ConnectionError.suspended }
    if network?.satisfied == false {
      diagnoses[computer.id] = ConnectionDiagnosis(stop: .network, detail: Self.noNetwork)
      throw ConnectionError.other(Self.noNetwork)
    }
    // Cancel in-flight presence probes for this computer before dialing: the gateway keeps one connection per device,
    // so a probe landing alongside or after our dial would replace this wire.
    cancelPresence(for: computer.id)
    dialing[computer.id, default: 0] += 1
    defer {
      let left = dialing[computer.id, default: 1] - 1
      dialing[computer.id] = left > 0 ? left : nil
    }
    let node: Node
    do {
      node = try await liveNode()
    } catch {
      diagnoses[computer.id] = ConnectionDiagnosis(stop: .unanswered, detail: "this device's node did not start")
      throw ConnectionError(error)
    }
    // The stored entry carries the addresses later links reported; the caller's copy may be older
    let known = list.first { $0.id == computer.id } ?? computer
    let at = ComputerAddr(id: known.id, relay: known.relay, addrs: known.addrs, relayTokens: Self.given(known.relayTokens))
    let link: Link
    let within = probeMs(computer.id)
    do {
      link = try await node.connect(computer: at, protocolVersion: Int64(SidecarProtocol.version), withinMs: within)
    } catch {
      // The short LAN deadline was a guess: this Wi-Fi may not be the computer's, so the next dial waits for the relay
      if within < Self.relayProbeMs { lastPath[computer.id] = nil }
      let failed = ConnectionError(error)
      diagnoses[computer.id] = Self.diagnose(failed, node.dialReport(computerId: at.id), viaRelay: within >= Self.relayProbeMs)
      throw failed
    }
    diagnoses[computer.id] = nil
    let id = computer.id
    let key = UUID()
    let hooks = RemoteConnection.Hooks(
      path: { [weak self] kind in Task { await self?.reached(id, on: kind) } },
      addresses: { [weak self] relay, tokens, addrs in Task { await self?.moved(id, relay: relay, relayTokens: tokens, addrs: addrs) } },
      ended: { [weak self] in Task { await self?.ended(key) } }
    )
    let connection = RemoteConnection(link: link, computerId: id, hooks: hooks)
    live[key] = connection
    greeted(id, link.welcome())
    return connection
  }

  public func diagnosis(of computer: PairedComputer) -> ConnectionDiagnosis? { diagnoses[computer.id] }

  /// A failed dial as the failure page tells it: the report says how far it got. A relay that is down only explains
  /// an unanswered dial that waited for it (`viaRelay`): a node's relay comes up a moment after the node, and the short
  /// LAN probe ends before it
  static func diagnose(_ error: ConnectionError, _ report: DialReport?, viaRelay: Bool) -> ConnectionDiagnosis? {
    if error == .revoked || error == .suspended { return nil }
    guard let report else { return ConnectionDiagnosis(stop: .unanswered, detail: String(describing: error)) }
    let stop: ConnectionDiagnosis.Stop
    if case .incompatible = error {
      stop = switch report.protocol {
      case let theirs? where theirs > Int64(SidecarProtocol.version): .appOlder
      case .some: .computerOlder
      case nil: .incompatible
      }
    } else {
      switch report.step {
      case .dial: stop = viaRelay && report.relayConnected == false ? .relay : .unanswered
      case .greeting: stop = .notReady
      }
    }
    return ConnectionDiagnosis(stop: stop, detail: report.detail, relayConnected: report.relayConnected, tookMs: Int(report.tookMs),
                               computerVersion: report.version.flatMap { $0.isEmpty ? nil : $0 }, computerProtocol: report.protocol.map(Int.init))
  }

  /// A live connection answers for its computer; otherwise a link is dialed and greeted within the probe deadline and
  /// closed again. The gateway starts no engine for it: that waits for a hello, which a probe never sends
  public func presence(of computer: PairedComputer) async -> Presence? {
    if let wire = live.values.first(where: { $0.computerId == computer.id }) { return wire.path.map(Presence.online) }
    // Its own dial will tell; a probe now would replace that connection on the gateway
    if dialing[computer.id, default: 0] > 0 || Task.isCancelled { return nil }
    if network?.satisfied == false { return .offline }

    let token = UUID()
    let task = Task<Presence?, Never> { [weak self] in
      guard let self else { return nil }
      return await self.runPresence(of: computer)
    }
    presenceTasks[computer.id, default: [:]][token] = task
    defer {
      presenceTasks[computer.id]?[token] = nil
      if presenceTasks[computer.id]?.isEmpty == true { presenceTasks[computer.id] = nil }
    }
    return await withTaskCancellationHandler {
      await task.value
    } onCancel: {
      task.cancel()
    }
  }

  private func runPresence(of computer: PairedComputer) async -> Presence? {
    if Task.isCancelled || dialing[computer.id, default: 0] > 0 { return nil }
    if let wire = live.values.first(where: { $0.computerId == computer.id }) { return wire.path.map(Presence.online) }
    if network?.satisfied == false { return .offline }
    guard let node = try? await liveNode() else { return nil }
    // Re-check after `liveNode()` suspension: a real `connect()`, live wire, offline transition, or cancellation may
    // have arrived while the node was starting.
    if Task.isCancelled || dialing[computer.id, default: 0] > 0 { return nil }
    if let wire = live.values.first(where: { $0.computerId == computer.id }) { return wire.path.map(Presence.online) }
    if network?.satisfied == false { return .offline }
    let known = list.first { $0.id == computer.id } ?? computer
    let at = ComputerAddr(id: known.id, relay: known.relay, addrs: known.addrs, relayTokens: Self.given(known.relayTokens))
    do {
      let link = try await node.connect(computer: at, protocolVersion: Int64(SidecarProtocol.version), withinMs: probeMs(computer.id))
      defer { link.close() }
      // Close the probe immediately if a real dial started, a live wire already exists, or the probe was cancelled.
      if Task.isCancelled || dialing[computer.id, default: 0] > 0 { return nil }
      if let wire = live.values.first(where: { $0.computerId == computer.id }) { return wire.path.map(Presence.online) }
      greeted(computer.id, link.welcome())
      var path = link.path()
      if path == nil {
        // iroh names the selected path right after the handshake
        path = await withTaskGroup(of: LinkPath?.self) { group in
          group.addTask { await link.nextPath() }
          group.addTask {
            try? await Task.sleep(for: .seconds(1))
            // Ends the other child too: the group waits for both
            link.close()
            return nil
          }
          let first = await group.next() ?? nil
          group.cancelAll()
          return first
        }
      }
      if let wire = live.values.first(where: { $0.computerId == computer.id }) { return wire.path.map(Presence.online) }
      if dialing[computer.id, default: 0] > 0 || Task.isCancelled { return nil }
      let kind = path.map(PathKind.init) ?? lastPath[computer.id] ?? .relay
      lastPath[computer.id] = kind
      return .online(kind)
    } catch {
      if Task.isCancelled || dialing[computer.id, default: 0] > 0 { return nil }
      switch ConnectionError(error) {
      case .offline: return .offline
      case .revoked: return .revoked
      default: return nil
      }
    }
  }

  private func cancelPresence(for computerId: String) {
    guard let probes = presenceTasks.removeValue(forKey: computerId) else { return }
    for task in probes.values { task.cancel() }
  }

  public nonisolated func networkRestored() -> AsyncStream<Void> {
    let id = UUID()
    let (stream, continuation) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
    networkRestoredListeners.withLock { $0[id] = continuation }
    continuation.onTermination = { [weak self] _ in
      self?.networkRestoredListeners.withLock { $0[id] = nil }
    }
    return stream
  }

  private func notifyNetworkRestored() {
    let listeners = networkRestoredListeners.withLock { Array($0.values) }
    for continuation in listeners { continuation.yield(()) }
  }

  // MARK: Lifecycle

  /// The app went to the background: after `grace` (shorter when iOS grants less time), unless it came back meanwhile,
  /// end every connection and close the node. No new dial starts in between
  public func enterBackground(grace: Duration = backgroundGrace) async {
    foregroundTask?.task.cancel()
    foregroundTask = nil
    background = true
    let since = now()
    backgroundSince = since
    backgroundNetwork = network
    try? await Task.sleep(for: grace)
    // Back meanwhile, or this trip's close was overtaken by a later one
    guard background, backgroundSince == since else { return }
    dropNode(rebuildLater: true)
  }

  /// The app is back. Within `backgroundGrace` (`away < backgroundGrace + 2 s`) while the node is still alive, notify
  /// iroh and fast-probe every live wire (`foregroundProbeMs = 1_500 ms`): healthy wires keep going with zero
  /// reconnect, while silently dead wires immediately recycle the stale node and fail as `.offline`. Past the grace
  /// (or once the node dropped), immediately detach and rebuild a fresh node without awaiting the old node's close.
  /// Idempotent when invoked by both `willEnterForeground` and SwiftUI `scenePhase == .active`.
  public func enterForeground() async {
    if let inFlight = foregroundTask {
      await inFlight.task.value
      return
    }
    guard background || backgroundSince != nil else { return }
    let away = backgroundSince.map { now() - $0 }
    let previousNetwork = backgroundNetwork
    background = false
    backgroundSince = nil
    backgroundNetwork = nil

    // Preserve LAN hints when Wi-Fi/Ethernet stayed on the same router across the background trip.
    if network?.local == false || network?.gateways != previousNetwork?.gateways {
      lastPath = lastPath.filter { $0.value != .lan }
    }

    if let node, let away, away < Self.backgroundGrace + .seconds(2) {
      node.networkChanged()
      let probeMs = foregroundProbeMs
      let id = UUID()
      let task = Task<Void, Never> { [weak self] in
        await self?.probeLive(withinMs: probeMs)
      }
      foregroundTask = (id: id, task: task)
      await task.value
      if foregroundTask?.id == id { foregroundTask = nil }
      return
    }

    // Past backgroundGrace or already dropped: detach old endpoint (fire-and-forget close) and rebuild afresh immediately.
    let wanted = rebuild || node != nil
    dropNode(rebuildLater: false)
    if wanted {
      let id = UUID()
      let task = Task<Void, Never> { [weak self] in
        _ = try? await self?.liveNode()
      }
      foregroundTask = (id: id, task: task)
      await task.value
      if foregroundTask?.id == id { foregroundTask = nil }
    }
  }

  /// Detaches the current endpoint (closing it in the background) so the next dial starts on a fresh healthy node.
  public func resetNode() async {
    foregroundTask?.task.cancel()
    foregroundTask = nil
    dropNode(rebuildLater: false, reason: .offline)
  }

  /// The deadline a connect or a probe gets: an answer on the LAN comes within milliseconds, so 3 s without one means
  /// gone; anything else may be a relay or a punched hole still settling
  public func probeMs(_ computerId: String) -> UInt64 {
    lastPath[computerId] == .lan && network?.local != false ? 3_000 : Self.relayProbeMs
  }

  // MARK: Internals

  /// Detaches the current node and fails live wires synchronously; closes the old node off the critical path.
  private func dropNode(rebuildLater: Bool, reason: ConnectionError = .suspended) {
    let wires = Array(live.values)
    live = [:]
    starting?.cancel()
    starting = nil
    let stale = node
    node = nil
    if stale != nil {
      rebuild = rebuildLater
    } else if !rebuildLater {
      rebuild = false
    }
    for c in wires { c.fail(reason) }
    if let stale {
      Task.detached { await stale.close() }
    }
  }

  private func pairingNode() async throws -> Node {
    do {
      return try await liveNode()
    } catch {
      throw PairingError(error)
    }
  }

  private func liveNode() async throws -> Node {
    if background { throw ConnectionError.suspended }
    try loadList()
    watchSystem()
    if let node { return node }
    if let starting { return try await starting.value }
    let key = try identityKey()
    let relays = relays
    let factory = makeNode
    let task = Task { try await factory(key, relays) }
    starting = task
    let n: Node
    do {
      n = try await task.value
    } catch {
      if starting == task { starting = nil }
      throw error
    }
    if starting == task { starting = nil }
    // Sent to the background while it started
    if background {
      Task.detached { await n.close() }
      throw ConnectionError.suspended
    }
    if task.isCancelled {
      Task.detached { await n.close() }
      throw CancellationError()
    }
    if let node {
      Task.detached { await n.close() }
      return node
    }
    node = n
    return n
  }

  private func identityKey() throws -> Data {
    if let key = try keys.load(), key.count == 32 { return key }
    let key = generateKey()
    try keys.save(key)
    return key
  }

  private func keep(_ computer: PairedComputer) throws -> PairedComputer {
    list.removeAll { $0.id == computer.id }
    list.append(computer)
    try store.save(list)
    return computer
  }

  private func greeted(_ id: String, _ welcome: Welcome) {
    guard let i = list.firstIndex(where: { $0.id == id }) else { return }
    let version = welcome.version.isEmpty ? nil : welcome.version
    guard list[i].name != welcome.name || list[i].version != version else { return }
    list[i].name = welcome.name
    list[i].version = version
    try? store.save(list)
  }

  /// The computer's own relays as the store keeps them, and as a dial hands them back
  private static func kept(_ tokens: [RelayToken]) -> [PairedRelay]? {
    tokens.isEmpty ? nil : tokens.map { PairedRelay(url: $0.url, token: $0.token) }
  }

  private static func given(_ relays: [PairedRelay]?) -> [RelayToken] {
    (relays ?? []).map { RelayToken(url: $0.url, token: $0.token) }
  }

  private func moved(_ id: String, relay: String?, relayTokens: [RelayToken], addrs: [String]) {
    guard let i = list.firstIndex(where: { $0.id == id }) else { return }
    let nextRelay = relay ?? list[i].relay
    // The whole set each time: a relay the computer dropped leaves with it
    let nextTokens = Self.kept(relayTokens)
    let nextAddrs = addrs.isEmpty ? list[i].addrs : addrs
    guard list[i].relay != nextRelay || list[i].relayTokens != nextTokens || list[i].addrs != nextAddrs else { return }
    list[i].relay = nextRelay
    list[i].relayTokens = nextTokens
    list[i].addrs = nextAddrs
    try? store.save(list)
  }

  private func reached(_ id: String, on kind: PathKind) {
    lastPath[id] = kind
  }

  private func ended(_ key: UUID) {
    live[key] = nil
  }

  private func introduction() async -> (name: String, kind: DeviceType, version: String) {
    let version = device.version ?? Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
    #if canImport(UIKit)
      let (name, pad) = await MainActor.run { (UIDevice.current.name, UIDevice.current.userInterfaceIdiom == .pad) }
      return (device.name ?? name, pad ? .tablet : .phone, version)
    #else
      return (device.name ?? ProcessInfo.processInfo.hostName, .computer, version)
    #endif
  }

  /// NWPathMonitor and, on iOS, the app's lifecycle; started with the first node
  private func watchSystem() {
    guard watchers.isEmpty else { return }
    if watchesNetwork {
      watchers.append(NetworkWatch { [weak self] state in Task { await self?.networkChanged(state) } })
    }
    #if canImport(UIKit)
      if observesLifecycle {
        Task { @MainActor [weak self] in
          let observer = LifecycleObserver(
            background: { [weak self] grace in await self?.enterBackground(grace: grace) },
            foreground: { [weak self] in await self?.enterForeground() })
          await self?.retain(observer)
        }
      }
    #endif
  }

  private func retain(_ watcher: AnyObject & Sendable) {
    watchers.append(watcher)
  }

  func networkChanged(_ state: NetworkState) async {
    let before = network
    network = state
    // The monitor's first report is the network as it is, not a change
    guard let before, before != state else { return }
    node?.networkChanged()
    guard state.satisfied else {
      let since = now()
      if offlineSince == nil { offlineSince = since }
      Task { [weak self] in
        try? await Task.sleep(for: Self.offlineGrace)
        await self?.stayedOffline(since)
      }
      return
    }
    offlineSince = nil
    // Only clear LAN hints when leaving local Wi-Fi/Ethernet or moving to a different router
    if !state.local || state.gateways != before.gateways {
      lastPath = lastPath.filter { $0.value != .lan }
    }
    await probeLive(withinMs: networkProbeMs)
    if !before.satisfied {
      notifyNetworkRestored()
    }
  }

  /// The network dropped away at `since` and has not come back: the connections end, and the screens say so
  private func stayedOffline(_ since: ContinuousClock.Instant) {
    guard let offlineSince, offlineSince <= since, network?.satisfied == false else { return }
    for c in live.values { c.fail(.other(Self.noNetwork)) }
  }

  /// Probes every live wire within `withinMs`. Any still-live silent wire ends as `.offline`, and the probed node is
  /// recycled (detached with a fire-and-forget close) only if it is still current and no healthy live wire remains on it.
  private func probeLive(withinMs: UInt64) async {
    let probedNode = node
    let entries = Array(live)
    guard !entries.isEmpty else { return }
    let dead = await withTaskGroup(of: (UUID, RemoteConnection)?.self) { group in
      for (key, conn) in entries {
        group.addTask {
          let ok = await conn.alive(withinMs: withinMs)
          return ok ? nil : (key, conn)
        }
      }
      var failed: [(UUID, RemoteConnection)] = []
      for await result in group {
        if let result { failed.append(result) }
      }
      return failed
    }
    guard !Task.isCancelled, !dead.isEmpty else { return }

    var toFail: [RemoteConnection] = []
    for (key, conn) in dead {
      if live.removeValue(forKey: key) != nil {
        toFail.append(conn)
      }
    }
    // Stale probe results for wires already closed or superseded must not tear down the current node or wires.
    guard !toFail.isEmpty else { return }

    if let probedNode, node === probedNode, live.isEmpty {
      node = nil
      starting?.cancel()
      starting = nil
      Task.detached { await probedNode.close() }
    }
    for conn in toFail { conn.fail(.offline) }
  }
}

#if canImport(UIKit)
  /// UIApplication's background and foreground notifications. Going to the background holds a background task: the
  /// links stay up through the service's grace, then close properly, so the computer sees the phone leave instead of
  /// waiting out a timeout
  @MainActor final class LifecycleObserver {
    private var tokens: [any NSObjectProtocol] = []

    init(background: @escaping @Sendable (Duration) async -> Void, foreground: @escaping @Sendable () async -> Void) {
      let center = NotificationCenter.default
      tokens.append(center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) { _ in
        MainActor.assumeIsolated {
          let grace = BackgroundGrace()
          // The close needs a few seconds of the time iOS grants (less in Low Power Mode or under pressure)
          // (clamped as a Double first: in the foreground it reads as a huge number)
          let cap = Double(RemotePairingService.backgroundGrace.components.seconds)
          let left = UIApplication.shared.backgroundTimeRemaining - 5
          let wait = Duration.seconds(left.isFinite ? min(cap, max(0, left)) : cap)
          Task { @MainActor in
            await background(wait)
            grace.end()
          }
        }
      })
      tokens.append(center.addObserver(forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main) { _ in
        Task { await foreground() }
      })
    }

    isolated deinit {
      for t in tokens { NotificationCenter.default.removeObserver(t) }
    }
  }

  @MainActor final class BackgroundGrace {
    private var id = UIBackgroundTaskIdentifier.invalid

    init() {
      id = UIApplication.shared.beginBackgroundTask(withName: "acpira.remote.close") { [weak self] in
        MainActor.assumeIsolated { self?.end() }
      }
    }

    func end() {
      guard id != .invalid else { return }
      UIApplication.shared.endBackgroundTask(id)
      id = .invalid
    }
  }
#endif
