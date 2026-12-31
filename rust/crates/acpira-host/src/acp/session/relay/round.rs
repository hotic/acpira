//! One round on a thread: connecting its process and native session (resumed, never silently a new one), the prompt
//! with what it hands over, and the follow-ups a child's own rounds hold it for

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use acpira_shared::subagents::RelayMode;
use acpira_shared::transcript::{Draft, SessionStatus};

use super::controls::{current_mode, relay_approval, relay_controls, relay_mode, running_controls, sidekick_unbound, stuck_in_bypass};
use super::steer::GuidanceRx;
use super::texts::{BriefExtras, change_note, compose_brief_with, round_edits, short, wake_text};
use super::{HostRun, MAX_WAKES, NOTE_FILES, Owed, PACK_NAME, RelayHandlers, RelayProc, Round, Starting, next_relay_proc_id, route_key};
use crate::acp::session::attachments::{prepare_prompt, prompt_caps_of};
use crate::acp::session::turn_usage::prompt_usage_of;
use crate::acp::session::updates::current_turn_index;
use crate::acp::session::{AcpSession, Core};
use crate::acp::transcript::normalize::runtime_info_of;
use crate::acp::transcript::subagent_tree::RouteCtx;
use crate::acp::transport::process::{AgentProcess, ClientHandlers};
use crate::acp::vendors::droid_usage;
use crate::handoff::{self, Level};

impl AcpSession {
  /// Run one round: connect the thread (spawn, then resume or create its native session), send the brief, wait for the
  /// prompt's answer. Answers the stop reason; the setup notes the caller should hear (a model the CLI lacks …) stay
  /// with the node, so a later read of the round says them too
  pub(super) async fn relay_round(self: Arc<Self>, r: &Round, starting: Starting, input: GuidanceRx) -> Result<String> {
    let mut notes = vec![];
    let Some((proc, sid, (model, effort))) = self.relay_connect(r, &mut notes, starting).await? else {
      return Ok("cancelled".into());
    };
    for n in &notes {
      self.log(&format!("relay {}: {n}", short(&r.thread)));
    }
    {
      let mut c = self.core.lock();
      if c.relays.closed {
        return Err(anyhow!("the session closed"));
      }
      if !notes.is_empty() {
        c.relays.notes.insert(r.node.clone(), notes);
      }
      let turn_index = current_turn_index(&c);
      let Core { tree, state, .. } = &mut *c;
      tree.relay_bind(&r.node, &route_key(&r.thread), &sid, &mut RouteCtx { turn_index, root_turns: &mut state.turns });
      tree.relay_set_controls(&r.node, model, effort);
      // Cancelled while connecting: the prompt never goes out
      let cancelled = r.cancel.is_cancelled() || tree.relay_cancel_requested(&r.node);
      self.touch(&mut c);
      if cancelled {
        return Ok("cancelled".into());
      }
    }
    self.core.lock().relays.follow_ups.remove(&r.thread);
    // The work tree before the prompt: a round that runs commands is told what changed meanwhile, not only what its
    // edit rows name. Both snapshot and handoff pack abort immediately on cancel so a stop never waits on git work
    let folder = [PathBuf::from(self.hook_folder())];
    let watch = r.hooks.as_ref().map_or(folder.as_slice(), |cfg| cfg.watch.as_slice());
    let (host, before) = tokio::select! {
      biased;
      _ = r.cancel.cancelled() => return Ok("cancelled".into()),
      res = async {
        let host = self.hook_host().await;
        let before = match &host {
          Some(h) if watch.len() > 1 || h.in_work_tree(&watch[0]).await => Some(h.snapshot(watch).await),
          _ => None,
        };
        (host, before)
      } => res,
    };
    let (blocks, handed) = tokio::select! {
      biased;
      _ = r.cancel.cancelled() => return Ok("cancelled".into()),
      res = self.relay_blocks(r, &proc) => res,
    };
    if r.cancel.is_cancelled() || self.core.lock().tree.relay_cancel_requested(&r.node) {
      return Ok("cancelled".into());
    }
    if let Some(n) = handed {
      self.core.lock().relays.notes.entry(r.node.clone()).or_default().push(n);
    }
    let max_rounds = r.hooks.as_ref().map_or(2, |cfg| cfg.relay_rounds);
    let mut gate_round = 0;
    let (mut blocks, mut input) = (blocks, input);
    let (end, note) = loop {
      let end = match self.relay_prompt(&proc, &sid, r, blocks, input).await {
        Ok(stop) => self.relay_follow_ups(&proc, &sid, r, stop).await,
        Err(e) => Err(e),
      };
      // A stopped or failed attempt can still have written files. Keep the original baseline across corrections.
      let (edits, anywhere) = round_edits(self.core.lock().tree.relay_turns(&r.node).unwrap_or(&[]));
      let changed = match (&host, &before) {
        (Some(h), Some(b)) if anywhere => Some(h.changes(watch, b).await.1),
        (_, Some(_)) => Some(vec![]),
        _ => None,
      };
      let clean = edits.is_empty() && changed.as_ref().is_none_or(|c| c.is_empty());
      let note = (r.mode != RelayMode::Consult || !clean).then(|| change_note(&self.cwd, &edits, anywhere, changed.as_deref()));
      let Ok(stop) = &end else { break (end, note) };
      let stopped = |c: &Core| {
        r.cancel.is_cancelled() || c.relays.closed || c.status == SessionStatus::Closed
          || c.tree.relay_cancel_requested(&r.node) || c.tree.is_terminal_node(&r.node)
      };
      if stop != "end_turn" || stopped(&self.core.lock()) {
        break (end, note);
      }
      let gate = tokio::select! {
        biased;
        _ = r.cancel.cancelled() => break (Ok("cancelled".into()), note),
        gate = self.relay_after(r, host.as_ref(), gate_round, stop, &edits, changed.as_deref().unwrap_or_default()) => gate,
      };
      let mut c = self.core.lock();
      if stopped(&c) {
        break (Ok("cancelled".into()), note);
      }
      if gate.reasons.is_empty() {
        if !gate.notes.is_empty() {
          c.relays.notes.entry(r.node.clone()).or_default().extend(gate.notes);
        }
        break (end, note);
      }
      let reasons = gate.reasons.join("\n\n");
      if gate_round >= max_rounds {
        let warning = format!("Warning: afterRelay still blocked after {gate_round} correction(s): {reasons}");
        c.relays.notes.entry(r.node.clone()).or_default().push(warning);
        break (end, note);
      }
      gate_round += 1;
      let text = format!("The afterRelay check requested a correction. Address these findings within the original scope and reply again.\n\n{reasons}");
      c.tree.relay_follow_up(&r.node, &text);
      input = c.relays.open_input(&r.node);
      blocks = vec![json!({ "type": "text", "text": text })];
      self.touch(&mut c);
    };
    // Whatever this thread sent off and has not had by now goes unread: its round is over
    let mut c = self.core.lock();
    if let Some(note) = note {
      c.relays.notes.entry(r.node.clone()).or_default().push(note);
    }
    c.relays.follow_ups.remove(&r.thread);
    for o in c.relays.ledger.iter_mut().filter(|o| o.owner.as_deref() == Some(r.thread.as_str())) {
      if matches!(o.state, Owed::Running | Owed::Unread) {
        o.state = Owed::Void;
      }
    }
    end
  }

  /// One session/prompt of the round; its token tally goes on the turn it closes in the node's transcript
  async fn relay_prompt(&self, proc: &AgentProcess, sid: &str, r: &Round, blocks: Vec<Value>, input: GuidanceRx) -> Result<String> {
    if r.cancel.is_cancelled() || {
      let c = self.core.lock();
      c.relays.closed || c.tree.relay_cancel_requested(&r.node)
    } {
      return Ok("cancelled".into());
    }
    let mut params = json!({ "sessionId": sid, "prompt": blocks });
    // Keep the settings the round selected its model against, even if another sender has started a lead turn.
    if r.persona.agent == crate::acp::agents::registry::SELF_AGENT_ID {
      params["_meta"][acpira_agent::acp::CLIENT_SETTINGS_META] = json!(r.settings_from);
      // A source can be switched off between roster lookup and the prompt, including on a reused thread.
      if let Some(pick) = &r.persona.model {
        params["_meta"][acpira_agent::acp::REQUIRED_MODEL_META] = json!(pick);
      }
    }
    let baseline = match &proc.droid_sessions {
      Some(dir) => {
        let baseline = droid_usage::Baseline::capture(dir.clone(), sid.to_owned()).await;
        let c = self.core.lock();
        if r.cancel.is_cancelled() || c.relays.closed || c.tree.relay_cancel_requested(&r.node) {
          return Ok("cancelled".into());
        }
        baseline
      }
      None => None,
    };
    let answer = self.relay_prompt_with_guidance(proc, sid, r, params, input).await?;
    let usage = prompt_usage_of(&answer, baseline).await;
    {
      let mut c = self.core.lock();
      c.tree.relay_turn_usage(&r.node, usage);
      self.touch(&mut c);
    }
    Ok(answer.get("stopReason").and_then(Value::as_str).unwrap_or("end_turn").to_owned())
  }

  /// The round's prompt: its brief, then what it hands over of the caller's changes. A thread's first handover is the
  /// whole pack, staged like a dropped text file (an embedded resource where the CLI takes them, inline text
  /// otherwise); a later round of the same thread hears in one line what moved since. Answers a note for the caller
  /// when there was nothing to hand over, or the pack had to be cut down to fit
  async fn relay_blocks(&self, r: &Round, proc: &AgentProcess) -> (Vec<Value>, Option<String>) {
    let prompts = self.prompts();
    let extras = BriefExtras { extra_context: &r.extra_context, review_frame: r.review_frame };
    let plain = |handover: Option<&str>| {
      vec![json!({ "type": "text", "text": compose_brief_with(&r.prompt, &r.persona, r.mode, handover, r.user_request.as_ref(), &extras, &prompts) })]
    };
    let Some(h) = &r.handoff else { return (plain(None), None) };
    let told = self.core.lock().relays.packs.get(&r.thread).cloned();
    if let Some((base, before)) = told {
      let now = match self.handoff_stats(&base, h.scope.as_ref(), &r.cancel).await {
        Ok(Some(now)) => now,
        _ => return (plain(None), None),
      };
      let moved = handoff::changed_since(&before, &now);
      self.core.lock().relays.packs.insert(r.thread.clone(), (base, now));
      if moved.is_empty() {
        return (plain(None), None);
      }
      let shown = if moved.len() > NOTE_FILES {
        format!("{} and {} more", moved[..NOTE_FILES].join(", "), moved.len() - NOTE_FILES)
      } else {
        moved.join(", ")
      };
      return (plain(Some(&format!("Changed since your last round: {shown}."))), None);
    }
    let pack = match &h.shared {
      Some(p) => (**p).clone(),
      None => self.handoff_build(h.scope.as_ref(), &h.recipe, &r.cancel).await.unwrap_or_else(|e| {
        self.log(&format!("relay {}: handoff pack: {e:#}", short(&r.thread)));
        None
      }),
    };
    let Some(pack) = pack else { return (plain(None), Some("there were no uncommitted changes to hand over".into())) };
    self.core.lock().relays.packs.insert(r.thread.clone(), (pack.base.clone(), pack.files.clone()));
    // Staged like a dropped text file in the child's own CLI: the recipe's cap keeps the pack under the attachment limit
    let def = self.deps.registry.try_get(&r.persona.agent).cloned().unwrap_or_default();
    let caps = prompt_caps_of(Some(&proc.init), &def);
    let draft = Draft::Text { name: PACK_NAME.into(), text: pack.text.clone(), context: None };
    let brief = compose_brief_with(&r.prompt, &r.persona, r.mode, Some(&prompts.text("relay/pack", acpira_agent::prompt::BASE)), r.user_request.as_ref(), &extras, &prompts);
    let files = self.file_reader(Some(std::slice::from_ref(&draft))).await;
    let prepared = prepare_prompt(&self.id, &brief, &[draft], &self.deps.blobs, &files, Some(caps)).await;
    let cut = match pack.level {
      Level::Full => None,
      Level::Trimmed => Some("some full texts left out"),
      Level::Plain => Some("plain hunks, no full texts"),
      Level::Stat => Some("paths and line counts, with only the smallest diffs"),
    };
    (prepared.blocks, cut.map(|c| format!("the handoff pack was cut down to fit its size cap ({c})")))
  }

  /// The child answered, but rounds it sent off are still out: its round goes on. Once a batch of them has ended (or one
  /// asks something), the results go to its native session as one more prompt, after its answer so far is sealed and an
  /// automatic message opens the next turn of its transcript; at most `MAX_WAKES` follow-ups, then the last answer is
  /// the round's reply
  async fn relay_follow_ups(&self, proc: &AgentProcess, sid: &str, r: &Round, mut stop: String) -> Result<String> {
    // Corrections keep the round's existing nested delivery budget and cohort numbering.
    let mut sent = self.core.lock().relays.follow_ups.get(&r.thread).copied().unwrap_or(0);
    loop {
      if stop == "cancelled" {
        return Ok(stop);
      }
      let (mut ended, mut asked) = {
        let c = self.core.lock();
        (c.relays.ended.subscribe(), c.relays.asked.subscribe())
      };
      let text = {
        let mut c = self.core.lock();
        if c.relays.closed || c.tree.relay_cancel_requested(&r.node) || !c.relays.owes(&r.thread) || sent >= MAX_WAKES as usize {
          return Ok(stop);
        }
        let nodes = c.relays.deliverable(Some(&r.thread));
        let asks: Vec<(String, String)> = c
          .relays
          .ledger
          .iter()
          .filter(|o| o.owner.as_deref() == Some(r.thread.as_str()) && o.state == Owed::Running)
          .filter_map(|o| Self::relay_question(&c, &o.node).map(|(b, _)| (o.node.clone(), b)))
          .filter(|(_, b)| !c.relays.told.contains(b))
          .collect();
        if nodes.is_empty() && asks.is_empty() {
          c.tree.relay_waiting(&r.node);
          self.touch(&mut c);
          None
        } else {
          for n in &nodes {
            if let Some(o) = c.relays.owing(n) {
              o.state = Owed::Delivered;
            }
          }
          c.relays.told.extend(asks.iter().map(|(_, b)| b.clone()));
          let text = wake_text(&c, Some(&r.thread), &nodes, &asks.into_iter().map(|(n, _)| n).collect::<Vec<_>>());
          sent += 1;
          c.relays.follow_ups.insert(r.thread.clone(), sent);
          c.tree.relay_follow_up(&r.node, &text);
          self.touch(&mut c);
          Some(text)
        }
      };
      match text {
        Some(text) => {
          self.log(&format!("relay {}: follow-up {sent} with the rounds it sent off", short(&r.thread)));
          let input = self.core.lock().relays.open_input(&r.node);
          stop = self.relay_prompt(proc, sid, r, vec![json!({ "type": "text", "text": text })], input).await?;
        }
        None => {
          tokio::select! {
            biased;
            _ = r.cancel.cancelled() => return Ok("cancelled".into()),
            _ = ended.changed() => {}
            _ = asked.changed() => {}
          }
        }
      }
    }
  }

  /// The thread's live process and native session (with the round's settings applied), started when there is none.
  /// Answers `Ok(None)` when cancelled before the session finishes opening, and the model / reasoning effort otherwise.
  /// `_starting` keeps the session's close waiting until this returns (the process registered, or ended)
  async fn relay_connect(self: &Arc<Self>, r: &Round, notes: &mut Vec<String>, _starting: Starting) -> Result<Option<(Arc<AgentProcess>, String, (Option<String>, Option<String>))>> {
    if r.cancel.is_cancelled() {
      return Ok(None);
    }
    let thread = r.thread.as_str();
    let wanted = (r.persona.model.clone(), r.persona.effort.clone(), r.persona.fast.clone());
    let live = {
      let c = self.core.lock();
      c.relays
        .procs
        .get(thread)
        .filter(|rp| rp.proc.alive() && !rp.peer.is_empty())
        .map(|rp| (rp.proc.clone(), rp.peer.clone(), rp.opened.clone(), rp.start_mode.clone(), rp.mode, rp.applied.clone(), rp.host.wire_mode(r.mode)))
    };
    // A live thread keeps its process and session; a persona whose model / effort / Fast changed since is applied again, and
    // the mode follows the round
    if let Some((proc, sid, mut opened, start_mode, last, applied, wire)) = live {
      if applied != wanted || r.persona.id == acpira_shared::subagents::SIDEKICK_ID {
        relay_controls(&proc, &sid, &mut opened, r, notes).await?;
      }
      relay_approval(&proc, &sid, &mut opened, r.approval.as_deref(), notes).await;
      let mode = if last == Some(r.mode) || relay_mode(&proc, &sid, &mut opened, start_mode.as_deref(), wire, self.deps.registry.protocol_id(&r.persona.agent), notes).await { Some(r.mode) } else { None };
      // Still in full access (a refused step down, or no mode to step down to): the prompt would run without the
      // approvals this round asked for
      let stuck = stuck_in_bypass(&opened, wire);
      let unbound = sidekick_unbound(&opened, &r.persona, self.deps.registry.protocol_id(&r.persona.agent), r.mode);
      let controls = running_controls(&opened);
      if let Some(rp) = self.core.lock().relays.procs.get_mut(thread) {
        rp.opened = opened;
        rp.mode = mode;
        rp.applied = wanted;
      }
      if r.cancel.is_cancelled() {
        return Ok(None);
      }
      if stuck {
        return Err(anyhow!("{} stayed in its full-access mode, so this {:?} round was not sent: {}", r.persona.agent, r.mode, notes.join("; ")));
      }
      if let Some(e) = unbound {
        return Err(e);
      }
      return Ok(Some((proc, sid, controls)));
    }
    let def = self.deps.registry.get(&r.persona.agent)?.clone();
    // In a folder on an SSH host the child runs here the way a session of its CLI would (`acp::local_run`): the
    // built-in agent with its tools sent to the host, Codex against an exec-server of its own there, any other CLI in
    // its stand-in. One with no such way would work on this machine's files instead
    if let Some(f) = self.remote_folder().filter(|_| self.local_run_of(&r.persona.agent).is_none()) {
      return Err(anyhow!(
        "{} cannot work on an SSH host's folder from this machine, so it cannot be summoned in this session (its folder is on {}). Summon another agent, or do this step yourself.",
        def.name,
        f.alias
      ));
    }
    let stand = self.gated_stand(self.stand_of(&r.persona.agent))?;
    let dir = self.child_cwd(stand.as_ref());
    let bin = self.deps.registry.resolve_binary(&r.persona.agent).await.ok_or_else(|| anyhow!("{} is not installed", def.name))?;
    let quiet = Arc::new(AtomicBool::new(false));
    let proc_id = next_relay_proc_id();
    let handlers: Arc<dyn ClientHandlers> = Arc::new(RelayHandlers {
      session: self.me.clone(),
      thread: thread.to_owned(),
      id: proc_id,
      builtin: r.persona.agent == crate::acp::agents::registry::SELF_AGENT_ID,
      quiet: quiet.clone(),
    });
    // The CLI signs in the way a new session of it would: with the parent's own account when the persona runs in the
    // same CLI, else that CLI's default saved account (Devin refuses its local credentials over ACP); with none saved,
    // the CLI's own credentials
    let account = self.deps.accounts.as_ref().and_then(|h| {
      let same = (r.persona.agent == self.agent).then(|| self.core.lock().account_id.clone()).flatten();
      same.or_else(|| h.default_account(r.persona.agent.clone()))
    });
    if let (Some(a), Some(h)) = (&account, &self.deps.accounts)
      && let Some(why) = h.unavailable(r.persona.agent.clone(), a.clone())
    {
      return Err(anyhow!(why));
    }
    let mut env = match (&account, &self.deps.accounts) {
      (Some(a), Some(h)) => h.spawn_env(r.persona.agent.clone(), a.clone()).await?,
      _ => None,
    };
    if r.cancel.is_cancelled() {
      return Ok(None);
    }
    // A summoned agent starts the way the plugins' `agent.launch` hooks have it too, on the parent session's behalf
    let mut def = crate::acp::session::plugin_hooks::plugin_launch(self.deps.plugin_runtime.as_ref(), &def, &self.id, &dir).await;
    if r.cancel.is_cancelled() {
      return Ok(None);
    }
    // A stand-in CLI starts with its gate's arguments and environment, after any plugin's (`connect`)
    if let Some(s) = &stand {
      s.profile.apply_launch(&mut def.args, &mut def.env);
    }
    let mut host = HostRun::default();
    // Codex takes its exec-server's address at start; putting its build on the host may take a while
    let exec = tokio::select! {
      biased;
      _ = r.cancel.cancelled() => return Ok(None),
      opened = self.open_exec(&r.persona.agent, &def, &bin) => opened?,
    };
    if let Some((vars, tunnel)) = exec {
      env.get_or_insert_with(Default::default).extend(vars);
      host.exec = Some(tunnel);
    }
    self.log(&format!("relay {}: spawn {bin} {} for {}", short(thread), def.args.join(" "), r.persona.name));
    // A CLI that did not start leaves no exec-server behind on the host: `host` goes with the error
    let proc = crate::acp::agents::spawn::spawn_agent(&def, &bin, &dir, handlers, env.as_ref(), None).await?;
    host.stand = stand.map(|mut s| {
      s.own = proc.own_dirs.clone();
      s
    });
    let wire = host.wire_mode(r.mode);
    let restorable = {
      let caps = proc.caps();
      crate::json::truthy(caps.get("sessionCapabilities").and_then(|s| s.get("resume")))
        || crate::json::truthy(caps.get("loadSession"))
    };
    // Registered before anything else can fail, so the close or a failed open always ends it
    let closed = {
      let mut c = self.core.lock();
      if !c.relays.closed && !r.cancel.is_cancelled() {
        let rp = RelayProc {
          id: proc_id, proc: proc.clone(), peer: String::new(), restorable, idle_since: None, opened: Value::Null, start_mode: None, mode: None,
          applied: (None, None, None), turn_seen: false, activity: tokio::sync::watch::channel(Default::default()).0, fx_guidance: Default::default(), host,
        };
        c.relays.procs.insert(thread.to_owned(), rp);
      }
      c.relays.closed
    };
    if closed {
      proc.kill().await;
      return Err(anyhow!("the session closed"));
    }
    if r.cancel.is_cancelled() {
      proc.kill().await;
      return Ok(None);
    }
    let opened = tokio::select! {
      biased;
      _ = r.cancel.cancelled() => Ok(None),
      res = async {
        let signed_in = match (&account, &self.deps.accounts) {
          (Some(a), Some(h)) => {
            h.authenticate(r.persona.agent.clone(), a.clone(), proc.clone()).await.map_err(|e| anyhow!("{} could not sign in with its saved account: {e}", def.name))
          }
          _ => Ok(()),
        };
        match signed_in {
          Ok(()) => self.relay_open_session(&proc, r, wire, &quiet, notes).await.map(Some),
          Err(e) => Err(e),
        }
      } => res,
    };
    let kept = {
      let mut c = self.core.lock();
      let closed = c.relays.closed;
      match (&opened, c.relays.procs.get_mut(thread).filter(|rp| Arc::ptr_eq(&rp.proc, &proc))) {
        (Ok(Some((sid, opened, start_mode, mode_ok))), Some(rp)) if !closed && !r.cancel.is_cancelled() => {
          rp.peer = sid.clone();
          rp.opened = opened.clone();
          rp.start_mode = start_mode.clone();
          rp.mode = mode_ok.then_some(r.mode);
          rp.applied = wanted;
          true
        }
        _ => false,
      }
    };
    if !kept {
      // Ended while still registered (a close meanwhile takes it over), then let go
      proc.kill().await;
      let mut c = self.core.lock();
      if c.relays.procs.get(thread).is_some_and(|rp| Arc::ptr_eq(&rp.proc, &proc)) {
        c.relays.procs.remove(thread);
      }
    }
    let Some((sid, opened, ..)) = opened? else {
      return Ok(None);
    };
    if !kept {
      if r.cancel.is_cancelled() {
        return Ok(None);
      }
      return Err(anyhow!("the session closed"));
    }
    Ok(Some((proc, sid, running_controls(&opened))))
  }

  /// Open the thread's native session on a fresh process: resume / load the earlier one (never silently a new one in
  /// its place), else create it; then apply the persona's model, effort and the round's mode (`wire`: as the CLI itself
  /// is put in it, `HostRun::wire_mode`). Answers the session id, what it offers, the mode it opened in and whether the
  /// round's mode took
  async fn relay_open_session(&self, proc: &AgentProcess, r: &Round, wire: RelayMode, quiet: &AtomicBool, notes: &mut Vec<String>) -> Result<(String, Value, Option<String>, bool)> {
    let mut req = self.relay_session_request(proc, &r.persona.agent, &r.thread, r.depth + 1).await;
    if r.persona.agent == crate::acp::agents::registry::SELF_AGENT_ID {
      req["_meta"][acpira_agent::acp::CLIENT_SETTINGS_META] = json!(r.settings_from);
    }
    let (sid, mut opened) = match &r.peer {
      Some(peer) => self.relay_restore(proc, req, peer, &r.thread, quiet).await?,
      None => {
        let v = proc.request("session/new", req).await.map_err(anyhow::Error::new)?;
        (v.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned(), v)
      }
    };
    if sid.is_empty() {
      return Err(anyhow!("{} answered session/new without a session id", r.persona.agent));
    }
    let start_mode = current_mode(&opened);
    relay_controls(proc, &sid, &mut opened, r, notes).await?;
    relay_approval(proc, &sid, &mut opened, r.approval.as_deref(), notes).await;
    let mode_ok = relay_mode(proc, &sid, &mut opened, start_mode.as_deref(), wire, self.deps.registry.protocol_id(&r.persona.agent), notes).await;
    // A CLI that starts in full access and cannot leave it gets no prompt for a round that wants approvals
    if stuck_in_bypass(&opened, wire) {
      return Err(anyhow!("{} stayed in its full-access mode, so this {:?} round was not sent: {}", r.persona.agent, r.mode, notes.join("; ")));
    }
    if let Some(e) = sidekick_unbound(&opened, &r.persona, self.deps.registry.protocol_id(&r.persona.agent), r.mode) {
      return Err(e);
    }
    Ok((sid, opened, start_mode, mode_ok))
  }

  /// Reopen the thread's earlier native session; failing that is an error the caller reads, since a fresh session would
  /// have lost everything the thread said so far
  async fn relay_restore(&self, proc: &AgentProcess, req: Value, peer: &str, thread: &str, quiet: &AtomicBool) -> Result<(String, Value)> {
    let caps = proc.caps().clone();
    let mut r = req;
    r["sessionId"] = json!(peer);
    let mut why = vec![];
    if crate::json::truthy(caps.get("sessionCapabilities").and_then(|s| s.get("resume"))) {
      match proc.request("session/resume", r.clone()).await {
        Ok(v) => return Ok((peer.to_owned(), v)),
        Err(e) => why.push(format!("session/resume: {e}")),
      }
    }
    if crate::json::truthy(caps.get("loadSession")) {
      quiet.store(true, Ordering::Relaxed);
      let loaded = proc.request("session/load", r).await;
      quiet.store(false, Ordering::Relaxed);
      match loaded {
        Ok(v) => return Ok((peer.to_owned(), v)),
        Err(e) => why.push(format!("session/load: {e}")),
      }
    }
    if why.is_empty() {
      why.push("the CLI cannot reopen an earlier session".into());
    }
    self.log(&format!("relay {}: earlier conversation not restorable: {}", short(thread), why.join("; ")));
    Err(anyhow!(
      "The earlier conversation of thread {thread} could not be reopened ({}). Leave `thread` out to start a new conversation; it will not remember this one.",
      why.join("; ")
    ))
  }

  /// session/new params for a child: the shared MCP servers for its agent, plus Acpira's own leading back to this
  /// session one level deeper. In a folder on an SSH host the request is the one a session of that CLI sends
  /// (`session_request`), without the host's project MCP servers: Codex's stdio servers behind a bridge the thread
  /// keeps, a stand-in CLI's stand-in and note
  async fn relay_session_request(&self, proc: &AgentProcess, agent: &str, thread: &str, depth: u32) -> Value {
    let (stand, exec) = {
      let c = self.core.lock();
      let host = c.relays.procs.get(thread).map(|rp| &rp.host);
      (host.and_then(|h| h.stand.clone()), host.is_some_and(|h| h.exec.is_some()))
    };
    let dir = self.child_cwd(stand.as_ref());
    let caps = runtime_info_of(&proc.init).mcp;
    let mut servers = match &self.deps.shared_mcp {
      Some(provider) => provider(self.deps.registry.protocol_id(agent).to_owned(), dir.clone(), caps, self.remote_folder().is_none()).await.0,
      None => vec![],
    };
    // Past the depth limit the entry still leads back here (`ask_caller`, the session tools); the hub lists no personas
    let entry = self.deps.host_mcp.as_ref().and_then(|h| h.entry_for_session(agent, &self.arc(), Some(thread), depth));
    acpira_shared::host_tools::push_entry(&mut servers, entry);
    if exec && caps.is_some_and(|c| c.http) {
      let (bridged, bridge) = self.bridged_mcp(servers, dir).await;
      servers = bridged;
      // The process may be gone by now, and the bridge with it
      if let Some(rp) = self.core.lock().relays.procs.get_mut(thread) {
        rp.host.bridge = bridge;
      }
    }
    let mut req = self.with_remote(json!({ "cwd": self.cwd, "mcpServers": servers })).await;
    self.with_other_folders(proc, &mut req);
    self.with_prompt_layers(&mut req, agent);
    // The built-in agent lists its Read-only mode to a summoned session only, so a consult lands there and not in Plan
    // mode, whose plan would end in an approval put before the user
    if agent == crate::acp::agents::registry::SELF_AGENT_ID {
      req["_meta"][acpira_agent::acp::SUMMONED_META] = json!(true);
    }
    match &stand {
      Some(stand) => self.with_stand(req, stand).await.0,
      None => req,
    }
  }
}
