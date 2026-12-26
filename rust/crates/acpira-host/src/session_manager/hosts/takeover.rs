//! Same-id local takeover of SSH host sessions:
//! - Host side (`hand_over_to_copy`): yields a session to a peer machine, stamping `copyOf` for that machine,
//!   returning the authoritative record and any queued prompts (including stalled promotions), and leaving the host
//!   as a standby mirror so other viewers follow the new owner's pushes.
//! - Client side (`take_over_host_session`): claims the session with the same id locally, fetches its blobs,
//!   restores queued prompts (and any triggering prompt), detaches the host peer view, and starts the local agent.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use acpira_shared::protocol::HostMsg;
use acpira_shared::transcript::{QueuedPrompt, SessionStatus, Turn};
use acpira_shared::turn_settings::capture_turn_settings;

use super::{HANDOVER_FEATURE, HostRun, SessionManager, Viewer, YIELD_SETTLE, local_folder};
use crate::acp::session::AcpSession;
use crate::acp::session::attachments::restore_drafts;
use crate::acp::session::queue::QueuedEntry;
use crate::i18n::{t, tp};
use crate::remote::host_store::this_machine;
use crate::session_manager::fork::{ForkOptions, attachment_blob_slots, blob_slots, diff_slots};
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

/// Outcome of the client-side `take_over_host_session`
pub(super) enum TakeOverOutcome {
  /// Session is now locally owned and started (any restored queue flushes once ready)
  Done,
  /// Triggered by a user `Send` that should run immediately on the ready local session
  RunPrompt(Arc<AcpSession>, QueuedEntry),
  /// Session was host-owned under `only_copy` (or host lacks handover support under `only_copy`); forward as normal
  Skipped,
}

fn queued_prompts_of(entries: Vec<QueuedEntry>) -> Vec<QueuedPrompt> {
  entries
    .into_iter()
    .map(|q| QueuedPrompt { id: q.id, text: q.text, attachments: q.prepared.attachments, sending: None })
    .collect()
}

fn is_foreign_copy_running(record: &SessionRecord, requester_machine: &str) -> Option<String> {
  let owner = record.copy_of.as_ref().filter(|c| c.running && c.machine != requester_machine)?;
  let name = if owner.name.trim().is_empty() { t("host.sessionCopyAnother") } else { owner.name.clone() };
  Some(tp("host.sessionCopy", &[("machine", &name)]))
}

impl HostRun {
  /// Ask the host engine to hand ownership of `id` over to this machine as a standby copy (`copyOf`).
  pub(super) async fn hand_over(&self, id: &str, force: bool, only_copy: bool) -> Result<HandOverReply> {
    let unreachable = || anyhow!(tp("host.remoteUnreachable", &[("host", &self.alias)]));
    if !*self.up.borrow() {
      return Err(unreachable());
    }
    let (machine, name) = this_machine();
    let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let reply = self
      .request_list(
        format!("handover-{seq}"),
        json!({
          "type": "handOverSession",
          "id": id,
          "seq": seq,
          "machine": machine,
          "name": name,
          "force": force,
          "onlyCopy": only_copy,
        }),
      )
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
    if self.live(id).is_none() && let Some(saved) = self.deps.store.load(id).await {
      match self.release_feed(&saved, force).await {
        Ok(Some(queue)) => released = Some((saved.copy_of.map(|o| o.machine), queue)),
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
        None => self.deps.store.load(id).await.is_some_and(|r| r.copy_of.is_some()),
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

    // Drain queued prompts from the live session or any stalled promotion so the new owner sends them seamlessly
    let mut queued = match released {
      Some((owner, queue)) if owner.as_ref() == record.copy_of.as_ref().map(|o| &o.machine) => queue,
      Some(_) => return HandOverOutcome::Error(t("host.sessionBusyElsewhere")),
      None => Vec::new(),
    };
    if let Some(s) = &live {
      let _ = s.release_holds_and_take(None);
      queued.extend(queued_prompts_of(s.take_stall().queue));
    }
    if let Some((_, stall)) = self.state.lock().stalled_copies.remove(id) {
      queued.extend(queued_prompts_of(stall.queue));
    }

    let mut returned = record.clone();
    returned.copy_of = None;
    let record_json = match serde_json::to_string(&returned) {
      Ok(s) => s,
      Err(e) => return HandOverOutcome::Error(e.to_string()),
    };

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

  /// Client side: take over a host session onto this machine with the same id.
  /// - `only_copy`: auto-takeover on `Send`; skips if the host owns the session or lacks handover support.
  /// - `!only_copy`: explicit user request ("Take over on this computer" / "Run {agent} on this computer"); falls back
  ///   to a local fork / fresh session only when connected to an older host engine without `HANDOVER_FEATURE`.
  pub(super) async fn take_over_host_session(
    self: &Arc<Self>,
    v: &Arc<Viewer>,
    run: &Arc<HostRun>,
    id: &str,
    initial: Option<PromotePrompt>,
    force: bool,
    only_copy: bool,
  ) -> Result<TakeOverOutcome> {
    if self.locally_owned(id) {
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

    let (mut record, mut queued) = match run.hand_over(id, force, only_copy).await? {
      HandOverReply::Skipped => return Ok(TakeOverOutcome::Skipped),
      HandOverReply::Taken { record, queued } => (*record, queued),
    };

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

    // Fetch every blob referenced by the transcript, subagents and transferred queued prompts under the same session id
    self.fetch_takeover_blobs(run, &mut record, &mut queued).await;

    // If this machine previously retired this id, clear the suppression so future saves sync back to the host
    if let Some(reclaim) = self.hosts.reclaim_copy.read().clone() {
      reclaim(id);
    }
    self.deps.store.flush(Arc::new(record.clone())).await?;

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

    for q in queued {
      let drafts = restore_drafts(id, &q.attachments, &self.deps.store).await.unwrap_or_default();
      let _ = s.enqueue(q.text, drafts, None).await;
    }
    let initial_qid = match initial {
      Some(prompt) => {
        s.sent_by(&prompt.from);
        s.set_last_wire(prompt.wire);
        if s.claim_client_id(prompt.client_id.as_deref()) {
          s.enqueue(prompt.text, prompt.attachments, None).await
        } else {
          None
        }
      }
      None => None,
    };

    self.state.lock().live.insert(s.id.clone(), s.clone());
    self.set_active(v, Some(s.id.clone()));
    self.process_change(&s.id);
    s.start().await;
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

  async fn fetch_takeover_blobs(&self, run: &HostRun, record: &mut SessionRecord, queued: &mut [QueuedPrompt]) {
    let id = record.id.clone();
    let mut diffs = Vec::new();
    diff_slots(&mut record.turns, &mut diffs);
    for node in record.subagents.iter_mut().flatten() {
      diff_slots(&mut node.turns, &mut diffs);
    }
    let mut fetched: HashMap<String, bool> = HashMap::new();
    for src in diffs {
      let mut whole = true;
      for name in [src.old_blob.clone(), src.new_blob.clone()].into_iter().flatten() {
        let ok = match fetched.get(&name) {
          Some(&ok) => ok,
          None => {
            let ok = self.ensure_host_blob(run, &id, &name).await;
            fetched.insert(name, ok);
            ok
          }
        };
        whole &= ok;
      }
      if !whole {
        (src.old_blob, src.new_blob) = (None, None);
      }
    }
    let mut slots = Vec::new();
    blob_slots(&mut record.turns, &mut slots);
    for node in record.subagents.iter_mut().flatten() {
      blob_slots(&mut node.turns, &mut slots);
    }
    let mut q_lists: Vec<Option<Vec<acpira_shared::transcript::Attachment>>> = queued.iter_mut().map(|q| Some(std::mem::take(&mut q.attachments))).collect();
    for list in &mut q_lists {
      attachment_blob_slots(list, &mut slots);
    }
    for blob in slots {
      let Some(name) = blob.clone() else { continue };
      let ok = match fetched.get(&name) {
        Some(&ok) => ok,
        None => {
          let ok = self.ensure_host_blob(run, &id, &name).await;
          fetched.insert(name, ok);
          ok
        }
      };
      if !ok {
        *blob = None;
      }
    }
    for (q, list) in queued.iter_mut().zip(q_lists) {
      q.attachments = list.unwrap_or_default();
    }
  }

  /// Compatibility path for an older host engine without `sessionHandOver`: fork up to the last agent reply onto this
  /// machine (or open a fresh local session in the same folder if nothing was replied yet), detaching the host view
  async fn fallback_fork_or_new_here(self: &Arc<Self>, v: &Arc<Viewer>, run: &Arc<HostRun>, id: &str) -> Result<()> {
    let source = run.record(id).await?;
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
