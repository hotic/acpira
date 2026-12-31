//! First-class subagent nodes for one session: per-dialect
//! normalization (RFD / claude native sessions, Devin's nested cognition.ai updates, Claude legacy Agent, Kimi's
//! receipt), lifecycle, early-update buffering and record round trips. All mutations are synchronous. Nodes are found
//! through peer-id → node-id maps; the root transcript is reached through `RouteCtx`

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value, value::RawValue};

use acpira_shared::num::Num;
use acpira_shared::protocol::RawJson;
use acpira_shared::session_patch::{LiveTurns, Reuse, raw as raw_json};
use acpira_shared::subagents::{
  StateSource, SubagentControls, SubagentCore, SubagentHarness, SubagentPeer, SubagentRecord, SubagentState, SubagentSummary,
  SubagentUsage, SubagentVisibility,
};
use acpira_shared::transcript::{
  AgentBlock, AgentTurn, PermissionBlock, QuestionBlock, ToolCallBlock, ToolContent, ToolKind, ToolStatus, Turn, TurnStop, UserTurn,
  encode_for_view,
};

use crate::acp::transcript::normalize::{
  Log, NormalizeState, ToolCtx, activity_of, async_task_live, empty_tool, end_turn, find_tool_mut, latest_step, live_activity,
};
use crate::acp::transcript::restore_turns::restore_interrupted_turns;
use crate::acp::vendors::claude_workflow_log::LogWindow;
use crate::i18n::t;
use crate::store::record::{SubagentPart, turn_parts};
use crate::util::{ms_of_iso, now_iso, now_ms, random_uuid};

mod antigravity;
mod child_stream;
mod fusion;
mod orchestrator;
mod root_stream;
mod summoned;
mod workflow;

pub use fusion::native_sidekick_call;

const ORPHAN_MAX_IDS: usize = 8;
const ORPHAN_MAX_UPDATES: usize = 64;
/// How far around its announce / end a resumed run's log window reaches: the CLI writes the resume prompt just before the
/// adapter announces the run, and the run's last lines just before its terminal word
const RESUMED_LOG_SLACK_MS: i64 = 2000;
/// Root `SendMessage` calls remembered until the run they resume is announced or their result arrives
const SEND_CALLS_MAX: usize = 16;

/// A transcript's newest still-running command row of `tool_call_id` and its verbatim command text
pub(crate) fn find_running_command<'a>(turns: impl DoubleEndedIterator<Item = &'a Turn>, tool_call_id: &str) -> Option<String> {
  turns.rev().filter_map(Turn::as_agent).flat_map(|t| t.blocks.iter().rev()).find_map(|b| match b {
    AgentBlock::ToolCall(tool)
      if tool.id == tool_call_id
        && tool.kind == ToolKind::Execute
        && matches!(tool.status, ToolStatus::Pending | ToolStatus::InProgress)
        && tool.target_mono == Some(true) =>
    {
      tool.target.clone()
    }
    _ => None,
  })
}

/// What routing may touch on the root side: the anchor turn index and the root transcript itself
pub struct RouteCtx<'a> {
  pub turn_index: usize,
  pub root_turns: &'a mut Vec<Turn>,
}

impl RouteCtx<'_> {
  fn root_tool(&mut self, id: &str) -> Option<&mut ToolCallBlock> {
    find_tool_mut(self.root_turns, id)
  }

  /// A stand-in delegation row at the live root turn's tail, for a root child whose launch call never reached the
  /// stream: claude-agent-acp 0.93.0 keeps native `Agent` / `Task` calls out of the parent transcript, so without it the
  /// child has no delegation point and renders after the whole turn. Skipped when a root row already names the node
  fn place_anchor(&mut self, node: &str, title: Option<String>) {
    let linked = self
      .root_turns
      .iter()
      .filter_map(Turn::as_agent)
      .flat_map(|t| &t.blocks)
      .any(|b| matches!(b, AgentBlock::ToolCall(tc) if tc.subagent_id.as_deref() == Some(node)));
    if linked {
      return;
    }
    let Some(Turn::Agent(turn)) = self.root_turns.get_mut(self.turn_index) else { return };
    let now = now_ms();
    let anchor = AgentBlock::ToolCall(ToolCallBlock {
      id: anchor_id(node),
      verb_key: Some("verb.delegate".into()),
      verb: t("verb.delegate"),
      target: title,
      status: ToolStatus::Completed,
      started_at: Some(now),
      ended_at: Some(now),
      subagent_id: Some(node.to_owned()),
      ..empty_tool(String::new())
    });
    // Never splice a stand-in anchor after a still-streaming prose block: doing so splits the next chunk into a
    // second TextBlock and can tear a Markdown link in half
    if matches!(turn.blocks.last(), Some(AgentBlock::Text(tb)) if tb.streaming == Some(true)) {
      turn.blocks.insert(turn.blocks.len() - 1, anchor);
    } else {
      turn.blocks.push(anchor);
    }
  }

  /// The node's real launch row linked: its stand-in goes, so the delegation sits where the call was
  fn drop_anchor(&mut self, node: &str) {
    let id = anchor_id(node);
    for turn in self.root_turns.iter_mut().filter_map(Turn::as_agent_mut) {
      turn.blocks.retain(|b| !matches!(b, AgentBlock::ToolCall(tc) if tc.id == id));
    }
  }
}

fn anchor_id(node: &str) -> String {
  format!("subagent:{node}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
  Claude,
  Devin,
  /// An agent of a Claude dynamic workflow (`claude_workflow.rs`)
  Workflow,
  /// A round of Devin Fusion's sidekick (`fusion.rs`)
  Fusion,
  /// A droid `Task` whose child runs as a session of its own, named on the call (`link_child_session`)
  Droid,
  /// An Antigravity (`agy`) `/swarm` worker or `invoke_subagent` child (`antigravity.rs`)
  Antigravity,
  /// A round of an Antigravity orchestrator's execution model (`orchestrator.rs`)
  Orchestrator,
}

struct PendingDelegation {
  tool_call_id: String,
  title: Option<String>,
  task: Option<String>,
}

struct PendingLaunch {
  tool_call_id: String,
  model: Option<String>,
  title: Option<String>,
}

struct Node {
  id: String,
  parent_id: Option<String>,
  turn_index: u64,
  visibility: SubagentVisibility,
  title: Option<String>,
  task: Option<String>,
  role: Option<String>,
  status: SubagentState,
  state_source: StateSource,
  cancel: bool,
  cancel_requested: bool,
  background: bool,
  announced_at: i64,
  ended_at: Option<i64>,
  model: Option<String>,
  usage: Option<(f64, f64)>,
  peer: SubagentPeer,
  tool_count: u64,
  result: Option<String>,
  meta: Option<Value>,
  dialect: Option<Dialect>,
  /// The async task id of the workflow run a workflow agent belongs to (connection-local, never persisted)
  workflow: Option<String>,
  /// A child Acpira runs itself in another CLI (`acp/session/relay.rs`); its process is the session's, not the parent agent's
  harness: Option<SubagentHarness>,
  state: NormalizeState,
  rev: i64,
  cached: Option<(i64, SubagentSummary)>,
  /// Cached serialized own turns (`state.turns`), keyed by `rev`
  cached_own: Option<(i64, LiveTurns)>,
  /// Cached serialized task prompt turn, keyed by task text
  cached_task: Option<(String, Arc<RawValue>)>,
  /// Cached combined transcript fragments (`LiveTurns`) keyed by `(summed_rev, round_count)`
  cached_live: Option<(i64, usize, Arc<LiveTurns>)>,
  /// Cached serialized transcript array (`HostMsg::Subagent.turns`) keyed by `(summed_rev, round_count)`
  cached_transcript: Option<(i64, usize, RawJson)>,
  /// Incremental turn/block JSON reuse for this node's own turns
  transcript_reuse: Reuse,
  restored: bool,
  late_logged: bool,
  /// A `SendMessage` resume of a Claude native child (`resumed_task`): claude-agent-acp drops the run's own updates, so
  /// its transcript is read from the child's sidechain log until the wire proves otherwise
  resumed: bool,
  /// Some of that log has landed: a late wire copy of the same run is no longer applied
  log_fed: bool,
  /// A resumed run the adapter never announced (`open_unannounced_resume`): nothing on the wire ends it, so the end
  /// of its stretch of the sidechain log does (`log_run_ended`)
  log_ends: bool,
  /// Antigravity match key (`swarm:<name>` or `role:<role>`) linking a root launch call to its disk conversation id
  agy_key: Option<String>,
  /// Antigravity swarm worker parked on the board (`wake_mode: "mentions" | "anything"`) while still alive
  agy_waiting: bool,
  /// Single-line preview of an Antigravity worker's latest board post, shown while parked with no open tool call
  agy_note: Option<String>,
  /// Transcript `step_index` of the last settled idle turn for an alive non-swarm Antigravity child (connection-local)
  agy_settled_step: Option<u64>,
}

impl Node {
  /// Alive Antigravity swarm worker currently parked on its board with no in-flight tool call
  pub(super) fn is_idle(&self) -> bool {
    self.status == SubagentState::Running && self.agy_waiting && live_activity(&self.state.turns).is_none()
  }

  /// Incrementally encode this node's own turns inside `encode_for_view`, caching by `rev`.
  fn encode_own_turns(&mut self) -> &LiveTurns {
    if self.cached_own.as_ref().is_some_and(|(rev, _)| *rev != self.rev) {
      self.cached_own = None;
    }
    let (_, turns) = self.cached_own.get_or_insert_with(|| {
      let live = match self.state.turns.split_last_mut() {
        Some((last, before)) => self.transcript_reuse.encode(before, Some(last)),
        None => self.transcript_reuse.encode(&[], None),
      };
      self.transcript_reuse.keep_turns(live.clone());
      (self.rev, live)
    });
    turns
  }

  /// Encode this node's task prompt turn once inside `encode_for_view`.
  fn encode_task(&mut self) -> Option<Arc<RawValue>> {
    let task = self.task.as_deref()?;
    if let Some((cached, raw)) = &self.cached_task
      && cached == task
    {
      return Some(raw.clone());
    }
    let raw: Arc<RawValue> = Arc::from(raw_json(&Turn::User(UserTurn { text: task.to_owned(), ..Default::default() })));
    self.cached_task = Some((task.to_owned(), raw.clone()));
    Some(raw)
  }
}

/// A root `SendMessage` call: an AIR client gets its first report without input and later ones without the tool name
/// (claude-agent-acp 0.84.0 `ChangedMetaFilter`), so the call is known by id once it named itself
struct SendCall {
  call: String,
  /// The agent it names (`to`), once the input arrived
  to: Option<String>,
  /// What it told the agent: the task of the run it resumes
  message: Option<String>,
}

/// The task id of a resumed native child run: claude-agent-acp announces the run a `SendMessage` starts on a finished
/// child as `<taskId>:generation:<n>` (n ≥ 2; source 0.83.0 `native-subagents.js` `nextChildSessionId`). Its updates
/// still name the first run's `parentToolUseId`, which the adapter routes to that finished first run and drops (stderr
/// "ignoring late update for terminal subagent"; observed 2026-10-11, 0.83.0, source unchanged in 0.89.1)
fn resumed_task(peer_session: &str) -> Option<&str> {
  let (task, n) = peer_session.split_once(":generation:")?;
  (!task.is_empty() && n.parse::<u32>().is_ok_and(|n| n >= 2)).then_some(task)
}

/// What `session/workflow_logs.rs` reads for one node: its log, whether it still runs, and the window of its own lines
pub struct LogTarget {
  pub node: String,
  pub agent_id: String,
  pub running: bool,
  pub window: Option<LogWindow>,
}

fn terminal(s: SubagentState) -> bool {
  s.is_terminal()
}

fn rec(v: Option<&Value>) -> Option<&Map<String, Value>> {
  v.and_then(Value::as_object)
}

fn s(v: Option<&Value>) -> Option<String> {
  v.and_then(Value::as_str).filter(|x| !x.is_empty()).map(str::to_owned)
}

/// Any block at all: a node starts with one empty agent turn
fn has_content(turns: &[Turn]) -> bool {
  turns.iter().any(|t| t.as_agent().is_none_or(|a| !a.blocks.is_empty()))
}

fn tool_count(turns: &[Turn]) -> u64 {
  turns.iter().filter_map(Turn::as_agent).map(|t| t.blocks.iter().filter(|b| matches!(b, AgentBlock::ToolCall(_))).count() as u64).sum()
}

fn state_name(st: SubagentState) -> &'static str {
  match st {
    SubagentState::Running => "running",
    SubagentState::Completed => "completed",
    SubagentState::Failed => "failed",
    SubagentState::Cancelled => "cancelled",
    SubagentState::Disconnected => "disconnected",
  }
}

pub struct SubagentTree {
  nodes: Vec<Node>,
  by_session: HashMap<String, String>,
  by_agent: HashMap<String, String>,
  by_tool: HashMap<String, String>,
  tool_owner: HashMap<String, String>,
  pending_delegations: Vec<PendingDelegation>,
  pending_launches: HashMap<String, PendingLaunch>,
  orphans: HashMap<String, Vec<Value>>,
  orphan_order: Vec<String>,
  orphan_logged: bool,
  log: Log,
  child_ctx: ToolCtx,
  /// Node ids that went terminal since the last drain: the session closes their pending cards
  pub terminal_events: Vec<String>,
  /// The adapter drops resumed native runs (`resumed_task`): read them from the sidechain log (`Vendor::resumed_child_logs`)
  resumed_logs: bool,
  /// Root `SendMessage` calls not yet tied to the run they resume
  send_calls: Vec<SendCall>,
  /// The model and reasoning effort of the agent's own sidekick (`fusion.rs`), as the session's model pair names them
  native_sidekick: (Option<String>, Option<String>),
  /// The execution model's name while the session runs an Antigravity orchestrator (`orchestrator.rs`)
  orchestrator: Option<String>,
  /// The orchestrator's hand-off calls (`exit_plan_mode` / `enter_plan_mode`) and the round each opened or ended: the
  /// relay stands in for their rows
  relay_calls: HashMap<String, String>,
  /// Child session ids a delegation named since the last drain, for the session to load (`take_child_loads`)
  child_loads: Vec<String>,
}

#[derive(serde::Serialize)]
pub struct RecordRef<'a> {
  #[serde(flatten)]
  pub core: SubagentCore,
  pub turns: &'a [Turn],
  pub rev: i64,
}

/// One round of a summoned thread, the latest one (`relay_latest`)
#[derive(Debug, Clone)]
pub struct RelayRound {
  pub node: String,
  pub harness: SubagentHarness,
  /// The persona's name
  pub persona: Option<String>,
  /// The summoned agent's own session id
  pub native: Option<String>,
  pub state: SubagentState,
}

/// A summoned round's node (`relay_open`)
pub struct RelayOpen {
  pub parent: Option<String>,
  pub turn_index: usize,
  pub harness: SubagentHarness,
  pub role: String,
  pub title: String,
  pub task: String,
  pub model: Option<String>,
}

pub enum Route {
  Consumed,
  Root,
}

impl SubagentTree {
  pub fn new(log: Log, child_ctx: ToolCtx, records: Option<Vec<SubagentRecord>>, updated_at: Option<&str>, resumed_logs: bool) -> Self {
    let at = updated_at.map(str::to_owned).unwrap_or_else(now_iso);
    let mut tree = SubagentTree {
      nodes: vec![],
      by_session: HashMap::new(),
      by_agent: HashMap::new(),
      by_tool: HashMap::new(),
      tool_owner: HashMap::new(),
      pending_delegations: vec![],
      pending_launches: HashMap::new(),
      orphans: HashMap::new(),
      orphan_order: vec![],
      orphan_logged: false,
      log,
      child_ctx,
      terminal_events: vec![],
      resumed_logs,
      send_calls: vec![],
      native_sidekick: (None, None),
      orchestrator: None,
      relay_calls: HashMap::new(),
      child_loads: vec![],
    };
    for r in records.unwrap_or_default() {
      let mut c = r.core;
      let was_running = c.state == SubagentState::Running;
      // A record from before the sidechain read still names its log through the peer id; a run the adapter never
      // announced has no peer session at all, only its log
      let resumed = resumed_logs
        && (c.peer.session_id.as_deref().and_then(resumed_task).is_some()
          || (c.visibility == SubagentVisibility::Session && c.peer.session_id.is_none() && c.peer.sidechain_id.is_some()));
      if resumed && c.peer.sidechain_id.is_none() {
        c.peer.sidechain_id = c.peer.session_id.as_deref().and_then(resumed_task).map(str::to_owned);
      }
      let mut state = tree.child_state();
      state.turns = restore_interrupted_turns(r.turns, &at);
      tree.nodes.push(Node {
        id: c.id,
        parent_id: c.parent_id,
        turn_index: c.turn_index,
        visibility: c.visibility,
        title: c.title,
        task: c.task,
        role: c.role,
        status: if was_running { SubagentState::Disconnected } else { c.state },
        state_source: if was_running { StateSource::Local } else { c.state_source },
        cancel: c.controls.cancel,
        cancel_requested: c.cancel_requested == Some(true),
        background: c.background == Some(true),
        announced_at: c.announced_at,
        ended_at: if was_running { Some(ms_of_iso(&at).filter(|x| *x != 0).unwrap_or_else(now_ms)) } else { c.ended_at },
        model: c.model,
        usage: c.usage.map(|u| (u.used.0, u.size.0)),
        peer: c.peer,
        tool_count: c.tool_count,
        result: c.result,
        meta: None,
        dialect: None,
        workflow: None,
        harness: c.harness,
        state,
        rev: r.rev.unwrap_or(1),
        cached: None,
        cached_own: None,
        cached_task: None,
        cached_live: None,
        cached_transcript: None,
        transcript_reuse: Reuse::default(),
        restored: true,
        late_logged: false,
        resumed,
        log_fed: false,
        log_ends: false,
        agy_key: None,
        agy_waiting: false,
        agy_note: None,
        agy_settled_step: None,
      });
    }
    tree.reindex();
    tree
  }

  fn log(&self, line: &str) {
    (self.log)(line);
  }

  fn child_state(&self) -> NormalizeState {
    NormalizeState { ctx: self.child_ctx.clone(), log: Some(self.log.clone()), ..Default::default() }
  }

  pub fn len(&self) -> usize {
    self.nodes.len()
  }

  pub fn is_empty(&self) -> bool {
    self.nodes.is_empty()
  }

  /// Some subagent (a background workflow agent or a summoned child included) is still working
  pub fn any_running(&self) -> bool {
    self.nodes.iter().any(|n| n.status == SubagentState::Running)
  }

  fn idx(&self, id: &str) -> Option<usize> {
    self.nodes.iter().position(|n| n.id == id)
  }

  fn by(&self, map: &HashMap<String, String>, key: &str) -> Option<usize> {
    map.get(key).and_then(|id| self.idx(id))
  }

  fn label(n: &Node) -> String {
    n.peer
      .session_id
      .clone()
      .or_else(|| n.peer.agent_id.clone())
      .or_else(|| n.peer.tool_call_id.clone())
      .unwrap_or_else(|| n.id.chars().take(8).collect())
  }

  pub fn reindex(&mut self) {
    self.by_session.clear();
    self.by_agent.clear();
    self.by_tool.clear();
    self.tool_owner.clear();
    for n in &self.nodes {
      if let Some(x) = &n.peer.session_id {
        self.by_session.insert(x.clone(), n.id.clone());
      }
      if let Some(x) = &n.peer.agent_id {
        self.by_agent.insert(x.clone(), n.id.clone());
      }
      if let Some(x) = &n.peer.tool_call_id {
        self.by_tool.insert(x.clone(), n.id.clone());
      }
    }
  }

  pub fn has_peer_session(&self, peer: &str) -> bool {
    self.by(&self.by_session, peer).is_some()
  }

  /// The node id a peer session id belongs to, terminal or not
  pub fn node_for_peer(&self, peer: &str) -> Option<String> {
    self.by(&self.by_session, peer).map(|i| self.nodes[i].id.clone())
  }

  pub fn peer_restored(&self, peer: &str) -> bool {
    self.by(&self.by_session, peer).is_some_and(|i| self.nodes[i].restored)
  }

  /// A request under this peer session id → the node's transcript; a terminal node takes no new requests
  pub fn state_for_peer(&mut self, peer: &str) -> Option<(&mut NormalizeState, String)> {
    let i = self.by(&self.by_session, peer)?;
    if terminal(self.nodes[i].status) {
      return None;
    }
    let n = &mut self.nodes[i];
    Some((&mut n.state, n.id.clone()))
  }

  /// AIR tasks outlive the child's terminal word, so this lookup ignores the terminal gate
  pub fn task_state(&mut self, peer: &str) -> Option<(&mut NormalizeState, String)> {
    let i = self.by(&self.by_session, peer)?;
    let n = &mut self.nodes[i];
    Some((&mut n.state, n.id.clone()))
  }

  pub fn state_of(&mut self, node_id: &str) -> Option<&mut NormalizeState> {
    let i = self.idx(node_id)?;
    Some(&mut self.nodes[i].state)
  }

  pub fn bump(&mut self, node_id: &str) {
    if let Some(i) = self.idx(node_id) {
      self.nodes[i].rev += 1;
    }
  }

  /// (node id, state) of every node, for sweeps over all transcripts
  pub fn states_mut(&mut self) -> impl Iterator<Item = (&str, &mut NormalizeState)> {
    self.nodes.iter_mut().map(|n| (n.id.as_str(), &mut n.state))
  }

  /// Every node id below this one, multi-level, cycle-safe
  pub fn descendants(&self, id: &str) -> Vec<String> {
    let mut seen = vec![id.to_owned()];
    let mut queue = std::collections::VecDeque::from([id.to_owned()]);
    let mut out = vec![];
    while let Some(cur) = queue.pop_front() {
      for n in &self.nodes {
        if n.parent_id.as_deref() == Some(cur.as_str()) && !seen.contains(&n.id) {
          seen.push(n.id.clone());
          queue.push_back(n.id.clone());
          out.push(n.id.clone());
        }
      }
    }
    out
  }

  fn new_node(
    &self,
    visibility: SubagentVisibility,
    peer: SubagentPeer,
    turn_index: usize,
    cancel: bool,
    dialect: Option<Dialect>,
  ) -> Node {
    let announced_at = now_ms();
    let mut state = self.child_state();
    // The eager turn gives tool rows real startedAt/endedAt and end_turn something to seal
    state.turns.push(Turn::Agent(AgentTurn { started_at: Some(announced_at), ..Default::default() }));
    Node {
      id: random_uuid(),
      parent_id: None,
      turn_index: turn_index as u64,
      visibility,
      title: None,
      task: None,
      role: None,
      status: SubagentState::Running,
      state_source: StateSource::Agent,
      cancel,
      cancel_requested: false,
      background: false,
      announced_at,
      ended_at: None,
      model: None,
      usage: None,
      peer,
      tool_count: 0,
      result: None,
      meta: None,
      dialect,
      workflow: None,
      harness: None,
      state,
      rev: 0,
      cached: None,
      cached_own: None,
      cached_task: None,
      cached_live: None,
      cached_transcript: None,
      transcript_reuse: Reuse::default(),
      restored: false,
      late_logged: false,
      resumed: false,
      log_fed: false,
      log_ends: false,
      agy_key: None,
      agy_waiting: false,
      agy_note: None,
      agy_settled_step: None,
    }
  }

  /// End of the connection / turn. `native_outlive`: the prompt ended on its own under an agent that streams a native
  /// child past its parent's prompt and reports the child's end itself (`Vendor::children_outlive_prompt`)
  pub fn settle(&mut self, reason: &str, native_outlive: bool) {
    let prompt_returned = reason == "prompt-returned";
    for n in &mut self.nodes {
      if n.status != SubagentState::Running {
        continue;
      }
      // The agent's own sidekick works inside the prompt: its round is handed back when the prompt returns
      if prompt_returned && Self::native_round(n) {
        n.status = SubagentState::Completed;
        n.state_source = StateSource::Local;
        seal_node(n, SubagentState::Completed);
        self.terminal_events.push(n.id.clone());
        n.rev += 1;
        continue;
      }
      // A workflow runs in the background past the prompt that launched it; its agents end with the run (`workflow_ended`).
      // A summoned child is Acpira's own process: it keeps working after a tool call that returned early, and the
      // session ends it explicitly (`relay.rs`)
      // A resumed run nothing on the wire speaks for ends with its log (`log_run_ended`), whenever the prompt returns
      if prompt_returned && (n.dialect == Some(Dialect::Workflow) || Self::summoned(n).is_some() || n.log_ends) {
        continue;
      }
      // Sealing it here would drop the rest of its stream and leave a late terminal word on a cut transcript. A droid
      // `Task` and Antigravity subagents / swarm workers run past the turn that launched them
      if prompt_returned
        && native_outlive
        && ((n.visibility == SubagentVisibility::Session && n.peer.session_id.is_some())
          || (n.dialect == Some(Dialect::Droid) && n.peer.session_id.is_some())
          || n.dialect == Some(Dialect::Antigravity))
      {
        continue;
      }
      if prompt_returned
        && n
          .state
          .turns
          .iter()
          .filter_map(Turn::as_agent)
          .any(|t| t.blocks.iter().any(|b| matches!(b, AgentBlock::ToolCall(tc) if async_task_live(tc))))
      {
        continue;
      }
      n.status = SubagentState::Disconnected;
      n.state_source = StateSource::Local;
      n.ended_at = Some(now_ms());
      end_turn(&mut n.state, TurnStop::Cancelled);
      self.terminal_events.push(n.id.clone());
      n.rev += 1;
    }
    let dropped: usize = self.orphans.values().map(Vec::len).sum();
    if dropped > 0 {
      self.log(&format!("{dropped} buffered subagent update(s) dropped on {reason}"));
    }
    self.orphans.clear();
    self.orphan_order.clear();
    self.orphan_logged = false;
    self.pending_delegations.clear();
    self.pending_launches.clear();
    self.tool_owner.clear();
  }

  /// Edit / retry rewrote history at turn_index: nodes announced in the removed turns go with them
  pub fn truncate(&mut self, turn_index: usize) {
    self.pending_delegations.clear();
    self.pending_launches.clear();
    let removed: Vec<String> = self.nodes.iter().filter(|n| n.turn_index >= turn_index as u64).map(|n| n.id.clone()).collect();
    if removed.is_empty() {
      return;
    }
    self.nodes.retain(|n| !removed.contains(&n.id));
    // reindex clears the connection-local tool owners as well, as the TS tree does
    self.reindex();
  }

  /// The live activity line of a node, as its row shows it
  pub fn activity(&self, id: &str) -> Option<String> {
    let n = self.nodes.iter().find(|n| n.id == id)?;
    let turns = &n.state.turns;
    live_activity(turns).or_else(|| latest_step(turns)).or_else(|| activity_of(turns)).map(|a| a.label)
  }

  fn core_of(n: &Node) -> SubagentCore {
    SubagentCore {
      id: n.id.clone(),
      parent_id: n.parent_id.clone(),
      turn_index: n.turn_index,
      visibility: n.visibility,
      title: n.title.clone(),
      task: n.task.clone(),
      role: n.role.clone(),
      state: n.status,
      idle: n.is_idle().then_some(true),
      state_source: n.state_source,
      controls: SubagentControls { cancel: n.cancel },
      cancel_requested: n.cancel_requested.then_some(true),
      background: n.background.then_some(true),
      announced_at: n.announced_at,
      ended_at: n.ended_at,
      model: n.model.clone(),
      usage: n.usage.map(|(used, size)| SubagentUsage { used: Num(used), size: Num(size) }),
      peer: n.peer.clone(),
      activity: None,
      tool_count: n.tool_count,
      result: n.result.clone(),
      has_process: (n.visibility == SubagentVisibility::Receipt && has_content(&n.state.turns)).then_some(true),
      harness: n.harness.clone(),
    }
  }

  pub fn summaries(&mut self) -> Vec<SubagentSummary> {
    for n in &mut self.nodes {
      if n.cached.as_ref().is_some_and(|(rev, _)| *rev == n.rev) {
        continue;
      }
      let mut permissions: Vec<PermissionBlock> = vec![];
      let mut question: Option<QuestionBlock> = None;
      for t in n.state.turns.iter().filter_map(Turn::as_agent) {
        for b in &t.blocks {
          match b {
            AgentBlock::Permission(p) => permissions.push(p.clone()),
            AgentBlock::Question(q) if q.outcome.is_none() => question = Some(q.clone()),
            _ => {}
          }
        }
      }
      let mut core = Self::core_of(n);
      if n.status == SubagentState::Running {
        // The row's second line is the only live view of a child. Read-only tools finish within a frame, so between
        // steps it keeps the latest one instead of dropping back to "Working", which read as a flicker. A parked
        // Antigravity swarm worker shows its latest board post once its tools settle
        let turns = &n.state.turns;
        core.activity = live_activity(turns)
          .map(|a| a.label)
          .or_else(|| n.agy_waiting.then(|| n.agy_note.clone()).flatten())
          .or_else(|| latest_step(turns).or_else(|| activity_of(turns)).map(|a| a.label));
      }
      let steps = Self::is_sidekick(n).then(|| Self::sidekick_steps(&n.state.turns));
      let summary = SubagentSummary { core, permissions: (!permissions.is_empty()).then_some(permissions), question, steps };
      n.cached = Some((n.rev, summary));
    }
    self.nodes.iter().filter_map(|n| n.cached.as_ref().map(|c| c.1.clone())).collect()
  }

  /// Every subagent's turns, one transcript after another
  pub fn all_turns(&self) -> impl Iterator<Item = &Turn> {
    self.nodes.iter().flat_map(|n| n.state.turns.iter())
  }

  /// Cheap fingerprint of all subagent summaries (node count + summed monotonic revs) so `view_encoded` skips cloning
  /// and serializing `subagents` on streaming ticks when no subagent node changed.
  pub fn summary_stamp(&self) -> (usize, i64) {
    (self.nodes.len(), self.nodes.iter().fold(0i64, |acc, n| acc.wrapping_add(n.rev)))
  }

  /// Node `id`'s still-running command row of `tool_call_id` (only a node's own turns can still be running)
  pub fn running_command(&self, id: &str, tool_call_id: &str) -> Option<String> {
    find_running_command(self.nodes.iter().find(|n| n.id == id)?.state.turns.iter(), tool_call_id)
  }

  /// The newest node holding a still-running command row of `tool_call_id`, for callers omitting `subagentId`
  pub fn running_command_node(&self, tool_call_id: &str) -> Option<(&str, String)> {
    self.nodes.iter().rev().find_map(|n| Some((n.id.as_str(), find_running_command(n.state.turns.iter(), tool_call_id)?)))
  }

  /// What a viewer of node `id` reads. A summoned round shows its whole thread up to itself: every earlier round of the
  /// same native session, then this one, each led by its task as a user turn, so the reader sees what the child already
  /// heard. A resumed Claude run (`SendMessage`) reads the same way: the agent's first run and every earlier resume.
  /// Sidekick rounds live inline in the main conversation at their own turn, so each returns only its own turns without
  /// replaying earlier rounds or the lead's internal brief. The rev sums the shown rounds' revs, which only grows while
  /// they stream
  pub fn transcript(&self, id: &str) -> Option<(Vec<Cow<'_, Turn>>, i64, bool)> {
    let n = self.nodes.iter().find(|n| n.id == id)?;
    let running = n.status == SubagentState::Running && !n.is_idle();
    if Self::is_sidekick(n) {
      return Some((n.state.turns.iter().map(Cow::Borrowed).collect(), n.rev, running));
    }
    let mut rounds: Vec<&Node> = if let Some(h) = n.harness.as_ref() {
      let mut rounds: Vec<&Node> = self
        .nodes
        .iter()
        .filter(|o| o.harness.as_ref().is_some_and(|oh| oh.thread == h.thread && oh.round < h.round))
        .collect();
      rounds.sort_by_key(|o| o.harness.as_ref().map(|oh| oh.round));
      rounds
    } else if let Some(agent) = resumed_agent(n) {
      // Nodes are kept in the order they opened (a record restores that order), which a millisecond clock can tie
      self.nodes.iter().take_while(|o| o.id != n.id).filter(|o| run_of(o, agent)).collect()
    } else {
      vec![]
    };
    // A summoned first round is still led by its task; anything else alone is just its own turns
    if rounds.is_empty() && n.harness.is_none() {
      return Some((n.state.turns.iter().map(Cow::Borrowed).collect(), n.rev, running));
    }
    rounds.push(n);
    let mut turns = vec![];
    for r in &rounds {
      if let Some(task) = &r.task {
        turns.push(Cow::Owned(Turn::User(UserTurn { text: task.clone(), ..Default::default() })));
      }
      turns.extend(r.state.turns.iter().map(Cow::Borrowed));
    }
    Some((turns, rounds.iter().map(|r| r.rev).sum(), running))
  }

  /// Indices of earlier rounds belonging to node `idx`'s thread (in display order).
  fn earlier_rounds(&self, idx: usize) -> Vec<usize> {
    let n = &self.nodes[idx];
    if Self::is_sidekick(n) {
      return vec![];
    }
    if let Some(h) = n.harness.as_ref() {
      let mut rounds: Vec<usize> = self
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, o)| o.harness.as_ref().is_some_and(|oh| oh.thread == h.thread && oh.round < h.round))
        .map(|(i, _)| i)
        .collect();
      rounds.sort_by_key(|&i| self.nodes[i].harness.as_ref().map(|oh| oh.round));
      rounds
    } else if let Some(agent) = resumed_agent(n) {
      (0..idx).filter(|&i| run_of(&self.nodes[i], agent)).collect()
    } else {
      vec![]
    }
  }

  pub fn is_terminal_node(&self, id: &str) -> bool {
    self.idx(id).is_some_and(|idx| self.nodes[idx].status.is_terminal())
  }

  /// Compute reusable turn/block fragments (`LiveTurns`) for node `id` when its summed `rev` differs from `known_rev`.
  /// Settled earlier rounds reuse their cached `Arc<RawValue>` fragments without re-serializing; the active round
  /// reuses unchanged turns and live-turn blocks via `Reuse`.
  pub fn transcript_live_if_newer(&mut self, id: &str, known_rev: Option<i64>) -> Option<(Arc<LiveTurns>, i64, bool)> {
    let idx = self.idx(id)?;
    let running = self.nodes[idx].status == SubagentState::Running && !self.nodes[idx].is_idle();
    let earlier = self.earlier_rounds(idx);
    let round_count = earlier.len() + 1;
    let rev: i64 = self.nodes[idx].rev + earlier.iter().map(|&i| self.nodes[i].rev).sum::<i64>();
    if known_rev == Some(rev) {
      return None;
    }
    if let Some((cached_rev, cached_count, ref live)) = self.nodes[idx].cached_live
      && cached_rev == rev
      && cached_count == round_count
    {
      return Some((live.clone(), rev, running));
    }
    let standalone = Self::is_sidekick(&self.nodes[idx]) || (earlier.is_empty() && self.nodes[idx].harness.is_none());
    let live = encode_for_view(|| {
      if standalone {
        return Arc::new(self.nodes[idx].encode_own_turns().clone());
      }
      let mut prefix = Vec::new();
      for ri in earlier {
        if let Some(task) = self.nodes[ri].encode_task() {
          prefix.push(task);
        }
        prefix.extend(self.nodes[ri].encode_own_turns().to_turn_fragments());
      }
      if let Some(task) = self.nodes[idx].encode_task() {
        prefix.push(task);
      }
      Arc::new(self.nodes[idx].encode_own_turns().clone().with_prefix(prefix))
    });
    self.nodes[idx].cached_live = Some((rev, round_count, live.clone()));
    Some((live, rev, running))
  }

  /// Compute the serialized transcript array for node `id` only when its summed `rev` differs from `known_rev`,
  /// sharing the cached `RawJson` across viewers/bus publishes for the same rev.
  pub fn transcript_encoded_if_newer(&mut self, id: &str, known_rev: Option<i64>) -> Option<(RawJson, i64, bool)> {
    let idx = self.idx(id)?;
    let running = self.nodes[idx].status == SubagentState::Running && !self.nodes[idx].is_idle();
    let earlier = self.earlier_rounds(idx);
    let round_count = earlier.len() + 1;
    let rev: i64 = self.nodes[idx].rev + earlier.iter().map(|&i| self.nodes[i].rev).sum::<i64>();
    if known_rev == Some(rev) {
      return None;
    }
    if let Some((cached_rev, cached_count, ref json)) = self.nodes[idx].cached_transcript
      && cached_rev == rev
      && cached_count == round_count
    {
      return Some((json.clone(), rev, running));
    }
    let (live, rev, running) = self.transcript_live_if_newer(id, known_rev)?;
    let json = live.to_array_raw();
    self.nodes[idx].cached_transcript = Some((rev, round_count, json.clone()));
    Some((json, rev, running))
  }

  pub fn cancel(&mut self, id: &str) -> Option<String> {
    let i = self.idx(id)?;
    let n = &mut self.nodes[i];
    if !n.cancel || n.status != SubagentState::Running {
      return None;
    }
    let peer = n.peer.session_id.clone()?;
    n.cancel_requested = true;
    n.rev += 1;
    Some(peer)
  }

  pub fn to_records(&self) -> Vec<SubagentRecord> {
    self.to_records_up_to(None).0
  }

  /// Return `(retained_records, retained_original_indices)` for subagents whose `turn_index <= max_turn`.
  pub fn to_records_up_to(&self, max_turn: Option<usize>) -> (Vec<SubagentRecord>, Vec<usize>) {
    let mut records = Vec::new();
    let mut indices = Vec::new();
    for (idx, n) in self.nodes.iter().enumerate() {
      if max_turn.is_none_or(|cut| n.turn_index as usize <= cut) {
        records.push(SubagentRecord { core: Self::core_of(n), turns: n.state.turns.clone(), rev: Some(n.rev) });
        indices.push(idx);
      }
    }
    (records, indices)
  }

  /// The records as borrowed views: serializing them never clones a child transcript
  pub fn record_refs(&self) -> Vec<RecordRef<'_>> {
    self.nodes.iter().map(|n| RecordRef { core: Self::core_of(n), turns: &n.state.turns, rev: n.rev }).collect()
  }

  /// The records in the pieces the row store keeps (`store::record::RecordParts`). A child whose transcript the store
  /// already holds (`known` has its stamp) comes without its turns unless `full`: a finished child is then not
  /// serialized again on every save of its parent. The stamp follows `rev`, which every change to a child bumps for the
  /// viewers' sake, and the transcript's shape as a second witness
  pub fn record_parts(&mut self, known: &HashMap<String, u64>, full: bool) -> Vec<SubagentPart> {
    self
      .nodes
      .iter_mut()
      .map(|n| {
        let last = n.state.turns.last().and_then(Turn::as_agent).map_or(0, |turn| turn.blocks.len() as u64);
        let stamp = ((n.rev as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((n.state.turns.len() as u64) << 32) ^ last).max(1);
        let head = serde_json::to_vec(&RecordRef { core: Self::core_of(n), turns: &[], rev: n.rev }).unwrap_or_default();
        let turns = (full || known.get(&n.id) != Some(&stamp)).then(|| turn_parts(&mut n.state.turns));
        SubagentPart { id: n.id.clone(), stamp, head, turns }
      })
      .collect()
  }
}

/// The agent a resumed native run continues: its sidechain id (a workflow agent's is its own log, never a thread)
fn resumed_agent(n: &Node) -> Option<&str> {
  if n.visibility != SubagentVisibility::Session || n.dialect == Some(Dialect::Workflow) {
    return None;
  }
  n.peer.sidechain_id.as_deref()
}

/// A run of `agent`: its first run (the native session named after it) or a resume of it
fn run_of(n: &Node, agent: &str) -> bool {
  n.visibility == SubagentVisibility::Session && (n.peer.session_id.as_deref() == Some(agent) || resumed_agent(n) == Some(agent))
}

fn seal_node(n: &mut Node, state: SubagentState) {
  if n.ended_at.is_none() {
    n.ended_at = Some(now_ms());
  }
  // A native child's result is what the child last said, and so is a droid / Antigravity child's when its call closed without text
  if (n.visibility == SubagentVisibility::Session || matches!(n.dialect, Some(Dialect::Droid | Dialect::Antigravity))) && n.result.is_none() {
    n.result = last_text(&n.state.turns);
  }
  if matches!(n.state.turns.last(), Some(Turn::Agent(a)) if a.stop.is_none()) {
    end_turn(
      &mut n.state,
      if matches!(state, SubagentState::Cancelled | SubagentState::Disconnected) { TurnStop::Cancelled } else { TurnStop::EndTurn },
    );
  }
}

/// The last thing a transcript said
fn last_text(turns: &[Turn]) -> Option<String> {
  turns.iter().rev().filter_map(Turn::as_agent).flat_map(|t| t.blocks.iter().rev()).find_map(|b| match b {
    AgentBlock::Text(tx) if !tx.markdown.trim().is_empty() => Some(tx.markdown.clone()),
    _ => None,
  })
}

/// The launch receipt is the delegation call returning; an unswept pending row would be marked failed at turn end
fn seal_launch_receipt(block: &mut ToolCallBlock) {
  if block.status.is_open() {
    block.status = ToolStatus::Completed;
    if block.started_at.is_some() && block.ended_at.is_none() {
      block.ended_at = Some(now_ms());
    }
  }
}

fn result_text(u: &Value, block: &ToolCallBlock) -> Option<String> {
  update_text(u).or_else(|| match &block.content {
    Some(ToolContent::Text { text }) => Some(text.clone()),
    _ => None,
  })
}

/// The text a tool call update carries itself: its raw output (a string, text parts, or droid's `{ text }`), else its
/// text content
fn update_text(u: &Value) -> Option<String> {
  match u.get("rawOutput") {
    Some(Value::String(x)) if !x.trim().is_empty() => return Some(x.clone()),
    Some(Value::Object(o)) if o.get("text").and_then(Value::as_str).is_some_and(|x| !x.trim().is_empty()) => {
      return o.get("text").and_then(Value::as_str).map(str::to_owned);
    }
    Some(Value::Array(items)) => {
      let parts: Vec<&str> = items
        .iter()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .filter(|x| !x.trim().is_empty())
        .collect();
      if !parts.is_empty() {
        return Some(parts.join("\n"));
      }
    }
    _ => {}
  }
  if let Some(content) = u.get("content").and_then(Value::as_array) {
    let parts: Vec<&str> = content
      .iter()
      .filter(|c| c.get("type").and_then(Value::as_str) == Some("content"))
      .filter_map(|c| c.get("content"))
      .filter(|inner| inner.get("type").and_then(Value::as_str) == Some("text"))
      .filter_map(|inner| inner.get("text").and_then(Value::as_str))
      .filter(|x| !x.trim().is_empty())
      .collect();
    if !parts.is_empty() {
      return Some(parts.join("\n"));
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use super::*;

  #[test]
  fn a_child_the_store_already_holds_is_handed_over_without_its_turns() {
    let record: SubagentRecord = serde_json::from_value(serde_json::json!({
      "id": "child", "turnIndex": 0, "visibility": "session", "state": "completed", "stateSource": "agent", "announcedAt": 1, "rev": 3,
      "turns": [{ "role": "agent", "blocks": [{ "type": "text", "markdown": "done" }] }]
    }))
    .unwrap();
    let mut tree = SubagentTree::new(Arc::new(|_: &str| {}), ToolCtx::default(), Some(vec![record]), None, false);
    let first = tree.record_parts(&HashMap::new(), false);
    assert_eq!(first[0].turns.as_ref().map(|turns| turns[0].blocks.len()), Some(1));
    let known = HashMap::from([(first[0].id.clone(), first[0].stamp)]);
    assert!(tree.record_parts(&known, false)[0].turns.is_none(), "unchanged and known: only the head");
    assert!(tree.record_parts(&known, true)[0].turns.is_some(), "a full save takes everything");
    // Any change to the child (every one bumps `rev` for its viewers) brings the turns back
    tree.bump("child");
    assert!(tree.record_parts(&known, false)[0].turns.is_some());
    // Encoding the pieces leaves the transcript as it was
    assert_eq!(tree.to_records()[0].turns[0].as_agent().map(|turn| turn.blocks.len()), Some(1));
  }

  #[test]
  fn only_a_later_generation_names_a_resumed_task() {
    assert_eq!(resumed_task("af556d847b5f299c3:generation:2"), Some("af556d847b5f299c3"));
    assert_eq!(resumed_task("af556d847b5f299c3:generation:13"), Some("af556d847b5f299c3"));
    assert_eq!(resumed_task("thr:generation:1"), None);
    assert_eq!(resumed_task(":generation:2"), None);
    assert_eq!(resumed_task("k1:generation:x"), None);
    assert_eq!(resumed_task("k1"), None);
  }

  #[test]
  fn transcript_encoded_if_newer_skips_unchanged_rev_and_matches_raw_json() {
    let record: SubagentRecord = serde_json::from_value(serde_json::json!({
      "id": "child", "turnIndex": 0, "visibility": "session", "state": "running", "stateSource": "agent", "announcedAt": 1, "rev": 2,
      "turns": [{ "role": "agent", "blocks": [{ "type": "text", "markdown": "hello", "streaming": true }] }]
    }))
    .unwrap();
    let mut tree = SubagentTree::new(Arc::new(|_: &str| {}), ToolCtx::default(), Some(vec![record]), None, false);
    // Matching rev returns None without encoding
    assert!(tree.transcript_encoded_if_newer("child", Some(2)).is_none());
    // Cold encode matches RawJson::new(&turns) byte-for-byte
    let (raw1, rev1, _) = tree.transcript_encoded_if_newer("child", None).unwrap();
    let (turns1, _, _) = tree.transcript("child").unwrap();
    assert_eq!(rev1, 2);
    assert_eq!(raw1.get(), encode_for_view(|| RawJson::new(&turns1)).get());
    // Second viewer at same rev shares the cached Arc<RawValue>
    let (raw1b, _, _) = tree.transcript_encoded_if_newer("child", Some(1)).unwrap();
    assert!(Arc::ptr_eq(&raw1.0, &raw1b.0));

    // Append text and bump rev: incremental Reuse splice matches fresh encoding byte-for-byte
    if let Some(Turn::Agent(a)) = tree.nodes[0].state.turns.last_mut()
      && let Some(AgentBlock::Text(tb)) = a.blocks.last_mut()
    {
      tb.markdown.push_str(" world");
    }
    tree.nodes[0].rev += 1;
    let (raw2, rev2, _) = tree.transcript_encoded_if_newer("child", Some(2)).unwrap();
    let (turns2, _, _) = tree.transcript("child").unwrap();
    assert_eq!(rev2, 3);
    assert_eq!(raw2.get(), encode_for_view(|| RawJson::new(&turns2)).get());
    assert!(tree.transcript_encoded_if_newer("child", Some(3)).is_none());
  }

  #[test]
  fn multi_round_summoned_transcript_reuses_earlier_rounds_and_produces_subagent_patch() {
    use acpira_shared::session_patch::DiffOptions;
    use acpira_shared::subagent_patch::{SubagentParts, subagent_patch};
    use acpira_shared::subagents::{RelayMode, SubagentHarness};

    let mut tree = SubagentTree::new(Arc::new(|_: &str| {}), ToolCtx::default(), None, None, false);
    let h1 = SubagentHarness { agent: "codex".into(), persona: None, mode: RelayMode::Bypass, thread: String::new(), round: 1, session_id: None, effort: None, group: None };
    let r1 = tree.relay_open(RelayOpen { parent: None, turn_index: 0, harness: h1, role: "Codex".into(), title: "r1".into(), task: "round 1 task".into(), model: None });
    let thread = tree.relay_thread_of(&r1).unwrap();
    let r1_idx = tree.idx(&r1).unwrap();
    if let Some(Turn::Agent(a)) = tree.nodes[r1_idx].state.turns.last_mut() {
      a.blocks.push(serde_json::from_value(serde_json::json!({ "type": "text", "markdown": "round 1 answer" })).unwrap());
    }
    tree.bump(&r1);

    let h2 = SubagentHarness { agent: "codex".into(), persona: None, mode: RelayMode::Bypass, thread, round: 2, session_id: None, effort: None, group: None };
    let r2 = tree.relay_open(RelayOpen { parent: None, turn_index: 2, harness: h2, role: "Codex".into(), title: "r2".into(), task: "round 2 task".into(), model: None });
    let r2_idx = tree.idx(&r2).unwrap();
    if let Some(Turn::Agent(a)) = tree.nodes[r2_idx].state.turns.last_mut() {
      a.blocks.push(serde_json::from_value(serde_json::json!({ "type": "text", "markdown": "step 1", "streaming": true })).unwrap());
    }
    tree.bump(&r2);

    let (live1, rev1, running1) = tree.transcript_live_if_newer(&r2, None).unwrap();
    let (turns1, _, _) = tree.transcript(&r2).unwrap();
    assert_eq!(live1.to_array_raw().get(), encode_for_view(|| RawJson::new(&turns1)).get());

    // Stream into round 2: round 1 turns stay cached and pointer-reused, producing a tiny text-append patch
    if let Some(Turn::Agent(a)) = tree.nodes[r2_idx].state.turns.last_mut()
      && let Some(AgentBlock::Text(tb)) = a.blocks.last_mut()
    {
      tb.markdown.push_str(" + step 2");
    }
    tree.bump(&r2);
    let (live2, rev2, running2) = tree.transcript_live_if_newer(&r2, Some(rev1)).unwrap();
    let (turns2, _, _) = tree.transcript(&r2).unwrap();
    assert_eq!(live2.to_array_raw().get(), encode_for_view(|| RawJson::new(&turns2)).get());

    let p1 = SubagentParts { session_id: "s1".into(), subagent_id: r2.clone(), rev: rev1, running: running1, turns: live1 };
    let p2 = SubagentParts { session_id: "s1".into(), subagent_id: r2, rev: rev2, running: running2, turns: live2 };
    let patch: Value = serde_json::from_str(subagent_patch(&p1, &p2, DiffOptions { text_appends: true }).unwrap().get()).unwrap();
    assert_eq!(patch["base"], rev1);
    assert_eq!(patch["rev"], rev2);
    assert_eq!(patch["keep"], 3);
    assert_eq!(patch["keepBlocks"], 1);
    assert_eq!(patch["textAppend"], " + step 2");
  }
}
