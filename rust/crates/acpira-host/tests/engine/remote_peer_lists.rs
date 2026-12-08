//! Remote run's session lists over the peer wire: list scopes, list patches, project subscriptions and workspace
//! windows against the host's engine. Shares the fake host and helpers of `remote_peer.rs`

#![cfg(unix)]

use std::time::Duration;

use acpira_host::remote::peer::PeerLink;
use acpira_shared::remote::ConnectionOp;
use serde_json::{Value, json};

use crate::remote_connections::Lab;
use crate::remote_peer::{ME, StopEngines, list_record, next_of, wait};

#[tokio::test(flavor = "multi_thread")]
async fn peer_list_scopes_filter_the_wire_and_leave_other_views_independent() {
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host = lab.host_home().join(".acpira/sessions");
  std::fs::create_dir_all(&host).unwrap();
  for (id, cwd, pinned) in [("s-visible", "/visible", false), ("s-hidden", "/hidden", true), ("s-nested", "ssh://other/nested", false)] {
    std::fs::write(host.join(format!("{id}.json")), serde_json::to_vec(&list_record(id, cwd, id, pinned)).unwrap()).unwrap();
  }
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let client = connections.ensure("example-host", Duration::from_secs(30)).await.unwrap();
  let mut link = PeerLink::connect(&client, None, ME).await.unwrap();
  for (view, initial, expected) in [
    ("P", json!({ "sessionList": { "folders": ["/visible"] } }), vec!["s-visible"]),
    ("E", json!({ "sessionList": { "folders": [] } }), vec![]),
    ("S", json!({ "sessionList": { "folders": [] }, "session": "s-hidden" }), vec![]),
    ("Q", json!({ "empty": true }), vec!["s-hidden", "s-nested", "s-visible"]),
  ] {
    link.send(&json!({ "type": "attachView", "viewId": view, "host": "sidebar", "initial": initial }));
    link.send(&json!({ "type": "webviewMessage", "viewId": view, "message": { "type": "ready" } }));
    let init = next_of(&mut link, |v| v["viewId"] == view && v["message"]["type"] == "init").await;
    let mut ids: Vec<_> = init["message"]["state"]["sessions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, expected, "initial wire list for {view}");
    let after = next_of(&mut link, |v| v["viewId"] == view && v["message"]["type"] == "sessions").await;
    assert_eq!(after["message"]["sessions"], init["message"]["state"]["sessions"], "post-init list stays scoped even after a pre-init push");
  }
  link.send(&json!({ "type": "webviewMessage", "viewId": "Q", "message": { "type": "renameSession", "id": "s-hidden", "title": "Changed hidden" } }));
  loop {
    let e = next_of(&mut link, |v| v["message"]["type"] == "sessions").await;
    assert_ne!(e["viewId"], "P", "hidden updates must not resend an unchanged scoped list: {e}");
    assert_ne!(e["viewId"], "E", "an empty scoped list must stay silent: {e}");
    if e["viewId"] == "S" {
      assert_eq!(e["message"]["sessions"], json!([]), "a transcript view must not resend the full list");
    }
    if e["message"]["sessions"].as_array().unwrap().iter().any(|s| s["title"] == "Changed hidden") {
      break;
    }
  }
  // A search crosses the list scope once, returning only matching local summaries, never another host's list.
  link.send(&json!({ "type": "webviewMessage", "viewId": "P", "message": { "type": "searchSessions", "query": "needle", "seq": 42 } }));
  let hits = next_of(&mut link, |v| v["message"]["type"] == "sessionHits").await;
  let hits = hits["message"]["hits"].as_array().unwrap();
  assert_eq!(hits.len(), 2, "nested host results cannot recurse");
  assert!(hits.iter().all(|h| h["summary"]["id"] == h["id"] && h["snippet"].as_str().unwrap().contains("needle")));
  link.send(&json!({ "type": "setSessionList", "viewId": "P", "scope": { "folders": ["/hidden"] } }));
  let changed = next_of(&mut link, |v| v["viewId"] == "P" && v["message"]["type"] == "sessions").await;
  assert_eq!(changed["message"]["sessions"].as_array().unwrap().len(), 1);
  assert_eq!(changed["message"]["sessions"][0]["id"], "s-hidden");
  drop(link);
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_taking_list_patches_gets_only_the_changed_entries() {
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host = lab.host_home().join(".acpira/sessions");
  std::fs::create_dir_all(&host).unwrap();
  for id in ["s-a", "s-b", "s-c"] {
    std::fs::write(host.join(format!("{id}.json")), serde_json::to_vec(&list_record(id, "/w", id, false)).unwrap()).unwrap();
  }
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let client = connections.ensure("example-host", Duration::from_secs(30)).await.unwrap();
  let mut link = PeerLink::connect(&client, None, ME).await.unwrap();
  link.send(&json!({ "type": "attachView", "viewId": "L", "host": "sidebar", "initial": { "empty": true } }));
  link.send(&json!({ "type": "webviewMessage", "viewId": "L", "message": { "type": "ready", "listPatches": true } }));
  let init = next_of(&mut link, |v| v["message"]["type"] == "init").await;
  let held: Vec<acpira_shared::transcript::SessionSummary> = serde_json::from_value(init["message"]["state"]["sessions"].clone()).unwrap();
  assert_eq!(held.len(), 3);
  link.send(&json!({ "type": "webviewMessage", "viewId": "L", "message": { "type": "renameSession", "id": "s-b", "title": "Changed" } }));
  // The corrective list after init equals init's: nothing goes, so the first list message is the rename's patch
  let e = next_of(&mut link, |v| matches!(v["message"]["type"].as_str(), Some("sessions" | "sessionsPatch"))).await;
  assert_eq!(e["message"]["type"], "sessionsPatch", "{e}");
  let patch: acpira_shared::sessions_patch::SessionsPatch = serde_json::from_value(e["message"]["patch"].clone()).unwrap();
  let entries: Vec<_> = patch.runs.iter().filter_map(|r| match r {
    acpira_shared::sessions_patch::ListRun::Entry(s) => Some(s.id.as_str()),
    _ => None,
  }).collect();
  assert_eq!(entries, ["s-b"], "only the renamed entry is resent");
  assert_eq!((patch.base, patch.rev), (0, 1), "init's list is revision 0");
  let next = acpira_shared::sessions_patch::apply(&held, 0, &patch).unwrap();
  assert!(next.iter().any(|s| s.id == "s-b" && s.title == "Changed"));
  // A page that lost track asks again and gets the whole list
  link.send(&json!({ "type": "webviewMessage", "viewId": "L", "message": { "type": "resyncSessions" } }));
  let whole = next_of(&mut link, |v| v["message"]["type"] == "sessions").await;
  assert_eq!(whole["message"]["sessions"].as_array().unwrap().len(), 3);
  drop(link);
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn project_subscriptions_prune_caches_and_query_hidden_sessions_on_demand() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let home = lab.host_home().join(".acpira");
  let host = home.join("sessions");
  std::fs::create_dir_all(&host).unwrap();
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&fake.setting(json!({}))).unwrap()).unwrap();
  let work = lab.path().join("hostfs/work");
  let hidden = lab.path().join("hostfs/hidden");
  std::fs::create_dir_all(&work).unwrap();
  std::fs::create_dir_all(&hidden).unwrap();
  for (id, path, title) in [("s-visible", &work, "Visible"), ("s-hidden", &hidden, "Hidden pin"), ("s-link", &hidden, "Link only")] {
    std::fs::write(host.join(format!("{id}.json")), serde_json::to_vec(&list_record(id, &path.to_string_lossy(), title, true)).unwrap())
      .unwrap();
  }
  let folder = format!("ssh://example-host{}", work.display());
  let hidden_folder = format!("ssh://example-host{}", hidden.display());
  let dir = tempfile::tempdir().unwrap();
  std::fs::write(
    dir.path().join("categories.json"),
    serde_json::to_vec(&json!({ "categories": [], "collapsedProjects": [], "projects": [folder] })).unwrap(),
  )
  .unwrap();
  let cache = dir.path().join("lease-home/run/remote/example-host.sessions.json");
  std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
  std::fs::write(
    &cache,
    serde_json::to_vec(&json!([
      { "id": "s-hidden", "cwd": hidden_folder, "title": "Old full-list cache", "agent": "fake", "updatedAt": "2026-10-01T00:00:00.000Z" }
    ]))
    .unwrap(),
  )
  .unwrap();
  let cached = || serde_json::from_slice::<Value>(&std::fs::read(&cache).unwrap()).unwrap();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts.clone());
  m.init().await;
  assert!(m.sessions().iter().all(|s| s["id"] != "s-hidden"), "legacy cache is narrowed before exposure");
  wait(&m, "the subscribed project", 30_000, || m.session_ids() == vec!["s-visible"]).await;
  assert_eq!(cached().as_array().unwrap().len(), 1);
  m.handle(json!({ "type": "pinSession", "id": "s-hidden", "pinned": false })).await;
  wait(&m, "a hidden result's pin routed to its owner", 15_000, || {
    serde_json::from_slice::<Value>(&std::fs::read(host.join("s-hidden.json")).unwrap()).unwrap()["pinned"] != true
  })
  .await;
  // Link-only opens without ever searching or registering its folder, and without retaining its siblings.
  m.handle(json!({ "type": "selectSession", "id": "s-link" })).await;
  wait(&m, "a hidden session opened by id", 30_000, || m.active().is_some_and(|v| v["id"] == "s-link" && v["cwd"] == hidden_folder)).await;
  assert_eq!(m.m.folder_for(Some(&m.v), None).as_deref(), Some(hidden_folder.as_str()), "file actions follow the opened view, not the project list");
  assert_eq!(m.session_ids(), vec!["s-visible"]);
  for query in ["Hidden pin", "needle", "Fake"] {
    let hits = m.m.search_sessions_for(&m.v, query).await;
    assert!(
      hits.iter().any(|h| h.id == "s-hidden" && h.summary.as_ref().is_some_and(|s| s.cwd == hidden_folder)),
      "remote title/content/agent search: {query}"
    );
    assert_eq!(m.session_ids(), vec!["s-visible"], "search results never enter the subscription");
    assert_eq!(cached().as_array().unwrap().len(), 1, "search results never enter the disk cache");
  }
  assert!(m.m.search_sessions_for(&m.v, "").await.is_empty());
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": hidden_folder })).await;
  wait(&m, "the newly added project", 15_000, || m.sessions().len() == 3).await;
  assert_eq!(cached().as_array().unwrap().len(), 3);
  m.handle(json!({ "type": "categoryOp", "op": "removeProject", "cwd": hidden_folder })).await;
  assert_eq!(m.session_ids(), vec!["s-visible"], "removal prunes memory immediately");
  assert_eq!(cached().as_array().unwrap().len(), 1, "removal prunes the offline cache immediately");
  m.dispose().await;
  let restarted = crate::session_manager::Mgr::new(dir.path(), opts);
  restarted.init().await;
  wait(&restarted, "the scoped reconnect", 30_000, || {
    !restarted.m.host_engines().is_empty() && restarted.session_ids() == vec!["s-visible"]
  })
  .await;
  assert_eq!(cached().as_array().unwrap().len(), 1);
  restarted.dispose().await;
  connections.dispose();
}

// A host's list narrows to the registered projects only while every connected window is a project shell: a window with
// a workspace attaching widens it to all of the host's sessions, and its leaving narrows it again
#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_window_widens_a_host_list_the_project_shells_narrow() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let home = lab.host_home().join(".acpira");
  let host = home.join("sessions");
  std::fs::create_dir_all(&host).unwrap();
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&fake.setting(json!({}))).unwrap()).unwrap();
  let (work, other) = (lab.path().join("hostfs/work"), lab.path().join("hostfs/other"));
  for (id, path) in [("s-work", &work), ("s-other", &other)] {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(host.join(format!("{id}.json")), serde_json::to_vec(&list_record(id, &path.to_string_lossy(), id, false)).unwrap()).unwrap();
  }
  let dir = tempfile::tempdir().unwrap();
  let projects = json!({ "categories": [], "collapsedProjects": [], "projects": [format!("ssh://example-host{}", work.display())] });
  std::fs::write(dir.path().join("categories.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  wait(&m, "the project-scoped host list", 30_000, || m.session_ids() == vec!["s-work"]).await;

  let window = acpira_host::session_manager::ViewerShell {
    cwd: std::sync::Arc::new(|| "/tmp".into()),
    projects: std::sync::Arc::new(|| false),
    scope: std::sync::Arc::new(|| "workspace".into()),
  };
  let v = m.m.attach_in(None, Some(window));
  wait(&m, "the whole host list", 30_000, || m.session_ids().len() == 2).await;
  m.m.detach(&v);
  wait(&m, "the narrowed host list again", 30_000, || m.session_ids() == vec!["s-work"]).await;
  m.dispose().await;
  connections.dispose();
}
