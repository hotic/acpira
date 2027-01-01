import Foundation
#if os(iOS)
import AVFAudio
import Speech
#endif

// Speech to text on the phone: the microphone into the system's speech recognizer. Recognition runs on the phone wherever
// the language has a model there; otherwise Apple's servers do it, a minute at most. Audio never reaches the paired
// computer, only the text of a message once it is sent.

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
  /// The user's languages the recognizer knows
  static private(set) var languages: [String] = []
  /// The one spoken: the last pick, else the system's first
  static var language: String? {
    let saved = UserDefaults.standard.string(forKey: languageKey)
    return saved.flatMap { languages.contains($0) ? $0 : nil } ?? languages.first
  }

  static func nextLanguage() {
    guard let language, languages.count > 1, let at = languages.firstIndex(of: language) else { return }
    UserDefaults.standard.set(languages[(at + 1) % languages.count], forKey: languageKey)
  }

  #if os(iOS)
  /// How long the last words may take after the microphone is off
  private static let lastWords = Duration.seconds(1.5)
  /// What Apple asks to stay under
  private static let maxWords = 100

  /// One run of the microphone; answers of an earlier run count for nothing
  private var run = 0
  private var said = DictationText()
  private var engine: AVAudioEngine?
  private var request: SFSpeechAudioBufferRecognitionRequest?
  private var task: SFSpeechRecognitionTask?
  private var interruption: (any NSObjectProtocol)?

  /// `words`: names the recognizer should expect
  func start(words: [String]) {
    cancel()
    said = DictationText()
    let mine = run
    Task {
      let denied = await Self.denied()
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
      try? await Task.sleep(for: Self.lastWords)
      if mine == run { end() }
    }
  }

  func cancel() {
    run += 1
    microphoneOff()
    task?.cancel()
    task = nil
    request = nil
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
    self.engine = nil
    // Music that made way for the microphone goes on
    try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
  }

  private func listen(_ mine: Int, _ words: [String]) throws {
    Self.languages = DictationText.languages(preferred: Locale.preferredLanguages, supported: SFSpeechRecognizer.supportedLocales().map(\.identifier))
    guard let language = Self.language, let recognizer = SFSpeechRecognizer(locale: Locale(identifier: language)), recognizer.isAvailable else {
      return fail(.unavailable)
    }
    let session = AVAudioSession.sharedInstance()
    try session.setCategory(.record, mode: .measurement, options: .duckOthers)
    try session.setActive(true, options: .notifyOthersOnDeactivation)
    let request = SFSpeechAudioBufferRecognitionRequest()
    request.shouldReportPartialResults = true
    request.addsPunctuation = true
    request.requiresOnDeviceRecognition = recognizer.supportsOnDeviceRecognition
    request.contextualStrings = Array(words.prefix(Self.maxWords))
    let engine = AVAudioEngine()
    let format = engine.inputNode.outputFormat(forBus: 0)
    // Installing a tap on an input without channels (none connected) raises instead of throwing
    guard format.channelCount > 0, format.sampleRate > 0 else { return fail(.noDevice) }
    Self.tap(engine.inputNode, format, into: request) { [weak self] level in
      if mine == self?.run { self?.onEvent(.level(level)) }
    }
    self.engine = engine
    self.request = request
    engine.prepare()
    try engine.start()
    // A call, an alarm, another app's recording: the words so far are kept
    interruption = NotificationCenter.default.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] _ in
      MainActor.assumeIsolated { if mine == self?.run { self?.stop() } }
    }
    task = Self.recognize(recognizer, request) { [weak self] result, failed in
      self?.heard(mine, result, failed: failed)
    }
    onEvent(.listening)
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

  private nonisolated static func denied() async -> Failure? {
    let speech = await withCheckedContinuation { done in
      SFSpeechRecognizer.requestAuthorization { done.resume(returning: $0 == .authorized) }
    }
    guard speech else { return .speech }
    return await AVAudioApplication.requestRecordPermission() ? nil : .microphone
  }

  private nonisolated static func tap(_ input: AVAudioInputNode, _ format: AVAudioFormat, into request: SFSpeechAudioBufferRecognitionRequest,
                                      level: @escaping @MainActor @Sendable (CGFloat) -> Void) {
    // `append` takes buffers from any thread
    nonisolated(unsafe) let request = request
    input.installTap(onBus: 0, bufferSize: 1024, format: format) { @Sendable buffer, _ in
      request.append(buffer)
      guard let data = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return }
      let now = loudness(UnsafeBufferPointer(start: data, count: Int(buffer.frameLength)))
      DispatchQueue.main.async { level(now) }
    }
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
