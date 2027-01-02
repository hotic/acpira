//! agy hands a running prompt to each steer. On 1.6.3 the last prompt can stay on the wire
//! even after its native reply finished, while a command runs in the background. A `/compact` is held the same way.

use std::sync::Arc;
use std::time::Duration;

use acpira_shared::transcript::{AgentBlock, GoalStatus, SessionStatus, ToolKind, ToolStatus, TurnStop};
use serde_json::{Value, json};

use super::{AcpSession, AgentProcess, Core, OpenTurn, agent_turn_mut, merge_usage};
use crate::acp::session::late_reply::has_background_commands;
use crate::acp::session::queue::PromptAnswer;
use crate::acp::session::turn_usage::{add_wire_usage, turn_usage_of};
use crate::acp::transport::rpc::{BoxFuture, RpcError};
use crate::acp::vendors::{antigravity, antigravity_subagents, antigravity_tasks};

#[derive(PartialEq)]
struct Reply {
  step: u64,
  text: String,
  commands: Vec<String>,
}

impl OpenTurn {
  /// Check again after disk I/O under the same lock as settlement. A steer, cancel, new
  /// model step or command exit can invalidate even a matching native reply.
  fn background_candidate(&self, c: &Core) -> Option<Reply> {
    if !self.live(c)
      || c.status != SessionStatus::Ready
      || !c.phase.running
      || c.phase.cancelling.is_some()
      || c.replaying
      || c.turn_failure.is_some()
      || c.acp_session_id != self.acp_id
      || c.queue.steering_id.is_some()
      || c.queue.prompt_steer.is_some()
      || !c.perms.pending.is_empty()
      || !c.questions.pending.is_empty()
      || c.state.goal.as_ref().is_some_and(|g| g.status == GoalStatus::Active)
      || c.compaction.completion.as_ref().is_some_and(|x| x.running())
      || c.state.turns.len() != self.agent_idx + 1
    {
      return None;
    }
    let turn = c.state.turns.last()?.as_agent()?;
    let point = turn.acp_fork_point.as_ref()?;
    let AgentBlock::Text(text) = turn.blocks.last()? else { return None };
    if turn.started_at != Some(self.started_at)
      || turn.stop.is_some()
      || turn.command.is_some()
      || Some(&point.session_id) != self.acp_id.as_ref()
      || text.markdown.trim().is_empty()
    {
      return None;
    }
    let step = point.message_id.strip_prefix("step-")?.parse().ok()?;
    let mut commands = Vec::new();
    for block in &turn.blocks {
      if let AgentBlock::ToolCall(tc) = block
        && tc.status.is_open()
        && tc.async_task.is_none()
      {
        if tc.kind != ToolKind::Execute || tc.status != ToolStatus::InProgress {
          return None;
        }
        commands.push(tc.target.clone()?);
      }
    }
    // A follow-up can itself be held open by a command parked on a previous turn.
    if (commands.is_empty() && (c.state.tasks.tasks.is_empty() || !has_background_commands(c)))
      || antigravity::reply_error(&text.markdown).is_some()
    {
      return None;
    }
    Some(Reply { step, text: text.markdown.clone(), commands })
  }

  /// This turn's `/compact` is still on the wire and a command parked earlier can be what holds it there
  fn compact_candidate(&self, c: &Core) -> bool {
    self.live(c)
      && c.status == SessionStatus::Ready
      && c.phase.running
      && c.phase.cancelling.is_none()
      && !c.replaying
      && c.turn_failure.is_none()
      && c.acp_session_id == self.acp_id
      && c.state.turns.len() == self.agent_idx + 1
      && c.compaction.completion.as_ref().is_some_and(|x| x.running())
      && has_background_commands(c)
  }
}

impl AcpSession {
  /// Follow the ordered prompt handoffs until the last answer. A ready wire answer always wins.
  /// None means we sealed the foreground turn and kept its last request for the final usage.
  pub(super) async fn send_agy_prompt(
    self: &Arc<Self>,
    turn: &OpenTurn,
    proc: Arc<AgentProcess>,
    params: Value,
  ) -> Option<Result<Value, RpcError>> {
    let watch = antigravity::holds_background_prompt(&proc.init);
    let mut pending: BoxFuture<PromptAnswer> = Box::pin(async move { proc.request_ordered("session/prompt", params).await });
    let mut earlier = Value::Null;
    loop {
      let answer = tokio::select! {
        biased;
        answer = &mut pending => answer,
        () = self.watch_agy_background(turn, &earlier), if watch => {
          self.drain_agy_prompt(turn, pending, earlier);
          return None;
        }
      };
      let (mut r, handoff) = match answer {
        Ok(answer) => answer,
        Err(e) => return Some(Err(e)),
      };
      // The steer block must land before the reader dispatches any of its reply.
      let Some(next) = self.land_prompt_steer() else {
        drop(handoff);
        add_wire_usage(&mut r, &earlier);
        return Some(Ok(r));
      };
      // A stop which reached the peer before the steer only ended the previous prompt.
      if r["stopReason"] == "cancelled"
        && let (Some(p), Some(sid)) = (&turn.proc, &turn.acp_id)
      {
        p.notify("session/cancel", json!({ "sessionId": sid }));
      }
      drop(handoff);
      add_wire_usage(&mut earlier, &r);
      pending =
        Box::pin(async move { next.await.unwrap_or_else(|_| Err(RpcError::internal("the steer's prompt went without an answer"))) });
    }
  }

  async fn watch_agy_background(&self, turn: &OpenTurn, earlier: &Value) {
    loop {
      tokio::time::sleep(Duration::from_secs(1)).await;
      if self.settle_held_compact(turn).await {
        return;
      }
      let Some(candidate) = turn.background_candidate(&self.core.lock()) else { continue };
      let Some(sid) = turn.acp_id.clone() else { continue };
      let brain = antigravity_subagents::brain_dir(self.own_dirs.lock().first().map(|p| p.as_path()));
      let since = turn.started_at;
      let Ok(Some(reply)) = tokio::task::spawn_blocking(move || {
        antigravity_subagents::background_reply(&brain, &sid, since, candidate.step, &candidate.text, &candidate.commands)
          .then_some(candidate)
      })
      .await
      else {
        continue;
      };
      let mut c = self.core.lock();
      if turn.background_candidate(&c).as_ref() != Some(&reply) {
        continue;
      }
      self.log("Antigravity finished the foreground reply with a background command; awaiting prompt usage");
      if let Some(usage) = turn_usage_of(earlier)
        && let Some(a) = agent_turn_mut(&mut c, turn.agent_idx, since)
      {
        merge_usage(a.usage.get_or_insert_default(), usage);
      }
      // The live prompt still owns the stream. A session/load would replay those same steps.
      c.late.streams = Some(turn.proc_gen);
      c.peer.idle = true;
      self.settle(&mut c, TurnStop::EndTurn, None);
      return;
    }
  }

  /// End a held `/compact` at its native checkpoint. Nothing on the wire tells it is done, and every message waits for
  /// it: left to the answer, the session stays compacting until the background command exits
  async fn settle_held_compact(&self, turn: &OpenTurn) -> bool {
    let held = turn.compact_candidate(&self.core.lock());
    let Some(sid) = turn.acp_id.clone().filter(|_| held) else { return false };
    let brain = antigravity_subagents::brain_dir(self.own_dirs.lock().first().map(|p| p.as_path()));
    let since = turn.started_at;
    if !tokio::task::spawn_blocking(move || antigravity_tasks::compact_checkpointed(&brain, &sid, since)).await.unwrap_or(false) {
      return false;
    }
    let mut c = self.core.lock();
    if !turn.compact_candidate(&c) {
      return false;
    }
    self.log("Antigravity compacted while a background command holds the prompt");
    let silent = self.mark_silent_compaction(&mut c, turn);
    self.mark_compacted_usage(&mut c, turn, true, false, silent);
    c.late.streams = Some(turn.proc_gen);
    // Not `peer.idle`: the message that waited runs next on a claim made before this turn, and must still take steers
    self.settle(&mut c, TurnStop::EndTurn, None);
    true
  }

  /// A new prompt can release this one. Never take its steer or settle its turn.
  fn drain_agy_prompt(self: &Arc<Self>, turn: &OpenTurn, pending: BoxFuture<PromptAnswer>, earlier: Value) {
    let me = self.me.clone();
    let (generation, idx, since) = (turn.proc_gen, turn.agent_idx, turn.started_at);
    tokio::spawn(async move {
      let answer = pending.await;
      let Some(me) = me.upgrade() else { return };
      let (mut result, _handoff) = match answer {
        Ok(answer) => answer,
        Err(e) => {
          me.log(&format!("Antigravity background prompt failed: {e}"));
          return;
        }
      };
      let mut c = me.core.lock();
      if c.proc_gen != generation || c.status != SessionStatus::Ready {
        return;
      }
      let Some(a) = agent_turn_mut(&mut c, idx, since) else { return };
      add_wire_usage(&mut result, &earlier);
      if let Some(usage) = turn_usage_of(&result) {
        merge_usage(a.usage.get_or_insert_default(), usage);
      }
      if c.late.open && c.state.turns.len() == idx + 1 && result["stopReason"] == "end_turn" {
        me.end_detached(&mut c, TurnStop::EndTurn);
      }
      me.touch(&mut c);
    });
  }
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use acpira_shared::transcript::{SessionStatus, SummaryState};
  use serde_json::{Value, json};
  use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

  use crate::acp::session::test_support::{attach_duplex, make_session, make_session_with};
  use crate::acp::session::{CompactionPolicy, SessionPolicy};

  async fn next_prompt(lines: &mut Lines<BufReader<DuplexStream>>) -> Value {
    next_request(lines).await["id"].clone()
  }

  // Only prompt responses are needed. A list request from the late-reply watcher can interleave.
  async fn next_request(lines: &mut Lines<BufReader<DuplexStream>>) -> Value {
    loop {
      let line = lines.next_line().await.unwrap().unwrap();
      let request: Value = serde_json::from_str(&line).unwrap();
      assert_ne!(request["method"], "session/cancel");
      assert_ne!(request["method"], "session/load");
      if request["method"] == "session/prompt" {
        return request;
      }
    }
  }

  #[tokio::test]
  async fn agy_held_prompt_parks_the_command_and_the_next_message_gets_its_own_turn() {
    let (dir, s) = make_session(json!({
      "id": "s-prompt", "agent": "antigravity", "acpSessionId": "sid", "cwd": "/tmp", "title": "t",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "controls": { "modes": [], "options": [] }, "commands": []
    }));
    let (_, peer) = attach_duplex(&s, json!({ "protocolVersion": 1, "agentInfo": { "version": "1.6.3" } }));
    let mut lines = BufReader::new(peer).lines();
    s.core.lock().status = SessionStatus::Ready;
    s.own_dirs.lock().push(dir.path().to_owned());
    let logs = dir.path().join("antigravity-cli/brain/sid/.system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = logs.join("transcript.jsonl");
    let send = |u| s.on_update(json!({ "sessionId": "sid", "update": u }));
    let text = |step, text| {
      send(
        json!({ "sessionUpdate": "agent_message_chunk", "messageId": format!("step-{step}"), "content": { "type": "text", "text": text } }),
      )
    };
    let done =
      |id, tokens| format!("{}\n", json!({"jsonrpc":"2.0", "id":id, "result":{"stopReason":"end_turn","usage":{"outputTokens":tokens}}}));
    let first = tokio::spawn(s.prompt("watch".into(), vec![], false, None, None));
    let initial = next_prompt(&mut lines).await;
    // A steer during generation still belongs to this turn, including both prompts' usage.
    let session = s.clone();
    let steer = tokio::spawn(async move { session.steer_prompt("keep me posted".into(), vec![]).await });
    let id = tokio::time::timeout(Duration::from_secs(2), next_prompt(&mut lines)).await.unwrap();
    lines.get_mut().get_mut().write_all(done(initial, 3).as_bytes()).await.unwrap();
    steer.await.unwrap().unwrap();
    send(json!({ "sessionUpdate": "tool_call", "toolCallId": "watch", "kind": "execute", "status": "in_progress",
      "title": "sleep 60", "rawInput": { "CommandLine": "sleep 60", "WaitMsBeforeAsync": 500 } }));
    text(3, "Started.");
    let now = crate::util::now_iso();
    let task = json!({"source":"MODEL","step_index":2,"type":"GENERIC","status":"RUNNING","created_at":now,
      "content":"Created At: now\nTool is running as a background task with task id: sid/task-2\nTask Description: sleep 60\nTask logs are available at: file:///tmp/task.log"});
    let reply = |step, content| json!({"source":"MODEL","step_index":step,"type":"PLANNER_RESPONSE","status":"DONE","created_at":crate::util::now_iso(),"content":content});
    std::fs::write(&log, format!("{task}\n{}\n", reply(3, "Started."))).unwrap();
    tokio::time::timeout(Duration::from_secs(5), first).await.expect("foreground stayed busy while agy held the RPC").unwrap();
    assert_eq!(s.list_state(), Some(SummaryState::Background));
    assert!(!s.view().running);
    let session = s.clone();
    let second = tokio::spawn(async move { session.steer_prompt("more".into(), vec![]).await });
    let next = tokio::time::timeout(Duration::from_secs(2), next_prompt(&mut lines)).await.unwrap();
    // The new prompt releases the first. Its late usage belongs to that turn alone.
    lines.get_mut().get_mut().write_all(done(id, 7).as_bytes()).await.unwrap();
    text(5, "Still watching.");
    std::fs::write(&log, format!("{task}\n{}\n", reply(5, "Still watching."))).unwrap();
    tokio::time::timeout(Duration::from_secs(5), second).await.unwrap().unwrap().unwrap();
    assert_eq!(s.list_state(), Some(SummaryState::Background));
    let view = serde_json::to_value(s.view()).unwrap();
    assert_eq!(view["turns"][1]["usage"]["output"], 10);
    assert_eq!(view["turns"][2]["role"], "user");
    assert_eq!(view["turns"][3]["blocks"][0]["markdown"], "Still watching.");
    send(json!({"sessionUpdate":"tool_call_update","toolCallId":"watch","status":"completed"}));
    text(7, "Finished.");
    assert_eq!(s.list_state(), Some(SummaryState::Working));
    lines.get_mut().get_mut().write_all(done(next, 9).as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
      while s.is_running() {
        tokio::task::yield_now().await;
      }
    })
    .await
    .unwrap();
    let view = serde_json::to_value(s.view()).unwrap();
    assert_eq!(s.list_state(), None);
    assert_eq!(view["turns"][1]["blocks"][1]["status"], "completed");
    assert_eq!(view["turns"][3]["usage"]["output"], 9);
    assert_eq!(view["turns"][3]["blocks"][1]["markdown"], "Finished.");
  }

  struct CompactAt(f64);

  impl SessionPolicy for CompactAt {
    fn compaction(&self) -> Option<CompactionPolicy> {
      Some(CompactionPolicy { at_tokens: self.0, auto: true })
    }
  }

  #[tokio::test]
  async fn agy_compact_held_by_a_background_command_ends_at_its_checkpoint_and_lets_the_message_out() {
    let (dir, s) = make_session_with(
      json!({
        "id": "s-compact", "agent": "antigravity", "acpSessionId": "sid", "cwd": "/tmp", "title": "t",
        "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
        "turns": [], "controls": { "modes": [], "options": [] }, "commands": [{ "name": "compact", "description": "Compact" }]
      }),
      std::sync::Arc::new(CompactAt(400_000.0)),
    );
    let (_, peer) = attach_duplex(&s, json!({ "protocolVersion": 1, "agentInfo": { "version": "1.6.7" } }));
    let mut lines = BufReader::new(peer).lines();
    s.core.lock().status = SessionStatus::Ready;
    s.own_dirs.lock().push(dir.path().to_owned());
    let logs = dir.path().join("antigravity-cli/brain/sid/.system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = logs.join("transcript.jsonl");
    let send = |u| s.on_update(json!({ "sessionId": "sid", "update": u }));
    let done = |id: &Value| format!("{}\n", json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }));
    let first = tokio::spawn(s.prompt("watch".into(), vec![], false, None, None));
    let id = next_prompt(&mut lines).await;
    send(json!({ "sessionUpdate": "tool_call", "toolCallId": "watch", "kind": "execute", "status": "in_progress", "title": "sleep 60" }));
    send(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "step-3", "content": { "type": "text", "text": "Started." } }));
    send(json!({ "sessionUpdate": "usage_update", "used": 418_899, "size": 1_000_000 }));
    lines.get_mut().get_mut().write_all(done(&id).as_bytes()).await.unwrap();
    first.await.unwrap();
    assert_eq!(s.list_state(), Some(SummaryState::Background));

    // Over the threshold: /compact goes ahead of the message, and agy holds its prompt for the command
    let second = tokio::spawn(s.prompt("more".into(), vec![], false, None, None));
    let held = next_request(&mut lines).await;
    assert_eq!(held["params"]["prompt"][0]["text"], "/compact");
    let row = |step, source, kind, content| {
      json!({ "step_index": step, "source": source, "type": kind, "status": "DONE", "created_at": crate::util::now_iso(), "content": content })
    };
    let input = row(4, "USER_EXPLICIT", "USER_INPUT", "<USER_REQUEST>\n/compact\n</USER_REQUEST>");
    std::fs::write(&log, format!("{}\n{input}\n", row(1, "SYSTEM", "CHECKPOINT", "An earlier compaction"))).unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(2500), next_request(&mut lines)).await.is_err(), "the compaction still runs");
    std::fs::write(&log, format!("{input}\n{}\n", row(5, "SYSTEM", "CHECKPOINT", "# Resuming from a compaction"))).unwrap();
    let next = tokio::time::timeout(Duration::from_secs(5), next_request(&mut lines)).await.expect("the message stayed behind a finished compaction");
    assert_eq!(next["params"]["prompt"][0]["text"], "more");
    {
      let c = s.core.lock();
      assert!(c.state.usage.is_some_and(|u| u.compacted_from.is_some()));
      assert!(c.compaction.completion.as_ref().is_some_and(|x| !x.running()) && !c.peer.idle, "the message's turn takes steers");
    }
    // The new prompt makes agy answer the one it held
    lines.get_mut().get_mut().write_all(done(&held["id"]).as_bytes()).await.unwrap();
    send(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "step-7", "content": { "type": "text", "text": "On it." } }));
    lines.get_mut().get_mut().write_all(done(&next["id"]).as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), second).await.unwrap().unwrap();
    let view = serde_json::to_value(s.view()).unwrap();
    assert_eq!(view["turns"][2]["text"], "/compact");
    assert_eq!(view["turns"][3]["blocks"][0]["status"], "completed");
    assert_eq!(view["turns"][4]["text"], "more");
    assert_eq!(view["turns"][5]["blocks"][0]["markdown"], "On it.");
    assert_eq!(s.list_state(), Some(SummaryState::Background));
  }
}
