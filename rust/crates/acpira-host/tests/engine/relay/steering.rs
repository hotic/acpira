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
