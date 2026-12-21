//! Historical edits: rebuilt peers, settings, retained attachments and stale requests

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_empty_cancelled_turn_resends_natively_even_with_multi_megabyte_history() {
  let fake = fake_or_skip!();
  let (h, _native) = native_harness(&fake, json!({}));
  let (s, _) = with_ui_history(&h, "old output ".repeat(400_000)).await;
  prompt(&s, "cancel-empty-once").await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "cancelled", "blocks": [] }));
  let peer = s.to_record().acp_session_id;
  s.edit_turn(history_edit(&s, 2, "cancel-empty-once")).await.unwrap();
  until(|| !s.is_running(), 5000).await;
  assert_eq!(s.to_record().acp_session_id, peer);
  expect_absent(&view(&s)["turns"][2], "edited");
  expect_match(last_turn(&view(&s)), json!({ "stop": "end_turn" }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_historical_edit_continues_in_the_native_session_and_replaces_the_edited_turn() {
  let fake = fake_or_skip!();
  let (h, _native) = native_harness(&fake, json!({}));
  let (s, _) = with_ui_history(&h, "archived output ".repeat(300_000)).await;
  prompt(&s, "original").await;
  let before = view(&s)["turns"].clone();
  let peer = s.to_record().acp_session_id;
  s.edit_turn(history_edit(&s, 2, "inspect-history")).await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 4 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  assert_eq!(s.to_record().acp_session_id, peer);
  let vw = view(&s);
  let turns = vw["turns"].as_array().unwrap();
  // The original and its reply are replaced on screen, as with a rebuilt edit; the peer is told they are superseded
  assert_eq!(json!(turns[..2]), json!(before.as_array().unwrap()[..2]));
  expect_match(&turns[2], json!({ "text": "inspect-history", "edited": true }));
  let p = wire_prompt(&turns[3])["prompt"].clone();
  assert_eq!(p.as_array().unwrap().len(), 2);
  expect_superseded_note(&p[0], "original");
  expect_eq(&p[1], json!({ "type": "text", "text": "inspect-history" }));
  prompt(&s, "ordinary follow-up").await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "end_turn" }));
  assert_eq!(s.to_record().acp_session_id, peer);
}

#[tokio::test(flavor = "multi_thread")]
async fn resending_an_unchanged_message_after_empty_failures_keeps_native_compacted_context() {
  let fake = fake_or_skip!();
  for attempts in [1, 2] {
    let (h, _native) = native_harness(&fake, json!({}));
    // The UI retains old tool output even after native compaction. It must never be injected into an unchanged failed-message retry
    let (s, earlier) = with_ui_history(&h, "archived output ".repeat(250_000)).await;
    let text = if attempts == 2 { "fail-twice" } else { "please fail" };
    for _ in 0..attempts {
      prompt(&s, text).await;
    }
    expect_match(last_turn(&view(&s)), json!({ "stop": "error", "blocks": [] }));
    let native = s.to_record().acp_session_id;
    s.edit_turn(history_edit(&s, 2, text)).await.unwrap();
    until(|| !s.is_running(), 5000).await;
    assert_eq!(s.to_record().acp_session_id, native, "attempts={attempts}");
    let vw = view(&s);
    assert_eq!(turns_in(&vw), 4);
    assert_eq!(vw["turns"][1], earlier);
    expect_absent(&vw["turns"][2], "edited");
    expect_match(&vw["turns"][3], json!({ "stop": "end_turn" }));
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_starts_a_fresh_peer_with_only_earlier_context_and_applies_mode_and_effort_first() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let closed = dir.path().join("closed");
  let h = Harness::new(&fake, json!({ "env": { "FAKE_CLOSE_LOG": closed } }));
  let s = started(&h, "/tmp").await;
  prompt(&s, "earlier-context").await;
  prompt(&s, "replaced-original").await;
  prompt(&s, "discarded-future").await;
  let old_peer = s.to_record().acp_session_id;
  let mut edit = history_edit(&s, 2, "inspect-history");
  edit.settings.mode_id = Some("plan".into());
  edit.settings.config.insert("effort".into(), "low".into());
  edit.settings.config.insert("model".into(), "m2".into());
  s.edit_turn(edit).await.unwrap();
  until(|| !s.is_running(), 5000).await;
  assert_ne!(s.to_record().acp_session_id, old_peer);
  assert_eq!(std::fs::read_to_string(closed).unwrap().lines().collect::<Vec<_>>(), [old_peer.unwrap()]);
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 4);
  expect_match(&vw["turns"][0], json!({ "text": "earlier-context", "settings": { "config": { "effort": "high" } } }));
  expect_match(&vw["turns"][2], json!({ "text": "inspect-history", "settings": { "modeId": "plan", "config": { "effort": "low", "model": "m2" } } }));
  let reply = vw["turns"][3].to_string();
  assert!(reply.contains("earlier-context") && !reply.contains("replaced-original") && !reply.contains("discarded-future"), "{reply}");
  assert!(reply.contains("low") && reply.contains("m2") && reply.contains("plan"));
}

// The editor's picker switches models locally, so its settings still carry the previous model's Fast and effort
// (Devin: GPT-6 Luna Fast → SWE-2, which has no `speed` control and no low effort); the edit must still send
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_lets_the_agent_settle_dependent_controls_the_new_model_no_longer_offers() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_SPEED": "1" } }));
  let s = started(&h, "/tmp").await;
  s.set_config("speed".into(), "fast".into()).await.unwrap();
  s.set_config("effort".into(), "low".into()).await.unwrap();
  prompt(&s, "earlier-context").await;
  prompt(&s, "original").await;
  let mut edit = history_edit(&s, 2, "inspect-history");
  expect_match(&edit.settings.config, json!({ "model": "m1", "speed": "fast", "effort": "low" }));
  edit.settings.config.insert("model".into(), "m2".into());
  s.edit_turn(edit).await.unwrap();
  until(|| !s.is_running(), 5000).await;
  let vw = view(&s);
  assert_eq!(option_value(&vw, "model"), "m2");
  assert!(vw["controls"]["options"].as_array().unwrap().iter().all(|o| o["id"] != "speed"));
  assert_eq!(option_value(&vw, "effort"), "high");
  expect_match(&vw["turns"][2], json!({ "text": "inspect-history", "edited": true, "settings": { "config": { "model": "m2", "effort": "high" } } }));
  assert!(vw["turns"][3].to_string().contains("m2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_still_refuses_a_model_the_agent_no_longer_offers() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "earlier-context").await;
  prompt(&s, "original").await;
  let mut edit = history_edit(&s, 2, "inspect-history");
  edit.settings.config.insert("model".into(), "gone".into());
  let err = s.edit_turn(edit).await.expect_err("refused");
  assert!(err.to_string().contains("model"), "{err}");
  assert_eq!(turn_count(&s), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_ignores_the_rebuilt_peers_title_so_a_renamed_session_keeps_its_title() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "earlier-context").await;
  prompt(&s, "original").await;
  s.rename("Kept title");
  let old_peer = s.to_record().acp_session_id;
  s.edit_turn(history_edit(&s, 2, "inspect-history")).await.unwrap();
  until(|| !s.is_running(), 5000).await;
  // The edit rebuilt the context through session/new (fresh peer), and its 'Fake title' update was ignored
  assert_ne!(s.to_record().acp_session_id, old_peer);
  assert_eq!(view(&s)["title"], "Kept title");
}

#[tokio::test(flavor = "multi_thread")]
async fn retrying_a_failed_edited_prompt_rebuilds_context_with_current_composer_settings() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "earlier-context").await;
  prompt(&s, "original").await;
  s.edit_turn(history_edit(&s, 2, "please fail")).await.unwrap();
  until(|| !s.is_running() && last_turn(&view(&s))["role"] == "agent" && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  expect_match(&view(&s)["turns"][3], json!({ "stop": "error" }));
  expect_match(&view(&s)["turns"][2], json!({ "settings": { "modeId": "agent", "config": { "model": "m1", "effort": "high" } } }));
  let failed_peer = s.to_record().acp_session_id;
  // Retry follows the composer, not the snapshot saved when the edited prompt failed.
  s.select_config("model".into(), "m2".into()).await.unwrap();
  s.select_config("effort".into(), "low".into()).await.unwrap();
  s.set_mode("plan".into()).await.unwrap();
  s.retry_turn().await.unwrap();
  until(|| !s.is_running() && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  assert_ne!(s.to_record().acp_session_id, failed_peer);
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 4);
  expect_match(&vw["turns"][0], json!({ "text": "earlier-context" }));
  expect_match(&vw["turns"][2], json!({ "text": "please fail", "edited": true,
    "settings": { "modeId": "plan", "config": { "model": "m2", "effort": "low" } } }));
  assert_eq!(option_value(&vw, "model"), "m2");
  assert_eq!(option_value(&vw, "effort"), "low");
  assert_eq!(vw["controls"]["modeId"], "plan");
  prompt(&s, "inspect-history").await;
  expect_match(wire_prompt(&last_turn(&view(&s))), json!({ "mode": "plan", "config": { "model": "m2", "effort": "low" } }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_keeps_retained_image_bytes_removes_selected_attachments_and_adds_new_ones() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  s.prompt("original".into(), drafts(json!([
    { "kind": "image", "name": "old.png", "mimeType": "image/png", "data": "aGVsbG8=" },
    { "kind": "text", "name": "remove.txt", "text": "removed attachment content" },
  ])), false, None, None).await;
  let mut edit = history_edit(&s, 0, "inspect-history");
  edit.retained_attachments = vec![0];
  edit.attachments = drafts(json!([{ "kind": "text", "name": "new.txt", "text": "new attachment content" }]));
  s.edit_turn(edit).await.unwrap();
  until(|| !s.is_running() && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 2);
  expect_match(&vw["turns"][0], json!({ "attachments": [{ "kind": "image", "name": "old.png" }, { "kind": "text", "name": "new.txt" }] }));
  let reply = vw["turns"][1].to_string();
  assert!(reply.contains("aGVsbG8=") && reply.contains("new attachment content") && !reply.contains("removed attachment content"), "{reply}");
}

#[tokio::test(flavor = "multi_thread")]
async fn under_strict_prompt_capabilities_a_kept_text_attachment_resends_as_text_in_the_rebuilt_history() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_CAPS": "strict" } }));
  let s = started(&h, "/tmp").await;
  s.prompt("earlier-context".into(), drafts(json!([{ "kind": "text", "name": "keep.txt", "text": "kept payload" }])), false, None, None).await;
  prompt(&s, "original").await;
  // Editing turn 2 rebuilds the context through historyContext: turn 0's kept attachment must be re-encoded with the strict caps
  s.edit_turn(history_edit(&s, 2, "inspect-history")).await.unwrap();
  until(|| !s.is_running() && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  let wire = wire_prompt(&last_turn(&view(&s)));
  assert!(wire["prompt"].as_array().unwrap().iter().all(|b| b["type"] == "text"));
  assert!(wire["prompt"].to_string().contains("[Attachment: keep.txt]"));
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_edits_or_unavailable_settings_preserve_the_transcript_and_peer() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_MODELS": "unavailable" } }));
  let s = started(&h, "/tmp").await;
  prompt(&s, "original").await;
  let before = view(&s)["turns"].clone();
  let peer = s.to_record().acp_session_id;
  let mut stale = history_edit(&s, 0, "inspect-history");
  stale.turn_count += 2;
  assert!(s.edit_turn(stale).await.is_err());
  let mut invalid = history_edit(&s, 0, "inspect-history");
  invalid.settings.config.insert("model".into(), "unavailable".into());
  assert!(s.edit_turn(invalid).await.is_err());
  assert_eq!(view(&s)["turns"], before);
  assert_eq!(s.to_record().acp_session_id, peer);
  assert_eq!(option_value(&view(&s), "model"), "m1");
  assert!(!s.is_running());
}

/// The editor picks from the live session's list, while the native session taking the edit can spell that model with
/// another id (Claude: `fable` on a resumed session, `fable[1m]` on a fresh one)
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_finds_its_model_under_the_id_the_peer_spells_it_with() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_MODELS": "big[1m]" } }));
  let s = started(&h, "/tmp").await;
  prompt(&s, "original").await;
  let mut edit = history_edit(&s, 0, "inspect-history");
  edit.settings.config.insert("model".into(), "big".into());
  s.edit_turn(edit).await.unwrap();
  until(|| !s.is_running() && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  assert_eq!(option_value(&view(&s), "model"), "big[1m]");
}

fn remove_blobs(h: &Harness, sid: &str) {
  for e in std::fs::read_dir(h.dir.path().join("sessions").join(sid)).unwrap() {
    std::fs::remove_file(e.unwrap().path()).unwrap();
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_retained_blob_does_not_replace_history() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  s.prompt("original".into(), drafts(json!([{ "kind": "text", "name": "lost.txt", "text": "payload" }])), false, None, None).await;
  let before = view(&s)["turns"].clone();
  let peer = s.to_record().acp_session_id;
  remove_blobs(&h, &s.id);
  assert!(s.edit_turn(history_edit(&s, 0, "inspect-history")).await.is_err());
  assert_eq!(view(&s)["turns"], before);
  assert_eq!(s.to_record().acp_session_id, peer);
  assert!(!s.is_running());
}

/// A retained attachment whose blob is a FIFO: reading it blocks until released (the TS readBlob gate). It has its own name, so
/// the edit re-staging the same bytes under their content hash never opens the FIFO for writing
#[cfg(unix)]
struct BlobGate {
  path: std::path::PathBuf,
}

#[cfg(unix)]
impl BlobGate {
  const NAME: &'static str = "gate-blob.txt";

  fn create(h: &Harness, sid: &str) -> BlobGate {
    let path = h.dir.path().join("sessions").join(sid).join(Self::NAME);
    let c = std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap();
    // SAFETY: `c` is a NUL-terminated path that outlives the call
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    BlobGate { path }
  }
  fn release(&self) {
    let path = self.path.clone();
    std::thread::spawn(move || std::fs::write(path, b"payload"));
  }
}

#[cfg(unix)]
async fn rejects_double_submission_then_cancels(intent: Option<&str>) {
  let fake = fake_or_skip!();
  let (h, _native) = native_harness(&fake, json!({}));
  let first = started(&h, "/tmp").await;
  first.prompt("original".into(), drafts(json!([{ "kind": "text", "name": "wait.txt", "text": "payload" }])), false, None, None).await;
  let mut record = first.to_record();
  first.dispose();
  if let Some(Turn::User(u)) = record.turns.get_mut(0) {
    let mut a = v(&u.attachments.as_ref().unwrap()[0]);
    a["blob"] = json!(BlobGate::NAME);
    u.attachments = Some(vec![serde_json::from_value(a).unwrap()]);
  }
  let gate = BlobGate::create(&h, &record.id);
  let s = reopened(&h, record).await;
  let before = view(&s)["turns"].clone();
  let peer = s.to_record().acp_session_id;
  let mut edit = history_edit(&s, 0, "inspect-history");
  edit.intent = intent.map(|i| serde_json::from_value(json!(i)).unwrap());
  let pending = claimed({
    let (s, edit) = (s.0.clone(), edit.clone());
    async move { s.edit_turn(edit).await }
  });
  assert!(s.edit_turn(edit).await.is_err());
  // The cancel is requested while the blob read is still blocked; it completes once staging lets go
  let cancel = claimed({
    let s = s.0.clone();
    async move { s.cancel().await }
  });
  gate.release();
  cancel.await.unwrap();
  assert!(pending.await.unwrap().is_err());
  assert_eq!(view(&s)["turns"], before);
  assert_eq!(s.to_record().acp_session_id, peer);
  assert!(!s.is_running());
  if intent.is_some() {
    prompt(&s, "ordinary follow-up").await;
    expect_match(last_turn(&view(&s)), json!({ "stop": "end_turn" }));
  }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_double_submission_is_rejected_and_a_cancel_lands_before_history_is_replaced() {
  rejects_double_submission_then_cancels(None).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_continue_cancelled_while_attachments_stage_still_accepts_a_normal_prompt() {
  rejects_double_submission_then_cancels(Some("continue")).await;
}

// The fresh peer of a rebuilt edit numbers its tool calls from the start again (the built-in agent's `call-N`; the fake
// always sends `tc1` / `tc2`): the calls land on the new turn and the earlier turn keeps its own rows untouched
#[tokio::test(flavor = "multi_thread")]
async fn a_rebuilt_peer_reusing_tool_call_ids_keeps_them_on_the_new_turn() {
  let fake = fake_or_skip!();
  std::fs::create_dir_all("/tmp/acpira-no-modes").unwrap();
  // Plain-text history, so the edited prompt reaches the fake's tool script rather than its resource echo
  let h = Harness::new(&fake, json!({ "modes": syn_modes(), "env": { "FAKE_PROMPT_CAPS": "strict" } }));
  let s = started(&h, "/tmp/acpira-no-modes").await;
  s.set_mode("yolo".into()).await.unwrap();
  prompt(&s, "use tool").await;
  prompt(&s, "original").await;
  let before = view(&s)["turns"][1]["blocks"].clone();
  let old_peer = s.to_record().acp_session_id;
  s.edit_turn(history_edit(&s, 2, "use tool again")).await.unwrap();
  until(|| !s.is_running() && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  assert_ne!(s.to_record().acp_session_id, old_peer);
  let vw = view(&s);
  expect_eq(&vw["turns"][1]["blocks"], before);
  let last = last_turn(&vw);
  let ids: Vec<_> = last["blocks"].as_array().unwrap().iter().filter(|b| b["type"] == "tool_call").map(|b| b["id"].clone()).collect();
  assert_eq!(ids, [json!("tc1"), json!("tc2")]);
  expect_match(last["blocks"].as_array().unwrap().iter().find(|b| b["id"] == "tc1").unwrap(), json!({ "status": "completed" }));
}

// An edit sent while the agent still answers stops that turn and replaces it; a prompt queued behind it waits for the
// edited turn instead of taking the freed slot first
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_during_a_running_turn_stops_it_and_keeps_the_queue_behind_the_edit() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "earlier-context").await;
  let running = spawn_prompt(&s, "slow");
  until(|| view(&s)["running"] == true && turn_count(&s) == 4, 5000).await;
  prompt(&s, "queued-later").await;
  s.edit_turn(history_edit(&s, 2, "inspect-history")).await.unwrap();
  running.await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 6 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  let vw = view(&s);
  let users: Vec<_> = vw["turns"].as_array().unwrap().iter().filter(|t| t["role"] == "user").map(|t| t["text"].clone()).collect();
  assert_eq!(users, [json!("earlier-context"), json!("inspect-history"), json!("queued-later")]);
  expect_match(&vw["turns"][2], json!({ "edited": true }));
  expect_match(&vw["turns"][3], json!({ "stop": "end_turn" }));
  let reply = vw["turns"][3].to_string();
  assert!(reply.contains("earlier-context") && !reply.contains("\"slow\""), "{reply}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_edit_replays_the_old_peers_background_task_completion() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_NEW_DELAY_MS": "350" } }));
  let s = started(&h, "/tmp").await;
  prompt(&s, "async-shell").await;
  let peer = s.acp_session_id();
  let mut edit = history_edit(&s, 0, "replacement");
  edit.settings.config.insert("model".into(), "absent-model".into());
  assert!(s.edit_turn(edit).await.is_err());
  assert_eq!(s.acp_session_id(), peer);
  let vw = view(&s);
  let row = vw["turns"][1]["blocks"].as_array().unwrap().iter().find(|b| b["id"] == "bg-1").unwrap();
  assert_eq!(row["asyncTask"]["state"], "completed", "{row}");
  assert!(!s.in_flight());
}

// Replayed notifications from session/new and async beforePrompt staging must never publish the truncated prefix
// without the edited message: the edited bubble appears atomically at the cut index and keeps its id once open_turn lands
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_keeps_the_edited_message_visible_across_replayed_notifications_and_staging() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = acpira_host::platform::paths::canonical_for_cli(dir.path()).unwrap();
  let gate = root.join("hook-gate");
  let script = root.join("before.cjs");
  std::fs::write(
    &script,
    format!(
      "const fs = require('fs'); const input = JSON.parse(fs.readFileSync(0, 'utf8'));\
       if (input.prompt.includes('edited-visible')) {{ const end = Date.now() + 5000; while (!fs.existsSync({}) && Date.now() < end) {{}} }}",
      serde_json::to_string(&gate).unwrap()
    ),
  )
  .unwrap();
  std::fs::create_dir_all(root.join(".agents")).unwrap();
  std::fs::write(
    root.join(".agents/hooks.json"),
    serde_json::to_string(&json!({ "beforePrompt": format!("node {}", serde_json::to_string(&script).unwrap()) })).unwrap(),
  )
  .unwrap();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_GOAL": "antigravity" } }));
  let s = started(&h, root.to_str().unwrap()).await;
  prompt(&s, "earlier-context").await;
  prompt(&s, "original-prompt").await;
  let snapshots = h.sample(&s, |v| {
    let texts: Vec<String> = v
      .turns
      .iter()
      .filter_map(|t| match t {
        Turn::User(u) => Some(u.text.clone()),
        Turn::Agent(_) => None,
      })
      .collect();
    (v.running, v.turns.len(), texts)
  });

  s.edit_turn(history_edit(&s, 2, "edited-visible")).await.unwrap();
  // While beforePrompt is still blocked on the gate file, the view already carries the edited prompt (never [0..2] alone)
  let staged = view(&s);
  assert_eq!(staged["running"], true, "{staged}");
  assert_eq!(turns_in(&staged), 3, "{staged}");
  expect_match(&staged["turns"][2], json!({ "role": "user", "text": "edited-visible", "edited": true }));
  let staged_id = staged["turns"][2]["id"].as_str().unwrap().to_owned();

  std::fs::write(&gate, "go").unwrap();
  until(|| !s.is_running() && turn_count(&s) == 4 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  let done = view(&s);
  expect_match(&done["turns"][2], json!({ "role": "user", "id": staged_id, "text": "edited-visible", "edited": true }));
  let seen = snapshots.lock().unwrap().clone();
  assert!(
    seen.iter().all(|(_, len, _)| *len >= 3),
    "edit published a truncated view missing the edited message: {seen:?}"
  );
}
