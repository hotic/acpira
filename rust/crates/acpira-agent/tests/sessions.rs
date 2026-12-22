//! Sessions on disk: a turn's history, controls and request records survive the agent process, and come back through
//! `session/list`, `session/resume` (no replay) and `session/load` (replayed as updates)
#![allow(clippy::unwrap_used, clippy::panic, reason = "test code")]

mod support;

use serde_json::{Value, json};

use acpira_agent::mock::{self, MockModel};
use support::Harness;

async fn prompt(h: &Harness, sid: &str, text: &str) -> Value {
  h.conn.request("session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": text }] })).await.unwrap()
}

fn events(h: &Harness, sid: &str) -> Vec<Value> {
  let file = h.home().join("agent").join("sessions").join(format!("{sid}.jsonl"));
  std::fs::read_to_string(file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

/// End the agent process and start another on the same data root and project
async fn reopen(h: Harness) -> Harness {
  let Harness { conn, home, cwd, .. } = h;
  drop(conn);
  Harness::start_in(home, cwd).await
}

#[tokio::test]
async fn a_session_comes_back_after_the_agent_restarts() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id": "m1" }, { "id": "m2" }]));
  std::fs::write(h.cwd().join("a.txt"), "alpha\n").unwrap();
  // A session that never got a prompt leaves no file and no list entry
  h.new_session().await;
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::tools(&[("c1", "read", json!({ "path": "a.txt" }))]));
  server.push(mock::text("It says alpha."));
  assert_eq!(prompt(&h, &sid, "what is in a.txt").await["stopReason"], "end_turn");
  let first = server.requests()[1].body["messages"].clone();

  // One request record per model call, each with the prompt it was built from and the model's usage
  let evs = events(&h, &sid);
  assert_eq!(evs[0]["type"], "session");
  let reqs: Vec<&Value> = evs.iter().filter(|e| e["type"] == "request").collect();
  assert_eq!(reqs.len(), 2);
  assert_eq!(reqs[0]["model"], "mock/m1");
  assert_eq!(reqs[0]["usage"]["input"], 100);
  assert!(reqs[0]["prompt"]["digest"].as_str().unwrap().len() == 12);
  assert!(evs.iter().all(|e| e["type"] != "view"), "nothing changed between the two calls");

  let h = reopen(h).await;
  let other = tempfile::tempdir().unwrap();
  let listed = h.conn.request("session/list", json!({ "cwd": h.cwd() })).await.unwrap();
  let sessions = listed["sessions"].as_array().unwrap();
  assert_eq!(sessions.len(), 1, "{listed}");
  assert_eq!(sessions[0]["sessionId"], sid);
  assert_eq!(sessions[0]["title"], "what is in a.txt");
  assert!(listed.get("nextCursor").is_none());
  let elsewhere = h.conn.request("session/list", json!({ "cwd": other.path() })).await.unwrap();
  assert_eq!(elsewhere["sessions"], json!([]));

  // Resume brings the controls back without replaying anything
  let resumed = h.conn.request("session/resume", json!({ "sessionId": sid, "cwd": h.cwd(), "mcpServers": [] })).await.unwrap();
  let model = resumed["configOptions"].as_array().unwrap().iter().find(|o| o["id"] == "model").unwrap().clone();
  assert_eq!(model["currentValue"], "mock/m1");
  // Only the session's commands are announced, as on session/new
  assert!(h.updates().iter().all(|u| u["sessionUpdate"] == "available_commands_update"), "{:?}", h.updates());

  // The follow-up's request carries the earlier history byte for byte, and a model switch is a view change
  h.conn.request("session/set_config_option", json!({ "sessionId": sid, "configId": "model", "value": "mock/m2" })).await.unwrap();
  server.push(mock::text("Still alpha."));
  assert_eq!(prompt(&h, &sid, "and now?").await["stopReason"], "end_turn");
  let third = server.requests()[2].body["messages"].clone();
  let (a, b) = (first.as_array().unwrap(), third.as_array().unwrap());
  assert!(b.len() > a.len());
  for (x, y) in a.iter().zip(b) {
    assert_eq!(x.to_string(), y.to_string(), "the reopened history differs from the original");
  }
  // The new process starts without a previous view, so the switch shows as a fresh request with the new model
  let reqs: Vec<Value> = events(&h, &sid).into_iter().filter(|e| e["type"] == "request").collect();
  assert_eq!(reqs.len(), 3);
  assert_eq!(reqs[2]["model"], "mock/m2");

  // Load replays the transcript: both prompts, the tool call with its result, the answers
  let h = reopen(h).await;
  h.conn.request("session/load", json!({ "sessionId": sid, "cwd": h.cwd(), "mcpServers": [] })).await.unwrap();
  let ups = h.updates();
  let users: Vec<&str> = ups.iter().filter(|u| u["sessionUpdate"] == "user_message_chunk").map(|u| u["content"]["text"].as_str().unwrap()).collect();
  assert_eq!(users, ["what is in a.txt", "and now?"]);
  let said: String = ups.iter().filter(|u| u["sessionUpdate"] == "agent_message_chunk").map(|u| u["content"]["text"].as_str().unwrap()).collect();
  assert_eq!(said, "It says alpha.Still alpha.");
  assert!(ups.iter().any(|u| u["sessionUpdate"] == "tool_call"));
  assert!(ups.iter().any(|u| u["sessionUpdate"] == "tool_call_update" && u["status"] == "completed"));
  assert!(ups.iter().all(|u| u["sessionUpdate"] != "usage_update" || u.get("size").is_some()));

  let missing = h.conn.request("session/load", json!({ "sessionId": "nope", "cwd": h.cwd(), "mcpServers": [] })).await.unwrap_err();
  assert_eq!(missing.code, -32002);
}

#[tokio::test]
async fn a_view_change_is_recorded_when_the_model_switches_mid_session() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id": "m1" }, { "id": "m2" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::text("one"));
  prompt(&h, &sid, "first").await;
  h.conn.request("session/set_config_option", json!({ "sessionId": sid, "configId": "model", "value": "mock/m2" })).await.unwrap();
  server.push(mock::text("two"));
  prompt(&h, &sid, "second").await;
  let views: Vec<Value> = events(&h, &sid).into_iter().filter(|e| e["type"] == "view").collect();
  assert_eq!(views.len(), 1, "{views:?}");
  assert_eq!(views[0]["changed"], json!(["model"]));
  assert_eq!((views[0]["from"]["model"].clone(), views[0]["to"]["model"].clone()), (json!("mock/m1"), json!("mock/m2")));
}

#[tokio::test]
async fn a_catalogued_model_gets_its_window_and_a_priced_request_record() {
  let h = Harness::start().await;
  let server = MockModel::start();
  // A hand-entered id with no limits: the catalogue knows it by its normalized name
  h.providers(&server.base_url(), json!([{ "id": "Claude-Opus-4.6" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::text("ok"));
  prompt(&h, &sid, "hi").await;
  assert!(h.updates().iter().any(|u| u["sessionUpdate"] == "usage_update" && u["size"] == 1_000_000));
  // The catalogue's output limit is an estimate: it is not sent as max_tokens
  assert!(server.requests()[0].body.get("max_tokens").is_none());
  let req = events(&h, &sid).into_iter().find(|e| e["type"] == "request").unwrap();
  assert!(req["cost"].as_f64().is_some_and(|c| c > 0.0), "{req}");
}

/// The main source `mock` and a second one, `fast`, each on its own scripted server; `fast_model` as the settings page
/// writes it
fn two_sources(h: &Harness, main: &MockModel, fast: &MockModel, fast_model: &str) {
  let source = |id: &str, url: String, model: &str| json!({ "id": id, "name": id, "baseUrl": url, "models": [{ "id": model }] });
  std::fs::write(
    h.home().join("providers.json"),
    json!({ "version": 1, "fastModel": fast_model, "providers": [source("mock", main.base_url(), "m1"), source("fast", fast.base_url(), "f1")] }).to_string(),
  )
  .unwrap();
  std::fs::write(h.home().join("secrets.json"), json!({ "acpira.provider.mock": "sk-main", "acpira.provider.fast": "sk-fast" }).to_string()).unwrap();
}

/// Wait for the background title call to be logged
async fn title_event(h: &Harness, sid: &str) -> Value {
  for _ in 0..200 {
    if let Some(e) = events(h, sid).into_iter().find(|e| e["type"] == "title") {
      return e;
    }
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
  }
  panic!("no title event");
}

#[tokio::test]
async fn the_fast_model_names_a_session_once_from_its_first_prompt() {
  let h = Harness::start().await;
  let (main, fast) = (MockModel::start(), MockModel::start());
  two_sources(&h, &main, &fast, "fast/f1");
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  fast.push(mock::text("Title: \"Fix the build.\""));
  main.push(mock::text("Done."));
  assert_eq!(prompt(&h, &sid, "the build fails on Windows, please fix it").await["stopReason"], "end_turn");
  let ev = title_event(&h, &sid).await;
  assert_eq!((ev["title"].as_str(), ev["model"].as_str(), ev["usage"]["output"].as_u64()), (Some("Fix the build"), Some("fast/f1"), Some(10)));
  assert!(h.updates().iter().any(|u| u == &json!({ "sessionUpdate": "session_info_update", "title": "Fix the build" })));

  // One small call of its own: the fast source's key, no tools, thinking off, only the prompt's text
  let req = &fast.requests()[0];
  assert_eq!(req.header("authorization"), Some("Bearer sk-fast"));
  assert_eq!(req.body["model"], "f1");
  assert!(req.body.get("tools").is_none_or(|t| t.as_array().is_some_and(|a| a.is_empty())), "{}", req.body);
  assert_eq!(req.body["messages"][1], json!({ "role": "user", "content": "the build fails on Windows, please fix it" }));
  assert_eq!(main.requests().len(), 1, "the turn's own requests are untouched");

  // A later prompt never renames the session
  main.push(mock::text("Again."));
  prompt(&h, &sid, "and the tests too").await;
  assert_eq!(fast.requests().len(), 1);

  // The title outlives the process: the listing shows it and a load replays it
  let h = reopen(h).await;
  let listed = h.conn.request("session/list", json!({ "cwd": h.cwd() })).await.unwrap();
  assert_eq!(listed["sessions"][0]["title"], "Fix the build");
  h.conn.request("session/load", json!({ "sessionId": sid, "cwd": h.cwd(), "mcpServers": [] })).await.unwrap();
  assert!(h.updates().iter().any(|u| u["sessionUpdate"] == "session_info_update" && u["title"] == "Fix the build"));
}

#[tokio::test]
async fn with_no_fast_model_picked_the_cheapest_catalogued_one_names_the_session() {
  let h = Harness::start().await;
  let (main, fast) = (MockModel::start(), MockModel::start());
  // Nothing on the settings page: of the two callable sources, only the second's model has a catalogue price
  let source = |id: &str, url: String, model: &str| json!({ "id": id, "name": id, "baseUrl": url, "models": [{ "id": model }] });
  std::fs::write(
    h.home().join("providers.json"),
    json!({ "version": 1, "providers": [source("mock", main.base_url(), "m1"), source("fast", fast.base_url(), "deepseek-v4-flash")] }).to_string(),
  )
  .unwrap();
  std::fs::write(h.home().join("secrets.json"), json!({ "acpira.provider.mock": "sk-main", "acpira.provider.fast": "sk-fast" }).to_string()).unwrap();
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  fast.push(mock::text("Fix the build"));
  main.push(mock::text("Done."));
  prompt(&h, &sid, "the build fails on Windows, please fix it").await;
  let ev = title_event(&h, &sid).await;
  assert_eq!((ev["title"].as_str(), ev["model"].as_str()), (Some("Fix the build"), Some("fast/deepseek-v4-flash")));
  assert_eq!(main.requests().len(), 1);
}

#[tokio::test]
async fn with_the_fast_model_off_the_session_keeps_its_prompt_title() {
  let h = Harness::start().await;
  let (main, fast) = (MockModel::start(), MockModel::start());
  two_sources(&h, &main, &fast, "off");
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  main.push(mock::text("Done."));
  prompt(&h, &sid, "the build fails").await;
  assert!(fast.requests().is_empty());
  assert!(h.updates().iter().all(|u| u["sessionUpdate"] != "session_info_update"));
  assert!(events(&h, &sid).iter().all(|e| e["type"] != "title"));
  let listed = h.conn.request("session/list", json!({ "cwd": h.cwd() })).await.unwrap();
  assert_eq!(listed["sessions"][0]["title"], "the build fails");
}

async fn named_prompt(h: &Harness, sid: &str, turn: &str, text: &str) -> Value {
  let params = json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": text }], "_meta": { "acpira/turn": turn } });
  h.conn.request("session/prompt", params).await.unwrap()
}

#[tokio::test]
async fn a_rewind_takes_the_conversation_back_to_before_a_named_turn() {
  let h = Harness::start().await;
  let init = h.conn.request("initialize", json!({ "protocolVersion": 1, "clientCapabilities": {} })).await.unwrap();
  assert_eq!(init["_meta"]["acpira/rewind"]["supported"], true);
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id": "m1" }]));
  std::fs::write(h.cwd().join("a.txt"), "alpha\n").unwrap();
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::text("one"));
  named_prompt(&h, &sid, "t1", "first message").await;
  server.push(mock::tools(&[("c1", "read", json!({ "path": "a.txt" }))]));
  server.push(mock::text("read it"));
  named_prompt(&h, &sid, "t2", "the wrong message").await;
  // A prompt the client did not name leaves no mark to rewind to
  server.push(mock::text("unnamed"));
  prompt(&h, &sid, "unnamed").await;

  let unknown = h.conn.request("_session/rewind", json!({ "sessionId": sid, "turnId": "t9" })).await.unwrap_err();
  assert_eq!(unknown.code, -32602);
  // A dry run changes nothing
  let before = events(&h, &sid).len();
  h.conn.request("_session/rewind", json!({ "sessionId": sid, "turnId": "t2", "dryRun": true })).await.unwrap();
  assert_eq!(events(&h, &sid).len(), before);

  h.conn.request("_session/rewind", json!({ "sessionId": sid, "turnId": "t2" })).await.unwrap();
  // The cut turns' request records stay; their messages, updates and marks go
  let evs = events(&h, &sid);
  assert_eq!(evs.iter().filter(|e| e["type"] == "request").count(), 4);
  assert_eq!(evs.iter().filter(|e| e["type"] == "mark").count(), 1);
  assert!(!evs.iter().any(|e| e.to_string().contains("the wrong message") && e["type"] != "request"));

  server.push(mock::text("better"));
  named_prompt(&h, &sid, "t3", "the right message").await;
  let sent = server.requests().last().unwrap().body["messages"].to_string();
  assert!(sent.contains("first message") && sent.contains("one") && sent.contains("the right message"), "{sent}");
  assert!(!sent.contains("the wrong message") && !sent.contains("read it") && !sent.contains("unnamed"), "{sent}");

  // A reopened session sees the same shorter conversation, in its view and its replay
  let h = reopen(h).await;
  h.conn.request("session/load", json!({ "sessionId": sid, "cwd": h.cwd(), "mcpServers": [] })).await.unwrap();
  let ups = h.updates();
  let users: Vec<&str> = ups.iter().filter(|u| u["sessionUpdate"] == "user_message_chunk").map(|u| u["content"]["text"].as_str().unwrap()).collect();
  assert_eq!(users, ["first message", "the right message"]);
  server.push(mock::text("still here"));
  prompt(&h, &sid, "again").await;
  let sent = server.requests().last().unwrap().body["messages"].to_string();
  assert!(sent.contains("the right message") && !sent.contains("the wrong message"), "{sent}");
}

#[tokio::test]
async fn a_rewind_takes_the_goal_back_to_how_it_stood_without_refunding_or_restarting_it() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id": "m1" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::text("on it"));
  named_prompt(&h, &sid, "t1", "/goal make a.txt say beta").await;
  // The next turn meets the goal
  server.push(mock::tools(&[("c1", "update_goal", json!({ "status": "complete" }))])).push(mock::text("done"));
  named_prompt(&h, &sid, "t2", "/goal continue").await;
  let goal_of = |r: &Value| r["_meta"]["goal"].clone();

  // Back to before the turn that met it: the goal is unfinished again, paused rather than running, its tokens kept
  let r = h.conn.request("_session/rewind", json!({ "sessionId": sid, "turnId": "t2" })).await.unwrap();
  let g = goal_of(&r);
  assert_eq!((g["objective"].as_str(), g["status"].as_str()), (Some("make a.txt say beta"), Some("paused")), "{r}");
  // 110 when t2 started; t2's first call counted too, the one after the goal was met did not
  assert_eq!(g["tokensUsed"], 220, "the spending stays spent: {r}");
  // Back to before the turn that set it: no goal
  let r = h.conn.request("_session/rewind", json!({ "sessionId": sid, "turnId": "t1" })).await.unwrap();
  assert_eq!(goal_of(&r), Value::Null, "{r}");
  // A reopen reads the same from the log
  let h = reopen(h).await;
  h.conn.request("session/load", json!({ "sessionId": sid, "cwd": h.cwd(), "mcpServers": [] })).await.unwrap();
  assert!(!h.updates().iter().any(|u| u["_meta"]["goal"].is_object()), "{:?}", h.updates());
}

#[tokio::test]
async fn a_resumed_session_reports_its_context_before_its_next_call() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id": "m1", "context": 64000 }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::Reply::Sse(vec![mock::delta(json!({ "role": "assistant", "content": "done" })), mock::finish("stop"), mock::usage(3000, 10, 0)]));
  prompt(&h, &sid, "first task").await;
  // Another process opens it, as after an engine restart or an idle release: no call yet, the restored history
  // stands for it at the figure the ring still shows
  let h = Harness::start_in(h.home, h.cwd).await;
  h.conn.request("session/resume", json!({ "sessionId": sid, "cwd": h.cwd(), "mcpServers": [] })).await.unwrap();
  let r = h.conn.request("_acpira/context", json!({ "sessionId": sid, "detail": true })).await.unwrap();
  let report = &r["report"];
  assert_eq!(report["estimated"], true, "{r}");
  assert_eq!(report["used"], 3010, "{r}");
  let cats: Vec<&str> = report["categories"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
  assert!(cats.contains(&"system") && cats.contains(&"chat"), "{cats:?}");
  assert_eq!(server.requests().len(), 1, "no model call is made for it");
}

#[tokio::test]
async fn moving_a_session_to_another_folder_recomposes_its_system_prompt_for_that_folder() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id": "m1" }]));
  let old_dir = h.cwd().to_path_buf();
  std::fs::write(old_dir.join("AGENTS.md"), "Old repo rule.\n").unwrap();
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::text("in old"));
  prompt(&h, &sid, "where are we?").await;
  let sys0 = server.requests()[0].body["messages"][0]["content"].as_str().unwrap().to_owned();
  assert!(sys0.contains(&format!("Session folder: {}", old_dir.display())) && sys0.contains("Old repo rule."), "{sys0}");

  // Reopened in another project folder (`moveSession`), the system prompt drops the old folder and its AGENTS.md
  let new_dir = tempfile::tempdir().unwrap();
  std::fs::write(new_dir.path().join("AGENTS.md"), "New repo rule.\n").unwrap();
  h.conn.request("session/resume", json!({ "sessionId": sid, "cwd": new_dir.path(), "mcpServers": [] })).await.unwrap();
  server.push(mock::text("in new"));
  prompt(&h, &sid, "and now?").await;
  let sys1 = server.requests()[1].body["messages"][0]["content"].as_str().unwrap().to_owned();
  assert!(sys1.contains(&format!("Session folder: {}", new_dir.path().display())) && sys1.contains("New repo rule."), "{sys1}");
  assert!(!sys1.contains(&old_dir.display().to_string()) && !sys1.contains("Old repo rule."), "{sys1}");

  // A later reopen in that same destination folder keeps the newly recorded prompt without recomposing again
  let prompts_before = events(&h, &sid).into_iter().filter(|e| e["type"] == "prompt").count();
  let h = reopen(h).await;
  h.conn.request("session/resume", json!({ "sessionId": sid, "cwd": new_dir.path(), "mcpServers": [] })).await.unwrap();
  server.push(mock::text("still new"));
  prompt(&h, &sid, "still here?").await;
  let prompts_after = events(&h, &sid).into_iter().filter(|e| e["type"] == "prompt").count();
  assert_eq!(prompts_after, prompts_before);
}

#[tokio::test]
async fn native_fork_is_independent_reopenable_and_cuts_before_an_unnamed_turn() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id":"m1" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  server.push(mock::text("parent answer"));
  named_prompt(&h, &sid, "before", "parent question").await;
  server.push(mock::text("after answer"));
  prompt(&h, &sid, "after question").await;
  let original = events(&h, &sid);
  let req = |turn: &str| json!({"sessionId":sid, "cwd":h.cwd(), "mcpServers":[], "_meta":{"acpira/fork":{"version":1,"turnId":turn}}});
  assert!(h.conn.request("session/fork", req("missing")).await.is_err());
  let whole = json!({"sessionId":sid, "cwd":h.cwd(), "mcpServers":[]});
  let mut unsupported = whole.clone();
  unsupported["_meta"] = json!({"jetbrains":{"air":{"fork":{"version":1,"messageId":"m1"}}}});
  assert!(h.conn.request("session/fork", unsupported).await.is_err());
  let tail = h.conn.request("session/fork", whole).await.unwrap();
  assert!(events(&h, tail["sessionId"].as_str().unwrap()).iter().any(|e| e["item"].to_string().contains("after answer")));
  let branch = h.conn.request("session/fork", req("before")).await.unwrap();
  let child = branch["sessionId"].as_str().unwrap();
  assert_ne!(child, sid);
  let log = events(&h, child);
  assert_eq!(log[0]["id"], child);
  assert_eq!(log[0]["cacheKey"], sid);
  assert!(!log.iter().any(|e| matches!(e["type"].as_str(), Some("request" | "goal" | "title"))));
  let h = reopen(h).await;
  h.conn.request("session/resume", json!({"sessionId":child,"cwd":h.cwd(),"mcpServers":[]})).await.unwrap();
  server.push(mock::text("branch answer"));
  named_prompt(&h, child, "child", "branch question").await;
  let messages = server.requests().last().unwrap().body["messages"].to_string();
  assert!(messages.contains("parent answer") && messages.contains("branch question"));
  assert!(!messages.contains("after question") && !messages.contains("after answer"));
  h.conn.request("_session/rewind", json!({"sessionId":child,"turnId":"child"})).await.unwrap();
  let cut = json!({"sessionId":child,"cwd":h.cwd(),"_meta":{"acpira/fork":{"version":1,"turnId":"child"}}});
  assert!(h.conn.request("session/fork", cut).await.is_err());
  assert_eq!(original, events(&h, &sid));
}
