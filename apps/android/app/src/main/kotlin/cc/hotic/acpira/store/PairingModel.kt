package cc.hotic.acpira.store

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.sync.ConnectionDiagnosis
import cc.hotic.acpira.sync.ConnectionError
import cc.hotic.acpira.sync.PairedComputer
import cc.hotic.acpira.sync.PairedConnection
import cc.hotic.acpira.sync.PairingService
import cc.hotic.acpira.sync.PathKind
import cc.hotic.acpira.sync.Presence
import cc.hotic.acpira.sync.isPairingLink
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** The followed computer's wire */
sealed interface PairLink {
  data object Idle : PairLink
  data object Connecting : PairLink
  data class Online(val path: PathKind) : PairLink
  data class Failed(val error: ConnectionError) : PairLink

  /** Whether returning to the foreground should automatically dial again */
  val canAutoRedial: Boolean
    get() = when (this) {
      Connecting -> false
      is Failed -> error !is ConnectionError.Revoked && error !is ConnectionError.Incompatible
      Idle, is Online -> true
    }
}

/**
 * The phone's paired computers as the screens see them (apps/ios Pairing/PairingModel.swift): the list, the one the
 * session list follows, every computer's state, and the add-computer sheet. Everything goes through [PairingService];
 * the followed computer's wire goes to the app through [onConnection], and its end comes back with [connectionEnded].
 * Compose state, read and written on the main thread
 */
class PairingModel internal constructor(
  val service: PairingService,
  private val scope: CoroutineScope,
  private val loadSelected: () -> String?,
  private val saveSelected: (String?) -> Unit,
  private val clock: () -> Long = { System.nanoTime() / 1_000_000 },
  private val pathDebounceMs: Long = PATH_DEBOUNCE_MS,
  private val refreshWaitMs: Long = REFRESH_WAIT_MS,
  private val log: (String) -> Unit = { msg -> runCatching { android.util.Log.i(TAG, msg) } },
) {
  constructor(service: PairingService, context: Context, scope: CoroutineScope) : this(
    service = service,
    scope = scope,
    loadSelected = { context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).getString(SELECTED, null) },
    saveSelected = { id -> context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE).edit().putString(SELECTED, id).apply() },
  )
  /** Paired computers, most recently paired first */
  var computers by mutableStateOf<List<PairedComputer>>(emptyList())
    private set
  /** The service answered once */
  var loaded by mutableStateOf(false)
    private set
  /** What a probe (or the followed computer's live wire) last said about each computer */
  val presence = mutableStateMapOf<String, Presence>()
  var link by mutableStateOf<PairLink>(PairLink.Idle)
    private set
  /** Where the followed computer's last dial stopped, while its failure shows */
  var diagnosis by mutableStateOf<ConnectionDiagnosis?>(null)
    private set
  /** The followed computer, kept across launches */
  private var selectedId by mutableStateOf<String?>(null)
  /** The add-computer sheet over the list */
  var addOpen by mutableStateOf(false)
  /** A computer the sheet lists as nearby whatever NSD finds (debug builds' `nearby` launch extra) */
  var pinnedNearby: cc.hotic.acpira.sync.NearbyComputer? = null
  /** The first-run flow is up and pairs in place: the add sheet stays down meanwhile */
  var onboarding by mutableStateOf(false)
  /** An `acpira://pair/…` link waiting for confirmation in the sheet */
  var pendingLink by mutableStateOf<String?>(null)

  /** The followed computer's open wire */
  var connection: PairedConnection? = null
    private set
  var onConnection: ((PairedComputer, PairedConnection) -> Unit)? = null
  private var dialing: Job? = null
  private var watching: Job? = null
  /** Debounces subsequent path changes on a live wire so brief Direct<->Relay blips never flicker the badge */
  private var pathDebounce: Job? = null
  /** The next dial after a wire that ended on its own */
  private var redial: Job? = null
  /** Awaits the service's foreground return before deciding whether to redial */
  private var resumeJob: Job? = null
  /** Collects network restoration signals from the service to wake backed-off redials */
  private var networkWatch: Job? = null
  /** Wires in a row that failed or ended before they settled */
  private var failures = 0
  /** Dialing again after a wire that was up got lost, as opposed to a computer that never answered */
  private var reconnecting = false
  /** The app is in front (MainActivity): background drops stay idle until return instead of burning quick redials */
  var front: Boolean = true
  /** When the current wire came up (monotonic ms) */
  private var wiredAt: Long? = null

  init {
    selectedId = loadSelected()
  }

  /** The computer the session list follows: the chosen one, else the most recently paired */
  val selected: PairedComputer? get() = computers.firstOrNull { it.id == selectedId } ?: computers.firstOrNull()

  /** Reads the paired computers, dials the followed one and probes the rest */
  fun load() {
    if (networkWatch == null) {
      networkWatch = scope.launch {
        service.networkRestored().collect {
          if (front && loaded && connection == null && selected != null && resumeJob?.isActive != true && link.canAutoRedial) {
            redial?.cancel()
            redial = null
            connectSelected(resuming = reconnecting)
          }
        }
      }
    }
    scope.launch {
      computers = service.computers()
      loaded = true
      if (front) {
        connectSelected()
        refreshPresence()
      }
    }
  }

  /** Releases every background job, open wire, and the underlying pairing service */
  fun close() {
    front = false
    networkWatch?.cancel()
    networkWatch = null
    resumeJob?.cancel()
    resumeJob = null
    redial?.cancel()
    redial = null
    dialing?.cancel()
    dialing = null
    watching?.cancel()
    watching = null
    pathDebounce?.cancel()
    pathDebounce = null
    connection?.close()
    connection = null
    service.close()
  }

  /**
   * Every computer's state, probed side by side; the followed one keeps its live wire's word. It is not probed while its
   * own dial or wire is up: the gateway keeps one connection per device, so a probe after the dial replaced the wire
   */
  suspend fun refreshPresence() {
    val probing = computers.filter { !(it.id == selected?.id && wired) }
    val probed = probing.map { c -> scope.async { c.id to runCatching { service.presence(c) }.getOrNull() } }.awaitAll()
    for ((id, state) in probed) {
      if (state == null) continue
      if (id == selected?.id && link != PairLink.Idle && link != PairLink.Connecting) continue
      presence[id] = state
    }
  }

  /** The followed computer is being dialed or its wire is up */
  val wired: Boolean get() = link is PairLink.Connecting || link is PairLink.Online

  /** Follows another computer */
  fun select(id: String) {
    if (id == selected?.id || computers.none { it.id == id }) return
    selectedId = id
    saveSelected(id)
    connectSelected()
  }

  /** The app moved to the background: stop burning redials while away and start the service's grace */
  fun enterBackground() {
    front = false
    resumeJob?.cancel()
    resumeJob = null
    redial?.cancel()
    redial = null
    // A waiting quick-redial timer with no active dial or wire must clear Connecting so returning redials immediately
    if (connection == null && dialing?.isActive != true && link is PairLink.Connecting) {
      link = PairLink.Idle
    }
    service.enterBackground()
  }

  /**
   * The app returned to the foreground: waits for the service's foreground rebuild/probe handoff before deciding
   * whether to dial so onStart() never races enterForeground()'s node teardown. When [probeOnly] is true (returning
   * after an attention-service held background trip), fast-probes live wires without triggering a full node drop
   */
  fun resumeFromForeground(probeOnly: Boolean = false) {
    front = true
    resumeJob?.cancel()
    resumeJob = scope.launch {
      if (probeOnly) service.probeLiveForeground() else service.enterForegroundSuspend()
      if (!front || !loaded) return@launch
      val current = connection
      val dead = current == null || current.endReason() != null
      if (dead && selected != null && link.canAutoRedial) {
        if (current != null) {
          // The wire was already failed inside enterForegroundSuspend() before its callback reached connectionEnded():
          // preserve `reconnecting` so a first dial miss stays Connecting instead of flashing Offline
          wiredAt?.let { up ->
            reconnecting = true
            if (clock() - up >= SETTLED_MS) failures = 0
          }
          watching?.cancel()
          watching = null
          pathDebounce?.cancel()
          pathDebounce = null
          connection = null
          wiredAt = null
        }
        connectSelected(resuming = true)
      }
    }
  }

  /**
   * User-triggered pull-to-refresh:
   * - Connected wire: fast probe ([REFRESH_PROBE_MS]), then application-layer verification via [checkAlive] (e.g.
   *   `model.resyncSessions()`). If transport probing passes but the application protocol fails to answer, recycles the
   *   node and dials immediately instead of stranding the user on a zombie wire.
   * - Connecting / failed / idle: cancels any redial backoff, recycles the node and dials immediately.
   * Bounded so the refresh spinner never hangs indefinitely when offline
   */
  suspend fun refreshChecking(checkAlive: suspend () -> Boolean): Boolean {
    val computer = selected ?: return false
    val wire = connection
    if (wire != null) {
      val alive = try {
        withTimeoutOrNull(REFRESH_PROBE_MS) { wire.probe(REFRESH_PROBE_MS) } ?: false
      } catch (e: CancellationException) {
        throw e
      } catch (_: Exception) {
        false
      }
      if (selected?.id != computer.id) return false
      if (alive && connection === wire) {
        val healthy = checkAlive()
        if (selected?.id != computer.id) return false
        if (healthy || connection !== wire) {
          scope.launch { refreshPresence() }
          return true
        }
      }
      // A newer healthy wire already took over while the probe was in flight: preserve it instead of resetting the node
      val current = connection
      if (current != null && current !== wire && current.endReason() == null) {
        val healthy = checkAlive()
        if (selected?.id != computer.id) return false
        if (healthy || connection !== current) {
          scope.launch { refreshPresence() }
          return true
        }
      }
      val stale = connection
      if (stale != null && (stale === wire || stale === current)) {
        wiredAt?.let { up ->
          reconnecting = true
          if (clock() - up >= SETTLED_MS) failures = 0
        }
        watching?.cancel()
        watching = null
        pathDebounce?.cancel()
        pathDebounce = null
        connection = null
        wiredAt = null
        stale.close()
      }
    }
    redial?.cancel()
    redial = null
    dialing?.cancel()
    dialing = null
    watching?.cancel()
    watching = null
    pathDebounce?.cancel()
    pathDebounce = null
    diagnosis = null
    link = PairLink.Connecting
    withTimeoutOrNull(REFRESH_RESET_MS) {
      try {
        service.resetNode()
      } catch (e: CancellationException) {
        throw e
      } catch (_: Exception) {
      }
    }
    if (selected?.id != computer.id) return false
    if (!front) {
      link = PairLink.Idle
      return false
    }
    failures = 0
    dial(quiet = false)
    withTimeoutOrNull(refreshWaitMs) { dialing?.join() }
    return connection != null
  }

  suspend fun refresh(onAlive: () -> Unit = {}): Boolean = refreshChecking {
    onAlive()
    true
  }

  /** Cancels any backoff, recycles the node and dials immediately (used by the offline page's Retry action) */
  fun forceReconnect() {
    scope.launch { refresh() }
  }

  /**
   * Dials the followed computer, dropping any wire to the previous one. [resuming]: back from the background, where a
   * wire was up, so a dial that fails now gets the quick dials of a lost wire rather than the offline page
   */
  fun connectSelected(resuming: Boolean = false) {
    failures = 0
    if (!resuming) reconnecting = false
    // Another computer's, or a tap on Retry: the dial about to run tells anew
    diagnosis = null
    dial(quiet = false)
  }

  /** quiet: keep the offline page up while it dials (the slow redial), so a computer still away changes nothing */
  private fun dial(quiet: Boolean) {
    redial?.cancel()
    redial = null
    dialing?.cancel()
    watching?.cancel()
    pathDebounce?.cancel()
    pathDebounce = null
    connection?.close()
    connection = null
    // The up time was the closed wire's: a switch to another computer whose first dial fails is a computer that did
    // not answer, not a lost wire
    wiredAt = null
    val computer = selected ?: run {
      link = PairLink.Idle
      return
    }
    if (!quiet) link = PairLink.Connecting
    log("dialing ${computer.id.take(10)} (quiet $quiet)")
    dialing = scope.launch {
      try {
        val wire = service.connect(computer)
        // The service may have learned the computer's name or version from the greeting
        val updated = service.computers()
        if (selected?.id != computer.id) {
          wire.close()
          return@launch
        }
        computers = updated
        diagnosis = null
        connection = wire
        wiredAt = clock()
        onConnection?.invoke(computer, wire)
        watch(wire, computer)
      } catch (e: CancellationException) {
        throw e
      } catch (e: Exception) {
        val stopped = service.diagnosis(computer)
        if (selected?.id != computer.id) return@launch
        diagnosis = stopped
        ended(e as? ConnectionError ?: ConnectionError.Other(e.message ?: e.toString()), computer.id)
      }
    }
  }

  /** The wire's path as it changes (first immediate, subsequent changes debounced); the flow ends with the connection */
  private fun watch(wire: PairedConnection, computer: PairedComputer) {
    watching = scope.launch {
      var published: PathKind? = null
      wire.paths().collect { path ->
        if (selected?.id != computer.id || connection !== wire) return@collect
        pathDebounce?.cancel()
        pathDebounce = null
        if (published == null || pathDebounceMs <= 0L) {
          published = path
          link = PairLink.Online(path)
          presence[computer.id] = Presence.Online(path)
        } else if (path != published) {
          pathDebounce = scope.launch {
            delay(pathDebounceMs)
            if (selected?.id != computer.id || connection !== wire) return@launch
            published = path
            link = PairLink.Online(path)
            presence[computer.id] = Presence.Online(path)
          }
        }
      }
      // Only the current wire: an exiting watcher from a superseded wire must not cancel the new wire's path debounce.
      if (selected?.id != computer.id || connection !== wire) return@launch
      pathDebounce?.cancel()
      pathDebounce = null
      // The paths can end before the frames report why (a background close is not the computer going offline)
      ended(wire.endReason() ?: ConnectionError.Offline, computer.id)
    }
  }

  /**
   * The app model reports how the followed computer's wire ended. Only the current wire counts: a wire closed by a
   * switch or a new pairing ends after the next one is dialed
   */
  fun connectionEnded(error: ConnectionError, wire: PairedConnection) {
    val id = selected?.id ?: return
    if (connection !== wire) return
    watching?.cancel()
    pathDebounce?.cancel()
    pathDebounce = null
    // A wire that opened and then failed in words of its own (the computer's engine ended) left no failed dial to
    // tell: the computer answered, its Acpira did not carry on
    if (error is ConnectionError.Other) diagnosis = ConnectionDiagnosis(ConnectionDiagnosis.Stop.notReady, error.message.orEmpty())
    ended(error, id)
  }

  private fun ended(error: ConnectionError, id: String) {
    log("wire to $id ended: ${error.message} (failures $failures, reconnecting $reconnecting, front $front)")
    connection = null
    pathDebounce?.cancel()
    pathDebounce = null
    wiredAt?.let { up ->
      // A wire that was up and is lost: the quick dials, counted afresh once it had settled
      reconnecting = true
      if (clock() - up >= SETTLED_MS) failures = 0
    }
    wiredAt = null
    // The app's own background close: coming back dials again with `reconnecting` intact, so nothing failed. In front
    // it was a foreground node rebuild or a dial racing return: redial here instead of hanging in Idle
    if (error == ConnectionError.Suspended) {
      if (front && failures < QUICK_REDIALS_MS.size) {
        failures += 1
        link = PairLink.Connecting
        scheduleRedial(QUICK_REDIALS_MS[failures - 1], quiet = false, id)
      } else {
        link = PairLink.Idle
      }
      return
    }
    // A lost wire is dialed again at once, then with growing waits, and the screens keep what they showed. A computer
    // that did not answer in the first place shows as offline at once and is dialed quietly. A removal or another
    // protocol version will not mend itself
    if (error.transient) {
      // A wire lost in the background (sleep, Wi-Fi drop, socket killed before grace) is not redialed while away:
      // burning quick redials in the background flipped the list to Offline before the user returned
      if (!front) {
        link = PairLink.Idle
        return
      }
      failures += 1
      if (reconnecting && failures <= QUICK_REDIALS_MS.size) {
        link = PairLink.Connecting
        scheduleRedial(QUICK_REDIALS_MS[failures - 1], quiet = false, id)
        return
      }
      reconnecting = false
      scheduleRedial(if (failures <= FIRST_QUIET_REDIALS) FIRST_QUIET_REDIAL_MS else SLOW_REDIAL_MS, quiet = true, id)
    } else {
      reconnecting = false
    }
    link = PairLink.Failed(error)
    when (error) {
      ConnectionError.Offline -> presence[id] = Presence.Offline
      ConnectionError.Revoked -> presence[id] = Presence.Revoked
      else -> presence.remove(id)
    }
  }

  private fun scheduleRedial(waitMs: Long, quiet: Boolean, id: String) {
    redial?.cancel()
    redial = scope.launch {
      delay(waitMs)
      // Another computer followed, a Retry tap or a new wire meanwhile
      if (selected?.id != id || connection != null) return@launch
      // Never dial from the background: clear Connecting so returning to the foreground redials immediately
      if (!front) {
        if (!quiet) link = PairLink.Idle
        return@launch
      }
      dial(quiet)
    }
  }

  /** A pairing finished: the list follows the new computer at once, so its wire is up by the time the sheet goes */
  suspend fun paired(computer: PairedComputer) {
    computers = service.computers().let { list -> if (list.any { it.id == computer.id }) list else listOf(computer) + list }
    selectedId = computer.id
    saveSelected(computer.id)
    connectSelected()
  }

  /** Forgets a computer here; the list then follows the next one, or shows the empty state */
  suspend fun remove(id: String) {
    val wasSelected = selected?.id == id
    service.remove(id)
    computers = computers.filter { it.id != id }
    presence.remove(id)
    if (wasSelected) {
      selectedId = computers.firstOrNull()?.id
      saveSelected(selectedId)
      connectSelected()
    }
  }

  /** `acpira://pair/…` opened from outside (a scanned code in the camera app, a tapped link): the sheet asks first */
  fun open(link: String): Boolean {
    if (!isPairingLink(link)) return false
    pendingLink = link.trim()
    addOpen = true
    return true
  }

  /** A computer's state in one or two words (the menu's subtitle, the settings' value); null while nothing is known */
  fun status(computer: PairedComputer): String? {
    if (computer.id == selected?.id) {
      when (val l = link) {
        is PairLink.Online -> return pathLabel(l.path)
        is PairLink.Failed -> when (l.error) {
          ConnectionError.Offline -> return t("mobile.pair.state.offline")
          ConnectionError.Revoked -> return t("mobile.pair.state.revoked")
          else -> {}
        }
        else -> {}
      }
    }
    return when (val p = presence[computer.id]) {
      is Presence.Online -> pathLabel(p.path)
      Presence.Offline -> t("mobile.pair.state.offline")
      Presence.Revoked -> t("mobile.pair.state.revoked")
      null -> null
    }
  }

  /** Whether the computer answers (null: not known), for the settings' dot */
  fun online(computer: PairedComputer): Boolean? {
    if (computer.id == selected?.id && link is PairLink.Online) return true
    return when (presence[computer.id]) {
      is Presence.Online -> true
      Presence.Offline, Presence.Revoked -> false
      null -> null
    }
  }

  companion object {
    private const val PREFS_NAME = "pairing"
    private const val SELECTED = "selected"
    private const val TAG = "acpira-pair"
    /** The waits before dialing again after a wire was lost; the screens stay as they were meanwhile */
    val QUICK_REDIALS_MS = listOf(300L, 1_000L, 2_000L, 4_000L, 8_000L)
    /** Past those the offline page shows with its Retry, and a quiet dial every so often brings the computer back */
    const val SLOW_REDIAL_MS = 15_000L
    const val FIRST_QUIET_REDIAL_MS = 3_000L
    const val FIRST_QUIET_REDIALS = 2
    /** A wire up this long counts as a success, so the next loss starts the quick dials over */
    const val SETTLED_MS = 10_000L
    /** Mild debounce on subsequent path changes so transient Direct<->Relay blips do not flicker the badge */
    const val PATH_DEBOUNCE_MS = 1_500L
    /** Fast liveness probe deadline used by pull-to-refresh on an open wire */
    const val REFRESH_PROBE_MS = 2_000L
    /** Upper bound on resetting a stale node during pull-to-refresh */
    const val REFRESH_RESET_MS = 1_000L
    /** Upper bound on holding the pull-to-refresh spinner while a redial settles */
    const val REFRESH_WAIT_MS = 3_000L
  }
}

/** The path's plain name: 局域网 / Tailscale / 直连 / 中继 */
fun pathLabel(path: PathKind): String = t("mobile.pair.path.${path.name}")
