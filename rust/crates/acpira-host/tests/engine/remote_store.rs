//! One session history per host (`remote/host_store.rs`): a record this engine keeps for a host folder gets a copy in the
//! host's own store through the real helper, with the folder as the host names it and no category; a record written
//! while the host was away is copied when it connects, with its blobs; a deletion here removes the copy there, even one
//! made while the host was away and this engine restarted since; a copy the host updated later, or deleted and still
//! holds in its trash, is not replaced

#![cfg(unix)]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acpira_host::remote::host_store::HostMirror;
use acpira_host::store::record::SessionRecord;
use acpira_host::store::transcript_store::TranscriptStore;
use acpira_shared::remote::ConnectionOp;
use serde_json::{Value, json};

use crate::remote_connections::Lab;

fn record(id: &str, cwd: &str, updated_at: &str) -> Arc<SessionRecord> {
  Arc::new(
    serde_json::from_value(json!({ "id": id, "agent": "acpira", "cwd": cwd, "title": id, "category": "c1", "createdAt": updated_at,
      "updatedAt": updated_at, "turns": [], "controls": { "modes": [], "options": [] }, "commands": [] }))
    .unwrap(),
  )
}

fn host_sessions(lab: &Lab) -> PathBuf {
  lab.host_home().join(".acpira").join("sessions")
}

fn read(path: &std::path::Path) -> Option<Value> {
  serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// What the gone hook was told: the host, and the session or None for "read the list again"
type GoneLog = Arc<Mutex<Vec<(String, Option<String>)>>>;

async fn until(what: &str, mut pred: impl FnMut() -> bool) {
  let t0 = std::time::Instant::now();
  while !pred() {
    assert!(t0.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn records_in_a_host_folder_have_their_copy_in_the_hosts_store() {
  let lab = Lab::new();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  // `add` connects at once: stop it, so the first record is written while the host is away
  connections.op(ConnectionOp::Disconnect { alias: "example-host".into() }).await.unwrap();
  let local = lab.path().join("engine").join("sessions");
  let store = TranscriptStore::new(local.clone(), Arc::new(|_: &str| {}), None);

  // Written before the host is reached, with a blob: copied once it connects (the comparison reads the index)
  let (blob, _) = store.save_blob("s-early", ".png", b"picture").await.unwrap();
  store.flush(record("s-early", "ssh://example-host/home/u/app", "2026-10-01T00:00:00.000Z")).await.unwrap();
  store.flush(record("s-here", "/work/x", "2026-10-01T00:00:00.000Z")).await.unwrap();
  store.sync_index(&[], &HashSet::new()).await.unwrap();

  let mirror = HostMirror::with_batch(connections.clone(), store.clone(), &lab.path().join("engine"), Arc::new(|_: &str| {}), Duration::from_millis(50));
  let gone: GoneLog = Default::default();
  let g = gone.clone();
  mirror.set_gone_hook(Arc::new(move |alias: &str, id: Option<&str>| g.lock().unwrap().push((alias.to_owned(), id.map(str::to_owned)))));
  mirror.start();
  connections.op(ConnectionOp::Connect { alias: "example-host".into(), accept_new_machine: false }).await.unwrap();

  let early = host_sessions(&lab).join("s-early.json");
  until("the early record's copy", || early.exists()).await;
  let copy = read(&early).unwrap();
  assert_eq!(copy["cwd"], "/home/u/app", "the host's own path");
  assert!(copy.get("category").is_none(), "categories are this machine's list");
  until("its blob", || host_sessions(&lab).join("s-early").join(&blob).exists()).await;
  assert!(!host_sessions(&lab).join("s-here.json").exists(), "a local folder's record never leaves");

  // Written while connected: copied with the next batch
  store.flush(record("s-live", "ssh://example-host/home/u/app", "2026-10-02T00:00:00.000Z")).await.unwrap();
  let live = host_sessions(&lab).join("s-live.json");
  until("the live record's copy", || live.exists()).await;

  // Updated later on the host: an older write here does not replace it
  let mut newer = read(&live).unwrap();
  newer["updatedAt"] = json!("2026-10-09T00:00:00.000Z");
  newer["title"] = json!("continued on the host");
  std::fs::write(&live, serde_json::to_vec(&newer).unwrap()).unwrap();
  store.flush(record("s-live", "ssh://example-host/home/u/app", "2026-10-03T00:00:00.000Z")).await.unwrap();
  tokio::time::sleep(Duration::from_millis(500)).await;
  assert_eq!(read(&live).unwrap()["title"], "continued on the host");

  // Deleted here: the host's list drops it at once, then the copy and its blobs go
  store.trash("s-early").await.unwrap();
  assert!(gone.lock().unwrap().contains(&("example-host".into(), Some("s-early".into()))));
  until("the early copy removed", || !early.exists() && !host_sessions(&lab).join("s-early").exists()).await;
  until("the host's list asked for again", || gone.lock().unwrap().contains(&("example-host".into(), None))).await;

  // Deleted on the host and still in its trash: not brought back
  let trash = host_sessions(&lab).join("trash");
  std::fs::create_dir_all(&trash).unwrap();
  std::fs::rename(&live, trash.join("s-live.json")).unwrap();
  store.flush(record("s-live", "ssh://example-host/home/u/app", "2026-10-10T00:00:00.000Z")).await.unwrap();
  tokio::time::sleep(Duration::from_millis(500)).await;
  assert!(!live.exists(), "a deletion on the host stands while its undo window lasts");

  // Deleted while the host is away, and this engine restarted before it is back: the deletion still reaches it
  store.flush(record("s-away", "ssh://example-host/home/u/app", "2026-10-11T00:00:00.000Z")).await.unwrap();
  let away = host_sessions(&lab).join("s-away.json");
  until("the away record's copy", || away.exists()).await;
  connections.op(ConnectionOp::Disconnect { alias: "example-host".into() }).await.unwrap();
  store.trash("s-away").await.unwrap();
  let tombs = lab.path().join("engine").join("run").join("remote").join("gone.json");
  let filed = |id: &str| read(&tombs).is_some_and(|t| t["example-host"].as_array().is_some_and(|ids| ids.contains(&json!(id))));
  until("the deletion filed", || filed("s-away")).await;
  mirror.stop();
  let mirror = HostMirror::with_batch(connections.clone(), store.clone(), &lab.path().join("engine"), Arc::new(|_: &str| {}), Duration::from_millis(50));
  mirror.start();
  connections.op(ConnectionOp::Connect { alias: "example-host".into(), accept_new_machine: false }).await.unwrap();
  until("the away copy removed", || !away.exists()).await;
  until("the deletion unfiled", || !filed("s-away")).await;

  // Moved off the host to a local folder: the host's standby copy is removed cleanly
  store.flush(record("s-moved", "ssh://example-host/home/u/app", "2026-10-12T00:00:00.000Z")).await.unwrap();
  let moved = host_sessions(&lab).join("s-moved.json");
  until("the moved record's copy", || moved.exists()).await;
  store.flush(record("s-moved", "/work/local", "2026-10-12T00:00:01.000Z")).await.unwrap();
  store.notify_left_cwd("s-moved", "ssh://example-host/home/u/app");
  until("the old host copy removed after move", || !moved.exists()).await;
  assert_eq!(store.load("s-moved").await.unwrap().cwd, "/work/local");

  mirror.stop();
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn built_in_logs_sync_and_taken_over_histories_preserve_diverged_local_work_without_deleting_the_host() {
  use acpira_shared::transcript::Turn;
  let lab = Lab::new();
  let connections = lab.engine("continuity");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  connections.ensure("example-host", Duration::from_secs(30)).await.unwrap();
  let root = lab.path().join("continuity");
  let store = TranscriptStore::new(root.join("sessions"), Arc::new(|_: &str| {}), None);
  store.set_purge_hook(acpira_host::runtime::builtin_purge_hook(root.clone(), Arc::new(|_: &str| {})));
  let mirror = HostMirror::with_batch(connections.clone(), store.clone(), &root, Arc::new(|_: &str| {}), Duration::from_millis(50));
  mirror.start();
  let host = TranscriptStore::new(host_sessions(&lab), Arc::new(|_: &str| {}), None);
  for diverged in [false, true] {
    let id = if diverged { "diverged-copy" } else { "ancestor-copy" };
    let sid = format!("native-{id}");
    let mut local = (*record(id, "ssh://example-host/work", "2026-10-01T00:00:00.000Z")).clone();
    local.acp_session_id = Some(sid.clone());
    local.turns = serde_json::from_value(json!([
      { "role": "user", "text": "shared question" },
      { "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "shared answer" }] }
    ])).unwrap();
    let (blob, _) = store.save_blob(id, ".txt", b"branch attachment").await.unwrap();
    let logs = root.join("agent/sessions");
    std::fs::create_dir_all(&logs).unwrap();
    let native = format!("{{\"type\":\"session\",\"id\":\"{sid}\",\"cwd\":\"/work\",\"format\":1}}\n");
    std::fs::write(logs.join(format!("{sid}.jsonl")), &native).unwrap();
    store.flush(Arc::new(local.clone())).await.unwrap();
    let remote_log = lab.host_home().join(".acpira/agent/sessions").join(format!("{sid}.jsonl"));
    until("native log synced", || std::fs::read_to_string(&remote_log).ok().as_deref() == Some(&native)).await;
    let appended = format!("{native}{{\"type\":\"item\",\"t\":2,\"item\":{{\"role\":\"user\",\"parts\":[{{\"text\":\"follow-up\"}}]}}}}\n");
    std::fs::write(logs.join(format!("{sid}.jsonl")), &appended).unwrap();
    local.updated_at = "2026-10-01T00:00:05.000Z".into();
    store.flush(Arc::new(local.clone())).await.unwrap();
    until("native log appended incrementally", || std::fs::read_to_string(&remote_log).ok().as_deref() == Some(&appended)).await;
    connections.op(ConnectionOp::Disconnect { alias: "example-host".into() }).await.unwrap();
    let mut remote = host.load(id).await.unwrap();
    remote.copy_of = None;
    remote.updated_at = "2026-10-02T00:00:00.000Z".into();
    remote.turns.push(serde_json::from_value::<Turn>(json!({ "role": "user", "text": "host continuation" })).unwrap());
    host.flush(Arc::new(remote.clone())).await.unwrap();
    if diverged {
      local.turns.push(serde_json::from_value::<Turn>(json!({ "role": "user", "text": "offline local continuation" })).unwrap());
      local.updated_at = "2026-10-03T00:00:00.000Z".into();
      store.flush(Arc::new(local)).await.unwrap();
    }
    connections.op(ConnectionOp::Connect { alias: "example-host".into(), accept_new_machine: false }).await.unwrap();
    until("local identity retired", || !crate::support::listed(&root.join("sessions"), id)).await;
    assert_eq!(host.load(id).await.unwrap().turns, remote.turns);
    assert!(std::fs::read_to_string(&remote_log).unwrap() == appended);
    let tombs = read(&root.join("run/remote/gone.json")).unwrap_or(json!({}));
    assert!(!tombs.to_string().contains(id), "{tombs}");
    let list = store.load_index().await.unwrap();
    if diverged {
      let branch = list.iter().find(|s| s.id != id && crate::support::listed(store.dir(), &s.id)).unwrap();
      let saved = store.load(&branch.id).await.unwrap();
      assert!(saved.history_pending && saved.history_context && saved.acp_session_id.is_none());
      assert_eq!(saved.forked_from.unwrap().session_id, id);
      assert!(serde_json::to_string(&saved.turns).unwrap().contains("offline local continuation"));
      assert_eq!(store.read_blob(&branch.id, &blob).await.unwrap(), b"branch attachment");
    } else {
      assert!(list.iter().all(|s| s.id != id));
    }
    let stamp = connections.client("example-host").unwrap().call("storeStat", json!({ "ids": [id] })).await.unwrap();
    assert_eq!(stamp.value["records"][id]["takenOver"], true);
  }
  mirror.stop();
  connections.dispose();
}

/// A session with work in flight says so on its copy, the host's guard against a second agent in the same folder; the
/// host's answer to a takeover there is looked for while the work runs, since a turn waiting on a quiet command writes
/// no record that would bring it back
#[tokio::test(flavor = "multi_thread")]
async fn a_running_sessions_copy_says_so_and_a_takeover_there_is_noticed_without_another_write() {
  let lab = Lab::new();
  let connections = lab.engine("running");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  connections.ensure("example-host", Duration::from_secs(30)).await.unwrap();
  let root = lab.path().join("running");
  let store = TranscriptStore::new(root.join("sessions"), Arc::new(|_: &str| {}), None);
  let mirror = HostMirror::with_batch(connections.clone(), store.clone(), &root, Arc::new(|_: &str| {}), Duration::from_millis(50));
  let busy: Arc<Mutex<HashSet<String>>> = Default::default();
  let b = busy.clone();
  mirror.set_busy_hook(Arc::new(move |id: &str| b.lock().unwrap().contains(id)));
  let retired: Arc<Mutex<Vec<String>>> = Default::default();
  let r = retired.clone();
  mirror.set_retire_hook(Arc::new(move |id, _host| {
    r.lock().unwrap().push(id);
    Some(Box::pin(async { Ok(()) }))
  }));
  mirror.start();
  let says_running = |id: &str| read(&host_sessions(&lab).join(format!("{id}.json"))).map(|c| c["copyOf"]["running"] == true);

  // Work that ends without another record write still reaches the host
  busy.lock().unwrap().insert("s-ends".into());
  store.flush(record("s-ends", "ssh://example-host/work", "2026-10-01T00:00:00.000Z")).await.unwrap();
  until("the copy marked running", || says_running("s-ends") == Some(true)).await;
  busy.lock().unwrap().clear();
  until("the copy no longer running", || says_running("s-ends") == Some(false)).await;
  store.flush(record("s-idle", "ssh://example-host/work", "2026-10-01T00:00:00.000Z")).await.unwrap();
  until("an idle session's copy", || says_running("s-idle") == Some(false)).await;

  // Taken over on the host while the work runs here, and nothing is written here meanwhile
  busy.lock().unwrap().insert("s-taken".into());
  store.flush(record("s-taken", "ssh://example-host/work", "2026-10-01T00:00:00.000Z")).await.unwrap();
  until("the copy marked running", || says_running("s-taken") == Some(true)).await;
  let host = TranscriptStore::new(host_sessions(&lab), Arc::new(|_: &str| {}), None);
  let mut owned = host.load("s-taken").await.unwrap();
  owned.copy_of = None;
  owned.updated_at = "2026-10-02T00:00:00.000Z".into();
  host.flush(Arc::new(owned)).await.unwrap();
  until("the takeover noticed here", || retired.lock().unwrap().iter().any(|id| id == "s-taken")).await;
  assert!(!retired.lock().unwrap().iter().any(|id| id != "s-taken"));

  mirror.stop();
  connections.dispose();
}
