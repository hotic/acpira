package cc.hotic.acpira.store

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.LocaleList
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import cc.hotic.acpira.logic.DictationEngine
import cc.hotic.acpira.logic.DictationEvent
import cc.hotic.acpira.logic.DictationFailure
import cc.hotic.acpira.logic.DictationText

/**
 * Android system speech recognizer adapter (apps/ios Chat/Dictation.swift).
 * Runs exclusively on the main thread, binds the system RecognitionService (or Android 12+ on-device recognizer when
 * no default service is registered), streams partial text and RMS levels, and guards every callback with a monotonic
 * run id so cancelled or superseded runs can never emit stale events.
 */
class AndroidDictation(context: Context) : DictationEngine {
  private val appContext = context.applicationContext
  private val main = Handler(Looper.getMainLooper())

  override var onEvent: (DictationEvent) -> Unit = {}

  private var run = 0
  private var readySent = false
  private var stopping = false
  private val said = DictationText()
  private var recognizer: SpeechRecognizer? = null
  private var stopTimeout: Runnable? = null

  override fun start(language: String?, words: List<String>) {
    onMain {
      teardown()
      said.reset()
      val mine = run
      if (!hasMicrophonePermission(appContext)) {
        fail(mine, DictationFailure.Microphone)
        return@onMain
      }
      val instance = createRecognizer()
      if (instance == null) {
        fail(mine, DictationFailure.Unavailable)
        return@onMain
      }
      recognizer = instance
      try {
        instance.setRecognitionListener(listenerFor(mine))
        instance.startListening(buildIntent(language, words))
      } catch (_: SecurityException) {
        fail(mine, DictationFailure.Microphone)
      } catch (_: Throwable) {
        fail(mine, DictationFailure.Unavailable)
      }
    }
  }

  override fun stop() {
    onMain {
      val current = recognizer
      if (current == null) {
        end(run)
        return@onMain
      }
      if (stopping) return@onMain
      stopping = true
      val mine = run
      runCatching { current.stopListening() }
      val timeout = Runnable { if (mine == run) end(mine) }
      stopTimeout = timeout
      main.postDelayed(timeout, LAST_WORDS_MS)
    }
  }

  override fun cancel() {
    onMain { teardown() }
  }

  private fun createRecognizer(): SpeechRecognizer? = runCatching {
    when {
      SpeechRecognizer.isRecognitionAvailable(appContext) ->
        SpeechRecognizer.createSpeechRecognizer(appContext)
      Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && SpeechRecognizer.isOnDeviceRecognitionAvailable(appContext) ->
        SpeechRecognizer.createOnDeviceSpeechRecognizer(appContext)
      else -> null
    }
  }.getOrNull()

  private fun buildIntent(language: String?, words: List<String>): Intent =
    Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
      putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
      putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
      putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1)
      putExtra(RecognizerIntent.EXTRA_CALLING_PACKAGE, appContext.packageName)
      putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, SILENCE_COMPLETE_MS)
      putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_POSSIBLY_COMPLETE_SILENCE_LENGTH_MILLIS, SILENCE_POSSIBLY_MS)
      if (!language.isNullOrBlank()) {
        putExtra(RecognizerIntent.EXTRA_LANGUAGE, language)
        putExtra(RecognizerIntent.EXTRA_LANGUAGE_PREFERENCE, language)
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        putExtra(RecognizerIntent.EXTRA_ENABLE_FORMATTING, RecognizerIntent.FORMATTING_OPTIMIZE_QUALITY)
        val biasing = words.map(String::trim).filter(String::isNotEmpty).distinct().take(MAX_BIASING_WORDS)
        if (biasing.isNotEmpty()) {
          putStringArrayListExtra(RecognizerIntent.EXTRA_BIASING_STRINGS, ArrayList(biasing))
        }
      }
    }

  private fun listenerFor(mine: Int) = object : RecognitionListener {
    override fun onReadyForSpeech(params: Bundle?) {
      if (mine == run) ensureListening(mine)
    }

    override fun onBeginningOfSpeech() {
      if (mine == run) ensureListening(mine)
    }

    override fun onRmsChanged(rmsdB: Float) {
      if (mine == run && readySent && !stopping) {
        onEvent(DictationEvent.Level(DictationText.rmsToLevel(rmsdB)))
      }
    }

    override fun onBufferReceived(buffer: ByteArray?) {}

    override fun onEndOfSpeech() {}

    override fun onPartialResults(partialResults: Bundle?) {
      if (mine != run) return
      ensureListening(mine)
      val stable = partialResults?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()
      val unstable = partialResults?.getStringArrayList(EXTRA_UNSTABLE_TEXT)?.firstOrNull()
      val combined = DictationText.combinePartial(stable, unstable)
      if (combined.isNotEmpty()) {
        said.update(combined, utteranceEnd = false, last = false)
        if (said.text.isNotEmpty()) onEvent(DictationEvent.Text(said.text))
      }
    }

    override fun onSegmentResults(segmentResults: Bundle) {
      if (mine != run) return
      ensureListening(mine)
      val segment = segmentResults.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
      if (segment.isNotEmpty()) {
        said.update(segment, utteranceEnd = true, last = false)
        if (said.text.isNotEmpty()) onEvent(DictationEvent.Text(said.text))
      }
    }

    override fun onEndOfSegmentedSession() {
      if (mine == run) end(mine)
    }

    override fun onResults(results: Bundle?) {
      if (mine != run) return
      val finalText = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
      if (finalText.isNotEmpty()) {
        ensureListening(mine)
        said.update(finalText, utteranceEnd = true, last = true)
        if (said.text.isNotEmpty()) onEvent(DictationEvent.Text(said.text))
      }
      end(mine)
    }

    override fun onError(error: Int) {
      if (mine != run) return
      when (error) {
        // Silence or no match ends the take cleanly without showing a failure toast
        SpeechRecognizer.ERROR_NO_MATCH,
        SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> end(mine)
        SpeechRecognizer.ERROR_CLIENT -> if (stopping) end(mine) else fail(mine, DictationFailure.Unavailable)
        SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> fail(mine, DictationFailure.Microphone)
        SpeechRecognizer.ERROR_AUDIO -> fail(mine, DictationFailure.NoDevice)
        else -> fail(mine, DictationFailure.Unavailable)
      }
    }

    override fun onEvent(eventType: Int, params: Bundle?) {}
  }

  private fun ensureListening(mine: Int) {
    if (mine != run || readySent) return
    readySent = true
    onEvent(DictationEvent.Listening)
  }

  private fun end(mine: Int) {
    if (mine != run) return
    teardown()
    onEvent(DictationEvent.Ended)
  }

  private fun fail(mine: Int, reason: DictationFailure) {
    if (mine != run) return
    teardown()
    onEvent(DictationEvent.Failed(reason))
  }

  private fun teardown() {
    run += 1
    readySent = false
    stopping = false
    stopTimeout?.let(main::removeCallbacks)
    stopTimeout = null
    val current = recognizer
    recognizer = null
    if (current != null) {
      runCatching { current.cancel() }
      runCatching { current.destroy() }
    }
  }

  private fun onMain(block: () -> Unit) {
    if (Looper.myLooper() == Looper.getMainLooper()) block() else main.post(block)
  }

  companion object {
    /** Undocumented but standard key used by Google Speech Services for still-changing partial text */
    private const val EXTRA_UNSTABLE_TEXT = "android.speech.extra.UNSTABLE_TEXT"
    /** Maximum time to wait for final words after stopListening() before settling */
    private const val LAST_WORDS_MS = 1500L
    /** Android 13+ EXTRA_BIASING_STRINGS documented limit */
    private const val MAX_BIASING_WORDS = 100
    private const val SILENCE_COMPLETE_MS = 3000L
    private const val SILENCE_POSSIBLY_MS = 2500L

    fun available(context: Context): Boolean = runCatching {
      SpeechRecognizer.isRecognitionAvailable(context) ||
        (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && SpeechRecognizer.isOnDeviceRecognitionAvailable(context))
    }.getOrDefault(false)

    fun hasMicrophonePermission(context: Context): Boolean =
      ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    /** Device's preferred locale tags in user-configured priority order */
    fun systemPreferredLanguages(): List<String> {
      val locales = LocaleList.getDefault()
      return List(locales.size()) { i -> locales[i].toLanguageTag() }
    }
  }
}

/**
 * Local voice dictation preferences on this device (apps/ios Prefs.voiceInput / Dictation.language), stored in the
 * phone's appearance prefs and independent of the paired computer's voice switch.
 */
@Stable
class VoicePrefs(context: Context) {
  private val prefs = context.getSharedPreferences("appearance", Context.MODE_PRIVATE)
  /** The offline model's packs and which recognizer is in force */
  val offline = OfflineModels.of(context)
  /** Something on this phone can hear */
  val available: Boolean get() = offline.usable
  var enabled by mutableStateOf(prefs.getBoolean("voiceInput", true))
    private set
  var language by mutableStateOf(prefs.getString("voiceLanguage", null) ?: "auto")
    private set

  fun pickEnabled(on: Boolean) {
    enabled = on
    prefs.edit().putBoolean("voiceInput", on).apply()
  }

  fun pickLanguage(id: String) {
    language = id
    prefs.edit().putString("voiceLanguage", id).apply()
  }
}
