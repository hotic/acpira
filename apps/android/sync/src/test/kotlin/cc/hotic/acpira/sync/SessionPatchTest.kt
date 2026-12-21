package cc.hotic.acpira.sync

import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.SessionPatch
import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.SidecarMsg
import cc.hotic.acpira.model.SubagentPatch
import cc.hotic.acpira.model.SubagentTranscript
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.TextStreamingDelta
import cc.hotic.acpira.model.ThoughtBlock
import cc.hotic.acpira.model.UserTurn
import cc.hotic.acpira.model.ViewEarlier
import cc.hotic.acpira.model.WireJson
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertSame

class SessionPatchTest {
  private val root = File(System.getProperty("acpira.root") ?: "../..")

  @Serializable private data class Step(val patch: SessionPatch? = null, val view: SessionView)
  @Serializable private data class Chain(val name: String, val first: SessionView, val steps: List<Step>)

  /**
   * test/fixtures/engine-patches.json (rust/crates/acpira-host/tests/engine/golden.rs): each recorded update sequence
   * streamed into a conversation; applied in order from the first whole view, every patch must reach the engine's view
   */
  @Test fun enginePatchesReachEveryView() {
    val chains = WireJson.decodeFromString(ListSerializer(Chain.serializer()), File(root, "test/fixtures/engine-patches.json").readText())
    assert(chains.size > 10)
    val shapes = HashSet<String>()
    for (chain in chains) {
      var current = chain.first
      chain.steps.forEachIndexed { i, step ->
        val patch = assertNotNull(step.patch, "${chain.name} step $i went whole")
        shapes += if (patch.keepBlocks == null) (if (patch.turns.isEmpty()) "head" else "turns") else "blocks"
        current = assertNotNull(applySessionPatch(current, patch), "${chain.name} step $i did not apply")
        assertEquals(step.view, current, "${chain.name} step $i")
      }
    }
    // The fixture keeps covering every way a patch carries the change
    assertEquals(setOf("head", "turns", "blocks"), shapes)
  }

  @Test fun aPatchAgainstAnotherRevAsksForTheWholeView() {
    val chain = WireJson.decodeFromString(ListSerializer(Chain.serializer()), File(root, "test/fixtures/engine-patches.json").readText()).first()
    val patch = chain.steps.first().patch!!
    assertNull(applySessionPatch(chain.first.copy(rev = (chain.first.rev ?: 0) + 7), patch))
    val feed = SessionFeed()
    feed.receive(HostMsg.Session(chain.first.copy(rev = -5)))
    assertEquals(SessionFeed.Outcome.Resync, feed.receive(HostMsg.Patch(patch)))
    // Asked once, until a whole view lands
    assertEquals(SessionFeed.Outcome.Unchanged, feed.receive(HostMsg.Patch(patch)))
  }

  private val reply = TextBlock(id = "reply", markdown = "初", streaming = true)
  private val kept = SessionView(
    id = "s", rev = -(1L shl 40), earlier = ViewEarlier(5, 2),
    turns = listOf(UserTurn(text = "ask"), AgentTurn(blocks = listOf(ThoughtBlock(text = "thinking"), reply))),
  )
  private val delta = SessionPatch(
    id = kept.id, base = kept.rev!!, view = kept.copy(rev = kept.rev!! + 1, turns = emptyList()),
    keep = 1, turns = listOf(AgentTurn()), keepBlocks = 2,
  )

  @Test fun deltasApplyToTheLastKeptTextAtAMirroredRevision() {
    val extra = TextBlock(markdown = "another block")
    val append = "続き👩‍💻\n\u0000"
    val next = assertNotNull(applySessionPatch(kept, delta.copy(textAppend = append, blocks = listOf(extra))))
    assertEquals(kept.rev!! + 1, next.rev)
    assertSame(kept.turns[0], next.turns[0])
    val blocks = (next.turns[1] as AgentTurn).blocks
    assertSame((kept.turns[1] as AgentTurn).blocks[0], blocks[0])
    assertEquals(reply.copy(markdown = reply.markdown + append), blocks[1])
    assertSame(extra, blocks[2])
    assertNull(applySessionPatch(next, delta))
  }

  @Test fun aStreamingDeltaCanRemoveStartOrExplicitlySealTheFlag() {
    var current = kept
    for ((flag, expected) in listOf(TextStreamingDelta.Remove to null, TextStreamingDelta.Start to true, TextStreamingDelta.Seal to false)) {
      current = assertNotNull(applySessionPatch(current, delta.copy(
        base = current.rev!!, view = delta.view.copy(rev = current.rev!! + 1), textStreaming = flag,
      )))
      assertEquals(reply.copy(streaming = expected), (current.turns.last() as AgentTurn).blocks.last())
    }
  }

  @Test fun aTextDeltaCanStampButNotOverwriteTheEndTime() {
    val next = assertNotNull(applySessionPatch(kept, delta.copy(textEndedAt = 0)))
    assertEquals(reply.copy(endedAt = 0.0), (next.turns.last() as AgentTurn).blocks.last())
    assertNull(applySessionPatch(next, delta.copy(base = next.rev!!, textEndedAt = 1)))
    assertNull(applySessionPatch(kept, delta.copy(textEndedAt = 1L shl 53)))
  }

  @Test fun eachTextDeltaNeedsAtLeastOneKeptBlockAndATextTarget() {
    for (p in listOf(delta.copy(textAppend = ""), delta.copy(textStreaming = TextStreamingDelta.Remove), delta.copy(textEndedAt = 0))) {
      for (keep in listOf(null, -1, 0, 1, 3)) assertNull(applySessionPatch(kept, p.copy(keepBlocks = keep)))
      assertNull(applySessionPatch(kept, p.copy(turns = listOf(UserTurn(text = "not an agent head")))))
    }
  }

  @Test fun windowOffsetsMustMatchEvenWhenTheRevisionMatches() {
    assertNotNull(applySessionPatch(kept, delta))
    for (offset in listOf(null, ViewEarlier(4, 2), ViewEarlier(5, 1))) {
      assertNull(applySessionPatch(kept, delta.copy(view = delta.view.copy(earlier = offset))))
    }
    val whole = kept.copy(earlier = null)
    val zero = delta.copy(view = delta.view.copy(earlier = ViewEarlier()))
    assertNull(applySessionPatch(whole, zero))
    assertNotNull(applySessionPatch(whole, zero.copy(view = zero.view.copy(earlier = null))))
    assertNotNull(applySessionPatch(whole.copy(earlier = ViewEarlier()), zero))
  }

  @Test fun selectOnlyPreviewsACachedAndSettledSession() {
    val views = SessionViews()
    val running = kept.copy(id = "running", running = true)
    val other = kept.copy(id = "other")
    views.reset(running)
    views.whole(kept)
    views.whole(other)
    assertNull(views.select("missing"))
    assertNull(views.select(running.id))
    for (state in listOf(SessionState.working, SessionState.waiting, SessionState.unread)) {
      assertNull(views.select(kept.id, SessionSummary(kept.id, state = state)))
    }
    assertNull(views.select(kept.id, SessionSummary(kept.id, state = SessionState.background, unread = true)))
    assertNull(views.current)
    assertNull(views.catchingUp)
    assertSame(kept, views.select(kept.id, SessionSummary(kept.id, state = SessionState.background)))
    assertEquals(kept.id, views.catchingUp)
  }

  @Test fun switchingBackToRunningAWaitsForCatchUpEvenIfBWasNotCached() {
    val running = kept.copy(running = true)
    val other = kept.copy(id = "other")
    for (cached in listOf(true, false)) {
      val feed = SessionFeed()
      if (cached) feed.receive(HostMsg.Session(other))
      feed.receive(HostMsg.Session(running))
      assertEquals(other.takeIf { cached }, feed.select(other.id))
      val append = delta.copy(textAppend = " new", view = delta.view.copy(running = true))
      assertEquals(SessionFeed.Outcome.Unchanged, feed.receive(HostMsg.Patch(append)), "late A updates its off-screen base")
      assertNull(feed.select(running.id, SessionSummary(running.id, state = SessionState.working)))
      assertNull(feed.views.current)
      val updated = append.copy(base = append.view.rev!!, view = append.view.copy(rev = append.view.rev!! + 1))
      assertEquals(SessionFeed.Outcome.Show(applySessionPatch(applySessionPatch(running, append), updated)!!), feed.receive(HostMsg.Patch(updated)))
    }
  }

  @Test fun leavingAForTheListClearsItsPreviewButKeepsItsPatchBase() {
    val feed = SessionFeed()
    val other = kept.copy(id = "other")
    feed.receive(HostMsg.Session(kept))
    feed.receive(HostMsg.Session(other))
    assertSame(kept, feed.select(kept.id))
    assertEquals(kept.id, feed.views.catchingUp)
    feed.leave()
    assertNull(feed.views.current)
    assertNull(feed.views.catchingUp)
    assertEquals(listOf(kept.id, other.id), feed.views.kept)
    val inFlight = kept.copy(rev = kept.rev!! + 1, running = true)
    assertEquals(SessionFeed.Outcome.Unchanged, feed.receive(HostMsg.Session(inFlight)))
    assertNull(feed.select(kept.id, SessionSummary(kept.id, state = SessionState.working)))
    val catchUp = delta.copy(base = inFlight.rev!!, textAppend = " while away", view = delta.view.copy(rev = inFlight.rev!! + 1, running = true))
    assertEquals(SessionFeed.Outcome.Show(applySessionPatch(inFlight, catchUp)!!), feed.receive(HostMsg.Patch(catchUp)))
  }

  @Test fun integralKeepBlocksFormsApplyTheSamePatchWithoutAResync() {
    val fields = WireJson.encodeToJsonElement(SessionPatch.serializer(), delta.copy(keepBlocks = 1)).jsonObject
    val expected = assertNotNull(applySessionPatch(kept, delta.copy(keepBlocks = 1)))
    for (number in listOf("1", "1e0", "1.0")) {
      val patch = JsonObject(fields + ("keepBlocks" to WireJson.parseToJsonElement(number)))
      val raw = """{"type":"hostMessage","viewId":"v","message":{"type":"sessionPatch","patch":$patch}}"""
      val message = assertIs<SidecarMsg.HostMessage>(SidecarMsg.decode(raw)).message
      val feed = SessionFeed()
      feed.receive(HostMsg.Session(kept))
      assertEquals(SessionFeed.Outcome.Show(expected), feed.receive(assertIs<HostMsg.Patch>(message)), number)
    }
  }

  @Test fun malformedDeltasResyncOnceWithoutAdvancingTheHeldRevision() {
    val serial = SessionPatch.serializer()
    val fields = WireJson.encodeToJsonElement(serial, delta).jsonObject
    fun message(key: String, value: String): HostMsg {
      val patch = JsonObject(fields + (key to WireJson.parseToJsonElement(value)))
      val raw = """{"type":"hostMessage","viewId":"v","message":{"type":"sessionPatch","patch":$patch}}"""
      return assertIs<SidecarMsg.HostMessage>(SidecarMsg.decode(raw)).message
    }
    val feed = SessionFeed()
    for (field in listOf("textAppend", "textStreaming", "textEndedAt")) {
      feed.receive(HostMsg.Session(kept))
      val bad = assertIs<HostMsg.Patch>(message(field, "null"))
      assertNull(applySessionPatch(kept, bad.patch))
      assertEquals(SessionFeed.Outcome.Resync, feed.receive(bad))
      assertEquals(SessionFeed.Outcome.Unchanged, feed.receive(bad))
      assertSame(kept, feed.views.current)
    }
    feed.receive(HostMsg.Session(kept))
    val fractional = assertIs<HostMsg.MalformedSessionUpdate>(message("keepBlocks", "1.5"))
    assertEquals(SessionFeed.Outcome.Resync, feed.receive(fractional))
    assertEquals(SessionFeed.Outcome.Unchanged, feed.receive(fractional))
    assertSame(kept, feed.views.current)
    val full = kept.copy(rev = kept.rev!! + 2)
    assertEquals(SessionFeed.Outcome.Show(full), feed.receive(HostMsg.Session(full)))
    val valid = delta.copy(base = full.rev!!, view = full.copy(rev = full.rev!! + 1, turns = emptyList()), textAppend = " fresh")
    assertEquals(SessionFeed.Outcome.Show(applySessionPatch(full, valid)!!), feed.receive(HostMsg.Patch(valid)))
  }

  @Test fun anUndecodableEarlierChunkResyncsOnceInsteadOfLosingTheWindowBoundary() {
    val feed = SessionFeed()
    feed.receive(HostMsg.Session(kept))
    val raw = """{"type":"hostMessage","viewId":"v","message":{"type":"sessionEarlier","chunk":
      {"id":"s","from":{"turns":1.5}}}}"""
    val bad = assertIs<SidecarMsg.HostMessage>(SidecarMsg.decode(raw)).message
    assertEquals(SessionFeed.Outcome.Resync, feed.receive(bad))
    assertEquals(SessionFeed.Outcome.Unchanged, feed.receive(bad))
    assertSame(kept, feed.views.current)
  }

  @Test fun subagentPatchAppliesIncrementallyAndRejectsMismatchedBase() {
    val base = SubagentTranscript(
      rev = 5,
      running = true,
      turns = listOf(
        UserTurn(text = "round 1"),
        AgentTurn(blocks = listOf(TextBlock(markdown = "answer 1"))),
        UserTurn(text = "round 2"),
        AgentTurn(blocks = listOf(TextBlock(markdown = "hello", streaming = true))),
      ),
    )
    val patch = SubagentPatch(
      sessionId = "s1",
      subagentId = "n2",
      base = 5,
      rev = 6,
      running = false,
      keep = 3,
      turns = listOf(AgentTurn(blocks = emptyList())),
      keepBlocks = 1,
      blocks = emptyList(),
      textAppend = " world",
      textStreaming = TextStreamingDelta.Seal,
      textEndedAt = 42,
    )
    val next = assertNotNull(applySubagentPatch(base, patch))
    assertEquals(6L, next.rev)
    assertEquals(false, next.running)
    assertSame(base.turns[0], next.turns[0])
    assertSame(base.turns[1], next.turns[1])
    assertSame(base.turns[2], next.turns[2])
    val lastText = assertIs<TextBlock>(assertIs<AgentTurn>(next.turns[3]).blocks.single())
    assertEquals("hello world", lastText.markdown)
    assertEquals(false, lastText.streaming)
    assertEquals(42.0, lastText.endedAt)
    assertNull(applySubagentPatch(base, patch.copy(base = 4)))
  }
}
