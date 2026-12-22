package cc.hotic.acpira.logic

import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.SessionFindOptions
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.UserTurn
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class SessionSearchTest {
  private val view = SessionView("s", title = "Window", turns = listOf(
    UserTurn(text = "Frame"),
    AgentTurn(blocks = listOf(TextBlock(markdown = "Framed frame"), ToolCallBlock(id = "t", target = "src/Window.kt\nraw body"))),
  ))

  private fun find(text: String, options: SessionFindOptions) =
    SessionSearch.snippet(view, SessionQuery(text, options, advanced = true), "Codex")

  @Test fun aReplyFilterDoesNotMatchAnIdenticalTitleOrUserMessage() {
    val reply = SessionFindOptions(source = "reply", wholeWord = true, matchCase = true)
    assertNull(find("Window", reply))
    assertNull(find("Frame", reply))
    assertEquals("Framed frame", find("frame", reply))
    assertEquals("", find("", reply))
    assertEquals("Frame", find("Frame", reply.copy(source = "user")))
  }

  @Test fun toolSearchOnlyUsesTargetLabelsAndTreatsPatternsAsLiteralText() {
    val tool = SessionFindOptions(source = "tool")
    assertEquals("src/Window.kt", find("Window", tool))
    assertNull(find("raw body", tool))
    assertNull(find("W.ndow", tool))
  }
}
