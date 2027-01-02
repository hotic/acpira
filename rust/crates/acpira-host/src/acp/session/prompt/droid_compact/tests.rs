//! Exercise the UI entry and both transports without sending a model prompt to Factory.
#![allow(clippy::unwrap_used, clippy::panic, reason = "test code")]

use super::*;
use crate::acp::session::handlers::SessionHandlers;
use crate::acp::session::test_support::make_session;
use acpira_shared::transcript::{Turn, TurnStop};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn round_trip(fail: bool) {
  let (dir, s) = make_session(json!({"id":"fixture", "agent":"droid", "cwd":"/", "acpSessionId":"sid-1", "turns":[],
    "createdAt":"2026-01-01T00:00:00Z", "updatedAt":"2026-01-01T00:00:00Z", "usage":{"used":70000,"size":250000}}));
  // Canonicalize the temp root so macOS `/var` -> `/private/var` matches `$PWD` inside the shell script.
  let root = std::fs::canonicalize(dir.path()).unwrap();
  let binary = root.join("worker");
  std::fs::write(&binary, r##"#!/bin/sh
set -eu
[ "$*" = 'exec --input-format stream-jsonrpc --output-format stream-jsonrpc' ]
[ "$FACTORY_HOME_OVERRIDE" = "$PWD/account" ]
IFS= read -r load
printf '%s\n' "$load" > requests
printf '%s\n' '{"type":"response","id":"droid.load_session","result":{"workingState":"idle","backgroundWork":0,"isAgentLoopInProgress":false}}'
IFS= read -r compact
printf '%s\n' "$compact" >> requests
printf '%s\n' "{\"type\":\"response\",\"id\":\"droid.compact_session\",$ANSWER}"
"##).unwrap();
  std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
  let init =
    json!({"agentInfo":{"name":"@factory/cli","version":"1.30.0"},"agentCapabilities":{"sessionCapabilities":{"close":{},"resume":{}}}});
  let handlers = Arc::new(SessionHandlers { session: Arc::downgrade(&s), gen_id: s.core.lock().proc_gen, quota_account: None });
  let (mut proc, peer) = AgentProcess::from_duplex(init, handlers);
  Arc::get_mut(&mut proc).unwrap().droid_launch = Some(SpawnSpec {
    binary: binary.to_string_lossy().into_owned(),
    cwd: root.to_string_lossy().into_owned(),
    args: ["exec", "--output-format", "acp"].map(String::from).to_vec(),
    env_set: [
      ("FACTORY_HOME_OVERRIDE".into(), root.join("account").to_string_lossy().into_owned()),
      (
        "ANSWER".into(),
        if fail { "\"error\":{\"message\":\"Nothing to compact\"}" } else { "\"result\":{\"newSessionId\":\"sid-1\",\"removedCount\":4}" }
          .into(),
      ),
    ]
    .into(),
    command: "droid".into(),
    env_remove: vec![],
    initialize_params: Value::Null,
    init_timeout: None,
    droid_sessions: None,
    own_dirs: vec![],
  });
  {
    let mut c = s.core.lock();
    c.proc = Some(proc);
    c.status = SessionStatus::Ready;
  }
  assert!(s.view().commands.iter().any(|x| x.name == "compact"));
  assert!(s.to_record().commands.is_empty());
  let server = tokio::spawn(async move {
    let (r, mut w) = tokio::io::split(peer);
    let mut lines = BufReader::new(r).lines();
    for method in ["session/close", "session/resume", "session/prompt"] {
      let req: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
      assert_eq!(req["method"], method);
      assert_eq!(req["params"]["sessionId"], "sid-1");
      let result = if method == "session/prompt" {
        assert_eq!(req["params"]["prompt"][0]["text"], "next");
        json!({"stopReason":"end_turn"})
      } else {
        json!({})
      };
      let reply = json!({"jsonrpc":"2.0", "id":req["id"], "result":result});
      w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
    }
  });
  s.compact(false).await.unwrap();
  let view = s.view();
  let Some(Turn::Agent(agent)) = view.turns.last() else { panic!("no compaction turn") };
  assert_eq!(view.status, SessionStatus::Ready);
  assert_eq!(agent.error.is_some(), fail);
  assert_eq!(agent.blocks.iter().any(|b| matches!(b, AgentBlock::Compaction(x) if x.status == CompactionStatus::Completed)), !fail);
  assert_eq!(view.usage.unwrap().compacted_from.is_some(), !fail);
  // ACP replays the previous model call's usage after the resume response.
  s.on_update(json!({"sessionId":"sid-1", "update":{"sessionUpdate":"usage_update", "used":70000, "size":250000}}));
  assert_eq!(s.view().usage.unwrap().compacted_from.is_some(), !fail);
  if !fail {
    assert_eq!(agent.stop, Some(TurnStop::EndTurn));
  }
  let sent: Vec<Value> =
    std::fs::read_to_string(root.join("requests")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
  assert_eq!(sent[0]["params"]["sessionId"], "sid-1");
  assert_eq!(sent[1]["method"], "droid.compact_session");
  assert_eq!(sent[1]["params"], json!({}));
  s.prompt("next".into(), vec![], false, None, None).await;
  server.await.unwrap();
}

#[tokio::test]
async fn compacts_and_resumes_before_the_next_prompt() {
  round_trip(false).await;
}

#[tokio::test]
async fn failed_compaction_resumes_without_marking_history_or_usage() {
  round_trip(true).await;
}
