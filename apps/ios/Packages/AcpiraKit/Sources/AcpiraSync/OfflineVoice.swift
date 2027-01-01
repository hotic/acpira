// Speech recognition on the phone itself, without the system's recognizer: the language packs and the takes they hear.
// The composer and the settings talk to `OfflineVoice` only; the TinyASR-backed implementation (the acpira-mobile
// XCFramework) conforms.

/// A download of one or more languages
public struct VoicePack: Hashable, Identifiable, Sendable {
  public var id: String
  /// The languages it is chosen for, as two-letter codes. A pack of several has to be told which one is spoken
  public var langs: [String]
  /// Languages it hears in between without being asked
  public var also: [String]
  /// What a first download fetches
  public var bytes: Int
  public var installed: Bool

  public init(id: String, langs: [String], also: [String] = [], bytes: Int, installed: Bool = false) {
    self.id = id
    self.langs = langs
    self.also = also
    self.bytes = bytes
    self.installed = installed
  }
}

public struct OfflineTakeOptions: Equatable, Sendable {
  public var pack: String
  public var lang: String
  /// Chinese comes out in Simplified characters
  public var simplified: Bool
  /// The microphone's sample rate
  public var rate: Double
  /// Names the recognizer should expect
  public var words: [String]

  public init(pack: String, lang: String, simplified: Bool, rate: Double, words: [String]) {
    self.pack = pack
    self.lang = lang
    self.simplified = simplified
    self.rate = rate
    self.words = words
  }
}

public enum OfflineHeard: Equatable, Sendable {
  /// Everything said since the start: a recognizer goes back on its words
  case text(String)
  /// After `stop`: the final text came before this
  case done
  case failed(String)
}

/// One recording becoming text
public protocol OfflineTake: Sendable {
  /// Mono samples, from any thread
  func push(_ samples: [Float])
  /// No more audio: the last words follow, then `.done`
  func stop()
  /// Ends without another word
  func cancel()
  /// What was heard next; nil once the take is over
  func next() async -> OfflineHeard?
}

public protocol OfflineVoice: Sendable {
  func packs() -> [VoicePack]
  /// Fetches what the pack still needs; `progress` runs 0…1 on any thread. Cancelling the task ends the download
  func download(_ pack: String, progress: @escaping @Sendable (Double) -> Void) async throws
  func remove(_ pack: String) throws
  func listen(_ options: OfflineTakeOptions) throws -> any OfflineTake
}
