package cc.hotic.acpira.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import cc.hotic.acpira.logic.RunLocation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import cc.hotic.acpira.design.IconStroke
import cc.hotic.acpira.design.LocalMotion
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.QUEUED_BUBBLE
import cc.hotic.acpira.design.RowMotion
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.WebMetrics
import cc.hotic.acpira.design.WebType
import cc.hotic.acpira.design.dockGap
import android.graphics.ColorMatrix
import android.graphics.ColorMatrixColorFilter
import android.graphics.RenderEffect as AndroidRenderEffect
import android.graphics.Shader
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Stable
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.unit.Constraints
import cc.hotic.acpira.design.glassBlur
import cc.hotic.acpira.design.glassCtl
import cc.hotic.acpira.design.glassRim
import cc.hotic.acpira.design.glassRimBottom
import cc.hotic.acpira.design.glassRimMid
import cc.hotic.acpira.design.glassRimTop
import cc.hotic.acpira.design.glassScrim
import cc.hotic.acpira.design.glassShadow
import cc.hotic.acpira.design.glassTintBottom
import cc.hotic.acpira.design.glassTintTop
import kotlin.math.roundToInt
import cc.hotic.acpira.design.planEntryPadY
import cc.hotic.acpira.design.planMax
import cc.hotic.acpira.design.planPadY
import cc.hotic.acpira.design.planSectionGap
import cc.hotic.acpira.design.popFg2
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.firstLine
import cc.hotic.acpira.logic.goalEventLabel
import cc.hotic.acpira.logic.goalEventStatus
import cc.hotic.acpira.logic.goalHeadActions
import cc.hotic.acpira.logic.goalHeadMeta
import cc.hotic.acpira.logic.goalRowDetail
import cc.hotic.acpira.logic.goalSpend
import cc.hotic.acpira.logic.goalStatusLabel
import cc.hotic.acpira.logic.hasEnded
import cc.hotic.acpira.logic.WatchDraft
import cc.hotic.acpira.logic.watchDraft
import cc.hotic.acpira.logic.noticeState
import cc.hotic.acpira.logic.openQuestion
import cc.hotic.acpira.logic.shortStop
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.GoalAction
import cc.hotic.acpira.model.GoalBlock
import cc.hotic.acpira.model.GoalStatus
import cc.hotic.acpira.model.ModelPick
import cc.hotic.acpira.model.PlanBlock
import cc.hotic.acpira.model.PlanDocumentBlock
import cc.hotic.acpira.model.PlanEntry
import cc.hotic.acpira.model.PlanStatus
import cc.hotic.acpira.model.QueuedPrompt
import cc.hotic.acpira.model.SessionGoal
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.ToolStatus
import cc.hotic.acpira.model.Turn
import cc.hotic.acpira.logic.NoticeWay
import cc.hotic.acpira.store.AppModel
import cc.hotic.acpira.store.answer
import cc.hotic.acpira.store.cancelEdit
import cc.hotic.acpira.store.carryOn
import cc.hotic.acpira.store.compact
import cc.hotic.acpira.store.continueNew
import cc.hotic.acpira.store.login
import cc.hotic.acpira.store.restart
import cc.hotic.acpira.store.takeOver
import kotlinx.coroutines.delay

// chat/Shell.tsx's DockStack at phone width (apps/ios Chat/Dock.swift): every surface under the thread (question,
// alert, session notice, the prompt being edited, composer) shares one --dock-gap rhythm, and the live to-do card
// (PlanDock, headed by the session goal) floats just above it, over the bottom of the thread. Queued prompts are faint
// bubbles at the thread's end (QueueBubble).

/** What the thread's own controls do, made once per session (apps/ios `sessionActions`) */
class ChatHandlers(
  val permission: (blockId: String, option: String) -> Unit,
  val buildPlan: (plan: String, option: String?, model: ModelPick?) -> Unit,
  /** Takes the sent prompt at this index into the composer (null: prompts cannot be edited now) */
  val editPrompt: (Int) -> Unit,
  val goal: (GoalAction, String?) -> Unit,
  val sendQueued: (String) -> Unit,
  val editQueued: (String) -> Unit,
  val removeQueued: (String) -> Unit,
  /** A failure notice's remedy (null: the transcript offers none, as a subagent's) */
  val failureAction: ((cc.hotic.acpira.model.FailureAction) -> Unit)? = null,
  /** Stop on a background task's row, by task id (null: no Stop, as in a subagent's transcript) */
  val stopTask: ((String) -> Unit)? = null,
  /** Stop on a running command's row, by its id; offered under [LocalCanStopCommands] */
  val stopCommand: ((String) -> Unit)? = null,
)

val LocalChatHandlers = androidx.compose.runtime.compositionLocalOf<ChatHandlers?> { null }

/** The session on screen can stop a running command on its own (SessionView.canStopCommands); outside the handlers,
 *  which are made once per session while the capability arrives with the agent process */
val LocalCanStopCommands = androidx.compose.runtime.compositionLocalOf { false }

/**
 * The surfaces under the thread, top to bottom; [composer] is the chat's composer, handed the placeholder the dock
 * wants (revising a waiting plan) or null for its own
 */
@Composable
fun Dock(model: AppModel, id: String, session: SessionView, editing: cc.hotic.acpira.model.UserTurn?, composer: @Composable (WatchDraft?) -> Unit) {
  val watch = watchDraft(session)
  val question = remember(session.turns.lastOrNull()) { openQuestion(session) }
  val alertTurn = remember(session.turns.lastOrNull(), session.running, session.status) { shortStop(session) }
  // The ✕ keeps the transcript row and drops the card, for this many turns (the session's count: loading the earlier
  // part of a windowed view must not bring the card back)
  var dismissed by rememberSaveable(id) { mutableStateOf<Int?>(null) }
  val notice = noticeState(session, model.agents.firstOrNull { it.id == session.agent })
  // The composer's own top inset is the gap between the last card and its bar
  Column {
    Column(Modifier.padding(horizontal = Metrics.pad), verticalArrangement = Arrangement.spacedBy(Metrics.dockGap)) {
      if (watch == null && question != null) {
        androidx.compose.runtime.key(question.id) {
          QuestionCard(question) { answers, skipped -> model.answer(id, question.id, answers, skipped) }
        }
      }
      if (watch == null && alertTurn != null && dismissed != session.turnCount) {
        AlertCard(
          alertTurn,
          onDismiss = { dismissed = session.turnCount },
          onRetry = { model.retryTurn(id) },
          onContinue = { model.carryOn(id) },
          onCompact = if (session.commands.any { it.name == "compact" }) ({ model.compact(id) }) else null,
          onNewSession = { model.continueNew(id) },
        )
      }
      notice?.let { state ->
        SessionNoticeCard(state) { way ->
          when (way) {
            NoticeWay.Restart -> model.restart(id)
            NoticeWay.TakeOver -> model.takeOver(id)
            NoticeWay.NewSession -> model.continueNew(id)
            is NoticeWay.Login -> model.login(id, way.id)
          }
        }
      }
      // While a sent prompt is being rewritten, the same composer (so focus holds) edits it
      if (watch == null && editing != null) EditingBar(editing) { model.cancelEdit(id) }
    }
    // The composer pads itself to the screen's edges
    composer(watch)
  }
}

// Plan dock

/**
 * dockPlan: open entries stay docked across turns; a finished list stays only while its own turn still runs. A turn's
 * list is its `plan` block (updated in place, so always the turn's newest plan), else its last completed todo tool row:
 * the built-in agent and OpenCode report the list only through their todo tool
 */
fun dockPlan(turns: List<Turn>, running: Boolean): List<PlanEntry>? {
  for (i in turns.indices.reversed()) {
    val agent = turns[i] as? AgentTurn ?: continue
    val plan = agent.blocks.lastOrNull { it is PlanBlock }?.let { (it as PlanBlock).entries }
    val todos = agent.blocks.lastOrNull { it is ToolCallBlock && it.verbKey == "verb.todo" && it.status == ToolStatus.completed && it.todoEntries != null }
      ?.let { (it as ToolCallBlock).todoEntries }
    val entries = plan ?: todos ?: continue
    // A list written while planning is part of the plan: the dock waits until that turn's plan is built
    if (agent.blocks.any { it is PlanDocumentBlock && it.status != "approved" && it.status != "executing" }) return null
    if (entries.any { it.status != PlanStatus.completed }) return entries
    return if (running && i == turns.lastIndex && !agent.hasEnded) entries else null
  }
  return null
}

/** The plan card floating over the bottom of the thread, --dock-gap above the dock; the session goal heads it */
@Composable
fun PlanDock(session: SessionView, onGoal: (GoalAction) -> Unit) {
  val entries = remember(session.turns, session.running) { dockPlan(session.turns, session.running) }
  val goal = session.goal
  if (entries == null && goal == null) return
  Box(Modifier.padding(start = Metrics.pad, end = Metrics.pad, bottom = Metrics.dockGap)) {
    PlanCard(entries, session.running, goal, goal?.let { goalHeadActions(it, session.goalActions) }.orEmpty(), onGoal)
  }
}

/**
 * PlanBar's card: the to-do title (shimmering while the turn works) with the done count and a caret; folded it shows the
 * current entry only (or "all n done"), unfolded every entry, scrolling past seven rows. A session goal takes the head
 * row (GoalHead), so goal and to-dos share one card. Every row stays mounted: folding collapses the rows around the
 * current one, so the current entry never moves
 */
@Composable
private fun PlanCard(entries: List<PlanEntry>?, live: Boolean, goal: SessionGoal?, goalActions: List<GoalAction>, onGoal: (GoalAction) -> Unit) {
  var open by rememberSaveable { mutableStateOf(false) }
  val done = entries?.count { it.status == PlanStatus.completed } ?: 0
  val current = entries?.let { e -> e.indexOfFirst { it.status == PlanStatus.in_progress }.takeIf { it >= 0 } ?: e.indexOfFirst { it.status == PlanStatus.pending }.takeIf { it >= 0 } }
  // A single entry always shows itself, so there is nothing to fold: no summary, caret or toggle
  val foldable = (entries?.size ?: 0) > 1
  val toggle = { open = !open }
  DockCard(Modifier.testTag("plan.dock")) {
    Column(
      Modifier.padding(horizontal = Metrics.pad, vertical = Metrics.planPadY),
      verticalArrangement = Arrangement.spacedBy(Metrics.planSectionGap),
    ) {
      if (goal != null) {
        GoalHead(goal, goalActions, live, onGoal, onToggle = if (foldable) toggle else null) {
          if (entries != null) PlanCount(done, entries.size, foldable, open)
        }
      } else if (entries != null) {
        AcpRow(
          (if (foldable) Modifier.rowButton(open, toggle) else Modifier).testTag("plan.dock.head"),
          dense = true, icon = "listTodo",
          trailing = { PlanCount(done, entries.size, foldable, open) },
        ) { RowLabel(t("plan.todoTitle"), shimmer = live && current != null) }
      }
      if (entries != null) PlanList(entries, current, foldable, open)
    }
  }
}

/** Every entry, those away from the current one collapsed while folded; "all n done" in their place once all are */
@Composable
private fun PlanList(entries: List<PlanEntry>, current: Int?, foldable: Boolean, open: Boolean) {
  val motion = LocalMotion.current
  @Composable
  fun Fold(shown: Boolean, content: @Composable () -> Unit) {
    AnimatedVisibility(
      visible = shown,
      enter = if (motion) expandVertically(RowMotion.fold(), expandFrom = Alignment.Top) + fadeIn(RowMotion.fold()) else androidx.compose.animation.EnterTransition.None,
      exit = if (motion) shrinkVertically(RowMotion.fold(), shrinkTowards = Alignment.Top) + fadeOut(RowMotion.fold()) else androidx.compose.animation.ExitTransition.None,
    ) { content() }
  }
  Column(Modifier.heightIn(max = Metrics.planMax).then(if (open) Modifier.verticalScroll(rememberScrollState()) else Modifier)) {
    Fold(foldable && !open && current == null) {
      androidx.compose.runtime.CompositionLocalProvider(LocalRowDenseHeight provides with(androidx.compose.ui.platform.LocalDensity.current) { WebType.text2.lineHeight.toDp() }) {
        AcpRow(Modifier.padding(vertical = Metrics.planEntryPadY), dense = true, leadTop = true, lead = { PlanDot(PlanStatus.completed) }) {
          Text(t("plan.completed", "n" to entries.size), color = Palette.fg2)
        }
      }
    }
    entries.forEachIndexed { i, entry ->
      Fold(open || !foldable || i == current) { PlanEntries(listOf(entry)) }
    }
  }
}

/** The done count and the caret that folds the list */
@Composable
private fun PlanCount(done: Int, total: Int, foldable: Boolean, open: Boolean) {
  Text("$done/$total", maxLines = 1, softWrap = false)
  if (foldable) {
    val turn by animateFloatAsState(if (open) HALF_TURN else 0f, if (LocalMotion.current) RowMotion.fold() else snap(), label = "caret")
    Glyph("chevronDown", Palette.fg3, Metrics.icon, IconStroke.chevron, Modifier.rotate(turn))
  }
}

// Goal

/** The status glyph: the goal mark (accent while it runs), warn for blocked / limited, a check once met */
@Composable
fun GoalGlyph(status: GoalStatus, quiet: Boolean = false) {
  when (status) {
    GoalStatus.complete -> Glyph("circleCheck", Palette.ok)
    GoalStatus.blocked, GoalStatus.limited -> Glyph("triangleAlert", Palette.warn)
    else -> Glyph("goal", if (status == GoalStatus.active && !quiet) Palette.brand else Palette.fg3)
  }
}

/** A milestone (GoalViews.swift GoalRow): the event, the objective's first line as the target, the spend of a stretch */
@Composable
fun GoalMilestone(block: GoalBlock) {
  val detail = goalRowDetail(block)
  AcpRow(lead = { GoalGlyph(goalEventStatus(block.event), quiet = true) }, trailing = detail?.let { d -> { Text(d, maxLines = 1, softWrap = false) } }) {
    RowLabel(goalEventLabel(block.event))
    block.objective?.let(::firstLine)?.let { RowTarget(it) }
  }
}

/**
 * The head row of the floating card (GoalHead): the glyph, the status and the objective on one truncating line (one
 * shimmer while the goal runs a turn), the controls' menu, then the to-do count and caret when a list shares the card
 * (a tap on the row folds it). The elapsed time or rounds head the menu with the spend; without a menu they stay on
 * the line
 */
@Composable
private fun GoalHead(
  goal: SessionGoal,
  actions: List<GoalAction>,
  running: Boolean,
  onAction: (GoalAction) -> Unit,
  onToggle: (() -> Unit)?,
  trailing: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit,
) {
  val live = goal.status == GoalStatus.active && running
  val muted = goal.status == GoalStatus.paused || goal.status == GoalStatus.complete
  val objective = firstLine(goal.objective).orEmpty()
  val status = goalStatusLabel(goal.status)
  Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Metrics.s2), modifier = Modifier.testTag("goal.head")) {
    AcpRow(
      Modifier.weight(1f).then(if (onToggle != null) Modifier.rowButton(null, onToggle) else Modifier),
      dense = true,
      lead = { GoalGlyph(goal.status) },
      trailing = if (actions.isEmpty()) goalHeadMeta(goal)?.let { m -> { Text(m, maxLines = 1, softWrap = false) } } else null,
    ) {
      if (live) {
        Shimmer("$status  $objective", modifier = Modifier.weight(1f, fill = false).alignByBaseline())
      } else {
        val fg1 = Palette.fg1
        val tail = if (muted) Palette.fg3 else Palette.fg2
        Text(
          buildAnnotatedString {
            withStyle(SpanStyle(color = fg1)) { append(status) }
            append("  ")
            withStyle(SpanStyle(color = tail)) { append(objective) }
          },
          maxLines = 1, overflow = TextOverflow.Ellipsis, softWrap = false, modifier = Modifier.weight(1f, fill = false).alignByBaseline(),
        )
      }
    }
    if (actions.isNotEmpty()) GoalMenu(goal, actions, onAction)
    Row(horizontalArrangement = Arrangement.spacedBy(Metrics.s2), verticalAlignment = Alignment.CenterVertically) {
      androidx.compose.material3.ProvideTextStyle(WebType.text3.copy(color = Palette.fg3, fontFeatureSettings = TABULAR)) { trailing() }
    }
  }
}

/** The controls the agent advertised, under the full objective and the spend */
@Composable
private fun GoalMenu(goal: SessionGoal, actions: List<GoalAction>, onAction: (GoalAction) -> Unit) {
  var menu by remember { mutableStateOf(false) }
  Box {
    Box(
      Modifier.size(WebMetrics.ctlSm).clip(CircleShape).clickable { menu = true }.testTag("goal.menu"),
      contentAlignment = Alignment.Center,
    ) { Glyph("ellipsis", Palette.fg2) }
    AppMenu(expanded = menu, onDismiss = { menu = false }) {
      // The full objective, then the time or rounds and the spend on one line
      val spend = listOfNotNull(goalHeadMeta(goal), goalSpend(goal.tokensUsed, goal.tokenBudget))
      Column(Modifier.fillMaxWidth().padding(horizontal = Metrics.pad, vertical = Metrics.s2)) {
        Text(goal.objective, color = Palette.fg3, fontSize = Type.text3, lineHeight = Type.text3Line)
        if (spend.isNotEmpty()) Text(spend.joinToString(t("common.metaSep")), color = Palette.fg3, fontSize = Type.text3, lineHeight = Type.text3Line)
      }
      AppMenuGap()
      for (action in actions) {
        when (action) {
          GoalAction.pause -> AppMenuItem(t("goal.pause"), onClick = { menu = false; onAction(action) }, icon = { MenuGlyph("pause") })
          GoalAction.resume -> AppMenuItem(t("goal.resume"), onClick = { menu = false; onAction(action) }, icon = { MenuGlyph("play") })
          GoalAction.clear -> AppMenuItem(t("goal.clear"), onClick = { menu = false; onAction(action) }, danger = true, icon = { MenuGlyph("trash2", danger = true) })
          else -> {}
        }
      }
    }
  }
}

// Queue

/**
 * A queued prompt as the phone shows it (QueueBubble): the sent prompt's bubble, right-aligned after the running turn and
 * faint until it goes, so it reads as a message on its way rather than a control. A tap opens a menu: send now (or
 * steer, when the agent takes it mid-turn), edit and remove, under the line saying when it goes
 */
@Composable
fun QueueBubble(item: QueuedPrompt, steer: Boolean, onSend: () -> Unit, onEdit: () -> Unit, onRemove: () -> Unit) {
  val attachments = item.attachments.orEmpty()
  val hasAttachments = attachments.any { it !is cc.hotic.acpira.model.Attachment.Unknown }
  val shown = item.text.trim()
  val hasText = shown.isNotEmpty()
  if (!hasAttachments && !hasText) return
  var menu by remember { mutableStateOf(false) }
  val sending = item.sending == true
  Box(Modifier.fillMaxWidth().padding(start = Metrics.bubbleInset, end = Metrics.pad), contentAlignment = Alignment.CenterEnd) {
    Box {
      // The whole bubble is the menu's button, attachments included, so a prompt of attachments alone opens it too
      // (Dock.swift: the bubble is the Menu's label); a cover over it takes the taps its tiles would take
      Box(Modifier.alpha(QUEUED_BUBBLE)) {
        Column(
          Modifier
            .clip(RoundedCornerShape(Metrics.rBubble))
            .background(Palette.bubbleBg)
            .then(
              if (hasText) Modifier.padding(horizontal = Metrics.pad + Metrics.s1, vertical = Metrics.gap)
              else Modifier.padding(Metrics.s3),
            ),
          verticalArrangement = Arrangement.spacedBy(Metrics.s2),
        ) {
          if (hasAttachments) {
            androidx.compose.runtime.CompositionLocalProvider(LocalInMessageBubble provides true) {
              BubbleAttachments(attachments)
            }
          }
          if (hasText) {
            Text(shown, color = Palette.fgStrong, fontSize = Type.body, lineHeight = Type.bodyLine, maxLines = QUEUED_LINES, overflow = TextOverflow.Ellipsis)
          }
        }
        Box(
          Modifier.matchParentSize().clickable(enabled = !sending, interactionSource = remember { MutableInteractionSource() }, indication = null) { menu = true }
            .testTag("queue.bubble"),
        )
      }
      AppMenu(expanded = menu, onDismiss = { menu = false }) {
        Text(
          t(if (sending) "queue.sending" else "queue.title"), color = Palette.fg3, fontSize = Type.text3, lineHeight = Type.text3Line,
          modifier = Modifier.fillMaxWidth().padding(horizontal = Metrics.pad, vertical = Metrics.s1_5),
        )
        AppMenuItem(
          t(if (steer) "queue.steer" else "queue.sendNow"), onClick = { menu = false; onSend() },
          modifier = Modifier.testTag("queue.send"), icon = { MenuGlyph(if (steer) "merge" else "arrowUp") },
        )
        AppMenuItem(t("queue.edit"), onClick = { menu = false; onEdit() }, modifier = Modifier.testTag("queue.edit"), icon = { MenuGlyph("pencil") })
        AppMenuItem(t("queue.remove"), onClick = { menu = false; onRemove() }, danger = true, modifier = Modifier.testTag("queue.remove"), icon = { MenuGlyph("trash2", danger = true) })
      }
    }
  }
}

// Scroll to latest, starting

/**
 * Back to the latest message (ScrollToLatest): a small round drop on the composer's right edge, there while the thread is
 * more than half a screen above its end. Hidden while the thread follows a running turn
 */
@Composable
fun ScrollToLatest(shown: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
  val dur = if (LocalMotion.current) RowMotion.outcomeTime else 0
  AnimatedVisibility(
    visible = shown, modifier = modifier,
    enter = fadeIn(tween(dur)) + scaleIn(tween(dur), initialScale = SCROLL_DROP_FROM),
    exit = fadeOut(tween(dur)) + scaleOut(tween(dur), targetScale = SCROLL_DROP_FROM),
  ) {
    Surface(
      color = Palette.bg1, shape = CircleShape, shadowElevation = Metrics.barShadow,
      modifier = Modifier.size(Metrics.ctlSm).border(Metrics.hairline, Palette.line, CircleShape),
    ) {
      Box(Modifier.clickable(onClick = onClick).testTag("chat.latest"), contentAlignment = Alignment.Center) {
        Lucide("arrowDown", Palette.fg1, size = Metrics.icon, contentDescription = t("mobile.scrollToLatest"))
      }
    }
  }
}

/**
 * ConnectingNotice at phone width (StartingTitle): a pill in the bar's title slot while a session starts with no reply to
 * say it on, once the start has taken a moment, so a warm agent does not flash it. A held prompt makes the thread's view
 * running, and that reply's working row speaks instead (`heldStage`), so the words never show in two places
 */
@Composable
fun StartingTitle(active: Boolean, agentName: String, fallback: @Composable () -> Unit) {
  var late by remember { mutableStateOf(false) }
  LaunchedEffect(active) {
    late = false
    if (!active) return@LaunchedEffect
    delay(STARTING_DELAY_MS)
    late = true
  }
  val motion = LocalMotion.current
  AnimatedContent(
    targetState = active && late,
    contentAlignment = Alignment.CenterStart,
    transitionSpec = {
      if (motion) {
        val enter = fadeIn(tween(STARTING_TRANSITION_MS)) +
          scaleIn(tween(STARTING_TRANSITION_MS), initialScale = STARTING_SCALE_FROM)
        val exit = fadeOut(tween(STARTING_EXIT_MS)) +
          scaleOut(tween(STARTING_EXIT_MS), targetScale = STARTING_SCALE_FROM)
        (enter togetherWith exit).using(
          SizeTransform(clip = true) { _, _ -> tween(STARTING_SIZE_MS, easing = FastOutSlowInEasing) },
        )
      } else {
        (EnterTransition.None togetherWith ExitTransition.None).using(null)
      }
    },
    label = "startingTitle",
  ) { starting ->
    if (!starting) {
      fallback()
    } else {
      Row(
        Modifier.heightIn(min = Metrics.glassCtl).clip(CircleShape).background(Palette.chip).padding(horizontal = Metrics.pad)
          .testTag("chat.starting"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(Metrics.s2),
      ) {
        Orb()
        // Named for a reader: "Starting <agent>…"
        val spoken = t("notice.connecting", "agent" to agentName)
        Text(
          t("devices.starting"), color = Palette.popFg2, fontSize = Type.text3, fontWeight = FontWeight.Medium, maxLines = 1,
          modifier = Modifier.semantics { contentDescription = spoken },
        )
      }
    }
  }
}

/** Holds open state and anchor bounds for the chat bar's inline run-location icon and its glass overlay */
@Stable
class RunLocationPopupState {
  var open by mutableStateOf(false)
  var anchor by mutableStateOf<Rect?>(null)
}

/**
 * Quiet device icon placed directly beside the chat title: tapping toggles [RunLocationGlassOverlay] anchored to the
 * icon, naming the machine running the Acpira engine and any SSH split or paired-computer bridge
 */
@Composable
fun RunLocationIcon(location: RunLocation, state: RunLocationPopupState) {
  val spoken = location.spoken()
  Box(
    contentAlignment = Alignment.Center,
    modifier = Modifier
      .size(Metrics.ctlSm)
      .clip(CircleShape)
      .then(if (state.open) Modifier.background(Palette.active) else Modifier)
      .clickable { state.open = !state.open }
      .onGloballyPositioned { state.anchor = it.boundsInRoot() }
      .semantics { contentDescription = spoken }
      .testTag("chat.runLocation"),
  ) {
    Lucide(location.icon, if (state.open) Palette.fg1 else Palette.fg3, size = Metrics.icon)
  }
}

/**
 * In-window frosted liquid-glass popover anchored under [RunLocationIcon]. On Android 12+ (API 31+) it samples the live
 * blurred transcript recorded into [blurredBackdrop] with a slight saturation boost, layered with translucent top-lit
 * glass tint, directional specular rim highlight, and ambient shadow; older versions keep the translucent glass tint.
 */
@Composable
fun RunLocationGlassOverlay(
  state: RunLocationPopupState,
  location: RunLocation?,
  progress: Float,
  backdrop: GraphicsLayer,
  motion: Boolean,
  onTakeOverLocal: (() -> Unit)?,
) {
  if (location == null || progress <= GLASS_GONE) return
  val anchor = state.anchor ?: return
  BackHandler(enabled = state.open) { state.open = false }
  val density = LocalDensity.current
  val shape = RoundedCornerShape(Metrics.rMenu)
  val tintTop = Palette.glassTintTop
  val tintBottom = Palette.glassTintBottom
  val rimTop = Palette.glassRimTop
  val rimMid = Palette.glassRimMid
  val rimBottom = Palette.glassRimBottom
  val shadowColor = Palette.glassShadow
  val scrimColor = Palette.glassScrim
  val blurPx = with(density) { Metrics.glassBlur.toPx() } * progress.coerceIn(0f, 1f)
  var origin by remember { mutableStateOf(Offset.Zero) }
  var containerW by remember { mutableStateOf(0) }
  Box(
    Modifier
      .fillMaxSize()
      .onGloballyPositioned {
        origin = it.boundsInRoot().topLeft
        containerW = it.size.width
      }
      .drawBehind {
        if (progress > GLASS_GONE) {
          drawRect(scrimColor.copy(alpha = scrimColor.alpha * progress.coerceIn(0f, 1f)))
        }
      }
      .then(
        if (state.open) Modifier.pointerInput(state) {
          detectTapGestures { state.open = false }
        } else Modifier,
      ),
  ) {
    if (containerW <= 0) return@Box
    val padPx = with(density) { Metrics.pad.roundToPx() }
    val gapPx = with(density) { Metrics.s2.roundToPx() }
    val cardW = minOf(with(density) { Metrics.popLg.roundToPx() }, (containerW - padPx * 2).coerceAtLeast(1))
    val anchorCenterX = anchor.center.x - origin.x
    val anchorBottomY = anchor.bottom - origin.y
    val cardLeft = (anchorCenterX - cardW / 2f).roundToInt().coerceIn(padPx, (containerW - cardW - padPx).coerceAtLeast(padPx))
    val cardTop = (anchorBottomY + gapPx).roundToInt().coerceAtLeast(padPx)
    val pivotX = ((anchorCenterX - cardLeft) / cardW.toFloat()).coerceIn(GLASS_PIVOT_MIN, GLASS_PIVOT_MAX)
    val scale = GLASS_SCALE_FROM + (1f - GLASS_SCALE_FROM) * progress
    val alpha = progress.coerceIn(0f, 1f)
    val shadowPx = with(density) { Metrics.glassShadow.toPx() }
    val rimBrush = Brush.linearGradient(
      colorStops = arrayOf(0f to rimTop, 0.48f to rimMid, 1f to rimBottom),
    )
    val fillBrush = Brush.verticalGradient(listOf(tintTop, tintBottom))
    Box(
      Modifier
        .layout { measurable, _ ->
          val placeable = measurable.measure(Constraints(minWidth = cardW, maxWidth = cardW))
          layout(containerW, placeable.height) { placeable.place(cardLeft, cardTop) }
        }
        .graphicsLayer {
          transformOrigin = TransformOrigin(pivotX, 0f)
          scaleX = scale
          scaleY = scale
          this.alpha = alpha
          shadowElevation = shadowPx
          this.shape = shape
          clip = false
          ambientShadowColor = shadowColor
          spotShadowColor = shadowColor
        }
        .clip(shape),
    ) {
      // Blurred live backdrop clipped by the outer card shape; child stays unclipped so BlurEffect samples real neighbors
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        Box(
          Modifier
            .matchParentSize()
            .graphicsLayer {
              renderEffect = liquidGlassEffect(blurPx)
              clip = false
            }
            .drawBehind {
              translate(-cardLeft.toFloat(), -cardTop.toFloat()) { drawLayer(backdrop) }
            },
        )
      }
      Box(
        Modifier
          .matchParentSize()
          .background(fillBrush),
      )
      Column(
        Modifier
          .fillMaxWidth()
          .border(Metrics.glassRim, rimBrush, shape)
          // Consume taps inside the card so blank padding never dismisses it
          .pointerInput(Unit) { detectTapGestures { } }
          .padding(Metrics.pad)
          .testTag("chat.runLocation.card"),
        verticalArrangement = Arrangement.spacedBy(Metrics.s2),
      ) {
        Row(
          verticalAlignment = Alignment.CenterVertically,
          horizontalArrangement = Arrangement.spacedBy(Metrics.s2),
        ) {
          Lucide(location.icon, Palette.fg1, size = Metrics.icon)
          Text(
            location.engine(), color = Palette.fgStrong, fontSize = Type.text2, fontWeight = FontWeight.SemiBold,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
          )
        }
        Text(location.summary(), color = Palette.fg2, fontSize = Type.text3, lineHeight = Type.text3Line)
        location.viaLine()?.let { via ->
          Text(via, color = Palette.fg2, fontSize = Type.text3, lineHeight = Type.text3Line)
        }
        if (location.canTakeOverLocal && onTakeOverLocal != null) {
          CardButton(
            location.takeOverLabel(), primary = false,
            modifier = Modifier.padding(top = Metrics.s1).testTag("chat.runLocation.takeOver"),
            onClick = { state.open = false; onTakeOverLocal() },
            lead = { Lucide(location.viaIcon, Palette.fg1, size = Metrics.icon) },
          )
        }
      }
    }
  }
}

/** Builds the Android 12+ chained blur + saturation render effect used behind liquid-glass cards */
fun liquidGlassEffect(blurPx: Float): androidx.compose.ui.graphics.RenderEffect? {
  if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S || blurPx <= GLASS_BLUR_MIN) return null
  val blur = AndroidRenderEffect.createBlurEffect(blurPx, blurPx, Shader.TileMode.CLAMP)
  val matrix = ColorMatrix().apply { setSaturation(GLASS_SATURATION) }
  val vibrant = AndroidRenderEffect.createColorFilterEffect(ColorMatrixColorFilter(matrix))
  return AndroidRenderEffect.createChainEffect(vibrant, blur).asComposeRenderEffect()
}

private const val GLASS_GONE = 0.001f
private const val GLASS_BLUR_MIN = 0.5f
private const val GLASS_SCALE_FROM = 0.88f
private const val GLASS_PIVOT_MIN = 0.15f
private const val GLASS_PIVOT_MAX = 0.85f
private const val GLASS_SATURATION = 1.35f
private const val HALF_TURN = 180f
private const val QUEUED_LINES = 3
private const val STARTING_DELAY_MS = 400L
private const val STARTING_TRANSITION_MS = 280
private const val STARTING_EXIT_MS = 180
private const val STARTING_SIZE_MS = 380
private const val STARTING_SCALE_FROM = 0.94f
private const val SCROLL_DROP_FROM = 0.6f
