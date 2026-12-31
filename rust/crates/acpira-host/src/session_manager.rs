//! Master of all sessions: live processes, the summary list, the viewers; every
//! webview action enters here.
//!
//! Locking: the manager's own state is one short-held mutex that is never held while a session is locked or while
//! awaiting. A session's `on_change` only marks it dirty; one flush task turns dirty sessions into pushes, serializing a
//! view once for every viewer showing it

mod accounts;
mod agents;
mod branch_pins;
mod bus_peer;
mod changes;
mod dispatch;
mod export;
mod fork;
pub(crate) mod hosts;
mod idle;
mod leases;
mod library;
mod open;
pub mod plugin_api;
mod plugin_views;
mod projects;
pub(crate) mod records;
pub mod storage;
mod unread;
pub mod upkeep;
mod viewers;
mod side_chat;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use serde_json::Value;

use acpira_shared::agent_order::AgentPrefs;
use acpira_shared::inventory::AgentHealth;
use acpira_shared::protocol::{AccountAction, ExportFormat, HostMsg, RawJson, WebviewMsg};
use acpira_shared::settings::HiddenMap;
use acpira_shared::transcript::*;

use crate::accounts::account_manager::{AccountManager, RunInTerminal, Toast};
use crate::accounts::local::LocalAccounts;
use crate::acp::agents::login_path;
use crate::acp::agents::pool::AgentPool;
use crate::acp::probe::probe_controls::ProbeResult;
use crate::acp::agents::registry::AgentRegistry;
use crate::acp::session::errors::error_text;
use crate::acp::session::{AcpSession, CompactionPolicy, StartOutcome};
use crate::acp::transport::cancel::Cancel;
use crate::acp::transport::rpc::BoxFuture;
use crate::bus::{Bus, BusPeer};
use crate::i18n::{t, tp};
use crate::store::session_lease::SessionLeases;
use crate::store::session_search::SessionSearch;
use crate::store::transcript_store::{LogFn, RecordLoadError, SessionPrefs, TranscriptStore, UnreadOp};
use acpira_shared::session_patch::ViewParts;

use self::dispatch::is_execution;
use self::idle::idle_loop;
use self::viewers::flush_loop;

const TRASH_TTL: Duration = Duration::from_secs(30);
/// Under ACPIRA_HOME: one folder per chat (`chat_root`)
const CHATS_DIR: &str = "chats";
const PROBE_INTERVAL: Duration = Duration::from_secs(10);
/// Focus-triggered login shell re-runs are at least this far apart
const LOGIN_PATH_REFRESH: Duration = Duration::from_secs(30);
// How long shutdown waits for agent processes to close and exit; shells escalate to SIGTERM after 3 s, so this stays below it
const DISPOSE_GRACE: Duration = Duration::from_millis(2500);
const INDEX_DEBOUNCE: Duration = Duration::from_millis(400);
const INDEX_MAX_WAIT: Duration = Duration::from_millis(2000);
// Streamed updates coalesce into one push per session at this pace; an idle edge goes out at once
const PUSH_QUANTUM: Duration = Duration::from_millis(16);
// How often a mirrored session (driven by another engine) re-reads its record and checks whether the lease came free
const MIRROR_POLL: Duration = Duration::from_secs(1);
// How long a session another engine holds waits for that engine's pushed view before its record copy is shown. An owner on
// the bus answers a subscription with its whole view within a frame or two; without this wait the record copy (behind
// the live turn, with its "take over" card) flashed first on every switch to a session running elsewhere
const FIRST_PUSH_GRACE: Duration = Duration::from_millis(300);
// How often an engine looks for takeover requests on the sessions it has open
const TAKEOVER_POLL: Duration = Duration::from_millis(500);
// How long a takeover waits for the other engine to let go (it polls every TAKEOVER_POLL, then stops its turn)
const TAKEOVER_WAIT: Duration = Duration::from_secs(10);
// How long a yielding engine gives its cancelled turn to settle before closing the session anyway
const YIELD_SETTLE: Duration = Duration::from_secs(3);
// How long a record edit waits for another engine's short hold on the session (its load, its own edit) to end
const RECORD_HOLD_WAIT: Duration = Duration::from_secs(2);
// Mirror copies count their rev up from here: always rising, always below the 0 a live session starts at
const MIRROR_REV_BASE: i64 = -(1 << 40);
// A live session no viewer shows and with nothing in flight gives its agent process back after this long; opening it
// again resumes the native session (`release_idle`). Claude Code runs one CLI per session (150–300 MB each), so a window
// that went through a dozen conversations otherwise keeps a dozen of them alive until it closes
const IDLE_RELEASE: Duration = Duration::from_secs(20 * 60);
// Background sessions beyond the most recently seen IDLE_KEEP go sooner, once they have sat unseen for IDLE_KEEP_MIN
const IDLE_KEEP: usize = 4;
const IDLE_KEEP_MIN: Duration = Duration::from_secs(2 * 60);
// Closed side chats get a tighter idle budget of their own so they neither displace main sessions from IDLE_KEEP
// nor keep several resident CLI processes alive for 20 minutes after their floating windows close
const IDLE_SIDE_RELEASE: Duration = Duration::from_secs(5 * 60);
const IDLE_SIDE_KEEP: usize = 1;
const IDLE_SIDE_KEEP_MIN: Duration = Duration::from_secs(60);
// How often the idle sessions are looked at
const IDLE_SWEEP: Duration = Duration::from_secs(30);

fn safe_record_text(value: &str) -> String {
  let mut text: String = value.chars().filter(|c| !c.is_control()).take(160).collect();
  if value.chars().count() > 160 {
    text.push('…');
  }
  text
}

pub type Sink = Arc<dyn Fn(HostMsg) + Send + Sync>;

/// Why a session wants the user: a permission card or question appeared, or a turn settled (finished or failed)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionKind {
  Waiting,
  Done,
  Error,
}

#[derive(Debug, Clone)]
pub struct Attention {
  pub session_id: String,
  pub title: String,
  /// The agent's display name
  pub agent: String,
  pub kind: AttentionKind,
  /// The open card's request, the turn's error or its reply's opening (`AcpSession::attention_detail`)
  pub detail: String,
}

pub type AttentionFn = Arc<dyn Fn(Attention) + Send + Sync>;

/// A session's Live Activity changed (`changes.rs` `live_state`)
pub type LiveFn = Arc<dyn Fn(acpira_shared::devices::LiveNote) + Send + Sync>;

/// How long a finished turn must stay settled before it is announced: a queued follow-up starts well within it
const ATTENTION_SETTLE: Duration = Duration::from_millis(1500);

pub struct ManagerDeps {
  pub store: Arc<TranscriptStore>,
  pub log: LogFn,
  pub cwd: Arc<dyn Fn() -> String + Send + Sync>,
  /// The shell has no single workspace and lists sessions by project folder (`ShellEnv.projects`): see `folder_for`
  pub projects: Arc<dyn Fn() -> bool + Send + Sync>,
  pub default_agent: Arc<dyn Fn() -> String + Send + Sync>,
  pub agent_prefs: Arc<dyn Fn() -> AgentPrefs + Send + Sync>,
  pub run_in_terminal: RunInTerminal,
  pub toast: Toast,
  pub accounts: Option<Arc<AccountManager>>,
  pub local_accounts: Option<Arc<LocalAccounts>>,
  pub compaction: Arc<dyn Fn() -> CompactionPolicy + Send + Sync>,
  /// Auto-name external-agent sessions with the built-in fast model after their first turn when the CLI sends no title
  pub auto_title: Arc<dyn Fn() -> bool + Send + Sync>,
  /// Agents whose plan mode answers tool permission requests itself (`acpira.planAutoApprove`)
  pub plan_auto_approve: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
  /// Explicit per-agent overrides for running an agent here in a folder on an SSH host (`acpira.sshLocalAgents`)
  pub ssh_local_agents: Arc<dyn Fn() -> acpira_shared::settings::SshLocalMap + Send + Sync>,
  pub hidden: Arc<dyn Fn() -> HiddenMap + Send + Sync>,
  pub scope: Arc<dyn Fn() -> String + Send + Sync>,
  /// Shared MCP servers handed to every session (`shared_config::mcp_provider`); None in tests that do not need them
  pub shared_mcp: Option<crate::shared_config::McpProvider>,
  /// The plugins' hooks (`plugins::host`), handed to every session; None in tests that do not need them
  pub plugin_hooks: Option<crate::hooks::PluginHooks>,
  /// The plugins' prompt folders for the built-in agent's sessions; None in tests that do not need them
  pub plugin_prompts: Option<crate::hooks::PluginPrompts>,
  pub plugin_runtime: Option<Arc<crate::plugins::runtime::Runtimes>>,
  /// Acpira's own MCP server (`acpira mcp`) for every session request; None without a known executable
  pub host_mcp: Option<crate::host_mcp::HostMcp>,
  /// ACPIRA_HOME: cross-engine session leases live under its `run/leases` (`store::session_lease`)
  pub lease_root: std::path::PathBuf,
  /// Join the engines' push bus under `lease_root` (`bus.rs`); off, sessions another engine owns are polled from disk
  pub bus: bool,
  /// Sessions that need the user or have settled (`watch_attention`); the runtime turns them into sound / system
  /// notifications per the settings, the shell decides whether the user is already looking. None: nobody listens
  pub attention: Option<AttentionFn>,
  /// What the paired phones' Live Activities show, on every change of a running or waiting turn and once when it is
  /// over. None: nobody listens
  pub live: Option<LiveFn>,
  /// SSH hosts (`remote/connections.rs`) for sessions whose folder is on one; None: no remote folders
  pub remote: Option<Arc<crate::remote::connections::Connections>>,
  /// Local shell browser opener (`SidecarPlatform`), for `openBrowser` requests forwarded from SSH host engines
  pub browser: Option<Arc<dyn crate::relay::hub::HostBrowser>>,
}

/// Cap concurrent subagent observations per viewer so stale clients cannot grow unboundedly.
const MAX_OBSERVED_SUBAGENTS: usize = 32;

struct ObservedSubagent {
  session_id: String,
  subagent_id: String,
  epoch: u64,
  last_rev: Option<i64>,
  /// True once a terminal (`running == false`) snapshot has been recorded, so this slot can yield to new live observers.
  settled: bool,
}

#[derive(Default)]
struct ViewerState {
  // A floating window owns a regular viewer, with its own active id and patch base.
  side_views: HashMap<String, Arc<Viewer>>,
  is_side: bool,
  // An in-flight open must not register a subscription after the page has gone away.
  detached: bool,
  /// Set when a floating draft is closed with `discard_empty` before `fork_record` completes.
  discard_on_detach: bool,
  active_id: Option<String>,
  session_list: Option<acpira_shared::sidecar::SessionListScope>,
  last_sessions: Option<Vec<SessionSummary>>,
  /// Opened with `InitialView::Empty`: shows nothing until a session is selected on it
  empty: bool,
  /// Currently observed subagents on this viewer, most recently added last.
  observing: Vec<ObservedSubagent>,
  next_observe_epoch: u64,
}

impl ViewerState {
  fn observe(&mut self, session_id: String, subagent_id: String) -> Option<u64> {
    // Only observe subagents of one session at a time; drop entries from any previous session.
    self.observing.retain(|o| o.session_id == session_id && o.subagent_id != subagent_id);
    if self.observing.len() >= MAX_OBSERVED_SUBAGENTS {
      // Only reclaim already-settled slots; never silently evict an active observer such as a live inspector.
      let evict = self.observing.iter().position(|o| o.settled)?;
      self.observing.remove(evict);
    }
    self.next_observe_epoch = self.next_observe_epoch.wrapping_add(1);
    let epoch = self.next_observe_epoch;
    self.observing.push(ObservedSubagent { session_id, subagent_id, epoch, last_rev: None, settled: false });
    Some(epoch)
  }

  fn unobserve(&mut self, session_id: &str, subagent_id: &str) -> bool {
    let before = self.observing.len();
    self.observing.retain(|o| !(o.session_id == session_id && o.subagent_id == subagent_id));
    self.observing.len() != before
  }

  fn clear_observing(&mut self) {
    self.observing.clear();
  }

  fn observed_for(&self, session_id: &str) -> Vec<(String, u64, Option<i64>)> {
    self
      .observing
      .iter()
      .filter(|o| o.session_id == session_id)
      .map(|o| (o.subagent_id.clone(), o.epoch, o.last_rev))
      .collect()
  }

  fn observed_keys(&self) -> Vec<(String, String)> {
    self.observing.iter().map(|o| (o.session_id.clone(), o.subagent_id.clone())).collect()
  }

  /// Record `rev` as delivered for `key` if still observed in the matching epoch and strictly newer than `last_rev`.
  /// `terminal` must only be true for confirmed terminal nodes (`SubagentState::is_terminal`), never for idle resumable runs.
  fn record_subagent_rev(&mut self, key: &(String, String), rev: i64, terminal: bool, expected_epoch: Option<u64>) -> bool {
    let Some(entry) = self.observing.iter_mut().find(|o| o.session_id == key.0 && o.subagent_id == key.1) else {
      return false;
    };
    if expected_epoch.is_some_and(|e| entry.epoch != e) {
      return false;
    }
    if entry.last_rev.is_some_and(|last| rev <= last) {
      return false;
    }
    entry.last_rev = Some(rev);
    entry.settled = terminal;
    true
  }
}

/// A mirrored session's view as its owner pushes it: rebuilt from the bus frames, then posted like a live view
struct Remote {
  // One line of views per subscription: a page takes the first one whole, then patches
  epoch: u64,
  parts: Option<ViewParts>,
  msg: Option<HostMsg>,
}

/// The facts of the window a viewer belongs to, when one engine serves several: its workspace, whether it is a project
/// shell, and its session scope. A viewer without one (tests, peers' views) reads `ManagerDeps`' engine-wide ones
#[derive(Clone)]
pub struct ViewerShell {
  pub cwd: Arc<dyn Fn() -> String + Send + Sync>,
  pub projects: Arc<dyn Fn() -> bool + Send + Sync>,
  pub scope: Arc<dyn Fn() -> String + Send + Sync>,
}

/// One per webview: its own active session over the shared pool and list
pub struct Viewer {
  id: u64,
  state: parking_lot::Mutex<ViewerState>,
  sink: parking_lot::Mutex<Option<Sink>>,
  shell: Option<ViewerShell>,
  /// The machine the page belongs to: a turn it sends reads that machine's built-in agent settings (`AcpSession::sent_by`)
  sent_from: parking_lot::Mutex<crate::acp::session::SentFrom>,
  /// The sidecar wire (window or peer) this viewer belongs to, for routing `open_browser` back to it
  wire: parking_lot::Mutex<Option<u64>>,
}

impl Viewer {
  pub fn wire(&self) -> Option<u64> {
    *self.wire.lock()
  }

  pub fn set_wire(&self, wire: Option<u64>) {
    *self.wire.lock() = wire;
  }

  pub fn sent_from(&self) -> crate::acp::session::SentFrom {
    self.sent_from.lock().clone()
  }

  pub fn set_sent_from(&self, from: crate::acp::session::SentFrom) {
    *self.sent_from.lock() = from;
  }

  pub fn active_id(&self) -> Option<String> {
    self.state.lock().active_id.clone()
  }

  pub fn subscribe(&self, sink: Sink) {
    *self.sink.lock() = Some(sink);
  }

  fn emit(&self, m: HostMsg) {
    let m = match m {
      HostMsg::Sessions { sessions } => {
        let sessions = self.listed_sessions(sessions);
        let mut st = self.state.lock();
        if st.session_list.is_some() {
          if st.last_sessions.as_ref() == Some(&sessions) {
            return;
          }
          st.last_sessions = Some(sessions.clone());
        }
        HostMsg::Sessions { sessions }
      }
      m => m,
    };
    let sink = self.sink.lock().clone();
    if let Some(s) = sink {
      s(m);
    }
  }
}

struct Trash {
  summary: SessionSummary,
  timer: tokio::task::AbortHandle,
}

/// Summary and live list-dot metadata for one session, used to skip redundant `emit_sessions` / `own_live` rebuilds.
struct SessionListSig {
  summary: SessionSummary,
  marks: (Option<SummaryState>, bool),
  live: Option<SessionLive>,
  wake_at: Option<i64>,
}

/// Last observed per-session metadata from `process_change`, so streaming chunks that leave summary, controls,
/// list marks, and lease membership untouched skip expensive index/list/lease/pool work.
struct SessionChangeMemo {
  epoch: u64,
  learned_controls_rev: Option<u64>,
  pool_ensured: Option<Option<String>>,
  last_running: bool,
  list_sig: Option<SessionListSig>,
  /// What the session's Live Activity was last told to show; none when no turn runs or waits
  live_state: Option<acpira_shared::devices::LiveState>,
}

struct State {
  registry: Arc<AgentRegistry>,
  registry_watch: u64,
  live: HashMap<String, Arc<AcpSession>>,
  index: Vec<SessionSummary>,
  trash: HashMap<String, Trash>,
  viewers: Vec<Arc<Viewer>>,
  // Opening, deleting and restoring the same record run one at a time (including an in-flight agent start).
  loading: HashMap<String, tokio::sync::watch::Receiver<bool>>,
  // Keep a bus-only entry visible until its delete has reached the trash and its undo is ready.
  deleting: HashMap<String, SessionSummary>,
  account_actions: Vec<AccountAction>,
  // A new sign-in or import can supersede a terminal wait even when its shell never reports the terminal closing.
  account_attempts: HashMap<String, Cancel>,
  probed: HashMap<String, ProbeResult>,
  health: HashMap<String, AgentHealth>,
  health_seen: HashMap<String, StartOutcome>,
  was_running: HashSet<String>,
  // Sessions whose turn ended while no viewer showed them; cleared once a viewer lands on one
  unread: HashSet<String>,
  // Marked unread from the row menu: a page already showing one does not clear the mark, only selecting it again does
  kept_unread: HashSet<String>,
  // Attention edges (`watch_attention`): sessions inside a turn, sessions showing a card for the user, and a counter per
  // session so a settle check started for an earlier turn stays quiet once another turn has begun
  was_busy: HashSet<String>,
  was_waiting: HashSet<String>,
  settle_seq: HashMap<String, u64>,
  prefs: SessionPrefs,
  // Local edits awaiting the file lock, in the order they were applied here.
  prefs_edits: Vec<agents::PrefsEdit>,
  /// Pre-tidied `Arc<ModelShapes>` per agent, invalidated whenever `prefs.model_shapes` changes.
  shapes_cache: HashMap<String, Arc<acpira_shared::model_shapes::ModelShapes>>,
  /// Shared `Arc<ModelMemory>` per agent, invalidated whenever `prefs.model_memory` changes.
  memory_cache: HashMap<String, Arc<acpira_shared::model_shapes::ModelMemory>>,
  /// Per-session change-gating memo keyed by session id (`process_change`).
  change_memo: HashMap<String, SessionChangeMemo>,
  // The session list's user categories as last read from (or written to) categories.json
  categories: SessionCategories,
  probe_timer: Option<tokio::task::AbortHandle>,
  touched: HashSet<String>,
  disposed: bool,
  sync_due: Option<(tokio::time::Instant, tokio::time::Instant)>,
  sync_running: bool,
  sync_again: bool,
  dirty: HashMap<String, bool>,
  // Sessions another engine holds the lease of: read-only copies of their record, refreshed until the lease comes free
  mirrors: HashMap<String, Arc<AcpSession>>,
  // Mirrored records that are copies of another machine's session (`remote::host_store`): never opened here
  copies: HashSet<String>,
  // Promotions that have not reached Ready yet must not overwrite the foreign record.
  pending_copies: HashSet<String>,
  // Promotions whose `mark_owned()` ran but whose initial `store.flush` failed; holds stay frozen until flush succeeds.
  unflushed_promotions: HashSet<String>,
  // Promotions that stopped before Ready and gave the copy back: (agent, what the standby shows and the next promotion
  // sends). Only a sign-in action keeps a stalled promotion live instead
  stalled_copies: HashMap<String, (String, crate::acp::session::controls::StalledStart)>,
  // Only selections made here override later streamed copy updates.
  copy_picks: HashMap<String, acpira_shared::transcript::TurnSettings>,
  // Mirrored sessions whose owner pushes their view over the bus (`bus.rs`): shown instead of the record copy, and the
  // pages' actions on them go to the owner
  remote: HashMap<String, Remote>,
  // Fresh mirrors still waiting for their owner's first pushed view (`start_mirror`): true once it came or the grace ended.
  // A page's first view waits for it, or it is the read-only record copy the push replaces a moment later
  first_push: HashMap<String, tokio::sync::watch::Sender<bool>>,
  // Mirrored sessions to re-read on the next poll whatever the record's stamp (their pushed view just ended)
  refresh: HashSet<String>,
  // The list entries of sessions other engines run, per engine (its connection on the bus router): this list shows them
  // as their owner does (working / waiting / failed, title, pin, model …), not only their transcripts
  elsewhere: HashMap<u64, Vec<SessionSummary>>,
  // Owner: subagents another engine's pages observe, with the transcript rev last sent there
  node_watch: HashMap<(String, String), Option<i64>>,
  // Follower: the subagent subscriptions sent for sessions shown read-only, and the transcripts their owners pushed
  node_subs: HashSet<(String, String)>,
  remote_nodes: HashMap<(String, String), (i64, bool, RawJson)>,
  // Since when each live session has been unseen with nothing in flight (`release_idle`)
  idle_since: HashMap<String, tokio::time::Instant>,
  // Released sessions whose old agent process is still closing: reopening one waits for it (`release`)
  closing: HashMap<String, tokio::sync::watch::Receiver<bool>>,
  // Codex MCP startup failure toast texts already shown by this engine (deduped across sessions and resumes)
  mcp_failure_toasts: HashSet<String>,
}

/// A file a page shows, by (session, path)
type StagedKey = (String, std::path::PathBuf);
/// A file `stage_file` read: the (size, mtime ms) it had, and its blob
type StagedFile = ((u64, u64), String);

pub struct SessionManager {
  deps: ManagerDeps,
  state: parking_lot::Mutex<State>,
  pool: Arc<AgentPool>,
  wake: Arc<tokio::sync::Notify>,
  sync_lock: tokio::sync::Mutex<()>,
  // prefs.json writes run one at a time; dispose waits for the ones still in flight
  prefs_writer: tokio::sync::Mutex<()>,
  prefs_saves: parking_lot::Mutex<Vec<tokio::task::JoinHandle<()>>>,
  viewer_seq: std::sync::atomic::AtomicU64,
  // The list as last pushed: most changes (every streamed chunk) leave it as it was, and an identical list is not sent again
  last_sessions: parking_lot::Mutex<Option<Vec<SessionSummary>>>,
  // Extracted conversation text of the saved records, kept between history searches
  search: SessionSearch,
  // Every turn's usage across the saved records, for the usage page (`usage_index.rs`)
  usage: crate::usage_index::UsageIndex,
  // Storage scans and mutating cleanups (`session_manager/storage.rs`)
  storage: storage::StorageCoordinator,
  // The last export per (session, format): an unchanged transcript hands back the same file instead of writing another one.
  // Held across the write, so rapid repeated clicks run one after another and the later ones hit the cache
  exports: tokio::sync::Mutex<HashMap<(String, ExportFormat), (u64, std::path::PathBuf)>>,
  // Files a page asked to see (`stage_file`), by (session, path): the size and mtime they had and the blob they were
  // read into, so an unchanged file is not read again from its (possibly remote) workspace
  staged: parking_lot::Mutex<HashMap<StagedKey, StagedFile>>,
  // One read at a time per (session, path): pages asking at once wait for the first and take its blob
  staging: parking_lot::Mutex<HashMap<StagedKey, Arc<tokio::sync::Mutex<()>>>>,
  // Which sessions this engine has open, visible to every other engine on the machine (`store::session_lease`)
  leases: SessionLeases,
  // Sessions being handed over to another engine right now (a takeover request is being honoured)
  yielding: parking_lot::Mutex<HashSet<String>>,
  // The other engines on this machine: pushes the views of sessions they show, runs the actions they forward
  bus: Bus,
  // Revs of every read-only view this engine shows (record copies, pushed bus views, and live feeds): one monotonic
  // counter and one shared epoch so detaching and reattaching a mirror patches the reader's loaded window.
  mirror_rev: std::sync::atomic::AtomicI64,
  mirror_epoch: u64,
  // In-app agent installs (`acp/agents/installer.rs`), pushed to every webview as `agentInstalls`
  installs: Arc<crate::acp::agents::installer::Installs>,
  // Set once the first probe pass has run, which may be after `init` returned (it follows the login shell)
  first_probe: tokio::sync::watch::Sender<bool>,
  // SSH hosts in remote run: their engines' sessions in this list (`hosts.rs`)
  hosts: hosts::Hosts,
  // Unread marks waiting to reach the shared store, written one batch at a time (`persist_unread`)
  unread_ops: parking_lot::Mutex<UnreadQueue>,
  // What other parts of the engine re-read on another engine's `touch` (`plugins` → the plugin host)
  /// (what another engine touched, the hook it runs)
  touch_hooks: parking_lot::Mutex<Vec<(&'static str, crate::util::Hook)>>,
  me: Weak<SessionManager>,
}

#[derive(Default)]
struct UnreadQueue {
  ops: Vec<UnreadOp>,
  running: bool,
}

impl SessionManager {
  /// Run `f` whenever another engine touches `what` on the bus (a shared file it changed)
  pub fn on_bus_touch(&self, what: &'static str, f: Arc<dyn Fn() + Send + Sync>) {
    self.touch_hooks.lock().push((what, f));
  }

  /// Tell the other engines that `what` changed in the shared store
  pub fn touch_others(&self, what: &str) {
    self.bus.touch(what);
  }

  pub fn new(registry: Arc<AgentRegistry>, deps: ManagerDeps) -> Arc<Self> {
    let mgr = Arc::new_cyclic(|me: &Weak<SessionManager>| {
      let leases = SessionLeases::new(&deps.lease_root, deps.log.clone());
      let usage = crate::usage_index::UsageIndex::new(&deps.lease_root, crate::usage_index::VendorDirs::from_env());
      let bus = Bus::new(&deps.lease_root, deps.log.clone());
      let reg_me = me.clone();
      let env_me = me.clone();
      let install_me = me.clone();
      let installs = crate::acp::agents::installer::Installs::new(Arc::new(move |list| {
        if let Some(m) = install_me.upgrade() {
          m.emit(HostMsg::AgentInstalls { installs: list });
        }
      }));
      let pool = AgentPool::new(
        Arc::new(move || reg_me.upgrade().map(|m| m.registry()).unwrap_or_else(|| Arc::new(AgentRegistry::new(&Value::Null)))),
        deps.log.clone(),
        Some(Arc::new(move |agent: String, account: String| {
          let me = env_me.clone();
          Box::pin(async move {
            let Some(accounts) = me.upgrade().and_then(|m| m.deps.accounts.clone()) else { return Ok(None) };
            if let Some(why) = accounts.unavailable(&agent, &account) {
              return Err(why);
            }
            accounts.spawn_env_for(&agent, &account).await.map_err(|e| e.to_string())
          }) as BoxFuture<_>
        })),
      );
      SessionManager {
        state: parking_lot::Mutex::new(State {
          registry,
          registry_watch: 0,
          live: HashMap::new(),
          index: vec![],
          trash: HashMap::new(),
          viewers: vec![],
          loading: HashMap::new(),
          deleting: HashMap::new(),
          account_actions: vec![],
          account_attempts: HashMap::new(),
          probed: HashMap::new(),
          health: HashMap::new(),
          health_seen: HashMap::new(),
          was_running: HashSet::new(),
          unread: HashSet::new(),
          kept_unread: HashSet::new(),
          was_busy: HashSet::new(),
          was_waiting: HashSet::new(),
          settle_seq: HashMap::new(),
          prefs: SessionPrefs::default(),
          prefs_edits: Vec::new(),
          shapes_cache: HashMap::new(),
          memory_cache: HashMap::new(),
          change_memo: HashMap::new(),
          categories: SessionCategories::default(),
          probe_timer: None,
          touched: HashSet::new(),
          disposed: false,
          sync_due: None,
          sync_running: false,
          sync_again: false,
          dirty: HashMap::new(),
          mirrors: HashMap::new(),
          copies: HashSet::new(),
          pending_copies: HashSet::new(),
          unflushed_promotions: HashSet::new(),
          stalled_copies: HashMap::new(),
          copy_picks: HashMap::new(),
          remote: HashMap::new(),
          first_push: HashMap::new(),
          refresh: HashSet::new(),
          elsewhere: HashMap::new(),
          node_watch: HashMap::new(),
          node_subs: HashSet::new(),
          remote_nodes: HashMap::new(),
          idle_since: HashMap::new(),
          closing: HashMap::new(),
          mcp_failure_toasts: HashSet::new(),
        }),
        deps,
        pool,
        wake: Arc::new(tokio::sync::Notify::new()),
        sync_lock: tokio::sync::Mutex::new(()),
        prefs_writer: tokio::sync::Mutex::new(()),
        prefs_saves: Default::default(),
        viewer_seq: Default::default(),
        last_sessions: Default::default(),
        search: SessionSearch::default(),
        usage,
        storage: Default::default(),
        exports: Default::default(),
        staged: Default::default(),
        staging: Default::default(),
        leases,
        yielding: Default::default(),
        bus,
        mirror_rev: std::sync::atomic::AtomicI64::new(MIRROR_REV_BASE),
        mirror_epoch: crate::acp::session::next_view_epoch(),
        installs,
        first_probe: tokio::sync::watch::Sender::new(false),
        hosts: Default::default(),
        unread_ops: Default::default(),
        touch_hooks: Default::default(),
        me: me.clone(),
      }
    });
    // A record another engine is driving is never overwritten from here (a stale copy of a session open in two engines)
    let guard_me = mgr.me.clone();
    mgr.deps.store.set_write_guard(Arc::new(move |id: &str| guard_me.upgrade().is_none_or(|m| !m.leases.held_elsewhere(id) && !m.state.lock().pending_copies.contains(id))));
    mgr.watch_takeovers();
    if mgr.deps.bus {
      let peer: Weak<dyn BusPeer> = mgr.me.clone();
      mgr.bus.start(peer);
    }
    if let Some(a) = &mgr.deps.accounts {
      let me = mgr.me.clone();
      a.subscribe(Arc::new(move |accounts| {
        if let Some(m) = me.upgrade() {
          m.emit(HostMsg::Accounts { accounts });
        }
      }));
      // A plugin account now starts differently (a renewed credential) or is gone: a session on it reopens when nothing
      // is in flight, the way it does on an updated adapter, so the agent reads the new sign-in; one held up by
      // background work reopens before the user's next prompt instead. Warm processes made with the old variables go too
      let me = mgr.me.clone();
      a.on_rotated(Arc::new(move |changed| {
        let Some(m) = me.upgrade() else { return };
        for s in m.live_sessions().into_iter().filter(|s| s.account_id().is_some_and(|a| changed.iter().any(|(_, id)| *id == a))) {
          if s.status() == SessionStatus::AuthRequired
            && m.deps.accounts.as_ref().is_some_and(|a| a.default_for(&s.agent).is_some())
          {
            tokio::spawn(async move {
              let _ = s.reconnect().await;
            });
          } else {
            s.credential_rotated();
          }
        }
        // Warm processes are dropped whether or not a session runs on the account now
        for agent in changed.iter().map(|(agent, _)| agent).collect::<HashSet<_>>() {
          m.pool.invalidate(Some(agent));
        }
      }));
      let me = mgr.me.clone();
      a.on_lock_change(Arc::new(move || {
        if let Some(m) = me.upgrade() {
          m.emit_agents();
        }
      }));
    }
    if let Some(l) = &mgr.deps.local_accounts {
      let me = mgr.me.clone();
      l.subscribe(Arc::new(move || {
        if let Some(m) = me.upgrade() {
          m.emit_agents();
        }
      }));
    }
    // A plugin's `prompt` hook sends a prompt to another agent: a new session for it, here. The plugins' commands
    // changed: every open session's menu shows them
    if let Some(rt) = &mgr.deps.plugin_runtime {
      let menus = mgr.me.clone();
      rt.on_contributed(Arc::new(move || {
        if let Some(m) = menus.upgrade() {
          for s in m.live_sessions() {
            s.republish();
          }
        }
      }));
      let me = mgr.me.clone();
      rt.set_redirect(Arc::new(move |r| {
        let me = me.clone();
        Box::pin(async move {
          match me.upgrade() {
            Some(m) => m.redirect_prompt(r).await.map_err(|e| error_text(&e)),
            None => Err("the engine is closing".into()),
          }
        })
      }));
      let views_me = mgr.me.clone();
      rt.surfaces().set_view_listener(Arc::new(move |ev| {
        if let Some(m) = views_me.upgrade() {
          m.on_plugin_view_event(ev);
        }
      }));
    }
    let reg = mgr.registry();
    mgr.watch_registry(&reg);
    let weak = mgr.me.clone();
    tokio::spawn(async move { flush_loop(weak).await });
    let weak = mgr.me.clone();
    tokio::spawn(async move { idle_loop(weak).await });
    let weak = mgr.me.clone();
    tokio::spawn(async move { upkeep::upkeep_loop(weak).await });
    let weak = mgr.me.clone();
    tokio::spawn(async move { upkeep::usage_warmup(weak).await });
    mgr
  }

  fn log(&self, line: &str) {
    (self.deps.log)(line);
  }

  fn log_login_path(&self) {
    let added = login_path::added();
    if !added.is_empty() {
      self.log(&format!("PATH from the login shell adds: {}", added.join(":")));
    }
  }

  fn record_load_message(&self, id: &str, error: &RecordLoadError) -> String {
    let reason = match error {
      RecordLoadError::InvalidId => t("host.recordInvalidIdReason"),
      RecordLoadError::Missing => t("host.recordMissingReason"),
      RecordLoadError::StoreUnavailable => t("host.recordStoreUnavailableReason"),
      RecordLoadError::Unreadable { reason } => {
        let reason = safe_record_text(reason);
        tp("host.recordUnreadableReason", &[("error", &reason)])
      }
      RecordLoadError::Corrupt { reason } => {
        let reason = safe_record_text(reason);
        tp("host.recordCorruptReason", &[("error", &reason)])
      }
      RecordLoadError::IdMismatch { actual } => {
        let actual = safe_record_text(actual);
        tp("host.recordMismatchReason", &[("actual", &actual)])
      }
    };
    self.record_failure_message(id, error.code(), &reason)
  }

  fn record_failure_message(&self, id: &str, code: &str, reason: &str) -> String {
    let short_id: String = id.chars().take(12).collect();
    let session = if short_id.len() < id.len() { format!("{short_id}…") } else { short_id };
    tp("host.recordLoadFailed", &[("reason", reason), ("code", code), ("id", &session)])
  }

  fn notify_record_load_failure(&self, id: &str, error: &RecordLoadError) {
    self.log(&format!("session {id}: {} ({})", error.code(), error.detail()));
    (self.deps.toast)("error", &self.record_load_message(id, error));
  }

  pub fn registry(&self) -> Arc<AgentRegistry> {
    self.state.lock().registry.clone()
  }

  pub fn store(&self) -> &Arc<TranscriptStore> {
    &self.deps.store
  }

  pub async fn init(self: &Arc<Self>) {
    // Whatever a crashed host left in the trash had its undo window closed with it
    self.deps.store.sweep_trash(TRASH_TTL).await;
    let index = self.deps.store.load_index().await.unwrap_or_default();
    let prefs = self.deps.store.load_prefs().await;
    let categories = self.deps.store.load_categories().await;
    {
      let mut st = self.state.lock();
      st.index = index;
      // Unread marks are shared and outlive engines: a reply that came in before a restart still shows its dot
      st.unread = prefs.unread.iter().cloned().collect();
      st.prefs = prefs;
      st.shapes_cache.clear();
      st.memory_cache.clear();
      st.categories = categories;
    }
    if (self.deps.projects)() {
      self.seed_projects().await;
    }
    self.backfill_models();
    // The login shell's PATH decides where CLIs are found, and running the user's rc files takes a while (~0.6 s for an
    // oh-my-zsh setup, up to `FIRST_WAIT`). Nothing the first window shows needs it: a stored session is shown from its
    // record and a fresh one before its agent starts, so init (and with it the engine's handshake) does not wait for the
    // shell. Agent lookups wait for the run instead (`AgentRegistry::locate`) and the first probe pass follows it in the
    // background; until then `available` is unknown, which pages treat as available. With no shell to wait for (turned
    // off, or already run in this process) the first pass is cheap and still lands before init returns
    login_path::start();
    // A background npm lookup that finds a newer adapter: probe again so the update is offered at once
    let me = self.me.clone();
    tokio::spawn(async move {
      let mut found = crate::acp::agents::npm_latest::found_newer();
      while found.changed().await.is_ok() {
        let Some(m) = me.upgrade() else { return };
        m.reprobe().await;
      }
    });
    if login_path::is_ready() {
      self.log_login_path();
      self.registry().probe_all().await;
      self.first_probe.send_replace(true);
      self.schedule_probe();
    } else {
      let me = self.me.clone();
      tokio::spawn(async move {
        let in_time = login_path::ready_within_first_wait().await;
        let Some(m) = me.upgrade() else { return };
        if in_time {
          m.log_login_path();
        } else {
          // A slow rc file: the first pass goes ahead with the inherited PATH and the run's directories count once it ends
          let me = m.me.clone();
          tokio::spawn(async move {
            login_path::ready().await;
            if let Some(m) = me.upgrade() {
              m.log_login_path();
              m.reprobe().await;
            }
          });
        }
        m.registry().probe_all().await;
        m.first_probe.send_replace(true);
        // Init went out before this first pass, which notifies nobody of itself
        m.emit_agents();
        m.schedule_probe();
      });
    }
    if let Some(a) = self.deps.accounts.clone() {
      tokio::spawn(async move {
        a.sync_local(None).await;
        a.refresh_quotas(None, false).await;
      });
    }
    if let Some(l) = self.deps.local_accounts.clone() {
      tokio::spawn(async move { l.refresh(None, false).await });
    }
    // Warming starts now either way: its binary lookup waits for the shell itself, and the first session takes the
    // process while it is still warming (`AgentPool::take`)
    let agent = self.default_agent();
    self.warm(&agent, None);
    self.start_hosts();
  }

  fn live_sessions(&self) -> Vec<Arc<AcpSession>> {
    self.state.lock().live.values().cloned().collect()
  }

  /// The engine watchdog's look (`Engine::watch_for_wedge`): the manager's state, or the core of a session open here
  /// (live or mirrored), that stayed locked for all of `wait`. None of them is held across an await, so a hold that long
  /// is a blocking call that is not coming back
  pub fn stuck_lock(&self, wait: Duration) -> Option<String> {
    let sessions: Vec<Arc<AcpSession>> = match self.state.try_lock_for(wait) {
      Some(st) => st.live.values().chain(st.mirrors.values()).cloned().collect(),
      None => return Some("the session manager's state".into()),
    };
    sessions.iter().find(|s| s.core.try_lock_for(wait).is_none()).map(|s| format!("session {}'s core", s.id))
  }

  /// A session open in this engine, for callers outside the manager (a relay grant in the engine tests)
  pub fn live_session(&self, id: &str) -> Option<Arc<AcpSession>> {
    self.live(id)
  }

  fn live(&self, id: &str) -> Option<Arc<AcpSession>> {
    self.state.lock().live.get(id).cloned()
  }

}

fn session_id_of(m: &WebviewMsg) -> Option<String> {
  use WebviewMsg as W;
  match m {
    W::Send { session_id, .. }
    | W::Stop { session_id, .. }
    | W::SetMode { session_id, .. }
    | W::SetConfig { session_id, .. }
    | W::SelectAccount { session_id, .. }
    | W::AddAccount { session_id, .. }
    | W::RemoveAccount { session_id, .. }
    | W::UnlockCredentials { session_id, .. }
    | W::RefreshQuota { session_id, .. }
    | W::InstallAgent { session_id, .. }
    | W::CancelInstall { session_id, .. }
    | W::InstallInTerminal { session_id, .. }
    | W::Compact { session_id }
    | W::Login { session_id, .. }
    | W::Retry { session_id }
    | W::RetryTurn { session_id }
    | W::Reconnect { session_id }
    | W::TakeOverSession { session_id, .. }
    | W::OpenInEditor { session_id } => session_id.clone(),
    W::Permission { session_id, .. }
    | W::Answer { session_id, .. }
    | W::PluginCard { session_id, .. }
    | W::PluginMenu { session_id, .. }
    | W::BuildPlan { session_id, .. }
    | W::OpenPlan { session_id, .. }
    | W::SideChat { session_id, .. }
    | W::ForkSession { session_id, .. }
    | W::ObserveSubagent { session_id, .. }
    | W::UnobserveSubagent { session_id, .. }
    | W::CancelSubagent { session_id, .. }
    | W::StopAsyncTask { session_id, .. }
    | W::StopCommand { session_id, .. }
    | W::Goal { session_id, .. }
    | W::Dequeue { session_id, .. }
    | W::SendQueued { session_id, .. }
    | W::SteerQueued { session_id, .. }
    | W::EditQueued { session_id, .. }
    | W::OpenFile { session_id, .. }
    | W::OpenBlob { session_id, .. }
    | W::ImageBlob { session_id, .. }
    | W::StageFile { session_id, .. }
    | W::ImportNativeSession { session_id, .. } => Some(session_id.clone()),
    _ => None,
  }
}

/// A pushed view as this engine posts it: the owner's head with this engine's rev, the whole view spliced from the turns
fn remote_view(
  id: &str,
  head: &serde_json::value::RawValue,
  rev: i64,
  epoch: u64,
  turns: Vec<Box<serde_json::value::RawValue>>,
  last: Option<acpira_shared::session_patch::LastTurnParts>,
) -> Option<(ViewParts, HostMsg)> {
  let mut v: Value = serde_json::from_str(head.get()).ok()?;
  // The head comes from another engine: not an object gives None instead of a panic in `IndexMut`
  v.as_object_mut()?.insert("rev".to_owned(), Value::from(rev));
  let running = v["running"].as_bool().unwrap_or(false);
  let head = serde_json::value::to_raw_value(&v).ok()?;
  let parts = ViewParts(Arc::new(acpira_shared::session_patch::ViewPartsData { id: id.to_owned(), epoch, rev, head, turns, last }));
  let msg = HostMsg::Session { session: acpira_shared::protocol::ViewJson::of(parts.clone()), evicted: Vec::new(), running, parts: Some(parts.clone()) };
  Some((parts, msg))
}

/// What a page may do on a session another engine owns: everything that acts on the session itself, but not what moves
/// it here (take over, login) or binds it to this engine's accounts
fn is_forwarded(m: &WebviewMsg) -> bool {
  use WebviewMsg as W;
  (is_execution(m) && !matches!(m, W::TakeOverSession { .. } | W::Login { .. } | W::SelectAccount { .. } | W::Reconnect { .. }))
    || matches!(m, W::CancelSubagent { .. })
}

fn lower_first(s: &str) -> String {
  let mut c = s.chars();
  match c.next() {
    Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
    None => String::new(),
  }
}

#[cfg(test)]
mod viewer_observe_tests {
  use super::*;

  #[test]
  fn historical_burst_never_evicts_active_observer() {
    let mut v = ViewerState::default();
    let insp_epoch = v.observe("s1".into(), "inspector".into()).expect("inspector slot");
    for i in 0..MAX_OBSERVED_SUBAGENTS {
      let _ = v.observe("s1".into(), format!("hist-{i}"));
    }
    for i in 0..MAX_OBSERVED_SUBAGENTS {
      v.unobserve("s1", &format!("hist-{i}"));
    }
    assert_eq!(v.observed_keys(), vec![("s1".into(), "inspector".into())]);
    assert!(v.record_subagent_rev(&("s1".into(), "inspector".into()), 2, false, Some(insp_epoch)));
  }

  #[test]
  fn settled_entry_yields_slot_when_cap_is_full_unless_resumed() {
    let mut v = ViewerState::default();
    let first = v.observe("s1".into(), "node-0".into()).unwrap();
    // Terminal marks it reclaimable, while a subsequent non-terminal update clears settled and protects it again.
    assert!(v.record_subagent_rev(&("s1".into(), "node-0".into()), 1, true, Some(first)));
    assert!(v.record_subagent_rev(&("s1".into(), "node-0".into()), 2, false, Some(first)));
    for i in 1..MAX_OBSERVED_SUBAGENTS {
      assert!(v.observe("s1".into(), format!("live-{i}")).is_some());
    }
    assert!(v.observe("s1".into(), "overflow".into()).is_none());
    assert!(v.observed_keys().iter().any(|(_, id)| id == "node-0"));
    assert!(v.record_subagent_rev(&("s1".into(), "node-0".into()), 3, true, Some(first)));
    // Once terminal again, the slot yields to the next live observer.
    assert!(v.observe("s1".into(), "live-extra".into()).is_some());
    let keys = v.observed_keys();
    assert!(!keys.iter().any(|(_, id)| id == "node-0"));
    assert!(keys.iter().any(|(_, id)| id == "live-extra"));
  }
}
