//! The Storage tab's file-system side: what the data root holds by owner (`scan`), the leftovers nothing needs any more
//! and their removal (`clean`). Blocking std::fs throughout, run on the blocking pool. Sessions themselves are never
//! deleted here: that goes through `SessionManager` (`session_manager/storage.rs`), with its leases and undo window.
//!
//! Ownership follows what the records reference, never what a file name looks like: a file the rules cannot place is
//! counted under "other" rather than offered for cleaning

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::Value;

use acpira_shared::storage::{StorageEntry, StorageResidue, StorageResidueKind, StorageSegment, StorageSegmentKind, StorageView};
use acpira_shared::transcript::SessionSummary;

use super::blob_pool;
use super::db::{DB_FILE, migration};
use super::record::SessionRecord;
use super::transcript_store::is_session_id;
use acpira_shared::host_tools::SELF_AGENT_ID;

/// Younger than this, an unreferenced agent log or attachment may belong to a session whose record is still on its way
/// (another window's first write, a prompt being staged), and a stopped engine's log may be wanted for a crash report
pub const FRESH: Duration = Duration::from_secs(24 * 3600);
/// Shared tab backups are kept at least this long, and always while the ledger can still put one back
pub const BACKUP_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
/// The extension's globalStorage folder name (`publisher.name`), the only legacy folder ever removed
const LEGACY_DIR: &str = "hotic.acpira";

/// Reads a database-backed session's record text; None when the session's record file is the record
pub type BodyText = std::sync::Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// Extra top-level directory leftovers contributed by an upper layer (for example plugins).
#[derive(Debug, Clone)]
pub struct ExtraDirResidue {
  /// Directory name directly under `root` whose accounted bytes exclude the reported residue.
  pub dir_name: String,
  /// `(kind, display_path, removal_targets)` for each leftover item inside `dir_name`.
  pub items: Vec<(StorageResidueKind, PathBuf, Vec<PathBuf>)>,
}

pub struct ScanInput {
  pub root: PathBuf,
  /// The transcript store's directory, `<root>/sessions` outside tests
  pub sessions_dir: PathBuf,
  /// Built-in agent sessions directory (`<root>/agent/sessions` by default).
  pub agent_sessions_root: Option<PathBuf>,
  /// The reconciled session list
  pub sessions: Vec<SessionSummary>,
  /// A database-backed session's record text (`TranscriptStore::body_text`), read one session at a time while its
  /// blob folder is placed; None for a session whose record file is the record
  pub body: Option<BodyText>,
  /// Bytes each database body takes in `sessions.db` (`TranscriptStore::body_sizes`)
  pub body_sizes: HashMap<String, u64>,
  /// Sessions waiting in the trash that have no record file there (`TranscriptStore::trashed_summaries`): the
  /// built-in agent logs they drive stay for their undo
  pub trashed: Vec<SessionSummary>,
  /// Additional per-directory leftovers (such as plugins) provided by upper layers.
  pub extra_dirs: Vec<ExtraDirResidue>,
  pub now: SystemTime,
}

/// What one session takes on disk
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SessionUsage {
  pub record: u64,
  pub blobs: u64,
  /// The built-in agent's log and folder
  pub log: u64,
}

impl SessionUsage {
  pub fn total(&self) -> u64 {
    self.record + self.blobs + self.log
  }
}

/// A leftover and the paths removing it takes
#[derive(Debug, Clone)]
pub struct Residue {
  pub item: StorageResidue,
  pub targets: Vec<PathBuf>,
  /// An unreadable record goes through the transcript store (it remembers unreadable files)
  pub session: Option<String>,
}

pub struct Scan {
  pub view: StorageView,
  pub usage: HashMap<String, SessionUsage>,
  pub residue: Vec<Residue>,
}

#[derive(Debug, Default, Clone, Copy)]
struct Du {
  bytes: u64,
  newest: Option<SystemTime>,
}

impl Du {
  fn add(&mut self, o: Du) {
    self.bytes += o.bytes;
    self.newest = self.newest.max(o.newest);
  }
}

/// Size and newest file mtime of a path (a folder's own mtime is left out: it moves whenever an entry is added or
/// removed). Symlinks count as themselves and are never followed: a link out of the root must not pull a whole other
/// tree into the numbers, and is never followed by a removal either
fn du(path: &Path) -> Du {
  let Ok(meta) = std::fs::symlink_metadata(path) else { return Du::default() };
  let mut out = if meta.is_dir() { Du::default() } else { Du { bytes: meta.len(), newest: meta.modified().ok() } };
  if meta.is_dir()
    && let Ok(rd) = std::fs::read_dir(path)
  {
    for e in rd.flatten() {
      out.add(du(&e.path()));
    }
  }
  out
}

fn older(d: &Du, now: SystemTime, age: Duration) -> bool {
  d.newest.and_then(|m| now.duration_since(m).ok()).is_some_and(|a| a >= age)
}

fn iso(t: Option<SystemTime>) -> String {
  let ms = t.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
  acpira_shared::time::iso_of_ms(ms)
}

fn kind_tag(k: StorageResidueKind) -> &'static str {
  match k {
    StorageResidueKind::AgentLog => "agentLog",
    StorageResidueKind::EngineLog => "engineLog",
    StorageResidueKind::Blob => "blob",
    StorageResidueKind::Unreadable => "unreadable",
    StorageResidueKind::Backup => "backup",
    StorageResidueKind::Legacy => "legacy",
    StorageResidueKind::PluginFiles => "pluginFiles",
    StorageResidueKind::PluginData => "pluginData",
  }
}

/// The residue kind encoded in a leftover id (`"<kind>:<path>"`).
pub fn residue_kind(id: &str) -> Option<StorageResidueKind> {
  let (tag, _) = id.split_once(':')?;
  match tag {
    "agentLog" => Some(StorageResidueKind::AgentLog),
    "engineLog" => Some(StorageResidueKind::EngineLog),
    "blob" => Some(StorageResidueKind::Blob),
    "unreadable" => Some(StorageResidueKind::Unreadable),
    "backup" => Some(StorageResidueKind::Backup),
    "legacy" => Some(StorageResidueKind::Legacy),
    "pluginFiles" => Some(StorageResidueKind::PluginFiles),
    "pluginData" => Some(StorageResidueKind::PluginData),
    _ => None,
  }
}

fn leftover(kind: StorageResidueKind, shown: &Path, d: Du, targets: Vec<PathBuf>, session: Option<String>) -> Residue {
  let path = shown.to_string_lossy().into_owned();
  let preselected = matches!(kind, StorageResidueKind::AgentLog | StorageResidueKind::EngineLog | StorageResidueKind::PluginFiles);
  Residue {
    item: StorageResidue { id: format!("{}:{path}", kind_tag(kind)), kind, path, bytes: d.bytes, modified_at: iso(d.newest), preselected },
    targets,
    session,
  }
}

fn names(dir: &Path) -> Vec<(String, PathBuf)> {
  let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
  let mut out: Vec<(String, PathBuf)> = rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect();
  out.sort();
  out
}

fn is_dir(p: &Path) -> bool {
  std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// The built-in agent's session id a record file drives, read without building the transcript
fn builtin_session_of(path: &Path) -> Option<String> {
  #[derive(Deserialize)]
  #[serde(rename_all = "camelCase")]
  struct Owner {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    acp_session_id: Option<String>,
  }
  let owner: Owner = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
  owner.acp_session_id.filter(|_| owner.agent == SELF_AGENT_ID)
}

#[derive(Default)]
struct Tally {
  segments: HashMap<StorageSegmentKind, (u64, u64)>,
  other: HashMap<String, (PathBuf, u64)>,
}

impl Tally {
  fn seg(&mut self, k: StorageSegmentKind, bytes: u64, count: u64) {
    let e = self.segments.entry(k).or_default();
    e.0 += bytes;
    e.1 += count;
  }
  fn other(&mut self, name: &str, path: &Path, bytes: u64) {
    self.other.entry(name.to_owned()).or_insert_with(|| (path.to_path_buf(), 0)).1 += bytes;
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentLogScope {
  All,
  LeftoversOnly,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DirScope {
  All,
  LeftoversOnly,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionScanScope {
  All,
  UnreadableOnly,
}

fn scan_sessions(
  input: &ScanInput,
  scope: SessionScanScope,
  listed: &HashSet<&str>,
  t: &mut Tally,
  usage: &mut HashMap<String, SessionUsage>,
  residue: &mut Vec<Residue>,
) {
  let now = input.now;
  let sessions_dir = &input.sessions_dir;
  let mut has_record: HashSet<String> = HashSet::new();
  let mut unreadable: HashSet<String> = HashSet::new();
  let mut seen: HashSet<(u64, u64)> = HashSet::new();
  let entries = names(sessions_dir);
  for (name, path) in &entries {
    let Some(id) = name.strip_suffix(".json").filter(|id| is_session_id(id)) else { continue };
    if is_dir(path) {
      continue;
    }
    let size = du(path);
    // A record the list does not know is either one another window just wrote or one that does not parse
    let readable = listed.contains(id)
      || std::fs::read(path).ok().is_none_or(|raw| serde_json::from_slice::<SessionRecord>(&raw).is_ok_and(|r| r.id == id));
    if readable {
      has_record.insert(id.to_owned());
      // A database body counts with its session; the database file itself is added to the segment below
      usage.entry(id.to_owned()).or_default().record = size.bytes + input.body_sizes.get(id).copied().unwrap_or(0);
      t.seg(StorageSegmentKind::Sessions, size.bytes, 1);
    } else {
      unreadable.insert(id.to_owned());
      let mut d = size;
      let mut targets = vec![path.clone()];
      let blobs = sessions_dir.join(id);
      if is_dir(&blobs) {
        d.add(du(&blobs));
        targets.push(blobs);
      }
      residue.push(leftover(StorageResidueKind::Unreadable, path, d, targets, Some(id.to_owned())));
    }
  }
  if scope == SessionScanScope::UnreadableOnly {
    return;
  }
  // A listed database body without a file (a stubless store) is a record by its rows alone
  for (id, bytes) in &input.body_sizes {
    if has_record.contains(id) || unreadable.contains(id) || !listed.contains(id.as_str()) {
      continue;
    }
    has_record.insert(id.clone());
    usage.entry(id.clone()).or_default().record = *bytes;
    t.seg(StorageSegmentKind::Sessions, 0, 1);
  }
  for (name, path) in &entries {
    if name.ends_with(".json") && !is_dir(path) && name.strip_suffix(".json").is_some_and(is_session_id) {
      continue;
    }
    if unreadable.contains(name) {
      // Part of that record's leftover already
      continue;
    }
    if name == blob_pool::POOL_DIR {
      // Links to the sessions' own blobs, counted with them; what only the index holds is counted below
      continue;
    }
    if !is_dir(path) && name.strip_prefix(DB_FILE).is_some_and(|rest| matches!(rest, "" | "-wal" | "-shm")) {
      // The session bodies: sessions, not "other"
      t.seg(StorageSegmentKind::Sessions, du(path).bytes, 0);
      continue;
    }
    if !is_dir(path) || !is_session_id(name) {
      // index.json, prefs.json, categories.json, trash/, temp and lock files
      t.other("sessions", sessions_dir, du(path).bytes);
      continue;
    }
    if has_record.contains(name) {
      // Defer reading the full record body until an old blob file actually needs reference checking
      let mut body_text: Option<Option<String>> = None;
      let mut kept = 0;
      let (mut orphan, mut targets) = (Du::default(), vec![]);
      for (blob, file) in names(path) {
        let mut d = du(&file);
        // A blob shared with other sessions (`blob_pool`) takes its bytes once
        if let Some(key) = std::fs::symlink_metadata(&file).ok().as_ref().and_then(blob_pool::file_key)
          && !seen.insert(key)
        {
          d.bytes = 0;
        }
        // The pre-migration archive is no blob a record names: it stays for a store that cannot open the database
        if is_dir(&file) || !older(&d, now, FRESH) || blob == migration::MIGRATED_FILE {
          kept += d.bytes;
          continue;
        }
        // A database body that cannot be read now names nothing we can see: its blobs all stay rather than turn into leftovers
        let text = body_text.get_or_insert_with(|| {
          let raw = match input.body.as_ref().and_then(|body| body(name)) {
            Some(raw) => Some(raw),
            None if input.body_sizes.contains_key(name.as_str()) => None,
            None => Some(std::fs::read(sessions_dir.join(format!("{name}.json"))).unwrap_or_default()),
          };
          raw.map(|bytes| String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
        });
        // Any mention keeps it: a blob is named by its content hash, so its name in the record is the reference
        if text.as_deref().is_none_or(|t| t.contains(blob.as_str())) {
          kept += d.bytes;
        } else {
          orphan.add(d);
          targets.push(file);
        }
      }
      usage.entry(name.clone()).or_default().blobs = kept;
      t.seg(StorageSegmentKind::Attachments, kept, 0);
      if !targets.is_empty() {
        residue.push(leftover(StorageResidueKind::Blob, path, orphan, targets, None));
      }
    } else if listed.contains(name.as_str()) {
      // A listed session with no record here: a host's, whose blobs were fetched to show it (`session_manager/hosts.rs`)
      t.seg(StorageSegmentKind::Attachments, du(path).bytes, 0);
    } else {
      let d = du(path);
      if older(&d, now, FRESH) {
        residue.push(leftover(StorageResidueKind::Blob, path, d, vec![path.clone()], None));
      } else {
        t.seg(StorageSegmentKind::Attachments, d.bytes, 0);
      }
    }
  }
}

fn scan_agent_logs(
  input: &ScanInput,
  scope: AgentLogScope,
  t: &mut Tally,
  usage: &mut HashMap<String, SessionUsage>,
  residue: &mut Vec<Residue>,
) -> PathBuf {
  let root = &input.root;
  let now = input.now;
  let mut drives: HashMap<String, String> = HashMap::new();
  for s in &input.sessions {
    if s.agent == SELF_AGENT_ID
      && let Some(acp) = &s.acp_session_id
    {
      drives.entry(acp.clone()).or_insert_with(|| s.id.clone());
    }
  }
  let mut trash_drives: HashSet<String> =
    names(&input.sessions_dir.join("trash")).into_iter().filter(|(n, _)| n.ends_with(".json")).filter_map(|(_, p)| builtin_session_of(&p)).collect();
  trash_drives.extend(input.trashed.iter().filter(|s| s.agent == SELF_AGENT_ID).filter_map(|s| s.acp_session_id.clone()));
  let agent_root = input.agent_sessions_root.clone().unwrap_or_else(|| root.join("agent").join("sessions"));
  let mut logs: HashMap<String, (Du, Vec<PathBuf>)> = HashMap::new();
  for (name, path) in names(&agent_root) {
    let id = if is_dir(&path) { Some(name.as_str()) } else { name.strip_suffix(".jsonl") };
    match id.filter(|id| is_session_id(id)) {
      Some(id) => {
        // When verifying leftovers only, skip measuring logs still owned by live or trashed sessions
        if scope == AgentLogScope::LeftoversOnly && (drives.contains_key(id) || trash_drives.contains(id)) {
          continue;
        }
        let e = logs.entry(id.to_owned()).or_default();
        e.0.add(du(&path));
        e.1.push(path);
      }
      None if scope == AgentLogScope::All => t.other("agent", &root.join("agent"), du(&path).bytes),
      None => {}
    }
  }
  let mut logs: Vec<_> = logs.into_iter().collect();
  logs.sort_by(|a, b| a.0.cmp(&b.0));
  for (acp, (d, targets)) in logs {
    if let Some(owner) = drives.get(&acp) {
      usage.entry(owner.clone()).or_default().log += d.bytes;
      t.seg(StorageSegmentKind::AgentLogs, d.bytes, 0);
    } else if trash_drives.contains(&acp) || !older(&d, now, FRESH) {
      t.seg(StorageSegmentKind::AgentLogs, d.bytes, 0);
    } else {
      let shown = targets.iter().find(|p| !is_dir(p)).cloned().unwrap_or_else(|| targets[0].clone());
      residue.push(leftover(StorageResidueKind::AgentLog, &shown, d, targets, None));
    }
  }
  agent_root
}

fn scan_engine_logs(root: &Path, now: SystemTime, scope: DirScope, t: &mut Tally, residue: &mut Vec<Residue>) {
  // Engine logs: one per workspace and engine build, kept by rotation only
  let run = root.join("run");
  for (name, path) in names(&run) {
    let Some(key) = name.strip_prefix("engine-").and_then(|n| n.strip_suffix(".log")) else {
      // The rotated `.log.1` goes with its log; locks, sockets and leases stay
      if scope == DirScope::All && !(name.starts_with("engine-") && name.ends_with(".log.1") && path.with_extension("").exists()) {
        t.other("run", &run, du(&path).bytes);
      }
      continue;
    };
    let mut d = du(&path);
    let mut targets = vec![path.clone()];
    let rotated = run.join(format!("{name}.1"));
    if rotated.exists() {
      d.add(du(&rotated));
      targets.push(rotated);
    }
    // Legacy Windows builds (<= 2.1.6) locked `acpira-engine-<key>.lock` alongside `engine-<key>.log`
    let live = engine_running(&run.join(format!("engine-{key}.lock"))) || engine_running(&run.join(format!("acpira-engine-{key}.lock")));
    if !live && older(&d, now, FRESH) {
      residue.push(leftover(StorageResidueKind::EngineLog, &path, d, targets, None));
    } else if scope == DirScope::All {
      t.other("run", &run, d.bytes);
    }
  }
}

fn scan_backups(root: &Path, now: SystemTime, scope: DirScope, t: &mut Tally, residue: &mut Vec<Residue>) {
  // Shared tab backups: past the age and with nothing in the ledger pointing into them
  let backups = root.join("backups");
  let shared_backups = backups.join("shared");
  let restorable = ledger_backups(root);
  if scope == DirScope::All {
    for (_, path) in names(&backups) {
      if path != shared_backups {
        t.other("backups", &backups, du(&path).bytes);
      }
    }
  }
  for (name, path) in names(&shared_backups) {
    let mut d = du(&path);
    // Moved-aside files keep their own mtime; the folder is named after the moment of the backup
    d.newest = backup_time(&name).or_else(|| std::fs::symlink_metadata(&path).ok().and_then(|m| m.modified().ok()));
    let pinned = restorable.iter().any(|b| b.starts_with(&path));
    if is_dir(&path) && !pinned && older(&d, now, BACKUP_AGE) {
      residue.push(leftover(StorageResidueKind::Backup, &path, d, vec![path.clone()], None));
    } else if scope == DirScope::All {
      t.other("backups", &backups, d.bytes);
    }
  }
}

fn scan_extra_dirs<'a>(extra_dirs: &'a [ExtraDirResidue], residue: &mut Vec<Residue>) -> HashMap<&'a str, u64> {
  let mut extra_residue: HashMap<&'a str, u64> = HashMap::new();
  for dir in extra_dirs {
    let entry = extra_residue.entry(dir.dir_name.as_str()).or_default();
    for (kind, shown, targets) in &dir.items {
      let mut d = Du::default();
      for target in targets {
        d.add(du(target));
      }
      *entry += d.bytes;
      residue.push(leftover(*kind, shown, d, targets.clone(), None));
    }
  }
  extra_residue
}

fn sort_residue(residue: &mut [Residue]) {
  residue.sort_by(|a, b| b.item.bytes.cmp(&a.item.bytes).then_with(|| a.item.id.cmp(&b.item.id)));
}

/// Scan only the requested leftover kinds, skipping unrelated directories and owned files.
pub fn scan_residue(input: &ScanInput, kinds: &HashSet<StorageResidueKind>) -> Vec<Residue> {
  if kinds.is_empty() {
    return vec![];
  }
  let mut t = Tally::default();
  let mut usage = HashMap::new();
  let mut residue = vec![];
  if kinds.contains(&StorageResidueKind::Blob) || kinds.contains(&StorageResidueKind::Unreadable) {
    let listed: HashSet<&str> = input.sessions.iter().map(|s| s.id.as_str()).collect();
    let scope = if kinds.contains(&StorageResidueKind::Blob) { SessionScanScope::All } else { SessionScanScope::UnreadableOnly };
    scan_sessions(input, scope, &listed, &mut t, &mut usage, &mut residue);
  }
  if kinds.contains(&StorageResidueKind::AgentLog) {
    scan_agent_logs(input, AgentLogScope::LeftoversOnly, &mut t, &mut usage, &mut residue);
  }
  if kinds.contains(&StorageResidueKind::EngineLog) {
    scan_engine_logs(&input.root, input.now, DirScope::LeftoversOnly, &mut t, &mut residue);
  }
  if kinds.contains(&StorageResidueKind::Backup) {
    scan_backups(&input.root, input.now, DirScope::LeftoversOnly, &mut t, &mut residue);
  }
  if kinds.contains(&StorageResidueKind::PluginFiles) || kinds.contains(&StorageResidueKind::PluginData) {
    scan_extra_dirs(&input.extra_dirs, &mut residue);
  }
  if kinds.contains(&StorageResidueKind::Legacy) {
    for dir in legacy_sources(&input.root) {
      let d = du(&dir);
      residue.push(leftover(StorageResidueKind::Legacy, &dir, d, vec![dir.clone()], None));
    }
  }
  residue.retain(|r| kinds.contains(&r.item.kind));
  sort_residue(&mut residue);
  residue
}

/// Measure disk usage (record + blobs + owned built-in agent log) only for the given session ids.
pub fn session_sizes_for(input: &ScanInput, ids: &HashSet<&str>) -> HashMap<String, u64> {
  if ids.is_empty() {
    return HashMap::new();
  }
  let mut out = HashMap::new();
  let mut seen: HashSet<(u64, u64)> = HashSet::new();
  let agent_root = input.agent_sessions_root.clone().unwrap_or_else(|| input.root.join("agent").join("sessions"));
  let mut ordered: Vec<&str> = ids.iter().copied().collect();
  ordered.sort_unstable();
  for id in ordered {
    let record_file = input.sessions_dir.join(format!("{id}.json"));
    let mut total = if !is_dir(&record_file) { du(&record_file).bytes } else { 0 };
    total += input.body_sizes.get(id).copied().unwrap_or(0);
    let blobs_dir = input.sessions_dir.join(id);
    if is_dir(&blobs_dir) {
      for (_, file) in names(&blobs_dir) {
        let mut d = du(&file);
        if let Some(key) = std::fs::symlink_metadata(&file).ok().as_ref().and_then(blob_pool::file_key)
          && !seen.insert(key)
        {
          d.bytes = 0;
        }
        total += d.bytes;
      }
    }
    if let Some(acp) = input.sessions.iter().find(|s| s.id == id && s.agent == SELF_AGENT_ID).and_then(|s| s.acp_session_id.as_deref()) {
      total += du(&agent_root.join(format!("{acp}.jsonl"))).bytes;
      total += du(&agent_root.join(acp)).bytes;
    }
    out.insert(id.to_owned(), total);
  }
  out
}

pub fn scan(input: &ScanInput) -> Scan {
  let root = &input.root;
  let now = input.now;
  let mut t = Tally::default();
  let mut usage: HashMap<String, SessionUsage> = HashMap::new();
  let mut residue = vec![];
  let listed: HashSet<&str> = input.sessions.iter().map(|s| s.id.as_str()).collect();

  // Sessions: records, their blob folders, unreadable records, unreferenced attachments
  scan_sessions(input, SessionScanScope::All, &listed, &mut t, &mut usage, &mut residue);
  // The built-in agent's logs: owned by the record that drives the agent session
  let agent_root = scan_agent_logs(input, AgentLogScope::All, &mut t, &mut usage, &mut residue);
  scan_engine_logs(root, now, DirScope::All, &mut t, &mut residue);
  scan_backups(root, now, DirScope::All, &mut t, &mut residue);
  // Extra top-level directory leftovers contributed by upper layers (e.g. plugins).
  let extra_residue = scan_extra_dirs(&input.extra_dirs, &mut residue);

  // Everything else at the top level; the agent folder beyond its sessions (the built-in agent's own settings)
  for (name, path) in names(root) {
    if path == input.sessions_dir {
      continue;
    }
    match name.as_str() {
      "run" | "backups" => {}
      "agent" => {
        for (_, p) in names(&path).into_iter().filter(|(_, p)| *p != agent_root) {
          t.other("agent", &path, du(&p).bytes);
        }
      }
      n if extra_residue.contains_key(n) => {
        let sub = extra_residue.get(n).copied().unwrap_or(0);
        t.other(&name, &path, du(&path).bytes.saturating_sub(sub));
      }
      _ => t.other(&name, &path, du(&path).bytes),
    }
  }

  // The legacy globalStorage copies a migration merged and left in place: outside the root, listed by `.migrated`
  for dir in legacy_sources(root) {
    let d = du(&dir);
    residue.push(leftover(StorageResidueKind::Legacy, &dir, d, vec![dir.clone()], None));
  }

  for r in &residue {
    t.seg(StorageSegmentKind::Reclaimable, r.item.bytes, 1);
  }
  let mut other: Vec<StorageEntry> =
    t.other.iter().map(|(name, (path, bytes))| StorageEntry { name: name.clone(), path: path.to_string_lossy().into_owned(), bytes: *bytes }).collect();
  other.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
  t.seg(StorageSegmentKind::Other, other.iter().map(|e| e.bytes).sum(), other.len() as u64);
  // Sessions count their records; attachments and agent logs count the sessions that have some
  let with = |f: fn(&SessionUsage) -> u64| usage.values().filter(|u| f(u) > 0).count() as u64;
  let (blobs_n, logs_n) = (with(|u| u.blobs), with(|u| u.log));
  let segments: Vec<StorageSegment> = [
    StorageSegmentKind::Sessions,
    StorageSegmentKind::Attachments,
    StorageSegmentKind::AgentLogs,
    StorageSegmentKind::Reclaimable,
    StorageSegmentKind::Other,
  ]
  .into_iter()
  .map(|kind| {
    let (bytes, count) = t.segments.get(&kind).copied().unwrap_or_default();
    let count = match kind {
      StorageSegmentKind::Attachments => blobs_n,
      StorageSegmentKind::AgentLogs => logs_n,
      _ => count,
    };
    StorageSegment { kind, bytes, count }
  })
  .collect();
  sort_residue(&mut residue);
  let view = StorageView {
    root: acpira_host_base::paths::for_cli(root.to_path_buf()).to_string_lossy().into_owned(),
    total: segments.iter().map(|s| s.bytes).sum(),
    segments,
    other,
    scanned_at: iso(Some(now)),
    sessions: None,
    residue: None,
  };
  Scan { view, usage, residue }
}

/// An engine serving a socket holds `engine-<key>.lock` for its whole life (`acpira serve`); a lock nobody holds, or
/// none at all, is an engine that has stopped. The probe takes the lock for an instant only
fn engine_running(lock: &Path) -> bool {
  let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(lock) else { return false };
  match f.try_lock() {
    Ok(()) => {
      let _ = f.unlock();
      false
    }
    Err(std::fs::TryLockError::WouldBlock) => true,
    // Unknown: leave its log alone
    Err(std::fs::TryLockError::Error(_)) => true,
  }
}

/// `backups/shared/<stamp>`: the ISO time with every separator turned into `-` (`2026-09-30T22-38-51-717Z`)
fn backup_time(name: &str) -> Option<SystemTime> {
  let b = name.as_bytes();
  if b.len() < 24 || !name.is_ascii() || b[10] != b'T' {
    return None;
  }
  let iso = format!("{}T{}:{}:{}.{}Z", name.get(..10)?, name.get(11..13)?, name.get(14..16)?, name.get(17..19)?, name.get(20..23)?);
  let ms = acpira_shared::time::ms_of_iso(&iso)?;
  Some(SystemTime::UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).ok()?))
}

/// Every path the Shared tab's ledger can still put back (`shared-links.json` entries' `backup`)
fn ledger_backups(root: &Path) -> Vec<PathBuf> {
  fn walk(v: &Value, out: &mut Vec<PathBuf>) {
    match v {
      Value::Object(m) => {
        for (k, v) in m {
          match (k.as_str(), v) {
            ("backup", Value::String(p)) => out.push(PathBuf::from(p)),
            _ => walk(v, out),
          }
        }
      }
      Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
      _ => {}
    }
  }
  let mut out = vec![];
  if let Ok(raw) = std::fs::read(root.join("shared-links.json"))
    && let Ok(v) = serde_json::from_slice::<Value>(&raw)
  {
    walk(&v, &mut out);
  }
  let canon: Vec<PathBuf> = out.iter().filter_map(|p| std::fs::canonicalize(p).ok()).collect();
  out.extend(canon);
  out
}

/// The `.migrated` sources still on disk that are the extension's own globalStorage folder
fn legacy_sources(root: &Path) -> Vec<PathBuf> {
  let Ok(raw) = std::fs::read(root.join(".migrated")) else { return vec![] };
  let Ok(v) = serde_json::from_slice::<Value>(&raw) else { return vec![] };
  let Some(list) = v.get("sources").and_then(Value::as_array) else { return vec![] };
  let mut out: Vec<PathBuf> = list.iter().filter_map(Value::as_str).map(PathBuf::from).filter(|p| is_legacy_store(p, root)).collect();
  out.sort();
  out.dedup();
  out
}

fn is_legacy_store(p: &Path, root: &Path) -> bool {
  let named = p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(LEGACY_DIR));
  let parent = p.parent().and_then(Path::file_name).is_some_and(|n| n == "globalStorage");
  // A real folder (not a link), and never the data root or anything holding it
  named && parent && p.is_absolute() && is_dir(p) && !root.starts_with(p)
}

/// Remove the given leftovers as the scan found them. Each target must still sit under the data root (after following
/// links), except a legacy folder, which `scan` only lists once it passed `is_legacy_store`. Returns the bytes freed and
/// the error per id that failed
pub fn clean(root: &Path, residue: &[&Residue]) -> (u64, Vec<(String, String)>) {
  clean_with(root, residue, |_, _| {})
}

/// Like `clean`, running `prepare(residue, target)` right before removing each confined target (for read-only trees).
pub fn clean_with(root: &Path, residue: &[&Residue], prepare: impl Fn(&Residue, &Path)) -> (u64, Vec<(String, String)>) {
  let base = std::fs::canonicalize(root).ok();
  let mut freed = 0;
  let mut failed = vec![];
  for r in residue {
    let mut error = None;
    for target in &r.targets {
      let resolved = match r.item.kind {
        StorageResidueKind::Legacy => is_legacy_store(target, root).then(|| target.clone()),
        _ => confined(base.as_deref(), target),
      };
      let Some(remove_target) = resolved else {
        error = Some(format!("{} is outside {}", target.display(), root.display()));
        break;
      };
      prepare(r, &remove_target);
      if let Err(e) = remove_path(&remove_target) {
        error = Some(format!("{}: {e}", target.display()));
        break;
      }
    }
    match error {
      None => freed += r.item.bytes,
      Some(e) => failed.push((r.item.id.clone(), e)),
    }
  }
  (freed, failed)
}

fn remove_once(target: &Path) -> std::io::Result<()> {
  match std::fs::symlink_metadata(target) {
    Ok(m) if m.is_dir() => std::fs::remove_dir_all(target),
    Ok(_) => std::fs::remove_file(target),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
    Err(e) => Err(e),
  }
}

/// Remove a file, symlink, or directory tree. On `PermissionDenied` (read-only files on Windows, read-only directories
/// on Unix), relax permissions without following symlinks and retry once.
fn remove_path(target: &Path) -> std::io::Result<()> {
  match remove_once(target) {
    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
      make_path_removable(target);
      remove_once(target)
    }
    other => other,
  }
}

/// Make a leftover removable without following symlinks or changing Unix regular-file modes (which may be hardlinked).
fn make_path_removable(path: &Path) {
  let Ok(meta) = std::fs::symlink_metadata(path) else { return };
  if meta.file_type().is_symlink() {
    return;
  }
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    if !meta.is_dir() {
      return;
    }
    let mut perm = meta.permissions();
    perm.set_mode(perm.mode() | 0o700);
    let _ = std::fs::set_permissions(path, perm);
    if let Ok(rd) = std::fs::read_dir(path) {
      for entry in rd.flatten() {
        if entry.file_type().is_ok_and(|ft| ft.is_dir() && !ft.is_symlink()) {
          make_path_removable(&entry.path());
        }
      }
    }
  }
  #[cfg(not(unix))]
  {
    let mut perm = meta.permissions();
    #[allow(clippy::permissions_set_readonly_false, reason = "the leftover is about to be deleted")]
    perm.set_readonly(false);
    let _ = std::fs::set_permissions(path, perm);
    if meta.is_dir()
      && let Ok(rd) = std::fs::read_dir(path)
    {
      for entry in rd.flatten() {
        make_path_removable(&entry.path());
      }
    }
  }
}

/// `target` resolves (its parent, for the link itself) under the canonical root. Returning the resolved path also gives
/// Windows extended-length (`\\?\`) paths so deep trees delete past MAX_PATH.
fn confined(base: Option<&Path>, target: &Path) -> Option<PathBuf> {
  let base = base?;
  let (parent, name) = (target.parent()?, target.file_name()?);
  let parent = std::fs::canonicalize(parent).ok()?;
  let resolved = parent.join(name);
  (resolved != base && resolved.starts_with(base)).then_some(resolved)
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_shared::storage::StorageSegmentKind as K;
  use std::fs;

  const OLD: Duration = Duration::from_secs(40 * 24 * 3600);

  fn put(p: &Path, bytes: usize, old: bool) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, vec![b'x'; bytes]).unwrap();
    if old {
      fs::File::options().write(true).open(p).unwrap().set_modified(SystemTime::now() - OLD).unwrap();
    }
  }

  fn record(root: &Path, id: &str, agent: &str, acp: Option<&str>, body: &str) -> SessionSummary {
    let mut v = serde_json::json!({ "id": id, "agent": agent, "cwd": "/w", "title": id, "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z", "turns": [], "controls": { "modes": [], "options": [] }, "commands": [], "note": body });
    if let Some(a) = acp {
      v["acpSessionId"] = a.into();
    }
    let p = root.join("sessions").join(format!("{id}.json"));
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
    serde_json::from_value::<SessionRecord>(v).unwrap().summary()
  }

  fn seg(s: &Scan, k: K) -> (u64, u64) {
    let x = s.view.segments.iter().find(|x| x.kind == k).unwrap();
    (x.bytes, x.count)
  }

  #[test]
  fn files_are_placed_by_what_the_records_reference() {
    let t = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let root = t.path();
    let s = root.join("sessions");
    let a = record(root, "a", "grok", None, "see 1111111111111111.png");
    let b = record(root, "b", SELF_AGENT_ID, Some("acp-b"), "");
    let (ra, rb) = (fs::metadata(s.join("a.json")).unwrap().len(), fs::metadata(s.join("b.json")).unwrap().len());
    put(&s.join("a/1111111111111111.png"), 100, true);
    put(&s.join("a/2222222222222222.png"), 30, true);
    // Too fresh to call unreferenced: its record may still be on the way
    put(&s.join("a/3333333333333333.png"), 7, false);
    put(&s.join("bad.json"), 50, true);
    put(&s.join("bad/4444444444444444.png"), 5, true);
    put(&s.join("ghost/5555555555555555.png"), 11, true);
    put(&s.join("index.json"), 3, false);
    put(&s.join("a.json.99999999.tmp"), 4, true);
    let agent = root.join("agent").join("sessions");
    put(&agent.join("acp-b.jsonl"), 40, true);
    put(&agent.join("acp-b/plan.md"), 2, true);
    put(&agent.join("acp-old.jsonl"), 60, true);
    put(&agent.join("acp-old/outputs/1.txt"), 6, true);
    put(&agent.join("acp-new.jsonl"), 9, false);
    put(&root.join("agent/settings.json"), 8, false);
    put(&root.join("run/engine-k1.log"), 70, true);
    put(&root.join("run/engine-k1.log.1"), 10, true);
    put(&root.join("run/engine-k1.lock"), 0, true);
    put(&root.join("run/engine-k2.log"), 20, true);
    put(&root.join("run/engine-k2.lock"), 0, true);
    let held = fs::File::options().read(true).write(true).open(root.join("run/engine-k2.lock")).unwrap();
    held.lock().unwrap();
    let kept = root.join("backups/shared/2026-01-01T00-00-00-000Z");
    put(&kept.join("x"), 12, false);
    put(&root.join("backups/shared/2026-01-02T00-00-00-000Z/y"), 13, false);
    put(&root.join("backups/pre.tar.gz"), 14, true);
    fs::write(root.join("shared-links.json"), serde_json::to_vec(&serde_json::json!({ "entries": [{ "path": "/p", "target": "/t", "kind": "skill", "backup": kept.join("x") }] })).unwrap()).unwrap();
    put(&root.join("exports/e.md"), 15, false);
    put(&elsewhere.path().join("big"), 10_000, true);
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), root.join("link")).unwrap();
    let legacy = elsewhere.path().join("Code/User/globalStorage/hotic.acpira");
    put(&legacy.join("sessions/old.json"), 16, true);
    let not_ours = elsewhere.path().join("Code/User/globalStorage/other.ext");
    put(&not_ours.join("f"), 1, true);
    fs::write(root.join(".migrated"), serde_json::to_vec(&serde_json::json!({ "sources": [legacy, not_ours, root] })).unwrap()).unwrap();

    let scan = scan(&ScanInput { root: root.to_path_buf(), sessions_dir: s.clone(), agent_sessions_root: Some(agent.clone()), sessions: vec![a, b], body: None, body_sizes: HashMap::new(), trashed: vec![], extra_dirs: vec![], now: SystemTime::now() });
    assert_eq!(seg(&scan, K::Sessions), (ra + rb, 2));
    assert_eq!(seg(&scan, K::Attachments), (107, 1));
    // b's log, plus the fresh one no record names yet
    assert_eq!(seg(&scan, K::AgentLogs), (42 + 9, 1));
    assert_eq!(scan.usage["a"], SessionUsage { record: ra, blobs: 107, log: 0 });
    assert_eq!(scan.usage["b"].log, 42);
    let kinds: Vec<(StorageResidueKind, u64, bool)> = scan.residue.iter().map(|r| (r.item.kind, r.item.bytes, r.item.preselected)).collect();
    let has = |k: StorageResidueKind, bytes: u64, pre: bool| assert!(kinds.contains(&(k, bytes, pre)), "{k:?} {bytes} in {kinds:?}");
    has(StorageResidueKind::EngineLog, 80, true);
    has(StorageResidueKind::AgentLog, 66, true);
    has(StorageResidueKind::Unreadable, 55, false);
    has(StorageResidueKind::Blob, 30, false);
    has(StorageResidueKind::Blob, 11, false);
    has(StorageResidueKind::Backup, 13, false);
    has(StorageResidueKind::Legacy, 16, false);
    assert_eq!(kinds.len(), 7, "{kinds:?}");
    assert_eq!(seg(&scan, K::Reclaimable), (80 + 66 + 55 + 30 + 11 + 13 + 16, 7));
    let other = |name: &str| scan.view.other.iter().find(|e| e.name == name).map(|e| e.bytes);
    assert_eq!(other("sessions"), Some(7));
    assert_eq!(other("run"), Some(20));
    assert_eq!(other("backups"), Some(12 + 14));
    assert_eq!(other("agent"), Some(8));
    assert_eq!(other("exports"), Some(15));
    #[cfg(unix)]
    assert!(other("link").unwrap() < 1000, "a link is not followed");
    let parts: u64 = scan.view.segments.iter().map(|s| s.bytes).sum();
    assert_eq!(scan.view.total, parts);

    // Cleaning removes exactly the picked items, the referenced attachment and the live engine's log stay
    let picked: Vec<&Residue> = scan.residue.iter().filter(|r| r.item.kind != StorageResidueKind::Unreadable).collect();
    let (freed, failed) = clean(root, &picked);
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(freed, 80 + 66 + 30 + 11 + 13 + 16);
    assert!(!root.join("run/engine-k1.log").exists() && !root.join("run/engine-k1.log.1").exists());
    assert!(root.join("run/engine-k1.lock").exists() && root.join("run/engine-k2.log").exists());
    assert!(!agent.join("acp-old.jsonl").exists() && !agent.join("acp-old").exists() && agent.join("acp-b.jsonl").exists());
    assert!(s.join("a/1111111111111111.png").exists() && s.join("a/3333333333333333.png").exists());
    assert!(!s.join("a/2222222222222222.png").exists() && !s.join("ghost").exists());
    assert!(kept.exists() && !legacy.exists() && not_ours.exists());
    assert!(elsewhere.path().join("big").exists());
    drop(held);
  }

  #[test]
  fn a_database_body_without_a_file_places_its_blobs() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let s = root.join("sessions");
    let summary = record(root, "db", "grok", None, "");
    fs::remove_file(s.join("db.json")).unwrap();
    put(&s.join("db/1111111111111111.png"), 100, true);
    put(&s.join("db/2222222222222222.png"), 30, true);
    let body: BodyText = std::sync::Arc::new(|id| (id == "db").then(|| b"see 1111111111111111.png".to_vec()));
    let scan = scan(&ScanInput { root: root.to_path_buf(), sessions_dir: s.clone(), agent_sessions_root: None, sessions: vec![summary], body: Some(body), body_sizes: HashMap::from([("db".to_owned(), 64)]), trashed: vec![], extra_dirs: vec![], now: SystemTime::now() });
    assert_eq!(scan.usage["db"], SessionUsage { record: 64, blobs: 100, log: 0 });
    assert_eq!(seg(&scan, K::Sessions).1, 1);
    let kinds: Vec<(StorageResidueKind, u64)> = scan.residue.iter().map(|r| (r.item.kind, r.item.bytes)).collect();
    assert_eq!(kinds, [(StorageResidueKind::Blob, 30)], "only the blob its rows do not name");

    // Rows that cannot be read now name nothing seen: every blob stays
    let unreadable: BodyText = std::sync::Arc::new(|_| None);
    let sessions = scan.usage.keys().map(|id| record(root, id, "grok", None, "")).collect::<Vec<_>>();
    fs::remove_file(s.join("db.json")).unwrap();
    let again = super::scan(&ScanInput { root: root.to_path_buf(), sessions_dir: s.clone(), agent_sessions_root: None, sessions, body: Some(unreadable), body_sizes: HashMap::from([("db".to_owned(), 64)]), trashed: vec![], extra_dirs: vec![], now: SystemTime::now() });
    assert!(again.residue.is_empty(), "{:?}", again.residue.iter().map(|r| r.item.kind).collect::<Vec<_>>());
  }

  #[test]
  fn a_trashed_session_without_a_file_keeps_its_builtin_log() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let s = root.join("sessions");
    let trashed = record(root, "gone", SELF_AGENT_ID, Some("acp-gone"), "");
    fs::remove_file(s.join("gone.json")).unwrap();
    let agent = root.join("agent").join("sessions");
    put(&agent.join("acp-gone.jsonl"), 40, true);
    let input = |trashed: Vec<SessionSummary>| ScanInput { root: root.to_path_buf(), sessions_dir: s.clone(), agent_sessions_root: Some(agent.clone()), sessions: vec![], body: None, body_sizes: HashMap::new(), trashed, extra_dirs: vec![], now: SystemTime::now() };
    assert!(scan(&input(vec![trashed])).residue.is_empty(), "its undo may still need it");
    assert_eq!(scan(&input(vec![])).residue.len(), 1);
  }

  #[test]
  fn a_target_outside_the_root_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    put(&out.path().join("keep"), 1, true);
    let r = leftover(StorageResidueKind::Blob, &out.path().join("keep"), Du { bytes: 1, newest: None }, vec![out.path().join("keep")], None);
    let (freed, failed) = clean(t.path(), &[&r]);
    assert_eq!((freed, failed.len()), (0, 1));
    assert!(out.path().join("keep").exists());
    #[cfg(unix)]
    {
      // Through a link inside the root: the link itself is what resolves inside, its target is never touched
      std::os::unix::fs::symlink(out.path(), t.path().join("l")).unwrap();
      let via = leftover(StorageResidueKind::Blob, &t.path().join("l/keep"), Du::default(), vec![t.path().join("l/keep")], None);
      let (_, failed) = clean(t.path(), &[&via]);
      assert_eq!(failed.len(), 1);
      assert!(out.path().join("keep").exists());
      let link = leftover(StorageResidueKind::Blob, &t.path().join("l"), Du::default(), vec![t.path().join("l")], None);
      let (_, failed) = clean(t.path(), &[&link]);
      assert!(failed.is_empty());
      assert!(!t.path().join("l").exists() && out.path().join("keep").exists());
    }
  }

  #[test]
  fn backup_stamps_read_as_times() {
    let t = backup_time("2026-09-30T22-38-51-717Z").unwrap();
    assert_eq!(iso(Some(t)), "2026-09-30T22:38:51.717Z");
    assert!(backup_time("pre-shared-trial").is_none());
  }

  #[test]
  fn scan_residue_targets_requested_kinds_and_skips_unrelated_bodies() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let s = root.join("sessions");
    let a = record(root, "a", "grok", None, "see 1111111111111111.png");
    let b = record(root, "b", SELF_AGENT_ID, Some("acp-b"), "");
    put(&s.join("a/1111111111111111.png"), 100, true);
    put(&s.join("a/2222222222222222.png"), 30, true);
    // Fresh-only blob folder should not read the session body during a full scan either
    put(&s.join("b/3333333333333333.png"), 20, false);
    put(&s.join("bad.json"), 50, true);
    let agent = root.join("agent").join("sessions");
    put(&agent.join("acp-b.jsonl"), 40, true);
    put(&agent.join("acp-old.jsonl"), 60, true);
    put(&root.join("run/engine-k1.log"), 70, true);
    put(&root.join("chats/2026-01-01-abc/big.bin"), 4096, true);

    let body_reads = std::sync::Arc::new(AtomicUsize::new(0));
    let make_input = || {
      let reads = body_reads.clone();
      ScanInput {
        root: root.to_path_buf(),
        sessions_dir: s.clone(),
        agent_sessions_root: Some(agent.clone()),
        sessions: vec![a.clone(), b.clone()],
        body: Some(std::sync::Arc::new(move |id| {
          reads.fetch_add(1, Ordering::Relaxed);
          (id == "a").then(|| b"see 1111111111111111.png".to_vec())
        })),
        body_sizes: HashMap::from([("a".to_owned(), 64), ("b".to_owned(), 64)]),
        trashed: vec![],
        extra_dirs: vec![],
        now: SystemTime::now(),
      }
    };

    let full = scan(&make_input());
    // Only session `a` has an old blob candidate; `b`'s fresh blob skips body loading
    assert_eq!(body_reads.swap(0, Ordering::Relaxed), 1);
    for r in &full.residue {
      assert_eq!(residue_kind(&r.item.id), Some(r.item.kind), "id {}", r.item.id);
    }

    let targeted = scan_residue(&make_input(), &HashSet::from([StorageResidueKind::AgentLog, StorageResidueKind::EngineLog]));
    assert_eq!(body_reads.load(Ordering::Relaxed), 0, "agent/engine residue check must not read session bodies");
    let got_ids: Vec<&str> = targeted.iter().map(|r| r.item.id.as_str()).collect();
    let want_ids: Vec<&str> = full
      .residue
      .iter()
      .filter(|r| matches!(r.item.kind, StorageResidueKind::AgentLog | StorageResidueKind::EngineLog))
      .map(|r| r.item.id.as_str())
      .collect();
    assert_eq!(got_ids, want_ids);

    // Session usage estimator matches full scan for the requested sessions only
    let sizes = session_sizes_for(&make_input(), &HashSet::from(["b"]));
    assert_eq!(sizes.get("b").copied(), Some(full.usage["b"].total()));
    assert!(!sizes.contains_key("a"));
  }

  #[test]
  fn legacy_windows_engine_lock_keeps_engine_log_out_of_residue() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    put(&root.join("run/engine-k3.log"), 90, true);
    put(&root.join("run/acpira-engine-k3.lock"), 0, true);
    let held = fs::File::options().read(true).write(true).open(root.join("run/acpira-engine-k3.lock")).unwrap();
    held.lock().unwrap();

    let res = scan_residue(
      &ScanInput {
        root: root.to_path_buf(),
        sessions_dir: root.join("sessions"),
        agent_sessions_root: None,
        sessions: vec![],
        body: None,
        body_sizes: HashMap::new(),
        trashed: vec![],
        extra_dirs: vec![],
        now: SystemTime::now(),
      },
      &HashSet::from([StorageResidueKind::EngineLog]),
    );
    assert!(res.is_empty(), "held legacy engine lock should keep its log out of residue: {res:?}");
    drop(held);
  }

  #[test]
  fn clean_removes_read_only_leftover_tree() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let agent = root.join("agent").join("sessions");
    let nested = agent.join("acp-ro").join("sub");
    put(&nested.join("out.txt"), 32, true);
    put(&agent.join("acp-ro.jsonl"), 16, true);
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      fs::set_permissions(&nested, fs::Permissions::from_mode(0o555)).unwrap();
      fs::set_permissions(agent.join("acp-ro"), fs::Permissions::from_mode(0o555)).unwrap();
    }
    #[cfg(not(unix))]
    {
      let mut p = fs::metadata(nested.join("out.txt")).unwrap().permissions();
      p.set_readonly(true);
      fs::set_permissions(nested.join("out.txt"), p).unwrap();
    }

    let found = scan_residue(
      &ScanInput {
        root: root.to_path_buf(),
        sessions_dir: root.join("sessions"),
        agent_sessions_root: Some(agent.clone()),
        sessions: vec![],
        body: None,
        body_sizes: HashMap::new(),
        trashed: vec![],
        extra_dirs: vec![],
        now: SystemTime::now(),
      },
      &HashSet::from([StorageResidueKind::AgentLog]),
    );
    assert_eq!(found.len(), 1);
    let refs: Vec<&Residue> = found.iter().collect();
    let (freed, failed) = clean(root, &refs);
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(freed, 48);
    assert!(!agent.join("acp-ro").exists() && !agent.join("acp-ro.jsonl").exists());
  }
}
