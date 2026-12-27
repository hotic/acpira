//! Periodic disk metadata poller for Antigravity (`agy` 1.5.16) native `/swarm` workers and `invoke_subagent`
//! children, and for the model an orchestrator's execution steps run on (`vendors/antigravity_subagents.rs`). Runs only
//! while an Antigravity session has live child nodes or a running orchestrator round, and skips unchanged files by
//! size + mtime.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::task::AbortHandle;

use acpira_shared::transcript::{ToolContent, ToolStatus, Turn};

use crate::accounts::antigravity::STORE_ENV;
use crate::acp::session::updates::current_turn_index;
use crate::acp::session::{AcpSession, Core};
use crate::acp::transcript::normalize::find_tool_mut;
use crate::acp::transcript::subagent_tree::RouteCtx;
use crate::acp::vendors::Vendor;
use crate::acp::vendors::antigravity::worker_name;
use crate::acp::vendors::antigravity_subagents::{AntigravityMetaCursor, brain_dir};
use crate::acp::vendors::antigravity_tasks::{AntigravityTaskCursor, ManageTaskAction, short_task_id};
use crate::json::slice16;
use crate::limits::TOOL_OUTPUT_MAX;
use crate::util::now_ms;

const POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// Fast initial tick right after a delegation or first child tool call arrives so worker names resolve promptly
const FAST_INITIAL: Duration = Duration::from_millis(150);
const MAX_PENDING_SWARM_CALLS: usize = 32;
const MAX_ENRICH_POLLS: u8 = 3;

enum PendingSwarmCall {
  ReadBoard { id: String, since: u64, polls: u8 },
  SwarmStatus { id: String, polls: u8 },
}

struct PendingTaskCall {
  id: String,
  action: ManageTaskAction,
  task_id: Option<String>,
  input: Option<String>,
  started_at: i64,
  polls: u8,
}

#[derive(Default)]
pub(crate) struct AntigravitySubagents {
  cursor: AntigravityMetaCursor,
  tasks: AntigravityTaskCursor,
  /// Resolved account `--gemini-dir` (`None` = not resolved yet; `Some(None)` = default `~/.gemini`)
  gemini_dir: Option<Option<PathBuf>>,
  timer: Option<AbortHandle>,
  inflight: bool,
  /// Root `read_board` / `swarm { action: "status" }` calls waiting for disk enrichment (agy omits their output on ACP)
  pending_calls: Vec<PendingSwarmCall>,
  /// Root `manage_task` calls waiting for disk-backed task description and output (`agy acp` omits both on the wire)
  pending_tasks: Vec<PendingTaskCall>,
}

impl AntigravitySubagents {
  /// Drops the cached `--gemini-dir` when a new process attaches (e.g. after switching accounts)
  pub(crate) fn reset_dir(&mut self) {
    self.gemini_dir = None;
  }
}

impl AcpSession {
  /// Starts polling `.system_generated/` while any Antigravity child node is still running or a root swarm / task
  /// tool row is waiting for disk enrichment
  pub(crate) fn schedule_antigravity_subagents(&self, c: &mut Core, fast: bool) {
    if self.vendor != Vendor::Antigravity
      || c.acp_session_id.is_none()
      || c.agy_subagents.timer.is_some()
      || c.agy_subagents.inflight
      || (!c.tree.has_running_antigravity() && c.agy_subagents.pending_calls.is_empty() && c.agy_subagents.pending_tasks.is_empty())
    {
      return;
    }
    let delay = if fast { FAST_INITIAL } else { POLL_INTERVAL };
    let weak = self.me.clone();
    let handle = tokio::spawn(async move {
      tokio::time::sleep(delay).await;
      let Some(me) = weak.upgrade() else { return };
      me.core.lock().agy_subagents.timer = None;
      me.poll_antigravity_subagents().await;
      let mut c = me.core.lock();
      me.schedule_antigravity_subagents(&mut c, false);
    });
    c.agy_subagents.timer = Some(handle.abort_handle());
  }

  /// Tracks root `read_board` and `swarm { action: "status" }` tool calls and enriches them from disk metadata once
  /// completed (`agy acp` omits their results on the wire). Returns `true` when any root row was enriched in place
  pub(crate) fn track_antigravity_swarm_call(&self, c: &mut Core, u: &Value) -> bool {
    if self.vendor != Vendor::Antigravity || c.replaying {
      return false;
    }
    let Some(call_id) = u.get("toolCallId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
      return false;
    };
    let name = u
      .get("name")
      .and_then(Value::as_str)
      .map(str::trim)
      .filter(|n| !n.is_empty())
      .or_else(|| u.get("title").and_then(Value::as_str).map(str::trim).map(|t| t.strip_prefix("Run ").unwrap_or(t)));
    let raw = u.get("rawInput").and_then(Value::as_object);
    let action = raw.and_then(|r| r.get("action").or_else(|| r.get("Action"))).and_then(Value::as_str);
    let call = match (name, action) {
      (Some("read_board"), _) => {
        let since = raw
          .and_then(|r| r.get("since"))
          .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
          .unwrap_or(0);
        Some(PendingSwarmCall::ReadBoard { id: call_id.to_owned(), since, polls: 0 })
      }
      (Some("swarm"), Some("status")) => Some(PendingSwarmCall::SwarmStatus { id: call_id.to_owned(), polls: 0 }),
      _ => None,
    };
    if let Some(next) = call {
      let exists = c.agy_subagents.pending_calls.iter().any(|p| match p {
        PendingSwarmCall::ReadBoard { id, .. } | PendingSwarmCall::SwarmStatus { id, .. } => id == call_id,
      });
      if !exists {
        if c.agy_subagents.pending_calls.len() >= MAX_PENDING_SWARM_CALLS {
          c.agy_subagents.pending_calls.remove(0);
        }
        c.agy_subagents.pending_calls.push(next);
      }
    }
    let enriched = enrich_swarm_calls(c, false);
    if !c.agy_subagents.pending_calls.is_empty() {
      self.schedule_antigravity_subagents(c, true);
    }
    enriched
  }

  /// Tracks root `manage_task` tool calls and enriches them from the native `transcript.jsonl` (replacing raw
  /// `task-<n>` targets with the original command / timer description and filling in omitted tool output). Returns
  /// `true` when any root row was enriched in place
  pub(crate) fn track_antigravity_task_call(&self, c: &mut Core, u: &Value) -> bool {
    if self.vendor != Vendor::Antigravity || c.replaying {
      return false;
    }
    let Some(call_id) = u.get("toolCallId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
      return false;
    };
    let name = u
      .get("name")
      .and_then(Value::as_str)
      .map(str::trim)
      .filter(|n| !n.is_empty())
      .or_else(|| u.get("title").and_then(Value::as_str).map(str::trim).map(|t| t.strip_prefix("Run ").unwrap_or(t)));
    let raw = u.get("rawInput").and_then(Value::as_object);
    if name == Some("manage_task")
      && let Some(action) = raw
        .and_then(|r| r.get("Action").or_else(|| r.get("action")))
        .and_then(Value::as_str)
        .and_then(ManageTaskAction::parse)
      && !c.agy_subagents.pending_tasks.iter().any(|p| p.id == call_id)
    {
      let task_id = raw
        .and_then(|r| r.get("TaskId").or_else(|| r.get("taskId")).or_else(|| r.get("task_id")))
        .and_then(Value::as_str)
        .and_then(short_task_id)
        .map(str::to_owned);
      let input = raw
        .and_then(|r| r.get("Input").or_else(|| r.get("input")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
      let started_at = find_tool_mut(&mut c.state.turns, call_id)
        .and_then(|b| b.started_at)
        .unwrap_or_else(now_ms);
      if c.agy_subagents.pending_tasks.len() >= MAX_PENDING_SWARM_CALLS {
        c.agy_subagents.pending_tasks.remove(0);
      }
      c.agy_subagents.pending_tasks.push(PendingTaskCall {
        id: call_id.to_owned(),
        action,
        task_id,
        input,
        started_at,
        polls: 0,
      });
    }
    let enriched = enrich_task_calls(c, false);
    if !c.agy_subagents.pending_tasks.is_empty() {
      self.schedule_antigravity_subagents(c, true);
    }
    enriched
  }

  async fn poll_antigravity_subagents(self: &Arc<Self>) {
    let (sid, account_id, cached_dir, mut cursor, mut task_cursor, poll_subagents, poll_tasks, orchestrating) = {
      let mut c = self.core.lock();
      let poll_subagents = c.tree.has_running_antigravity() || !c.agy_subagents.pending_calls.is_empty();
      let poll_tasks = !c.agy_subagents.pending_tasks.is_empty();
      if self.vendor != Vendor::Antigravity || (!poll_subagents && !poll_tasks) {
        return;
      }
      let Some(sid) = c.acp_session_id.clone() else { return };
      c.agy_subagents.inflight = true;
      let cursor = std::mem::take(&mut c.agy_subagents.cursor);
      let task_cursor = std::mem::take(&mut c.agy_subagents.tasks);
      (
        sid,
        c.account_id.clone(),
        c.agy_subagents.gemini_dir.clone(),
        cursor,
        task_cursor,
        poll_subagents,
        poll_tasks,
        c.tree.has_running_orchestrator_round(),
      )
    };

    // Prefer the running process's actual `--gemini-dir` (`AgentProcess::own_dirs`), which covers saved accounts,
    // plugin accounts and agents.json overrides alike; fall back to account hooks when no own_dir was recorded
    let own_dir = self.own_dirs.lock().first().cloned();
    let gemini_dir = match own_dir {
      Some(dir) => Some(dir),
      None => match cached_dir {
        Some(dir) => dir,
        None => match (account_id, self.deps.accounts.as_ref()) {
          (Some(acc), Some(hooks)) => match hooks.spawn_env(self.agent.clone(), acc).await {
            Ok(env) => env.and_then(|env| env.get(STORE_ENV).cloned()).filter(|d| !d.is_empty()).map(PathBuf::from),
            // Locked vault: skip this poll without caching the default brain dir so unlock recovers on the next tick
            Err(_) => {
              let mut c = self.core.lock();
              c.agy_subagents.cursor = cursor;
              c.agy_subagents.tasks = task_cursor;
              c.agy_subagents.inflight = false;
              return;
            }
          },
          _ => None,
        },
      },
    };
    let brain = brain_dir(gemini_dir.as_deref());
    let polled = tokio::task::spawn_blocking(move || {
      let snap = poll_subagents.then(|| cursor.poll(&brain, &sid, orchestrating)).flatten();
      if poll_tasks {
        task_cursor.poll(&brain, &sid);
      }
      (cursor, task_cursor, snap)
    })
    .await;

    let mut c = self.core.lock();
    c.agy_subagents.inflight = false;
    c.agy_subagents.gemini_dir = Some(gemini_dir);
    let Ok((cursor, task_cursor, snap)) = polled else { return };
    c.agy_subagents.cursor = cursor;
    c.agy_subagents.tasks = task_cursor;
    let mut changed = enrich_swarm_calls(&mut c, true) | enrich_task_calls(&mut c, true);
    if let Some(mut snap) = snap {
      let turn_index = current_turn_index(&c);
      let Core { tree, state, .. } = &mut *c;
      // The orchestrator's execution model, under the name the model select gives it
      let worker = snap.worker_model.take().is_some_and(|id| tree.set_orchestrator_worker(worker_name(&id, &state.controls.options)));
      changed |= tree.sync_antigravity(snap, &mut RouteCtx { turn_index, root_turns: &mut state.turns }) || worker;
    }
    if changed {
      self.drain_terminal(&mut c);
      self.touch(&mut c);
    }
  }
}

/// Fills completed root `read_board` and `swarm status` tool blocks with disk-backed summaries and expandable text.
/// When `after_poll` is true, ages out calls whose disk data never appeared (e.g. an empty board read) after two polls
fn enrich_swarm_calls(c: &mut Core, after_poll: bool) -> bool {
  if c.agy_subagents.pending_calls.is_empty() {
    return false;
  }
  let mut changed = false;
  let mut remaining = Vec::with_capacity(c.agy_subagents.pending_calls.len());
  let pending = std::mem::take(&mut c.agy_subagents.pending_calls);
  for mut call in pending {
    let (id, lookup) = match &call {
      PendingSwarmCall::ReadBoard { id, since, .. } => (id.as_str(), c.agy_subagents.cursor.board_since(*since)),
      PendingSwarmCall::SwarmStatus { id, .. } => (id.as_str(), c.agy_subagents.cursor.roster_snapshot()),
    };
    let Some(block) = find_tool_mut(&mut c.state.turns, id) else {
      continue;
    };
    if block.status.is_open() {
      remaining.push(call);
      continue;
    }
    if block.status != ToolStatus::Completed || block.content.is_some() {
      continue;
    }
    if let Some((target, body)) = lookup {
      block.target = Some(target);
      block.target_mono = Some(false);
      block.content = Some(ToolContent::Text { text: slice16(&body, TOOL_OUTPUT_MAX) });
      changed = true;
      continue;
    }
    if after_poll {
      let polls = match &mut call {
        PendingSwarmCall::ReadBoard { polls, .. } | PendingSwarmCall::SwarmStatus { polls, .. } => {
          *polls += 1;
          *polls
        }
      };
      if polls < MAX_ENRICH_POLLS {
        remaining.push(call);
      }
    } else {
      remaining.push(call);
    }
  }
  c.agy_subagents.pending_calls = remaining;
  changed
}

/// Fills root `manage_task` rows with disk-backed task descriptions (command / timer prompt) and expandable receipts
/// from `transcript.jsonl`. Resolves targets as soon as the description is cached (even while in progress) and waits
/// for completion to attach the tool output, aging out after `MAX_ENRICH_POLLS` polls if disk data never arrives
fn enrich_task_calls(c: &mut Core, after_poll: bool) -> bool {
  enrich_task_calls_in(&mut c.state.turns, &mut c.agy_subagents.tasks, &mut c.agy_subagents.pending_tasks, after_poll)
}

fn enrich_task_calls_in(
  turns: &mut [Turn], tasks: &mut AntigravityTaskCursor, pending_tasks: &mut Vec<PendingTaskCall>, after_poll: bool,
) -> bool {
  if pending_tasks.is_empty() {
    return false;
  }
  let mut changed = false;
  let mut remaining = Vec::with_capacity(pending_tasks.len());
  let pending = std::mem::take(pending_tasks);
  for mut call in pending {
    let cached_target = call.task_id.as_deref().and_then(|id| tasks.target(id)).cloned();
    let Some(block) = find_tool_mut(turns, &call.id) else {
      continue;
    };
    let target_resolved = match cached_target {
      Some(target) => {
        if block.target.as_deref() != Some(target.text.as_str()) || block.target_mono != Some(target.mono) {
          block.target = Some(target.text);
          block.target_mono = Some(target.mono);
          changed = true;
        }
        true
      }
      None => call.task_id.is_none(),
    };
    if block.status.is_open() {
      remaining.push(call);
      continue;
    }
    if block.status != ToolStatus::Completed {
      continue;
    }
    if block.content.is_none()
      && let Some(body) = tasks.take_result(call.action, call.task_id.as_deref(), call.started_at)
    {
      let text = match (call.action, call.input.as_deref()) {
        (ManageTaskAction::SendInput, Some(input)) if !body.contains(input.trim()) => {
          format!("Input: {}\n{body}", input.trim_end_matches(['\r', '\n']))
        }
        _ => body,
      };
      block.content = Some(ToolContent::Text { text: slice16(&text, TOOL_OUTPUT_MAX) });
      changed = true;
    }
    if target_resolved && block.content.is_some() {
      continue;
    }
    if after_poll {
      call.polls += 1;
      if call.polls < MAX_ENRICH_POLLS {
        remaining.push(call);
      } else if block.content.is_none()
        && call.action == ManageTaskAction::SendInput
        && let Some(input) = call.input.as_deref()
      {
        block.content = Some(ToolContent::Text {
          text: slice16(&format!("Input: {}", input.trim_end_matches(['\r', '\n'])), TOOL_OUTPUT_MAX),
        });
        changed = true;
      }
    } else {
      remaining.push(call);
    }
  }
  *pending_tasks = remaining;
  changed
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;
  use crate::acp::transcript::normalize::{NormalizeState, apply_update};

  #[test]
  fn enrich_task_calls_resolves_targets_early_reapplies_after_wire_overwrite_and_attaches_output() {
    let dir = tempfile::tempdir().unwrap();
    let sid = "d6572d7c-de54-488c-8217-d41a3f497ac5";
    let logs = dir.path().join(sid).join(".system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = logs.join("transcript.jsonl");
    let t_status = "2026-12-27T10:36:10Z";
    let t_status_ms = acpira_shared::time::ms_of_iso(t_status).unwrap();
    let receipt = json!({
      "step_index": 548, "source": "MODEL", "type": "GENERIC", "status": "RUNNING", "created_at": "2026-12-27T10:30:52Z",
      "content": format!("Created At: now\nTool is running as a background task with task id: {sid}/task-548\nTask Description: cargo test -p acpira-host\nTask logs are available at: file:///tmp/task-548.log")
    });
    std::fs::write(&path, format!("{receipt}\n")).unwrap();

    let mut state = NormalizeState::new(vec![]);
    apply_update(
      &mut state,
      &json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run manage_task", "kind": "other", "status": "in_progress", "rawInput": { "Action": "status", "TaskId": format!("{sid}/task-548") } }),
    );
    let mut cursor = AntigravityTaskCursor::default();
    assert!(cursor.poll(dir.path(), sid));
    let mut pending = vec![PendingTaskCall {
      id: "c1".into(),
      action: ManageTaskAction::Status,
      task_id: Some("task-548".into()),
      input: None,
      started_at: t_status_ms,
      polls: 0,
    }];

    // Target resolves while still in_progress, and stays pending for the closing output
    assert!(enrich_task_calls_in(&mut state.turns, &mut cursor, &mut pending, true));
    assert_eq!(pending.len(), 1);
    let row = find_tool_mut(&mut state.turns, "c1").unwrap();
    assert_eq!((row.target.as_deref(), row.target_mono), (Some("cargo test -p acpira-host"), Some(true)));

    // A completion update repeating rawInput briefly overwrites target back to `task-548`; re-enrichment restores it and attaches output
    apply_update(
      &mut state,
      &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "title": "Run manage_task", "status": "completed", "rawInput": { "Action": "status", "TaskId": format!("{sid}/task-548") } }),
    );
    let done = json!({
      "step_index": 553, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": t_status,
      "content": format!("Created At: now\nCompleted At: now\nTask: {sid}/task-548\nStatus: RUNNING\nLog: file:///tmp/task-548.log\nLog output:\n20 passed")
    });
    std::fs::write(&path, format!("{receipt}\n{done}\n")).unwrap();
    assert!(cursor.poll(dir.path(), sid));
    assert!(enrich_task_calls_in(&mut state.turns, &mut cursor, &mut pending, true));
    assert!(pending.is_empty());
    let row = find_tool_mut(&mut state.turns, "c1").unwrap();
    assert_eq!((row.target.as_deref(), row.target_mono), (Some("cargo test -p acpira-host"), Some(true)));
    assert_eq!(row.content, Some(ToolContent::Text { text: "Status: RUNNING\n20 passed".into() }));

    // `send_input` falls back to showing the sent stdin after MAX_ENRICH_POLLS if no disk receipt arrives
    apply_update(
      &mut state,
      &json!({ "sessionUpdate": "tool_call", "toolCallId": "c2", "title": "Run manage_task", "kind": "other", "status": "completed", "rawInput": { "Action": "send_input", "TaskId": format!("{sid}/task-548"), "Input": "y\n" } }),
    );
    pending.push(PendingTaskCall {
      id: "c2".into(),
      action: ManageTaskAction::SendInput,
      task_id: Some("task-548".into()),
      input: Some("y\n".into()),
      started_at: t_status_ms + 10_000,
      polls: MAX_ENRICH_POLLS - 1,
    });
    assert!(enrich_task_calls_in(&mut state.turns, &mut cursor, &mut pending, true));
    assert!(pending.is_empty());
    let row = find_tool_mut(&mut state.turns, "c2").unwrap();
    assert_eq!(row.content, Some(ToolContent::Text { text: "Input: y".into() }));
  }
}
