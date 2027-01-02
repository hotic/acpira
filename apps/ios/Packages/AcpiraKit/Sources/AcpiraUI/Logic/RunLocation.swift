import AcpiraModels
import AcpiraSync

// Where a session's Acpira engine runs as the phone sees it (packages/ui/chat/Header.tsx, packages/shared/remote.ts).
// A phone drives an engine on a paired computer (or a dev engine), which may itself reach an SSH host whose folder
// runs either locally on that computer (tools on the SSH host) or remotely on the SSH host's own engine.

extension SessionView {
  // Older engines identify a shared copy by the standby flag or the read-only notice alone.
  var isSharedCopy: Bool {
    runDevice != nil || standbyCopy == true || (status == .readonly && errorNote?.key == "host.sessionCopy")
  }

  /// Match the header for shared copies. An ordinary session lock belongs to the engine that holds it.
  func shouldTakeOverLocally(agents: [AgentInfo]) -> Bool {
    isSharedCopy && RunLocation.resolve(cwd: cwd, remoteRun: remoteAuth != nil, agent: agent, agents: agents,
                                        computer: nil, runDevice: runDevice)?.canTakeOverLocal == true
  }
}

/// The draft-only toolbar, matching the webview's `sessionAccess`. A ready disk copy can promote on send,
/// but a refresh of that copy between live frames has not transferred ownership.
struct WatchDraft: Equatable {
  let state: String
  let machine: String
  let canTakeOver: Bool

  init?(_ session: SessionView) {
    let idleCopy = session.status == .ready && session.standbyCopy == true && session.runDevice?.state == "snapshot"
    guard idleCopy || (session.status == .readonly && session.isSharedCopy) else { return nil }
    state = session.runDevice?.state ?? "snapshot"
    let name = session.runDevice?.name ?? session.errorNote?.params?["machine"] ?? ""
    machine = name.isEmpty ? t("host.sessionCopyAnother") : name
    canTakeOver = state != "disconnected" && (session.canTakeOver ?? idleCopy)
  }
}

/// Agents an engine predating `AgentInfo.sshLocal` can run locally against an SSH folder (`SSH_LOCAL_AGENTS`)
private let sshLocalFallback: Set<AgentId> = ["acpira", "claude", "antigravity", "codex"]

/// Whether `agent` on the directly connected engine can run there in an SSH folder (`remote.ts` `canRunHere`)
func canRunHere(_ agent: AgentInfo) -> Bool {
  agent.sshLocal ?? sshLocalFallback.contains(agent.id)
}

/// The paired computer whose wire `modelComputer` belongs to, falling back to the followed one
func connectedComputer(pairing: PairingModel?, id: String?) -> PairedComputer? {
  guard let pairing else { return nil }
  if let id, let match = pairing.computers.first(where: { $0.id == id }) { return match }
  return pairing.selected
}

/// Where the open session's engine runs, and the paired computer reached on the way when an SSH host runs it
struct RunLocation: Equatable, Sendable {
  enum Kind: Equatable, Sendable {
    /// Engine and tools run on the paired computer directly
    case direct
    /// SSH folder whose engine runs on the connected computer while tools run on `host`
    case sshLocal(host: String)
    /// SSH folder whose engine and tools run on the SSH host `host`
    case sshRemote(host: String)
    case shared(host: String?, state: String)
  }

  let kind: Kind
  /// Explicit host name running the engine; nil falls back to `session.runLocation.local`
  let engineName: String?
  /// SF Symbol for the engine host
  let symbol: String
  /// Paired computer reached on the way to an SSH host (nil when not paired or not an SSH remote-run)
  let via: String?
  /// SF Symbol for the takeover target (the paired computer, or a laptop without one)
  let viaSymbol: String
  /// True when the session runs on an SSH host and its agent can be taken over onto the connected computer
  let canTakeOverLocal: Bool

  /// Short label for the chat bar pill
  var engine: String { engineName ?? t("session.runLocation.local") }

  /// Sentence explaining where the engine (and tools, when split) run
  var summary: String {
    switch kind {
    case .direct:
      t("session.runLocation.remoteHint", ["host": engine])
    case .sshLocal(let host):
      if let engineName {
        t("session.runLocation.machineLocalHint", ["machine": engineName, "host": host])
      } else {
        t("session.runLocation.localHint", ["host": host])
      }
    case .shared(let host, let state):
      if let host, state == "live" || state == "control" {
        t("session.runLocation.machineLocalHint", ["machine": engine, "host": host]) + t("common.metaSep") + t("session.follow.\(state)")
      } else {
        engine + t("common.metaSep") + t("session.follow.\(state)")
      }
    case .sshRemote(let host):
      t("session.runLocation.remoteHint", ["host": host])
    }
  }

  /// Second line naming the paired computer bridging to an SSH host
  var viaLine: String? {
    via.map { t("session.runLocation.via", ["machine": $0]) }
  }

  /// Label for moving a host-run session onto the connected computer
  var takeOverLabel: String {
    if let via { return t("session.takeOverOn", ["machine": via]) }
    return t("session.takeOverLocal")
  }

  /// VoiceOver summary of the pill
  var spoken: String {
    if let viaLine { return "\(summary), \(viaLine)" }
    return summary
  }

  /// Resolves the run location for a session view or summary. Returns nil only for ordinary non-SSH sessions when no
  /// paired computer is known (demo or development engine).
  static func resolve(cwd: String, remoteRun: Bool, agent: AgentId, agents: [AgentInfo],
                      computerName: String?, computerModel: String?, runDevice: RunDevice? = nil) -> RunLocation?
  {
    let host = RemoteFolder.parse(cwd)?.alias
    let name = computerName.flatMap { $0.isEmpty ? nil : $0 }
    let machineSymbol = name != nil ? computerSymbol(computerModel) : "laptopcomputer"
    if let device = runDevice {
      let canTakeOver = remoteRun && host != nil && device.state != "disconnected" && agents.contains { $0.id == agent && canRunHere($0) }
      return RunLocation(kind: .shared(host: host, state: device.state), engineName: device.name.isEmpty ? t("host.sessionCopyAnother") : device.name,
                         symbol: "laptopcomputer", via: name, viaSymbol: machineSymbol, canTakeOverLocal: canTakeOver)
    }
    if let host {
      if remoteRun {
        let canTakeOver = agents.contains { $0.id == agent && canRunHere($0) }
        return RunLocation(kind: .sshRemote(host: host), engineName: host, symbol: "server.rack",
                           via: name, viaSymbol: machineSymbol, canTakeOverLocal: canTakeOver)
      }
      return RunLocation(kind: .sshLocal(host: host), engineName: name, symbol: machineSymbol,
                         via: nil, viaSymbol: machineSymbol, canTakeOverLocal: false)
    }
    guard let name else { return nil }
    return RunLocation(kind: .direct, engineName: name, symbol: machineSymbol,
                       via: nil, viaSymbol: machineSymbol, canTakeOverLocal: false)
  }

  static func resolve(cwd: String, remoteRun: Bool, agent: AgentId, agents: [AgentInfo],
                      computer: PairedComputer?, runDevice: RunDevice? = nil) -> RunLocation?
  {
    resolve(cwd: cwd, remoteRun: remoteRun, agent: agent, agents: agents,
            computerName: computer?.name, computerModel: computer?.model, runDevice: runDevice)
  }
}
