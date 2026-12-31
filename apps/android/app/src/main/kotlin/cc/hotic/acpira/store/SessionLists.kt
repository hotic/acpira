package cc.hotic.acpira.store

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.FileProvider
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.SessionExport
import cc.hotic.acpira.logic.SessionHits
import cc.hotic.acpira.logic.SessionLinks
import cc.hotic.acpira.logic.SessionSearch
import cc.hotic.acpira.logic.SessionQuery
import cc.hotic.acpira.model.SessionFindOptions
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.CategoryOp
import cc.hotic.acpira.model.ConnectionView
import cc.hotic.acpira.model.ExportFormat
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.InitState
import cc.hotic.acpira.model.ProjectMeta
import cc.hotic.acpira.model.RemoteFolder
import cc.hotic.acpira.model.SessionCategories
import cc.hotic.acpira.model.SessionSection
import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionStatus
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.WebviewMsg
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.util.UUID

/** What came of a title request (apps/ios SuggestedTitle): the model's title, or why there is none */
sealed interface SuggestedTitle {
  data class Title(val title: String) : SuggestedTitle
  data class Failed(val why: String) : SuggestedTitle
}

/** A toast's button (apps/ios ToastAction): Undo after a delete, an archive or a project taken off the list */
class ToastAction(val label: String, val run: () -> Unit)

/** How the list groups its sessions (apps/ios `SessionListView`, the desktop view menu's Grouping) */
enum class SessionListView { time, project, agent, none }

/** Where pinned sessions sit by project (apps/ios `PinPlace`, the desktop view menu's ViewPin) */
enum class PinPlace { top, project }

/** What the session menu's Copy puts on the clipboard (the desktop's session.copy.*) */
enum class SessionCopy { link, markdown, cwd }

/**
 * The list's own feedback for a send (apps/ios Store/AppModel+PendingSummary.swift): a temporary title and the working
 * mark until the list itself acknowledges the turn. [updatedAt] is the remote clock before sending
 */
data class PendingSummary(val originalTitle: String, val title: String?, val working: Boolean = true, val turns: Int, val updatedAt: String)

/**
 * The session list's state and the session actions its rows, its menus and the chat's header menu post (apps/ios
 * AppModel's list, projects and session actions, AppModel+Links / +Files / +PendingSummary): grouping prefs, the desktop's
 * sections and removed folders, content search hits, open projects, the list's send feedback, and the toast's undo.
 * [AppModel] owns one and hooks it into its message dispatch
 */
class SessionLists(private val model: AppModel, private val context: Context, private val scope: CoroutineScope) {
  private val prefs = context.getSharedPreferences("list", Context.MODE_PRIVATE)

  /** The list's grouping and pin placement, kept on the phone (apps/ios Prefs.listView / pinPlace) */
  var view by mutableStateOf(prefs.getString("view", null)?.let { v -> SessionListView.entries.firstOrNull { it.name == v } } ?: SessionListView.time)
    private set
  var pinPlace by mutableStateOf(prefs.getString("pinPlace", null)?.let { v -> PinPlace.entries.firstOrNull { it.name == v } } ?: PinPlace.top)
    private set

  fun pickView(next: SessionListView) {
    view = next
    prefs.edit().putString("view", next.name).apply()
  }

  fun pickPinPlace(next: PinPlace) {
    pinPlace = next
    prefs.edit().putString("pinPlace", next.name).apply()
  }

  /** The desktop app's sections, each holding whole projects in its own order; made and filled on the desktop */
  var sections by mutableStateOf<List<SessionSection>>(emptyList())
  /** Folders taken off the list, shared with every project shell on the machine */
  var removedProjects by mutableStateOf<List<String>>(emptyList())
  /** What a project holds beyond its primary folder (SessionCategories.projectMeta): custom name and further folders */
  var projectMeta by mutableStateOf<Map<String, ProjectMeta>>(emptyMap())
  /** The SSH hosts set up on the computer (HostMsg `connections`); empty until the engine answers */
  var connections by mutableStateOf<List<ConnectionView>>(emptyList())
  /** The history search's content hits, for the query they answered */
  var hits by mutableStateOf<SessionHits?>(null)
  /** The search field's text, kept across navigations and sidebar folds so returning to the list keeps its hits */
  var query by mutableStateOf("")
  var filters by mutableStateOf(SessionFindOptions())
  val advanced: Boolean get() = !archivedOnly && (!model.live || "findInSessions" in model.engineFeatures)
  val request by derivedStateOf {
    val text = query.trim()
    val limited = if (text.length > 200 && text.codePointCount(0, text.length) > 200) text.substring(0, text.offsetByCodePoints(0, 200)) else text
    val options = if (advanced) filters else SessionFindOptions(folders = filters.folders, agent = filters.agent)
    SessionQuery(limited, options, advanced)
  }
  /** The view menu's "archived": the list shows the archived sessions, and only those */
  var archivedOnly by mutableStateOf(false)
  /** Per open project, how many sessions past its latest few are out (SessionList.tsx `more`) */
  var moreShown by mutableStateOf<Map<String, Int>>(emptyMap())
  /** Last visible scroll position of the session list; plain ints so scrolling never triggers recomposition */
  var scrollIndex = 0
  var scrollOffset = 0
  /** Projects folded open in the by-project view; null until one is toggled (the demo opens the latest one) */
  private var opened by mutableStateOf<Set<String>?>(null)
  /** The current toast's button, keyed by the toast's text so a later toast never shows it */
  var toastAction by mutableStateOf<Pair<String, ToastAction>?>(null)
  /** List feedback for sends, until the list acknowledges them (not observed: it only shapes `summaries`) */
  private val pending = HashMap<String, PendingSummary>()
  /** The demo's deleted sessions, for Undo */
  private val trash = HashMap<String, Pair<SessionSummary, SessionView?>>()
  private var searchSeq = 0
  var searchQuery: SessionQuery? = null
    private set
  private var askSeq = 0
  private val asks = HashMap<Int, CompletableDeferred<String?>>()
  /** Title requests waiting for `suggestSessionTitleResult`, by request id */
  private val titleWaits = HashMap<String, CompletableDeferred<SuggestedTitle>>()

  val openProjects: Set<String>
    get() = opened ?: if (model.live) emptySet() else setOfNotNull(model.summaries.firstOrNull()?.cwd?.let(::projectOf))

  fun toggleOpen(cwd: String) {
    val now = openProjects
    val opening = cwd !in now
    // Reopening starts at the latest few, as on desktop.
    if (opening && cwd in moreShown) setMore(cwd, null)
    opened = if (opening) now + cwd else now - cwd
  }

  /** Sets or clears how many extra rows are expanded for a project (or chats) */
  fun setMore(cwd: String, count: Int?) {
    moreShown = if (count == null) moreShown - cwd else moreShown + (cwd to count)
  }

  // Toasts

  /** A toast, with a button that keeps it longer (Motion.toastUndo) */
  fun toast(text: String, action: ToastAction? = null) {
    if (action == null) {
      model.showToast(text)
      return
    }
    val entry = text to action
    toastAction = entry
    model.toast = text
    scope.launch {
      delay(UNDO_TOAST_MS)
      if (toastAction === entry) {
        toastAction = null
        if (model.toast == text) model.toast = null
      }
    }
  }

  /** The toast's button was tapped: its action runs and the toast goes */
  fun runToastAction() {
    val (_, action) = toastAction ?: return
    toastAction = null
    model.toast = null
    action.run()
  }

  // The engine's messages

  /** A wire's init: the shared categories, and the hosts' state for the host folders (pushed again on every change) */
  fun init(state: InitState) {
    state.categories?.let(::follow)
    model.post(WebviewMsg.Connections)
  }

  /** The project order's companions every project shell on the machine shares (AppModel keeps the order itself) */
  fun follow(categories: SessionCategories) {
    removedProjects = categories.removedProjects.orEmpty()
    sections = categories.sections.orEmpty()
    projectMeta = categories.projectMeta.orEmpty()
  }

  /** The list's messages AppModel does not handle itself */
  fun receive(message: HostMsg) {
    when (message) {
      is HostMsg.SessionHits -> {
        // A reply to an older query is dropped rather than mixed in
        val q = searchQuery ?: return
        if (message.seq != searchSeq || q.filtered) return
        hits = SessionHits(q, message.hits.associate { it.id to it.snippet }, message.hits.mapNotNull { it.summary },
          locations = message.hits.mapNotNull { row -> row.location?.let { row.id to it } }.toMap())
      }
      is HostMsg.SessionMatches -> {
        val q = searchQuery ?: return
        if (message.seq != searchSeq || !q.filtered) return
        val rows = message.hits.distinctBy { it.id }
        hits = SessionHits(q, rows.associate { it.id to it.snippet }, rows.mapNotNull { it.summary },
          rows.mapNotNull { row -> row.matched?.let { row.id to it } }.toMap(), invalid = !message.filtered,
          locations = rows.mapNotNull { row -> row.location?.let { row.id to it } }.toMap())
      }
      is HostMsg.SessionMarkdown -> asks.remove(message.seq)?.complete(message.markdown)
      // As App.tsx: an answer without a title is a refusal, with the engine's reason when it gave one
      is HostMsg.SuggestSessionTitleResult -> titleWaits.remove(message.requestId)?.complete(
        message.title?.takeIf { it.isNotEmpty() && message.error == null }?.let { SuggestedTitle.Title(it) }
          ?: SuggestedTitle.Failed(message.error ?: t("session.suggestTitle.failed")),
      )
      is HostMsg.Connections -> connections = message.connections
      else -> {}
    }
  }

  /** Carries the list's state over from the model of the wire before (AppModel.resume) */
  fun resume(from: SessionLists) {
    pending.putAll(from.pending)
    sections = from.sections
    removedProjects = from.removedProjects
    projectMeta = from.projectMeta
    connections = from.connections
    hits = from.hits
    searchQuery = from.searchQuery
    searchSeq = from.searchSeq
    filters = from.filters
    query = from.query
    archivedOnly = from.archivedOnly
    moreShown = from.moreShown
    scrollIndex = from.scrollIndex
    scrollOffset = from.scrollOffset
    opened = from.opened
  }

  // Send feedback (apps/ios AppModel+PendingSummary.swift)

  /** Gives the list the same immediate feedback as the sent bubble, without changing the engine's session view */
  fun sending(view: SessionView, text: String) {
    if (pending[view.id]?.working == true) return
    val existing = model.summaries.firstOrNull { it.id == view.id }
    val remote = if (model.live) model.engineSummaries.firstOrNull { it.id == view.id } else existing
    val original = existing?.title ?: view.title
    val untitled = original.isEmpty() || original == t("session.untitled")
    pending[view.id] = PendingSummary(
      originalTitle = original,
      title = if (view.turns.isEmpty() && view.queued.isNullOrEmpty() && untitled && text.isNotEmpty()) titleFrom(text) else null,
      // The session's count, not the view's: a chunk of the earlier part must not read as a new turn
      turns = view.turnCount,
      updatedAt = maxOf(remote?.updatedAt.orEmpty(), view.updatedAt),
    )
    val stamp = model.now().toString()
    // The session push can precede its first list push: it must already show when the chat is left
    val list = if (existing == null) {
      listOf(SessionSummary(id = view.id, title = original, agent = view.agent, cwd = view.cwd, updatedAt = stamp, accountId = view.accountId)) + model.summaries
    } else model.summaries
    model.summaries = list.map { if (it.id == view.id) shown(it.copy(updatedAt = stamp), acknowledging = false) else it }
  }

  /** A list from the engine with the sends it has not acknowledged yet still showing (startup pushes may lag) */
  fun shown(list: List<SessionSummary>, fresh: Boolean = false): List<SessionSummary> =
    if (pending.isEmpty()) list else list.map { shown(it, fresh = fresh) }

  private fun shown(summary: SessionSummary, acknowledging: Boolean = true, fresh: Boolean = false): SessionSummary {
    var p = pending[summary.id] ?: return summary
    if (acknowledging) {
      if (summary.title.isNotEmpty() && summary.title != p.originalTitle && summary.title != t("session.untitled")) p = p.copy(title = null)
      // An old unread / error / background entry does not acknowledge this send; a fresh init may settle an idle one
      val advanced = summary.updatedAt > p.updatedAt
      if (advanced && (summary.state != null || fresh)) p = p.copy(working = false)
    }
    var out = summary
    p.title?.let { out = out.copy(title = it) }
    if (p.working && summary.state != SessionState.waiting) out = out.copy(state = SessionState.working, unread = null)
    if (p.title == null && !p.working) pending.remove(summary.id) else pending[summary.id] = p
    return out
  }

  /** A failure or a finished turn can come before any working list push (especially after reconnecting) */
  fun settle(view: SessionView) {
    val p = pending[view.id]?.takeIf { it.working } ?: return
    val failed = view.status != SessionStatus.starting && view.status != SessionStatus.ready
    val finished = view.turns.lastOrNull() is AgentTurn && view.turnCount > p.turns && !view.running &&
      view.queued.isNullOrEmpty() && model.outgoing[view.id].isNullOrEmpty()
    if (!failed && !finished) return
    if (p.title == null) pending.remove(view.id) else pending[view.id] = p.copy(working = false)
    model.summaries = model.summaries.map {
      if (it.id == view.id && it.state == SessionState.working) it.copy(state = if (failed) SessionState.error else null) else it
    }
  }

  /** The prompt's first line as a temporary title (AppModel.title(from:)) */
  private fun titleFrom(text: String): String {
    val line = text.lineSequence().firstOrNull()?.trim().orEmpty()
    if (line.isEmpty()) return t("session.untitled")
    return if (line.length > TITLE_MAX) line.take(TITLE_MAX) + "…" else line
  }

  // Projects

  /**
   * The project a folder belongs to: the one whose primary folder it is or that lists it as a further folder; else
   * the folder stands for itself (sessionTree.ts `projectOf`)
   */
  fun projectOf(folder: String): String {
    if (folder.isEmpty()) return folder
    val meta = projectMeta
    if (folder in meta) return folder
    for ((key, m) in meta) if (m.extra?.contains(folder) == true) return key
    return folder
  }

  /** A project's display name: its custom name when set, else the primary folder's basename */
  fun projectTitle(cwd: String): String {
    val key = projectOf(cwd)
    val custom = projectMeta[key]?.name
    if (!custom.isNullOrEmpty()) return custom
    return projectName(RemoteFolder.parse(key)?.path ?: key)
  }

  /** Every folder belonging to [cwd]'s project, the primary folder first */
  fun projectFolders(cwd: String): List<String> {
    val key = projectOf(cwd)
    val extra = projectMeta[key]?.extra.orEmpty().filter { it.isNotEmpty() && it != key }
    return listOf(key) + extra
  }

  private fun ownerMap(meta: Map<String, ProjectMeta>): Map<String, String> {
    if (meta.isEmpty()) return emptyMap()
    val parentOf = HashMap<String, String>()
    for ((primary, m) in meta) {
      for (f in m.extra.orEmpty()) if (f != primary && f !in parentOf) parentOf[f] = primary
    }
    return parentOf
  }

  /**
   * Every known project for the folder menus, the latest first: folders added by hand, the ones sessions work in, then
   * the registered ones no session used yet
   */
  val projects: List<String> by derivedStateOf {
    val meta = projectMeta
    val parentOf = ownerMap(meta)
    fun owner(cwd: String): String = if (cwd in meta) cwd else parentOf[cwd] ?: cwd
    val removed = removedProjects.toHashSet()
    val latest = HashMap<String, String>()
    for (s in model.summaries) {
      val raw = s.cwd
      if (raw.isEmpty() || model.isChat(raw)) continue
      val cwd = owner(raw)
      if (cwd in removed) continue
      val prev = latest[cwd]
      if (prev == null || s.updatedAt > prev) latest[cwd] = s.updatedAt
    }
    val used = latest.entries.sortedByDescending { it.value }.map { it.key }
    val seen = HashSet<String>(model.addedProjects.size + used.size + model.projectOrder.size)
    val out = ArrayList<String>(used.size + model.projectOrder.size)
    fun addAll(items: List<String>) {
      for (raw in items) {
        val cwd = owner(raw)
        if (cwd.isNotEmpty() && cwd !in removed && !model.isChat(cwd) && seen.add(cwd)) out.add(cwd)
      }
    }
    addAll(model.addedProjects)
    addAll(used)
    addAll(model.projectOrder)
    out
  }

  /**
   * The by-project view's projects (sessionTree.ts buildSessionTree): the user's order first, then every other folder a
   * session ran in, the latest first. Folders taken off the list stay off, and so does a host folder nobody added
   */
  val listedProjects: List<String> by derivedStateOf {
    val meta = projectMeta
    val parentOf = ownerMap(meta)
    fun owner(cwd: String): String = if (cwd in meta) cwd else parentOf[cwd] ?: cwd
    val registered = (model.projectOrder + model.addedProjects).map(::owner)
    val registeredSet = registered.toHashSet()
    val removed = removedProjects.toHashSet()
    val latest = HashMap<String, String>()
    for (s in model.summaries) {
      val raw = s.cwd
      if (raw.isEmpty() || model.isChat(raw)) continue
      val cwd = owner(raw)
      if (cwd in removed) continue
      if (cwd.startsWith(SSH) && cwd !in registeredSet) continue
      val prev = latest[cwd]
      if (prev == null || s.updatedAt > prev) latest[cwd] = s.updatedAt
    }
    val used = latest.entries.sortedByDescending { it.value }.map { it.key }
    val seen = HashSet<String>(registered.size + used.size)
    val out = ArrayList<String>(registered.size + used.size)
    fun addAll(items: List<String>) {
      for (cwd in items) {
        if (cwd.isNotEmpty() && cwd !in removed && !model.isChat(cwd) && seen.add(cwd)) out.add(cwd)
      }
    }
    addAll(registered)
    addAll(used)
    out
  }

  /** The project leads the by-project view: registered if it was not, then moved before the first one */
  fun moveProjectToTop(cwd: String) {
    if (listedProjects.firstOrNull() == cwd) return
    if (model.live) {
      if (cwd !in model.projectOrder) model.post(WebviewMsg.CategoryOp(CategoryOp.AddProject(cwd)))
      model.post(WebviewMsg.CategoryOp(CategoryOp.ReorderProject(cwd, model.projectOrder.firstOrNull { it != cwd })))
      return
    }
    model.projectOrder = listOf(cwd) + model.projectOrder.filter { it != cwd }
  }

  /** Takes a project off the list (its sessions stay and still show in a search); the toast puts it back */
  fun removeProject(cwd: String) {
    val previous = projectMeta[cwd]
    val label = projectTitle(cwd)
    if (!model.post(WebviewMsg.CategoryOp(CategoryOp.RemoveProject(cwd)))) {
      model.projectOrder = model.projectOrder.filter { it != cwd }
      val extra = previous?.extra.orEmpty()
      projectMeta = projectMeta - cwd
      val toRemove = (listOf(cwd) + extra).filter { it.isNotEmpty() }
      removedProjects = (removedProjects + toRemove).distinct()
      sections = sections.map { it.copy(projects = it.projects.filter { p -> p != cwd }) }
    }
    toast(t("mobile.project.removed", "name" to label), ToastAction(t("common.undo")) {
      if (previous != null && (!previous.name.isNullOrEmpty() || !previous.extra.isNullOrEmpty())) {
        editProject(cwd, cwd, previous.name, previous.extra.orEmpty())
      } else {
        addProject(cwd)
      }
    })
  }

  /** Edits a project's custom name, primary folder and further folders (categories.rs `edit_project`) */
  fun editProject(cwd: String, primary: String, name: String?, extra: List<String>) {
    val resolvedPrimary = primary.trim().ifEmpty { cwd }
    if (resolvedPrimary.isEmpty()) return
    val cleanName = name?.trim()?.takeIf { it.isNotEmpty() }
    val folders = ArrayList<String>(extra.size + 1)
    folders.add(resolvedPrimary)
    for (raw in extra) {
      val f = raw.trim()
      if (f.isNotEmpty() && f !in folders) folders.add(f)
    }
    val cleanExtra = folders.drop(1)
    if (resolvedPrimary != cwd) {
      val now = opened
      if (now != null && cwd in now) opened = (now - cwd) + resolvedPrimary
      moreShown[cwd]?.let { count -> moreShown = (moreShown - cwd) + (resolvedPrimary to count) }
    }
    model.addedProjects = model.addedProjects.filter { it == resolvedPrimary || it !in folders }
    if (model.post(WebviewMsg.CategoryOp(CategoryOp.EditProject(cwd, resolvedPrimary, cleanName, cleanExtra)))) return
    val nextMeta = projectMeta.toMutableMap()
    nextMeta.remove(cwd)
    var nextOrder = model.projectOrder.toMutableList()
    var nextSections = sections
    for (f in folders) {
      if (f == cwd) continue
      val own = nextMeta.remove(f) != null || f in nextOrder
      if (own) {
        nextOrder.removeAll { it == f }
        nextSections = nextSections.map { it.copy(projects = it.projects.filter { p -> p != f }) }
      }
      for ((k, m) in nextMeta.entries.toList()) {
        val kept = m.extra?.filter { it != f }
        if (kept != m.extra) nextMeta[k] = m.copy(extra = kept?.takeIf { it.isNotEmpty() })
      }
    }
    nextMeta.entries.retainAll { !it.value.name.isNullOrEmpty() || !it.value.extra.isNullOrEmpty() }
    if (resolvedPrimary != cwd) {
      val at = nextOrder.indexOf(cwd)
      if (at >= 0) nextOrder[at] = resolvedPrimary else nextOrder.add(resolvedPrimary)
      nextSections = nextSections.map { s -> s.copy(projects = s.projects.map { if (it == cwd) resolvedPrimary else it }) }
    } else if (resolvedPrimary !in nextOrder) {
      nextOrder.add(resolvedPrimary)
    }
    removedProjects = removedProjects.filter { it !in folders }
    if (cleanName != null || cleanExtra.isNotEmpty()) {
      nextMeta[resolvedPrimary] = ProjectMeta(name = cleanName, extra = cleanExtra.takeIf { it.isNotEmpty() })
    }
    model.projectOrder = nextOrder
    sections = nextSections
    projectMeta = nextMeta
  }

  /** A folder back on the list: AppModel's add, and the demo forgets it was removed */
  private fun addProject(cwd: String) {
    model.addProject(cwd)
    if (!model.live) removedProjects = removedProjects - cwd
  }

  /** Files a folder into a section at its end, or takes it out ([section] null) */
  fun setProjectSection(cwd: String, section: String?) {
    if (model.post(WebviewMsg.CategoryOp(CategoryOp.SetProjectSection(cwd, section)))) return
    sections = sections.map { s ->
      val rest = s.projects.filter { it != cwd }
      s.copy(projects = if (s.id == section) rest + cwd else rest)
    }
  }

  /** Creates a custom project section, optionally filing [project] into it in the same edit */
  fun createSection(name: String, project: String? = null) {
    val label = name.trim().ifEmpty { t("session.section.untitled") }
    val id = "sec-${java.util.UUID.randomUUID().toString().take(8)}"
    if (model.post(WebviewMsg.CategoryOp(CategoryOp.CreateSection(id, label, project)))) return
    val base = if (project == null) sections else sections.map { it.copy(projects = it.projects.filter { p -> p != project }) }
    sections = base + SessionSection(id = id, name = label, projects = listOfNotNull(project))
  }

  fun renameSection(id: String, name: String) {
    val trimmed = name.trim()
    if (trimmed.isEmpty()) return
    if (model.post(WebviewMsg.CategoryOp(CategoryOp.RenameSection(id, trimmed)))) return
    sections = sections.map { if (it.id == id) it.copy(name = trimmed) else it }
  }

  /** Deletes a section; its projects remain on the list under "Projects" */
  fun deleteSection(id: String) {
    if (model.post(WebviewMsg.CategoryOp(CategoryOp.DeleteSection(id)))) return
    sections = sections.filter { it.id != id }
  }

  fun collapseSection(id: String, collapsed: Boolean) {
    if (model.post(WebviewMsg.CategoryOp(CategoryOp.CollapseSection(id, collapsed)))) return
    sections = sections.map { if (it.id == id) it.copy(collapsed = collapsed.takeIf { c -> c }) else it }
  }

  fun reorderSection(id: String, before: String?) {
    if (model.post(WebviewMsg.CategoryOp(CategoryOp.ReorderSection(id, before)))) return
    val moving = sections.firstOrNull { it.id == id } ?: return
    val rest = sections.filter { it.id != id }.toMutableList()
    val at = before?.let { anchor -> rest.indexOfFirst { it.id == anchor } }?.takeIf { it >= 0 } ?: rest.size
    rest.add(at, moving)
    sections = rest
  }

  /**
   * A dragged folder dropped in the list (SessionList.tsx `placeProject`): filed in [section] before [before] (at its
   * end without one), or out of any section and moved before [before] among the rest. The engine reorders registered
   * folders only, so a folder listed from its sessions alone is registered first
   */
  fun placeProject(cwd: String, section: String?, before: String?) {
    if (model.live) {
      if (section != null) {
        model.post(WebviewMsg.CategoryOp(CategoryOp.SetProjectSection(cwd, section, before)))
        return
      }
      if (cwd !in model.projectOrder) model.post(WebviewMsg.CategoryOp(CategoryOp.AddProject(cwd)))
      if (sections.any { cwd in it.projects }) model.post(WebviewMsg.CategoryOp(CategoryOp.SetProjectSection(cwd)))
      model.post(WebviewMsg.CategoryOp(CategoryOp.ReorderProject(cwd, before)))
      return
    }
    sections = sections.map { s ->
      val rest = s.projects.filter { it != cwd }
      if (s.id != section) s.copy(projects = rest)
      else s.copy(projects = rest.toMutableList().apply { add(before?.let { indexOf(it) }?.takeIf { it >= 0 } ?: size, cwd) })
    }
    if (section != null) return
    // The demo registers every listed folder in the order shown, so the dropped one lands where the line was
    val order = listedProjects.filter { it != cwd }.toMutableList()
    order.add(before?.let { order.indexOf(it) }?.takeIf { it >= 0 } ?: order.size, cwd)
    model.projectOrder = order
  }

  /** The desktop project menu's "Copy path": the folder as the engine names it (`ssh://alias/path` on a host) */
  fun copyPath(cwd: String) {
    if (clip(cwd)) toast(t("session.project.copied"))
  }

  // Session actions

  fun pin(id: String) {
    val pinned = model.summaries.firstOrNull { it.id == id }?.pinned != true
    model.togglePin(id)
    toast(t(if (pinned) "mobile.pinned" else "mobile.unpinned"))
  }

  /** Archived sessions leave the list (its view menu's "archived" shows them); the toast's undo brings one back */
  fun setArchived(id: String, archived: Boolean) {
    if (!model.post(WebviewMsg.ArchiveSession(id, archived))) {
      model.summaries = model.summaries.map { if (it.id == id) it.copy(archived = if (archived) true else null) else it }
    }
    if (!archived) return
    toast(t("session.archived", "title" to titleOf(id)), ToastAction(t("common.undo")) { setArchived(id, false) })
  }

  /** Detach a sub-branch or side chat from its parent tree so it stands as an independent top-level session */
  fun detachBranch(id: String) {
    if (!model.post(WebviewMsg.DetachBranch(id))) {
      model.summaries = model.summaries.map { if (it.id == id) it.copy(branchOf = null, sideChatOf = null, pinned = null) else it }
    }
  }

  /** The menu's "mark as unread / read" */
  fun setUnread(id: String, unread: Boolean) {
    if (model.post(WebviewMsg.SetSessionUnread(id, unread))) return
    model.summaries = model.summaries.map { s ->
      if (s.id != id) s
      else if (s.state == SessionState.background) s.copy(unread = if (unread) true else null)
      else if (unread && s.state == null) s.copy(state = SessionState.unread)
      else if (!unread && s.state == SessionState.unread) s.copy(state = null)
      else s
    }
  }

  fun rename(id: String, title: String) {
    val trimmed = title.trim()
    if (trimmed.isEmpty()) return
    if (model.post(WebviewMsg.RenameSession(id, trimmed))) return
    model.views[id]?.let { model.views[id] = it.copy(title = trimmed) }
    model.summaries = model.summaries.map { if (it.id == id) it.copy(title = trimmed) else it }
  }

  /**
   * A title for the session from its conversation, written by the fast model on the computer (apps/ios
   * AppModel.suggestTitle, App.tsx `suggestSessionTitle`). The demo has no model: after a model's pause, the
   * fixture's own title
   */
  suspend fun suggestTitle(id: String): SuggestedTitle {
    if (!model.live) {
      delay(DEMO_TITLE_MS)
      return SuggestedTitle.Title(titleOf(id))
    }
    val request = UUID.randomUUID().toString()
    val answer = CompletableDeferred<SuggestedTitle>()
    titleWaits[request] = answer
    model.post(WebviewMsg.SuggestSessionTitle(request, id))
    // A model call on the computer: one that never answers ends the wait
    try {
      return withTimeoutOrNull(TITLE_TIMEOUT_MS) { answer.await() } ?: SuggestedTitle.Failed(t("session.suggestTitle.failed"))
    } finally {
      // Also when the dialog closed meanwhile
      titleWaits.remove(request)
    }
  }

  /** Deletes at once, as the desktop does; the toast's undo restores the session */
  fun delete(id: String) {
    val summary = model.summaries.firstOrNull { it.id == id }
    val title = titleOf(id)
    if (!model.post(WebviewMsg.DeleteSession(id)) && summary != null) trash[id] = summary to model.views[id]
    model.summaries = model.summaries.filter { it.id != id }
    model.views.remove(id)
    model.path.removeAll { it == Screen.Chat(id) }
    toast(t("session.deleted", "title" to title), ToastAction(t("common.undo")) { restore(id) })
  }

  private fun restore(id: String) {
    if (model.post(WebviewMsg.RestoreSession(id))) return
    val (summary, view) = trash.remove(id) ?: return
    model.summaries = model.summaries + summary
    view?.let { model.views[id] = it }
  }

  /** Every unread mark goes, for every engine and window on the machine (they share them) */
  fun markAllRead() {
    if (model.post(WebviewMsg.MarkAllRead)) return
    model.summaries = model.summaries.map { s ->
      s.copy(unread = null, state = if (s.state == SessionState.unread) null else s.state)
    }
  }

  /** Moves a session to another project folder: the agent works there from its next open on */
  fun move(id: String, cwd: String) {
    if (!model.post(WebviewMsg.MoveSession(id, cwd))) {
      model.summaries = model.summaries.map { if (it.id == id) it.copy(cwd = cwd) else it }
      model.views[id]?.let { model.views[id] = it.copy(cwd = cwd) }
    }
    toast(t("session.movedTo", "title" to titleOf(id), "project" to projectTitle(cwd)))
  }

  /** Older engines still handle free text. Project and agent filters also apply locally. */
  fun search(q: SessionQuery) {
    searchSeq++
    searchQuery = q
    if (!q.needsSearch) {
      hits = null
    } else if (model.live) {
      model.post(if (q.filtered) WebviewMsg.FindInSessions(q.wireText, searchSeq, q.find)
        else WebviewMsg.SearchSessions(q.wireText, searchSeq))
    } else {
      val found = model.views.mapNotNull { (id, view) ->
        SessionSearch.snippet(view, q, model.agent(view.agent).name)?.let { id to it }
      }.toMap()
      hits = SessionHits(q, found)
    }
  }

  /**
   * The session as Markdown, the engine's own export (the desktop's Copy → Markdown), or another of its exports
   * ([format] text); the demo exports its view
   */
  suspend fun sessionMarkdown(id: String, format: ExportFormat = ExportFormat.markdown): String? {
    if (!model.live) {
      val view = model.views[id] ?: return null
      val name = model.agent(view.agent).name
      return if (format == ExportFormat.text) SessionExport.text(view, name) else SessionExport.markdown(view, name, model.now())
    }
    val seq = ++askSeq
    val answer = CompletableDeferred<String?>()
    asks[seq] = answer
    // Markdown asks without the field, as before it existed
    model.post(WebviewMsg.SessionMarkdown(id, seq, format.takeIf { it != ExportFormat.markdown }))
    return withTimeoutOrNull(ASK_TIMEOUT_MS) { answer.await() }.also { asks.remove(seq) }
  }

  /** Copies the session's link, its Markdown or its folder; the Markdown is the engine's export, so it is awaited */
  fun copy(id: String, kind: SessionCopy) {
    scope.launch {
      val text = when (kind) {
        SessionCopy.link -> SessionLinks.link(id)
        SessionCopy.markdown -> sessionMarkdown(id)
        SessionCopy.cwd -> model.views[id]?.cwd ?: model.summaries.firstOrNull { it.id == id }?.cwd
      }
      if (text.isNullOrEmpty()) {
        toast(t("session.copyFailed", "detail" to t("mobile.engineNeeded")))
        return@launch
      }
      if (!clip(text)) return@launch
      toast(t(when (kind) { SessionCopy.link -> "session.copied.link"; SessionCopy.markdown -> "session.copied.markdown"; SessionCopy.cwd -> "session.copied.cwd" }))
    }
  }

  /**
   * The phone holds the session's view, all of it (a JSON export is that view): a windowed one is only the session's
   * tail, and its export would pass for the whole
   */
  fun holdsWhole(id: String): Boolean = model.views[id]?.let { it.earlier == null } == true

  /**
   * Writes the export to a file of the app's cache and hands it to the system's share sheet. The Markdown and the plain
   * text are [sessionMarkdown]'s (with an engine, the desktop's own exports, so a session the phone never opened exports
   * too); the JSON is the view the phone holds
   */
  fun export(id: String, format: ExportFormat) {
    scope.launch {
      val title = titleOf(id)
      val body = if (format == ExportFormat.json) model.views[id]?.let(SessionExport::json) else sessionMarkdown(id, format)
      if (body.isNullOrEmpty()) {
        toast(t("mobile.engineNeeded"))
        return@launch
      }
      val (ext, mime) = when (format) {
        ExportFormat.json -> "json" to "application/json"
        ExportFormat.text -> "txt" to "text/plain"
        else -> "md" to "text/markdown"
      }
      val shared = runCatching {
        withContext(Dispatchers.IO) {
          val dir = File(context.cacheDir, EXPORT_DIR).apply { mkdirs() }
          File(dir, "${SessionExport.fileName(title)}.$ext").apply { writeText(body) }
        }
      }.getOrElse { toast(it.localizedMessage ?: it.toString()); return@launch }
      val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", shared)
      val send = Intent(Intent.ACTION_SEND).apply {
        type = mime
        putExtra(Intent.EXTRA_STREAM, uri)
        putExtra(Intent.EXTRA_TITLE, shared.name)
        clipData = ClipData.newRawUri(shared.name, uri)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
      }
      context.startActivity(Intent.createChooser(send, null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }
  }

  private fun titleOf(id: String): String = model.views[id]?.title ?: model.summaries.firstOrNull { it.id == id }?.title.orEmpty()

  /** Puts [text] on the clipboard; true when the app should confirm it, as Android 13+ shows its own confirmation */
  private fun clip(text: String): Boolean {
    context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText(t("common.copy"), text))
    return Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
  }

  companion object {
    private const val SSH = "ssh://"
    /** A toast with Undo stays this long (apps/ios Motion.toastUndo) */
    private const val UNDO_TOAST_MS = 6_000L
    /** How long an export waits for the engine's answer */
    private const val ASK_TIMEOUT_MS = 15_000L
    private const val TITLE_TIMEOUT_MS = 60_000L
    private const val DEMO_TITLE_MS = 1_000L
    private const val TITLE_MAX = 40
    private const val EXPORT_DIR = "exports"
  }
}

/** A folder's last path part, the name the list shows for its project */
fun projectName(cwd: String): String = cwd.split('/', '\\').lastOrNull { it.isNotEmpty() } ?: cwd
