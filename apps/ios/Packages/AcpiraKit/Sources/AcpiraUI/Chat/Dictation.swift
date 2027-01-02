import AcpiraSync
import Foundation
#if os(iOS)
import AVFAudio
import Speech
#endif

// Speech to text on the phone: the microphone into the offline model (`OfflineModels`) or the system's speech recognizer.
// The latter runs on the phone wherever the language has a model there; otherwise Apple's servers do it, a minute at most.
// Audio never reaches the paired computer, only the text of a message once it is sent.

final class Dictation {
  enum Failure: Equatable {
    case microphone, speech, noDevice, unavailable

    var text: String {
      switch self {
      case .microphone: t("voice.failed.microphone")
      case .speech: t("mobile.voice.failed.speech")
      case .noDevice: t("voice.failed.noDevice")
      case .unavailable: t("voice.failed.unavailable")
      }
    }
  }

  enum Event {
    case listening
    /// The loudness now, 0…1
    case level(CGFloat)
    /// Everything said since the start: a recognizer goes back on its words
    case text(String)
    /// The last event of a run that was not cancelled
    case ended
    case failed(Failure)
  }

  var onEvent: (Event) -> Void = { _ in }

  private static let languageKey = "dictation.language"
  /// The user's languages the recognizer knows; iOS starts the app anew when they change
  static let languages: [String] = {
    #if os(iOS)
    DictationText.languages(preferred: Locale.preferredLanguages, supported: SFSpeechRecognizer.supportedLocales().map(\.identifier))
    #else
    []
    #endif
  }()
  /// The one spoken: the last pick, else the system's first
  static var language: String? {
    let saved = UserDefaults.standard.string(forKey: languageKey)
    return saved.flatMap { languages.contains($0) ? $0 : nil } ?? languages.first
  }

  static func pick(_ language: String) { UserDefaults.standard.set(language, forKey: languageKey) }

  #if os(iOS)
  /// How long the last words may take after the microphone is off
  private static let lastWords = Duration.seconds(1.5)
  /// The offline model says itself when it is done; this is for one that never does
  private static let lastWordsOffline = Duration.seconds(20)
  /// What Apple asks to stay under
  private static let maxWords = 100

  /// One run of the microphone; answers of an earlier run count for nothing
  private var run = 0
  private var said = DictationText()
  private var engine: AVAudioEngine?
  private var request: SFSpeechAudioBufferRecognitionRequest?
  private var task: SFSpeechRecognitionTask?
  /// The offline model's side of the run, in place of `request` and `task`
  private var take: (any OfflineTake)?
  private var interruption: (any NSObjectProtocol)?

  /// `words`: names the recognizer should expect
  func start(words: [String]) {
    cancel()
    said = DictationText()
    let mine = run
    // The offline model asks for the microphone alone
    let system = OfflineModels.shared.engine == .system
    Task {
      let denied = await Self.denied(speech: system)
      guard mine == run else { return }
      if let denied { return fail(denied) }
      do { try listen(mine, words) } catch { fail(.unavailable) }
    }
  }

  /// The microphone goes off at once; the last words follow, then `ended`
  func stop() {
    guard engine != nil else { return end() }
    microphoneOff()
    let mine = run
    Task {
      try? await Task.sleep(for: take == nil ? Self.lastWords : Self.lastWordsOffline)
      if mine == run { end() }
    }
  }

  func cancel() {
    run += 1
    microphoneOff()
    task?.cancel()
    task = nil
    request = nil
    take?.cancel()
    take = nil
  }

  private func end() {
    cancel()
    onEvent(.ended)
  }

  private func fail(_ why: Failure) {
    cancel()
    onEvent(.failed(why))
  }

  private func microphoneOff() {
    if let interruption { NotificationCenter.default.removeObserver(interruption) }
    interruption = nil
    guard let engine else { return }
    engine.stop()
    engine.inputNode.removeTap(onBus: 0)
    request?.endAudio()
    take?.stop()
    self.engine = nil
    // Music that made way for the microphone goes on
    try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
  }

  private func listen(_ mine: Int, _ words: [String]) throws {
    var recognizer: SFSpeechRecognizer?
    if OfflineModels.shared.engine == .system {
      guard let language = Self.language, let found = SFSpeechRecognizer(locale: Locale(identifier: language)), found.isAvailable else {
        return fail(.unavailable)
      }
      recognizer = found
    }
    let session = AVAudioSession.sharedInstance()
    try session.setCategory(.record, mode: .measurement, options: .duckOthers)
    try session.setActive(true, options: .notifyOthersOnDeactivation)
    let engine = AVAudioEngine()
    let format = engine.inputNode.outputFormat(forBus: 0)
    // Installing a tap on an input without channels (none connected) raises instead of throwing
    guard format.channelCount > 0, format.sampleRate > 0 else { return fail(.noDevice) }
    let level: @MainActor @Sendable (CGFloat) -> Void = { [weak self] level in
      if mine == self?.run { self?.onEvent(.level(level)) }
    }
    if let recognizer {
      let request = SFSpeechAudioBufferRecognitionRequest()
      request.shouldReportPartialResults = true
      request.addsPunctuation = true
      request.requiresOnDeviceRecognition = recognizer.supportsOnDeviceRecognition
      request.contextualStrings = Array(words.prefix(Self.maxWords))
      self.request = request
      Self.tap(engine.inputNode, format, into: request, level: level)
    } else {
      let take = try OfflineModels.shared.listen(rate: format.sampleRate, words: words)
      self.take = take
      Self.tap(engine.inputNode, format, into: take, level: level)
    }
    self.engine = engine
    engine.prepare()
    try engine.start()
    // A call, an alarm, another app's recording: the words so far are kept
    interruption = NotificationCenter.default.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] _ in
      MainActor.assumeIsolated { if mine == self?.run { self?.stop() } }
    }
    if let recognizer, let request {
      task = Self.recognize(recognizer, request) { [weak self] result, failed in
        self?.heard(mine, result, failed: failed)
      }
    } else if let take {
      follow(mine, take)
    }
    onEvent(.listening)
  }

  private func follow(_ mine: Int, _ take: any OfflineTake) {
    Task { [weak self] in
      var spoke = false
      while let heard = await take.next() {
        guard let self, mine == self.run else { return }
        switch heard {
        case .text(let text):
          spoke = spoke || !text.isEmpty
          if spoke { self.onEvent(.text(text)) }
        case .done: return self.end()
        case .failed: return self.fail(.unavailable)
        }
      }
      // Over without a word about it: the recognizer broke down
      if let self, mine == self.run { self.fail(.unavailable) }
    }
  }

  private struct Heard: Sendable {
    var text: String
    var utteranceEnd: Bool
    var last: Bool
  }

  private func heard(_ mine: Int, _ result: Heard?, failed: Bool) {
    guard mine == run else { return }
    if let result {
      said.update(result.text, utteranceEnd: result.utteranceEnd, last: result.last)
      if !said.text.isEmpty { onEvent(.text(said.text)) }
    }
    // Silence ends as an error too, and is none
    if failed || result?.last == true { end() }
  }

  // Off the main actor: the permission answers, the audio tap and the results arrive on the system's own threads, where
  // a closure made on the main actor would trap

  private nonisolated static func denied(speech: Bool) async -> Failure? {
    if speech {
      let granted = await withCheckedContinuation { done in
        SFSpeechRecognizer.requestAuthorization { done.resume(returning: $0 == .authorized) }
      }
      guard granted else { return .speech }
    }
    return await AVAudioApplication.requestRecordPermission() ? nil : .microphone
  }

  private nonisolated static func tap(_ input: AVAudioInputNode, _ format: AVAudioFormat, into request: SFSpeechAudioBufferRecognitionRequest,
                                      level: @escaping @MainActor @Sendable (CGFloat) -> Void) {
    // `append` takes buffers from any thread
    nonisolated(unsafe) let request = request
    input.installTap(onBus: 0, bufferSize: 1024, format: format) { @Sendable buffer, _ in
      request.append(buffer)
      if let samples = samples(buffer) { tell(samples, level) }
    }
  }

  private nonisolated static func tap(_ input: AVAudioInputNode, _ format: AVAudioFormat, into take: any OfflineTake,
                                      level: @escaping @MainActor @Sendable (CGFloat) -> Void) {
    input.installTap(onBus: 0, bufferSize: 1024, format: format) { @Sendable buffer, _ in
      guard let samples = samples(buffer) else { return }
      take.push(Array(samples))
      tell(samples, level)
    }
  }

  /// The first channel; valid while the buffer is
  private nonisolated static func samples(_ buffer: AVAudioPCMBuffer) -> UnsafeBufferPointer<Float>? {
    guard let data = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return nil }
    return UnsafeBufferPointer(start: data, count: Int(buffer.frameLength))
  }

  private nonisolated static func tell(_ samples: UnsafeBufferPointer<Float>, _ level: @escaping @MainActor @Sendable (CGFloat) -> Void) {
    let now = loudness(samples)
    DispatchQueue.main.async { level(now) }
  }

  private nonisolated static func recognize(
    _ recognizer: SFSpeechRecognizer, _ request: SFSpeechAudioBufferRecognitionRequest, _ heard: @escaping @MainActor @Sendable (Heard?, Bool) -> Void
  ) -> SFSpeechRecognitionTask {
    recognizer.recognitionTask(with: request) { @Sendable result, error in
      let said = result.map { Heard(text: $0.bestTranscription.formattedString, utteranceEnd: $0.speechRecognitionMetadata != nil, last: $0.isFinal) }
      let failed = error != nil
      DispatchQueue.main.async { heard(said, failed) }
    }
  }
  #else
  // `swift test` builds the package for the Mac, which has no composer to talk into
  func start(words: [String]) {}
  func stop() {}
  func cancel() {}
  #endif

  /// 0 at a quiet room's -50 dB, 1 at a raised voice's -12 dB
  nonisolated static func loudness(_ samples: UnsafeBufferPointer<Float>) -> CGFloat {
    let quiet: Float = -50, loud: Float = -12
    let power = samples.reduce(Float.zero) { $0 + $1 * $1 } / Float(max(1, samples.count))
    return CGFloat(min(1, max(0, (10 * log10(max(power, .leastNormalMagnitude)) - quiet) / (loud - quiet))))
  }
}
