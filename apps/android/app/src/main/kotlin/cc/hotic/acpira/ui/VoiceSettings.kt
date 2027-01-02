package cc.hotic.acpira.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.i18n.L10n
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.DictationText
import cc.hotic.acpira.store.AndroidDictation
import cc.hotic.acpira.store.AppModel
import cc.hotic.acpira.store.OfflineModels
import cc.hotic.acpira.store.VoiceEngine
import cc.hotic.acpira.store.VoicePack
import java.util.Locale
import kotlin.math.roundToInt

/**
 * Voice input (apps/ios Settings/VoiceSettings.swift): the switch, what recognizes speech and in which language, then the
 * packs of the offline model. This phone's own, apart from the paired computer's voice settings, whose dictionary alone
 * applies here too
 */
@Composable
internal fun VoiceSections(model: AppModel) {
  val voice = model.voice
  val models = voice.offline
  // A phone without a recognizer, in a build without the offline model: nothing to set
  if (!models.usable && models.packs.isEmpty()) return
  // The offline model picked here before it has a pack: the packs show, and the system's recognizer hears until one is there
  var picking by remember { mutableStateOf(false) }
  val pending = models.engine == VoiceEngine.System && models.picked == VoiceEngine.Local &&
    (picking || models.progress.isNotEmpty() || models.failed.isNotEmpty())
  val needsPack = !models.usable
  val active = voice.enabled && !needsPack
  val engine = if (pending || needsPack) VoiceEngine.Local else models.engine
  val footer = when {
    needsPack -> t("settings.voice.needsPack")
    !active || models.packs.isEmpty() -> null
    pending -> t("settings.voice.engine.untilPack")
    engine == VoiceEngine.Local -> t("settings.voice.engine.localDesc")
    // The table's line about the system's recognizer is about Apple's
    else -> null
  }
  FormSection(t("settings.group.input"), footer = footer) {
    SwitchRow(t("voice.start"), active, tag = "settings.voiceInput", enabled = !needsPack, onChange = voice::pickEnabled)
    if (!active) return@FormSection
    // A build without the offline model leaves nothing to pick, as does a phone without a recognizer of its own
    if (models.packs.isNotEmpty() && models.hasSystem) {
      RowRule()
      PickRow(
        t("settings.voice.engine"), engine.id, VoiceEngine.entries.map { it.id },
        name = { t("settings.voice.engine.$it") }, tag = "settings.voiceEngine",
        onPick = { id ->
          val picked = VoiceEngine.entries.first { it.id == id }
          picking = picked == VoiceEngine.Local
          models.pickEngine(picked)
        },
      )
    }
    if (engine == VoiceEngine.Local) PackPick(models) else SystemLanguage(model)
  }
  if ((active || needsPack) && engine == VoiceEngine.Local && models.packs.isNotEmpty()) PacksSection(models)
}

/** The language the system's recognizer is told */
@Composable
private fun SystemLanguage(model: AppModel) {
  val picked = model.voice.language
  val options = remember(picked) {
    val spoken = DictationText.spokenLanguages(AndroidDictation.systemPreferredLanguages(), L10n.locales)
    (listOf("auto") + spoken + listOfNotNull(picked.takeIf { it != "auto" })).distinct()
  }
  RowRule()
  PickRow(
    t("settings.voice.language"), picked, options,
    name = { if (it == "auto") t("settings.voice.language.auto") else spokenName(it) },
    tag = "settings.voiceLanguage", onPick = model.voice::pickLanguage,
  )
}

/** The pack in use. One of several languages cannot tell them apart, so each of them is a choice */
@Composable
private fun PackPick(models: OfflineModels) {
  val names = models.packs.filter { it.installed }
    .flatMap { pack -> pack.langs.map { it to if (pack.langs.size > 1) spokenName(it) else packName(pack) } }.toMap()
  val spoken = models.spoken
  if (names.size < 2 || spoken == null) return
  RowRule()
  PickRow(
    t("settings.voice.pack"), spoken.lang, names.keys.toList(),
    name = { names[it] ?: it }, tag = "settings.voicePack", onPick = models::pickLanguage,
  )
}

/** The packs on this phone, and the one voice input still needs; the others wait in the menu */
@Composable
private fun PacksSection(models: OfflineModels) {
  val (here, more) = models.packs.partition {
    it.installed || it.id in models.progress || it.id in models.failed || it.id == models.needed?.id
  }
  FormSection(t("settings.voice.packs")) {
    here.forEachIndexed { i, pack ->
      key(pack.id) {
        if (i > 0) RowRule()
        PackRow(pack, models)
      }
    }
    if (more.isNotEmpty()) {
      var open by remember { mutableStateOf(false) }
      if (here.isNotEmpty()) RowRule()
      Box {
        ActionRow(t("settings.voice.packs.add"), "plus", tag = "voice.packs.add") { open = true }
        AppMenu(expanded = open, onDismiss = { open = false }) {
          for (pack in more) {
            AppMenuItem(
              packName(pack), onClick = { open = false; models.download(pack.id) }, subtitle = packSize(pack),
              modifier = Modifier.testTag("voice.packs.add:${pack.id}"),
            )
          }
        }
      }
    }
  }
}

/** The languages, then the size or how far the download is. A tap fetches a missing pack and opens the menu of one that is here */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun PackRow(pack: VoicePack, models: OfflineModels) {
  val name = packName(pack)
  val tag = Modifier.testTag("voice.pack:${pack.id}")
  val part = models.progress[pack.id]
  when {
    part != null -> FormRow(name, tag) {
      // Without Material's dot at the track's end, which reads as a speck of progress
      LinearProgressIndicator(
        progress = { part }, color = Palette.fg1, trackColor = Palette.line, drawStopIndicator = {}, modifier = Modifier.width(Metrics.packBar),
      )
      val cancel = t("voice.pack.cancel")
      // The glyph ends on the values' edge, its touch target reaching into the row's padding
      IconButton(
        onClick = { models.cancelDownload(pack.id) },
        modifier = Modifier.offset(x = (Metrics.ctlSm - Metrics.icon) / 2).size(Metrics.ctlSm).testTag("voice.pack.cancel").semantics { contentDescription = cancel },
      ) {
        Lucide("x", Palette.fg2, size = Metrics.icon)
      }
    }
    pack.installed -> {
      var menu by remember { mutableStateOf(false) }
      Box {
        FormRow(name, Modifier.combinedClickable(onClick = { menu = true }, onLongClick = { menu = true }).then(tag)) {
          Text(packSize(pack), color = Palette.fg2, fontSize = Type.text1)
        }
        AppMenu(expanded = menu, onDismiss = { menu = false }) {
          AppMenuItem(
            t("common.remove"), onClick = { menu = false; models.remove(pack.id) }, danger = true,
            icon = { MenuGlyph("trash2", danger = true) }, modifier = Modifier.testTag("voice.pack.remove"),
          )
        }
      }
    }
    else -> {
      val failed = pack.id in models.failed
      FormRow(name, Modifier.clickable(onClickLabel = t(if (failed) "common.retry" else "voice.pack.download")) { models.download(pack.id) }.then(tag)) {
        Text(if (failed) t("voice.pack.failed") else packSize(pack), color = Palette.fg2, fontSize = Type.text1)
        Lucide(if (failed) "rotateCw" else "download", Palette.fg1, size = Metrics.icon)
      }
    }
  }
}

private fun spokenName(id: String): String {
  val locale = Locale.forLanguageTag(L10n.locale)
  return Locale.forLanguageTag(id).getDisplayName(locale)
    .replaceFirstChar { if (it.isLowerCase()) it.titlecase(locale) else it.toString() }.ifBlank { id }
}

private fun packName(pack: VoicePack): String = (pack.langs + pack.also).joinToString(t("common.listSep"), transform = ::spokenName)

/** Whole megabytes, as the desktop counts */
private fun packSize(pack: VoicePack): String = "${(pack.bytes / 1_000_000.0).roundToInt().coerceAtLeast(1)} MB"
