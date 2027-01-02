package cc.hotic.acpira.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.rememberTextMeasurer
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.VoiceMetrics
import cc.hotic.acpira.design.VoiceMotion
import cc.hotic.acpira.design.WebType
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.TrackedWord
import cc.hotic.acpira.logic.VoiceDraft
import cc.hotic.acpira.logic.VoiceEnd
import cc.hotic.acpira.logic.VoicePhase
import cc.hotic.acpira.logic.splitMark
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.ceil
import kotlin.math.max

// Voice input UI in the composer bar and its live speech bubble (apps/ios Chat/VoiceBar.swift).
// An empty idle composer bar shows a five-bar waveform in the trailing slot; with a draft, attachments or a running
// turn it stands beside send/stop. Tapping it turns the bar into the recorder (cancel ×, scrolling live loudness wave,
// elapsed timer, stop ■ to keep text in the field, send). Recognized words appear in a right-aligned bubble over the
// bar: existing words keep stable ids and glide smoothly when siblings shift, mid-sentence insertions fade in place,
// and only newly spoken tail words rise monotonically without overshoot or frame-0 flash.

/** App-level voice settings flowed down from Root to every Composer */
@Immutable
data class VoiceSettings(
  val enabled: Boolean = true,
  val resolvedLanguage: String? = null,
  val words: List<String> = emptyList(),
)

val LocalVoiceSettings = compositionLocalOf { VoiceSettings() }

/** Five vertical capsule bars of the idle voice trigger */
@Composable
private fun WaveGlyph() {
  val ink = Palette.fg2
  Row(
    modifier = Modifier.size(Metrics.barIcon),
    horizontalArrangement = Arrangement.spacedBy(VoiceMetrics.glyphGap, Alignment.CenterHorizontally),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    for (ratio in VoiceMetrics.glyphBars) {
      Box(
        Modifier
          .width(VoiceMetrics.glyphBar)
          .height(VoiceMetrics.glyphHeight * ratio)
          .background(ink, CircleShape),
      )
    }
  }
}

/** Idle voice trigger inside a bar-tall circular touch target */
@Composable
internal fun WaveButton(
  enabled: Boolean = true,
  modifier: Modifier = Modifier,
  onClick: () -> Unit,
) {
  val label = t("voice.start")
  Box(
    modifier
      .size(Metrics.barCtl)
      .clip(CircleShape)
      .then(if (enabled) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier)
      .then(if (enabled) Modifier.semantics { contentDescription = label }.testTag("composer.voice") else Modifier.clearAndSetSemantics {}),
    contentAlignment = Alignment.Center,
  ) { WaveGlyph() }
}

/** Trailing bar slot trading the waveform trigger for Send as soon as text, attachments, or recording are active */
@Composable
internal fun VoiceSendSlot(
  wave: Boolean,
  motion: Boolean,
  onVoice: () -> Unit,
  send: @Composable () -> Unit,
) {
  val progress by animateFloatAsState(
    targetValue = if (wave) 1f else 0f,
    animationSpec = if (motion) VoiceMotion.slot() else snap(),
    label = "voiceSlot",
  )
  Box(Modifier.size(Metrics.barCtl), contentAlignment = Alignment.Center) {
    if (progress > SLOT_GONE || wave) {
      Box(
        Modifier.graphicsLayer {
          val s = WAVE_SCALE_FROM + (1f - WAVE_SCALE_FROM) * progress
          scaleX = s
          scaleY = s
          alpha = progress
        },
      ) {
        WaveButton(enabled = wave, onClick = onVoice)
      }
    }
    if (progress < 1f - SLOT_GONE || !wave) {
      Box(
        Modifier
          .graphicsLayer {
            val inv = 1f - progress
            val s = SEND_SCALE_FROM + (1f - SEND_SCALE_FROM) * inv
            scaleX = s
            scaleY = s
            alpha = inv
          }
          .then(if (wave) Modifier.clearAndSetSemantics {} else Modifier),
      ) {
        send()
      }
    }
  }
}

/** Sequential opacity for the resting bar and recorder face sharing the same space: leaving exits before entering shows */
@Composable
internal fun takeTurnsAlpha(shown: Boolean, motion: Boolean): Float {
  val alpha by animateFloatAsState(
    targetValue = if (shown) 1f else 0f,
    animationSpec = when {
      !motion -> snap()
      shown -> tween(VoiceMotion.turnInMs, delayMillis = VoiceMotion.turnInDelayMs, easing = FastOutSlowInEasing)
      else -> tween(VoiceMotion.turnOutMs, easing = FastOutSlowInEasing)
    },
    label = "takeTurns",
  )
  return alpha
}

/**
 * Recorder face overlaid inside the composer bar: cancel ×, live scrolling waveform, elapsed time, stop ■.
 * Leaves trailing room for SendButton in its fixed bottom-end slot.
 */
@Composable
internal fun RecorderFace(
  draft: VoiceDraft,
  motion: Boolean,
  onCancel: () -> Unit,
  onStop: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val on = draft.on
  val ending = draft.phase == VoicePhase.Ending
  val faceAlpha = takeTurnsAlpha(on, motion)
  if (!on && faceAlpha <= SLOT_GONE) return
  val openProgress by animateFloatAsState(
    targetValue = if (on) 1f else 0f,
    animationSpec = if (motion) VoiceMotion.open() else snap(),
    label = "recorderOpen",
  )
  var nowMs by remember(draft) { mutableLongStateOf(System.currentTimeMillis()) }
  var heldSec by remember(draft) { mutableIntStateOf(0) }
  LaunchedEffect(draft, on) {
    while (on) {
      nowMs = System.currentTimeMillis()
      delay(TIMER_TICK_MS)
    }
  }
  val liveSec = draft.seconds(nowMs).toInt()
  if (on) heldSec = liveSec
  val elapsedSec = if (on) liveSec else heldSec
  val timer = "%d:%02d".format(elapsedSec / 60, elapsedSec % 60)
  val statusText = t(if (draft.phase == VoicePhase.Starting) "voice.starting" else "voice.listening")
  val stopLabel = t("voice.stop")
  Row(
    modifier = modifier
      .fillMaxWidth()
      .height(Metrics.barCtl)
      .padding(end = Metrics.barCtl)
      .graphicsLayer { alpha = faceAlpha }
      .then(
        if (on) Modifier.semantics { stateDescription = statusText }.testTag("voice.recorder")
        else Modifier.clearAndSetSemantics {},
      ),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(Metrics.s2),
  ) {
    Box(
      Modifier
        .size(Metrics.barCtl)
        .clip(CircleShape)
        .then(if (on) Modifier.clickable(role = Role.Button, onClick = onCancel) else Modifier)
        .graphicsLayer {
          val s = CANCEL_SCALE_FROM + (1f - CANCEL_SCALE_FROM) * openProgress
          scaleX = s
          scaleY = s
          rotationZ = CANCEL_ROTATE_FROM * (1f - openProgress)
        }
        .then(if (on) Modifier.testTag("voice.cancel") else Modifier.clearAndSetSemantics {}),
      contentAlignment = Alignment.Center,
    ) {
      Lucide("x", Palette.fg2, size = Metrics.barIcon, contentDescription = t("voice.cancel"))
    }
    LiveWave(
      draft = draft,
      motion = motion,
      modifier = Modifier
        .weight(1f)
        .graphicsLayer {
          transformOrigin = TransformOrigin(1f, 0.5f)
          scaleX = WAVE_ENTER_X + (1f - WAVE_ENTER_X) * openProgress
          scaleY = WAVE_ENTER_Y + (1f - WAVE_ENTER_Y) * openProgress
        },
    )
    Row(verticalAlignment = Alignment.CenterVertically) {
      Text(
        text = timer,
        color = Palette.fg2,
        fontSize = Type.text3,
        lineHeight = Type.text3Line,
        maxLines = 1,
        softWrap = false,
        style = TextStyle(fontFeatureSettings = "tnum"),
        modifier = Modifier.testTag("voice.timer"),
      )
      Box(
        Modifier
          .size(Metrics.barCtl)
          .clip(CircleShape)
          .then(if (on && !ending) Modifier.clickable(role = Role.Button, onClick = onStop) else Modifier)
          .graphicsLayer {
            val s = CANCEL_SCALE_FROM + (1f - CANCEL_SCALE_FROM) * openProgress
            scaleX = s
            scaleY = s
          }
          .then(
            if (on) Modifier.semantics { contentDescription = stopLabel }.testTag("voice.stop")
            else Modifier.clearAndSetSemantics {},
          ),
        contentAlignment = Alignment.Center,
      ) {
        Box(
          Modifier
            .size(Metrics.barIcon / 2)
            .background(Palette.fg2.copy(alpha = if (ending) STOP_ENDING_ALPHA else 1f), RoundedCornerShape(Metrics.s0_5)),
        )
      }
    }
  }
}

/**
 * Live audio level waveform (apps/ios VoiceBar.swift `LiveWave`): newest sound arrives at the trailing edge and slides
 * smoothly toward the leading edge. With reduced motion, displays calm static bars reflecting recent loudness without
 * continuous horizontal scrolling.
 */
@Composable
private fun LiveWave(draft: VoiceDraft, motion: Boolean, modifier: Modifier = Modifier) {
  var clockMs by remember(draft) { mutableLongStateOf(System.currentTimeMillis()) }
  val active = draft.phase == VoicePhase.Listening
  LaunchedEffect(draft, active, motion) {
    if (!active) return@LaunchedEffect
    if (motion) {
      while (true) {
        withFrameNanos { clockMs = System.currentTimeMillis() }
      }
    } else {
      while (true) {
        clockMs = System.currentTimeMillis()
        delay(REDUCED_WAVE_TICK_MS)
      }
    }
  }
  val ink = Palette.fgStrong
  Canvas(
    modifier
      .height(VoiceMetrics.waveHeight)
      .clearAndSetSemantics {},
  ) {
    val bar = VoiceMetrics.waveBar.toPx()
    val pitch = VoiceMetrics.wavePitch.toPx()
    val speed = VoiceMetrics.waveSpeed.toPx()
    val grow = VoiceMetrics.waveGrow.toPx()
    val fade = VoiceMetrics.waveFade.toPx()
    if (size.width <= 0f || size.height <= 0f || pitch <= 0f) return@Canvas
    val now = clockMs
    val samples = draft.samples
    if (!motion) {
      val count = max(1, (size.width / pitch).toInt())
      val latest = samples.size
      for (slot in 0 until count) {
        val x = size.width - (slot + 1) * pitch + (pitch - bar)
        if (x < -bar) break
        val sampleIndex = latest - 1 - slot
        val level = if (sampleIndex in 0 until latest) samples[sampleIndex].level else 0f
        val h = bar + (size.height - bar) * level
        val edgeFade = (x / fade).coerceIn(0f, 1f)
        val alpha = (if (level > VoiceMetrics.silenceFloor) VoiceMetrics.loudAlpha else VoiceMetrics.quietAlpha) * edgeFade
        drawRoundRect(
          color = ink.copy(alpha = alpha),
          topLeft = Offset(x, (size.height - h) / 2f),
          size = Size(bar, h),
          cornerRadius = CornerRadius(bar / 2f, bar / 2f),
        )
      }
      return@Canvas
    }
    val started = draft.startedMs ?: now
    val run = (draft.seconds(now) * speed).toFloat()
    var k = samples.size - 1
    var i = (run / pitch).toInt()
    while (true) {
      val x = size.width - (run - i * pitch) - bar
      if (x < -bar) break
      var level = 0f
      if (i >= 0 && samples.isNotEmpty()) {
        val atMs = started + ((i * pitch / speed) * 1000f).toLong()
        while (k > 0 && samples[k].atMs > atMs) k -= 1
        if (k >= 0 && samples[k].atMs <= atMs + VoiceMetrics.sampleSpanMs) level = samples[k].level
      }
      val growFactor = ((size.width - x) / grow).coerceIn(0f, 1f)
      val h = bar + (size.height - bar) * level * growFactor
      val edgeFade = (x / fade).coerceIn(0f, 1f)
      val alpha = (if (level > VoiceMetrics.silenceFloor) VoiceMetrics.loudAlpha else VoiceMetrics.quietAlpha) * edgeFade
      drawRoundRect(
        color = ink.copy(alpha = alpha),
        topLeft = Offset(x, (size.height - h) / 2f),
        size = Size(bar, h),
        cornerRadius = CornerRadius(bar / 2f, bar / 2f),
      )
      i -= 1
    }
  }
}

private data class PlacedWord(
  val word: TrackedWord,
  val x: Float,
  val y: Float,
  val width: Float,
)

private data class BubbleLayout(
  val placed: List<PlacedWord>,
  val widthPx: Float,
  val heightPx: Float,
  val padYPx: Float,
)

/**
 * Right-aligned live speech bubble displayed directly above the composer bar inside ComposerColumn.
 * Tapping the bubble stops recording and moves the recognized text into the prompt field for editing.
 */
@Composable
internal fun VoiceBubbleOverlay(
  draft: VoiceDraft,
  motion: Boolean,
  compact: Boolean,
  onBounds: (Rect) -> Unit = {},
) {
  if (draft.phase == VoicePhase.Off || draft.words.isEmpty()) return
  val density = LocalDensity.current
  val measurer = rememberTextMeasurer()
  val textColor = Palette.fgStrong
  val style = remember(textColor) { WebType.text1.copy(color = textColor) }
  // Cache per-piece width measurements so word placement stays cheap across partial updates
  val widthCache = remember(style, density) { HashMap<String, Pair<Float, Float>>() }
  val maxLines = if (compact) VoiceMetrics.compactMaxLines else VoiceMetrics.maxLines

  val dropping = draft.phase == VoicePhase.Dropping
  val takeKey = draft.startedMs ?: 0L
  val reveal = remember(draft, takeKey) { Animatable(if (motion) 0f else 1f) }
  LaunchedEffect(draft, takeKey, dropping, motion) {
    when {
      !motion -> reveal.snapTo(if (dropping) 0f else 1f)
      dropping -> reveal.animateTo(0f, VoiceMotion.home())
      else -> reveal.animateTo(1f, VoiceMotion.open())
    }
  }

  BoxWithConstraints(
    modifier = Modifier
      .fillMaxWidth()
      .padding(start = Metrics.bubbleInset, bottom = Metrics.s1_5),
    contentAlignment = Alignment.CenterEnd,
  ) {
    val maxWidthPx = constraints.maxWidth.toFloat().coerceAtLeast(1f)
    val padXPx = with(density) { VoiceMetrics.bubblePadX.toPx() }
    val padYPx = with(density) { VoiceMetrics.bubblePadY.toPx() }
    val lineHeightPx = remember(style, density, measurer) {
      val measured = measurer.measure("Hg测", style = style, maxLines = 1).size.height.toFloat()
      max(measured, with(density) { WebType.text1.lineHeight.toPx() })
    }
    val layout = remember(draft.words, maxWidthPx, maxLines, style, density) {
      layoutBubbleWords(draft.words, maxWidthPx, padXPx, padYPx, lineHeightPx, maxLines, style, measurer, widthCache)
    }

    // Initialize directly to the first layout size so the bubble never snaps from 0x0
    val animW = remember(draft, takeKey) { Animatable(layout.widthPx) }
    val animH = remember(draft, takeKey) { Animatable(layout.heightPx) }
    LaunchedEffect(layout.widthPx, layout.heightPx, motion) {
      if (!motion) {
        animW.snapTo(layout.widthPx)
        animH.snapTo(layout.heightPx)
      } else {
        launch { animW.animateTo(layout.widthPx, VoiceMotion.settle()) }
        launch { animH.animateTo(layout.heightPx, VoiceMotion.settle()) }
      }
    }

    val shape = RoundedCornerShape(Metrics.rBubble)
    val liftPx = with(density) { VoiceMetrics.wordRise.toPx() }
    val editLabel = t("mobile.voice.edit")
    val spoken = draft.said

    Surface(
      color = Palette.bg1,
      shape = shape,
      shadowElevation = Metrics.barShadow,
      border = BorderStroke(Metrics.hairline, Palette.line),
      modifier = Modifier
        .graphicsLayer {
          val p = reveal.value
          alpha = p
          translationY = (1f - p) * liftPx * BUBBLE_LIFT_SHARE
          val s = BUBBLE_SCALE_FROM + (1f - BUBBLE_SCALE_FROM) * p
          scaleX = s
          scaleY = s
          transformOrigin = TransformOrigin(1f, 1f)
        }
        .size(
          width = with(density) { animW.value.toDp() },
          height = with(density) { animH.value.toDp() },
        )
        .onGloballyPositioned { coords ->
          val bounds = coords.boundsInRoot()
          if (bounds.width > 0f && bounds.height > 0f) onBounds(bounds)
        }
        .clip(shape)
        .then(
          if (draft.on) {
            Modifier
              .clickable(role = Role.Button, onClickLabel = editLabel) { draft.finish(VoiceEnd.Edit) }
              .semantics { contentDescription = spoken }
              .testTag("voice.bubble")
          } else Modifier,
        ),
    ) {
      Box(Modifier.fillMaxSize().clipToBounds()) {
        for (item in layout.placed) {
          key(item.word.id) {
            VoiceWordView(
              placed = item,
              padYPx = layout.padYPx,
              risePx = liftPx,
              style = style,
              motion = motion,
            )
          }
        }
      }
    }
  }
}

/**
 * One stably keyed word inside the bubble:
 * - Frame 0 starts deterministically at alpha 0 when motion is enabled, preventing any flash-then-drop.
 * - Tail words (`rises == true`) rise monotonically with no overshoot; middle insertions fade in place.
 * - Existing words keep their mounted node and glide smoothly to updated (x, y) coordinates.
 * - Base-word corrections crossfade in place while appended punctuation never dims the unchanged base word.
 */
@Composable
private fun VoiceWordView(
  placed: PlacedWord,
  padYPx: Float,
  risePx: Float,
  style: TextStyle,
  motion: Boolean,
) {
  val word = placed.word
  val enter = remember { Animatable(if (motion) 0f else 1f) }
  LaunchedEffect(motion) {
    if (!motion) {
      enter.snapTo(1f)
      return@LaunchedEffect
    }
    if (enter.value >= 1f) return@LaunchedEffect
    if (word.rises && word.delayMs > 0) delay(word.delayMs.toLong())
    enter.animateTo(1f, if (word.rises) VoiceMotion.rise() else VoiceMotion.insert())
  }

  val posX = remember { Animatable(placed.x) }
  val posY = remember { Animatable(placed.y) }
  LaunchedEffect(placed.x, placed.y, motion) {
    if (!motion) {
      posX.snapTo(placed.x)
      posY.snapTo(placed.y)
    } else {
      launch { posX.animateTo(placed.x, VoiceMotion.glide()) }
      launch { posY.animateTo(placed.y, VoiceMotion.glide()) }
    }
  }

  val inWindow = placed.y >= padYPx - LINE_EPSILON_PX
  val windowAlpha by animateFloatAsState(
    targetValue = if (inWindow) 1f else 0f,
    animationSpec = if (motion) VoiceMotion.fade() else snap(),
    label = "wordWindow",
  )

  val (base, mark) = splitMark(word.text)
  Row(
    modifier = Modifier
      .wrapContentSize(Alignment.TopStart, unbounded = true)
      .graphicsLayer {
        val p = enter.value
        val offsetY = if (word.rises) (1f - p) * risePx else 0f
        val scale = if (word.rises) VoiceMetrics.wordScaleFrom + (1f - VoiceMetrics.wordScaleFrom) * p else 1f
        translationX = posX.value
        translationY = posY.value + offsetY
        scaleX = scale
        scaleY = scale
        transformOrigin = TransformOrigin(0.5f, 1f)
        alpha = p * windowAlpha
      }
      .clearAndSetSemantics {},
  ) {
    AnimatedContent(
      targetState = base,
      transitionSpec = {
        val spec = if (motion) {
          fadeIn(tween(VoiceMotion.wordTurnInMs, easing = FastOutSlowInEasing)) togetherWith
            fadeOut(tween(VoiceMotion.wordTurnOutMs, easing = FastOutSlowInEasing))
        } else {
          EnterTransition.None togetherWith ExitTransition.None
        }
        spec.using(SizeTransform(clip = false))
      },
      label = "wordBase",
    ) { shown ->
      Text(shown, style = style, maxLines = 1, softWrap = false)
    }
    if (mark.isNotEmpty()) {
      Text(mark, style = style, maxLines = 1, softWrap = false)
    }
  }
}

private fun layoutBubbleWords(
  words: List<TrackedWord>,
  maxWidthPx: Float,
  padXPx: Float,
  padYPx: Float,
  lineHeightPx: Float,
  maxLines: Int,
  style: TextStyle,
  measurer: TextMeasurer,
  cache: HashMap<String, Pair<Float, Float>>,
): BubbleLayout {
  val innerMax = max(1f, maxWidthPx - padXPx * 2f)
  var x = 0f
  var row = 0
  var widest = 0f
  val out = ArrayList<PlacedWord>(words.size)

  fun measure(piece: String): Pair<Float, Float> = cache.getOrPut(piece) {
    val full = measurer.measure(piece, style = style, maxLines = 1, softWrap = false).size.width.toFloat()
    val trimmed = piece.trimEnd()
    val ink = if (trimmed.length == piece.length) full
      else if (trimmed.isEmpty()) 0f
      else measurer.measure(trimmed, style = style, maxLines = 1, softWrap = false).size.width.toFloat()
    full to ink
  }

  for (word in words) {
    val (w, ink) = measure(word.text)
    if (x > 0f && x + ink > innerMax) {
      x = 0f
      row += 1
    }
    out.add(PlacedWord(word, padXPx + x, padYPx + row * lineHeightPx, w))
    widest = max(widest, x + ink)
    x += w
  }

  val totalRows = row + 1
  val over = max(0, totalRows - maxLines)
  if (over > 0) {
    val shift = over * lineHeightPx
    for (i in out.indices) {
      val p = out[i]
      out[i] = p.copy(y = p.y - shift)
    }
  }
  val widthPx = (ceil(widest) + padXPx * 2f).coerceIn(padXPx * 2f, maxWidthPx)
  val heightPx = (totalRows - over) * lineHeightPx + padYPx * 2f
  return BubbleLayout(out, widthPx, heightPx, padYPx)
}

private const val SLOT_GONE = 0.01f
private const val WAVE_SCALE_FROM = 0.5f
private const val SEND_SCALE_FROM = 0.4f
private const val CANCEL_SCALE_FROM = 0.5f
private const val CANCEL_ROTATE_FROM = -90f
private const val WAVE_ENTER_X = 0.12f
private const val WAVE_ENTER_Y = 0.5f
private const val BUBBLE_LIFT_SHARE = 0.5f
private const val BUBBLE_SCALE_FROM = 0.94f
private const val LINE_EPSILON_PX = 1f
private const val TIMER_TICK_MS = 250L
private const val REDUCED_WAVE_TICK_MS = 150L
private const val STOP_ENDING_ALPHA = 0.4f
