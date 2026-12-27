package cc.hotic.acpira.store

import cc.hotic.acpira.logic.Markdown
import cc.hotic.acpira.logic.MdBlock
import cc.hotic.acpira.logic.MdInline
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.Draft
import cc.hotic.acpira.model.ForkOrigin
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.TextContext
import cc.hotic.acpira.model.TurnStop
import cc.hotic.acpira.model.UserTurn
import cc.hotic.acpira.model.ViewEarlier
import cc.hotic.acpira.model.WebviewMsg
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlinx.serialization.json.jsonObject

class BranchActionsTest {
  private val reply = AgentTurn(stop = TurnStop.end_turn)
  private val view = SessionView("child", title = "  Research  ", earlier = ViewEarlier(4, 0, 3, true),
    turns = listOf(reply, UserTurn(auto = true), reply, reply), forkedFrom = ForkOrigin("parent", 4))

  @Test fun linksResumeFromTheWindow() {
    assertEquals("acpira://session/child?turn=3", view.replyLink(6))
    assertEquals("acpira://session/child?turn=4", view.replyLink(7))
    val paragraph = Markdown.parse(view.replyLink(7) + "。").single() as MdBlock.Paragraph
    assertEquals(view.replyLink(7), (paragraph.inlines.first() as MdInline.Link).url)
    assertEquals(7, view.linkedIndex(4))
    assertEquals(-1, view.linkedIndex(3))
    assertNull(view.linkedIndex(8))
    assertEquals("acpira://session/child", view.copy(earlier = ViewEarlier(4)).replyLink(6))
  }

  @Test fun quoteOnlyReachesTheRequestedChild() {
    assertEquals(Draft.Quote("excerpt"), view.branchQuote("parent", 4, " excerpt ")?.draft)
    assertNull(view.branchQuote("root", 4, "excerpt"))
    assertNull(view.branchQuote("parent", 6, "excerpt"))
  }

  @Test fun routesToDirectParentAndPreservesDraft() {
    val summaries = listOf(SessionSummary("child", branchOf = "root"), SessionSummary("root"), SessionSummary("parent")).associateBy { it.id }
    assertEquals("parent", view.handoffParent(6, summaries::get))
    assertNull(view.handoffParent(4, summaries::get))
    assertNull(view.copy(running = true).handoffParent(7, summaries::get))
    assertNull(view.handoffParent(6) { SessionSummary(it) })
    assertEquals("root", view.handoffParent(6, (summaries - "parent")::get))
    val draft = ChatDraft()
    draft.text = "keep"
    draft.staged = listOfNotNull(view.branchQuote("parent", 4, "earlier"))
    repeat(2) { draft.stageHandoff(view, 6, "result", "From sub-session") }
    assertEquals("keep", draft.text)
    assertEquals(2, draft.staged.size)
    assertEquals(Draft.Text("Research", "result", TextContext("acpira.sideChat", "From sub-session", "acpira://session/child?turn=3")), draft.staged.last().draft)
    val direct = WebviewMsg.SideChat("parent", "h", "child", 6, "result").toJson()
    assertEquals("""{"action":"handoff","id":"child","turnIndex":6,"text":"result"}""", direct["op"]!!.jsonObject.toString())
  }
}
