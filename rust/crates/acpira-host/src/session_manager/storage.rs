//! The Storage tab's session side: the view with this engine's view of each session (running, pinned, held by another
//! engine), and the cleanups that touch sessions. Deleting goes through `delete_session` one by one, so the leases,
//! the 30 s undo window, the index sync and the viewers moving on all stay the history list's

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use serde::Deserialize;
use serde::de::IgnoredAny;

use acpira_shared::host_tools::SELF_AGENT_ID;
use acpira_shared::storage::{StorageAction, StorageBlock, StorageDetail, StorageOutcome, StorageResidueKind, StorageSession, StorageSkip, StorageView};

use super::SessionManager;
use crate::i18n::t;
use crate::store::storage::{ExtraDirResidue, FRESH, Residue, Scan, ScanInput, clean, clean_with, residue_kind, scan, scan_residue, session_sizes_for};
use crate::store::transcript_store::TranscriptStore;

/// Reuse a completed scan for tab switches and review dialog opens; Refresh and any cleanup bypass it.
const SCAN_CACHE_TTL: Duration = Duration::from_secs(30);

/// Coordinates storage scans and mutating actions: mutating actions run one at a time, concurrent scans join the pass
/// already in flight, and recent completed scans are reused for short bursts (tab switches, opening review dialogs).
#[derive(Default)]
pub(super) struct StorageCoordinator {
  action: tokio::sync::Mutex<()>,
  scan: parking_lot::Mutex<ScanSlot>,
}

#[derive(Default)]
struct ScanSlot {
  generation: u64,
  mutation: u64,
  running: Option<(u64, tokio::sync::watch::Receiver<Option<Arc<Scan>>>)>,
  last: Option<(Instant, u64, Arc<Scan>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanMode {
  JoinInFlight,
  Fresh,
}

enum ScanRole {
  Wait(tokio::sync::watch::Receiver<Option<Arc<Scan>>>),
  Lead { generation: u64, tx: tokio::sync::watch::Sender<Option<Arc<Scan>>> },
}

struct ScanGuard<'a> {
  slot: &'a parking_lot::Mutex<ScanSlot>,
  generation: u64,
}

impl Drop for ScanGuard<'_> {
  fn drop(&mut self) {
    let mut slot = self.slot.lock();
    if slot.running.as_ref().is_some_and(|(g, _)| *g == self.generation) {
      slot.running = None;
    }
  }
}

impl StorageCoordinator {
  /// Invalidate any scan started before a completed mutation so it cannot overwrite the newer view.
  fn mark_mutated(&self) {
    let mut slot = self.scan.lock();
    slot.mutation += 1;
    slot.running = None;
    slot.last = None;
  }

  /// Run, reuse or join a scan. Under `JoinInFlight`, a recent completed scan for the same mutation generation is
  /// returned immediately, and a slow earlier scan that spanned a mutation retries once against the newer state.
  async fn run_scan<F, Fut>(&self, mode: ScanMode, mut scan_fn: F) -> Arc<Scan>
  where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Scan>,
  {
    loop {
      let (mut_before, role) = {
        let mut slot = self.scan.lock();
        if mode == ScanMode::JoinInFlight
          && let Some((at, mut_gen, cached)) = slot.last.as_ref()
          && *mut_gen == slot.mutation
          && at.elapsed() < SCAN_CACHE_TTL
        {
          return Arc::clone(cached);
        }
        if mode == ScanMode::JoinInFlight
          && let Some((_, rx)) = slot.running.as_ref()
        {
          (slot.mutation, ScanRole::Wait(rx.clone()))
        } else {
          slot.generation += 1;
          let generation = slot.generation;
          let (tx, rx) = tokio::sync::watch::channel(None);
          slot.running = Some((generation, rx));
          (slot.mutation, ScanRole::Lead { generation, tx })
        }
      };
      let scan = match role {
        ScanRole::Wait(mut rx) => {
          let Ok(guard) = rx.wait_for(|v| v.is_some()).await else {
            continue;
          };
          match guard.as_ref() {
            Some(scan) => Arc::clone(scan),
            None => continue,
          }
        }
        ScanRole::Lead { generation, tx } => {
          let _clear = ScanGuard { slot: &self.scan, generation };
          let scan = Arc::new(scan_fn().await);
          {
            let mut slot = self.scan.lock();
            if slot.mutation == mut_before {
              slot.last = Some((Instant::now(), mut_before, Arc::clone(&scan)));
            }
          }
          drop(_clear);
          let _ = tx.send(Some(Arc::clone(&scan)));
          scan
        }
      };
      if mode == ScanMode::JoinInFlight && self.scan.lock().mutation != mut_before {
        continue;
      }
      return scan;
    }
  }
}

/// A plugin version or build output a freeze may be about to name.
fn plugin_fresh(p: &Path, now: SystemTime) -> bool {
  std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok().and_then(|m| now.duration_since(m).ok()).is_none_or(|a| a < FRESH)
}

/// Plugin directory leftovers contributed to storage scans.
fn plugin_extra_dir(root: &Path, now: SystemTime) -> ExtraDirResidue {
  let plugins = root.join(crate::plugins::DIR);
  let items = crate::plugins::store::leftovers(&plugins, &|p| plugin_fresh(p, now))
    .into_iter()
    .map(|l| {
      let (kind, shown) = if l.data {
        (StorageResidueKind::PluginData, plugins.join(crate::plugins::store::DATA).join(&l.id))
      } else {
        (StorageResidueKind::PluginFiles, plugins.join(&l.id))
      };
      (kind, shown, l.targets)
    })
    .collect();
  ExtraDirResidue { dir_name: crate::plugins::DIR.to_owned(), items }
}

/// Re-check plugin leftovers under the plugin state lock before removal so newly enabled versions are preserved.
fn clean_plugins(root: &Path, residue: &[&Residue]) -> (u64, Vec<(String, String)>, Vec<String>) {
  let now = SystemTime::now();
  let still: HashSet<PathBuf> =
    crate::plugins::store::leftovers(&root.join(crate::plugins::DIR), &|p| plugin_fresh(p, now)).into_iter().flat_map(|l| l.targets).collect();
  let (go, kept): (Vec<&Residue>, Vec<&Residue>) = residue.iter().copied().partition(|r| r.targets.iter().all(|t| still.contains(t)));
  let (freed, failed) = clean_with(root, &go, |r, target| {
    // Frozen plugin versions are read-only.
    if matches!(r.item.kind, StorageResidueKind::PluginFiles) {
      let _ = crate::plugins::store::make_removable(target);
    }
  });
  (freed, failed, kept.into_iter().map(|r| r.item.id.clone()).collect())
}

/// What the Storage tab's reply carries back
pub struct StorageReply {
  pub view: StorageView,
  pub outcome: Option<StorageOutcome>,
  pub error: Option<String>,
  /// The shell reveals this in the OS file manager
  pub reveal: Option<PathBuf>,
}

type Stamp = (u64, Option<SystemTime>);

/// What reading a whole record tells, kept per file stamp: the review lists re-open often and a record only changes
/// when its session does
#[derive(Clone, Copy, Default)]
struct Facts {
  subagents: u32,
  /// Bytes slimming would take out; None until asked for
  slim: Option<u64>,
}

static FACTS: LazyLock<parking_lot::Mutex<HashMap<PathBuf, (Stamp, Facts)>>> = LazyLock::new(Default::default);

fn stamp(path: &Path) -> Option<Stamp> {
  std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()))
}

/// The record's subagent count (the transcript is tokenized, not built) and, when `slim`, what dropping its diff
/// texts would free: the record as it is minus the record written the way a page gets it. Blocking
fn facts(store: &TranscriptStore, id: &str, slim: bool, db_subagents: Option<u32>, db_revision: Option<u64>) -> Facts {
  let path = store.dir().join(format!("{id}.json"));
  // A stubless body has no file: its revision stands in for the stamp
  let Some(stamp) = stamp(&path).or_else(|| db_revision.map(|revision| (revision, None))) else { return Facts::default() };
  if let Some((s, f)) = FACTS.lock().get(&path).copied()
    && s == stamp
    && (!slim || f.slim.is_some())
  {
    return f;
  }
  // A database body answers from its rows; its compatibility file's stamp follows it closely enough for this cache
  let f = if let Some(subagents) = db_subagents {
    Facts { subagents, slim: slim.then(|| store.body_text(id, false).and_then(|raw| slim_gain(&raw))).flatten() }
  } else {
    let Ok(raw) = std::fs::read(&path) else { return Facts::default() };
    // A packed record's stub counts what its archive holds; slimming passes it over (`slim_record`)
    let packed = crate::store::pack::maybe_stub(&raw);
    let raw = if packed { crate::store::pack::expand_raw(store.dir(), raw) } else { raw };
    #[derive(Deserialize)]
    struct Subagents {
      #[serde(default)]
      subagents: Option<Vec<IgnoredAny>>,
    }
    let subagents = serde_json::from_slice::<Subagents>(&raw).ok().and_then(|s| s.subagents).map_or(0, |s| s.len() as u32);
    Facts { subagents, slim: slim.then(|| if packed { Some(0) } else { slim_gain(&raw) }).flatten() }
  };
  FACTS.lock().insert(path, (stamp, f));
  f
}

/// Compute `facts` across `ids` using a single batch DB subagent query and scoped parallelism for cold entries.
fn batch_facts(store: &TranscriptStore, ids: &[String], slim: bool, revisions: &HashMap<String, u64>) -> Vec<Facts> {
  let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
  let db_subagents = store.body_subagent_counts(&id_refs);
  let work = |batch: &[String]| -> Vec<Facts> {
    batch.iter().map(|id| facts(store, id, slim, db_subagents.get(id).copied(), revisions.get(id).copied())).collect()
  };
  const PER_WORKER: usize = 32;
  const MAX_WORKERS: usize = 4;
  if ids.len() <= PER_WORKER {
    return work(ids);
  }
  let workers = ids.len().div_ceil(PER_WORKER).min(MAX_WORKERS).min(std::thread::available_parallelism().map_or(1, |n| n.get()));
  if workers <= 1 {
    return work(ids);
  }
  std::thread::scope(|scope| {
    let mut chunks = ids.chunks(ids.len().div_ceil(workers));
    let first = chunks.next().unwrap_or_default();
    let work = &work;
    let handles: Vec<_> = chunks.map(|c| (c, scope.spawn(move || work(c)))).collect();
    let mut out = work(first);
    for (c, handle) in handles {
      match handle.join() {
        Ok(part) => out.extend(part),
        Err(_) => out.extend(work(c)),
      }
    }
    out
  })
}

/// Bytes a record would lose without its whole-file diff texts; None when it does not parse
pub(crate) fn slim_gain(raw: &[u8]) -> Option<u64> {
  let record: crate::store::record::SessionRecord = serde_json::from_slice(raw).ok()?;
  let slim = acpira_shared::transcript::encode_for_view(|| serde_json::to_vec(&record)).ok()?;
  let full = serde_json::to_vec(&record).ok()?;
  Some(full.len().saturating_sub(slim.len()) as u64)
}

impl SessionManager {
  /// ACPIRA_HOME, where the leases live too
  pub(crate) fn data_root(&self) -> PathBuf {
    self.deps.lease_root.clone()
  }

  /// Built-in agent session ids currently running here or held by another engine: their `tmp/` scratch folders stay.
  fn active_builtin_agent_sessions(&self, sessions: &[acpira_shared::transcript::SessionSummary]) -> HashSet<String> {
    let mut active = HashSet::new();
    for s in self.live_sessions() {
      if s.agent == SELF_AGENT_ID
        && (s.is_running() || self.leases.held_elsewhere(&s.id))
        && let Some(acp) = s.acp_session_id()
      {
        active.insert(acp);
      }
    }
    for s in sessions {
      if s.agent == SELF_AGENT_ID
        && let Some(acp) = &s.acp_session_id
        && (self.mirror_of(&s.id).is_some() || self.leases.held_elsewhere(&s.id))
      {
        active.insert(acp.clone());
      }
    }
    active
  }

  async fn scan_storage(self: &Arc<Self>) -> Scan {
    // Other windows' sessions count too: reconcile with the directory first
    self.refresh_index().await;
    let sessions = {
      let mut all = self.state.lock().index.clone();
      all.extend(self.host_summaries(&all));
      all
    };
    let active_agent_sessions = self.active_builtin_agent_sessions(&sessions);
    // Streaming per-worker WAL matcher checks blobs in one pass without contending on `SessionDb::reader`
    let body_matcher = Some(self.deps.store.blob_matcher_factory());
    let (body_sizes, body_revisions, trashed) =
      tokio::join!(self.deps.store.body_sizes(), self.deps.store.body_revisions_map(), self.deps.store.trashed_summaries());
    let root = self.data_root();
    let sessions_dir = self.deps.store.dir().to_path_buf();
    let agent_sessions_root = Some(acpira_agent::acp::sessions_root(&root));
    let fallback = (root.clone(), sessions_dir.clone(), agent_sessions_root.clone());
    tokio::task::spawn_blocking(move || {
      let now = SystemTime::now();
      let extra_dirs = vec![plugin_extra_dir(&root, now)];
      scan(&ScanInput {
        root,
        sessions_dir,
        agent_sessions_root,
        sessions,
        body: None,
        body_matcher,
        body_sizes,
        body_revisions,
        trashed,
        active_agent_sessions,
        extra_dirs,
        now,
      })
    })
    .await
    .unwrap_or_else(|_| {
      scan(&ScanInput {
        root: fallback.0,
        sessions_dir: fallback.1,
        agent_sessions_root: fallback.2,
        sessions: vec![],
        body: None,
        body_matcher: None,
        body_sizes: HashMap::new(),
        body_revisions: HashMap::new(),
        trashed: vec![],
        active_agent_sessions: HashSet::new(),
        extra_dirs: vec![],
        now: SystemTime::now(),
      })
    })
  }

  async fn scan_storage_shared(self: &Arc<Self>, mode: ScanMode) -> Arc<Scan> {
    self.storage.run_scan(mode, || self.scan_storage()).await
  }

  /// Verify only the leftover kinds referenced by `ids`, skipping unrelated directories and owned files.
  async fn scan_residue_for(self: &Arc<Self>, kinds: &HashSet<StorageResidueKind>) -> Vec<Residue> {
    if kinds.is_empty() {
      return vec![];
    }
    let needs_sessions = kinds.contains(&StorageResidueKind::Blob)
      || kinds.contains(&StorageResidueKind::Unreadable)
      || kinds.contains(&StorageResidueKind::AgentLog)
      || kinds.contains(&StorageResidueKind::TempFiles);
    let needs_blobs = kinds.contains(&StorageResidueKind::Blob);
    let needs_agent = kinds.contains(&StorageResidueKind::AgentLog);
    let needs_temp = kinds.contains(&StorageResidueKind::TempFiles);
    let needs_plugins = kinds.contains(&StorageResidueKind::PluginFiles) || kinds.contains(&StorageResidueKind::PluginData);
    let sessions = if needs_sessions {
      self.refresh_index().await;
      let mut all = self.state.lock().index.clone();
      all.extend(self.host_summaries(&all));
      all
    } else {
      vec![]
    };
    let active_agent_sessions = if needs_temp { self.active_builtin_agent_sessions(&sessions) } else { HashSet::new() };
    let body_matcher = needs_blobs.then(|| self.deps.store.blob_matcher_factory());
    let body_sizes = if needs_blobs { self.deps.store.body_sizes().await } else { HashMap::new() };
    let trashed = if needs_agent { self.deps.store.trashed_summaries().await } else { vec![] };
    let root = self.data_root();
    let sessions_dir = self.deps.store.dir().to_path_buf();
    let agent_sessions_root = Some(acpira_agent::acp::sessions_root(&root));
    let kinds = kinds.clone();
    tokio::task::spawn_blocking(move || {
      let now = SystemTime::now();
      let extra_dirs = if needs_plugins { vec![plugin_extra_dir(&root, now)] } else { vec![] };
      scan_residue(
        &ScanInput {
          root,
          sessions_dir,
          agent_sessions_root,
          sessions,
          body: None,
          body_matcher,
          body_sizes,
          body_revisions: HashMap::new(),
          trashed,
          active_agent_sessions,
          extra_dirs,
          now,
        },
        &kinds,
      )
    })
    .await
    .unwrap_or_default()
  }

  /// Why this session cannot be picked right now
  pub(super) fn storage_block(&self, id: &str, pinned: bool) -> Option<StorageBlock> {
    if self.live(id).is_some_and(|s| s.is_running()) {
      Some(StorageBlock::Running)
    } else if self.mirror_of(id).is_some() || self.leases.held_elsewhere(id) {
      Some(StorageBlock::Elsewhere)
    } else if pinned {
      Some(StorageBlock::Pinned)
    } else {
      None
    }
  }

  async fn storage_details(self: &Arc<Self>, scan: &Scan, detail: &[StorageDetail]) -> StorageView {
    let mut view = scan.view.clone();
    if detail.contains(&StorageDetail::Sessions) {
      let index: Vec<_> = self.state.lock().index.clone();
      let slim = detail.contains(&StorageDetail::Slim);
      let ids: Vec<String> = index.iter().map(|s| s.id.clone()).collect();
      let revisions = self.deps.store.body_revisions_map().await;
      let store = self.deps.store.clone();
      let facts: Vec<Facts> = tokio::task::spawn_blocking(move || batch_facts(&store, &ids, slim, &revisions)).await.unwrap_or_default();
      let rows = index
        .into_iter()
        .zip(facts.into_iter().chain(std::iter::repeat(Facts::default())))
        .map(|(s, f)| StorageSession {
          bytes: scan.usage.get(&s.id).map(|u| u.total()).unwrap_or(0),
          subagents: (f.subagents > 0).then_some(f.subagents),
          blocked: self.storage_block(&s.id, s.pinned.unwrap_or(false)),
          open: self.live(&s.id).is_some(),
          slim: if slim { f.slim } else { None },
          id: s.id,
          title: s.title,
          agent: s.agent,
          cwd: s.cwd,
          updated_at: s.updated_at,
        })
        .collect();
      view.sessions = Some(rows);
    }
    if detail.contains(&StorageDetail::Residue) {
      view.residue = Some(scan.residue.iter().map(|r| r.item.clone()).collect());
    }
    view
  }

  /// The Storage tab: the data root by owner, plus what the open review needs (reusing a recent scan when fresh).
  pub async fn storage_view(self: &Arc<Self>, detail: &[StorageDetail]) -> StorageView {
    let scan = self.scan_storage_shared(ScanMode::JoinInFlight).await;
    self.storage_details(&scan, detail).await
  }

  /// Like `storage_view`, bypassing the short-lived scan cache (header Refresh click).
  pub async fn storage_view_fresh(self: &Arc<Self>, detail: &[StorageDetail]) -> StorageView {
    let scan = self.scan_storage_shared(ScanMode::Fresh).await;
    self.storage_details(&scan, detail).await
  }

  pub async fn storage_action(self: &Arc<Self>, action: StorageAction, detail: &[StorageDetail]) -> StorageReply {
    let kind = action.kind().to_owned();
    let mut outcome = StorageOutcome { action: kind, done: vec![], skipped: vec![], freed: 0 };
    let mut reveal = None;
    let mutating = !matches!(action, StorageAction::Reveal { .. });
    let _guard = if mutating { Some(self.storage.action.lock().await) } else { None };
    let result: Result<()> = async {
      match action {
        StorageAction::DeleteSessions { ids } => self.storage_delete(&ids, &mut outcome).await,
        StorageAction::RestoreSessions { ids } => {
          for id in ids {
            match self.restore_session(&id).await {
              Ok(()) => outcome.done.push(id),
              Err(e) => outcome.skipped.push(StorageSkip { id, reason: format!("{e:#}") }),
            }
          }
        }
        StorageAction::CleanResidue { ids } => self.storage_clean(&ids, &mut outcome).await,
        StorageAction::SlimSessions { ids } => self.storage_slim(&ids, &mut outcome).await,
        StorageAction::Reveal { path } => reveal = Some(self.storage_reveal(path).await?),
      }
      Ok(())
    }
    .await;
    let scan = if mutating {
      self.storage.mark_mutated();
      self.scan_storage_shared(ScanMode::Fresh).await
    } else {
      self.scan_storage_shared(ScanMode::JoinInFlight).await
    };
    let view = self.storage_details(&scan, detail).await;
    StorageReply { view, outcome: Some(outcome), error: result.err().map(|e| format!("{e:#}")), reveal }
  }

  async fn storage_delete(self: &Arc<Self>, ids: &[String], outcome: &mut StorageOutcome) {
    // Reconcile with disk first so pins or deletions from another window are seen before deleting
    self.refresh_index().await;
    let sizes: HashMap<String, u64> = {
      let sessions = self.state.lock().index.clone();
      let body_sizes = self.deps.store.body_sizes().await;
      let root = self.data_root();
      let sessions_dir = self.deps.store.dir().to_path_buf();
      let agent_sessions_root = Some(acpira_agent::acp::sessions_root(&root));
      let wanted = ids.to_vec();
      tokio::task::spawn_blocking(move || {
        let set: HashSet<&str> = wanted.iter().map(String::as_str).collect();
        session_sizes_for(
          &ScanInput {
            root,
            sessions_dir,
            agent_sessions_root,
            sessions,
            body: None,
            body_matcher: None,
            body_sizes,
            body_revisions: HashMap::new(),
            trashed: vec![],
            active_agent_sessions: HashSet::new(),
            extra_dirs: vec![],
            now: SystemTime::now(),
          },
          &set,
        )
      })
      .await
      .unwrap_or_default()
    };
    for id in ids {
      let listed_pinned = self.state.lock().index.iter().find(|s| &s.id == id).map(|s| s.pinned.unwrap_or(false));
      let Some(listed_pinned) = listed_pinned else {
        outcome.skipped.push(StorageSkip { id: id.clone(), reason: t("host.storage.gone") });
        continue;
      };
      // Prefer the live session's pin state when an unpin/pin save is still flushing to the index
      let pinned = self.live(id).map_or(listed_pinned, |s| s.summary().pinned.unwrap_or(false));
      if let Some(block) = self.storage_block(id, pinned) {
        outcome.skipped.push(StorageSkip { id: id.clone(), reason: block_reason(block) });
        continue;
      }
      match self.delete_session(id).await {
        Ok(()) => {
          outcome.freed += sizes.get(id).copied().unwrap_or(0);
          outcome.done.push(id.clone());
        }
        Err(e) => outcome.skipped.push(StorageSkip { id: id.clone(), reason: format!("{e:#}") }),
      }
    }
  }

  async fn storage_clean(self: &Arc<Self>, ids: &[String], outcome: &mut StorageOutcome) {
    // What the review showed may have changed: verify only the leftover kinds referenced by `ids`
    let kinds: HashSet<StorageResidueKind> = ids.iter().filter_map(|id| residue_kind(id)).collect();
    let residue = self.scan_residue_for(&kinds).await;
    let by_id: HashMap<&str, &Residue> = residue.iter().map(|r| (r.item.id.as_str(), r)).collect();
    let root = self.data_root();
    let mut files = vec![];
    let mut seen_ids = HashSet::new();
    for id in ids {
      if !seen_ids.insert(id.as_str()) {
        continue;
      }
      let Some(&r) = by_id.get(id.as_str()) else {
        outcome.skipped.push(StorageSkip { id: id.clone(), reason: t("host.storage.gone") });
        continue;
      };
      if let Some(session) = &r.session {
        // The store remembers unreadable records; removing through it forgets them too
        self.deps.store.remove(session).await;
        outcome.freed += r.item.bytes;
        outcome.done.push(id.clone());
      } else {
        files.push(r.clone());
      }
    }
    use acpira_shared::storage::StorageResidueKind as Kind;
    let (plugin, other): (Vec<Residue>, Vec<Residue>) = files.iter().cloned().partition(|r| matches!(r.item.kind, Kind::PluginFiles | Kind::PluginData));
    let root2 = root.clone();
    let (freed, mut failed) = tokio::task::spawn_blocking(move || clean(&root2, &other.iter().collect::<Vec<_>>())).await.unwrap_or_else(|e| {
      (0, files.iter().filter(|r| !matches!(r.item.kind, Kind::PluginFiles | Kind::PluginData)).map(|r| (r.item.id.clone(), e.to_string())).collect())
    });
    outcome.freed += freed;
    let mut kept = vec![];
    if !plugin.is_empty() {
      // Under the plugin state's lock, checked again: an enable since the scan may need a version again
      let plugins = root.join(crate::plugins::DIR);
      let (root2, ids) = (root.clone(), plugin.iter().map(|r| r.item.id.clone()).collect::<Vec<_>>());
      let done = crate::plugins::store::with_state_lock(&plugins, move || {
        let (freed, failed, kept) = clean_plugins(&root2, &plugin.iter().collect::<Vec<_>>());
        // Versions gone, the shared files only they linked go too
        (freed + crate::plugins::store::prune_blobs(&root2.join(crate::plugins::DIR)), failed, kept)
      })
      .await;
      match done {
        Ok((freed, f, k)) => {
          outcome.freed += freed;
          failed.extend(f);
          kept = k;
        }
        Err(e) => failed.extend(ids.into_iter().map(|id| (id, format!("{e:#}")))),
      }
    }
    for r in &files {
      if kept.contains(&r.item.id) {
        outcome.skipped.push(StorageSkip { id: r.item.id.clone(), reason: t("host.storage.gone") });
        continue;
      }
      match failed.iter().find(|(id, _)| id == &r.item.id) {
        Some((id, e)) => {
          self.log(&format!("storage: removing {id} failed: {e}"));
          outcome.skipped.push(StorageSkip { id: id.clone(), reason: e.clone() });
        }
        None => outcome.done.push(r.item.id.clone()),
      }
    }
  }

  /// Rewrite each record without its whole-file diff texts, the way a page gets it (`encode_for_view`); the diff lines
  /// stay. Pinned sessions may be slimmed (nothing visible goes); a session running, held elsewhere or open here is not
  async fn storage_slim(self: &Arc<Self>, ids: &[String], outcome: &mut StorageOutcome) {
    for id in ids {
      match self.slim_record(id).await {
        Ok(freed) => {
          outcome.freed += freed;
          outcome.done.push(id.clone());
        }
        Err(e) => outcome.skipped.push(StorageSkip { id: id.clone(), reason: format!("{e:#}") }),
      }
    }
  }

  async fn slim_record(self: &Arc<Self>, id: &str) -> Result<u64> {
    match self.storage_block(id, false) {
      Some(b) => return Err(anyhow::anyhow!(block_reason(b))),
      None if self.live(id).is_some() => return Err(anyhow::anyhow!(t("host.storage.open"))),
      None => {}
    }
    let _hold = self.hold_record(id).await?;
    let path = self.deps.store.dir().join(format!("{id}.json"));
    // A packed record is compressed already: slimming would write it back whole and free nothing
    if std::fs::read(&path).is_ok_and(|raw| crate::store::pack::maybe_stub(&raw)) {
      return Ok(0);
    }
    let before = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let record = self.deps.store.load_detailed(id).await.map_err(|e| anyhow::anyhow!(e.detail()))?;
    let slim = acpira_shared::transcript::encode_for_view(|| serde_json::to_vec(&record))?;
    let whole = serde_json::to_vec(&record)?.len();
    // Nothing to drop: leave the file (and its stamp) as it is
    if slim.len() >= whole {
      return Ok(0);
    }
    // Read back, every source is `omitted` and serializes as such from now on
    let slimmed: crate::store::record::SessionRecord = serde_json::from_slice(&slim)?;
    self.deps.store.flush(Arc::new(slimmed)).await?;
    // A database body's file is its small stub: what went is the text itself
    let store = self.deps.store.clone();
    let key = id.to_owned();
    if tokio::task::spawn_blocking(move || store.body_subagents(&key)).await.ok().flatten().is_some() {
      return Ok(whole.saturating_sub(slim.len()) as u64);
    }
    let after = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(before);
    Ok(before.saturating_sub(after))
  }

  /// The data root, or a place inside it (or a leftover the scan lists): never an arbitrary path from the page
  pub async fn storage_reveal(self: &Arc<Self>, path: Option<String>) -> Result<PathBuf> {
    let root = self.data_root();
    let Some(p) = path.map(PathBuf::from) else { return Ok(root) };
    let base = std::fs::canonicalize(&root).unwrap_or(root.clone());
    let inside = std::fs::canonicalize(&p).is_ok_and(|c| c.starts_with(&base));
    if inside {
      return Ok(p);
    }
    let legacy = self.scan_residue_for(&HashSet::from([StorageResidueKind::Legacy])).await;
    if legacy.iter().any(|r| Path::new(&r.item.path) == p) {
      return Ok(p);
    }
    Err(anyhow::anyhow!(t("host.storage.outside")))
  }
}

fn block_reason(b: StorageBlock) -> String {
  t(match b {
    StorageBlock::Pinned => "host.storage.pinned",
    StorageBlock::Running => "host.storage.running",
    StorageBlock::Elsewhere => "host.sessionBusyElsewhere",
  })
}

#[cfg(test)]
mod tests {
  use std::sync::atomic::{AtomicUsize, Ordering};

  use super::*;
  use acpira_shared::storage::StorageView;

  fn dummy_scan(tag: &str) -> Scan {
    Scan {
      view: StorageView { root: tag.into(), total: 0, segments: vec![], other: vec![], scanned_at: tag.into(), sessions: None, residue: None },
      usage: HashMap::new(),
      residue: vec![],
    }
  }

  #[tokio::test]
  async fn coordinator_coalesces_concurrent_scans_into_one_walk() {
    let coord = Arc::new(StorageCoordinator::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());

    let (c1, calls1, s1, r1) = (coord.clone(), calls.clone(), started.clone(), release.clone());
    let first = tokio::spawn(async move {
      c1.run_scan(ScanMode::JoinInFlight, || {
        let (calls, started, release) = (calls1.clone(), s1.clone(), r1.clone());
        async move {
          let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
          started.notify_one();
          release.notified().await;
          dummy_scan(&format!("scan-{n}"))
        }
      })
      .await
    });

    started.notified().await;
    let (c2, calls2) = (coord.clone(), calls.clone());
    let second = tokio::spawn(async move {
      c2.run_scan(ScanMode::JoinInFlight, || {
        let calls = calls2.clone();
        async move {
          calls.fetch_add(1, Ordering::SeqCst);
          dummy_scan("unexpected-second")
        }
      })
      .await
    });

    tokio::task::yield_now().await;
    release.notify_one();
    let (a, b) = tokio::join!(first, second);
    assert_eq!(a.unwrap().view.root, "scan-1");
    assert_eq!(b.unwrap().view.root, "scan-1");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
  }

  #[tokio::test]
  async fn coordinator_retries_stale_scan_after_mutation() {
    let coord = Arc::new(StorageCoordinator::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());

    let (c1, calls1, s1, r1) = (coord.clone(), calls.clone(), started.clone(), release.clone());
    let reader = tokio::spawn(async move {
      c1.run_scan(ScanMode::JoinInFlight, || {
        let (calls, started, release) = (calls1.clone(), s1.clone(), r1.clone());
        async move {
          let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
          if n == 1 {
            started.notify_one();
            release.notified().await;
          }
          dummy_scan(&format!("scan-{n}"))
        }
      })
      .await
    });

    started.notified().await;
    // Mutation lands while scan-1 is still in flight; reader must not return stale scan-1
    coord.mark_mutated();
    let post = coord.run_scan(ScanMode::Fresh, || async { dummy_scan("post-clean") }).await;
    assert_eq!(post.view.root, "post-clean");

    release.notify_one();
    let got = reader.await.unwrap();
    assert_ne!(got.view.root, "scan-1", "pre-mutation scan must not be returned after mark_mutated");
    assert_eq!(got.view.root, "post-clean", "reuses the completed post-mutation scan instead of walking again");

    // When a mutation lands without a follow-up cached scan yet, the stale reader must run a fresh pass
    let calls2 = Arc::new(AtomicUsize::new(0));
    let started2 = Arc::new(tokio::sync::Notify::new());
    let release2 = Arc::new(tokio::sync::Notify::new());
    let (c2, calls2_c, s2, r2) = (coord.clone(), calls2.clone(), started2.clone(), release2.clone());
    coord.mark_mutated();
    let reader2 = tokio::spawn(async move {
      c2.run_scan(ScanMode::JoinInFlight, || {
        let (calls, started, release) = (calls2_c.clone(), s2.clone(), r2.clone());
        async move {
          let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
          if n == 1 {
            started.notify_one();
            release.notified().await;
          }
          dummy_scan(&format!("retry-{n}"))
        }
      })
      .await
    });
    started2.notified().await;
    coord.mark_mutated();
    release2.notify_one();
    let got2 = reader2.await.unwrap();
    assert_eq!(got2.view.root, "retry-2");
  }

  #[tokio::test]
  async fn coordinator_reuses_recent_scan_until_fresh_or_mutated() {
    let coord = Arc::new(StorageCoordinator::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let next = || {
      let calls = calls.clone();
      async move {
        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
        dummy_scan(&format!("scan-{n}"))
      }
    };
    let a = coord.run_scan(ScanMode::JoinInFlight, next).await;
    let b = coord.run_scan(ScanMode::JoinInFlight, next).await;
    assert_eq!(a.view.root, "scan-1");
    assert_eq!(b.view.root, "scan-1");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let c = coord.run_scan(ScanMode::Fresh, next).await;
    assert_eq!(c.view.root, "scan-2");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    coord.mark_mutated();
    let d = coord.run_scan(ScanMode::JoinInFlight, next).await;
    assert_eq!(d.view.root, "scan-3");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
  }
}
