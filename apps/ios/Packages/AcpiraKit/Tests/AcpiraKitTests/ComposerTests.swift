import AcpiraModels
import Foundation
import SwiftUI
import Testing
@testable import AcpiraUI

// The composer's ported logic, case for case with the TypeScript it mirrors (slashCommands.ts, Mention.tsx,
// personaHits.ts, usageBreakdown.ts, composerControls.ts's sidekick split, ModelPicker's Thinking switch), plus the
// phone's own `@` file search and per-session drafts.

private func decode<T: Decodable>(_ json: String) -> T { try! JSONDecoder().decode(T.self, from: Data(json.utf8)) }

private let commands: [SlashCommand] = decode(#"""
  [{"name":"review","description":"Review the changes","input":{"hint":"<branch>"}},
   {"name":"compact","description":"Summarize the conversation"},
   {"name":"agents:dig","description":"Dig into a bug"},
   {"name":"claude:dig","description":"Dig into a bug"},
   {"name":"init","description":"Create a review file"}]
  """#)

@MainActor struct SlashCommandTests {
  @Test func commandTokenUnderTheCaret() {
    #expect(SlashCommands.commandAt("/rev", caret: 4) == SigilSpan(start: 0, query: "rev"))
    #expect(SlashCommands.commandAt("hi /re", caret: 6) == SigilSpan(start: 3, query: "re"))
    // A path is one token; a slash inside a word or a URL is none
    #expect(SlashCommands.commandAt("/tmp/x", caret: 6) == SigilSpan(start: 0, query: "tmp/x"))
    #expect(SlashCommands.commandAt("a/b", caret: 3) == nil)
    #expect(SlashCommands.commandAt("https://x", caret: 9) == nil)
    // CJK text needs no space before the sigil
    #expect(SlashCommands.commandAt("然后/review", caret: 9) == SigilSpan(start: 2, query: "review"))
    // Only what lies before the caret counts
    #expect(SlashCommands.commandAt("/review now", caret: 11) == nil)
  }

  @Test func mentionTokenUnderTheCaret() {
    #expect(SlashCommands.mentionAt("ask @gp", caret: 7) == SigilSpan(start: 4, query: "gp"))
    #expect(SlashCommands.mentionAt("@", caret: 1) == SigilSpan(start: 0, query: ""))
    #expect(SlashCommands.mentionAt("a@b.com", caret: 7) == nil)
    #expect(SlashCommands.mentionAt("问问@GPT", caret: 6) == SigilSpan(start: 2, query: "GPT"))
    #expect(SlashCommands.mentionAt("@foo bar", caret: 4) == SigilSpan(start: 0, query: "foo"))
    #expect(SlashCommands.mentionAt("@a@b", caret: 4) == nil)
    // Sentence punctuation ends the query where the prose has no spaces
    #expect(SlashCommands.mentionAt("只需要@一个小组", caret: 8) == SigilSpan(start: 3, query: "一个小组"))
    #expect(SlashCommands.mentionAt("只需要@一个小组，对吧", caret: 11) == nil)
    #expect(SlashCommands.mentionAt("对吧，@GPT", caret: 7) == SigilSpan(start: 3, query: "GPT"))
  }

  @Test func completingACommandKeepsItsArguments() {
    #expect(SlashCommands.complete("/re", span: SigilSpan(start: 0, query: "re"), caret: 3, name: "review")
            == PromptEdit(text: "/review ", caret: 8))
    // The rest of the token under the caret goes, the arguments after it stay
    #expect(SlashCommands.complete("/re view x", span: SigilSpan(start: 0, query: "re"), caret: 3, name: "review")
            == PromptEdit(text: "/review view x", caret: 8))
    #expect(SlashCommands.complete("/reXX main", span: SigilSpan(start: 0, query: "re"), caret: 3, name: "review")
            == PromptEdit(text: "/review main", caret: 8))
  }

  @Test func matchingRanksPrefixesFirstAndMergesSkillCopies() {
    #expect(SlashCommands.match(commands, query: "re").map(\.name) == ["review", "init"])
    #expect(SlashCommands.match(commands, query: "RE").map(\.name) == ["review", "init"])
    #expect(SlashCommands.match(commands, query: "dig").map(\.name) == ["agents:dig"])
    #expect(SlashCommands.match(commands, query: "").map(\.name) == ["review", "compact", "agents:dig", "init"])
    #expect(SlashCommands.match(commands, query: "zzz").isEmpty)
  }

  @Test func matchingRanksSkillsByTheirBareName() throws {
    for prefix in ["$", "skill:", "agents:"] {
      let skills = try JSONDecoder().decode([SlashCommand].self, from: Data("""
        [{"name":"\(prefix)mobius","description":"Plugins, Git commits and PRs"},
         {"name":"\(prefix)git-commit","description":"Split the changes"}]
        """.utf8))
      #expect(SlashCommands.match(skills, query: "git").map(\.name) == ["\(prefix)git-commit", "\(prefix)mobius"])
      #expect(SlashCommands.match(skills, query: "commit").map(\.name) == ["\(prefix)git-commit", "\(prefix)mobius"])
    }
  }

  @Test func inputHintWhileTheArgumentsAreEmpty() {
    #expect(SlashCommands.hint(commands, text: "/review ") == "<branch>")
    #expect(SlashCommands.hint(commands, text: "please /review") == "<branch>")
    #expect(SlashCommands.hint(commands, text: "/review main") == nil)
    #expect(SlashCommands.hint(commands, text: "/compact ") == nil)
  }

  @Test func summonsAndDroppedFileTokens() {
    #expect(SlashCommands.summon("ask", name: "GPT", at: 3) == PromptEdit(text: "ask @GPT ", caret: 9))
    #expect(SlashCommands.summon("", name: "GPT", at: 0) == PromptEdit(text: "@GPT ", caret: 5))
    // From the `@` list the typed token is replaced
    #expect(SlashCommands.summon("hi @gp", name: "GPT", at: 3, cut: 3) == PromptEdit(text: "hi @GPT ", caret: 8))
    #expect(SlashCommands.dropToken("see @Comp", span: SigilSpan(start: 4, query: "Comp"), caret: 9)
            == PromptEdit(text: "see ", caret: 4))
  }

  @Test func commandMarksWhereverTheyStand() {
    let names = ["review", "compact", "skill:git-commit", "$git-commit"]
    #expect(SlashCommands.commandMarks(names, text: "/review files") == [PromptMark(start: 0, name: "review")])
    #expect(SlashCommands.commandMarks(names, text: "/compact 然后 /review")
      == [PromptMark(start: 0, name: "compact"), PromptMark(start: 12, name: "review")])
    #expect(SlashCommands.commandMarks(names, text: "然后/review 一下") == [PromptMark(start: 2, name: "review")])
    #expect(SlashCommands.commandMarks(names, text: "拆分 /skill:git-commit 提交") == [PromptMark(start: 3, name: "skill:git-commit")])
    #expect(SlashCommands.commandMarks(names, text: "/$git-commit 分批") == [PromptMark(start: 0, name: "$git-commit")])
    // Partial names, paths, in-word slashes and punctuated tails stay plain
    for plain in ["foo /rev bar", "a/review", "look at /tmp/review.ts", "foo /review.", "a /$ b /$$x"] {
      #expect(SlashCommands.commandMarks(names, text: plain) == [])
    }
    #expect(SlashCommands.commandMarks(names, text: "/unknown /review") == [PromptMark(start: 9, name: "review")])
  }

  @Test func olderCodexSkillMarksKeepTheirSigil() {
    #expect(SlashCommands.commandMarks(["dig"], text: "x /$dig") == [PromptMark(start: 2, name: "$dig")])
  }

  @Test func summonMarksMatchWholeNames() {
    #expect(SlashCommands.summonMarks(["审查"], text: "叫 @审查，看看") == [PromptMark(start: 2, name: "审查", summon: true)])
    #expect(SlashCommands.summonMarks(["GPT"], text: "问问@GPT 的意思") == [PromptMark(start: 2, name: "GPT", summon: true)])
    for plain in ["@审查员 看看", "a@审查 b", "@别人 看看"] {
      #expect(SlashCommands.summonMarks(["审查"], text: plain) == [])
    }
    #expect(SlashCommands.summonMarks(["code"], text: "@code-review x") == [])
    #expect(SlashCommands.summonMarks(["code", "code review"], text: "@code review now")
      == [PromptMark(start: 0, name: "code review", summon: true)])
    #expect(SlashCommands.promptMarks(commands: ["review"], summons: ["审查"], text: "/review 然后 @审查 看")
      == [PromptMark(start: 0, name: "review"), PromptMark(start: 11, name: "审查", summon: true)])
  }

  @Test func markReachFitsTheWhitespaceBeside() {
    func reach(_ text: String, _ names: [String]) -> [Double] {
      let marks = SlashCommands.summonMarks(names, text: text)
      return marks.indices.map { SlashCommands.markReach(Array(text), marks: marks, at: $0, overhang: 4, space: 4, clear: 1.5) }
    }
    // Text edges and line breaks leave the full overhang; one space leaves its width less the clearance
    #expect(reach("@a", ["a"]) == [4])
    #expect(reach("x\n@a\ny", ["a"]) == [4])
    #expect(reach("x @a", ["a"]) == [2.5])
    // CJK prose glued to the sigil leaves no room; two marks share the space between them
    #expect(reach("问问@a", ["a"]) == [0])
    #expect(reach("@a @b", ["a", "b"]) == [1.25, 1.25])
  }
}

@MainActor struct MentionPersonaTests {
  @Test func enabledPersonasThenGroups() {
    let settings: SettingsView = decode(ContractSamples.settings)
    let personas = MentionPersona.from(settings, agents: [AgentInfo(id: "codex", name: "Codex")])
    #expect(personas.map(\.id) == ["review", "panel"])
    #expect(personas[0].cli == "Codex" && personas[0].model == "gpt-6" && personas[0].effort == "High" && !personas[0].group)
    #expect(personas[1].group && personas[1].cli == "Review")
    // The demo has no settings, so nothing to summon
    #expect(MentionPersona.from(nil, agents: []).isEmpty)

    var off = settings
    off.subagents[0].enabled = false
    // A group whose members are all off goes with them
    #expect(MentionPersona.from(off, agents: []).isEmpty)

    var unavailable = settings
    unavailable.unavailableSubagents = ["review"]
    #expect(MentionPersona.from(unavailable, agents: []).isEmpty)
    unavailable.subagents.append(SubagentPersona(id: "other", name: "Other", agent: "acpira"))
    unavailable.subagentGroups[0].members.append("other")
    let remaining = MentionPersona.from(unavailable, agents: [])
    #expect(remaining.map(\.id) == ["other", "panel"])
    #expect(remaining.last?.cli == "Other")
  }

  @Test(arguments: ["opus", "opus[1m]"])
  func pinnedModelUsesItsOwnCLIsLabelWithoutChangingTheMention(offered: String) {
    let model = AppModel(options: LaunchOptions.current(["app"]))
    var settings = SettingsView.defaults
    settings.subagents = [SubagentPersona(id: "writer", name: "Writer", agent: "claude", model: "opus", effort: "xhigh")]
    model.settings = settings
    let option = SessionOption(id: offered, name: "Opus 5.5")
    let control = ConfigControl(id: "pick", name: "Model", category: "model", options: [option], value: "sonnet")
    model.agentControls["other"] = [control]
    #expect(model.personas(cwd: "").first?.model == "opus")
    model.agentControls["claude"] = [control]
    let rows = model.personas(cwd: "")
    #expect(rows.first?.model == "Opus 5.5" && rows.first?.effort == "XHigh")
    #expect(MentionPersona.hits(rows, query: "wr").first?.path == "Writer")
    #expect(model.settings?.subagents.first?.model == "opus")
    #expect(model.personas(cwd: "ssh://example.com/w").first?.model == "opus")
  }

  @Test func hitsLeadTheFileList() {
    let settings: SettingsView = decode(ContractSamples.settings)
    let personas = MentionPersona.from(settings, agents: [])
    let hits = MentionPersona.hits(personas, query: "rev")
    #expect(hits == [FileHit(uri: "acpira-agent:review", path: "Review")])
    #expect(MentionPersona.of(hits[0], in: personas)?.id == "review")
    #expect(MentionPersona.of(FileHit(uri: "file:///w/review.md", path: "review.md"), in: personas) == nil)
    #expect(MentionPersona.hits(personas, query: "").count == 2)
  }
}

@MainActor struct FileSearchTests {
  @Test func onlyTheLatestQueryLands() {
    var posted: [String] = []
    let search = FileSearch { query, _ in posted.append(query); return true }
    search.search("a")
    search.search("ab")
    #expect(posted == ["a", "ab"])
    #expect(search.answered == nil)
    // The slow answer to "a" arrives after "ab" went out
    search.receive(seq: 1, files: [FileHit(uri: "file:///w/a", path: "a")])
    #expect(search.hits.isEmpty && search.answered == nil)
    search.receive(seq: 2, files: [FileHit(uri: "file:///w/ab", path: "ab")])
    #expect(search.hits.map(\.path) == ["ab"] && search.answered == "ab")
  }

  @Test func closingDropsWhatIsInFlight() {
    let search = FileSearch { _, _ in true }
    search.search("x")
    search.close()
    search.receive(seq: 1, files: [FileHit(uri: "file:///w/x", path: "x")])
    #expect(search.hits.isEmpty && search.answered == nil)
  }

  @Test func withoutAnEngineTheDemoFilesAnswer() {
    let search = FileSearch { _, _ in false }
    search.search("comp")
    #expect(search.answered == "comp")
    // Names holding the query before paths holding it
    #expect(search.hits.map(\.path).prefix(2) == ["packages/ui/chat/Composer.tsx", "apps/ios/Packages/AcpiraKit/Sources/AcpiraUI/Chat/Composer.swift"])
    #expect(search.hits.allSatisfy { $0.uri.hasPrefix("file://\(DemoFiles.root)/") })
    search.search("")
    #expect(search.hits.count == DemoFiles.paths.count && search.answered == "")
  }
}

@MainActor struct DraftTests {
  private func model() -> AppModel {
    AppModel(options: LaunchOptions(fixture: "showcase", theme: nil, motion: false, locale: "en", screen: "chat"))
  }

  @Test func aDraftOutlivesLeavingTheChat() {
    let m = model()
    let id = m.fixtureId("showcase")
    m.draft(for: id).text = "half a thought"
    m.parkDraft(id)
    #expect(m.draft(for: id).text == "half a thought")
    #expect(m.draft(for: id) === m.draft(for: id))
    // Sent (emptied), it goes once the chat is left
    m.draft(for: id).text = ""
    m.parkDraft(id)
    #expect(m.drafts[id] == nil)
  }

  @Test func quotesStageTrimmed() {
    let m = model()
    let id = m.fixtureId("showcase")
    m.quote(id, "  the reply's point \n")
    m.quote(id, " \n ")
    #expect(m.draft(for: id).staged == [.quote(text: "the reply's point", comment: nil)])
    m.parkDraft(id)
    #expect(m.drafts[id] != nil)
  }

  @Test func unsentFirstAttachmentFollowsItsEntryAcrossReconnect() {
    let before = model()
    let route = Route.new(agent: nil, cwd: "/project")
    let draft = before.newDraft(agent: nil, cwd: "/project")
    draft.composer.staged = [.quote(text: "first prompt", comment: nil)]
    draft.session.cwd = "/picked"
    before.parkNewDraft(draft, for: route)

    let after = model()
    after.resume(from: before)
    let other = after.newDraft(agent: nil, cwd: "/other")
    #expect(other.composer.isEmpty)
    let restored = after.newDraft(agent: nil, cwd: "/project")
    #expect(restored.session.cwd == "/picked")
    #expect(restored.composer.staged == [.quote(text: "first prompt", comment: nil)])

    restored.composer.staged = []
    after.parkNewDraft(restored, for: route)
    #expect(after.newDraft(agent: nil, cwd: "/project").session.cwd == "/project")
  }

  @Test func demoDefaults() {
    let m = model()
    #expect(m.compactAt == 300_000)
    #expect(m.personas(cwd: "").isEmpty)
  }
}

@MainActor struct UsageBreakdownTests {
  private let usage: Usage = decode(#"{"used":150000,"size":200000}"#)

  @Test func fillAndTone() {
    #expect(UsageBreakdown.fill(usage) == 0.75)
    #expect(UsageBreakdown.panel(usage, compactAt: 100_000, canCompact: false, running: false)
            == .init(tone: .unsupported, note: t("usage.unsupported")))
    #expect(UsageBreakdown.panel(usage, compactAt: 300_000, canCompact: true, running: false).tone == .limited)
    #expect(UsageBreakdown.panel(usage, compactAt: 100_000, canCompact: true, running: true)
            == .init(tone: .pending, note: t("usage.pendingAfterTurn")))
    #expect(UsageBreakdown.panel(usage, compactAt: 100_000, canCompact: true, running: false).note == t("usage.pendingBeforeSend"))
    #expect(UsageBreakdown.panel(usage, compactAt: 180_000, canCompact: true, running: false) == .init(tone: .ok, note: nil))
    #expect(UsageBreakdown.panel(usage, compactAt: nil, canCompact: true, running: false).tone == .ok)
  }

  @Test func aCompactedSnapshotIsStale() {
    let stale: Usage = decode(#"{"used":150000,"size":200000,"compactedFrom":180000}"#)
    #expect(UsageBreakdown.fill(stale) == UsageBreakdown.staleFill)
    // Its figure predates the compaction, so it never reads as over the threshold
    #expect(UsageBreakdown.panel(stale, compactAt: 100_000, canCompact: true, running: false).tone == .ok)
  }
}

@MainActor struct ComposerChoiceTests {
  private func choices(_ options: [String], set: @escaping (String, String) -> Void = { _, _ in }) -> ModelChoices {
    ModelChoices(controls: SessionControls(options: options.map { decode($0) }), onSetConfig: set)
  }

  @Test func fastStandsApartFromTheModesAndTheApprovalLevelJoinsThem() {
    let effort = #"{"id":"effort","name":"Effort","category":"thought_level","value":"high","options":[{"id":"low","name":"Low"},{"id":"high","name":"High"}]}"#
    let fast = #"{"id":"fast","name":"Fast","category":"model_config","type":"boolean","value":"false","options":[{"id":"false","name":"Off"},{"id":"true","name":"On"}]}"#
    let approval = #"{"id":"approval","name":"Approval","category":"_permission_mode","value":"ask","options":[{"id":"ask","name":"Ask"},{"id":"full","name":"Full access","kind":"full_access"}]}"#
    let work = #"{"id":"collaboration_mode","name":"Mode","category":"collaboration_mode","value":"default","options":[{"id":"default","name":"Default"},{"id":"plan","name":"Plan"}]}"#
    var sets: [String] = []
    let c = choices([effort, fast, approval, work]) { sets.append("\($0)=\($1)") }
    // No modes: the approval level alone still makes a mode bean; Fast is never one of its rows
    #expect(c.hasModes && c.access?.id == "approval" && c.collaboration?.id == "collaboration_mode")
    c.fast?.set(true)
    #expect(sets == ["fast=true"])
    // Fast alone makes no mode bean
    #expect(!choices([effort, fast]).hasModes)
  }

  @Test func thinkingSwitchWhereTheAgentCanTurnItOff() {
    var sets: [String] = []
    let deepseek = #"{"id":"thinking","name":"Thinking","category":"thought_level","value":"off","options":[{"id":"off","name":"off"},{"id":"low","name":"low"},{"id":"high","name":"high"}]}"#
    let effort = choices([deepseek]) { sets.append("\($0)=\($1)") }.effort
    #expect(effort?.levels.map(\.id) == ["low", "high"])
    #expect(effort?.thinking?.on == false)
    // Back on at High
    effort?.thinking?.set(true)
    #expect(sets == ["thinking=high"])
    // Without an off there is no switch
    let codex = #"{"id":"reasoning_effort","name":"Effort","category":"thought_level","value":"low","options":[{"id":"low","name":"Low"},{"id":"high","name":"High"}]}"#
    #expect(choices([codex]).effort?.thinking == nil)
  }

  @Test func aStandardThinkingPairIsASwitch() {
    var sets: [String] = []
    let model = #"{"id":"model","name":"Model","category":"model","value":"opus-4-6","options":[{"id":"opus-4-6","name":"Claude Opus 4.6"},{"id":"opus-4-6-thinking","name":"Claude Opus 4.6 Thinking"}]}"#
    let effort = choices([model]) { sets.append("\($0)=\($1)") }.effort
    #expect(effort?.levels.isEmpty == true)
    #expect(effort?.thinking?.on == false && effort?.thinking?.disabled == false)
    effort?.thinking?.set(true)
    #expect(sets == ["model=opus-4-6-thinking"])
  }

  // FusionParams' real wire combinations: the sidekick list stays visible even where a pair is unavailable.
  private let fusionOptions: [SessionOption] = [
    ("plain", "GPT-6 Astra High Thinking"),
    ("gpt-low-swe", "Fusion (GPT-6 Astra Low Thinking + SWE-2 Medium)"),
    ("gpt-high-swe", "Fusion (GPT-6 Astra High Thinking + SWE-2 Medium)"),
    ("gpt-high-luna", "Fusion (GPT-6 Astra High Thinking + GPT-5.6 Luna High Thinking)"),
    ("gpt-high-luna-fast", "Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)"),
    ("opus-medium-glm", "Fusion (Claude Opus 5 Medium + GLM-5.2 High)"),
  ].map { SessionOption(id: $0.0, name: $0.1) }

  private func fusionChoices(_ value: String, native: [ConfigControl] = [],
                             set: @escaping (String, String) -> Void = { _, _ in }) -> ModelChoices {
    ModelChoices(controls: SessionControls(options: [ConfigControl(id: "model", name: "Model", category: "model",
      options: fusionOptions, value: value)] + native), onSetConfig: set)
  }

  @Test func fusionPicksKeepThePairAndResolveOnlyOfferedCombinations() {
    var sets: [String] = []
    let c = fusionChoices("gpt-high-luna") { sets.append("\($0)=\($1)") }
    #expect(c.fusion?.leads == ["GPT-6 Astra", "Claude Opus 5"])
    #expect(c.fusion?.sidekicks == ["SWE-2 Medium", "GPT-5.6 Luna High", "GLM-5.2 High"])
    #expect(c.offersSidekick("SWE-2 Medium") && !c.offersSidekick("GLM-5.2 High"))
    c.pickFusion(sidekick: "SWE-2 Medium")
    c.pickFusion(lead: "Claude Opus 5")
    #expect(sets == ["model=gpt-high-swe", "model=opus-medium-glm"])
    #expect(!fusionChoices("gpt-low-swe").offersSidekick("GPT-5.6 Luna High"))
    #expect(fusionChoices("plain").fusion == nil)
  }

  @Test func fusionEmbeddedEffortAndFastChangeTheModelNotTheNativeControls() {
    var sets: [String] = []
    let c = fusionChoices("gpt-high-luna") { sets.append("\($0)=\($1)") }
    #expect(c.hasEffort && c.effort?.levels.map(\.id) == ["Low", "High"])
    #expect(c.effort?.value == "High")
    c.fast?.set(true)
    c.effort?.pick("Low")
    #expect(sets == ["model=gpt-high-luna-fast", "model=gpt-low-swe"])
    // No Fast for this exact pair: never jump to a different sidekick just to enable it.
    #expect(fusionChoices("gpt-high-swe").fast == nil)
    #expect(!fusionChoices("opus-medium-glm").hasEffort)
  }

  @Test func modernFusionKeepsNativeReasoningAndSpeedIndependentOfThePair() {
    var sets: [String] = []
    let model = ConfigControl(id: "model", name: "Model", category: "model", options: fusionOptions.filter {
      ["gpt-high-swe", "gpt-high-luna"].contains($0.id)
    }, value: "gpt-high-luna")
    let thought = ConfigControl(id: "thought_level", name: "Thinking", category: "thought_level",
      options: [SessionOption(id: "low", name: "Low"), SessionOption(id: "high", name: "High")], value: "high")
    let speed = ConfigControl(id: "speed", name: "Speed", category: "model_config",
      options: [SessionOption(id: "standard", name: "Standard"), SessionOption(id: "fast", name: "Fast")], value: "standard")
    let c = ModelChoices(controls: SessionControls(options: [model, thought, speed])) { sets.append("\($0)=\($1)") }
    #expect(c.effort?.levels.map(\.id) == ["low", "high"])
    c.effort?.pick("low")
    c.fast?.set(true)
    c.pickFusion(sidekick: "SWE-2 Medium")
    #expect(sets == ["thought_level=low", "speed=fast", "model=gpt-high-swe"])
    let fastOnly = ModelChoices(controls: SessionControls(options: [model, speed]), onSetConfig: { _, _ in })
    #expect(!fastOnly.hasEffort && fastOnly.fast?.disabled == false)
  }

  @Test func switchingIntoFusionKeepsTheLeadAndLeavingKeepsItsEffort() {
    var sets: [String] = []
    let plain = fusionChoices("plain") { sets.append("\($0)=\($1)") }
    plain.pickFamily(plain.families.first { $0.fusion != nil }!)
    let fusion = fusionChoices("gpt-high-luna") { sets.append("\($0)=\($1)") }
    fusion.pickFamily(fusion.families.first { $0.fusion == nil }!)
    #expect(sets == ["model=gpt-high-swe", "model=plain"])
  }

  @Test func theSidekickHasItsOwnPlace() {
    let sidekick = #"{"id":"sidekick","name":"Sidekick","category":"_sidekick","value":"none","options":[{"id":"none","name":"None"},{"id":"gpt-6","name":"GPT-6"}]}"#
    let level = #"{"id":"sidekick_effort","name":"Sidekick effort","category":"_sidekick_effort","value":"high","options":[{"id":"low","name":"low"},{"id":"high","name":"high"}]}"#
    let split = ComposerControls.split([decode(sidekick), decode(level)])
    #expect(split.sidekick.map(\.id) == ["sidekick"] && split.sidekickEffort.map(\.id) == ["sidekick_effort"])
    #expect(split.other.isEmpty && split.reasoning.isEmpty && split.models.isEmpty)
    let c = choices([sidekick, level])
    #expect(c.sidekick?.value == ComposerControls.noSidekick && c.sidekickEffort?.id == "sidekick_effort")
    // The sidekick's level is never the lead's
    #expect(c.effort == nil)
  }
}

@MainActor struct ComposerSelectionTests {
  @Test func keepsValidSelectionWhenTextMatchesTyped() {
    let text = "hello /review"
    let at = text.index(text.startIndex, offsetBy: 6)
    let sel = TextSelection(insertionPoint: at)
    let clamped = ComposerSelection.clamp(sel, to: text, typed: text)
    if case .selection(let r) = clamped?.indices {
      #expect(r == at..<at)
    } else {
      Issue.record("expected selection")
    }
  }

  @Test func fieldKeepsItsOwnCaretPastTheBoundText() {
    // Pinyin still marked: the field's caret sits after "ni", the bound text holds only the committed "你"
    let composing = "你ni"
    let at = composing.endIndex
    let field = ComposerSelection.forField(TextSelection(insertionPoint: at), text: "你", typed: "你")
    if case .selection(let r) = field?.indices {
      #expect(r == at..<at)
    } else {
      Issue.record("expected the field's own selection")
    }
  }

  @Test func resetsStaleSelectionWhenTextChangesFromOutside() {
    let oldText = "你好世界"
    let staleAt = oldText.index(oldText.startIndex, offsetBy: 1)
    let stale = TextSelection(insertionPoint: staleAt)
    // Clearing on send, or replacing with a longer multi-byte string before `onChange` updates `typed`
    for next in ["", "😀hello", "longer draft text"] {
      let clamped = ComposerSelection.clamp(stale, to: next, typed: oldText)
      if case .selection(let r) = clamped?.indices {
        #expect(r == next.endIndex..<next.endIndex)
      } else {
        Issue.record("expected clamped insertionPoint at endIndex for \(next)")
      }
    }
  }

  @Test func resetsMisalignedOrOutOfBoundsIndexEvenWithoutTyped() {
    let source = "你好世界"
    // UTF-8 offset 3 lies inside the 4-byte emoji of "😀abc"
    let midScalar = source.index(source.startIndex, offsetBy: 1)
    let target = "😀abc"
    let clamped = ComposerSelection.clamp(TextSelection(insertionPoint: midScalar), to: target, typed: nil)
    if case .selection(let r) = clamped?.indices {
      #expect(r == target.endIndex..<target.endIndex)
    } else {
      Issue.record("expected clamped insertionPoint at endIndex")
    }

    let pastEnd = source.endIndex
    let shorter = "hi"
    let clampedPast = ComposerSelection.clamp(TextSelection(insertionPoint: pastEnd), to: shorter, typed: nil)
    if case .selection(let r) = clampedPast?.indices {
      #expect(r == shorter.endIndex..<shorter.endIndex)
    } else {
      Issue.record("expected clamped insertionPoint at endIndex")
    }

    let multi = TextSelection(ranges: RangeSet([midScalar..<source.endIndex]))
    let clampedMulti = ComposerSelection.clamp(multi, to: target, typed: nil)
    if case .selection(let r) = clampedMulti?.indices {
      #expect(r == target.endIndex..<target.endIndex)
    } else {
      Issue.record("expected clamped multiSelection to endIndex")
    }
  }
}
