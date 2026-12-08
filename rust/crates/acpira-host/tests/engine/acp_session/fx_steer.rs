use super::*;

fn fx(fake: &FakeAgent) -> Harness {
  Harness::for_agent(fake, "fx", json!({ "env": { "FAKE_STEERING": "fx", "FAKE_SLOW_STEP_MS": "15" } }))
}

fn user_prompts(vw: &Value) -> Vec<Value> {
  vw["turns"].as_array().unwrap().iter().filter(|t| t["role"] == "user").map(|t| t["text"].clone()).collect()
}

fn steer_texts(turn: &Value) -> Vec<&str> {
  turn["blocks"].as_array().unwrap().iter().filter(|b| b["type"] == "steer").filter_map(|b| b["text"].as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_fx_steer_is_a_marked_prompt_absorbed_into_the_running_turn() {
  let fake = fake_or_skip!();
  let s = started(&fx(&fake), "/tmp").await;
  assert_eq!(view(&s)["canSteer"], true);
  let running = spawn_prompt(&s, "slow");
  until(|| agent_text(&view(&s)["turns"][1]).contains("2 "), 5000).await;
  s.steer_prompt("focus on the tests".into(), vec![]).await.unwrap();
  until(|| agent_text(&view(&s)["turns"][1]).contains("steered:focus on the tests"), 5000).await;
  running.await.unwrap();
  until(|| !s.is_running(), 5000).await;
  let vw = view(&s);
  assert_eq!(steer_texts(&vw["turns"][1]), ["focus on the tests"]);
  // fx echoes the delivered steer as a user chunk; it must not become a second user turn.
  assert_eq!(user_prompts(&vw), [json!("slow")]);
  assert!(vw["queued"].is_null());
  expect_match(&vw["turns"][1], json!({ "stop": "end_turn" }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_fx_steer_refused_at_the_turn_boundary_becomes_the_next_prompt() {
  let fake = fake_or_skip!();
  let s = started(&fx(&fake), "/tmp").await;
  let running = spawn_prompt(&s, "slow");
  until(|| agent_text(&view(&s)["turns"][1]).contains("2 "), 5000).await;
  s.steer_prompt("late".into(), vec![]).await.unwrap();
  running.await.unwrap();
  until(|| !s.is_running() && user_prompts(&view(&s)).len() == 2, 5000).await;
  let vw = view(&s);
  assert_eq!(user_prompts(&vw), [json!("slow"), json!("late")]);
  assert!(steer_texts(&vw["turns"][1]).is_empty());
  assert!(vw["queued"].is_null());
  expect_match(&vw["turns"][1], json!({ "stop": "end_turn" }));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_fx_turn_sends_an_untaken_steer_as_the_next_prompt() {
  let fake = fake_or_skip!();
  let s = started(&fx(&fake), "/tmp").await;
  let running = spawn_prompt(&s, "slow tool");
  until(|| agent_blocks(&view(&s)).iter().any(|b| b["type"] == "tool_call"), 5000).await;
  s.steer_prompt("redo it".into(), vec![]).await.unwrap();
  until(|| steer_texts(&view(&s)["turns"][1]) == ["redo it"], 5000).await;
  s.cancel().await;
  running.await.unwrap();
  until(|| !s.is_running() && user_prompts(&view(&s)).len() == 2, 5000).await;
  let vw = view(&s);
  assert!(vw["queued"].is_null());
  assert_eq!(user_prompts(&vw), [json!("slow tool"), json!("redo it")]);
  assert!(steer_texts(&vw["turns"][1]).is_empty());
  expect_match(&vw["turns"][1], json!({ "stop": "cancelled" }));
  expect_match(&vw["turns"][3], json!({ "stop": "end_turn" }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_fx_steer_with_an_attachment_waits_as_a_follow_up() {
  let fake = fake_or_skip!();
  let s = started(&fx(&fake), "/tmp").await;
  let running = spawn_prompt(&s, "slow");
  until(|| agent_text(&view(&s)["turns"][1]).contains("2 "), 5000).await;
  s.prompt("with attachment".into(), drafts(json!([{ "kind": "text", "name": "note.txt", "text": "context" }])), false, None, None).await;
  let row = view(&s)["queued"][0].clone();
  s.steer_queued(row["id"].as_str().unwrap()).await.unwrap();
  let vw = view(&s);
  expect_match(&vw["queued"], json!([{ "id": row["id"], "text": "with attachment" }]));
  assert!(steer_texts(&vw["turns"][1]).is_empty());
  s.cancel().await;
  running.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_fx_steer_that_starts_a_native_turn_counts_both_replies() {
  let fake = fake_or_skip!();
  let s = started(&fx(&fake), "/tmp").await;
  let running = spawn_prompt(&s, "fx finished");
  until(|| agent_text(&view(&s)["turns"][1]).contains("first reply"), 5000).await;
  s.steer_prompt("follow up".into(), vec![]).await.unwrap();
  running.await.unwrap();
  let vw = view(&s);
  assert!(agent_text(&vw["turns"][1]).contains("second reply"));
  expect_match(&vw["turns"][1]["usage"], json!({ "input": 220, "output": 12, "cachedRead": 170 }));
}
