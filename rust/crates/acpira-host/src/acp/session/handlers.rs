//! The client side of one agent process generation: updates, permission / question requests, stderr and exit routed
//! into the session, with a replaced process's late callbacks ignored

use std::sync::{Arc, Weak};

use serde_json::{Value, json};

use acpira_shared::transcript::*;

use crate::acp::session::AcpSession;
use crate::acp::session::errors::auth_hint_of;
use crate::acp::session::queue::PeerTurn;
use crate::acp::transcript::normalize::{RetryReport, RetryText, refine_retry, report_retry};
use crate::acp::transport::cancel::Cancel;
use crate::acp::transport::process::ClientHandlers;
use crate::acp::transport::rpc::{BoxFuture, RpcError};
use crate::acp::vendors::dispatch::{self, CustomNotification, CustomRequest};
use crate::acp::vendors::{Vendor, claude_auth, claude_retry, claude_workflow_log, grok};
use crate::i18n::{t, tp};

/// The client handlers of one process generation: a replaced process's late callbacks are ignored
pub(crate) struct SessionHandlers {
  pub session: Weak<AcpSession>,
  pub gen_id: u64,
  /// Saved id and login at spawn. A rebind can change the session's selection before the old process exits.
  pub quota_account: Option<(String, String)>,
}

impl SessionHandlers {
  pub(crate) fn for_process(s: &AcpSession, gen_id: u64, account: Option<&str>, env: Option<&StrMap>) -> Self {
    let quota_account = account
      .filter(|_| s.vendor == Vendor::Claude && !claude_auth::overrides_login(env))
      .and_then(|id| Some((id.to_owned(), s.deps.accounts.as_ref()?.label(id.to_owned())?)));
    Self { session: s.me.clone(), gen_id, quota_account }
  }

  fn live(&self) -> Option<Arc<AcpSession>> {
    let s = self.session.upgrade()?;
    let current = s.core.lock().proc_gen;
    (current == self.gen_id).then_some(s)
  }

  fn on_auth_retry(&self, params: Value) {
    let Some(s) = self.live().filter(|s| s.vendor == Vendor::Claude) else { return };
    let closing = {
      let mut c = s.core.lock();
      // A child's retries, replay and late frames must never terminate the root's current turn.
      if c.proc_gen != self.gen_id || c.replaying || !c.phase.running
        || params.get("sessionId").and_then(Value::as_str) != c.acp_session_id.as_deref() {
        return;
      }
      let message = t("host.claudeAuthRejected");
      s.log("Claude credentials rejected repeatedly (HTTP 401); ending the turn");
      s.settle(&mut c, TurnStop::Cancelled, Some(TurnError {
        message: message.clone(), kind: Some("authentication_failed".into()), retryable: Some(false),
        actions: Some(vec![FailureAction::Login]), ..Default::default()
      }));
      c.status = SessionStatus::AuthRequired;
      c.error = Some(message);
      // The CLI is still retrying. Detach its generation before killing it so a late response cannot erase the error.
      let closing = s.drop_process(&mut c);
      s.touch(&mut c);
      closing
    };
    if let Some(closing) = closing {
      tokio::spawn(closing);
    }
  }

  fn on_quota(&self, params: Value) {
    let Some((id, label)) = &self.quota_account else { return };
    let Some(s) = self.session.upgrade() else { return };
    let Some(hooks) = &s.deps.accounts else { return };
    {
      let c = s.core.lock();
      if c.proc_gen != self.gen_id || c.account_id.as_ref() != Some(id) || c.credential_stale {
        return;
      }
    }
    hooks.quota_update(id, label, &params);
  }

  fn on_api_retry(&self, params: Value) {
    let Some(s) = self.live().filter(|s| s.vendor == Vendor::Claude) else { return };
    let Some(info) = claude_retry::report_of(&params) else { return };
    let report = RetryReport {
      attempt: info.attempt,
      max: info.max,
      text: info.text,
      quality: RetryText::Summary,
      reconnect: info.reconnect,
      wait_ms: info.wait_ms,
    };
    let attempt = report.attempt;
    let sid = {
      let mut c = s.core.lock();
      // Only the root's live turn: a child's retries and late frames have no row of their own here
      if c.proc_gen != self.gen_id || c.replaying || !c.phase.running
        || params.get("sessionId").and_then(Value::as_str) != c.acp_session_id.as_deref() {
        return;
      }
      if report_retry(&mut c.state, report) {
        s.touch(&mut c);
      }
      c.acp_session_id.clone()
    };
    // The frame has no response body; the CLI's session log does, a moment later
    let (Some(sid), Some(attempt)) = (sid, attempt) else { return };
    let config = claude_workflow_log::config_dir_of(
      s.def().env.as_ref().and_then(|e| e.get(claude_workflow_log::CONFIG_DIR_ENV).cloned())
        .or_else(|| std::env::var(claude_workflow_log::CONFIG_DIR_ENV).ok()),
    );
    let cwd = s.cwd.clone();
    let gen_id = self.gen_id;
    tokio::spawn(async move {
      let read = tokio::task::spawn_blocking(move || claude_retry::read_logged(&config, &cwd, &sid, attempt)).await;
      let Ok(Some(text)) = read else { return };
      let mut c = s.core.lock();
      if c.proc_gen == gen_id && refine_retry(&mut c.state, attempt, &text, RetryText::Raw) {
        s.touch(&mut c);
      }
    });
  }

  fn on_grok_question(&self, req: Value, cancel: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    let s = self.session.upgrade();
    Box::pin(async move {
      match s {
        Some(s) => Ok(s.on_grok_question(req, cancel).await),
        None => Ok(json!({ "outcome": "skip_interview" })),
      }
    })
  }

  fn on_plugin_hooks(&self) -> BoxFuture<Result<Value, RpcError>> {
    let s = self.live();
    Box::pin(async move { Ok(json!({ "hooks": s.map(|s| s.plugin_loop_hooks()).unwrap_or_default() })) })
  }

  fn on_plugin_hook(&self, req: Value) -> BoxFuture<Result<Value, RpcError>> {
    let s = self.live();
    Box::pin(async move {
      let hook = req.get("hook").and_then(Value::as_str).unwrap_or_default().to_owned();
      let payload = req.get("payload").cloned().unwrap_or_else(|| json!({}));
      match s {
        Some(s) if acpira_agent::plugin_hooks::NAMES.contains(&hook.as_str()) => Ok(s.plugin_loop_hook(&hook, payload).await),
        _ => Ok(payload),
      }
    })
  }

  fn on_remote_tool(&self, req: Value, cancel: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    let s = self.live();
    Box::pin(async move {
      match s {
        // The built-in agent's own request, which carries its approval already: any other CLI's project tools go
        // through `acpira mcp`, where the engine asks (`on_mcp_remote_tool`)
        Some(s) if s.local_run() != Some(crate::acp::local_run::LocalRun::Native) => Err(RpcError::new(-32601, "method not found")),
        Some(s) => {
          let me = Arc::downgrade(&s);
          let notify: crate::acp::session::remote::Notify = Arc::new(move |method: &str, params: Value| {
            if let Some(p) = me.upgrade().and_then(|s| s.core.lock().proc.clone()) {
              p.notify(method, params);
            }
          });
          s.on_remote_tool(req, cancel, notify).await
        }
        None => Err(RpcError::new(-32603, "the session has moved on to another process")),
      }
    })
  }
}

impl ClientHandlers for SessionHandlers {
  fn prepare_model_request(&self, body: &mut Value) -> bool {
    let Some(s) = self.live().filter(|s| s.vendor == Vendor::Antigravity) else { return false };
    let (sid, anchors) = {
      let c = s.core.lock();
      let Some(sid) = c.acp_session_id.clone() else { return false };
      (sid, c.lineage.agy_anchors.clone())
    };
    // Never hash a potentially large attachment while holding the session lock. A racing reconnect or
    // another first request wins; the endpoint then forwards the original bytes unchanged.
    let Some(next) = crate::acp::vendors::antigravity_cache::prepare(body, &sid, &anchors) else { return false };
    let mut c = s.core.lock();
    if c.proc_gen != self.gen_id || c.acp_session_id.as_ref() != Some(&sid) || c.lineage.agy_anchors != anchors {
      return false;
    }
    c.lineage.agy_anchors = next;
    true
  }

  fn on_update(&self, params: Value) {
    if let Some(s) = self.live() {
      s.on_update(params);
    }
  }

  fn on_custom_notification(&self, method: &str, params: Value) {
    match dispatch::decode_notification(method, params) {
      Some(CustomNotification::Update(update)) => self.on_update(update),
      Some(CustomNotification::AuthRetry(params)) => self.on_auth_retry(params),
      Some(CustomNotification::ApiRetry(params)) => self.on_api_retry(params),
      Some(CustomNotification::Quota(params)) => self.on_quota(params),
      None => {}
    }
  }

  fn on_permission(&self, req: Value, cancel: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    let s = self.session.upgrade();
    Box::pin(async move {
      match s {
        Some(s) => s.on_permission(req, cancel).await,
        None => Ok(json!({ "outcome": { "outcome": "cancelled" } })),
      }
    })
  }

  fn on_elicitation(&self, req: Value, cancel: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    let s = self.session.upgrade();
    Box::pin(async move {
      match s {
        Some(s) => Ok(s.on_elicitation(req, cancel).await),
        None => Ok(json!({ "action": "cancel" })),
      }
    })
  }

  fn on_custom_request(&self, method: String, params: Value, cancel: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    match dispatch::decode_request(&method, params) {
      Ok(CustomRequest::RemoteTool(req)) => self.on_remote_tool(req, cancel),
      Ok(CustomRequest::PluginHooks) => self.on_plugin_hooks(),
      Ok(CustomRequest::PluginHook(req)) => self.on_plugin_hook(req),
      Ok(CustomRequest::GrokQuestion(req)) => self.on_grok_question(req, cancel),
      Ok(CustomRequest::GrokExitPlan(req)) => {
        let perm = grok::exit_plan_permission(&req);
        Box::pin(grok::approve_plan_answer(self.on_permission(perm, cancel)))
      }
      Err(e) => Box::pin(async move { Err(e) }),
    }
  }

  fn on_stderr(&self, line: &str) {
    let Some(s) = self.live() else { return };
    s.log(&format!("stderr: {line}"));
    if let Some(hint) = auth_hint_of(line) {
      let mut c = s.core.lock();
      // stderr and the -32000 on stdout are separate pipes: a reason read after the failure still reaches the view
      if c.status == SessionStatus::AuthRequired && c.error.is_none() {
        c.error = Some(hint.clone());
        s.touch(&mut c);
      }
      c.auth_hint = Some(hint);
    }
  }

  fn on_exit(&self, code: Option<i32>, signal: Option<String>) {
    let Some(s) = self.session.upgrade() else { return };
    s.log(&format!(
      "exit code={} signal={}",
      code.map(|c| c.to_string()).unwrap_or_else(|| "null".into()),
      signal.as_deref().unwrap_or("null")
    ));
    let mut c = s.core.lock();
    if c.proc_gen != self.gen_id || c.status == SessionStatus::Closed {
      return;
    }
    // A CLI that died took its Codex exec-server's only client with it: the commands there end now, not at the restart
    s.exec_tunnel.lock().take();
    let def = s.def();
    c.status = SessionStatus::Error;
    if c.error.is_none() {
      let why = code.map(|x| x.to_string()).or(signal).unwrap_or_else(|| "?".into());
      c.error = Some(tp("host.exited", &[("agent", &def.name), ("code", &why)]));
    }
    c.tree.settle("connection-lost", false);
    s.drain_terminal(&mut c);
    s.disconnect_tasks(&mut c);
    c.peer = PeerTurn::default();
    s.settle(&mut c, TurnStop::Cancelled, None);
    s.touch(&mut c);
  }
}
