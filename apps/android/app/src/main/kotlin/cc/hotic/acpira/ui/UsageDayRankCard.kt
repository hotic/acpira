package cc.hotic.acpira.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.logic.UsagePart
import cc.hotic.acpira.logic.UsageModelLabels
import cc.hotic.acpira.logic.UsageStats
import kotlin.math.abs

private val rankRowHeight = Metrics.usageSegH + Metrics.usageSegPad
internal fun dayRankHeight(n: Int) = if (n == 0) Metrics.barCtl else Metrics.barCtl + Metrics.s3 + Metrics.usageSegH + Metrics.s2 + rankRowHeight * n

@Composable
internal fun UsageDayRankCard(tokens: Long, date: String, parts: List<UsagePart>, labels: UsageModelLabels) {
  val value = UsageStats.figure(tokens)
  Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = Metrics.pad, vertical = Metrics.s3)) {
    Row(Modifier.fillMaxWidth().height(Metrics.barCtl - Metrics.s3 * 2), verticalAlignment = Alignment.CenterVertically) {
      Text(value.value, Modifier.alignByBaseline(), fontSize = Type.text1, color = Palette.fg1, fontWeight = FontWeight.SemiBold)
      Spacer(Modifier.width(Metrics.s1))
      Text(listOfNotNull(value.unit, "Token").joinToString(" "), Modifier.alignByBaseline(), fontSize = Type.text4, color = Palette.fg2)
      Spacer(Modifier.weight(1f))
      Text(date, Modifier.alignByBaseline(), fontSize = Type.text4, color = Palette.fg3, maxLines = 1)
    }
    if (parts.isEmpty()) return@Column
    Spacer(Modifier.height(Metrics.s3))
    val ink = Palette.fg1
    val muted = Palette.fg3
    BoxWithConstraints(Modifier.fillMaxWidth().height(Metrics.usageSegH).clearAndSetSemantics {}) {
      val w = maxWidth
      val labelW = Metrics.s3
      Canvas(Modifier.fillMaxWidth().height(Metrics.usageTrackH).clip(CircleShape)) {
        drawRect(muted.copy(alpha = muted.alpha * 0.28f))
        var start = 0f
        parts.forEachIndexed { i, part ->
          val width = size.width * part.share.toFloat()
          val seam = if (i == 0) 0f else minOf(Metrics.hairline.toPx(), width / 3)
          drawRect(ink.copy(alpha = ink.alpha * (0.92f - i * 0.13f)), Offset(start + seam, 0f), Size(width - seam, size.height))
          start += width
        }
      }
      var left = w * 0
      var previous = -labelW / 2
      parts.forEachIndexed { i, part ->
        val span = w * part.share.toFloat()
        val center = left + span / 2
        val x = minOf(w - labelW / 2 - labelW * (parts.size - i - 1), maxOf(previous + labelW, center))
        if (abs((x - center).value) > Metrics.hairline.value) {
          Canvas(Modifier.fillMaxWidth().height(Metrics.usageTrackH + Metrics.s1)) {
            drawLine(muted, Offset(center.toPx(), Metrics.usageTrackH.toPx()), Offset(x.toPx(), size.height), Metrics.hairline.toPx())
          }
        }
        Text("${i + 1}", Modifier.offset(x = x - labelW / 2, y = Metrics.usageTrackH + Metrics.s1).width(labelW),
          color = Palette.fg2, fontSize = Type.text4, textAlign = TextAlign.Center, maxLines = 1)
        previous = x; left += span
      }
    }
    Spacer(Modifier.height(Metrics.s2))
    parts.forEachIndexed { i, part ->
      Row(Modifier.fillMaxWidth().height(rankRowHeight), horizontalArrangement = Arrangement.spacedBy(Metrics.s2), verticalAlignment = Alignment.CenterVertically) {
        Text("${i + 1}", Modifier.width(Metrics.s3), color = Palette.fg3, fontSize = Type.text4)
        Text(labels.label[part.key]?.name ?: part.key, Modifier.weight(1f), color = Palette.fg1, fontSize = Type.text3, maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(UsageStats.percent(part.share, tenths = true), color = Palette.fg2, fontSize = Type.text4)
      }
    }
  }
}
