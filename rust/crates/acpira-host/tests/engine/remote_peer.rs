//! Remote run's wire (`remote/peer.rs`): this engine reaches the host's engine through the helper's `engine` op as a
//! peer, the host starts that engine when none runs and keeps it past the connection, and a second link finds the same
//! one. The host is this machine behind the fake ssh, with its home under the test's directory

#![cfg(unix)]

use std::time::Duration;

use acpira_host::remote::peer::{PeerHello, PeerLink};
use acpira_shared::remote::ConnectionOp;
use serde_json::{Value, json};

use crate::remote_connections::Lab;

/// Stops every engine started for a test's fake host when the test ends, a failing one too: they run detached from
/// the helper and would outlive the test. Found by their `--home`, the fake host's data root, so an engine a retry
/// started after the test last looked goes too
struct StopEngines(String);

impl StopEngines {
  fn for_lab(lab: &Lab) -> StopEngines {
    StopEngines(format!("--home {}", lab.path().join("host").join(".acpira").display()))
  }
}

impl Drop for StopEngines {
  fn drop(&mut self) {
    // `--`: the pattern starts with `--home`, which BSD pkill otherwise reads as an option and kills nothing
    let _ = std::process::Command::new("pkill").args(["-TERM", "-f", "--", &self.0]).status();
  }
}

/// `until` that names what it waited for and shows the manager's log when it gives up
async fn wait(m: &crate::session_manager::Mgr, what: &str, ms: u64, mut pred: impl FnMut() -> bool) {
  let t0 = std::time::Instant::now();
  while !pred() {
    assert!(t0.elapsed() < Duration::from_millis(ms), "timed out waiting for {what}; active: {:?}\nlog: {:#?}", m.active(), m.logs());
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

const ME: PeerHello<'static> = PeerHello { version: "test", capabilities: &["toast"], host_language: "en" };

async fn next_of(link: &mut PeerLink, pred: impl Fn(&Value) -> bool) -> Value {
  tokio::time::timeout(Duration::from_secs(30), async {
    loop {
      let v = link.recv().await.expect("the host's engine closed the connection");
      if pred(&v) {
        return v;
      }
    }
  })
  .await
  .expect("no such envelope from the host's engine")
}

fn list_record(id: &str, cwd: &str, title: &str, pinned: bool) -> Value {
  json!({ "id": id, "agent": "fake", "cwd": cwd, "title": title, "pinned": pinned,
    "createdAt": "2026-10-01T00:00:00.000Z", "updatedAt": "2026-10-01T00:00:00.000Z",
    "turns": [{ "role": "user", "text": "conversation needle" }],
    "controls": { "modes": [], "options": [] }, "commands": [] })
}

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

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_reaches_the_hosts_engine_which_outlives_the_connection() {
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let client = connections.ensure("example-host", Duration::from_secs(30)).await.unwrap();

  let mut link = PeerLink::connect(&client, None, ME).await.expect("connected to the host's engine");
  let pid = link.hello_ok["sidecar"]["pid"].as_u64().expect("the engine's pid") as i32;
  // It keeps a client's built-in agent settings for the sessions that client drives (`remote/host_models.rs`)
  assert!(link.hello_ok["features"].as_array().unwrap().iter().any(|f| f == acpira_host::remote::host_models::SET_FEATURE));
  assert_ne!(pid as u32, std::process::id());
  link.send(&json!({ "type": "attachView", "viewId": "P", "host": "sidebar", "initial": { "mostRecent": true } }));
  link.send(&json!({ "type": "webviewMessage", "viewId": "P", "message": { "type": "ready" } }));
  let init = next_of(&mut link, |v| v["type"] == "hostMessage" && v["message"]["type"] == "init").await;
  assert_eq!(init["viewId"], "P");
  // The host's pages list this machine among the computers reaching it, by the name its hello gave and the address
  // the host's engine read off the helper's SSH login (the fake ssh sets one as sshd does)
  link.send(&json!({ "type": "webviewMessage", "viewId": "P", "message": { "type": "connections" } }));
  let hosts = next_of(&mut link, |v| v["type"] == "hostMessage" && v["message"]["type"] == "connections").await;
  let me = acpira_host::remote::host_store::this_machine();
  assert_eq!(hosts["message"]["inbound"], json!([{ "machine": me.0, "name": me.1, "address": "203.0.113.7" }]));
  drop(link);

  // The engine stays for the next connection, which finds it rather than starting another
  tokio::time::sleep(Duration::from_millis(300)).await;
  // SAFETY: kill with signal 0 only checks that the process exists
  assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "the host's engine outlives the connection");
  let again = PeerLink::connect(&client, None, ME).await.expect("connected again");
  assert_eq!(again.hello_ok["sidecar"]["pid"].as_u64(), Some(pid as u64));
  drop(again);

  // SAFETY: SIGTERM to the engine this test started; it runs its normal teardown
  unsafe { libc::kill(pid, libc::SIGTERM) };
  let gone = async {
    // SAFETY: as above, existence only
    while unsafe { libc::kill(pid, 0) } == 0 {
      tokio::time::sleep(Duration::from_millis(50)).await;
    }
  };
  tokio::time::timeout(Duration::from_secs(10), gone).await.expect("the host's engine ended on SIGTERM");
  connections.dispose();
}

/// Remote run end to end on this engine's side: an agent `sshLocalAgents` keeps on the host runs in the host's engine, whose sessions join the local list as
/// `ssh://` folders, a new session in a folder there starts on the host and is shown here, and a rename goes there
#[tokio::test(flavor = "multi_thread")]
async fn a_cli_agent_in_a_host_folder_runs_in_the_hosts_engine_and_lists_here() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let home = lab.host_home().join(".acpira");
  std::fs::create_dir_all(&home).unwrap();
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&fake.setting(json!({}))).unwrap()).unwrap();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let work = lab.path().join("hostfs").join("work");
  std::fs::create_dir_all(&work).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  // An installed external ACP runs here by default now; these cases test the host engine's run
  opts.ssh_local_agents.lock().unwrap().insert("fake".into(), false);
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;

  m.handle(json!({ "type": "newSession", "agent": "fake", "cwd": folder })).await;
  wait(&m, "the new session on the host", 30_000, || m.active().is_some_and(|v| v["cwd"] == folder.as_str())).await;
  let id = m.active_id().unwrap();
  wait(&m, "the host's list", 15_000, || m.sessions().iter().any(|s| s["id"] == id.as_str())).await;
  let listed = m.sessions().into_iter().find(|s| s["id"] == id.as_str()).unwrap();
  assert_eq!(listed["cwd"], folder.as_str());
  assert_eq!(m.m.session_cwd(&id).as_deref(), Some(folder.as_str()));
  // Started there, by the host's own engine: no record of it here
  assert!(!dir.path().join(format!("{id}.json")).exists());

  m.handle(json!({ "type": "renameSession", "id": id, "title": "On the host" })).await;
  wait(&m, "the rename", 15_000, || m.sessions().iter().any(|s| s["id"] == id.as_str() && s["title"] == "On the host")).await;

  // A prompt from here runs there; its turns come back through the host's patches, rebuilt into this engine's views
  m.handle(json!({ "type": "send", "sessionId": id, "text": "hello from here" })).await;
  wait(&m, "the prompt's turns", 30_000, || {
    m.active().is_some_and(|v| v["turns"].as_array().is_some_and(|t| t.len() >= 2) && v["running"] == false)
  })
  .await;
  let view = m.active().unwrap();
  assert!(view["turns"][0].to_string().contains("hello from here"), "{view}");
  assert_eq!(view["cwd"], folder.as_str());
  assert!(!m.logs().iter().any(|l| l.contains("out of step")), "every patch from the host applied: {:?}", m.logs());

  // Editing the first message must run on the host too, including its stale-edit errors and its completion.
  let turn = &view["turns"][0];
  let edit: acpira_shared::protocol::EditTurnRequest = serde_json::from_value(json!({
    "sessionId": id, "turnIndex": 0, "turnCount": view["turns"].as_array().unwrap().len(),
    "originalText": turn["text"], "turnId": turn["id"], "text": "hello from here", "settings": turn["settings"]
  })).unwrap();
  let mut stale = edit.clone();
  stale.original_text = "out of date".into();
  let error = m.m.edit_turn(stale).await.expect_err("the host must reject a stale edit");
  assert_eq!(error.to_string(), acpira_host::i18n::t("history.stale"));
  assert_eq!(m.active().unwrap()["turns"][0]["text"], "hello from here");
  m.m.edit_turn(edit.clone()).await.expect("an unchanged first message can be resent");
  wait(&m, "the resent first message", 30_000, || {
    m.active().is_some_and(|v| v["turns"][0]["text"] == "hello from here" && v["turns"][0]["edited"] == true && v["running"] == false)
  }).await;

  // Context split and leaf reads forward to the host engine once the session has a usage figure.
  m.handle(json!({ "type": "send", "sessionId": id, "text": "usage-devin" })).await;
  wait(&m, "the usage turn on the host", 30_000, || {
    m.active().is_some_and(|v| v["turns"].as_array().is_some_and(|t| t.len() >= 4) && v["running"] == false && v["usage"]["used"] == 5000)
  }).await;
  let summary = m.m.session_context(&id, false).await.expect("host session context summary");
  assert_eq!((summary.used, summary.size, summary.estimated), (5000, 100_000, true));
  assert!(!summary.categories.is_empty());
  assert!(summary.categories.iter().all(|c| c.nodes.is_none()));
  let detailed = m.m.session_context(&id, true).await.expect("host session context detail");
  let chat = detailed.categories.iter().find(|c| c.id == acpira_shared::context::ContextCategory::Chat).expect("chat category");
  let msg = chat
    .nodes
    .as_ref()
    .and_then(|turns| turns.iter().find_map(|t| t.children.as_ref()?.iter().find(|n| n.kind == acpira_shared::context::ContextNodeKind::Message)))
    .expect("user message leaf");
  let item = m.m.session_context_item(&id, &detailed.rev, &msg.id).await.expect("host context leaf content");
  assert!(matches!(item, acpira_shared::context::ContextContent::Text { ref text, .. } if text == "hello from here"), "{item:?}");
  assert_eq!(m.m.session_context_raw(&id).await, Ok(None));

  // The host's engine tells only a shell of its own: a turn its list showed at work is announced here once it settles
  m.handle(json!({ "type": "send", "sessionId": id, "text": "slow" })).await;
  wait(&m, "the finished host turn announced here", 30_000, || {
    m.attentions.lock().unwrap().iter().any(|a| a.session_id == id && a.kind == acpira_host::session_manager::AttentionKind::Done)
  }).await;

  // Another page (a paired phone) opens the cached host view. Selecting it must read the host's mark too, even when
  // a desktop page keeps that view alive and the mark was explicitly kept while it was on screen.
  m.handle(json!({ "type": "setSessionUnread", "id": id, "unread": true })).await;
  wait(&m, "the host's unread mark", 15_000, || m.sessions().iter().any(|s| s["id"] == id.as_str() && s["state"] == "unread")).await;
  let phone = m.m.attach(Some(acpira_shared::sidecar::InitialView::Empty { empty: true }));
  m.handle_on(&phone, json!({ "type": "selectSession", "id": id })).await;
  wait(&m, "the phone reading the shared host view", 15_000, || m.sessions().iter().any(|s| s["id"] == id.as_str() && s["state"].is_null())).await;
  m.handle_on(&phone, json!({ "type": "deselectSession", "id": id })).await;
  assert_eq!(m.active_id().as_deref(), Some(id.as_str()), "leaving the phone must keep the desktop's view");
  m.m.detach(&phone);

  // A deletion completes through the list view, so leaving the shown view cannot swallow its receipt. Undo still routes
  // to the host after the id has left its list (and the shown view was detached here).
  m.handle(json!({ "type": "deleteSession", "id": id, "requestId": "host-delete" })).await;
  wait(&m, "the delete receipt", 15_000, || {
    m.events.lock().unwrap().iter().any(|e| e == &json!({ "type": "deleteSessionResult", "requestId": "host-delete", "undo": true }))
  })
  .await;
  wait(&m, "the removed host entry", 15_000, || !m.session_ids().contains(&id)).await;
  m.handle(json!({ "type": "deselectSession", "id": id })).await;
  m.handle(json!({ "type": "restoreSession", "id": id })).await;
  wait(&m, "undo on the host", 15_000, || m.sessions().iter().any(|s| s["id"] == id.as_str() && s["title"] == "On the host")).await;
  assert!(!dir.path().join(format!("{id}.json")).exists(), "undo must not create a local copy");

  // The host's engine goes away: the list keeps what it last said
  let engines = m.m.host_engines();
  assert_eq!(engines.len(), 1, "{engines:?}");
  for (_, pid) in &engines {
    // SAFETY: SIGTERM to the host engine this test started
    unsafe { libc::kill(*pid as i32, libc::SIGTERM) };
  }
  wait(&m, "the host's engine to go", 15_000, || m.m.host_engines().is_empty()).await;
  assert!(m.sessions().iter().any(|s| s["id"] == id.as_str() && s["title"] == "On the host"), "the cached list stays");
  let error = m.m.edit_turn(edit).await.expect_err("an offline host must reject an edit");
  assert_eq!(error.to_string(), acpira_host::i18n::tp("host.remoteUnreachable", &[("host", "example-host")]));
  assert!(m.m.session_context(&id, false).await.is_none(), "an offline host has no context report");
  assert_eq!(
    m.m.session_context_raw(&id).await,
    Err(acpira_host::i18n::tp("host.remoteUnreachable", &[("host", "example-host")])),
    "an offline host reports unreachable for raw context"
  );
  m.dispose().await;
  for (_, pid) in engines {
    // SAFETY: SIGTERM to the host engine this test started
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    let gone = async {
      // SAFETY: existence only
      while unsafe { libc::kill(pid as i32, 0) } == 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
      }
    };
    tokio::time::timeout(Duration::from_secs(10), gone).await.expect("the host's engine ended on SIGTERM");
  }
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_edit_lost_in_flight_reports_an_unknown_outcome() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let home = lab.host_home().join(".acpira");
  std::fs::create_dir_all(&home).unwrap();
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&fake.setting(json!({ "env": { "FAKE_NEW_DELAY_MS": "5000" } }))).unwrap()).unwrap();
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&work).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let dir = tempfile::tempdir().unwrap();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  // An installed external ACP runs here by default now; these cases test the host engine's run
  opts.ssh_local_agents.lock().unwrap().insert("fake".into(), false);
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "newSession", "agent": "fake", "cwd": folder })).await;
  wait(&m, "the host session ready", 30_000, || m.active().is_some_and(|v| v["cwd"] == folder && v["status"] == "ready")).await;
  let id = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "sessionId": id, "text": "first" })).await;
  wait(&m, "the completed reply", 30_000, || {
    m.active().is_some_and(|v| v["turns"].as_array().is_some_and(|t| t.len() == 2) && v["running"] == false)
  }).await;
  let view = m.active().unwrap();
  let turn = &view["turns"][0];
  let edit: acpira_shared::protocol::EditTurnRequest = serde_json::from_value(json!({
    "sessionId": id, "turnIndex": 0, "turnCount": 2, "originalText": turn["text"], "turnId": turn["id"],
    "text": "changed", "settings": turn["settings"]
  })).unwrap();
  let manager = m.m.clone();
  let pending = tokio::spawn(async move { manager.edit_turn(edit).await });
  wait(&m, "the host accepting the edit", 15_000, || m.active().is_some_and(|v| v["running"] == true)).await;
  connections.op(ConnectionOp::Disconnect { alias: "example-host".into() }).await.unwrap();
  let error = tokio::time::timeout(Duration::from_secs(15), pending).await.unwrap().unwrap().expect_err("the receipt was lost");
  assert!(error.to_string().contains(&acpira_host::i18n::t("subagents.disconnectedNote")), "{error}");
  m.dispose().await;
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_session_page_in_a_host_folder_gets_the_hosts_models() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  // The host's engine knows its CLI's models from a session of its own; this machine knows none
  let store = lab.host_home().join(".acpira/sessions");
  std::fs::create_dir_all(&store).unwrap();
  let mut record = list_record("s-host", "/work", "host", false);
  record["controls"]["options"] = json!([{ "id": "model", "name": "Model", "value": "host-model",
    "options": [{ "id": "host-model", "name": "Host model" }] }]);
  std::fs::write(store.join("s-host.json"), serde_json::to_vec(&record).unwrap()).unwrap();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  // An installed external ACP runs here by default now; these cases test the host engine's run
  opts.ssh_local_agents.lock().unwrap().insert("fake".into(), false);
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;

  let folder = "ssh://example-host/work";
  let value = |c: &[acpira_shared::transcript::ConfigControl]| c.first().and_then(|c| c.value.clone());
  let t0 = std::time::Instant::now();
  let answer = loop {
    let answer = m.m.host_controls("fake", folder, false).await;
    if answer.as_ref().is_some_and(|a| !a.controls.is_empty()) {
      break answer.unwrap();
    }
    assert!(t0.elapsed() < Duration::from_secs(30), "no answer from the host's engine; log: {:#?}", m.logs());
    tokio::time::sleep(Duration::from_millis(100)).await;
  };
  assert_eq!(value(&answer.controls).as_deref(), Some("host-model"));
  assert!(m.m.host_controls("fake", "/work", false).await.is_none(), "a local folder is answered here");
  assert!(m.m.known_controls("fake").await.is_empty(), "the host's models never join this machine's");
  // The built-in agent there reads this machine's settings once a push found them kept apart (`settings_apart`): answered here
  assert_eq!(connections.engine_offers("example-host", acpira_host::remote::host_models::SET_FEATURE), Some(true));
  connections.set_settings_apart("example-host", true);
  assert!(m.m.host_controls("acpira", folder, false).await.is_none());

  // The host's engine goes away: the last answer stands in
  for (_, pid) in m.m.host_engines() {
    // SAFETY: SIGTERM to the host engine this test started
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
  }
  wait(&m, "the host's engine to go", 15_000, || m.m.host_engines().is_empty()).await;
  let cached = m.m.host_controls("fake", folder, false).await.unwrap();
  assert_eq!(value(&cached.controls).as_deref(), Some("host-model"));
  m.dispose().await;
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_driven_here_and_the_hosts_own_list_once() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let work = lab.path().join("hostfs").join("work");
  std::fs::create_dir_all(&work).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let record = |id: &str, cwd: &str, title: &str| {
    let at = "2026-10-01T00:00:00.000Z";
    serde_json::to_vec(&json!({ "id": id, "agent": "fake", "cwd": cwd, "title": title, "createdAt": at, "updatedAt": at,
      "turns": [], "controls": { "modes": [], "options": [] }, "commands": [] }))
    .unwrap()
  };
  // A session this machine drives in the host folder, its copy in the host's store under another title, and one of the
  // host's own
  let dir = tempfile::tempdir().unwrap();
  std::fs::write(dir.path().join("s-mine.json"), record("s-mine", &folder, "Driven here")).unwrap();
  let host = lab.host_home().join(".acpira").join("sessions");
  std::fs::create_dir_all(&host).unwrap();
  let path = work.display().to_string();
  std::fs::write(host.join("s-mine.json"), record("s-mine", &path, "Copy on the host")).unwrap();
  std::fs::write(host.join("s-host.json"), record("s-host", &path, "The host's own")).unwrap();

  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&m, "the host's list under local run", 30_000, || m.sessions().iter().any(|s| s["id"] == "s-host" && s["cwd"] == folder.as_str()))
    .await;
  let mine: Vec<Value> = m.sessions().into_iter().filter(|s| s["id"] == "s-mine").collect();
  assert_eq!(mine.len(), 1, "listed once");
  assert_eq!(mine[0]["title"], "Driven here", "this machine's record wins over the host's copy");

  // Acted on here: a rename lands in this machine's record, not in the host's copy through the host's engine
  m.handle(json!({ "type": "renameSession", "id": "s-mine", "title": "Renamed here" })).await;
  let title = || serde_json::from_slice::<Value>(&std::fs::read(dir.path().join("s-mine.json")).unwrap()).unwrap()["title"].clone();
  wait(&m, "the rename in this machine's record", 15_000, || title() == "Renamed here").await;

  // The host's own session opens through the host's engine
  m.handle(json!({ "type": "selectSession", "id": "s-host" })).await;
  wait(&m, "the host's session on screen", 30_000, || {
    m.active().is_some_and(|v| v["title"] == "The host's own" && v["cwd"] == folder.as_str())
  })
  .await;

  // Its export is asked of the host's engine (no record here) and still lands on this machine's disk
  let snap = m.m.snapshot("s-host").await.expect("the host's record");
  assert_eq!((snap.title.as_str(), snap.cwd.as_str()), ("The host's own", folder.as_str()));
  let path = m.m.export_session("s-host", acpira_shared::protocol::ExportFormat::Markdown).await.expect("exported");
  assert!(!path.starts_with(lab.host_home()) && path.parent().is_some_and(|d| d.ends_with("exports")), "written here: {}", path.display());
  assert!(std::fs::read_to_string(&path).unwrap().contains("The host's own"));
  let _ = std::fs::remove_file(&path);
  m.dispose().await;
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_agents_replaces_an_empty_host_session() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let mut agents = fake.setting(json!({}));
  agents.as_object_mut().unwrap().extend(fake.setting_as("fake2", json!({})).as_object().unwrap().clone());
  let home = lab.host_home().join(".acpira");
  std::fs::create_dir_all(&home).unwrap();
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&agents).unwrap()).unwrap();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&work).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::with_agents(agents, "fake").projects();
  opts.remote = Some(connections.clone());
  // An installed external ACP runs here by default now; this case tests the host engine's run of both
  opts.ssh_local_agents.lock().unwrap().extend([("fake".into(), false), ("fake2".into(), false)]);
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;

  let mut previous: Option<String> = None;
  for agent in ["fake", "fake2", "fake", "fake2"] {
    m.handle(json!({ "type": "newSession", "agent": agent, "cwd": folder })).await;
    wait(&m, "the selected agent on the host", 30_000, || m.active().is_some_and(|v| v["agent"] == agent && v["status"] == "ready")).await;
    let id = m.active_id().unwrap();
    wait(&m, "the new host entry", 15_000, || m.session_ids().contains(&id)).await;
    assert_eq!(m.session_ids(), [id.clone()], "switching agents must not accumulate empty sessions");
    if let Some(old) = previous {
      assert!(!crate::support::listed(&home.join("sessions"), old.as_str()), "the empty record is removed on the host");
    }
    previous = Some(id);
  }

  // Another page showing the empty session keeps it; changing this page's agent must leave that page alone.
  let shared = m.active_id().unwrap();
  let other = m.m.attach(Some(acpira_shared::sidecar::InitialView::Id(shared.clone())));
  m.handle(json!({ "type": "newSession", "agent": "fake", "cwd": folder })).await;
  wait(&m, "a separate session for this page", 30_000, || m.active().is_some_and(|v| v["agent"] == "fake" && v["status"] == "ready")).await;
  assert_eq!(other.active_id().as_deref(), Some(shared.as_str()));
  assert!(m.session_ids().contains(&shared));
  m.m.detach(&other);

  // Once a prompt has been sent, starting over preserves its transcript.
  let used = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "sessionId": used, "text": "keep this conversation" })).await;
  wait(&m, "the completed fake reply", 30_000, || {
    m.active().is_some_and(|v| v["turns"].as_array().is_some_and(|t| t.len() >= 2) && v["running"] == false)
  })
  .await;
  m.handle(json!({ "type": "newSession", "agent": "fake2", "cwd": folder })).await;
  wait(&m, "the next agent", 30_000, || m.active().is_some_and(|v| v["agent"] == "fake2" && v["status"] == "ready")).await;
  assert!(m.session_ids().contains(&used));
  assert!(crate::support::listed(&home.join("sessions"), &used));
  assert!(!m.logs().iter().any(|l| l.contains("out of step")), "{:?}", m.logs());
  m.dispose().await;
  connections.dispose();
}

/// Chat authentication belongs to the engine running the agent; settings actions without a session stay local.
#[tokio::test(flavor = "multi_thread")]
async fn host_account_metadata_and_actions_never_use_the_local_account_store() {
  use acpira_host::accounts::account_manager::AccountManager;
  use acpira_host::accounts::account_store::{AccountStore, FileVault};
  use std::sync::Arc;

  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let home = lab.host_home().join(".acpira");
  std::fs::create_dir_all(&home).unwrap();
  let auth_log = lab.path().join("auth.log");
  let agents = fake.setting(json!({ "env": { "FAKE_TERMINAL_AUTH": auth_log, "FAKE_FLAG": "agent" } }));
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&agents).unwrap()).unwrap();
  let account = |label: &str| json!([{ "id": "same-id", "agent": "fake", "label": label, "addedAt": "2026-01-01T00:00:00.000Z" }]);
  std::fs::write(home.join("accounts.json"), serde_json::to_vec(&account("host@example.test")).unwrap()).unwrap();

  let dir = tempfile::tempdir().unwrap();
  std::fs::write(dir.path().join("accounts.json"), serde_json::to_vec(&account("local@example.test")).unwrap()).unwrap();
  let log: acpira_host::store::transcript_store::LogFn = Arc::new(|_| {});
  let store = Arc::new(AccountStore::new(
    dir.path().join("accounts.json"),
    Arc::new(FileVault::new(dir.path().join("secrets.json"), log.clone())),
    log.clone(),
  ));
  store.load().await.unwrap();
  let accounts = AccountManager::new(store, vec![], log, Arc::new(|_, _, _, _| {}), Arc::new(|_, _| {}));
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&work).unwrap();
  // The viewing machine lacks the CLI; only the host's registry may decide whether it can start there.
  let mut local_agents = agents;
  local_agents["fake"]["command"] = json!("acpira-missing-local-cli-for-remote-test");
  let mut opts = crate::session_manager::Opts::with_agents(local_agents, "fake").projects();
  opts.accounts = Some(accounts.clone());
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(&dir.path().join("sessions"), opts);
  m.init().await;
  assert_eq!(m.m.agents().iter().find(|a| a.id == "fake").unwrap().available, Some(false));
  m.handle(json!({ "type": "newSession", "agent": "fake", "cwd": format!("ssh://example-host{}", work.display()) })).await;
  wait(&m, "host account metadata", 30_000, || m.active().is_some_and(|v| v["remoteAuth"]["accounts"][0]["label"] == "host@example.test")).await;
  let id = m.active_id().unwrap();
  assert_eq!(accounts.list()[0].label, "local@example.test");
  wait(&m, "host CLI availability for the start picker", 15_000, || {
    m.active().is_some_and(|v| v["remoteAuth"]["agents"].as_array().is_some_and(|agents| {
      agents.iter().any(|a| a["id"] == "fake" && a["available"] == true)
    }))
  }).await;
  wait(&m, "the host's terminal auth method", 15_000, || m.active().is_some_and(|v| v["status"] == "auth_required")).await;
  m.handle(json!({ "type": "login", "sessionId": id, "methodId": "term-login" })).await;
  // Terminal auth on an SSH peer opens an interactive `ssh -t` session targeting the remote host rather than running the
  // CLI locally or calling ACP `authenticate`.
  wait(&m, "the host interactive ssh terminal", 15_000, || !m.terminals.lock().unwrap().is_empty()).await;
  {
    let terminals = m.terminals.lock().unwrap();
    let (cmd, args, env) = &terminals[0];
    assert!(cmd.ends_with("fake-ssh"), "terminal must invoke ssh: {cmd}");
    assert_eq!(&args[..3], ["-t", "--", "example-host"], "{args:?}");
    assert!(args.iter().any(|a| a.contains("export FAKE_LOGIN=1") && a.contains("--login")), "{args:?}");
    assert!(env.is_none(), "remote env rides inside the ssh command: {env:?}");
  }
  wait(&m, "the host login retry hint", 15_000, || {
    m.toasts.lock().unwrap().iter().any(|t| t.starts_with("example-host:") && !t.contains("FAKE_LOGIN=1"))
  })
  .await;
  assert!(!auth_log.exists(), "terminal auth must not call ACP authenticate");

  // Fake has no account provider: the host's error still returns through remoteAuth, not the local progress list.
  for (kind, via) in [("addAccount", Some("import")), ("unlockCredentials", None)] {
    let mut msg = json!({ "type": kind, "sessionId": id, "agent": "fake" });
    if let Some(via) = via { msg["via"] = json!(via); }
    m.handle(msg).await;
    let via = via.unwrap_or("unlock");
    wait(&m, "host authentication feedback", 15_000, || {
      m.active().is_some_and(|v| v["remoteAuth"]["action"]["via"] == via && v["remoteAuth"]["action"]["status"] == "error")
    })
    .await;
    assert!(m.m.account_actions().is_empty(), "host progress must not replace local settings progress");
  }
  m.handle(json!({ "type": "refreshQuota", "sessionId": id, "agent": "fake" })).await;
  m.handle(json!({ "type": "removeAccount", "sessionId": id, "id": "same-id" })).await;
  wait(&m, "host account removed", 15_000, || {
    m.active().is_some_and(|v| v["remoteAuth"]["accounts"].as_array().is_some_and(Vec::is_empty))
  })
  .await;
  assert_eq!(accounts.list()[0].label, "local@example.test", "identical ids on two hosts must stay isolated");
  assert!(m.events.lock().unwrap().iter().filter(|e| e["type"] == "accounts").all(|e| !e.to_string().contains("host@example.test")));

  // Settings omit sessionId even while a host session is shown.
  m.handle(json!({ "type": "removeAccount", "id": "same-id" })).await;
  assert!(accounts.list().is_empty());
  m.dispose().await;
  connections.dispose();
}

/// A host session's images live in the host's store: they come over into this machine's before its view is shown, so a
/// page (or a paired phone, which reads the same directory) loads them as any session's
#[tokio::test(flavor = "multi_thread")]
async fn a_host_sessions_view_shows_at_once_and_its_blobs_follow() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let work = lab.path().join("hostfs").join("work");
  std::fs::create_dir_all(&work).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let pixels = b"\x89PNG\r\n\x1a\nnot really a picture".to_vec();
  let name = acpira_host::store::transcript_store::blob_name(".png", &pixels);
  let host = lab.host_home().join(".acpira").join("sessions");
  std::fs::create_dir_all(host.join("s-pic")).unwrap();
  std::fs::write(host.join("s-pic").join(&name), &pixels).unwrap();
  let recording = b"staged recording".to_vec();
  let video = acpira_host::store::transcript_store::blob_name(".mp4", &recording);
  std::fs::write(host.join("s-pic").join(&video), &recording).unwrap();
  let video_uri = acpira_host::platform::file_url::path_to_file_url(&host.join("s-pic").join(&video).to_string_lossy());
  let at = "2026-10-01T00:00:00.000Z";
  let turns = json!([
    { "role": "user", "text": "draw it", "attachments": [
      { "kind": "image", "name": "shot.png", "blob": name, "mimeType": "image/png" },
      { "kind": "file", "name": "clip.mp4", "uri": video_uri }
    ] },
    { "role": "agent", "blocks": [
      { "type": "image", "id": "i1", "blob": name, "mimeType": "image/png" },
      { "type": "image", "id": "i2", "mimeType": "image/png", "uri": work.join("shown.png").to_string_lossy() }
    ] },
  ]);
  let record = json!({ "id": "s-pic", "agent": "fake", "cwd": work.display().to_string(), "title": "With a picture", "createdAt": at,
    "updatedAt": at, "turns": turns, "controls": { "modes": [], "options": [] }, "commands": [] });
  std::fs::write(host.join("s-pic.json"), serde_json::to_vec(&record).unwrap()).unwrap();

  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&m, "the host's list", 30_000, || m.sessions().iter().any(|s| s["id"] == "s-pic" && s["cwd"] == folder.as_str())).await;
  let here = dir.path().join("s-pic").join(&name);
  assert!(!here.exists());
  // A fetch cut off earlier left its first bytes: the rest comes from where it stopped
  let partial = dir.path().join(".partial").join(format!("s-pic-{name}"));
  std::fs::create_dir_all(partial.parent().unwrap()).unwrap();
  std::fs::write(&partial, &pixels[..5]).unwrap();

  m.handle(json!({ "type": "selectSession", "id": "s-pic" })).await;
  wait(&m, "the host's session on screen", 30_000, || m.active().is_some_and(|v| v["title"] == "With a picture")).await;
  wait(&m, "the picture on screen", 30_000, || m.active().is_some_and(|v| v["turns"].to_string().contains(&name))).await;
  assert_eq!(std::fs::read(&here).ok(), Some(pixels), "the blob is in this machine's store; log: {:#?}", m.logs());
  assert!(!partial.exists());
  assert_eq!(std::fs::read(dir.path().join("s-pic").join(&video)).ok(), Some(recording), "a staged file URI is cached too");
  // The first view did not wait for the picture, and named it only once its file was here: a page never loads a
  // blob that is not on this machine
  let views: Vec<String> = m.events.lock().unwrap().iter()
    .filter(|e| e["type"] == "session" && e["session"]["id"] == "s-pic").map(|e| e["session"]["turns"].to_string()).collect();
  assert!(views.first().is_some_and(|t| !t.contains(&name) && t.contains("draw it")), "{views:#?}");
  assert!(views.last().is_some_and(|t| t.contains(&name)), "{views:#?}");
  // A file the host session shows by path may be staged for a paired page (`imageBlob` with `shown`); no other path
  assert!(m.m.shows_file("s-pic", &work.join("shown.png").to_string_lossy()));
  assert!(!m.m.shows_file("s-pic", &work.join("other.png").to_string_lossy()));
  m.dispose().await;
  connections.dispose();
}

/// A fork is a session of the machine it is asked on. Of a host session whose agent runs here it starts here, in the
/// host's folder, with nothing of where its source ran (an account only its owner's machine holds) and its blobs
/// fetched from the host. Forwarded to the host it started there on that account and stopped on sign-in
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_of_a_host_session_starts_on_this_machine_when_its_agent_runs_here() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let work = lab.path().join("hostfs").join("work");
  std::fs::create_dir_all(&work).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let pixels = b"\x89PNG\r\n\x1a\nnot really a picture".to_vec();
  let name = acpira_host::store::transcript_store::blob_name(".png", &pixels);
  let host = lab.host_home().join(".acpira").join("sessions");
  std::fs::create_dir_all(host.join("s-src")).unwrap();
  std::fs::write(host.join("s-src").join(&name), &pixels).unwrap();
  let at = "2026-10-01T00:00:00.000Z";
  let record = json!({ "id": "s-src", "agent": "fake", "accountId": "laptop-account", "cwd": work.display().to_string(),
    "title": "From the laptop", "createdAt": at, "updatedAt": at,
    "turns": [
      { "role": "user", "text": "draw it", "attachments": [{ "kind": "image", "name": "shot.png", "blob": name, "mimeType": "image/png" }] },
      { "role": "agent", "blocks": [{ "type": "text", "markdown": "drawn" }], "stop": "end_turn" },
    ],
    "controls": { "modes": [], "options": [] }, "commands": [], "copyOf": { "machine": "other-machine", "name": "Laptop" } });
  std::fs::write(host.join("s-src.json"), serde_json::to_vec(&record).unwrap()).unwrap();

  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::with_agents(fake.setting(json!({ "localRun": true })), "fake").projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&m, "the host's list", 30_000, || m.sessions().iter().any(|s| s["id"] == "s-src")).await;

  m.handle(json!({ "type": "forkSession", "sessionId": "s-src", "turnIndex": 1 })).await;
  let id = m.active_id().expect("the fork is on screen");
  assert_ne!(id, "s-src");
  let fork = m.m.live_session(&id).unwrap_or_else(|| panic!("the fork is this machine's own session; log: {:#?}", m.logs())).to_record();
  assert_eq!(fork.cwd, folder);
  assert_eq!(fork.account_id, None, "the owner's account stays with its machine");
  assert_eq!(fork.forked_from.as_ref().map(|f| f.session_id.as_str()), Some("s-src"));
  assert_eq!(fork.turns.len(), 2);
  assert_eq!(std::fs::read(dir.path().join(&id).join(&name)).ok(), Some(pixels), "the picture came from the host; log: {:#?}", m.logs());
  m.dispose().await;
  connections.dispose();
}

/// A page opening a host session while the host is away: the background driver never retries a host the user
/// disconnected, so the open reaches it itself, and a host that turns it away is named instead of a view that never comes
#[tokio::test(flavor = "multi_thread")]
async fn opening_a_host_session_reaches_the_host_or_says_why_not() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let work = lab.path().join("hostfs").join("work");
  std::fs::create_dir_all(&work).unwrap();
  let folder = format!("ssh://example-host{}", work.display());
  let host = lab.host_home().join(".acpira").join("sessions");
  std::fs::create_dir_all(&host).unwrap();
  std::fs::write(host.join("s-away.json"), serde_json::to_vec(&list_record("s-away", &work.to_string_lossy(), "While away", false)).unwrap())
    .unwrap();
  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&m, "the host's list", 30_000, || m.sessions().iter().any(|s| s["id"] == "s-away")).await;

  // Disconnected by the user, and every new attempt turned away
  std::fs::write(lab.path().join("fail"), "Host key verification failed.\n").unwrap();
  connections.op(ConnectionOp::Disconnect { alias: "example-host".into() }).await.unwrap();
  wait(&m, "the host's engine to go", 15_000, || m.m.host_engines().is_empty()).await;
  m.handle(json!({ "type": "selectSession", "id": "s-away" })).await;
  let refused = || {
    m.events.lock().unwrap().iter().find(|e| e["type"] == "sessionUnavailable" && e["id"] == "s-away").map(|e| e["reason"].to_string())
  };
  wait(&m, "the reason no view comes", 15_000, || refused().is_some()).await;
  let reason = refused().unwrap();
  assert!(reason.contains(&acpira_host::i18n::tp("host.remoteUnreachable", &[("host", "example-host")])), "{reason}");
  assert!(reason.contains("Host key verification failed"), "{reason}");

  // Reachable again: opening it once more connects and brings the view
  std::fs::remove_file(lab.path().join("fail")).unwrap();
  m.handle(json!({ "type": "selectSession", "id": "s-away" })).await;
  wait(&m, "the host's session on screen", 30_000, || m.active().is_some_and(|v| v["title"] == "While away")).await;
  m.dispose().await;
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn source_reconciliation_reselects_the_host_peer_without_tombstoning_its_session() {
  use acpira_host::remote::host_store::HostMirror;
  use acpira_host::store::record::SessionRecord;
  use std::sync::Arc;
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host_home = lab.host_home().join(".acpira");
  let work = lab.path().join("work");
  std::fs::create_dir_all(&host_home).unwrap();
  std::fs::create_dir_all(&work).unwrap();
  std::fs::write(host_home.join("agents.json"), fake.setting(json!({})).to_string()).unwrap();
  let connections = lab.engine("source");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let dir = lab.path().join("source/sessions");
  std::fs::create_dir_all(&dir).unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake);
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(&dir, opts);
  m.init().await;
  let source = acpira_host::acp::session::AcpSession::fresh("fake", work.to_str().unwrap(), {
    let h = crate::support::Harness::new(&fake, json!({}));
    h.deps.clone()
  }, None);
  let mut record = source.to_record();
  record.id = "reconciled-peer".into();
  record.cwd = format!("ssh://example-host{}", work.display());
  record.turns = serde_json::from_value(json!([{ "role": "user", "text": "shared question" }])).unwrap();
  m.store.flush(Arc::new(record.clone())).await.unwrap();
  let mirror = HostMirror::with_batch(connections.clone(), m.store.clone(), &lab.path().join("source"), Arc::new(|_: &str| {}), Duration::from_millis(50));
  let retire_m = Arc::downgrade(&m.m);
  mirror.set_retire_hook(Arc::new(move |id, record| {
    let m = retire_m.upgrade()?;
    Some(Box::pin(async move { m.retire_host_copy(&id, &record).await }))
  }));
  let weak = Arc::downgrade(&m.m);
  mirror.set_gone_hook(Arc::new(move |a, id| { if let Some(m) = weak.upgrade() { m.host_copy_gone(a, id); } }));
  mirror.start();
  let host_file = host_home.join("sessions/reconciled-peer.json");
  wait(&m, "the source copy to reach host", 30_000, || host_file.exists()).await;
  m.handle(json!({ "type": "selectSession", "id": record.id })).await;
  assert_eq!(m.active_id().as_deref(), Some("reconciled-peer"));
  // Closing the connection makes both histories stable while the host takes ownership.
  connections.op(ConnectionOp::Disconnect { alias: "example-host".into() }).await.unwrap();
  let host_store = acpira_host::store::transcript_store::TranscriptStore::new(host_home.join("sessions"), Arc::new(|_: &str| {}), None);
  let mut host: SessionRecord = host_store.load(&record.id).await.unwrap();
  host.copy_of = None;
  host.title = "Host now owns this".into();
  host.turns.push(serde_json::from_value(json!({ "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "host answer" }] })).unwrap());
  host_store.flush(Arc::new(host)).await.unwrap();
  connections.op(ConnectionOp::Connect { alias: "example-host".into(), accept_new_machine: false }).await.unwrap();
  wait(&m, "the source record retired", 30_000, || !dir.join("reconciled-peer.json").exists()).await;
  wait(&m, "the viewer reattached to the host peer", 30_000, || m.active().is_some_and(|s| s["title"] == "Host now owns this")).await;
  assert!(host_store.load("reconciled-peer").await.is_some());
  assert!(m.m.live_session("reconciled-peer").is_none());
  mirror.stop();
  m.dispose().await;
  connections.dispose();
}

/// Installing a missing CLI from a remote session's error card runs the installer on the SSH host, keeps local install
/// state untouched, updates `remoteAuth.install` / `remoteAuth.agent.available`, and auto-starts the waiting session.
#[tokio::test(flavor = "multi_thread")]
async fn remote_missing_cli_installs_on_the_host_and_starts_the_waiting_session() {
  use acpira_host::acp::agents::registry::AgentRegistry;

  let fake = crate::fake_or_skip!();
  let node = AgentRegistry::new(&fake.setting(json!({}))).resolve_binary("fake").await.expect("node binary");
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host_home = lab.host_home().join(".acpira");
  let host_bin = lab.path().join("host-bin");
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&host_home).unwrap();
  std::fs::create_dir_all(&host_bin).unwrap();
  std::fs::create_dir_all(&work).unwrap();
  let bin = host_bin.join("made-cli");
  let install_cmd = format!(
    "echo installing-on-host; printf '#!/bin/sh\\nexec \"{node}\" \"$@\"\\n' > '{0}'; chmod +x '{0}'",
    bin.display(),
  );
  let host_agents = json!({
    "made": {
      "name": "Made",
      "command": bin,
      "args": fake.args(),
      "install": { "command": install_cmd },
    },
  });
  std::fs::write(host_home.join("agents.json"), serde_json::to_vec(&host_agents).unwrap()).unwrap();

  let dir = tempfile::tempdir().unwrap();
  let local_agents = json!({
    "made": {
      "name": "Made",
      "command": "/nonexistent/local-made-cli",
      "install": { "command": "echo should-not-run-locally; exit 1" },
    },
  });
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let mut opts = crate::session_manager::Opts::with_agents(local_agents, "made").projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(&dir.path().join("sessions"), opts);
  m.init().await;

  m.handle(json!({ "type": "newSession", "agent": "made", "cwd": format!("ssh://example-host{}", work.display()) })).await;
  wait(&m, "missing CLI error on SSH host", 30_000, || {
    m.active().is_some_and(|v| v["status"] == "error" && v["remoteAuth"]["agent"]["available"] == false)
  })
  .await;
  let id = m.active_id().unwrap();

  // Terminal install on the remote session opens an interactive `ssh -t` terminal targeting `example-host`.
  m.handle(json!({ "type": "installInTerminal", "sessionId": id, "agent": "made" })).await;
  wait(&m, "remote installInTerminal over ssh -t", 15_000, || !m.terminals.lock().unwrap().is_empty()).await;
  {
    let terminals = m.terminals.lock().unwrap();
    let (cmd, args, _) = &terminals[0];
    assert!(cmd.ends_with("fake-ssh"), "{cmd}");
    assert_eq!(&args[..3], ["-t", "--", "example-host"], "{args:?}");
    assert!(args.iter().any(|a| a.contains("installing-on-host")), "{args:?}");
  }

  // In-app install runs on the SSH host engine, reports progress via `remoteAuth.install`, and starts the session.
  m.handle(json!({ "type": "installAgent", "sessionId": id, "agent": "made" })).await;
  wait(&m, "host install success and session ready", 30_000, || {
    m.active().is_some_and(|v| {
      v["status"] == "ready"
        && v["remoteAuth"]["agent"]["available"] == true
        && v["remoteAuth"]["install"]["status"] == "success"
    })
  })
  .await;
  let view = m.active().unwrap();
  assert!(
    view["remoteAuth"]["install"]["log"].as_array().unwrap().iter().any(|l| l == "installing-on-host"),
    "{view}",
  );
  assert!(m.m.agent_installs().is_empty(), "remote install must not run or record on the local engine");
  assert_eq!(m.m.agents().iter().find(|a| a.id == "made").unwrap().available, Some(false));

  m.dispose().await;
  connections.dispose();
}

/// An agent running on an SSH host gets `open_browser` through the peer wire and its calls come back to this machine's
/// shell with `folder` / `cwd` rewritten to `ssh://<alias>/...` so the preview proxy tunnels the host's loopback port.
#[tokio::test(flavor = "multi_thread")]
async fn remote_agent_open_browser_forwards_to_local_shell_with_remote_folder() {
  use acpira_host::relay::hub::HostBrowser;
  use acpira_shared::sidecar::BrowserOpened;
  use std::sync::Arc;

  #[derive(Debug, Clone, PartialEq, Eq)]
  struct BrowserCall {
    url: String,
    folder: Option<String>,
    session: Option<(String, String)>,
  }
  struct RecordingBrowser {
    calls: parking_lot::Mutex<Vec<BrowserCall>>,
  }
  impl HostBrowser for RecordingBrowser {
    fn available(&self) -> bool {
      true
    }
    fn open<'a>(
      &'a self,
      url: &'a str,
      folder: Option<&'a str>,
      session: Option<(&'a str, &'a str)>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<BrowserOpened>> + Send + 'a>> {
      let url = url.to_owned();
      let folder = folder.map(str::to_owned);
      let session = session.map(|(id, cwd)| (id.to_owned(), cwd.to_owned()));
      Box::pin(async move {
        self.calls.lock().push(BrowserCall { url: url.clone(), folder, session });
        Ok(BrowserOpened { url, reused: None })
      })
    }
  }

  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host_home = lab.host_home().join(".acpira");
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&host_home).unwrap();
  std::fs::create_dir_all(&work).unwrap();
  std::fs::write(host_home.join("agents.json"), serde_json::to_vec(&fake.setting(json!({}))).unwrap()).unwrap();

  // Start a loopback server on this machine (which stands in for the SSH host in `Lab`)
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  tokio::spawn(async move { while listener.accept().await.is_ok() {} });

  let dir = tempfile::tempdir().unwrap();
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let browser = Arc::new(RecordingBrowser { calls: Default::default() });
  let mut opts = crate::session_manager::Opts::with_agents(fake.setting(json!({})), "fake").projects();
  opts.remote = Some(connections.clone());
  opts.browser = Some(browser.clone());
  // Force remote run on the SSH host engine instead of local run
  opts.ssh_local_agents.lock().unwrap().insert("fake".into(), false);
  let m = crate::session_manager::Mgr::new(&dir.path().join("sessions"), opts);
  m.init().await;

  let remote_cwd = format!("ssh://example-host{}", work.display());
  m.handle(json!({ "type": "newSession", "agent": "fake", "cwd": remote_cwd })).await;
  wait(&m, "remote session ready", 30_000, || m.active().is_some_and(|v| v["status"] == "ready")).await;
  let id = m.active_id().unwrap();

  let target_url = format!("http://127.0.0.1:{port}/app?k=1");
  m.handle(json!({ "type": "send", "sessionId": id, "text": format!("mcp-call:open_browser {{\"url\":\"{target_url}\"}}") })).await;
  wait(&m, "remote open_browser reply", 30_000, || {
    // The host's view can list the new agent turn while the status still reads ready, so wait for the turn's own end
    m.active().is_some_and(|v| v["status"] == "ready" && v["turns"][1]["stop"].is_string())
  })
  .await;

  let view = m.active().unwrap();
  let text = view["turns"][1]["blocks"][0]["markdown"].as_str().unwrap_or("");
  let parsed: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("expected JSON reply, got {text:?}: {e}"));
  let tools: Vec<&str> = parsed["tools"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
  assert!(tools.contains(&"open_browser"), "expected open_browser in remote MCP tools: {tools:?}");
  assert_eq!(parsed["result"]["isError"], false, "open_browser call failed: {parsed}");
  assert!(
    parsed["result"]["content"][0]["text"].as_str().unwrap_or("").contains(&format!("Opened {target_url}")),
    "unexpected open_browser reply: {parsed}",
  );

  let calls = browser.calls.lock().clone();
  assert_eq!(calls.len(), 1, "expected one local browser open: {calls:?}");
  assert_eq!(calls[0].url, target_url);
  assert_eq!(calls[0].folder.as_deref(), Some(remote_cwd.as_str()));
  assert_eq!(calls[0].session, Some((id, remote_cwd)));

  m.dispose().await;
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn host_sessions_file_into_local_categories_and_keep_pin_exclusivity() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let home = lab.host_home().join(".acpira");
  let host = home.join("sessions");
  std::fs::create_dir_all(&host).unwrap();
  std::fs::write(home.join("agents.json"), serde_json::to_vec(&fake.setting(json!({}))).unwrap()).unwrap();
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&work).unwrap();
  std::fs::write(host.join("s-loose.json"), serde_json::to_vec(&list_record("s-loose", &work.to_string_lossy(), "Loose", false)).unwrap()).unwrap();
  std::fs::write(host.join("s-pinned.json"), serde_json::to_vec(&list_record("s-pinned", &work.to_string_lossy(), "Pinned", true)).unwrap()).unwrap();

  let folder = format!("ssh://example-host{}", work.display());
  let dir = tempfile::tempdir().unwrap();
  std::fs::write(
    dir.path().join("categories.json"),
    serde_json::to_vec(&json!({ "categories": [], "collapsedProjects": [], "projects": [folder] })).unwrap(),
  )
  .unwrap();

  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let mut opts = crate::session_manager::Opts::fake(&fake).projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts.clone());
  m.init().await;
  wait(&m, "host sessions listed", 30_000, || m.sessions().len() == 2).await;

  let summary = |mgr: &crate::session_manager::Mgr, id: &str| mgr.sessions().into_iter().find(|s| s["id"] == id).unwrap_or(Value::Null);

  m.handle(json!({ "type": "categoryOp", "op": "create", "id": "c-1", "name": "Group", "cwd": folder })).await;
  m.handle(json!({ "type": "setSessionCategory", "id": "s-loose", "category": "c-1" })).await;
  wait(&m, "loose host session filed locally", 5_000, || summary(&m, "s-loose")["category"] == "c-1").await;
  // Categories stay local to this machine and never write into the host's record
  assert!(serde_json::from_slice::<Value>(&std::fs::read(host.join("s-loose.json")).unwrap()).unwrap().get("category").is_none());

  // Filing a pinned host session unpins it on the host and files it locally
  m.handle(json!({ "type": "setSessionCategory", "id": "s-pinned", "category": "c-1" })).await;
  wait(&m, "pinned host session unpinned and filed", 15_000, || {
    let s = summary(&m, "s-pinned");
    s["category"] == "c-1" && s.get("pinned").is_none()
  })
  .await;

  // Pinning a filed host session clears its local category
  m.handle(json!({ "type": "pinSession", "id": "s-loose", "pinned": true })).await;
  wait(&m, "re-pinned host session leaves category", 15_000, || {
    let s = summary(&m, "s-loose");
    s["pinned"] == true && s.get("category").is_none()
  })
  .await;

  // Filing survives a restart
  m.dispose().await;
  let m2 = crate::session_manager::Mgr::new(dir.path(), opts);
  m2.init().await;
  wait(&m2, "filed host session restored after restart", 30_000, || summary(&m2, "s-pinned")["category"] == "c-1").await;

  // Deleting the category unfiles its host sessions
  m2.handle(json!({ "type": "categoryOp", "op": "delete", "id": "c-1" })).await;
  wait(&m2, "category deletion unfiles host session", 5_000, || summary(&m2, "s-pinned").get("category").is_none()).await;

  m2.dispose().await;
  connections.dispose();
}
