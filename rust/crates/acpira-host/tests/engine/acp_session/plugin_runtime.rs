//! Plugins' resident processes as a session reaches them (`plugins/runtime.rs`, `acp/session/plugin_events.rs`):
//! the events of a turn in order, and nothing for families a process did not subscribe to

use std::path::Path;

use acpira_host::plugins::host::Active;
use acpira_host::plugins::manifest;
use acpira_host::plugins::runtime::Runtimes;

use super::*;

/// A resident plugin in node that writes every event it hears to events.ndjson in its data folder
const RECORDER: &str = r#"
import { createInterface } from 'node:readline';
import { appendFileSync, mkdirSync, readFileSync } from 'node:fs';
const calls = new Map();
const send = m => process.stdout.write(JSON.stringify(m) + '\n');
let data = '';
const rl = createInterface({ input: process.stdin });
rl.on('close', () => process.exit(0));
rl.on('line', line => {
  const m = JSON.parse(line);
  if (m.method === 'initialize') { data = m.params.plugin.data; mkdirSync(data, { recursive: true }); return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: 1 } }); }
  if (m.method?.startsWith('hook/')) {
    appendFileSync(data + '/calls.ndjson', JSON.stringify(m) + '\n');
    const name = m.method.slice(5);
    const n = calls.get(name) || 0;
    calls.set(name, n + 1);
    const answer = JSON.parse(readFileSync(data + '/answers.json'))[name];
    return send({ jsonrpc: '2.0', id: m.id, result: (Array.isArray(answer) ? answer[n] : answer) ?? null });
  }
  if (m.method === 'event') appendFileSync(data + '/events.ndjson', JSON.stringify(m.params) + '\n');
});
"#;

/// A resident plugin `id` running `script` (node) with what it declared
pub async fn plugin(root: &Path, id: &str, script: &str, events: &[&str], hooks: &[&str]) -> Arc<Runtimes> {
  let dir = root.join(id);
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("plugin.mjs"), script).unwrap();
  let m = json!({ "schema": 1, "id": id, "version": "1.0.0", "description": "d", "contributes": { "runtime": { "command": ["node", "plugin.mjs"], "events": events, "hooks": hooks } } });
  let (manifest, _) = manifest::parse(m.to_string().as_bytes()).unwrap();
  let rt = Runtimes::new(root.join(".data"), Arc::new(|_: &str| {}));
  rt.enable(None);
  rt.sync(&[Arc::new(Active { id: id.into(), hash: "h".into(), dir, manifest })]).await;
  assert_eq!(rt.running(), [id]);
  rt
}

/// The recorder running for `events`
pub async fn recorder(root: &Path, events: &[&str]) -> Arc<Runtimes> {
  plugin(root, "rec", RECORDER, events, &[]).await
}

pub fn heard(root: &Path) -> Vec<Value> {
  std::fs::read_to_string(root.join(".data/rec/events.ndjson")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_s_events_reach_a_plugin_in_order() {
  let fake = fake_or_skip!();
  if !acpira_host::plugins::host::on_path("node") {
    return;
  }
  let root = tempfile::tempdir().unwrap();
  let rt = recorder(root.path(), &["turn.*", "tool.*", "permission.*", "files.*", "usage.*"]).await;
  let mut h = Harness::new(&fake, json!({}));
  h.deps.plugin_runtime = Some(rt.clone());
  let s = started(&h, "/tmp").await;
  let p = spawn_prompt(&s, "use tool");
  let perm = wait_block(&s, "permission").await;
  s.resolve_permission(perm["id"].as_str().unwrap(), "allow");
  p.await.unwrap();
  until(|| heard(root.path()).iter().any(|e| e["type"] == "turn.ended"), 5000).await;
  let events = heard(root.path());
  let types: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
  let at = |t: &str| types.iter().position(|x| *x == t).unwrap_or_else(|| panic!("no {t} in {types:?}"));
  assert!(at("turn.started") < at("tool.started") && at("permission.asked") < at("permission.replied"), "{types:?}");
  assert!(at("permission.replied") < at("tool.completed") && at("tool.completed") < at("turn.ended"), "{types:?}");
  // Every event names its session; the run row settles once although its update repeats the status
  assert!(events.iter().all(|e| e["data"]["session"] == s.id.as_str() && e["data"]["agent"] == "fake"), "{events:?}");
  let completed: Vec<&Value> = events.iter().filter(|e| e["type"] == "tool.completed").map(|e| &e["data"]).collect();
  assert_eq!(completed.iter().filter(|d| d["toolCallId"] == "tc1").count(), 1, "{completed:?}");
  expect_match(completed[0], json!({ "toolCallId": "tc1", "kind": "execute", "target": "pnpm test" }));
  let files = events.iter().find(|e| e["type"] == "files.changed").expect("files.changed");
  assert_eq!(files["data"]["paths"], json!(["/repo/a.ts"]));
  let replied = events.iter().find(|e| e["type"] == "permission.replied").unwrap();
  assert_eq!(replied["data"]["outcome"]["optionId"], "allow");
  let ended = events.iter().find(|e| e["type"] == "turn.ended").unwrap();
  assert_eq!((ended["data"]["stop"].as_str(), ended["data"]["usage"]["used"].as_f64()), (Some("end_turn"), Some(1234.0)));
  assert_eq!(events.iter().find(|e| e["type"] == "turn.started").unwrap()["data"]["origin"], "user");
  // Not subscribed: no streamed text, no mode changes
  assert!(!types.iter().any(|t| t.ends_with(".delta") || t.starts_with("model.")), "{types:?}");
  rt.stop_all().await;
}

fn records(path: &Path) -> Vec<Value> {
  std::fs::read_to_string(path).unwrap_or_default().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

async fn resident(root: &Path, hooks: &[&str], answers: Value) -> Arc<Runtimes> {
  let rt = plugin(root, "rec", RECORDER, &[], hooks).await;
  std::fs::write(root.join(".data/rec/answers.json"), answers.to_string()).unwrap();
  rt
}

fn calls(root: &Path) -> Vec<Value> { records(&root.join(".data/rec/calls.ndjson")) }

fn project_config(root: &Path, cfg: Value) {
  std::fs::create_dir_all(root.join(".agents")).unwrap();
  std::fs::write(root.join(".agents/hooks.json"), cfg.to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn execute_permission_stops_at_the_first_blocking_tier() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  let rt = resident(root, &["permission.before"], json!({"permission.before": {"block":"runtime denial"}})).await;
  let config = |threshold| json!({"beforePermission":"node gate.cjs", "decisions":[
    {"id":"deny","on":"beforePermission","when":{"tools":["Execute"]},"threshold":threshold,"question":"Deny execution?","action":"block","message":"decision denial"},
    {"id":"other","on":"beforePermission","when":{"tools":["execute"]},"threshold":0.99,"question":"Other execution rule?","action":"block","message":"other"},
    {"id":"edit","on":"beforePermission","when":{"tools":["Edit"]},"question":"Edit only?","action":"block","message":"edit"}]});
  project_config(root, config(0.6));
  std::fs::write(root.join("gate.cjs"), r#"const fs=require('fs'); const input=JSON.parse(fs.readFileSync(0));
    const first=!fs.existsSync('permissions.log'); fs.appendFileSync('permissions.log', JSON.stringify(input)+'\n');
    if(first) console.log(JSON.stringify({decision:'block',reason:'script denial'}));"#).unwrap();
  let mut h = Harness::new(&fake, json!({ "modes":[{"id":"default","name":"Agent"},{"id":"yolo","name":"Auto"}] }));
  h.deps.plugin_runtime = Some(rt.clone());
  h.deps.data_home = Some(h.dir.path().into());
  let seen = super::decision_fixture::scorer(h.dir.path(), 2);
  let s = started(&h, root.to_str().unwrap()).await;
  s.set_mode("yolo".into()).await.unwrap();
  for (i, reason) in ["script denial", "decision denial", "runtime denial"].iter().enumerate() {
    if i == 2 { project_config(root, config(0.99)); }
    prompt(&s, "use tool private prompt").await;
    assert!(h.logs().iter().any(|l| l.contains(reason)), "{:?}", h.logs());
    assert!(last_turn(&view(&s)).to_string().contains("skipped"));
    assert_eq!(seen.lock().unwrap().len(), i);
    assert_eq!(calls(root).len(), usize::from(i == 2));
  }
  let script_calls = records(&root.join("permissions.log"));
  assert_eq!(script_calls.len(), 3);
  expect_match(&script_calls[0], json!({"hook_event_name":"PermissionRequest","tool_name":"Execute","tool_call_id":"tc1","auto_approve":true,"row":{"kind":"execute"}}));
  for req in seen.lock().unwrap().iter() {
    assert_eq!(req["questions"].as_object().unwrap().len(), 2);
    let state: Value = serde_json::from_str(req["state"].as_str().unwrap()).unwrap();
    assert_eq!(state, json!({"hook":"beforePermission","agent":"fake","tool":"Execute","title":"Run `pnpm test`","files":[],"auto_approve":true}));
  }
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resident_turn_gate_runs_without_project_hooks_and_corrects_once() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  let rt = resident(root, &["turn.after"], json!({"turn.after":[{"block":"check the result"}, null]})).await;
  let mut h = Harness::new(&fake, json!({}));
  h.deps.plugin_runtime = Some(rt.clone());
  let s = started(&h, root.to_str().unwrap()).await;
  prompt(&s, "hello").await;
  until(|| h.logs().iter().any(|l| l.contains("hooks: gate passed")), 15000).await;
  let events = calls(root);
  assert_eq!(events.len(), 2);
  for (round, event) in events.iter().enumerate() {
    expect_match(event, json!({"method":"hook/turn.after","params":{"round":round,"stopHookActive":round > 0,"turnFiles":[],"changedFiles":[],"readFiles":[],"turnTools":[],"fileSources":{}}}));
  }
  let vw = view(&s);
  assert_eq!(turn_count(&s), 4);
  assert_eq!(vw["turns"][2]["autoReason"], "gate");
  assert!(vw["turns"][2]["text"].as_str().unwrap().contains("rec: check the result"));
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_compact_combines_accepted_instructions_and_preserves_once_on_denial() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  let rt = resident(root, &["prompt", "prompt.before", "compact.before"], json!({"compact.before":[{"block":"not yet"},{"instructions":" plugin\n  notes "},{"instructions":"plugin notes"}]})).await;
  let config = |threshold| json!({"beforeCompact":"node compact.cjs","decisions":[
    {"id":"once","on":"beforeCompact","when":{"once":true},"question":"Add detail?","action":"context","message":"decision notes"},
    {"id":"deny","on":"beforeCompact","threshold":threshold,"question":"Wait?","action":"block","message":"decision says wait"}]});
  project_config(root, config(0.6));
  std::fs::write(root.join("compact.cjs"), r#"const fs=require('fs'); const input=JSON.parse(fs.readFileSync(0));
    fs.appendFileSync('compacts.log', JSON.stringify(input)+'\n');
    if(input.arguments==='stop') console.log(JSON.stringify({decision:'block',reason:'script says wait'}));
    else console.log('script\n  notes');"#).unwrap();
  let wire = root.join("wire.log");
  let mut h = Harness::new(&fake, json!({"env":{"FAKE_PROMPT_LOG":wire,"FAKE_GOAL":"antigravity"}}));
  h.deps.plugin_runtime = Some(rt.clone());
  h.deps.data_home = Some(h.dir.path().into());
  let seen = super::decision_fixture::scorer(h.dir.path(), 4);
  let s = started(&h, root.to_str().unwrap()).await;
  until(|| s.agent_commands().iter().any(|cmd| cmd.name == "compact"), 5000).await;
  prompt(&s, "/compact stop").await;
  assert_eq!(s.compact(false).await.unwrap_err().to_string(), "decision says wait");
  project_config(root, config(0.99));
  assert_eq!(s.compact(false).await.unwrap_err().to_string(), "rec: not yet");
  assert!(records(&wire).is_empty());
  prompt(&s, "/compact user  notes").await;
  s.compact(false).await.unwrap();
  let sent = records(&wire);
  assert_eq!(sent.iter().map(|p| p["text"].as_str().unwrap()).collect::<Vec<_>>(), ["/compact user notes script notes decision notes plugin notes", "/compact script notes plugin notes"]);
  let recorded = calls(root);
  assert_eq!(recorded.iter().filter(|m| m["method"] == "hook/prompt").count(), 5);
  assert!(recorded.iter().all(|m| m["method"] != "hook/prompt.before"));
  assert_eq!(recorded.iter().filter(|m| m["method"] == "hook/compact.before").count(), 3);
  let scripts = records(&root.join("compacts.log"));
  assert_eq!(scripts.len(), 5);
  expect_match(&scripts[0], json!({"hook_event_name":"PreCompact","arguments":"stop","auto":false}));
  let batch_sizes: Vec<_> = seen.lock().unwrap().iter().map(|r| r["questions"].as_object().unwrap().len()).collect();
  assert_eq!(batch_sizes, [2, 2, 2, 1]);
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn alias_only_prompt_rewrites_the_wire_and_auto_compact_injects_one_line() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  let wire = root.join("wire.log");
  let rt = resident(root, &["prompt.before", "compact.before"], json!({"prompt.before": {"text":"big"}, "compact.before": {"instructions":"keep\n decisions"}})).await;
  let policy = acpira_host::acp::session::CompactionPolicy { at_tokens: 300_000.0, auto: true };
  let mut h = Harness::with_compaction(&fake, json!({"env":{"FAKE_PROMPT_LOG":wire}}), Some(policy));
  h.deps.plugin_runtime = Some(rt.clone());
  let s = started(&h, root.to_str().unwrap()).await;
  prompt(&s, "original").await;
  until(|| turn_count(&s) == 4 && !s.is_running(), 10000).await;
  let sent = records(&wire);
  assert_eq!(sent.iter().map(|p| p["text"].as_str().unwrap()).collect::<Vec<_>>(), ["big", "/compact keep decisions"]);
  assert_eq!(calls(root).len(), 2);
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_compact_denial_releases_the_queue_without_a_compact_turn_or_retry() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  let rt = resident(root, &["compact.before"], json!({"compact.before":{"block":"keep history"}})).await;
  let policy = acpira_host::acp::session::CompactionPolicy { at_tokens: 300_000.0, auto: true };
  let mut h = Harness::with_compaction(&fake, json!({}), Some(policy));
  h.deps.plugin_runtime = Some(rt.clone());
  let s = started(&h, root.to_str().unwrap()).await;
  tokio::join!(prompt(&s, "big"), prompt(&s, "next queued"));
  until(|| turn_count(&s) == 4 && !s.is_running(), 10000).await;
  assert_eq!(view(&s)["turns"][2]["text"], "next queued");
  assert!(h.logs().iter().any(|l| l.contains("auto /compact skipped by hook: rec: keep history")));
  let events = calls(root);
  assert_eq!(events.len(), 1);
  let p = &events[0]["params"];
  assert_eq!(p["auto"], true);
  assert!(p["usedTokens"].as_f64().unwrap() >= 300_000.0 && p["windowSize"].as_f64().unwrap() >= p["usedTokens"].as_f64().unwrap());
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concrete_tool_permission_rules_match_and_sdk_omits_null_optional_fields() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  let rt = resident(root, &["prompt", "permission", "compact.before"], json!({})).await;
  project_config(root, json!({
    "decisions": [{
      "id": "deploy-guard", "on": "beforePermission", "when": { "tools": ["mcp__demo__deploy"] },
      "threshold": 0.6, "question": "Block deploy?", "action": "block", "message": "deploy blocked by concrete tool"
    }]
  }));
  let mut h = Harness::new(&fake, json!({}));
  h.deps.plugin_runtime = Some(rt.clone());
  h.deps.data_home = Some(h.dir.path().into());
  let seen = super::decision_fixture::scorer(h.dir.path(), 2);
  let s = started(&h, root.to_str().unwrap()).await;
  prompt(&s, "hello").await;
  // Compact without usage snapshot: optional usedTokens / windowSize keys must be omitted rather than null
  s.compact(false).await.unwrap();
  // Direct permission_for_tool with concrete engine tool name (`mcp__demo__deploy`) must match `when.tools`
  let req = json!({
    "toolCall": { "toolCallId": "tc-concrete", "title": "Deploy service", "kind": "other" },
    "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }, { "optionId": "reject", "name": "Reject", "kind": "reject_once" }]
  });
  let ans = s.permission_for_tool(req, acpira_host::acp::transport::cancel::Cancel::new(), Some("mcp__demo__deploy")).await.unwrap();
  assert_eq!(ans["outcome"]["optionId"], "reject");
  assert_eq!(seen.lock().unwrap().len(), 1);
  // Check omitted optional keys on recorded plugin payloads
  let recorded = calls(root);
  let prompt_call = recorded.iter().find(|c| c["method"] == "hook/prompt" && c["params"]["text"] == "hello").unwrap();
  assert!(prompt_call["params"].get("command").is_none(), "{prompt_call:?}");
  let compact_call = recorded.iter().find(|c| c["method"] == "hook/compact.before").unwrap();
  assert!(compact_call["params"].get("usedTokens").is_none() && compact_call["params"].get("windowSize").is_none(), "{compact_call:?}");
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_auto_compaction_triggers_deduplicate_while_before_compact_awaits() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path();
  project_config(root, json!({ "beforeCompact": "node -e \"setTimeout(() => console.log('keep'), 250)\"" }));
  let wire = root.join("wire.log");
  let policy = acpira_host::acp::session::CompactionPolicy { at_tokens: 300_000.0, auto: true };
  let h = Harness::with_compaction(&fake, json!({"env":{"FAKE_PROMPT_LOG":wire}}), Some(policy));
  let s = started(&h, root.to_str().unwrap()).await;
  prompt(&s, "hello").await;
  let (r1, r2) = tokio::join!(s.compact(true), s.compact(true));
  r1.unwrap();
  r2.unwrap();
  let sent = records(&wire);
  assert_eq!(sent.iter().filter(|p| p["text"].as_str().is_some_and(|t| t.starts_with("/compact"))).count(), 1, "{sent:?}");
}
