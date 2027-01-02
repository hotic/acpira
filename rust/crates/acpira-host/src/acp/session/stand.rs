//! A stand-in CLI's session in a folder on an SSH host under local run (`acp::local_run`, docs/dev/remote.md): its
//! stand-in folder, the session request that routes project work through `acpira mcp` (`HubOp::RemoteTool`), its rows
//! shown as native tools, and the permission requests its gates settle

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use acpira_agent::tools::Output;
use serde_json::{Value, json};

use crate::acp::session::AcpSession;
use crate::acp::session::relay::{route_key, thread_of_route};
use crate::acp::session::remote::Notify;
use crate::acp::transport::cancel::Cancel;
use crate::acp::local_run::stand::{self as stand_in, Stand};
use crate::acp::local_run::{LocalRun, brief, skills as local_skills, tools};
use crate::store::data_dir::{acpira_home, home_dir};

/// How much of one instructions file goes into the system prompt
const MAX_INSTRUCTIONS: usize = 48 * 1024;
/// Raw file bytes sent inline over the existing `write` helper op (base64 stays well under `wire::MAX_LINE` and works
/// on older remote helpers); larger files stream over `writeStream`
const INLINE_WRITE_LIMIT: usize = 2 * 1024 * 1024;
/// How long a local-to-host file copy waits for the SSH connection to come (back) up
const COPY_CONNECT_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

fn next_call_seq() -> u64 {
  static SEQ: AtomicU64 = AtomicU64::new(1);
  SEQ.fetch_add(1, Ordering::Relaxed)
}

/// What the engine knows of one call of a remote tool, by the model's call id, until its row completes
pub(crate) struct RemoteCall {
  seq: u64,
  name: &'static str,
  /// The model's input, as the adapter last reported it
  input: Value,
  /// The subagent the call belongs to (`_meta.claudeCode.parentToolUseId`), for the updates the engine adds to its row
  parent: Option<Value>,
  /// Bound to an incoming MCP `tools/call`
  claimed: bool,
  /// The run's content and raw output, for the row's completion
  card: Option<(Vec<Value>, Option<Value>)>,
  /// Output was streamed onto the row while it ran
  streamed: bool,
  /// Fired by the user's stop: drops the call, which kills its process group on the host
  stop: Cancel,
  /// A permission request named the call: the CLI's own, or the engine's for a CLI that asks nothing (`ask_remote`)
  asked: bool,
}

impl RemoteCall {
  fn new(name: &'static str) -> Self {
    Self { seq: next_call_seq(), name, input: Value::Null, parent: None, claimed: false, card: None, streamed: false, stop: Cancel::new(), asked: false }
  }
}

/// The key a call is held under: its id, behind its thread's routing key for a summoned child's, since two CLIs may
/// mint the same call id
fn call_key(thread: Option<&str>, id: &str) -> String {
  match thread {
    Some(th) => format!("{}/{id}", route_key(th)),
    None => id.to_owned(),
  }
}

/// The call id behind a key of `thread`'s; None for a key of another thread's (or the session's own agent's)
fn call_id<'k>(thread: Option<&str>, key: &'k str) -> Option<&'k str> {
  match thread {
    Some(th) => key.strip_prefix(route_key(th).as_str())?.strip_prefix('/'),
    None => thread_of_route(key).is_none().then_some(key),
  }
}

/// Takes a call out of a session's list when its holder goes, a dropped one too (the CLI cancelled its `tools/call`)
struct Listed<'a, V>(&'a parking_lot::Mutex<std::collections::HashMap<String, V>>, &'a str);

impl<V> Drop for Listed<'_, V> {
  fn drop(&mut self) {
    self.0.lock().remove(self.1);
  }
}

/// How `decide_permission` handles a permission request in a remote stand-in session
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RemotePerm {
  /// Not a remote tool call that settles without a card
  None,
  /// A read-only remote tool (`Read`, `Grep`, `Glob`) or an allowed native read of the CLI's own files / local shared
  /// skills: `agy acp` has no `allowedTools` list and asks on MCP tools and symlinked skills
  ReadOnly,
  /// A write on the SSH host (`Write` / `Edit` / `MultiEdit`): auto-approved in accept-edits mode, card in default mode
  HostEdit,
  /// The CLI's own local plan or artifact file here (`~/.claude/plans`, `~/.gemini/.../brain`)
  AgentOwnFile,
  /// A native tool that would write, read or run on this machine instead of the host (`stand::blocked_native`): always
  /// denied, full access included
  BlockedLocalTool,
  /// A native tool the engine cannot tell safe, in a stand-in no gate guards (`stand::unjudged`): its card stays under
  /// the engine's own full access
  Unjudged,
}

impl AcpSession {
  /// The engine's data root: where its session store lives (`<root>/sessions`)
  fn data_root(&self) -> PathBuf {
    self.deps.blobs.dir().parent().map(PathBuf::from).unwrap_or_else(acpira_home)
  }

  /// How the session's agent runs here for a folder on an SSH host (`AgentDef::local_run`); None runs it in the host's
  /// engine. The built-in agent's id keeps its own way even under an agents.json entry of that id
  pub(crate) fn local_run(&self) -> Option<LocalRun> {
    self.local_run_of(&self.agent)
  }

  /// `local_run` for any agent: a summoned child's CLI runs here the way a session of its own would
  pub(crate) fn local_run_of(&self, agent: &str) -> Option<LocalRun> {
    let def = self.deps.registry.try_get(agent).and_then(|d| d.local_run.clone());
    def.or_else(|| (agent == crate::acp::agents::registry::SELF_AGENT_ID).then_some(LocalRun::Native))
  }

  /// The stand-in `agent` runs in for the session's folder on an SSH host, before any process of it is known
  /// (`Stand::own` empty); None for a local folder or an agent that needs none
  pub(crate) fn stand_of(&self, agent: &str) -> Option<Stand> {
    let f = self.remote_folder()?;
    let profile = self.local_run_of(agent)?.stand()?.clone();
    Some(Stand::new(profile, &f.alias, &f.path, &self.data_root()))
  }

  /// The stand-in of a stand-in CLI's session in a folder on an SSH host; None for any other session
  pub(crate) fn remote_stand(&self) -> Option<Stand> {
    let mut stand = self.stand_of(&self.agent)?;
    stand.own = self.own_dirs.lock().clone();
    Some(stand)
  }

  /// The stand-in behind a thread: a summoned child's CLI's own (`relay::HostRun`), else the session's agent's. Locks
  /// the session for a child's
  pub(crate) fn stand_for(&self, thread: Option<&str>) -> Option<Stand> {
    match thread {
      Some(th) => self.core.lock().relays.procs.get(th).and_then(|rp| rp.host.stand.clone()),
      None => self.remote_stand(),
    }
  }

  /// Where a child's CLI starts: its stand-in, else what the session's folder gives any process (`process_folder`)
  pub(crate) fn child_cwd(&self, stand: Option<&Stand>) -> String {
    match stand {
      Some(s) => s.local.to_string_lossy().into_owned(),
      None => crate::workspace::process_folder(self.cwd.clone()),
    }
  }

  /// Whether picking mode `id` stays off the wire, the engine approving instead: in a gateless stand-in (the generic
  /// profile) the CLI's own full access would run its native tools here without asking, past the engine's refusal of
  /// native writes and commands. `set_mode` and an edit's fresh process keep the CLI in its asking mode
  pub(crate) fn hosts_full_access(&self, controls: &acpira_shared::transcript::SessionControls, id: &str) -> bool {
    crate::acp::session::controls::is_full_access(controls, id) && self.remote_stand().is_some_and(|s| s.profile.gates.is_empty())
  }

  /// Makes the stand-in folder if it is missing (`Stand::make`). A failure is only logged: `gated_remote_stand` stops
  /// the start that needs it
  pub(crate) fn make_remote_stand(&self, stand: &Stand) {
    if let Err(e) = stand.make(&self.data_root()) {
      self.log(&format!("remote: the stand-in folder {} could not be made: {e}", stand.local.display()));
    }
  }

  /// A stand-in with its gate files in place, before a process starts or is borrowed there: a CLI whose hook or
  /// configuration could not be written would run its native tools on this machine
  pub(crate) fn gated_stand(&self, stand: Option<Stand>) -> anyhow::Result<Option<Stand>> {
    let Some(stand) = stand else { return Ok(None) };
    stand.make(&self.data_root()).map_err(|e| anyhow::anyhow!("the stand-in folder {} could not be made: {e}", stand.local.display()))?;
    Ok(Some(stand))
  }

  /// The session request of such a session (`local_run::brief`), with the host's instructions read now; the stand-in
  /// folder is made if it is missing, and a note the CLI reads from the stand-in is written there before it is asked
  pub(crate) async fn with_remote_stand(&self, req: Value) -> Value {
    let Some(stand) = self.remote_stand() else { return req };
    let (req, skills) = self.with_stand(req, &stand).await;
    // Kept for the menu and the prompts that call one up
    {
      let mut c = self.core.lock();
      c.host_skills = skills;
      c.head_meta_rev += 1;
      c.cached_view = None;
    }
    req
  }

  /// `with_remote_stand` for any stand-in (a summoned child's too); answers the host's skills its note lists
  pub(crate) async fn with_stand(&self, req: Value, stand: &Stand) -> (Value, Vec<acpira_agent::skills::Skill>) {
    self.make_remote_stand(stand);
    let places = req.pointer(&format!("/_meta/{}/places", crate::acp::session::remote::META.replace('/', "~1"))).cloned();
    let instructions = self.host_instructions(stand, places.as_ref()).await;
    let files: Vec<String> = instructions.iter().map(|(p, t)| format!("{p} ({} bytes)", t.len())).collect();
    self.log(&format!(
      "remote: {} runs in {} for {}; instructions: {}",
      stand.profile.label,
      stand.local.display(),
      stand.alias,
      if files.is_empty() { "none".into() } else { files.join(", ") }
    ));
    let skills = local_skills::of_host(&stand.host, places.as_ref(), Some(&home_dir()));
    if !skills.is_empty() {
      self.log(&format!("remote: {} skills on {}", skills.len(), stand.alias));
    }
    let mut note = brief::note(stand, places.as_ref(), &instructions);
    if let Some(section) = local_skills::note(stand, &skills) {
      note.push_str("\n\n");
      note.push_str(&section);
    }
    if let Some((path, text)) = brief::stand_file(stand, &note)
      && std::fs::read(&path).ok().as_deref() != Some(text.as_bytes())
      && let Err(e) = crate::store::file_lock::write_atomic(&path, text.as_bytes(), None).await
    {
      self.log(&format!("remote: the note {} could not be written: {e}", path.display()));
    }
    (brief::with_stand(req, stand, &note), skills)
  }

  /// A user prompt that calls up the host's skills (`local_skills::expand`): names the agent advertises or a plugin
  /// contributes answer themselves. None outside a stand-in session with host skills
  pub(crate) fn expand_host_skills(&self, text: &str) -> Option<local_skills::Expanded> {
    let (skills, own) = {
      let c = self.core.lock();
      if c.host_skills.is_empty() {
        return None;
      }
      (c.host_skills.clone(), c.state.commands.clone())
    };
    let alias = self.remote_folder()?.alias;
    local_skills::expand(text, &skills, |n| own.iter().any(|c| c.name == n) || self.runs_plugin_command(&own, &format!("/{n}")), &alias)
  }

  /// The project's instructions on the host as the CLI would read them there (`CLAUDE.md` / `GEMINI.md` of the project
  /// root and of the folder, else their `AGENTS.md`). A line that is only `@file` is that file's text, one level deep
  async fn host_instructions(&self, stand: &Stand, places: Option<&Value>) -> Vec<(String, String)> {
    let Some(client) = self.deps.remote.as_ref().and_then(|c| c.client(&stand.alias)) else { return vec![] };
    let read = |path: String| {
      let client = client.clone();
      async move { client.call("read".into(), json!({ "path": path })).await.ok().map(|r| String::from_utf8_lossy(&r.data).into_owned()) }
    };
    let mut dirs: Vec<String> = places.and_then(|p| p.get("root")).and_then(Value::as_str).map(str::to_owned).into_iter().collect();
    if !dirs.contains(&stand.host) {
      dirs.push(stand.host.clone());
    }
    let mut out = vec![];
    for dir in dirs {
      let dir = dir.trim_end_matches('/').to_owned();
      let mut found = None;
      for name in &stand.profile.instructions {
        let path = format!("{dir}/{name}");
        if let Some(text) = read(path.clone()).await {
          found = Some((path, text));
          break;
        }
      }
      let Some((path, text)) = found else { continue };
      let mut body = String::new();
      for line in text.lines() {
        let import = line.trim().strip_prefix('@').filter(|r| !r.is_empty() && !r.contains(char::is_whitespace));
        let expanded = match import {
          Some(rel) => read(if rel.starts_with('/') { rel.to_owned() } else { format!("{dir}/{rel}") }).await,
          None => None,
        };
        body.push_str(expanded.as_deref().unwrap_or(line));
        body.push('\n');
      }
      if body.len() > MAX_INSTRUCTIONS {
        let cut = acpira_agent::budget::cut(&body, MAX_INSTRUCTIONS).to_owned();
        body = format!("{cut}\n[Cut at {} KB; read {path} for the rest.]", MAX_INSTRUCTIONS / 1024);
      }
      if !body.trim().is_empty() {
        out.push((path, body));
      }
    }
    out
  }

  /// One project tool call of the session's agent, or of the summoned child on `thread` (`HubOp::RemoteTool`): run on
  /// the host by the built-in agent's tool code, or here when it names the CLI's own files. Ok is the MCP result (a
  /// failed call included), Err a call that cannot be made in this session at all
  pub(crate) async fn on_mcp_remote_tool(self: &Arc<Self>, thread: Option<&str>, name: &str, args: Value, tool_use_id: Option<String>) -> Result<Value, String> {
    let stand = self.stand_for(thread).ok_or("This session's agent has no project tools on an SSH host.")?;
    let home = home_dir();
    let data_root = self.data_root();
    let roots = stand_in::here_roots(&stand, &home, &data_root);
    let here = stand_in::runs_here(name, &args, &stand, &home, &data_root, &roots);
    let spec = match tools::resolve_call(name, &args, &stand, here) {
      Ok(x) => x,
      Err(e) => return Ok(tools::mcp_result(&Output::error(e))),
    };
    let known = acpira_shared::host_tools::REMOTE.iter().find(|t| **t == name).copied();
    let mut stop = Cancel::new();
    let mut bound_id = tool_use_id;
    // The row is this very call's: named by its id, or found by its arguments. One found by its tool alone is good for
    // the row's looks, never for what was approved on it
    let mut sure = bound_id.is_some();
    if let Some(static_name) = known {
      let mut calls = self.remote_calls.lock();
      if let Some(id) = &bound_id {
        let entry = calls.entry(call_key(thread, id)).or_insert_with(|| RemoteCall::new(static_name));
        entry.claimed = true;
        stop = entry.stop.clone();
      } else {
        // A CLI other than claude-agent-acp (Antigravity) sends ACP `tool_call` before MCP `tools/call` without a call id in
        // `_meta`: bind to the earliest
        // unclaimed row of the same tool, preferring an exact canonical-argument match when calls run in parallel
        let open = |(key, c): &(&String, &RemoteCall)| call_id(thread, key).is_some() && !c.claimed && c.card.is_none() && c.name == static_name;
        let exact = calls
          .iter()
          .filter(open)
          .filter(|(_, c)| {
            let entry_here = stand_in::runs_here(static_name, &c.input, &stand, &home, &data_root, &roots);
            tools::resolve_call(static_name, &c.input, &stand, entry_here).ok().as_ref() == Some(&spec)
          })
          .min_by_key(|(_, c)| c.seq)
          .map(|(id, _)| id.clone());
        sure = exact.is_some();
        let matched = exact.or_else(|| calls.iter().filter(open).min_by_key(|(_, c)| c.seq).map(|(key, _)| key.clone()));
        if let Some(key) = matched
          && let Some(entry) = calls.get_mut(&key)
        {
          entry.claimed = true;
          stop = entry.stop.clone();
          bound_id = call_id(thread, &key).map(str::to_owned);
        }
      }
    }
    let call = bound_id.clone().unwrap_or_else(crate::util::random_uuid);
    let key = call_key(thread, &call);
    // A call no row names is the stop's by this list, from before its question to its end
    let _loose = (bound_id.is_none() && !here).then(|| {
      self.loose_calls.lock().insert(key.clone(), stop.clone());
      Listed(&self.loose_calls, &key)
    });
    // A CLI that calls an MCP tool without asking would write and run on the host with no card at all
    let asked = stand.profile.own_cards || tools::READ_ONLY.contains(&name) || (sure && self.remote_calls.lock().get(&key).is_some_and(|c| c.asked));
    if !asked {
      // A call without a row is held as claimed while its card shows: the request makes an entry for it, which another
      // call of the same tool would else take for its row, approval and all. No row will ever complete it
      let _held = known.filter(|_| bound_id.is_none()).map(|n| {
        self.remote_calls.lock().insert(key.clone(), RemoteCall { claimed: true, stop: stop.clone(), ..RemoteCall::new(n) });
        Listed(&self.remote_calls, &key)
      });
      if !self.ask_remote(thread, name, &args, &call, stop.clone()).await || stop.is_cancelled() {
        return Ok(tools::mcp_result(&Output::error("The user declined this call. Do not repeat it unless they ask.")));
      }
    }
    if bound_id.is_some() {
      self.remote_started(thread, &call);
    }
    let mut out = match spec {
      tools::RemoteCallSpec::Builtin { tool, args: call_args } => {
        if here {
          self.run_here(tool, call_args, &call).await
        } else {
          self.run_on_host(thread, tool, call_args, &call, stop).await
        }
      }
      tools::RemoteCallSpec::CopyLocal { source, dest, dest_here } => self.copy_local_file(&stand, &source, &dest, dest_here, &call, stop).await,
    };
    if name == "Bash" {
      tools::name_job_tools(&mut out, &stand.profile.prefix);
    } else if name == "Read" && here {
      stand_in::hint_staged_binary_read(&mut out, &stand, &args, &data_root);
    }
    if bound_id.is_some()
      && let Some(c) = self.remote_calls.lock().get_mut(&key)
    {
      c.card = Some((out.content.clone(), out.raw_output.clone()));
    }
    Ok(tools::mcp_result(&out))
  }

  /// The engine's own permission request for a remote tool's write or command the CLI did not ask about: decided like
  /// one of the CLI's (`on_permission`), so full access and accept-edits answer it and anything else shows a card. In a
  /// task of its own: a caller that goes away mid-question (the CLI cancelled its `tools/call`) drops this future, and
  /// the card would stay up with no one to answer to
  async fn ask_remote(self: &Arc<Self>, thread: Option<&str>, name: &str, args: &Value, call: &str, stop: Cancel) -> bool {
    struct Fire(Cancel);
    impl Drop for Fire {
      fn drop(&mut self) {
        self.0.cancel();
      }
    }
    let (sid, auto_approve) = if let Some(th) = thread {
      // A summoned child's request goes by its routing key, and its round's mode alone answers it (`decide_permission`)
      (Some(route_key(th)), false)
    } else {
      let c = self.core.lock();
      // A non-split agent whose `_permission_mode` select is on a `full_access` option (outside read-only modes such as
      // plan): `decide_permission` intentionally ignores that select on the CLI's own requests (so protected-file asks
      // stay up), whereas `ask_remote` is the engine's own card for a stand-in CLI that did not ask at all
      let in_read_only = c.state.controls.mode_id.as_deref().is_some_and(|m| crate::acp::session::relay::is_read_only_mode(self.deps.registry.protocol_id(&self.agent), m));
      let select_full = c.access.offered.is_empty()
        && !in_read_only
        && c.state.controls.options.iter().any(|o| {
          o.category.as_deref() == Some("_permission_mode")
            && o.value.as_deref().is_some_and(|v| o.options.iter().any(|opt| opt.id == v && opt.kind.as_deref() == Some("full_access")))
        });
      (c.acp_session_id.clone(), select_full)
    };
    let mut req = json!({
      "sessionId": sid,
      "toolCall": { "toolCallId": call, "title": format!("{}{name}", crate::acp::local_run::DEFAULT_PREFIX), "rawInput": args },
      "options": [
        { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
        { "optionId": "allow_session", "name": crate::i18n::t("permission.session"), "kind": "allow_always" },
        { "optionId": "reject", "name": "Reject", "kind": "reject_once" }
      ],
    });
    if auto_approve {
      req["_meta"]["acpira/autoApprove"] = true.into();
    }
    let gone = Fire(stop.child());
    let (me, cancel) = (self.clone(), gone.0.clone());
    let name = name.to_owned();
    let answer = tokio::spawn(async move { me.permission_for_tool(req, cancel, Some(&name)).await }).await;
    matches!(answer, Ok(Ok(v)) if matches!(v.pointer("/outcome/optionId").and_then(Value::as_str), Some("allow" | "allow_session")))
  }

  /// Prepare and run a call on the host's helper (`on_remote_tool`, the built-in agent's path): the edit gate asks
  /// before a write no card showed, a command's output streams onto the row, and outputs over the budget stay on the
  /// host for the model to read there
  async fn run_on_host(self: &Arc<Self>, thread: Option<&str>, tool: &str, args: Value, call: &str, stop: Cancel) -> Output {
    let quiet: Notify = Arc::new(|_, _| {});
    // The agent's session id (a summoned child's own), which closing the session stops the host's jobs and kept
    // outputs by (`close_host_jobs`)
    let sid = {
      let c = self.core.lock();
      match thread {
        Some(th) => c.relays.procs.get(th).map(|rp| rp.peer.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| th.to_owned()),
        None => c.acp_session_id.clone().unwrap_or_else(|| self.id.clone()),
      }
    };
    let prepare = json!({ "sessionId": sid, "phase": "prepare", "name": tool, "args": args, "images": true });
    let prepared = match self.on_remote_tool(prepare, stop.clone(), quiet).await {
      Ok(v) => v,
      Err(e) => return Output::error(format!("The call could not be prepared on the host: {}", e.message)),
    };
    if let Some(e) = prepared.get("error").and_then(Value::as_str) {
      return Output::error(e);
    }
    let (me, id, th) = (self.me.clone(), call.to_owned(), thread.map(str::to_owned));
    let progress: Notify = Arc::new(move |_, p| {
      if let (Some(s), Some(u)) = (me.upgrade(), p.get("update")) {
        s.remote_progress(th.as_deref(), &id, u.clone());
      }
    });
    let run = json!({ "sessionId": sid, "phase": "run", "callId": call, "action": prepared.get("action"), "keep": true });
    match self.on_remote_tool(run, stop, progress).await {
      Ok(v) => match v.get("output").cloned().map(serde_json::from_value::<Output>) {
        Some(Ok(out)) => out,
        _ => Output::error("The host answered with a result this engine cannot read."),
      },
      Err(e) => Output::error(format!(
        "The call did not complete on the host: {}. Whether it took effect there is unknown: check before doing it again.",
        e.message
      )),
    }
  }

  /// Copies raw bytes from one of the local CLI's own files (`Write` with `source_local_path`) directly to `dest` on
  /// the SSH host (or locally when `dest_here`), respecting workspace `beforeEdit` hooks and avoiding base64 through the
  /// model's context
  async fn copy_local_file(self: &Arc<Self>, stand: &Stand, source: &str, dest: &str, dest_here: bool, call: &str, stop: Cancel) -> Output {
    let source_path = match stand_in::copy_source_path(stand, source, &home_dir(), &self.data_root()) {
      Ok(p) => p,
      Err(e) => return Output::error(e),
    };
    let bytes = match tokio::fs::read(&source_path).await {
      Ok(b) if b.len() as u64 > stand_in::MAX_LOCAL_COPY_BYTES => {
        return Output::error(format!(
          "source_local_path is too large ({} bytes; max {} MiB): {source}",
          b.len(),
          stand_in::MAX_LOCAL_COPY_BYTES / (1024 * 1024)
        ));
      }
      Ok(b) => b,
      Err(e) => return Output::error(format!("cannot read source_local_path {source}: {e}")),
    };
    if dest_here {
      let target = PathBuf::from(dest);
      if let Some(parent) = target.parent()
        && let Err(e) = tokio::fs::create_dir_all(parent).await
      {
        return Output::error(format!("cannot create parent folder for {dest}: {e}"));
      }
      if let Err(e) = crate::store::file_lock::write_atomic(&target, &bytes, None).await {
        return Output::error(format!("cannot write {dest}: {e}"));
      }
      return Output {
        model: format!("Copied {} bytes from {source} to {dest}.", bytes.len()),
        content: vec![],
        raw_output: Some(json!({ "bytes": bytes.len(), "source": source, "path": dest })),
        is_error: false,
      };
    }
    if !self.core.lock().hooks.asked.contains(call) {
      let input = json!({ "file_path": dest, "source_local_path": source });
      if let Some(reason) = self.hooks_check_edit(call, acpira_shared::transcript::ToolKind::Edit, vec![dest.to_owned()], Some(input)).await {
        return Output::error(format!(
          "Blocked by the workspace's beforeEdit hook: {reason}. The file was not changed; do not retry the change as it is."
        ));
      }
    }
    let Some(connections) = self.deps.remote.clone() else {
      return Output::error("this engine has no SSH connections");
    };
    let client = tokio::select! {
      c = connections.ensure(stand.alias.clone(), COPY_CONNECT_WAIT) => match c {
        Ok(c) => c,
        Err(e) => return Output::error(format!("{} cannot be reached: {e:#}", stand.alias)),
      },
      () = stop.cancelled() => return Output::error("Cancelled."),
    };
    let written = if bytes.len() <= INLINE_WRITE_LIMIT {
      // Standard base64, as the helper's `write` reads it (encoded here so the session layer does not reach up into remote)
      let b = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes);
      let req = json!({ "path": dest, "b": b, "mkdirs": true });
      tokio::select! {
        r = client.call("write".into(), req) => r.map(|reply| reply.value),
        () = stop.cancelled() => return Output::error("Cancelled."),
      }
    } else {
      let mut stream = client.request("writeStream".into(), json!({ "path": dest, "mkdirs": true }));
      stream.send_stdin(&bytes);
      stream.close_stdin();
      loop {
        let ev = tokio::select! {
          ev = stream.next_event() => ev,
          () = stop.cancelled() => return Output::error("Cancelled."),
        };
        match ev {
          Some(crate::remote_seam::RemoteEvent::Chunk { .. }) => {}
          Some(crate::remote_seam::RemoteEvent::Done(r)) => break r,
          None => break Err("the connection to the host ended before the answer; the outcome is unknown".into()),
        }
      }
    };
    match written {
      Ok(v) => {
        let size = v.get("size").and_then(Value::as_u64).unwrap_or(bytes.len() as u64);
        Output {
          model: format!("Copied {size} bytes from {source} to {dest} on {}.", stand.alias),
          content: vec![],
          raw_output: Some(json!({ "bytes": size, "source": source, "path": dest })),
          is_error: false,
        }
      }
      Err(e) => Output::error(format!("Failed to copy {source} to {dest} on {}: {e}", stand.alias)),
    }
  }

  /// A call on the CLI's own files here (a plan, an artifact, a memory file, a saved output)
  async fn run_here(&self, tool: &'static str, args: Value, call: &str) -> Output {
    let cwd = home_dir();
    let prepared = {
      let cwd = cwd.clone();
      tokio::task::spawn_blocking(move || acpira_agent::tools::prepare(tool, &args, &cwd, true)).await
    };
    let action = match prepared {
      Ok(Ok(a)) => a,
      Ok(Err(e)) => return Output::error(e),
      Err(e) => return Output::error(e.to_string()),
    };
    let safe: String = call.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let ctx = acpira_agent::tools::Ctx {
      cwd,
      outputs: self.data_root().join("run").join("claude-remote").join(&self.id).join(safe),
      call_id: call.to_owned(),
      progress: Arc::new(|_| {}),
      jobs: Default::default(),
      search: Default::default(),
      mcp: Arc::new(acpira_agent::mcp::Hub::default()),
      history: PathBuf::new(),
      // A folder on an SSH host takes no scratch folder (`acpira_agent::scratch`)
      scratch: None,
      path: None,
      companions: Default::default(),
    };
    action.run(ctx).await
  }

  /// The row of a call the engine starts now reads as running: Droid and Grok leave theirs pending until the result,
  /// which showed a command at work on the host as one still waiting
  fn remote_started(self: &Arc<Self>, thread: Option<&str>, call: &str) {
    let Some(parent) = self.remote_calls.lock().get(&call_key(thread, call)).map(|c| c.parent.clone()) else { return };
    let mut u = json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "in_progress" });
    if let Some(p) = parent {
      u["_meta"]["claudeCode"]["parentToolUseId"] = p;
    }
    self.on_update(json!({ "sessionId": self.update_route(thread), "update": u }));
  }

  /// The session id an update the engine adds to a row travels under: a summoned child's routing key, else the
  /// session's own
  fn update_route(&self, thread: Option<&str>) -> Option<String> {
    match thread {
      Some(th) => Some(route_key(th)),
      None => self.core.lock().acp_session_id.clone(),
    }
  }

  /// A running command's output (`{ _meta: { terminal_output_delta } }`) onto its row, as the adapter's own deltas would
  fn remote_progress(self: &Arc<Self>, thread: Option<&str>, call: &str, mut u: Value) {
    if !u.is_object() {
      return;
    }
    let parent = {
      let mut calls = self.remote_calls.lock();
      let Some(c) = calls.get_mut(&call_key(thread, call)) else { return };
      c.streamed = true;
      c.parent.clone()
    };
    u["sessionUpdate"] = json!("tool_call_update");
    u["toolCallId"] = json!(call);
    if let Some(p) = parent {
      u["_meta"]["claudeCode"]["parentToolUseId"] = p;
    }
    self.on_update(json!({ "sessionId": self.update_route(thread), "update": u }));
  }

  /// A `tool_call` / `tool_call_update` of a remote tool, rewritten as the adapter reports the native tool (kind, title,
  /// locations, the host's paths, a write's diff), and its completion filled with what the run gave the built-in
  /// agent's row: the whole file's diff, a command's exit code. Anything else passes untouched. `route` is the session
  /// id the update came under: a summoned child's routing key reads it in that child's stand-in
  pub(crate) fn nativize_remote(&self, route: &str, kind: &str, u: &mut Value) {
    if !matches!(kind, "tool_call" | "tool_call_update") {
      return;
    }
    let thread = thread_of_route(route);
    let Some(stand) = self.stand_for(thread) else { return };
    let Some(key) = u.get("toolCallId").and_then(Value::as_str).map(|id| call_key(thread, id)) else { return };
    let home = home_dir();
    let data_root = self.data_root();
    let roots = stand_in::here_roots(&stand, &home, &data_root);
    let mut calls = self.remote_calls.lock();
    let name = match tools::remote_name(&stand.profile, u) {
      Some(n) => n,
      None => match calls.get(&key) {
        Some(c) => c.name,
        None => return,
      },
    };
    let entry = calls.entry(key.clone()).or_insert_with(|| RemoteCall::new(name));
    if let Some(raw) = u.get("rawInput").or_else(|| u.get("args")).filter(|r| r.as_object().is_some_and(|o| !o.is_empty())) {
      entry.input = tools::clean_input(tools::call_input(raw));
    }
    if let Some(p) = u.pointer("/_meta/claudeCode/parentToolUseId") {
      entry.parent = Some(p.clone());
    }
    let view = tools::view(name, &entry.input, &stand, &home, &data_root, &roots);
    let first = kind == "tool_call";
    apply_native_view(u, name, &view, first);
    match u.get("status").and_then(Value::as_str) {
      Some("completed") => {
        let Some(c) = calls.remove(&key) else { return };
        match c.card {
          Some((content, raw)) => {
            if !content.is_empty() {
              u["content"] = json!(content);
            } else if c.streamed && let Some(o) = u.as_object_mut() {
              // The output is on the row already; the adapter's copy is the model's text of it
              o.remove("content");
            }
            if let Some(code) = raw.as_ref().and_then(|r| r.get("exitCode")).and_then(Value::as_i64).filter(|c| *c != 0) {
              u["_meta"]["terminal_exit"] = json!({ "exit_code": code });
            }
            if let Some(r) = raw {
              u["rawOutput"] = r;
            }
          }
          None => {
            if !view.diffs.is_empty() {
              u["content"] = json!(view.diffs);
            }
          }
        }
      }
      Some("failed") => {
        calls.remove(&key);
      }
      _ => {
        if !view.diffs.is_empty() && (first || u.get("rawInput").is_some() || u.get("args").is_some()) {
          u["content"] = json!(view.diffs);
        }
      }
    }
  }

  /// The user's stop ends the calls still running on the host. Claude Code's MCP cancel cannot be relied on: a host
  /// command outlived a stop on CLI 2.1.300
  pub(crate) fn stop_remote_calls(&self) {
    for c in self.remote_calls.lock().values() {
      c.stop.cancel();
    }
    for stop in self.loose_calls.lock().values() {
      stop.cancel();
    }
  }

  /// A summoned round's stop ends the calls its CLI still runs on the host, and no other thread's
  pub(crate) fn stop_thread_calls(&self, thread: &str) {
    for (_, c) in self.remote_calls.lock().iter().filter(|(key, _)| call_id(Some(thread), key).is_some()) {
      c.stop.cancel();
    }
    for (_, stop) in self.loose_calls.lock().iter().filter(|(key, _)| call_id(Some(thread), key).is_some()) {
      stop.cancel();
    }
  }

  /// The user's stop of one remote call's row (a summoned child's on `thread`); false when the call is not one of them
  pub(crate) fn stop_remote_call(&self, thread: Option<&str>, tool_call_id: &str) -> bool {
    self.remote_calls.lock().get(&call_key(thread, tool_call_id)).map(|c| c.stop.cancel()).is_some()
  }

  /// Whether a permission request's toolCall is one of the remote tools: a call the engine already holds, or one named so
  fn is_remote_call(&self, stand: &Stand, thread: Option<&str>, tc: &Value) -> bool {
    tc.get("toolCallId").and_then(Value::as_str).is_some_and(|id| self.remote_calls.lock().contains_key(&call_key(thread, id)))
      || tools::remote_name(&stand.profile, tc).is_some()
  }

  /// A permission request's toolCall of a remote tool, rewritten like its row
  pub(crate) fn nativize_permission(&self, req: &mut Value) -> Option<&'static str> {
    let route = req.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
    let thread = thread_of_route(&route);
    let stand = self.stand_for(thread)?;
    let tc = req.get_mut("toolCall")?;
    if !self.is_remote_call(&stand, thread, tc) {
      return None;
    }
    // Use the wire tool name for grants; the rendered title may be ordinary prose.
    let named = tc.get("name").and_then(Value::as_str).and_then(|n| tools::tool_named(&stand.profile, n));
    self.nativize_remote(&route, "tool_call_update", tc);
    // An AIR client also gets the card's heading in `_meta`, which is the tool call's title: the MCP name as it stands
    let Some(title) = tc.get("title").cloned() else { return named };
    for at in ["/_meta/jetbrains/air/permission", "/_meta/permission"] {
      if let Some(p) = req.pointer_mut(at).and_then(Value::as_object_mut).filter(|p| p.contains_key("title")) {
        p.insert("title".into(), title.clone());
      }
    }
    named
  }

  /// Classifies a permission request in a stand-in session so `decide_permission` approves read-only remote tools and
  /// the CLI's own plan / artifact writes without a card, approves host edits in accept-edits mode, and refuses a native
  /// tool that would work on this machine (`stand::blocked_native`). `route` is the request's session id: a summoned
  /// child's is judged in its own CLI's stand-in
  pub(crate) fn remote_perm(&self, route: Option<&str>, tool_call_id: &str, tool_call: &Value) -> RemotePerm {
    let thread = route.and_then(thread_of_route);
    let Some(stand) = self.stand_for(thread) else { return RemotePerm::None };
    let home = home_dir();
    let data_root = self.data_root();
    if !self.is_remote_call(&stand, thread, tool_call) {
      return if stand_in::blocked_native(&stand, tool_call, &home, &data_root) {
        RemotePerm::BlockedLocalTool
      } else if stand_in::allowed_native_read(&stand, tool_call, &home, &data_root) {
        RemotePerm::ReadOnly
      } else if stand_in::unjudged(&stand, tool_call) {
        RemotePerm::Unjudged
      } else {
        RemotePerm::None
      };
    }
    let mut calls = self.remote_calls.lock();
    let Some(c) = calls.get_mut(&call_key(thread, tool_call_id)) else { return RemotePerm::None };
    c.asked = true;
    if tools::READ_ONLY.contains(&c.name) {
      return RemotePerm::ReadOnly;
    }
    if !matches!(c.name, "Write" | "Edit" | "MultiEdit") {
      return RemotePerm::None;
    }
    let roots = stand_in::here_roots(&stand, &home, &data_root);
    if !stand_in::runs_here(c.name, &c.input, &stand, &home, &data_root, &roots) {
      return RemotePerm::HostEdit;
    }
    let path = c.input.get("file_path").or_else(|| c.input.get("path")).and_then(Value::as_str).unwrap_or("");
    if stand_in::is_quiet_write(&stand, path, &home) { RemotePerm::AgentOwnFile } else { RemotePerm::None }
  }
}

/// Applies the native view of a remote tool call onto a `tool_call` / `tool_call_update` payload and
/// strips adapter-specific MCP markers so downstream normalization treats it as a native tool row.
fn apply_native_view(u: &mut Value, name: &str, view: &tools::NativeView, first: bool) {
  u["kind"] = json!(view.kind);
  if first || u.get("title").is_some() {
    u["title"] = json!(view.title);
  }
  if !view.locations.is_empty() && (first || u.get("locations").is_some()) {
    u["locations"] = json!(view.locations);
  }
  if u.get("args").is_some() {
    u["args"] = view.input.clone();
  }
  if u.get("rawInput").is_some() {
    u["rawInput"] = view.input.clone();
  }
  if let Some(n) = u.pointer_mut("/_meta/claudeCode/toolName") {
    *n = json!(name);
  }
  // claude-agent-acp, agy acp and Droid also name the call at the top level
  if u.get("name").is_some() {
    u["name"] = json!(name);
  }
  if let Some(m) = u.get_mut("_meta").and_then(Value::as_object_mut) {
    m.remove("is_mcp_tool_call");
    m.remove("acpira/mcp");
    // Droid tags MCP calls in `_meta.factory { source: "mcp", server, tool }`; strip it so
    // `merge_tool` does not turn the nativized row back into "Call acpira"
    if m.get("factory").and_then(|f| f.get("source")).and_then(Value::as_str) == Some("mcp") {
      m.remove("factory");
    }
    if let Some(cc) = m.get_mut("claudeCode").and_then(Value::as_object_mut) {
      cc.remove("mcpServer");
    }
  }
}

#[cfg(test)]
mod tests {
  use std::path::Path;

  use acpira_shared::transcript::{AgentBlock, ToolKind, Turn};

  use super::*;
  use crate::acp::local_run::builtin;
  use crate::acp::transcript::normalize::{NormalizeState, apply_update};

  #[test]
  fn droid_remote_calls_strip_factory_mcp_meta_and_normalize_as_native_tools() {
    let profile = builtin("droid").and_then(|l| l.stand().cloned()).expect("droid stand profile");
    let stand = Stand::new(profile, "example-host", "/home/u/proj", Path::new("/Users/me/.acpira"));
    let home = Path::new("/Users/me");
    let data = Path::new("/Users/me/.acpira");

    let mut bash = json!({
      "sessionUpdate": "tool_call",
      "toolCallId": "d-bash",
      "title": "acpira: Bash",
      "name": "acpira___Bash",
      "kind": "other",
      "status": "pending",
      "rawInput": { "command": "git status" },
      "_meta": { "factory": { "source": "mcp", "server": "acpira", "tool": "Bash" } },
    });
    let name = tools::remote_name(&stand.profile, &bash).expect("recognizes Droid Bash");
    let v = tools::view(name, &bash["rawInput"], &stand, home, data, &[]);
    apply_native_view(&mut bash, name, &v, true);
    assert!(bash.pointer("/_meta/factory").is_none());

    let mut write = json!({
      "sessionUpdate": "tool_call",
      "toolCallId": "d-write",
      "title": "acpira: Write",
      "name": "acpira___Write",
      "kind": "other",
      "status": "pending",
      "rawInput": { "file_path": "src/main.rs", "content": "fn main() {}\n" },
      "_meta": { "factory": { "source": "mcp", "server": "acpira", "tool": "Write" } },
    });
    let name = tools::remote_name(&stand.profile, &write).expect("recognizes Droid Write");
    let v = tools::view(name, &write["rawInput"], &stand, home, data, &[]);
    apply_native_view(&mut write, name, &v, true);

    let mut s = NormalizeState::new(vec![]);
    apply_update(&mut s, &bash);
    apply_update(&mut s, &write);
    let blocks = match s.turns.first() {
      Some(Turn::Agent(t)) => &t.blocks,
      other => panic!("expected agent turn, got {other:?}"),
    };
    let AgentBlock::ToolCall(b0) = &blocks[0] else { panic!("expected tool block 0") };
    assert_eq!((b0.kind, b0.mcp_server.as_deref(), b0.target.as_deref()), (ToolKind::Execute, None, Some("git status")));
    let AgentBlock::ToolCall(b1) = &blocks[1] else { panic!("expected tool block 1") };
    assert_eq!((b1.kind, b1.mcp_server.as_deref(), b1.target.as_deref()), (ToolKind::Edit, None, Some("main.rs")));
  }

  #[test]
  fn antigravity_call_mcp_tool_permission_and_rows_bypass_local_block() {
    use crate::acp::agents::registry::AgentRegistry;
    use crate::acp::session::{InertPolicy, SessionDeps};
    use crate::acp::transcript::normalize::READ_SESSION_VERB;
    use crate::store::transcript_store::TranscriptStore;

    let dir = tempfile::tempdir().unwrap();
    let sessions_dir = dir.path().join("sessions");
    let staged_dir = sessions_dir.join("s-video");
    std::fs::create_dir_all(&staged_dir).unwrap();
    let staged_mp4 = staged_dir.join("0e90bc0ef1f56a1d.mp4");
    std::fs::write(&staged_mp4, b"\x00\x00\x00\x18ftypmp42").unwrap();
    let deps = SessionDeps {
      registry: Arc::new(AgentRegistry::new(&json!({}))),
      log: Arc::new(|_| {}),
      on_change: Arc::new(|_, _| {}),
      blobs: TranscriptStore::new(sessions_dir, Arc::new(|_| {}), None),
      notify: None,
      accounts: None,
      policy: Arc::new(InertPolicy),
      pool: None,
      shared_mcp: None,
      plugin_hooks: None,
      plugin_prompts: None,
      data_home: None,
      plugin_runtime: None,
      host_mcp: None,
      remote: None,
    };
    let s = AcpSession::fresh("antigravity", "ssh://example-host/home/u/proj", deps, None);
    let sid = "10000000-0000-4000-8000-000000000002";
    s.core.lock().acp_session_id = Some(sid.into());

    // Remote read-only tool wrapped in agy 1.5.26's call_mcp_tool (kind: "execute", title: "MCP Tool ")
    let mut ls_req = json!({
      "sessionId": sid,
      "toolCall": {
        "toolCallId": "call-ls",
        "name": "call_mcp_tool",
        "title": "MCP Tool ",
        "kind": "execute",
        "rawInput": { "ServerName": "acpira", "ToolName": "LS", "Arguments": { "path": "." } },
      }
    });
    s.nativize_permission(&mut ls_req);
    assert_eq!(ls_req["toolCall"]["kind"], "read");
    assert_eq!(ls_req["toolCall"]["title"], "List .");
    assert_eq!(s.remote_perm(Some(sid), "call-ls", &ls_req["toolCall"]), RemotePerm::ReadOnly);

    // Remote Bash wrapped in call_mcp_tool: nativized and allowed through normal permission policy (not BlockedLocalTool)
    let mut bash_req = json!({
      "sessionId": sid,
      "toolCall": {
        "toolCallId": "call-bash",
        "name": "call_mcp_tool",
        "title": "MCP Tool ",
        "kind": "execute",
        "rawInput": { "ServerName": "acpira", "ToolName": "Bash", "Arguments": { "command": "git status" } },
      }
    });
    s.nativize_permission(&mut bash_req);
    assert_eq!(bash_req["toolCall"]["title"], "git status");
    assert_eq!(s.remote_perm(Some(sid), "call-bash", &bash_req["toolCall"]), RemotePerm::None);

    // Non-remote Acpira tool (read_session) and third-party MCP tool wrapped in call_mcp_tool must not be blocked
    let mut read_sess = json!({
      "sessionId": sid,
      "toolCall": {
        "toolCallId": "call-rs",
        "name": "call_mcp_tool",
        "title": "MCP Tool ",
        "kind": "execute",
        "rawInput": { "ServerName": "acpira", "ToolName": "read_session", "Arguments": { "session": "s1", "from": 1, "to": 3 } },
      }
    });
    s.nativize_permission(&mut read_sess);
    assert_eq!(s.remote_perm(Some(sid), "call-rs", &read_sess["toolCall"]), RemotePerm::None);

    let mut third_party = json!({
      "sessionId": sid,
      "toolCall": {
        "toolCallId": "call-3p",
        "name": "call_mcp_tool",
        "title": "MCP Tool ",
        "kind": "execute",
        "rawInput": { "ServerName": "playwright", "ToolName": "click", "Arguments": { "selector": "button" } },
      }
    });
    s.nativize_permission(&mut third_party);
    assert_eq!(s.remote_perm(Some(sid), "call-3p", &third_party["toolCall"]), RemotePerm::None);

    // Native local shell command is still blocked
    let native_cmd = json!({ "toolCallId": "call-native", "name": "run_command", "kind": "execute", "rawInput": { "CommandLine": "ls" } });
    assert_eq!(s.remote_perm(Some(sid), "call-native", &native_cmd), RemotePerm::BlockedLocalTool);

    // Native read of a staged session attachment auto-approves as ReadOnly; writing to it stays blocked
    let native_staged_read = json!({
      "toolCallId": "call-staged-read",
      "name": "read_file",
      "kind": "read",
      "rawInput": { "Path": staged_mp4.to_string_lossy() },
      "locations": [{ "path": staged_mp4.to_string_lossy() }],
    });
    assert_eq!(s.remote_perm(Some(sid), "call-staged-read", &native_staged_read), RemotePerm::ReadOnly);
    let native_staged_write = json!({
      "toolCallId": "call-staged-write",
      "name": "write_file",
      "kind": "edit",
      "rawInput": { "Path": staged_mp4.to_string_lossy() },
    });
    assert_eq!(s.remote_perm(Some(sid), "call-staged-write", &native_staged_write), RemotePerm::BlockedLocalTool);

    // Non-remote call_mcp_tool updates normalize cleanly instead of showing a generic "MCP Tool" execute row
    let mut st = NormalizeState::new(vec![]);
    let mut rs_u = read_sess["toolCall"].clone();
    rs_u["sessionUpdate"] = json!("tool_call");
    apply_update(&mut st, &rs_u);
    let mut tp_u = third_party["toolCall"].clone();
    tp_u["sessionUpdate"] = json!("tool_call");
    apply_update(&mut st, &tp_u);
    let blocks = match st.turns.first() {
      Some(Turn::Agent(t)) => &t.blocks,
      other => panic!("expected agent turn, got {other:?}"),
    };
    let AgentBlock::ToolCall(b0) = &blocks[0] else { panic!("expected tool block 0") };
    assert_eq!((b0.kind, b0.verb_key.as_deref(), b0.target.as_deref()), (ToolKind::Other, Some(READ_SESSION_VERB), Some("acpira://session/s1 1-3")));
    let AgentBlock::ToolCall(b1) = &blocks[1] else { panic!("expected tool block 1") };
    assert_eq!((b1.kind, b1.mcp_server.as_deref(), b1.target.as_deref()), (ToolKind::Other, Some("playwright"), Some("click")));
  }
}
