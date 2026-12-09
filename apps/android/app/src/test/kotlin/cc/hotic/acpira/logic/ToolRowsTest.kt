package cc.hotic.acpira.logic

import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.ToolKind
import org.junit.Test
import kotlin.test.assertEquals

/** Computer-use and schedule rows (packages/ui chat/computerTools.ts, scheduleTime.ts, apps/ios LogicTests) */
class ToolRowsTest {
  private fun computer(id: String, verb: String, target: String?) =
    ToolCallBlock(id = id, kind = ToolKind.other, verb = "x", verbKey = "verb.$verb", target = target)

  @Test fun computerCallsOnOneAppShareAHeadAndAnActReadsAsItsSteps() {
    val act = computer("c2", "computerAct", "Chrome\nkey \"cmd+t\", wait, type \"say \\\"hi\\\"\"")
    val items = groupProcess(listOf(computer("c0", "computerApps", null), computer("c1", "computerObserve", "Chrome"), act, computer("c3", "computerSee", "Notes")))
    // Listing apps names none and another app starts another run
    assertEquals(listOf("c0", "c1", "c3"), items.map { it.id })
    val group = items[1] as ProcessItem.Group
    assertEquals(GroupKind.computer, group.kind)
    assertEquals(listOf("c1", "c2"), group.blocks.map { it.id })
    assertEquals("Chrome", computerApp(act))
    assertEquals(listOf(ComputerStep("key", "cmd+t"), ComputerStep("wait"), ComputerStep("type", "say \"hi\"")), computerSteps(act))
  }

  @Test fun scheduleMetaReadsTimersAndCommonCadences() {
    assertEquals(ScheduleMeta(t("schedule.in", "time" to t("turns.elapsed.ms", "m" to 1, "s" to 30))), formatScheduleMeta("90s"))
    assertEquals(t("schedule.everyM", "m" to 5), formatScheduleMeta("*/5 * * * *").text)
    assertEquals(t("schedule.hourly"), formatScheduleMeta("0 * * * *").text)
    assertEquals(t("schedule.everyH", "h" to 2), formatScheduleMeta("0 */2 * * *").text)
    assertEquals(t("schedule.daily", "time" to "09:00"), formatScheduleMeta("0 9 * * *").text)
    // A cadence with no words for it stays as written
    assertEquals(ScheduleMeta("0 9 * * 1-5", mono = true), formatScheduleMeta("0 9 * * 1-5"))
  }

  @Test fun mcpVerbAndPrettyJsonBody() {
    val mcp = ToolCallBlock(id = "m1", kind = ToolKind.other, verb = "Call", mcpServer = "work", target = "Bash")
    assertEquals(t("fold.done", "verb" to t("verb.call")), toolVerb(mcp))
    assertEquals("{\n  \"stdout\": \"hi\",\n  \"stderr\": \"\"\n}", prettyJsonBody("""{"stdout":"hi","stderr":""}"""))
    assertEquals("plain text", prettyJsonBody("plain text"))
    assertEquals("{\"stdout\":\"cut", prettyJsonBody("{\"stdout\":\"cut"))
  }
}
