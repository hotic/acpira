import AcpiraDesign
import CoreText
import SwiftUI

// A message spoken into the composer, from the tap on the waveform until its words are sent, moved into the field or
// dropped; and where each word stands in the bubble over the bar.

@Observable final class VoiceDraft {
  enum Phase { case off, starting, listening, ending, sending, dropping }
  /// What becomes of the words: sent as they are, or put in the field
  enum End { case send, edit }
  struct Taken: Equatable {
    let id = UUID()
    var text: String
    var end: End
    var words: [VoiceWord] = []
  }

  private(set) var phase = Phase.off
  private(set) var said = "" {
    didSet { if said != oldValue { words = VoiceFlow.follow(words, text: said) } }
  }
  private(set) var words: [VoiceWord] = []
  /// The bubble's way out of the bar, 0…1
  private(set) var out: CGFloat = 0
  /// The sent bubble's way into the thread, 0…1
  private(set) var flight: CGFloat = 0
  /// A finished take, for the composer to act on
  private(set) var taken: Taken?
  private(set) var failure: Dictation.Failure?
  /// When the microphone went on and off
  private(set) var started: Date?
  private(set) var ended: Date?
  /// The loudness over time; read by the wave as it draws, so no view waits on it
  @ObservationIgnored private(set) var samples: [(at: Date, level: CGFloat)] = []

  @ObservationIgnored private let dictation = Dictation()
  @ObservationIgnored private var end = End.edit
  @ObservationIgnored var motion = true
  /// A sent take's bubble flies into the thread: its prompt gets a card there
  @ObservationIgnored var flies = false

  /// The bar is the recorder
  var on: Bool { phase == .starting || phase == .listening || phase == .ending }

  init() {
    dictation.onEvent = { [weak self] in self?.hear($0) }
  }

  func seconds(_ now: Date) -> Double { started.map { max(0, (ended ?? now).timeIntervalSince($0)) } ?? 0 }

  /// `silent`: the events come from somewhere else (`VoiceDemo`)
  func start(words: [String], silent: Bool = false) {
    said = ""; samples = []; started = nil; ended = nil; out = 0; flight = 0; failure = nil
    phase = .starting
    if !silent { dictation.start(words: words) }
  }

  /// The microphone goes off; what is said by then arrives as `taken`
  func finish(_ end: End, silent: Bool = false) {
    guard phase == .starting || phase == .listening else { return }
    self.end = end
    ended = .now
    phase = .ending
    // A scripted take supplies its own last words and .ended, just as it supplied .listening.
    if !silent { dictation.stop() }
  }

  func drop() {
    guard on else { return }
    dictation.cancel()
    withAnimation(motion ? Motion.voiceHome : nil) {
      phase = .dropping
      out = 0
    }
    Task {
      try? await Task.sleep(for: .seconds(Motion.voiceHomeTime))
      if phase == .dropping { phase = .off; said = "" }
    }
  }

  /// Carries the sent bubble to its prompt's card; a prompt that shows no card (it revised a plan) just goes
  func fly(_ prompt: VoiceFlight.Prompt) async {
    let flight = VoiceFlight.shared
    for _ in 0..<Self.cardWait where flight.target == nil && phase == .sending { try? await Task.sleep(for: .milliseconds(16)) }
    if phase == .sending, flight.prompt == prompt, flight.target != nil {
      withAnimation(Motion.voiceFly) { self.flight = 1 }
      try? await Task.sleep(for: .seconds(Motion.voiceFlyTime))
    }
    guard flight.prompt == prompt else { return }
    flight.land()
    // The card shows before the bubble over it goes
    try? await Task.sleep(for: .milliseconds(32))
    land()
  }

  /// The flight is over, or its composer has gone
  func land() {
    guard phase == .sending else { return }
    phase = .off
    said = ""
  }

  func hear(_ event: Dictation.Event) {
    switch event {
    case .listening:
      if started == nil { started = .now }
      if phase == .starting { phase = .listening }
    case .level(let level):
      guard phase == .listening else { return }
      samples.append((.now, level))
      if samples.count > Self.kept { samples.removeFirst(Self.kept / 2) }
    case .text(let text):
      guard phase == .listening || phase == .ending else { return }
      let first = said.isEmpty
      said = text
      if first { withAnimation(motion ? Motion.voiceOpen : nil) { out = 1 } }
    case .ended:
      // The recognizer has its own end too (a minute on Apple's servers): the words go to the field, not off unasked
      if phase != .ending { end = .edit }
      settle()
    case .failed(let why):
      failure = why
      end = .edit
      settle()
    }
  }

  private func settle() {
    guard on else { return }
    let text = said.trimmingCharacters(in: .whitespacesAndNewlines)
    if text.isEmpty { return drop() }
    taken = Taken(text: text, end: end, words: words)
    if end == .send, flies, motion {
      phase = .sending
      return
    }
    withAnimation(motion ? Motion.turnIn : nil) {
      phase = .off
      said = ""
    }
  }

  /// More levels than any screen's width of wave holds
  private static let kept = 2000
  /// The frames a prompt's card may take to show in the thread
  private static let cardWait = 15
}

struct VoiceWord: Identifiable, Equatable {
  let id = UUID()
  var text: String
  let rises: Bool
  var frame = CGRect.zero
}

/// The words' places in the bubble, set as the thread sets a prompt
enum VoiceFlow {
  static let padX = Metrics.s3 + Metrics.s0_5, padY = Metrics.s2_5

  /// The words with the punctuation and spaces after them, so a mark never starts a line on its own
  static func words(_ text: String) -> [String] {
    var out: [String] = []
    var at = text.startIndex
    func append(_ gap: Substring) {
      if gap.isEmpty { return }
      if out.isEmpty { out.append(String(gap)) } else { out[out.count - 1] += gap }
    }
    text.enumerateSubstrings(in: text.startIndex..., options: [.byWords, .substringNotRequired]) { _, range, _, _ in
      append(text[at..<range.lowerBound])
      out.append(String(text[range]))
      at = range.upperBound
    }
    append(text[at...])
    return out
  }

  /// Match once per recognition result. Inserting a word must not give the suffix new SwiftUI identities
  /// (and hence another flight from the bar). Punctuation can change without changing the word.
  static func follow(_ previous: [VoiceWord], text: String) -> [VoiceWord] {
    let next = words(text)
    let marks = CharacterSet.punctuationCharacters.union(.whitespacesAndNewlines)
    func key(_ word: String) -> String { word.trimmingCharacters(in: marks) }
    let changes = next.map(key).difference(from: previous.map { key($0.text) })
    var removed = IndexSet(), inserted = IndexSet()
    for change in changes {
      switch change {
      case .remove(let i, _, _): removed.insert(i)
      case .insert(let j, _, _): inserted.insert(j)
      }
    }
    var i = 0
    return next.enumerated().map { j, text in
      // Pair replacements in each gap for an in-place crossfade. Only additions past the old tail rise.
      if !inserted.contains(j) {
        while removed.contains(i) { i += 1 }
      } else if !removed.contains(i) {
        return VoiceWord(text: text, rises: i == previous.count)
      }
      var word = previous[i]
      i += 1
      word.text = text
      return word
    }
  }

  /// Past `lines` the bubble keeps its last ones: earlier words stand above it, at a negative `y`
  static func layout(_ words: [VoiceWord], room: CGFloat, lines: Int = Metrics.voiceLines) -> (words: [VoiceWord], size: CGSize) {
    guard !words.isEmpty else { return ([], .zero) }
    let line = WebType.text1.lineHeight
    let inner = room - padX * 2
    var x: CGFloat = 0, row = 0, widest: CGFloat = 0
    var out = words
    for i in out.indices {
      let word = out[i].text
      let w = width(word)
      let ink = width(word.trimmingCharacters(in: .whitespaces))
      if x > 0, x + ink > inner { x = 0; row += 1 }
      out[i].frame = CGRect(x: padX + x, y: padY + CGFloat(row) * line, width: w, height: line)
      widest = max(widest, x + ink)
      x += w
    }
    let over = max(0, row + 1 - lines)
    if over > 0 { for i in out.indices { out[i].frame.origin.y -= CGFloat(over) * line } }
    return (out, CGSize(width: ceil(widest) + padX * 2, height: CGFloat(row + 1 - over) * line + padY * 2))
  }

  private static func width(_ s: String) -> CGFloat {
    let font = InterFont.ctFont(size: WebType.text1.size, weight: .regular)
    let line = CTLineCreateWithAttributedString(NSAttributedString(string: s, attributes: [.init(kCTFontAttributeName as String): font]))
    // PingFang one wide, as the thread sets it
    let han = s.unicodeScalars.filter { $0.value >= 0x2E80 }.count
    return CTLineGetTypographicBounds(line, nil, nil, nil) + CGFloat(han) * WebType.text1.size * 0.02
  }
}

/// `-popup voice`: a take as a recognizer would report it, for recordings and screenshots (`voice.hold` leaves it open)
enum VoiceDemo {
  private static let line = "帮我看一下登录页为什么在 iPad 上会闪一下，然后把那个加载动画改成骨架屏，改完跑一遍测试。"

  static func play(_ draft: VoiceDraft, then end: VoiceDraft.End?) async {
    draft.start(words: [], silent: true)
    draft.hear(.listening)
    let meter = Task {
      var k = 0.0
      while !Task.isCancelled {
        k += 1
        draft.hear(.level(0.12 + 0.8 * abs(sin(k * 0.62) * (0.55 + 0.45 * sin(k * 0.17 + 1)))))
        try? await Task.sleep(for: .milliseconds(50))
      }
    }
    var said = ""
    for word in VoiceFlow.words(line) {
      try? await Task.sleep(for: .milliseconds(170))
      guard draft.on else { break }
      said += word
      draft.hear(.text(said))
    }
    guard let end else { return }
    try? await Task.sleep(for: .milliseconds(600))
    meter.cancel()
    draft.finish(end, silent: true)
    draft.hear(.ended)
  }
}
