//! Foreign-copy standby, live updates and ownership committed only after a successful local start.

use super::*;
use acpira_host::store::record::SessionRecord;
use acpira_shared::transcript::Turn;
use std::time::Duration;

fn copy(id: &str, cwd: &str) -> SessionRecord {
  serde_json::from_value(json!({
    "id": id, "agent": "fake", "cwd": cwd, "title": "Copied title", "acpSessionId": "foreign-native",
    "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
    "turns": [{ "role": "user", "text": "earlier question" },
      { "role": "agent", "blocks": [{ "type": "text", "markdown": "earlier answer" }], "stop": "end_turn" }],
    "controls": { "modeId": "agent", "modes": [{ "id": "agent", "name": "Agent" }, { "id": "plan", "name": "Plan" }],
      "options": [{ "id": "model", "name": "Model", "value": "m1", "options": [{ "id": "m1", "name": "First" }, { "id": "m2", "name": "Second" }] }] },
    "copyOf": { "machine": "other-machine", "name": "Laptop" }
  })).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn standby_streams_new_copies_keeps_picks_and_promotes_on_send() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let mut record = copy("standby", work.path().to_str().unwrap());
  m.store.flush(Arc::new(record.clone())).await.unwrap();
  m.init().await;
  m.handle(json!({ "type": "selectSession", "id": record.id })).await;
  let revision = m.active().unwrap()["rev"].as_i64().unwrap();
  assert!(revision < 0);
  assert_eq!(m.active().unwrap()["status"], "ready");
  assert!(m.active().unwrap()["error"].is_null());
  assert!(m.m.live_session(&record.id).is_none());
  m.handle(json!({ "type": "setMode", "id": "plan" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  record.updated_at = "2026-01-02T00:00:00.000Z".into();
  record.turns.extend(serde_json::from_value::<Vec<Turn>>(json!([
    { "role": "user", "text": "new remote question" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "new remote answer" }], "stop": "end_turn" }
  ])).unwrap());
  assert!(m.store.put_copy(&record, None).await.unwrap().written());
  until(|| m.active().is_some_and(|s| turns_in(&s) == 4), 5000).await;
  assert_eq!(m.active().unwrap()["controls"]["modeId"], "plan");
  assert!(m.m.live_session(&record.id).is_none());
  let before_send = m.events.lock().unwrap().len();
  m.handle(json!({ "type": "send", "text": "inspect-history" })).await;
  // The very first view pushed during promotion must already carry the user's message in `queued` while `starting`,
  // so pages show the sent bubble immediately (via heldPrompt) instead of hiding it until the CLI finishes booting,
  // and the landed user turn keeps that queued entry's id so the bubble does not remount.
  let starting_queued_id = {
    let events = m.events.lock().unwrap();
    let first_starting = events[before_send..]
      .iter()
      .find_map(|e| {
        let s = e.get("session").filter(|s| s["id"] == record.id && s["status"] == "starting")?;
        Some(s.clone())
      })
      .expect("expected a starting view during copy promotion");
    let queued = first_starting["queued"].as_array().expect("starting view must carry queued prompt");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["text"], "inspect-history");
    queued[0]["id"].as_str().unwrap().to_owned()
  };
  let session = m.m.live_session(&record.id).unwrap();
  let saved = session.to_record();
  assert_eq!(saved.controls.mode_id.as_deref(), Some("plan"));
  assert_eq!(saved.controls.options.iter().find(|c| c.id == "model").unwrap().value.as_deref(), Some("m2"));
  assert!(saved.copy_of.is_none() && !saved.history_pending && saved.history_context);
  assert!(m.active().unwrap()["rev"].as_i64().unwrap() >= 0);
  assert_eq!(m.active().unwrap()["turns"][4]["id"].as_str(), Some(starting_queued_id.as_str()));
  assert!(m.active().unwrap()["turns"][5].to_string().contains("new remote answer"));
  m.store.flush(session).await.unwrap();
  assert!(m.store.load(&record.id).await.unwrap().copy_of.is_none());
  record.updated_at = "2999-01-01T00:00:00.000Z".into();
  assert!(!m.store.put_copy(&record, None).await.unwrap().written());
  assert!(m.store.load(&record.id).await.unwrap().copy_of.is_none());
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_promotion_never_claims_the_disk_record_even_when_the_manager_closes() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting(json!({ "command": "/missing-continuity-agent" })), "fake"));
  let record = copy("no-agent", work.path().to_str().unwrap());
  m.store.flush(Arc::new(record.clone())).await.unwrap();
  m.init().await;
  m.handle(json!({ "type": "selectSession", "id": record.id })).await;
  m.handle(json!({ "type": "send", "text": "do not lose this record" })).await;
  let failed = m.active().unwrap();
  assert_eq!(failed["status"], "error");
  assert_eq!(failed["queued"][0]["text"], "do not lose this record");
  assert!(m.store.load(&record.id).await.unwrap().copy_of.is_some());
  m.dispose().await;
  assert!(m.store.load(&record.id).await.unwrap().copy_of.is_some());
}

// A promotion that stops on sign-in gives the copy back: the lease goes, so the owner's next copy lands instead of
// being refused, and the standby follows it with the sign-in failure and the queued prompt still on show
#[tokio::test(flavor = "multi_thread")]
async fn a_promotion_stopped_on_sign_in_lets_the_owners_copies_land() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let cwd = work.path().join("needs-auth");
  std::fs::create_dir_all(&cwd).unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let mut record = copy("stalled", cwd.to_str().unwrap());
  m.store.flush(Arc::new(record.clone())).await.unwrap();
  m.init().await;
  m.handle(json!({ "type": "selectSession", "id": record.id })).await;
  m.handle(json!({ "type": "send", "text": "keep me" })).await;
  let stalled = m.active().unwrap();
  assert_eq!(stalled["status"], "auth_required", "{:#?}", m.logs());
  assert_eq!(stalled["queued"][0]["text"], "keep me");
  assert!(m.m.live_session(&record.id).is_none());
  // Its record says nothing happened; the list must not, with a prompt nobody ran
  let listed = m.m.sessions().into_iter().find(|s| s.id == record.id).unwrap();
  assert_eq!(listed.state, Some(acpira_shared::transcript::SummaryState::Error));
  record.updated_at = "2026-01-02T00:00:00.000Z".into();
  record.turns.extend(serde_json::from_value::<Vec<Turn>>(json!([
    { "role": "user", "text": "owner kept going" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "owner's answer" }], "stop": "end_turn" }
  ])).unwrap());
  assert!(m.store.put_copy(&record, None).await.unwrap().written());
  until(|| m.active().is_some_and(|s| turns_in(&s) == 4), 5000).await;
  let followed = m.active().unwrap();
  assert_eq!(followed["status"], "auth_required");
  assert_eq!(followed["queued"][0]["text"], "keep me");
  assert!(m.store.load(&record.id).await.unwrap().copy_of.is_some());
  m.dispose().await;
}

// A rename claims the copy for this machine and nothing more: no agent starts when the standby next reads its record,
// and what was picked on it is still there for the first send
#[tokio::test(flavor = "multi_thread")]
async fn a_list_edit_claims_a_standby_copy_without_an_agent_and_keeps_its_picks() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let record = copy("claimed", work.path().to_str().unwrap());
  m.store.flush(Arc::new(record.clone())).await.unwrap();
  m.init().await;
  m.handle(json!({ "type": "selectSession", "id": record.id })).await;
  m.handle(json!({ "type": "setMode", "id": "plan" })).await;
  m.handle(json!({ "type": "renameSession", "id": record.id, "title": "Renamed here" })).await;
  assert!(m.store.load(&record.id).await.unwrap().copy_of.is_none());
  // Past the standby's next looks at the record it follows
  tokio::time::sleep(Duration::from_millis(2500)).await;
  assert!(m.m.live_session(&record.id).is_none(), "{:#?}", m.logs());
  let shown = m.active().unwrap();
  assert!(shown["rev"].as_i64().unwrap() < 0);
  assert_eq!((&shown["title"], &shown["controls"]["modeId"]), (&json!("Renamed here"), &json!("plan")));
  m.handle(json!({ "type": "send", "text": "inspect-history" })).await;
  let saved = m.m.live_session(&record.id).unwrap().to_record();
  assert_eq!(saved.controls.mode_id.as_deref(), Some("plan"));
  assert_eq!(saved.title, "Renamed here");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_synced_builtin_log_promotes_by_resuming_native_context() {
  let root = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let home = root.path().join("lease-home");
  let server = acpira_agent::mock::MockModel::start();
  std::fs::create_dir_all(home.join("agent/sessions")).unwrap();
  std::fs::write(home.join("providers.json"), json!({ "version": 1, "fastModel": "off", "providers": [{
    "id": "mock", "name": "Mock", "format": "openai-chat", "baseUrl": server.base_url(),
    "models": [{ "id": "m1", "name": "Mock", "context": 64000 }]
  }] }).to_string()).unwrap();
  std::fs::write(home.join("secrets.json"), json!({ "acpira.provider.mock": "test" }).to_string()).unwrap();
  let native = "native-lossless";
  let log = [
    json!({ "type": "session", "id": native, "cwd": work.path(), "format": 1 }),
    json!({ "type": "item", "item": { "role": "user", "parts": [{ "text": "native-only secret context" }] } }),
    json!({ "type": "item", "item": { "role": "assistant", "text": "native answer", "reasoning": "", "calls": [] } }),
  ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n";
  std::fs::write(home.join("agent/sessions").join(format!("{native}.jsonl")), &log).unwrap();
  let opts = Opts::with_agents(json!({ "acpira": { "name": "Acpira", "command": env!("CARGO_BIN_EXE_acpira"), "args": ["agent", "--home", home] } }), "acpira");
  let m = Mgr::new(root.path(), opts);
  let mut record = copy("builtin-copy", work.path().to_str().unwrap());
  record.agent = "acpira".into();
  record.acp_session_id = Some(native.into());
  record.controls = Default::default();
  m.store.flush(Arc::new(record)).await.unwrap();
  m.init().await;
  m.handle(json!({ "type": "selectSession", "id": "builtin-copy" })).await;
  server.push(acpira_agent::mock::text("resumed"));
  m.handle(json!({ "type": "send", "text": "continue here" })).await;
  let session = m.m.live_session("builtin-copy").unwrap();
  assert_eq!(session.to_record().acp_session_id.as_deref(), Some(native));
  assert!(!session.to_record().history_pending);
  assert!(!session.to_record().history_context);
  let requests = server.requests();
  let sent = requests[0].body["messages"].to_string();
  assert!(sent.contains("native-only secret context") && !sent.contains("acpira://history"), "{sent}");
  assert!(m.store.load("builtin-copy").await.unwrap().copy_of.is_none());
  m.dispose().await;
}

// The owner said it still works on the session: an agent started here would work on the same folder beside the owner's,
// so the copy is read-only and nothing short of a takeover promotes or claims it
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_whose_owner_still_works_on_it_is_read_only_until_taken_over() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let mut record = copy("running-copy", work.path().to_str().unwrap());
  record.copy_of.as_mut().unwrap().running = true;
  m.store.flush(Arc::new(record.clone())).await.unwrap();
  m.init().await;
  m.handle(json!({ "type": "selectSession", "id": record.id })).await;
  let shown = m.active().unwrap();
  assert_eq!((&shown["status"], &shown["canTakeOver"]), (&json!("readonly"), &json!(true)), "{shown}");
  assert!(shown["error"].as_str().unwrap_or_default().contains("Laptop"), "{shown}");
  assert_eq!(shown["errorNote"], json!({ "key": "host.sessionCopy", "params": { "machine": "Laptop" } }), "{shown}");

  m.handle(json!({ "type": "send", "text": "do not start beside the owner" })).await;
  m.handle(json!({ "type": "renameSession", "id": record.id, "title": "Claimed here" })).await;
  assert!(m.m.live_session(&record.id).is_none(), "{:#?}", m.logs());
  assert_eq!(m.toasts().iter().filter(|t| t.contains("Laptop")).count(), 2, "{:?}", m.toasts());
  let kept = m.store.load(&record.id).await.unwrap();
  assert!(kept.copy_of.is_some() && kept.title == "Copied title");

  // The owner's work ended: the copy stands by as any other
  record.updated_at = "2026-01-02T00:00:00.000Z".into();
  record.copy_of.as_mut().unwrap().running = false;
  assert!(m.store.put_copy(&record, None).await.unwrap().written());
  until(|| m.active().is_some_and(|s| s["status"] == "ready"), 5000).await;
  assert_ne!(m.active().unwrap()["canTakeOver"], true);

  // At work again, and taken over: the session runs here from now on
  record.updated_at = "2026-01-03T00:00:00.000Z".into();
  record.copy_of.as_mut().unwrap().running = true;
  assert!(m.store.put_copy(&record, None).await.unwrap().written());
  until(|| m.active().is_some_and(|s| s["status"] == "readonly"), 5000).await;
  m.handle(json!({ "type": "takeOverSession", "sessionId": record.id })).await;
  let taken = m.active().unwrap();
  assert_eq!(taken["status"], "ready", "{taken} / {:?}", m.toasts());
  assert!(m.m.live_session(&record.id).is_some());
  assert!(m.store.load(&record.id).await.unwrap().copy_of.is_none());
  m.dispose().await;
}

// The host took the session over while a turn still ran here: the turn stops instead of working on beside the host's
// agent, and what it wrote stays as a branch
#[tokio::test(flavor = "multi_thread")]
async fn a_host_takeover_stops_the_turn_still_running_here() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting(json!({ "env": { "FAKE_SLOW_STEP_MS": "500" } })), "fake"));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "first" })).await;
  let id = m.active_id().unwrap();
  // What the host has, and now owns: the session before the turn below
  let host = m.m.live_session(&id).unwrap().to_record();
  let running = m.spawn_handle(json!({ "type": "send", "text": "slow" }));
  until(|| m.active().is_some_and(|s| s["running"] == true), 5000).await;

  m.m.retire_host_copy(&id, &host).await.unwrap_or_else(|e| panic!("{e:#}; log: {:#?}", m.logs()));
  running.await.unwrap();
  assert!(m.m.live_session(&id).is_none());
  assert!(m.store.load(&id).await.is_none());
  let branch = m.m.sessions().into_iter().find(|s| s.id != id).expect("the turn's work is kept as a branch");
  let saved = m.store.load(&branch.id).await.unwrap();
  assert_eq!(saved.forked_from.as_ref().map(|f| f.session_id.as_str()), Some(id.as_str()));
  assert_eq!(saved.turns.len(), 4, "{:#?}", saved.turns);
  assert!(matches!(&saved.turns[2], Turn::User(u) if u.text == "slow"));
  assert!(matches!(&saved.turns[3], Turn::Agent(a) if a.stop == Some(acpira_shared::transcript::TurnStop::Cancelled)), "{:#?}", saved.turns[3]);
  m.dispose().await;
}
