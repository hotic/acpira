//! FX confirms delivery in a user chunk before its concurrent prompt RPC settles at the end of the turn.

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::{GuidanceRx, PromptActivity};
use crate::acp::session::{AcpSession, relay::Round, turn_usage::add_wire_usage};
use crate::acp::transport::{process::AgentProcess, rpc::RpcError};
use crate::acp::vendors::Vendor;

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
    let _ = guidance.received.send(Ok(()));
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
    let mut original = Box::pin(proc.request("session/prompt", params));
    let mut finished = None;
    let mut usage = Value::Null;
    let mut steer_stop = None;
    let (tx, mut replies) = mpsc::unbounded_channel::<(i64, Result<Value, RpcError>)>();
    let mut inflight = 0;
    loop {
      let ready = *activity.borrow_and_update() != PromptActivity::Starting;
      tokio::select! {
        biased;
        result = &mut original, if finished.is_none() => {
          // Stop accepting steers but drain every RPC already written, including one FX started as a new turn.
          input.close();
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
              Err(e) => { let _ = guidance.received.send(Err(e)); }
            }
          }
        }
        changed = activity.changed(), if !ready && finished.is_none() => { changed.map_err(|_| anyhow!("the child process exited"))?; }
        Some(guidance) = input.recv(), if ready && finished.is_none() => {
          let blocks = [json!({ "type": "text", "text": guidance.text })];
          if !Vendor::Fx.steer_takes(&blocks) {
            let _ = guidance.received.send(Err(anyhow!("FX accepts at most 64 KiB of text per steering message.")));
            continue;
          }
          let mut params = json!({ "sessionId": sid, "prompt": blocks, "_meta": { "fx": { "steer": true } } });
          self.with_client_settings(&mut params, &r.persona.agent);
          let mut c = self.core.lock();
          if let Some(reason) = Self::guidance_hold(&c, &r.node, true) {
            let _ = guidance.received.send(Err(anyhow!("Cannot steer this thread while {reason}.")));
            continue;
          }
          // Register and write while holding the round lock so a concurrent cancel cannot overtake the steer.
          let Some(rp) = c.relays.procs.get_mut(&r.thread).filter(|rp| std::ptr::eq(proc, rp.proc.as_ref())) else { break };
          let (id, response) = proc.conn.identified_request("session/prompt", params);
          rp.fx_guidance.insert(id, (r.node.clone(), guidance));
          inflight += 1;
          let tx = tx.clone();
          crate::util::run_prefix(async move { let _ = tx.send((id, response.await)); });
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
    Err(anyhow!("the child process exited"))
  }
}
