//! A live session's changes: its list entry, record, pushes, health and quota, the attention edges a user away
//! from it hears about, the deps a session is built with, and prompts a plugin sends elsewhere

use std::sync::{Arc, Weak};

use anyhow::{Result, anyhow};

use acpira_shared::devices::{LiveNote, LiveState};
use acpira_shared::inventory::{AgentHealth, HealthSource};
use acpira_shared::transcript::*;

use super::{ATTENTION_SETTLE, Attention, AttentionKind, SessionChangeMemo, SessionListSig, SessionManager};
use crate::accounts::account_manager::AccountHooks;
use crate::acp::session::view::ChangeSnapshot;
use crate::i18n::{t, tp};
use crate::acp::session::{AcpSession, CompactionPolicy, SessionAccountHooks, SessionDeps, SessionPolicy};
use acpira_shared::model_shapes::{ModelMemory, ModelShapes};
use crate::store::record::RecordSource;
use crate::store::transcript_store::sort_index;

impl SessionManager {
  /// What TS onChange did, for one session: list entry, disk, pushes, health, quota, warm pool
  pub(super) fn process_change(&self, id: &str) {
    let Some(s) = self.live(id) else { return };
    let mut snap = s.change_snapshot();
    // Promote a standby copy before recording its summary so `mark_owned()`'s fresh `updated_at` reaches the index,
    // sort order, `save_index()`, `list_sig`, and `emit_sessions()`.
    let promoted = {
      let mut st = self.state.lock();
      if st.deleting.contains_key(id) || !st.live.get(id).is_some_and(|live| Arc::ptr_eq(live, &s)) {
        return;
      }
      snap.status == SessionStatus::Ready
        && !st.loading.contains_key(id)
        && !st.unflushed_promotions.contains(id)
        && st.pending_copies.remove(id)
    };
    if promoted {
      s.mark_owned();
      snap = s.change_snapshot();
    }
    let live_state = self.deps.live.as_ref().and_then(|_| self.live_state(&s, &snap));
    let (need_learn, index_changed, is_pending_copy, start_edge, idle_edge, first_change, list_changed, need_pool, live_note) = {
      let mut st = self.state.lock();
      if st.deleting.contains_key(id) || !st.live.get(id).is_some_and(|live| Arc::ptr_eq(live, &s)) {
        return;
      }
      let ready = snap.status == SessionStatus::Ready;
      let index_changed = match st.index.iter().position(|x| x.id == snap.summary.id) {
        Some(i) if st.index[i] == snap.summary => false,
        Some(i) => {
          st.index[i] = snap.summary.clone();
          sort_index(&mut st.index);
          true
        }
        None => {
          st.index.insert(0, snap.summary.clone());
          sort_index(&mut st.index);
          true
        }
      };
      let is_pending_copy = st.pending_copies.contains(id) || st.unflushed_promotions.contains(id);
      let idle_edge = if snap.running {
        st.was_running.insert(id.to_owned());
        false
      } else {
        st.was_running.remove(id)
      };
      if let Some(outcome) = &snap.start_outcome
        && st.health_seen.get(id) != Some(outcome)
      {
        st.health_seen.insert(id.to_owned(), outcome.clone());
        st.health.insert(
          s.agent.clone(),
          AgentHealth { stage: outcome.stage, at: outcome.at.clone(), error: outcome.error.clone(), source: HealthSource::Session },
        );
      }
      let memo = st.change_memo.entry(id.to_owned()).or_insert_with(|| SessionChangeMemo {
        epoch: s.epoch,
        learned_controls_rev: None,
        pool_ensured: None,
        last_running: false,
        list_sig: None,
        live_state: None,
      });
      if memo.epoch != s.epoch {
        *memo = SessionChangeMemo {
          epoch: s.epoch,
          learned_controls_rev: None,
          pool_ensured: None,
          last_running: false,
          list_sig: None,
          // What the phones show is the session's, not this copy's: a new copy goes on from it
          live_state: memo.live_state.take(),
        };
      }
      let live_note = if memo.live_state == live_state {
        None
      } else {
        let ended = live_state.is_none();
        let last = std::mem::replace(&mut memo.live_state, live_state);
        memo.live_state.clone().or(last).map(|state| LiveNote { session_id: id.to_owned(), state, ended })
      };
      // `mark_dirty` already inserts running sessions into `st.was_running`, so track turn starts on the memo itself.
      let start_edge = snap.running && !memo.last_running;
      memo.last_running = snap.running;
      let first_change = memo.list_sig.is_none();
      let need_learn = ready && memo.learned_controls_rev != Some(snap.controls_rev);
      if need_learn {
        memo.learned_controls_rev = Some(snap.controls_rev);
      }
      let list_changed = index_changed || promoted || memo.list_sig.as_ref().is_none_or(|sig| {
        sig.summary != snap.summary || sig.marks != snap.list_marks || sig.live != snap.live || sig.wake_at != snap.wake_at
      });
      if list_changed {
        memo.list_sig = Some(SessionListSig { summary: snap.summary.clone(), marks: snap.list_marks, live: snap.live.clone(), wake_at: snap.wake_at });
      }
      let need_pool = ready && (memo.pool_ensured.as_ref() != Some(&snap.account_id) || idle_edge);
      if need_pool {
        memo.pool_ensured = Some(snap.account_id.clone());
      }
      (need_learn, index_changed, is_pending_copy, start_edge, idle_edge, first_change, list_changed, need_pool, live_note)
    };
    if let (Some(tell), Some(note)) = (&self.deps.live, live_note) {
      tell(note);
    }
    if need_learn {
      self.learn_shape_of(&s);
    }
    if !is_pending_copy {
      self.deps.store.save(s.clone() as Arc<dyn RecordSource>);
      if !snap.running {
        let claim_gen = {
          let mut map = self.hosts.local_queue_journals.lock();
          match map.get_mut(id) {
            Some((generation, ids, cleaning)) if !*cleaning && s.committed_prompt_ids(ids) => {
              *cleaning = true;
              Some(*generation)
            }
            _ => None,
          }
        };
        if let Some(generation) = claim_gen {
          let (me, s_flush, sid) = (self.me.clone(), s.clone(), id.to_owned());
          tokio::spawn(async move {
            if let Some(m) = me.upgrade() {
              m.finalize_local_queue_journal(&sid, &s_flush, generation).await;
            }
          });
        }
      }
    }
    if index_changed {
      self.save_index();
    }
    // The lease outlives the turn until its final record is on disk: another engine opening it must read the ended turn.
    // Taken on any change that finds the turn over (not only the observed edge), so a pin is never left behind
    let ended_lease = if snap.has_ended_lease { s.take_ended_lease() } else { None };
    if let Some(pin) = ended_lease {
      self.release_after_save(s.clone(), pin);
    }
    // A turn starting or ending moves this session's lease (another engine must not open it mid-turn)
    if first_change || promoted || start_edge || idle_edge || ended_lease.is_some() {
      self.sync_leases();
    }
    // Decided before the list goes out, so the push that shows the turn ending already carries the unread dot. Nobody looked
    // means nobody anywhere: a page of another engine showing it subscribes, which the bus counts as watching.
    // Cancelled or errored turns have no finished reply to mark unread (errored turns carry the error dot instead).
    let finished_reply = matches!(
      snap.last_stop,
      Some(TurnStop::EndTurn | TurnStop::MaxTokens | TurnStop::MaxTurnRequests | TurnStop::Refusal)
    );
    let marked_unread = if idle_edge && finished_reply && self.viewers_on(id, None).is_empty() && !self.bus.watching(id) && !self.ssh_watching(&s) {
      self.mark_unread(id);
      true
    } else {
      false
    };
    self.emit_session(&s);
    if list_changed || marked_unread {
      self.emit_sessions();
    }
    self.watch_attention(&s, &snap);
    if idle_edge {
      match (&snap.account_id, &self.deps.accounts, &self.deps.local_accounts) {
        (Some(acc), Some(m), _) => {
          tokio::spawn(m.refresh_quota(acc, true));
        }
        (None, _, Some(l)) => {
          let (l, agent) = (l.clone(), s.agent.clone());
          tokio::spawn(async move { l.refresh(Some(&agent), true).await });
        }
        _ => {}
      }
    }
    // The next session's process, warmed where this one's runs (an SSH host's folder is no folder here, its stand-in
    // is), unless a stand-in's own launch arguments mean no warm process would ever be taken (`lifecycle.rs`)
    if need_pool && !s.remote_stand().is_some_and(|st| st.profile.launches()) {
      self.pool.ensure(&s.agent, &s.process_cwd(), snap.account_id.as_deref());
    }
  }

  /// Announce the edges a user away from the session wants to hear about: a card waiting for them (at once), and a turn that
  /// has settled, once it stayed settled for ATTENTION_SETTLE (a queued follow-up or a hook's follow-up keeps it busy).
  /// Background work the agent reported counts as busy too: a turn that ends on "I'll report when it's done" is not done.
  /// A turn that failed is announced without waiting for it, since a long-lived monitor would hold the error back indefinitely.
  /// A turn the user cancelled is not announced; one cut by its agent going away is, as an error. Whether the user is
  /// already looking is the shell's call. Plugins hear the same edges as `session.attention`, the lost agent as waiting on
  /// `lost_connection`
  /// What a phone's Live Activity shows for the session: its title, the to-do under way with the list's count, and
  /// while it waits on the user, why, with the card's request in the to-do's place. None when no turn runs or waits
  fn live_state(&self, s: &AcpSession, snap: &ChangeSnapshot) -> Option<LiveState> {
    let live = snap.live.as_ref()?;
    let waiting = snap.list_marks.0 == Some(SummaryState::Waiting);
    let ask = live.ask.as_ref().filter(|_| waiting);
    let status = match ask {
      Some(_) => Some(t("host.awaitingApproval")),
      // A question, or the agent's connection lost
      None if waiting => {
        let agent = self.registry().try_get(&s.agent).map(|d| d.name.clone()).unwrap_or_else(|| s.agent.clone());
        Some(tp("host.attention.waiting", &[("agent", &agent)]))
      }
      None => None,
    };
    let todo = live.todo.as_ref().filter(|_| ask.is_none());
    Some(LiveState {
      title: snap.summary.title.clone(),
      status,
      line: ask.map(|a| a.text.clone()).or_else(|| todo.and_then(|t| t.current.clone())),
      count: todo.map(|t| tp("mobile.live.todoCount", &[("done", &t.done.to_string()), ("total", &t.total.to_string())])),
      done: todo.map(|t| t.done),
      total: todo.map(|t| t.total),
      since: live.since,
    })
  }

  fn watch_attention(&self, s: &Arc<AcpSession>, snap: &ChangeSnapshot) {
    let announce = self.deps.attention.clone();
    let plugins = s.deps.plugin_runtime.as_ref().is_some_and(|rt| rt.hears("session.attention"));
    if announce.is_none() && !plugins {
      return;
    }
    let (state, question) = snap.list_marks;
    let waiting = state == Some(SummaryState::Waiting);
    let held = |s: &AcpSession| s.turn_busy() || (s.background_running() && s.last_stop() != Some(TurnStop::Error));
    let busy = snap.turn_busy || (snap.background_running && snap.last_stop != Some(TurnStop::Error));
    let (asked, settled) = {
      let mut st = self.state.lock();
      let asked = if waiting {
        !st.was_waiting.contains(&s.id) && st.was_waiting.insert(s.id.clone())
      } else {
        st.was_waiting.remove(&s.id);
        false
      };
      let settled = if busy {
        if !st.was_busy.contains(&s.id) {
          st.was_busy.insert(s.id.clone());
        }
        None
      } else if st.was_busy.remove(&s.id) {
        let seq = st.settle_seq.entry(s.id.clone()).or_default();
        *seq += 1;
        Some(*seq)
      } else {
        None
      };
      (asked, settled)
    };
    if !asked && settled.is_none() {
      return;
    }
    let id = s.id.clone();
    let agent = self.registry().try_get(&s.agent).map(|d| d.name.clone()).unwrap_or_else(|| s.agent.clone());
    if asked {
      let detail = s.attention_detail(true);
      // A permission card outranks a question in the list mark, so `question` means only questions wait
      s.emit_attention("waiting", Some(if question { "question" } else { "permission" }), &detail);
      if let Some(announce) = &announce {
        announce(Attention { session_id: id.clone(), title: s.title(), agent: agent.clone(), kind: AttentionKind::Waiting, detail });
      }
    }
    let Some(seq) = settled else { return };
    let me = self.me.clone();
    tokio::spawn(async move {
      tokio::time::sleep(ATTENTION_SETTLE).await;
      let Some(m) = me.upgrade() else { return };
      let Some(s) = m.live(&id) else { return };
      // Another turn began meanwhile (it announces itself when it settles), or the session now waits on the user
      if m.state.lock().settle_seq.get(&id) != Some(&seq)
        || held(&s)
        || s.list_state() == Some(SummaryState::Waiting)
      {
        return;
      }
      // The agent went away under the turn: plugins hear it as waiting on a reconnect, the notification as a failed turn
      let lost = s.lost_connection();
      let kind = match s.last_stop() {
        Some(TurnStop::Error) => AttentionKind::Error,
        // The process exit may settle the turn before its failed prompt does, so it reads as a stop: still a failure
        Some(TurnStop::Cancelled) if lost.is_some() => AttentionKind::Error,
        Some(TurnStop::Cancelled) | None => return,
        Some(_) => AttentionKind::Done,
      };
      let detail = lost.clone().filter(|why| !why.is_empty()).unwrap_or_else(|| s.attention_detail(false));
      match lost {
        Some(_) => s.emit_attention("waiting", Some("lost_connection"), &detail),
        None => s.emit_attention(if kind == AttentionKind::Error { "error" } else { "done" }, None, &detail),
      }
      if let Some(announce) = announce {
        announce(Attention { session_id: id, title: s.title(), agent, kind, detail });
      }
    });
  }

  pub(super) fn session_deps(&self) -> SessionDeps {
    let me = self.me.clone();
    let toast = self.deps.toast.clone();
    let policy = ManagerPolicy {
      me: self.me.clone(),
      compaction: self.deps.compaction.clone(),
      auto_title: self.deps.auto_title.clone(),
      plan_auto_approve: self.deps.plan_auto_approve.clone(),
    };
    SessionDeps {
      registry: self.registry(),
      log: self.deps.log.clone(),
      on_change: Arc::new(move |id: &str, running: bool| {
        if let Some(m) = me.upgrade() {
          m.mark_dirty(id, running);
        }
      }),
      blobs: self.deps.store.clone(),
      notify: Some(Arc::new(move |text: &str| toast("info", text))),
      accounts: self.deps.accounts.clone().map(|a| Arc::new(AccountHooks(a)) as Arc<dyn SessionAccountHooks>),
      policy: Arc::new(policy),
      pool: Some(self.pool.clone()),
      host_mcp: self.deps.host_mcp.clone().map(|h| Arc::new(h) as Arc<dyn crate::acp::session::ext::SessionHostMcp>),
      shared_mcp: self.deps.shared_mcp.clone(),
      plugin_hooks: self.deps.plugin_hooks.clone(),
      plugin_prompts: self.deps.plugin_prompts.clone(),
      data_home: Some(self.deps.lease_root.clone()),
      plugin_runtime: self.deps.plugin_runtime.clone().map(|r| r as Arc<dyn crate::acp::session::ext::PluginRuntimePort>),
      remote: self.deps.remote.clone().map(|r| r as Arc<dyn crate::remote_seam::RemoteConnector>),
    }
  }

  /// A prompt a plugin sent elsewhere (`plugin_hooks::Redirect`): a new session of that agent in the same folder gets it,
  /// and the windows that showed the source session move to it. The new session's id
  pub(super) async fn redirect_prompt(self: &Arc<Self>, r: crate::acp::session::plugin_hooks::Redirect) -> Result<String> {
    if self.registry().get(&r.agent).is_err() {
      return Err(anyhow!("no agent `{}`", r.agent));
    }
    let v = self.attach(None);
    let made = self.new_session_for(&v, Some(r.agent.clone()), None, None, Some(r.cwd.clone())).await;
    let id = v.active_id();
    self.detach(&v);
    made?;
    let id = id.ok_or_else(|| anyhow!("no session started"))?;
    let s = self.live_session(&id).ok_or_else(|| anyhow!("session {id} is gone"))?;
    self.log(&format!("plugin {}: prompt of {} sent to {} ({id})", r.plugin, r.from, r.agent));
    for w in self.viewers_on(&r.from, None) {
      self.select_session_for(&w, &id).await;
    }
    s.mark_redirected();
    tokio::spawn(async move { s.prompt(r.text, r.drafts, false, None, None).await });
    Ok(id)
  }
}

/// A live session's policy: the settings' compaction and plan auto-approval, the shapes learned for its model, and the
/// manager's cross-engine leases. A manager already gone hands out pin 0
struct ManagerPolicy {
  me: Weak<SessionManager>,
  compaction: Arc<dyn Fn() -> CompactionPolicy + Send + Sync>,
  auto_title: Arc<dyn Fn() -> bool + Send + Sync>,
  plan_auto_approve: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
}

impl SessionPolicy for ManagerPolicy {
  fn compaction(&self) -> Option<CompactionPolicy> {
    Some((self.compaction)())
  }

  fn auto_title(&self) -> bool {
    (self.auto_title)()
  }

  fn plan_auto_approve(&self, agent: &str) -> bool {
    (self.plan_auto_approve)().iter().any(|a| a == agent)
  }

  fn model_shapes(&self, agent: &str) -> Option<ModelShapes> {
    self.me.upgrade().and_then(|m| m.model_shapes(agent))
  }

  fn model_shapes_arc(&self, agent: &str) -> Option<Arc<ModelShapes>> {
    self.me.upgrade().and_then(|m| m.model_shapes_arc(agent))
  }

  fn model_memory(&self, agent: &str) -> Option<ModelMemory> {
    self.me.upgrade().and_then(|m| m.model_memory(agent))
  }

  fn model_memory_arc(&self, agent: &str) -> Option<Arc<ModelMemory>> {
    self.me.upgrade().and_then(|m| m.model_memory_arc(agent))
  }

  fn sidekick_sources(&self, from: Option<String>) -> crate::acp::transport::rpc::BoxFuture<Vec<crate::acp::session::host_sidekick::SidekickSource>> {
    let me = self.me.clone();
    Box::pin(async move {
      match me.upgrade() {
        Some(m) => m.sidekick_sources(from.as_deref()).await,
        None => vec![],
      }
    })
  }

  fn hidden_options(&self) -> acpira_shared::settings::HiddenMap {
    self.me.upgrade().map(|m| m.hidden()).unwrap_or_default()
  }

  fn claim(&self, session: &str) -> Option<Result<u64, String>> {
    Some(self.me.upgrade().map_or(Ok(0), |m| m.claim_turn(session)))
  }

  fn other_folders(&self, cwd: &str) -> Vec<String> {
    self.me.upgrade().map(|m| m.state.lock().categories.other_folders(cwd)).unwrap_or_default()
  }

  fn note_mcp_failure_toast(&self, key: &str) -> bool {
    self.me.upgrade().is_none_or(|m| m.state.lock().mcp_failure_toasts.insert(key.to_owned()))
  }

  fn session_lineage(&self, id: &str) -> Option<crate::store::record::SessionLineageHead> {
    let session = self.me.upgrade()?.live(id)?;
    Some(crate::store::record::RecordSource::record_lineage(session.as_ref()))
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use acpira_shared::agent_order::AgentPrefs;
  use acpira_shared::protocol::HostMsg;
  use acpira_shared::transcript::{AgentBlock, PermissionBlock, SessionStatus, SummaryState, Turn, TurnStop};
  use serde_json::json;

  use super::*;
  use crate::acp::agents::registry::AgentRegistry;
  use crate::acp::session::AcpSession;
  use crate::session_manager::{ManagerDeps, SessionManager};
  use crate::store::record::SessionRecord;
  use crate::store::transcript_store::TranscriptStore;

  fn test_manager(dir: &std::path::Path, live: Option<crate::session_manager::LiveFn>) -> Arc<SessionManager> {
    let store = TranscriptStore::new(dir.join("sessions"), Arc::new(|_| {}), None);
    let registry = Arc::new(AgentRegistry::new(&serde_json::Value::Null));
    SessionManager::new(
      registry,
      ManagerDeps {
        store,
        log: Arc::new(|_| {}),
        cwd: Arc::new(|| "/w".into()),
        projects: Arc::new(|| false),
        default_agent: Arc::new(|| "claude".into()),
        agent_prefs: Arc::new(AgentPrefs::default),
        run_in_terminal: Arc::new(|_, _, _, _| {}),
        toast: Arc::new(|_, _| {}),
        accounts: None,
        local_accounts: None,
        compaction: Arc::new(|| CompactionPolicy { at_tokens: 0.0, auto: false }),
        auto_title: Arc::new(|| false),
        plan_auto_approve: Arc::new(Vec::new),
        ssh_local_agents: Arc::new(Default::default),
        hidden: Arc::new(Default::default),
        scope: Arc::new(|| "workspace".into()),
        shared_mcp: None,
        plugin_hooks: None,
        plugin_prompts: None,
        plugin_runtime: None,
        host_mcp: None,
        lease_root: dir.to_path_buf(),
        bus: false,
        attention: None,
        live,
        remote: None,
        browser: None,
      },
    )
  }

  #[tokio::test]
  async fn process_change_gates_redundant_work_and_matches_full_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let notes = Arc::new(parking_lot::Mutex::new(Vec::<LiveNote>::new()));
    let told = notes.clone();
    let mgr = test_manager(dir.path(), Some(Arc::new(move |n| told.lock().push(n))));
    let record: SessionRecord = serde_json::from_value(json!({
      "id": "s1", "agent": "claude", "cwd": "/w", "title": "hello", "createdAt": "a", "updatedAt": "2026-01-01T00:00:00Z",
      "turns": [
        { "role": "user", "text": "hi" },
        { "role": "agent", "startedAt": 1000, "blocks": [] }
      ]
    }))
    .unwrap();
    let session = AcpSession::new(record, mgr.session_deps());
    {
      let mut c = session.core.lock();
      c.status = SessionStatus::Ready;
      c.phase.running = true;
      c.acp_session_id = Some("acp-1".into());
    }
    mgr.state.lock().live.insert("s1".into(), session.clone());

    let emitted = Arc::new(parking_lot::Mutex::new(Vec::<Vec<SessionSummary>>::new()));
    let viewer = mgr.attach(None);
    let sink_emitted = emitted.clone();
    viewer.subscribe(Arc::new(move |msg| {
      if let HostMsg::Sessions { sessions } = msg {
        sink_emitted.lock().push(sessions);
      }
    }));

    // First process_change populates index and emits Sessions with Working state
    mgr.process_change("s1");
    assert_eq!(emitted.lock().len(), 1);
    assert_eq!(emitted.lock().last().unwrap(), &mgr.sessions());
    assert_eq!(emitted.lock().last().unwrap()[0].state, Some(SummaryState::Working));
    assert!(emitted.lock().last().unwrap()[0].live.is_some(), "a working session carries its turn in flight");
    assert_eq!(notes.lock().len(), 1, "the phones hear of a turn in flight");
    let first = notes.lock()[0].clone();
    assert_eq!((first.state.title.as_str(), first.state.status.is_some(), first.ended), ("hello", false, false));

    // Clear sync_due timer so we can verify streaming chunks do NOT schedule save_index
    mgr.state.lock().sync_due = None;

    // Stream text chunks: summary and list_marks are unchanged -> no redundant save_index or emit_sessions
    for text in ["one", " two", " three"] {
      session.on_update(json!({ "sessionId": "acp-1", "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } } }));
      mgr.process_change("s1");
    }
    assert_eq!(emitted.lock().len(), 1, "streaming chunks with unchanged list state must not re-emit sessions");
    assert_eq!(notes.lock().len(), 1, "a Live Activity is told only what changes it");
    assert!(mgr.state.lock().sync_due.is_none(), "unchanged summary must not schedule save_index");
    assert_eq!(emitted.lock().last().unwrap(), &mgr.sessions());

    // Permission card opens -> Waiting state must emit and match full sessions()
    {
      let mut c = session.core.lock();
      if let Some(Turn::Agent(a)) = c.state.turns.last_mut() {
        a.blocks.push(AgentBlock::Permission(PermissionBlock {
          id: "p1".into(),
          title: "Run".into(),
          command: None,
          description: None,
          plan_id: None,
          default_to_no: None,
          options: vec![],
        }));
      }
    }
    mgr.process_change("s1");
    assert_eq!(emitted.lock().len(), 2);
    assert_eq!(emitted.lock().last().unwrap()[0].live.as_ref().and_then(|l| l.ask.as_ref()).map(|a| a.block_id.as_str()), Some("p1"));
    assert_eq!(emitted.lock().last().unwrap(), &mgr.sessions());
    assert_eq!(emitted.lock().last().unwrap()[0].state, Some(SummaryState::Waiting));
    assert_eq!(notes.lock().len(), 2);
    let asked = notes.lock()[1].clone();
    assert!(asked.state.status.is_some() && !asked.ended, "a waiting card shows on the Live Activity");

    // Permission resolved and turn ends -> emits settled summary matching full sessions()
    {
      let mut c = session.core.lock();
      c.phase.running = false;
      if let Some(Turn::Agent(a)) = c.state.turns.last_mut() {
        a.blocks.pop();
        a.stop = Some(TurnStop::EndTurn);
        a.ended_at = Some(2000);
      }
    }
    mgr.process_change("s1");
    assert_eq!(emitted.lock().last().unwrap(), &mgr.sessions());
    assert_eq!(emitted.lock().last().unwrap()[0].completed_at, Some(2000));
    assert_eq!(emitted.lock().last().unwrap()[0].live, None, "a settled session has no turn in flight");
    assert_eq!(notes.lock().len(), 3);
    let last = notes.lock()[2].clone();
    assert!(last.ended, "the turn's end takes the Live Activity away");
    assert_eq!(last.state.title, "hello", "with what it showed last");

    // A second turn starting after `mark_dirty` already inserted into `was_running` still fires `start_edge` -> `sync_leases`
    mgr.leases.sync(&Default::default());
    assert!(mgr.leases.held().is_empty());
    mgr.mark_dirty("s1", true);
    session.core.lock().phase.running = true;
    mgr.process_change("s1");
    assert!(mgr.leases.held().contains(&"s1".to_owned()), "turn start after mark_dirty must still sync leases");

    // Promoting a standby copy updates `updated_at` in index and emitted sessions before sorting
    let old_updated = "2020-01-01T00:00:00Z";
    let record2: SessionRecord = serde_json::from_value(json!({
      "id": "s2", "agent": "claude", "cwd": "/w", "title": "standby", "createdAt": "a", "updatedAt": old_updated, "turns": []
    }))
    .unwrap();
    let s2 = AcpSession::new(record2, mgr.session_deps());
    s2.core.lock().status = SessionStatus::Ready;
    {
      let mut st = mgr.state.lock();
      st.live.insert("s2".into(), s2.clone());
      st.pending_copies.insert("s2".into());
    }
    mgr.process_change("s2");
    let pushed_s2 = emitted.lock().last().unwrap().iter().find(|x| x.id == "s2").unwrap().clone();
    assert_ne!(pushed_s2.updated_at, old_updated, "promoted standby must carry mark_owned()'s fresh updated_at");
    assert_eq!(emitted.lock().last().unwrap(), &mgr.sessions());

    // `forget` clears `change_memo` entry without leaking
    mgr.forget("s2");
    assert!(!mgr.state.lock().change_memo.contains_key("s2"));
  }

  #[tokio::test]
  async fn mcp_failure_toasts_dedup_across_sessions_in_one_engine() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = test_manager(dir.path(), None);
    let p1 = mgr.session_deps().policy;
    let p2 = mgr.session_deps().policy;
    let msg = "MCP server `planetscale` failed to start: not logged in";
    assert!(p1.note_mcp_failure_toast(msg));
    assert!(!p2.note_mcp_failure_toast(msg), "a second session in the same engine must not repeat the same MCP failure toast");
    assert!(p2.note_mcp_failure_toast("MCP server `other` failed to start: missing binary"));
  }
}
