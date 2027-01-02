//! The server's way back to the sidecar (`relay/hub.rs`): `ask_agent`, `ask_caller`, the session and plugin tools,
//! `open_browser` and the plugins' tool hooks go over the loopback hub, and the roster watch tells the client when
//! `ask_agent`'s agents change

use std::sync::Arc;

use serde_json::{Map, Value, json};

use acpira_shared::host_tools::{SEARCH_SESSIONS as SEARCH_SESSIONS_TOOL, SHOW_VIDEO as VIDEO_TOOL, SHOW_WIDGET as WIDGET_TOOL, WORKSPACE_HOOKS as HOOKS_TOOL};

use super::tools::{show_image_with, show_video_with, show_widget_with, tool_error, workspace_hooks_with};

/// The way back to the sidecar (`relay/hub.rs`), from the env the session put on this server's entry
#[derive(Clone)]
pub(super) struct Relay {
  addr: String,
  token: String,
  /// How long one call may wait, picked from the MCP client at initialize
  wait_secs: Arc<std::sync::atomic::AtomicU64>,
  watch: Arc<Watch>,
}

/// What `tools/list` last told the client about the roster, and the change it was last notified of
#[derive(Default)]
struct Watch {
  started: std::sync::atomic::AtomicBool,
  /// One lock for both, so a listing between a poll's check and its notification cannot be told of again
  state: parking_lot::Mutex<WatchState>,
}

#[derive(Default)]
pub(super) struct WatchState {
  /// The roster's fingerprint at the client's latest `tools/list` (None before the first)
  pub(super) served: Option<String>,
  /// The fingerprint a `list_changed` went out for since then, so a client that never lists again is told once
  pub(super) notified: Option<String>,
}

impl WatchState {
  /// One poll's roster fingerprint: true when the client should be told its list changed
  pub(super) fn poll(&mut self, print: String) -> bool {
    let stale = self.served.as_ref().is_some_and(|served| *served != print);
    if !stale {
      // Back to what the client holds: a later change away from it is news again (A → B → A → B)
      self.notified = None;
      return false;
    }
    if self.notified.as_deref() == Some(print.as_str()) {
      return false;
    }
    self.notified = Some(print);
    true
  }
}

/// How often the server compares the roster with what it listed: one loopback request and one small file read
const ROSTER_POLL: std::time::Duration = std::time::Duration::from_secs(2);
/// Failed polls in a row after which the watch ends: the grant is gone (session closed) or the sidecar with it
const ROSTER_POLL_FAILURES: u32 = 3;

/// The part of the roster `ask_agent` lists, as compared between polls. A session's sidekick is left out: the lead
/// keeps its tool table as first sent and hears of a sidekick change in a note instead (`builtin-agent.md`,
/// `host_sidekick_note`). Only a sidekick that is the whole roster counts, since it alone decides whether `ask_agent`
/// is listed at all: a pick in a home with no personas would otherwise name a tool the lead never got
pub(super) fn roster_fingerprint(personas: &[acpira_shared::subagents::SubagentPersona], groups: &[acpira_shared::subagents::SubagentGroup]) -> String {
  let listed: Vec<_> = personas.iter().filter(|p| p.id != acpira_shared::subagents::SIDEKICK_ID).collect();
  let sidekick_alone = listed.is_empty() && !personas.is_empty();
  let print = serde_json::to_string(&(listed, groups)).unwrap_or_default();
  if sidekick_alone { format!("{print}+sidekick") } else { print }
}

/// What a listing depends on besides the fixed tools: the roster (`roster_fingerprint`), the plugin tools in effect,
/// the tool groups switched off, and whether the serving shell offers `open_browser`. An unreachable hub offered none
/// of them, which counts as empty
pub(super) fn listing_print(
  roster: Option<&(Vec<acpira_shared::subagents::SubagentPersona>, Vec<acpira_shared::subagents::SubagentGroup>)>,
  plugins: Option<&(Vec<Value>, Vec<String>)>,
  browser: bool,
) -> String {
  let roster = roster.map(|(p, g)| roster_fingerprint(p, g)).unwrap_or_else(|| roster_fingerprint(&[], &[]));
  let plugins = plugins.map(|p| serde_json::to_string(p).unwrap_or_default()).unwrap_or_default();
  format!("{roster}\n{plugins}\n{browser}")
}

/// Claude Code waits for an MCP tool call far longer than a child round takes, and so does the built-in agent (client
/// name `acpira`, `CALL_TIMEOUT` 30 min in `acpira-agent/src/mcp`); Codex gives up after 60 s by default
/// (`tool_timeout_sec`), and the others are not known, so they get an answer within the shorter bound
const SHORT_WAIT: u64 = 50;
const LONG_WAIT: u64 = 25 * 60;

impl Relay {
  pub(super) fn from_env() -> Option<Relay> {
    use crate::relay::{ENV_ADDR, ENV_TOKEN};
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    Some(Relay {
      addr: var(ENV_ADDR)?,
      token: var(ENV_TOKEN)?,
      wait_secs: Arc::new(SHORT_WAIT.into()),
      watch: Default::default(),
    })
  }

  #[cfg(test)]
  pub(super) fn for_test(addr: String, token: String) -> Relay {
    Relay { addr, token, wait_secs: Arc::new(SHORT_WAIT.into()), watch: Default::default() }
  }

  pub(super) fn note_client(&self, params: Option<&Value>) {
    let name = params.and_then(|p| p.get("clientInfo")).and_then(|c| c.get("name")).and_then(Value::as_str).unwrap_or("");
    let lower = name.to_lowercase();
    let secs = if lower.contains("claude") || lower == "acpira" { LONG_WAIT } else { SHORT_WAIT };
    self.wait_secs.store(secs, std::sync::atomic::Ordering::Relaxed);
  }

  fn request(&self, op: crate::relay::wire::HubOp) -> crate::relay::wire::HubRequest {
    crate::relay::wire::HubRequest {
      token: self.token.clone(),
      proto: Some(crate::relay::wire::HUB_PROTO_COLLAB),
      op,
    }
  }

  /// A project tool of a Claude Code session in a folder on an SSH host (`HubOp::RemoteTool`): the whole MCP result
  /// comes back. `opened` gets the socket, which the server shuts down when the client cancels the call
  pub(super) fn remote_tool(&self, params: &Value, opened: impl FnOnce(&std::net::TcpStream)) -> Value {
    use crate::relay::wire::{HubOp, HubReply};
    use std::io::{BufRead, Write};
    let op = HubOp::RemoteTool {
      name: params.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
      arguments: params.get("arguments").cloned().unwrap_or_else(|| json!({})),
      tool_use_id: params.pointer("/_meta/claudecode~1toolUseId").and_then(Value::as_str).map(str::to_owned),
    };
    let run = || -> std::io::Result<Option<Value>> {
      let mut sock = std::net::TcpStream::connect(&self.addr)?;
      opened(&sock);
      let mut body = serde_json::to_string(&self.request(op)).map_err(std::io::Error::other)?;
      body.push('\n');
      sock.write_all(body.as_bytes())?;
      for line in std::io::BufReader::new(sock).lines() {
        match serde_json::from_str::<HubReply>(line?.trim()) {
          Ok(HubReply::Tool(result)) => return Ok(Some(result)),
          Ok(HubReply::Error(e)) => return Ok(Some(tool_error(e))),
          _ => continue,
        }
      }
      Ok(None)
    };
    match run() {
      Ok(Some(result)) => result,
      Ok(None) => tool_error("Acpira closed the call without an answer; whether it ran on the host is unknown.".into()),
      Err(e) => tool_error(format!("Acpira could not be reached: {e}")),
    }
  }

  /// The host tools the serving shell can carry out now; none when the hub cannot be reached
  pub(super) fn features(&self) -> crate::relay::wire::HostFeatures {
    use crate::relay::wire::{HubOp, HubReply};
    let mut features = Default::default();
    let _ = crate::relay::hub::call(&self.addr, &self.request(HubOp::Features), |r| {
      if let HubReply::Features(f) = r {
        features = f;
      }
      false
    });
    features
  }

  /// `open_browser`: checked here for shape, carried out by the sidecar and its shell
  pub(super) fn open_browser(&self, params: &Value) -> Value {
    use crate::relay::wire::HubOp;
    let url = params.get("arguments").and_then(|a| a.get("url")).and_then(Value::as_str).map(str::trim).unwrap_or("");
    let scheme = url.split_once("://").map(|(s, _)| s.to_ascii_lowercase());
    if !matches!(scheme.as_deref(), Some("http" | "https")) {
      return tool_error("Pass `url`: an absolute http:// or https:// address.".into());
    }
    self.answer(HubOp::OpenBrowser { url: url.to_owned() })
  }

  /// A computer-use tool: the engine asks the user about the app, then its driver carries the call out
  pub(super) fn computer(&self, params: &Value) -> Value {
    use crate::relay::wire::HubOp;
    let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    self.answer(HubOp::Computer { name, arguments: params.get("arguments").cloned().unwrap_or_else(|| json!({})) })
  }

  /// `show_image` / `show_video` / `show_widget` / `workspace_hooks` for a session folder on an SSH host: the hub checks
  /// (and copies) the files there (`AcpSession::fetch_shown`, `describe_host_hooks`), then the answer is the local one
  pub(super) fn show_on_host(&self, params: &Value) -> Value {
    use crate::relay::wire::HubOp;
    let empty = Map::new();
    let args = params.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
    if params.get("name").and_then(Value::as_str) == Some(HOOKS_TOOL) {
      return workspace_hooks_with(args, &|cwd| {
        let checked = self.answer(HubOp::HostHooks { cwd: cwd.to_owned() });
        checked.pointer("/content/0/text").and_then(Value::as_str).unwrap_or("").to_owned()
      });
    }
    let widget = params.get("name").and_then(Value::as_str) == Some(WIDGET_TOOL);
    let video = params.get("name").and_then(Value::as_str) == Some(VIDEO_TOOL);
    let one = args.get("path").and_then(Value::as_str).into_iter();
    let many = args.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|_| !widget && !video);
    let paths: Vec<String> = one.chain(many).map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect();
    if !paths.is_empty() {
      let checked = self.answer(HubOp::HostFiles { paths, widget, video });
      if checked.get("isError").and_then(Value::as_bool) == Some(true) {
        return checked;
      }
    }
    let fine = |_: &str| Ok(());
    if widget { show_widget_with(args, &fine) } else if video { show_video_with(args, &fine) } else { show_image_with(args, &fine) }
  }

  /// `search_sessions` / `read_session`: the arguments go to the hub as they are, the sidecar reads and bounds the answer
  pub(super) fn session_tool(&self, params: &Value) -> Value {
    use crate::relay::wire::HubOp;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let op = match params.get("name").and_then(Value::as_str) {
      Some(SEARCH_SESSIONS_TOOL) => serde_json::from_value(args).map(HubOp::SearchSessions),
      _ => serde_json::from_value(args).map(HubOp::ReadSession),
    };
    match op {
      Ok(op) => self.answer(op),
      Err(e) => tool_error(format!("Bad arguments: {e}")),
    }
  }

  /// One request whose answer is a single `Done` / `Error` line, as a tool result
  pub(super) fn answer(&self, op: crate::relay::wire::HubOp) -> Value {
    use crate::relay::wire::HubReply;
    let mut end: Option<Value> = None;
    let r = crate::relay::hub::call(&self.addr, &self.request(op), |reply| {
      end = match reply {
        HubReply::Done(text) => Some(json!({ "content": [{ "type": "text", "text": text }], "isError": false })),
        HubReply::Error(text) => Some(tool_error(text)),
        HubReply::Tool(result) => Some(result),
        _ => return true,
      };
      false
    });
    match (end, r) {
      (Some(v), _) => v,
      (None, Err(e)) => tool_error(format!("Acpira could not be reached: {e}")),
      (None, Ok(())) => tool_error("Acpira closed the call without an answer.".into()),
    }
  }

  /// The personas and groups the hub offers this session; None when the hub cannot be reached or refused the grant
  pub(super) fn roster(&self) -> Option<(Vec<acpira_shared::subagents::SubagentPersona>, Vec<acpira_shared::subagents::SubagentGroup>)> {
    use crate::relay::wire::{HubOp, HubReply};
    let mut roster = None;
    let _ = crate::relay::hub::call(&self.addr, &self.request(HubOp::List), |r| {
      match r {
        HubReply::Personas(p) => roster = Some((p, vec![])),
        HubReply::Roster { personas, groups } => roster = Some((personas, groups)),
        _ => {}
      }
      false
    });
    roster
  }

  /// The plugins' answer about a call to one of this server's tools (`HubOp::ToolHook`); `{}` when the hub cannot be
  /// reached, so a call never waits on a missing engine
  pub(super) fn tool_hook(&self, phase: &str, name: &str, arguments: &Value, result: Option<&Value>) -> Value {
    use crate::relay::wire::{HubOp, HubReply};
    let op = HubOp::ToolHook { phase: phase.into(), name: name.into(), arguments: arguments.clone(), result: result.cloned() };
    let mut out = json!({});
    let _ = crate::relay::hub::call(&self.addr, &self.request(op), |r| {
      if let HubReply::Done(text) = r {
        out = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
      }
      false
    });
    out
  }

  /// The plugin tools in effect and the tool groups switched off; None when the hub cannot be reached
  pub(super) fn plugins(&self) -> Option<(Vec<Value>, Vec<String>)> {
    use crate::relay::wire::{HubOp, HubReply};
    let mut out = None;
    let _ = crate::relay::hub::call(&self.addr, &self.request(HubOp::Plugins), |r| {
      if let HubReply::Plugins { tools, off } = r {
        out = Some((tools, off));
      }
      false
    });
    out
  }

  /// `plugin_activate`: the hub freezes and checks the plugin, then shows its card and answers at once
  pub(super) fn plugin_activate(&self, params: &Value, progress: &mut dyn FnMut(Value)) -> Value {
    use crate::relay::wire::HubOp;
    let id = params.get("arguments").and_then(|a| a.get("id")).and_then(Value::as_str).map(str::trim).unwrap_or("");
    if id.is_empty() {
      return tool_error("Pass `id`: the plugin's folder name under ~/.acpira/plugins.".into());
    }
    self.streamed(HubOp::PluginActivate { id: id.to_owned() }, params, progress)
  }

  /// Note what a `tools/list` answer offered (`listing_print`)
  pub(super) fn served(&self, print: String) {
    *self.watch.state.lock() = WatchState { served: Some(print), notified: None };
  }

  /// Poll the roster for the rest of the process and send `notifications/tools/list_changed` when it no longer matches
  /// what the client last listed, so a persona added, edited or removed on the settings page reaches a running
  /// session's `ask_agent` (Claude Code 2.1.299 lists again on it, so does the built-in agent at its next turn); started
  /// once, at initialize. `send` writes one line to stdout and is false once it is closed
  pub(super) fn watch(&self, send: impl Fn(&Value) -> bool + Send + 'static) {
    if self.watch.started.swap(true, std::sync::atomic::Ordering::Relaxed) {
      return;
    }
    let relay = self.clone();
    std::thread::spawn(move || {
      let mut failures = 0;
      loop {
        std::thread::sleep(ROSTER_POLL);
        let Some(roster) = relay.roster() else {
          failures += 1;
          if failures >= ROSTER_POLL_FAILURES {
            return;
          }
          continue;
        };
        failures = 0;
        let print = listing_print(Some(&roster), relay.plugins().as_ref(), relay.features().browser);
        // A listing already in flight may still be told once more; that costs the client one identical tools/list
        let notify = relay.watch.state.lock().poll(print);
        if notify && !send(&json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })) {
          return;
        }
      }
    });
  }

  pub(super) fn ask(&self, params: &Value, progress: &mut dyn FnMut(Value)) -> Value {
    use crate::relay::wire::{AskArgs, HubOp};
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_owned);
    let assignments = match args.get("assignments").filter(|v| !v.is_null()) {
      Some(v) => match serde_json::from_value(v.clone()) {
        Ok(items) => Some(items),
        Err(_) => return tool_error("Expected assignments as an array of {member, task} objects.".into()),
      },
      None => None,
    };
    let ask = AskArgs {
      // Strict clients can send [] for an unused optional list, including on thread and board reads.
      assignments: assignments.filter(|items: &Vec<_>| !items.is_empty()),
      board: text("board").filter(|s| !s.trim().is_empty()),
      note: text("note").filter(|s| !s.trim().is_empty()),
      agent: text("agent").unwrap_or_default(),
      prompt: text("prompt").unwrap_or_default(),
      title: text("title"),
      mode: text("mode"),
      thread: text("thread"),
      new_thread: args.get("new_thread").and_then(Value::as_bool),
      early: args.get("early").and_then(Value::as_bool),
      wait_secs: Some(self.wait_secs.load(std::sync::atomic::Ordering::Relaxed)),
      wait: args.get("wait").and_then(Value::as_bool),
      answers: args.get("answers").and_then(Value::as_array).map(|l| l.iter().filter_map(|a| a.as_str().map(str::to_owned)).collect()),
      changes: args.get("changes").and_then(Value::as_bool),
      user_request: args.get("user_request").and_then(Value::as_bool),
      stop: args.get("stop").and_then(Value::as_bool),
    };
    self.streamed(HubOp::Ask(ask), params, progress)
  }

  /// `ask_caller`: the question goes to the hub, which waits for the caller's (or the user's) answer
  pub(super) fn ask_caller(&self, params: &Value, progress: &mut dyn FnMut(Value)) -> Value {
    use crate::relay::wire::{AskCallerArgs, HubOp};
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    let ask = AskCallerArgs {
      question: args.get("question").and_then(Value::as_str).unwrap_or("").to_owned(),
      options: args.get("options").and_then(Value::as_array).map(|l| l.iter().filter_map(|a| a.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
      wait_secs: Some(self.wait_secs.load(std::sync::atomic::Ordering::Relaxed)),
    };
    self.streamed(HubOp::AskCaller(ask), params, progress)
  }

  /// One request answered with progress lines (forwarded as MCP progress when the call has a token), then a final line
  fn streamed(&self, op: crate::relay::wire::HubOp, params: &Value, progress: &mut dyn FnMut(Value)) -> Value {
    use crate::relay::wire::HubReply;
    let token = params.get("_meta").and_then(|m| m.get("progressToken")).cloned();
    let mut n = 0u64;
    let mut end: Option<Value> = None;
    let r = crate::relay::hub::call(&self.addr, &self.request(op), |reply| match reply {
      HubReply::Progress(message) => {
        if let Some(t) = &token {
          n += 1;
          progress(json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progressToken": t, "progress": n, "message": message } }));
        }
        true
      }
      HubReply::Done(text) => {
        end = Some(json!({ "content": [{ "type": "text", "text": text }], "isError": false }));
        false
      }
      HubReply::Error(text) => {
        end = Some(tool_error(text));
        false
      }
      HubReply::Personas(_) | HubReply::Roster { .. } | HubReply::Features(_) | HubReply::Plugins { .. } | HubReply::Tool(_) => true,
    });
    match (end, r) {
      (Some(v), _) => v,
      (None, Err(e)) => tool_error(format!("Acpira could not be reached: {e}")),
      (None, Ok(())) => tool_error("Acpira closed the call without an answer.".into()),
    }
  }
}
