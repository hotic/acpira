package cc.hotic.acpira.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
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
 * Voice input (apps/ios Settings/VoiceSettings.swift): the switch, what recognizes speech, and the spoken language in one
 * section (picking an offline language downloads its pack in place with a trailing progress ring). This phone's own,
 * apart from the paired computer's voice settings, whose dictionary alone applies here too
 */
@Composable
internal fun VoiceSections(model: AppModel) {
  val voice = model.voice
  val models = voice.offline
  // A phone without a recognizer, in a build without the offline model: nothing to set
  if (!models.usable && models.packs.isEmpty()) return
  // The offline model picked here before it has a pack: its language row shows, and the system's recognizer hears until one is there
  var picking by remember { mutableStateOf(false) }
  val pending = models.engine == VoiceEngine.System && models.picked == VoiceEngine.Local &&
    (picking || models.progress.isNotEmpty() || models.failed.isNotEmpty())
  val needsPack = !models.usable
  val active = voice.enabled && !needsPack
  val engine = if (pending || needsPack) VoiceEngine.Local else models.engine
  val selectedPack = models.selected?.pack
  val footer = when {
    engine == VoiceEngine.Local && selectedPack != null && selectedPack.id in models.failed -> t("voice.pack.failed")
    needsPack -> t("settings.voice.needsPack")
    !active || models.packs.isEmpty() -> null
    pending -> t("settings.voice.engine.untilPack")
    engine == VoiceEngine.Local -> t("settings.voice.engine.localDesc")
    // The table's line about the system's recognizer is about Apple's
    else -> null
  }
  FormSection(t("settings.group.input"), footer = footer) {
    SwitchRow(t("voice.start"), active, tag = "settings.voiceInput", enabled = !needsPack, onChange = voice::pickEnabled)
    if (!active && !needsPack) return@FormSection
    // A build without the offline model leaves nothing to pick, as does a phone without a recognizer of its own
    if (active && models.packs.isNotEmpty() && models.hasSystem) {
      RowRule()
      PickRow(
        t("settings.voice.engine"), engine.id, VoiceEngine.entries.map { it.id },
        name = { t("settings.voice.engine.$it") }, tag = "settings.voiceEngine",
        onPick = { id ->
          val picked = VoiceEngine.entries.first { it.id == id }
          picking = picked == VoiceEngine.Local
          models.pickEngine(picked)
          if (picked == VoiceEngine.Local) {
            val pack = models.selected?.pack
            if (pack != null && !pack.installed && pack.id !in models.progress) models.download(pack.id)
          }
        },
      )
    }
    if (engine == VoiceEngine.Local) OfflineLanguage(models) { picking = false } else if (active) SystemLanguage(model)
  }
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

/** Every language of every offline pack in one row; downloading or failure renders inline in the trailing slot */
@Composable
private fun OfflineLanguage(models: OfflineModels, onCancel: () -> Unit) {
  val selected = models.selected ?: return
  val choices = models.packs.flatMap { pack ->
    pack.langs.map { lang -> Triple(lang, if (pack.langs.size > 1) spokenName(lang) else packName(pack), pack) }
  }
  val label = choices.firstOrNull { it.first == selected.lang }?.second ?: spokenName(selected.lang)
  val part = models.progress[selected.pack.id]
  RowRule()
  when {
    part != null -> {
      val cancel = t("voice.pack.cancel")
      FormRow(t("settings.voice.language"), Modifier.testTag("voice.pack:${selected.pack.id}")) {
        Text(label, color = Palette.fg2, fontSize = Type.text1)
        // Circular download ring with a centred stop square, its touch target reaching into the row's padding
        IconButton(
          onClick = { models.cancelDownload(selected.pack.id); onCancel() },
          modifier = Modifier.offset(x = (Metrics.ctlSm - Metrics.iconCtl) / 2).size(Metrics.ctlSm).testTag("voice.pack.cancel").semantics { contentDescription = cancel },
        ) {
          Box(contentAlignment = Alignment.Center) {
            DownloadRing(part, side = Metrics.iconCtl, tint = Palette.fg1)
            Box(Modifier.size(Metrics.iconCtl / 3).background(Palette.fg1, RoundedCornerShape(Metrics.iconCtl / 12)))
          }
        }
      }
    }
    selected.pack.id in models.failed -> {
      val retry = t("common.retry")
      val cancel = t("common.cancel")
      FormRow(t("settings.voice.language"), Modifier.testTag("voice.pack:${selected.pack.id}")) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(Metrics.s1),
          modifier = Modifier.clickable(onClickLabel = retry) { models.download(selected.pack.id) }.testTag("voice.pack.retry"),
        ) {
          Text(retry, color = Palette.fg1, fontSize = Type.text1)
          Lucide("rotateCw", Palette.fg1, size = Metrics.icon)
        }
        IconButton(
          onClick = { models.cancelDownload(selected.pack.id); onCancel() },
          modifier = Modifier.offset(x = (Metrics.ctlSm - Metrics.icon) / 2).size(Metrics.ctlSm).testTag("voice.pack.cancel").semantics { contentDescription = cancel },
        ) {
          Lucide("x", Palette.fg2, size = Metrics.icon)
        }
      }
    }
    else -> {
      var open by remember { mutableStateOf(false) }
      FormRow(t("settings.voice.language"), Modifier.clickable { open = true }.testTag("settings.voiceLanguage")) {
        Box {
          Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Metrics.s1)) {
            Text(label, color = Palette.fg2, fontSize = Type.text1)
            Lucide("chevronsUpDown", Palette.fg3, size = Metrics.chevron)
          }
          AppMenu(expanded = open, onDismiss = { open = false }) {
            for ((lang, name, pack) in choices) {
              AppMenuItem(
                name,
                subtitle = if (pack.installed) null else t("settings.voice.language.download", "size" to packSize(pack)),
                checked = lang == selected.lang,
                onClick = { open = false; models.chooseLanguage(lang) },
                modifier = Modifier.testTag("settings.voiceLanguage:$lang"),
              )
            }
          }
        }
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
