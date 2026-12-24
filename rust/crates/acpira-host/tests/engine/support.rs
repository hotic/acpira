//! Assertion helpers with the vitest semantics the suites were written against

#![allow(dead_code, reason = "each suite uses only some of the helpers")]

use serde::Serialize;
use serde_json::Value;

pub fn v(x: impl Serialize) -> Value {
  serde_json::to_value(x).expect("serializable")
}

fn num_eq(a: &Value, b: &Value) -> bool {
  match (a.as_f64(), b.as_f64()) {
    (Some(x), Some(y)) => x == y,
    _ => false,
  }
}

fn mismatch(actual: &Value, pattern: &Value, path: &str) -> Option<String> {
  match pattern {
    // toMatchObject({ k: undefined }): the key is absent (or null)
    Value::Null => (!actual.is_null()).then(|| format!("{path}: expected absent/null, got {actual}")),
    Value::Object(p) => {
      let Some(a) = actual.as_object() else { return Some(format!("{path}: expected an object, got {actual}")) };
      p.iter().find_map(|(k, pv)| mismatch(a.get(k).unwrap_or(&Value::Null), pv, &format!("{path}.{k}")))
    }
    Value::Array(p) => {
      let Some(a) = actual.as_array() else { return Some(format!("{path}: expected an array, got {actual}")) };
      if a.len() != p.len() {
        return Some(format!("{path}: expected {} items, got {} ({actual})", p.len(), a.len()));
      }
      a.iter().zip(p).enumerate().find_map(|(i, (av, pv))| mismatch(av, pv, &format!("{path}[{i}]")))
    }
    Value::Number(_) => (!num_eq(actual, pattern)).then(|| format!("{path}: expected {pattern}, got {actual}")),
    _ => (actual != pattern).then(|| format!("{path}: expected {pattern}, got {actual}")),
  }
}

/// toMatchObject: every key of the pattern matches recursively (a null pattern means absent), arrays match item by item
#[track_caller]
pub fn expect_match(actual: impl Serialize, pattern: Value) {
  let actual = v(actual);
  if let Some(m) = mismatch(&actual, &pattern, "$") {
    panic!("{m}\nactual: {}", serde_json::to_string_pretty(&actual).unwrap_or_default());
  }
}

/// toEqual on the serialized form (absent and undefined fields are the same thing there)
#[track_caller]
pub fn expect_eq(actual: impl Serialize, expected: Value) {
  let actual = v(actual);
  let expected = strip_nulls(expected);
  assert_eq!(strip_nulls(actual), expected);
}

fn strip_nulls(v: Value) -> Value {
  match v {
    Value::Object(m) => Value::Object(m.into_iter().filter(|(_, x)| !x.is_null()).map(|(k, x)| (k, strip_nulls(x))).collect()),
    Value::Array(a) => Value::Array(a.into_iter().map(strip_nulls).collect()),
    Value::Number(n) => n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9.0e15).map(|f| Value::from(f as i64)).unwrap_or(Value::Number(n)),
    other => other,
  }
}

/// not.toHaveProperty(key)
#[track_caller]
pub fn expect_absent(actual: impl Serialize, key: &str) {
  let actual = v(actual);
  let mut cur = &actual;
  for part in key.split('.') {
    match cur.get(part) {
      Some(next) if !next.is_null() => cur = next,
      _ => return,
    }
  }
  panic!("expected no `{key}`, got {cur} in {actual}");
}

/// Pins the thread's clock for the guard's lifetime
pub struct Clock;

impl Clock {
  pub fn at(ms: i64) -> Clock {
    acpira_host::util::mock_now(Some(ms));
    Clock
  }
  pub fn set(&self, ms: i64) {
    acpira_host::util::mock_now(Some(ms));
  }
}

impl Drop for Clock {
  fn drop(&mut self) {
    acpira_host::util::mock_now(None);
  }
}

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acpira_host::acp::agents::registry::AgentRegistry;
use acpira_host::acp::session::{AcpSession, CompactionPolicy, SessionDeps, SessionPolicy};
use acpira_host::store::transcript_store::TranscriptStore;

/// test/fake-agent.ts, bundled into one ES module that node runs directly (a SIGKILL reaches the agent itself)
pub struct FakeAgent {
  pub root: PathBuf,
  /// The bundle, built once per test process
  pub script: PathBuf,
}

/// esbuild's flags for the fake agent; test/globalSetup.ts builds the vitest copy with the same ones
const BUNDLE_FLAGS: [&str; 4] = ["--bundle", "--platform=node", "--format=esm", "--log-level=warning"];

/// One file per spawn instead of tsx transpiling the script and resolving the SDK's modules: with dozens of agents
/// starting in parallel that start-up dominated the suite, and on Windows every opened file also goes through the
/// antivirus filter. None when node_modules are not installed.
fn bundle(root: &std::path::Path) -> Option<PathBuf> {
  static BUNDLE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
  BUNDLE
    .get_or_init(|| {
      let esbuild = root.join("node_modules/esbuild/bin/esbuild");
      let source = root.join("test/fake-agent.ts");
      if !esbuild.is_file() || !source.is_file() {
        eprintln!("skipped: {} is missing (run `pnpm install` in the repository root)", esbuild.display());
        return None;
      }
      let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
      let out = dir.join("fake-agent.mjs");
      // Built aside and renamed into place: another test process may be starting agents from the current copy
      let tmp = dir.join(format!("fake-agent.{}.mjs", std::process::id()));
      // esbuild's install script swaps bin/esbuild for the native binary where it can (macOS / Linux); elsewhere it
      // stays the node launcher
      let script = std::fs::read(&esbuild).is_ok_and(|b| b.starts_with(b"#!"));
      let mut cmd = if script {
        let mut c = std::process::Command::new("node");
        c.arg(&esbuild);
        c
      } else {
        std::process::Command::new(&esbuild)
      };
      let status = cmd
        .arg(&source)
        .args(BUNDLE_FLAGS)
        .arg(format!("--outfile={}", tmp.display()))
        .status()
        .expect("node runs esbuild");
      assert!(status.success(), "esbuild could not bundle {}", source.display());
      // node opens the running copy with delete sharing, so the rename replaces it; should it still fail, this process
      // keeps its own copy
      Some(if std::fs::rename(&tmp, &out).is_ok() { out } else { tmp })
    })
    .clone()
}

impl FakeAgent {
  /// None when the repository's node_modules are not installed (a Rust-only checkout): the calling test is skipped
  pub fn locate() -> Option<FakeAgent> {
    // Drive spelling, not `\\?\` verbatim: node cannot resolve its main module through a verbatim path
    let root = acpira_host::platform::paths::canonical_for_cli(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")).ok()?;
    let script = bundle(&root)?;
    Some(FakeAgent { root, script })
  }

  /// The fake agent's arguments after `node`
  pub fn args(&self) -> Vec<String> {
    vec![self.script.to_string_lossy().into_owned()]
  }

  /// The acpira.agents entry for the fake agent under id `fake`, merged with `extra` (env, modes, ignoreModes, …)
  pub fn setting(&self, extra: Value) -> Value {
    self.setting_as("fake", extra)
  }

  /// The same entry under another id (a custom entry with a built-in id replaces that agent: its quirks, the fake's wire)
  pub fn setting_as(&self, id: &str, extra: Value) -> Value {
    let mut entry = serde_json::json!({
      "name": "Fake",
      "command": "node",
      "args": self.args(),
      "login": "echo login",
    });
    if let (Some(e), Value::Object(x)) = (entry.as_object_mut(), extra) {
      e.extend(x);
    }
    let mut out = serde_json::Map::new();
    out.insert(id.to_owned(), entry);
    Value::Object(out)
  }
}

/// Skips the test (returns) when the fake agent cannot run here
#[macro_export]
macro_rules! fake_or_skip {
  () => {
    match $crate::support::FakeAgent::locate() {
      Some(f) => f,
      None => return,
    }
  };
}

/// What AcpSession tests build their sessions from: a registry holding the fake agent, a blob store in a temp dir, a log
pub struct Harness {
  pub deps: SessionDeps,
  pub logs: Arc<Mutex<Vec<String>>>,
  pub changes: Arc<AtomicUsize>,
  pub dir: tempfile::TempDir,
  pub agent: String,
  listeners: Arc<Mutex<Vec<tokio::sync::mpsc::UnboundedSender<()>>>>,
}

/// A session policy a test sets piece by piece; what it leaves out answers like `InertPolicy`
#[derive(Default)]
pub struct TestPolicy {
  pub compaction: Option<CompactionFn>,
  pub auto_title: bool,
  pub plan_auto_approve: bool,
  pub claim: Option<ClaimFn>,
  /// The CLIs a host-owned sidekick can run in
  pub sidekick: Vec<acpira_host::acp::session::host_sidekick::SidekickSource>,
}

pub type CompactionFn = Arc<dyn Fn() -> CompactionPolicy + Send + Sync>;
pub type ClaimFn = Arc<dyn Fn(&str) -> Result<u64, String> + Send + Sync>;

impl SessionPolicy for TestPolicy {
  fn compaction(&self) -> Option<CompactionPolicy> {
    self.compaction.as_ref().map(|f| f())
  }

  fn auto_title(&self) -> bool {
    self.auto_title
  }

  fn plan_auto_approve(&self, _agent: &str) -> bool {
    self.plan_auto_approve
  }

  fn claim(&self, session: &str) -> Option<Result<u64, String>> {
    self.claim.as_ref().map(|f| f(session))
  }

  fn sidekick_sources(&self, _from: Option<String>) -> acpira_host::acp::transport::rpc::BoxFuture<Vec<acpira_host::acp::session::host_sidekick::SidekickSource>> {
    let sources = self.sidekick.clone();
    Box::pin(async move { sources })
  }
}

impl Harness {
  pub fn new(fake: &FakeAgent, extra: Value) -> Harness {
    Harness::with_compaction(fake, extra, None)
  }

  pub fn with_compaction(fake: &FakeAgent, extra: Value, compaction: Option<CompactionPolicy>) -> Harness {
    Harness::with_compaction_fn(fake, extra, compaction.map(|p| Arc::new(move || p) as Arc<dyn Fn() -> CompactionPolicy + Send + Sync>))
  }

  pub fn with_compaction_fn(fake: &FakeAgent, extra: Value, compaction: Option<Arc<dyn Fn() -> CompactionPolicy + Send + Sync>>) -> Harness {
    Harness::build(fake, "fake", extra, compaction)
  }

  /// The fake agent registered under a built-in id, so that agent's host-side quirks apply
  pub fn for_agent(fake: &FakeAgent, id: &str, extra: Value) -> Harness {
    Harness::build(fake, id, extra, None)
  }

  fn build(fake: &FakeAgent, id: &str, extra: Value, compaction: Option<Arc<dyn Fn() -> CompactionPolicy + Send + Sync>>) -> Harness {
    let dir = tempfile::tempdir().expect("temp dir");
    let logs = Arc::new(Mutex::new(vec![]));
    let changes = Arc::new(AtomicUsize::new(0));
    let listeners: Arc<Mutex<Vec<tokio::sync::mpsc::UnboundedSender<()>>>> = Arc::new(Mutex::new(vec![]));
    let (l, c, ls) = (logs.clone(), changes.clone(), listeners.clone());
    let log: acpira_host::store::transcript_store::LogFn = Arc::new(move |line: &str| l.lock().unwrap().push(line.to_owned()));
    let deps = SessionDeps {
      registry: Arc::new(AgentRegistry::new(&fake.setting_as(id, extra))),
      log: log.clone(),
      on_change: Arc::new(move |_, _| {
        c.fetch_add(1, Ordering::SeqCst);
        ls.lock().unwrap().retain(|tx| tx.send(()).is_ok());
      }),
      blobs: TranscriptStore::new(dir.path().join("sessions"), log, None),
      notify: None,
      accounts: None,
      policy: Arc::new(TestPolicy { compaction, ..TestPolicy::default() }),
      pool: None,
      shared_mcp: None,
      plugin_hooks: None,
      plugin_prompts: None,
      data_home: None,
      plugin_runtime: None,
      host_mcp: None,
      remote: None,
    };
    Harness { deps, logs, changes, dir, agent: id.to_owned(), listeners }
  }

  /// What the session looked like after each change notification (the TS suites read the view inside onChange; the Rust
  /// callback must not lock the session back, so a task reads it right after instead)
  pub fn sample<T: Send + 'static>(&self, s: &Arc<AcpSession>, f: impl Fn(&acpira_shared::transcript::SessionView) -> T + Send + 'static) -> Arc<Mutex<Vec<T>>> {
    let seen = Arc::new(Mutex::new(vec![]));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    self.listeners.lock().unwrap().push(tx);
    let (out, s) = (seen.clone(), Arc::downgrade(s));
    tokio::spawn(async move {
      while rx.recv().await.is_some() {
        let Some(s) = s.upgrade() else { break };
        out.lock().unwrap().push(f(&s.view()));
      }
    });
    seen
  }

  pub fn session(&self, cwd: &str) -> Arc<AcpSession> {
    AcpSession::fresh(&self.agent, cwd, self.deps.clone(), None)
  }

  pub fn logs(&self) -> Vec<String> {
    self.logs.lock().unwrap().clone()
  }

  pub fn changes(&self) -> usize {
    self.changes.load(Ordering::SeqCst)
  }
}

/// How many turns a serialized view holds
#[track_caller]
pub fn turns_in(view: &Value) -> usize {
  view["turns"].as_array().expect("view.turns").len()
}

/// Whether the store at `dir` lists the session: its record file in the live directory, or (a store created with no
/// record files) its catalogue row outside the trash
pub fn listed(dir: &std::path::Path, id: &str) -> bool {
  dir.join(format!("{id}.json")).exists() || catalogued(dir, id) == Some(false)
}

/// Whether the session waits in the trash of the store at `dir`: its record file there, or a trashed catalogue row of a
/// store with no record files
pub fn trashed(dir: &std::path::Path, id: &str) -> bool {
  dir.join("trash").join(format!("{id}.json")).exists() || catalogued(dir, id) == Some(true)
}

/// A stubless store's database body: Some(whether it is trashed); None for a store that keeps record files or no body
fn catalogued(dir: &std::path::Path, id: &str) -> Option<bool> {
  let path = dir.join(acpira_host::store::db::DB_FILE);
  if !path.exists() {
    return None;
  }
  let db = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
  let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0)).ok()?;
  if version & (1 << 16) == 0 {
    return None;
  }
  db.query_row("SELECT trashed_at IS NOT NULL FROM session WHERE id = ?1 AND body = 'db'", [id], |row| row.get(0)).ok()
}

/// Make `dir` a store whose database keeps record files beside its bodies (a machine that had sessions before the
/// database): a record in the trash when the database is created decides it, and goes again
pub fn with_stubs(dir: &std::path::Path) {
  let seed = dir.join("trash").join("stub-seed.json");
  std::fs::create_dir_all(seed.parent().unwrap()).unwrap();
  std::fs::write(&seed, b"{}").unwrap();
  drop(acpira_host::store::db::SessionDb::open(dir).unwrap());
  std::fs::remove_file(seed).unwrap();
  // The trash it made, unless something else was in it
  let _ = std::fs::remove_dir(dir.join("trash"));
}

/// Polls until the condition holds (5 s by default in the TS suites)
pub async fn until(mut pred: impl FnMut() -> bool, ms: u64) {
  let t0 = Instant::now();
  while !pred() {
    assert!(t0.elapsed() < Duration::from_millis(ms), "timeout after {ms} ms");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

/// Disposes the session when the test ends, however it ends
pub struct Disposing(pub Arc<AcpSession>);

impl Drop for Disposing {
  fn drop(&mut self) {
    self.0.dispose();
  }
}

impl std::ops::Deref for Disposing {
  type Target = Arc<AcpSession>;
  fn deref(&self) -> &Arc<AcpSession> {
    &self.0
  }
}
