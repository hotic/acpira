package cc.hotic.acpira.design

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.ui.unit.dp

// Voice input tokens for the composer bar and live bubble (apps/ios AcpiraDesign/VoiceTokens.swift).

object VoiceMetrics {
  /** The idle waveform's five bars: width, gap, and peak height inside Metrics.barIcon */
  val glyphBar = 2.dp
  val glyphGap = 2.5.dp
  val glyphHeight = 17.dp
  val glyphBars = floatArrayOf(0.34f, 0.66f, 1f, 0.66f, 0.34f)

  /** The live scrolling waveform: bar width, pitch, full height, scroll speed (dp/s), grow/fade edges */
  val waveBar = 2.5.dp
  val wavePitch = 5.dp
  val waveHeight = 24.dp
  val waveSpeed = 46.dp
  val waveGrow = 18.dp
  val waveFade = 36.dp

  /** Maximum visible lines in the live bubble; earlier lines rise and fade out above it */
  const val maxLines = 7
  const val compactMaxLines = 3

  /** Bubble inner padding matching prompt bubbles (Metrics.s3 + Metrics.s0_5, Metrics.s2 + Metrics.s0_5) */
  val bubblePadX = Metrics.s3 + Metrics.s0_5
  val bubblePadY = Metrics.s2 + Metrics.s0_5

  /** Local vertical rise distance for newly spoken tail words */
  val wordRise = 14.dp
  /** Slight scale lift on rising words; no bounce past 1f */
  const val wordScaleFrom = 0.88f

  /** Quiet and loud bar opacities in the live waveform */
  const val quietAlpha = 0.26f
  const val loudAlpha = 0.92f
  const val silenceFloor = 0.02f
  const val sampleSpanMs = 80L
}

object VoiceMotion {
  /** Strictly monotonic ease-out curve (no overshoot/bounce) for rising words and bubble reveal */
  val monotonicOut = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)

  const val openMs = 260
  const val homeMs = 240
  const val wordRiseMs = 300
  const val wordFadeMs = 200
  /** Middle insertions wait for gliding suffix words to clear their slot (~90% of wordGlideMs on FastOutSlowInEasing) */
  const val wordInsertDelayMs = 140
  const val wordGlideMs = 220
  const val wordTurnInMs = 160
  const val wordTurnOutMs = 120
  const val turnInMs = 180
  const val turnInDelayMs = 90
  const val turnOutMs = 90
  const val slotMs = 220

  /** No-bounce critically damped spring for bubble resize and existing-word gliding */
  fun <T> settle() = spring<T>(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = 420f)
  fun <T> rise() = tween<T>(durationMillis = wordRiseMs, easing = monotonicOut)
  fun <T> fade() = tween<T>(durationMillis = wordFadeMs, easing = FastOutSlowInEasing)
  /** Mid-sentence insertion fade (apps/ios Motion.voiceInsert): waits for existing words to make room */
  fun <T> insert() = tween<T>(durationMillis = wordFadeMs, delayMillis = wordInsertDelayMs, easing = FastOutSlowInEasing)
  fun <T> glide() = tween<T>(durationMillis = wordGlideMs, easing = FastOutSlowInEasing)
  fun <T> open() = tween<T>(durationMillis = openMs, easing = monotonicOut)
  fun <T> home() = tween<T>(durationMillis = homeMs, easing = FastOutSlowInEasing)
  fun <T> slot() = tween<T>(durationMillis = slotMs, easing = monotonicOut)
}
