package cc.hotic.acpira.logic

import cc.hotic.acpira.model.AgentBlock
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.CompactionBlock
import cc.hotic.acpira.model.SubagentPatch
import cc.hotic.acpira.model.SubagentSummary
import cc.hotic.acpira.model.SubagentTranscript
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.TextStreamingDelta
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.ToolKind
import cc.hotic.acpira.model.TurnStop
import cc.hotic.acpira.model.UserTurn
import cc.hotic.acpira.model.WebviewMsg
import cc.hotic.acpira.model.WireJson
import cc.hotic.acpira.model.blockId
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/**
 * logic/Subagents.kt: the delegation placement (processGroups.ts / planSections.ts), the tree walks and the observe
 * bookkeeping the inspector relies on. Mirrors apps/ios SubagentTests.swift (the label suite needs the dictionaries,
 * which only the app's assets carry)
 */
class SubagentsTest {
  private fun node(id: String, parent: String? = null, turn: Int = 1, state: String = "running", extra: String = ""): SubagentSummary {
    val p = parent?.let { ""","parentId":"$it"""" } ?: ""
    return WireJson.decodeFromString(
      SubagentSummary.serializer(),
      """{"id":"$id"$p,"turnIndex":$turn,"visibility":"session","state":"$state","stateSource":"agent","announcedAt":1000$extra}""",
    )
  }

  private fun block(json: String): AgentBlock = WireJson.decodeFromString(AgentBlock.S, json)

  private fun delegation(id: String, child: String) =
    block("""{"type":"tool_call","id":"$id","kind":"other","verb":"Task","status":"completed","subagentId":"$child"}""")

  private fun edit(id: String) =
    block("""{"type":"tool_call","id":"$id","kind":"edit","verb":"Edit","status":"completed","target":"a.ts","locations":[{"path":"/w/a.ts"}]}""")

  private val prose = block("""{"type":"text","id":"x1","markdown":"done"}""")

  @Test fun nodesSitUnderTheNearestPlacedAncestor() {
    val a = node("a"); val c = node("c", "a"); val e = node("e", "c"); val b = node("b")
    val orphan = node("o", "elsewhere")
    val blocks = listOf(edit("e1"), delegation("t-a", "a"), delegation("t-c", "c"), delegation("t-ghost", "ghost"))
    val placed = delegatedIds(blocks, listOf(a, c, e, b, orphan))
    // A delegation whose node the turn does not hold places nothing
    assertEquals(setOf("a", "c"), placed)
    val placement = placeNodes(listOf(a, c, e, b, orphan), placed)
    assertEquals(listOf("a"), placement.byId["a"]?.map { it.id })
    assertEquals(listOf("c", "e"), placement.byId["c"]?.map { it.id })
    assertEquals(listOf("b", "o"), placement.rest.map { it.id })
  }

  @Test fun aParentCycleEndsInTheRest() {
    val placement = placeNodes(listOf(node("x", "y"), node("y", "x")), emptySet())
    assertTrue(placement.byId.isEmpty())
    assertEquals(listOf("x", "y"), placement.rest.map { it.id })
  }

  @Test fun rootRowsKeepChildrenOfAnotherTurnsParent() {
    assertEquals(listOf("a", "o"), rootRows(listOf(node("a"), node("c", "a"), node("o", "elsewhere"))).map { it.id })
  }

  @Test fun aDelegationRowStaysOncePerPlacedNode() {
    val blocks = listOf(delegation("t1", "a"), delegation("t1-again", "a"), delegation("t2", "b"), prose)
    assertEquals(listOf("t1", "x1"), splitPlanSections(blocks, setOf("a")).flatMap { it.blocks }.mapNotNull { it.blockId })
    // Nothing placed: no delegation row draws as a tool
    assertEquals(listOf("x1"), splitPlanSections(blocks, emptySet()).flatMap { it.blocks }.mapNotNull { it.blockId })
  }

  @Test fun treeWalksSurviveCyclesAndMissingParents() {
    val all = listOf(node("a"), node("b", "a"), node("c", "b"), node("o", "gone"), node("x", "y"), node("y", "x"))
    assertEquals(2, descendantCount("a", all))
    assertEquals(1, descendantCount("x", all))
    assertEquals(listOf("a", "b", "c"), breadcrumb("c", all).map { it.id })
    assertEquals(listOf("y", "x"), breadcrumb("x", all).map { it.id })
    val flat = flattenTree(all)
    assertEquals(listOf("a", "b", "c", "o", "x", "y"), flat.map { it.first.id })
    assertEquals(listOf(0, 1, 2, 0, 0, 1), flat.map { it.second })
  }

  @Test fun parkedChildIsIdleOnlyWhileRunning() {
    assertTrue(isIdle(node("idle", extra = ""","idle":true""")))
    assertTrue(!isIdle(node("done", state = "completed", extra = ""","idle":true""")))
  }

  @Test fun followingAnotherChildEndsThePreviousOneFirst() {
    var feed = SubagentFeed()
    fun step(r: Pair<SubagentFeed, List<WebviewMsg>>): List<WebviewMsg> { feed = r.first; return r.second }
    assertEquals(listOf<WebviewMsg>(WebviewMsg.ObserveSubagent("s", "a")), step(feed.observe("s", "a")))
    assertTrue(step(feed.observe("s", "a")).isEmpty())
    assertEquals(
      listOf(WebviewMsg.UnobserveSubagent("s", "a"), WebviewMsg.ObserveSubagent("s", "b")),
      step(feed.observe("s", "b")),
    )
    // The first page leaving after the second one came must not end the second's observation
    assertTrue(step(feed.unobserve("s", "a")).isEmpty())
    assertEquals(SubagentFeed.Key("s", "b"), feed.observed)
    assertEquals(listOf<WebviewMsg>(WebviewMsg.UnobserveSubagent("s", "b")), step(feed.unobserve("s", "b")))
    assertTrue(step(feed.unobserve("s", "b")).isEmpty())
  }

  @Test fun anOlderPushNeverReplacesANewerOne() {
    var feed = SubagentFeed()
    val kept = listOf(2L, 1L, 2L, 3L).map { rev ->
      feed.receive("s", "a", SubagentTranscript(rev, true, emptyList()))?.also { feed = it } != null
    }
    assertEquals(listOf(true, false, false, true), kept)
    assertEquals(3L, feed.transcript("s", "a")?.rev)
  }

  @Test fun followingAChildOfAnotherSessionDropsTheOldSessionsTranscripts() {
    var feed = SubagentFeed().observe("s", "a").first
    feed = feed.receive("s", "a", SubagentTranscript(1, true, emptyList()))!!
    feed = feed.receive("s", "b", SubagentTranscript(1, true, emptyList()))!!
    feed = feed.observe("s", "b").first
    assertNotNull(feed.transcript("s", "a"))
    feed = feed.observe("t", "x").first
    assertNull(feed.transcript("s", "a"))
    assertNull(feed.transcript("s", "b"))
    // A reconnect renews only the followed child's own session
    assertEquals(WebviewMsg.ObserveSubagent("t", "x"), feed.renewal("t"))
    assertNull(feed.renewal("s"))
  }

  // packages/shared/test/subagent-plain-line.test.ts
  @Test fun firstPlainLineDropsInlineMarksFromAPreviewLine() {
    assertEquals("结论：建议暂缓合入。正常的旧版 DPA", firstPlainLine("结论：**建议暂缓合入**。正常的旧版 DPA"))
    assertEquals("Summary", firstPlainLine("\n\n## Summary\nmore"))
    assertEquals("done cargo test and ok see docs", firstPlainLine("- [x] done `cargo test` and *ok* see [docs](http://x)"))
    assertEquals("fn main", firstPlainLine("```rust\nfn main"))
    assertEquals("a_b_c snake_case 2*3*4", firstPlainLine("a_b_c snake_case 2*3*4"))
    assertEquals("old new bold", firstPlainLine("~~old~~ new __bold__"))
    assertNull(firstPlainLine("---\n\n"))
    assertEquals("OK then", shownReports("(Acpira) done\n\n## GPT (codex)\n\n**OK** then").first().line)
  }

  @Test fun wakeLeadSeparatesProcessHeadFromProseAndOtherRows() {
    assertEquals(WakeLead.ProcessHead, wakeLead(AgentTurn(blocks = emptyList()), running = true))
    val withTool = AgentTurn(
      blocks = listOf(
        ToolCallBlock(id = "t1", kind = ToolKind.read, verb = "Read"),
        TextBlock(markdown = "all done"),
      ),
      stop = TurnStop.end_turn,
    )
    assertEquals(WakeLead.ProcessHead, wakeLead(withTool, running = false))
    assertEquals(WakeLead.Prose, wakeLead(AgentTurn(blocks = listOf(TextBlock(markdown = "plain reply")), stop = TurnStop.end_turn)))
    val withOpening = AgentTurn(
      blocks = listOf(
        TextBlock(markdown = "opening note"),
        ToolCallBlock(id = "t1", kind = ToolKind.read, verb = "Read"),
        TextBlock(markdown = "all done"),
      ),
      stop = TurnStop.end_turn,
    )
    assertEquals(WakeLead.Prose, wakeLead(withOpening, running = false))
    assertEquals(WakeLead.ProcessHead, wakeLead(withOpening, running = false, hidden = setOf(StepKind.commentary)))
    assertEquals(
      WakeLead.Row,
      wakeLead(AgentTurn(blocks = listOf(CompactionBlock(id = "c1")), stop = TurnStop.end_turn)),
    )
  }

  @Test fun subagentPatchAppliesIncrementallyAndResyncsOnceOnMismatch() {
    var feed = SubagentFeed().observe("s", "a").first
    val initial = SubagentTranscript(
      rev = 2,
      running = true,
      turns = listOf(UserTurn(text = "r1"), AgentTurn(blocks = listOf(TextBlock(markdown = "hi", streaming = true)))),
    )
    feed = feed.receive("s", "a", initial)!!
    val patch = SubagentPatch(
      sessionId = "s", subagentId = "a", base = 2, rev = 3, running = false, keep = 1,
      turns = listOf(AgentTurn(blocks = emptyList())), keepBlocks = 1, blocks = emptyList(),
      textAppend = "!", textStreaming = TextStreamingDelta.Seal, textEndedAt = 10,
    )
    val (after, resync1) = feed.receivePatch(patch)
    feed = after
    assertNull(resync1)
    assertEquals(3L, feed.transcript("s", "a")?.rev)
    assertEquals("hi!", (feed.transcript("s", "a")?.turns?.last() as AgentTurn).blocks.single().let { (it as TextBlock).markdown })

    val gap = patch.copy(base = 9, rev = 10)
    val (afterGap, resync2) = feed.receivePatch(gap)
    feed = afterGap
    assertEquals(WebviewMsg.ObserveSubagent("s", "a"), resync2)
    val (_, resync3) = feed.receivePatch(gap)
    assertNull(resync3)
  }
}
