//! Agent-published session failures (JetBrains AIR sessionFailure) and async tasks

use super::*;
use super::late_reply::texts_of;

#[tokio::test(flavor = "multi_thread")]
async fn failure_retry_upserts_the_warning_revision_and_the_error_settles_the_turn() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "failure-retry").await;
  let turn = last_turn(&view(&s));
  expect_match(&turn, json!({ "stop": "error", "error": { "kind": "limit", "retryable": true, "failureId": "turn-1:error", "actions": ["retry"] } }));
  assert_eq!(turn["error"]["message"], "Rate limit exceeded\nTry again in a minute");
  // the retry warning (rev 1) only logs its attempt on the retry row; the reply text after it means that retry got
  // through, so the row reads recovered and the error (rev 2) is the only failure notice
  let notices: Vec<&Value> = turn["blocks"].as_array().unwrap().iter().filter(|b| b["type"] == "notice").collect();
  assert_eq!(notices.len(), 2);
  expect_match(notices[0], json!({ "type": "notice", "severity": "warning", "retry": { "status": "completed" } }));
  assert_eq!(notices[0]["retry"]["attempts"].as_array().unwrap().len(), 1);
  expect_match(notices[1], json!({ "type": "notice", "id": "turn-1:error", "revision": 2, "severity": "error", "category": "limit",
    "title": "Rate limit exceeded", "details": "Try again in a minute", "actions": ["retry"] }));
}

#[tokio::test(flavor = "multi_thread")]
async fn failure_dup_ignores_stale_revisions_and_keeps_a_different_id_separate() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "failure-dup").await;
  let notices: Vec<Value> = agent_blocks(&view(&s)).into_iter().filter(|b| b["type"] == "notice").collect();
  expect_match(notices, json!([{ "id": "dup", "revision": 2, "title": "upstream hiccup" }, { "id": "dup-2", "revision": 1, "title": "upstream hiccup" }]));
}

#[tokio::test(flavor = "multi_thread")]
async fn failure_login_flips_the_session_to_auth_required() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "failure-login").await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "error", "error": { "kind": "access", "failureId": "auth-1", "actions": ["login"] } }));
  assert_eq!(view(&s)["status"], "auth_required");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_failure_published_mid_turn_owns_the_rejected_prompt() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "failure-login-reject").await;
  let turn = last_turn(&view(&s));
  // The card shows the adapter's title / details and exactly its actions; the JSON-RPC code stays for the copy line
  expect_match(&turn, json!({ "stop": "error", "error": { "kind": "access", "code": -32603, "actions": ["login"] } }));
  assert!(turn["error"]["message"].as_str().unwrap().starts_with("Sign in to continue using Claude.\nFailed to authenticate"));
  let notice = turn["blocks"].as_array().unwrap().iter().find(|b| b["type"] == "notice").unwrap();
  assert_eq!(turn["error"]["failureId"], notice["id"]);
  assert_eq!(view(&s)["status"], "auth_required");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_landing_after_the_turn_settled_appends_into_the_last_agent_turn() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "failure-idle").await;
  until(|| last_turn(&view(&s))["blocks"].as_array().is_some_and(|b| b.iter().any(|b| b["type"] == "notice")), 5000).await;
  let last = last_turn(&view(&s));
  expect_match(&last, json!({ "stop": "end_turn" }));
  expect_match(last["blocks"].as_array().unwrap().last().unwrap(), json!({ "type": "notice", "id": "sess-1", "severity": "error", "category": "connection",
    "title": "Connection lost", "details": "upstream went away", "actions": ["new_session"] }));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_failure_synthesizes_its_own_turn_and_a_load_replay_does_not_duplicate_it() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let h = Harness::new(&fake, json!({ "env": { "FAKE_SESSION_DIR": dir.path(), "FAKE_LOAD_ONLY": "1", "FAKE_LOAD_FAILURE": "1", "FAKE_IDLE_FAILURE": "1" } }));
  let s = started(&h, "/tmp").await;
  wait_turns(&s, 1).await;
  let idle = view(&s)["turns"][0].clone();
  expect_match(&idle, json!({ "role": "agent", "stop": "end_turn" }));
  expect_absent(&idle, "startedAt");
  expect_match(&idle["blocks"][0], json!({ "type": "notice", "id": "sess-1", "severity": "error", "category": "connection",
    "title": "Connection lost", "details": "upstream went away", "actions": ["new_session"] }));
  // restore: session/load replays the failure notification — the record's notice must not duplicate
  let rec = reopened(&h, s.to_record()).await;
  assert_eq!(view(&rec)["status"], "ready");
  let notices: Vec<Value> = agent_blocks(&view(&rec)).into_iter().filter(|b| b["type"] == "notice").collect();
  expect_match(notices, json!([{ "id": "sess-1", "revision": 1 }]));
}

// antigravity-acp 1.1.1 / 1.2.1 send a failed turn as the reply's last text and end_turn: the tail becomes the turn's
// error, output streamed before it stays
#[tokio::test(flavor = "multi_thread")]
async fn an_antigravity_failure_reply_becomes_the_turn_error() {
  let fake = fake_or_skip!();
  let h = Harness::for_agent(&fake, "antigravity", json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "say:Reading the file.||\n\nAgent execution error: Agent execution terminated due to error. (\"request failed (code 400): User location is not supported for the API use.\")").await;
  let turn = last_turn(&view(&s));
  expect_match(&turn, json!({ "stop": "error", "error": { "kind": "region_unsupported", "retryable": true } }));
  assert!(turn["error"]["message"].as_str().unwrap().contains("User location is not supported"));
  let texts: Vec<Value> = turn["blocks"].as_array().unwrap().iter().filter(|b| b["type"] == "text").cloned().collect();
  assert_eq!(texts.len(), 1);
  assert_eq!(texts[0]["markdown"], "Reading the file.");
  expect_match(view(&s), json!({ "status": "ready", "running": false }));

  prompt(&s, "say:Agent execution error: Agent execution terminated due to error. (\"request failed (code 503): overloaded\")").await;
  let turn = last_turn(&view(&s));
  expect_match(&turn, json!({ "stop": "error", "error": { "kind": "agent_error", "message": "request failed (code 503): overloaded" } }));
  assert!(turn["blocks"].as_array().unwrap().iter().all(|b| b["type"] != "text"));

  // The same text from another agent is a reply
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, "/tmp").await;
  prompt(&s, "say:Agent execution error: boom").await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "end_turn" }));
}

/// A saved account whose hand-off always goes through, counted once per process
struct SignIns(std::sync::atomic::AtomicUsize);

impl acpira_host::acp::session::SessionAccountHooks for SignIns {
  fn spawn_env(&self, _: String, _: String) -> acpira_host::acp::transport::rpc::BoxFuture<anyhow::Result<Option<acpira_shared::transcript::StrMap>>> {
    Box::pin(async { Ok(None) })
  }
  fn authenticate(
    &self,
    _: String,
    _: String,
    _: Arc<acpira_host::acp::transport::process::AgentProcess>,
  ) -> acpira_host::acp::transport::rpc::BoxFuture<anyhow::Result<()>> {
    self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Box::pin(async { Ok(()) })
  }
}

impl SignIns {
  fn count(&self) -> usize {
    self.0.load(std::sync::atomic::Ordering::SeqCst)
  }
}

/// An antigravity session bound to a saved account, started
async fn signed_in(h: &mut Harness) -> (Disposing, Arc<SignIns>) {
  let sign_ins = Arc::new(SignIns(std::sync::atomic::AtomicUsize::new(0)));
  h.deps.accounts = Some(sign_ins.clone());
  let s = Disposing(AcpSession::fresh("antigravity", "/tmp", h.deps.clone(), Some("acct".into())));
  s.start().await;
  (s, sign_ins)
}

// agy reads its token once per process: a credential renewed in the token file reaches only a new one, so a turn that
// failed on the expired ticket reconnects on the account and goes on; a second expiry right after is the error
#[tokio::test(flavor = "multi_thread")]
async fn an_expired_antigravity_sign_in_reconnects_once_and_continues_the_task() {
  let fake = fake_or_skip!();
  let mut h = Harness::for_agent(&fake, "antigravity", json!({}));
  let (s, sign_ins) = signed_in(&mut h).await;
  let expired = "say:Running the tests.||\n⚠ Authentication expired. Please log back in.\n";
  prompt(&s, expired).await;
  until(|| turns_in(&view(&s)) == 4 && view(&s)["running"] == false && view(&s)["status"] == "ready", 10_000).await;
  let t = view(&s)["turns"].as_array().unwrap().clone();
  // The failed turn keeps its output and gets a quiet row instead of the error card
  expect_match(&t[1], json!({ "stop": "end_turn", "error": null }));
  assert_eq!(t[1]["blocks"][0]["markdown"], "Running the tests.");
  let notices: Vec<&Value> = t[1]["blocks"].as_array().unwrap().iter().filter(|b| b["type"] == "notice").collect();
  expect_match(notices, json!([{ "category": "access", "info": true, "title": acpira_host::i18n::t("host.signInRenewed") }]));
  // A fresh process signed in again, and the hidden continue went to it
  assert_eq!(sign_ins.count(), 2);
  expect_match(&t[2], json!({ "role": "user", "auto": true, "text": acpira_host::i18n::t("host.reauthContinuePrompt") }));
  expect_match(&t[3], json!({ "stop": "end_turn", "error": null }));

  // The stored credential ran out as well: no second reconnect, the error stays
  prompt(&s, expired).await;
  expect_match(last_turn(&view(&s)), json!({ "stop": "error", "error": { "kind": "auth_expired", "message": "Authentication expired. Please log back in." } }));
  assert_eq!(sign_ins.count(), 2);
  expect_match(view(&s), json!({ "status": "ready", "running": false }));
}

// The model a background command's exit woke (a late reply, no prompt running) hit the expired ticket: the warning line
// leaves the reply, and the session reconnects and goes on as after a failed prompt
#[tokio::test(flavor = "multi_thread")]
async fn a_late_reply_that_ends_on_an_expired_sign_in_reconnects_and_continues() {
  let fake = fake_or_skip!();
  let env = json!({ "env": { "FAKE_LATE_REPLY": "600", "FAKE_LATE_LIVE": "1", "FAKE_AGY_FAILURE": "Authentication expired. Please log back in." } });
  let mut h = Harness::for_agent(&fake, "antigravity", env);
  let (s, sign_ins) = signed_in(&mut h).await;
  prompt(&s, "late-command").await;
  until(|| turns_in(&view(&s)) == 4 && view(&s)["running"] == false && view(&s)["status"] == "ready", 30_000).await;
  let t = view(&s)["turns"].as_array().unwrap().clone();
  expect_match(&t[1], json!({ "stop": "end_turn", "error": null }));
  assert_eq!(texts_of(&t[1], "text", "markdown"), ["Started it.", "Late reply: late-done"]);
  let notices: Vec<&Value> = t[1]["blocks"].as_array().unwrap().iter().filter(|b| b["type"] == "notice").collect();
  expect_match(notices, json!([{ "category": "access", "info": true, "title": acpira_host::i18n::t("host.signInRenewed") }]));
  assert_eq!(sign_ins.count(), 2);
  expect_match(&t[2], json!({ "role": "user", "auto": true, "text": acpira_host::i18n::t("host.reauthContinuePrompt") }));
  expect_match(&t[3], json!({ "stop": "end_turn", "error": null }));
}

// An automatic /compact that hit the expired ticket shows the failure, not a finished turn with a stray warning; there is
// no task to continue, so the session only moves to a fresh process
#[tokio::test(flavor = "multi_thread")]
async fn an_automatic_compaction_on_an_expired_sign_in_is_its_error() {
  let fake = fake_or_skip!();
  let env = json!({ "env": { "FAKE_COMPACTION": "antigravity", "FAKE_AGY_FAILURE": "Authentication expired. Please log back in." } });
  let mut h = Harness::for_agent(&fake, "antigravity", env);
  h.deps.policy = Arc::new(TestPolicy {
    compaction: Some(Arc::new(|| acpira_host::acp::session::CompactionPolicy { at_tokens: 300_000.0, auto: true })),
    ..TestPolicy::default()
  });
  let (s, sign_ins) = signed_in(&mut h).await;
  prompt(&s, "big").await;
  until(|| turns_in(&view(&s)) == 4 && view(&s)["running"] == false, 15_000).await;
  let compaction = last_turn(&view(&s));
  expect_match(&compaction, json!({ "stop": "error", "error": { "kind": "auth_expired", "message": "Authentication expired. Please log back in." } }));
  assert!(texts_of(&compaction, "text", "markdown").is_empty(), "{compaction}");
  // Nothing in flight: the process holding the expired ticket goes at once, a fresh one signs in
  until(|| sign_ins.count() == 2 && view(&s)["status"] == "ready", 10_000).await;
}

// codex-acp 2.8.0 flushes thread/resume config and model-mismatch warnings around the session/resume response:
// they must neither append onto the settled turn nor stack on every reopen, while real turn notices stay
#[tokio::test(flavor = "multi_thread")]
async fn codex_resume_notices_are_dropped_while_live_notices_stay() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let h = Harness::for_agent(&fake, "codex", json!({ "env": { "FAKE_SESSION_DIR": dir.path(), "FAKE_RESUME_NOTICES": "1" } }));
  let s = started(&h, "/tmp").await;
  prompt(&s, "say:first reply").await;
  let rec = s.to_record();
  drop(s);

  let resumed = reopened(&h, rec).await;
  assert_eq!(view(&resumed)["status"], "ready");
  // Wait past the post-resume async flush window so late resume notices have reached on_update
  tokio::time::sleep(std::time::Duration::from_millis(120)).await;
  let notices: Vec<Value> = agent_blocks(&view(&resumed)).into_iter().filter(|b| b["type"] == "notice").collect();
  assert!(notices.is_empty(), "resume notices must be dropped: {notices:?}");

  // A real turn notice on the resumed process still renders
  prompt(&resumed, "notice-warning").await;
  let notices: Vec<Value> = agent_blocks(&view(&resumed)).into_iter().filter(|b| b["type"] == "notice").collect();
  expect_match(notices, json!([{ "severity": "warning", "title": "Heads up: Long threads and multiple compactions can reduce accuracy." }]));

  // Reopening a second time drops the resume notices again and keeps only the one real notice
  let rec2 = resumed.to_record();
  drop(resumed);
  let reopened_again = reopened(&h, rec2).await;
  tokio::time::sleep(std::time::Duration::from_millis(120)).await;
  let notices: Vec<Value> = agent_blocks(&view(&reopened_again)).into_iter().filter(|b| b["type"] == "notice").collect();
  expect_match(notices, json!([{ "severity": "warning", "title": "Heads up: Long threads and multiple compactions can reduce accuracy." }]));
}
