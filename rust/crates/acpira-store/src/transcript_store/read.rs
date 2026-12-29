//! Reading stored records: whole, or only their controls, commands or model, plus the raw texts search and export go by

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use serde::Deserialize;
use tokio::fs;

use acpira_shared::model_shapes::session_model;
use acpira_shared::transcript::{SessionControls, SessionModel, SlashCommand};

use super::{
  DirStamp, FileStamp, META_FILES, RecordLoadError, SearchSource, SourcesCache, Stamped, TranscriptStore, confined,
  file_modified_ns, file_stamp, is_blob_name, is_session_id,
};
use crate::db::{BodyLocation, SessionDb, migration};
use crate::pack;
use crate::record::{ForkedFrom, RecordSource, SessionLineageHead, SessionRecord};

/// A live `<id>.json` file beside a database body when it is not the compatibility stub this store last wrote.
enum ForeignFile {
  Stub { raw: Vec<u8>, rewritten: bool },
  Whole(Vec<u8>),
}

/// Minimum quiet age before trusting an unchanged directory timestamp against coarse-tick cross-process renames.
const DIR_SETTLE: Duration = Duration::from_millis(50);

fn dir_stamp_of(dir: &Path) -> Option<DirStamp> {
  let meta = std::fs::metadata(dir).ok()?;
  let modified = meta.modified().ok();
  #[cfg(unix)]
  let ctime = {
    use std::os::unix::fs::MetadataExt;
    (meta.ctime(), meta.ctime_nsec())
  };
  Some(DirStamp {
    modified,
    #[cfg(unix)]
    ctime,
  })
}

fn dir_is_settled(stamp: Option<DirStamp>) -> bool {
  let Some(modified) = stamp.and_then(|s| s.modified) else { return false };
  SystemTime::now().duration_since(modified).is_ok_and(|age| age >= DIR_SETTLE)
}

fn record_files_blocking(dir: &Path) -> Result<Vec<(String, FileStamp)>> {
  let mut files = Vec::new();
  for entry in std::fs::read_dir(dir)? {
    let entry = entry?;
    let name = entry.file_name().to_string_lossy().into_owned();
    if META_FILES.contains(&name.as_str()) {
      continue;
    }
    let Some(id) = name.strip_suffix(".json").filter(|id| is_session_id(id)) else { continue };
    let Ok(meta) = entry.metadata().and_then(|meta| if meta.file_type().is_symlink() { std::fs::metadata(entry.path()) } else { Ok(meta) }) else {
      continue;
    };
    files.push((id.to_owned(), (meta.len(), meta.modified().ok())));
  }
  Ok(files)
}

fn merge_search_sources(files: &[(String, FileStamp)], bodies: &[(String, u64, String)], stubless: bool) -> Vec<SearchSource> {
  let mut body_map: HashMap<&str, (u64, &str)> = bodies.iter().map(|(id, rev, updated)| (id.as_str(), (*rev, updated.as_str()))).collect();
  let mut out: Vec<SearchSource> = files
    .iter()
    .map(|(id, (len, modified))| match body_map.remove(id.as_str()) {
      Some((revision, _)) => SearchSource { id: id.clone(), stamp: (*modified, revision), in_database: true },
      None => SearchSource { id: id.clone(), stamp: (*modified, *len), in_database: false },
    })
    .collect();
  // A stubless body has no file to take the time from: its `updatedAt` orders the hits instead.
  if stubless {
    out.extend(body_map.into_iter().map(|(id, (revision, updated))| {
      let time = chrono::DateTime::parse_from_rfc3339(updated).ok().map(SystemTime::from);
      SearchSource { id: id.to_owned(), stamp: (time, revision), in_database: true }
    }));
  }
  out
}

impl TranscriptStore {
  /// Cached snapshot of every listed record's search stamp. Revalidates in O(1) via directory timestamp, local file
  /// write counter and SQLite `(data_version, local_writes)` when nothing changed. Blocking.
  pub fn search_sources_shared_blocking(&self) -> Arc<Vec<SearchSource>> {
    let dir_stamp = dir_stamp_of(&self.dir);
    let file_writes = self.file_write_count();
    let db = self.database();
    let db_version = db.as_ref().and_then(|db| db.version_stamp().ok());
    let settled = dir_is_settled(dir_stamp);

    let (need_files, need_bodies, prev_files, prev_bodies) = {
      let cache = self.sources_cache.lock();
      if let Some(cached) = cache.as_ref() {
        let files_fresh = settled && cached.dir_stamp == dir_stamp && cached.file_writes == file_writes;
        let bodies_fresh = cached.db_version == db_version;
        if files_fresh && bodies_fresh {
          return Arc::clone(&cached.sources);
        }
        (
          !files_fresh,
          !bodies_fresh,
          files_fresh.then(|| cached.files.clone()),
          bodies_fresh.then(|| cached.bodies.clone()),
        )
      } else {
        (true, true, None, None)
      }
    };

    let files = if need_files { record_files_blocking(&self.dir).unwrap_or_default() } else { prev_files.unwrap_or_default() };
    let bodies = if need_bodies {
      db.as_ref().and_then(|db| db.body_revisions().ok()).unwrap_or_default()
    } else {
      prev_bodies.unwrap_or_default()
    };
    let stubless = db.as_ref().is_some_and(|db| db.stubless());
    let sources = Arc::new(merge_search_sources(&files, &bodies, stubless));
    let mut cache = self.sources_cache.lock();
    *cache = Some(SourcesCache {
      dir_stamp,
      file_writes,
      db_version,
      files,
      bodies,
      sources: Arc::clone(&sources),
    });
    sources
  }

  /// Stamp of a single session id without scanning the directory or full session table. Blocking.
  pub fn search_source_one_blocking(&self, id: &str) -> Option<SearchSource> {
    if !is_session_id(id) {
      return None;
    }
    let path = self.dir.join(format!("{id}.json"));
    let file = std::fs::metadata(&path).ok().map(|m| (m.len(), m.modified().ok()));
    let db = self.database();
    let body = db.as_ref().and_then(|db| db.body_revision_with_updated(id).ok().flatten());
    match (file, body) {
      (Some((_, modified)), Some((revision, _))) => Some(SearchSource { id: id.to_owned(), stamp: (modified, revision), in_database: true }),
      (Some((len, modified)), None) => Some(SearchSource { id: id.to_owned(), stamp: (modified, len), in_database: false }),
      (None, Some((revision, updated))) if db.as_ref().is_some_and(|db| db.stubless()) => {
        let time = chrono::DateTime::parse_from_rfc3339(&updated).ok().map(SystemTime::from);
        Some(SearchSource { id: id.to_owned(), stamp: (time, revision), in_database: true })
      }
      _ => None,
    }
  }

  /// What the search checks its cache against: every listed record with the stamp its text goes by
  pub async fn search_sources(&self) -> Vec<SearchSource> {
    let dir = self.me.upgrade();
    match dir {
      Some(store) => tokio::task::spawn_blocking(move || (*store.search_sources_shared_blocking()).clone()).await.unwrap_or_default(),
      None => (*self.search_sources_shared_blocking()).clone(),
    }
  }

  /// A database body as record JSON, not parsed; None for a file-backed session. `main_only` leaves the subagents'
  /// transcripts out. Blocking
  pub fn body_text(&self, id: &str, main_only: bool) -> Option<Vec<u8>> {
    self.database()?.load_raw(id, main_only).inspect_err(|error| (self.log)(&format!("session {id}: body unreadable ({error:#})"))).ok().flatten()
  }

  /// Stored bytes per database body, for the Storage tab
  pub async fn body_sizes(&self) -> HashMap<String, u64> {
    self.db_call(SessionDb::body_sizes).await.ok().flatten().unwrap_or_default().into_iter().collect()
  }

  /// Current revisions of every database body, for the Storage tab's blob-reference cache
  pub async fn body_revisions_map(&self) -> HashMap<String, u64> {
    self.db_call(SessionDb::all_body_revisions).await.ok().flatten().unwrap_or_default()
  }

  /// Subagent counts for a batch of session ids that have database bodies. Blocking.
  pub fn body_subagent_counts(&self, ids: &[&str]) -> HashMap<String, u32> {
    self.database().and_then(|db| db.subagent_counts_for(ids).ok()).unwrap_or_default()
  }

  /// Factory creating a per-worker blob-reference matcher backed by a dedicated read-only SQLite WAL connection.
  pub fn blob_matcher_factory(self: &std::sync::Arc<Self>) -> crate::storage::BlobMatcherFactory {
    let store = std::sync::Arc::clone(self);
    std::sync::Arc::new(move || {
      let db = store.database();
      let conn = db.as_ref().and_then(|db| db.open_readonly().ok());
      let mut decompressor: Option<zstd::bulk::Decompressor<'static>> = None;
      let mut scratch = Vec::new();
      let log = store.log.clone();
      Box::new(move |id: &str, needles: &[&[u8]]| {
        let connection = conn.as_ref()?;
        match SessionDb::find_referenced_blobs_on(connection, id, needles, &mut decompressor, &mut scratch) {
          Ok(found) => found,
          Err(error) => {
            log(&format!("session {id}: body unreadable ({error:#})"));
            None
          }
        }
      })
    })
  }

  /// How many subagents a database body holds; None for a file-backed session. Blocking
  pub fn body_subagents(&self, id: &str) -> Option<u32> {
    let db = self.database()?;
    (db.body_location(id).ok().flatten() == Some(BodyLocation::Database)).then(|| db.subagent_count(id).unwrap_or(0))
  }

  /// A record file as the whole record's JSON: a packed one expanded, a compatibility stub whose database is out of
  /// reach as its pre-migration archive. Blocking
  pub fn file_text(&self, id: &str) -> Option<Vec<u8>> {
    self.file_text_with(id, &mut pack::ArchiveDecoder::default())
  }

  fn file_text_with(&self, id: &str, decoder: &mut pack::ArchiveDecoder) -> Option<Vec<u8>> {
    let raw = std::fs::read(self.dir.join(format!("{id}.json"))).ok()?;
    if migration::is_stub(&raw) {
      let archive = std::fs::read(self.dir.join(id).join(migration::MIGRATED_FILE)).ok();
      return Some(archive.and_then(|bytes| decoder.decode(&bytes).ok()).unwrap_or(raw));
    }
    Some(pack::expand_raw_with(&self.dir, raw, decoder))
  }

  /// Read and project changed records for search using per-worker read-only SQLite connections and direct root-row
  /// streaming (no shared reader lock, no full-record JSON splicing). Results retain source order. Blocking.
  pub fn scan_search_sources<'a, T: Send>(
    &self,
    sources: &[&'a SearchSource],
    from_db: impl Fn(&SearchSource, &rusqlite::Connection, &mut Option<zstd::bulk::Decompressor<'static>>, &mut Vec<u8>) -> Option<T> + Sync,
    from_raw: impl Fn(&SearchSource, &[u8]) -> Option<T> + Sync,
  ) -> Vec<(&'a SearchSource, T)> {
    let db = self.database();
    let scan = |batch: &[&'a SearchSource]| {
      let mut decoder = pack::ArchiveDecoder::default();
      let mut decompressor: Option<zstd::bulk::Decompressor<'static>> = None;
      let mut scratch = Vec::new();
      let has_db = batch.iter().any(|s| s.in_database);
      let conn = if has_db { db.as_ref().and_then(|db| db.open_readonly().ok()) } else { None };
      batch
        .iter()
        .filter_map(|&source| {
          if source.in_database {
            if let Some(connection) = conn.as_ref()
              && let Some(value) = from_db(source, connection, &mut decompressor, &mut scratch)
            {
              return Some((source, value));
            }
            // Fall back to whole-body/file path if streaming declined (e.g. session reverted to file or missing head).
            let raw = self.body_text(&source.id, true).or_else(|| self.file_text_with(&source.id, &mut decoder))?;
            return from_raw(source, &raw).map(|value| (source, value));
          }
          let raw = self.file_text_with(&source.id, &mut decoder)?;
          from_raw(source, &raw).map(|value| (source, value))
        })
        .collect::<Vec<_>>()
    };
    const SESSIONS_PER_WORKER: usize = 8;
    const MAX_WORKERS: usize = 8;
    if sources.len() <= SESSIONS_PER_WORKER {
      return scan(sources);
    }
    let workers = sources.len().div_ceil(SESSIONS_PER_WORKER).min(MAX_WORKERS).min(thread::available_parallelism().map_or(1, |n| n.get()));
    if workers <= 1 {
      return scan(sources);
    }
    thread::scope(|scope| {
      let mut batches = sources.chunks(sources.len().div_ceil(workers));
      let first = batches.next().unwrap_or_default();
      let scan = &scan;
      let jobs: Vec<_> = batches.map(|batch| (batch, thread::Builder::new().spawn_scoped(scope, move || scan(batch)))).collect();
      let mut out = scan(first);
      for (batch, job) in jobs {
        let results = match job {
          Ok(handle) => handle.join().unwrap_or_else(|error| std::panic::resume_unwind(error)),
          Err(_) => scan(batch),
        };
        out.extend(results);
      }
      out
    })
  }

  /// Read and project changed records for an index. Results retain source order. Blocking.
  pub fn scan_sources<'a, T: Send>(
    &self,
    sources: &[&'a SearchSource],
    main_only: bool,
    project: impl Fn(&SearchSource, &[u8]) -> Option<T> + Sync,
  ) -> Vec<(&'a SearchSource, T)> {
    let scan = |batch: &[&'a SearchSource]| {
      let mut decoder = pack::ArchiveDecoder::default();
      batch
        .iter()
        .filter_map(|&source| {
          let raw = if source.in_database { self.body_text(&source.id, main_only) } else { self.file_text_with(&source.id, &mut decoder) }?;
          project(source, &raw).map(|value| (source, value))
        })
        .collect::<Vec<_>>()
    };
    const SESSIONS_PER_WORKER: usize = 8;
    const MAX_WORKERS: usize = 4;
    if sources.len() <= SESSIONS_PER_WORKER {
      return scan(sources);
    }
    let workers = sources.len().div_ceil(SESSIONS_PER_WORKER).min(MAX_WORKERS).min(thread::available_parallelism().map_or(1, |n| n.get()));
    if workers <= 1 {
      return scan(sources);
    }
    thread::scope(|scope| {
      let mut batches = sources.chunks(sources.len().div_ceil(workers));
      let first = batches.next().unwrap_or_default();
      let scan = &scan;
      let jobs: Vec<_> = batches.map(|batch| (batch, thread::Builder::new().spawn_scoped(scope, move || scan(batch)))).collect();
      let mut out = scan(first);
      for (batch, job) in jobs {
        let results = match job {
          Ok(handle) => handle.join().unwrap_or_else(|error| std::panic::resume_unwind(error)),
          Err(_) => scan(batch),
        };
        out.extend(results);
      }
      out
    })
  }

  /// The blobs a session has here, by name
  pub async fn blob_names(&self, id: &str) -> Vec<String> {
    let mut names = vec![];
    if !is_session_id(id) {
      return names;
    }
    if let Ok(mut rd) = fs::read_dir(self.dir.join(id)).await {
      while let Ok(Some(e)) = rd.next_entry().await {
        let name = e.file_name().to_string_lossy().into_owned();
        if is_blob_name(&name) {
          names.push(name);
        }
      }
    }
    names.sort();
    names
  }

  /// A model `read_models` found for this record, while the file is still the one it read
  pub(super) async fn cached_model(&self, id: &str) -> Option<SessionModel> {
    // A record with no model control costs no stat
    let (stamp, model) = self.state.lock().models.get(id).and_then(|(stamp, m)| Some((*stamp, m.clone()?)))?;
    (file_stamp(&self.dir.join(format!("{id}.json"))).await == Some(stamp)).then_some(model)
  }

  /// Read the current model of each record not read yet (its controls only, the transcript skipped by the parser), for
  /// index entries that have none. True when one was found, so a sync then writes them into the catalogue
  pub async fn read_models(&self, ids: &[String]) -> bool {
    let mut found = false;
    for id in ids {
      if self.state.lock().models.contains_key(id) {
        continue;
      }
      let Some(stamp) = file_stamp(&self.dir.join(format!("{id}.json"))).await else { continue };
      let model = self.load_controls(id).await.and_then(|c| session_model(&c));
      found |= model.is_some();
      self.state.lock().models.insert(id.clone(), (stamp, model));
    }
    found
  }

  fn pending_source(&self, id: &str) -> Option<Arc<dyn RecordSource>> {
    self.state.lock().pending.get(id).map(|p| p.source.clone())
  }

  /// Read `<id>.json` beside a database body unless its stamp matches the compatibility stub this store wrote.
  async fn foreign_file(&self, id: &str, path: Option<&Path>, stamp: Option<FileStamp>) -> Option<ForeignFile> {
    let (Some(path), Some(stamp)) = (path, stamp) else {
      return None;
    };
    if self.stubs.lock().get(id).is_some_and(|stub| stub.stamp == Some(stamp)) {
      return None;
    }
    let raw = fs::read(path).await.ok()?;
    if migration::is_stub(&raw) {
      let rewritten = migration::rewritten(&raw);
      Some(ForeignFile::Stub { raw, rewritten })
    } else {
      Some(ForeignFile::Whole(raw))
    }
  }

  /// Fast head bytes for controls and commands: prefers the database head without re-statting or reading stubs.
  async fn read_head_raw(&self, id: &str) -> Option<Vec<u8>> {
    match self.db_head(id).await {
      Some(head) => Some(head),
      None => fs::read(confined(&self.dir, &format!("{id}.json")).await?).await.ok(),
    }
  }

  /// Load only the prefix up to `max_turn` (inclusive) when backed by SQLite without a newer foreign file, returning
  /// `(record, Option<retained_subagent_row_indices>, truncated_tail)`; falls back to `load_detailed` for file-backed
  /// or merged records (`Option<Vec<usize>>` is `Some(vec![])` for database-backed records with zero subagents so root
  /// turn SQL seeding remains active).
  pub async fn load_prefix_detailed(
    &self,
    id: &str,
    max_turn: Option<usize>,
  ) -> Result<(SessionRecord, Option<Vec<usize>>, bool), RecordLoadError> {
    let Some(cut) = max_turn else {
      let record = self.load_detailed(id).await?;
      let in_db = self.listed_body(id).await;
      let indices = in_db.then(|| record.subagents.as_ref().map_or_else(Vec::new, |subs| (0..subs.len()).collect()));
      return Ok((record, indices, false));
    };
    if !is_session_id(id) {
      return Err(RecordLoadError::InvalidId);
    }
    if self.pending_source(id).is_none() {
      let path = confined(&self.dir, &format!("{id}.json")).await;
      let stamp = match &path {
        Some(path) => file_stamp(path).await,
        None => None,
      };
      if !(path.is_some() && stamp.is_none() && !self.listed_body(id).await)
        && self.foreign_file(id, path.as_deref(), stamp).await.is_none()
      {
        let key = id.to_owned();
        if let Ok(Some(Some((mut record, indices, has_more)))) = self.db_call(move |db| db.load_record_up_to(&key, cut)).await {
          self.state.lock().known.insert(id.to_owned());
          record.fold_turn_usage();
          return Ok((record, Some(indices), has_more));
        }
      }
    }
    let record = self.load_detailed(id).await?;
    let in_db = self.listed_body(id).await;
    let indices = in_db.then(|| {
      record.subagents.as_ref().map_or_else(Vec::new, |subs| {
        subs
          .iter()
          .enumerate()
          .filter_map(|(i, n)| (n.core.turn_index as usize <= cut).then_some(i))
          .collect()
      })
    });
    Ok((record, indices, false))
  }

  /// Load a record with a reason that callers can present or log. The filename is still confined to the session root.
  pub async fn load_detailed(&self, id: &str) -> Result<SessionRecord, RecordLoadError> {
    if !is_session_id(id) {
      return Err(RecordLoadError::InvalidId);
    }
    if let Some(src) = self.pending_source(id) {
      return Ok(src.record());
    }
    // A session is here while its file is in the live directory, wherever its body is kept: one moved to the trash or
    // deleted by another window is gone for every reader, as it was when the file was the record
    let path = confined(&self.dir, &format!("{id}.json")).await;
    let stamp = match &path {
      Some(path) => file_stamp(path).await,
      None => None,
    };
    if path.is_some() && stamp.is_none() && !self.listed_body(id).await {
      return Err(RecordLoadError::Missing);
    }
    let mut file_wins = false;
    if let Some(mut record) = self.read_db_record(id).await? {
      // The compatibility file is read only when it is not the stub this store wrote: an older engine may have added
      // to it, or a file backend may have written the whole record over it while the database could not be opened
      match self.foreign_file(id, path.as_deref(), stamp).await {
        Some(ForeignFile::Stub { raw, rewritten }) => {
          if let Ok(stub) = serde_json::from_slice::<SessionRecord>(&raw) {
            record = migration::merge(record, stub, rewritten)
              .map_err(|error| RecordLoadError::Corrupt { reason: error.to_string() })?;
          }
        }
        Some(ForeignFile::Whole(raw)) => {
          file_wins = serde_json::from_slice::<Stamped>(&raw).is_ok_and(|file| file.updated_at > record.updated_at);
        }
        None => {}
      }
      if !file_wins {
        self.state.lock().known.insert(id.to_owned());
        record.fold_turn_usage();
        return Ok(record);
      }
      // A whole record newer than the database body: the file is the session now, and the rows give way to it
      (self.log)(&format!("session {id}: its record file is newer than its database body, the file is kept"));
      self.forget_saved(id);
    }
    let path = path.ok_or(RecordLoadError::StoreUnavailable)?;
    let raw = match fs::read(&path).await {
      Ok(raw) => raw,
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(RecordLoadError::Missing),
      Err(e) => return Err(RecordLoadError::Unreadable { reason: e.to_string() }),
    };
    match serde_json::from_slice::<SessionRecord>(&raw) {
      Ok(r) if r.id == id && is_session_id(&r.id) => {
        // Database and cold-pack stubs both keep their archived body beside the compatibility file.
        let mut r = if r.turns.iter().any(migration::is_placeholder) {
          // The body is in a database this store cannot read: the archive has the session as it was when it moved there
          let archive = match fs::read(self.dir.join(id).join(migration::MIGRATED_FILE)).await {
            Ok(bytes) => bytes,
            Err(error) => return Err(RecordLoadError::Unreadable { reason: format!("the session is kept in {}, which is unavailable, and {} cannot be read ({error})", crate::db::DB_FILE, migration::MIGRATED_FILE) }),
          };
          if !self.db.lock().quarantined {
            self.state.lock().stale.insert(id.to_owned());
          }
          migration::splice_archive(r, &archive).map_err(|error| RecordLoadError::Corrupt { reason: error.to_string() })?
        } else if r.turns.iter().any(pack::is_placeholder) {
          // Only a missing archive means there is none; one that cannot be read now must not load as a record without
          // its history, or the next write would make that loss permanent
          let archive = match fs::read(self.dir.join(id).join(pack::PACKED_FILE)).await {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(RecordLoadError::Unreadable { reason: format!("{}: {e}", pack::PACKED_FILE) }),
          };
          pack::splice(r, archive.as_deref()).map_err(|reason| RecordLoadError::Corrupt { reason })?
        } else {
          r
        };
        if file_wins {
          let (summary, stamp) = (r.summary(), file_stamp(&path).await.map(|(size, modified)| (size, file_modified_ns(modified))));
          if let Err(error) = self.db_call(move |db| db.mark_file(&summary, stamp)).await {
            (self.log)(&format!("session {id}: catalogue not updated ({error:#})"));
          }
        }
        self.state.lock().known.insert(id.to_owned());
        r.fold_turn_usage();
        Ok(r)
      }
      Ok(r) => Err(RecordLoadError::IdMismatch { actual: r.id }),
      Err(e) => Err(RecordLoadError::Corrupt { reason: e.to_string() }),
    }
  }

  /// Only a record's controls, for the chips a new session paints before its own arrive: the transcript is skipped over
  /// by the parser instead of built (a long record runs to tens of MB)
  pub async fn load_controls(&self, id: &str) -> Option<SessionControls> {
    #[derive(Deserialize)]
    struct ControlsOnly {
      id: String,
      #[serde(default)]
      controls: SessionControls,
    }
    if !is_session_id(id) {
      return None;
    }
    if let Some(src) = self.pending_source(id) {
      return Some(src.record().controls);
    }
    let raw = self.read_head_raw(id).await?;
    serde_json::from_slice::<ControlsOnly>(&raw).ok().filter(|r| r.id == id).map(|r| r.controls)
  }

  /// Only a record's slash commands, read like `load_controls` without building the transcript
  pub async fn load_commands(&self, id: &str) -> Option<Vec<SlashCommand>> {
    #[derive(Deserialize)]
    struct CommandsOnly {
      id: String,
      #[serde(default)]
      commands: Vec<SlashCommand>,
    }
    if !is_session_id(id) {
      return None;
    }
    if let Some(src) = self.pending_source(id) {
      return Some(src.record().commands);
    }
    let raw = self.read_head_raw(id).await?;
    serde_json::from_slice::<CommandsOnly>(&raw).ok().filter(|r| r.id == id).map(|r| r.commands)
  }

  /// Only a listed record's title and fork origin, read like `load_controls` without building the transcript
  pub async fn load_lineage_head(&self, id: &str) -> Option<SessionLineageHead> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LineageOnly {
      id: String,
      #[serde(default)]
      title: String,
      #[serde(default)]
      updated_at: String,
      #[serde(default)]
      forked_from: Option<ForkedFrom>,
    }
    let parse = |raw: &[u8]| serde_json::from_slice::<LineageOnly>(raw).ok().filter(|r| r.id == id);

    if !is_session_id(id) {
      return None;
    }
    if let Some(src) = self.pending_source(id) {
      return Some(src.record_lineage());
    }
    let path = confined(&self.dir, &format!("{id}.json")).await;
    let stamp = match &path {
      Some(p) => file_stamp(p).await,
      None => None,
    };
    if stamp.is_none() && !self.listed_body(id).await {
      return None;
    }
    if let Some(raw_head) = self.db_head(id).await
      && let Some(mut head) = parse(&raw_head)
    {
      if let Some(foreign) = self.foreign_file(id, path.as_deref(), stamp).await {
        match foreign {
          ForeignFile::Stub { raw, rewritten } => {
            if let Some(stub) = parse(&raw) {
              if stub.updated_at > head.updated_at {
                head = stub;
              } else if rewritten {
                head.title = stub.title;
              }
            }
          }
          ForeignFile::Whole(raw) => {
            if let Some(file) = parse(&raw)
              && file.updated_at > head.updated_at
            {
              head = file;
            }
          }
        }
      }
      return Some(SessionLineageHead { title: head.title, forked_from: head.forked_from });
    }
    let raw = fs::read(path?).await.ok()?;
    parse(&raw).map(|r| SessionLineageHead { title: r.title, forked_from: r.forked_from })
  }

  /// Compatibility wrapper for callers that only need the record. Detailed callers should use `load_detailed`.
  pub async fn load(&self, id: &str) -> Option<SessionRecord> {
    match self.load_detailed(id).await {
      Ok(record) => Some(record),
      Err(error) => {
        if !error.is_missing() {
          (self.log)(&format!("session {id}: record unreadable ({})", error.detail()));
        }
        None
      }
    }
  }
}
