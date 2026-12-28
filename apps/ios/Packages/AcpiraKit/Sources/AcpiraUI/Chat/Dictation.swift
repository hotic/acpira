import AcpiraDesign
import SwiftUI
#if os(iOS)
import AVFAudio
import Speech
#endif

// Speech to text in the composer: the microphone into the system's speech recognizer, whose words go into the draft as
// they come. Recognition runs on the phone wherever the language has a model there; otherwise Apple's servers do it, a
// minute at most. Audio never reaches the paired computer, only the text of a message once it is sent.

@Observable final class Dictation {
  enum Phase { case idle, starting, listening, ending }
  enum Failure { case denied, unavailable }

  private(set) var phase = Phase.idle
  /// Everything said since the start
  private(set) var text = ""
  private(set) var failure: Failure?
  private(set) var languages: [String] = []
  var language: String? {
    let saved = UserDefaults.standard.string(forKey: Self.languageKey)
    return saved.flatMap { languages.contains($0) ? $0 : nil } ?? languages.first
  }
  var on: Bool { phase != .idle }

  private static let languageKey = "dictation.language"
  /// How long the last words may take after the microphone is off
  private static let lastWords = Duration.seconds(1.5)

  func toggle() {
    switch phase {
    case .idle: start()
    case .listening: stop()
    case .starting, .ending: cancel()
    }
  }

  /// The next of the user's languages; while listening the microphone goes on in it, after what was said
  func nextLanguage() {
    guard let language, languages.count > 1, let at = languages.firstIndex(of: language) else { return }
    UserDefaults.standard.set(languages[(at + 1) % languages.count], forKey: Self.languageKey)
    if on {
      cancel()
      start()
    }
  }

  #if os(iOS)
  /// One run of the microphone; answers of an earlier run count for nothing
  private var run = 0
  private var said = DictationText()
  private var engine: AVAudioEngine?
  private var request: SFSpeechAudioBufferRecognitionRequest?
  private var task: SFSpeechRecognitionTask?

  func start() {
    cancel()
    failure = nil
    text = ""
    said = DictationText()
    phase = .starting
    let mine = run
    Task {
      let allowed = await Self.allowed()
      guard mine == run else { return }
      guard allowed else { return fail(.denied) }
      do { try listen(mine) } catch { fail(.unavailable) }
    }
  }

  /// The microphone goes off at once; the last words follow
  func stop() {
    guard phase == .listening else { return cancel() }
    phase = .ending
    microphoneOff()
    let mine = run
    Task {
      try? await Task.sleep(for: Self.lastWords)
      if mine == run { cancel() }
    }
  }

  func cancel() {
    run += 1
    microphoneOff()
    task?.cancel()
    task = nil
    request = nil
    phase = .idle
  }

  private func fail(_ why: Failure) {
    cancel()
    failure = why
  }

  private func microphoneOff() {
    guard let engine else { return }
    engine.stop()
    engine.inputNode.removeTap(onBus: 0)
    request?.endAudio()
    self.engine = nil
    // Music that made way for the microphone goes on
    try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
  }

  private func listen(_ mine: Int) throws {
    languages = DictationText.languages(preferred: Locale.preferredLanguages, supported: SFSpeechRecognizer.supportedLocales().map(\.identifier))
    guard let language, let recognizer = SFSpeechRecognizer(locale: Locale(identifier: language)), recognizer.isAvailable else {
      return fail(.unavailable)
    }
    let session = AVAudioSession.sharedInstance()
    try session.setCategory(.record, mode: .measurement, options: .duckOthers)
    try session.setActive(true, options: .notifyOthersOnDeactivation)
    let request = SFSpeechAudioBufferRecognitionRequest()
    request.shouldReportPartialResults = true
    request.addsPunctuation = true
    request.requiresOnDeviceRecognition = recognizer.supportsOnDeviceRecognition
    let engine = AVAudioEngine()
    let format = engine.inputNode.outputFormat(forBus: 0)
    // Installing a tap on an input without channels (none connected) raises instead of throwing
    guard format.channelCount > 0, format.sampleRate > 0 else { return fail(.unavailable) }
    Self.tap(engine.inputNode, format, into: request)
    self.engine = engine
    self.request = request
    engine.prepare()
    try engine.start()
    task = Self.recognize(recognizer, request) { [weak self] result, failed in
      self?.heard(mine, result, failed: failed)
    }
    phase = .listening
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
      text = said.text
    }
    // Silence ends as an error too, and is none
    if failed || result?.last == true { cancel() }
  }

  // Off the main actor: the permission answers, the audio tap and the results arrive on the system's own threads, where
  // a closure made on the main actor would trap

  private nonisolated static func allowed() async -> Bool {
    let speech = await withCheckedContinuation { done in
      SFSpeechRecognizer.requestAuthorization { done.resume(returning: $0 == .authorized) }
    }
    guard speech else { return false }
    return await AVAudioApplication.requestRecordPermission()
  }

  private nonisolated static func tap(_ input: AVAudioInputNode, _ format: AVAudioFormat, into request: SFSpeechAudioBufferRecognitionRequest) {
    // `append` takes buffers from any thread
    nonisolated(unsafe) let request = request
    input.installTap(onBus: 0, bufferSize: 1024, format: format) { @Sendable buffer, _ in request.append(buffer) }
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
  func start() {}
  func stop() {}
  func cancel() {}
  #endif
}

/// The composer's microphone, lit while it listens, and beside it then the language it hears (a tap: the next one)
struct DictationButton: View {
  var dictation: Dictation
  @Environment(\.motionEnabled) private var motion

  var body: some View {
    HStack(spacing: 0) {
      if dictation.on, dictation.languages.count > 1, let language = dictation.language {
        Button { dictation.nextLanguage() } label: {
          Text(verbatim: DictationText.tag(language, among: dictation.languages))
            .textStyle(TypeScale.text3)
            .foregroundStyle(Palette.cmpFg2)
            .frame(minWidth: Metrics.ctlSm, minHeight: Metrics.barCtl)
            .contentShape(Rectangle())
        }
        .buttonStyle(PressButtonStyle())
        .accessibilityLabel(Text(web: t("composer.dictate.language")))
        .accessibilityValue(Text(verbatim: language))
      }
      Button {
        Haptics.play(dictation.on ? .stop : .send)
        dictation.toggle()
      } label: {
        Icon(.mic, size: Metrics.iconCtl)
          .foregroundStyle(dictation.on ? Palette.btn1Fg : Palette.cmpFg2)
          .frame(width: Metrics.barCtl - Metrics.s1 * 2, height: Metrics.barCtl - Metrics.s1 * 2)
          .background(Circle().fill(Palette.btn1Bg).opacity(dictation.on ? 1 : 0))
          .animation(motion ? Motion.ease : nil, value: dictation.on)
          .frame(width: Metrics.barCtl, height: Metrics.barCtl)
          .contentShape(Circle())
      }
      .buttonStyle(PressButtonStyle())
      .accessibilityLabel(Text(web: dictation.on ? t("composer.dictate.stop") : t("composer.dictate")))
    }
  }
}
