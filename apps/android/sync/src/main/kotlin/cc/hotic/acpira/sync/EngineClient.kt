package cc.hotic.acpira.sync

import cc.hotic.acpira.model.Hello
import cc.hotic.acpira.model.HelloOk
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.InitialView
import cc.hotic.acpira.model.PlatformRequest
import cc.hotic.acpira.model.ShellMsg
import cc.hotic.acpira.model.SidecarMsg
import cc.hotic.acpira.model.WebviewMsg
import cc.hotic.acpira.model.WireJson
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.launch
import java.util.UUID

/** What the client hands the app */
sealed interface EngineEvent {
  /** helloOk landed and the view is attached; actions posted before it have gone out */
  data class Connected(val ok: HelloOk) : EngineEvent
  /** A HostMsg for the view */
  data class Host(val message: HostMsg) : EngineEvent
  /** A platform request the app carries out (a toast, a turn's notification) */
  data class Platform(val request: PlatformRequest) : EngineEvent
  /** An envelope that did not decode: a push the app now misses, reported so it never vanishes silently */
  data class Dropped(val reason: String) : EngineEvent
  /** The engine turned the hello down for speaking another protocol version (its own here); Closed follows */
  data class Incompatible(val engineVersion: Int) : EngineEvent
  /** The wire ended (reason null: closed from this side) */
  data class Closed(val reason: String?) : EngineEvent
}

/**
 * The envelope client of one view (test/host-preview/shim.js is the reference, apps/ios AcpiraSync/EngineClient.swift
 * the sibling): hello first, attachView once helloOk lands, actions queued until then and wrapped in webviewMessage
 * after, HostMsgs of the view handed on as events, and platform requests outside what the app carries out answered
 * with an error so the engine never waits them out
 */
class EngineClient(
  private val transport: EngineTransport,
  private val hello: Hello,
  private val viewId: String = "phone",
  /** What the view opens on; Empty never starts a session by itself, which a phone opening on its list wants */
  private val initial: InitialView? = InitialView.Empty,
  /** How long helloOk may take before the wire is given up (an engine that refuses a hello may not close it) */
  private val helloTimeoutMs: Long = HELLO_TIMEOUT_MS,
  private val now: () -> Long = { System.nanoTime() / 1_000_000 },
) {
  /** Buffered without bound, so nothing emitted before the app starts collecting is lost; collected once */
  private val _events = Channel<EngineEvent>(Channel.UNLIMITED)
  val events: Flow<EngineEvent> = _events.receiveAsFlow()
  /** Actions in the order they were posted; drained once the view is attached */
  private val outbox = Channel<Posted>(Channel.UNLIMITED)
  private data class Posted(val sequence: Long, val message: WebviewMsg)
  private var reader: Job? = null
  private var writer: Job? = null
  private var helloDeadline: Job? = null
  @Volatile private var helloTimedOut = false
  /** What this wire may not have delivered ([unsent]) */
  private val ledger = Ledger()

  private class Ledger {
    var sequence = 0L
    /** Kept in posting order until the native write finishes, including a post during handover. */
    val pending = linkedMapOf<Long, WebviewMsg>()
    /** Written actions carrying a clientId, newest last, with when (monotonic ms) */
    val written = ArrayDeque<Pair<Long, WebviewMsg>>()
    var endedAt: Long? = null
  }

  /** Says hello and reads the wire until it ends; `events` then carries Closed */
  fun start(scope: CoroutineScope) {
    if (reader != null) return
    reader = scope.launch { run(scope) }
  }

  /**
   * Sends an action in posting order; before the view is attached (`ready` usually comes first) it waits. An action
   * that drives a session gets a clientId here, so a resend on the next wire runs once
   */
  fun post(message: WebviewMsg) {
    val stamped = message.stamped { UUID.randomUUID().toString() }
    synchronized(ledger) {
      val sequence = ++ledger.sequence
      if (stamped.replayable) ledger.pending[sequence] = stamped
      if (ledger.endedAt == null) outbox.trySend(Posted(sequence, stamped))
    }
  }

  /**
   * Once the wire ended, what it may not have delivered and is worth sending on the next one (`replayable`), oldest
   * first: clientId actions written shortly before the end, actions still queued, actions posted after it. The engine
   * runs each clientId once, so a resend that did arrive changes nothing
   */
  fun unsent(): List<WebviewMsg> = synchronized(ledger) {
    val end = ledger.endedAt ?: now()
    ledger.written.filter { end - it.first <= UNSURE_WINDOW_MS }.map { it.second } + ledger.pending.values
  }

  private fun endWrites() {
    synchronized(ledger) { if (ledger.endedAt == null) ledger.endedAt = now() }
    outbox.cancel()
  }

  fun stop() {
    endWrites()
    transport.close()
  }

  private suspend fun run(scope: CoroutineScope) {
    var failure: String? = null
    try {
      val frames = transport.frames()
      if (!write(ShellMsg.HelloMsg(hello))) throw IllegalStateException("Failed to send hello")
      helloDeadline = scope.launch {
        delay(helloTimeoutMs)
        if (writer == null) {
          helloTimedOut = true
          transport.close()
        }
      }
      frames.collect { frame ->
        // Envelopes end at "\n" alone; JSON leaves U+2028 / U+2029 unescaped inside strings, so never split on them
        for (line in frame.split('\n')) {
          if (line.isBlank()) continue
          receive(line, scope)
        }
      }
    } catch (e: CancellationException) {
      throw e
    } catch (e: Throwable) {
      failure = e.message ?: e.toString()
    }
    helloDeadline?.cancel()
    helloDeadline = null
    if (helloTimedOut) failure = "The engine did not answer the hello within ${helloTimeoutMs / 1000} s"
    endWrites()
    writer?.cancel()
    _events.send(EngineEvent.Closed(failure))
    _events.close()
  }

  private suspend fun receive(line: String, scope: CoroutineScope) {
    val message = try {
      SidecarMsg.decode(line)
    } catch (e: Exception) {
      _events.send(EngineEvent.Dropped("${line.take(120)}: ${e.message}"))
      return
    }
    when (message) {
      is SidecarMsg.HelloOkMsg -> {
        if (writer != null || helloTimedOut) return
        helloDeadline?.cancel()
        helloDeadline = null
        if (!write(ShellMsg.AttachView(viewId, initial = initial))) {
          throw IllegalStateException("Failed to send attachView")
        }
        writer = scope.launch {
          for (action in outbox) deliver(action)
        }
        _events.send(EngineEvent.Connected(message.ok))
      }
      is SidecarMsg.HelloReject -> {
        if (message.protocolVersion != hello.protocolVersion) _events.send(EngineEvent.Incompatible(message.protocolVersion))
        throw IllegalStateException("The engine rejected this app: ${message.reason}")
      }
      is SidecarMsg.HostMessage -> if (message.viewId == viewId) _events.send(EngineEvent.Host(message.message))
      is SidecarMsg.Platform -> {
        val request = message.request
        if (request is PlatformRequest.Unknown) {
          message.requestId?.let { write(ShellMsg.PlatformResponse(it, error = "${request.method} is not supported by the phone")) }
        } else {
          _events.send(EngineEvent.Platform(request))
        }
      }
      SidecarMsg.ShutdownOk, is SidecarMsg.Unknown -> {}
    }
  }

  /** Writes one queued action; once the wire ended it stays in the ledger instead */
  private suspend fun deliver(action: Posted) {
    if (synchronized(ledger) { ledger.endedAt != null }) return
    if (!write(ShellMsg.WebviewMessage(viewId, action.message))) {
      stop()
      return
    }
    synchronized(ledger) {
      // A late native completion belongs to the old wire. Its handover must not change.
      if (ledger.endedAt != null) return
      val message = ledger.pending.remove(action.sequence) ?: return
      if (message.clientId != null) {
        ledger.written.addLast(now() to message)
        while (ledger.written.size > WRITTEN_KEPT) ledger.written.removeFirst()
      }
    }
  }

  /** Returns whether the transport accepted the frame; handshake writes fail closed when false */
  private suspend fun write(message: ShellMsg): Boolean =
    transport.send(WireJson.encodeToString(kotlinx.serialization.json.JsonObject.serializer(), message.toJson()))

  companion object {
    /** The platform methods the app answers; hello's capabilities name exactly these */
    val capabilities = listOf("toast", "notify")
    const val HELLO_TIMEOUT_MS = 15_000L
    /** How long before a wire's end a written action may still have been lost with it */
    const val UNSURE_WINDOW_MS = 45_000L
    const val WRITTEN_KEPT = 64
  }
}
