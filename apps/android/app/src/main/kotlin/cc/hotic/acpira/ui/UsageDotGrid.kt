package cc.hotic.acpira.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.logic.UsageStats
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.roundToInt
import kotlin.math.sqrt

private const val LENS_WEEKS = 7
private const val HOLD_MS = 160L

/** Activity lattice and press-and-scrub lens (iOS UsageYearDots). Both draw the same calendar cells. */
@Composable
internal fun UsageDotGrid(
  cols: Int, pitch: Float, gap: Float, widthPx: Float, today: Long,
  dayAt: (Int) -> Long, valueOf: (Long) -> Long, maxVal: Long,
  inspected: Long?, onInspect: (Long?) -> Unit,
) {
  val density = LocalDensity.current
  val haptic = LocalHapticFeedback.current
  val selected by rememberUpdatedState(inspected)
  val calendarDay by rememberUpdatedState(dayAt)
  var lensCell by remember { mutableStateOf<Int?>(null) }
  val size = (pitch - gap).coerceAtLeast(1f)
  val ink = Palette.usageInk
  val empty = Palette.usageCell
  val stroke = Palette.fg2
  fun DrawScope.dots(first: Int, count: Int, zoom: Float) {
    val side = size * zoom
    val corner = minOf(Metrics.usageDotCornerMax.toPx(), side / 4f)
    val outset = Metrics.usageFocusOutset.toPx()
    for (c in first until first + count) for (r in 0 until 7) {
      val day = dayAt(c * 7 + r)
      if (day > today) continue
      val value = valueOf(day)
      val fill = if (value > 0) {
        val step = ceil(sqrt(value.toDouble() / maxVal) * UsageStats.DOT_STEPS).toFloat()
        ink.copy(alpha = ink.alpha * step / UsageStats.DOT_STEPS)
      } else empty
      val origin = Offset((c - first) * pitch * zoom, r * pitch * zoom)
      drawRoundRect(fill, origin, Size(side, side), CornerRadius(corner))
      if (day == inspected) {
        drawRoundRect(stroke, origin - Offset(outset, outset), Size(side + 2 * outset, side + 2 * outset),
          CornerRadius(corner + outset), style = Stroke(Metrics.hairline.toPx()))
      }
    }
  }
  Box {
    Canvas(Modifier.fillMaxWidth().height(with(density) { (7 * pitch - gap).toDp() }).testTag("usage.activity.grid")
      .pointerInput(cols, pitch, gap, today) {
        fun inspect(pos: Offset, tap: Boolean) {
          val col = floor((pos.x + gap / 2) / pitch).toInt()
          val row = floor((pos.y + gap / 2) / pitch).toInt()
          val day = if (col in 0 until cols && row in 0 until 7) calendarDay(col * 7 + row).takeIf { it <= today } else null
          val next = if (tap && day == selected) null else day
          if (next != selected) {
            if (next != null) haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
            onInspect(next)
          }
          lensCell = (col * 7 + row).takeIf { !tap && day != null }
        }
        awaitEachGesture {
          val down = awaitFirstDown()
          try {
            // Vertical motion before the hold belongs to the page; a horizontal scrub can start early.
            val early = withTimeoutOrNull(HOLD_MS) {
              var p = down
              do { p = awaitPointerEvent().changes.first { it.id == down.id } }
              while (p.pressed && !p.isConsumed && (p.position - down.position).getDistance() <= viewConfiguration.touchSlop)
              p
            }
            if (early?.isConsumed == true) return@awaitEachGesture
            if (early != null && !early.pressed) {
              inspect(early.position, tap = true)
              early.consume()
              return@awaitEachGesture
            }
            if (early != null) {
              val delta = early.position - down.position
              if (abs(delta.y) > abs(delta.x)) return@awaitEachGesture
              early.consume()
            }
            inspect(early?.position ?: down.position, tap = false)
            while (true) {
              val p = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
              if (p.isConsumed || !p.pressed) break
              inspect(p.position, tap = false)
              p.consume()
            }
          } finally { lensCell = null }
        }
      }) { dots(0, cols, 1f) }
    lensCell?.let { index ->
      val c = index / 7
      val row = index % 7
      val inset = Metrics.s2
      val side = with(density) { minOf(Metrics.usageLensPitch * LENS_WEEKS + inset * 2, widthPx.toDp() / 2 - inset) }
      if (side <= inset * 2) return@let
      val first = (c.toFloat() * (cols - LENS_WEEKS) / (cols - 1)).roundToInt()
      val origin = with(density) {
        val zoom = (side.toPx() - 2 * inset.toPx()) / (LENS_WEEKS * pitch - gap)
        val localX = (c - first) * pitch + size / 2
        val localY = row * pitch + size / 2
        val x = (c * pitch + size / 2 - inset.toPx() - localX * zoom).coerceIn(0f, widthPx - side.toPx())
        IntOffset(x.roundToInt(), (localY * (1 - zoom) - inset.toPx()).roundToInt())
      }
      Popup(alignment = AbsoluteAlignment.TopLeft, offset = origin,
        properties = PopupProperties(focusable = false, dismissOnClickOutside = false)) {
        val shape = RoundedCornerShape(Metrics.rMd)
        Canvas(Modifier.size(side).background(Palette.formRow, shape).border(Metrics.hairline, Palette.line, shape)
          .padding(inset).testTag("usage.activity.lens")) { dots(first, LENS_WEEKS, this.size.width / (LENS_WEEKS * pitch - gap)) }
      }
    }
  }
}
