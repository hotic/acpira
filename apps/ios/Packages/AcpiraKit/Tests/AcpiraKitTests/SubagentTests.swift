import AcpiraFixtures
import AcpiraModels
import Foundation
#if os(iOS)
import SwiftUI
import UIKit
#endif
import Testing
@testable import AcpiraUI

// Logic/Subagents.swift (chat/subagents/subagentState.ts, the delegation rules of processGroups.ts / planSections.ts),
// the observe bookkeeping the inspector relies on, and the demo's subagents fixture.

private func node(_ id: String, parent: String? = nil, turn: Int = 1, state: String = "running", _ extra: String = "") -> SubagentSummary {
  let parent = parent.map { #","parentId":"\#($0)""# } ?? ""
  let json = #"{"id":"\#(id)"\#(parent),"turnIndex":\#(turn),"visibility":"session","state":"\#(state)","stateSource":"agent","announcedAt":1000\#(extra)}"#
  return try! JSONDecoder().decode(SubagentSummary.self, from: Data(json.utf8))
}

private func delegation(_ id: String, _ child: String, kind: String = "other") -> AgentBlock {
  let json = #"{"type":"tool_call","id":"\#(id)","kind":"\#(kind)","verb":"Task","status":"completed","subagentId":"\#(child)"}"#
  return try! JSONDecoder().decode(AgentBlock.self, from: Data(json.utf8))
}

private func edit(_ id: String) -> AgentBlock {
  let json = #"{"type":"tool_call","id":"\#(id)","kind":"edit","verb":"Edit","status":"completed","target":"a.ts","locations":[{"path":"/w/a.ts"}]}"#
  return try! JSONDecoder().decode(AgentBlock.self, from: Data(json.utf8))
}

private let prose = try! JSONDecoder().decode(AgentBlock.self, from: Data(#"{"type":"text","id":"x1","markdown":"done"}"#.utf8))

private let permission = #","permissions":[{"type":"permission","id":"p1","title":"Run cargo test","options":[{"id":"ok","label":"Allow","kind":"allow_once"}]}]"#

// MARK: - Placement

@MainActor struct SubagentPlacementTests {
  @Test func nodesSitUnderTheNearestPlacedAncestor() {
    let a = node("a"), c = node("c", parent: "a"), e = node("e", parent: "c"), b = node("b")
    let orphan = node("o", parent: "elsewhere")
    let blocks = [edit("e1"), delegation("t-a", "a"), delegation("t-c", "c"), delegation("t-ghost", "ghost")]
    let placed = delegatedIds(blocks, [a, c, e, b, orphan])
    // A delegation whose node the turn does not hold places nothing
    #expect(placed == ["a", "c"])
    let placement = placeNodes([a, c, e, b, orphan], placed: placed)
    #expect(placement.byId["a"]?.map(\.id) == ["a"])
    #expect(placement.byId["c"]?.map(\.id) == ["c", "e"])
    #expect(placement.rest.map(\.id) == ["b", "o"])
  }

  @Test func aParentCycleEndsInTheRest() {
    let placement = placeNodes([node("x", parent: "y"), node("y", parent: "x")], placed: [])
    #expect(placement.byId.isEmpty)
    #expect(placement.rest.map(\.id) == ["x", "y"])
  }

  @Test func rootRowsKeepChildrenOfAnotherTurnsParent() {
    #expect(rootRows([node("a"), node("c", parent: "a"), node("o", parent: "elsewhere")]).map(\.id) == ["a", "o"])
  }

  @Test func aDelegationRowStaysOncePerPlacedNode() {
    let blocks = [delegation("t1", "a"), delegation("t1-again", "a"), delegation("t2", "b"), prose]
    let ids = splitPlanSections(blocks, placed: ["a"]).flatMap(\.blocks).compactMap(\.blockId)
    #expect(ids == ["t1", "x1"])
    // Nothing placed: no delegation row draws as a tool
    #expect(splitPlanSections(blocks).flatMap(\.blocks).compactMap(\.blockId) == ["x1"])
  }

  @Test func parallelDelegationsShareOnePartAndNeverJoinAnEditGroup() {
    let items = groupProcess([edit("e1"), edit("e2"), delegation("t1", "a", kind: "edit"), delegation("t2", "b", kind: "edit"), edit("e3")])
    let parts = processParts(items).map { part -> String in
      switch part {
      case .items(let id, let items): "items \(id) \(items.count)"
      case .steer(let id, _): "steer \(id)"
      case .subagents(let id, let ids): "subagents \(id) \(ids.joined(separator: ","))"
      case .media(let id, _): "media \(id)"
      }
    }
    #expect(parts == ["items e1 1", "subagents t1 a,b", "items e3 1"])
  }

  @Test func treeWalksSurviveCyclesAndMissingParents() {
    let all = [node("a"), node("b", parent: "a"), node("c", parent: "b"), node("o", parent: "gone"),
               node("x", parent: "y"), node("y", parent: "x")]
    #expect(descendantCount("a", all) == 2)
    #expect(descendantCount("x", all) == 1)
    #expect(breadcrumb("c", all).map(\.id) == ["a", "b", "c"])
    #expect(breadcrumb("x", all).map(\.id) == ["y", "x"])
    let flat = flattenTree(all)
    #expect(flat.map(\.node.id) == ["a", "b", "c", "o", "x", "y"])
    #expect(flat.map(\.depth) == [0, 1, 2, 0, 0, 1])
  }
}

// MARK: - Labels

/// `t()` reads one process-wide table, so the label suites run one test at a time on the same locale
@MainActor @Suite(.serialized) struct SubagentLabelTests {
  init() { L10n.setLocale("zh-CN") }

  @Test func countsTallyAWaitingChildTwice() {
    let nodes = [node("a", permission), node("b"), node("c", state: "completed"), node("d", state: "failed")]
    #expect(countsLabel(nodes) == "2 运行中、1 待处理、1 已完成、1 失败")
    #expect(countsLabel([]) == "")
  }

  @Test func parkedChildrenHaveTheirOwnBucketAndWaitingWins() {
    let idle = node("idle", #","idle":true"#)
    let waiting = node("waiting", permission + #","idle":true"#)
    #expect(isIdle(idle))
    #expect(!isIdle(waiting))
    #expect(countsLabel([idle, waiting]) == "1 运行中、1 待命、1 待处理")
  }

  @Test func aPendingCardBeatsTheState() {
    #expect(statusLabel(node("a", permission)) == "等待批准")
    #expect(statusLabel(node("a", #","question":{"type":"question","id":"q1","questions":[]}"#)) == "等待你的回答")
    #expect(statusLabel(node("a", state: "completed")) == "已完成")
    // A state this build does not know reads as an unknown outcome
    #expect(statusLabel(node("a", state: "paused")) == "结果未知")
  }

  @Test func secondLinePrefersTheDecisionThenActivityThenResult() {
    #expect(secondLine(node("a", permission + #","activity":"Reading a.ts""#)) == "等待批准")
    #expect(secondLine(node("a", #","activity":"Reading a.ts""#)) == "Reading a.ts")
    #expect(secondLine(node("a", #","activity":"Run ssh '\necho 1'""#)) == "Run ssh ' echo 1'")
    #expect(secondLine(node("a")) == "正在处理")
    #expect(secondLine(node("a", state: "completed", #","result":"\n\n  First line  \nSecond""#)) == "First line")
    #expect(secondLine(node("a", state: "completed")) == "已完成")
    let long = String(repeating: "x", count: 130)
    let cut = secondLine(node("a", state: "completed", #","result":"\#(long)""#))
    #expect(cut.count == 120 && cut.hasSuffix("…"))
  }

  @Test func resultTextQuotesTheProseOfAWorkflowObject() {
    #expect(resultText(#"{"verdict":"ok","summary":"All good","notes":"x"}"#) == "All good")
    // Cut off mid-string by the CLI's preview, an escape included
    #expect(resultText(#"{"title":"Fix the \"x\"","detail":"Line one\nLine tw"#) == "Fix the \"x\"、Line one\nLine tw")
    #expect(resultText(#"{"n": 1}"#) == #"{"n": 1}"#)
    #expect(resultText("Plain prose") == "Plain prose")
  }

  @Test func titleFallsBackToRoleThenAGenericName() {
    #expect(subagentTitle(node("a", #","title":"Bench","role":"perf""#)) == "Bench")
    #expect(subagentTitle(node("a", #","role":"perf""#)) == "perf")
    #expect(subagentTitle(node("a")) == "子代理")
  }
}

// MARK: - Observing

@MainActor struct SubagentFeedTests {
  private func transcript(_ rev: Int) -> SubagentTranscript { SubagentTranscript(rev: rev, running: true, turns: []) }

  @Test func followingAnotherChildEndsThePreviousOneFirst() {
    var feed = SubagentFeed()
    // `#expect` cannot call a mutating member, so each step's messages are taken first
    var sent = feed.observe(session: "s", id: "a")
    #expect(sent == [.observeSubagent(sessionId: "s", subagentId: "a")])
    sent = feed.observe(session: "s", id: "a")
    #expect(sent.isEmpty)
    sent = feed.observe(session: "s", id: "b")
    #expect(sent == [.unobserveSubagent(sessionId: "s", subagentId: "a"), .observeSubagent(sessionId: "s", subagentId: "b")])
    // The first page leaving after the second one came must not end the second's observation
    sent = feed.unobserve(session: "s", id: "a")
    #expect(sent.isEmpty)
    #expect(feed.observed == SubagentFeed.Key(session: "s", id: "b"))
    sent = feed.unobserve(session: "s", id: "b")
    #expect(sent == [.unobserveSubagent(sessionId: "s", subagentId: "b")])
    sent = feed.unobserve(session: "s", id: "b")
    #expect(sent.isEmpty)
  }

  @Test func anOlderPushNeverReplacesANewerOne() {
    var feed = SubagentFeed()
    let kept = [2, 1, 2, 3].map { feed.receive(session: "s", id: "a", transcript: transcript($0)) }
    #expect(kept == [true, false, false, true])
    #expect(feed.transcript(session: "s", id: "a")?.rev == 3)
  }

  @Test func followingAChildOfAnotherSessionDropsTheOldSessionsTranscripts() {
    var feed = SubagentFeed()
    _ = feed.observe(session: "s", id: "a")
    feed.receive(session: "s", id: "a", transcript: transcript(1))
    feed.receive(session: "s", id: "b", transcript: transcript(1))
    _ = feed.observe(session: "s", id: "b")
    #expect(feed.transcript(session: "s", id: "a") != nil)
    _ = feed.observe(session: "t", id: "x")
    #expect(feed.transcript(session: "s", id: "a") == nil)
    #expect(feed.transcript(session: "s", id: "b") == nil)
  }
}

// MARK: - Demo

@MainActor struct SubagentDemoTests {
  private func model(_ screen: String = "chat", subagent: String?) -> AppModel {
    AppModel(options: LaunchOptions(fixture: "subagents", theme: nil, motion: false, locale: "en", screen: screen, subagent: subagent))
  }

  @Test func theLaunchArgumentPushesOverTheChat() {
    let child = model(subagent: "sa-relay")
    guard case .chat(let session)? = child.path.first else { Issue.record("no chat under the inspector"); return }
    #expect(child.path == [.chat(session), .subagent(session: session, id: "sa-relay")])
    #expect(model(subagent: "tree").path == [.chat(session), .subagents(session: session)])
    // Nothing to push over without a chat
    #expect(model("list", subagent: "sa-relay").path.isEmpty)
  }

  @Test func everyDelegationHasItsNodeAndEveryProcessItsTranscript() throws {
    let view = try #require(Fixtures.session("subagents"))
    let nodes = view.subagents ?? []
    let children = Fixtures.subagentTranscripts("subagents")
    for case .agent(let turn) in view.turns {
      for case .toolCall(let call) in turn.blocks {
        guard let id = call.subagentId else { continue }
        #expect(nodes.contains { $0.id == id }, "\(call.id) delegates to a missing node")
      }
    }
    for node in nodes where !receiptOnly(node) {
      #expect(children[node.id] != nil, "\(node.id) has no transcript")
    }
  }

  @Test func observingInTheDemoAnswersFromTheFixture() {
    let demo = model(subagent: nil)
    guard case .chat(let session)? = demo.path.first else { Issue.record("no chat"); return }
    demo.observeSubagent(session, "sa-relay")
    #expect(demo.subagentTranscript(session, "sa-relay")?.running == true)
    demo.unobserveSubagent(session, "sa-relay")
    #expect(demo.subagentFeed.observed == nil)
  }

  @Test func answeringAChildsCardSettlesItThroughTheParent() {
    let demo = model(subagent: nil)
    guard case .chat(let session)? = demo.path.first, let before = demo.views[session] else { Issue.record("no chat"); return }
    demo.observeSubagent(session, "sa-relay")
    let rev = demo.subagentTranscript(session, "sa-relay")?.rev ?? 0
    demo.choosePermission(session, block: "perm-relay", option: "allow")
    let relay = demo.views[session]?.subagents?.first { $0.id == "sa-relay" }
    #expect(relay?.permissions == nil)
    let held = demo.subagentTranscript(session, "sa-relay")
    #expect((held?.rev ?? 0) > rev)
    let cards = held?.turns.flatMap { turn -> [AgentBlock] in if case .agent(let a) = turn { a.blocks } else { [] } }
      .filter { if case .permission = $0 { true } else { false } }
    #expect(cards?.isEmpty == true)
    // The card was the child's: the root transcript stays as it was
    #expect(demo.views[session]?.turns == before.turns)
  }

  @Test func subagentPatchAppliesIncrementallyAndResyncsOnceOnMismatch() {
    var feed = SubagentFeed()
    _ = feed.observe(session: "s1", id: "n1")
    let r1User = Turn.user(UserTurn(text: "round 1"))
    let r1Agent = Turn.agent(AgentTurn(blocks: [.text(TextBlock(markdown: "answer 1"))], stop: .end_turn))
    let r2User = Turn.user(UserTurn(text: "round 2"))
    let r2Agent = Turn.agent(AgentTurn(blocks: [.text(TextBlock(markdown: "hello", streaming: true))]))
    feed.receive(session: "s1", id: "n1", transcript: SubagentTranscript(rev: 5, running: true, turns: [r1User, r1Agent, r2User, r2Agent]))

    let patch = SubagentPatch(sessionId: "s1", subagentId: "n1", base: 5, rev: 6, running: false, keep: 3,
                              turns: [.agent(AgentTurn(blocks: [], stop: .end_turn))], keepBlocks: 1, blocks: [],
                              textAppend: " world", textStreaming: .sealed, textEndedAt: 42)
    #expect(feed.receive(patch: patch) == nil)
    let after = feed.transcript(session: "s1", id: "n1")
    #expect(after?.rev == 6)
    #expect(after?.running == false)
    #expect(after?.turns.count == 4)
    if case .agent(let a)? = after?.turns.last, case .text(let tb)? = a.blocks.first {
      #expect(tb.markdown == "hello world")
      #expect(tb.streaming == false)
      #expect(tb.endedAt == 42)
    } else {
      Issue.record("expected patched text block")
    }

    // Mismatched base triggers one observeSubagent resync until a whole snapshot arrives
    let gap = SubagentPatch(sessionId: "s1", subagentId: "n1", base: 8, rev: 9, running: true, keep: 3, turns: [])
    #expect(feed.receive(patch: gap) == .observeSubagent(sessionId: "s1", subagentId: "n1"))
    #expect(feed.receive(patch: gap) == nil)
  }
}

// MARK: - Inspector rows & collection layout

@MainActor struct SubagentInspectorItemsTests {
  @Test func appendsLoadingResultSlicesAndDisconnectedFooterRows() {
    let running = node("sa-load", state: "running")
    let emptyView = SessionView(id: "subagent:sa-load", agent: "codex", title: "Task", cwd: "/tmp", turns: [], running: false)
    let loadingItems = inspectorItems(view: emptyView, node: running, loaded: false)
    #expect(loadingItems.map(\.id) == [ThreadItem.subagentLoadingID])

    let longResult = (0..<8).map { i in "Paragraph \(i): " + String(repeating: "Detailed subagent summary text. ", count: 8) }.joined(separator: "\n\n")
    let escaped = String(data: try! JSONEncoder().encode(longResult), encoding: .utf8)!
    let receipt = try! JSONDecoder().decode(SubagentSummary.self, from: Data("""
      {"id":"sa-rec","turnIndex":1,"visibility":"receipt","state":"completed","stateSource":"agent","announcedAt":1000,"result":\(escaped)}
      """.utf8))
    let receiptItems = inspectorItems(view: emptyView, node: receipt, loaded: false)
    #expect(receiptItems.first?.id == ThreadItem.subagentResultHeaderID)
    let resultPieces = receiptItems.filter { $0.id.hasPrefix("sr.") }
    #expect(resultPieces.count > 1)

    let lost = node("sa-lost", state: "disconnected")
    let lostItems = inspectorItems(view: emptyView, node: lost, loaded: true)
    #expect(lostItems.last?.id == ThreadItem.subagentDisconnectedID)
  }
}

#if os(iOS)
@MainActor @Suite(.serialized) struct SubagentInspectorCollectionTests {
  @Test func unchangedChildRowOpensOnTheResumedModel() throws {
    let previous = AppModel(blank: .current([]))
    previous.path = [.chat("parent")]
    let wire = ThreadWire()
    var values = EnvironmentValues()
    values.inspectSubagent = SubagentInspect(session: "parent", model: previous)
    wire.update(from: values)

    // Same chat, same child, same sync flags. Only the owner of the navigation stack changed.
    let next = AppModel(blank: .current([]))
    next.resume(from: previous)
    values.inspectSubagent = SubagentInspect(session: "parent", model: next)
    wire.update(from: values)

    let inspect = try #require(wire.inspectSubagent)
    inspect.run("child")
    #expect(next.path == [.chat("parent"), .subagent(session: "parent", id: "child")])
    #expect(previous.path == [.chat("parent")])
  }

  /// A multi-round summoned subagent loads asynchronously after the inspector mounts its loading row.
  /// Hosting the inspector on `TranscriptCollection` settles at the bottom with no overlapping cells across rounds.
  @Test func delayedMultiRoundTranscriptSettlesAtBottomWithoutOverlap() async throws {
    let child = try JSONDecoder().decode(SubagentSummary.self, from: Data("""
      {"id":"sa-r7","turnIndex":13,"visibility":"session","title":"Multi-round review","state":"completed",
       "stateSource":"agent","announcedAt":1000,
       "harness":{"agent":"codex","mode":"bypass","thread":"th-1","round":7}}
      """.utf8))
    let table = """
      | Item | Detail | Metric |
      | --- | --- | --- |
      | Frame 0-64 | Approach shot with wide framing | 12.81 |
      | Frame 65-144 | Side cut and low angle tracking | 8.42 |
      | Frame 193-228 | Rapid push-in and freeze | 2.89 |
      """
    var turns: [Turn] = []
    for round in 1...7 {
      turns.append(.user(UserTurn(text: "Round \(round) task: " + String(repeating: "Inspect frame alignment and report findings. ", count: 14))))
      let reply = (0..<6).map { s in
        "### Round \(round) Section \(s)\n\n" + table + "\n\n" + String(repeating: "Verified camera and projection metrics for round \(round). ", count: 8)
      }.joined(separator: "\n\n")
      turns.append(.agent(AgentTurn(blocks: [.text(TextBlock(markdown: reply))], stop: .end_turn)))
    }

    let model = AppModel(blank: LaunchOptions.current([]))
    let sid = "parent-multi-round"
    var parent = SessionView(id: sid, agent: "antigravity", title: "Parent", cwd: "/tmp", turns: [], running: false)
    parent.subagents = [child]
    model.views[sid] = parent

    let host = UIHostingController(rootView: NavigationStack {
      SubagentInspector(session: sid, id: child.id)
    }
    .measuresRoom()
    .environment(model)
    .environment(\.motionEnabled, false))
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(150))

    func findCollection(_ root: UIView) -> TranscriptCollectionView? {
      if let cv = root as? TranscriptCollectionView { return cv }
      for sub in root.subviews { if let found = findCollection(sub) { return found } }
      return nil
    }
    let cv = try #require(findCollection(window))
    #expect(cv.numberOfItems(inSection: 0) == 1)

    model.subagentFeed.receive(session: sid, id: child.id,
                               transcript: SubagentTranscript(rev: 1, running: false, turns: turns))
    try await Task.sleep(for: .milliseconds(300))
    cv.layoutIfNeeded()

    #expect(cv.numberOfItems(inSection: 0) > turns.count)
    #expect(cv.maintainsBottomAnchor)
    #expect(cv.distanceToEnd <= 2)

    func assertNoOverlap() {
      let frames = cv.visibleCells.compactMap { cell -> (Int, CGRect)? in
        guard let idx = cv.indexPath(for: cell)?.item else { return nil }
        return (idx, cell.frame)
      }.sorted { $0.0 < $1.0 }
      #expect(!frames.isEmpty)
      for i in 0..<frames.count {
        for j in (i + 1)..<frames.count {
          let inter = frames[i].1.intersection(frames[j].1)
          #expect(inter.isNull || inter.height <= 1, "Cells #\(frames[i].0) and #\(frames[j].0) overlapped by \(inter.height)pt")
        }
      }
    }

    assertNoOverlap()
    for step in 1...6 {
      let nextY = max(-cv.adjustedContentInset.top, cv.contentOffset.y - CGFloat(step) * 700)
      cv.setContentOffset(CGPoint(x: 0, y: nextY), animated: false)
      cv.layoutIfNeeded()
      try await Task.sleep(for: .milliseconds(60))
      assertNoOverlap()
    }
  }

  /// A running 3-round subagent with a long settled round 2 reply, a tall round 3 user prompt bubble, and live
  /// streaming updates in round 3 stays non-overlapping across initial load and incremental streaming updates.
  @Test func runningMultiRoundTranscriptWithTallPromptStreamsWithoutOverlap() async throws {
    let child = try JSONDecoder().decode(SubagentSummary.self, from: Data("""
      {"id":"sa-r3-live","turnIndex":5,"visibility":"session","title":"Reviewer follow-up after fixes","state":"running",
       "stateSource":"agent","announcedAt":1000,"controls":{"cancel":true},
       "harness":{"agent":"acpira","mode":"bypass","thread":"th-live","round":3}}
      """.utf8))
    let longReply = (0..<12).map { i in
      "- **Check \(i)**: " + String(repeating: "Verified routing, credentials, EOF and cancellation boundaries. ", count: 6)
    }.joined(separator: "\n")
    let tallPrompt = "Please re-review the fixes:\n\n" + (0..<14).map { i in
      "- Item \(i): `cargo test --offline -p sample-core -p sample-llm` verified build lint and boundaries."
    }.joined(separator: "\n")
    let baseTurns: [Turn] = [
      .user(UserTurn(text: "Round 1 review brief")),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: longReply))], stop: .end_turn)),
      .user(UserTurn(text: "Round 2 review brief")),
      .agent(AgentTurn(blocks: [.text(TextBlock(markdown: longReply))], stop: .end_turn)),
      .user(UserTurn(text: tallPrompt)),
      .agent(AgentTurn(blocks: [
        .text(TextBlock(markdown: "Reviewing all 13 items in order.", streaming: false)),
        .toolCall(ToolCallBlock(id: "c1", kind: .execute, verb: "Running", target: "cargo test --offline", status: .in_progress)),
      ], startedAt: 1000)),
    ]

    let model = AppModel(blank: LaunchOptions.current([]))
    let sid = "parent-live-multi-round"
    var parent = SessionView(id: sid, agent: "antigravity", title: "Parent", cwd: "/tmp", turns: [], running: true)
    parent.subagents = [child]
    model.views[sid] = parent

    let host = UIHostingController(rootView: NavigationStack {
      SubagentInspector(session: sid, id: child.id)
    }
    .measuresRoom()
    .environment(model)
    .environment(\.motionEnabled, false))
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 402, height: 874))
    window.rootViewController = host
    window.makeKeyAndVisible()
    defer { window.isHidden = true; window.rootViewController = nil }

    host.view.layoutIfNeeded()
    try await Task.sleep(for: .milliseconds(120))

    func findCollection(_ root: UIView) -> TranscriptCollectionView? {
      if let cv = root as? TranscriptCollectionView { return cv }
      for sub in root.subviews { if let found = findCollection(sub) { return found } }
      return nil
    }
    let cv = try #require(findCollection(window))

    func assertNoOverlap() {
      let frames = cv.visibleCells.compactMap { cell -> (Int, CGRect)? in
        guard let idx = cv.indexPath(for: cell)?.item else { return nil }
        return (idx, cell.frame)
      }.sorted { $0.0 < $1.0 }
      #expect(!frames.isEmpty)
      for i in 0..<frames.count {
        for j in (i + 1)..<frames.count {
          let inter = frames[i].1.intersection(frames[j].1)
          #expect(inter.isNull || inter.height <= 1, "Cells #\(frames[i].0) and #\(frames[j].0) overlapped by \(inter.height)pt")
        }
      }
    }

    _ = model.subagentFeed.observe(session: sid, id: child.id)
    model.subagentFeed.receive(session: sid, id: child.id,
                               transcript: SubagentTranscript(rev: 1, running: true, turns: baseTurns))
    try await Task.sleep(for: .milliseconds(250))
    cv.layoutIfNeeded()
    assertNoOverlap()

    // Stream an incremental patch into round 3 while open
    let patch = SubagentPatch(sessionId: sid, subagentId: child.id, base: 1, rev: 2, running: true, keep: 5,
                              turns: [.agent(AgentTurn(blocks: [], startedAt: 1000))], keepBlocks: 1,
                              blocks: [
                                .toolCall(ToolCallBlock(id: "c1", kind: .execute, verb: "Ran", target: "cargo test --offline", status: .completed)),
                                .toolCall(ToolCallBlock(id: "c2", kind: .read, verb: "Reading", target: "crates/sample-core/src/config.rs", status: .in_progress)),
                              ])
    #expect(model.subagentFeed.receive(patch: patch) == nil)
    #expect(model.subagentFeed.transcript(session: sid, id: child.id)?.rev == 2)
    try await Task.sleep(for: .milliseconds(150))
    cv.layoutIfNeeded()
    assertNoOverlap()

    // Scroll up into the boundary between round 2's long reply and round 3's tall user prompt bubble
    for step in 1...4 {
      let nextY = max(-cv.adjustedContentInset.top, cv.contentOffset.y - CGFloat(step) * 350)
      cv.setContentOffset(CGPoint(x: 0, y: nextY), animated: false)
      cv.layoutIfNeeded()
      try await Task.sleep(for: .milliseconds(50))
      assertNoOverlap()
    }
  }
}
#endif
