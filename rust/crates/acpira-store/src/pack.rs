//! Cold records packed. A record nobody has written for `PACK_AFTER` is compressed whole into its session's blob folder
//! (`<sessions>/<id>/record.json.zst`) and `<id>.json` shrinks to a stub: the same record with its subagents left out
//! and its turns replaced by one placeholder turn. Loading a stub (`splice`) puts the archived turns back in place of
//! the placeholder; the first write after that is the whole record again, and the next upkeep packs it anew.
//!
//! The stub keeps `~/.acpira` readable by older engines, which know nothing of the archive:
//! - every reader that wants a record's metadata (the index, the controls, the agent log's owner) reads the stub as it
//!   would any record, so the session stays listed with its title, folder and model;
//! - opening it shows the placeholder, whose text asks for a newer Acpira;
//! - their Storage tab keeps a blob a record mentions, so the placeholder's block id names the archive and every blob
//!   the archived turns use (an older engine rewriting the stub keeps the id, unlike an unknown field);
//! - turns an older engine adds after the placeholder are kept after the archived ones, since the placeholder stays
//!   where it was.
//!
//! A record whose placeholder has no archive next to it (an older engine's fork of a stub) loses the placeholder only.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, SystemTime};

use acpira_shared::transcript::{AgentBlock, AgentTurn, TextBlock, Turn};
use serde::Deserialize;
use serde_json::value::RawValue;
use zstd::bulk::Decompressor;
use zstd::zstd_safe::get_frame_content_size;

use super::db::migration;
use super::file_lock::temp_writer_pid;
use super::record::SessionRecord;
use acpira_host_base::i18n::t;

/// The archive's name inside the session's blob folder. Not a blob name (`is_blob_name` takes one dot only), so blob
/// listings and host copies pass it over
pub const PACKED_FILE: &str = "record.json.zst";
/// The placeholder's text block id starts so; the archive and blob names follow, comma separated
const MARK: &str = "acpira-packed:";
/// A record untouched this long is packed
pub const PACK_AFTER: Duration = Duration::from_secs(30 * 24 * 3600);
/// Smaller records stay as they are: packing frees little, and the stub has a size of its own
pub const PACK_MIN: u64 = 64 * 1024;
/// Measured on real records: level 12 compresses a 36 MB record about 24x in a tenth of a second; 19 gains a third more
/// for twenty times the time
const LEVEL: i32 = 12;

/// Limit allocations based on an untrusted frame header; large archives can still stream.
const BULK_MAX: u64 = 64 * 1024 * 1024;
/// A Zstd skippable frame: serializer version, archive hash, and the original stub's hash (zero when it needs splicing).
/// Update the version when the serialized form of archive turns or children changes.
const CANONICAL_FRAME: &[u8] = b"\x50\x2a\x4d\x18\x2e\x00\x00\x00acpira-json-v1";
const HASH_LEN: usize = 16;

/// Reuse the bulk context across archives read by a single worker.
#[derive(Default)]
pub(crate) struct ArchiveDecoder {
  bulk: Option<Decompressor<'static>>,
}

impl ArchiveDecoder {
  pub(crate) fn decode(&mut self, bytes: &[u8]) -> io::Result<Vec<u8>> {
    if let Ok(Some(size)) = get_frame_content_size(bytes)
      && size <= BULK_MAX
      && let Ok(size) = usize::try_from(size)
    {
      if self.bulk.is_none() {
        self.bulk = Decompressor::new().ok();
      }
      if let Some(bulk) = &mut self.bulk
        && let Ok(raw) = bulk.decompress(bytes, size)
      {
        return Ok(raw);
      }
    }
    // The first frame may not describe the whole stream (e.g. concatenated frames).
    zstd::stream::decode_all(bytes)
  }
}

/// Whether `turn` is a stub's placeholder
pub fn is_placeholder(turn: &Turn) -> bool {
  turn.as_agent().and_then(|a| a.blocks.first()).is_some_and(|b| matches!(b, AgentBlock::Text(t) if t.id.as_deref().is_some_and(|id| id.starts_with(MARK))))
}

fn placeholder(names: &[String]) -> Turn {
  let mut id = format!("{MARK}{PACKED_FILE}");
  for n in names {
    id.push(',');
    id.push_str(n);
  }
  Turn::Agent(AgentTurn {
    blocks: vec![AgentBlock::Text(TextBlock { id: Some(id), phase: None, markdown: t("host.packedNotice"), streaming: None, images: None, ended_at: None, resumed_at: None })],
    ..Default::default()
  })
}

/// Whether `raw` (a record file's bytes) may be a stub, without parsing it
pub fn maybe_stub(raw: &[u8]) -> bool {
  raw.windows(MARK.len()).any(|w| w == MARK.as_bytes())
}

/// Put a stub's archived turns and subagents back. `archive` is the archive's bytes, None when there is none. Err when
/// the archive cannot be read: the record must then not be used, or its next write would lose the archived turns
pub fn splice(stub: SessionRecord, archive: Option<&[u8]>) -> Result<SessionRecord, String> {
  let Some(at) = stub.turns.iter().position(is_placeholder) else { return Ok(stub) };
  let raw = archive.map(|bytes| ArchiveDecoder::default().decode(bytes)).transpose().map_err(|e| format!("{PACKED_FILE}: {e}"))?;
  splice_decoded(stub, at, raw.as_deref())
}

fn splice_decoded(mut stub: SessionRecord, at: usize, raw: Option<&[u8]>) -> Result<SessionRecord, String> {
  let Some(raw) = raw else {
    stub.turns.remove(at);
    return Ok(stub);
  };
  let archived: SessionRecord = serde_json::from_slice(raw).map_err(|e| format!("{PACKED_FILE}: {e}"))?;
  if archived.id != stub.id {
    return Err(format!("{PACKED_FILE} holds session {}", archived.id));
  }
  drop(stub.turns.splice(at..=at, archived.turns));
  // Subagents an older engine added to the stub are newer than the archive's.
  let mut subagents = archived.subagents.unwrap_or_default();
  for s in stub.subagents.take().unwrap_or_default() {
    subagents.retain(|o| o.core.id != s.core.id);
    subagents.push(s);
  }
  stub.subagents = (!subagents.is_empty()).then_some(subagents);
  Ok(stub)
}

/// A record file's bytes as the whole record, for readers that parse the file themselves (session search). Blocking
pub fn expand_raw(dir: &Path, raw: Vec<u8>) -> Vec<u8> {
  expand_raw_with(dir, raw, &mut ArchiveDecoder::default())
}

pub(crate) fn expand_raw_with(dir: &Path, raw: Vec<u8>, decoder: &mut ArchiveDecoder) -> Vec<u8> {
  if !maybe_stub(&raw) {
    return raw;
  }
  let Ok(mut stub) = serde_json::from_slice::<SessionRecord>(&raw) else { return raw };
  // An unreadable archive leaves the stub in place; only a missing one removes the placeholder.
  let archive = match fs::read(dir.join(&stub.id).join(PACKED_FILE)) {
    Ok(bytes) => Some(bytes),
    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
    Err(_) => return raw,
  };
  let Some(at) = stub.turns.iter().position(is_placeholder) else {
    // A regular transcript can mention the marker.
    return serde_json::to_vec(&stub).unwrap_or(raw);
  };
  let archived = if let Some(bytes) = archive {
    let Ok(decoded) = decoder.decode(&bytes) else { return raw };
    if let Some(whole) = check_canonical_frame(&bytes, &decoded, &raw) {
      if whole {
        return decoded;
      }
      if let Some(spliced) = splice_canonical(&mut stub, at, &decoded) {
        return spliced;
      }
    }
    Some(decoded)
  } else {
    None
  };
  splice_decoded(stub, at, archived.as_deref()).ok().and_then(|r| serde_json::to_vec(&r).ok()).unwrap_or(raw)
}

/// A verified canonical archive can be spliced as text. True means the whole archive already matches the output.
fn check_canonical_frame(bytes: &[u8], archive: &[u8], stub: &[u8]) -> Option<bool> {
  let proof = bytes.get(bytes.len().checked_sub(CANONICAL_FRAME.len() + 2 * HASH_LEN)?..)?.strip_prefix(CANONICAL_FRAME)?;
  let (archive_hash, stub_hash) = proof.split_at(HASH_LEN);
  if archive_hash != &blake3::hash(archive).as_bytes()[..HASH_LEN] {
    return None;
  }
  Some(stub_hash != [0; HASH_LEN] && stub_hash == &blake3::hash(stub).as_bytes()[..HASH_LEN])
}

#[derive(Deserialize)]
struct RawArrays<'a> {
  id: String,
  #[serde(borrow)]
  turns: &'a RawValue,
  #[serde(borrow)]
  subagents: Option<&'a RawValue>,
}

fn range_of(raw: &[u8], value: &RawValue) -> Option<Range<usize>> {
  let start = (value.get().as_ptr() as usize).checked_sub(raw.as_ptr() as usize)?;
  let end = start.checked_add(value.get().len())?;
  (end <= raw.len()).then_some(start..end)
}

/// Assemble the same JSON the typed splice emits, borrowing its large arrays from a verified archive.
fn splice_canonical(stub: &mut SessionRecord, at: usize, raw: &[u8]) -> Option<Vec<u8>> {
  if stub.subagents.as_ref().is_some_and(|subs| !subs.is_empty()) {
    // A rewritten stub can replace an archived child, so merge those by id in the typed path.
    return None;
  }
  let archived: RawArrays<'_> = serde_json::from_slice(raw).ok()?;
  if archived.id != stub.id {
    return None;
  }
  let archived_subagents = archived.subagents.filter(|list| list.get() != "[]");

  let turns = std::mem::take(&mut stub.turns);
  let subagents = std::mem::replace(&mut stub.subagents, archived_subagents.map(|_| Vec::new()));
  let head = serde_json::to_vec(stub);
  stub.turns = turns;
  stub.subagents = subagents;
  let head = head.ok()?;
  let arrays: RawArrays<'_> = serde_json::from_slice(&head).ok()?;
  let turns = range_of(&head, arrays.turns)?;
  let mut chunks: Vec<&[u8]> = vec![&head[..turns.start]];
  let (before, after);
  if stub.turns.len() == 1 {
    chunks.push(archived.turns.get().as_bytes());
  } else {
    before = serde_json::to_vec(&stub.turns[..at]).ok()?;
    after = serde_json::to_vec(&stub.turns[at + 1..]).ok()?;
    chunks.push(b"[");
    for list in [before.as_slice(), archived.turns.get().as_bytes(), &after] {
      let items = list.strip_prefix(b"[")?.strip_suffix(b"]")?;
      if !items.is_empty() {
        if chunks.last().is_some_and(|prev| *prev != b"[") {
          chunks.push(b",");
        }
        chunks.push(items);
      }
    }
    chunks.push(b"]");
  }
  if let Some((placeholder, archived)) = arrays.subagents.zip(archived_subagents) {
    let placeholder = range_of(&head, placeholder)?;
    chunks.extend([&head[turns.end..placeholder.start], archived.get().as_bytes(), &head[placeholder.end..]]);
  } else {
    chunks.push(&head[turns.end..]);
  }
  let size = chunks.iter().map(|chunk| chunk.len()).sum::<usize>();
  let mut out = Vec::with_capacity(size);
  for chunk in chunks {
    out.extend_from_slice(chunk);
  }
  Some(out)
}

/// Why `pack` left a record alone
#[derive(Debug, PartialEq, Eq)]
pub enum Kept {
  /// Missing, a stub already, too small, written lately, a copy of another machine's session or one still filling in
  NotCold,
  /// Written while it was being packed: the next upkeep tries again
  Changed,
}

/// Pack record `id` in the sessions folder `dir` if it is cold by `now`. The caller holds the session's lease and
/// knows it is not open. Returns the bytes freed. Blocking
pub fn pack(dir: &Path, id: &str, now: SystemTime) -> std::io::Result<Result<u64, Kept>> {
  let path = dir.join(format!("{id}.json"));
  let Ok(meta) = fs::metadata(&path) else { return Ok(Err(Kept::NotCold)) };
  let stamp = (meta.len(), meta.modified().ok());
  let cold = stamp.1.and_then(|m| now.duration_since(m).ok()).is_some_and(|age| age >= PACK_AFTER);
  if !meta.is_file() || meta.len() < PACK_MIN || !cold {
    return Ok(Err(Kept::NotCold));
  }
  let raw = fs::read(&path)?;
  if migration::is_stub(&raw) {
    return Ok(Err(Kept::NotCold));
  }
  let Ok(record) = serde_json::from_slice::<SessionRecord>(&raw) else { return Ok(Err(Kept::NotCold)) };
  if record.id != id
    || record.turns.iter().any(is_placeholder)
    || record.turns.iter().any(migration::is_placeholder)
    || record.copy_of.is_some()
    || record.history_pending
    || record.lineage_pending
    || record.import_pending
    || record.turns.is_empty()
  {
    return Ok(Err(Kept::NotCold));
  }
  let folder = dir.join(id);
  fs::create_dir_all(&folder)?;
  let mut packed = zstd::bulk::compress(&raw, LEVEL)?;
  // Older or imported records can carry defaults and unknown fields that change on a typed round trip.
  let canonical = serde_json::to_vec(&record).is_ok_and(|canonical| canonical == raw);
  let whole = record.subagents.as_ref().is_none_or(|subs| !subs.is_empty());
  // The blobs the archived turns use, named in the placeholder so an older Storage tab keeps them
  let text = String::from_utf8_lossy(&raw);
  let mut names: Vec<String> = fs::read_dir(&folder)
    .into_iter()
    .flatten()
    .flatten()
    .map(|e| e.file_name().to_string_lossy().into_owned())
    .filter(|n| n != PACKED_FILE && temp_writer_pid(n).is_none() && text.contains(n.as_str()))
    .collect::<HashSet<_>>()
    .into_iter()
    .collect();
  names.sort();
  let stub = SessionRecord { turns: vec![placeholder(&names)], subagents: None, ..record };
  let bytes = serde_json::to_vec(&stub)?;
  if canonical {
    packed.extend_from_slice(CANONICAL_FRAME);
    packed.extend_from_slice(&blake3::hash(&raw).as_bytes()[..HASH_LEN]);
    if whole {
      packed.extend_from_slice(&blake3::hash(&bytes).as_bytes()[..HASH_LEN]);
    } else {
      packed.extend_from_slice(&[0; HASH_LEN]);
    }
  }
  // The archive first: a stub never names an archive that is not there.
  let archive = folder.join(PACKED_FILE);
  let tmp = folder.join(format!("{PACKED_FILE}.{}.tmp", std::process::id()));
  fs::write(&tmp, &packed).and_then(|_| fs::rename(&tmp, &archive)).inspect_err(|_| {
    let _ = fs::remove_file(&tmp);
  })?;
  // A write that landed since the read wins; the archive stays until the next pack replaces it
  let now_meta = fs::metadata(&path)?;
  if (now_meta.len(), now_meta.modified().ok()) != stamp {
    return Ok(Err(Kept::Changed));
  }
  // Not `write_atomic`'s temp name: a writer that bypassed the store's chain must still not share one file with it
  let tmp = dir.join(format!("{id}.json.pack.{}.tmp", std::process::id()));
  fs::write(&tmp, &bytes).and_then(|_| fs::rename(&tmp, &path)).inspect_err(|_| {
    let _ = fs::remove_file(&tmp);
  })?;
  Ok(Ok((raw.len() as u64).saturating_sub(bytes.len() as u64 + packed.len() as u64)))
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  const OLD: Duration = Duration::from_secs(40 * 24 * 3600);

  fn sub(id: &str) -> serde_json::Value {
    json!({ "id": id, "turnIndex": 0, "visibility": "session", "state": "completed", "stateSource": "agent", "announcedAt": 1, "turns": [] })
  }

  fn record(id: &str, turns: usize) -> SessionRecord {
    let turn = |i: usize| {
      if i.is_multiple_of(2) {
        json!({ "role": "user", "text": format!("prompt {i} {}", "x".repeat(30_000)), "attachments": [{ "kind": "image", "blob": "abcd.png", "mimeType": "image/png" }] })
      } else {
        json!({ "role": "agent", "blocks": [{ "type": "text", "markdown": format!("reply {i}") }] })
      }
    };
    serde_json::from_value(json!({
      "id": id, "agent": "claude", "cwd": "/w", "title": "t", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": (0..turns).map(turn).collect::<Vec<_>>(),
      "subagents": [sub("c1")],
    }))
    .unwrap()
  }

  fn write(dir: &Path, r: &SessionRecord) {
    fs::write(dir.join(format!("{}.json", r.id)), serde_json::to_vec(r).unwrap()).unwrap();
    fs::create_dir_all(dir.join(&r.id)).unwrap();
    fs::write(dir.join(&r.id).join("abcd.png"), b"png").unwrap();
    fs::write(dir.join(&r.id).join("ffff.png"), b"unused").unwrap();
  }

  fn load(dir: &Path, id: &str) -> SessionRecord {
    let stub: SessionRecord = serde_json::from_slice(&fs::read(dir.join(format!("{id}.json"))).unwrap()).unwrap();
    splice(stub, fs::read(dir.join(id).join(PACKED_FILE)).ok().as_deref()).unwrap()
  }

  #[test]
  fn a_cold_record_packs_into_a_stub_and_loads_back_whole() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let r = record("s1", 6);
    write(dir, &r);
    // Not cold yet
    assert_eq!(pack(dir, "s1", SystemTime::now()).unwrap(), Err(Kept::NotCold));
    let freed = pack(dir, "s1", SystemTime::now() + OLD).unwrap().unwrap();
    assert!(freed > 50_000, "freed {freed}");
    let raw = fs::read(dir.join("s1.json")).unwrap();
    let stub: SessionRecord = serde_json::from_slice(&raw).unwrap();
    assert_eq!((stub.title.as_str(), stub.turns.len(), stub.subagents.is_none()), ("t", 1, true));
    // The placeholder names the archive and the blobs in use, so an older Storage tab keeps them
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains(PACKED_FILE) && text.contains("abcd.png") && !text.contains("ffff.png"));
    let encoded = fs::read(dir.join("s1").join(PACKED_FILE)).unwrap();
    let decoded = zstd::stream::decode_all(encoded.as_slice()).unwrap();
    assert_eq!(check_canonical_frame(&encoded, &decoded, &raw), Some(true));
    assert_eq!(Decompressor::new().unwrap().decompress(&encoded, decoded.len()).unwrap(), decoded);
    assert_eq!(load(dir, "s1"), r);
    assert_eq!(expand_raw(dir, raw), serde_json::to_vec(&r).unwrap());
    // A stub is not packed twice
    assert_eq!(pack(dir, "s1", SystemTime::now() + OLD).unwrap(), Err(Kept::NotCold));
  }

  #[test]
  fn turns_an_older_engine_added_to_a_stub_follow_the_archived_ones() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let r = record("s2", 6);
    write(dir, &r);
    pack(dir, "s2", SystemTime::now() + OLD).unwrap().unwrap();
    // An older engine opened the stub, ran one more turn and rewrote the record (dropping nothing it knows)
    let mut stub: SessionRecord = serde_json::from_slice(&fs::read(dir.join("s2.json")).unwrap()).unwrap();
    stub.turns.push(serde_json::from_value(json!({ "role": "user", "text": "one more" })).unwrap());
    stub.subagents = Some(vec![serde_json::from_value(sub("c2")).unwrap()]);
    fs::write(dir.join("s2.json"), serde_json::to_vec(&stub).unwrap()).unwrap();
    let back = load(dir, "s2");
    assert_eq!(back.turns.len(), 7);
    assert_eq!(back.turns[..6], r.turns[..]);
    assert_eq!(back.turns[6].as_user().map(|u| u.text.as_str()), Some("one more"));
    assert_eq!(back.subagents.as_ref().unwrap().iter().map(|s| s.core.id.as_str()).collect::<Vec<_>>(), vec!["c1", "c2"]);
    let raw = fs::read(dir.join("s2.json")).unwrap();
    assert_eq!(expand_raw(dir, raw), serde_json::to_vec(&back).unwrap());
    // A stub copied without its archive (an older engine's fork) just loses the placeholder
    let orphan = splice(stub, None).unwrap();
    assert_eq!(orphan.turns.len(), 1);
    // A damaged archive is an error, never an empty transcript
    let stub: SessionRecord = serde_json::from_slice(&fs::read(dir.join("s2.json")).unwrap()).unwrap();
    assert!(splice(stub, Some(b"not zstd")).is_err());
  }

  #[tokio::test]
  async fn rewritten_stub_splices_raw_turns_and_preserves_new_metadata() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let id = "rewritten";
    let r = record(id, 6);
    write(dir, &r);
    pack(dir, id, SystemTime::now() + OLD).unwrap().unwrap();
    let file = dir.join(format!("{id}.json"));
    let mut stub: SessionRecord = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    stub.title = "Edited title".into();
    stub.turns.insert(0, serde_json::from_value(json!({"role":"user","text":"before"})).unwrap());
    stub.turns.push(serde_json::from_value(json!({"role":"user","text":"after"})).unwrap());
    fs::write(&file, serde_json::to_vec(&stub).unwrap()).unwrap();

    let encoded = fs::read(dir.join(id).join(PACKED_FILE)).unwrap();
    let decoded = zstd::stream::decode_all(encoded.as_slice()).unwrap();
    assert_eq!(check_canonical_frame(&encoded, &decoded, &fs::read(&file).unwrap()), Some(false));
    let expected = load(dir, id);
    assert_eq!(&expected.turns[1..=6], r.turns.as_slice());
    let expected_raw = serde_json::to_vec(&expected).unwrap();
    assert_eq!(splice_canonical(&mut stub, 1, &decoded), Some(expected_raw.clone()));
    let store = crate::transcript_store::TranscriptStore::new(dir.to_path_buf(), std::sync::Arc::new(|_| {}), None);
    assert_eq!(store.file_text(id), Some(expected_raw));
    assert_eq!(store.load_detailed(id).await.unwrap(), expected);
  }

  #[test]
  fn legacy_archives_keep_normalization_and_unreadable_archives_keep_the_stub() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let mut stub = record("legacy", 0);
    stub.turns.push(placeholder(&[]));
    stub.subagents = None;
    let stub_raw = serde_json::to_vec(&stub).unwrap();
    let folder = dir.join("legacy");
    fs::create_dir(&folder).unwrap();
    let path = folder.join(PACKED_FILE);
    let legacy = br#"{"id":"legacy","agent":"claude","cwd":"/w","updatedAt":"1","turns":[
      {"role":"agent","startedAt":"13","ignored":{"old":true}}]}"#;
    let encoded = zstd::bulk::compress(legacy, 1).unwrap();
    fs::write(&path, &encoded).unwrap();
    let mut expected = stub.clone();
    expected.turns = serde_json::from_slice::<SessionRecord>(legacy).unwrap().turns;
    assert_eq!(expand_raw(dir, stub_raw.clone()), serde_json::to_vec(&expected).unwrap());

    for bytes in [b"not zstd".to_vec(), zstd::bulk::compress(br#"{"id":"legacy","turns":[]}"#, 1).unwrap()] {
      fs::write(&path, bytes).unwrap();
      assert_eq!(expand_raw(dir, stub_raw.clone()), stub_raw);
    }
    fs::remove_file(path).unwrap();
    expected.turns.clear();
    assert_eq!(expand_raw(dir, stub_raw), serde_json::to_vec(&expected).unwrap());
  }

  #[test]
  fn archive_decoder_uses_streaming_for_unknown_sizes_and_multiple_frames() {
    let known = zstd::bulk::compress(b"first", 1).unwrap();
    let unknown = zstd::stream::encode_all(b"second".as_slice(), 1).unwrap();
    assert!(matches!(get_frame_content_size(&unknown), Ok(None)));
    let mut decoder = ArchiveDecoder::default();
    assert_eq!(decoder.decode(&known).unwrap(), b"first");
    assert_eq!(decoder.decode(&unknown).unwrap(), b"second");
    assert_eq!(decoder.decode(&[known, unknown].concat()).unwrap(), b"firstsecond");
  }

  #[test]
  fn small_copied_or_changing_records_stay() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("s3.json"), br#"{"id":"s3","agent":"claude","cwd":"/w","updatedAt":"x","turns":[{"role":"user","text":"hi"}]}"#).unwrap();
    assert_eq!(pack(dir, "s3", SystemTime::now() + OLD).unwrap(), Err(Kept::NotCold));
    let mut copy = record("s4", 6);
    copy.copy_of = serde_json::from_value(json!({ "machine": "m" })).unwrap();
    write(dir, &copy);
    assert_eq!(pack(dir, "s4", SystemTime::now() + OLD).unwrap(), Err(Kept::NotCold));
    assert!(!dir.join("s4").join(PACKED_FILE).exists());
  }
}
