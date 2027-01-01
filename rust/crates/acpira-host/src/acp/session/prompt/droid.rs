//! Factory Droid's concurrent prompts (fx's steers ride the same batch), retry stream and model switches.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use acpira_shared::transcript::{AgentBlock, SessionStatus, SteerBlock, Turn, TurnError, TurnRetry, TurnStop};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{AcpSession, AgentProcess, OpenTurn, Settled, agent_turn_mut};
use crate::acp::session::Core;
use crate::acp::session::turn_usage::add_wire_usage;
use crate::acp::session::queue::QueuedEntry;
use crate::acp::transcript::normalize::{RetryReport, RetryText, push_steer, report_retry};
use crate::acp::transport::rpc::RpcError;
use crate::acp::vendors::droid_core::{self, Swap};
use crate::acp::vendors::Vendor;
use crate::acp::vendors::droid_retry::Cursor;
use crate::i18n::{t, tp};

pub(crate) struct SteerReply {
  entry: QueuedEntry,
  result: Result<Value, RpcError>,
}

impl AcpSession {
  /// Write under the same lock as the steer block: a second steer, a stream chunk or a cancel
  /// cannot overtake it. Droid does not echo live user messages or acknowledge admission over ACP.
  /// `expanded_blocks` is computed outside the `core` lock because `run_prefix` polls synchronously.
  pub(crate) fn send_droid_steer(&self, c: &mut Core, id: &str, proc: Arc<AgentProcess>, expanded_blocks: Option<Vec<Value>>) {
    let (Some(tx), Some(sid)) = (c.peer.droid_steers.clone(), c.acp_session_id.clone()) else { return };
    let Some(i) = c.queue.entries.iter().position(|q| q.id == id) else { return };
    let entry = c.queue.entries.remove(i);
    let blocks = expanded_blocks.unwrap_or_else(|| entry.prepared.blocks.clone());
    let attachments = (!entry.prepared.attachments.is_empty()).then(|| entry.prepared.attachments.clone());
    push_steer(&mut c.state, SteerBlock { id: entry.id.clone(), text: entry.text.clone(), attachments });
    let me = self.arc();
    crate::util::run_prefix(async move {
      let mut params = me.prompt_params(Some(&sid), blocks);
      if me.vendor == Vendor::Fx {
        params["_meta"]["fx"]["steer"] = true.into();
      }
      let result = proc.request("session/prompt", params).await;
      let _ = tx.send(SteerReply { entry, result });
    });
    self.bump(c);
  }

  /// Each prompt owns a reply. The original may settle before or after a steer's reply, and a
  /// steer that crossed the end of the turn may still be running. Usage is per native session.
  pub(super) async fn send_droid_batch(&self, proc: &Arc<AgentProcess>, params: Value) -> Result<Value, RpcError> {
    let (tx, mut replies) = mpsc::unbounded_channel();
    let (done, mut original) = oneshot::channel();
    let generation = {
      let mut c = self.core.lock();
      if c.proc.as_ref().is_none_or(|p| !Arc::ptr_eq(p, proc)) {
        return Err(RpcError::connection_closed());
      }
      if c.peer.idle {
        return Ok(json!({ "stopReason": "cancelled" }));
      }
      let proc = proc.clone();
      crate::util::run_prefix(async move {
        let _ = done.send(proc.request_ordered("session/prompt", params).await);
      });
      c.peer.droid_steers = Some(tx);
      c.proc_gen
    };
    let mut steer_stop = None;
    let mut fx_usage = Value::Null;
    let original = loop {
      tokio::select! {
        biased;
        result = &mut original => break result.unwrap_or_else(|_| Err(RpcError::connection_closed())),
        Some(reply) = replies.recv() => self.droid_steer_replied(generation, reply, &mut steer_stop, &mut fx_usage),
      }
    };
    {
      let mut c = self.core.lock();
      if c.proc_gen == generation {
        c.peer.droid_steers = None;
      }
    }
    let result = original.map(|(answer, _handoff)| answer);
    while let Some(reply) = replies.recv().await {
      self.droid_steer_replied(generation, reply, &mut steer_stop, &mut fx_usage);
    }
    if self.vendor == Vendor::Fx && let Ok(original) = &result {
      add_wire_usage(&mut fx_usage, original);
    }
    let mut settled = match result {
      Ok(r) if r["stopReason"] == "end_turn" => steer_stop.unwrap_or(Ok(r)),
      other => other,
    };
    if let Ok(answer) = &mut settled && let Some(total) = fx_usage.get_mut("usage") {
      answer["usage"] = total.take();
    }
    settled
  }

  fn droid_steer_replied(&self, generation: u64, reply: SteerReply, stop: &mut Option<Result<Value, RpcError>>, fx_usage: &mut Value) {
    // An idle FX starts a fresh turn for a marked prompt. Only an unmarked reply owns another model tally.
    if self.vendor == Vendor::Fx && let Ok(r) = &reply.result && r.pointer("/_meta/fx/steering").is_none() {
      add_wire_usage(fx_usage, r);
    }
    match reply.result {
      Ok(r) if r["stopReason"] == "end_turn" => {}
      // fx: the stop ended the turn before the model took the message, so it is still the user's next one
      Ok(r) if r.pointer("/_meta/fx/steering").and_then(Value::as_str) == Some("dropped") => {
        self.requeue_steer(generation, reply.entry);
        stop.get_or_insert(Ok(r));
      }
      // A dispatch refusal (including a discarded prompt, or fx's turn ending first) has no terminal reason. A worker
      // failure does, and a broken connection leaves delivery unknown: neither is safe to replay.
      Err(e) if e.code != RpcError::connection_closed().code && e.data.as_ref().and_then(|d| d.get("reason")).is_none() => {
        if self.requeue_steer(generation, reply.entry) {
          self.notify(&tp("queue.steerFailed", &[("error", &e.to_string())]));
        }
      }
      other => { stop.get_or_insert(other); }
    }
  }

  /// A steer the peer never took leaves the turn and goes back to its place in the queue
  fn requeue_steer(&self, generation: u64, entry: QueuedEntry) -> bool {
    let mut c = self.core.lock();
    if c.proc_gen != generation || c.status != SessionStatus::Ready { return false; }
    if let Some(Turn::Agent(turn)) = c.state.turns.last_mut() {
      turn.blocks.retain(|b| !matches!(b, AgentBlock::Steer(s) if s.id == entry.id));
    }
    let i = c.queue.entries.iter().position(|q| {
      q.queued_rev > entry.queued_rev && c.queue.sending_id.as_deref() != Some(&q.id)
    }).unwrap_or(c.queue.entries.len());
    c.queue.entries.insert(i, entry);
    self.touch(&mut c);
    true
  }
}

pub(super) fn cut_error() -> TurnError {
  TurnError { message: t("host.droidGeminiCut"), kind: Some("droid_gemini_truncated".into()), retryable: Some(false), ..Default::default() }
}

impl AcpSession {
  /// An adapter ignoring the targeted cancel cannot safely take another prompt. Fence it before closing; queued work
  /// stays parked for an explicit reconnect, which resumes the native session rather than replaying the failed task.
  pub(super) async fn droid_cancel_unanswered(&self, turn: &OpenTurn) {
    let (closing, generation) = {
      let mut c = self.core.lock();
      if !turn.live(&c) || !c.phase.running { return; }
      self.log("Droid did not answer session/cancel after repeated Gemini stream failures; closing the adapter");
      let closing = self.drop_process(&mut c);
      (closing, c.proc_gen)
    };
    // Keep the turn claimed until the old CLI released the native session. Even an immediate Reconnect is then safe.
    if let Some(closing) = closing { closing.await; }
    let mut c = self.core.lock();
    if c.proc_gen != generation || !c.phase.running || c.status == SessionStatus::Closed { return; }
    let error = cut_error();
    c.error = Some(error.message.clone());
    c.status = SessionStatus::Error;
    self.settle(&mut c, TurnStop::Error, Some(error));
    self.touch(&mut c);
  }

  /// The caller still awaits the peer's answer: a success crossing the cancel remains a success and the queue
  /// cannot send the next prompt over a still-running one.
  pub(super) async fn watch_droid_cuts(&self, turn: &OpenTurn, proc: &AgentProcess, home: &Path, sid: &str, model: &str) -> bool {
    let epoch = self.core.lock().perms.epoch;
    let path = home.join("logs/droid-log-single.log");
    let since = turn.started_at;
    let mut cursor = Cursor::default();
    loop {
      tokio::time::sleep(Duration::from_secs(2)).await;
      let (path, session, model) = (path.clone(), sid.to_owned(), model.to_owned());
      let Ok((next, cut)) = tokio::task::spawn_blocking(move || {
        let cut = cursor.poll(&path, &session, &model, since);
        (cursor, cut)
      }).await else { return false };
      cursor = next;
      let Some(cut) = cut else { continue };
      let mut c = self.core.lock();
      if !turn.live(&c) || c.perms.epoch != epoch || !c.phase.running || c.status != SessionStatus::Ready || c.replaying { return false; }
      let Some(a) = agent_turn_mut(&mut c, turn.agent_idx, since) else { return false };
      // ACP may already have moved on while the log flushed: never interrupt text, a tool or a card. The first
      // warning itself can be the last row when the retry has not sent its first thought yet.
      let last = a.blocks.iter().rev().find(|b| !matches!(b, AgentBlock::Notice(n) if n.retry.is_some()));
      if a.stop.is_some() || !matches!(last, Some(AgentBlock::Thought(_))) { continue; }
      let detail = t("host.droidGeminiThinkingOnly");
      a.retry = Some(TurnRetry { attempt: Some(cut.attempt), max: None, detail: detail.clone() });
      report_retry(&mut c.state, RetryReport {
        attempt: Some(cut.attempt), max: None, text: detail, quality: RetryText::Summary, reconnect: false, wait_ms: None,
      });
      self.touch(&mut c);
      if cut.repeated {
        self.log("Droid: cancelling repeated thinking-only Gemini stream failures on the same request");
        proc.notify("session/cancel", json!({ "sessionId": sid }));
        return true;
      }
    }
  }
}

impl AcpSession {
  /// Droid moved the session onto a Droid Core model on its own (`droid_core.rs`): a running turn stops and settles with
  /// the exhaustion as its error (`settle_core_swap`), and the model the user picked is set back either way, so neither
  /// the composer nor the remembered settings ever take the Droid Core model
  pub(crate) fn refuse_core_swap(self: &Arc<Self>, c: &mut Core, swap: Swap) {
    let running = c.phase.running && c.status == SessionStatus::Ready;
    self.log(&format!(
      "Droid moved the session from {} to the Droid Core model {} on its own (Standard usage used up): {}",
      swap.from.0,
      swap.to.0,
      if running { "stopping the turn" } else { "setting the model back" }
    ));
    if running && c.droid_core.blocked.is_none() {
      if let (Some(proc), Some(sid)) = (c.proc.as_ref(), c.acp_session_id.as_deref()) {
        proc.notify("session/cancel", json!({ "sessionId": sid }));
      }
      c.droid_core.blocked = Some(swap.clone());
    }
    let Some(config_id) = c.state.controls.options.iter().find(|o| o.category.as_deref() == Some("model")).map(|o| o.id.clone()) else { return };
    let me = self.clone();
    tokio::spawn(async move {
      if let Err(e) = me.set_config_wire(config_id, swap.from.0.clone()).await {
        me.log(&format!("Droid: setting {} back after the Droid Core swap failed: {e}", swap.from.0));
      }
    });
  }

  /// The turn that met the swap settles as an error naming the used-up model and, when the bound account's quota tells,
  /// when Standard usage comes back. None = no swap was refused in it, or the session moved on meanwhile
  pub(super) async fn settle_core_swap(&self, turn: &OpenTurn) -> Option<Settled> {
    let (swap, account) = {
      let c = self.core.lock();
      (c.droid_core.blocked.clone()?, c.account_id.clone())
    };
    let quota = match (account, self.deps.accounts.as_ref()) {
      (Some(id), Some(hooks)) => tokio::time::timeout(Duration::from_secs(5), hooks.quota(id)).await.ok().flatten(),
      _ => None,
    };
    let error = droid_core::turn_error(&swap, quota.as_ref().and_then(droid_core::reset_at));
    let mut c = self.core.lock();
    c.droid_core.blocked = None;
    if !turn.live(&c) {
      return None;
    }
    let exhausted = self.reserve_switch(&mut c, &error);
    self.settle(&mut c, TurnStop::Error, Some(error));
    Some(Settled { stop: TurnStop::Error, exhausted })
  }
}
