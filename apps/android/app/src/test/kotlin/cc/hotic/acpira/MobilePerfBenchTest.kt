package cc.hotic.acpira

import cc.hotic.acpira.logic.Markdown
import cc.hotic.acpira.logic.SessionListRows
import cc.hotic.acpira.logic.StepKind
import cc.hotic.acpira.logic.StreamPace
import cc.hotic.acpira.logic.StreamPacer
import cc.hotic.acpira.logic.absorbedNotices
import cc.hotic.acpira.logic.displayTurn
import cc.hotic.acpira.logic.groupProcess
import cc.hotic.acpira.logic.splitCodexBlocks
import cc.hotic.acpira.logic.splitPlanSections
import cc.hotic.acpira.logic.visibleSteps
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.ClientInfo
import cc.hotic.acpira.model.Hello
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.SessionPatch
import cc.hotic.acpira.model.SessionStatus
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.ShellEnv
import cc.hotic.acpira.model.SidecarMsg
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.ViewEarlier
import cc.hotic.acpira.model.WebviewMsg
import cc.hotic.acpira.sync.EngineClient
import cc.hotic.acpira.sync.EngineEvent
import cc.hotic.acpira.sync.EngineTransport
import cc.hotic.acpira.sync.SessionFeed
import cc.hotic.acpira.sync.WebSocketTransport
import cc.hotic.acpira.sync.applySessionPatch
import cc.hotic.acpira.ui.StreamParse
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.junit.Test
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.ceil
import kotlin.math.floor

/**
 * Engine-backed mobile performance benchmark runner for Android (driven by `scripts/probe/mobile-perf.mjs`).
 * Returns immediately when `ACPIRA_MOBILE_PERF_SPEC` is unset so normal unit tests stay fast and offline.
 */
class MobilePerfBenchTest {
  @Serializable
  private data class Spec(
    val scenario: String,
    val caseId: String,
    val proxyPort: Int,
    val controlPort: Int,
    val token: String,
    val cwd: String,
    val promptCommand: String? = null,
    val expectedFinalTextHash: String? = null,
    val expectedMarker: String? = null,
    val targetSessionId: String? = null,
    val siblingSessionId: String? = null,
    val expectedTurnCount: Int? = null,
    val listTargetIds: List<String>? = null,
    val appModelPath: String? = null,
    val outFile: String,
  )

  @Serializable
  private data class ProxyStats(val upBytes: Long, val downBytes: Long)

  @Serializable
  private data class Output(
    val wire: Map<String, Double>,
    val pipeline: Map<String, Double>? = null,
    val stage: Map<String, Double>? = null,
    val correctnessAssertions: Map<String, Boolean>,
  )

  private val json = Json { ignoreUnknownKeys = true; encodeDefaults = true }

  @Test fun runIfConfigured() {
    val specPath = System.getProperty("acpira.mobilePerfSpec") ?: System.getenv("ACPIRA_MOBILE_PERF_SPEC")
    if (specPath.isNullOrBlank()) return
    // Bypass any host macOS system proxy for 127.0.0.1 loopback engine connections during JVM benchmarks.
    java.net.ProxySelector.setDefault(object : java.net.ProxySelector() {
      override fun select(uri: java.net.URI?): List<java.net.Proxy> = listOf(java.net.Proxy.NO_PROXY)
      override fun connectFailed(uri: java.net.URI?, sa: java.net.SocketAddress?, ioe: java.io.IOException?) {}
    })
    val spec = json.decodeFromString<Spec>(File(specPath).readText())
    val output = runBlocking {
      when (spec.scenario) {
        "stream-append", "stream-interact" -> runStream(spec)
        "history-open" -> runHistory(spec)
        "session-list" -> runSessionList(spec)
        else -> error("Unknown scenario: ${spec.scenario}")
      }
    }
    File(spec.outFile).writeText(json.encodeToString(output))
  }

  private fun proxyCall(port: Int, path: String): ProxyStats {
    val conn = URL("http://127.0.0.1:$port$path").openConnection() as HttpURLConnection
    conn.connectTimeout = 5000
    conn.readTimeout = 5000
    return try {
      val body = conn.inputStream.bufferedReader().use { it.readText() }
      json.decodeFromString<ProxyStats>(body)
    } finally {
      conn.disconnect()
    }
  }

  private fun sha256Hex(text: String): String =
    MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8))
      .joinToString("") { "%02x".format(it) }

  private fun quantile(values: List<Double>, q: Double): Double {
    if (values.isEmpty()) return 0.0
    val sorted = values.sorted()
    val at = (sorted.size - 1) * q
    val lo = floor(at).toInt()
    val hi = ceil(at).toInt()
    return sorted[lo] + (sorted[hi] - sorted[lo]) * (at - lo)
  }

  private fun collectReplyText(view: SessionView?): String {
    val last = view?.turns?.lastOrNull() as? AgentTurn ?: return ""
    return last.blocks.filterIsInstance<TextBlock>().joinToString("") { it.markdown }
  }

  /**
   * Build the exact `WebviewMsg.Ready` message that `AppModel.kt` sends on this branch, using reflection so this bench
   * compiles identically before and after `textAppends` is added to `WebviewMsg.Ready`.
   */
  private fun readyMessage(spec: Spec): WebviewMsg {
    val appWantsTextAppends = spec.appModelPath?.let { path ->
      val src = runCatching { File(path).readText() }.getOrDefault("")
      Regex("""WebviewMsg\.Ready\([^)]*textAppends\s*=\s*true""").containsMatchIn(src)
    } ?: false
    if (appWantsTextAppends) {
      val ctor = WebviewMsg.Ready::class.java.constructors.firstOrNull { c ->
        c.parameterTypes.size == 4 && c.parameterTypes[0] == Boolean::class.javaPrimitiveType
      }
      if (ctor != null) {
        @Suppress("UNCHECKED_CAST")
        return ctor.newInstance(true, true, true, true) as WebviewMsg
      }
    }
    return WebviewMsg.Ready(patches = true, listPatches = true, window = true)
  }

  private class SpyTransport(port: Int, token: String) : EngineTransport {
    private val inner = WebSocketTransport(port, token)
    val resyncs = AtomicInteger(0)
    val resyncSessions = AtomicInteger(0)
    val capturing = AtomicBoolean(false)
    val capturedLines = CopyOnWriteArrayList<String>()

    fun reset(capture: Boolean = false) {
      resyncs.set(0)
      resyncSessions.set(0)
      capturedLines.clear()
      capturing.set(capture)
    }

    fun stopCapture(): List<String> {
      capturing.set(false)
      return ArrayList(capturedLines).also { capturedLines.clear() }
    }

    override fun frames(): Flow<String> = inner.frames().onEach { frame ->
      if (capturing.get()) {
        for (line in frame.split('\n')) {
          if (line.isNotBlank()) capturedLines.add(line)
        }
      }
    }

    override suspend fun send(text: String): Boolean {
      if (text.contains("\"type\":\"resync\"")) resyncs.incrementAndGet()
      if (text.contains("\"type\":\"resyncSessions\"")) resyncSessions.incrementAndGet()
      return inner.send(text)
    }

    override fun close() = inner.close()
  }

  private fun syncUnitAssertions(): Map<String, Boolean> {
    val mirrorRev = -(1L shl 40)
    val baseView = SessionView(
      id = "s-mirror", agent = "fake", title = "M", cwd = "/tmp", status = SessionStatus.ready,
      turns = listOf(AgentTurn(blocks = listOf(TextBlock(markdown = "hello", streaming = true)))),
      running = true, rev = mirrorRev, earlier = ViewEarlier(turns = 5, blocks = 0),
    )
    val nextHead = baseView.copy(turns = emptyList(), rev = mirrorRev + 1)
    val patch = SessionPatch(
      id = "s-mirror", base = mirrorRev, view = nextHead, keep = 0,
      turns = listOf(AgentTurn(blocks = emptyList())), keepBlocks = 1, blocks = emptyList(),
    )
    val applied = applySessionPatch(baseView, patch)
    val mirrorRev64Bit = applied?.rev == mirrorRev + 1

    val badBase = applySessionPatch(baseView, patch.copy(base = mirrorRev + 99))
    val badBaseRecovery = badBase == null

    val wrongWindow = applySessionPatch(
      baseView,
      patch.copy(view = nextHead.copy(earlier = ViewEarlier(turns = 2, blocks = 0))),
    )
    val windowGuard = wrongWindow == null

    return mapOf(
      "mirrorRev64Bit" to mirrorRev64Bit,
      "badBaseRecovery" to badBaseRecovery,
      "windowGuard" to windowGuard,
    )
  }

  /**
   * Simulate Android's real transcript render pass on an incoming view:
   * - Turn display + plan/codex/process folding (`displayTurn`, `splitPlanSections`, `splitCodexBlocks`, `groupProcess`)
   * - Active streaming reply pacing + parsing (`StreamPacer.receive`/`tick` + `StreamParse` -> `Remend` + `MarkdownStream`)
   */
  private fun renderStreamPass(
    view: SessionView,
    pacer: StreamPacer,
    parse: StreamParse,
    simTime: DoubleArray,
  ): Double {
    val t0 = System.nanoTime()
    val last = view.turns.lastOrNull() as? AgentTurn
    if (last != null) {
      val shown = displayTurn(last, absorbedNotices(last))
      val sections = splitPlanSections(shown.blocks, emptySet())
      val tailSection = sections.lastOrNull()
      if (tailSection != null) {
        val split = splitCodexBlocks(tailSection.blocks)
        groupProcess(split.process)
        val activeReply = split.reply.lastOrNull()
        if (activeReply != null) {
          simTime[0] += StreamPace.standard.tick
          pacer.receive(activeReply.markdown, activeReply.streaming == true, simTime[0], skip = false)
          pacer.tick(simTime[0], StreamPace.standard.tick)
          val visible = pacer.visible
          if (visible.isNotBlank()) parse(visible)
        }
      }
    }
    return (System.nanoTime() - t0) / 1_000_000.0
  }

  /** Materialize deferred static slice blocks (when present on candidate builds) so visible-page parse cost is timed. */
  private fun materializeVisibleBlocks(blocks: List<Any>, inspectHead: Boolean): Int {
    if (blocks.isEmpty()) return 0
    val visible = if (inspectHead) blocks.take(2) else blocks.takeLast(2)
    var count = 0
    for (b in visible) {
      if (b.javaClass.simpleName == "Slice") {
        val m = b.javaClass.methods.firstOrNull { it.name == "blocks" && it.parameterCount == 0 }
        val inner = (m?.invoke(b) as? List<*>) ?: emptyList<Any>()
        count += inner.size
      } else {
        count += 1
      }
    }
    return count
  }

  private fun renderSettledHistory(view: SessionView, inspectHead: Boolean = false): Pair<Double, Int> {
    val t0 = System.nanoTime()
    // Render visible viewport agent turns (tail on open/warm switch, head on loadEarlier), including visible slice parsing.
    val agentTurns = view.turns.filterIsInstance<AgentTurn>()
    val visibleTurns = if (inspectHead) agentTurns.take(4) else agentTurns.takeLast(6)
    var parsedVisible = 0
    for (turn in visibleTurns) {
      if (turn is AgentTurn) {
        val shown = displayTurn(turn, absorbedNotices(turn))
        val sections = splitPlanSections(shown.blocks, emptySet())
        for (sec in sections) {
          val split = splitCodexBlocks(sec.blocks)
          groupProcess(split.process)
          for (tb in split.reply) {
            if (tb.markdown.isNotBlank()) {
              val blocks = Markdown.parseCached(tb.markdown.trim('\n'))
              parsedVisible += materializeVisibleBlocks(blocks, inspectHead)
            }
          }
        }
      }
    }
    return ((System.nanoTime() - t0) / 1_000_000.0) to parsedVisible
  }

  private suspend fun waitUntil(label: String, timeoutMs: Long = 30_000L, cond: () -> Boolean) {
    val deadline = System.nanoTime() + timeoutMs * 1_000_000L
    while (System.nanoTime() < deadline) {
      if (cond()) return
      delay(5)
    }
    error("Timed out waiting for $label")
  }

  private class LiveClient(
    val client: EngineClient,
    val spy: SpyTransport,
    val feed: SessionFeed,
    val feedDispatcher: CoroutineDispatcher,
    val scope: CoroutineScope,
    val job: Job,
    @Volatile var synced: Boolean = false,
    @Volatile var closedReason: String? = null,
    @Volatile var droppedReason: String? = null,
    @Volatile var summaries: List<SessionSummary> = emptyList(),
    @Volatile var engineListRev: Int? = 0,
    @Volatile var currentView: SessionView? = null,
    @Volatile var catchingUp: String? = null,
    @Volatile var initMs: Double = 0.0,
    val eventsSeen: MutableList<String> = CopyOnWriteArrayList(),
    val listPatchTimes: MutableList<Double> = CopyOnWriteArrayList(),
  ) {
    fun close() {
      client.stop()
      job.cancel()
      scope.cancel()
    }
  }

  @OptIn(ExperimentalCoroutinesApi::class)
  private fun startClient(
    spec: Spec,
    captureOnStart: Boolean = false,
    onViewUpdate: ((SessionView) -> Unit)? = null,
  ): LiveClient {
    val spy = SpyTransport(spec.proxyPort, spec.token)
    if (captureOnStart) spy.reset(capture = true)
    val hello = Hello(
      requestId = "hello-1",
      client = ClientInfo("acpira-android", "0.0.0-bench", EngineClient.capabilities),
      env = ShellEnv(hostLanguage = "en", blobBase = "http://127.0.0.1:${spec.proxyPort}/blobs", projects = true),
    )
    val client = EngineClient(spy, hello)
    val feed = SessionFeed()
    // Single-threaded dispatcher serializes every mutable SessionFeed access (receive + select).
    val feedDispatcher = Dispatchers.Default.limitedParallelism(1)
    val scope = CoroutineScope(SupervisorJob() + feedDispatcher)
    lateinit var holder: LiveClient
    val tStart = System.nanoTime()
    val eventsSeen = CopyOnWriteArrayList<String>()
    val job = scope.launch {
      try {
      client.events.collect { event ->
        eventsSeen.add(event.javaClass.simpleName + if (event is EngineEvent.Host) ":${event.message.javaClass.simpleName}" else "")
        when (event) {
          is EngineEvent.Closed -> holder.closedReason = event.reason ?: "closed"
          is EngineEvent.Dropped -> holder.droppedReason = event.reason
          is EngineEvent.Host -> {
            when (val msg = event.message) {
              is HostMsg.Init -> {
                holder.initMs = (System.nanoTime() - tStart) / 1_000_000.0
                holder.summaries = msg.state.sessions
                holder.engineListRev = 0
                val out = feed.receive(msg)
                holder.catchingUp = feed.views.catchingUp
                if (out is SessionFeed.Outcome.Show) holder.currentView = out.view
                holder.synced = true
              }
              is HostMsg.Sessions -> {
                holder.summaries = msg.sessions
                holder.engineListRev = 0
              }
              is HostMsg.ListPatch -> {
                val t0 = System.nanoTime()
                val rev = holder.engineListRev
                if (rev != null) {
                  val next = msg.patch.apply(holder.summaries, rev)
                  if (next == null) {
                    holder.engineListRev = null
                    client.post(WebviewMsg.ResyncSessions)
                  } else {
                    holder.summaries = next
                    holder.engineListRev = msg.patch.rev
                  }
                }
                holder.listPatchTimes.add((System.nanoTime() - t0) / 1_000_000.0)
              }
              is HostMsg.Session, is HostMsg.Patch, is HostMsg.Earlier, HostMsg.NoSession -> {
                val out = feed.receive(msg)
                holder.catchingUp = feed.views.catchingUp
                when (out) {
                  is SessionFeed.Outcome.Show -> {
                    holder.currentView = out.view
                    out.view?.let { onViewUpdate?.invoke(it) }
                  }
                  SessionFeed.Outcome.Resync -> client.post(WebviewMsg.Resync)
                  SessionFeed.Outcome.Unchanged -> {}
                }
              }
              else -> {}
            }
          }
          else -> {}
        }
      }
      } catch (t: Throwable) {
        eventsSeen.add("ERR:${t.javaClass.simpleName}:${t.message}")
      }
    }
    holder = LiveClient(client, spy, feed, feedDispatcher, scope, job, eventsSeen = eventsSeen)
    client.post(readyMessage(spec))
    client.start(scope)
    return holder
  }

  private suspend fun runStream(spec: Spec): Output {
    val pacer = StreamPacer(streaming = true)
    val parse = StreamParse()
    val simTime = doubleArrayOf(1.0)
    val measuring = AtomicBoolean(false)
    val settled = AtomicBoolean(false)
    val renderSamples = CopyOnWriteArrayList<Double>()
    val interactSamples = CopyOnWriteArrayList<Double>()
    val pushCounter = AtomicInteger(0)
    val interactTurnIdx = AtomicInteger(-1)
    val marker = spec.expectedMarker.orEmpty()

    val live = startClient(spec) { view ->
      if (!measuring.get()) return@startClient
      renderSamples.add(renderStreamPass(view, pacer, parse, simTime))
      val n = pushCounter.incrementAndGet()
      // For stream-interact, toggle real step-visibility on the older settled turn and verify visible fold rows changed.
      val olderIdx = interactTurnIdx.get()
      if (spec.scenario == "stream-interact" && olderIdx >= 0 && n % 10 == 0 && view.turns.size - 1 > olderIdx) {
        val ti0 = System.nanoTime()
        val older = view.turns.getOrNull(olderIdx) as? AgentTurn
        if (older != null) {
          val shown = displayTurn(older, absorbedNotices(older))
          val sections = splitPlanSections(shown.blocks, emptySet())
          val split = sections.lastOrNull()?.let { splitCodexBlocks(it.blocks) }
          if (split != null && split.process.isNotEmpty()) {
            val expanded = groupProcess(visibleSteps(split.process, emptySet()))
            val collapsed = groupProcess(visibleSteps(split.process, setOf(StepKind.thought)))
            val restored = groupProcess(visibleSteps(split.process, emptySet()))
            if (expanded.isNotEmpty() && collapsed.size < expanded.size && restored.size == expanded.size) {
              interactSamples.add((System.nanoTime() - ti0) / 1_000_000.0)
            }
          }
        }
      }
      if (!view.running && collectReplyText(view).contains(marker)) {
        settled.set(true)
      }
    }
    try {
      try {
        waitUntil("synced", 10_000L) {
          if (live.closedReason != null) error("Engine closed before init: ${live.closedReason} events=${live.eventsSeen}")
          if (live.droppedReason != null) error("Engine dropped frame: ${live.droppedReason} events=${live.eventsSeen}")
          live.synced
        }
      } catch (e: Throwable) {
        error("${e.message}; events=${live.eventsSeen} closed=${live.closedReason} dropped=${live.droppedReason}")
      }
      live.client.post(WebviewMsg.NewSession(agent = "fake", cwd = spec.cwd))
      waitUntil("newSession summary") { live.summaries.isNotEmpty() || live.currentView != null }
      val sid = live.currentView?.id ?: live.summaries.first().id
      if (live.currentView?.id != sid) live.client.post(WebviewMsg.SelectSession(sid))
      waitUntil("session ready (status=${live.currentView?.status})") { live.currentView?.id == sid && live.currentView?.status == SessionStatus.ready }
      if (spec.scenario == "stream-interact") {
        // Seed one settled older turn (thought + text) before measuring so mid-stream interaction targets a real collapsible turn.
        live.client.post(WebviewMsg.Send(sessionId = sid, text = "default"))
        waitUntil("seed older turn settled") {
          val v = live.currentView
          v != null && v.id == sid && !v.running && v.turns.size >= 2 && v.turns.lastOrNull() is AgentTurn
        }
        interactTurnIdx.set((live.currentView?.turns?.size ?: 2) - 1)
      }
      val baseView = live.currentView

      proxyCall(spec.controlPort, "/reset")
      live.spy.reset(capture = true)
      measuring.set(true)
      live.client.post(WebviewMsg.Send(sessionId = sid, text = spec.promptCommand.orEmpty()))
      waitUntil("stream settled", 90_000L) { settled.get() }
      measuring.set(false)

      val rawLines = live.spy.stopCapture()
      val wire = proxyCall(spec.controlPort, "/stats")
      val finalText = collectReplyText(live.currentView)
      val resyncs = live.spy.resyncs.get()

      // Replay captured real wire frames through real SidecarMsg.decode + SessionFeed to time exact decode+apply CPU.
      val decodeSamples = ArrayList<Double>(rawLines.size)
      val shadowFeed = SessionFeed()
      if (baseView != null) shadowFeed.receive(HostMsg.Session(baseView))
      for (line in rawLines) {
        val t0 = System.nanoTime()
        val env = runCatching { SidecarMsg.decode(line) }.getOrNull()
        if (env is SidecarMsg.HostMessage) {
          when (env.message) {
            is HostMsg.Session, is HostMsg.Patch -> {
              shadowFeed.receive(env.message)
              decodeSamples.add((System.nanoTime() - t0) / 1_000_000.0)
            }
            else -> {}
          }
        }
      }

      val assertions = LinkedHashMap<String, Boolean>()
      assertions["finalTextHash"] = sha256Hex(finalText) == spec.expectedFinalTextHash
      assertions["tailMarker"] = finalText.contains(marker)
      assertions["noUnexpectedResync"] = resyncs == 0
      if (spec.scenario == "stream-append") assertions.putAll(syncUnitAssertions())
      if (spec.scenario == "stream-interact") assertions["interactionExecuted"] = interactSamples.size >= 5

      val pipeline = LinkedHashMap<String, Double>()
      pipeline["pushCount"] = renderSamples.size.toDouble()
      pipeline["decodeApplyTotalMs"] = decodeSamples.sum()
      pipeline["decodeApplyP95Ms"] = quantile(decodeSamples, 0.95)
      pipeline["renderWorkTotalMs"] = renderSamples.sum()
      pipeline["renderWorkP95Ms"] = quantile(renderSamples, 0.95)
      pipeline["renderWorkMaxMs"] = renderSamples.maxOrNull() ?: 0.0
      if (spec.scenario == "stream-interact") {
        pipeline["interactCount"] = interactSamples.size.toDouble()
        pipeline["interactP95Ms"] = quantile(interactSamples, 0.95)
      }
      pipeline["resyncCount"] = resyncs.toDouble()

      return Output(
        wire = mapOf("downBytes" to wire.downBytes.toDouble(), "upBytes" to wire.upBytes.toDouble()),
        pipeline = pipeline,
        correctnessAssertions = assertions,
      )
    } finally {
      live.close()
    }
  }

  private suspend fun runHistory(spec: Spec): Output {
    val live = startClient(spec)
    try {
      waitUntil("history init") { live.synced && live.summaries.size >= 2 }
      val targetId = spec.targetSessionId!!
      val siblingId = spec.siblingSessionId!!

      proxyCall(spec.controlPort, "/reset")
      live.spy.reset()
      val tCold0 = System.nanoTime()
      live.client.post(WebviewMsg.SelectSession(targetId))
      waitUntil("cold open") { live.currentView?.id == targetId && live.currentView!!.turns.isNotEmpty() }
      val coldView = live.currentView!!
      val (coldRenderMs, coldParsed) = renderSettledHistory(coldView, inspectHead = false)
      val coldOpenMs = (System.nanoTime() - tCold0) / 1_000_000.0
      val coldWire = proxyCall(spec.controlPort, "/stats")

      val tailText = collectReplyText(coldView)
      val earlierPresent = coldView.earlier != null && (coldView.earlier!!.turns > 0 || coldView.earlier!!.blocks > 0)
      val lastGlobalIdx = (coldView.earlier?.turns ?: 0) + coldView.turns.size - 1
      val globalTurnIndexOk = lastGlobalIdx == (spec.expectedTurnCount ?: -1) - 1
      var visibleParsedOk = coldParsed > 0

      val earlierTimes = ArrayList<Double>()
      repeat(3) {
        val cur = live.currentView ?: return@repeat
        val curEarlier = cur.earlier ?: return@repeat
        val prevTurns = cur.turns.size
        val prevBlocks = curEarlier.blocks
        val t0 = System.nanoTime()
        live.client.post(WebviewMsg.LoadEarlier(targetId))
        waitUntil("loadEarlier") {
          val next = live.currentView ?: return@waitUntil false
          next.turns.size > prevTurns || (next.earlier?.blocks ?: 0) < prevBlocks || next.earlier == null
        }
        live.currentView?.let {
          val (_, parsed) = renderSettledHistory(it, inspectHead = true)
          if (parsed <= 0) visibleParsedOk = false
        }
        earlierTimes.add((System.nanoTime() - t0) / 1_000_000.0)
      }

      // Switch to sibling, then back to target (warm switch via SessionViews cache on serialized feedDispatcher).
      live.client.post(WebviewMsg.SelectSession(siblingId))
      waitUntil("open sibling") { live.currentView?.id == siblingId && live.currentView!!.turns.isNotEmpty() }

      proxyCall(spec.controlPort, "/reset")
      val resyncBeforeWarm = live.spy.resyncs.get()
      val tWarm0 = System.nanoTime()
      withContext(live.feedDispatcher) {
        live.feed.select(targetId)?.let { live.currentView = it }
        live.catchingUp = live.feed.views.catchingUp
      }
      live.client.post(WebviewMsg.SelectSession(targetId))
      waitUntil("warm switch") { live.currentView?.id == targetId && live.catchingUp == null }
      live.currentView?.let {
        val (_, parsed) = renderSettledHistory(it, inspectHead = false)
        if (parsed <= 0) visibleParsedOk = false
      }
      val warmSwitchMs = (System.nanoTime() - tWarm0) / 1_000_000.0
      val warmWire = proxyCall(spec.controlPort, "/stats")
      val totalResyncs = live.spy.resyncs.get()

      return Output(
        wire = mapOf("coldOpenBytes" to coldWire.downBytes.toDouble(), "warmSwitchBytes" to warmWire.downBytes.toDouble()),
        stage = mapOf(
          "coldOpenMs" to coldOpenMs,
          "renderWorkMs" to coldRenderMs,
          "warmSwitchMs" to warmSwitchMs,
          "loadEarlierP95Ms" to quantile(earlierTimes, 0.95),
          "warmResyncCount" to (totalResyncs - resyncBeforeWarm).toDouble(),
        ),
        correctnessAssertions = mapOf(
          "tailMarker" to tailText.contains(spec.expectedMarker.orEmpty()),
          "earlierWindowPresent" to earlierPresent,
          "globalTurnIndex" to globalTurnIndexOk,
          "visibleParsed" to visibleParsedOk,
          "noUnexpectedResync" to (totalResyncs == 0),
        ),
      )
    } finally {
      live.close()
    }
  }

  private suspend fun runSessionList(spec: Spec): Output {
    val live = startClient(spec, captureOnStart = true)
    try {
      waitUntil("500-session init") { live.synced && live.summaries.size == 500 }
      val initLines = live.spy.stopCapture()
      var initDecodeMs = 0.0
      var shadowList: List<SessionSummary> = emptyList()
      var shadowRev = 0
      for (line in initLines) {
        val t0 = System.nanoTime()
        val env = runCatching { SidecarMsg.decode(line) }.getOrNull()
        val initMsg = (env as? SidecarMsg.HostMessage)?.message as? HostMsg.Init
        if (initMsg != null) {
          shadowList = initMsg.state.sessions
          shadowRev = 0
          initDecodeMs = (System.nanoTime() - t0) / 1_000_000.0
        }
      }

      fun measureListBuild(): Double {
        val t0 = System.nanoTime()
        val sorted = live.summaries.sortedByDescending { it.updatedAt }
        val byCwd = HashMap<String, ArrayList<SessionSummary>>()
        for (s in sorted) {
          if (s.archived != true && s.pinned != true) {
            byCwd.getOrPut(s.cwd) { ArrayList() }.add(s)
          }
        }
        var totalShown = 0
        for ((_, sessions) in byCwd) {
          val cut = if (sessions.size <= 6) sessions.size else 5
          val page = SessionListRows(sessions, cut, 0, null)
          totalShown += page.rows.size
        }
        if (totalShown < 0) error("unreachable")
        return (System.nanoTime() - t0) / 1_000_000.0
      }

      val listBuildTimes = ArrayList<Double>()
      listBuildTimes.add(measureListBuild())

      proxyCall(spec.controlPort, "/reset")
      live.spy.reset(capture = true)
      live.listPatchTimes.clear()

      for (id in spec.listTargetIds.orEmpty()) {
        val before = live.listPatchTimes.size
        live.client.post(WebviewMsg.PinSession(id, true))
        waitUntil("sessionsPatch") { live.listPatchTimes.size > before }
        listBuildTimes.add(measureListBuild())
      }

      val patchLines = live.spy.stopCapture()
      val decodePatchTimes = ArrayList<Double>()
      for (line in patchLines) {
        val t0 = System.nanoTime()
        val env = runCatching { SidecarMsg.decode(line) }.getOrNull()
        val lp = (env as? SidecarMsg.HostMessage)?.message as? HostMsg.ListPatch
        if (lp != null) {
          val next = lp.patch.apply(shadowList, shadowRev)
          if (next != null) {
            shadowList = next
            shadowRev = lp.patch.rev
          }
          decodePatchTimes.add((System.nanoTime() - t0) / 1_000_000.0)
        }
      }

      val wire = proxyCall(spec.controlPort, "/stats")
      val pinnedCount = live.summaries.count { it.pinned == true }

      return Output(
        wire = mapOf("listPatchBytes" to wire.downBytes.toDouble()),
        stage = mapOf(
          "initDecodeMs" to initDecodeMs,
          "listPatchP95Ms" to quantile(decodePatchTimes, 0.95),
          "listBuildP95Ms" to quantile(listBuildTimes, 0.95),
        ),
        correctnessAssertions = mapOf(
          "sessionCount500" to (live.summaries.size == 500),
          "noUnexpectedResync" to (live.spy.resyncSessions.get() == 0),
          "listParity" to (pinnedCount == 15),
        ),
      )
    } finally {
      live.close()
    }
  }
}
