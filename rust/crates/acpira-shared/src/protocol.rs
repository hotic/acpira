//! Host ↔ webview message contract (mirror of packages/shared/protocol.ts); both sides trust only this

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::appearance::Appearance;
use crate::i18n::Locale;
use crate::inventory::AgentInventory;
use crate::model_shapes::ModelShapes;
use crate::plugins::{PluginAction, PluginCardOp, PluginMentionSource, PluginRowGroup, PluginSkin, PluginSlot, PluginsView};
use crate::providers::{ProbeOutcome, ProviderAction, ProviderMark, ProviderProbe, ProvidersView};
use crate::remote::{ConnectionOp, ConnectionView, InboundPeer, RemoteDirEntry, SshHost};
use crate::settings::{HiddenMap, SettingsView};
use crate::shared_config::{SharedAction, SharedView};
use crate::transcript::QueuedPrompt;
use crate::storage::{StorageAction, StorageDetail, StorageOutcome, StorageView};
use crate::usage::UsageView;
use crate::transcript::{
  AccountInfo, AgentId, AgentInfo, CategoryOp, ConfigControl, DiffSource, Draft, NativeSessionInfo, QuestionAnswers,
  SessionCategories, SessionControls, SessionSummary, SlashCommand, Turn, TurnSettings,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebviewHost {
  Sidebar,
  Editor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditIntent {
  Replace,
  Continue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditTurnRequest {
  pub session_id: String,
  #[serde(deserialize_with = "crate::num::lenient_u64")]
  pub turn_index: u64,
  #[serde(deserialize_with = "crate::num::lenient_u64")]
  pub turn_count: u64,
  pub original_text: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub turn_id: Option<String>,
  pub text: String,
  #[serde(default)]
  pub retained_attachments: Vec<i64>,
  #[serde(default)]
  pub attachments: Vec<Draft>,
  #[serde(default)]
  pub settings: TurnSettings,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub intent: Option<EditIntent>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitState {
  pub host: WebviewHost,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub open_default_app: bool,
  pub appearance: Appearance,
  pub agents: Vec<AgentInfo>,
  pub accounts: Vec<AccountInfo>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub account_actions: Option<Vec<AccountAction>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub agent_installs: Option<Vec<AgentInstallProgress>>,
  pub hidden: HiddenMap,
  pub sessions: Vec<SessionSummary>,
  /// User categories of the session list
  pub categories: SessionCategories,
  /// The active session's view, serialized once
  #[serde(skip_serializing_if = "Option::is_none")]
  pub active: Option<RawJson>,
  pub settings: SettingsView,
  pub locale: Locale,
  pub home: String,
  pub cwd: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub blob_base: Option<String>,
  /// Where chats' folders live (`<ACPIRA_HOME>/chats`): a session whose cwd is directly inside is a chat, not a project
  #[serde(skip_serializing_if = "Option::is_none")]
  pub chats: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHit {
  pub uri: String,
  pub path: String,
}

/// One entry of a folder in a session's project, for the desktop tool panel's tree (`projectDir`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEntry {
  pub name: String,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub dir: bool,
}

/// A changed stretch of a file as it is now: `add` lines from line `at` (1-based) are new, the `del` lines stood just
/// before line `at` (one past the last line for lines removed at the end)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectHunk {
  pub at: u32,
  pub add: u32,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub del: Vec<String>,
}

/// A file a session changed, compared with what it held before the session's first edit: `path` relative to the
/// project folder (`/`-separated), absolute for a file outside it; `gone` when it no longer exists
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectChange {
  pub path: String,
  pub add: u32,
  pub del: u32,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub gone: bool,
}

/// What a file's hunks are measured against: the text before the session's first edit of it, or the last commit
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectBase {
  Session,
  Head,
}

/// A change to a session's project from the tool panel's tree (`projectEdit`); paths are relative to the project folder
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ProjectEditOp {
  /// An empty file, or a folder with `dir`, in a folder that exists
  Create {
    path: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    dir: bool,
  },
  /// Renames or moves an entry; never over an existing one
  Rename { path: String, to: String },
  /// To the system's trash on this computer, for good on an SSH host
  Delete { path: String },
}

/// A repository of a session's project as the tool panel's source control tab lists it (`scm`): the project folders'
/// own, the ones nested in them and their work trees. `dir` is its top folder on the machine the project is on and names
/// it in every later ask
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScmRepo {
  pub dir: String,
  pub name: String,
  /// A linked work tree of `parent`
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub worktree: bool,
  /// The repository it is listed under: the one it is a work tree of, or the one whose folder holds it
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub parent: Option<String>,
  /// Absent on a detached HEAD, which `head` names by its short hash
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub branch: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub head: Option<String>,
  /// The branch it tracks; `ahead` / `behind` count against it
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub upstream: Option<String>,
  #[serde(default)]
  pub ahead: u32,
  #[serde(default)]
  pub behind: u32,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub dirty: bool,
}

/// One changed path of a repository, relative to its top folder: `M` modified, `A` added, `D` deleted, `R` renamed
/// (`from`), `U` untracked, `C` in conflict
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmChange {
  pub path: String,
  pub mark: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub from: Option<String>,
}

/// A repository's work: what the index holds against the last commit, and what the work tree holds against the index
/// (untracked files among them). `cut` when the lists stop short of everything
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmStatus {
  pub repo: ScmRepo,
  pub staged: Vec<ScmChange>,
  pub changes: Vec<ScmChange>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmCommit {
  pub hash: String,
  pub short: String,
  pub parents: Vec<String>,
  pub author: String,
  /// Seconds since the epoch
  pub time: i64,
  /// Branch and tag names on it, `HEAD` first when it is there
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub refs: Vec<String>,
  pub subject: String,
  /// Author email, shown by the commit card
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub email: String,
  /// Message lines after the subject, trimmed and capped
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmBranch {
  pub name: String,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub remote: bool,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub current: bool,
}

/// What the source control tab asks of a session's project (`scm`). `repo` is a listed repository's `dir`; `paths` are
/// relative to it, and none means every path. A change answers with the repository's status after it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ScmAsk {
  Repos,
  Status { repo: String },
  Log {
    repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<u32>,
  },
  Branches { repo: String },
  Stage { repo: String, #[serde(default)] paths: Vec<String> },
  Unstage { repo: String, #[serde(default)] paths: Vec<String> },
  /// Tracked files go back to what the index holds; untracked ones go to the trash (for good on an SSH host)
  Discard { repo: String, #[serde(default)] paths: Vec<String> },
  /// `all` stages everything first; `amend` rewrites the last commit, keeping its message when `message` is empty
  Commit {
    repo: String,
    #[serde(default)]
    message: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    all: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    amend: bool,
  },
  /// Fast-forward only: a branch that has diverged is left for a terminal or an agent
  Pull { repo: String },
  /// Sets the upstream on a branch that has none
  Push { repo: String },
  Fetch { repo: String },
  /// Switches to a branch (a remote one by its local name, tracking it), or makes one from HEAD with `create`
  Checkout {
    repo: String,
    branch: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    create: bool,
  },
  /// Draft a commit message from the staged changes (or the whole work tree when nothing is staged) using the fast model
  CommitMessage { repo: String },
  /// Files changed in a commit (against its first parent, or empty tree for a root commit)
  CommitFiles { repo: String, hash: String },
  /// One file's text at a commit with its diff hunks against its first parent
  CommitFile {
    repo: String,
    hash: String,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<String>,
  },
}

impl ScmAsk {
  /// Whether it only reads: a paired device may ask these (`devices.rs`)
  pub fn reads(&self) -> bool {
    matches!(
      self,
      ScmAsk::Repos
        | ScmAsk::Status { .. }
        | ScmAsk::Log { .. }
        | ScmAsk::Branches { .. }
        | ScmAsk::CommitFiles { .. }
        | ScmAsk::CommitFile { .. }
    )
  }
}

/// One file read at a commit: its text at that commit with diff hunks against its first parent (empty text + delete
/// hunk for a removed file), media the viewer shows from a file, or a read error code (`binary`, `tooLarge`, `missing`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmFile {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
  /// Media: `kind` with the blob materialized at `path` (a content-addressed cache on the engine's machine, which a
  /// local shell's /file route serves in ranges). Small images also carry base64 `image` + `mime` for shells without it
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<crate::media::MediaKind>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub image: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub mime: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub hunks: Vec<ProjectHunk>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// The answer to an `scm` ask: the field its op names, and `status` after a change
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScmReply {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub repos: Option<Vec<ScmRepo>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub status: Option<ScmStatus>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub commits: Option<Vec<ScmCommit>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub branches: Option<Vec<ScmBranch>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub message: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub files: Option<Vec<ScmChange>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub file: Option<ScmFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchSource {
  User,
  Reply,
  Tool,
}

/// The palette and in-chat find share the saved index. Legacy history keeps its original matching rules.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionFindOptions {
  pub session: Option<String>,
  pub folders: Option<Vec<String>>,
  pub agent: Option<AgentId>,
  pub source: Option<SearchSource>,
  pub match_case: bool,
  pub whole_word: bool,
  pub regex: bool,
  pub in_chat: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchLocation {
  /// 1-based session round, as in SessionLocator.
  pub turn: u32,
  pub source: SearchSource,
  pub text: String,
}

/// A session whose conversation contains every term of a history search, with the text around the first match
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionHit {
  pub id: String,
  pub snippet: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub location: Option<SearchLocation>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub occurrences: Vec<(u32, SearchSource, usize)>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub matched: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub scattered: Option<bool>,
  /// A remote hit need not be in the page's project subscription. Kept only for this search.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub summary: Option<SessionSummary>,
}

/// Links in agent output open on the host side; only these schemes are ever handed to openExternal
pub fn is_safe_external_url(url: &str) -> bool {
  let Some((scheme, rest)) = url.split_once(':') else { return false };
  let scheme = scheme.trim().to_ascii_lowercase();
  let valid = !scheme.is_empty()
    && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
    && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
  if !valid {
    return false;
  }
  match scheme.as_str() {
    // new URL() rejects http(s) without a host
    "http" | "https" => rest.trim_start_matches(['/', '\\']).chars().next().is_some_and(|c| !c.is_whitespace() && c != '?' && c != '#'),
    "mailto" => true,
    _ => false,
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddAccountVia {
  Import,
  Login,
  Auto,
}

/// What an `AccountAction` is doing: adding an account (`Key`: from a pasted API key, `addAccountKey`), or unlocking the
/// credential store that holds them
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountActionVia {
  Import,
  Login,
  Auto,
  Unlock,
  Key,
}

impl From<AddAccountVia> for AccountActionVia {
  fn from(v: AddAccountVia) -> Self {
    match v {
      AddAccountVia::Import => AccountActionVia::Import,
      AddAccountVia::Login => AccountActionVia::Login,
      AddAccountVia::Auto => AccountActionVia::Auto,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountActionStatus {
  Pending,
  Success,
  Missing,
  Cancelled,
  Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountAction {
  pub agent: AgentId,
  pub via: AccountActionVia,
  pub status: AccountActionStatus,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// Where an in-app agent install stands
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentInstallStatus {
  Running,
  Success,
  Failed,
  Cancelled,
}

/// One agent's in-app install (the registry's install line run by the engine itself, no terminal). Host-owned like
/// AccountAction: it survives webview remounts and every panel shows the same run
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInstallProgress {
  pub agent: AgentId,
  pub status: AgentInstallStatus,
  /// The last lines of the installer's output, ANSI sequences removed, carriage-return progress collapsed
  pub log: Vec<String>,
  /// The proxy the installer was routed through; absent when it used the inherited environment
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proxy: Option<String>,
  /// npm's global prefix was not writable, so packages went to this user directory instead
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub prefix: Option<String>,
  /// Why it failed, already localized
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  /// Failed because Node.js / npm was not found: the page offers downloading a private portable Node.js LTS and retrying
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub missing_node: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum HostMsg {
  /// A floating chat has an independent patch base. Its snapshots never select the main viewer.
  SideChat {
    request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<ViewJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    patch: Option<RawJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  EditTurnResult {
    request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  RenameSessionResult {
    seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  DeleteSessionResult {
    request_id: String,
    /// Only the engine holding this deletion's undo may offer Restore.
    undo: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  SuggestSessionTitleResult {
    request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  Init {
    state: Box<InitState>,
  },
  Appearance {
    appearance: Appearance,
  },
  Agents {
    agents: Vec<AgentInfo>,
  },
  Sessions {
    sessions: Vec<SessionSummary>,
  },
  /// The category list changed (here or in another window)
  Categories {
    categories: SessionCategories,
  },
  /// The view shows no session: a project shell (`ShellEnv.projects`) with no project left, so the page shows its
  /// empty state instead of a session started in the home directory
  NoSession,
  /// The session this viewer picked cannot be shown (its record is gone or unreadable): a page that waits for the
  /// view, as a phone's chat screen does, shows `reason` instead of waiting forever
  SessionUnavailable {
    id: String,
    reason: String,
  },
  /// The session view, serialized at most once for every viewer that shows it
  Session {
    session: ViewJson,
    /// Cold sessions evicted from this viewer's SentViews budget on this delivery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    evicted: Vec<String>,
    /// Not on the wire: an idle edge flushes the batch at once
    #[serde(skip)]
    running: bool,
    /// Not on the wire: the same view turn by turn, from which a view that takes patches gets a `sessionPatch` instead
    #[serde(skip)]
    parts: Option<crate::session_patch::ViewParts>,
  },
  /// The changes since the view this viewer was sent last (`session_patch.rs`); only for pages that asked for patches
  SessionPatch {
    patch: RawJson,
    /// Cold sessions evicted from this viewer's SentViews budget on this delivery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    evicted: Vec<String>,
  },
  /// Reply to loadEarlier: the part of the session right ahead of what this viewer holds (`session_window.rs`); only for
  /// pages that take windowed views
  SessionEarlier {
    chunk: RawJson,
  },
  /// The session list as runs over the list this viewer was sent last (`sessions_patch.rs`); only for pages that asked
  /// for list patches
  SessionsPatch {
    patch: crate::sessions_patch::SessionsPatch,
  },
  Subagent {
    session_id: String,
    subagent_id: String,
    rev: i64,
    running: bool,
    /// A finished child can still receive media. Keep a one-shot observer until those updates land.
    #[serde(default, skip_serializing_if = "crate::transcript::is_false")]
    pending_blobs: bool,
    turns: SubagentTurnsJson,
    /// Not on the wire: pre-encoded turn and live-block fragments from which a patching viewer gets a `subagentPatch`
    #[serde(skip)]
    parts: Option<std::sync::Arc<crate::subagent_patch::SubagentParts>>,
  },
  /// The changes since the subagent transcript sent last (`subagent_patch.rs`); only for pages that said
  /// `subagentPatches` in ready
  SubagentPatch {
    patch: RawJson,
  },
  Accounts {
    accounts: Vec<AccountInfo>,
  },
  AccountActions {
    actions: Vec<AccountAction>,
  },
  AgentInstalls {
    installs: Vec<AgentInstallProgress>,
  },
  Hidden {
    hidden: HiddenMap,
  },
  Settings {
    settings: SettingsView,
    locale: Locale,
  },
  Inventory {
    agent: AgentId,
    inventory: AgentInventory,
  },
  /// The Shared tab; `error` when the action that triggered this reply failed
  Shared {
    view: SharedView,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// The Storage tab; `outcome` for the action that triggered this reply, `error` when it failed
  Storage {
    view: StorageView,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<StorageOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// The usage page: every session's turns folded by hour
  Usage {
    view: UsageView,
  },
  /// The plugins' theme layer (`docs/dev/plugins.md`): after init, and whenever it changes; empty takes it away.
  /// `skin` names the theme plugin in effect; `generation` is the plugins' state it was built from
  PluginTheme {
    css: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skin: Option<PluginSkin>,
    #[serde(default)]
    generation: u64,
  },
  /// A frozen theme's backdrop document, for a plugin card's thumbnail (`WebviewMsg::PluginBackdrop`); none when the
  /// version has no backdrop or is gone
  PluginBackdrop {
    plugin: String,
    snapshot: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    html: Option<String>,
  },
  /// The plugin page, on request and on every change of the plugins (another engine's included); `error` when the
  /// action that triggered this reply failed
  Plugins {
    view: PluginsView,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// The plugins' interface pieces (docs/dev/plugins.md, Interface): after every init and whenever they change; empty
  /// takes them away
  PluginUi {
    slots: Vec<PluginSlot>,
  },
  /// A message a plugin's process sends its frames (`ui/post`), for the page to hand to that plugin's frames only
  PluginPost {
    plugin: String,
    message: Value,
  },
  /// Text (and optional attachments) a plugin's process puts into the composer of a session (`ui/composer`): at the
  /// cursor, or in place of the draft. With `session` a page showing it applies at once and other pages park it;
  /// without, only the focused page takes it
  PluginComposer {
    plugin: String,
    text: String,
    replace: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<Draft>,
  },
  /// Native rows plugins mount inside matching project groups of the session list (`rows/set`), memory-only
  PluginRows {
    groups: Vec<PluginRowGroup>,
  },
  /// Live `@` mention sources plugins register for the composer picker (`mentions/set`), memory-only
  PluginMentions {
    sources: Vec<PluginMentionSource>,
  },
  /// Bring a session or virtual plugin view forward on the focused page (`ui/open`)
  PluginOpen {
    plugin: String,
    session: String,
  },
  /// The answer to `PluginCall` with the same id: the method's result, or why there is none
  PluginCalled {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// The providers that carry a logo of their own, on every page (unlike `Providers`, which Settings alone pulls):
  /// `optionBrand` reads these to give a private model its mark, `MarkSvg` to draw it
  ProviderMarks {
    marks: Vec<ProviderMark>,
  },
  /// The built-in agent's model sources; `error` when the action that triggered this reply failed
  Providers {
    view: ProvidersView,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// The answer to `ProviderProbe` with the same id
  ProviderProbed {
    id: String,
    outcome: ProbeOutcome,
  },
  Controls {
    agent: AgentId,
    controls: Vec<ConfigControl>,
    /// Mode fields only; config options travel once in `controls`. Absent on older engines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode_state: Option<SessionControls>,
    /// The agent's remembered per-model parameters, so a model picked on the settings page shows its own effort levels
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shapes: Option<ModelShapes>,
    /// The slash commands the agent's newest session advertised, so a page that has no session yet (the phone's new
    /// session page) can offer the `/` menu before the first prompt starts the CLI. Discovery only: the real list
    /// replaces it once the session runs
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    commands: Vec<SlashCommand>,
    /// The request's `cwd`, echoed: the answer is for a new session in that folder
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
  },
  Files {
    seq: i64,
    files: Vec<FileHit>,
  },
  NativeSessions {
    agent: AgentId,
    sessions: Vec<NativeSessionInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to searchSessions; seq echoes the request so stale replies can be dropped
  SessionHits {
    seq: i64,
    hits: Vec<SessionHit>,
  },
  SessionMatches {
    seq: i64,
    hits: Vec<SessionHit>,
    /// False for an invalid pattern.
    filtered: bool,
  },
  /// Reply to diffSource: the whole files behind one diff, absent when the session or the diff is gone
  DiffSource {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<DiffSource>,
  },
  /// Reply to imageBlob: the session blob name for an image file path, absent when unreadable
  ImageBlob {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    blob: Option<String>,
  },
  /// Reply to stageFile: the session blob name and size of the staged file, or `error` (`noProject`, `outside`,
  /// `missing`, `tooLarge`, or the system's message)
  StagedFile {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    blob: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to sessionMarkdown: the session as Markdown, or why it could not be read
  SessionMarkdown {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    markdown: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to handOverSession: the session's record JSON and any queued prompts, `skipped` when `only_copy` found a
  /// host-owned session (caller should keep it on the host), or `error` when handover was refused
  SessionHandOver {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    record: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queued: Option<Vec<QueuedPrompt>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skipped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to projectDir: a folder of the session's project, folders first; `error` (`noProject`, `outside`, `missing`,
  /// or the system's message) when it could not be listed
  ProjectDir {
    seq: i64,
    entries: Vec<ProjectEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to projectStatus: the project folder and its git marks by relative path (`M` modified, `A` added, `D` deleted,
  /// `U` untracked, `I` ignored; a folder as a whole ends in `/`), empty outside a work tree
  ProjectStatus {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    marks: std::collections::BTreeMap<String, String>,
  },
  /// Reply to projectFile: the file's text with its hunks against the asked base, or `error` (`noProject`, `outside`,
  /// `missing`, `binary`, `tooLarge`, or the system's message)
  ProjectFile {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hunks: Vec<ProjectHunk>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to projectEdit: `error` (`noProject`, `outside`, `missing`, `exists`, or the system's message) when nothing changed
  ProjectEdit {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to scm: what was asked, or `error` (`noProject`, `outside`, or git's own message) when it failed
  Scm {
    seq: i64,
    reply: ScmReply,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// Reply to sessionChanges: the files the session's edits left changed, in the order it first edited them
  SessionChanges {
    seq: i64,
    files: Vec<ProjectChange>,
  },
  /// Replies to the context reads (`context.rs`), each echoing its request's seq: absent when the session's agent reports
  /// no split, or no longer holds the conversation it was asked about
  SessionContext {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    report: Option<crate::context::ContextReport>,
  },
  SessionContextItem {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<crate::context::ContextContent>,
  },
  SessionContextRaw {
    seq: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw: Option<crate::context::ContextRaw>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// SSH hosts (helloOk.features has `remote`): the list on every change, and the computers reaching this one
  Connections {
    connections: Vec<ConnectionView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inbound: Vec<InboundPeer>,
  },
  /// Remote access: the gateway, its paired devices and the open pairing window (WebviewMsg `remoteAccess`)
  RemoteAccess {
    view: crate::devices::RemoteAccessView,
  },
  /// The add dialog's hosts from ~/.ssh/config
  SshHosts {
    hosts: Vec<SshHost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// A folder of a host for the remote folder picker, echoing its request's seq
  RemoteDir {
    seq: i64,
    alias: String,
    path: String,
    entries: Vec<RemoteDirEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// A folder of the engine's own computer for a device's add-project picker (`localDir`), echoing its request's seq:
  /// the normalized path, its parent (absent at a root) and the folders in it
  LocalDir {
    seq: i64,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    entries: Vec<RemoteDirEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  /// A terminal's output (terminal.rs), to every page viewing it. Posted at once, never batched: every chunk counts
  TerminalOutput {
    id: String,
    data: String,
  },
  /// A terminal's state. Answering terminalOpen it carries the size, the title, the output so far (`replay`, which the
  /// page shows instead of what it had) and the exit if the shell ended; later only what changed. `error`: the shell
  /// could not start
  TerminalState {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cols: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rows: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit: Option<TerminalExit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
}

/// How a terminal's shell ended: its exit code, or the signal that ended it
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalExit {
  pub code: i64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub signal: Option<String>,
}

impl HostMsg {
  /// The batch key: several subagent streams can be live at once, so they key on their ids
  pub fn batch_key(&self) -> String {
    match self {
      HostMsg::Subagent { session_id, subagent_id, .. } => format!("subagent:{session_id}:{subagent_id}"),
      HostMsg::RenameSessionResult { seq, .. } => format!("renameSessionResult:{seq}"),
      HostMsg::DeleteSessionResult { request_id, .. } => format!("deleteSessionResult:{request_id}"),
      HostMsg::SuggestSessionTitleResult { request_id, .. } => format!("suggestSessionTitleResult:{request_id}"),
      HostMsg::SessionUnavailable { id, .. } => format!("sessionUnavailable:{id}"),
      other => other.type_name().to_owned(),
    }
  }

  pub fn type_name(&self) -> &'static str {
    match self {
      HostMsg::EditTurnResult { .. } => "editTurnResult",
      HostMsg::RenameSessionResult { .. } => "renameSessionResult",
      HostMsg::DeleteSessionResult { .. } => "deleteSessionResult",
      HostMsg::SuggestSessionTitleResult { .. } => "suggestSessionTitleResult",
      HostMsg::Init { .. } => "init",
      HostMsg::Appearance { .. } => "appearance",
      HostMsg::Agents { .. } => "agents",
      HostMsg::Sessions { .. } => "sessions",
      HostMsg::Categories { .. } => "categories",
      HostMsg::NoSession => "noSession",
      HostMsg::SessionUnavailable { .. } => "sessionUnavailable",
      HostMsg::Session { .. } => "session",
      HostMsg::SessionPatch { .. } => "sessionPatch",
      HostMsg::SessionEarlier { .. } => "sessionEarlier",
      HostMsg::SessionsPatch { .. } => "sessionsPatch",
      HostMsg::Subagent { .. } => "subagent",
      HostMsg::SubagentPatch { .. } => "subagentPatch",
      HostMsg::Accounts { .. } => "accounts",
      HostMsg::AccountActions { .. } => "accountActions",
      HostMsg::AgentInstalls { .. } => "agentInstalls",
      HostMsg::Hidden { .. } => "hidden",
      HostMsg::Settings { .. } => "settings",
      HostMsg::Inventory { .. } => "inventory",
      HostMsg::Shared { .. } => "shared",
      HostMsg::Storage { .. } => "storage",
      HostMsg::Usage { .. } => "usage",
      HostMsg::PluginTheme { .. } => "pluginTheme",
      HostMsg::PluginBackdrop { .. } => "pluginBackdrop",
      HostMsg::Plugins { .. } => "plugins",
      HostMsg::PluginCalled { .. } => "pluginCalled",
      HostMsg::PluginUi { .. } => "pluginUi",
      HostMsg::PluginPost { .. } => "pluginPost",
      HostMsg::PluginComposer { .. } => "pluginComposer",
      HostMsg::PluginRows { .. } => "pluginRows",
      HostMsg::PluginMentions { .. } => "pluginMentions",
      HostMsg::PluginOpen { .. } => "pluginOpen",
      HostMsg::ProviderMarks { .. } => "providerMarks",
      HostMsg::Providers { .. } => "providers",
      HostMsg::ProviderProbed { .. } => "providerProbed",
      HostMsg::Controls { .. } => "controls",
      HostMsg::Files { .. } => "files",
      HostMsg::NativeSessions { .. } => "nativeSessions",
      HostMsg::SessionHits { .. } => "sessionHits",
      HostMsg::SessionMatches { .. } => "sessionMatches",
      HostMsg::DiffSource { .. } => "diffSource",
      HostMsg::ImageBlob { .. } => "imageBlob",
      HostMsg::StagedFile { .. } => "stagedFile",
      HostMsg::SessionMarkdown { .. } => "sessionMarkdown",
      HostMsg::SessionHandOver { .. } => "sessionHandOver",
      HostMsg::ProjectDir { .. } => "projectDir",
      HostMsg::ProjectStatus { .. } => "projectStatus",
      HostMsg::ProjectFile { .. } => "projectFile",
      HostMsg::ProjectEdit { .. } => "projectEdit",
      HostMsg::Scm { .. } => "scm",
      HostMsg::SessionChanges { .. } => "sessionChanges",
      HostMsg::SessionContext { .. } => "sessionContext",
      HostMsg::SessionContextItem { .. } => "sessionContextItem",
      HostMsg::SessionContextRaw { .. } => "sessionContextRaw",
      HostMsg::Connections { .. } => "connections",
      HostMsg::RemoteAccess { .. } => "remoteAccess",
      HostMsg::SshHosts { .. } => "sshHosts",
      // Each listing answers its own request
      HostMsg::RemoteDir { .. } => "remoteDir",
      HostMsg::LocalDir { .. } => "localDir",
      HostMsg::TerminalOutput { .. } => "terminalOutput",
      HostMsg::SideChat { .. } => "sideChat",
      HostMsg::TerminalState { .. } => "terminalState",
    }
  }
}

/// A session view as a push carries it: whole already, or still in its parts until a viewer needs it whole. A page that
/// takes patches never does, and putting it together costs the size of the transcript on every streamed chunk
#[derive(Debug, Clone)]
pub struct ViewJson(std::sync::Arc<ViewJsonInner>);

#[derive(Debug)]
struct ViewJsonInner {
  parts: Option<crate::session_patch::ViewParts>,
  whole: std::sync::OnceLock<RawJson>,
}

impl ViewJson {
  /// The view of `parts`, put together when first asked for and then shared by every copy of this message
  pub fn of(parts: crate::session_patch::ViewParts) -> ViewJson {
    ViewJson(std::sync::Arc::new(ViewJsonInner { parts: Some(parts), whole: std::sync::OnceLock::new() }))
  }

  pub fn raw(&self) -> &RawJson {
    self.0.whole.get_or_init(|| match &self.0.parts {
      Some(parts) => crate::session_patch::whole_view(&parts.0),
      // Not reached: a view without parts is made whole (`From<RawJson>`)
      None => RawJson::new(&serde_json::Value::Null),
    })
  }

  pub fn get(&self) -> &str {
    self.raw().get()
  }
}

impl From<RawJson> for ViewJson {
  fn from(whole: RawJson) -> Self {
    ViewJson(std::sync::Arc::new(ViewJsonInner { parts: None, whole: std::sync::OnceLock::from(whole) }))
  }
}

impl PartialEq for ViewJson {
  fn eq(&self, other: &Self) -> bool {
    std::sync::Arc::ptr_eq(&self.0, &other.0) || self.get() == other.get()
  }
}

impl Serialize for ViewJson {
  fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    self.raw().serialize(s)
  }
}

/// A subagent's turns array as a push carries it: whole already, or materialized lazily from `SubagentParts` only when
/// a non-patching viewer or bus actually serializes the whole array.
#[derive(Debug, Clone)]
pub struct SubagentTurnsJson(std::sync::Arc<SubagentTurnsJsonInner>);

#[derive(Debug)]
struct SubagentTurnsJsonInner {
  parts: Option<std::sync::Arc<crate::subagent_patch::SubagentParts>>,
  whole: std::sync::OnceLock<RawJson>,
}

impl SubagentTurnsJson {
  pub fn of(parts: std::sync::Arc<crate::subagent_patch::SubagentParts>) -> Self {
    Self(std::sync::Arc::new(SubagentTurnsJsonInner { parts: Some(parts), whole: std::sync::OnceLock::new() }))
  }

  pub fn raw(&self) -> &RawJson {
    self.0.whole.get_or_init(|| match &self.0.parts {
      Some(parts) => parts.turns.to_array_raw(),
      None => RawJson::new(&serde_json::Value::Array(Vec::new())),
    })
  }

  pub fn get(&self) -> &str {
    self.raw().get()
  }
}

impl From<RawJson> for SubagentTurnsJson {
  fn from(whole: RawJson) -> Self {
    Self(std::sync::Arc::new(SubagentTurnsJsonInner { parts: None, whole: std::sync::OnceLock::from(whole) }))
  }
}

impl PartialEq for SubagentTurnsJson {
  fn eq(&self, other: &Self) -> bool {
    std::sync::Arc::ptr_eq(&self.0, &other.0) || self.get() == other.get()
  }
}

impl Serialize for SubagentTurnsJson {
  fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    self.raw().serialize(s)
  }
}

/// A pre-serialized JSON fragment shared between viewers: a session view is encoded once per change, not once per view
#[derive(Debug, Clone)]
pub struct RawJson(pub std::sync::Arc<serde_json::value::RawValue>);

impl RawJson {
  #[expect(clippy::expect_used, reason = "only the protocol's own types come here; one that cannot serialize is a bug of the build")]
  pub fn new<T: Serialize>(v: &T) -> RawJson {
    RawJson(std::sync::Arc::from(serde_json::value::to_raw_value(v).expect("serializable")))
  }
  pub fn get(&self) -> &str {
    self.0.get()
  }
}

impl PartialEq for RawJson {
  fn eq(&self, other: &Self) -> bool {
    std::sync::Arc::ptr_eq(&self.0, &other.0) || self.get() == other.get()
  }
}

impl Serialize for RawJson {
  fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    self.0.serialize(s)
  }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SideChatOp {
  Create {
    agent: String,
    #[serde(default)]
    blank: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_index: Option<i64>,
  },
  Open { id: String },
  Close { #[serde(default)] discard_empty: bool },
  Handoff { id: String, turn_index: usize, text: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum WebviewMsg {
  SideChat {
    session_id: String,
    request_id: String,
    op: SideChatOp,
  },
  EditTurn {
    request_id: String,
    edit: EditTurnRequest,
  },
  /// `patches`: the page applies `sessionPatch` messages (the real webview always does; scripts and tests take whole views)
  /// `listPatches`: the page applies `sessionsPatch` messages (the paired phone, where the whole list is costly)
  /// `textAppends`: the page applies `sessionPatch.textAppend` suffixes; needs `patches`
  /// `window`: the page takes a session view that starts at its tail (`SessionView.earlier`) and asks for the rest with
  /// `loadEarlier` (the paired phone, where a long transcript neither fits the link nor is worth its wait); needs `patches`
  /// `subagentPatches`: the page applies `subagentPatch` messages for observed subagents (re-sending `observeSubagent`
  /// when a patch base does not match)
  Ready {
    #[serde(default)]
    patches: bool,
    #[serde(default)]
    list_patches: bool,
    #[serde(default, rename = "textAppends", skip_serializing_if = "crate::transcript::is_false")]
    text_appends: bool,
    #[serde(default, skip_serializing_if = "crate::transcript::is_false")]
    window: bool,
    #[serde(default, rename = "subagentPatches", skip_serializing_if = "crate::transcript::is_false")]
    subagent_patches: bool,
  },
  /// The part of `sessionId` right ahead of what the page holds, answered with one `sessionEarlier`; a page that holds
  /// no view of it the engine knows of gets the view again instead
  LoadEarlier {
    session_id: String,
  },
  /// A `sessionPatch` did not fit the view the page holds: send the whole view again
  Resync,
  /// A `sessionsPatch` did not fit the list the page holds: send the whole list again
  ResyncSessions,
  /// The page's window got focus: only the VS Code shell uses it (the "Add to Chat" target)
  ViewFocus,
  /// An error the page did not handle. `kind`: `render` (a render threw and the page shows its error page), `error`
  /// (an uncaught exception) or `rejection` (an unhandled promise rejection). The desktop shell keeps it for
  /// desktop.log; from any other shell the engine writes it to its own log
  PageError {
    kind: String,
    message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stack: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    component_stack: Option<String>,
  },
  Send {
    session_id: Option<String>,
    text: String,
    #[serde(default)]
    attachments: Vec<Draft>,
    /// Sent while a turn runs with steering on: join that turn over `_session/steering` instead of waiting behind it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steer: Option<bool>,
    /// Set by a paired device: a resend after a lost link carries the same id, and the session runs it once
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
  },
  Stop {
    session_id: Option<String>,
    /// Set by a paired device: a resend after a lost link carries the same id, and the session runs it once
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
  },
  SearchFiles {
    query: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// The whole files behind the `nth` diff of a tool call (page views carry diff sources without their texts), answered
  /// with a `diffSource` message echoing `seq`. `subagent_id` names the subagent transcript the diff was shown in; absent,
  /// the session's own turns
  DiffSource {
    session_id: String,
    tool_call_id: String,
    nth: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subagent_id: Option<String>,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// Stage a file path into the session's blob store for the page to show, answered with `imageBlob` echoing `seq`
  ImageBlob {
    session_id: String,
    path: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
    /// A file the session's transcript shows (a row's image, video or widget, a Markdown image): staged only when the
    /// session names that path, so a paired device may ask for it (`devices.rs`); without it any path, computer only
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    shown: bool,
  },
  /// Stage any file of the session's project (or an absolute path) into its blob store, whatever its type, for a device
  /// to download and open; answered with `stagedFile` echoing `seq`
  StageFile {
    session_id: String,
    path: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// SSH hosts: the current list (pushed on every change after), an edit of one host, the ~/.ssh/config hosts, a
  /// folder of a host (`path` absent: its home)
  Connections,
  ConnectionOp {
    op: ConnectionOp,
  },
  SshHosts,
  /// Remote access (paired devices, docs/dev/host-architecture.md, Remote access gateway): the gateway's state, pushed on every change after
  RemoteAccess,
  RemoteAccessOp {
    op: crate::devices::RemoteAccessOp,
  },
  RemoteDir {
    alias: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// A folder of this computer for a paired device's add-project picker (`path` absent: the user's home; a leading `~`
  /// expands to it), answered with `localDir`. Folders only: the desktop picks a project with its own folder dialog
  LocalDir {
    #[serde(default)]
    path: Option<String>,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// The desktop tool panel: one folder of the session's project (`dir` relative to it, empty for the folder itself),
  /// answered with a `projectDir` message echoing `seq`
  ProjectDir {
    session_id: String,
    #[serde(default)]
    dir: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// The project's git marks, answered with `projectStatus`
  ProjectStatus {
    session_id: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// A file of the project (`path` relative to it) with its hunks against `base` (none: no hunks), answered with `projectFile`
  ProjectFile {
    session_id: String,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<ProjectBase>,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// The tool panel's tree changes the project (a new file or folder, a rename, a delete), answered with `projectEdit`
  ProjectEdit {
    session_id: String,
    edit: ProjectEditOp,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// Source control of the session's project (`ScmAsk`), answered with `scm`
  Scm {
    session_id: String,
    ask: ScmAsk,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// The files the session's edits left changed, answered with `sessionChanges`
  SessionChanges {
    session_id: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// A session's context split: the category sums (the composer ring's card), the whole tree with `detail` (the report
  /// window); answered with `sessionContext`
  SessionContext {
    session_id: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
    #[serde(default)]
    detail: bool,
  },
  /// One leaf's content in the report `rev` describes, answered with `sessionContextItem`
  SessionContextItem {
    session_id: String,
    rev: String,
    id: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// The last request as the agent sent it, answered with `sessionContextRaw`
  SessionContextRaw {
    session_id: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  /// The desktop tool panel's terminal tabs (terminal.rs). Open terminal `id`, a login shell in `cwd` sized `cols` x
  /// `rows`, or view it again if it still runs (a reload, the page's engine coming back); answered with `terminalState`
  /// carrying the output so far. Opening one already viewed starts that view over
  TerminalOpen {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cols: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rows: Option<u16>,
  },
  /// Keys typed or text pasted, as the terminal sends them; `binary`: each character is one byte (xterm's legacy mouse
  /// reports), not UTF-8
  TerminalInput {
    id: String,
    data: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    binary: bool,
  },
  TerminalResize {
    id: String,
    cols: u16,
    rows: u16,
  },
  /// How much of `terminalOutput` (UTF-16 units) the page has rendered: output pauses while too much is unrendered
  TerminalAck {
    id: String,
    chars: u64,
  },
  /// The page stops viewing the terminal; it runs on a while, for a reload to come back to
  TerminalClose {
    id: String,
  },
  /// The tab was closed, or the terminal restarts: end its shell
  TerminalKill {
    id: String,
  },
  /// Full-text search over saved session conversations for the history list
  SearchSessions {
    query: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  FindInSessions {
    query: String,
    find: SessionFindOptions,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
  },
  Permission {
    session_id: String,
    block_id: String,
    option_id: String,
    /// Set by a paired device: a resend after a lost link carries the same id, and the session runs it once
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
  },
  Answer {
    session_id: String,
    block_id: String,
    #[serde(default)]
    answers: QuestionAnswers,
    /// Image drafts sent with the answers, by question id, for a card that takes them (`QuestionBlock::images`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    images: Option<BTreeMap<String, Vec<Draft>>>,
    #[serde(default)]
    skip: Option<bool>,
    /// Set by a paired device: a resend after a lost link carries the same id, and the session runs it once
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
  },
  BuildPlan {
    session_id: String,
    plan_id: String,
    option_id: Option<String>,
    model: Option<ModelPick>,
  },
  OpenPlan {
    session_id: String,
    plan_id: String,
  },
  SetMode {
    session_id: Option<String>,
    id: String,
  },
  SetConfig {
    session_id: Option<String>,
    config_id: String,
    value: String,
    /// Parameters to set once the first pick has landed: a model picked together with its level
    #[serde(default, skip_serializing_if = "Option::is_none")]
    also: Option<BTreeMap<String, String>>,
  },
  SelectSession {
    id: String,
  },
  /// The view stops showing `id` without showing another (a phone back on its session list, or its app gone to the
  /// background), so a turn ending there is no longer watched from it. Ignored unless `id` is what the view shows, so a
  /// late one never clears the next pick
  DeselectSession {
    id: String,
  },
  NewSession {
    agent: Option<AgentId>,
    /// File the new session under this category (one of the window's project) from the start
    #[serde(default)]
    category: Option<String>,
    /// The project folder to start in (a project shell); the shell's workspace when absent
    #[serde(default)]
    cwd: Option<String>,
    /// A project shell's chat: the engine makes a fresh folder under `<ACPIRA_HOME>/chats` and starts there (`cwd` ignored)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chat: Option<bool>,
    /// A new-session draft's picks to hold before the first view and replay before the first turn
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<TurnSettings>,
  },
  RenameSession {
    id: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seq: Option<u64>,
  },
  SuggestSessionTitle {
    request_id: String,
    id: String,
  },
  DeleteSession {
    id: String,
    /// Absent on older clients and fire-and-forget plugin actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
  },
  RestoreSession {
    id: String,
  },
  PinSession {
    id: String,
    pinned: bool,
  },
  /// Archive a session (left out of the list, kept on disk) or bring it back
  ArchiveSession {
    id: String,
    archived: bool,
  },
  /// The row menu's "mark as unread / read" for one session; a mark set on a session a page shows holds until a page
  /// selects it again
  SetSessionUnread {
    id: String,
    unread: bool,
  },
  /// File a session under a category of its own project, or take it out (`None`); filing unpins it
  SetSessionCategory {
    id: String,
    #[serde(default)]
    category: Option<String>,
  },
  CategoryOp {
    #[serde(flatten)]
    op: CategoryOp,
    /// With a `create`: file this session under the new category once it exists (one message, since a view's
    /// messages run concurrently and a separate filing could land before the category)
    #[serde(default)]
    file: Option<String>,
  },
  /// The list's "mark all as read": every unread mark goes, for every engine and window on the machine (they share them)
  MarkAllRead,
  /// Re-home a session into `cwd` (absent: the window's workspace folder), filed under `category` when it is one of
  /// that project's
  MoveSession {
    id: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    category: Option<String>,
  },
  /// `turn_index`: absent forks from the session's last forkable agent turn
  /// `agent`: continue the fork on another agent (absent: the source's own)
  /// `branch`: true nests the fork as a single-level sub-branch under the root session in the list; absent / false keeps it sibling
  ForkSession {
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::num::lenient_opt_i64")]
    turn_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<bool>,
  },
  /// Detach a sub-branch or side chat from its parent so it becomes an independent top-level session;
  /// `select` switches the asking view to it in the same step
  DetachBranch {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    select: Option<bool>,
  },
  ExportSession {
    id: String,
    format: ExportFormat,
  },
  /// "Copy as Markdown": the export's Markdown as text, answered with a `sessionMarkdown` message echoing `seq`. `format`
  /// asks for another export's content instead (a device saves it itself); an engine without the field answers Markdown
  SessionMarkdown {
    id: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<ExportFormat>,
  },
  /// Peer request to a host engine: hand this session's ownership to the asking machine as a standby copy (`copyOf`),
  /// returning its record JSON and any queued prompts. `only_copy` skips when the host owns the session itself
  HandOverSession {
    id: String,
    #[serde(deserialize_with = "crate::num::lenient_i64")]
    seq: i64,
    machine: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    force: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    only_copy: Option<bool>,
  },
  SelectAccount {
    session_id: Option<String>,
    id: String,
  },
  AddAccount {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    agent: AgentId,
    via: AddAccountVia,
  },
  /// An account from a pasted API key (`AgentInfo::account_keys`), checked with the vendor before it is stored. The
  /// settings page sends it to its own engine only, so it carries no session
  AddAccountKey {
    agent: AgentId,
    key: String,
  },
  RemoveAccount {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    id: String,
  },
  UnlockCredentials {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    agent: AgentId,
  },
  RefreshQuota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    agent: AgentId,
    /// Explicit user click: required for providers whose quota is read only on demand (`AgentInfo::manual_quota`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual: Option<bool>,
  },
  Compact {
    session_id: Option<String>,
  },
  Login {
    session_id: Option<String>,
    method_id: Option<String>,
  },
  InstallAgent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    agent: AgentId,
    /// Download Acpira's private portable Node.js LTS first when npm is missing, then run the install line
    #[serde(default, skip_serializing_if = "Option::is_none")]
    install_node: Option<bool>,
  },
  /// Stop the agent's in-app install (its whole process tree)
  CancelInstall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    agent: AgentId,
  },
  /// The same install line in an IDE terminal: the fallback when an installer needs a person at the keyboard
  InstallInTerminal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    agent: AgentId,
  },
  Retry {
    session_id: Option<String>,
  },
  RetryTurn {
    session_id: Option<String>,
  },
  Reconnect {
    session_id: Option<String>,
  },
  TakeOverSession {
    session_id: Option<String>,
    /// Take over a host-run SSH session onto this computer with the same id (using the local agent)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local: Option<bool>,
  },
  ObserveSubagent {
    session_id: String,
    subagent_id: String,
  },
  UnobserveSubagent {
    session_id: String,
    subagent_id: String,
  },
  CancelSubagent {
    session_id: String,
    subagent_id: String,
  },
  StopAsyncTask {
    session_id: String,
    task_id: String,
  },
  /// End one running command (a live execute row, SessionView.canStopCommands); the turn goes on. `subagent_id` names
  /// the subagent transcript the row was shown in, absent for the session's own turns
  StopCommand {
    session_id: String,
    tool_call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subagent_id: Option<String>,
  },
  /// A goal control (SessionView.goalActions): the engine sends turn-starting ones as a `/goal …` prompt, the rest as `_session/goal`
  Goal {
    session_id: String,
    action: crate::transcript::GoalAction,
    #[serde(default)]
    objective: Option<String>,
  },
  Dequeue {
    session_id: String,
    id: String,
  },
  SendQueued {
    session_id: String,
    id: String,
  },
  SteerQueued {
    session_id: String,
    id: String,
    /// Set by a paired device: a resend after a lost link carries the same id, and the session runs it once
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
  },
  EditQueued {
    session_id: String,
    id: String,
    text: String,
    #[serde(default)]
    retained_attachments: Vec<i64>,
    #[serde(default)]
    attachments: Vec<Draft>,
  },
  OpenInEditor {
    session_id: Option<String>,
  },
  OpenExternal {
    url: String,
  },
  SetSetting {
    key: String,
    #[serde(default)]
    value: Value,
  },
  SetAppearance {
    axis: String,
    value: String,
  },
  OpenAgentConfig,
  /// Override an agent's executable path in agents.json (None / empty resets a built-in agent to automatic discovery)
  SetAgentBinary {
    agent: AgentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
  },
  OpenPath {
    path: String,
    /// Show the path in the OS file manager even when it is a file (the export toast's second button)
    #[serde(default)]
    reveal: bool,
  },
  OpenFile {
    session_id: String,
    path: String,
    #[serde(default, deserialize_with = "crate::num::lenient_opt_i64")]
    line: Option<i64>,
    #[serde(default)]
    reveal: bool,
    /// Open in the local system's associated application regardless of the configured editor
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    default_app: bool,
    /// A file on an SSH host is copied into this machine's Downloads folder instead of opened (the file menu's Download)
    #[serde(default)]
    download: bool,
  },
  OpenBlob {
    session_id: String,
    name: String,
  },
  Inventory {
    agent: AgentId,
  },
  Shared,
  SharedAction {
    action: SharedAction,
  },
  /// Scan the data root (plus the details a review needs), or run a cleanup and get the view back
  Storage {
    #[serde(default)]
    detail: Vec<StorageDetail>,
    #[serde(default)]
    fresh: bool,
  },
  StorageAction {
    action: StorageAction,
    #[serde(default)]
    detail: Vec<StorageDetail>,
  },
  /// The usage page: read the view (the first read after an update scans every saved session once)
  Usage,
  /// The plugin page: read the view (and follow its changes from then on), or apply an action and get the view back
  Plugins,
  PluginAction {
    action: PluginAction,
  },
  /// A plugin card in a session's transcript: apply the version it offers, or undo what applying it changed
  PluginCard {
    session_id: String,
    card: String,
    op: PluginCardOp,
  },
  /// The backdrop of a frozen theme version, for a card's thumbnail; answered by `HostMsg::PluginBackdrop`
  PluginBackdrop {
    plugin: String,
    snapshot: String,
  },
  /// Call a method a plugin's process offers (`runtime.methods`, docs/dev/plugins.md); answered by `PluginCalled`
  PluginCall {
    id: String,
    plugin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<String>,
    method: String,
    #[serde(default)]
    params: Value,
  },
  /// Reload this settings frame's plugin from its source; answered by `PluginCalled`.
  PluginReload {
    id: String,
    plugin: String,
    snapshot: String,
  },
  /// A plugin command's composer button with `draft`: run it with the draft as its arguments for the text that replaces
  /// it; answered by `PluginCalled` with `{ text }` (absent when the command gave none)
  PluginCommand {
    id: String,
    session_id: String,
    name: String,
    #[serde(default)]
    arguments: String,
    /// The draft's attachments (pasted images among them), handed to the `command` hook as they are
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<Draft>,
  },
  /// A row of a plugin command button's menu was picked: the engine keeps the pick and tells the plugin
  PluginMenu {
    session_id: String,
    name: String,
    item: String,
  },
  /// The built-in agent's model sources: read them, or apply an edit and get the view back
  Providers,
  ProviderAction {
    action: ProviderAction,
  },
  /// A network question about a source (list models, check, test, find local servers); answered by `ProviderProbed`
  ProviderProbe {
    id: String,
    probe: ProviderProbe,
  },
  Controls {
    agent: AgentId,
    #[serde(default)]
    fresh: Option<bool>,
    /// The folder a new session would start in: in a folder on an SSH host the agent may run in the host's engine,
    /// with the host's own CLI config and models
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
  },
  ListNativeSessions {
    agent: AgentId,
    /// The project folder to list for (a project shell); the view's folder when absent
    #[serde(default)]
    cwd: Option<String>,
  },
  ImportNativeSession {
    agent: AgentId,
    session_id: String,
    cwd: String,
    title: Option<String>,
    updated_at: Option<String>,
  },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPick {
  pub config_id: String,
  pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
  Markdown,
  Json,
  /// Plain text: only what the user and the agent said (`export_text`)
  Text,
}

impl ExportFormat {
  pub fn extension(self) -> &'static str {
    match self {
      Self::Markdown => "md",
      Self::Json => "json",
      Self::Text => "txt",
    }
  }
}

impl WebviewMsg {
  /// The `type` of a raw message, for logs about messages that failed to parse
  pub fn raw_type(v: &Value) -> &str {
    v.get("type").and_then(Value::as_str).unwrap_or("?")
  }

  /// The log entry of a `PageError` (None for any other message): a headline with the kind, the session the page
  /// showed and the message, then the stacks indented under it. The page writes every part, so each is cut short
  pub fn page_error_entry(&self, session: Option<&str>) -> Option<String> {
    const LIMIT: usize = 8000;
    let Self::PageError { kind, message, stack, component_stack } = self else { return None };
    let cut = |s: &str, limit: usize| s.chars().take(limit).collect::<String>();
    let mut entry = format!("page error ({})", cut(kind, 24));
    if let Some(id) = session {
      entry.push_str(&format!(" in session {}", cut(id, 64)));
    }
    entry.push_str(&format!(": {}", cut(message, LIMIT).split_whitespace().collect::<Vec<_>>().join(" ")));
    let mut lines = |text: &str, indent: &str| {
      for line in cut(text, LIMIT).lines().map(str::trim).filter(|l| !l.is_empty()) {
        entry.push_str(&format!("\n{indent}{line}"));
      }
    };
    if let Some(stack) = stack {
      lines(stack, "  ");
    }
    if let Some(stack) = component_stack {
      lines("component stack:", "  ");
      lines(stack, "    ");
    }
    Some(entry)
  }
}

/// Turns of a subagent transcript, as sent in the `subagent` message
pub type SubagentTurns = Vec<Turn>;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn safe_urls() {
    assert!(is_safe_external_url("https://example.com/"));
    assert!(is_safe_external_url("mailto:a@b.c"));
    assert!(!is_safe_external_url("javascript:alert(1)"));
    assert!(!is_safe_external_url("file:///etc/passwd"));
    assert!(!is_safe_external_url("https://"));
  }

  #[test]
  fn page_error_log_entry() {
    let m: WebviewMsg = serde_json::from_str(
      r#"{"type":"pageError","kind":"render","message":"x is\nundefined","stack":"a@main.js:1\n  b@main.js:2\n","componentStack":"\n    at Row\n    at App"}"#,
    )
    .unwrap();
    assert_eq!(
      m.page_error_entry(Some("s1")).unwrap(),
      "page error (render) in session s1: x is undefined\n  a@main.js:1\n  b@main.js:2\n  component stack:\n    at Row\n    at App"
    );
    let m: WebviewMsg = serde_json::from_str(r#"{"type":"pageError","kind":"rejection","message":"boom"}"#).unwrap();
    assert_eq!(m.page_error_entry(None).unwrap(), "page error (rejection): boom");
    let long = WebviewMsg::PageError { kind: "error".into(), message: "é".repeat(9000), stack: None, component_stack: None };
    assert_eq!(long.page_error_entry(None).unwrap().chars().count(), "page error (error): ".len() + 8000);
    assert_eq!(WebviewMsg::ViewFocus.page_error_entry(None), None);
  }

  #[test]
  fn parses_webview_messages() {
    let m: WebviewMsg = serde_json::from_str(r#"{"type":"send","text":"hi"}"#).unwrap();
    assert_eq!(m, WebviewMsg::Send { session_id: None, text: "hi".into(), attachments: vec![], steer: None, client_id: None });
    let m: WebviewMsg = serde_json::from_str(r#"{"type":"stop","sessionId":"s","clientId":"c1"}"#).unwrap();
    assert_eq!(m, WebviewMsg::Stop { session_id: Some("s".into()), client_id: Some("c1".into()) });
    let m: WebviewMsg = serde_json::from_str(r#"{"type":"send","text":"hi","steer":true}"#).unwrap();
    assert!(matches!(m, WebviewMsg::Send { steer: Some(true), .. }));
    let m: WebviewMsg = serde_json::from_str(r#"{"type":"openFile","sessionId":"s","path":"a.ts","line":3}"#).unwrap();
    assert!(matches!(m, WebviewMsg::OpenFile { line: Some(3), .. }));
    let r: WebviewMsg = serde_json::from_str(r#"{"type":"ready"}"#).unwrap();
    assert_eq!(r, WebviewMsg::Ready { patches: false, list_patches: false, text_appends: false, window: false, subagent_patches: false });
    let r: WebviewMsg = serde_json::from_str(r#"{"type":"ready","patches":true}"#).unwrap();
    assert_eq!(r, WebviewMsg::Ready { patches: true, list_patches: false, text_appends: false, window: false, subagent_patches: false });
    assert!(serde_json::to_value(&r).unwrap().get("textAppends").is_none());
    assert!(serde_json::to_value(&r).unwrap().get("subagentPatches").is_none());
    let r: WebviewMsg = serde_json::from_str(r#"{"type":"ready","patches":true,"textAppends":true,"subagentPatches":true}"#).unwrap();
    assert!(matches!(r, WebviewMsg::Ready { patches: true, text_appends: true, subagent_patches: true, .. }));
  }

  #[test]
  fn host_msg_shape() {
    let v = serde_json::to_value(HostMsg::Files { seq: 2, files: vec![] }).unwrap();
    assert_eq!(v, serde_json::json!({ "type": "files", "seq": 2, "files": [] }));
    let v = serde_json::to_value(HostMsg::EditTurnResult { request_id: "r".into(), error: None }).unwrap();
    assert_eq!(v, serde_json::json!({ "type": "editTurnResult", "requestId": "r" }));
    let v = serde_json::to_value(HostMsg::DeleteSessionResult { request_id: "d".into(), undo: true, error: None }).unwrap();
    assert_eq!(v, serde_json::json!({ "type": "deleteSessionResult", "requestId": "d", "undo": true }));
  }
}
