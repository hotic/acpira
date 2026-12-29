//! FX confirms delivery in a user chunk before its concurrent prompt RPC settles at the end of the turn.

use std::collections::VecDeque;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::{Guidance, GuidanceRx, GuidanceState, GuidanceWaitGuard, PromptActivity, SteerDelivery};
use crate::acp::session::{AcpSession, relay::Round, turn_usage::add_wire_usage};
use crate::acp::transport::{process::AgentProcess, rpc::RpcError};
use crate::acp::vendors::Vendor;

enum FxDispatch {
  Sent,
  Handled,
  Gone,
}

impl AcpSession {
  pub(in crate::acp::session::relay) fn fx_guidance_echo(&self, thread: &str, process: u64, event: &Value, id: i64) {
    let mut c = self.core.lock();
    let Some(rp) = c.relays.procs.get_mut(thread) else { return };
    if rp.id != process || event["sessionId"] != rp.peer {
      return;
    }
    let Some((node, guidance)) = rp.fx_guidance.remove(&id) else { return };
    c.tree.relay_steer(&node, guidance.text);
    self.touch(&mut c);
    if let Some(tx) = guidance.received {
      let _ = tx.send(Ok(SteerDelivery::Sent));
    }
  }

  fn try_dispatch_fx_guidance(
    &self,
    proc: &AgentProcess,
    sid: &str,
    r: &Round,
    guidance: Guidance,
    held: &mut VecDeque<String>,
    tx: &mpsc::UnboundedSender<(i64, Result<Value, RpcError>)>,
  ) -> FxDispatch {
    let blocks = [json!({ "type": "text", "text": guidance.text })];
    let mut params = json!({ "sessionId": sid, "prompt": blocks, "_meta": { "fx": { "steer": true } } });
    self.with_client_settings(&mut params, &r.persona.agent);
    let mut c = self.core.lock();
    // Check hold/cancel and register the wire request under one lock so a concurrent cancel cannot overtake the steer.
    match Self::guidance_state(&c, &r.node, true) {
      GuidanceState::Stopping => {
        drop(c);
        self.fail_guidance(
          &r.node,
          &r.cancel,
          guidance,
          anyhow!("Cannot steer this thread while the round is stopping."),
          "the round is stopping",
        );
        return FxDispatch::Handled;
      }
      GuidanceState::Hold(hold) => {
        c.relays.guidance_waiting.entry(r.node.clone()).or_insert(0);
        if guidance.received.is_some() {
          held.push_back(guidance.text);
        } else {
          held.push_front(guidance.text);
        }
        if let Some(ack) = guidance.received {
          let _ = ack.send(Ok(SteerDelivery::Queued(hold)));
        }
        return FxDispatch::Handled;
      }
      GuidanceState::Ready => {}
    }
    let Some(rp) = c.relays.procs.get_mut(&r.thread).filter(|rp| std::ptr::eq(proc, rp.proc.as_ref())) else {
      drop(c);
      if guidance.received.is_none() {
        self.note_undelivered_guidance(&r.node, &r.cancel, "the child process exited");
      }
      return FxDispatch::Gone;
    };
    let (id, response) = proc.conn.identified_request("session/prompt", params);
    rp.fx_guidance.insert(id, (r.node.clone(), guidance));
    let tx = tx.clone();
    crate::util::run_prefix(async move {
      let _ = tx.send((id, response.await));
    });
    FxDispatch::Sent
  }

  pub(super) async fn relay_fx_prompt(
    &self,
    proc: &AgentProcess,
    sid: &str,
    r: &Round,
    params: Value,
    mut input: GuidanceRx,
    mut activity: watch::Receiver<PromptActivity>,
  ) -> Result<Value> {
    let mut guidance_ready = self.core.lock().relays.guidance_ready.subscribe();
    let _wait_guard = GuidanceWaitGuard { session: self, node: &r.node };
    let mut original = Box::pin(proc.request("session/prompt", params));
    let mut finished = None;
    let mut usage = Value::Null;
    let mut steer_stop = None;
    let (tx, mut replies) = mpsc::unbounded_channel::<(i64, Result<Value, RpcError>)>();
    let mut inflight = 0;
    let mut held: VecDeque<String> = VecDeque::new();
    loop {
      let ready = *activity.borrow_and_update() != PromptActivity::Starting;
      guidance_ready.borrow_and_update();
      let state = if finished.is_none() {
        Self::guidance_state(&self.core.lock(), &r.node, true)
      } else {
        GuidanceState::Stopping
      };
      if matches!(state, GuidanceState::Stopping) && !held.is_empty() {
        held.clear();
        self.clear_guidance_wait(&r.node, &held);
      }
      let can_drain_held = ready && finished.is_none() && !held.is_empty() && matches!(state, GuidanceState::Ready);
      let watch_hold = finished.is_none() && !held.is_empty() && !can_drain_held;
      tokio::select! {
        biased;
        result = &mut original, if finished.is_none() => {
          // Stop accepting steers but drain every RPC already written, including one FX started as a new turn.
          input.close();
          if !held.is_empty() {
            let cancelled = result.as_ref().is_ok_and(|a| a["stopReason"] == "cancelled");
            held.clear();
            self.clear_guidance_wait(&r.node, &held);
            if !cancelled {
              self.note_undelivered_guidance(&r.node, &r.cancel, "the round finished before it could be sent");
            }
          }
          finished = Some(result);
        }
        Some((id, reply)) = replies.recv(), if inflight > 0 => {
          inflight -= 1;
          let pending = self.core.lock().relays.procs.get_mut(&r.thread)
            .filter(|rp| std::ptr::eq(proc, rp.proc.as_ref())).and_then(|rp| rp.fx_guidance.remove(&id));
          let delivery = match reply {
            Ok(answer) => match answer.pointer("/_meta/fx/steering").and_then(Value::as_str) {
              Some("absorbed") => Ok(()),
              Some("dropped") => Err(anyhow!("FX stopped before taking this guidance. Follow up on the same thread.")),
              None if answer["stopReason"].is_string() => {
                add_wire_usage(&mut usage, &answer);
                if answer["stopReason"] != "end_turn" { steer_stop = Some(answer["stopReason"].clone()); }
                Ok(())
              }
              _ => Err(anyhow!("FX returned an unknown steering outcome.")),
            },
            Err(e) => Err(e.into()),
          };
          if let Some((node, guidance)) = pending {
            match delivery {
              Ok(()) => self.record_guidance(&node, guidance),
              Err(e) => {
                let msg = e.to_string();
                self.fail_guidance(&node, &r.cancel, guidance, e, &msg);
              }
            }
          }
        }
        () = std::future::ready(()), if can_drain_held => {
          let text = held.pop_front().expect("checked non-empty");
          self.clear_guidance_wait(&r.node, &held);
          match self.try_dispatch_fx_guidance(proc, sid, r, Guidance { text, received: None }, &mut held, &tx) {
            FxDispatch::Sent => inflight += 1,
            FxDispatch::Handled => {}
            FxDispatch::Gone => break,
          }
        }
        changed = activity.changed(), if !ready && finished.is_none() => {
          if changed.is_err() {
            if !held.is_empty() {
              self.note_undelivered_guidance(&r.node, &r.cancel, "the child process exited");
            }
            return Err(anyhow!("the child process exited"));
          }
        }
        changed = guidance_ready.changed(), if watch_hold => {
          if changed.is_err() {
            if !held.is_empty() {
              self.note_undelivered_guidance(&r.node, &r.cancel, "the session closed");
            }
            return Err(anyhow!("the session closed"));
          }
        }
        Some(guidance) = input.recv(), if ready && finished.is_none() => {
          let blocks = [json!({ "type": "text", "text": guidance.text })];
          if !Vendor::Fx.steer_takes(&blocks) {
            self.fail_guidance(
              &r.node,
              &r.cancel,
              guidance,
              anyhow!("FX accepts at most 64 KiB of text per steering message."),
              "FX accepts at most 64 KiB of text per steering message",
            );
            continue;
          }
          match self.try_dispatch_fx_guidance(proc, sid, r, guidance, &mut held, &tx) {
            FxDispatch::Sent => inflight += 1,
            FxDispatch::Handled => {}
            FxDispatch::Gone => break,
          }
        }
      }
      if inflight == 0
        && let Some(result) = finished.take()
      {
        let mut answer = result?;
        add_wire_usage(&mut answer, &usage);
        if answer["stopReason"] == "end_turn"
          && let Some(stop) = steer_stop
        {
          answer["stopReason"] = stop;
        }
        return Ok(answer);
      }
    }
    if !held.is_empty() {
      self.note_undelivered_guidance(&r.node, &r.cancel, "the child process exited");
    }
    Err(anyhow!("the child process exited"))
  }
}
