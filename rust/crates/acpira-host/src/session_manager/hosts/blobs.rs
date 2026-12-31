//! Blobs of host sessions: fetched from the host as its views name them, a few at a time, and put out once they land

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use base64::Engine;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use acpira_shared::attachments::{MAX_IMAGE_BYTES, base64_bytes, ext_of_mime, sniff_image_mime};
use acpira_shared::protocol::{HostMsg, RawJson};
use acpira_shared::session_patch::{LastTurnParts, ViewParts};
use acpira_shared::transcript::Draft;

use super::{AUTO_BLOB_MAX, BLOB_SETTLE, HostRun, PARTIAL_KEEP, SessionManager, Shown};
use crate::remote::client::{Event, RemoteError};
use crate::session_manager::remote_view;

/// How long a reader that needs a blob now waits for a background fetch of it already under way
const FETCH_WAIT: Duration = Duration::from_secs(20);
/// Older workspaces relay references before the owner's upload. A large active record syncs every two minutes.
const MIRROR_WAIT: Duration = Duration::from_secs(180);

pub(super) struct PendingChild {
  turns: RawJson,
  running: bool,
  upstream_pending: bool,
  absent: HashSet<String>,
}

impl PendingChild {
  fn snapshot(&self, id: &str, node: &str, mirror_rev: i64) -> Option<HostMsg> {
    let turns = if self.absent.is_empty() {
      self.turns.clone()
    } else {
      let mut masked: Value = serde_json::from_str(self.turns.get()).ok()?;
      strip(&mut masked, &self.absent);
      RawJson(Arc::from(serde_json::value::to_raw_value(&masked).ok()?))
    };
    // A landing is a new revision here even when the owner has stopped. Use one local clock through
    // idle/resume and across SSH hops, below the live revisions of a subsequent local takeover.
    Some(HostMsg::Subagent {
      session_id: id.into(), subagent_id: node.into(), rev: mirror_rev, running: self.running,
      pending_blobs: self.upstream_pending || !self.absent.is_empty(), turns: turns.into(), parts: None,
    })
  }
}

impl Shown {
  pub(super) fn receive_child(&mut self, id: &str, msg: &Value, refs: &[String], rev: i64) -> Option<HostMsg> {
    let node = msg["subagentId"].as_str()?;
    msg["rev"].as_i64()?;
    let child = PendingChild {
      turns: RawJson(Arc::from(serde_json::value::to_raw_value(msg.get("turns")?).ok()?)),
      running: msg["running"] == true,
      upstream_pending: msg["pendingBlobs"] == true,
      absent: refs.iter().cloned().collect(),
    };
    let snapshot = child.snapshot(id, node, rev)?;
    if refs.is_empty() {
      self.children.remove(node);
    } else {
      self.children.insert(node.into(), child);
    }
    Some(snapshot)
  }

  pub(super) fn republish(&mut self, id: &str, rev: i64) -> Option<HostMsg> {
    let parts = self.parts.clone()?;
    let last = parts.0.last.as_ref().map(|l| LastTurnParts { head: l.head.clone(), blocks: l.blocks.clone() });
    self.publish(id, &parts.0.head, rev, parts.0.turns.clone(), last)
  }

  pub(super) fn refresh_children(&mut self, id: &str, manager: &SessionManager, landed: impl Fn(&str) -> bool) -> Vec<HostMsg> {
    let mut messages = vec![];
    self.children.retain(|node, child| {
      let before = child.absent.len();
      child.absent.retain(|name| !landed(name));
      if child.absent.len() != before && let Some(msg) = child.snapshot(id, node, manager.next_mirror_rev()) {
        messages.push(msg);
      }
      !child.absent.is_empty()
    });
    messages
  }
}

impl SessionManager {
  /// Keep the bytes just forwarded to the host. The host's view still decides which content hash to display.
  /// Write after dispatch so a slow disk cannot let a stop or another send overtake this one.
  pub(super) async fn cache_sent_images(self: &Arc<Self>, run: &Arc<HostRun>, id: &str, drafts: &[Draft]) {
    for draft in drafts {
      let Draft::Image { mime_type, data, .. } = draft else { continue };
      if base64_bytes(data) > MAX_IMAGE_BYTES {
        continue;
      }
      let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else { continue };
      let ext = ext_of_mime(sniff_image_mime(&bytes).unwrap_or(mime_type));
      // A miss or a different name on an older host falls back to the usual background fetch.
      if let Ok((name, _)) = self.deps.store.save_blob(id, ext, &bytes).await {
        self.blob_landed(run, id, &name);
      }
    }
  }

  /// Bring blobs a host session's view names into this machine's store, in the background: the view went out without
  /// them (`Shown::publish`), and it goes out again as they land (`blob_landed`)
  pub(super) fn fetch_host_blobs(self: &Arc<Self>, run: &Arc<HostRun>, id: &str, names: Vec<String>) {
    if names.is_empty() {
      return;
    }
    let Some(client) = self.deps.remote.as_ref().and_then(|c| c.client(&run.alias)) else { return };
    for name in names {
      let key = format!("{id}/{name}");
      if !run.blobs.lock().insert(key.clone()) {
        continue;
      }
      let (weak, run, id, client, store) = (Arc::downgrade(self), run.clone(), id.to_owned(), client.clone(), self.deps.store.clone());
      tokio::spawn(async move {
        let until = tokio::time::Instant::now() + MIRROR_WAIT;
        let mut delay = BLOB_SETTLE;
        let fetched = loop {
          // A parallel view or a sent attachment may have filled this slot since the scan.
          if store.blob_path(&id, &name).is_some_and(|p| p.is_file()) {
            break Ok(true);
          }
          let result = match run.slots.acquire().await {
            Ok(_slot) => fetch_host_blob(&client, &store, &id, &name).await,
            Err(_) => break Ok(false),
          };
          let missing = result.as_ref().is_err_and(|e| e.downcast_ref::<RemoteError>().is_some_and(|e| e.code() == "notFound"));
          if !missing || tokio::time::Instant::now() >= until {
            break result;
          }
          let wanted = run.shown.lock().get(&id).is_some_and(|s| {
            s.absent.contains(&name) || s.children.values().any(|c| c.absent.contains(&name))
          });
          if !wanted || !weak.upgrade().is_some_and(|m| m.host_copy_view(&run, &id) == Some(super::takeover::CopyView::Feed)) {
            break result;
          }
          // Back off without holding a download slot or queuing another fetch for this name.
          tokio::time::sleep(delay).await;
          delay = (delay * 2).min(Duration::from_secs(8));
        };
        run.blobs.lock().remove(&key);
        let Some(m) = weak.upgrade() else { return };
        match fetched {
          Ok(true) => m.blob_landed(&run, &id, &name),
          Ok(false) => m.log(&format!("remote run: {id}/{name} on {} is over {} MB, left there", run.alias, AUTO_BLOB_MAX >> 20)),
          Err(e) => m.log(&format!("remote run: {id}/{name} from {}: {e:#}", run.alias)),
        }
      });
    }
  }

  /// Fetch multiple missing blobs of session `id` from `run` in bounded `storeBlobsGet` batches (falling back to bounded
  /// parallel `storeBlobGet` calls against older helpers or transient partial errors). Returns the subset available locally.
  pub(in crate::session_manager) async fn ensure_host_blobs_batch(
    self: &Arc<Self>,
    run: &Arc<HostRun>,
    id: &str,
    names: &[String],
  ) -> HashSet<String> {
    self.ensure_host_blobs_batch_detailed(run, id, names).await.available
  }

  /// Detailed variant of `ensure_host_blobs_batch` distinguishing blobs now available locally from blobs confirmed
  /// permanently absent or oversized on the host (`confirmed_gone`), so transient network drops never wipe references.
  pub(in crate::session_manager) async fn ensure_host_blobs_batch_detailed(
    self: &Arc<Self>,
    run: &Arc<HostRun>,
    id: &str,
    names: &[String],
  ) -> BlobBatchOutcome {
    const BATCH_LIMIT: usize = 64;
    struct ClaimGuard<'a> {
      run: &'a HostRun,
      keys: Vec<String>,
    }
    impl Drop for ClaimGuard<'_> {
      fn drop(&mut self) {
        if !self.keys.is_empty() {
          let mut active = self.run.blobs.lock();
          for k in &self.keys {
            active.remove(k);
          }
        }
      }
    }

    let mut ready = HashSet::with_capacity(names.len());
    let mut confirmed_gone = HashSet::new();
    let mut missing = Vec::new();
    let mut seen = HashSet::with_capacity(names.len());
    for name in names {
      if !seen.insert(name.clone()) {
        continue;
      }
      if self.deps.store.blob_path(id, name).is_some_and(|p| p.is_file()) {
        ready.insert(name.clone());
      } else {
        missing.push(name.clone());
      }
    }
    if missing.is_empty() {
      return BlobBatchOutcome { available: ready, confirmed_gone };
    }
    let mut claimed = Vec::with_capacity(missing.len());
    let mut inflight = Vec::new();
    {
      let mut active = run.blobs.lock();
      for name in missing {
        let key = format!("{id}/{name}");
        if active.insert(key.clone()) {
          claimed.push((name, key));
        } else {
          inflight.push(name);
        }
      }
    }
    let fallback_names = if !claimed.is_empty() {
      let guard = ClaimGuard { run, keys: claimed.iter().map(|(_, k)| k.clone()).collect() };
      let all_batch_names: Vec<String> = claimed.iter().map(|(n, _)| n.clone()).collect();
      let mut need_fallback = Vec::new();
      if let Some(client) = self.deps.remote.as_ref().and_then(|c| c.client(&run.alias)) {
        let mut unsupported = false;
        for chunk in all_batch_names.chunks(BATCH_LIMIT) {
          if unsupported {
            need_fallback.extend(chunk.iter().cloned());
            continue;
          }
          match fetch_host_blobs_batch_rpc(&client, &self.deps.store, id, chunk).await {
            BatchRpcResult::Unsupported => {
              unsupported = true;
              need_fallback.extend(chunk.iter().cloned());
            }
            BatchRpcResult::Done { landed, gone, retry } => {
              // Publish each batch's landed blobs immediately so cancelling a later chunk never leaves views stale.
              for name in landed {
                if ready.insert(name.clone()) {
                  self.blob_landed(run, id, &name);
                }
              }
              confirmed_gone.extend(gone);
              need_fallback.extend(retry);
            }
          }
        }
      }
      drop(guard);
      need_fallback
    } else {
      Vec::new()
    };

    let mut parallel_wait: Vec<String> = fallback_names;
    parallel_wait.extend(inflight);
    if !parallel_wait.is_empty() {
      let sem = Arc::new(tokio::sync::Semaphore::new(8));
      let mut tasks = tokio::task::JoinSet::new();
      for name in parallel_wait {
        let sem = sem.clone();
        let run = run.clone();
        let id = id.to_owned();
        let store = self.deps.store.clone();
        let remote = self.deps.remote.clone();
        tasks.spawn(async move {
          let _permit = sem.acquire().await;
          let here = || store.blob_path(&id, &name).is_some_and(|p| p.is_file());
          if here() {
            return (name, true, false);
          }
          let key = format!("{id}/{name}");
          let inserted = run.blobs.lock().insert(key.clone());
          if !inserted {
            let until = tokio::time::Instant::now() + FETCH_WAIT;
            while run.blobs.lock().contains(&key) && tokio::time::Instant::now() < until {
              tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let ok = here();
            return (name, ok, false);
          }
          let _guard = ClaimGuard { run: &run, keys: vec![key] };
          match remote.as_ref().and_then(|c| c.client(&run.alias)) {
            Some(client) => match fetch_host_blob(&client, &store, &id, &name).await {
              Ok(true) => (name, true, false),
              Ok(false) => (name, false, true),
              Err(e) => {
                let not_found = e
                  .chain()
                  .find_map(|c| c.downcast_ref::<crate::remote::client::RemoteError>())
                  .is_some_and(|re| re.code() == "notFound" || re.code() == "invalid");
                (name, false, not_found)
              }
            },
            None => (name, false, false),
          }
        });
      }
      while let Some(res) = tasks.join_next().await {
        if let Ok((name, ok, gone)) = res {
          if ok {
            if ready.insert(name.clone()) {
              self.blob_landed(run, id, &name);
            }
          } else if gone {
            confirmed_gone.insert(name);
          }
        }
      }
    }
    BlobBatchOutcome { available: ready, confirmed_gone }
  }

  /// Batch a burst of history downloads (each rebuild touches the whole view). A lone image, such as a
  /// workspace file attached by path, has nothing to batch with and can reach the page immediately.
  fn blob_landed(self: &Arc<Self>, run: &Arc<HostRun>, id: &str, name: &str) {
    self.refresh_side_views(run, |child, s| child == id && s.absent.remove(name));
    let children = run.shown.lock().get_mut(id).map(|s| s.refresh_children(id, self, |n| n == name)).unwrap_or_default();
    for msg in children {
      for v in self.viewers_on(id, None) { v.emit(msg.clone()); }
    }
    let more = {
      let mut shown = run.shown.lock();
      let Some(s) = shown.get_mut(id) else { return };
      if !s.absent.remove(name) {
        return;
      }
      !s.absent.is_empty()
    };
    if !run.settling.lock().insert(id.to_owned()) {
      return;
    }
    let (weak, run, id) = (Arc::downgrade(self), run.clone(), id.to_owned());
    tokio::spawn(async move {
      if more {
        tokio::time::sleep(BLOB_SETTLE).await;
      }
      run.settling.lock().remove(&id);
      let Some(m) = weak.upgrade() else { return };
      let msg = {
        let mut shown = run.shown.lock();
        let Some(s) = shown.get_mut(&id) else { return };
        s.republish(&id, m.next_mirror_rev())
      };
      if let Some(msg) = msg {
        for v in m.viewers_on(&id, None) {
          v.emit(msg.clone());
        }
      }
    });
  }
}

/// Every `blob` a view (or a patch of one) names, whichever block holds it: images, attachments, embedded files
pub(super) fn blob_refs(v: &Value, session_id: &str, out: &mut Vec<String>) {
  match v {
    Value::Object(m) => {
      // Staged file attachments keep a file URI instead of a `blob` field. Only a file in this session's blob folder
      // is copied; workspace file links stay on the host.
      if m.get("kind").and_then(Value::as_str) == Some("file")
        && let Some(uri) = m.get("uri").and_then(Value::as_str)
        && let Some(path) = crate::platform::file_url::file_url_to_path(uri).map(std::path::PathBuf::from)
        && let Some(parent) = path.parent()
        && parent.file_name().is_some_and(|n| n == session_id)
        && parent.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "sessions")
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
      {
        out.push(name.to_owned());
      }
      for (k, x) in m {
        match (k.as_str(), x) {
          ("blob", Value::String(name)) => out.push(name.clone()),
          _ => blob_refs(x, session_id, out),
        }
      }
    }
    Value::Array(a) => a.iter().for_each(|x| blob_refs(x, session_id, out)),
    _ => {}
  }
}

fn strip(v: &mut Value, absent: &HashSet<String>) {
  match v {
    Value::Object(m) => {
      if m.get("blob").and_then(Value::as_str).is_some_and(|b| absent.contains(b)) {
        m.remove("blob");
      }
      m.values_mut().for_each(|x| strip(x, absent));
    }
    Value::Array(a) => a.iter_mut().for_each(|x| strip(x, absent)),
    _ => {}
  }
}

/// The view pages get of a host session: its parts without the `absent` blobs. Every block and attachment kind takes a
/// missing `blob` for a file that could not be read, so a page shows the rest and loads the file once the next view
/// names it
pub(super) fn without_blobs(id: &str, parts: &ViewParts, absent: &HashSet<String>, rev: i64, epoch: u64) -> Option<HostMsg> {
  // Only the pieces naming one are parsed again; the rest are shared as they are
  let mask = |raw: &RawValue| -> Option<Box<RawValue>> {
    if !absent.iter().any(|n| raw.get().contains(n.as_str())) {
      return Some(raw.to_owned());
    }
    let mut v: Value = serde_json::from_str(raw.get()).ok()?;
    strip(&mut v, absent);
    serde_json::value::to_raw_value(&v).ok()
  };
  let turns = parts.0.turns.iter().map(|t| mask(t)).collect::<Option<Vec<_>>>()?;
  let last = match &parts.0.last {
    Some(l) => Some(LastTurnParts { head: l.head.clone(), blocks: l.blocks.iter().map(|b| mask(b)).collect::<Option<Vec<_>>>()? }),
    None => None,
  };
  remote_view(id, &parts.0.head, rev, epoch, turns, last).map(|(_, msg)| msg)
}

/// One blob of a host session from the host's store into this machine's, written as it comes (`<sessions>/.partial/`)
/// and resumed from there after a cut. Blobs are named by their content, so a file that does not match the name is
/// refused. False when the host left it out as too large (`AUTO_BLOB_MAX`)
async fn fetch_host_blob(
  client: &crate::remote::client::RemoteClient,
  store: &crate::store::transcript_store::TranscriptStore,
  id: &str,
  name: &str,
) -> Result<bool> {
  use tokio::io::AsyncWriteExt;
  let ext = name.rsplit_once('.').map(|(_, e)| format!(".{e}")).unwrap_or_default();
  let dir = store.partial_dir();
  tokio::fs::create_dir_all(&dir).await?;
  let part = dir.join(format!("{id}-{name}"));
  let have = match tokio::fs::metadata(&part).await {
    Ok(m) if m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < PARTIAL_KEEP) => m.len(),
    _ => {
      let _ = tokio::fs::remove_file(&part).await;
      0
    }
  };
  let mut call = client.request("storeBlobGet", json!({ "id": id, "name": name, "offset": have, "max": AUTO_BLOB_MAX }));
  let mut file = tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await?;
  let reply = loop {
    match call.next().await {
      Some(Event::Chunk { stream, bytes }) if stream == "data" => file.write_all(&bytes).await?,
      Some(Event::Chunk { .. }) => {}
      Some(Event::Done(r)) => break r?,
      None => bail!("the connection ended"),
    }
  };
  file.flush().await?;
  drop(file);
  if reply.get("skipped").and_then(Value::as_bool) == Some(true) {
    if have == 0 {
      let _ = tokio::fs::remove_file(&part).await;
    }
    return Ok(false);
  }
  // A helper that does not resume (an older release a local build deployed) sent the whole blob after the kept piece
  if have > 0 && reply.get("offset").and_then(Value::as_u64) != Some(have) {
    let _ = tokio::fs::remove_file(&part).await;
    bail!("the host sent the blob from its start again; fetching it whole next time");
  }
  // A diff text blob is named by the text it holds compressed (`store::diff_texts`), every other blob by its bytes
  let fits = if crate::store::diff_texts::is_text_blob(name) {
    let bytes = tokio::fs::read(&part).await?;
    crate::store::diff_texts::decode(&bytes).is_ok_and(|text| crate::store::diff_texts::name_of(&text) == name)
  } else {
    let (check, ext_of) = (part.clone(), ext.clone());
    tokio::task::spawn_blocking(move || crate::store::transcript_store::blob_name_of_file(&ext_of, &check)).await?? == name
  };
  if !fits {
    let _ = tokio::fs::remove_file(&part).await;
    bail!("the host's bytes do not match the name");
  }
  store.adopt_blob(id, name, part).await?;
  Ok(true)
}

pub(in crate::session_manager) struct BlobBatchOutcome {
  pub available: HashSet<String>,
  pub confirmed_gone: HashSet<String>,
}

enum BatchRpcResult {
  Unsupported,
  Done { landed: HashSet<String>, gone: HashSet<String>, retry: Vec<String> },
}

/// Stream up to 64 blobs in one `storeBlobsGet` RPC into `.partial/` and batch-adopt every verified file.
/// Preserves already-completed streams if a later file or connection fails so remaining items retry individually.
async fn fetch_host_blobs_batch_rpc(
  client: &crate::remote::client::RemoteClient,
  store: &crate::store::transcript_store::TranscriptStore,
  id: &str,
  names: &[String],
) -> BatchRpcResult {
  use tokio::io::AsyncWriteExt;
  if names.is_empty() {
    return BatchRpcResult::Done { landed: HashSet::new(), gone: HashSet::new(), retry: Vec::new() };
  }
  let dir = store.partial_dir();
  if tokio::fs::create_dir_all(&dir).await.is_err() {
    return BatchRpcResult::Done { landed: HashSet::new(), gone: HashSet::new(), retry: names.to_vec() };
  }
  let mut call = client.request("storeBlobsGet", json!({ "id": id, "names": names, "max": AUTO_BLOB_MAX }));
  let mut current: Option<(String, std::path::PathBuf, tokio::fs::File)> = None;
  let mut received: Vec<(String, std::path::PathBuf)> = Vec::with_capacity(names.len());
  let seq = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
  let drop_current = |cur: Option<(String, std::path::PathBuf, tokio::fs::File)>| async move {
    if let Some((_, part, file)) = cur {
      drop(file);
      let _ = tokio::fs::remove_file(&part).await;
    }
  };
  let mut done_reply: Option<Value> = None;
  loop {
    match call.next().await {
      Some(Event::Chunk { stream, bytes }) => {
        let reuse = current.as_ref().is_some_and(|(cur_name, _, _)| cur_name == &stream);
        if !reuse {
          if let Some((done_name, done_path, mut done_file)) = current.take() {
            if done_file.flush().await.is_ok() {
              drop(done_file);
              received.push((done_name, done_path));
            } else {
              drop(done_file);
              let _ = tokio::fs::remove_file(&done_path).await;
            }
          }
          if !crate::store::transcript_store::is_blob_name(&stream) {
            continue;
          }
          let part = dir.join(format!("{id}-{stream}.batch-{}-{seq}", std::process::id()));
          match tokio::fs::File::create(&part).await {
            Ok(file) => current = Some((stream, part, file)),
            Err(_) => continue,
          }
        }
        if let Some((_, _, ref mut file)) = current
          && !bytes.is_empty()
          && file.write_all(&bytes).await.is_err()
        {
          drop_current(current.take()).await;
        }
      }
      Some(Event::Done(Ok(reply))) => {
        done_reply = Some(reply);
        break;
      }
      Some(Event::Done(Err(e))) if e.code() == "unknownOp" => {
        drop_current(current.take()).await;
        for (_, part) in received {
          let _ = tokio::fs::remove_file(&part).await;
        }
        return BatchRpcResult::Unsupported;
      }
      Some(Event::Done(Err(_))) | None => {
        // Connection dropped or RPC aborted: discard the in-flight partial stream, adopt any complete earlier files
        // whose content hash passes verification, and retry the rest individually.
        drop_current(current.take()).await;
        break;
      }
    }
  }
  if done_reply.is_some()
    && let Some((done_name, done_path, mut done_file)) = current.take()
  {
    if done_file.flush().await.is_ok() {
      drop(done_file);
      received.push((done_name, done_path));
    } else {
      drop(done_file);
      let _ = tokio::fs::remove_file(&done_path).await;
    }
  } else {
    drop_current(current.take()).await;
  }

  let mut landed = if received.is_empty() { HashSet::new() } else { store.adopt_blobs_batch(id, received).await };
  let mut gone = HashSet::new();
  if let Some(ref reply) = done_reply {
    for key in ["missing", "skipped"] {
      for name in reply[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
        gone.insert(name.to_owned());
      }
    }
    // Materialize verified zero-byte blobs (which emit no chunk frames on the wire)
    for name in reply["empty"].as_array().into_iter().flatten().filter_map(Value::as_str) {
      let ext = name.rsplit_once('.').map(|(_, e)| format!(".{e}")).unwrap_or_default();
      if crate::store::transcript_store::blob_name(&ext, b"") == name && store.put_blob(id, name, Vec::new()).await.is_ok() {
        landed.insert(name.to_owned());
      }
    }
  }
  let retry: Vec<String> = names
    .iter()
    .filter(|n| !landed.contains(*n) && !gone.contains(*n))
    .cloned()
    .collect();
  BatchRpcResult::Done { landed, gone, retry }
}
