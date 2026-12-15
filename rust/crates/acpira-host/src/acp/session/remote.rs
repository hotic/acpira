//! A session whose folder is on an SSH host (`ssh://<alias>/<path>`, docs/dev/remote.md). Under local run the
//! built-in agent runs here, and its project tools come to the engine as `_acpira/remoteTool`
//! requests, which go to the host's helper (`remote::helper`, the `tool` op) over the host's connection. The helper's
//! progress chunks go back to the agent as `_acpira/remoteProgress` notifications, its spilled outputs ride in the
//! answer. A turn's cancel reaches the agent's request as `$/cancel_request`, which drops the helper call and with it
//! the command's process group on the host. A stand-in CLI's project tools take the same path (`stand.rs`)

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use acpira_shared::remote::{RemoteFolder, parse_remote_folder};
use acpira_shared::transcript::ToolKind;
use serde_json::{Value, json};

use crate::acp::session::AcpSession;
use crate::acp::transport::cancel::Cancel;
use crate::acp::transport::rpc::RpcError;
use crate::remote_seam::{RemoteEvent as Event, RemoteStream};

pub use acpira_shared::remote::{META, PROGRESS, TOOL};
/// How long a tool call waits for the host's connection to come (back) up
const CONNECT_WAIT: Duration = Duration::from_secs(60);
/// How long a show call waits for the copies of its files to come over: well under the shortest tool-call timeout a
/// CLI gives an MCP server, so a large video over a slow link costs the copy, never the call
const SHOWN_COPY_WAIT: Duration = Duration::from_secs(20);
/// How long opening a session waits for the host to read its prompt files
const PLACES_WAIT: Duration = Duration::from_secs(30);

/// A notification to the agent process a request came from
pub type Notify = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// A project stdio MCP server on the folder's host, as its file declares it (variables already expanded here)
#[derive(Clone, Debug)]
pub struct HostStdio {
  pub command: String,
  pub args: Vec<String>,
  pub env: serde_json::Map<String, Value>,
  /// Where it starts: the project root on the host
  pub cwd: String,
}

impl AcpSession {
  /// The session's folder on an SSH host, when it is one
  pub fn remote_folder(&self) -> Option<RemoteFolder> {
    parse_remote_folder(&self.cwd)
  }

  /// Whether something listens on a loopback port of the session's SSH host (`open_browser`'s check before a page opens)
  pub(crate) async fn host_listening(&self, host: &str, port: u16, wait: Duration) -> bool {
    let (Some(f), Some(connections)) = (self.remote_folder(), self.deps.remote.clone()) else { return false };
    // 0.0.0.0, which a dev server prints, is reached on the host's loopback
    let host = if host == "0.0.0.0" { "127.0.0.1" } else { host };
    let check = async {
      let client = connections.ensure(f.alias.clone(), CONNECT_WAIT).await.ok()?;
      let mut call = client.request("tcp".into(), json!({ "host": host, "port": port }));
      // Connected: the call is dropped, which closes the connection there
      Some(matches!(call.next_event().await, Some(Event::Chunk { stream, .. }) if stream == "open"))
    };
    tokio::time::timeout(wait, check).await.ok().flatten().unwrap_or(false)
  }

  /// Where the agent process starts and reads files of its own (model facts, a warm process): the session folder, or
  /// for a folder on an SSH host this machine's home; Claude Code and Antigravity there get a stand-in folder
  pub(crate) fn process_cwd(&self) -> String {
    if let Some(stand) = self.remote_stand() {
      self.make_remote_stand(&stand);
      return stand.local.to_string_lossy().into_owned();
    }
    crate::workspace::process_folder(self.cwd.clone())
  }

  /// Where the files a prompt attaches by their path are read (`attachments::FileReader`); `drafts` that read none need
  /// no connection
  pub(crate) async fn file_reader(&self, drafts: Option<&[acpira_shared::transcript::Draft]>) -> crate::acp::session::attachments::FileReader {
    use crate::acp::session::attachments::{FileReader, reads_files};
    if self.remote_folder().is_none() {
      return FileReader::Local;
    }
    if drafts.is_some_and(|d| !reads_files(d)) {
      return FileReader::Host(None);
    }
    FileReader::Host(crate::workspace::Workspace::open(&self.cwd, self.deps.remote.as_deref()).await.ok())
  }

  /// Refuse an agent that cannot work in the session's folder: under local run only an agent with a `LocalRun` gets its
  /// tools to the host (the built-in agent's, a stand-in CLI's project tools in `stand.rs`, Codex's own in
  /// `remote_exec_env`)
  pub(crate) fn check_remote_agent(&self, name: &str) -> anyhow::Result<()> {
    match self.remote_folder() {
      Some(f) if self.local_run().is_none() => {
        anyhow::bail!(crate::i18n::tp("host.remoteBuiltinOnly", &[("agent", name), ("host", &f.alias)]))
      }
      _ => Ok(()),
    }
  }

  /// A session request (`session/new`, load, resume) for the session's folder: a folder on an SSH host goes as the
  /// host's own path, with the host named in `_meta` (`acpira_agent::remote`) together with the folder's prompt files
  /// as the host reads them (AGENTS.md, prompt overrides, skills). A host that cannot be asked leaves them out: the
  /// session then has none, and its tool calls wait for the connection as usual
  pub(crate) async fn with_remote(&self, mut req: Value) -> Value {
    let Some(f) = self.remote_folder() else { return req };
    req["cwd"] = json!(f.path);
    if !req.get("_meta").is_some_and(Value::is_object) {
      req["_meta"] = json!({});
    }
    let mut meta = json!({ "alias": f.alias });
    match self.host_places(&f).await {
      Ok(places) => meta["places"] = places,
      Err(e) => self.log(&format!("remote: the prompt files on {} could not be read: {e:#}", f.alias)),
    }
    req["_meta"][META] = meta;
    req
  }

  /// The project's MCP servers for a folder on an SSH host: its `.mcp.json` (and legacy `.agents/mcp.json`) as the host
  /// has them. A stdio server runs there, through an `acpira mcp-host` shim the agent starts here; an http one is sent
  /// as declared unless it names a loopback address, which would be this machine's. Returns the entries, the names the
  /// project declares (they shadow the user's servers, a disabled one too) and what was left out
  pub(crate) async fn host_mcp_servers(self: &Arc<Self>, root: &str, caps: Option<acpira_shared::inventory::McpCaps>) -> (Vec<Value>, Vec<String>, Vec<String>) {
    use crate::shared_config::mcp;
    use acpira_shared::inventory::McpTransport;
    let (Some(f), Some(connections)) = (self.remote_folder(), self.deps.remote.clone()) else { return (vec![], vec![], vec![]) };
    let Some(client) = connections.client(&f.alias) else { return (vec![], vec![], vec![]) };
    let read = |rel: &'static str| {
      let (client, path) = (client.clone(), format!("{}/{rel}", root.trim_end_matches('/')));
      async move { client.call("read".into(), json!({ "path": path })).await.ok().map(|r| String::from_utf8_lossy(&r.data).into_owned()) }
    };
    let (current, legacy) = tokio::join!(read(".mcp.json"), read(".agents/mcp.json"));
    let servers = mcp::project_servers(
      current.map(|t| mcp::servers_in(&t)).unwrap_or_default(),
      legacy.map(|t| mcp::servers_in(&t)).unwrap_or_default(),
    );
    let names: Vec<String> = servers.iter().map(|s| s.name.clone()).collect();
    let (mut out, mut skipped) = (vec![], vec![]);
    let mut registered = std::collections::HashMap::new();
    for s in servers.into_iter().filter(|s| s.enabled) {
      if !mcp::supports(&self.agent, s.transport, caps) {
        skipped.push(format!("{} (transport not advertised)", s.name));
        continue;
      }
      let str_of = |k: &str| s.spec.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).map(mcp::expand_vars);
      if s.transport != McpTransport::Stdio {
        let url = str_of("url").or_else(|| str_of("serverUrl")).or_else(|| str_of("httpUrl")).unwrap_or_default();
        if crate::relay_wire::loopback_target(&url).is_some() {
          skipped.push(format!("{} (on the host's loopback)", s.name));
        } else if let Ok(v) = mcp::to_acp(&s, None).await {
          out.push(v);
        }
        continue;
      }
      let Some(command) = str_of("command") else {
        skipped.push(format!("{} (no command)", s.name));
        continue;
      };
      let Some(entry) = self.deps.host_mcp.as_ref().and_then(|h| h.host_stdio_entry(self, &s.name)) else {
        skipped.push(format!("{} (no relay to reach the host through)", s.name));
        continue;
      };
      let args = s.spec.get("args").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(mcp::expand_vars).collect()).unwrap_or_default();
      let env = s.spec.get("env").and_then(Value::as_object).map(|m| {
        m.iter().map(|(k, v)| (k.clone(), json!(mcp::expand_vars(v.as_str().unwrap_or(&v.to_string()))))).collect()
      });
      registered.insert(s.name.clone(), HostStdio { command, args, env: env.unwrap_or_default(), cwd: root.to_owned() });
      out.push(entry);
    }
    *self.host_stdio.lock() = registered;
    (out, names, skipped)
  }

  /// Start a registered project MCP server on the host (`HubOp::HostStdio`): the call carries its stdin and output
  pub(crate) async fn open_host_stdio(&self, name: &str) -> Result<Box<dyn RemoteStream>, String> {
    let spec = self.host_stdio.lock().get(name).cloned().ok_or_else(|| format!("no MCP server named {name} on the host for this session"))?;
    let f = self.remote_folder().ok_or("the session's folder is not on an SSH host")?;
    let connections = self.deps.remote.clone().ok_or("this engine has no SSH connections")?;
    let client = connections.ensure(f.alias.clone(), CONNECT_WAIT).await.map_err(|e| format!("{} cannot be reached: {e:#}", f.alias))?;
    let argv: Vec<String> = std::iter::once(spec.command).chain(spec.args).collect();
    Ok(client.request("exec".into(), json!({ "argv": argv, "cwd": spec.cwd, "env": spec.env, "stdin": true })))
  }

  /// Codex in a folder on an SSH host: the variable that makes the host's exec-server the only place its tools run
  /// (`remote::codex_exec`), for the codex build the adapter at `binary` runs. The build is put on the host first when
  /// it is missing, which the session's start waits for. None for any other session
  pub(crate) async fn remote_exec_env(&self, def: &crate::acp::agents::registry::AgentDef, binary: &str) -> anyhow::Result<Option<acpira_shared::transcript::StrMap>> {
    let Some((env, tunnel)) = self.open_exec(&self.agent, def, binary).await? else { return Ok(None) };
    // The CLI before this one is gone: its tunnel and server go here
    *self.exec_tunnel.lock() = Some(tunnel);
    Ok(Some(env))
  }

  /// `remote_exec_env` for a process of `agent` (the session's own, or a summoned child's): the variable, and the
  /// tunnel its holder keeps for as long as that process runs
  pub(crate) async fn open_exec(
    &self,
    agent: &str,
    def: &crate::acp::agents::registry::AgentDef,
    binary: &str,
  ) -> anyhow::Result<Option<(acpira_shared::transcript::StrMap, Box<dyn crate::remote_seam::ExecTunnelPort>)>> {
    let Some(f) = self.remote_folder().filter(|_| self.local_run_of(agent) == Some(crate::acp::local_run::LocalRun::Exec)) else { return Ok(None) };
    let connections = self.deps.remote.clone().ok_or_else(|| anyhow::anyhow!("this engine has no SSH connections"))?;
    let opened = connections.open_codex_exec(f.alias.clone(), f.path.clone(), binary.to_owned(), def.clone()).await?;
    self.log(&format!("remote: {} {} runs its tools on {} through {}", def.name, opened.version, f.alias, opened.redacted_url));
    let mut env = opened.extra_env;
    env.insert(opened.env_key.to_owned(), opened.url);
    Ok(Some((env, opened.tunnel)))
  }

  /// The user's stop ends what Codex still runs on the host, which its own cancel leaves running
  /// (`ExecTunnel::stop_commands`)
  pub(crate) fn stop_exec_commands(&self) {
    if let Some(t) = self.exec_tunnel.lock().as_ref() {
      t.stop_commands();
    }
  }

  async fn host_places(&self, f: &RemoteFolder) -> anyhow::Result<Value> {
    let connections = self.deps.remote.clone().ok_or_else(|| anyhow::anyhow!("this engine has no SSH connections"))?;
    let client = connections.ensure(f.alias.clone(), PLACES_WAIT).await?;
    Ok(client.call("places".into(), json!({ "cwd": f.path })).await.map_err(anyhow::Error::msg)?.value)
  }

  /// Stop the background jobs the agent's sessions (`sids`: the session's own and its summoned children's) left on the
  /// host, as a local agent's jobs end with its process. A host not connected now has no helper holding them
  pub(crate) async fn close_host_jobs(&self, sids: Vec<String>) {
    let (Some(f), Some(connections)) = (self.remote_folder(), self.deps.remote.as_ref()) else { return };
    let Some(client) = connections.client(&f.alias) else { return };
    for sid in sids {
      let call = client.call("tool".into(), json!({ "phase": "close", "sessionId": sid }));
      let failed = match tokio::time::timeout(super::lifecycle::CLOSE_GRACE, call).await {
        Ok(Ok(_)) => continue,
        Ok(Err(e)) => e,
        Err(_) => "timed out".to_owned(),
      };
      self.log(&format!("remote: the jobs of {sid} on {} could not be stopped: {failed}", f.alias));
    }
  }

  /// The handoff pack of the session folder's changes (`handoff::build_cancellable`), on its SSH host for a folder there
  pub(crate) async fn handoff_build(
    &self,
    scope: Option<&crate::handoff::Scope>,
    recipe: &crate::handoff::Recipe,
    cancel: &crate::acp::transport::cancel::Cancel,
  ) -> anyhow::Result<Option<crate::handoff::Pack>> {
    let Some(f) = self.remote_folder() else {
      return crate::handoff::build_cancellable(std::path::Path::new(&self.cwd), None, scope, recipe, cancel).await;
    };
    let v = self.host_handoff(&f, json!({ "scope": scope, "recipe": recipe })).await?;
    Ok(serde_json::from_value(v.get("pack").cloned().unwrap_or(Value::Null))?)
  }

  /// The stats of the files a pack covers now (`handoff::file_stats_cancellable`), on the folder's SSH host for one there
  pub(crate) async fn handoff_stats(
    &self,
    base: &str,
    scope: Option<&crate::handoff::Scope>,
    cancel: &crate::acp::transport::cancel::Cancel,
  ) -> anyhow::Result<Option<Vec<crate::handoff::PackFile>>> {
    let Some(f) = self.remote_folder() else {
      return crate::handoff::file_stats_cancellable(std::path::Path::new(&self.cwd), Some(base), scope, cancel).await;
    };
    let v = self.host_handoff(&f, json!({ "stats": true, "base": base, "scope": scope })).await?;
    Ok(serde_json::from_value(v.get("files").cloned().unwrap_or(Value::Null))?)
  }

  async fn host_handoff(&self, f: &RemoteFolder, mut a: Value) -> anyhow::Result<Value> {
    let connections = self.deps.remote.clone().ok_or_else(|| anyhow::anyhow!("this engine has no SSH connections"))?;
    let client = connections.ensure(f.alias.clone(), CONNECT_WAIT).await?;
    a["cwd"] = json!(f.path);
    Ok(client.call("handoff".into(), a).await.map_err(anyhow::Error::msg)?.value)
  }

  /// `workspace_hooks`' check of a project on the session's host (`hooks::describe`, run there)
  pub(crate) async fn describe_host_hooks(&self, cwd: &str) -> Result<String, String> {
    let f = self.remote_folder().ok_or("this session's folder is not on an SSH host")?;
    let connections = self.deps.remote.clone().ok_or("this engine has no SSH connections")?;
    let client = connections.ensure(f.alias.clone(), CONNECT_WAIT).await.map_err(|e| format!("{} cannot be reached: {e:#}", f.alias))?;
    let r = client.call("hooksDescribe".into(), json!({ "cwd": cwd })).await.map_err(|e| format!("{} could not check it: {e}", f.alias))?;
    Ok(r.value.get("text").and_then(Value::as_str).unwrap_or("").to_owned())
  }

  /// `show_image` / `show_video` / `show_widget` on the session's host: each file checked there as `host_mcp` checks a
  /// local one, then copied into the session's blobs before the call answers, since an agent often deletes a temporary
  /// file right after showing it. A copy that does not come in time is no error: that row keeps the host path alone and
  /// the page reads the file from the host when it shows it. Err: what is wrong, for the model
  pub(crate) async fn fetch_shown(&self, paths: &[String], widget: bool, video: bool) -> Result<(), String> {
    use acpira_shared::attachments::image_mime_of;
    let f = self.remote_folder().ok_or("this session's folder is not on an SSH host")?;
    let connections = self.deps.remote.clone().ok_or("this engine has no SSH connections")?;
    let client = connections.ensure(f.alias.clone(), CONNECT_WAIT).await.map_err(|e| format!("{} cannot be reached: {e:#}", f.alias))?;
    let limit = if widget { crate::limits::MAX_WIDGET_BYTES } else if video { crate::limits::MAX_OUT_VIDEO_BYTES } else { crate::limits::MAX_OUT_IMAGE_BYTES };
    let mut problems = vec![];
    for path in paths {
      let kind_ok = if widget { acpira_shared::host_tools::widget_mime_of(path).is_some() } else if video { acpira_shared::host_tools::video_mime_of(path).is_some() } else { image_mime_of(path).is_some() };
      let problem = if !path.starts_with('/') {
        Some(format!("{path}: not an absolute path"))
      } else if !kind_ok {
        Some(format!("{path}: {}", if widget { "not an .html file" } else if video { "not an MP4 or WebM file" } else { "not a PNG, JPEG, GIF or WebP file" }))
      } else {
        match client.call("stat".into(), json!({ "path": path })).await {
          Err(e) => Some(format!("{path}: {e}")),
          Ok(st) if st.value.get("kind").and_then(Value::as_str) != Some("file") => Some(format!("{path}: not a file")),
          Ok(st) if st.value.get("size").and_then(Value::as_u64).unwrap_or(0) > limit => Some(format!("{path}: larger than {} KB", limit / 1024)),
          Ok(_) => None,
        }
      };
      problems.extend(problem);
    }
    if !problems.is_empty() {
      return Err(problems.join("\n"));
    }
    // A file shown again is another file: without a new copy its row reads the host, never the copy of an earlier call
    self.shown_copies.lock().retain(|path, _| !paths.contains(path));
    // One wait for the whole call, which the model's tool call sits behind
    let _ = tokio::time::timeout(SHOWN_COPY_WAIT, async {
      for path in paths {
        let Ok(r) = client.call("read".into(), json!({ "path": path })).await else { continue };
        let ext = std::path::Path::new(path).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
        match self.deps.blobs.save_blob(&self.id, &ext, &r.data).await {
          Ok((blob, _)) => drop(self.shown_copies.lock().insert(path.clone(), blob)),
          Err(e) => self.log(&format!("shown file {path}: {e}")),
        }
      }
    })
    .await;
    Ok(())
  }

  /// `beforeEdit` for a write about to run on the host that no permission request showed the gate (full access, an
  /// always-allow): every write the agent makes there is asked, not only audited at the end of the turn. Some: the
  /// answer that refuses the call, with the hook's reason for the model
  async fn remote_write_gate(&self, req: &Value) -> Option<Value> {
    if req.get("phase").and_then(Value::as_str) != Some("run") {
      return None;
    }
    let files: Vec<String> = req.pointer("/action/write/files")?.as_array()?.iter().filter_map(|f| f.get("path")?.as_str().map(str::to_owned)).collect();
    let id = req.get("callId").and_then(Value::as_str)?.to_owned();
    if files.is_empty() || self.core.lock().hooks.asked.contains(&id) {
      return None;
    }
    let input = json!({ "file_path": files.first(), "files": files });
    let reason = self.hooks_check_edit(&id, ToolKind::Edit, files, Some(input)).await?;
    let text = format!("Blocked by the workspace's beforeEdit hook: {reason}. The file was not changed; do not retry the change as it is.");
    Some(json!({ "output": { "model": text, "isError": true, "content": [{ "type": "content", "content": { "type": "text", "text": text } }] } }))
  }

  /// Carry out one `_acpira/remoteTool` request on the session's host; `notify` reaches the agent process that asked
  /// (the session's own, or a relayed child's)
  pub(crate) async fn on_remote_tool(self: &Arc<Self>, req: Value, cancel: Cancel, notify: Notify) -> Result<Value, RpcError> {
    let folder = self.remote_folder().ok_or_else(|| RpcError::new(-32602, "this session's folder is not on an SSH host"))?;
    let connections = self.deps.remote.clone().ok_or_else(|| RpcError::new(-32603, "this engine has no SSH connections"))?;
    let client = tokio::select! {
      c = connections.ensure(folder.alias.clone(), CONNECT_WAIT) => c.map_err(|e| RpcError::new(-32603, format!("{e:#}")))?,
      () = cancel.cancelled() => return Err(RpcError::cancelled()),
    };
    if let Some(blocked) = self.remote_write_gate(&req).await {
      return Ok(blocked);
    }
    let mut a = req.clone();
    // Writing a key into an array or scalar would panic: the agent's params must be an object
    if !a.is_object() && !a.is_null() {
      return Err(RpcError::new(-32602, "remoteTool params must be an object"));
    }
    // The host's folder is the session's, whatever the agent sent
    a["cwd"] = json!(folder.path);
    a["chunkResult"] = json!(true);
    let (sid, call_id) = (req.get("sessionId").cloned().unwrap_or(Value::Null), req.get("callId").cloned().unwrap_or(Value::Null));
    let mut call = client.request("tool".into(), a);
    let mut progress: Vec<u8> = vec![];
    let mut spills: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    const MAX_CHUNKED_RESULT: usize = 32 * 1024 * 1024;
    let mut chunked_result: Vec<u8> = vec![];
    let mut chunked_overflow = false;
    loop {
      let ev = tokio::select! {
        ev = call.next_event() => ev,
        // Dropping the call cancels it on the host
        () = cancel.cancelled() => return Err(RpcError::cancelled()),
      };
      match ev {
        Some(Event::Chunk { stream, bytes }) if stream == "progress" => {
          progress.extend_from_slice(&bytes);
          while let Some(end) = progress.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = progress.drain(..=end).collect();
            if let Ok(update) = serde_json::from_slice::<Value>(&line) {
              notify(PROGRESS, json!({ "sessionId": sid, "toolCallId": call_id, "update": update }));
            }
          }
        }
        Some(Event::Chunk { stream, bytes }) if stream == "result" => {
          if chunked_result.len().saturating_add(bytes.len()) <= MAX_CHUNKED_RESULT {
            chunked_result.extend_from_slice(&bytes);
          } else {
            chunked_overflow = true;
          }
        }
        Some(Event::Chunk { stream, bytes }) => {
          if let Some(name) = stream.strip_prefix("spill:") {
            spills.entry(name.to_owned()).or_default().extend_from_slice(&bytes);
          }
        }
        Some(Event::Done(Ok(mut value))) => {
          if value.get("chunked").and_then(Value::as_bool) == Some(true) {
            if chunked_overflow {
              return Err(RpcError::new(-32603, format!("the host's tool result exceeded {} MiB", MAX_CHUNKED_RESULT >> 20)));
            }
            value = serde_json::from_slice(&chunked_result)
              .map_err(|e| RpcError::new(-32603, format!("the host's chunked tool result could not be decoded: {e}")))?;
          }
          // Only an object (or nothing) can take the key; the host's answer is not trusted to be one
          if !spills.is_empty() && (value.is_object() || value.is_null()) {
            value["spills"] = spills.iter().map(|(name, b)| json!({ "name": name, "text": String::from_utf8_lossy(b) })).collect();
          }
          return Ok(value);
        }
        Some(Event::Done(Err(e))) => return Err(RpcError::new(-32603, e.to_string())),
        None => return Err(RpcError::new(-32603, "the connection to the host ended before the answer; the outcome is unknown")),
      }
    }
  }
}
