//! Settle the prompt's reply or failure, then hand over to the queue or the next phase.

use std::sync::Arc;

use serde_json::Value;

use acpira_shared::slash_commands::command_changes;
use acpira_shared::transcript::*;
use acpira_shared::turn_errors::is_context_length_error;

use crate::acp::session::compaction::CompactionCompletion;
use crate::acp::session::errors::{error_text, is_auth, is_session_gone, turn_error_of};
use crate::acp::session::failure::{failure_of, failure_turn_error};
use crate::acp::session::queue::PromptSteerEnd;
use crate::acp::session::turn_usage::prompt_usage_of;
use crate::acp::session::{AcpSession, Core, num};
use crate::acp::transcript::normalize::{apply_goal, apply_session_failure, end_turn_at, fail_turn};
use crate::acp::transcript::title::{SUGGEST_TITLE_SYSTEM, is_title_user_turn, title_excerpt};
use crate::acp::transport::rpc::RpcError;
use crate::acp::vendors::antigravity::{self, GoalMarker, ReplyError};
use crate::acp::vendors::{FailureLog, Vendor, claude_window, droid_usage, goal, kimi_failure, logged_failure, pi_failure, pi_usage};
use crate::i18n::{t, tp};
use crate::util::js_num;

use super::{Accepted, OpenTurn, Settled, agent_turn_mut, merge_usage};

impl AcpSession {
  /// session/prompt answered: usage, a structured session failure, the compaction and usage waits, the empty-answer
  /// check. None = the session moved on meanwhile (replaced, closed, no longer Ready) and the turn is not settled here
  pub(super) async fn prompt_answered(
    self: &Arc<Self>,
    r: Value,
    turn: &OpenTurn,
    accepted: &Accepted,
    auto: bool,
    droid_baseline: Option<droid_usage::Baseline>,
  ) -> Option<Settled> {
    let (agent_idx, started_at) = (turn.agent_idx, turn.started_at);
    if !turn.live(&self.core.lock()) {
      return None;
    }
    let reason = r.get("stopReason").and_then(Value::as_str).unwrap_or("end_turn").to_owned();
    self.log(&format!("prompt done: {reason}"));
    let mut stop = TurnStop::parse(&reason).unwrap_or(TurnStop::EndTurn);
    let mut exhausted = false;
    let usage = prompt_usage_of(&r, droid_baseline).await;
    let log = |line: &str| self.log(line);
    let failure = failure_of(r.get("_meta"), Some(&log));
    {
      let mut c = self.core.lock();
      if !turn.live(&c) || (self.vendor == Vendor::Droid && c.status != SessionStatus::Ready) {
        return None;
      }
      if let Some(u) = usage
        && let Some(turn) = agent_turn_mut(&mut c, agent_idx, started_at)
      {
        let ctx = turn.usage.as_ref().and_then(|x| x.context);
        let mut merged = turn.usage.clone().unwrap_or_default();
        merge_usage(&mut merged, u);
        if merged.context.is_none() {
          merged.context = ctx;
        }
        turn.usage = Some(merged);
      }
    }
    if let Some(f) = failure.as_ref().filter(|f| f.severity == Severity::Error) {
      let mut c = self.core.lock();
      apply_session_failure(&mut c.state, f);
      drop(c);
      self.log(&format!(
        "prompt failed: sessionFailure {} rev {} ({})",
        f.id,
        js_num(f.revision),
        serde_json::to_value(f.category).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
      ));
      let mut c = self.core.lock();
      stop = TurnStop::Cancelled;
      let turn_error = failure_turn_error(f);
      exhausted = self.reserve_switch(&mut c, &turn_error);
      self.settle(&mut c, TurnStop::Cancelled, Some(turn_error));
      if f.actions.contains(&FailureAction::Login) {
        c.status = SessionStatus::AuthRequired;
      }
      return Some(Settled { stop, exhausted });
    }
    if let Some(f) = &failure {
      apply_session_failure(&mut self.core.lock().state, f);
    }
    if stop == TurnStop::EndTurn {
      if self.vendor.corrects_window() {
        let c = self.core.lock();
        if let Some(size) = c.usage.reported_window {
          claude_window::confirm(c.account_id.as_deref(), &c.state.controls, size);
        }
      }
      let pending = self.core.lock().compaction.completion.as_mut().and_then(CompactionCompletion::wait);
      if let Some(rx) = pending {
        self.log("waiting for compaction completion");
        let _ = rx.await;
      }
      if self.status() != SessionStatus::Ready {
        self.flush_queue();
        return None;
      }
      {
        let mut c = self.core.lock();
        let after = c.compaction.completion.as_ref().and_then(|x| x.tokens_after);
        if (auto || accepted.compacting)
          && let (Some(after), Some(u)) = (after, c.state.usage.as_mut())
        {
          u.used = num(after);
        }
        let silent = accepted.compacting && self.mark_silent_compaction(&mut c, turn);
        self.mark_compacted_usage(&mut c, turn, auto || accepted.compacting, after.is_some(), silent);
      }
      if !auto && accepted.command_name.is_none() && self.wait_for_late_usage(turn.usage_before).await {
        stop = TurnStop::Cancelled;
      }
      if self.status() != SessionStatus::Ready {
        return None;
      }
    }
    self.refresh_context_usage().await;
    // The guard lives in this block: an empty completion reads the CLI's session log afterwards, across an await
    {
      let mut c = self.core.lock();
      if !turn.live(&c) {
        return None;
      }
      let controls = c.state.controls.clone();
      if stop == TurnStop::EndTurn
        && let Some(turn) = agent_turn_mut(&mut c, agent_idx, started_at)
        && let Some(cmd) = turn.command.as_mut()
      {
        let (mode, options) = command_changes(&accepted.before, &controls);
        cmd.mode = mode;
        cmd.options = options;
      }
      // Antigravity reports a failed turn as the reply's last text: it becomes the turn's error, an automatic /compact's
      // too (left as text, it read as a finished turn with a stray warning)
      let failed = if stop == TurnStop::EndTurn {
        agent_turn_mut(&mut c, agent_idx, started_at).and_then(|turn| take_reply_error(self.vendor, turn))
      } else {
        None
      };
      // On a cancel agy appends a note meant for its model (`antigravity::cancel_note`): the stop row already says it
      if stop == TurnStop::Cancelled
        && let Some(turn) = agent_turn_mut(&mut c, agent_idx, started_at)
      {
        take_cancel_note(self.vendor, turn);
      }
      if let Some(e) = failed {
        let error = self.reply_error(&mut c, e);
        self.log(&format!("prompt failed in the reply: {}", error.message));
        exhausted = self.reserve_switch(&mut c, &error);
        self.reserve_reauth(&mut c, &error, accepted.compacting);
        self.settle(&mut c, TurnStop::Cancelled, Some(error));
        return Some(Settled { stop: TurnStop::Cancelled, exhausted });
      }
      // Antigravity ends a `/goal` turn when its model emits `<!-- GOAL_COMPLETE -->` or `<!-- GOAL_CANCELLED -->`:
      // strip the HTML marker and tell cancellation apart from completion before settling
      let mut goal_marker_seen = c.goal_clearing;
      if stop == TurnStop::EndTurn
        && self.synthesizes_goal(&c)
        && c.state.goal.as_ref().is_some_and(|g| g.status == GoalStatus::Active)
        && let Some(turn) = agent_turn_mut(&mut c, agent_idx, started_at)
        && let Some(marker) = antigravity::strip_goal_marker(turn)
      {
        goal_marker_seen = true;
        if marker == GoalMarker::Cancelled {
          c.goal_clearing = true;
        }
      }
      // agy can finish with just an introduction. Preserve the reply, but there is no question to
      // display or answer. A second prompt would start a new generation, not recover the missing form.
      if self.vendor == Vendor::Antigravity && stop == TurnStop::EndTurn && !auto && !goal_marker_seen
        && c.phase.cancelling.is_none() && accepted.command_name.is_none()
        && agent_turn_mut(&mut c, agent_idx, started_at).is_some_and(|t| antigravity::missing_question(&t.blocks))
      {
        let error = TurnError {
          message: t("host.antigravityMissingQuestion"), kind: Some("incomplete_question".into()),
          retryable: Some(false), actions: Some(vec![]), ..Default::default()
        };
        self.log("Antigravity ended on a question introduction without a question");
        self.settle(&mut c, TurnStop::Error, Some(error));
        return Some(Settled { stop: TurnStop::Error, exhausted });
      }
      // Some CLIs acknowledge provider failures as empty end_turn responses: record the missing output
      let empty = stop == TurnStop::EndTurn
        && !auto
        && !goal_marker_seen
        && agent_turn_mut(&mut c, agent_idx, started_at).is_some_and(|turn| {
          turn.command.is_none()
            && (turn.blocks.iter().all(|b| matches!(b, AgentBlock::Text(x) if x.markdown.trim().is_empty()))
              || (self.vendor == Vendor::Antigravity && antigravity::ended_on_thought(&turn.blocks)))
        });
      if !empty {
        self.settle(&mut c, stop, None);
        return Some(Settled { stop, exhausted });
      }
    }
    // Kimi answers a failed turn with an empty end_turn: its own session log still holds the cause
    let error = match self.logged_failure(turn).await {
      Some(f) => {
        self.log(&format!("prompt failed (from the CLI's session log): {}", f.message));
        TurnError { message: f.message, kind: f.code, retryable: f.retryable, ..Default::default() }
      }
      None => {
        self.log("prompt empty: end_turn without output or error details");
        TurnError { message: t("host.emptyResponse"), kind: Some("empty_response".into()), retryable: Some(true), ..Default::default() }
      }
    };
    let mut c = self.core.lock();
    if !turn.live(&c) {
      return None;
    }
    stop = TurnStop::Cancelled;
    self.settle(&mut c, stop, Some(error));
    Some(Settled { stop, exhausted })
  }

  /// session/prompt failed: the error card, and a login or reconnect state when resending cannot help. None = disposal or a
  /// replacement process already settled the turn
  pub(super) async fn prompt_failed(self: &Arc<Self>, e: RpcError, turn: &OpenTurn) -> Option<Settled> {
    // Disposal already settled and persisted the interrupted turn
    if !turn.live(&self.core.lock()) {
      return None;
    }
    let code = e.code;
    let err = anyhow::Error::new(e);
    self.log(&format!("prompt failed: {}", error_text(&err)));
    self.refresh_context_usage().await;
    let mut c = self.core.lock();
    if !turn.live(&c) {
      return None;
    }
    let failure = c.turn_failure.clone();
    let turn_error = match &failure {
      Some(f) => TurnError { code: Some(code), ..failure_turn_error(f) },
      None => turn_error_of(&err),
    };
    let exhausted = self.reserve_switch(&mut c, &turn_error);
    self.settle(&mut c, TurnStop::Cancelled, Some(turn_error));
    if is_auth(&err) || failure.as_ref().is_some_and(|f| f.actions.contains(&FailureAction::Login)) {
      c.status = SessionStatus::AuthRequired;
      // The sign-in notice replaces the error card: it keeps the provider's reason behind "Copy details"
      if c.error.is_none() {
        c.error = Some(error_text(&err));
      }
    } else if is_session_gone(&err) || !c.proc.as_ref().is_some_and(|p| p.alive()) {
      // Resending over this connection can only fail the same way: the error Notice's Retry reconnects
      c.status = SessionStatus::Error;
      c.error = Some(error_text(&err));
    }
    Some(Settled { stop: TurnStop::Cancelled, exhausted })
  }

  /// The failure a CLI that swallows them (`Vendor::failure_log`) logged for this turn in its own session store
  async fn logged_failure(&self, turn: &OpenTurn) -> Option<logged_failure::Failure> {
    let log = self.vendor.failure_log()?;
    let session_id = turn.acp_id.clone()?;
    // The agent entry's own env first: a store moved for this entry is where the CLI wrote
    let env = |key: &str| self.def().env.and_then(|e| e.get(key).cloned()).or_else(|| std::env::var(key).ok());
    let since = turn.started_at;
    let read: Box<dyn FnOnce() -> Option<logged_failure::Failure> + Send> = match log {
      FailureLog::Kimi => {
        let home = kimi_failure::home_of(env(kimi_failure::HOME_ENV));
        Box::new(move || kimi_failure::read(&home, &session_id, since))
      }
      FailureLog::Pi => {
        let agent_dir = pi_usage::agent_dir_of(env(pi_usage::AGENT_DIR_ENV));
        let cwd = self.cwd.clone();
        Box::new(move || pi_failure::read(&agent_dir, &cwd, &session_id, since))
      }
    };
    tokio::task::spawn_blocking(read).await.ok().flatten()
  }

  /// The error card for a failure the agent sent as text. A shared MCP server it could not start is left out of this
  /// session, and the connection is rebuilt without it once the turn is settled, so Retry can go through
  fn reply_error(&self, c: &mut Core, e: ReplyError) -> TurnError {
    let (message, kind) = match e {
      ReplyError::McpFailed { server, reason } => {
        let reason = reason.unwrap_or_else(|| "?".into());
        let ours = c.mcp_sent.contains(&server);
        if ours && !c.mcp_skip.contains(&server) {
          c.mcp_skip.push(server.clone());
          c.reconnect_after_turn = true;
        }
        let key = if ours { "host.agentMcpSkipped" } else { "host.agentMcpFailed" };
        (tp(key, &[("name", &server), ("reason", &reason), ("agent", &self.def().name)]), "mcp_failed")
      }
      ReplyError::Region => (tp("host.regionUnsupported", &[("agent", &self.def().name)]), "region_unsupported"),
      ReplyError::AuthExpired(text) => (text, "auth_expired"),
      ReplyError::Other(text) => (text, "agent_error"),
    };
    TurnError { message, kind: Some(kind.into()), retryable: Some(true), ..Default::default() }
  }

  /// A detached run (a background command's exit woke the model, `late_reply.rs`) that ended on a failure Antigravity
  /// sends as text: cut off the last turn into its error, as for a prompt. An expired sign-in reserves the reconnect the
  /// caller then starts (`reauth_due`)
  pub(crate) fn detached_error(&self, c: &mut Core) -> Option<TurnError> {
    let Some(Turn::Agent(turn)) = c.state.turns.last_mut() else { return None };
    let e = take_reply_error(self.vendor, turn)?;
    let error = self.reply_error(c, e);
    self.log(&format!("detached run failed in the reply: {}", error.message));
    self.reserve_reauth(c, &error, false);
    Some(error)
  }

  /// After a settled turn: the compaction mark, then either park the queue (context overflow), switch accounts
  /// (quota exhausted), hand a finished turn to the workspace gate, or compact / flush as usual. A turn that does not
  /// reach the gate leaves its span to the next one that does (`hooks.rs`)
  pub(super) fn finish_turn(self: &Arc<Self>, turn: &OpenTurn, auto: bool, compacting: bool, settled: Settled) {
    self.watch_late_replies();
    let (context_error, refresh_gen) = {
      let mut c = self.core.lock();
      if auto || compacting {
        c.compaction.at = Some(c.state.usage.map(|u| u.used.0).unwrap_or(0.0));
      }
      c.compaction.auto_eligible = !auto && !compacting && settled.stop == TurnStop::EndTurn;
      self.touch(&mut c);
      let ctx_err = agent_turn_mut(&mut c, turn.agent_idx, turn.started_at).is_some_and(|t| is_context_length_error(t.error.as_ref()));
      let refresh = (c.picks.controls_missing && c.status == SessionStatus::Ready).then_some(c.proc_gen);
      (ctx_err, refresh)
    };
    if let Some(gen_id) = refresh_gen {
      let me = self.clone();
      tokio::spawn(async move {
        me.refresh_missing_controls(gen_id).await;
      });
    }
    // Queued messages stay parked until the context is compacted or the input changes
    if context_error {
      return;
    }
    if !auto && !compacting && settled.stop == TurnStop::EndTurn {
      self.maybe_auto_title();
    }
    if settled.exhausted {
      tokio::spawn(self.clone().switch_after_exhaustion(turn.agent_idx, turn.started_at));
      return;
    }
    if std::mem::take(&mut self.core.lock().reauth_due) {
      tokio::spawn(self.clone().reauth_after_expiry(turn.agent_idx, turn.started_at));
      return;
    }
    // The queue flushes once the new connection is ready
    if std::mem::take(&mut self.core.lock().reconnect_after_turn) {
      let me = self.clone();
      tokio::spawn(async move {
        if let Err(e) = me.reconnect().await {
          me.log(&format!("reconnect after the turn failed: {e}"));
        }
      });
      return;
    }
    // The gate flushes the queue (or sends its findings back) once it has decided
    if !auto && !compacting && settled.stop == TurnStop::EndTurn && self.hooks_after_turn() {
      return;
    }
    // A plugin may try a failed turn again; it lets the session go on otherwise
    if !auto && !compacting && self.plugin_retry(turn.agent_idx, turn.started_at, auto) {
      return;
    }
    self.after_prompt(auto, settled.stop);
  }

  /// Name an external-agent session (when `autoTitle` is on and the CLI title is missing or needs translation) or a child-branch
  /// session once after its first finished turn using the built-in fast model. Follows `sent_by` so SSH host sessions
  /// driven from a client carrying its model settings use that client's fast model.
  fn maybe_auto_title(self: &Arc<Self>) {
    let Some(home) = self.deps.data_home.clone() else { return };
    let is_self = self.agent == crate::acp::agents::registry::SELF_AGENT_ID;
    let (excerpt, prompt_title, source_turn_id, client) = {
      let mut c = self.core.lock();
      let is_branch = c.lineage.is_branch();
      let auto_allowed = if is_self { is_branch } else { self.deps.policy.auto_title() };
      if !auto_allowed || c.lineage.auto_title_tried {
        return;
      }
      if c.lineage.renamed || (!is_branch && c.lineage.agent_title_muted) || (c.lineage.agent_titled && !self.needs_agy_title_translation(&c)) {
        c.lineage.auto_title_tried = true;
        return;
      }
      let turns = c.lineage.title_turns(&c.state.turns);
      let mut title_users = turns.iter().filter(|t| is_title_user_turn(t));
      let Some(first_user) = title_users.next() else {
        return;
      };
      let multiple = title_users.next().is_some();
      let source_turn_id = first_user.as_user().and_then(|u| u.id.clone());
      let excerpt = (!multiple).then(|| title_excerpt(turns)).flatten();
      c.lineage.auto_title_tried = true;
      let Some(excerpt) = excerpt else { return };
      (excerpt, c.state.title.clone(), source_turn_id, self.settings_from())
    };
    let me = self.clone();
    tokio::spawn(async move {
      let generated = match acpira_agent::generate::generate_fast(&home, client.as_deref(), SUGGEST_TITLE_SYSTEM, &excerpt, Some(512)).await {
        Ok(Some(g)) => g,
        Ok(None) => return,
        Err(e) => {
          me.log(&format!("auto session title failed: {e}"));
          return;
        }
      };
      let Some(cleaned) = acpira_agent::title::clean(&generated.text) else { return };
      let title = crate::util::clip(&cleaned, crate::limits::RENAME_MAX);
      if title.is_empty() {
        return;
      }
      let applied = {
        let mut c = me.core.lock();
        let current_first = c.lineage.title_turns(&c.state.turns).iter().find(|t| is_title_user_turn(t));
        let same_source = match source_turn_id.as_deref() {
          Some(id) => current_first.and_then(Turn::as_user).and_then(|u| u.id.as_deref()) == Some(id),
          None => current_first.is_some_and(|t| t.as_user().and_then(|u| u.id.as_deref()).is_none()),
        };
        // agy's summary may have arrived during generation. Only trade it for a localized result.
        let replaceable = if c.lineage.agent_titled {
          me.needs_agy_title_translation(&c) && antigravity::has_cjk(&title)
        } else {
          c.state.title == prompt_title
        };
        if c.lineage.renamed || !same_source || !replaceable {
          false
        } else {
          c.state.title = Some(title.clone());
          me.touch(&mut c);
          true
        }
      };
      if applied {
        me.plugin_title(title, "agent", None);
      }
    });
  }

  pub(crate) fn settle(&self, c: &mut Core, stop: TurnStop, error: Option<TurnError>) {
    self.settle_at(c, stop, error, None);
  }

  pub(crate) fn settle_at(&self, c: &mut Core, stop: TurnStop, error: Option<TurnError>, at: Option<i64>) {
    // Whatever settles the turn of a late reply still being written (`late_reply.rs`) ends its hold with it
    if std::mem::take(&mut c.late.open) {
      c.peer.detached = false;
      c.late.stirred = None;
      c.late.stirred_at = None;
    }
    if let Some(f) = c.usage.finish_refresh.take() {
      let _ = f.send(false);
    }
    c.usage.clear_timer();
    c.perms.epoch += 1;
    if let Some(comp) = c.compaction.completion.as_mut() {
      comp.close();
    }
    c.compaction.completion = None;
    // Steers held back missed this turn: the queue sends them as ordinary follow-ups
    c.queue.held_steers.clear();
    // The turn's steers are its own from here on: a later stop has none of them to give back
    c.queue.steered.clear();
    // A steer's own prompt the turn never took up: the entry goes out as the next prompt (`steer_by_prompt`)
    if let Some(s) = c.queue.prompt_steer.take() {
      s.finish(PromptSteerEnd::Missed);
    }
    // The parent prompt returned: children still reported running are disconnected, never failed. A stopped or failed
    // turn keeps the cut: the interrupt may have killed them with no word on the wire
    let native_outlive = error.is_none() && stop == TurnStop::EndTurn && self.vendor.children_outlive_prompt();
    // The agent's own sidekick (Devin Fusion) was cut with the turn; one whose turn ended is handed back by `settle`
    if error.is_some() || stop == TurnStop::Cancelled {
      c.tree.native_rounds_end(acpira_shared::subagents::SubagentState::Cancelled);
    }
    c.tree.settle("prompt-returned", native_outlive);
    self.drain_terminal(c);
    let failed = error.is_some();
    let ended = !failed && stop == TurnStop::EndTurn;
    self.emit_turn_ended(c, stop, error.as_ref());
    // A command Antigravity sent to the background, or a droid `Task` still running its child, keeps its row past the
    // turn (`late_reply.rs`)
    if ended {
      self.park_background_commands(c);
    }
    match error {
      Some(e) => fail_turn(&mut c.state, e),
      None => end_turn_at(&mut c.state, stop, at),
    }
    self.plugin_settled(c, true);
    c.goal_steered = None;
    let goal_clearing = std::mem::take(&mut c.goal_clearing);
    // Antigravity's `/goal` is a Stop hook without wire snapshots; a clean turn end completes it unless cancelled
    if ended && self.synthesizes_goal(c) && c.state.goal.as_ref().is_some_and(|g| g.status == GoalStatus::Active) {
      if goal_clearing {
        apply_goal(&mut c.state, None, true);
      } else if let Some(met) = goal::met_by_turn_end(c.state.goal.as_ref()) {
        apply_goal(&mut c.state, Some(met), true);
      }
    } else if ended
      && self.vendor.goal_met_at_turn_end()
      && let Some(met) = goal::met_by_turn_end(c.state.goal.as_ref())
    {
      // Claude's goal holds the turn until it is met, so a turn that ended on its own met it (`goal::met_by_turn_end`)
      apply_goal(&mut c.state, Some(met), true);
    }
    // A met goal shows on the dock only until the turn that met it ends; a later prompt must not bring it back
    if c.state.goal.as_ref().is_some_and(|g| g.status == GoalStatus::Complete) {
      c.state.goal = None;
    }
    // An agent that leaves continuing its goal to the client is asked once nothing of the user's waits (`goal_wake`),
    // after a turn that ended on its own with the goal still active: a stop, a failure or a refusal ends the run there
    c.goal_due = !failed
      && matches!(stop, TurnStop::EndTurn | TurnStop::MaxTokens | TurnStop::MaxTurnRequests)
      && c.state.goal.as_ref().is_some_and(|g| g.status == GoalStatus::Active)
      && c.proc.as_ref().is_some_and(|p| goal::continue_prompt(&p.init).is_some());
    self.cancel_turn_cards(c);
    c.phase.running = false;
    // The process may have exited while a prompt was still waiting on a workspace hook.
    c.phase.staging_prompt = None;
    c.phase.cancelling = None;
    // A steer's detached peer turn continues this one: it keeps running until the peer reports its thread idle
    if c.peer.detached && !failed {
      self.reopen_for_detached(c);
    } else if failed {
      c.peer.detached_steer = None;
    }
  }

  /// A /compact that completed while the agent reported no context (Devin sends neither `usage_update` nor a token
  /// count with it): the snapshot is marked stale so the ring can drop at once, and the next report replaces it.
  /// Agents whose usage is polled get a fresh read right after this, so they are left alone. A silent compaction
  /// (`mark_silent_compaction`) is marked whatever came in during it: agy's usage then is the size the compaction
  /// request itself sent, from before it
  pub(super) fn mark_compacted_usage(&self, c: &mut Core, turn: &OpenTurn, compact: bool, counted: bool, silent: bool) {
    if !compact || counted || (!silent && (c.usage.revision != turn.usage_before || self.polls_usage(c))) {
      return;
    }
    let done = agent_turn_mut(c, turn.agent_idx, turn.started_at)
      .is_some_and(|t| t.blocks.iter().any(|b| matches!(b, AgentBlock::Compaction(x) if x.status == CompactionStatus::Completed)));
    if let Some(u) = c.state.usage.as_mut().filter(|_| done) {
      u.compacted_from.get_or_insert(u.used);
    }
  }

  /// A `/compact` that ended on its own with nothing on the wire (`Vendor::compacted_silently`): the turn gets the
  /// completed compaction row the CLI never sent. Errors and stops never reach here (only an `end_turn` does). Empty
  /// text placeholders drop; real blocks from an overlapping detached run stay before the compaction row
  pub(super) fn mark_silent_compaction(&self, c: &mut Core, turn: &OpenTurn) -> bool {
    let vendor = self.vendor;
    let Some(t) = agent_turn_mut(c, turn.agent_idx, turn.started_at) else { return false };
    if t.error.is_some() || !vendor.compacted_silently(&t.blocks) {
      return false;
    }
    t.blocks.retain(|b| !matches!(b, AgentBlock::Text(x) if x.markdown.trim().is_empty()));
    let id = format!("{SILENT_COMPACTION}{}", turn.started_at);
    t.blocks.push(AgentBlock::Compaction(CompactionBlock { id, status: CompactionStatus::Completed, error: None }));
    self.log("/compact ended with nothing on the wire: counted as a finished compaction");
    true
  }
}

/// Cut a failure the vendor sends as text off the turn's last text block (the block goes when nothing else is left)
fn take_reply_error(vendor: Vendor, turn: &mut AgentTurn) -> Option<ReplyError> {
  let Some(AgentBlock::Text(x)) = turn.blocks.last_mut() else { return None };
  let (at, e) = vendor.reply_error(&x.markdown)?;
  let kept = x.markdown.get(..at)?.trim_end().to_owned();
  if kept.is_empty() {
    turn.blocks.pop();
  } else {
    x.markdown = kept;
  }
  Some(e)
}

/// Drop the note a vendor appends to the last text block when a turn is cancelled (the block goes when nothing is left)
fn take_cancel_note(vendor: Vendor, turn: &mut AgentTurn) {
  let Some(AgentBlock::Text(x)) = turn.blocks.last_mut() else { return };
  let Some(kept) = vendor.cancel_note(&x.markdown).and_then(|at| x.markdown.get(..at)) else { return };
  let kept = kept.trim_end().to_owned();
  if kept.is_empty() {
    turn.blocks.pop();
  } else {
    x.markdown = kept;
  }
}

/// Id prefix of the compaction row a silent `/compact` gets (`mark_silent_compaction`)
const SILENT_COMPACTION: &str = "silent-compaction-";
