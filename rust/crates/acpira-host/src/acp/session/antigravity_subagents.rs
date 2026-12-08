//! Periodic disk metadata poller for Antigravity (`agy` 1.5.16) native `/swarm` workers and `invoke_subagent`
//! children, and for the model an orchestrator's execution steps run on (`vendors/antigravity_subagents.rs`). Runs only
//! while an Antigravity session has live child nodes or a running orchestrator round, and skips unchanged files by
//! size + mtime.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::task::AbortHandle;

use acpira_shared::transcript::{ToolContent, ToolStatus};

use crate::accounts::antigravity::STORE_ENV;
use crate::acp::session::updates::current_turn_index;
use crate::acp::session::{AcpSession, Core};
use crate::acp::transcript::normalize::find_tool_mut;
use crate::acp::transcript::subagent_tree::RouteCtx;
use crate::acp::vendors::Vendor;
use crate::acp::vendors::antigravity::worker_name;
use crate::acp::vendors::antigravity_subagents::{AntigravityMetaCursor, brain_dir};
use crate::json::slice16;
use crate::limits::TOOL_OUTPUT_MAX;

const POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// Fast initial tick right after a delegation or first child tool call arrives so worker names resolve promptly
const FAST_INITIAL: Duration = Duration::from_millis(150);
const MAX_PENDING_SWARM_CALLS: usize = 32;
const MAX_ENRICH_POLLS: u8 = 2;

enum PendingSwarmCall {
  ReadBoard { id: String, since: u64, polls: u8 },
  SwarmStatus { id: String, polls: u8 },
}

#[derive(Default)]
pub(crate) struct AntigravitySubagents {
  cursor: AntigravityMetaCursor,
  /// Resolved account `--gemini-dir` (`None` = not resolved yet; `Some(None)` = default `~/.gemini`)
  gemini_dir: Option<Option<PathBuf>>,
  timer: Option<AbortHandle>,
  inflight: bool,
  /// Root `read_board` / `swarm { action: "status" }` calls waiting for disk enrichment (agy omits their output on ACP)
  pending_calls: Vec<PendingSwarmCall>,
}

impl AntigravitySubagents {
  /// Drops the cached `--gemini-dir` when a new process attaches (e.g. after switching accounts)
  pub(crate) fn reset_dir(&mut self) {
    self.gemini_dir = None;
  }
}

impl AcpSession {
  /// Starts polling `.system_generated/{subagents,swarm}/` while any Antigravity child node is still running or a root
  /// swarm coordination tool row is waiting for disk enrichment
  pub(crate) fn schedule_antigravity_subagents(&self, c: &mut Core, fast: bool) {
    if self.vendor != Vendor::Antigravity
      || c.acp_session_id.is_none()
      || c.agy_subagents.timer.is_some()
      || c.agy_subagents.inflight
      || (!c.tree.has_running_antigravity() && c.agy_subagents.pending_calls.is_empty())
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

  async fn poll_antigravity_subagents(self: &Arc<Self>) {
    let (sid, account_id, cached_dir, mut cursor, orchestrating) = {
      let mut c = self.core.lock();
      if self.vendor != Vendor::Antigravity || (!c.tree.has_running_antigravity() && c.agy_subagents.pending_calls.is_empty()) {
        return;
      }
      let Some(sid) = c.acp_session_id.clone() else { return };
      c.agy_subagents.inflight = true;
      let cursor = std::mem::take(&mut c.agy_subagents.cursor);
      (sid, c.account_id.clone(), c.agy_subagents.gemini_dir.clone(), cursor, c.tree.has_running_orchestrator_round())
    };

    // Prefer the running process's actual `--gemini-dir` (`AgentProcess::own_dirs`), which covers saved accounts,
    // plugin accounts and agents.json overrides alike; fall back to account hooks when no own_dir was recorded
    let own_dir = self.own_dirs.lock().first().cloned();
    let gemini_dir = match own_dir {
      Some(dir) => Some(dir),
      None => match cached_dir {
        Some(dir) => dir,
        None => match (account_id, self.deps.accounts.as_ref()) {
          (Some(acc), Some(hooks)) => hooks
            .spawn_env(self.agent.clone(), acc)
            .await
            .and_then(|env| env.get(STORE_ENV).cloned())
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
          _ => None,
        },
      },
    };
    let brain = brain_dir(gemini_dir.as_deref());
    let polled = tokio::task::spawn_blocking(move || {
      let snap = cursor.poll(&brain, &sid, orchestrating);
      (cursor, snap)
    })
    .await;

    let mut c = self.core.lock();
    c.agy_subagents.inflight = false;
    c.agy_subagents.gemini_dir = Some(gemini_dir);
    let Ok((cursor, snap)) = polled else { return };
    c.agy_subagents.cursor = cursor;
    let mut changed = enrich_swarm_calls(&mut c, true);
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
