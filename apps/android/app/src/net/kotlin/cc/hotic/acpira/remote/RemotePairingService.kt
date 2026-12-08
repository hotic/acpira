package cc.hotic.acpira.remote

import android.content.Context
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import cc.hotic.acpira.model.SidecarProtocol
import cc.hotic.acpira.sync.ConnectionDiagnosis
import cc.hotic.acpira.sync.ConnectionError
import cc.hotic.acpira.sync.NearbyComputer
import cc.hotic.acpira.sync.PairedComputer
import cc.hotic.acpira.sync.PairedConnection
import cc.hotic.acpira.sync.PairedRelay
import cc.hotic.acpira.sync.PairingError
import cc.hotic.acpira.sync.PairingService
import cc.hotic.acpira.sync.PathKind
import cc.hotic.acpira.sync.Presence
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.isActive
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.acpira_mobile.ComputerAddr
import uniffi.acpira_mobile.DeviceType
import uniffi.acpira_mobile.DialReport
import uniffi.acpira_mobile.DialStep
import uniffi.acpira_mobile.Link
import uniffi.acpira_mobile.Node
import uniffi.acpira_mobile.RelayChoice
import uniffi.acpira_mobile.RelayToken
import uniffi.acpira_mobile.decodeLink
import uniffi.acpira_mobile.generateKey
import uniffi.acpira_mobile.startNode
import java.io.File
import java.util.UUID
import java.util.concurrent.atomic.AtomicLong

/**
 * `PairingService` over acpira-mobile (apps/ios AcpiraRemote/RemotePairingService.swift): the identity key sealed by the
 * Keystore, the paired computers in the app's files, NSD for the computers nearby, and one iroh node shared by every
 * connection.
 *
 * Lifecycle: going to the background keeps every connection for [BACKGROUND_GRACE_MS], so a glance at another app comes
 * back to the same wire; past it the connections end as [ConnectionError.Suspended] and the node closes (Android may
 * freeze a backgrounded app's sockets, and an endpoint can come back silently dead). Coming back after that rebuilds the
 * node from the same key. A network change tells iroh at once and probes every live connection, ending the ones that
 * neither answer nor bring anything in; a network that drops away entirely ends them only once it stayed away
 */
class RemotePairingService(
  private val context: Context,
  private val keys: IdentityStore = KeystoreIdentityStore(context),
  private val relays: RelayChoice = RelayChoice.N0,
) : PairingService {
  private val store = ComputerStore(File(context.noBackupFilesDir, "remote"))
  /** Every field below is read and written under [lock] */
  private val lock = Mutex()
  private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
  private var list: List<PairedComputer> = store.load()
  private var node: Node? = null
  private var starting: Deferred<Node>? = null
  /** Rebuild the node on the way back from the background (it was in use before) */
  private var rebuild = false
  @Volatile private var background = false
  @Volatile private var closed = false
  /** Monotonic lifecycle transition counter so an older background launch never overwrites a newer return */
  private val lifecycleEpoch = AtomicLong(0L)
  /** Monotonic ms (elapsedRealtime) when the app entered background (0 while in front), read atomically on foreground return */
  private val backgroundTripSince = AtomicLong(0L)
  private var backgroundClose: Job? = null
  /** When the network last dropped away entirely (monotonic ms), while it stays away */
  private var offlineSince: Long? = null
  private val live = HashMap<String, RemoteConnection>()
  /** Where the last failed [connect] to each computer stopped, dropped by the next one that opens a wire */
  private val diagnoses = HashMap<String, ConnectionDiagnosis>()
  /** Computers being dialed now: the gateway keeps one connection per device, so a probe must never dial one of them */
  private val dialing = HashMap<String, Int>()
  /** In-flight presence probes per computer so an active [connect] cancels any colliding probe */
  private val presenceJobs = HashMap<String, MutableSet<Job>>()
  /** The path each computer was last reached on, for the probe deadline */
  private val lastPath = HashMap<String, PathKind>()
  @Volatile private var network: NetworkState? = null
  private val watchLock = Any()
  private var watch: NetworkWatch? = null
  private val restored = MutableSharedFlow<Unit>(extraBufferCapacity = 1)

  override fun networkRestored(): Flow<Unit> = restored.asSharedFlow()

  override suspend fun computers(): List<PairedComputer> = lock.withLock { list.sortedByDescending { it.pairedAt } }

  override fun computerName(link: String): String = try {
    decodeLink(link).name
  } catch (_: Exception) {
    throw PairingError.InvalidLink
  }

  override suspend fun pair(link: String): PairedComputer {
    val node = pairingNode()
    try {
      val p = node.pairLink(link, deviceName(), deviceType(), appVersion(), PAIR_MS.toULong())
      return keep(PairedComputer(id = p.id, name = p.name, relay = p.relay, relayTokens = kept(p.relayTokens), addrs = p.addrs))
    } catch (e: CancellationException) {
      throw e
    } catch (e: Exception) {
      val error = pairingError(e)
      if (error != PairingError.Unreachable || relays == RelayChoice.Off) throw error
      // No answer and no relay to carry it: the link names none, or this device never reached its own. Only a LAN
      // path was left
      val named = runCatching { decodeLink(link).relay }.getOrNull()
      if (named == null || !node.relayConnected()) throw PairingError.NoRelay
      throw error
    }
  }

  override suspend fun pair(nearby: NearbyComputer, code: String): PairedComputer {
    val node = pairingNode()
    try {
      val at = ComputerAddr(nearby.id, null, nearby.addrs)
      val p = node.pairCode(at, code, deviceName(), deviceType(), appVersion(), PAIR_MS.toULong())
      // The addresses the code exchange just reached it on go first: the likeliest to answer the first dial
      val addrs = nearby.addrs.filter { it in p.addrs } + p.addrs.filter { it !in nearby.addrs }
      return keep(PairedComputer(id = p.id, name = p.name, model = nearby.model, relay = p.relay, relayTokens = kept(p.relayTokens), addrs = addrs))
    } catch (e: CancellationException) {
      throw e
    } catch (e: Exception) {
      throw pairingError(e)
    }
  }

  override fun nearby(): Flow<List<NearbyComputer>> = NearbyBrowser.stream(context)

  override suspend fun remove(id: String) {
    val closing = lock.withLock {
      list = list.filter { it.id != id }
      runCatching { store.save(list) }
      live.values.filter { it.computerId == id }
    }
    closing.forEach { it.close() }
  }

  override suspend fun connect(computer: PairedComputer): PairedConnection {
    cancelPresence(computer.id)
    if (network?.satisfied == false) {
      lock.withLock { diagnoses[computer.id] = ConnectionDiagnosis(ConnectionDiagnosis.Stop.network, NO_NETWORK) }
      throw ConnectionError.Other(NO_NETWORK)
    }
    val node = try {
      liveNode()
    } catch (e: CancellationException) {
      throw e
    } catch (e: Exception) {
      // A fixed sentence: the node's own error may name the relay's address
      lock.withLock { diagnoses[computer.id] = ConnectionDiagnosis(ConnectionDiagnosis.Stop.unanswered, NODE_DOWN) }
      throw connectionError(e)
    }
    // The stored entry carries the addresses later links reported; the caller's copy may be older
    val (known, within, colliding) = lock.withLock {
      dialing[computer.id] = (dialing[computer.id] ?: 0) + 1
      val jobs = presenceJobs.remove(computer.id)?.toList().orEmpty()
      Triple(list.firstOrNull { it.id == computer.id } ?: computer, probeMs(computer.id), jobs)
    }
    colliding.forEach { it.cancel() }
    val link: Link = try {
      node.connect(addr(known), SidecarProtocol.VERSION.toLong(), within.toULong())
    } catch (e: CancellationException) {
      throw e
    } catch (e: Exception) {
      // The short LAN deadline was a guess: this Wi-Fi may not be the computer's, so the next dial waits for the relay
      val failed = connectionError(e)
      val report = runCatching { node.dialReport(known.id) }.getOrNull()
      lock.withLock {
        if (within < RELAY_PROBE_MS) lastPath.remove(computer.id)
        val told = diagnose(failed, report, viaRelay = within >= RELAY_PROBE_MS)
        if (told != null) diagnoses[computer.id] = told else diagnoses.remove(computer.id)
      }
      throw failed
    } finally {
      withContext(NonCancellable) {
        lock.withLock { dialing[computer.id] = ((dialing[computer.id] ?: 1) - 1).coerceAtLeast(0) }
      }
    }
    val id = computer.id
    val key = UUID.randomUUID().toString()
    val hooks = RemoteConnection.Hooks(
      path = { kind -> scope.launch { lock.withLock { lastPath[id] = kind } } },
      addresses = { relay, tokens, addrs -> scope.launch { moved(id, relay, tokens, addrs) } },
      ended = { scope.launch { lock.withLock { live.remove(key) } } },
    )
    val connection = RemoteConnection(link, id, scope, hooks)
    val version = link.welcome().version.ifEmpty { null }
    lock.withLock {
      diagnoses.remove(id)
      live[key] = connection
      if (known.name != connection.computerName || known.version != version) {
        list = list.map { if (it.id == id) it.copy(name = connection.computerName, version = version) else it }
        runCatching { store.save(list) }
      }
    }
    return connection
  }

  override suspend fun diagnosis(computer: PairedComputer): ConnectionDiagnosis? = lock.withLock { diagnoses[computer.id] }

  /**
   * A live connection answers for its computer; otherwise a link is dialed and greeted within the probe deadline and
   * closed again. The gateway starts no engine for it: that waits for a hello, which a probe never sends
   */
  override suspend fun presence(computer: PairedComputer): Presence? {
    val (wire, busy, known) = lock.withLock {
      Triple(
        live.values.firstOrNull { it.computerId == computer.id },
        (dialing[computer.id] ?: 0) > 0,
        list.firstOrNull { it.id == computer.id } ?: computer,
      )
    }
    if (wire != null) return wire.path?.let { Presence.Online(it) }
    // Its own dial will tell; a probe now would replace that connection on the gateway
    if (busy) return null
    if (network?.satisfied == false) return Presence.Offline
    val node = runCatching { liveNode() }.getOrNull() ?: return null
    // Re-check live/dialing after liveNode() in case a wire or dial started while the node was coming up
    var probeJob: Deferred<Presence?>? = null
    return try {
      val (wireAfter, job) = lock.withLock {
        val active = live.values.firstOrNull { it.computerId == computer.id }
        if (active != null) return@withLock active to null
        if ((dialing[computer.id] ?: 0) > 0 || network?.satisfied == false) return@withLock null to null
        val latest = list.firstOrNull { it.id == computer.id } ?: known
        val deadline = probeMs(computer.id)
        val started = scope.async {
          val link = node.connect(addr(latest), SidecarProtocol.VERSION.toLong(), deadline.toULong())
          try {
            // iroh names the selected path right after the handshake
            val path = link.path() ?: withTimeoutOrNull(PATH_WAIT_MS) { link.nextPath() }
            val kind = path?.let(::pathKind) ?: lock.withLock { lastPath[computer.id] } ?: PathKind.relay
            lock.withLock { lastPath[computer.id] = kind }
            Presence.Online(kind)
          } finally {
            link.end()
          }
        }
        presenceJobs.getOrPut(computer.id) { HashSet() }.add(started)
        null to started
      }
      if (wireAfter != null) return wireAfter.path?.let { Presence.Online(it) }
      if (job == null) return if (network?.satisfied == false) Presence.Offline else null
      probeJob = job
      job.await()
    } catch (e: CancellationException) {
      // Cancelled by a concurrent connect() for this computer rather than the caller's scope
      if (currentCoroutineContext().isActive) return null
      throw e
    } catch (e: Exception) {
      when (connectionError(e)) {
        ConnectionError.Offline -> Presence.Offline
        ConnectionError.Revoked -> Presence.Revoked
        else -> null
      }
    } finally {
      probeJob?.let { job ->
        job.cancel()
        withContext(NonCancellable) {
          lock.withLock {
            presenceJobs[computer.id]?.let { set ->
              set.remove(job)
              if (set.isEmpty()) presenceJobs.remove(computer.id)
            }
          }
        }
      }
    }
  }

  private suspend fun cancelPresence(computerId: String) {
    val jobs = lock.withLock { presenceJobs.remove(computerId)?.toList().orEmpty() }
    jobs.forEach { it.cancel() }
  }

  // Lifecycle

  /** After the grace, unless the app came back meanwhile, every connection ends and the node closes */
  override fun enterBackground() {
    val trip = lifecycleEpoch.incrementAndGet()
    val since = monotonicMs()
    background = true
    backgroundTripSince.set(since)
    scope.launch {
      lock.withLock {
        if (lifecycleEpoch.get() != trip) return@withLock
        backgroundClose?.cancel()
        backgroundClose = scope.launch {
          delay(BACKGROUND_GRACE_MS)
          val still = lock.withLock { background && lifecycleEpoch.get() == trip }
          if (still) dropNode(rebuildLater = true)
        }
      }
    }
  }

  /**
   * Within [BACKGROUND_GRACE_MS] the node and its connections stay up: iroh hears the network may have moved and every
   * connection gets a fast probe ([FOREGROUND_PROBE_MS]), recycling the stale node on failure. Past the grace (or when
   * the node is gone), a fresh node from the same key starts without blocking on the old endpoint's shutdown
   */
  override fun enterForeground() {
    background = false
    scope.launch { enterForegroundSuspend() }
  }

  override suspend fun enterForegroundSuspend() {
    lifecycleEpoch.incrementAndGet()
    background = false
    val since = backgroundTripSince.getAndSet(0L)
    val n = lock.withLock {
      backgroundClose?.cancel()
      backgroundClose = null
      node
    }
    // Never left: Android starts the activity (a foreground notice) on launch too, while the first dial may be
    // starting the node; dropping it here cancelled that dial
    if (since == 0L) return
    val awayMs = monotonicMs() - since
    if (n != null && awayMs < BACKGROUND_GRACE_MS) {
      n.networkChanged()
      probeLive(FOREGROUND_PROBE_MS, recycleOnFailure = true, expectedNode = n)
      return
    }
    val wanted = lock.withLock {
      // Preserve the LAN hint when still on a local network (Wi-Fi / Ethernet); drop it otherwise so the next dial
      // waits for the relay instead of spending the LAN deadline on a cellular link
      if (network?.local != true) lastPath.entries.removeAll { it.value == PathKind.lan }
      rebuild || n != null
    }
    dropNode(rebuildLater = false)
    if (wanted) runCatching { liveNode() }
  }

  override suspend fun probeLiveForeground() {
    val n = lock.withLock { node } ?: return
    n.networkChanged()
    probeLive(FOREGROUND_PROBE_MS, recycleOnFailure = true, expectedNode = n)
  }

  override suspend fun resetNode() {
    dropNode(rebuildLater = false, reason = ConnectionError.Offline)
  }

  override fun close() {
    closed = true
    val w = synchronized(watchLock) { watch.also { watch = null } }
    w?.stop()
    scope.cancel()
    // Detach and shut down the node and any remaining wires off the cancelled scope
    CoroutineScope(Dispatchers.IO).launch {
      val (closing, n) = lock.withLock {
        val closing = live.values.toList()
        live.clear()
        presenceJobs.values.forEach { set -> set.forEach { it.cancel() } }
        presenceJobs.clear()
        starting?.cancel()
        starting = null
        val n = node
        node = null
        closing to n
      }
      closing.forEach { it.close() }
      if (n != null) runCatching { n.shutdown() }
    }
  }

  /**
   * The deadline a connect or a probe gets: an answer on the LAN comes within milliseconds, so 3 s without one means
   * gone; anything else may be a relay or a punched hole still settling. Called under [lock]
   */
  private fun probeMs(id: String): Long =
    if (lastPath[id] == PathKind.lan && network?.local != false) LAN_PROBE_MS else RELAY_PROBE_MS

  // Internals

  private suspend fun dropNode(rebuildLater: Boolean, reason: ConnectionError = ConnectionError.Suspended) {
    val (closing, n) = lock.withLock {
      val closing = live.values.toList()
      live.clear()
      starting?.cancel()
      starting = null
      val n = node
      if (n != null) {
        node = null
        rebuild = rebuildLater
      }
      closing to n
    }
    // Detach before failing wires and shut down fire-and-forget so foreground return never blocks 3s on dead sockets
    if (n != null) scope.launch { runCatching { n.shutdown() } }
    closing.forEach { it.fail(reason) }
  }

  private suspend fun pairingNode(): Node = try {
    liveNode()
  } catch (e: CancellationException) {
    throw e
  } catch (e: Exception) {
    throw PairingError.Other(e.message ?: e.toString())
  }

  private suspend fun liveNode(): Node {
    if (background || closed) throw ConnectionError.Suspended
    val task = lock.withLock {
      watchSystem()
      node?.let { return it }
      starting ?: scope.async {
        val key = identityKey()
        startNode(key, relays)
      }.also { starting = it }
    }
    val n = try {
      task.await()
    } catch (e: CancellationException) {
      // The start was cancelled under this caller (the app went to the background): a suspended dial, not a silent end
      if (currentCoroutineContext().isActive) throw ConnectionError.Suspended
      throw e
    } catch (e: Exception) {
      lock.withLock { if (starting === task) starting = null }
      throw e
    }
    // Sent to the background or closed while it started
    if (background || closed) {
      lock.withLock { if (starting === task) starting = null }
      CoroutineScope(Dispatchers.IO).launch { runCatching { n.shutdown() } }
      throw ConnectionError.Suspended
    }
    return lock.withLock {
      if (starting === task) starting = null
      node ?: n.also { node = it }
    }
  }

  private fun identityKey(): ByteArray {
    keys.load()?.takeIf { it.size == 32 }?.let { return it }
    val key = generateKey()
    keys.save(key)
    return key
  }

  private suspend fun keep(computer: PairedComputer): PairedComputer = lock.withLock {
    list = list.filter { it.id != computer.id } + computer
    try {
      store.save(list)
    } catch (e: Exception) {
      throw PairingError.Other(e.message ?: e.toString())
    }
    computer
  }

  private suspend fun moved(id: String, relay: String?, relayTokens: List<RelayToken>, addrs: List<String>) = lock.withLock {
    val nextTokens = kept(relayTokens)
    val nextRelay = relay?.takeIf { it.isNotEmpty() }
    var changed = false
    // The whole set of tokens each time: a relay the computer dropped leaves with it
    list = list.map { cur ->
      if (cur.id != id) return@map cur
      val updated = cur.copy(
        relay = nextRelay ?: cur.relay,
        relayTokens = nextTokens,
        addrs = addrs.ifEmpty { cur.addrs },
      )
      if (updated != cur) changed = true
      updated
    }
    if (changed) runCatching { store.save(list) }
  }

  /** The default network's changes; started with the first node */
  private fun watchSystem() {
    synchronized(watchLock) {
      if (closed || watch != null) return
      watch = NetworkWatch(context) { state -> scope.launch { networkChanged(state) } }
    }
  }

  private suspend fun networkChanged(state: NetworkState) {
    val before = network
    network = state
    // The first report is the network as it is, not a change
    if (before == null || before == state) return
    val n = lock.withLock { node }
    n?.networkChanged()
    if (!state.satisfied) {
      val since = monotonicMs()
      lock.withLock { if (offlineSince == null) offlineSince = since }
      scope.launch {
        delay(OFFLINE_GRACE_MS)
        stayedOffline(since)
      }
      return
    }
    lock.withLock {
      offlineSince = null
      // The LAN a computer was reached on may not be this one: the next dial waits for the relay
      lastPath.entries.removeAll { it.value == PathKind.lan }
    }
    if (!before.satisfied) restored.tryEmit(Unit)
    probeLive(NETWORK_PROBE_MS, recycleOnFailure = true, expectedNode = n)
  }

  /** The network dropped away at [since] and has not come back: the connections end, and the screens say so */
  private suspend fun stayedOffline(since: Long) {
    val closing = lock.withLock {
      val at = offlineSince
      if (at == null || at > since || network?.satisfied != false) return
      live.values.toList()
    }
    closing.forEach { it.fail(ConnectionError.Other(NO_NETWORK)) }
  }

  /**
   * Every connection asked whether it still carries anything within [withinMs]; silent ones end as offline and only
   * recycle [expectedNode] when no healthy wire remains on it
   */
  private suspend fun probeLive(withinMs: Long, recycleOnFailure: Boolean = false, expectedNode: Node? = null) {
    val (entries, probedNode) = lock.withLock { live.entries.map { it.key to it.value } to (expectedNode ?: node) }
    if (entries.isEmpty()) return
    val failed = coroutineScope {
      entries.map { (key, conn) ->
        async { if (conn.alive(withinMs)) null else (key to conn) }
      }.awaitAll().filterNotNull()
    }
    if (failed.isEmpty()) return
    val (toFail, detached) = lock.withLock {
      val stale = ArrayList<RemoteConnection>(failed.size)
      for ((key, conn) in failed) {
        if (live[key] === conn) {
          live.remove(key)
          stale.add(conn)
        }
      }
      if (stale.isEmpty()) return
      val recycle = if (recycleOnFailure && probedNode != null && node === probedNode && live.isEmpty()) {
        node = null
        starting?.cancel()
        starting = null
        probedNode
      } else {
        null
      }
      stale to recycle
    }
    if (detached != null) scope.launch { runCatching { detached.shutdown() } }
    toFail.forEach { it.fail(ConnectionError.Offline) }
  }

  /** Monotonic milliseconds including deep sleep */
  private fun monotonicMs(): Long = SystemClock.elapsedRealtime()

  private fun addr(c: PairedComputer) = ComputerAddr(c.id, c.relay, c.addrs, c.relayTokens.map { RelayToken(it.url, it.token) })

  /** The computer's own relays as the store keeps them */
  private fun kept(tokens: List<RelayToken>) = tokens.map { PairedRelay(it.url, it.token) }

  /** The name the computer's device list shows: the one set in the system's settings, else the model */
  private fun deviceName(): String =
    runCatching { Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME) }.getOrNull()?.takeIf { it.isNotBlank() }
      ?: Build.MODEL

  private fun deviceType(): DeviceType =
    if (context.resources.configuration.smallestScreenWidthDp >= TABLET_DP) DeviceType.TABLET else DeviceType.PHONE

  private fun appVersion(): String = runCatching {
    context.packageManager.getPackageInfo(context.packageName, 0).versionName
  }.getOrNull() ?: "0"

  companion object {
    /**
     * A failed dial as the failure page tells it: the report says how far it got. A relay that is down only explains an
     * unanswered dial that waited for it ([viaRelay]): a node's relay comes up a moment after the node, and the short
     * LAN probe ends before it
     */
    internal fun diagnose(error: ConnectionError, report: DialReport?, viaRelay: Boolean): ConnectionDiagnosis? {
      if (error == ConnectionError.Revoked || error == ConnectionError.Suspended) return null
      if (report == null) return ConnectionDiagnosis(ConnectionDiagnosis.Stop.unanswered, error.message ?: error.toString())
      val theirs = report.protocol
      val stop = if (error is ConnectionError.Incompatible) {
        when {
          theirs == null -> ConnectionDiagnosis.Stop.incompatible
          theirs > SidecarProtocol.VERSION.toLong() -> ConnectionDiagnosis.Stop.appOlder
          else -> ConnectionDiagnosis.Stop.computerOlder
        }
      } else {
        when (report.step) {
          DialStep.DIAL -> if (viaRelay && report.relayConnected == false) ConnectionDiagnosis.Stop.relay else ConnectionDiagnosis.Stop.unanswered
          DialStep.GREETING -> ConnectionDiagnosis.Stop.notReady
        }
      }
      return ConnectionDiagnosis(
        stop, report.detail, relayConnected = report.relayConnected, tookMs = report.tookMs.toLong(),
        computerVersion = report.version?.ifEmpty { null }, computerProtocol = theirs,
      )
    }

    /** What a dial reports when this device's node did not start */
    const val NODE_DOWN = "this device's node did not start"
    /** What a connection reports while the device has no network at all */
    const val NO_NETWORK = "no network"
    const val BACKGROUND_GRACE_MS = 20_000L
    /** Fast probe deadline when returning within [BACKGROUND_GRACE_MS] */
    const val FOREGROUND_PROBE_MS = 1_500L
    /** Probe deadline after a network switch */
    const val NETWORK_PROBE_MS = 4_000L
    /** A network that dropped away entirely may stay away this long before the connections end */
    const val OFFLINE_GRACE_MS = 10_000L
    const val LAN_PROBE_MS = 3_000L
    /** The dial deadline once the network moved: the way through the relay takes longer than a LAN answer */
    const val RELAY_PROBE_MS = 15_000L
    const val PAIR_MS = 20_000L
    const val PATH_WAIT_MS = 1_000L
    const val TABLET_DP = 600
  }
}
