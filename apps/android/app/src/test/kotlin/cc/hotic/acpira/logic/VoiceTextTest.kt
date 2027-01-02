package cc.hotic.acpira.logic

import androidx.compose.animation.core.TargetBasedAnimation
import androidx.compose.animation.core.VectorConverter
import androidx.compose.ui.geometry.Rect
import cc.hotic.acpira.design.VoiceMotion
import cc.hotic.acpira.ui.VoiceFlight
import cc.hotic.acpira.ui.VoiceFlightPrompt
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Pure voice text accumulation, stable word tracking and VoiceDraft state machine tests */
class VoiceTextTest {

  private fun said(results: List<Triple<String, Boolean, Boolean>>): String {
    val text = DictationText()
    for ((raw, utteranceEnd, last) in results) text.update(raw, utteranceEnd = utteranceEnd, last = last)
    return text.text
  }

  @Test fun partialResultReplacesTheOneBefore() {
    assertEquals(
      "Fix the bug",
      said(listOf(Triple("fix", false, false), Triple("fix the", false, false), Triple("Fix the bug", false, true))),
    )
  }

  @Test fun speechAfterPauseContinuesAcrossScripts() {
    assertEquals(
      "Fix the bug. Then run tests",
      said(listOf(Triple("Fix the bug.", true, false), Triple("Then run tests", false, true))),
    )
    assertEquals(
      "修复这个问题。然后运行测试",
      said(listOf(Triple("修复这个问题。", true, false), Triple("然后运行测试", false, true))),
    )
  }

  @Test fun repeatedResultsAreNotDoubled() {
    assertEquals(
      "Fix it then test",
      said(listOf(Triple("Fix it", true, false), Triple("Fix it then test", false, true))),
    )
    assertEquals(
      "One. Two.",
      said(listOf(Triple("One.", true, false), Triple("Two.", true, false), Triple("Two.", false, true))),
    )
    assertEquals(
      "Go. Yes. Yes.",
      said(listOf(Triple("Go.", true, false), Triple("Yes.", true, false), Triple("Yes.", true, false))),
    )
  }

  @Test fun combinePartialJoinsStableAndUnstableWithoutDoubling() {
    assertEquals("check the bug", DictationText.combinePartial("check the", "bug"))
    assertEquals("帮我看一下", DictationText.combinePartial("帮我", "看一下"))
    assertEquals("帮我看一下", DictationText.combinePartial("帮我看一下", "看一下"))
    assertEquals("hello", DictationText.combinePartial("", "hello"))
    assertEquals("hello", DictationText.combinePartial("hello", null))
  }

  @Test fun insertAtCaretPreservesSpacingAndSelectionReplacement() {
    assertEquals(PromptEdit("帮我看看登录页的这个问题", 8), DictationText.insert("帮我看看这个问题", 4, 4, "登录页的"))
    assertEquals(PromptEdit("fix the bug", 7), DictationText.insert("fix bug", 4, 4, "the"))
    assertEquals(PromptEdit("hello there, world", 11), DictationText.insert("hello, world", 5, 5, "there"))
    assertEquals(PromptEdit("把新的改掉", 3), DictationText.insert("把旧的改掉", 1, 3, "新的"))
  }

  @Test fun rmsToLevelClampsAndNormalizes() {
    assertEquals(0f, DictationText.rmsToLevel(-10f))
    assertEquals(0f, DictationText.rmsToLevel(-2f))
    assertEquals(0.5f, DictationText.rmsToLevel(4f))
    assertEquals(1f, DictationText.rmsToLevel(10f))
    assertEquals(1f, DictationText.rmsToLevel(30f))
    assertEquals(0f, DictationText.rmsToLevel(Float.NaN))
  }

  @Test fun spokenLanguagesCanonicalizeAndDeduplicate() {
    val list = DictationText.spokenLanguages(
      preferred = listOf("en_GB", "zh-Hans-US", "zh_Hant_HK"),
      appLocales = listOf("en", "zh-CN", "zh-TW", "ja"),
    )
    // Preferred order kept; `en-US` skipped since `en-GB` already covers English; `zh-TW` kept alongside `zh-CN` / `zh-HK`
    assertEquals(listOf("en-GB", "zh-CN", "zh-HK", "zh-TW", "ja-JP"), list)
    assertNull(DictationText.resolveSpokenLanguage("auto", "auto", "en"))
    assertEquals("zh-CN", DictationText.resolveSpokenLanguage("auto", "zh-CN", "zh-CN"))
    assertEquals("en-US", DictationText.resolveSpokenLanguage("auto", "en", "en"))
    assertEquals("ja-JP", DictationText.resolveSpokenLanguage("ja-JP", "zh-CN", "zh-CN"))
  }

  @Test fun voicePiecesRoundTripAndKeepTrailingPunctuationAttached() {
    val cjk = "帮我看一下登录页，然后把那个加载动画改成骨架屏。"
    val pieces = voicePieces(cjk)
    assertEquals(cjk, pieces.joinToString(""))
    assertTrue(pieces.none { it.startsWith('，') || it.startsWith('。') })

    val mixed = "check the bug, 在 iPad 上测试!"
    val mixedPieces = voicePieces(mixed)
    assertEquals(mixed, mixedPieces.joinToString(""))
    assertTrue(mixedPieces.none { it.startsWith(',') || it.startsWith('!') })
    assertEquals("bug" to ", ", splitMark("bug, "))
    assertEquals("好" to "。", splitMark("好。"))
  }

  @Test fun insertingAndRemovingWordsDoesNotReplaySuffix() {
    val draft = VoiceDraft(sessionKey = "s1")
    draft.motion = false
    draft.start(silent = true)
    draft.hear(DictationEvent.Listening)
    draft.hear(DictationEvent.Text("这个设置页面很好"))
    val original = draft.words.map { it.id }

    draft.hear(DictationEvent.Text("这个设置页面不是很好"))
    val inserted = draft.words.filter { it.id !in original }
    assertEquals("不是", inserted.joinToString("") { it.text })
    assertTrue(inserted.all { !it.rises })
    assertEquals(original, draft.words.filter { it.id in original }.map { it.id })

    draft.hear(DictationEvent.Text("这个设置页面很好"))
    assertEquals(original, draft.words.map { it.id })
  }

  @Test fun onlyNewTailRisesAfterCorrectionsAndPunctuationStaysStable() {
    val draft = VoiceDraft(sessionKey = "s1")
    draft.motion = false
    draft.start(silent = true)
    draft.hear(DictationEvent.Listening)
    draft.hear(DictationEvent.Text("check the bag and run tests"))
    val original = draft.words.map { it.id }

    draft.hear(DictationEvent.Text("check the bug, and run all tests again"))
    // Original words (including in-place corrected `bag` -> `bug, `) keep their exact ids
    assertEquals(original, draft.words.filter { it.id in original }.map { it.id })
    // Only the newly appended tail word rises; mid-sentence `all ` fades in place
    assertEquals(listOf("again"), draft.words.filter { it.id !in original && it.rises }.map { it.text })
    assertEquals(listOf("all "), draft.words.filter { it.id !in original && !it.rises }.map { it.text })
    assertEquals(draft.said, draft.words.joinToString("") { it.text })

    val ids = draft.words.map { it.id }
    draft.hear(DictationEvent.Text(draft.said))
    assertEquals(ids, draft.words.map { it.id })

    draft.finish(VoiceEnd.Edit, silent = true)
    assertTrue(draft.words.isEmpty())
    assertEquals(VoiceEnd.Edit, draft.taken?.end)
  }

  @Test fun sendWaitsForLastWordsAndNeverDoubleSends() {
    val engine = RecordingEngine()
    val draft = VoiceDraft(sessionKey = "chat-42", engine = engine)
    draft.motion = false
    draft.start(language = "en-US", words = listOf("Acpira"))
    assertEquals("en-US", engine.startedLanguage)
    assertEquals(listOf("Acpira"), engine.startedWords)

    draft.hear(DictationEvent.Listening)
    draft.hear(DictationEvent.Text("Run the"))
    draft.finish(VoiceEnd.Send)
    assertEquals(VoicePhase.Ending, draft.phase)
    assertEquals(1, engine.stopCalls)
    assertNull(draft.taken)

    // Second tap on Send while Ending is ignored
    draft.finish(VoiceEnd.Send)
    assertEquals(1, engine.stopCalls)

    // Final words arrive after stopListening, then Ended settles the send
    draft.hear(DictationEvent.Text("Run the tests"))
    draft.hear(DictationEvent.Ended)
    val taken = assertNotNull(draft.taken)
    assertEquals("chat-42", taken.sessionKey)
    assertEquals("Run the tests", taken.text)
    assertEquals(VoiceEnd.Send, taken.end)
    assertEquals(VoicePhase.Off, draft.phase)

    draft.consumeTaken(taken.id)
    assertNull(draft.taken)
  }

  @Test fun unaskedEndAndFailureAlwaysFallBackToEditNeverAutoSend() {
    val unasked = VoiceDraft(sessionKey = "s1")
    unasked.motion = false
    unasked.start(silent = true)
    unasked.hear(DictationEvent.Listening)
    unasked.hear(DictationEvent.Text("Keep this in draft"))
    unasked.hear(DictationEvent.Ended)
    assertEquals(VoiceEnd.Edit, unasked.taken?.end)
    assertEquals("Keep this in draft", unasked.taken?.text)

    val failed = VoiceDraft(sessionKey = "s1")
    failed.motion = false
    failed.start(silent = true)
    failed.hear(DictationEvent.Listening)
    failed.hear(DictationEvent.Text("Partial before error"))
    failed.hear(DictationEvent.Failed(DictationFailure.Unavailable))
    assertEquals(VoiceEnd.Edit, failed.taken?.end)
    assertEquals("Partial before error", failed.taken?.text)
    assertEquals(DictationFailure.Unavailable, failed.failure)
  }

  @Test fun silenceCancelAndImmediateDisposeLeaveNothingAndIgnoreLateEvents() {
    val silentEnd = VoiceDraft(sessionKey = "s1")
    silentEnd.motion = false
    silentEnd.start(silent = true)
    silentEnd.hear(DictationEvent.Listening)
    silentEnd.hear(DictationEvent.Ended)
    assertNull(silentEnd.taken)
    assertEquals(VoicePhase.Off, silentEnd.phase)

    val engine = RecordingEngine()
    val dropped = VoiceDraft(sessionKey = "s1", engine = engine)
    dropped.motion = false
    dropped.start()
    dropped.hear(DictationEvent.Listening)
    dropped.hear(DictationEvent.Text("Never mind"))
    dropped.drop()
    assertEquals(1, engine.cancelCalls)
    // Late recognizer callbacks after cancel do nothing
    dropped.hear(DictationEvent.Text("Never mind that"))
    dropped.hear(DictationEvent.Ended)
    assertNull(dropped.taken)
    assertFalse(dropped.on)
    assertTrue(dropped.words.isEmpty())

    // Synchronous teardown clears pending taken/failure so switching sessions cannot leak
    val switched = VoiceDraft(sessionKey = "sA", engine = engine)
    switched.motion = false
    switched.start()
    switched.hear(DictationEvent.Listening)
    switched.hear(DictationEvent.Text("Draft for A"))
    switched.hear(DictationEvent.Ended)
    assertNotNull(switched.taken)
    switched.dropImmediate()
    assertNull(switched.taken)
    assertNull(switched.failure)
    assertEquals(VoicePhase.Off, switched.phase)
  }

  @OptIn(ExperimentalCoroutinesApi::class)
  @Test fun animatedDropCompletesAndNewStartCancelsPendingDrop() = runTest {
    val engine = RecordingEngine()
    val draft = VoiceDraft(sessionKey = "s1", engine = engine)
    draft.motion = true
    draft.start()
    draft.hear(DictationEvent.Listening)
    draft.hear(DictationEvent.Text("hello"))
    draft.drop(this)
    assertEquals(VoicePhase.Dropping, draft.phase)
    // Restarting before drop finishes must not be cleared by the old drop job
    draft.start()
    draft.hear(DictationEvent.Listening)
    draft.hear(DictationEvent.Text("fresh"))
    advanceTimeBy(500L)
    assertEquals(VoicePhase.Listening, draft.phase)
    assertEquals("fresh", draft.said)
  }

  @Test fun middleInsertDelayWaitsUntilGlidingSuffixClearsSlot() {
    val opacity = TargetBasedAnimation(VoiceMotion.insert(), Float.VectorConverter, 0f, 1f)
    val travel = TargetBasedAnimation(VoiceMotion.glide(), Float.VectorConverter, 0f, 1f)
    // “很好” must have vacated the two slots where “不是” becomes visible.
    val visible = (0L..opacity.durationNanos step 1_000_000L).first { opacity.getValueFromNanos(it) >= 0.05f }
    assertTrue(travel.getValueFromNanos(visible) > 0.95f)
  }

  @Test fun voiceFlightMatchesExistingAndNewSessionTargets() {
    val flight = VoiceFlight()
    val start = Rect(40f, 700f, 340f, 780f)
    flight.launch(VoiceFlightPrompt("Go on", fromIndex = 4, sessionId = "s1"), start = start, motion = true)
    assertTrue(flight.carries("s1", "Go on", 4))
    assertFalse(flight.carries("s1", "Go on", 2))
    assertFalse(flight.carries("s2", "Go on", 4))
    assertFalse(flight.carries("s1", "Go on", null))
    assertTrue(flight.holdsAgent("s1", 5))
    assertFalse(flight.holdsAgent("s1", 3))
    assertFalse(flight.holdsAgent("s2", 5))

    // New-session flight matches only turn 0 of the incoming chat and holds turn 1+ until landed
    flight.launch(VoiceFlightPrompt("First spoken prompt", fromIndex = 0, sessionId = null), start = start, motion = true)
    assertTrue(flight.carries("chat-new", "First spoken prompt", 0))
    assertFalse(flight.carries("chat-new", "First spoken prompt", 1))
    assertTrue(flight.holdsAgent("chat-new", 1))
    assertFalse(flight.holdsAgent("chat-new", 0))

    flight.reportTarget(Rect(40f, 120f, 340f, 200f))
    assertNotNull(flight.target)
    flight.revealCard()
    assertTrue(flight.tracks("chat-new", "First spoken prompt", 0))
    assertFalse(flight.carries("chat-new", "First spoken prompt", 0))
    assertFalse(flight.holdsAgent("chat-new", 1))
    flight.cancel()
    assertFalse(flight.tracks("chat-new", "First spoken prompt", 0))
  }

  private class RecordingEngine : DictationEngine {
    override var onEvent: (DictationEvent) -> Unit = {}
    var startedLanguage: String? = null
    var startedWords: List<String> = emptyList()
    var stopCalls = 0
    var cancelCalls = 0

    override fun start(language: String?, words: List<String>) {
      startedLanguage = language
      startedWords = words
    }

    override fun stop() {
      stopCalls += 1
    }

    override fun cancel() {
      cancelCalls += 1
    }
  }
}
