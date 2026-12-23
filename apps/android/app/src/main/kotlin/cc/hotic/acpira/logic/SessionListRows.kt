package cc.hotic.acpira.logic

import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary

/** Whether the list shows the session's unread mark (a background session carries it beside its ring) */
fun isUnread(s: SessionSummary): Boolean = s.state == SessionState.unread || s.unread == true

/**
 * A project's rows in the by-project list (apps/ios Logic/SessionListRows.swift, the desktop's `SessionList.tsx`
 * cutRows): the latest [cut], [extra] more paged out, and past them the sessions needing attention and the open chat,
 * which never hide, plus a small live tail
 */
class SessionListRows(sessions: List<SessionSummary>, cut: Int, extra: Int, activeId: String?) {
  val rows: List<SessionSummary>
  /** The sessions still hidden behind "N more" */
  val rest: List<SessionSummary>
  /** Anything pages at all: the "N more" row stands */
  val canFold: Boolean

  init {
    require(cut >= 0 && extra >= 0)
    val head = minOf(cut, sessions.size)
    val pageEnd = head + minOf(extra, sessions.size - head)
    val kept = keptIds(sessions, pageEnd, activeId)
    if (kept == null) {
      // Input is the immutable snapshot of this project's rows, so plain paging needs no copies.
      rows = if (pageEnd == sessions.size) sessions else sessions.subList(0, pageEnd)
      rest = sessions.subList(pageEnd, sessions.size)
      canFold = head < sessions.size
    } else {
      val shown = ArrayList<SessionSummary>(pageEnd + kept.size)
      val overflow = ArrayList<SessionSummary>(sessions.size - pageEnd)
      shown.addAll(sessions.subList(0, head))
      var pageable = 0
      for (i in head until sessions.size) {
        val s = sessions[i]
        if (s.id in kept) {
          if (extra == 0 && i >= pageEnd) shown += s
        } else if (pageable++ < extra) shown += s else overflow += s
      }
      // Kept rows follow the whole page, even if a held id also occurred ahead of the page boundary.
      if (extra > 0) for (i in pageEnd until sessions.size) if (sessions[i].id in kept) shown += sessions[i]
      rows = shown
      rest = overflow
      canFold = pageable > 0
    }
  }

  private companion object {
    const val LIVE_KEEP = 5

    fun keptIds(sessions: List<SessionSummary>, from: Int, activeId: String?): Set<String>? {
      var kept: HashSet<String>? = null
      var live: ArrayList<String>? = null
      var liveCount = 0
      for (i in from until sessions.size) {
        val s = sessions[i]
        val state = s.state
        val attention = isUnread(s) || state == SessionState.waiting || state == SessionState.error
        if (attention || s.id == activeId) {
          val ids = kept ?: HashSet<String>().also { kept = it }
          ids += s.id
        }
        if (!attention && liveCount <= LIVE_KEEP && (state == SessionState.working || state == SessionState.background)) {
          if (++liveCount <= LIVE_KEEP) {
            val ids = live ?: ArrayList<String>(LIVE_KEEP).also { live = it }
            ids += s.id
          }
        }
      }
      if (liveCount > LIVE_KEEP || live == null) return kept
      return (kept ?: HashSet<String>(LIVE_KEEP)).apply { addAll(live) }
    }
  }
}

/** Position of a single-level fork branch row on its root's vertical trunk */
data class BranchLine(val first: Boolean, val last: Boolean, val parentTall: Boolean = false)

/** One root session with its single-level sub-branches (`packages/ui/chat/forkBranches.ts`) */
class ForkGroup(val root: SessionSummary, val branches: List<SessionSummary>) {
  val all: List<SessionSummary> = if (branches.isEmpty()) listOf(root) else buildList(1 + branches.size) { add(root); addAll(branches) }
}

private val FORK_PREFIXES = listOf(
  "Fork:", "分支：", "分支:", "フォーク：", "フォーク:", "포크：", "포크:",
  "Bifurcación:", "Abzweigung:", "Bifurcation :", "Bifurcation:", "Ответвление:",
)

/** Strip repeated leading fork prefixes ("Fork: ", "分支：", etc.) for sub-branch rows nested under their root */
fun stripForkPrefix(title: String, localizedPrefix: String = ""): String {
  val loc = localizedPrefix.trim()
  var out = title.trim()
  repeat(4) {
    val before = out
    if (loc.isNotEmpty() && out.startsWith(loc)) {
      out = out.removePrefix(loc).trimStart()
    }
    for (prefix in FORK_PREFIXES) {
      if (out.startsWith(prefix, ignoreCase = true)) {
        out = out.substring(prefix.length).trimStart()
      }
    }
    if (out == before) return out.ifEmpty { title }
  }
  return out.ifEmpty { title }
}

/** Metadata attached to a branch root row so the mobile list can render a fold toggle and folded rollup state */
data class BranchRootMeta(val count: Int, val folded: Boolean, val state: SessionState?, val unread: Boolean)

private fun rollupBranchState(all: List<SessionSummary>): Pair<SessionState?, Boolean> {
  var best: SessionState? = null
  var bestRank = Int.MAX_VALUE
  var bgUnread = false
  for (s in all) {
    val st = s.state ?: continue
    val rank = when (st) {
      SessionState.working -> 0
      SessionState.waiting -> 1
      SessionState.error -> 2
      SessionState.unread -> 3
      SessionState.background -> { if (s.unread == true) bgUnread = true; 4 }
      SessionState.unknown -> continue
    }
    if (rank < bestRank) {
      bestRank = rank
      best = st
    }
  }
  return best to (best == SessionState.background && bgUnread)
}

/** Whether [child] and [parent] share the same scope boundary (pin state, archive state, category, normalized project) */
private fun sameBranchScope(child: SessionSummary, parent: SessionSummary, projectOf: ((String) -> String)?): Boolean {
  if ((child.pinned == true) != (parent.pinned == true)) return false
  if ((child.archived == true) != (parent.archived == true)) return false
  if ((child.category ?: "") != (parent.category ?: "")) return false
  if (projectOf != null && projectOf(child.cwd) != projectOf(parent.cwd)) return false
  return true
}

/**
 * True when [session] still attaches to a live ancestor in [sessions] within the same scope boundary.
 * Once the root is deleted, archived, or moved out of scope, an orphaned branch behaves as a top-level session.
 */
fun hasLiveBranchRoot(session: SessionSummary?, sessions: List<SessionSummary>, projectOf: ((String) -> String)? = null): Boolean {
  val first = session?.branchOf ?: return false
  val byId = HashMap<String, SessionSummary>(sessions.size * 2)
  for (s in sessions) byId[s.id] = s
  val seen = HashSet<String>().apply { add(session.id) }
  var cur: String? = first
  while (cur != null) {
    if (!seen.add(cur)) return false
    val parent = byId[cur] ?: return false
    if (!sameBranchScope(session, parent, projectOf)) return false
    if (parent.branchOf == null) return true
    cur = parent.branchOf
  }
  return false
}

/** Group one bucket's ordered sessions into a single-level forest; orphans stay top-level rows */
fun groupForkBranches(sessions: List<SessionSummary>, projectOf: ((String) -> String)? = null): List<ForkGroup> {
  if (sessions.none { it.branchOf != null }) return sessions.map { ForkGroup(it, emptyList()) }
  val byId = HashMap<String, SessionSummary>(sessions.size * 2)
  val rank = HashMap<String, Int>(sessions.size * 2)
  sessions.forEachIndexed { i, s -> byId[s.id] = s; rank[s.id] = i }

  fun visibleRoot(s: SessionSummary): String? {
    val seen = HashSet<String>().apply { add(s.id) }
    var cur = s.branchOf
    var top: String? = null
    while (cur != null) {
      val parent = byId[cur] ?: break
      if (!sameBranchScope(s, parent, projectOf)) break
      if (!seen.add(cur)) return null
      top = cur
      cur = parent.branchOf
    }
    return top
  }

  val children = HashMap<String, ArrayList<SessionSummary>>()
  val roots = ArrayList<SessionSummary>()
  for (s in sessions) {
    val rootId = visibleRoot(s)
    if (rootId != null) {
      children.getOrPut(rootId) { ArrayList() }.add(s)
    } else {
      roots.add(s)
    }
  }
  return roots
    .map { root ->
      val group = ForkGroup(root, children[root.id].orEmpty())
      val first = group.all.minOfOrNull { rank[it.id] ?: Int.MAX_VALUE } ?: Int.MAX_VALUE
      group to first
    }
    .sortedBy { it.second }
    .map { it.first }
}

/** Flattened row entries yielded directly into LazyColumn so branches stay lazy with no inner Column */
sealed interface ProjectListEntry {
  val id: String

  data class Session(val session: SessionSummary, val branch: BranchLine?, val root: BranchRootMeta? = null) : ProjectListEntry {
    override val id: String get() = session.id
  }

  data class BranchMore(val rootId: String, val rest: List<SessionSummary>, val line: BranchLine) : ProjectListEntry {
    override val id: String get() = "branch-more:$rootId"
  }
}

private data class BranchCut(val rows: List<SessionSummary>, val rest: List<SessionSummary>, val canFold: Boolean)

/** Inner branch cut: strictly enforces [SessionListGroupRows.BRANCH_CAP], exempting only active and attention rows */
private fun cutBranchTail(branches: List<SessionSummary>, extra: Int, activeId: String?): BranchCut {
  val head = minOf(SessionListGroupRows.BRANCH_CAP, branches.size)
  val pageEnd = head + minOf(extra, branches.size - head)
  val attention: (SessionSummary) -> Boolean = { isUnread(it) || it.state == SessionState.waiting || it.state == SessionState.error }
  val beyond = branches.subList(pageEnd, branches.size)
  val kept = HashSet<String>()
  for (s in beyond) if (attention(s)) kept.add(s.id)
  if (activeId != null && beyond.any { it.id == activeId }) kept.add(activeId)
  val pageable = branches.subList(head, branches.size).filter { it.id !in kept }
  val rows = ArrayList<SessionSummary>(pageEnd + kept.size).apply {
    addAll(branches.subList(0, head))
    addAll(pageable.take(extra))
    for (s in beyond) if (s.id in kept) add(s)
  }
  return BranchCut(rows, pageable.drop(extra), pageable.isNotEmpty())
}

/** Flatten grouped trees into lazy list entries with per-root branch folding */
fun flattenForkGroupEntries(
  groups: List<ForkGroup>,
  branchExtra: Map<String, Int>,
  activeId: String?,
  foldedBranches: Set<String> = emptySet(),
  parentTall: Boolean = false,
): List<ProjectListEntry> {
  val out = ArrayList<ProjectListEntry>(groups.size * 2)
  for (g in groups) {
    if (g.branches.isEmpty()) {
      out.add(ProjectListEntry.Session(g.root, branch = null))
      continue
    }
    val folded = g.root.id in foldedBranches
    val (st, unread) = if (folded) rollupBranchState(g.all) else (null to false)
    out.add(ProjectListEntry.Session(g.root, branch = null, root = BranchRootMeta(g.branches.size, folded, st, unread)))
    if (folded) continue
    val bKey = "branch:${g.root.id}"
    val page = cutBranchTail(g.branches, branchExtra[bKey] ?: 0, activeId)
    val total = page.rows.size + if (page.canFold) 1 else 0
    page.rows.forEachIndexed { i, b ->
      out.add(ProjectListEntry.Session(b, branch = BranchLine(first = i == 0, last = i == total - 1, parentTall = parentTall)))
    }
    if (page.canFold) {
      out.add(ProjectListEntry.BranchMore(g.root.id, page.rest, BranchLine(first = page.rows.isEmpty(), last = true, parentTall = parentTall)))
    }
  }
  return out
}

/** Project one non-search bucket (by time, by agent, or ungrouped) into lazy branch entries without outer paging */
fun flatBranchEntries(
  sessions: List<SessionSummary>,
  branchExtra: Map<String, Int>,
  activeId: String?,
  foldedBranches: Set<String> = emptySet(),
  projectOf: (String) -> String,
): List<ProjectListEntry> {
  if (sessions.none { it.branchOf != null }) return sessions.map { ProjectListEntry.Session(it, branch = null) }
  return flattenForkGroupEntries(groupForkBranches(sessions, projectOf), branchExtra, activeId, foldedBranches, parentTall = true)
}

/** Whole-tree outer cut + per-root branch cap (`BRANCH_CAP = 2`) mirroring `ForkBranchTree.tsx` */
class SessionListGroupRows(
  sessions: List<SessionSummary>,
  perProject: Int,
  extra: Int,
  branchExtra: Map<String, Int>,
  activeId: String?,
  foldedBranches: Set<String> = emptySet(),
  projectOf: ((String) -> String)? = null,
) {
  val entries: List<ProjectListEntry>
  val rest: List<SessionSummary>
  val canFold: Boolean

  init {
    val groups = groupForkBranches(sessions, projectOf)
    val cut = if (groups.size <= perProject + 1) groups.size else perProject
    val head = minOf(cut, groups.size)
    val pageEnd = head + minOf(extra, groups.size - head)
    val attention: (SessionSummary) -> Boolean = { isUnread(it) || it.state == SessionState.waiting || it.state == SessionState.error }
    val groupAttention: (ForkGroup) -> Boolean = { it.all.any(attention) }
    val groupLive: (ForkGroup) -> Boolean = { g ->
      g.all.any { it.state == SessionState.working || it.state == SessionState.background } && !groupAttention(g)
    }
    val beyond = groups.subList(pageEnd, groups.size)
    val kept = HashSet<String>()
    val live = beyond.filter(groupLive)
    for (g in beyond) if (groupAttention(g)) kept.add(g.root.id)
    if (live.size <= 5) for (g in live) kept.add(g.root.id)
    beyond.firstOrNull { g -> g.all.any { it.id == activeId } }?.let { kept.add(it.root.id) }

    val pageable = groups.subList(head, groups.size).filter { it.root.id !in kept }
    val visibleGroups = ArrayList<ForkGroup>(pageEnd + kept.size).apply {
      addAll(groups.subList(0, head))
      addAll(pageable.take(extra))
      for (g in beyond) if (g.root.id in kept) add(g)
    }
    val hiddenGroups = pageable.drop(extra)
    rest = hiddenGroups.flatMap { it.all }
    canFold = pageable.isNotEmpty()
    entries = flattenForkGroupEntries(visibleGroups, branchExtra, activeId, foldedBranches)
  }

  companion object {
    const val BRANCH_CAP = 2
  }
}
