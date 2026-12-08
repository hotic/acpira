//! Config options, modes, efforts and optimistic picks

use super::*;

// ACP RFD boolean-config-option: the fake only offers its `fast` toggle to clients advertising
// clientCapabilities.session.configOptions.boolean, and the set request must carry a real boolean
#[tokio::test(flavor = "multi_thread")]
async fn a_boolean_config_option_arrives_gated_and_goes_out_as_a_real_boolean() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let log_file = dir.path().join("config.log");
  let h = Harness::new(&fake, json!({ "env": { "FAKE_BOOL": "1", "FAKE_CONFIG_LOG": log_file } }));
  let s = started(&h, "/tmp").await;
  let fast = view(&s)["controls"]["options"].as_array().unwrap().iter().find(|o| o["id"] == "fast").cloned().unwrap();
  expect_match(&fast, json!({ "type": "boolean", "name": "Fast mode", "value": "false" }));
  assert_eq!(fast["options"].as_array().unwrap().iter().map(|o| o["id"].clone()).collect::<Vec<_>>(), [json!("false"), json!("true")]);
  s.set_config("fast".into(), "true".into()).await.unwrap();
  assert_eq!(option_value(&view(&s), "fast"), "true");
  s.set_config("fast".into(), "false".into()).await.unwrap();
  assert_eq!(option_value(&view(&s), "fast"), "false");
  let wire: Vec<Value> = std::fs::read_to_string(&log_file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
  expect_eq(wire, json!([{ "configId": "fast", "type": "boolean", "value": true }, { "configId": "fast", "type": "boolean", "value": false }]));
}

#[tokio::test(flavor = "multi_thread")]
async fn synthesized_modes_backfill_from_the_registry_and_go_through_set_mode() {
  let fake = fake_or_skip!();
  std::fs::create_dir_all("/tmp/acpira-no-modes").unwrap();
  let h = Harness::new(&fake, json!({ "modes": syn_modes() }));
  let s = started(&h, "/tmp/acpira-no-modes").await;
  let vw = view(&s);
  assert_eq!(vw["status"], "ready");
  let ids = |k: &str| vw["controls"][k].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
  assert_eq!(ids("modes"), ["default", "plan", "yolo"]);
  assert_eq!(vw["controls"]["modeId"], "default");
  // configOptions unaffected, still land in controls.options
  assert_eq!(ids("options"), ["model", "effort"]);
  s.set_mode("plan".into()).await.unwrap();
  assert_eq!(view(&s)["controls"]["modeId"], "plan");
  s.set_mode("default".into()).await.unwrap();
  assert_eq!(view(&s)["controls"]["modeId"], "default");
}

fn agent_value(s: &AcpSession, id: &str) -> Option<String> {
  s.agent_controls().options.iter().find(|o| o.id == id).and_then(|o| o.value.clone())
}

fn record_value(s: &AcpSession, id: &str) -> Option<String> {
  s.to_record().controls.options.iter().find(|o| o.id == id).and_then(|o| o.value.clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_optimistic_config_pick_moves_the_view_at_once_while_the_record_waits_for_the_agent() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_CONFIG_DELAY_MS": "150" } }));
  let s = started(&h, "/tmp").await;
  let before = h.changes();
  let p = tokio::spawn({
    let s = s.0.clone();
    async move { s.select_config("effort".into(), "low".into()).await }
  });
  until(|| option_value(&view(&s), "effort") == "low", 1000).await;
  assert!(h.changes() > before);
  assert_eq!(record_value(&s, "effort").as_deref(), Some("high"));
  p.await.unwrap().unwrap();
  assert_eq!(option_value(&view(&s), "effort"), "low");
  assert_eq!(record_value(&s, "effort").as_deref(), Some("low"));
  assert_eq!(agent_value(&s, "effort").as_deref(), Some("low"));
}

#[tokio::test(flavor = "multi_thread")]
async fn rapid_config_picks_collapse_to_the_last_value_without_flicker() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_CONFIG_DELAY_MS": "150" } }));
  let s = started(&h, "/tmp").await;
  assert_eq!(agent_value(&s, "model").as_deref(), Some("m1"));
  // Both clicks land before anything is observed, like two synchronous TS calls
  let (s1, s2) = (s.0.clone(), s.0.clone());
  let p1 = claimed(async move { s1.select_config("model".into(), "m1".into()).await });
  let p2 = claimed(async move { s2.select_config("model".into(), "m2".into()).await });
  let seen = h.sample(&s, |vw| vw.controls.options.iter().find(|o| o.id == "model").and_then(|o| o.value.clone()));
  p1.await.ok();
  p2.await.ok();
  until(|| !seen.lock().unwrap().is_empty(), 5000).await;
  let seen = seen.lock().unwrap().clone();
  assert!(seen.iter().all(|x| x.as_deref() == Some("m2")), "{seen:?}");
  assert_eq!(agent_value(&s, "model").as_deref(), Some("m2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_optimistic_value_reverts_the_view_to_agent_truth() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_CONFIG_DELAY_MS": "150", "FAKE_MODELS": "unavailable" } }));
  let s = started(&h, "/tmp").await;
  let p = tokio::spawn({
    let s = s.0.clone();
    async move { s.select_config("model".into(), "unavailable".into()).await }
  });
  until(|| option_value(&view(&s), "model") == "unavailable", 1000).await;
  assert_eq!(record_value(&s, "model").as_deref(), Some("m1"));
  assert!(p.await.unwrap().is_err());
  assert_eq!(option_value(&view(&s), "model"), "m1");
  assert_eq!(record_value(&s, "model").as_deref(), Some("m1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_optimistic_mode_pick_moves_the_view_at_once_and_agent_truth_follows_the_wire() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_CONFIG_DELAY_MS": "150" } }));
  let s = started(&h, "/tmp").await;
  let p = tokio::spawn({
    let s = s.0.clone();
    async move { s.select_mode("plan".into()).await }
  });
  until(|| view(&s)["controls"]["modeId"] == "plan", 1000).await;
  assert_eq!(s.agent_controls().mode_id.as_deref(), Some("agent"));
  p.await.unwrap().unwrap();
  assert_eq!(view(&s)["controls"]["modeId"], "plan");
  assert_eq!(s.agent_controls().mode_id.as_deref(), Some("plan"));
}

#[tokio::test(flavor = "multi_thread")]
async fn native_effort_survives_a_fusion_sidekick_change_on_the_wire() {
  let fake = fake_or_skip!();
  let first = "Fusion (GPT-6 Astra High Thinking + SWE-2 Medium)";
  let second = "Fusion (GPT-6 Astra High Thinking + SWE-2 High)";
  let h = Harness::new(&fake, json!({ "env": { "FAKE_MODELS": format!("{first},{second}"), "FAKE_MODEL_RESETS_EFFORT": "1" } }));
  let s = started(&h, "/tmp").await;
  s.set_config("model".into(), first.into()).await.unwrap();
  s.set_config("effort".into(), "low".into()).await.unwrap();
  s.set_config("model".into(), second.into()).await.unwrap();
  assert_eq!(option_value(&view(&s), "effort"), "low");
  assert_eq!(option_value(&view(&s), "model"), second);
  // Another round trip proves the restored value belongs to the agent, not only the view
  s.set_config("model".into(), first.into()).await.unwrap();
  assert_eq!(option_value(&view(&s), "effort"), "low");
  s.set_config("model".into(), "m2".into()).await.unwrap();
  assert_eq!(option_value(&view(&s), "effort"), "low");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_switch_keeps_the_chosen_effort_and_never_shows_the_interim_reset() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_MODEL_RESETS_EFFORT": "1", "FAKE_CONFIG_DELAY_MS": "60" } }));
  let s = started(&h, "/tmp").await;
  s.set_config("effort".into(), "low".into()).await.unwrap();
  let seen = h.sample(&s, |vw| vw.controls.options.iter().find(|o| o.id == "effort").and_then(|o| o.value.clone()));
  s.select_config("model".into(), "m2".into()).await.unwrap();
  until(|| !seen.lock().unwrap().is_empty(), 5000).await;
  let seen = seen.lock().unwrap().clone();
  assert!(seen.iter().all(|x| x.is_none() || x.as_deref() == Some("low")), "{seen:?}");
  assert_eq!(agent_value(&s, "model").as_deref(), Some("m2"));
  assert_eq!(agent_value(&s, "effort").as_deref(), Some("low"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_model_uses_its_own_effort_choices_not_the_previous_models() {
  struct Shapes(acpira_shared::model_shapes::ModelShapes);
  impl acpira_host::acp::session::SessionPolicy for Shapes {
    fn model_shapes(&self, _: &str) -> Option<acpira_shared::model_shapes::ModelShapes> {
      Some(self.0.clone())
    }
  }
  let fake = fake_or_skip!();
  let mut h = Harness::new(&fake, json!({ "env": { "FAKE_SPEED": "1", "FAKE_CONFIG_DELAY_MS": "150" } }));
  let initial = started(&h, "/tmp").await;
  initial.select_config("model".into(), "m2".into()).await.unwrap();
  let shape = initial.agent_controls().options.into_iter().filter(|o| o.id != "model").collect();
  h.deps.policy = Arc::new(Shapes([("m2".into(), shape)].into()));
  let s = started(&h, "/tmp").await;
  let pick = claimed({
    let s = s.0.clone();
    async move { s.select_config("model".into(), "m2".into()).await }
  });
  let pending = view(&s);
  assert_eq!(option_value(&pending, "model"), "m2");
  assert_eq!(agent_value(&s, "model").as_deref(), Some("m1"));
  assert_eq!(option_ids(&pending, "effort"), ["high"]);
  assert!(option_ids(&pending, "speed").is_empty());
  pick.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_pending_model_does_not_offer_the_previous_models_parameters() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_SPEED": "1", "FAKE_CONFIG_DELAY_MS": "150" } }));
  let s = started(&h, "/tmp").await;
  let pick = claimed({
    let s = s.0.clone();
    async move { s.select_config("model".into(), "m2".into()).await }
  });
  let pending = view(&s);
  assert_eq!(option_value(&pending, "model"), "m2");
  assert!(option_ids(&pending, "effort").is_empty());
  assert!(option_ids(&pending, "speed").is_empty());
  pick.await.unwrap().unwrap();
  assert_eq!(option_ids(&view(&s), "effort"), ["high"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_effort_picks_are_checked_after_the_model_switch_and_before_sending() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let log = dir.path().join("config.log");
  let h = Harness::new(&fake, json!({ "env": { "FAKE_SPEED": "1", "FAKE_CONFIG_DELAY_MS": "150", "FAKE_CONFIG_LOG": log } }));
  let s = started(&h, "/tmp").await;
  let model = claimed({
    let s = s.0.clone();
    async move { s.select_config("model".into(), "m2".into()).await }
  });
  // A delayed tap from the old menu must not send Low to the model that only offers High.
  let stale = claimed({
    let s = s.0.clone();
    async move { s.select_config("effort".into(), "low".into()).await }
  });
  prompt(&s, "hi").await;
  assert!(view(&s)["turns"].as_array().unwrap().is_empty(), "send waits for the model and effort picks");
  model.await.unwrap().unwrap();
  stale.await.unwrap().unwrap();
  until(|| view(&s)["turns"].as_array().unwrap().len() == 2 && !s.is_running(), 5000).await;
  expect_match(&view(&s)["turns"][0]["settings"], json!({ "config": { "model": "m2", "effort": "high" } }));
  let wire: Vec<Value> = std::fs::read_to_string(&log).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
  assert!(!wire.iter().any(|r| r["configId"] == "effort" && r["value"] == "low"), "{wire:?}");
  // The reverse switch brings Low back: a queued pick must be validated against m1, not m2.
  let model = claimed({
    let s = s.0.clone();
    async move { s.select_config("model".into(), "m1".into()).await }
  });
  let effort = claimed({
    let s = s.0.clone();
    async move { s.select_config("effort".into(), "low".into()).await }
  });
  prompt(&s, "again").await;
  model.await.unwrap().unwrap();
  effort.await.unwrap().unwrap();
  until(|| view(&s)["turns"].as_array().unwrap().len() == 4 && !s.is_running(), 5000).await;
  expect_match(&view(&s)["turns"][2]["settings"], json!({ "config": { "model": "m1", "effort": "low" } }));
}

#[tokio::test(flavor = "multi_thread")]
async fn replaying_remembered_controls_does_not_reset_the_previous_effort_between_model_and_effort() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_MODEL_RESETS_EFFORT": "1" } }));
  let s = started(&h, "/tmp").await;
  s.set_config("effort".into(), "low".into()).await.unwrap();
  s.adopt_controls(serde_json::from_value(json!({ "config": { "model": "m2" } })).unwrap()).await;
  // Nothing remembered for effort: the agent's own value for the new model stands
  assert_eq!(agent_value(&s, "effort").as_deref(), Some("high"));
}

// A draft picks a sidekick and its level before any session exists; the level select only arrives with the sidekick
#[tokio::test(flavor = "multi_thread")]
async fn replaying_remembered_controls_sets_a_control_an_earlier_answer_brought() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_SIDEKICK": "1" } }));
  let s = started(&h, "/tmp").await;
  assert_eq!(agent_value(&s, "sidekick_effort"), None);
  s.adopt_controls(serde_json::from_value(json!({ "config": { "sidekick": "m2", "sidekick_effort": "low" } })).unwrap()).await;
  assert_eq!(agent_value(&s, "sidekick").as_deref(), Some("m2"));
  assert_eq!(agent_value(&s, "sidekick_effort").as_deref(), Some("low"));
}

#[tokio::test(flavor = "multi_thread")]
async fn ignore_modes_drops_protocol_modes_and_a_pushed_mode_update() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "ignoreModes": true }));
  let s = started(&h, "/tmp").await;
  assert_eq!(view(&s)["controls"]["modes"], json!([]));
  expect_absent(&view(&s)["controls"], "modeId");
  prompt(&s, "mode:plan").await;
  expect_absent(&view(&s)["controls"], "modeId");
  assert_eq!(view(&s)["controls"]["modes"], json!([]));
}

// Editing a historical turn rebuilds the peer through session/new, whose modes used to skip ignoreModes (Pi, 2026-09-26)
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_keeps_ignored_modes_hidden_on_the_rebuilt_peer() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "ignoreModes": true }));
  let s = started(&h, "/tmp").await;
  prompt(&s, "earlier-context").await;
  prompt(&s, "original").await;
  let old_peer = s.to_record().acp_session_id;
  let mut edit = history_edit(&s, 2, "inspect-history");
  // A turn recorded while the modes leaked still carries a mode id; with no modes it is moot, not an error
  edit.settings.mode_id = Some("plan".into());
  s.edit_turn(edit).await.unwrap();
  until(|| !s.is_running(), 5000).await;
  assert_ne!(s.to_record().acp_session_id, old_peer);
  let vw = view(&s);
  assert_eq!(vw["controls"]["modes"], json!([]));
  expect_absent(&vw["controls"], "modeId");
  // The fresh peer was never asked to switch modes
  let reply: Value = serde_json::from_str(vw["turns"][3]["blocks"][0]["markdown"].as_str().unwrap()).unwrap();
  expect_absent(&reply, "mode");
}

#[tokio::test(flavor = "multi_thread")]
async fn modes_mirroring_the_reasoning_select_stay_hidden_through_picks_and_edits() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_MIRROR_MODES": "1" } }));
  let s = started(&h, "/tmp").await;
  assert_eq!(view(&s)["controls"]["modes"], json!([]));
  expect_absent(&view(&s)["controls"], "modeId");
  // The adapter echoes the pick as current_mode_update, which must not bring a mode back
  s.set_config("effort".into(), "low".into()).await.unwrap();
  prompt(&s, "earlier-context").await;
  let vw = view(&s);
  assert_eq!(option_value(&vw, "effort"), "low");
  expect_absent(&vw["controls"], "modeId");
  expect_absent(&vw["turns"][0]["settings"], "modeId");
  prompt(&s, "original").await;
  s.edit_turn(history_edit(&s, 2, "inspect-history")).await.unwrap();
  until(|| !s.is_running(), 5000).await;
  let vw = view(&s);
  assert_eq!(vw["controls"]["modes"], json!([]));
  expect_absent(&vw["controls"], "modeId");
}

fn option_ids(view: &Value, id: &str) -> Vec<String> {
  let control = view["controls"]["options"].as_array().unwrap().iter().find(|o| o["id"] == id).cloned().unwrap_or(Value::Null);
  control["options"].as_array().map(|a| a.iter().map(|o| o["id"].as_str().unwrap_or("").to_owned()).collect()).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pi_custom_model_offers_only_the_efforts_pi_and_the_catalogue_both_allow() {
  let fake = fake_or_skip!();
  // pi's own model data: a gateway provider whose models set `reasoning` but no thinkingLevelMap (pi clamps to off…high)
  let pi = tempfile::tempdir().unwrap();
  let models = json!({ "providers": { "asgard": { "baseUrl": "https://gateway.example/v1", "api": "openai-completions", "models": [
    { "id": "gemini-3.8-flash", "reasoning": true }, { "id": "unlisted-9", "reasoning": true }
  ] } } });
  std::fs::write(pi.path().join("models.json"), models.to_string()).unwrap();
  let h = Harness::for_agent(&fake, "pi", json!({ "env": {
    "PI_CODING_AGENT_DIR": pi.path().to_string_lossy(),
    "FAKE_MODELS": "asgard/gemini-3.8-flash,asgard/unlisted-9",
    "FAKE_EFFORTS": "off,minimal,medium,xhigh,max",
  } }));
  let s = started(&h, "/tmp").await;
  // m1 is in neither pi's data nor the catalogue: the adapter's list stands
  assert_eq!(option_ids(&view(&s), "effort"), ["low", "high", "off", "minimal", "medium", "xhigh", "max"]);
  s.set_config("effort".into(), "max".into()).await.unwrap();
  s.select_config("model".into(), "asgard/gemini-3.8-flash".into()).await.unwrap();
  let vw = view(&s);
  let gemini = vw["controls"]["options"].as_array().unwrap().iter().find(|o| o["id"] == "model").unwrap()["options"]
    .as_array()
    .unwrap()
    .iter()
    .find(|o| o["id"] == "asgard/gemini-3.8-flash")
    .cloned()
    .unwrap();
  expect_match(&gemini, json!({ "name": "gemini-3.8-flash", "source": { "id": "asgard", "kind": "custom" } }));
  // Google documents low / medium / high; max was narrowed away and corrected to a value the model offers
  assert_eq!(option_ids(&vw, "effort"), ["low", "high", "medium"]);
  assert_eq!(option_value(&vw, "effort"), "high");
  // Unknown to the catalogue: pi's own levels alone, so xhigh / max (which pi would clamp) are gone
  s.select_config("model".into(), "asgard/unlisted-9".into()).await.unwrap();
  assert_eq!(option_ids(&view(&s), "effort"), ["low", "high", "off", "minimal", "medium"]);
}

fn mode_view(s: &AcpSession) -> (Vec<String>, Value, Value) {
  let vw = view(s);
  let modes = vw["controls"]["modes"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect();
  (modes, vw["controls"]["modeId"].clone(), option_value(&vw, "approval"))
}

fn wire_modes(log: &std::path::Path) -> Vec<String> {
  std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_owned).collect()
}

// Claude's one mode list shows as an approval select plus the resting and plan modes: a level goes out as its mode,
// plan keeps the level for its return, the CLI's own switch moves the select, and full access answers bypass-immune asks
#[tokio::test(flavor = "multi_thread")]
async fn claude_permission_levels_split_off_its_modes() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let log = dir.path().join("modes.log");
  let h = Harness::for_agent(&fake, "claude", json!({ "env": { "FAKE_MIXED_MODES": "claude", "FAKE_MODE_LOG": log.to_string_lossy() } }));
  let s = started(&h, "/tmp").await;
  assert_eq!(mode_view(&s), (vec!["default".into(), "plan".into()], json!("default"), json!("ask")));

  s.set_config("approval".into(), "full".into()).await.unwrap();
  assert_eq!(wire_modes(&log), ["bypassPermissions"]);
  assert_eq!(mode_view(&s).2, json!("full"));
  prompt(&s, "perm-meta").await;
  let blocks = agent_blocks(&view(&s));
  assert!(!blocks.iter().any(|b| b["type"] == "permission"));
  expect_match(blocks.last().unwrap(), json!({ "type": "text", "markdown": "picked yes-proceed" }));

  // Plan runs as itself and keeps the level; picking another level there waits for the way back
  s.set_mode("plan".into()).await.unwrap();
  s.set_config("approval".into(), "auto-edit".into()).await.unwrap();
  assert_eq!(wire_modes(&log), ["bypassPermissions", "plan"]);
  assert_eq!(mode_view(&s), (vec!["default".into(), "plan".into()], json!("plan"), json!("auto-edit")));
  s.set_mode("default".into()).await.unwrap();
  assert_eq!(wire_modes(&log), ["bypassPermissions", "plan", "acceptEdits"]);
  assert_eq!(mode_view(&s).1, json!("default"));

  // The CLI switching itself (leaving plan through its own card) moves the select
  prompt(&s, "mode:auto").await;
  assert_eq!(mode_view(&s), (vec!["default".into(), "plan".into()], json!("default"), json!("auto")));
  // A level remembered as its mode before the split still picks the level
  s.set_mode("bypassPermissions".into()).await.unwrap();
  assert_eq!(mode_view(&s).2, json!("full"));
  assert_eq!(wire_modes(&log).last().map(String::as_str), Some("bypassPermissions"));
}

// Antigravity has no full-access mode over ACP: full access keeps the CLI in `accept-edits` and the host approves the rest
// (`auto` never asks and runs commands in agy's own sandbox, where a repository's `.git` is read-only)
#[tokio::test(flavor = "multi_thread")]
async fn antigravity_full_access_is_host_approval_on_accept_edits() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let log = dir.path().join("modes.log");
  let h = Harness::for_agent(&fake, "antigravity", json!({ "env": { "FAKE_MIXED_MODES": "agy", "FAKE_MODE_LOG": log.to_string_lossy() } }));
  let s = started(&h, "/tmp").await;
  let (modes, _, level) = mode_view(&s);
  assert_eq!((modes, level), (vec!["default".to_owned(), "plan".to_owned()], json!("ask")));
  let p = spawn_prompt(&s, "use tool");
  wait_block(&s, "permission").await;
  s.set_config("approval".into(), "full".into()).await.unwrap();
  p.await.unwrap();
  assert_eq!(wire_modes(&log), ["accept-edits"]);
  assert!(!agent_blocks(&view(&s)).iter().any(|b| b["type"] == "permission"));
  // The CLI echoing `accept-edits` leaves full access in place; plan takes the host's approval away until the way back
  prompt(&s, "mode:accept-edits").await;
  let (_, shown, level) = mode_view(&s);
  assert_eq!((shown, level), (json!("default"), json!("full")));
  s.set_mode("plan".into()).await.unwrap();
  let p = spawn_prompt(&s, "use tool");
  wait_block(&s, "permission").await;
  s.set_mode("default".into()).await.unwrap();
  p.await.unwrap();
  assert_eq!(wire_modes(&log), ["accept-edits", "plan", "accept-edits"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_adopt_keeps_remembered_full_access_over_stale_pre_split_mode_id() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let log = dir.path().join("modes.log");
  let h = Harness::for_agent(&fake, "antigravity", json!({ "env": { "FAKE_MIXED_MODES": "agy", "FAKE_MODE_LOG": log.to_string_lossy() } }));
  let s = started(&h, "/tmp").await;
  // Prefs saved before the access split still carry `modeId: "auto"` beside the post-split `approval: "full"`
  s.adopt_controls(serde_json::from_value(json!({ "modeId": "auto", "config": { "approval": "full" } })).unwrap()).await;
  assert_eq!(mode_view(&s), (vec!["default".into(), "plan".into()], json!("default"), json!("full")));
  assert_eq!(wire_modes(&log), ["accept-edits"]);
  // Host auto-approval stays active on the replayed session
  prompt(&s, "use tool").await;
  assert!(!agent_blocks(&view(&s)).iter().any(|b| b["type"] == "permission"));

  // Legacy prefs with only the pre-split modeId and no `approval` still migrate to that level
  let s2 = started(&h, "/tmp").await;
  s2.adopt_controls(serde_json::from_value(json!({ "modeId": "auto", "config": {} })).unwrap()).await;
  assert_eq!(mode_view(&s2), (vec!["default".into(), "plan".into()], json!("default"), json!("auto")));
}

#[tokio::test(flavor = "multi_thread")]
async fn droid_levels_split_off_with_spec_as_a_working_mode() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let log = dir.path().join("modes.log");
  let h = Harness::for_agent(&fake, "droid", json!({ "env": { "FAKE_MIXED_MODES": "droid", "FAKE_MODE_LOG": log.to_string_lossy() } }));
  let s = started(&h, "/tmp").await;
  assert_eq!(mode_view(&s), (vec!["normal".into(), "spec".into()], json!("normal"), json!("ask")));

  s.set_config("approval".into(), "full".into()).await.unwrap();
  assert_eq!(wire_modes(&log), ["auto-high"]);
  assert_eq!(mode_view(&s).2, json!("full"));
  prompt(&s, "perm-meta").await;
  let blocks = agent_blocks(&view(&s));
  assert!(!blocks.iter().any(|b| b["type"] == "permission"));

  // Spec runs as itself and keeps the approval level; returning to normal applies the picked level
  s.set_mode("spec".into()).await.unwrap();
  s.set_config("approval".into(), "auto-edit".into()).await.unwrap();
  assert_eq!(wire_modes(&log), ["auto-high", "spec"]);
  assert_eq!(mode_view(&s), (vec!["normal".into(), "spec".into()], json!("spec"), json!("auto-edit")));
  s.set_mode("normal".into()).await.unwrap();
  assert_eq!(wire_modes(&log), ["auto-high", "spec", "auto-low"]);
  assert_eq!(mode_view(&s).1, json!("normal"));

  // A mode update from Droid moves the approval select; pre-split prefs still migrate cleanly
  prompt(&s, "mode:auto-medium").await;
  assert_eq!(mode_view(&s), (vec!["normal".into(), "spec".into()], json!("normal"), json!("auto")));
  let s2 = started(&h, "/tmp").await;
  s2.adopt_controls(serde_json::from_value(json!({ "modeId": "auto-high", "config": {} })).unwrap()).await;
  assert_eq!(mode_view(&s2), (vec!["normal".into(), "spec".into()], json!("normal"), json!("full")));
}
