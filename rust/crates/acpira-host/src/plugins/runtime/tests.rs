use super::*;
use super::kv::{KV_MAX_BYTES, Kv};
use crate::plugins::manifest;
use chrono::TimeZone;

// A resident plugin in node: answers initialize (narrowing its hooks to those it handles), echoes `hook/prompt` with
// its version and a stored counter, sleeps through `hook/permission`, exits on `hook/tool.before`, writes every event
// it hears to events.ndjson in its data folder, and exits when stdin closes
const PLUGIN: &str = r#"
import { createInterface } from 'node:readline';
import { appendFileSync } from 'node:fs';
const send = m => process.stdout.write(JSON.stringify(m) + '\n');
let next = 1000, data = '';
const waits = new Map();
const ask = (method, params) => new Promise(r => { const id = next++; waits.set(id, r); send({ jsonrpc: '2.0', id, method, params }); });
const rl = createInterface({ input: process.stdin });
rl.on('close', () => process.exit(0));
rl.on('line', async line => {
  const m = JSON.parse(line);
  if (m.id !== undefined && !m.method) { waits.get(m.id)?.(m.result); return; }
  if (m.method === 'event') { appendFileSync(data + '/events.ndjson', JSON.stringify(m.params) + '\n'); return; }
  if (m.method === 'shutdown') return;
  if (m.method === 'initialize') {
    data = m.params.plugin.data;
    const { mkdirSync } = await import('node:fs'); mkdirSync(data, { recursive: true });
    return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: Number(process.env.PROTO ?? 1), hooks: ['prompt', 'permission', 'tool.before'] } });
  }
  if (m.method === 'hook/prompt') {
    const n = ((await ask('storage/get', { key: 'n' })).value ?? 0) + 1;
    await ask('storage/set', { key: 'n', value: n });
    return send({ jsonrpc: '2.0', id: m.id, result: { ...m.params, version: process.env.VERSION ?? 'v1', n, pid: process.pid } });
  }
  if (m.method === 'hook/permission') return setTimeout(() => send({ jsonrpc: '2.0', id: m.id, result: {} }), 5000);
  if (m.method === 'hook/tool.before') process.exit(3);
  send({ jsonrpc: '2.0', id: m.id, error: { code: -32601, message: 'no ' + m.method } });
});
"#;

fn active(dir: &Path, hash: &str, extra: &str) -> Arc<Active> {
  let json = format!(
    r#"{{ "schema": 1, "id": "rt", "version": "1.0.0", "description": "d", "contributes": {{ "runtime": {{ "command": ["node", "plugin.mjs"], "hooks": ["prompt", "permission", "tool.before", "title"], "events": ["session.*"], "timeout": 0.5 {extra} }} }} }}"#
  );
  let (m, _) = manifest::parse(json.as_bytes()).unwrap();
  Arc::new(Active { id: "rt".into(), hash: hash.into(), dir: dir.to_path_buf(), manifest: m })
}

fn alive(pid: u64) -> bool {
  // SAFETY: signal 0 only checks that the pid exists
  unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

async fn until(f: impl Fn() -> bool, ms: u64) {
  let t = Instant::now();
  while !f() {
    assert!(t.elapsed() < Duration::from_millis(ms), "timed out");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

fn setup() -> Option<(tempfile::TempDir, Arc<Runtimes>)> {
  if !crate::plugins::host::on_path("node") {
    return None;
  }
  let root = tempfile::tempdir().unwrap();
  for v in ["a", "b"] {
    let d = root.path().join(v);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("plugin.mjs"), PLUGIN).unwrap();
  }
  let rt = Runtimes::new(root.path().join(".data"), Arc::new(|_: &str| {}));
  rt.enable(None);
  Some((root, rt))
}

// Offers `rates.get`; on `rpc/relay` it calls another plugin's method through the engine and returns the answer
const RPC: &str = r#"
import { createInterface } from 'node:readline';
const send = m => process.stdout.write(JSON.stringify(m) + '\n');
let next = 1000;
const waits = new Map();
const ask = (method, params) => new Promise(r => { const id = next++; waits.set(id, r); send({ jsonrpc: '2.0', id, method, params }); });
createInterface({ input: process.stdin }).on('close', () => process.exit(0)).on('line', async line => {
  const m = JSON.parse(line);
  if (m.id !== undefined && !m.method) { waits.get(m.id)?.(m.error ? { error: m.error.message } : m.result); return; }
  if (m.method === 'initialize') return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: 1 } });
  if (m.method === 'rpc/rates.get') return send({ jsonrpc: '2.0', id: m.id, result: { eur: 0.92, from: m.params.from, asked: m.params.params } });
  if (m.method === 'rpc/relay') return send({ jsonrpc: '2.0', id: m.id, result: await ask('plugin/call', m.params.params) });
  if (m.id !== undefined) send({ jsonrpc: '2.0', id: m.id, error: { code: -32601, message: 'no ' + m.method } });
});
"#;

#[tokio::test]
async fn a_call_made_while_the_process_starts_waits_for_it() {
  let Some((root, rt)) = setup() else { return };
  let dir = root.path().join("rates");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("rpc.mjs"), RPC).unwrap();
  let json = r#"{ "schema": 1, "id": "rates", "version": "1.0.0", "description": "d", "contributes": { "runtime": { "command": ["node", "rpc.mjs"], "methods": ["rates.get"] } } }"#;
  let (m, _) = manifest::parse(json.as_bytes()).unwrap();
  let active = Arc::new(Active { id: "rates".into(), hash: "h".into(), dir, manifest: m });
  let syncing = { let rt = rt.clone(); tokio::spawn(async move { rt.sync(&[active]).await }) };
  while !rt.wanted.lock().iter().any(|w| w.id == "rates") {
    tokio::task::yield_now().await;
  }
  // Asked before the process answered initialize (a page frame opened with its plugin)
  let page = rt.rpc("rates", "rates.get", json!({}), "page").await.unwrap();
  assert_eq!(page["eur"], json!(0.92));
  syncing.await.unwrap();
  // A plugin nobody wants is refused at once
  assert!(rt.rpc("gone", "x", json!({}), "page").await.unwrap_err().contains("no running process"));
}

// Sets the schedules `rpc/set` names and answers whichever of them the engine starts
const OWN_SCHEDULES: &str = r#"
import { createInterface } from 'node:readline';
const send = m => process.stdout.write(JSON.stringify(m) + '\n');
let next = 1000;
const waits = new Map();
const ask = (method, params) => new Promise(r => { const id = next++; waits.set(id, r); send({ jsonrpc: '2.0', id, method, params }); });
createInterface({ input: process.stdin }).on('close', () => process.exit(0)).on('line', async line => {
  const m = JSON.parse(line);
  if (m.id !== undefined && !m.method) { waits.get(m.id)?.(m.error ? { error: m.error.message } : m.result); return; }
  if (m.method === 'initialize') return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: 1 } });
  if (m.method === 'rpc/set') return send({ jsonrpc: '2.0', id: m.id, result: await ask('schedules/set', { schedules: m.params.params }) });
  if (m.method.startsWith('schedule/')) return send({ jsonrpc: '2.0', id: m.id, result: { ran: m.params.id, due: m.params.due } });
  if (m.id !== undefined) send({ jsonrpc: '2.0', id: m.id, error: { code: -32601, message: 'no ' + m.method } });
});
"#;

#[tokio::test]
async fn a_process_sets_schedules_of_its_own_only_when_its_manifest_says_so() {
  let Some((root, rt)) = setup() else { return };
  let dir = root.path().join("a");
  std::fs::write(dir.join("plugin.mjs"), OWN_SCHEDULES).unwrap();
  let daily = json!([{ "id": "nightly", "cron": "0 9 * * *" }]);
  // Not on its card: refused
  rt.sync(&[active(&dir, "v1", r#", "methods": ["set"]"#)]).await;
  let refused = rt.rpc("rt", "set", daily.clone(), "page").await.unwrap();
  assert!(refused["error"].as_str().is_some_and(|e| e.contains("dynamicSchedules")), "{refused}");
  rt.sync(&[active(&dir, "v2", r#", "methods": ["set"], "dynamicSchedules": true"#)]).await;
  let bad = rt.rpc("rt", "set", json!([{ "id": "nightly", "cron": "61 9 * * *" }]), "page").await.unwrap();
  assert!(bad["error"].as_str().is_some_and(|e| e.contains("schedule `nightly`: cron minute")), "{bad}");
  let set = rt.rpc("rt", "set", daily, "page").await.unwrap();
  assert!(set["schedules"][0]["id"] == "nightly" && set["schedules"][0]["next"].is_i64(), "{set}");
  assert_eq!(rt.schedules().iter().map(|(plugin, hash, j)| (plugin.as_str(), hash.as_str(), j.id.as_str())).collect::<Vec<_>>(), [("rt", "v2", "nightly")]);
  // The loop runs it like one of the manifest, and the process is told which
  let records = Arc::new(crate::plugins::schedule::Records::new(root.path()));
  let log: LogFn = Arc::new(|_: &str| {});
  let nine = chrono::Local.with_ymd_and_hms(2026, 3, 4, 9, 0, 5).earliest().unwrap();
  let started = crate::plugins::schedule::tick(&rt, &records, nine, &log).await;
  assert_eq!(started.len(), 1);
  for h in started {
    h.await.unwrap();
  }
  let key = crate::plugins::schedule::key("rt", "nightly");
  assert_eq!(records.read().get(&key).map(|r| (r.error.clone(), r.failures)), Some((None, 0)));
  assert_eq!(rt.run_schedule("rt", "nightly", 42).await.unwrap(), json!({ "ran": "nightly", "due": 42 }));
  // Taken back: nothing runs, and its record goes, so setting it again later starts from then
  rt.rpc("rt", "set", json!([]), "page").await.unwrap();
  assert!(rt.run_schedule("rt", "nightly", 42).await.unwrap_err().contains("no schedule `nightly`"));
  assert!(crate::plugins::schedule::tick(&rt, &records, nine + chrono::Duration::days(1), &log).await.is_empty());
  assert!(!records.read().contains_key(&key));
  rt.stop_all().await;
}

#[tokio::test]
async fn a_runtime_offers_its_declared_methods_to_pages_and_other_plugins() {
  let Some((root, rt)) = setup() else { return };
  let plugin = |id: &str, methods: &str, deps: &str| {
    let dir = root.path().join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("rpc.mjs"), RPC).unwrap();
    let json = format!(r#"{{ "schema": 1, "id": "{id}", "version": "1.0.0", "description": "d", "dependencies": {deps}, "contributes": {{ "runtime": {{ "command": ["node", "rpc.mjs"], "methods": {methods} }} }} }}"#);
    let (m, mut f) = manifest::parse(json.as_bytes()).unwrap();
    manifest::check(&m, id, &dir, &|p| p == "node", &mut f);
    assert!(f.ok(), "{f:?}");
    Arc::new(Active { id: id.into(), hash: "h".into(), dir, manifest: m })
  };
  rt.sync(&[plugin("rates", r#"["rates.get"]"#, "{}"), plugin("caller", r#"["relay"]"#, r#"{ "rates": "^1" }"#), plugin("loner", r#"["relay"]"#, "{}")]).await;
  let page = rt.rpc("rates", "rates.get", json!({ "to": "EUR" }), "page").await.unwrap();
  assert_eq!(page, json!({ "eur": 0.92, "from": "page", "asked": { "to": "EUR" } }));
  // Through the engine from another plugin, which is named as the caller
  let relayed = rt.rpc("caller", "relay", json!({ "plugin": "rates", "method": "rates.get", "params": 1 }), "page").await.unwrap();
  assert_eq!(relayed, json!({ "eur": 0.92, "from": "caller", "asked": 1 }));
  // Only declared methods, only running plugins
  assert!(rt.rpc("rates", "relay", json!({}), "page").await.unwrap_err().contains("no method `relay`"));
  let refused = rt.rpc("caller", "relay", json!({ "plugin": "rates", "method": "secret" }), "page").await.unwrap();
  assert!(refused["error"].as_str().is_some_and(|e| e.contains("no method `secret`")), "{refused}");
  assert!(rt.rpc("gone", "x", json!({}), "page").await.unwrap_err().contains("no running process"));
  // A plugin calls only what its manifest lists in `dependencies`
  let stranger = rt.rpc("loner", "relay", json!({ "plugin": "rates", "method": "rates.get" }), "page").await.unwrap();
  assert!(stranger["error"].as_str().is_some_and(|e| e.contains("does not list `rates`")), "{stranger}");
  rt.stop_all().await;
}

#[tokio::test]
async fn a_scaffolded_runtime_answers_hooks_events_and_methods_through_the_sdk() {
  let Some((root, rt)) = setup() else { return };
  let mut langs = vec![("kit", "node")];
  if crate::plugins::host::on_path("python3") {
    langs.push(("py-kit", "python"));
  }
  let mut active = vec![];
  for (id, lang) in &langs {
    let dir = crate::plugins::sdk::scaffold(root.path(), id, &["runtime"], lang).unwrap();
    let (m, _) = manifest::parse(&std::fs::read(dir.join(manifest::FILE)).unwrap()).unwrap();
    active.push(Arc::new(Active { id: (*id).into(), hash: "h".into(), dir, manifest: m }));
  }
  rt.sync(&active).await;
  assert_eq!(rt.running().len(), langs.len(), "{:?}", rt.errors.read());
  let ctx = |text: &str| json!({ "session": "s", "agent": "a", "cwd": "/", "text": text });
  for r in rt.hook("prompt", &ctx("fix the TODO")).await {
    assert_eq!(r.result.as_ref().unwrap(), &json!({ "context": "List the TODOs you leave behind." }), "{}", r.plugin);
  }
  for r in rt.hook("prompt", &ctx("hello")).await {
    assert_eq!(r.result.as_ref().unwrap(), &Value::Null, "{}", r.plugin);
  }
  rt.emit("turn.ended", || json!({ "session": "s" }));
  rt.emit("turn.started", || json!({ "session": "s" }));
  for (id, _) in &langs {
    let ping = || rt.rpc(id, "ping", json!({}), "page");
    let t = Instant::now();
    while ping().await.unwrap()["turns"] != 1 {
      assert!(t.elapsed() < Duration::from_secs(5), "{id}: the event never counted");
      tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(ping().await.unwrap(), json!({ "pong": true, "turns": 1 }), "{id}");
  }
  rt.stop_all().await;
}

#[tokio::test]
async fn a_runtime_answers_only_what_it_declared_and_keeps_its_store() {
  let Some((root, rt)) = setup() else { return };
  rt.sync(&[active(&root.path().join("a"), "h1", "")]).await;
  assert_eq!(rt.running(), ["rt"]);
  // Declared and handled; declared but narrowed away by initialize; never declared
  assert!(rt.has_hook("prompt") && !rt.has_hook("title") && !rt.has_hook("context"));
  let r = rt.hook("prompt", &json!({ "text": "hi" })).await;
  let v = r[0].result.as_ref().unwrap();
  assert_eq!((v["text"].as_str(), v["n"].as_u64()), (Some("hi"), Some(1)));
  assert_eq!(rt.hook("prompt", &json!({})).await[0].result.as_ref().unwrap()["n"], 2);
  let kv: Value = serde_json::from_slice(&std::fs::read(root.path().join(".data/rt.kv.json")).unwrap()).unwrap();
  assert_eq!(kv, json!({ "n": 2 }));
  // Events: only the families it subscribed to, built only when someone hears them
  assert!(rt.hears("session.created") && !rt.hears("turn.ended") && !rt.hears("text.delta"));
  rt.emit("turn.ended", || panic!("built for no one"));
  rt.emit("session.created", || json!({ "id": "s1" }));
  let events = root.path().join(".data/rt/events.ndjson");
  until(|| events.exists(), 3000).await;
  let ev: Value = serde_json::from_str(std::fs::read_to_string(&events).unwrap().lines().next().unwrap()).unwrap();
  assert_eq!((ev["type"].as_str(), ev["data"]["id"].as_str()), (Some("session.created"), Some("s1")));
  rt.stop_all().await;
}

#[tokio::test]
async fn a_new_version_takes_over_before_the_old_one_stops_and_nothing_runs_once_it_is_gone() {
  let Some((root, rt)) = setup() else { return };
  rt.sync(&[active(&root.path().join("a"), "h1", "")]).await;
  let old = rt.hook("prompt", &json!({})).await[0].result.as_ref().unwrap()["pid"].as_u64().unwrap();
  std::fs::write(root.path().join("b/plugin.mjs"), PLUGIN.replace("process.env.VERSION ?? 'v1'", "'v2'")).unwrap();
  rt.sync(&[active(&root.path().join("b"), "h2", "")]).await;
  let v = rt.hook("prompt", &json!({})).await[0].result.clone().unwrap();
  assert_eq!(v["version"], "v2");
  let new = v["pid"].as_u64().unwrap();
  assert_ne!(old, new);
  until(|| !alive(old), 3000).await;
  // The store outlives the version
  assert_eq!(v["n"], 2);
  rt.sync(&[]).await;
  assert!(rt.running().is_empty());
  until(|| !alive(new), 3000).await;
}

#[tokio::test]
async fn a_new_version_that_does_not_start_leaves_the_running_one_serving() {
  let Some((root, rt)) = setup() else { return };
  rt.sync(&[active(&root.path().join("a"), "h1", "")]).await;
  let old = rt.hook("prompt", &json!({})).await[0].result.as_ref().unwrap()["pid"].as_u64().unwrap();
  // v2 speaks another protocol, so its initialize is refused
  std::fs::write(root.path().join("b/plugin.mjs"), PLUGIN.replace("Number(process.env.PROTO ?? 1)", "2")).unwrap();
  rt.sync(&[active(&root.path().join("b"), "h2", "")]).await;
  let v = rt.hook("prompt", &json!({})).await[0].result.clone().unwrap();
  assert_eq!((v["version"].as_str(), v["pid"].as_u64()), (Some("v1"), Some(old)));
  assert!(rt.errors.read()["rt"].contains("previous one keeps running"));
  rt.stop_all().await;
}

#[tokio::test]
async fn two_stores_on_one_file_keep_each_others_keys() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("p.kv.json");
  // Two engines: each its own store over the same file
  let (a, b) = (Kv::new(path.clone()), Kv::new(path.clone()));
  assert_eq!(b.get("x"), Value::Null);
  a.change(|m| {
    m.insert("x".into(), json!(1));
  })
  .await
  .unwrap();
  b.change(|m| {
    m.insert("y".into(), json!(2));
  })
  .await
  .unwrap();
  assert_eq!((a.get("x"), a.get("y"), b.get("x")), (json!(1), json!(2), json!(1)));
  let big = "x".repeat(KV_MAX_BYTES);
  assert!(a.change(move |m| { m.insert("big".into(), json!(big)); }).await.unwrap_err().contains("more than"));
  assert_eq!(std::fs::read_dir(dir.path()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("tmp")).count(), 0);
}

#[tokio::test]
async fn slow_calls_pause_the_plugin_and_a_crash_starts_it_again() {
  let Some((root, rt)) = setup() else { return };
  rt.sync(&[active(&root.path().join("a"), "h1", "")]).await;
  for _ in 0..TRIP_AFTER {
    let e = rt.hook("permission", &json!({})).await[0].result.clone().unwrap_err();
    assert!(e.contains("timed out"), "{e}");
  }
  let e = rt.hook("prompt", &json!({})).await[0].result.clone().unwrap_err();
  assert!(e.contains("paused"), "{e}");
  assert!(rt.error("rt").unwrap().contains("paused"));
  // A crash: gone at once, back after the first pause
  rt.workers.read().get("rt").unwrap().tripped.lock().take();
  assert!(rt.hook("tool.before", &json!({})).await[0].result.is_err());
  until(|| rt.running().is_empty(), 3000).await;
  assert!(rt.error("rt").unwrap().contains("exited"));
  until(|| !rt.running().is_empty(), 5000).await;
  assert!(rt.hook("prompt", &json!({})).await[0].result.is_ok());
  assert!(rt.error("rt").is_none());
  rt.stop_all().await;
}

// A plugin written as a TypeScript definition: compiled by the engine, run with Node through the SDK's `start`
const DEFINED: &str = r#"import { definePlugin } from '@acpira/plugin';
import { label } from './label';

type Ctx = { storage: { get(k: string): Promise<unknown>; set(k: string, v: unknown): Promise<unknown> }; schedules: { set(list: unknown[]): Promise<unknown> } };

let active = false;
export default definePlugin({
  async activate(ctx: Ctx) {
    active = true;
    await ctx.storage.set('activated', true);
    await ctx.schedules.set([{ id: 'own', cron: '0 3 * * *' }]);
    return () => { active = false; };
  },
  migrate: async (from: string, to: string, ctx: Ctx) => ctx.storage.set('migrated', `${from}->${to}`),
  hooks: { prompt: ({ text }: { text: string }) => (text.includes('deploy') ? { context: label('ship') } : null) },
  methods: {
    ping: async (_p: unknown, ctx: Ctx) => ({ active, migrated: await ctx.storage.get('migrated') }),
  },
  tools: { stat: async (args: { n?: number }) => `n=${args.n ?? 0}` },
  schedules: { daily: async (ctx: { due: number }) => ({ ran: ctx.due }), '*': async (ctx: { due: number; id: string }) => ({ own: ctx.id, due: ctx.due }) },
  commands: { review: (args: string) => `Review ${args || 'everything'}` },
});
"#;

#[tokio::test]
async fn a_typescript_definition_runs_compiled_through_the_sdk() {
  let Some((root, rt)) = setup() else { return };
  let dir = root.path().join("defined");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("plugin.ts"), DEFINED).unwrap();
  std::fs::write(dir.join("label.ts"), "export const label = (s: string): string => `Use make ${s}.`;\n").unwrap();
  let manifest_for = |version: &str| {
    let json = format!(
      r#"{{ "schema": 1, "id": "defined", "version": "{version}", "description": "d",
          "contributes": {{
            "runtime": {{ "main": "plugin.ts", "hooks": ["prompt"], "methods": ["ping"], "dynamicSchedules": true }},
            "tools": [{{ "name": "stat", "description": "Stat", "input": {{ "type": "object" }} }}],
            "schedules": [{{ "id": "daily", "cron": "0 9 * * *" }}],
            "commands": [{{ "name": "review", "description": "Review" }}]
          }} }}"#
    );
    let (m, mut f) = manifest::parse(json.as_bytes()).unwrap();
    manifest::check(&m, "defined", &dir, &|p| p == "node", &mut f);
    assert!(f.ok(), "{f:?}");
    m
  };
  // A first version, then a second one, so `migrate` is told where it came from
  for (hash, version) in [("v1", "1.0.0"), ("v2", "1.1.0")] {
    rt.sync(&[Arc::new(Active { id: "defined".into(), hash: hash.into(), dir: dir.clone(), manifest: manifest_for(version) })]).await;
    assert_eq!(rt.running().len(), 1, "{:?}", rt.errors.read());
  }
  assert!(root.path().join(crate::plugins::build::BUILD).join("defined").is_dir(), "compiled under the plugins root");
  let ping = rt.rpc("defined", "ping", json!(null), "page").await.unwrap();
  assert_eq!(ping, json!({ "active": true, "migrated": "1.0.0->1.1.0" }));
  let replies = rt.hook("prompt", &json!({ "text": "deploy it" })).await;
  assert_eq!(replies[0].result.as_ref().unwrap(), &json!({ "context": "Use make ship." }));
  let ctx = crate::plugins::run::CallContext::default();
  assert_eq!(rt.tool("defined", "stat", &json!({ "n": 3 }), &ctx).await.unwrap(), "n=3");
  assert_eq!(rt.run_schedule("defined", "daily", 42).await.unwrap(), json!({ "ran": 42 }));
  // The one `activate` set itself, answered by `*`
  assert_eq!(rt.run_schedule("defined", "own", 7).await.unwrap(), json!({ "own": "own", "due": 7 }));
  // The loop: at 9:00 the day's run starts once; the next morning at 9:30 the missed 9:00 catches up
  let records = Arc::new(crate::plugins::schedule::Records::new(root.path()));
  let log: LogFn = Arc::new(|_: &str| {});
  let nine = chrono::Local.with_ymd_and_hms(2026, 3, 4, 9, 0, 5).earliest().unwrap();
  // (with it the 3:00 run of the schedule the process set itself)
  for (now, runs) in [(nine, 1), (nine, 0), (nine + chrono::Duration::minutes(24 * 60 + 30), 2)] {
    let started = crate::plugins::schedule::tick(&rt, &records, now, &log).await;
    assert_eq!(started.len(), runs, "at {now}");
    for h in started {
      h.await.unwrap();
    }
  }
  let r = records.read().remove(&crate::plugins::schedule::key("defined", "daily")).unwrap();
  assert_eq!((r.last_due, r.error, r.failures, r.running_until), (Some((nine + chrono::Duration::days(1)).timestamp_millis() - 5000), None, 0, None));
  // A command without a prompt is answered in code, though the manifest does not list the `command` hook
  let answer = rt.hook_of("defined", "command", json!({ "name": "review", "arguments": "the diff" })).await.unwrap().unwrap();
  assert_eq!(answer, json!({ "text": "Review the diff" }));
  rt.stop_all().await;
}

#[tokio::test]
async fn two_engines_starting_a_new_version_migrate_its_data_once() {
  let Some((root, rt)) = setup() else { return };
  let dir = root.path().join("mig");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(
    dir.join("plugin.ts"),
    "import { definePlugin } from '@acpira/plugin';\nexport default definePlugin({\n  migrate: async (_from: string, _to: string, ctx: any) => {\n    await new Promise(r => setTimeout(r, 300));\n    await ctx.storage.set('ran-' + process.pid, true);\n  },\n});\n",
  )
  .unwrap();
  let active = |hash: &str, version: &str| {
    let json = format!(r#"{{ "schema": 1, "id": "mig", "version": "{version}", "description": "d", "contributes": {{ "runtime": {{ "main": "plugin.ts" }} }} }}"#);
    Arc::new(Active { id: "mig".into(), hash: hash.into(), dir: dir.clone(), manifest: manifest::parse(json.as_bytes()).unwrap().0 })
  };
  rt.sync(&[active("v1", "1.0.0")]).await;
  rt.stop_all().await;
  // A second engine on the same data folder
  let (a, b) = (Runtimes::new(root.path().join(".data"), Arc::new(|_: &str| {})), Runtimes::new(root.path().join(".data"), Arc::new(|_: &str| {})));
  a.enable(None);
  b.enable(None);
  let v2 = [active("v2", "2.0.0")];
  tokio::join!(a.sync(&v2), b.sync(&v2));
  assert_eq!((a.running().len(), b.running().len()), (1, 1), "{:?} {:?}", a.errors.read(), b.errors.read());
  let kv: Value = serde_json::from_slice(&std::fs::read(root.path().join(".data/mig.kv.json")).unwrap()).unwrap();
  let runs = kv.as_object().unwrap().keys().filter(|k| k.starts_with("ran-")).count();
  assert_eq!((runs, kv["__acpira.version"].clone(), kv.get("__acpira.migrating")), (1, json!("2.0.0"), None), "{kv}");
  a.stop_all().await;
  b.stop_all().await;
}

#[tokio::test]
async fn the_check_refuses_a_runtime_that_speaks_another_protocol() {
  let Some((root, rt)) = setup() else { return };
  let a = active(&root.path().join("a"), "h1", "");
  let with = |command: Option<Vec<String>>| {
    let mut m = a.manifest.clone();
    if let (Some(rt), Some(c)) = (m.contributes.runtime.as_mut(), command) {
      rt.command = c;
    }
    m
  };
  rt.probe("rt", "h1", &a.dir, &with(None)).await.unwrap();
  let bad = with(Some(vec!["sh".into(), "-c".into(), "PROTO=2 exec node plugin.mjs".into()]));
  let e = rt.probe("rt", "h1", &a.dir, &bad).await.unwrap_err();
  assert!(e.contains("protocol 2"), "{e}");
  let silent = with(Some(vec!["sleep".into(), "30".into()]));
  let t = Instant::now();
  let e = rt.probe("rt", "h1", &a.dir, &silent).await.unwrap_err();
  assert!(e.contains("no answer") && t.elapsed() < INIT_TIMEOUT + Duration::from_secs(4), "{e}");
}

#[tokio::test]
async fn a_listener_reporting_addr_in_use_is_retried_after_the_port_is_released() {
  let Some((root, rt)) = setup() else { return };
  let a = active(&root.path().join("a"), "h1", "");
  let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
  let port = occupied.local_addr().unwrap().port();
  std::fs::write(a.dir.join("port"), port.to_string()).unwrap();
  std::fs::write(a.dir.join("plugin.mjs"), r#"
    import {createServer} from 'node:net';
    import {readFileSync} from 'node:fs';
    import {createInterface} from 'node:readline';
    createInterface({input:process.stdin}).on('close', () => process.exit(0)).on('line', line => {
      const m = JSON.parse(line);
      if (m.method === 'shutdown') return process.exit(0);
      if (m.method !== 'initialize') return;
      const reply = body => console.log(JSON.stringify({jsonrpc:'2.0',id:m.id,...body}));
      createServer(s => s.end()).on('error', e => reply({error:{code:-32000,message:e.code}}))
        .listen(Number(readFileSync('port')), '127.0.0.1', () => reply({result:{protocolVersion:1}}));
    });
  "#).unwrap();
  rt.sync(&[a]).await;
  assert!(rt.running().is_empty());
  assert!(rt.error("rt").unwrap().contains("EADDRINUSE"));
  drop(occupied);
  rt.wait_for_snapshot("rt", "h1").await.unwrap();
  assert!(rt.error("rt").is_none());
  tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
  rt.stop_all().await;
}

#[tokio::test]
async fn graceful_worker_exit_also_reclaims_its_listener_helper() {
  let Some((root, rt)) = setup() else { return };
  let a = active(&root.path().join("a"), "h1", "");
  std::fs::write(a.dir.join("plugin.mjs"), r#"
    import {spawn} from 'node:child_process';
    import {createInterface} from 'node:readline';
    import {writeFileSync} from 'node:fs';
    createInterface({input:process.stdin}).on('line', m => {
      const {id, method} = JSON.parse(m);
      if (method === 'shutdown') { writeFileSync('stopped', 'yes'); process.exit(0); }
      if (method !== 'initialize') return;
      const helper = spawn(process.execPath, ['-e', `
        const s = require('node:net').createServer(sock => sock.write('ready\\n'));
        s.listen(0, '127.0.0.1', () => process.stdout.write(s.address().port + '\\n'));
        setTimeout(() => process.exit(0), 15000);
      `], {stdio:['ignore','pipe','ignore']});
      createInterface({input:helper.stdout}).once('line', port => {
        writeFileSync('port', port);
        console.log(JSON.stringify({jsonrpc:'2.0',id,result:{protocolVersion:1}}));
      });
    });
  "#).unwrap();
  rt.sync(std::slice::from_ref(&a)).await;
  let port: u16 = std::fs::read_to_string(a.dir.join("port")).unwrap().parse().unwrap();
  use tokio::io::AsyncBufReadExt;
  let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
  let mut lines = tokio::io::BufReader::new(tcp).lines();
  assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("ready"));
  rt.stop_all().await;
  assert!(a.dir.join("stopped").exists(), "worker received graceful shutdown");
  // This connection belongs to this exact helper. Another concurrent test may already
  // have reclaimed its ephemeral port by the time stop_all returns.
  assert!(tokio::time::timeout(Duration::from_secs(1), lines.next_line()).await.expect("listener helper survived the worker").unwrap().is_none());
}

const SURFACES_PLUGIN: &str = r#"
import { definePlugin } from '@acpira/plugin';
export default definePlugin({
  methods: {
    publish: async (_p: unknown, ctx: any) => {
      await ctx.rows.set([{
        folder: '/Users/dev/app/',
        rows: [{
          id: 'r1',
          lead: { kind: 'icon', icon: 'workflow' },
          title: 'Pipeline',
          children: [{ id: 'c1', lead: { kind: 'avatar', text: 'A', hue: 210, ring: 'working' }, name: 'Ada', title: 'Build', state: 'working', view: 's1' }],
        }],
      }]);
      const v = await ctx.view.set({
        id: 's1',
        title: 'Build Stage',
        subtitle: 'Ada',
        lead: { kind: 'avatar', text: 'A', hue: 210, ring: 'working' },
        cwd: '/Users/dev/app',
        gate: { line: 'Read-only preview', action: { label: 'Claim' } },
        turns: [{ role: 'user', author: { name: 'Ada', hue: 210 }, text: 'Starting' }],
      });
      await ctx.ui.composer({
        text: 'Handoff: ',
        replace: true,
        session: 'sess-next',
        attachments: [{ kind: 'text', name: 'handoff.md', text: '# Notes' }],
      });
      await ctx.ui.open(v.session);
      return v;
    },
    drop_view: async (_p: unknown, ctx: any) => ctx.view.delete('s1'),
  },
});
"#;

#[tokio::test]
async fn rows_views_open_and_composer_attachments_roundtrip_and_clear_on_stop() {
  use acpira_shared::protocol::HostMsg;
  let Some((root, rt)) = setup() else { return };
  let pushed: Arc<parking_lot::Mutex<Vec<HostMsg>>> = Arc::new(parking_lot::Mutex::new(Vec::new()));
  let pushed_sink = pushed.clone();
  let _page_id = rt.subscribe_pages(Arc::new(move |m| pushed_sink.lock().push(m)));

  let dir = root.path().join("team");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("plugin.ts"), SURFACES_PLUGIN).unwrap();
  let json = r#"{ "schema": 1, "id": "team", "version": "1.0.0", "description": "d",
    "contributes": { "runtime": { "main": "plugin.ts", "methods": ["publish", "drop_view", "rows.open"] } } }"#;
  let (m, mut f) = manifest::parse(json.as_bytes()).unwrap();
  manifest::check(&m, "team", &dir, &|p| p == "node", &mut f);
  assert!(f.ok(), "{f:?}");
  rt.sync(&[Arc::new(Active { id: "team".into(), hash: "h1".into(), dir, manifest: m })]).await;

  let res = rt.rpc("team", "publish", json!(null), "page").await.unwrap();
  assert_eq!(res["session"], "plugin:team:s1");
  assert_eq!(rt.plugin_rows().len(), 1);
  assert_eq!(rt.plugin_rows()[0].folder, "/Users/dev/app");
  let view = rt.surfaces().get_view("plugin:team:s1").expect("hosted view stored");
  assert_eq!(view.cwd(), "/Users/dev/app");
  assert_eq!(view.meta().and_then(|m| m.gate.as_ref()).map(|g| g.line.as_str()), Some("Read-only preview"));

  let msgs = pushed.lock().clone();
  assert!(msgs.iter().any(|m| matches!(m, HostMsg::PluginRows { groups } if groups.len() == 1)), "expected PluginRows push");
  assert!(
    msgs.iter().any(|m| matches!(m, HostMsg::PluginComposer { plugin, text, replace: true, session, attachments }
      if plugin == "team" && text == "Handoff: " && session.as_deref() == Some("sess-next") && attachments.len() == 1)),
    "expected PluginComposer push with attachment"
  );
  assert!(
    msgs.iter().any(|m| matches!(m, HostMsg::PluginOpen { plugin, session } if plugin == "team" && session == "plugin:team:s1")),
    "expected PluginOpen push"
  );

  let del = rt.rpc("team", "drop_view", json!(null), "page").await.unwrap();
  assert_eq!(del["deleted"], true);
  assert!(rt.surfaces().get_view("plugin:team:s1").is_none());

  // Disabling the plugin drops its live rows and broadcasts an empty PluginRows list
  rt.sync(&[]).await;
  assert!(rt.plugin_rows().is_empty());
  assert!(matches!(pushed.lock().last(), Some(HostMsg::PluginRows { groups }) if groups.is_empty()));
}

const MENTIONS_PLUGIN: &str = r#"
import { definePlugin } from '@acpira/plugin';
export default definePlugin({
  async activate(ctx: any) {
    await ctx.mentions.set([
      {
        id: 'issues',
        label: 'Issues',
        description: 'Open repository issues',
        icon: 'circle-dot',
        aliases: ['issue'],
        searchMethod: 'mentions.search',
        resolveMethod: 'mentions.resolve',
        items: [{ id: 'ISS-41', label: 'ISS-41', detail: 'Cached issue' }],
      },
    ]);
  },
  methods: {
    'mentions.search': ({ query }: any) => ({
      items: [{ id: 'ISS-42', label: 'ISS-42', detail: `Matched ${query}` }],
    }),
    'mentions.resolve': ({ id }: any) => ({
      draft: { kind: 'text', name: id, text: `Resolved ${id}`, context: { sourceId: 'plugin:tracker:issues', sourceName: 'Issues' } },
    }),
  },
});
"#;

#[tokio::test]
async fn plugin_mentions_roundtrip_and_clear_on_disable() {
  use acpira_shared::protocol::HostMsg;
  let Some((root, rt)) = setup() else { return };
  let pushed = Arc::new(parking_lot::Mutex::new(Vec::<HostMsg>::new()));
  let pushed_sink = pushed.clone();
  let _page_id = rt.subscribe_pages(Arc::new(move |m| pushed_sink.lock().push(m)));

  let dir = root.path().join("tracker");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("plugin.ts"), MENTIONS_PLUGIN).unwrap();
  let json = r#"{ "schema": 1, "id": "tracker", "version": "1.0.0", "description": "d",
    "contributes": { "runtime": { "main": "plugin.ts", "methods": ["mentions.search", "mentions.resolve"] } } }"#;
  let (m, mut f) = manifest::parse(json.as_bytes()).unwrap();
  manifest::check(&m, "tracker", &dir, &|p| p == "node", &mut f);
  assert!(f.ok(), "{f:?}");
  rt.sync(&[Arc::new(Active { id: "tracker".into(), hash: "h1".into(), dir, manifest: m })]).await;

  assert_eq!(rt.plugin_mentions().len(), 1);
  assert_eq!(rt.plugin_mentions()[0].id, "issues");
  assert!(pushed.lock().iter().any(|m| matches!(m, HostMsg::PluginMentions { sources } if sources.len() == 1)));

  let search = rt.rpc("tracker", "mentions.search", json!({ "source": "issues", "query": "drag" }), "page").await.unwrap();
  assert_eq!(search["items"][0]["id"], "ISS-42");
  let resolved = rt.rpc("tracker", "mentions.resolve", json!({ "source": "issues", "id": "ISS-42" }), "page").await.unwrap();
  assert_eq!(resolved["draft"]["name"], "ISS-42");

  // Disabling the plugin drops its live mention sources and broadcasts an empty list
  rt.sync(&[]).await;
  assert!(rt.plugin_mentions().is_empty());
  assert!(matches!(pushed.lock().last(), Some(HostMsg::PluginMentions { sources }) if sources.is_empty()));
}

const RELAYS_PLUGIN: &str = r#"
import { definePlugin } from '@acpira/plugin';
export default definePlugin({
  methods: {
    set_relays: async (p: any, ctx: any) => ctx.relays.set(p),
    status: async (_p: unknown, ctx: any) => ctx.relays.status(),
  },
});
"#;

#[tokio::test]
async fn plugin_relays_roundtrip_validate_and_clear_on_stop() {
  struct StubRelayHost;
  impl RelayHost for StubRelayHost {
    fn set_plugin_relays(&self, _pr: acpira_shared::devices::PluginRelays) -> acpira_rpc::rpc::BoxFuture<bool> {
      Box::pin(async { false })
    }
    fn relay_status(&self) -> acpira_rpc::rpc::BoxFuture<Value> {
      Box::pin(async { json!({ "enabled": false, "running": false, "mode": "n0", "relay": null, "relayConnected": false, "pluginRelays": [], "devices": [] }) })
    }
  }

  let Some((root, rt)) = setup() else { return };
  rt.set_relay_host(Arc::new(StubRelayHost));

  let dir = root.path().join("relay-plugin");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("plugin.ts"), RELAYS_PLUGIN).unwrap();
  let json = r#"{ "schema": 1, "id": "relay-plugin", "name": "Relay Plugin", "version": "1.0.0", "description": "d",
    "contributes": { "runtime": { "main": "plugin.ts", "methods": ["set_relays", "status"] } } }"#;
  let (m, mut f) = manifest::parse(json.as_bytes()).unwrap();
  manifest::check(&m, "relay-plugin", &dir, &|p| p == "node", &mut f);
  assert!(f.ok(), "{f:?}");
  rt.sync(&[Arc::new(Active { id: "relay-plugin".into(), hash: "h1".into(), dir, manifest: m })]).await;

  let res = rt
    .rpc("relay-plugin", "set_relays", json!({ "relays": [{ "url": "https://relay.example.com", "token": "sk-test", "label": "CN" }], "fallback": true }), "page")
    .await
    .unwrap();
  assert_eq!(res["relays"], 1);
  let live = rt.live_relays();
  assert_eq!(live.len(), 1);
  assert_eq!(live[0].plugin, "relay-plugin");
  assert_eq!(live[0].plugin_name.as_deref(), Some("Relay Plugin"));
  assert_eq!(live[0].relays[0].url, "https://relay.example.com");
  assert_eq!(live[0].relays[0].token.as_deref(), Some("sk-test"));

  let st = rt.rpc("relay-plugin", "status", json!(null), "page").await.unwrap();
  assert_eq!(st["running"], false);
  assert_eq!(st["mode"], "n0");

  // Invalid relay URL is rejected without dropping existing relays
  let err = rt.rpc("relay-plugin", "set_relays", json!({ "relays": [{ "url": "wss://bad.example.com" }] }), "page").await.unwrap_err();
  assert!(err.contains("http(s)"), "{err}");
  assert_eq!(rt.live_relays().len(), 1);

  // Disabling the plugin drops its in-memory relays
  rt.sync(&[]).await;
  assert!(rt.live_relays().is_empty());
}
