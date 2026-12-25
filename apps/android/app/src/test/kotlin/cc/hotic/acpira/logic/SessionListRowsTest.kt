package cc.hotic.acpira.logic

import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class SessionListRowsTest {
  @Test fun nestedForkAndMoreGuttersFoldTheVisibleRootAndKeepItsWaitingMark() {
    val sessions = listOf(
      SessionSummary("nested", branchOf = "child", state = SessionState.waiting),
      SessionSummary("child", branchOf = "root"),
      SessionSummary("older", branchOf = "root"),
      SessionSummary("root"), SessionSummary("other"),
    )
    fun rows(folded: Set<String>) = flatBranchEntries(sessions, emptyMap(), null, folded) { it }
    val open = rows(emptySet())
    assertEquals(listOf("root", "nested", "child", "branch-more:root", "other"), open.map { it.id })
    val gutter = requireNotNull((open[1] as ProjectListEntry.Session).branch)
    val more = (open[3] as ProjectListEntry.BranchMore).line
    for (target in listOf(gutter.rootId, more.rootId)) {
      val closed = rows(setOf(target))
      assertEquals(listOf("root", "other"), closed.map { it.id })
      assertEquals(SessionState.waiting, (closed.first() as ProjectListEntry.Session).root?.state)
    }
  }

  @Test fun pagingKeepsAttentionAndTheActiveSessionBeyondTheLiveCap() {
    val head = SessionSummary("head")
    val more = SessionSummary("more")
    val live = List(6) { SessionSummary("live-$it", state = SessionState.working) }
    val waiting = SessionSummary("waiting", state = SessionState.waiting)
    val unread = SessionSummary("unread", state = SessionState.background, unread = true)
    val error = SessionSummary("error", state = SessionState.error)
    val sessions = listOf(head, more) + live + listOf(waiting, unread, error)
    val capped = SessionListRows(sessions, cut = 1, extra = 1, activeId = live.last().id)
    assertEquals(listOf(head, more, live.last(), waiting, unread, error), capped.rows)
    assertEquals(live.dropLast(1), capped.rest)
    assertTrue(capped.canFold)

    val belowCap = SessionListRows(sessions - live.first(), cut = 1, extra = 1, activeId = null)
    assertEquals(sessions - live.first(), belowCap.rows)
    assertTrue(belowCap.rest.isEmpty())
    assertTrue(belowCap.canFold, "the paged-out row can still be folded")
  }

  @Test fun anAlreadyVisibleActiveRowDoesNotChangeTheOrder() {
    val sessions = List(8) { SessionSummary("s$it") }
    val page = SessionListRows(sessions, cut = 3, extra = 2, activeId = "s0")
    assertEquals(sessions.take(5), page.rows)
    assertEquals(sessions.drop(5), page.rest)
    val all = SessionListRows(sessions, cut = 10, extra = 0, activeId = "s0")
    assertEquals(sessions, all.rows)
    assertTrue(all.rest.isEmpty())
    assertFalse(all.canFold)
  }
}
