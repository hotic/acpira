//! Same-id local takeover of SSH host sessions (`hosts/takeover.rs`):
//! - Explicit takeover (`takeOverSession { local: true }`) keeps the same session id, fetches blobs, drains queued
//!   prompts (including a stalled promotion on the host), and transfers `copyOf` ownership on the host's store.
//! - Sending on a standby foreign copy (`copyOf` from another machine) automatically takes over locally when the agent
//!   is configured to run here on SSH.
//! - Sending on a host-owned session keeps running on the host (preserving its login and native session) until the user
//!   explicitly takes it over locally.

#![cfg(unix)]

use acpira_host::remote::host_store::this_machine;
use acpira_shared::remote::ConnectionOp;
use serde_json::{Value, json};

use crate::remote_connections::Lab;
use crate::remote_peer::{StopEngines, wait};

#[tokio::test(flavor = "multi_thread")]
async fn explicit_local_takeover_keeps_same_id_copies_blobs_and_drains_stalled_queue() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host_home = lab.host_home().join(".acpira");
  let host_sessions = host_home.join("sessions");
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&host_sessions).unwrap();
  std::fs::create_dir_all(&work).unwrap();
  // Host CLI requires login, so promoting the foreign copy on the host stalls in `auth_required` with its queued prompt
  let host_fake = fake.setting(json!({ "env": { "FAKE_TERMINAL_AUTH": "1" } }));
  std::fs::write(host_home.join("agents.json"), host_fake.to_string()).unwrap();

  let pixels = b"\x89PNG\r\n\x1a\nfrom-other-machine".to_vec();
  let blob_name = acpira_host::store::transcript_store::blob_name(".png", &pixels);
  std::fs::create_dir_all(host_sessions.join("s-take")).unwrap();
  std::fs::write(host_sessions.join("s-take").join(&blob_name), &pixels).unwrap();
  let at = "2026-10-01T00:00:00.000Z";
  let record = json!({
    "id": "s-take",
    "agent": "fake",
    "accountId": "other-machine-account",
    "cwd": work.display().to_string(),
    "title": "From Desktop",
    "createdAt": at,
    "updatedAt": at,
    "turns": [
      { "role": "user", "text": "check image", "attachments": [{ "kind": "image", "name": "shot.png", "blob": blob_name, "mimeType": "image/png" }] },
      { "role": "agent", "blocks": [{ "type": "text", "markdown": "checked" }], "stop": "end_turn" },
    ],
    "controls": { "modes": [], "options": [] },
    "commands": [],
    "copyOf": { "machine": "other-machine", "name": "Desktop" }
  });
  std::fs::write(host_sessions.join("s-take.json"), serde_json::to_vec(&record).unwrap()).unwrap();

  let folder = format!("ssh://example-host{}", work.display());
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  // Route `fake` to the host initially so sending first goes to the host and stalls on auth, matching the
  // screenshot state where a queued comment waits behind the sign-in notice
  connections.op(ConnectionOp::SetLocalAgent { alias: "example-host".into(), agent: "fake".into(), on: Some(false) }).await.unwrap();
  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::with_agents(fake.setting(json!({ "localRun": true })), "fake").projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&m, "host session listed with remoteRun", 30_000, || {
    m.sessions().iter().any(|s| s["id"] == "s-take" && s["remoteRun"] == true)
  })
  .await;

  m.handle(json!({ "type": "selectSession", "id": "s-take" })).await;
  wait(&m, "standby view loaded", 15_000, || {
    m.active().is_some_and(|v| v["id"] == "s-take" && v.get("remoteAuth").is_some())
  })
  .await;

  // Send a quoted comment while routed to the host: host stalls on auth_required and parks the prompt in its queue
  m.handle(json!({
    "type": "send",
    "sessionId": "s-take",
    "text": "",
    "attachments": [{ "kind": "quote", "text": "DNS lines", "comment": "fix DNS now" }]
  }))
  .await;
  wait(&m, "host stalled on auth with queued quote", 20_000, || {
    m.active().is_some_and(|v| {
      v["id"] == "s-take"
        && v["status"] == "auth_required"
        && v.get("queued").and_then(Value::as_array).is_some_and(|q| q.len() == 1)
    })
  })
  .await;

  // Explicit "Take over on this computer" / "Run on this computer": same id, no fork, stalled queue runs locally
  m.handle(json!({ "type": "takeOverSession", "sessionId": "s-take", "local": true })).await;
  wait(&m, "taken over locally and stalled quote answered", 20_000, || {
    m.active().is_some_and(|v| {
      v["id"] == "s-take"
        && v.get("remoteAuth").is_none()
        && v["status"] == "ready"
        && v["running"] == false
        && v["turns"].as_array().is_some_and(|t| t.len() >= 4)
    })
  })
  .await;

  assert_eq!(m.active_id().as_deref(), Some("s-take"));
  // No duplicate fork entry in the session list, and remoteRun is gone now that this engine owns it
  let listed: Vec<Value> = m.sessions();
  assert_eq!(listed.len(), 1, "expected only one session entry after same-id takeover: {listed:?}");
  assert_eq!(listed[0]["id"], "s-take");
  assert!(listed[0].get("remoteRun").is_none(), "taken-over session should no longer be remoteRun: {:?}", listed[0]);

  let local = m.m.live_session("s-take").expect("live locally").to_record();
  assert_eq!(local.cwd, folder);
  assert_eq!(local.account_id, None, "other machine's account binding was dropped");
  assert_eq!(std::fs::read(dir.path().join("s-take").join(&blob_name)).ok(), Some(pixels));

  // Host record now names this machine as `copyOf`, so future local syncs land cleanly and the old machine retires
  let on_host: Value = serde_json::from_slice(&std::fs::read(host_sessions.join("s-take.json")).unwrap()).unwrap();
  assert_eq!(on_host["copyOf"]["machine"], this_machine().0);

  m.dispose().await;
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn sending_on_standby_copy_auto_takes_over_locally_when_agent_runs_here() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host_home = lab.host_home().join(".acpira");
  let host_sessions = host_home.join("sessions");
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&host_sessions).unwrap();
  std::fs::create_dir_all(&work).unwrap();
  // Host has no login for fake: if Send were forwarded to the host, it would hit auth_required
  let host_fake = fake.setting(json!({ "env": { "FAKE_TERMINAL_AUTH": "1" } }));
  std::fs::write(host_home.join("agents.json"), host_fake.to_string()).unwrap();

  let at = "2026-10-01T00:00:00.000Z";
  let record = json!({
    "id": "s-auto",
    "agent": "fake",
    "cwd": work.display().to_string(),
    "title": "From Mac mini",
    "createdAt": at,
    "updatedAt": at,
    "turns": [
      { "role": "user", "text": "first" },
      { "role": "agent", "blocks": [{ "type": "text", "markdown": "done" }], "stop": "end_turn" },
    ],
    "controls": { "modes": [], "options": [] },
    "commands": [],
    "copyOf": { "machine": "other-machine", "name": "Mac mini" }
  });
  std::fs::write(host_sessions.join("s-auto.json"), serde_json::to_vec(&record).unwrap()).unwrap();

  let folder = format!("ssh://example-host{}", work.display());
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let dir = tempfile::tempdir().unwrap();
  // Local-run is ON by default for an installed external CLI with `localRun: true`
  let mut opts = crate::session_manager::Opts::with_agents(fake.setting(json!({ "localRun": true })), "fake").projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&m, "standby host session listed", 30_000, || m.sessions().iter().any(|s| s["id"] == "s-auto")).await;

  m.handle(json!({ "type": "selectSession", "id": "s-auto" })).await;
  wait(&m, "standby view with standbyCopy flag", 15_000, || {
    m.active().is_some_and(|v| v["id"] == "s-auto" && v["standbyCopy"] == true)
  })
  .await;

  // Normal Send automatically takes over locally with the same id instead of asking the host to sign in
  m.handle(json!({ "type": "send", "sessionId": "s-auto", "text": "continue on laptop" })).await;
  wait(&m, "auto-taken-over reply finished locally", 20_000, || {
    m.active().is_some_and(|v| {
      v["id"] == "s-auto"
        && v.get("remoteAuth").is_none()
        && v["status"] == "ready"
        && v["running"] == false
        && v["turns"].as_array().is_some_and(|t| t.len() >= 4)
    })
  })
  .await;

  assert!(m.m.live_session("s-auto").is_some());
  let on_host: Value = serde_json::from_slice(&std::fs::read(host_sessions.join("s-auto.json")).unwrap()).unwrap();
  assert_eq!(on_host["copyOf"]["machine"], this_machine().0);

  m.dispose().await;
  connections.dispose();
}

#[tokio::test(flavor = "multi_thread")]
async fn sending_on_host_owned_session_stays_on_host_until_explicit_takeover() {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let host_home = lab.host_home().join(".acpira");
  let host_sessions = host_home.join("sessions");
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&host_sessions).unwrap();
  std::fs::create_dir_all(&work).unwrap();
  std::fs::write(host_home.join("agents.json"), fake.setting(json!({})).to_string()).unwrap();

  let at = "2026-10-01T00:00:00.000Z";
  // Host-owned record (no `copyOf`): should keep running on the host on normal Send
  let record = json!({
    "id": "s-host",
    "agent": "fake",
    "cwd": work.display().to_string(),
    "title": "Owned by host",
    "createdAt": at,
    "updatedAt": at,
    "turns": [
      { "role": "user", "text": "hi" },
      { "role": "agent", "blocks": [{ "type": "text", "markdown": "hello" }], "stop": "end_turn" },
    ],
    "controls": { "modes": [], "options": [] },
    "commands": []
  });
  std::fs::write(host_sessions.join("s-host.json"), serde_json::to_vec(&record).unwrap()).unwrap();

  let folder = format!("ssh://example-host{}", work.display());
  let connections = lab.engine("engine");
  connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  let dir = tempfile::tempdir().unwrap();
  let mut opts = crate::session_manager::Opts::with_agents(fake.setting(json!({ "localRun": true })), "fake").projects();
  opts.remote = Some(connections.clone());
  let m = crate::session_manager::Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&m, "host-owned session listed", 30_000, || m.sessions().iter().any(|s| s["id"] == "s-host")).await;

  m.handle(json!({ "type": "selectSession", "id": "s-host" })).await;
  wait(&m, "host-owned view loaded", 15_000, || {
    m.active().is_some_and(|v| v["id"] == "s-host" && v.get("remoteAuth").is_some() && v["status"] == "ready")
  })
  .await;

  // Normal Send stays on the host (does not steal a host-owned session)
  m.handle(json!({ "type": "send", "sessionId": "s-host", "text": "stay on host" })).await;
  wait(&m, "host-owned reply finished on host", 20_000, || {
    m.active().is_some_and(|v| {
      v["id"] == "s-host"
        && v.get("remoteAuth").is_some()
        && v["running"] == false
        && v["turns"].as_array().is_some_and(|t| t.len() >= 4)
    })
  })
  .await;
  assert!(m.m.live_session("s-host").is_none(), "host-owned session must remain on the host on normal send");

  // Explicit "Take over on this computer" moves it to this machine with the same id
  m.handle(json!({ "type": "takeOverSession", "sessionId": "s-host", "local": true })).await;
  wait(&m, "host-owned session taken over locally", 20_000, || {
    m.active().is_some_and(|v| v["id"] == "s-host" && v.get("remoteAuth").is_none() && v["status"] == "ready")
  })
  .await;
  assert!(m.m.live_session("s-host").is_some());
  let on_host: Value = serde_json::from_slice(&std::fs::read(host_sessions.join("s-host.json")).unwrap()).unwrap();
  assert_eq!(on_host["copyOf"]["machine"], this_machine().0);

  m.dispose().await;
  connections.dispose();
}
