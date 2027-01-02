import AcpiraDesign
import AcpiraModels
import AcpiraSync
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

// The phone's settings: a two-level system form in a sheet matching the desktop's categories (General, Appearance,
// Agents, Voice, Usage, Connections, Notifications, About). Preferences persist in UserDefaults (`Prefs`); launch
// arguments for screenshots override them.

/// UserDefaults keys of the phone's preferences
enum Prefs {
  /// `system`, `light` or `dark`
  static let theme = "acpira.theme"
  /// `auto` or one of L10n.locales
  static let locale = "acpira.locale"
  /// `xsmall | small | default | large | xlarge`
  static let textSize = "acpira.textSize"
  static let imageRendering = "acpira.imageRendering"
  static let motion = "acpira.motion"
  /// Voice input, this phone's own: the computer's switch is about its microphone
  static let voiceInput = "acpira.voiceInput"
  /// The process group (`ProcessPrefs`): the step kinds left out (raw names, comma-separated), whether steps keep their
  /// icons, whether a finished turn's process stays open
  static let hiddenSteps = "acpira.process.hidden"
  static let stepIcons = "acpira.process.stepIcons"
  static let keepProcess = "acpira.process.keepOpen"
  static let toolInput = "acpira.process.toolInput"
  /// The session list's view: `time` (day captions) or `project` (folding project groups)
  static let listView = "acpira.listView"
  /// Where pinned sessions sit by project: `top` or `project` (PinPlace)
  static let pinPlace = "acpira.pinPlace"
  /// The first-run flow is over, or was never due (a computer already paired when it would have shown)
  static let welcomed = "acpira.welcomed"
  /// Developer switches for the frame-rate and hitch overlay (`PerfHUD`)
  static let hudFPS = "acpira.hud.fps"
  static let hudHitches = "acpira.hud.hitches"

  /// The table a stored language choice selects
  static func resolve(_ locale: String) -> String { locale == "auto" ? L10n.preferred() : locale }
}

/// The settings: a sheet over the list (as Trae's phone app brings its settings up), its title
/// centred in the sheet's own bar with close at the bar's end. A pushed page put a large title under back, stacked
/// at the left edge, where the system's own pages centre it beside back
struct SettingsSheet: View {
  @Environment(\.dismiss) private var dismiss
  @AppStorage(Prefs.textSize) private var textSize = TextSize.default.rawValue
  /// `-settingsPage general | appearance | agents | connections | about | agent:ID | models:ID | providers | steps | usage | developer`
  @State private var path = SettingsRoute.launchPath(UserDefaults.standard.string(forKey: "settingsPage"))
  var body: some View {
    NavigationStack(path: $path) {
      SettingsScreen()
        .backWithoutMenu()
        .toolbar {
          ToolbarItem(placement: .primaryAction) { CloseButton { dismiss() } }
        }
    }
    .applyTextSize(textSize)
  }
}

/// Applies the matching Dynamic Type step for non-default text sizes so system form controls scale alongside custom tokens
private struct ApplyTextSize: ViewModifier {
  var raw: String
  @ViewBuilder func body(content: Content) -> some View {
    if let step = TextSize.resolve(raw).dynamicTypeSize {
      content.dynamicTypeSize(step)
    } else {
      content
    }
  }
}

extension View {
  func applyTextSize(_ raw: String) -> some View { modifier(ApplyTextSize(raw: raw)) }
}

/// The top-level settings hub: monochrome outline icons leading into level-2 pages in three grouped cards, matching
/// the desktop rail's categories so the root fits on one screen
struct SettingsScreen: View {
  @AppStorage(Prefs.locale) private var locale = "auto"
  @AppStorage(Prefs.textSize) private var textSize = TextSize.default.rawValue
  @Environment(\.pairing) private var pairing
  @Environment(AppModel.self) private var model

  var body: some View {
    // Keep `.navigationDestination` and `.pairSettingsHooks` on a container whose identity never resets when locale or
    // textSize changes on a pushed page, while the form rebuilds its localized labels in place
    ZStack {
      Form {
        Section {
          NavigationLink(value: SettingsRoute.general) {
            SettingsNavLabel(title: t("settings.nav.general"), symbol: "gearshape")
          }
          NavigationLink(value: SettingsRoute.appearance) {
            SettingsNavLabel(title: t("settings.nav.appearance"), symbol: "paintbrush")
          }
          if let settings = model.settings {
            let fallback = pickDefaultAgent(model.agents, settings.defaultAgent)
            NavigationLink(value: SettingsRoute.agents) {
              LabeledContent {
                Text(verbatim: model.agent(fallback).name).lineLimit(1)
              } label: {
                SettingsNavLabel(title: t("settings.nav.models"), symbol: "cube")
              }
            }
          }
          NavigationLink(value: SettingsRoute.usage) {
            SettingsNavLabel(title: t("settings.nav.usage"), symbol: "chart.bar", disabled: !model.supportsUsage)
          }
          .disabled(!model.supportsUsage)
        } footer: {
          if !model.supportsUsage { Text(web: t("mobile.outdated")) }
        }

        Section {
          NavigationLink(value: SettingsRoute.connections) {
            LabeledContent {
              connectionSummary
            } label: {
              SettingsNavLabel(title: t("settings.nav.connections"), symbol: "macbook")
            }
          }
          if pairing != nil {
            NotificationsRow()
          }
        }

        Section {
          NavigationLink(value: SettingsRoute.about) {
            LabeledContent {
              Text(verbatim: appShortVersion)
            } label: {
              SettingsNavLabel(title: t("settings.nav.about"), symbol: "info.circle")
            }
          }
        }
      }
      .id("\(locale)|\(textSize)")
      .formPage()
    }
    .pairSettingsHooks(pairing)
    .navigationDestination(for: SettingsRoute.self) { route in
      // Every pushed page hands on the same untitled back item as the root (`backWithoutMenu`)
      Group {
        switch route {
        case .general: GeneralSettingsPage()
        case .appearance: AppearanceSettingsPage()
        case .agents: AgentsSettingsPage()
        case .connections: ConnectionsSettingsPage()
        case .about: AboutSettingsPage()
        case .agent(let id): AgentSettingsPage(id: id)
        case .models(let id): ModelsSettingsPage(id: id)
        case .providers: ProvidersPage()
        case .steps: StepsSettingsPage()
        case .usage: UsagePage()
        case .developer: DeveloperSettingsPage()
        }
      }
      .backWithoutMenu()
    }
    .navigationTitle(t("session.settings"))
    .navigationBarTitleDisplayModeInline()
  }

  /// Brief connection summary on the root row: paired computer name + online dot, or dev/demo engine status
  @ViewBuilder private var connectionSummary: some View {
    if let pairing {
      if let selected = pairing.selected {
        HStack(spacing: Metrics.s1_5) {
          if pairing.online(selected) == true {
            Circle().fill(Palette.ok).frame(width: Metrics.rowDot, height: Metrics.rowDot)
          }
          Text(verbatim: selected.name).lineLimit(1)
        }
      } else {
        Text(web: t("mobile.pair.none"), paragraph: false)
      }
    } else {
      HStack(spacing: Metrics.s1_5) {
        Circle().fill(model.live ? Palette.ok : Palette.fg3).frame(width: Metrics.rowDot, height: Metrics.rowDot)
        Text(web: t(model.live ? "connections.state.connected" : "connections.state.off"), paragraph: false)
      }
    }
  }
}

/// One top-level settings row's icon and title: bold primary-ink SF Symbol matched to the row's label weight and size
private struct SettingsNavLabel: View {
  let title: String
  let symbol: String
  var disabled = false

  var body: some View {
    Label {
      Text(web: title, paragraph: false).lineLimit(1)
    } icon: {
      // Semibold stroke in primary ink keeps outline glyphs crisp and grounded beside the label instead of spindly grey
      Image(systemName: symbol)
        .symbolRenderingMode(.monochrome)
        .font(.system(size: TypeScale.text1.size, weight: .semibold))
        .imageScale(.medium)
        .foregroundStyle(disabled ? Palette.fg3 : Palette.fg1)
    }
  }
}

/// Settings → General: interface language, voice input and engine-synced session behaviour (General.tsx)
struct GeneralSettingsPage: View {
  @AppStorage(Prefs.locale) private var locale = "auto"
  @AppStorage(Prefs.textSize) private var textSize = TextSize.default.rawValue

  var body: some View {
    Form {
      Section {
        // Switching the table first ensures rebuilt screens read the new language immediately
        Picker(t("settings.language"), selection: Binding(get: { locale }, set: { id in
          L10n.setLocale(Prefs.resolve(id))
          locale = id
        })) {
          ForEach(["auto"] + L10n.locales, id: \.self) { id in
            Text(verbatim: languageName(id)).tag(id)
          }
        }
      }
      VoiceSettingsSections()
      SessionsSettingsSection()
    }
    .id("\(locale)|\(textSize)")
    .formPage()
    .navigationTitle(t("settings.nav.general"))
    .navigationBarTitleDisplayModeInline()
  }
}

/// Settings → Appearance: theme, text size, image rendering, motion and turn process display (Appearance.tsx)
struct AppearanceSettingsPage: View {
  @AppStorage(Prefs.theme) private var theme = "system"
  @AppStorage(Prefs.locale) private var locale = "auto"
  @AppStorage(Prefs.textSize) private var textSize = TextSize.default.rawValue
  @AppStorage(Prefs.motion) private var motion = true
  @AppStorage(Prefs.imageRendering) private var imageRendering = ImageRendering.linear

  var body: some View {
    Form {
      Section(t("settings.group.ui")) {
        Picker(t("settings.theme"), selection: $theme) {
          Text(web: t("mobile.theme.system")).tag("system")
          Text(web: t("settings.theme.light")).tag("light")
          Text(web: t("settings.theme.dark")).tag("dark")
        }
        Picker(t("mobile.textSize"), selection: Binding(get: { TextSize.resolve(textSize).rawValue }, set: { id in
          let picked = TextSize.resolve(id)
          Tokens.setTextSize(picked)
          textSize = picked.rawValue
        })) {
          ForEach(TextSize.allCases, id: \.rawValue) { size in
            Text(web: t("mobile.textSize.\(size.rawValue)"), paragraph: false).tag(size.rawValue)
          }
        }
        Picker(t("settings.imageRendering"), selection: $imageRendering) {
          Text(web: t("image.rendering.linear")).tag(ImageRendering.linear)
          Text(web: t("image.rendering.nearest")).tag(ImageRendering.nearest)
        }
        // Keep the system's own green so "on" reads as on, as in every system app
        Toggle(t("settings.motion"), isOn: $motion).tint(.green)
      }
      ProcessSettingsSection()
    }
    .id("\(locale)|\(textSize)")
    .formPage()
    .navigationTitle(t("settings.nav.appearance"))
    .navigationBarTitleDisplayModeInline()
  }
}

/// Settings → Connections: paired computers (or dev/demo engine status when unpaired)
struct ConnectionsSettingsPage: View {
  @Environment(\.pairing) private var pairing
  @Environment(AppModel.self) private var model

  var body: some View {
    Form {
      if let pairing {
        PairComputersSection(pairing: pairing)
      } else {
        Section {
          // One fact: the state, with its dot; what it means goes in the footnote
          LabeledContent(t("mobile.engine.status")) {
            HStack(spacing: Metrics.s1_5) {
              Circle().fill(model.live ? Palette.ok : Palette.fg3).frame(width: Metrics.rowDot, height: Metrics.rowDot)
              Text(web: t(model.live ? "connections.state.connected" : "connections.state.off"), paragraph: false)
            }
          }
        } header: {
          Text(web: t("mobile.engine"))
        } footer: {
          // The demo's word on what it shows; a development engine needs none
          if !model.live { Text(web: t("mobile.engine.desc")) }
        }
      }
    }
    .formPage()
    .navigationTitle(t("settings.nav.connections"))
    .navigationBarTitleDisplayModeInline()
    .task(id: pairing?.loaded) {
      if let pairing, pairing.loaded { await pairing.refreshPresence() }
    }
  }
}

/// Settings → About: full version with build number and developer overlay tools
struct AboutSettingsPage: View {
  var body: some View {
    Form {
      Section {
        LabeledContent(t("settings.fact.version"), value: appFullVersion)
        // Developer tools sit under the version, one tap away, as the system's own Developer page does
        NavigationLink(value: SettingsRoute.developer) { Text(web: t("mobile.dev"), paragraph: false) }
      }
    }
    .formPage()
    .navigationTitle(t("settings.nav.about"))
    .navigationBarTitleDisplayModeInline()
  }
}

private var appShortVersion: String {
  Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0"
}

private var appFullVersion: String {
  let build = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "0"
  return "\(appShortVersion) (\(build))"
}

/// How a turn's work reads, the desktop's Process group (Appearance.tsx): which step kinds it lists, a page of its own
/// as the system's multi-choice rows are, then the two switches, titles alone like the other switches in the sheet
struct ProcessSettingsSection: View {
  @AppStorage(Prefs.hiddenSteps) private var hiddenSteps = ""
  @AppStorage(Prefs.stepIcons) private var stepIcons = true
  @AppStorage(Prefs.keepProcess) private var keepProcess = false
  @AppStorage(Prefs.toolInput) private var toolInput = false

  var body: some View {
    let shown = StepKind.allCases.count - ProcessPrefs.hidden(hiddenSteps).count
    Section {
      NavigationLink(value: SettingsRoute.steps) {
        // A value, not a phrase: every kind, none, or the bare count between
        LabeledContent(t("settings.steps")) {
          Text(verbatim: shown == StepKind.allCases.count ? t("settings.steps.all") : shown == 0 ? t("settings.steps.none") : "\(shown)")
        }
      }
      Toggle(t("settings.stepIcons"), isOn: $stepIcons).tint(.green)
      Toggle(t("settings.keepProcess"), isOn: $keepProcess).tint(.green)
      Toggle(t("settings.toolInput"), isOn: $toolInput).tint(.green)
    } header: {
      Text(web: t("settings.group.process"))
    }
  }
}

/// The step kinds a turn's process lists, one switch each in reading order; the reply itself always shows
struct StepsSettingsPage: View {
  @AppStorage(Prefs.hiddenSteps) private var hiddenSteps = ""

  var body: some View {
    let hidden = ProcessPrefs.hidden(hiddenSteps)
    Form {
      Section {
        ForEach(StepKind.allCases, id: \.self) { kind in
          Toggle(isOn: Binding(get: { !hidden.contains(kind) }, set: { on in
            var next = ProcessPrefs.hidden(hiddenSteps)
            if on { next.remove(kind) } else { next.insert(kind) }
            hiddenSteps = ProcessPrefs.stored(next)
          })) {
            Text(web: t("settings.steps.\(kind.rawValue)"), paragraph: false)
          }
          .tint(.green)
        }
      } footer: {
        Text(web: t("settings.steps.desc"))
      }
    }
    .formPage()
    .navigationTitle(t("settings.steps"))
    .navigationBarTitleDisplayModeInline()
  }
}

/// Notifications from the paired computers: the system's word on them, one tap to ask or to change it there. Sound,
/// banners and Focus are the system's settings, so the app keeps no switches of its own
struct NotificationsRow: View {
  @State private var push = PushCenter.shared

  var body: some View {
    Button(action: act) {
      LabeledContent {
        Text(web: t(state), paragraph: false).foregroundStyle(.secondary)
      } label: {
        SettingsNavLabel(title: t("mobile.notify"), symbol: "bell")
      }
    }
    .foregroundStyle(Palette.fg1)
    .task { await push.refresh() }
  }

  private var state: String {
    switch push.permission {
    case .on: "mobile.notify.on"
    case .off: "mobile.notify.off"
    case .notAsked, .unknown: "mobile.notify.ask"
    }
  }

  private func act() {
    switch push.permission {
    case .notAsked, .unknown: Task { await push.activate() }
    case .on, .off:
      #if canImport(UIKit)
      if let url = URL(string: UIApplication.openNotificationSettingsURLString) { UIApplication.shared.open(url) }
      #endif
    }
  }
}

/// Developer: the on-screen frame-rate and hitch overlay (`PerfHUD`), for judging smoothness on the phone itself
struct DeveloperSettingsPage: View {
  @AppStorage(Prefs.hudFPS) private var fps = false
  @AppStorage(Prefs.hudHitches) private var hitches = false

  var body: some View {
    Form {
      Section {
        Toggle(t("mobile.dev.fps"), isOn: $fps).tint(.green)
        Toggle(t("mobile.dev.hitches"), isOn: $hitches).tint(.green)
      } footer: {
        Text(web: t("mobile.dev.desc"))
      }
    }
    .formPage()
    .navigationTitle(t("mobile.dev"))
    .navigationBarTitleDisplayModeInline()
  }
}

/// A language's own name, or "follow the system"
func languageName(_ id: String) -> String {
  id == "auto" ? t("mobile.language.system") : t("settings.language.\(id)")
}
