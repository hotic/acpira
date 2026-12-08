//! The session lifecycle: spawn or borrow the agent process, initialize, hand the account credential over, then resume /
//! load / create the native session; retry, rebind, reconnect and take over rebuild it, close ends it

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use acpira_shared::inventory::AgentHealthStage;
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
use crate::acp::transcript::normalize::{disconnect_async_tasks, has_live_async_task, runtime_info_of, seal_replay};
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

/// Whether a failed session/resume or session/load is worth retrying without Acpira's MCP server: skip errors that
/// already establish auth failure, a missing or locked session, or an unimplemented method.
fn should_retry_restore_without_mcp(e: &RpcError) -> bool {
  let err = anyhow::Error::new(e.clone());
  !is_auth(&err) && !is_session_gone(&err) && !is_session_locked(&err) && !is_method_missing(&err) && e.code != -32002
}

impl AcpSession {
  /// The plugins' prompt folders for a built-in agent session (`acpira_agent::acp::LAYERS_META`), taken as it opens.
  /// They are this machine's files, which the built-in agent reads here also for a folder on an SSH host. With them the
  /// machine whose settings it reads (`with_client_settings`)
  pub(crate) fn with_prompt_layers(&self, req: &mut Value, agent: &str) {
    if agent != crate::acp::agents::registry::SELF_AGENT_ID {
      return;
    }
    self.with_client_settings(req, agent);
    let layers = self.deps.plugin_prompts.as_ref().map(|f| f()).unwrap_or_default();
    if !layers.is_empty() {
      req["_meta"][acpira_agent::acp::LAYERS_META] = json!(layers);
    }
    // Its skills too, which it lists and loads like the user's own; the engine's own first
    let skills: Vec<_> = self.deps.plugin_runtime.as_ref().map(|rt| rt.shipped_skills().into_iter().chain(rt.contributed_skills()).collect()).unwrap_or_default();
    if !skills.is_empty() {
      req["_meta"][acpira_agent::acp::SKILLS_META] = json!(skills);
    }
  }

  /// The texts the engine writes for this session's agent (MCP instructions, edit / fork leads, briefs), read now:
  /// built-in, with Acpira's own overrides, the plugins' and the project's (`acpira_agent::prompt::library`). Engine
  /// texts take no model family. A folder on an SSH host leaves the project's out, since this disk's copy of the path
  /// may be another project
  pub(crate) fn prompts(&self) -> acpira_agent::prompt::Library {
    use acpira_agent::prompt::{Library, Places};
    let cwd = std::path::Path::new(&self.cwd);
    let places = match self.remote_folder() {
      Some(_) => Places::on_host(cwd, Default::default()),
      None => Places::new(cwd, acpira_agent::turn::user_home().as_deref()),
    };
    let layers = self.deps.plugin_prompts.as_ref().map(|f| f()).unwrap_or_default();
    Library::load(&places.with_data(self.deps.data_home.as_deref()).with_layers(layers))
  }

  /// Params for session/new, resume and load (and an edit's fresh session): the shared MCP servers for this agent and
  /// cwd (`shared_config::mcp`, filtered by the process's `mcpCapabilities`) plus Acpira's own server (`host_mcp.rs`);
  /// Claude sessions also ask for summarized thinking (see `claude_thinking`), the raw workflow progress frames
  /// (`claude_workflow`) and, while Ultra is the effort, ultracode (`claude_ultracode`)
  /// The project's other folders as `additionalDirectories`, to an agent that advertises them. Read at every new, load and
  /// resume, so an edited project reaches a session the next time it opens (ACP takes a new list while `cwd` stays).
  /// Local folders only: a folder on an SSH host goes out as its host path, which a project's local folders are not
  pub(crate) fn with_other_folders(&self, proc: &AgentProcess, req: &mut Value) {
    if self.remote_folder().is_some() || !crate::json::truthy(proc.caps().get("sessionCapabilities").and_then(|s| s.get("additionalDirectories"))) {
      return;
    }
    let dirs: Vec<String> = self
      .deps
      .policy
      .other_folders(&self.cwd)
      .into_iter()
      .filter(|d| !acpira_shared::remote::is_remote_folder(d) && std::path::Path::new(d).is_dir())
      .collect();
    if !dirs.is_empty() {
      self.log(&format!("additionalDirectories: {}", dirs.join(", ")));
      req["additionalDirectories"] = json!(dirs);
    }
  }

  /// The stdio entries of `servers` put behind a loopback Streamable HTTP bridge (`local_run::mcp_http`), for a CLI
  /// that takes no stdio server where it runs (Codex under local run on an SSH host): the entries to send, and the
  /// bridge to keep for as long as that CLI runs. A bridge that cannot start leaves the stdio entries out
  pub(crate) async fn bridged_mcp(&self, servers: Vec<Value>, cwd: String) -> (Vec<Value>, Option<crate::acp::local_run::mcp_http::McpHttpBridge>) {
    let log: crate::store::transcript_store::LogFn = {
      let me = self.me.clone();
      Arc::new(move |line: &str| {
        if let Some(s) = me.upgrade() {
          s.log(line);
        }
      })
    };
    match crate::acp::local_run::mcp_http::McpHttpBridge::rewrite(servers.clone(), cwd, log).await {
      Ok((rewritten, bridge, names)) => {
        if !names.is_empty() {
          self.log(&format!("remote: bridged stdio MCP over HTTP: {}", names.join(", ")));
        }
        (rewritten, bridge)
      }
      Err(e) => {
        self.log(&format!("remote: could not start MCP HTTP bridge: {e:#}"));
        (servers.into_iter().filter(|s| crate::acp::local_run::mcp_http::stdio_spec(s).is_none()).collect(), None)
      }
    }
  }

  pub(crate) async fn session_request(&self, proc: &AgentProcess, acp_id: Option<&str>) -> Value {
    let caps = runtime_info_of(&proc.init).mcp;
    // A folder on an SSH host: the host's path and prompt files first, since its project MCP file is read there too
    let mut req = self.with_remote(json!({ "cwd": self.cwd })).await;
    self.with_other_folders(proc, &mut req);
    let mut servers = match &self.deps.shared_mcp {
      Some(provider) => {
        // A folder on an SSH host has no project MCP file here: the user's own servers, then the host's project ones
        let (servers, line) = provider(self.deps.registry.protocol_id(&self.agent).to_owned(), self.process_cwd(), caps, self.remote_folder().is_none()).await;
        if let Some(line) = line {
          self.log(&line);
        }
        servers
      }
      None => vec![],
    };
    // The project root on the host, or the folder itself outside a repository; nothing when the host could not be asked
    let places = req.pointer(&format!("/_meta/{}/places", crate::acp::session::remote::META.replace('/', "~1")));
    let host_root = places.map(|p| p.get("root").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| crate::workspace::folder_path(&self.cwd).to_string_lossy().into_owned()));
    if let Some(root) = host_root {
      let (host, names, skipped) = self.arc().host_mcp_servers(&root, caps).await;
      servers.retain(|s| !s.get("name").and_then(Value::as_str).is_some_and(|n| names.iter().any(|x| x == n)));
      let sent: Vec<&str> = host.iter().filter_map(|s| s.get("name").and_then(Value::as_str)).collect();
      if !names.is_empty() {
        let mut line = format!("host MCP: {}", if sent.is_empty() { "none sent".into() } else { sent.join(", ") });
        if !skipped.is_empty() {
          line.push_str(&format!("; skipped {}", skipped.join(", ")));
        }
        self.log(&line);
      }
      servers.extend(host);
    }
    // The entry's env carries a grant for this session: the hub finds it when the agent calls ask_agent
    let entry = self.deps.host_mcp.as_ref().and_then(|h| h.entry_for_session(&self.agent, &self.arc(), None, 0));
    if acpira_shared::host_tools::push_entry(&mut servers, entry) {
      self.log(&format!("shared MCP: left out the server named {}, which is Acpira's own", acpira_shared::host_tools::SERVER));
    }
    // The plugins' processes may change the list; Acpira's own server stays
    let mut servers = self.plugin_mcp(servers).await;
    {
      let c = self.core.lock();
      if !c.mcp_skip.is_empty() {
        servers.retain(|s| !c.mcp_skip.iter().any(|n| s.get("name").and_then(Value::as_str) == Some(n)));
        self.log(&format!("MCP left out after failing to start: {}", c.mcp_skip.join(", ")));
      }
    }
    // Codex 0.170.0 rejects local stdio MCP servers when CODEX_EXEC_SERVER_URL replaces the local environment,
    // while connecting directly from this machine to Streamable HTTP MCP entries (`remote::mcp_http`)
    let servers = if self.local_run() == Some(crate::acp::local_run::LocalRun::Exec)
      && self.remote_folder().is_some()
      && caps.is_some_and(|c| c.http)
    {
      let (servers, bridge) = self.bridged_mcp(servers, self.process_cwd()).await;
      *self.mcp_bridge.lock() = bridge;
      servers
    } else {
      self.mcp_bridge.lock().take();
      servers
    };
    self.core.lock().mcp_sent = servers.iter().filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_owned)).collect();
    req["mcpServers"] = json!(servers);
    self.with_prompt_layers(&mut req, &self.agent);
    if let Some(id) = acp_id {
      req["sessionId"] = json!(id);
    }
    if self.vendor.summarized_thinking() {
      let def_env = self.def().env.and_then(|e| e.get("MAX_THINKING_TOKENS").cloned());
      let budget = def_env.or_else(|| std::env::var("MAX_THINKING_TOKENS").ok());
      req = crate::acp::vendors::claude_thinking::with_thinking(req, budget.as_deref());
    }
    if self.vendor.workflows() {
      req = crate::acp::vendors::claude_workflow::with_raw_progress(req);
    }
    // After thinking and the raw progress filter: all three merge into the same `_meta.claudeCode`
    let req = self.with_ultracode(req);
    // Claude Code or Antigravity in a folder on an SSH host: its stand-in, native tools routed to the host, host instructions
    self.with_remote_stand(req).await
  }

  /// Kill the current CLI; its exit / updates must not touch the session after this. session/close goes out first
  /// when the agent advertises it (close is not delete: it lets the agent flush and release its lock)
  pub(crate) fn drop_process(&self, c: &mut Core) -> Option<BoxFuture<()>> {
    // Codex's exec-server on an SSH host ends with its CLI, also one that never came up
    self.exec_tunnel.lock().take();
    self.mcp_bridge.lock().take();
    c.adapter_stale = false;
    c.credential_stale = false;
    let proc = c.proc.take()?;
    c.proc_gen += 1;
    c.perms.epoch += 1;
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
    let me = self.clone();
    Box::pin(async move {
      let closing = {
        let mut c = me.core.lock();
        c.status = SessionStatus::Starting;
        c.start_aborted = false;
        c.error = None;
        c.auth_hint = None;
        c.lock_holder = None;
        me.touch(&mut c);
        me.drop_process(&mut c)
      };
      let result: Result<()> = async {
        // Native session stores can hold a process lock until the old CLI exits
        if let Some(f) = closing {
          f.await;
        }
        me.connect().await?;
        me.open_session().await?;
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

  async fn connect(self: &Arc<Self>) -> Result<()> {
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
    let handlers: Arc<dyn ClientHandlers> = Arc::new(SessionHandlers { session: self.me.clone(), gen_id });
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
      Some(pool) if !launched && !on_host => pool.take(&self.agent, &dir, account.as_deref(), handlers.clone()).await,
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
          .ok_or_else(|| crate::acp::agents::registry::not_found(&def))?;
        self.log(&format!("spawn {bin} {} (cwd {}){account_note}", def.args.join(" "), self.cwd));
        let mut env = match (&account, &self.deps.accounts) {
          (Some(a), Some(h)) => h.spawn_env(self.agent.clone(), a.clone()).await,
          _ => None,
        };
        if let Some(exec) = self.remote_exec_env(&def, &bin).await? {
          env.get_or_insert_with(Default::default).extend(exec);
        }
        // A CLI that did not start leaves no exec-server behind on the host
        spawn_agent(&def, &bin, &dir, handlers, env.as_ref(), None).await.inspect_err(|_| drop(self.exec_tunnel.lock().take()))?
      }
    };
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
          (Some(a), Some(h)) => h.spawn_env(self.agent.clone(), a.clone()).await,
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

  async fn open_session(self: &Arc<Self>) -> Result<()> {
    let (proc, acp_id, importing) = {
      let c = self.core.lock();
      (c.proc.clone().ok_or_else(|| anyhow!("no process"))?, c.acp_session_id.clone(), c.lineage.import_pending)
    };
    let caps = proc.caps().clone();
    if let Some(acp_id) = acp_id {
      let req = self.session_request(&proc, Some(&acp_id)).await;
      let (mut gone, mut failed, mut locked, mut unresumable): (bool, Option<anyhow::Error>, bool, bool) = (false, None, false, false);
      let mut holder: Option<u32> = None;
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
              }
              self.apply_controls(&mut c, r.get("modes"), r.get("configOptions"));
              c.status = SessionStatus::Ready;
              c.unprompted = false;
              drop(c);
              drop(handoff);
              self.log(&format!("{method} ok"));
              return Ok(true);
            }
            Err(e) => {
              self.core.lock().replaying = false;
              let e = anyhow::Error::new(e);
              // error_text keeps the peer's reason from `data` (codex-acp sends a bare "Internal error" plus details)
              self.log(&format!("{method} failed: {}", error_text(&e)));
              if is_auth(&e) {
                return Err(e);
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
        if c.lineage.import_pending {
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
      let reason = if gone {
        "peer no longer has this session"
      } else if unresumable {
        "peer cannot resume this session"
      } else {
        "peer supports neither resume nor load"
      };
      let mut c = self.core.lock();
      if !c.state.turns.is_empty() {
        // Keep the local identity and transcript; the next prompt hands them to the replacement native peer once.
        c.lineage.history_pending = true;
        c.lineage.history_context = true;
      }
      c.lineage.agent_title_muted = c.lineage.history_context || c.state.title.as_deref().is_some_and(|t| !t.is_empty() && t != crate::i18n::t("session.untitled"));
      c.acp_session_id = None;
      drop(c);
      self.log(&format!("{reason}; rebinding in place to a fresh native session, retained history owed on its next prompt"));
    }
    // A fresh native session starts with no command inventory; cleared before the request because peers advertise
    // commands while session/new is still in flight
    self.core.lock().state.commands = vec![];
    // Ordered: pi-acp re-sends the startup banner as a chunk right after this response, which must meet the recorded banner
    let req = self.session_request(&proc, None).await;
    let (r, handoff) = match self.request_open(&proc, "session/new", req.clone()).await? {
      // An agent that cannot start Acpira's MCP server must still get a session: retry once without it, and leave it out
      // of this agent's later requests for the life of the sidecar
      Err(e) if acpira_shared::host_tools::has_server(&req) && !is_auth(&anyhow::Error::new(e.clone())) => {
        let err = anyhow::Error::new(e.clone());
        self.log(&format!("session/new with the Acpira MCP server failed ({}); retrying without it", error_text(&err)));
        let (r, h) = self.request_open(&proc, "session/new", acpira_shared::host_tools::without_server(req)).await?.map_err(anyhow::Error::new)?;
        if let Some(h) = &self.deps.host_mcp {
          h.refuse(&self.agent);
        }
        (r, h)
      }
      other => other.map_err(anyhow::Error::new)?,
    };
    let mut c = self.core.lock();
    let sid = r.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
    c.acp_session_id = Some(sid.clone());
    c.unprompted = true;
    Self::note_startup_banner(&mut c, r.get("_meta"));
    self.apply_controls(&mut c, r.get("modes"), r.get("configOptions"));
    c.status = SessionStatus::Ready;
    let opts: Vec<String> = c.state.controls.options.iter().map(|o| format!("{}({})", o.id, o.options.len())).collect();
    let line = format!(
      "session/new ok: {sid} · modes {} · options {}",
      c.state.controls.modes.len(),
      if opts.is_empty() { "-".into() } else { opts.join(" ") }
    );
    drop(c);
    drop(handoff);
    self.log(&line);
    Ok(())
  }

  /// session/new, session/resume and session/load, bounded: an agent that never answers (a reused warm process wedged
  /// with the request unread, or a stalled provider/gateway during restore) would leave the session starting forever on
  /// every page showing it. The outer error is the timeout, which skips the retry without Acpira's MCP server; the
  /// session fails, and its retry starts a fresh process
  async fn request_open(&self, proc: &AgentProcess, method: &str, req: Value) -> Result<Result<(Value, Handoff), RpcError>> {
    match tokio::time::timeout(SESSION_OPEN_WAIT, proc.request_ordered(method, req)).await {
      Ok(answer) => Ok(answer),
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
    let stuck = {
      let mut c = self.core.lock();
      // A process started with variables its account no longer has (`adapter_updated`) is started again instead
      let stuck = c.proc.as_ref().is_some_and(|p| p.alive()) && c.status == SessionStatus::AuthRequired && !c.adapter_stale;
      if stuck {
        c.status = SessionStatus::Starting;
        c.error = None;
        c.auth_hint = None;
        self.touch(&mut c);
      }
      stuck
    };
    if !stuck {
      self.start().await;
      return Ok(());
    }
    let result: Result<()> = async {
      self.handoff().await?;
      self.open_session().await?;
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
    let c = self.core.lock();
    Self::busy(&c)
      || c.building_plan
      || c.pending_prompt.is_some()
      || c.compaction.completion.is_some()
      || !c.queue.entries.is_empty()
      || !c.perms.pending.is_empty()
      || !c.questions.pending.is_empty()
      || !c.relays.rounds.is_empty()
      || c.tree.any_running()
      || has_live_async_task(&c.state)
  }

  /// Its agent process can go now: idle and restorable, or stopped on sign-in with nothing to lose
  pub fn can_let_go(&self) -> bool {
    self.releasable() || self.stalled_on_sign_in()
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
    self.start().await;
    if self.status() == SessionStatus::Ready {
      self.adopt_controls(settings).await;
    }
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

  fn caps_init() -> Value {
    json!({
      "protocolVersion": 1,
      "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "resume": {} } }
    })
  }

  #[tokio::test(start_paused = true)]
  async fn resume_timeout_clears_replaying_and_exits_starting() {
    let (_dir, s) = make_session(hermes_record("old-sid"));
    s.core.lock().status = SessionStatus::Starting;
    let (_proc, _peer) = attach_duplex(&s, caps_init());
    let err = s.open_session().await.unwrap_err();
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
    s.open_session().await.unwrap();
    let methods = server.await.unwrap();
    assert_eq!(methods, vec!["session/resume", "session/new"]);
    let c = s.core.lock();
    assert_eq!(c.status, SessionStatus::Ready);
    assert_eq!(c.acp_session_id.as_deref(), Some("fresh-sid"));
    assert!(c.lineage.history_pending);
    assert!(!c.replaying);
  }
}
