#![cfg(unix)]

//! Stand-in CLIs in a folder on an SSH host under local run (`acp/local_run`): the fake agent plays claude-agent-acp
//! (`claude-remote-call:`), `agy acp` (`agy-remote-call:`) or any CLI a custom agent declares `localRun` for, the lab's
//! fake ssh plays the host, and Acpira's own MCP server carries the project tools to it through a live hub

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use acpira_host::acp::agents::registry::AgentRegistry;
use acpira_host::acp::session::AcpSession;
use acpira_host::relay::hub::RelayHub;
use acpira_host::relay::roster::Roster;
use acpira_host::relay::wire::{AskArgs, HubReply};
use acpira_shared::remote::ConnectionOp;

use crate::acp_session::{agent_blocks, find_block, spawn_prompt, view};
use crate::remote_connections::Lab;
use crate::support::{Disposing, FakeAgent, Harness, expect_match};

const VIRT: &str = "/acpira-virtual-host";

use crate::acp_session::decision_fixture;

#[tokio::test(flavor = "multi_thread")]
async fn decision_only_gate_on_ssh_uses_remote_rules_and_local_authorization() {
  let fake = FakeAgent::locate().expect("fake agent installed");
  let mut r = Remote::new(&fake).await;
  let dir = r.real.join("work/.agents");
  std::fs::create_dir_all(&dir).unwrap();
  let cfg=json!({"decisionRounds":1,"decisions":[{"id":"remote","on":"afterTurn","question":"Remote verification?","action":"block","message":"Remote review required"}]});
  std::fs::write(dir.join("hooks.json"),cfg.to_string()).unwrap();
  let calls=decision_fixture::scorer(r.h.dir.path(),2);
  r.h.deps.data_home=Some(r.h.dir.path().into());
  let s=r.session().await;
  crate::acp_session::prompt(&s,"private request").await;
  crate::support::until(||r.h.logs().iter().any(|l|l.contains("hooks: gate gave up")),20000).await;
  assert_eq!(calls.lock().unwrap().len(),2);
  assert!(!s.is_running());
}

struct Remote {
  h: Harness,
  _lab: Lab,
  /// The host's file system root for VIRT
  real: PathBuf,
  /// Holds the fake agent's request log
  logs: tempfile::TempDir,
  connections: Arc<acpira_host::remote::connections::Connections>,
}

impl Drop for Remote {
  fn drop(&mut self) {
    self.connections.dispose();
  }
}

impl Remote {
  async fn new(fake: &FakeAgent) -> Remote {
    Self::for_agent(fake, "claude").await
  }

  async fn for_agent(fake: &FakeAgent, agent: &str) -> Remote {
    Self::with(fake, agent, json!({})).await
  }

  /// `extra`: more of the agent's agents.json entry
  async fn with(fake: &FakeAgent, agent: &str, extra: Value) -> Remote {
    let logs = tempfile::tempdir().unwrap();
    let mut setting = json!({ "env": { "FAKE_META_LOG": logs.path().join("meta.log") } });
    if let (Some(s), Some(e)) = (setting.as_object_mut(), extra.as_object()) {
      s.extend(e.clone());
    }
    let mut h = Harness::for_agent(fake, agent, setting);
    let lab = Lab::new();
    let real = lab.path().join("hostfs");
    std::fs::create_dir_all(real.join("work")).unwrap();
    lab.map_root(VIRT, &real);
    let connections = lab.engine("engine");
    connections.op(ConnectionOp::Add { alias: "example-host".into() }).await.unwrap();
    connections.ensure("example-host", Duration::from_secs(30)).await.unwrap();
    h.deps.remote = Some(connections.clone());
    let roster = Arc::new(Roster::new(h.dir.path()));
    let hub = RelayHub::start(roster, Arc::new(|_: &str| {})).await.unwrap();
    h.deps.host_mcp = Some(std::sync::Arc::new(acpira_host::host_mcp::HostMcp::new(env!("CARGO_BIN_EXE_acpira")).with_hub(hub)));
    Remote { h, _lab: lab, real, logs, connections }
  }

  async fn session(&self) -> Disposing {
    let s = Disposing(self.h.session(&format!("ssh://example-host{VIRT}/work")));
    s.start().await;
    s
  }

  /// The session requests the fake agent received: `{ method, meta, cwd, systemPrompt }`
  fn requests(&self) -> Vec<Value> {
    let text = std::fs::read_to_string(self.logs.path().join("meta.log")).unwrap_or_default();
    text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
  }

  /// The stand-in the session runs in: under the engine's data root, which is where its session store lives
  fn stand_in(&self) -> PathBuf {
    self.stand_in_under("remote/hosts")
  }

  fn stand_in_under(&self, root: &str) -> PathBuf {
    self.h.dir.path().join(root).join("example-host").join(VIRT.trim_start_matches('/')).join("work")
  }

  /// The fake agent also registered as `child`, for a persona the session summons; answers the roster holding that
  /// persona (`hand`, a work one) and where the child's session requests are logged
  async fn with_child(&mut self, fake: &FakeAgent, child: &str) -> (Arc<Roster>, PathBuf) {
    let log = self.logs.path().join("child.log");
    let mut agents = fake.setting_as(&self.h.agent, json!({ "env": { "FAKE_META_LOG": self.logs.path().join("meta.log") } }));
    let other = fake.setting_as(child, json!({ "env": { "FAKE_META_LOG": log } }));
    agents.as_object_mut().unwrap().extend(other.as_object().unwrap().clone());
    self.h.deps.registry = Arc::new(AgentRegistry::new(&agents));
    let roster = Arc::new(Roster::new(self.h.dir.path()));
    roster.save(&json!([{ "name": "Hand", "agent": child, "mode": "work", "when": "edits" }])).await.unwrap();
    (roster, log)
  }
}

/// One waiting `ask_agent` call for the persona `hand`, its reply lines on the channel
fn summon(s: &Arc<AcpSession>, roster: &Arc<Roster>, prompt: &str) -> tokio::sync::mpsc::UnboundedReceiver<HubReply> {
  let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
  let args = AskArgs { agent: "hand".into(), prompt: prompt.into(), wait: Some(true), wait_secs: Some(20), ..Default::default() };
  tokio::spawn(s.clone().relay_ask(roster.clone(), None, 0, args, tx));
  rx
}

/// The call's final line: whether the round answered, and its text
async fn summoned(mut rx: tokio::sync::mpsc::UnboundedReceiver<HubReply>) -> (bool, String) {
  let mut last = None;
  while let Some(r) = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.expect("a reply in time") {
    last = Some(r);
  }
  match last {
    Some(HubReply::Done(t)) => (true, t),
    Some(HubReply::Error(t)) => (false, t),
    other => panic!("no final reply: {other:?}"),
  }
}

fn nodes(s: &Arc<AcpSession>) -> Vec<Value> {
  view(s)["subagents"].as_array().cloned().unwrap_or_default()
}

/// One turn, answering every permission card with `option` (an allow_once or reject_once kind); returns the cards and
/// the reply's JSON
async fn turn(s: &Arc<AcpSession>, text: &str, option: &str) -> (Vec<Value>, Value) {
  let task = spawn_prompt(s, text);
  let (mut cards, mut answered) = (vec![], HashSet::new());
  let t0 = Instant::now();
  while !task.is_finished() {
    assert!(t0.elapsed() < Duration::from_secs(30), "the turn did not end: {}", view(s));
    for card in agent_blocks(&view(s)).into_iter().filter(|b| b["type"] == "permission" && b["resolved"].is_null()) {
      if !answered.insert(card["id"].to_string()) {
        continue;
      }
      let id = card["options"].as_array().unwrap().iter().find(|o| o["kind"] == option).expect("the option")["id"].clone();
      s.resolve_permission(card["id"].as_str().unwrap(), id.as_str().unwrap());
      cards.push(card);
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
  task.await.unwrap();
  let vw = view(s);
  let reply = agent_blocks(&vw).into_iter().rev().find(|b| b["type"] == "text").map(|b| b["markdown"].as_str().unwrap_or("").to_owned()).unwrap_or_default();
  (cards, serde_json::from_str(&reply).unwrap_or(Value::String(reply)))
}

fn result_text(reply: &Value) -> String {
  reply["result"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// The session runs in its stand-in with Claude's own tools off and the host's instructions in its system prompt
#[tokio::test(flavor = "multi_thread")]
async fn claude_code_opens_in_a_stand_in_with_its_own_tools_off() {
  let fake = crate::fake_or_skip!();
  let r = Remote::new(&fake).await;
  std::fs::write(r.real.join("work/CLAUDE.md"), "@AGENTS.md\n").unwrap();
  std::fs::write(r.real.join("work/AGENTS.md"), "Run the tests with cargo nextest.\n").unwrap();
  let s = r.session().await;
  assert!(view(&s)["error"].is_null(), "{} {:?}", view(&s)["error"], r.h.logs());
  let req = r.requests().into_iter().find(|q| q["method"] == "new").expect("a session/new");
  assert_eq!(req["cwd"], json!(r.stand_in()));
  assert!(r.stand_in().is_dir(), "the stand-in exists for the CLI to start in");
  let options = &req["meta"]["claudeCode"]["options"];
  for native in ["Read", "Write", "Edit", "Bash", "Grep", "Glob", "Monitor"] {
    assert!(options["disallowedTools"].as_array().unwrap().iter().any(|t| t == native), "{native} is off: {options}");
  }
  assert_eq!(options["toolAliases"]["Bash"], "mcp__acpira__Bash");
  assert!(req["meta"].get("acpira/remote").is_none(), "the built-in agent's host meta is not Claude's");
  // The system prompt section itself is checked in `local_run::brief`'s unit tests: the fake's ACP SDK drops the field.
  // CLAUDE.md is read, with its `@AGENTS.md` line as that file's text
  let logs = r.h.logs();
  let line = logs.iter().find(|l| l.contains("Claude Code runs in")).expect("the stand-in is logged");
  let expected = format!("{VIRT}/work/CLAUDE.md ({} bytes)", "Run the tests with cargo nextest.\n".len() + 1);
  assert!(line.contains(&expected), "{line}");
}

/// A write asks on a card that shows the diff, lands on the host, and its row reads as Claude's own Write; a command
/// runs in the host's folder; a read asks nothing
#[tokio::test(flavor = "multi_thread")]
async fn the_project_tools_run_on_the_host_and_read_as_the_native_ones() {
  let fake = crate::fake_or_skip!();
  let r = Remote::new(&fake).await;
  std::fs::write(r.real.join("work/notes.txt"), "host notes\n").unwrap();
  let s = r.session().await;
  let (cards, reply) = turn(&s, r#"claude-remote-call:Write {"file_path":"hello.txt","content":"hi from the host\n"}"#, "allow_once").await;
  assert_eq!(cards.len(), 1, "the write asks");
  let title = cards[0]["title"].as_str().unwrap_or_default();
  assert!(title.contains("hello.txt") && !title.contains("mcp__"), "the card reads as Claude's own Write: {title}");
  assert_eq!(std::fs::read_to_string(r.real.join("work/hello.txt")).unwrap(), "hi from the host\n");
  assert!(!r.stand_in().join("hello.txt").exists(), "nothing lands in the stand-in");
  for t in ["Read", "Write", "Edit", "Bash", "Grep", "Glob"] {
    assert!(reply["tools"].as_array().unwrap().iter().any(|x| x == t), "{t} is offered: {reply}");
  }
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().find(|b| b["type"] == "tool_call").unwrap();
  expect_match(&row, json!({ "kind": "edit", "status": "completed", "diffStat": { "add": 1 } }));
  assert!(row.get("mcpServer").is_none_or(Value::is_null), "the row is Claude's Write, not an MCP call: {row}");

  let (cards, reply) = turn(&s, r#"claude-remote-call:Bash {"command":"cat hello.txt; pwd"}"#, "allow_once").await;
  assert_eq!(cards.len(), 1, "the command asks");
  let text = result_text(&reply);
  assert!(text.contains("hi from the host"), "{reply}");
  assert!(text.contains(&format!("{VIRT}/work")), "it ran in the host's folder: {reply}");
  assert!(!text.contains(&r.real.to_string_lossy().into_owned()), "{reply}");
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().rfind(|b| b["type"] == "tool_call").unwrap();
  // The output streamed onto the row as it ran (the model's copy has no trailing newline)
  expect_match(&row, json!({ "kind": "execute", "status": "completed", "target": "cat hello.txt; pwd" }));
  assert!(row["content"]["text"].as_str().is_some_and(|t| t.starts_with("hi from the host\n") && t.ends_with("/work\n")), "{row}");

  // A path under the stand-in means the host folder
  let stand = r.stand_in().join("notes.txt");
  let (cards, reply) = turn(&s, &format!(r#"claude-remote-call:Read {{"file_path":"{}"}}"#, stand.display()), "allow_once").await;
  assert!(cards.is_empty(), "a read asks nothing");
  assert!(result_text(&reply).contains("host notes"), "{reply}");
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().rfind(|b| b["type"] == "tool_call").unwrap();
  expect_match(&row, json!({ "kind": "read", "status": "completed" }));
}

/// The tools beyond the first six: several edits in one call, a folder's tree, and a command that keeps running on the
/// host, read and stopped with tools named in its own start notice
#[tokio::test(flavor = "multi_thread")]
async fn several_edits_a_listing_and_a_background_command_run_on_the_host() {
  let fake = crate::fake_or_skip!();
  let r = Remote::new(&fake).await;
  std::fs::write(r.real.join("work/a.txt"), "one\ntwo\nthree\n").unwrap();
  let s = r.session().await;
  let edits = r#"{"file_path":"a.txt","edits":[{"old_string":"one","new_string":"1"},{"old_string":"three","new_string":"3"}]}"#;
  let (cards, reply) = turn(&s, &format!("claude-remote-call:MultiEdit {edits}"), "allow_once").await;
  assert_eq!(cards.len(), 1, "the edit asks: {reply}");
  let title = cards[0]["title"].as_str().unwrap_or_default();
  assert!(title.contains("a.txt") && !title.contains("mcp__"), "{title}");
  assert_eq!(std::fs::read_to_string(r.real.join("work/a.txt")).unwrap(), "1\ntwo\n3\n", "{reply}");
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().rfind(|b| b["type"] == "tool_call").unwrap();
  expect_match(&row, json!({ "kind": "edit", "status": "completed", "diffStat": { "add": 2, "del": 2 } }));

  let (cards, reply) = turn(&s, r#"claude-remote-call:LS {"path":"."}"#, "allow_once").await;
  assert!(cards.is_empty(), "a listing asks nothing");
  assert!(result_text(&reply).contains("a.txt"), "{reply}");

  let (cards, reply) = turn(&s, r#"claude-remote-call:Bash {"command":"echo up; exec sleep 30","run_in_background":true}"#, "allow_once").await;
  assert_eq!(cards.len(), 1, "the command asks");
  let text = result_text(&reply);
  assert!(text.starts_with("Started background job ") && text.contains("mcp__acpira__BashOutput") && !text.contains("with job ("), "{reply}");
  let id = text.trim_start_matches("Started background job ").split('.').next().unwrap().to_owned();
  let (cards, reply) = turn(&s, &format!(r#"claude-remote-call:BashOutput {{"bash_id":"{id}"}}"#), "allow_once").await;
  assert!(cards.is_empty(), "reading the job asks nothing");
  assert!(result_text(&reply).contains("still running"), "{reply}");
  let (cards, reply) = turn(&s, &format!(r#"claude-remote-call:KillShell {{"shell_id":"{id}"}}"#), "allow_once").await;
  assert!(cards.is_empty(), "stopping the job asks nothing");
  assert!(result_text(&reply).contains("was stopped"), "{reply}");
}

/// A rejected write never reaches the host; Claude's own files on this machine stay here
#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_write_stays_off_the_host_and_claudes_own_files_stay_here() {
  let fake = crate::fake_or_skip!();
  let r = Remote::new(&fake).await;
  let s = r.session().await;
  let (_, reply) = turn(&s, r#"claude-remote-call:Write {"file_path":"no.txt","content":"x"}"#, "reject_once").await;
  assert_eq!(reply["rejected"], true, "{reply}");
  assert!(!r.real.join("work/no.txt").exists());
  // Under the engine's data root, as a saved output would be
  let own = r.h.dir.path().join("scratch/own.txt");
  let (_, reply) = turn(&s, &format!(r#"claude-remote-call:Write {{"file_path":"{}","content":"kept here\n"}}"#, own.display()), "allow_once").await;
  assert!(!result_text(&reply).is_empty(), "{reply}");
  assert_eq!(std::fs::read_to_string(&own).unwrap(), "kept here\n");
  assert!(find_block(&view(&s), "tool_call").is_some());
}

/// Stop ends a command still running on the host, whatever the CLI does with its MCP request
#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_a_command_running_on_the_host() {
  let fake = crate::fake_or_skip!();
  let r = Remote::new(&fake).await;
  let s = r.session().await;
  let task = spawn_prompt(&s, r#"claude-remote-call:Bash {"command":"echo $$ > pid.txt; exec sleep 30"}"#);
  let pid_file = r.real.join("work/pid.txt");
  let t0 = Instant::now();
  let pid = loop {
    assert!(t0.elapsed() < Duration::from_secs(20), "the command did not start: {}", view(&s));
    for card in agent_blocks(&view(&s)).into_iter().filter(|b| b["type"] == "permission" && b["resolved"].is_null()) {
      let id = card["options"].as_array().unwrap().iter().find(|o| o["kind"] == "allow_once").unwrap()["id"].clone();
      s.resolve_permission(card["id"].as_str().unwrap(), id.as_str().unwrap());
    }
    if let Some(pid) = std::fs::read_to_string(&pid_file).ok().and_then(|t| t.trim().parse::<i32>().ok()) {
      break pid;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
  };
  s.cancel().await;
  let t0 = Instant::now();
  // SAFETY: signal 0 only checks the process exists
  while unsafe { libc::kill(pid, 0) } == 0 {
    assert!(t0.elapsed() < Duration::from_secs(5), "the command outlived the stop");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
  tokio::time::timeout(Duration::from_secs(10), task).await.expect("the turn ends").unwrap();
}

/// Antigravity (`agy acp`) runs locally in its guarded stand-in with `.agents/hooks.json`, appends remote instructions +
/// `GEMINI.md` / `AGENTS.md` via `_meta.antigravity.systemPrompt.append`, correlates MCP calls without `toolUseId`,
/// strips `toolSummary`, auto-approves remote reads, and blocks built-in local workspace tools even in full access.
#[tokio::test(flavor = "multi_thread")]
async fn antigravity_runs_in_its_stand_in_and_routes_mcp_tools_to_the_host() {
  let fake = crate::fake_or_skip!();
  let r = Remote::for_agent(&fake, "antigravity").await;
  std::fs::write(r.real.join("work/GEMINI.md"), "Follow GEMINI rules.\n@AGENTS.md\n").unwrap();
  std::fs::write(r.real.join("work/AGENTS.md"), "Follow AGENTS rules.\n").unwrap();
  std::fs::write(r.real.join("work/notes.txt"), "host notes\n").unwrap();
  let s = r.session().await;
  assert!(view(&s)["error"].is_null(), "{} {:?}", view(&s)["error"], r.h.logs());

  let stand = r.stand_in_under("remote/antigravity");
  let req = r.requests().into_iter().find(|q| q["method"] == "new").expect("a session/new");
  assert_eq!(req["cwd"], json!(stand));
  let hooks = std::fs::read_to_string(stand.join(".agents/hooks.json")).expect("PreToolUse guard written");
  assert!(hooks.contains("PreToolUse") && hooks.contains("read_file"), "{hooks}");
  let append = req["meta"]["antigravity"]["systemPrompt"]["append"].as_str().expect("antigravity systemPrompt.append");
  assert!(append.contains(&format!("{VIRT}/work")) && append.contains("mcp_acpira_Bash"), "{append}");
  assert!(append.contains("define_subagent") && append.contains("EnableMCPTools: true"), "{append}");
  assert!(append.contains("Follow GEMINI rules.") && append.contains("Follow AGENTS rules."), "{append}");
  assert!(req["meta"].get("claudeCode").is_none() && req["meta"].get("acpira/remote").is_none());

  let (cards, _reply) = turn(&s, r#"agy-remote-call:Write {"file_path":"hello.txt","content":"hi from agy\n"}"#, "allow_once").await;
  assert_eq!(cards.len(), 1, "the write asks");
  let title = cards[0]["title"].as_str().unwrap_or_default();
  assert!(title.contains("hello.txt") && !title.contains("mcp_acpira_") && !title.contains("toolSummary"), "{title}");
  assert_eq!(std::fs::read_to_string(r.real.join("work/hello.txt")).unwrap(), "hi from agy\n");
  assert!(!stand.join("hello.txt").exists());
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().find(|b| b["type"] == "tool_call").unwrap();
  expect_match(&row, json!({ "kind": "edit", "status": "completed", "diffStat": { "add": 1 } }));
  assert!(row.get("mcpServer").is_none_or(Value::is_null), "{row}");
  assert!(!row.to_string().contains("toolSummary"), "agy's synthetic toolSummary is stripped: {row}");

  let (cards, reply) = turn(&s, r#"agy-remote-call:Bash {"command":"cat hello.txt; pwd"}"#, "allow_once").await;
  assert_eq!(cards.len(), 1, "the command asks");
  assert!(result_text(&reply).contains("hi from agy") && result_text(&reply).contains(&format!("{VIRT}/work")), "{reply}");
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().rfind(|b| b["type"] == "tool_call").unwrap();
  expect_match(&row, json!({ "kind": "execute", "status": "completed", "target": "cat hello.txt; pwd" }));
  assert!(row["content"]["text"].as_str().is_some_and(|t| t.starts_with("hi from agy\n") && t.ends_with("/work\n")), "{row}");

  // `agy` asks permission on every MCP tool, including Read; RemotePerm::ReadOnly approves it without a card
  let stand_notes = stand.join("notes.txt");
  let (cards, reply) = turn(&s, &format!(r#"agy-remote-call:Read {{"file_path":"{}"}}"#, stand_notes.display()), "allow_once").await;
  assert!(cards.is_empty(), "remote Read is auto-approved: {cards:?}");
  assert!(result_text(&reply).contains("host notes"), "{reply}");
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().rfind(|b| b["type"] == "tool_call").unwrap();
  expect_match(&row, json!({ "kind": "read", "status": "completed" }));

  // Copying a binary artifact from the CLI's local data dir lands verbatim on the host without base64 in model text,
  // using inline `write` under 2 MiB and streaming `writeStream` above it; arbitrary local paths are rejected
  let local_dir = r.h.dir.path().join("plugins/.data/demo-gateway");
  std::fs::create_dir_all(&local_dir).unwrap();
  let small_png = local_dir.join("icon.png");
  let small_bytes: Vec<u8> = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0x00, 0xfe, 0x80].repeat(64);
  std::fs::write(&small_png, &small_bytes).unwrap();
  let (cards, reply) = turn(
    &s,
    &format!(r#"agy-remote-call:Write {{"file_path":"assets/icon.png","source_local_path":"{}"}}"#, small_png.display()),
    "allow_once",
  )
  .await;
  assert_eq!(cards.len(), 1, "local-to-host Write asks under default mode");
  assert!(result_text(&reply).contains("Copied"), "{reply}");
  assert_eq!(std::fs::read(r.real.join("work/assets/icon.png")).unwrap(), small_bytes);
  assert!(!stand.join("assets/icon.png").exists());

  let large_bin = local_dir.join("large.bin");
  let large_bytes: Vec<u8> = (0..(2 * 1024 * 1024 + 4096)).map(|i| (i % 251) as u8).collect();
  std::fs::write(&large_bin, &large_bytes).unwrap();
  let (_, reply) = turn(
    &s,
    &format!(r#"agy-remote-call:Write {{"file_path":"assets/large.bin","source_local_path":"{}"}}"#, large_bin.display()),
    "allow_once",
  )
  .await;
  assert!(result_text(&reply).contains("Copied"), "{reply}");
  assert_eq!(std::fs::read(r.real.join("work/assets/large.bin")).unwrap(), large_bytes);

  let (_, bad) = turn(&s, r#"agy-remote-call:Write {"file_path":"assets/nope.txt","source_local_path":"/etc/hosts"}"#, "allow_once").await;
  assert_eq!(bad["result"]["isError"], true, "{bad}");
  assert!(!r.real.join("work/assets/nope.txt").exists());

  // Reading a local shared skill under `~/.agents/skills` (for instance through a shared-config symlink that `agy`
  // resolves before sending `session/request_permission`) is auto-approved even in default mode, never triggering a
  // permission refusal that would end `agy`'s turn silently
  let home = acpira_host::store::data_dir::home_dir();
  let shared_skill = home.join(".agents/skills/cursor-plan/SKILL.md");
  let (cards, reply) = turn(&s, &format!("agy-local-tool:read_file {}", shared_skill.display()), "allow_once").await;
  assert!(cards.is_empty(), "shared skill read asks no card: {cards:?}");
  assert_eq!(reply["rejected"], false, "{reply}");

  // Even under full access, built-in local workspace tools outside allowed roots (including writes to `~/.agents/skills`
  // and reads of `~/.agents/mcp.json`) are auto-rejected before reaching disk
  let _ = s.set_mode("bypassPermissions".into()).await;
  let (cards, reply) = turn(&s, "agy-local-tool:read_file /etc/hosts", "allow_once").await;
  assert!(cards.is_empty(), "blocked local tool never opens a permission card: {cards:?}");
  assert_eq!(reply["rejected"], true, "{reply}");
  let (cards, reply) = turn(&s, &format!("agy-local-tool:write_file {}", shared_skill.display()), "allow_once").await;
  assert!(cards.is_empty(), "writing a shared skill is blocked without a card: {cards:?}");
  assert_eq!(reply["rejected"], true, "{reply}");
  let (cards, reply) = turn(&s, &format!("agy-local-tool:read_file {}", home.join(".agents/mcp.json").display()), "allow_once").await;
  assert!(cards.is_empty(), "reading ~/.agents/mcp.json is blocked without a card: {cards:?}");
  assert_eq!(reply["rejected"], true, "{reply}");
}

/// Any ACP CLI a custom agent declares `localRun` for (`local_run::generic`): it starts in a stand-in of its own with the
/// remote note and the host's instructions as the stand-in's `AGENTS.md`, Acpira's project tools reach the host however
/// the CLI names and binds its calls, and a native write is refused without a card
#[tokio::test(flavor = "multi_thread")]
async fn a_custom_agent_runs_in_a_stand_in_of_its_own() {
  let fake = crate::fake_or_skip!();
  let r = Remote::with(&fake, "mine", json!({ "localRun": true })).await;
  std::fs::write(r.real.join("work/AGENTS.md"), "Build with make.\n").unwrap();
  let s = r.session().await;
  assert!(view(&s)["error"].is_null(), "{} {:?}", view(&s)["error"], r.h.logs());

  let stand = r.stand_in_under("remote/stand/mine");
  let req = r.requests().into_iter().find(|q| q["method"] == "new").expect("a session/new");
  assert_eq!(req["cwd"], json!(stand));
  for key in ["claudeCode", "antigravity", "acpira/remote"] {
    assert!(req["meta"].get(key).is_none(), "{key} is not this CLI's: {}", req["meta"]);
  }
  let note = std::fs::read_to_string(stand.join("AGENTS.md")).expect("the note is in the stand-in");
  assert!(note.contains(&format!("{VIRT}/work")) && note.contains("mcp__acpira__Bash") && note.contains("Build with make."), "{note}");

  // A call without an id of its own binds to its row by its input
  let (cards, _) = turn(&s, r#"agy-remote-call:Write {"file_path":"hello.txt","content":"hi from mine\n"}"#, "allow_once").await;
  assert_eq!(cards.len(), 1, "the write asks");
  assert_eq!(std::fs::read_to_string(r.real.join("work/hello.txt")).unwrap(), "hi from mine\n");
  assert!(!stand.join("hello.txt").exists(), "nothing lands in the stand-in");
  let vw = view(&s);
  let row = agent_blocks(&vw).into_iter().find(|b| b["type"] == "tool_call").unwrap();
  expect_match(&row, json!({ "kind": "edit", "status": "completed", "diffStat": { "add": 1 } }));

  let (_, reply) = turn(&s, r#"claude-remote-call:Bash {"command":"pwd"}"#, "allow_once").await;
  assert!(result_text(&reply).contains(&format!("{VIRT}/work")), "it ran in the host's folder: {reply}");

  // The CLI's own write tool would write on this machine: refused before any card
  let elsewhere = tempfile::tempdir().unwrap();
  let target = elsewhere.path().join("native.txt");
  let (cards, reply) = turn(&s, &format!("hook-perm-write:{}", target.display()), "allow_once").await;
  assert!(cards.is_empty(), "a refused native write shows no card: {cards:?}");
  assert_eq!(reply, json!("rejected"));
  assert!(!target.exists());
}

/// A custom agent's own full-access mode would run its native tools here unasked: picking it stays the engine's, the
/// CLI keeps its asking mode, and a native write is still refused
#[tokio::test(flavor = "multi_thread")]
async fn a_gateless_stand_in_keeps_full_access_with_the_engine() {
  let fake = crate::fake_or_skip!();
  let logs = tempfile::tempdir().unwrap();
  let sent = logs.path().join("modes.log");
  let r = Remote::with(&fake, "mine", json!({ "localRun": true, "env": { "FAKE_MIXED_MODES": "claude", "FAKE_MODE_LOG": sent } })).await;
  let s = r.session().await;
  assert!(view(&s)["error"].is_null(), "{} {:?}", view(&s)["error"], r.h.logs());

  s.select_mode("bypassPermissions".into()).await.unwrap();
  assert_eq!(view(&s)["controls"]["modeId"], "bypassPermissions");
  let elsewhere = tempfile::tempdir().unwrap();
  let target = elsewhere.path().join("native.txt");
  let (cards, reply) = turn(&s, &format!("hook-perm-write:{}", target.display()), "allow_once").await;
  assert!(cards.is_empty(), "a refused native write shows no card: {cards:?}");
  assert_eq!(reply, json!("rejected"));
  assert!(!target.exists());

  s.select_mode("acceptEdits".into()).await.unwrap();
  let wire = std::fs::read_to_string(&sent).unwrap_or_default();
  assert!(!wire.contains("bypassPermissions") && wire.contains("acceptEdits"), "modes on the wire: {wire}");
}

/// fx 0.0.18 on the generic profile calls a project tool without a word, so the engine asks. Its `full-access` answers
/// those cards, picked (which stays off the wire) or started in (fx saves the last pick); `ask` is one of its permission
/// levels and goes to the CLI like any ordinary mode
#[tokio::test(flavor = "multi_thread")]
async fn fx_full_access_answers_the_engines_cards_for_its_project_tools() {
  let fake = crate::fake_or_skip!();
  let logs = tempfile::tempdir().unwrap();
  let sent = logs.path().join("modes.log");
  let call = r#"mcp-call:Bash {"command":"pwd"}"#;
  let ran = |reply: &Value| result_text(reply).contains(&format!("{VIRT}/work"));

  let r = Remote::with(&fake, "fx", json!({ "env": { "FAKE_MIXED_MODES": "fx", "FAKE_MODE_LOG": sent } })).await;
  let s = r.session().await;
  assert!(view(&s)["error"].is_null(), "{} {:?}", view(&s)["error"], r.h.logs());
  let kinds: Vec<Value> = view(&s)["controls"]["modes"].as_array().unwrap().iter().map(|m| json!([m["id"], m["kind"]])).collect();
  assert_eq!(json!(kinds), json!([["auto", "auto_review"], ["ask", "standard"], ["full-access", "full_access"]]));

  let (cards, reply) = turn(&s, call, "allow_once").await;
  assert_eq!(cards.len(), 1, "auto: the engine asks for the command: {cards:?}");
  assert!(ran(&reply), "{reply}");

  s.select_mode("full-access".into()).await.unwrap();
  assert_eq!(view(&s)["controls"]["modeId"], "full-access");
  let (cards, reply) = turn(&s, call, "allow_once").await;
  assert!(cards.is_empty(), "full access answers the engine's card: {cards:?}");
  assert!(ran(&reply), "{reply}");

  s.select_mode("ask".into()).await.unwrap();
  let (cards, _) = turn(&s, call, "allow_once").await;
  assert_eq!(cards.len(), 1, "ask: back to a card: {cards:?}");
  let wire = std::fs::read_to_string(&sent).unwrap_or_default();
  assert!(!wire.contains("full-access") && wire.contains("ask"), "modes on the wire: {wire}");
  drop(s);
  drop(r);

  let r = Remote::with(&fake, "fx", json!({ "env": { "FAKE_MIXED_MODES": "fx-full" } })).await;
  let s = r.session().await;
  assert_eq!(view(&s)["controls"]["modeId"], "full-access");
  let (cards, reply) = turn(&s, call, "allow_once").await;
  assert!(cards.is_empty(), "started in full access: {cards:?}");
  assert!(ran(&reply), "{reply}");
}

/// The engine card's session allow is a live, per-tool grant: another tool and another session still ask, and it never
/// widens a read-only mode the user picked afterwards
#[tokio::test(flavor = "multi_thread")]
async fn session_allow_covers_one_remote_tool_without_leaving_the_session_or_plan_mode() {
  let fake = crate::fake_or_skip!();
  let r = Remote::with(&fake, "fx", json!({ "env": { "FAKE_MIXED_MODES": "claude" } })).await;
  let s = r.session().await;
  let call = r#"mcp-call:Bash {"command":"pwd"}"#;
  let ran = |reply: &Value| result_text(reply).contains(&format!("{VIRT}/work"));

  let (cards, reply) = turn(&s, call, "allow_always").await;
  assert_eq!(cards.len(), 1, "the first command asks: {cards:?}");
  expect_match(&cards[0]["options"], json!([
    { "id": "allow", "kind": "allow_once" },
    { "id": "allow_session", "label": "Allow for this session", "kind": "allow_always" },
    { "id": "reject", "kind": "reject_once" }
  ]));
  assert!(ran(&reply), "{reply}");
  let (cards, reply) = turn(&s, call, "allow_once").await;
  assert!(cards.is_empty(), "the same tool is allowed for this session: {cards:?}");
  assert!(ran(&reply), "{reply}");

  let write = r#"mcp-call:Write {"file_path":"session-allow.txt","content":"still asked\n"}"#;
  let (cards, _) = turn(&s, write, "allow_once").await;
  assert_eq!(cards.len(), 1, "another tool still asks: {cards:?}");
  assert_eq!(std::fs::read_to_string(r.real.join("work/session-allow.txt")).unwrap(), "still asked\n");

  let other = r.session().await;
  let (cards, _) = turn(&other, call, "allow_once").await;
  assert_eq!(cards.len(), 1, "a new session has no grant from the old one: {cards:?}");
  drop(other);

  s.select_mode("plan".into()).await.unwrap();
  let (cards, _) = turn(&s, call, "allow_once").await;
  assert_eq!(cards.len(), 1, "a session grant does not widen plan mode: {cards:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_fx_project_tool_session_grant_covers_the_engine_card() {
  let fake = crate::fake_or_skip!();
  let r = Remote::with(&fake, "fx", json!({ "env": { "FAKE_MIXED_MODES": "fx" } })).await;
  let s = r.session().await;
  let fx_ask = r#"fx-remote-call:Bash {"command":"pwd"}"#;
  let silent = r#"mcp-call:Bash {"command":"pwd"}"#;
  let (cards, _) = turn(&s, fx_ask, "allow_once").await;
  assert_eq!(cards.len(), 1);
  assert_eq!(turn(&s, silent, "allow_once").await.0.len(), 1);
  let (cards, _) = turn(&s, fx_ask, "allow_always").await;
  assert_eq!(cards.len(), 1);
  let (cards, reply) = turn(&s, silent, "allow_once").await;
  assert!(cards.is_empty(), "FX already asked for this tool: {cards:?}");
  assert!(result_text(&reply).contains(&format!("{VIRT}/work")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_childs_fx_session_grant_does_not_answer_the_roots_card() {
  let fake = crate::fake_or_skip!();
  let mut r = Remote::for_agent(&fake, "fx").await;
  let (roster, _) = r.with_child(&fake, "fx").await;
  let s = r.session().await;
  let call = r#"mcp-call:Bash {"command":"pwd"}"#;
  let (cards, _) = turn(&s, call, "allow_once").await;
  assert_eq!(cards.len(), 1, "the root asks before the child starts");
  let rx = summon(&s, &roster, r#"fx-remote-call:Bash {"command":"pwd"}"#);
  crate::support::until(|| nodes(&s).first().is_some_and(|n| n["permissions"][0]["id"].is_string()), 15_000).await;
  let card = &nodes(&s)[0]["permissions"][0];
  s.resolve_permission(card["id"].as_str().unwrap(), "allow_always");
  let (ok, reply) = summoned(rx).await;
  assert!(ok && reply.contains(&format!("{VIRT}/work")), "{reply}");

  let (cards, _) = turn(&s, call, "allow_once").await;
  assert_eq!(cards.len(), 1, "the root has its own session grants");
}

/// A summoned stand-in CLI works on the host from a stand-in of its own, whatever CLI the session itself runs: its
/// project tools land there, its card sits on its node, its rows read as its native tools
#[tokio::test(flavor = "multi_thread")]
async fn a_summoned_cli_works_on_the_host_from_a_stand_in_of_its_own() {
  let fake = crate::fake_or_skip!();
  let mut r = Remote::for_agent(&fake, "antigravity").await;
  let (roster, log) = r.with_child(&fake, "claude").await;
  std::fs::write(r.real.join("work/notes.txt"), "host notes\n").unwrap();
  let s = r.session().await;
  assert!(view(&s)["error"].is_null(), "{} {:?}", view(&s)["error"], r.h.logs());

  let rx = summon(&s, &roster, r#"claude-remote-call:Write {"file_path":"hello.txt","content":"hi from the child\n"}"#);
  crate::support::until(|| nodes(&s).first().is_some_and(|n| n["permissions"].as_array().is_some_and(|p| p.len() == 1)), 15_000).await;
  let card = nodes(&s)[0]["permissions"][0].clone();
  let title = card["title"].as_str().unwrap_or_default();
  assert!(title.contains("hello.txt") && !title.contains("mcp__"), "the card reads as Claude's own Write: {title}");
  assert!(!view(&s)["turns"].to_string().contains(card["id"].as_str().unwrap()), "the card is the child's, not the root's");
  s.resolve_permission(card["id"].as_str().unwrap(), "allow");
  let (ok, text) = summoned(rx).await;
  assert!(ok, "{text} {:?}", r.h.logs());
  assert_eq!(std::fs::read_to_string(r.real.join("work/hello.txt")).unwrap(), "hi from the child\n");

  // The child started in Claude Code's stand-in with its own tools off, not in the root's (Antigravity's)
  let text = std::fs::read_to_string(&log).unwrap_or_default();
  let req: Value = text.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).find(|q| q["method"] == "new").expect("the child's session/new");
  assert_eq!(req["cwd"], json!(r.stand_in()));
  assert!(req["meta"]["claudeCode"]["options"]["disallowedTools"].as_array().is_some_and(|t| t.iter().any(|x| x == "Bash")), "{req}");
  assert!(!r.stand_in().join("hello.txt").exists() && !r.stand_in_under("remote/antigravity").join("hello.txt").exists());
  let (turns, ..) = s.subagent_transcript(nodes(&s)[0]["id"].as_str().unwrap()).expect("the child's transcript");
  let turns: Value = serde_json::from_str(turns.get()).unwrap();
  let row = turns.as_array().unwrap().iter().flat_map(|t| t["blocks"].as_array().cloned().unwrap_or_default()).find(|b| b["type"] == "tool_call").expect("the child's row");
  expect_match(&row, json!({ "kind": "edit", "status": "completed", "diffStat": { "add": 1 } }));

  // A read asks nothing, in the child's own thread too
  let (ok, text) = summoned(summon(&s, &roster, r#"claude-remote-call:Read {"file_path":"notes.txt"}"#)).await;
  assert!(ok && text.contains("host notes"), "{text}");
  assert!(nodes(&s).iter().all(|n| n["permissions"].as_array().is_none_or(|p| p.iter().all(|c| !c["resolved"].is_null()))), "{:?}", nodes(&s));
}

/// Stopping a summoned stand-in CLI's round ends the command it still runs on the host
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_summoned_round_ends_its_command_on_the_host() {
  let fake = crate::fake_or_skip!();
  let mut r = Remote::for_agent(&fake, "antigravity").await;
  let (roster, _) = r.with_child(&fake, "claude").await;
  let s = r.session().await;
  let rx = summon(&s, &roster, r#"claude-remote-call:Bash {"command":"echo $$ > pid.txt; exec sleep 30"}"#);
  let pid_file = r.real.join("work/pid.txt");
  let t0 = Instant::now();
  let pid = loop {
    assert!(t0.elapsed() < Duration::from_secs(20), "the command did not start: {:?} {:?}", nodes(&s), r.h.logs());
    for card in nodes(&s).iter().flat_map(|n| n["permissions"].as_array().cloned().unwrap_or_default()).filter(|c| c["resolved"].is_null()) {
      s.resolve_permission(card["id"].as_str().unwrap(), "allow");
    }
    if let Some(pid) = std::fs::read_to_string(&pid_file).ok().and_then(|t| t.trim().parse::<i32>().ok()) {
      break pid;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
  };
  s.cancel_subagent(nodes(&s)[0]["id"].as_str().unwrap()).await;
  let t0 = Instant::now();
  // SAFETY: signal 0 only checks the process exists
  while unsafe { libc::kill(pid, 0) } == 0 {
    assert!(t0.elapsed() < Duration::from_secs(5), "the command outlived the stop");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
  let (_, text) = summoned(rx).await;
  assert!(text.contains("stopped") || text.contains("cancel"), "{text}");
}

/// A CLI with no way to work on a host from here is refused by name, not sent off to work on this machine
#[tokio::test(flavor = "multi_thread")]
async fn a_cli_that_cannot_run_here_for_a_host_is_not_summoned() {
  let fake = crate::fake_or_skip!();
  let mut r = Remote::for_agent(&fake, "antigravity").await;
  let (roster, log) = r.with_child(&fake, "kimi").await;
  let s = r.session().await;
  let (ok, text) = summoned(summon(&s, &roster, "relay: hello")).await;
  assert!(!ok && text.contains("cannot work on an SSH host's folder") && text.contains("example-host"), "{text}");
  assert!(!log.exists(), "no process of it started");
}
