package cc.hotic.acpira.store

import cc.hotic.acpira.logic.DictationText
import java.io.IOException
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Test
import kotlin.math.sin
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Which recognizer and which pack a take uses (apps/ios DictationTests.swift `OfflineModelsTests`) */
@OptIn(ExperimentalCoroutinesApi::class)
class OfflineModelsTest {
  private class Shelf(val here: MutableSet<String>) : OfflineVoice {
    override fun packs() = listOf(
      Triple("zh", listOf("zh"), listOf("en")),
      Triple("en-ru-uk", listOf("en", "ru", "uk"), emptyList()),
      Triple("fr-de", listOf("fr", "de"), emptyList()),
    ).map { (id, langs, also) -> VoicePack(id, langs, also, 39_000_000, id in here) }

    override suspend fun download(pack: String, progress: (Float) -> Unit) {
      progress(0.5f)
      if (pack == "fr-de") throw IOException("offline")
      if (pack == "en-ru-uk") awaitCancellation()
      here.add(pack)
    }
    override fun remove(pack: String) { here.remove(pack) }
    override fun listen(options: OfflineTakeOptions): OfflineTake = error("not here")
  }

  private class Kept : OfflineModels.Kept {
    val map = HashMap<String, String?>()
    override fun get(key: String) = map[key]
    override fun set(key: String, value: String?) { map[key] = value }
  }

  private fun TestScope.models(vararg here: String, system: Boolean = true, kept: Kept = Kept()): OfflineModels {
    val made = OfflineModels(system, kept, this, StandardTestDispatcher(testScheduler)) { "zh-CN" }
    made.load { Shelf(here.toMutableSet()) }
    runCurrent()
    return made
  }

  @Test fun theSystemHearsUntilAPackIsThere() = runTest {
    val kept = Kept()
    val m = models(kept = kept)
    assertTrue(m.usable && m.picked == VoiceEngine.Local && m.engine == VoiceEngine.System)
    assertEquals("zh", m.needed?.id)
    m.download("zh")
    assertEquals(0f, m.progress["zh"])
    runCurrent()
    assertTrue(m.progress.isEmpty() && m.engine == VoiceEngine.Local)
    assertEquals("zh", m.spoken?.lang)
    m.pickEngine(VoiceEngine.System)
    assertEquals(VoiceEngine.System, m.engine)
    assertEquals(VoiceEngine.System, models("zh", kept = kept).picked)
    m.remove("zh")
    runCurrent()
    assertNull(m.spoken)
  }

  @Test fun withoutASystemRecognizerAPackComesFirst() = runTest {
    assertFalse(models(system = false).usable)
    val m = models("zh", system = false)
    m.pickEngine(VoiceEngine.System)
    assertTrue(m.usable && m.engine == VoiceEngine.Local)
  }

  @Test fun anotherPackServesForAMissingOne() = runTest {
    val m = models("fr-de")
    m.pickLanguage("ja")
    assertEquals("fr", m.spoken?.lang)
    m.pickLanguage("de")
    assertEquals("de", m.spoken?.lang)
  }

  @Test fun aFailedDownloadSaysSoAndACancelledOneDoesNot() = runTest {
    val m = models()
    m.download("fr-de")
    m.download("en-ru-uk")
    runCurrent()
    assertEquals(setOf("fr-de"), m.failed)
    assertEquals(0.5f, m.progress["en-ru-uk"])
    m.cancelDownload("en-ru-uk")
    // Started again before the first has noticed: the first ending touches nothing of the second
    m.download("en-ru-uk")
    runCurrent()
    assertEquals(0.5f, m.progress["en-ru-uk"])
    m.cancelDownload("en-ru-uk")
    runCurrent()
    assertTrue(m.progress.isEmpty() && m.failed == setOf("fr-de"))
  }

  @Test fun choosingAMissingLanguageDownloadsAndRevertsOnCancel() = runTest {
    val m = models("zh")
    assertEquals("zh", m.selected?.lang)
    m.chooseLanguage("ru")
    runCurrent()
    assertEquals("en-ru-uk", m.selected?.pack?.id)
    assertEquals("ru", m.selected?.lang)
    assertEquals("zh", m.spoken?.pack?.id)
    m.cancelDownload("en-ru-uk")
    runCurrent()
    assertEquals("zh", m.selected?.lang)
    m.chooseLanguage("fr")
    runCurrent()
    assertEquals(setOf("fr-de"), m.failed)
    assertEquals("fr", m.selected?.lang)
    assertEquals("zh", m.spoken?.lang)
    m.chooseLanguage("zh")
    assertEquals("zh", m.selected?.lang)
  }

  @Test fun chineseIsWrittenAsTheAppIs() {
    assertTrue(OfflineModels.simplified("zh-CN", listOf("zh-Hant-TW")))
    assertFalse(OfflineModels.simplified("zh-TW", emptyList()))
    assertFalse(OfflineModels.simplified("en", listOf("en-US", "zh-Hant-HK")))
    assertTrue(OfflineModels.simplified("en", listOf("en-US")))
  }

  @Test fun loudnessRunsFromSilenceToAShout() {
    assertEquals(0f, DictationText.loudness(FloatArray(640)))
    assertEquals(0f, DictationText.loudness(FloatArray(0)))
    val tone = { peak: Float -> FloatArray(640) { peak * sin(it * 0.2f) } }
    assertEquals(1f, DictationText.loudness(tone(0.9f)))
    assertTrue(DictationText.loudness(tone(0.05f)) in 0.3f..0.7f)
  }
}
