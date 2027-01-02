import AcpiraDesign
import SwiftUI

// Voice input in the composer's bar. An empty idle field's trailing slot is a waveform; with a draft, attachments or a
// running turn it stands beside send/stop. A tap on the waveform turns the bar into the recorder: ×, the live wave,
// the time, stop (keep text in field), send. What is recognized leaves the bar as drops of its own glass, each carrying
// a word up into a bubble over it; tapping stop or the bubble puts the words in the field to edit them.

// MARK: - The slot

/// The five bars of the idle waveform
private struct WaveGlyph: View {
  private static let heights: [CGFloat] = [0.34, 0.66, 1, 0.66, 0.34]

  var body: some View {
    HStack(spacing: Metrics.voiceGlyphGap) {
      ForEach(Self.heights.indices, id: \.self) { i in
        Capsule().frame(width: Metrics.voiceGlyphBar, height: Metrics.voiceGlyphH * Self.heights[i])
      }
    }
    .frame(width: Metrics.barIcon, height: Metrics.barIcon)
  }
}

struct WaveButton: View {
  var action: () -> Void

  var body: some View {
    Button(action: action) {
      WaveGlyph()
        .foregroundStyle(Palette.cmpFg2)
        .frame(width: Metrics.barCtl, height: Metrics.barCtl)
        .contentShape(Circle())
    }
    .buttonStyle(PressButtonStyle())
    .accessibilityLabel(Text(web: t("voice.start")))
  }
}

/// One slot at the bar's end: the waveform while there is nothing to send, send as soon as there is
struct VoiceSendSlot<Send: View>: View {
  var wave: Bool
  var onVoice: () -> Void
  @ViewBuilder var send: Send
  @Environment(\.motionEnabled) private var motion

  var body: some View {
    ZStack {
      WaveButton(action: onVoice)
        .scaleEffect(wave ? 1 : 0.5).blur(radius: wave ? 0 : Metrics.s0_5).opacity(wave ? 1 : 0)
        .allowsHitTesting(wave).accessibilityHidden(!wave)
      send
        .scaleEffect(wave ? 0.4 : 1).opacity(wave ? 0 : 1)
        .allowsHitTesting(!wave).accessibilityHidden(wave)
    }
    .animation(motion ? Motion.voiceSlot : nil, value: wave)
  }
}

/// The resting bar and the recorder share one place: the one leaving is gone before the other shows
struct TakeTurns: ViewModifier {
  var shown: Bool
  @Environment(\.motionEnabled) private var motion

  func body(content: Content) -> some View {
    content.animation(motion ? shown ? Motion.turnIn : Motion.turnOut : nil) { $0.opacity(shown ? 1 : 0) }
  }
}

// MARK: - The recorder in the bar

/// The take so far, its newest sound at the trailing end and running off at the leading one. Every bar stands at a fixed
/// moment of the take and slides with it
private struct LiveWave: View {
  var draft: VoiceDraft

  var body: some View {
    TimelineView(.animation(paused: draft.phase != .listening)) { time in
      Canvas { ctx, size in
        let bar = Metrics.voiceBar, pitch = Metrics.voicePitch, speed = Metrics.voiceSpeed
        let started = draft.started ?? time.date
        let run = CGFloat(draft.seconds(time.date)) * speed
        let samples = draft.samples
        var k = samples.count - 1
        var i = Int(run / pitch)
        while true {
          let x = size.width - (run - CGFloat(i) * pitch) - bar
          if x < -bar { break }
          var level: CGFloat = 0
          if i >= 0 {
            let at = started.addingTimeInterval(Double(CGFloat(i) * pitch / speed))
            while k > 0, samples[k].at > at { k -= 1 }
            if k >= 0, samples[k].at <= at.addingTimeInterval(Self.sample) { level = samples[k].level }
          }
          let h = bar + (size.height - bar) * level * min(1, max(0, (size.width - x) / Metrics.voiceGrow))
          let fade = min(1, max(0, x / Metrics.voiceFade))
          ctx.fill(Path(roundedRect: CGRect(x: x, y: (size.height - h) / 2, width: bar, height: h), cornerRadius: bar / 2),
                   with: .color(Palette.fgStrong.opacity((level > Self.silence ? Metrics.voiceLoud : Metrics.voiceQuiet) * fade)))
          i -= 1
        }
      }
    }
    .frame(height: Metrics.voiceWaveH)
    .accessibilityHidden(true)
  }

  /// How long one level stands for, a little over the time between two
  private static let sample: Double = 0.08
  private static let silence: CGFloat = 0.02
}

/// ×, the wave, the time, stop: laid over the bar, whose chips it stands in for. Send keeps its place at the end
struct RecorderFace: View {
  var draft: VoiceDraft
  @Environment(\.motionEnabled) private var motion

  var body: some View {
    let on = draft.on
    let ending = draft.phase == .ending
    HStack(spacing: Metrics.s2) {
      Button {
        Haptics.play(.stop)
        draft.drop()
      } label: {
        Icon(.x, size: Metrics.barIcon)
          .foregroundStyle(Palette.cmpFg2)
          .frame(width: Metrics.barCtl, height: Metrics.barCtl)
          .contentShape(Circle())
      }
      .buttonStyle(PressButtonStyle())
      .accessibilityLabel(Text(web: t("voice.cancel")))
      .scaleEffect(on ? 1 : 0.4).rotationEffect(.degrees(on ? 0 : -90))
      LiveWave(draft: draft)
        // Drawn out of the slot's own waveform
        .scaleEffect(x: on ? 1 : 0.12, y: on ? 1 : 0.5, anchor: .trailing)
      HStack(spacing: 0) {
        TimelineView(.periodic(from: draft.started ?? .now, by: 0.25)) { time in
          let s = Int(draft.seconds(time.date))
          Text(verbatim: String(format: "%d:%02d", s / 60, s % 60))
            .textStyle(TypeScale.text3)
            .monospacedDigit()
            .foregroundStyle(Palette.cmpFg2)
            .fixedSize()
            .contentTransition(.identity)
            .transaction { $0.animation = nil }
        }
        Button {
          Haptics.play(.stop)
          draft.finish(.edit)
        } label: {
          RoundedRectangle(cornerRadius: Metrics.s0_5)
            .fill(Palette.cmpFg2)
            .frame(width: Metrics.barIcon / 2, height: Metrics.barIcon / 2)
            .opacity(ending ? 0.4 : 1)
            .frame(width: Metrics.barCtl, height: Metrics.barCtl)
            .contentShape(Circle())
        }
        .buttonStyle(PressButtonStyle())
        .disabled(ending)
        .accessibilityLabel(Text(web: t("voice.stop")))
        .scaleEffect(on ? 1 : 0.4)
      }
    }
    .padding(.trailing, Metrics.barCtl)
    .frame(height: Metrics.barCtl)
    .animation(motion ? Motion.voiceOpen : nil, value: on)
    .modifier(TakeTurns(shown: on))
    .allowsHitTesting(on)
    .accessibilityHidden(!on)
  }
}

// MARK: - The bubble

/// One geometry for the glass (inside the composer's container) and the words (over it), in the bar's space
struct VoiceBubble: Equatable {
  /// The bar's width
  var bar: CGFloat
  var size: CGSize

  private static let lead = Metrics.bubbleInset + Metrics.threadInset
  /// The widest bubble, as wide as the thread's own
  static func room(_ bar: CGFloat) -> CGFloat { bar - Metrics.bubbleInset - Metrics.threadInset * 2 }

  /// Standing over the bar
  var rest: CGRect { CGRect(x: Self.lead, y: -Metrics.gooGap - size.height, width: size.width, height: size.height) }

  /// Between the drop inside the bar it leaves as (0) and its rest (1)
  func frame(out t: CGFloat) -> CGRect {
    let seed = CGRect(x: Self.lead + Metrics.s1, y: (Metrics.barCtl - Metrics.voiceSeed) / 2, width: Metrics.voiceSeed, height: Metrics.voiceSeed)
    func m(_ a: CGFloat, _ b: CGFloat) -> CGFloat { a + (b - a) * t }
    return CGRect(x: m(seed.minX, rest.minX), y: m(seed.minY, rest.minY), width: max(0, m(seed.width, rest.width)), height: max(0, m(seed.height, rest.height)))
  }
}

/// The glass under the words: the bubble, and each word's drop on its way from the bar into it. Placed frame by frame
/// from animatable progress, as the liquid pickers are (Goo.swift)
struct VoiceGlass: View {
  var draft: VoiceDraft
  var bubble: VoiceBubble
  var words: [VoiceWord]
  @Environment(\.motionEnabled) private var motion

  var body: some View {
    ZStack(alignment: .topLeading) {
      if draft.phase != .off, draft.phase != .sending {
        BubbleGlass(out: draft.out, width: bubble.size.width, height: bubble.size.height, bar: bubble.bar)
          .animation(motion ? Motion.voiceGrow : nil, value: bubble.size)
          .transition(.identity)
        if draft.on, motion {
          ForEach(words) { word in
            if word.rises { WordDrop(word: word, bubble: bubble).transition(.identity) }
          }
        }
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .allowsHitTesting(false)
  }
}

private struct BubbleGlass: View, Animatable {
  var out: CGFloat
  var width: CGFloat
  var height: CGFloat
  var bar: CGFloat
  var animatableData: AnimatablePair<CGFloat, AnimatablePair<CGFloat, CGFloat>> {
    get { .init(out, .init(width, height)) }
    set { out = newValue.first; width = newValue.second.first; height = newValue.second.second }
  }

  var body: some View {
    if out > 0.001 {
      let f = VoiceBubble(bar: bar, size: CGSize(width: width, height: height)).frame(out: out)
      let shape = RoundedRectangle(cornerRadius: min(Metrics.rBubble, f.height / 2), style: .continuous)
      ZStack {
        shape.fill(Palette.gooBacking).opacity(Double(out) * Metrics.voiceBacking)
        Color.clear.glassSurface(GlassStyle.bar, in: shape).glassMorph(.identity)
      }
      .frame(width: f.width, height: f.height)
      .position(x: f.midX, y: f.midY)
    }
  }
}

/// A word's drop: out of the bar under the word's place, into the bubble's edge, gone once inside
private struct WordDrop: View {
  var word: VoiceWord
  var bubble: VoiceBubble
  @State private var t: CGFloat = 0

  var body: some View {
    DropGlass(t: t, x: bubble.rest.minX + word.frame.midX, from: Metrics.barCtl / 2, to: bubble.rest.minY + word.frame.midY,
              width: min(word.frame.width + Metrics.s2, Metrics.voiceDropMax))
      .onAppear { withAnimation(Motion.voiceRise) { t = 1 } }
  }
}

private struct DropGlass: View, Animatable {
  var t: CGFloat
  var x: CGFloat
  var from: CGFloat
  var to: CGFloat
  var width: CGFloat
  var animatableData: CGFloat { get { t } set { t = newValue } }

  var body: some View {
    // A view of its own at every moment, or `onAppear` never starts it
    Color.clear.frame(width: 1, height: 1)
    if t > 0.001, t < 0.97 {
      // Tall while it pulls away, round again as it lands
      Color.clear
        .frame(width: Metrics.voiceDropW + (width - Metrics.voiceDropW) * t, height: Metrics.voiceDropH + Metrics.voiceDropPull * sin(.pi * t))
        .glassSurface(GlassStyle.bar, in: Capsule())
        .glassMorph(.identity)
        .transition(.identity)
        .position(x: x, y: from + (to - from) * t)
    }
  }
}

/// The words over the glass, each riding up from the bar
struct VoiceWords: View {
  var draft: VoiceDraft
  var bubble: VoiceBubble
  var words: [VoiceWord]

  var body: some View {
    ZStack(alignment: .topLeading) {
      if draft.phase != .off, draft.phase != .sending {
        ForEach(words) { RisingWord(word: $0, bubble: bubble, home: draft.phase == .dropping).transition(.identity) }
        if draft.on, !words.isEmpty {
          Button { draft.finish(.edit) } label: { Color.clear.contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .frame(width: bubble.rest.width, height: bubble.rest.height)
            .position(x: bubble.rest.midX, y: bubble.rest.midY)
            .accessibilityLabel(Text(verbatim: draft.said))
            .accessibilityHint(Text(web: t("mobile.voice.edit")))
        }
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
  }
}

private struct RisingWord: View {
  var word: VoiceWord
  var bubble: VoiceBubble
  var home: Bool
  @State private var up = false
  @Environment(\.motionEnabled) private var motion

  var body: some View {
    let rest = bubble.rest
    let there = (up || !motion) && !home
    let inPlace = there || (!word.rises && !home)
    let entrance = word.rises ? Motion.voiceWord : Motion.voiceInsert
    Text(web: word.text, paragraph: false).textStyle(WebType.text1)
      .foregroundStyle(Palette.fgStrong)
      .fixedSize()
      // A whole-word opacity transition also dims the unchanged letters when a word grows or gains a comma.
      .contentTransition(motion ? .interpolate : .identity)
      .animation(motion ? Motion.voiceTurn : nil, value: word.text)
      .scaleEffect(inPlace ? 1 : 0.35)
      .blur(radius: inPlace ? 0 : Metrics.s1)
      // A word whose line has risen out of the bubble's top
      .opacity(there && word.frame.minY >= VoiceFlow.padY ? 1 : 0)
      .position(x: rest.minX + word.frame.midX, y: inPlace ? rest.minY + word.frame.midY : Metrics.barCtl / 2)
      .animation(motion ? home ? Motion.voiceHome : entrance : nil, value: there)
      // The words already up keep their place on the bubble as a new line lifts it
      .animation(motion ? Motion.voiceGrow : nil, value: rest.minY + word.frame.minY)
      // and glide along the line as one before them gets longer or shorter
      .animation(motion ? Motion.voiceGrow : nil, value: word.frame.midX)
      .onAppear { up = true }
      .allowsHitTesting(false)
      .accessibilityHidden(true)
  }
}
