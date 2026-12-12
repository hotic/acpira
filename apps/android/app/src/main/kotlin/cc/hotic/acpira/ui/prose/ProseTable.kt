package cc.hotic.acpira.ui.prose

import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.WebMetrics
import cc.hotic.acpira.design.WebType
import cc.hotic.acpira.logic.MdAlign
import cc.hotic.acpira.logic.MdInline

// Ported from apps/ios Prose/Prose.swift ProseTable (prose.css tables): a header row on --hover, text-2 cells padded
// gap × pad, a hairline under every row but the last, the frame rounded and ringed, at least the column's width and
// scrolling sideways when wider, so a wide table never widens the reading column.

@Composable
fun ProseTable(
  align: List<MdAlign>,
  header: List<List<MdInline>>,
  rows: List<List<List<MdInline>>>,
  inks: InlineInks,
  headInk: InlineInks,
  modifier: Modifier = Modifier,
) {
  val shape = RoundedCornerShape(Metrics.rLg)
  val hover = cc.hotic.acpira.design.ProseInk.hover
  val line = Palette.line
  BoxWithConstraints(
    modifier.fillMaxWidth().clip(shape).border(Metrics.hairline, Palette.conversationLine, shape)
      // The frame's 1 px border takes room around the scrollport
      .padding(Metrics.hairline),
  ) {
    val viewport = constraints.maxWidth
    val columns = header.size
    val all = listOf(header) + rows
    val geometry = remember { TableRows() }
    Layout(
      modifier = Modifier.horizontalScroll(rememberScrollState()).drawBehind {
        // The header's fill and the hairline under every row but the last
        val hs = geometry.heights
        if (hs.isEmpty()) return@drawBehind
        val hair = Metrics.hairline.toPx()
        drawRect(hover, size = Size(size.width, hs[0].toFloat()))
        var y = 0f
        for (r in 0 until hs.size - 1) {
          y += hs[r]
          drawRect(line, topLeft = Offset(0f, y - hair), size = Size(size.width, hair))
        }
      },
      content = {
        all.forEachIndexed { r, row ->
          for (c in 0 until columns) {
            val head = r == 0
            InlineText(
              row.getOrElse(c) { emptyList() }, WebType.text2.copy(textAlign = when (align.getOrNull(c)) {
                MdAlign.Center -> TextAlign.Center
                MdAlign.Right -> TextAlign.Right
                else -> TextAlign.Left
              }), if (head) headInk else inks,
              weight = if (head) FontWeight.Medium else FontWeight.Normal,
              modifier = Modifier.padding(vertical = Metrics.gap, horizontal = Metrics.pad),
            )
          }
        }
      },
    ) { measurables, _ ->
      // Short labels need only their intrinsic width. Long columns wrap at a readable minimum;
      // divide spare room among them before falling back to the horizontal scroller.
      val floor = WebMetrics.tableReadingMin.roundToPx() + 2 * Metrics.pad.roundToPx()
      val ideal = IntArray(columns)
      measurables.forEachIndexed { k, cell ->
        val c = k % columns
        ideal[c] = maxOf(ideal[c], cell.maxIntrinsicWidth(Constraints.Infinity).coerceAtMost(maxOf(viewport, floor)))
      }
      val widths = IntArray(columns) { minOf(ideal[it], floor) }
      var spare = (viewport - widths.sum()).coerceAtLeast(0)
      val flexible = ideal.indices.any { ideal[it] > widths[it] }
      val weights = IntArray(columns) { if (flexible) ideal[it] - widths[it] else maxOf(1, ideal[it]) }
      var total = weights.sumOf { it.toLong() }
      for (c in widths.indices) {
        if (weights[c] == 0) continue
        val add = (spare.toLong() * weights[c] / total).toInt()
        widths[c] += add
        spare -= add
        total -= weights[c]
      }
      val heights = IntArray(all.size)
      val hair = Metrics.hairline.roundToPx()
      val cells = measurables.mapIndexed { k, cell ->
        val r = k / columns
        cell.measure(Constraints(maxWidth = widths[k % columns])).also { p ->
          heights[r] = maxOf(heights[r], p.height + if (r < all.lastIndex) hair else 0)
        }
      }
      val width = maxOf(widths.sum(), 0)
      val height = heights.sum()
      geometry.heights = heights
      layout(width, height) {
        var y = 0
        for (r in all.indices) {
          var x = 0
          for (c in 0 until columns) {
            val p = cells[r * columns + c]
            p.place(x, y)
            x += widths[c]
          }
          y += heights[r]
        }
      }
    }
  }
}

/** Row heights from the last measure, for the fills drawn behind the cells */
private class TableRows {
  var heights = IntArray(0)
}
