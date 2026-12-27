import Foundation

// Session view mirror of packages/shared/transcript.ts, split from Transcript.swift to stay under the file-size cap.

/// Account metadata from the SSH engine owning this session; credentials never cross the peer wire.
public struct RemoteAuth: Codable, Hashable, Sendable {
  public var sideChat: Bool?
  public var agent: AgentInfo
  public var accounts: [AccountInfo]
  public var action: AccountAction?
}

/// What a windowed view leaves out ahead of its first turn (transcript.ts ViewEarlier): `turns` whole turns, and the
/// first `blocks` blocks of the first turn it does hold (an agent turn). Round state keeps turn links session-wide.
public struct ViewEarlier: Codable, Hashable, Sendable {
  public var turns: Int
  public var blocks: Int
  public var rounds: Int?
  public var afterUser: Bool?

  public init(turns: Int, blocks: Int, rounds: Int? = nil, afterUser: Bool? = nil) {
    self.turns = turns; self.blocks = blocks; self.rounds = rounds; self.afterUser = afterUser
  }
}

/// Structured dictionary message behind `SessionView.error`, rendered in the reader's locale when known.
public struct ViewNote: Codable, Hashable, Sendable {
  public var key: String
  public var params: [String: String]?

  public init(key: String, params: [String: String]? = nil) {
    self.key = key; self.params = params
  }
}

/// The source of a shared local-run session, distinct from the workspace host.
public struct RunDevice: Codable, Hashable, Sendable {
  public var name: String
  public var state: String
}

public struct SessionView: Codable, Hashable, Sendable, Identifiable {
  public var id: String
  public var remoteAuth: RemoteAuth?
  public var agent: AgentId
  public var accountId: String?
  public var title: String
  public var cwd: String
  public var status: SessionStatus
  public var error: String?
  /// Structured dictionary message behind `error` when it is one of Acpira's own notices
  public var errorNote: ViewNote?
  /// `error` is a session lock an agent of another engine still holds, or this is a read-only copy of a session another
  /// engine has open: takeOverSession ends that agent, or asks that engine to hand the session over
  public var canTakeOver: Bool?
  /// The ways to sign in while `status` is auth_required
  public var authMethods: [AuthMethodInfo]?
  public var turns: [Turn]
  /// Only in a view sent to a page that said `window` in ready (the app does): what it leaves out ahead of `turns[0]`,
  /// loaded with `loadEarlier`. Absent: the whole view. A turn larger than a window is cut inside its blocks, so
  /// `turns[0]` can be an agent turn without its first blocks and without its prompt
  public var earlier: ViewEarlier?
  public var running: Bool
  public var rev: Int?
  public var controls: SessionControls
  /// The agent's remembered per-model parameters, for switching the model of an edited prompt
  public var modelShapes: ModelShapes?
  public var usage: Usage?
  public var commands: [SlashCommand]
  public var queued: [QueuedPrompt]?
  public var sideHandoffs: [String]? = nil
  public var canSteer: Bool?
  /// A running command row can be stopped on its own (`stopCommand`)
  public var canStopCommands: Bool?
  /// The agent's current goal; a completed one stays only until its turn ends
  public var goal: SessionGoal?
  /// The goal controls the running agent advertises; absent without goal support (or no process yet)
  public var goalActions: [GoalAction]?
  /// Delegated children announced during this session
  public var subagents: [SubagentSummary]?
  public var forkedFrom: ForkOrigin?
  /// True on a standby copy of a session owned by another machine
  public var standbyCopy: Bool?
  public var runDevice: RunDevice?
  public var createdAt: String
  public var updatedAt: String

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    id = try c.decode(String.self, forKey: .id)
    remoteAuth = try c.decodeIfPresent(RemoteAuth.self, forKey: .remoteAuth)
    agent = try c.decode(String.self, forKey: .agent)
    accountId = try c.decodeIfPresent(String.self, forKey: .accountId)
    title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
    cwd = try c.decodeIfPresent(String.self, forKey: .cwd) ?? ""
    status = try c.decodeIfPresent(SessionStatus.self, forKey: .status) ?? .ready
    error = try c.decodeIfPresent(String.self, forKey: .error)
    errorNote = try c.decodeIfPresent(ViewNote.self, forKey: .errorNote)
    canTakeOver = try c.decodeIfPresent(Bool.self, forKey: .canTakeOver)
    authMethods = try c.decodeIfPresent([AuthMethodInfo].self, forKey: .authMethods)
    turns = try c.decodeIfPresent([Turn].self, forKey: .turns) ?? []
    earlier = try c.decodeIfPresent(ViewEarlier.self, forKey: .earlier)
    running = try c.decodeIfPresent(Bool.self, forKey: .running) ?? false
    rev = try c.decodeIfPresent(Int.self, forKey: .rev)
    controls = try c.decodeIfPresent(SessionControls.self, forKey: .controls) ?? SessionControls()
    modelShapes = try c.decodeIfPresent(ModelShapes.self, forKey: .modelShapes)
    usage = try c.decodeIfPresent(Usage.self, forKey: .usage)
    commands = try c.decodeIfPresent([SlashCommand].self, forKey: .commands) ?? []
    queued = try c.decodeIfPresent([QueuedPrompt].self, forKey: .queued)
    canSteer = try c.decodeIfPresent(Bool.self, forKey: .canSteer)
    canStopCommands = try c.decodeIfPresent(Bool.self, forKey: .canStopCommands)
    goal = try c.decodeIfPresent(SessionGoal.self, forKey: .goal)
    goalActions = try c.decodeIfPresent([GoalAction].self, forKey: .goalActions)
    subagents = try c.decodeIfPresent([SubagentSummary].self, forKey: .subagents)
    forkedFrom = try c.decodeIfPresent(ForkOrigin.self, forKey: .forkedFrom)
    standbyCopy = try c.decodeIfPresent(Bool.self, forKey: .standbyCopy)
    runDevice = try c.decodeIfPresent(RunDevice.self, forKey: .runDevice)
    createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
  }
}

extension SessionView {
  /// The turns a windowed view leaves out ahead of `turns[0]`, 0 for a whole view. Every turn index of the protocol but
  /// a patch's counts from the session's first turn (editTurn, forkSession, SubagentSummary.turnIndex): an index into
  /// `turns` plus this (sessionWindow.ts `sessionTurnIndex`)
  public var turnBase: Int { earlier?.turns ?? 0 }

  /// The session's turn count: the turns held and the ones left out ahead of them. Unlike `turns.count` it does not
  /// move when an earlier part lands
  public var turnCount: Int { turnBase + turns.count }
}
