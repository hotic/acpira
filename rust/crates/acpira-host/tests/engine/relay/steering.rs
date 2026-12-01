//! Guidance from the caller reaches the child's own CLI and stays in its original round.

use super::*;

async fn steer_round(agent: &str, mode: &str, expected: &str) {
  let fake = fake_or_skip!();
  // The caller has no steering capability. Only the child's handshake and dialect count.
  let mut h = Harness::new(&fake, json!({}));
  let mut settings = fake.setting_as("fake", json!({}));
  settings[agent] = fake.setting_as(agent, json!({ "env": { "FAKE_STEERING": mode, "FAKE_AGENT_VERSION": "1.5.12" } }))[agent].clone();
  h.deps.registry = Arc::new(acpira_host::acp::agents::registry::AgentRegistry::new(&settings));
  let roster = Arc::new(Roster::new(h.dir.path()));
  roster.save(&json!([{ "name": "Worker", "agent": agent, "mode": "work", "when": "edits" }])).await.unwrap();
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
async fn a_late_codex_steer_keeps_its_round_until_the_detached_reply() {
  steer_round("codex", "codex-late", "detached:also check the door").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_steer_is_never_acknowledged_or_replayed() {
  let fake = fake_or_skip!();
  for (mode, reason) in [("idle", "no longer taking guidance"), ("fail", "refused by fixture")] {
    let h = Harness::new(&fake, json!({ "env": { "FAKE_STEERING": mode } }));
    let roster = roster(h.dir.path()).await;
    let s = Disposing(h.session("/tmp"));
    s.start().await;
    let (_, sent) = last_text(&run(&s, &roster, 0, send_off("fake-worker", "slow")).await);
    let thread = thread_of(&sent);
    let (ok, refusal) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..send_off("", "check again") }).await);
    assert!(!ok && refusal.contains(reason), "{refusal}");
    let (ok, reply) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "") }).await);
    assert!(ok && reply.contains("49") && !reply.contains("check again"), "{reply}");
    let list = nodes(&s);
    assert_eq!(list.len(), 1);
    let turns = s.subagent_transcript(list[0]["id"].as_str().unwrap()).unwrap().0;
    assert!(!turns.0.get().contains("check again"));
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
