import AcpiraFixtures
import AcpiraModels
import Foundation
import Testing
@testable import AcpiraUI

// The local demo engine behind every control: what each action does to the sessions, the list and the stack

@Suite @MainActor struct AppModelTests {
  private func model(_ screen: String = "chat", fixture: String = "showcase") -> AppModel {
    AppModel(options: LaunchOptions(fixture: fixture, theme: nil, motion: false, locale: "en", screen: screen))
  }

  @Test func launchOpensTheFixtureSession() {
    let m = model()
    guard case .chat(let id)? = m.path.last else { Issue.record("no chat on the stack"); return }
    #expect(m.views[id]?.title == Fixtures.session("showcase")?.title)
    #expect(model("list").path.isEmpty)
    // Settings come up as a sheet over the list
    let settings = model("settings")
    #expect(settings.path.isEmpty && settings.settingsOpen)
  }

  /// A bare launch (from the home screen) is no demo, so a paired build starts empty rather than in a fixture's chat
  @Test func bareLaunchShowsNoFixtures() {
    #expect(!LaunchOptions.current(["Acpira"]).demo)
    #expect(LaunchOptions.current(["Acpira", "-fixture", "running"]).demo)
    #expect(LaunchOptions.current(["Acpira", "-screen", "list"]).demo)
    let blank = AppModel(blank: LaunchOptions.current(["Acpira"]))
    #expect(blank.path.isEmpty && blank.summaries.isEmpty && blank.views.isEmpty && blank.agents.isEmpty)
  }

  @Test func aPromptStartsAStreamingTurn() {
    let m = model()
    let id = m.fixtureId("showcase")
    let before = m.views[id]!.turns.count
    m.send(id, text: "hello", attachments: [])
    let view = m.views[id]!
    #expect(view.running)
    #expect(view.turns.count == before + 2)
    if case .user(let u) = view.turns[before] { #expect(u.text == "hello") } else { Issue.record("no user turn") }
    #expect(m.summaries.first { $0.id == id }?.state == .working)
  }

  @Test func whileRunningPromptsQueueAndStopCancels() {
    let m = model()
    let id = m.fixtureId("showcase")
    m.send(id, text: "first", attachments: [])
    m.send(id, text: "second", attachments: [])
    #expect(m.views[id]?.queued?.map(\.text) == ["second"])
    m.stop(id)
    let view = m.views[id]!
    #expect(!view.running)
    if case .agent(let turn)? = view.turns.last { #expect(turn.stop == .cancelled) } else { Issue.record("no agent turn") }
    // The queue stays for the reader to send, edit or drop
    let item = view.queued!.first!.id
    #expect(m.takeQueued(id, item)?.text == "second")
    #expect(m.views[id]?.queued == nil)
  }

  @Test func sshDraftOnlySendsAnExplicitApprovalForItsOwnFolder() throws {
    let base = try JSONDecoder().decode(SessionControls.self, from: Data(#"{"options":[{"id":"approval","name":"Approval","value":"ask","options":[{"id":"ask","name":"Ask"},{"id":"full","name":"Full"}]}]}"#.utf8))
    var full = base
    full.options[0].value = "full"
    let cwd = "ssh://dev/work"
    let form = NewSessionDraft(agent: "antigravity", cwd: cwd, controls: base)
    // Sending before the host's catalog arrives must inherit its settings.
    #expect(form.startControls.options.isEmpty)
    form.follow(base, catalog: full.options)
    #expect(form.session.controls.options.first?.value == "full")
    #expect(form.startControls.options.isEmpty)
    form.pickConfig("approval", "full")
    form.session.cwd = "ssh://other/work"
    form.follow(base, catalog: base.options)
    #expect(form.session.controls.options.first?.value == "ask" && form.startControls.options.isEmpty)
    form.session.cwd = cwd
    form.follow(base, catalog: base.options)
    #expect(form.startControls.options.first?.value == "full")
    form.session.controls = base
    form.pickConfig("approval", "ask")
    form.follow(full, catalog: full.options)
    #expect(form.startControls.options.first?.value == "ask")
  }

  @Test func draftSendsOnlyManualModelAndEffortPicks() throws {
    let stale = try JSONDecoder().decode(SessionControls.self, from: Data(#"{"options":[{"id":"model","name":"Model","value":"a","options":[{"id":"a","name":"A"},{"id":"b","name":"B"}]},{"id":"reasoning_effort","name":"Effort","value":"low","options":[{"id":"low","name":"Low"},{"id":"high","name":"High"}]}]}"#.utf8))
    var saved = stale
    saved.options[0].value = "b"
    saved.options[1].value = "high"
    let form = NewSessionDraft(agent: "fake", cwd: "", controls: stale)
    #expect(captureTurnSettings(form.startControls).config.isEmpty)
    form.follow(stale, catalog: saved.options)
    #expect(form.session.controls == saved && form.startControls.options.isEmpty)
    form.pickConfig("reasoning_effort", "low")
    form.follow(stale, catalog: saved.options)
    #expect(captureTurnSettings(form.startControls).config == ["reasoning_effort": "low"])
    form.pickConfig("model", "a")
    form.follow(stale, catalog: saved.options, shapes: ["a": [saved.options[1]]])
    #expect(form.session.controls.options[1].value == "high")
    #expect(captureTurnSettings(form.startControls).config == ["model": "a"])
    form.pickConfig("reasoning_effort", "low")
    form.follow(stale, catalog: saved.options, shapes: ["a": [saved.options[1]]])
    #expect(captureTurnSettings(form.startControls).config == ["model": "a", "reasoning_effort": "low"])
  }

  @Test func newSessionGoesToTheTopOfTheList() throws {
    let m = model("list")
    let id = try #require(m.newSession(agent: "grok", cwd: "/tmp/demo", controls: m.controls(for: "grok"), text: "Fix the build\nmore", attachments: []))
    #expect(m.summaries.first?.id == id)
    #expect(m.summaries.first?.title == "Fix the build")
    #expect(m.projects.first == "/tmp/demo")
    #expect(m.views[id]?.running == true)
  }

  @Test func forkPinRenameDelete() {
    let m = model()
    let id = m.fixtureId("showcase")
    m.fork(id, through: 1)
    guard case .chat(let fork)? = m.path.last, fork != id else { Issue.record("fork not opened"); return }
    #expect(m.views[fork]?.turns.count == 2)
    #expect(m.toast != nil)

    m.togglePin(fork)
    #expect(m.summaries.first { $0.id == fork }?.pinned == true)
    m.rename(fork, to: "  Renamed ")
    #expect(m.views[fork]?.title == "Renamed")
    m.delete(fork)
    #expect(m.views[fork] == nil)
    #expect(!m.path.contains(.chat(fork)))
    // The toast's undo brings it back
    m.toast?.action?.run()
    #expect(m.summaries.contains { $0.id == fork })
    #expect(m.views[fork]?.title == "Renamed")
  }

  @Test func projectsFollowTheUsersOrder() {
    let m = model("list")
    let listed = m.listedProjects
    #expect(listed.count > 1)
    let last = listed.last!
    m.moveProjectToTop(last)
    #expect(m.listedProjects.first == last)
    #expect(Set(m.listedProjects) == Set(listed))
    // Taken off the list, it stays off until added again (the toast's undo)
    m.removeProject(last)
    #expect(!m.listedProjects.contains(last))
    m.toast?.action?.run()
    #expect(m.listedProjects.contains(last))
  }

  @Test func hostFoldersListOnlyOnceAdded() {
    let m = model("list")
    let folder = "ssh://example-host/home/u/scratch"
    var s = m.summaries[0]
    s.id = "host-session"
    s.cwd = folder
    m.summaries.append(s)
    // A host's list brings every folder it ran a session in; the project list keeps only the ones added
    #expect(!m.listedProjects.contains(folder))
    m.projectOrder.append(folder)
    #expect(m.listedProjects.contains(folder))
  }

  @Test func multiFolderProjectsGroupEditPromoteAndUndo() {
    let m = model("list")
    let listed = m.listedProjects
    #expect(listed.count >= 2)
    let first = listed[0], second = listed[1]
    m.openProjects.insert(first)

    // Fold second into first under a custom name: one listed project owns both folders
    m.editProject(cwd: first, primary: first, name: "Workspace", extra: [second])
    #expect(m.projectOf(first) == first)
    #expect(m.projectOf(second) == first)
    #expect(m.projectTitle(first) == "Workspace")
    #expect(m.projectTitle(second) == "Workspace")
    #expect(m.placeName(second) == "Workspace")
    #expect(m.projectFolders(first) == [first, second])
    #expect(m.listedProjects.contains(first))
    #expect(!m.listedProjects.contains(second))

    // Promote second to primary: takes over the project's place and open state, keeping first as extra
    m.editProject(cwd: first, primary: second, name: "Workspace", extra: [first])
    #expect(m.projectOf(first) == second)
    #expect(m.projectOf(second) == second)
    #expect(m.openProjects.contains(second))
    #expect(!m.openProjects.contains(first))
    #expect(m.listedProjects.contains(second))
    #expect(!m.listedProjects.contains(first))

    // Removing hides both folders; Undo restores the custom name and extra folder
    m.removeProject(second)
    #expect(!m.listedProjects.contains(second))
    #expect(!m.listedProjects.contains(first))
    m.toast?.action?.run()
    #expect(m.listedProjects.contains(second))
    #expect(m.projectTitle(second) == "Workspace")
    #expect(m.projectOf(first) == second)
  }

  @Test func theSearchFindsConversationsAndMarksTheTerms() {
    let m = model("list")
    // A word from inside a fixture's reply, not its title
    let id = m.fixtureId("showcase")
    guard case .agent(let turn)? = m.views[id]?.turns.last, case .text(let block)? = turn.blocks.last(where: { if case .text = $0 { true } else { false } }),
          let word = block.markdown.components(separatedBy: " ").first(where: { $0.count > 6 && $0.allSatisfy(\.isLetter) }) else {
      Issue.record("no reply word in the showcase"); return
    }
    m.search(" \(word.uppercased())  ")
    #expect(m.hits?.query == word.lowercased())
    #expect(m.hits?.snippets[id]?.localizedCaseInsensitiveContains(word) == true)
    m.search("")
    #expect(m.hits == nil)
    #expect(SessionSearch.parts("Fix the Build now", terms: ["build", "fix"]) == ["", "Fix", " the ", "Build", " now"])
    #expect(searchTerms("  A b  a ") == ["a", "b"])
  }

  @Test func markAllReadClearsEveryUnreadMark() {
    let m = model("list")
    m.summaries[0].unread = true
    m.summaries[1].state = .unread
    m.markAllRead()
    #expect(!m.summaries.contains { $0.unread == true || $0.state == .unread })
  }

  @Test func controlsAndCardsUpdateTheSession() {
    let m = model()
    let id = m.fixtureId("showcase")
    let mode = m.views[id]!.controls.modes.last!.id
    m.setMode(id, mode)
    #expect(m.views[id]?.controls.modeId == mode)
    let control = m.views[id]!.controls.options.first!
    let value = control.options.last!.id
    m.setConfig(id, control.id, value)
    #expect(m.views[id]?.controls.options.first?.value == value)

    let q = m.fixtureId("question")
    guard let question = openQuestion(m.views[q]!) else { Issue.record("question fixture has no open question"); return }
    m.answer(q, question: question.id, answers: [:], skipped: true)
    #expect(openQuestion(m.views[q]!) == nil)
  }

  @Test func exportsReadAsTheWebviewsMarkdown() {
    let view = Fixtures.session("showcase")!
    let md = SessionExport.markdown(view, agentName: "Devin", exportedAt: Date(timeIntervalSince1970: 0))
    #expect(md.hasPrefix("# \(view.title)\n"))
    #expect(md.contains("### Devin"))
    #expect(SessionExport.fileName("a/b: c") == "a-b- c")
  }

  @Test func rapidNewSessionTapsPushOnePage() {
    let m = model("list")
    m.push(.new(agent: nil, cwd: "/tmp/a"))
    m.push(.new(agent: "claude", cwd: "/tmp/b"))
    #expect(m.path == [.new(agent: nil, cwd: "/tmp/a")])
    m.push(.chat("s1"))
    m.push(.chat("s1"))
    #expect(m.path == [.new(agent: nil, cwd: "/tmp/a"), .chat("s1")])
  }
}
