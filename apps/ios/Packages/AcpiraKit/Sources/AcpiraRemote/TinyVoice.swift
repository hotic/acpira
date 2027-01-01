import AcpiraNet
import AcpiraSync
import Foundation

/// `OfflineVoice` over acpira-mobile (rust/crates/acpira-voice). The packs sit in Application Support, out of backups:
/// they can always be fetched again
public struct TinyVoice: OfflineVoice {
  private let dir: URL
  private let store: VoicePacks
  private let session: URLSession

  /// `<Application Support>/Acpira/Voice`
  public init(directory: URL? = nil) {
    dir = directory ?? URL.applicationSupportDirectory.appending(path: "Acpira/Voice", directoryHint: .isDirectory)
    store = VoicePacks(dir: dir.path(percentEncoded: false))
    let config = URLSessionConfiguration.ephemeral
    // Without a byte for this long the next source is tried
    config.timeoutIntervalForRequest = 15
    // The digest is of the .gz itself: nothing on the way may unpack it
    config.httpAdditionalHeaders = ["Accept-Encoding": "identity"]
    session = URLSession(configuration: config)
  }

  public func packs() -> [VoicePack] {
    store.list().map { VoicePack(id: $0.id, langs: $0.langs, also: $0.also, bytes: Int($0.bytes), installed: $0.installed) }
  }

  public func download(_ pack: String, progress: @escaping @Sendable (Double) -> Void) async throws {
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    var folder = dir
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? folder.setResourceValues(values)
    let files = try store.missing(id: pack)
    let total = Double(max(1, files.reduce(0) { $0 + $1.bytes }))
    var before = 0.0
    for file in files {
      let start = before
      try await fetch(file) { progress(min(1, (start + Double($0)) / total)) }
      before += Double(file.bytes)
    }
  }

  /// A source that is down, or answers with something else, hands over to the next one
  private func fetch(_ file: VoiceFile, got: @escaping @Sendable (Int64) -> Void) async throws {
    var last: any Error = URLError(.cannotFindHost)
    for url in file.urls.compactMap(URL.init(string:)) {
      do {
        let (gz, response) = try await session.download(from: url, delegate: Received(got))
        guard (response as? HTTPURLResponse)?.statusCode == 200 else {
          try? FileManager.default.removeItem(at: gz)
          throw URLError(.badServerResponse)
        }
        return try await unpack(file.name, gz)
      } catch {
        try Task.checkCancellation()
        last = error
      }
    }
    throw last
  }

  @concurrent private func unpack(_ name: String, _ gz: URL) async throws {
    try store.accept(name: name, path: gz.path(percentEncoded: false))
  }

  public func remove(_ pack: String) throws { try store.remove(id: pack) }

  public func listen(_ options: OfflineTakeOptions) throws -> any OfflineTake {
    TinyTake(take: try store.listen(options: VoiceOptions(
      pack: options.pack, lang: options.lang, simplified: options.simplified, rate: UInt32(options.rate), words: options.words)))
  }
}

private struct TinyTake: OfflineTake {
  let take: VoiceTake

  func push(_ samples: [Float]) { take.push(samples: samples) }
  func stop() { take.stop() }
  func cancel() { take.cancel() }
  func next() async -> OfflineHeard? {
    switch await take.next() {
    case .text(let text): .text(text)
    case .done: .done
    case .failed(let message): .failed(message)
    case nil: nil
    }
  }
}

/// The bytes of one download. Trap: `download(from:delegate:)` never calls the download delegate's own progress method,
/// so the task's counter is watched instead
private final class Received: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
  private let got: @Sendable (Int64) -> Void
  /// Set once, before the task starts
  private var watch: NSKeyValueObservation?

  init(_ got: @escaping @Sendable (Int64) -> Void) { self.got = got }

  func urlSession(_ session: URLSession, didCreateTask task: URLSessionTask) {
    watch = task.observe(\.countOfBytesReceived) { [got] task, _ in got(task.countOfBytesReceived) }
  }
}
