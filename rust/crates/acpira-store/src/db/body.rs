//! Session bodies as rows, split at the record's own boundaries: the record head, each turn's head, each agent block, and
//! the same again per subagent. A save hashes the pieces it is handed against the hashes it last wrote and touches only
//! the rows that differ, so a streaming reply costs its tail and a finished subagent costs nothing.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::Value;

use super::super::record::{RecordParts, SessionRecord, TurnPart, row_hash};
pub use super::super::record::RowHash;

const ROOT: i64 = -1;
const HEADER: i64 = -1;
/// Smaller rows stay plain: compressing them saves little and every read pays for it
const COMPRESS_AT: usize = 4 * 1024;
const ZSTD_LEVEL: i32 = 3;
/// Limit allocations based solely on the frame header. Larger rows still decode as a stream.
const ZSTD_BULK_LIMIT: u64 = 16 * 1024 * 1024;

fn hash_of(raw: &[u8]) -> RowHash {
  row_hash(raw)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ItemKey {
  subagent: i64,
  turn: i64,
  block: i64,
}

struct BodyRow {
  key: ItemKey,
  value: Value,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SaveStats {
  pub rows: u64,
  pub changed: u64,
  pub deleted: u64,
  pub payload_bytes: u64,
  pub summary_changed: bool,
}

/// What one store remembers of a session's rows between saves, so a save reads nothing back. Dropped whenever the rows
/// may have changed behind it (a load, a copy, a revert): the next save then reads the hashes once
#[derive(Default)]
pub struct SaveCache {
  loaded: bool,
  /// `PRAGMA data_version` at the last save: it moves when another connection (another engine) commits, and what this
  /// cache says about the rows is then no longer known to be true
  version: Option<i64>,
  rows: HashMap<ItemKey, RowHash>,
  summary: String,
  /// Subagent id → (its position, the stamp of the transcript stored for it)
  subagents: HashMap<String, (i64, u64)>,
}

impl SaveCache {
  /// The record head as last written, by its hash
  pub fn head(&self) -> Option<RowHash> {
    self.rows.get(&ItemKey { subagent: ROOT, turn: HEADER, block: HEADER }).copied()
  }

  /// The subagent transcripts a source may leave out of its next `record_parts`
  pub fn known(&self) -> HashMap<String, u64> {
    if !self.loaded {
      return HashMap::new();
    }
    self.subagents.iter().filter(|(_, (_, stamp))| *stamp != 0).map(|(id, (_, stamp))| (id.clone(), *stamp)).collect()
  }
}

pub enum Saved {
  Done(SaveStats),
  /// A subagent came without its turns but is not where the stored rows have it: ask the source for everything
  NeedsFull,
}

/// Save one body and its catalogue summary in one transaction. Hashes cover the uncompressed JSON, so compression and
/// page layout never make an unchanged row look dirty
pub(super) fn save(connection: &mut Connection, id: &str, parts: &RecordParts, cache: &mut SaveCache) -> Result<Saved> {
  save_with_fork_seed(connection, id, parts, cache, None)
}

/// `save`, optionally seeding a brand-new fork's `item` rows directly from a database-backed parent (`source_id`) in
/// SQLite via `INSERT INTO item ... SELECT` so inherited large blocks reuse their existing zstd payloads and hashes
pub(super) fn save_with_fork_seed(
  connection: &mut Connection,
  id: &str,
  parts: &RecordParts,
  cache: &mut SaveCache,
  fork_seed: Option<(&str, &[usize])>,
) -> Result<Saved> {
  use rusqlite::OptionalExtension;
  let version: i64 = connection.query_row("PRAGMA data_version", [], |row| row.get(0))?;
  if cache.version != Some(version) {
    cache.loaded = false;
    cache.version = Some(version);
  }
  let can_seed_from = if !cache.loaded
    && let Some((source_id, _)) = fork_seed
    && source_id != id
  {
    let parent_in_db = connection
      .prepare("SELECT body FROM session WHERE id = ?1")?
      .query_row([source_id], |row| row.get::<_, String>(0))
      .optional()?
      .is_some_and(|b| b == "db");
    let target_empty = parent_in_db
      && connection
        .prepare("SELECT 1 FROM item WHERE session_id = ?1 LIMIT 1")?
        .query_row([id], |_| Ok(()))
        .optional()?
        .is_none();
    target_empty
  } else {
    false
  };
  if !cache.loaded && !can_seed_from {
    let mut statement = connection.prepare("SELECT subagent, turn, block, hash FROM item WHERE session_id = ?1")?;
    cache.rows = statement
      .query_map([id], |row| {
        let key = ItemKey { subagent: row.get(0)?, turn: row.get(1)?, block: row.get(2)? };
        // An older build's hash keeps the row known so this save can rewrite it.
        Ok((key, read_hash(row, 3)?.unwrap_or_default()))
      })?
      .collect::<rusqlite::Result<_>>()?;
    cache.summary.clear();
    cache.subagents.clear();
    cache.loaded = true;
  }
  for (index, subagent) in parts.subagents.iter().enumerate() {
    if subagent.turns.is_none() && cache.subagents.get(&subagent.id).map(|(at, _)| *at) != Some(index as i64) {
      return Ok(Saved::NeedsFull);
    }
  }
  let summary = serde_json::to_string(&parts.summary)?;
  let summary_changed = summary != cache.summary;
  let tx = connection.transaction()?;
  // The catalogue row comes first: the item rows refer to it. A session that is saved is listed: a mark left by a
  // reconcile that missed its file goes, or the search would skip the body until the next reconcile
  if summary_changed || can_seed_from {
    tx.execute(
      "INSERT INTO session (id, summary, body) VALUES (?1, ?2, 'db')
       ON CONFLICT(id) DO UPDATE SET summary = excluded.summary, body = 'db', trashed_at = NULL",
      params![id, summary],
    )?;
  }
  let mut seeded_rows: u64 = 0;
  if can_seed_from && let Some((source_id, subagent_sources)) = fork_seed {
    let max_root_turns = parts.turns.len() as i64;
    if max_root_turns > 0 {
      seeded_rows += tx.execute(
        "INSERT OR IGNORE INTO item (session_id, subagent, turn, block, codec, hash, payload)
         SELECT ?2, -1, turn, block, codec, hash, payload
         FROM item
         WHERE session_id = ?1 AND subagent = -1 AND turn >= 0 AND turn < ?3",
        params![source_id, id, max_root_turns],
      )? as u64;
    }
    if !subagent_sources.is_empty() {
      let mut copy_sub = tx.prepare(
        "INSERT OR IGNORE INTO item (session_id, subagent, turn, block, codec, hash, payload)
         SELECT ?2, ?4, turn, block, codec, hash, payload
         FROM item
         WHERE session_id = ?1 AND subagent = ?3",
      )?;
      for (dst_idx, &src_idx) in subagent_sources.iter().enumerate() {
        seeded_rows += copy_sub.execute(params![source_id, id, src_idx as i64, dst_idx as i64])? as u64;
      }
    }
    let mut statement = tx.prepare("SELECT subagent, turn, block, hash FROM item WHERE session_id = ?1")?;
    cache.rows = statement
      .query_map([id], |row| {
        let key = ItemKey { subagent: row.get(0)?, turn: row.get(1)?, block: row.get(2)? };
        Ok((key, read_hash(row, 3)?.unwrap_or_default()))
      })?
      .collect::<rusqlite::Result<_>>()?;
    cache.summary.clear();
    cache.subagents.clear();
    cache.loaded = true;
  }
  let mut stats = SaveStats { summary_changed: summary_changed || can_seed_from, changed: seeded_rows, ..Default::default() };
  let mut written: Vec<(ItemKey, RowHash)> = vec![];
  {
    let mut upsert = None;
    let mut compression = None;
    let mut put = |key: ItemKey, raw: &[u8], precomputed: Option<RowHash>| -> Result<()> {
      if raw.is_empty() {
        return Err(anyhow!("session {id}: a record piece did not serialize ({key:?})"));
      }
      stats.rows += 1;
      let hash = precomputed.unwrap_or_else(|| hash_of(raw));
      if cache.rows.get(&key) == Some(&hash) {
        return Ok(());
      }
      let (codec, payload) = if raw.len() < COMPRESS_AT {
        (0, raw)
      } else {
        let (compressor, compressed) = match &mut compression {
          Some(state) => state,
          empty => empty.insert((zstd::bulk::Compressor::new(ZSTD_LEVEL)?, Vec::new())),
        };
        compressed.clear();
        compressed.try_reserve_exact(zstd::zstd_safe::compress_bound(raw.len()))?;
        compressor.compress_to_buffer(raw, compressed)?;
        if compressed.len() < raw.len() { (1, compressed.as_slice()) } else { (0, raw) }
      };
      stats.changed += 1;
      stats.payload_bytes += payload.len() as u64;
      let upsert = match &mut upsert {
        Some(statement) => statement,
        empty => empty.insert(tx.prepare(
          "INSERT INTO item (session_id, subagent, turn, block, codec, payload, hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
           ON CONFLICT(session_id, subagent, turn, block) DO UPDATE SET codec = excluded.codec, payload = excluded.payload, hash = excluded.hash",
        )?),
      };
      upsert.execute(params![id, key.subagent, key.turn, key.block, codec, payload, hash.as_slice()])?;
      written.push((key, hash));
      Ok(())
    };
    put(ItemKey { subagent: ROOT, turn: HEADER, block: HEADER }, &parts.head, None)?;
    put_turns(ROOT, parts.turns.iter().map(AsRef::as_ref), &mut put)?;
    for (index, subagent) in parts.subagents.iter().enumerate() {
      put(ItemKey { subagent: index as i64, turn: HEADER, block: HEADER }, &subagent.head, None)?;
      if let Some(turns) = &subagent.turns {
        put_turns(index as i64, turns.iter(), &mut put)?;
      }
    }
  }
  let gone: Vec<ItemKey> = cache.rows.keys().filter(|key| !keeps_row(parts, key)).copied().collect();
  if !gone.is_empty() {
    let mut delete = tx.prepare("DELETE FROM item WHERE session_id = ?1 AND subagent = ?2 AND turn = ?3 AND block = ?4")?;
    for key in &gone {
      delete.execute(params![id, key.subagent, key.turn, key.block])?;
      stats.deleted += 1;
    }
  }
  if stats.changed + stats.deleted > 0 || summary_changed {
    tx.execute("UPDATE session SET revision = revision + 1 WHERE id = ?1", [id])?;
  }
  tx.commit()?;
  // The cache follows the database only once the transaction is in
  for key in &gone {
    cache.rows.remove(key);
  }
  cache.rows.extend(written);
  cache.summary = summary;
  cache.subagents = parts.subagents.iter().enumerate().map(|(index, subagent)| (subagent.id.clone(), (index as i64, subagent.stamp))).collect();
  Ok(Saved::Done(stats))
}

fn put_turns<'a>(
  subagent: i64,
  turns: impl Iterator<Item = &'a TurnPart>,
  put: &mut impl FnMut(ItemKey, &[u8], Option<RowHash>) -> Result<()>,
) -> Result<()> {
  for (turn, part) in turns.enumerate() {
    let turn = turn as i64;
    put(ItemKey { subagent, turn, block: HEADER }, &part.head, Some(part.head_hash))?;
    for (block, (raw, &hash)) in part.blocks.iter().zip(&part.block_hashes).enumerate() {
      put(ItemKey { subagent, turn, block: block as i64 }, raw, Some(hash))?;
    }
  }
  Ok(())
}

// Positions within a complete body are dense; a subagent omitted from this save keeps its stored turns.
fn keeps_row(parts: &RecordParts, key: &ItemKey) -> bool {
  let index = usize::try_from(key.turn).ok();
  let turn = if key.subagent == ROOT {
    index.and_then(|i| parts.turns.get(i)).map(AsRef::as_ref)
  } else {
    let Some(subagent) = usize::try_from(key.subagent).ok().and_then(|index| parts.subagents.get(index)) else { return false };
    let Some(turns) = &subagent.turns else { return true };
    index.and_then(|i| turns.get(i))
  };
  if key.turn == HEADER {
    return key.block == HEADER;
  }
  turn.is_some_and(|turn| key.block == HEADER || usize::try_from(key.block).is_ok_and(|index| index < turn.blocks.len()))
}

fn read_hash(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<RowHash>> {
  match row.get_ref(index)?.as_blob() {
    Ok(hash) => Ok(hash.try_into().ok()),
    // Keep rusqlite's conversion error for unexpected column contents.
    Err(_) => row.get::<_, Vec<u8>>(index).map(|hash| hash.as_slice().try_into().ok()),
  }
}

fn decoded(id: &str, codec: i64, payload: Vec<u8>, expected: Option<RowHash>, at: ItemKey, decompressor: &mut Option<zstd::bulk::Decompressor<'static>>) -> Result<Vec<u8>> {
  let raw = match codec {
    0 => payload,
    1 => match zstd::zstd_safe::get_frame_content_size(&payload) {
      Ok(Some(size)) if size <= ZSTD_BULK_LIMIT => {
        let decompressor = match decompressor {
          Some(decompressor) => decompressor,
          empty => empty.insert(zstd::bulk::Decompressor::new()?),
        };
        decompressor.decompress(&payload, usize::try_from(size)?)?
      }
      _ => zstd::stream::decode_all(payload.as_slice())?,
    },
    other => return Err(anyhow!("session {id}: unknown body codec {other}")),
  };
  if expected.is_some_and(|hash| hash_of(&raw) != hash) {
    return Err(anyhow!("session {id}: body row hash mismatch at {}/{}/{}", at.subagent, at.turn, at.block));
  }
  Ok(raw)
}

/// (subagent, turn, block, the row's JSON)
type StoredRow = (i64, i64, i64, Vec<u8>);
/// A turn's head and its blocks
type StoredTurn = (Vec<u8>, Vec<Vec<u8>>);

/// Every stored row of a session in record order, decoded; `main_only` leaves the subagents out
pub(super) fn rows(connection: &Connection, id: &str, main_only: bool) -> Result<Vec<StoredRow>> {
  let sql = if main_only {
    "SELECT subagent, turn, block, codec, payload, hash FROM item WHERE session_id = ?1 AND subagent = -1 ORDER BY turn, block"
  } else {
    "SELECT subagent, turn, block, codec, payload, hash FROM item WHERE session_id = ?1 ORDER BY subagent, turn, block"
  };
  let mut statement = connection.prepare(sql)?;
  let stored = statement
    .query_map([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, read_hash(row, 5)?)))?
    .collect::<rusqlite::Result<Vec<_>>>()?;
  let mut decompressor = None;
  stored
    .into_iter()
    .map(|(subagent, turn, block, codec, payload, expected)| {
      let raw = decoded(id, codec, payload, expected, ItemKey { subagent, turn, block }, &mut decompressor)?;
      Ok((subagent, turn, block, raw))
    })
    .collect()
}

/// Visit each decoded row payload of a session without hashing, ordering or splicing into one JSON document.
/// Stops early as soon as `visit` returns `ControlFlow::Break(())`.
pub(super) fn visit_rows(
  connection: &Connection,
  id: &str,
  decompressor: &mut Option<zstd::bulk::Decompressor<'static>>,
  scratch: &mut Vec<u8>,
  mut visit: impl FnMut(&[u8]) -> std::ops::ControlFlow<()>,
) -> Result<()> {
  let mut statement = connection.prepare("SELECT codec, payload FROM item WHERE session_id = ?1")?;
  let mut rows = statement.query([id])?;
  while let Some(row) = rows.next()? {
    let codec: i64 = row.get(0)?;
    let payload = row.get_ref(1)?.as_blob().map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Blob, Box::new(e)))?;
    let slice: &[u8] = match codec {
      0 => payload,
      1 => {
        scratch.clear();
        match zstd::zstd_safe::get_frame_content_size(payload) {
          Ok(Some(size)) if size <= ZSTD_BULK_LIMIT => {
            let cap = usize::try_from(size)?;
            scratch.reserve(cap);
            let dec = match &mut *decompressor {
              Some(dec) => dec,
              empty => empty.insert(zstd::bulk::Decompressor::new()?),
            };
            dec.decompress_to_buffer(payload, scratch)?;
          }
          _ => {
            zstd::stream::copy_decode(payload, &mut *scratch)?;
          }
        }
        scratch.as_slice()
      }
      other => return Err(anyhow!("session {id}: unknown body codec {other}")),
    };
    if visit(slice).is_break() {
      break;
    }
  }
  Ok(())
}

/// Stream root rows (`subagent = -1`) in `(turn, block)` order without hashing or JSON splicing.
/// Reuses `decompressor` and `scratch` across sessions on a dedicated read-only connection.
/// Returns `Ok(false)` if the record header row is missing.
pub(super) fn stream_root_rows(
  connection: &Connection,
  id: &str,
  decompressor: &mut Option<zstd::bulk::Decompressor<'static>>,
  scratch: &mut Vec<u8>,
  mut visit: impl FnMut(i64, i64, &[u8]) -> Result<()>,
) -> Result<bool> {
  let mut statement = connection.prepare(
    "SELECT turn, block, codec, payload FROM item WHERE session_id = ?1 AND subagent = -1 ORDER BY turn, block",
  )?;
  let mut rows = statement.query([id])?;
  let mut saw_head = false;
  while let Some(row) = rows.next()? {
    let turn: i64 = row.get(0)?;
    let block: i64 = row.get(1)?;
    let codec: i64 = row.get(2)?;
    let payload = row.get_ref(3)?.as_blob().map_err(|e| rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Blob, Box::new(e)))?;
    let slice: &[u8] = match codec {
      0 => payload,
      1 => {
        scratch.clear();
        match zstd::zstd_safe::get_frame_content_size(payload) {
          Ok(Some(size)) if size <= ZSTD_BULK_LIMIT => {
            let cap = usize::try_from(size)?;
            scratch.reserve(cap);
            let dec = match &mut *decompressor {
              Some(dec) => dec,
              empty => empty.insert(zstd::bulk::Decompressor::new()?),
            };
            dec.decompress_to_buffer(payload, scratch)?;
          }
          _ => {
            zstd::stream::copy_decode(payload, &mut *scratch)?;
          }
        }
        scratch.as_slice()
      }
      other => return Err(anyhow!("session {id}: unknown body codec {other}")),
    };
    if turn == HEADER && block == HEADER {
      saw_head = true;
    }
    visit(turn, block, slice)?;
  }
  Ok(saw_head)
}

/// The record head alone (controls, commands, title): what most readers of a record want, at the cost of one row
pub(super) fn head(connection: &Connection, id: &str) -> Result<Option<Vec<u8>>> {
  use rusqlite::OptionalExtension;
  let row = connection
    .prepare("SELECT codec, payload, hash FROM item WHERE session_id = ?1 AND subagent = -1 AND turn = -1 AND block = -1")?
    .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, read_hash(row, 2)?)))
    .optional()?;
  row.map(|(codec, payload, expected)| decoded(id, codec, payload, expected, ItemKey { subagent: ROOT, turn: HEADER, block: HEADER }, &mut None))
    .transpose()
}

/// The whole record as JSON text, spliced from the stored pieces without building a value tree: what a typed load, the
/// search and the Storage tab parse or scan. `main_only` leaves the subagents' rows out (their list stays empty).
/// None when a head does not carry exactly one empty array to splice into; `load` then joins the rows as values
pub(super) fn raw(connection: &Connection, id: &str, main_only: bool) -> Result<Option<Vec<u8>>> {
  let stored = rows(connection, id, main_only)?;
  let mut root: Option<Vec<u8>> = None;
  // (subagent, its head, its turns as (head, blocks)); the root's turns sit under ROOT
  let mut groups: Vec<(i64, Option<Vec<u8>>, Vec<StoredTurn>)> = vec![];
  for (subagent, turn, block, raw) in stored {
    if subagent == ROOT && turn == HEADER {
      root = Some(raw);
      continue;
    }
    if groups.last().is_none_or(|group| group.0 != subagent) {
      groups.push((subagent, None, vec![]));
    }
    let Some(group) = groups.last_mut() else { continue };
    if turn == HEADER {
      group.1 = Some(raw);
    } else if block == HEADER {
      if turn != group.2.len() as i64 {
        return Err(anyhow!("session {id}: turn {turn} is out of order"));
      }
      group.2.push((raw, vec![]));
    } else {
      let at = group.2.len() as i64 - 1;
      match group.2.last_mut() {
        Some((_, blocks)) if turn == at => blocks.push(raw),
        _ => return Err(anyhow!("session {id}: turn {turn} header is missing")),
      }
    }
  }
  let root = root.ok_or_else(|| anyhow!("session {id}: record header is missing"))?;
  let mut main: Vec<&[u8]> = vec![];
  let mut subagents: Vec<&[u8]> = vec![];
  for (subagent, head, turns) in &groups {
    let slices = if *subagent == ROOT { &mut main } else { &mut subagents };
    if !slices.is_empty() {
      slices.push(b",");
    }
    let first = slices.len();
    let Some(()) = turn_slices(slices, turns) else { return Ok(None) };
    if *subagent != ROOT {
      let head = head.as_ref().ok_or_else(|| anyhow!("session {id}: subagent header is missing"))?;
      let Some(at) = find_array(head, TURNS) else { return Ok(None) };
      slices.insert(first, &head[..at]);
      slices.push(&head[at..]);
    }
  }
  if subagents.is_empty() { splice(&root, [(TURNS, &main)]) } else { splice(&root, [(TURNS, &main), (SUBAGENTS, &subagents)]) }
}

const TURNS: &[u8] = b"\"turns\":[]";
const SUBAGENTS: &[u8] = b"\"subagents\":[]";
const BLOCKS: &[u8] = b"\"blocks\":[]";

/// Find the insertion point only when there is exactly one marker, including any in nested objects.
fn find_array(head: &[u8], marker: &[u8]) -> Option<usize> {
  let offset = marker.len() - 1;
  let mut matches = head.get(offset..)?.iter().enumerate().filter_map(|(start, &byte)| {
    // The closing bracket is a cheaper candidate check than comparing the marker at every byte.
    (byte == b']' && head[start..].starts_with(marker)).then_some(start + offset)
  });
  let at = matches.next()?;
  matches.next().is_none().then_some(at)
}

/// Plan the turn and block splices with borrowed slices so nested bodies are copied only into the final output.
fn turn_slices<'a>(slices: &mut Vec<&'a [u8]>, turns: &'a [StoredTurn]) -> Option<()> {
  for (index, (head, blocks)) in turns.iter().enumerate() {
    if index != 0 {
      slices.push(b",");
    }
    if blocks.is_empty() {
      slices.push(head);
      continue;
    }
    let at = find_array(head, BLOCKS)?;
    slices.push(&head[..at]);
    for (index, block) in blocks.iter().enumerate() {
      if index != 0 {
        slices.push(b",");
      }
      slices.push(block);
    }
    slices.push(&head[at..]);
  }
  Some(())
}

fn splice<const N: usize>(head: &[u8], fills: [(&[u8], &[&[u8]]); N]) -> Result<Option<Vec<u8>>> {
  let mut places = [(0, &[][..]); N];
  for (place, (marker, slices)) in places.iter_mut().zip(fills) {
    let Some(at) = find_array(head, marker) else { return Ok(None) };
    *place = (at, slices);
  }
  places.sort_unstable_by_key(|place| place.0);
  let capacity = places
    .iter()
    .flat_map(|(_, slices)| *slices)
    .try_fold(head.len(), |size, slice| size.checked_add(slice.len()))
    .ok_or_else(|| anyhow!("record JSON is too large"))?;
  let mut out = Vec::new();
  out.try_reserve_exact(capacity)?;
  let mut from = 0;
  for (at, slices) in places {
    out.extend_from_slice(&head[from..at]);
    for slice in slices {
      out.extend_from_slice(slice);
    }
    from = at;
  }
  out.extend_from_slice(&head[from..]);
  Ok(Some(out))
}

pub(super) fn load(connection: &Connection, id: &str) -> Result<SessionRecord> {
  let record: SessionRecord = match raw(connection, id, false)? {
    Some(raw) => serde_json::from_slice(&raw)?,
    None => {
      let items = rows(connection, id, false)?
        .into_iter()
        .map(|(subagent, turn, block, raw)| Ok(BodyRow { key: ItemKey { subagent, turn, block }, value: serde_json::from_slice(&raw)? }))
        .collect::<Result<Vec<_>>>()?;
      join(id, items)?
    }
  };
  if record.id != id {
    return Err(anyhow!("session {id}: body holds session {}", record.id));
  }
  Ok(record)
}

/// Load only the prefix up to `max_turn` (inclusive) and subagents whose `turnIndex <= max_turn`, returning the
/// Read only root turns up to `max_turn` (inclusive) and subagents whose `turnIndex <= max_turn` in one snapshot,
/// returning `(record, retained_subagent_indices, has_more_root_turns)`.
pub(super) fn load_up_to(connection: &Connection, id: &str, max_turn: usize) -> Result<(SessionRecord, Vec<usize>, bool)> {
  use rusqlite::OptionalExtension;
  #[derive(serde::Deserialize)]
  #[serde(rename_all = "camelCase")]
  struct SubTurnHead {
    #[serde(default)]
    turn_index: u64,
  }
  let max_t = i64::try_from(max_turn).unwrap_or(i64::MAX);
  let mut decompressor = None;
  let mut stored: Vec<StoredRow> = Vec::new();
  let has_more_turns: bool = connection
    .prepare("SELECT 1 FROM item WHERE session_id = ?1 AND subagent = -1 AND turn > ?2 LIMIT 1")?
    .query_row(params![id, max_t], |_| Ok(true))
    .optional()?
    .unwrap_or(false);
  {
    let mut stmt = connection.prepare(
      "SELECT subagent, turn, block, codec, payload, hash FROM item WHERE session_id = ?1 AND subagent = -1 AND turn <= ?2 ORDER BY turn, block",
    )?;
    let rows = stmt
      .query_map(params![id, max_t], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, read_hash(row, 5)?)))?
      .collect::<rusqlite::Result<Vec<_>>>()?;
    for (subagent, turn, block, codec, payload, expected) in rows {
      let raw = decoded(id, codec, payload, expected, ItemKey { subagent, turn, block }, &mut decompressor)?;
      stored.push((subagent, turn, block, raw));
    }
  }
  let mut kept_sub_indices: Vec<usize> = Vec::new();
  {
    let mut head_stmt = connection.prepare(
      "SELECT subagent, codec, payload, hash FROM item WHERE session_id = ?1 AND subagent >= 0 AND turn = -1 AND block = -1 ORDER BY subagent",
    )?;
    let sub_heads = head_stmt
      .query_map([id], |row| Ok((row.get::<_, i64>(0)?, row.get(1)?, row.get(2)?, read_hash(row, 3)?)))?
      .collect::<rusqlite::Result<Vec<_>>>()?;
    if !sub_heads.is_empty() {
      let mut sub_turns_stmt = connection.prepare(
        "SELECT turn, block, codec, payload, hash FROM item WHERE session_id = ?1 AND subagent = ?2 AND turn >= 0 ORDER BY turn, block",
      )?;
      for (sub_idx, codec, payload, expected) in sub_heads {
        let head_raw = decoded(id, codec, payload, expected, ItemKey { subagent: sub_idx, turn: HEADER, block: HEADER }, &mut decompressor)?;
        let within = serde_json::from_slice::<SubTurnHead>(&head_raw).is_ok_and(|h| h.turn_index as usize <= max_turn);
        if !within {
          continue;
        }
        if let Ok(idx) = usize::try_from(sub_idx) {
          kept_sub_indices.push(idx);
        }
        stored.push((sub_idx, HEADER, HEADER, head_raw));
        let sub_rows = sub_turns_stmt
          .query_map(params![id, sub_idx], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, read_hash(row, 4)?)))?
          .collect::<rusqlite::Result<Vec<_>>>()?;
        for (turn, block, c, p, exp) in sub_rows {
          let raw = decoded(id, c, p, exp, ItemKey { subagent: sub_idx, turn, block }, &mut decompressor)?;
          stored.push((sub_idx, turn, block, raw));
        }
      }
    }
  }
  let items = stored
    .into_iter()
    .map(|(subagent, turn, block, raw)| Ok(BodyRow { key: ItemKey { subagent, turn, block }, value: serde_json::from_slice(&raw)? }))
    .collect::<Result<Vec<_>>>()?;
  let record = join(id, items)?;
  Ok((record, kept_sub_indices, has_more_turns))
}

#[derive(Default)]
struct TurnParts {
  head: Option<Value>,
  blocks: BTreeMap<i64, Value>,
}

#[derive(Default)]
struct SubagentParts {
  head: Option<Value>,
  turns: BTreeMap<i64, TurnParts>,
}

fn join(id: &str, rows: Vec<BodyRow>) -> Result<SessionRecord> {
  let mut root = None;
  let mut turns: BTreeMap<i64, TurnParts> = BTreeMap::new();
  let mut subagents: BTreeMap<i64, SubagentParts> = BTreeMap::new();
  for row in rows {
    if row.key.turn == HEADER {
      if row.key.subagent == ROOT {
        root = Some(row.value);
      } else {
        subagents.entry(row.key.subagent).or_default().head = Some(row.value);
      }
      continue;
    }
    if row.key.subagent == ROOT {
      let turn = turns.entry(row.key.turn).or_default();
      if row.key.block == HEADER { turn.head = Some(row.value); } else { turn.blocks.insert(row.key.block, row.value); }
    } else {
      let turn = subagents.entry(row.key.subagent).or_default().turns.entry(row.key.turn).or_default();
      if row.key.block == HEADER { turn.head = Some(row.value); } else { turn.blocks.insert(row.key.block, row.value); }
    }
  }
  let mut root = root.ok_or_else(|| anyhow!("session {id}: record header is missing"))?;
  root.as_object_mut().ok_or_else(|| anyhow!("session {id}: record header is not an object"))?.insert("turns".into(), Value::Array(finish_turns(id, turns)?));
  if !subagents.is_empty() {
    let mut values = vec![];
    for (_, parts) in subagents {
      let mut head = parts.head.ok_or_else(|| anyhow!("session {id}: subagent header is missing"))?;
      head.as_object_mut().ok_or_else(|| anyhow!("session {id}: subagent header is not an object"))?.insert("turns".into(), Value::Array(finish_turns(id, parts.turns)?));
      values.push(head);
    }
    root.as_object_mut().ok_or_else(|| anyhow!("session {id}: record header is not an object"))?.insert("subagents".into(), Value::Array(values));
  }
  let record: SessionRecord = serde_json::from_value(root)?;
  if record.id != id {
    return Err(anyhow!("session {id}: body holds session {}", record.id));
  }
  Ok(record)
}

fn finish_turns(id: &str, turns: BTreeMap<i64, TurnParts>) -> Result<Vec<Value>> {
  turns
    .into_iter()
    .map(|(index, parts)| {
      let mut head = parts.head.ok_or_else(|| anyhow!("session {id}: turn {index} header is missing"))?;
      if head.get("role").and_then(Value::as_str) == Some("agent") {
        head.as_object_mut().ok_or_else(|| anyhow!("session {id}: turn {index} is not an object"))?.insert("blocks".into(), Value::Array(parts.blocks.into_values().collect()));
      }
      Ok(head)
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use std::io::Write;

  use super::*;
  use crate::db::SessionDb;
  use crate::record::RecordParts;
  use serde_json::json;

  pub(crate) fn record(id: &str) -> SessionRecord {
    serde_json::from_value(json!({
      "id": id,
      "agent": "claude",
      "cwd": "/w",
      "title": "body rows",
      "createdAt": "2026-01-01T00:00:00.000Z",
      "updatedAt": "2026-01-01T00:00:00.000Z",
      "controls": { "modes": [], "options": [] },
      "commands": [],
      "turns": [
        { "role": "user", "text": "read this" },
        { "role": "agent", "startedAt": 1, "blocks": [{ "type": "text", "markdown": "x".repeat(200_000) }] }
      ],
      "subagents": [{ "id": "child", "turnIndex": 0, "visibility": "session", "state": "completed", "stateSource": "agent", "announcedAt": 1,
        "turns": [{ "role": "agent", "blocks": [{ "type": "text", "markdown": "cold child reply" }] }] }]
    }))
    .unwrap()
  }

  #[test]
  fn a_small_change_to_a_21_mb_record_writes_less_than_1_mb() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let mut record = record("large");
    if let acpira_shared::transcript::Turn::Agent(turn) = &mut record.turns[1]
      && let acpira_shared::transcript::AgentBlock::Text(text) = &mut turn.blocks[0]
    {
      text.markdown = "x".repeat(21 * 1024 * 1024);
    }
    db.save_record(&record).unwrap();
    record.title = "one changed header".into();
    let saved = db.save_record(&record).unwrap();
    assert_eq!(saved.changed, 1);
    assert!(saved.payload_bytes < 1024 * 1024, "{saved:?}");
    assert_eq!(db.load_raw("large", false).unwrap().unwrap(), serde_json::to_vec(&record).unwrap());
  }

  #[test]
  fn raw_preserves_the_record_bytes_for_bulk_and_streaming_frames() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let mut record = record("raw");
    let acpira_shared::transcript::Turn::Agent(turn) = &mut record.turns[1] else { panic!("fixture needs an agent turn") };
    turn.blocks.push(serde_json::from_value(json!({ "type": "text", "markdown": "y".repeat(12_000) })).unwrap());
    let block = serde_json::to_vec(&turn.blocks[1]).unwrap();
    let parts = RecordParts::of(record.clone());
    db.save_parts("raw", &parts, &mut SaveCache::default()).unwrap();

    let expected = serde_json::to_vec(&record).unwrap();
    assert_eq!(db.load_raw("raw", false).unwrap().unwrap(), expected);
    let mut main = record.clone();
    main.subagents.as_mut().unwrap().clear();
    assert_eq!(db.load_raw("raw", true).unwrap().unwrap(), serde_json::to_vec(&main).unwrap());

    // Bulk context reuse must emit the same frames as the previous per-row call.
    for (index, block) in parts.turns[1].blocks.iter().enumerate() {
      let (codec, payload): (i64, Vec<u8>) = db
        .writer
        .lock()
        .query_row("SELECT codec, payload FROM item WHERE session_id = 'raw' AND subagent = -1 AND turn = 1 AND block = ?1", [index as i64], |row| {
          Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
      assert_eq!(codec, 1);
      assert_eq!(payload, zstd::bulk::compress(block, ZSTD_LEVEL).unwrap());
    }

    let mut encoder = zstd::stream::Encoder::new(Vec::new(), ZSTD_LEVEL).unwrap();
    encoder.include_contentsize(false).unwrap();
    encoder.write_all(&block).unwrap();
    let unknown_size = encoder.finish().unwrap();
    assert!(matches!(zstd::zstd_safe::get_frame_content_size(&unknown_size), Ok(None)));
    db.writer
      .lock()
      .execute("UPDATE item SET payload = ?1 WHERE session_id = 'raw' AND subagent = -1 AND turn = 1 AND block = 1", [unknown_size])
      .unwrap();
    assert_eq!(db.load_raw("raw", false).unwrap().unwrap(), expected);

    record.turns.clear();
    record.subagents = None;
    db.save_record(&record).unwrap();
    assert_eq!(db.load_raw("raw", false).unwrap().unwrap(), serde_json::to_vec(&record).unwrap());
  }

  #[test]
  fn bodies_round_trip_compress_and_save_only_changed_rows() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let mut record = record("rows");
    let imported = db.save_record(&record).unwrap();
    assert_eq!(imported.changed, 7);
    assert_eq!(db.load_record("rows").unwrap().unwrap(), record);
    let compressed: i64 = db.writer.lock().query_row("SELECT count(*) FROM item WHERE codec = 1", [], |row| row.get(0)).unwrap();
    assert_eq!(compressed, 1);

    record.title = "changed".into();
    if let acpira_shared::transcript::Turn::Agent(turn) = &mut record.turns[1] {
      turn.blocks.clear();
    }
    let saved = db.save_record(&record).unwrap();
    assert!(saved.changed <= 3, "only the record and turn headers change: {saved:?}");
    assert_eq!(saved.deleted, 1, "the removed block row is deleted");
    assert_eq!(db.load_record("rows").unwrap().unwrap(), record);
    let unchanged = db.save_record(&record).unwrap();
    assert_eq!((unchanged.changed, unchanged.deleted, unchanged.payload_bytes), (0, 0, 0));
  }
  #[test]
  fn a_subagent_handed_over_without_its_turns_keeps_its_rows() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let mut record = record("skip");
    let mut cache = SaveCache::default();
    let mut parts = RecordParts::of(record.clone());
    parts.subagents[0].stamp = 7;
    assert!(matches!(db.save_parts("skip", &parts, &mut cache).unwrap(), Saved::Done(_)));
    assert_eq!(cache.known().get("child"), Some(&7));

    // The parent moves on, the child is known: its turns stay out of the save and in the database
    record.title = "later".into();
    let mut parts = RecordParts::of(record.clone());
    parts.subagents[0].stamp = 7;
    parts.subagents[0].turns = None;
    let Saved::Done(saved) = db.save_parts("skip", &parts, &mut cache).unwrap() else { panic!("the child is where the rows have it") };
    assert_eq!((saved.changed, saved.deleted), (1, 0), "only the record head changed");
    assert_eq!(db.load_record("skip").unwrap().unwrap(), record);

    // Another engine wrote meanwhile: nothing this cache says is trusted, so a save without the child's turns is refused
    Connection::open(root.path().join(crate::db::DB_FILE)).unwrap().execute("UPDATE session SET trashed_at = 1", []).unwrap();
    assert!(matches!(db.save_parts("skip", &parts, &mut cache).unwrap(), Saved::NeedsFull));
    assert!(cache.known().is_empty());
    assert!(matches!(db.save_parts("skip", &RecordParts::of(record.clone()), &mut cache).unwrap(), Saved::Done(_)));
    assert_eq!(db.load_record("skip").unwrap().unwrap(), record);
  }

  #[test]
  fn a_head_with_an_ambiguous_empty_list_still_loads() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let mut record = record("nested");
    // A plugin pick that happens to carry an empty `turns` key: the text splice steps aside for the value join
    record.plugin_menus.insert("cmd".into(), json!({ "turns": [] }).as_object().unwrap().clone());
    db.save_record(&record).unwrap();
    assert_eq!(db.load_record("nested").unwrap().unwrap(), record);
    let raw = db.load_raw("nested", false).unwrap().unwrap();
    assert_eq!(serde_json::from_slice::<SessionRecord>(&raw).unwrap(), record);
  }

  #[test]
  fn a_missing_turn_head_is_an_error_not_a_shorter_record() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    db.save_record(&record("holes")).unwrap();
    db.writer.lock().execute("DELETE FROM item WHERE session_id = 'holes' AND subagent = -1 AND turn = 0", []).unwrap();
    assert!(db.load_record("holes").is_err());
  }
}
