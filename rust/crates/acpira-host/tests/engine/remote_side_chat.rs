//! Two real engines and a fake SSH transport. The peer has one shared view for the parent.

#![cfg(unix)]

use acpira_shared::remote::ConnectionOp;
use acpira_shared::sidecar::InitialView;
use serde_json::{Value, json};

use crate::remote_connections::Lab;
use crate::remote_peer::{StopEngines, wait};
use crate::session_manager::{Mgr, Opts, record_events};

#[tokio::test(flavor = "multi_thread")]
async fn remote_side_chat_streams_only_to_its_owner_and_survives_popout_and_dock() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let home = lab.host_home().join(".acpira");
  let work = lab.path().join("work");
  std::fs::create_dir_all(&home).unwrap();
  std::fs::create_dir_all(&work).unwrap();
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&fake.setting(json!({ "name": "Host Fake" }))).unwrap()).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let connections = lab.engine("client");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let dir = tempfile::tempdir().unwrap();
  let mut opts = Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  opts.ssh_local_agents.lock().unwrap().insert("fake".into(), false);
  let m = Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "newSession", "agent": "fake", "cwd": folder })).await;
  wait(&m, "negotiated peer", 30_000, || m.active().is_some_and(|v| v["status"] == "ready" && v["remoteAuth"]["sideChat"] == true)).await;
  let parent = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "sessionId": parent, "text": "parent topic" })).await;
  wait(&m, "parent reply", 15_000, || m.active().is_some_and(|v| v["turns"][1]["stop"].is_string())).await;
  let side = |key: &str, op: Value| json!({ "type": "sideChat", "requestId": key, "sessionId": parent, "op": op });
  let other = m.m.attach(Some(InitialView::Empty { empty: true }));
  let events = record_events(&other);
  m.handle_on(&other, json!({ "type": "selectSession", "id": parent })).await;

  let create = side("same", json!({ "action": "create", "agent": "fake", "turnIndex": 1 }));
  m.handle(create.clone()).await;
  let snapshot = |key: &str| m.events.lock().unwrap().iter()
    .find(|e| e["type"] == "sideChat" && e["requestId"] == key && e["session"].is_object()).map(|e| e["session"].clone());
  wait(&m, "branch window", 15_000, || snapshot("same").is_some()).await;
  let first = snapshot("same").unwrap();
  let child = first["id"].as_str().unwrap();
  assert_eq!(first["earlier"]["turns"], 2);
  assert_eq!(first["turns"], json!([]));
  assert_eq!(first["cwd"], folder);
  assert_eq!(first["remoteAuth"]["agent"]["name"], "Host Fake");
  assert_eq!(m.m.session_cwd(child), Some(folder.clone()));
  assert!(!m.store.has_record(child).await);
  assert!(!events.lock().unwrap().iter().any(|e| e["type"] == "sideChat"));
  let send = |text: &str| json!({ "type": "send", "sessionId": child, "text": text });
  m.handle(send("first")).await;
  // An empty branch can receive a whole first turn (no common prefix). Its stop and idle state
  // can also arrive in separate frames.
  wait(&m, "first prompt and reply", 15_000, || {
    let events = m.events.lock().unwrap();
    let mut frames = events.iter().filter(|e| e["requestId"] == "same" && (e["patch"]["id"] == child || e["session"]["id"] == child));
    let stopped = frames.clone().any(|e| {
      e["patch"]["turns"].to_string().contains("end_turn") || e["session"]["turns"].to_string().contains("end_turn")
    });
    stopped && frames.next_back().is_some_and(|e| e["patch"]["view"]["running"] == false || e["session"]["running"] == false)
  }).await;
  m.handle_on(&other, create).await;
  wait(&m, "independent draft", 15_000, || events.lock().unwrap().iter().any(|e| e["requestId"] == "same" && e["session"]["id"].is_string())).await;
  let draft = events.lock().unwrap().iter().find(|e| e["requestId"] == "same").unwrap()["session"]["id"].clone();
  assert_ne!(draft, child);
  wait(&m, "host listing both children", 5000, || m.sessions().iter().any(|s| s["id"] == draft && s["remoteSideChat"] == true)).await;
  m.handle(send("slow")).await;
  wait(&m, "text delta in branch window", 15_000, || m.events.lock().unwrap().iter().any(|e| {
    e["requestId"] == "same" && e["patch"]["id"] == child && e["patch"]["keep"] == 3 && e["patch"]["textAppend"].is_string()
      && e["patch"]["view"]["cwd"] == folder && e["patch"]["view"]["remoteAuth"]["sideChat"] == true
      && e["patch"]["view"]["earlier"]["rounds"] == 1
  })).await;
  assert!(!events.lock().unwrap().iter().any(|e| e["patch"]["id"] == child));
  m.handle(json!({ "type": "stop", "sessionId": child })).await;
  m.handle_on(&other, json!({ "type": "deselectSession", "id": parent })).await;
  wait(&m, "draft discarded on leaving the shared view", 10_000, || !m.sessions().iter().any(|s| s["id"] == draft)).await;
  assert_eq!(m.active_id().as_ref(), Some(&parent));
  let handoff = |key: &str, text: &str| side(key, json!({ "action": "handoff", "id": child, "turnIndex": 3, "text": text }));
  m.handle(handoff("same", "selected finding")).await;
  wait(&m, "selected text in the main thread", 15_000, || m.active().is_some_and(|v| {
    v["turns"][2]["text"].as_str().is_some_and(|s| s.contains("selected finding")) && v["running"] == false
  })).await;

  // Desktop attaches the OS window before committing the pop-out. Its request must use the child's peer view.
  m.handle_on(&other, json!({ "type": "selectSession", "id": child })).await;
  wait(&m, "standalone full view", 15_000, || m.active_of(&other).is_some_and(|v| v["turns"][3]["stop"].is_string())).await;
  m.handle(side("same", json!({ "action": "close" }))).await;
  let before = m.events.lock().unwrap().iter().filter(|e| e["requestId"] == "same").count();
  m.handle_on(&other, handoff("standalone:send", "another finding")).await;
  wait(&m, "standalone receipt", 15_000, || events.lock().unwrap().iter().any(|e| e == &json!({ "type": "sideChat", "requestId": "standalone:send" }))).await;
  assert!(!m.events.lock().unwrap().iter().any(|e| e["requestId"] == "standalone:send"));
  m.handle(side("docked", json!({ "action": "open", "id": child }))).await;
  wait(&m, "docked branch snapshot", 10_000, || snapshot("docked").is_some()).await;
  assert_eq!(snapshot("docked").unwrap()["id"], child);
  m.m.detach(&other);
  m.handle(send("after dock")).await;
  wait(&m, "prompt in docked pane", 15_000, || m.events.lock().unwrap().iter().any(|e| {
    e["requestId"] == "docked" && e["patch"]["turns"].to_string().contains("after dock")
  })).await;
  assert_eq!(before, m.events.lock().unwrap().iter().filter(|e| e["requestId"] == "same").count());
  m.handle(side("empty", json!({ "action": "create", "agent": "fake", "turnIndex": 1 }))).await;
  wait(&m, "empty draft", 10_000, || snapshot("empty").is_some()).await;
  let empty = snapshot("empty").unwrap()["id"].clone();
  wait(&m, "draft listed before pop-out", 10_000, || m.sessions().iter().any(|s| s["id"] == empty)).await;
  let pop = m.m.attach(Some(InitialView::Id(empty.as_str().unwrap().to_owned())));
  m.m.ensure_active_for(&pop).await;
  wait(&m, "empty pop-out", 15_000, || m.active_of(&pop).is_some_and(|s| s["id"] == empty)).await;
  m.handle(side("empty", json!({ "action": "close" }))).await;
  m.handle_on(&pop, side("standalone", json!({ "action": "close", "discardEmpty": true }))).await;
  m.m.detach(&pop);
  wait(&m, "closed standalone draft removed", 10_000, || !m.sessions().iter().any(|s| s["id"] == empty)).await;

  connections.op(ConnectionOp::Disconnect { alias: "example-host".into() }).await.unwrap();
  wait(&m, "subscription failed on disconnect", 10_000, || m.events.lock().unwrap().iter().any(|e| {
    e["type"] == "sideChat" && e["requestId"] == "docked" && e["error"].is_string()
  })).await;
  wait(&m, "capability withdrawn", 5000, || m.active().is_none_or(|s| s["remoteAuth"]["sideChat"] != true)
    && m.sessions().iter().all(|s| s["remoteSideChat"] != true)).await;
  m.dispose().await;
  connections.dispose();
}
