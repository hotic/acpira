//! Independent, rebuildable on-disk search index stored under `<sessions_dir>/.search/index.db`.
//!
//! Kept outside `sessions.db` so older engines never see an unfamiliar `user_version` and fall back to JSON files, and
//! inside a hidden dot-directory so WAL/SHM activity does not touch the sessions directory's mtime or look like a
//! session folder to the Storage tab. Any open, read, corruption or version mismatch falls back silently to live
//! extraction without failing a search.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use rusqlite::{Connection, OptionalExtension, params};

use acpira_shared::protocol::SearchSource;

use super::{Entry, Stamp, fold};

const SEARCH_DIR: &str = ".search";
const INDEX_FILE: &str = "index.db";
/// Bump whenever `Entry` extraction semantics or the binary blob layout change.
const SCHEMA_VERSION: u32 = 2;
const BLOB_FORMAT_VERSION: u8 = 2;
const COMPRESS_AT: usize = 2048;
const ZSTD_LEVEL: i32 = 1;
const ZSTD_BULK_LIMIT: u64 = 16 * 1024 * 1024;
const CACHE_KIB: i32 = 8 * 1024;

type EncodedRow<'a> = (&'a str, Option<i64>, Option<i64>, i64, i64, Vec<u8>);

pub(super) struct DiskIndex {
  path: PathBuf,
}

impl DiskIndex {
  pub(super) fn for_store_dir(store_dir: &Path) -> Self {
    Self { path: store_dir.join(SEARCH_DIR).join(INDEX_FILE) }
  }

  fn open(&self, create: bool) -> Result<Option<Connection>> {
    if !create && !self.path.is_file() {
      return Ok(None);
    }
    if create
      && let Some(parent) = self.path.parent()
    {
      std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(&self.path)?;
    conn.execute_batch(
      "PRAGMA busy_timeout = 1000; PRAGMA synchronous = NORMAL; PRAGMA temp_store = MEMORY;
       PRAGMA journal_size_limit = 8388608;",
    )?;
    conn.pragma_update(None, "cache_size", -CACHE_KIB)?;
    let _ = conn.execute_batch("PRAGMA mmap_size = 134217728;");
    let _ = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get::<_, String>(0));

    let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != SCHEMA_VERSION {
      if !create {
        return Ok(None);
      }
      conn.execute_batch(&format!(
        "DROP TABLE IF EXISTS doc;
         CREATE TABLE doc (
           id TEXT PRIMARY KEY NOT NULL,
           mtime_secs INTEGER,
           mtime_nanos INTEGER,
           stamp_ver INTEGER NOT NULL,
           codec INTEGER NOT NULL,
           blob BLOB NOT NULL
         ) WITHOUT ROWID;
         PRAGMA user_version = {SCHEMA_VERSION};"
      ))?;
    }
    Ok(Some(conn))
  }

  /// Load pre-extracted entries whose stored stamp matches `wanted`.
  /// Uses a single sequential scan for bulk loads (cold start / post-idle) and point lookups for small batches.
  pub(super) fn load_matching(&self, wanted: &[(&str, Stamp)]) -> HashMap<String, Entry> {
    if wanted.is_empty() {
      return HashMap::new();
    }
    let Ok(Some(conn)) = self.open(false) else { return HashMap::new() };
    let mut raw_hits: Vec<(String, Stamp, i64, Vec<u8>)> = Vec::new();
    if wanted.len() >= 64 {
      let want_map: HashMap<&str, Stamp> = wanted.iter().copied().collect();
      let Ok(mut stmt) = conn.prepare("SELECT id, mtime_secs, mtime_nanos, stamp_ver, codec, blob FROM doc") else {
        return HashMap::new();
      };
      let Ok(mut rows) = stmt.query([]) else { return HashMap::new() };
      while let Ok(Some(row)) = rows.next() {
        let Ok(id_ref) = row.get_ref(0) else { continue };
        let Ok(id) = id_ref.as_str() else { continue };
        let Some(&expected) = want_map.get(id) else { continue };
        let stored_stamp = stamp_from_cols(row.get(1).ok().flatten(), row.get(2).ok().flatten(), row.get(3).unwrap_or(0));
        if stored_stamp != expected {
          continue;
        }
        let Ok(codec) = row.get::<_, i64>(4) else { continue };
        let Ok(blob) = row.get::<_, Vec<u8>>(5) else { continue };
        raw_hits.push((id.to_owned(), expected, codec, blob));
      }
    } else {
      let Ok(mut stmt) = conn.prepare("SELECT mtime_secs, mtime_nanos, stamp_ver, codec, blob FROM doc WHERE id = ?1") else {
        return HashMap::new();
      };
      for &(id, expected) in wanted {
        let found = stmt
          .query_row([id], |row| {
            Ok((
              row.get::<_, Option<i64>>(0)?,
              row.get::<_, Option<i64>>(1)?,
              row.get::<_, i64>(2)?,
              row.get::<_, i64>(3)?,
              row.get::<_, Vec<u8>>(4)?,
            ))
          })
          .optional()
          .ok()
          .flatten();
        if let Some((secs, nanos, ver, codec, blob)) = found
          && stamp_from_cols(secs, nanos, ver) == expected
        {
          raw_hits.push((id.to_owned(), expected, codec, blob));
        }
      }
    }
    drop(conn);
    decode_parallel(raw_hits)
  }

  /// Persist newly extracted entries and optionally prune session ids no longer present in the store.
  pub(super) fn upsert_and_prune(&self, entries: &[(String, Arc<Entry>)], present: Option<&HashSet<String>>) {
    if entries.is_empty() && present.is_none() {
      return;
    }
    let Ok(Some(mut conn)) = self.open(true) else { return };
    // Pre-encode and compress outside the SQLite write transaction to keep the write lock minimal.
    let refs: Vec<(&str, &Entry)> = entries.iter().map(|(id, e)| (id.as_str(), e.as_ref())).collect();
    let encoded: Vec<EncodedRow<'_>> = encode_parallel(&refs);
    let Ok(tx) = conn.transaction() else { return };
    if !encoded.is_empty() {
      let Ok(mut stmt) = tx.prepare(
        "INSERT INTO doc (id, mtime_secs, mtime_nanos, stamp_ver, codec, blob) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET mtime_secs = excluded.mtime_secs, mtime_nanos = excluded.mtime_nanos,
         stamp_ver = excluded.stamp_ver, codec = excluded.codec, blob = excluded.blob",
      ) else {
        return;
      };
      for (id, secs, nanos, ver, codec, blob) in &encoded {
        let _ = stmt.execute(params![id, secs, nanos, ver, codec, blob]);
      }
    }
    if let Some(present) = present {
      let existing: Vec<String> = tx
        .prepare("SELECT id FROM doc")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>())
        .unwrap_or_default();
      if let Ok(mut del) = tx.prepare("DELETE FROM doc WHERE id = ?1") {
        for id in existing {
          if !present.contains(&id) {
            let _ = del.execute([id]);
          }
        }
      }
    }
    let _ = tx.commit();
  }
}

fn stamp_to_cols(stamp: Stamp) -> (Option<i64>, Option<i64>, i64) {
  let (secs, nanos) = match stamp.0 {
    None => (None, None),
    Some(time) => match time.duration_since(UNIX_EPOCH) {
      Ok(d) => (i64::try_from(d.as_secs()).ok(), Some(i64::from(d.subsec_nanos()))),
      Err(err) => {
        let d = err.duration();
        let s = i64::try_from(d.as_secs()).ok().map(|v| -v);
        (s, Some(-i64::from(d.subsec_nanos())))
      }
    },
  };
  (secs, nanos, stamp.1 as i64)
}

fn stamp_from_cols(secs: Option<i64>, nanos: Option<i64>, ver: i64) -> Stamp {
  let time = match (secs, nanos) {
    (Some(s), Some(n)) if s >= 0 && n >= 0 => UNIX_EPOCH.checked_add(Duration::new(s as u64, n as u32)),
    (Some(s), Some(n)) => UNIX_EPOCH.checked_sub(Duration::new(s.unsigned_abs(), n.unsigned_abs() as u32)),
    _ => None,
  };
  (time, ver as u64)
}

fn encode_parallel<'a>(entries: &[(&'a str, &Entry)]) -> Vec<EncodedRow<'a>> {
  let encode_batch = |batch: &[(&'a str, &Entry)]| {
    let mut compressor: Option<zstd::bulk::Compressor<'static>> = None;
    let mut raw = Vec::new();
    let mut out = Vec::with_capacity(batch.len());
    for &(id, entry) in batch {
      raw.clear();
      encode_entry(entry, &mut raw);
      let (codec, payload) = if raw.len() >= COMPRESS_AT {
        let comp = match &mut compressor {
          Some(c) => Some(c),
          None => {
            compressor = zstd::bulk::Compressor::new(ZSTD_LEVEL).ok();
            compressor.as_mut()
          }
        };
        if let Some(c) = comp
          && let Ok(compressed) = c.compress(&raw)
          && compressed.len() < raw.len()
        {
          (1i64, compressed)
        } else {
          (0i64, raw.clone())
        }
      } else {
        (0i64, raw.clone())
      };
      let (secs, nanos, ver) = stamp_to_cols(entry.stamp);
      out.push((id, secs, nanos, ver, codec, payload));
    }
    out
  };
  if entries.len() < 64 {
    return encode_batch(entries);
  }
  let workers = entries.len().div_ceil(64).min(8).min(std::thread::available_parallelism().map_or(1, |n| n.get()));
  if workers <= 1 {
    return encode_batch(entries);
  }
  std::thread::scope(|scope| {
    let mut chunks = entries.chunks(entries.len().div_ceil(workers));
    let first = chunks.next().unwrap_or_default();
    let jobs: Vec<_> = chunks.map(|c| scope.spawn(move || encode_batch(c))).collect();
    let mut out = encode_batch(first);
    for job in jobs {
      if let Ok(part) = job.join() {
        out.extend(part);
      }
    }
    out
  })
}

fn decode_parallel(raw_hits: Vec<(String, Stamp, i64, Vec<u8>)>) -> HashMap<String, Entry> {
  let decode_batch = |batch: &[(String, Stamp, i64, Vec<u8>)]| {
    let mut decompressor: Option<zstd::bulk::Decompressor<'static>> = None;
    let mut scratch = Vec::new();
    let mut out = Vec::with_capacity(batch.len());
    for (id, stamp, codec, blob) in batch {
      let bytes: &[u8] = match *codec {
        0 => blob.as_slice(),
        1 => {
          scratch.clear();
          let ok = match zstd::zstd_safe::get_frame_content_size(blob) {
            Ok(Some(size)) if size <= ZSTD_BULK_LIMIT => {
              let cap = usize::try_from(size).unwrap_or(0);
              scratch.reserve(cap);
              if decompressor.is_none() {
                decompressor = zstd::bulk::Decompressor::new().ok();
              }
              decompressor.as_mut().is_some_and(|d| d.decompress_to_buffer(blob, &mut scratch).is_ok())
            }
            _ => zstd::stream::copy_decode(blob.as_slice(), &mut scratch).is_ok(),
          };
          if !ok {
            continue;
          }
          scratch.as_slice()
        }
        _ => continue,
      };
      if let Ok(entry) = decode_entry(*stamp, bytes) {
        out.push((id.clone(), entry));
      }
    }
    out
  };
  if raw_hits.len() < 64 {
    return decode_batch(&raw_hits).into_iter().collect();
  }
  let workers = raw_hits.len().div_ceil(64).min(8).min(std::thread::available_parallelism().map_or(1, |n| n.get()));
  if workers <= 1 {
    return decode_batch(&raw_hits).into_iter().collect();
  }
  std::thread::scope(|scope| {
    let mut chunks = raw_hits.chunks(raw_hits.len().div_ceil(workers));
    let first = chunks.next().unwrap_or_default();
    let jobs: Vec<_> = chunks.map(|c| scope.spawn(move || decode_batch(c))).collect();
    let mut map = HashMap::with_capacity(raw_hits.len());
    for (id, entry) in decode_batch(first) {
      map.insert(id, entry);
    }
    for job in jobs {
      if let Ok(part) = job.join() {
        for (id, entry) in part {
          map.insert(id, entry);
        }
      }
    }
    map
  })
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
  loop {
    let byte = (value & 0x7f) as u8;
    value >>= 7;
    if value == 0 {
      out.push(byte);
      return;
    }
    out.push(byte | 0x80);
  }
}

fn read_varint(input: &mut &[u8]) -> Result<u64> {
  let mut result = 0u64;
  let mut shift = 0u32;
  loop {
    let Some((&byte, rest)) = input.split_first() else { return Err(anyhow!("truncated varint")) };
    *input = rest;
    result |= u64::from(byte & 0x7f).checked_shl(shift).ok_or_else(|| anyhow!("varint overflow"))?;
    if byte & 0x80 == 0 {
      return Ok(result);
    }
    shift += 7;
    if shift >= 64 {
      return Err(anyhow!("varint too long"));
    }
  }
}

fn push_str(out: &mut Vec<u8>, s: &str) {
  push_varint(out, s.len() as u64);
  out.extend_from_slice(s.as_bytes());
}

fn read_str(input: &mut &[u8]) -> Result<String> {
  let len = usize::try_from(read_varint(input)?)?;
  if input.len() < len {
    return Err(anyhow!("truncated string"));
  }
  let (head, rest) = input.split_at(len);
  *input = rest;
  Ok(std::str::from_utf8(head)?.to_owned())
}

fn encode_entry(entry: &Entry, out: &mut Vec<u8>) {
  out.push(BLOB_FORMAT_VERSION);
  push_str(out, &entry.title);
  push_varint(out, entry.messages.len() as u64);
  for ((msg, &turn), &src) in entry.messages.iter().zip(&entry.turns).zip(&entry.sources) {
    push_varint(out, u64::from(turn));
    let kind = match src {
      SearchSource::User => 0u8,
      SearchSource::Reply => 1u8,
      SearchSource::Tool => 2u8,
    };
    out.push(kind);
    push_str(out, msg);
  }
  push_varint(out, entry.tools.len() as u64);
  for (turn, tool) in &entry.tools {
    push_varint(out, u64::from(*turn));
    push_str(out, tool);
  }
}

fn decode_entry(stamp: Stamp, mut input: &[u8]) -> Result<Entry> {
  let Some((&version, rest)) = input.split_first() else { return Err(anyhow!("empty blob")) };
  if version != BLOB_FORMAT_VERSION {
    return Err(anyhow!("unsupported blob version {version}"));
  }
  input = rest;
  let title = read_str(&mut input)?;
  let msg_count = usize::try_from(read_varint(&mut input)?)?;
  let mut messages = Vec::with_capacity(msg_count);
  let mut folded = Vec::with_capacity(msg_count);
  let mut turns = Vec::with_capacity(msg_count);
  let mut sources = Vec::with_capacity(msg_count);
  for _ in 0..msg_count {
    let turn = u32::try_from(read_varint(&mut input)?)?;
    let Some((&kind, rest)) = input.split_first() else { return Err(anyhow!("truncated source")) };
    input = rest;
    let source = match kind {
      0 => SearchSource::User,
      1 => SearchSource::Reply,
      2 => SearchSource::Tool,
      other => return Err(anyhow!("unknown source {other}")),
    };
    let message = read_str(&mut input)?;
    folded.push(fold(&message));
    messages.push(message);
    turns.push(turn);
    sources.push(source);
  }
  let tool_count = usize::try_from(read_varint(&mut input)?)?;
  let mut tools = Vec::with_capacity(tool_count);
  for _ in 0..tool_count {
    let turn = u32::try_from(read_varint(&mut input)?)?;
    tools.push((turn, read_str(&mut input)?));
  }
  Ok(Entry::from_parts(stamp, title, messages, folded, turns, sources, tools))
}
