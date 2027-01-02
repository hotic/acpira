package cc.hotic.acpira.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.isUnspecified
import androidx.compose.ui.unit.lerp
import androidx.compose.ui.unit.sp
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.VoiceMetrics
import cc.hotic.acpira.design.WebType
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.math.roundToInt

// Root-level voice bubble flight (apps/ios Chat/VoiceFlight.swift): carries a sent spoken message from the dictation
// bubble over the composer bar to its landing UserBubble anywhere in the thread, including across NewSession -> Chat.

data class VoiceFlightPrompt(
  val text: String,
  val fromIndex: Int,
  /** Null when launching from NewSessionScreen (matches turn 0 of the incoming chat) */
  val sessionId: String? = null,
)

data class VoiceFlightActive(
  val id: Long,
  val prompt: VoiceFlightPrompt,
  /** Dictation bubble bounds in root coordinates at the moment Send was tapped */
  val start: Rect,
  val maxWaitMs: Long,
)

@Stable
class VoiceFlight {
  var active by mutableStateOf<VoiceFlightActive?>(null)
    private set
  var target by mutableStateOf<Rect?>(null)
    private set
  /** True once the bubble has landed and the real UserBubble is revealed underneath before the overlay clears */
  var revealed by mutableStateOf(false)
    private set
  private var nextId = 0L

  fun launch(prompt: VoiceFlightPrompt, start: Rect, maxWaitMs: Long = EXISTING_WAIT_MS, motion: Boolean = true) {
    cancel()
    if (!motion || start.width <= 0f || start.height <= 0f) return
    val clean = prompt.text.trim()
    if (clean.isEmpty()) return
    active = VoiceFlightActive(++nextId, prompt.copy(text = clean), start, maxWaitMs)
  }

  /** True when the given UserBubble is the active flight's landing card (stays true through handoff reveal so bounds stay locked) */
  fun tracks(sessionId: String?, text: String, index: Int?): Boolean {
    val cur = active ?: return false
    if (index == null) return false
    val wanted = cur.prompt.sessionId
    if (wanted != null) {
      if (sessionId != null && sessionId != wanted) return false
      if (index < cur.prompt.fromIndex) return false
    } else {
      if (index != 0) return false
    }
    return text.trim() == cur.prompt.text
  }

  /** True while the landing UserBubble should remain invisible under the flying overlay */
  fun carries(sessionId: String?, text: String, index: Int?): Boolean = !revealed && tracks(sessionId, text, index)

  /** True while a sent voice prompt is still in flight and the responding agent turn should stay hidden until landing */
  fun holdsAgent(sessionId: String?, index: Int): Boolean {
    val cur = active ?: return false
    if (revealed) return false
    val wanted = cur.prompt.sessionId
    if (wanted != null) {
      if (sessionId != null && sessionId != wanted) return false
      return index > cur.prompt.fromIndex
    }
    return index >= 1
  }

  fun reportTarget(rect: Rect) {
    if (active != null && rect.width > 0f && rect.height > 0f) {
      target = rect
    }
  }

  internal fun revealCard() {
    if (active != null) revealed = true
  }

  internal fun finish(id: Long) {
    if (active?.id != id) return
    cancel()
  }

  fun cancel() {
    active = null
    target = null
    revealed = false
  }

  companion object {
    const val EXISTING_WAIT_MS = 600L
    const val NEW_SESSION_WAIT_MS = 3000L
  }
}

val LocalVoiceFlight = staticCompositionLocalOf { VoiceFlight() }

/**
 * Overlay mounted over the root stack in [Root]: holds the spoken bubble in place while the thread lays out (or while
 * NewSession transitions to Chat), then flies it smoothly without bounce to the real [UserBubble]'s frame.
 */
@Composable
internal fun VoiceFlightLayer(flight: VoiceFlight, motion: Boolean) {
  val active = flight.active ?: return
  val progress = remember(active.id) { Animatable(0f) }
  var layerOrigin by remember { mutableStateOf(Offset.Zero) }

  LaunchedEffect(active.id, motion) {
    if (!motion) {
      flight.cancel()
      return@LaunchedEffect
    }
    val landed = withTimeoutOrNull(active.maxWaitMs) {
      snapshotFlow { flight.target }.first { it != null && it.width > 0f && it.height > 0f }
    }
    if (landed == null) {
      flight.cancel()
      return@LaunchedEffect
    }
    progress.animateTo(1f, spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = FLY_STIFFNESS))
    flight.revealCard()
    // Wait for Compose to commit one frame with the real UserBubble visible before removing the opaque overlay.
    withFrameNanos { }
    withFrameNanos { }
    flight.finish(active.id)
  }

  val density = LocalDensity.current
  val t = progress.value.coerceIn(0f, 1f)
  val from = active.start.translate(-layerOrigin)
  val goal = (flight.target ?: active.start).translate(-layerOrigin)
  val left = from.left + (goal.left - from.left) * t
  val top = from.top + (goal.top - from.top) * t
  val widthPx = (from.width + (goal.width - from.width) * t).coerceAtLeast(1f)
  val heightPx = (from.height + (goal.height - from.height) * t).coerceAtLeast(1f)
  val shape = RoundedCornerShape(Metrics.rBubble)
  val veil = (1f - t * SHED_RATE).coerceIn(0f, 1f)
  val padX = lerp(VoiceMetrics.bubblePadX, Metrics.pad + Metrics.s1, t)
  val padY = lerp(VoiceMetrics.bubblePadY, Metrics.gap, t)
  val textColor = lerp(Palette.fgStrong, Palette.fg1, t)
  val baseStyle = LocalTextStyle.current
  val targetSpacing = if (baseStyle.letterSpacing.isUnspecified) 0.sp else baseStyle.letterSpacing
  val letterSpacing = lerp(0.sp, targetSpacing, t)
  val lineHeight = lerp(WebType.text1.lineHeight, Type.bodyLine, t)
  // Keep clipped long dictations anchored to their foot as they expand; normal prompts sit top-aligned like UserBubble.
  val clippedExpand = goal.height > from.height + with(density) { Type.bodyLine.toPx() } * 0.5f
  val borderColor = Palette.line
  val cardColor = Palette.bg1

  Box(
    Modifier
      .fillMaxSize()
      .onGloballyPositioned { layerOrigin = it.boundsInRoot().topLeft },
  ) {
    Box(
      modifier = Modifier
        .offset { IntOffset(left.roundToInt(), top.roundToInt()) }
        .size(with(density) { widthPx.toDp() }, with(density) { heightPx.toDp() })
        .clip(shape)
        // Opaque bg0 backing matches UserBubble on the page and prevents double-alpha brightening during handoff.
        .background(Palette.bg0)
        .background(Palette.bubbleBg)
        .then(
          if (veil > 0.01f) {
            Modifier
              .background(cardColor.copy(alpha = cardColor.alpha * veil))
              .border(Metrics.hairline, borderColor.copy(alpha = borderColor.alpha * veil), shape)
          } else Modifier,
        )
        .padding(horizontal = padX, vertical = padY)
        .clipToBounds(),
      contentAlignment = if (clippedExpand) Alignment.BottomStart else Alignment.TopStart,
    ) {
      Text(
        text = active.prompt.text,
        style = baseStyle.copy(
          color = textColor,
          fontSize = Type.body,
          lineHeight = lineHeight,
          letterSpacing = letterSpacing,
        ),
      )
    }
  }
}

/**
 * Holds the responding agent turn invisible while its voice bubble is still in flight (preserving layout space so the
 * thread never shifts), then fades it in gently as soon as the bubble lands.
 */
@Composable
internal fun VoiceAgentHold(
  flight: VoiceFlight,
  sessionId: String?,
  index: Int,
  motion: Boolean,
  modifier: Modifier = Modifier,
  content: @Composable () -> Unit,
) {
  val held = flight.holdsAgent(sessionId, index)
  val alpha = remember { Animatable(if (held) 0f else 1f) }
  LaunchedEffect(held, motion) {
    if (held) {
      alpha.snapTo(0f)
    } else if (alpha.value < 1f) {
      if (motion) alpha.animateTo(1f, tween(AGENT_REVEAL_MS, easing = FastOutSlowInEasing))
      else alpha.snapTo(1f)
    }
  }
  Box(modifier.graphicsLayer { this.alpha = if (held) 0f else alpha.value }) {
    content()
  }
}

private const val FLY_STIFFNESS = 240f
private const val SHED_RATE = 1.6f
private const val AGENT_REVEAL_MS = 220
