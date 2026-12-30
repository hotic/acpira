//! The agent list, availability, quota, known and probed controls, health and terminal auth

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_list_is_ordered_and_new_sessions_start_on_the_first_enabled_agent() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let mut opts = Opts::with_agents(merged(&[("fake", agent_setting(&fake, "fake", json!({}))), ("fake2", agent_setting(&fake, "fake2", json!({ "name": "Fake 2" })))]), "fake");
  opts.prefs = Arc::new(Mutex::new(AgentPrefs { order: vec!["fake2".into()], disabled: vec![] }));
  let m = Mgr::new(dir.path(), opts.clone());
  m.init().await;
  assert_eq!(m.m.agents()[0].id, "fake2");
  opts.prefs.lock().unwrap().disabled = vec!["fake".into()];
  m.m.emit_agents();
  let pushed = m.events.lock().unwrap().iter().rfind(|e| e["type"] == "agents").cloned().unwrap();
  let disabled: Vec<Value> = pushed["agents"].as_array().unwrap().iter().filter(|a| a["disabled"] == true).map(|a| a["id"].clone()).collect();
  assert_eq!(disabled, [json!("fake")]);
  m.new_session(None).await;
  assert_eq!(m.active().unwrap()["agent"], "fake2");
  // An explicit pick (a disabled agent's own Retry / new session) is still honoured
  m.new_session(Some("fake")).await;
  assert_eq!(m.active().unwrap()["agent"], "fake");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_quota_updates_publish_and_refresh_after_a_turn_without_binding_an_account() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
  let c = calls.clone();
  let local = LocalAccounts::with_http(
    Arc::new(|_| [("KIMI_CODE_API_KEY".to_owned(), "test-code-key".to_owned())].into_iter().collect()),
    Arc::new(move |_url, _headers| {
      c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
      Box::pin(async { Ok(json!({ "usage": { "limit": 100, "used": 25 } })) })
    }),
  );
  let mut opts = Opts::with_agents(fake.setting_as("kimi", json!({ "name": "Kimi Code" })), "kimi");
  opts.local_accounts = Some(local);
  let m = Mgr::new(dir.path(), opts);
  m.init().await;
  m.handle(json!({ "type": "refreshQuota", "agent": "kimi" })).await;
  let kimi = m.m.agents().into_iter().find(|a| a.id == "kimi").unwrap();
  expect_match(&kimi, json!({ "localAccount": { "status": "ready", "quota": { "windows": [{ "remaining": 0.75 }] } } }));
  assert!(m.events.lock().unwrap().iter().any(|e| e["type"] == "agents"));
  assert!(m.m.accounts().is_empty());
  m.new_session(None).await;
  assert!(m.active().unwrap()["accountId"].is_null());
  let before = calls.load(std::sync::atomic::Ordering::SeqCst);
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  // A turn end refreshes the quota (forced, past the cache)
  until(|| calls.load(std::sync::atomic::Ordering::SeqCst) > before, 5000).await;
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn probing_binaries_marks_the_fake_agent_available_and_an_uninstalled_one_not() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  assert!(m.m.agents().iter().find(|a| a.id == "fake").unwrap().available.is_none());
  m.init().await;
  assert_eq!(m.m.agents().iter().find(|a| a.id == "fake").unwrap().available, Some(true));
  m.dispose().await;
  let dir2 = tempfile::tempdir().unwrap();
  let m2 = Mgr::new(dir2.path(), Opts::with_agents(json!({ "ghost": { "name": "Ghost", "command": "/nonexistent/ghost-cli" } }), "ghost"));
  m2.init().await;
  assert_eq!(m2.m.agents().iter().find(|a| a.id == "ghost").unwrap().available, Some(false));
  m2.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sidekick_models_use_the_senders_provider_ids_and_parameters() {
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path().join("lease-home");
  let client = root.join("remote/clients/laptop");
  std::fs::create_dir_all(&client).unwrap();
  for (folder, source) in [(&root, "host-pc"), (&client, "pc")] {
    let file = json!({ "version": 1, "providers": [
      { "id": source, "format": "openai-chat", "baseUrl": "https://example.com", "models": [{ "id": "qwen" }] },
    ] });
    std::fs::write(folder.join("providers.json"), file.to_string()).unwrap();
  }
  let m = Mgr::new(dir.path(), Opts::with_agents(json!({ "acpira": { "command": env!("CARGO_BIN_EXE_acpira") } }), "acpira"));
  for (sender, pick) in [(None, "host-pc/qwen"), (Some("laptop"), "pc/qwen"), (Some("unknown"), "host-pc/qwen")] {
    let sources = m.m.sidekick_sources(sender).await;
    let source = sources.iter().find(|s| s.agent == "acpira").unwrap();
    assert_eq!(source.model.options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), [pick]);
    assert!(source.shapes.as_ref().is_some_and(|s| s.contains_key(pick)));
  }
  m.dispose().await;
}

// A fresh machine without the configured CLI: new sessions take the first installed agent instead of an error card,
// while an explicit pick of the missing one still opens it (its Retry / install path)
#[tokio::test(flavor = "multi_thread")]
async fn a_default_whose_cli_is_missing_gives_way_to_an_installed_agent() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let ghost = json!({ "name": "Ghost", "command": "/nonexistent/ghost-cli" });
  let mut opts = Opts::with_agents(merged(&[("ghost", ghost), ("fake", agent_setting(&fake, "fake", json!({})))]), "ghost");
  // Ahead of whatever built-in CLIs this machine has installed
  opts.prefs = Arc::new(Mutex::new(AgentPrefs { order: vec!["ghost".into(), "fake".into()], disabled: vec![] }));
  let m = Mgr::new(dir.path(), opts);
  m.init().await;
  assert_eq!(m.m.agents().iter().find(|a| a.id == "ghost").unwrap().available, Some(false));
  m.new_session(None).await;
  assert_eq!(m.active().unwrap()["agent"], "fake");
  m.new_session(Some("ghost")).await;
  assert_eq!(m.active().unwrap()["agent"], "ghost");
  m.dispose().await;
}

// A CLI installed while the window is open: the registry's notification re-pushes agents to every viewer, and the poll keeps looking while
// something is missing; the terminal fallback runs the vendor line through the shell in a host terminal
#[tokio::test(flavor = "multi_thread")]
async fn a_cli_appearing_after_init_reaches_the_viewers_and_install_agent_runs_the_vendor_line() {
  let dir = tempfile::tempdir().unwrap();
  let bin = dir.path().join("ghost-cli");
  let store_dir = tempfile::tempdir().unwrap();
  // `never` stays missing so the poll keeps its timer armed regardless of which built-in CLIs this machine has
  let m = Mgr::new(store_dir.path(), Opts::with_agents(json!({
    "ghost": { "name": "Ghost", "command": bin, "install": { "command": "curl -fsSL https://example.com/i.sh | bash" } },
    "never": { "name": "Never", "command": "/nonexistent/never-cli" },
  }), "never"));
  m.init().await;
  let viewer = m.m.attach(None);
  let seen = record_events(&viewer);
  let last = || seen.lock().unwrap().iter().rfind(|e| e["type"] == "agents").map(|e| e["agents"].as_array().unwrap().iter().find(|a| a["id"] == "ghost").unwrap()["available"].clone());
  expect_match(m.m.agents().into_iter().find(|a| a.id == "ghost").unwrap(), json!({ "available": false, "install": { "command": "curl -fsSL https://example.com/i.sh | bash" } }));
  let make = || {
    std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::PermissionsExt::set_mode(&mut std::fs::metadata(&bin).unwrap().permissions(), 0o755);
    #[cfg(unix)]
    std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
  };
  // The settings page's rescan path: a direct lookup finds the new binary and the list is pushed at once
  make();
  assert_eq!(m.m.registry().resolve_binary("ghost").await.as_deref(), Some(bin.to_str().unwrap()));
  assert_eq!(last(), Some(json!(true)));
  // Removed again: the next poll tick (every 10 s) notices, and it keeps polling while missing, so a reinstall shows up on its own
  std::fs::remove_file(&bin).unwrap();
  until(|| last() == Some(json!(false)), 15_000).await;
  make();
  until(|| last() == Some(json!(true)), 15_000).await;
  // The terminal fallback of the settings page (the in-app install is covered below)
  m.handle_on(&viewer, json!({ "type": "installInTerminal", "agent": "ghost" })).await;
  let (shell, flag) = if cfg!(windows) { ("powershell", "-Command") } else { ("bash", "-c") };
  let terminals = m.terminals.lock().unwrap().clone();
  assert_eq!(terminals.iter().map(|(c, a, _)| (c.clone(), a.clone())).collect::<Vec<_>>(), [(shell.to_owned(), vec![flag.to_owned(), "curl -fsSL https://example.com/i.sh | bash".to_owned()])]);
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hidden_options_are_read_from_the_host_and_re_pushed_on_emit_hidden() {
  let dir = tempfile::tempdir().unwrap();
  let mut opts = Opts::with_agents(Value::Null, "fake");
  opts.hidden = serde_json::from_value(json!({ "devin": { "model": ["GLM-5.2"] } })).unwrap();
  let m = Mgr::new(dir.path(), opts);
  assert_eq!(v(m.m.hidden()), json!({ "devin": { "model": ["GLM-5.2"] } }));
  m.m.emit_hidden();
  let events: Vec<Value> = m.events.lock().unwrap().iter().filter(|e| e["type"] == "hidden").map(|e| e["hidden"].clone()).collect();
  assert_eq!(events, [json!({ "devin": { "model": ["GLM-5.2"] } })]);
}

fn control_ids(cs: &[acpira_shared::transcript::ConfigControl]) -> Vec<String> {
  cs.iter().map(|c| c.id.clone()).collect()
}

fn model_ids(cs: &[acpira_shared::transcript::ConfigControl]) -> Vec<String> {
  cs.iter().find(|c| c.id == "model").map(|c| c.options.iter().map(|o| o.id.clone()).collect()).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn known_controls_come_from_the_agents_latest_session_even_after_the_process_is_gone() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  assert!(m.m.known_controls("fake").await.is_empty());
  m.new_session(None).await;
  assert_eq!(control_ids(&m.m.known_controls("fake").await), ["model", "effort"]);
  m.dispose().await;
  let m2 = Mgr::new(dir.path(), Opts::with_agents(Value::Null, "fake"));
  m2.init().await;
  assert_eq!(control_ids(&m2.m.known_controls("fake").await), ["model", "effort"]);
  assert!(m2.m.known_controls("ghost").await.is_empty());
  m2.dispose().await;
}

// The built-in agent's model list follows its settings file on every read, never a list an older session or probe read,
// and a settings save pushes the new list to the viewers (the persona page's model select)
#[tokio::test(flavor = "multi_thread")]
async fn the_builtin_agents_known_controls_follow_its_settings_and_a_save_pushes_them() {
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(Value::Null, "fake"));
  let home = dir.path().join("lease-home");
  std::fs::create_dir_all(&home).unwrap();
  let write = |models: Value| {
    let file = json!({ "version": 1, "providers": [{ "id": "p", "name": "P", "baseUrl": "http://127.0.0.1:9", "models": models }] });
    std::fs::write(home.join("providers.json"), file.to_string()).unwrap();
  };
  let plain = json!({ "id": "a", "thinking": "off" });
  write(json!([plain]));
  assert_eq!(model_ids(&m.m.known_controls("acpira").await), ["p/a"]);
  write(json!([plain, { "id": "b", "efforts": ["low", "high", "max"], "fast": true }]));
  assert_eq!(model_ids(&m.m.known_controls("acpira").await), ["p/a", "p/b"]);
  m.m.builtin_settings_saved();
  let pushed = |e: &Value| {
    e["type"] == "controls" && e["agent"] == "acpira" && e["controls"].as_array().is_some_and(|cs| cs.iter().any(|c| c["id"] == "model" && c["options"].as_array().is_some_and(|o| o.len() == 2)))
  };
  until(|| m.events.lock().unwrap().iter().any(pushed), 5000).await;
  // Neither model has ever run. The persona picker needs b's own scale and an explicit empty shape for a.
  let reply = m.events.lock().unwrap().iter().find(|e| pushed(e)).cloned().unwrap();
  assert_eq!(reply["controls"][0]["value"], "p/a");
  assert_eq!(reply["shapes"]["p/a"], json!([]));
  let params = &reply["shapes"]["p/b"];
  assert_eq!(params[0]["id"], "effort");
  assert_eq!(params[0]["options"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap()).collect::<Vec<_>>(), ["low", "high", "max"]);
  assert_eq!(params[1]["id"], "fast");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn new_chat_replaces_only_a_stale_empty_session_when_the_cli_cannot_resume() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let config = |models: &str| fake.setting(json!({ "env": { "FAKE_NO_RESTORE": "1", "FAKE_MODELS": models } }));
  let m = Mgr::new(dir.path(), Opts::with_agents(config("old"), "fake"));
  m.init().await;
  m.new_session(None).await;
  let original = m.active_id().unwrap();
  for models in ["old", "other,more", "old,new"] {
    m.m.set_registry(Arc::new(AgentRegistry::new(&config(models))));
    m.m.probe_controls("fake").await;
    m.new_session(None).await;
    assert_eq!(m.active_id().unwrap() == original, models != "old,new", "{models}");
  }
  let s = m.m.live_session(&m.active_id().unwrap()).unwrap();
  assert_eq!(model_ids(&s.agent_controls().options), ["m1", "m2", "old", "new"]);
  m.dispose().await;
}

// The refresh button: a throwaway spawn runs initialize + session/new so a CLI config change (FAKE_MODELS here) shows up without a
// real session; knownControls prefers the probed list until the next real session reads its own
#[tokio::test(flavor = "multi_thread")]
async fn probe_controls_reads_the_current_config_options_and_is_preferred_until_the_next_session() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  assert_eq!(model_ids(&m.m.known_controls("fake").await), ["m1", "m2"]);
  // The CLI's configuration changes (the TS suite set FAKE_MODELS in the environment every spawn inherits)
  m.m.set_registry(Arc::new(AgentRegistry::new(&fake.setting(json!({ "env": { "FAKE_MODELS": "m3" } })))));
  let probed = m.m.probe_controls("fake").await;
  assert_eq!(model_ids(&probed), ["m1", "m2", "m3"]);
  assert_eq!(model_ids(&m.m.known_controls("fake").await), ["m1", "m2", "m3"]);
  expect_match(m.m.runtime_info("fake").unwrap(), json!({ "name": "fake" }));
  // Fill the current session so newSession cannot reuse it (keepEmpty), then a real session reads m3 itself and retires the probe
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  m.new_session(None).await;
  let options = m.active().unwrap()["controls"]["options"].clone();
  let models: Vec<Value> = options.as_array().unwrap().iter().find(|c| c["id"] == "model").unwrap()["options"].as_array().unwrap().iter().map(|o| o["id"].clone()).collect();
  assert_eq!(models, [json!("m1"), json!("m2"), json!("m3")]);
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_draft_offers_the_same_approval_as_the_open_session() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let id = "antigravity";
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting_as(id, json!({ "env": { "FAKE_MIXED_MODES": "agy" } })), id));
  m.init().await;
  m.m.probe_controls(id).await;
  let draft = m.m.known_controls(id).await.into_iter().find(|c| c.id == "approval");
  m.new_session(Some(id)).await;
  let live = m.active().unwrap()["controls"]["options"].as_array().unwrap().iter().find(|c| c["id"] == "approval").cloned().unwrap();
  m.dispose().await;
  assert_eq!(live["value"], "ask");
  assert!(live["options"].as_array().unwrap().iter().any(|o| o["id"] == "full"));
  assert_eq!(v(draft), live, "a fresh probe must expose the live approval choices before the first prompt");
}

// A pinned older session sits first in the list index, and an unprompted new session is dropped when switching away:
// neither may cause known_controls to revert to the pinned session's stale model catalog
#[tokio::test(flavor = "multi_thread")]
async fn pinned_old_session_never_masks_newer_controls_even_after_dropping_empty_session() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  let old = m.active_id().unwrap();
  m.handle(json!({ "type": "pinSession", "id": old, "pinned": true })).await;
  until(|| m.sessions().first().is_some_and(|s| s["id"] == old && s["pinned"] == true), 3000).await;
  assert_eq!(model_ids(&m.m.known_controls("fake").await), ["m1", "m2"]);

  // The CLI's catalog changes and a brand-new session starts without running the manual probe button
  m.m.set_registry(Arc::new(AgentRegistry::new(&fake.setting(json!({ "env": { "FAKE_MODELS": "m3" } })))));
  m.new_session(None).await;
  assert_eq!(model_ids(&m.m.known_controls("fake").await), ["m1", "m2", "m3"]);

  // Leaving the empty session for another agent drops it, leaving only the pinned old record in index;
  // the freshly-observed catalog must still survive in memory
  m.new_session(Some("acpira")).await;
  assert_eq!(model_ids(&m.m.known_controls("fake").await), ["m1", "m2", "m3"]);

  // A prompted newer unpinned session also beats the pinned older one after a cold engine restart
  m.new_session(Some("fake")).await;
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  m.dispose().await;

  let m2 = Mgr::new(dir.path(), Opts::with_agents(Value::Null, "fake"));
  m2.init().await;
  assert_eq!(m2.sessions()[0]["id"], old, "pinned session stays first in the list");
  assert_eq!(model_ids(&m2.m.known_controls("fake").await), ["m1", "m2", "m3"]);
  m2.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn probe_controls_answers_empty_for_an_agent_without_a_binary() {
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(json!({ "ghost": { "name": "Ghost", "command": "/nonexistent/ghost-cli" } }), "ghost"));
  m.init().await;
  assert!(m.m.probe_controls("ghost").await.is_empty());
  m.dispose().await;
}

// The agent page's status line: each launch stage records its own outcome — probe (spawn / handshake / session/new auth)
// and real sessions (ready / auth_required). Newest wins, a failed probe keeps the last known controls
#[tokio::test(flavor = "multi_thread")]
async fn health_is_ready_after_a_probe_and_a_real_session_overwrites_it() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.m.probe_controls("fake").await;
  expect_match(m.m.agent_health("fake").unwrap(), json!({ "stage": "ready", "source": "probe" }));
  m.new_session(None).await;
  until(|| m.active().is_some_and(|a| a["status"] == "ready"), 5000).await;
  until(|| m.m.agent_health("fake").is_some_and(|h| v(&h)["source"] == "session"), 2000).await;
  expect_match(m.m.agent_health("fake").unwrap(), json!({ "stage": "ready", "source": "session" }));
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn health_distinguishes_auth_required_from_a_failed_handshake() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let auth_dir = dir.path().join("needs-auth");
  std::fs::create_dir_all(&auth_dir).unwrap();
  let opts = Opts::fake(&fake).cwd(auth_dir.to_str().unwrap());
  let m = Mgr::new(&dir.path().join("sessions"), opts.clone());
  m.init().await;
  m.m.probe_controls("fake").await;
  expect_match(m.m.agent_health("fake").unwrap(), json!({ "stage": "auth_required", "source": "probe" }));
  m.m.set_registry(Arc::new(AgentRegistry::new(&fake.setting(json!({ "env": { "FAKE_INIT_FAIL": "1" } })))));
  *opts.cwd.lock().unwrap() = dir.path().to_string_lossy().into_owned();
  m.m.probe_controls("fake").await;
  expect_match(m.m.agent_health("fake").unwrap(), json!({ "stage": "handshake_failed", "source": "probe" }));
  m.dispose().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_binary_that_cannot_exec_is_spawn_failed_and_a_failed_probe_keeps_the_last_controls() {
  use acpira_host::acp::probe::probe_controls::probe_agent_controls;
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  // A path that resolves (execute bit, regular file) but cannot exec — no interpreter behind the shebang
  let bad = dir.path().join("bad-cli");
  std::fs::write(&bad, "#!/nonexistent/definitely-missing-interp\n").unwrap();
  std::fs::set_permissions(&bad, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
  let agents = merged(&[("fake", agent_setting(&fake, "fake", json!({}))), ("broken", json!({ "name": "Broken", "command": bad }))]);
  let m = Mgr::new(&dir.path().join("sessions"), Opts::with_agents(agents, "fake").cwd(dir.path().to_str().unwrap()));
  m.init().await;
  let before = m.m.probe_controls("fake").await;
  assert!(!before.is_empty());
  // Directly against the probe and through the manager both land on spawn_failed
  let def = m.m.registry().get("broken").unwrap().clone();
  let Err(failure) = probe_agent_controls(&def, bad.to_str().unwrap(), dir.path().to_str().unwrap(), None, None, Arc::new(|_: &str| {}), None).await else {
    panic!("a binary without its interpreter cannot exec");
  };
  assert_eq!(v(failure.stage), json!("spawn_failed"));
  m.m.probe_controls("broken").await;
  expect_match(m.m.agent_health("broken").unwrap(), json!({ "stage": "spawn_failed", "source": "probe" }));
  // A failed probe falls back to the last known controls instead of emptying the list
  let agents = merged(&[("fake", agent_setting(&fake, "fake", json!({ "env": { "FAKE_INIT_FAIL": "1" } }))), ("broken", json!({ "name": "Broken", "command": bad }))]);
  m.m.set_registry(Arc::new(AgentRegistry::new(&agents)));
  m.m.probe_controls("fake").await;
  expect_match(m.m.agent_health("fake").unwrap(), json!({ "stage": "handshake_failed", "source": "probe" }));
  assert_eq!(v(m.m.known_controls("fake").await), v(before));
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_auth_method_runs_the_agent_binary_in_a_terminal_and_never_reaches_authenticate() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let auth_log = dir.path().join("auth.log");
  let agents = fake.setting(json!({ "env": { "FAKE_TERMINAL_AUTH": auth_log, "FAKE_FLAG": "agent", "FAKE_OTHER": "agent" } }));
  let m = Mgr::new(&dir.path().join("sessions"), Opts::with_agents(agents, "fake").cwd(dir.path().to_str().unwrap()));
  m.init().await;
  m.new_session(None).await;
  until(|| m.active().is_some_and(|a| a["status"] == "auth_required"), 5000).await;
  // The terminal method only exists because the host advertised auth.terminal at initialize
  let methods = m.active().unwrap()["authMethods"].clone();
  let term = methods.as_array().unwrap().iter().find(|x| x["id"] == "term-login").cloned().expect("terminal method");
  expect_match(&term, json!({ "terminal": { "args": ["--login"], "env": { "FAKE_LOGIN": "1", "FAKE_FLAG": "method" } } }));
  m.handle(json!({ "type": "login", "methodId": "term-login" })).await;
  // The resolved binary + the agent's own args + the method's args; env is the agent's launch env with the method's on top
  let node = m.m.registry().resolve_binary("fake").await.unwrap();
  let terminals = m.terminals.lock().unwrap().clone();
  assert_eq!(terminals.len(), 1);
  let (command, args, env) = &terminals[0];
  assert_eq!(command, &node);
  assert_eq!(args, &[fake.args(), vec!["--login".to_owned()]].concat());
  let env: BTreeMap<String, Option<String>> = env.clone().unwrap();
  let want: BTreeMap<String, Option<String>> = [("FAKE_TERMINAL_AUTH", auth_log.to_string_lossy().as_ref()), ("FAKE_OTHER", "agent"), ("FAKE_FLAG", "method"), ("FAKE_LOGIN", "1")]
    .into_iter().map(|(k, x)| (k.to_owned(), Some(x.to_owned()))).collect();
  assert_eq!(env, want);
  // authenticate never went to the agent for the terminal method
  tokio::time::sleep(std::time::Duration::from_millis(150)).await;
  assert!(!auth_log.exists());
  expect_match(m.m.agent_health("fake").unwrap(), json!({ "stage": "auth_required", "source": "session" }));
  m.dispose().await;
}

// The settings page's Install button: the line runs in the background on the engine's machine, every viewer sees its log and
// outcome as `agentInstalls`, the new executable is looked for at once and a toast says it is there. A failing line ends as
// `failed` with its exit code and log; a second click while one runs starts nothing
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn install_agent_runs_the_line_in_the_background_and_reports_its_log_and_outcome() {
  let dir = tempfile::tempdir().unwrap();
  let bin = dir.path().join("made-cli");
  let store_dir = tempfile::tempdir().unwrap();
  let line = format!("echo fetching; sleep 0.3; printf '#!/bin/sh\\nexit 0\\n' > '{0}'; chmod +x '{0}'; echo installed", bin.display());
  let m = Mgr::new(store_dir.path(), Opts::with_agents(json!({
    "made": { "name": "Made", "command": bin, "install": { "command": line } },
    "broken": { "name": "Broken", "command": "/nonexistent/broken-cli", "install": { "command": "echo about to fail >&2; exit 7" } },
  }), "made"));
  m.init().await;
  let viewer = m.m.attach(None);
  let seen = record_events(&viewer);
  let install_of = |agent: &str| {
    seen.lock().unwrap().iter().rfind(|e| e["type"] == "agentInstalls").and_then(|e| e["installs"].as_array().unwrap().iter().find(|i| i["agent"] == agent).cloned())
  };
  m.handle_on(&viewer, json!({ "type": "installAgent", "agent": "made" })).await;
  until(|| install_of("made").is_some_and(|i| i["status"] == "running"), 5_000).await;
  m.handle_on(&viewer, json!({ "type": "installAgent", "agent": "made" })).await;
  until(|| install_of("made").is_some_and(|i| i["status"] == "success"), 15_000).await;
  let done = install_of("made").unwrap();
  let log: Vec<String> = serde_json::from_value(done["log"].clone()).unwrap();
  assert!(log.iter().any(|l| l == "fetching") && log.iter().any(|l| l == "installed"), "{log:?}");
  assert_eq!(log.iter().filter(|l| l.starts_with("$ ")).count(), 1, "one run only: {log:?}");
  until(|| m.m.agents().iter().any(|a| a.id == "made" && a.available == Some(true)), 5_000).await;
  until(|| m.toasts().iter().any(|text| text.contains("Made")), 5_000).await;

  m.handle_on(&viewer, json!({ "type": "installAgent", "agent": "broken" })).await;
  until(|| install_of("broken").is_some_and(|i| i["status"] == "failed"), 15_000).await;
  let failed = install_of("broken").unwrap();
  assert!(failed["error"].as_str().unwrap().contains('7'), "{failed}");
  assert!(failed["log"].as_array().unwrap().iter().any(|l| l == "about to fail"), "{failed}");
  // Both runs stay listed for the next page that opens
  assert_eq!(m.m.agent_installs().len(), 2);
  m.dispose().await;
}

// Cancel ends the install and its children; the run is reported as cancelled
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn cancel_install_stops_a_running_install() {
  let store_dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(store_dir.path(), Opts::with_agents(json!({
    "slow": { "name": "Slow", "command": "/nonexistent/slow-cli", "install": { "command": "echo started; sleep 60" } },
  }), "slow"));
  m.init().await;
  let viewer = m.m.attach(None);
  let seen = record_events(&viewer);
  let status = || seen.lock().unwrap().iter().rfind(|e| e["type"] == "agentInstalls").map(|e| e["installs"][0]["status"].clone());
  m.handle_on(&viewer, json!({ "type": "installAgent", "agent": "slow" })).await;
  until(|| m.m.agent_installs().first().is_some_and(|i| i.log.iter().any(|l| l == "started")), 5_000).await;
  let started = std::time::Instant::now();
  m.handle_on(&viewer, json!({ "type": "cancelInstall", "agent": "slow" })).await;
  until(|| status() == Some(json!("cancelled")), 10_000).await;
  assert!(started.elapsed() < std::time::Duration::from_secs(10));
  m.dispose().await;
}
