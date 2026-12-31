package cc.hotic.acpira.store

import cc.hotic.acpira.sync.ConnectionDiagnosis
import cc.hotic.acpira.sync.ConnectionError
import cc.hotic.acpira.sync.NearbyComputer
import cc.hotic.acpira.sync.PairedComputer
import cc.hotic.acpira.sync.PairedConnection
import cc.hotic.acpira.sync.PairingService
import cc.hotic.acpira.sync.PathKind
import cc.hotic.acpira.sync.Presence
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Test
import kotlin.random.Random
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/**
 * Deterministic JVM tests for [PairingModel] lifecycle, foreground/background recovery, path debounce,
 * pull-to-refresh, and randomized reconnect chaos (parallels apps/ios PairingModelTests.swift).
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PairingModelTest {

  private class FakeWire(
    initialPath: PathKind = PathKind.relay,
    var probeResult: Boolean = true,
  ) : PairedConnection {
    private val pathChannel = Channel<PathKind>(Channel.UNLIMITED)
    private val frameChannel = Channel<String>(Channel.UNLIMITED)
    @Volatile private var reason: ConnectionError? = null
    @Volatile var closed = false
      private set
    var probeCalls = 0
      private set
    var lastProbeMs: Long? = null
      private set
    var probeGate: CompletableDeferred<Boolean>? = null

    init {
      pathChannel.trySend(initialPath)
    }

    override fun frames(): Flow<String> = frameChannel.receiveAsFlow()
    override suspend fun send(text: String): Boolean = !closed
    override fun paths(): Flow<PathKind> = pathChannel.receiveAsFlow()
    override fun endReason(): ConnectionError? = reason

    override suspend fun probe(withinMs: Long): Boolean {
      probeCalls += 1
      lastProbeMs = withinMs
      probeGate?.let { return it.await() }
      return !closed && reason == null && probeResult
    }

    override fun close() {
      closed = true
      pathChannel.close()
      frameChannel.close()
    }

    fun emitPath(kind: PathKind) {
      pathChannel.trySend(kind)
    }

    fun end(error: ConnectionError?) {
      reason = error
      close()
    }
  }

  private class FakeService(
    initialComputers: List<PairedComputer> = listOf(MAC),
  ) : PairingService {
    var list: List<PairedComputer> = initialComputers
    val outcomes = ArrayDeque<ConnectionError?>()
    val wires = ArrayList<FakeWire>()
    val presenceProbed = ArrayList<String>()
    var presenceAnswer: (PairedComputer) -> Presence? = { Presence.Online(PathKind.lan) }
    var connectDelayMs: Long = 0L
    var initialPath: PathKind = PathKind.relay
    var foregroundGate: CompletableDeferred<Unit>? = null
    var onEnterForeground: (() -> Unit)? = null
    var onProbeLiveForeground: (() -> Unit)? = null
    private val restoredFlow = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    var enterBackgroundCalls = 0
      private set
    var enterForegroundCalls = 0
      private set
    var probeLiveForegroundCalls = 0
      private set
    var resetNodeCalls = 0
      private set
    var closeCalls = 0
      private set
    var dialCount = 0
      private set
    var foregroundReady = true

    fun emitNetworkRestored() {
      restoredFlow.tryEmit(Unit)
    }

    override suspend fun computers(): List<PairedComputer> = list
    override fun computerName(link: String): String = list.firstOrNull()?.name ?: "Mac"
    override suspend fun pair(link: String): PairedComputer = MAC
    override suspend fun pair(nearby: NearbyComputer, code: String): PairedComputer = MAC
    override fun nearby(): Flow<List<NearbyComputer>> = emptyFlow()
    override suspend fun remove(id: String) { list = list.filter { it.id != id } }

    override suspend fun connect(computer: PairedComputer): PairedConnection {
      dialCount += 1
      if (connectDelayMs > 0L) delay(connectDelayMs)
      if (!foregroundReady) throw ConnectionError.Suspended
      val next = if (outcomes.isEmpty()) null else outcomes.removeFirst()
      if (next != null) throw next
      val wire = FakeWire(initialPath = initialPath)
      wires += wire
      return wire
    }

    override suspend fun presence(computer: PairedComputer): Presence? {
      presenceProbed += computer.id
      return presenceAnswer(computer)
    }

    override suspend fun diagnosis(computer: PairedComputer): ConnectionDiagnosis? =
      ConnectionDiagnosis(ConnectionDiagnosis.Stop.unanswered, "unanswered")

    override fun enterBackground() {
      enterBackgroundCalls += 1
    }

    override fun enterForeground() {
      enterForegroundCalls += 1
      onEnterForeground?.invoke()
    }

    override suspend fun enterForegroundSuspend() {
      enterForegroundCalls += 1
      foregroundGate?.await()
      onEnterForeground?.invoke()
      foregroundReady = true
    }

    override suspend fun probeLiveForeground() {
      probeLiveForegroundCalls += 1
      onProbeLiveForeground?.invoke()
    }

    override suspend fun resetNode() {
      resetNodeCalls += 1
    }

    override fun networkRestored(): Flow<Unit> = restoredFlow

    override fun close() {
      closeCalls += 1
    }
  }

  private fun TestScope.model(
    service: FakeService,
    pathDebounceMs: Long = PairingModel.PATH_DEBOUNCE_MS,
    refreshWaitMs: Long = PairingModel.REFRESH_WAIT_MS,
  ): PairingModel {
    var saved: String? = null
    return PairingModel(
      service = service,
      scope = backgroundScope,
      loadSelected = { saved },
      saveSelected = { saved = it },
      clock = { testScheduler.currentTime },
      pathDebounceMs = pathDebounceMs,
      refreshWaitMs = refreshWaitMs,
      log = {},
    )
  }

  @Test fun canAutoRedialMatchesPolicy() {
    assertTrue(PairLink.Idle.canAutoRedial)
    assertTrue(PairLink.Online(PathKind.lan).canAutoRedial)
    assertTrue(PairLink.Failed(ConnectionError.Offline).canAutoRedial)
    assertTrue(PairLink.Failed(ConnectionError.Other("no network")).canAutoRedial)
    assertTrue(PairLink.Failed(ConnectionError.Suspended).canAutoRedial)
    assertFalse(PairLink.Connecting.canAutoRedial)
    assertFalse(PairLink.Failed(ConnectionError.Revoked).canAutoRedial)
    assertFalse(PairLink.Failed(ConnectionError.Incompatible("old")).canAutoRedial)
  }

  /**
   * Regression: if Doze froze the process before background grace expired, `connection` stayed non-null into
   * foreground return and `dropNode()` ended the wire with `Suspended` while `front == true`. Previously this stuck
   * permanently in `PairLink.Idle` without redialing.
   */
  @Test fun foregroundSuspendedRedialsAutomaticallyInsteadOfStickingInIdle() = runTest {
    val service = FakeService()
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    assertEquals(1, service.dialCount)

    // Wire ends with Suspended while in front: must enter Connecting and redial automatically
    service.wires[0].end(ConnectionError.Suspended)
    runCurrent()
    assertEquals(PairLink.Connecting, pairing.link)

    advanceTimeBy(PairingModel.QUICK_REDIALS_MS[0] + 1)
    runCurrent()
    assertEquals(2, service.dialCount)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    assertNotNull(pairing.connection)
  }

  @Test fun foregroundSuspendedIsBoundedByQuickRedials() = runTest {
    val service = FakeService()
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)

    // Repeat Suspended beyond QUICK_REDIALS_MS so a permanently suspended service cannot spin forever
    repeat(PairingModel.QUICK_REDIALS_MS.size + 2) { service.outcomes.addLast(ConnectionError.Suspended) }
    service.wires[0].end(ConnectionError.Suspended)
    advanceTimeBy(30_000L)
    runCurrent()

    assertEquals(PairLink.Idle, pairing.link)
    assertEquals(1 + PairingModel.QUICK_REDIALS_MS.size, service.dialCount)
  }

  @Test fun backgroundDropDoesNotBurnQuickRedialsAndForegroundReturnKeepsReconnecting() = runTest {
    val service = FakeService()
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)

    // Go to background and lose the wire to a network/socket drop while away
    pairing.enterBackground()
    assertFalse(pairing.front)
    service.wires[0].end(ConnectionError.Other("no network"))
    runCurrent()
    assertEquals(PairLink.Idle, pairing.link)

    // Long absence: zero background redials burned, link stays Idle (never Offline)
    advanceTimeBy(60_000L)
    runCurrent()
    assertEquals(1, service.dialCount)
    assertEquals(PairLink.Idle, pairing.link)

    // Return to foreground with first dial missing: stays Connecting via quick redial instead of flashing Offline
    service.outcomes.addLast(ConnectionError.Offline)
    pairing.resumeFromForeground()
    runCurrent()
    assertEquals(2, service.dialCount)
    assertEquals(PairLink.Connecting, pairing.link)

    advanceTimeBy(PairingModel.QUICK_REDIALS_MS[0] + 1)
    runCurrent()
    assertEquals(3, service.dialCount)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
  }

  @Test fun resumeFromForegroundWaitsForEnterForegroundBeforeDialing() = runTest {
    val service = FakeService()
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    val firstWire = service.wires[0]

    // Simulate Doze: app went to background, wire is STILL non-null on return, and enterForegroundSuspend() tears down
    // the stale node (failing the live wire as Suspended) asynchronously before finishing
    pairing.enterBackground()
    val gate = CompletableDeferred<Unit>()
    service.foregroundGate = gate
    service.foregroundReady = false
    service.onEnterForeground = { firstWire.end(ConnectionError.Suspended) }

    pairing.resumeFromForeground()
    runCurrent()
    // Must not dial before enterForegroundSuspend() completes
    assertEquals(1, service.dialCount)

    // Complete enterForegroundSuspend(): drops old wire and rebuilds node -> redials cleanly without Suspended race
    gate.complete(Unit)
    advanceTimeBy(500L)
    runCurrent()
    assertEquals(2, service.dialCount)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    assertNotNull(pairing.connection)
    assertTrue(pairing.connection !== firstWire)
  }

  @Test fun resumeFromForegroundDoesNotRedialRevokedOrIncompatible() = runTest {
    val service = FakeService()
    service.outcomes.addLast(ConnectionError.Revoked)
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Failed(ConnectionError.Revoked), pairing.link)
    assertEquals(1, service.dialCount)

    pairing.enterBackground()
    pairing.resumeFromForeground()
    advanceTimeBy(5_000L)
    runCurrent()
    assertEquals(1, service.dialCount)
    assertEquals(PairLink.Failed(ConnectionError.Revoked), pairing.link)
  }

  @Test fun pullToRefreshOnAliveWireResyncsAndRefreshesPresence() = runTest {
    val service = FakeService(listOf(MAC, LINUX))
    val pairing = model(service)
    pairing.load()
    runCurrent()
    service.presenceProbed.clear()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    val wire = service.wires[0]

    var resynced = 0
    val ok = pairing.refresh(onAlive = { resynced += 1 })
    runCurrent()

    assertTrue(ok)
    assertEquals(1, resynced)
    assertEquals(1, wire.probeCalls)
    assertEquals(PairingModel.REFRESH_PROBE_MS, wire.lastProbeMs)
    assertEquals(0, service.resetNodeCalls)
    assertEquals(1, service.dialCount)
    assertTrue(LINUX.id in service.presenceProbed)
    assertEquals(Presence.Online(PathKind.lan), pairing.presence[LINUX.id])
  }

  @Test fun pullToRefreshOnDeadWireRecyclesNodeAndDialsImmediately() = runTest {
    val service = FakeService()
    val pairing = model(service)
    pairing.load()
    runCurrent()
    val stale = service.wires[0]
    stale.probeResult = false

    var resynced = 0
    val ok = pairing.refresh(onAlive = { resynced += 1 })
    runCurrent()

    assertTrue(ok)
    assertEquals(0, resynced)
    assertTrue(stale.closed)
    assertEquals(1, service.resetNodeCalls)
    assertEquals(2, service.dialCount)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    assertTrue(pairing.connection !== stale)
  }

  @Test fun pullToRefreshCancelsBackoffResetsNodeAndDialsImmediately() = runTest {
    val service = FakeService()
    service.outcomes.addLast(ConnectionError.Offline)
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Failed(ConnectionError.Offline), pairing.link)
    assertEquals(1, service.dialCount)

    // Quiet redial would normally wait FIRST_QUIET_REDIAL_MS (3s) / SLOW_REDIAL_MS (15s); refresh dials immediately
    val ok = pairing.refresh()
    runCurrent()

    assertTrue(ok)
    assertEquals(1, service.resetNodeCalls)
    assertEquals(2, service.dialCount)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
  }

  @Test fun pullToRefreshSpinnerIsBoundedWhenOffline() = runTest {
    val service = FakeService()
    service.outcomes.addLast(ConnectionError.Offline)
    val pairing = model(service, refreshWaitMs = 2_500L)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Failed(ConnectionError.Offline), pairing.link)

    // Slow 15s offline dial must NOT hold refresh() past refreshWaitMs
    service.connectDelayMs = 15_000L
    service.outcomes.addLast(ConnectionError.Offline)
    val start = testScheduler.currentTime
    val ok = pairing.refresh()
    val elapsed = testScheduler.currentTime - start

    assertFalse(ok)
    assertEquals(2_500L, elapsed)
    assertEquals(1, service.resetNodeCalls)
    assertEquals(2, service.dialCount)
  }

  @Test fun pullToRefreshPreservesNewerHealthyWireWhenSwappedDuringProbe() = runTest {
    val service = FakeService(listOf(MAC, LINUX))
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    val oldWire = service.wires[0]
    val gate = CompletableDeferred<Boolean>()
    oldWire.probeGate = gate

    var resynced = 0
    val refreshJob = async { pairing.refresh(onAlive = { resynced += 1 }) }
    runCurrent()
    assertEquals(1, oldWire.probeCalls)

    // A newer healthy wire replaces oldWire while the probe is still in flight
    pairing.connectSelected()
    runCurrent()
    assertEquals(2, service.dialCount)
    val newerWire = service.wires[1]
    assertTrue(pairing.connection === newerWire)

    // Stale probe finishes false: refresh must preserve newerWire without calling resetNode()
    gate.complete(false)
    val ok = refreshJob.await()
    runCurrent()

    assertTrue(ok)
    assertEquals(1, resynced)
    assertEquals(0, service.resetNodeCalls)
    assertEquals(2, service.dialCount)
    assertTrue(pairing.connection === newerWire)
    assertFalse(newerWire.closed)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
  }

  @Test fun networkRestoredWakesSlowRedialImmediately() = runTest {
    val service = FakeService()
    // Initial dial + FIRST_QUIET_REDIALS failures puts the model into SLOW_REDIAL_MS (15s) backoff
    repeat(1 + PairingModel.FIRST_QUIET_REDIALS) { service.outcomes.addLast(ConnectionError.Offline) }
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(1, service.dialCount)
    assertEquals(PairLink.Failed(ConnectionError.Offline), pairing.link)

    // Burn the two fast quiet redials so the next scheduled redial is SLOW_REDIAL_MS (15s)
    advanceTimeBy(PairingModel.FIRST_QUIET_REDIAL_MS * PairingModel.FIRST_QUIET_REDIALS + 100L)
    runCurrent()
    assertEquals(1 + PairingModel.FIRST_QUIET_REDIALS, service.dialCount)
    assertEquals(PairLink.Failed(ConnectionError.Offline), pairing.link)

    // Still waiting inside the 15s slow backoff
    advanceTimeBy(1_000L)
    runCurrent()
    assertEquals(1 + PairingModel.FIRST_QUIET_REDIALS, service.dialCount)

    // Network recovery wakes the backed-off redial immediately
    service.emitNetworkRestored()
    runCurrent()
    assertEquals(2 + PairingModel.FIRST_QUIET_REDIALS, service.dialCount)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    assertNotNull(pairing.connection)
  }

  @Test fun networkRestoredIgnoresRevokedAndIncompatible() = runTest {
    val revokedService = FakeService()
    revokedService.outcomes.addLast(ConnectionError.Revoked)
    val revokedPairing = model(revokedService)
    revokedPairing.load()
    runCurrent()
    assertEquals(PairLink.Failed(ConnectionError.Revoked), revokedPairing.link)
    assertEquals(1, revokedService.dialCount)

    revokedService.emitNetworkRestored()
    runCurrent()
    assertEquals(1, revokedService.dialCount)
    assertEquals(PairLink.Failed(ConnectionError.Revoked), revokedPairing.link)

    val incompatService = FakeService()
    incompatService.outcomes.addLast(ConnectionError.Incompatible("update app"))
    val incompatPairing = model(incompatService)
    incompatPairing.load()
    runCurrent()
    assertIs<PairLink.Failed>(incompatPairing.link)
    assertIs<ConnectionError.Incompatible>((incompatPairing.link as PairLink.Failed).error)
    assertEquals(1, incompatService.dialCount)

    incompatService.emitNetworkRestored()
    runCurrent()
    assertEquals(1, incompatService.dialCount)
    assertIs<ConnectionError.Incompatible>((incompatPairing.link as PairLink.Failed).error)
  }

  @Test fun resumeFromForegroundProbeOnlyPreservesHealthyWireAndRedialsWhenProbeFails() = runTest {
    val service = FakeService()
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    val healthyWire = service.wires[0]

    // Returning from an attention-held background trip probes without dropping a healthy wire
    pairing.resumeFromForeground(probeOnly = true)
    runCurrent()
    assertEquals(1, service.probeLiveForegroundCalls)
    assertEquals(0, service.enterForegroundCalls)
    assertEquals(1, service.dialCount)
    assertTrue(pairing.connection === healthyWire)
    assertFalse(healthyWire.closed)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)

    // When the foreground probe fails the dead wire, resumeFromForeground redials immediately
    service.onProbeLiveForeground = { healthyWire.end(ConnectionError.Offline) }
    pairing.resumeFromForeground(probeOnly = true)
    runCurrent()
    assertEquals(2, service.probeLiveForegroundCalls)
    assertEquals(0, service.enterForegroundCalls)
    assertEquals(2, service.dialCount)
    assertNotNull(pairing.connection)
    assertTrue(pairing.connection !== healthyWire)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
  }

  @Test fun pathFlapDebouncePublishesFirstImmediatelyAndSmoothsTransientJitter() = runTest {
    val service = FakeService().apply { initialPath = PathKind.direct }
    val pairing = model(service, pathDebounceMs = 1_500L)
    pairing.load()
    runCurrent()

    // First path publishes immediately with zero delay
    assertEquals(PairLink.Online(PathKind.direct), pairing.link)
    val wire = service.wires[0]

    // Rapid Direct <-> Relay jitter under 1.5s must not flicker the badge
    wire.emitPath(PathKind.relay)
    advanceTimeBy(600L)
    runCurrent()
    assertEquals(PairLink.Online(PathKind.direct), pairing.link)

    wire.emitPath(PathKind.direct)
    advanceTimeBy(1_200L)
    runCurrent()
    assertEquals(PairLink.Online(PathKind.direct), pairing.link)

    wire.emitPath(PathKind.relay)
    advanceTimeBy(1_000L)
    runCurrent()
    assertEquals(PairLink.Online(PathKind.direct), pairing.link)

    // Sustained path change commits once debounce elapses
    advanceTimeBy(500L)
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    assertEquals(Presence.Online(PathKind.relay), pairing.presence[MAC.id])
  }

  /**
   * 100-iteration randomized lifecycle chaos soak: mixes background/foreground transitions (including slow
   * enterForegroundSuspend dropping live wires with Suspended), transient drops in front and in background,
   * path flapping, pull-to-refresh on alive/dead/offline wires, and dial failures. Asserts zero stuck states.
   */
  @Test fun randomizedLifecycleChaosSoakHasZeroStuckStates() = runTest {
    val rng = Random(0xAC91A42L)
    val service = FakeService(listOf(MAC, LINUX))
    val pairing = model(service, pathDebounceMs = 500L, refreshWaitMs = 1_000L)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)

    val paths = PathKind.entries
    repeat(100) { step ->
      val action = rng.nextInt(8)
      when (action) {
        0 -> {
          // Background + drop while away -> assert no redial burned while backgrounded
          pairing.enterBackground()
          val dialsWhileAwayStart = service.dialCount
          val wire = pairing.connection as? FakeWire
          val drop = when (rng.nextInt(3)) {
            0 -> ConnectionError.Suspended
            1 -> ConnectionError.Offline
            else -> ConnectionError.Other("no network")
          }
          wire?.end(drop)
          advanceTimeBy(rng.nextLong(500L, 20_000L))
          runCurrent()
          assertEquals(dialsWhileAwayStart, service.dialCount, "iteration $step burned a dial while backgrounded")
        }
        1 -> {
          // Foreground return with slow enterForegroundSuspend that drops active wire as Suspended
          if (pairing.front) {
            pairing.enterBackground()
            advanceTimeBy(rng.nextLong(50L, 500L))
            runCurrent()
          }
          val gate = CompletableDeferred<Unit>()
          service.foregroundGate = gate
          service.foregroundReady = false
          val liveWire = pairing.connection as? FakeWire
          service.onEnterForeground = {
            if (rng.nextBoolean()) liveWire?.end(ConnectionError.Suspended)
          }
          pairing.resumeFromForeground()
          advanceTimeBy(rng.nextLong(10L, 200L))
          runCurrent()
          gate.complete(Unit)
          service.foregroundGate = null
          service.onEnterForeground = null
          advanceTimeBy(rng.nextLong(100L, 1_500L))
          runCurrent()
        }
        2 -> {
          // Foreground wire drop (Offline / Other / Suspended)
          if (!pairing.front) {
            pairing.resumeFromForeground()
            runCurrent()
          }
          val wire = pairing.connection as? FakeWire
          val err = when (rng.nextInt(3)) {
            0 -> ConnectionError.Offline
            1 -> ConnectionError.Suspended
            else -> ConnectionError.Other("engine stopped")
          }
          if (rng.nextBoolean()) service.outcomes.addLast(ConnectionError.Offline)
          wire?.end(err)
          advanceTimeBy(rng.nextLong(100L, 2_000L))
          runCurrent()
        }
        3 -> {
          // Rapid path flapping
          val wire = pairing.connection as? FakeWire
          if (wire != null) {
            repeat(3) {
              wire.emitPath(paths[rng.nextInt(paths.size)])
              advanceTimeBy(rng.nextLong(50L, 600L))
              runCurrent()
            }
          }
        }
        4 -> {
          // Pull-to-refresh in foreground (alive or dead wire, or offline)
          if (!pairing.front) {
            pairing.resumeFromForeground()
            runCurrent()
          }
          val wire = pairing.connection as? FakeWire
          if (wire != null) wire.probeResult = rng.nextBoolean()
          val job = backgroundScope.launch { pairing.refresh() }
          advanceTimeBy(rng.nextLong(200L, 1_500L))
          runCurrent()
          job.join()
        }
        5 -> {
          // Fast background -> foreground bounce before grace expires
          pairing.enterBackground()
          advanceTimeBy(rng.nextLong(50L, 1_000L))
          runCurrent()
          pairing.resumeFromForeground()
          advanceTimeBy(rng.nextLong(50L, 500L))
          runCurrent()
        }
        6 -> {
          // Transient dial failures followed by recovery in foreground
          if (!pairing.front) {
            pairing.resumeFromForeground()
            runCurrent()
          }
          repeat(rng.nextInt(1, 3)) {
            service.outcomes.addLast(if (rng.nextBoolean()) ConnectionError.Offline else ConnectionError.Suspended)
          }
          (pairing.connection as? FakeWire)?.end(ConnectionError.Offline)
          advanceTimeBy(rng.nextLong(300L, 4_000L))
          runCurrent()
        }
        7 -> {
          // Settled connection duration advance
          advanceTimeBy(PairingModel.SETTLED_MS + 100L)
          runCurrent()
        }
      }

      // Recovery invariant: once back in foreground with network healthy, model must ALWAYS converge to Online
      service.outcomes.clear()
      service.connectDelayMs = 0L
      service.foregroundGate = null
      service.onEnterForeground = null
      service.foregroundReady = true
      if (!pairing.front) pairing.resumeFromForeground()
      advanceTimeBy(PairingModel.SLOW_REDIAL_MS + PairingModel.PATH_DEBOUNCE_MS + 1_000L)
      runCurrent()

      assertIs<PairLink.Online>(pairing.link, "iteration $step (action $action) stuck in ${pairing.link}")
      assertNotNull(pairing.connection, "iteration $step (action $action) missing active connection")
      assertNull(pairing.connection?.endReason(), "iteration $step (action $action) holding ended connection")
    }
    advanceUntilIdle()
  }

  @Test fun refreshCheckingForcesFreshDialWhenProbePassesButAppResyncFails() = runTest {
    val service = FakeService()
    val pairing = model(service)
    pairing.load()
    runCurrent()
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
    val zombie = service.wires[0]
    assertEquals(1, service.dialCount)

    var checks = 0
    val ok = pairing.refreshChecking {
      checks += 1
      false
    }
    runCurrent()

    assertTrue(ok)
    assertEquals(1, checks)
    assertTrue(zombie.closed, "zombie wire whose app resync timed out must be closed")
    assertEquals(1, service.resetNodeCalls)
    assertEquals(2, service.dialCount)
    assertTrue(pairing.connection !== zombie)
    assertEquals(PairLink.Online(PathKind.relay), pairing.link)
  }

  private companion object {
    val MAC = PairedComputer(id = "mac-1", name = "Mac mini")
    val LINUX = PairedComputer(id = "linux-2", name = "Workstation")
  }
}
