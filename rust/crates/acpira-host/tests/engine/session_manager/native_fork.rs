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

#[tokio::test(flavor = "multi_thread")]
async fn native_fork_attaches_one_shot_lineage_without_breaking_cached_prefix() {
  #[cfg(unix)]
  let root = tempfile::tempdir_in("/tmp").unwrap();
  #[cfg(not(unix))]
  let root = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let home = root.path().join("data");
  let srv = MockModel::start();
  fs::create_dir_all(home.join("agent/sessions")).unwrap();
  fs::write(home.join("providers.json"), json!({"version":1,"fastModel":"off","providers":[{
    "id":"mock","name":"Mock","format":"openai-responses","baseUrl":srv.base_url(),"models":[{"id":"gpt-6.3-astra","name":"Mock","context":64000}]
  }]}).to_string()).unwrap();
  fs::write(home.join("secrets.json"), json!({"acpira.provider.mock":"mock"}).to_string()).unwrap();
  let mut opts =
    Opts::with_agents(json!({"acpira":{"name":"Acpira","command":env!("CARGO_BIN_EXE_acpira"),"args":["agent","--home",home]}}), "acpira")
      .cwd(work.path().to_str().unwrap())
      .no_bus();
  opts.host_mcp = Some(acpira_host::host_mcp::HostMcp::new(env!("CARGO_BIN_EXE_acpira")));
  let m = Mgr::new(root.path(), opts);
  m.init().await;
  m.new_session(Some("acpira")).await;
  let root_id = m.active_id().unwrap();

  send(&m, &srv, "root question", "root answer").await;
  m.handle(json!({"type":"renameSession","id":root_id,"title":"Root investigation"})).await;
  let root_turn2 = send(&m, &srv, "root later", "root later answer").await;

  // Depth-1 native fork from turn 1 of root
  m.handle(json!({"type":"forkSession","sessionId":root_id,"turnIndex":1})).await;
  let mid_id = m.active_id().unwrap();
  let mid_before = m.m.snapshot(&mid_id).await.unwrap();
  assert!(!mid_before.history_pending && mid_before.lineage_pending, "{:?}", m.logs());

  let mid_turn1 = send(&m, &srv, "mid follow-up", "mid reply").await;
  for field in ["model", "tools", "instructions", "prompt_cache_key"] {
    assert_eq!(mid_turn1[field], root_turn2[field], "{field}");
  }
  let root_prefix = root_turn2["input"].as_array().unwrap();
  let mid_items = mid_turn1["input"].as_array().unwrap();
  assert_eq!(&mid_items[..mid_items.len() - 1], &root_prefix[..root_prefix.len() - 1]);
  let mid_current = mid_items.last().unwrap().to_string();
  assert!(
    mid_current.contains("mid follow-up")
      && mid_current.contains(&format!("acpira://lineage/{mid_id}"))
      && mid_current.contains(&format!("This conversation is the Acpira session acpira://session/{mid_id}"))
      && mid_current.contains(&format!("Forked from root session acpira://session/{root_id} (\\\"Root investigation\\\", turn 1).")),
    "{mid_current}"
  );
  assert!(!m.m.snapshot(&mid_id).await.unwrap().lineage_pending);

  // Second prompt in the native fork does not re-attach the one-shot lineage block
  let mid_turn2 = send(&m, &srv, "mid second turn", "mid second reply").await;
  let mid_second = mid_turn2["input"].as_array().unwrap().last().unwrap().to_string();
  assert!(!mid_second.contains("acpira://lineage/"), "{mid_second}");

  // Depth-2 nested native fork from turn 3 of mid (after mid's first follow-up reply)
  m.handle(json!({"type":"forkSession","sessionId":mid_id,"turnIndex":3})).await;
  let leaf_id = m.active_id().unwrap();
  let leaf_before = m.m.snapshot(&leaf_id).await.unwrap();
  assert!(!leaf_before.history_pending && leaf_before.lineage_pending, "{:?}", m.logs());

  let leaf_turn1 = send(&m, &srv, "leaf question", "leaf reply").await;
  for field in ["model", "tools", "instructions", "prompt_cache_key"] {
    assert_eq!(leaf_turn1[field], mid_turn2[field], "{field}");
  }
  let mid_prefix = mid_turn2["input"].as_array().unwrap();
  let leaf_items = leaf_turn1["input"].as_array().unwrap();
  assert_eq!(&leaf_items[..leaf_items.len() - 1], &mid_prefix[..mid_prefix.len() - 1]);
  let leaf_current = leaf_items.last().unwrap().to_string();
  assert!(
    leaf_current.contains("leaf question")
      && leaf_current.contains(&format!("This conversation is the Acpira session acpira://session/{leaf_id}"))
      && leaf_current.contains(&format!("Forked from acpira://session/{mid_id} (\\\"Fork: Root investigation\\\", turn 2); root session: acpira://session/{root_id} (\\\"Root investigation\\\").")),
    "{leaf_current}"
  );
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_keeps_parent_selected_reuses_prefix_and_returns_only_the_chosen_text() {
  #[cfg(unix)]
  let root = tempfile::tempdir_in("/tmp").unwrap();
  #[cfg(not(unix))]
  let root = tempfile::tempdir().unwrap();
  let work = tempfile::tempdir().unwrap();
  let home = root.path().join("data");
  let srv = MockModel::start();
  fs::create_dir_all(home.join("agent/sessions")).unwrap();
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
  let original = send(&m, &srv, "main question", "main answer").await;
  let side = |op: Value| json!({"type":"sideChat","sessionId":src,"requestId":"left","op":op});
  m.handle(side(json!({"action":"create","agent":"acpira"}))).await;
  let sessions = m.sessions();
  let child = sessions.iter().find(|s| s["sideChatOf"] == src).unwrap_or_else(|| panic!("{sessions:?}, {:?}",m.logs()))["id"].clone();
  let id = child.as_str().unwrap();
  assert_eq!(m.active_id().as_ref(), Some(&src));
  assert_eq!(m.view_of(id).unwrap()["turns"].as_array().unwrap().len(), 2);
  let response = |answer: &str| output(vec![json!({"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":answer}],"status":"completed"})]);
  srv.push(response("private detail. chosen excerpt."));
  m.handle(json!({"type":"send","sessionId":child,"text":"private followup"})).await;
  let branch = srv.requests().last().unwrap().body.clone();
  assert_eq!(branch["prompt_cache_key"], original["prompt_cache_key"]);
  let input = original["input"].as_array().unwrap();
  assert_eq!(&branch["input"].as_array().unwrap()[..input.len()], input);
  assert!(branch["input"].to_string().contains("main answer"));
  assert_eq!(m.active().unwrap()["turns"].as_array().unwrap().len(), 2);
  m.handle(side(json!({"action":"close"}))).await;
  m.handle(side(json!({"action":"open","id":child}))).await;
  assert!(last_turn(&m.view_of(id).unwrap()).to_string().contains("chosen excerpt"));
  srv.push(response("main continued"));
  let result = side(json!({"action":"handoff","id":child,"turnIndex":3,"text":"chosen excerpt."}));
  m.handle(result.clone()).await;
  for _ in 0..200 {
    if last_turn(&m.active().unwrap()).to_string().contains("main continued") { break; }
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
  }
  m.handle(result).await;
  let main = m.active().unwrap();
  assert_eq!(m.active_id().as_ref(), Some(&src));
  assert_eq!(main["turns"][2]["auto"], true, "{main:?}, {:?}", m.logs());
  assert!(main["turns"][2]["id"].as_str().unwrap().starts_with("side:"));
  assert!(last_turn(&main).to_string().contains("main continued"));
  let calls = srv.requests();
  assert_eq!(calls.len(), 3);
  let returned = calls.last().unwrap().body["input"].to_string();
  assert!(returned.contains("chosen excerpt.") && !returned.contains("private"));
  m.dispose().await;
}
