import AcpiraModels
import AcpiraNet
@testable import AcpiraRemote
import AcpiraSync
import Foundation
import Synchronization
import Testing

/// The library and the Swift mirror speak the same sidecar protocol, or every link would end as incompatible
@Test func theLibrarySpeaksTheMirrorsProtocol() {
  #expect(protocolVersion() == Int64(SidecarProtocol.version))
}

@Test func aBonjourRecordNamesAComputer() throws {
  let id = String(repeating: "ab", count: 32)
  let c = try #require(NearbyBrowser.computer(name: "Studio", txt: ["v": "1", "id": id, "a": "192.168.50.85:64522, 192.168.50.147:64522", "m": "Mac14,13"]))
  #expect(c == NearbyComputer(id: id, name: "Studio", model: "Mac14,13", addrs: ["192.168.50.85:64522", "192.168.50.147:64522"]))
  #expect(NearbyBrowser.computer(name: "Old", txt: ["v": "2", "id": id]) == nil, "another version's record")
  #expect(NearbyBrowser.computer(name: "Bare", txt: ["v": "1"]) == nil)
  // Seen on Wi-Fi and Ethernet: one computer with both sets of addresses
  let merged = NearbyBrowser.merged([
    NearbyComputer(id: id, name: "Studio", addrs: ["192.168.1.2:5"]),
    NearbyComputer(id: id, name: "Studio", model: "Mac14,13", addrs: ["10.0.0.2:5", "192.168.1.2:5"]),
    NearbyComputer(id: "other", name: "Air"),
  ])
  #expect(merged.map(\.name) == ["Air", "Studio"])
  #expect(merged.last?.addrs == ["192.168.1.2:5", "10.0.0.2:5"])
  #expect(merged.last?.model == "Mac14,13")
}

@Test func failuresReadAsTheContractsErrors() {
  #expect(ConnectionError(LinkFailure.Offline) == .offline)
  #expect(ConnectionError(LinkFailure.Revoked) == .revoked)
  #expect(ConnectionError(LinkFailure.Incompatible(message: "update this app")) == .incompatible("update this app"))
  #expect(PairingError(PairFailure.Impostor) == .impostor)
  #expect(PairingError(PairFailure.Wrong) == .wrong)
  #expect(PairingError(PairFailure.InvalidLink) == .invalidLink)
}

@Test func pairedComputersOutliveTheService() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let store = ComputerStore(directory: dir)
  let a = PairedComputer(id: "a", name: "Studio", relay: "https://relay.example./", addrs: ["192.168.1.2:5"], pairedAt: Date(timeIntervalSince1970: 1_000))
  let b = PairedComputer(id: "b", name: "Air", pairedAt: Date(timeIntervalSince1970: 2_000), version: "2.0.11")
  try store.save([a, b])
  let service = RemotePairingService(directory: dir, keys: MemoryIdentityStore(), relays: .off, observesLifecycle: false)
  #expect(try await service.computers() == [b, a], "versions survive a relaunch; older entries need none")
  #expect(throws: PairingError.invalidLink) { try service.computerName(link: "acpira://pair/nope") }
  await service.remove("b")
  #expect(try store.load() == [a])
}

@Test func anUnreadableComputerListIsRetriedInTheSameProcess() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let store = ComputerStore(directory: dir)
  #expect(try store.load().isEmpty, "a missing file is a new install")
  let mac = PairedComputer(id: "mac", name: "Studio", pairedAt: Date(timeIntervalSince1970: 1_000))
  try store.save([mac])
  // Deny this process the first read, as file protection does until the first unlock after a reboot.
  try FileManager.default.setAttributes([.posixPermissions: 0], ofItemAtPath: store.file.path)
  let service = RemotePairingService(directory: dir, keys: MemoryIdentityStore(), relays: .off, observesLifecycle: false)
  await #expect(throws: CocoaError.self) { _ = try await service.computers() }
  await service.remove("unknown") // Must not overwrite pairings we have not been able to read.
  try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: store.file.path)
  #expect(try await service.computers() == [mac])
}

@Test func aComputerNobodyAnswersForIsOffline() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let keys = MemoryIdentityStore()
  let service = RemotePairingService(directory: dir, keys: keys, relays: .off, observesLifecycle: false)
  let stranger = try await startNode(secret: generateKey(), relays: .off)
  // No address and no relay: refused at once, where a silent address would take the whole probe deadline
  let nobody = PairedComputer(id: stranger.id(), name: "Gone")
  await stranger.close()
  await #expect(throws: ConnectionError.offline) { _ = try await service.connect(nobody) }
  #expect(await service.presence(of: nobody) == .offline)
  // The node it started made a key and kept it
  #expect(try keys.load()?.count == 32)
}

/// Against a running gateway: `apps/ios/scripts/gateway.sh` starts one on a temporary home (relays off, the fake agent
/// as the only agent) and keeps a fresh pairing link in the file it prints; `ACPIRA_TEST_GATEWAY=<that file> swift test`
@Test(.enabled(if: ProcessInfo.processInfo.environment["ACPIRA_TEST_GATEWAY"] != nil))
func pairsWithALocalGatewayAndReachesItsEngine() async throws {
  let file = try #require(ProcessInfo.processInfo.environment["ACPIRA_TEST_GATEWAY"])
  let link = try String(contentsOfFile: file, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let service = RemotePairingService(directory: dir, keys: MemoryIdentityStore(), relays: .off,
                                     device: .init(name: "swift test", version: "0"), observesLifecycle: false)

  let named = try service.computerName(link: link)
  let computer = try await service.pair(link: link)
  #expect(computer.name == named)
  #expect(try await service.computers() == [computer])
  #expect(!computer.addrs.isEmpty)
  await #expect(throws: PairingError.closed) { _ = try await service.pair(link: link) }
  let presence = await service.presence(of: computer)
  guard case .online = presence else {
    Issue.record("the gateway did not answer the presence probe: \(String(describing: presence))")
    return
  }
  let probedVersion = try #require(await service.computers().first?.version)
  #expect(!probedVersion.isEmpty)
  #expect(try ComputerStore(directory: dir).load().first?.version == probedVersion)

  let connection = try await service.connect(computer)
  let hello = Hello(requestId: "swift-test", client: ClientInfo(name: "acpira-ios", version: "0", capabilities: EngineClient.capabilities),
                    env: ShellEnv(hostLanguage: "en", projects: true))
  let client = EngineClient(transport: connection, hello: hello)
  await client.start()
  // The page's first message: the engine answers it with the view's init
  client.post(.ready(patches: true))
  // Ends the wait below if the engine never answers
  let watchdog = Task {
    try await Task.sleep(for: .seconds(30))
    client.stop()
  }
  var connected: HelloOk?
  var listed = false
  for await event in client.events {
    switch event {
    case .connected(let ok): connected = ok
    case .host(.initState): listed = true
    case .closed(let why): Issue.record("closed: \(why ?? "from this side")")
    default: break
    }
    if listed { break }
  }
  watchdog.cancel()
  #expect(connected?.protocolVersion == SidecarProtocol.version)
  #expect(connected?.sidecar.version == probedVersion, "the reported version belongs to the remote engine, not this app")
  #expect(try await service.computers().first?.version == probedVersion)
  #expect(listed, "the view's init arrived through the gateway")

  var paths = connection.paths().makeAsyncIterator()
  // A local gateway may select public IPv6 or Tailscale rather than a private LAN address.
  #expect(await paths.next() != nil, "the connection reports its actual path")
  let rtt: Duration = try await #require(connection as? RemoteConnection).probe(withinMs: 3_000)
  #expect(rtt < .seconds(3))
  client.stop()
}

// MARK: - Deterministic Lifecycle & Reconnect Chaos Tests

private final class FakeClock: @unchecked Sendable {
  private let current: Mutex<ContinuousClock.Instant>

  init(_ start: ContinuousClock.Instant = .now) {
    current = Mutex(start)
  }

  func now() -> ContinuousClock.Instant {
    current.withLock { $0 }
  }

  func advance(by delta: Duration) {
    current.withLock { $0 += delta }
  }
}

private actor SignalQueue<Element: Sendable> {
  private var buffer: [Element] = []
  private var waiters: [CheckedContinuation<Element?, Never>] = []
  private var finished = false

  func push(_ value: Element) {
    guard !finished else { return }
    if !waiters.isEmpty {
      waiters.removeFirst().resume(returning: value)
    } else {
      buffer.append(value)
    }
  }

  func finish() {
    guard !finished else { return }
    finished = true
    let pending = waiters
    waiters.removeAll()
    for w in pending { w.resume(returning: nil) }
  }

  func next() async -> Element? {
    if !buffer.isEmpty { return buffer.removeFirst() }
    if finished { return nil }
    return await withCheckedContinuation { waiters.append($0) }
  }
}

private final class MockLink: Link, @unchecked Sendable {
  private struct State {
    var path: LinkPath?
    var pingDeadlines: [UInt64] = []
    var closed = false
  }

  private let welcomeInfo: Welcome
  private let state: Mutex<State>
  private let pingHandler: @Sendable (UInt64) async throws -> UInt64
  private let events = SignalQueue<LinkEvent>()
  private let pathUpdates = SignalQueue<LinkPath>()

  init(
    name: String = "Mac",
    version: String = "2.0.11",
    initialPath: LinkPath? = .lan,
    ping: @escaping @Sendable (UInt64) async throws -> UInt64 = { _ in 4 }
  ) {
    welcomeInfo = Welcome(name: name, version: version, protocolVersion: Int64(SidecarProtocol.version))
    state = Mutex(State(path: initialPath))
    pingHandler = ping
    super.init(noHandle: .init())
  }

  required init(unsafeFromHandle handle: UInt64) { fatalError("unused") }

  var pingDeadlines: [UInt64] { state.withLock { $0.pingDeadlines } }
  var isClosed: Bool { state.withLock { $0.closed } }

  func emitEvent(_ event: LinkEvent) {
    Task { await events.push(event) }
  }

  func emitPath(_ next: LinkPath) {
    state.withLock { $0.path = next }
    Task { await pathUpdates.push(next) }
  }

  override func welcome() -> Welcome { welcomeInfo }
  override func path() -> LinkPath? { state.withLock { $0.path } }
  override func nextPath() async -> LinkPath? { await pathUpdates.next() }
  override func recv() async throws -> LinkEvent? { await events.next() }
  override func send(line: String) async throws {}

  override func ping(withinMs: UInt64) async throws -> UInt64 {
    state.withLock { $0.pingDeadlines.append(withinMs) }
    return try await pingHandler(withinMs)
  }

  override func close() {
    state.withLock { $0.closed = true }
    Task {
      await events.finish()
      await pathUpdates.finish()
    }
  }
}

private final class MockNode: Node, @unchecked Sendable {
  private struct State {
    var networkChangedCalls = 0
    var connectCalls: [(id: String, withinMs: UInt64)] = []
    var closeStarted = false
    var closeFinished = false
  }

  let index: Int
  private let closeDelay: Duration
  private let linkFactory: @Sendable (ComputerAddr, UInt64) async throws -> MockLink
  private let state = Mutex(State())

  init(
    index: Int,
    closeDelay: Duration = .zero,
    linkFactory: @escaping @Sendable (ComputerAddr, UInt64) async throws -> MockLink
  ) {
    self.index = index
    self.closeDelay = closeDelay
    self.linkFactory = linkFactory
    super.init(noHandle: .init())
  }

  required init(unsafeFromHandle handle: UInt64) { fatalError("unused") }

  var networkChangedCalls: Int { state.withLock { $0.networkChangedCalls } }
  var connectCalls: [(id: String, withinMs: UInt64)] { state.withLock { $0.connectCalls } }
  var closeStarted: Bool { state.withLock { $0.closeStarted } }
  var closeFinished: Bool { state.withLock { $0.closeFinished } }

  override func id() -> String { "mock-node-\(index)" }
  override func relayConnected() -> Bool { true }
  override func dialReport(computerId: String) -> DialReport? { nil }

  override func networkChanged() {
    state.withLock { $0.networkChangedCalls += 1 }
  }

  override func connect(computer: ComputerAddr, protocolVersion: Int64, withinMs: UInt64) async throws -> Link {
    state.withLock { $0.connectCalls.append((computer.id, withinMs)) }
    return try await linkFactory(computer, withinMs)
  }

  override func close() async {
    state.withLock { $0.closeStarted = true }
    if closeDelay > .zero {
      try? await Task.sleep(for: closeDelay)
    }
    state.withLock { $0.closeFinished = true }
  }
}

private func waitUntil(_ condition: @escaping @Sendable () async -> Bool, timeout: Duration = .seconds(3)) async {
  let deadline = ContinuousClock.now + timeout
  while ContinuousClock.now < deadline {
    if await condition() { return }
    try? await Task.sleep(for: .milliseconds(5))
  }
}

@Test func shortBackgroundWithSilentlyDeadWireFastProbesAndRecyclesNode() async throws {
  #expect(RemotePairingService.backgroundGrace == .seconds(20))
  #expect(RemotePairingService.foregroundProbeMs == 1_500)
  #expect(RemotePairingService.networkProbeMs == 4_000)

  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let mac = PairedComputer(id: "mac-1", name: "Mac", addrs: ["192.168.1.20:41641"])
  try ComputerStore(directory: dir).save([mac])

  let clock = FakeClock()
  let nodes = Mutex<[MockNode]>([])
  let links = Mutex<[MockLink]>([])
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    now: { clock.now() },
    makeNode: { _, _ in
      let idx = nodes.withLock { $0.count + 1 }
      let node = MockNode(index: idx) { _, _ in
        let linkIdx = links.withLock { $0.count + 1 }
        // First link silently died in the background: ping fails within the 1.5 s fast probe deadline.
        let link = MockLink(initialPath: .lan) { _ in
          if linkIdx == 1 {
            try? await Task.sleep(for: .milliseconds(25))
            throw LinkFailure.Offline
          }
          return 4
        }
        links.withLock { $0.append(link) }
        return link
      }
      nodes.withLock { $0.append(node) }
      return node
    }
  )

  let conn1 = try await service.connect(mac)
  let node1 = try #require(nodes.withLock { $0.first })
  let link1 = try #require(links.withLock { $0.first })

  let bg = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  // 15 s away is still inside the 20 s backgroundGrace fast-probe window.
  clock.advance(by: .seconds(15))

  let started = ContinuousClock.now
  await service.enterForeground()
  let elapsed = ContinuousClock.now - started
  bg.cancel()

  #expect(elapsed < .milliseconds(500), "background within grace must recover via 1.5 s fast probe, not 15 s")
  #expect(node1.networkChangedCalls == 1)
  #expect(link1.pingDeadlines == [RemotePairingService.foregroundProbeMs])
  #expect(conn1.endReason() == .offline)
  await waitUntil { node1.closeStarted }
  #expect(node1.closeStarted, "stale node must be recycled when fast probe fails")

  // Immediate redial must spin up a brand new Node (#2), never reuse the stale Node (#1).
  let conn2 = try await service.connect(mac)
  #expect(nodes.withLock { $0.count } == 2)
  #expect(await conn2.probe(withinMs: 1_500))
  conn2.close()
}

@Test func shortBackgroundWithHealthyWireKeepsNodeAndConnection() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let mac = PairedComputer(id: "mac-1", name: "Mac", addrs: ["192.168.1.20:41641"])
  try ComputerStore(directory: dir).save([mac])

  let clock = FakeClock()
  let nodes = Mutex<[MockNode]>([])
  let links = Mutex<[MockLink]>([])
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    now: { clock.now() },
    makeNode: { _, _ in
      let idx = nodes.withLock { $0.count + 1 }
      let node = MockNode(index: idx) { _, _ in
        let link = MockLink(initialPath: .lan, ping: { _ in 3 })
        links.withLock { $0.append(link) }
        return link
      }
      nodes.withLock { $0.append(node) }
      return node
    }
  )

  let conn1 = try await service.connect(mac)
  let node1 = try #require(nodes.withLock { $0.first })
  let link1 = try #require(links.withLock { $0.first })

  let bg = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  // 15 s away with a healthy wire stays on the existing Node with zero rebuild or reconnect.
  clock.advance(by: .seconds(15))
  await service.enterForeground()
  bg.cancel()

  #expect(node1.networkChangedCalls == 1)
  #expect(link1.pingDeadlines == [RemotePairingService.foregroundProbeMs])
  #expect(conn1.endReason() == nil)
  #expect(!node1.closeStarted)
  #expect(nodes.withLock { $0.count } == 1)
  conn1.close()
}

@Test func longBackgroundWithSlowThreeSecondCloseStartsDialingImmediately() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let mac = PairedComputer(id: "mac-1", name: "Mac", addrs: ["192.168.1.20:41641"])
  try ComputerStore(directory: dir).save([mac])

  let clock = FakeClock()
  let nodes = Mutex<[MockNode]>([])
  let links = Mutex<[MockLink]>([])
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    now: { clock.now() },
    makeNode: { _, _ in
      let idx = nodes.withLock { $0.count + 1 }
      // Node #1 hangs 3 s in close(), mimicking a draining QUIC endpoint.
      let node = MockNode(index: idx, closeDelay: idx == 1 ? .seconds(3) : .zero) { _, _ in
        let link = MockLink(initialPath: .relay)
        links.withLock { $0.append(link) }
        return link
      }
      nodes.withLock { $0.append(node) }
      return node
    }
  )

  let conn1 = try await service.connect(mac)
  let node1 = try #require(nodes.withLock { $0.first })
  let link1 = try #require(links.withLock { $0.first })

  let bg = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  // Past backgroundGrace (> 20 s + 2 s): skip probing and rebuild immediately without awaiting 3 s close().
  clock.advance(by: .seconds(25))

  let started = ContinuousClock.now
  await service.enterForeground()
  let conn2 = try await service.connect(mac)
  let elapsed = ContinuousClock.now - started
  bg.cancel()

  #expect(elapsed < .milliseconds(200), "foreground rebuild and redial must not block on 3 s close()")
  #expect(link1.pingDeadlines.isEmpty, "returning past backgroundGrace skips probing likely-dead sockets")
  #expect(conn1.endReason() == .suspended)
  #expect(nodes.withLock { $0.count } == 2)
  await waitUntil { node1.closeStarted }
  #expect(node1.closeStarted)
  #expect(!node1.closeFinished, "old node close runs fire-and-forget off the critical path")
  conn2.close()
}

@Test func concurrentEnterForegroundCallsAreIdempotent() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let mac = PairedComputer(id: "mac-1", name: "Mac")
  try ComputerStore(directory: dir).save([mac])

  let clock = FakeClock()
  let nodes = Mutex<[MockNode]>([])
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    now: { clock.now() },
    makeNode: { _, _ in
      let idx = nodes.withLock { $0.count + 1 }
      if idx > 1 { try? await Task.sleep(for: .milliseconds(30)) }
      let node = MockNode(index: idx) { _, _ in MockLink(initialPath: .relay) }
      nodes.withLock { $0.append(node) }
      return node
    }
  )

  let conn1 = try await service.connect(mac)
  let bg = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  clock.advance(by: .seconds(25))

  // Simulate UIApplication.willEnterForegroundNotification and SwiftUI scenePhase == .active firing together.
  async let first: Void = service.enterForeground()
  async let second: Void = service.enterForeground()
  _ = await (first, second)
  await service.enterForeground()
  bg.cancel()

  let conn2 = try await service.connect(mac)
  #expect(conn1.endReason() == .suspended)
  #expect(nodes.withLock { $0.count } == 2, "idempotent foreground calls must build only one replacement node")
  conn2.close()
}

@Test func networkChangedProbesWithFourSecondDeadlineAndRecyclesWhenNoHealthyWireRemains() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let macA = PairedComputer(id: "mac-a", name: "Mac A")
  let macB = PairedComputer(id: "mac-b", name: "Mac B")
  try ComputerStore(directory: dir).save([macA, macB])

  let wifi = NetworkState(satisfied: true, local: true, interfaces: ["en0"], gateways: ["192.168.1.1"])
  let cellular = NetworkState(satisfied: true, local: false, interfaces: ["pdp_ip0"], gateways: ["10.0.0.1"])
  let wifi2 = NetworkState(satisfied: true, local: true, interfaces: ["en0"], gateways: ["192.168.50.1"])

  // Case 1: only wire fails the 4 s network probe -> stale node is recycled.
  let nodes1 = Mutex<[MockNode]>([])
  let links1 = Mutex<[MockLink]>([])
  let svc1 = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    makeNode: { _, _ in
      let idx = nodes1.withLock { $0.count + 1 }
      let node = MockNode(index: idx) { _, _ in
        let link = MockLink(initialPath: .lan, ping: { _ in throw LinkFailure.Offline })
        links1.withLock { $0.append(link) }
        return link
      }
      nodes1.withLock { $0.append(node) }
      return node
    }
  )
  await svc1.networkChanged(wifi)
  let c1 = try await svc1.connect(macA)
  let n1 = try #require(nodes1.withLock { $0.first })
  let l1 = try #require(links1.withLock { $0.first })
  await svc1.networkChanged(cellular)

  #expect(l1.pingDeadlines == [RemotePairingService.networkProbeMs])
  #expect(c1.endReason() == .offline)
  await waitUntil { n1.closeStarted }
  #expect(n1.closeStarted)
  let c2 = try await svc1.connect(macA)
  #expect(nodes1.withLock { $0.count } == 2)
  c2.close()

  // Case 2: one wire stays healthy while another fails -> keep the shared node for the healthy wire.
  let nodes2 = Mutex<[MockNode]>([])
  let links2 = Mutex<[MockLink]>([])
  let svc2 = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    makeNode: { _, _ in
      let idx = nodes2.withLock { $0.count + 1 }
      let node = MockNode(index: idx) { computer, _ in
        let link = MockLink(initialPath: .direct) { _ in
          if computer.id == macB.id { throw LinkFailure.Offline }
          return 5
        }
        links2.withLock { $0.append(link) }
        return link
      }
      nodes2.withLock { $0.append(node) }
      return node
    }
  )
  await svc2.networkChanged(wifi)
  let healthy = try await svc2.connect(macA)
  let dead = try await svc2.connect(macB)
  let sharedNode = try #require(nodes2.withLock { $0.first })
  await svc2.networkChanged(wifi2)

  #expect(healthy.endReason() == nil)
  #expect(dead.endReason() == .offline)
  #expect(!sharedNode.closeStarted, "node stays alive while another healthy live wire remains")
  #expect(links2.withLock { $0.allSatisfy { $0.pingDeadlines == [RemotePairingService.networkProbeMs] } })
  healthy.close()
}

@Test func lanHintsPreservedOnSameWifiClearedOnNetworkChangeAndAddressesPersist() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let mac = PairedComputer(id: "mac-1", name: "Mac", addrs: ["192.168.1.20:41641"])
  let store = ComputerStore(directory: dir)
  try store.save([mac])

  let clock = FakeClock()
  let links = Mutex<[MockLink]>([])
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    now: { clock.now() },
    makeNode: { _, _ in
      MockNode(index: 1) { _, _ in
        let link = MockLink(initialPath: .lan)
        links.withLock { $0.append(link) }
        return link
      }
    }
  )

  let wifiHome = NetworkState(satisfied: true, local: true, interfaces: ["en0"], gateways: ["192.168.1.1"])
  let wifiOffice = NetworkState(satisfied: true, local: true, interfaces: ["en0"], gateways: ["10.0.0.1"])
  let cellular = NetworkState(satisfied: true, local: false, interfaces: ["pdp_ip0"], gateways: ["172.16.0.1"])

  await service.networkChanged(wifiHome)
  let conn1 = try await service.connect(mac)
  let link1 = try #require(links.withLock { $0.first })

  // Start pumping frames so Control::Addresses flows into `moved(...)`.
  let pump = Task {
    do {
      for try await _ in conn1.frames() {}
    } catch {}
  }
  await waitUntil { await service.probeMs(mac.id) == 3_000 }
  #expect(await service.probeMs(mac.id) == 3_000)

  link1.emitEvent(.addresses(
    relay: "https://relay.example/",
    addrs: ["192.168.1.99:41641"],
    relayTokens: [RelayToken(url: "https://own.example/", token: "secret-tok")]
  ))
  await waitUntil {
    (try? store.load().first?.addrs) == ["192.168.1.99:41641"]
  }
  let persisted = try #require(store.load().first)
  #expect(persisted.relay == "https://relay.example/")
  #expect(persisted.addrs == ["192.168.1.99:41641"])
  #expect(persisted.relayTokens == [PairedRelay(url: "https://own.example/", token: "secret-tok")])

  // Background past grace and return on the SAME Wi-Fi router: LAN hint must be preserved across the rebuild.
  let bg1 = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  clock.advance(by: .seconds(25))
  await service.enterForeground()
  bg1.cancel()
  pump.cancel()
  #expect(await service.probeMs(mac.id) == 3_000, "same Wi-Fi gateways must preserve LAN hint")

  // Reconnect on LAN, then move to a different Wi-Fi router while in background -> LAN hint cleared.
  let conn2 = try await service.connect(mac)
  await waitUntil { await service.probeMs(mac.id) == 3_000 }
  let bg2 = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  await service.networkChanged(wifiOffice)
  clock.advance(by: .seconds(25))
  await service.enterForeground()
  bg2.cancel()
  conn2.close()
  #expect(await service.probeMs(mac.id) == RemotePairingService.relayProbeMs, "gateway change clears LAN hint")

  // Reconnect on LAN, then switch to cellular -> LAN hint cleared.
  let conn3 = try await service.connect(mac)
  await waitUntil { await service.probeMs(mac.id) == 3_000 }
  let bg3 = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  await service.networkChanged(cellular)
  clock.advance(by: .seconds(15))
  await service.enterForeground()
  bg3.cancel()
  conn3.close()
  #expect(await service.probeMs(mac.id) == RemotePairingService.relayProbeMs, "cellular clears LAN hint")
}

@Test func resetNodeDetachesImmediatelyEvenWhenOldCloseHangs() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let mac = PairedComputer(id: "mac-1", name: "Mac")
  try ComputerStore(directory: dir).save([mac])

  let nodes = Mutex<[MockNode]>([])
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    makeNode: { _, _ in
      let idx = nodes.withLock { $0.count + 1 }
      let node = MockNode(index: idx, closeDelay: idx == 1 ? .seconds(3) : .zero) { _, _ in MockLink(initialPath: .direct) }
      nodes.withLock { $0.append(node) }
      return node
    }
  )

  let conn1 = try await service.connect(mac)
  let node1 = try #require(nodes.withLock { $0.first })
  let started = ContinuousClock.now
  // Exercise through the existential `any PairingService` too, matching PairingModel's dispatch path.
  let existential: any PairingService = service
  await existential.resetNode()
  let conn2 = try await service.connect(mac)
  let elapsed = ContinuousClock.now - started

  #expect(elapsed < .milliseconds(200))
  #expect(conn1.endReason() == .offline)
  #expect(nodes.withLock { $0.count } == 2)
  await waitUntil { node1.closeStarted }
  #expect(node1.closeStarted)
  conn2.close()
}

@Test func staleProbeFailureDoesNotCloseOrRecycleNewlyEstablishedWire() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let macA = PairedComputer(id: "mac-a", name: "Mac A")
  let macB = PairedComputer(id: "mac-b", name: "Mac B")
  try ComputerStore(directory: dir).save([macA, macB])

  let clock = FakeClock()
  let nodes = Mutex<[MockNode]>([])
  let probeStarted = SignalQueue<String>()
  let releaseProbe = SignalQueue<Void>()
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    now: { clock.now() },
    makeNode: { _, _ in
      let idx = nodes.withLock { $0.count + 1 }
      let node = MockNode(index: idx) { computer, _ in
        MockLink(initialPath: .direct) { _ in
          if computer.id == macA.id {
            await probeStarted.push(computer.id)
            _ = await releaseProbe.next()
            throw LinkFailure.Offline
          }
          return 4
        }
      }
      nodes.withLock { $0.append(node) }
      return node
    }
  )

  // Case 1: wire A is closed and replaced by wire B on the same node while wire A's probe is still in flight.
  let wireA = try await service.connect(macA)
  let node1 = try #require(nodes.withLock { $0.first })
  let bg1 = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  clock.advance(by: .seconds(5))
  let fg1 = Task { await service.enterForeground() }
  #expect(await probeStarted.next() == macA.id)

  wireA.close()
  let wireB = try await service.connect(macB)
  await releaseProbe.push(())
  await fg1.value
  bg1.cancel()

  #expect(wireB.endReason() == nil, "stale probe failure for superseded wire A must not close wire B")
  #expect(!node1.closeStarted, "stale probe failure must not recycle the shared node")
  #expect(nodes.withLock { $0.count } == 1)

  // Case 2: wire A2 remains in `live` and fails its probe while healthy wire B2 is already live on the same node.
  let wireA2 = try await service.connect(macA)
  let bg2 = Task { await service.enterBackground(grace: .seconds(20)) }
  try await Task.sleep(for: .milliseconds(15))
  clock.advance(by: .seconds(5))
  let fg2 = Task { await service.enterForeground() }
  #expect(await probeStarted.next() == macA.id)
  await releaseProbe.push(())
  await fg2.value
  bg2.cancel()

  #expect(wireA2.endReason() == .offline)
  #expect(wireB.endReason() == nil, "healthy wire B on the same node must survive wire A2's probe failure")
  #expect(!node1.closeStarted, "node stays alive while any healthy live wire remains")
  #expect(nodes.withLock { $0.count } == 1)
  wireB.close()
}

@Test func presenceRaceWithConnectCancelsProbeAndNetworkRestoredEmitsOnRecovery() async throws {
  let dir = FileManager.default.temporaryDirectory.appending(path: "acpira-remote-\(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: dir) }
  let mac = PairedComputer(id: "mac-1", name: "Mac")
  try ComputerStore(directory: dir).save([mac])

  let nodeStarted = SignalQueue<Void>()
  let releaseNode = SignalQueue<Void>()
  let nodes = Mutex<[MockNode]>([])
  let service = RemotePairingService(
    directory: dir,
    keys: MemoryIdentityStore(),
    relays: .off,
    makeNode: { _, _ in
      await nodeStarted.push(())
      _ = await releaseNode.next()
      let node = MockNode(index: 1) { _, _ in MockLink(initialPath: .direct) }
      nodes.withLock { $0.append(node) }
      return node
    }
  )

  // Start `presence(of:)` while `liveNode()` is blocked, then start `connect(_:)` for the same computer:
  // `connect` cancels the presence probe and only `connect` dials `node.connect(...)`.
  let presenceTask = Task { await service.presence(of: mac) }
  _ = await nodeStarted.next()
  let connectTask = Task { try await service.connect(mac) }
  try await Task.sleep(for: .milliseconds(20))
  await releaseNode.push(())

  let conn = try await connectTask.value
  let presenceResult = await presenceTask.value
  let node1 = try #require(nodes.withLock { $0.first })
  #expect(presenceResult == nil, "cancelled presence probe must bail out instead of racing connect")
  #expect(node1.connectCalls.count == 1, "only connect should dial when presence was cancelled before liveNode finished")
  conn.close()

  // `networkRestored()` emits only on offline -> online (`!before.satisfied -> state.satisfied`).
  let offline = NetworkState(satisfied: false, local: false, interfaces: [], gateways: [])
  let wifi = NetworkState(satisfied: true, local: true, interfaces: ["en0"], gateways: ["192.168.1.1"])
  let cellular = NetworkState(satisfied: true, local: false, interfaces: ["pdp_ip0"], gateways: ["10.0.0.1"])

  let restoredCount = Mutex(0)
  let stream = service.networkRestored()
  let reader = Task {
    for await _ in stream {
      restoredCount.withLock { $0 += 1 }
    }
  }
  await service.networkChanged(wifi)
  await service.networkChanged(cellular)
  try await Task.sleep(for: .milliseconds(20))
  #expect(restoredCount.withLock { $0 } == 0, "satisfied -> satisfied must not emit networkRestored")

  await service.networkChanged(offline)
  await service.networkChanged(wifi)
  await waitUntil { restoredCount.withLock { $0 } == 1 }
  #expect(restoredCount.withLock { $0 } == 1, "offline -> online must emit networkRestored")
  reader.cancel()
}

@Test func secondFramesCallIsRejectedWithoutClosingSharedLink() async throws {
  let link = MockLink(initialPath: .direct)
  let conn = RemoteConnection(link: link, computerId: "mac-1", hooks: .init())
  var first = conn.frames().makeAsyncIterator()

  // A duplicate frames() call must fail immediately without closing the link owned by the active consumer.
  var duplicateFailed = false
  do {
    for try await _ in conn.frames() {}
  } catch {
    duplicateFailed = true
  }
  #expect(duplicateFailed)
  #expect(!link.isClosed, "rejecting a duplicate frames() consumer must not close the shared link")

  // The active consumer still receives frames cleanly.
  link.emitEvent(.envelope(line: #"{"type":"helloOk"}"#))
  let line = try await first.next()
  #expect(line == #"{"type":"helloOk"}"#)
  conn.close()
}
