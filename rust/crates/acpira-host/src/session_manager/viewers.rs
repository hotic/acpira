//! Viewers and pushes: the session list and views each page gets, attaching and detaching pages, mirrored sessions'
//! pushed views and forwarded actions, subagent subscriptions, and the flush that turns dirty sessions into pushes

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use anyhow::{Result, anyhow};
use serde_json::Value;

use acpira_shared::protocol::{HostMsg, RawJson, WebviewMsg};
use acpira_shared::settings::in_workspace;
use acpira_shared::transcript::*;

use super::dispatch::list_edit_target;
use super::{PUSH_QUANTUM, SessionManager, Viewer, ViewerShell, ViewerState, is_forwarded, session_id_of};
use crate::acp::session::errors::error_text;
use crate::acp::session::{AcpSession, SentFrom};
use crate::i18n::t;
use crate::store::transcript_store::sort_index;

/// The machine whose page took a forwarded action (`SentFrom`), carried inside the action: a bus router of an older
/// engine re-reads frames into its own shape and drops fields it does not know, but passes the action through whole,
/// and an older owner reading the action ignores it
const FORWARDED_FROM: &str = "acpiraSentFrom";

impl Viewer {
  /// Peer views never relay sessions imported from another SSH host.
  pub fn listed_sessions(&self, mut sessions: Vec<SessionSummary>) -> Vec<SessionSummary> {
    if let Some(scope) = &self.state.lock().session_list {
      sessions.retain(|s| {
        !acpira_shared::remote::is_remote_folder(&s.cwd)
          && (scope.ids.contains(&s.id)
            || scope
              .folders
              .as_ref()
              .is_none_or(|folders| acpira_shared::remote::normalize_remote_path(&s.cwd).is_some_and(|cwd| folders.contains(&cwd))))
      });
    }
    sessions
  }

  pub fn has_list_scope(&self) -> bool {
    self.state.lock().session_list.is_some()
  }
}

/// Dirty sessions become pushes: the first change goes out at once, later ones within a quantum coalesce
pub(super) async fn flush_loop(weak: Weak<SessionManager>) {
  loop {
    let Some(m) = weak.upgrade() else { return };
    let wake = m.wake.clone();
    let notified = wake.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    let batch: Vec<(String, bool)> = m.state.lock().dirty.drain().collect();
    if batch.is_empty() {
      drop(m);
      notified.await;
      continue;
    }
    for (id, _) in &batch {
      m.process_change(id);
    }
    drop(m);
    tokio::time::sleep(PUSH_QUANTUM).await;
  }
}

impl SessionManager {
  pub fn sessions(&self) -> Vec<SessionSummary> {
    let mut rows = self.raw_sessions();
    if rows.iter().any(|s| s.branch_of.is_some()) && rows.iter().any(|s| s.pinned == Some(true)) {
      super::branch_pins::apply(&mut rows, &self.categories());
    }
    sort_index(&mut rows);
    rows
  }

  pub(super) fn raw_sessions(&self) -> Vec<SessionSummary> {
    let (index, live, unread, elsewhere, deleting, trash, stalled) = {
      let st = self.state.lock();
      // Run by another engine: its entry as that engine announced it (one owner per session, so ids never collide)
      let elsewhere = (!st.elsewhere.is_empty()).then(|| st.elsewhere.values().flatten().map(|s| (s.id.clone(), s.clone())).collect::<HashMap<_, _>>());
      (
        st.index.clone(),
        st.live.clone(),
        st.unread.clone(),
        elsewhere,
        st.deleting.clone(),
        (!st.trash.is_empty()).then(|| st.trash.keys().cloned().collect::<HashSet<_>>()),
        // A copy whose promotion stopped (sign-in, a missing CLI) with prompts nobody ran: listed as failed, never as
        // a session with nothing going on, which is all its record says
        st.stalled_copies.iter().filter(|(_, (_, stall))| !stall.queue.is_empty()).map(|(id, _)| id.clone()).collect::<HashSet<_>>(),
      )
    };
    let mark = |mut s: SessionSummary, live_state: Option<SummaryState>| {
      let seen = !unread.contains(&s.id);
      s.state = live_state.or_else(|| (!seen).then_some(SummaryState::Unread));
      // A reply that came in while background work runs: the ring brightens instead of the finished dot showing
      s.unread = (live_state == Some(SummaryState::Background) && !seen).then_some(true);
      if s.state != Some(SummaryState::Waiting) {
        s.question = None;
      }
      if s.state != Some(SummaryState::Background) {
        s.wake_at = None;
      }
      // An entry another engine announced carries its own; a session that neither runs nor waits has none
      if !matches!(s.state, Some(SummaryState::Working | SummaryState::Waiting)) {
        s.live = None;
      }
      s
    };
    let copies = self.feed_summaries();
    let mut merged = Vec::with_capacity(index.len());
    for s in index {
      let session = match (live.get(&s.id), elsewhere.as_ref().and_then(|entries| entries.get(&s.id))) {
        (Some(l), _) => {
          let crate::acp::session::view::ListRow { title, pinned, archived, category, branch_of, side_chat_of, marks: (state, question), wake_at, completed_at, live } = l.list_row_snapshot();
          // A live list edit can precede its index flush, including a second toggle on the same family.
          let s = SessionSummary { title, pinned, archived, category, branch_of, side_chat_of, question: question.then_some(true), wake_at, completed_at, live, ..s };
          mark(s, state)
        }
        (None, Some(e)) => mark(e.clone(), e.state),
        (None, None) if copies.get(&s.id).is_some_and(|e| e.cwd == s.cwd && e.agent == s.agent) => {
          let e = &copies[&s.id];
          // The owner's rename can precede the next batched upload of the transcript.
          mark(SessionSummary { title: e.title.clone(), question: e.question, live: e.live.clone(), completed_at: e.completed_at, wake_at: e.wake_at, ..s }, e.state)
        }
        (None, None) => {
          let failed = stalled.contains(&s.id).then_some(SummaryState::Error);
          mark(s, failed)
        }
      };
      merged.push(session);
    }
    // Sessions another engine started since this list last read the directory
    if let Some(elsewhere) = elsewhere.filter(|entries| !entries.is_empty()) {
      let known: HashSet<String> = merged.iter().map(|s| s.id.clone()).collect();
      for e in elsewhere.into_values().filter(|e| !known.contains(&e.id) && !live.contains_key(&e.id)) {
        let state = e.state;
        merged.push(mark(e, state));
      }
    }
    // A handover drops the old owner's announcement before the requesting engine finishes the disk move.
    for snapshot in deleting.into_values() {
      match merged.iter().position(|s| s.id == snapshot.id) {
        Some(i) => merged[i] = snapshot,
        None => merged.push(snapshot),
      }
    }
    if let Some(trash) = trash {
      merged.retain(|s| !trash.contains(&s.id));
    }
    let hosted = self.host_summaries(&merged);
    merged.extend(hosted);
    merged
  }

  /// The serialized view of a session
  pub fn view_of(&self, id: Option<&str>) -> Option<(RawJson, bool)> {
    let id = id?;
    if let Some(v) = self.plugin_view(id) {
      return Some(v.view_json());
    }
    if let Some(HostMsg::Session { session, running, .. }) = self.host_msg(id) {
      return Some((session.raw().clone(), running));
    }
    if self.live(id).is_none()
      && let Some(HostMsg::Session { session, running, .. }) = self.remote_msg(id)
    {
      return Some((session.raw().clone(), running));
    }
    self.live(id).or_else(|| self.mirror_of(id)).map(|s| s.view_json())
  }

  /// The session push for one viewer, as `emit_session` would send it
  pub fn session_msg(&self, id: Option<&str>) -> Option<HostMsg> {
    let id = id?;
    if let Some(m) = self.plugin_view_msg(id) {
      return Some(m);
    }
    if let Some(m) = self.host_msg(id) {
      return Some(m);
    }
    if self.live(id).is_none()
      && let Some(m) = self.remote_msg(id)
    {
      return Some(m);
    }
    self.live(id).or_else(|| self.mirror_of(id)).map(|s| s.view_msg())
  }

  pub(super) fn has_view(&self, id: &str) -> bool {
    self.plugin_view(id).is_some() || self.host_msg(id).is_some() || self.live(id).is_some() || self.mirror_of(id).is_some()
  }

  /// The newest session in the scope of a viewer's window (`shell`; None: the engine-wide one), `except` aside
  pub(super) fn most_recent_except(&self, shell: Option<&ViewerShell>, except: Option<&str>) -> Option<String> {
    let scope = self.scope_in(shell);
    let cwd = self.cwd_in(shell);
    let deleting: HashSet<String> = self.state.lock().deleting.keys().cloned().collect();
    self.sessions().into_iter()
      .find(|s| s.side_chat_of.is_none() && except != Some(s.id.as_str()) && !deleting.contains(&s.id) && (scope == "all" || in_workspace(&s.cwd, &cwd)))
      .map(|s| s.id)
  }

  /// Attach a viewer: `initial` is the session it opens on, or the newest listed one
  pub fn attach(&self, initial: Option<acpira_shared::sidecar::InitialView>) -> Arc<Viewer> {
    self.attach_in(initial, None)
  }

  /// Attach a viewer of one window among several (`shell`): its folder, scope and project mode are that window's
  pub fn attach_in(&self, initial: Option<acpira_shared::sidecar::InitialView>, shell: Option<ViewerShell>) -> Arc<Viewer> {
    use acpira_shared::sidecar::InitialView;
    let empty = matches!(initial, Some(InitialView::Empty { empty: true } | InitialView::Scoped { .. }));
    let session_list = match &initial {
      Some(InitialView::Scoped { session_list, .. }) => Some(session_list.clone()),
      _ => None,
    };
    let id = match initial {
      Some(InitialView::Id(id)) => Some(id),
      Some(InitialView::Scoped { session, .. }) => session,
      Some(InitialView::MostRecent { most_recent: true }) => self.most_recent_except(shell.as_ref(), None),
      _ => None,
    };
    let read = id.as_deref().is_some_and(|id| self.mark_read(id));
    let mut st = self.state.lock();
    let v = Arc::new(Viewer {
      id: self.viewer_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
      state: parking_lot::Mutex::new(ViewerState { active_id: id, session_list, empty, ..Default::default() }),
      sink: Default::default(),
      shell,
      sent_from: Default::default(),
      wire: Default::default(),
    });
    st.viewers.push(v.clone());
    let unseeded = st.categories.projects.is_none();
    drop(st);
    // The first project shell to show up seeds the project list, also on an engine a workspace window started
    if unseeded
      && v.shell.as_ref().is_some_and(|s| (s.projects)())
      && let Some(m) = self.me.upgrade()
    {
      tokio::spawn(async move { m.seed_projects().await });
    }
    self.viewers_moved();
    // An already loaded session skips selection on attach. Notify other viewers, including the SSH peer's list view.
    if read {
      self.emit_sessions();
    }
    v
  }

  pub fn detach(&self, v: &Viewer) {
    v.state.lock().detached = true;
    self.close_side_views(v);
    let previous = v.active_id();
    *v.sink.lock() = None;
    self.state.lock().viewers.retain(|x| x.id != v.id);
    self.maybe_close_plugin_view(previous.as_deref());
    self.prune_host_views();
    self.sync_node_subs();
    self.viewers_moved();
  }


  pub(super) fn viewers(&self) -> Vec<Arc<Viewer>> {
    self.state.lock().viewers.clone()
  }

  pub fn emit(&self, m: HostMsg) {
    // Side-chat viewers only subscribe to their own session view; skip global broadcasts
    // (`Sessions`, `Agents`, `Categories`, etc.) so they never clone payloads they discard.
    for v in self.viewers() {
      if v.state.lock().is_side {
        continue;
      }
      v.emit(m.clone());
    }
  }

  pub(super) fn emit_session(&self, s: &AcpSession) {
    // A mirrored session whose owner pushes its view: that view, not the record copy
    if self.live(&s.id).is_none()
      && let Some(m) = self.remote_msg(&s.id)
    {
      for v in self.viewers_on(&s.id, None) {
        v.emit(m.clone());
      }
      return;
    }
    let mut view: Option<HostMsg> = None;
    for v in self.viewers() {
      if v.active_id().as_deref() != Some(s.id.as_str()) {
        continue;
      }
      v.emit(view.get_or_insert_with(|| s.view_msg()).clone());
      let observed = v.state.lock().observed_for(&s.id);
      for (sub, epoch, last_rev) in observed {
        if let Some((msg, rev)) = s.subagent_msg_if_newer(&sub, last_rev) {
          let terminal = s.is_subagent_terminal(&sub);
          let key = (s.id.clone(), sub);
          if v.state.lock().record_subagent_rev(&key, rev, terminal, Some(epoch)) {
            v.emit(msg);
          }
        }
      }
    }
    let owned = self.live(&s.id).is_some_and(|l| std::ptr::eq(&*l, s));
    if owned {
      self.publish_ssh_view(s);
    }
    // Shown by another engine too: the same view goes out over the bus
    if owned
      && self.bus.watching(&s.id)
      && let HostMsg::Session { parts: Some(p), .. } = view.unwrap_or_else(|| s.view_msg())
    {
      self.bus.publish(&s.id, &p);
    }
    // And the subagents its pages observe
    if owned {
      let nodes: Vec<String> = self.state.lock().node_watch.keys().filter(|(sid, _)| *sid == s.id).map(|(_, n)| n.clone()).collect();
      for node in nodes {
        self.publish_node(s, &node);
      }
    }
  }

  /// Owner: a watched subagent's transcript goes to the engines observing it when its rev moved since the last send
  pub(super) fn publish_node(&self, s: &AcpSession, node: &str) {
    let Some(last_rev) = self.state.lock().node_watch.get(&(s.id.clone(), node.to_owned())).copied() else { return };
    let Some((turns, rev, running)) = s.subagent_transcript_if_newer(node, last_rev) else { return };
    {
      let mut st = self.state.lock();
      match st.node_watch.get_mut(&(s.id.clone(), node.to_owned())) {
        Some(last) if *last != Some(rev) => *last = Some(rev),
        _ => return,
      }
    }
    self.bus.node_publish(&s.id, node, rev, running, turns.0.as_ref().to_owned());
  }

  /// The subagents this engine's pages observe on sessions another engine owns and pushes
  pub(super) fn wanted_nodes(&self) -> HashSet<(String, String)> {
    let observed: Vec<(String, String)> =
      self.viewers().iter().flat_map(|v| v.state.lock().observed_keys()).collect();
    let st = self.state.lock();
    observed.into_iter().filter(|(sid, _)| !st.live.contains_key(sid) && st.mirrors.contains_key(sid)).collect()
  }

  /// Bring the bus's subagent subscriptions in line with what the pages here observe (cheap: called on every move)
  pub(super) fn sync_node_subs(&self) {
    self.sync_feed_nodes();
    if !self.deps.bus {
      return;
    }
    let wanted = self.wanted_nodes();
    let (add, gone) = {
      let mut st = self.state.lock();
      if st.node_subs == wanted {
        return;
      }
      let add: Vec<(String, String)> = wanted.difference(&st.node_subs).cloned().collect();
      let gone: Vec<(String, String)> = st.node_subs.difference(&wanted).cloned().collect();
      for k in &gone {
        st.remote_nodes.remove(k);
      }
      st.node_subs = wanted;
      (add, gone)
    };
    for (s, n) in add {
      self.bus.node_subscribe(&s, &n);
    }
    for (s, n) in gone {
      self.bus.node_unsubscribe(&s, &n);
    }
  }

  /// The pushed view of a mirrored session, once its owner sent one. Only while the mirror is there: a deletion or a
  /// reconcile that drops the mirror ends the pushed view with it, before the mirror's poll unsubscribes
  pub(super) fn remote_msg(&self, id: &str) -> Option<HostMsg> {
    let st = self.state.lock();
    if !st.mirrors.contains_key(id) {
      return None;
    }
    let bus = st.remote.get(id).and_then(|r| r.msg.clone());
    drop(st);
    self.feed_msg(id).or(bus)
  }

  pub(super) fn next_mirror_rev(&self) -> i64 {
    self.mirror_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
  }

  /// A mirror is no longer shown or no longer a mirror: its owner stops pushing to this engine
  pub(super) fn end_remote(&self, id: &str) {
    self.state.lock().remote.remove(id);
    self.sync_feed(id);
    self.bus.unsubscribe(id);
    self.sync_node_subs();
  }

  /// A page's action on a session another engine owns and pushes: run there, with the machine the page belongs to
  /// inside the action (`FORWARDED_FROM`)
  pub(super) async fn forward(&self, id: &str, m: &WebviewMsg, from: &SentFrom) -> Result<()> {
    let mut msg = serde_json::to_value(m)?;
    if *from != SentFrom::Unknown {
      msg[FORWARDED_FROM] = serde_json::to_value(from)?;
    }
    self.bus.act(id, msg).await.map_err(|e| anyhow!(e))
  }

  /// Run an action a page of another engine took on a session this one owns, as if from a page showing it here
  pub(super) async fn run_forwarded(self: Arc<Self>, session: String, mut msg: Value) -> Result<(), String> {
    // Absent or unreadable (an older engine): not known, so the session keeps whose settings it reads
    let from: SentFrom = msg.as_object_mut().and_then(|o| o.remove(FORWARDED_FROM)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let m: WebviewMsg = serde_json::from_value(msg).map_err(|e| e.to_string())?;
    // An edit answers its page with a result instead of going through `dispatch`: run it here and hand the error back
    if let WebviewMsg::EditTurn { edit, .. } = m {
      if edit.session_id != session {
        return Err(format!("not an action on {session}"));
      }
      return self.edit_turn_from(edit, &from).await.map_err(|e| error_text(&e));
    }
    let target = session_id_of(&m).or_else(|| list_edit_target(&m).map(str::to_owned));
    if !(is_forwarded(&m) || list_edit_target(&m).is_some()) || target.is_some_and(|id| id != session) {
      return Err(format!("not an action on {session}"));
    }
    if self.live(&session).is_none() {
      return Err(t("history.unavailable"));
    }
    // A page of its own that nobody sees: not in the viewer list, so it neither receives pushes nor keeps the session here
    let v = Arc::new(Viewer {
      id: self.viewer_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
      state: parking_lot::Mutex::new(ViewerState { active_id: Some(session), ..Default::default() }),
      sink: Default::default(),
      shell: None,
      sent_from: parking_lot::Mutex::new(from),
      wire: Default::default(),
    });
    self.dispatch(&v, m).await.map_err(|e| error_text(&e))
  }

  /// Pages that join later get the list in their init state, so skipping an unchanged list leaves none behind. Built and
  /// posted under one lock: two racing callers can never post an older list after a newer one
  pub(super) fn emit_sessions(&self) {
    // Every change that can move a list entry comes through here: the other engines hear about it too (unchanged: not sent)
    let owned = self.own_live();
    self.offer_sessions(&owned);
    self.bus.announce_live(owned);
    let mut last = self.last_sessions.lock();
    let sessions = self.sessions();
    if last.as_ref() == Some(&sessions) {
      return;
    }
    *last = Some(sessions.clone());
    self.emit(HostMsg::Sessions { sessions });
  }

  /// The current list for one page, taken under the same lock as `emit_sessions`: whatever it queues lands after any
  /// list already emitted and before any later one, so the page cannot end on an older list that the next emit skips
  pub fn sessions_in_order(&self, viewer: &Viewer) {
    let _order = self.last_sessions.lock();
    // Init can overwrite an earlier push; its corrective list must bypass the scoped deduplication once.
    viewer.state.lock().last_sessions = None;
    viewer.emit(HostMsg::Sessions { sessions: self.sessions() });
  }

  pub fn set_session_list(&self, v: &Viewer, scope: acpira_shared::sidecar::SessionListScope) {
    let _order = self.last_sessions.lock();
    {
      let mut st = v.state.lock();
      st.session_list = Some(scope);
      st.last_sessions = None;
    }
    v.emit(HostMsg::Sessions { sessions: self.sessions() });
  }

  /// Landing on a session also reads it; callers push the session list afterwards
  pub(super) fn set_active(&self, v: &Viewer, id: Option<String>) {
    if let Some(id) = &id
      && !acpira_shared::plugins::is_plugin_view_id(id)
    {
      self.mark_read(id);
    }
    let left = {
      let mut st = v.state.lock();
      let left = if st.active_id != id {
        st.clear_observing();
        st.active_id.take()
      } else {
        None
      };
      st.active_id = id;
      left
    };
    if left.is_some() {
      self.close_side_views(v);
    }
    self.maybe_close_plugin_view(left.as_deref());
    self.sync_node_subs();
  }

  pub(super) fn viewers_on(&self, id: &str, except: Option<&Viewer>) -> Vec<Arc<Viewer>> {
    self.viewers().into_iter().filter(|v| except.is_none_or(|e| e.id != v.id) && v.active_id().as_deref() == Some(id)).collect()
  }

  /// Wires currently viewing `id`, most recently attached first (deduplicated)
  pub(super) fn session_wires(&self, id: &str) -> Vec<u64> {
    let mut wires = Vec::new();
    for v in self.viewers_on(id, None).into_iter().rev() {
      if let Some(w) = v.wire()
        && !wires.contains(&w)
      {
        wires.push(w);
      }
    }
    wires
  }

  pub(crate) fn mark_dirty(&self, id: &str, running: bool) {
    let mut st = self.state.lock();
    let prev = st.dirty.insert(id.to_owned(), running);
    // Every change reports here, so a turn shorter than one flush quantum still leaves its running edge for the idle check
    if running {
      st.was_running.insert(id.to_owned());
      st.was_busy.insert(id.to_owned());
    }
    drop(st);
    // A fresh entry or an idle edge wakes the flusher at once
    if prev.is_none() || !running {
      self.wake.notify_one();
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// An owner from before the sender rode along reads the action as it always did
  #[test]
  fn an_older_owner_reads_a_forwarded_action_past_its_sender() {
    for m in [serde_json::json!({ "type": "stop", "sessionId": "s" }), serde_json::json!({ "type": "ready" })] {
      let mut v = m.clone();
      v[FORWARDED_FROM] = serde_json::to_value(SentFrom::Machine("mac".into())).unwrap();
      assert_eq!(serde_json::from_value::<WebviewMsg>(v).unwrap(), serde_json::from_value::<WebviewMsg>(m).unwrap());
    }
  }
}
