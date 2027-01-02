//! Saving on shutdown, soft deletion, the index and the warm process

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_turn_is_persisted_before_shutdown_releases_the_session() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let id = m.active_id().unwrap();
  let prompt = m.spawn_handle(json!({ "type": "send", "text": "slow" }));
  until(|| m.active().is_some_and(|a| last_turn(&a)["blocks"].as_array().is_some_and(|b| b.iter().any(|b| b["streaming"] == true))), 5000).await;
  m.dispose().await;
  prompt.await.unwrap();
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let record = v(store.load(&id).await.unwrap());
  let last = last_turn(&record);
  expect_match(&last, json!({ "stop": "cancelled" }));
  assert!(last["endedAt"].is_number());
  assert!(last["blocks"].as_array().unwrap().iter().any(|b| b["streaming"] == false));
}

/// A link to a session this engine never listed (copied from another machine) says it is not stored here, not that a
/// record went missing; the shells hand such links over when they cannot read the catalogue themselves
#[tokio::test(flavor = "multi_thread")]
async fn selecting_a_session_never_stored_here_says_so_and_keeps_the_current_one() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let a = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  m.handle(json!({ "type": "selectSession", "id": a })).await;
  m.handle(json!({ "type": "selectSession", "id": "00000000-0000-4000-8000-000000000000" })).await;
  until(|| !m.toasts().is_empty(), 2000).await;
  assert!(m.toasts().iter().any(|t| t.contains("isn't stored here")), "{:?}", m.toasts());
  assert_eq!(m.active_id().as_deref(), Some(a.as_str()), "not the most recent session instead");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_is_soft_restore_brings_it_back_and_rename_and_pin_land_in_the_index() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let a = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  m.new_session(None).await;
  let b = m.active_id().unwrap();
  assert_eq!(m.session_ids(), [b.clone(), a.clone()]);
  m.handle(json!({ "type": "renameSession", "id": a, "title": "第一条" })).await;
  m.handle(json!({ "type": "pinSession", "id": a, "pinned": true })).await;
  // The list follows each change on the next flush (16 ms), where the TS manager rebuilt it inside onChange
  until(|| m.sessions()[0]["id"] == a.as_str(), 2000).await;
  expect_match(&m.sessions()[0], json!({ "id": a, "title": "第一条", "pinned": true }));
  // delete the current session b → active switches to a, b's file moved to the trash (out of the live directory, so no other window lists it)
  m.handle(json!({ "type": "deleteSession", "id": b })).await;
  assert_eq!(m.session_ids(), [a.clone()]);
  assert_eq!(m.active_id().as_deref(), Some(a.as_str()));
  assert_eq!(m.active().unwrap()["title"], "第一条");
  assert!(!listed(dir.path(), &b));
  assert!(trashed(dir.path(), &b));
  m.handle(json!({ "type": "restoreSession", "id": b })).await;
  assert_eq!(sorted(m.session_ids()), sorted(vec![a.clone(), b.clone()]));
  assert!(listed(dir.path(), &b));
  // delete a again, then reopen the manager: only b left in the index
  m.handle(json!({ "type": "deleteSession", "id": a })).await;
  assert_eq!(m.active_id().as_deref(), Some(b.as_str()));
  m.dispose().await;
  assert!(!listed(dir.path(), &a));
  assert!(!trashed(dir.path(), &a));
  let m2 = Mgr::new(dir.path(), Opts::with_agents(Value::Null, "fake"));
  m2.init().await;
  assert_eq!(m2.session_ids(), [b]);
  m2.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_record_stays_listed_and_reports_a_diagnostic_error() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let first = Mgr::new(dir.path(), Opts::fake(&fake));
  first.init().await;
  first.new_session(None).await;
  let id = first.active_id().unwrap();
  first.handle(json!({ "type": "send", "text": "hi" })).await;
  first.dispose().await;

  let second = Mgr::new(dir.path(), Opts::fake(&fake));
  second.init().await;
  assert!(second.session_ids().contains(&id));
  // The body is in the database: a row that no longer matches its hash is what a damaged record looks like there
  rusqlite::Connection::open(dir.path().join("sessions.db")).unwrap().execute("UPDATE item SET hash = zeroblob(16) WHERE session_id = ?1", [&id]).unwrap();
  second.m.select_session_for(&second.v, &id).await;
  assert!(second.session_ids().contains(&id));
  assert!(second.toasts().iter().any(|text| text.contains("SESSION_RECORD_CORRUPT")), "{:?}", second.toasts());
  // The viewer that picked it is told too: a page waiting for the view shows the reason instead of waiting on
  let told = second.events.lock().unwrap().iter().any(|e| e["type"] == "sessionUnavailable" && e["id"] == id.as_str() && e["reason"].as_str().is_some_and(|r| r.contains("SESSION_RECORD_CORRUPT")));
  assert!(told, "{:?}", second.events.lock().unwrap());
  second.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_session_on_an_empty_session_keeps_the_process() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let a = m.active_id().unwrap();
  m.new_session(None).await;
  assert_eq!(m.active_id().as_deref(), Some(a.as_str()));
  assert_eq!(m.session_ids(), [a]);
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_session_takes_the_warm_process_started_at_init() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  assert!(m.logs().iter().any(|l| l.contains("reuse warm")), "{:#?}", m.logs());
  assert_eq!(m.active().unwrap()["status"], "ready");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_session_ignores_path_like_ids() {
  let fake = fake_or_skip!();
  let parent = tempfile::tempdir().unwrap();
  let dir = parent.path().join("sessions");
  let m = Mgr::new(&dir, Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let id = m.active_id().unwrap();
  let marker = parent.path().join("keep");
  std::fs::write(&marker, "x").unwrap();
  m.handle(json!({ "type": "deleteSession", "id": ".." })).await;
  m.handle(json!({ "type": "deleteSession", "id": "/etc/passwd" })).await;
  assert_eq!(m.active_id().as_deref(), Some(id.as_str()));
  assert!(marker.exists());
  m.dispose().await;
}

// Deleting a session ends its agent process right away (session/close, then the kill), the one on screen and a
// background one alike, without waiting for the undo window or the idle release; undo reopens it through the ordinary
// restore
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_session_closes_its_agent_process_at_once() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let native = dir.path().join("native");
  std::fs::create_dir(&native).unwrap();
  let close_log = dir.path().join("close.log");
  let env = json!({ "env": { "FAKE_SESSION_DIR": native, "FAKE_CLOSE_LOG": close_log } });
  let m = Mgr::new(&dir.path().join("sessions"), Opts::with_agents(fake.setting(env), "fake"));
  m.init().await;
  let acp_id = |id: &str| m.sessions().iter().find(|s| s["id"] == id).unwrap()["acpSessionId"].as_str().unwrap().to_owned();
  let closed = |acp: &str| std::fs::read_to_string(&close_log).unwrap_or_default().lines().any(|l| l == acp);
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  let a = m.active_id().unwrap();
  let a_acp = acp_id(&a);
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  let b = m.active_id().unwrap();
  let b_acp = acp_id(&b);
  // A background session: gone from the live map, its native session closed and its lease returned
  m.handle(json!({ "type": "deleteSession", "id": a })).await;
  assert!(m.view_of(&a).is_none());
  until(|| closed(&a_acp), 5000).await;
  // The finished turn's pin goes from its post-save task, which may still be in flight when the process is gone
  until(|| !m.m.leased().contains(&a), 5000).await;
  // The one on screen: the viewer moves on and the process still goes
  m.handle(json!({ "type": "deleteSession", "id": b })).await;
  assert_ne!(m.active_id().as_deref(), Some(b.as_str()));
  until(|| closed(&b_acp), 5000).await;
  until(|| !m.m.leased().contains(&b), 5000).await;
  // Undo brings the entry back; opening it resumes the same native session
  m.handle(json!({ "type": "restoreSession", "id": a })).await;
  m.m.select_session_for(&m.v, &a).await;
  assert_eq!(m.active().unwrap()["status"], "ready", "{:#?}", m.logs());
  assert_eq!(acp_id(&a), a_acp);
  assert_eq!(turns_len(m.active()), 2);
  m.dispose().await;
}

// An index summary written before acpSessionId existed is patched once and the debounced index write persists it,
// so the next listing (or another window) does not re-read the record
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_index_summary_gains_its_acp_session_id_and_the_index_file_is_updated() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let native = dir.path().join("native");
  std::fs::create_dir(&native).unwrap();
  let sessions = dir.path().join("sessions");
  let store = TranscriptStore::new(sessions.clone(), Arc::new(|_: &str| {}), None);
  let (acp_id, record) = foreign_native_session(&fake, &native, &store, "/tmp").await;
  store.flush(Arc::new(record.clone())).await.unwrap();
  // Rewrite the index the way a build without the field left it
  let mut stale = v(record.summary());
  stale.as_object_mut().unwrap().remove("acpSessionId");
  std::fs::write(sessions.join("index.json"), serde_json::to_string(&json!([stale])).unwrap()).unwrap();
  let m = Mgr::new(&sessions, Opts::with_agents(fake.setting(json!({ "env": { "FAKE_SESSION_DIR": native } })), "fake"));
  m.init().await;
  m.m.list_native_sessions("fake", m.m.folder_for(None, None)).await.unwrap();
  // The catalogue is the list every engine reads now; the legacy index is only its first import
  let index = || -> Option<String> {
    let db = rusqlite::Connection::open(sessions.join("sessions.db")).ok()?;
    let summary: String = db.query_row("SELECT summary FROM session WHERE id = ?1", [record.id.as_str()], |row| row.get(0)).ok()?;
    serde_json::from_str::<Value>(&summary).ok()?["acpSessionId"].as_str().map(str::to_owned)
  };
  until(|| index().as_deref() == Some(acp_id.as_str()), 5000).await;
  m.dispose().await;
}

// Foreign copies stay process-free until execution; list actions are ordinary local operations.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_another_machine_left_here_stands_by_and_allows_local_list_edits() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let at = "2026-10-01T00:00:00.000Z";
  let record = |id: &str, machine: &str, running: bool| {
    serde_json::to_vec(&json!({ "id": id, "agent": "fake", "cwd": "/work/app", "title": id, "createdAt": at, "updatedAt": at,
      "turns": [], "controls": { "modes": [], "options": [] }, "commands": [], "copyOf": { "machine": machine, "name": "Studio", "running": running } }))
    .unwrap()
  };
  let (me, _) = acpira_host::remote::host_store::this_machine();
  std::fs::write(dir.path().join("s-far.json"), record("s-far", "machine-elsewhere", false)).unwrap();
  std::fs::write(dir.path().join("s-own.json"), record("s-own", me, false)).unwrap();
  std::fs::write(dir.path().join("s-old.json"), record("s-old", me, true)).unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;

  // A stale running flag from this machine cannot require renaming on another device.
  m.handle(json!({ "type": "renameSession", "id": "s-old", "title": "My old copy", "seq": 1 })).await;
  assert_eq!(m.store.load("s-old").await.unwrap().title, "My old copy");

  m.handle(json!({ "type": "selectSession", "id": "s-far" })).await;
  until(|| m.active().is_some_and(|a| a["id"] == "s-far" && a["status"] == "ready"), 5000).await;
  assert!(m.active().unwrap()["error"].is_null());
  assert!(m.m.live_session("s-far").is_none());
  m.handle(json!({ "type": "renameSession", "id": "s-far", "title": "Renamed here" })).await;
  let renamed = m.store.load("s-far").await.unwrap();
  assert_eq!(renamed.title, "Renamed here");
  assert!(renamed.copy_of.is_none());
  m.handle(json!({ "type": "deleteSession", "id": "s-far" })).await;
  assert!(!m.session_ids().contains(&"s-far".to_owned()));
  assert!(dir.path().join("trash/s-far.json").exists());

  m.handle(json!({ "type": "selectSession", "id": "s-own" })).await;
  until(|| m.active().is_some_and(|a| a["id"] == "s-own" && a["status"] != "readonly"), 5000).await;
  m.dispose().await;
}

// The storage upkeep on a month-old record: its blob is shared with another session's copy, the record packs into a
// stub, and opening it gives back every turn and the whole diff texts; the first write after that keeps the big texts
// as blobs (one per distinct text), which a fresh engine reads back on demand
#[tokio::test(flavor = "multi_thread")]
async fn upkeep_packs_a_cold_record_and_diff_texts_come_back_from_blobs() {
  use std::time::{Duration, SystemTime};
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let (a, b, c) = ("a\n".repeat(20_000), "b\n".repeat(20_000), "c\n".repeat(20_000));
  let edit = |id: &str, old: &str, new: &str| {
    json!({ "type": "tool_call", "id": id, "kind": "edit", "verb": "Edit", "status": "completed",
      "content": { "type": "diff", "lines": [{ "kind": "add", "text": "x" }], "source": { "path": "/w/a.ts", "oldText": old, "newText": new } } })
  };
  let record = json!({ "id": "cold", "agent": "fake", "cwd": "/w", "title": "cold", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
    "turns": [
      { "role": "user", "text": "edit it", "attachments": [{ "kind": "image", "blob": "abcdabcdabcdabcd.png", "mimeType": "image/png" }] },
      { "role": "agent", "blocks": [edit("t1", &a, &b), edit("t2", &b, &c)] },
    ],
    "controls": { "modes": [], "options": [] }, "commands": [] });
  let path = dir.path().join("cold.json");
  std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
  for s in ["cold", "other"] {
    std::fs::create_dir_all(dir.path().join(s)).unwrap();
    std::fs::write(dir.path().join(s).join("abcdabcdabcdabcd.png"), b"the same image").unwrap();
  }
  let month_ago = SystemTime::now() - Duration::from_secs(40 * 24 * 3600);
  std::fs::File::options().write(true).open(&path).unwrap().set_modified(month_ago).unwrap();

  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  let report = m.m.run_upkeep(SystemTime::now()).await;
  assert_eq!((report.packed_sessions, report.shared), (1, 14), "{report:?}");
  assert!(std::fs::metadata(&path).unwrap().len() < 2_000, "a stub is left");
  assert!(same_file::is_same_file(dir.path().join("cold/abcdabcdabcdabcd.png"), dir.path().join("other/abcdabcdabcdabcd.png")).unwrap());

  m.handle(json!({ "type": "selectSession", "id": "cold" })).await;
  until(|| m.active().is_some_and(|v| v["id"] == "cold" && turns_in(&v) == 2), 5000).await;
  let src = m.m.diff_source("cold", "t2", 0, None).await.unwrap();
  assert_eq!((src.old_text.len(), src.new_text == c), (b.len(), true));
  // A write of the reopened session moves it into the database: the whole record again, its diff texts as three blobs
  // (b is shared by both edits), the file a small stub with the new title
  m.handle(json!({ "type": "renameSession", "id": "cold", "title": "renamed" })).await;
  until(|| std::fs::read_to_string(&path).is_ok_and(|t| t.contains("renamed") && t.contains("acpira-sqlite:")), 5000).await;
  let raw = String::from_utf8(m.store.body_text("cold", false).unwrap()).unwrap();
  assert!(raw.contains("oldBlob") && raw.len() < 10_000 && !raw.contains("acpira-packed:"), "{} bytes", raw.len());
  let texts = std::fs::read_dir(dir.path().join("cold")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".zst")).count();
  // Plus the cold-pack archive (stale and unused from here on) and the pre-migration one
  assert_eq!(texts, 5);
  assert!(dir.path().join("cold/record.json.zst").exists());
  m.dispose().await;

  // A fresh engine reads the texts back from the blobs
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.handle(json!({ "type": "selectSession", "id": "cold" })).await;
  until(|| m.active().is_some_and(|v| v["id"] == "cold" && turns_in(&v) == 2), 5000).await;
  let src = m.m.diff_source("cold", "t1", 0, None).await.unwrap();
  assert!(src.old_text == a && src.new_text == b && !src.omitted);
  let bases = m.m.edit_bases("cold").await;
  assert_eq!(bases, vec![("/w/a.ts".to_owned(), Some(a.clone()))]);
  m.dispose().await;
}
