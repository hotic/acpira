package cc.hotic.acpira.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
import cc.hotic.acpira.design.Haptic
import cc.hotic.acpira.design.LocalDark
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.VendorMark
import cc.hotic.acpira.design.play
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.hasLiveBranchRoot
import cc.hotic.acpira.logic.hasTurnContent
import cc.hotic.acpira.logic.modelLabel
import cc.hotic.acpira.logic.splitCodexBlocks
import cc.hotic.acpira.logic.turnStatsContent
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.SessionControls
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.TurnSettings
import cc.hotic.acpira.store.directHandoff
import cc.hotic.acpira.store.handoff
import cc.hotic.acpira.store.handoffParent
import cc.hotic.acpira.store.replyLink
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** What a settled turn's actions do (apps/ios `sessionActions`); the chat wires them to its session */
class TurnHandlers(val retry: () -> Unit, val fork: (turnIndex: Int, agent: String, branch: Boolean) -> Unit, val toast: (String) -> Unit)

/**
 * The reply's actions under it (Cards.swift TurnActions), hugging the reply: retry, copy, its screenshot, fork from
 * this turn, the statistics. Retry shows only on the newest reply when it failed in a way Retry answers; a reply with
 * nothing in it offers no copy, screenshot or statistics. Android 13+ confirms a copy itself, so the glyph only turns
 * into a tick for a moment. Only the newest reply ([last]) shows the row at rest; an older one shows it while a tap has
 * it open ([TurnReveal]). The row keeps its height either way, so showing it moves nothing
 */
@Composable
internal fun TurnActions(
  turn: AgentTurn,
  index: Int,
  retry: Boolean,
  settings: TurnSettings?,
  controls: SessionControls,
  actions: TurnHandlers?,
  last: Boolean,
) {
  val touchExplore = LocalTouchExploration.current
  val shown = last || touchExplore || LocalTurnReveal.current?.index == index
  var everShown by remember { mutableStateOf(shown) }
  if (shown) everShown = true
  if (!everShown) {
    // Hidden older turns reserve the exact pulled-up row height without computing replyMarkdown/ShareContent or mounting 5 buttons
    Spacer(Modifier.fillMaxWidth().height((Metrics.ctlSm - Metrics.gap).coerceAtLeast(0.dp)))
    return
  }
  val reply = remember(turn) { replyMarkdown(turn) }
  val content = remember(turn) { hasTurnContent(turn) }
  if (actions == null && reply.isEmpty() && !content) return
  val context = LocalContext.current
  val haptics = LocalHapticFeedback.current
  var copied by remember { mutableStateOf(false) }
  var stats by remember { mutableStateOf(false) }
  LaunchedEffect(copied) {
    if (copied) { delay(COPIED_MS); copied = false }
  }
  val media = LocalMedia.current
  val scope = rememberCoroutineScope()
  val shareable = remember(turn) { ShareContent(turn) }
  // The screenshot being prepared or drawn: claim immediately on tap so rapid clicks cannot overlap preloads
  var shareBusy by remember { mutableStateOf(false) }
  var sharing by remember { mutableStateOf<Pair<ShareMeta, Int>?>(null) }
  var forkMenu by remember { mutableStateOf(false) }
  val density = LocalDensity.current
  val dark = LocalDark.current
  val cardWidth = with(density) { Metrics.contentW.roundToPx() }
  val initialVisible = last || touchExplore
  var visible by remember { mutableStateOf(initialVisible) }
  LaunchedEffect(shown) { visible = shown }
  val alpha by animateFloatAsState(
    if (visible) 1f else 0f, tween(Motion.fade), label = "turnActions",
  )
  // Hugs the reply (-mt-gap): the row gives a gap of its height back to the column's spacing
  Row(
    Modifier.fillMaxWidth().layout { measurable, constraints ->
      val row = measurable.measure(constraints)
      val pull = Metrics.gap.roundToPx()
      layout(row.width, maxOf(row.height - pull, 0)) { row.place(0, -pull) }
    }
      // Hidden, the row takes no taps (they fall through to the turn, which opens it) and reads as nothing
      .graphicsLayer { this.alpha = alpha }
      .then(if (shown) Modifier else Modifier.clearAndSetSemantics {}),
    horizontalArrangement = Arrangement.spacedBy(Metrics.s0_5, Alignment.End),
  ) {
    if (retry && actions != null) ActionButton("rotateCcw", t("common.retry"), "turn.retry", hint = t("alert.retryHint"), enabled = shown) { actions.retry() }
    val model = media.model
    val session = media.session
    val source = if (session != null) model?.views?.get(session) else null
    if (model != null && source != null && reply.isNotBlank() && source.handoffParent(index, model::summary) != null) {
      val direct = model.directHandoff(source.id, index)
      ActionButton("cornerUpLeft", t(if (direct) "sideChat.send" else "sideChat.sendToComposer"), "turn.handoff",
        enabled = shown && (!direct || model.chat.pendingHandoff == null)) {
        model.handoff(source.id, index, reply, direct)
      }
    }
    if (reply.isNotEmpty()) {
      ActionButton(if (copied) "check" else "copy", t(if (copied) "code.copied" else "turn.copy"), "turn.copy", enabled = shown) {
        if (copyText(context, reply)) actions?.toast?.invoke(t("code.copied"))
        haptics.play(Haptic.Copy)
        copied = true
      }
    }
    if (content && source != null) {
      ActionButton("link", t("turn.copyLink"), "turn.copyLink", enabled = shown) {
        if (copyText(context, source.replyLink(index))) {
          haptics.play(Haptic.Copy)
          actions?.toast?.invoke(t("session.copied.link"))
        }
      }
    }
    // Where the picture can open: a chat with a Lightbox (a child's transcript shows no action row at all)
    val lightbox = media.lightbox
    if (lightbox != null && !shareable.isEmpty) {
      Box {
        ActionButton("image", t("turn.share"), "turn.share", enabled = shown) {
          if (shareBusy || sharing != null) return@ActionButton
          shareBusy = true
          haptics.play(Haptic.Copy)
          val view = media.session?.let { media.model?.views?.get(it) }
          val agent = view?.agent.orEmpty()
          val meta = shareMeta(context, view?.title.orEmpty(), agent, media.model?.agent(agent)?.name ?: agent, turn.usage, settings, controls)
          scope.launch {
            try {
              // Prepare only the card's own images, code highlights and Mermaid diagrams so the card paints on frame 1
              prepareShareContent(context, shareable, media.session, media.loader, dark, density.density)
              sharing = meta to cardWidth
            } catch (e: Throwable) {
              shareBusy = false
              throw e
            }
          }
        }
        sharing?.let { (meta, width) ->
          ShareCapture(width, onDone = { picture ->
            sharing = null
            shareBusy = false
            if (picture != null) lightbox.open(LightboxItem(picture, meta.title.ifBlank { null }, null, framed = true))
          }) { ShareCard(meta, shareable) }
        }
      }
    }
    if (actions != null) {
      val view = media.session?.let { media.model?.views?.get(it) }
      val currentAgent = view?.agent.orEmpty()
      val targets = media.model?.forkTargets(currentAgent).orEmpty()
      val supportsForkBranch = media.model?.supportsForkBranch ?: true
      val inBranch = media.session?.let { sid ->
        val m = media.model
        if (m != null) hasLiveBranchRoot(m.summary(sid), m.summaries, m.lists::projectOf) else false
      } ?: false
      val pickForkKind = supportsForkBranch && !inBranch
      val directForkBranch = supportsForkBranch && inBranch
      var forkKind by remember { mutableStateOf<Boolean?>(null) }
      Box {
        ActionButton("gitBranch", t("turn.fork"), "turn.fork", enabled = shown && targets.isNotEmpty()) { forkKind = null; forkMenu = true }
        AppMenu(expanded = forkMenu && targets.isNotEmpty(), onDismiss = { forkMenu = false; forkKind = null }) {
          if (!pickForkKind) {
            AppMenuCaption(t("turn.fork"))
            targets.forEach { target ->
              AppMenuItem(
                target.name,
                onClick = { forkMenu = false; forkKind = null; actions.fork(index, target.id, directForkBranch) },
                enabled = target.available != false,
                icon = { VendorMark(target.id, target.name, if (target.available == false) Palette.fg3 else Palette.fg2, size = Metrics.iconCtl, fit = true) },
              )
            }
          } else {
            val pickedBranch = forkKind
            if (pickedBranch == null) {
              AppMenuCaption(t("turn.fork"))
              val kindRow: @Composable (Boolean, String) -> Unit = { branch, label ->
                if (targets.size > 1) {
                  AppMenuItem(label, onClick = { forkKind = branch }, icon = { MenuGlyph("chevronRight") })
                } else {
                  val only = targets.firstOrNull()
                  AppMenuItem(
                    label,
                    onClick = { forkMenu = false; forkKind = null; if (only != null) actions.fork(index, only.id, branch) },
                    enabled = only != null && only.available != false,
                    icon = { MenuGlyph("gitBranch") },
                  )
                }
              }
              kindRow(true, t("session.fork.branch"))
              kindRow(false, t("session.fork.sibling"))
            } else {
              AppMenuBack(t(if (pickedBranch) "session.fork.branch" else "session.fork.sibling"), onClick = { forkKind = null })
              AppMenuGap()
              targets.forEach { target ->
                AppMenuItem(
                  target.name,
                  onClick = { forkMenu = false; forkKind = null; actions.fork(index, target.id, pickedBranch) },
                  enabled = target.available != false,
                  icon = { VendorMark(target.id, target.name, if (target.available == false) Palette.fg3 else Palette.fg2, size = Metrics.iconCtl, fit = true) },
                )
              }
            }
          }
        }
      }
    }
    if (content) {
      Box {
        ActionButton("chartNoAxesColumn", t("turn.stats"), "turn.stats", open = stats, enabled = shown) { stats = !stats }
        if (stats) StatsPopup(turn, remember(turn.usage, settings, controls) { modelLabel(turn.usage, settings, controls) }) { stats = false }
      }
    }
  }
}

/**
 * One glyph of the action row; `open` marks the one whose card is showing. [hint] says what the tap does beyond the
 * label (TalkBack reads it as the action, as VoiceOver reads iOS's `accessibilityHint`)
 */
@Composable
private fun ActionButton(
  icon: String, label: String, tag: String, open: Boolean = false, hint: String? = null, enabled: Boolean = true, onClick: () -> Unit,
) {
  Box(
    Modifier.size(Metrics.ctlSm).clip(CircleShape).background(if (open) Palette.active else Color.Transparent)
      .clickable(enabled = enabled, onClickLabel = hint, role = Role.Button, onClick = onClick).testTag(tag),
    contentAlignment = Alignment.Center,
  ) {
    Lucide(icon, if (open) Palette.fg1 else Palette.fg2, size = Metrics.chevron, contentDescription = label)
  }
}

/**
 * The statistics card as a popover on its button (the iOS app's `.popover`): above the button when there is room, else
 * below it; an outside tap or back closes it. A popup is a window of its own, so its test tags need the flag again
 */
@Composable
private fun StatsPopup(turn: AgentTurn, model: String?, onDismiss: () -> Unit) {
  val margin = with(LocalDensity.current) { Metrics.s2.roundToPx() }
  val position = remember(margin) { PopoverPosition(margin) }
  Popup(popupPositionProvider = position, onDismissRequest = onDismiss, properties = PopupProperties(focusable = true)) {
    TurnStatsCard(turn, model, Modifier.semantics { testTagsAsResourceId = true }.testTag("turn.statsCard"))
  }
}

/** Its trailing edge on the anchor's, kept [margin] inside the window; above the anchor when it fits, else below */
private class PopoverPosition(private val margin: Int) : PopupPositionProvider {
  override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize): IntOffset {
    val maxX = maxOf(margin, windowSize.width - popupContentSize.width - margin)
    val x = (anchorBounds.right - popupContentSize.width).coerceIn(margin, maxX)
    val above = anchorBounds.top - margin - popupContentSize.height
    return IntOffset(x, if (above >= margin) above else anchorBounds.bottom + margin)
  }
}

/**
 * Cards.swift TurnStats (StatsCard): the title with the model, the timing tiles, the token lines with their share
 * chips, the context under a thin divider, and the vendor's request id with its copy action at the foot
 */
@Composable
private fun TurnStatsCard(turn: AgentTurn, model: String?, modifier: Modifier = Modifier) {
  val content = remember(turn) { turnStatsContent(turn) }
  val shape = RoundedCornerShape(Metrics.rLg)
  Column(
    modifier.width(Metrics.popWide)
      .shadow(Metrics.toastShadow, shape)
      .background(Palette.bg1, shape)
      .border(Metrics.hairline, Palette.conversationLine, shape)
      .padding(horizontal = Metrics.s2, vertical = Metrics.s3),
    verticalArrangement = Arrangement.spacedBy(Metrics.s1),
  ) {
    Row(
      Modifier.fillMaxWidth().heightIn(min = Metrics.ctl).padding(horizontal = Metrics.s2),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(Metrics.s3),
    ) {
      Text(t("turn.stats"), color = Palette.fg1, fontSize = Type.text2, fontWeight = FontWeight.Medium, maxLines = 1)
      Text(
        model.orEmpty(), color = Palette.fg3, fontSize = Type.text3, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
        textAlign = TextAlign.End, modifier = Modifier.weight(1f),
      )
    }
    // Inset like the web's mx-1.5, so the tile sheet sits inside the token lines instead of running edge to edge
    if (content.tiles.isNotEmpty()) {
      // The tiles stay equal thirds: a figure wider than its tile ("12 分钟 24 秒") is drawn smaller instead of cut
      val measurer = rememberTextMeasurer()
      val figureStyle = tabular
      val room = with(LocalDensity.current) {
        val sheet = Metrics.popWide - Metrics.s2 * 2 - Metrics.s1_5 * 2 - Metrics.hairline * (content.tiles.size - 1)
        (sheet / content.tiles.size - Metrics.s2 * 2).toPx()
      }
      Row(
        Modifier.padding(horizontal = Metrics.s1_5).fillMaxWidth().height(IntrinsicSize.Min)
          .background(Palette.active, RoundedCornerShape(Metrics.rMd)),
      ) {
        content.tiles.forEachIndexed { i, tile ->
          if (i > 0) Box(Modifier.width(Metrics.hairline).fillMaxHeight().background(Palette.line))
          Column(
            Modifier.weight(1f).padding(horizontal = Metrics.s2, vertical = Metrics.s1_5),
            verticalArrangement = Arrangement.spacedBy(Metrics.s0_5),
          ) {
            val width = measurer.measure(figure(tile.value), figureStyle, softWrap = false, maxLines = 1).size.width
            // A hair under the exact fit, since glyph widths round up; never under 0.7, still readable
            val scale = if (width > room) (room / width * 0.97f).coerceAtLeast(0.7f) else 1f
            Text(figure(tile.value, scale), maxLines = 1, softWrap = false, overflow = TextOverflow.Ellipsis, style = figureStyle, lineHeight = Type.text2Line)
            Text(tile.label, color = Palette.fg3, fontSize = Type.text4, lineHeight = Type.text4Line, maxLines = 1, overflow = TextOverflow.Ellipsis)
          }
        }
      }
    }
    if (content.tokens.isNotEmpty() || content.context != null) {
      Column {
        for (line in content.tokens) StatRow(line.label, AnnotatedString(line.value), line.chip)
        content.context?.let { c ->
          if (content.tokens.isNotEmpty()) StatDivider(Modifier.padding(horizontal = Metrics.s2, vertical = Metrics.s1))
          val fg3 = Palette.fg3
          StatRow(t("stats.contextShort"), buildAnnotatedString { append(c.used); withStyle(SpanStyle(color = fg3)) { append(" / ${c.size}") } }, c.share)
        }
      }
    }
    turn.usage?.requestId?.let { RequestIdFooter(it) }
  }
}

@Composable
private fun StatDivider(modifier: Modifier = Modifier) {
  Box(modifier.fillMaxWidth().height(Metrics.hairline).background(Palette.line))
}

/** Figure: the digits large, the unit words between them small and faint ("2 分钟 24 秒", "33 tok/s") */
@Composable
private fun figure(text: String, scale: Float = 1f): AnnotatedString {
  val unit = SpanStyle(color = Palette.fg3, fontSize = Type.text4 * scale)
  val digits = SpanStyle(color = Palette.fg1, fontSize = Type.text2 * scale, fontWeight = FontWeight.SemiBold)
  return buildAnnotatedString {
    var at = 0
    for (m in FIGURE_DIGITS.findAll(text)) {
      if (m.range.first > at) withStyle(unit) { append(text.substring(at, m.range.first)) }
      withStyle(digits) { append(m.value) }
      at = m.range.last + 1
    }
    if (at < text.length) withStyle(unit) { append(text.substring(at)) }
  }
}

/** A label / value line; the chip (cache share, context share) rides with the value on the right */
@Composable
private fun StatRow(label: String, value: AnnotatedString, chip: String?) {
  Row(
    Modifier.fillMaxWidth().padding(horizontal = Metrics.s2, vertical = Metrics.s0_5),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(Metrics.s2),
  ) {
    Text(label, color = Palette.fg2, fontSize = Type.text3, lineHeight = Type.text3Line, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
    chip?.let {
      Text(
        it, color = Palette.fg2, fontSize = Type.text3, lineHeight = Type.text3Line, maxLines = 1, style = tabular,
        modifier = Modifier.background(Palette.active, RoundedCornerShape(Metrics.rSm)).padding(horizontal = Metrics.s1),
      )
    }
    Text(value, color = Palette.fg1, fontSize = Type.text3, lineHeight = Type.text3Line, maxLines = 1, style = tabular)
  }
}

/** PanelFooter: the id in faint text and the copy button, under one divider across the card's content */
@Composable
private fun RequestIdFooter(requestId: String) {
  val context = LocalContext.current
  val haptics = LocalHapticFeedback.current
  var copied by remember { mutableStateOf(false) }
  LaunchedEffect(copied) {
    if (copied) { delay(COPIED_MS); copied = false }
  }
  Column(verticalArrangement = Arrangement.spacedBy(Metrics.s1)) {
    StatDivider()
    Row(Modifier.padding(start = Metrics.s2), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Metrics.s1)) {
      Text(
        requestId, color = Palette.fg3, fontSize = Type.text3, lineHeight = Type.text3Line, maxLines = 1,
        overflow = TextOverflow.MiddleEllipsis, modifier = Modifier.weight(1f),
      )
      ActionButton(if (copied) "check" else "copy", t(if (copied) "stats.requestIdCopied" else "stats.copyRequestId"), "stats.copyRequestId") {
        copyText(context, requestId)
        haptics.play(Haptic.Copy)
        copied = true
      }
    }
  }
}

/** Figures line up in columns (the iOS card's monospacedDigit) */
private val tabular: TextStyle @Composable get() = LocalTextStyle.current.copy(fontFeatureSettings = "tnum")
private val FIGURE_DIGITS = Regex("""\d(?:[\d.,\u00a0\u202f]*\d)?""")

/** The text a copy takes: the turn's final prose, else its plain text blocks */
private fun replyMarkdown(turn: AgentTurn): String {
  val reply = splitCodexBlocks(turn.blocks).reply.joinToString("\n\n") { it.markdown }.trim()
  if (reply.isNotEmpty()) return reply
  return turn.blocks.filterIsInstance<TextBlock>().joinToString("\n\n") { it.markdown }.trim()
}

private const val COPIED_MS = 1500L
