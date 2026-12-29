//! Forked sessions carrying copied transcripts

use super::*;

/// A fork's record: copied turns, history pending, no native session yet
fn fork_record(h: &Harness, turns_json: Value, extra: impl FnOnce(&mut SessionRecord)) -> SessionRecord {
  let base = Disposing(h.session("/tmp"));
  let mut record = base.to_record();
  record.turns = turns(turns_json);
  record.history_pending = true;
  record.acp_session_id = None;
  extra(&mut record);
  record
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forks_copied_transcript_goes_to_the_native_session_as_retained_context() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let record = fork_record(&h, json!([
    { "role": "user", "text": "earlier" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "before" }], "stop": "end_turn" },
  ]), |_| {});
  let s = reopened(&h, record).await;
  prompt(&s, "now").await;
  let vw = view(&s);
  // The copied transcript stays put: nothing was dropped when the context went out
  assert_eq!(turns_in(&vw), 4);
  expect_match(&vw["turns"][0], json!({ "role": "user", "text": "earlier" }));
  expect_match(&vw["turns"][1], json!({ "role": "agent" }));
  expect_match(&vw["turns"][2], json!({ "role": "user", "text": "now", "edited": true }));
  // The fake agent echoes non-text blocks: the embedded history resource and the 'earlier' turn inside its JSON
  let text = agent_text(&vw["turns"][3]);
  assert!(text.contains("resource:acpira://history/") && text.contains("earlier"), "{text}");
  assert!(!s.to_record().history_pending);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_never_prompted_fork_whose_native_session_is_gone_starts_a_new_one_instead_of_going_read_only() {
  let fake = fake_or_skip!();
  std::fs::create_dir_all("/tmp/acpira-gone").unwrap();
  let h = Harness::new(&fake, json!({}));
  // The fork opened a native session once, but no prompt ever reached it, so the peer kept nothing (a "gone" cwd
  // makes the fake answer resume with session_not_found)
  let record = fork_record(&h, json!([
    { "role": "user", "text": "earlier" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "before" }], "stop": "end_turn" },
  ]), |r| {
    r.cwd = "/tmp/acpira-gone".into();
    r.acp_session_id = Some("never-prompted".into());
  });
  let s = reopened(&h, record).await;
  assert_eq!(view(&s)["status"], "ready");
  assert_ne!(s.to_record().acp_session_id.as_deref(), Some("never-prompted"));
  assert!(s.to_record().history_pending);
  prompt(&s, "now").await;
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 4);
  assert!(agent_text(&vw["turns"][3]).contains("resource:acpira://history/"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_fork_history_is_compacted_keeping_its_most_recent_turns() {
  let fake = fake_or_skip!();
  let mut h = Harness::new(&fake, json!({}));
  let notes = Arc::new(Mutex::new(Vec::<String>::new()));
  let n = notes.clone();
  h.deps.notify = Some(Arc::new(move |t: &str| n.lock().unwrap().push(t.to_owned())));
  // Each tool output is slimmed in the handed-over history, so twelve 30 KB outputs fit where the raw JSON would not;
  // the two 60 KB replies do not both fit inside the 96 KB budget, so only the newest pair survives behind an outline
  let mut all = vec![];
  for i in 0..12 {
    all.push(json!({ "role": "user", "text": format!("ask-{i}") }));
    all.push(json!({ "role": "agent", "stop": "end_turn", "blocks": [
      { "type": "thought", "text": "x".repeat(30_000) },
      { "type": "tool_call", "id": format!("t{i}"), "kind": "execute", "verb": "Run", "status": "completed", "content": { "type": "text", "text": "y".repeat(30_000) } },
      { "type": "text", "markdown": format!("reply-{i}") },
    ] }));
  }
  all.push(json!({ "role": "user", "text": "old-big" }));
  all.push(json!({ "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "z".repeat(60_000) }] }));
  all.push(json!({ "role": "user", "text": "recent" }));
  all.push(json!({ "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "w".repeat(60_000) }] }));
  let record = fork_record(&h, Value::Array(all), |_| {});
  let s = reopened(&h, record).await;
  prompt(&s, "now").await;
  let text = agent_text(&last_turn(&view(&s)));
  assert!(text.contains("resource:acpira://history/"));
  // Counted in turns as read_session numbers them (a message and its reply are one), behind an outline of the left-out
  // ones that opens with the task
  assert!(text.contains("13 earlier turns were omitted"), "{}", &text[..text.len().min(400)]);
  assert!(text.contains("Turns 1-13 of this conversation were left out") && text.contains("\n1. User: ask-0 | Reply: reply-0"), "{}", &text[..text.len().min(2000)]);
  let (outline, json) = text.split_once("The most recent turns follow as JSON.").expect("outline ahead of the JSON");
  assert!(outline.contains("13. User: old-big") && !outline.contains("recent"));
  assert!(json.contains("recent") && !json.contains("old-big"));
  assert!(notes.lock().unwrap().iter().any(|n| n.contains("13")));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_forks_copied_transcript_survives_its_first_prompt_being_cancelled_while_staging() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let record = fork_record(&h, json!([
    { "role": "user", "text": "earlier" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "before" }], "stop": "end_turn" },
  ]), |_| {});
  let s = reopened(&h, record).await;
  // Staging is held open on a gated attachment, so the cancel deterministically lands mid-staging — the send is dropped
  // before anything reaches the wire
  let gate = StagingGate::new();
  let sending = claimed(s.prompt("now".into(), gate.draft(), false, None, None));
  s.cancel().await;
  gate.release();
  sending.await.unwrap();
  assert_eq!(turn_count(&s), 4);
  expect_match(&view(&s)["turns"][3], json!({ "stop": "cancelled", "blocks": [] }));
  assert!(s.to_record().history_pending);
  // The copy survived the cancel: the next attempt still hands it to the native session
  prompt(&s, "now").await;
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 6);
  expect_match(&vw["turns"][4], json!({ "role": "user", "text": "now", "edited": true }));
  assert!(agent_text(&vw["turns"][5]).contains("resource:acpira://history/"));
  assert!(!s.to_record().history_pending);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_never_adopts_the_agents_own_title() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let record = fork_record(&h, json!([
    { "role": "user", "text": "earlier" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "before" }], "stop": "end_turn" },
  ]), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "source-session-id", "turnIndex": 1 })).unwrap();
    r.title = "Fork: earlier".into();
  });
  let s = reopened(&h, record).await;
  // The fake agent answers every prompt with session_info_update 'Fake title'; a fork never adopts it —
  // its 'Fork: …' title is provenance, not something the peer gets to re-derive from the injected blob
  prompt(&s, "now").await;
  assert_eq!(view(&s)["title"], "Fork: earlier");
  prompt(&s, "again").await;
  assert_eq!(view(&s)["title"], "Fork: earlier");
}

fn two_pairs() -> Value {
  json!([
    { "role": "user", "text": "alpha" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "first reply" }], "stop": "end_turn" },
    { "role": "user", "text": "beta" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "second reply" }], "stop": "end_turn" },
  ])
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_a_copied_message_before_the_history_went_out_hands_the_shortened_prefix_over_once() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = reopened(&h, fork_record(&h, two_pairs(), |_| {})).await;
  let peer = s.to_record().acp_session_id;
  s.edit_turn(history_edit(&s, 2, "gamma")).await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 4 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  let vw = view(&s);
  expect_match(&vw["turns"][2], json!({ "role": "user", "text": "gamma", "edited": true }));
  let text = agent_text(&vw["turns"][3]);
  // One history block, the fork's own lead, the edit point moved: the dropped pair is not in it
  assert_eq!(text.matches("resource:acpira://history/").count(), 1, "{text}");
  assert!(text.contains("forked from an earlier session") && text.contains("alpha") && !text.contains("beta"), "{text}");
  assert!(!text.contains("acpira://edit/"), "{text}");
  // The never-prompted native session is used as it is, not replaced by a rebuild
  assert_eq!(s.to_record().acp_session_id, peer);
  assert!(!s.to_record().history_pending);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forks_first_prompt_that_fails_empty_owes_its_history_again_and_retry_hands_it_over() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = reopened(&h, fork_record(&h, two_pairs(), |_| {})).await;
  prompt(&s, "please fail").await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "error" }));
  assert!(s.to_record().history_pending);
  let tried = s.to_record().acp_session_id;
  s.retry_turn().await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 6 && last_turn(&view(&s))["stop"] == "end_turn", 5000).await;
  let text = agent_text(&last_turn(&view(&s)));
  assert_eq!(text.matches("resource:acpira://history/").count(), 1, "{text}");
  assert!(text.contains("alpha") && text.contains("beta"), "{text}");
  assert!(!s.to_record().history_pending);
  // The failed attempt went out and may sit in that native session: the handoff goes to a fresh one
  assert_ne!(s.to_record().acp_session_id, tried);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forks_history_keeps_the_summoned_agents_replies_an_automatic_message_delivered() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let record = fork_record(&h, json!([
    { "role": "user", "text": "look into it" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "sent it off" }], "stop": "end_turn" },
    { "role": "user", "text": "(Acpira) A summoned agent you sent off has finished. Its reply: the-finding", "auto": true, "autoReason": "subagents" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "noted" }], "stop": "end_turn" },
  ]), |_| {});
  let s = reopened(&h, record).await;
  prompt(&s, "now").await;
  let text = agent_text(&last_turn(&view(&s)));
  assert!(text.contains("the-finding") && text.contains("summoned agents' replies"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forks_first_prompt_stopped_before_any_output_owes_its_history_to_the_next_message() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = reopened(&h, fork_record(&h, two_pairs(), |_| {})).await;
  prompt(&s, "cancel-empty-once").await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "cancelled" }));
  assert!(s.to_record().history_pending);
  prompt(&s, "next").await;
  let text = agent_text(&last_turn(&view(&s)));
  assert!(text.contains("resource:acpira://history/") && text.contains("alpha"), "{text}");
  assert!(!s.to_record().history_pending);
  // Once delivered, a later prompt carries no history
  prompt(&s, "after").await;
  assert!(!agent_text(&last_turn(&view(&s))).contains("resource:acpira://history/"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cross_agent_fork_names_the_source_agent_and_an_unsendable_history_image_becomes_a_label() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_CAPS": "strict" } }));
  let record = fork_record(&h, json!([
    { "role": "user", "text": "alpha", "attachments": [{ "kind": "image", "mimeType": "image/png", "blob": "gone.png", "name": "shot.png" }] },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "first reply" }], "stop": "end_turn" },
  ]), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "source-session-id", "turnIndex": 1, "agent": "claude", "model": "Opus" })).unwrap();
  });
  let s = reopened(&h, record).await;
  prompt(&s, "inspect-history").await;
  let wire = wire_prompt(&last_turn(&view(&s)))["prompt"].to_string();
  assert!(wire.contains("forked from an earlier session") && wire.contains("All of it ran on another agent (claude, model Opus), not on you"), "{wire}");
  assert!(wire.contains("re-read a file before editing it"), "{wire}");
  assert!(wire.contains("Attachments from earlier user message: alpha (not included: shot.png)"), "{wire}");
  assert!(!s.to_record().history_pending);
  // An edit's rebuilt history says the same of the copied turns, and only of them
  prompt(&s, "later").await;
  s.edit_turn(history_edit(&s, 4, "inspect-history")).await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 6 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  let wire = wire_prompt(&last_turn(&view(&s)))["prompt"].to_string();
  assert!(wire.contains("Conversation before the edited message") && wire.contains("Turns 1-1 of it ran on another agent (claude, model Opus)"), "{wire}");
  assert!(wire.contains("(not included: shot.png)"), "{wire}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_same_agent_forks_lead_is_the_plain_fork_lead() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_CAPS": "strict" } }));
  let s = reopened(&h, fork_record(&h, two_pairs(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "source-session-id", "turnIndex": 3 })).unwrap();
  })).await;
  prompt(&s, "inspect-history").await;
  let wire = wire_prompt(&last_turn(&view(&s)));
  assert_eq!(wire["prompt"][0]["text"], "inspect-history");
  let history = wire["prompt"][1]["text"].as_str().unwrap();
  let lead = acpira_agent::prompt::Library::builtin().text("fork/history", acpira_agent::prompt::BASE);
  assert!(history.starts_with(&format!("{lead}\n[")), "{history}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_whose_agent_can_read_its_own_session_is_told_how_and_pi_is_not() {
  let fake = fake_or_skip!();
  // Pi takes the handed-over servers and starts none of them, so the pointer would send it to a tool it does not have
  for (id, readable) in [("fake", true), ("pi", false)] {
    let mut h = Harness::for_agent(&fake, id, json!({ "env": { "FAKE_PROMPT_CAPS": "strict" } }));
    h.deps.host_mcp = Some(std::sync::Arc::new(acpira_host::host_mcp::HostMcp::new("/opt/acpira/bin/acpira")));
    let record = fork_record(&h, two_pairs(), |r| {
      r.forked_from = serde_json::from_value(json!({ "sessionId": "source-session-id", "turnIndex": 3 })).unwrap();
    });
    let s = reopened(&h, record).await;
    prompt(&s, "inspect-history").await;
    let wire = wire_prompt(&last_turn(&view(&s)))["prompt"].to_string();
    let pointer = format!("This conversation is the Acpira session acpira://session/{}", s.id);
    assert_eq!(wire.contains(&pointer), readable, "{id}: {wire}");
    assert_eq!(wire.contains("Forked from acpira://session/source-session-id (turn 2)."), readable, "{id}: {wire}");
    assert!(wire.contains("alpha"), "{id}: {wire}");
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_nested_fork_with_self_read_injects_parent_and_root_lineage_on_turn_one() {
  let fake = fake_or_skip!();
  let mut h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_CAPS": "strict" } }));
  h.deps.host_mcp = Some(std::sync::Arc::new(acpira_host::host_mcp::HostMcp::new("/opt/acpira/bin/acpira")));

  let mut root = fork_record(&h, two_pairs(), |r| {
    r.id = "root-session".into();
    r.title = "Root investigation".into();
    r.history_pending = false;
    r.forked_from = None;
  });
  root.turns.clear();
  h.deps.blobs.flush(Arc::new(root)).await.unwrap();

  let mut parent = fork_record(&h, two_pairs(), |r| {
    r.id = "parent-session".into();
    r.title = "Fork: Root investigation".into();
    r.history_pending = false;
    r.forked_from = serde_json::from_value(json!({ "sessionId": "root-session", "turnIndex": 1 })).unwrap();
  });
  parent.turns.clear();
  h.deps.blobs.flush(Arc::new(parent)).await.unwrap();

  let child = fork_record(&h, two_pairs(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "parent-session", "turnIndex": 3 })).unwrap();
  });
  let s = reopened(&h, child).await;
  prompt(&s, "inspect-history").await;
  let wire = wire_prompt(&last_turn(&view(&s)))["prompt"].to_string();
  assert!(
    wire.contains(&format!("This conversation is the Acpira session acpira://session/{}", s.id))
      && wire.contains("Forked from acpira://session/parent-session (\\\"Fork: Root investigation\\\", turn 2); root session: acpira://session/root-session (\\\"Root investigation\\\")."),
    "{wire}"
  );

  // Editing into the copied prefix adjusts the lineage turn to match the truncated prefix
  s.edit_turn(history_edit(&s, 2, "inspect-history")).await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 4 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  let edited_wire = wire_prompt(&last_turn(&view(&s)))["prompt"].to_string();
  assert!(
    edited_wire.contains("Forked from acpira://session/parent-session (\\\"Fork: Root investigation\\\", turn 1); root session: acpira://session/root-session (\\\"Root investigation\\\")."),
    "{edited_wire}"
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_with_corrupt_oversized_ancestor_id_keeps_history_and_direct_parent() {
  let fake = fake_or_skip!();
  let mut h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_CAPS": "strict" } }));
  h.deps.host_mcp = Some(std::sync::Arc::new(acpira_host::host_mcp::HostMcp::new("/opt/acpira/bin/acpira")));

  let huge_id = "x".repeat(200_000);
  let mut parent = fork_record(&h, two_pairs(), |r| {
    r.id = "parent-corrupt-big".into();
    r.title = "Parent with corrupt ancestor".into();
    r.history_pending = false;
    r.forked_from = serde_json::from_value(json!({ "sessionId": huge_id, "turnIndex": 1 })).unwrap();
  });
  parent.turns.clear();
  h.deps.blobs.flush(Arc::new(parent)).await.unwrap();

  let child = fork_record(&h, two_pairs(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "parent-corrupt-big", "turnIndex": 3 })).unwrap();
  });
  let s = reopened(&h, child).await;
  prompt(&s, "inspect-history").await;
  let wire = wire_prompt(&last_turn(&view(&s)))["prompt"].to_string();
  assert!(wire.contains("alpha") && wire.contains("beta"), "retained history must not be dropped: {wire}");
  assert!(wire.contains("Forked from acpira://session/parent-corrupt-big (\\\"Parent with corrupt ancestor\\\", turn 2)."), "{wire}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_views_fork_boundary_shrinks_with_an_edit_into_the_copied_turns_and_goes_when_none_are_left() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = reopened(&h, fork_record(&h, two_pairs(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "source-session-id", "turnIndex": 3, "agent": "claude" })).unwrap();
    r.title = "Fork: alpha".into();
  })).await;
  expect_match(view(&s), json!({ "forkedFrom": { "sessionId": "source-session-id", "turnIndex": 3, "agent": "claude" } }));
  s.edit_turn(history_edit(&s, 2, "gamma")).await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 4 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  expect_match(view(&s), json!({ "forkedFrom": { "turnIndex": 1 } }));
  s.edit_turn(history_edit(&s, 0, "delta")).await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 2 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  expect_absent(view(&s), "forkedFrom");
  // The origin itself stays on the record: it still keeps the agent's own titles away
  let record = s.to_record();
  assert_eq!(record.forked_from.map(|f| f.turn_index), Some(-1));
  assert_eq!(view(&s)["title"], "Fork: alpha");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_shares_its_budget_with_a_large_current_prompt_and_keeps_it_first() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let record = fork_record(&h, json!([
    { "role": "user", "text": "old-turn" },
    { "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "a".repeat(30_000) }] },
    { "role": "user", "text": "latest-turn" },
    { "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "b".repeat(25_000) }] },
  ]), |_| {});
  let s = reopened(&h, record).await;
  // 50 KB current prompt + 55 KB history > 96 KB budget, so old-turn folds into the outline while the current prompt leads
  let big_prompt = format!("{} inspect-history", "p".repeat(50_000));
  prompt(&s, &big_prompt).await;
  let wire = wire_prompt(&last_turn(&view(&s)));
  let blocks = wire["prompt"].as_array().unwrap();
  assert_eq!(blocks.len(), 2);
  assert_eq!(blocks[0]["text"], big_prompt);
  let history = blocks[1]["resource"]["text"].as_str().expect("history resource");
  assert!(history.contains("1 earlier turns were omitted") && history.contains("latest-turn"), "{history}");
  assert!(big_prompt.len() + history.len() <= acpira_host::limits::EDIT_CONTEXT_MAX_BYTES);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_fork_reclaims_one_shot_lineage_after_empty_failure_and_skips_it_for_pi() {
  let fake = fake_or_skip!();
  let native = tempfile::tempdir().unwrap();
  let saved = r#"{"cwd":"/tmp","mode":"agent","config":{"model":"m1","effort":"high","fast":"false"},"prompts":[]}"#;
  std::fs::write(native.path().join("resumed-child.json"), saved).unwrap();
  std::fs::write(native.path().join("pi-child.json"), saved).unwrap();
  let mut h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_CAPS": "strict", "FAKE_SESSION_DIR": native.path() } }));
  h.deps.host_mcp = Some(std::sync::Arc::new(acpira_host::host_mcp::HostMcp::new("/opt/acpira/bin/acpira")));

  let mut root = fork_record(&h, two_pairs(), |r| {
    r.id = "native-root".into();
    r.title = "Native root".into();
    r.history_pending = false;
    r.forked_from = None;
  });
  root.turns.clear();
  h.deps.blobs.flush(Arc::new(root)).await.unwrap();

  let mut parent = fork_record(&h, two_pairs(), |r| {
    r.id = "native-parent".into();
    r.title = "Fork: Native root".into();
    r.history_pending = false;
    r.forked_from = serde_json::from_value(json!({ "sessionId": "native-root", "turnIndex": 1 })).unwrap();
  });
  parent.turns.clear();
  h.deps.blobs.flush(Arc::new(parent)).await.unwrap();

  // Simulated resumed native fork: history_pending is already false, lineage_pending survived persistence
  let child = fork_record(&h, two_pairs(), |r| {
    r.history_pending = false;
    r.lineage_pending = true;
    r.acp_session_id = Some("resumed-child".into());
    r.forked_from = serde_json::from_value(json!({ "sessionId": "native-parent", "turnIndex": 3 })).unwrap();
  });
  let s = reopened(&h, child).await;
  assert!(!s.to_record().history_pending && s.to_record().lineage_pending);

  // An empty failure reclaims lineage_pending without turning history_pending back on
  prompt(&s, "please fail").await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "error" }));
  assert!(!s.to_record().history_pending && s.to_record().lineage_pending);

  prompt(&s, "inspect-history").await;
  let vw = view(&s);
  expect_match(&vw["turns"][6], json!({ "role": "user", "text": "inspect-history" }));
  assert_ne!(vw["turns"][6]["edited"], json!(true), "native fork lineage must not mark the user turn edited");
  let wire = wire_prompt(&last_turn(&vw))["prompt"].to_string();
  assert!(!wire.contains("acpira://history/"), "native fork must not replay JSON history: {wire}");
  assert!(
    wire.contains(&format!("This conversation is the Acpira session acpira://session/{}", s.id))
      && wire.contains("Forked from acpira://session/native-parent (\\\"Fork: Native root\\\", turn 2); root session: acpira://session/native-root (\\\"Native root\\\")."),
    "{wire}"
  );
  assert!(!s.to_record().lineage_pending);

  // Subsequent prompts do not repeat the one-shot lineage pointer
  prompt(&s, "inspect-history").await;
  let second_wire = wire_prompt(&last_turn(&view(&s)))["prompt"].to_string();
  assert!(!second_wire.contains("Forked from acpira://session/"), "{second_wire}");

  // Pi does not start Acpira's MCP server, so it never receives a read_session lineage pointer
  let mut pi = Harness::for_agent(&fake, "pi", json!({ "env": { "FAKE_PROMPT_CAPS": "strict", "FAKE_SESSION_DIR": native.path() } }));
  pi.deps.host_mcp = Some(std::sync::Arc::new(acpira_host::host_mcp::HostMcp::new("/opt/acpira/bin/acpira")));
  let pi_child = fork_record(&pi, two_pairs(), |r| {
    r.history_pending = false;
    r.lineage_pending = true;
    r.acp_session_id = Some("pi-child".into());
    r.forked_from = serde_json::from_value(json!({ "sessionId": "native-parent", "turnIndex": 3 })).unwrap();
  });
  let pi_s = reopened(&pi, pi_child).await;
  assert!(!pi_s.to_record().history_pending && pi_s.to_record().lineage_pending);
  prompt(&pi_s, "inspect-history").await;
  let pi_wire = wire_prompt(&last_turn(&view(&pi_s)))["prompt"].to_string();
  assert!(!pi_wire.contains("Forked from acpira://session/") && !pi_wire.contains("acpira://lineage/"), "{pi_wire}");
  assert!(!pi_s.to_record().lineage_pending);
}

fn write_fast_provider(home: &std::path::Path, base_url: &str) {
  std::fs::write(
    home.join("providers.json"),
    json!({
      "version": 1,
      "fastModel": "mock/m1",
      "providers": [{
        "id": "mock",
        "name": "Mock",
        "format": "openai-chat",
        "baseUrl": base_url,
        "models": [{ "id": "m1", "name": "Mock Fast", "context": 64000 }]
      }]
    })
    .to_string(),
  )
  .unwrap();
  std::fs::write(home.join("secrets.json"), json!({ "acpira.provider.mock": "sk-test" }).to_string()).unwrap();
}

fn parent_turns() -> Value {
  json!([
    { "role": "user", "text": "parent confidential topic" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "parent reply" }], "stop": "end_turn" },
  ])
}

#[tokio::test(flavor = "multi_thread")]
async fn child_branch_auto_titles_once_from_post_fork_turns_only() {
  use acpira_agent::mock::{self, MockModel};

  let fake = fake_or_skip!();
  let server = MockModel::start();
  let mut h = Harness::new(&fake, json!({}));
  write_fast_provider(h.dir.path(), &server.base_url());
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  h.deps.policy = Arc::new(TestPolicy { auto_title: true, ..TestPolicy::default() });

  server.push(mock::text("Retry timeout fix"));
  let branch_rec = fork_record(&h, parent_turns(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "root-id", "turnIndex": 1, "branchOf": "root-id" })).unwrap();
    r.title = "Fork: parent confidential topic".into();
  });
  let branch = reopened(&h, branch_rec).await;
  prompt(&branch, "branch retry timeout").await;
  until(|| view(&branch)["title"] == "Retry timeout fix", 5000).await;

  let reqs = server.requests();
  assert_eq!(reqs.len(), 1);
  let excerpt = reqs[0].body["messages"][1]["content"].as_str().unwrap();
  assert!(excerpt.starts_with("User: branch retry timeout\n\n"), "{excerpt}");
  assert!(!excerpt.contains("User: parent confidential topic"), "{excerpt}");
  assert!(!excerpt.contains("Assistant: parent reply"), "{excerpt}");

  prompt(&branch, "second branch turn").await;
  assert_eq!(view(&branch)["title"], "Retry timeout fix");
  assert_eq!(server.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn child_branch_manual_rename_beats_in_flight_auto_title() {
  use acpira_agent::mock::{self, Gate, MockModel, Reply};

  let fake = fake_or_skip!();
  let server = MockModel::start();
  let mut h = Harness::new(&fake, json!({}));
  write_fast_provider(h.dir.path(), &server.base_url());
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  h.deps.policy = Arc::new(TestPolicy { auto_title: true, ..TestPolicy::default() });

  let gate = Gate::default();
  server.push(Reply::Held(gate.clone(), Box::new(mock::text("Late generated title"))));
  let raced_rec = fork_record(&h, parent_turns(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "root-id", "turnIndex": 1, "branchOf": "root-id" })).unwrap();
    r.title = "Fork: parent confidential topic".into();
  });
  let raced = reopened(&h, raced_rec).await;
  prompt(&raced, "raced branch task").await;
  until(|| server.requests().len() == 1, 5000).await;
  raced.rename("User custom title");
  gate.open();
  tokio::time::sleep(std::time::Duration::from_millis(100)).await;
  assert_eq!(view(&raced)["title"], "User custom title");
}

#[tokio::test(flavor = "multi_thread")]
async fn sibling_fork_never_triggers_host_auto_title() {
  use acpira_agent::mock::MockModel;

  let fake = fake_or_skip!();
  let server = MockModel::start();
  let mut h = Harness::new(&fake, json!({}));
  write_fast_provider(h.dir.path(), &server.base_url());
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  h.deps.policy = Arc::new(TestPolicy { auto_title: true, ..TestPolicy::default() });

  let sibling_rec = fork_record(&h, parent_turns(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "root-id", "turnIndex": 1 })).unwrap();
    r.title = "Fork: parent confidential topic".into();
  });
  let sibling = reopened(&h, sibling_rec).await;
  prompt(&sibling, "sibling prompt").await;
  tokio::time::sleep(std::time::Duration::from_millis(100)).await;
  assert_eq!(view(&sibling)["title"], "Fork: parent confidential topic");
  assert!(server.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn builtin_agent_child_branch_auto_titles_when_external_auto_title_is_off() {
  use acpira_agent::mock::{self, MockModel};
  use acpira_host::acp::agents::registry::SELF_AGENT_ID;

  let fake = fake_or_skip!();
  let server = MockModel::start();
  let mut h_self = Harness::for_agent(&fake, SELF_AGENT_ID, json!({}));
  write_fast_provider(h_self.dir.path(), &server.base_url());
  h_self.deps.data_home = Some(h_self.dir.path().to_path_buf());
  h_self.deps.policy = Arc::new(TestPolicy { auto_title: false, ..TestPolicy::default() });

  server.push(mock::text("Built-in branch summary"));
  let self_branch_rec = fork_record(&h_self, parent_turns(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "root-id", "turnIndex": 1, "branchOf": "root-id" })).unwrap();
    r.title = "Fork: parent confidential topic".into();
  });
  let self_branch = reopened(&h_self, self_branch_rec).await;
  prompt(&self_branch, "builtin branch investigation").await;
  until(|| view(&self_branch)["title"] == "Built-in branch summary", 5000).await;

  let reqs = server.requests();
  assert_eq!(reqs.len(), 1);
  let excerpt = reqs[0].body["messages"][1]["content"].as_str().unwrap();
  assert!(excerpt.starts_with("User: builtin branch investigation\n\n"), "{excerpt}");
  assert!(!excerpt.contains("User: parent confidential topic"), "{excerpt}");
  assert!(!excerpt.contains("Assistant: parent reply"), "{excerpt}");
}

#[tokio::test(flavor = "multi_thread")]
async fn child_branch_edit_of_first_turn_invalidates_in_flight_auto_title() {
  use acpira_agent::mock::{self, Gate, MockModel, Reply};

  let fake = fake_or_skip!();
  let server = MockModel::start();
  let mut h = Harness::new(&fake, json!({}));
  write_fast_provider(h.dir.path(), &server.base_url());
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  h.deps.policy = Arc::new(TestPolicy { auto_title: true, ..TestPolicy::default() });

  let gate = Gate::default();
  server.push(Reply::Held(gate.clone(), Box::new(mock::text("Old Payments Topic"))));
  let branch_rec = fork_record(&h, parent_turns(), |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "root-id", "turnIndex": 1, "branchOf": "root-id" })).unwrap();
    r.title = "Fork: parent confidential topic".into();
  });
  let branch = reopened(&h, branch_rec).await;
  prompt(&branch, "Investigate issue\nold payments rounding").await;
  until(|| server.requests().len() == 1, 5000).await;
  assert_eq!(view(&branch)["title"], "Investigate issue");

  // Edit keeps the same first line (same temporary title string) but replaces the first branch turn ID.
  branch.edit_turn(history_edit(&branch, 2, "Investigate issue\nnew image cache")).await.unwrap();
  until(|| !branch.is_running() && turn_count(&branch) == 4 && view(&branch)["turns"][2]["text"] == "Investigate issue\nnew image cache", 5000).await;

  gate.open();
  tokio::time::sleep(std::time::Duration::from_millis(120)).await;
  assert_eq!(view(&branch)["title"], "Investigate issue");
}

#[tokio::test(flavor = "multi_thread")]
async fn child_branch_skips_inherited_plan_execution_before_first_prompt_title() {
  use acpira_agent::mock::{self, MockModel};

  let fake = fake_or_skip!();
  let server = MockModel::start();
  let mut h = Harness::new(&fake, json!({}));
  write_fast_provider(h.dir.path(), &server.base_url());
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  h.deps.policy = Arc::new(TestPolicy { auto_title: true, ..TestPolicy::default() });

  let parent_with_plan = json!([
    { "role": "user", "text": "parent confidential topic" },
    {
      "role": "agent",
      "blocks": [{
        "type": "plan_document",
        "id": "plan-1",
        "title": "Plan",
        "markdown": "# Plan\n- Step 1",
        "toolCallId": "tc-plan-1",
        "status": "ready"
      }],
      "stop": "end_turn"
    },
  ]);
  let branch_rec = fork_record(&h, parent_with_plan, |r| {
    r.forked_from = serde_json::from_value(json!({ "sessionId": "root-id", "turnIndex": 1, "branchOf": "root-id" })).unwrap();
    r.title = "Fork: parent confidential topic".into();
  });
  let branch = reopened(&h, branch_rec).await;

  branch.build_plan("plan-1", None, None).await.unwrap();
  until(|| !branch.is_running() && turn_count(&branch) == 4 && !last_turn(&view(&branch))["stop"].is_null(), 5000).await;
  assert_eq!(view(&branch)["title"], "Fork: parent confidential topic");
  tokio::time::sleep(std::time::Duration::from_millis(100)).await;
  assert!(server.requests().is_empty());

  // Reopen after plan execution so restore-time `auto_title_tried` and prompt-title eligibility are both verified.
  let after_plan = branch.to_record();
  drop(branch);
  let branch = reopened(&h, after_plan).await;

  server.push(mock::text("Cache invalidation fix"));
  prompt(&branch, "fix cache invalidation").await;
  until(|| view(&branch)["title"] == "Cache invalidation fix", 5000).await;
  let reqs = server.requests();
  assert_eq!(reqs.len(), 1);
  let excerpt = reqs[0].body["messages"][1]["content"].as_str().unwrap();
  assert!(excerpt.contains("User: fix cache invalidation"), "{excerpt}");
  assert!(!excerpt.contains("Implement the approved plan"), "{excerpt}");
}

#[tokio::test(flavor = "multi_thread")]
async fn real_builtin_agent_child_branch_calls_fast_model_once_for_title() {
  use acpira_agent::mock::{self, MockModel};
  use acpira_host::acp::agents::registry::{AgentRegistry, SELF_AGENT_ID};
  use acpira_host::acp::session::SessionDeps;
  use acpira_host::store::transcript_store::{LogFn, TranscriptStore};

  let root = tempfile::tempdir().unwrap();
  let cwd = tempfile::tempdir().unwrap();
  let server = MockModel::start();
  write_fast_provider(root.path(), &server.base_url());
  let log: LogFn = Arc::new(|_| {});
  let registry = AgentRegistry::new(&json!({})).with_self_agent(env!("CARGO_BIN_EXE_acpira"), root.path());
  let deps = SessionDeps {
    registry: Arc::new(registry),
    log: log.clone(),
    on_change: Arc::new(|_, _| {}),
    blobs: TranscriptStore::new(root.path().join("sessions"), log, None),
    notify: None,
    accounts: None,
    policy: Arc::new(TestPolicy { auto_title: false, ..TestPolicy::default() }),
    pool: None,
    shared_mcp: None,
    plugin_hooks: None,
    plugin_prompts: None,
    data_home: Some(root.path().to_path_buf()),
    plugin_runtime: None,
    host_mcp: None,
    remote: None,
  };

  let base = Disposing(AcpSession::fresh(SELF_AGENT_ID, &cwd.path().to_string_lossy(), deps.clone(), None));
  let mut record = base.to_record();
  record.turns = turns(parent_turns());
  record.history_pending = true;
  record.history_context = true;
  record.acp_session_id = None;
  record.forked_from = serde_json::from_value(json!({ "sessionId": "root-id", "turnIndex": 1, "branchOf": "root-id" })).unwrap();
  record.title = "Fork: parent confidential topic".into();

  server.push(mock::text("Checked the retry loop."));
  server.push(mock::text("Retry loop check"));
  server.push(mock::text("Unexpected duplicate title call"));

  let branch = Disposing(AcpSession::new(record, deps));
  branch.start().await;
  prompt(&branch, "branch retry loop").await;
  until(|| view(&branch)["title"] == "Retry loop check", 5000).await;
  tokio::time::sleep(std::time::Duration::from_millis(150)).await;

  let reqs = server.requests();
  assert_eq!(reqs.len(), 2, "expected 1 turn call + 1 host fast-model title call, got {}", reqs.len());
  let title_excerpt = reqs[1].body["messages"][1]["content"].as_str().unwrap();
  assert!(title_excerpt.starts_with("User: branch retry loop\n\n"), "{title_excerpt}");
  assert!(title_excerpt.contains("Assistant: Checked the retry loop."), "{title_excerpt}");
  assert!(!title_excerpt.contains("parent confidential topic"), "{title_excerpt}");
  assert!(!title_excerpt.contains("parent reply"), "{title_excerpt}");
}
