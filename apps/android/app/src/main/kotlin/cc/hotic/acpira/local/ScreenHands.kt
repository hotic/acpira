package cc.hotic.acpira.local

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Bitmap
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.util.Base64
import android.view.Display
import android.view.KeyEvent
import android.view.ViewConfiguration
import android.view.accessibility.AccessibilityNodeInfo
import java.io.ByteArrayOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * What the driver's steps do on the screen. An element's own action first, as on the desktop: it lands on the view
 * whatever covers it. A touch is dispatched only where no action exists (a point in a picture, a swipe).
 */
internal class ScreenHands(private val service: AccessibilityService, private val reader: ScreenReader) {
  private val density = service.resources.displayMetrics.density

  private fun bounds(node: AccessibilityNodeInfo) = Rect().also(node::getBoundsInScreen)

  private fun screen(): Rect = service.resources.displayMetrics.let { Rect(0, 0, it.widthPixels, it.heightPixels) }

  /** Runs a gesture to its end; false when the system refused or cancelled it */
  private fun dispatch(gesture: GestureDescription, lasts: Long): Boolean {
    val done = CountDownLatch(1)
    var completed = false
    val accepted = service.dispatchGesture(
      gesture,
      object : AccessibilityService.GestureResultCallback() {
        override fun onCompleted(gestureDescription: GestureDescription?) {
          completed = true
          done.countDown()
        }

        override fun onCancelled(gestureDescription: GestureDescription?) = done.countDown()
      },
      null,
    )
    return accepted && done.await(lasts + GESTURE_GRACE, TimeUnit.MILLISECONDS) && completed
  }

  fun tap(x: Float, y: Float, long: Boolean, count: Int) {
    val point = Path().apply { moveTo(x, y) }
    val press = if (long) LONG_PRESS else PRESS
    val gesture = GestureDescription.Builder()
    repeat(count.coerceIn(1, 3)) { gesture.addStroke(GestureDescription.StrokeDescription(point, it * (press + BETWEEN_TAPS), press)) }
    if (!dispatch(gesture.build(), count * (press + BETWEEN_TAPS))) throw Refusal("the screen did not take the touch")
  }

  fun click(id: Long, long: Boolean, count: Int) {
    val node = reader.fresh(id)
    if (!node.isEnabled) throw Refusal("that element is disabled")
    if (count <= 1) {
      // The press belongs to the nearest view that takes one, as a finger's would: a row's text is not clickable, the
      // row is
      var taker: AccessibilityNodeInfo? = node
      while (taker != null && !(if (long) taker.isLongClickable else taker.isClickable)) taker = taker.parent
      if (taker != null && taker.performAction(if (long) AccessibilityNodeInfo.ACTION_LONG_CLICK else AccessibilityNodeInfo.ACTION_CLICK)) return
    }
    val at = bounds(node)
    if (at.isEmpty || !node.isVisibleToUser) throw Refusal("that element is not on screen: scroll to it first")
    tap(at.exactCenterX(), at.exactCenterY(), long, count)
  }

  /** The field keys go to: [id]'s, given the focus first, or whatever holds it */
  private fun field(id: Long?): AccessibilityNodeInfo {
    if (id == null) return service.findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: throw Refusal("nothing has the keyboard's focus: name a text field with `on`")
    val node = reader.fresh(id)
    if (!node.isFocused) {
      if (!node.performAction(AccessibilityNodeInfo.ACTION_FOCUS)) node.performAction(AccessibilityNodeInfo.ACTION_CLICK)
      val until = SystemClock.uptimeMillis() + FOCUS_WITHIN
      while (SystemClock.uptimeMillis() < until && !(node.refresh() && node.isFocused)) Thread.sleep(POLL)
    }
    return node
  }

  /** The editor of the focused field, where the system gives a service one (Android 13) */
  private fun editor() = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) service.inputMethod?.currentInputConnection else null

  private fun setText(node: AccessibilityNodeInfo, value: String) {
    val arguments = Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, value) }
    if (!node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, arguments)) throw Refusal("that element takes no text")
  }

  /** What the field holds and its selection, as (text, start, end); a caret it does not report is at the end */
  private fun held(node: AccessibilityNodeInfo): Triple<String, Int, Int> {
    node.refresh()
    val hinting = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && node.isShowingHintText
    val text = if (hinting) "" else node.text?.toString().orEmpty()
    val start = node.textSelectionStart.takeIf { it in 0..text.length } ?: text.length
    val end = node.textSelectionEnd.takeIf { it in start..text.length } ?: start
    return Triple(text, start, end)
  }

  private fun select(node: AccessibilityNodeInfo, start: Int, end: Int) {
    val arguments = Bundle().apply {
      putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, start)
      putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, end)
    }
    node.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, arguments)
  }

  /** Replaces the field's selection with [text] by writing its whole value: all a service has before Android 13 */
  private fun splice(node: AccessibilityNodeInfo, text: String) {
    val (value, start, end) = held(node)
    setText(node, value.substring(0, start) + text + value.substring(end))
    select(node, start + text.length, start + text.length)
  }

  fun type(id: Long?, text: String) {
    val node = field(id)
    // Through the editor the text arrives as typed text does, also in a web page's field, which takes no whole value
    if (editor()?.let { it.commitText(text, 1, null); true } == true) return
    splice(node, text)
  }

  fun set(id: Long, value: String) {
    val node = reader.fresh(id)
    val range = node.rangeInfo
    when {
      node.isEditable -> setText(node, value)
      node.isCheckable -> {
        val want = when (value.trim().lowercase()) {
          "on", "true", "1", "yes", "checked" -> true
          "off", "false", "0", "no", "unchecked" -> false
          else -> throw Refusal("a switch or a check box is set to \"on\" or \"off\"")
        }
        @Suppress("DEPRECATION")
        if (node.isChecked != want) click(id, long = false, count = 1)
      }
      range != null -> {
        val wanted = value.trim().toFloatOrNull() ?: throw Refusal("a slider is set to a number between ${range.min} and ${range.max}")
        val arguments = Bundle().apply { putFloat(AccessibilityNodeInfo.ACTION_ARGUMENT_PROGRESS_VALUE, wanted.coerceIn(range.min, range.max)) }
        if (!node.performAction(android.R.id.accessibilityActionSetProgress, arguments)) throw Refusal("that slider cannot be set: drag it by position instead")
      }
      else -> throw Refusal("that element takes no value: it is not a text field, a switch or a slider")
    }
  }

  private fun global(action: Int) {
    if (!service.performGlobalAction(action)) throw Refusal("the system did not take that key")
  }

  /** A key for the focused field's editor; false where the system gives a service none */
  private fun press(code: Int, meta: Int = 0): Boolean {
    val editor = editor() ?: return false
    val now = SystemClock.uptimeMillis()
    editor.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, meta))
    editor.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0, meta))
    return true
  }

  private fun act(action: Int, what: String) {
    if (!field(null).performAction(action)) throw Refusal("the focused field cannot $what")
  }

  private fun one(key: String) {
    when (key) {
      "back", "escape", "esc" -> global(AccessibilityService.GLOBAL_ACTION_BACK)
      "home" -> global(AccessibilityService.GLOBAL_ACTION_HOME)
      "recents", "overview", "app_switch" -> global(AccessibilityService.GLOBAL_ACTION_RECENTS)
      "notifications" -> global(AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS)
      "quick_settings" -> global(AccessibilityService.GLOBAL_ACTION_QUICK_SETTINGS)
      "enter", "return" -> {
        // The keyboard's own action key (Search, Send, Done), which is what Enter means in a phone's field
        val sent = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
          service.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id) == true
        if (!sent && !press(KeyEvent.KEYCODE_ENTER)) throw Refusal("nothing here takes enter: tap the button that sends or searches instead")
      }
      "delete", "backspace" -> if (!press(KeyEvent.KEYCODE_DEL)) {
        val node = field(null)
        val (value, start, end) = held(node)
        val from = if (start == end) (start - 1).coerceAtLeast(0) else start
        setText(node, value.removeRange(from, end))
        select(node, from, from)
      }
      "space" -> type(null, " ")
      "tab" -> if (!press(KeyEvent.KEYCODE_TAB)) throw Refusal("tab needs Android 13 or later")
      "ctrl+a", "cmd+a" -> field(null).let { select(it, 0, held(it).first.length) }
      "ctrl+c", "cmd+c" -> act(AccessibilityNodeInfo.ACTION_COPY, "copy")
      "ctrl+x", "cmd+x" -> act(AccessibilityNodeInfo.ACTION_CUT, "cut")
      "ctrl+v", "cmd+v" -> act(AccessibilityNodeInfo.ACTION_PASTE, "paste")
      else -> throw Refusal("a phone takes these keys: back, home, recents, notifications, quick_settings, enter, delete, space, tab, and in a text field ctrl+a, ctrl+c, ctrl+x, ctrl+v")
    }
  }

  fun key(keys: String, repeat: Int) {
    val key = keys.trim().lowercase().replace(" ", "")
    repeat(repeat.coerceIn(1, 100)) {
      one(key)
      if (it + 1 < repeat) Thread.sleep(BETWEEN_KEYS)
    }
  }

  /**
   * A drag of [distance] pixels along one axis from around ([x], [y]) inside [area], held at its end so the content
   * stops where the finger does instead of flinging on
   */
  private fun swipe(area: Rect, x: Float, y: Float, distance: Float, vertical: Boolean): Boolean {
    // Clear of the screen's edges, where a swipe is the system's (back, home)
    val margin = EDGE * density
    val (low, high) = if (vertical) area.top + margin to area.bottom - margin else area.left + margin to area.right - margin
    if (high - low < MIN_TRAVEL * density) return false
    val middle = (if (vertical) y else x).coerceIn(low, high)
    val half = abs(distance) / 2
    // The finger goes against the content: scrolling down drags up
    var from = middle + if (distance > 0) half else -half
    var to = middle - if (distance > 0) half else -half
    val shift = when {
      maxOf(from, to) > high -> high - maxOf(from, to)
      minOf(from, to) < low -> low - minOf(from, to)
      else -> 0f
    }
    from = (from + shift).coerceIn(low, high)
    to = (to + shift).coerceIn(low, high)
    val (x1, y1, x2, y2) = if (vertical) listOf(x, from, x, to) else listOf(from, y, to, y)
    val lasts = (abs(to - from) * MS_PER_PIXEL).toLong().coerceIn(MIN_SWIPE, MAX_SWIPE)
    val move = GestureDescription.StrokeDescription(Path().apply { moveTo(x1, y1); lineTo(x2, y2) }, 0, lasts, true)
    val rest = Path().apply {
      moveTo(x2, y2)
      if (vertical) lineTo(x2 + 1, y2) else lineTo(x2, y2 + 1)
    }
    val hold = move.continueStroke(rest, lasts, HOLD, false)
    return dispatch(GestureDescription.Builder().addStroke(move).addStroke(hold).build(), lasts + HOLD)
  }

  fun scroll(id: Long?, x: Double?, y: Double?, down: Int, right: Int) {
    var scroller: AccessibilityNodeInfo? = id?.let(reader::fresh)
    val named = scroller
    while (scroller != null && !scroller.isScrollable) scroller = scroller.parent
    val area = (scroller ?: named)?.let(::bounds)?.takeIf { it.intersect(screen()) } ?: screen()
    val (cx, cy) = if (x != null && y != null) x.toFloat() to y.toFloat() else area.exactCenterX() to area.exactCenterY()
    val line = LINE * density
    // A drag starts moving the content only past the touch slop
    val slop = ViewConfiguration.get(service).scaledTouchSlop
    for ((lines, vertical) in listOf(down to true, right to false)) {
      var left = abs(lines) * line
      val most = (if (vertical) area.height() else area.width()) * MOST_OF_AREA
      while (left > 0) {
        val distance = minOf(left, most)
        val signed = (distance + slop) * if (lines > 0) 1 else -1
        if (!swipe(area, cx, cy, signed, vertical)) {
          // A view that says it scrolls can be told to, by a page, where the screen takes no drag
          val action = if (lines > 0) AccessibilityNodeInfo.ACTION_SCROLL_FORWARD else AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD
          if (scroller?.performAction(action) != true) throw Refusal("the screen did not take the swipe")
          break
        }
        left -= distance
        if (left > 0) Thread.sleep(BETWEEN_SWIPES)
      }
    }
  }

  /** The screen's part ([x], [y], [w], [h]) as a JPEG of [width] x [height], base64 */
  fun shot(x: Int, y: Int, w: Int, h: Int, width: Int, height: Int, quality: Int): String {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) throw Refusal("pictures of the screen need Android 11 or later")
    var whole: Bitmap? = null
    var why = 0
    // The system gives a service one picture every third of a second: a refusal for that is waited out
    for (attempt in 0 until SHOT_TRIES) {
      val done = CountDownLatch(1)
      service.takeScreenshot(
        Display.DEFAULT_DISPLAY,
        { it.run() },
        object : AccessibilityService.TakeScreenshotCallback {
          override fun onSuccess(result: AccessibilityService.ScreenshotResult) {
            val buffer = result.hardwareBuffer
            whole = Bitmap.wrapHardwareBuffer(buffer, result.colorSpace)?.copy(Bitmap.Config.ARGB_8888, false)
            buffer.close()
            done.countDown()
          }

          override fun onFailure(errorCode: Int) {
            why = errorCode
            done.countDown()
          }
        },
      )
      done.await(SHOT_WITHIN, TimeUnit.MILLISECONDS)
      if (whole != null || why != AccessibilityService.ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT) break
      Thread.sleep(SHOT_INTERVAL)
    }
    val picture = whole ?: throw Refusal("the screen gave no picture (code $why)")
    val part = Rect(x, y, x + w, y + h).takeIf { it.intersect(0, 0, picture.width, picture.height) } ?: throw Refusal("that window is not on screen")
    val cut = Bitmap.createBitmap(picture, part.left, part.top, part.width(), part.height())
    val sized = Bitmap.createScaledBitmap(cut, width.coerceAtLeast(1), height.coerceAtLeast(1), true)
    val out = ByteArrayOutputStream()
    sized.compress(Bitmap.CompressFormat.JPEG, quality.coerceIn(1, 100), out)
    return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
  }

  /** Opens [pkg] as its launcher icon would and waits for its screen; an app left in the background comes back as it was */
  fun open(pkg: String) {
    val intent = service.packageManager.getLaunchIntentForPackage(pkg) ?: throw Refusal("$pkg has no screen of its own to open")
    val mark = ScreenService.changes.get()
    service.startActivity(intent.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))
    val until = SystemClock.uptimeMillis() + OPEN_WITHIN
    while (!reader.shows(pkg)) {
      if (SystemClock.uptimeMillis() > until) throw Refusal("$pkg did not come on screen")
      Thread.sleep(POLL)
    }
    settle(mark, OPEN_QUIET, 0, OPEN_SETTLE)
  }

  /** Waits for the screen to go quiet after a step (the driver's `Stamp::settle`, on the service's event count) */
  fun settle(mark: Long, quiet: Long, first: Long, max: Long): Triple<Long, Long, Boolean> {
    val started = SystemClock.uptimeMillis()
    while (true) {
      val now = SystemClock.uptimeMillis()
      val waited = now - started
      val events = (ScreenService.changes.get() - mark).coerceAtLeast(0)
      if (events > 0) {
        if (now - ScreenService.lastChange >= quiet) return Triple(events, waited, false)
      } else if (waited >= first) {
        return Triple(events, waited, false)
      }
      if (waited >= max) return Triple(events, waited, true)
      Thread.sleep(SETTLE_POLL)
    }
  }

  private companion object {
    // Milliseconds
    const val PRESS = 60L
    const val LONG_PRESS = 650L
    const val BETWEEN_TAPS = 90L
    const val BETWEEN_KEYS = 40L
    const val BETWEEN_SWIPES = 120L
    const val GESTURE_GRACE = 1500L
    const val FOCUS_WITHIN = 400L
    const val POLL = 40L
    const val SETTLE_POLL = 5L
    const val MIN_SWIPE = 220L
    const val MAX_SWIPE = 900L
    /** The finger rests this long before lifting, so the list has no speed left to fling with */
    const val HOLD = 140L
    const val OPEN_WITHIN = 8000L
    const val OPEN_QUIET = 300L
    const val OPEN_SETTLE = 3000L
    const val SHOT_WITHIN = 3000L
    const val SHOT_INTERVAL = 350L
    const val SHOT_TRIES = 3

    const val MS_PER_PIXEL = 0.5f
    /** One scroll line, dp: a list row */
    const val LINE = 48f
    /** Kept clear of the screen's edges, dp */
    const val EDGE = 32f
    /** The shortest stretch worth dragging in, dp */
    const val MIN_TRAVEL = 24f
    /** One drag crosses at most this much of what it scrolls */
    const val MOST_OF_AREA = 0.6f
  }
}
