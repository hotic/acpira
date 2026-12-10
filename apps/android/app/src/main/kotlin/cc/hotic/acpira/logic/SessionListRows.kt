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
