//! How the session follows its summoned rounds: the questions they wait on, the results owed to the root and the
//! automatic message that delivers them, the root's `ask_agent` rows, and close / truncate / cancel

use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio::sync::watch;

use acpira_shared::subagents::SubagentState;
use acpira_shared::transcript::SessionStatus;

use super::personas::call_fits;
use super::texts::wake_text;
use super::{MAX_WAKES, Owed, PendingCall};
use crate::acp::session::prompt::Origin;
use crate::acp::session::{AcpSession, Core};
use crate::acp::transcript::normalize::{acpira_tool_candidates, mcp_tool_args};
use crate::acp::transcript::subagent_tree::RouteCtx;
use crate::acp::transport::process::AgentProcess;
use crate::i18n::t;

/// Whether this update names Acpira's `ask_agent`. The same adapter shapes apply as for other host tools, including
/// Antigravity's lazy MCP call, whose title alone does not identify the server.
pub(super) fn names_ask_agent(u: &Value) -> bool {
  let meta = u.get("_meta").and_then(Value::as_object);
  let title = u.get("title").and_then(Value::as_str);
  let raw = u.get("rawInput").and_then(Value::as_object);
  acpira_tool_candidates(u, meta, title, raw).into_iter().flatten().any(is_ask_name)
}

/// Whether a tool name is Acpira's `ask_agent` (bare, or the way an adapter prefixes its server)
pub(super) fn is_ask_name(x: &str) -> bool {
  static ASK: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| acpira_shared::re::compile(r"(?i)(?:^|acpira[_.:/-]{1,3}(?:[0-9a-f]{8}_)?)ask_agent$"));
  ASK.is_match(x.trim())
}

/// The model's arguments, inside the adapter's wrapper if present; None while no input has arrived
pub(super) fn ask_agent_args(u: &Value) -> Option<&Map<String, Value>> {
  mcp_tool_args(u.get("rawInput").and_then(Value::as_object))
}

impl AcpSession {
  /// The question card a summoned node is waiting on: (block id, its questions)
  pub(crate) fn relay_question(c: &Core, node: &str) -> Option<(String, Vec<acpira_shared::transcript::Question>)> {
    c.questions.pending.iter().find(|p| p.node_id.as_deref() == Some(node)).map(|p| (p.block_id.clone(), p.questions.clone()))
  }

  /// Child cards only their caller was asked about go to the user as well once that caller cannot answer. A summoned
  /// caller cannot once its round is over; the root (`root_settled`: it is free and nothing starts on it) when it was
  /// told and ended its turn without answering (which is how it hands a decision to the user), or cannot be told at all.
  /// A call waiting on the child's thread hears the question, so its caller still can
  pub(crate) fn relay_escalate(&self, root_settled: bool) {
    let mut c = self.core.lock();
    let core = &mut *c;
    let mut moved = false;
    for p in &core.questions.pending {
      let Some(node) = p.node_id.as_deref().filter(|_| core.questions.callers.contains(&p.block_id)) else { continue };
      if core.tree.relay_thread_of(node).is_none() || core.relays.waiters.contains_key(node) {
        continue;
      }
      let gone = match core.relays.ledger.iter().find(|o| o.node == node).and_then(|o| o.owner.as_deref()) {
        Some(owner) => core.tree.relay_latest(owner).is_none_or(|r| r.state != SubagentState::Running),
        None => root_settled || core.relays.closed,
      };
      if gone {
        core.questions.callers.remove(&p.block_id);
        moved = true;
      }
    }
    if moved {
      self.log("relay: a child's question goes to the user, its caller did not answer");
      self.touch(&mut c);
    }
  }

  /// A question card opened somewhere: with the session idle, an automatic message may carry a child's question now
  pub(crate) fn relay_nudge(self: &Arc<Self>) {
    self.relay_escalate(false);
    let idle = {
      let c = self.core.lock();
      c.status == SessionStatus::Ready && !c.phase.running && !c.relays.closed
    };
    if idle {
      self.flush_queue();
    }
  }

  /// The dialect of the CLI behind a summoned child's routing key (None: not a summoned child)
  pub(crate) fn relay_vendor(&self, session_id: &str) -> Option<crate::acp::vendors::Vendor> {
    let thread = super::thread_of_route(session_id)?;
    let c = self.core.lock();
    c.tree.relay_latest(thread).map(|r| crate::acp::vendors::Vendor::of(self.deps.registry.protocol_id(&r.harness.agent)))
  }

  /// Summoned rounds still running: the session has work in the background even while its own turn is over
  pub(crate) fn relay_background(c: &Core) -> bool {
    !c.relays.rounds.is_empty()
  }

  /// A round ended. With the session idle, what the background held back goes now: the workspace gate over the span
  /// the children extended once the last one is done, then (through the queue's turn) the results owed to the root
  pub(super) fn relay_settled(self: &Arc<Self>) {
    // The round may have been a summoned caller's: its children's questions have nobody left to answer them
    self.relay_escalate(false);
    let (idle, deferred) = {
      let c = self.core.lock();
      let idle = c.status == SessionStatus::Ready && !c.phase.running;
      (idle, idle && !Self::relay_background(&c) && c.hooks.deferred)
    };
    if deferred && self.hooks_after_turn() {
      return;
    }
    if idle {
      self.flush_queue();
    }
  }

  /// The queue is empty and the session free: deliver the finished results owed to the root in one automatic message.
  /// Rounds sent in one turn go together once all of them ended; at most `MAX_WAKES` deliveries per prompt of the user's
  pub(crate) fn relay_wake(self: &Arc<Self>) -> bool {
    let text = {
      let mut c = self.core.lock();
      if c.relays.closed || c.relays.wakes >= MAX_WAKES {
        return false;
      }
      let nodes = c.relays.deliverable(None);
      // Questions of rounds the root sent off, not told yet: their children are blocked, so these go without waiting for
      // the rest of the batch. A thread a call waits on hears it from that call instead
      let asks: Vec<(String, String)> = c
        .relays
        .ledger
        .iter()
        .filter(|o| o.owner.is_none() && o.state == Owed::Running)
        .filter(|o| !c.relays.waiters.contains_key(&o.node))
        .filter_map(|o| Self::relay_question(&c, &o.node).map(|(b, _)| (o.node.clone(), b)))
        .filter(|(_, b)| !c.relays.told.contains(b))
        .collect();
      if nodes.is_empty() && asks.is_empty() {
        return false;
      }
      for n in &nodes {
        if let Some(o) = c.relays.owing(n) {
          o.state = Owed::Delivering;
        }
      }
      c.relays.telling = asks.iter().map(|(_, b)| b.clone()).collect();
      c.relays.wakes += 1;
      wake_text(&c, None, &nodes, &asks.into_iter().map(|(n, _)| n).collect::<Vec<_>>())
    };
    self.log("relay: delivering finished rounds to the root");
    let me = self.clone();
    crate::util::run_prefix(Box::pin(async move { me.prompt_inner(text, vec![], Origin::Subagents, None, None).await }));
    true
  }

  /// A root `ask_agent` row (after the normalizer applied it): tie it to its round's node, or remember it until the
  /// round exists. A wait call (thread, no prompt) stays a visible "waiting" row
  pub(crate) fn relay_annotate(&self, c: &mut Core, u: &Value, turn_index: usize) {
    let tool_call_id = u.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_owned();
    // A call ends only after the hub answered it, so one still waiting here never started a round (refused, or the hub
    // was unreachable): a retry with the same arguments must not find this row first. The ending update rarely
    // repeats the tool's name, hence before the name check
    let ended = matches!(u.get("status").and_then(Value::as_str), Some("completed" | "failed"));
    let known = if ended { c.relays.rows.remove(&tool_call_id) } else { c.relays.rows.contains(&tool_call_id) };
    // Only this row's own pending entry: another call still waiting must not keep an adapter that sends the arguments
    // with the ending update alone from tying this one
    if ended && c.relays.calls.iter().any(|p| p.tool_call_id == tool_call_id) {
      c.relays.calls.retain(|p| p.tool_call_id != tool_call_id);
      return;
    }
    if !(known || names_ask_agent(u)) {
      return;
    }
    // The name may come without any input (an AIR client gets `rawInput` only once it is complete), so the row is
    // remembered by its name alone: the refinement carrying the arguments leaves the unchanged title out
    if !ended {
      c.relays.rows.insert(tool_call_id.clone());
    }
    let Some(args) = ask_agent_args(u) else { return };
    let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("").to_owned();
    let (prompt, agent, thread) = (text("prompt"), text("agent"), Some(text("thread")).filter(|t| !t.is_empty()));
    // No prompt and no thread: the arguments are still streaming in (an empty `rawInput` first), not a wait call
    if prompt.is_empty() && thread.is_none() {
      return;
    }
    if prompt.is_empty() {
      let name = thread.as_deref().and_then(|th| c.tree.relay_latest(th)).and_then(|r| r.persona);
      if let Some(block) = crate::acp::transcript::normalize::find_tool_mut(&mut c.state.turns, &tool_call_id) {
        // A thread without a prompt waits on it, or with `stop` ends its round
        let key = if args.get("stop").and_then(Value::as_bool) == Some(true) { "verb.stopSubagent" } else { "verb.awaitSubagent" };
        block.verb_key = Some(key.into());
        block.verb = t(key);
        if let Some(name) = name {
          block.target = Some(name);
          block.target_mono = None;
        }
      }
      return;
    }
    if c.tree.relay_linked(&tool_call_id) {
      return;
    }
    // Some adapters send the original arguments only at completion. A rewritten task must not
    // claim an unrelated row whose original prompt happens to match the plugin's replacement.
    let rewritten = c.relays.rewrites.iter().position(|w| {
      w.turn_index == turn_index && w.original == super::texts::norm(&prompt)
        && c.tree.relay_harness(&w.node).is_some_and(|(h, role)| call_fits(&agent, thread.as_deref(), &h, role.as_deref()))
    });
    let node = match rewritten {
      Some(i) => Some(c.relays.rewrites.remove(i).node),
      None => c.tree.relay_unlinked(&prompt, turn_index, |h, role| {
        call_fits(&agent, thread.as_deref(), h, role) && !c.relays.rewrites.iter().any(|w| w.thread == h.thread && w.round == h.round)
      }),
    };
    match node {
      Some(node) => {
        c.relays.calls.retain(|p| p.tool_call_id != tool_call_id);
        let Core { tree, state, .. } = &mut *c;
        tree.relay_link_call(&node, &tool_call_id, &mut RouteCtx { turn_index, root_turns: &mut state.turns });
      }
      None => {
        // Calls of earlier turns never got a round: they are dropped rather than matched against a later one
        c.relays.calls.retain(|p| p.turn_index >= turn_index);
        // A streamed input grows field by field: the pending entry follows the latest arguments
        match c.relays.calls.iter_mut().find(|p| p.tool_call_id == tool_call_id) {
          Some(p) => (p.agent, p.thread, p.prompt, p.turn_index) = (agent, thread, prompt, turn_index),
          None => c.relays.calls.push(PendingCall { tool_call_id, agent, thread, prompt, turn_index }),
        }
      }
    }
  }

  /// Reclaim idle summoned child processes whose CLI supports resuming or loading their native session.
  /// Keeps the thread's native session id on the subagent tree so a later follow-up restores transparently.
  pub async fn reclaim_idle_relays(self: &Arc<Self>, after: std::time::Duration) -> usize {
    let now = tokio::time::Instant::now();
    let victims: Vec<(String, super::RelayProc)> = {
      let mut c = self.core.lock();
      if c.relays.closed {
        return 0;
      }
      let due: Vec<String> = c
        .relays
        .procs
        .iter()
        .filter(|(thread, rp)| {
          rp.restorable
            && !rp.peer.is_empty()
            && rp.idle_since.is_some_and(|since| now.duration_since(since) >= after)
            && !c.relays.rounds.contains_key(*thread)
            && !c.relays.owes(thread)
            && c.tree.relay_latest(thread).is_none_or(|r| r.state != SubagentState::Running)
            && !c.perms.pending.iter().any(|p| p.node_id.as_deref().and_then(|id| c.tree.relay_thread_of(id)).as_deref() == Some(thread.as_str()))
            && !c.questions.pending.iter().any(|q| q.node_id.as_deref().and_then(|id| c.tree.relay_thread_of(id)).as_deref() == Some(thread.as_str()))
        })
        .map(|(thread, _)| thread.clone())
        .collect();
      let mut picked = Vec::new();
      for thread in due {
        let live_task = c
          .tree
          .task_state(&super::route_key(&thread))
          .is_some_and(|(st, _)| crate::acp::transcript::normalize::has_live_async_task(st));
        if live_task {
          continue;
        }
        if let Some(rp) = c.relays.procs.remove(&thread) {
          picked.push((thread, rp));
        }
      }
      picked
    };
    if victims.is_empty() {
      return 0;
    }
    let count = victims.len();
    let mut peers = Vec::new();
    let mut ends = tokio::task::JoinSet::new();
    for (thread, rp) in victims {
      self.log(&format!("relay {}: idle, child process released", super::short(&thread)));
      if !rp.peer.is_empty() {
        peers.push(rp.peer);
      }
      let proc = rp.proc;
      let host = rp.host;
      ends.spawn(async move {
        proc.kill().await;
        drop(host);
      });
    }
    while ends.join_next().await.is_some() {}
    if self.remote_folder().is_some() && !peers.is_empty() {
      self.close_host_jobs(peers).await;
    }
    count
  }

  /// The session closes: no round starts from now on. Answers its children's processes, for the caller to end, and the
  /// count of starts still in flight (each ends its own process once it sees the close), for the caller to wait on
  pub(crate) fn relay_close(&self, c: &mut Core) -> (Vec<Arc<AgentProcess>>, watch::Receiver<usize>) {
    c.relays.closed = true;
    c.relays.rounds.clear();
    c.relays.inputs.clear();
    c.relays.wake_all_guidance();
    c.relays.guidance_waiting.clear();
    for (_, cancel) in c.relays.cancels.drain() {
      cancel.cancel();
    }
    c.relays.calls.clear();
    c.relays.rewrites.clear();
    c.relays.notes.clear();
    c.relays.ledger.clear();
    (c.relays.procs.drain().map(|(_, rp)| rp.proc).collect(), c.relays.starting.subscribe())
  }

  /// History rewritten at turn_index (an edit, a retry): the summoned rounds of the removed turns are cancelled before
  /// their nodes go, so no child keeps working for a turn that no longer exists
  pub(crate) fn relay_truncate(&self, c: &mut Core, turn_index: usize) {
    c.relays.rewrites.retain(|w| w.turn_index < turn_index);
    let doomed = c.tree.relay_running_from(turn_index);
    self.relay_cancel(c, &doomed);
    // Results owed for the removed turns go with them, finished or not
    let gone: Vec<String> = c.relays.ledger.iter().filter(|o| o.cohort >= turn_index).map(|o| o.node.clone()).collect();
    c.relays.void(Some(&gone));
    c.relays.boards.retain_mut(|b| b.truncate(turn_index));
    c.tree.truncate(turn_index);
  }

  /// The process and native session a summoned node's cancel goes to (None = not summoned, or still connecting)
  pub(crate) fn relay_target(c: &Core, node: &str) -> Option<(Arc<AgentProcess>, String)> {
    let thread = c.tree.relay_thread_of(node)?;
    c.relays.procs.get(&thread).filter(|rp| !rp.peer.is_empty()).map(|rp| (rp.proc.clone(), rp.peer.clone()))
  }

  /// Cancel summoned rounds (and their pending cards): each child's own process gets the `session/cancel`, and its
  /// round cancel token fires immediately so connect, snapshot and handoff pack work abort without sending a prompt
  pub(crate) fn relay_cancel(&self, c: &mut Core, nodes: &[String]) {
    for id in nodes {
      if !c.tree.relay_cancel(id) {
        continue;
      }
      if let Some(cancel) = c.relays.cancels.get(id) {
        cancel.cancel();
      }
      c.relays.wake_guidance(id);
      self.cancel_permissions_for(c, id);
      self.cancel_questions_for(c, id);
      if let Some((proc, sid)) = Self::relay_target(c, id) {
        proc.notify("session/cancel", json!({ "sessionId": sid }));
      }
      self.relay_stop_host(c, id);
    }
  }

  /// A cancelled round's work on the session's SSH host ends with it: the calls a stand-in child still runs there, and
  /// what Codex left in its exec-server (after its `session/cancel`, so it takes the end as the stop's and not as a
  /// failure to retry)
  pub(crate) fn relay_stop_host(&self, c: &Core, node: &str) {
    let Some(thread) = c.tree.relay_thread_of(node) else { return };
    self.stop_thread_calls(&thread);
    if let Some(tunnel) = c.relays.procs.get(&thread).and_then(|rp| rp.host.exec.as_ref()) {
      tunnel.stop_commands();
    }
  }
}

#[cfg(test)]
#[tokio::test]
async fn a_late_ask_row_uses_the_original_prompt_even_when_another_row_names_the_replacement() {
  use crate::acp::session::test_support::make_session;
  use crate::acp::transcript::subagent_tree::RelayOpen;
  use acpira_shared::transcript::{AgentTurn, Turn};

  let (_dir, s) = make_session(json!({
    "id": "relay", "agent": "antigravity", "cwd": "/tmp", "acpSessionId": "root", "turns": [],
    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
  }));
  {
    let mut c = s.core.lock();
    c.phase.running = true;
    c.status = SessionStatus::Ready;
    c.state.turns.push(Turn::Agent(AgentTurn::default()));
    let node = c.tree.relay_open(RelayOpen {
      parent: None, turn_index: 0, role: "Reviewer".into(), title: "Review".into(), task: "rewritten".into(), model: None,
      harness: serde_json::from_value(json!({ "agent": "fake", "persona": "reviewer", "mode": "consult" })).unwrap(),
    });
    c.relays.rewrites.push(super::PendingRewrite {
      thread: node.clone(), node, round: 1, turn_index: 0, original: "original".into(),
    });
  }
  for (id, prompt) in [("other", "rewritten"), ("correct", "original")] {
    s.on_update(json!({ "sessionId": "root", "update": {
      "sessionUpdate": "tool_call", "toolCallId": id, "kind": "other", "status": "completed",
      "title": "mcp__acpira__ask_agent", "rawInput": { "agent": "reviewer", "prompt": prompt },
    }}));
  }
  let mut c = s.core.lock();
  assert_eq!(c.tree.summaries()[0].core.peer.tool_call_id.as_deref(), Some("correct"));
  assert!(c.relays.rewrites.is_empty());
}
