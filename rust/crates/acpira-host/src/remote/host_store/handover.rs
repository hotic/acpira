//! Explicit handover uploads, confined single-FD batch blob opening, and ownership watchdogs.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use std::io::Read;

use serde_json::Value;

use super::{
  CopyStamp, Duration, HostMirror, LogStamp, Result, SessionRecord, TranscriptStore, Turn, WireError, anyhow, gzip,
  is_session_id, json, log_stamp_at, owned_elsewhere,
};

/// Whether the host's turns open with every local one. Ignore presentation-only live state.
fn turns_within(local: &[Turn], host: &[Turn]) -> bool {
  local.len() <= host.len() && local.iter().zip(host).all(|(a, b)| match (a, b) {
    (Turn::User(a), Turn::User(b)) => a.text == b.text && a.attachments == b.attachments,
    (Turn::Agent(a), Turn::Agent(b)) => a.blocks == b.blocks,
    _ => false,
  })
}

/// True only when every retained local turn is already present on the host, a subagent's as much as the session's own.
pub(super) fn is_prefix(local: &SessionRecord, host: &SessionRecord) -> bool {
  let there = host.subagents.as_deref().unwrap_or_default();
  turns_within(&local.turns, &host.turns)
    && local.subagents.iter().flatten().all(|mine| {
      mine.turns.is_empty() || there.iter().any(|theirs| theirs.core.id == mine.core.id && turns_within(&mine.turns, &theirs.turns))
    })
}

/// Save the losing branch before retiring an identity. A copy failure leaves the original intact for a later retry.
pub(crate) async fn preserve_branch(store: &TranscriptStore, local: &SessionRecord, host: &SessionRecord) -> Result<Option<String>> {
  if is_prefix(local, host) {
    return Ok(None);
  }
  let mut branch = local.clone();
  branch.id = crate::util::random_uuid();
  branch.acp_session_id = None;
  branch.copy_of = None;
  branch.history_pending = !branch.turns.is_empty();
  branch.lineage_pending = false;
  branch.history_context = branch.history_pending;
  branch.forked_from = Some(crate::store::record::ForkedFrom {
    session_id: local.id.clone(),
    turn_index: local.turns.len() as i64 - 1,
    agent: None,
    model: None,
    side_chat: false,
    branch_of: None,
  });
  branch.created_at = crate::util::now_iso();
  branch.updated_at = branch.created_at.clone();
  for name in store.blob_names(&local.id).await {
    let bytes = store.read_blob(&local.id, &name).await?;
    store.put_blob(&branch.id, &name, bytes).await?;
  }
  let id = branch.id.clone();
  store.flush(Arc::new(branch)).await?;
  Ok(Some(id))
}

pub(super) async fn local_log_stamp(path: PathBuf) -> Option<LogStamp> {
  tokio::task::spawn_blocking(move || {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len == 0 {
      return Some(LogStamp { size: 0, digest: String::new() });
    }
    log_stamp_at(&mut f, len).ok().flatten()
  })
  .await
  .ok()
  .flatten()
}

pub(super) struct PreparedLog {
  pub gz: Vec<u8>,
  pub base: Option<LogStamp>,
  pub local_stamp: LogStamp,
}

/// Gzip only the bytes appended past `host_base` when the local prefix still matches it; otherwise stream the whole file.
pub(super) async fn prepare_log_upload(path: PathBuf, host_base: Option<LogStamp>) -> Result<Option<PreparedLog>> {
  tokio::task::spawn_blocking(move || {
    use std::io::Seek;
    let mut f = match std::fs::File::open(&path) {
      Ok(f) => f,
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
      Err(e) => return Err(e.into()),
    };
    let local_len = f.metadata()?.len();
    let local_stamp = if local_len == 0 {
      LogStamp { size: 0, digest: String::new() }
    } else {
      log_stamp_at(&mut f, local_len)?.unwrap_or(LogStamp { size: local_len, digest: String::new() })
    };
    let matched = match host_base {
      Some(base) if base.size > 0 && base.size <= local_len => {
        log_stamp_at(&mut f, base.size)?.filter(|local| local.digest == base.digest)
      }
      _ => None,
    };
    let offset = matched.as_ref().map_or(0, |b| b.size);
    f.seek(std::io::SeekFrom::Start(offset))?;
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::new(6));
    std::io::copy(&mut (&mut f).take(local_len - offset), &mut gz)?;
    Ok(Some(PreparedLog { gz: gz.finish()?, base: matched, local_stamp }))
  })
  .await?
}

/// Outcome of opening one confined blob for `storeBlobsGet` (opened and closed one at a time by the helper).
pub(crate) enum BatchSingleBlob {
  Ready { file: tokio::fs::File, size: u64 },
  Skipped,
  Missing,
  Error,
}

/// A complete record sent in bulk frames, never squeezed into the helper's bounded response line.
pub(crate) async fn get_record(a: &Value) -> Result<Vec<u8>, WireError> {
  let root = a.get("home").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(crate::store::data_dir::acpira_home);
  let id = a.get("id").and_then(Value::as_str).filter(|id| is_session_id(id)).ok_or_else(|| WireError::new("invalid", "invalid session id"))?;
  let store = TranscriptStore::new(root.join("sessions"), Arc::new(|_: &str| {}), None);
  let record = store.load_detailed(id).await.map_err(|e| WireError::new("notFound", e.detail()))?;
  gzip(&serde_json::to_vec(&record).map_err(|e| WireError::new("io", e.to_string()))?).map_err(|e| WireError::new("io", e.to_string()))
}

/// One blob of a session in this host's store opened for `storeBlobGet`, with its length: the store confines both names
/// to its sessions directory
pub(crate) async fn open_blob(a: &Value) -> Result<(tokio::fs::File, u64), WireError> {
  let root = a.get("home").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(crate::store::data_dir::acpira_home);
  let store = TranscriptStore::new(root.join("sessions"), Arc::new(|_: &str| {}), None);
  let id = a.get("id").and_then(Value::as_str).unwrap_or("");
  let name = a.get("name").and_then(Value::as_str).unwrap_or("");
  let Some(path) = store.blob_path(id, name) else { return Err(WireError::new("invalid", format!("\"{id}/{name}\" is not a blob"))) };
  if let Err(e) = tokio::fs::metadata(&path).await {
    return Err(WireError::io(&e, name));
  }
  store.open_blob(id, name).await.map_err(|e| WireError::new("io", format!("{e:#}")))
}

/// Open a single blob inside `storeBlobsGet` through `TranscriptStore::open_blob` so symlink confinement is enforced on
/// both the session directory and the blob file, while holding at most one file descriptor open at a time.
pub(crate) async fn open_single_batch_blob(
  store: &TranscriptStore,
  id: &str,
  name: &str,
  max: Option<u64>,
) -> BatchSingleBlob {
  if !crate::store::transcript_store::is_blob_name(name) {
    return BatchSingleBlob::Missing;
  }
  match store.open_blob(id, name).await {
    Ok((file, size)) => {
      if max.is_some_and(|cap| size > cap) {
        drop(file);
        BatchSingleBlob::Skipped
      } else {
        BatchSingleBlob::Ready { file, size }
      }
    }
    Err(e) => {
      let is_missing = e
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>())
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
        || store.blob_path(id, name).is_none_or(|p| !p.exists());
      if is_missing {
        BatchSingleBlob::Missing
      } else {
        BatchSingleBlob::Error
      }
    }
  }
}

impl HostMirror {
  pub(crate) async fn upload_for_handover(&self, alias: &str, id: &str) -> Result<()> {
    // Serialize only against operations on this specific `(alias, id)` so unrelated background syncs never block a takeover.
    let session_guard = self.session_lock(alias, id);
    let _session = session_guard.lock().await;
    let client = self.connections.client(alias).ok_or_else(|| anyhow!("host disconnected"))?;
    let key = (alias.to_owned(), id.to_owned());
    let helper_pid = client.hello().pid;
    let running = self.is_busy(id);

    // Fast path: skip re-serializing and re-uploading a multi-megabyte record ONLY when the monotonic `write_rev`
    // confirms zero local writes occurred since `prev` was uploaded (immune to concurrent `flush()` draining `dirty`),
    // `updatedAt` and native log stamps match, and `storeStat` confirms the host holds that exact stamp and all blobs.
    let clean_synced = {
      let st = self.state.lock();
      let cur_rev = st.write_rev.get(&key).copied().unwrap_or(0);
      let still_dirty = st.dirty.get(alias).is_some_and(|ids| ids.contains(id));
      (!still_dirty)
        .then(|| st.synced.get(&key).cloned())
        .flatten()
        .filter(|s| s.helper_pid == helper_pid && s.running == running && s.write_rev == cur_rev)
    };
    if let Some(prev) = clean_synced
      && let Some(local_head) = self.store.copy_header(id).await
      && local_head.updated_at == prev.updated_at
    {
      let local_blobs: BTreeSet<String> = self.store.blob_names(id).await.into_iter().collect();
      if local_blobs == prev.blobs {
        let current_log = match local_head.acp_session_id.as_deref().filter(|s| local_head.agent == "acpira" && is_session_id(s)) {
          Some(sid) => local_log_stamp(self.root.join("agent/sessions").join(format!("{sid}.jsonl"))).await,
          None => None,
        };
        if current_log == prev.log_stamp
          && let Ok(reply) = client.call("storeStat", json!({ "ids": [id] })).await
          && !reply.value["busy"].as_array().is_some_and(|b| b.iter().any(|x| x.as_str() == Some(id)))
          && let Ok(stamps) = serde_json::from_value::<HashMap<String, CopyStamp>>(reply.value.get("records").cloned().unwrap_or(Value::Null))
          && let Some(there) = stamps.get(id)
          && !owned_elsewhere(there)
          && there.updated_at == prev.updated_at
          && local_blobs.iter().all(|b| there.blobs.contains(b))
          && self.state.lock().write_rev.get(&key).copied().unwrap_or(0) == prev.write_rev
        {
          return Ok(());
        }
      }
    }

    for _ in 0..3 {
      self.state.lock().synced.remove(&key);
      self.push_to(&client, alias, id, None).await?;
      let up_to_date = {
        let st = self.state.lock();
        let cur_rev = st.write_rev.get(&key).copied().unwrap_or(0);
        st.synced.get(&key).is_some_and(|s| s.write_rev == cur_rev)
      };
      if up_to_date {
        return Ok(());
      }
    }
    Err(anyhow!("the final session copy did not settle on the host"))
  }

  /// Wait for the host to commit ownership change after `release_to_host`. While an engine on the host actively holds
  /// the session lease (`busy` in `storeStat`, e.g. a slow ACP cold start during `promote_copy_with`), never expire the
  /// fence; against older helpers that omit `busy`, wait the full 215s ACP startup upper bound before restoring queue.
  pub(crate) async fn await_handover(&self, alias: &str, id: &str) -> bool {
    let mut idle_since = tokio::time::Instant::now();
    loop {
      tokio::time::sleep(Duration::from_millis(100)).await;
      if self.state.lock().stopped {
        return false;
      }
      if let Some(client) = self.connections.client(alias)
        && let Ok(reply) = client.call("storeStat", json!({ "ids": [id] })).await
        && let Some(value) = reply.value["records"].get(id)
        && let Ok(stamp) = serde_json::from_value::<CopyStamp>(value.clone())
      {
        if owned_elsewhere(&stamp) {
          return true;
        }
        let has_busy_field = reply.value.get("busy").and_then(Value::as_array);
        if has_busy_field.is_some_and(|b| b.iter().any(|x| x.as_str() == Some(id))) {
          idle_since = tokio::time::Instant::now();
          continue;
        }
        let max_idle = if has_busy_field.is_some() { Duration::from_secs(15) } else { Duration::from_secs(215) };
        if idle_since.elapsed() >= max_idle {
          return false;
        }
      }
    }
  }

  pub(crate) async fn finish_handover(&self, alias: &str, id: &str) {
    let _sync = self.sync_lock.lock().await;
    if let Some(client) = self.connections.client(alias)
      && let Err(e) = self.reconcile(&client, alias, id).await
    {
      (self.log)(&format!("host store: {alias}: {id} reconciliation deferred: {e:#}"));
      self.requeue(alias, [id.to_owned()].into());
      self.schedule();
    }
  }
}
