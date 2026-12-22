//! The manager drives the real agent process. Compare what reaches a Responses provider, including a
//! tool round whose encrypted reasoning cannot be reconstructed from the visible transcript.
use super::*;
use acpira_agent::mock::{MockModel, Reply};
use std::fs;

fn output(items: Vec<Value>) -> Reply {
  let mut events: Vec<_> =
    items.into_iter().enumerate().map(|(idx, item)| json!({"type":"response.output_item.done","output_index":idx,"item":item})).collect();
  events.push(json!({"type":"response.completed","response":{"output":[],"usage":{"input_tokens":100,"output_tokens":10}}}));
  Reply::Sse(events)
}

async fn send(m: &Mgr, server: &MockModel, text: &str, answer: &str) -> Value {
  server.push(output(vec![
    json!({"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":answer}],"status":"completed"}),
  ]));
  m.handle(json!({"type":"send","text":text})).await;
  assert!(last_turn(&m.active().unwrap()).to_string().contains(answer), "{:?}", m.logs());
  server.requests().last().unwrap().body.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn native_fork_keeps_the_exact_request_prefix_and_its_own_history() {
  // The macOS temp root is too long for the agent to enable per-session scratch folders.
  #[cfg(unix)]
  let root = tempfile::tempdir_in("/tmp").unwrap();
  #[cfg(not(unix))]
  let root = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let home = root.path().join("data");
  let srv = MockModel::start();
  fs::create_dir_all(home.join("agent/sessions")).unwrap();
  fs::write(work.path().join("a.txt"), "file-from-parent").unwrap();
  fs::write(home.join("providers.json"),json!({"version":1,"fastModel":"off","providers":[{
    "id":"mock","name":"Mock","format":"openai-responses","baseUrl":srv.base_url(),"models":[{"id":"gpt-6.3-astra","name":"Mock","context":64000}]
  }]}).to_string()).unwrap();
  fs::write(home.join("secrets.json"), json!({"acpira.provider.mock":"mock"}).to_string()).unwrap();
  let opts =
    Opts::with_agents(json!({"acpira":{"name":"Acpira","command":env!("CARGO_BIN_EXE_acpira"),"args":["agent","--home",home]}}), "acpira")
      .cwd(work.path().to_str().unwrap())
      .no_bus();
  let m = Mgr::new(root.path(), opts);
  m.init().await;
  m.new_session(Some("acpira")).await;
  let src = m.active_id().unwrap();
  srv.push(output(vec![
    json!({"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"opaque-test-data","status":"completed"}),
    json!({"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":r#"{"path":"a.txt"}"#,"status":"completed"}),
  ]));
  send(&m, &srv, "read the file", "first reply").await;
  let next = send(&m, &srv, "private later question", "private later answer").await;
  let native = m.m.snapshot(&src).await.unwrap().acp_session_id.unwrap();
  let path = home.join("agent/sessions").join(format!("{native}.jsonl"));
  let saved = fs::read(&path).unwrap();
  m.handle(json!({"type":"forkSession","sessionId":src,"turnIndex":1})).await;
  let child = m.active_id().unwrap();
  let record = m.m.snapshot(&child).await.unwrap();
  assert_ne!(child, src);
  assert!(!record.history_pending, "{:?}", m.logs());
  assert_ne!(record.acp_session_id.as_deref(), Some(native.as_str()));
  let branch = send(&m, &srv, "only in branch", "branch reply").await;
  for field in ["model", "tools", "instructions", "prompt_cache_key"] {
    assert_eq!(branch[field], next[field], "{field}");
  }
  assert_eq!(branch["prompt_cache_key"], native);
  let prefix = next["input"].as_array().unwrap();
  let items = branch["input"].as_array().unwrap();
  assert_eq!(&items[..items.len() - 1], &prefix[..prefix.len() - 1]);
  #[cfg(unix)]
  {
    let child_id = record.acp_session_id.unwrap();
    assert!(prefix[0].to_string().contains(&native[..8]));
    let current = items.last().unwrap().to_string();
    assert!(current.contains(&child_id[..8]) && !current.contains(&native[..8]));
  }
  let input = branch["input"].to_string();
  assert!(input.contains("file-from-parent") && input.contains("opaque-test-data") && input.contains("only in branch"));
  assert!(!input.contains("private later"));
  assert_eq!(fs::read(&path).unwrap(), saved);
  m.dispose().await;
}
