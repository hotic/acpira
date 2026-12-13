package cc.hotic.acpira.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import cc.hotic.acpira.design.Detent
import cc.hotic.acpira.design.Haptic
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.play
import cc.hotic.acpira.i18n.t
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.min
import kotlin.math.sign
import kotlin.math.roundToInt

/** Slide left for Delete or right for Pin/Unpin; only tapping the revealed button acts (iOS SessionSwipeActions). */
@Composable
fun SessionSwipeActions(
  id: String,
  open: String?,
  onOpen: (String?) -> Unit,
  pinned: Boolean,
  onPin: () -> Unit,
  onDelete: () -> Unit,
  modifier: Modifier = Modifier,
  content: @Composable () -> Unit,
) {
  val density = LocalDensity.current
  val stop = with(density) { Metrics.swipeAction.toPx() }
  val flick = with(density) { Metrics.swipeFlick.toPx() }
  val offset = remember { Animatable(0f) }
  val scope = rememberCoroutineScope()
  val thisOpen = open == id
  val isOpen by rememberUpdatedState(thisOpen)
  val gesture = remember { SwipeDrag() }
  val haptics = LocalHapticFeedback.current
  // Another row's swipe, a tap or a scroll put this one back
  LaunchedEffect(thisOpen) { if (!thisOpen && offset.value != 0f) offset.animateTo(0f, tween(SWIPE_MS)) }
  val drag = rememberDraggableState { delta ->
    gesture.raw += delta
    // A swipe that began open closes at the centre; it never exposes the opposite action.
    val raw = when {
      gesture.origin < 0f -> gesture.raw.coerceAtMost(0f)
      gesture.origin > 0f -> gesture.raw.coerceAtLeast(0f)
      else -> gesture.raw
    }
    val distance = abs(raw)
    val next = if (distance > stop) sign(raw) * (stop + resist(distance - stop, stop)) else raw
    if (gesture.detent.cross(distance >= stop)) haptics.play(Haptic.Detent)
    scope.launch { offset.snapTo(next) }
  }
  val deleteLabel = t("common.delete")
  val pinLabel = t(if (pinned) "common.unpin" else "common.pin")
  Box(
    modifier
      .draggable(
        drag, Orientation.Horizontal,
        onDragStarted = {
          gesture.origin = offset.value
          gesture.raw = gesture.origin
          gesture.detent = Detent(past = abs(gesture.origin) >= stop)
          // Starting this row's swipe puts any other open row back
          onOpen(id)
        },
        onDragStopped = { velocity ->
          // A flick decides by its direction; a slow release by whether the row passed half its stop
          val position = offset.value
          val opens = if (abs(velocity) >= flick) velocity * position > 0f else abs(position) > stop / 2
          if (!opens && isOpen) onOpen(null)
          offset.animateTo(if (opens) sign(position) * stop else 0f, tween(SWIPE_MS))
        },
      )
      .semantics {
        customActions = listOf(
          CustomAccessibilityAction(pinLabel) { onOpen(null); onPin(); true },
          CustomAccessibilityAction(deleteLabel) { onOpen(null); onDelete(); true },
        )
      },
  ) {
    Box(Modifier.offset { IntOffset(offset.value.roundToInt(), 0) }) { content() }
    // The bared room; at rest there is none, so no empty button at the row's end takes a tap meant for the row
    if (offset.value != 0f) {
      val revealsStart = offset.value > 0f
      val delete = !revealsStart
      val width = abs(offset.value)
      Box(Modifier.matchParentSize(), contentAlignment = if (revealsStart) Alignment.CenterStart else Alignment.CenterEnd) {
        Box(
          Modifier
            .width(with(density) { width.toDp() })
            .fillMaxHeight()
            .padding(vertical = Metrics.s2)
            .padding(start = if (revealsStart) Metrics.pad else Metrics.s2, end = if (revealsStart) Metrics.s2 else Metrics.pad)
            .clip(RoundedCornerShape(percent = 50))
            .background(if (delete) Palette.swipeDelete else Palette.btn1Bg)
            .clickable {
              onOpen(null)
              if (delete) onDelete() else onPin()
            }
            .testTag(if (delete) "session.delete:$id" else "session.pin:$id"),
          contentAlignment = Alignment.Center,
        ) {
          // The word fades in as the row reaches its stop, and never sizes the capsule past the bared room
          Text(
            if (delete) deleteLabel else pinLabel, color = if (delete) Color.White else Palette.btn1Fg,
            fontSize = Type.text2, fontWeight = FontWeight.Medium, maxLines = 1, softWrap = false,
            modifier = Modifier.alpha(min(1f, width / stop)),
          )
        }
      }
    }
  }
}

private class SwipeDrag {
  var origin = 0f
  var raw = 0f
  var detent = Detent()
}

/** Rubber banding: [extra] drag past the stop moves the row less and less, never past [limit] */
private fun resist(extra: Float, limit: Float): Float = extra * limit / (extra + limit)

/** A swiped row settling open or shut (apps/ios Motion.swipe) */
private const val SWIPE_MS = 300
