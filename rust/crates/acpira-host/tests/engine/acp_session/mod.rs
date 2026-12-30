//! test/AcpSession.test.ts: the session state machine against test/fake-agent.ts

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use acpira_host::acp::session::AcpSession;
use acpira_host::store::record::SessionRecord;
use acpira_host::store::transcript_store::blob_name;
use acpira_host::util::iso_of_ms;
use acpira_shared::attachments::MAX_IMAGE_BYTES;
use acpira_shared::transcript::{Draft, GoalAction, Turn};

use crate::fake_or_skip;
use crate::support::{Disposing, FakeAgent, Harness, TestPolicy, expect_absent, expect_eq, expect_match, turns_in, until, v};

mod prompts;
mod plans;
mod permissions;
mod controls;
mod retry;
mod queue;
mod steer;
mod fx_steer;
mod goal;
mod compaction;
mod lifecycle;
mod continuity;
mod auth;
mod fork;
mod edit;
mod edit_context;
mod failures;
mod shared_mcp;
mod ultracode;
mod autonomous;
mod late_reply;
pub mod decision_fixture;
mod hooks;
pub mod plugin_runtime;

// Grok-style synthesized modes: not provided by the protocol, declared in the registry
fn syn_modes() -> Value {
  json!([{ "id": "default", "name": "Agent" }, { "id": "plan", "name": "Plan" }, { "id": "yolo", "name": "Auto accept" }])
}

pub fn turns(j: Value) -> Vec<Turn> {
  serde_json::from_value(j).expect("turns")
}

pub fn drafts(j: Value) -> Vec<Draft> {
  serde_json::from_value(j).expect("drafts")
}

pub async fn prompt(s: &Arc<AcpSession>, text: &str) {
  s.prompt(text.into(), vec![], false, None, None).await;
}

/// A prompt left running in the background (the TS `const pending = s.prompt(…)`)
pub fn spawn_prompt(s: &Arc<AcpSession>, text: &str) -> tokio::task::JoinHandle<()> {
  tokio::spawn(s.prompt(text.into(), vec![], false, None, None))
}

pub fn view(s: &AcpSession) -> Value {
  v(s.view())
}

pub fn agent_blocks(view: &Value) -> Vec<Value> {
  view["turns"].as_array().unwrap().iter().filter(|t| t["role"] == "agent").flat_map(|t| t["blocks"].as_array().unwrap().clone()).collect()
}

pub fn find_block(view: &Value, ty: &str) -> Option<Value> {
  agent_blocks(view).into_iter().find(|b| b["type"] == ty)
}

pub fn has_block(s: &AcpSession, ty: &str) -> bool {
  find_block(&view(s), ty).is_some()
}

pub async fn wait_block(s: &AcpSession, ty: &str) -> Value {
  until(|| has_block(s, ty), 5000).await;
  find_block(&view(s), ty).unwrap()
}

pub fn last_turn(view: &Value) -> Value {
  view["turns"].as_array().unwrap().last().cloned().unwrap_or(Value::Null)
}

pub fn turn_at(view: &Value, i: isize) -> Value {
  let t = view["turns"].as_array().unwrap();
  let i = if i < 0 { t.len() as isize + i } else { i };
  t.get(i as usize).cloned().unwrap_or(Value::Null)
}

fn option_value(view: &Value, id: &str) -> Value {
  view["controls"]["options"].as_array().unwrap().iter().find(|o| o["id"] == id).map(|o| o["value"].clone()).unwrap_or(Value::Null)
}

fn blob(h: &Harness, sid: &str, name: &str) -> Option<Vec<u8>> {
  std::fs::read(h.dir.path().join("sessions").join(sid).join(name)).ok()
}

async fn started(h: &Harness, cwd: &str) -> Disposing {
  let s = Disposing(h.session(cwd));
  s.start().await;
  s
}

/// A file draft whose image read blocks until released: staging waits on a FIFO the way the TS suite gated saveBlob.
/// Holding an `O_RDWR` descriptor open on the FIFO lets readers enter `read()` without blocking in `open()`, and
/// `release()` atomically swaps the path to a regular file before writing and closing the FIFO so neither early nor
/// late `spawn_blocking` reads can hang after cancel or `TempDir` drop.
#[cfg(unix)]
struct StagingGate {
  writer: std::sync::Mutex<Option<std::fs::File>>,
  path: std::path::PathBuf,
  _dir: tempfile::TempDir,
}

#[cfg(unix)]
impl StagingGate {
  fn new() -> StagingGate {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gate.png");
    let c = std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap();
    // SAFETY: `c` is a NUL-terminated path that outlives the call
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    // Open O_RDWR | O_NONBLOCK so the FIFO stays open with a writer without blocking `new()` itself.
    let writer = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(&path).unwrap();
    StagingGate { writer: std::sync::Mutex::new(Some(writer)), path, _dir: dir }
  }
  fn draft(&self) -> Vec<Draft> {
    drafts(json!([{ "kind": "file", "uri": format!("file://{}", self.path.display()), "name": "gate.png" }]))
  }
  fn release(&self) {
    use std::io::Write;
    let Some(mut writer) = self.writer.lock().unwrap().take() else { return };
    // Atomically replace the FIFO directory entry with a regular file so any reader that has not opened it yet succeeds immediately.
    let tmp = self.path.with_extension("tmp");
    if std::fs::write(&tmp, b"png-bytes").is_ok() {
      let _ = std::fs::rename(&tmp, &self.path);
    }
    // Unblock any reader already blocked on the old FIFO inode and send EOF by closing `writer`.
    let _ = writer.write_all(b"png-bytes");
    drop(writer);
  }
}

#[cfg(unix)]
impl Drop for StagingGate {
  fn drop(&mut self) {
    self.release();
  }
}

/// `until` that answers instead of panicking, for a test that still has a `StagingGate` to release
#[cfg(unix)]
async fn settles(mut pred: impl FnMut() -> bool, ms: u64) -> bool {
  let wait = async {
    while !pred() {
      tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
  };
  tokio::time::timeout(std::time::Duration::from_millis(ms), wait).await.is_ok()
}

pub fn history_edit(s: &AcpSession, turn_index: usize, text: &str) -> acpira_shared::protocol::EditTurnRequest {
  let vw = s.view();
  let turn = v(&vw.turns[turn_index]);
  assert_eq!(turn["role"], "user", "expected a user turn");
  let retained: Vec<i64> = (0..turn["attachments"].as_array().map_or(0, |a| a.len()) as i64).collect();
  serde_json::from_value(json!({
    "sessionId": s.id, "turnIndex": turn_index, "turnCount": vw.turns.len(), "originalText": turn["text"], "turnId": turn["id"],
    "text": text, "retainedAttachments": retained, "attachments": [],
    "settings": acpira_shared::turn_settings::capture_turn_settings(&vw.controls),
  }))
  .unwrap()
}

fn agent_text(turn: &Value) -> String {
  turn["blocks"].as_array().into_iter().flatten().filter(|b| b["type"] == "text").filter_map(|b| b["markdown"].as_str()).collect()
}

/// Runs a call's synchronous prefix now (the TS call before its first await) and hands back the rest
pub fn claimed<T: Send + 'static>(fut: impl std::future::Future<Output = T> + Send + 'static) -> tokio::sync::oneshot::Receiver<T> {
  let (tx, rx) = tokio::sync::oneshot::channel();
  acpira_host::util::run_prefix(async move {
    let _ = tx.send(fut.await);
  });
  rx
}

/// How many turns the session's view holds
pub fn turn_count(s: &AcpSession) -> usize {
  turns_in(&view(s))
}

/// Waits (5 s) until the view holds exactly `n` turns
pub async fn wait_turns(s: &AcpSession, n: usize) {
  until(|| turn_count(s) == n, 5000).await;
}

/// The block an edit continuing in the native session puts ahead of the edited message
fn expect_superseded_note(block: &Value, original: &str) {
  expect_match(block, json!({ "type": "resource", "resource": { "mimeType": "text/plain" } }));
  assert!(block["resource"]["uri"].as_str().unwrap().starts_with("acpira://edit/"), "{block}");
  let text = block["resource"]["text"].as_str().unwrap();
  assert!(text.contains("superseded") && text.ends_with(&format!("Original message:\n{original}")), "{text}");
}

fn wire_prompt(turn: &Value) -> Value {
  serde_json::from_str::<Value>(&agent_text(turn)).expect("the fake echoes the prompt as JSON")
}

/// A harness whose fake agent keeps native sessions on disk, so a record reopened in a new session resumes its peer
fn native_harness(fake: &FakeAgent, env: Value) -> (Harness, tempfile::TempDir) {
  let dir = tempfile::tempdir().unwrap();
  let mut env = env;
  env["FAKE_SESSION_DIR"] = json!(dir.path());
  (Harness::new(fake, json!({ "env": env })), dir)
}

/// 'earlier-context' answered, then the UI-only history grown by one huge text block (the TS suites pushed it onto the
/// live transcript); the session is reopened on that record and resumes the same native session
async fn with_ui_history(h: &Harness, markdown: String) -> (Disposing, Value) {
  let first = started(h, "/tmp").await;
  prompt(&first, "earlier-context").await;
  grow_history(h, &first, markdown).await
}

/// Reopens `first`'s record with its turn 1 grown by a huge UI-only block
async fn grow_history(h: &Harness, first: &Arc<AcpSession>, markdown: String) -> (Disposing, Value) {
  let mut record = first.to_record();
  first.dispose();
  if let Some(Turn::Agent(a)) = record.turns.get_mut(1) {
    a.blocks.push(serde_json::from_value(json!({ "type": "text", "markdown": markdown })).unwrap());
  }
  let earlier = v(&record.turns[1]);
  (reopened(h, record).await, earlier)
}

/// A session that ran one turn, disposed, and the record it left
async fn ran_once(h: &Harness, cwd: &str) -> SessionRecord {
  let s = started(h, cwd).await;
  prompt(&s, "hi").await;
  s.to_record()
}

async fn reopened(h: &Harness, record: SessionRecord) -> Disposing {
  let s = Disposing(AcpSession::new(record, h.deps.clone()));
  s.start().await;
  s
}
