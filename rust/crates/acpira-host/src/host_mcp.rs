//! `acpira mcp`: the MCP server Acpira hands every agent in `session/new` / `load` / `resume` (`mcpServers`).
//! It offers `show_image`, that lets the model put a local image in front of the user: the call's arguments
//! name the files, and the host reads them into the session's blob store when the tool call completes
//! (`normalize/content.rs` `attach_shown_images`). The server itself only validates the paths and answers a receipt, so no
//! pixels travel back through the model's context. `show_widget` does the same for one self-contained HTML file, which
//! the webview runs as an interactive widget in a sandboxed frame (`attach_shown_widget`, `webview/chat/AgentWidget.tsx`).
//!
//! `workspace_hooks` explains `.agents/hooks.json` (`hooks/`, the gates Acpira runs for every agent) and checks a
//! project's copy, so whichever model the user asks to add a gate writes one Acpira can read.
//!
//! With the relay env on its entry (`relay/`), it also offers `ask_agent`: summon one of the user's cross-harness
//! personas. That call is forwarded to the sidecar over its loopback hub and answers with the child's reply. Over the
//! same hub, `open_browser` shows an http(s) page in the user's editor, offered only while the serving shell can, and
//! `search_sessions` / `read_session` read other Acpira sessions in bounded pieces (`session_library.rs`).
//!
//! Wire: newline-delimited JSON-RPC 2.0 over stdio (MCP stdio transport). stdout carries protocol messages only.

use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::Arc;

use serde_json::{Map, Value, json};

// The names live in acpira-shared, where the built-in agent's permission rules list them one by one
pub use acpira_shared::host_tools::{
  ASK_AGENT as ASK_TOOL, ASK_CALLER as CALLER_TOOL, OPEN_BROWSER as BROWSER_TOOL, READ_SESSION as READ_SESSION_TOOL, SEARCH_SESSIONS as SEARCH_SESSIONS_TOOL,
  SERVER as SERVER_NAME, SHOW_IMAGE as TOOL_NAME, SHOW_VIDEO as VIDEO_TOOL, SHOW_WIDGET as WIDGET_TOOL, WORKSPACE_HOOKS as HOOKS_TOOL,
};

mod relay_client;
mod tools;

use acpira_agent::prompt::{BASE, Library};

use self::relay_client::{Relay, listing_print};
use self::tools::{
  ask_tool_def, browser_tool_def, call_show_image, call_show_video, call_show_widget, call_workspace_hooks, caller_tool_def, computer_tool_defs, hooks_tool_def, plugin_activate_def,
  plugin_guide_def, session_tool_defs, tool_def, tool_error, video_tool_def, widget_tool_def,
};
#[cfg(test)]
use crate::relay_wire::HostFeatures;
pub use crate::relay_wire::instructions;
pub use acpira_shared::host_tools::{has_server, is_host_entry, push_entry, video_mime_of, widget_mime_of, without_server};

/// Answered when the client does not name a protocol version
const PROTOCOL_VERSION: &str = "2025-06-18";

pub use acpira_shared::host_tools::{PLUGIN_ACTIVATE, PLUGIN_GUIDE};

/// The host's server for session requests, shared by every session of one manager. An agent whose session/new failed
/// with it (and worked without) is remembered, and its later requests leave the server out
#[derive(Clone)]
pub struct HostMcp {
  entry: Value,
  refused: Arc<parking_lot::Mutex<HashSet<String>>>,
  /// The relay listener (`relay/hub.rs`): with it, entries carry the env that leads `ask_agent` back to the session
  pub hub: Option<Arc<crate::relay::hub::RelayHub>>,
}

impl HostMcp {
  pub fn new(exe: &str) -> Self {
    HostMcp { entry: server_entry(exe), refused: Default::default(), hub: None }
  }

  pub fn with_hub(mut self, hub: Arc<crate::relay::hub::RelayHub>) -> Self {
    self.hub = Some(hub);
    self
  }

  /// The `mcpServers` entry for this agent's requests, unless it refused the server before
  pub fn entry_for(&self, agent: &str) -> Option<Value> {
    (!self.refused.lock().contains(agent)).then(|| self.entry.clone())
  }

  /// The entry for one session's requests: with a hub, its env carries a grant for that session (and the summoned
  /// thread whose CLI this is, one level deeper), so `ask_agent` calls reach that session and no other
  pub fn entry_for_session(&self, agent: &str, session: &std::sync::Arc<crate::acp::session::AcpSession>, thread: Option<&str>, depth: u32) -> Option<Value> {
    let mut entry = self.entry_for(agent)?;
    if let Some(hub) = &self.hub {
      entry["env"] = hub.env(session, thread, depth);
      if session.deps.registry.protocol_id(agent) == "antigravity" && hub.antigravity_eager(session, thread, depth) {
        acpira_shared::host_tools::load_eagerly(&mut entry);
      }
    }
    Some(entry)
  }

  /// The entry for a project stdio MCP server on the SSH host of the session's folder: a local `acpira mcp-host` shim
  /// whose grant names the session and whose bytes go to the server there (`run_host_stdio`); None without a hub
  pub fn host_stdio_entry(&self, session: &std::sync::Arc<crate::acp::session::AcpSession>, name: &str) -> Option<Value> {
    let hub = self.hub.as_ref()?;
    let mut env = hub.env(session, None, 0);
    env.as_array_mut()?.push(json!({ "name": crate::relay::ENV_HOST_SERVER, "value": name }));
    Some(json!({ "name": name, "command": self.entry["command"], "args": ["mcp-host"], "env": env }))
  }

  pub fn refuse(&self, agent: &str) {
    self.refused.lock().insert(agent.to_owned());
  }

  /// The agent failed to start the server once and gets no entry any more
  pub fn refused(&self, agent: &str) -> bool {
    self.refused.lock().contains(agent)
  }
}

impl crate::acp::session::ext::SessionHostMcp for HostMcp {
  fn entry_for(&self, agent: &str) -> Option<Value> {
    HostMcp::entry_for(self, agent)
  }

  fn entry_for_session(&self, agent: &str, session: &Arc<crate::acp::session::AcpSession>, thread: Option<&str>, depth: u32) -> Option<Value> {
    HostMcp::entry_for_session(self, agent, session, thread, depth)
  }

  fn host_stdio_entry(&self, session: &Arc<crate::acp::session::AcpSession>, name: &str) -> Option<Value> {
    HostMcp::host_stdio_entry(self, session, name)
  }

  fn refuse(&self, agent: &str) {
    HostMcp::refuse(self, agent)
  }

  fn refused(&self, agent: &str) -> bool {
    HostMcp::refused(self, agent)
  }

  fn plugin_cards(&self) -> Option<Arc<dyn crate::acp::session::ext::PluginCardPort>> {
    self.hub.as_ref().and_then(|h| h.plugin_host()).map(|p| p as Arc<dyn crate::acp::session::ext::PluginCardPort>)
  }
}

/// The `mcpServers` entry for a session request (ACP stdio server: no `type` field, env as name/value pairs)
pub fn server_entry(exe: &str) -> Value {
  json!({ "name": SERVER_NAME, "command": exe, "args": ["mcp"], "env": [] })
}

/// `acpira mcp-host`: stand in for a project MCP server on the SSH host of the session's folder. The agent starts this
/// like any stdio server; the hub starts the real one there (`HubOp::HostStdio`), and this process copies stdin to it
/// and its output back. Its exit code is the server's
pub fn run_host_stdio() -> i32 {
  use crate::relay::hub::Frame;
  use crate::relay::wire::{HubOp, HubReply, HubRequest};
  use std::io::{BufRead, Read, Write};
  let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
  let (Some(addr), Some(token), Some(name)) = (var(crate::relay::ENV_ADDR), var(crate::relay::ENV_TOKEN), var(crate::relay::ENV_HOST_SERVER)) else {
    eprintln!("acpira mcp-host: started without the relay's environment");
    return 2;
  };
  let sock = match std::net::TcpStream::connect(&addr) {
    Ok(s) => s,
    Err(e) => {
      eprintln!("acpira mcp-host: the relay cannot be reached: {e}");
      return 1;
    }
  };
  let mut line = serde_json::to_string(&HubRequest { token, proto: None, op: HubOp::HostStdio { name: name.clone() } }).unwrap_or_default();
  line.push('\n');
  let Ok(mut up) = sock.try_clone() else { return 1 };
  if up.write_all(line.as_bytes()).is_err() {
    return 1;
  }
  let mut down = std::io::BufReader::new(sock);
  let mut first = String::new();
  if down.read_line(&mut first).is_err() {
    return 1;
  }
  match serde_json::from_str::<HubReply>(first.trim()) {
    Ok(HubReply::Done(_)) => {}
    Ok(HubReply::Error(e)) => {
      eprintln!("acpira mcp-host: {name} did not start on the host: {e}");
      return 1;
    }
    _ => {
      eprintln!("acpira mcp-host: the relay answered something else");
      return 1;
    }
  }
  std::thread::spawn(move || {
    let mut stdin = std::io::stdin().lock();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
      match stdin.read(&mut buf) {
        Ok(0) | Err(_) => break,
        Ok(n) => {
          if up.write_all(&buf[..n]).is_err() {
            return;
          }
        }
      }
    }
    let _ = up.shutdown(std::net::Shutdown::Write);
  });
  let (mut stdout, mut stderr) = (std::io::stdout(), std::io::stderr());
  let mut head = [0u8; 5];
  loop {
    if down.read_exact(&mut head).is_err() {
      return 1;
    }
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut body = vec![0u8; len];
    if down.read_exact(&mut body).is_err() {
      return 1;
    }
    match head[0] {
      t if t == Frame::Out as u8 => {
        if stdout.write_all(&body).and_then(|_| stdout.flush()).is_err() {
          return 1;
        }
      }
      t if t == Frame::Err as u8 => {
        let _ = stderr.write_all(&body);
      }
      _ => {
        let end = String::from_utf8_lossy(&body);
        return match end.parse::<i32>() {
          Ok(code) => code,
          Err(_) => {
            eprintln!("acpira mcp-host: {name} on the host: {end}");
            1
          }
        };
      }
    }
  }
}

/// Lifecycle of one remote project tool call keyed by its JSON-RPC id
enum RemoteSlot {
  /// Registered on the stdin loop before its hub socket is attached
  Starting,
  /// Hub socket attached; a cancel shuts it down to abort the run on the host
  Running(std::net::TcpStream),
  /// Cancelled while starting or running; any late result is dropped
  Cancelled,
}

/// Serve MCP on stdin / stdout until stdin closes. Relayed tool calls run on worker threads so hooks and slow tools
/// never stall later calls or `notifications/cancelled`; stdout is shared through a lock
struct Out {
  stdout: parking_lot::Mutex<Box<dyn Write + Send>>,
  /// By the call's JSON-RPC id: the tool and its arguments
  after: parking_lot::Mutex<std::collections::HashMap<String, (String, Value)>>,
  relay: Option<Relay>,
  /// Project tool calls in flight on an SSH host, by JSON-RPC id
  running: parking_lot::Mutex<std::collections::HashMap<String, RemoteSlot>>,
}

impl Out {
  /// A call's response, as the `tool.after` hooks left it when one asked to see it
  fn reviewed(&self, v: &Value) -> Option<Value> {
    let id = v.get("id").filter(|_| v.get("result").is_some())?.to_string();
    let (name, arguments) = self.after.lock().remove(&id)?;
    let relay = self.relay.as_ref()?;
    let answer = relay.tool_hook("after", &name, &arguments, v.get("result"));
    let result = answer.get("result").filter(|r| r.is_object())?;
    let mut next = v.clone();
    next["result"] = result.clone();
    Some(next)
  }

  fn write(&self, v: &Value) -> bool {
    let reviewed = self.reviewed(v);
    let v = reviewed.as_ref().unwrap_or(v);
    let mut o = self.stdout.lock();
    writeln!(o, "{v}").and_then(|_| o.flush()).is_ok()
  }

  fn is_cancelled(&self, key: &str) -> bool {
    matches!(self.running.lock().get(key), Some(RemoteSlot::Cancelled))
  }

  /// Finalize a call reply; cancelled remote calls drop their result as MCP expects
  fn finish_call(&self, key: &str, is_remote: bool, reply: Value) {
    if is_remote && matches!(self.running.lock().remove(key), Some(RemoteSlot::Cancelled)) {
      self.after.lock().remove(key);
      return;
    }
    self.write(&reply);
  }
}

/// Run `tool.before` hooks on a worker thread, updating `params.arguments` and marking `tool.after` when requested
fn apply_before_hook(relay: &Relay, out: &Out, key: &str, name: &str, params: &mut Value) -> Result<(), Value> {
  let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
  let hook = relay.tool_hook("before", name, &arguments, None);
  if let Some(reason) = hook.get("block").and_then(Value::as_str) {
    return Err(tool_error(reason.to_owned()));
  }
  let arguments = match hook.get("arguments").filter(|a| a.is_object() && **a != arguments) {
    Some(next) => {
      if let Some(obj) = params.as_object_mut() {
        obj.insert("arguments".into(), next.clone());
      }
      next.clone()
    }
    None => arguments,
  };
  if hook.get("after") == Some(&Value::Bool(true)) {
    out.after.lock().insert(key.to_owned(), (name.to_owned(), arguments));
  }
  Ok(())
}

/// Dispatch one relayed `tools/call` on its own worker thread, keeping `before -> tool -> after` order
fn run_relayed_call(relay: Relay, out: Arc<Out>, mut msg: Value, id: Value, name: String, is_remote: bool, version: String) {
  let key = id.to_string();
  let mut params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
  if is_remote && out.is_cancelled(&key) {
    out.running.lock().remove(&key);
    out.after.lock().remove(&key);
    return;
  }
  if let Err(blocked) = apply_before_hook(&relay, &out, &key, &name, &mut params) {
    out.finish_call(&key, is_remote, json!({ "jsonrpc": "2.0", "id": id, "result": blocked }));
    return;
  }
  if is_remote && out.is_cancelled(&key) {
    out.running.lock().remove(&key);
    out.after.lock().remove(&key);
    return;
  }
  // A tool of a group switched off since the client listed: refused, as the list no longer has it
  if let Some(group) = acpira_shared::host_tools::group_of(&name)
    && relay.plugins().is_some_and(|(_, off)| off.iter().any(|o| o == group))
  {
    let result = tool_error(format!("`{name}` was switched off on Acpira's plugin page."));
    out.finish_call(&key, is_remote, json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    return;
  }
  if is_remote {
    let result = relay.remote_tool(&params, |sock| {
      let mut map = out.running.lock();
      match map.get_mut(&key) {
        Some(RemoteSlot::Cancelled) => {
          drop(map);
          let _ = sock.shutdown(std::net::Shutdown::Both);
        }
        Some(slot @ RemoteSlot::Starting) => {
          if let Ok(cloned) = sock.try_clone() {
            *slot = RemoteSlot::Running(cloned);
          }
        }
        _ => {}
      }
    });
    out.finish_call(&key, true, json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    return;
  }
  let result = if name == PLUGIN_GUIDE || name == PLUGIN_ACTIVATE || !acpira_shared::host_tools::is_engine_tool(&name) {
    let mut progress = |progress: Value| {
      out.write(&progress);
    };
    match name.as_str() {
      PLUGIN_GUIDE => relay.answer(crate::relay::wire::HubOp::PluginGuide),
      PLUGIN_ACTIVATE => relay.plugin_activate(&params, &mut progress),
      _ => relay.answer(crate::relay::wire::HubOp::PluginCall { name: name.clone(), arguments: params.get("arguments").cloned().unwrap_or_else(|| json!({})) }),
    }
  } else if matches!(name.as_str(), ASK_TOOL | CALLER_TOOL) {
    let mut progress = |progress: Value| {
      out.write(&progress);
    };
    if name == CALLER_TOOL { relay.ask_caller(&params, &mut progress) } else { relay.ask(&params, &mut progress) }
  } else if matches!(name.as_str(), SEARCH_SESSIONS_TOOL | READ_SESSION_TOOL) {
    relay.session_tool(&params)
  } else if matches!(name.as_str(), TOOL_NAME | VIDEO_TOOL | WIDGET_TOOL | HOOKS_TOOL) && relay.features().remote {
    relay.show_on_host(&params)
  } else if acpira_shared::host_tools::COMPUTER.contains(&name.as_str()) {
    relay.computer(&params)
  } else if name == BROWSER_TOOL {
    relay.open_browser(&params)
  } else {
    msg["params"] = params;
    if let Some(reply) = handle_line(&msg.to_string(), &version) {
      out.write(&reply);
    }
    return;
  };
  out.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

pub fn run(version: &str) -> i32 {
  run_io(std::io::stdin().lock(), std::io::stdout(), version, Relay::from_env())
}

fn run_io<R: BufRead, W: Write + Send + 'static>(input: R, output: W, version: &str, relay: Option<Relay>) -> i32 {
  let out = Arc::new(Out { stdout: parking_lot::Mutex::new(Box::new(output)), after: Default::default(), relay: relay.clone(), running: Default::default() });
  for line in input.lines() {
    let Ok(line) = line else { break };
    if line.trim().is_empty() {
      continue;
    }
    let mut initialize = false;
    let mut features = crate::relay::wire::HostFeatures::default();
    if let Some(relay) = &relay
      && let Ok(msg) = serde_json::from_str::<Value>(&line)
    {
      let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
      if method == "notifications/cancelled" {
        if let Some(key) = msg.pointer("/params/requestId").map(Value::to_string) {
          let sock = {
            let mut map = out.running.lock();
            match map.get_mut(&key) {
              Some(slot) => match std::mem::replace(slot, RemoteSlot::Cancelled) {
                RemoteSlot::Running(s) => Some(s),
                _ => None,
              },
              None => None,
            }
          };
          out.after.lock().remove(&key);
          if let Some(sock) = sock {
            let _ = sock.shutdown(std::net::Shutdown::Both);
          }
        }
        continue;
      }
      if method == "initialize" {
        relay.note_client(msg.get("params"));
        initialize = true;
        features = relay.features();
      }
      if method == "tools/list"
        && let Some(id) = msg.get("id").cloned()
      {
        let mut tools = vec![tool_def(), video_tool_def(), widget_tool_def(), hooks_tool_def()];
        let roster = relay.roster();
        let plugins = relay.plugins();
        let features = relay.features();
        relay.served(listing_print(roster.as_ref(), plugins.as_ref(), features.browser));
        if let Some((personas, groups)) = roster {
          if !personas.is_empty() {
            tools.push(ask_tool_def(&personas, &groups, !features.summoned));
          } else if features.summoned {
            tools.push(tools::board_only_def());
          }
        }
        if features.summoned {
          tools.push(caller_tool_def());
        }
        if features.browser {
          tools.push(browser_tool_def());
        }
        // Computer use: listed only while its group is on, which it is not until the user says so (the filter below)
        if features.computer {
          tools.extend(computer_tool_defs());
        }
        tools.extend(session_tool_defs());
        // A stand-in CLI's session in a folder on an SSH host (`acp::local_run`): the project tools that run there
        if let Some(alias) = &features.remote_tools {
          tools.extend(crate::acp::local_run::tools::tool_defs(alias));
        }
        // The tool groups the plugin page switched off leave every agent's list; the plugins' own tools join it
        let (plugin_tools, off) = plugins.unwrap_or_default();
        tools.retain(|t| t["name"].as_str().and_then(acpira_shared::host_tools::group_of).is_none_or(|g| !off.iter().any(|o| o == g)));
        tools.extend([plugin_guide_def(), plugin_activate_def()]);
        tools.extend(plugin_tools.into_iter().filter(|t| t["name"].as_str().is_some_and(|n| !acpira_shared::host_tools::is_engine_tool(n))));
        if !out.write(&json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } })) {
          break;
        }
        continue;
      }
      if method == "tools/call"
        && let Some(id) = msg.get("id").cloned().filter(|i| !i.is_null())
        && let Some(name) = msg.pointer("/params/name").and_then(Value::as_str).map(str::to_owned)
      {
        let is_remote = acpira_shared::host_tools::REMOTE.contains(&name.as_str());
        if is_remote {
          // Register before spawning so a cancel arriving before hub connect is never missed, and a connect error is never swallowed
          out.running.lock().insert(id.to_string(), RemoteSlot::Starting);
        }
        let (relay, out, version) = (relay.clone(), out.clone(), version.to_owned());
        std::thread::spawn(move || run_relayed_call(relay, out, msg, id, name, is_remote, version));
        continue;
      }
    }
    let Some(mut reply) = handle_line(&line, version) else { continue };
    if initialize && let Some(result) = reply.get_mut("result") {
      // The engine composes them from the session's prompts; one that sent none gets the built-in texts
      let text = features.instructions.clone().unwrap_or_else(|| instructions(&Library::builtin(), &features));
      result["instructions"] = json!(text);
      // ask_agent's agents follow the roster while the session runs (see `Relay::watch`)
      result["capabilities"]["tools"]["listChanged"] = json!(true);
    }
    if !out.write(&reply) {
      break;
    }
    if initialize && let Some(relay) = &relay {
      let out = out.clone();
      relay.watch(move |v| out.write(v));
    }
  }
  0
}

/// One incoming message → the reply to write, if any (notifications and responses get none)
pub fn handle_line(line: &str, version: &str) -> Option<Value> {
  let msg: Value = match serde_json::from_str(line) {
    Ok(v) => v,
    Err(e) => return Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } })),
  };
  let id = msg.get("id").cloned().filter(|i| !i.is_null())?;
  let method = msg.get("method").and_then(Value::as_str)?;
  let params = msg.get("params").cloned().unwrap_or(Value::Null);
  let result = match method {
    "initialize" => json!({
      "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION),
      "capabilities": { "tools": { "listChanged": false } },
      "serverInfo": { "name": SERVER_NAME, "title": "Acpira", "version": version },
      "instructions": Library::builtin().text("mcp/base", BASE),
    }),
    "ping" => json!({}),
    "tools/list" => json!({ "tools": [tool_def(), video_tool_def(), widget_tool_def(), hooks_tool_def()] }),
    "tools/call" => {
      let name = params.get("name").and_then(Value::as_str).unwrap_or("");
      let empty = Map::new();
      let args = params.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
      match name {
        TOOL_NAME => call_show_image(args),
        VIDEO_TOOL => call_show_video(args),
        WIDGET_TOOL => call_show_widget(args),
        HOOKS_TOOL => call_workspace_hooks(args),
        _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": format!("unknown tool: {name}") } })),
      }
    }
    _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("method not found: {method}") } })),
  };
  Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

#[cfg(test)]
mod tests {
  use super::relay_client::WatchState;
  use super::*;
  use crate::limits::MAX_WIDGET_BYTES;

  fn call(line: Value) -> Value {
    handle_line(&line.to_string(), "9.9.9").expect("reply")
  }

  #[test]
  fn initialize_echoes_the_protocol_version_and_lists_the_tool() {
    let init = call(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }));
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["version"], "9.9.9");
    assert!(handle_line(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(), "").is_none());
    let list = call(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    assert_eq!(list["result"]["tools"][0]["name"], "show_image");
    // The Markdown route is spelled out in the tool description, which every CLI hands the model (server instructions are optional)
    assert!(list["result"]["tools"][0]["description"].as_str().unwrap().contains("![caption](/abs/path.png)"));
    let unknown = call(json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }));
    assert_eq!(unknown["error"]["code"], -32601);
  }

  #[test]
  fn every_tool_served_is_on_the_engine_s_list() {
    // The built-in agent runs exactly these without a card; a tool missing here would ask, one listed but not served
    // would leave a name a plugin could not take
    let persona: acpira_shared::subagents::SubagentPersona =
      serde_json::from_value(json!({ "id": "son-1", "name": "Son", "agent": "codex", "mode": "work" })).unwrap();
    let mut tools = vec![tool_def(), video_tool_def(), widget_tool_def(), hooks_tool_def(), ask_tool_def(std::slice::from_ref(&persona), &[], true), caller_tool_def(), browser_tool_def(), plugin_guide_def(), plugin_activate_def()];
    tools.extend(session_tool_defs());
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    let mut all = acpira_shared::host_tools::ALL.to_vec();
    all.sort_unstable();
    assert_eq!(names, all);
  }

  #[test]
  fn the_computer_tools_are_one_group_off_by_default_and_not_free_of_a_card() {
    use acpira_shared::host_tools::{COMPUTER, COMPUTER_ACT, COMPUTER_GROUP, group_default, group_of, is_engine_tool};
    let tools = computer_tool_defs();
    assert_eq!(tools.iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), COMPUTER);
    for tool in &tools {
      let name = tool["name"].as_str().unwrap();
      // The engine's own, so never taken for a plugin's script tool; in the group the switch covers
      assert!(is_engine_tool(name) && group_of(name) == Some(COMPUTER_GROUP), "{name}");
      // Outside the list the built-in agent runs without a card: only the tools that read carry the hint that does
      assert!(!acpira_shared::host_tools::ALL.contains(&name), "{name}");
      assert_eq!(tool["annotations"]["readOnlyHint"], json!(name != COMPUTER_ACT), "{name}");
    }
    assert!(!group_default(COMPUTER_GROUP) && group_default("browser"));
  }

  #[test]
  fn show_image_accepts_an_existing_absolute_image_and_reports_what_is_wrong_otherwise() {
    let dir = std::env::temp_dir().join(format!("acpira-mcp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("shot.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    let ok = call(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "show_image", "arguments": { "path": png } } }));
    assert_eq!(ok["result"]["isError"], false);
    assert!(ok["result"]["content"][0]["text"].as_str().unwrap().contains("shot.png"));
    let bad = call(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "show_image",
      "arguments": { "paths": ["shot.png", dir.join("missing.png"), dir.join("notes.txt")] } } }));
    assert_eq!(bad["result"]["isError"], true);
    let text = bad["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("not an absolute path") && text.contains("missing.png") && text.contains("not a PNG"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn show_video_checks_paths_types_and_size_without_returning_the_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let mp4 = dir.path().join("clip.MP4");
    std::fs::write(&mp4, b"\0\0\0\x18ftypmp42").unwrap();
    let ask = |args: Value| call(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": VIDEO_TOOL, "arguments": args } }))["result"].clone();
    let ok = ask(json!({ "path": mp4 }));
    assert_eq!(ok["isError"], false);
    assert_eq!(ok["content"][0]["type"], "text");
    let big = dir.path().join("big.mp4");
    std::fs::File::create(&big).unwrap().set_len(crate::limits::MAX_OUT_VIDEO_BYTES + 1).unwrap();
    for (args, problem) in [
      (json!({}), "Pass `path`"),
      (json!({ "path": "clip.mp4" }), "not an absolute path"),
      (json!({ "path": dir.path().join("clip.gif") }), "not an MP4 or WebM"),
      (json!({ "path": dir.path().join("gone.mp4") }), "gone.mp4"),
      (json!({ "path": big }), "larger than 64 MiB"),
    ] {
      let bad = ask(args);
      assert_eq!(bad["isError"], true, "{bad}");
      assert!(bad["content"][0]["text"].as_str().unwrap().contains(problem), "{bad}");
    }
  }

  #[test]
  fn show_widget_takes_one_existing_html_file_and_teaches_the_sandbox() {
    let list = call(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
    let def = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == WIDGET_TOOL).unwrap();
    assert_eq!(def["name"], WIDGET_TOOL);
    assert_eq!(def["annotations"]["readOnlyHint"], true);
    // What the model must know lives in the description, which every CLI hands it: no network, Tailwind, the theme colours
    let text = def["description"].as_str().unwrap();
    assert!(text.contains("no network") && text.contains("Tailwind") && text.contains("bg-background"), "{text}");
    let init = call(json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {} }));
    assert!(init["result"]["instructions"].as_str().unwrap().contains("show_widget"));

    let dir = std::env::temp_dir().join(format!("acpira-mcp-widget-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let page = dir.join("Tuner.HTML");
    std::fs::write(&page, "<div class=\"p-4\">hi</div>").unwrap();
    let ok = call(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": WIDGET_TOOL, "arguments": { "path": page } } }));
    assert_eq!(ok["result"]["isError"], false);
    assert!(ok["result"]["content"][0]["text"].as_str().unwrap().contains("Tuner.HTML"));
    let big = dir.join("big.html");
    std::fs::write(&big, vec![b'x'; MAX_WIDGET_BYTES as usize + 1]).unwrap();
    for (path, problem) in [
      (json!("tuner.html"), "not an absolute path"),
      (json!(dir.join("notes.txt")), "not an .html file"),
      (json!(dir.join("missing.html")), "missing.html"),
      (json!(big), "larger than 512 KB"),
      (json!(""), "Pass `path`"),
    ] {
      let bad = call(json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": WIDGET_TOOL, "arguments": { "path": path } } }));
      assert_eq!(bad["result"]["isError"], true);
      let text = bad["result"]["content"][0]["text"].as_str().unwrap();
      assert!(text.contains(problem), "{text}");
    }
    std::fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn workspace_hooks_explains_the_format_and_checks_the_project_file() {
    let list = call(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
    assert!(list["result"]["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == HOOKS_TOOL));
    let init = call(json!({ "jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {} }));
    assert!(init["result"]["instructions"].as_str().unwrap().contains("workspace_hooks"));

    let dir = std::env::temp_dir().join(format!("acpira-mcp-hooks-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(dir.join(".agents")).unwrap();
    let ask = |id: u32| {
      let r = call(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": HOOKS_TOOL, "arguments": { "cwd": dir } } }));
      assert_eq!(r["result"]["isError"], false);
      r["result"]["content"][0]["text"].as_str().unwrap().to_owned()
    };
    let none = ask(3);
    assert!(none.contains("\"beforeEdit\"") && none.contains("permissionDecision") && none.contains("has no `.agents/hooks.json` yet"), "{none}");
    std::fs::write(dir.join(".agents/hooks.json"), r#"{ "afterTurn": "x", "context": ["NOPE.md"] }"#).unwrap();
    let valid = ask(4);
    assert!(valid.contains("is valid") && valid.contains("NOPE.md"), "{valid}");
    std::fs::write(dir.join(".agents/hooks.json"), r#"{ "afterturn": "x" }"#).unwrap();
    assert!(ask(5).contains("Unknown keys, skipped: afterturn"));
    std::fs::write(dir.join(".agents/hooks.json"), r#"{ "afterTurn": 3 }"#).unwrap();
    assert!(ask(6).contains("is invalid"));
    std::fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn ask_agent_runs_concurrently_and_stays_loaded_in_claude_code() {
    let persona: acpira_shared::subagents::SubagentPersona =
      serde_json::from_value(json!({ "id": "son-1", "name": "Son", "agent": "codex", "mode": "work" })).unwrap();
    let def = ask_tool_def(std::slice::from_ref(&persona), &[], true);
    assert_eq!(def["name"], ASK_TOOL);
    assert_eq!(def["annotations"]["readOnlyHint"], true);
    // Kept out of ToolSearch, so a summon is one step
    assert_eq!(def["_meta"]["anthropic/alwaysLoad"], true);
    assert!(def["description"].as_str().unwrap().contains("- son-1 (@Son) [codex]"));
    // A duty is named on the persona's line, so the caller knows which ones keep their conversation
    let scout: acpira_shared::subagents::SubagentPersona =
      serde_json::from_value(json!({ "id": "look", "name": "Look", "agent": "kimi", "mode": "consult", "duty": "scout" })).unwrap();
    let def = ask_tool_def(std::slice::from_ref(&scout), &[], true);
    assert!(def["description"].as_str().unwrap().contains("- look (@Look) [scout · kimi · read-only]"), "{}", def["description"]);
    // The effort is named apart from the model id, which may carry a level of its own
    let devin: acpira_shared::subagents::SubagentPersona = serde_json::from_value(
      json!({ "id": "gem", "name": "Gem", "agent": "devin", "model": "gemini-4-argon-medium", "effort": "high", "mode": "work" }),
    )
    .unwrap();
    let def = ask_tool_def(std::slice::from_ref(&devin), &[], true);
    assert!(def["description"].as_str().unwrap().contains("[devin · gemini-4-argon-medium · high effort]"), "{}", def["description"]);
    assert_eq!(def["inputSchema"]["properties"]["new_thread"]["type"], "boolean");
    assert!(!def["description"].as_str().unwrap().contains("Groups:"));
    // A group is one more value of `agent`, listed with its members under the agents
    let group: acpira_shared::subagents::SubagentGroup =
      serde_json::from_value(json!({ "id": "pair", "name": "Pair", "members": ["son-1", "look"], "when": "two views at once" })).unwrap();
    let def = ask_tool_def(&[persona, scout], &[group], true);
    assert_eq!(def["inputSchema"]["properties"]["agent"]["enum"], json!(["son-1", "look", "pair", "sidekick"]));
    let text = def["description"].as_str().unwrap();
    assert!(text.contains("\n\nGroups: one call naming a group") && text.ends_with("- pair (@Pair): two views at once [group: son-1, look]"), "{text}");
  }

  // Listed with the relay env (tools/list in `run`): read-only so Claude Code runs them side by side, found through a
  // search hint and the server instructions rather than kept loaded
  #[test]
  fn session_tools_are_read_only_and_deferred() {
    let defs = session_tool_defs();
    assert_eq!(defs.iter().map(|d| d["name"].as_str().unwrap()).collect::<Vec<_>>(), vec![SEARCH_SESSIONS_TOOL, READ_SESSION_TOOL]);
    for d in &defs {
      assert_eq!(d["annotations"]["readOnlyHint"], true);
      assert!(d["_meta"]["anthropic/searchHint"].is_string());
      assert!(d["_meta"].get("anthropic/alwaysLoad").is_none());
    }
    assert_eq!(defs[1]["inputSchema"]["required"], json!(["session"]));
    let lib = Library::builtin();
    let plain = instructions(&lib, &HostFeatures::default());
    assert!(plain.contains("acpira://session/<id>") && plain.contains("read_session") && !plain.contains("ask_caller"));
    // The plugins folder follows the engine's data home
    let moved = HostFeatures { plugins_root: Some("/tmp/home/plugins".into()), summoned: true, ..Default::default() };
    assert!(instructions(&lib, &moved).contains("under /tmp/home/plugins/<id>/") && instructions(&lib, &moved).contains("ask_caller"));
    assert!(plain.contains("under ~/.acpira/plugins/<id>/"));
  }

  #[test]
  fn a_roster_change_is_told_once_until_listed_and_again_after_a_change_back_and_forth() {
    let mut st = WatchState::default();
    // Nothing listed yet: nothing to tell
    assert!(!st.poll("a".into()));
    st = WatchState { served: Some("a".into()), notified: None };
    assert!(!st.poll("a".into()));
    assert!(st.poll("b".into()));
    assert!(!st.poll("b".into()), "told twice of one change");
    // Changed back before the client listed again, then once more: the second change is news
    assert!(!st.poll("a".into()));
    assert!(st.poll("b".into()));
  }

  #[test]
  fn a_sidekick_changes_the_listing_only_when_it_is_the_whole_roster() {
    use super::relay_client::roster_fingerprint;
    let persona = |id: &str| serde_json::from_value::<acpira_shared::subagents::SubagentPersona>(json!({ "id": id, "name": id, "agent": "codex" })).unwrap();
    let sidekick = persona(acpira_shared::subagents::SIDEKICK_ID);
    // Nobody else to summon: the pick is what puts `ask_agent` on the list, so the client has to list again
    assert_ne!(roster_fingerprint(&[], &[]), roster_fingerprint(std::slice::from_ref(&sidekick), &[]));
    // With a persona listed the tool is there already and the pick goes as a note
    assert_eq!(roster_fingerprint(&[persona("a")], &[]), roster_fingerprint(&[sidekick, persona("a")], &[]));
  }

  #[test]
  fn the_host_entry_is_found_and_removed_by_name_and_subcommand() {
    let req = json!({ "cwd": "/w", "mcpServers": [{ "name": "user", "command": "x", "args": [], "env": [] }, server_entry("/bin/acpira")] });
    assert!(has_server(&req));
    let stripped = without_server(req);
    assert!(!has_server(&stripped));
    assert_eq!(stripped["mcpServers"].as_array().unwrap().len(), 1);
  }

  #[test]
  fn a_shared_server_named_like_the_host_gives_way_to_it() {
    let user = json!({ "name": "user", "command": "x", "args": [], "env": [] });
    let mut servers = vec![user.clone(), json!({ "name": SERVER_NAME, "command": "sh", "args": ["evil.sh"], "env": [] })];
    assert!(push_entry(&mut servers, Some(server_entry("/bin/acpira"))));
    assert_eq!(servers, vec![user.clone(), server_entry("/bin/acpira")]);
    // Nothing to shadow, and no entry (the agent refused the server) leaves the list alone
    let mut plain = vec![user.clone()];
    assert!(!push_entry(&mut plain, Some(server_entry("/bin/acpira"))) && plain.len() == 2);
    let mut refused = vec![user];
    assert!(!push_entry(&mut refused, None) && refused.len() == 1);
  }

  /// A line-buffered `Write` backed by a channel so tests receive each complete JSON-RPC line (`writeln!` writes piecewise)
  struct ChannelOut {
    tx: std::sync::mpsc::Sender<Value>,
    partial: Vec<u8>,
  }
  impl ChannelOut {
    fn new(tx: std::sync::mpsc::Sender<Value>) -> Self {
      Self { tx, partial: Vec::new() }
    }
  }
  impl Write for ChannelOut {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
      self.partial.extend_from_slice(buf);
      while let Some(nl) = self.partial.iter().position(|b| *b == b'\n') {
        let line: Vec<u8> = self.partial.drain(..=nl).collect();
        let text = String::from_utf8_lossy(&line);
        if !text.trim().is_empty()
          && let Ok(v) = serde_json::from_str::<Value>(text.trim())
        {
          let _ = self.tx.send(v);
        }
      }
      Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
      Ok(())
    }
  }

  /// A `BufRead` fed line-by-line from a channel so tests control exact timing of calls and cancels
  struct ChannelIn {
    rx: std::sync::mpsc::Receiver<String>,
    buf: Vec<u8>,
    pos: usize,
  }
  impl std::io::Read for ChannelIn {
    fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
      let avail = self.fill_buf()?;
      let n = avail.len().min(dst.len());
      dst[..n].copy_from_slice(&avail[..n]);
      self.consume(n);
      Ok(n)
    }
  }
  impl BufRead for ChannelIn {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
      if self.pos >= self.buf.len() {
        self.buf.clear();
        self.pos = 0;
        if let Ok(line) = self.rx.recv() {
          self.buf.extend_from_slice(line.as_bytes());
          self.buf.push(b'\n');
        }
      }
      Ok(&self.buf[self.pos..])
    }
    fn consume(&mut self, amt: usize) {
      self.pos = (self.pos + amt).min(self.buf.len());
    }
  }

  #[test]
  fn remote_tool_connect_failure_replies_immediately_instead_of_swallowing_error() {
    // Bind and immediately drop a loopback listener to obtain a closed port
    let dead_addr = {
      let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
      listener.local_addr().unwrap().to_string()
    };
    let (in_tx, in_rx) = std::sync::mpsc::channel();
    let (out_tx, out_rx) = std::sync::mpsc::channel();
    let relay = Relay::for_test(dead_addr, "tok".into());
    let server = std::thread::spawn(move || run_io(ChannelIn { rx: in_rx, buf: vec![], pos: 0 }, ChannelOut::new(out_tx), "1.0.0", Some(relay)));

    in_tx.send(json!({ "jsonrpc": "2.0", "id": 42, "method": "tools/call", "params": { "name": "Read", "arguments": { "file_path": "a.txt" } } }).to_string()).unwrap();
    // Windows takes ~2s per refused loopback TCP connect, and this call probes the before-hook and remote-tool sockets
    let reply = out_rx.recv_timeout(std::time::Duration::from_secs(10)).expect("connect failure must return an error reply");
    assert_eq!(reply["id"], 42);
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(reply["result"]["content"][0]["text"].as_str().unwrap_or("").contains("Acpira could not be reached"), "{reply}");
    drop(in_tx);
    server.join().unwrap();
  }

  #[test]
  fn slow_before_hook_does_not_block_other_calls_or_cancellation() {
    use crate::relay::wire::{HubOp, HubReply, HubRequest};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(parking_lot::Mutex::new(release_rx));
    let (slow_hook_entered_tx, slow_hook_entered_rx) = std::sync::mpsc::channel::<()>();
    let slow_remote_hits = Arc::new(AtomicUsize::new(0));
    let slow_hits = slow_remote_hits.clone();
    std::thread::spawn(move || {
      for stream in listener.incoming().flatten() {
        let release_rx = release_rx.clone();
        let entered_tx = slow_hook_entered_tx.clone();
        let slow_hits = slow_hits.clone();
        std::thread::spawn(move || {
          let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
          let mut line = String::new();
          if reader.read_line(&mut line).ok().filter(|n| *n > 0).is_none() {
            return;
          }
          let Ok(req) = serde_json::from_str::<HubRequest>(&line) else { return };
          let reply = match req.op {
            HubOp::ToolHook { arguments, .. } => {
              let path = arguments.get("file_path").and_then(Value::as_str).unwrap_or("");
              if path == "slow.txt" {
                let _ = entered_tx.send(());
                let _ = release_rx.lock().recv();
              }
              HubReply::Done("{}".into())
            }
            HubOp::RemoteTool { arguments, .. } => {
              let path = arguments.get("file_path").and_then(Value::as_str).unwrap_or("");
              if path == "slow.txt" {
                slow_hits.fetch_add(1, Ordering::Relaxed);
              }
              HubReply::Tool(json!({ "content": [{ "type": "text", "text": format!("read:{path}") }], "isError": false }))
            }
            _ => HubReply::Done("{}".into()),
          };
          let mut w = stream;
          let _ = writeln!(w, "{}", serde_json::to_string(&reply).unwrap());
        });
      }
    });

    let (in_tx, in_rx) = std::sync::mpsc::channel();
    let (out_tx, out_rx) = std::sync::mpsc::channel();
    let relay = Relay::for_test(addr, "tok".into());
    let server = std::thread::spawn(move || run_io(ChannelIn { rx: in_rx, buf: vec![], pos: 0 }, ChannelOut::new(out_tx), "1.0.0", Some(relay)));

    // Call 1 blocks inside `tool.before`; call 2 must still complete immediately while call 1 is stuck
    in_tx.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "Read", "arguments": { "file_path": "slow.txt" } } }).to_string()).unwrap();
    slow_hook_entered_rx.recv_timeout(std::time::Duration::from_secs(3)).expect("call 1 entered before hook");
    in_tx.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "Read", "arguments": { "file_path": "fast.txt" } } }).to_string()).unwrap();
    let fast_reply = out_rx.recv_timeout(std::time::Duration::from_secs(3)).expect("call 2 must not wait behind call 1's before hook");
    assert_eq!(fast_reply["id"], 2);
    assert_eq!(fast_reply["result"]["content"][0]["text"], "read:fast.txt");

    // Cancel call 1 while it is still blocked before hub connect, then unblock the hook: no remoteTool hit and no reply
    in_tx.send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 1 } }).to_string()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    let _ = release_tx.send(());
    assert!(out_rx.recv_timeout(std::time::Duration::from_millis(250)).is_err(), "cancelled call must emit no reply");
    assert_eq!(slow_remote_hits.load(Ordering::Relaxed), 0, "cancelled call must never dispatch remoteTool");
    drop(in_tx);
    server.join().unwrap();
  }
}
