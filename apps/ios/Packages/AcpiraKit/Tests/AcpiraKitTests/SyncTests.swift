import AcpiraModels
@testable import AcpiraSync
@testable import AcpiraUI
import Foundation
import Synchronization
import Testing

/// A view of session `id` at `rev` whose turns are user prompts with these ids
private func view(_ id: String, _ rev: Int, _ prompts: [String]) throws -> SessionView {
  let turns = prompts.map { #"{"role":"user","id":"\#($0)","text":"\#($0)"}"# }.joined(separator: ",")
  return try JSONDecoder().decode(SessionView.self, from: Data(#"{"id":"\#(id)","agent":"fake","rev":\#(rev),"turns":[\#(turns)]}"#.utf8))
}

private func agent(_ markdown: [String]) throws -> Turn {
  let blocks = markdown.map { #"{"type":"text","markdown":"\#($0)"}"# }.joined(separator: ",")
  return try JSONDecoder().decode(Turn.self, from: Data(#"{"role":"agent","blocks":[\#(blocks)]}"#.utf8))
}

private func prompts(_ v: SessionView) -> [String] {
  v.turns.map { if case .user(let u) = $0 { u.id ?? "" } else { "" } }
}

/// A patch that keeps the base's first `keep` turns and appends user prompts
private func patch(_ id: String, base: Int, rev: Int, keep: Int, _ added: [String]) throws -> SessionPatch {
  SessionPatch(id: id, base: base, view: try view(id, rev, []), keep: keep, turns: try view(id, rev, added).turns)
}

private extension SessionPush {
  var shown: SessionView? { if case .show(let v) = self { v } else { nil } }
}

/// packages/shared/sessionPatch.ts against the patches the engine really sends
struct SessionPatchTests {
  @Test func lastKeptTextReceivesOnlyTheRequestedChanges() throws {
    let rev = -(1 << 40)
    var base = try view("s", rev, [])
    let before = TextBlock(markdown: "keep", id: "first")
    let changed = TextBlock(markdown: "cafe", id: "reply")
    base.turns = [.agent(AgentTurn(blocks: [.text(before), .text(changed), .text(before)]))]
    base.earlier = ViewEarlier(turns: 2, blocks: 3)
    var head = base
    head.rev = rev + 1; head.turns = []
    var delta = SessionPatch(id: "s", base: rev, view: head, keep: 0, turns: [try agent([])], keepBlocks: 2,
                             blocks: [.text(before)], textAppend: "\u{301}", textStreaming: .streaming, textEndedAt: 119)
    func applied(_ patch: SessionPatch) throws -> TextBlock {
      let result = try #require(applySessionPatch(base, patch))
      #expect(result.rev == rev + 1)
      guard case .agent(let turn)? = result.turns.first, turn.blocks.count == 3,
            case .text(let text) = turn.blocks[1] else { throw CocoaError(.coderInvalidValue) }
      #expect(turn.blocks.first == .text(before) && turn.blocks.last == .text(before))
      return text
    }
    let text = try applied(delta)
    #expect(text.markdown.utf8.elementsEqual("cafe\u{301}".utf8))
    #expect(text.id == "reply" && text.streaming == true && text.endedAt == 119)
    base.turns = [.agent(AgentTurn(blocks: [.text(before), .text(text)]))]
    #expect(applySessionPatch(base, delta) == nil)
    delta.textEndedAt = nil; delta.textAppend = nil; delta.textStreaming = .remove
    #expect(try applied(delta).streaming == nil)
    delta.textStreaming = .sealed
    #expect(try applied(delta).streaming == false)
    #expect(try applied(delta).endedAt == 119)
    delta.view.earlier = ViewEarlier(turns: 2, blocks: 2)
    #expect(applySessionPatch(base, delta) == nil)
    delta.view.earlier = base.earlier
    for keep in [nil, 0, -1, 3] as [Int?] {
      delta.keepBlocks = keep
      #expect(applySessionPatch(base, delta) == nil)
    }
    delta.keepBlocks = 1
    base.turns = [.agent(AgentTurn(blocks: [.thought(ThoughtBlock(text: "thinking"))]))]
    #expect(applySessionPatch(base, delta) == nil)
  }


  /// test/fixtures/engine-patches.json (rust/crates/acpira-host/tests/engine/golden.rs): each recorded update sequence
  /// streamed into a conversation; applied in order from the first whole view, every patch must reach the engine's view
  @Test func enginePatchesReachEveryView() throws {
    struct Step: Decodable { var patch: SessionPatch?; var view: SessionView }
    struct Chain: Decodable { var name: String; var first: SessionView; var steps: [Step] }
    let data = try Data(contentsOf: ContractTests.root.appending(path: "test/fixtures/engine-patches.json"))
    let chains = try JSONDecoder().decode([Chain].self, from: data)
    #expect(chains.count > 10)
    var shapes = Set<String>()
    for chain in chains {
      var current = chain.first
      for (i, step) in chain.steps.enumerated() {
        let patch = try #require(step.patch, "\(chain.name) step \(i) went whole")
        shapes.insert(patch.keepBlocks == nil ? (patch.turns.isEmpty ? "head" : "turns") : "blocks")
        current = try #require(applySessionPatch(current, patch), "\(chain.name) step \(i) did not apply")
        #expect(current == step.view, "\(chain.name) step \(i)")
      }
    }
    // The fixture keeps covering every way a patch carries the change
    #expect(shapes == ["head", "turns", "blocks"])
  }

  @Test func aStreamedChunkKeepsTheBaseBlocks() throws {
    var current = try view("s", 1, ["u1"])
    current.turns.append(try agent(["x", "y"]))
    let chunk = try JSONDecoder().decode(AgentBlock.self, from: Data(#"{"type":"text","markdown":"yz"}"#.utf8))
    let p = SessionPatch(id: "s", base: 1, view: try view("s", 2, []), keep: 1, turns: [try agent([])], keepBlocks: 1, blocks: [chunk])
    let next = try #require(applySessionPatch(current, p))
    #expect(next.rev == 2)
    #expect(next.turns.count == 2)
    #expect(next.turns[1] == (try agent(["x", "yz"])))
  }

  @Test func textDeltaUpdatesOnlyTheLastKeptBlock() throws {
    var current = try view("s", 1, ["u"])
    current.turns.append(try agent(["keep", "hi"]))
    let json = #"{"id":"s","base":1,"view":{"id":"s","agent":"fake","rev":2},"keep":1,"turns":[{"role":"agent","blocks":[]}],"keepBlocks":2,"blocks":[{"type":"text","markdown":"tail"}],"textAppend":"😀","textStreaming":true,"textEndedAt":0}"#
    var p = try JSONDecoder().decode(SessionPatch.self, from: Data(json.utf8))
    let next = try #require(applySessionPatch(current, p))
    guard case .agent(let turn) = next.turns.last, case .text(let text) = turn.blocks[1] else { Issue.record("missing text"); return }
    #expect(text.markdown == "hi😀" && text.streaming == true && text.endedAt == 0)
    #expect(turn.blocks.count == 3 && turn.blocks.last == p.blocks?.last)

    p.base = 2
    p.textAppend = nil
    #expect(applySessionPatch(next, p) == nil) // Cannot rewrite an existing end time.
    p.textEndedAt = nil
    for (wire, expected) in [("false", nil as Bool?), (#""sealed""#, false)] {
      p.textStreaming = try JSONDecoder().decode(TextStreamingDelta.self, from: Data(wire.utf8))
      let updated = try #require(applySessionPatch(next, p))
      guard case .agent(let turn) = updated.turns.last, case .text(let text) = turn.blocks[1] else { Issue.record("missing text"); return }
      #expect(text.streaming == expected && text.markdown == "hi😀" && text.endedAt == 0)
    }
    for keep in [0, nil] {
      p.keepBlocks = keep
      #expect(applySessionPatch(next, p) == nil)
    }
  }

  @Test func aPatchAgainstAViewThePageDoesNotHoldDoesNotApply() throws {
    var current = try view("s", 5, ["u1"])
    current.turns.append(try agent(["a"]))
    let p = try patch("s", base: 4, rev: 6, keep: 1, ["b"])
    #expect(applySessionPatch(current, p) == nil)
    var fits = p
    fits.base = 5
    #expect(applySessionPatch(nil, fits) == nil)
    var other = current
    other.id = "t"
    #expect(applySessionPatch(other, fits) == nil)
    var tooMany = fits
    tooMany.keep = 3
    #expect(applySessionPatch(current, tooMany) == nil)
    let blocks = SessionPatch(id: "s", base: 5, view: try view("s", 6, []), keep: 1, turns: [try agent([])], keepBlocks: 4, blocks: [])
    #expect(applySessionPatch(current, blocks) == nil)
    // Numbers off the wire never trap
    var negative = fits
    negative.keep = -1
    #expect(applySessionPatch(current, negative) == nil)
  }
}

/// packages/shared/sessionWindow.ts (test/sessionWindow.test.ts): a view that starts at the session's tail, and the parts
/// ahead of it the page asks for
struct SessionWindowTests {
  private func windowed(_ turns: [Turn], _ earlier: ViewEarlier?) throws -> SessionView {
    var v = try view("s", 3, [])
    v.turns = turns
    v.earlier = earlier
    return v
  }

  private func text(_ markdown: String) throws -> AgentBlock {
    try JSONDecoder().decode(AgentBlock.self, from: Data(#"{"type":"text","markdown":"\#(markdown)"}"#.utf8))
  }

  private func user(_ id: String) throws -> Turn { try view("s", 0, [id]).turns[0] }

  /// test/fixtures/engine-window.json (rust/crates/acpira-host/tests/engine/golden.rs): what the engine sends a page
  /// that takes windows. From `first`, every whole view, patch and chunk in order must leave exactly the recorded view,
  /// through the functions and through the feed the app model runs
  @Test func engineWindowStepsReachEveryView() throws {
    struct Step: Decodable { var session: SessionView?; var patch: SessionPatch?; var chunk: SessionEarlier?; var view: SessionView }
    struct Fixture: Decodable { var first: SessionView; var steps: [Step] }
    let data = try Data(contentsOf: ContractTests.root.appending(path: "test/fixtures/engine-window.json"))
    let fixture = try JSONDecoder().decode(Fixture.self, from: data)
    #expect(fixture.first.earlier != nil)
    var held: SessionView? = fixture.first
    var feed = SessionFeed()
    _ = feed.receive(.session(session: fixture.first))
    var kinds = Set<String>()
    for (i, step) in fixture.steps.enumerated() {
      if let session = step.session {
        kinds.insert("session")
        held = session
        #expect(feed.receive(.session(session: session)) == .show(step.view), "step \(i)")
      } else if let patch = step.patch {
        kinds.insert("patch")
        held = applySessionPatch(held, patch)
        #expect(feed.receive(.sessionPatch(patch: patch)) == .show(step.view), "step \(i)")
      } else if let chunk = step.chunk {
        kinds.insert(chunk.blocks?.isEmpty == false ? "blocks" : "turns")
        held = applySessionEarlier(held, chunk)
        #expect(feed.receive(.sessionEarlier(chunk: chunk)) == .earlier(step.view), "step \(i)")
      }
      #expect(held == step.view, "step \(i)")
      #expect(feed.views.current == step.view, "step \(i)")
    }
    #expect(kinds == ["session", "patch", "blocks", "turns"])
    #expect(held?.earlier == nil)
  }

  @Test func aChunkGoesInFrontOfTheTurnsAndItsBlocksInFrontOfTheCutTurn() throws {
    let current = try windowed([try agent(["c", "d"]), try user("u3")], ViewEarlier(turns: 2, blocks: 2))
    let chunk = SessionEarlier(id: "s", from: ViewEarlier(turns: 2, blocks: 2), turns: [try user("u2")],
                               blocks: [try text("a"), try text("b")], earlier: ViewEarlier(turns: 1, blocks: 0))
    let next = try #require(applySessionEarlier(current, chunk))
    #expect(next.turns == [try user("u2"), try agent(["a", "b", "c", "d"]), try user("u3")])
    #expect(next.earlier == ViewEarlier(turns: 1, blocks: 0))
    #expect(next.rev == 3)
    // A turn keeps its place in the session while the view grows ahead of it
    #expect(current.turnBase + 1 == next.turnBase + 2 && current.turnCount == 4 && next.turnCount == 4)
    // The last chunk leaves a whole view
    let whole = try #require(applySessionEarlier(next, SessionEarlier(id: "s", from: ViewEarlier(turns: 1, blocks: 0), turns: [try user("u1")])))
    #expect(whole.earlier == nil && whole.turns.count == 4 && whole.turnBase == 0)
  }

  @Test func aChunkCutForAnotherWindowDoesNotApply() throws {
    let current = try windowed([try agent(["c"]), try user("u3")], ViewEarlier(turns: 2, blocks: 1))
    let chunk = SessionEarlier(id: "s", from: ViewEarlier(turns: 2, blocks: 1), turns: [], blocks: [try text("a")])
    #expect(applySessionEarlier(nil, chunk) == nil)
    var other = current
    other.id = "t"
    #expect(applySessionEarlier(other, chunk) == nil)
    var moved = chunk
    moved.from = ViewEarlier(turns: 2, blocks: 0)
    #expect(applySessionEarlier(current, moved) == nil)
    // A whole view takes nothing more
    #expect(applySessionEarlier(try windowed([try user("u")], nil), chunk) == nil)
    // Blocks for a first turn that has none
    #expect(applySessionEarlier(try windowed([try user("u")], ViewEarlier(turns: 2, blocks: 1)), chunk) == nil)
    #expect(applySessionEarlier(try windowed([], ViewEarlier(turns: 2, blocks: 1)), chunk) == nil)
    #expect(applySessionEarlier(current, chunk) != nil)
  }

  /// The engine counts a patch inside the window it has on record for the page. A chunk lost on the way leaves the
  /// page's window behind that record: the patch must ask for the whole view, not splice into other turns
  @Test func aPatchCountedInAnotherWindowDoesNotApply() throws {
    let current = try windowed([try agent(["c"]), try user("u3")], ViewEarlier(turns: 2, blocks: 1))
    var head = try view("s", 4, [])
    head.earlier = ViewEarlier(turns: 2, blocks: 1)
    var p = SessionPatch(id: "s", base: 3, view: head, keep: 2, turns: [try user("u4")])
    let next = try #require(applySessionPatch(current, p))
    #expect(next.turns.count == 3 && next.earlier == ViewEarlier(turns: 2, blocks: 1))
    p.view.earlier = ViewEarlier(turns: 1, blocks: 0)
    #expect(applySessionPatch(current, p) == nil)
    p.view.earlier = nil
    #expect(applySessionPatch(current, p) == nil)
  }

  @Test func aChunkReachesTheViewWhereverThePageHoldsIt() throws {
    let at = ViewEarlier(turns: 1, blocks: 0)
    let chunk = SessionEarlier(id: "s", from: at, turns: [try user("u1")])
    var v = SessionViews()
    _ = v.whole(try windowed([try user("u2")], at))
    // On screen
    guard case .took(let shown) = v.earlier(chunk) else { Issue.record("not taken"); return }
    #expect(prompts(shown) == ["u1", "u2"] && shown.earlier == nil)
    #expect(v.current == shown)
    // The same chunk again was cut for a window the view has left
    #expect(v.earlier(chunk) == .unknown)

    // Kept: the reader switched away after the thread asked. The copy takes the chunk where it stands, and the
    // session on screen and the order of the kept ones stay
    var w = SessionViews()
    _ = w.whole(try windowed([try user("u2")], at))
    _ = w.select("b")
    _ = w.whole(try view("b", 1, ["b1"]))
    guard case .took(let kept) = w.earlier(chunk) else { Issue.record("not taken"); return }
    #expect(prompts(kept) == ["u1", "u2"])
    #expect(w.current?.id == "b" && w.kept == ["s", "b"])
    #expect(w.select("s") == kept)
    // A chunk that does not fit a kept copy drops it: the patch that would follow asks for the whole view
    _ = w.select("b")
    #expect(w.earlier(chunk) == .stale)
    #expect(w.kept == ["b"])
    // A session the page holds no view of
    #expect(w.earlier(SessionEarlier(id: "x", from: at, turns: [])) == .stale)
  }

  /// A chunk that does not fit the view on screen means the engine's record of the page's window and the page's own
  /// came apart: the whole view is asked for, once
  @Test func aChunkThatDoesNotFitTheViewOnScreenAsksForTheWholeView() throws {
    let at = ViewEarlier(turns: 1, blocks: 0)
    var feed = SessionFeed()
    _ = feed.receive(.session(session: try windowed([try user("u2")], at)))
    let stray = SessionEarlier(id: "s", from: ViewEarlier(turns: 3, blocks: 0), turns: [try user("u1")])
    #expect(feed.receive(.sessionEarlier(chunk: stray)) == .resync)
    #expect(feed.receive(.sessionEarlier(chunk: stray)) == .unchanged)
    let whole = try windowed([try user("u2")], at)
    #expect(feed.receive(.session(session: whole)) == .show(whole))
    var taken = whole
    taken.turns.insert(try user("u1"), at: 0)
    taken.earlier = nil
    #expect(feed.receive(.sessionEarlier(chunk: SessionEarlier(id: "s", from: at, turns: [try user("u1")]))) == .earlier(taken))
  }
}

/// packages/ui/test/sessionViews.test.ts, the cases that do not hinge on object identity
struct SessionViewsTests {
  @Test func returningToAnActiveSessionWaitsForItsPatch() throws {
    for state in ["working", "waiting", "unread", "flag", "running"] {
      var v = SessionViews()
      _ = v.whole(try view("b", 1, []))
      var a = try view("a", 1, [])
      a.running = state == "running"
      _ = v.whole(a)
      #expect(v.select("b") != nil)
      var hint = try JSONDecoder().decode(SessionSummary.self, from: Data(#"{"id":"a","agent":"fake","cwd":"","title":"","updatedAt":""}"#.utf8))
      hint.state = SessionState(rawValue: state)
      hint.unread = state == "flag"
      #expect(v.select("a", summary: hint) == nil)
      #expect(v.current == nil && v.selectedId == "a")
      #expect(v.patch(try patch("a", base: 1, rev: 2, keep: 0, ["new"])).shown?.id == "a")
    }
  }


  @Test func switchingBackToAKeptSessionAppliesThePatchAgainstItsKeptView() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 3, ["a1"]))
    _ = v.whole(try view("b", 1, ["b1"]))
    _ = v.select("b")
    _ = v.select("a")
    let pushed = v.patch(try patch("a", base: 3, rev: 4, keep: 1, ["a2"]))
    let back = try #require(pushed.shown)
    #expect(prompts(back) == ["a1", "a2"])
    #expect(v.current?.id == "a")
    #expect(v.kept == ["b", "a"])
  }

  @Test func aWholeViewIsTakenEvenAtALowerRevThanItsKeptCopy() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 9, ["old"]))
    _ = v.whole(try view("b", 1, []))
    _ = v.select("b")
    #expect(v.whole(try view("a", 0, ["new"])) == nil)
    let next = v.select("a")
    #expect(next?.rev == 0)
    #expect(prompts(try #require(next)) == ["new"])
  }

  @Test func aWholeViewReplacesTheKeptCopyAnOptimisticSelectPutOnScreen() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 50, ["a1"]))
    _ = v.whole(try view("b", 1, []))
    _ = v.select("b")
    _ = v.select("a")
    let follower = -(1 << 40)
    let next = v.whole(try view("a", follower, ["a1", "a2"]))
    #expect(next?.rev == follower)
    let pushed = v.patch(try patch("a", base: follower, rev: follower + 1, keep: 2, ["a3"]))
    let streamed = try #require(pushed.shown)
    #expect(prompts(streamed) == ["a1", "a2", "a3"])
  }

  @Test func marksAKeptSessionAsCatchingUpFromTheTapUntilTheEngineReplies() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 3, ["a1"]))
    _ = v.whole(try view("b", 1, ["b1"]))
    #expect(v.catchingUp == nil)
    _ = v.select("b")
    _ = v.select("a")
    #expect(v.catchingUp == "a")
    // a late patch of the session left behind does not end it
    #expect(v.patch(try patch("b", base: 1, rev: 2, keep: 1, ["b2"])) == .stale)
    #expect(v.catchingUp == "a")
    _ = v.patch(try patch("a", base: 3, rev: 4, keep: 1, ["a2"]))
    #expect(v.catchingUp == nil)
    // a whole view ends it too, and a session the page does not hold never starts it
    _ = v.select("b")
    _ = v.whole(try view("b", 2, ["b1", "b2"]))
    #expect(v.catchingUp == nil)
    #expect(v.select("c") == nil)
    #expect(v.catchingUp == nil)
  }

  @Test func aPatchAgainstAViewThePageDoesNotHoldDropsTheKeptCopy() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 3, ["a1"]))
    _ = v.whole(try view("b", 1, []))
    _ = v.select("b")
    #expect(v.patch(try patch("a", base: 5, rev: 6, keep: 1, ["a2"])) == .stale)
    #expect(v.kept == ["b"])
    #expect(v.current?.id == "b")
    #expect(v.patch(try patch("c", base: 0, rev: 1, keep: 0, [])) == .stale)
  }

  @Test func aPatchOlderThanTheViewOnScreenIsStale() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 5, ["a1"]))
    #expect(v.patch(try patch("a", base: 3, rev: 4, keep: 1, ["x"])) == .stale)
    #expect(v.current?.rev == 5)
  }

  @Test func keepsTheMostRecentlyShownSessionsWithinItsBound() throws {
    var v = SessionViews()
    for i in 0...viewCacheEntries {
      _ = v.select("s\(i)")
      _ = v.whole(try view("s\(i)", 1, []))
    }
    #expect(v.kept.count == viewCacheEntries)
    #expect(v.kept.first == "s1")
    #expect(v.current?.id == "s\(viewCacheEntries)")
  }

  @Test func resetStartsOverWithTheActiveView() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 50, ["a1"]))
    _ = v.whole(try view("b", 1, []))
    // A restarted engine reopens the session on screen, whose revs count from 0 again
    let next = v.reset(active: try view("a", 2, ["a1", "a2"]))
    #expect(next?.rev == 2)
    #expect(v.kept == ["a"])
    #expect(v.patch(try patch("a", base: 2, rev: 3, keep: 2, ["a3"])) != .stale)
    #expect(v.reset(active: nil) == nil)
    #expect(v.current == nil)
  }

  @Test func absorbsALatePatchOfTheSessionJustLeftInTheBackground() throws {
    var v = SessionViews()
    _ = v.whole(try view("a", 3, ["a1"]))
    _ = v.whole(try view("b", 1, ["b1"]))
    _ = v.select("b")
    #expect(v.select("a")?.id == "a")
    #expect(v.patch(try patch("b", base: 1, rev: 2, keep: 1, ["b2"])) == .stale)
    #expect(v.current?.id == "a")
    // the engine's reply for a: a patch whose rev did not move keeps the view on screen
    #expect(v.patch(try patch("a", base: 3, rev: 3, keep: 1, [])).shown?.id == "a")
    let b = v.select("b")
    #expect(prompts(try #require(b)) == ["b1", "b2"])
  }
}

struct SessionFeedTests {
  /// A patch that does not fit asks for the whole view once, not once per chunk streaming in meanwhile
  @Test func asksForTheWholeViewOnceUntilItLands() throws {
    var feed = SessionFeed()
    #expect(feed.receive(.session(session: try view("a", 3, ["a1"]))) == .show(try view("a", 3, ["a1"])))
    #expect(feed.receive(.sessionPatch(patch: try patch("a", base: 7, rev: 8, keep: 1, ["a2"]))) == .resync)
    #expect(feed.receive(.sessionPatch(patch: try patch("a", base: 8, rev: 9, keep: 1, ["a2"]))) == .unchanged)
    let whole = try view("a", 9, ["a1", "a2"])
    #expect(feed.receive(.session(session: whole)) == .show(whole))
    #expect(feed.receive(.sessionPatch(patch: try patch("a", base: 4, rev: 5, keep: 1, []))) == .unchanged)
    #expect(feed.receive(.sessionPatch(patch: try patch("b", base: 1, rev: 2, keep: 0, []))) == .unchanged)
    _ = feed.select("b")
    #expect(feed.receive(.sessionPatch(patch: try patch("b", base: 1, rev: 2, keep: 0, []))) == .resync)
    #expect(feed.receive(.noSession) == .show(nil))
  }

  @Test func leavingForTheListRetainsAPatchBaseButDoesNotPreviewAnActiveSession() throws {
    let a = try view("a", 1, ["old"]), b = try view("b", 1, [])
    var feed = SessionFeed()
    _ = feed.receive(.session(session: a))
    _ = feed.receive(.session(session: b))
    _ = feed.select("b")
    #expect(feed.select("a") == a && feed.views.catchingUp == "a")
    feed.leave()
    #expect(feed.views.current == nil && feed.views.catchingUp == nil && feed.views.kept.contains("a"))
    var late = a
    late.running = true
    #expect(feed.receive(.session(session: late)) == .unchanged)
    #expect(feed.views.current == nil)
    #expect(feed.select("a") == nil)
    let catchUp = try patch("a", base: 1, rev: 2, keep: 1, ["new"])
    guard case .show(let shown?) = feed.receive(.sessionPatch(patch: catchUp)) else {
      Issue.record("Catch-up failed to use the patch base")
      return
    }
    #expect(prompts(shown) == ["old", "new"])
  }

  @Test func selectingAnUncachedChatDoesNotKeepTheOldRunningPreview() throws {
    var feed = SessionFeed()
    var running = try view("a", 1, ["old"])
    running.running = true
    _ = feed.select("a")
    #expect(feed.receive(.session(session: running)) == .show(running))
    #expect(feed.select("b") == nil)
    #expect(feed.views.current == nil)
    #expect(feed.select("a") == nil)
    #expect(feed.views.current == nil)
    let outcome = feed.receive(.sessionPatch(patch: try patch("a", base: 1, rev: 2, keep: 1, ["new"])))
    guard case .show(let caughtUp?) = outcome else { Issue.record("Lost the running patch base"); return }
    #expect(prompts(caughtUp) == ["old", "new"])
  }

  @Test func aLateWholeViewDoesNotHijackAnotherChatsPreview() throws {
    var feed = SessionFeed()
    let a = try view("a", 1, ["a1"]), b = try view("b", 1, ["b1"])
    _ = feed.select("b")
    _ = feed.receive(.session(session: b))
    _ = feed.select("a")
    _ = feed.receive(.session(session: a))
    feed.leave()
    #expect(feed.select("b") == b && feed.views.catchingUp == "b")
    let late = try view("a", 0, ["from a new epoch"])
    #expect(feed.receive(.session(session: late)) == .unchanged)
    #expect(feed.views.current == b && feed.views.catchingUp == "b")
    #expect(feed.receive(.sessionPatch(patch: try patch("a", base: 0, rev: 1, keep: 1, ["offline"]))) == .unchanged)
    #expect(feed.views.current == b && feed.views.catchingUp == "b")
    let preview = feed.select("a")
    #expect(prompts(try #require(preview)) == ["from a new epoch", "offline"])
  }

  @Test(arguments: [false, true])
  func switchingChatsGetsAnIndependentRecovery(malformed: Bool) throws {
    var feed = SessionFeed()
    let a = try view("a", 1, []), b = try view("b", 1, [])
    _ = feed.select("b")
    _ = feed.receive(.session(session: b))
    _ = feed.select("a")
    _ = feed.receive(.session(session: a))
    func badUpdate(_ id: String) throws -> SessionFeed.Outcome {
      if malformed { return feed.malformedUpdate() }
      return feed.receive(.sessionPatch(patch: try patch(id, base: 6, rev: 7, keep: 0, [])))
    }
    #expect(try badUpdate("a") == .resync)
    #expect(try badUpdate("a") == .unchanged)
    #expect(feed.select("b") == b)
    #expect(try badUpdate("b") == .resync)
    #expect(feed.receive(.session(session: a)) == .unchanged)
    #expect(try badUpdate("b") == .unchanged)
    #expect(feed.receive(.session(session: b)) == .show(b))
    #expect(try badUpdate("b") == .resync)
  }

  @MainActor @Test(arguments: [false, true])
  func openingWorkingChatHidesTheOldViewUntilCatchUp(viaList: Bool) async throws {
    let harness = EngineModelTests()
    let (model, wire) = try await harness.connected()
    defer { wire.close() }
    model.path = [.chat("s1")]
    model.open("s1")
    if viaList {
      model.path = []
      model.syncWatching()
    } else {
      harness.push(wire, #"{"type":"session","session":{"id":"b","agent":"fake","rev":1,"turns":[]}}"#)
      model.path = [.chat("b")]
      model.open("b")
      try await harness.until { model.views["b"] != nil }
    }
    harness.push(wire, #"{"type":"sessions","sessions":[\#(EngineModelTests.summary.dropLast()),"state":"working"}]}"#)
    try await harness.until { model.summary("s1")?.state == .working }
    try #require(model.views["s1"] != nil && model.summary("s1")?.state == .working)
    model.path = [.chat("s1")]
    model.open("s1")
    #expect(model.views["s1"] == nil)
    harness.push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true},"keep":1,"turns":[]}}"#)
    try await harness.until { model.views["s1"]?.rev == 2 }
    #expect(model.views["s1"]?.turns.first != nil && model.views["s1"]?.running == true)
    #expect(!wire.types.contains("webviewMessage:resync"))
  }

  @MainActor @Test func returningFromBackgroundKeepsTheWorkingChatVisibleUntilCatchUp() async throws {
    let harness = EngineModelTests()
    let (model, wire) = try await harness.connected()
    defer { wire.close() }
    model.path = [.chat("s1")]
    model.open("s1")
    // Background the app while the chat stays on screen and turns active on the computer.
    model.setAway(true)
    harness.push(wire, #"{"type":"sessions","sessions":[\#(EngineModelTests.summary.dropLast()),"state":"working"}]}"#)
    try await harness.until { model.summary("s1")?.state == .working }
    // Returning to the foreground keeps the pre-background view in syncing state instead of blanking to a spinner.
    model.setAway(false)
    #expect(model.views["s1"]?.rev == 1)
    #expect(model.returningSession == "s1")
    #expect(!model.shown("s1"))
    #expect(model.catchUpTicks["s1"] == nil)
    // Catch-up lands quietly over the retained patch base and records a catch-up transition tick.
    harness.push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"caught up"}]}]}}"#)
    try await harness.until { model.views["s1"]?.rev == 2 }
    #expect(model.returningSession == nil)
    #expect(model.shown("s1"))
    #expect(!model.liveSessions.contains("s1"))
    #expect(model.catchUpTicks["s1"] == 1)
    #expect(!wire.types.contains("webviewMessage:resync"))
    // A subsequent live chunk on the same wire resumes live streaming without another catch-up transition.
    harness.push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":2,"view":{"id":"s1","agent":"fake","rev":3,"running":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"caught up more"}]}]}}"#)
    try await harness.until { model.views["s1"]?.rev == 3 }
    #expect(model.liveSessions.contains("s1"))
    #expect(model.catchUpTicks["s1"] == 1)
  }

  @MainActor @Test func returningFromBackgroundWithNoChangesSkipsCatchUpTransition() async throws {
    let harness = EngineModelTests()
    let (model, wire) = try await harness.connected()
    defer { wire.close() }
    model.path = [.chat("s1")]
    model.open("s1")
    model.setAway(true)
    model.setAway(false)
    #expect(model.views["s1"]?.rev == 1)
    #expect(model.returningSession == "s1")
    harness.push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","title":"T","cwd":"/w","rev":1},"keep":1,"turns":[]}}"#)
    try await harness.until { model.returningSession == nil }
    #expect(model.shown("s1"))
    #expect(model.catchUpTicks["s1"] == nil)
  }

  @MainActor @Test func catchUpTransitionAdaptsToGrowthReshapeAndHistoryReading() {
    // Small tail growth at the bottom glides smoothly.
    #expect(CatchUpTransition.decide(wasBottom: true, moved: false, visibleRemoved: false, visibleReshaped: false,
                                     visibleChanged: true, distanceToEnd: 180, viewportHeight: 800,
                                     hasVisibleAnchor: true) == .glide)
    // Growth beyond one screen crossfades instead of jumping or scrolling through unrendered cells.
    #expect(CatchUpTransition.decide(wasBottom: true, moved: false, visibleRemoved: false, visibleReshaped: false,
                                     visibleChanged: true, distanceToEnd: 1200, viewportHeight: 800,
                                     hasVisibleAnchor: true) == .crossfade)
    // A visible running turn collapsing into a settled reply crossfades in place.
    #expect(CatchUpTransition.decide(wasBottom: true, moved: false, visibleRemoved: false, visibleReshaped: true,
                                     visibleChanged: true, distanceToEnd: 120, viewportHeight: 800,
                                     hasVisibleAnchor: true) == .crossfade)
    // Window reset crossfades.
    #expect(CatchUpTransition.decide(wasBottom: true, moved: true, visibleRemoved: false, visibleReshaped: false,
                                     visibleChanged: false, distanceToEnd: 80, viewportHeight: 800,
                                     hasVisibleAnchor: true) == .crossfade)
    // Reading untouched history above stays completely still.
    #expect(CatchUpTransition.decide(wasBottom: false, moved: false, visibleRemoved: false, visibleReshaped: false,
                                     visibleChanged: false, distanceToEnd: 900, viewportHeight: 800,
                                     hasVisibleAnchor: true) == .none)
    // History view whose visible rows were reshaped or removed dissolves cleanly.
    #expect(CatchUpTransition.decide(wasBottom: false, moved: false, visibleRemoved: true, visibleReshaped: false,
                                     visibleChanged: false, distanceToEnd: 900, viewportHeight: 800,
                                     hasVisibleAnchor: false) == .crossfade)
  }

  /// A kept view the engine evicted from its sent views is dropped; the view on screen stays
  @Test func dropsTheKeptViewsTheEngineEvicted() throws {
    var feed = SessionFeed()
    _ = feed.receive(.session(session: try view("a", 3, ["a1"])))
    _ = feed.receive(.session(session: try view("b", 2, ["b1"])))
    _ = feed.select("c")
    #expect(feed.receive(.session(session: try view("c", 1, ["c1"]), evicted: ["a", "c"])) == .show(try view("c", 1, ["c1"])))
    #expect(feed.select("a") == nil)
    #expect(feed.select("b")?.id == "b")
    #expect(feed.select("c")?.id == "c")
  }
}

/// A wire whose frames the test writes and whose sent envelopes it reads
final class FakeTransport: EngineTransport, @unchecked Sendable {
  private let lock = NSLock()
  private var lines: [String] = []
  private let incoming: AsyncThrowingStream<String, Error>
  let feed: AsyncThrowingStream<String, Error>.Continuation
  private let onSend: @Sendable (String) async throws -> Void

  init(onSend: @escaping @Sendable (String) async throws -> Void = { _ in }) {
    self.onSend = onSend
    (incoming, feed) = AsyncThrowingStream.makeStream(of: String.self)
  }

  func frames() -> AsyncThrowingStream<String, Error> { incoming }
  func send(_ text: String) async throws {
    lock.withLock { lines.append(text) }
    try await onSend(text)
  }
  func close() { feed.finish() }

  var types: [String] {
    lock.withLock { lines }.compactMap { line in
      guard let object = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any], let type = object["type"] as? String else { return nil }
      guard type == "webviewMessage", let message = object["message"] as? [String: Any], let inner = message["type"] as? String else { return type }
      return "\(type):\(inner)"
    }
  }
  var sent: [String] { lock.withLock { lines } }
}

struct EngineClientTests {
  static let helloOk = #"{"type":"helloOk","requestId":"hello-1","protocolVersion":1,"sidecar":{"version":"1.11.0","pid":1},"sessionsDir":"/h/sessions"}"#

  func client(_ transport: FakeTransport, now: @escaping @Sendable () -> ContinuousClock.Instant = { .now }) -> EngineClient {
    EngineClient(transport: transport, hello: Hello(requestId: "hello-1", client: ClientInfo(name: "acpira-ios", version: "0", capabilities: EngineClient.capabilities),
                                                     env: ShellEnv(hostLanguage: "en")), now: now)
  }

  /// Waits for the envelopes the client has sent to reach `count`
  func sent(_ transport: FakeTransport, _ count: Int) async throws -> [String] {
    for _ in 0..<200 where transport.types.count < count { try await Task.sleep(for: .milliseconds(5)) }
    return transport.types
  }

  @Test func helloThenAttachThenTheQueuedActionsInOrder() async throws {
    let wire = FakeTransport()
    let c = client(wire)
    c.post(.ready(patches: true))
    c.post(.markAllRead)
    await c.start()
    #expect(try await sent(wire, 1) == ["hello"])
    wire.feed.yield(Self.helloOk)
    c.post(.resync)
    #expect(try await sent(wire, 5) == ["hello", "attachView", "webviewMessage:ready", "webviewMessage:markAllRead", "webviewMessage:resync"])
    #expect(wire.sent[1].contains(#""initial":{"empty":true}"#))
    var events = c.events.makeAsyncIterator()
    guard case .connected(let ok) = await events.next() else { Issue.record("no connected event"); return }
    #expect(ok.sidecar.version == "1.11.0")
    c.stop()
  }

  /// The link drops a frame over 64 MiB (`MAX_FRAME`, acpira-net) without a word, so the largest message the composer
  /// lets go must fit in one. Slashes throughout are base64's worst case: JSON may escape them
  @Test func theLargestMessageFitsOneFrame() async throws {
    #expect((VideoCompressor.maxBytes + 2) / 3 * 4 <= AttachmentFile.messageBytes)
    let wire = FakeTransport()
    let c = client(wire)
    await c.start()
    wire.feed.yield(Self.helloOk)
    c.post(.send(sessionId: "s", text: "", attachments: [
      .file(uri: "file:///tmp/video.mp4", name: "video.mp4", data: String(repeating: "/", count: AttachmentFile.messageBytes)),
    ]))
    for _ in 0..<2000 where wire.sent.count < 3 { try await Task.sleep(for: .milliseconds(5)) }
    #expect(try #require(wire.sent.dropFirst(2).first).utf8.count < 64 << 20)
    c.stop()
  }

  @Test func handsOnTheViewsPushesAndAnswersUnknownRequests() async throws {
    let wire = FakeTransport()
    let c = client(wire)
    await c.start()
    // Two envelopes in one frame, a push for another view, an engine-side request the phone cannot carry out
    wire.feed.yield(Self.helloOk + "\n" + #"{"type":"hostMessage","viewId":"phone","message":{"type":"noSession"}}"#)
    wire.feed.yield(#"{"type":"hostMessage","viewId":"other","message":{"type":"noSession"}}"#)
    wire.feed.yield(#"{"type":"platformRequest","requestId":"r1","request":{"method":"openResolvedFile","path":"/a"}}"#)
    wire.feed.yield(#"{"type":"platformRequest","request":{"method":"toast","level":"info","text":"hi"}}"#)
    wire.feed.yield(#"{"type":"hostMessage","viewId":"phone","message":{"type":"session","session":{"id":"s"}}}"#)
    wire.feed.finish()
    var seen: [String] = []
    for await event in c.events {
      switch event {
      case .connected: seen.append("connected")
      case .host(let m): seen.append("host:\(m)")
      case .platform: seen.append("platform")
      case .dropped: seen.append("dropped")
      case .malformedSessionUpdate: seen.append("malformedSessionUpdate")
      case .incompatible: seen.append("incompatible")
      case .closed(let reason): seen.append("closed:\(reason ?? "")")
      }
    }
    #expect(seen == ["connected", "host:noSession", "platform", "dropped", "closed:"])
    #expect(wire.types.contains("platformResponse"))
    #expect(wire.sent.contains { $0.contains(#""requestId":"r1""#) && $0.contains("openResolvedFile is not supported") })
  }

  @MainActor @Test(arguments: [#""keepBlocks":1,"textAppend":null"#, #""keepBlocks":1.5"#, "earlier"])
  func malformedSessionUpdatesResyncOnceUntilTheWholeViewArrives(_ fields: String) async throws {
    let harness = EngineModelTests()
    let (model, wire) = try await harness.connected()
    defer { wire.close() }
    let held = #"{"id":"s1","agent":"fake","rev":2,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"held"}]}]}"#
    harness.push(wire, #"{"type":"session","session":\#(held)}"#)
    try await harness.until { model.views["s1"]?.rev == 2 }
    let update = fields == "earlier"
      ? #"{"type":"sessionEarlier","chunk":{"id":"s1","from":{"turns":1.5,"blocks":0},"turns":[]}}"#
      : #"{"type":"sessionPatch","patch":{"id":"s1","base":2,"view":{"id":"s1","agent":"fake","rev":3},"keep":0,"turns":[{"role":"agent","blocks":[]}],\#(fields)}}"#
    func resyncs() -> Int { wire.types.filter { $0 == "webviewMessage:resync" }.count }
    wire.feed.yield(#"{"type":"hostMessage","viewId":"other","message":\#(update)}"#)
    harness.push(wire, #"{"type":"sessions","sessions":[]}"#)
    try await harness.until { model.summaries.isEmpty }
    #expect(resyncs() == 0)

    harness.push(wire, update)
    harness.push(wire, update)
    harness.push(wire, #"{"type":"sessions","sessions":[\#(EngineModelTests.summary)]}"#)
    try await harness.until { resyncs() >= 1 && !model.summaries.isEmpty }
    #expect(resyncs() == 1 && model.views["s1"]?.rev == 2)

    harness.push(wire, #"{"type":"session","session":\#(held.replacingOccurrences(of: #""rev":2"#, with: #""rev":4"#))}"#)
    try await harness.until { model.views["s1"]?.rev == 4 }
    harness.push(wire, update)
    try await harness.until { resyncs() >= 2 }
    #expect(resyncs() == 2 && model.views["s1"]?.rev == 4)
  }

  /// JSON leaves U+0085 and U+2028 / U+2029 unescaped inside strings (a tool's output that printed a binary): the
  /// envelope stays one line, and only "\n" separates two
  @Test func anEnvelopeHoldingUnicodeLineBreaksStaysWhole() async throws {
    let wire = FakeTransport()
    let c = client(wire)
    await c.start()
    let text = "a\u{85}b\u{2028}c\u{2029}d"
    wire.feed.yield(Self.helloOk + "\n" + #"{"type":"platformRequest","request":{"method":"toast","level":"info","text":"\#(text)"}}"#)
    wire.feed.finish()
    var toasts: [String] = []
    var dropped = 0
    for await event in c.events {
      if case .platform(.toast(_, let t, _)) = event { toasts.append(t) }
      if case .dropped = event { dropped += 1 }
    }
    #expect(toasts == [text])
    #expect(dropped == 0)
  }

  /// The actions that drive a session leave with a clientId, so a resend after a lost wire runs once
  @Test func sessionActionsLeaveWithAClientId() async throws {
    let wire = FakeTransport()
    let c = client(wire)
    await c.start()
    wire.feed.yield(Self.helloOk)
    c.post(.send(sessionId: "s", text: "hi"))
    c.post(.markAllRead)
    _ = try await sent(wire, 4)
    let send = try #require(wire.sent.first { $0.contains(#""type":"send""#) })
    #expect(send.contains(#""clientId":""#))
    #expect(!(wire.sent.first { $0.contains("markAllRead") } ?? "").contains("clientId"))
    // A resend keeps the id it was given
    let stamped = WebviewMsg.send(sessionId: "s", text: "hi", clientId: "c1").stamped()
    #expect(stamped.clientId == "c1")
    c.stop()
  }

  /// A lost wire hands over what it may not have delivered: the session actions written shortly before its end (with
  /// the same clientId), and the ones posted after it; reads and view switches stay with the wire that asked
  @Test func aLostWireReportsWhatItMayNotHaveDelivered() async throws {
    let wire = FakeTransport()
    let c = client(wire)
    await c.start()
    wire.feed.yield(Self.helloOk)
    c.post(.send(sessionId: "s", text: "first"))
    c.post(.selectSession(id: "s"))
    _ = try await sent(wire, 4)
    var events = c.events.makeAsyncIterator()
    wire.feed.finish(throwing: CancellationError())
    while let event = await events.next() { if case .closed = event { break } }
    c.post(.stop(sessionId: "s"))
    c.post(.searchFiles(query: "x", seq: 1))
    let unsent = c.unsent()
    #expect(unsent.map(\.sessionTarget) == ["s", "s"])
    guard case .send(_, "first", _, _, let id?) = unsent.first, case .stop = unsent.last else {
      Issue.record("not the send then the stop: \(unsent)")
      return
    }
    #expect(wire.sent.contains { $0.contains(id) })
  }

  enum UploadEnd: CaseIterable { case interrupted, justWritten, settled, echoedBeforeWriteReturned }

  @Test(arguments: UploadEnd.allCases)
  func slowUploadKeepsItsPlaceUntilTheWriteFinishes(_ end: UploadEnd) async throws {
    let clock = Mutex(ContinuousClock.now)
    let (gate, release) = AsyncStream<Void>.makeStream()
    let wire = FakeTransport { line in
      if line.contains("clip.mp4") { for await _ in gate { break } }
    }
    let c = client(wire, now: { clock.withLock { $0 } })
    let file = Draft.file(uri: "file:///clip.mp4", name: "clip.mp4", data: "AQID")
    await c.start()
    wire.feed.yield(Self.helloOk)
    c.post(.send(sessionId: "s", text: "clip", attachments: [file], clientId: "video"))
    c.post(.send(sessionId: "s", text: "next", clientId: "next"))
    c.post(.markAllRead) // When this starts both sends have returned.
    #expect(try await sent(wire, 3) == ["hello", "attachView", "webviewMessage:send"])
    clock.withLock { $0 += .seconds(65) }
    if end == .echoedBeforeWriteReturned { c.delivered(["video"]) }
    if end != .interrupted {
      release.finish()
      #expect(try await sent(wire, 5).last == "webviewMessage:markAllRead")
      clock.withLock { $0 += .seconds(end == .settled ? 60 : 1) }
    }
    wire.close()
    for await _ in c.events {}
    release.finish()
    let replay = c.unsent()
    let ids = end == .settled ? [] : end == .echoedBeforeWriteReturned ? ["next"] : ["video", "next"]
    #expect(replay.compactMap(\.clientId) == ids)
    if ids.first == "video" {
      guard case let .send(_, _, attachments, _, _)? = replay.first else { Issue.record("Missing video"); return }
      #expect(attachments == [file])
    }
    if end == .interrupted { #expect(wire.sent.count == 3) }
  }

  /// A wire that never got its helloOk wrote nothing: everything worth replaying is still to send
  @Test func aWireThatNeverAttachedKeepsItsActions() async throws {
    let wire = FakeTransport()
    let c = client(wire)
    c.post(.ready(patches: true))
    c.post(.permission(sessionId: "s", blockId: "b", optionId: "o"))
    await c.start()
    wire.feed.finish()
    for await _ in c.events {}
    #expect(c.unsent().map(\.type) == ["permission"])
  }

  @Test func aRejectedHelloClosesWithTheReason() async throws {
    let wire = FakeTransport()
    let c = client(wire)
    await c.start()
    wire.feed.yield(#"{"type":"helloReject","requestId":"hello-1","protocolVersion":2,"reason":"protocol mismatch"}"#)
    var last: EngineEvent?
    var engineVersion: Int?
    for await event in c.events {
      if case .incompatible(let v) = event { engineVersion = v }
      last = event
    }
    guard case .closed(let reason) = last else { Issue.record("not closed"); return }
    #expect(reason?.contains("protocol mismatch") == true)
    // The engine's version comes first, so the app can say which side to update
    #expect(engineVersion == 2)
  }

  /// A wire whose hello is dropped or unanswered times out and closes instead of stalling all queued actions forever.
  @Test func handshakeTimeoutClosesClientWhenHelloOkNeverArrives() async throws {
    let wire = FakeTransport()
    let c = EngineClient(
      transport: wire,
      hello: Hello(requestId: "hello-1", client: ClientInfo(name: "acpira-ios", version: "0", capabilities: EngineClient.capabilities),
                   env: ShellEnv(hostLanguage: "en")),
      handshakeTimeout: .milliseconds(80)
    )
    c.post(.ready(patches: true))
    c.post(.selectSession(id: "s1"))
    await c.start()
    var last: EngineEvent?
    for await event in c.events { last = event }
    guard case .closed(let reason) = last else { Issue.record("expected closed event"); return }
    #expect(reason?.contains("timed out") == true)
    #expect(wire.types == ["hello"])
  }

  /// If writing `attachView` fails right after `helloOk`, the client must fail closed rather than report `.connected`.
  @Test func attachViewWriteFailureClosesInsteadOfReportingConnected() async throws {
    final class FailingAttachTransport: EngineTransport, @unchecked Sendable {
      let incoming: AsyncThrowingStream<String, Error>
      let feed: AsyncThrowingStream<String, Error>.Continuation
      let writes = NSLock()
      var count = 0
      init() { (incoming, feed) = AsyncThrowingStream.makeStream(of: String.self) }
      func frames() -> AsyncThrowingStream<String, Error> { incoming }
      func send(_ text: String) async throws {
        let n = writes.withLock { count += 1; return count }
        if n == 2 { throw CancellationError() }
      }
      func close() { feed.finish() }
    }
    let wire = FailingAttachTransport()
    let c = EngineClient(
      transport: wire,
      hello: Hello(requestId: "hello-1", client: ClientInfo(name: "acpira-ios", version: "0", capabilities: EngineClient.capabilities),
                   env: ShellEnv(hostLanguage: "en"))
    )
    await c.start()
    wire.feed.yield(Self.helloOk)
    var sawConnected = false
    var sawClosed = false
    for await event in c.events {
      if case .connected = event { sawConnected = true }
      if case .closed = event { sawClosed = true }
    }
    #expect(!sawConnected && sawClosed)
  }
}
