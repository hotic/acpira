import AcpiraLive
import AcpiraModels
import Foundation
import Testing
@testable import AcpiraUI

@MainActor struct LiveTests {
  private func session(_ id: String, _ json: String) -> SessionSummary {
    try! JSONDecoder().decode(SessionSummary.self, from: Data("""
      {"id":"\(id)","title":"\(id)","agent":"claude","cwd":"/project","updatedAt":"2026-01-01",\(json)}
      """.utf8))
  }

  @Test func theActivityLeadsWithTheTurnStartedLastAndAWaitingOneOnlyAlone() {
    // `t()` reads one process-wide table: put back what the suites that pin it expect
    let saved = L10n.locale
    defer { L10n.setLocale(saved) }
    L10n.setLocale("en")
    let waiting = session("ask", """
      "state":"waiting","live":{"since":3000,"todo":{"done":1,"total":3,"current":"Add a test"},
      "ask":{"blockId":"p1","text":"Run git push","allow":"a","deny":"d"}}
      """)
    let older = session("older", #""state":"working","live":{"since":1000}"#)
    let newer = session("newer", #""state":"working","live":{"since":2000,"todo":{"done":1,"total":3,"current":"Add a test"}}"#)
    let idle = session("idle", #""state":"unread""#)
    let name: (AgentId) -> String = { _ in "Claude Code" }

    let lead = LiveShown.of([idle, waiting, older, newer], agentName: name)
    #expect(lead?.session == "newer")
    #expect(lead?.state == LiveState(title: "newer", line: "Add a test", count: "To-do 1/3", done: 1, total: 3, since: 2000))
    #expect(lead?.state.progress?.done == 1)
    #expect(lead?.state.progress?.total == 3)

    // The card's request stands where the to-do stood, without the list's count
    let alone = LiveShown.of([idle, waiting], agentName: name)
    #expect(alone?.state == LiveState(title: "ask", status: "Awaiting approval", line: "Run git push", since: 3000))
    #expect(alone?.state.isWaiting == true)
    #expect(LiveShown.of([idle], agentName: name) == nil)
  }

  /// The gateway's update as APNs carries it (acpira-gateway push.rs `live_payload`): absent keys are nil,
  /// and an older gateway payload without `done`/`total` still parses progress from `count`
  @Test func theGatewaysContentStateDecodes() throws {
    let legacy = try JSONDecoder().decode(LiveState.self, from: Data(#"{"title":"Fix the build","line":"Add a test","count":"To-do 1/3","since":1700000000000}"#.utf8))
    #expect(legacy == LiveState(title: "Fix the build", line: "Add a test", count: "To-do 1/3", since: 1_700_000_000_000))
    #expect(legacy.progress?.done == 1)
    #expect(legacy.progress?.total == 3)

    let current = try JSONDecoder().decode(LiveState.self, from: Data(#"{"title":"Fix the build","line":"Add a test","count":"待办 3/7","done":3,"total":7,"since":1700000000000}"#.utf8))
    #expect(current.progress?.done == 3)
    #expect(current.progress?.total == 7)
  }

  @Test func aTappedActivityNamesItsSessionAndComputer() throws {
    let url = try #require(LiveLink.url(session: "s-1", computer: "abc123"))
    #expect(url.absoluteString == "acpira://live/abc123/s-1")
    #expect(LiveLink.parse(url)?.session == "s-1")
    #expect(LiveLink.parse(url)?.computer == "abc123")
    let dev = try #require(LiveLink.url(session: "s-1", computer: nil))
    #expect(LiveLink.parse(dev)?.computer == nil)
    #expect(LiveLink.parse(URL(string: "acpira://pair/x")!) == nil)
    #expect(LiveLink.parse(URL(string: "acpira://session/s-1")!) == nil)
  }
}
