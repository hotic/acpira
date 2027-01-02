package cc.hotic.acpira.logic

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import cc.hotic.acpira.design.VoiceMotion
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.sin

// Voice take state machine (apps/ios Chat/VoiceDraft.swift): drives the recorder bar and bubble from tap until the
// words are sent, moved into the draft field, or dropped. Platform recognition sits behind DictationEngine so the state
// machine is directly testable on the JVM.

enum class DictationFailure(val messageKey: String) {
  Microphone("voice.failed.microphone"),
  Speech("mobile.voice.failed.speech"),
  NoDevice("voice.failed.noDevice"),
  Unavailable("voice.failed.unavailable"),
}

sealed interface DictationEvent {
  data object Listening : DictationEvent
  /** Normalized loudness, 0..1 */
  data class Level(val value: Float) : DictationEvent
  /** Full recognized text so far (recognizers revise earlier words) */
  data class Text(val value: String) : DictationEvent
  /** Final event of a non-cancelled run */
  data object Ended : DictationEvent
  data class Failed(val reason: DictationFailure) : DictationEvent
}

interface DictationEngine {
  var onEvent: (DictationEvent) -> Unit
  fun start(language: String?, words: List<String>)
  fun stop()
  fun cancel()
}

object NoOpDictationEngine : DictationEngine {
  override var onEvent: (DictationEvent) -> Unit = {}
  override fun start(language: String?, words: List<String>) {}
  override fun stop() {}
  override fun cancel() {}
}

enum class VoicePhase { Off, Starting, Listening, Ending, Dropping }

/** What becomes of a completed take: sent as a message, or moved into the prompt field to edit */
enum class VoiceEnd { Send, Edit }

data class VoiceTaken(
  val id: Long,
  val sessionKey: Any,
  val text: String,
  val end: VoiceEnd,
)

data class VoiceSample(val atMs: Long, val level: Float)

@Stable
class VoiceDraft(
  val sessionKey: Any,
  private val engine: DictationEngine = NoOpDictationEngine,
  private val clockMs: () -> Long = System::currentTimeMillis,
) {
  var phase by mutableStateOf(VoicePhase.Off)
    private set
  var said by mutableStateOf("")
    private set
  var words by mutableStateOf<List<TrackedWord>>(emptyList())
    private set
  var taken by mutableStateOf<VoiceTaken?>(null)
    private set
  var failure by mutableStateOf<DictationFailure?>(null)
    private set
  var startedMs by mutableStateOf<Long?>(null)
    private set
  var endedMs by mutableStateOf<Long?>(null)
    private set

  /** Loudness history read directly in the LiveWave draw phase without triggering recomposition */
  val samples = ArrayDeque<VoiceSample>()

  var motion: Boolean = true
  /** Optional synchronous handoff invoked in the same frame visuals clear, avoiding a 1-frame bubble gap before flight */
  var onTake: ((VoiceTaken) -> Unit)? = null
  private var endAction: VoiceEnd = VoiceEnd.Edit
  private var nextWordId: Int = 0
  private var nextTakenId: Long = 0L
  private var dropJob: Job? = null

  /** True while the bar is in recorder mode */
  val on: Boolean get() = phase == VoicePhase.Starting || phase == VoicePhase.Listening || phase == VoicePhase.Ending

  init {
    engine.onEvent = ::hear
  }

  fun seconds(nowMs: Long = clockMs()): Double {
    val start = startedMs ?: return 0.0
    return max(0L, (endedMs ?: nowMs) - start) / 1000.0
  }

  /** Starts a dictation take; [silent] skips the real recognizer for scripted demos and tests */
  fun start(language: String? = null, words: List<String> = emptyList(), silent: Boolean = false) {
    dropJob?.cancel()
    dropJob = null
    said = ""
    this.words = emptyList()
    nextWordId = 0
    samples.clear()
    startedMs = null
    endedMs = null
    failure = null
    endAction = VoiceEnd.Edit
    phase = VoicePhase.Starting
    if (!silent) engine.start(language, words)
  }

  /** Stops the microphone and settles with [end] once final words arrive (or at once when [silent]) */
  fun finish(end: VoiceEnd, silent: Boolean = false) {
    if (phase != VoicePhase.Starting && phase != VoicePhase.Listening) return
    endAction = end
    endedMs = clockMs()
    phase = VoicePhase.Ending
    if (silent) settle() else engine.stop()
  }

  /** Cancels recording and discards any spoken words, animating the bubble away when [scope] and [motion] allow */
  fun drop(scope: CoroutineScope? = null) {
    if (!on) return
    engine.cancel()
    dropJob?.cancel()
    dropJob = null
    if (!motion || scope == null || said.isEmpty()) {
      clearVisuals()
      return
    }
    phase = VoicePhase.Dropping
    dropJob = scope.launch {
      delay(VoiceMotion.homeMs.toLong())
      if (phase == VoicePhase.Dropping) clearVisuals()
    }
  }

  /** Synchronous teardown for disposal or session switches: cancels the recognizer and drops pending outcomes */
  fun dropImmediate() {
    dropJob?.cancel()
    dropJob = null
    engine.cancel()
    clearVisuals()
    taken = null
    failure = null
  }

  fun consumeTaken(id: Long) {
    if (taken?.id == id) taken = null
  }

  fun consumeFailure() {
    failure = null
  }

  fun hear(event: DictationEvent) {
    when (event) {
      DictationEvent.Listening -> {
        if (startedMs == null) startedMs = clockMs()
        if (phase == VoicePhase.Starting) phase = VoicePhase.Listening
      }
      is DictationEvent.Level -> {
        if (phase != VoicePhase.Listening) return
        samples.addLast(VoiceSample(clockMs(), event.value.coerceIn(0f, 1f)))
        while (samples.size > MAX_SAMPLES) samples.removeFirst()
      }
      is DictationEvent.Text -> {
        if (phase != VoicePhase.Listening && phase != VoicePhase.Ending) return
        val next = event.value
        if (next == said) return
        said = next
        val (tracked, nextId) = followVoiceWords(words, voicePieces(next), nextWordId)
        nextWordId = nextId
        words = tracked
      }
      DictationEvent.Ended -> {
        // An unasked end (silence timeout, recognizer limit, interruption) always goes to the draft field, never auto-sent
        if (phase != VoicePhase.Ending) endAction = VoiceEnd.Edit
        settle()
      }
      is DictationEvent.Failed -> {
        failure = event.reason
        // Preserve any words recognized before the failure in the draft field
        endAction = VoiceEnd.Edit
        settle()
      }
    }
  }

  private fun settle() {
    if (!on) return
    val text = said.trim()
    if (text.isEmpty()) {
      engine.cancel()
      clearVisuals()
      return
    }
    val result = VoiceTaken(++nextTakenId, sessionKey, text, endAction)
    val handler = onTake
    clearVisuals()
    if (handler != null) {
      handler(result)
    } else {
      taken = result
    }
  }

  private fun clearVisuals() {
    phase = VoicePhase.Off
    said = ""
    words = emptyList()
    samples.clear()
    startedMs = null
    endedMs = null
  }

  companion object {
    private const val MAX_SAMPLES = 2000
  }
}

/**
 * Scripted takes for `--es popup voice`, `voice.edit`, `voice.hold` and `voice.correct` (apps/ios VoiceDraft.swift
 * `VoiceDemo`), enabling emulator UI and animation verification without microphone capture.
 */
object VoiceDemo {
  private const val LINE = "帮我看一下登录页为什么在 iPad 上会闪一下，然后把那个加载动画改成骨架屏，改完跑一遍测试。"
  private val CORRECTION_STEPS = listOf(
    "这个设置页面很好",
    "这个设置页面不是很好",
    "这个设置页面不是很好，顺便跑一下测试",
  )

  suspend fun play(draft: VoiceDraft, popup: String, scope: CoroutineScope) {
    draft.start(silent = true)
    draft.hear(DictationEvent.Listening)
    val meter = scope.launch {
      var k = 0.0
      while (draft.on) {
        k += 1.0
        val level = (0.12 + 0.8 * abs(sin(k * 0.62) * (0.55 + 0.45 * sin(k * 0.17 + 1.0)))).toFloat()
        draft.hear(DictationEvent.Level(level))
        delay(50L)
      }
    }
    try {
      if (popup == "voice.correct") {
        for (step in CORRECTION_STEPS) {
          delay(if (draft.motion) 750L else 60L)
          if (!draft.on) return
          draft.hear(DictationEvent.Text(step))
        }
        return
      }
      val pieces = voicePieces(LINE)
      val acc = StringBuilder()
      for (piece in pieces) {
        delay(if (draft.motion) 110L else 10L)
        if (!draft.on) return
        acc.append(piece)
        draft.hear(DictationEvent.Text(acc.toString()))
      }
      val end = when (popup) {
        "voice" -> VoiceEnd.Send
        "voice.edit" -> VoiceEnd.Edit
        else -> null
      } ?: return
      delay(if (draft.motion) 600L else 50L)
      if (draft.on) draft.finish(end, silent = true)
    } finally {
      meter.cancel()
    }
  }
}
