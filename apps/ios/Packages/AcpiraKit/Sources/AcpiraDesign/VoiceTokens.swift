import SwiftUI

// Voice input in the composer's bar (AcpiraUI/Chat/VoiceBar.swift)

public extension Metrics {
  /// The idle waveform's five bars: their width, the gap between them, and the middle one's height in the `barIcon` box
  static let voiceGlyphBar: CGFloat = 2
  static let voiceGlyphGap: CGFloat = 2.5
  static let voiceGlyphH: CGFloat = 17
  /// The live wave: a bar's width, the pitch bars stand at, their full height, and how far the wave slides in a second
  static let voiceBar: CGFloat = 2.5
  static let voicePitch: CGFloat = 5
  static let voiceWaveH: CGFloat = 24
  static let voiceSpeed: CGFloat = 46
  /// The stretch over which its newest bars grow, and over which its oldest fade
  static let voiceGrow: CGFloat = 18
  static let voiceFade: CGFloat = 36
  /// The lines a take's bubble shows; earlier ones have risen out of it
  static let voiceLines = 7
  /// The drop the bubble leaves the bar as, and a word's: its size as it leaves, how much taller it pulls on the way,
  /// and the widest it lands
  static let voiceSeed: CGFloat = 24
  static let voiceDropW: CGFloat = 18
  static let voiceDropH: CGFloat = 22
  static let voiceDropPull: CGFloat = 16
  static let voiceDropMax: CGFloat = 64
  /// The glass's own backing under the words, lighter than a picker panel's
  static let voiceBacking: Double = 0.7
  /// A quiet moment's bar in the wave, and a loud one's
  static let voiceQuiet: Double = 0.26
  static let voiceLoud: Double = 0.92
  /// How much faster than its flight a sent bubble sheds the card's look for the thread's
  static let voiceShed: CGFloat = 1.6
}

public extension Motion {
  /// The bar turning into the recorder and the bubble leaving it, the bubble growing with its words, and all of it home
  static let voiceOpen = Animation.spring(response: 0.55, dampingFraction: 0.72)
  static let voiceGrow = Animation.smooth(duration: 0.36)
  static let voiceHome = Animation.smooth(duration: 0.34)
  static let voiceHomeTime: Double = 0.36
  /// The sent bubble's flight into the thread, and when it has settled there
  static let voiceFly = Animation.spring(response: 0.52, dampingFraction: 0.86)
  static let voiceFlyTime: Double = 0.62
  /// A word's drop out of the bar, and the word on it
  static let voiceRise = Animation.smooth(duration: 0.6)
  static let voiceWord = Animation.smooth(duration: 0.46)
  /// A word heard differently, turning into the other
  static let voiceTurn = Animation.easeOut(duration: 0.2)
  /// A correction inserted in the middle waits for the old words to make room.
  static let voiceInsert = voiceTurn.delay(0.14)
  /// The slot at the bar's end trading the waveform for send
  static let voiceSlot = Animation.spring(response: 0.34, dampingFraction: 0.68)
  /// Two things in one place: the one leaving is gone before the other shows
  static let turnIn = Animation.easeOut(duration: 0.2).delay(0.1)
  static let turnOut = Animation.easeOut(duration: 0.1)
}
