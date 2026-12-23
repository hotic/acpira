//! Session open parameters: project context, MCP servers and vendor capabilities.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::acp::session::AcpSession;
use crate::acp::transcript::normalize::runtime_info_of;
use crate::acp::transport::process::AgentProcess;
use crate::acp::vendors::Vendor;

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

  /// Params for session/new, resume and load (and an edit's fresh session): the shared MCP servers for this agent and
  /// cwd (`shared_config::mcp`, filtered by the process's `mcpCapabilities`) plus Acpira's own server (`host_mcp.rs`);
  /// Claude sessions also ask for summarized thinking (see `claude_thinking`), the raw workflow progress frames
  /// (`claude_workflow`) and, while Ultra is the effort, ultracode (`claude_ultracode`)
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
    self.remember_skill_sources(&req);
    if let Some(id) = acp_id {
      req["sessionId"] = json!(id);
    }
    // agy can end the turn after introducing a choice without calling ask_question. The SSH note appends to this one.
    if self.vendor == Vendor::Antigravity && proc.caps()["_meta"]["antigravity"]["systemPrompt"]["append"] == true {
      req["_meta"]["antigravity"]["systemPrompt"]["append"] = json!(self.prompts().text("antigravity/questions", acpira_agent::prompt::BASE));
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
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::session::test_support::{attach_duplex, make_session};

  #[tokio::test]
  async fn only_antigravity_with_prompt_append_gets_the_question_instruction() {
    for (agent, append) in [("antigravity", true), ("antigravity", false), ("codex", true)] {
      let (_dir, s) = make_session(json!({
        "id": "s", "agent": agent, "cwd": "/tmp", "title": "Test",
        "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z", "turns": [],
        "controls": { "modes": [], "options": [] }, "commands": []
      }));
      let (proc, _peer) = attach_duplex(&s, json!({
        "agentCapabilities": { "_meta": { "antigravity": { "systemPrompt": { "append": append } } } }
      }));
      for id in [None, Some("restored")] {
        let req = s.session_request(&proc, id).await;
        let note = &req["_meta"]["antigravity"]["systemPrompt"];
        if agent == "antigravity" && append {
          assert!(note["append"].as_str().is_some_and(|text| text.contains("ask_question")));
        } else {
          assert!(note.is_null());
        }
      }
    }
  }
}
