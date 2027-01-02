import Foundation

// MARK: - Payload types

/// The changes since the session view the page was sent last (sessionPatch.ts): keep `turns[0..<keep]` of the view at
/// rev `base` and append `turns`; with `keepBlocks`, `turns[0]` is the head of turn `keep` (its blocks empty) and that
/// turn's blocks are the base turn's first `keepBlocks` followed by `blocks`. `view` is the whole view but its turns.
/// When the page does not hold the view at `base`, it answers with `resync`
public struct SessionPatch: Codable, Hashable, Sendable {
  public var id: String
  public var base: Int
  public var view: SessionView
  public var keep: Int
  public var turns: [Turn]
  public var keepBlocks: Int?
  public var blocks: [AgentBlock]?

  public var textAppend: String?
  public var textStreaming: TextStreamingDelta?
  public var textEndedAt: Int?

  public init(id: String, base: Int, view: SessionView, keep: Int, turns: [Turn], keepBlocks: Int? = nil,
              blocks: [AgentBlock]? = nil, textAppend: String? = nil, textStreaming: TextStreamingDelta? = nil,
              textEndedAt: Int? = nil) {
    self.textAppend = textAppend; self.textStreaming = textStreaming; self.textEndedAt = textEndedAt
    self.id = id; self.base = base; self.view = view; self.keep = keep; self.turns = turns
    self.keepBlocks = keepBlocks; self.blocks = blocks
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    // The shared patch contract distinguishes an omitted delta from an invalid value, including JSON null.
    func optional<T: Decodable>(_ type: T.Type, _ key: CodingKeys) throws -> T? {
      if !c.contains(key) { return nil }
      return try c.decode(type, forKey: key)
    }
    self.init(id: try c.decode(String.self, forKey: .id), base: try c.decode(Int.self, forKey: .base),
              view: try c.decode(SessionView.self, forKey: .view), keep: try c.decode(Int.self, forKey: .keep),
              turns: try c.decode([Turn].self, forKey: .turns), keepBlocks: try optional(Int.self, .keepBlocks),
              blocks: try c.decodeIfPresent([AgentBlock].self, forKey: .blocks), textAppend: try optional(String.self, .textAppend),
              textStreaming: try optional(TextStreamingDelta.self, .textStreaming), textEndedAt: try optional(Int.self, .textEndedAt))
  }
}

/// The changes since the observed subagent transcript sent last (`sessionPatch.ts` `SubagentPatch`).
/// Shares the turn/block/text-delta rules with `SessionPatch`; when `base` does not match, re-send `observeSubagent`.
public struct SubagentPatch: Codable, Hashable, Sendable {
  public var sessionId: String
  public var subagentId: String
  public var base: Int
  public var rev: Int
  public var running: Bool
  public var keep: Int
  public var turns: [Turn]
  public var keepBlocks: Int?
  public var blocks: [AgentBlock]?
  public var textAppend: String?
  public var textStreaming: TextStreamingDelta?
  public var textEndedAt: Int?

  public init(sessionId: String, subagentId: String, base: Int, rev: Int, running: Bool, keep: Int, turns: [Turn],
              keepBlocks: Int? = nil, blocks: [AgentBlock]? = nil, textAppend: String? = nil,
              textStreaming: TextStreamingDelta? = nil, textEndedAt: Int? = nil) {
    self.sessionId = sessionId; self.subagentId = subagentId; self.base = base; self.rev = rev; self.running = running
    self.keep = keep; self.turns = turns; self.keepBlocks = keepBlocks; self.blocks = blocks
    self.textAppend = textAppend; self.textStreaming = textStreaming; self.textEndedAt = textEndedAt
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    func optional<T: Decodable>(_ type: T.Type, _ key: CodingKeys) throws -> T? {
      if !c.contains(key) { return nil }
      return try c.decode(type, forKey: key)
    }
    self.init(sessionId: try c.decode(String.self, forKey: .sessionId), subagentId: try c.decode(String.self, forKey: .subagentId),
              base: try c.decode(Int.self, forKey: .base), rev: try c.decode(Int.self, forKey: .rev),
              running: try c.decode(Bool.self, forKey: .running), keep: try c.decode(Int.self, forKey: .keep),
              turns: try c.decode([Turn].self, forKey: .turns), keepBlocks: try optional(Int.self, .keepBlocks),
              blocks: try c.decodeIfPresent([AgentBlock].self, forKey: .blocks), textAppend: try optional(String.self, .textAppend),
              textStreaming: try optional(TextStreamingDelta.self, .textStreaming), textEndedAt: try optional(Int.self, .textEndedAt))
  }
}

/// Agent → option id → the option values hidden from its pickers (settings.ts HiddenMap)
public typealias HiddenMap = [AgentId: [String: [String]]]

/// A model option id → the dependent controls (effort, Fast …) that model came with (modelShapes.ts)
public typealias ModelShapes = [String: [ConfigControl]]

/// The appearance axes (appearance.ts Appearance): axis → value, every value a string (`density: "airy"`,
/// `motion: "none"`). Kept as a map so an axis added on the desktop never fails the decode
public typealias Appearance = [String: String]

/// One answer per question id: an option id or free text, or the option ids of a multi-select
public typealias QuestionAnswers = [String: QuestionAnswer]

/// The sideChat operation a standalone branch sends to its parent.
public struct SideHandoff: Codable, Hashable, Sendable {
  public var action: String
  public var id: String
  public var turnIndex: Int
  public var text: String

  public init(id: String, turnIndex: Int, text: String) {
    action = "handoff"; self.id = id; self.turnIndex = turnIndex; self.text = text
  }
}

/// Where a shared text came from (another tool's selection, a picked web page)
public struct TextContext: Codable, Hashable, Sendable {
  public var sourceId: String
  public var sourceName: String
  public var uri: String?
  public var comment: String?

  public init(sourceId: String, sourceName: String, uri: String? = nil, comment: String? = nil) {
    self.sourceId = sourceId; self.sourceName = sourceName; self.uri = uri; self.comment = comment
  }
}

/// What the composer attaches to a prompt before the engine has seen it (transcript.ts Draft): images and dropped text
/// carry their payload, a file its URI and, for bytes only the client holds, `data` as base64 that the engine stages
public enum Draft: Codable, Hashable, Sendable {
  /// data: base64 bytes
  case image(mimeType: String, data: String, name: String? = nil)
  case text(name: String, text: String, context: TextContext? = nil)
  /// data: base64 bytes of a file only the client holds; the engine stages it and links the staged path
  case file(uri: String, name: String, data: String? = nil)
  /// Lines are 1-based and inclusive
  case selection(uri: String, name: String, startLine: Int, endLine: Int, text: String)
  case quote(text: String, comment: String? = nil)
  /// A kind this build does not know (decoding only)
  case unknown(String)

  /// The `kind` literals this build mirrors
  public static let kinds = ["image", "text", "file", "selection", "quote"]

  private enum Keys: String, CodingKey { case kind, mimeType, data, name, text, context, uri, startLine, endLine, comment }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: Keys.self)
    switch try c.decode(String.self, forKey: .kind) {
    case "image":
      self = .image(mimeType: try c.decode(String.self, forKey: .mimeType), data: try c.decode(String.self, forKey: .data),
                    name: try c.decodeIfPresent(String.self, forKey: .name))
    case "text":
      self = .text(name: try c.decode(String.self, forKey: .name), text: try c.decode(String.self, forKey: .text),
                   context: try c.decodeIfPresent(TextContext.self, forKey: .context))
    case "file":
      self = .file(uri: try c.decode(String.self, forKey: .uri), name: try c.decode(String.self, forKey: .name),
                   data: try c.decodeIfPresent(String.self, forKey: .data))
    case "selection":
      self = .selection(uri: try c.decode(String.self, forKey: .uri), name: try c.decode(String.self, forKey: .name),
                        startLine: try c.decode(Int.self, forKey: .startLine), endLine: try c.decode(Int.self, forKey: .endLine),
                        text: try c.decode(String.self, forKey: .text))
    case "quote":
      self = .quote(text: try c.decode(String.self, forKey: .text), comment: try c.decodeIfPresent(String.self, forKey: .comment))
    case let kind: self = .unknown(kind)
    }
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: Keys.self)
    switch self {
    case let .image(mimeType, data, name):
      try c.encode("image", forKey: .kind)
      try c.encode(mimeType, forKey: .mimeType)
      try c.encode(data, forKey: .data)
      try c.encodeIfPresent(name, forKey: .name)
    case let .text(name, text, context):
      try c.encode("text", forKey: .kind)
      try c.encode(name, forKey: .name)
      try c.encode(text, forKey: .text)
      try c.encodeIfPresent(context, forKey: .context)
    case let .file(uri, name, data):
      try c.encode("file", forKey: .kind)
      try c.encode(uri, forKey: .uri)
      try c.encode(name, forKey: .name)
      try c.encodeIfPresent(data, forKey: .data)
    case let .selection(uri, name, startLine, endLine, text):
      try c.encode("selection", forKey: .kind)
      try c.encode(uri, forKey: .uri)
      try c.encode(name, forKey: .name)
      try c.encode(startLine, forKey: .startLine)
      try c.encode(endLine, forKey: .endLine)
      try c.encode(text, forKey: .text)
    case let .quote(text, comment):
      try c.encode("quote", forKey: .kind)
      try c.encode(text, forKey: .text)
      try c.encodeIfPresent(comment, forKey: .comment)
    case .unknown(let kind):
      try c.encode(kind, forKey: .kind)
    }
  }
}

/// The model a plan is built with (buildPlan `model`): a model control's id and the option picked
public struct ModelPick: Codable, Hashable, Sendable {
  public var configId: String
  public var value: String

  public init(configId: String, value: String) { self.configId = configId; self.value = value }
}

/// A user-made group of sessions inside one project
public struct SessionCategory: Codable, Hashable, Sendable, Identifiable {
  public var id: String
  public var name: String
  public var cwd: String
  public var collapsed: Bool?
}

/// A user-made top-level section of a project shell's list, holding whole projects
public struct SessionSection: Codable, Hashable, Sendable, Identifiable {
  public var id: String
  public var name: String
  /// Project folders in list order
  public var projects: [String]
  public var collapsed: Bool?

  public init(id: String, name: String, projects: [String] = [], collapsed: Bool? = nil) {
    self.id = id
    self.name = name
    self.projects = projects
    self.collapsed = collapsed
  }
}

/// A project's own name and its folders besides the primary one (transcript.ts ProjectMeta)
public struct ProjectMeta: Codable, Hashable, Sendable {
  public var name: String?
  public var extra: [String]?

  public init(name: String? = nil, extra: [String]? = nil) {
    self.name = name
    self.extra = extra
  }
}

/// Every category in list order plus the project list's own state; shared by every window on the machine
public struct SessionCategories: Codable, Hashable, Sendable {
  public var categories: [SessionCategory]
  public var collapsedProjects: [String]
  /// Project folders in the order a project shell lists them; absent until a project shell first connects
  public var projects: [String]?
  /// Folders taken off a project shell's list (their sessions stay)
  public var removedProjects: [String]?
  public var sections: [SessionSection]?
  /// What a project holds beyond its primary folder: custom name and further folders
  public var projectMeta: [String: ProjectMeta]?

  public init(categories: [SessionCategory] = [], collapsedProjects: [String] = [], projects: [String]? = nil,
              removedProjects: [String]? = nil, sections: [SessionSection]? = nil, projectMeta: [String: ProjectMeta]? = nil) {
    self.categories = categories
    self.collapsedProjects = collapsedProjects
    self.projects = projects
    self.removedProjects = removedProjects
    self.sections = sections
    self.projectMeta = projectMeta
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    categories = try c.decode(.categories, or: [])
    collapsedProjects = try c.decode(.collapsedProjects, or: [])
    projects = try c.decodeIfPresent([String].self, forKey: .projects)
    removedProjects = try c.decodeIfPresent([String].self, forKey: .removedProjects)
    sections = try c.decodeIfPresent([SessionSection].self, forKey: .sections)
    projectMeta = try c.decodeIfPresent([String: ProjectMeta].self, forKey: .projectMeta)
  }
}

/// How an account action comes in (AccountActionVia): import the CLI's own login, log in a new one in a terminal,
/// `auto` (import if not yet, else log in), unlock the credential store, or store a pasted API key
public enum AccountActionVia: String, TolerantEnum {
  case `import`, login, auto, unlock, key, unknown
  public static var unknownCase: Self { .unknown }
}

public enum AccountActionStatus: String, TolerantEnum {
  case pending, success, missing, cancelled, error, unknown
  public static var unknownCase: Self { .unknown }
}

/// An account import / login / unlock the engine runs, kept engine-side so every page shows the same progress
public struct AccountAction: Codable, Hashable, Sendable {
  public var agent: AgentId
  public var via: AccountActionVia
  public var status: AccountActionStatus
  public var error: String?
}

public struct SearchLocation: Codable, Hashable, Sendable {
  public var turn: Int
  public var text: String
  public var source: String
}

/// A session whose saved conversation holds every term of a history search, with the text around the first match
public struct SessionHit: Codable, Hashable, Sendable, Identifiable {
  public var id: String
  public var snippet: String
  public var location: SearchLocation?
  public var summary: SessionSummary?
}

/// Optional filters for a saved conversation search. Send the original case and pattern to the engine.
public struct SessionFindOptions: Codable, Hashable, Sendable {
  public enum Source: String, Codable, Sendable, CaseIterable { case user, reply, tool }

  public var session: String?
  public var folders: [String]?
  public var agent: AgentId?
  public var source: Source?
  public var matchCase: Bool?
  public var wholeWord: Bool?
  public var regex: Bool?

  public init() {}
}

/// The engine resolves regexes to literal text for the row to highlight.
public struct SessionMatch: Codable, Hashable, Sendable, Identifiable {
  public var id: String
  public var snippet: String
  public var location: SearchLocation?
  public var summary: SessionSummary?
  public var matched: String?
  public var scattered: Bool?
}

/// How an account comes in (AddAccountVia): import the CLI's own login, log in a new one in a terminal on the engine's
/// machine, or `auto` (import if not yet imported, else log in)
public enum AddAccountVia: String, TolerantEnum, CaseIterable {
  case `import`, login, auto, unknown
  public static var unknownCase: Self { .unknown }
}

/// An export's format (ExportFormat): the Markdown for reading, the record as JSON, or plain text holding only what was
/// said (prompts and replies)
public enum ExportFormat: String, TolerantEnum, CaseIterable {
  case markdown, json, text, unknown
  public static var unknownCase: Self { .unknown }
}

/// One edit of the category list, applied by the engine to what is on disk so concurrent windows compose (transcript.ts
/// CategoryOp), as the subset the phone sends: the project list's and sections' ops
public enum CategoryOp: Codable, Hashable, Sendable {
  /// Register a folder at the end of the project list (undoing a removal)
  case addProject(cwd: String)
  /// Take a folder off the list; its sessions stay
  case removeProject(cwd: String)
  /// Edit a project's custom name, primary folder and further folders
  case editProject(cwd: String, primary: String, name: String? = nil, extra: [String])
  /// Move a folder before `before`, or to the end
  case reorderProject(cwd: String, before: String? = nil)
  case collapseProject(cwd: String, collapsed: Bool)
  /// Create a top-level section, optionally filing `project` into it in the same edit
  case createSection(id: String, name: String, project: String? = nil)
  case renameSection(id: String, name: String)
  case deleteSection(id: String)
  case collapseSection(id: String, collapsed: Bool)
  /// Move section `id` before `before`, or to the end
  case reorderSection(id: String, before: String? = nil)
  /// File a folder into a section before `before` (at its end without one), or take it out (`section` nil)
  case setProjectSection(cwd: String, section: String? = nil, before: String? = nil)
  /// An op this build does not know (decoding only)
  case unknown(String)

  /// The `op` literals this build mirrors
  public static let ops = [
    "addProject", "removeProject", "editProject", "reorderProject", "collapseProject",
    "createSection", "renameSection", "deleteSection", "collapseSection", "reorderSection", "setProjectSection",
  ]

  /// The wire `op`
  public var op: String {
    switch self {
    case .addProject: "addProject"
    case .removeProject: "removeProject"
    case .editProject: "editProject"
    case .reorderProject: "reorderProject"
    case .collapseProject: "collapseProject"
    case .createSection: "createSection"
    case .renameSection: "renameSection"
    case .deleteSection: "deleteSection"
    case .collapseSection: "collapseSection"
    case .reorderSection: "reorderSection"
    case .setProjectSection: "setProjectSection"
    case .unknown(let op): op
    }
  }

  private enum Keys: String, CodingKey { case op, id, name, project, cwd, primary, extra, before, collapsed, section }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: Keys.self)
    func cwd() throws -> String { try c.decode(String.self, forKey: .cwd) }
    func id() throws -> String { try c.decode(String.self, forKey: .id) }
    switch try c.decode(String.self, forKey: .op) {
    case "addProject": self = .addProject(cwd: try cwd())
    case "removeProject": self = .removeProject(cwd: try cwd())
    case "editProject":
      self = .editProject(cwd: try cwd(), primary: try c.decode(String.self, forKey: .primary),
                          name: try c.decodeIfPresent(String.self, forKey: .name),
                          extra: try c.decode([String].self, forKey: .extra))
    case "reorderProject": self = .reorderProject(cwd: try cwd(), before: try c.decodeIfPresent(String.self, forKey: .before))
    case "collapseProject": self = .collapseProject(cwd: try cwd(), collapsed: try c.decode(Bool.self, forKey: .collapsed))
    case "createSection":
      self = .createSection(id: try id(), name: try c.decode(String.self, forKey: .name),
                            project: try c.decodeIfPresent(String.self, forKey: .project))
    case "renameSection": self = .renameSection(id: try id(), name: try c.decode(String.self, forKey: .name))
    case "deleteSection": self = .deleteSection(id: try id())
    case "collapseSection": self = .collapseSection(id: try id(), collapsed: try c.decode(Bool.self, forKey: .collapsed))
    case "reorderSection": self = .reorderSection(id: try id(), before: try c.decodeIfPresent(String.self, forKey: .before))
    case "setProjectSection":
      self = .setProjectSection(cwd: try cwd(), section: try c.decodeIfPresent(String.self, forKey: .section),
                                before: try c.decodeIfPresent(String.self, forKey: .before))
    case let op: self = .unknown(op)
    }
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: Keys.self)
    try c.encode(op, forKey: .op)
    switch self {
    case .addProject(let cwd), .removeProject(let cwd):
      try c.encode(cwd, forKey: .cwd)
    case let .editProject(cwd, primary, name, extra):
      try c.encode(cwd, forKey: .cwd)
      try c.encode(primary, forKey: .primary)
      try c.encodeIfPresent(name, forKey: .name)
      try c.encode(extra, forKey: .extra)
    case let .reorderProject(cwd, before):
      try c.encode(cwd, forKey: .cwd)
      try c.encodeIfPresent(before, forKey: .before)
    case let .collapseProject(cwd, collapsed):
      try c.encode(cwd, forKey: .cwd)
      try c.encode(collapsed, forKey: .collapsed)
    case let .createSection(id, name, project):
      try c.encode(id, forKey: .id)
      try c.encode(name, forKey: .name)
      try c.encodeIfPresent(project, forKey: .project)
    case let .renameSection(id, name):
      try c.encode(id, forKey: .id)
      try c.encode(name, forKey: .name)
    case .deleteSection(let id):
      try c.encode(id, forKey: .id)
    case let .collapseSection(id, collapsed):
      try c.encode(id, forKey: .id)
      try c.encode(collapsed, forKey: .collapsed)
    case let .reorderSection(id, before):
      try c.encode(id, forKey: .id)
      try c.encodeIfPresent(before, forKey: .before)
    case let .setProjectSection(cwd, section, before):
      try c.encode(cwd, forKey: .cwd)
      try c.encodeIfPresent(section, forKey: .section)
      try c.encodeIfPresent(before, forKey: .before)
    case .unknown:
      break
    }
  }
}

/// A rewrite of a sent prompt (WebviewMsg editTurn): the user turn at `turnIndex` and everything after it give way to
/// `text` with the kept attachments (by index) and new drafts, sent with `settings`. turnCount, originalText and turnId
/// are the view the page edited; the engine refuses the edit as stale once they no longer match. intent `continue`: keep
/// the native session (which still holds the original) instead of rebuilding the context
public struct EditTurnRequest: Codable, Hashable, Sendable {
  public enum Intent: String, TolerantEnum, CaseIterable {
    case replace, `continue`, unknown
    public static var unknownCase: Self { .unknown }
  }
  public var sessionId: String
  public var turnIndex: Int
  public var turnCount: Int
  public var originalText: String
  public var turnId: String?
  public var text: String
  public var retainedAttachments: [Int]
  public var attachments: [Draft]
  public var settings: TurnSettings
  public var intent: Intent?

  public init(sessionId: String, turnIndex: Int, turnCount: Int, originalText: String, turnId: String? = nil, text: String,
              retainedAttachments: [Int] = [], attachments: [Draft] = [], settings: TurnSettings, intent: Intent? = nil) {
    self.sessionId = sessionId; self.turnIndex = turnIndex; self.turnCount = turnCount; self.originalText = originalText
    self.turnId = turnId; self.text = text; self.retainedAttachments = retainedAttachments; self.attachments = attachments
    self.settings = settings; self.intent = intent
  }
}

/// One hit of the @ file search: the file's URI and the workspace-relative path the list shows
public struct FileHit: Codable, Hashable, Sendable {
  public var uri: String
  public var path: String

  public init(uri: String, path: String) { self.uri = uri; self.path = path }
}

// The reads of a session's project (rust/crates/acpira-host/src/project_files.rs). Paths are relative to the project
// folder with `/` separators

/// An entry of a project folder
public struct ProjectEntry: Codable, Hashable, Sendable {
  public var name: String
  public var dir: Bool?
}

/// A changed stretch of a file as it is now: `add` lines from line `at` (1-based) are new, the `del` lines stood just
/// before line `at` (one past the last line for lines removed at the end)
public struct ProjectHunk: Codable, Hashable, Sendable {
  public var at: Int
  public var add: Int
  public var del: [String]?
  public init(at: Int, add: Int, del: [String]? = nil) { self.at = at; self.add = add; self.del = del }
}

/// A file the session changed against what it held before the session's first edit; absolute when outside the project
public struct ProjectChange: Codable, Hashable, Sendable {
  public var path: String
  public var add: Int
  public var del: Int
  public var gone: Bool?
  public init(path: String, add: Int, del: Int, gone: Bool? = nil) { self.path = path; self.add = add; self.del = del; self.gone = gone }
}

/// What a file's hunks are measured against: before the session's first edit of it, or the last commit
public enum ProjectBase: String, TolerantEnum, CaseIterable {
  case session, head, unknown
  public static var unknownCase: Self { .unknown }
}

/// A path's git mark; a folder as a whole ends in `/`
public enum GitMark: String, TolerantEnum, CaseIterable {
  case modified = "M", added = "A", deleted = "D", untracked = "U", ignored = "I", unknown
  public static var unknownCase: Self { .unknown }
}

/// Why a project listing or read failed (`ProjectError | string`): a known reason, or the system's own message
public enum ProjectError: Codable, Hashable, Sendable {
  case noProject, outside, missing, exists, binary, tooLarge
  /// Anything else: the system's own message
  case message(String)

  /// The reasons this build knows (ProjectError's literals)
  public static let reasons: [ProjectError] = [.noProject, .outside, .missing, .exists, .binary, .tooLarge]

  /// The wire string
  public var rawValue: String {
    switch self {
    case .noProject: "noProject"
    case .outside: "outside"
    case .missing: "missing"
    case .exists: "exists"
    case .binary: "binary"
    case .tooLarge: "tooLarge"
    case .message(let text): text
    }
  }

  public init(rawValue: String) {
    self = Self.reasons.first { $0.rawValue == rawValue } ?? .message(rawValue)
  }
  public init(from decoder: Decoder) throws {
    self.init(rawValue: try decoder.singleValueContainer().decode(String.self))
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    try c.encode(rawValue)
  }
}

/// How a terminal's shell ended: its exit code, or the signal that ended it
public struct TerminalExit: Codable, Hashable, Sendable {
  public var code: Int
  public var signal: String?

  public init(code: Int, signal: String? = nil) { self.code = code; self.signal = signal }
}

/// A cross-harness subagent from the settings (subagents.ts SubagentPersona): any session summons it through
/// `ask_agent`, or the user names it with `@name` in the composer
public struct SubagentPersona: Codable, Hashable, Sendable, Identifiable {
  /// Stable slug: the tool's `agent` value
  public var id: String
  public var name: String
  /// The CLI it runs in
  public var agent: AgentId
  /// A value of that agent's model select; absent: the CLI's default
  public var model: String?
  /// A value of its reasoning-effort select; absent: the default
  public var effort: String?
  /// The native speed override, if the persona has one
  public var speed: String?
  public var mode: RelayMode
  /// Tells the model when to summon it
  public var when: String
  public var brief: String?
  public var enabled: Bool
  /// general | scout | executor | reviewer; absent: general
  public var duty: String?
  /// Every new conversation starts with the handoff pack of the session's changes
  public var changes: Bool?
  /// Round 1 carries the user's latest raw message from the parent session
  public var userRequest: Bool?

  public init(id: String, name: String, agent: AgentId, model: String? = nil, effort: String? = nil, mode: RelayMode = .consult,
              when: String = "", enabled: Bool = true) {
    self.id = id; self.name = name; self.agent = agent; self.model = model; self.effort = effort; self.mode = mode
    self.when = when; self.enabled = enabled
  }
}

/// Personas summoned together by one `@name` (subagents.ts SubagentGroup)
public struct SubagentGroup: Codable, Hashable, Sendable, Identifiable {
  public var id: String
  public var name: String
  public struct MemberSettings: Codable, Hashable, Sendable {
    public var role: String
    public var limit: Int
  }

  public var members: [String]
  public var memberSettings: [String: MemberSettings]?
  public var when: String
  public var enabled: Bool

  public init(id: String, name: String, members: [String], when: String = "", enabled: Bool = true) {
    self.id = id; self.name = name; self.members = members; self.when = when; self.enabled = enabled
  }
}

/// The settings the engine pushes (settings.ts SettingsView), as the subset the phone reads; a key missing from the
/// push reads as DEFAULT_SETTINGS has it. Not mirrored: the desktop / IDE-only keys (sessionScope, sessionListPosition,
/// font sizes and smoothing, diffMarkers, imageRendering, shareEditorSelection, agentCpuCap, agentPriority, proxy, openFilesWith, desktopLayout,
/// panel*, sshLocalAgents, antigravityForkCache, keybindings), and voice input's but its words (the phone listens itself)
public struct SettingsView: Codable, Hashable, Sendable {
  /// `auto` or a Locale
  public var language: String
  /// The language resolved against the client's
  public var locale: String
  public var defaultAgent: AgentId
  /// Agent order of every list (ids not listed follow in registry order)
  public var agentOrder: [AgentId]
  /// Agents kept out of the new-session entry points; their sessions still open
  public var disabledAgents: [AgentId]
  public var autoCompact: Bool
  public var compactAtTokens: Int
  public var hiddenOptions: HiddenMap
  /// off | earliestReset | mostRemaining | listOrder
  public var accountSwitch: String
  /// auto | light | dark
  public var theme: String
  /// A queued prompt's send button steers it into the running turn where the agent supports it
  public var steerQueued: Bool
  public var sideHandoffMode: String
  public var notifySound: Bool
  public var notifySystem: Bool
  /// Agents whose Plan mode approves tool requests without a card
  public var planAutoApprove: [AgentId]
  /// The cross-harness subagents and their groups (~/.acpira/subagents.json): the composer's `@` summons
  public var subagents: [SubagentPersona]
  public var unavailableSubagents: [String]
  public var subagentGroups: [SubagentGroup]
  /// Names voice input should expect
  public var voiceWords: [String]

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    language = try c.decode(.language, or: "auto")
    locale = try c.decode(.locale, or: "en")
    defaultAgent = try c.decode(.defaultAgent, or: "acpira")
    agentOrder = try c.decode(.agentOrder, or: [])
    disabledAgents = try c.decode(.disabledAgents, or: [])
    autoCompact = try c.decode(.autoCompact, or: true)
    compactAtTokens = try c.decode(.compactAtTokens, or: 300_000)
    hiddenOptions = try c.decode(.hiddenOptions, or: [:])
    accountSwitch = try c.decode(.accountSwitch, or: "off")
    theme = try c.decode(.theme, or: "auto")
    steerQueued = try c.decode(.steerQueued, or: false)
    sideHandoffMode = try c.decode(.sideHandoffMode, or: "composer")
    notifySound = try c.decode(.notifySound, or: true)
    notifySystem = try c.decode(.notifySystem, or: false)
    planAutoApprove = try c.decode(.planAutoApprove, or: [])
    subagents = try c.decode(.subagents, or: [])
    unavailableSubagents = try c.decode(.unavailableSubagents, or: [])
    subagentGroups = try c.decode(.subagentGroups, or: [])
    voiceWords = try c.decode(.voiceWords, or: [])
  }
}

/// Everything a page needs to start (protocol.ts InitState), sent once after `ready`. Not mirrored: agentInstalls
/// (in-app agent installs, a desktop settings page)
public struct InitState: Codable, Hashable, Sendable {
  public var host: WebviewHost
  public var appearance: Appearance
  public var agents: [AgentInfo]
  public var accounts: [AccountInfo]
  public var accountActions: [AccountAction]?
  public var hidden: HiddenMap
  public var sessions: [SessionSummary]
  /// Absent from an older engine
  public var categories: SessionCategories?
  /// The session the view opens on, whole: the base the next sessionPatch applies to
  public var active: SessionView?
  public var settings: SettingsView
  public var locale: String
  /// The engine machine's home directory and the view's folder, for shortening paths
  public var home: String
  public var cwd: String
  /// Where an attachment blob loads from: `${blobBase}/${sessionId}/${blob}`
  public var blobBase: String?
  /// Where chats' folders live: a session whose cwd is directly inside is a chat, not a project
  public var chats: String?

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    host = try c.decode(.host, or: .sidebar)
    appearance = try c.decode(.appearance, or: [:])
    agents = try c.decode(.agents, or: [])
    accounts = try c.decode(.accounts, or: [])
    accountActions = try c.decodeIfPresent([AccountAction].self, forKey: .accountActions)
    hidden = try c.decode(.hidden, or: [:])
    sessions = try c.decode(.sessions, or: [])
    categories = try c.decodeIfPresent(SessionCategories.self, forKey: .categories)
    active = try c.decodeIfPresent(SessionView.self, forKey: .active)
    let settings = try c.decode(SettingsView.self, forKey: .settings)
    self.settings = settings
    locale = try c.decode(.locale, or: settings.locale)
    home = try c.decode(.home, or: "")
    cwd = try c.decode(.cwd, or: "")
    blobBase = try c.decodeIfPresent(String.self, forKey: .blobBase)
    chats = try c.decodeIfPresent(String.self, forKey: .chats)
  }
}
