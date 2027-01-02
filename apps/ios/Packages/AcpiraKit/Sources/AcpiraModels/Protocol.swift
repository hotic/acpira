import Foundation

// The host ↔ page messages the app exchanges (packages/shared/protocol.ts, Rust acpira-shared protocol.rs), as the
// subset the phone needs: WebviewMsg actions it sends and HostMsg pushes it renders. Case names and associated value
// labels are the TypeScript `type` literals and field names (HostMsg `init` is `initState`, `init` being Swift's);
// optional TypeScript fields are optionals, encoded only when set, as JSON.stringify drops `undefined`.

/// The three wire values distinguish an absent streaming field from an explicitly sealed block.
public enum TextStreamingDelta: Codable, Hashable, Sendable {
  case streaming, remove, sealed

  public init(from decoder: Decoder) throws {
    let value = try decoder.singleValueContainer()
    if let flag = try? value.decode(Bool.self) { self = flag ? .streaming : .remove }
    else if try value.decode(String.self) == "sealed" { self = .sealed }
    else { throw DecodingError.dataCorruptedError(in: value, debugDescription: "Unknown text streaming delta") }
  }

  public func encode(to encoder: Encoder) throws {
    var value = encoder.singleValueContainer()
    switch self {
    case .streaming: try value.encode(true)
    case .remove: try value.encode(false)
    case .sealed: try value.encode("sealed")
    }
  }
}

/// One answer to `loadEarlier` (sessionWindow.ts SessionEarlier): the part of session `id` right ahead of what the page
/// holds. `from` is the window the chunk was cut for: the page takes it only while its view still starts there.
/// `blocks` go ahead of the blocks of `turns[0]` of the held view (the cut turn), then `turns` ahead of its turns; the
/// first of `turns` is itself cut when `earlier.blocks` is not 0. `earlier` is what is still left out, absent once the
/// view is whole
public struct SessionEarlier: Codable, Hashable, Sendable {
  public var id: String
  public var from: ViewEarlier
  public var turns: [Turn]
  public var blocks: [AgentBlock]?
  public var earlier: ViewEarlier?

  public init(id: String, from: ViewEarlier, turns: [Turn], blocks: [AgentBlock]? = nil, earlier: ViewEarlier? = nil) {
    self.id = id; self.from = from; self.turns = turns; self.blocks = blocks; self.earlier = earlier
  }
}

// MARK: - Page → host

/// The actions the phone sends (WebviewMsg), wrapped in a webviewMessage envelope. A session action carries the id of
/// the session the view shows; the engine refuses one for another session. TypeScript marks some of those ids optional
/// for tests and scripts (absent: the view's current session); the app always passes them. clientId (send, stop,
/// permission, answer, steerQueued): set by a paired device, which resends with the same id after a lost link; the
/// engine running the session runs each id once
public enum WebviewMsg: Codable, Hashable, Sendable {
  /// The page is mounted: the engine answers with `init`. patches: the page applies `sessionPatch`; listPatches:
  /// `sessionsPatch`; window: session views start at their tail (`SessionView.earlier`) and the rest is asked for with
  /// `loadEarlier`, which needs patches; textAppends: a patch can update the last kept text block in place;
  /// subagentPatches: observed subagent transcripts stream incremental `subagentPatch` updates
  case ready(patches: Bool? = nil, listPatches: Bool? = nil, window: Bool? = nil, textAppends: Bool? = nil, subagentPatches: Bool? = nil)
  /// The part of the session right ahead of what the page holds, answered with one `sessionEarlier` (or with the whole
  /// `session` again, when the engine no longer knows what the page holds)
  case loadEarlier(sessionId: String)
  /// A sessionPatch did not fit the view the page holds: the engine sends the whole view again
  case resync
  /// A sessionsPatch did not fit the list the page holds: the engine sends the whole list again
  case resyncSessions
  /// steer: join the running turn instead of queueing behind it (SessionView.canSteer)
  case send(sessionId: String?, text: String, attachments: [Draft]? = nil, steer: Bool? = nil, clientId: String? = nil)
  case stop(sessionId: String?, clientId: String? = nil)
  case permission(sessionId: String, blockId: String, optionId: String, clientId: String? = nil)
  /// The question card closed: `answers` holds the answered questions only; skip tells the agent to go on without them
  case answer(sessionId: String, blockId: String, answers: QuestionAnswers, images: [String: [Draft]]? = nil, skip: Bool? = nil, clientId: String? = nil)
  /// Build a reviewed plan: optionId picks the card's option, model the model it is built with
  case buildPlan(sessionId: String, planId: String, optionId: String? = nil, model: ModelPick? = nil)
  case setMode(sessionId: String?, id: String)
  /// `also`: further control picks applied with this one (a model with its own reasoning level)
  case setConfig(sessionId: String?, configId: String, value: String, also: [String: String]? = nil)
  case selectSession(id: String)
  /// The screen stops showing `id` without showing another (the session list, the app in the background), so a turn
  /// ending there gets its unread mark. The engine ignores it unless `id` is the session its view shows
  case deselectSession(id: String)
  /// category: file it under that category from the start; cwd: the project folder to start in
  /// `chat`: a session in a fresh folder of its own under InitState.chats (project shells), `cwd` ignored
  case newSession(agent: AgentId? = nil, category: String? = nil, cwd: String? = nil, chat: Bool? = nil, settings: TurnSettings? = nil)
  case renameSession(id: String, title: String, seq: Int? = nil)
  /// A title for the session from its conversation, written by the model; answered with suggestSessionTitleResult
  /// echoing `requestId`. Only an engine whose helloOk.features has `suggestTitle` answers
  case suggestSessionTitle(requestId: String, id: String)
  case deleteSession(id: String, requestId: String? = nil)
  case restoreSession(id: String)
  case pinSession(id: String, pinned: Bool)
  /// Archive a session (left out of the list, kept on disk) or bring it back
  case archiveSession(id: String, archived: Bool)
  /// "Mark as unread / read" for one session
  case setSessionUnread(id: String, unread: Bool)
  /// Every unread mark goes, for every engine and window on the machine
  case markAllRead
  /// Full-text search over saved conversations, answered with `sessionHits` echoing seq
  case searchSessions(query: String, seq: Int)
  case findInSessions(query: String, seq: Int, find: SessionFindOptions)
  /// A new session of the same project holding this session's turns up to and including `turnIndex` (an agent turn);
  /// agent: continue it on another agent
  case forkSession(sessionId: String, turnIndex: Int? = nil, agent: AgentId? = nil, branch: Bool? = nil)
  case sideChat(sessionId: String, requestId: String, op: SideHandoff)
  /// Detach a sub-branch or side chat from its parent so it stands as an independent top-level session
  case detachBranch(id: String, select: Bool? = nil)
  /// Rebind the session to this account (also the agent's default account from then on)
  case selectAccount(sessionId: String?, id: String)
  /// An account list came into view: refresh that agent's quotas. `manual`: an explicit refresh, the only one an agent with
  /// AgentInfo.manualQuota answers
  case refreshQuota(agent: AgentId, sessionId: String? = nil, manual: Bool? = nil)
  case compact(sessionId: String?)
  case retry(sessionId: String?)
  /// SessionView.canTakeOver: end the agent another engine left holding the session, or ask the engine that has this
  /// read-only copy open to hand it over. `local`: take a host-run SSH session over onto this computer with the same id
  case takeOverSession(sessionId: String?, local: Bool? = nil)
  /// Queued prompts: drop one, send it now, steer it into the running turn, or replace it in place (kept attachments
  /// by index, new drafts alongside)
  case dequeue(sessionId: String, id: String)
  case sendQueued(sessionId: String, id: String)
  case steerQueued(sessionId: String, id: String, clientId: String? = nil)
  case editQueued(sessionId: String, id: String, text: String, retainedAttachments: [Int], attachments: [Draft])
  /// An edit of the project list; `file`: with a create, file that session under the new category in the same step
  case categoryOp(op: CategoryOp, file: String? = nil)
  /// Re-home a session into another project folder (absent: the view's workspace folder), the agent working there from
  /// the next open on; `category`, one of that project's, files it there in the same step
  case moveSession(id: String, cwd: String? = nil, category: String? = nil)
  /// "Copy as Markdown": the export's Markdown as text, answered with `sessionMarkdown` echoing seq. `format` asks for
  /// another export's content instead; an older engine ignores it and answers Markdown
  case sessionMarkdown(id: String, seq: Int, format: ExportFormat? = nil)
  case addAccount(agent: AgentId, via: AddAccountVia, sessionId: String? = nil)
  case removeAccount(id: String, sessionId: String? = nil)
  /// AgentInfo.credentialsLocked: unlock the credential store in a terminal, then reconnect the agent's sessions stuck
  /// on sign-in
  case unlockCredentials(agent: AgentId, sessionId: String? = nil)
  /// Sign in with one of SessionView.authMethods
  case login(sessionId: String?, methodId: String? = nil)
  /// Drop the agent process and resume the same native session (prompts keep failing on the live connection)
  case reconnect(sessionId: String?)
  /// Send the last user turn again after its agent turn ended in error or short; both turns are dropped first
  case retryTurn(sessionId: String?)
  /// Rewrite a sent prompt, answered with `editTurnResult` echoing requestId
  case editTurn(requestId: String, edit: EditTurnRequest)
  /// Follow / stop following one subagent's transcript (the `subagent` push); per viewer, one at a time
  case observeSubagent(sessionId: String, subagentId: String)
  case unobserveSubagent(sessionId: String, subagentId: String)
  /// Ask the agent to cancel one child
  case cancelSubagent(sessionId: String, subagentId: String)
  /// Ask the adapter to stop one AIR async task
  case stopAsyncTask(sessionId: String, taskId: String)
  /// End one running command (SessionView.canStopCommands); the turn goes on
  /// `subagentId`: the command runs in that subagent's own transcript
  case stopCommand(sessionId: String, toolCallId: String, subagentId: String? = nil)
  /// A goal control (SessionView.goalActions): turn-starting ones go out as a `/goal …` prompt, which queues behind a
  /// running turn like any prompt
  case goal(sessionId: String, action: GoalAction, objective: String? = nil)
  /// @ mention: fuzzy search over the workspace's files, answered with `files` echoing seq
  case searchFiles(query: String, seq: Int)
  /// Write a setting (settings.ts SettingKey); the engine sanitizes the value
  case setSetting(key: String, value: JSONValue)
  /// An agent's model controls, answered with `controls`; fresh: re-read them from a throwaway process; cwd: the folder a
  /// new session would start in (on an SSH host the agent may run in the host's engine, with that CLI's models)
  case controls(agent: AgentId, fresh: Bool? = nil, cwd: String? = nil)
  /// The session's project, each answered by the push of the same name echoing seq: a folder (`dir` relative, "" for
  /// the project itself), its git marks, a file with its hunks against `base` (none: no hunks), the files the session's
  /// edits left changed
  case projectDir(sessionId: String, dir: String, seq: Int)
  case projectStatus(sessionId: String, seq: Int)
  case projectFile(sessionId: String, path: String, base: ProjectBase? = nil, seq: Int)
  case sessionChanges(sessionId: String, seq: Int)
  /// The whole files behind the `nth` diff of a tool call (counted in `contents`, or `content` alone), answered with
  /// `diffSource` echoing seq; subagentId: the subagent transcript the diff was shown in
  case diffSource(sessionId: String, toolCallId: String, nth: Int, subagentId: String? = nil, seq: Int)
  /// Stage a file path into the session's blob store, answered with `imageBlob` echoing seq. `shown`: a file the
  /// session's transcript names, the only form a paired device may send (the engine checks it)
  case imageBlob(sessionId: String, path: String, seq: Int, shown: Bool = false)
  /// Stage any file of the session's project (or an absolute path), whatever its type, for the phone to download and
  /// open; answered with `stagedFile` echoing seq
  case stageFile(sessionId: String, path: String, seq: Int)
  /// Open a plan document; the engine passes it on as the openPlanDocument platform request
  case openPlan(sessionId: String, planId: String)
  /// The engine's terminals (terminal.rs): open terminal `id` (a login shell in `cwd`) or view it again; keys and
  /// pastes (`binary`: each character one byte); the laid-out size; how much output (UTF-16 units) the page has
  /// rendered, since output pauses while too much is not; stop viewing it (it runs on a while for a reload); end its
  /// shell (the tab closed or restarts)
  case terminalOpen(id: String, cwd: String? = nil, cols: Int? = nil, rows: Int? = nil)
  case terminalInput(id: String, data: String, binary: Bool? = nil)
  case terminalResize(id: String, cols: Int, rows: Int)
  case terminalAck(id: String, chars: Int)
  case terminalClose(id: String)
  case terminalKill(id: String)
  /// The SSH hosts' state, answered with a `connections` push and pushed again on every change
  case connections
  /// A folder of the engine's computer for the add-project picker (nil: the user's home), answered with `localDir`
  /// echoing seq; only where helloOk.features has `localDir`
  case localDir(path: String? = nil, seq: Int)
  /// The built-in agent's model sources, answered with `providers` (also after every providerAction); a change to them;
  /// a probe answered with `providerProbed` echoing id. Only where helloOk.features has `providers`
  case providers
  case providerAction(action: ProviderAction)
  case providerProbe(id: String, probe: ProviderProbe)
  /// Usage statistics across every session, answered with `usage`; only where helloOk.features has `usage`
  case usage
  /// A type this build does not know (decoding only)
  case unknown(String)

  /// The `type` literals this build mirrors: the actions the app can send
  public static let types = [
    "ready", "loadEarlier", "resync", "resyncSessions", "send", "stop", "permission", "answer", "buildPlan", "setMode", "setConfig", "selectSession",
    "deselectSession", "newSession", "renameSession", "suggestSessionTitle", "deleteSession", "restoreSession", "pinSession", "archiveSession", "setSessionUnread", "markAllRead", "searchSessions", "findInSessions",
    "forkSession", "sideChat", "detachBranch", "selectAccount", "refreshQuota", "compact", "retry", "takeOverSession", "dequeue", "sendQueued",
    "steerQueued", "editQueued", "categoryOp", "moveSession", "sessionMarkdown", "addAccount", "removeAccount",
    "unlockCredentials", "login", "reconnect", "retryTurn", "editTurn", "observeSubagent", "unobserveSubagent",
    "cancelSubagent", "stopAsyncTask", "stopCommand", "goal", "searchFiles", "setSetting", "controls", "projectDir", "projectStatus",
    "projectFile", "sessionChanges", "diffSource", "imageBlob", "stageFile", "openPlan", "terminalOpen", "terminalInput",
    "terminalResize", "terminalAck", "terminalClose", "terminalKill", "connections", "localDir", "providers", "providerAction",
    "providerProbe", "usage",
  ]

  /// The wire `type`
  public var type: String {
    switch self {
    case .ready: "ready"
    case .loadEarlier: "loadEarlier"
    case .resync: "resync"
    case .resyncSessions: "resyncSessions"
    case .send: "send"
    case .stop: "stop"
    case .permission: "permission"
    case .answer: "answer"
    case .buildPlan: "buildPlan"
    case .setMode: "setMode"
    case .setConfig: "setConfig"
    case .selectSession: "selectSession"
    case .deselectSession: "deselectSession"
    case .newSession: "newSession"
    case .renameSession: "renameSession"
    case .suggestSessionTitle: "suggestSessionTitle"
    case .deleteSession: "deleteSession"
    case .restoreSession: "restoreSession"
    case .pinSession: "pinSession"
    case .archiveSession: "archiveSession"
    case .setSessionUnread: "setSessionUnread"
    case .markAllRead: "markAllRead"
    case .connections: "connections"
    case .localDir: "localDir"
    case .providers: "providers"
    case .providerAction: "providerAction"
    case .providerProbe: "providerProbe"
    case .usage: "usage"
    case .searchSessions: "searchSessions"
    case .findInSessions: "findInSessions"
    case .forkSession: "forkSession"
    case .sideChat: "sideChat"
    case .detachBranch: "detachBranch"
    case .selectAccount: "selectAccount"
    case .refreshQuota: "refreshQuota"
    case .compact: "compact"
    case .retry: "retry"
    case .takeOverSession: "takeOverSession"
    case .dequeue: "dequeue"
    case .sendQueued: "sendQueued"
    case .steerQueued: "steerQueued"
    case .editQueued: "editQueued"
    case .categoryOp: "categoryOp"
    case .moveSession: "moveSession"
    case .sessionMarkdown: "sessionMarkdown"
    case .addAccount: "addAccount"
    case .removeAccount: "removeAccount"
    case .unlockCredentials: "unlockCredentials"
    case .login: "login"
    case .reconnect: "reconnect"
    case .retryTurn: "retryTurn"
    case .editTurn: "editTurn"
    case .observeSubagent: "observeSubagent"
    case .unobserveSubagent: "unobserveSubagent"
    case .cancelSubagent: "cancelSubagent"
    case .stopAsyncTask: "stopAsyncTask"
    case .stopCommand: "stopCommand"
    case .goal: "goal"
    case .searchFiles: "searchFiles"
    case .setSetting: "setSetting"
    case .controls: "controls"
    case .projectDir: "projectDir"
    case .projectStatus: "projectStatus"
    case .projectFile: "projectFile"
    case .sessionChanges: "sessionChanges"
    case .diffSource: "diffSource"
    case .imageBlob: "imageBlob"
    case .stageFile: "stageFile"
    case .openPlan: "openPlan"
    case .terminalOpen: "terminalOpen"
    case .terminalInput: "terminalInput"
    case .terminalResize: "terminalResize"
    case .terminalAck: "terminalAck"
    case .terminalClose: "terminalClose"
    case .terminalKill: "terminalKill"
    case .unknown(let t): t
    }
  }

  private enum Keys: String, CodingKey {
    case type, patches, listPatches, window, textAppends, subagentPatches, sessionId, text, attachments, steer, blockId, optionId, answers, images, skip, planId, model, id, configId
    case value, agent, branch, category, cwd, chat, settings, title, pinned, archived, unread, query, seq, find, turnIndex, retainedAttachments, clientId
    case op, file, via, methodId, requestId, edit, subagentId, taskId, action, objective, key, fresh, dir, path, base
    case toolCallId, nth, cols, rows, data, binary, chars, format, shown, probe, also, manual, local, select
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: Keys.self)
    func str(_ k: Keys) throws -> String { try c.decode(String.self, forKey: k) }
    func opt(_ k: Keys) throws -> String? { try c.decodeIfPresent(String.self, forKey: k) }
    func int(_ k: Keys) throws -> Int { try c.decode(Int.self, forKey: k) }
    switch try str(.type) {
    case "ready":
      self = .ready(patches: try c.decodeIfPresent(Bool.self, forKey: .patches), listPatches: try c.decodeIfPresent(Bool.self, forKey: .listPatches),
                    window: try c.decodeIfPresent(Bool.self, forKey: .window), textAppends: try c.decodeIfPresent(Bool.self, forKey: .textAppends),
                    subagentPatches: try c.decodeIfPresent(Bool.self, forKey: .subagentPatches))
    case "loadEarlier": self = .loadEarlier(sessionId: try str(.sessionId))
    case "resync": self = .resync
    case "resyncSessions": self = .resyncSessions
    case "send":
      self = .send(sessionId: try opt(.sessionId), text: try str(.text), attachments: try c.decodeIfPresent([Draft].self, forKey: .attachments),
                   steer: try c.decodeIfPresent(Bool.self, forKey: .steer), clientId: try opt(.clientId))
    case "stop": self = .stop(sessionId: try opt(.sessionId), clientId: try opt(.clientId))
    case "permission":
      self = .permission(sessionId: try str(.sessionId), blockId: try str(.blockId), optionId: try str(.optionId), clientId: try opt(.clientId))
    case "answer":
      self = .answer(sessionId: try str(.sessionId), blockId: try str(.blockId), answers: try c.decode(QuestionAnswers.self, forKey: .answers),
                     images: try c.decodeIfPresent([String: [Draft]].self, forKey: .images),
                     skip: try c.decodeIfPresent(Bool.self, forKey: .skip), clientId: try opt(.clientId))
    case "buildPlan":
      self = .buildPlan(sessionId: try str(.sessionId), planId: try str(.planId), optionId: try opt(.optionId),
                        model: try c.decodeIfPresent(ModelPick.self, forKey: .model))
    case "setMode": self = .setMode(sessionId: try opt(.sessionId), id: try str(.id))
    case "setConfig":
      self = .setConfig(sessionId: try opt(.sessionId), configId: try str(.configId), value: try str(.value),
                        also: try c.decodeIfPresent([String: String].self, forKey: .also))
    case "selectSession": self = .selectSession(id: try str(.id))
    case "deselectSession": self = .deselectSession(id: try str(.id))
    case "newSession": self = .newSession(agent: try opt(.agent), category: try opt(.category), cwd: try opt(.cwd), chat: try c.decodeIfPresent(Bool.self, forKey: .chat),
                                           settings: try c.decodeIfPresent(TurnSettings.self, forKey: .settings))
    case "renameSession": self = .renameSession(id: try str(.id), title: try str(.title), seq: try c.decodeIfPresent(Int.self, forKey: .seq))
    case "suggestSessionTitle": self = .suggestSessionTitle(requestId: try str(.requestId), id: try str(.id))
    case "deleteSession": self = .deleteSession(id: try str(.id), requestId: try opt(.requestId))
    case "restoreSession": self = .restoreSession(id: try str(.id))
    case "pinSession": self = .pinSession(id: try str(.id), pinned: try c.decode(Bool.self, forKey: .pinned))
    case "archiveSession": self = .archiveSession(id: try str(.id), archived: try c.decode(Bool.self, forKey: .archived))
    case "setSessionUnread": self = .setSessionUnread(id: try str(.id), unread: try c.decode(Bool.self, forKey: .unread))
    case "markAllRead": self = .markAllRead
    case "connections": self = .connections
    case "localDir": self = .localDir(path: try opt(.path), seq: try int(.seq))
    case "providers": self = .providers
    case "providerAction": self = .providerAction(action: try c.decode(ProviderAction.self, forKey: .action))
    case "providerProbe": self = .providerProbe(id: try str(.id), probe: try c.decode(ProviderProbe.self, forKey: .probe))
    case "usage": self = .usage
    case "searchSessions": self = .searchSessions(query: try str(.query), seq: try c.decode(Int.self, forKey: .seq))
    case "findInSessions": self = .findInSessions(query: try str(.query), seq: try int(.seq), find: try c.decode(SessionFindOptions.self, forKey: .find))
    case "sideChat":
      self = .sideChat(sessionId: try str(.sessionId), requestId: try str(.requestId), op: try c.decode(SideHandoff.self, forKey: .op))
    case "forkSession":
      self = .forkSession(sessionId: try str(.sessionId), turnIndex: try c.decodeIfPresent(Int.self, forKey: .turnIndex),
                          agent: try opt(.agent), branch: try c.decodeIfPresent(Bool.self, forKey: .branch))
    case "detachBranch":
      self = .detachBranch(id: try str(.id), select: try c.decodeIfPresent(Bool.self, forKey: .select))
    case "selectAccount": self = .selectAccount(sessionId: try opt(.sessionId), id: try str(.id))
    case "refreshQuota":
      self = .refreshQuota(agent: try str(.agent), sessionId: try opt(.sessionId), manual: try c.decodeIfPresent(Bool.self, forKey: .manual))
    case "compact": self = .compact(sessionId: try opt(.sessionId))
    case "retry": self = .retry(sessionId: try opt(.sessionId))
    case "takeOverSession": self = .takeOverSession(sessionId: try opt(.sessionId), local: try c.decodeIfPresent(Bool.self, forKey: .local))
    case "dequeue": self = .dequeue(sessionId: try str(.sessionId), id: try str(.id))
    case "sendQueued": self = .sendQueued(sessionId: try str(.sessionId), id: try str(.id))
    case "steerQueued": self = .steerQueued(sessionId: try str(.sessionId), id: try str(.id), clientId: try opt(.clientId))
    case "editQueued":
      self = .editQueued(sessionId: try str(.sessionId), id: try str(.id), text: try str(.text),
                         retainedAttachments: try c.decode([Int].self, forKey: .retainedAttachments),
                         attachments: try c.decode([Draft].self, forKey: .attachments))
    case "categoryOp": self = .categoryOp(op: try CategoryOp(from: decoder), file: try opt(.file))
    case "moveSession": self = .moveSession(id: try str(.id), cwd: try opt(.cwd), category: try opt(.category))
    case "sessionMarkdown":
      self = .sessionMarkdown(id: try str(.id), seq: try int(.seq), format: try c.decodeIfPresent(ExportFormat.self, forKey: .format))
    case "addAccount": self = .addAccount(agent: try str(.agent), via: try c.decode(AddAccountVia.self, forKey: .via), sessionId: try opt(.sessionId))
    case "removeAccount": self = .removeAccount(id: try str(.id), sessionId: try opt(.sessionId))
    case "unlockCredentials": self = .unlockCredentials(agent: try str(.agent), sessionId: try opt(.sessionId))
    case "login": self = .login(sessionId: try opt(.sessionId), methodId: try opt(.methodId))
    case "reconnect": self = .reconnect(sessionId: try opt(.sessionId))
    case "retryTurn": self = .retryTurn(sessionId: try opt(.sessionId))
    case "editTurn": self = .editTurn(requestId: try str(.requestId), edit: try c.decode(EditTurnRequest.self, forKey: .edit))
    case "observeSubagent": self = .observeSubagent(sessionId: try str(.sessionId), subagentId: try str(.subagentId))
    case "unobserveSubagent": self = .unobserveSubagent(sessionId: try str(.sessionId), subagentId: try str(.subagentId))
    case "cancelSubagent": self = .cancelSubagent(sessionId: try str(.sessionId), subagentId: try str(.subagentId))
    case "stopAsyncTask": self = .stopAsyncTask(sessionId: try str(.sessionId), taskId: try str(.taskId))
    case "stopCommand":
      self = .stopCommand(sessionId: try str(.sessionId), toolCallId: try str(.toolCallId), subagentId: try c.decodeIfPresent(String.self, forKey: .subagentId))
    case "goal":
      self = .goal(sessionId: try str(.sessionId), action: try c.decode(GoalAction.self, forKey: .action), objective: try opt(.objective))
    case "searchFiles": self = .searchFiles(query: try str(.query), seq: try int(.seq))
    case "setSetting": self = .setSetting(key: try str(.key), value: try c.decode(JSONValue.self, forKey: .value))
    case "controls": self = .controls(agent: try str(.agent), fresh: try c.decodeIfPresent(Bool.self, forKey: .fresh), cwd: try opt(.cwd))
    case "projectDir": self = .projectDir(sessionId: try str(.sessionId), dir: try str(.dir), seq: try int(.seq))
    case "projectStatus": self = .projectStatus(sessionId: try str(.sessionId), seq: try int(.seq))
    case "projectFile":
      self = .projectFile(sessionId: try str(.sessionId), path: try str(.path), base: try c.decodeIfPresent(ProjectBase.self, forKey: .base),
                          seq: try int(.seq))
    case "sessionChanges": self = .sessionChanges(sessionId: try str(.sessionId), seq: try int(.seq))
    case "diffSource":
      self = .diffSource(sessionId: try str(.sessionId), toolCallId: try str(.toolCallId), nth: try int(.nth),
                         subagentId: try opt(.subagentId), seq: try int(.seq))
    case "imageBlob":
      self = .imageBlob(sessionId: try str(.sessionId), path: try str(.path), seq: try int(.seq),
                        shown: try c.decodeIfPresent(Bool.self, forKey: .shown) ?? false)
    case "stageFile": self = .stageFile(sessionId: try str(.sessionId), path: try str(.path), seq: try int(.seq))
    case "openPlan": self = .openPlan(sessionId: try str(.sessionId), planId: try str(.planId))
    case "terminalOpen":
      self = .terminalOpen(id: try str(.id), cwd: try opt(.cwd), cols: try c.decodeIfPresent(Int.self, forKey: .cols),
                           rows: try c.decodeIfPresent(Int.self, forKey: .rows))
    case "terminalInput":
      self = .terminalInput(id: try str(.id), data: try str(.data), binary: try c.decodeIfPresent(Bool.self, forKey: .binary))
    case "terminalResize": self = .terminalResize(id: try str(.id), cols: try int(.cols), rows: try int(.rows))
    case "terminalAck": self = .terminalAck(id: try str(.id), chars: try int(.chars))
    case "terminalClose": self = .terminalClose(id: try str(.id))
    case "terminalKill": self = .terminalKill(id: try str(.id))
    case let type: self = .unknown(type)
    }
  }

  public func encode(to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: Keys.self)
    try c.encode(type, forKey: .type)
    switch self {
    case let .ready(patches, listPatches, window, textAppends, subagentPatches):
      try c.encodeIfPresent(textAppends, forKey: .textAppends)
      try c.encodeIfPresent(subagentPatches, forKey: .subagentPatches)
      try c.encodeIfPresent(patches, forKey: .patches)
      try c.encodeIfPresent(listPatches, forKey: .listPatches)
      try c.encodeIfPresent(window, forKey: .window)
    case .loadEarlier(let sessionId):
      try c.encode(sessionId, forKey: .sessionId)
    case let .send(sessionId, text, attachments, steer, clientId):
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
      try c.encode(text, forKey: .text)
      try c.encodeIfPresent(attachments, forKey: .attachments)
      try c.encodeIfPresent(steer, forKey: .steer)
      try c.encodeIfPresent(clientId, forKey: .clientId)
    case let .stop(sessionId, clientId):
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
      try c.encodeIfPresent(clientId, forKey: .clientId)
    case .compact(let sessionId), .retry(let sessionId), .reconnect(let sessionId),
         .retryTurn(let sessionId):
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
    case let .takeOverSession(sessionId, local):
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
      try c.encodeIfPresent(local, forKey: .local)
    case let .permission(sessionId, blockId, optionId, clientId):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(blockId, forKey: .blockId)
      try c.encode(optionId, forKey: .optionId)
      try c.encodeIfPresent(clientId, forKey: .clientId)
    case let .answer(sessionId, blockId, answers, images, skip, clientId):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(blockId, forKey: .blockId)
      try c.encode(answers, forKey: .answers)
      try c.encodeIfPresent(images, forKey: .images)
      try c.encodeIfPresent(skip, forKey: .skip)
      try c.encodeIfPresent(clientId, forKey: .clientId)
    case let .buildPlan(sessionId, planId, optionId, model):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(planId, forKey: .planId)
      try c.encodeIfPresent(optionId, forKey: .optionId)
      try c.encodeIfPresent(model, forKey: .model)
    case let .setMode(sessionId, id), let .selectAccount(sessionId, id):
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
      try c.encode(id, forKey: .id)
    case let .setConfig(sessionId, configId, value, also):
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
      try c.encode(configId, forKey: .configId)
      try c.encode(value, forKey: .value)
      try c.encodeIfPresent(also, forKey: .also)
    case .selectSession(let id), .deselectSession(let id), .restoreSession(let id):
      try c.encode(id, forKey: .id)
    case let .deleteSession(id, requestId):
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(requestId, forKey: .requestId)
    case let .suggestSessionTitle(requestId, id):
      try c.encode(requestId, forKey: .requestId)
      try c.encode(id, forKey: .id)
    case let .newSession(agent, category, cwd, chat, settings):
      try c.encodeIfPresent(settings, forKey: .settings)
      try c.encodeIfPresent(agent, forKey: .agent)
      try c.encodeIfPresent(category, forKey: .category)
      try c.encodeIfPresent(cwd, forKey: .cwd)
      try c.encodeIfPresent(chat, forKey: .chat)
    case let .renameSession(id, title, seq):
      try c.encode(id, forKey: .id)
      try c.encode(title, forKey: .title)
      try c.encodeIfPresent(seq, forKey: .seq)
    case let .pinSession(id, pinned):
      try c.encode(id, forKey: .id)
      try c.encode(pinned, forKey: .pinned)
    case let .archiveSession(id, archived):
      try c.encode(id, forKey: .id)
      try c.encode(archived, forKey: .archived)
    case let .setSessionUnread(id, unread):
      try c.encode(id, forKey: .id)
      try c.encode(unread, forKey: .unread)
    case let .searchSessions(query, seq):
      try c.encode(query, forKey: .query)
      try c.encode(seq, forKey: .seq)
    case let .findInSessions(query, seq, find):
      try c.encode(query, forKey: .query)
      try c.encode(seq, forKey: .seq)
      try c.encode(find, forKey: .find)
    case let .sideChat(sessionId, requestId, op):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(requestId, forKey: .requestId)
      try c.encode(op, forKey: .op)
    case let .forkSession(sessionId, turnIndex, agent, branch):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encodeIfPresent(turnIndex, forKey: .turnIndex)
      try c.encodeIfPresent(agent, forKey: .agent)
      try c.encodeIfPresent(branch, forKey: .branch)
    case let .detachBranch(id, select):
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(select, forKey: .select)
    case let .refreshQuota(agent, sessionId, manual):
      try c.encode(agent, forKey: .agent)
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
      try c.encodeIfPresent(manual, forKey: .manual)
    case let .unlockCredentials(agent, sessionId):
      try c.encode(agent, forKey: .agent)
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
    case let .dequeue(sessionId, id), let .sendQueued(sessionId, id):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(id, forKey: .id)
    case let .steerQueued(sessionId, id, clientId):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(clientId, forKey: .clientId)
    case let .editQueued(sessionId, id, text, retainedAttachments, attachments):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(id, forKey: .id)
      try c.encode(text, forKey: .text)
      try c.encode(retainedAttachments, forKey: .retainedAttachments)
      try c.encode(attachments, forKey: .attachments)
    case let .categoryOp(op, file):
      try op.encode(to: encoder)
      try c.encodeIfPresent(file, forKey: .file)
    case let .moveSession(id, cwd, category):
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(cwd, forKey: .cwd)
      try c.encodeIfPresent(category, forKey: .category)
    case let .sessionMarkdown(id, seq, format):
      try c.encode(id, forKey: .id)
      try c.encode(seq, forKey: .seq)
      try c.encodeIfPresent(format, forKey: .format)
    case let .addAccount(agent, via, sessionId):
      try c.encode(agent, forKey: .agent)
      try c.encode(via, forKey: .via)
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
    case let .removeAccount(id, sessionId):
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
    case .terminalClose(let id), .terminalKill(let id):
      try c.encode(id, forKey: .id)
    case let .login(sessionId, methodId):
      try c.encodeIfPresent(sessionId, forKey: .sessionId)
      try c.encodeIfPresent(methodId, forKey: .methodId)
    case let .editTurn(requestId, edit):
      try c.encode(requestId, forKey: .requestId)
      try c.encode(edit, forKey: .edit)
    case let .observeSubagent(sessionId, subagentId), let .unobserveSubagent(sessionId, subagentId),
         let .cancelSubagent(sessionId, subagentId):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(subagentId, forKey: .subagentId)
    case let .stopAsyncTask(sessionId, taskId):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(taskId, forKey: .taskId)
    case let .stopCommand(sessionId, toolCallId, subagentId):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(toolCallId, forKey: .toolCallId)
      try c.encodeIfPresent(subagentId, forKey: .subagentId)
    case let .goal(sessionId, action, objective):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(action, forKey: .action)
      try c.encodeIfPresent(objective, forKey: .objective)
    case let .searchFiles(query, seq):
      try c.encode(query, forKey: .query)
      try c.encode(seq, forKey: .seq)
    case let .setSetting(key, value):
      try c.encode(key, forKey: .key)
      try c.encode(value, forKey: .value)
    case let .controls(agent, fresh, cwd):
      try c.encode(agent, forKey: .agent)
      try c.encodeIfPresent(fresh, forKey: .fresh)
      try c.encodeIfPresent(cwd, forKey: .cwd)
    case let .projectDir(sessionId, dir, seq):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(dir, forKey: .dir)
      try c.encode(seq, forKey: .seq)
    case let .projectStatus(sessionId, seq), let .sessionChanges(sessionId, seq):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(seq, forKey: .seq)
    case let .projectFile(sessionId, path, base, seq):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(path, forKey: .path)
      try c.encodeIfPresent(base, forKey: .base)
      try c.encode(seq, forKey: .seq)
    case let .diffSource(sessionId, toolCallId, nth, subagentId, seq):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(toolCallId, forKey: .toolCallId)
      try c.encode(nth, forKey: .nth)
      try c.encodeIfPresent(subagentId, forKey: .subagentId)
      try c.encode(seq, forKey: .seq)
    case let .imageBlob(sessionId, path, seq, shown):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(path, forKey: .path)
      try c.encode(seq, forKey: .seq)
      if shown { try c.encode(true, forKey: .shown) }
    case let .stageFile(sessionId, path, seq):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(path, forKey: .path)
      try c.encode(seq, forKey: .seq)
    case let .openPlan(sessionId, planId):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(planId, forKey: .planId)
    case let .terminalOpen(id, cwd, cols, rows):
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(cwd, forKey: .cwd)
      try c.encodeIfPresent(cols, forKey: .cols)
      try c.encodeIfPresent(rows, forKey: .rows)
    case let .terminalInput(id, data, binary):
      try c.encode(id, forKey: .id)
      try c.encode(data, forKey: .data)
      try c.encodeIfPresent(binary, forKey: .binary)
    case let .terminalResize(id, cols, rows):
      try c.encode(id, forKey: .id)
      try c.encode(cols, forKey: .cols)
      try c.encode(rows, forKey: .rows)
    case let .terminalAck(id, chars):
      try c.encode(id, forKey: .id)
      try c.encode(chars, forKey: .chars)
    case let .localDir(path, seq):
      try c.encodeIfPresent(path, forKey: .path)
      try c.encode(seq, forKey: .seq)
    case .providerAction(let action):
      try c.encode(action, forKey: .action)
    case let .providerProbe(id, probe):
      try c.encode(id, forKey: .id)
      try c.encode(probe, forKey: .probe)
    case .resync, .resyncSessions, .markAllRead, .connections, .providers, .usage, .unknown:
      break
    }
  }
}

// MARK: - Host → page

/// The pushes the phone renders (HostMsg), each inside a hostMessage envelope. Anything else decodes to `.unknown`
public enum HostMsg: Codable, Hashable, Sendable {
  /// `init`: everything the page needs, the answer to `ready`
  case initState(state: InitState)
  case agents(agents: [AgentInfo])
  case sessions(sessions: [SessionSummary])
  /// The category list changed (here or in another window)
  case categories(categories: SessionCategories)
  /// The view shows no session (a project shell with no project left)
  case noSession
  /// The session this view picked cannot be shown (record gone or unreadable); `reason` is the engine's sentence
  case sessionUnavailable(id: String, reason: String)
  case sideChat(requestId: String, session: SessionView?, patch: SessionPatch?, error: String?)
  /// The whole session view: the first push of a session, a session switch, or the answer to `resync`
  /// `evicted`: views the engine no longer counts as sent (its SentViews budget), whose kept copies the page drops
  case session(session: SessionView, evicted: [String]? = nil)
  /// The changes since the view sent last; only to pages that said `patches` in ready
  case sessionPatch(patch: SessionPatch, evicted: [String]? = nil)
  /// The answer to `loadEarlier`; only to pages that said `window` in ready
  case sessionEarlier(chunk: SessionEarlier)
  /// The session list as runs over the list sent last; only to pages that said `listPatches` in ready
  case sessionsPatch(patch: SessionsPatch)
  case accounts(accounts: [AccountInfo])
  case accountActions(actions: [AccountAction])
  case hidden(hidden: HiddenMap)
  /// The settings view and the resolved locale (a language change swaps both at once)
  case settings(settings: SettingsView, locale: String)
  /// An agent's model controls, answering the settings page's `controls` request; shapes: its remembered per-model ones;
  /// commands: the slash commands its newest session advertised, the new session page's `/` menu before a session runs;
  /// cwd: the request's, echoed (the answer is for a new session in that folder)
  case controls(agent: AgentId, controls: [ConfigControl], shapes: ModelShapes? = nil, commands: [SlashCommand] = [], cwd: String? = nil, modeState: SessionControls? = nil)
  /// The answer to searchSessions with the same seq; a lower seq is stale
  case sessionHits(seq: Int, hits: [SessionHit])
  case sessionMatches(seq: Int, hits: [SessionMatch], filtered: Bool)
  /// One observed subagent's transcript, pushed to the viewer that asked for it; rev grows with every change
  case subagent(sessionId: String, subagentId: String, rev: Int, running: Bool, turns: [Turn], pendingBlobs: Bool? = nil)
  /// Incremental tail update for an observed subagent; only to pages that said `subagentPatches` in ready
  case subagentPatch(patch: SubagentPatch)
  /// The answer to searchFiles with the same seq
  case files(seq: Int, files: [FileHit])
  /// The answer to diffSource: the whole files behind one diff, absent when the session or the diff is gone
  case diffSource(seq: Int, source: FullDiffSource? = nil)
  /// The answer to imageBlob: the session blob name for the image file, absent when unreadable
  case imageBlob(seq: Int, blob: String? = nil)
  /// The answer to stageFile: the staged file's session blob name and size in bytes, or why not
  case stagedFile(seq: Int, blob: String? = nil, size: Int? = nil, error: ProjectError? = nil)
  /// The answer to sessionMarkdown: the session as Markdown, or why it could not be read
  case sessionMarkdown(seq: Int, markdown: String? = nil, error: String? = nil)
  /// The answers to the project reads, each echoing its request's seq. projectStatus: the project folder and the git
  /// marks by relative path, empty outside a work tree
  case projectDir(seq: Int, entries: [ProjectEntry], error: ProjectError? = nil)
  case projectStatus(seq: Int, root: String? = nil, marks: [String: GitMark])
  case projectFile(seq: Int, text: String? = nil, hunks: [ProjectHunk]? = nil, error: ProjectError? = nil)
  /// The files the session's edits left changed, in the order it first edited them
  case sessionChanges(seq: Int, files: [ProjectChange])
  /// A terminal's output as it comes, to every page viewing it
  case terminalOutput(id: String, data: String)
  /// A terminal's state. Answering terminalOpen it carries the size, the title, the output so far (`replay`, shown
  /// instead of what the page had) and the exit if the shell ended; later only what changed. error: the shell could not
  /// start
  case terminalState(id: String, title: String? = nil, cols: Int? = nil, rows: Int? = nil, replay: String? = nil,
                     exit: TerminalExit? = nil, error: String? = nil)
  /// The answer to editTurn with the same requestId; error: why the edit was refused
  case editTurnResult(requestId: String, error: String? = nil)
  /// Only a completed deletion whose engine holds the undo may offer Restore.
  case deleteSessionResult(requestId: String, undo: Bool, error: String? = nil)
  /// The answer to suggestSessionTitle with the same requestId: the title, or why none came
  case suggestSessionTitleResult(requestId: String, title: String? = nil, error: String? = nil)
  /// The appearance axes changed
  case appearance(appearance: Appearance)
  /// The SSH hosts and inbound SSH peers, after `connections` was asked and on every change since
  case connections(connections: [ConnectionView], inbound: [InboundPeer]? = nil)
  /// The answer to localDir: the folder's normalized path, its parent (nil at a root) and the folders in it
  case localDir(seq: Int, path: String, parent: String? = nil, entries: [RemoteDirEntry], error: String? = nil)
  /// The model sources, answering `providers` and every providerAction; error: why that action failed
  case providers(view: ProvidersView, error: String? = nil)
  /// The answer to the providerProbe with the same id
  case providerProbed(id: String, outcome: ProbeOutcome)
  /// Usage statistics across every session, answering `usage`
  case usage(view: UsageView)
  /// A push this build does not mirror; carries the type for diagnostics
  case unknown(String)

  /// The `type` literals this build mirrors
  public static let types = [
    "init", "agents", "sessions", "categories", "noSession", "session", "sessionPatch", "sessionsPatch", "accounts", "accountActions",
    "hidden", "settings", "controls", "sessionHits", "sessionMatches", "subagent", "files", "diffSource", "imageBlob", "stagedFile", "sessionMarkdown",
    "projectDir", "projectStatus", "projectFile", "sessionChanges", "terminalOutput", "terminalState", "editTurnResult",
    "deleteSessionResult", "suggestSessionTitleResult", "appearance", "connections", "localDir", "providers", "providerProbed", "usage", "sessionUnavailable",
    "sessionEarlier", "subagentPatch", "sideChat",
  ]

  /// The wire `type`
  public var type: String {
    switch self {
    case .initState: "init"
    case .agents: "agents"
    case .sessions: "sessions"
    case .categories: "categories"
    case .noSession: "noSession"
    case .sideChat: "sideChat"
    case .sessionUnavailable: "sessionUnavailable"
    case .session: "session"
    case .sessionPatch: "sessionPatch"
    case .sessionEarlier: "sessionEarlier"
    case .sessionsPatch: "sessionsPatch"
    case .accounts: "accounts"
    case .accountActions: "accountActions"
    case .hidden: "hidden"
    case .settings: "settings"
    case .controls: "controls"
    case .sessionHits: "sessionHits"
    case .sessionMatches: "sessionMatches"
    case .subagent: "subagent"
    case .subagentPatch: "subagentPatch"
    case .files: "files"
    case .diffSource: "diffSource"
    case .imageBlob: "imageBlob"
    case .stagedFile: "stagedFile"
    case .sessionMarkdown: "sessionMarkdown"
    case .projectDir: "projectDir"
    case .projectStatus: "projectStatus"
    case .projectFile: "projectFile"
    case .sessionChanges: "sessionChanges"
    case .terminalOutput: "terminalOutput"
    case .terminalState: "terminalState"
    case .editTurnResult: "editTurnResult"
    case .deleteSessionResult: "deleteSessionResult"
    case .suggestSessionTitleResult: "suggestSessionTitleResult"
    case .appearance: "appearance"
    case .connections: "connections"
    case .localDir: "localDir"
    case .providers: "providers"
    case .providerProbed: "providerProbed"
    case .usage: "usage"
    case .unknown(let t): t
    }
  }

  private enum Keys: String, CodingKey {
    case type, state, agents, sessions, categories, session, patch, accounts, actions, hidden, settings, locale, agent
    case controls, shapes, commands, cwd, modeState, seq, hits, filtered
    case sessionId, subagentId, rev, running, turns, files, source, blob, size, markdown, error, entries, root, marks, text
    case hunks, id, data, title, cols, rows, replay, exit, requestId, undo, appearance, connections, path, parent, view, outcome
    case reason, chunk, evicted, inbound, pendingBlobs
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: Keys.self)
    func str(_ k: Keys) throws -> String { try c.decode(String.self, forKey: k) }
    func opt(_ k: Keys) throws -> String? { try c.decodeIfPresent(String.self, forKey: k) }
    func int(_ k: Keys) throws -> Int { try c.decode(Int.self, forKey: k) }
    switch try c.decode(String.self, forKey: .type) {
    case "init": self = .initState(state: try c.decode(InitState.self, forKey: .state))
    case "agents": self = .agents(agents: try c.decode([AgentInfo].self, forKey: .agents))
    case "sessions": self = .sessions(sessions: try c.decode([SessionSummary].self, forKey: .sessions))
    case "categories": self = .categories(categories: try c.decode(SessionCategories.self, forKey: .categories))
    case "noSession": self = .noSession
    case "sideChat":
      self = .sideChat(requestId: try str(.requestId), session: try c.decodeIfPresent(SessionView.self, forKey: .session),
                       patch: try c.decodeIfPresent(SessionPatch.self, forKey: .patch), error: try opt(.error))
    case "sessionUnavailable": self = .sessionUnavailable(id: try str(.id), reason: try str(.reason))
    case "session":
      self = .session(session: try c.decode(SessionView.self, forKey: .session), evicted: try c.decodeIfPresent([String].self, forKey: .evicted))
    case "sessionPatch":
      self = .sessionPatch(patch: try c.decode(SessionPatch.self, forKey: .patch), evicted: try c.decodeIfPresent([String].self, forKey: .evicted))
    case "sessionEarlier": self = .sessionEarlier(chunk: try c.decode(SessionEarlier.self, forKey: .chunk))
    case "sessionsPatch": self = .sessionsPatch(patch: try c.decode(SessionsPatch.self, forKey: .patch))
    case "accounts": self = .accounts(accounts: try c.decode([AccountInfo].self, forKey: .accounts))
    case "accountActions": self = .accountActions(actions: try c.decode([AccountAction].self, forKey: .actions))
    case "hidden": self = .hidden(hidden: try c.decode(HiddenMap.self, forKey: .hidden))
    case "settings":
      self = .settings(settings: try c.decode(SettingsView.self, forKey: .settings), locale: try c.decode(String.self, forKey: .locale))
    case "controls":
      self = .controls(agent: try c.decode(String.self, forKey: .agent), controls: try c.decode([ConfigControl].self, forKey: .controls),
                       shapes: try c.decodeIfPresent(ModelShapes.self, forKey: .shapes),
                       commands: try c.decodeIfPresent([SlashCommand].self, forKey: .commands) ?? [], cwd: try opt(.cwd),
                       modeState: try c.decodeIfPresent(SessionControls.self, forKey: .modeState))
    case "sessionHits": self = .sessionHits(seq: try c.decode(Int.self, forKey: .seq), hits: try c.decode([SessionHit].self, forKey: .hits))
    case "sessionMatches":
      self = .sessionMatches(seq: try c.decode(Int.self, forKey: .seq), hits: try c.decode([SessionMatch].self, forKey: .hits),
                             filtered: try c.decode(Bool.self, forKey: .filtered))
    case "subagent":
      self = .subagent(sessionId: try str(.sessionId), subagentId: try str(.subagentId), rev: try int(.rev),
                       running: try c.decode(Bool.self, forKey: .running), turns: try c.decode([Turn].self, forKey: .turns),
                       pendingBlobs: try c.decodeIfPresent(Bool.self, forKey: .pendingBlobs))
    case "subagentPatch":
      self = .subagentPatch(patch: try c.decode(SubagentPatch.self, forKey: .patch))
    case "files": self = .files(seq: try int(.seq), files: try c.decode([FileHit].self, forKey: .files))
    case "diffSource": self = .diffSource(seq: try int(.seq), source: try c.decodeIfPresent(FullDiffSource.self, forKey: .source))
    case "imageBlob": self = .imageBlob(seq: try int(.seq), blob: try opt(.blob))
    case "stagedFile":
      self = .stagedFile(seq: try int(.seq), blob: try opt(.blob), size: try c.decodeIfPresent(Int.self, forKey: .size),
                         error: try c.decodeIfPresent(ProjectError.self, forKey: .error))
    case "sessionMarkdown": self = .sessionMarkdown(seq: try int(.seq), markdown: try opt(.markdown), error: try opt(.error))
    case "projectDir":
      self = .projectDir(seq: try int(.seq), entries: try c.decode([ProjectEntry].self, forKey: .entries),
                         error: try c.decodeIfPresent(ProjectError.self, forKey: .error))
    case "projectStatus":
      self = .projectStatus(seq: try int(.seq), root: try opt(.root), marks: try c.decode([String: GitMark].self, forKey: .marks))
    case "projectFile":
      self = .projectFile(seq: try int(.seq), text: try opt(.text), hunks: try c.decodeIfPresent([ProjectHunk].self, forKey: .hunks),
                          error: try c.decodeIfPresent(ProjectError.self, forKey: .error))
    case "sessionChanges": self = .sessionChanges(seq: try int(.seq), files: try c.decode([ProjectChange].self, forKey: .files))
    case "terminalOutput": self = .terminalOutput(id: try str(.id), data: try str(.data))
    case "terminalState":
      self = .terminalState(id: try str(.id), title: try opt(.title), cols: try c.decodeIfPresent(Int.self, forKey: .cols),
                            rows: try c.decodeIfPresent(Int.self, forKey: .rows), replay: try opt(.replay),
                            exit: try c.decodeIfPresent(TerminalExit.self, forKey: .exit), error: try opt(.error))
    case "editTurnResult": self = .editTurnResult(requestId: try str(.requestId), error: try opt(.error))
    case "deleteSessionResult": self = .deleteSessionResult(requestId: try str(.requestId), undo: try c.decode(Bool.self, forKey: .undo), error: try opt(.error))
    case "suggestSessionTitleResult": self = .suggestSessionTitleResult(requestId: try str(.requestId), title: try opt(.title), error: try opt(.error))
    case "appearance": self = .appearance(appearance: try c.decode(Appearance.self, forKey: .appearance))
    case "connections":
      self = .connections(connections: try c.decode([ConnectionView].self, forKey: .connections),
                          inbound: try c.decodeIfPresent([InboundPeer].self, forKey: .inbound))
    case "localDir":
      self = .localDir(seq: try int(.seq), path: try str(.path), parent: try opt(.parent),
                       entries: try c.decode([RemoteDirEntry].self, forKey: .entries), error: try opt(.error))
    case "providers": self = .providers(view: try c.decode(ProvidersView.self, forKey: .view), error: try opt(.error))
    case "providerProbed": self = .providerProbed(id: try str(.id), outcome: try c.decode(ProbeOutcome.self, forKey: .outcome))
    case "usage": self = .usage(view: try c.decode(UsageView.self, forKey: .view))
    case let type: self = .unknown(type)
    }
  }

  public func encode(to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: Keys.self)
    try c.encode(type, forKey: .type)
    switch self {
    case .initState(let state): try c.encode(state, forKey: .state)
    case .agents(let agents): try c.encode(agents, forKey: .agents)
    case .sessions(let sessions): try c.encode(sessions, forKey: .sessions)
    case .categories(let categories): try c.encode(categories, forKey: .categories)
    case .session(let session, let evicted):
      try c.encode(session, forKey: .session)
      try c.encodeIfPresent(evicted, forKey: .evicted)
    case .sessionPatch(let patch, let evicted):
      try c.encode(patch, forKey: .patch)
      try c.encodeIfPresent(evicted, forKey: .evicted)
    case .sessionEarlier(let chunk): try c.encode(chunk, forKey: .chunk)
    case .sessionsPatch(let patch): try c.encode(patch, forKey: .patch)
    case .accounts(let accounts): try c.encode(accounts, forKey: .accounts)
    case .accountActions(let actions): try c.encode(actions, forKey: .actions)
    case .hidden(let hidden): try c.encode(hidden, forKey: .hidden)
    case let .settings(settings, locale):
      try c.encode(settings, forKey: .settings)
      try c.encode(locale, forKey: .locale)
    case let .controls(agent, controls, shapes, commands, cwd, modeState):
      try c.encodeIfPresent(modeState, forKey: .modeState)
      try c.encode(agent, forKey: .agent)
      try c.encode(controls, forKey: .controls)
      try c.encodeIfPresent(shapes, forKey: .shapes)
      if !commands.isEmpty { try c.encode(commands, forKey: .commands) }
      try c.encodeIfPresent(cwd, forKey: .cwd)
    case let .sessionHits(seq, hits):
      try c.encode(seq, forKey: .seq)
      try c.encode(hits, forKey: .hits)
    case let .sessionMatches(seq, hits, filtered):
      try c.encode(seq, forKey: .seq)
      try c.encode(hits, forKey: .hits)
      try c.encode(filtered, forKey: .filtered)
    case let .subagent(sessionId, subagentId, rev, running, turns, pendingBlobs):
      try c.encode(sessionId, forKey: .sessionId)
      try c.encode(subagentId, forKey: .subagentId)
      try c.encode(rev, forKey: .rev)
      try c.encode(running, forKey: .running)
      try c.encode(turns, forKey: .turns)
      try c.encodeIfPresent(pendingBlobs, forKey: .pendingBlobs)
    case .subagentPatch(let patch):
      try c.encode(patch, forKey: .patch)
    case let .files(seq, files):
      try c.encode(seq, forKey: .seq)
      try c.encode(files, forKey: .files)
    case let .diffSource(seq, source):
      try c.encode(seq, forKey: .seq)
      try c.encodeIfPresent(source, forKey: .source)
    case let .imageBlob(seq, blob):
      try c.encode(seq, forKey: .seq)
      try c.encodeIfPresent(blob, forKey: .blob)
    case let .stagedFile(seq, blob, size, error):
      try c.encode(seq, forKey: .seq)
      try c.encodeIfPresent(blob, forKey: .blob)
      try c.encodeIfPresent(size, forKey: .size)
      try c.encodeIfPresent(error, forKey: .error)
    case let .sessionMarkdown(seq, markdown, error):
      try c.encode(seq, forKey: .seq)
      try c.encodeIfPresent(markdown, forKey: .markdown)
      try c.encodeIfPresent(error, forKey: .error)
    case let .projectDir(seq, entries, error):
      try c.encode(seq, forKey: .seq)
      try c.encode(entries, forKey: .entries)
      try c.encodeIfPresent(error, forKey: .error)
    case let .projectStatus(seq, root, marks):
      try c.encode(seq, forKey: .seq)
      try c.encodeIfPresent(root, forKey: .root)
      try c.encode(marks, forKey: .marks)
    case let .projectFile(seq, text, hunks, error):
      try c.encode(seq, forKey: .seq)
      try c.encodeIfPresent(text, forKey: .text)
      try c.encodeIfPresent(hunks, forKey: .hunks)
      try c.encodeIfPresent(error, forKey: .error)
    case let .sessionChanges(seq, files):
      try c.encode(seq, forKey: .seq)
      try c.encode(files, forKey: .files)
    case let .terminalOutput(id, data):
      try c.encode(id, forKey: .id)
      try c.encode(data, forKey: .data)
    case let .terminalState(id, title, cols, rows, replay, exit, error):
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(title, forKey: .title)
      try c.encodeIfPresent(cols, forKey: .cols)
      try c.encodeIfPresent(rows, forKey: .rows)
      try c.encodeIfPresent(replay, forKey: .replay)
      try c.encodeIfPresent(exit, forKey: .exit)
      try c.encodeIfPresent(error, forKey: .error)
    case let .editTurnResult(requestId, error):
      try c.encode(requestId, forKey: .requestId)
      try c.encodeIfPresent(error, forKey: .error)
    case let .deleteSessionResult(requestId, undo, error):
      try c.encode(requestId, forKey: .requestId)
      try c.encode(undo, forKey: .undo)
      try c.encodeIfPresent(error, forKey: .error)
    case let .suggestSessionTitleResult(requestId, title, error):
      try c.encode(requestId, forKey: .requestId)
      try c.encodeIfPresent(title, forKey: .title)
      try c.encodeIfPresent(error, forKey: .error)
    case .appearance(let appearance):
      try c.encode(appearance, forKey: .appearance)
    case let .connections(connections, inbound):
      try c.encode(connections, forKey: .connections)
      try c.encodeIfPresent(inbound, forKey: .inbound)
    case let .localDir(seq, path, parent, entries, error):
      try c.encode(seq, forKey: .seq)
      try c.encode(path, forKey: .path)
      try c.encodeIfPresent(parent, forKey: .parent)
      try c.encode(entries, forKey: .entries)
      try c.encodeIfPresent(error, forKey: .error)
    case let .providers(view, error):
      try c.encode(view, forKey: .view)
      try c.encodeIfPresent(error, forKey: .error)
    case let .providerProbed(id, outcome):
      try c.encode(id, forKey: .id)
      try c.encode(outcome, forKey: .outcome)
    case .usage(let view):
      try c.encode(view, forKey: .view)
    case let .sideChat(requestId, session, patch, error):
      try c.encode(requestId, forKey: .requestId)
      try c.encodeIfPresent(session, forKey: .session)
      try c.encodeIfPresent(patch, forKey: .patch)
      try c.encodeIfPresent(error, forKey: .error)
    case let .sessionUnavailable(id, reason):
      try c.encode(id, forKey: .id)
      try c.encode(reason, forKey: .reason)
    case .noSession, .unknown:
      break
    }
  }
}
