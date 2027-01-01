import AcpiraDesign
import AcpiraSync
import SwiftUI

// Voice input, the desktop's groups (VoiceSettings.tsx) as system form sections: the switch, what recognizes speech and
// in which language, then the packs of the offline model. The dictionary stays on the computer and applies here too

struct VoiceSettingsSections: View {
  @AppStorage(Prefs.voiceInput) private var voiceInput = true
  @State private var language = Dictation.language ?? ""
  /// The offline model picked here before it has a pack: the packs show, and the system's recognizer hears until one is there
  @State private var picking = false
  private var models: OfflineModels { .shared }

  private var pending: Bool {
    models.engine == .system && models.picked == .local && (picking || !models.progress.isEmpty || !models.failed.isEmpty)
  }

  var body: some View {
    let needsPack = !models.usable
    let active = voiceInput && !needsPack
    let engine: VoiceEngine = pending || needsPack ? .local : models.engine
    Section {
      Toggle(t("voice.start"), isOn: Binding(get: { active }, set: { voiceInput = $0 })).tint(.green).disabled(needsPack)
      if active {
        // A build without the offline model leaves nothing to pick, as does a phone without a recognizer of its own
        if !models.packs.isEmpty, models.hasSystem {
          Picker(t("settings.voice.engine"), selection: Binding(get: { engine }, set: {
            picking = $0 == .local
            models.picked = $0
          })) {
            Text(web: t("settings.voice.engine.local"), paragraph: false).tag(VoiceEngine.local)
            Text(web: t("settings.voice.engine.system"), paragraph: false).tag(VoiceEngine.system)
          }
        }
        if engine == .local { PackPicker() } else { systemLanguage }
      }
    } header: {
      Text(web: t("settings.group.voice"))
    } footer: {
      if needsPack {
        Text(web: t("settings.voice.needsPack"))
      } else if active, !models.packs.isEmpty {
        Text(web: t(pending ? "settings.voice.engine.untilPack" : engine == .local ? "settings.voice.engine.localDesc" : "settings.voice.engine.systemDesc"))
      }
    }
    if (active || needsPack) && engine == .local && !models.packs.isEmpty { PacksSection() }
  }

  /// One of the phone's own languages; a single one leaves nothing to pick
  @ViewBuilder private var systemLanguage: some View {
    if Dictation.languages.count > 1 {
      Picker(t("settings.voice.language"), selection: Binding(get: { language }, set: { id in
        Dictation.pick(id)
        language = id
      })) {
        ForEach(Dictation.languages, id: \.self) { Text(verbatim: spokenName($0)).tag($0) }
      }
    }
  }
}

/// The pack in use. One of several languages cannot tell them apart, so each of them is a choice
private struct PackPicker: View {
  private var models: OfflineModels { .shared }

  var body: some View {
    let choices = models.packs.filter(\.installed).flatMap { pack in
      pack.langs.map { (lang: $0, name: pack.langs.count > 1 ? spokenName($0) : packName(pack)) }
    }
    if choices.count > 1, let spoken = models.spoken {
      Picker(t("settings.voice.pack"), selection: Binding(get: { spoken.lang }, set: { models.language = $0 })) {
        ForEach(choices, id: \.lang) { Text(verbatim: $0.name).tag($0.lang) }
      }
    }
  }
}

/// The packs on this phone, and the one voice input still needs; the others wait in the menu
private struct PacksSection: View {
  private var models: OfflineModels { .shared }

  private func here(_ pack: VoicePack) -> Bool {
    pack.installed || models.progress[pack.id] != nil || models.failed.contains(pack.id) || pack.id == models.needed?.id
  }

  var body: some View {
    let more = models.packs.filter { !here($0) }
    Section {
      ForEach(models.packs.filter(here)) { PackRow(pack: $0) }
      if !more.isEmpty {
        Menu {
          ForEach(more) { pack in
            Button { models.download(pack.id) } label: {
              Text(verbatim: packName(pack))
              Text(verbatim: packSize(pack))
            }
          }
        } label: {
          Label(t("settings.voice.packs.add"), systemImage: "plus")
        }
      }
    } header: {
      Text(web: t("settings.voice.packs"))
    }
  }
}

/// The languages, then the size or how far the download is, then the one thing to do about it. A pack on the phone goes
/// with a swipe, as a source's model does
private struct PackRow: View {
  let pack: VoicePack
  private var models: OfflineModels { .shared }

  var body: some View {
    let name = packName(pack)
    if let part = models.progress[pack.id] {
      LabeledContent(name) {
        HStack(spacing: Metrics.s3) {
          ProgressView(value: part).frame(width: Metrics.packBar)
          Button { models.cancelDownload(pack.id) } label: { Image(systemName: "xmark.circle.fill") }
            .buttonStyle(.borderless)
            .foregroundStyle(Palette.fg3)
            .accessibilityLabel(t("voice.pack.cancel"))
        }
      }
    } else if pack.installed {
      LabeledContent(name, value: packSize(pack))
        .swipeActions {
          Button(role: .destructive) { models.remove(pack.id) } label: { Label(t("common.remove"), systemImage: "trash") }.tint(.red)
        }
    } else {
      let failed = models.failed.contains(pack.id)
      Button { models.download(pack.id) } label: {
        LabeledContent(name) {
          HStack(spacing: Metrics.s3) {
            Text(verbatim: failed ? t("voice.pack.failed") : packSize(pack)).foregroundStyle(.secondary)
            Image(systemName: failed ? "arrow.clockwise" : "arrow.down.circle").foregroundStyle(Palette.fg1)
          }
        }
      }
      .foregroundStyle(Palette.fg1)
      .accessibilityHint(t(failed ? "common.retry" : "voice.pack.download"))
    }
  }
}

private func spokenName(_ id: String) -> String {
  let locale = Locale(identifier: L10n.locale)
  let name = locale.localizedString(forIdentifier: id) ?? id
  return name.prefix(1).uppercased(with: locale) + name.dropFirst()
}

private func packName(_ pack: VoicePack) -> String { (pack.langs + pack.also).map(spokenName).joined(separator: t("common.listSep")) }

/// Whole megabytes, as the desktop counts
private func packSize(_ pack: VoicePack) -> String { "\(max(1, Int((Double(pack.bytes) / 1_000_000).rounded()))) MB" }
