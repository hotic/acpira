//! The follow-up queue: prompts parked behind the running turn, send-now, steering into the running turn, in-place edits

use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde_json::Value;
use tokio::sync::oneshot;

use acpira_shared::transcript::*;

use crate::acp::session::attachments::{PreparedPrompt, prepare_prompt, restore_drafts};
use crate::acp::session::compaction::CompactionCompletion;
use crate::acp::session::prompt::{Origin, Staged};
use crate::acp::session::{AcpSession, Core};
use crate::acp::transcript::normalize::{apply_goal, mark_responded, push_steer, reopen_idle};
use crate::acp::transport::process::AgentProcess;
use crate::acp::transport::rpc::{Handoff, RpcError};
use crate::acp::vendors::{antigravity, claude_autonomous, steering};
use crate::i18n::{t, tp};
use crate::util::random_uuid;

#[derive(Clone)]
pub(crate) struct QueuedEntry {
  pub id: String,
  pub text: String,
  pub prepared: PreparedPrompt,
  /// Each enqueue bumps the session revision. A refused concurrent prompt keeps its place
  /// even if other entries were removed or the peer answered them out of order.
  pub queued_rev: i64,
}

/// A `session/prompt` answer read in order: the reader handles nothing after it until the Handoff is dropped
pub(crate) type PromptAnswer = Result<(Value, Handoff), RpcError>;

/// How a steer sent as a prompt of its own ended up (`steer_by_prompt`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptSteerEnd {
  /// The running prompt answered: the steer joined the turn
  Landed,
  /// Its prompt failed before that: nothing joined the turn
  Refused,
  /// Its prompt bounced off a card the running prompt waits on: it is held until the card is answered
  Held,
  /// The turn was settled some other way first: the entry goes out as the next prompt
  Missed,
}

/// A steer out as a `session/prompt` of its own (`Vendor::steers_by_prompt`), until the running prompt answers
pub(crate) struct PromptSteer {
  pub id: String,
  /// Its prompt's answer, which the turn waits for once the steer has landed (`send_agy_prompt`)
  pub answer: oneshot::Receiver<PromptAnswer>,
  /// Wakes `steer_entry`, which holds the entry claimed until then
  pub end: oneshot::Sender<PromptSteerEnd>,
}

impl PromptSteer {
  pub(crate) fn finish(self, end: PromptSteerEnd) -> oneshot::Receiver<PromptAnswer> {
    let _ = self.end.send(end);
    self.answer
  }
}

/// Prompts parked behind the running turn, and the entry a send-now or a steer has claimed
#[derive(Default)]
pub(crate) struct PromptQueue {
  pub entries: Vec<QueuedEntry>,
  pub sending_id: Option<String>,
  /// The queued entry whose `_session/steering` request is on the wire; the queue holds its flush until the answer
  pub steering_id: Option<String>,
  /// Entries asked to steer while something held steers back: a compaction (a steer then aborts it on claude-agent-acp),
  /// or a card waiting for an answer on an agent that refuses a prompt meanwhile (`card_holds_steer`). They steer in once
  /// nothing holds them (`steer_held`), or go out as ordinary follow-ups when the turn ends first
  pub held_steers: Vec<String>,
  /// The running turn's injected steers with their staged payloads, so a stop can queue the unanswered ones again
  /// (`requeue_unanswered_steers`); the turn's settle clears them
  pub steered: Vec<QueuedEntry>,
  /// A composer steer's entry while its steer is decided (`steer_prompt`): left out of the queue rows, so a steer that
  /// lands never flashes up as a queued follow-up first. It shows as one only when it stays in the queue
  pub hidden_id: Option<String>,
  /// The steer whose own `session/prompt` is out while the running prompt has not answered yet (`steer_by_prompt`)
  pub prompt_steer: Option<PromptSteer>,
}

impl PromptQueue {
  /// Keep the recovery record of a pre-compaction queue entry in step with edits and removal.
  fn sync_pending(&self, pending: &mut Option<Turn>, id: &str) {
    let Some(Turn::User(user)) = pending else { return };
    if user.id.as_deref() != Some(id) { return; }
    if let Some(entry) = self.entries.iter().find(|q| q.id == id) {
      user.text.clone_from(&entry.text);
      user.attachments = (!entry.prepared.attachments.is_empty()).then(|| entry.prepared.attachments.clone());
    } else {
      *pending = None;
    }
  }

  /// The entry is on its way out (send-now or steer) and can no longer be edited or removed
  pub(crate) fn in_flight(&self, id: &str) -> bool {
    self.sending_id.as_deref() == Some(id) || self.steering_id.as_deref() == Some(id)
  }

  /// Some entry is on its way out: a second send-now or steer waits
  pub(crate) fn claimed(&self) -> bool {
    self.sending_id.is_some() || self.steering_id.is_some()
  }
}

/// What the peer reports about its own turns (Codex `threadStatus`); starts over with every process
#[derive(Default)]
pub(crate) struct PeerTurn {
  /// Open only while the original Factory prompt is on the wire. Each submitted steer holds its own
  /// sender until its reply, so the turn can drain the entire batch before flushing a follow-up.
  pub droid_steers: Option<tokio::sync::mpsc::UnboundedSender<super::prompt::droid::SteerReply>>,
  /// The peer brackets its turns, so a turn it starts on its own has an observable end
  pub status_seen: bool,
  /// The running turn's peer already reported its thread idle: the prompt response is on its way and a steer would miss
  pub idle: bool,
  /// A steer landed after the turn it aimed at had ended and the peer started a turn of its own (Codex `startedNewTurn`):
  /// the session stays running until the peer's thread reports idle
  pub detached: bool,
  /// Steer block id that started a detached peer turn while the previous prompt had not yet settled locally:
  /// `reopen_for_detached` uses it to locate and mark the closing prose ahead of the steer instead of the new tail
  pub detached_steer: Option<String>,
  /// The detached turn is one the peer started with nothing on the wire (a Claude autonomous cycle,
  /// `vendors::claude_autonomous`): its result's `usage_update` ends it, and a stop settles it locally since no prompt
  /// response will
  pub autonomous: bool,
  /// A stopped autonomous cycle has not sent its result yet: what the adapter still flushes of it must not reopen the
  /// turn. Its result (`claude_autonomous::cycle_ended`) or a new prompt clears this latch; a cycle that ended on its own
  /// sets nothing, so a second background task's cycle opens like the first
  pub autonomous_blocked: bool,
}

impl AcpSession {
  async fn stage(&self, text: &str, drafts: &[Draft]) -> PreparedPrompt {
    let caps = self.caps(&self.core.lock());
    let files = self.file_reader(Some(drafts)).await;
    let prepared = prepare_prompt(&self.id, text, drafts, &self.deps.blobs, &files, Some(caps)).await;
    for p in &prepared.problems {
      self.log(p);
      self.notify(p);
    }
    PreparedPrompt { problems: vec![], ..prepared }
  }

  /// Only /compact is on the wire: keep the typed prompt addressable by the normal queue actions. The record
  /// keeps its recovery copy; hooks and fork history are applied once, to the text that actually goes out.
  pub(super) async fn queue_for_compaction(self: &Arc<Self>, text: String, drafts: &[Draft], staged: Option<Staged>) -> Option<(String, Staged)> {
    let stop = self.core.lock().phase.staging_stop.clone();
    let stopped = stop.notified();
    tokio::pin!(stopped);
    stopped.as_mut().enable();
    let edited = staged.as_ref().is_some_and(|s| s.edited);
    if self.core.lock().phase.staging_aborted { self.stop_staging(drafts).await; return None; }
    let prepared = tokio::select! {
      biased;
      () = &mut stopped => { self.stop_staging(drafts).await; return None },
      p = async { match staged { Some(s) => s.prepared, None => self.stage(&text, drafts).await } } => p,
    };
    let id = {
      let mut c = self.core.lock();
      if c.phase.staging_aborted || c.status != SessionStatus::Ready {
        drop(c);
        self.finish_staging(Some(prepared.attachments));
        return None;
      }
      let mut user = match c.phase.staging_prompt.take() { Some(Turn::User(u)) => u, _ => UserTurn::default() };
      let id = user.id.get_or_insert_with(random_uuid).clone();
      user.text.clone_from(&text);
      user.attachments = (!prepared.attachments.is_empty()).then(|| prepared.attachments.clone());
      user.settings = Some(acpira_shared::turn_settings::capture_turn_settings(&c.state.controls));
      let queued_rev = c.rev;
      c.queue.entries.insert(0, QueuedEntry { id: id.clone(), text, prepared, queued_rev });
      c.pending_prompt = Some(Turn::User(user));
      c.phase.discard_staged();
      self.log_usage_threshold(&c, "auto /compact before prompt");
      self.bump(&mut c);
      id
    };
    self.compact(true).await.ok();
    {
      let mut c = self.core.lock();
      if c.pending_prompt.as_ref().and_then(Turn::as_user).and_then(|u| u.id.as_ref()) == Some(&id) {
        let pending = c.pending_prompt.take();
        if c.status != SessionStatus::Ready {
          c.queue.entries.retain(|q| q.id != id);
          c.state.turns.extend(pending);
          self.touch(&mut c);
          return None;
        }
        if c.queue.entries.first().is_some_and(|q| q.id == id) {
          let entry = c.queue.entries.remove(0);
          c.queue.sending_id = None;
          c.phase.running = true;
          c.phase.staging = true;
          c.phase.staging_aborted = false;
          c.phase.staging_prompt = pending;
          self.bump(&mut c);
          return Some((entry.text, Staged { id: Some(id), prepared: entry.prepared, edited, from_edit: false }));
        }
      }
    }
    // Removed or another row was moved ahead of it: FIFO owns the next send.
    self.flush_queue();
    None
  }

  /// The prompt a failed ultracode rebuild left without a native session (`rebuild_before_prompt`): its claim is undone
  /// and a user's prompt waits at the head of the queue, which flushes once Retry has the session Ready again
  pub(crate) async fn park_after_failed_rebuild(&self, text: String, drafts: Vec<Draft>, origin: Origin, staged: Option<Staged>) {
    let parked = match (origin, staged) {
      (Origin::User, Some(s)) => Some((s.id, s.prepared)),
      (Origin::User, None) => Some((None, self.stage(&text, &drafts).await)),
      _ => None,
    };
    let mut c = self.core.lock();
    c.phase.discard_staged();
    if let Some((id, prepared)) = parked.filter(|(_, p)| !p.blocks.is_empty()) {
      let queued_rev = c.rev;
      c.queue.entries.insert(0, QueuedEntry { id: id.unwrap_or_else(random_uuid), text, prepared, queued_rev });
    }
    self.touch(&mut c);
  }

  /// Queue a prompt behind the running turn (or while starting); staged now so the row can show attachments.
  /// Returns the new entry's id, or None when nothing was queued
  pub(crate) async fn enqueue(self: &Arc<Self>, text: String, drafts: Vec<Draft>, staged: Option<PreparedPrompt>) -> Option<String> {
    self.enqueue_as(None, text, drafts, staged, false).await
  }

  /// Like `enqueue`, but preserves `explicit_id` (when non-empty) and skips adding a duplicate if that prompt id is
  /// already queued, in flight, or committed in `state.turns`.
  pub(crate) async fn enqueue_with_id(
    self: &Arc<Self>,
    explicit_id: Option<String>,
    text: String,
    drafts: Vec<Draft>,
    staged: Option<PreparedPrompt>,
  ) -> Option<String> {
    self.enqueue_as(explicit_id, text, drafts, staged, false).await
  }

  /// True once every id in `ids` has reached `state.turns` (as a `UserTurn` or injected `SteerBlock`).
  pub(crate) fn committed_prompt_ids(&self, ids: &std::collections::HashSet<String>) -> bool {
    if ids.is_empty() {
      return true;
    }
    let c = self.core.lock();
    ids.iter().all(|qid| {
      c.state.turns.iter().rev().any(|t| match t {
        Turn::User(u) => u.id.as_deref() == Some(qid.as_str()),
        Turn::Agent(a) => a.blocks.iter().any(|b| matches!(b, AgentBlock::Steer(st) if &st.id == qid)),
      })
    })
  }

  /// hidden: the entry stays out of the published rows (`PromptQueue::hidden_id`), set under the same lock as the push so
  /// no view carries it as a plain queued row
  async fn enqueue_as(
    self: &Arc<Self>,
    explicit_id: Option<String>,
    text: String,
    drafts: Vec<Draft>,
    staged: Option<PreparedPrompt>,
    hidden: bool,
  ) -> Option<String> {
    let explicit_id = explicit_id.filter(|s| !s.is_empty());
    let prepared = match staged {
      Some(p) => p,
      None => self.stage(&text, &drafts).await,
    };
    let id = explicit_id.clone().unwrap_or_else(random_uuid);
    let flush = {
      let mut c = self.core.lock();
      if prepared.blocks.is_empty() || !matches!(c.status, SessionStatus::Ready | SessionStatus::Starting) {
        return None;
      }
      if let Some(ref eid) = explicit_id
        && (c.queue.entries.iter().any(|e| &e.id == eid)
          || c.pending_prompt.as_ref().is_some_and(|t| matches!(t, Turn::User(u) if u.id.as_deref() == Some(eid.as_str())))
          || c.state.turns.iter().rev().any(|t| match t {
            Turn::User(u) => u.id.as_deref() == Some(eid.as_str()),
            Turn::Agent(a) => a.blocks.iter().any(|b| matches!(b, AgentBlock::Steer(st) if &st.id == eid)),
          }))
      {
        return Some(eid.clone());
      }
      let queued_rev = c.rev;
      c.queue.entries.push(QueuedEntry { id: id.clone(), text, prepared, queued_rev });
      if hidden {
        c.queue.hidden_id = Some(id.clone());
      }
      self.bump(&mut c);
      !(c.phase.running || c.pending_prompt.is_some() || c.hooks.gating)
    };
    if flush {
      self.flush_queue();
    }
    Some(id)
  }

  /// Keep the origin on both the queued fallback and the accepted steer. Only the reply selected by
  /// the user is shared, never the side thread's history, tools, permissions, or draft.
  pub(crate) async fn accept_side_result(self: &Arc<Self>, source: &str, index: usize, started: i64, body: String) -> Result<()> {
    let prefix = format!("side:{source}:{index}:{started}:");
    let id = format!("{prefix}{}", random_uuid());
    let text = format!("<side_chat_result>\n{body}\n</side_chat_result>");
    let prepared = PreparedPrompt {
      blocks: vec![serde_json::json!({"type":"text","text":text})],
      attachments: vec![],
      problems: vec![],
    };
    let running = {
      let mut c = self.core.lock();
      if !matches!(c.status, SessionStatus::Ready | SessionStatus::Starting) || self.handing_off.load(std::sync::atomic::Ordering::Acquire) {
        return Err(anyhow!(t("host.sessionBusyElsewhere")));
      }
      if c.queue.entries.iter().any(|q| q.id.starts_with(&prefix)) || c.state.turns.iter().rev().any(|turn| match turn {
        Turn::User(u) => u.id.as_deref().is_some_and(|i| i.starts_with(&prefix)) && u.text == text,
        Turn::Agent(a) => a.blocks.iter().any(|b| matches!(b, AgentBlock::Steer(s) if s.id.starts_with(&prefix) && s.text == text)),
      }) {
        return Ok(());
      }
      let queued_rev = c.rev;
      c.queue.entries.push(QueuedEntry { id: id.clone(), text, prepared, queued_rev });
      self.bump(&mut c);
      c.phase.running
    };
    if running {
      self.steer_entry(&id, false).await?;
    }
    self.flush_queue();
    Ok(())
  }

  /// A prompt sent from the composer with steering on: while a turn runs it joins that turn over `_session/steering`
  /// right away. It goes through the queue so a steer that cannot land (no support, the turn ending, another steer on
  /// the wire, the peer refusing) leaves it there as an ordinary follow-up; it never cancels the running turn.
  /// Without a running turn it is the ordinary prompt
  pub async fn steer_prompt(self: &Arc<Self>, text: String, drafts: Vec<Draft>) -> Result<()> {
    let running = {
      let c = self.core.lock();
      c.status == SessionStatus::Ready && c.phase.running
    };
    if !running {
      self.prompt(text, drafts, false, None, None).await;
      return Ok(());
    }
    let Some(id) = self.enqueue_as(None, text, drafts, None, true).await else { return Ok(()) };
    let res = self.steer_entry(&id, false).await;
    // Decided: injected or sent it is gone, otherwise it waits in the queue as an ordinary follow-up and shows as one
    let mut c = self.core.lock();
    if c.queue.hidden_id.as_deref() == Some(id.as_str()) {
      c.queue.hidden_id = None;
      if c.queue.entries.iter().any(|q| q.id == id) {
        self.touch(&mut c);
      }
    }
    res
  }

  /// Send the first queued prompt, if any; nobody awaits it
  pub(crate) fn flush_queue(self: &Arc<Self>) -> bool {
    let next = {
      let mut c = self.core.lock();
      if c.status != SessionStatus::Ready
        || self.handing_off.load(std::sync::atomic::Ordering::Acquire)
        || c.phase.running
        || c.phase.edit_waiting
        || c.switching
        || c.hooks.gating
        || c.picks.adopt_pending
        || !c.picks.values.is_empty()
        || c.ultracode.rebuilding
        || c.pending_prompt.is_some()
        || c.queue.steering_id.is_some()
        || c.peer.detached
        || c.late.capture.is_some()
      {
        return false;
      }
      // An updated adapter waited for this pause (`adapter_updated`); `start` flushes again on the new process. A queued
      // prompt of the user's does not go to a process on a stale sign-in, background work or not
      let reopen = if c.queue.entries.is_empty() { AcpSession::reserve_reopen(&mut c) } else { AcpSession::reserve_prompt_reopen(&mut c) };
      if reopen {
        drop(c);
        self.spawn_reopen();
        return true;
      }
      // Nothing of the user's waits: results owed to the root by summoned agents may go now, else an active goal's next
      // turn
      if c.queue.entries.is_empty() {
        drop(c);
        if self.relay_wake() || self.goal_wake() {
          return true;
        }
        // The root settled with nothing to start: a child's question it was told of and left, or cannot be told of,
        // goes to the user
        self.relay_escalate(true);
        return false;
      }
      c.queue.sending_id = None;
      c.queue.entries.remove(0)
    };
    let me = self.clone();
    crate::util::run_prefix(me.prompt(next.text, vec![], false, Some(Staged { prepared: next.prepared, edited: false, id: Some(next.id), from_edit: false }), None));
    true
  }

  pub fn dequeue(&self, id: &str) {
    let mut c = self.core.lock();
    if c.queue.in_flight(id) {
      return;
    }
    let before = c.queue.entries.len();
    c.queue.entries.retain(|q| q.id != id);
    if c.queue.entries.len() != before {
      let Core { queue, pending_prompt, .. } = &mut *c;
      queue.sync_pending(pending_prompt, id);
      self.touch(&mut c);
    }
  }

  /// Reserve the selected entry before cancelling the active turn
  pub async fn send_queued(self: &Arc<Self>, id: &str) -> Result<()> {
    let running = {
      let mut c = self.core.lock();
      if c.queue.claimed() || c.status != SessionStatus::Ready {
        return Ok(());
      }
      let Some(i) = c.queue.entries.iter().position(|q| q.id == id) else { return Ok(()) };
      let entry = c.queue.entries.remove(i);
      c.queue.entries.insert(0, entry);
      c.queue.sending_id = Some(id.to_owned());
      self.touch(&mut c);
      c.phase.running
    };
    // cancel is only a notification; prompt completion owns the next flush, so prompts never overlap
    if running {
      self.cancel().await
    } else {
      self.flush_queue();
    }
    Ok(())
  }

  /// Inject the selected entry into the running turn over `_session/steering` instead of cancelling that turn. The entry
  /// stays queued (marked sending, its flush held) until the peer answers: `injected` moves it into the turn as a steer
  /// block, `promptRequired` (the turn ended meanwhile) puts it first in line for the normal flush, a failure leaves it
  /// where it was. Without a running turn or steering support this is the ordinary send-now; on an agent that steers, an
  /// entry that cannot join right now waits for the turn's end, as only Send now and Stop may cut a turn off
  pub async fn steer_queued(self: &Arc<Self>, id: &str) -> Result<()> {
    self.steer_entry(id, true).await
  }

  /// send_now: the queue row's button, which is send-now on a session without steering and says so when the entry has to
  /// wait; without it the entry just stays queued (a composer send)
  async fn steer_entry(self: &Arc<Self>, id: &str, send_now: bool) -> Result<()> {
    let is_side = id.starts_with("side:");
    let mut pre_expanded: Option<(String, Vec<Value>, Vec<Value>)> = None;
    let claimed = loop {
      let expand_outside_lock = {
        let mut c = self.core.lock();
        if c.queue.claimed() || c.status != SessionStatus::Ready {
          return Ok(());
        }
        // A compaction under way: a steer would abort it (claude-agent-acp fails it `aborted` and starts over), and the
        // send-now fallback would cancel it. A card waiting for an answer on an agent that refuses a prompt meanwhile: the
        // steer would bounce. Either way the entry waits in the queue and steers in once nothing holds it
        let compacting = c.compaction.completion.as_ref().is_some_and(CompactionCompletion::running);
        if c.phase.running && (compacting || self.card_holds_steer(&c)) {
          self.hold_steer(&mut c, id, if compacting { "compaction under way" } else { "a card waits for an answer" });
          return Ok(());
        }
        // A run the agent started on its own is no turn to steer (`_session/steering` would answer `promptRequired`); a
        // `session/prompt` joins it all the same, like a message typed into the CLI meanwhile, and settles with it. The
        // run hands the session over and the entry goes out first in line, without a cancel; where a prompt does not join
        // (`prompt_joins_run`) the entry stays queued
        let takes_prompt = c.phase.running && self.prompt_joins_run(&c) && !c.phase.staging && c.pending_prompt.is_none() && !c.switching;
        if takes_prompt && let Some(i) = c.queue.entries.iter().position(|q| q.id == id) {
          let entry = c.queue.entries.remove(i);
          c.queue.entries.insert(0, entry);
          self.hand_over_run(&mut c);
          drop(c);
          if !self.flush_queue() {
            self.core.lock().phase.joins_run = false;
          }
          return Ok(());
        }
        // Staging, a pre-send compaction or an account switch own the wire: the steer would land in the wrong request
        // A peer that already reported its thread idle has finished the turn: the steer would start a turn of its own
        let steerable = c.phase.running
          && !c.phase.staging
          && c.pending_prompt.is_none()
          && !c.switching
          && !c.peer.idle
          && !c.peer.detached
          && self.can_steer_of(&c);
        let entry = c.queue.entries.iter().find(|q| q.id == id);
        // A plugin's command is expanded on its way to the agent (`plugin_command`), so it waits for the turn to end
        // rather than being steered in as the literal `/name`
        let steerable = steerable && entry.is_none_or(|e| !self.runs_plugin_command(&c.state.commands, &e.text));
        // So is a host skill's `/name` in a stand-in session (`local_run::skills`)
        let steerable = steerable
          && entry.is_none_or(|e| !crate::acp::local_run::skills::leads_with(&e.text, &c.host_skills, |n| c.state.commands.iter().any(|x| x.name == n)));
        // A native Droid compaction needs an idle session. Do not send its spelling to the running model.
        let steerable = steerable && entry.is_none_or(|e| !super::compaction::is_compact_command(&e.text) || Self::droid_compact_launch(&c).is_none());
        let steerable = steerable && entry.is_none_or(|e| self.vendor.steer_takes(&e.prepared.blocks));
        match entry {
          None => return Ok(()),
          Some(_) if !steerable && !send_now => return Ok(()),
          Some(_) if !steerable && c.phase.running && self.steers(&c) => {
            drop(c);
            self.notify(&t("queue.title"));
            return Ok(());
          }
          Some(_) if !steerable => break None,
          Some(entry) => {
            if let Some(proc) = c.proc.as_ref().filter(|p| self.vendor.batches_prompts(&p.init)).cloned() {
              let stale = pre_expanded.as_ref().is_none_or(|(t, orig, _)| t != &entry.text || orig != &entry.prepared.blocks);
              if !is_side && self.may_expand_steer_skills(&entry.text) && stale {
                // Expand skills outside `core` lock so `send_droid_steer`'s synchronous `run_prefix` never re-enters it.
                Some((entry.text.clone(), entry.prepared.blocks.clone()))
              } else {
                let expanded = pre_expanded
                  .take()
                  .filter(|(t, orig, _)| t == &entry.text && orig == &entry.prepared.blocks)
                  .map(|(_, _, b)| b);
                // An opening, stopped or finishing batch leaves the message available as a follow-up.
                self.send_droid_steer(&mut c, id, proc, expanded);
                return Ok(());
              }
            } else {
              let blocks = entry.prepared.blocks.clone();
              let steer_text = entry.text.clone();
              c.queue.steering_id = Some(id.to_owned());
              // Registered under the claim, so the running prompt's answer cannot slip past it unseen (`land_prompt_steer`)
              let by_prompt = c.proc.as_ref().is_some_and(|p| !steering::supported(&p.init) && self.vendor.steers_by_prompt(&p.init));
              let channels = by_prompt.then(|| {
                let (answer_tx, answer) = oneshot::channel();
                let (end, end_rx) = oneshot::channel();
                c.queue.prompt_steer = Some(PromptSteer { id: id.to_owned(), answer, end });
                (answer_tx, end_rx)
              });
              self.touch(&mut c);
              break Some((c.proc.clone(), c.acp_session_id.clone(), steer_text, blocks, channels));
            }
          }
        }
      };
      if let Some((steer_text, orig_blocks)) = expand_outside_lock {
        let mut expanded = orig_blocks.clone();
        self.apply_inline_skills_to_blocks(&steer_text, &mut expanded);
        pre_expanded = Some((steer_text, orig_blocks, expanded));
      }
    };
    let Some((proc, acp_id, steer_text, mut blocks, channels)) = claimed else { return self.send_queued(id).await };
    let (Some(proc), Some(acp_id)) = (proc, acp_id) else {
      self.core.lock().queue.prompt_steer = None;
      self.release_steer(id, false);
      return Ok(());
    };
    if !is_side {
      self.apply_inline_skills_to_blocks(&steer_text, &mut blocks);
    }
    if let Some((answer, end)) = channels {
      return self.steer_by_prompt(id, proc, &acp_id, blocks, answer, end).await;
    }
    match proc.request_ordered(steering::METHOD, steering::params(&acp_id, &blocks)).await {
      Ok((r, handoff)) => {
        let outcome = steering::outcome_of(&r);
        self.log(&format!("steer: {}", r.get("outcome").and_then(Value::as_str).unwrap_or("?")));
        match outcome {
          // startedNewTurn comes from a peer that ignored the opt-in (codex-acp once its turn had ended): the content went out
          // all the same, so it is recorded where it was sent rather than sent a second time, and its answer streams onto
          // the same agent turn. When the peer brackets its turns the session runs until that turn reports idle
          Some(outcome @ (steering::Outcome::Injected | steering::Outcome::StartedNewTurn)) => {
            let mut c = self.core.lock();
            c.queue.steering_id = None;
            // Reopen before pushing the steer block so `mark_reply_final` still sees the settled turn's closing prose;
            // if the old prompt is still settling locally (`phase.running`), remember the steer id so the deferred
            // `reopen_for_detached` in `settle_at` marks the prose ahead of this steer rather than the new tail
            let detached_steer = outcome == steering::Outcome::StartedNewTurn && c.peer.status_seen;
            if detached_steer {
              c.peer.detached = true;
              self.reopen_for_detached(&mut c);
            }
            if let Some(i) = c.queue.entries.iter().position(|q| q.id == id) {
              let entry = c.queue.entries.remove(i);
              let attachments = (!entry.prepared.attachments.is_empty()).then(|| entry.prepared.attachments.clone());
              if detached_steer && c.phase.running && c.peer.detached_steer.is_none() {
                c.peer.detached_steer = Some(entry.id.clone());
              }
              push_steer(&mut c.state, SteerBlock { id: entry.id.clone(), text: entry.text.clone(), attachments });
              // Kept for a stop the steer is still unanswered at; a new turn of the peer's own has nothing to come back to
              if outcome == steering::Outcome::Injected {
                c.queue.steered.push(entry);
              }
            }
            self.bump(&mut c);
            drop(handoff);
          }
          Some(steering::Outcome::PromptRequired) | None => {
            drop(handoff);
            self.release_steer(id, true);
          }
        }
      }
      Err(e) => {
        self.log(&format!("steer failed: {e}"));
        self.notify(&tp("queue.steerFailed", &[("error", &e.to_string())]));
        self.release_steer(id, false);
      }
    }
    Ok(())
  }

  /// The steer goes out as a `session/prompt` of its own, which answers the running prompt and owns the rest of the turn
  /// (`antigravity::steers_by_prompt`). The entry stays claimed until the running prompt answers, which lands it as the
  /// turn's steer block (`land_prompt_steer`); refused before that, it waits in the queue as before
  async fn steer_by_prompt(
    self: &Arc<Self>,
    id: &str,
    proc: Arc<AgentProcess>,
    acp_id: &str,
    blocks: Vec<Value>,
    answer: oneshot::Sender<PromptAnswer>,
    end: oneshot::Receiver<PromptSteerEnd>,
  ) -> Result<()> {
    let params = self.prompt_params(Some(acp_id), blocks);
    let me = self.clone();
    let sent = id.to_owned();
    tokio::spawn(async move {
      let r = proc.request_ordered("session/prompt", params).await;
      // Bounced off a card that opened meanwhile: held until it is answered, nothing failed
      let end = match &r {
        Err(e) if antigravity::steer_bounced(&e.message) => PromptSteerEnd::Held,
        _ => PromptSteerEnd::Refused,
      };
      if let Err(e) = &r
        && me.refuse_prompt_steer(&sent, end)
      {
        me.log(&format!("steer {}: {e}", if end == PromptSteerEnd::Held { "bounced" } else { "failed" }));
        if end == PromptSteerEnd::Refused {
          me.notify(&tp("queue.steerFailed", &[("error", &e.to_string())]));
        }
        return;
      }
      // Landed by now (or about to be): the turn waits for this answer. A turn that went without it drops it here
      let _ = answer.send(r);
    });
    match end.await {
      Ok(PromptSteerEnd::Landed) => self.log("steer: sent as a prompt"),
      Ok(PromptSteerEnd::Refused) => self.release_steer(id, false),
      Ok(PromptSteerEnd::Held) => {
        let mut c = self.core.lock();
        c.queue.steering_id = None;
        if c.phase.running {
          self.hold_steer(&mut c, id, "bounced off a card");
        }
        self.touch(&mut c);
        drop(c);
        self.flush_queue();
      }
      Ok(PromptSteerEnd::Missed) | Err(_) => self.release_steer(id, true),
    }
    Ok(())
  }

  /// The running prompt answered (`send_agy_prompt`) while a steer's own prompt was out: the steer joined the turn, which now
  /// waits for that prompt's answer. Without one the turn is over, and a steer from here on would start a turn of the
  /// agent's own, so none goes out until the next prompt
  pub(crate) fn land_prompt_steer(&self) -> Option<oneshot::Receiver<PromptAnswer>> {
    let mut c = self.core.lock();
    let Some(steer) = c.queue.prompt_steer.take() else {
      c.peer.idle = true;
      return None;
    };
    if c.queue.steering_id.as_deref() == Some(steer.id.as_str()) {
      c.queue.steering_id = None;
    }
    if let Some(i) = c.queue.entries.iter().position(|q| q.id == steer.id) {
      let entry = c.queue.entries.remove(i);
      let attachments = (!entry.prepared.attachments.is_empty()).then(|| entry.prepared.attachments.clone());
      let steer_text = entry.text.clone();
      push_steer(&mut c.state, SteerBlock { id: entry.id, text: entry.text, attachments });
      if self.synthesizes_goal(&c)
        && let Some(objective) = antigravity::goal_objective(&steer_text)
      {
        c.goal_clearing = false;
        apply_goal(&mut c.state, Some(antigravity::active_goal(objective, crate::util::now_ms())), true);
      }
    }
    self.bump(&mut c);
    Some(steer.finish(PromptSteerEnd::Landed))
  }

  /// The steer's own prompt failed while the running one had not answered: true when it was still waiting to land
  pub(crate) fn refuse_prompt_steer(&self, id: &str, end: PromptSteerEnd) -> bool {
    let mut c = self.core.lock();
    if !c.queue.prompt_steer.as_ref().is_some_and(|s| s.id == id) {
      return false;
    }
    if let Some(s) = c.queue.prompt_steer.take() {
      s.finish(end);
    }
    true
  }

  /// agy refuses a prompt while the running one waits on a permission or question card (`antigravity::steer_bounced`):
  /// a steer holds back while one of the session's own cards is open. A summoned child's card is its own session's
  pub(crate) fn card_holds_steer(&self, c: &Core) -> bool {
    let own = |node: &Option<String>| node.as_deref().is_none_or(|id| c.tree.relay_thread_of(id).is_none());
    c.proc.as_ref().is_some_and(|p| self.vendor.steers_by_prompt(&p.init))
      && (c.perms.pending.iter().any(|p| own(&p.node_id)) || c.questions.pending.iter().any(|q| own(&q.node_id)))
  }

  fn hold_steer(&self, c: &mut Core, id: &str, why: &str) {
    if c.queue.entries.iter().any(|q| q.id == id) && !c.queue.held_steers.iter().any(|x| x == id) {
      self.log(&format!("steer held: {why}"));
      c.queue.held_steers.push(id.to_owned());
    }
  }

  /// What held steers back is over and the turn runs on: they steer in, in the order they were asked for. One that cannot
  /// land now is held again or stays queued as an ordinary follow-up
  pub(crate) async fn steer_held(self: &Arc<Self>) {
    let ids = std::mem::take(&mut self.core.lock().queue.held_steers);
    for id in ids {
      if let Err(e) = self.steer_entry(&id, false).await {
        self.log(&format!("held steer failed: {e}"));
      }
    }
  }

  /// A detached peer turn shows as the agent turn it continues, running again, once the prompt that turn belonged to has
  /// settled (until then that prompt still owns the running state and settles it itself)
  pub(crate) fn reopen_for_detached(&self, c: &mut Core) {
    if c.phase.running {
      return;
    }
    c.phase.running = true;
    reopen_idle(&mut c.state);
    let steer_id = c.peer.detached_steer.take();
    if let Some(Turn::Agent(t)) = c.state.turns.last_mut() {
      let ended_at = t.ended_at.take();
      t.stop = None;
      let before = steer_id
        .as_deref()
        .and_then(|id| t.blocks.iter().rposition(|b| matches!(b, AgentBlock::Steer(s) if s.id == id)));
      mark_reply_final(t, before, ended_at);
    }
    if steer_id.is_some() {
      mark_responded(&mut c.state);
    }
  }

  /// The detached peer turn reported its thread idle (or, for an autonomous cycle, its result or a stop): settle it like a
  /// prompt response, hand a finished one to the workspace gate and let the queue move. One that ended on a failure the
  /// CLI sends as text fails like a prompt, and on an expired sign-in reconnects and continues (`reauth_after_expiry`)
  pub(crate) fn end_detached(self: &Arc<Self>, c: &mut Core, stop: TurnStop) {
    self.end_detached_at(c, stop, None, true);
  }

  /// Like [`Self::end_detached`], settling at a caller-supplied wall-clock timestamp (e.g. a late reply's last update).
  /// `auto_compact` is false when a late reply closed on a mid-step timeout rather than a finished reply
  pub(crate) fn end_detached_at(self: &Arc<Self>, c: &mut Core, mut stop: TurnStop, at: Option<i64>, auto_compact: bool) {
    c.peer.detached = false;
    c.peer.detached_steer = None;
    c.late.open = false;
    c.late.stirred = None;
    c.late.stirred_at = None;
    let autonomous = std::mem::take(&mut c.peer.autonomous);
    if autonomous && stop == TurnStop::Cancelled {
      c.peer.autonomous_blocked = true;
    }
    if c.phase.running {
      let error = if stop == TurnStop::EndTurn { self.detached_error(c) } else { None };
      if error.is_some() {
        stop = TurnStop::Cancelled;
      }
      self.settle_at(c, stop, error, at);
    }
    self.log(if autonomous { "autonomous cycle ended" } else { "detached turn ended (thread idle)" });
    // The reconnect hands off the turn just settled, the transcript's last
    let reauth = std::mem::take(&mut c.reauth_due)
      .then(|| {
        let idx = c.state.turns.len().checked_sub(1)?;
        Some((idx, c.state.turns.get(idx)?.as_agent()?.started_at?))
      })
      .flatten();
    let me = self.clone();
    tokio::spawn(async move { me.hooks_after_detached(stop, auto_compact) });
    if let Some((idx, started_at)) = reauth {
      tokio::spawn(self.clone().reauth_after_expiry(idx, started_at));
    }
  }

  /// A user prompt takes the session from a run the agent started on its own (`steer_entry`): the run's turn ends here and
  /// what the CLI still streams of it lands on the prompt's turn. It is not gated on its own: its snapshot stays open, so
  /// the prompt's turn is gated over both. A command still running keeps its row (`park_background_commands`)
  fn hand_over_run(&self, c: &mut Core) {
    c.peer.detached = false;
    c.peer.detached_steer = None;
    c.peer.autonomous = false;
    if c.hooks.before.is_none() {
      c.hooks.before = c.hooks.settled.take();
    }
    self.settle(c, TurnStop::EndTurn, None);
    c.phase.joins_run = true;
    self.log("the agent's own run handed over to a prompt");
  }

  /// Turn content with nothing on the wire from a peer that runs cycles of its own (Claude's task-notification
  /// followups): the session shows the last agent turn running again until the cycle's result arrives
  pub(crate) fn open_autonomous(&self, c: &mut Core, kind: &str) {
    if !self.vendor.autonomous_cycles()
      || c.replaying
      || c.phase.running
      || c.peer.detached
      || c.peer.autonomous_blocked
      || c.status != SessionStatus::Ready
      || !claude_autonomous::CYCLE_START_KINDS.contains(&kind)
      || !matches!(c.state.turns.last(), Some(Turn::Agent(_)))
    {
      return;
    }
    c.peer.detached = true;
    c.peer.autonomous = true;
    // At or past a pending wakeup's time, this cycle is the wakeup firing
    if c.wake.fired(crate::util::now_ms()) {
      self.log("scheduled wakeup fired");
    }
    self.reopen_for_detached(c);
    self.log(&format!("autonomous cycle started ({kind})"));
  }

  /// Codex goes on with an active goal on its own once the thread is idle (an automatic goal continuation, no
  /// `session/prompt`): a thread turning active while no prompt owns one — idle, or past the running prompt's own idle —
  /// is that turn, run detached like a steer's new turn until its thread reports idle. Read off codex 0.159.3's strings
  /// ("continue active goal for idle thread"); seen on the wire with codex-acp 1.13.0 / 2.2.2 (2026-10-18)
  pub(crate) fn open_goal_continuation(&self, c: &mut Core) {
    if c.replaying
      || c.peer.detached
      || c.status != SessionStatus::Ready
      || (c.phase.running && !c.peer.idle)
      || !c.state.goal.as_ref().is_some_and(|g| g.status == GoalStatus::Active)
      || !matches!(c.state.turns.last(), Some(Turn::Agent(_)))
    {
      return;
    }
    c.peer.detached = true;
    c.proc_turn_seen = true;
    // A prompt still waiting on its response reopens the turn when it settles (`settle`)
    self.reopen_for_detached(c);
    self.log("goal continuation started");
  }

  /// The user's stop, on a peer that drops the steers it has not picked up yet (claude-agent-acp from 0.86.0): the steers
  /// nothing has answered yet, the run of steer blocks that ends the running turn, leave it and go back to the head of the
  /// queue in send order (behind an entry a send-now has claimed), so the cancel's settle sends the first as an ordinary
  /// prompt and the rest follow. That is Claude Code's own stop: the work ends and the next message the user sent is taken
  /// up, another stop moves on to the one after it (reported 2026-10-15: the steers were lost, or on 0.83.0 the stop hung)
  pub(crate) fn requeue_unanswered_steers(&self, c: &mut Core) {
    let drops = c.proc.as_ref().is_some_and(|p| steering::cancel_drops_unanswered(&p.init));
    if !self.vendor.requeues_steers_on_cancel() || !drops || c.queue.steered.is_empty() {
      return;
    }
    let Core { state, queue, .. } = c;
    let Some(Turn::Agent(turn)) = state.turns.last_mut() else { return };
    let mut ids: Vec<String> = turn
      .blocks
      .iter()
      .rev()
      .map_while(|b| match b {
        AgentBlock::Steer(s) if queue.steered.iter().any(|q| q.id == s.id) => Some(s.id.clone()),
        _ => None,
      })
      .collect();
    if ids.is_empty() {
      return;
    }
    ids.reverse();
    turn.blocks.truncate(turn.blocks.len() - ids.len());
    let mut at = usize::from(queue.sending_id.is_some() && queue.entries.first().map(|q| &q.id) == queue.sending_id.as_ref());
    for id in &ids {
      if let Some(i) = queue.steered.iter().position(|q| &q.id == id) {
        queue.entries.insert(at, queue.steered.remove(i));
        at += 1;
      }
    }
    self.log(&format!("stop: {} unanswered steer(s) queued again", ids.len()));
    self.touch(c);
  }

  /// The steer did not join the turn: the entry is queued again, first in line when the turn it missed has already ended
  fn release_steer(self: &Arc<Self>, id: &str, first: bool) {
    {
      let mut c = self.core.lock();
      c.queue.steering_id = None;
      if first && let Some(i) = c.queue.entries.iter().position(|q| q.id == id) {
        let entry = c.queue.entries.remove(i);
        c.queue.entries.insert(0, entry);
      }
      self.touch(&mut c);
    }
    self.flush_queue();
  }

  /// Replace a queued prompt in place: kept attachments come back from their blobs, new drafts are staged alongside
  pub async fn edit_queued(self: &Arc<Self>, id: &str, text: String, retained: Vec<i64>, drafts: Vec<Draft>) -> Result<()> {
    let kept = {
      let c = self.core.lock();
      if c.queue.in_flight(id) {
        return Ok(());
      }
      let entry = c.queue.entries.iter().find(|q| q.id == id).ok_or_else(|| anyhow!(t("queue.gone")))?;
      retained.iter().filter_map(|i| usize::try_from(*i).ok().and_then(|i| entry.prepared.attachments.get(i)).cloned()).collect::<Vec<_>>()
    };
    let mut all = restore_drafts(&self.id, &kept, &self.deps.blobs).await?;
    all.extend(drafts);
    let prepared = self.stage(&text, &all).await;
    let mut c = self.core.lock();
    if c.queue.in_flight(id) {
      return Err(anyhow!(t("queue.gone")));
    }
    let Some(i) = c.queue.entries.iter().position(|q| q.id == id) else { return Err(anyhow!(t("queue.gone"))) };
    let has_content = prepared.blocks.iter().any(|b| {
      b.get("type").and_then(Value::as_str) != Some("text") || b.get("text").and_then(Value::as_str).is_some_and(|x| !x.trim().is_empty())
    });
    if !has_content {
      c.queue.entries.remove(i);
    } else {
      c.queue.entries[i].text = text;
      c.queue.entries[i].prepared = prepared;
    }
    let Core { queue, pending_prompt, .. } = &mut *c;
    queue.sync_pending(pending_prompt, id);
    self.touch(&mut c);
    Ok(())
  }

  /// Snapshot one queued entry by id so `local-queue-<session>.json` stays in sync across `editQueued`.
  pub(crate) fn queued_prompt(&self, id: &str) -> Option<QueuedPrompt> {
    let c = self.core.lock();
    c.queue.entries.iter().find(|q| q.id == id).map(|q| QueuedPrompt {
      id: q.id.clone(),
      text: q.text.clone(),
      attachments: q.prepared.attachments.clone(),
      sending: None,
    })
  }
}

pub(crate) fn queue_snapshot(c: &Core) -> Option<Vec<QueuedPrompt>> {
  let mut shown = c.queue.entries.iter().filter(|q| !q.id.starts_with("side:") && c.queue.hidden_id.as_ref() != Some(&q.id)).peekable();
  shown.peek()?;
  Some(
    shown
      .map(|q| QueuedPrompt {
        id: q.id.clone(),
        text: q.text.clone(),
        attachments: q.prepared.attachments.clone(),
        sending: c.queue.in_flight(&q.id).then_some(true),
      })
      .collect(),
  )
}

/// A finished turn running again for work detached from any prompt (Claude's autonomous cycle, Codex's goal
/// continuation, a steer's own peer turn): the prose it closed on is that stretch's reply. It is marked final, and its
/// closing block keeps `ended_at` before the reopen clears `AgentTurn.ended_at`, so the clients keep it in view with
/// its own duration and start a new stretch at what follows (`splitPlanSections`). Prose that already carries a phase
/// keeps it; an earlier stretch's boundary is left alone
fn mark_reply_final(t: &mut AgentTurn, before: Option<usize>, ended_at: Option<i64>) {
  let mut stamped = false;
  let end = before.map_or(t.blocks.len(), |b| b.min(t.blocks.len()));
  for block in t.blocks[..end].iter_mut().rev() {
    match block {
      AgentBlock::Text(text) => {
        if text.ended_at.is_some() || text.phase == Some(TextPhase::Commentary) {
          break;
        }
        if text.phase.is_none() {
          text.phase = Some(TextPhase::Final);
        }
        if !stamped {
          text.ended_at = ended_at;
          stamped = true;
        }
      }
      // What the clients set aside from the process, and thinking or to-dos between closing paragraphs, which join the fold
      AgentBlock::Permission(_) | AgentBlock::Notice(_) | AgentBlock::Goal(_) | AgentBlock::Thought(_) | AgentBlock::Plan(_) => {}
      AgentBlock::Question(q) if q.outcome.is_none() => {}
      _ => break,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::transcript::normalize::NormalizeState;

  fn text(markdown: &str) -> AgentBlock {
    AgentBlock::Text(TextBlock { id: None, phase: None, markdown: markdown.into(), streaming: None, images: None, ended_at: None, resumed_at: None })
  }

  fn phases(t: &AgentTurn) -> Vec<Option<TextPhase>> {
    t.blocks.iter().filter_map(|b| if let AgentBlock::Text(t) = b { Some(t.phase) } else { None }).collect()
  }

  fn ends(t: &AgentTurn) -> Vec<Option<i64>> {
    t.blocks.iter().filter_map(|b| if let AgentBlock::Text(t) = b { Some(t.ended_at) } else { None }).collect()
  }

  #[test]
  fn reopening_marks_only_the_closing_prose_final() {
    let steer = AgentBlock::Steer(SteerBlock { id: "s1".into(), text: "and then".into(), attachments: None });
    let mut t = AgentTurn { blocks: vec![text("looking"), steer, text("done"), text("more")], ..Default::default() };
    mark_reply_final(&mut t, None, Some(5000));
    assert_eq!(phases(&t), vec![None, Some(TextPhase::Final), Some(TextPhase::Final)]);
    assert_eq!(ends(&t), vec![None, None, Some(5000)]);
    // A second reopen marks only the new stretch's closing prose and leaves the first boundary untouched
    t.blocks.push(text("later"));
    mark_reply_final(&mut t, None, Some(9000));
    assert_eq!(phases(&t), vec![None, Some(TextPhase::Final), Some(TextPhase::Final), Some(TextPhase::Final)]);
    assert_eq!(ends(&t), vec![None, None, Some(5000), Some(9000)]);
  }

  #[test]
  fn mark_reply_final_ignores_trailing_commentary() {
    let mut t = AgentTurn {
      blocks: vec![AgentBlock::Text(TextBlock {
        id: None,
        phase: Some(TextPhase::Commentary),
        markdown: "checking".into(),
        streaming: None,
        images: None,
        ended_at: None,
        resumed_at: None,
      })],
      ..Default::default()
    };
    mark_reply_final(&mut t, None, Some(5000));
    assert_eq!(phases(&t), vec![Some(TextPhase::Commentary)]);
    assert_eq!(ends(&t), vec![None]);
  }

  #[test]
  fn deferred_reopen_targets_prose_ahead_of_detached_steer_and_stamps_resumed_at_for_new_tail() {
    let steer = AgentBlock::Steer(SteerBlock { id: "s1".into(), text: "follow up".into(), attachments: None });
    let mut s = NormalizeState::default();
    s.turns.push(Turn::Agent(AgentTurn {
      started_at: Some(1_000),
      responded_at: Some(1_500),
      blocks: vec![text("old reply"), steer, text("detached output")],
      ..Default::default()
    }));
    let t = s.turns[0].as_agent_mut().unwrap();
    let steer_idx = t.blocks.iter().rposition(|b| matches!(b, AgentBlock::Steer(s) if s.id == "s1"));
    mark_reply_final(t, steer_idx, Some(5_000));
    assert_eq!(phases(t), vec![Some(TextPhase::Final), None]);
    assert_eq!(ends(t), vec![Some(5_000), None]);
    mark_responded(&mut s);
    let AgentBlock::Text(old_reply) = &s.turns[0].as_agent().unwrap().blocks[0] else { panic!("old reply") };
    assert!(old_reply.resumed_at.expect("detached output stamps resumed_at") >= 5_000);
  }
}
