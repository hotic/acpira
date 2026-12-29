//! A caller can steer only the prompt that owns this input. The prompt drives both wire requests so a
//! handover cannot finish the round early or deliver queued guidance to a later round of the same thread.

mod fx;

use std::collections::VecDeque;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use acpira_shared::transcript::{AgentBlock, CompactionStatus, Turn};

use super::{Relays, Round};
use crate::acp::session::turn_usage::add_wire_usage;
use crate::acp::session::{AcpSession, Core};
use crate::acp::transport::cancel::Cancel;
use crate::acp::transport::process::AgentProcess;
use crate::acp::vendors::{Vendor, antigravity, steering};

/// Why a running child cannot take guidance right now, though it may once the blocker clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TransientHold {
  Compacting,
  Card,
}

impl TransientHold {
  pub(super) fn queued_note(self) -> &'static str {
    match self {
      Self::Compacting => "it is compacting its context; Acpira will deliver it automatically as soon as compaction finishes",
      Self::Card => "it is waiting for an answer; Acpira will deliver it automatically once that clears",
    }
  }
}

/// How the running prompt accepted guidance from `ask_agent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SteerDelivery {
  Sent,
  Queued(TransientHold),
}

/// Whether guidance can go out now, should park until a transient hold clears, or must be refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GuidanceState {
  Ready,
  Hold(TransientHold),
  Stopping,
}

pub(super) struct Guidance {
  text: String,
  /// Present while `relay_steer` awaits an immediate answer; None once already acknowledged as queued.
  received: Option<oneshot::Sender<Result<SteerDelivery>>>,
}

pub(super) type GuidanceRx = mpsc::UnboundedReceiver<Guidance>;

/// Removes this node from `Relays::guidance_waiting` on any exit path (normal return, error, or drop).
pub(super) struct GuidanceWaitGuard<'a> {
  pub(super) session: &'a AcpSession,
  pub(super) node: &'a str,
}

impl Drop for GuidanceWaitGuard<'_> {
  fn drop(&mut self) {
    self.session.core.lock().relays.guidance_waiting.remove(self.node);
  }
}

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
  pub(super) async fn relay_steer(&self, node: &str, thread: &str, text: String) -> Result<SteerDelivery> {
    let missed =
      || anyhow!("Thread {thread} has no prompt taking guidance now. Wait with an empty prompt, then follow up on the same thread.");
    let (received, ack) = oneshot::channel();
    {
      let c = self.core.lock();
      if c.relays.closed || c.tree.relay_cancel_requested(node) {
        return Err(missed());
      }
      c.relays.inputs.get(node).ok_or_else(missed)?.send(Guidance { text, received: Some(received) }).map_err(|_| missed())?;
    }
    ack.await.map_err(|_| missed())?
  }

  fn record_guidance(&self, node: &str, guidance: Guidance) {
    let mut c = self.core.lock();
    c.tree.relay_steer(node, guidance.text);
    self.touch(&mut c);
    if let Some(tx) = guidance.received {
      let _ = tx.send(Ok(SteerDelivery::Sent));
    }
  }

  /// Record once on the round's notes that queued guidance never reached the child (unless the round was cancelled).
  pub(super) fn note_undelivered_guidance(&self, node: &str, cancel: &Cancel, reason: &str) {
    if cancel.is_cancelled() {
      return;
    }
    let mut c = self.core.lock();
    if c.relays.closed || c.tree.relay_cancel_requested(node) {
      return;
    }
    let notes = c.relays.notes.entry(node.to_owned()).or_default();
    if notes.iter().any(|n| n.starts_with("queued guidance was not delivered")) {
      return;
    }
    notes.push(format!("queued guidance was not delivered ({reason}); follow up on this thread if still needed"));
  }

  pub(super) fn fail_guidance(&self, node: &str, cancel: &Cancel, guidance: Guidance, err: anyhow::Error, note_reason: &str) {
    match guidance.received {
      Some(tx) => {
        let _ = tx.send(Err(err));
      }
      None => self.note_undelivered_guidance(node, cancel, note_reason),
    }
  }

  pub(super) fn enqueue_guidance(&self, node: &str, held: &mut VecDeque<String>, guidance: Guidance, hold: TransientHold) -> u64 {
    let seq = *self.core.lock().relays.guidance_waiting.entry(node.to_owned()).or_insert(0);
    held.push_back(guidance.text);
    if let Some(tx) = guidance.received {
      let _ = tx.send(Ok(SteerDelivery::Queued(hold)));
    }
    seq
  }

  pub(super) fn requeue_guidance_front(&self, node: &str, held: &mut VecDeque<String>, guidance: Guidance, hold: TransientHold) -> u64 {
    let seq = *self.core.lock().relays.guidance_waiting.entry(node.to_owned()).or_insert(0);
    held.push_front(guidance.text);
    if let Some(tx) = guidance.received {
      let _ = tx.send(Ok(SteerDelivery::Queued(hold)));
    }
    seq
  }

  pub(super) fn clear_guidance_wait(&self, node: &str, held: &VecDeque<String>) {
    if held.is_empty() {
      self.core.lock().relays.guidance_waiting.remove(node);
    }
  }

  fn finish_undelivered_guidance(
    &self,
    node: &str,
    cancel: &Cancel,
    held: &mut VecDeque<String>,
    returned: &Option<Guidance>,
    cancelled_stop: bool,
  ) {
    let has_queued = !held.is_empty() || returned.as_ref().is_some_and(|g| g.received.is_none());
    held.clear();
    if has_queued && !cancelled_stop {
      self.note_undelivered_guidance(node, cancel, "the round finished before it could be sent");
    }
  }

  /// The CLI may compact while a round is running. A steer would abort it; agy also refuses one while
  /// it waits on a permission or a question. Park guidance until the hold clears instead of rejecting it.
  pub(super) fn guidance_state(c: &Core, node: &str, by_prompt: bool) -> GuidanceState {
    if c.relays.closed || c.tree.relay_cancel_requested(node) {
      return GuidanceState::Stopping;
    }
    if by_prompt && (c.perms.pending.iter().any(|p| p.node_id.as_deref() == Some(node)) || Self::relay_question(c, node).is_some()) {
      return GuidanceState::Hold(TransientHold::Card);
    }
    let compacting = c
      .tree
      .relay_turns(node)
      .and_then(|turns| turns.last())
      .and_then(Turn::as_agent)
      .is_some_and(|turn| turn.blocks.iter().any(|b| matches!(b, AgentBlock::Compaction(c) if c.status == CompactionStatus::InProgress)));
    if compacting { GuidanceState::Hold(TransientHold::Compacting) } else { GuidanceState::Ready }
  }

  pub(super) async fn relay_prompt_with_guidance(
    &self,
    proc: &AgentProcess,
    sid: &str,
    r: &Round,
    params: Value,
    mut input: GuidanceRx,
  ) -> Result<Value> {
    let (mut activity, mut guidance_ready) = {
      let mut c = self.core.lock();
      if c.relays.closed || r.cancel.is_cancelled() {
        return Ok(json!({ "stopReason": "cancelled" }));
      }
      let guidance_ready = c.relays.guidance_ready.subscribe();
      let rp = c.relays.procs.get_mut(&r.thread).ok_or_else(|| anyhow!("the child process exited"))?;
      rp.turn_seen = true;
      rp.activity.send_replace(PromptActivity::Starting);
      (rp.activity.subscribe(), guidance_ready)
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
    let _wait_guard = GuidanceWaitGuard { session: self, node: &r.node };
    let mut current = Box::pin(send(params));
    let mut earlier = Value::Null;
    let mut returned: Option<Guidance> = None;
    let mut held: VecDeque<String> = VecDeque::new();
    // After an agy card bounce (`steer_bounced`), wait for a newer child update before retrying.
    let mut wait_update_after: Option<u64> = None;
    loop {
      let ready = *activity.borrow_and_update() != PromptActivity::Starting || (!needs_activity && returned.is_none());
      // Mark the watch seen before locking `core` so no wake between inspecting state and awaiting can be lost.
      guidance_ready.borrow_and_update();
      let (state, bounce_cleared) = {
        let c = self.core.lock();
        let state = Self::guidance_state(&c, &r.node, by_prompt);
        let seq = c.relays.guidance_waiting.get(&r.node).copied().unwrap_or(0);
        (state, wait_update_after.is_none_or(|at| seq > at))
      };
      if bounce_cleared {
        wait_update_after = None;
      }
      if matches!(state, GuidanceState::Stopping) && !held.is_empty() {
        held.clear();
        wait_update_after = None;
        self.clear_guidance_wait(&r.node, &held);
      }
      let can_drain_held =
        ready && returned.is_none() && !held.is_empty() && matches!(state, GuidanceState::Ready) && wait_update_after.is_none();
      let watch_hold = !held.is_empty() && !can_drain_held && returned.is_none();
      let receive = async {
        match returned.take() {
          Some(guidance) => Some(guidance),
          None => input.recv().await,
        }
      };
      let guidance = tokio::select! {
        biased;
        answer = &mut current => match answer {
          Ok((mut answer, _)) => {
            let cancelled = answer["stopReason"] == "cancelled";
            self.finish_undelivered_guidance(&r.node, &r.cancel, &mut held, &returned, cancelled);
            add_wire_usage(&mut answer, &earlier);
            return Ok(answer);
          }
          Err(e) => {
            self.finish_undelivered_guidance(&r.node, &r.cancel, &mut held, &returned, false);
            return Err(e.into());
          }
        },
        () = std::future::ready(()), if can_drain_held => {
          let text = held.pop_front().expect("checked non-empty");
          self.clear_guidance_wait(&r.node, &held);
          Guidance { text, received: None }
        }
        changed = activity.changed(), if !ready => {
          if changed.is_err() {
            self.finish_undelivered_guidance(&r.node, &r.cancel, &mut held, &returned, false);
            return Err(anyhow!("the child process exited"));
          }
          continue;
        }
        changed = guidance_ready.changed(), if watch_hold => {
          if changed.is_err() {
            self.finish_undelivered_guidance(&r.node, &r.cancel, &mut held, &returned, false);
            return Err(anyhow!("the session closed"));
          }
          continue;
        }
        Some(g) = receive, if ready => g,
      };
      let thread = &r.thread;
      let state = Self::guidance_state(&self.core.lock(), &r.node, by_prompt);
      let permanent = if !extension && !by_prompt {
        Some("its CLI does not support mid-turn guidance")
      } else if *activity.borrow() == PromptActivity::Idle {
        Some("its CLI has already reported idle")
      } else if matches!(state, GuidanceState::Stopping) {
        Some("the round is stopping")
      } else {
        None
      };
      if let Some(reason) = permanent {
        self.fail_guidance(
          &r.node,
          &r.cancel,
          guidance,
          anyhow!("Thread {thread} is still working, but {reason}. Wait with an empty prompt, then follow up."),
          reason,
        );
        continue;
      }
      let hold = match state {
        GuidanceState::Hold(h) => Some(h),
        GuidanceState::Ready if wait_update_after.is_some() => Some(TransientHold::Card),
        _ => None,
      };
      if let Some(hold) = hold {
        if guidance.received.is_some() {
          self.enqueue_guidance(&r.node, &mut held, guidance, hold);
        } else {
          self.requeue_guidance_front(&r.node, &mut held, guidance, hold);
        }
        continue;
      }
      let blocks = [json!({ "type": "text", "text": guidance.text })];
      if by_prompt {
        let mut params = json!({ "sessionId": sid, "prompt": blocks });
        self.with_client_settings(&mut params, &r.persona.agent);
        let mut next = Box::pin(send(params));
        tokio::select! {
          biased;
          // A card may have opened on the wire already: hold a bounced steer until the child emits its next update.
          answer = &mut next => match answer {
            Err(e) if antigravity::steer_bounced(&e.message) => {
              let seq = self.requeue_guidance_front(&r.node, &mut held, guidance, TransientHold::Card);
              wait_update_after = Some(seq);
            }
            Err(e) => {
              let msg = e.to_string();
              self.fail_guidance(&r.node, &r.cancel, guidance, e.into(), &msg);
            }
            Ok((answer, _handoff)) => {
              self.record_guidance(&r.node, guidance);
              add_wire_usage(&mut earlier, &answer);
            }
          },
          answer = &mut current => {
            let (answer, _handoff) = match answer {
              Ok(v) => v,
              Err(e) => {
                if guidance.received.is_none() || !held.is_empty() {
                  self.note_undelivered_guidance(&r.node, &r.cancel, "the round failed before it could be sent");
                }
                return Err(e.into());
              }
            };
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
                if activity.changed().await.is_err() {
                  self.finish_undelivered_guidance(&r.node, &r.cancel, &mut held, &returned, false);
                  return Err(anyhow!("the child exited during its steered turn"));
                }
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
            self.fail_guidance(
              &r.node,
              &r.cancel,
              guidance,
              anyhow!("The child is no longer taking guidance. Follow up on thread {thread} after this round."),
              "the child stopped taking guidance before it could be sent",
            );
          }
          None => {
            self.fail_guidance(
              &r.node,
              &r.cancel,
              guidance,
              anyhow!("The child returned an unknown steering outcome: {answer}"),
              "the child returned an unknown steering outcome",
            );
          }
        },
        Err(e) => {
          let msg = e.to_string();
          self.fail_guidance(&r.node, &r.cancel, guidance, e.into(), &msg);
        }
      }
    }
  }
}
