import AcpiraDesign
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

// A spoken message on its way from the bubble over the bar into the thread (including across a new-session transition).
// The prompt's own card is laid out at once but stays unseen, telling where it stands while the thread scrolls or opens
// to it; the root-level overlay carries the bubble there and the card takes over in its place.

/// The one message in flight: any composer starts it, `VoiceFlightLayer` draws it over the root stack, and the prompt's
/// card in the thread reports its landing rect
@Observable final class VoiceFlight {
  struct Prompt: Equatable {
    var text: String
    /// The first place in the session it can have: the same words said before keep their card
    var from: Int
    /// Session id for an existing chat; nil when launching from NewSessionScreen (matches turn 0 of the incoming chat)
    var session: String? = nil
  }

  struct Active {
    let id = UUID()
    let prompt: Prompt
    /// Bubble frame in global window coordinates where dictation ended
    let start: CGRect
    let words: [VoiceWord]
  }

  static let shared = VoiceFlight()
  private(set) var prompt: Prompt?
  private(set) var active: Active?
  /// Flight progress (0 at start, 1 at landing target)
  private(set) var progress: CGFloat = 0
  /// Where its card stands on the screen now (global window coordinates), read by the bubble as it draws
  @ObservationIgnored var target: CGRect?
  @ObservationIgnored private var task: Task<Void, Never>?

  func start(_ prompt: Prompt) {
    target = nil
    self.prompt = prompt
  }

  func land() { if prompt != nil { prompt = nil } }

  /// Launches a root-overlay flight that outlives page transitions (such as NewSessionScreen -> ChatScreen).
  func launch(prompt: Prompt, start: CGRect, words: [VoiceWord], maxWaitMs: Int = 600, motion: Bool = true) {
    cancel()
    guard motion, start.width > 0, start.height > 0 else { return }
    let flight = Active(prompt: prompt, start: start, words: words)
    self.target = nil
    self.prompt = prompt
    self.progress = 0
    self.active = flight
    let myId = flight.id
    let steps = max(1, maxWaitMs / 16)
    task = Task { @MainActor [weak self] in
      guard let self else { return }
      for _ in 0..<steps where self.target == nil && self.active?.id == myId && !Task.isCancelled {
        try? await Task.sleep(for: .milliseconds(16))
      }
      guard self.active?.id == myId, !Task.isCancelled else { return }
      guard let goal = self.target, goal.width > 0, goal.height > 0 else {
        self.cancel()
        return
      }
      withAnimation(Motion.voiceFly) { self.progress = 1 }
      try? await Task.sleep(for: .seconds(Motion.voiceFlyTime))
      guard self.active?.id == myId, !Task.isCancelled else { return }
      // Reveal the real card before removing the overlay so the handoff never flashes.
      self.prompt = nil
      try? await Task.sleep(for: .milliseconds(32))
      guard self.active?.id == myId else { return }
      self.active = nil
      self.progress = 0
      self.target = nil
    }
  }

  /// Cancels any active flight (e.g. when starting a new session failed or the user navigated away)
  func cancel() {
    task?.cancel()
    task = nil
    prompt = nil
    active = nil
    progress = 0
    target = nil
  }

  func carries(_ text: String, at index: Int?, session: String? = nil) -> Bool {
    guard let prompt, let index else { return false }
    if let wanted = prompt.session {
      if let session, session != wanted { return false }
      guard index >= prompt.from else { return false }
    } else {
      // A new session's first prompt always lands at turn 0.
      guard index == 0 else { return false }
    }
    return text.trimmingCharacters(in: .whitespacesAndNewlines) == prompt.text
  }

  /// True while a sent voice prompt is still in flight and the responding agent turn after it should stay hidden
  /// (keeping its layout space) until the bubble lands.
  func holdsAgent(at index: Int, session: String? = nil) -> Bool {
    guard let prompt else { return false }
    if let wanted = prompt.session {
      if let session, session != wanted { return false }
      return index > prompt.from
    }
    // New session: turn 0 is the flying prompt, so turn 1+ is its responding agent turn.
    return index >= 1
  }
}

/// Root-level overlay carrying the sent voice bubble across scroll reflows and NewSession -> Chat replacements
struct VoiceFlightLayer: View {
  var body: some View {
    if let active = VoiceFlight.shared.active {
      GeometryReader { proxy in
        FlyingBubble(t: VoiceFlight.shared.progress, start: active.start,
                     origin: proxy.frame(in: .global).origin, words: active.words)
      }
      .ignoresSafeArea()
      .allowsHitTesting(false)
      .accessibilityHidden(true)
    }
  }
}

/// The sent bubble between the bar and its card: glass no longer, the thread's own bubble on the way
struct FlyingBubble: View, Animatable {
  var t: CGFloat
  /// Bubble start frame in global window coordinates
  var start: CGRect
  /// The overlay's origin in global window coordinates
  var origin: CGPoint
  var words: [VoiceWord]
  var animatableData: CGFloat { get { t } set { t = newValue } }

  var body: some View {
    let from = start.offsetBy(dx: -origin.x, dy: -origin.y)
    let goal = VoiceFlight.shared.target.map { $0.offsetBy(dx: -origin.x, dy: -origin.y) } ?? from
    func m(_ a: CGFloat, _ b: CGFloat) -> CGFloat { a + (b - a) * t }
    let f = CGRect(x: m(from.minX, goal.minX), y: m(from.minY, goal.minY),
                   width: max(0, m(from.width, goal.width)), height: max(0, m(from.height, goal.height)))
    let shape = RoundedRectangle(cornerRadius: Metrics.rBubble)
    return ZStack(alignment: .topLeading) {
      shape.fill(Palette.bg0).overlay(shape.fill(Palette.bubbleBg))
        .overlay(shape.fill(Palette.cardBg).overlay(shape.strokeBorder(Palette.cardLine)).opacity(Double(min(1, max(0, 1 - t * Metrics.voiceShed)))))
      ForEach(words) { word in
        Text(web: word.text, paragraph: false).textStyle(WebType.text1)
          .foregroundStyle(Palette.fgStrong)
          .fixedSize()
          // Held to the foot: lines that had risen out of the bubble come back as it opens to the card's height
          .position(x: word.frame.midX, y: f.height - from.height + word.frame.midY)
      }
    }
    .frame(width: f.width, height: f.height, alignment: .topLeading)
    .clipShape(shape)
    .position(x: f.midX, y: f.midY)
    .allowsHitTesting(false)
    .accessibilityHidden(true)
  }
}

/// Holds the responding agent row invisible while its prompt bubble is still in flight, then fades it in gently
/// once the bubble lands (keeping its layout space throughout so the thread never shifts on reveal).
struct VoiceAgentHold: ViewModifier {
  var index: Int
  @Environment(\.media) private var media
  @Environment(\.motionEnabled) private var motion

  func body(content: Content) -> some View {
    let held = VoiceFlight.shared.holdsAgent(at: index, session: media.session)
    content
      .opacity(held ? 0 : 1)
      .animation(motion && !held ? .easeOut(duration: agentRevealDuration) : nil, value: held)
  }
}

private let agentRevealDuration: Double = 0.22

/// The prompt's card while its bubble is still on the way: unseen, telling where it stands
struct VoiceLanding: ViewModifier {
  var text: String
  var index: Int?
  var session: String? = nil

  func body(content: Content) -> some View {
    let flying = VoiceFlight.shared.carries(text, at: index, session: session)
    content
      .opacity(flying ? 0 : 1)
      #if canImport(UIKit)
      .background { if flying { ScreenProbe() } }
      #endif
  }
}

#if canImport(UIKit)
/// Reports its frame on the screen each frame: the thread scrolls in a collection view, which SwiftUI's geometry
/// callbacks do not follow
private struct ScreenProbe: UIViewRepresentable {
  final class Probe: UIView {
    private var link: CADisplayLink?

    override func didMoveToWindow() {
      super.didMoveToWindow()
      stop()
      guard window != nil else { return }
      let link = CADisplayLink(target: self, selector: #selector(tick))
      link.add(to: .main, forMode: .common)
      self.link = link
      tick()
    }

    func stop() { link?.invalidate(); link = nil }

    @objc private func tick() {
      if window != nil, bounds.width > 0 { VoiceFlight.shared.target = convert(bounds, to: nil) }
    }
  }

  func makeUIView(context: Context) -> Probe {
    let view = Probe()
    view.isUserInteractionEnabled = false
    return view
  }

  func updateUIView(_ view: Probe, context: Context) {}
  static func dismantleUIView(_ view: Probe, coordinator: ()) { view.stop() }
}
#endif
