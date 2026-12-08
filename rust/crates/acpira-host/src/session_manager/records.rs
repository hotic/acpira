//! List edits and record changes: rename, pin, category, move, soft deletion with its undo, and the blobs and folder a
//! session's record names

use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde_json::Value;

use acpira_shared::protocol::{HostMsg, RawJson};
use acpira_shared::transcript::{AgentBlock, Turn};

use super::leases::LeaseHold;
use super::{SessionManager, TRASH_TTL, Trash, Viewer};
use crate::acp::local_run::LocalRun;
use crate::acp::session::AcpSession;
use crate::acp::transport::rpc::BoxFuture;
use crate::i18n::{t, tp};
use crate::limits::RENAME_MAX;
use crate::store::record::{RecordSource, SessionRecord};
use crate::store::transcript_store::{is_session_id, sort_index};
use crate::util::clip;

/// Maximum characters of conversation excerpt sent when generating a title on demand
const TITLE_EXCERPT_MAX: usize = 2400;
const TITLE_EXCERPT_HEAD: usize = 1400;
const TITLE_EXCERPT_TAIL: usize = 1000;
pub(crate) const SUGGEST_TITLE_SYSTEM: &str = "You name coding conversations. From the conversation excerpt, write a short title that says what the conversation is about: at most 7 words, or about 14 characters in Chinese or Japanese, in the language of the conversation. Reply with the title only: no quotes, no trailing punctuation, no explanation. Do not answer or continue the conversation.";

/// Conversation excerpt for model-generated session renaming: user prompts and assistant replies only (no tool output or
/// thinking), preserving the opening intent and the latest direction when the transcript is long
pub(crate) fn title_excerpt(turns: &[Turn]) -> Option<String> {
  let mut said: Vec<(bool, String)> = vec![];
  let mut push = |user: bool, raw: &str| {
    let body = raw.trim();
    if body.is_empty() {
      return;
    }
    match said.last_mut() {
      Some((u, b)) if *u == user => {
        b.push_str("\n\n");
        b.push_str(body);
      }
      _ => said.push((user, body.to_owned())),
    }
  };
  for turn in turns {
    match turn {
      Turn::User(u) if u.auto != Some(true) => push(true, &u.text),
      Turn::User(_) => {}
      Turn::Agent(a) => {
        for b in &a.blocks {
          match b {
            AgentBlock::Steer(s) => push(true, &s.text),
            AgentBlock::Text(t) => push(false, &t.markdown),
            _ => {}
          }
        }
      }
    }
  }
  if said.is_empty() {
    return None;
  }
  let joined = said
    .into_iter()
    .map(|(user, body)| format!("{}: {body}", if user { "User" } else { "Assistant" }))
    .collect::<Vec<_>>()
    .join("\n\n");
  if joined.chars().count() <= TITLE_EXCERPT_MAX {
    return Some(joined);
  }
  let head: String = joined.chars().take(TITLE_EXCERPT_HEAD).collect();
  let total = joined.chars().count();
  let tail: String = joined.chars().skip(total.saturating_sub(TITLE_EXCERPT_TAIL)).collect();
  Some(format!("{head}\n...\n{tail}"))
}

/// Entries `stage_file` keeps before it starts over
const STAGED_MAX: usize = 4096;

/// Whether moving a session of an agent from `old` to `new` strands its native session. A stand-in CLI's native session
/// belongs to the machine it was made for: one made in a stand-in folder keeps that folder's gate hook when it is resumed
/// in a local folder, where the host tools that replace the denied ones are gone, and one made in a local folder has no
/// gate on a host (docs/dev/local-run.md)
fn strands_native(local_run: Option<&LocalRun>, old: &str, new: &str) -> bool {
  let alias = |cwd: &str| acpira_shared::remote::parse_remote_folder(cwd).map(|f| f.alias);
  local_run.is_some_and(|l| l.stand().is_some()) && alias(old) != alias(new)
}

/// Leaves the native session behind: the next open starts a fresh one, and its first prompt hands it the retained history
fn drop_native(record: &mut SessionRecord) {
  record.acp_session_id = None;
  record.history_pending = !record.turns.is_empty();
  record.history_context |= record.history_pending;
}

impl SessionManager {
  /// Rename / pin: a live session mutates itself; one not loaded is patched on disk
  /// An event for the plugins' processes that no live session carries (the session may not be open here)
  fn plugin_event(&self, event: &str, data: impl FnOnce() -> Value) {
    if let Some(rt) = &self.deps.plugin_runtime {
      rt.emit(event, data);
    }
  }

  pub async fn rename_session(&self, id: &str, title: &str) -> Result<()> {
    if !is_session_id(id) {
      return Ok(());
    }
    let hold = self.hold_record(id).await?;
    let t = clip(title.trim(), RENAME_MAX);
    if t.is_empty() {
      return Ok(());
    }
    self.plugin_event("session.renamed", || serde_json::json!({ "session": id, "title": t }));
    if let Some(live) = self.live(id) {
      live.rename(&t);
      return self.save_now(live, hold).await;
    }
    self.patch_record(id, |r| {
      r.title = t;
      r.renamed = true;
    })
    .await
  }

  /// Generate a short title from the session's conversation using the built-in agent's fast/default model source
  pub async fn suggest_session_title(&self, id: &str) -> Result<String> {
    if !is_session_id(id) {
      return Err(anyhow!(t("session.suggestTitle.failed")));
    }
    let snap = self.snapshot(id).await?;
    let Some(excerpt) = title_excerpt(&snap.turns) else {
      return Err(anyhow!(t("session.suggestTitle.empty")));
    };
    let generated = acpira_agent::generate::generate(&self.deps.lease_root, None, SUGGEST_TITLE_SYSTEM, &excerpt, vec![], Some(512))
      .await
      .map_err(|e| {
        if e.contains("no model source") {
          anyhow!(t("session.suggestTitle.noModel"))
        } else {
          anyhow!(e)
        }
      })?;
    let Some(cleaned) = acpira_agent::title::clean(&generated.text) else {
      return Err(anyhow!(t("session.suggestTitle.failed")));
    };
    let title = clip(&cleaned, RENAME_MAX);
    if title.is_empty() {
      return Err(anyhow!(t("session.suggestTitle.failed")));
    }
    Ok(title)
  }

  /// The transcript a session's owner pushed for one of its subagents (a session shown here read-only)
  pub(super) fn pushed_node(&self, session: &str, node: &str) -> Option<(RawJson, i64, bool)> {
    self.state.lock().remote_nodes.get(&(session.to_owned(), node.to_owned())).map(|(rev, running, turns)| (turns.clone(), *rev, *running))
  }

  pub async fn pin_session(&self, id: &str, pinned: bool) -> Result<()> {
    if !is_session_id(id) {
      return Ok(());
    }
    let hold = self.hold_record(id).await?;
    if let Some(live) = self.live(id) {
      live.set_pinned(pinned);
      return self.save_now(live, hold).await;
    }
    self.patch_record(id, |r| {
      r.pinned = pinned.then_some(true);
      if pinned {
        r.category = None;
      }
    })
    .await
  }

  /// Archive `id` (left out of the list, kept on disk) or bring it back; pin and category stay for its return
  pub async fn archive_session(&self, id: &str, archived: bool) -> Result<()> {
    if !is_session_id(id) {
      return Ok(());
    }
    let hold = self.hold_record(id).await?;
    if let Some(live) = self.live(id) {
      live.set_archived(archived);
      return self.save_now(live, hold).await;
    }
    self.patch_record(id, |r| r.archived = archived.then_some(true)).await
  }

  /// File `id` under `category` (or take it out). A category of another project, or one gone meanwhile, is ignored
  pub async fn set_session_category(&self, id: &str, category: Option<String>) -> Result<()> {
    if !is_session_id(id) {
      return Ok(());
    }
    if let Some(res) = self.set_host_session_category(id, category.clone()).await {
      return res;
    }
    let hold = self.hold_record(id).await?;
    if let Some(live) = self.live(id) {
      let Some(category) = self.category_for(category, &live.cwd) else { return Ok(()) };
      live.set_category(category);
      return self.save_now(live, hold).await;
    }
    let categories = self.categories();
    self
      .patch_record(id, move |r| {
        let project = categories.project_of(&r.cwd);
        let fits = category.as_ref().is_none_or(|c| categories.categories.iter().any(|x| &x.id == c && x.cwd == project));
        if fits {
          if category.is_some() {
            r.pinned = None;
          }
          r.category = category;
        }
      })
      .await
  }

  /// A live session's edit written through now, while the edit still holds the lease (not on the debounce). A failed
  /// write is reported, and the lease stays with the retrying save: the edit is in memory and must not land after
  /// another engine took the session
  async fn save_now(&self, live: Arc<AcpSession>, hold: LeaseHold<'_>) -> Result<()> {
    match self.deps.store.flush(live.clone() as Arc<dyn RecordSource>).await {
      Ok(()) => Ok(()),
      Err(e) => {
        self.log(&format!("session {}: save failed ({e})", live.id));
        self.release_after_save(live, hold.keep());
        Err(anyhow!(tp("host.saveFailed", &[("error", &e.to_string())])))
      }
    }
  }

  async fn patch_record(&self, id: &str, patch: impl FnOnce(&mut SessionRecord)) -> Result<()> {
    let Some(mut r) = self.deps.store.load(id).await else { return Ok(()) };
    // Claiming the record takes the session from an owner still working on it, which only a takeover may do
    if let Some(note) = super::open::copy_running_note(&r) {
      return Err(anyhow!(note));
    }
    patch(&mut r);
    // A list edit claims the copied record without launching an agent; keep a synced built-in log resumable.
    if r.copy_of.is_some() {
      self.prepare_copy_takeover(&mut r);
      r.updated_at = crate::util::now_iso();
    }
    if let Err(e) = self.deps.store.flush(Arc::new(r.clone())).await {
      self.log(&format!("session {id}: save failed ({e})"));
      return Err(anyhow!(tp("host.saveFailed", &[("error", &e.to_string())])));
    }
    self.replace_summary(&r);
    if let Some(mirror) = self.mirror_of(id) {
      let mut shown = r.clone();
      self.apply_copy_picks(&mut shown);
      let replacement = self.standby_copy(shown, mirror.epoch);
      self.state.lock().mirrors.insert(id.to_owned(), replacement.clone());
      self.emit_session(&replacement);
    }
    // Open nowhere, so no engine announces it: the others read the list again
    self.bus.touch("index");
    Ok(())
  }

  /// Soft deletion with a 30-second undo window; viewers showing it move on
  pub async fn delete_session(self: &Arc<Self>, id: &str) -> Result<()> {
    self.delete_record(id).await?;
    self.rehome(id).await;
    Ok(())
  }

  /// Commit the deletion before navigation can start another agent. True means this engine holds the undo; a record
  /// already deleted elsewhere has no undo here, even though its stale list entry also goes away.
  pub(super) async fn delete_record(self: &Arc<Self>, id: &str) -> Result<bool> {
    if !is_session_id(id) {
      return Ok(false);
    }
    // A session still starting is not waited for: a reopen holds the operation below until its agent is up
    if let Some(live) = self.live(id) {
      live.abort_start();
    }
    // A repeated request waits for the same operation; it must neither confirm early nor delete an immediate undo again.
    let repeated = self.state.lock().deleting.contains_key(id);
    let op = self.session_op(id).await;
    let undo = self.state.lock().trash.contains_key(id);
    if repeated || undo {
      return Ok(undo);
    }
    let snapshot = self.sessions().into_iter().find(|s| s.id == id)
      .or_else(|| self.live(id).or_else(|| self.mirror_of(id)).map(|s| s.summary()));
    if let Some(summary) = snapshot {
      self.state.lock().deleting.insert(id.to_owned(), summary);
    }
    let hold = self.hold_deletion(id).await?;
    if let Some(live) = self.live(id) {
      live.cancel_for_handover().await;
      let until = tokio::time::Instant::now() + super::YIELD_SETTLE;
      while live.is_running() && tokio::time::Instant::now() < until {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
      }
      if live.is_running() {
        return Err(anyhow!(t("host.takeOverTimeout")));
      }
      if let Err(e) = self.deps.store.flush(live.clone() as Arc<dyn RecordSource>).await {
        self.release_after_save(live, hold.keep());
        return Err(anyhow!(tp("host.saveFailed", &[("error", &e.to_string())])));
      }
    }
    self.forget(id);
    self.sync_leases();
    let closing = self.state.lock().closing.get(id).cloned();
    if let Some(mut rx) = closing {
      let _ = rx.wait_for(|done| *done).await;
    }
    // Read only after taking the lease: this is the former owner's last record. A second deleting engine must not
    // arm a timer from its stale list entry when the first one has already moved the record to the trash.
    let sum = match self.deps.store.load_detailed(id).await {
      Ok(record) => Some(record.summary()),
      Err(error) if error.is_missing() => None,
      Err(error) => return Err(anyhow!(error.detail())),
    };
    self.deps.store.trash(id).await?;
    let undo = sum.is_some();
    if let Some(summary) = sum {
      let weak = self.me.clone();
      let tid = id.to_owned();
      let timer = tokio::spawn(async move {
        tokio::time::sleep(TRASH_TTL).await;
        let Some(m) = weak.upgrade() else { return };
        let _op = m.session_op(&tid).await;
        let gone = m.state.lock().trash.remove(&tid);
        if let Some(t) = gone {
          m.deps.store.remove(&tid).await;
          m.remove_chat_folder(&t.summary.cwd, false).await;
        }
      });
      self.state.lock().trash.insert(id.to_owned(), Trash { summary, timer: timer.abort_handle() });
    }
    {
      let mut st = self.state.lock();
      st.index.retain(|s| s.id != id);
      st.deleting.remove(id);
      for list in st.elsewhere.values_mut() {
        list.retain(|s| s.id != id);
      }
    }
    self.plugin_event("session.deleted", || serde_json::json!({ "session": id }));
    // Read by nobody any more; the other engines drop it from their lists now rather than on their next refresh
    self.mark_read(id);
    self.bus.touch("index");
    self.save_index();
    drop(hold);
    self.sync_leases();
    self.emit_sessions();
    // Rehoming can load a different record: release this operation before the caller confirms and navigates away.
    drop(op);
    Ok(undo)
  }

  /// Close a live session and drop every trace of it in memory; out of the live map first, so its dispose callback
  /// cannot write the record back
  pub(super) fn forget(&self, id: &str) {
    // The unread mark stays: it is the user's, shared by every engine, and outlives this engine's copy (a session handed to
    // another engine is just as unread there)
    // Keep the native-session lock until session/close and process exit, just like idle release. Undo can immediately
    // reopen the record in this or another engine, so releasing the lease at forget() would be too early.
    let close_pin = self.live(id).and_then(|_| match self.leases.claim(id) {
      crate::store::session_lease::Claim::Held(pin) => Some(pin),
      _ => None,
    });
    let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);
    let live = {
      let mut st = self.state.lock();
      st.was_running.remove(id);
      // Gone mid-turn: its Live Activity ends with it
      if let Some(state) = st.change_memo.remove(id).and_then(|m| m.live_state)
        && let Some(tell) = &self.deps.live
      {
        tell(acpira_shared::devices::LiveNote { session_id: id.to_owned(), state, ended: true });
      }
      st.node_watch.retain(|(sid, _), _| sid != id);
      st.was_busy.remove(id);
      st.was_waiting.remove(id);
      st.settle_seq.remove(id);
      st.health_seen.remove(id);
      st.dirty.remove(id);
      st.mirrors.remove(id);
      st.copies.remove(id);
      st.copy_picks.remove(id);
      st.pending_copies.remove(id);
      st.stalled_copies.remove(id);
      st.idle_since.remove(id);
      let live = st.live.remove(id);
      if live.is_some() {
        st.closing.insert(id.to_owned(), closed_rx);
      }
      live
    };
    if let Some(s) = live {
      if let Some(pin) = s.drop_lease() {
        self.leases.release(id, pin);
      }
      let (_, closing) = s.shutdown();
      let weak = self.me.clone();
      let id = id.to_owned();
      tokio::spawn(async move {
        if let Some(f) = closing {
          f.await;
        }
        if let Some(m) = weak.upgrade() {
          if let Some(pin) = close_pin {
            m.leases.release(&id, pin);
          }
          m.state.lock().closing.remove(&id);
        }
        let _ = closed_tx.send(true);
      });
    } else if let Some(pin) = close_pin {
      self.leases.release(id, pin);
    }
  }

  /// Viewers left on a session that is gone move to the newest one in scope, or a new session
  pub(super) fn rehome<'a>(self: &'a Arc<Self>, id: &'a str) -> BoxFuture<()> {
    let me = self.clone();
    let id = id.to_owned();
    Box::pin(async move {
      if me.state.lock().disposed {
        return;
      }
      for v in me.viewers_on(&id, None) {
        me.set_active(&v, None);
        match me.most_recent_except(v.shell.as_ref(), Some(&id)) {
          Some(next) => me.select_session_for(&v, &next).await,
          // A project shell whose last session went and that has no project left shows its empty state
          None if me.folder_for(Some(&v), None).is_none() => v.emit(HostMsg::NoSession),
          None => {
            if let Err(e) = me.new_session_for(&v, None, None, None, None).await {
              me.log(&format!("new session failed: {e}"));
            }
          }
        }
      }
    })
  }

  /// How an agent runs on this machine for a folder on an SSH host, whether or not a session of it is open
  fn local_run_of(&self, agent: &str) -> Option<LocalRun> {
    self.registry().try_get(agent).and_then(|d| d.local_run.clone()).or_else(|| crate::acp::local_run::builtin(agent))
  }

  /// Re-home a session into another project folder: `to` (a project the list shows), or this window's workspace folder
  /// without one. `category` files it under one of the destination project's categories in the same step; any other id
  /// leaves it unfiled there
  pub async fn move_session(self: &Arc<Self>, v: Option<&Viewer>, id: &str, to: Option<String>, category: Option<String>) -> Result<()> {
    if !is_session_id(id) {
      return Ok(());
    }
    let hold = self.hold_record(id).await?;
    let cwd = match to {
      // The agent is spawned in the folder from the next open on, so a project whose folder is gone cannot take it
      Some(dir) => self.check_folder(&dir, "host.moveFolderMissing").await?,
      None => self.folder_for(v, None).ok_or_else(|| anyhow!(t("host.noProject")))?,
    };
    // A category belongs to the project the session leaves; only one of the destination's survives the move
    let category = self.category_for(category, &cwd).flatten();
    // Moving off an SSH host must remove the standby copy left on that host, or both hosts end up holding the same id
    let left_host = |old_cwd: &str, new_cwd: &str| {
      acpira_shared::remote::parse_remote_folder(old_cwd)
        .is_some_and(|old| acpira_shared::remote::parse_remote_folder(new_cwd).is_none_or(|next| next.alias != old.alias))
    };
    if let Some(live) = self.live(id) {
      if live.cwd == cwd {
        // Already there: a category given is still a filing
        if category.is_none() {
          return Ok(());
        }
        live.set_category(category);
        return self.save_now(live, hold).await;
      }
      if live.is_running() {
        return Err(anyhow!(t("host.moveWhileRunning")));
      }
      let old_cwd = live.cwd.clone();
      let mut record = live.to_record();
      self.forget(id);
      if strands_native(self.local_run_of(&record.agent).as_ref(), &old_cwd, &cwd) {
        drop_native(&mut record);
      }
      record.cwd = cwd;
      // Filing unpins, as everywhere else
      if category.is_some() {
        record.pinned = None;
      }
      record.category = category;
      if self.deps.store.flush(Arc::new(record.clone())).await.is_ok() && left_host(&old_cwd, &record.cwd) {
        self.deps.store.notify_left_cwd(id, &old_cwd);
      }
      self.replace_summary(&record);
      self.bus.touch("index");
      for v in self.viewers_on(id, None) {
        self.set_active(&v, None);
        self.select_session_for(&v, id).await;
      }
      return Ok(());
    }
    let mut old_cwd = None;
    let moved_to = cwd.clone();
    let local_run = |agent: &str| self.local_run_of(agent);
    self
      .patch_record(id, |r| {
        if r.cwd == cwd && category.is_none() {
          return;
        }
        if r.cwd != cwd {
          if strands_native(local_run(&r.agent).as_ref(), &r.cwd, &cwd) {
            drop_native(r);
          }
          old_cwd = Some(r.cwd.clone());
        }
        r.cwd = cwd;
        if category.is_some() {
          r.pinned = None;
        }
        r.category = category;
      })
      .await?;
    if let Some(old_cwd) = old_cwd
      && left_host(&old_cwd, &moved_to)
    {
      self.deps.store.notify_left_cwd(id, &old_cwd);
    }
    Ok(())
  }

  /// The working directory of a session a viewer shows: live, a mirror of another engine's session,
  /// else whatever the index recorded (a session not opened here yet)
  pub fn session_cwd(&self, id: &str) -> Option<String> {
    if let Some(cwd) = self.plugin_view_cwd(id) {
      return Some(cwd);
    }
    if let Some(cwd) = self.host_cwd(id) {
      return Some(cwd);
    }
    {
      let st = self.state.lock();
      if let Some(s) = st.live.get(id).or_else(|| st.mirrors.get(id)) {
        return Some(s.cwd.clone());
      }
    }
    let indexed = self.state.lock().index.iter().find(|s| s.id == id).map(|s| s.cwd.clone()).filter(|c| !c.is_empty());
    indexed.or_else(|| self.sessions().into_iter().find(|s| s.id == id).map(|s| s.cwd).filter(|c| !c.is_empty()))
  }

  /// Whether `path` in a local-run SSH session names one of the CLI's own files on this machine (plans, skills,
  /// saved step media under `~/.gemini`, `~/.claude`, or `<data_root>` outside `<data_root>/remote`) rather than a
  /// file on the SSH host. Sessions running on the host's own engine never resolve paths here
  pub fn local_cli_path(&self, session_id: &str, cwd: &str, path: &str) -> Option<std::path::PathBuf> {
    if self.is_host_session(session_id) {
      return None;
    }
    let stand = if let Some(s) = self.live(session_id) {
      s.remote_stand()?
    } else {
      let folder = acpira_shared::remote::parse_remote_folder(cwd)?;
      let agent = {
        let st = self.state.lock();
        st.mirrors
          .get(session_id)
          .map(|s| s.agent.clone())
          .or_else(|| st.index.iter().find(|s| s.id == session_id).map(|s| s.agent.clone()))?
      };
      let profile = self.local_run_of(&agent).and_then(|l| l.stand().cloned())?;
      crate::acp::local_run::stand::Stand::new(profile, &folder.alias, &folder.path, &self.data_root())
    };
    crate::acp::local_run::stand::local_own_path(&stand, path, &crate::store::data_dir::home_dir(), &self.data_root())
  }

  pub fn blob_path(&self, session_id: &str, name: &str) -> Option<std::path::PathBuf> {
    self.deps.store.blob_path(session_id, name)
  }

  pub async fn save_blob(&self, session_id: &str, ext: &str, bytes: &[u8]) -> Option<String> {
    self.deps.store.save_blob(session_id, ext, bytes).await.ok().map(|(name, _)| name)
  }

  /// A file the page shows from its path (an image, video or widget a row names, a clicked image reference): read from
  /// the session's workspace, the SSH host's for a remote folder, into the session's blob store. An unchanged file
  /// (same size and mtime) whose blob is still there answers that blob without another read
  pub async fn stage_file(&self, session_id: &str, ws: &crate::workspace::Workspace, path: &std::path::Path) -> Option<String> {
    use acpira_shared::attachments::{ext_of_mime, ext_of_name, image_mime_of};
    let text = path.to_string_lossy();
    let (ext, max) = if let Some(mime) = image_mime_of(&text) {
      (ext_of_mime(mime).to_owned(), crate::limits::MAX_OUT_IMAGE_BYTES)
    } else if crate::host_mcp::video_mime_of(&text).is_some() {
      (ext_of_name(&text), crate::limits::MAX_OUT_VIDEO_BYTES)
    } else if crate::host_mcp::widget_mime_of(&text).is_some() {
      (ext_of_name(&text), crate::limits::MAX_WIDGET_BYTES)
    } else {
      return None;
    };
    self.stage_with(session_id, ws, path, &ext, max).await
  }

  /// Any file for a device to download and open (`stageFile`), whatever its type, up to `MAX_STAGED_FILE_BYTES`: its
  /// blob name and size, or why not (`missing`, `tooLarge`)
  pub async fn stage_any_file(&self, session_id: &str, ws: &crate::workspace::Workspace, path: &std::path::Path) -> Result<(String, u64), crate::project_files::ProjectError> {
    use crate::project_files::ProjectError;
    let (size, _) = ws.file_stamp(path).await.ok_or(ProjectError::Missing)?;
    if size > crate::limits::MAX_STAGED_FILE_BYTES {
      return Err(ProjectError::TooLarge);
    }
    let ext = acpira_shared::attachments::ext_of_name(&path.to_string_lossy());
    let blob = self.stage_with(session_id, ws, path, &ext, crate::limits::MAX_STAGED_FILE_BYTES).await.ok_or(ProjectError::Missing)?;
    Ok((blob, size))
  }

  /// One staging of a path at a time, so two pages showing the same file read it once
  async fn stage_with(&self, session_id: &str, ws: &crate::workspace::Workspace, path: &std::path::Path, ext: &str, max: u64) -> Option<String> {
    let key = (session_id.to_owned(), path.to_path_buf());
    let turn = self.staging.lock().entry(key.clone()).or_default().clone();
    let blob = {
      let _one = turn.lock().await;
      self.stage_file_now(&key, ws, ext, max).await
    };
    // The last one out drops the lock (the map's and this one are all that hold it then)
    let mut staging = self.staging.lock();
    if staging.get(&key).is_some_and(|t| Arc::strong_count(t) <= 2) {
      staging.remove(&key);
    }
    blob
  }

  async fn stage_file_now(&self, key: &(String, std::path::PathBuf), ws: &crate::workspace::Workspace, ext: &str, max: u64) -> Option<String> {
    let (session_id, path) = (key.0.as_str(), key.1.as_path());
    let stamp = ws.file_stamp(path).await?;
    let kept = self.staged.lock().get(key).filter(|(at, _)| *at == stamp).map(|(_, blob)| blob.clone());
    if let Some(blob) = kept.filter(|b| self.blob_path(session_id, b).is_some_and(|p| p.is_file())) {
      return Some(blob);
    }
    let bytes = ws.read_file(path, max).await?;
    let blob = self.save_blob(session_id, ext, &bytes).await?;
    let mut staged = self.staged.lock();
    // A page can name any number of files over a long run; the index only spares reads, so it starts over when full
    if staged.len() >= STAGED_MAX {
      staged.clear();
    }
    staged.insert(key.clone(), (stamp, blob.clone()));
    Some(blob)
  }

  /// A record changed on disk without a live session: this host's copy wins for it
  fn replace_summary(&self, record: &SessionRecord) {
    {
      let mut st = self.state.lock();
      let sum = record.summary();
      match st.index.iter().position(|s| s.id == record.id) {
        Some(i) => st.index[i] = sum,
        None => st.index.push(sum),
      }
      sort_index(&mut st.index);
      st.touched.insert(record.id.clone());
    }
    self.save_index();
    self.emit_sessions();
  }

  /// Undo deletion: move it back out of the trash
  pub async fn restore_session(&self, id: &str) -> Result<()> {
    if !is_session_id(id) {
      return Ok(());
    }
    let _op = self.session_op(id).await;
    if !self.state.lock().trash.contains_key(id) {
      return Ok(());
    }
    let _hold = self.hold_record(id).await?;
    // The expiry task takes the same session_op, so it cannot remove the undo while this move is in flight. On failure
    // the entry and timer remain intact for retry; a missing trash record must not resurrect only its list summary.
    self.deps.store.restore(id).await?;
    let restored = self.deps.store.load_detailed(id).await.map_err(|e| anyhow!(e.detail()))?;
    let Some(entry) = self.state.lock().trash.remove(id) else { return Ok(()) };
    entry.timer.abort();
    self.bus.touch("index");
    {
      let mut st = self.state.lock();
      st.index.push(restored.summary());
      sort_index(&mut st.index);
      st.touched.insert(id.to_owned());
    }
    self.save_index();
    self.emit_sessions();
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_move_between_machines_strands_only_a_stand_in_clis_native_session() {
    let agy = crate::acp::local_run::builtin("antigravity");
    let (host, other, here) = ("ssh://box/home/dev/app", "ssh://box/home/dev/lib", "/Users/dev/app");
    assert!(strands_native(agy.as_ref(), host, here));
    assert!(strands_native(agy.as_ref(), here, host));
    assert!(strands_native(agy.as_ref(), host, "ssh://other/home/dev/app"));
    // Another folder of the same machine keeps the session: its gate still matches where it runs
    assert!(!strands_native(agy.as_ref(), host, other));
    assert!(!strands_native(agy.as_ref(), here, "/Users/dev/lib"));
    // The built-in agent and Codex keep their sessions on this machine without a stand-in
    assert!(!strands_native(crate::acp::local_run::builtin("codex").as_ref(), host, here));
    assert!(!strands_native(None, host, here));
  }

  #[test]
  fn title_excerpt_keeps_user_and_assistant_text_and_clips_long_threads() {
    use acpira_shared::transcript::{AgentTurn, TextBlock, UserTurn};
    assert_eq!(title_excerpt(&[]), None);
    let turns = vec![
      Turn::User(UserTurn { text: "Fix sidebar archive button".into(), ..Default::default() }),
      Turn::Agent(AgentTurn {
        blocks: vec![AgentBlock::Text(TextBlock {
          id: None,
          phase: None,
          markdown: "Added the archive icon next to pin.".into(),
          streaming: None,
          images: None,
          ended_at: None,
          resumed_at: None,
        })],
        ..Default::default()
      }),
    ];
    let excerpt = title_excerpt(&turns).unwrap();
    assert!(excerpt.contains("User: Fix sidebar archive button"));
    assert!(excerpt.contains("Assistant: Added the archive icon next to pin."));

    let long = vec![Turn::User(UserTurn { text: "a".repeat(3000), ..Default::default() })];
    let clipped = title_excerpt(&long).unwrap();
    assert!(clipped.contains("\n...\n"));
    assert!(clipped.chars().count() <= TITLE_EXCERPT_HEAD + TITLE_EXCERPT_TAIL + 5);
  }
}
