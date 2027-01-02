//! The session lifecycle: spawn or borrow the agent process, initialize, hand the account credential over, then resume /
//! load / create the native session; retry, rebind, reconnect and take over rebuild it, close ends it

mod fork;
mod request;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use acpira_shared::inventory::AgentHealthStage;
use acpira_shared::model_shapes::{is_model_control, offered_model};
use acpira_shared::transcript::*;

use crate::acp::agents::lock_holder;
use crate::acp::agents::spawn::spawn_agent;
use crate::acp::probe::model_sources::read_model_facts;
use crate::acp::session::errors::{
  AccountAuthError, RestoreFailure, classify_restore_error, error_text, is_api_key_method, is_auth, is_method_missing, is_session_gone,
  is_session_locked,
};
use crate::acp::session::handlers::SessionHandlers;
use crate::acp::session::queue::{PeerTurn, PromptQueue};
use crate::acp::session::{AcpSession, Core, StartOutcome};
use crate::acp::transcript::normalize::{disconnect_async_tasks, has_live_async_task, seal_replay};
use crate::acp::transport::process::{AgentProcess, AgentSpawnError, ClientHandlers};
use crate::acp::transport::rpc::{BoxFuture, Handoff, RpcError};
use crate::acp::vendors::{Vendor, claude_auth};
use crate::i18n::{t, tp};
use crate::util::now_iso;

pub(super) const CLOSE_GRACE: Duration = Duration::from_secs(3);
// Bound session/new, session/resume and session/load: a wedged CLI (reused warm process, stalled gateway/provider)
// would otherwise hold the session in Starting forever. The user-facing text (`host.newSessionTimeout`) names the
// same number.
const SESSION_OPEN_WAIT: Duration = Duration::from_secs(90);

/// A strict expansion keeps every option, including its source and group. Only Claude's ids can be
/// matched by context hint here. Two old variants must never both match the same new option.
pub(crate) fn models_added(vendor: Vendor, controls: &SessionControls, model: &ConfigControl) -> bool {
  let Some(old) = controls.options.iter().find(|o| o.id == model.id && is_model_control(o)) else { return false };
  if old.options.len() >= model.options.len() {
    return false;
  }
  fn key(o: &SessionOption) -> (&str, Option<&str>, Option<&str>) {
    (&o.id, o.source.as_ref().map(|s| s.id.as_str()), o.group.as_ref().map(|g| g.id.as_str()))
  }
  let mut added: std::collections::HashSet<_> = model.options.iter().map(key).collect();
  for option in &old.options {
    let (id, source, group) = key(option);
    let id = if vendor == Vendor::Claude { offered_model(model, id).unwrap_or(id) } else { id };
    if !added.remove(&(id, source, group)) {
      return false;
    }
  }
  !added.is_empty()
}

/// Whether a failed session/resume or session/load is worth retrying without Acpira's MCP server: skip errors that
/// already establish auth failure, a missing or locked session, or an unimplemented method.
fn should_retry_restore_without_mcp(e: &RpcError) -> bool {
  let err = anyhow::Error::new(e.clone());
  !is_auth(&err) && !is_session_gone(&err) && !is_session_locked(&err) && !is_method_missing(&err) && e.code != -32002
}

/// codex-acp 2.17.0 distinguishes this from an unconfigured provider or an enforced provider policy.
fn provider_switch(vendor: Vendor, e: &RpcError) -> Option<(String, String)> {
  let data = e.data.as_ref()?;
  if vendor != Vendor::Codex || e.code != -32600 || data.get("reason")?.as_str()? != "model_provider_mismatch" {
    return None;
  }
  Some((data.get("modelProvider")?.as_str()?.to_owned(), data.get("currentModelProvider")?.as_str()?.to_owned()))
}

impl AcpSession {
  /// Kill the current CLI; its exit / updates must not touch the session after this. session/close goes out first
  /// when the agent advertises it (close is not delete: it lets the agent flush and release its lock)
  pub(crate) fn drop_process(&self, c: &mut Core) -> Option<BoxFuture<()>> {
    // Codex's exec-server on an SSH host ends with its CLI, also one that never came up
    self.exec_tunnel.lock().take();
    self.mcp_bridge.lock().take();
    c.adapter_stale = false;
    c.credential_stale = false;
    c.picks.controls_missing = false;
    c.picks.pending_adopt = None;
    let proc = c.proc.take()?;
    let native_exit = c.compaction.native_exit.take();
    if let Some(comp) = &mut c.compaction.completion { comp.native_stop.take(); }
    c.proc_gen += 1;
    c.perms.epoch += 1;
    c.command_skill_paths.clear();
    c.peer = PeerTurn::default();
    self.disconnect_tasks(c);
    let session_id = c.acp_session_id.clone();
    let me = self.arc();
    Some(Box::pin(async move {
      let close = crate::json::truthy(proc.caps().get("sessionCapabilities").and_then(|s| s.get("close")));
      if let (Some(sid), true, true) = (session_id.clone(), proc.alive(), close) {
        match tokio::time::timeout(CLOSE_GRACE, proc.request("session/close", json!({ "sessionId": sid }))).await {
          Ok(Ok(_)) => {}
          Ok(Err(e)) => me.log(&format!("session/close before exit failed: {e}")),
          Err(_) => me.log("session/close before exit failed: session/close timed out"),
        }
      }
      proc.kill().await;
      if let Some(exit) = native_exit { let _ = exit.await; }
      if let Some(sid) = session_id {
        me.close_host_jobs(vec![sid]).await;
      }
    }))
  }

  pub(crate) fn disconnect_tasks(&self, c: &mut Core) {
    disconnect_async_tasks(&mut c.state);
    // A scheduled wakeup is a timer inside the process
    c.wake.clear();
    for (_, st) in c.tree.states_mut() {
      disconnect_async_tasks(st);
    }
    c.task_peer.clear();
  }

  /// A deletion does not wait out a start in flight: the process goes at once (SIGKILL, since a CLI busy opening a
  /// session can sit on SIGTERM for the whole grace period), one still being spawned is dropped as it arrives
  /// (`connect`), and the start fails right away
  pub fn abort_start(&self) {
    let mut c = self.core.lock();
    if c.status != SessionStatus::Starting {
      return;
    }
    c.start_aborted = true;
    if let Some(proc) = &c.proc {
      proc.kill_hard();
    }
  }

  /// Spawn the process + initialize + create / resume the session
  pub fn start(self: &Arc<Self>) -> BoxFuture<()> {
    self.start_inner(None, None)
  }

  fn start_inner(self: &Arc<Self>, fork: Option<fork::NativeFork>, confirmed: Option<(String, String)>) -> BoxFuture<()> {
    let me = self.clone();
    Box::pin(async move {
      let closing = {
        let mut c = me.core.lock();
        if c.status == SessionStatus::Closed {
          return;
        }
        c.status = SessionStatus::Starting;
        c.start_aborted = false;
        c.error = None;
        c.auth_hint = None;
        c.lock_holder = None;
        c.provider_switch = None;
        me.touch(&mut c);
        me.drop_process(&mut c)
      };
      let result: Result<()> = async {
        // An idle process may predate the login, plan or config change that prompted the reconnect.
        let allow_warm = closing.is_none();
        // Native session stores can hold a process lock until the old CLI exits
        if let Some(f) = closing {
          f.await;
        }
        me.connect(allow_warm).await?;
        me.open_session(fork, confirmed.as_ref()).await?;
        // The value the agent started with may be one the catalogue narrowed away
        if let Err(e) = me.sync_thought().await {
          me.log(&format!("effort correction refused: {e}"));
        }
        me.refresh_context_usage().await;
        let (plan, proc, sid) = {
          let c = me.core.lock();
          (
            c.status == SessionStatus::Ready && me.synthetic_modes().is_some() && c.state.controls.mode_id.as_deref() == Some("plan"),
            c.proc.clone(),
            c.acp_session_id.clone(),
          )
        };
        if plan
          && let (Some(proc), Some(sid)) = (proc, sid)
          && let Err(e) = me.request_control(&proc, "session/set_mode", json!({ "sessionId": sid, "modeId": "plan" })).await
        {
          me.log(&format!("Failed to restore plan mode: {e}"));
        }
        Ok(())
      }
      .await;
      let ready = {
        let mut c = me.core.lock();
        match result {
          // Given up on by a deletion, which says nothing about the agent: no start outcome for its health
          Err(e) if c.start_aborted => {
            me.log("start aborted");
            if c.status != SessionStatus::Closed {
              c.status = SessionStatus::Error;
              c.error = Some(error_text(&e));
            }
          }
          Err(e) => me.fail(&mut c, &e),
          Ok(()) => {}
        }
        let ready = c.status == SessionStatus::Ready;
        if ready {
          c.start_outcome = Some(StartOutcome { stage: AgentHealthStage::Ready, at: now_iso(), error: None });
        }
        me.touch(&mut c);
        ready
      };
      if ready {
        me.flush_queue();
      }
    })
  }

  async fn connect(self: &Arc<Self>, allow_warm: bool) -> Result<()> {
    let def = self.deps.registry.get(&self.agent)?.clone();
    self.check_remote_agent(&def.name)?;
    let dir = self.process_cwd();
    // A plugin's `agent.launch` hook changes how this session's agent starts, so a warm process will not do
    let launched = self.deps.plugin_runtime.as_ref().is_some_and(|rt| rt.has_hook("agent.launch"));
    let def = if launched { crate::acp::session::plugin_hooks::plugin_launch(self.deps.plugin_runtime.as_ref(), &def, &self.id, &dir).await } else { def };
    // A stand-in CLI starts with its gate's arguments and environment (`StandProfile::apply_launch`), after any plugin's, so no
    // launch hook can drop them
    let stand = self.gated_stand(self.remote_stand())?;
    let mut def = def;
    if let Some(s) = &stand {
      s.profile.apply_launch(&mut def.args, &mut def.env);
    }
    let (gen_id, account) = {
      let mut c = self.core.lock();
      c.usage.reset_for_process();
      // The settings files may have changed since the last connection
      c.ultracode.workflows = None;
      c.compaction.auto_eligible = false;
      c.proc_turn_seen = false;
      c.picks.controls_missing = false;
      c.picks.pending_adopt = None;
      (c.proc_gen, c.account_id.clone())
    };
    let facts = read_model_facts(&def, &dir).await;
    let workflows = if self.vendor.ultracode() {
      Some(crate::acp::vendors::claude_ultracode::read_workflows_enabled(self.def().env.clone(), self.cwd.clone()).await)
    } else {
      None
    };
    {
      let mut c = self.core.lock();
      c.model_facts = facts;
      c.ultracode.workflows = workflows;
    }
    self.load_host_sidekick().await;
    let account = self.replace_removed_account(account).await;
    let handlers: Arc<dyn ClientHandlers> = Arc::new(SessionHandlers::for_process(self, gen_id, account.as_deref(), def.env.as_ref()));
    let account_note = account.as_ref().map(|a| format!(" account {}", a.chars().take(8).collect::<String>())).unwrap_or_default();
    // An account its source does not offer now has no variables to start with: no process, warm or new, runs without them
    if let (Some(a), Some(h)) = (&account, &self.deps.accounts)
      && let Some(why) = h.unavailable(self.agent.clone(), a.clone())
    {
      return Err(anyhow::Error::new(AccountAuthError(why)));
    }
    // Codex in a folder on an SSH host takes its exec-server's address at start, and a stand-in CLI may start with
    // arguments of its own there, which no warm process was given
    let on_host = (self.local_run() == Some(crate::acp::local_run::LocalRun::Exec) && self.remote_folder().is_some())
      || stand.as_ref().is_some_and(|s| s.profile.launches());
    let borrowed = match &self.deps.pool {
      Some(pool) if allow_warm && !launched && !on_host => pool.take(&self.agent, &dir, account.as_deref(), handlers.clone()).await,
      _ => None,
    };
    let proc = match borrowed {
      Some(p) => {
        self.log(&format!("reuse warm {} (cwd {}){account_note}", def.command, self.cwd));
        p
      }
      None => {
        let bin = self
          .deps
          .registry
          .resolve_binary(&self.agent)
          .await
          .ok_or_else(|| self.deps.registry.missing_error(&def))?;
        self.log(&format!("spawn {bin} {} (cwd {}){account_note}", def.args.join(" "), self.cwd));
        let mut env = match (&account, &self.deps.accounts) {
          (Some(a), Some(h)) => {
            h.spawn_env(self.agent.clone(), a.clone()).await.map_err(|e| anyhow::Error::new(AccountAuthError(e.to_string())))?
          }
          _ => None,
        };
        if let Some(exec) = self.remote_exec_env(&def, &bin).await? {
          env.get_or_insert_with(Default::default).extend(exec);
        }
        // A CLI that did not start leaves no exec-server behind on the host
        spawn_agent(&def, &bin, &dir, handlers, env.as_ref(), None).await.inspect_err(|_| drop(self.exec_tunnel.lock().take()))?
      }
    };
    if let Some(engine) = &proc.codex {
      self.log(&format!("Codex app-server {}", engine.version));
    }
    let info = proc.init.get("agentInfo");
    let info_note = match info {
      Some(i) if i.is_object() => format!(
        " · {} {}",
        i.get("name").and_then(Value::as_str).unwrap_or("undefined"),
        i.get("version").and_then(Value::as_str).unwrap_or("undefined")
      ),
      _ => String::new(),
    };
    self.log(&format!(
      "initialize ok: protocol {}{info_note}",
      proc.init.get("protocolVersion").map(|v| v.to_string()).unwrap_or_else(|| "undefined".into())
    ));
    {
      let mut c = self.core.lock();
      c.tree.reindex();
      c.auth_methods = proc.init.get("authMethods").and_then(Value::as_array).map(|methods| {
        let mut methods = methods
          .iter()
          .map(|m| AuthMethodInfo {
            id: m.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
            name: m.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
            description: m.get("description").and_then(Value::as_str).map(str::to_owned),
            terminal: (m.get("type").and_then(Value::as_str) == Some("terminal")).then(|| TerminalAuth {
              args: m
                .get("args")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
              env: m
                .get("env")
                .and_then(Value::as_object)
                .map(|e| e.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned()))).collect()),
            }),
          })
          .collect::<Vec<_>>();
        // Signing in leads, an API key comes last: the notice's first method is its main button and `authenticate`'s
        // default, and Grok 1.0.62 lists `xai.api_key` (which only reads an env var) before `grok.com`
        methods.sort_by_key(is_api_key_method);
        methods
      });
      // Deleted or closed while the process came up: attached now, nobody would ever end it
      if c.start_aborted || c.status == SessionStatus::Closed {
        drop(c);
        proc.kill_hard();
        return Err(anyhow!("start aborted"));
      }
      *self.own_dirs.lock() = proc.own_dirs.clone();
      c.agy_subagents.reset_dir();
      c.proc = Some(proc);
    }
    self.handoff().await
  }

  /// Hand over a bound account and check Claude's native credential state before opening the session. Claude's
  /// session/new also succeeds while signed out; this check applies to local credentials and every login retry too.
  pub(crate) async fn handoff(self: &Arc<Self>) -> Result<()> {
    let (account, proc) = {
      let c = self.core.lock();
      (c.account_id.clone(), c.proc.clone())
    };
    if self.vendor == Vendor::Claude {
      let def = self.def();
      if let Some(binary) = self.deps.registry.resolve_binary(&self.agent).await {
        let env = match (&account, &self.deps.accounts) {
          (Some(a), Some(h)) => {
            h.spawn_env(self.agent.clone(), a.clone()).await.map_err(|e| anyhow::Error::new(AccountAuthError(e.to_string())))?
          }
          _ => None,
        };
        match claude_auth::authenticated(&def.args, def.env.as_ref(), &binary, &self.cwd, env.as_ref()).await {
          Ok(Some(false)) => {
            self.log("Claude auth status: signed out");
            return Err(anyhow::Error::new(crate::acp::transport::rpc::RpcError::new(-32000, "Authentication required")));
          }
          Ok(Some(true)) => {}
          // A legacy/custom wrapper, timeout or unreadable store says nothing conclusive: keep the ACP login path.
          Ok(None) => self.log("Claude auth status unavailable; deferring to ACP"),
          Err(e) => self.log(&format!("Claude auth status probe failed; deferring to ACP: {e}")),
        }
      }
    }
    let (Some(account), Some(hooks), Some(proc)) = (account, self.deps.accounts.clone(), proc) else { return Ok(()) };
    match hooks.authenticate(self.agent.clone(), account, proc).await {
      Ok(()) => {
        self.log("authenticate ok (account)");
        Ok(())
      }
      Err(e) => Err(anyhow::Error::new(AccountAuthError(e.to_string()))),
    }
  }

  fn note_startup_banner(c: &mut Core, meta: Option<&Value>) {
    if let Some(v) = meta.and_then(|m| m.get("piAcp")).and_then(|p| p.get("startupInfo")).and_then(Value::as_str).filter(|v| !v.is_empty())
    {
      c.startup_banner = Some(v.to_owned());
    }
  }

  async fn open_session(self: &Arc<Self>, fork: Option<fork::NativeFork>, confirmed: Option<&(String, String)>) -> Result<()> {
    let (proc, acp_id, importing) = {
      let mut c = self.core.lock();
      // Claude has no transcript to resume until the first prompt. A fork or import can have native
      // history even with an empty local view, so only discard an id we got from session/new.
      if self.vendor == Vendor::Claude && c.unprompted && c.state.turns.is_empty() && !c.lineage.import_pending {
        c.acp_session_id = None;
      }
      (c.proc.clone().ok_or_else(|| anyhow!("no process"))?, c.acp_session_id.clone(), c.lineage.import_pending)
    };
    let caps = proc.caps().clone();
    let replaced = if let Some(acp_id) = acp_id {
      let mut req = self.session_request(&proc, Some(&acp_id)).await;
      self.with_claude_fork_model(&proc.init, &mut req);
      let (mut gone, mut failed, mut locked, mut unresumable): (bool, Option<anyhow::Error>, bool, bool) = (false, None, false, false);
      let mut holder: Option<u32> = None;
      let mut mismatch = None;
      let attempts: [&str; 2] = if importing { ["load", "resume"] } else { ["resume", "load"] };
      let has_resume = crate::json::truthy(caps.get("sessionCapabilities").and_then(|s| s.get("resume")));
      let has_load = crate::json::truthy(caps.get("loadSession"));
      let outcome: Result<bool> = async {
        for attempt in attempts {
          if gone {
            break;
          }
          let method = match attempt {
            "resume" if has_resume => "session/resume",
            "load" if has_load => "session/load",
            _ => continue,
          };
          if method == "session/load" || (method == "session/resume" && self.vendor.replays_on_resume()) {
            let mut c = self.core.lock();
            c.replaying = !c.state.turns.is_empty();
          }
          let mut result = match self.request_open(&proc, method, req.clone()).await {
            Ok(answer) => answer,
            Err(e) => {
              self.core.lock().replaying = false;
              return Err(e);
            }
          };
          // An agent that cannot start Acpira's MCP server fails a restore that carries it, and the refusal noted by
          // session/new does not outlive the sidecar: retry once without it, as session/new does
          if let Err(e) = &result
            && acpira_shared::host_tools::has_server(&req)
            && provider_switch(self.vendor, e).is_none()
            && should_retry_restore_without_mcp(e)
          {
            let err = anyhow::Error::new(e.clone());
            self.log(&format!("{method} with the Acpira MCP server failed ({}); retrying without it", error_text(&err)));
            result = match self.request_open(&proc, method, acpira_shared::host_tools::without_server(req.clone())).await {
              Ok(answer) => answer,
              Err(e) => {
                self.core.lock().replaying = false;
                return Err(e);
              }
            };
            if result.is_ok()
              && let Some(h) = &self.deps.host_mcp
            {
              h.refuse(&self.agent);
            }
          }
          match result {
            Ok((r, handoff)) => {
              let mut c = self.core.lock();
              c.replaying = false;
              Self::note_startup_banner(&mut c, r.get("_meta"));
              if method == "session/load" && c.lineage.import_pending {
                seal_replay(&mut c.state);
                c.invalidate_view_caches();
              }
              self.apply_controls(&mut c, r.get("modes"), r.get("configOptions"));
              c.status = SessionStatus::Ready;
              c.unprompted = false;
              let missing = c.picks.controls_missing;
              let gen_id = c.proc_gen;
              let opts: Vec<String> = c.state.controls.options.iter().map(|o| format!("{}({})", o.id, o.options.len())).collect();
              let suffix = if missing { " (no model options; will refresh)" } else { "" };
              let line = format!(
                "{method} ok · modes {} · options {}{suffix}",
                c.state.controls.modes.len(),
                if opts.is_empty() { "-".into() } else { opts.join(" ") }
              );
              drop(c);
              drop(handoff);
              self.log(&line);
              if missing {
                self.schedule_controls_refresh(gen_id);
              }
              return Ok(true);
            }
            Err(e) => {
              self.core.lock().replaying = false;
              let switch = provider_switch(self.vendor, &e);
              let e = anyhow::Error::new(e);
              // error_text keeps the peer's reason from `data` (codex-acp sends a bare "Internal error" plus details)
              self.log(&format!("{method} failed: {}", error_text(&e)));
              if is_auth(&e) {
                return Err(e);
              }
              if let Some(switch) = switch {
                mismatch = Some((switch, e));
                break; // resume and load both open the same provider-bound thread
              }
              match classify_restore_error(&e) {
                Some(RestoreFailure::Gone) => gone = true,
                Some(RestoreFailure::Locked) => {
                  holder = holder.or(lock_holder::holder_pid(&e));
                  failed = Some(e);
                  locked = true;
                }
                Some(RestoreFailure::Unresumable) => unresumable = true,
                Some(RestoreFailure::Failed) => failed = Some(e),
                None => {}
              }
            }
          }
        }
        Ok(false)
      }
      .await;
      {
        // One restore pass per import; afterwards the record behaves like any other session of this agent
        let mut c = self.core.lock();
        if c.lineage.import_pending && mismatch.is_none() {
          c.lineage.import_pending = false;
          self.touch(&mut c);
        }
      }
      if outcome? {
        return Ok(());
      }
      if locked
        && let Some(pid) = holder
      {
        let sibling = lock_holder::held_by_sibling(pid).await;
        self.log(&format!("session held by pid {pid}{}", if sibling { " (another acpira sidecar's agent)" } else { "" }));
        self.core.lock().lock_holder = sibling.then_some(pid);
      }
      if gone && importing {
        return Err(anyhow!(t("host.importGone")));
      }
      // A lock or transient failure may still hide live native state, even if the other restore method cannot use it.
      if let Some(f) = failed {
        return Err(anyhow!(tp(if locked { "host.sessionLocked" } else { "host.resumeFailed" }, &[("error", &error_text(&f))])));
      }
      if let Some((providers, e)) = mismatch {
        let mut c = self.core.lock();
        // A native-only import has no local transcript to hand over. Keep its id and load-first retry.
        if importing || c.state.turns.is_empty() {
          return Err(anyhow!(tp("host.resumeFailed", &[("error", &error_text(&e))])));
        }
        if confirmed != Some(&providers) {
          let notice = tp("host.retryProviderSwitch", &[("from", &providers.0), ("to", &providers.1)]);
          c.provider_switch = Some(providers);
          return Err(anyhow!(notice));
        }
        unresumable = true;
      }
      let reason = if gone {
        "peer no longer has this session"
      } else if unresumable {
        "peer cannot resume this session"
      } else {
        "peer supports neither resume nor load"
      };
      let mut c = self.core.lock();
      let was_muted = c.lineage.agent_title_muted;
      c.lineage.agent_title_muted = !c.state.turns.is_empty() || c.lineage.history_context || c.state.title.as_deref().is_some_and(|t| !t.is_empty() && t != crate::i18n::t("session.untitled"));
      c.acp_session_id = None;
      drop(c);
      self.log(&format!("{reason}; rebinding in place to a fresh native session, retained history owed on its next prompt"));
      Some((acp_id, was_muted))
    } else { None };
    let (r, handoff, forked) = match self.new_native_session(&proc, fork).await {
      Ok(opened) => opened,
      Err(e) => {
        if let Some((id, was_muted)) = replaced {
          let mut c = self.core.lock();
          c.acp_session_id = Some(id);
          c.lineage.agent_title_muted = was_muted;
        }
        return Err(e);
      }
    };
    let mut c = self.core.lock();
    if replaced.is_some() && !c.state.turns.is_empty() {
      c.lineage.history_pending = true;
      c.lineage.lineage_pending = false;
      c.lineage.history_context = true;
    }
    let sid = r.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
    c.acp_session_id = Some(sid.clone());
    c.unprompted = !forked;
    if forked {
      c.lineage.history_pending = false;
      c.lineage.lineage_pending = c.lineage.forked_from.as_ref().is_some_and(|f| f.turn_index >= 0);
    } else {
      c.lineage.agy_anchors.clear();
    }
    Self::note_startup_banner(&mut c, r.get("_meta"));
    self.apply_controls(&mut c, r.get("modes"), r.get("configOptions"));
    c.status = SessionStatus::Ready;
    let missing = c.picks.controls_missing;
    let gen_id = c.proc_gen;
    let opts: Vec<String> = c.state.controls.options.iter().map(|o| format!("{}({})", o.id, o.options.len())).collect();
    let suffix = if missing { " (no model options; will refresh)" } else { "" };
    let method = if forked { "session/fork" } else { "session/new" };
    let line = format!(
      "{method} ok: {sid} · modes {} · options {}{suffix}",
      c.state.controls.modes.len(),
      if opts.is_empty() { "-".into() } else { opts.join(" ") }
    );
    drop(c);
    drop(handoff);
    self.log(&line);
    if missing {
      self.schedule_controls_refresh(gen_id);
    }
    Ok(())
  }
}

impl AcpSession {
  async fn new_native_session(self: &Arc<Self>, proc: &AgentProcess, fork: Option<fork::NativeFork>) -> Result<(Value, Handoff, bool)> {
    // A fresh native session starts with no command inventory; cleared before the request because peers advertise
    // commands while session/new is still in flight
    {
      let mut c = self.core.lock();
      c.state.commands = vec![];
      c.command_skill_paths.clear();
    }
    // Ordered: pi-acp re-sends the startup banner as a chunk right after this response, which must meet the recorded banner
    let req = self.session_request(proc, None).await;
    let native = match fork {
      Some(fork) => self.try_native_fork(proc, &req, fork).await?,
      None => None,
    };
    let forked = native.is_some();
    let opened = match native {
      Some(answer) => Ok(answer),
      None => self.request_open(proc, "session/new", req.clone()).await?,
    };
    let (r, handoff) = match opened {
      // An agent that cannot start Acpira's MCP server must still get a session: retry once without it, and leave it out
      // of this agent's later requests for the life of the sidecar
      Err(e) if acpira_shared::host_tools::has_server(&req) && !is_auth(&anyhow::Error::new(e.clone())) => {
        let err = anyhow::Error::new(e.clone());
        self.log(&format!("session/new with the Acpira MCP server failed ({}); retrying without it", error_text(&err)));
        let (r, h) = self.request_open(proc, "session/new", acpira_shared::host_tools::without_server(req)).await?.map_err(anyhow::Error::new)?;
        if let Some(h) = &self.deps.host_mcp {
          h.refuse(&self.agent);
        }
        (r, h)
      }
      other => other.map_err(anyhow::Error::new)?,
    };
    Ok((r, handoff, forked))
  }

  /// session/new, session/resume and session/load, bounded: an agent that never answers (a reused warm process wedged
  /// with the request unread, or a stalled provider/gateway during restore) would leave the session starting forever on
  /// every page showing it. The outer error is the timeout, which skips the retry without Acpira's MCP server; the
  /// session fails, and its retry starts a fresh process
  async fn request_open(&self, proc: &AgentProcess, method: &str, req: Value) -> Result<Result<(Value, Handoff), RpcError>> {
    match tokio::time::timeout(SESSION_OPEN_WAIT, proc.request_ordered(method, req)).await {
      Ok(answer) => {
        if answer.is_ok() && self.vendor == Vendor::Codex {
          let catalog = crate::acp::vendors::codex_persistent::Catalog::read(proc.codex.as_ref()).await;
          self.core.lock().model_facts.persistent = catalog;
        }
        Ok(answer)
      }
      Err(_) => {
        self.log(&format!("{method}: no answer within {} s", SESSION_OPEN_WAIT.as_secs()));
        // agy answers session/new only after Google's endpoints answer (loadCodeAssist, fetchAvailableModels), retrying
        // each unreachable call, so a blocked network is what outlasts the wait: point at the proxy setting
        let key = if self.vendor == Vendor::Antigravity { "host.newSessionTimeout.antigravity" } else { "host.newSessionTimeout" };
        Err(anyhow!(t(key)))
      }
    }
  }

  pub(crate) fn fail(&self, c: &mut Core, e: &anyhow::Error) {
    if is_auth(e) {
      c.status = SessionStatus::AuthRequired;
      c.start_outcome = Some(StartOutcome { stage: AgentHealthStage::AuthRequired, at: now_iso(), error: None });
      c.error = if let Some(a) = e.downcast_ref::<AccountAuthError>() { Some(a.0.clone()) } else { c.auth_hint.clone() };
      let note = c.error.as_ref().map(|x| format!(": {x}")).unwrap_or_default();
      self.log(&format!("auth required{note}"));
    } else {
      c.status = SessionStatus::Error;
      let text = error_text(e);
      c.error = Some(text.clone());
      let stage =
        if e.downcast_ref::<AgentSpawnError>().is_some() { AgentHealthStage::SpawnFailed } else { AgentHealthStage::HandshakeFailed };
      c.start_outcome = Some(StartOutcome { stage, at: now_iso(), error: Some(text.clone()) });
      self.log(&format!("error: {text}"));
    }
  }

  /// The advertised sign-in method authenticate would pick: the named one, or the first
  pub fn auth_method(&self, method_id: Option<&str>) -> Option<AuthMethodInfo> {
    let c = self.core.lock();
    let methods = c.auth_methods.as_ref()?;
    let id = method_id.map(str::to_owned).or_else(|| methods.first().map(|m| m.id.clone()))?;
    methods.iter().find(|m| m.id == id).cloned()
  }

  /// ACP authenticate goes to the agent itself; terminal-style methods are the caller's to run in a terminal
  pub async fn authenticate(self: &Arc<Self>, method_id: Option<&str>) -> Result<()> {
    let Some(proc) = self.core.lock().proc.clone() else { return Ok(()) };
    let method = self.auth_method(method_id).ok_or_else(|| anyhow!(t("host.noAuthMethod")))?;
    if method.terminal.is_some() {
      return Err(anyhow!(tp("host.terminalAuthMethod", &[("id", &method.id)])));
    }
    proc.request("authenticate", json!({ "methodId": method.id })).await.map_err(anyhow::Error::new)?;
    Ok(())
  }

  /// Retry establishing the session (after login / an error); a live process stuck on auth gets the credential again
  pub async fn retry(self: &Arc<Self>) -> Result<()> {
    let (stuck, confirmed) = {
      let mut c = self.core.lock();
      // A process started with variables its account no longer has (`adapter_updated`) is started again instead
      let stuck = c.proc.as_ref().is_some_and(|p| p.alive()) && c.status == SessionStatus::AuthRequired && !c.adapter_stale;
      if stuck {
        c.status = SessionStatus::Starting;
        c.error = None;
        c.auth_hint = None;
        self.touch(&mut c);
      }
      (stuck, c.provider_switch.take())
    };
    if !stuck {
      self.start_inner(None, confirmed).await;
      return Ok(());
    }
    let result: Result<()> = async {
      self.handoff().await?;
      self.open_session(None, None).await?;
      self.refresh_context_usage().await;
      Ok(())
    }
    .await;
    let ready = {
      let mut c = self.core.lock();
      if let Err(e) = result {
        self.fail(&mut c, &e);
      }
      let ready = c.status == SessionStatus::Ready;
      if ready {
        c.start_outcome = Some(StartOutcome { stage: AgentHealthStage::Ready, at: now_iso(), error: None });
      }
      self.touch(&mut c);
      ready
    };
    if ready {
      self.flush_queue();
    }
    Ok(())
  }

  pub(crate) fn busy(c: &Core) -> bool {
    c.phase.running
      || c.phase.editing
      || c.phase.staging
      || c.switching
      || c.hooks.gating
      || c.ultracode.rebuilding
      || c.status == SessionStatus::Starting
  }

  /// The agent process can be ended now and the session reopened later without losing anything: ready, nothing in
  /// flight (turn, edit, compaction, plan build, queued prompt, open card, background task, subagent, summoned round)
  /// and the native session restorable through session/resume or session/load (`SessionManager::release_idle`)
  pub fn releasable(&self) -> bool {
    let c = self.core.lock();
    Self::restartable(&c) && c.queue.entries.is_empty()
  }

  /// `releasable` less the queue: prompts waiting there are sent by whichever process the session has next
  pub(crate) fn restartable(c: &Core) -> bool {
    Self::quiet(c)
      && !c.tree.any_running()
      && !has_live_async_task(&c.state)
      // Releasing would kill the process and the wakeup with it
      && c.wake.pending(crate::util::now_ms()).is_none()
  }

  /// `restartable` less the work going on in the background (subagents, background tasks, a scheduled wakeup): ending
  /// the process now cuts short nothing the user is waiting on or answering
  fn quiet(c: &Core) -> bool {
    Self::restorable(c)
      && c.status == SessionStatus::Ready
      && c.acp_session_id.is_some()
      && !Self::busy(c)
      && !c.building_plan
      && c.pending_prompt.is_none()
      && c.compaction.completion.is_none()
      && c.perms.pending.is_empty()
      && c.questions.pending.is_empty()
      && c.relays.rounds.is_empty()
  }

  /// A live process whose native session another one can pick up through session/resume or session/load
  fn restorable(c: &Core) -> bool {
    let Some(proc) = c.proc.as_ref().filter(|p| p.alive()) else { return false };
    let caps = proc.caps();
    crate::json::truthy(caps.get("sessionCapabilities").and_then(|s| s.get("resume"))) || crate::json::truthy(caps.get("loadSession"))
  }

  /// Stopped on sign-in with nothing waiting on it: the process never resumed the native session, so ending it loses
  /// nothing, and the next open signs in afresh, possibly in an engine that can read the login (an SSH login's locked
  /// keychain cannot). Lets such a session go idle and be handed over instead of pinning its lease forever
  pub fn stalled_on_sign_in(&self) -> bool {
    let c = self.core.lock();
    c.status == SessionStatus::AuthRequired
      && !Self::busy(&c)
      && c.pending_prompt.is_none()
      && c.queue.entries.is_empty()
      && c.perms.pending.is_empty()
      && c.questions.pending.is_empty()
      && c.relays.rounds.is_empty()
      && !c.tree.any_running()
  }

  /// Something it started is not finished: a turn, edit, gate run, compaction, plan build, queued or pending prompt, open
  /// card, background task, subagent or summoned round. A scheduled wakeup does not count (it may be hours away). An
  /// engine that handed the machine over ends only once none of its sessions has any
  pub fn in_flight(&self) -> bool {
    Self::in_flight_locked(&self.core.lock())
  }

  pub(crate) fn in_flight_locked(c: &Core) -> bool {
    Self::work_besides_async_tasks(c) || has_live_async_task(&c.state)
  }

  fn work_besides_async_tasks(c: &Core) -> bool {
    Self::busy(c)
      || c.building_plan
      || c.pending_prompt.is_some()
      || c.compaction.completion.is_some()
      || !c.queue.entries.is_empty()
      || !c.perms.pending.is_empty()
      || !c.questions.pending.is_empty()
      || !c.relays.rounds.is_empty()
      || c.tree.any_running()
  }

  /// Some CLIs never send a terminal event for a detached command. During handoff give it
  /// time to report, then persist loss of observation before releasing the native process.
  pub(crate) fn ready_to_drain(&self) -> bool {
    const BACKGROUND_GRACE: Duration = Duration::from_secs(120);
    let mut c = self.core.lock();
    if Self::work_besides_async_tasks(&c) {
      c.drain_background = None;
      return false;
    }
    if !has_live_async_task(&c.state) {
      c.drain_background = None;
      return true;
    }
    let rev = c.rev;
    let (seen, since) = c.drain_background.get_or_insert_with(|| (rev, tokio::time::Instant::now()));
    if *seen != rev {
      *seen = rev;
      *since = tokio::time::Instant::now();
    }
    if since.elapsed() < BACKGROUND_GRACE {
      return false;
    }
    self.log("draining: detached task reported no progress for 120s; ending observation");
    disconnect_async_tasks(&mut c.state);
    self.touch(&mut c);
    true
  }

  /// Its agent process can go now: idle and restorable, or stopped on sign-in with nothing to lose
  pub fn can_let_go(&self) -> bool {
    self.releasable() || self.stalled_on_sign_in()
  }

  /// Whether this session was opened as a floating side chat off another session
  pub fn is_side_chat(&self) -> bool {
    self.core.lock().lineage.forked_from.as_ref().is_some_and(|f| f.side_chat)
  }

  /// Re-authenticate a replacement process, then resume / load the same native session
  pub async fn rebind_account(self: &Arc<Self>, account_id: &str) -> Result<()> {
    {
      let mut c = self.core.lock();
      if c.account_id.as_deref() == Some(account_id) && c.proc.as_ref().is_some_and(|p| p.alive()) && c.status == SessionStatus::Ready {
        return Ok(());
      }
      if Self::busy(&c) {
        return Err(anyhow!(t("history.unavailable")));
      }
      c.account_id = Some(account_id.to_owned());
    }
    self.reopen().await;
    Ok(())
  }

  /// The automatic switch's rebind: the session is already reserved by `switching`, which `busy` would refuse
  pub(crate) async fn rebind_reserved(self: &Arc<Self>, account_id: &str) {
    self.core.lock().account_id = Some(account_id.to_owned());
    self.reopen().await;
  }

  /// Rebuild the connection under a session whose prompts keep failing on a live process
  pub async fn reconnect(self: &Arc<Self>) -> Result<()> {
    {
      let c = self.core.lock();
      if c.status == SessionStatus::Closed {
        return Ok(());
      }
      if Self::busy(&c) {
        return Err(anyhow!(t("history.unavailable")));
      }
    }
    self.reopen().await;
    Ok(())
  }

  /// The adapter under this session's process was replaced on disk (an in-app update). The process keeps its own image
  /// but starts helpers from the new package (an older codex could not decode its newer code-mode host's frames), so
  /// the session reopens on the new adapter: now when nothing is in flight, otherwise at the next pause `flush_queue`
  /// sees. A background task or scheduled wakeup holds it back like any release. False when it has to wait; a session
  /// that cannot be restored stays on its process and waits for nothing
  pub fn adapter_updated(self: &Arc<Self>) -> bool {
    self.went_stale(false)
  }

  /// A session can keep the smaller catalog it opened with while sign-in was settling.
  /// A strict expansion for the same login warrants a fresh process. Never copy the probe's defaults
  /// into a live session or let a partial probe take away a working model.
  pub(crate) fn refresh_if_models_added(self: &Arc<Self>, account: Option<&str>, model: &ConfigControl) {
    {
      let mut c = self.core.lock();
      if c.account_id.as_deref() != account || c.status != SessionStatus::Ready
        || !models_added(self.vendor, &c.state.controls, model)
      {
        return;
      }
      // Another workspace may be the first to see the expansion. Even if this session cannot
      // resume, the next chat here must not take the old process still waiting in its warm slot.
      self.drop_warm();
      if !Self::restorable(&c) {
        return;
      }
      c.adapter_stale = true;
      // A pending selection or late reply releases the queue once it settles.
      if c.picks.adopt_pending || !c.picks.values.is_empty() || c.peer.detached || c.late.capture.is_some() || !Self::reserve_reopen(&mut c) {
        return;
      }
    }
    self.spawn_reopen();
  }

  /// The plugin account this session runs on now starts with other variables (a renewed credential) or is gone. Reopens
  /// like an updated adapter, but background work does not keep the process on the old sign-in for good: agy reads its
  /// token once, so a process that never pauses would otherwise fail its first request after the old ticket lapses.
  /// The next prompt from the user reopens first instead (`reserve_prompt_reopen`)
  pub fn credential_rotated(self: &Arc<Self>) -> bool {
    self.went_stale(true)
  }

  fn went_stale(self: &Arc<Self>, credential: bool) -> bool {
    {
      let mut c = self.core.lock();
      if !Self::restorable(&c) {
        // A process still starting may have read the old variables: it reopens once it is up. One stuck on sign-in
        // starts afresh at its retry
        if matches!(c.status, SessionStatus::Starting | SessionStatus::AuthRequired) {
          c.adapter_stale = true;
          c.credential_stale |= credential;
        }
        return true;
      }
      c.adapter_stale = true;
      c.credential_stale |= credential;
      if !Self::reserve_reopen(&mut c) {
        return false;
      }
    }
    self.spawn_reopen();
    true
  }

  /// Claim the reopen an updated adapter is owed, when nothing would be lost by it. `Starting` is set under the
  /// caller's lock so that a prompt arriving before `start` runs queues behind it
  pub(crate) fn reserve_reopen(c: &mut Core) -> bool {
    if !c.adapter_stale || !Self::restartable(c) {
      return false;
    }
    Self::claim_reopen(c);
    true
  }

  /// The reopen a prompt from the user claims before it goes out: what `reserve_reopen` allows, and for a process on a
  /// stale sign-in (`credential_stale`) also while background work runs. That work ends with the process either way:
  /// the process cannot outlive its sign-in, and the reconnect after a turn failed on it (`reserve_reauth`) drops it too
  pub(crate) fn reserve_prompt_reopen(c: &mut Core) -> bool {
    if Self::reserve_reopen(c) {
      return true;
    }
    if !c.adapter_stale || !c.credential_stale || !Self::quiet(c) {
      return false;
    }
    Self::claim_reopen(c);
    true
  }

  fn claim_reopen(c: &mut Core) {
    c.adapter_stale = false;
    c.credential_stale = false;
    c.status = SessionStatus::Starting;
  }

  pub(crate) fn spawn_reopen(self: &Arc<Self>) {
    let me = self.clone();
    tokio::spawn(async move { me.reopen().await });
  }

  /// The native session is locked by an agent another Acpira sidecar left running (an extension host orphaned by a dropped
  /// remote connection): end that process, then start over like Retry. The holder is checked again right before the signal
  pub async fn take_over(self: &Arc<Self>) -> Result<()> {
    let holder = {
      let c = self.core.lock();
      if c.status != SessionStatus::Error {
        return Ok(());
      }
      c.lock_holder
    };
    if let Some(pid) = holder
      && lock_holder::held_by_sibling(pid).await
    {
      self.log(&format!("taking the session over from pid {pid}"));
      lock_holder::terminate(pid).await;
    }
    self.start().await;
    Ok(())
  }

  async fn reopen(self: &Arc<Self>) {
    let settings = acpira_shared::turn_settings::capture_turn_settings(&self.core.lock().state.controls);
    // start() flushes queued prompts as soon as the agent is ready. Hold them through settings replay.
    self.hold_settings(&settings);
    self.start().await;
    self.adopt_controls(settings).await;
  }

  pub fn dispose(self: &Arc<Self>) {
    if let (_, Some(f)) = self.close() {
      tokio::spawn(f);
    }
  }

  /// Closed like dispose, for a host about to exit: the agent processes, summoned children's included (for a hard kill if
  /// waiting runs out), and the future that closes its ACP session and ends them all
  pub fn shutdown(self: &Arc<Self>) -> (Vec<Arc<AgentProcess>>, Option<BoxFuture<()>>) {
    self.close()
  }

  fn close(self: &Arc<Self>) -> (Vec<Arc<AgentProcess>>, Option<BoxFuture<()>>) {
    let proc = self.core.lock().proc.clone();
    let (children, closing, peers) = {
      let mut c = self.core.lock();
      c.usage.clear_timer();
      c.perms.epoch += 1;
      c.status = SessionStatus::Closed;
      c.queue = PromptQueue::default();
      c.peer = PeerTurn::default();
      c.tree.settle("disposed", false);
      self.drain_terminal(&mut c);
      if c.phase.running {
        self.settle(&mut c, TurnStop::Cancelled, None);
      }
      self.cancel_all_permissions(&mut c);
      self.cancel_all_questions(&mut c);
      let peers: Vec<String> = c.relays.procs.values().map(|rp| rp.peer.clone()).filter(|p| !p.is_empty()).collect();
      let children = self.relay_close(&mut c);
      (children, self.drop_process(&mut c), peers)
    };
    let (children, mut starting) = children;
    // Summoned children's jobs on an SSH host stop after the session's own
    let closing: Option<BoxFuture<()>> = match (peers.is_empty(), self.remote_folder()) {
      (false, Some(_)) => {
        let me = self.clone();
        Some(Box::pin(async move {
          if let Some(f) = closing {
            f.await;
          }
          me.close_host_jobs(peers).await;
        }))
      }
      _ => closing,
    };
    let mut procs: Vec<Arc<AgentProcess>> = proc.into_iter().collect();
    procs.extend(children.iter().cloned());
    if children.is_empty() && *starting.borrow() == 0 {
      return (procs, closing);
    }
    // Summoned children end alongside the agent's own close, and starts still in flight end the process they spawn:
    // all awaited by whoever runs the future
    let all: BoxFuture<()> = Box::pin(async move {
      let mut ends = tokio::task::JoinSet::new();
      for p in children {
        ends.spawn(async move { p.kill().await });
      }
      if let Some(f) = closing {
        ends.spawn(f);
      }
      ends.spawn(async move {
        let _ = starting.wait_for(|n| *n == 0).await;
      });
      while ends.join_next().await.is_some() {}
    });
    (procs, Some(all))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::session::test_support::{attach_duplex, make_session};
  use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

  fn hermes_record(acp_id: &str) -> Value {
    json!({
      "id": "s-hermes", "agent": "hermes", "acpSessionId": acp_id, "cwd": "/tmp", "title": "Hermes chat",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [
        { "role": "user", "text": "hello" },
        { "role": "agent", "blocks": [{ "type": "text", "markdown": "hi" }], "stop": "end_turn" }
      ],
      "controls": { "modes": [], "options": [] }, "commands": []
    })
  }

  #[tokio::test(start_paused = true)]
  async fn draining_expires_only_an_unobserved_background_task_after_the_turn() {
    let (_dir, s) = make_session(hermes_record("native"));
    let (_proc, _peer) = attach_duplex(&s, caps_init());
    {
      let mut c = s.core.lock();
      c.status = SessionStatus::Ready;
      c.state.turns[1].as_agent_mut().unwrap().blocks.push(serde_json::from_value(json!({
        "type":"tool_call", "id":"shell", "kind":"execute", "verb":"run", "status":"in_progress",
        "asyncTask":{"id":"task","state":"running","canStop":true}
      })).unwrap());
    }
    assert!(!s.ready_to_drain());
    tokio::time::advance(Duration::from_secs(119)).await;
    {
      let mut c = s.core.lock();
      s.touch(&mut c);
    }
    assert!(!s.ready_to_drain());
    tokio::time::advance(Duration::from_secs(119)).await;
    assert!(!s.ready_to_drain(), "observed progress reset the wait");
    s.core.lock().phase.running = true;
    tokio::time::advance(Duration::from_secs(600)).await;
    assert!(!s.ready_to_drain(), "a foreground turn still owns its process");
    s.core.lock().phase.running = false;
    assert!(!s.ready_to_drain());
    tokio::time::advance(Duration::from_secs(120)).await;
    assert!(s.ready_to_drain());
    assert!(!s.in_flight());
    let record = serde_json::to_value(s.to_record()).unwrap();
    let row = &record["turns"][1]["blocks"][1];
    assert_eq!(row["observation"], "unknown");
    assert_eq!(row["asyncTask"]["state"], "running");
    assert_eq!(row["asyncTask"]["canStop"], false);
  }

  fn caps_init() -> Value {
    json!({
      "protocolVersion": 1,
      "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "resume": {} } }
    })
  }

  fn catalog(ids: &[&str]) -> ConfigControl {
    ConfigControl {
      id: "model".into(),
      options: ids.iter().map(|id| SessionOption { id: (*id).into(), ..Default::default() }).collect(),
      ..Default::default()
    }
  }

  #[test]
  fn catalog_expansion_requires_distinct_models_and_unambiguous_claude_aliases() {
    let before = |ids: &[&str]| SessionControls { options: vec![catalog(ids)], ..Default::default() };
    let old = before(&["sonnet", "fable"]);
    let larger = catalog(&["sonnet", "fable[1m]", "opus"]);
    assert!(models_added(Vendor::Claude, &old, &larger));
    assert!(!models_added(Vendor::Other, &old, &larger));
    for ids in [
      ["sonnet", "fable", "fable"],
      ["sonnet", "fable[1m]", "fable[2m]"],
      ["sonnet", "opus", "haiku"],
    ] {
      assert!(!models_added(Vendor::Claude, &old, &catalog(&ids)), "{ids:?}");
    }
    assert!(!models_added(Vendor::Claude, &before(&["fable", "fable[1m]"]), &larger));
    let mut changed = catalog(&["sonnet", "fable", "opus"]);
    changed.options[1].group = Some(OptionGroup { id: "other".into(), name: "Other".into() });
    assert!(!models_added(Vendor::Other, &old, &changed));
  }

  #[tokio::test]
  async fn catalog_refresh_waits_for_a_busy_session_and_matches_the_exact_login() {
    let (_dir, s) = make_session(hermes_record("native"));
    let (_proc, _peer) = attach_duplex(&s, caps_init());
    let new = catalog(&["a", "b"]);
    for account in [None, Some("one")] {
      {
        let mut c = s.core.lock();
        c.status = SessionStatus::Ready;
        c.account_id = account.map(str::to_owned);
        c.phase.running = true;
        c.adapter_stale = false;
        c.state.controls.options = vec![catalog(&["a"])];
      }
      for other in [None, Some("one"), Some("two")].into_iter().filter(|other| *other != account) {
        s.refresh_if_models_added(other, &new);
        assert!(!s.core.lock().adapter_stale);
      }
      s.refresh_if_models_added(account, &new);
      let c = s.core.lock();
      assert!(c.adapter_stale && c.phase.running);
      assert_eq!(c.status, SessionStatus::Ready);
      assert_eq!(c.state.controls.options, [catalog(&["a"])]);
    }
  }

  #[tokio::test(start_paused = true)]
  async fn resume_timeout_clears_replaying_and_exits_starting() {
    let (_dir, s) = make_session(hermes_record("old-sid"));
    s.core.lock().status = SessionStatus::Starting;
    let (_proc, _peer) = attach_duplex(&s, caps_init());
    let err = s.open_session(None, None).await.unwrap_err();
    assert!(err.to_string().contains("90"), "{err}");
    assert!(!s.core.lock().replaying);
  }

  #[tokio::test]
  async fn hermes_not_found_on_resume_rebinds_without_retrying_load() {
    let (_dir, s) = make_session(hermes_record("old-sid"));
    s.core.lock().status = SessionStatus::Starting;
    let (_proc, peer) = attach_duplex(&s, caps_init());
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      let mut lines = BufReader::new(r).lines();
      let mut methods = vec![];
      while let Ok(Some(line)) = lines.next_line().await {
        let req: Value = serde_json::from_str(&line).unwrap();
        let method = req["method"].as_str().unwrap_or("").to_owned();
        let id = req["id"].clone();
        methods.push(method.clone());
        let resp = match method.as_str() {
          "session/resume" => json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32603, "message": "Internal error", "data": { "details": "not_found" } }
          }),
          "session/new" => json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "fresh-sid" } }),
          _ => continue,
        };
        w.write_all(format!("{resp}\n").as_bytes()).await.unwrap();
        w.flush().await.unwrap();
        if method == "session/new" {
          break;
        }
      }
      methods
    });
    s.open_session(None, None).await.unwrap();
    let methods = server.await.unwrap();
    assert_eq!(methods, vec!["session/resume", "session/new"]);
    let c = s.core.lock();
    assert_eq!(c.status, SessionStatus::Ready);
    assert_eq!(c.acp_session_id.as_deref(), Some("fresh-sid"));
    assert!(c.lineage.history_pending);
    assert!(!c.replaying);
  }

  #[tokio::test]
  async fn codex_thread_not_loaded_on_resume_rebinds_without_retrying_load_or_dropping_mcp() {
    let err = RpcError {
      code: -32603,
      message: "Internal error".into(),
      data: Some(json!({ "details": "thread not loaded: 00000000-0000-0000-0000-000000000001" })),
    };
    assert!(!should_retry_restore_without_mcp(&err));

    let record = json!({
      "id": "s-codex", "agent": "codex", "acpSessionId": "00000000-0000-0000-0000-000000000001",
      "cwd": "/tmp", "title": "New session",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "controls": { "modes": [], "options": [] }, "commands": []
    });
    let (_dir, s) = make_session(record);
    s.core.lock().status = SessionStatus::Starting;
    let (_proc, peer) = attach_duplex(&s, caps_init());
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      let mut lines = BufReader::new(r).lines();
      let mut methods = vec![];
      while let Ok(Some(line)) = lines.next_line().await {
        let req: Value = serde_json::from_str(&line).unwrap();
        let method = req["method"].as_str().unwrap_or("").to_owned();
        let id = req["id"].clone();
        methods.push(method.clone());
        let resp = match method.as_str() {
          "session/resume" => json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32603, "message": "Internal error", "data": { "details": "thread not loaded: 00000000-0000-0000-0000-000000000001" } }
          }),
          "session/new" => json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "fresh-codex-sid" } }),
          _ => continue,
        };
        w.write_all(format!("{resp}\n").as_bytes()).await.unwrap();
        w.flush().await.unwrap();
        if method == "session/new" {
          break;
        }
      }
      methods
    });
    s.open_session(None, None).await.unwrap();
    let methods = server.await.unwrap();
    assert_eq!(methods, vec!["session/resume", "session/new"]);
    let c = s.core.lock();
    assert_eq!(c.status, SessionStatus::Ready);
    assert_eq!(c.acp_session_id.as_deref(), Some("fresh-codex-sid"));
    assert!(!c.lineage.history_pending);
    assert!(!c.replaying);
  }
}
