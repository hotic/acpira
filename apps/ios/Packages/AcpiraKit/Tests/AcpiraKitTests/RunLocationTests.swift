import AcpiraModels
import AcpiraSync
@testable import AcpiraUI
import Foundation
import Testing

@MainActor
@Suite(.serialized)
struct RunLocationTests {
  private static func agent(_ id: AgentId, _ name: String, sshLocal: Bool? = nil) -> AgentInfo {
    var a = AgentInfo(id: id, name: name)
    a.available = true
    a.sshLocal = sshLocal
    return a
  }

  private let agents: [AgentInfo] = [
    agent("claude", "Claude Code", sshLocal: true),
    agent("kimi", "Kimi", sshLocal: false),
    agent("codex", "Codex"),
  ]

  private func withLocale(_ locale: String, body: () -> Void) {
    let saved = L10n.locale
    defer { L10n.setLocale(saved) }
    L10n.setLocale(locale)
    body()
  }

  @Test func pairedDirectSessionNamesComputer() {
    withLocale("en") {
      let loc = RunLocation.resolve(cwd: "/Users/dev/acpira", remoteRun: false, agent: "claude",
                                    agents: agents, computerName: "Mac mini", computerModel: "Macmini9,1")
      #expect(loc?.kind == .direct)
      #expect(loc?.engine == "Mac mini")
      #expect(loc?.symbol == "macmini")
      #expect(loc?.summary == "Running on Mac mini")
      #expect(loc?.viaLine == nil)
      #expect(loc?.canTakeOverLocal == false)
    }
  }

  @Test func pairedSshLocalRunNamesComputerAndToolHost() {
    withLocale("en") {
      let loc = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: false, agent: "claude",
                                    agents: agents, computerName: "Mac mini", computerModel: "Macmini9,1")
      #expect(loc?.kind == .sshLocal(host: "build-box"))
      #expect(loc?.engine == "Mac mini")
      #expect(loc?.symbol == "macmini")
      #expect(loc?.summary == "Running on Mac mini; tools run on build-box")
      #expect(loc?.viaLine == nil)
      #expect(loc?.canTakeOverLocal == false)
    }
  }

  @Test func pairedSshRemoteRunNamesHostViaComputerAndTakeover() {
    withLocale("en") {
      let loc = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: true, agent: "claude",
                                    agents: agents, computerName: "Mac mini", computerModel: "Macmini9,1")
      #expect(loc?.kind == .sshRemote(host: "build-box"))
      #expect(loc?.engine == "build-box")
      #expect(loc?.symbol == "server.rack")
      #expect(loc?.summary == "Running on build-box")
      #expect(loc?.viaLine == "Connected via Mac mini")
      #expect(loc?.canTakeOverLocal == true)
      #expect(loc?.takeOverLabel == "Take over on Mac mini")
      #expect(loc?.viaSymbol == "macmini")
    }
  }

  @Test func remoteRunWithoutLocalCapableAgentOmitsTakeover() {
    withLocale("en") {
      let loc = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: true, agent: "kimi",
                                    agents: agents, computerName: "Mac mini", computerModel: "MacBookPro18,3")
      #expect(loc?.kind == .sshRemote(host: "build-box"))
      #expect(loc?.canTakeOverLocal == false)
    }
  }

  @Test func sharedTakeoverTargetsTheConnectedComputerLikeTheHeader() async throws {
    let harness = EngineModelTests()
    let (model, wire) = try await harness.connected()
    defer { model.stopLink() }
    model.agents = [Self.agent("antigravity", "Antigravity", sshLocal: true)]
    let json = """
      {"id":"s1","agent":"antigravity","cwd":"ssh://build-box/srv/app","status":"ready","standbyCopy":true,
       "runDevice":{"name":"MacBook","state":"snapshot"},
       "remoteAuth":{"agent":{"id":"antigravity","name":"Antigravity","sshLocal":false},"accounts":[]}}
      """
    var view = try JSONDecoder().decode(SessionView.self, from: Data(json.utf8))
    #expect(WatchDraft(view)?.canTakeOver == true)
    model.views[view.id] = view
    model.takeOver(view.id)
    model.takeOverLocal(view.id)

    view.standbyCopy = nil
    view.status = .readonly
    view.canTakeOver = true
    view.runDevice?.state = "live"
    model.views[view.id] = view
    model.takeOver(view.id)

    // A lock on the SSH host's own session must still be released there.
    view.runDevice = nil
    view.status = .error
    model.views[view.id] = view
    model.takeOver(view.id)
    try await harness.until { wire.types.filter { $0 == "webviewMessage:takeOverSession" }.count == 4 }
    let sent = try wire.sent.compactMap { line -> WebviewMsg? in
      guard case let .webviewMessage(_, message) = try JSONDecoder().decode(ShellMsg.self, from: Data(line.utf8)),
            case .takeOverSession = message else { return nil }
      return message
    }
    let here = WebviewMsg.takeOverSession(sessionId: view.id, local: true)
    #expect(sent == [here, here, here, .takeOverSession(sessionId: view.id)])
  }

  @Test func fallbackSshLocalCapableRecognizesLegacyAgents() {
    let loc = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: true, agent: "codex",
                                  agents: agents, computerName: "Mac mini", computerModel: nil)
    #expect(loc?.canTakeOverLocal == true)
  }

  @Test func unpairedSessionsShowOnlySsh() {
    withLocale("en") {
      let direct = RunLocation.resolve(cwd: "/Users/dev/acpira", remoteRun: false, agent: "claude",
                                       agents: agents, computerName: nil, computerModel: nil)
      #expect(direct == nil)

      let sshLocal = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: false, agent: "claude",
                                         agents: agents, computerName: nil, computerModel: nil)
      #expect(sshLocal?.engine == "This computer")
      #expect(sshLocal?.summary == "Running on this computer; tools run on build-box")
      #expect(sshLocal?.symbol == "laptopcomputer")

      let sshRemote = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: true, agent: "claude",
                                          agents: agents, computerName: nil, computerModel: nil)
      #expect(sshRemote?.engine == "build-box")
      #expect(sshRemote?.viaLine == nil)
      #expect(sshRemote?.takeOverLabel == "Take over on this computer")
      #expect(sshRemote?.canTakeOverLocal == true)
    }
  }

  @Test func chineseCopyReadsNaturally() {
    withLocale("zh-CN") {
      let split = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: false, agent: "claude",
                                      agents: agents, computerName: "Mac mini", computerModel: "Macmini9,1")
      #expect(split?.summary == "引擎运行在 Mac mini，工具在 build-box 上执行")

      let remote = RunLocation.resolve(cwd: "ssh://build-box/srv/app", remoteRun: true, agent: "claude",
                                       agents: agents, computerName: "Mac mini", computerModel: "Macmini9,1")
      #expect(remote?.summary == "引擎运行在 build-box")
      #expect(remote?.viaLine == "经由 Mac mini 连接")
      #expect(remote?.takeOverLabel == "接管到 Mac mini")
    }
  }
}
