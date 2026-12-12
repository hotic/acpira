import AcpiraModels
import AcpiraSync
@testable import AcpiraUI
import Foundation
import Synchronization
import Testing

/// A paired wire the test ends: its paths stream starts with `initialPath` (default `.relay`) until then
final class ScriptedWire: PairedConnection, @unchecked Sendable {
  private let (pathStream, pathFeed) = AsyncStream.makeStream(of: PathKind.self)
  private let (frameStream, frameFeed) = AsyncThrowingStream.makeStream(of: String.self)
  private let reason: Mutex<ConnectionError?> = Mutex(nil)
  let probeResult = Mutex(true)
  let probeDeadlines = Mutex<[UInt64]>([])
  let probeHandler = Mutex<(@Sendable (UInt64) async -> Bool)?>(nil)

  init(initialPath: PathKind = .relay) { pathFeed.yield(initialPath) }

  func frames() -> AsyncThrowingStream<String, Error> { frameStream }
  func send(_ text: String) async throws {}
  func close() { end(nil) }
  func paths() -> AsyncStream<PathKind> { pathStream }
  func endReason() -> ConnectionError? { reason.withLock { $0 } }
  func probe(withinMs: UInt64) async -> Bool {
    probeDeadlines.withLock { $0.append(withinMs) }
    if let handler = probeHandler.withLock({ $0 }) {
      return await handler(withinMs)
    }
    return probeResult.withLock { $0 } && reason.withLock { $0 == nil }
  }

  func emitPath(_ path: PathKind) {
    pathFeed.yield(path)
  }

  func end(_ error: ConnectionError?) {
    reason.withLock { s in
      if s == nil { s = error }
    }
    pathFeed.finish()
    frameFeed.finish()
  }
}

/// Answers each dial with the next scripted outcome; past the script, a wire
final class ScriptedService: PairingService, @unchecked Sendable {
  let computer = PairedComputer(id: "mac", name: "Mac")
  private let script: Mutex<[ConnectionError?]>
  let wires = Mutex<[ScriptedWire]>([])
  private let reportedVersion: String?
  private let cachedVersion = Mutex<String?>(nil)
  /// A second paired computer to switch to (dialed from the same script)
  private let other: PairedComputer?
  let initialPath: PathKind
  let background = Mutex(false)
  let suspendedThrown = Mutex(0)
  let enterForegroundCalls = Mutex(0)
  let resetNodeCalls = Mutex(0)
  let enterForegroundDelay = Mutex<Duration>(.zero)
  let connectDelay = Mutex<Duration>(.zero)
  let presenceResponses = Mutex<[String: Presence]>([:])
  let presenceCalls = Mutex<[String]>([])
  let presenceDelay = Mutex<Duration>(.zero)
  let onEnterForeground = Mutex<(@Sendable () -> Void)?>(nil)
  private let inFlightForeground = Mutex<Task<Void, Never>?>(nil)
  private let restoredListeners = Mutex<[UUID: AsyncStream<Void>.Continuation]>([:])

  init(_ outcomes: [ConnectionError?], version: String? = nil, other: PairedComputer? = nil, initialPath: PathKind = .relay) {
    script = Mutex(outcomes)
    reportedVersion = version
    self.other = other
    self.initialPath = initialPath
  }

  var dials: Int { wires.withLock { $0.count } + failed.withLock { $0 } }
  /// Outcomes for the dials after the ones scripted so far
  func then(_ outcomes: [ConnectionError?]) { script.withLock { $0 += outcomes } }
  func clearScript() { script.withLock { $0.removeAll() } }
  private let failed = Mutex(0)

  let listLocked = Mutex(false)
  func computers() async throws -> [PairedComputer] {
    if listLocked.withLock({ $0 }) { throw CocoaError(.fileReadNoPermission) }
    var current = computer
    current.version = cachedVersion.withLock { $0 }
    return [current] + (other.map { [$0] } ?? [])
  }
  func computerName(link: String) throws -> String { "Mac" }
  func pair(link: String) async throws -> PairedComputer { computer }
  func pair(nearby: NearbyComputer, code: String) async throws -> PairedComputer { computer }
  func nearby() -> AsyncStream<[NearbyComputer]> { AsyncStream { $0.finish() } }
  func remove(_ id: String) async {}
  func presence(of computer: PairedComputer) async -> Presence? {
    presenceCalls.withLock { $0.append(computer.id) }
    let delay = presenceDelay.withLock { $0 }
    if delay > .zero { try? await Task.sleep(for: delay) }
    return presenceResponses.withLock { $0[computer.id] }
  }
  func networkRestored() -> AsyncStream<Void> {
    let id = UUID()
    let (stream, continuation) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
    restoredListeners.withLock { $0[id] = continuation }
    continuation.onTermination = { [weak self] _ in
      self?.restoredListeners.withLock { $0[id] = nil }
    }
    return stream
  }
  func emitNetworkRestored() {
    let listeners = restoredListeners.withLock { Array($0.values) }
    for continuation in listeners { continuation.yield(()) }
  }
  func enterForeground() async {
    enterForegroundCalls.withLock { $0 += 1 }
    if let existing = inFlightForeground.withLock({ $0 }) {
      await existing.value
      return
    }
    let wasBg = background.withLock { $0 }
    guard wasBg else { return }
    let delay = enterForegroundDelay.withLock { $0 }
    let hook = onEnterForeground.withLock { $0 }
    let task = Task<Void, Never> { [self] in
      if delay > .zero { try? await Task.sleep(for: delay) }
      background.withLock { $0 = false }
      hook?()
    }
    inFlightForeground.withLock { $0 = task }
    await task.value
    inFlightForeground.withLock { $0 = nil }
  }
  func resetNode() async {
    resetNodeCalls.withLock { $0 += 1 }
  }
  func connect(_ computer: PairedComputer) async throws -> any PairedConnection {
    let delay = connectDelay.withLock { $0 }
    if delay > .zero { try await Task.sleep(for: delay) }
    if background.withLock({ $0 }) {
      failed.withLock { $0 += 1 }
      suspendedThrown.withLock { $0 += 1 }
      throw ConnectionError.suspended
    }
    let next = script.withLock { $0.isEmpty ? nil : $0.removeFirst() }
    if let next {
      failed.withLock { $0 += 1 }
      if next == .suspended { suspendedThrown.withLock { $0 += 1 } }
      throw next
    }
    cachedVersion.withLock { $0 = reportedVersion }
    let wire = ScriptedWire(initialPath: initialPath)
    wires.withLock { $0.append(wire) }
    return wire
  }
}

@MainActor
struct PairingModelTests {
  /// Waits on a deadline rather than a count of naps: on a loaded CI simulator the main actor wakes the test late
  func until(_ done: () -> Bool) async throws {
    let deadline = ContinuousClock.now + .seconds(10)
    while !done(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(5)) }
  }

  @Test func aLockedListIsNotFirstRunAndUnlockDialsJustOnce() async throws {
    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    service.listLocked.withLock { $0 = true }
    await pairing.load()
    #expect(!pairing.loaded && pairing.loadError != nil)
    #expect(service.dials == 0)

    service.listLocked.withLock { $0 = false }
    async let unlock: Void = pairing.load()
    async let active: Void = pairing.load()
    _ = await (unlock, active)
    try await until { pairing.link == .online(.relay) }
    #expect(pairing.loaded && pairing.loadError == nil)
    #expect(pairing.selected?.id == service.computer.id)
    #expect(pairing.link == .online(.relay) && service.dials == 1)
  }

  @Test func aConnectionRefreshesTheComputerVersionAndKeepsItOffline() async throws {
    let service = ScriptedService([], version: "2.0.11")
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }
    #expect(service.computer.version == nil, "the original navigation value predates the handshake")
    #expect(pairing.computers.first?.version == "2.0.11")
    service.wires.withLock { $0[0] }.end(.revoked)
    try await until { pairing.link == .failed(.revoked) }
    #expect(pairing.computers.first?.version == "2.0.11")
  }

  /// A wire lost to a network switch is dialed again on its own, and the link reads as connecting meanwhile (the screens
  /// keep what they showed), never as the offline page
  @Test func aLostWireIsDialedAgainWithoutTheOfflinePage() async throws {
    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    var wires = 0
    pairing.onConnection = { _, _ in wires += 1 }
    await pairing.load()
    try await until { pairing.link == .online(.relay) }
    service.wires.withLock { $0[0] }.end(.offline)
    try await until { pairing.link != .online(.relay) }
    #expect(pairing.link == .connecting)
    try await until { wires == 2 }
    try await until { pairing.link == .online(.relay) }
    #expect(wires == 2)
  }

  /// Back from the background, where the service closed a wire that was up: a first dial that misses its deadline is
  /// dialed again with the link connecting, never the offline page and its Retry
  @Test func aDialBackFromTheBackgroundThatFailsKeepsConnecting() async throws {
    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }
    service.then([.offline])
    pairing.front = false
    service.wires.withLock { $0[0] }.end(.suspended)
    try await until { pairing.link == .idle }
    pairing.front = true
    pairing.connectSelected(resuming: true)
    // Every state the link passes through until the redial is up, so a late wake-up cannot skip past the failed dial
    var seen: [PairLink] = []
    try await until {
      if seen.last != pairing.link { seen.append(pairing.link) }
      return pairing.link == .online(.relay)
    }
    #expect(seen == [.connecting, .online(.relay)])
    #expect(service.dials == 3)
  }

  /// The dial on the way back can run before the service heard of the return and end as suspended at once: it is
  /// dialed again rather than left idle with the screens syncing
  @Test func aDialRefusedAsSuspendedInFrontIsDialedAgain() async throws {
    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }
    pairing.front = false
    service.wires.withLock { $0[0] }.end(.suspended)
    try await until { pairing.link == .idle }
    try await Task.sleep(for: .milliseconds(400))
    #expect(service.dials == 1, "the background's close is not dialed until the app is back")
    service.then([.suspended])
    pairing.front = true
    pairing.connectSelected(resuming: true)
    try await until { pairing.link == .online(.relay) }
    #expect(service.dials == 3)
  }

  /// A computer that did not answer in the first place shows as offline at once, and a removal is never dialed again
  @Test func aFirstDialThatFailsShowsOfflineAtOnce() async throws {
    let service = ScriptedService([.revoked])
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link != .connecting }
    #expect(pairing.link == .failed(.revoked))
    try await Task.sleep(for: .milliseconds(400))
    #expect(service.dials == 1)
  }

  /// A transient drop while the app is in the background (Wi-Fi sleeping, socket killed before grace) does not burn
  /// quick redials or flip the list to the offline page; returning to the foreground redials with `reconnecting` intact.
  @Test func aTransientDropInTheBackgroundWaitsIdleUntilReturn() async throws {
    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }
    pairing.front = false
    service.wires.withLock { $0[0] }.end(.other("no network"))
    try await until { pairing.link == .idle }
    try await Task.sleep(for: .milliseconds(400))
    #expect(service.dials == 1, "background drops must not burn redials while away")
    #expect(pairing.link == .idle)
    // Back in front: a first dial that misses still gets quick redials instead of the offline page
    service.then([.offline])
    pairing.front = true
    pairing.connectSelected(resuming: true)
    var seen: [PairLink] = []
    try await until {
      if seen.last != pairing.link { seen.append(pairing.link) }
      return pairing.link == .online(.relay)
    }
    #expect(seen == [.connecting, .online(.relay)])
    #expect(service.dials == 3)
  }

  /// The wire to the previous computer was up: a switch to one that does not answer shows the offline page at once,
  /// not the connecting page of a lost wire's quick redials
  @Test func aSwitchToAComputerThatDoesNotAnswerShowsOffline() async throws {
    let service = ScriptedService([], other: PairedComputer(id: "pc", name: "PC"))
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }
    service.then([.offline])
    pairing.select("pc")
    try await until { pairing.link != .connecting }
    #expect(pairing.link == .failed(.offline))
    #expect(service.dials == 2)
  }

  /// `willEnterForegroundNotification` and SwiftUI `scenePhase == .active` racing on return must never produce a
  /// `.suspended` dial error or backoff penalty, regardless of which arrives first.
  @Test func foregroundRaceCausesZeroSuspendedBackoffPenalties() async throws {
    let service = ScriptedService([])
    // Long quickRedials proves no suspended backoff timer fired even under MainActor load in simulator tests.
    let pairing = PairingModel(service: service, remembers: false, timing: .init(quickRedials: [.seconds(10)]))
    await pairing.load()
    try await until { pairing.link == .online(.relay) }

    // Order A: long background rebuild closes the live wire inside `enterForeground()` while `willEnterForeground`
    // and `scenePhase == .active` race simultaneously.
    let wire1 = service.wires.withLock { $0[0] }
    pairing.front = false
    service.background.withLock { $0 = true }
    service.enterForegroundDelay.withLock { $0 = .milliseconds(40) }
    service.onEnterForeground.withLock {
      $0 = { wire1.end(.suspended) }
    }

    let started = ContinuousClock.now
    let notif = Task { await service.enterForeground() }
    pairing.front = true
    pairing.resumeFromForeground()
    await notif.value

    try await until { service.wires.withLock { $0.count } == 2 && pairing.link == .online(.relay) }
    let elapsed = ContinuousClock.now - started
    #expect(service.suspendedThrown.withLock { $0 } == 0, "must never dial before service.enterForeground() finishes")
    #expect(service.dials == 2)
    #expect(elapsed < .seconds(6), "must redial immediately without hitting the 10 s suspended backoff")

    // Order B: wire already ended during background grace, and `scenePhase == .active` fires BEFORE notification.
    let wire2 = service.wires.withLock { $0[1] }
    pairing.front = false
    service.background.withLock { $0 = true }
    service.onEnterForeground.withLock { $0 = nil }
    wire2.end(.suspended)
    try await until { pairing.link == .idle }

    pairing.front = true
    pairing.resumeFromForeground()
    let lateNotif = Task { await service.enterForeground() }
    await lateNotif.value
    try await until { service.wires.withLock { $0.count } == 3 && pairing.link == .online(.relay) }
    #expect(service.suspendedThrown.withLock { $0 } == 0)
    #expect(service.dials == 3)
  }

  /// First path publishes immediately; rapid Direct -> Relay -> Direct blips within the debounce window cause zero
  /// UI flicker; sustained changes publish after the window; ending the wire cancels any pending debounced path.
  @Test func pathFlapDebounceSmoothsTransientBlipsAndCommitsSustainedChanges() async throws {
    let service = ScriptedService([], initialPath: .direct)
    let pairing = PairingModel(service: service, remembers: false, timing: .init(pathDebounce: .milliseconds(200)))
    await pairing.load()

    try await until { pairing.link == .online(.direct) }
    #expect(pairing.presence[service.computer.id] == .online(.direct))

    let wire = service.wires.withLock { $0[0] }
    // Rapid Direct -> Relay -> Direct blip inside the debounce window must produce 0 UI flicker.
    wire.emitPath(.relay)
    try await Task.sleep(for: .milliseconds(30))
    #expect(pairing.link == .online(.direct))
    wire.emitPath(.direct)

    // Watch past the debounce window to prove the cancelled `.relay` never lands.
    var flickered = false
    let watchEnd = ContinuousClock.now + .milliseconds(260)
    while ContinuousClock.now < watchEnd {
      if pairing.link != .online(.direct) { flickered = true }
      try await Task.sleep(for: .milliseconds(10))
    }
    #expect(!flickered, "transient Direct -> Relay -> Direct blip must produce 0 UI flicker")

    // Sustained Direct -> Relay change updates after the debounce window.
    wire.emitPath(.relay)
    try await Task.sleep(for: .milliseconds(30))
    #expect(pairing.link == .online(.direct), "must not switch before debounce elapses")
    try await until { pairing.link == .online(.relay) }
    #expect(pairing.presence[service.computer.id] == .online(.relay))

    // Wire ending during a pending debounce cancels the pending update so it never overwrites `.connecting`.
    service.then([.offline, .offline, .offline, .offline, .offline, .offline])
    wire.emitPath(.lan)
    try await Task.sleep(for: .milliseconds(20))
    wire.end(.offline)
    try await Task.sleep(for: .milliseconds(260))
    #expect(pairing.link != .online(.lan), "pending path debounce must cancel when wire ends")
  }

  /// Pull-to-refresh on an alive wire runs a fast 2 s probe, triggers resync, and refreshes other computers' presence
  /// without resetting the node or redialing.
  @Test func manualRefreshOnAliveWireResyncsWithoutRedial() async throws {
    let other = PairedComputer(id: "pc", name: "PC")
    let service = ScriptedService([], other: other)
    service.presenceResponses.withLock { $0[other.id] = .online(.tailscale) }
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }

    var resyncs = 0
    await pairing.manualRefresh { resyncs += 1 }
    let wire = service.wires.withLock { $0[0] }
    #expect(wire.probeDeadlines.withLock { $0 } == [PairingModel.refreshProbeMs])
    #expect(resyncs == 1)
    #expect(service.resetNodeCalls.withLock { $0 } == 0)
    #expect(service.dials == 1)
    try await until { pairing.presence[other.id] == .online(.tailscale) }
    #expect(pairing.presence[other.id] == .online(.tailscale))
  }

  /// When a newer healthy wire replaces the probed wire while `manualRefresh` is awaiting `wire.probe()`,
  /// `manualRefresh` preserves the newer wire and awaits `onAlive` instead of calling `resetNode()` or redialing.
  @Test func manualRefreshPreservesNewerHealthyWireEstablishedMidProbe() async throws {
    let service = ScriptedService([])
    let timing = PairingModel.Timing(quickRedials: [.milliseconds(10)])
    let pairing = PairingModel(service: service, remembers: false, timing: timing)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }

    let wire1 = service.wires.withLock { $0[0] }
    let (probeStartedStream, probeStartedFeed) = AsyncStream<Void>.makeStream()
    let (releaseProbeStream, releaseProbeFeed) = AsyncStream<Void>.makeStream()
    wire1.probeHandler.withLock {
      $0 = { _ in
        probeStartedFeed.yield(())
        var it = releaseProbeStream.makeAsyncIterator()
        _ = await it.next()
        return false
      }
    }

    var resyncs = 0
    let refresh = Task {
      await pairing.manualRefresh {
        resyncs += 1
      }
    }
    var startedIt = probeStartedStream.makeAsyncIterator()
    _ = await startedIt.next()

    // While wire 1's probe is paused, wire 1 drops and quick-redial establishes a healthy wire 2.
    wire1.end(.offline)
    try await until { service.wires.withLock { $0.count } == 2 && pairing.link == .online(.relay) }
    let wire2 = service.wires.withLock { $0[1] }

    // Unblock wire 1's stale failing probe and wait for manualRefresh to finish.
    releaseProbeFeed.yield(())
    await refresh.value

    #expect(service.resetNodeCalls.withLock { $0 } == 0, "must not reset node when a newer healthy wire already replaced the probed wire")
    #expect(service.dials == 2, "must not redial over a newer healthy wire")
    #expect(pairing.connection as AnyObject === wire2 as AnyObject)
    #expect(wire2.endReason() == nil)
    #expect(resyncs == 1)
  }

  /// `manualRefresh` awaits `onAlive` (the real list resync) and fires `refreshPresence` in the background so an
  /// offline secondary computer's slow presence probe never blocks the pull-to-refresh spinner.
  @Test func manualRefreshAwaitsOnAliveWithoutBlockingOnSlowOfflinePresence() async throws {
    let other = PairedComputer(id: "pc", name: "PC")
    let service = ScriptedService([], other: other)
    service.presenceResponses.withLock { $0[other.id] = .offline }
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }

    // Slow down presence probing of the offline secondary computer after initial load.
    service.presenceDelay.withLock { $0 = .seconds(10) }
    var resyncDone = false
    let started = ContinuousClock.now
    await pairing.manualRefresh {
      try? await Task.sleep(for: .milliseconds(60))
      resyncDone = true
    }
    let elapsed = ContinuousClock.now - started

    #expect(resyncDone, "manualRefresh must await onAlive before releasing the spinner")
    #expect(elapsed < .seconds(5), "manualRefresh must not block on slow secondary computer presence")
    #expect(service.resetNodeCalls.withLock { $0 } == 0)
    #expect(service.dials == 1)
  }

  /// Network recovery immediately wakes a 15 s slow redial backoff, while leaving `.failed(.revoked)` and
  /// `.failed(.incompatible)` untouched.
  @Test func networkRestoredImmediatelyWakesSlowRedialAndIgnoresRevokedOrIncompatible() async throws {
    let timing = PairingModel.Timing(
      quickRedials: [.seconds(15)],
      firstQuietRedial: .seconds(15),
      slowRedial: .seconds(15)
    )

    // 1. Offline computer sleeping in a 15 s quiet redial wakes immediately on `networkRestored()`.
    let service1 = ScriptedService([.offline])
    let pairing1 = PairingModel(service: service1, remembers: false, timing: timing)
    await pairing1.load()
    try await until { pairing1.link == .failed(.offline) }
    #expect(service1.dials == 1)

    let started = ContinuousClock.now
    service1.emitNetworkRestored()
    try await until { pairing1.link == .online(.relay) }
    let elapsed = ContinuousClock.now - started
    #expect(elapsed < .seconds(8), "networkRestored must cancel the 15 s slow redial timer immediately")
    #expect(service1.dials == 2)

    // 2. `.failed(.revoked)` must never auto-redial on network recovery.
    let service2 = ScriptedService([.revoked])
    let pairing2 = PairingModel(service: service2, remembers: false, timing: timing)
    await pairing2.load()
    try await until { pairing2.link == .failed(.revoked) }
    service2.emitNetworkRestored()
    try await Task.sleep(for: .milliseconds(80))
    #expect(service2.dials == 1)
    #expect(pairing2.link == .failed(.revoked))

    // 3. `.failed(.incompatible)` must never auto-redial on network recovery.
    let service3 = ScriptedService([.incompatible("update app")])
    let pairing3 = PairingModel(service: service3, remembers: false, timing: timing)
    await pairing3.load()
    try await until { pairing3.link == .failed(.incompatible("update app")) }
    service3.emitNetworkRestored()
    try await Task.sleep(for: .milliseconds(80))
    #expect(service3.dials == 1)
    #expect(pairing3.link == .failed(.incompatible("update app")))
  }

  /// `AppModel.resyncSessions` posts `.resyncSessions`, waits for `.sessions`, and settles `false` on close or timeout.
  @Test func appModelResyncSessionsWaitsForPushAndSettlesOnCloseOrTimeout() async throws {
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    wire.feed.yield(EngineClientTests.helloOk)
    wire.feed.yield(#"{"type":"hostMessage","viewId":"phone","message":{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}}"#)
    try await until { model.synced }

    // Resolves `true` when `.sessions` arrives.
    let waiter = Task { await model.resyncSessions(within: .seconds(3)) }
    try await until { wire.types.contains("webviewMessage:resyncSessions") }
    wire.feed.yield(#"{"type":"hostMessage","viewId":"phone","message":{"type":"sessions","sessions":[{"id":"s1","title":"Fresh","agent":"fake","cwd":"/w","updatedAt":"2026-10-28T00:00:00.000Z"}]}}"#)
    #expect(await waiter.value == true)
    #expect(model.summaries.map(\.id) == ["s1"])

    // Resolves `false` on timeout when no list push arrives.
    #expect(await model.resyncSessions(within: .milliseconds(40)) == false)

    // Resolves `false` immediately when the wire closes mid-resync.
    let closeWaiter = Task { await model.resyncSessions(within: .seconds(3)) }
    try await until { wire.types.filter { $0 == "webviewMessage:resyncSessions" }.count == 3 }
    wire.feed.finish()
    #expect(await closeWaiter.value == false)
  }

  /// Pull-to-refresh on a dead wire recycles the node and dials immediately; on a wire stuck in long backoff or
  /// offline it cancels backoff immediately, resets the node, dials afresh, and caps the spinner wait on slow dials.
  @Test func manualRefreshOnDeadOrBackedOffWireCancelsBackoffAndForcesFreshDial() async throws {
    let service = ScriptedService([])
    let timing = PairingModel.Timing(
      quickRedials: [.seconds(15)],
      firstQuietRedial: .seconds(15),
      slowRedial: .seconds(15),
      refreshWaitCap: .milliseconds(120)
    )
    let pairing = PairingModel(service: service, remembers: false, timing: timing)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }

    // 1. Dead wire (probe returns false): recycles node and dials immediately without calling resync.
    service.wires.withLock { $0[0] }.probeResult.withLock { $0 = false }
    var resyncs = 0
    await pairing.manualRefresh { resyncs += 1 }
    #expect(resyncs == 0)
    #expect(service.resetNodeCalls.withLock { $0 } == 1)
    #expect(service.dials == 2)
    try await until { pairing.link == .online(.relay) }

    // 2. Wire lost -> sleeping in a 15 s backoff timer: manual refresh cancels backoff immediately and dials now.
    service.wires.withLock { $0[1] }.end(.offline)
    try await until { pairing.link == .connecting && pairing.connection == nil }
    let t0 = ContinuousClock.now
    await pairing.manualRefresh { resyncs += 1 }
    let elapsed = ContinuousClock.now - t0
    #expect(elapsed < .seconds(8), "must cancel 15 s redial backoff immediately")
    #expect(service.resetNodeCalls.withLock { $0 } == 2)
    #expect(service.dials == 3)
    try await until { pairing.link == .online(.relay) }

    // 3. Slow dial: manualRefresh caps the spinner wait at `refreshWaitCap` without cancelling the background dial.
    service.wires.withLock { $0[2] }.end(.offline)
    try await until { pairing.link == .connecting && pairing.connection == nil }
    service.connectDelay.withLock { $0 = .seconds(10) }
    let t1 = ContinuousClock.now
    await pairing.manualRefresh { resyncs += 1 }
    let capElapsed = ContinuousClock.now - t1
    #expect(capElapsed < .seconds(5), "refresh spinner must cap well below the 10 s slow dial")
    #expect(pairing.link == .connecting)
    #expect(pairing.hasActiveTask, "slow dial stays active after spinner cap")
  }

  /// 100-iteration deterministic randomized lifecycle soak test covering background/foreground races, offline/suspended
  /// drops, path flaps, manual refreshes, and computer switches: asserts 0 stuck states.
  @Test func randomizedLifecycleChaosSoak100IterationsHasZeroStuckStates() async throws {
    struct SplitMix64 {
      var state: UInt64
      mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
      }
      mutating func int(in range: Range<Int>) -> Int {
        range.lowerBound + Int(next() % UInt64(range.count))
      }
    }

    let other = PairedComputer(id: "pc", name: "PC")
    let service = ScriptedService([], other: other)
    let timing = PairingModel.Timing(
      quickRedials: [.milliseconds(4), .milliseconds(8)],
      firstQuietRedial: .milliseconds(8),
      firstQuietRedials: 1,
      slowRedial: .milliseconds(15),
      settled: .milliseconds(25),
      pathDebounce: .milliseconds(12),
      refreshWaitCap: .milliseconds(25)
    )
    let pairing = PairingModel(service: service, remembers: false, timing: timing)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }

    var rng = SplitMix64(state: 0xACED_CAFE_2026_1205)
    let paths: [PathKind] = [.lan, .direct, .relay, .tailscale]
    let drops: [ConnectionError] = [.offline, .suspended, .other("no network")]

    for step in 0..<100 {
      switch rng.int(in: 0..<8) {
      case 0:
        // Enter background, optionally failing the live wire while away.
        pairing.front = false
        service.background.withLock { $0 = true }
        if rng.int(in: 0..<2) == 0, let wire = pairing.connection as? ScriptedWire {
          wire.end(drops[rng.int(in: 0..<drops.count)])
        }
      case 1:
        // Return to foreground with randomized ordering between notification and SwiftUI active phase.
        let wireToClose = rng.int(in: 0..<2) == 0 ? (pairing.connection as? ScriptedWire) : nil
        service.enterForegroundDelay.withLock { $0 = .milliseconds(rng.int(in: 0..<8)) }
        service.onEnterForeground.withLock {
          $0 = { wireToClose?.end(.suspended) }
        }
        if rng.int(in: 0..<2) == 0 {
          Task { await service.enterForeground() }
          pairing.front = true
          pairing.resumeFromForeground()
        } else {
          pairing.front = true
          pairing.resumeFromForeground()
          Task { await service.enterForeground() }
        }
      case 2:
        // Drop current wire with transient or suspended error.
        if let wire = pairing.connection as? ScriptedWire {
          wire.end(drops[rng.int(in: 0..<drops.count)])
        }
      case 3:
        // Rapid path flap on the active wire.
        if let wire = pairing.connection as? ScriptedWire {
          wire.emitPath(paths[rng.int(in: 0..<paths.count)])
          wire.emitPath(paths[rng.int(in: 0..<paths.count)])
        }
      case 4:
        // Manual pull-to-refresh in foreground (sometimes on a dead wire).
        if pairing.front {
          if let wire = pairing.connection as? ScriptedWire, rng.int(in: 0..<2) == 0 {
            wire.probeResult.withLock { $0 = false }
          }
          await pairing.manualRefresh {}
        }
      case 5:
        // Inject transient dial failures into the service script.
        let count = rng.int(in: 1..<3)
        service.then((0..<count).map { _ in rng.int(in: 0..<2) == 0 ? .offline : .other("timeout") })
      case 6:
        // Switch computers while in foreground.
        if pairing.front {
          let target = pairing.selected?.id == service.computer.id ? other.id : service.computer.id
          pairing.select(target)
        }
      default:
        // Brief yield so async tasks interleave naturally.
        try await Task.sleep(for: .milliseconds(rng.int(in: 1..<6)))
      }

      if step % 10 == 9 {
        try await Task.sleep(for: .milliseconds(4))
        // Invariant: while in front with a selected computer, never stuck idle/connecting with no active task.
        if pairing.front, pairing.selected != nil, pairing.connection == nil,
           pairing.link == .idle || pairing.link == .connecting {
          if !pairing.hasActiveTask {
            // Allow one brief tick for `resumeFromForeground` or redial transition, then verify not stuck.
            try await Task.sleep(for: .milliseconds(25))
            let stuck = pairing.front && pairing.connection == nil && !pairing.hasActiveTask
              && (pairing.link == .idle || pairing.link == .connecting)
            #expect(!stuck, "stuck in \(pairing.link) with no active task at chaos iteration \(step)")
          }
        }
      }
    }

    // Settle back in foreground with healthy service and assert full recovery (0 stuck states).
    service.clearScript()
    service.onEnterForeground.withLock { $0 = nil }
    service.enterForegroundDelay.withLock { $0 = .zero }
    service.connectDelay.withLock { $0 = .zero }
    pairing.front = true
    pairing.resumeFromForeground()

    try await until {
      if case .online = pairing.link, pairing.connection != nil { return true }
      return false
    }
    guard case .online = pairing.link else {
      Issue.record("expected PairingModel to recover online after 100 chaos iterations, got \(pairing.link)")
      return
    }
    #expect(pairing.connection != nil)
  }

  /// When transport probing succeeds (`link:ping/pong`) but application-layer resync times out, pull-to-refresh must
  /// force a fresh dial instead of leaving the user trapped on a zombie wire.
  @Test func manualRefreshForcesFreshDialWhenProbePassesButAppResyncFails() async throws {
    let service = ScriptedService([])
    let pairing = PairingModel(service: service, remembers: false)
    await pairing.load()
    try await until { pairing.link == .online(.relay) }
    #expect(service.dials == 1)

    var checks = 0
    await pairing.manualRefreshChecking {
      checks += 1
      return false
    }
    #expect(checks == 1)
    #expect(service.resetNodeCalls.withLock { $0 } == 1)
    #expect(service.dials == 2)
    try await until { pairing.link == .online(.relay) }
  }
}
