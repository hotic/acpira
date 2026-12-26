//! Agent processes given back: idle sessions nobody looks at release theirs on a sweep, and shutdown ends them all

use std::collections::HashSet;
use std::sync::{Arc, Weak};
use std::time::Duration;

use super::{
  DISPOSE_GRACE, IDLE_KEEP, IDLE_KEEP_MIN, IDLE_RELEASE, IDLE_SIDE_KEEP, IDLE_SIDE_KEEP_MIN, IDLE_SIDE_RELEASE, IDLE_SWEEP,
  SessionManager, Trash,
};
use crate::acp::session::AcpSession;
use crate::store::record::RecordSource;
use super::leases::LeaseHold;
use crate::store::session_lease::Claim;

/// How long a finished, restorable summoned child CLI may stay idle before its process is reclaimed.
const IDLE_RELAY_RELEASE: Duration = Duration::from_secs(5 * 60);

/// Whether an unseen, releasable session at `rank` (0 = most recently seen in its partition)
/// should release its agent process now.
fn should_release_idle(is_side: bool, rank: usize, unseen: Duration, after: Duration, keep: usize) -> bool {
  if is_side {
    let side_after = after.min(IDLE_SIDE_RELEASE);
    let side_keep = keep.min(IDLE_SIDE_KEEP);
    let side_min = IDLE_SIDE_KEEP_MIN.min(side_after);
    unseen >= side_after || (rank >= side_keep && unseen >= side_min)
  } else {
    unseen >= after || (rank >= keep && unseen >= IDLE_KEEP_MIN.min(after))
  }
}

/// Every IDLE_SWEEP, background sessions with nothing in flight give their agent process back (`release_idle`)
pub(super) async fn idle_loop(weak: Weak<SessionManager>) {
  loop {
    tokio::time::sleep(IDLE_SWEEP).await;
    let Some(m) = weak.upgrade() else { return };
    if m.state.lock().disposed {
      return;
    }
    m.release_idle(IDLE_RELEASE, IDLE_KEEP).await;
    m.reclaim_idle_relays(IDLE_RELAY_RELEASE).await;
  }
}

impl SessionManager {
  /// End the agent processes of sessions nobody looks at: a live session no viewer shows, with nothing in flight
  /// (`AcpSession::can_let_go`), goes once it has been like that for `after`; beyond the `keep` most recently seen ones,
  /// once it has been like that for IDLE_KEEP_MIN (or `after`, when shorter). Its record is written, its lease released
  /// and the list entry stays; opening it again resumes the native session like after a window reload and replays its
  /// controls (`load_session`). Returns the ids released
  pub async fn release_idle(self: &Arc<Self>, after: Duration, keep: usize) -> Vec<String> {
    let now = tokio::time::Instant::now();
    let live = self.live_sessions();
    let shown: HashSet<String> = self.viewers().iter().filter_map(|v| v.active_id()).collect();
    let yielding = self.yielding.lock().clone();
    // Read outside the manager lock: a session reports its changes into the manager while holding its own lock
    let quiet: Vec<(Arc<AcpSession>, bool)> = live
      .into_iter()
      .map(|s| {
        // Other engines' pages count too: idle release must not move their agent onto a possibly locked SSH login.
        let quiet = !shown.contains(&s.id) && !self.bus.watching(&s.id) && !self.ssh_watching(&s) && !yielding.contains(&s.id) && s.can_let_go();
        (s, quiet)
      })
      .collect();
    let mut idle: Vec<(tokio::time::Instant, Arc<AcpSession>)> = vec![];
    {
      let mut st = self.state.lock();
      if st.disposed {
        return vec![];
      }
      let ids: HashSet<String> = st.live.keys().cloned().collect();
      st.idle_since.retain(|id, _| ids.contains(id));
      for (s, quiet) in quiet {
        if quiet {
          idle.push((*st.idle_since.entry(s.id.clone()).or_insert(now), s));
        } else {
          st.idle_since.remove(&s.id);
        }
      }
    }
    // Partition main sessions and closed side chats so side chats keep their own tighter warm budget
    // without evicting recently visited main sessions from `keep`.
    let (mut side_idle, mut main_idle): (Vec<_>, Vec<_>) = idle.into_iter().partition(|(_, s)| s.is_side_chat());
    main_idle.sort_by_key(|(since, _)| std::cmp::Reverse(*since));
    side_idle.sort_by_key(|(since, _)| std::cmp::Reverse(*since));
    let mut released = vec![];
    for (i, (since, s)) in main_idle.into_iter().enumerate() {
      if should_release_idle(false, i, now.duration_since(since), after, keep) && self.release(&s).await {
        released.push(s.id.clone());
      }
    }
    for (i, (since, s)) in side_idle.into_iter().enumerate() {
      if should_release_idle(true, i, now.duration_since(since), after, keep) && self.release(&s).await {
        released.push(s.id.clone());
      }
    }
    if !released.is_empty() {
      self.sync_leases();
      self.emit_sessions();
      self.deps.store.shrink_memory();
    }
    released
  }

  /// A retiring engine also gives back watched and non-restorable idle processes. A viewer
  /// on the successor must not keep an otherwise quiet agent resident on the old engine.
  pub(crate) async fn release_drained(self: &Arc<Self>) {
    let mut released = false;
    for s in self.live_sessions() {
      if s.ready_to_drain() && self.release_session(&s, true).await {
        released = true;
      }
    }
    if released {
      self.sync_leases();
      self.emit_sessions();
    }
  }

  /// Reclaim idle restorable summoned child processes across all live sessions (including the visible one).
  pub async fn reclaim_idle_relays(&self, after: Duration) -> usize {
    let mut reclaimed = 0;
    for s in self.live_sessions() {
      reclaimed += s.reclaim_idle_relays(after).await;
    }
    reclaimed
  }

  /// Close one idle session's agent process; false when a viewer landed on it or it changed meanwhile. Until the old
  /// process has closed the native session and exited, this engine keeps the lease (no other engine resumes it) and a
  /// reopen here waits (`load_session`)
  pub(super) async fn release(self: &Arc<Self>, s: &Arc<AcpSession>) -> bool {
    self.release_session(s, false).await
  }

  async fn release_session(self: &Arc<Self>, s: &Arc<AcpSession>, draining: bool) -> bool {
    if self.state.lock().loading.contains_key(&s.id) {
      return false;
    }
    let _op = self.session_op(&s.id).await;
    {
      let st = self.state.lock();
      if st.disposed || !st.live.get(&s.id).is_some_and(|live| Arc::ptr_eq(live, s)) {
        return false;
      }
    }
    // Pin before any save or removal: sync_leases may run on another task throughout release.
    let Claim::Held(pin) = self.leases.claim(&s.id) else { return false };
    let close_pin = LeaseHold { leases: &self.leases, id: &s.id, pin };
    let revision = s.core.lock().rev;
    if !self.state.lock().pending_copies.contains(&s.id)
      && let Err(e) = self.deps.store.flush(s.clone() as Arc<dyn RecordSource>).await
    {
      self.log(&format!("session {}: idle release skipped, save failed: {e}", s.id));
      return false;
    }
    if !draining && (!s.can_let_go() || (self.bus.watching(&s.id) && !self.leases.handover_requested(&s.id))) {
      return false;
    }
    let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);
    {
      // A viewer selecting the session sets its active id before it looks the session up here: either this check sees
      // the viewer, or the lookup finds the session gone and loads it from the record just written
      let mut core = s.core.lock();
      if core.rev != revision || AcpSession::busy(&core) || (draining && AcpSession::in_flight_locked(&core)) {
        return false;
      }
      let mut st = self.state.lock();
      let current = st.live.get(&s.id).is_some_and(|l| Arc::ptr_eq(l, s));
      if st.disposed || !current || (!draining && st.viewers.iter().any(|v| v.active_id().as_deref() == Some(s.id.as_str()))) {
        return false;
      }
      // A caller already holding an Arc must see a closed session before it can stage a new turn.
      core.status = acpira_shared::transcript::SessionStatus::Closed;
      st.live.remove(&s.id);
      st.was_running.remove(&s.id);
      st.was_busy.remove(&s.id);
      st.was_waiting.remove(&s.id);
      st.settle_seq.remove(&s.id);
      st.health_seen.remove(&s.id);
      st.dirty.remove(&s.id);
      st.idle_since.remove(&s.id);
      // A promotion that stopped on sign-in held the record against this session's writes; with the session gone the
      // record is the foreign copy again, open to a list edit or the next promotion
      st.pending_copies.remove(&s.id);
      st.closing.insert(s.id.clone(), closed_rx);
    }
    // A pin of its own holds the lease across the close; the session's turn pin (if any) can go now
    let close_pin = close_pin.keep();
    if let Some(pin) = s.drop_lease() {
      self.leases.release(&s.id, pin);
    }
    let (_, closing) = s.shutdown();
    let me = self.clone();
    let id = s.id.clone();
    tokio::spawn(async move {
      if let Some(f) = closing {
        f.await;
      }
      // Clear per-session row-hash and diff-blob caches while the close pin still guards this session id.
      me.deps.store.evict_session_cache(&id).await;
      me.leases.release(&id, close_pin);
      me.state.lock().closing.remove(&id);
      let _ = closed_tx.send(true);
    });
    self.log(&format!("session {}: idle, agent process released", s.id));
    true
  }

  pub(crate) fn begin_drain(&self) {
    self.stop_hosts();
    // dispose starts the kills synchronously; the shutdown pass joins the same completion.
    drop(self.pool.dispose());
    self.search.clear_if_idle();
    self.usage.unload_if_saved();
    self.deps.store.shrink_memory();
  }

  /// Keep the helper discoverable until remote cleanup has finished. If an operation no
  /// longer has a catalogue entry, defer pruning to the following tick.
  pub(crate) fn drain_remote_aliases(&self) -> Option<HashSet<String>> {
    let st = self.state.lock();
    let mut keep: HashSet<_> = st.live.values().filter_map(|s| s.remote_folder().map(|f| f.alias)).collect();
    for id in st.closing.keys().chain(st.loading.keys()).chain(st.pending_copies.iter()) {
      let summary = st.index.iter().find(|s| &s.id == id)?;
      if let Some(f) = acpira_shared::remote::parse_remote_folder(&summary.cwd) {
        keep.insert(f.alias);
      }
    }
    Some(keep)
  }

  pub(crate) fn drain_blockers(&self) -> Vec<String> {
    let (sessions, mut blockers) = {
      let st = self.state.lock();
      let blockers: Vec<_> = st.closing.keys().map(|id| format!("session={id} phase=native-close"))
        .chain(st.loading.keys().map(|id| format!("session={id} phase=session-operation")))
        .chain(st.pending_copies.iter().filter(|id| !st.live.contains_key(*id)).map(|id| format!("session={id} phase=standby-close"))).collect();
      (st.live.values().cloned().collect::<Vec<_>>(), blockers)
    };
    if self.prefs_saves.lock().iter().any(|h| !h.is_finished()) {
      blockers.push("phase=disk-save".to_owned());
    }
    for s in sessions {
      if !s.in_flight() {
        continue;
      }
      let watchers = self.viewers_on(&s.id, None).len();
      let bus = self.bus.watching(&s.id);
      let c = s.core.lock();
      let phases: Vec<_> = [
        ("editing", c.phase.editing), ("staging", c.phase.staging), ("turn", c.phase.running),
        ("permission", !c.perms.pending.is_empty()), ("question", !c.questions.pending.is_empty()),
        ("relay", !c.relays.rounds.is_empty()), ("subagent", c.tree.any_running()),
        ("async-task", crate::acp::transcript::normalize::has_live_async_task(&c.state)),
        ("queue", !c.queue.entries.is_empty()), ("prompt", c.pending_prompt.is_some()), ("plan", c.building_plan),
        ("compaction", c.compaction.completion.is_some()), ("gate", c.hooks.gating),
        ("switching", c.switching), ("rebuilding", c.ultracode.rebuilding),
      ].into_iter().filter_map(|(phase, on)| on.then_some(phase)).collect();
      blockers.push(format!("session={} agent={} peer={} status={:?} phase={} viewers={watchers} bus={bus}",
        s.id, s.agent, c.acp_session_id.as_deref().unwrap_or("-"), c.status, phases.join(",")));
    }
    blockers
  }

  pub async fn dispose(self: &Arc<Self>) {
    self.installs.cancel_all();
    self.bus.stop();
    self.stop_hosts();
    let operations = {
      let mut st = self.state.lock();
      if st.disposed {
        return;
      }
      // Freeze the live wants before taking sessions out of the table. A late sync must not
      // unlease them while their final save or native close is running.
      self.leases.sync(&st.live.keys().chain(&st.pending_copies).cloned().collect());
      st.disposed = true;
      if let Some(h) = st.probe_timer.take() {
        h.abort();
      }
      st.loading.values().cloned().collect::<Vec<_>>()
    };
    for mut done in operations {
      let _ = done.wait_for(|done| *done).await;
    }
    let standby_closes: Vec<_> = {
      let st = self.state.lock();
      st.pending_copies.iter().filter(|id| !st.live.contains_key(*id)).cloned().collect()
    };
    // Agent processes are ended before the host returns (it exits right after): each session closes and kills its process, the pool
    // kills its idle ones, all at once; whatever has not exited within DISPOSE_GRACE is SIGKILLed so nothing outlives the host
    let live: Vec<Arc<AcpSession>> = self.state.lock().live.drain().map(|(_, s)| s).collect();
    let mut procs = Vec::new();
    let mut exits = tokio::task::JoinSet::new();
    for s in live {
      let (proc, closing) = s.shutdown();
      procs.extend(proc);
      if let Some(f) = closing {
        exits.spawn(f);
      }
      if !self.state.lock().pending_copies.contains(&s.id)
        && let Err(e) = self.deps.store.flush(s as Arc<dyn RecordSource>).await
      {
        self.log(&format!("dispose flush failed: {e}"));
      }
    }
    let (pooled, pool_exit) = self.pool.dispose();
    exits.spawn(pool_exit);
    if tokio::time::timeout(DISPOSE_GRACE, async { while exits.join_next().await.is_some() {} }).await.is_err() {
      self.log("agent processes still running at shutdown; killing them");
      procs.extend(pooled.lock().iter().cloned());
      for p in procs {
        p.kill_hard();
      }
      // A signal is not an exit acknowledgement. The close futures also finish remote job cleanup.
      while exits.join_next().await.is_some() {}
    }
    let trash: Vec<(String, Trash)> = self.state.lock().trash.drain().collect();
    for (id, t) in trash {
      t.timer.abort();
      self.deps.store.remove(&id).await;
    }
    self.state.lock().mirrors.clear();
    // Idle releases and explicit handovers own their close futures independently of the live table.
    let closing: Vec<_> = self.state.lock().closing.values().cloned().collect();
    for mut closed in closing {
      let _ = closed.wait_for(|done| *done).await;
    }
    let saves: Vec<_> = self.prefs_saves.lock().drain(..).collect();
    for h in saves {
      let _ = h.await;
    }
    self.usage.flush().await;
    // A failed standby promotion keeps pending_copies set until its remote/native close returns.
    while standby_closes.iter().any(|id| self.state.lock().pending_copies.contains(id)) {
      tokio::time::sleep(Duration::from_millis(25)).await;
    }
    self.state.lock().sync_due = None;
    self.deps.store.dispose().await;
    self.leases.release_all();
    self.sync_index().await;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn side_chats_use_tighter_idle_budget_without_changing_main_budget() {
    let after = IDLE_RELEASE;
    let keep = IDLE_KEEP;
    // Main sessions: top 4 stay warm until 20 min; 5th releases at 2 min.
    assert!(!should_release_idle(false, 0, Duration::from_secs(10 * 60), after, keep));
    assert!(!should_release_idle(false, 3, Duration::from_secs(10 * 60), after, keep));
    assert!(should_release_idle(false, 3, Duration::from_secs(20 * 60), after, keep));
    assert!(should_release_idle(false, 4, Duration::from_secs(2 * 60), after, keep));
    // Closed side chats: only the most recent 1 stays warm up to 5 min; 2nd+ releases at 1 min.
    assert!(!should_release_idle(true, 0, Duration::from_secs(4 * 60), after, keep));
    assert!(should_release_idle(true, 0, Duration::from_secs(5 * 60), after, keep));
    assert!(!should_release_idle(true, 1, Duration::from_secs(30), after, keep));
    assert!(should_release_idle(true, 1, Duration::from_secs(60), after, keep));
    // Explicit zero-wait sweep releases both immediately.
    assert!(should_release_idle(true, 0, Duration::ZERO, Duration::ZERO, 0));
  }
}
