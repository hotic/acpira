package cc.hotic.acpira.logic

import kotlin.math.log10
import kotlin.math.max
import kotlin.math.min

// Pure speech-to-text text accumulation, language selection and stable word tracking for voice dictation
// (apps/ios Chat/DictationText.swift and packages/ui/chat/voiceText.ts).

/**
 * Accumulates text across a dictation run. Speech recognizers may restart after a pause or revise earlier words;
 * finished utterances are kept while in-progress partial text replaces only the live tail.
 */
class DictationText {
  private var done = ""
  private var live = ""

  val text: String get() = done + leadIn(done, live)

  fun reset() {
    done = ""
    live = ""
  }

  /**
   * Incorporates a recognizer result.
   * [utteranceEnd]: this segment is finalized and future results may start fresh after a pause.
   * [last]: final callback of the session, which may repeat the last finalized utterance or be empty.
   */
  fun update(result: String, utteranceEnd: Boolean, last: Boolean) {
    val clean = result.trim()
    if (clean.isEmpty() || (last && live.isEmpty() && done.endsWith(clean))) return
    if (done.isNotEmpty() && clean.startsWith(done)) done = ""
    live = clean
    if (utteranceEnd) {
      done = text
      live = ""
    }
  }

  companion object {
    /** Android SpeechRecognizer onRmsChanged quiet/loud dB bounds */
    private const val RMS_QUIET_DB = -2f
    private const val RMS_LOUD_DB = 10f
    /** The same bounds for raw samples, in dB below full scale */
    private const val SAMPLES_QUIET_DB = -50f
    private const val SAMPLES_LOUD_DB = -12f

    private val USUAL_REGIONS = mapOf(
      "en" to "en-US",
      "zh" to "zh-CN",
      "ja" to "ja-JP",
      "ko" to "ko-KR",
      "de" to "de-DE",
      "fr" to "fr-FR",
      "es" to "es-ES",
      "ru" to "ru-RU",
      "pt" to "pt-BR",
      "it" to "it-IT",
    )

    /**
     * Combines Android's stable `RESULTS_RECOGNITION` partial text and optional `UNSTABLE_TEXT` hypothesis without
     * doubling an overlapping suffix.
     */
    fun combinePartial(stable: String?, unstable: String?): String {
      val s = stable?.trim().orEmpty()
      val u = unstable?.trim().orEmpty()
      if (s.isEmpty()) return u
      if (u.isEmpty()) return s
      if (s.endsWith(u)) return s
      return s + leadIn(s, u)
    }

    /** Inserts a space between [before] and [text] except when whitespace or unspaced CJK scripts touch the boundary */
    fun leadIn(before: String, text: String): String {
      if (before.isEmpty() || text.isEmpty()) return text
      val last = Character.codePointBefore(before, before.length)
      val first = Character.codePointAt(text, 0)
      if (Character.isWhitespace(last) || Character.isWhitespace(first) || isUnspaced(last) || isUnspaced(first)) {
        return text
      }
      return " $text"
    }

    /** Inserts dictated [spoken] into [draft] across [start]..[end], keeping CJK/Latin spacing and punctuation intact */
    fun insert(draft: String, start: Int, end: Int, spoken: String): PromptEdit {
      val s = start.coerceIn(0, draft.length)
      val e = end.coerceIn(s, draft.length)
      val before = draft.substring(0, s)
      val after = draft.substring(e)
      val piece = leadIn(before, spoken)
      val trail = if (after.isNotEmpty() && piece.isNotEmpty()) {
        val last = Character.codePointBefore(piece, piece.length)
        val first = Character.codePointAt(after, 0)
        if (!Character.isWhitespace(last) && !Character.isWhitespace(first) &&
          !isTrailingPunct(first) && !isUnspaced(last) && !isUnspaced(first)
        ) " " else ""
      } else ""
      return PromptEdit(before + piece + trail + after, s + piece.length)
    }

    /** Maps Android `RecognitionListener.onRmsChanged` dB value onto a 0..1 loudness level */
    fun rmsToLevel(rmsdB: Float): Float {
      if (!rmsdB.isFinite()) return 0f
      return ((rmsdB - RMS_QUIET_DB) / (RMS_LOUD_DB - RMS_QUIET_DB)).coerceIn(0f, 1f)
    }

    /** How loud a stretch of samples is, 0..1 (apps/ios Chat/Dictation.swift `loudness`) */
    fun loudness(samples: FloatArray): Float {
      var sum = 0.0
      for (s in samples) sum += s.toDouble() * s
      val db = 10 * log10(max(sum / max(1, samples.size), Double.MIN_VALUE)).toFloat()
      return ((db - SAMPLES_QUIET_DB) / (SAMPLES_LOUD_DB - SAMPLES_QUIET_DB)).coerceIn(0f, 1f)
    }

    /**
     * Canonicalizes a locale tag (e.g. `zh_Hans_US` -> `zh-CN`, `en` -> `en-US`, `zh-Hant-HK` -> `zh-HK`) for
     * `RecognizerIntent.EXTRA_LANGUAGE`.
     */
    fun canonicalTag(raw: String): String? {
      val norm = raw.trim().replace('_', '-')
      if (norm.isEmpty()) return null
      val parts = norm.split('-').filter { it.isNotEmpty() }
      val lang = parts.firstOrNull()?.lowercase() ?: return null
      if (lang == "zh") {
        val upper = parts.drop(1).map { it.uppercase() }
        val script = parts.drop(1).firstOrNull { it.length == 4 }?.lowercase()
        val region = upper.lastOrNull { it.length == 2 }
        val traditional = script == "hant" || region == "TW" || region == "HK" || region == "MO"
        return when {
          !traditional -> "zh-CN"
          region == "HK" || region == "MO" -> "zh-HK"
          else -> "zh-TW"
        }
      }
      val region = parts.drop(1).lastOrNull { it.length == 2 && it.all(Char::isLetter) }?.uppercase()
      return if (region != null) "$lang-$region" else USUAL_REGIONS[lang] ?: lang
    }

    /**
     * Spoken language choices shown in Settings (in addition to `"auto"`): device preferred languages in priority order,
     * followed by the app's shipped languages without duplicates.
     */
    fun spokenLanguages(preferred: List<String>, appLocales: List<String>): List<String> {
      val out = LinkedHashSet<String>()
      for (tag in preferred) canonicalTag(tag)?.let(out::add)
      for (loc in appLocales) {
        val tag = canonicalTag(loc) ?: continue
        // Avoid adding `en-US` when the device already prefers `en-GB`, while keeping `zh-CN` and `zh-TW` separate
        val lang = tag.substringBefore('-')
        val alreadyHasSameBase = lang != "zh" && out.any { it.substringBefore('-') == lang }
        if (!alreadyHasSameBase) out.add(tag)
      }
      return out.toList()
    }

    /**
     * Resolves the BCP-47 language passed to `RecognizerIntent.EXTRA_LANGUAGE`:
     * - Explicit spoken language pick wins.
     * - `"auto"` follows an explicit app UI language, or returns null (system default) when app language is also `"auto"`.
     */
    fun resolveSpokenLanguage(picked: String, appLanguage: String, appLocale: String): String? {
      if (picked != "auto" && picked.isNotBlank()) return canonicalTag(picked) ?: picked
      if (appLanguage != "auto" && appLanguage.isNotBlank()) return canonicalTag(appLocale) ?: appLocale
      return null
    }

    private fun isUnspaced(cp: Int): Boolean =
      cp in 0x2E80..0x9FFF || cp in 0xF900..0xFAFF || cp in 0xFF00..0xFFEF || cp in 0x20000..0x3FFFF
  }
}

/**
 * One stable word piece in the live speech bubble (packages/ui/chat/voiceText.ts `Live`).
 * [id] survives insertions, deletions and corrections around it so already-shown words never replay their entrance.
 * [rises] is true only for newly appended tail words; mid-sentence insertions fade in place without flying from the bar.
 */
data class TrackedWord(
  val id: Int,
  val text: String,
  val rises: Boolean,
  val delayMs: Int = 0,
)

private const val WORD_STEP_MS = 45
private const val WORDS_WITHIN_MS = 200

/**
 * Splits [text] into display pieces: one Han/Kana character or one space-delimited word per piece, keeping trailing
 * punctuation and whitespace attached to the preceding piece so marks never start a line alone.
 * Invariant: `voicePieces(text).joinToString("") == text`.
 */
fun voicePieces(text: String): List<String> {
  if (text.isEmpty()) return emptyList()
  val out = ArrayList<String>()
  var i = 0
  val n = text.length
  while (i < n) {
    val start = i
    val cp = Character.codePointAt(text, i)
    when {
      isCjkBreakable(cp) -> {
        i += Character.charCount(cp)
        i = consumeTrailing(text, i)
        out.add(text.substring(start, i))
      }
      Character.isWhitespace(cp) -> {
        while (i < n && Character.isWhitespace(Character.codePointAt(text, i))) {
          i += Character.charCount(Character.codePointAt(text, i))
        }
        val gap = text.substring(start, i)
        if (out.isEmpty()) out.add(gap) else out[out.lastIndex] = out.last() + gap
      }
      isTrailingPunct(cp) -> {
        i = consumeTrailing(text, i)
        val mark = text.substring(start, i)
        if (out.isEmpty()) out.add(mark) else out[out.lastIndex] = out.last() + mark
      }
      else -> {
        i += Character.charCount(cp)
        while (i < n) {
          val next = Character.codePointAt(text, i)
          if (Character.isWhitespace(next) || isCjkBreakable(next)) break
          i += Character.charCount(next)
        }
        i = consumeTrailing(text, i)
        out.add(text.substring(start, i))
      }
    }
  }
  return out
}

/** Splits a piece into `(baseWord, trailingPunctuationAndSpaces)` so punctuation changes never re-identify a word */
fun splitMark(piece: String): Pair<String, String> {
  var end = piece.length
  while (end > 0) {
    val cp = Character.codePointBefore(piece, end)
    if (!Character.isWhitespace(cp) && !isTrailingPunct(cp)) break
    end -= Character.charCount(cp)
  }
  if (end == 0) return piece to ""
  return piece.substring(0, end) to piece.substring(end)
}

/**
 * Matches [prev] words to the new [pieces] via longest common subsequence on base words.
 * - Matched words keep their exact [TrackedWord.id] (only updating trailing punctuation/whitespace if needed).
 * - 1-for-1 replacements in a changed hunk keep the old id so the word updates cleanly in place.
 * - Mid-sentence insertions get new ids with `rises = false` (gentle fade in place, no replay of following words).
 * - Newly spoken tail words get new ids with `rises = true` and a capped stagger delay.
 */
fun followVoiceWords(
  prev: List<TrackedWord>,
  pieces: List<String>,
  nextIdStart: Int,
): Pair<List<TrackedWord>, Int> {
  if (pieces.isEmpty()) return emptyList<TrackedWord>() to nextIdStart
  var nextId = max(nextIdStart, prev.maxOfOrNull { it.id } ?: 0)
  val a = prev.map { splitMark(it.text).first }
  val b = pieces.map { splitMark(it).first }
  // Partial results usually extend a long unchanged prefix. Only diff the part that changed on the UI thread.
  var start = 0
  while (start < min(a.size, b.size) && a[start] == b[start]) start++
  var m = a.size
  var n = b.size
  while (m > start && n > start && a[m - 1] == b[n - 1]) {
    m--
    n--
  }
  val common = Array(m - start + 1) { IntArray(n - start + 1) }
  for (i in m - start - 1 downTo 0) {
    for (j in n - start - 1 downTo 0) {
      common[i][j] = if (a[start + i] == b[start + j]) common[i + 1][j + 1] + 1 else max(common[i + 1][j], common[i][j + 1])
    }
  }
  val out = ArrayList<TrackedWord>(b.size)
  fun keep(i: Int, j: Int) {
    val old = prev[i]
    out.add(if (old.text == pieces[j]) old else old.copy(text = pieces[j]))
  }
  for (p in 0 until start) keep(p, p)
  var i = start
  var j = start
  while (j < n) {
    if (i < m && a[i] == b[j]) {
      keep(i++, j++)
      continue
    }
    var toI = i
    var toJ = j
    while (toI < m && toJ < n && a[toI] != b[toJ]) {
      if (common[toI + 1 - start][toJ - start] >= common[toI - start][toJ + 1 - start]) toI++ else toJ++
    }
    if (toI >= m || toJ >= n) {
      toI = m
      toJ = n
    }
    val extra = (toJ - j) - (toI - i)
    val step = min(WORD_STEP_MS, WORDS_WITHIN_MS / max(1, extra))
    var riseIndex = 0
    while (j < toJ) {
      val old = if (i < toI) prev[i++] else null
      val text = pieces[j++]
      when {
        old != null -> out.add(old.copy(text = text))
        toJ == b.size -> out.add(TrackedWord(id = ++nextId, text = text, rises = true, delayMs = riseIndex++ * step))
        else -> out.add(TrackedWord(id = ++nextId, text = text, rises = false, delayMs = 0))
      }
    }
    i = toI
  }
  for (p in n until b.size) keep(m + p - n, p)
  return out to nextId
}

private fun consumeTrailing(text: String, start: Int): Int {
  var i = start
  val n = text.length
  while (i < n) {
    val cp = Character.codePointAt(text, i)
    if (!Character.isWhitespace(cp) && !isTrailingPunct(cp)) break
    i += Character.charCount(cp)
  }
  return i
}

/** Han ideographs and Japanese Kana can break between any two characters; Hangul and Latin break on spaces */
private fun isCjkBreakable(cp: Int): Boolean =
  cp in 0x3040..0x30FF || // Hiragana & Katakana
    cp in 0x3400..0x4DBF || // CJK Unified Ideographs Extension A
    cp in 0x4E00..0x9FFF || // CJK Unified Ideographs
    cp in 0xF900..0xFAFF || // CJK Compatibility Ideographs
    cp in 0x20000..0x3FFFF  // CJK Extensions B+

private fun isTrailingPunct(cp: Int): Boolean = when (cp) {
  ','.code, '.'.code, '?'.code, '!'.code, ':'.code, ';'.code, ')'.code, ']'.code, '}'.code, '"'.code, '\''.code,
  '，'.code, '。'.code, '、'.code, '？'.code, '！'.code, '：'.code, '；'.code, '…'.code,
  '》'.code, '」'.code, '』'.code, '）'.code, '】'.code, '”'.code, '’'.code -> true
  else -> false
}
