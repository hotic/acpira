package cc.hotic.acpira.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.width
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
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionOnScreen
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.logic.UsageStats
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.sqrt

private const val LENS_WEEKS = 7

/** Activity lattice and tap-to-open date picker (iOS UsageYearDots). Both draw the same calendar cells. */
@Composable
internal fun UsageDotGrid(
  cols: Int, pitch: Float, gap: Float, widthPx: Float, today: Long,
  dayAt: (Int) -> Long, valueOf: (Long) -> Long, maxVal: Long,
  inspected: Long?, lastCell: Int, onInspect: (Long?) -> Unit, rankCount: Int, reading: @Composable () -> Unit,
) {
  val density = LocalDensity.current
  val haptic = LocalHapticFeedback.current
  var lensCell by remember(cols, today) { mutableStateOf<Int?>(null) }
  var gridOrigin by remember { mutableStateOf(Offset.Zero) }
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
  fun open(pos: Offset) {
    val c = floor((pos.x + gap / 2) / pitch).toInt().coerceIn(0, cols - 1)
    val row = floor((pos.y + gap / 2) / pitch).toInt().coerceIn(0, 6)
    val cell = (c * 7 + row).coerceAtMost(lastCell)
    lensCell = cell
    onInspect(dayAt(cell))
    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
  }
  fun close() { lensCell = null; onInspect(null) }
  Canvas(Modifier.fillMaxWidth().height(with(density) { (7 * pitch - gap).toDp() })
    .onGloballyPositioned { gridOrigin = it.positionOnScreen() }.testTag("usage.activity.grid")
    .pointerInput(cols, pitch, today) { detectTapGestures { open(it) } }) { dots(0, cols, 1f) }

  val cell = lensCell ?: return
  val c = cell / 7
  val first = (c - LENS_WEEKS / 2).coerceIn(0, cols - LENS_WEEKS)
  Dialog(onDismissRequest = ::close, properties = DialogProperties(usePlatformDefaultWidth = false)) {
    var modalOrigin by remember { mutableStateOf(Offset.Zero) }
    BoxWithConstraints(Modifier.fillMaxSize().onGloballyPositioned { modalOrigin = it.positionOnScreen() }) {
      val base = gridOrigin - modalOrigin
      val margin = Metrics.s2
      val reserved = minOf(dayRankHeight(5), maxOf(Metrics.barCtl, maxHeight / 2 - margin * 2))
      val detailH = minOf(reserved, dayRankHeight(rankCount))
      val side = minOf(Metrics.usageLensPitch * LENS_WEEKS + margin * 2, maxWidth - margin * 2, maxHeight - reserved - margin * 4)
      if (side <= margin * 2) return@BoxWithConstraints
      val step = (side - margin * 2) / LENS_WEEKS
      val zoom = with(density) { step.toPx() / pitch }
      val detailW = minOf(Metrics.popWide, maxWidth - margin * 2)
      val left = with(density) { (base.x + c * pitch + size / 2 - ((c - first) * pitch + size / 2) * zoom).toDp() - margin }
        .coerceIn(margin, maxWidth - side - margin)
      val idealY = with(density) { (base.y + (cell % 7 * pitch + size / 2) * (1 - zoom)).toDp() - margin }
      val below = idealY + side + reserved + margin * 2 <= maxHeight || idealY < reserved + margin * 2
      val top = idealY.coerceIn(if (below) margin else reserved + margin * 2,
        maxHeight - side - if (below) reserved + margin * 2 else margin)
      val shape = RoundedCornerShape(Metrics.rMd)
      Box(Modifier.fillMaxSize().testTag("usage.activity.backdrop")
        .pointerInput(base, cols, pitch) { detectTapGestures { pos ->
          val grid = pos - base
          if (grid.x in 0f..widthPx && grid.y in 0f..(7 * pitch - gap)) open(grid) else close()
        } }.pointerInput(Unit) { detectVerticalDragGestures(onDragStart = { close() }) { _, _ -> } })
      Box(Modifier.offset { IntOffset(left.roundToPx(), top.roundToPx()) }.size(side)
        .background(Palette.formRow, shape).border(Metrics.hairline, Palette.line, shape)
        .testTag("usage.activity.lens").padding(margin)) {
        Canvas(Modifier.fillMaxSize()) { dots(first, LENS_WEEKS, zoom) }
        for (index in first * 7 until minOf((first + LENS_WEEKS) * 7, lastCell + 1)) {
          val day = dayAt(index)
          Box(Modifier.offset(x = step * (index / 7 - first), y = step * (index % 7)).size(step)
            .semantics { contentDescription = UsageStats.dayLabel(day) }.testTag("usage.activity.day.$index")
            .clickable { onInspect(day); haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove) })
        }
      }
      val cardX = (left + (side - detailW) / 2).coerceIn(margin, maxWidth - detailW - margin)
      Box(Modifier.offset { IntOffset(cardX.roundToPx(), (if (below) top + side + margin else top - detailH - margin).roundToPx()) }
        .width(detailW).height(detailH).background(Palette.formRow, shape).border(Metrics.hairline, Palette.line, shape),
        contentAlignment = Alignment.CenterStart) { reading() }
    }
  }
}
