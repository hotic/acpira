import AcpiraSync
import Foundation
import Observation

/// What turns speech into text on this phone
enum VoiceEngine: String {
  case local, system
}

/// The phone's voice packs and which recognizer a take uses. The offline model is the default and waits for its first
/// pack: until then the system's recognizer hears, so voice input works from the start
@Observable final class OfflineModels {
  static let shared = OfflineModels()

  /// The pack a take uses and the language it is told
  struct Spoken: Equatable {
    var pack: VoicePack
    var lang: String
  }

  private(set) var packs: [VoicePack] = []
  /// The downloads going on, 0…1 by pack
  private(set) var progress: [String: Double] = [:]
  /// The packs whose last download failed
  private(set) var failed: Set<String> = []
  /// The recognizer picked in the settings
  var picked: VoiceEngine { didSet { defaults.set(picked.rawValue, forKey: Self.engineKey) } }
  /// The offline language picked in the settings
  var language: String? { didSet { defaults.set(language, forKey: Self.languageKey) } }

  /// nil in a build without the recognizer (`AcpiraRemote`)
  @ObservationIgnored private(set) var service: (any OfflineVoice)?
  @ObservationIgnored private var downloads: [String: (id: UUID, task: Task<Void, Never>)] = [:]
  @ObservationIgnored private let defaults: UserDefaults
  @ObservationIgnored private let system: [String]
  private static let engineKey = "dictation.engine", languageKey = "dictation.offlineLanguage"

  /// `system`: the languages the system's recognizer takes, none where there is no such recognizer
  init(defaults: UserDefaults = .standard, system: [String] = Dictation.languages) {
    self.defaults = defaults
    self.system = system
    picked = defaults.string(forKey: Self.engineKey).flatMap(VoiceEngine.init) ?? .local
    language = defaults.string(forKey: Self.languageKey)
  }

  func use(_ service: any OfflineVoice) {
    self.service = service
    packs = service.packs()
  }

  private var havePack: Bool { packs.contains(where: \.installed) }
  var hasSystem: Bool { !system.isEmpty }
  /// Whether there is anything to recognize speech with
  var usable: Bool { hasSystem || havePack }
  /// The recognizer a take uses: the picked one, the system's in place of the offline one while that has no pack
  var engine: VoiceEngine { havePack && (picked == .local || !hasSystem) ? .local : .system }

  /// The language wanted offline: the picked one, else the one spoken to the system's recognizer, else the app's
  private var wanted: String { Self.code(language ?? Dictation.language ?? L10n.locale) }
  /// The pack for it, on the phone or not
  var needed: VoicePack? { packs.first { $0.langs.contains(wanted) } ?? packs.first { $0.langs.contains("en") } }
  /// What an offline take uses: with the wanted language's pack gone or never downloaded, another that is there serves
  var spoken: Spoken? {
    if let pack = needed, pack.installed { return Spoken(pack: pack, lang: pack.langs.contains(wanted) ? wanted : pack.langs[0]) }
    return packs.first(where: \.installed).map { pack in
      Spoken(pack: pack, lang: pack.langs.first { $0 == Self.code(L10n.locale) } ?? pack.langs[0])
    }
  }
  /// The language and pack shown in settings: a pack being downloaded or failed, else the active one, else the needed
  /// pack when none is on the phone yet
  var selected: Spoken? {
    if let pack = needed, progress[pack.id] != nil || failed.contains(pack.id) || spoken == nil {
      return Spoken(pack: pack, lang: pack.langs.contains(wanted) ? wanted : pack.langs[0])
    }
    return spoken
  }

  /// Pick an offline language: keeps hearing with a pack that is here until the new one arrives, cancels any other
  /// download, and starts fetching the picked language's pack when it is not on the phone yet
  func chooseLanguage(_ lang: String) {
    language = lang
    let target = packs.first { $0.langs.contains(lang) }
    for id in Array(progress.keys) where id != target?.id { cancelDownload(id) }
    if let target, !target.installed, progress[target.id] == nil { download(target.id) }
  }

  static func code(_ tag: String) -> String { String(tag.prefix { $0 != "-" && $0 != "_" }) }

  /// Chinese is written as the app is; with the app in another language, as the phone has it
  static func simplified(locale: String = L10n.locale, preferred: [String] = Locale.preferredLanguages) -> Bool {
    let own = code(locale) == "zh" ? locale : preferred.first { code($0) == "zh" }
    return own.map { !L10n.traditional($0) } ?? true
  }

  struct NoPack: Error {}

  func listen(rate: Double, words: [String]) throws -> any OfflineTake {
    guard let service, let spoken else { throw NoPack() }
    return try service.listen(OfflineTakeOptions(
      pack: spoken.pack.id, lang: spoken.lang, simplified: spoken.lang == "zh" && Self.simplified(), rate: rate, words: words))
  }

  func download(_ id: String) {
    guard let service, downloads[id] == nil else { return }
    failed.remove(id)
    progress[id] = 0
    let token = UUID()
    let task = Task {
      do {
        try await service.download(id) { part in
          Task { @MainActor in
            // A count that arrives after the end brings no download back, and a slower source never moves the bar back
            if self.downloads[id]?.id == token, let now = self.progress[id], part > now { self.progress[id] = part }
          }
        }
      } catch {
        if self.downloads[id]?.id == token, !Task.isCancelled { failed.insert(id) }
      }
      guard self.downloads[id]?.id == token else { return }
      progress[id] = nil
      downloads[id] = nil
      packs = service.packs()
    }
    downloads[id] = (token, task)
  }

  func cancelDownload(_ id: String) {
    downloads.removeValue(forKey: id)?.task.cancel()
    progress[id] = nil
    failed.remove(id)
  }

  func remove(_ id: String) {
    guard let service else { return }
    try? service.remove(id)
    packs = service.packs()
  }
}
