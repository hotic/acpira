package cc.hotic.acpira.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.VendorMark
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.hasLiveBranchRoot
import cc.hotic.acpira.logic.isUnread
import cc.hotic.acpira.logic.lastForkableTurn
import cc.hotic.acpira.logic.resolveRunLocation
import cc.hotic.acpira.model.ExportFormat
import cc.hotic.acpira.model.SessionSection
import cc.hotic.acpira.store.AppModel
import cc.hotic.acpira.store.Screen
import cc.hotic.acpira.store.SessionCopy
import cc.hotic.acpira.store.SuggestedTitle
import cc.hotic.acpira.store.takeOverLocal
import kotlinx.coroutines.launch

// The session's "…" menu (apps/ios Design/NativeChrome.swift NativeSessionMenu, its actions Chat/ChatScreen.swift
// HeaderActions): the account and the session's changes, pin, unread and rename, copy / move / export in submenus, the
// chat's own pages, archive and delete. A list row's long press shows it too, without the chat's own entries (the
// desktop's row menu) and without delete, which the row's swipe offers. Submenus replace the level they came from, with
// their head as the way back (ui/Menu.kt).

/** The chat's own entries of its "…" menu; null ones are left out (a list row passes none) */
class ChatEntries(
  val account: (() -> Unit)? = null,
  /** The files the session changed (panel.changes) */
  val changes: (() -> Unit)? = null,
  /** The session's subagent graph, [subagentCounts] its subtitle; null while the session has no subagents */
  val subagents: (() -> Unit)? = null,
  val subagentCounts: String = "",
  /** The project's terminal page */
  val terminal: (() -> Unit)? = null,
  val settings: (() -> Unit)? = null,
)

/**
 * Session [id]'s menu. [onRename] and [onAddFolder] raise the page's own dialogs (the title, a folder to move into);
 * [onArchived] runs after an archive or restore (the chat leaves for the list); [onDelete] null: no delete (a list row's
 * swipe deletes); [chat] the chat's own entries
 */
@Composable
fun SessionMenu(
  model: AppModel,
  id: String,
  expanded: Boolean,
  onDismiss: () -> Unit,
  onRename: () -> Unit,
  onAddFolder: () -> Unit,
  onArchived: (Boolean) -> Unit = {},
  onDelete: (() -> Unit)? = null,
  chat: ChatEntries? = null,
) {
  // null: the top level; else a submenu (COPY, EXPORT, MOVE, or FOLDERS + a host alias, "" this computer's folders)
  var level by remember { mutableStateOf<String?>(null) }
  val close = { onDismiss(); level = null }
  AppMenu(expanded = expanded, onDismiss = close, modifier = Modifier.heightIn(max = Metrics.menuRow * MENU_ROWS)) {
    // Read once the menu is out, so a list's rows do not follow every session's changes for a menu that is shut
    val lists = model.lists
    val summary = model.summary(id)
    val view = model.views[id]
    val cwd = view?.cwd ?: summary?.cwd.orEmpty()
    val projectCwd = lists.projectOf(cwd)
    val pinned = summary?.pinned == true
    val unread = summary?.let(::isUnread) == true
    val archived = summary?.archived == true
    val inChat = model.isChat(cwd)
    val projects = lists.projects
    val sessionAgent = view?.agent ?: summary?.agent.orEmpty()
    val pairing = LocalPairing.current
    val connectedComputer = pairing?.let { p -> model.computer?.let { cid -> p.computers.firstOrNull { it.id == cid } } ?: p.selected }
    val remoteRun = view?.remoteAuth != null || (view == null && summary?.remoteRun == true)
    val takeOverLocation = if (remoteRun) {
      resolveRunLocation(
        cwd = cwd, remoteRun = true, agent = sessionAgent, agents = model.agents,
        computerName = connectedComputer?.name,
        computerIconName = connectedComputer?.let { computerIcon(it.model) },
        localPhone = model.localEngine,
      )?.takeIf { it.canTakeOverLocal }
    } else null
    val forkAgents = model.forkTargets(sessionAgent)
    val supportsForkBranch = model.supportsForkBranch
    val inBranch = hasLiveBranchRoot(summary, model.summaries, lists::projectOf)
    val canDetach = model.supportsDetachBranch && (inBranch || summary?.sideChatOf != null)
    val pickForkKind = supportsForkBranch && !inBranch
    val directForkBranch = supportsForkBranch && inBranch
    val canFork = forkAgents.isNotEmpty() && if (chat != null) {
      val hasTurn = view != null && lastForkableTurn(view) != null
      hasTurn || (view?.earlier != null && model.supportsForkLatest)
    } else {
      model.canForkSession(id)
    }
    // Reset stale fork submenu levels if agent targets disappear or feature capability changes while the menu is open
    val activeLevel = when (level) {
      FORK -> if (canFork && (pickForkKind || forkAgents.size > 1)) FORK else null
      FORK_BRANCH, FORK_SIBLING -> if (canFork && pickForkKind && forkAgents.size > 1) level else null
      else -> level
    }
    val pick = { action: () -> Unit -> close(); action() }
    when (val at = activeLevel) {
      null -> {
        if (chat?.account != null || chat?.changes != null) {
          chat.account?.let { AppMenuItem(t("common.account"), onClick = { pick(it) }, icon = { MenuGlyph("userRound") }) }
          chat.changes?.let { AppMenuItem(t("panel.changes"), onClick = { pick(it) }, icon = { MenuGlyph("filePen") }) }
          AppMenuGap()
        }
        AppMenuItem(
          t(if (pinned) "common.unpin" else "common.pin"), onClick = { pick { lists.pin(id) } },
          icon = { MenuGlyph(if (pinned) "pinOff" else "pin") }, modifier = Modifier.testTag("menu.pin"),
        )
        AppMenuItem(
          t(if (unread) "session.markRead" else "session.markUnread"), onClick = { pick { lists.setUnread(id, !unread) } },
          icon = { MenuGlyph(if (unread) "mailCheck" else "mail") }, modifier = Modifier.testTag("menu.unread"),
        )
        AppMenuItem(t("common.rename"), onClick = { pick(onRename) }, icon = { MenuGlyph("pencil") }, modifier = Modifier.testTag("menu.rename"))
        if (canFork) {
          if (pickForkKind || forkAgents.size > 1) {
            AppMenuItem(t("session.fork"), onClick = { level = FORK }, icon = { MenuGlyph("chevronRight") }, modifier = Modifier.testTag("menu.fork"))
          } else {
            val only = forkAgents.firstOrNull()
            if (only != null) {
              AppMenuItem(
                t("session.fork"),
                subtitle = if (only.available == false) t("agent.notInstalled") else null,
                onClick = { pick { model.fork(id, agent = only.id, branch = directForkBranch, fromList = chat == null) } },
                enabled = only.available != false,
                icon = { MenuGlyph("gitBranch") },
                modifier = Modifier.testTag("menu.fork"),
              )
            }
          }
        }
        if (canDetach) {
          AppMenuItem(
            t("session.detachBranch"),
            onClick = { pick { lists.detachBranch(id) } },
            icon = { MenuGlyph("branchDetach") },
            modifier = Modifier.testTag("menu.detachBranch"),
          )
        }
        AppMenuItem(t("session.copy"), onClick = { level = COPY }, icon = { MenuGlyph("chevronRight") }, modifier = Modifier.testTag("menu.copy"))
        AppMenuItem(t("session.moveToProject"), onClick = { level = MOVE }, icon = { MenuGlyph("chevronRight") }, modifier = Modifier.testTag("menu.move"))
        // Keep local takeover below project moves so opening the menu does not trigger an accidental handover
        takeOverLocation?.let { loc ->
          AppMenuItem(
            loc.takeOverLabel(), onClick = { pick { model.takeOverLocal(id) } },
            icon = { MenuGlyph(loc.viaIcon) }, modifier = Modifier.testTag("menu.takeOverLocal"),
          )
        }
        AppMenuItem(t("session.export"), onClick = { level = EXPORT }, icon = { MenuGlyph("chevronRight") }, modifier = Modifier.testTag("menu.export"))
        if (chat?.subagents != null || chat?.terminal != null || chat?.settings != null) {
          AppMenuGap()
          chat.subagents?.let {
            AppMenuItem(t("subagents.graph"), subtitle = chat.subagentCounts.ifEmpty { null }, onClick = { pick(it) }, icon = { MenuGlyph("workflow") })
          }
          chat.terminal?.let { AppMenuItem(t("panel.terminal"), onClick = { pick(it) }, icon = { MenuGlyph("squareTerminal") }) }
          chat.settings?.let { AppMenuItem(t("session.settings"), onClick = { pick(it) }, icon = { MenuGlyph("settings") }) }
        }
        // Archive keeps the session, delete is the one with no way back; a list row leaves delete to its swipe
        AppMenuGap()
        AppMenuItem(
          t(if (archived) "session.unarchive" else "session.archive"),
          onClick = { pick { lists.setArchived(id, !archived); onArchived(!archived) } },
          icon = { MenuGlyph(if (archived) "archiveRestore" else "archive") }, modifier = Modifier.testTag("menu.archive"),
        )
        onDelete?.let {
          AppMenuItem(
            t("session.deleteForever"), onClick = { pick(it) }, danger = true,
            icon = { MenuGlyph("trash2", danger = true) }, modifier = Modifier.testTag("menu.delete"),
          )
        }
      }
      FORK -> {
        AppMenuBack(t("session.fork"), onClick = { level = null })
        AppMenuGap()
        if (pickForkKind) {
          val kindItem: @Composable (Boolean, String, String) -> Unit = { branch, label, targetLevel ->
            if (forkAgents.size > 1) {
              AppMenuItem(label, onClick = { level = targetLevel }, icon = { MenuGlyph("chevronRight") }, modifier = Modifier.testTag("menu.fork.$targetLevel"))
            } else {
              val only = forkAgents.firstOrNull()
              AppMenuItem(
                label,
                subtitle = if (only?.available == false) t("agent.notInstalled") else null,
                onClick = { if (only != null) pick { model.fork(id, agent = only.id, branch = branch, fromList = chat == null) } },
                enabled = only != null && only.available != false,
                icon = { MenuGlyph("gitBranch") },
                modifier = Modifier.testTag("menu.fork.$targetLevel"),
              )
            }
          }
          kindItem(true, t("session.fork.branch"), FORK_BRANCH)
          kindItem(false, t("session.fork.sibling"), FORK_SIBLING)
        } else {
          for (target in forkAgents) {
            AppMenuItem(
              target.name,
              subtitle = if (target.available == false) t("agent.notInstalled") else null,
              onClick = { pick { model.fork(id, agent = target.id, branch = directForkBranch, fromList = chat == null) } },
              enabled = target.available != false,
              icon = { VendorMark(target.id, target.name, if (target.available == false) Palette.fg3 else Palette.fg2, size = Metrics.iconCtl, fit = true) },
              modifier = Modifier.testTag("menu.fork.${target.id}"),
            )
          }
        }
      }
      FORK_BRANCH, FORK_SIBLING -> {
        val branch = level == FORK_BRANCH
        AppMenuBack(t(if (branch) "session.fork.branch" else "session.fork.sibling"), onClick = { level = FORK })
        AppMenuGap()
        for (target in forkAgents) {
          AppMenuItem(
            target.name,
            subtitle = if (target.available == false) t("agent.notInstalled") else null,
            onClick = { pick { model.fork(id, agent = target.id, branch = branch, fromList = chat == null) } },
            enabled = target.available != false,
            icon = { VendorMark(target.id, target.name, if (target.available == false) Palette.fg3 else Palette.fg2, size = Metrics.iconCtl, fit = true) },
            modifier = Modifier.testTag("menu.fork.${target.id}"),
          )
        }
      }
      COPY -> {
        AppMenuBack(t("session.copy"), onClick = { level = null })
        AppMenuGap()
        AppMenuItem(t("session.copy.link"), onClick = { pick { lists.copy(id, SessionCopy.link) } }, icon = { MenuGlyph("link") }, modifier = Modifier.testTag("menu.copy.link"))
        AppMenuItem(t("session.copy.markdown"), onClick = { pick { lists.copy(id, SessionCopy.markdown) } }, icon = { MenuGlyph("fileText") }, modifier = Modifier.testTag("menu.copy.markdown"))
        if (cwd.isNotEmpty()) {
          AppMenuItem(t("session.copy.cwd"), onClick = { pick { lists.copy(id, SessionCopy.cwd) } }, icon = { MenuGlyph("folder") }, modifier = Modifier.testTag("menu.copy.cwd"))
        }
      }
      EXPORT -> {
        AppMenuBack(t("session.export"), onClick = { level = null })
        AppMenuGap()
        AppMenuItem(t("session.export.markdown"), onClick = { pick { lists.export(id, ExportFormat.markdown) } }, icon = { MenuGlyph("fileText") }, modifier = Modifier.testTag("menu.export.markdown"))
        // Built from the view the phone holds, which a list row's session may not have, or only from its tail on
        if (lists.holdsWhole(id)) {
          AppMenuItem(t("session.export.json"), onClick = { pick { lists.export(id, ExportFormat.json) } }, icon = { MenuGlyph("braces") }, modifier = Modifier.testTag("menu.export.json"))
        }
        // Only what was said, prompts and replies without tools or thinking
        AppMenuItem(t("session.export.text"), onClick = { pick { lists.export(id, ExportFormat.text) } }, icon = { MenuGlyph("textAlignStart") }, modifier = Modifier.testTag("menu.export.text"))
      }
      MOVE -> {
        // Custom sections first, then remaining folders on this computer and each SSH host, then a folder typed in
        val grouped = groupedPlaces(projectCwd, projects, lists.sections, inChat)
        AppMenuBack(t("session.moveToProject"), onClick = { level = null })
        AppMenuGap()
        for ((sec, _) in grouped.sections) {
          AppMenuItem(
            sec.name.ifEmpty { t("session.section.untitled") },
            onClick = { level = SECTION_FOLDERS + sec.id },
            icon = { MenuGlyph("chevronRight") },
            modifier = Modifier.testTag("menu.move.section:${sec.id}"),
          )
        }
        if (grouped.sections.isNotEmpty() && (grouped.local.isNotEmpty() || grouped.hosts.isNotEmpty())) AppMenuGap()
        if (grouped.local.isNotEmpty()) {
          AppMenuItem(t("mobile.projects.local"), onClick = { level = FOLDERS + LOCAL }, icon = { MenuGlyph("chevronRight") }, modifier = Modifier.testTag("menu.move.local"))
        }
        for (h in grouped.hosts.keys) {
          AppMenuItem(h, subtitle = t("mobile.projects.remote"), onClick = { level = FOLDERS + h }, icon = { MenuGlyph("chevronRight") })
        }
        if (grouped.sections.isNotEmpty() || grouped.local.isNotEmpty() || grouped.hosts.isNotEmpty()) AppMenuGap()
        AppMenuItem(t("mobile.projects.add"), onClick = { pick(onAddFolder) }, icon = { MenuGlyph("folderPlus") }, modifier = Modifier.testTag("menu.move.add"))
      }
      else -> {
        val grouped = groupedPlaces(projectCwd, projects, lists.sections, inChat)
        if (at.startsWith(SECTION_FOLDERS)) {
          val secId = at.removePrefix(SECTION_FOLDERS)
          val run = grouped.sections.firstOrNull { it.first.id == secId }
          AppMenuBack(run?.first?.name?.ifEmpty { t("session.section.untitled") }.orEmpty(), onClick = { level = MOVE })
          AppMenuGap()
          for (p in run?.second.orEmpty()) {
            val alias = remoteAlias(p)
            val sub = folderSubtitle(p).let { if (alias != null) "$alias · $it" else it }
            AppMenuItem(
              lists.projectTitle(p), subtitle = sub, checked = !inChat && p == projectCwd,
              onClick = { pick { if (p != projectCwd) lists.move(id, p) } },
              icon = { MenuGlyph(if (alias == null) "folder" else "globe") }, modifier = Modifier.testTag("menu.move.to:$p"),
            )
          }
        } else {
          // One machine's folders; the session's own is ticked, so picking it moves nothing
          val host = at.removePrefix(FOLDERS)
          val folders = if (host == LOCAL) grouped.local else grouped.hosts[host].orEmpty()
          AppMenuBack(if (host == LOCAL) t("mobile.projects.local") else host, onClick = { level = MOVE })
          AppMenuGap()
          for (p in folders) {
            AppMenuItem(
              lists.projectTitle(p), subtitle = folderSubtitle(p), checked = !inChat && p == projectCwd,
              onClick = { pick { if (p != projectCwd) lists.move(id, p) } },
              icon = { MenuGlyph(if (host == LOCAL) "folder" else "globe") }, modifier = Modifier.testTag("menu.move.to:$p"),
            )
          }
        }
      }
    }
  }
}

private class GroupedPlaces(
  val sections: List<Pair<SessionSection, List<String>>>,
  val local: List<String>,
  val hosts: Map<String, List<String>>,
)

/**
 * The folders a session can move to (NativeProjectMenu.grouped): its own first unless it is a chat, then the known
 * projects; custom sections first, then remaining folders on this computer and each SSH host by alias
 */
private fun groupedPlaces(cwd: String, projects: List<String>, sections: List<SessionSection>, chat: Boolean): GroupedPlaces {
  val folders = ((if (chat) emptyList() else listOf(cwd)) + projects).filter { it.isNotEmpty() }.distinct()
  val known = folders.toSet()
  val filed = HashSet<String>()
  val sectionRuns = sections.mapNotNull { sec ->
    val items = sec.projects.filter { it in known && filed.add(it) }
    if (items.isEmpty()) null else sec to items
  }
  val rest = folders.filter { it !in filed }
  val local = rest.filter { remoteAlias(it) == null }
  val hosts = LinkedHashMap<String, MutableList<String>>()
  for (f in rest) remoteAlias(f)?.let { hosts.getOrPut(it) { mutableListOf() } += f }
  return GroupedPlaces(sectionRuns, local, hosts)
}

/** `ssh://<alias>/<path>`'s alias (apps/ios RemoteFolder.parse); null for a local folder */
internal fun remoteAlias(folder: String): String? {
  if (!folder.startsWith(SSH)) return null
  val rest = folder.removePrefix(SSH)
  val slash = rest.indexOf('/')
  return if (slash > 0) rest.substring(0, slash) else null
}

/** The folder's parent as a short subtitle (NativeProjectMenu.subtitle): its last two parts, `…/` before more */
private fun folderSubtitle(folder: String): String {
  val path = remoteAlias(folder)?.let { folder.removePrefix(SSH + it) } ?: folder
  val parts = path.trimEnd('/', '\\').split('/', '\\').filter { it.isNotEmpty() }.dropLast(1)
  if (parts.isEmpty()) return if (path.startsWith("/")) "/" else "."
  val tail = parts.takeLast(2).joinToString("/")
  return if (parts.size > 2) "…/$tail" else (if (path.startsWith("/")) "/" else "") + tail
}

/** The session's title, typed anew (apps/ios the list's and the chat's rename alert) */
@Composable
fun RenameDialog(initial: String, onDismiss: () -> Unit, onSuggest: (suspend () -> SuggestedTitle)? = null, onSave: (String) -> Unit) {
  var title by remember { mutableStateOf(initial) }
  var generating by remember { mutableStateOf(false) }
  var failure by remember { mutableStateOf<String?>(null) }
  val scope = rememberCoroutineScope()
  val canSave = title.isNotBlank() && !generating
  val save = { if (canSave) { onSave(title); onDismiss() } }
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(t("common.rename")) },
    text = {
      // A dialog is a window of its own: its tags need the resource-id switch again
      Column(Modifier.semantics { testTagsAsResourceId = true }) {
        TextInput(
          // A typed title answers the last refusal
          title, { title = it; failure = null }, t("session.titleAria"), tag = "rename.field", boxed = true,
          // Never read-only while the model writes: that lets go of the keyboard, and the dialog jumps with it
          onDone = save,
          trailing = onSuggest?.let { suggest ->
            {
              TitleWand(generating) {
                generating = true
                failure = null
                scope.launch {
                  when (val answer = suggest()) {
                    is SuggestedTitle.Title -> title = answer.title
                    is SuggestedTitle.Failed -> failure = answer.why
                  }
                  generating = false
                }
              }
            }
          },
        )
        failure?.let { Text(it, color = Palette.danger, fontSize = Type.text3, modifier = Modifier.padding(top = Metrics.s2).testTag("rename.failure")) }
      }
    },
    confirmButton = {
      TextButton(onClick = save, enabled = canSave, modifier = Modifier.semantics { testTagsAsResourceId = true }.testTag("rename.save")) {
        Text(t("mobile.save"), color = if (canSave) Palette.fg1 else Palette.fg3)
      }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(t("mobile.cancel"), color = Palette.fg1) } },
  )
}

/**
 * The rename field's wand (SessionRows.tsx `RenameInput`, apps/ios RenameSheet): asks the model for a title. It keeps
 * its slot as a spinner while the model writes, so nothing in the field moves
 */
@Composable
private fun TitleWand(generating: Boolean, onClick: () -> Unit) {
  val label = t(if (generating) "session.suggestTitle.generating" else "session.suggestTitle")
  Box(
    // Out by its own padding: the glyph ends as far from the field's edge as the text starts from it
    Modifier.offset(x = Metrics.s1).clip(CircleShape).clickable(enabled = !generating, onClickLabel = label, onClick = onClick).padding(Metrics.s1).testTag("rename.wand"),
    contentAlignment = Alignment.Center,
  ) {
    if (generating) CircularProgressIndicator(Modifier.size(Metrics.icon), color = Palette.fg2, strokeWidth = Metrics.pairCodeLine)
    else Lucide("wandSparkles", Palette.fg2, contentDescription = label)
  }
}

/** The chat's delete asks first (apps/ios ChatScreen confirmationDialog); the list's swipe deletes at once */
@Composable
fun DeleteConfirm(title: String, onDismiss: () -> Unit, onDelete: () -> Unit) {
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(t("mobile.deleteConfirm", "title" to title)) },
    confirmButton = {
      TextButton(onClick = { onDismiss(); onDelete() }, modifier = Modifier.semantics { testTagsAsResourceId = true }.testTag("delete.confirm")) {
        Text(t("common.delete"), color = Palette.danger)
      }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(t("mobile.cancel"), color = Palette.fg1) } },
  )
}

/**
 * The chat bar's "…" button and its session menu, with the dialogs it raises (rename, delete, a folder to move into).
 * [chat] the chat's own entries: the settings by default; screens that have the account, changes, subagent or terminal
 * pages pass theirs
 */
@Composable
fun ChatMenuButton(model: AppModel, id: String, chat: ChatEntries? = null) {
  var menu by remember { mutableStateOf(false) }
  var renaming by remember { mutableStateOf(false) }
  var deleting by remember { mutableStateOf(false) }
  var adding by remember { mutableStateOf(false) }
  Box {
    IconButton(onClick = { menu = true }, modifier = Modifier.testTag("chat.more")) {
      Lucide("ellipsis", Palette.fg1, size = Metrics.iconCtl, contentDescription = t("session.more"))
    }
    SessionMenu(
      model, id, expanded = menu, onDismiss = { menu = false },
      onRename = { renaming = true },
      onAddFolder = { adding = true },
      // An archived chat leaves the list; going back shows where it went
      onArchived = { archived -> if (archived && model.path.lastOrNull() == Screen.Chat(id)) model.pop() },
      onDelete = { deleting = true },
      chat = chat ?: ChatEntries(settings = { model.push(Screen.Settings) }),
    )
  }
  val title = model.views[id]?.title ?: model.summaries.firstOrNull { it.id == id }?.title.orEmpty()
  if (renaming) RenameDialog(title, onDismiss = { renaming = false }, onSuggest = model.titleWand(id)) { model.lists.rename(id, it) }
  if (deleting) DeleteConfirm(title, onDismiss = { deleting = false }) { model.lists.delete(id) }
  // As in the new session's folder menu, a typed folder joins the project list; the session moves into it
  AddProject(model, adding, onClose = { adding = false }, onAdded = { model.lists.move(id, it) })
}

/** A custom project section's name, typed on create or rename */
@Composable
fun SectionPromptDialog(dialogTitle: String, initial: String, allowBlank: Boolean, onDismiss: () -> Unit, onSave: (String) -> Unit) {
  var name by remember { mutableStateOf(initial) }
  val canSave = allowBlank || name.isNotBlank()
  AlertDialog(
    onDismissRequest = onDismiss,
    title = { Text(dialogTitle) },
    text = {
      Column(Modifier.semantics { testTagsAsResourceId = true }) {
        TextInput(name, { name = it }, t("session.section.untitled"), tag = "section.field", boxed = true, onDone = { if (canSave) { onSave(name); onDismiss() } })
      }
    },
    confirmButton = {
      TextButton(onClick = { onSave(name); onDismiss() }, enabled = canSave, modifier = Modifier.semantics { testTagsAsResourceId = true }.testTag("section.save")) {
        Text(t("mobile.save"), color = if (canSave) Palette.fg1 else Palette.fg3)
      }
    },
    dismissButton = { TextButton(onClick = onDismiss) { Text(t("mobile.cancel"), color = Palette.fg1) } },
  )
}

private const val FORK = "fork"
private const val FORK_BRANCH = "forkBranch"
private const val FORK_SIBLING = "forkSibling"
private const val COPY = "copy"
private const val EXPORT = "export"
private const val MOVE = "move"
/** A custom section's folders under the move menu */
private const val SECTION_FOLDERS = "sec:"
/** A machine's folders under the move menu: this prefix and the host's alias ("" this computer) */
private const val FOLDERS = "move:"
private const val LOCAL = ""
private const val SSH = "ssh://"
/** The menu's height in rows before it scrolls */
private const val MENU_ROWS = 10.5f
