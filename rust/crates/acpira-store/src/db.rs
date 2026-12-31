//! SQLite lifecycle and catalogue for session storage. Connections are synchronous: callers move database work to
//! blocking tasks, while construction can always fall back to the JSON record backend.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, anyhow};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};

use acpira_shared::transcript::SessionSummary;

use super::record::{RecordParts, SessionRecord};

mod body;
pub mod migration;
pub use body::{SaveCache, SaveStats, Saved};

pub const DB_FILE: &str = "sessions.db";
const SCHEMA_VERSION: u32 = 5;
/// Set in `user_version` beside the schema on a store created with no record files: its sessions live in the database
/// alone, with no compatibility file. An engine that predates the flag reads a newer schema and keeps away, so it never
/// takes a body without a file for a deleted session
const STUBLESS: u32 = 1 << 16;
/// Free pages handed back per upkeep run, so the write lock is held for a moment only
const VACUUM_PAGES: u32 = 4096;

/// Where the complete record lives. The other location still carries a compatibility stub after body migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyLocation {
  File,
  Database,
}

impl BodyLocation {
  fn of(value: &str) -> Self {
    if value == "db" { Self::Database } else { Self::File }
  }
}

/// The catalogue's persistent summary and the file stamp it was reconciled against. A missing stamp is the initial
/// `index.json` import: trust that summary once, then let later file changes trigger a record read.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
  pub summary: SessionSummary,
  pub body: BodyLocation,
  pub file_size: Option<u64>,
  pub file_modified_ns: Option<i64>,
  pub trashed_at: Option<i64>,
}

/// What the routine check found
#[derive(Debug, PartialEq, Eq)]
pub enum Health {
  Sound,
  /// The file itself is damaged (not a lock held elsewhere or a disk that is busy)
  Corrupt(String),
}

#[derive(Debug, Default)]
struct BodySizesCache {
  data_version: i64,
  local_version: u64,
  /// session_id -> (revision, payload_bytes)
  entries: HashMap<String, (u64, u64)>,
}

/// One database per session store, over two connections: saves go through the writer, everything read (lists, loads,
/// search) through the reader, so a long read never holds a save up (WAL readers do not block the writer).
#[derive(Debug)]
pub struct SessionDb {
  path: PathBuf,
  writer: parking_lot::Mutex<Connection>,
  reader: parking_lot::Mutex<Connection>,
  local_writes: AtomicU64,
  body_sizes_cache: parking_lot::Mutex<Option<BodySizesCache>>,
  /// No compatibility files: the catalogue alone says which sessions exist and which wait in the trash
  stubless: bool,
}

const STORE_CACHE_KIB: i32 = 16 * 1024;
const MAINTENANCE_CACHE_KIB: i32 = 8 * 1024;

fn connect(path: &Path, cache_kib: i32) -> Result<Connection> {
  let connection = Connection::open(path)?;
  connection.execute_batch(
    "PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;
     PRAGMA temp_store = MEMORY;",
  )?;
  connection.pragma_update(None, "cache_size", -cache_kib)?;
  // Some SQLite builds and VFSes do not support mmap.
  let _ = connection.execute_batch("PRAGMA mmap_size = 268435456;");
  Ok(connection)
}

fn is_corruption(error: &rusqlite::Error) -> bool {
  matches!(error, rusqlite::Error::SqliteFailure(failure, _) if matches!(failure.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
}

fn row_text<'row>(row: &'row rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Cow<'row, str>> {
  match row.get_ref(index)?.as_str() {
    Ok(text) => Ok(Cow::Borrowed(text)),
    // Keep rusqlite's conversion error for unexpected column contents.
    Err(_) => row.get(index).map(Cow::Owned),
  }
}

fn catalog_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CatalogEntry> {
  let id = row_text(row, 0)?;
  let raw = row_text(row, 1)?;
  let body = BodyLocation::of(&row_text(row, 2)?);
  let file_size = row.get::<_, Option<i64>>(3)?.and_then(|size| u64::try_from(size).ok());
  let file_modified_ns = row.get(4)?;
  let trashed_at = row.get(5)?;
  // A summary that does not read back keeps its row: the empty folder makes the next reconcile read the record again.
  let summary = match serde_json::from_str::<SessionSummary>(&raw) {
    Ok(summary) if summary.id == id => summary,
    _ => serde_json::from_value(serde_json::json!({ "id": id }))
      .map_err(|error| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(error)))?,
  };
  Ok(CatalogEntry { summary, body, file_size, file_modified_ns, trashed_at })
}

impl SessionDb {
  /// Open and migrate the store database. WAL is required: a filesystem that cannot provide it returns an error and the
  /// caller keeps using record files. A newer schema is likewise left untouched for the build that understands it.
  pub fn open(dir: &Path) -> Result<Self> {
    Self::open_as(dir, false)
  }

  /// `open` for a store set up as an upgraded machine's: compatibility files whatever the directory holds
  #[cfg(test)]
  pub(crate) fn open_stubbed(dir: &Path) -> Result<Self> {
    Self::open_as(dir, true)
  }

  fn open_as(dir: &Path, stubs: bool) -> Result<Self> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(DB_FILE);
    let mut writer = connect(&path, STORE_CACHE_KIB)?;
    // An import writes a whole session through the log: without a limit the log file keeps that size for good
    writer.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_size_limit = 8388608;")?;
    let journal_mode: String = writer.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
      return Err(anyhow!("{}: WAL unavailable (journal mode {journal_mode})", path.display()));
    }
    let stubless = migrate(&mut writer, dir, stubs)?;
    let reader = connect(&path, STORE_CACHE_KIB)?;
    reader.execute_batch("PRAGMA query_only = ON;")?;
    Ok(Self {
      path,
      writer: parking_lot::Mutex::new(writer),
      reader: parking_lot::Mutex::new(reader),
      local_writes: AtomicU64::new(0),
      body_sizes_cache: parking_lot::Mutex::new(None),
      stubless,
    })
  }

  /// Whether this store keeps no compatibility files (`STUBLESS`)
  pub fn stubless(&self) -> bool {
    self.stubless
  }

  /// Return spare pager memory on idle connections without waiting for a read or save.
  pub fn shrink_memory(&self) {
    for connection in [&self.reader, &self.writer] {
      if let Some(idle) = connection.try_lock() {
        let _ = idle.execute_batch("PRAGMA shrink_memory");
      }
    }
  }

  /// Open a dedicated read-only WAL connection for parallel background scans without contending with `self.reader`.
  pub fn open_readonly(&self) -> Result<Connection> {
    let connection = connect(&self.path, MAINTENANCE_CACHE_KIB)?;
    connection.execute_batch("PRAGMA query_only = ON;")?;
    Ok(connection)
  }

  /// Stream root rows (`subagent = -1`) of a database body on a caller-owned read-only connection.
  /// Returns `Ok(false)` when `id` is not database-backed or has no record header.
  pub fn stream_root_rows_on(
    connection: &Connection,
    id: &str,
    decompressor: &mut Option<zstd::bulk::Decompressor<'static>>,
    scratch: &mut Vec<u8>,
    visit: impl FnMut(i64, i64, &[u8]) -> Result<()>,
  ) -> Result<bool> {
    if Self::stored_body(connection, id)? != Some(BodyLocation::Database) {
      return Ok(false);
    }
    body::stream_root_rows(connection, id, decompressor, scratch, visit)
  }

  /// Monotonic change token for database reads: `(PRAGMA data_version, local_writes)`.
  pub fn version_stamp(&self) -> Result<(i64, u64)> {
    let connection = self.reader.lock();
    let data_version: i64 = connection.query_row("PRAGMA data_version", [], |row| row.get(0))?;
    Ok((data_version, self.local_writes.load(Ordering::Acquire)))
  }

  /// `(revision, updatedAt)` of one listed database body by primary key.
  pub fn body_revision_with_updated(&self, id: &str) -> Result<Option<(u64, String)>> {
    let connection = self.reader.lock();
    let mut statement = connection.prepare(
      "SELECT revision, coalesce(json_extract(summary, '$.updatedAt'), '') FROM session WHERE id = ?1 AND body = 'db' AND trashed_at IS NULL",
    )?;
    statement
      .query_row([id], |row| Ok((row.get::<_, i64>(0)?.max(0) as u64, row.get(1)?)))
      .optional()
      .map_err(Into::into)
  }

  /// Check which of `needles` appear in a database body's rows on an existing read-only connection.
  /// Returns `Ok(None)` when `id` is not database-backed.
  pub fn find_referenced_blobs_on(
    connection: &Connection,
    id: &str,
    needles: &[&[u8]],
    decompressor: &mut Option<zstd::bulk::Decompressor<'static>>,
    scratch: &mut Vec<u8>,
  ) -> Result<Option<Vec<bool>>> {
    if Self::stored_body(connection, id)? != Some(BodyLocation::Database) {
      return Ok(None);
    }
    let mut matcher = crate::storage::MultiNeedle::new(needles);
    if !matcher.done() {
      body::visit_rows(connection, id, decompressor, scratch, |slice| {
        if matcher.scan(slice) { std::ops::ControlFlow::Break(()) } else { std::ops::ControlFlow::Continue(()) }
      })?;
    }
    Ok(Some(matcher.into_found()))
  }

  /// Save a body from its pieces and mark it database-backed. `cache` is the caller's memory of this session's rows
  pub fn save_parts(&self, id: &str, parts: &RecordParts, cache: &mut SaveCache) -> Result<Saved> {
    let saved = body::save(&mut self.writer.lock(), id, parts, cache)?;
    self.local_writes.fetch_add(1, Ordering::Release);
    Ok(saved)
  }

  /// Like `save_parts`, seeding a new fork's rows from a database-backed `source_id` inside SQLite so inherited compressed
  /// blocks are copied at the B-tree level without re-compressing in Rust
  pub fn save_fork_parts(
    &self,
    id: &str,
    source_id: &str,
    subagent_sources: &[usize],
    parts: &RecordParts,
    cache: &mut SaveCache,
  ) -> Result<Saved> {
    let saved = body::save_with_fork_seed(&mut self.writer.lock(), id, parts, cache, Some((source_id, subagent_sources)))?;
    self.local_writes.fetch_add(1, Ordering::Release);
    Ok(saved)
  }

  /// Import or save a complete record, comparing against the stored row hashes
  pub fn save_record(&self, record: &SessionRecord) -> Result<SaveStats> {
    match self.save_parts(&record.id, &RecordParts::of(record.clone()), &mut SaveCache::default())? {
      Saved::Done(stats) => Ok(stats),
      Saved::NeedsFull => Err(anyhow!("session {}: a whole record cannot need more", record.id)),
    }
  }

  /// Hand a body back to its record file: the rows go, the catalogue entry stays. The complete file is written first, so
  /// a crash in between leaves the database body authoritative
  pub fn mark_file(&self, summary: &SessionSummary, stamp: Option<(u64, Option<i64>)>) -> Result<()> {
    let mut connection = self.writer.lock();
    let tx = connection.transaction()?;
    tx.execute("DELETE FROM item WHERE session_id = ?1", params![summary.id])?;
    let (size, modified) = stamp.map_or((None, None), |(size, modified)| (i64::try_from(size).ok(), modified));
    tx.execute(
      "INSERT INTO session (id, summary, body, file_size, file_modified_ns) VALUES (?1, ?2, 'file', ?3, ?4)
       ON CONFLICT(id) DO UPDATE SET summary = excluded.summary, body = 'file', file_size = excluded.file_size, file_modified_ns = excluded.file_modified_ns, trashed_at = NULL",
      params![summary.id, serde_json::to_string(summary)?, size, modified],
    )?;
    tx.commit()?;
    self.local_writes.fetch_add(1, Ordering::Release);
    Ok(())
  }

  fn stored_body(connection: &Connection, id: &str) -> rusqlite::Result<Option<BodyLocation>> {
    connection.prepare("SELECT body FROM session WHERE id = ?1")?.query_row([id], |row| Ok(BodyLocation::of(&row_text(row, 0)?))).optional()
  }

  /// Read a body only when the catalogue names SQLite as its source. File-backed sessions return `Ok(None)`.
  pub fn load_record(&self, id: &str) -> Result<Option<SessionRecord>> {
    let connection = self.reader.lock();
    if Self::stored_body(&connection, id)? == Some(BodyLocation::Database) { body::load(&connection, id).map(Some) } else { Ok(None) }
  }

  /// Read only the prefix up to `max_turn` (inclusive) and matching subagents of a database-backed session in one read
  /// transaction, returning `(record, retained_subagent_indices, has_more_root_turns)`.
  pub fn load_record_up_to(&self, id: &str, max_turn: usize) -> Result<Option<(SessionRecord, Vec<usize>, bool)>> {
    let connection = self.reader.lock();
    let tx = connection.unchecked_transaction()?;
    if Self::stored_body(&tx, id)? == Some(BodyLocation::Database) {
      body::load_up_to(&tx, id, max_turn).map(Some)
    } else {
      Ok(None)
    }
  }

  /// A database body as record JSON, without parsing it (`body::raw`); `main_only` leaves the subagents out
  pub fn load_raw(&self, id: &str, main_only: bool) -> Result<Option<Vec<u8>>> {
    let connection = self.reader.lock();
    if Self::stored_body(&connection, id)? != Some(BodyLocation::Database) {
      return Ok(None);
    }
    match body::raw(&connection, id, main_only)? {
      Some(raw) => Ok(Some(raw)),
      None => Ok(Some(serde_json::to_vec(&body::load(&connection, id)?)?)),
    }
  }

  /// A database body's record head: the record with no turns, one small row
  pub fn load_head(&self, id: &str) -> Result<Option<Vec<u8>>> {
    let connection = self.reader.lock();
    if Self::stored_body(&connection, id)? == Some(BodyLocation::Database) { body::head(&connection, id) } else { Ok(None) }
  }

  /// How many subagents a database body holds
  pub fn subagent_count(&self, id: &str) -> Result<u32> {
    let connection = self.reader.lock();
    Ok(connection.prepare("SELECT count(*) FROM item WHERE session_id = ?1 AND subagent >= 0 AND turn = -1")?.query_row(params![id], |row| row.get(0))?)
  }

  /// Subagent counts for a batch of session ids that have database bodies, using one reader lock and index prefix seeks.
  pub fn subagent_counts_for(&self, ids: &[&str]) -> Result<HashMap<String, u32>> {
    let connection = self.reader.lock();
    let mut db_ids = connection.prepare("SELECT id FROM session WHERE body = 'db'")?;
    let present: std::collections::HashSet<String> = db_ids.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut count_stmt = connection.prepare("SELECT count(*) FROM item WHERE session_id = ?1 AND subagent >= 0 AND turn = -1")?;
    let mut out = HashMap::with_capacity(present.len().min(ids.len()));
    for &id in ids {
      if present.contains(id) {
        let n: u32 = count_stmt.query_row(params![id], |row| row.get(0))?;
        out.insert(id.to_owned(), n);
      }
    }
    Ok(out)
  }

  pub fn body_location(&self, id: &str) -> Result<Option<BodyLocation>> {
    let connection = self.reader.lock();
    Ok(Self::stored_body(&connection, id)?)
  }

  /// The routine integrity check, on a connection of its own (it reads every page: neither saves nor reads wait for
  /// it), then a bounded hand-back of free pages. Only a damaged file is `Corrupt`; a lock or an I/O hiccup is an error
  /// the caller logs and tries again another day
  pub fn maintain(&self) -> Result<Health> {
    let checked = connect(&self.path, MAINTENANCE_CACHE_KIB).and_then(|connection| Ok(connection.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))?));
    match checked {
      Ok(result) if result.eq_ignore_ascii_case("ok") => {}
      Ok(result) => return Ok(Health::Corrupt(result)),
      Err(error) if error.downcast_ref::<rusqlite::Error>().is_some_and(is_corruption) => return Ok(Health::Corrupt(format!("{error:#}"))),
      Err(error) => return Err(error),
    }
    self.writer.lock().execute_batch(&format!("PRAGMA incremental_vacuum({VACUUM_PAGES});"))?;
    Ok(Health::Sound)
  }

  pub fn set_trashed(&self, id: &str, trashed_at: Option<i64>) -> Result<()> {
    let changed = self.writer.lock().execute("UPDATE session SET trashed_at = ?2 WHERE id = ?1", params![id, trashed_at])?;
    if changed > 0 {
      self.local_writes.fetch_add(1, Ordering::Release);
    }
    Ok(())
  }

  /// The compatibility file's stamp after this store wrote it, so the next reconcile does not take it for another
  /// engine's write
  pub fn set_file_stamp(&self, id: &str, size: u64, modified_ns: Option<i64>) -> Result<()> {
    self.writer.lock().execute("UPDATE session SET file_size = ?2, file_modified_ns = ?3 WHERE id = ?1", params![id, i64::try_from(size).ok(), modified_ns])?;
    Ok(())
  }

  /// Remove a session for good: its catalogue row and, through the foreign key, its body
  pub fn delete_session(&self, id: &str) -> Result<()> {
    self.writer.lock().execute("DELETE FROM session WHERE id = ?1", params![id])?;
    self.local_writes.fetch_add(1, Ordering::Release);
    Ok(())
  }

  /// Stored bytes per database body (compressed payloads; the page overhead is not attributed).
  /// Cached by `(data_version, local_writes)` and refreshed incrementally per changed `session.revision`.
  pub fn body_sizes(&self) -> Result<Vec<(String, u64)>> {
    let connection = self.reader.lock();
    let data_version: i64 = connection.query_row("PRAGMA data_version", [], |row| row.get(0))?;
    let local_version = self.local_writes.load(Ordering::Acquire);
    let mut guard = self.body_sizes_cache.lock();
    if let Some(cache) = guard.as_ref()
      && cache.data_version == data_version
      && cache.local_version == local_version
    {
      return Ok(cache.entries.iter().map(|(id, &(_, bytes))| (id.clone(), bytes)).collect());
    }
    let mut rev_stmt = connection.prepare("SELECT id, revision FROM session WHERE body = 'db'")?;
    let current: HashMap<String, u64> = rev_stmt
      .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64)))?
      .collect::<rusqlite::Result<_>>()?;
    match guard.as_mut() {
      Some(cache) => {
        cache.entries.retain(|id, _| current.contains_key(id));
        let mut one = connection.prepare("SELECT coalesce(sum(length(payload)), 0) FROM item WHERE session_id = ?1")?;
        for (id, rev) in current {
          if cache.entries.get(&id).is_none_or(|&(cached_rev, _)| cached_rev != rev) {
            let bytes = one.query_row(params![&id], |row| row.get::<_, i64>(0))?.max(0) as u64;
            cache.entries.insert(id, (rev, bytes));
          }
        }
        cache.data_version = data_version;
        cache.local_version = local_version;
        Ok(cache.entries.iter().map(|(id, &(_, bytes))| (id.clone(), bytes)).collect())
      }
      None => {
        let mut statement = connection.prepare("SELECT session_id, sum(length(payload)) FROM item GROUP BY session_id")?;
        let sums: HashMap<String, u64> = statement
          .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64)))?
          .collect::<rusqlite::Result<_>>()?;
        let entries: HashMap<String, (u64, u64)> = current
          .into_iter()
          .map(|(id, rev)| {
            let bytes = sums.get(&id).copied().unwrap_or(0);
            (id, (rev, bytes))
          })
          .collect();
        let out: Vec<(String, u64)> = entries.iter().map(|(id, &(_, bytes))| (id.clone(), bytes)).collect();
        *guard = Some(BodySizesCache { data_version, local_version, entries });
        Ok(out)
      }
    }
  }

  /// (id, revision) of every database body (including trashed), for Storage blob-scan cache keys.
  pub fn all_body_revisions(&self) -> Result<HashMap<String, u64>> {
    let connection = self.reader.lock();
    let mut statement = connection.prepare("SELECT id, revision FROM session WHERE body = 'db'")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64)))?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
  }

  /// (id, revision, updatedAt) of every listed database body; the revision moves with every save that changed something
  pub fn body_revisions(&self) -> Result<Vec<(String, u64, String)>> {
    let connection = self.reader.lock();
    let mut statement =
      connection.prepare("SELECT id, revision, coalesce(json_extract(summary, '$.updatedAt'), '') FROM session WHERE body = 'db' AND trashed_at IS NULL")?;
    Ok(statement.query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)?.max(0) as u64, row.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?)
  }

  /// A database body's revision; None for a session whose body is not here
  pub fn body_revision(&self, id: &str) -> Result<Option<u64>> {
    let connection = self.reader.lock();
    let revision = connection.prepare("SELECT revision FROM session WHERE id = ?1 AND body = 'db'")?.query_row(params![id], |row| row.get::<_, i64>(0)).optional()?;
    Ok(revision.map(|revision| revision.max(0) as u64))
  }

  /// Take a session out of the trash. False when it is not there (any more): a sweep removed it, or another engine
  /// restored it first
  pub fn untrash(&self, id: &str) -> Result<bool> {
    let restored = self.writer.lock().execute("UPDATE session SET trashed_at = NULL WHERE id = ?1 AND trashed_at IS NOT NULL", params![id])? > 0;
    if restored {
      self.local_writes.fetch_add(1, Ordering::Release);
    }
    Ok(restored)
  }

  /// Listed database bodies' summaries, from a reconcile. A row trashed or removed since that reconcile's snapshot is
  /// left as it is: the snapshot never undoes a delete
  pub fn set_listed_summaries(&self, summaries: &[SessionSummary]) -> Result<()> {
    if summaries.is_empty() {
      return Ok(());
    }
    let mut connection = self.writer.lock();
    let tx = connection.transaction()?;
    {
      let mut update = tx.prepare("UPDATE session SET summary = ?2 WHERE id = ?1 AND body = 'db' AND trashed_at IS NULL")?;
      for summary in summaries {
        update.execute(params![summary.id, serde_json::to_string(summary)?])?;
      }
    }
    tx.commit()?;
    self.local_writes.fetch_add(1, Ordering::Release);
    Ok(())
  }

  /// Remove a session that has waited in the trash since `cutoff` or earlier. False when it is not (any more): an undo
  /// in another engine between the listing and this call keeps it
  pub fn delete_trashed(&self, id: &str, cutoff: i64) -> Result<bool> {
    let deleted = self.writer.lock().execute("DELETE FROM session WHERE id = ?1 AND trashed_at IS NOT NULL AND trashed_at <= ?2", params![id, cutoff])? > 0;
    if deleted {
      self.local_writes.fetch_add(1, Ordering::Release);
    }
    Ok(deleted)
  }

  pub fn entry(&self, id: &str) -> Result<Option<CatalogEntry>> {
    let connection = self.reader.lock();
    Ok(connection
      .prepare("SELECT id, summary, body, file_size, file_modified_ns, trashed_at FROM session WHERE id = ?1")?
      .query_row([id], catalog_row)
      .optional()?)
  }

  pub fn catalog(&self) -> Result<Vec<CatalogEntry>> {
    let connection = self.reader.lock();
    let mut statement = connection.prepare("SELECT id, summary, body, file_size, file_modified_ns, trashed_at FROM session")?;
    Ok(statement.query_map([], catalog_row)?.collect::<rusqlite::Result<Vec<_>>>()?)
  }

  /// Write the catalogue entries a reconcile found changed, and drop the rows of file-backed sessions whose file is
  /// gone. An entry's body location is never changed here and a database-backed row is never deleted: only a save, a
  /// revert or an explicit removal decides those, so no reconcile can take a body along
  pub fn apply_catalog(&self, changed: &[CatalogEntry], gone: &[String]) -> Result<()> {
    if changed.is_empty() && gone.is_empty() {
      return Ok(());
    }
    let mut connection = self.writer.lock();
    let tx = connection.transaction()?;
    if !changed.is_empty() {
      let mut upsert = tx.prepare(
        "INSERT INTO session (id, summary, body, file_size, file_modified_ns, trashed_at) VALUES (?1, ?2, 'file', ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET summary = excluded.summary, file_size = excluded.file_size, file_modified_ns = excluded.file_modified_ns, trashed_at = excluded.trashed_at",
      )?;
      for entry in changed {
        let file_size = entry.file_size.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
        upsert.execute(params![entry.summary.id, serde_json::to_string(&entry.summary)?, file_size, entry.file_modified_ns, entry.trashed_at])?;
      }
    }
    if !gone.is_empty() {
      let mut delete = tx.prepare("DELETE FROM session WHERE id = ?1 AND body = 'file'")?;
      for id in gone {
        delete.execute(params![id])?;
      }
    }
    tx.commit()?;
    self.local_writes.fetch_add(1, Ordering::Release);
    Ok(())
  }
}

/// Whether `dir` (or its trash) holds a record file: sessions written before this database, which keep their stubs
fn has_records(dir: &Path) -> bool {
  [dir.to_path_buf(), dir.join("trash")].iter().any(|dir| {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
      let name = entry.file_name();
      name.to_str().and_then(|name| name.strip_suffix(".json")).is_some_and(acpira_shared::session_links::is_session_id)
    })
  })
}

/// Bring the schema up to date; returns whether the store is `STUBLESS`. Decided once, under the migration lock when the
/// schema is first written (two engines opening a new store at once agree): a directory that already holds records keeps
/// their stubs for good. `stubs` keeps them regardless
fn migrate(connection: &mut Connection, dir: &Path, stubs: bool) -> Result<bool> {
  let raw: u32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
  let version = raw & !STUBLESS;
  if version > SCHEMA_VERSION {
    return Err(anyhow!("database schema {version} is newer than supported schema {SCHEMA_VERSION}"));
  }
  if version == SCHEMA_VERSION {
    return Ok(raw & STUBLESS != 0);
  }
  // Serialize migrations, then re-read the version: another engine may have just applied the same additive steps.
  let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
  let raw: u32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
  let version = raw & !STUBLESS;
  if version > SCHEMA_VERSION {
    return Err(anyhow!("database schema {version} became newer than supported schema {SCHEMA_VERSION}"));
  }
  if version == SCHEMA_VERSION {
    tx.commit()?;
    return Ok(raw & STUBLESS != 0);
  }
  let stubless = raw & STUBLESS != 0 || (version == 0 && !stubs && !has_records(dir));
  if version < 2 {
    // Concurrent first runs may both have read the old version; IF NOT EXISTS makes the additive migration idempotent.
    tx.execute_batch(
      "CREATE TABLE IF NOT EXISTS session (
        id TEXT PRIMARY KEY NOT NULL,
        summary TEXT NOT NULL,
        body TEXT NOT NULL DEFAULT 'file' CHECK(body IN ('file', 'db')),
        file_size INTEGER,
        file_modified_ns INTEGER,
        trashed_at INTEGER
      );",
    )?;
  }
  if version < 3 {
    // The hash sits ahead of the payload: reading a session's hashes then never walks a large row's overflow pages
    tx.execute_batch(
      "CREATE TABLE IF NOT EXISTS item (
        session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE,
        subagent INTEGER NOT NULL,
        turn INTEGER NOT NULL,
        block INTEGER NOT NULL,
        codec INTEGER NOT NULL,
        hash BLOB NOT NULL,
        payload BLOB NOT NULL,
        PRIMARY KEY(session_id, subagent, turn, block)
      ) WITHOUT ROWID;",
    )?;
  }
  if (2..4).contains(&version) {
    tx.execute_batch("ALTER TABLE session ADD COLUMN trashed_at INTEGER;")?;
  }
  if version < 5 {
    // Counts the saves that changed a body: what a reader keeping its own copy (the search) compares against
    tx.execute_batch("ALTER TABLE session ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;")?;
  }
  tx.pragma_update(None, "user_version", SCHEMA_VERSION | if stubless { STUBLESS } else { 0 })?;
  tx.commit()?;
  Ok(stubless)
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::PathBuf;

  use serde_json::{Value, json};

  #[test]
  fn opens_wal_and_stamps_the_schema() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    for connection in [&db.writer, &db.reader] {
      let connection = connection.lock();
      let mode: String = connection.pragma_query_value(None, "journal_mode", |row| row.get(0)).unwrap();
      let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
      assert_eq!(mode.to_ascii_lowercase(), "wal");
      assert_eq!(version, SCHEMA_VERSION | STUBLESS);
      for (pragma, expected) in [("busy_timeout", 5000), ("synchronous", 1), ("foreign_keys", 1), ("cache_size", -16384), ("temp_store", 2)] {
        let value: i32 = connection.pragma_query_value(None, pragma, |row| row.get(0)).unwrap();
        assert_eq!(value, expected, "PRAGMA {pragma}");
      }
    }
    assert!(db.stubless(), "an empty directory starts without compatibility files");
    let maintenance = connect(&db.path, MAINTENANCE_CACHE_KIB).unwrap();
    let size: i32 = maintenance.pragma_query_value(None, "cache_size", |row| row.get(0)).unwrap();
    assert_eq!(size, -8192);
    let _busy = db.writer.lock();
    db.shrink_memory();
  }

  #[test]
  fn a_directory_with_records_keeps_its_stubs_and_an_older_engine_refuses_a_stubless_one() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("trash")).unwrap();
    std::fs::write(root.path().join("trash").join("old.json"), b"{}").unwrap();
    assert!(!SessionDb::open(root.path()).unwrap().stubless(), "a trashed record counts");
    std::fs::remove_file(root.path().join("trash").join("old.json")).unwrap();
    assert!(!SessionDb::open(root.path()).unwrap().stubless(), "decided when the database is created, for good");

    let fresh = tempfile::tempdir().unwrap();
    drop(SessionDb::open(fresh.path()).unwrap());
    assert!(SessionDb::open(fresh.path()).unwrap().stubless(), "the flag survives a reopen");
    let raw: u32 = Connection::open(fresh.path().join(DB_FILE)).unwrap().query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
    assert!(raw > SCHEMA_VERSION, "an engine before the flag reads a newer schema and keeps away");

    // Another engine created the file a moment ago and has not written the schema yet: still a new store
    let racing = tempfile::tempdir().unwrap();
    drop(Connection::open(racing.path().join(DB_FILE)).unwrap());
    assert!(SessionDb::open(racing.path()).unwrap().stubless());
  }

  #[test]
  fn a_trashed_row_outlives_a_stale_reconcile_and_a_restore_beats_the_sweep() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let record: SessionRecord = serde_json::from_value(json!({ "id": "s", "agent": "claude", "cwd": "/w", "title": "old", "updatedAt": "1", "turns": [] })).unwrap();
    db.save_record(&record).unwrap();
    let mut summary = record.summary();
    db.set_trashed("s", Some(10)).unwrap();
    summary.title = "from a snapshot".into();
    db.set_listed_summaries(&[summary]).unwrap();
    let entry = db.entry("s").unwrap().unwrap();
    assert_eq!((entry.summary.title.as_str(), entry.trashed_at), ("old", Some(10)), "a snapshot never undoes a delete");
    assert!(db.untrash("s").unwrap());
    assert!(!db.untrash("s").unwrap(), "already out");
    assert!(!db.delete_trashed("s", i64::MAX).unwrap(), "a restored row is not swept");
    db.set_trashed("s", Some(10)).unwrap();
    assert!(!db.delete_trashed("s", 9).unwrap(), "still in its window");
    assert!(db.delete_trashed("s", 10).unwrap());
    assert!(db.entry("s").unwrap().is_none());
  }

  #[test]
  fn a_newer_schema_is_refused_without_being_rewritten() {
    let root = tempfile::tempdir().unwrap();
    {
      let db = SessionDb::open(root.path()).unwrap();
      db.writer.lock().pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
    }
    let error = SessionDb::open(root.path()).unwrap_err();
    assert!(error.to_string().contains("newer"), "{error:#}");
    let connection = Connection::open(root.path().join(DB_FILE)).unwrap();
    let version: u32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
    assert_eq!(version, SCHEMA_VERSION + 1);
  }

  #[test]
  fn the_version_one_schema_gains_the_catalogue_additively() {
    let root = tempfile::tempdir().unwrap();
    let connection = Connection::open(root.path().join(DB_FILE)).unwrap();
    connection.execute_batch("CREATE TABLE legacy_marker (id INTEGER); PRAGMA user_version = 1;").unwrap();
    drop(connection);
    let db = SessionDb::open(root.path()).unwrap();
    let connection = db.writer.lock();
    let tables: i64 = connection.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('legacy_marker', 'session')", [], |row| row.get(0)).unwrap();
    assert_eq!(tables, 2);
  }

  #[test]
  fn engine_fixture_records_round_trip_through_body_rows() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let fixtures: Value = serde_json::from_str(include_str!("../../../../test/fixtures/engine-patches.json")).unwrap();
    let mut checked = 0;
    for case in fixtures.as_array().unwrap() {
      for key in ["first", "second"] {
        let Ok(record) = serde_json::from_value::<SessionRecord>(case[key].clone()) else { continue };
        db.save_record(&record).unwrap();
        assert_eq!(db.load_record(&record.id).unwrap().unwrap(), record, "{} / {key}", case["name"]);
        checked += 1;
      }
    }
    assert!(checked >= 10, "the fixtures exercised {checked} records");
  }

  /// Opt-in acceptance against a real session directory; the directory is only read and every import lands in a temp DB.
  #[test]
  #[ignore]
  fn local_session_records_round_trip_through_body_rows() {
    let dir = std::env::var_os("ACPIRA_SESSIONS_FIXTURE_DIR").map(PathBuf::from).unwrap_or_else(|| crate::data_dir::acpira_home().join("sessions"));
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let mut checked = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
      let entry = entry.unwrap();
      let name = entry.file_name().to_string_lossy().into_owned();
      let Some(id) = name.strip_suffix(".json") else { continue };
      if !crate::transcript_store::is_session_id(id) {
        continue;
      }
      let raw = crate::pack::expand_raw(&dir, std::fs::read(entry.path()).unwrap());
      let Ok(record) = serde_json::from_slice::<SessionRecord>(&raw) else { continue };
      db.save_record(&record).unwrap();
      assert_eq!(db.load_record(id).unwrap().unwrap(), record, "{}", entry.path().display());
      checked += 1;
    }
    assert!(checked > 0, "no records found under {}", dir.display());
    eprintln!("round-tripped {checked} records from {}", dir.display());
  }

  #[test]
  fn catalogue_rows_round_trip_and_only_file_backed_ids_are_dropped() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let summary: SessionSummary = serde_json::from_value(json!({ "id": "a", "cwd": "/w", "title": "one", "updatedAt": "1" })).unwrap();
    db.apply_catalog(&[CatalogEntry { summary, body: BodyLocation::File, file_size: Some(12), file_modified_ns: Some(34), trashed_at: None }], &[]).unwrap();
    let mut entry = db.catalog().unwrap().remove(0);
    assert_eq!((entry.summary.title.as_str(), entry.body, entry.file_size, entry.file_modified_ns), ("one", BodyLocation::File, Some(12), Some(34)));
    entry.summary.title = "two".into();
    db.apply_catalog(std::slice::from_ref(&entry), &[]).unwrap();
    assert_eq!(db.entry("a").unwrap().unwrap().summary.title, "two");

    // A database body survives whatever a reconcile hands in: its location is not rewritten and its row is not dropped
    let record: SessionRecord = serde_json::from_value(json!({ "id": "b", "agent": "claude", "cwd": "/w", "updatedAt": "1", "turns": [{ "role": "user", "text": "kept" }] })).unwrap();
    db.save_record(&record).unwrap();
    let mut held = db.entry("b").unwrap().unwrap();
    held.body = BodyLocation::File;
    held.trashed_at = Some(5);
    db.apply_catalog(&[held], &["a".into(), "b".into()]).unwrap();
    assert!(db.entry("a").unwrap().is_none());
    let kept = db.entry("b").unwrap().unwrap();
    assert_eq!((kept.body, kept.trashed_at), (BodyLocation::Database, Some(5)));
    assert_eq!(db.load_record("b").unwrap().unwrap(), record);
  }

  #[test]
  fn a_summary_that_does_not_read_back_keeps_its_row() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    db.writer.lock().execute("INSERT INTO session (id, summary) VALUES ('odd', 'not json')", []).unwrap();
    let entry = db.catalog().unwrap().remove(0);
    assert_eq!((entry.summary.id.as_str(), entry.summary.cwd.as_str()), ("odd", ""));
  }

  #[test]
  fn a_lock_held_elsewhere_is_not_damage() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    assert_eq!(db.maintain().unwrap(), Health::Sound);
    // Another engine in the middle of a write: the check itself reads fine, the hand-back of pages cannot get its lock
    db.writer.lock().execute_batch("PRAGMA busy_timeout = 0;").unwrap();
    let other = Connection::open(root.path().join(DB_FILE)).unwrap();
    other.execute_batch("BEGIN IMMEDIATE; CREATE TABLE held (id INTEGER);").unwrap();
    assert!(db.maintain().is_err(), "busy is an error to retry, never `Corrupt`");
    other.execute_batch("ROLLBACK;").unwrap();
    assert_eq!(db.maintain().unwrap(), Health::Sound);
  }

  #[test]
  fn body_sizes_cache_tracks_saves_reverts_and_deletes() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let rec = |id: &str, text: &str| -> SessionRecord {
      serde_json::from_value(json!({ "id": id, "agent": "claude", "cwd": "/w", "updatedAt": "1", "turns": [{ "role": "user", "text": text }] })).unwrap()
    };
    let a = rec("a", "short");
    let b = rec("b", "also short");
    db.save_record(&a).unwrap();
    db.save_record(&b).unwrap();
    let first: HashMap<String, u64> = db.body_sizes().unwrap().into_iter().collect();
    assert_eq!(first.len(), 2);
    // Warm cache hit matches first pass
    let warm: HashMap<String, u64> = db.body_sizes().unwrap().into_iter().collect();
    assert_eq!(warm, first);
    // Updating `a` grows only `a`
    let a_big = rec("a", &"long ".repeat(500));
    db.save_record(&a_big).unwrap();
    let after_grow: HashMap<String, u64> = db.body_sizes().unwrap().into_iter().collect();
    assert!(after_grow["a"] > first["a"]);
    assert_eq!(after_grow["b"], first["b"]);
    // Reverting `b` to file and deleting `a` clears both from DB body sizes
    db.mark_file(&b.summary(), None).unwrap();
    db.delete_session("a").unwrap();
    assert!(db.body_sizes().unwrap().is_empty());
  }
}
