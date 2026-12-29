//! Guidance from the caller reaches the child's own CLI and stays in its original round.

use super::*;

async fn worker(dir: &std::path::Path, agent: &str) -> Arc<Roster> {
  let roster = Arc::new(Roster::new(dir));
  roster.save(&json!([{ "name": "Worker", "agent": agent, "mode": "work", "when": "edits" }])).await.unwrap();
  roster
}

async fn steer_round(agent: &str, mode: &str, expected: &str) {
  let fake = fake_or_skip!();
  // The caller has no steering capability. Only the child's handshake and dialect count.
  let mut h = Harness::new(&fake, json!({}));
  let mut settings = fake.setting_as("fake", json!({}));
  settings[agent] = fake.setting_as(agent, json!({ "env": { "FAKE_STEERING": mode, "FAKE_AGENT_VERSION": "1.5.12" } }))[agent].clone();
  h.deps.registry = Arc::new(acpira_host::acp::agents::registry::AgentRegistry::new(&settings));
  let roster = worker(h.dir.path(), agent).await;
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", "slow")).await);
  let thread = thread_of(&sent);
  let (ok, receipt) =
    last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..send_off("", "also check the door") }).await);
  assert!(ok, "{receipt}");
  assert_eq!(nodes(&s)[0]["state"], "running", "{receipt}");
  // A second steer immediately after agy's first handover must follow the replacement prompt too.
  let (follow, last) = if mode == "agy" { ("check the window too", "steered:check the window too") } else { ("", expected) };
  let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", follow) }).await);
  assert!(ok && reply.contains(last), "{reply}");
  let list = nodes(&s);
  assert_eq!(list.len(), 1);
  expect_match(&list[0], json!({ "state": "completed", "harness": { "round": 1 } }));
  let (turns, _, _) = s.subagent_transcript(list[0]["id"].as_str().unwrap()).unwrap();
  let turns: Value = serde_json::from_str(turns.0.get()).unwrap();
  let turn = turns.as_array().unwrap().last().unwrap();
  let blocks = turn["blocks"].as_array().unwrap();
  let at =
    blocks.iter().position(|b| b["type"] == "steer" && b["text"] == "also check the door").expect("guidance in the child's transcript");
  assert!(blocks[at + 1..].iter().any(|b| b["markdown"].as_str().is_some_and(|s| s.contains(expected))));
  if mode == "agy" {
    expect_match(&turn["usage"], json!({ "input": 200, "output": 20 }));
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_advertised_steer_joins_the_summoned_round() {
  steer_round("codex", "codex", "steered:also check the door").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_steer_keeps_the_summoned_round_until_its_own_answer() {
  steer_round("antigravity", "agy", "steered:also check the door").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fx_acknowledges_delivery_on_its_echo_before_the_summoned_round_ends() {
  steer_round("fx", "fx", "steered:also check the door").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fx_drains_a_steer_that_started_after_the_native_turn_and_counts_both_replies() {
  let fake = fake_or_skip!();
  let h = Harness::for_agent(&fake, "fx", json!({ "env": { "FAKE_STEERING": "fx" } }));
  let roster = worker(h.dir.path(), "fx").await;
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", "fx finished")).await);
  let thread = thread_of(&sent);
  let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "follow up") }).await);
  assert!(ok && reply.contains("second reply"), "{reply}");
  let nodes = nodes(&s);
  assert_eq!(nodes.len(), 1);
  let raw = s.subagent_transcript(nodes[0]["id"].as_str().unwrap()).unwrap().0;
  let turns: Value = serde_json::from_str(raw.0.get()).unwrap();
  let turn = turns.as_array().unwrap().last().unwrap();
  expect_match(&turn["usage"], json!({ "input": 220, "output": 12, "cachedRead": 170 }));
}

#[tokio::test(flavor = "multi_thread")]
async fn fx_returns_oversized_and_dropped_guidance_without_delivering_either() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let log = dir.path().join("prompts.jsonl");
  let h = Harness::for_agent(&fake, "fx", json!({ "env": { "FAKE_STEERING": "fx", "FAKE_PROMPT_LOG": log } }));
  let roster = worker(h.dir.path(), "fx").await;
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", "slow tool")).await);
  let thread = thread_of(&sent);
  let steer = |text: &str| AskArgs { thread: Some(thread.clone()), ..send_off("", text) };
  let (ok, why) = last_text(&run(&s, &roster, 0, steer(&"界".repeat(22_000))).await);
  assert!(!ok && why.contains("64 KiB"), "{why}");
  assert!(!std::fs::read_to_string(&log).unwrap().contains('界'));
  let cancel = async {
    until(|| std::fs::read_to_string(&log).unwrap_or_default().contains("untaken guidance"), 5000).await;
    s.cancel_subagent(nodes(&s)[0]["id"].as_str().unwrap()).await;
  };
  let (result, ()) = tokio::join!(run(&s, &roster, 0, steer("untaken guidance")), cancel);
  let (ok, why) = last_text(&result);
  assert!(!ok && why.contains("before taking"), "{why}");
  let node = &nodes(&s)[0];
  let turns = s.subagent_transcript(node["id"].as_str().unwrap()).unwrap().0;
  assert!(!turns.0.get().contains("untaken guidance"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_codex_steer_keeps_its_round_until_the_detached_reply() {
  steer_round("codex", "codex-late", "detached:also check the door").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_steer_is_never_acknowledged_or_replayed() {
  let fake = fake_or_skip!();
  for (agent, mode, guidance, reason) in [
    ("fake", "idle", "check again", "no longer taking guidance"),
    ("fake", "fail", "check again", "refused by fixture"),
    ("fx", "fx", "late", "the turn ended before taking the steer"),
  ] {
    let h = Harness::for_agent(&fake, agent, json!({ "env": { "FAKE_STEERING": mode } }));
    let roster = worker(h.dir.path(), agent).await;
    let s = Disposing(h.session("/tmp"));
    s.start().await;
    let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", "slow")).await);
    let thread = thread_of(&sent);
    let (ok, refusal) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..send_off("", guidance) }).await);
    assert!(!ok && refusal.contains(reason), "{refusal}");
    let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "") }).await);
    assert!(ok && reply.contains("49") && !reply.contains(guidance), "{reply}");
    let list = nodes(&s);
    assert_eq!(list.len(), 1);
    let turns = s.subagent_transcript(list[0]["id"].as_str().unwrap()).unwrap().0;
    assert!(!turns.0.get().contains(guidance));
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_callers_mcp_tool_can_steer_and_wait_for_the_original_round() {
  let fake = fake_or_skip!();
  let mut h = Harness::new(&fake, json!({ "env": { "FAKE_STEERING": "claude", "FAKE_SLOW_STEP_MS": "90" } }));
  let roster = roster(h.dir.path()).await;
  let hub = RelayHub::start(roster, Arc::new(|_| {})).await.unwrap();
  h.deps.host_mcp = Some(Arc::new(acpira_host::host_mcp::HostMcp::new(env!("CARGO_BIN_EXE_acpira")).with_hub(hub)));
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  prompt(&s, r#"mcp-call:ask_agent {"agent":"fake-worker","prompt":"slow"}"#).await;
  let result = || {
    let turn = last_turn(&view(&s));
    let body: Value = serde_json::from_str(turn["blocks"].as_array().unwrap().last().unwrap()["markdown"].as_str().unwrap()).unwrap();
    assert_eq!(body["result"]["isError"], false, "{body}");
    body["result"]["content"][0]["text"].as_str().unwrap().to_owned()
  };
  let thread = thread_of(&result());
  let args = json!({ "thread": thread, "prompt": "check the other door", "wait": true });
  prompt(&s, &format!("mcp-call:ask_agent {args}")).await;
  assert!(result().contains("steered:check the other door"));
  assert_eq!(nodes(&s).len(), 1);
  assert!(deliveries(&s).is_empty());
}

fn child_blocks(s: &Disposing) -> Vec<Value> {
  let list = nodes(s);
  let Some(id) = list.first().and_then(|n| n["id"].as_str()) else { return vec![] };
  let Some((raw, _, _)) = s.subagent_transcript(id) else { return vec![] };
  let turns: Value = serde_json::from_str(raw.0.get()).unwrap();
  turns.as_array().and_then(|t| t.last()).and_then(|t| t["blocks"].as_array()).cloned().unwrap_or_default()
}

fn child_compaction_status(s: &Disposing, status: &str) -> bool {
  child_blocks(s).iter().any(|b| b["type"] == "compaction" && b["status"] == status)
}

#[tokio::test(flavor = "multi_thread")]
async fn guidance_during_compaction_queues_and_delivers_after_compaction_finishes() {
  let fake = fake_or_skip!();
  for (agent, mode) in [("codex", "codex"), ("claude", "claude"), ("antigravity", "agy"), ("fx", "fx")] {
    let mut h = Harness::new(&fake, json!({}));
    let mut settings = fake.setting_as("fake", json!({}));
    settings[agent] = fake.setting_as(
      agent,
      json!({ "env": { "FAKE_STEERING": mode, "FAKE_AGENT_VERSION": "1.5.12", "FAKE_SLOW_STEP_MS": "40" } }),
    )[agent]
      .clone();
    h.deps.registry = Arc::new(acpira_host::acp::agents::registry::AgentRegistry::new(&settings));
    let roster = worker(h.dir.path(), agent).await;
    let s = Disposing(h.session("/tmp"));
    s.start().await;
    let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", "slow compacting")).await);
    let thread = thread_of(&sent);
    until(|| child_compaction_status(&s, "in_progress"), 5000).await;

    let (ok1, r1) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..send_off("", "first shift") }).await);
    assert!(ok1 && r1.contains("Guidance queued") && r1.contains("compacting"), "{mode}: {r1}");
    let (ok2, r2) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..send_off("", "second shift") }).await);
    assert!(ok2 && r2.contains("Guidance queued") && r2.contains("compacting"), "{mode}: {r2}");

    let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "") }).await);
    assert!(ok, "{mode}: {reply}");
    assert!(reply.contains("steered:second shift"), "{mode}: {reply}");
    assert!(!reply.contains("queued guidance was not delivered"), "{mode}: {reply}");

    let blocks = child_blocks(&s);
    // `relay_reply` returns only the last text block, while agy's second steer splits the first reply into an earlier
    // text block; inspect all text blocks to verify both steers were processed in order.
    let all_text: String = blocks
      .iter()
      .filter(|b| b["type"] == "text")
      .filter_map(|b| b["markdown"].as_str())
      .collect::<Vec<_>>()
      .join("\n");
    let first_reply = all_text.find("steered:first shift").unwrap_or_else(|| panic!("{mode}: missing first reply in {all_text:?}"));
    let second_reply = all_text.find("steered:second shift").unwrap_or_else(|| panic!("{mode}: missing second reply in {all_text:?}"));
    assert!(first_reply < second_reply, "{mode}: expected first reply before second in {all_text:?}");
    let comp_at = blocks.iter().position(|b| b["type"] == "compaction" && b["status"] == "completed").expect("compaction completed without aborting");
    let first_at = blocks.iter().position(|b| b["type"] == "steer" && b["text"] == "first shift").expect("first steer recorded");
    let second_at = blocks.iter().position(|b| b["type"] == "steer" && b["text"] == "second shift").expect("second steer recorded");
    assert!(comp_at < first_at && first_at < second_at, "{mode}: expected compaction < first < second, got {comp_at}, {first_at}, {second_at}");
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn guidance_with_wait_during_compaction_queues_and_returns_steered_reply() {
  let fake = fake_or_skip!();
  let mut h = Harness::new(&fake, json!({}));
  let mut settings = fake.setting_as("fake", json!({}));
  settings["codex"] = fake.setting_as("codex", json!({ "env": { "FAKE_STEERING": "codex", "FAKE_SLOW_STEP_MS": "40" } }))["codex"].clone();
  h.deps.registry = Arc::new(acpira_host::acp::agents::registry::AgentRegistry::new(&settings));
  let roster = worker(h.dir.path(), "codex").await;
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", "slow compacting")).await);
  let thread = thread_of(&sent);
  until(|| child_compaction_status(&s, "in_progress"), 5000).await;

  let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "move heavy work to pc") }).await);
  assert!(ok && reply.contains("steered:move heavy work to pc"), "{reply}");
  assert!(child_compaction_status(&s, "completed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn guidance_queued_during_compaction_reports_note_when_not_taken() {
  let fake = fake_or_skip!();
  let h = Harness::for_agent(&fake, "fake", json!({ "env": { "FAKE_STEERING": "idle", "FAKE_SLOW_STEP_MS": "40" } }));
  let roster = worker(h.dir.path(), "fake").await;
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", "slow compacting")).await);
  let thread = thread_of(&sent);
  until(|| child_compaction_status(&s, "in_progress"), 5000).await;

  let (ok, queued) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..send_off("", "missed guidance") }).await);
  assert!(ok && queued.contains("Guidance queued"), "{queued}");

  let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "") }).await);
  assert!(ok && reply.contains("queued guidance was not delivered"), "{reply}");
  assert!(child_compaction_status(&s, "completed"));
  assert!(!child_blocks(&s).iter().any(|b| b["type"] == "steer" && b["text"] == "missed guidance"));
}

#[tokio::test(flavor = "multi_thread")]
async fn agy_guidance_during_permission_card_or_bounce_queues_and_delivers_after_approval() {
  let fake = fake_or_skip!();
  for prompt_text in ["slow perm", "slow perm bounce"] {
    let mut h = Harness::new(&fake, json!({}));
    let mut settings = fake.setting_as("fake", json!({}));
    settings["antigravity"] = fake.setting_as(
      "antigravity",
      json!({ "env": { "FAKE_STEERING": "agy", "FAKE_AGENT_VERSION": "1.5.12", "FAKE_SLOW_STEP_MS": "30" } }),
    )["antigravity"]
      .clone();
    h.deps.registry = Arc::new(acpira_host::acp::agents::registry::AgentRegistry::new(&settings));
    let roster = worker(h.dir.path(), "antigravity").await;
    let s = Disposing(h.session("/tmp"));
    s.start().await;
    let (_, sent) = last_text(&run(&s, &roster, 0, send_off("worker", prompt_text)).await);
    let thread = thread_of(&sent);
    let perm_block = |s: &Disposing| {
      child_blocks(s).into_iter().find(|b| b["type"] == "permission").and_then(|b| b["id"].as_str().map(str::to_owned))
    };
    if prompt_text.contains("bounce") {
      until(|| child_blocks(&s).iter().any(|b| b["type"] == "tool_call" && b["id"] == "agy-perm"), 5000).await;
    } else {
      until(|| perm_block(&s).is_some(), 5000).await;
    }

    let (ok, queued) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..send_off("", "after approval") }).await);
    assert!(ok && queued.contains("Guidance queued") && queued.contains("waiting for an answer"), "{prompt_text}: {queued}");

    until(|| perm_block(&s).is_some(), 5000).await;
    let block_id = perm_block(&s).expect("permission block open");
    s.resolve_permission(&block_id, "allow");

    let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "") }).await);
    assert!(ok && reply.contains("steered:after approval"), "{prompt_text}: {reply}");
    assert!(child_blocks(&s).iter().any(|b| b["type"] == "steer" && b["text"] == "after approval"), "{prompt_text}");
  }
}
