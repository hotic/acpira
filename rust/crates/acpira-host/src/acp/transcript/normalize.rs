//! ACP session/update → transcript blocks: pure functions over a mutable state.
//!
//! Two TS idioms are explicit here. An open user turn during replay (`_open` on the object) is `NormalizeState::open_user`.
//! An AIR async task's info object is shared between the task map and the tool row hosting it; `TaskBook::linked`
//! records which rows share it, and every change to a linked task is written through to its row

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use acpira_shared::inventory::{AgentRuntimeInfo, McpCaps};
use acpira_shared::num::Num;
use acpira_shared::transcript::*;

use crate::acp::transcript::compaction_text;
use crate::acp::transcript::failure::failure_of;
use crate::acp::transcript::plan_snapshots::{last_plan_snapshot, same_plan_entries};
use crate::acp::transcript::retry_text;
use crate::i18n::{t, tp};
use crate::json::{str_of, text_of};
use crate::util::now_ms;

mod content;
mod controls;
mod idle;
mod notices;
pub mod reclassify;
mod tasks;
mod tool_call;
mod tool_kind;
mod tool_target;

use self::content::{image_content, resolve_markdown_images};
pub use self::controls::{apply_config_options, config_option_set_value, init_controls};
pub use self::idle::{IdleState, reopen_idle, sync_idle};
use self::notices::{apply_compaction_markers, apply_notice, apply_retry_marker, clear_retry, find_compaction, settle_retry};
pub use self::notices::{RetryReport, RetryText, apply_goal, apply_session_failure, refine_retry, report_retry};
pub use self::tasks::{
  apply_async_task, async_task_live, disconnect_async_tasks, find_tool, find_tool_mut, has_live_async_task, set_stop_requested,
};
use self::tasks::{link_async_task, settled_before, time_tool_at};
pub use self::tool_call::{empty_tool, permission_tool_update};
use self::tool_call::{merge_tool_at, time_tool, tool_block};
pub use self::tool_kind::{READ_SESSION_VERB, SEARCH_SESSIONS_VERB, SHOW_IMAGE_VERB, WAKEUP_VERBS};
pub(crate) use self::tool_kind::{acpira_tool_candidates, mcp_tool_args};
pub use self::tool_target::command_from_raw;

pub type ImageSaver = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;
pub type FileImageSaver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// What a tool merge may consult besides the block: background shells, parked writes, blob savers
#[derive(Default, Clone)]
pub struct ToolCtx {
  pub shells: HashMap<String, String>,
  pub pending_writes: HashMap<String, (String, String)>,
  pub save_image: Option<ImageSaver>,
  pub save_image_file: Option<FileImageSaver>,
  /// The session's working directory: relative image paths in reply markdown resolve against it
  pub cwd: Option<String>,
}

#[derive(Default, Clone)]
pub struct TaskBook {
  pub tasks: HashMap<String, AsyncTaskInfo>,
  pub by_tool: HashMap<String, String>,
  pub linked: HashSet<String>,
}

#[derive(Default, Clone)]
pub struct NormalizeState {
  pub turns: Vec<Turn>,
  /// Serialized root turns from the previous row-store save.
  pub record_cache: crate::store::record::TurnPartCache,
  pub controls: SessionControls,
  pub usage: Option<Usage>,
  pub commands: Vec<SlashCommand>,
  pub title: Option<String>,
  pub thought_started_at: Option<i64>,
  pub open_user: Option<usize>,
  pub image_seq: u64,
  pub ctx: ToolCtx,
  pub tasks: TaskBook,
  pub log: Option<Log>,
  /// The agent id, for adapter strings that stand for structured events (`compaction_text`)
  pub agent: Option<String>,
  /// The agent's current goal (`vendors::goal`), persisted with the record
  pub goal: Option<SessionGoal>,
  /// How good the text kept for each attempt of the open retry row is (`notices::report_retry`)
  pub retry_quality: Vec<(u32, RetryText)>,
  /// Tool call id → when a pending call last got its input, the start of a call that never reports `in_progress`
  /// (`tool_call::time_tool`)
  pub pending_input: HashMap<String, i64>,
  /// Last chunk timestamp of each live `TextPhase::Final` block: `(turn_started_at, block_idx) -> timestamp_ms`.
  /// Kept off `TextBlock` while streaming so `text_delta` / `pure_tail_chunk` stay fast, and stamped onto
  /// `TextBlock.ended_at` only if another stretch opens after that exact block.
  pub final_text_at: HashMap<(i64, usize), i64>,
  /// Non-generation stretches of the live turn (`idle.rs`)
  pub idle: IdleState,
}

impl NormalizeState {
  pub fn new(turns: Vec<Turn>) -> Self {
    NormalizeState { turns, ..Default::default() }
  }

  fn log(&self, line: &str) {
    if let Some(l) = &self.log {
      l(line);
    }
  }
}

/// What the agent told us in initialize: name / version and MCP transports
pub fn runtime_info_of(init: &Value) -> AgentRuntimeInfo {
  let info = init.get("agentInfo");
  let mcp = init.get("agentCapabilities").and_then(|c| c.get("mcpCapabilities")).filter(|m| !m.is_null());
  AgentRuntimeInfo {
    name: info.and_then(|i| str_of(i, "name")).map(str::to_owned),
    version: info.and_then(|i| str_of(i, "version")).map(str::to_owned),
    mcp: mcp.map(|m| McpCaps { http: crate::json::truthy(m.get("http")), sse: crate::json::truthy(m.get("sse")) }),
  }
}

fn current_agent_turn(s: &mut NormalizeState) -> usize {
  if matches!(s.turns.last(), Some(Turn::Agent(_))) {
    return s.turns.len() - 1;
  }
  s.turns.push(Turn::Agent(AgentTurn::default()));
  s.turns.len() - 1
}

#[expect(clippy::expect_used, reason = "callers pass the index current_agent_turn just returned")]
fn agent(s: &mut NormalizeState, i: usize) -> &mut AgentTurn {
  s.turns[i].as_agent_mut().expect("agent turn")
}

/// Seal the streaming body / thought when the block changes
fn seal_streaming(thought_started_at: &mut Option<i64>, t: &mut AgentTurn, now: i64) {
  for b in &mut t.blocks {
    match b {
      AgentBlock::Thought(th) if th.streaming == Some(true) => {
        th.streaming = Some(false);
        if let Some(from) = th.started_at.or(*thought_started_at) {
          th.duration_sec = Some(Num(((now - from) as f64 / 1000.0).round().max(1.0)));
        }
        *thought_started_at = None;
      }
      AgentBlock::Text(tx) if tx.streaming == Some(true) => tx.streaming = Some(false),
      _ => {}
    }
  }
}

fn seal(s: &mut NormalizeState, i: usize) {
  let NormalizeState { turns, thought_started_at, .. } = s;
  if let Some(t) = turns[i].as_agent_mut() {
    seal_streaming(thought_started_at, t, now_ms());
  }
}

/// A queued prompt steered into the running turn: the streaming body / thought before it is sealed, so the output that
/// answers the steer opens blocks of its own after it
pub fn push_steer(s: &mut NormalizeState, block: SteerBlock) {
  close_user_turn(s);
  let i = current_agent_turn(s);
  seal(s, i);
  agent(s, i).blocks.push(AgentBlock::Steer(block));
  mark_responded(s);
}

pub fn text_of_content(c: &Value) -> String {
  content_text(c).into_owned()
}

fn content_text(c: &Value) -> Cow<'_, str> {
  match str_of(c, "type") {
    Some("text") => str_of(c, "text").unwrap_or("").into(),
    Some("resource_link") => str_of(c, "uri").unwrap_or("").into(),
    Some("resource") => {
      let r = c.get("resource").unwrap_or(&Value::Null);
      if r.get("text").is_some() { str_of(r, "text").unwrap_or("").into() } else { str_of(r, "uri").unwrap_or("").into() }
    }
    other => format!("[{}]", other.unwrap_or("undefined")).into(),
  }
}

fn close_user_turn(s: &mut NormalizeState) {
  s.open_user = None;
}

fn user_open(s: &NormalizeState) -> bool {
  s.open_user.is_some_and(|i| i + 1 == s.turns.len() && matches!(s.turns.last(), Some(Turn::User(_))))
}

/// One update comes in, mutate state. Returns whether there is a UI-visible change
pub fn apply_update(s: &mut NormalizeState, u: &Value) -> bool {
  let changed = apply_update_kind(s, u);
  if changed {
    mark_responded(s);
  }
  idle::tick(s, idle::model_activity(u));
  changed
}

/// A non-failed tool call paired with a `QuestionBlock` (`tool_call_id`): all four clients omit it in
/// `splitPlanSections` so the question card owns the interaction; failed calls stay visible as diagnostics
fn is_hidden_question_tool(blocks: &[AgentBlock], b: &AgentBlock) -> bool {
  matches!(
    b,
    AgentBlock::ToolCall(tc)
      if tc.status != ToolStatus::Failed
        && blocks.iter().any(|q| matches!(q, AgentBlock::Question(q) if q.tool_call_id.as_deref() == Some(tc.id.as_str())))
  )
}

/// Work that opens a new stretch after a final reply or plan card (mirrors `planSections.ts` `startsStretch`)
pub(crate) fn starts_stretch(b: &AgentBlock) -> bool {
  match b {
    AgentBlock::Permission(_) | AgentBlock::Notice(_) | AgentBlock::Goal(_) | AgentBlock::Compaction(_) | AgentBlock::PlanDocument(_) => false,
    AgentBlock::Thought(th) => !th.text.trim().is_empty(),
    AgentBlock::Question(q) => q.outcome.is_some(),
    _ => true,
  }
}

/// Like [`starts_stretch`], omitting non-failed tool calls owned by a `QuestionBlock` (mirrors `splitPlanSections`)
fn starts_stretch_in(blocks: &[AgentBlock], b: &AgentBlock) -> bool {
  !is_hidden_question_tool(blocks, b) && starts_stretch(b)
}

/// Whether `b` opens a new stretch after a `TextPhase::Final` block (`splitPlanSections` replaces `replied` on another
/// `final` text rather than splitting between two consecutive final blocks)
pub(crate) fn opens_stretch_after_final(blocks: &[AgentBlock], b: &AgentBlock) -> bool {
  starts_stretch_in(blocks, b) && !matches!(b, AgentBlock::Text(tx) if tx.phase == Some(TextPhase::Final))
}

/// Agent output that starts the new stretch's clock (mirrors `responded_at`: excludes user steers, settled question
/// receipts, and hidden question tool calls so user-input wait is not counted as agent work)
fn starts_stretch_clock_in(blocks: &[AgentBlock], b: &AgentBlock) -> bool {
  starts_stretch_in(blocks, b) && !matches!(b, AgentBlock::Steer(_) | AgentBlock::Question(_))
}

/// Stamp the live prompt's first output (and each reopened, mid-turn final, or post-plan stretch's boundary times):
/// the first update that leaves a block in that stretch. Usage, command and config updates add no block and keep the
/// clock waiting; replayed turns have no `started_at` and are never stamped
pub fn mark_responded(s: &mut NormalizeState) {
  let NormalizeState { turns, final_text_at, .. } = s;
  let Some(Turn::Agent(t)) = turns.last_mut() else { return };
  let Some(started_at) = t.started_at else { return };
  if t.stop.is_some() || t.ended_at.is_some() {
    return;
  }
  if t.responded_at.is_none() && t.blocks.iter().any(|b| !matches!(b, AgentBlock::Steer(_))) {
    t.responded_at = Some(now_ms());
  }
  mark_stretch_boundaries(t, started_at, final_text_at);
}

/// Record the preceding final reply's end time on disk as soon as a pending question opens (so a host restart while
/// waiting on the card keeps the observed stretch end instead of losing it or inventing one from `updated_at`), and
/// undo any premature `resumed_at` stamped when a question's paired `tool_call` arrived ahead of the card
pub(crate) fn mark_question_opened(s: &mut NormalizeState, q_idx: usize) {
  let NormalizeState { turns, final_text_at, .. } = s;
  let Some(Turn::Agent(t)) = turns.last_mut() else { return };
  let Some(started_at) = t.started_at else { return };
  if t.stop.is_some() || t.ended_at.is_some() {
    return;
  }
  let open = matches!(t.blocks.get(q_idx), Some(AgentBlock::Question(q)) if q.outcome.is_none());
  if !open {
    return;
  }
  for idx in (0..q_idx).rev() {
    match &t.blocks[idx] {
      AgentBlock::Text(tx) if tx.phase == Some(TextPhase::Final) => {
        let tail = &t.blocks[idx + 1..];
        let opened = tail.iter().any(|b| opens_stretch_after_final(&t.blocks, b));
        let has_work = tail.iter().any(|b| starts_stretch_clock_in(&t.blocks, b));
        let ended = if tx.ended_at.is_none() {
          let now = now_ms();
          let floor = t.responded_at.unwrap_or(started_at);
          let recorded = final_text_at.remove(&(started_at, idx));
          Some(recorded.unwrap_or(now).max(floor).min(now))
        } else {
          None
        };
        if let AgentBlock::Text(tx) = &mut t.blocks[idx] {
          if let Some(end) = ended {
            tx.ended_at = Some(end);
            if tx.streaming == Some(true) {
              tx.streaming = Some(false);
            }
          }
          if !opened || !has_work {
            tx.resumed_at = None;
          }
        }
        break;
      }
      AgentBlock::PlanDocument(plan) => {
        if plan.resumed_at.is_some() {
          let tail = &t.blocks[idx + 1..];
          let approval_id = plan.approval_tool_call_id.as_deref();
          let has_work = tail.iter().any(|b| {
            starts_stretch_clock_in(&t.blocks, b) && !matches!(b, AgentBlock::ToolCall(tc) if approval_id == Some(tc.id.as_str()))
          });
          if !has_work && let AgentBlock::PlanDocument(plan) = &mut t.blocks[idx] {
            plan.resumed_at = None;
          }
        }
        break;
      }
      b if opens_stretch_after_final(&t.blocks, b) => break,
      _ => {}
    }
  }
}

/// Close a `TextPhase::Final` boundary after question `question_id` settles on `turn_idx` (including when
/// `cancel_turn_cards` cancels a trailing pending question right after `end_turn_at`)
pub(crate) fn mark_question_settled(s: &mut NormalizeState, turn_idx: usize, question_id: &str) {
  let NormalizeState { turns, final_text_at, .. } = s;
  let last = turn_idx + 1 == turns.len();
  let Some(Turn::Agent(t)) = turns.get_mut(turn_idx) else { return };
  let Some(started_at) = t.started_at else { return };
  let Some(q_idx) = t.blocks.iter().rposition(|b| matches!(b, AgentBlock::Question(q) if q.id == question_id)) else {
    return;
  };
  let live = last && t.stop.is_none() && t.ended_at.is_none();
  let ceiling = if live { now_ms() } else if let Some(end) = t.ended_at { end } else { return };
  // Scan backwards from the settled question itself so a later final block (`F1 -> Q -> F2`) cannot mask `F1`
  for idx in (0..q_idx).rev() {
    match &t.blocks[idx] {
      AgentBlock::Text(tx) if tx.phase == Some(TextPhase::Final) => {
        let floor = t.responded_at.unwrap_or(started_at);
        let ended = if tx.ended_at.is_none() {
          let recorded = final_text_at.remove(&(started_at, idx));
          Some(recorded.unwrap_or(ceiling).max(floor).min(ceiling))
        } else {
          None
        };
        let next_end = t.blocks[q_idx + 1..]
          .iter()
          .position(|b| matches!(b, AgentBlock::PlanDocument(_)))
          .map_or(t.blocks.len(), |off| q_idx + 1 + off);
        // If agent work already sits after `q_idx` (e.g. `F1 -> pending Q -> F2`, then `Q` settles), start the
        // newly split stretch at that work's recorded time (if it was an already-streamed final block) or `ceiling`
        let resumed = if live && tx.resumed_at.is_none() {
          t.blocks[q_idx + 1..next_end]
            .iter()
            .enumerate()
            .find(|(_, b)| starts_stretch_clock_in(&t.blocks, b))
            .map(|(off, _)| {
              let work_idx = q_idx + 1 + off;
              let min_start = ended.or(tx.ended_at).unwrap_or(ceiling);
              let at = final_text_at.get(&(started_at, work_idx)).copied().unwrap_or(ceiling);
              at.max(min_start).min(ceiling)
            })
        } else {
          None
        };
        if let AgentBlock::Text(tx) = &mut t.blocks[idx] {
          if let Some(end) = ended {
            tx.ended_at = Some(end);
            if tx.streaming == Some(true) {
              tx.streaming = Some(false);
            }
          }
          if let Some(resumed) = resumed {
            tx.resumed_at = Some(resumed);
          }
        }
        break;
      }
      AgentBlock::PlanDocument(_) => break,
      b if opens_stretch_after_final(&t.blocks, b) => break,
      _ => {}
    }
  }
}

/// Stamp `ended_at` / `resumed_at` on the latest stretch boundary (`TextBlock` marked final, or `PlanDocumentBlock`).
///
/// A mid-turn `phase: final` block from Codex (`_meta.jetbrains.air.phase: "final_answer"`) carries no `ended_at`
/// until something that opens a new stretch (`opens_stretch_after_final`) lands after it (an async question's
/// follow-up tool, a settled question, a steered prompt, or further work). Its `ended_at` records when that exact
/// final block finished streaming (`final_text_at`), never a later user wait; `resumed_at` lands on the first agent
/// output of the new stretch (`starts_stretch_clock_in`), matching `AgentTurn.responded_at`.
fn mark_stretch_boundaries(t: &mut AgentTurn, started_at: i64, final_text_at: &mut HashMap<(i64, usize), i64>) {
  for idx in (0..t.blocks.len()).rev() {
    match &t.blocks[idx] {
      AgentBlock::Text(tx) if tx.phase == Some(TextPhase::Final) => {
        let tail = &t.blocks[idx + 1..];
        let opened = tail.iter().any(|b| opens_stretch_after_final(&t.blocks, b));
        // A `final` block with no stretch-opening work after it (`F2` at the tail, or `F1 -> pending Q -> F2`) is not
        // an open split yet: keep scanning backwards so an earlier opened boundary (e.g. `final -> steer -> final`, or
        // `PlanDocument -> final`) still gets its `resumed_at` stamped without prematurely timing `F1`
        if !opened {
          continue;
        }
        let has_work = tail.iter().any(|b| starts_stretch_clock_in(&t.blocks, b));
        let needs_end = tx.ended_at.is_none() && opened;
        let needs_resume = tx.resumed_at.is_none() && has_work;
        if needs_end || needs_resume {
          let now = now_ms();
          let ended = if needs_end {
            let recorded = final_text_at.remove(&(started_at, idx));
            let floor = t.responded_at.unwrap_or(started_at);
            Some(recorded.unwrap_or(now).max(floor).min(now))
          } else {
            None
          };
          if let AgentBlock::Text(tx) = &mut t.blocks[idx] {
            if let Some(end) = ended {
              tx.ended_at = Some(end);
              if tx.streaming == Some(true) {
                tx.streaming = Some(false);
              }
            }
            if needs_resume {
              let min_start = tx.ended_at.unwrap_or(now);
              tx.resumed_at = Some(now.max(min_start));
            }
          }
        }
        break;
      }
      AgentBlock::PlanDocument(plan) => {
        if plan.resumed_at.is_none() {
          let tail = &t.blocks[idx + 1..];
          let waiting = tail.iter().any(|b| matches!(b, AgentBlock::Permission(p) if p.plan_id.as_deref() == Some(plan.id.as_str())));
          let approval_id = plan.approval_tool_call_id.as_deref();
          // Exclude the plan's own approval tool call even after `status` flips to Approved, so a steer before any
          // post-approval model output does not start the continuation clock on the old `exit_plan_mode` row
          let started = !waiting
            && tail.iter().any(|b| {
              starts_stretch_clock_in(&t.blocks, b) && !matches!(b, AgentBlock::ToolCall(tc) if approval_id == Some(tc.id.as_str()))
            });
          if started && let AgentBlock::PlanDocument(plan) = &mut t.blocks[idx] {
            let now = now_ms();
            let min_start = plan.ended_at.unwrap_or(now);
            plan.resumed_at = Some(now.max(min_start));
          }
        }
        break;
      }
      _ => {}
    }
  }
}

fn apply_update_kind(s: &mut NormalizeState, u: &Value) -> bool {
  let kind = str_of(u, "sessionUpdate").unwrap_or("");
  match kind {
    "user_message_chunk" => {
      // Appears only during load / resume replay; consecutive chunks merge into the same entry
      let text = content_text(u.get("content").unwrap_or(&Value::Null));
      if user_open(s) {
        if let Some(Turn::User(last)) = s.turns.last_mut() {
          last.text.push_str(&text);
        }
      } else {
        s.turns.push(Turn::User(UserTurn { text: text.into_owned(), ..Default::default() }));
        s.open_user = Some(s.turns.len() - 1);
      }
      true
    }
    "agent_message_chunk" => {
      close_user_turn(s);
      let i = current_agent_turn(s);
      let content = u.get("content").unwrap_or(&Value::Null);
      let img = image_content(content, Some(&s.ctx));
      if let Some(ToolContent::Image(r)) = img {
        clear_retry(s);
        seal(s, i);
        s.image_seq += 1;
        let id = format!("img-{}", s.image_seq);
        agent(s, i).blocks.push(AgentBlock::Image(ImageBlock { id, blob: r.blob, mime_type: r.mime_type, uri: r.uri }));
        return true;
      }
      let text = match img {
        Some(ToolContent::Text { text }) => Cow::Owned(text),
        _ => content_text(content),
      };
      // OpenAI-compatible streams carry `content: ""` beside every reasoning delta (anvil forwards each one), so an
      // empty chunk must not seal the streaming thought and open a new row per thought batch
      if text.is_empty() {
        return false;
      }
      if let Some(found) = s.agent.as_deref().and_then(|a| compaction_text::markers(a, &text))
        && apply_compaction_markers(s, i, &found)
      {
        return true;
      }
      if let Some(found) = s.agent.as_deref().and_then(|a| retry_text::marker(a, &text)) {
        apply_retry_marker(s, &found, &text);
        return true;
      }
      if !text.trim().is_empty() {
        clear_retry(s);
      }
      let phase = match u.pointer("/_meta/jetbrains/air/phase").and_then(Value::as_str) {
        Some("commentary") => Some(TextPhase::Commentary),
        Some("final_answer") => Some(TextPhase::Final),
        _ => None,
      };
      let NormalizeState { turns, ctx, final_text_at, .. } = s;
      if let Some(t) = turns[i].as_agent_mut()
        && let Some(AgentBlock::Text(last)) = t.blocks.last_mut()
        && last.streaming == Some(true)
        && last.phase == phase
      {
        let from = last.markdown.len();
        last.markdown.push_str(&text);
        resolve_markdown_images(last, from, ctx);
        let block_idx = t.blocks.len() - 1;
        if phase == Some(TextPhase::Final)
          && t.stop.is_none()
          && t.ended_at.is_none()
          && let Some(started_at) = t.started_at
        {
          final_text_at.insert((started_at, block_idx), now_ms());
        }
        return true;
      }
      // Whitespace alone opens no reply: it would seal the thought before it for an invisible block
      if text.trim().is_empty() {
        return false;
      }
      seal(s, i);
      let mut block = TextBlock {
        id: None,
        phase,
        markdown: text.into_owned(),
        streaming: Some(true),
        images: None,
        ended_at: None,
        resumed_at: None,
      };
      resolve_markdown_images(&mut block, 0, &s.ctx);
      let live_block = {
        let t = agent(s, i);
        let block_idx = t.blocks.len();
        t.blocks.push(AgentBlock::Text(block));
        t.started_at.filter(|_| t.stop.is_none() && t.ended_at.is_none()).map(|s| (s, block_idx))
      };
      if phase == Some(TextPhase::Final)
        && let Some((started_at, block_idx)) = live_block
      {
        s.final_text_at.insert((started_at, block_idx), now_ms());
      }
      true
    }
    "agent_thought_chunk" => {
      let text = content_text(u.get("content").unwrap_or(&Value::Null));
      // Empty deltas carry no reasoning body and must not create a timed disclosure
      if text.is_empty() {
        return false;
      }
      close_user_turn(s);
      let i = current_agent_turn(s);
      // Another thought is not recovery from a thinking-only Gemini stream. Wait for text or a tool instead.
      if !text.trim().is_empty() && !(s.agent.as_deref() == Some("droid") && agent(s, i).retry.is_some()) {
        clear_retry(s);
      }
      if let Some(AgentBlock::Thought(last)) = agent(s, i).blocks.last_mut()
        && last.streaming == Some(true)
      {
        last.text.push_str(&text);
        return true;
      }
      if text.trim().is_empty() {
        return false;
      }
      seal(s, i);
      let now = now_ms();
      s.thought_started_at = Some(now);
      agent(s, i).blocks.push(AgentBlock::Thought(ThoughtBlock {
        text: text.into_owned(),
        started_at: Some(now),
        duration_sec: None,
        streaming: Some(true),
      }));
      true
    }
    "tool_call" => {
      close_user_turn(s);
      let i = current_agent_turn(s);
      clear_retry(s);
      seal(s, i);
      let id = str_of(u, "toolCallId").unwrap_or("").to_owned();
      // An announcement never revives a finished call of an earlier turn: that id came from another agent session
      // (`settled_before`), so the call gets its own row here and its updates find that row first
      let loc = match find_tool(&s.turns, &id).filter(|&loc| !settled_before(&s.turns, loc, i)) {
        Some(loc) => {
          merge_tool_at(s, loc, u);
          loc
        }
        None => {
          let block = tool_block(u, s, i);
          let t = agent(s, i);
          t.blocks.push(AgentBlock::ToolCall(block));
          (i, t.blocks.len() - 1)
        }
      };
      link_async_task(s, loc);
      time_tool_at(s, i, loc, crate::json::truthy(u.get("rawInput")));
      true
    }
    "tool_call_update" => {
      let i = current_agent_turn(s);
      let id = str_of(u, "toolCallId").unwrap_or("").to_owned();
      let loc = match find_tool(&s.turns, &id) {
        Some(loc) => {
          if !merge_tool_at(s, loc, u) {
            return false;
          }
          loc
        }
        None => {
          // A first sighting through an update: only the call's own fields, rawOutput waits for the next update
          let mut seed = Map::new();
          seed.insert("toolCallId".into(), Value::from(id.clone()));
          seed.insert("title".into(), u.get("title").filter(|v| !v.is_null()).cloned().unwrap_or(Value::from("")));
          for k in ["kind", "status", "content", "locations", "rawInput", "_meta"] {
            if let Some(v) = u.get(k).filter(|v| !v.is_null()) {
              seed.insert(k.into(), v.clone());
            }
          }
          let block = tool_block(&Value::Object(seed), s, i);
          seal(s, i);
          let t = agent(s, i);
          t.blocks.push(AgentBlock::ToolCall(block));
          (i, t.blocks.len() - 1)
        }
      };
      link_async_task(s, loc);
      time_tool_at(s, i, loc, crate::json::truthy(u.get("rawInput")));
      true
    }
    "plan" => {
      let entries: Vec<PlanEntry> = u
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|e| PlanEntry {
          title: str_of(e, "content").unwrap_or("").to_owned(),
          status: e.get("status").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(PlanStatus::Pending),
          priority: e.get("priority").and_then(|v| serde_json::from_value(v.clone()).ok()),
        })
        .collect();
      // Legacy plan notifications are session snapshots; a repeat must not open a history row
      if last_plan_snapshot(&s.turns).is_some_and(|p| same_plan_entries(&p.entries, &entries)) {
        return false;
      }
      close_user_turn(s);
      let i = current_agent_turn(s);
      let has_plan = agent(s, i).blocks.iter().any(|b| matches!(b, AgentBlock::Plan(_)));
      if has_plan {
        for b in &mut agent(s, i).blocks {
          if let AgentBlock::Plan(p) = b {
            p.entries = entries;
            p.changed = true;
            break;
          }
        }
      } else {
        seal(s, i);
        agent(s, i).blocks.push(AgentBlock::Plan(PlanBlock { entries, changed: true }));
      }
      true
    }
    "plan_update" | "plan_removed" => false,
    "usage_update" => {
      let used = u.get("used").and_then(Value::as_f64).unwrap_or(0.0);
      let size = u.get("size").and_then(Value::as_f64).unwrap_or(0.0);
      let cost = u.get("cost").and_then(|c| c.get("amount")).and_then(Value::as_f64).map(Num);
      s.usage = Some(Usage { used: Num(used), size: Num(size), cost, compacted_from: None });
      // The context snapshot belongs to the turn it followed
      if let Some(Turn::Agent(last)) = s.turns.last_mut() {
        last.usage.get_or_insert_with(Default::default).context = Some(ContextUse { used: Num(used), size: Num(size) });
      }
      true
    }
    "available_commands_update" => {
      // The list replaces the previous one wholesale: an empty update clears the menu
      s.commands = u
        .get("availableCommands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| SlashCommand {
          name: str_of(c, "name").unwrap_or("").to_owned(),
          description: str_of(c, "description").unwrap_or("").to_owned(),
          input: c.get("input").and_then(|i| text_of(i, "hint")).map(|h| CommandInput { hint: h.to_owned() }),
          ..Default::default()
        })
        .collect();
      true
    }
    "current_mode_update" => {
      if let Some(modes) = u.pointer("/_meta/acpira~1availableModes").and_then(Value::as_array) {
        controls::apply_modes(&mut s.controls, modes);
      }
      s.controls.mode_id = str_of(u, "currentModeId").map(str::to_owned);
      true
    }
    "config_option_update" => {
      apply_config_options(&mut s.controls, u.get("configOptions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]));
      true
    }
    "session_info_update" => {
      // Agents title after the raw prompt (paths and all) with no length cap; hold them to the host's own title rules
      if let Some(title) = text_of(u, "title").map(|t| crate::util::tidy_title(t, crate::limits::TITLE_MAX)).filter(|t| !t.is_empty()) {
        s.title = Some(title);
      }
      // AIR sessionFailure rides this kind: the payload is only in _meta
      let log = s.log.clone();
      let f = failure_of(u.get("_meta"), log.as_deref().map(|l| l as &dyn Fn(&str)));
      if let Some(f) = f {
        apply_session_failure(s, &f);
      }
      true
    }
    "notice" => apply_notice(s, u),
    "compaction_update" => {
      close_user_turn(s);
      let i = current_agent_turn(s);
      let status = match str_of(u, "status") {
        Some("completed") => CompactionStatus::Completed,
        Some("failed") => CompactionStatus::Failed,
        Some("cancelled") => CompactionStatus::Cancelled,
        _ => CompactionStatus::InProgress,
      };
      let id = str_of(u, "compactionId").unwrap_or("").to_owned();
      let error = if status == CompactionStatus::Failed { text_of(u, "error").map(str::to_owned) } else { None };
      if let Some(b) = find_compaction(&mut s.turns, &id) {
        b.status = status;
        b.error = error.or(b.error.take());
      } else {
        seal(s, i);
        agent(s, i).blocks.push(AgentBlock::Compaction(CompactionBlock { id, status, error }));
      }
      true
    }
    _ => false,
  }
}

/// The highest timestamp already recorded on the last agent turn, so a caller-supplied settle time (such as a late
/// reply's last streamed chunk) never goes earlier than anything in the turn
fn last_turn_floor(turns: &[Turn], detached_since: Option<i64>) -> i64 {
  let mut floor = detached_since.unwrap_or(0);
  if let Some(Turn::Agent(t)) = turns.last() {
    floor = floor.max(t.started_at.unwrap_or(0)).max(t.responded_at.unwrap_or(0));
    for b in &t.blocks {
      match b {
        AgentBlock::ToolCall(tc) => floor = floor.max(tc.started_at.unwrap_or(0)).max(tc.ended_at.unwrap_or(0)),
        AgentBlock::Thought(th) => floor = floor.max(th.started_at.unwrap_or(0)),
        AgentBlock::Text(tx) => floor = floor.max(tx.ended_at.unwrap_or(0)).max(tx.resumed_at.unwrap_or(0)),
        AgentBlock::PlanDocument(p) => floor = floor.max(p.ended_at.unwrap_or(0)).max(p.resumed_at.unwrap_or(0)),
        _ => {}
      }
    }
  }
  floor
}

/// Turn ended: seal streaming blocks, record how it ended; tools still running are marked per stop reason
pub fn end_turn(s: &mut NormalizeState, stop: TurnStop) {
  end_turn_at(s, stop, None);
}

/// Like [`end_turn`], settling at `at` (clamped between the turn's recorded timestamps and now) when the caller knows
/// when the stream actually stopped (such as a late reply that waited out a quiet window before settling)
pub fn end_turn_at(s: &mut NormalizeState, stop: TurnStop, at: Option<i64>) {
  let wall = now_ms();
  let now = match at {
    Some(ts) => ts.max(last_turn_floor(&s.turns, s.idle.detached_since())).min(wall),
    None => wall,
  };
  idle::close_before_seal(s, now);
  // Content after a retry row closes it as recovered, so one still open when the turn ends never got through
  settle_retry(s, if stop == TurnStop::Cancelled { ToolStatus::Cancelled } else { ToolStatus::Failed });
  clear_retry(s);
  {
    let NormalizeState { turns, thought_started_at, pending_input, .. } = s;
    let Some(Turn::Agent(t)) = turns.last_mut() else { return };
    seal_streaming(thought_started_at, t, now);
    t.activity = None;
    t.stop = Some(stop);
    let mut end = now;
    for b in &mut t.blocks {
      if let AgentBlock::ToolCall(tc) = b
        && !async_task_live(tc)
        && tc.status.is_open()
      {
        tc.status = if stop == TurnStop::Cancelled { ToolStatus::Cancelled } else { ToolStatus::Failed };
        time_tool(tc, false, false, pending_input);
        if let Some(te) = tc.ended_at {
          end = end.max(te);
        }
      }
    }
    // Replay-only turns have no live start time; never invent a duration for them
    if t.started_at.is_some() && t.ended_at.is_none() {
      t.ended_at = Some(end);
    }
    pending_input.clear();
  }
  idle::close_after_seal(s);
}

/// session/prompt itself failed: wrap up like a cancellation and keep the error on the turn
pub fn fail_turn(s: &mut NormalizeState, error: TurnError) {
  settle_retry(s, ToolStatus::Failed);
  end_turn(s, TurnStop::Cancelled);
  if let Some(Turn::Agent(t)) = s.turns.last_mut() {
    t.stop = Some(TurnStop::Error);
    t.error = Some(error);
  }
}

/// A session/load replay leaves every block looking mid-stream: seal it without inventing timestamps
pub fn seal_replay(s: &mut NormalizeState) {
  close_user_turn(s);
  for t in s.turns.iter_mut().filter_map(Turn::as_agent_mut) {
    t.activity = None;
    t.retry = None;
    if t.stop.is_none() {
      t.stop = Some(TurnStop::EndTurn);
    }
    for b in &mut t.blocks {
      match b {
        AgentBlock::Text(x) => x.streaming = None,
        AgentBlock::Thought(x) => x.streaming = None,
        AgentBlock::ToolCall(x) if x.status.is_open() => x.status = ToolStatus::Cancelled,
        AgentBlock::Notice(NoticeBlock { retry: Some(r), .. }) if r.status == ToolStatus::InProgress => {
          r.status = ToolStatus::Cancelled;
          r.next_at = None;
        }
        _ => {}
      }
    }
  }
}

pub use crate::platform::file_url::file_url_to_path;

/// What's happening right now: the Activity line
pub fn activity_of(turns: &[Turn]) -> Option<Activity> {
  live_activity(turns).or_else(|| Some(Activity { kind: ToolKind::Think, label: t("host.working") }))
}

/// The specific action in flight (an open tool call, a pending card, streamed reply text); `None` when the
/// only honest label is the generic "Working".
///
/// An open tool call followed by later model output (a thought or reply text) no longer names the activity:
/// the model has moved past it. codex-acp can leave a call `pending` for good (a summoned Codex consult,
/// 2026-10-15: `tool_call` pending, never updated, the command never ran, the model retried another way and
/// went on for half an hour), and scanning for any open call pinned that dead command on the row. Parallel
/// calls of one step sit next to each other with no output between, so a sibling still running keeps counting.
pub fn live_activity(turns: &[Turn]) -> Option<Activity> {
  let Some(Turn::Agent(turn)) = turns.last() else { return None };
  let mut later_output = false;
  for b in turn.blocks.iter().rev() {
    match b {
      AgentBlock::Thought(_) | AgentBlock::Text(_) => later_output = true,
      AgentBlock::ToolCall(tc) if !later_output && tc.background != Some(true) && tc.status.is_open() => {
        return Some(tool_activity(tc));
      }
      AgentBlock::Permission(_) => return Some(Activity { kind: ToolKind::Other, label: t("host.awaitingApproval") }),
      AgentBlock::Question(q) if q.outcome.is_none() => return Some(Activity { kind: ToolKind::Other, label: t("host.awaitingAnswers") }),
      _ => {}
    }
  }
  match turn.blocks.last() {
    Some(AgentBlock::Text(tx)) if tx.streaming == Some(true) => Some(Activity { kind: ToolKind::Other, label: t("host.replying") }),
    _ => None,
  }
}

/// The latest foreground tool call of the last agent turn, open or finished
pub fn latest_step(turns: &[Turn]) -> Option<Activity> {
  let Some(Turn::Agent(turn)) = turns.last() else { return None };
  turn.blocks.iter().rev().find_map(|b| match b {
    AgentBlock::ToolCall(tc) if tc.background != Some(true) => Some(tool_activity(tc)),
    _ => None,
  })
}

fn tool_activity(tc: &ToolCallBlock) -> Activity {
  let raw = tc.target.as_deref().unwrap_or("");
  // Single-line activity summaries must not carry literal newlines into truncated UI labels.
  let single: std::borrow::Cow<'_, str> = if raw.contains(['\r', '\n']) {
    raw.split(['\r', '\n']).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ").into()
  } else {
    raw.into()
  };
  let label = tp("host.doing", &[("verb", &tc.verb), ("target", &single)]);
  Activity { kind: tc.kind, label: label.trim().to_owned() }
}

/// A tool content JSON value, for callers that build updates by hand
pub fn tool_call_update(id: &str, fields: Value) -> Value {
  let mut v = json!({ "sessionUpdate": "tool_call_update", "toolCallId": id });
  if let (Some(o), Some(f)) = (v.as_object_mut(), fields.as_object()) {
    for (k, x) in f {
      o.insert(k.clone(), x.clone());
    }
  }
  v
}

#[cfg(test)]
mod retitled_row_tests {
  use super::*;
  use serde_json::json;

  // The built-in agent turns the row a stream opened for an edit into the row of the to-do list the edit carried
  // (acpira-agent `turn/riders.rs`, `ride_todo`), so the list sits above the edit
  #[test]
  fn a_streamed_row_retitled_todo_becomes_the_to_do_row() {
    let mut s = NormalizeState::new(vec![]);
    let todos = json!({ "todos": [{ "content": "fix it", "status": "in_progress" }] });
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "call-1", "title": "Edit", "kind": "edit", "status": "pending" }));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call-1", "title": "todo", "kind": "other", "status": "pending", "rawInput": todos }));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call-1", "status": "completed", "rawOutput": todos }));
    let loc = find_tool(&s.turns, "call-1").unwrap();
    let AgentBlock::ToolCall(b) = &agent(&mut s, loc.0).blocks[loc.1] else { panic!("not a tool row") };
    assert!(acpira_shared::todo_tools::is_todo_tool(b), "{:?} {:?}", b.verb_key, b.kind);
    assert_eq!(b.todo_entries.as_ref().expect("the to-do bar reads the list")[0].title, "fix it");
  }

  fn row(s: &mut NormalizeState, id: &str) -> ToolCallBlock {
    let loc = find_tool(&s.turns, id).unwrap();
    let AgentBlock::ToolCall(b) = &agent(s, loc.0).blocks[loc.1] else { panic!("not a tool row") };
    b.clone()
  }

  // agy 1.5.16 names its tools beside the ACP fields and titles each row `Run <tool>`
  #[test]
  fn antigravity_tools_read_as_what_they_do() {
    let mut s = NormalizeState::new(vec![]);
    let steps = json!([{ "status": "done", "title": "probe" }, { "status": "in_progress", "title": "wire it" }]);
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "s", "name": "update_steps", "title": "Run update_steps", "kind": "other", "rawInput": { "steps": steps.to_string() } }));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "s", "status": "completed", "rawOutput": "OK" }));
    let b = row(&mut s, "s");
    assert!(acpira_shared::todo_tools::is_todo_tool(&b));
    let entries = b.todo_entries.expect("the input is the resulting list");
    assert_eq!((entries[1].title.as_str(), entries[0].status), ("wire it", PlanStatus::Completed));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "m", "title": "Run post_message", "kind": "other", "rawInput": { "text": "@core Ready for `sheet.rs`\nmore" } }));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "m", "title": "Run post_message", "status": "completed" }));
    let b = row(&mut s, "m");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.sendMessage"), Some("@core Ready for sheet.rs")));
    assert_eq!(b.content, Some(ToolContent::Text { text: "@core Ready for `sheet.rs`\nmore".into() }));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "w", "title": "Run swarm_wait", "kind": "other", "rawInput": { "mentions_only": true, "since": 15 } }));
    let b = row(&mut s, "w");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.awaitSubagent"), Some("#15")));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "rb", "title": "Run read_board", "kind": "other", "rawInput": { "since": 15 } }));
    let b = row(&mut s, "rb");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.readBoard"), Some("#15+")));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "sk", "title": "Run swarm", "kind": "other", "rawInput": { "action": "kill", "name": "core" } }));
    let b = row(&mut s, "sk");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.stopSubagent"), Some("core")));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "ts", "title": "Run manage_task", "kind": "other", "rawInput": { "Action": "status", "TaskId": "02aac3d6/task-166" } }));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "ts", "title": "Run manage_task", "status": "completed" }));
    let b = row(&mut s, "ts");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref(), b.target_mono), (Some("verb.checkTask"), Some("task-166"), Some(true)));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "title": "Run manage_task", "kind": "other", "rawInput": { "Action": "kill", "TaskId": "02aac3d6/task-166" } }));
    let b = row(&mut s, "t");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.stopTask"), Some("task-166")));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "ti", "title": "Run manage_task", "kind": "other", "rawInput": { "Action": "send_input", "TaskId": "02aac3d6/task-166", "Input": "y\n" } }));
    let b = row(&mut s, "ti");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.sendTaskInput"), Some("task-166")));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "tl", "title": "Run manage_task", "kind": "other", "rawInput": { "Action": "list" } }));
    let b = row(&mut s, "tl");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.listTasks"), None));

    // `swarm add` is the subagent tree's delegation row
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "a", "title": "Run swarm", "kind": "other", "rawInput": { "action": "add", "name": "core" } }));
    assert_eq!(row(&mut s, "a").verb_key, None);

    // `schedule`: one-shot timer and recurring cron keep their prompt summary and schedule meta across input-less updates
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "sch1", "title": "Run schedule", "kind": "other", "rawInput": { "DurationSeconds": 300, "Prompt": "Check v2 corpus progress\ndetails" } }));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "sch1", "title": "Run schedule", "status": "completed" }));
    let b = row(&mut s, "sch1");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref(), b.meta.as_deref()), (Some("verb.schedule"), Some("Check v2 corpus progress"), Some("300s")));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "sch2", "title": "Run schedule", "kind": "other", "rawInput": { "CronExpression": "*/5 * * * *", "Prompt": "Poll GPU training" } }));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "sch2", "title": "Run schedule", "status": "completed" }));
    let b = row(&mut s, "sch2");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref(), b.meta.as_deref()), (Some("verb.scheduleCron"), Some("Poll GPU training"), Some("*/5 * * * *")));
  }

  // claude-agent-acp 0.111.0 titles its agent-control tools with the bare name and names them in `_meta.claudeCode`
  #[test]
  fn claude_control_tools_read_as_what_they_do() {
    let mut s = NormalizeState::new(vec![]);
    let call = |id: &str, name: &str, title: &str, input: Value| {
      json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "other", "rawInput": input, "_meta": { "claudeCode": { "toolName": name } } })
    };
    apply_update(&mut s, &call("q", "ToolSearch", "ToolSearch", json!({ "query": "select:WebSearch,WebFetch", "max_results": 2 })));
    let b = row(&mut s, "q");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.loadTools"), Some("WebSearch, WebFetch")));

    apply_update(&mut s, &call("k", "TaskStop", "TaskStop", json!({ "task_id": "bbd73d0x2" })));
    assert_eq!(row(&mut s, "k").target.as_deref(), Some("bbd73d0x2"));
    let stopped = json!({ "message": "Successfully stopped task", "task_id": "bbd73d0x2", "task_type": "local_bash", "command": "cargo test" }).to_string();
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "k", "status": "completed", "rawOutput": stopped, "_meta": { "claudeCode": { "toolName": "TaskStop" } } }));
    let b = row(&mut s, "k");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.kill"), Some("cargo test")));

    apply_update(&mut s, &call("l", "ListAgents", "ListAgents", json!({})));
    let b = row(&mut s, "l");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.listSessions"), None));

    let ask = json!({ "questions": [{ "question": "Which one?", "options": [] }] });
    apply_update(&mut s, &call("a", "AskUserQuestion", "Asking for your input", ask));
    let b = row(&mut s, "a");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.ask"), Some("Which one?")));

    // Claude `ToolSearch` strips `acpira` MCP prefixes while keeping third-party server names readable
    apply_update(
      &mut s,
      &call(
        "q-mcp",
        "ToolSearch",
        "ToolSearch",
        json!({ "query": "select:mcp__acpira__show_image,mcp__github__create_issue" }),
      ),
    );
    let b = row(&mut s, "q-mcp");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.loadTools"), Some("show_image, github: create_issue")));
  }

  #[test]
  fn devin_lists_mcp_tools_then_calls_the_named_tool() {
    // Devin 3000.16.16: the listing's title is already past tense when it opens; the real call has a qualified name.
    let mut s = NormalizeState::new(vec![]);
    let discovery = json!({ "cognition.ai/inferenceToolName": "mcp_list_tools" });
    let found = "\n- `acpira_probe_ping`";
    apply_update(&mut s, &json!({
      "sessionUpdate": "tool_call", "toolCallId": "mcp_list_tools:0", "title": "Listed MCP tools for acpira-probe",
      "rawInput": { "server_name": "acpira-probe" }, "_meta": discovery,
    }));
    assert_eq!(row(&mut s, "mcp_list_tools:0").status, ToolStatus::Pending);
    apply_update(&mut s, &json!({
      "sessionUpdate": "tool_call_update", "toolCallId": "mcp_list_tools:0", "status": "completed", "_meta": discovery,
      "content": [{ "type": "content", "content": { "type": "text", "text": found } }],
    }));
    let b = row(&mut s, "mcp_list_tools:0");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref(), b.mcp_server, b.status), (Some("verb.findTools"), Some("acpira-probe"), None, ToolStatus::Completed));
    // The wire's leading blank line is dropped
    assert_eq!(b.content, Some(ToolContent::Text { text: "- `acpira_probe_ping`".into() }));

    let tool = "mcp__acpira-probe__acpira_probe_ping";
    apply_update(&mut s, &json!({
      "sessionUpdate": "tool_call", "toolCallId": "mcp_call_tool:1", "title": "Calling acpira_probe_ping from acpira-probe", "rawInput": {},
      "_meta": { "cognition.ai/toolName": tool, "cognition.ai/eventType": "mcp_tool_call", "cognition.ai/inferenceToolName": tool },
    }));
    apply_update(&mut s, &json!({
      "sessionUpdate": "tool_call_update", "toolCallId": "mcp_call_tool:1", "status": "completed", "_meta": { "cognition.ai/inferenceToolName": tool },
      "content": [{ "type": "content", "content": { "type": "text", "text": "pong" } }],
    }));
    let b = row(&mut s, "mcp_call_tool:1");
    assert_eq!((b.verb_key, b.target.as_deref(), b.mcp_server.as_deref()), (None, Some("ping"), Some("acpira-probe")));
    assert_eq!(b.content, Some(ToolContent::Text { text: "pong".into() }));
  }

  #[test]
  fn grok_tool_discovery_uses_its_own_verb_and_keeps_a_failure() {
    let mut s = NormalizeState::new(vec![]);
    apply_update(&mut s, &json!({
      "sessionUpdate": "tool_call", "toolCallId": "g", "title": "Use tool acpira Bash", "kind": "other",
      "_meta": { "x.ai/tool": { "name": "search_tool" } },
    }));
    apply_update(&mut s, &json!({
      "sessionUpdate": "tool_call_update", "toolCallId": "g", "status": "failed", "kind": "search",
      "content": [{ "type": "content", "content": { "type": "text", "text": "Server unavailable" } }],
    }));
    let b = row(&mut s, "g");
    assert_eq!((b.kind, b.verb_key.as_deref(), b.target.as_deref(), b.status), (ToolKind::Other, Some("verb.findTools"), Some("acpira Bash"), ToolStatus::Failed));
    assert_eq!(b.content, Some(ToolContent::Text { text: "Server unavailable".into() }));

    // A call sharing the title shape is not mistaken for tool discovery.
    apply_update(&mut s, &json!({
      "sessionUpdate": "tool_call", "toolCallId": "use", "title": "Use tool acpira Bash", "kind": "other",
      "rawInput": { "tool_name": "acpira__Bash", "tool_input": {} }, "_meta": { "x.ai/tool": { "name": "use_tool" } },
    }));
    assert_eq!(row(&mut s, "use").verb_key, None);
  }

  // Droid 1.28.0 `TaskOutput`: titled after the Task it reads, the child named in `_meta`; the result update has no title
  #[test]
  fn droid_task_output_reads_as_waiting_for_its_subagent() {
    let mut s = NormalizeState::new(vec![]);
    let call = |id: &str, title: &str, block: bool| {
      json!({
        "sessionUpdate": "tool_call", "toolCallId": id, "name": "TaskOutput", "title": title, "kind": "execute", "status": "pending",
        "rawInput": { "task_id": "c0ffee", "block": block, "timeout": 30000 },
        "_meta": { "subagent_session_info": { "session_id": "c0ffee", "message_start_index": 0 } },
      })
    };
    apply_update(&mut s, &call("w", "Wait for Explorer: Classify rust host acp hunks", true));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "w", "name": "TaskOutput", "status": "completed", "rawOutput": { "text": "report" } }));
    let b = row(&mut s, "w");
    assert_eq!((b.kind, b.verb_key.as_deref(), b.target.as_deref()), (ToolKind::Other, Some("verb.awaitSubagent"), Some("Explorer: Classify rust host acp hunks")));
    assert_eq!(b.subagent_id, None, "the wait is not the delegation row");

    apply_update(&mut s, &call("c", "Check Worker: Fix flaky test", false));
    let b = row(&mut s, "c");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.subagentStatus"), Some("Worker: Fix flaky test")));

    // An id naming no subagent task leaves droid's placeholder `task`, which only repeats the verb
    apply_update(&mut s, &call("u", "Wait for task", true));
    let b = row(&mut s, "u");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.awaitSubagent"), None));
  }

  #[test]
  fn droid_tool_search_loads_clean_tool_names_without_special_tool_hijack() {
    let mut s = NormalizeState::new(vec![]);
    // Droid 1.28.0 `ToolSearch`: top-level `name`, kind `search`, `select:tools.mcp.acpira.*` query
    apply_update(
      &mut s,
      &json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ts-1",
        "name": "ToolSearch",
        "kind": "search",
        "title": "Search tools: tools.mcp.acpira.Bash, tools.mcp.acpira.Write, tools.mcp.acpira.Read",
        "status": "in_progress",
        "rawInput": { "query": "select:tools.mcp.acpira.Bash,tools.mcp.acpira.Write,tools.mcp.acpira.Read" },
      }),
    );
    // Input-less completion update keeps the cleaned target and `verb.loadTools`
    apply_update(
      &mut s,
      &json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "ts-1",
        "name": "ToolSearch",
        "status": "completed",
      }),
    );
    let b = row(&mut s, "ts-1");
    assert_eq!(
      (b.kind, b.verb_key.as_deref(), b.target.as_deref(), b.target_mono),
      (ToolKind::Other, Some("verb.loadTools"), Some("Bash, Write, Read"), Some(false))
    );

    // A `ToolSearch` ending with `tools.mcp.acpira.search_sessions` must stay `verb.loadTools`, not `verb.searchSessions`
    apply_update(
      &mut s,
      &json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ts-2",
        "name": "ToolSearch",
        "kind": "search",
        "title": "Search tools: tools.WebSearch, tools.FetchUrl, tools.mcp.acpira.Read, tools.mcp.github.create_issue, tools.mcp.acpira.search_sessions",
        "status": "completed",
        "rawInput": { "query": "SELECT:tools.WebSearch,tools.FetchUrl,tools.mcp.acpira.Read,tools.mcp.github.create_issue,tools.mcp.acpira.search_sessions" },
      }),
    );
    let b = row(&mut s, "ts-2");
    assert_eq!(
      (b.kind, b.verb_key.as_deref(), b.target.as_deref()),
      (ToolKind::Other, Some("verb.loadTools"), Some("WebSearch, FetchUrl, Read, github: create_issue, search_sessions"))
    );

    // Title-only fallback and keyword search
    apply_update(
      &mut s,
      &json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ts-3",
        "kind": "search",
        "title": "Search tools: tools.WebSearch, tools.FetchUrl, acpira___Bash, linear___list_issues",
        "status": "completed",
      }),
    );
    let b = row(&mut s, "ts-3");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.loadTools"), Some("WebSearch, FetchUrl, Bash, linear: list_issues")));

    apply_update(
      &mut s,
      &json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "ts-4",
        "name": "ToolSearch",
        "kind": "search",
        "title": "Search tools: slack messages",
        "status": "completed",
        "rawInput": { "query": "slack messages" },
      }),
    );
    let b = row(&mut s, "ts-4");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.loadTools"), Some("slack messages")));

    // Top-level `TaskStop` without `_meta.claudeCode`
    apply_update(
      &mut s,
      &json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "stop-1",
        "name": "TaskStop",
        "kind": "other",
        "status": "completed",
        "rawInput": { "task_id": "job-7" },
      }),
    );
    let b = row(&mut s, "stop-1");
    assert_eq!((b.verb_key.as_deref(), b.target.as_deref()), (Some("verb.kill"), Some("job-7")));

    // Non-ToolSearch row whose title merely ends with an Acpira MCP tool name is not hijacked
    apply_update(
      &mut s,
      &json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "cmd-1",
        "kind": "execute",
        "title": "echo mcp__acpira__show_image",
        "status": "completed",
        "rawInput": { "command": "echo mcp__acpira__show_image" },
      }),
    );
    let b = row(&mut s, "cmd-1");
    assert_eq!((b.kind, b.verb_key.as_deref(), b.target.as_deref()), (ToolKind::Execute, None, Some("echo mcp__acpira__show_image")));
  }
}

#[cfg(test)]
mod message_phase_tests {
  use super::*;

  #[test]
  fn streams_air_commentary_and_final_answer_in_separate_blocks() {
    let mut s = NormalizeState::default();
    let chunk = |phase: &str, text: &str| json!({
      "sessionUpdate": "agent_message_chunk",
      "content": { "type": "text", "text": text },
      "_meta": { "jetbrains": { "air": { "version": 1, "phase": phase } } },
    });

    apply_update(&mut s, &chunk("commentary", "Checking"));
    let AgentBlock::Text(first) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("expected commentary") };
    assert_eq!(first.phase, Some(TextPhase::Commentary));
    assert_eq!(first.streaming, Some(true));

    apply_update(&mut s, &chunk("commentary", " the project."));
    apply_update(&mut s, &chunk("final_answer", "All clear."));
    let [AgentBlock::Text(progress), AgentBlock::Text(reply)] = s.turns[0].as_agent().unwrap().blocks.as_slice() else {
      panic!("expected two text blocks");
    };
    assert_eq!((progress.phase, progress.markdown.as_str(), progress.streaming), (Some(TextPhase::Commentary), "Checking the project.", Some(false)));
    assert_eq!((reply.phase, reply.markdown.as_str(), reply.streaming), (Some(TextPhase::Final), "All clear.", Some(true)));
  }
}

#[cfg(test)]
mod notice_tests {
  use super::*;
  use serde_json::json;

  // claude-agent-acp 0.93.0 acknowledges a stopped background task with an info notice after the turn ended
  #[test]
  fn a_notice_after_the_reply_becomes_its_own_row_on_the_settled_turn() {
    let mut s = NormalizeState::new(vec![]);
    apply_update(&mut s, &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "waiting on [08:" } }));
    end_turn(&mut s, TurnStop::EndTurn);
    let task = json!({ "sessionUpdate": "notice", "severity": "info", "title": "Task stopped by user", "description": "grep \"^[08:(0[0-9]\" log." });
    assert!(apply_update(&mut s, &task));
    assert!(apply_update(&mut s, &json!({ "sessionUpdate": "notice", "severity": "warning", "title": "Model fallback" })));
    assert!(!apply_update(&mut s, &json!({ "sessionUpdate": "notice", "severity": "info", "title": " " })));
    assert_eq!(s.turns.len(), 1);
    let Some(Turn::Agent(t)) = s.turns.last() else { panic!("no agent turn") };
    assert_eq!(t.stop, Some(TurnStop::EndTurn));
    let AgentBlock::Text(reply) = &t.blocks[0] else { panic!("reply first") };
    assert_eq!(reply.markdown, "waiting on [08:");
    let AgentBlock::Notice(n) = &t.blocks[1] else { panic!("notice row") };
    assert_eq!((n.id.as_str(), n.severity, n.info, n.title.as_str()), ("notice:1", Severity::Warning, true, "Task stopped by user"));
    assert_eq!(n.details.as_deref(), Some("grep \"^[08:(0[0-9]\" log."));
    let AgentBlock::Notice(n) = &t.blocks[2] else { panic!("second notice row") };
    assert_eq!((n.id.as_str(), n.severity, n.info), ("notice:2", Severity::Warning, false));
  }
}

#[cfg(test)]
mod stretch_timing_tests {
  use super::*;
  use crate::acp::transcript::plans::capture_plan;
  use serde_json::json;

  fn live_state(started_at: i64) -> NormalizeState {
    NormalizeState::new(vec![Turn::Agent(AgentTurn { started_at: Some(started_at), responded_at: Some(started_at + 100), ..Default::default() })])
  }

  #[test]
  fn resumed_at_lands_on_the_first_work_block_after_a_final_reply() {
    let mut s = live_state(1_000);
    s.turns[0].as_agent_mut().unwrap().blocks.push(AgentBlock::Text(TextBlock {
      id: None,
      phase: Some(TextPhase::Final),
      markdown: "waiting".into(),
      streaming: Some(false),
      images: None,
      ended_at: Some(5_000),
      resumed_at: None,
    }));
    // Status rows beside the reply do not start the next stretch's clock
    apply_update(&mut s, &json!({ "sessionUpdate": "notice", "severity": "info", "title": "note" }));
    let AgentBlock::Text(tx) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("final text") };
    assert_eq!(tx.resumed_at, None);
    // Real work opens the stretch and stamps resumed_at once
    apply_update(&mut s, &json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "checking" } }));
    let first = match &s.turns[0].as_agent().unwrap().blocks[0] {
      AgentBlock::Text(tx) => tx.resumed_at.expect("resumed_at stamped"),
      _ => panic!("final text"),
    };
    apply_update(&mut s, &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "all done" } }));
    let AgentBlock::Text(tx) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("final text") };
    assert_eq!(tx.resumed_at, Some(first));
  }

  #[test]
  fn plan_boundary_waits_for_post_approval_work_before_stamping_resumed_at() {
    let mut s = live_state(1_000);
    let write = json!({
      "sessionUpdate": "tool_call", "toolCallId": "w1", "title": "Write plan", "kind": "edit", "status": "completed",
      "rawInput": { "path": "/repo/.grok/sessions/s1/plan.md", "content": "# Plan\n\nDo it." }
    });
    apply_update(&mut s, &write);
    let pid = capture_plan(&mut s.turns, &write).expect("plan captured");
    let plan = |s: &NormalizeState| {
      s.turns[0]
        .as_agent()
        .unwrap()
        .blocks
        .iter()
        .find_map(|b| match b {
          AgentBlock::PlanDocument(p) => Some(p.clone()),
          _ => None,
        })
        .unwrap()
    };
    assert!(plan(&s).ended_at.is_some());
    assert_eq!(plan(&s).resumed_at, None);
    // Pre-approval exit_plan_mode arrives after the plan card: capture_plan clears any premature resumed_at
    let exit = json!({ "sessionUpdate": "tool_call", "toolCallId": "exit1", "title": "exit_plan_mode", "kind": "switch_mode", "status": "pending" });
    apply_update(&mut s, &exit);
    capture_plan(&mut s.turns, &exit);
    assert_eq!(plan(&s).resumed_at, None);
    // While the approval card is pending, resumed_at stays unset
    s.turns[0].as_agent_mut().unwrap().blocks.push(AgentBlock::Permission(PermissionBlock {
      id: "perm1".into(), title: "Build".into(), command: None, description: None, plan_id: Some(pid), default_to_no: None, options: vec![],
    }));
    mark_responded(&mut s);
    assert_eq!(plan(&s).resumed_at, None);
    // Approval clears the card and marks the plan approved; the next update starts the continuation clock
    s.turns[0].as_agent_mut().unwrap().blocks.retain(|b| !matches!(b, AgentBlock::Permission(_)));
    if let Some(AgentBlock::PlanDocument(p)) = s.turns[0].as_agent_mut().unwrap().blocks.iter_mut().find(|b| matches!(b, AgentBlock::PlanDocument(_))) {
      p.status = PlanDocStatus::Approved;
    }
    apply_update(&mut s, &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "building" } }));
    assert!(plan(&s).resumed_at.is_some());
  }

  #[test]
  fn end_turn_at_uses_the_supplied_time_and_clamps_to_the_turn_floor() {
    let base = now_ms() - 30_000;
    let mut s = live_state(base);
    s.turns[0].as_agent_mut().unwrap().blocks.push(AgentBlock::Text(TextBlock {
      id: None, phase: Some(TextPhase::Final), markdown: "first".into(), streaming: Some(false), images: None,
      ended_at: Some(base + 5_000), resumed_at: Some(base + 12_000),
    }));
    // Settling at last stream time (base + 16_000) drops the trailing quiet wait instead of stamping now_ms()
    end_turn_at(&mut s, TurnStop::EndTurn, Some(base + 16_000));
    assert_eq!(s.turns[0].as_agent().unwrap().ended_at, Some(base + 16_000));
    // A timestamp earlier than the stretch's own resumed_at clamps up to the floor
    let mut s2 = live_state(base);
    s2.turns[0].as_agent_mut().unwrap().blocks.push(AgentBlock::Text(TextBlock {
      id: None, phase: Some(TextPhase::Final), markdown: "first".into(), streaming: Some(false), images: None,
      ended_at: Some(base + 5_000), resumed_at: Some(base + 12_000),
    }));
    end_turn_at(&mut s2, TurnStop::EndTurn, Some(base + 11_000));
    assert_eq!(s2.turns[0].as_agent().unwrap().ended_at, Some(base + 12_000));
  }

  fn air_chunk(phase: &str, text: &str) -> Value {
    json!({
      "sessionUpdate": "agent_message_chunk",
      "content": { "type": "text", "text": text },
      "_meta": { "jetbrains": { "air": { "version": 1, "phase": phase } } },
    })
  }

  fn question_block(id: &str, tool_call_id: Option<&str>, outcome: Option<QuestionOutcome>) -> AgentBlock {
    AgentBlock::Question(QuestionBlock {
      id: id.into(),
      tool_call_id: tool_call_id.map(str::to_owned),
      message: None,
      questions: vec![],
      outcome,
      answers: None,
      images: None,
      answer_images: None,
    })
  }

  #[test]
  fn mid_turn_final_answer_stamps_ended_at_and_resumed_at_when_work_continues() {
    let base = now_ms() - 60_000;
    let mut s = live_state(base);
    apply_update(&mut s, &air_chunk("commentary", "Investigating."));
    apply_update(&mut s, &air_chunk("final_answer", "Which spot flashed? Keeping tests running."));
    // Simulate time passing between the final_answer completing and the follow-up tool call arriving
    let final_finished = base + 15_000;
    s.final_text_at.insert((base, 1), final_finished);
    let q_idx = s.turns[0].as_agent().unwrap().blocks.len();
    s.turns[0].as_agent_mut().unwrap().blocks.push(question_block("q-1", None, None));
    mark_question_opened(&mut s, q_idx);

    // Pending question persists the reply's observed end time on disk (for restart safety) without opening a stretch
    let AgentBlock::Text(mid) = &s.turns[0].as_agent().unwrap().blocks[1] else { panic!("final text") };
    assert_eq!((mid.ended_at, mid.resumed_at), (Some(final_finished), None));

    // Follow-up work (Codex async question continuation) opens the second stretch and times both sides
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run", "kind": "execute", "status": "in_progress" }));
    let AgentBlock::Text(mid) = &s.turns[0].as_agent().unwrap().blocks[1] else { panic!("final text") };
    assert_eq!(mid.ended_at, Some(final_finished));
    let resumed = mid.resumed_at.expect("second stretch resumed_at");
    assert!(resumed > final_finished, "resumed_at ({resumed}) should follow final_finished ({final_finished})");

    // Trailing final_answer at the real end of the turn stays unstamped
    apply_update(&mut s, &air_chunk("final_answer", "Fixed."));
    end_turn(&mut s, TurnStop::EndTurn);
    let turn_end = s.turns[0].as_agent().unwrap().ended_at.expect("turn ended_at");
    assert!(turn_end >= resumed, "turn_end ({turn_end}) >= resumed ({resumed})");
    let blocks = &s.turns[0].as_agent().unwrap().blocks;
    let AgentBlock::Text(tail) = blocks.last().unwrap() else { panic!("tail final") };
    assert_eq!((tail.ended_at, tail.resumed_at), (None, None));
  }

  #[test]
  fn mid_turn_final_answer_followed_by_steer_or_settled_question_times_stretch_without_counting_user_wait() {
    let base = now_ms() - 60_000;
    let mut s = live_state(base);
    apply_update(&mut s, &air_chunk("final_answer", "First reply."));
    let first_end = base + 10_000;
    s.final_text_at.insert((base, 0), first_end);

    // A steer closes stretch 1 at the reply's own end time and waits for agent output before stamping resumed_at
    push_steer(&mut s, SteerBlock { id: "s1".into(), text: "actually check mobile".into(), attachments: None });
    let AgentBlock::Text(first) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("first final") };
    assert_eq!(first.ended_at, Some(first_end));
    assert_eq!(first.resumed_at, None);

    // A direct final_answer reply to the steer must still stamp resumed_at on the earlier boundary
    apply_update(&mut s, &air_chunk("final_answer", "Second reply."));
    // Place stretch 2 monotonically inside [first_end, now] before simulating a further user wait on q-2
    let first_resumed = base + 18_000;
    if let AgentBlock::Text(first) = &mut s.turns[0].as_agent_mut().unwrap().blocks[0] {
      assert!(first.resumed_at.expect("post-steer resumed_at") >= first_end);
      first.resumed_at = Some(first_resumed);
    }
    let blocks = &s.turns[0].as_agent().unwrap().blocks;
    let AgentBlock::Text(second) = &blocks[2] else { panic!("second final") };
    assert_eq!((second.ended_at, second.resumed_at), (None, None));

    // Same for a synchronous question settled after a user wait, then answered by a direct final_answer
    let second_end = base + 25_000;
    s.final_text_at.insert((base, 2), second_end);
    s.turns[0].as_agent_mut().unwrap().blocks.push(question_block("q-2", None, None));
    if let Some(AgentBlock::Question(q)) = s.turns[0].as_agent_mut().unwrap().blocks.last_mut() {
      q.outcome = Some(QuestionOutcome::Answered);
    }
    mark_question_settled(&mut s, 0, "q-2");
    let AgentBlock::Text(second) = &s.turns[0].as_agent().unwrap().blocks[2] else { panic!("second final") };
    assert_eq!(second.ended_at, Some(second_end));
    assert_eq!(second.streaming, Some(false));
    assert_eq!(second.resumed_at, None);

    apply_update(&mut s, &air_chunk("final_answer", "Third reply."));
    let AgentBlock::Text(second) = &s.turns[0].as_agent().unwrap().blocks[2] else { panic!("second final") };
    let second_resumed = second.resumed_at.expect("post-question resumed_at");
    assert!(first_end <= first_resumed && first_resumed <= second_end && second_end <= second_resumed,
      "monotonic stretch bounds failed: {first_end} <= {first_resumed} <= {second_end} <= {second_resumed}");
  }

  #[test]
  fn paired_question_tool_does_not_start_stretch_clock_early_and_failed_tool_reopens_it() {
    let base = now_ms() - 60_000;
    let mut s = live_state(base);
    apply_update(&mut s, &air_chunk("final_answer", "Which target?"));
    let reply_end = base + 10_000;
    s.final_text_at.insert((base, 0), reply_end);

    // Ask-user tool arrives before its paired QuestionBlock: mark_responded initially sees an ordinary tool call
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "ask-1", "title": "AskUserQuestion", "kind": "other", "status": "in_progress" }));
    // Pairing the QuestionBlock clears the premature resumed_at while preserving the reply's observed end time on disk
    let q_idx = s.turns[0].as_agent().unwrap().blocks.len();
    s.turns[0].as_agent_mut().unwrap().blocks.push(question_block("q-1", Some("ask-1"), None));
    mark_question_opened(&mut s, q_idx);
    let AgentBlock::Text(first) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("first final") };
    assert_eq!((first.ended_at, first.resumed_at), (Some(reply_end), None));

    // User answers after a wait -> first gets reply_end (not wait time), resumed_at still waits for agent work
    if let Some(AgentBlock::Question(q)) = s.turns[0].as_agent_mut().unwrap().blocks.get_mut(q_idx) {
      q.outcome = Some(QuestionOutcome::Answered);
    }
    mark_question_settled(&mut s, 0, "q-1");
    let AgentBlock::Text(first) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("first final") };
    assert_eq!(first.ended_at, Some(reply_end));
    assert_eq!(first.resumed_at, None);

    // First post-answer output stamps resumed_at now (after the user wait)
    apply_update(&mut s, &air_chunk("commentary", "Continuing."));
    let AgentBlock::Text(first) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("first final") };
    assert!(first.resumed_at.expect("post-answer resumed_at") > reply_end);

    // A paired question tool that fails stays visible in splitPlanSections, so it opens the stretch on failure
    let mut s2 = live_state(base);
    apply_update(&mut s2, &air_chunk("final_answer", "Trying ask tool."));
    let end2 = base + 12_000;
    s2.final_text_at.insert((base, 0), end2);
    apply_update(&mut s2, &json!({ "sessionUpdate": "tool_call", "toolCallId": "ask-2", "title": "AskUserQuestion", "kind": "other", "status": "in_progress" }));
    let q2 = s2.turns[0].as_agent().unwrap().blocks.len();
    s2.turns[0].as_agent_mut().unwrap().blocks.push(question_block("q-2", Some("ask-2"), None));
    mark_question_opened(&mut s2, q2);
    apply_update(&mut s2, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "ask-2", "status": "failed" }));
    let AgentBlock::Text(first2) = &s2.turns[0].as_agent().unwrap().blocks[0] else { panic!("first2 final") };
    assert_eq!(first2.ended_at, Some(end2));
    assert!(first2.resumed_at.expect("failed question tool opens stretch") >= end2);
  }

  #[test]
  fn two_final_answers_around_a_pending_question_keep_per_block_timestamps_and_cross_turn_isolation() {
    let base = now_ms() - 60_000;
    let mut s = live_state(base);
    apply_update(&mut s, &air_chunk("final_answer", "First."));
    let f1_end = base + 10_000;
    s.final_text_at.insert((base, 0), f1_end);
    let q_idx = s.turns[0].as_agent().unwrap().blocks.len();
    s.turns[0].as_agent_mut().unwrap().blocks.push(question_block("q-1", None, None));
    mark_question_opened(&mut s, q_idx);

    // Second final_answer while q-1 is still pending must NOT stamp F1.resumed_at or overwrite F1.ended_at
    apply_update(&mut s, &air_chunk("final_answer", "Second."));
    let f2_end = base + 20_000;
    s.final_text_at.insert((base, 2), f2_end);
    let blocks = &s.turns[0].as_agent().unwrap().blocks;
    let AgentBlock::Text(f1) = &blocks[0] else { panic!("f1") };
    let AgentBlock::Text(f2) = &blocks[2] else { panic!("f2") };
    assert_eq!((f1.ended_at, f1.resumed_at), (Some(f1_end), None));
    assert_eq!((f2.ended_at, f2.resumed_at), (None, None));

    // When q-1 later settles, F1 consumes f1_end and F2 retains f2_end for any later split after F2
    if let AgentBlock::Question(q) = &mut s.turns[0].as_agent_mut().unwrap().blocks[1] {
      q.outcome = Some(QuestionOutcome::Answered);
    }
    mark_question_settled(&mut s, 0, "q-1");
    let AgentBlock::Text(f1) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("f1") };
    assert_eq!(f1.ended_at, Some(f1_end));
    assert_eq!(f1.resumed_at, Some(f2_end));

    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run", "kind": "execute", "status": "in_progress" }));
    let AgentBlock::Text(f2) = &s.turns[0].as_agent().unwrap().blocks[2] else { panic!("f2") };
    assert_eq!(f2.ended_at, Some(f2_end));
    assert!(f2.resumed_at.expect("f2 resumed_at") >= f2_end);

    // Late question settlement on turn 0 must never clear a newer turn's final_text_at entry
    end_turn(&mut s, TurnStop::EndTurn);
    let t2_start = now_ms() - 5_000;
    s.turns.push(Turn::Agent(AgentTurn { started_at: Some(t2_start), responded_at: Some(t2_start + 100), ..Default::default() }));
    apply_update(&mut s, &air_chunk("final_answer", "Turn 2 final."));
    let t2_end = t2_start + 1_000;
    s.final_text_at.insert((t2_start, 0), t2_end);
    mark_question_settled(&mut s, 0, "q-1");
    assert_eq!(s.final_text_at.get(&(t2_start, 0)), Some(&t2_end));
  }

  #[test]
  fn approved_plan_followed_by_steer_does_not_start_clock_on_exit_plan_mode_tool() {
    let base = now_ms() - 30_000;
    let mut s = live_state(base);
    let write = json!({
      "sessionUpdate": "tool_call", "toolCallId": "w1", "title": "Write plan", "kind": "edit", "status": "completed",
      "rawInput": { "path": "/repo/.grok/sessions/s1/plan.md", "content": "# Plan\n\nDo it." }
    });
    apply_update(&mut s, &write);
    let pid = capture_plan(&mut s.turns, &write).expect("plan captured");
    let exit = json!({ "sessionUpdate": "tool_call", "toolCallId": "exit1", "title": "exit_plan_mode", "kind": "switch_mode", "status": "pending" });
    apply_update(&mut s, &exit);
    capture_plan(&mut s.turns, &exit);
    s.turns[0].as_agent_mut().unwrap().blocks.push(AgentBlock::Permission(PermissionBlock {
      id: "perm1".into(), title: "Build".into(), command: None, description: None, plan_id: Some(pid), default_to_no: None, options: vec![],
    }));

    // Approving removes the permission card and sets Approved while `exit1` remains in the tail
    s.turns[0].as_agent_mut().unwrap().blocks.retain(|b| !matches!(b, AgentBlock::Permission(_)));
    if let Some(AgentBlock::PlanDocument(p)) = s.turns[0].as_agent_mut().unwrap().blocks.iter_mut().find(|b| matches!(b, AgentBlock::PlanDocument(_))) {
      p.status = PlanDocStatus::Approved;
    }
    // Steering before any post-approval model output must not stamp plan.resumed_at via `exit1`
    push_steer(&mut s, SteerBlock { id: "st-1".into(), text: "also add tests".into(), attachments: None });
    let resumed_after_steer = s.turns[0].as_agent().unwrap().blocks.iter().find_map(|b| match b {
      AgentBlock::PlanDocument(p) => Some(p.resumed_at),
      _ => None,
    }).unwrap();
    assert_eq!(resumed_after_steer, None);

    // First real post-approval output starts the continuation clock
    apply_update(&mut s, &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Building now." } }));
    let resumed_after_work = s.turns[0].as_agent().unwrap().blocks.iter().find_map(|b| match b {
      AgentBlock::PlanDocument(p) => Some(p.resumed_at),
      _ => None,
    }).unwrap();
    assert!(resumed_after_work.is_some());
  }

  #[test]
  fn cancelling_a_trailing_question_after_end_turn_still_stamps_the_preceding_final_answer() {
    let base = now_ms() - 60_000;
    let mut s = live_state(base);
    apply_update(&mut s, &air_chunk("final_answer", "Any preference?"));
    let reply_end = base + 8_000;
    s.final_text_at.insert((base, 0), reply_end);
    s.turns[0].as_agent_mut().unwrap().blocks.push(question_block("q-3", None, None));
    end_turn(&mut s, TurnStop::EndTurn);
    if let Some(AgentBlock::Question(q)) = s.turns[0].as_agent_mut().unwrap().blocks.last_mut() {
      q.outcome = Some(QuestionOutcome::Cancelled);
    }
    mark_question_settled(&mut s, 0, "q-3");
    let AgentBlock::Text(first) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("first final") };
    assert_eq!(first.ended_at, Some(reply_end));
    assert_eq!(first.resumed_at, None);
  }

  #[test]
  fn replayed_mid_turn_final_answer_never_invents_stretch_timestamps() {
    let mut s = NormalizeState::default();
    apply_update(&mut s, &air_chunk("final_answer", "Replayed mid-turn."));
    apply_update(&mut s, &json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run", "kind": "execute", "status": "completed" }));
    let AgentBlock::Text(first) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("replayed final") };
    assert_eq!((first.ended_at, first.resumed_at), (None, None));
  }
}
