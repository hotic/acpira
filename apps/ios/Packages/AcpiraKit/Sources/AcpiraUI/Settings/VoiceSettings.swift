import AcpiraDesign
import AcpiraSync
import SwiftUI

// Voice input, the desktop's layout (VoiceSettings.tsx) as one system form section: the switch, what recognizes speech,
// and the spoken language (picking an offline language downloads its pack when missing). The dictionary stays on the
// computer and applies here too

struct VoiceSettingsSections: View {
  @AppStorage(Prefs.voiceInput) private var voiceInput = true
  @State private var language = Dictation.language ?? ""
  /// The offline model picked here before it has a pack: its language row shows, and the system's recognizer hears until one is there
  @State private var picking = false
  private var models: OfflineModels { .shared }

  private var pending: Bool {
    models.engine == .system && models.picked == .local && (picking || !models.progress.isEmpty || !models.failed.isEmpty)
  }

  var body: some View {
    if models.usable || !models.packs.isEmpty {
      let needsPack = !models.usable
      let active = voiceInput && !needsPack
      let engine: VoiceEngine = pending || needsPack ? .local : models.engine
      Section {
        Toggle(t("voice.start"), isOn: Binding(get: { active }, set: { voiceInput = $0 })).tint(.green).disabled(needsPack)
        if active || needsPack {
          // A build without the offline model leaves nothing to pick, as does a phone without a recognizer of its own
          if active, !models.packs.isEmpty, models.hasSystem {
            Picker(t("settings.voice.engine"), selection: Binding(get: { engine }, set: {
              picking = $0 == .local
              models.picked = $0
              if $0 == .local, let pack = models.selected?.pack, !pack.installed, models.progress[pack.id] == nil {
                models.download(pack.id)
              }
            })) {
              Text(web: t("settings.voice.engine.local"), paragraph: false).tag(VoiceEngine.local)
              Text(web: t("settings.voice.engine.system"), paragraph: false).tag(VoiceEngine.system)
            }
          }
          if engine == .local { offlineLanguage } else if active { systemLanguage }
        }
      } header: {
        Text(web: t("settings.group.input"))
      } footer: {
        if let pack = models.selected?.pack, engine == .local, models.failed.contains(pack.id) {
          Text(web: t("voice.pack.failed"))
        } else if needsPack {
          Text(web: t("settings.voice.needsPack"))
        } else if active, !models.packs.isEmpty {
          Text(web: t(pending ? "settings.voice.engine.untilPack" : engine == .local ? "settings.voice.engine.localDesc" : "settings.voice.engine.systemDesc"))
        }
      }
    }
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

  /// Every language of every offline pack in one row: picking an uninstalled language downloads it in place with a
  /// trailing circular progress ring (Apple Settings pattern) so the section never grows or shifts below
  @ViewBuilder private var offlineLanguage: some View {
    if let selected = models.selected {
      let choices = models.packs.flatMap { pack in
        pack.langs.map { (lang: $0, name: pack.langs.count > 1 ? spokenName($0) : packName(pack), pack: pack) }
      }
      let currentName = choices.first { $0.lang == selected.lang }?.name ?? spokenName(selected.lang)
      if let part = models.progress[selected.pack.id] {
        LabeledContent(t("settings.voice.language")) {
          HStack(spacing: Metrics.s2) {
            Text(verbatim: currentName).foregroundStyle(.secondary)
            DownloadCancelRing(fraction: part) {
              models.cancelDownload(selected.pack.id)
              picking = false
            }
          }
        }
      } else if models.failed.contains(selected.pack.id) {
        LabeledContent(t("settings.voice.language")) {
          HStack(spacing: Metrics.s3) {
            Button { models.download(selected.pack.id) } label: {
              HStack(spacing: Metrics.s1) {
                Text(verbatim: t("common.retry")).foregroundStyle(Palette.fg1)
                Image(systemName: "arrow.clockwise").foregroundStyle(Palette.fg1)
              }
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(t("common.retry"))
            Button {
              models.cancelDownload(selected.pack.id)
              picking = false
            } label: { Image(systemName: "xmark.circle.fill") }
              .buttonStyle(.borderless)
              .foregroundStyle(Palette.fg3)
              .accessibilityLabel(t("common.cancel"))
          }
        }
      } else {
        Picker(t("settings.voice.language"), selection: Binding(get: { selected.lang }, set: { models.chooseLanguage($0) })) {
          ForEach(choices, id: \.lang) { item in
            Button {} label: {
              Text(verbatim: item.name)
              if !item.pack.installed {
                Text(verbatim: t("settings.voice.language.download", ["size": packSize(item.pack)]))
              }
            }
            .tag(item.lang)
          }
        }
      }
    }
  }
}

/// Circular download meter with a centred stop square (iOS Settings / Siri voice style); tapping cancels the download
private struct DownloadCancelRing: View {
  let fraction: Double
  let onCancel: () -> Void

  var body: some View {
    let side = Metrics.iconCtl
    Button(action: onCancel) {
      ZStack {
        DownloadRing(fraction: fraction, side: side)
        RoundedRectangle(cornerRadius: side / 12)
          .fill(Palette.fg1)
          .frame(width: side / 3, height: side / 3)
      }
      .foregroundStyle(Palette.fg1)
      .contentShape(Rectangle())
    }
    .buttonStyle(.borderless)
    .accessibilityLabel(t("voice.pack.cancel"))
    .accessibilityValue(Text(web: t("mobile.download.progress", ["percent": Int((fraction * 100).rounded())])))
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
