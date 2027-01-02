//! A page's message: the session it targets, the read-only answers about it (edits, diffs, plans), and the dispatch
//! of every action to the code that runs it

use std::sync::Arc;

use anyhow::{Result, anyhow};

use acpira_shared::protocol::{EditTurnRequest, HostMsg, WebviewMsg};
use acpira_shared::transcript::*;

use super::{SessionManager, Viewer, is_forwarded, lower_first, session_id_of};
use crate::acp::session::errors::error_text;
use crate::acp::session::{AcpSession, SentFrom};
use crate::acp::vendors::Vendor;
use crate::i18n::{t, tp};
use crate::store::transcript_store::{UnreadOp, is_session_id};

pub(super) fn is_execution(m: &WebviewMsg) -> bool {
  use WebviewMsg as W;
  matches!(
    m,
    W::Send { .. }
      | W::Stop { .. }
      | W::Permission { .. }
      | W::Answer { .. }
      | W::PluginCard { .. }
      | W::PluginMenu { .. }
      | W::BuildPlan { .. }
      | W::SetMode { .. }
      | W::SetConfig { .. }
      | W::SelectAccount { .. }
      | W::Compact { .. }
      | W::Retry { .. }
      | W::RetryTurn { .. }
      | W::Reconnect { .. }
      | W::TakeOverSession { .. }
      | W::Dequeue { .. }
      | W::SendQueued { .. }
      | W::SteerQueued { .. }
      | W::EditQueued { .. }
      | W::Login { .. }
      | W::StopAsyncTask { .. }
      | W::StopCommand { .. }
      | W::Goal { .. }
  )
}

/// A message that sends the agent something, and the session it names (None: the page's current one). A steer counts:
/// when the turn it meant to join has ended it goes out as a turn of its own
fn turn_target(m: &WebviewMsg) -> Option<Option<&str>> {
  use WebviewMsg as W;
  match m {
    W::Send { session_id, .. } | W::Compact { session_id } | W::Retry { session_id } | W::RetryTurn { session_id } => Some(session_id.as_deref()),
    W::BuildPlan { session_id, .. }
    | W::SendQueued { session_id, .. }
    | W::SteerQueued { session_id, .. }
    | W::EditQueued { session_id, .. }
    | W::Goal { session_id, .. } => Some(Some(session_id)),
    _ => None,
  }
}

/// List edits of one session: written by whichever engine owns it, so forwarded there like its actions
pub(super) fn list_edit_target(m: &WebviewMsg) -> Option<&str> {
  use WebviewMsg as W;
  match m {
    W::RenameSession { id, .. } | W::PinSession { id, .. } | W::ArchiveSession { id, .. } | W::SetSessionCategory { id, .. } | W::DetachBranch { id, .. } => Some(id),
    _ => None,
  }
}

impl SessionManager {
  pub(super) fn current(&self, v: &Viewer) -> Option<Arc<AcpSession>> {
    v.active_id().and_then(|id| self.live(&id))
  }

  /// Session-targeted messages carry the id the webview was showing; only that session may take the action
  pub(super) fn target(&self, v: &Viewer, session_id: Option<&str>) -> Option<Arc<AcpSession>> {
    let Some(sid) = session_id else { return self.current(v) };
    let s = self.live(sid);
    if s.is_none() {
      self.log(&format!("action on session {} dropped: not live", sid.chars().take(8).collect::<String>()));
    }
    s
  }

  /// "Whoever sends decides": the next turn after a page sends something (a send, a retry, an edit sent again, ...)
  /// reads the built-in agent settings of the machine the page belongs to (`AcpSession::sent_by`)
  pub fn turn_sent_by(&self, v: &Viewer, session_id: Option<&str>) {
    let id = session_id.map(str::to_owned).or_else(|| v.active_id());
    if let Some(s) = id.and_then(|id| self.live(&id)) {
      s.sent_by(&v.sent_from());
      s.set_last_wire(v.wire());
    }
  }

  pub async fn edit_turn(self: &Arc<Self>, edit: EditTurnRequest) -> Result<()> {
    self.edit_turn_from(edit, &SentFrom::Unknown).await
  }

  /// An edit sends the turn again: like a send, the next turn reads the settings of the machine `from` (`turn_sent_by`)
  pub async fn edit_turn_from(self: &Arc<Self>, edit: EditTurnRequest, from: &SentFrom) -> Result<()> {
    if acpira_shared::plugins::is_plugin_view_id(&edit.session_id) {
      return Err(anyhow!(t("history.unavailable")));
    }
    self.promote_copy(&edit.session_id, false, false).await?;
    if let Some(result) = self.edit_on_host(&edit).await {
      return result;
    }
    if let Some(s) = self.live(&edit.session_id) {
      s.sent_by(from);
      return s.edit_turn(edit).await;
    }
    // Shown here while another engine owns it and pushes its view: the edit runs there, like a send or a stop
    let id = edit.session_id.clone();
    if self.state.lock().remote.get(&id).is_some_and(|r| r.parts.is_some()) {
      return self.forward(&id, &WebviewMsg::EditTurn { request_id: String::new(), edit }, from).await;
    }
    Err(anyhow!(t("history.unavailable")))
  }

  /// The whole files behind a diff a page was sent without them: the open session (or the read-only copy shown for it)
  /// holds them. A source the Storage tab slimmed away (`omitted` in the record) has no texts left: none is sent, so the page copies
  /// what it shows
  /// A source whose texts the record keeps as blobs (`store::diff_texts`) is read back from them
  pub async fn diff_source(self: &Arc<Self>, session_id: &str, tool_call_id: &str, nth: usize, subagent: Option<&str>) -> Option<DiffSource> {
    let s = self.live(session_id).or_else(|| self.mirror_of(session_id))?;
    let src = s.diff_source(tool_call_id, nth, subagent)?;
    if let Some(resolved) = self.deps.store.resolve_diff(session_id, src.clone()).await {
      return (!resolved.omitted).then_some(resolved);
    }
    // Background `.zst` diff-blob hydration after SSH takeover / remote fork may still be in flight: pull on demand.
    self.ensure_remote_diff_blobs(session_id, &s, &src).await;
    self.deps.store.resolve_diff(session_id, src).await.filter(|s| !s.omitted)
  }

  /// Whether a session open here (or shown as another engine's copy, or a host session's view held here) shows the
  /// file at `path` (`AcpSession::shows_file`)
  pub fn shows_file(&self, session_id: &str, path: &str) -> bool {
    match self.live(session_id).or_else(|| self.mirror_of(session_id)) {
      Some(s) => s.shows_file(path),
      None => self.host_shows_file(session_id, path),
    }
  }

  /// The session's context split (`acp::session::context`); a host session asks its host engine, and a local session
  /// not open here (another engine's copy, or one only on disk) is estimated from its transcript (`context_estimate.rs`)
  pub async fn session_context(&self, session_id: &str, detail: bool) -> Option<acpira_shared::context::ContextReport> {
    if let Some(s) = self.live(session_id).or_else(|| self.mirror_of(session_id)) {
      return s.context_report(detail).await;
    }
    if let Some(report) = self.host_context(session_id, detail).await {
      return report;
    }
    let record = self.deps.store.load_detailed(session_id).await.ok()?;
    let known = record_known(self.registry(), &record).await;
    crate::acp::session::context_estimate::report_with(&record.turns, record.usage.as_ref(), detail, known.as_ref())
  }

  pub async fn session_context_item(&self, session_id: &str, rev: &str, id: &str) -> Option<acpira_shared::context::ContextContent> {
    if let Some(s) = self.live(session_id).or_else(|| self.mirror_of(session_id)) {
      return s.context_item(rev, id).await;
    }
    if let Some(content) = self.host_context_item(session_id, rev, id).await {
      return content;
    }
    let record = self.deps.store.load_detailed(session_id).await.ok()?;
    let known = if id.starts_with("summary") || id.starts_with(crate::acp::session::context_estimate::DOC_PREFIX) { record_known(self.registry(), &record).await } else { None };
    if let Some(doc) = crate::acp::session::context_estimate::doc_content(known.as_ref(), id).await {
      return Some(doc);
    }
    crate::acp::session::context_estimate::content(&record.turns, record.usage.as_ref(), rev, id, known.as_ref())
  }

  pub async fn session_context_raw(&self, session_id: &str) -> Result<Option<acpira_shared::context::ContextRaw>, String> {
    if let Some(s) = self.live(session_id) {
      return s.context_raw().await;
    }
    if let Some(raw) = self.host_context_raw(session_id).await {
      return raw;
    }
    Ok(None)
  }

  /// The files the session's own edits touched with their text before its first edit of each (`AcpSession::edit_bases`);
  /// empty for a session that is neither open here nor shown as another engine's copy
  pub async fn edit_bases(self: &Arc<Self>, session_id: &str) -> Vec<(String, Option<String>)> {
    let Some(s) = self.live(session_id).or_else(|| self.mirror_of(session_id)) else { return vec![] };
    let mut out = vec![];
    for (path, src) in s.edit_bases() {
      let base = match src {
        Some(src) => {
          let resolved = match self.deps.store.resolve_diff(session_id, src.clone()).await {
            Some(r) => Some(r),
            None => {
              self.ensure_remote_diff_blobs(session_id, &s, &src).await;
              self.deps.store.resolve_diff(session_id, src).await
            }
          };
          resolved.filter(|s| !s.omitted).map(|s| s.old_text)
        }
        None => None,
      };
      out.push((path, base));
    }
    out
  }

  /// On-demand fallback for `.zst` diff-text blobs still hydrating in the background after an SSH takeover or remote fork.
  /// Checks any tracked remote diff source and `session_id` itself first before falling back to `forked_from` ancestry,
  /// so post-fork edits on a taken-over child session find their blobs under `session_id` rather than only the ancestor.
  async fn ensure_remote_diff_blobs(self: &Arc<Self>, session_id: &str, s: &crate::acp::session::AcpSession, src: &DiffSource) {
    if !src.in_blobs() {
      return;
    }
    let names: Vec<String> = [src.old_blob.clone(), src.new_blob.clone()].into_iter().flatten().collect();
    if names.is_empty() {
      return;
    }
    let missing_here = || -> Vec<String> {
      names
        .iter()
        .filter(|n| !self.deps.store.blob_path(session_id, n).is_some_and(|p| p.is_file()))
        .cloned()
        .collect()
    };
    let before_missing = missing_here();
    if before_missing.is_empty() {
      return;
    }
    // 1. Tracked background remote hydration origin (supports chained remote -> local forks too)
    let tracked = self
      .hosts
      .pending_diffs
      .lock()
      .get(session_id)
      .map(|(r, remote_src, _)| (r.clone(), remote_src.clone()));
    if let Some((run, remote_src)) = tracked {
      let landed = self.ensure_host_blobs_batch(&run, &remote_src, &before_missing).await;
      if remote_src != session_id && !landed.is_empty() {
        let list: Vec<String> = landed.into_iter().collect();
        let _ = self.deps.store.copy_blobs_batch(&remote_src, session_id, &list).await;
      }
    }
    let rem = missing_here();
    let host_run = (!rem.is_empty())
      .then(|| acpira_shared::remote::parse_remote_folder(&s.cwd))
      .flatten()
      .and_then(|folder| self.hosts.runs.lock().get(&folder.alias).cloned());
    if let Some(run) = host_run {
      // 2. Check `session_id` itself on the SSH host first (covers post-fork edits made before same-id takeover)
      let _ = self.ensure_host_blobs_batch(&run, session_id, &rem).await;
      let rem = missing_here();
      if !rem.is_empty() {
        // 3. Fall back to `forked_from.session_id` on the SSH host
        let origin = s.core.lock().lineage.forked_from.as_ref().map(|f| f.session_id.clone());
        if let Some(src_id) = origin.filter(|o| o != session_id) {
          let landed = self.ensure_host_blobs_batch(&run, &src_id, &rem).await;
          if !landed.is_empty() {
            let to_link: Vec<String> = landed.into_iter().collect();
            let _ = self.deps.store.copy_blobs_batch(&src_id, session_id, &to_link).await;
          }
        }
      }
    }
    if missing_here().len() < before_missing.len() {
      self.deps.store.notify_blobs_written(session_id, &s.cwd);
    }
  }

  pub fn plan_document(&self, session_id: &str, plan_id: &str) -> Option<PlanDocumentBlock> {
    self.live(session_id)?.plan_document(plan_id)
  }

  pub async fn handle_for(self: &Arc<Self>, v: &Arc<Viewer>, m: WebviewMsg) {
    // The requesting page owns the preview and the error. Never toast an intermediate SSH hop as well.
    if let WebviewMsg::RenameSession { seq: Some(seq), .. } = &m {
      let seq = *seq;
      let result = match self.host_action(v, &m).await {
        // A host with acknowledgements replies on the list view. Older hosts only push the updated list.
        Some(Ok(())) => return,
        Some(Err(e)) => Err(e),
        None => self.dispatch(v, m).await,
      };
      let error = result.err().map(|e| error_text(&e));
      if let Some(text) = &error {
        self.log(&format!("handle renameSession failed: {text}"));
      }
      v.emit(HostMsg::RenameSessionResult { seq, error });
      return;
    }
    let kind = format!("{m:?}").split([' ', '{', '(']).next().unwrap_or("").to_owned();
    let delete_request = match &m {
      WebviewMsg::DeleteSession { request_id, .. } => request_id.clone(),
      _ => None,
    };
    let moves = matches!(
      m,
      WebviewMsg::SelectSession { .. }
        | WebviewMsg::DeselectSession { .. }
        | WebviewMsg::NewSession { .. }
        | WebviewMsg::DeleteSession { .. }
        | WebviewMsg::ForkSession { .. }
        | WebviewMsg::DetachBranch { select: Some(true), .. }
        | WebviewMsg::TakeOverSession { .. }
    );
    // A stale picker (including an older SSH client) must not start an agent switched off on this machine.
    // Guard new requests only: selecting an existing session still opens its history.
    let done = if let WebviewMsg::NewSession { agent: Some(id), .. } = &m
      && (self.deps.agent_prefs)().disabled.contains(id)
    {
      let reg = self.registry();
      let name = reg.try_get(id).map_or(id.as_str(), |d| d.name.as_str());
      Err(anyhow!("{name}: {}", t("settings.mcp.disabled")))
    } else if let WebviewMsg::PinSession { id, pinned } = m {
      let ids = super::branch_pins::targets(&self.raw_sessions(), &self.categories(), &id, pinned);
      let mut result = Ok(());
      for id in ids {
        result = self.route_action(v, WebviewMsg::PinSession { id, pinned }).await;
        if result.is_err() { break; }
      }
      result
    } else {
      self.route_action(v, m).await
    };
    // A viewer that moved off a host session lets its view there go
    if moves {
      self.prune_host_views();
    }
    if let Err(e) = done {
      let text = error_text(&e);
      self.log(&format!("handle {} failed: {text}", lower_first(&kind)));
      if let Some(request_id) = delete_request {
        v.emit(HostMsg::DeleteSessionResult { request_id, undo: false, error: Some(text.clone()) });
      }
      (self.deps.toast)("error", &text);
    }
  }

  async fn route_action(self: &Arc<Self>, v: &Arc<Viewer>, m: WebviewMsg) -> Result<()> {
    match self.host_action(v, &m).await {
      Some(r) => r,
      None => self.dispatch(v, m).await,
    }
  }

  pub(super) async fn dispatch(self: &Arc<Self>, v: &Arc<Viewer>, m: WebviewMsg) -> Result<()> {
    use WebviewMsg as W;
    let target_id = session_id_of(&m).or_else(|| v.active_id());
    if let Some(tid) = target_id.as_deref()
      && let Some(result) = self.dispatch_plugin_view(tid, &m)
    {
      return result;
    }
    if is_execution(&m) && target_id.as_deref().and_then(|id| self.live(id)).is_some_and(|s| s.handing_off.load(std::sync::atomic::Ordering::Acquire)) {
      return Err(anyhow!(t("host.sessionBusyElsewhere")));
    }
    if (is_execution(&m) || matches!(m, W::TakeOverSession { .. }))
      && let Some(tid) = target_id.as_deref()
    {
      if self.hosts.pending_takeovers.lock().contains_key(tid) {
        self.finish_pending_takeover(tid).await?;
      }
      if self.state.lock().unflushed_promotions.contains(tid)
        && let Some(live) = self.live(tid)
      {
        let _op = self.session_op(tid).await;
        if self.state.lock().unflushed_promotions.contains(tid) {
          self.deps.store.flush(live.clone()).await?;
          {
            let mut st = self.state.lock();
            st.unflushed_promotions.remove(tid);
            st.pending_copies.remove(tid);
          }
          self.clear_handover_journal(tid).await;
          let _ = live.release_holds_and_take(None);
          self.process_change(tid);
        }
      }
    }
    if (is_execution(&m) || matches!(m, W::CancelSubagent { .. })) && !matches!(m, W::TakeOverSession { .. })
      && let Some(id) = target_id.as_deref() && self.live(id).is_none()
      && let Some(result) = self.feed_action(v, id, &m).await
    {
      return result;
    }
    // Picker changes on standby stay process-free and survive later disk updates.
    if let Some(id) = target_id.as_deref().filter(|id| self.state.lock().copies.contains(*id)) {
      let pick = match &m {
        W::SetMode { id, .. } => Some((None, id.as_str(), None)),
        W::SetConfig { config_id, value, also, .. } => Some((Some(config_id.as_str()), value.as_str(), also.as_ref())),
        _ => None,
      };
      if let Some((config, value, also)) = pick {
        let _op = self.session_op(id).await;
        if let Some(s) = self.mirror_of(id) {
          s.standby_pick(config, value)?;
          // The parameters that ride along are picked the same way; one the copy does not hold is passed over
          let also: Vec<(&String, &String)> = also.into_iter().flatten().filter(|(key, v)| s.standby_pick(Some(key.as_str()), v.as_str()).is_ok()).collect();
          let mut st = self.state.lock();
          let picks = st.copy_picks.entry(id.to_owned()).or_default();
          match config {
            Some(key) => { picks.config.insert(key.to_owned(), value.to_owned()); }
            None => picks.mode_id = Some(value.to_owned()),
          }
          for (key, v) in also {
            picks.config.insert(key.clone(), v.clone());
          }
          drop(st);
          self.emit_session(&s);
          return Ok(());
        }
      }
    }
    if let W::Send { text, attachments, client_id, .. } = &m
      && let Some(id) = target_id.as_deref()
      && self.live(id).is_none()
    {
      match self
        .promote_copy_with(
          id,
          Some(super::open::PromotePrompt {
            text: text.clone(),
            attachments: attachments.clone(),
            client_id: client_id.clone(),
            from: v.sent_from(),
            wire: v.wire(),
          }),
          false,
          false,
        )
        .await?
      {
        super::open::PromoteOutcome::RunPrompt(s, entry) => {
          s.prompt(
            entry.text,
            vec![],
            false,
            Some(crate::acp::session::prompt::Staged { prepared: entry.prepared, edited: false, id: Some(entry.id), from_edit: false }),
            None,
          )
          .await;
          return Ok(());
        }
        super::open::PromoteOutcome::Done => return Ok(()),
        super::open::PromoteOutcome::NotCopy => {}
      }
    } else if is_execution(&m) && !matches!(m, W::SetMode { .. } | W::SetConfig { .. } | W::Stop { .. })
      && let Some(id) = target_id.as_deref()
    {
      // Signing in needs the agent process, so those keep a promotion that stops on sign-in. A takeover is the one
      // action that promotes a copy its owner still works on
      self.promote_copy(id, matches!(m, W::Login { .. } | W::SelectAccount { .. }), matches!(m, W::TakeOverSession { .. })).await?;
    }
    // Shown here read-only while another engine owns it and pushes its view: the action runs there
    if let Some(tid) = &target_id
      && is_forwarded(&m)
      && self.live(tid).is_none()
      && self.state.lock().remote.get(tid).is_some_and(|r| r.parts.is_some())
    {
      return self.forward(tid, &m, &v.sent_from()).await;
    }
    // A list edit (rename, pin, file) of a session another engine runs: that engine writes the record and announces the new
    // entry. An owner that cannot take it (off the bus, older) leaves the edit to the refusal below
    if let Some(id) = list_edit_target(&m)
      && self.live(id).is_none()
      && !self.state.lock().copies.contains(id)
      && self.bus.connected()
      && (self.mirror_of(id).is_some() || self.leases.held_elsewhere(id))
    {
      let forwarded = match &m {
        W::DetachBranch { id, select: Some(true) } => W::DetachBranch { id: id.clone(), select: None },
        _ => m.clone(),
      };
      if self.forward(id, &forwarded, &v.sent_from()).await.is_ok() {
        if let W::DetachBranch { id, select: Some(true) } = &m {
          self.select_session_for(v, id).await;
        }
        return Ok(());
      }
    }
    let valid = |id: &str| is_session_id(id);
    if let Some(id) = turn_target(&m) {
      self.turn_sent_by(v, id);
    }
    match m {
      W::Send { session_id, text, attachments, steer, client_id } => {
        if let Some(s) = self.target(v, session_id.as_deref())
          && s.claim_client_id(client_id.as_deref())
        {
          if steer == Some(true) {
            s.steer_prompt(text, attachments).await?;
          } else {
            s.prompt(text, attachments, false, None, None).await;
          }
        }
      }
      W::Stop { session_id, client_id } => {
        if let Some(s) = self.target(v, session_id.as_deref())
          && s.claim_client_id(client_id.as_deref())
        {
          s.cancel().await;
        }
      }
      W::Permission { session_id, block_id, option_id, client_id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
          && s.claim_client_id(client_id.as_deref())
        {
          s.resolve_permission(&block_id, &option_id);
        }
      }
      W::Answer { session_id, block_id, answers, images, skip, client_id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
          && s.claim_client_id(client_id.as_deref())
        {
          s.answer_questions_with(&block_id, &answers, images.as_ref(), skip == Some(true));
        }
      }
      W::PluginCard { session_id, card, op } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.plugin_card(&card, op).await;
        }
      }
      // A plugin's process may take its full time limit: off the message loop, answered to this page by id
      W::PluginCommand { id, session_id, name, arguments, attachments } => {
        let (s, v) = (valid(&session_id).then(|| self.live(&session_id)).flatten(), v.clone());
        tokio::spawn(async move {
          let outcome = match &s {
            Some(s) => s.run_plugin_command(&name, &arguments, Some(&attachments)).await,
            None => Some(Err(t("plugin.command.noSession"))),
          };
          let (result, error) = match outcome {
            None => (None, Some(tp("plugin.command.gone", &[("name", name.as_str())]))),
            Some(Ok(text)) => (Some(serde_json::json!({ "text": text })), None),
            Some(Err(e)) => (None, Some(e)),
          };
          v.emit(HostMsg::PluginCalled { id, result, error });
        });
      }
      W::PluginMenu { session_id, name, item } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.plugin_menu_pick(&name, &item);
        }
      }
      W::BuildPlan { session_id, plan_id, option_id, model } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.build_plan(&plan_id, model.map(|x| (x.config_id, x.value)), option_id).await?;
        }
      }
      // Remembered only once the session actually shows the mode
      W::SetMode { session_id, id } => {
        if let Some(s) = self.target(v, session_id.as_deref()) {
          s.select_mode(id.clone()).await?;
          if s.agent_controls().mode_id.as_deref() == Some(id.as_str()) {
            self.remember_mode(&s.agent, &id);
          }
        }
      }
      W::SetConfig { session_id, config_id, value, also } => {
        if let Some(s) = self.target(v, session_id.as_deref()) {
          self.pick_config(&s, config_id, value, also).await?;
        }
      }
      W::SelectSession { id } => self.select_session_for(v, &id).await,
      // Only the session the view shows: a deselect that lost the race with the next select leaves that one alone
      W::DeselectSession { id } => {
        if v.active_id().as_deref() == Some(id.as_str()) {
          self.set_active(v, None);
        }
      }
      // A chat (project shells): a fresh folder of its own, unfiled
      W::NewSession { agent, chat: Some(true), settings, .. } if self.projects_of(Some(v)) => {
        let dir = self.new_chat_folder().await?;
        self.start_session_for(v, agent, None, None, Some(dir), settings).await?
      }
      W::NewSession { agent, category, cwd, settings, .. } => self.start_session_for(v, agent, None, category, cwd, settings).await?,
      W::RenameSession { id, title, .. } => self.rename_session(&id, &title).await?,
      W::SuggestSessionTitle { request_id, id } => {
        let m = self.clone();
        let v = v.clone();
        tokio::spawn(async move {
          let msg = match m.suggest_session_title(&id).await {
            Ok(title) => HostMsg::SuggestSessionTitleResult { request_id, title: Some(title), error: None },
            Err(e) => HostMsg::SuggestSessionTitleResult { request_id, title: None, error: Some(error_text(&e)) },
          };
          v.emit(msg);
        });
      }
      W::DeleteSession { id, request_id } => {
        let undo = self.delete_record(&id).await?;
        self.clear_local_queue_journal(&id).await;
        if let Some(request_id) = request_id {
          v.emit(HostMsg::DeleteSessionResult { request_id, undo, error: None });
        }
        self.rehome(&id).await;
      }
      W::RestoreSession { id } => self.restore_session(&id).await?,
      W::PinSession { id, pinned } => self.pin_session(&id, pinned).await?,
      W::ArchiveSession { id, archived } => self.archive_session(&id, archived).await?,
      W::SetSessionUnread { id, unread } => self.set_unread(&id, unread),
      W::SetSessionCategory { id, category } => self.set_session_category(&id, category).await?,
      W::CategoryOp { op, file } => {
        self.category_op(&op).await?;
        if let (CategoryOp::Create { id, .. }, Some(session)) = (&op, file) {
          self.set_session_category(&session, Some(id.clone())).await?;
        }
      }
      // Unread marks are shared: cleared for every engine and window on the machine, and on the SSH hosts in remote run
      W::MarkAllRead => {
        {
          let mut st = self.state.lock();
          st.unread.clear();
          st.kept_unread.clear();
        }
        self.persist_unread(UnreadOp::Clear);
        self.mark_hosts_read();
        self.emit_sessions();
      }
      W::MoveSession { id, cwd, category } => self.move_session(Some(v), &id, cwd, category).await?,
      W::SideChat { session_id, request_id, op } => {
        if let Err(e) = self.side_chat(v, &session_id, &request_id, op).await {
          v.emit(HostMsg::SideChat { request_id, session: None, patch: None, error: Some(error_text(&e)) });
        }
      }
      W::ForkSession { session_id, turn_index, agent, branch } => self.fork_session(v, &session_id, turn_index, agent, branch.unwrap_or(false)).await?,
      W::DetachBranch { id, select } => {
        self.detach_branch(&id).await?;
        if select == Some(true) {
          self.select_session_for(v, &id).await;
        }
      }
      W::ObserveSubagent { session_id, subagent_id } => {
        if let Some(s) = self.live(&session_id) {
          // A restored Claude workflow agent without a process reads its sidechain log once (`workflow_logs.rs`)
          s.observe_subagent(&subagent_id);
          // Confirmed terminal rounds never resume; answer with the snapshot without taking a live observe slot.
          if s.is_subagent_terminal(&subagent_id)
            && let Some((msg, _)) = s.subagent_msg_if_newer(&subagent_id, None)
          {
            if v.state.lock().unobserve(&session_id, &subagent_id) {
              self.sync_node_subs();
            }
            v.emit(msg);
            return Ok(());
          }
        } else if self.feed_msg(&session_id).is_none()
          && !self.state.lock().remote.get(&session_id).is_some_and(|r| r.parts.is_some())
          && let Some(m) = self.mirror_of(&session_id)
          && m.is_subagent_terminal(&subagent_id)
          && let Some((msg, _)) = m.subagent_msg_if_newer(&subagent_id, None)
        {
          if v.state.lock().unobserve(&session_id, &subagent_id) {
            self.sync_node_subs();
          }
          v.emit(msg);
          return Ok(());
        }
        // Register the observer BEFORE reading the initial snapshot so no concurrent update between read and register is missed.
        let epoch = v.state.lock().observe(session_id.clone(), subagent_id.clone());
        // Run by another engine: its owner pushes the transcript (`bus_node_view`)
        self.sync_node_subs();
        let (current, terminal) = match self.live(&session_id) {
          Some(s) => (s.subagent_msg_if_newer(&subagent_id, None), s.is_subagent_terminal(&subagent_id)),
          // What the owner pushed already. The read-only copy's only when the owner does not push (off the bus): restored
          // from the record, it shows running work as cancelled under the live transcript's rev, which the page would
          // then keep over the owner's
          None if self.feed_msg(&session_id).is_some() => (None, false),
          None if self.state.lock().remote.get(&session_id).is_some_and(|r| r.parts.is_some()) => (
            self.pushed_node(&session_id, &subagent_id).map(|(turns, rev, running)| {
              (HostMsg::Subagent { session_id: session_id.clone(), subagent_id: subagent_id.clone(), rev, running, pending_blobs: false, turns: turns.into(), parts: None }, rev)
            }),
            false,
          ),
          None => match self.mirror_of(&session_id) {
            Some(m) => (m.subagent_msg_if_newer(&subagent_id, None), m.is_subagent_terminal(&subagent_id)),
            None => (None, false),
          },
        };
        if let Some((msg, rev)) = current {
          let key = (session_id, subagent_id);
          match epoch {
            Some(ep) => {
              if v.state.lock().record_subagent_rev(&key, rev, terminal, Some(ep)) {
                v.emit(msg);
              }
            }
            // Active observe slots are full: still answer with the current snapshot without evicting live observers.
            None => v.emit(msg),
          }
        }
      }
      W::UnobserveSubagent { session_id, subagent_id } => {
        if v.state.lock().unobserve(&session_id, &subagent_id) {
          self.sync_node_subs();
        }
      }
      W::CancelSubagent { session_id, subagent_id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.cancel_subagent(&subagent_id).await;
        }
      }
      W::StopAsyncTask { session_id, task_id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.stop_async_task(&task_id).await?;
        }
      }
      W::StopCommand { session_id, tool_call_id, subagent_id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.stop_command(&tool_call_id, subagent_id.as_deref()).await?;
        }
      }
      W::Goal { session_id, action, objective } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.control_goal(action, objective).await?;
        }
      }
      W::ImportNativeSession { agent, session_id, cwd, title, updated_at } => {
        self.import_native_session(v, &agent, &session_id, &cwd, title.as_deref(), updated_at.as_deref()).await
      }
      W::SelectAccount { session_id, id } => self.select_account(v, &id, session_id.as_deref()).await?,
      W::AddAccount { agent, via, .. } => self.add_account(v, &agent, via).await?,
      W::AddAccountKey { agent, key } => self.add_account_key(v, &agent, &key).await?,
      W::RemoveAccount { id, .. } => {
        if let Some(a) = &self.deps.accounts {
          let agent = a.get(&id).map(|acc| acc.agent);
          let was_plugin = crate::accounts::plugin_accounts::split_id(&id).is_some();
          a.remove(&id).await?;
          // Plugin removals already wake their live sessions via `on_rotated`; saved account removals migrate idle
          // sessions off the deleted credentials the same way
          if !was_plugin {
            for s in self.live_sessions().into_iter().filter(|s| s.account_id().as_deref() == Some(id.as_str())) {
              if s.status() == SessionStatus::AuthRequired && a.default_for(&s.agent).is_some() {
                tokio::spawn(async move {
                  let _ = s.reconnect().await;
                });
              } else {
                s.adapter_updated();
              }
            }
          }
          if let Some(agent) = agent {
            self.notify_account_catalog(&agent);
          }
        }
        self.pool.invalidate(None);
      }
      W::UnlockCredentials { agent, .. } => self.unlock_credentials(&agent).await?,
      W::RefreshQuota { agent, manual, session_id } => {
        let a = self.deps.accounts.clone();
        let l = self.deps.local_accounts.clone();
        let (ag1, ag2) = (agent.clone(), agent);
        let manual = manual.unwrap_or(false);
        tokio::join!(
          async move {
            if let Some(a) = a {
              // The account view is open: a login made in a terminal since shows up without a click
              a.sync_local(Some(&ag1)).await;
              if manual {
                // A renewed plan can add models without changing the login. Follow a successful manual
                // quota read with a fresh ACP probe, respecting the same cooldown and account binding.
                let account = match session_id.as_deref() {
                  Some(id) => self.live(id).filter(|s| s.agent == ag1 && s.vendor.account_catalog()).and_then(|s| s.account_id()),
                  None if Vendor::of(&ag1).account_catalog() => self.default_account(&ag1),
                  None => None,
                };
                let fetched = || a.get(account.as_deref()?).filter(|a| a.quota_issue.is_none())?.quota.map(|q| q.fetched_at);
                let before = fetched();
                a.refresh_quotas_manual(Some(&ag1)).await;
                if fetched().is_some_and(|at| Some(at) != before) {
                  self.probe_controls_for(&ag1, account.clone()).await;
                  if account == self.default_account(&ag1) {
                    self.notify_account_catalog(&ag1);
                  }
                }
              } else {
                a.refresh_quotas(Some(&ag1), false).await;
              }
            }
          },
          async move {
            if let Some(l) = l {
              if manual {
                l.refresh_manual(Some(&ag2)).await;
              } else {
                l.refresh(Some(&ag2), false).await;
              }
            }
          }
        );
      }
      W::Compact { session_id } => {
        if let Some(s) = self.target(v, session_id.as_deref()) {
          s.compact(false).await?;
        }
      }
      W::Retry { session_id } => {
        if let Some(s) = self.target(v, session_id.as_deref()) {
          if let Some(a) = &self.deps.accounts {
            a.sync_local(Some(&s.agent)).await;
          }
          s.retry().await?;
        }
      }
      W::RetryTurn { session_id } => {
        if let Some(s) = self.target(v, session_id.as_deref()) {
          s.retry_turn().await?;
        }
      }
      W::Reconnect { session_id } => {
        if let Some(s) = self.target(v, session_id.as_deref()) {
          s.reconnect().await?;
        }
      }
      W::TakeOverSession { session_id, local } => {
        if local == Some(true) {
          return Ok(());
        }
        let id = session_id.clone().or_else(|| v.active_id());
        if let Some(id) = id.filter(|id| self.mirror_of(id).is_some_and(|m| m.can_take_over_elsewhere())) {
          self.take_over_elsewhere(&id).await?;
        } else if let Some(s) = self.target(v, session_id.as_deref()) {
          s.take_over().await?;
        }
      }
      W::Dequeue { session_id, id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.dequeue(&id);
          self.drop_local_queued_prompt(&session_id, &id).await;
        }
      }
      W::SendQueued { session_id, id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.send_queued(&id).await?;
        }
      }
      W::SteerQueued { session_id, id, client_id } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
          && s.claim_client_id(client_id.as_deref())
        {
          s.steer_queued(&id).await?;
        }
      }
      W::EditQueued { session_id, id, text, retained_attachments, attachments } => {
        if valid(&session_id)
          && let Some(s) = self.live(&session_id)
        {
          s.edit_queued(&id, text, retained_attachments, attachments).await?;
          self.sync_local_queued_prompt(&session_id, &s, &id).await;
        }
      }
      W::Login { session_id, method_id } => {
        let s = self.target(v, session_id.as_deref());
        self.login(s, method_id.as_deref()).await?;
      }
      W::InstallAgent { agent, install_node, .. } => self.install(&agent, install_node == Some(true)),
      W::CancelInstall { agent, .. } => self.installs.cancel(&agent),
      W::InstallInTerminal { agent, .. } => self.install_in_terminal(&agent),
      _ => {}
    }
    Ok(())
  }
}

/// A closed Claude session's split from Claude's own log (other agents have nothing to read without their process)
async fn record_known(
  registry: std::sync::Arc<crate::acp::agents::registry::AgentRegistry>,
  record: &crate::store::record::SessionRecord,
) -> Option<crate::acp::session::context_estimate::Known> {
  if record.agent.as_str() != "claude" {
    return None;
  }
  crate::acp::session::context::claude_known(registry, record.agent.clone(), record.cwd.clone(), record.acp_session_id.clone()?).await
}
