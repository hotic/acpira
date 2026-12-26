//! Whole turns against the scripted model: streaming, tools with permission cards, rejection, cancellation, the output
//! budget, and a byte-stable request prefix between calls
#![allow(clippy::unwrap_used, clippy::string_slice, reason = "test code")]

mod support;

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use acpira_agent::mock::{self, MockModel, Reply};
use support::{Answer, Harness};

async fn setup(models: Value) -> (Harness, MockModel, String) {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers(&server.base_url(), models);
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  (h, server, sid)
}

async fn prompt(h: &Harness, sid: &str, text: &str) -> Value {
  h.conn.request("session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": text }] })).await.unwrap()
}

/// Every request's messages start with the previous request's messages, byte for byte
fn assert_prefix_stable(server: &MockModel) {
  let reqs = server.requests();
  for pair in reqs.windows(2) {
    let (a, b) = (pair[0].body["messages"].as_array().unwrap(), pair[1].body["messages"].as_array().unwrap());
    assert!(b.len() > a.len(), "a later request grows the history");
    for (x, y) in a.iter().zip(b) {
      assert_eq!(x.to_string(), y.to_string(), "the prefix changed between two requests");
    }
    assert_eq!(pair[0].body["tools"].to_string(), pair[1].body["tools"].to_string());
  }
}

#[tokio::test]
async fn a_plain_answer_streams_and_reports_usage() {
  let (h, server, sid) = setup(json!([{ "id": "m1", "context": 64000 }])).await;
  server.push(mock::text("Hello from mock"));
  let r = prompt(&h, &sid, "hi").await;
  assert_eq!(r["stopReason"], "end_turn");
  assert_eq!(r["usage"]["inputTokens"], 100);
  assert_eq!(r["_meta"]["usage"]["modelCalls"], 1);
  let ups = h.updates();
  let text: String = ups.iter().filter(|u| u["sessionUpdate"] == "agent_message_chunk").map(|u| u["content"]["text"].as_str().unwrap()).collect();
  assert_eq!(text, "Hello from mock");
  assert!(ups.iter().any(|u| u["sessionUpdate"] == "usage_update" && u["size"] == 64000));
  let req = &server.requests()[0];
  assert_eq!(req.body["model"], "m1");
  assert!(req.body["messages"][0]["content"].as_str().unwrap().contains("Acpira"));
  assert_eq!(req.body["messages"][1], json!({ "role": "user", "content": "hi" }));
}

#[tokio::test]
async fn a_zero_prompt_count_is_estimated_from_the_request_and_marked() {
  // A gateway's streamed usage with every prompt count at 0 (seen on a MiniMax route, 2026-10-11)
  let (h, server, sid) = setup(json!([{ "id": "m1", "context": 64000 }])).await;
  server.push(Reply::Sse(vec![mock::delta(json!({ "role": "assistant", "content": "ok" })), mock::finish("stop"), mock::usage(0, 2, 0)]));
  let r = prompt(&h, &sid, "hi").await;
  let input = r["usage"]["inputTokens"].as_u64().unwrap();
  // The system prompt and the tool schemas alone are well over a thousand tokens
  assert!(input > 1000, "estimated input {input}");
  assert!(h.updates().iter().any(|u| u["sessionUpdate"] == "usage_update" && u["used"] == input + 2));
  let log = std::fs::read_to_string(h.home().join("agent").join("sessions").join(format!("{sid}.jsonl"))).unwrap();
  let req: Value = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).find(|e| e["type"] == "request").unwrap();
  assert_eq!((req["usage"]["input"].as_u64(), &req["usage"]["inputEstimated"]), (Some(input), &json!(true)));

  // A real count is taken as it is, unmarked
  server.push(mock::text("again"));
  let r = prompt(&h, &sid, "hi").await;
  assert_eq!(r["usage"]["inputTokens"], 100, "usage is per turn");
  let log = std::fs::read_to_string(h.home().join("agent").join("sessions").join(format!("{sid}.jsonl"))).unwrap();
  let last: Value = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).rfind(|e| e["type"] == "request").unwrap();
  assert!(last["usage"].get("inputEstimated").is_none());
}

#[tokio::test]
async fn an_allowed_edit_changes_the_file_and_the_model_sees_the_result() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  std::fs::write(h.cwd().join("a.txt"), "hello world\n").unwrap();
  server.push(mock::tools(&[("call_1", "read", json!({ "path": "a.txt" }))]));
  server.push(mock::tools(&[("call_1", "edit", json!({ "path": "a.txt", "old_string": "world", "new_string": "there" }))]));
  server.push(mock::text("Done."));
  let r = prompt(&h, &sid, "change it").await;
  assert_eq!(r["stopReason"], "end_turn");
  assert_eq!(std::fs::read_to_string(h.cwd().join("a.txt")).unwrap(), "hello there\n");
  let perms = h.client.permissions.lock().clone();
  assert_eq!(perms.len(), 1, "only the edit asks");
  assert_eq!(perms[0]["toolCall"]["kind"], "edit");
  assert_eq!(perms[0]["toolCall"]["content"][0]["newText"], "hello there\n");
  // The model's reused call id still maps to two distinct ACP tool calls
  let ups = h.updates();
  let calls: Vec<&str> = ups.iter().filter(|u| u["sessionUpdate"] == "tool_call").map(|u| u["toolCallId"].as_str().unwrap()).collect();
  assert_eq!(calls, ["call-1", "call-2"]);
  assert!(ups.iter().any(|u| u["toolCallId"] == "call-2" && u["status"] == "completed" && u["content"][0]["type"] == "diff"));
  let reqs = server.requests();
  assert_eq!(reqs.len(), 3);
  let read_result = &reqs[1].body["messages"].as_array().unwrap().last().unwrap()["content"];
  assert!(read_result.as_str().unwrap().contains("1\thello world"), "{read_result}");
  assert_eq!(reqs[2].body["messages"].as_array().unwrap().last().unwrap()["content"], "Edited a.txt.");
  assert_prefix_stable(&server);
}

#[tokio::test]
async fn reading_an_image_file_shows_the_model_the_picture_when_it_takes_images() {
  use base64::Engine as _;
  // A PNG header of 2x2 pixels: the IHDR chunk is all the size is read from
  let png = [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".as_slice(), &2u32.to_be_bytes(), &2u32.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
  let data = base64::engine::general_purpose::STANDARD.encode(&png);
  for (input, sees) in [(json!(["text", "image"]), true), (json!(["text"]), false)] {
    let (h, server, sid) = setup(json!([{ "id": "m1", "input": input }])).await;
    std::fs::write(h.cwd().join("frame.png"), &png).unwrap();
    server.push(mock::tools(&[("c1", "read", json!({ "path": "frame.png" }))]));
    server.push(mock::text("A tiny frame."));
    assert_eq!(prompt(&h, &sid, "what is in the frame?").await["stopReason"], "end_turn");
    assert!(h.client.permissions.lock().is_empty(), "a read in the session folder asks nothing");

    let msgs = server.requests()[1].body["messages"].as_array().unwrap().clone();
    let tool = msgs.iter().position(|m| m["role"] == "tool").unwrap();
    let text = msgs[tool]["content"].as_str().unwrap();
    assert!(text.contains("PNG image, 2x2 pixels"), "{text}");
    if sees {
      // Chat takes text only in a tool message: the picture follows it as a user message
      assert_eq!(msgs[tool + 1]["content"][1]["image_url"]["url"], format!("data:image/png;base64,{data}"));
    } else {
      assert!(text.contains("does not accept images"), "{text}");
      assert_eq!(msgs.len(), tool + 1, "no picture for a text-only model");
    }
    // The card shows the picture either way, without the agent's own marks
    let done = h.updates().into_iter().find(|u| u["toolCallId"] == "call-1" && u["status"] == "completed").unwrap();
    assert_eq!(done["content"], json!([{ "type": "content", "content": { "type": "image", "data": data, "mimeType": "image/png", "uri": h.cwd().join("frame.png") } }]));
  }
}

#[tokio::test]
async fn a_rejected_command_ends_the_turn_and_never_runs() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  *h.client.answer.lock() = Answer::Reject;
  let marker = h.cwd().join("ran");
  server.push(mock::tools(&[("c1", "bash", json!({ "command": format!("touch {}", marker.display()) }))]));
  let r = prompt(&h, &sid, "run it").await;
  assert_eq!(r["stopReason"], "end_turn");
  assert!(!marker.exists());
  assert_eq!(server.requests().len(), 1, "no model call after a rejection");
  assert!(h.updates().iter().any(|u| u["toolCallId"] == "call-1" && u["status"] == "failed"));
  // The next turn's history answers the rejected call
  server.push(mock::text("ok"));
  prompt(&h, &sid, "never mind").await;
  let msgs = server.requests()[1].body["messages"].as_array().unwrap().clone();
  assert_eq!(msgs[3]["role"], "tool");
  assert!(msgs[3]["content"].as_str().unwrap().contains("rejected"));
  assert_prefix_stable(&server);
}

#[tokio::test]
async fn a_bad_tool_call_goes_back_to_the_model_with_its_arguments() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(Reply::Sse(vec![
    mock::delta(json!({ "tool_calls": [{ "index": 0, "id": "x", "function": { "name": "read", "arguments": "{\"path\": " } }] })),
    mock::finish("tool_calls"),
  ]));
  server.push(mock::tools(&[("y", "teleport", json!({}))]));
  server.push(mock::text("sorry"));
  prompt(&h, &sid, "go").await;
  let reqs = server.requests();
  let bad_json = reqs[1].body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_owned();
  assert!(bad_json.contains("not valid JSON") && bad_json.contains("{\"path\": "), "{bad_json}");
  let unknown = reqs[2].body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_owned();
  assert!(unknown.contains("Unknown tool \"teleport\"") && unknown.contains("read, write, edit, bash"), "{unknown}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_huge_command_output_reaches_the_model_as_a_preview_and_a_file() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(mock::tools(&[("c1", "bash", json!({ "command": "seq 1 6000" }))]));
  server.push(mock::text("counted"));
  prompt(&h, &sid, "count").await;
  let msgs = server.requests()[1].body["messages"].as_array().unwrap().clone();
  let result = msgs.last().unwrap()["content"].as_str().unwrap().to_owned();
  assert!(result.starts_with("1\n2\n") && result.contains("6000") && result.contains("lines omitted"), "{}", &result[..200]);
  let path = result.split("The full output is in ").nth(1).unwrap().split(';').next().unwrap();
  let saved = std::fs::read_to_string(path).unwrap();
  assert_eq!(saved.lines().count(), 6000);
  assert!(path.starts_with(&h.home().display().to_string()));
  // The reader's card got the whole stream
  let streamed: String = h
    .updates()
    .iter()
    .filter_map(|u| u.pointer("/_meta/terminal_output_delta/data").and_then(Value::as_str).map(str::to_owned))
    .collect();
  assert_eq!(streamed.lines().count(), 6000);
}

#[tokio::test]
async fn cancel_answers_at_once_and_nothing_follows() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(Reply::Hang);
  let conn = h.conn.clone();
  let sid2 = sid.clone();
  let turn = tokio::spawn(async move { conn.request("session/prompt", json!({ "sessionId": sid2, "prompt": [{ "type": "text", "text": "slow" }] })).await });
  while server.hanging() == 0 {
    tokio::time::sleep(Duration::from_millis(10)).await;
  }
  let before = h.updates().len();
  let t = Instant::now();
  h.conn.notify("session/cancel", json!({ "sessionId": sid }));
  let r = tokio::time::timeout(Duration::from_secs(2), turn).await.expect("the turn answers promptly").unwrap().unwrap();
  assert!(t.elapsed() < Duration::from_secs(1));
  assert_eq!(r["stopReason"], "cancelled");
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert_eq!(h.updates().len(), before, "no update after a cancelled turn");
  // The session takes the next prompt with a well-formed history
  server.push(mock::text("fast"));
  assert_eq!(prompt(&h, &sid, "again").await["stopReason"], "end_turn");
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_during_a_command_kills_it_and_answers_the_call() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  let marker = h.cwd().join("survived");
  server.push(mock::tools(&[("c1", "bash", json!({ "command": format!("sleep 1; touch {}", marker.display()) }))]));
  let conn = h.conn.clone();
  let sid2 = sid.clone();
  let turn = tokio::spawn(async move { conn.request("session/prompt", json!({ "sessionId": sid2, "prompt": [{ "type": "text", "text": "run" }] })).await });
  while !h.updates().iter().any(|u| u["status"] == "in_progress") {
    tokio::time::sleep(Duration::from_millis(10)).await;
  }
  h.conn.notify("session/cancel", json!({ "sessionId": sid }));
  assert_eq!(turn.await.unwrap().unwrap()["stopReason"], "cancelled");
  tokio::time::sleep(Duration::from_millis(1500)).await;
  assert!(!marker.exists(), "the command was killed");
  server.push(mock::text("ok"));
  prompt(&h, &sid, "next").await;
  let msgs = server.requests()[1].body["messages"].as_array().unwrap().clone();
  assert_eq!(msgs[3]["role"], "tool");
  assert!(msgs[3]["content"].as_str().unwrap().contains("Cancelled"));
}

#[tokio::test]
async fn no_model_is_a_readable_error() {
  let h = Harness::start().await;
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  let e = h.conn.request("session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "hi" }] })).await.unwrap_err();
  assert!(e.message.contains("No model is configured"), "{}", e.message);
}

#[tokio::test]
async fn a_rejected_key_says_so() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(Reply::Status(401, r#"{"error":{"message":"bad key"}}"#.into()));
  let e = h.conn.request("session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "hi" }] })).await.unwrap_err();
  assert!(e.message.contains("rejected the API key") && e.message.contains("bad key"), "{}", e.message);
}

#[tokio::test]
async fn a_403_is_not_reported_as_a_bad_key() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(Reply::Status(403, r#"{"error":{"message":"Another turn is already running for this task."}}"#.into()));
  let e = h.conn.request("session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "hi" }] })).await.unwrap_err();
  assert!(
    e.message.contains("HTTP 403")
      && e.message.contains("Another turn is already running for this task.")
      && !e.message.to_ascii_lowercase().contains("api key"),
    "{}",
    e.message
  );

  // Empty 403 body should not leave empty parentheses
  server.push(Reply::Status(403, String::new()));
  let e = h.conn.request("session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "hi" }] })).await.unwrap_err();
  assert!(e.message.contains("HTTP 403") && !e.message.contains("()") && !e.message.to_ascii_lowercase().contains("api key"), "{}", e.message);
}

#[tokio::test]
async fn an_interrupted_stream_is_retried_and_only_the_retry_counts() {
  // A gateway ending a 200 stream with an error event after some output (seen on a Claude route, 2026-10-11)
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(Reply::Sse(vec![
    mock::delta(json!({ "role": "assistant", "content": "half an ans" })),
    json!({ "error": { "message": "response stream interrupted" } }),
  ]));
  server.push(mock::text("the whole answer"));
  let started = Instant::now();
  let r = prompt(&h, &sid, "hi").await;
  assert_eq!(r["stopReason"], "end_turn");
  assert!(started.elapsed() >= Duration::from_millis(900), "the retry waits about a second");
  assert_eq!(server.requests().len(), 2);
  let ups = h.updates();
  let notice = ups.iter().find(|u| u["sessionUpdate"] == "session_info_update").expect("a retry notice");
  let failure = &notice["_meta"]["jetbrains"]["air"]["sessionFailure"];
  assert_eq!((failure["severity"].as_str(), failure["category"].as_str()), (Some("warning"), Some("service")));
  assert!(failure["title"].as_str().unwrap().contains("attempt 2 of 4"), "{failure}");

  // The next request carries the retried answer only, and the log keeps both attempts
  server.push(mock::text("ok"));
  prompt(&h, &sid, "next").await;
  let msgs = server.requests()[2].body["messages"].as_array().unwrap().clone();
  assert_eq!(msgs[2], json!({ "role": "assistant", "content": "the whole answer" }));
  let log = std::fs::read_to_string(h.home().join("agent").join("sessions").join(format!("{sid}.jsonl"))).unwrap();
  let reqs: Vec<Value> = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|e| e["type"] == "request").collect();
  assert!(reqs[0]["error"].as_str().unwrap().contains("interrupted") && reqs[0].get("attempt").is_none());
  assert_eq!((reqs[1]["attempt"].as_u64(), reqs[1].get("error")), (Some(2), None));
}

#[tokio::test]
async fn a_reply_of_reasoning_alone_is_retried() {
  // A gateway that timed out on a long tool call sent the reasoning and then a normal finish (gemini-4-argon, 2026-10-22)
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  let thought_only = || {
    Reply::Sse(vec![mock::delta(json!({ "role": "assistant", "reasoning_content": "planning the file" })), mock::finish("stop"), mock::usage(100, 10, 0)])
  };
  server.push(thought_only());
  server.push(mock::text("the answer"));
  let r = prompt(&h, &sid, "hi").await;
  assert_eq!(r["stopReason"], "end_turn");
  assert_eq!(server.requests().len(), 2);
  let log = std::fs::read_to_string(h.home().join("agent").join("sessions").join(format!("{sid}.jsonl"))).unwrap();
  let events: Vec<Value> = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).collect();
  let reqs: Vec<&Value> = events.iter().filter(|e| e["type"] == "request").collect();
  assert!(reqs[0]["error"].as_str().unwrap().contains("without any text or tool call"), "{}", reqs[0]);
  assert_eq!(reqs[0]["usage"]["output"], 10, "the empty attempt's cost is logged");
  assert_eq!((reqs[1]["attempt"].as_u64(), reqs[1].get("error")), (Some(2), None));
  // Only the retried answer enters the history
  let assistants: Vec<&Value> = events.iter().filter(|e| e["type"] == "item" && e["item"]["role"] == "assistant").collect();
  assert_eq!(assistants.len(), 1);
  assert_eq!(assistants[0]["item"]["text"], "the answer");

  // Empty every time: the turn fails with the reason instead of ending as if answered
  for _ in 0..4 {
    server.push(thought_only());
  }
  let e = prompt_err(&h, &sid).await;
  assert!(e.contains("without any text or tool call"), "{e}");
  assert_eq!(server.requests().len(), 6);
}

#[tokio::test]
async fn a_bad_request_is_not_retried() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(Reply::Status(400, r#"{"error":{"message":"unknown parameter"}}"#.into()));
  let e = prompt_err(&h, &sid).await;
  assert!(e.contains("unknown parameter"), "{e}");
  assert_eq!(server.requests().len(), 1);
}

async fn prompt_err(h: &Harness, sid: &str) -> String {
  h.conn.request("session/prompt", json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "hi" }] })).await.unwrap_err().message
}

fn tool_result(server: &MockModel, request: usize, nth_from_end: usize) -> String {
  let msgs = server.requests()[request].body["messages"].as_array().unwrap().clone();
  msgs[msgs.len() - 1 - nth_from_end]["content"].as_str().unwrap().to_owned()
}

#[cfg(unix)]
#[tokio::test]
async fn an_interactive_command_asks_once_and_takes_the_models_answers() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  let script = r#"read -p "Project name? " n; echo "created $n""#;
  server.push(mock::tools(&[("c1", "bash", json!({ "command": script, "interactive": true }))]));
  server.push(mock::tools(&[("c2", "job", json!({ "id": "1", "input": "demo\n" }))]));
  server.push(mock::text("Created."));
  assert_eq!(prompt(&h, &sid, "scaffold it").await["stopReason"], "end_turn");
  // The command asks like any command; typing into it asks nothing more
  let perms = h.client.permissions.lock().clone();
  assert_eq!(perms.len(), 1, "{perms:?}");
  assert_eq!(perms[0]["toolCall"]["kind"], "execute");
  let started = tool_result(&server, 1, 0);
  assert!(started.contains("Started interactive job 1") && started.contains("Project name?"), "{started}");
  let answered = tool_result(&server, 2, 0);
  assert!(answered.contains("created demo") && answered.contains("[job 1 exited with code 0]"), "{answered}");
  let ups = h.updates();
  assert!(ups.iter().any(|u| u["title"] == "Type into job 1: demo\\n"), "the row shows what was typed");
}

#[cfg(unix)]
#[tokio::test]
async fn always_allow_covers_the_command_pattern_for_the_rest_of_the_session() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  *h.client.answer.lock() = Answer::Always;
  server.push(mock::tools(&[("c1", "bash", json!({ "command": "ls -a" }))]));
  server.push(mock::tools(&[("c2", "bash", json!({ "command": "ls -l" }))]));
  server.push(mock::tools(&[("c3", "bash", json!({ "command": "pwd" }))]));
  server.push(mock::text("done"));
  prompt(&h, &sid, "look").await;
  let perms = h.client.permissions.lock().clone();
  assert_eq!(perms.len(), 2, "ls -l rode on the first answer, pwd asked");
  assert_eq!(perms[0]["options"][1]["name"], "Always allow `ls *` in this session");
  assert_eq!(perms[1]["toolCall"]["title"], "pwd");
}

#[tokio::test]
async fn full_access_runs_commands_but_edits_to_agent_config_still_ask() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  h.approval(&sid, "full").await;
  server.push(mock::tools(&[
    ("c1", "write", json!({ "path": "notes.txt", "content": "hi\n" })),
    ("c2", "write", json!({ "path": ".agents/hooks.json", "content": "{}" })),
  ]));
  server.push(mock::text("done"));
  prompt(&h, &sid, "write").await;
  let perms = h.client.permissions.lock().clone();
  assert_eq!(perms.len(), 1);
  assert_eq!(perms[0]["toolCall"]["title"], "Write .agents/hooks.json");
  assert!(h.cwd().join("notes.txt").exists() && h.cwd().join(".agents/hooks.json").exists());
}

#[tokio::test]
async fn auto_edit_writes_without_a_card_and_a_reject_still_stops_commands() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  h.approval(&sid, "auto-edit").await;
  *h.client.answer.lock() = Answer::Reject;
  server.push(mock::tools(&[("c1", "write", json!({ "path": "a.txt", "content": "x" })), ("c2", "bash", json!({ "command": "echo hi" }))]));
  let r = prompt(&h, &sid, "go").await;
  assert_eq!(r["stopReason"], "end_turn");
  assert!(h.cwd().join("a.txt").exists());
  let perms = h.client.permissions.lock().clone();
  assert_eq!((perms.len(), perms[0]["toolCall"]["kind"].as_str()), (1, Some("execute")));
}

#[tokio::test]
async fn misnamed_tools_are_recovered_twice_a_turn_then_refused() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  std::fs::write(h.cwd().join("a.txt"), "alpha\n").unwrap();
  server.push(mock::tools(&[
    ("c1", "read_file", json!({ "path": "a.txt" })),
    ("c2", "functions.Read", json!({ "path": "a.txt" })),
    ("c3", "ReadFile", json!({ "path": "a.txt" })),
  ]));
  server.push(mock::text("ok"));
  prompt(&h, &sid, "read").await;
  let first = tool_result(&server, 1, 2);
  assert!(first.starts_with("(\"read_file\" was taken as the read tool") && first.contains("1\talpha"), "{first}");
  assert!(tool_result(&server, 1, 1).contains("alpha"));
  let third = tool_result(&server, 1, 0);
  assert!(third.starts_with("Unknown tool \"ReadFile\" (did you mean \"read\"?)"), "{third}");
  // The cards show the real tool, and the history keeps the name the model used
  assert!(h.updates().iter().any(|u| u["sessionUpdate"] == "tool_call" && u["title"] == "read"));
  assert_eq!(server.requests()[1].body["messages"][2]["tool_calls"][0]["function"]["name"], "read_file");
}

#[tokio::test]
async fn bad_arguments_come_back_with_what_was_received() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  server.push(mock::tools(&[("c1", "grep", json!({ "query": "x" }))]));
  server.push(mock::text("ok"));
  prompt(&h, &sid, "find").await;
  let r = tool_result(&server, 1, 0);
  assert!(r.contains("Missing required string argument \"pattern\"") && r.contains("Received arguments: {\"query\":\"x\"}"), "{r}");
}

#[tokio::test]
async fn the_todo_tool_feeds_the_to_do_bar_and_search_tools_run_without_cards() {
  let (h, server, sid) = setup(json!([{ "id": "m1" }])).await;
  std::fs::create_dir_all(h.cwd().join("src")).unwrap();
  std::fs::write(h.cwd().join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
  server.push(mock::tools(&[
    ("c1", "todo", json!({ "todos": [{ "content": "find it", "status": "in_progress" }, { "content": "fix it", "status": "pending" }] })),
    ("c2", "grep", json!({ "pattern": "fn answer" })),
    ("c3", "glob", json!({ "pattern": "*.rs" })),
    ("c4", "list", json!({})),
  ]));
  server.push(mock::text("ok"));
  prompt(&h, &sid, "plan").await;
  assert!(h.client.permissions.lock().is_empty());
  let ups = h.updates();
  let todo = ups.iter().find(|u| u["toolCallId"] == "call-1" && u["status"] == "completed").unwrap();
  assert_eq!(todo["rawOutput"]["todos"][0], json!({ "content": "find it", "status": "in_progress" }));
  assert!(ups.iter().any(|u| u["toolCallId"] == "call-1" && u["title"] == "todo"));
  assert!(tool_result(&server, 1, 2).contains("src/lib.rs\n1: pub fn answer()"));
  assert_eq!(tool_result(&server, 1, 1), "src/lib.rs\n");
  assert!(tool_result(&server, 1, 0).contains("  src/\n    lib.rs"));
}

#[tokio::test]
async fn a_turn_over_the_anthropic_format_replays_its_blocks_and_marks_cache_breakpoints() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers_in("anthropic", &server.base_url(), json!([{ "id": "claude-mock", "output": 4096 }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  std::fs::write(h.cwd().join("a.txt"), "alpha\n").unwrap();
  server.push(mock::messages(&[json!({ "type": "text", "text": "Looking." }), json!({ "type": "tool_use", "id": "toolu_1", "name": "read", "input": { "path": "a.txt" } })], "tool_use", 0));
  server.push(mock::messages(&[json!({ "type": "text", "text": "It says alpha." })], "end_turn", 90));
  let r = prompt(&h, &sid, "what is in a.txt?").await;
  assert_eq!(r["stopReason"], "end_turn");
  assert_eq!((r["usage"]["inputTokens"].as_u64(), r["usage"]["cachedReadTokens"].as_u64()), (Some(200), Some(90)));
  let reqs = server.requests();
  assert_eq!(reqs[0].body["max_tokens"], 4096);
  let msgs = reqs[1].body["messages"].as_array().unwrap();
  assert_eq!(msgs[1]["content"], json!([{ "type": "text", "text": "Looking." }, { "type": "tool_use", "id": "toolu_1", "name": "read", "input": { "path": "a.txt" } }]));
  assert_eq!(msgs[2]["content"][0]["tool_use_id"], "toolu_1");
  assert!(msgs[2]["content"][0]["content"].as_str().unwrap().contains("alpha"));
  // The previous request's end and this one's carry the markers; the earlier marker moved with the prefix
  assert!(msgs[0]["content"][0].get("cache_control").is_some() && msgs[2]["content"][0].get("cache_control").is_some());
  assert_eq!(reqs[1].body["system"][0]["cache_control"], json!({ "type": "ephemeral" }));
  // Apart from the markers, the second request starts with the first one
  let strip = |v: &serde_json::Value| v.to_string().replace(",\"cache_control\":{\"type\":\"ephemeral\"}", "");
  assert_eq!(strip(&reqs[0].body["messages"][0]), strip(&msgs[0]));
  assert_eq!(reqs[0].body["tools"], reqs[1].body["tools"]);
}

#[tokio::test]
async fn a_reply_cut_during_its_second_tool_call_runs_the_first() {
  // The gateway pattern: the first call's input complete, the second call started, then an error event and no stops
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers_in("anthropic", &server.base_url(), json!([{ "id": "claude-mock", "output": 4096 }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  std::fs::write(h.cwd().join("a.txt"), "alpha\n").unwrap();
  server.push(Reply::Sse(vec![
    json!({ "type": "message_start", "message": { "id": "m", "type": "message", "role": "assistant", "content": [], "usage": { "input_tokens": 100, "output_tokens": 0 } } }),
    json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "read", "input": {} } }),
    json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"path\": \"a." } }),
    json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "txt\"}" } }),
    json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "toolu_2", "name": "list", "input": {} } }),
    json!({ "type": "error", "error": { "type": "api_error", "message": "response stream interrupted" } }),
  ]));
  server.push(mock::messages(&[json!({ "type": "text", "text": "It says alpha." })], "end_turn", 0));
  let r = prompt(&h, &sid, "what is in a.txt?").await;
  assert_eq!(r["stopReason"], "end_turn");
  let reqs = server.requests();
  assert_eq!(reqs.len(), 2, "no retry: the finished call ran");
  let msgs = reqs[1].body["messages"].as_array().unwrap();
  assert_eq!(msgs[1]["content"], json!([{ "type": "tool_use", "id": "toolu_1", "name": "read", "input": { "path": "a.txt" } }]));
  assert!(msgs[2]["content"][0]["content"].as_str().unwrap().contains("alpha"));
  assert!(reqs[1].body.get("tool_choice").is_none());
  // The lost call's row is settled, and the log says why the reply is short
  let ups = h.updates();
  let lost = ups.iter().find(|u| u["sessionUpdate"] == "tool_call" && u["title"].as_str().is_some_and(|t| t.to_lowercase().contains("list"))).expect("the second call's row");
  assert!(ups.iter().any(|u| u["sessionUpdate"] == "tool_call_update" && u["toolCallId"] == lost["toolCallId"] && u["status"] == "failed"));
  let log = std::fs::read_to_string(h.home().join("agent").join("sessions").join(format!("{sid}.jsonl"))).unwrap();
  let first = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).find(|e| e["type"] == "request").unwrap();
  assert_eq!((first["cut"].as_str(), first["stop"].as_str()), (Some("response stream interrupted"), Some("ToolUse")));
}

#[tokio::test]
async fn the_prompt_variant_follows_the_model_and_is_recorded_per_turn() {
  let (h, server, sid) = setup(json!([{ "id": "deepseek-chat" }, { "id": "claude-x" }])).await;
  server.push(mock::text("one"));
  server.push(mock::text("two"));
  server.push(mock::text("three"));
  let r = prompt(&h, &sid, "hi").await;
  assert_eq!(r["_meta"]["acpira/prompt"]["variant"], "deepseek");
  assert_eq!(r["_meta"]["acpira/prompt"]["version"], "2");
  prompt(&h, &sid, "again").await;
  h.conn.request("session/set_config_option", json!({ "sessionId": sid, "configId": "model", "value": "mock/claude-x" })).await.unwrap();
  let r = prompt(&h, &sid, "now you").await;
  assert_eq!(r["_meta"]["acpira/prompt"]["variant"], "claude");
  let system = |i: usize| server.requests()[i].body["messages"][0]["content"].as_str().unwrap().to_owned();
  assert_eq!(system(0), system(1), "the same variant keeps the same system prompt");
  assert!(system(0).contains("## Tool calls") && !system(0).contains("## Scope"));
  assert!(system(2).contains("## Scope") && !system(2).contains("## Tool calls"));
}

#[cfg(unix)]
#[tokio::test]
async fn commands_keep_temp_files_in_the_sessions_scratch_folder() {
  // Short paths: the system temp dir alone is past the scratch folder's length limit on macOS
  let short = || tempfile::Builder::new().tempdir_in("/tmp").unwrap();
  let h = Harness::start_in(short(), short()).await;
  let server = MockModel::start();
  h.providers(&server.base_url(), json!([{ "id": "m1" }]));
  // A session writes its TMPDIR into a file there; the folder is the one the prompt names
  let run = async |h: &Harness| {
    let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
    let asked = server.requests().len();
    server.push(mock::tools(&[("c1", "bash", json!({ "command": "printf %s \"$TMPDIR\" > \"$TMPDIR/where\"" }))]));
    server.push(mock::text("done"));
    prompt(h, &sid, "go").await;
    (sid, server.requests()[asked].body.to_string())
  };
  let names = |dir: &std::path::Path, first: &str| {
    assert_eq!(std::fs::read_to_string(dir.join("where")).unwrap(), dir.display().to_string());
    assert!(first.contains(&format!("Scratch folder: {}", dir.display())), "the prompt names the folder");
  };

  // By default under the data root, one folder per project, and nothing in the project
  let (sid, first) = run(&h).await;
  let project = std::fs::read_dir(h.home().join("tmp")).unwrap().flatten().find(|e| e.path().is_dir()).unwrap().path();
  names(&project.join(&sid[..8]), &first);
  assert!(!h.cwd().join(".acpira").exists());

  // In the project when picked, git-ignored there
  let path = h.home().join("providers.json");
  let mut file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
  file["scratchPlace"] = json!("project");
  std::fs::write(&path, file.to_string()).unwrap();
  let (sid, first) = run(&h).await;
  names(&h.cwd().join(".acpira/tmp").join(&sid[..8]), &first);
  assert_eq!(std::fs::read_to_string(h.cwd().join(".acpira/tmp/.gitignore")).unwrap(), "*\n");
}

#[tokio::test]
async fn an_edit_turn_calls_only_the_picked_model() {
  // Two model families configured: the turn still never calls the other one on its own
  let (h, server, sid) = setup(json!([{ "id": "claude-opus-5-5" }, { "id": "gpt-6.2-astra" }])).await;
  std::fs::write(h.cwd().join("a.txt"), "hello world\n").unwrap();
  server.push(mock::tools(&[("e1", "edit", json!({ "path": "a.txt", "old_string": "world", "new_string": "acpira" }))]));
  server.push(mock::text("Updated a.txt."));
  let r = prompt(&h, &sid, "change world to acpira in a.txt").await;
  assert_eq!(r["stopReason"], "end_turn");
  let reqs = server.requests();
  assert_eq!(reqs.len(), 2);
  assert!(reqs.iter().all(|r| r.body["model"] == reqs[0].body["model"]));
}

#[tokio::test]
async fn responses_gpt62_places_system_in_developer_message_and_keeps_prefix_stable() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers_in("openai-responses", &server.base_url(), json!([{ "id": "gpt-6.3-astra" }, { "id": "gpt-6.1-sol" }]));
  std::fs::write(h.cwd().join("a.txt"), "alpha\n").unwrap();
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();

  // Step 1: reasoning + function_call; Step 2: assistant answer; Step 3: follow-up turn
  let reasoning = json!({ "type": "reasoning", "id": "rs_1", "summary": [{ "type": "summary_text", "text": "Read." }], "encrypted_content": "enc_1", "status": "completed" });
  let call = json!({ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a.txt\"}", "status": "completed" });
  server.push(Reply::Sse(vec![
    json!({ "type": "response.output_item.done", "output_index": 0, "item": reasoning }),
    json!({ "type": "response.output_item.done", "output_index": 1, "item": call }),
    json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 2000, "output_tokens": 20, "input_tokens_details": { "cached_tokens": 0, "cache_write_tokens": 1997 } } } }),
  ]));
  let msg = json!({ "type": "message", "id": "msg_1", "role": "assistant", "content": [{ "type": "output_text", "text": "alpha" }], "status": "completed" });
  server.push(Reply::Sse(vec![
    json!({ "type": "response.output_item.done", "output_index": 0, "item": msg }),
    json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 2080, "output_tokens": 10, "input_tokens_details": { "cached_tokens": 1997, "cache_write_tokens": 80 } } } }),
  ]));
  let r1 = prompt(&h, &sid, "read a.txt").await;
  assert_eq!(r1["stopReason"], "end_turn");
  assert_eq!((r1["usage"]["cachedReadTokens"].as_u64(), r1["usage"]["cachedWriteTokens"].as_u64()), (Some(1997), Some(2077)));

  let msg2 = json!({ "type": "message", "id": "msg_2", "role": "assistant", "content": [{ "type": "output_text", "text": "ok" }], "status": "completed" });
  server.push(Reply::Sse(vec![
    json!({ "type": "response.output_item.done", "output_index": 0, "item": msg2 }),
    json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 2100, "output_tokens": 5, "input_tokens_details": { "cached_tokens": 2077, "cache_write_tokens": 20 } } } }),
  ]));
  assert_eq!(prompt(&h, &sid, "again").await["stopReason"], "end_turn");

  let reqs = server.requests();
  assert_eq!(reqs.len(), 3);
  for r in &reqs {
    assert!(r.body.get("instructions").is_none());
    assert_eq!(r.body["input"][0]["role"], "developer");
    assert_eq!(r.body["prompt_cache_key"], sid);
  }
  for pair in reqs.windows(2) {
    let (a, b) = (pair[0].body["input"].as_array().unwrap(), pair[1].body["input"].as_array().unwrap());
    assert!(b.len() > a.len());
    for (x, y) in a.iter().zip(b) {
      assert_eq!(x.to_string(), y.to_string(), "Responses input prefix changed between requests");
    }
    assert_eq!(pair[0].body["tools"].to_string(), pair[1].body["tools"].to_string());
  }

  // Older Responses models still use top-level `instructions`
  let sid_old = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  h.conn.request("session/set_config_option", json!({ "sessionId": sid_old, "configId": "model", "value": "mock/gpt-6.1-sol" })).await.unwrap();
  let msg_old = json!({ "type": "message", "id": "msg_old", "role": "assistant", "content": [{ "type": "output_text", "text": "hi" }], "status": "completed" });
  server.push(Reply::Sse(vec![
    json!({ "type": "response.output_item.done", "output_index": 0, "item": msg_old }),
    json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 100, "output_tokens": 5 } } }),
  ]));
  assert_eq!(prompt(&h, &sid_old, "hi").await["stopReason"], "end_turn");
  let old_req = server.requests().pop().unwrap();
  assert!(old_req.body["instructions"].as_str().is_some_and(|s| s.contains("Acpira")));
  assert_eq!(old_req.body["input"][0]["role"], "user");
}

#[tokio::test]
async fn decode_ms_falls_back_per_call_for_buffered_bursts() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers_in("openai-responses", &server.base_url(), json!([{ "id": "gpt-6.3-astra" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  let call = json!({ "type": "function_call", "call_id": "c1", "name": "list", "arguments": "{\"path\":\".\"}" });
  // First call waits ~600 ms before dumping the full tool call in one chunk; second call streams cleanly over ~250 ms.
  server.push(Reply::Paced(Duration::from_millis(300), vec![
    json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
    json!({ "type": "response.completed", "response": { "output": [call], "usage": { "input_tokens": 1000, "output_tokens": 500 } } }),
  ]));
  server.push(Reply::Paced(Duration::from_millis(250), vec![
    json!({ "type": "response.output_text.delta", "delta": "all " }),
    json!({ "type": "response.output_text.delta", "delta": "done" }),
    json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 1100, "output_tokens": 5 } } }),
  ]));
  let r = prompt(&h, &sid, "list files").await;
  assert_eq!(r["_meta"]["usage"]["modelCalls"], 2);
  assert_eq!(r["usage"]["outputTokens"], 505);
  let decode_ms = r["_meta"]["usage"]["decodeMs"].as_u64().unwrap();
  // Call 1 contributes its full ~600 ms duration instead of 0 ms or erasing call 2's ~250 ms span.
  assert!((700..2500).contains(&decode_ms), "decodeMs ({decode_ms}) should include the buffered call's wall time plus call 2's decode span");
}

#[tokio::test]
async fn decode_ms_times_hidden_reasoning_from_reasoning_item_start() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers_in("openai-responses", &server.base_url(), json!([{ "id": "gpt-6.3-astra" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  // 350 ms per chunk: 5 prefill frames (~1750 ms, firing `Event::Alive` at ~1050 ms), then
  // `output_item.added(reasoning)` at ~2100 ms, then summary, 2 text deltas and completion (~1400 ms from
  // ReasoningStart to Done — excluding prefill/Alive (~2450 ms / ~3500 ms) and avoiding text-only ~350 ms).
  server.push(Reply::Paced(Duration::from_millis(350), vec![
    json!({ "type": "response.created", "response": { "id": "r1" } }),
    json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
    json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
    json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
    json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
    json!({ "type": "response.output_item.added", "output_index": 0, "item": { "type": "reasoning", "id": "rs_1" } }),
    json!({ "type": "response.reasoning_summary_text.delta", "delta": "summary" }),
    json!({ "type": "response.output_text.delta", "delta": "all " }),
    json!({ "type": "response.output_text.delta", "delta": "done" }),
    json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 1000, "output_tokens": 505, "output_tokens_details": { "reasoning_tokens": 500 } } } }),
  ]));
  let r = prompt(&h, &sid, "hi").await;
  assert_eq!(r["usage"]["outputTokens"], 505);
  assert_eq!(r["usage"]["thoughtTokens"], 500);
  let decode_ms = r["_meta"]["usage"]["decodeMs"].as_u64().unwrap();
  assert!((1000..2100).contains(&decode_ms), "decodeMs ({decode_ms}) should run from ReasoningStart to completion, excluding prefill");
  assert!(h.updates().iter().any(|u| u["sessionUpdate"] == "agent_thought_chunk" && u["content"]["text"] == "summary"));
}

#[tokio::test]
async fn decode_ms_falls_back_to_call_duration_when_hidden_reasoning_is_silent() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers_in("openai-responses", &server.base_url(), json!([{ "id": "gpt-6.3-astra" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  // No `output_item.added(reasoning)` and no `Alive`: summary + 2 text deltas arrive over ~1000 ms total.
  server.push(Reply::Paced(Duration::from_millis(250), vec![
    json!({ "type": "response.reasoning_summary_text.delta", "delta": "summary" }),
    json!({ "type": "response.output_text.delta", "delta": "all " }),
    json!({ "type": "response.output_text.delta", "delta": "done" }),
    json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 1000, "output_tokens": 505, "output_tokens_details": { "reasoning_tokens": 500 } } } }),
  ]));
  let r = prompt(&h, &sid, "hi").await;
  let decode_ms = r["_meta"]["usage"]["decodeMs"].as_u64().unwrap();
  assert!((800..2000).contains(&decode_ms), "decodeMs ({decode_ms}) should fall back to full call duration instead of text-only 250 ms or 0");
}

#[tokio::test]
async fn decode_ms_ignores_watchdog_alive_events_before_first_output() {
  let h = Harness::start().await;
  let server = MockModel::start();
  h.providers_in("openai-responses", &server.base_url(), json!([{ "id": "gpt-6.3-astra" }]));
  let sid = h.new_session().await["sessionId"].as_str().unwrap().to_owned();
  // 400ms per chunk: `Pulse` emits `Event::Alive` at ~1.2s during prefill metadata, while the first real output delta
  // arrives at ~2.4s. Only the 400ms between the two output deltas count, not prefill or the trailing metadata.
  server.push(Reply::Paced(
    Duration::from_millis(400),
    vec![
      json!({ "type": "response.created", "response": { "id": "r1" } }),
      json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
      json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
      json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
      json!({ "type": "response.in_progress", "response": { "id": "r1" } }),
      json!({ "type": "response.output_text.delta", "output_index": 0, "delta": "o" }),
      json!({ "type": "response.output_text.delta", "output_index": 0, "delta": "k" }),
      json!({ "type": "response.in_progress" }),
      json!({ "type": "response.completed", "response": { "output": [{ "type": "message", "id": "m1", "role": "assistant", "content": [{ "type": "output_text", "text": "ok" }] }], "usage": { "input_tokens": 100, "output_tokens": 20 } } }),
    ],
  ));
  let r = prompt(&h, &sid, "hi").await;
  assert_eq!(r["stopReason"], "end_turn");
  let decode_ms = r["_meta"]["usage"]["decodeMs"].as_u64().unwrap();
  assert!((250..1000).contains(&decode_ms), "decodeMs ({decode_ms}) should exclude pre-output Event::Alive wait");
}
