//! Remembered picks and per-model parameter shapes in prefs.json

use super::*;

fn option_values(view: &Value) -> Vec<Value> {
  view["controls"]["options"].as_array().unwrap().iter().map(|c| c["value"].clone()).collect()
}

// Every pick saves prefs.json in the background: a burst of picks must leave the last one on disk once dispose returns, never an
// older snapshot that finished writing late
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_picks_leaves_the_last_one_on_disk_after_dispose() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  for i in 0..20 {
    let effort = if i % 2 == 0 { "low" } else { "high" };
    m.handle(json!({ "type": "setConfig", "configId": "effort", "value": effort })).await;
  }
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "low" })).await;
  m.dispose().await;
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  assert_eq!(store.load_prefs().await.last_settings["fake"].config["effort"], "low");
}

// The fake agent's process starts every session on model m1 / effort high / mode agent; the option values and the mode picked last
// come back on the next new session. Only the user's own picks count: a mode the agent switches by itself is not a choice
#[tokio::test(flavor = "multi_thread")]
async fn the_last_chosen_config_values_and_picked_mode_are_remembered_per_agent_and_replayed() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  assert_eq!(option_values(&m.active().unwrap()), [json!("m1"), json!("high")]);
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "low" })).await;
  assert_eq!(v(m.m.last_settings("fake")), json!({ "config": { "model": "m2", "effort": "low" } }));
  m.handle(json!({ "type": "setMode", "id": "plan" })).await;
  assert_eq!(v(m.m.last_settings("fake")), json!({ "modeId": "plan", "config": { "model": "m2", "effort": "low" } }));
  // a mode the agent switches by itself is that session's business — the memory keeps what the user picked, and a later config
  // pick must not overwrite it either
  m.handle(json!({ "type": "send", "text": "mode:agent" })).await;
  assert_eq!(m.active().unwrap()["controls"]["modeId"], "agent");
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "high" })).await;
  assert_eq!(v(m.m.last_settings("fake")), json!({ "modeId": "plan", "config": { "model": "m2", "effort": "high" } }));
  m.new_session(None).await;
  assert_eq!(option_values(&m.active().unwrap()), [json!("m2"), json!("high")]);
  assert_eq!(m.active().unwrap()["controls"]["modeId"], "plan");
  // the applied choices are what the new session's first turn records
  m.handle(json!({ "type": "send", "text": "inspect-history" })).await;
  let markdown = last_turn(&m.active().unwrap())["blocks"].to_string();
  assert!(markdown.contains("\\\"model\\\":\\\"m2\\\"") && markdown.contains("\\\"mode\\\":\\\"plan\\\""), "{markdown}");
  m.dispose().await;

  // reload: the memory is on disk; a stale value (no longer in the agent's list) is passed over while the others still apply
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let mut prefs = store.load_prefs().await;
  assert_eq!(v(&prefs.last_settings["fake"]), json!({ "modeId": "plan", "config": { "model": "m2", "effort": "high" } }));
  prefs.last_settings.insert("fake".into(), serde_json::from_value(json!({ "modeId": "plan", "config": { "model": "gone", "effort": "low" } })).unwrap());
  store.save_prefs(&prefs, &["fake".into()]).await.unwrap();
  let m2 = Mgr::new(dir.path(), Opts::fake(&fake));
  m2.init().await;
  m2.new_session(None).await;
  assert_eq!(option_values(&m2.active().unwrap()), [json!("m1"), json!("low")]);
  assert_eq!(m2.active().unwrap()["controls"]["modeId"], "plan");
  // a remembered mode the agent no longer offers is skipped like any other stale value
  m2.dispose().await;
  prefs.last_settings.insert("fake".into(), serde_json::from_value(json!({ "modeId": "gone", "config": {} })).unwrap());
  store.save_prefs(&prefs, &["fake".into()]).await.unwrap();
  let m3 = Mgr::new(dir.path(), Opts::fake(&fake));
  m3.init().await;
  m3.new_session(None).await;
  assert_eq!(m3.active().unwrap()["controls"]["modeId"], "agent");
  m3.dispose().await;
}

fn option_value(view: &Value, id: &str) -> Value {
  view["controls"]["options"].as_array().unwrap().iter().find(|c| c["id"] == id).map_or(Value::Null, |c| c["value"].clone())
}

// Each model keeps the level it last ran with: a switch back restores it instead of carrying the other model's over, and
// the view reports every model's parameters, newest model first. Parameters sent along with the model win over the memory
#[tokio::test(flavor = "multi_thread")]
async fn each_model_keeps_its_own_level_and_a_switch_back_restores_it() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "low" })).await;
  // A model never run before keeps the level the session was on
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  assert_eq!(option_values(&m.active().unwrap()), [json!("m2"), json!("low")]);
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "high" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m1" })).await;
  assert_eq!(option_values(&m.active().unwrap()), [json!("m1"), json!("low")]);
  let memory = json!({ "recent": ["m1", "m2"], "picks": { "m1": { "effort": "low" }, "m2": { "effort": "high" } } });
  assert_eq!(m.active().unwrap()["modelMemory"], memory);
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  assert_eq!(option_values(&m.active().unwrap()), [json!("m2"), json!("high")]);
  // A level picked together with the model wins over what the model last ran with, and becomes its memory
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m1" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2", "also": { "effort": "low", "gone": "x" } })).await;
  assert_eq!(option_values(&m.active().unwrap()), [json!("m2"), json!("low")]);
  assert_eq!(m.active().unwrap()["modelMemory"]["picks"]["m2"], json!({ "effort": "low" }));
  m.dispose().await;
  // The memory is on disk for the next engine
  let next = Mgr::new(dir.path(), Opts::fake(&fake));
  next.init().await;
  assert_eq!(v(next.m.model_memory("fake")), json!({ "recent": ["m2", "m1"], "picks": { "m1": { "effort": "low" }, "m2": { "effort": "low" } } }));
  next.dispose().await;
}

// A phone sends only touched controls. A model-only pick restores its own level; a level picked with it wins.
#[tokio::test(flavor = "multi_thread")]
async fn a_sparse_mobile_draft_inherits_the_target_models_effort() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({"type":"setConfig","configId":"effort","value":"low"})).await;
  m.handle(json!({"type":"setConfig","configId":"model","value":"m2","also":{"effort":"high"}})).await;
  for (config, model, effort) in [(json!({}), "m2", "high"), (json!({"model":"m1"}), "m1", "low"),
    (json!({"model":"m2","effort":"low"}), "m2", "low")] {
    m.handle(json!({"type":"newSession","settings":{"config":config}})).await;
    assert_eq!(option_values(&m.active().unwrap()), [json!(model), json!(effort)]);
    assert_eq!(m.m.last_settings("fake").unwrap().config["effort"], effort);
  }
  m.dispose().await;
}

// The approval level and the sidekick are the session's, not a model's: neither is kept per model nor put back by a
// model switch, while the model's own Fast toggle is
#[tokio::test(flavor = "multi_thread")]
async fn only_a_models_own_parameters_are_kept_per_model() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting(json!({ "env": { "FAKE_APPROVAL": "1", "FAKE_SIDEKICK": "1", "FAKE_BOOL": "1" } })), "fake"));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "setConfig", "configId": "approval", "value": "auto" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "fast", "value": "true" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "approval", "value": "ask" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "sidekick", "value": "m1" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "fast", "value": "false" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m1" })).await;
  let view = m.active().unwrap();
  assert_eq!(option_value(&view, "fast"), "true");
  assert_eq!(option_value(&view, "approval"), "ask");
  assert_eq!(option_value(&view, "sidekick"), "m1");
  let both = json!({ "m1": { "effort": "high", "fast": "true" }, "m2": { "effort": "high", "fast": "false" } });
  assert_eq!(view["modelMemory"]["picks"], both);
  m.dispose().await;
}

fn shape_ids(shape: &Value) -> Vec<String> {
  shape.as_array().map(|a| a.iter().map(|c| format!("{}:{}", c["id"].as_str().unwrap(), c["options"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap()).collect::<Vec<_>>().join("|"))).collect()).unwrap_or_default()
}

async fn shape_keys(dir: &Path) -> Vec<String> {
  let store = TranscriptStore::new(dir.to_path_buf(), Arc::new(|_: &str| {}), None);
  let mut keys: Vec<String> = store.load_prefs().await.model_shapes.and_then(|s| s.get("fake").map(|x| v(x).as_object().unwrap().keys().cloned().collect())).unwrap_or_default();
  keys.sort();
  keys
}

// The history editor switches models locally; what each model really offers (Devin: SWE-2 drops `speed`) is learned from live
// switches, carried on the view and kept in prefs.json for the next host
#[tokio::test(flavor = "multi_thread")]
async fn each_models_parameters_are_learned_from_live_switches_and_carried_on_the_view() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let opts = || Opts::with_agents(fake.setting(json!({ "env": { "FAKE_SPEED": "1", "FAKE_MODELS": "x3" } })), "fake");
  let m = Mgr::new(dir.path(), opts());
  m.init().await;
  m.new_session(None).await;
  // The shape is learned from the ready session on its next flush
  until(|| m.active().is_some_and(|a| !a["modelShapes"]["m1"].is_null()), 2000).await;
  assert_eq!(shape_ids(&m.active().unwrap()["modelShapes"]["m1"]), ["effort:low|high", "speed:standard|fast"]);
  let before = m.active().unwrap()["modelShapes"].clone();
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "low" })).await;
  // A value change is not a new shape
  assert_eq!(m.active().unwrap()["modelShapes"], before);
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  until(|| m.active().is_some_and(|a| !a["modelShapes"]["m2"].is_null()), 2000).await;
  assert_eq!(shape_ids(&m.active().unwrap()["modelShapes"]["m2"]), ["effort:high"]);
  // prefs writes are fire-and-forget
  let t0 = std::time::Instant::now();
  while shape_keys(dir.path()).await != ["m1", "m2"] {
    assert!(t0.elapsed() < std::time::Duration::from_secs(5), "shapes never reached prefs.json");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
  }
  m.dispose().await;
  let next = Mgr::new(dir.path(), opts());
  let other = Mgr::new(dir.path(), opts());
  next.init().await;
  next.new_session(None).await;
  until(|| next.active().is_some_and(|a| a["modelShapes"].as_object().is_some_and(|o| o.len() >= 2)), 2000).await;
  let mut keys: Vec<String> = next.active().unwrap()["modelShapes"].as_object().unwrap().keys().cloned().collect();
  keys.sort();
  assert_eq!(keys, ["m1", "m2"]);
  // Another window that was already running picks up a shape learned here on focus / webview ready, with a newer rev
  other.init().await;
  other.new_session(None).await;
  let rev = other.active().unwrap()["rev"].as_i64().unwrap();
  next.handle(json!({ "type": "setConfig", "configId": "model", "value": "x3" })).await;
  let t0 = std::time::Instant::now();
  while !shape_keys(dir.path()).await.contains(&"x3".to_owned()) {
    assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
  }
  other.m.refresh_index().await;
  until(|| other.active().is_some_and(|a| !a["modelShapes"]["x3"].is_null()), 2000).await;
  assert_eq!(shape_ids(&other.active().unwrap()["modelShapes"]["x3"]), ["effort:high"]);
  assert!(other.active().unwrap()["rev"].as_i64().unwrap() > rev);
  next.dispose().await;
  other.dispose().await;
}

// A new session shows its remembered choices from the first frame: session/new's defaults (m1 / high / agent) never reach the
// screen while a slow agent replays them one request at a time, and a prompt sent meanwhile waits for the replay instead of
// running under the defaults
#[tokio::test(flavor = "multi_thread")]
async fn remembered_choices_show_from_the_first_frame_and_a_prompt_waits_for_the_replay() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting(json!({ "env": { "FAKE_CONFIG_DELAY_MS": "150" } })), "fake"));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "low" })).await;
  m.handle(json!({ "type": "setMode", "id": "plan" })).await;
  // a turn keeps the first session out of the empty-session cleanup, so its controls stay known
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  let first = m.active_id().unwrap();
  m.events.lock().unwrap().clear();

  let (mgr, viewer) = (m.m.clone(), m.v.clone());
  let opening = tokio::spawn(async move { mgr.new_session_for(&viewer, None, None, None, None).await.unwrap() });
  until(|| m.active_id().is_some_and(|id| id != first) && m.active().is_some_and(|a| a["status"] == "ready"), 5000).await;
  // the replay is still in flight here: the prompt queues behind it
  m.handle(json!({ "type": "send", "text": "inspect-history" })).await;
  opening.await.unwrap();
  until(|| m.active().is_some_and(|a| a["running"] == false && turns_len(Some(a.clone())) == 2), 5000).await;

  let id = m.active_id().unwrap();
  let frames: Vec<Value> =
    m.events.lock().unwrap().iter().filter(|e| e["type"] == "session" && e["session"]["id"] == id.as_str()).map(|e| e["session"].clone()).collect();
  assert!(frames.iter().any(|f| f["status"] == "starting" && f["controls"]["modeId"] == "plan"), "the mode was not painted before session/new");
  for f in &frames {
    let options = f["controls"]["options"].as_array().cloned().unwrap_or_default();
    if !options.is_empty() {
      assert_eq!(option_values(f), [json!("m2"), json!("low")], "status {}", f["status"]);
    }
    if f["controls"]["modes"].as_array().is_some_and(|m| !m.is_empty()) {
      assert_eq!(f["controls"]["modeId"], "plan", "status {}", f["status"]);
    }
  }
  // the queued prompt ran under the replayed choices
  let markdown = last_turn(&m.active().unwrap())["blocks"].to_string();
  assert!(markdown.contains("\\\"model\\\":\\\"m2\\\"") && markdown.contains("\\\"mode\\\":\\\"plan\\\""), "{markdown}");
  m.dispose().await;
}

// A window whose engine was already running takes the last pick from the other one, even for a model it knew.
#[tokio::test(flavor = "multi_thread")]
async fn another_engine_picks_up_the_model_for_its_next_session() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let a = Mgr::new(dir.path(), Opts::fake(&fake));
  let b = Mgr::new(dir.path(), Opts::fake(&fake));
  a.init().await;
  b.init().await;
  until(|| a.m.bus_connected() && b.m.bus_connected(), 3000).await;
  a.new_session(None).await;
  a.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  a.handle(json!({ "type": "setConfig", "configId": "model", "value": "m1" })).await;
  until(|| b.m.last_settings("fake").is_some_and(|p| p.config["model"] == "m1"), 3000).await;
  a.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2", "also": { "effort": "low" } })).await;
  a.dispose().await;
  b.m.refresh_index().await;
  b.new_session(None).await;
  let view = b.active().unwrap();
  assert_eq!(option_values(&view), [json!("m2"), json!("low")]);
  assert_eq!(view["modelMemory"]["recent"][0], "m2");
  assert_eq!(view["modelMemory"]["picks"]["m2"]["effort"], "low");
  b.dispose().await;
}

// A stale engine (no push bus) changing the effort of an old chat must not restore that model on disk.
#[tokio::test(flavor = "multi_thread")]
async fn another_models_effort_pick_does_not_change_the_default_model() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let a = Mgr::new(dir.path(), Opts::fake(&fake).no_bus());
  let b = Mgr::new(dir.path(), Opts::fake(&fake).no_bus());
  a.init().await;
  b.init().await;
  a.new_session(None).await;
  b.new_session(None).await;
  a.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  a.dispose().await;
  b.handle(json!({ "type": "setConfig", "configId": "effort", "value": "low" })).await;
  b.dispose().await;
  let prefs = b.store.load_prefs().await;
  assert_eq!(v(&prefs.last_settings["fake"].config), json!({ "model": "m2", "effort": "high" }));
  assert_eq!(prefs.model_memory["fake"].picks["m1"]["effort"], "low");
}

// The built-in agent starts on the first listed model. An older chat keeps that model, but a change to its
// approval level must not pick it again for new chats in this or another project.
#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_model_pick_survives_projects_windows_and_reopening_an_older_chat() {
  let root = tempfile::tempdir().unwrap();
  let home = root.path().join("lease-home");
  let (a, b) = (root.path().join("a"), root.path().join("b"));
  for dir in [&home, &a, &b] { std::fs::create_dir_all(dir).unwrap(); }
  let server = acpira_agent::mock::MockModel::start();
  std::fs::write(home.join("providers.json"), json!({ "version": 1, "fastModel": "off", "providers": [{
    "id": "mock", "format": "openai-chat", "baseUrl": server.base_url(), "models": [{ "id": "deepseek-v4.1-flash" }, { "id": "gpt-6.2-astra" }]
  }] }).to_string()).unwrap();
  std::fs::write(home.join("secrets.json"), json!({ "acpira.provider.mock": "test" }).to_string()).unwrap();
  let opts = Opts::with_agents(json!({ "acpira": { "name": "Acpira", "command": env!("CARGO_BIN_EXE_acpira"), "args": ["agent", "--home", home] } }), "acpira").projects();
  let m = Mgr::new(root.path(), opts.clone());
  m.init().await;
  m.handle(json!({ "type": "newSession", "cwd": a })).await;
  let old = m.active_id().unwrap();
  server.push(acpira_agent::mock::text("done"));
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  m.handle(json!({ "type": "newSession", "cwd": a })).await;
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "mock/gpt-6.2-astra", "also": { "fast": "ultrafast" } })).await;
  let window = m.m.attach(None);
  m.handle_on(&window, json!({ "type": "newSession", "cwd": b })).await;
  assert_eq!(option_value(&m.active_of(&window).unwrap(), "model"), "mock/gpt-6.2-astra");
  m.dispose().await;

  let next = Mgr::new(root.path(), opts);
  next.init().await;
  next.handle(json!({ "type": "selectSession", "id": old })).await;
  assert_eq!(option_value(&next.active().unwrap(), "model"), "mock/deepseek-v4.1-flash");
  assert_eq!(next.m.last_settings("acpira").unwrap().config["model"], "mock/gpt-6.2-astra");
  next.handle(json!({ "type": "setConfig", "configId": "approval", "value": "auto-edit" })).await;
  next.handle(json!({ "type": "newSession", "cwd": b })).await;
  let view = next.active().unwrap();
  assert_eq!(option_value(&view, "approval"), "auto-edit");
  assert_eq!(option_value(&view, "model"), "mock/gpt-6.2-astra");
  assert_eq!(option_value(&view, "fast"), "ultrafast");
  assert_eq!(view["modelMemory"]["recent"][0], "mock/gpt-6.2-astra");
  server.push(acpira_agent::mock::text("done"));
  next.handle(json!({ "type": "send", "text": "hello" })).await;
  assert_eq!(server.requests().last().unwrap().body["model"], "gpt-6.2-astra");
  next.dispose().await;
}

// The provider default has no speed control. Neither it nor the previous session's Fast may leak into the
// first frames or the first model request of a mobile draft that picked Ultra Fast.
#[tokio::test(flavor = "multi_thread")]
async fn draft_speed_survives_the_first_send_and_switching_back() {
  let root = tempfile::tempdir().unwrap();
  let home = root.path().join("lease-home");
  let server = acpira_agent::mock::MockModel::start();
  std::fs::create_dir_all(&home).unwrap();
  std::fs::write(home.join("providers.json"), json!({ "version": 1, "fastModel": "off", "providers": [{
    "id": "mock", "format": "openai-chat", "baseUrl": server.base_url(), "models": [{ "id": "plain" }, { "id": "gpt-6.2-astra" }]
  }] }).to_string()).unwrap();
  std::fs::write(home.join("secrets.json"), json!({ "acpira.provider.mock": "test" }).to_string()).unwrap();
  let opts = Opts::with_agents(json!({ "acpira": { "name": "Acpira", "command": env!("CARGO_BIN_EXE_acpira"), "args": ["agent", "--home", home] } }), "acpira");
  let m = Mgr::new(root.path(), opts);
  m.init().await;
  let mut ids = vec![];
  for (tier, wire) in [("fast", "priority"), ("ultrafast", "ultrafast")] {
    let opening = m.spawn_handle(json!({ "type": "newSession", "settings": { "config": { "model": "mock/gpt-6.2-astra", "fast": tier } } }));
    until(|| m.active_id().is_some_and(|id| !ids.contains(&id)), 5000).await;
    let id = m.active_id().unwrap();
    server.push(acpira_agent::mock::text("done"));
    m.handle(json!({ "type": "send", "sessionId": id, "text": "hello" })).await;
    opening.await.unwrap();
    until(|| m.active().is_some_and(|a| a["running"] == false && turns_len(Some(a)) == 2), 5000).await;
    let frames: Vec<Value> = m.events.lock().unwrap().iter().filter(|e| e["type"] == "session" && e["session"]["id"] == id).map(|e| e["session"].clone()).collect();
    assert!(frames.iter().any(|f| f["status"] == "starting"));
    for frame in frames { assert_eq!(option_value(&frame, "fast"), tier, "status {}", frame["status"]); }
    assert_eq!(server.requests()[ids.len()].body["service_tier"], wire);
    assert_eq!(m.m.last_settings("acpira").unwrap().config["fast"], tier);
    ids.push(id);
  }
  for (id, tier) in ids.iter().zip(["fast", "ultrafast"]) {
    m.handle(json!({ "type": "selectSession", "id": id })).await;
    assert_eq!(option_value(&m.active().unwrap(), "fast"), tier);
  }
  m.dispose().await;
}

// A new-session screen sends its picks as soon as the session appears, while the agent still starts: they replace the
// remembered values the replay sets, the first prompt runs under them, and they are remembered like any pick
#[tokio::test(flavor = "multi_thread")]
async fn picks_made_while_a_new_session_starts_win_over_the_remembered_ones() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting(json!({ "env": { "FAKE_NEW_DELAY_MS": "400" } })), "fake"));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "low" })).await;
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  let first = m.active_id().unwrap();

  let (mgr, viewer) = (m.m.clone(), m.v.clone());
  let opening = tokio::spawn(async move { mgr.new_session_for(&viewer, None, None, None, None).await.unwrap() });
  until(|| m.active_id().is_some_and(|id| id != first) && m.active().is_some_and(|a| a["status"] == "starting"), 5000).await;
  m.handle(json!({ "type": "setConfig", "configId": "effort", "value": "high" })).await;
  m.handle(json!({ "type": "setMode", "id": "plan" })).await;
  // shown at once, before the agent is up
  let shown = m.active().unwrap();
  let second = shown["id"].as_str().unwrap().to_owned();
  assert_eq!(shown["status"], "starting");
  assert_eq!(option_values(&shown)[1], json!("high"));
  assert_eq!(m.m.sessions().into_iter().find(|s| s.id == second).and_then(|s| s.state), None);
  m.handle(json!({ "type": "send", "text": "inspect-history" })).await;
  // A prompt sent while the session is still starting already counts as working in the list
  assert_eq!(
    m.m.sessions().into_iter().find(|s| s.id == second).and_then(|s| s.state),
    Some(acpira_shared::transcript::SummaryState::Working)
  );
  opening.await.unwrap();
  until(|| m.active().is_some_and(|a| a["running"] == false && turns_len(Some(a.clone())) == 2), 5000).await;

  let markdown = last_turn(&m.active().unwrap())["blocks"].to_string();
  assert!(markdown.contains("\\\"effort\\\":\\\"high\\\"") && markdown.contains("\\\"mode\\\":\\\"plan\\\""), "{markdown}");
  assert_eq!(v(m.m.last_settings("fake")), json!({ "modeId": "plan", "config": { "model": "m1", "effort": "high" } }));
  m.dispose().await;
}
