import AcpiraDesign
import AcpiraFixtures
import AcpiraModels
import Foundation
import Testing
@testable import AcpiraUI

// The cards' logic, case for case with the TypeScript it ports: chat/planReview.ts, chat/planSections.ts,
// chat/turnOutcome.ts, shared/turnErrors.ts, chat/dockPlan.ts's plan gate, Notice.tsx's state table, and the demo
// engine's plan, compaction and session-state actions.

private func decode<T: Decodable>(_ json: String) -> T {
  try! JSONDecoder().decode(T.self, from: Data(json.utf8))
}

private func agentTurns(_ name: String) -> [AgentTurn] {
  (Fixtures.session(name)?.turns ?? []).compactMap { if case .agent(let a) = $0 { a } else { nil } }
}

private let claudeOptions: [PermissionOption] = decode("""
  [{"id":"exit-plan-bypass","label":"Yes, and bypass permissions","kind":"allow_always"},
   {"id":"exit-plan-default","label":"Yes, manually approve edits","kind":"allow_once"},
   {"id":"reject","label":"No, keep planning","kind":"reject_once"}]
  """)

@MainActor struct PlanReviewTests {
  @Test func reviseIsTheRejectOnceThatKeepsPlanning() throws {
    let claude: PermissionBlock = decode(#"{"id":"p","title":"Approve Plan","planId":"x","options":[]}"#)
    var review = claude
    review.options = claudeOptions
    #expect(reviseOption(review)?.id == "reject")
    // Kimi's reject-and-exit is another decision: it stays among the extra approvals
    review.options = decode(#"[{"id":"reject_exit","label":"Reject and exit Plan mode","kind":"reject_once"},{"id":"build","label":"Build","kind":"allow_once"}]"#)
    #expect(reviseOption(review) == nil)
    review.options = decode(#"[{"id":"r","label":"拒绝并退出计划模式","kind":"reject_once"}]"#)
    #expect(reviseOption(review) == nil)
  }

  @Test func pendingReviewIsTheNewestTurnsPlanApproval() throws {
    let plan = try #require(Fixtures.session("plan"))
    #expect(pendingPlanReview(plan.turns)?.id == "perm-plan-2")
    #expect(pendingPlanReview(try #require(Fixtures.session("showcase")).turns) == nil)
  }

  @Test func aSavedPlanCutsTheTurn() throws {
    let built = try #require(agentTurns("plan").first)
    let sections = splitPlanSections(built.blocks)
    #expect(sections.map(\.key) == ["start", "plan-1"])
    #expect(sections[0].plan?.id == "plan-1")
    // The continuation after the card: the edit and the reply
    #expect(sections[1].blocks.count == 2)
    // A question's own tool row goes (its record holds it), an empty thought too
    let records = try #require(agentTurns("records").first)
    let kept = splitPlanSections(records.blocks + [.thought(ThoughtBlock(text: "  "))])[0].blocks
    #expect(!kept.contains { $0.toolCall?.id == "t-q" })
    #expect(kept.count == records.blocks.count - 1)
  }

  @Test func workAfterAFinalReplyStartsAStretch() {
    let blocks: [AgentBlock] = decode(#"""
      [{"type":"tool_call","id":"t1","kind":"read","verb":"Read","status":"completed"},
       {"type":"text","markdown":"Recorded.","phase":"final"},
       {"type":"tool_call","id":"t2","kind":"read","verb":"Read","status":"completed"},
       {"type":"text","markdown":"Again."}]
      """#)
    let sections = splitPlanSections(blocks)
    #expect(sections.map(\.key) == ["start", "resume:2"])
    #expect(splitCodexBlocks(sections[0].blocks).reply.map(\.markdown) == ["Recorded."])
    // Unmarked prose between tools stays one stretch
    #expect(splitPlanSections([blocks[0], blocks[3], blocks[2]]).count == 1)
  }

  @Test func stretchBoundariesCarryIndependentTiming() {
    let blocks: [AgentBlock] = decode(#"""
      [{"type":"tool_call","id":"t1","kind":"read","verb":"Read","status":"completed"},
       {"type":"plan_document","id":"p1","title":"Plan","markdown":"# Plan","toolCallId":"t1","status":"approved","endedAt":10000,"resumedAt":25000},
       {"type":"tool_call","id":"t2","kind":"edit","verb":"Edit","status":"completed"},
       {"type":"text","markdown":"Waiting.","phase":"final","endedAt":40000,"resumedAt":90000},
       {"type":"tool_call","id":"t3","kind":"read","verb":"Read","status":"completed"},
       {"type":"text","markdown":"Done."}]
      """#)
    let sections = splitPlanSections(blocks)
    #expect(sections.map(\.key) == ["start", "p1", "resume:4"])
    #expect(sections.map(\.startedAt) == [nil, 25_000, 90_000])
    #expect(sections.map(\.endedAt) == [10_000, 40_000, nil])
  }

  @Test func headingNamesTheCardAndLeavesTheBody() {
    let doc: PlanDocumentBlock = decode(#"{"id":"d","title":"Ship it","markdown":"\n# Ship it\n\nStep one.","toolCallId":"t","status":"ready"}"#)
    #expect(planHeading(doc).title == "Ship it")
    #expect(planHeading(doc).body == "Step one.")
    var plain = doc
    plain.title = "Plan"
    plain.markdown = "Just steps."
    #expect(planHeading(plain).title == t("plan.title"))
    #expect(planHeading(plain).body == "Just steps.")
  }

  @Test func executorPicksOnlyWhatTheControlOffers() throws {
    let controls = try #require(Fixtures.session("plan")).controls
    let current = PlanExecutor(controls: controls, selected: nil)
    #expect(current.value == "claude-fable-5-1-xhigh")
    #expect(current.pick == ModelPick(configId: "model", value: "claude-fable-5-1-xhigh"))
    #expect(PlanExecutor(controls: controls, selected: "claude-opus-4-8").value == "claude-opus-4-8")
    // A pick the control no longer offers falls back to the model in force
    #expect(PlanExecutor(controls: controls, selected: "gone").value == "claude-fable-5-1-xhigh")
    #expect(PlanExecutor(controls: SessionControls(), selected: nil).pick == nil)
  }

  @Test func planOptionsReadAsPlanChoices() {
    let build: PermissionOption = decode(#"{"id":"b","label":"Build","kind":"allow_once"}"#)
    let revise: PermissionOption = decode(#"{"id":"r","label":"Revise","kind":"reject_once"}"#)
    #expect(permissionOption(build, plan: true).label == t("plan.build"))
    #expect(permissionOption(revise, plan: true).label == t("plan.revise"))
    // Outside a plan the bare words stay the agent's
    #expect(permissionOption(build).label == "Build")
    #expect(permissionOption(claudeOptions[1], plan: true).label == t("permission.plan.manual"))
  }

  @Test func aFollowUpStaysInTheThreadWhileTheEngineStagesIt() {
    let done: AgentBlock = decode(#"{"type":"plan","entries":[{"title":"Test","status":"completed"}]}"#)
    let old = AgentTurn(blocks: [done], stop: .end_turn)
    var view = SessionView(id: "s", agent: "fake", title: "", cwd: "", turns: [.user(UserTurn(text: "work")), .agent(old)])
    let sent = [Outgoing(text: "follow up", attachments: [], after: view)]
    let before = heldPrompt(view, outgoing: sent)
    let stage = heldStage(view, outgoing: sent, agent: "fake")
    // The running flag can arrive a push before the engine appends the prompt and its reply.
    view.running = true
    #expect(dockPlan(view.turns, running: view.running) == nil)
    #expect(heldPrompt(view, outgoing: sent) == before)
    #expect(heldStage(view, outgoing: sent, agent: "fake") == stage)
    // The next push can carry just the user's bubble while a beforePrompt hook runs.
    var prompt = UserTurn(text: "follow up")
    prompt.id = "p"
    view.turns.append(.user(prompt))
    let second = Outgoing(text: "later", attachments: [], after: view)
    let shown = heldPrompt(view, outgoing: [second])
    #expect(shown.queued?.map(\.text) == ["later"])
    #expect(heldStage(view, outgoing: sent, agent: "fake") == nil)
    let echoed = heldPrompt(view, outgoing: sent)
    #expect(heldPrompt(view) == echoed)
    view.turns.append(.agent(AgentTurn()))
    #expect(echoed == view)
    #expect(shown.turns == view.turns)
    #expect(heldPrompt(view, outgoing: sent) == view)
    #expect(heldStage(view, outgoing: sent, agent: "fake") == nil)
    // A prompt with captured settings can wait behind an active /compact.
    prompt.settings = TurnSettings()
    view.turns = [.agent(AgentTurn()), .user(prompt)]
    #expect(heldPrompt(view) == view)
    #expect(dockPlan([.agent(AgentTurn(blocks: [done]))], running: true)?.count == 1)
  }

  @Test func aPlanWaitingForBuildKeepsItsListOutOfTheDock() throws {
    let plan = try #require(Fixtures.session("plan"))
    #expect(dockPlan(plan.turns, running: plan.running) == nil)
    var built = plan
    guard case .agent(var last)? = built.turns.last else { Issue.record("no agent turn"); return }
    last.blocks = last.blocks.map { block in
      if case .planDocument(var d) = block { d.status = "executing"; return .planDocument(d) }
      return block
    }
    built.turns[built.turns.count - 1] = .agent(last)
    #expect(dockPlan(built.turns, running: true)?.count == 3)
  }
}

@MainActor struct TurnOutcomeTests {
  @Test func promptErrorAbsorbsItsErrorNotices() throws {
    let turns = agentTurns("notices")
    // The stream error turn: no failure id, so its error notice joins the closing row
    #expect(absorbedNotices(turns[1]).map(\.id) == ["stream-1"])
    #expect(!displayTurn(turns[1], absorbed: absorbedNotices(turns[1])).blocks.contains { if case .notice = $0 { true } else { false } })
    // An AIR failure names its notice: that one is suppressed instead, nothing absorbed
    let failure = try #require(agentTurns("failure").first)
    #expect(absorbedNotices(failure).isEmpty)
    #expect(failure.error?.failureId == "turn-1:error")
  }

  @Test func turnActionsNeedContentOrAnError() {
    var turn = AgentTurn(blocks: [.notice(decode(#"{"id":"n","severity":"warning","title":"x"}"#))], stop: .end_turn)
    #expect(!showsTurnActions(turn, running: false))
    turn.stop = .error
    #expect(showsTurnActions(turn, running: false))
    #expect(!showsTurnActions(turn, running: true))
  }

  @Test func compactionAloneOffersNoTurnActions() {
    var turn = AgentTurn(blocks: [.compaction(decode(#"{"id":"compact","status":"completed"}"#))], stop: .end_turn)
    #expect(!hasTurnContent(turn))
    #expect(!showsTurnActions(turn, running: false))
    // A reply that also compacted still owns its normal actions.
    turn.blocks.append(.text(decode(#"{"markdown":"Done."}"#)))
    #expect(hasTurnContent(turn))
    #expect(showsTurnActions(turn, running: false))
  }

  @Test func lastForkableTurnSkipsRunningTailAndCompactions() {
    let reply = Turn.agent(AgentTurn(blocks: [.text(decode(#"{"markdown":"Answer"}"#))], stop: .end_turn))
    let compact = Turn.agent(AgentTurn(blocks: [.compaction(decode(#"{"id":"c","status":"completed"}"#))], stop: .end_turn))
    let streaming = Turn.agent(AgentTurn(blocks: [.text(decode(#"{"markdown":"..."}"#))]))
    var view = SessionView(id: "s1", agent: "claude", title: "t", cwd: "/w",
                           turns: [.user(UserTurn(text: "hi")), reply, .user(UserTurn(text: "/compact")), compact], running: false)
    #expect(lastForkableTurn(in: view) == 1)
    view.turns = [.user(UserTurn(text: "hi")), reply, .user(UserTurn(text: "next")), streaming]
    view.running = true
    #expect(lastForkableTurn(in: view) == 1)
    view.turns = [.user(UserTurn(text: "hi")), streaming]
    #expect(lastForkableTurn(in: view) == nil)
  }

  @Test func runningCompactTurnWithoutUpdatesShowsInProgressCompaction() throws {
    let empty: AgentTurn = decode(#"{"blocks":[],"command":{"name":"compact"}}"#)
    #expect(isCompactTurn(empty))
    let shown = compactionForDisplay(empty, running: true)
    let block = try #require(shown.blocks.first)
    guard case .compaction(let c) = block else { Issue.record("expected compaction block"); return }
    #expect(c.status == .in_progress)
    #expect(shown.blocks.count == 1)
    #expect(isCompactTurn(AgentTurn(), prompt: UserTurn(text: "/compact")))
    #expect(!isCompactTurn(AgentTurn(), prompt: UserTurn(text: "/compactify")))
  }

  @Test func aRevisedPlanEndsQuietly() {
    let doc: PlanDocumentBlock = decode(#"{"id":"d","title":"T","markdown":"m","toolCallId":"t","status":"rejected"}"#)
    var turn = AgentTurn(blocks: [.planDocument(doc)], stop: .cancelled)
    #expect(revisedPlanEnd(turn))
    #expect(displayTurn(turn, absorbed: []).stop == nil)
    turn.blocks = []
    #expect(!revisedPlanEnd(turn))
  }

  @Test func aLostObservationStopsTheClock() throws {
    let records = try #require(agentTurns("records").first)
    let lost = try #require(records.blocks.first { $0.toolCall?.id == "t-lost" })
    #expect(observedBlock(lost).toolCall?.status == .cancelled)
    #expect(toolVerb(observedBlock(lost).toolCall!) == t("observation.unknownTool"))
    let settled = try #require(records.blocks.first { $0.toolCall?.id == "t-q" })
    #expect(observedBlock(settled) == settled)
  }

  @Test func contextLengthErrors() {
    #expect(isContextLengthError(decode(#"{"message":"x","kind":"context_length_exceeded"}"#)))
    #expect(isContextLengthError(decode(#"{"message":"prompt is too long: 212034 tokens > 200000 maximum"}"#)))
    #expect(isContextLengthError(decode(#"{"message":"This model's maximum context length is 128000 tokens"}"#)))
    #expect(!isContextLengthError(decode(#"{"message":"Upstream model returned 529: overloaded"}"#)))
    #expect(!isContextLengthError(nil))
  }
}

@MainActor struct NoticeStateTests {
  private func agent(_ json: String) -> AgentInfo { decode(json) }

  @Test func readyAndStartingShowNoCard() throws {
    #expect(noticeState(try #require(Fixtures.session("showcase")), agent: nil) == nil)
    #expect(noticeState(try #require(Fixtures.session("connecting")), agent: nil) == nil)
  }

  @Test func signInOffersOnlyTerminalFreeMethods() throws {
    let login = try #require(Fixtures.session("login"))
    let state = try #require(noticeState(login, agent: agent(#"{"id":"grok","name":"Grok Build"}"#)))
    #expect(state.title == t("notice.login.title", ["agent": "Grok Build"]))
    #expect(state.text == t("mobile.notice.loginOnComputer"))
    #expect(state.primary == .login(id: "xai.api_key", name: t("notice.method.grok:xai.api_key")))
    #expect(state.others.isEmpty)
    #expect(state.showRetry)
    #expect(state.detail == login.error)
  }

  @Test func aLockedStoreIsUnlockedOnTheComputer() throws {
    var login = try #require(Fixtures.session("login"))
    login.agent = "devin"
    let state = try #require(noticeState(login, agent: agent(#"{"id":"devin","name":"Devin","accounts":true,"credentialsLocked":true}"#)))
    #expect(state.icon == .keyRound)
    #expect(state.text == t("mobile.notice.unlockOnComputer"))
    #expect(state.primary == nil)
  }

  @Test func watchingKeepsOneDraftUntilControlArrives() throws {
    let model = AppModel(options: LaunchOptions(fixture: "readonly", motion: false, screen: "chat"))
    var view = try #require(Fixtures.session("readonly"))
    let draft = model.draft(for: view.id)
    draft.text = "still typing"
    for (state, status, standby, takeover) in [("live", SessionStatus.readonly, false, true),
                                               ("snapshot", .ready, true, true), ("disconnected", .readonly, false, false)] {
      view.runDevice = decode("{\"name\":\"Laptop\",\"state\":\"\(state)\"}")
      view.status = status
      view.standbyCopy = standby
      view.canTakeOver = standby ? nil : takeover
      model.views[view.id] = view
      #expect(WatchDraft(view)?.canTakeOver == takeover)
      #expect(noticeState(view, agent: nil) == nil)
      model.send(view.id, text: draft.text, attachments: [])
      #expect(model.views[view.id] == view)
      #expect(model.draft(for: view.id).text == "still typing")
    }
    view.status = .ready
    view.runDevice?.state = "control"
    #expect(WatchDraft(view) == nil)
    view.runDevice = nil
    #expect(WatchDraft(view) == nil)
    #expect(model.draft(for: view.id) === draft)
  }

  @Test func aMirrorIsTakenOverOrContinuedAnew() throws {
    let readonly = try #require(Fixtures.session("readonly").flatMap { noticeState($0, agent: nil) })
    #expect(readonly.primary == .takeOver)
    #expect(readonly.others == [.newSession])
    #expect(readonly.text == Fixtures.session("readonly")?.error)
    let closed = try #require(Fixtures.session("closed").flatMap { noticeState($0, agent: nil) })
    #expect(closed.primary == .newSession)
    #expect(closed.others.isEmpty)
  }

  @Test func errorsRetryOrTakeOverTheLock() throws {
    var session = try #require(Fixtures.session("error"))
    let plain = try #require(noticeState(session, agent: nil))
    #expect(plain.primary == .restart)
    #expect(plain.text == session.error)
    #expect(!plain.showRetry)
    session.canTakeOver = true
    let held = try #require(noticeState(session, agent: nil))
    #expect(held.primary == .takeOver)
    #expect(held.title == t("notice.takeOver.title"))
    #expect(held.detail == session.error)
    #expect(held.showRetry)
  }
}

@Suite @MainActor struct CardActionTests {
  private func model(_ fixture: String) -> AppModel {
    AppModel(options: LaunchOptions(fixture: fixture, theme: nil, motion: false, locale: "en", screen: "chat"))
  }

  private func lastAgent(_ m: AppModel, _ id: String) -> AgentTurn? {
    m.views[id]?.turns.reversed().lazy.compactMap { if case .agent(let a) = $0 { a } else { nil } }.first
  }

  private func plan(_ turn: AgentTurn?, _ id: String) -> PlanDocumentBlock? {
    turn?.blocks.lazy.compactMap { if case .planDocument(let d) = $0, d.id == id { d } else { nil } }.first
  }

  @Test func buildAnswersTheCardAndRunsOnTheChosenModel() {
    let m = model("plan")
    let id = m.fixtureId("plan")
    m.buildPlan(id, plan: "plan-2", option: nil, model: ModelPick(configId: "model", value: "claude-opus-4-8"))
    let turn = lastAgent(m, id)
    #expect(plan(turn, "plan-2")?.status == "executing")
    #expect(!(turn?.blocks.contains { if case .permission = $0 { true } else { false } } ?? true))
    #expect(m.views[id]?.controls.options.first?.value == "claude-opus-4-8")
    #expect(m.views[id]?.running == true)
  }

  @Test func aSendWhileThePlanWaitsRevisesIt() {
    let m = model("plan")
    let id = m.fixtureId("plan")
    let before = m.views[id]!.turns.count
    m.send(id, text: "Keep it to one script", attachments: [])
    let view = m.views[id]!
    #expect(view.queued == nil)
    #expect(view.turns.count == before + 2)
    guard case .agent(let revised) = view.turns[before - 1] else { Issue.record("no plan turn"); return }
    #expect(plan(revised, "plan-2")?.status == "rejected")
    #expect(revised.stop == .cancelled)
    #expect(revisedPlanEnd(revised))
    if case .user(let u) = view.turns[before] { #expect(u.text == "Keep it to one script") } else { Issue.record("no prompt") }
  }

  @Test func compactPlaysAnAutomaticTurn() {
    let m = model("context")
    let id = m.fixtureId("context")
    let before = m.views[id]!.turns.count
    m.compact(id)
    let view = m.views[id]!
    #expect(view.turns.count == before + 2)
    if case .user(let u) = view.turns[before] { #expect(u.auto == true && u.autoReason == "compact") } else { Issue.record("no prompt") }
    #expect(view.running)
  }

  @Test func sessionCardsSettleInTheDemo() {
    for fixture in ["login", "readonly", "error"] {
      let m = model(fixture)
      let id = m.fixtureId(fixture)
      switch fixture {
      case "login": m.login(id, method: "xai.api_key")
      case "readonly": m.takeOver(id)
      default: m.restart(id)
      }
      #expect(m.views[id]?.status == .ready)
      #expect(m.views[id]?.error == nil)
    }
  }

  @Test func failureRemedies() {
    let m = model("failure")
    let id = m.fixtureId("failure")
    m.failureAction(id, .new_session)
    #expect(m.path.last == .new(agent: "codex", cwd: m.views[id]?.cwd))
    let before = m.views[id]!.turns.count
    // The failed turn started: retry resends its prompt
    m.failureAction(id, .retry)
    #expect(m.views[id]?.turns.count == before)
    #expect(m.views[id]?.running == true)
  }
}

@MainActor struct QuotaBarsTests {
  private func window(_ id: String, _ remaining: Double, resetsAt: String? = nil) -> QuotaWindow {
    decode(#"{"id":"\#(id)","remaining":\#(remaining)\#(resetsAt.map { #","resetsAt":"\#($0)""# } ?? "")}"#)
  }

  @Test func cooldownNeedsFreshAnswersForEveryNonPluginLogin() throws {
    var agent = AgentInfo(id: "devin", name: "Devin")
    agent.quotaCooldown = 60
    var accounts: [AccountInfo] = decode(#"""
    [
      {"id":"a","agent":"devin","label":"A","quota":{"windows":[],"fetchedAt":"2026-10-09T09:00:30Z"}},
      {"id":"b","agent":"devin","label":"B","quota":{"windows":[],"fetchedAt":"2026-10-09T09:00:00Z"}},
      {"id":"c","agent":"devin","label":"C","plugin":"external"}
    ]
    """#)
    let fresh = try #require(QuotaRefresh(agent: agent, accounts: accounts))
    #expect(fresh.dataUntil == QuotaTime.parse("2026-10-09T09:01:00Z"))
    accounts[1].quota = nil
    accounts[1].quotaIssue = .rate_limited
    let partial = try #require(QuotaRefresh(agent: agent, accounts: accounts))
    #expect(partial.dataUntil == nil && !partial.rateLimited)
    accounts[0].quotaIssue = .rate_limited
    #expect(QuotaRefresh(agent: agent, accounts: accounts)?.rateLimited == true)
    agent.credentialsLocked = true
    #expect(QuotaRefresh(agent: agent, accounts: accounts) == nil)
  }

  @Test func manualOnlyLocalQuotaCanBeRequestedWithoutAnEarlierRead() {
    var agent: AgentInfo = decode(#"{"id":"fake","name":"Fake","manualQuota":true,"localAccount":{"label":"A","status":"ready"}}"#)
    #expect(QuotaRefresh(agent: agent, accounts: []) != nil)
    agent.localAccount?.status = "login_required"
    #expect(QuotaRefresh(agent: agent, accounts: []) == nil)
  }

  @Test func aPausedClaudeLoginKeepsItsPlanAndDoesNotEnableAnEarlyRefresh() throws {
    let agent = AgentInfo(id: "claude", name: "Claude Code")
    let accounts: [AccountInfo] = decode(#"""
    [
      {"id":"a","agent":"claude","label":"A","quotaRetryAt":"2026-10-09T09:05:00Z","quota":{"windows":[],"fetchedAt":"2026-10-09T08:59:00Z"}},
      {"id":"b","agent":"claude","label":"B","quota":{"windows":[],"fetchedAt":"2026-10-09T09:00:00Z"}}
    ]
    """#)
    let refresh = try #require(QuotaRefresh(agent: agent, accounts: accounts))
    #expect(refresh.dataUntil == QuotaTime.parse("2026-10-09T09:00:15Z"))
    #expect(!refresh.rateLimited)
    #expect(savedAccountIssue(agent: agent, account: accounts[0]) == nil)
  }

  @Test func labelPairsGroupsMatchingConsecutiveLabels() throws {
    let antigravity = [
      window("5hGemini", 0.84), window("weeklyGemini", 0.78),
      window("5hClaude", 1.0), window("weeklyClaude", 1.0),
    ]
    let pairs = try #require(QuotaTime.labelPairs(antigravity))
    #expect(pairs.count == 2)
    #expect(pairs[0].first.id == "5hGemini" && pairs[0].second.id == "weeklyGemini")
    #expect(pairs[1].first.id == "5hClaude" && pairs[1].second.id == "weeklyClaude")

    // Unpaired windows stay nil
    #expect(QuotaTime.labelPairs([window("daily", 0.12), window("weekly", 0.58)]) == nil)
    #expect(QuotaTime.labelPairs([window("weekly", 0.91)]) == nil)
    #expect(QuotaTime.labelPairs([]) == nil)
  }

  @Test func resetTextShortensBareNarrowCells() throws {
    let saved = L10n.locale
    defer { L10n.setLocale(saved) }
    L10n.setLocale("en")
    let now = try #require(QuotaTime.parse("2026-10-09T09:00:00.000Z"))
    let hours = window("5hGemini", 0.84, resetsAt: "2026-10-09T11:35:00.000Z")
    let days = window("weeklyGemini", 0.78, resetsAt: "2026-10-15T20:00:00.000Z")
    let pending = window("5hGemini", 0.56, resetsAt: "2026-10-09T08:00:00.000Z")
    let idle = window("5hClaude", 1.0)

    #expect(QuotaTime.resetText(hours, now: now, bare: true, wide: false) == "2h")
    #expect(QuotaTime.resetText(hours, now: now, bare: true, wide: true) == "2h 35m")
    #expect(QuotaTime.resetText(days, now: now, bare: true, wide: false) == "6d")
    #expect(QuotaTime.resetText(days, now: now, bare: true, wide: true) == "6d 11h")
    #expect(QuotaTime.resetText(pending, now: now, bare: true, wide: false) == QuotaTime.noReset)
    #expect(QuotaTime.resetText(idle, now: now, bare: true, wide: false) == QuotaTime.noReset)
    #expect(QuotaTime.resetText(pending, now: now, bare: false, wide: false) == t("quota.resetPending"))
    #expect(!QuotaTime.accessibilityLabel(pending, now: now).contains("56%"))
    #expect(QuotaTime.percentage(idle, now: now) == 100)
  }
}
