package cc.hotic.acpira.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.contextmenu.builder.item
import androidx.compose.foundation.text.contextmenu.modifier.appendTextContextMenuComponents
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import cc.hotic.acpira.design.Haptic
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.WebMetrics
import cc.hotic.acpira.design.play
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.DisplayOption
import cc.hotic.acpira.logic.LiveActivity
import cc.hotic.acpira.logic.PlanSection
import cc.hotic.acpira.logic.ProcessItem
import cc.hotic.acpira.logic.absorbedNotices
import cc.hotic.acpira.logic.blockOwnId
import cc.hotic.acpira.logic.clockStart
import cc.hotic.acpira.logic.displayTurn
import cc.hotic.acpira.logic.elapsedLabel
import cc.hotic.acpira.logic.groupProcess
import cc.hotic.acpira.logic.liveActivity
import cc.hotic.acpira.logic.observedBlock
import cc.hotic.acpira.logic.permissionOption
import cc.hotic.acpira.logic.planApprovalTitle
import cc.hotic.acpira.logic.showsTurnActions
import cc.hotic.acpira.logic.splitCodexBlocks
import cc.hotic.acpira.logic.splitPlanSections
import cc.hotic.acpira.logic.turnOutcome
import cc.hotic.acpira.model.AgentBlock
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.Attachment
import cc.hotic.acpira.model.CompactionBlock
import cc.hotic.acpira.model.PermissionBlock
import cc.hotic.acpira.model.PermissionKind
import cc.hotic.acpira.model.SessionControls
import cc.hotic.acpira.model.SteerBlock
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.ThoughtBlock
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.TurnSettings
import cc.hotic.acpira.model.TurnStop
import cc.hotic.acpira.model.UserTurn
import cc.hotic.acpira.ui.prose.LocalBranchSelection
import cc.hotic.acpira.ui.prose.LocalSelectionScreenshot

// The transcript's pieces (apps/ios Transcript/, chat/Turns.tsx under fold = codex): the prompt as a right-hand bubble,
// each agent turn as one process fold whose head carries the live activity or the finished time, the reply outside
// it, permission cards after the reply, the outcome row last.

/** The names whose tokens get pills in a sent prompt (PromptMarks.swift PromptMarkNames): the agent's commands and personas */
data class PromptMarkNames(val commands: List<String> = emptyList(), val summons: List<String> = emptyList())

/** Set along a chat's thread: the session's advertised commands and the summonable personas */
val LocalPromptMarks = androidx.compose.runtime.staticCompositionLocalOf { PromptMarkNames() }

/** The settings' process group: which step kinds a process lists, their icons, a finished process left open */
val LocalProcessPrefs = androidx.compose.runtime.compositionLocalOf { cc.hotic.acpira.logic.ProcessPrefs() }

/**
 * The prompt: a right-aligned bubble that always leaves `bubbleInset` free on its left; attachments sit above the text
 * inside the same bubble so attachment-only prompts keep a bubble too. Its `/command` and `@persona` tokens are painted
 * as the composer painted them (Cards.swift UserMessageCard markedPrompt). A long press opens its menu when actions are
 * available: Edit and resend ([onEdit], while the session is idle), Copy, Set as goal ([onGoal], on the newest typed
 * prompt where the agent takes a goal) and Select text, which hands the text to the system's range selection with every
 * word selected (history.selectText)
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun UserBubble(
  turn: UserTurn,
  pending: Boolean = false,
  turnIndex: Int? = null,
  sessionId: String? = null,
  onToast: ((String) -> Unit)? = null,
  onEdit: (() -> Unit)? = null,
  onGoal: (() -> Unit)? = null,
) {
  if (turn.auto == true) return
  val attachments = turn.attachments.orEmpty()
  val hasAttachments = attachments.any { it !is Attachment.Unknown }
  val shown = turn.text.trimEnd()
  val hasText = shown.isNotBlank()
  if (!hasAttachments && !hasText) return
  val context = LocalContext.current
  val haptics = LocalHapticFeedback.current
  var menu by remember { mutableStateOf(false) }
  // The bubble's text handed to range selection (Select text) until its selection is dropped
  var selecting by remember { mutableStateOf(false) }
  // A recorded command keeps its pill even after the agent stops advertising it
  val names = LocalPromptMarks.current.let { m -> m.copy(commands = m.commands + listOfNotNull(turn.command)) }
  val bounds = remember { arrayOfNulls<androidx.compose.ui.geometry.Rect>(1) }
  val hasMenu = onEdit != null || (hasText && onToast != null)
  val flight = LocalVoiceFlight.current
  val tracking = flight.tracks(sessionId, shown, turnIndex)
  val flying = flight.carries(sessionId, shown, turnIndex)
  Box(
    Modifier.fillMaxWidth().padding(start = Metrics.bubbleInset, end = Metrics.pad).alpha(if (pending) 0.55f else 1f),
    contentAlignment = Alignment.CenterEnd,
  ) {
    Box {
      Column(
        Modifier
          .alpha(if (flying) 0f else 1f)
          .then(if (tracking) Modifier.onGloballyPositioned { flight.reportTarget(it.boundsInRoot()) } else Modifier)
          .background(Palette.bubbleBg, RoundedCornerShape(Metrics.rBubble))
          .then(if (!hasMenu || selecting) Modifier else Modifier.pointerInput(hasMenu, selecting) {
            detectTapGestures(onLongPress = { haptics.performHapticFeedback(HapticFeedbackType.LongPress); menu = true })
          })
          .then(
            if (hasText) Modifier.padding(horizontal = Metrics.pad + Metrics.s1, vertical = Metrics.gap)
            else Modifier.padding(Metrics.s3),
          )
          .testTag("bubble"),
        verticalArrangement = Arrangement.spacedBy(Metrics.s2),
      ) {
        if (hasAttachments) {
          CompositionLocalProvider(LocalInMessageBubble provides true) {
            TurnAttachments(attachments)
          }
        }
        if (hasText) {
          Box(Modifier.onGloballyPositioned { bounds[0] = it.boundsInRoot() }) {
            if (selecting) {
              val state = androidx.compose.foundation.text.selection.rememberSelectionState()
              // Every word selected, then back to the plain bubble once the reader drops the selection
              cc.hotic.acpira.ui.prose.SelectAllWhile(true, state, { bounds[0] }) { selecting = false }
              androidx.compose.foundation.text.selection.SelectionContainer(
                state,
                Modifier.appendTextContextMenuComponents {
                  // The prompt's own actions stay next to the selection's (Cards.swift promptActions)
                  onEdit?.let { edit -> item(BubbleEditKey, t("history.edit")) { state.clear(); close(); edit() } }
                  onGoal?.let { goal -> item(BubbleGoalKey, t("goal.setFromPrompt")) { state.clear(); close(); goal() } }
                },
              ) { MarkedPrompt(shown, names) }
            } else {
              MarkedPrompt(shown, names)
            }
          }
        }
      }
      AppMenu(expanded = menu, onDismiss = { menu = false }) {
        onEdit?.let { edit ->
          AppMenuItem(
            t("history.edit"), onClick = { menu = false; edit() }, modifier = Modifier.testTag("bubble.edit"), icon = { MenuGlyph("pencil") },
          )
        }
        if (hasText) {
          AppMenuItem(
            t("common.copy"),
            onClick = {
              menu = false
              if (copyText(context, shown)) onToast?.invoke(t("code.copied"))
            },
            modifier = Modifier.testTag("bubble.copy"),
            icon = { MenuGlyph("copy") },
          )
          onGoal?.let { goal ->
            AppMenuItem(
              t("goal.setFromPrompt"), onClick = { menu = false; goal() }, modifier = Modifier.testTag("bubble.goal"), icon = { MenuGlyph("goal") },
            )
          }
          AppMenuItem(
            t("history.selectText"), onClick = { menu = false; selecting = true }, modifier = Modifier.testTag("bubble.select"), icon = { MenuGlyph("textSelect") },
          )
        }
      }
    }
  }
}

private object BubbleEditKey
private object BubbleGoalKey

/**
 * A sent prompt's text with its marks (Turns.tsx UserMessage): each `/command` and `@persona` in its colour over a
 * tinted pill, drawn from the text's own line layout as the composer's field draws them
 */
@Composable
private fun MarkedPrompt(text: String, names: PromptMarkNames) {
  val command = Palette.command
  val summon = Palette.summon
  val marks = remember(text, names) { cc.hotic.acpira.logic.SlashCommands.promptMarks(names.commands, names.summons, text) }
  val styled = remember(text, marks, command, summon) {
    buildAnnotatedString {
      append(text)
      for (m in marks) addStyle(SpanStyle(color = if (m.summon) summon else command), m.start, (m.start + m.length).coerceAtMost(text.length))
    }
  }
  var layout by remember { mutableStateOf<androidx.compose.ui.text.TextLayoutResult?>(null) }
  Text(
    styled, color = Palette.fg1, fontSize = Type.body, lineHeight = Type.bodyLine,
    onTextLayout = { layout = it },
    modifier = if (marks.isEmpty()) Modifier else Modifier.drawBehind {
      pills(layout, text, names.commands, names.summons, 0, command, summon, Type.body)
    },
  )
}

/** A queued prompt's attachments, laid out as the sent prompt's above its bubble */
@Composable
internal fun BubbleAttachments(attachments: List<Attachment>) = TurnAttachments(attachments)

/** Puts [text] on the clipboard; true when the app should confirm it, as Android 13+ shows its own confirmation */
internal fun copyText(context: Context, text: String): Boolean {
  context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText(t("common.copy"), text))
  return Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
}

/** One agent turn: the process fold, notices, the reply, permission cards, the outcome */
@Composable
fun AgentMessage(
  turn: AgentTurn,
  running: Boolean,
  key: String,
  now: () -> Long,
  onPermission: (blockId: String, optionId: String) -> Unit,
  /** The turn's place in the session (fork from here) */
  index: Int = 0,
  /** The reply failed in a way Retry answers (`retryableTurn`): its action row offers it */
  retry: Boolean = false,
  /** The selections the prompt went out with: the statistics name the model from them when the peer did not */
  settings: TurnSettings? = null,
  controls: SessionControls = SessionControls(),
  actions: TurnHandlers? = null,
  /** The subagents announced during this turn (`nodesByTurn`) */
  subagents: List<cc.hotic.acpira.model.SubagentSummary> = emptyList(),
  /** The session's newest turn: only there, once settled, do failure notices offer their remedies */
  last: Boolean = false,
  /** The turn's first blocks a windowed view still leaves out (`SessionView.earlier`), on the view's first turn */
  cut: Int = 0,
  // Off when summoned agents' wake follows: the reply it wakes keeps the exchange's action row (ChatScreen.kt)
  actionRow: Boolean = true,
) {
  // A Revise end reads as settled, and error notices the closing row absorbs leave the blocks (TurnOutcome.swift)
  val absorbed = remember(turn) { absorbedNotices(turn) }
  val shown = remember(turn, absorbed) { displayTurn(turn, absorbed) }
  // A call whose observation was lost reads as settled before anything groups or draws it
  val split = remember(shown, running) { splitCodexBlocks(shown.blocks.map(::observedBlock), live = running) }
  // Content already there when the turn comes into view stays still: only what arrives afterwards enters. A new turn
  // is first composed with at most its first block, which keeps its entrance. Earlier blocks loaded ahead of the ones
  // held ([cut] going down) were there all along too
  remember(key, cut) { if (shown.blocks.size > 1) seedEntrances(shown, split.process, key) }
  // Subagent rows sit where they were delegated: a placed delegation row stays in the turn's process, and its node with
  // that node's same-turn descendants renders at that point. The others follow the turn's process (AgentMessage.swift)
  val placed = remember(shown, subagents, cut) { cc.hotic.acpira.logic.delegatedIds(shown.blocks, subagents, partial = cut > 0) }
  val placement = remember(subagents, placed) { cc.hotic.acpira.logic.placeNodes(subagents, placed) }
  val readOnly = cc.hotic.acpira.ui.subagents.LocalSubagentTranscript.current
  // An older settled reply opens and closes its action row on a tap (the newest one always shows it). Rows, links and
  // buttons inside keep their own taps; the prose blocks hand theirs on through [LocalReplyTap] (BlockSelection)
  val reveal = LocalTurnReveal.current
  val revealable = reveal != null && !last && !readOnly && actionRow && showsTurnActions(turn, running)
  val tap: (() -> Unit)? = remember(reveal, index, revealable) { if (revealable) ({ reveal?.toggle(index) }) else null }
  val screenshot = rememberTurnScreenshot(readOnly, turn, settings, controls)
  CompositionLocalProvider(
    LocalReplyTap provides tap,
    LocalBranchSelection provides branchSelection(index, running || readOnly),
    LocalRowHeight provides WebMetrics.chatRow,
    LocalEntranceScope provides EntranceScope(live = running, scope = key),
    LocalClock provides now,
    cc.hotic.acpira.ui.subagents.LocalDelegations provides placement.byId,
    LocalNoticeScope provides NoticeScope(showActions = last && !running && !readOnly, suppressId = turn.error?.failureId, absorbed = absorbed),
  ) {
    Column(
      Modifier.fillMaxWidth().padding(horizontal = Metrics.pad + Metrics.threadInset)
        .then(if (tap != null) Modifier.pointerInput(tap) { detectTapGestures(onTap = { tap() }) } else Modifier),
      verticalArrangement = Arrangement.spacedBy(Metrics.gap),
    ) {
      // A saved plan cuts the turn: its card stands between the stretch before it and the continuation after it
      // (AgentMessage.swift, planSections.ts)
      val sections = remember(shown, placed) { splitPlanSections(shown.blocks, placed) }
      val outcome = turnOutcome(shown) != null
      val handlers = LocalChatHandlers.current
      sections.forEachIndexed { i, section ->
        androidx.compose.runtime.key(section.key) {
          val lastSection = i == sections.size - 1
          // A plan approval renders on its card. A stretch holding nothing else while the card waits has no working
          // row to show: the fold head there would say "awaiting approval" under the card that already asks
          val visible = section.blocks.any { it !is PermissionBlock || it.planId == null }
          val planWait = section.blocks.any { it is PermissionBlock && it.planId != null }
          // A child row that never renders anywhere would be worse than a turn with nothing else to show
          if (visible || (lastSection && ((running && !planWait) || outcome || placement.rest.isNotEmpty()))) {
            val part = remember(shown, section, i == 0, lastSection) { sectionTurn(shown, section, i == 0, lastSection) }
            CodexMessage(
              part, if (sections.size > 1 && i > 0) "$key/${section.key}" else key, lastSection && running, now, onPermission,
              subagents = if (lastSection) placement.rest else emptyList(), onScreenshot = screenshot,
            )
          }
          section.plan?.let { plan ->
            PlanDocumentCard(
              plan,
              permission = shown.blocks.firstOrNull { it is PermissionBlock && it.planId == plan.id } as PermissionBlock?,
              onBuild = { option, model -> handlers?.buildPlan?.invoke(plan.id, option, model) },
              onPermission = onPermission,
            )
          }
        }
      }
      // A child's transcript offers no action row: fork there would act on the parent session
      if (actionRow && showsTurnActions(turn, running) && !readOnly) {
        TurnActions(turn, index, retry, settings, controls, actions, last)
      }
    }
  }
}

/**
 * One stretch of a turn as its own message (CodexMessage): goal milestones, the process fold, notices, the reply,
 * permission cards (a plan's approval renders on the plan card) and the outcome row
 */
@Composable
private fun CodexMessage(
  turn: AgentTurn, key: String, running: Boolean, now: () -> Long, onPermission: (blockId: String, optionId: String) -> Unit,
  /** The turn's children with no delegation row to sit at: they follow the process, before the reply */
  subagents: List<cc.hotic.acpira.model.SubagentSummary> = emptyList(),
  onScreenshot: ((AnnotatedString) -> Unit)? = null,
) {
  val split = remember(turn, running) { splitCodexBlocks(turn.blocks.map(::observedBlock), live = running) }
  val hasTools = remember(turn) { turn.blocks.any { it is ToolCallBlock } }
  // The step kinds switched off leave the fold; the head still counts the whole turn
  val hidden = LocalProcessPrefs.current.hidden
  val showOpening = cc.hotic.acpira.logic.StepKind.commentary !in hidden
  val process = remember(split, hidden) {
    val steps = if (split.opening.isEmpty()) split.process else split.process.drop(split.opening.size)
    cc.hotic.acpira.logic.visibleSteps(steps, hidden)
  }
  // Goal milestones before anything else open the turn above the fold
  for (goal in split.goalsLead) GoalMilestone(goal)
  if (showOpening) ReplyProse(split.opening, onScreenshot)
  if (split.showsProcess(turn, running, process, hasTools, showOpening)) {
    CodexFold(turn, process, running, hasTools, key, now, replyBelow = split.reply.isNotEmpty(), replying = split.reply.lastOrNull()?.streaming == true)
  }
  for (n in split.notices) NoticeRow(n)
  if (subagents.isNotEmpty()) {
    cc.hotic.acpira.ui.subagents.SubagentGroup(subagents)
    cc.hotic.acpira.ui.subagents.ChildPermissions(subagents)
  }
  ReplyProse(split.reply, onScreenshot)
  // A compaction run after the reply was written: a status row under it, outside the fold
  for (compaction in split.compactions) CompactionRow(compaction)
  // Later milestones (paused, met, cleared …) close the reply they followed
  for (goal in split.goals) GoalMilestone(goal)
  for (p in split.permissions.filter { it.planId == null }) PermissionCard(p) { onPermission(p.id, it) }
  if (!running) turnOutcome(turn)?.let { OutcomeRow(turn, it) }
}

@Composable
private fun ReplyProse(blocks: List<TextBlock>, onScreenshot: ((AnnotatedString) -> Unit)?) {
  for (reply in blocks) if (reply.markdown.isNotBlank()) {
    CompositionLocalProvider(LocalMarkdownImages provides reply.images, LocalSelectionScreenshot provides onScreenshot) {
      StreamProse(reply, Modifier.testTag("reply"), onQuote = LocalQuote.current)
    }
  }
}

/**
 * A stretch as its own message: only the continuation owns the live activity and the turn's outcome; each stretch reads
 * its own boundary timestamps (null on legacy records, so an untimed split keeps showing bare Done)
 */
private fun sectionTurn(turn: AgentTurn, section: PlanSection, first: Boolean, last: Boolean): AgentTurn {
  var content = turn.copy(
    blocks = section.blocks,
    startedAt = if (first) turn.startedAt else section.startedAt,
    respondedAt = if (first) turn.respondedAt else section.startedAt,
    endedAt = if (last) turn.endedAt else section.endedAt,
  )
  if (!last) content = content.copy(stop = null, error = null, command = null)
  return content
}

/**
 * The stage holding the reply the thread draws for a held prompt (`heldStage`): its working row says it in place of
 * "Working"
 */
val LocalLiveStage = androidx.compose.runtime.compositionLocalOf<String?> { null }

/** Marks every entrance identity of [turn] as entered (EntranceLedger.seed) */
private fun seedEntrances(turn: AgentTurn, process: List<AgentBlock>, scope: String) {
  fun claim(id: String) = EntranceLedger.claim("$scope\u0000$id")
  claim("fold-head")
  for (item in groupProcess(process)) claim(itemEntrance(item.id))
  for (block in turn.blocks) {
    when (block) {
      is ThoughtBlock -> claim("thought:${block.startedAt?.toLong() ?: ""}")
      is ToolCallBlock -> {
        claim(itemEntrance(block.id))
        claim("${block.id}:tool")
        claim("${block.id}:files")
      }
      else -> {}
    }
  }
}

/** The one older reply in a thread whose action row a tap has opened (Cards.swift `TurnReveal`); null outside a chat */
class TurnReveal {
  var index by mutableStateOf<Int?>(null)
  fun toggle(turn: Int) { index = if (index == turn) null else turn }
}

val LocalTurnReveal = androidx.compose.runtime.staticCompositionLocalOf<TurnReveal?> { null }

/** A tap on a settled older reply, for its prose blocks, whose long-press detector takes their taps (BlockSelection) */
val LocalReplyTap = androidx.compose.runtime.compositionLocalOf<(() -> Unit)?> { null }

/** TalkBack's touch exploration state hoisted once per chat so scrolled turns never attach per-item system listeners */
internal val LocalTouchExploration = androidx.compose.runtime.compositionLocalOf { false }

/** TalkBack's touch exploration is on: a tap to open a row is no gesture it offers, so every reply keeps its row */
@Composable
internal fun rememberTouchExploration(): Boolean {
  val context = LocalContext.current
  val manager = remember(context) { context.getSystemService(android.view.accessibility.AccessibilityManager::class.java) }
  var on by remember(manager) { mutableStateOf(manager?.isTouchExplorationEnabled == true) }
  androidx.compose.runtime.DisposableEffect(manager) {
    val listener = android.view.accessibility.AccessibilityManager.TouchExplorationStateChangeListener { on = it }
    manager?.addTouchExplorationStateChangeListener(listener)
    onDispose { manager?.removeTouchExplorationStateChangeListener(listener) }
  }
  return on
}

@Composable
private fun rememberTurnScreenshot(
  readOnly: Boolean,
  turn: AgentTurn,
  settings: TurnSettings?,
  controls: SessionControls,
): ((AnnotatedString) -> Unit)? {
  if (readOnly) return null
  val media = LocalMedia.current
  val lightbox = media.lightbox ?: return null
  val context = LocalContext.current
  val haptics = LocalHapticFeedback.current
  return remember(lightbox, media, turn, settings, controls) {
    { selection ->
      if (lightbox.selectionScreenshot == null) {
        val view = media.session?.let { media.model?.views?.get(it) }
        val agent = view?.agent.orEmpty()
        val meta = shareMeta(
          context, view?.title.orEmpty(), agent, media.model?.agent(agent)?.name ?: agent,
          turn.usage, settings, controls,
        )
        haptics.play(Haptic.Copy)
        lightbox.selectionScreenshot = meta to selection
      }
    }
  }
}

/**
 * The process fold: open while the turn works, closed once it is done; a tap on the head always wins (Turns.tsx
 * CodexFold). A turn with no process worth a head (a plain reply, or only a compaction status) shows no head. A steered
 * prompt stays in view while the parts around it fold
 */
@Composable
private fun CodexFold(
  turn: AgentTurn, blocks: List<AgentBlock>, running: Boolean, hasTools: Boolean, key: String, now: () -> Long,
  /** The stretch's reply follows the fold: a steered prompt ending what the fold shows keeps the message gap above it */
  replyBelow: Boolean = false, replying: Boolean = false,
) {
  val retired = !running && !hasTools && blocks.all { it is CompactionBlock }
  if (retired && blocks.isEmpty()) return
  var manual by rememberSaveable(key) { mutableStateOf<Boolean?>(null) }
  val prefs = LocalProcessPrefs.current
  // Open while the turn works, or for good with the process kept open; a tap on the head still wins
  val open = retired || (manual ?: (running || prefs.keepProcess))
  // The block the process opened on when it was first shown. While the earlier part of a windowed turn loads ahead of
  // it, the run and the part holding it keep its name (`runId`), so what the reader opened stays open and in place. It is
  // named again once that block is gone (the view opened anew on the session's tail)
  val opened = rememberSaveable(key) { arrayOf("") }
  val head = remember(blocks) {
    val first = blocks.firstOrNull()?.let(::blockOwnId).orEmpty()
    if (first != opened[0] && blocks.none { blockOwnId(it) == opened[0] }) opened[0] = first
    opened[0].ifEmpty { null }
  }
  val items = remember(blocks, head) { groupProcess(blocks, head) }
  val parts = remember(items, head) { processParts(items, head) }
  // Only items fold; a process of nothing but steered prompts or delegations has no chevron
  val foldable = parts.any { it is FoldPart.Items }
  // What the fold shows last: closed, only the parts outside the reveals stay (Turns.tsx `steerTail`)
  val tail = if (open) parts.lastOrNull() else parts.lastOrNull { it !is FoldPart.Items }
  val holdScroll = LocalHoldScroll.current
  Column(Modifier.fillMaxWidth()) {
    if (!retired) EntranceOnce("fold-head") { FoldHead(turn, running, open, foldable, if (running && !open) blocks else null, replying, now) { holdScroll(); manual = !open } }
    CompositionLocalProvider(LocalImageInFold provides false, LocalProcessHead provides head) {
    parts.forEachIndexed { i, part ->
      androidx.compose.runtime.key(part.id) {
        when (part) {
          is FoldPart.Steer -> EntranceOnce(itemEntrance(part.id)) {
            // A steered prompt reads as a prompt: the reply under it stands a message gap off, not a row gap
            val below = if (replyBelow && tail?.id == part.id) Metrics.msgGap - Metrics.gap else Metrics.s0
            Box(Modifier.padding(top = Metrics.processProseGap, bottom = below)) { SteeredMessage(part.block) }
          }
          // The rows of a delegation stay in view: in the stream while the parts show, under the head once they have
          // folded away, never a fold of their own
          is FoldPart.Subagents -> cc.hotic.acpira.ui.subagents.DelegatedSubagents(part.ids, Modifier.padding(top = Metrics.processProseGap))
          // With the step icons off each row leads with a bead (RowLeadsContext)
          is FoldPart.Items -> Reveal(open) {
            CompositionLocalProvider(LocalRowLeads provides prefs.stepIcons) {
              ProcessHistory(
                part.items,
                Modifier.padding(
                  top = if (retired) Metrics.s0 else if (i == 0) Metrics.s1 else Metrics.processProseGap,
                  bottom = if (!retired && i == parts.size - 1) Metrics.s1_5 else Metrics.s0,
                ),
              )
            }
          }
          // One live result outside every reveal: only the process rows around it collapse
          is FoldPart.Media -> Box(
            Modifier.padding(top = Metrics.gap, bottom = if (!retired && i == parts.size - 1) Metrics.s1_5 else Metrics.s0),
          ) { ImageResults(part.block) }
        }
      }
    }
    }
  }
}

/** The fold's head: the Orb (or hand, plan, question) and the activity while live; a tick, ✗ or warning and the time once done */
@Composable
private fun FoldHead(turn: AgentTurn, running: Boolean, open: Boolean, foldable: Boolean, folded: List<AgentBlock>?, replying: Boolean, now: () -> Long, onToggle: () -> Unit) {
  // The stage takes the plain working label only; approvals, questions and retries keep their own
  val stage = LocalLiveStage.current
  val activity = liveActivity(turn, folded, replying).let { a -> if (stage != null && a.label == t("host.working") && turn.retry == null) a.copy(label = stage) else a }
  val outcome = turnOutcome(turn)
  val label = if (running) activity.label else outcome ?: t("turns.done")
  // A turn that rounds to 0s shows the bare Done label, as the live counter stays hidden for its first second
  val since = clockStart(turn)
  val end = turn.endedAt
  val elapsed = if (!running && turn.startedAt != null && end != null && (since == null || end - since >= HALF_SECOND_MS)) elapsedLabel(turn) else null
  AcpRow(
    (if (foldable) Modifier.rowButton(open, onToggle) else Modifier).testTag("fold.head"),
    lead = {
      val ink = LocalContentColor.current
      when {
        !running -> Glyph(if (turn.stop == TurnStop.cancelled) "x" else if (outcome != null) "triangleAlert" else "check", ink, Metrics.icon)
        activity.lead == LiveActivity.Lead.hand -> Glyph("hand", ink)
        activity.lead == LiveActivity.Lead.question -> Glyph("messageCircleQuestion", ink)
        activity.lead == LiveActivity.Lead.plan -> Glyph("listTodo", ink)
        else -> Orb()
      }
    },
  ) {
    val caption = activity.copy(label = label, active = running && activity.active)
    androidx.compose.animation.Crossfade(caption, Modifier.weight(1f, fill = false).alignByBaseline(),
      animationSpec = androidx.compose.animation.core.tween(if (cc.hotic.acpira.design.LocalMotion.current) Motion.fade else 0), label = "foldCaption") { shown ->
      Row(horizontalArrangement = Arrangement.spacedBy(Metrics.s2)) {
        RowLabel(shown.label, shimmer = shown.active)
        shown.target?.takeIf { it.isNotEmpty() }?.let { RowTarget(it, mono = shown.mono) }
      }
    }
    if (running && since != null && activity.lead != LiveActivity.Lead.plan) LiveElapsed(since, now)
    if (elapsed != null) Text(elapsed, color = Palette.fg3, maxLines = 1, softWrap = false, modifier = Modifier.alignByBaseline())
    if (foldable) FoldChevron(open, Palette.fg2, markOnBaseline())
  }
}

private const val HALF_SECOND_MS = 500

/**
 * The turn's process cut where something has to stay in view while the parts around it fold: a steered prompt and
 * subagent rows. Runs of items fold. A part is keyed by its first item, so content arriving later leaves the earlier
 * parts in place; the part holding `head` keeps that name when items land ahead of it (`runId`)
 */
private sealed interface FoldPart {
  val id: String
  data class Items(override val id: String, val items: List<ProcessItem>) : FoldPart
  data class Steer(override val id: String, val block: SteerBlock) : FoldPart
  data class Media(override val id: String, val block: ToolCallBlock) : FoldPart
  /** Back-to-back delegations (a parallel launch) share one part */
  data class Subagents(override val id: String, val ids: List<String>) : FoldPart
}

private fun processParts(items: List<ProcessItem>, head: String? = null): List<FoldPart> {
  val out = ArrayList<FoldPart>()
  var rows = ArrayList<ProcessItem>()
  var children = ArrayList<String>()
  var runId = ""
  fun close() {
    if (rows.isNotEmpty()) { out += FoldPart.Items(runId, rows); rows = ArrayList() }
    if (children.isNotEmpty()) { out += FoldPart.Subagents(runId, children); children = ArrayList() }
  }
  for (item in items) {
    // The open part takes the head's name once it holds it (a steer or a media result is a part of its own)
    if (item.id == head && (rows.isNotEmpty() || children.isNotEmpty())) runId = item.id
    val block = (item as? ProcessItem.Block)?.block
    val steer = block as? SteerBlock
    val child = (block as? ToolCallBlock)?.subagentId
    if (steer != null) {
      close()
      out += FoldPart.Steer(item.id, steer)
    } else if (child != null) {
      if (rows.isNotEmpty()) close()
      if (children.isEmpty()) runId = item.id
      children += child
    } else {
      if (children.isNotEmpty()) close()
      if (rows.isEmpty()) runId = item.id
      rows += item
      val call = (item as? ProcessItem.Block)?.block as? ToolCallBlock
      if (call != null && cc.hotic.acpira.store.isImageResult(call)) {
        // The tool's row folds with the process, but its result keeps a stable identity and is never clipped
        close()
        out += FoldPart.Media("media:${item.id}", call)
      }
    }
  }
  close()
  return out
}

/**
 * A permission request (Cards.swift PermissionCard): the request's title and command on a card, Allow once as the
 * filled action, Reject beside it, the other grants in a menu
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun PermissionCard(block: PermissionBlock, onPick: (String) -> Unit) {
  val options = block.options.map { permissionOption(it, plan = block.planId != null) }
  // Several allow_once and no allow_always: a list of answers, every option an equal button
  val flat = options.none { it.kind == PermissionKind.allow_always } && options.count { it.kind == PermissionKind.allow_once } > 1
  val once = if (flat) null else options.firstOrNull { it.kind == PermissionKind.allow_once }
  val reject = if (flat) null else options.firstOrNull { it.kind == PermissionKind.reject_once }
  val more = if (flat) emptyList() else options.filter { it.id != once?.id && it.id != reject?.id }
  val title = if (block.command != null) t("permission.run") else planApprovalTitle(block.title)
  val noFirst = block.defaultToNo == true
  val haptics = LocalHapticFeedback.current
  // An answer from the card's own buttons; the extra grants in the menu stay quiet, as menu items do
  val answer = { o: DisplayOption ->
    when (o.kind) {
      PermissionKind.allow_once, PermissionKind.allow_always -> haptics.play(Haptic.Approve)
      PermissionKind.reject_once, PermissionKind.reject_always -> haptics.play(Haptic.Reject)
      PermissionKind.unknown -> {}
    }
    onPick(o.id)
  }
  Column(
    Modifier.fillMaxWidth()
      .background(Palette.bg1, RoundedCornerShape(Metrics.rLg))
      .border(Metrics.hairline, Palette.conversationLine, RoundedCornerShape(Metrics.rLg))
      .padding(Metrics.pad + Metrics.hairline)
      .testTag("permission"),
    verticalArrangement = Arrangement.spacedBy(Metrics.gap),
  ) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Metrics.gap)) {
      if (block.command != null) Lucide("terminal", Palette.fg2, size = Metrics.icon)
      Text(title, color = Palette.fg2, fontSize = Type.text2, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
    block.command?.let { Text(it, color = Palette.fg1, fontFamily = FontFamily.Monospace, fontSize = Type.mono, lineHeight = Type.monoLine) }
    block.description?.takeIf { it.isNotBlank() }?.let { Text(it, color = Palette.fg2, fontSize = Type.text3, lineHeight = Type.text3Line) }
    if (flat) {
      FlowRow(horizontalArrangement = Arrangement.spacedBy(Metrics.gap), verticalArrangement = Arrangement.spacedBy(Metrics.gap)) {
        for (o in options) PillButton(o.label, onClick = { answer(o) })
      }
    } else {
      // The extra grants left, the answers pushed right, one gap between them at the least
      Row(verticalAlignment = Alignment.CenterVertically) {
        if (more.isNotEmpty()) {
          var menu by remember { mutableStateOf(false) }
          Box {
            PillButton(t("permission.more"), onClick = { menu = true }, modifier = Modifier.testTag("permission.more"), oneLine = true) {
              Lucide("chevronDown", Palette.fg2, size = Metrics.chevron)
            }
            // The everyday grants first, the bypassing ones after a gap
            AppMenu(expanded = menu, onDismiss = { menu = false }) {
              val plain = more.filter { !it.bypass }
              val bypass = more.filter { it.bypass }
              for (o in plain) AppMenuItem(o.label, onClick = { menu = false; onPick(o.id) }, subtitle = o.detail)
              if (plain.isNotEmpty() && bypass.isNotEmpty()) AppMenuGap()
              for (o in bypass) AppMenuItem(o.label, onClick = { menu = false; onPick(o.id) }, subtitle = o.detail)
            }
          }
        }
        Spacer(Modifier.weight(1f).widthIn(min = if (more.isEmpty()) Metrics.s0 else Metrics.gap))
        Row(horizontalArrangement = Arrangement.spacedBy(Metrics.gap)) {
          reject?.let { PillButton(it.label, primary = noFirst, onClick = { answer(it) }, modifier = Modifier.testTag("permission.reject")) }
          once?.let { PillButton(it.label, primary = !noFirst, onClick = { answer(it) }, modifier = Modifier.testTag("permission.allow")) }
        }
      }
    }
  }
}

/**
 * Components/Buttons.swift AcpButtonStyle: a capsule with a hairline, text-2; the primary answer takes the active fill
 * and the strong ink. [oneLine]: a menu trigger, exactly --ctl tall; otherwise the answer form, whose label may wrap.
 * [compact]: the small form (--ctl-sm, narrower sides) for remedies inside the transcript, at that height in layout too
 */
@Composable
fun PillButton(
  label: String,
  onClick: () -> Unit,
  modifier: Modifier = Modifier,
  primary: Boolean = false,
  oneLine: Boolean = false,
  compact: Boolean = false,
  trailing: (@Composable () -> Unit)? = null,
) {
  // Material pads a button to its touch target in layout; the compact form keeps the iOS row's height
  CompositionLocalProvider(
    androidx.compose.material3.LocalMinimumInteractiveComponentSize provides
      if (compact) androidx.compose.ui.unit.Dp.Unspecified else androidx.compose.material3.LocalMinimumInteractiveComponentSize.current,
  ) {
  OutlinedButton(
    onClick = onClick,
    shape = CircleShape,
    border = BorderStroke(Metrics.hairline, if (primary) Palette.lineStrong else Palette.line),
    colors = ButtonDefaults.outlinedButtonColors(
      containerColor = if (primary) Palette.active else Color.Transparent,
      contentColor = if (primary) Palette.fgStrong else Palette.fg2,
    ),
    contentPadding = PaddingValues(
      horizontal = (if (compact) Metrics.s2 else Metrics.s3) + Metrics.hairline,
      vertical = if (oneLine || compact) Metrics.s0 else Metrics.gapHalf + Metrics.hairline,
    ),
    modifier = modifier.heightIn(min = if (compact) Metrics.ctlSm else Metrics.ctl),
  ) {
    Text(
      label, fontSize = Type.text2, fontWeight = if (primary) FontWeight.Medium else FontWeight.Normal,
      maxLines = if (oneLine) 1 else Int.MAX_VALUE, softWrap = !oneLine,
    )
    trailing?.let { Spacer(Modifier.width(Metrics.s1_5)); it() }
  }
  }
}

