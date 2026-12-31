//! User plugins (`plugins/`, docs/dev/plugins.md) through the loopback hub, as Acpira's MCP server reaches them: the
//! script tools a session's agent lists and calls, the tool groups switched off, and `plugin_activate`'s card in the
//! calling session, answered in time and late

use std::sync::Arc;

use serde_json::{Value, json};

use acpira_host::plugins::host::PluginHost;
use acpira_host::relay::hub::{RelayHub, call};
use acpira_host::relay::roster::Roster;
use acpira_host::relay::wire::{HubOp, HubReply, HubRequest};
use acpira_shared::plugins::PluginAction;

use crate::fake_or_skip;
use crate::session_manager::{Mgr, Opts};
use crate::support::until;

/// Every reply line of one hub call
async fn op(addr: &str, token: &str, op: HubOp) -> Vec<HubReply> {
  let (addr, req) = (addr.to_owned(), HubRequest { token: token.into(), proto: None, op });
  tokio::task::spawn_blocking(move || {
    let mut lines = vec![];
    let _ = call(&addr, &req, |r| {
      let more = matches!(r, HubReply::Progress(_));
      lines.push(r);
      more
    });
    lines
  })
  .await
  .unwrap()
}

fn done(lines: &[HubReply]) -> Result<String, String> {
  match lines.last() {
    Some(HubReply::Done(t)) => Ok(t.clone()),
    Some(HubReply::Error(t)) => Err(t.clone()),
    other => panic!("no final line: {other:?}"),
  }
}

fn write_plugin(root: &std::path::Path, id: &str, script: &str) {
  let dir = root.join(id);
  std::fs::create_dir_all(&dir).unwrap();
  let m = json!({ "schema": 1, "id": id, "version": "0.1.0", "description": "Demo",
    "contributes": { "tools": [{ "name": "where", "description": "Where the call runs", "command": ["sh", "go.sh"], "readOnly": true }] } });
  std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
  std::fs::write(dir.join("go.sh"), script).unwrap();
}

/// The open question card of a session's view
/// The newest plugin card in the transcript, and how many there are
fn card(view: &Value) -> Option<Value> {
  cards(view).pop()
}

/// The newest open question in the transcript
fn question(view: &Value) -> Option<Value> {
  view["turns"].as_array()?.iter().rev().flat_map(|t| t["blocks"].as_array().into_iter().flatten()).find(|b| b["type"] == "question" && b["outcome"].is_null()).cloned()
}

fn cards(view: &Value) -> Vec<Value> {
  view["turns"].as_array().into_iter().flatten().flat_map(|t| t["pluginCards"].as_array().into_iter().flatten()).cloned().collect()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_session_lists_and_calls_plugin_tools_and_its_agent_asks_to_enable_one() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let project = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake).cwd(project.path().to_str().unwrap()));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  let id = m.active_id().unwrap();
  let session = m.m.live_session(&id).expect("open");

  let plugins_root = dir.path().join("plugins");
  let plugins = PluginHost::new(plugins_root.clone(), false, Arc::new(|_: &str| {}));
  plugins.start().await;
  let hub = RelayHub::start(Arc::new(Roster::new(dir.path())), Arc::new(|_: &str| {})).await.unwrap();
  hub.set_plugins(Arc::downgrade(&plugins));
  let token = hub.env(&session, None, 0)[1]["value"].as_str().unwrap().to_owned();
  let addr = hub.addr().to_owned();

  // Nothing enabled: nothing listed, nothing callable; the one group that waits for the user's switch is off
  let listed = op(&addr, &token, HubOp::Plugins).await;
  assert!(matches!(&listed[..], [HubReply::Plugins { tools, off }] if tools.is_empty() && off == &["computer"]), "{listed:?}");

  // Enabled on the page: listed with its served name, run in its frozen copy with the session's folder
  write_plugin(&plugins_root, "demo", "read call; echo \"ws=$ACPIRA_WORKSPACE\"; echo \"$call\"");
  plugins.action(PluginAction::Enable { id: "demo".into() }).await.unwrap();
  plugins.action(PluginAction::ToolGroup { id: "browser".into(), on: false }).await.unwrap();
  let listed = op(&addr, &token, HubOp::Plugins).await;
  let [HubReply::Plugins { tools, off }] = &listed[..] else { panic!("{listed:?}") };
  assert_eq!((tools[0]["name"].as_str(), off.as_slice()), (Some("demo_where"), &["browser".to_owned(), "computer".to_owned()][..]));
  let out = done(&op(&addr, &token, HubOp::PluginCall { name: "demo_where".into(), arguments: json!({ "x": 1 }) }).await).unwrap();
  assert!(out.contains(&format!("ws={}", project.path().display())), "{out}");
  assert!(out.contains(&format!("\"session\":\"{id}\"")) && out.contains("\"arguments\":{\"x\":1}"), "{out}");

  // The agent offers its new version: a card in its session, and the call answers at once, before any click
  std::fs::write(plugins_root.join("demo/go.sh"), "echo v2").unwrap();
  let offered = done(&op(&addr, &token, HubOp::PluginActivate { id: "demo".into() }).await).unwrap();
  assert!(offered.contains("A card offering demo"), "{offered}");
  let shown = card(&m.view_of(&id).unwrap()).unwrap();
  assert_eq!((shown["kind"].as_str(), shown["plugin"].as_str()), (Some("exec"), Some("demo")), "{shown}");
  assert!(shown["runs"].as_str().is_some_and(|r| r.contains("go.sh")) && shown.get("undo").is_none(), "{shown}");
  m.handle(json!({ "type": "pluginCard", "sessionId": id, "card": shown["id"], "op": "apply" })).await;
  // The card keeps what it replaced: the version enabled before
  let applied = card(&m.view_of(&id).unwrap()).unwrap();
  assert!(applied["undo"]["snapshot"].is_string(), "{applied}");
  assert_eq!(done(&op(&addr, &token, HubOp::PluginCall { name: "demo_where".into(), arguments: json!({}) }).await).unwrap().trim(), "v2");
  let state = plugins.store().load().unwrap();
  assert_eq!((state.plugins["demo"].provenance.by.as_str(), state.plugins["demo"].provenance.session.as_deref()), ("session", Some(id.as_str())));

  // A broken plugin is never offered: the error comes back for the agent to fix
  std::fs::write(plugins_root.join("demo/plugin.json"), json!({ "schema": 1, "id": "demo", "contributes": {} }).to_string()).unwrap();
  let err = done(&op(&addr, &token, HubOp::PluginActivate { id: "demo".into() }).await).unwrap_err();
  assert!(err.contains("contributes nothing") && cards(&m.view_of(&id).unwrap()).len() == 1, "{err}");

  // A runtime that dies on start: applying its card fails the dynamic check, and the agent hears why in a message,
  // with what the process wrote
  let crash = plugins_root.join("crash");
  std::fs::create_dir_all(&crash).unwrap();
  let m_crash = json!({ "schema": 1, "id": "crash", "version": "0.1.0", "description": "Dies on start",
    "contributes": { "runtime": { "command": ["sh", "die.sh"], "hooks": ["prompt"] } } });
  std::fs::write(crash.join("plugin.json"), m_crash.to_string()).unwrap();
  std::fs::write(crash.join("die.sh"), "echo 'the plugin failed to load: ReferenceError: definePlugin is not defined' >&2; exit 1\n").unwrap();
  done(&op(&addr, &token, HubOp::PluginActivate { id: "crash".into() }).await).unwrap();
  let shown = card(&m.view_of(&id).unwrap()).unwrap();
  assert_eq!(shown["plugin"], "crash", "{shown}");
  m.handle(json!({ "type": "pluginCard", "sessionId": id, "card": shown["id"], "op": "apply" })).await;
  until(|| m.view_of(&id).is_some_and(|v| v.to_string().contains("[Acpira] The user applied the card, but crash was not enabled")), 10_000).await;
  assert!(m.view_of(&id).unwrap().to_string().contains("definePlugin is not defined"));
  assert!(plugins.store().load().unwrap().plugins.get("crash").is_none_or(|e| !e.enabled));

  // Applied later: enabled, and the agent is sent nothing; the click ends the exchange
  write_plugin(&plugins_root, "late", "echo late");
  done(&op(&addr, &token, HubOp::PluginActivate { id: "late".into() }).await).unwrap();
  let shown = card(&m.view_of(&id).unwrap()).expect("the card stays");
  m.handle(json!({ "type": "pluginCard", "sessionId": id, "card": shown["id"], "op": "apply" })).await;
  until(|| plugins.loaded().tool("late_where").is_some(), 5000).await;
  assert!(!m.view_of(&id).unwrap().to_string().contains("[Acpira] The user applied late"));
  // Undone from the card: a plugin that was off is off again
  m.handle(json!({ "type": "pluginCard", "sessionId": id, "card": shown["id"], "op": "undo" })).await;
  until(|| plugins.loaded().tool("late_where").is_none(), 5000).await;
  plugins.action(PluginAction::Enable { id: "late".into() }).await.unwrap();

  // Switched off: the next call is refused although the client may still list it
  plugins.action(PluginAction::Disable { id: "late".into() }).await.unwrap();
  assert!(done(&op(&addr, &token, HubOp::PluginCall { name: "late_where".into(), arguments: json!({}) }).await).is_err());
  m.dispose().await;
}

/// A stdio MCP server in node: answers initialize and tools/list, or exits at once when `broken`
fn write_mcp_plugin(root: &std::path::Path, id: &str, broken: bool) {
  let dir = root.join(id);
  std::fs::create_dir_all(&dir).unwrap();
  let m = json!({ "schema": 1, "id": id, "version": "0.1.0", "description": "Rates",
    "contributes": { "mcp": { "rates": { "command": "node", "args": ["${ACPIRA_PLUGIN_DIR}/srv.mjs"], "env": { "MODE": "x" } } } } });
  std::fs::write(dir.join("plugin.json"), m.to_string()).unwrap();
  let server = if broken {
    "process.exit(3);".to_owned()
  } else {
    r#"import { createInterface } from 'node:readline';
createInterface({ input: process.stdin }).on('line', (l) => {
  const m = JSON.parse(l);
  if (m.id === undefined) return;
  const result = m.method === 'initialize'
    ? { protocolVersion: '2025-06-18', capabilities: { tools: {} }, serverInfo: { name: 'rates', version: '1' } }
    : { tools: [{ name: 'rate', description: 'A rate', inputSchema: { type: 'object' } }] };
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: m.id, result }) + '\n');
});"#
      .to_owned()
  };
  std::fs::write(dir.join("srv.mjs"), server).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_s_mcp_server_is_checked_and_reaches_local_sessions_only() {
  let _fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let root = dir.path().join("plugins");
  let plugins = PluginHost::new(root.clone(), false, Arc::new(|_: &str| {}));
  plugins.start().await;

  // A server that does not answer is refused on the dynamic check
  write_mcp_plugin(&root, "broken", true);
  let err = plugins.action(PluginAction::Enable { id: "broken".into() }).await.unwrap_err().to_string();
  assert!(err.contains("the check failed") && err.contains("mcp `rates`"), "{err}");
  assert!(plugins.mcp_servers().is_empty());

  // One that answers is enabled and runs from its frozen copy
  write_mcp_plugin(&root, "rates", false);
  plugins.action(PluginAction::Enable { id: "rates".into() }).await.unwrap();
  let servers = plugins.mcp_servers();
  assert_eq!(servers.len(), 1);
  let frozen = plugins.loaded().active[0].dir.clone();
  assert_eq!(servers[0].spec["args"], json!([frozen.join("srv.mjs").to_string_lossy()]));

  // A new local session gets it after the shared servers; a session on an SSH host does not
  let home = dir.path().join("home");
  std::fs::create_dir_all(&home).unwrap();
  let home_s = home.to_string_lossy().into_owned();
  let p = plugins.clone();
  let provider = acpira_host::shared_config::mcp_provider(Arc::new(move || home_s.clone()), Some(Arc::new(move || p.mcp_servers())));
  let cwd = home.to_string_lossy().into_owned();
  let (sent, _) = provider("grok".into(), cwd.clone(), None, true).await;
  assert_eq!(sent.iter().map(|s| s["name"].as_str().unwrap()).collect::<Vec<_>>(), ["rates"]);
  assert!(sent[0]["env"].as_array().unwrap().iter().any(|e| e["name"] == "ACPIRA_PLUGIN_DATA"));
  assert!(provider("grok".into(), cwd.clone(), None, false).await.0.is_empty());

  // A shared entry of the same name shadows it; safe mode takes it away
  std::fs::create_dir_all(home.join(".agents")).unwrap();
  std::fs::write(home.join(".agents/mcp.json"), r#"{ "mcpServers": { "rates": { "command": "/bin/true", "disabled": true } } }"#).unwrap();
  assert!(provider("grok".into(), cwd.clone(), None, true).await.0.is_empty());
  std::fs::remove_file(home.join(".agents/mcp.json")).unwrap();
  plugins.action(PluginAction::SafeMode { on: true }).await.unwrap();
  assert!(provider("grok".into(), cwd, None, true).await.0.is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_hears_sessions_made_renamed_and_deleted() {
  let fake = fake_or_skip!();
  if !acpira_host::plugins::host::on_path("node") {
    return;
  }
  let dir = tempfile::tempdir().unwrap();
  let plugins = tempfile::tempdir().unwrap();
  let rt = crate::acp_session::plugin_runtime::recorder(plugins.path(), &["session.*"]).await;
  let mut opts = Opts::fake(&fake);
  opts.plugin_runtime = Some(rt.clone());
  let m = Mgr::new(dir.path(), opts);
  m.init().await;
  m.new_session(None).await;
  let id = m.active_id().unwrap();
  m.handle(json!({ "type": "renameSession", "id": id, "title": "Chest wishes" })).await;
  m.handle(json!({ "type": "deleteSession", "id": id })).await;
  let heard = || crate::acp_session::plugin_runtime::heard(plugins.path());
  until(|| heard().iter().any(|e| e["type"] == "session.deleted"), 5000).await;
  let events = heard();
  let of = |t: &str| events.iter().find(|e| e["type"] == t).unwrap_or_else(|| panic!("no {t} in {events:?}"))["data"].clone();
  assert_eq!((of("session.created")["how"].as_str(), of("session.created")["session"].as_str()), (Some("new"), Some(id.as_str())));
  assert_eq!(of("session.renamed")["title"], "Chest wishes");
  assert_eq!(of("session.deleted")["session"], id.as_str());
  // Only the family it asked for
  assert!(events.iter().all(|e| e["type"].as_str().unwrap().starts_with("session.")), "{events:?}");
  m.dispose().await;
  rt.stop_all().await;
}

// `session.attention` follows the notification's edges: a question card waits at once, the answered turn is done once
// settled, a stopped turn is silent, and a process dying mid-turn waits on lost_connection (an error to the notification)
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_hears_attention_for_a_question_a_finished_turn_and_a_lost_connection() {
  use acpira_host::session_manager::AttentionKind;
  let fake = fake_or_skip!();
  if !acpira_host::plugins::host::on_path("node") {
    return;
  }
  let dir = tempfile::tempdir().unwrap();
  let plugins = tempfile::tempdir().unwrap();
  let rt = crate::acp_session::plugin_runtime::recorder(plugins.path(), &["session.attention"]).await;
  let mut opts = Opts::fake(&fake);
  opts.plugin_runtime = Some(rt.clone());
  let m = Mgr::new(dir.path(), opts);
  m.init().await;
  m.new_session(None).await;
  let id = m.active_id().unwrap();
  let heard = || {
    crate::acp_session::plugin_runtime::heard(plugins.path()).into_iter().map(|e| e["data"].clone()).collect::<Vec<_>>()
  };
  let edges = || heard().iter().map(|d| (d["kind"].as_str().unwrap().to_owned(), d["reason"].as_str().map(str::to_owned))).collect::<Vec<_>>();
  let edge = |kind: &str, reason: Option<&str>| (kind.to_owned(), reason.map(str::to_owned));

  let send = m.spawn_handle(json!({ "type": "send", "text": "ask-devin" }));
  until(|| !heard().is_empty(), 8000).await;
  let asked = &heard()[0];
  assert_eq!((asked["session"].as_str(), asked["detail"].as_str()), (Some(id.as_str()), Some("What should the file be called?")));
  let card = m
    .view_of(&id)
    .and_then(|x| crate::acp_session::agent_blocks(&x).into_iter().find(|b| b["type"] == "question"))
    .unwrap();
  m.handle(json!({ "type": "answer", "sessionId": id, "blockId": card["id"], "answers": { "q0": "report", "q1": ["src"] } })).await;
  send.await.unwrap();
  until(|| edges().len() == 2, 8000).await;
  assert_eq!(edges(), [edge("waiting", Some("question")), edge("done", None)]);

  let slow = m.spawn_handle(json!({ "type": "send", "text": "slow" }));
  until(|| m.sessions().iter().any(|s| s["id"] == id && s["state"] == "working"), 5000).await;
  m.handle(json!({ "type": "stop", "sessionId": id })).await;
  slow.await.unwrap();

  m.handle(json!({ "type": "send", "text": "exit-mid-turn" })).await;
  until(|| edges().len() == 3, 8000).await;
  assert_eq!(edges()[2], edge("waiting", Some("lost_connection")));
  assert!(!heard()[2]["detail"].as_str().unwrap().is_empty(), "{:?}", heard()[2]);
  // The notification heard the crash as a failed turn, whichever of the process exit and the failed prompt settled it
  until(|| m.attentions.lock().unwrap().len() == 3, 5000).await;
  let kinds = m.attentions.lock().unwrap().iter().map(|a| a.kind).collect::<Vec<_>>();
  assert_eq!(kinds, [AttentionKind::Waiting, AttentionKind::Done, AttentionKind::Error]);
  assert_eq!(m.attentions.lock().unwrap()[2].detail, heard()[2]["detail"].as_str().unwrap());
  m.dispose().await;
  rt.stop_all().await;
}

/// A plugin that, when the first turn ends, lists the agents and starts sessions of its own, writing every answer to
/// results.json
const STARTER: &str = r#"
import { createInterface } from 'node:readline';
import { writeFileSync, mkdirSync } from 'node:fs';
const send = m => process.stdout.write(JSON.stringify(m) + '\n');
let data = '', next = 1, done = false;
const waits = new Map();
const ask = (method, params) => new Promise(r => { const id = next++; waits.set(id, r); send({ jsonrpc: '2.0', id, method, params }); });
const rl = createInterface({ input: process.stdin });
rl.on('close', () => process.exit(0));
rl.on('line', async line => {
  const m = JSON.parse(line);
  if (m.id !== undefined && !m.method) { waits.get(m.id)?.(m.error ? { error: m.error.message } : m.result); return; }
  if (m.method === 'initialize') { data = m.params.plugin.data; mkdirSync(data, { recursive: true }); return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: 1 } }); }
  if (m.method !== 'event' || m.params.type !== 'turn.ended' || done) return;
  done = true;
  const own = (await ask('session/list', {})).sessions.find(s => s.id === m.params.data.session);
  const out = { agent: own.agent };
  out.agents = await ask('agents/list', {});
  out.controls = await ask('agents/controls', { agent: own.agent });
  out.unknown = await ask('agents/controls', { agent: 'nope' });
  out.ran = await ask('session/start', { agent: own.agent, cwd: own.cwd, model: 'm2', config: { effort: 'low' }, prompt: 'hello from a schedule' });
  out.idle = await ask('session/start', { cwd: own.cwd, mode: 'plan' });
  out.yolo = await ask('session/start', { cwd: own.cwd, mode: 'yolo' });
  out.stranger = await ask('session/start', { agent: 'nope', cwd: own.cwd });
  out.after = (await ask('session/list', {})).sessions.map(s => s.id);
  writeFileSync(data + '/results.json', JSON.stringify(out));
});
"#;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_starts_sessions_with_its_own_picks_and_leaves_the_user_s_alone() {
  let fake = fake_or_skip!();
  if !acpira_host::plugins::host::on_path("node") {
    return;
  }
  let dir = tempfile::tempdir().unwrap();
  let plugins = tempfile::tempdir().unwrap();
  let rt = crate::acp_session::plugin_runtime::plugin(plugins.path(), "starter", STARTER, &["turn.*"], &[]).await;
  let mut opts = Opts::fake(&fake);
  opts.plugin_runtime = Some(rt.clone());
  let m = Mgr::new(dir.path(), opts);
  rt.enable(Some(acpira_host::session_manager::plugin_api::host_call(&m.m, Arc::new(|_: &str, _: &str| {}), dir.path().to_path_buf())));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  let id = m.active_id().unwrap();
  let results = plugins.path().join(".data/starter/results.json");
  until(|| results.exists(), 20_000).await;
  let r: Value = serde_json::from_str(&std::fs::read_to_string(&results).unwrap()).unwrap();
  let agent = r["agent"].as_str().unwrap();
  assert!(r["agents"]["agents"].as_array().unwrap().iter().any(|a| a["id"] == agent && a["available"] == true), "{r}");
  assert!(r["controls"]["controls"]["options"].as_array().unwrap().iter().any(|c| c["id"] == "model"), "{r}");
  assert!(r["unknown"]["error"].as_str().unwrap().contains("no agent `nope`"), "{r}");
  // Its own session, with the model and level it asked for, its first turn under way without a window on it
  let ran = r["ran"]["session"].as_str().unwrap().to_owned();
  assert_ne!(ran, id);
  let value = |view: &Value, control: &str| view["controls"]["options"].as_array().unwrap().iter().find(|c| c["id"] == control).map(|c| c["value"].clone());
  let view = m.view_of(&ran).unwrap();
  assert_eq!((value(&view, "model"), value(&view, "effort")), (Some(json!("m2")), Some(json!("low"))), "{view}");
  until(|| m.view_of(&ran).is_some_and(|v| v.to_string().contains("hello from a schedule")), 10_000).await;
  // The window stayed where it was, and its next session does not start on the plugin's model
  assert_eq!(m.active_id().as_deref(), Some(id.as_str()));
  assert!(m.m.last_settings(agent).is_none_or(|s| s.config.get("model").map(String::as_str) != Some("m2")));
  // Without a prompt it waits, in the mode asked for
  let idle = r["idle"]["session"].as_str().unwrap();
  assert_eq!(m.view_of(idle).unwrap()["controls"]["modeId"], "plan");
  // Full access stays the user's, and a start that fails leaves no session behind
  assert!(r["yolo"]["error"].as_str().unwrap().contains("gives the agent full access"), "{r}");
  assert!(r["stranger"]["error"].as_str().unwrap().contains("no agent `nope`"), "{r}");
  let mut after: Vec<&str> = r["after"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
  after.sort_unstable();
  let mut expected = [id.as_str(), ran.as_str(), idle];
  expected.sort_unstable();
  assert_eq!(after, expected, "{r}");
  m.dispose().await;
  rt.stop_all().await;
}

/// A plugin that, when the first turn ends, reads the sessions, renames this one, tries to answer a permission card
/// (refused), shows a toast and asks the user a question, writing every answer to results.json
const ACTOR: &str = r#"
import { createInterface } from 'node:readline';
import { writeFileSync, mkdirSync } from 'node:fs';
const send = m => process.stdout.write(JSON.stringify(m) + '\n');
let data = '', next = 1, ended = 0, done = false;
const waits = new Map();
const ask = (method, params) => new Promise(r => { const id = next++; waits.set(id, r); send({ jsonrpc: '2.0', id, method, params }); });
const rl = createInterface({ input: process.stdin });
rl.on('close', () => process.exit(0));
rl.on('line', async line => {
  const m = JSON.parse(line);
  if (m.id !== undefined && !m.method) { waits.get(m.id)?.(m.error ? { error: m.error.message } : m.result); return; }
  if (m.method === 'initialize') { data = m.params.plugin.data; mkdirSync(data, { recursive: true }); return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: 1 } }); }
  // Wait for both prompts in this test to settle before querying `turnsLeftOut`.
  if (m.method !== 'event' || m.params.type !== 'turn.ended' || done) return;
  if (++ended < 2) return;
  done = true;
  const session = m.params.data.session;
  const out = {};
  out.list = await ask('session/list', {});
  out.get = await ask('session/get', { session, turns: 1 });
  out.selected = await ask('session/act', { message: { type: 'selectSession', id: session } });
  out.rename = await ask('session/act', { message: { type: 'renameSession', id: session, title: 'From a plugin' } });
  out.approve = await ask('session/act', { message: { type: 'permission', sessionId: session, blockId: 'perm-1', optionId: 'allow' } });
  out.yolo = await ask('session/act', { message: { type: 'setMode', sessionId: session, id: 'yolo' } });
  out.toast = await ask('ui/toast', { text: 'hello from a plugin', level: 'warning' });
  out.ask = await ask('ui/ask', { session, message: 'Release now?', questions: [{ id: 'ship', text: 'Ship it?', kind: 'single', options: [{ id: 'yes', label: 'Yes' }, { id: 'no', label: 'No' }] }] });
  // A second card, answered by the process itself through `session/act`
  const second = ask('ui/ask', { session, questions: [{ id: 'again', text: 'Again?', kind: 'single', options: [{ id: 'yes', label: 'Yes' }, { id: 'no', label: 'No' }] }] });
  let card;
  while (!card) card = (await ask('session/get', { session })).session.turns.flatMap(t => t.blocks ?? []).find(b => b.type === 'question' && !b.outcome);
  out.gone = await ask('session/act', { message: { type: 'answer', sessionId: session, blockId: 'gone', answers: {} } });
  out.answer = await ask('session/act', { message: { type: 'answer', sessionId: session, blockId: card.id, answers: { again: 'no' } } });
  out.second = await second;
  writeFileSync(data + '/results.json', JSON.stringify(out));
});
"#;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_reads_and_acts_on_sessions_through_the_engine_but_cannot_approve() {
  let fake = fake_or_skip!();
  if !acpira_host::plugins::host::on_path("node") {
    return;
  }
  let dir = tempfile::tempdir().unwrap();
  let plugins = tempfile::tempdir().unwrap();
  let rt = crate::acp_session::plugin_runtime::plugin(plugins.path(), "actor", ACTOR, &["turn.*"], &[]).await;
  let mut opts = Opts::fake(&fake);
  opts.plugin_runtime = Some(rt.clone());
  let m = Mgr::new(dir.path(), opts);
  let toasts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
  let seen = toasts.clone();
  rt.enable(Some(acpira_host::session_manager::plugin_api::host_call(&m.m, Arc::new(move |level: &str, text: &str| seen.lock().unwrap().push(format!("{level}: {text}"))), dir.path().to_path_buf())));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({ "type": "send", "text": "hello" })).await;
  m.handle(json!({ "type": "send", "text": "again" })).await;
  let id = m.active_id().unwrap();
  // The plugin's question: a card in the session naming the plugin, answered by the user
  until(|| m.view_of(&id).and_then(|v| question(&v)).is_some(), 10_000).await;
  let shown = question(&m.view_of(&id).unwrap()).unwrap();
  assert!(shown.to_string().contains("Plugin actor asks:") && shown.to_string().contains("Release now?"), "{shown}");
  m.handle(json!({ "type": "answer", "sessionId": id, "blockId": shown["id"], "answers": { "ship": "yes" } })).await;
  let results = plugins.path().join(".data/actor/results.json");
  until(|| results.exists(), 10_000).await;
  let r: Value = serde_json::from_str(&std::fs::read_to_string(&results).unwrap()).unwrap();
  assert!(r["list"]["sessions"].as_array().unwrap().iter().any(|s| s["id"] == id.as_str()), "{r}");
  // Only the newest turn, and how many were left out
  assert_eq!((r["get"]["session"]["turns"].as_array().unwrap().len(), r["get"]["session"]["turnsLeftOut"].as_u64()), (1, Some(3)), "{r}");
  assert_eq!(r["selected"]["active"], id);
  assert!(r["rename"]["error"].is_null(), "{r}");
  assert!(r["approve"]["error"].as_str().unwrap().contains("`permission` is not an action a plugin may take"), "{r}");
  // Nor may it switch the session to full access, which would answer its cards
  assert!(r["yolo"]["error"].as_str().unwrap().contains("gives the agent full access"), "{r}");
  assert_eq!(toasts.lock().unwrap().as_slice(), ["warning: hello from a plugin"]);
  assert_eq!(r["ask"]["answers"]["ship"], "yes", "{r}");
  // A question card it may answer itself, though not one that is no longer open
  assert!(r["gone"]["error"].as_str().unwrap().contains("no question card `gone` is open"), "{r}");
  assert!(r["answer"]["error"].is_null(), "{r}");
  assert_eq!(r["second"]["answers"]["again"], "no", "{r}");
  until(|| m.m.sessions().iter().any(|s| s.id == id && s.title == "From a plugin"), 5000).await;
  m.m.detach(&m.v);
  assert_eq!(m.m.release_idle(std::time::Duration::ZERO, 0).await, [id], "a plugin selection is not a window");
  m.dispose().await;
  rt.stop_all().await;
}
