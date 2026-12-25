import AcpiraModels
import AcpiraSync
@testable import AcpiraUI
import Foundation
import Testing

/// AppModel against an engine (AppModel+Engine.swift), over a wire the test writes: pushes land in the lists and views,
/// controls post the engine's actions, a new session's first prompt waits for the session the engine makes
@MainActor
struct EngineModelTests {
  static let session = #"{"id":"s1","agent":"fake","title":"T","cwd":"/w","rev":1,"turns":[{"role":"user","id":"u1","text":"hi"}]}"#
  static let summary = #"{"id":"s1","title":"T","agent":"fake","cwd":"/w","updatedAt":"2026-10-28T00:00:00.000Z"}"#

  func push(_ wire: FakeTransport, _ message: String) {
    wire.feed.yield(#"{"type":"hostMessage","viewId":"phone","message":\#(message)}"#)
  }

  /// Lets the client and the model run until `done` holds
  func until(_ done: () -> Bool) async throws {
    for _ in 0..<400 where !done() { try await Task.sleep(for: .milliseconds(5)) }
  }

  func connected() async throws -> (AppModel, FakeTransport) {
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[{"id":"fake","name":"Fake"}],"accounts":[],"hidden":{},"sessions":[\#(Self.summary)],"active":\#(Self.session),"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { model.views["s1"] != nil }
    return (model, wire)
  }

  @Test func followsThePushes() async throws {
    let (model, wire) = try await connected()
    #expect(model.live)
    #expect(model.path.isEmpty)
    #expect(model.summaries.map(\.id) == ["s1"])
    #expect(model.agents.map(\.id) == ["fake"])
    #expect(wire.types.prefix(3) == ["hello", "attachView", "webviewMessage:ready"])
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"yo"}]}]}}"#)
    try await until { model.views["s1"]?.turns.count == 2 }
    #expect(model.views["s1"]?.running == true)
    // A patch against a view the app does not hold asks for the whole view, once
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":7,"view":{"id":"s1","agent":"fake","rev":8},"keep":0,"turns":[]}}"#)
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":8,"view":{"id":"s1","agent":"fake","rev":9},"keep":0,"turns":[]}}"#)
    push(wire, #"{"type":"sessions","sessions":[]}"#)
    try await until { model.summaries.isEmpty }
    #expect(wire.types.filter { $0 == "webviewMessage:resync" }.count == 1)
  }

  /// The engine cannot show the picked session: the wait page gets its sentence, which stays while the engine moves the
  /// view on to another session, and goes with a retry
  @Test func anUnavailableSessionKeepsItsReasonUntilRetried() async throws {
    let (model, wire) = try await connected()
    model.open("gone")
    push(wire, #"{"type":"sessionUnavailable","id":"gone","reason":"record unreadable"}"#)
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","title":"New","cwd":"/w","rev":0,"turns":[]}}"#)
    try await until { model.link?.feed.views.kept.contains("s2") == true }
    #expect(model.views["s2"] == nil)
    #expect(model.link?.feed.views.selectedId == "gone")
    #expect(model.unavailable["gone"] == "record unreadable")
    model.open("gone")
    #expect(model.unavailable["gone"] == nil)
    try await until { wire.types.filter { $0 == "webviewMessage:selectSession" }.count == 2 }
    #expect(wire.types.filter { $0 == "webviewMessage:selectSession" }.count == 2)
  }

  @Test func appliesListPatchesAndAsksForTheWholeListWhenOneDoesNotFit() async throws {
    let (model, wire) = try await connected()
    #expect(wire.sent.contains { $0.contains(#""listPatches":true"#) })
    // A new entry above the held one, which is copied
    push(wire, #"{"type":"sessionsPatch","patch":{"base":0,"rev":1,"size":1,"runs":[{"id":"s2","title":"New","agent":"fake","cwd":"/w","updatedAt":"2026-10-28T00:00:01.000Z"},[0,1]]}}"#)
    try await until { model.summaries.count == 2 }
    #expect(model.summaries.map(\.id) == ["s2", "s1"])
    // Built on a revision the app never got: it asks for the whole list once and ignores patches until it lands
    push(wire, #"{"type":"sessionsPatch","patch":{"base":5,"rev":6,"size":2,"runs":[[0,2]]}}"#)
    push(wire, #"{"type":"sessionsPatch","patch":{"base":6,"rev":7,"size":2,"runs":[[1,1]]}}"#)
    push(wire, #"{"type":"sessions","sessions":[\#(Self.summary)]}"#)
    try await until { model.summaries.count == 1 }
    #expect(wire.types.filter { $0 == "webviewMessage:resyncSessions" }.count == 1)
    push(wire, #"{"type":"sessionsPatch","patch":{"base":0,"rev":1,"size":1,"runs":[]}}"#)
    try await until { model.summaries.isEmpty }
  }

  @Test func controlsPostTheEnginesActions() async throws {
    let (model, wire) = try await connected()
    model.open("s1")
    model.send("s1", text: " next ", attachments: [])
    model.stop("s1")
    model.choosePermission("s1", block: "p1", option: "allow")
    model.rename("s1", to: "New name")
    try await until { wire.types.count >= 8 }
    #expect(Array(wire.types.suffix(5)) == ["webviewMessage:selectSession", "webviewMessage:send", "webviewMessage:stop",
                                            "webviewMessage:permission", "webviewMessage:renameSession"])
    #expect(wire.sent.contains { $0.contains(#""text":"next""#) && $0.contains(#""sessionId":"s1""#) })
    // Nothing changes locally: the engine's next push does
    #expect(model.views["s1"]?.title == "T")
  }

  @Test func listActionsPostTheEnginesMessages() async throws {
    let (model, wire) = try await connected()
    push(wire, #"{"type":"categories","categories":{"categories":[],"collapsedProjects":[],"projects":["/a","/w"],"removedProjects":["/gone"]}}"#)
    try await until { model.projectOrder == ["/a", "/w"] }
    #expect(model.listedProjects.prefix(2) == ["/a", "/w"])
    model.moveProjectToTop("/w")
    model.markAllRead()
    model.delete("s1")
    model.toast?.action?.run()
    model.search("needle")
    try await until { wire.types.last == "webviewMessage:searchSessions" }
    #expect(Array(wire.types.suffix(5)) == ["webviewMessage:categoryOp", "webviewMessage:markAllRead", "webviewMessage:deleteSession",
                                            "webviewMessage:restoreSession", "webviewMessage:searchSessions"])
    #expect(wire.sent.contains { $0.contains(#""op":"reorderProject""#) && $0.contains(#""before":"\/a""#) })
    // Only the reply to the latest query counts
    push(wire, #"{"type":"sessionHits","seq":0,"hits":[{"id":"old","snippet":"x"}]}"#)
    push(wire, #"{"type":"sessionHits","seq":\#(model.searchSeq),"hits":[{"id":"s1","snippet":"…a needle here"}]}"#)
    try await until { model.hits != nil }
    #expect(model.hits == SessionHits(query: "needle", snippets: ["s1": "…a needle here"]))
  }

  /// A list row's export: the Markdown and the plain text are the engine's, so a session the phone never opened exports
  /// too; JSON, built from a held view, is offered only where the phone has one
  @Test func exportingAnUnopenedSessionAsksTheEngine() async throws {
    let (model, wire) = try await connected()
    #expect(model.holdsView("s1") && !model.holdsView("s9"))
    model.export("s9", format: .markdown)
    try await until { wire.types.last == "webviewMessage:sessionMarkdown" }
    #expect(wire.sent.last?.contains(#""id":"s9""#) == true)
    // Markdown asks as before the format existed, so an older engine reads it the same
    #expect(wire.sent.last?.contains(#""format""#) == false)
    push(wire, #"{"type":"sessionMarkdown","seq":\#(model.askSeq),"markdown":"Notes"}"#)
    try await until { model.shared != nil }
    let file = try #require(model.shared)
    #expect(file.url.pathExtension == "md")
    #expect(try String(contentsOf: file.url, encoding: .utf8) == "Notes")

    model.shared = nil
    model.export("s9", format: .text)
    try await until { wire.sent.last?.contains(#""format":"text""#) == true }
    push(wire, #"{"type":"sessionMarkdown","seq":\#(model.askSeq),"markdown":"Plain"}"#)
    try await until { model.shared != nil }
    let text = try #require(model.shared)
    #expect(text.url.pathExtension == "txt")
    #expect(try String(contentsOf: text.url, encoding: .utf8) == "Plain")
  }

  @Test func sameTextWithNewFiltersRejectsOlderHits() async throws {
    let (model, wire) = try await connected()
    model.engineFeatures.insert("findInSessions")
    var options = SessionFindOptions()
    options.folders = ["/w", "/extra"]
    options.source = .user
    model.search(SessionQuery("Needle", find: options))
    let old = model.searchSeq
    options.source = .reply
    options.matchCase = true
    options.regex = true
    let request = SessionQuery("Needle", find: options)
    model.search(request)
    try await until { wire.types.filter { $0 == "webviewMessage:findInSessions" }.count == 2 }
    let sent = try #require(wire.sent.last)
    #expect(sent.contains(#""query":"Needle""#) && sent.contains(#""source":"reply""#) && sent.contains(#""matchCase":true"#))
    push(wire, #"{"type":"sessionMatches","seq":\#(model.searchSeq),"filtered":true,"hits":[{"id":"s1","snippet":"a Needle","matched":"Needle"}]}"#)
    push(wire, #"{"type":"sessionMatches","seq":\#(old),"filtered":false,"hits":[]}"#)
    push(wire, #"{"type":"sessions","sessions":[]}"#)
    try await until { model.summaries.isEmpty }
    #expect(model.hits?.answers(request) == true && model.hits?.invalid == false)
    #expect(model.hits?.literals["s1"] == "Needle")
    options.source = .tool
    #expect(model.hits?.answers(SessionQuery("Needle", find: options)) == false)
    model.search(SessionQuery("", find: options))
    #expect(model.searchSeq == old + 2)
    push(wire, #"{"type":"sessionMatches","seq":\#(model.searchSeq),"filtered":true,"hits":[{"id":"s1","snippet":""}]}"#)
    try await until { model.hits?.query == "" }
    #expect(model.hits?.snippets["s1"] == "")
    model.search(SessionQuery("[", find: options))
    push(wire, #"{"type":"sessionMatches","seq":\#(model.searchSeq),"filtered":false,"hits":[]}"#)
    try await until { model.hits?.invalid == true }
    #expect(model.hits?.invalid == true)
  }

  @Test func remoteSearchSummariesLiveOnlyForTheCurrentQuery() async throws {
    let (model, wire) = try await connected()
    model.search("needle")
    let seq = model.searchSeq
    let remote = #"{"id":"s-remote","title":"Remote","agent":"fake","cwd":"ssh://host/hidden","updatedAt":"2026-10-28T00:00:00.000Z"}"#
    push(wire, #"{"type":"sessionHits","seq":\#(seq),"hits":[{"id":"s-remote","snippet":"needle","summary":\#(remote)}]}"#)
    try await until { model.hits?.summaries.first?.id == "s-remote" }
    #expect(model.hits?.summaries.first?.cwd == "ssh://host/hidden")
    #expect(!model.summaries.contains { $0.id == "s-remote" })
    model.search("")
    #expect(model.hits == nil)
    push(wire, #"{"type":"sessionHits","seq":\#(seq),"hits":[{"id":"s-remote","snippet":"needle","summary":\#(remote)}]}"#)
    // A following event is a barrier for the stale reply on the same wire.
    push(wire, #"{"type":"sessions","sessions":[]}"#)
    try await until { model.summaries.isEmpty }
    #expect(model.hits == nil)
  }

  @Test func attachmentsGoAsDrafts() throws {
    // A file picked on the phone travels as its bytes; a path on the computer stays a link
    let folder = AttachmentFile.folder.appendingPathComponent("test-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: folder) }
    let copy = folder.appendingPathComponent("notes.txt")
    try Data("hi".utf8).write(to: copy)
    let drafts = AppModel.drafts([.image(blob: "AAAA", mimeType: "image/jpeg", name: nil), .file(uri: copy.absoluteString, name: "notes.txt"),
                                  .file(uri: "file:///Users/me/w/a.swift", name: "a.swift"), .quote(text: "q", comment: nil)])
    #expect(drafts == [.image(mimeType: "image/jpeg", data: "AAAA", name: nil), .file(uri: copy.absoluteString, name: "notes.txt", data: "aGk="),
                       .file(uri: "file:///Users/me/w/a.swift", name: "a.swift"), .quote(text: "q", comment: nil)])
  }

  @Test func pastedAttachmentsReachTheEngineWithoutChangingThePrompt() async throws {
    let (model, wire) = try await connected()
    let text = String(repeating: "  原文\r\n", count: 20)
    let name = "Pasted text.txt"
    guard case .attachment(let attachment) = PastedText.collect(text, name: name) else {
      Issue.record("Expected a text attachment"); return
    }
    model.send("s1", text: "Read the attachment", attachments: [attachment])
    try await until { wire.types.last == "webviewMessage:send" }
    let envelope = try #require(wire.sent.last).data(using: .utf8)!
    let json = try #require(JSONSerialization.jsonObject(with: envelope) as? [String: Any])
    let message = try #require(json["message"] as? [String: Any])
    #expect(message["text"] as? String == "Read the attachment")
    let drafts = try #require(message["attachments"] as? [[String: Any]])
    #expect(drafts.count == 1)
    #expect(drafts.first?["kind"] as? String == "text")
    #expect(drafts.first?["name"] as? String == name)
    #expect(drafts.first?["text"] as? String == text)
  }

  @Test func aNewSessionTakesThePickedControls() async throws {
    let (model, wire) = try await connected()
    let picked = try JSONDecoder().decode(SessionControls.self, from: Data(#"{"modes":[{"id":"plan","name":"Plan"}],"modeId":"plan","options":[]}"#.utf8))
    model.newSession(agent: "fake", cwd: "/w", controls: picked, text: "go", attachments: [.image(blob: "AAAA", mimeType: "image/png", name: nil)])
    try await until { wire.types.last == "webviewMessage:newSession" }
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","cwd":"/w","rev":0,"controls":{"modes":[{"id":"agent","name":"Agent"},{"id":"plan","name":"Plan"}],"modeId":"agent","options":[]}}}"#)
    try await until { wire.types.last == "webviewMessage:send" }
    #expect(Array(wire.types.suffix(2)) == ["webviewMessage:setMode", "webviewMessage:send"])
    #expect(wire.sent.last?.contains(#""kind":"image""#) == true)
  }

  @Test func theFirstSendCarriesUltraFastWithCreation() async throws {
    let (model, wire) = try await connected()
    let controls = #"{"options":[{"id":"model","name":"Model","category":"model","value":"sol","options":[{"id":"sol","name":"GPT-6.2 Sol"}]},{"id":"fast","name":"Fast","category":"model_config","value":"ultrafast","options":[{"id":"standard","name":"Off"},{"id":"fast","name":"Fast"},{"id":"ultrafast","name":"Ultra Fast"}]}]}"#
    let picked = try JSONDecoder().decode(SessionControls.self, from: Data(controls.utf8))
    model.newSession(agent: "fake", cwd: "/w", controls: picked, text: "go", attachments: [])
    try await until { wire.types.last == "webviewMessage:newSession" }
    let line = try #require(wire.sent.last)
    let envelope = try #require(JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any])
    let message = try #require(envelope["message"] as? [String: Any])
    let settings = try #require(message["settings"] as? [String: Any])
    #expect(settings["config"] as? [String: String] == ["model": "sol", "fast": "ultrafast"])
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","cwd":"/w","status":"starting","rev":0,"controls":\#(controls)}}"#)
    try await until { wire.types.last == "webviewMessage:send" }
    #expect(Array(wire.types.suffix(2)) == ["webviewMessage:newSession", "webviewMessage:send"])
    let dock = dockSession(try #require(model.views["s2"]))
    #expect(ModelChoices(controls: dock.controls, onSetConfig: { _, _ in }).speed?.value == "ultrafast")
  }

  @Test func aNewSessionResendsThePickedEffortWhenChangingModelsEvenIfItMatchesTheStartupValue() async throws {
    let (model, wire) = try await connected()
    let picked = try JSONDecoder().decode(SessionControls.self, from: Data(#"{"options":[{"id":"model","name":"Model","category":"model","value":"gemini","options":[{"id":"startup","name":"Startup"},{"id":"gemini","name":"Gemini"}]},{"id":"effort","name":"Effort","category":"thought_level","value":"high","options":[{"id":"low","name":"Low"},{"id":"high","name":"High"}]}]}"#.utf8))
    model.newSession(agent: "fake", cwd: "/w", controls: picked, text: "go", attachments: [])
    try await until { wire.types.last == "webviewMessage:newSession" }
    // session/new starts at High, but selecting Gemini will reset its effort to Low.
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","cwd":"/w","rev":0,"controls":{"options":[{"id":"model","name":"Model","category":"model","value":"startup","options":[{"id":"startup","name":"Startup"},{"id":"gemini","name":"Gemini"}]},{"id":"effort","name":"Effort","category":"thought_level","value":"high","options":[{"id":"low","name":"Low"},{"id":"high","name":"High"}]}]}}}"#)
    try await until { wire.types.last == "webviewMessage:send" }
    let messages = try wire.sent.compactMap { line -> [String: Any]? in
      let envelope = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any]
      return envelope?["message"] as? [String: Any]
    }.filter { $0["type"] as? String == "setConfig" }
    #expect(messages.compactMap { $0["configId"] as? String } == ["model", "effort"])
    #expect(messages.compactMap { $0["value"] as? String } == ["gemini", "high"])
  }

  @Test func onlyAnExplicitQuotaRefreshAsksTheSessionHostForAManualRead() async throws {
    let (model, wire) = try await connected()
    model.refreshQuota("fake", sessionId: "s1")
    model.refreshQuota("fake", sessionId: "s1", manual: true)
    try await until { wire.types.filter { $0 == "webviewMessage:refreshQuota" }.count == 2 }
    let reads = wire.sent.filter { $0.contains(#""type":"refreshQuota""#) }
    try #require(reads.count == 2)
    #expect(reads.allSatisfy { $0.contains(#""sessionId":"s1""#) && $0.contains(#""agent":"fake""#) })
    #expect(!reads[0].contains(#""manual""#))
    #expect(reads[1].contains(#""manual":true"#))
  }

  @Test func aNewSessionShowsTheEnginesControlsBeforeItsFirstPrompt() async throws {
    // The listed session was never opened on the phone, so its controls are unknown here: the engine's answer fills in
    let (model, wire) = try await connected()
    #expect(model.controls(for: "fake").options.isEmpty)
    model.loadControls("fake")
    try await until { wire.types.last == "webviewMessage:controls" }
    push(wire, #"{"type":"controls","agent":"fake","controls":[{"id":"model","name":"Model","category":"model","value":"m1","options":[{"id":"m1","name":"M1"}]}]}"#)
    try await until { model.agentControls["fake"] != nil }
    #expect(model.controls(for: "fake").options.map(\.value) == ["m1"])
  }

  @Test func aNewSessionsFirstPromptWaitsForTheSessionTheEngineMakes() async throws {
    let (model, wire) = try await connected()
    model.path = [.new(agent: nil, cwd: nil)]
    #expect(model.newSession(agent: "fake", cwd: "/w", controls: SessionControls(), text: "go", attachments: []) == nil)
    try await until { wire.types.last == "webviewMessage:newSession" }
    // The session on screen streaming on is not the new one
    push(wire, #"{"type":"session","session":{"id":"s1","agent":"fake","rev":3}}"#)
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","cwd":"/w","rev":0}}"#)
    try await until { model.path.last == .chat("s2") }
    #expect(model.path == [.chat("s2")])
    try await until { wire.types.last == "webviewMessage:send" }
    #expect(wire.sent.last?.contains(#""sessionId":"s2""#) == true)
  }

  /// The list must acknowledge a send before the remote CLI starts, and stale startup pushes must not undo it.
  @Test func aFirstPromptImmediatelyTitlesAndSpinsTheList() async throws {
    let (model, wire) = try await connected()
    model.path = [.new(agent: nil, cwd: nil)]
    model.newSession(agent: "fake", cwd: "/w", controls: SessionControls(), text: "First message\nMore detail", attachments: [])
    try await until { wire.types.last == "webviewMessage:newSession" }
    let untitled = t("session.untitled")
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","title":"\#(untitled)","cwd":"/w","status":"starting","rev":1}}"#)
    try await until { model.path.last == .chat("s2") }
    model.path = []
    #expect(model.summaries.first { $0.id == "s2" }?.title == "First message")
    #expect(model.summaries.first { $0.id == "s2" }?.state == .working)
    // The engine has queued the prompt, but its list still has no title or working state.
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","title":"\#(untitled)","cwd":"/w","status":"starting","rev":2,"queued":[{"id":"q1","text":"First message\nMore detail"}]}}"#)
    try await until { model.views["s2"]?.rev == 2 }
    #expect(model.outgoing["s2"] == nil)
    push(wire, #"{"type":"sessions","sessions":[{"id":"s2","agent":"fake","title":"\#(untitled)","cwd":"/w","updatedAt":"later"}]}"#)
    try await until { model.summaries.first?.updatedAt == "later" }
    #expect(model.summaries.first?.title == "First message")
    #expect(model.summaries.first?.state == .working)
    push(wire, #"{"type":"sessions","sessions":[{"id":"s2","agent":"fake","title":"Generated title","cwd":"/w","updatedAt":"done","state":"working"}]}"#)
    try await until { model.summaries.first?.title == "Generated title" }
    #expect(model.pendingSummaries["s2"] == nil)
    push(wire, #"{"type":"sessions","sessions":[{"id":"s2","agent":"fake","title":"Generated title","cwd":"/w","updatedAt":"done","state":"unread"}]}"#)
    try await until { model.summaries.first?.state == .unread }
    #expect(model.summaries.first?.state == .unread)
  }

  @Test func aSendKeepsAnExistingTitleAndStartupFailureStopsTheSpinner() async throws {
    let (model, wire) = try await connected()
    model.send("s1", text: "next", attachments: [])
    #expect(model.summaries.first?.title == "T")
    #expect(model.summaries.first?.state == .working)
    push(wire, #"{"type":"session","session":{"id":"s1","agent":"fake","title":"T","status":"error","rev":2}}"#)
    try await until { model.views["s1"]?.rev == 2 }
    #expect(model.outgoing["s1"] == nil)
    #expect(model.pendingSummaries["s1"] == nil)
    #expect(model.summaries.first?.state == .error)
  }

  @Test func oldTerminalListStatesDoNotAcknowledgeANewSend() async throws {
    let (model, wire) = try await connected()
    model.send("s1", text: "next", attachments: [])
    for state in ["unread", "error", "background"] {
      push(wire, #"{"type":"sessions","sessions":[{"id":"s1","title":"T","agent":"fake","cwd":"/w","updatedAt":"2026-10-28T00:00:00.000Z","state":"\#(state)"}]}"#)
      // A following push is a barrier: it runs after the list packet on the same event stream.
      push(wire, #"{"type":"agents","agents":[{"id":"\#(state)","name":"Fake"}]}"#)
      try await until { model.agents.first?.id == state }
      #expect(model.summaries.first?.state == .working)
      #expect(model.pendingSummaries["s1"]?.working == true)
    }
    push(wire, #"{"type":"sessions","sessions":[{"id":"s1","title":"T","agent":"fake","cwd":"/w","updatedAt":"2026-10-28T00:01:00.000Z","state":"unread"}]}"#)
    try await until { model.pendingSummaries["s1"] == nil }
    #expect(model.summaries.first?.state == .unread)
  }

  @Test func aFreshInitSettlesAnOffscreenSendWithoutMarkingItRead() async throws {
    let (before, lost) = try await connected()
    before.send("s1", text: "next", attachments: [])
    try await until { lost.types.last == "webviewMessage:send" }
    // Delivery has already been acknowledged; nothing needs replaying on the next wire.
    push(lost, #"{"type":"session","session":{"id":"s1","agent":"fake","title":"T","rev":2,"status":"starting","queued":[{"id":"q1","text":"next"}]}}"#)
    try await until { before.outgoing["s1"] == nil }
    before.path = []
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    #expect(model.replay.isEmpty)
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[{"id":"s1","title":"T","agent":"fake","cwd":"/w","updatedAt":"2026-10-28T00:01:00.000Z"}],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { model.synced }
    #expect(model.summaries.first?.state == nil)
    #expect(model.pendingSummaries["s1"] == nil)
    #expect(model.watching == nil)
    #expect(!wire.types.contains("webviewMessage:selectSession"))
  }

  @Test func aFreshInitKeepsFeedbackForASendStillWaitingToReplay() async throws {
    let (before, _) = try await connected()
    before.send("s1", text: "next", attachments: [])
    before.replay = [.send(sessionId: "s1", text: "next")]
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    var summary = try #require(before.summaries.first)
    summary.state = nil
    summary.updatedAt = "2026-10-28T00:01:00.000Z"
    #expect(model.pendingSummary(summary, fresh: true).state == .working)
  }

  @Test func transcriptActionsPostTheEnginesActions() async throws {
    let (model, wire) = try await connected()
    model.goal("s1", .pause)
    model.stopTask("s1", task: "task-1")
    try await until { wire.types.last == "webviewMessage:stopAsyncTask" }
    #expect(Array(wire.types.suffix(2)) == ["webviewMessage:goal", "webviewMessage:stopAsyncTask"])
    #expect(wire.sent.last?.contains(#""taskId":"task-1""#) == true)
    // An edit leaves the composer empty until the engine answers; a refusal puts the rewrite back
    model.beginEdit("s1", turn: 0)
    model.sendEdit("s1", text: "hello", attachments: [])
    let draft = model.draft(for: "s1")
    // What the composer does once its send returns
    draft.text = ""
    try await until { wire.types.last == "webviewMessage:editTurn" }
    #expect(draft.edit == nil)
    let request = try #require(draft.pending?.request)
    #expect(wire.sent.last?.contains(#""text":"hello""#) == true && wire.sent.last?.contains(#""turnIndex":0"#) == true)
    push(wire, #"{"type":"editTurnResult","requestId":"\#(request)","error":"The conversation moved on"}"#)
    try await until { draft.edit != nil }
    #expect(draft.text == "hello" && model.toast?.text == "The conversation moved on")
  }

  /// A new wire to the same computer keeps the screens and the last lists until its init, minus a terminal (its shell
  /// was on the old wire), then opens the session on screen again
  @Test func aReconnectKeepsTheScreens() async throws {
    let (before, _) = try await connected()
    before.path = [.chat("s1"), .terminal(cwd: "/w")]
    before.draft(for: "s1").text = "half typed"
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    #expect(model.path == [.chat("s1")])
    #expect(model.summaries.map(\.id) == ["s1"] && model.views["s1"] != nil)
    #expect(model.draft(for: "s1").text == "half typed")
    // The carried view is not this wire's until the engine shows it again
    #expect(model.resumed && !model.synced && !model.shown("s1"))
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { wire.types.last == "webviewMessage:selectSession" }
    #expect(model.synced && model.summaries.isEmpty)
    #expect(wire.sent.last?.contains(#""id":"s1""#) == true)
  }

  /// The chats kept before a reconnect stay after the new wire shows its first session, so opening one shows its last
  /// copy (syncing) at once rather than a spinner until its whole transcript arrives
  @Test func aReconnectKeepsTheOtherChatsViews() async throws {
    let (before, lost) = try await connected()
    before.open("s2")
    push(lost, #"{"type":"session","session":{"id":"s2","agent":"fake","title":"U","cwd":"/w","rev":1,"turns":[]}}"#)
    try await until { before.views["s2"] != nil }
    before.path = [.chat("s2")]
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { wire.types.last == "webviewMessage:selectSession" }
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","title":"U","cwd":"/w","rev":2,"turns":[]}}"#)
    try await until { model.shown("s2") }
    #expect(model.views["s1"] != nil && !model.shown("s1"))
    // This wire's copy takes the carried one's place
    model.open("s1")
    push(wire, #"{"type":"session","session":{"id":"s1","agent":"fake","title":"T2","cwd":"/w","rev":3,"turns":[]}}"#)
    try await until { model.shown("s1") }
    #expect(model.views["s1"]?.title == "T2" && model.carried.isEmpty)
  }

  /// A prompt sent as the wire was lost goes out again on the next one with the same clientId (the engine runs it once),
  /// after the session is shown again; an action posted before the new wire's init waits for it too
  @Test func aReconnectSendsAgainWhatTheLostWireMayNotHaveDelivered() async throws {
    let (before, lost) = try await connected()
    before.path = [.chat("s1")]
    before.open("s1")
    before.send("s1", text: "hello", attachments: [])
    try await until { lost.types.last == "webviewMessage:send" }
    let first = try #require(lost.sent.last)
    lost.feed.finish(throwing: CancellationError())
    try await until { before.link?.client.unsent().isEmpty == false }
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    model.stop("s1")
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[\#(Self.summary)],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { wire.types.last == "webviewMessage:stop" }
    #expect(Array(wire.types.suffix(3)) == ["webviewMessage:selectSession", "webviewMessage:send", "webviewMessage:stop"])
    let id = try #require(first.firstMatch(of: /"clientId":"([^"]+)"/)?.1)
    #expect(wire.sent.contains { $0.contains(#""type":"send""#) && $0.contains(String(id)) })
  }

  /// A prompt the engine already showed is not sent again after the wire is lost: the engine that ran it may have quit
  /// meanwhile and kept no claim of its clientId in memory, and the resend's switch to the session would clear its
  /// unread dot
  @Test func aPromptTheEngineShowedIsNotSentAgainOnTheNextWire() async throws {
    let (before, lost) = try await connected()
    before.path = [.chat("s1")]
    before.open("s1")
    before.send("s1", text: "hello", attachments: [])
    try await until { lost.types.last == "webviewMessage:send" }
    push(lost, #"{"type":"session","session":{"id":"s1","agent":"fake","title":"T","cwd":"/w","status":"ready","rev":2,"running":true,"turns":[{"role":"user","id":"u1","text":"hi"},{"role":"user","id":"u2","text":"hello"},{"role":"agent","blocks":[]}]}}"#)
    try await until { before.outgoing["s1"] == nil }
    lost.feed.finish(throwing: CancellationError())
    try await until { before.ended }
    #expect(before.link?.client.unsent().isEmpty == true)
  }

  /// An action for a session off screen switches the view to it and back
  @Test func aReplayedActionForAnotherSessionSwitchesTheViewThere() async throws {
    let (before, _) = try await connected()
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    model.path = [.chat("s1")]
    model.choosePermission("s2", block: "p1", option: "allow")
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { wire.types.filter { $0 == "webviewMessage:selectSession" }.count == 3 }
    #expect(Array(wire.types.suffix(4)) == ["webviewMessage:selectSession", "webviewMessage:selectSession", "webviewMessage:permission",
                                            "webviewMessage:selectSession"])
    #expect(wire.sent.last?.contains(#""id":"s1""#) == true)
  }

  /// The engine's view counts a chat as watched only while it is on screen: back on the list, or in the background, the
  /// view lets it go, so its turn ending gets the unread dot; coming back selects it again and follows its child again
  @Test func theViewWatchesOnlyTheChatOnScreen() async throws {
    let (model, wire) = try await connected()
    model.path = [.chat("s1")]
    model.open("s1")
    // A page over the chat keeps it watched
    model.path = [.chat("s1"), .subagent(session: "s1", id: "n1")]
    model.observeSubagent("s1", "n1")
    model.syncWatching()
    try await until { wire.types.last == "webviewMessage:observeSubagent" }
    model.setAway(true)
    try await until { wire.types.last == "webviewMessage:deselectSession" }
    #expect(wire.sent.last?.contains(#""id":"s1""#) == true)
    model.setAway(false)
    try await until { wire.types.last == "webviewMessage:observeSubagent" }
    #expect(Array(wire.types.suffix(2)) == ["webviewMessage:selectSession", "webviewMessage:observeSubagent"])
    model.path = []
    model.syncWatching()
    try await until { wire.types.last == "webviewMessage:deselectSession" }
    // Nothing watched, nothing to say on the way out and back
    let count = wire.types.count
    model.setAway(true)
    model.setAway(false)
    model.syncWatching()
    try await Task.sleep(for: .milliseconds(30))
    #expect(wire.types.count == count)
  }

  /// A replayed action for a session while the list is on screen leaves the view on no session, not on that one
  @Test func aReplayedActionWithNoChatOnScreenLeavesTheViewOnNone() async throws {
    let (before, _) = try await connected()
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    model.choosePermission("s2", block: "p1", option: "allow")
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { wire.types.last == "webviewMessage:deselectSession" }
    #expect(Array(wire.types.suffix(3)) == ["webviewMessage:selectSession", "webviewMessage:permission", "webviewMessage:deselectSession"])
    #expect(wire.sent.last?.contains(#""id":"s2""#) == true)
  }

  /// What the screens show is current only over a wire that is up and, for one that took over the screens, after its init
  @Test func theScreensAreCurrentOnlyOverALiveWireAfterItsInit() async throws {
    let (before, lost) = try await connected()
    #expect(before.current)
    lost.feed.finish(throwing: CancellationError())
    try await until { !before.current }
    #expect(!before.current)
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    #expect(!model.current)
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { model.synced }
    #expect(model.current)
  }

  /// Running counters stand from the moment the app leaves until the engine's view of the chat on screen comes again,
  /// across a lost wire too: they never run on through the absence and jump back to the engine's time
  @Test func countersStandWhileAwayUntilTheEnginesViewComesAgain() async throws {
    let (before, lost) = try await connected()
    before.path = [.chat("s1")]
    before.open("s1")
    #expect(before.clockHeld == nil)
    before.setAway(true)
    let held = try #require(before.clockHeld)
    lost.feed.finish(throwing: CancellationError())
    try await until { before.ended }
    // The wire's end keeps the moment the app left
    #expect(before.clockHeld == held)
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    #expect(model.clockHeld == held)
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { model.synced }
    // Still in the background: the view's answer waits for the way back
    push(wire, #"{"type":"session","session":\#(Self.session)}"#)
    try await Task.sleep(for: .milliseconds(30))
    #expect(model.clockHeld == held)
    model.setAway(false)
    try await until { wire.types.last == "webviewMessage:selectSession" }
    #expect(model.clockHeld == held)
    push(wire, #"{"type":"session","session":\#(Self.session)}"#)
    try await until { model.clockHeld == nil }
    #expect(model.clockHeld == nil)
  }

  @Test func queueMenuSteersEvenWithAutomaticSteeringOff() async throws {
    let (model, wire) = try await connected()
    model.settings?.steerQueued = false
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true,"canSteer":true,"queued":[{"id":"q1","text":"follow-up"}]},"keep":1,"turns":[]}}"#)
    try await until { model.views["s1"]?.rev == 2 }
    model.sendQueued("s1", item: "q1")
    try await until { wire.types.last == "webviewMessage:steerQueued" }
    #expect(!wire.types.contains("webviewMessage:sendQueued"))
  }

  /// The steer cards that end the thread's last turn
  func steers(_ view: SessionView) -> [SteerBlock] {
    guard case .agent(let turn)? = view.turns.last else { return [] }
    return turn.blocks.compactMap { if case .steer(let s) = $0 { s } else { nil } }
  }

  /// A steer reads as joined the moment it is sent: its card ends the running turn while it crosses the link, the
  /// engine's queue entry for it stays hidden while the engine steers it in, and the engine's steer block replaces it
  @Test func aSteerShowsInTheRunningTurnUntilTheEnginesCopyLands() async throws {
    let (model, wire) = try await connected()
    model.settings?.steerQueued = true
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true,"canSteer":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"working"}]}]}}"#)
    try await until { model.views["s1"]?.running == true }
    model.send("s1", text: "also this", attachments: [])
    try await until { wire.types.last == "webviewMessage:send" }
    #expect(wire.sent.last?.contains(#""steer":true"#) == true)
    var held = heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])
    #expect(steers(held).map(\.text) == ["also this"])
    #expect(held.turns.count == 2)
    // The engine queued it and is steering it in: still one card and no queued row
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":2,"view":{"id":"s1","agent":"fake","rev":3,"running":true,"canSteer":true,"queued":[{"id":"e1","text":"also this","sending":true}]},"keep":2,"turns":[]}}"#)
    try await until { model.views["s1"]?.rev == 3 }
    held = heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])
    #expect(steers(held).map(\.text) == ["also this"])
    #expect(held.queued == nil)
    // The steer block landed: the engine's copy alone
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":3,"view":{"id":"s1","agent":"fake","rev":4,"running":true,"canSteer":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"working"},{"type":"steer","id":"e1","text":"also this"}]}]}}"#)
    try await until { model.views["s1"]?.rev == 4 }
    #expect(model.outgoing["s1"] == nil)
    #expect(steers(heldPrompt(try #require(model.views["s1"]), outgoing: [])).map(\.id) == ["e1"])
  }

  /// A steer the engine shows as anything else gives way to it: the queued row it stays when the steer cannot land, or
  /// the user turn when the running turn ended first (until then it reads as that sent prompt)
  @Test func aSteerThatDoesNotLandGivesWayToTheEnginesState() throws {
    let running = try JSONDecoder().decode(SessionView.self, from: Data(#"{"id":"s1","agent":"fake","rev":2,"running":true,"canSteer":true,"turns":[{"role":"user","id":"u1","text":"hi"},{"role":"agent","blocks":[{"type":"steer","id":"old","text":"earlier"}]}]}"#.utf8))
    let sent = Outgoing(text: "also this", attachments: [], after: running, steer: true)
    // An earlier steer block is not this one's
    #expect(![sent].pending(in: running).isEmpty)
    #expect(steers(heldPrompt(running, outgoing: [sent])).map(\.text) == ["earlier", "also this"])
    var queued = running
    queued.queued = [QueuedPrompt(id: "e1", text: "also this")]
    #expect([sent].pending(in: queued).isEmpty)
    #expect(heldPrompt(queued, outgoing: [sent]) == queued)
    var ended = running
    ended.running = false
    let shown = heldPrompt(ended, outgoing: [sent])
    #expect(shown.running && shown.turns.count == 4)
    if case .user(let prompt) = shown.turns[2] { #expect(prompt.text == "also this") } else { Issue.record("no sent prompt") }
    ended.turns.append(.user(UserTurn(text: "also this")))
    #expect([sent].pending(in: ended).isEmpty)
  }

  /// Two prompts sent in a row: the first one's copy settles only the first, and the second waits as a queued row
  /// (where the engine queues it behind the running turn) until its own copy replaces it
  @Test func theFirstOfTwoPromptsSentInARowDoesNotSettleTheSecond() async throws {
    let (model, wire) = try await connected()
    model.send("s1", text: "first", attachments: [])
    model.send("s1", text: "second", attachments: [])
    try await until { wire.types.filter { $0 == "webviewMessage:send" }.count == 2 }
    var held = heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])
    if case .user(let prompt) = held.turns[1] { #expect(prompt.text == "first") } else { Issue.record("no sent prompt") }
    #expect(held.queued?.map(\.text) == ["second"])
    // The first one runs; the second has not reached the engine yet
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true},"keep":1,"turns":[{"role":"user","id":"r1","text":"first"},{"role":"agent","blocks":[]}]}}"#)
    try await until { model.views["s1"]?.rev == 2 }
    #expect(model.outgoing["s1"]?.map(\.text) == ["second"])
    held = heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])
    #expect(held.turns.count == 3)
    #expect(held.queued?.map(\.text) == ["second"])
    #expect(held.queued?.first?.sending == true)
    // The engine queued it: its row alone
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":2,"view":{"id":"s1","agent":"fake","rev":3,"running":true,"queued":[{"id":"e2","text":"second"}]},"keep":3,"turns":[]}}"#)
    try await until { model.views["s1"]?.rev == 3 }
    #expect(model.outgoing["s1"] == nil)
    #expect(heldPrompt(try #require(model.views["s1"]), outgoing: []).queued?.map(\.id) == ["e2"])
  }

  /// A running turn the phone steers twice: returns the model with both steers sent and nothing back yet
  func steeredTwice() async throws -> (AppModel, FakeTransport) {
    let (model, wire) = try await connected()
    model.settings?.steerQueued = true
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":2,"running":true,"canSteer":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"working"}]}]}}"#)
    try await until { model.views["s1"]?.running == true }
    model.send("s1", text: "first", attachments: [])
    model.send("s1", text: "second", attachments: [])
    try await until { wire.types.filter { $0 == "webviewMessage:send" }.count == 2 }
    #expect(steers(heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])).map(\.text) == ["first", "second"])
    return (model, wire)
  }

  /// The first steer on the wire and the second left queued behind it (another steer is on the wire): each shows once,
  /// the first as its card and the second as the engine's queued row
  @Test func aSteerOnTheWireKeepsItsCardWhenTheNextOneQueues() async throws {
    let (model, wire) = try await steeredTwice()
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":2,"view":{"id":"s1","agent":"fake","rev":3,"running":true,"canSteer":true,"queued":[{"id":"e1","text":"first","sending":true},{"id":"e2","text":"second"}]},"keep":2,"turns":[]}}"#)
    try await until { model.views["s1"]?.rev == 3 }
    #expect(model.outgoing["s1"]?.map(\.text) == ["first"])
    var held = heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])
    #expect(steers(held).map(\.text) == ["first"])
    #expect(held.queued?.map(\.id) == ["e2"])
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":3,"view":{"id":"s1","agent":"fake","rev":4,"running":true,"canSteer":true,"queued":[{"id":"e2","text":"second"}]},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"working"},{"type":"steer","id":"e1","text":"first"}]}]}}"#)
    try await until { model.views["s1"]?.rev == 4 }
    #expect(model.outgoing["s1"] == nil)
    held = heldPrompt(try #require(model.views["s1"]), outgoing: [])
    #expect(steers(held).map(\.id) == ["e1"])
    #expect(held.queued?.map(\.id) == ["e2"])
  }

  /// The first steer lands before the second reaches the engine: the second keeps its card until its own block lands
  @Test func theFirstSteerLandingDoesNotSettleTheSecond() async throws {
    let (model, wire) = try await steeredTwice()
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":2,"view":{"id":"s1","agent":"fake","rev":3,"running":true,"canSteer":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"working"},{"type":"steer","id":"e1","text":"first"}]}]}}"#)
    try await until { model.views["s1"]?.rev == 3 }
    #expect(model.outgoing["s1"]?.map(\.text) == ["second"])
    var held = heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])
    #expect(steers(held).map(\.text) == ["first", "second"])
    #expect(steers(held).first?.id == "e1")
    // Its own copy on the wire is still the card
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":3,"view":{"id":"s1","agent":"fake","rev":4,"running":true,"canSteer":true,"queued":[{"id":"e2","text":"second","sending":true}]},"keep":2,"turns":[]}}"#)
    try await until { model.views["s1"]?.rev == 4 }
    held = heldPrompt(try #require(model.views["s1"]), outgoing: model.outgoing["s1"] ?? [])
    #expect(steers(held).map(\.text) == ["first", "second"])
    #expect(held.queued == nil)
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":4,"view":{"id":"s1","agent":"fake","rev":5,"running":true,"canSteer":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"working"},{"type":"steer","id":"e1","text":"first"},{"type":"steer","id":"e2","text":"second"}]}]}}"#)
    try await until { model.views["s1"]?.rev == 5 }
    #expect(model.outgoing["s1"] == nil)
  }

  /// Opening an unseen live session or catching up after returning to a kept one seeds its existing rows as quiet;
  /// only patches that arrive afterwards while watching count as live stream updates
  @Test func openingAndCatchingUpStayQuietUntilNextLivePatch() async throws {
    let (model, wire) = try await connected()
    let sid = "s-quiet-\(UUID())"
    model.open(sid)
    push(wire, #"{"type":"session","session":{"id":"\#(sid)","agent":"fake","title":"Live","cwd":"/w","rev":1,"running":true,"turns":[{"role":"user","text":"go"},{"role":"agent","blocks":[{"type":"tool_call","id":"c1","kind":"read","verb":"Read","target":"a.swift","status":"completed"}]}]}}"#)
    try await until { model.views[sid]?.rev == 1 }
    #expect(!model.liveSessions.contains(sid))
    let scope = EntranceScope(live: true, scope: "\(sid):1")
    #expect(!EntranceClaim().enter(id: "c1:tool", scope: scope))

    // A live patch while watching marks the session as streaming and lets the new tool enter
    push(wire, #"{"type":"sessionPatch","patch":{"id":"\#(sid)","base":1,"view":{"id":"\#(sid)","agent":"fake","rev":2,"running":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"tool_call","id":"c1","kind":"read","verb":"Read","target":"a.swift","status":"completed"},{"type":"tool_call","id":"c2","kind":"execute","verb":"Run","target":"swift test","status":"in_progress"}]}]}}"#)
    try await until { model.views[sid]?.rev == 2 }
    #expect(model.liveSessions.contains(sid))
    #expect(EntranceClaim().enter(id: "c2:tool", scope: scope))

    // Switching away to s1 and back to sid puts sid in catchingUp; the catch-up patch seeds c3 quietly
    model.open("s1")
    push(wire, #"{"type":"sessionPatch","patch":{"id":"s1","base":1,"view":{"id":"s1","agent":"fake","rev":1},"keep":1,"turns":[]}}"#)
    model.open(sid)
    #expect(!model.liveSessions.contains(sid))
    push(wire, #"{"type":"sessionPatch","patch":{"id":"\#(sid)","base":2,"view":{"id":"\#(sid)","agent":"fake","rev":3,"running":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"tool_call","id":"c1","kind":"read","verb":"Read","target":"a.swift","status":"completed"},{"type":"tool_call","id":"c2","kind":"execute","verb":"Run","target":"swift test","status":"completed"},{"type":"tool_call","id":"c3","kind":"read","verb":"Read","target":"b.swift","status":"completed"}]}]}}"#)
    try await until { model.views[sid]?.rev == 3 }
    #expect(!model.liveSessions.contains(sid))
    #expect(!EntranceClaim().enter(id: "c3:tool", scope: scope))

    // The next patch after catch-up is live again
    push(wire, #"{"type":"sessionPatch","patch":{"id":"\#(sid)","base":3,"view":{"id":"\#(sid)","agent":"fake","rev":4,"running":true},"keep":1,"turns":[{"role":"agent","blocks":[{"type":"tool_call","id":"c1","kind":"read","verb":"Read","target":"a.swift","status":"completed"},{"type":"tool_call","id":"c2","kind":"execute","verb":"Run","target":"swift test","status":"completed"},{"type":"tool_call","id":"c3","kind":"read","verb":"Read","target":"b.swift","status":"completed"},{"type":"tool_call","id":"c4","kind":"edit","verb":"Edit","target":"b.swift","status":"in_progress"}]}]}}"#)
    try await until { model.views[sid]?.rev == 4 }
    #expect(model.liveSessions.contains(sid))
    #expect(EntranceClaim().enter(id: "c4:tool", scope: scope))
  }

  /// A long session opens at its tail (`SessionView.earlier`): the view starts three turns in, inside the fourth. The
  /// thread's ask for the part ahead goes out one at a time and its answer lands in front of the view; the rows, and the
  /// indices the app sends, name every turn by its place in the session throughout
  @Test func aShortThreadFillsItselfAFewPartsThenWaitsForTheReader() async throws {
    let (model, wire) = try await connected()
    let window = { (rev: Int) in
      #"{"type":"session","session":{"id":"s2","agent":"fake","title":"Long","cwd":"/w","rev":\#(rev),"earlier":{"turns":3,"blocks":9},"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"b"}],"stop":"end_turn"}]}}"#
    }
    // Each part is one more block of the turn the view was cut in: inside a closed fold it adds no height
    let part = { (left: Int) in
      #"{"type":"sessionEarlier","chunk":{"id":"s2","from":{"turns":3,"blocks":\#(left + 1)},"turns":[],"blocks":[{"type":"text","markdown":"a"}],"earlier":{"turns":3,"blocks":\#(left)}}}"#
    }
    model.open("s2")
    push(wire, window(4))
    try await until { model.views["s2"] != nil }
    let asks = { wire.types.filter { $0 == "webviewMessage:loadEarlier" }.count }
    // The thread, still short after every part, asks four in a row (one under way at a time)
    for left in [8, 7, 6, 5] {
      model.fillEarlier("s2")
      model.fillEarlier("s2")
      try await until { asks() == 9 - left }
      push(wire, part(left))
      try await until { model.views["s2"]?.earlier?.blocks == left }
    }
    model.fillEarlier("s2")
    #expect(model.loadingEarlier["s2"] == nil && model.earlierFills["s2"] == 0)
    // The reader's own scrolling still loads, and gives the thread no new allowance
    #expect(model.loadEarlier("s2"))
    try await until { asks() == 5 }
    push(wire, part(4))
    try await until { model.views["s2"]?.earlier?.blocks == 4 }
    model.fillEarlier("s2")
    #expect(model.loadingEarlier["s2"] == nil)
    // A view sent afresh starts over
    push(wire, window(5))
    try await until { model.views["s2"]?.rev == 5 }
    model.fillEarlier("s2")
    #expect(model.loadingEarlier["s2"] != nil && model.earlierFills["s2"] == 3)
    try await until { asks() == 6 }
  }

  @Test func aWindowedViewLoadsItsEarlierPartAndCountsTurnsFromTheSessionsStart() async throws {
    let (model, wire) = try await connected()
    #expect(wire.sent.contains { $0.contains(#""window":true"#) })
    let node = { (id: String, turn: Int) in
      #"{"id":"\#(id)","turnIndex":\#(turn),"visibility":"session","state":"completed","stateSource":"agent","announcedAt":1000}"#
    }
    model.open("s2")
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","title":"Long","cwd":"/w","rev":4,"earlier":{"turns":3,"blocks":1},"subagents":[\#(node("ahead", 1)),\#(node("held", 5))],"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"b"}],"stop":"end_turn"},{"role":"user","id":"u4","text":"again"},{"role":"agent","blocks":[{"type":"text","markdown":"c"}],"stop":"end_turn"}]}}"#)
    try await until { model.views["s2"] != nil }
    let asks = { wire.types.filter { $0 == "webviewMessage:loadEarlier" }.count }
    // A whole view has nothing ahead of it; the windowed one asks once until the answer is in
    model.loadEarlier("s1")
    model.loadEarlier("s2")
    model.loadEarlier("s2")
    try await until { asks() == 1 }
    #expect(wire.sent.last?.contains(#""sessionId":"s2""#) == true)

    func rows() throws -> [ThreadItem] { threadItems(try #require(model.views["s2"])) }
    func children(_ item: ThreadItem) -> [String] {
      if case let .agent(_, _, _, _, _, _, _, subagents, _, _) = item.kind { subagents.map(\.id) } else { [] }
    }
    // The spinner, then the turn the view was cut in (no prompt before it). A child announced ahead of the view has no
    // row yet; one announced in a held turn sits on that turn
    #expect(try rows().map(\.id) == ["e", "a3", "u4", "a5"])
    // Its spinner is for an ask under way, which the screen reads off the model
    #expect(try rows()[0].kind == .earlier(loading: false) && model.loadingEarlier["s2"] != nil)
    #expect(threadItems(try #require(model.views["s2"]), loadingEarlier: true)[0].kind == .earlier(loading: true))
    #expect(try rows().map(children) == [[], [], [], ["held"]])
    if case let .agent(_, index, scope, _, last, _, _, _, _, _) = try rows()[3].kind {
      #expect(index == 5 && scope == "s2:5" && last)
    } else { Issue.record("no agent row") }

    // editTurn names the prompt and the transcript's length as the session counts them
    model.beginEdit("s2", turn: 4)
    let edit = try #require(model.draft(for: "s2").edit)
    #expect(edit.turnIndex == 4 && edit.turnCount == 6 && edit.original.text == "again")
    // Not a prompt, and a turn the view does not hold
    model.cancelEdit("s2")
    model.beginEdit("s2", turn: 3)
    model.beginEdit("s2", turn: 1)
    #expect(model.draft(for: "s2").edit == nil)
    model.beginEditLast("s2")
    #expect(model.draft(for: "s2").edit?.turnIndex == 4)
    model.cancelEdit("s2")
    // forkSession too; a turn ahead of the view is no row to fork from
    model.fork("s2", through: 1)
    model.fork("s2", through: 5)
    try await until { wire.types.last == "webviewMessage:forkSession" }
    #expect(wire.types.filter { $0 == "webviewMessage:forkSession" }.count == 1)
    #expect(wire.sent.last?.contains(#""turnIndex":5"#) == true)

    // The answer: the cut turn's first block and the prompt before it. No row changes its name
    push(wire, #"{"type":"sessionEarlier","chunk":{"id":"s2","from":{"turns":3,"blocks":1},"turns":[{"role":"user","id":"u2","text":"first"}],"blocks":[{"type":"text","markdown":"a"}],"earlier":{"turns":2,"blocks":0}}}"#)
    try await until { model.views["s2"]?.turns.count == 4 }
    let view = try #require(model.views["s2"])
    #expect(view.earlier == ViewEarlier(turns: 2, blocks: 0) && view.rev == 4 && view.turnCount == 6)
    #expect(try rows().map(\.id) == ["e", "u2", "a3", "u4", "a5"])
    #expect(!model.liveSessions.contains("s2"))
    // Answered: the next ask goes out, and a whole view of the session ends that one's wait as well
    model.loadEarlier("s2")
    try await until { asks() == 2 }
    push(wire, #"{"type":"session","session":{"id":"s2","agent":"fake","title":"Long","cwd":"/w","rev":5,"earlier":{"turns":5,"blocks":0},"turns":[{"role":"agent","blocks":[{"type":"text","markdown":"c"}],"stop":"end_turn"}]}}"#)
    try await until { model.views["s2"]?.rev == 5 }
    #expect(try rows().map(\.id) == ["e", "a5"])
    model.loadEarlier("s2")
    try await until { asks() == 3 }
    #expect(asks() == 3)
  }

  /// A prompt still on its way while an earlier part lands: the turns that went in ahead of the view are not the
  /// engine's copy of it, and the copy is still found after them
  @Test func aPromptOnItsWayIsNotMatchedByTurnsLoadedAheadOfTheView() throws {
    let view = try JSONDecoder().decode(SessionView.self, from: Data(#"{"id":"s1","agent":"fake","rev":2,"earlier":{"turns":3,"blocks":0},"turns":[{"role":"agent","blocks":[]},{"role":"user","id":"u4","text":"again"},{"role":"agent","blocks":[],"stop":"end_turn"}]}"#.utf8))
    let sent = Outgoing(text: "next", attachments: [], after: view)
    var grown = view
    grown.turns.insert(contentsOf: [.user(UserTurn(text: "first")), .agent(AgentTurn())], at: 0)
    grown.earlier = ViewEarlier(turns: 1, blocks: 0)
    #expect([sent].pending(in: grown).count == 1)
    grown.turns.append(.user(UserTurn(text: "next")))
    #expect([sent].pending(in: grown).isEmpty)
    // The engine opened the session at its tail again, past where the prompt was sent: what it holds came after
    var tail = view
    tail.turns = [.user(UserTurn(text: "next"))]
    tail.earlier = ViewEarlier(turns: 6, blocks: 0)
    #expect([sent].pending(in: tail).isEmpty)
  }

  /// Reopening a view carried over from the previous wire keeps it visible while the fresh transcript is in flight
  /// instead of blanking the chat into an indeterminate loading spinner.
  @Test func aReconnectKeepsCarriedViewVisibleWhenReopenedBeforeFreshSessionLands() async throws {
    let (before, _) = try await connected()
    before.path = [.chat("s1")]
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.resume(from: before)
    #expect(model.views["s1"] != nil && model.carried.contains("s1"))

    // Opening before `init` or right after `init` (before the new wire pushes `session`) must preserve the carried copy.
    model.open("s1")
    #expect(model.views["s1"] != nil && !model.shown("s1"))

    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[\#(Self.summary)],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { model.synced && wire.types.last == "webviewMessage:selectSession" }
    #expect(model.views["s1"] != nil && !model.shown("s1"))

    push(wire, #"{"type":"session","session":{"id":"s1","agent":"fake","title":"Fresh","cwd":"/w","rev":4,"turns":[]}}"#)
    try await until { model.shown("s1") }
    #expect(model.views["s1"]?.title == "Fresh" && model.carried.isEmpty)
  }

  /// On a cold launch where a deep link opens a chat before an empty `init` resets the feed, `init` re-selects it.
  @Test func coldStartDeepLinkBeforeEmptyInitReopensSelectedSession() async throws {
    let wire = FakeTransport()
    let model = AppModel(link: EngineLink(transport: wire, language: "en"), options: LaunchOptions.current(["app"]))
    model.path = [.chat("s1")]
    model.open("s1")
    wire.feed.yield(EngineClientTests.helloOk)
    push(wire, #"{"type":"init","state":{"host":"sidebar","agents":[],"accounts":[],"hidden":{},"sessions":[\#(Self.summary)],"settings":{},"locale":"en","home":"/h","cwd":"/w"}}"#)
    try await until { model.synced && wire.types.filter { $0 == "webviewMessage:selectSession" }.count == 2 }
    push(wire, #"{"type":"session","session":{"id":"s1","agent":"fake","title":"Deep","cwd":"/w","rev":1,"turns":[]}}"#)
    try await until { model.views["s1"]?.title == "Deep" }
    #expect(model.shown("s1"))
  }

  /// A transient empty SSH controls answer must not wipe out previously fetched non-empty options.
  @Test func transientEmptyHostControlsDoesNotEraseKnownOptions() async throws {
    let (model, wire) = try await connected()
    let cwd = "ssh://example-host/work"
    push(wire, #"{"type":"controls","agent":"acpira","cwd":"\#(cwd)","controls":[{"id":"model","name":"Model","category":"model","value":"m1","options":[{"id":"m1","name":"M1"}]}],"modeState":{"modes":[{"id":"plan","name":"Plan"}],"modeId":"plan","options":[]},"commands":[]}"#)
    try await until { model.knownControls("acpira", cwd: cwd)?.count == 1 }
    push(wire, #"{"type":"controls","agent":"acpira","cwd":"\#(cwd)","controls":[],"commands":[]}"#)
    push(wire, #"{"type":"sessions","sessions":[]}"#)
    try await until { model.summaries.isEmpty }
    #expect(model.knownControls("acpira", cwd: cwd)?.first?.value == "m1")
    #expect(model.controls(for: "acpira", cwd: cwd).modeId == "plan")
    #expect(model.controls(for: "acpira", cwd: "ssh://another-host/work").modes.isEmpty)
  }

  /// Repeated `RootView` adoption (such as dismissing a `.fullScreenCover` re-firing `.onAppear`) must ignore the
  /// already-adopted wire and only stop the previous model when a genuinely new wire replaces it.
  @Test func wireAdoptionIgnoresSameWireAndStopsPreviousOnNewWire() async throws {
    var adoption = WireAdoption()
    let wire1 = FakeTransport()
    let firstClaim = adoption.claim(wire1)
    #expect(firstClaim)
    let model1 = AppModel(link: EngineLink(transport: wire1, language: "en"), options: LaunchOptions.current(["app"]))
    var closed1 = 0
    model1.onClosed = { closed1 += 1 }
    wire1.feed.yield(EngineClientTests.helloOk)
    try await until { wire1.types.contains("attachView") }

    // Same wire re-presented by a re-fired `.onAppear`: must be ignored without sending a second hello or closing wire1.
    let repeatClaim = adoption.claim(wire1)
    #expect(!repeatClaim)
    #expect(wire1.types.filter { $0 == "hello" }.count == 1)
    #expect(!model1.ended)

    // Genuine reconnect with a new wire: claims wire2 and cleanly stops model1 without firing its stale `onClosed`.
    let wire2 = FakeTransport()
    let nextClaim = adoption.claim(wire2)
    #expect(nextClaim)
    let model2 = AppModel(link: EngineLink(transport: wire2, language: "en"), options: LaunchOptions.current(["app"]))
    model2.resume(from: model1)
    model1.stopLink()
    try await until { model1.ended }
    #expect(closed1 == 0)
    wire2.feed.yield(EngineClientTests.helloOk)
    try await until { wire2.types.contains("attachView") }
    #expect(wire2.types.filter { $0 == "hello" }.count == 1)
    model2.stopLink()
  }
}
