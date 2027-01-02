package cc.hotic.acpira.store

import android.content.Context
import android.util.Log
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import cc.hotic.acpira.i18n.L10n
import cc.hotic.acpira.logic.DictationText
import cc.hotic.acpira.remote.Remote
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** What turns speech into text on this phone */
enum class VoiceEngine(val id: String) { Local("local"), System("system") }

/**
 * The phone's voice packs and which recognizer a take uses (apps/ios Chat/OfflineModels.swift). The offline model is the
 * default and waits for its first pack: until then the system's recognizer hears, where the phone has one.
 * Main thread only; one for the process, so a download outlives the screen and the wire it was started on
 */
@Stable
class OfflineModels(
  /** Whether the phone has a recognizer of its own */
  val hasSystem: Boolean,
  private val kept: Kept,
  private val scope: CoroutineScope,
  private val io: CoroutineDispatcher = Dispatchers.IO,
  /** The language to hear until one is picked here */
  private val fallback: () -> String = { L10n.locale },
) {
  /** Where the picks are kept */
  interface Kept {
    operator fun get(key: String): String?
    operator fun set(key: String, value: String?)
  }

  /** The pack a take uses and the language it is told */
  data class Spoken(val pack: VoicePack, val lang: String)

  var packs by mutableStateOf<List<VoicePack>>(emptyList())
    private set
  /** The downloads going on, 0..1 by pack */
  val progress = mutableStateMapOf<String, Float>()
  /** The packs whose last download failed */
  var failed by mutableStateOf<Set<String>>(emptySet())
    private set
  /** The recognizer picked in the settings */
  var picked by mutableStateOf(VoiceEngine.entries.firstOrNull { it.id == kept[ENGINE] } ?: VoiceEngine.Local)
    private set
  /** The offline language picked in the settings */
  var language by mutableStateOf(kept[LANGUAGE])
    private set

  /** null in a build without the recognizer, and until it is loaded */
  private var service: OfflineVoice? = null
  private val downloads = HashMap<String, Job>()

  /** [open] loads the library: off the main thread */
  fun load(open: () -> OfflineVoice?): Job = scope.launch {
    val (opened, list) = withContext(io) {
      runCatching { open()?.let { it to it.packs() } }.onFailure { Log.w(TAG, "offline recognizer: $it") }.getOrNull()
    } ?: return@launch
    service = opened
    packs = list
  }

  private val havePack: Boolean get() = packs.any { it.installed }
  /** Whether there is anything to recognize speech with */
  val usable: Boolean get() = hasSystem || havePack
  /** The recognizer a take uses: the picked one, the system's in place of the offline one while that has no pack */
  val engine: VoiceEngine get() = if (havePack && (picked == VoiceEngine.Local || !hasSystem)) VoiceEngine.Local else VoiceEngine.System

  /** The language wanted offline: the picked one, else the one spoken to the system's recognizer, else the app's */
  private val wanted: String get() = code(language ?: fallback())
  /** The pack for it, on the phone or not */
  val needed: VoicePack? get() = packs.firstOrNull { wanted in it.langs } ?: packs.firstOrNull { "en" in it.langs }
  /** What an offline take uses: with the wanted language's pack gone or never downloaded, another that is there serves */
  val spoken: Spoken? get() {
    needed?.takeIf { it.installed }?.let { return Spoken(it, if (wanted in it.langs) wanted else it.langs.first()) }
    return packs.firstOrNull { it.installed }?.let { pack ->
      Spoken(pack, pack.langs.firstOrNull { it == code(L10n.locale) } ?: pack.langs.first())
    }
  }
  /** The language and pack shown in settings: a pack being downloaded or failed, else the active one, else the needed pack when none is installed yet */
  val selected: Spoken? get() {
    needed?.takeIf { it.id in progress || it.id in failed || spoken == null }?.let {
      return Spoken(it, if (wanted in it.langs) wanted else it.langs.first())
    }
    return spoken
  }

  fun pickEngine(engine: VoiceEngine) {
    picked = engine
    kept[ENGINE] = engine.id
  }

  fun pickLanguage(lang: String) {
    language = lang
    kept[LANGUAGE] = lang
  }

  /** Pick an offline language: keeps hearing with an installed pack until the new one arrives, cancels any other download, and fetches a missing pack */
  fun chooseLanguage(lang: String) {
    pickLanguage(lang)
    val target = packs.firstOrNull { lang in it.langs }
    for (id in progress.keys.toList()) if (id != target?.id) cancelDownload(id)
    if (target != null && !target.installed && target.id !in progress) download(target.id)
  }

  /** null with no pack to hear with */
  fun listen(rate: Int, words: List<String>): OfflineTake? {
    val service = service ?: return null
    val spoken = spoken ?: return null
    val simplified = spoken.lang == "zh" && simplified(L10n.locale, AndroidDictation.systemPreferredLanguages())
    return service.listen(OfflineTakeOptions(spoken.pack.id, spoken.lang, simplified, rate, words))
  }

  /** Hands over what [take] hears until it is over, null last when it ended without saying so */
  fun follow(take: OfflineTake, heard: (OfflineHeard?) -> Unit): Job = scope.launch {
    while (true) {
      val next = runCatching { take.next() }.getOrElse { OfflineHeard.Failed("$it") }
      heard(next)
      if (next !is OfflineHeard.Text) break
    }
  }

  fun download(id: String) {
    val service = service ?: return
    if (id in downloads) return
    failed = failed - id
    progress[id] = 0f
    lateinit var job: Job
    // Lazy, so the job is known to its own body
    job = scope.launch(start = CoroutineStart.LAZY) {
      // A cancelled download may still wait on its source: what it says by then is about nothing shown
      fun mine() = downloads[id] === job
      val result = withContext(io) {
        runCatching {
          service.download(id) { part ->
            scope.launch {
              // A slower source that starts over never moves the bar back
              val now = progress[id]
              if (mine() && now != null && part > now) progress[id] = part
            }
          }
        } to service.packs()
      }
      if (!mine()) return@launch
      downloads.remove(id)
      progress.remove(id)
      packs = result.second
      val error = result.first.exceptionOrNull() ?: return@launch
      if (error !is CancellationException) failed = failed + id
    }
    downloads[id] = job
    job.start()
  }

  fun cancelDownload(id: String) {
    downloads.remove(id)?.cancel()
    progress.remove(id)
    failed = failed - id
  }

  fun remove(id: String): Job = scope.launch {
    val service = service ?: return@launch
    packs = withContext(io) {
      runCatching { service.remove(id) }.onFailure { Log.w(TAG, "remove $id: $it") }
      service.packs()
    }
  }

  companion object {
    private const val TAG = "acpira-voice"
    private const val ENGINE = "voiceEngine"
    private const val LANGUAGE = "voiceOfflineLanguage"
    private var shared: OfflineModels? = null

    fun of(context: Context): OfflineModels = shared ?: run {
      val app = context.applicationContext
      val prefs = app.getSharedPreferences("appearance", Context.MODE_PRIVATE)
      val kept = object : Kept {
        override fun get(key: String): String? = prefs.getString(key, null)
        override fun set(key: String, value: String?) = prefs.edit().putString(key, value).apply()
      }
      OfflineModels(AndroidDictation.available(app), kept, MainScope()) {
        prefs.getString("voiceLanguage", null)?.takeUnless { it == "auto" } ?: L10n.locale
      }.also {
        shared = it
        it.load { Remote.voice(app) }
      }
    }

    fun code(tag: String): String = tag.takeWhile { it != '-' && it != '_' }.lowercase()

    /** Chinese is written as the app is; with the app in another language, as the phone has it */
    fun simplified(locale: String, preferred: List<String>): Boolean {
      val own = if (code(locale) == "zh") locale else preferred.firstOrNull { code(it) == "zh" }
      return own == null || DictationText.canonicalTag(own) == "zh-CN"
    }
  }
}
