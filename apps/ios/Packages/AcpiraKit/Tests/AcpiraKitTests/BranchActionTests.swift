import AcpiraMarkdown
import AcpiraModels
@testable import AcpiraUI
import Foundation
import Testing

@MainActor
struct BranchActionTests {
  private func view() throws -> SessionView {
    let json = """
      {"id":"child","agent":"fake","title":"  Research  ","cwd":"/w","forkedFrom":{"sessionId":"parent","turnIndex":4},
       "earlier":{"turns":4,"blocks":0,"rounds":3,"afterUser":true},
       "turns":[{"role":"agent","stop":"end_turn","blocks":[]},{"role":"user","id":"u","text":"go","auto":true},
                {"role":"agent","stop":"end_turn","blocks":[]},{"role":"agent","stop":"end_turn","blocks":[]}]}
      """
    return try JSONDecoder().decode(SessionView.self, from: Data(json.utf8))
  }

  @Test func canonicalRound() throws {
    var child = try view()
    #expect(SessionLinks.replyLink(child, at: 6) == "acpira://session/child?turn=3")
    #expect(SessionLinks.replyLink(child, at: 7) == "acpira://session/child?turn=4")
    let url = SessionLinks.replyLink(child, at: 7)
    #expect(Markdown.parse(url + "。") == [.paragraph([.link(url: url, [.text(url)]), .text("。")])])
    #expect(SessionLinks.linkedIndex(child, round: 4) == 7)
    #expect(SessionLinks.linkedIndex(child, round: 3) == -1)
    #expect(SessionLinks.linkedIndex(child, round: 8) == nil)
    child.earlier?.rounds = nil
    #expect(SessionLinks.replyLink(child, at: 6) == "acpira://session/child")
  }

  @Test func selectionAndParentDraft() throws {
    let model = AppModel(options: LaunchOptions.current(["app"]))
    let child = try view()
    model.views[child.id] = child
    model.path = [.chat("child")]
    model.branchQuote("child", index: 6, agent: "fake", text: " excerpt ")
    guard case let .chat(fork)? = model.path.last else { Issue.record("missing fork"); return }
    #expect(fork != "child")
    #expect(model.draft(for: fork).staged == [.quote(text: "excerpt", comment: nil)])
    #expect(model.views[fork]?.forkedFrom?.turnIndex == 6)
    model.summaries = ["root", "parent", "child"].map {
      SessionSummary(id: $0, title: $0, agent: "fake", cwd: "/w", updatedAt: "", branchOf: $0 == "child" ? "root" : nil)
    }
    model.path = [.chat("parent"), .chat("child")]
    let draft = model.draft(for: "parent")
    draft.text = "keep"
    model.quote("parent", "prior")
    #expect(model.handoffParent("child", 4) == nil)
    #expect(model.handoffParent("child", 6) == "parent")
    for _ in 0..<2 { model.handoff("child", index: 6, text: "result", direct: false) }
    #expect(model.path == [.chat("parent")])
    #expect(draft.text == "keep")
    #expect(draft.staged.count == 2)
    guard case let .text(name, text, origin)? = AppModel.drafts(draft.staged).last else { Issue.record("missing attachment"); return }
    #expect(name == "Research" && text == "result")
    #expect(origin?.uri == "acpira://session/child?turn=3")
    #expect(origin?.sourceId == "acpira.sideChat")
    model.summaries[2].branchOf = nil
    #expect(model.handoffParent("child", 6) == nil)
  }

  @Test func directWaitsForAck() async throws {
    let (model, wire) = try await EngineModelTests().connected()
    model.views["child"] = try view()
    model.summaries = ["child", "parent"].map {
      SessionSummary(id: $0, title: $0, agent: "fake", cwd: "/w", updatedAt: "", branchOf: $0 == "child" ? "parent" : nil)
    }
    model.settings?.sideHandoffMode = "send"
    model.path = [.chat("child")]
    model.handoff("child", index: 6, text: "result", direct: true)
    let req = try #require(model.pendingHandoff?.request)
    try await EngineModelTests().until { wire.types.last == "webviewMessage:sideChat" }
    #expect(wire.types.last == "webviewMessage:sideChat")
    model.handoffAnswered("unrelated", error: nil)
    #expect(model.path.last == .chat("child"))
    EngineModelTests().push(wire, #"{"type":"sideChat","requestId":"\#(req)"}"#)
    try await EngineModelTests().until { model.pendingHandoff == nil }
    #expect(model.path.last == .chat("parent"))
    #expect(model.draft(for: "parent").staged.isEmpty)
  }
}
