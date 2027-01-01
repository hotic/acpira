import AcpiraDesign
import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

// A spoken message on its way from the bubble over the bar into the thread. The prompt's own card is laid out at once
// but stays unseen, telling where it stands while the thread scrolls to it; the bubble flies there and the card takes
// over in its place.

/// The one message in flight: the composer starts it, the prompt's card in the thread answers it
@Observable final class VoiceFlight {
  struct Prompt: Equatable {
    var text: String
    /// The first place in the session it can have: the same words said before keep their card
    var from: Int
  }

  static let shared = VoiceFlight()
  private(set) var prompt: Prompt?
  /// Where its card stands on the screen now, read by the bubble as it draws
  @ObservationIgnored var target: CGRect?

  func start(_ prompt: Prompt) {
    target = nil
    self.prompt = prompt
  }

  func land() { if prompt != nil { prompt = nil } }

  func carries(_ text: String, at index: Int?) -> Bool {
    guard let prompt, let index else { return false }
    return index >= prompt.from && text == prompt.text
  }
}

/// The sent bubble between the bar and its card: glass no longer, the thread's own bubble on the way
struct FlyingBubble: View, Animatable {
  var t: CGFloat
  var start: CGRect
  /// The bar's space on the screen
  var origin: CGPoint
  var words: [VoiceWord]
  var animatableData: CGFloat { get { t } set { t = newValue } }

  var body: some View {
    let goal = VoiceFlight.shared.target.map { $0.offsetBy(dx: -origin.x, dy: -origin.y) } ?? start
    func m(_ a: CGFloat, _ b: CGFloat) -> CGFloat { a + (b - a) * t }
    let f = CGRect(x: m(start.minX, goal.minX), y: m(start.minY, goal.minY), width: max(0, m(start.width, goal.width)), height: max(0, m(start.height, goal.height)))
    let shape = RoundedRectangle(cornerRadius: Metrics.rBubble)
    return ZStack(alignment: .topLeading) {
      shape.fill(Palette.bg0).overlay(shape.fill(Palette.bubbleBg))
        .overlay(shape.fill(Palette.cardBg).overlay(shape.strokeBorder(Palette.cardLine)).opacity(Double(min(1, max(0, 1 - t * Metrics.voiceShed)))))
      ForEach(words) { word in
        Text(web: word.text, paragraph: false).textStyle(WebType.text1)
          .foregroundStyle(Palette.fgStrong)
          .fixedSize()
          // Held to the foot: lines that had risen out of the bubble come back as it opens to the card's height
          .position(x: word.frame.midX, y: f.height - start.height + word.frame.midY)
      }
    }
    .frame(width: f.width, height: f.height, alignment: .topLeading)
    .clipShape(shape)
    .position(x: f.midX, y: f.midY)
    .allowsHitTesting(false)
    .accessibilityHidden(true)
  }
}

/// The prompt's card while its bubble is still on the way: unseen, telling where it stands
struct VoiceLanding: ViewModifier {
  var text: String
  var index: Int?

  func body(content: Content) -> some View {
    let flying = VoiceFlight.shared.carries(text, at: index)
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
