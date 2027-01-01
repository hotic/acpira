package cc.hotic.acpira.store

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Handler
import android.os.Looper
import android.util.Log
import cc.hotic.acpira.logic.DictationEngine
import cc.hotic.acpira.logic.DictationEvent
import cc.hotic.acpira.logic.DictationFailure
import cc.hotic.acpira.logic.DictationText
import kotlin.concurrent.thread

/** The recognizer in force when a take starts: the offline model once it has a pack, the system's otherwise */
class PhoneDictation(context: Context) : DictationEngine {
  private val models = OfflineModels.of(context)
  private val system = AndroidDictation(context)
  private val offline = OfflineDictation(context, models)
  private var current: DictationEngine = system

  override var onEvent: (DictationEvent) -> Unit = {}
    set(value) {
      field = value
      system.onEvent = value
      offline.onEvent = value
    }

  override fun start(language: String?, words: List<String>) {
    current.cancel()
    current = if (models.engine == VoiceEngine.Local) offline else system
    current.start(language, words)
  }

  override fun stop() = current.stop()
  override fun cancel() = current.cancel()
}

/**
 * The microphone into the offline model (apps/ios Chat/Dictation.swift). Main thread only but for the recording itself;
 * a monotonic run id drops what an earlier run still says
 */
class OfflineDictation(context: Context, private val models: OfflineModels) : DictationEngine {
  private val context = context.applicationContext
  private val main = Handler(Looper.getMainLooper())
  private val audio = context.getSystemService(AudioManager::class.java)

  override var onEvent: (DictationEvent) -> Unit = {}

  private var run = 0
  private var take: OfflineTake? = null
  private var microphone: Microphone? = null
  private var focus: AudioFocusRequest? = null

  /** The language is the settings' own (`OfflineModels.spoken`), not [language], which the system's recognizer is told */
  override fun start(language: String?, words: List<String>) {
    cancel()
    val mine = run
    if (!AndroidDictation.hasMicrophonePermission(context)) return fail(mine, DictationFailure.Microphone)
    val take = runCatching { models.listen(RATE, words.map(String::trim).filter(String::isNotEmpty).distinct().take(MAX_WORDS)) }
      .onFailure { Log.w(TAG, "listen: $it") }.getOrNull() ?: return fail(mine, DictationFailure.Unavailable)
    this.take = take
    holdFocus()
    microphone = Microphone(
      take,
      onStarted = { onMain(mine) { onEvent(DictationEvent.Listening) } },
      onLevel = { level -> onMain(mine) { onEvent(DictationEvent.Level(level)) } },
      onFailed = { onMain(mine) { fail(mine, DictationFailure.NoDevice) } },
    )
    follow(mine, take)
  }

  override fun stop() {
    val microphone = microphone ?: return end(run)
    this.microphone = null
    microphone.stop()
    releaseFocus()
    val mine = run
    // The model says itself when it is done; this is for one that never does
    main.postDelayed({ end(mine) }, LAST_WORDS_MS)
  }

  override fun cancel() {
    run += 1
    take?.cancel()
    take = null
    microphone?.stop()
    microphone = null
    releaseFocus()
  }

  private fun follow(mine: Int, take: OfflineTake) {
    models.follow(take) { heard ->
      if (mine != run) return@follow
      when (heard) {
        is OfflineHeard.Text -> if (heard.value.isNotEmpty()) onEvent(DictationEvent.Text(heard.value))
        OfflineHeard.Done -> end(mine)
        // null: over without a word about it, the recognizer broke down
        is OfflineHeard.Failed, null -> {
          Log.w(TAG, "take: $heard")
          fail(mine, DictationFailure.Unavailable)
        }
      }
    }
  }

  private fun end(mine: Int) {
    if (mine != run) return
    cancel()
    onEvent(DictationEvent.Ended)
  }

  private fun fail(mine: Int, reason: DictationFailure) {
    if (mine != run) return
    cancel()
    onEvent(DictationEvent.Failed(reason))
  }

  private fun onMain(mine: Int, block: () -> Unit) {
    main.post { if (mine == run) block() }
  }

  /** Music makes way for the microphone; a call or another recorder taking over ends the take with the words so far */
  private fun holdFocus() {
    val mine = run
    val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE)
      .setAudioAttributes(
        AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ASSISTANT).setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build(),
      )
      .setOnAudioFocusChangeListener({ change ->
        if (mine == run && microphone != null && (change == AudioManager.AUDIOFOCUS_LOSS || change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT)) stop()
      }, main)
      .build()
    focus = request
    audio?.requestAudioFocus(request)
  }

  private fun releaseFocus() {
    focus?.let { audio?.abandonAudioFocusRequest(it) }
    focus = null
  }

  /** Records on a thread of its own until [stop], then tells the take there is no more */
  private class Microphone(
    private val take: OfflineTake,
    private val onStarted: () -> Unit,
    private val onLevel: (Float) -> Unit,
    private val onFailed: () -> Unit,
  ) {
    @Volatile private var on = true

    init {
      thread(name = "acpira-microphone") { record() }
    }

    fun stop() {
      on = false
    }

    // The permission is checked before a take starts; taken back since, the recorder does not initialize
    @SuppressLint("MissingPermission")
    private fun record() {
      var recorder: AudioRecord? = null
      try {
        val least = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        recorder = AudioRecord(
          MediaRecorder.AudioSource.VOICE_RECOGNITION, RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT,
          maxOf(least, FRAME * Short.SIZE_BYTES * BUFFERED_FRAMES),
        )
        check(recorder.state == AudioRecord.STATE_INITIALIZED) { "no recorder" }
        recorder.startRecording()
        check(recorder.recordingState == AudioRecord.RECORDSTATE_RECORDING) { "not recording" }
        onStarted()
        val frame = ShortArray(FRAME)
        while (on) {
          val n = recorder.read(frame, 0, frame.size)
          check(n >= 0) { "read: $n" }
          val samples = FloatArray(n) { frame[it] / FULL_SCALE }
          take.push(samples)
          onLevel(DictationText.loudness(samples))
        }
        take.stop()
      } catch (e: Exception) {
        Log.w(TAG, "microphone: $e")
        onFailed()
      } finally {
        runCatching { recorder?.stop() }
        recorder?.release()
      }
    }
  }

  private companion object {
    const val TAG = "acpira-voice"
    /** What the model hears at, and a rate every Android microphone gives */
    const val RATE = 16_000
    /** 40 ms */
    const val FRAME = RATE / 25
    const val BUFFERED_FRAMES = 8
    const val FULL_SCALE = 32_768f
    const val LAST_WORDS_MS = 20_000L
    const val MAX_WORDS = 100
  }
}
