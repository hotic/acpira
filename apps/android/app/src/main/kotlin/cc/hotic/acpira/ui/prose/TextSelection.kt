package cc.hotic.acpira.ui.prose

import androidx.compose.ui.input.pointer.changedToUp
import androidx.compose.runtime.CompositionLocalProvider
import cc.hotic.acpira.ui.AppMenuCaption
import cc.hotic.acpira.ui.openOutside
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionState
import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.ui.composed
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.launch
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.logic.MdInline
import cc.hotic.acpira.ui.AppMenu
import cc.hotic.acpira.ui.AppMenuGap
import cc.hotic.acpira.ui.AppMenuItem
import cc.hotic.acpira.ui.MenuGlyph
import androidx.compose.foundation.text.contextmenu.builder.item
import androidx.compose.foundation.text.contextmenu.data.TextContextMenuKeys
import androidx.compose.foundation.text.contextmenu.modifier.appendTextContextMenuComponents
import androidx.compose.foundation.text.contextmenu.modifier.filterTextContextMenuComponents
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.text.selection.rememberSelectionState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import cc.hotic.acpira.logic.fileTarget
import cc.hotic.acpira.logic.openFileLink
import androidx.compose.ui.text.AnnotatedString
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.Markdown
import cc.hotic.acpira.logic.MdBlock
import cc.hotic.acpira.ui.copyText

// Ported from apps/ios Prose/TextSelection.swift and Chat/Quotes.swift (QuoteToolbar.tsx on a touch screen). One
// Markdown block owns its menu: a long press on a reply's block opens its whole-source actions (Quote, Copy) over a
// preview of it, and Select text hands the block to range selection, whose menu quotes just the selected text into the
// composer ("Add to chat") besides Copy. Copy and Quote take the source text: the renderer's pads and break hints never
// reach the clipboard.

/** The selected source text, excluding the runs the renderer added (pads, break hints), not the source's own */
internal fun selectionText(texts: List<AnnotatedString>): String = texts.joinToString("\n") { text ->
  val marks = BooleanArray(text.length)
  for (d in text.getStringAnnotations(DECORATION_TAG, 0, text.length)) for (k in d.start until d.end) marks[k] = true
  buildString { text.forEachIndexed { k, c -> if (!marks[k] && c != '\u200B' && c != '\u2060') append(c) } }
}

internal val LocalThreadCwd = staticCompositionLocalOf { "" }
internal val LocalSelectionScreenshot = compositionLocalOf<((AnnotatedString) -> Unit)?> { null }

internal class BranchSelection(val fork: ((String) -> Unit)?, val handoff: ((String) -> Unit)?, val direct: Boolean) {
  val label get() = t(if (direct) "sideChat.excerpt" else "sideChat.excerptToComposer")
}
internal val LocalBranchSelection = compositionLocalOf<BranchSelection?> { null }
internal const val LIST_MARKER_TAG = "acpira.listMarker"

/** Blocks with text to select: diagrams, formulas and image-only blocks have none (Quotes.swift offersSelection) */
private fun offersSelection(block: MdBlock): Boolean = when (block) {
  is MdBlock.Math, MdBlock.Rule -> false
  is MdBlock.Code -> !block.isMermaid
  is MdBlock.Paragraph -> block.inlines.none { it is MdInline.Image }
  else -> true
}

/**
 * A block's menu and selection surface. `onQuote` is what reply text quotes into (the chat's composer): with one, a
 * long press opens the block's menu and range selection waits for Select text; without one (a subagent's transcript) a
 * long press selects within the block and the system menu also offers actions on a selected path
 */
@Composable
fun BlockSelection(block: MdBlock, onQuote: ((String) -> Unit)?, content: @Composable () -> Unit) {
  if (block is MdBlock.Rule) { content(); return }
  val selectable = offersSelection(block)
  if (onQuote == null) {
    if (selectable) SelectableBlock(block, null, rememberSelectionState(), content) else content()
    return
  }
  val haptics = LocalHapticFeedback.current
  val branch = LocalBranchSelection.current
  // The popup supplies the system URI handler. Capture the chat's file router before entering it.
  val uri = LocalUriHandler.current
  val cwd = LocalThreadCwd.current
  val context = LocalContext.current
  var menu by remember { mutableStateOf(false) }
  // The block handed to range selection (Select text) until its selection is dropped
  var selecting by remember { mutableStateOf(false) }
  // Only preserve subtree state across plain <-> selecting swaps for blocks that own scroll/media state
  val keepState = block is MdBlock.Code || block is MdBlock.Table ||
    (block is MdBlock.Paragraph && block.inlines.any { it is MdInline.Image })
  val current by rememberUpdatedState(content)
  val movable = if (keepState) remember { movableContentOf { current() } } else null
  // The long-press detector takes the block's taps too: an older reply's tap (its action row) is passed on from here
  val replyTap by rememberUpdatedState(cc.hotic.acpira.ui.LocalReplyTap.current)
  // Snapshot the hit before the menu opens: it may be a wrapped path with a line suffix.
  val press = remember { LinkPress() }
  var code by remember { mutableStateOf<String?>(null) }
  var link by remember { mutableStateOf<String?>(null) }
  fun longPress() {
    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
    press.held = true
    code = press.code
    link = press.url
    menu = true
  }
  val bounds = if (selecting) remember { arrayOfNulls<Rect>(1) } else null
  Box(
    if (selecting) Modifier.onGloballyPositioned { bounds!![0] = it.boundsInRoot() }
    else Modifier
      // Ahead of the text below on the way down: a press that reaches no link leaves none behind. A link takes its
      // press for its own tap, so the long press below never sees one on a link: that one is timed here. Either way the
      // release of a long press is taken before the link sees it (a Compose link opens on any release, however late)
      .pointerInput(press) {
        awaitEachGesture {
          val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
          press.code = null
          press.url = null
          press.onLink = false
          press.held = false
          var ended = false
          val moved = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
            var away = false
            while (!ended && !away) {
              val change = awaitPointerEvent(PointerEventPass.Initial).changes.firstOrNull { it.id == down.id }
              if (change == null || !change.pressed) ended = true
              else away = (change.position - down.position).getDistance() > viewConfiguration.touchSlop
            }
            away
          }
          // Held still past the timeout on a link
          if (moved == null && press.onLink) longPress()
          while (!ended) {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            if (press.held) event.changes.forEach { if (it.changedToUp()) it.consume() }
            ended = event.changes.none { it.pressed }
          }
        }
      }
      .pointerInput(Unit) {
        detectTapGestures(
          onLongPress = { longPress() },
          onTap = { if (press.code == null) replyTap?.invoke() },
        )
      },
  ) {
    CompositionLocalProvider(LocalLinkPress provides press) {
      if (selecting) {
        val state = rememberSelectionState()
        SelectableBlock(block, onQuote, state) { if (movable != null) movable() else content() }
        SelectAllWhile(true, state, { bounds!![0] }) { selecting = false }
      } else {
        if (movable != null) movable() else content()
      }
    }
    AppMenu(expanded = menu, onDismiss = { menu = false }) {
      // Only the preview is shortened. Actions keep the complete path or block.
      Text(
        code ?: QuoteText.of(block), color = Palette.fg1, fontSize = Type.text2, lineHeight = Type.text2Line,
        maxLines = Metrics.messagePreviewLines, overflow = TextOverflow.Ellipsis,
        modifier = Modifier.padding(horizontal = Metrics.s2).background(Palette.bg2, RoundedCornerShape(Metrics.rMd))
          .padding(Metrics.s3).testTag("block.preview"),
      )
      AppMenuGap()
      code?.let(::fileTarget)?.let { file ->
        if (!file.isKnownDirectory(cwd)) {
          AppMenuItem(t("context.openFile"), onClick = {
            menu = false
            openFileLink(file) { runCatching { uri.openUri(it) } }
          }, modifier = Modifier.testTag("block.file.open"), icon = { MenuGlyph("fileText") })
        }
        AppMenuItem(t("panel.menu.copyPath"), onClick = { menu = false; copyText(context, file.path) },
          modifier = Modifier.testTag("block.file.copy"), icon = { MenuGlyph("copy") })
        AppMenuGap()
      }
      // A press on a web link leads with the link: a tap already reads it in the app, so the menu offers the way out
      // and the address itself
      link?.let { url ->
        AppMenuCaption(url)
        AppMenuItem(t("browser.openSystem"), onClick = { menu = false; openOutside(context, url) }, modifier = Modifier.testTag("block.link.open"), icon = { MenuGlyph("compass") })
        AppMenuItem(t("mobile.link.copy"), onClick = { menu = false; copyText(context, url) }, modifier = Modifier.testTag("block.link.copy"), icon = { MenuGlyph("link") })
        AppMenuGap()
      }
      AppMenuItem(t("quote.add"), onClick = { menu = false; onQuote(code ?: QuoteText.of(block)) }, modifier = Modifier.testTag("block.quote"), icon = { MenuGlyph("messageSquareText") })
      branch?.fork?.let { fork ->
        AppMenuItem(t("quote.sideChat"), { menu = false; fork(code ?: QuoteText.of(block)) }, Modifier.testTag("block.branch"), icon = { MenuGlyph("gitBranch") })
      }
      branch?.handoff?.let { handoff ->
        AppMenuItem(branch.label, { menu = false; handoff(code ?: QuoteText.of(block)) }, Modifier.testTag("block.handoff"), icon = { MenuGlyph("cornerUpLeft") })
      }
      if (code == null) AppMenuItem(t("common.copy"), onClick = { menu = false; copyText(context, QuoteText.forCopy(block)) }, modifier = Modifier.testTag("block.copy"), icon = { MenuGlyph("copy") })
      if (selectable) {
        AppMenuItem(t("history.selectText"), onClick = { menu = false; selecting = true }, modifier = Modifier.testTag("block.select"), icon = { MenuGlyph("textSelect") })
      }
    }
  }
}

/**
 * Taps on the chat's thread, in root coordinates: a block handed to range selection drops it on a tap elsewhere, which
 * the selection container itself does not notice (it clears only when it loses focus)
 */
class ThreadTaps {
  val taps = MutableSharedFlow<Offset>(extraBufferCapacity = 4)
}

val LocalThreadTaps = staticCompositionLocalOf<ThreadTaps?> { null }

/** Reports the thread's taps (a down and an up within the touch slop, nothing consumed) to [taps], without taking them */
fun Modifier.threadTaps(taps: ThreadTaps): Modifier = composed {
  val coordinates = remember { arrayOfNulls<LayoutCoordinates>(1) }
  onGloballyPositioned { coordinates[0] = it }.pointerInput(taps) {
    awaitEachGesture {
      val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
      val up = waitForUpOrCancellation(PointerEventPass.Initial) ?: return@awaitEachGesture
      if ((up.position - down.position).getDistance() > viewConfiguration.touchSlop) return@awaitEachGesture
      coordinates[0]?.takeIf { it.isAttached }?.let { taps.taps.tryEmit(it.localToRoot(down.position)) }
    }
  }
}

/**
 * While [active]: every word of [state]'s container selected, then [onDropped] once the reader drops the selection, by
 * an action of its menu or a tap on the thread outside [bounds] (root coordinates)
 */
@Composable
internal fun SelectAllWhile(active: Boolean, state: SelectionState, bounds: () -> Rect?, onDropped: () -> Unit) {
  if (!active) return
  val taps = LocalThreadTaps.current
  val dropped by rememberUpdatedState(onDropped)
  LaunchedEffect(state) {
    taps?.let { t -> launch { t.taps.collect { at -> if (bounds()?.contains(at) != true) state.clear() } } }
    selectAllUntilDropped(state)
    dropped()
  }
}

/**
 * Selects every word once the text has joined [state]'s container, and returns once the reader drops the selection (a
 * tap away, or an action of its menu). `selectedTexts` is no snapshot state, so it is read every [SELECTION_POLL_MS]
 */
private suspend fun selectAllUntilDropped(state: SelectionState) {
  withFrameNanos {}
  state.selectAll()
  var seen = false
  while (true) {
    kotlinx.coroutines.delay(SELECTION_POLL_MS)
    if (state.selectedTexts.isNotEmpty()) seen = true else if (seen) return
  }
}

/** The block inside range selection: the menu uses only the selected runs */
@Composable
private fun SelectableBlock(block: MdBlock, onQuote: ((String) -> Unit)?, state: SelectionState, content: @Composable () -> Unit) {
  val context = LocalContext.current
  val uri = LocalUriHandler.current
  val cwd = LocalThreadCwd.current
  val quote by rememberUpdatedState(onQuote)
  val screenshot by rememberUpdatedState(LocalSelectionScreenshot.current)
  val branch by rememberUpdatedState(LocalBranchSelection.current)
  SelectionContainer(
    state,
    Modifier
      // Copy takes the source text, so the system's copy (which keeps the renderer's pads) gives way to this one
      .filterTextContextMenuComponents { it.key != TextContextMenuKeys.CopyKey }
      .appendTextContextMenuComponents {
        // Reasoning and subagent blocks enter system selection directly. A selected word may be
        // just one component of a path, so use the chip's original annotation, never the word.
        val selected = state.selectedTexts.singleOrNull()
        val chip = selected?.getStringAnnotations(CHIP_TAG, 0, selected.length)?.singleOrNull()
        if (chip != null && chip.start == 0 && chip.end == selected.length) {
          fileTarget(chip.item)?.let { file ->
            if (!file.isKnownDirectory(cwd)) {
              item(OpenFileKey, t("context.openFile")) {
                state.clear()
                close()
                openFileLink(file) { runCatching { uri.openUri(it) } }
              }
            }
            item(CopyPathKey, t("panel.menu.copyPath")) {
              copyText(context, file.path)
              state.clear()
              close()
            }
          }
        }
        if (quote != null) {
          item(QuoteKey, t("quote.add")) {
            quote?.invoke(selectionText(state.selectedTexts).ifEmpty { QuoteText.of(block) })
            state.clear()
            close()
          }
        }
        if (quote != null) branch?.let { actions ->
          actions.fork?.let { fork ->
            item(BranchKey, t("quote.sideChat")) {
              val text = selectionText(state.selectedTexts)
              state.clear()
              close()
              if (text.isNotBlank()) fork(text)
            }
          }
          actions.handoff?.let { handoff ->
            item(HandoffKey, actions.label) {
              val text = selectionText(state.selectedTexts)
              state.clear()
              close()
              if (text.isNotBlank()) handoff(text)
            }
          }
        }
        if (screenshot != null) {
          item(ScreenshotKey, t("turn.share")) {
            val selected = state.selectedTexts
            if (selectionText(selected).isNotBlank()) {
              val excerpt = AnnotatedString.Builder().apply {
                var afterMarker = false
                selected.forEachIndexed { index, run ->
                  // A list marker is its own selectable Text, laid out beside the item.
                  if (index > 0) append(if (afterMarker) ' ' else '\n')
                  afterMarker = run.getStringAnnotations(LIST_MARKER_TAG, 0, run.length).isNotEmpty()
                  // A picture keeps the link's appearance without its interactive annotation.
                  val start = length
                  append(AnnotatedString(run.text, run.spanStyles, run.paragraphStyles))
                  run.getLinkAnnotations(0, run.length).forEach { link ->
                    link.item.styles?.style?.let { addStyle(it, start + link.start, start + link.end) }
                  }
                }
              }.toAnnotatedString()
              state.clear()
              close()
              screenshot?.invoke(excerpt)
            }
          }
        }
        item(CopyKey, t("common.copy")) {
          copyText(context, selectionText(state.selectedTexts))
          state.clear()
          close()
        }
      },
  ) { content() }
}

private const val SELECTION_POLL_MS = 100L

private object OpenFileKey
private object CopyPathKey
private object QuoteKey
private object BranchKey
private object HandoffKey
private object ScreenshotKey
private object CopyKey

/** The plain text a quoted block carries: what a selection over it would copy (Quotes.swift QuoteText) */
object QuoteText {
  internal fun forCopy(block: MdBlock): String = if (block is MdBlock.Code) block.copyText() else of(block)

  fun of(block: MdBlock): String = when (block) {
    is MdBlock.Paragraph -> Markdown.plain(block.inlines)
    is MdBlock.Heading -> Markdown.plain(block.inlines)
    is MdBlock.ListBlock -> block.items.mapIndexed { n, item ->
      (if (block.ordered) "${block.start + n}. " else "- ") + item.joinToString("\n", transform = ::of)
    }.joinToString("\n")
    is MdBlock.Quote -> block.blocks.joinToString("\n\n", transform = ::of)
    is MdBlock.Code -> block.text
    is MdBlock.Math -> block.tex
    is MdBlock.Slice -> block.text()
    is MdBlock.Table -> (listOf(block.header) + block.rows).joinToString("\n") { row -> row.joinToString(" | ") { Markdown.plain(it) } }
    MdBlock.Rule -> ""
  }
}
