//! A caller can steer only the prompt that owns this input. The prompt drives both wire requests so a
//! handover cannot finish the round early or deliver queued guidance to a later round of the same thread.

mod fx;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use acpira_shared::transcript::{AgentBlock, CompactionStatus};

use super::{Relays, Round};
use crate::acp::session::{AcpSession, Core};
use crate::acp::session::turn_usage::add_wire_usage;
use crate::acp::transport::process::AgentProcess;
use crate::acp::vendors::{Vendor, steering};

pub(super) struct Guidance {
  text: String,
  received: oneshot::Sender<Result<()>>,
}

pub(super) type GuidanceRx = mpsc::UnboundedReceiver<Guidance>;

/// Writing a prompt to stdin does not mean the adapter has started it. Codex also reports when the
/// turn is already idle, before the original prompt answers.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PromptActivity {
  #[default]
  Starting,
  Streaming,
  Active,
  Idle,
}

impl PromptActivity {
  pub(super) fn of(u: &Value) -> Option<Self> {
    match u["sessionUpdate"].as_str()? {
      "session_info_update" => steering::thread_idle(u).map(|idle| if idle { Self::Idle } else { Self::Active }),
      "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update" | "plan" | "compaction_update" => {
        Some(Self::Streaming)
      }
      _ => None,
    }
  }

  pub(super) fn observe(&mut self, next: Self) -> bool {
    if *self == next || (next == Self::Streaming && *self != Self::Starting) {
      return false;
    }
    *self = next;
    true
  }
}

impl Relays {
  pub(super) fn open_input(&mut self, node: &str) -> GuidanceRx {
    let (tx, rx) = mpsc::unbounded_channel();
    self.inputs.insert(node.to_owned(), tx);
    rx
  }
}

impl AcpSession {
  pub(super) async fn relay_steer(&self, node: &str, thread: &str, text: String) -> Result<()> {
    let missed =
      || anyhow!("Thread {thread} has no prompt taking guidance now. Wait with an empty prompt, then follow up on the same thread.");
    let (received, ack) = oneshot::channel();
    {
      let c = self.core.lock();
      if c.relays.closed || c.tree.relay_cancel_requested(node) {
        return Err(missed());
      }
      c.relays.inputs.get(node).ok_or_else(missed)?.send(Guidance { text, received }).map_err(|_| missed())?;
    }
    ack.await.map_err(|_| missed())?
  }

  fn record_guidance(&self, node: &str, guidance: Guidance) {
    let mut c = self.core.lock();
    c.tree.relay_steer(node, guidance.text);
    self.touch(&mut c);
    let _ = guidance.received.send(Ok(()));
  }

  /// The CLI may compact while a round is running. A steer would abort it; agy also refuses one while
  /// it waits on a permission or a question. The caller can wait and follow up without disturbing the child.
  fn guidance_hold(c: &Core, node: &str, by_prompt: bool) -> Option<&'static str> {
    if c.relays.closed || c.tree.relay_cancel_requested(node) {
      return Some("the round is stopping");
    }
    if by_prompt && (c.perms.pending.iter().any(|p| p.node_id.as_deref() == Some(node)) || Self::relay_question(c, node).is_some()) {
      return Some("the child is waiting for an answer");
    }
    let turn = c.tree.relay_turns(node)?.last()?.as_agent()?;
    turn
      .blocks
      .iter()
      .any(|b| matches!(b, AgentBlock::Compaction(c) if c.status == CompactionStatus::InProgress))
      .then_some("the child is compacting")
  }

  pub(super) async fn relay_prompt_with_guidance(
    &self,
    proc: &AgentProcess,
    sid: &str,
    r: &Round,
    params: Value,
    mut input: GuidanceRx,
  ) -> Result<Value> {
    let mut activity = {
      let mut c = self.core.lock();
      if c.relays.closed || r.cancel.is_cancelled() {
        return Ok(json!({ "stopReason": "cancelled" }));
      }
      let rp = c.relays.procs.get_mut(&r.thread).ok_or_else(|| anyhow!("the child process exited"))?;
      rp.turn_seen = true;
      rp.activity.send_replace(PromptActivity::Starting);
      rp.activity.subscribe()
    };
    let extension = steering::supported(&proc.init);
    let vendor = Vendor::of(self.deps.registry.protocol_id(&r.persona.agent));
    if vendor == Vendor::Fx && vendor.batches_prompts(&proc.init) {
      return self.relay_fx_prompt(proc, sid, r, params, input, activity).await;
    }
    let by_prompt = !extension && vendor.steers_by_prompt(&proc.init);
    // Other extension peers can safely take a steer while silently thinking: an idle peer hands it back.
    let needs_activity = by_prompt || (extension && vendor == Vendor::Codex);
    // agy's old prompt response is the handover: record the steer under its ordered handoff. For the extension
    // the steer response owns the handoff instead, so the original response must never block the reader.
    let send = |params| async move {
      if by_prompt {
        proc.request_ordered("session/prompt", params).await.map(|(answer, handoff)| (answer, Some(handoff)))
      } else {
        proc.request("session/prompt", params).await.map(|answer| (answer, None))
      }
    };
    let mut current = Box::pin(send(params));
    let mut earlier = Value::Null;
    let mut returned = None;
    loop {
      let ready = *activity.borrow_and_update() != PromptActivity::Starting || (!needs_activity && returned.is_none());
      let receive = async {
        match returned.take() {
          Some(guidance) => Some(guidance),
          None => input.recv().await,
        }
      };
      let guidance = tokio::select! {
        biased;
        answer = &mut current => {
          let (mut answer, _) = answer?;
          add_wire_usage(&mut answer, &earlier);
          return Ok(answer);
        }
        changed = activity.changed(), if !ready => {
          changed.map_err(|_| anyhow!("the child process exited"))?;
          continue;
        }
        Some(g) = receive, if ready => g,
      };
      let thread = &r.thread;
      let reason = if !extension && !by_prompt {
        Some("its CLI does not support mid-turn guidance")
      } else if *activity.borrow() == PromptActivity::Idle {
        Some("its CLI has already reported idle")
      } else {
        Self::guidance_hold(&self.core.lock(), &r.node, by_prompt)
      };
      if let Some(reason) = reason {
        let _ = guidance
          .received
          .send(Err(anyhow!("Thread {thread} is still working, but {reason}. Wait with an empty prompt, then follow up.")));
        continue;
      }
      let blocks = [json!({ "type": "text", "text": guidance.text })];
      if by_prompt {
        let mut params = json!({ "sessionId": sid, "prompt": blocks });
        self.with_client_settings(&mut params, &r.persona.agent);
        let mut next = Box::pin(send(params));
        tokio::select! {
          biased;
          // A card may have opened on the wire already: a refused steer leaves the original prompt running.
          answer = &mut next => match answer {
            Err(e) => { let _ = guidance.received.send(Err(e.into())); }
            Ok((answer, _handoff)) => {
              self.record_guidance(&r.node, guidance);
              add_wire_usage(&mut earlier, &answer);
            }
          },
          answer = &mut current => {
            let (answer, _handoff) = answer?;
            if let Some(rp) = self.core.lock().relays.procs.get(&r.thread) {
              rp.activity.send_replace(PromptActivity::Starting);
            }
            self.record_guidance(&r.node, guidance);
            if r.cancel.is_cancelled() || answer["stopReason"] == "cancelled" {
              proc.notify("session/cancel", json!({ "sessionId": sid }));
            }
            add_wire_usage(&mut earlier, &answer);
            current = next;
          }
        }
        continue;
      }
      let starting = *activity.borrow() == PromptActivity::Starting;
      match proc.request_ordered(steering::METHOD, steering::params(sid, &blocks)).await {
        Ok((answer, handoff)) => match steering::outcome_of(&answer) {
          Some(outcome @ (steering::Outcome::Injected | steering::Outcome::StartedNewTurn)) => {
            self.record_guidance(&r.node, guidance);
            // Codex can start its own turn if the steer crossed the old one's idle. Its next idle settles
            // the detached output on this same node before the thread can be reused.
            let bracketed = matches!(*activity.borrow_and_update(), PromptActivity::Active | PromptActivity::Idle);
            drop(handoff);
            if outcome == steering::Outcome::StartedNewTurn && bracketed {
              loop {
                activity.changed().await.map_err(|_| anyhow!("the child exited during its steered turn"))?;
                let status = *activity.borrow_and_update();
                if status == PromptActivity::Idle {
                  break;
                }
                if status == PromptActivity::Active && r.cancel.is_cancelled() {
                  proc.notify("session/cancel", json!({ "sessionId": sid }));
                }
              }
            }
          }
          // The child explicitly returned the unsent message during startup. Retry once the prompt is live.
          Some(steering::Outcome::PromptRequired) if starting => returned = Some(guidance),
          Some(steering::Outcome::PromptRequired) => {
            let _ = guidance
              .received
              .send(Err(anyhow!("The child is no longer taking guidance. Follow up on thread {thread} after this round.")));
          }
          None => {
            let _ = guidance.received.send(Err(anyhow!("The child returned an unknown steering outcome: {answer}")));
          }
        },
        Err(e) => {
          let _ = guidance.received.send(Err(e.into()));
        }
      }
    }
  }
}
