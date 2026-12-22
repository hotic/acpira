package cc.hotic.acpira.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.FloatingActionButtonDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import cc.hotic.acpira.design.LocalMotion
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.footFade
import cc.hotic.acpira.design.glassCtl
import cc.hotic.acpira.design.glassRimMid
import cc.hotic.acpira.design.glassTintBottom
import cc.hotic.acpira.design.glassTintTop
import cc.hotic.acpira.design.readableWidth
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.SessionFindOptions
import cc.hotic.acpira.store.AppModel
import cc.hotic.acpira.store.Screen

private const val STAGGER_MS = 40
private const val HALF_TURN = 180f

/** apps/ios SessionFindBar.swift. The field stays mounted when the keyboard or the options move. */
@Composable
internal fun SessionFindBar(model: AppModel, sidebar: Boolean) {
  val lists = model.lists
  var presented by remember(model.computer) { mutableStateOf(lists.query.isNotEmpty() || lists.filters != SessionFindOptions()) }
  val focus = LocalFocusManager.current
  val field = remember { FocusRequester() }
  val close = {
    focus.clearFocus()
    lists.query = ""
    lists.filters = SessionFindOptions()
    presented = false
  }
  BackHandler(presented && (!sidebar || model.path.isEmpty()), close)
  val base = if (presented || sidebar) Modifier.background(Palette.bg0) else Modifier.background(footFade())
  val bar = if (sidebar) base else base.readableWidth().navigationBarsPadding().imePadding()
  Column(bar.fillMaxWidth()) {
    if (presented && !sidebar) FindChoices(model, sidebar)
    val pieces = if (sidebar) Modifier else Modifier.handoffList(empty = !presented)
    Row(
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(Metrics.gap),
      modifier = pieces.padding(horizontal = Metrics.pad).padding(top = if (sidebar) Metrics.s0 else Metrics.s2, bottom = Metrics.s2),
    ) {
      val capsule = if (sidebar) Modifier else Modifier.handoffPiece(HandoffPart.Search)
      val face = if (sidebar) Modifier else Modifier.handoffFace(HandoffPart.Search)
      Surface(
        color = Palette.bg1, shape = CircleShape, shadowElevation = Metrics.barShadow,
        modifier = Modifier.weight(1f).height(Metrics.barCtl).then(capsule),
      ) {
        Row(face.padding(horizontal = Metrics.pad), Arrangement.spacedBy(Metrics.s3), Alignment.CenterVertically) {
          Lucide("search", Palette.fg1, Modifier.clip(CircleShape).clickable { field.requestFocus() }, size = Metrics.iconCtl)
          BasicTextField(
            value = lists.query, onValueChange = { lists.query = it }, singleLine = true,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search, autoCorrectEnabled = false),
            textStyle = TextStyle(color = Palette.fg1, fontSize = Type.text1),
            cursorBrush = SolidColor(Palette.fg1),
            modifier = Modifier.weight(1f).height(Metrics.barCtl).focusRequester(field)
              .onFocusChanged { if (it.isFocused) presented = true }.testTag("list.search"),
            decorationBox = { inner ->
              Box(contentAlignment = Alignment.CenterStart) {
                if (lists.query.isEmpty()) Text(t("session.find.placeholder"), color = Palette.fg3, fontSize = Type.text1,
                  maxLines = 1, overflow = TextOverflow.Ellipsis)
                inner()
              }
            },
          )
          if (lists.query.isNotEmpty()) {
            Box(Modifier.size(Metrics.lead).clip(CircleShape).clickable { lists.query = "" }.testTag("list.search.clear"),
              contentAlignment = Alignment.Center) {
              Lucide("x", Palette.fg3, size = Metrics.icon, contentDescription = t("panel.clear"))
            }
          }
        }
      }
      if (!sidebar || presented) {
        FloatingActionButton(
          onClick = { if (presented) close() else model.open(Screen.New(cwd = lists.projects.firstOrNull())) },
          containerColor = Palette.bg1, contentColor = Palette.fg1, shape = CircleShape,
          elevation = FloatingActionButtonDefaults.elevation(defaultElevation = Metrics.barShadow),
          modifier = Modifier.size(Metrics.barCtl).handoffPiece(HandoffPart.New).testTag(if (presented) "list.search.cancel" else "list.new"),
        ) {
          Lucide(if (presented) "x" else "squarePen", Palette.fg1, Modifier.handoffFace(HandoffPart.New), size = Metrics.iconCtl,
            contentDescription = t(if (presented) "mobile.cancel" else "session.new"))
        }
      }
    }
    if (presented && sidebar) FindChoices(model, sidebar)
  }
}

private enum class Group(val id: String) {
  Scope("scope"), Content("content"), Agent("agent"), Match("match"), Case("case"), Word("word"), Regex("regex");

  fun selected(f: SessionFindOptions): String? = when (this) {
    Scope -> f.folders?.firstOrNull()
    Content -> f.source
    Agent -> f.agent
    Match -> null
    Case -> id.takeIf { f.matchCase == true }
    Word -> id.takeIf { f.wholeWord == true }
    Regex -> id.takeIf { f.regex == true }
  }

  fun choose(model: AppModel, value: String?) {
    val f = model.lists.request.find
    model.lists.filters = when (this) {
      Scope -> f.copy(folders = value?.let(model.lists::projectFolders))
      Content -> f.copy(source = value)
      Agent -> f.copy(agent = value)
      Match -> f
      Case -> f.copy(matchCase = value?.let { true })
      Word -> f.copy(wholeWord = value?.let { true })
      Regex -> f.copy(regex = value?.let { true })
    }
  }

  fun label(model: AppModel, value: String?): String = when {
    value == null -> t("session.find.$id")
    value.isEmpty() -> t("common.all")
    this == Scope -> model.lists.projectTitle(value)
    this == Agent -> model.agent(value).name
    value == "reply" -> t("context.node.reply")
    else -> t("session.find.$value")
  }

  fun choices(model: AppModel): List<String> = when (this) {
    Scope -> listOf("") + model.lists.projects
    Content -> listOf("", "user", "reply", "tool")
    Agent -> listOf("") + model.sortedSummaries.map { it.agent }.distinct()
    Match -> if (model.live) listOf("case", "word", "regex") else listOf("case", "word")
    else -> emptyList()
  }
}

// The padded hit target handles taps. Center the ripple in the visible capsule's own coordinates.
private fun Modifier.findFeedback(source: MutableInteractionSource) =
  clip(CircleShape).indication(source, ripple(bounded = false))

@Composable
private fun FindChoices(model: AppModel, sidebar: Boolean) {
  val advanced = model.lists.advanced
  val filters = model.lists.request.find
  var expanded by remember(advanced) { mutableStateOf<Group?>(null) }
  val motion = LocalMotion.current
  val groups = Group.entries.filter { group ->
    group == Group.Scope || group == Group.Agent ||
      (advanced && (group == Group.Content || group == Group.Match || group.selected(filters) != null))
  }
  val scroll = rememberScrollState()
  LaunchedEffect(scroll.maxValue) {
    if (scroll.maxValue != Int.MAX_VALUE && scroll.maxValue > 0) {
      if (motion) scroll.animateScrollTo(scroll.maxValue) else scroll.scrollTo(scroll.maxValue)
    }
  }
  val glass = Brush.verticalGradient(listOf(Palette.glassTintTop, Palette.glassTintBottom))
  val rim = Brush.verticalGradient(listOf(Palette.glassRimMid, Palette.line))
  val surface = Modifier.background(Palette.bg1, CircleShape).background(glass, CircleShape).border(Metrics.hairline, rim, CircleShape)
  val strip = @Composable {
    Row(Modifier.horizontalScroll(scroll).padding(horizontal = Metrics.s2), Arrangement.spacedBy(Metrics.s2)) {
      groups.forEachIndexed { i, group ->
        key(group) {
          val value = group.selected(filters)
          val title = group.label(model, value)
          val description = if (value != null) t("session.find.remove", "name" to title) else title
          val open = expanded == group
          val reveal = remember(motion) { Animatable(if (motion) 0f else 1f) }
          LaunchedEffect(reveal) {
            if (motion) reveal.animateTo(1f, tween(MOTION_EASE_MS, if (group <= Group.Match) i * STAGGER_MS else 0))
          }
          val duration = if (motion) MOTION_EASE_MS else 0
          val tint by animateColorAsState(if (open || value != null) Palette.active else Color.Transparent, tween(duration), label = "findTint")
          val turn by animateFloatAsState(if (open == sidebar) HALF_TURN else 0f, tween(duration), label = "findChevron")
          val source = remember { MutableInteractionSource() }
          Box(Modifier.height(Metrics.glassCtl).testTag("list.find.${group.id}").semantics {
            contentDescription = description
            selected = value != null || open
          }.clickable(source, indication = null) {
            if (value != null) group.choose(model, null) else expanded = if (open) null else group
          }, contentAlignment = Alignment.Center) {
            Row(Modifier.graphicsLayer {
              scaleX = reveal.value
              scaleY = reveal.value
              alpha = reveal.value
            }.then(surface).background(tint, CircleShape).findFeedback(source)
              .animateContentSize(tween(duration)).height(Metrics.ctlSm)
              .padding(horizontal = if (groups.size > 4) Metrics.s2 else Metrics.gooPadX),
              Arrangement.spacedBy(Metrics.s1), Alignment.CenterVertically) {
              Text(title, Modifier.widthIn(max = Metrics.gooPanelW), color = Palette.fg1, fontSize = Type.text3,
                maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
              Lucide(if (value == null) "chevronDown" else "x", Palette.fg2,
                Modifier.rotate(if (value == null) turn else 0f), size = Metrics.chevron)
            }
          }
        }
      }
    }
  }
  val duration = if (motion) MOTION_EASE_MS else 0
  val edge = if (sidebar) Alignment.Top else Alignment.Bottom
  Column(Modifier.fillMaxWidth().background(Palette.bg0)) {
    if (sidebar) strip()
    // Keep the choices mounted while their exit animation runs.
    var previous by remember { mutableStateOf(Group.Scope) }
    SideEffect { expanded?.let { previous = it } }
    AnimatedVisibility(expanded != null,
      enter = expandVertically(tween(duration), expandFrom = edge) + fadeIn(tween(duration)),
      exit = shrinkVertically(tween(duration), shrinkTowards = edge) + fadeOut(tween(duration))) {
      val group = expanded ?: previous
      val start = when (group) {
        Group.Scope -> Alignment.CenterStart
        Group.Match -> Alignment.CenterEnd
        else -> Alignment.Center
      }
      Box(Modifier.fillMaxWidth().padding(horizontal = Metrics.s2, vertical = Metrics.s1), contentAlignment = start) {
        key(group) {
          Row(Modifier.clip(CircleShape).then(surface).horizontalScroll(rememberScrollState())
            .padding(horizontal = Metrics.s2), horizontalArrangement = Arrangement.spacedBy(Metrics.s1)) {
            group.choices(model).forEach { id ->
              val option = if (group == Group.Match) Group.entries.first { it.id == id } else group
              val on = option.selected(filters).orEmpty() == id
              val fill by animateColorAsState(if (on) Palette.active else Color.Transparent, tween(duration), label = "findSelection")
              val source = remember { MutableInteractionSource() }
              Box(Modifier.height(Metrics.glassCtl).widthIn(min = Metrics.glassCtl).clickable(source, indication = null) {
                option.choose(model, id.takeUnless { on || it.isEmpty() })
                if (group != Group.Match) expanded = null
              }.semantics { selected = on }.testTag("list.find.option.${id.ifEmpty { "all" }}"), contentAlignment = Alignment.Center) {
                Box(Modifier.height(Metrics.rowDense).background(fill, CircleShape).findFeedback(source).padding(horizontal = Metrics.s3),
                  contentAlignment = Alignment.Center) {
                  Text(group.label(model, id), color = if (on) Palette.fgStrong else Palette.fg2, fontSize = Type.text3, maxLines = 1)
                }
              }
            }
          }
        }
      }
    }
    if (!sidebar) strip()
  }
}
