//! Opening sessions: a new one for a viewer (or the empty one it already has), selecting a listed session and
//! loading its record into a live agent

use std::sync::Arc;

use anyhow::{Result, anyhow};

use acpira_shared::model_shapes::is_model_control;
use acpira_shared::protocol::HostMsg;
use acpira_shared::transcript::*;
use acpira_shared::turn_settings::capture_turn_settings;

use super::leases::LeaseHold;
use super::{SessionManager, Viewer};
use crate::acp::session::AcpSession;
use crate::acp::session::lifecycle::models_added;
use crate::acp::transport::rpc::BoxFuture;
use crate::i18n::{t, tp};
use crate::store::session_lease::Claim;
use crate::store::transcript_store::{RecordLoadError, is_session_id};

// The first prompt can still be queued behind a catalog refresh. Neither reuse nor discard its chat.
fn empty(cur: &AcpSession) -> bool {
  let c = cur.core.lock();
  c.state.turns.is_empty() && c.pending_prompt.is_none() && !c.phase.running && c.queue.entries.is_empty()
}

/// One record's lifecycle operation. Dropping it also wakes waiters after cancellation or an early error.
pub(super) struct SessionOp<'a> {
  manager: &'a SessionManager,
  id: &'a str,
  done: tokio::sync::watch::Sender<bool>,
}

impl Drop for SessionOp<'_> {
  fn drop(&mut self) {
    let failed_delete = {
      let mut st = self.manager.state.lock();
      st.loading.remove(self.id);
      // A failed handover or disk move must not make a bus-only entry look successfully deleted.
      let snapshot = st.deleting.remove(self.id);
      if let Some(summary) = &snapshot
        && !st.index.iter().any(|s| s.id == self.id)
      {
        st.index.push(summary.clone());
      }
      snapshot.is_some()
    };
    let _ = self.done.send(true);
    if failed_delete {
      self.manager.emit_sessions();
    }
  }
}

/// The user prompt that triggered a standby-copy promotion, staged onto the session before `start()` so pages render
/// it immediately via `heldPrompt` instead of hiding it behind "Starting…"
pub(super) struct PromotePrompt {
  pub text: String,
  pub attachments: Vec<Draft>,
  pub client_id: Option<String>,
  pub from: crate::acp::session::SentFrom,
  pub wire: Option<u64>,
}

pub(super) enum PromoteOutcome {
  /// Not a foreign standby copy (or already live): caller handles the message normally.
  NotCopy,
  /// Promotion finished (or failed start) with no initial prompt left for the caller to run.
  Done,
  /// Promotion succeeded and popped the staged initial prompt for the caller to await directly.
  RunPrompt(Arc<AcpSession>, crate::acp::session::queue::QueuedEntry),
}

/// The notice of a copy whose owner said it still has work in flight on the session (`CopyOf::running`). Nothing here
/// knows whether that machine is still there, so the copy stays read-only until the user takes the session over
pub(super) fn copy_running_note(record: &crate::store::record::SessionRecord) -> Option<ViewNote> {
  let owner = record.copy_of.as_ref().filter(|c| c.running && c.machine != crate::remote::host_store::this_machine().0)?;
  let note = if owner.name.trim().is_empty() {
    ViewNote::plain("host.sessionCopy")
  } else {
    ViewNote::with_params("host.sessionCopy", [("machine", owner.name.clone())])
  };
  Some(note)
}

/// Render a structured view notice in the host's current locale (used for RPC errors, logs, and `SessionView.error` fallback)
pub(super) fn render_view_note(note: &ViewNote) -> String {
  if note.key == "host.sessionCopy" && note.params.get("machine").is_none_or(|m| m.trim().is_empty()) {
    return tp("host.sessionCopy", &[("machine", &t("host.sessionCopyAnother"))]);
  }
  if note.params.is_empty() {
    return t(&note.key);
  }
  let pairs: Vec<(&str, &str)> = note.params.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
  tp(&note.key, &pairs)
}

impl SessionManager {
  fn keep_empty(&self, cur: &AcpSession, agent: &str, account: Option<&str>, cwd: &str) -> bool {
    if cur.agent != agent || cur.cwd != cwd || !empty(cur) {
      return false;
    }
    // A CLI without resume/load cannot refresh in place. A newer probe for this exact login still
    // lets New Chat replace its empty session. Never hold the manager lock across a session lock.
    let model = self.state.lock().probed.get(agent)
      .filter(|p| p.account_id.as_deref() == account)
      .and_then(|p| p.controls.options.iter().find(|o| is_model_control(o))).cloned();
    let c = cur.core.lock();
    if c.account_id.as_deref() != account {
      return false;
    }
    match c.status {
      // A refresh already claimed the session or is waiting for its picks. Let it finish.
      SessionStatus::Starting => true,
      SessionStatus::Ready if c.picks.adopt_pending || !c.picks.values.is_empty() => true,
      SessionStatus::Ready => !c.adapter_stale && !model.is_some_and(|m| models_added(cur.vendor, &c.state.controls, &m)),
      _ => false,
    }
  }

  pub(super) async fn session_op<'a>(&'a self, id: &'a str) -> SessionOp<'a> {
    loop {
      let pending = {
        let mut st = self.state.lock();
        match st.loading.entry(id.to_owned()) {
          std::collections::hash_map::Entry::Occupied(entry) => entry.get().clone(),
          std::collections::hash_map::Entry::Vacant(entry) => {
            let (done, rx) = tokio::sync::watch::channel(false);
            entry.insert(rx);
            return SessionOp { manager: self, id, done };
          }
        }
      };
      let mut pending = pending;
      let _ = pending.wait_for(|done| *done).await;
    }
  }

  /// With no session (or a gone one) start a new one; otherwise bring its session live
  pub async fn ensure_active_for(self: &Arc<Self>, v: &Arc<Viewer>) {
    let active = v.active_id();
    if let Some(id) = &active
      && self.has_view(id)
    {
      return;
    }
    match active {
      Some(id) => self.select_session_for(v, &id).await,
      None if v.state.lock().empty => {}
      // A project shell with no project yet shows its empty state instead (`folder_for`)
      None if self.folder_for(Some(v), None).is_none() => {}
      None => {
        if let Err(e) = self.new_session_for(v, None, None, None, None).await {
          self.log(&format!("new session failed: {e}"));
        }
      }
    }
  }

  /// The folder a new session asked with `cwd` / `category` names, if any: a project shell's "new in this category"
  /// starts in the category's project
  pub(super) fn category_folder(&self, v: Option<&Viewer>, cwd: Option<String>, category: Option<&String>) -> Option<String> {
    cwd.or_else(|| {
      let id = category.filter(|_| self.projects_of(v))?;
      self.state.lock().categories.categories.iter().find(|c| &c.id == id).map(|c| c.cwd.clone())
    })
  }

  /// Where `new_session_for` would start a session asked with `cwd` / `category`, before checking the folder
  pub(super) fn new_session_folder(&self, v: &Viewer, cwd: Option<String>, category: Option<&String>) -> Option<String> {
    self.folder_for(Some(v), self.category_folder(Some(v), cwd, category))
  }

  pub fn new_session_for<'a>(
    self: &'a Arc<Self>,
    v: &'a Arc<Viewer>,
    agent: Option<String>,
    account: Option<String>,
    category: Option<String>,
    cwd: Option<String>,
  ) -> BoxFuture<Result<()>> {
    self.start_session_for(v, agent, account, category, cwd, None)
  }

  pub(super) fn start_session_for<'a>(
    self: &'a Arc<Self>, v: &'a Arc<Viewer>, agent: Option<String>, account: Option<String>, category: Option<String>, cwd: Option<String>, draft: Option<TurnSettings>,
  ) -> BoxFuture<Result<()>> {
    let me = self.clone();
    let v = v.clone();
    Box::pin(async move {
      let explicit = me.category_folder(Some(&v), cwd, category.as_ref());
      let explicit = match explicit {
        Some(dir) => Some(me.check_folder(&dir, "host.folderMissing").await?),
        None => None,
      };
      let Some(cwd) = me.folder_for(Some(&v), explicit) else {
        return Err(anyhow!(t("host.noProject")));
      };
      let id = agent.unwrap_or_else(|| me.default_agent());
      // A folder on an SSH host starts a session here only for an agent routed locally (`runs_here_on_ssh`). Any other
      // starts in the host's engine (`host_action`), and one that got this far found no engine there to ask: it never
      // falls back to this machine's login
      if let Some(f) = acpira_shared::remote::parse_remote_folder(&cwd)
        && !me.runs_here_on_ssh(&id, &f.alias).await
      {
        let name = me.registry().try_get(&id).map(|d| d.name.clone()).unwrap_or_else(|| id.clone());
        return Err(anyhow!(tp("host.remoteBuiltinOnly", &[("agent", &name), ("host", &f.alias)])));
      }
      let acc = if me.deps.accounts.as_ref().is_some_and(|a| a.supports(&id)) { account.or_else(|| me.default_account(&id)) } else { None };
      // "New session in this category": filed on the session itself before anything awaits, so a switch made while it
      // spawns can never move the filing onto whichever session the viewer shows by then
      let category = me.category_for(category, &cwd).flatten();
      // A draft awaits the id of the chat it creates; reusing the previous empty chat returns no new id.
      if draft.is_none() && let Some(cur) = me.current(&v)
        && me.keep_empty(&cur, &id, acc.as_deref(), &cwd)
      {
        cur.sent_by(&v.sent_from());
        cur.set_last_wire(v.wire());
        if category.is_some() {
          cur.set_category(category);
        }
        return Ok(());
      }
      me.drop_empty_current(&v).await;
      // Starting over in the same chat (another agent) just took its folder along with the empty session it left
      if me.is_chat(&cwd) {
        tokio::fs::create_dir_all(&cwd).await?;
      }
      me.register_project(Some(&v), &cwd).await;
      // Inheritable settings are snapped before the session starts spawning
      let mut last = me.last_settings(&id).unwrap_or_default();
      let mut held = last.clone();
      if let Some(draft) = &draft {
        held.config.extend(draft.config.clone());
        if draft.mode_id.is_some() { held.mode_id.clone_from(&draft.mode_id); }
      }
      let known = me.known_start_controls(&id, Some(&held)).await;
      // A model-only draft pick inherits that model's parameters, not the default model's. Keep the old model
      // id in the comparison baseline so the confirmed switch is still remembered as a manual pick.
      if let Some(draft) = &draft
        && let Some(model) = known.options.iter().find(|c| acpira_shared::model_shapes::is_model_control(c))
        && let Some(pick) = draft.config.get(&model.id).filter(|v| last.config.get(&model.id) != Some(*v))
        && let Some(offered) = acpira_shared::model_shapes::offered_model(model, pick)
        && let Some(memory) = me.model_memory_arc(&id)
        && let Some(params) = memory.picks.get(offered).or_else(|| memory.picks.get(pick))
      {
        if let Some(previous) = last.config.get(&model.id).and_then(|m| memory.picks.get(m)) {
          last.config.retain(|k, _| !previous.contains_key(k));
        }
        last.config.extend(params.clone());
        held.config.clone_from(&last.config);
        held.config.extend(draft.config.clone());
      }
      let s = AcpSession::fresh(&id, &cwd, me.session_deps(), acc);
      // Started from a page, it reads the settings of the page's machine from its first request
      s.sent_by(&v.sent_from());
      s.set_last_wire(v.wire());
      s.adopt_sender();
      if category.is_some() {
        s.set_category(category);
      }
      s.preview_controls(&known, Some(&held));
      // Held even with nothing remembered: a pick made while the session starts then waits for the replay instead of
      // being dropped
      s.hold_settings(&held);
      me.state.lock().live.insert(s.id.clone(), s.clone());
      me.set_active(&v, Some(s.id.clone()));
      me.process_change(&s.id);
      s.emit("session.created", || serde_json::json!({ "how": "new" }));
      s.start().await;
      // Record the freshly-fetched configOptions so they supersede any older probe and survive an empty-session drop
      me.note_session_controls(&s);
      // The holds override the inherited values. Their differences (including later clicks) are remembered as picks.
      let picked = s.adopt_controls(last).await;
      me.remember_picked(&s, &picked);
      Ok(())
    })
  }

  /// A viewer's session that hasn't said a word yet is replaced directly, never left as an empty entry (local or SSH host)
  pub(super) async fn drop_empty_current(&self, v: &Viewer) {
    self.drop_empty_host_current(v, None);
    self.drop_empty_local_current(v).await;
  }

  /// Drop a local empty session currently shown only by `v`
  pub(super) async fn drop_empty_local_current(&self, v: &Viewer) {
    let Some(cur) = self.current(v) else { return };
    if !empty(&cur) || !self.viewers_on(&cur.id, Some(v)).is_empty() {
      return;
    }
    self.forget(&cur.id);
    self.state.lock().index.retain(|x| x.id != cur.id);
    self.deps.store.remove(&cur.id).await;
    self.save_index();
    self.remove_chat_folder(&cur.cwd, true).await;
  }

  pub fn select_session_for<'a>(self: &'a Arc<Self>, v: &'a Arc<Viewer>, id: &'a str) -> BoxFuture<()> {
    let me = self.clone();
    let v = v.clone();
    let id = id.to_owned();
    Box::pin(async move {
      if acpira_shared::plugins::is_plugin_view_id(&id) {
        let previous = v.active_id();
        me.select_plugin_view(&v, &id, previous).await;
        return;
      }
      if !is_session_id(&id) {
        return;
      }
      // A host's own session (`hosts.rs`): its view comes from the host's engine, a page's pick or a restored one alike
      let previous = v.active_id();
      me.set_active(&v, Some(id.clone()));
      if me.open_on_host(&v, &id).await {
        return;
      }
      let _op = me.session_op(&id).await;
      // A delete may have rehomed this viewer while this pick waited. Never reopen its trashed record afterwards.
      if v.active_id().as_deref() != Some(id.as_str()) {
        return;
      }
      if me.state.lock().trash.contains_key(&id) {
        v.emit(HostMsg::SessionUnavailable { id: id.clone(), reason: me.record_load_message(&id, &RecordLoadError::Missing) });
        me.set_active(&v, previous.filter(|old| old != &id));
        return;
      }
      if let Some(live) = me.live(&id) {
        v.emit(live.view_msg());
        me.emit_sessions();
        return;
      }
      // Already mirrored for another viewer (or this one a moment ago): its poll keeps this one current too. The owner's
      // pushed view when there is one, as `emit_session` sends it
      if let Some(mirror) = me.mirror_of(&id) {
        // Still waiting for the owner's first push: that push, or the grace's end, reaches this viewer too
        if !me.awaiting_first_push(&id) {
          v.emit(me.remote_msg(&id).unwrap_or_else(|| mirror.view_msg()));
        }
        me.emit_sessions();
        return;
      }
      me.load_session(&v, &id, previous).await;
    })
  }

  pub(super) fn prepare_copy_takeover(&self, record: &mut crate::store::record::SessionRecord) {
    record.copy_of = None;
    // The binding names a saved account of the machine the copy came from, an id this store never held: kept, every
    // start here stops on a credential that "went away" though this machine's own login works. Unbound, the session
    // starts on the account a new one would (`replace_removed_account`). A plugin's account keeps its id on every
    // machine and has its own replacement path
    if let Some(accounts) = &self.deps.accounts
      && record.account_id.as_deref().is_some_and(|id| crate::accounts::plugin_accounts::split_id(id).is_none() && accounts.get(id).is_none())
    {
      record.account_id = None;
    }
    let native = record.agent == crate::acp::agents::registry::SELF_AGENT_ID
      && record.acp_session_id.as_deref().filter(|sid| is_session_id(sid)).is_some_and(|sid| {
        self.deps.lease_root.join("agent/sessions").join(format!("{sid}.jsonl")).is_file()
      });
    if !native {
      record.acp_session_id = None;
      record.history_pending = !record.turns.is_empty();
      record.lineage_pending = false;
      record.history_context |= record.history_pending;
    }
  }

  /// Promote only on execution; an unavailable local CLI leaves the authoritative foreign record untouched. `sign_in`:
  /// the action signs in (a login, an account pick), which needs the agent process even when the start stops there.
  /// `takeover`: the user asked for the session, so a copy whose owner still works on it is promoted too
  pub(super) async fn promote_copy(self: &Arc<Self>, id: &str, sign_in: bool, takeover: bool) -> Result<()> {
    self.promote_copy_with(id, None, sign_in, takeover).await.map(|_| ())
  }

  /// Promote every copy whose promotion stopped on this agent's sign-in, now that it has a login: their queued prompts go
  pub(super) fn resume_stalled_copies(&self, agent: &str) {
    let ids: Vec<String> = self.state.lock().stalled_copies.iter().filter(|(_, (a, s))| a == agent && s.status == SessionStatus::AuthRequired).map(|(id, _)| id.clone()).collect();
    for id in ids {
      let Some(me) = self.me.upgrade() else { return };
      tokio::spawn(async move {
        if let Err(e) = me.promote_copy(&id, false, false).await {
          me.log(&format!("session {id}: promotion after sign-in failed: {e}"));
        }
      });
    }
  }

  /// Promote a foreign standby copy on execution. When triggered by a user send (`initial`), stage and enqueue that
  /// prompt onto the new `Starting` session before `start()` so pages show the sent message at once while the agent
  /// boots, then commit ownership before popping it for direct execution.
  pub(super) async fn promote_copy_with(self: &Arc<Self>, id: &str, initial: Option<PromotePrompt>, sign_in: bool, takeover: bool) -> Result<PromoteOutcome> {
    // Fast path for an already-live session (including one still in `Starting` under `load_session` or a concurrent
    // promotion): never block sends or follow-ups behind `session_op` while the agent is booting.
    if self.live(id).is_some() && !self.state.lock().deleting.contains_key(id) {
      return Ok(PromoteOutcome::NotCopy);
    }
    let _op = self.session_op(id).await;
    if self.live(id).is_some() {
      return Ok(PromoteOutcome::NotCopy);
    }
    let Some(stamp) = self.deps.store.copy_header(id).await else { return Ok(PromoteOutcome::NotCopy) };
    if !stamp.copy_of.as_ref().is_some_and(|c| c.machine != crate::remote::host_store::this_machine().0)
      && !self.state.lock().copies.contains(id)
    {
      return Ok(PromoteOutcome::NotCopy);
    }
    let released = self
      .release_feed_header(id, stamp.copy_of.as_ref(), &stamp.cwd, &stamp.agent, takeover)
      .await?;
    let owner = stamp.copy_of.map(|o| o.machine);
    let pin = match self.leases.claim(id) {
      crate::store::session_lease::Claim::Held(pin) => pin,
      crate::store::session_lease::Claim::Elsewhere => {
        self.state.lock().copies.remove(id);
        if let Some(record) = self.deps.store.load(id).await {
          self.start_mirror(id, record, Some(ViewNote::plain("host.sessionElsewhere")), true);
        }
        return Err(anyhow!(t("host.sessionBusyElsewhere")));
      }
      crate::store::session_lease::Claim::Failed(e) => return Err(anyhow!(e)),
    };
    let hold = LeaseHold { leases: &self.leases, id, pin };
    // Read once more after taking the lease: another local engine may have promoted it while this one waited.
    let mut record = self.deps.store.load_detailed(id).await.map_err(|e| anyhow!(e.detail()))?;
    // The owner still works on it: an agent started here would work on the same folder beside the owner's. Read under
    // the lease, which keeps the owner's next copy out until this promotion is decided
    if !takeover && let Some(note) = copy_running_note(&record) {
      return Err(anyhow!(render_view_note(&note)));
    }
    if released.is_some() && owner.as_ref() != record.copy_of.as_ref().map(|o| &o.machine) { return Err(anyhow!(t("host.sessionBusyElsewhere"))); }
    let mut settings = capture_turn_settings(&record.controls);
    if let Some(picks) = self.state.lock().copy_picks.get(id) {
      if picks.mode_id.is_some() { settings.mode_id = picks.mode_id.clone(); }
      settings.config.extend(picks.config.clone());
    }
    let old_native = (record.agent == crate::acp::agents::registry::SELF_AGENT_ID)
      .then(|| record.acp_session_id.clone())
      .flatten()
      .filter(|sid| is_session_id(sid));
    self.prepare_copy_takeover(&mut record);
    let prior_journal = self.recover_handover_journal(id, &record.turns).await;
    let s = AcpSession::new(record, self.session_deps());
    s.hold_settings(&settings);
    // What an earlier stalled promotion queued goes first; with it ahead, the new prompt is not taken out below and the
    // queue sends them in order once the agent is ready
    let stalled = self.state.lock().stalled_copies.remove(id);
    if let Some((_, stall)) = stalled {
      s.restore_queue(stall.queue);
    }
    let had_live_release = released.is_some();
    let combined_released = super::hosts::merge_handover_queues(
      prior_journal,
      released.unwrap_or_default(),
    );
    for q in &combined_released {
      let drafts = crate::acp::session::attachments::restore_drafts(id, &q.attachments, &self.deps.store).await?;
      s.enqueue_with_id(Some(q.id.clone()), q.text.clone(), drafts, None).await;
    }
    let queued_id = match initial {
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
    {
      let mut st = self.state.lock();
      st.copies.remove(id);
      st.copy_picks.remove(id);
      st.mirrors.remove(id);
      st.pending_copies.insert(id.to_owned());
      st.live.insert(id.to_owned(), s.clone());
    }
    self.sync_feed(id);
    self.emit_session(&s);
    // With a prompt to send (this one, or one a stalled promotion kept) the list shows it working from here on: a
    // promotion that stalls then reads as work that failed, which is how a peer's plugins hear of it (`attention_edges`)
    self.emit_sessions();
    s.start().await;
    self.note_session_controls(&s);
    s.adopt_controls_held(settings).await;
    self.sync_leases();
    if !sign_in && !had_live_release && s.status() != SessionStatus::Ready {
      self.stall_copy(id, &s);
      drop(hold);
      self.sync_leases();
      // Followed again from the record the owner keeps copying here, the failure and the queued prompts on top
      if let Some(record) = self.deps.store.load(id).await {
        self.start_mirror(id, record, None, false);
      }
      self.emit_sessions();
      drop(_op);
      return Ok(PromoteOutcome::Done);
    }
    if s.status() == SessionStatus::Ready || had_live_release {
      if let Some(old) = old_native.filter(|old| s.acp_session_id().as_deref() != Some(old.as_str())) {
        let dir = self.deps.lease_root.join("agent/sessions").join(&old);
        let _ = tokio::fs::remove_file(dir.join(".sync.jsonl")).await;
        let _ = tokio::fs::remove_dir(dir).await;
      }
      // Persist the local queue journal BEFORE committing ownership or clearing `handover-<id>.json` so a crash or a
      // deferred `unflushed_promotions` retry in `dispatch.rs` never loses unexecuted transferred prompts.
      if !combined_released.is_empty() {
        self.write_local_queue_journal(id, &combined_released).await?;
      }
      s.mark_owned();
      // Keep `unflushed_promotions`, `pending_copies`, and execution holds in place until `store.flush` commits
      // `copy_of = None` on disk (`process_change` never clears `unflushed_promotions` on Ready).
      self.state.lock().unflushed_promotions.insert(id.to_owned());
      self.deps.store.flush(s.clone()).await?;
      {
        let mut st = self.state.lock();
        st.unflushed_promotions.remove(id);
        st.pending_copies.remove(id);
      }
      self.clear_handover_journal(id).await;
      self.process_change(id);
    }
    let taken = s.release_holds_and_take(queued_id.as_deref());
    if taken.is_none() && s.status() != SessionStatus::Ready {
      self.emit_session(&s);
      self.emit_sessions();
    }
    drop(hold);
    drop(_op);
    Ok(match taken {
      Some(entry) => PromoteOutcome::RunPrompt(s, entry),
      None => PromoteOutcome::Done,
    })
  }

  /// Give a copy back after its promotion stopped before Ready. Held here, its lease made the host refuse every copy the
  /// owner sent meanwhile, so viewers sat on a stale transcript behind the sign-in card while the owner went on: the
  /// session closes and lets the lease go, and the standby shows the failure and keeps the queued prompts instead. Its
  /// saves stay off (`pending_copies`) until the agent process has closed
  fn stall_copy(self: &Arc<Self>, id: &str, s: &Arc<AcpSession>) {
    let _ = s.release_holds_and_take(None);
    let stall = s.take_stall();
    {
      let mut st = self.state.lock();
      st.live.remove(id);
      st.copies.insert(id.to_owned());
      st.stalled_copies.insert(id.to_owned(), (s.agent.to_string(), stall));
    }
    if let Some(pin) = s.drop_lease() {
      self.leases.release(id, pin);
    }
    let (_, closing) = s.shutdown();
    let me = self.clone();
    let id = id.to_owned();
    tokio::spawn(async move {
      if let Some(f) = closing {
        f.await;
      }
      let mut st = me.state.lock();
      // A promotion started meanwhile owns the flag now
      if !st.live.contains_key(&id) {
        st.pending_copies.remove(&id);
      }
    });
  }

  async fn load_session(self: &Arc<Self>, v: &Arc<Viewer>, id: &str, previous: Option<String>) {
    // An idle release still closing this session's old agent process: a new one must not resume the native session
    // while the old one may still write to it
    let closing = self.state.lock().closing.get(id).cloned();
    if let Some(mut rx) = closing {
      let _ = rx.wait_for(|done| *done).await;
    }
    // Claimed before the record is read and held until the agent is up: another engine can neither start a turn on the
    // session between this look and the restore, nor finish one after the read and leave a stale running turn here
    let claim = self.leases.claim(id);
    // Not taken: the session is shown read-only (no agent, no saves) and opens once the lease can be had
    let refused = match &claim {
      Claim::Held(_) => None,
      Claim::Elsewhere => Some((ViewNote::plain("host.sessionElsewhere"), true)),
      Claim::Failed(e) => {
        self.log(&format!("session {id}: lease failed: {e}"));
        Some((ViewNote::with_params("host.sessionLeaseFailed", [("error", e.clone())]), false))
      }
    };
    let pin = match claim {
      Claim::Held(pin) => pin,
      _ => 0,
    };
    let hold = LeaseHold { leases: &self.leases, id, pin };
    let record = match self.deps.store.load_detailed(id).await {
      Ok(record) => record,
      Err(error) => {
        let missing = error.is_missing();
        let listed = self.state.lock().index.iter().any(|s| s.id == id);
        // A session this engine does not list was never stored here as far as it knows (a link copied from another
        // machine or remote host, which a shell hands over when it cannot read the catalogue itself): said so plainly,
        // and the viewer goes back to what it showed, as when a shell answers the link itself
        if missing && !listed {
          self.log(&format!("session {id}: not stored here"));
          (self.deps.toast)("error", &t("sessionLink.notHere"));
          v.emit(HostMsg::SessionUnavailable { id: id.to_owned(), reason: t("sessionLink.notHere") });
          match previous.filter(|old| old != id) {
            Some(old) if v.active_id().as_deref() == Some(id) => self.set_active(v, Some(old)),
            _ => self.rehome(id).await,
          }
          return;
        }
        self.notify_record_load_failure(id, &error);
        // Before the viewer is moved on: the page still waiting for this session learns why it never comes
        v.emit(HostMsg::SessionUnavailable { id: id.to_owned(), reason: self.record_load_message(id, &error) });
        if missing {
          self.state.lock().index.retain(|s| s.id != id);
          self.emit_sessions();
          self.save_index();
          self.rehome(id).await;
        } else if v.active_id().as_deref() == Some(id) {
          self.set_active(v, previous.filter(|old| old != id));
        }
        return;
      }
    };
    if self.live(id).is_some() {
      return;
    }
    // A foreign copy stays process-free and follows its source until a local execution asks to take over.
    if record.copy_of.as_ref().is_some_and(|c| c.machine != crate::remote::host_store::this_machine().0) && refused.is_none() {
      self.state.lock().copies.insert(id.to_owned());
      self.start_mirror(id, record, None, false);
      return;
    }
    // Another engine is mid-turn on this session (or holds it while draining): starting an agent here would race it
    if let Some((note, elsewhere)) = refused {
      // Startup's account scan is asynchronous. Learn this login's lock state before a mirror can request handover.
      if elsewhere
        && let Some(accounts) = &self.deps.accounts
      {
        accounts.check_locks(Some(&record.agent)).await;
      }
      self.start_mirror(id, record, Some(note), elsewhere);
      return;
    }
    // The record's own controls are this session's choices. session/resume and session/load answer with the agent's
    // defaults (claude-agent-acp: Fable 5.1 Medium, Manual), and that answer must neither show nor reach the record:
    // held on screen through the restore, then replayed. Every reopen does this, not only one after an idle release in
    // this engine, since a restarted engine, a reloaded window or another engine's session has no such memory
    let settings = capture_turn_settings(&record.controls);
    let s = AcpSession::new(record, self.session_deps());
    s.hold_settings(&settings);
    self.restore_local_queue_journal(id, &s).await;
    self.state.lock().live.insert(id.to_owned(), s.clone());
    self.emit_session(&s);
    s.emit("session.opened", || serde_json::json!({}));
    s.start().await;
    self.note_session_controls(&s);
    // Also on a failed start: it releases the hold and the prompts it queued
    let picked = if self.hosts.pending_takeovers.lock().contains_key(id) {
      s.adopt_controls_held(settings).await
    } else {
      s.adopt_controls(settings).await
    };
    self.remember_picked(&s, &picked);
    // A draining engine keeps the lease of every live agent: synced before the load's own hold goes
    self.sync_leases();
    drop(hold);
  }
}
