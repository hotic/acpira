//! Two clients and the real workspace engine behind fake SSH. No periodic body upload during this test:
//! a change on the second client must have crossed the reverse subscription and the forward peer view.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use acpira_host::remote::connections::Connections;
use acpira_host::remote::host_store::{HostMirror, this_machine};
use acpira_shared::remote::ConnectionOp;
use serde_json::json;

use crate::remote_connections::Lab;
use crate::remote_peer::{StopEngines, wait};
use crate::session_manager::{Mgr, Opts};
use crate::support::FakeAgent;

mod control;

#[tokio::test(flavor = "multi_thread")]
async fn local_run_follows_the_owner_across_two_ssh_clients() {
  exercise_live_feed(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_card_takes_over_on_the_connected_computer() {
  exercise_live_feed(true).await;
}

struct LiveFeed {
  owner: Mgr,
  other: Mgr,
  source: Arc<Connections>,
  observer: Arc<Connections>,
  _mirror: Arc<HostMirror>,
  alias: String,
  folder: String,
  id: String,
  path: PathBuf,
}

async fn live_feed(lab: &Lab, fake: &FakeAgent) -> LiveFeed {
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&work).unwrap();
  let host = lab.host_home().join(".acpira");
  std::fs::create_dir_all(host.join("sessions")).unwrap();
  std::fs::write(host.join("agents.json"), fake.setting(json!({})).to_string()).unwrap();
  let alias = "example-host".to_owned();
  let folder = format!("ssh://{alias}{}", work.display());
  let source = lab.engine("source");
  let observer = lab.engine("observer");
  source.op(ConnectionOp::Add { alias: alias.clone() }).await.unwrap();
  let opts = Opts::with_agents(fake.setting(json!({ "localRun": true, "env": { "FAKE_SLOW_STEP_MS": "150" } })), "fake").projects();
  let owner = Mgr::new(&lab.path().join("source/sessions"), Opts { remote: Some(source.clone()), ..opts.clone() });
  owner.init().await;
  let mirror = HostMirror::with_batch(source.clone(), owner.store.clone(), &lab.path().join("source"), Arc::new(|_| {}), Duration::from_secs(120));
  owner.m.set_feed_mirror(Arc::downgrade(&mirror));
  let weak = Arc::downgrade(&owner.m);
  mirror.set_retire_hook(Arc::new(move |id, record| {
    weak.upgrade().map(|m| Box::pin(async move { m.retire_host_copy(&id, &record).await }) as acpira_host::acp::transport::rpc::BoxFuture<anyhow::Result<()>>)
  }));
  owner.handle(json!({ "type": "newSession", "agent": "fake", "cwd": folder })).await;
  wait(&owner, "local agent", 30_000, || owner.active().is_some_and(|v| v["status"] == "ready" && v["remoteAuth"].is_null())).await;
  let id = owner.active_id().unwrap();
  owner.handle(json!({ "type": "send", "sessionId": id, "text": "first" })).await;
  let mut record = owner.active().unwrap();
  record["copyOf"] = json!({ "machine": this_machine().0, "name": "Studio" });
  record["cwd"] = json!(work.display().to_string());
  let path = host.join("sessions").join(format!("{id}.json"));
  std::fs::write(&path, record.to_string()).unwrap();
  observer.op(ConnectionOp::Add { alias: alias.clone() }).await.unwrap();
  let other = Mgr::new(&lab.path().join("observer/sessions"), Opts { remote: Some(observer.clone()), ..opts });
  other.init().await;
  other.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&other, "the shared session", 30_000, || other.session_ids().contains(&id)).await;
  assert_eq!(owner.m.host_engines(), other.m.host_engines());
  other.handle(json!({ "type": "selectSession", "id": id })).await;
  wait(&other, "read-only subscription", 15_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "live")).await;
  let view = other.active().unwrap();
  assert_eq!(view["runDevice"]["name"], "Studio");
  assert_eq!(view["cwd"], folder);
  assert_eq!(view["status"], "readonly");
  LiveFeed { owner, other, source, observer, _mirror: mirror, alias, folder, id, path }
}

async fn exercise_live_feed(take_over_here: bool) {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let LiveFeed { owner, other, source, observer, _mirror, alias, folder, id, path } = live_feed(&lab, &fake).await;
  let turn = owner.spawn_handle(json!({ "type": "send", "sessionId": id, "text": "slow" }));
  wait(&other, "live text while running", 6_000, || other.active().is_some_and(|v| v["running"] == true && v["turns"].to_string().contains("1 2 3"))).await;
  other.handle(json!({ "type": "stop", "sessionId": id })).await;
  wait(&other, "a read-only stop cannot stop the owner", 4_000, || other.active().is_some_and(|v| v["turns"].to_string().contains("6 7 8"))).await;
  source.op(ConnectionOp::SetSessionControl { alias: alias.clone(), on: true }).await.unwrap();
  wait(&other, "opt-in control", 4_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "control" && v["status"] == "ready")).await;
  // A rename crosses both links while the turn continues. The host's disk copy won't refresh during this test.
  let before_renames = other.toasts(); // The earlier read-only stop was refused.
  let rename_result = |seq: u64| other.events.lock().unwrap().iter()
    .find(|e| e["type"] == "renameSessionResult" && e["seq"] == seq).cloned();
  other.handle(json!({ "type": "renameSession", "id": id, "title": "Live rename", "seq": 1 })).await;
  wait(&owner, "rename on the running owner", 3_000, || owner.active().is_some_and(|v| v["title"] == "Live rename")).await;
  assert_eq!(rename_result(1), Some(json!({ "type": "renameSessionResult", "seq": 1 })));
  assert_eq!(owner.store.load(&id).await.unwrap().title, "Live rename");
  assert_eq!(owner.active().unwrap()["running"], true);
  wait(&other, "renamed row", 3_000, || other.sessions().iter().any(|s| s["id"] == id && s["title"] == "Live rename")).await;
  assert!(!std::fs::read_to_string(&path).unwrap().contains("Live rename"));
  other.handle(json!({ "type": "stop", "sessionId": id })).await;
  tokio::time::timeout(Duration::from_secs(3), turn).await.unwrap().unwrap();
  wait(&other, "end of the stopped turn", 4_000, || other.active().is_some_and(|v| v["running"] == false)).await;
  other.handle(json!({ "type": "send", "sessionId": id, "text": "from observer" })).await;
  wait(&owner, "send stayed on the owner", 5_000, || owner.active().is_some_and(|v| v["turns"].to_string().contains("from observer") && v["running"] == false)).await;
  assert!(other.m.live_session(&id).is_none());
  assert!(!std::fs::read_to_string(&path).unwrap().contains("from observer"));
  // Phones deselect before showing the list and do not request a per-rename result.
  other.handle(json!({ "type": "deselectSession", "id": id })).await;
  other.handle(json!({ "type": "renameSession", "id": id, "title": "From list" })).await;
  wait(&other, "rename without a selected view", 4_000, || other.sessions().iter().any(|s| s["id"] == id && s["title"] == "From list")).await;
  assert!(other.active_id().is_none());
  assert_eq!(owner.store.load(&id).await.unwrap().title, "From list");
  other.handle(json!({ "type": "selectSession", "id": id })).await;
  wait(&other, "reopened controlled view", 5_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "control")).await;
  source.op(ConnectionOp::Disconnect { alias: alias.clone() }).await.unwrap();
  wait(&other, "frozen latest view", 8_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "disconnected" && v["turns"].to_string().contains("from observer"))).await;
  other.handle(json!({ "type": "renameSession", "id": id, "title": "Disconnected", "seq": 3 })).await;
  assert!(rename_result(3).is_some_and(|r| r["error"].as_str().is_some_and(|e| e.contains("Studio"))));
  source.op(ConnectionOp::Connect { alias: alias.clone(), accept_new_machine: false }).await.unwrap();
  wait(&other, "resubscription", 20_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "control")).await;
  source.op(ConnectionOp::SetSessionControl { alias: alias.clone(), on: false }).await.unwrap();
  wait(&other, "revoked while watching", 4_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "live" && v["status"] == "readonly")).await;
  other.handle(json!({ "type": "renameSession", "id": id, "title": "Denied", "seq": 2 })).await;
  assert!(rename_result(2).is_some_and(|r| r["error"].as_str().is_some_and(|e| e.contains("Studio"))));
  assert_eq!(owner.store.load(&id).await.unwrap().title, "From list");
  assert_eq!(other.toasts(), before_renames, "the result must not also raise a host toast");
  if take_over_here {
    // The phone watch card omits `local`. Taking over a live feed targets its paired engine even if new
    // sessions default to the host. Reopen and send: a transient ready frame is not proof of ownership.
    observer.op(ConnectionOp::SetLocalAgent { alias, agent: "fake".into(), on: Some(false) }).await.unwrap();
    assert!(other.active().is_some_and(|v| v["canTakeOver"] == true && v["standbyCopy"].is_null()));
    other.handle(json!({ "type": "takeOverSession", "sessionId": id })).await;
    wait(&other, "watcher owns the session", 15_000, || other.m.live_session(&id).is_some() && other.active().is_some_and(|v| v["id"] == id && v["status"] == "ready" && v["remoteAuth"].is_null() && v["runDevice"].is_null())).await;
    other.handle(json!({ "type": "deselectSession", "id": id })).await;
    other.handle(json!({ "type": "selectSession", "id": id })).await;
    other.handle(json!({ "type": "send", "sessionId": id, "text": "continue after takeover" })).await;
    let saved = other.m.live_session(&id).unwrap().to_record();
    assert_eq!(saved.cwd, folder);
    let turns = json!(saved.turns);
    assert!(turns.as_array().unwrap().iter().any(|t| t["text"] == "first"));
    assert!(turns.as_array().unwrap().iter().any(|t| t["text"] == "continue after takeover"));
    let standby: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(standby["copyOf"]["machine"], this_machine().0);
  } else {
    // Both clients in this test have the same physical machine id. Hand the session to the workspace engine
    // itself (an unambiguous third identity), then verify that its native session has the final unsynced prompt.
    let turn = owner.spawn_handle(json!({ "type": "send", "sessionId": id, "text": "slow tool" }));
    wait(&other, "last tool", 5_000, || other.active().is_some_and(|v| v["turns"].to_string().contains("sleep 60"))).await;
    owner.handle(json!({ "type": "send", "sessionId": id, "text": "queued on source" })).await;
    wait(&other, "queue before handover", 5_000, || other.active().is_some_and(|v| v["queued"].to_string().contains("queued on source"))).await;
    other.handle(json!({ "type": "takeOverSession", "sessionId": id, "local": false })).await;
    wait(&other, "handover from the live owner", 20_000, || other.active().is_some_and(|v| v.get("runDevice").is_none() && v["status"] == "ready" && v["turns"].to_string().contains("slow tool"))).await;
    turn.await.unwrap();
    wait(&other, "transferred queue ran once", 10_000, || other.active().is_some_and(|v| v["running"] == false && v["turns"].as_array().unwrap().iter().filter(|t| t["text"] == "queued on source").count() == 1)).await;
    wait(&owner, "former owner follows the new host", 10_000, || owner.m.live_session(&id).is_none() && owner.active().is_some_and(|v| v["remoteAuth"].is_object())).await;
  }
  other.dispose().await;
  owner.dispose().await;
  observer.dispose();
  source.dispose();
}

/// The owner's tool rows can beat the mirror upload. A finished child will not send another revision.
#[tokio::test(flavor = "multi_thread")]
async fn live_child_media_reaches_the_observer_without_another_turn() {
  use acpira_host::remote::peer::PeerLink;
  use acpira_host::store::transcript_store::blob_name;
  use crate::remote_peer::{ME, list_record, next_of};

  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let id = "s-media";
  let work = lab.path().join("hostfs/work");
  let host = lab.host_home().join(".acpira/sessions");
  std::fs::create_dir_all(&work).unwrap();
  std::fs::create_dir_all(host.join(id)).unwrap();
  let mut record = list_record(id, &work.to_string_lossy(), "Media", false);
  record["copyOf"] = json!({ "machine": this_machine().0, "name": "Studio" });
  std::fs::write(host.join(format!("{id}.json")), record.to_string()).unwrap();

  let source = lab.engine("source");
  let observer = lab.engine("observer");
  for c in [&source, &observer] {
    c.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
  }
  let client = source.ensure("example-host", Duration::from_secs(30)).await.unwrap();
  let mut owner = PeerLink::connect(&client, None, ME).await.unwrap();
  owner.send(&json!({ "type": "sessionFeed", "update": { "kind": "offer", "sessions": [record], "control": false } }));
  let other = Mgr::new(&lab.path().join("observer/sessions"), Opts { remote: Some(observer.clone()), ..Opts::fake(&fake).projects() });
  other.init().await;
  other.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": format!("ssh://example-host{}", work.display()) })).await;
  wait(&other, "the shared session", 30_000, || other.session_ids().iter().any(|s| s == id)).await;
  other.handle(json!({ "type": "selectSession", "id": id })).await;
  let watch = next_of(&mut owner, |v| v["request"]["kind"] == "watch").await;
  let push = |body| json!({ "type": "sessionFeed", "update": { "kind": "view", "id": id, "token": watch["token"], "body": body } });
  record["rev"] = json!(1);
  let cover = blob_name(".png", b"parent");
  record["turns"][0]["attachments"] = json!([{ "kind": "image", "blob": cover, "mimeType": "image/png" }]);
  owner.send(&push(json!({ "type": "session", "session": record })));
  wait(&other, "live view", 10_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "live")).await;
  other.handle(json!({ "type": "observeSubagent", "sessionId": id, "subagentId": "child" })).await;
  next_of(&mut owner, |v| v["request"]["ids"] == json!(["child"])).await;

  let pixels = b"only in child";
  let video = b"recording lands later";
  let png = blob_name(".png", pixels);
  let mp4 = blob_name(".mp4", video);
  std::fs::write(host.join(id).join(&png), pixels).unwrap();
  owner.send(&push(json!({ "type": "subagent", "subagentId": "child", "rev": 9, "running": false,
    "turns": [{ "role": "agent", "blocks": [
      { "type": "tool_call", "id": "a", "verbKey": "verb.showVideo", "status": "completed",
        "content": { "type": "image", "mimeType": "video/mp4", "blob": mp4, "uri": "/tmp/movie.mp4" } },
      { "type": "tool_call", "id": "b", "verbKey": "verb.showImage", "status": "completed",
        "content": { "type": "image", "mimeType": "image/png", "blob": png, "uri": "/tmp/beats.png" } },
      { "type": "text", "markdown": "finished" }
    ] }]
  })));
  let children = || other.events.lock().unwrap().iter().filter(|v| v["type"] == "subagent" && v["subagentId"] == "child").cloned().collect::<Vec<_>>();
  wait(&other, "text ahead of the recording", 5_000, || !children().is_empty()).await;
  let first = children().remove(0);
  assert!(first["turns"].to_string().contains("finished"));
  assert_eq!(first["running"], false);
  assert_eq!(first["pendingBlobs"], true);
  assert!(!first["turns"].to_string().contains(&mp4), "a player cannot open a remote-only blob");
  wait(&other, "image in the child", 5_000, || children().last().is_some_and(|v| v["turns"].to_string().contains(&png))).await;
  assert_eq!(other.store.read_blob(id, &png).await.unwrap(), pixels);
  assert!(!other.active().unwrap()["turns"].to_string().contains(&cover));
  std::fs::write(host.join(id).join(&cover), b"parent").unwrap();
  std::fs::write(host.join(id).join(&mp4), video).unwrap();
  wait(&other, "recording without a new revision from the owner", 8_000, || children().last().is_some_and(|v| v["turns"].to_string().contains(&mp4))).await;
  assert_eq!(other.store.read_blob(id, &mp4).await.unwrap(), video);
  let seen = children();
  assert!(seen.windows(2).all(|p| p[0]["rev"].as_i64() < p[1]["rev"].as_i64()));
  assert!(seen.last().unwrap()["turns"].to_string().contains(&png));
  assert_ne!(seen.last().unwrap()["pendingBlobs"], true);
  wait(&other, "late parent attachment", 8_000, || other.active().is_some_and(|v| v["turns"].to_string().contains(&cover))).await;
  assert_eq!(other.store.read_blob(id, &cover).await.unwrap(), b"parent");
  other.dispose().await;
  observer.dispose();
  source.dispose();
}
