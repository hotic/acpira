//! Same-id local takeover of SSH host sessions:
//! - Host side (`hand_over_to_copy`): yields a session to a peer machine, stamping `copyOf` for that machine,
//!   returning the authoritative record and any queued prompts (including stalled promotions), and leaving the host
//!   as a standby mirror so other viewers follow the new owner's pushes.
//! - Client side (`take_over_host_session`): claims the session with the same id locally, fetches its blobs,
//!   restores queued prompts (and any triggering prompt), detaches the host peer view, and starts the local agent.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use acpira_shared::protocol::HostMsg;
use acpira_shared::transcript::{QueuedPrompt, SessionStatus, Turn};
use acpira_shared::turn_settings::capture_turn_settings;

use super::{HANDOVER_ACK_FEATURE, HANDOVER_FEATURE, HostRun, SessionManager, Viewer, YIELD_SETTLE, local_folder};
use crate::acp::session::AcpSession;
use crate::acp::session::attachments::restore_drafts;
use crate::acp::session::queue::QueuedEntry;
use crate::i18n::{t, tp};
use crate::remote::host_store::this_machine;
use crate::session_manager::fork::{ForkOptions, blob_slots, diff_slots};
use crate::session_manager::leases::LeaseHold;
use crate::session_manager::open::PromotePrompt;
use crate::store::record::{CopyOf, SessionRecord};
use crate::store::transcript_store::{is_session_id, sort_index};
use crate::util::now_iso;

/// Outcome of the host-side `hand_over_to_copy` RPC
pub(crate) enum HandOverOutcome {
  Done { record: String, queued: Vec<QueuedPrompt> },
  /// `only_copy` was set and this host owns the session itself (not a foreign standby copy)
  Skipped,
  Error(String),
}

/// Decoded client-side reply from `HostRun::hand_over`
pub(super) enum HandOverReply {
  Taken { record: Box<SessionRecord>, queued: Vec<QueuedPrompt> },
  Skipped,
}

#[derive(PartialEq, Eq)]
pub(super) enum CopyView { Standby, Feed }

/// Recovery state for a taken-over session whose initial SQLite flush or queued prompt attachment download failed
/// transiently after the host already transferred `copyOf` ownership to this machine. Preserves strict FIFO ordering
/// across all transferred prompts (`queued`) plus any triggering `initial` prompt.
pub(in crate::session_manager) struct PendingTakeover {
  pub run: Option<Arc<HostRun>>,
  pub queued_ids: Vec<String>,
  pub unqueued: Vec<QueuedPrompt>,
  pub initial: Option<PromotePrompt>,
  pub flush_needed: bool,
  pub settings: acpira_shared::transcript::TurnSettings,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalQueueJournal {
  generation: u64,
  queued: Vec<QueuedPrompt>,
}

/// Outcome of the client-side `take_over_host_session`
pub(super) enum TakeOverOutcome {
  /// Session is now locally owned and started (any restored queue flushes once ready)
  Done,
  /// Triggered by a user `Send` that should run immediately on the ready local session
  RunPrompt(Arc<AcpSession>, QueuedEntry),
  /// Session was host-owned under `only_copy` (or host lacks handover support under `only_copy`); forward as normal
  Skipped,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoverJournal {
  machine: String,
  updated_at: String,
  turn_count: usize,
  queued: Vec<QueuedPrompt>,
}

/// Merge `recovered` ahead of `fresh`, deduplicating by `QueuedPrompt.id` while preserving FIFO order.
pub(in crate::session_manager) fn merge_handover_queues(
  recovered: Vec<QueuedPrompt>,
  fresh: Vec<QueuedPrompt>,
) -> Vec<QueuedPrompt> {
  if recovered.is_empty() {
    return fresh;
  }
  let mut seen = HashSet::with_capacity(recovered.len() + fresh.len());
  let mut out = Vec::with_capacity(recovered.len() + fresh.len());
  for q in recovered.into_iter().chain(fresh) {
    if q.id.is_empty() || seen.insert(q.id.clone()) {
      out.push(q);
    }
  }
  out
}

fn queued_prompts_of(entries: Vec<QueuedEntry>) -> Vec<QueuedPrompt> {
  entries
    .into_iter()
    .map(|q| QueuedPrompt { id: q.id, text: q.text, attachments: q.prepared.attachments, sending: None })
    .collect()
}

/// Return any blob names required to restore `attachments` that are not yet present in `store` for `session_id`.
fn unrestorable_queue_blobs(
  store: &crate::store::transcript_store::TranscriptStore,
  session_id: &str,
  attachments: &[acpira_shared::transcript::Attachment],
) -> Vec<String> {
  use acpira_shared::transcript::Attachment;
  let mut missing = Vec::new();
  for a in attachments {
    let name = match a {
      Attachment::Image { blob: Some(b), .. }
      | Attachment::Text { blob: Some(b), .. }
      | Attachment::Selection { blob: Some(b), .. } => Some(b.as_str()),
      _ => None,
    };
    if let Some(b) = name
      && !store.blob_path(session_id, b).is_some_and(|p| p.is_file())
    {
      missing.push(b.to_owned());
    }
  }
  missing
}

fn is_foreign_copy_running(record: &SessionRecord, requester_machine: &str) -> Option<String> {
  let owner = record.copy_of.as_ref().filter(|c| c.running && c.machine != requester_machine)?;
  let name = if owner.name.trim().is_empty() { t("host.sessionCopyAnother") } else { owner.name.clone() };
  Some(tp("host.sessionCopy", &[("machine", &name)]))
}

impl HostRun {
  /// Acknowledge durable local persistence of transferred `queued_ids` so a modern host can prune its recovery journal
  /// without ever sending `handOverSession` to an older host that lacks `HANDOVER_ACK_FEATURE`.
  pub(super) fn ack_hand_over(&self, id: &str, queued_ids: &[String]) {
    if queued_ids.is_empty() || !self.has_feature(HANDOVER_ACK_FEATURE) {
      return;
    }
    let (machine, name) = this_machine();
    let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    self.send_to_view(
      super::LIST_VIEW,
      json!({
        "type": "handOverSession",
        "id": id,
        "seq": seq,
        "machine": machine,
        "name": name,
        "ack": true,
        "queuedIds": queued_ids,
      }),
    );
  }

  /// Ask the host engine to hand ownership of `id` over to this machine as a standby copy (`copyOf`).
  pub(super) async fn hand_over(&self, id: &str, force: bool, only_copy: bool) -> Result<HandOverReply> {
    let unreachable = || anyhow!(tp("host.remoteUnreachable", &[("host", &self.alias)]));
    if !*self.up.borrow() {
      return Err(unreachable());
    }
    let (machine, name) = this_machine();
    let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let mut req = json!({
      "type": "handOverSession",
      "id": id,
      "seq": seq,
      "machine": machine,
      "name": name,
      "force": force,
      "onlyCopy": only_copy,
    });
    if self.has_feature(HANDOVER_ACK_FEATURE) {
      req["journalAck"] = json!(true);
    }
    let reply = self
      .request_list(format!("handover-{seq}"), req)
      .await
      .ok_or_else(unreachable)?;
    if let Some(error) = reply.get("error").and_then(Value::as_str) {
      bail!("{error}");
    }
    if reply.get("skipped").and_then(Value::as_bool) == Some(true) {
      return Ok(HandOverReply::Skipped);
    }
    let raw = reply.get("record").and_then(Value::as_str).ok_or_else(|| anyhow!("invalid sessionHandOver reply from {}", self.alias))?;
    let mut record: SessionRecord = serde_json::from_str(raw)?;
    record.cwd = local_folder(&self.alias, &record.cwd);
    let queued: Vec<QueuedPrompt> = reply
      .get("queued")
      .cloned()
      .map(serde_json::from_value)
      .transpose()?
      .unwrap_or_default();
    Ok(HandOverReply::Taken { record: Box::new(record), queued })
  }
}

impl SessionManager {
  /// Host side of `handOverSession`: atomically transfer ownership of `id` to the requesting peer machine (`machine`,
  /// `name`) by stamping `copyOf` on disk under this session's lease, stopping any running turn when `force` is set,
  /// and returning the authoritative record plus any queued prompts (including stalled promotions).
  pub(crate) async fn hand_over_to_copy(
    self: &Arc<Self>,
    id: &str,
    machine: &str,
    name: &str,
    force: bool,
    only_copy: bool,
    journal_ack: bool,
  ) -> HandOverOutcome {
    if !is_session_id(id) || machine.is_empty() || machine == this_machine().0 {
      return HandOverOutcome::Error("invalid handover request".into());
    }
    let _op = self.session_op(id).await;
    if !self.yielding.lock().insert(id.to_owned()) {
      return HandOverOutcome::Error("the session is handing over".into());
    }
    struct YieldGuard<'a>(&'a parking_lot::Mutex<HashSet<String>>, String);
    impl Drop for YieldGuard<'_> {
      fn drop(&mut self) {
        self.0.lock().remove(&self.1);
      }
    }
    let _guard = YieldGuard(&self.yielding, id.to_owned());
    let mut released = None;
    if self.live(id).is_none() && let Some(stamp) = self.deps.store.copy_header(id).await {
      match self.release_feed_header(id, stamp.copy_of.as_ref(), &stamp.cwd, &stamp.agent, force).await {
        Ok(Some(queue)) => released = Some((stamp.copy_of.map(|o| o.machine), queue)),
        Ok(None) => {}
        Err(e) => return HandOverOutcome::Error(e.to_string()),
      }
    }
    let pin = match self.leases.claim(id) {
      crate::store::session_lease::Claim::Held(pin) => pin,
      crate::store::session_lease::Claim::Elsewhere => return HandOverOutcome::Error(t("host.sessionBusyElsewhere")),
      crate::store::session_lease::Claim::Failed(e) => return HandOverOutcome::Error(e),
    };
    let hold = LeaseHold { leases: &self.leases, id, pin };

    let live = self.live(id);
    if only_copy {
      let is_copy = {
        let st = self.state.lock();
        st.copies.contains(id) || st.pending_copies.contains(id)
      } || match &live {
        Some(_) => false,
        None => self.deps.store.copy_header(id).await.is_some_and(|r| r.copy_of.is_some()),
      };
      if !is_copy {
        return HandOverOutcome::Skipped;
      }
    }

    if let Some(s) = live.as_ref().filter(|s| s.in_flight()) {
      if !force {
        let host_name = &this_machine().1;
        let label = if host_name.trim().is_empty() { t("host.sessionCopyAnother") } else { host_name.clone() };
        return HandOverOutcome::Error(tp("host.sessionCopy", &[("machine", &label)]));
      }
      self.log(&format!("session {id}: peer {name} taking over, stopping the work in flight here"));
      s.cancel_for_handover().await;
      let t0 = tokio::time::Instant::now();
      while s.is_running() && t0.elapsed() < YIELD_SETTLE {
        tokio::time::sleep(Duration::from_millis(50)).await;
      }
      if s.is_running() {
        return HandOverOutcome::Error("the turn has not settled".into());
      }
    }

    let mut record = match &live {
      Some(s) => s.to_record(),
      None => match self.deps.store.load_detailed(id).await {
        Ok(r) => r,
        Err(e) => return HandOverOutcome::Error(self.record_load_message(id, &e)),
      },
    };
    if only_copy && record.copy_of.is_none() && !self.state.lock().copies.contains(id) && !self.state.lock().pending_copies.contains(id) {
      return HandOverOutcome::Skipped;
    }
    if !force && let Some(note) = is_foreign_copy_running(&record, machine) {
      return HandOverOutcome::Error(note);
    }

    // Apply any process-free standby control picks made before takeover
    self.apply_copy_picks(&mut record);

    // Drain queued prompts from any un-acknowledged earlier handover journal (e.g. a lost 15s RPC reply), the live
    // session, or any stalled promotion so a retried takeover never loses transferred queued prompts.
    let prior_journal = self.recover_handover_journal(id, &record.turns).await;
    let mut fresh_queued = match released {
      Some((owner, queue)) if owner.as_ref() == record.copy_of.as_ref().map(|o| &o.machine) => queue,
      Some(_) => return HandOverOutcome::Error(t("host.sessionBusyElsewhere")),
      None => Vec::new(),
    };
    if let Some(s) = &live {
      let _ = s.release_holds_and_take(None);
      fresh_queued.extend(queued_prompts_of(s.take_stall().queue));
    }
    if let Some((_, stall)) = self.state.lock().stalled_copies.remove(id) {
      fresh_queued.extend(queued_prompts_of(stall.queue));
    }
    let queued = merge_handover_queues(prior_journal, fresh_queued);

    let prev_copy = record.copy_of.take();
    let record_json = match serde_json::to_string(&record) {
      Ok(s) => s,
      Err(e) => {
        record.copy_of = prev_copy;
        return HandOverOutcome::Error(e.to_string());
      }
    };

    // Persist the transferred queue only when the recipient declared `journalAck` (meaning it preserves original
    // `QueuedPrompt.id`s and sends `ack_hand_over`); legacy clients mint fresh UUIDs and never send ACK, so keeping a
    // journal for them would replay already-executed prompts on a future handover.
    if journal_ack {
      if let Err(e) = self
        .write_handover_journal(id, machine, &record.updated_at, record.turns.len(), &queued)
        .await
      {
        record.copy_of = prev_copy;
        return HandOverOutcome::Error(e.to_string());
      }
    } else {
      self.clear_handover_journal(id).await;
    }

    // Keep updated_at unchanged on the host so clock skew on the peer can never make its first push look older
    let mut standby = record;
    standby.copy_of = Some(CopyOf { machine: machine.to_owned(), name: name.to_owned(), running: false });

    if live.is_some() {
      self.forget(id);
      let closing = self.state.lock().closing.get(id).cloned();
      if let Some(mut closing) = closing {
        let _ = closing.wait_for(|done| *done).await;
      }
    }
    {
      let mut st = self.state.lock();
      st.pending_copies.remove(id);
      st.unflushed_promotions.remove(id);
      st.stalled_copies.remove(id);
      st.copy_picks.remove(id);
      st.mirrors.remove(id);
    }
    self.sync_feed(id);
    if let Err(e) = self.deps.store.write_standby_copy(&standby).await {
      return HandOverOutcome::Error(e.to_string());
    }
    let summary = standby.summary();
    {
      let mut st = self.state.lock();
      st.copies.insert(id.to_owned());
      match st.index.iter_mut().find(|s| s.id == id) {
        Some(entry) => *entry = summary,
        None => st.index.insert(0, summary),
      }
      sort_index(&mut st.index);
    }
    drop(hold);
    self.sync_leases();
    self.emit_sessions();
    // Keep any remaining local or other-peer viewers following the new owner's updates
    if !self.viewers_on(id, None).is_empty() {
      self.start_mirror(id, standby, None, false);
    }
    HandOverOutcome::Done { record: record_json, queued }
  }

  /// Resolve the agent id of a host session from its list entry, shown view head, or an on-demand lookup
  pub(super) async fn host_agent(&self, run: &Arc<HostRun>, id: &str) -> Option<String> {
    if let Some(agent) = run.items.lock().iter().find(|s| s.id == id).map(|s| s.agent.clone()) {
      return Some(agent);
    }
    if let Some(agent) = self.host_shown_field(run, id, "agent") {
      return Some(agent);
    }
    run.lookup(id).await.map(|s| s.agent)
  }

  /// Live feeds omit `standbyCopy` so a normal Send stays on their owner. A takeover click can still claim them.
  pub(super) fn host_copy_view(&self, run: &HostRun, id: &str) -> Option<CopyView> {
    let shown = run.shown.lock();
    let parts = shown.get(id)?.parts.as_ref()?;
    let head: Value = serde_json::from_str(parts.0.head.get()).ok()?;
    if matches!(head["runDevice"]["state"].as_str(), Some("live" | "control")) && head["canTakeOver"] == true {
      Some(CopyView::Feed)
    } else if head["standbyCopy"] == true {
      Some(CopyView::Standby)
    } else {
      None
    }
  }

  fn host_shown_field(&self, run: &HostRun, id: &str, field: &str) -> Option<String> {
    let shown = run.shown.lock();
    let parts = shown.get(id)?.parts.as_ref()?;
    serde_json::from_str::<Value>(parts.0.head.get())
      .ok()?
      .get(field)?
      .as_str()
      .map(str::to_owned)
  }

  pub(in crate::session_manager) async fn recover_handover_journal(
    &self,
    id: &str,
    turns: &[Turn],
  ) -> Vec<QueuedPrompt> {
    if !is_session_id(id) {
      return Vec::new();
    }
    let path = self.deps.store.partial_dir().join(format!("handover-{id}.json"));
    let Ok(raw) = tokio::fs::read(&path).await else { return Vec::new() };
    let Ok(mut j) = serde_json::from_slice::<HandoverJournal>(&raw) else {
      let _ = tokio::fs::remove_file(&path).await;
      return Vec::new();
    };
    if turns.len() < j.turn_count {
      let _ = tokio::fs::remove_file(&path).await;
      return Vec::new();
    }
    j.queued.retain(|q| {
      q.id.is_empty()
        || !turns.iter().rev().any(|t| match t {
          Turn::User(u) => u.id.as_deref() == Some(q.id.as_str()),
          Turn::Agent(a) => a.blocks.iter().any(|b| matches!(b, acpira_shared::transcript::AgentBlock::Steer(st) if st.id == q.id)),
        })
    });
    if j.queued.is_empty() {
      let _ = tokio::fs::remove_file(&path).await;
    }
    j.queued
  }

  pub(in crate::session_manager) async fn clear_handover_journal(&self, id: &str) {
    if is_session_id(id) {
      let _ = tokio::fs::remove_file(self.deps.store.partial_dir().join(format!("handover-{id}.json"))).await;
    }
  }

  async fn write_handover_journal(
    &self,
    id: &str,
    machine: &str,
    updated_at: &str,
    turn_count: usize,
    queued: &[QueuedPrompt],
  ) -> Result<()> {
    let dir = self.deps.store.partial_dir();
    let path = dir.join(format!("handover-{id}.json"));
    if queued.is_empty() {
      let _ = tokio::fs::remove_file(&path).await;
      return Ok(());
    }
    tokio::fs::create_dir_all(&dir).await?;
    let journal = HandoverJournal {
      machine: machine.to_owned(),
      updated_at: updated_at.to_owned(),
      turn_count,
      queued: queued.to_vec(),
    };
    crate::store::file_lock::write_atomic(&path, &serde_json::to_vec(&journal)?, None).await
  }

  pub(crate) async fn ack_hand_over(self: &Arc<Self>, id: &str, machine: &str, queued_ids: &[String]) {
    if !is_session_id(id) || machine.is_empty() || queued_ids.is_empty() {
      return;
    }
    let _op = self.session_op(id).await;
    let path = self.deps.store.partial_dir().join(format!("handover-{id}.json"));
    let acked: HashSet<&str> = queued_ids.iter().map(String::as_str).collect();
    if let Ok(raw) = tokio::fs::read(&path).await
      && let Ok(mut j) = serde_json::from_slice::<HandoverJournal>(&raw)
      && j.machine == machine
    {
      j.queued.retain(|q| !acked.contains(q.id.as_str()));
      if j.queued.is_empty() {
        let _ = tokio::fs::remove_file(&path).await;
      } else if let Ok(bytes) = serde_json::to_vec(&j) {
        let _ = crate::store::file_lock::write_atomic(&path, &bytes, None).await;
      }
    }
  }

  /// Persist transferred queued prompts on the recipient before acknowledging handover to the host, so a recipient
  /// crash before the prompts run recovers them on reopen (`restore_local_queue_journal`).
  pub(in crate::session_manager) async fn write_local_queue_journal(&self, id: &str, queued: &[QueuedPrompt]) -> Result<()> {
    if !is_session_id(id) || queued.is_empty() {
      return Ok(());
    }
    let dir = self.deps.store.partial_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let path = dir.join(format!("local-queue-{id}.json"));
    let generation = self.hosts.journal_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let payload = LocalQueueJournal { generation, queued: queued.to_vec() };
    crate::store::file_lock::write_atomic(&path, &serde_json::to_vec(&payload)?, None).await?;
    let ids: HashSet<String> = queued.iter().filter(|q| !q.id.is_empty()).map(|q| q.id.clone()).collect();
    if !ids.is_empty() {
      self.hosts.local_queue_journals.lock().insert(id.to_owned(), (generation, ids, false));
    }
    Ok(())
  }

  pub(in crate::session_manager) async fn restore_local_queue_journal(self: &Arc<Self>, id: &str, s: &Arc<AcpSession>) {
    if !is_session_id(id) {
      return;
    }
    let path = self.deps.store.partial_dir().join(format!("local-queue-{id}.json"));
    let Ok(raw) = tokio::fs::read(&path).await else { return };
    let (generation, queued) = match serde_json::from_slice::<LocalQueueJournal>(&raw) {
      Ok(j) => {
        let g = if j.generation == 0 {
          self.hosts.journal_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
        } else {
          let _ = self.hosts.journal_gen.fetch_max(j.generation, std::sync::atomic::Ordering::Relaxed);
          j.generation
        };
        (g, j.queued)
      }
      Err(_) => match serde_json::from_slice::<Vec<QueuedPrompt>>(&raw) {
        Ok(list) => (self.hosts.journal_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, list),
        Err(_) => {
          let _ = tokio::fs::remove_file(&path).await;
          return;
        }
      },
    };
    let host_run = acpira_shared::remote::parse_remote_folder(&s.cwd)
      .and_then(|folder| self.hosts.runs.lock().get(&folder.alias).cloned());
    let mut active_ids = HashSet::new();
    let mut remaining: Vec<QueuedPrompt> = Vec::new();
    for (idx, q) in queued.iter().enumerate() {
      if !q.id.is_empty() {
        let single = HashSet::from([q.id.clone()]);
        if s.committed_prompt_ids(&single) {
          continue;
        }
      }
      let missing = unrestorable_queue_blobs(&self.deps.store, id, &q.attachments);
      if !missing.is_empty()
        && let Some(ref run) = host_run
      {
        let _ = self.ensure_host_blobs_batch(run, id, &missing).await;
      }
      if !unrestorable_queue_blobs(&self.deps.store, id, &q.attachments).is_empty() {
        remaining.extend_from_slice(&queued[idx..]);
        break;
      }
      match restore_drafts(id, &q.attachments, &self.deps.store).await {
        Ok(drafts) => {
          if s.enqueue_with_id(Some(q.id.clone()), q.text.clone(), drafts, None).await.is_some() {
            if !q.id.is_empty() {
              active_ids.insert(q.id.clone());
            }
          } else {
            remaining.extend_from_slice(&queued[idx..]);
            break;
          }
        }
        Err(_) => {
          remaining.extend_from_slice(&queued[idx..]);
          break;
        }
      }
    }
    for q in &remaining {
      if !q.id.is_empty() {
        active_ids.insert(q.id.clone());
      }
    }
    if !remaining.is_empty() {
      // Register `PendingTakeover` even when `host_run` is currently `None` (offline reopen) so `load_session` keeps
      // execution holds frozen and no new prompt can overtake `remaining` before its attachments are restored.
      let all_ids: Vec<String> = active_ids.iter().cloned().collect();
      let settings = capture_turn_settings(&s.agent_controls());
      self.hosts.pending_takeovers.lock().insert(
        id.to_owned(),
        PendingTakeover {
          run: host_run,
          queued_ids: all_ids,
          unqueued: remaining,
          initial: None,
          flush_needed: false,
          settings,
        },
      );
      self.hosts.local_queue_journals.lock().insert(id.to_owned(), (generation, active_ids, false));
    } else if active_ids.is_empty() {
      self.hosts.local_queue_journals.lock().remove(id);
      let _ = tokio::fs::remove_file(&path).await;
    } else {
      self.hosts.local_queue_journals.lock().insert(id.to_owned(), (generation, active_ids, false));
    }
  }

  /// Sync an `editQueued` mutation (or empty-content removal) into `local-queue-<id>.json` so a crash never replays stale text.
  pub(in crate::session_manager) async fn sync_local_queued_prompt(&self, id: &str, s: &Arc<AcpSession>, prompt_id: &str) {
    if !is_session_id(id) || prompt_id.is_empty() {
      return;
    }
    let Some(updated) = s.queued_prompt(prompt_id) else {
      self.drop_local_queued_prompt(id, prompt_id).await;
      return;
    };
    let Some(generation) = self.hosts.local_queue_journals.lock().get(id).map(|(g, _, _)| *g) else {
      return;
    };
    let path = self.deps.store.partial_dir().join(format!("local-queue-{id}.json"));
    if let Ok(raw) = tokio::fs::read(&path).await
      && let Ok(mut j) = serde_json::from_slice::<LocalQueueJournal>(&raw)
      && j.generation == generation
    {
      if let Some(slot) = j.queued.iter_mut().find(|q| q.id == prompt_id) {
        *slot = updated;
        if let Ok(bytes) = serde_json::to_vec(&j) {
          let _ = crate::store::file_lock::write_atomic(&path, &bytes, None).await;
        }
      }
    }
  }

  pub(in crate::session_manager) async fn drop_local_queued_prompt(&self, id: &str, prompt_id: &str) {
    if !is_session_id(id) || prompt_id.is_empty() {
      return;
    }
    let (generation, empty_now) = {
      let mut map = self.hosts.local_queue_journals.lock();
      match map.get_mut(id) {
        Some((g, ids, _)) => {
          let cur = *g;
          ids.remove(prompt_id);
          if ids.is_empty() {
            map.remove(id);
            (cur, true)
          } else {
            (cur, false)
          }
        }
        None => return,
      }
    };
    let path = self.deps.store.partial_dir().join(format!("local-queue-{id}.json"));
    if let Ok(raw) = tokio::fs::read(&path).await
      && let Ok(mut j) = serde_json::from_slice::<LocalQueueJournal>(&raw)
      && j.generation == generation
    {
      if empty_now {
        let _ = tokio::fs::remove_file(&path).await;
      } else {
        j.queued.retain(|q| q.id != prompt_id);
        if j.queued.is_empty() {
          let _ = tokio::fs::remove_file(&path).await;
        } else if let Ok(bytes) = serde_json::to_vec(&j) {
          let _ = crate::store::file_lock::write_atomic(&path, &bytes, None).await;
        }
      }
    }
  }

  pub(in crate::session_manager) async fn finalize_local_queue_journal(
    self: &Arc<Self>,
    id: &str,
    s: &Arc<AcpSession>,
    generation: u64,
  ) {
    if self.deps.store.flush(s.clone()).await.is_err() {
      let mut map = self.hosts.local_queue_journals.lock();
      if let Some((g, _, cleaning)) = map.get_mut(id)
        && *g == generation
      {
        *cleaning = false;
      }
      return;
    }
    let _op = self.session_op(id).await;
    let should_unlink = {
      let mut map = self.hosts.local_queue_journals.lock();
      if map.get(id).is_some_and(|(g, ids, _)| *g == generation && s.committed_prompt_ids(ids)) {
        map.remove(id);
        true
      } else {
        if let Some((g, _, cleaning)) = map.get_mut(id)
          && *g == generation
        {
          *cleaning = false;
        }
        false
      }
    };
    if !should_unlink {
      return;
    }
    let path = self.deps.store.partial_dir().join(format!("local-queue-{id}.json"));
    if let Ok(raw) = tokio::fs::read(&path).await
      && serde_json::from_slice::<LocalQueueJournal>(&raw).is_ok_and(|j| j.generation == generation)
    {
      let _ = tokio::fs::remove_file(&path).await;
    }
  }

  pub(in crate::session_manager) async fn clear_local_queue_journal(&self, id: &str) {
    if is_session_id(id) {
      let _ = self.hosts.journal_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
      self.hosts.local_queue_journals.lock().remove(id);
      let _ = tokio::fs::remove_file(self.deps.store.partial_dir().join(format!("local-queue-{id}.json"))).await;
    }
  }

  /// Client side: take over a host session onto this machine with the same id.
  /// - `only_copy`: auto-takeover on `Send`; skips if the host owns the session or lacks handover support.
  /// - `!only_copy`: explicit user request ("Take over on this computer" / "Run {agent} on this computer"); falls back
  ///   to a local fork / fresh session only when connected to an older host engine without `HANDOVER_FEATURE`.
  pub(super) async fn take_over_host_session(
    self: &Arc<Self>,
    v: &Arc<Viewer>,
    run: &Arc<HostRun>,
    id: &str,
    mut initial: Option<PromotePrompt>,
    force: bool,
    only_copy: bool,
  ) -> Result<TakeOverOutcome> {
    let _op = self.session_op(id).await;
    if self.locally_owned(id) {
      self.finish_pending_takeover_locked(id).await?;
      if initial.is_some() {
        // Another window completed takeover while this `Send` waited on `session_op`: fall through to local `dispatch`.
        return Ok(TakeOverOutcome::Skipped);
      }
      return Ok(TakeOverOutcome::Done);
    }
    let agent = self.host_agent(run, id).await;
    let can_local = agent.as_deref().is_some_and(|a| self.registry().try_get(a).is_some_and(|d| d.local_run.is_some()));
    if !can_local {
      if only_copy {
        return Ok(TakeOverOutcome::Skipped);
      }
      let name = agent
        .as_deref()
        .and_then(|a| self.registry().try_get(a).map(|d| d.name.clone()))
        .or(agent)
        .unwrap_or_else(|| "agent".into());
      return Err(anyhow!(tp("host.remoteBuiltinOnly", &[("agent", &name), ("host", &run.alias)])));
    }
    if !run.has_feature(HANDOVER_FEATURE) {
      if only_copy {
        return Ok(TakeOverOutcome::Skipped);
      }
      self.fallback_fork_or_new_here(v, run, id).await?;
      return Ok(TakeOverOutcome::Done);
    }

    let (mut record, queued) = match run.hand_over(id, force, only_copy).await? {
      HandOverReply::Skipped => return Ok(TakeOverOutcome::Skipped),
      HandOverReply::Taken { record, queued } => (*record, queued),
    };
    let queued_ids: Vec<String> = queued.iter().filter(|q| !q.id.is_empty()).map(|q| q.id.clone()).collect();
    if !queued.is_empty() {
      self.write_local_queue_journal(id, &queued).await?;
    }

    record.copy_of = None;
    record.account_id = self.default_account(&record.agent);
    record.settings_from = None;
    record.acp_session_id = None;
    record.history_pending = !record.turns.is_empty();
    record.lineage_pending = false;
    record.history_context |= record.history_pending;
    record.category = self.categories().host_filed.get(id).cloned();
    let now = now_iso();
    if record.updated_at < now {
      record.updated_at = now;
    }

    // Fetch visible & queued blobs in one batch RPC, while scheduling hidden `.zst` diff-text blobs in the background.
    // Historical transcript blobs are cleared only when confirmed gone on the host; queued prompt attachments are never stripped.
    let bg_diffs = self.fetch_takeover_blobs(run, &mut record, &queued).await;
    if !bg_diffs.is_empty() {
      let pending_set: HashSet<String> = bg_diffs.iter().cloned().collect();
      self
        .hosts
        .pending_diffs
        .lock()
        .insert(record.id.clone(), (run.clone(), record.id.clone(), pending_set));
      let (me, run_bg, sid) = (self.clone(), run.clone(), record.id.clone());
      tokio::spawn(async move {
        let landed = me.ensure_host_blobs_batch(&run_bg, &sid, &bg_diffs).await;
        if !landed.is_empty()
          && let Some(live) = me.live(&sid)
        {
          me.deps.store.notify_blobs_written(&sid, &live.cwd);
        }
        let mut map = me.hosts.pending_diffs.lock();
        if let Some((_, _, rem)) = map.get_mut(&sid) {
          for name in &landed {
            rem.remove(name);
          }
          if rem.is_empty() {
            map.remove(&sid);
          }
        }
      });
    }

    // If this machine previously retired this id, clear the suppression so future saves sync back to the host
    if let Some(reclaim) = self.hosts.reclaim_copy.read().clone() {
      reclaim(id);
    }

    // Detach this engine's peer view on the host before activating locally so late host pushes cannot race
    if let Some(shown) = run.shown.lock().remove(id) {
      run.send(json!({ "type": "detachView", "viewId": shown.view_id }));
    }
    run.leaving.lock().remove(id);

    if v.active_id().as_deref() != Some(id) {
      self.drop_empty_current(v).await;
    }

    let settings = capture_turn_settings(&record.controls);
    let s = AcpSession::new(record, self.session_deps());
    s.hold_settings(&settings);
    s.sent_by(&v.sent_from());
    s.set_last_wire(v.wire());

    // Pre-restore all transferred queued prompts before enqueuing any of them or `initial`, so a failure on item B
    // never lets `initial` C jump ahead into `[A, C, B]`, and an unexpected `enqueue() == None` is never ignored.
    let mut restored_queue: Vec<(String, String, Vec<acpira_shared::transcript::Draft>)> = Vec::with_capacity(queued.len());
    let mut queue_err: Option<anyhow::Error> = None;
    for q in &queued {
      if !unrestorable_queue_blobs(&self.deps.store, id, &q.attachments).is_empty() {
        queue_err = Some(anyhow!("queued prompt attachment could not be downloaded from {}", run.alias));
        break;
      }
      match restore_drafts(id, &q.attachments, &self.deps.store).await {
        Ok(drafts) => restored_queue.push((q.id.clone(), q.text.clone(), drafts)),
        Err(e) => {
          queue_err = Some(e);
          break;
        }
      }
    }

    let mut unqueued: Vec<QueuedPrompt> = Vec::new();
    let mut deferred_initial: Option<PromotePrompt> = None;
    let mut initial_qid = None;
    if queue_err.is_some() {
      unqueued = queued;
      deferred_initial = initial.take();
    } else {
      for (idx, (qid, text, drafts)) in restored_queue.into_iter().enumerate() {
        let non_empty = !text.trim().is_empty() || !drafts.is_empty();
        if non_empty && s.enqueue_with_id(Some(qid), text, drafts, None).await.is_none() {
          queue_err = Some(anyhow!("queued prompt could not be staged locally"));
          unqueued = queued.into_iter().skip(idx).collect();
          deferred_initial = initial.take();
          break;
        }
      }
      if queue_err.is_none()
        && let Some(mut prompt) = initial.take()
      {
        s.sent_by(&prompt.from);
        s.set_last_wire(prompt.wire);
        if s.claim_client_id(prompt.client_id.as_deref()) {
          // Clear `client_id` once claimed so a deferred retry in `PendingTakeover` is not dropped as a duplicate.
          prompt.client_id = None;
          let non_empty = !prompt.text.trim().is_empty() || !prompt.attachments.is_empty();
          match s.enqueue(prompt.text.clone(), prompt.attachments.clone(), None).await {
            Some(qid) => initial_qid = Some(qid),
            None if non_empty => {
              queue_err = Some(anyhow!("triggering prompt could not be staged locally"));
              deferred_initial = Some(prompt);
            }
            None => {}
          }
        }
      }
    }

    // Fence concurrent `Send(D)` calls from other windows behind `pending_takeovers` BEFORE publishing `s` into `live`,
    // so no new prompt can slip ahead of `unqueued` or execute before the initial SQLite flush commits.
    self.hosts.pending_takeovers.lock().insert(
      s.id.clone(),
      PendingTakeover {
        run: Some(run.clone()),
        queued_ids: queued_ids.clone(),
        unqueued,
        initial: deferred_initial,
        flush_needed: true,
        settings: settings.clone(),
      },
    );

    self.state.lock().live.insert(s.id.clone(), s.clone());
    self.set_active(v, Some(s.id.clone()));
    self.process_change(&s.id);
    let (flush_res, ()) = tokio::join!(self.deps.store.flush(s.clone()), s.start());
    if flush_res.is_err() || queue_err.is_some() {
      if flush_res.is_ok()
        && let Some(p) = self.hosts.pending_takeovers.lock().get_mut(&s.id)
      {
        p.flush_needed = false;
      }
      self.sync_leases();
      return Err(flush_res.err().or(queue_err).unwrap_or_else(|| anyhow!("takeover pending")));
    }
    self.hosts.pending_takeovers.lock().remove(&s.id);
    run.ack_hand_over(&s.id, &queued_ids);
    s.adopt_controls_held(settings).await;
    self.sync_leases();

    let taken = s.release_holds_and_take(initial_qid.as_deref());
    if let Some(entry) = taken {
      return Ok(TakeOverOutcome::RunPrompt(s, entry));
    }
    if s.status() != SessionStatus::Ready {
      self.emit_session(&s);
      self.emit_sessions();
    }
    Ok(TakeOverOutcome::Done)
  }

  /// Complete any deferred takeover persistence or queued-attachment downloads before allowing prompts to execute.
  pub(in crate::session_manager) async fn finish_pending_takeover(self: &Arc<Self>, id: &str) -> Result<()> {
    let _op = self.session_op(id).await;
    self.finish_pending_takeover_locked(id).await
  }

  /// `finish_pending_takeover` with `session_op(id)` already held. Keeps `id` registered in `pending_takeovers` across
  /// every `await` so concurrent windows wait on `session_op(id)` and cannot enqueue prompts ahead of `[A, B, C]`.
  async fn finish_pending_takeover_locked(self: &Arc<Self>, id: &str) -> Result<()> {
    let Some((run_opt, unqueued_snapshot, initial_snapshot, flush_needed)) = ({
      let guard = self.hosts.pending_takeovers.lock();
      guard.get(id).map(|p| {
        let init_copy = p.initial.as_ref().map(|pr| PromotePrompt {
          text: pr.text.clone(),
          attachments: pr.attachments.clone(),
          client_id: pr.client_id.clone(),
          from: pr.from.clone(),
          wire: pr.wire,
        });
        (p.run.clone(), p.unqueued.clone(), init_copy, p.flush_needed)
      })
    }) else {
      return Ok(());
    };
    let Some(s) = self.live(id) else {
      self.hosts.pending_takeovers.lock().remove(id);
      return Ok(());
    };
    let run = match run_opt {
      Some(r) => Some(r),
      None => acpira_shared::remote::parse_remote_folder(&s.cwd)
        .and_then(|folder| self.hosts.runs.lock().get(&folder.alias).cloned()),
    };
    let alias_label = run
      .as_ref()
      .map(|r| r.alias.clone())
      .or_else(|| acpira_shared::remote::parse_remote_folder(&s.cwd).map(|f| f.alias))
      .unwrap_or_else(|| "remote host".into());
    if !unqueued_snapshot.is_empty() {
      let mut needed = Vec::new();
      for q in &unqueued_snapshot {
        needed.extend(unrestorable_queue_blobs(&self.deps.store, id, &q.attachments));
      }
      if !needed.is_empty()
        && let Some(ref r) = run
      {
        let _ = self.ensure_host_blobs_batch(r, id, &needed).await;
      }
      let mut restored = Vec::with_capacity(unqueued_snapshot.len());
      for q in &unqueued_snapshot {
        if !unrestorable_queue_blobs(&self.deps.store, id, &q.attachments).is_empty() {
          return Err(anyhow!("queued prompt attachment could not be downloaded from {alias_label}"));
        }
        let drafts = restore_drafts(id, &q.attachments, &self.deps.store).await?;
        restored.push((q.id.clone(), q.text.clone(), drafts));
      }
      let mut consumed = 0usize;
      for (qid, text, drafts) in restored {
        let non_empty = !text.trim().is_empty() || !drafts.is_empty();
        if non_empty && s.enqueue_with_id(Some(qid), text, drafts, None).await.is_none() {
          if let Some(p) = self.hosts.pending_takeovers.lock().get_mut(id) {
            p.unqueued.drain(..consumed);
          }
          return Err(anyhow!("queued prompt could not be staged locally"));
        }
        consumed += 1;
      }
      if let Some(p) = self.hosts.pending_takeovers.lock().get_mut(id) {
        p.unqueued.clear();
      }
    }
    if let Some(mut prompt) = initial_snapshot {
      s.sent_by(&prompt.from);
      s.set_last_wire(prompt.wire);
      let proceed = if prompt.client_id.is_some() {
        let claimed = s.claim_client_id(prompt.client_id.as_deref());
        if claimed {
          prompt.client_id = None;
          if let Some(p) = self.hosts.pending_takeovers.lock().get_mut(id)
            && let Some(ref mut stored_init) = p.initial
          {
            stored_init.client_id = None;
          }
        }
        claimed
      } else {
        true
      };
      if proceed {
        let non_empty = !prompt.text.trim().is_empty() || !prompt.attachments.is_empty();
        if non_empty && s.enqueue(prompt.text.clone(), prompt.attachments.clone(), None).await.is_none() {
          return Err(anyhow!("triggering prompt could not be staged locally"));
        }
      }
      if let Some(p) = self.hosts.pending_takeovers.lock().get_mut(id) {
        p.initial = None;
      }
    }
    if flush_needed {
      self.deps.store.flush(s.clone()).await?;
      if let Some(p) = self.hosts.pending_takeovers.lock().get_mut(id) {
        p.flush_needed = false;
      }
    }
    let removed = self.hosts.pending_takeovers.lock().remove(id);
    if let Some(pending) = removed {
      if let Some(ref r) = run {
        r.ack_hand_over(id, &pending.queued_ids);
      }
      s.adopt_controls_held(pending.settings).await;
    }
    let _ = s.release_holds_and_take(None);
    Ok(())
  }

  /// Fetch visible transcript/subagent blobs and queued prompt attachments in bounded batch RPCs, returning any
  /// uncached `.zst` diff-text blob names so the caller can pull them in the background (page views omit diff texts).
  async fn fetch_takeover_blobs(self: &Arc<Self>, run: &Arc<HostRun>, record: &mut SessionRecord, queued: &[QueuedPrompt]) -> Vec<String> {
    let id = record.id.clone();
    let mut diffs = Vec::new();
    diff_slots(&mut record.turns, &mut diffs);
    for node in record.subagents.iter_mut().flatten() {
      diff_slots(&mut node.turns, &mut diffs);
    }
    let mut bg_diffs = Vec::new();
    let mut diff_seen = HashSet::new();
    for src in diffs {
      for name in [src.old_blob.as_ref(), src.new_blob.as_ref()].into_iter().flatten() {
        if diff_seen.insert(name.clone()) && !self.deps.store.blob_path(&id, name).is_some_and(|p| p.is_file()) {
          bg_diffs.push(name.clone());
        }
      }
    }

    let mut slots = Vec::new();
    blob_slots(&mut record.turns, &mut slots);
    for node in record.subagents.iter_mut().flatten() {
      blob_slots(&mut node.turns, &mut slots);
    }
    let mut wanted: Vec<String> = slots.iter().filter_map(|b| (*b).clone()).collect();
    for q in queued {
      wanted.extend(unrestorable_queue_blobs(&self.deps.store, &id, &q.attachments));
    }
    let outcome = self.ensure_host_blobs_batch_detailed(run, &id, &wanted).await;
    for blob in slots {
      if let Some(name) = blob.as_ref()
        && !outcome.available.contains(name)
        && outcome.confirmed_gone.contains(name)
      {
        *blob = None;
      }
    }
    bg_diffs
  }

  /// Compatibility path for an older host engine without `sessionHandOver`: fork up to the last agent reply onto this
  /// machine (or open a fresh local session in the same folder if nothing was replied yet), detaching the host view
  async fn fallback_fork_or_new_here(self: &Arc<Self>, v: &Arc<Viewer>, run: &Arc<HostRun>, id: &str) -> Result<()> {
    let source = run.record_for_fork(id, None).await?;
    let running = matches!(self.host_msg(id), Some(HostMsg::Session { running: true, .. }));
    if let Some(idx) = source.turns.iter().rposition(|t| matches!(t, Turn::Agent(_))) {
      let target_idx = if running && idx == source.turns.len().saturating_sub(1) {
        source.turns[..idx].iter().rposition(|t| matches!(t, Turn::Agent(_)))
      } else {
        Some(idx)
      };
      if let Some(i) = target_idx {
        let options = ForkOptions { turn_index: Some(i as i64), agent: None, branch: None, side_chat: false };
        self.fork_record(v, source, running, Some(run), options).await?;
        self.prune_host_views();
        return Ok(());
      }
    }
    // No completed reply to fork: start a fresh local session in the same SSH folder with this machine's account
    let category = self.categories().host_filed.get(id).cloned();
    let acc = if self.deps.accounts.as_ref().is_some_and(|a| a.supports(&source.agent)) {
      self.default_account(&source.agent)
    } else {
      None
    };
    self.drop_empty_current(v).await;
    self.register_project(Some(v), &source.cwd).await;
    let s = AcpSession::fresh(&source.agent, &source.cwd, self.session_deps(), acc);
    s.sent_by(&v.sent_from());
    s.set_last_wire(v.wire());
    if category.is_some() {
      s.set_category(category);
    }
    self.state.lock().live.insert(s.id.clone(), s.clone());
    self.set_active(v, Some(s.id.clone()));
    self.process_change(&s.id);
    self.prune_host_views();
    s.start().await;
    Ok(())
  }
}
