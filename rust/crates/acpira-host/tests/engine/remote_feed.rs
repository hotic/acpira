//! Two clients and the real workspace engine behind fake SSH. No periodic body upload during this test:
//! a change on the second client must have crossed the reverse subscription and the forward peer view.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use acpira_host::remote::host_store::{HostMirror, this_machine};
use acpira_shared::remote::ConnectionOp;
use serde_json::json;

use crate::remote_connections::Lab;
use crate::remote_peer::{StopEngines, wait};
use crate::session_manager::{Mgr, Opts};

#[tokio::test(flavor = "multi_thread")]
async fn local_run_follows_the_owner_across_two_ssh_clients() {
  exercise_live_feed(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_card_takes_over_on_the_connected_computer() {
  exercise_live_feed(true).await;
}

async fn exercise_live_feed(take_over_here: bool) {
  let fake = crate::fake_or_skip!();
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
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
  let turn = owner.spawn_handle(json!({ "type": "send", "sessionId": id, "text": "slow" }));
  wait(&other, "live text while running", 6_000, || other.active().is_some_and(|v| v["running"] == true && v["turns"].to_string().contains("1 2 3"))).await;
  other.handle(json!({ "type": "stop", "sessionId": id })).await;
  wait(&other, "a read-only stop cannot stop the owner", 4_000, || other.active().is_some_and(|v| v["turns"].to_string().contains("6 7 8"))).await;
  source.op(ConnectionOp::SetSessionControl { alias: alias.clone(), on: true }).await.unwrap();
  wait(&other, "opt-in control", 4_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "control" && v["status"] == "ready")).await;
  other.handle(json!({ "type": "stop", "sessionId": id })).await;
  tokio::time::timeout(Duration::from_secs(3), turn).await.unwrap().unwrap();
  wait(&other, "end of the stopped turn", 4_000, || other.active().is_some_and(|v| v["running"] == false)).await;
  other.handle(json!({ "type": "send", "sessionId": id, "text": "from observer" })).await;
  wait(&owner, "send stayed on the owner", 5_000, || owner.active().is_some_and(|v| v["turns"].to_string().contains("from observer") && v["running"] == false)).await;
  assert!(other.m.live_session(&id).is_none());
  assert!(!std::fs::read_to_string(&path).unwrap().contains("from observer"));
  source.op(ConnectionOp::Disconnect { alias: alias.clone() }).await.unwrap();
  wait(&other, "frozen latest view", 8_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "disconnected" && v["turns"].to_string().contains("from observer"))).await;
  source.op(ConnectionOp::Connect { alias: alias.clone(), accept_new_machine: false }).await.unwrap();
  wait(&other, "resubscription", 20_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "control")).await;
  source.op(ConnectionOp::SetSessionControl { alias: alias.clone(), on: false }).await.unwrap();
  wait(&other, "revoked while watching", 4_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == "live" && v["status"] == "readonly")).await;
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
