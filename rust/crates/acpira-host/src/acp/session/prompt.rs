//! The turn itself: prompt, settle and cancel. The follow-up queue, usage snapshots, update routing, compaction policy,
//! the automatic account switch and plan execution are further `impl AcpSession` blocks in sibling modules

mod agy;
pub(super) mod droid;
mod droid_compact;
mod settle;

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use acpira_shared::slash_commands::command_name;
use acpira_shared::transcript::*;
use acpira_shared::turn_settings::capture_turn_settings;

use crate::acp::session::attachments::{PreparedPrompt, prepare_with_preview, preview_attachment, prompt_caps_of};
use crate::acp::session::compaction::{CompactionCompletion, is_compact_command};
use crate::acp::session::edit::{Handoff, HistoryContext, fork_lineage_block, history_context, prompt_text_bytes};
use crate::acp::session::{AcpSession, Core};
use crate::acp::transcript::normalize::{activity_of, apply_goal};
use crate::acp::transport::process::AgentProcess;
use crate::acp::transport::rpc::{BoxFuture, RpcError};
use crate::acp::vendors::{Vendor, antigravity, codex_persistent, dollar_skills, droid_usage};
use crate::i18n::{t, tp};
use crate::limits::TITLE_MAX;
use crate::util::{now_ms, random_uuid};

/// How long a running `session/prompt` gets to settle after `session/cancel` before the host closes the wedged process.
/// Safely above slow graceful-cancel adapters (claude-agent-acp 0.83.0's 30 s floor); a second Stop after
/// `CANCEL_FORCE_DEBOUNCE` closes immediately.
const CANCEL_FORCE_WAIT: Duration = Duration::from_secs(30);
const CANCEL_FORCE_DEBOUNCE: Duration = Duration::from_secs(2);

/// An already staged payload: the queue flush hands its entry over, an edited turn also marks the user turn
#[derive(Clone)]
pub struct Staged {
  pub prepared: PreparedPrompt,
  pub edited: bool,
  /// The queued entry's id: the user turn keeps it, so the webview's pending bubble for that entry becomes the sent one in place
  pub id: Option<String>,
  /// Dispatched by `edit_turn_now` right after `turns.truncate(idx)`: `edit_turn_now` already holds `running` and sets
  /// `staging_prompt` under the same lock so replayed notifications and async staging never publish a truncated gap
  pub from_edit: bool,
}

/// Who sent a prompt: the user (or the queue on the user's behalf), the over-threshold /compact, the continue that
/// follows an automatic account switch, the continue a Retry sends after a failed turn that already did some work, or
/// the workspace gate sending what blocked the last turn back to the agent (`hooks.rs`), or a goal control from the dock
/// sent as its `/goal …` command (`session/goal.rs`), or an active goal's next turn (`goal_wake`), or the results
/// summoned agents owe the root (`relay.rs`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
  User,
  Compact,
  Continue,
  Retry,
  Gate,
  Goal,
  GoalContinue,
  Subagents,
}

impl Origin {
  /// Sent into a session something reserved for it (the account switch, the gate): it goes ahead of the queue, and is
  /// dropped when anything else took the session first
  fn reserved(self) -> bool {
    matches!(self, Origin::Continue | Origin::Gate)
  }
}

/// Where `claim` sends a prompt: onto the wire (after an over-budget /compact first), behind the running turn, or nowhere
enum Gate {
  Queue,
  Drop,
  /// Another Acpira engine is running a turn on this session, or its lease could not be taken (`store::session_lease`):
  /// nothing is sent, the reason is shown
  Elsewhere(String),
  /// `rebuild`: an ultracode switch is still to be applied and was reserved for this prompt (`ultracode.rs`)
  Go { compact_first: bool, rebuild: bool },
}

/// The staged payload, plus a fork's history context (or why it could not be built) or one-shot native-fork lineage
struct Staging {
  prepared: PreparedPrompt,
  edited_staged: bool,
  fork_history: Option<HistoryContext>,
  fork_error: Option<String>,
  fork_lineage: Option<Value>,
}

/// A prompt accepted onto the transcript: its user turn and what settling the answer needs of it
struct Accepted {
  user_turn: UserTurn,
  prepared: PreparedPrompt,
  compacting: bool,
  /// The slash command the text starts with, recorded on the agent turn as a receipt
  command_name: Option<String>,
  before: TurnSettings,
  forked: bool,
  fork_lineage_sent: bool,
  edited_staged: bool,
}

/// The agent turn a prompt opened, and the process generation its answer must still belong to
struct OpenTurn {
  proc: Option<Arc<AgentProcess>>,
  acp_id: Option<String>,
  proc_gen: u64,
  usage_before: u64,
  agent_idx: usize,
  started_at: i64,
}

impl OpenTurn {
  fn live(&self, c: &Core) -> bool {
    c.proc_gen == self.proc_gen && c.status != SessionStatus::Closed
  }
}

/// How the answer settled the turn, and whether it reserved the session for an automatic account switch
struct Settled {
  stop: TurnStop,
  exhausted: bool,
}

impl AcpSession {
  pub(crate) fn caps(&self, c: &Core) -> crate::acp::session::attachments::PromptCaps {
    prompt_caps_of(c.proc.as_ref().map(|p| &p.init), &self.def())
  }

  /// auto: sent by Acpira itself (over-threshold /compact); doesn't change the title and renders as a note line.
  /// running is claimed before staging so a second send meanwhile queues instead of racing onto the wire
  pub fn prompt(
    self: &Arc<Self>,
    text: String,
    drafts: Vec<Draft>,
    auto: bool,
    staged: Option<Staged>,
    plan_id: Option<String>,
  ) -> BoxFuture<()> {
    let me = self.clone();
    let origin = if auto { Origin::Compact } else { Origin::User };
    Box::pin(async move { me.prompt_inner(text, drafts, origin, staged, plan_id).await })
  }

  /// One prompt, phase by phase: claim the session, stage the payload, accept it onto the transcript, compact first
  /// when over budget, open the agent turn, send it, settle the answer and hand over to what follows the turn
  pub(crate) async fn prompt_inner(self: Arc<Self>, text: String, drafts: Vec<Draft>, origin: Origin, staged: Option<Staged>, plan_id: Option<String>) {
    let auto = origin == Origin::Compact;
    let compact_first = match self.claim(&text, &drafts, origin, staged.as_ref(), plan_id.as_deref()) {
      Gate::Queue => {
        let (id, prepared) = match staged {
          Some(s) => (s.id, Some(s.prepared)),
          None => (None, None),
        };
        self.enqueue_with_id(id, text, drafts, prepared).await;
        return;
      }
      Gate::Drop => {
        if origin.reserved() {
          self.flush_queue();
        }
        return;
      }
      // A reservation (the gate's follow-up, the switch's continue) was let go in `claim`; the queue stays where it is,
      // since every entry it sent would be refused the same way. Owed results stay owed
      Gate::Elsewhere(reason) => {
        if origin == Origin::Subagents {
          self.core.lock().relays.delivered(false);
        }
        self.log(&format!("turn refused: {reason}"));
        self.notify(&reason);
        return;
      }
      Gate::Go { compact_first, rebuild } => {
        // The switch reaches the native session before the prompt does; still staging, so a stop meanwhile drops the
        // prompt in `accept`
        if rebuild && !self.rebuild_before_prompt().await {
          self.park_after_failed_rebuild(text, drafts, origin, staged).await;
          return;
        }
        compact_first
      }
    };
    // Run hooks and consume one-shot fork context only for the payload still queued after /compact.
    let (text, staged, compact_first) = if compact_first && origin == Origin::User && plan_id.is_none() {
      let Some((text, staged)) = self.queue_for_compaction(text, &drafts, staged).await else { return };
      (text, Some(staged), false)
    } else {
      (text, staged, compact_first)
    };
    // A stop ends the staging at once instead of after whatever it waits on (an attachment read, a hook, an SSH host
    // that stopped answering), so everything awaited in here must be safe to drop midway. The waiter is registered
    // before the flag is read: a stop that landed during `rebuild_before_prompt` woke nobody
    let stop = self.core.lock().phase.staging_stop.clone();
    let stopped = stop.notified();
    tokio::pin!(stopped);
    stopped.as_mut().enable();
    let aborted = self.core.lock().phase.staging_aborted;
    let staged_turn = if aborted {
      None
    } else {
      tokio::select! {
        biased;
        () = &mut stopped => None,
        s = async {
          self.sync_host_sidekick_sources().await;
          let skill_source = if staged.as_ref().and_then(|s| s.id.as_deref()).is_some_and(|id| id.starts_with("side:")) {
            super::hooks::SkillSource::Synthetic
          } else {
            super::hooks::SkillSource::User
          };
          let staging = self.stage_turn(&text, &drafts, staged, origin).await;
          // The workspace hooks: `beforePrompt` may block the prompt or add context behind it, the snapshot is taken
          // before anything reaches the agent, and a first prompt carries the context files in front
          let context = self.hooks_before_turn(origin, skill_source, &text, &staging.prepared.attachments).await;
          // Read before the turn clock or wire starts, while cancellation can still drop the staged prompt. A pre-send
          // compaction can change the counters, so a baseline taken before it would not belong to this turn.
          let goes = matches!(&context, Ok(c) if !c.plugins.dropped && c.plugins.redirect.is_none());
          let droid_baseline = if goes && self.vendor == Vendor::Droid && !compact_first && !auto && !is_compact_command(&text) {
            let source = {
              let c = self.core.lock();
              c.proc.as_ref().and_then(|p| p.droid_sessions.clone()).zip(c.acp_session_id.clone())
            };
            match source {
              Some((dir, id)) => droid_usage::Baseline::capture(dir, id).await,
              None => None,
            }
          } else {
            None
          };
          (staging, context, droid_baseline)
        } => Some(s),
      }
    };
    let Some((mut staging, context, droid_baseline)) = staged_turn else {
      self.stop_staging(&drafts).await;
      return;
    };
    let context = match context {
      Ok(context) => context,
      Err(reason) => {
        self.hooks_prompt_blocked(&text, &reason);
        return;
      }
    };
    if context.plugins.dropped {
      self.plugin_dropped();
      return;
    }
    if let Some((plugin, agent)) = context.plugins.redirect {
      self.plugin_redirect(text, drafts, plugin, agent);
      return;
    }
    // A plugin's rewrite reaches the agent; the bubble keeps what the user wrote
    let wire_text = context.plugins.text;
    if let Some(rewritten) = &wire_text
      && let Some(block) = staging.prepared.blocks.iter_mut().find(|b| b.get("type").and_then(Value::as_str) == Some("text") && b.get("text").and_then(Value::as_str) == Some(text.as_str()))
    {
      block["text"] = Value::String(rewritten.clone());
    }
    staging.prepared.blocks.splice(0..0, context.lead);
    staging.prepared.blocks.extend(context.tail);
    let Some(mut accepted) = self.accept(&text, origin, plan_id.as_deref(), staging) else { return };
    // Compaction detection follows the final wire text so rewrites to/from `/compact` match the command actually sent
    accepted.compacting = is_compact_command(wire_text.as_deref().unwrap_or(&text));
    self.commit_routing(context.routed);
    if compact_first && !self.compact_before(&accepted.user_turn).await {
      return;
    }
    let turn_id = accepted.user_turn.id.clone();
    let title_before = self.core.lock().state.title.clone();
    let turn = self.open_turn(&text, origin, plan_id.as_deref(), &mut accepted);
    self.emit_turn_started(origin, &text);
    self.plugin_prompt_opened(origin);
    // Titled after this prompt: a plugin may title it otherwise
    if let Some(title) = self.core.lock().state.title.clone().filter(|t| title_before.as_ref() != Some(t)) {
      self.plugin_title(title, "prompt", Some(text.clone()));
    }
    let mut blocks = std::mem::take(&mut accepted.prepared.blocks);
    super::inline_skills::ensure_leading_command_last_text(&mut blocks, wire_text.as_deref().unwrap_or(&text));
    // From here on Claude Code has a transcript for this native session to resume
    {
      let mut c = self.core.lock();
      c.unprompted = false;
      // A swap refused in an earlier turn that never settled here (its process closed) is not this turn's
      c.droid_core.blocked = None;
    }
    let mut droid_cut = false;
    let result = match &turn.proc {
      Some(p) if accepted.compacting && Self::droid_compact_launch(&self.core.lock()).is_some() => {
        self.compact_droid(p, &turn, wire_text.as_deref().unwrap_or(&text), &accepted).await
      }
      Some(p) => {
        let mut params = self.prompt_params(turn.acp_id.as_deref(), blocks);
        // An agent that rewinds its own history (`edit::rewinds`) learns which user turn this prompt is, to rewind to
        if let Some(id) = turn_id.filter(|_| crate::acp::session::edit::rewinds(&p.init)) {
          params["_meta"]["acpira/turn"] = Value::String(id);
        }
        if self.vendor.steers_by_prompt(&p.init) {
          let Some(answer) = self.send_agy_prompt(&turn, p.clone(), params).await else {
            // The native reply ended with only background commands; the wire answer follows later.
            self.finish_turn(&turn, auto, accepted.compacting, Settled { stop: TurnStop::EndTurn, exhausted: false });
            return;
          };
          answer
        } else if let Some(model) = accepted.before.config.get("model").filter(|m| m.starts_with("gemini-"))
          && let Some(dir) = p.droid_sessions.as_deref().and_then(|d| d.parent())
          && let Some(id) = turn.acp_id.as_deref()
        {
          // The watcher lives exactly as long as this request; a ready ACP answer always wins.
          let send = self.send_prompt(p, params);
          tokio::pin!(send);
          tokio::select! {
            biased;
            result = &mut send => result,
            cut = self.watch_droid_cuts(&turn, p, dir, id, model) => {
              droid_cut = cut;
              if cut {
                match tokio::time::timeout(super::lifecycle::CLOSE_GRACE, send).await {
                  Ok(answer) => answer,
                  Err(_) => {
                    self.droid_cancel_unanswered(&turn).await;
                    return;
                  }
                }
              } else {
                send.await
              }
            }
          }
        } else {
          self.send_prompt(p, params).await
        }
      }
      None => Err(RpcError::internal("no process")),
    };
    let settled = match result {
      Ok(r) if droid_cut && r["stopReason"] == "cancelled" => {
        let mut c = self.core.lock();
        if !turn.live(&c) { return; }
        self.settle(&mut c, TurnStop::Error, Some(droid::cut_error()));
        Some(Settled { stop: TurnStop::Error, exhausted: false })
      }
      // Droid moved onto a Droid Core model during the turn and was stopped (`droid_core.rs`)
      Ok(_) if self.core.lock().droid_core.blocked.is_some() => self.settle_core_swap(&turn).await,
      Ok(r) => self.prompt_answered(r, &turn, &accepted, auto, droid_baseline).await,
      Err(e) => self.prompt_failed(e, &turn).await,
    };
    self.core.lock().droid_core.blocked = None;
    if accepted.forked || accepted.fork_lineage_sent {
      self.reclaim_fork_handoff(&turn, accepted.forked, accepted.fork_lineage_sent);
    }
    if let Some(settled) = settled {
      self.finish_turn(&turn, auto, accepted.compacting, settled);
    }
  }

  /// A fork's first prompt that failed or was stopped before the agent produced anything may never have reached it:
  /// the history (or a native fork's one-shot lineage pointer) is owed again, so a Retry or the next message carries it
  fn reclaim_fork_handoff(&self, turn: &OpenTurn, history: bool, lineage: bool) {
    let mut c = self.core.lock();
    let Some(a) = agent_turn_mut(&mut c, turn.agent_idx, turn.started_at) else { return };
    let empty = a.blocks.iter().all(|b| match b {
      AgentBlock::Text(x) => x.markdown.trim().is_empty(),
      AgentBlock::Notice(_) | AgentBlock::Goal(_) => true,
      _ => false,
    });
    if empty && matches!(a.stop, Some(TurnStop::Error | TurnStop::Cancelled)) {
      if history {
        c.lineage.history_pending = true;
      }
      if lineage {
        c.lineage.lineage_pending = true;
      }
      self.touch(&mut c);
      drop(c);
      self.log(if history {
        "fork history owed again: the first prompt ended without output"
      } else {
        "fork lineage owed again: the first prompt ended without output"
      });
    }
  }

  async fn send_prompt(&self, p: &Arc<AgentProcess>, params: Value) -> Result<Value, RpcError> {
    if self.vendor == Vendor::Codex {
      let c = self.core.lock();
      let options = &c.state.controls.options;
      let selected = options.iter().any(|o| o.id == codex_persistent::EFFORT && o.value.as_deref() == Some(codex_persistent::LEVEL));
      if (selected || c.picks.persistent_required) && !codex_persistent::confirmed(options) {
        return Err(RpcError::internal(codex_persistent::unavailable()));
      }
    }
    if self.vendor.batches_prompts(&p.init) {
      return self.send_droid_batch(p, params).await;
    }
    p.request("session/prompt", params).await
  }

  /// The `session/prompt` params: the blocks, and the auto-compaction setting as `_meta["acpira/compaction"]`, which
  /// the built-in agent reads to compact inside the turn at that threshold (every other agent ignores it)
  pub(crate) fn prompt_params(&self, acp_id: Option<&str>, blocks: Vec<Value>) -> Value {
    let mut params = json!({ "sessionId": acp_id, "prompt": blocks });
    // Every turn names whose settings it reads: the session's sender may have changed since the last one
    self.with_client_settings(&mut params, &self.agent);
    if self.agent == crate::acp::agents::registry::SELF_AGENT_ID {
      let skip_title = {
        let c = self.core.lock();
        c.lineage.agent_title_muted || c.lineage.renamed
      };
      if skip_title {
        params["_meta"][acpira_agent::acp::SKIP_TITLE_META] = json!(true);
      }
    }
    if let Some(policy) = self.deps.policy.compaction() {
      params["_meta"]["acpira/compaction"] = json!({ "auto": policy.auto, "atTokens": policy.at_tokens });
    }
    params
  }

  /// Where a prompt goes. running is claimed here, before staging, so a second send meanwhile queues
  fn claim(&self, text: &str, drafts: &[Draft], origin: Origin, staged: Option<&Staged>, plan_id: Option<&str>) -> Gate {
    let auto = origin == Origin::Compact;
    let from_edit = staged.is_some_and(|s| s.from_edit);
    let mut c = self.core.lock();
    // Owed results and a goal's next turn go only into a free session, never behind anything (the queue is the
    // user's): taken first, results stay owed and the goal is due again at the next turn's end
    if matches!(origin, Origin::Subagents | Origin::GoalContinue)
      && (c.status != SessionStatus::Ready
        || c.phase.running
        || c.switching
        || c.hooks.gating
        || c.picks.adopt_pending
        || !c.picks.values.is_empty()
        || c.ultracode.rebuilding
        || c.peer.detached
        || c.pending_prompt.is_some()
        || !c.queue.entries.is_empty())
    {
      if origin == Origin::Subagents {
        c.relays.delivered(false);
      }
      Gate::Drop
    } else if origin.reserved() && (c.status != SessionStatus::Ready || c.phase.running) {
      // The switch (or the gate) reserved the session for this prompt; anything else taking it first makes it moot
      self.release_reservation(&mut c, origin);
      Gate::Drop
    } else if c.status == SessionStatus::Starting {
      if from_edit {
        c.phase.discard_staged();
      }
      Gate::Queue
    } else if c.status != SessionStatus::Ready
      || (from_edit && c.phase.staging_aborted)
      || (text.trim().is_empty() && drafts.is_empty() && staged.is_none_or(|s| s.prepared.blocks.is_empty()))
    {
      if from_edit {
        c.phase.discard_staged();
        self.touch(&mut c);
      }
      Gate::Drop
    } else if !origin.reserved()
      && (c.switching
        || c.hooks.gating
        || c.picks.adopt_pending
        || !c.picks.values.is_empty()
        || c.ultracode.rebuilding
        || (!from_edit && c.phase.running)
        || c.peer.detached
        // A replay being read for a late reply (`late_reply.rs`) would swallow this turn's updates
        || c.late.capture.is_some()
        || (!auto && c.pending_prompt.is_some()))
    {
      if from_edit {
        c.phase.discard_staged();
      }
      Gate::Queue
    } else if !origin.reserved()
      && (AcpSession::reserve_reopen(&mut c) || (origin == Origin::User && AcpSession::reserve_prompt_reopen(&mut c)))
    {
      // The process started with what its adapter or account no longer is: the turn waits for the new one. Only the
      // user's own prompt also ends background work to leave a stale sign-in (`reserve_prompt_reopen`); the host's
      // prompts (a Retry's hidden continue, a goal's, owed results) would show up as queued rows of the user's
      if from_edit {
        c.phase.discard_staged();
      }
      self.arc().spawn_reopen();
      Gate::Queue
    } else if let Err(reason) = self.lease_turn(&mut c) {
      // A reservation that cannot start must not hold the queue (and its turn's lease) for good
      if origin.reserved() {
        self.release_reservation(&mut c, origin);
      }
      if from_edit {
        c.phase.discard_staged();
        self.touch(&mut c);
      }
      Gate::Elsewhere(reason)
    } else {
      c.switching = false;
      if origin == Origin::Gate {
        c.hooks.gating = false;
      }
      match origin {
        Origin::Subagents => c.relays.delivered(true),
        Origin::User | Origin::Goal => c.relays.user_prompted(),
        _ => {}
      }
      c.peer.idle = false;
      // Whatever goes out now, the goal is due again only when its turn ends with the goal still active
      c.goal_due = false;
      if origin != Origin::Compact {
        // A new attempt may observe another autonomous cycle; late packets from the prior one are ignored.
        c.peer.autonomous_blocked = false;
      }
      // Mid-turn /compact cannot be injected: the next user-facing request is the earliest slot, compact that first
      let joins_run = std::mem::take(&mut c.phase.joins_run);
      let compact_first = !auto && !joins_run && !is_compact_command(text) && self.should_auto_compact(&c);
      // A turn the user asked for reads the settings of whoever sent last, fixed until it ends: a send meanwhile waits
      // for the next one. Turns Acpira starts on its own (a /compact ahead of an accepted prompt, a goal's next turn,
      // owed results, the gate's follow-up) go on with what the session reads and leave a pending sender pending
      if matches!(origin, Origin::User | Origin::Retry | Origin::Goal) {
        self.adopt_sender();
      }
      c.phase.running = true;
      c.compaction.auto_eligible = false;
      c.phase.staging = true;
      c.phase.staging_aborted = false;
      if origin == Origin::User {
        // Publish the bubble with the claim, before even a text-only prompt can wait on an SSH workspace hook.
        // A plan execution has no bubble of its own. A held queue entry or edit already carries its id and blobs.
        if plan_id.is_none() && c.phase.staging_prompt.is_none() {
          let attachments = match staged {
            Some(s) => s.prepared.attachments.clone(),
            None => drafts.iter().map(preview_attachment).collect(),
          };
          let id = staged.and_then(|s| s.id.clone()).unwrap_or_else(random_uuid);
          let side = id.starts_with("side:");
          c.phase.staging_prompt = Some(Turn::User(UserTurn {
            auto: side.then_some(true),
            auto_reason: side.then_some(AutoReason::Subagents),
            id: Some(id),
            text: text.to_owned(),
            edited: staged.is_some_and(|s| s.edited),
            attachments: (!attachments.is_empty()).then_some(attachments),
            ..Default::default()
          }));
        }
        self.bump(&mut c);
      } else {
        self.touch(&mut c);
      }
      // An Ultra pick made while the last turn or its background work ran: the earliest slot is ahead of this prompt
      let rebuild = self.reserve_ultracode_rebuild(&mut c, true);
      Gate::Go { compact_first, rebuild }
    }
  }

  /// A reserved prompt (`Origin::reserved`) is not going out: the session stops holding the queue for it
  fn release_reservation(&self, c: &mut Core, origin: Origin) {
    if origin == Origin::Gate {
      c.hooks.gating = false;
    } else {
      c.switching = false;
    }
    self.touch(c);
  }

  /// The payload, staged now unless the queue or an edit already did; a fork's first prompt also builds its history
  async fn stage_turn(&self, text: &str, drafts: &[Draft], staged: Option<Staged>, origin: Origin) -> Staging {
    let edited_staged = staged.as_ref().is_some_and(|s| s.edited);
    let prepared = match staged {
      Some(s) => s.prepared,
      None => {
        let caps = self.caps(&self.core.lock());
        let files = self.file_reader(Some(drafts)).await;
        prepare_with_preview(&self.id, text, drafts, &self.deps.blobs, &files, Some(caps), |index, image| {
          let mut c = self.core.lock();
          if !c.phase.staging_aborted
            && let Some(Turn::User(user)) = &mut c.phase.staging_prompt
            && let Some(slot) = user.attachments.as_mut().and_then(|a| a.get_mut(index))
          {
            *slot = image.clone();
            self.touch(&mut c);
          }
        }).await
      }
    };
    // A fork or rebound peer receives the retained transcript once, on its next prompt. A native fork skipped the
    // replay to keep its KV cache prefix intact, so its first prompt carries only the short lineage pointer instead.
    let (proc, caps, turns_copy, lineage_turns, fork, cwd) = {
      let c = self.core.lock();
      let copy = if origin != Origin::Compact && c.lineage.history_pending { Some(c.state.turns.clone()) } else { None };
      let native_lineage = if origin != Origin::Compact && !c.lineage.history_pending && c.lineage.lineage_pending {
        Some(c.state.turns.clone())
      } else {
        None
      };
      (c.proc.clone(), self.caps(&c), copy, native_lineage, c.lineage.forked_from.clone(), self.cwd.clone())
    };
    let mut fork_history = None;
    let mut fork_error = None;
    let mut fork_lineage = None;
    if let (Some(turns), Some(proc)) = (turns_copy, proc.as_ref()) {
      let lead = self.prompts().text("fork/history", acpira_agent::prompt::BASE);
      let spec = Handoff {
        lead: &lead,
        fork: fork.as_ref(),
        cwd: &cwd,
        trim: true,
        readable: self.reads_itself(),
        reserved_bytes: prompt_text_bytes(&prepared.blocks),
        policy: Some(self.deps.policy.as_ref()),
      };
      match history_context(&self.id, &turns, proc, &self.deps.blobs, &self.file_reader(None).await, caps, spec).await {
        Ok(h) => fork_history = h,
        Err(e) => {
          self.log(&format!("fork context skipped: {e}"));
          fork_error = Some(e.to_string());
        }
      }
    } else if let (Some(turns), Some(proc), Some(fork)) = (lineage_turns, proc.as_ref(), fork.as_ref())
      && self.reads_itself()
    {
      fork_lineage = fork_lineage_block(&self.id, &turns, fork, proc, &self.deps.blobs, Some(self.deps.policy.as_ref())).await;
    }
    Staging { prepared, edited_staged, fork_history, fork_error, fork_lineage }
  }

  /// Stop may beat a pasted attachment's first blob write. Keep the preview visible while saving those bytes;
  /// never wait for a path read, workspace hook or the peer to finish. Queued or edited drafts already have blobs.
  pub(super) async fn stop_staging(self: &Arc<Self>, drafts: &[Draft]) {
    let mut attachments = {
      let c = self.core.lock();
      c.phase.staging_prompt.as_ref().and_then(Turn::as_user).filter(|_| c.status == SessionStatus::Ready && c.phase.staging_aborted)
        .and_then(|u| u.attachments.clone())
    };
    if let Some(items) = &mut attachments {
      for problem in super::attachments::save_stopped_drafts(&self.id, drafts, items, &self.deps.blobs).await {
        self.log(&problem);
        self.notify(&problem);
      }
    }
    self.finish_staging(attachments);
  }

  /// A stop commits the typed bubble and a settled, empty reply together. Closing a session still discards its preview.
  pub(super) fn finish_staging(self: &Arc<Self>, attachments: Option<Vec<Attachment>>) {
    let mut c = self.core.lock();
    if c.status == SessionStatus::Ready && c.phase.staging_aborted && let Some(Turn::User(mut user)) = c.phase.staging_prompt.take() {
      user.settings = Some(capture_turn_settings(&c.state.controls));
      user.attachments = attachments.filter(|a| !a.is_empty());
      let now = now_ms();
      c.state.turns.push(Turn::User(user));
      c.state.turns.push(Turn::Agent(AgentTurn { stop: Some(TurnStop::Cancelled), started_at: Some(now), ended_at: Some(now), ..Default::default() }));
    }
    c.phase.discard_staged();
    self.touch(&mut c);
    drop(c);
    self.flush_queue();
  }

  /// Staging is over: the user turn as it will be recorded, or None when a cancel or close came first
  fn accept(self: &Arc<Self>, text: &str, origin: Origin, plan_id: Option<&str>, staging: Staging) -> Option<Accepted> {
    let Staging { mut prepared, edited_staged, fork_history, fork_error, fork_lineage } = staging;
    let mut edited = edited_staged;
    let mut c = self.core.lock();
    c.phase.staging = false;
    if c.phase.staging_aborted || c.status != SessionStatus::Ready {
      drop(c);
      self.finish_staging(Some(prepared.attachments));
      return None;
    }
    for p in &prepared.problems {
      self.log(p);
      self.notify(p);
    }
    if !prepared.attachments.is_empty() {
      let skip = usize::from(!text.is_empty());
      let kinds: Vec<&str> = prepared.blocks.iter().skip(skip).map(|b| b.get("type").and_then(Value::as_str).unwrap_or("?")).collect();
      self.log(&format!("attachments: {}", kinds.join(" ")));
    }
    let mut fork_lineage_sent = false;
    if origin != Origin::Compact && c.lineage.history_pending {
      c.lineage.history_pending = false;
      c.lineage.lineage_pending = false;
      match &fork_history {
        Some(h) => {
          c.lineage.history_context = true;
          prepared.blocks.extend(h.blocks.iter().cloned());
          edited = true;
          // An agent that can read_session fetches the left-out turns on demand behind their outline: nothing for
          // the user to act on, so only the log records it
          if h.omitted > 0 && h.recoverable {
            self.log(&format!("fork context trimmed: {} earlier turns behind an outline", h.omitted));
          } else if h.omitted > 0 {
            self.notify(&tp("host.forkContextTrimmed", &[("count", &h.omitted.to_string())]));
          }
        }
        None => self.notify(&match &fork_error {
          Some(e) => tp("host.forkContextFailed", &[("error", e)]),
          None => t("host.forkContextTooLarge"),
        }),
      }
    } else if origin != Origin::Compact && c.lineage.lineage_pending {
      c.lineage.lineage_pending = false;
      if let Some(block) = fork_lineage {
        prepared.blocks.push(block);
        fork_lineage_sent = true;
      }
    }
    let before = capture_turn_settings(&c.state.controls);
    let command = dollar_skills::named(&c.state.commands, text);
    let command_name = command_name(text).map(str::to_owned);
    let mut user_turn = match origin {
      Origin::Compact => UserTurn { text: text.to_owned(), auto: Some(true), ..Default::default() },
      Origin::Continue | Origin::Retry | Origin::Gate | Origin::Goal | Origin::GoalContinue | Origin::Subagents => UserTurn {
        id: Some(random_uuid()),
        text: text.to_owned(),
        settings: Some(before.clone()),
        auto: Some(true),
        auto_reason: Some(match origin {
          Origin::Retry => AutoReason::Retry,
          Origin::Gate => AutoReason::Gate,
          Origin::Goal | Origin::GoalContinue => AutoReason::Goal,
          Origin::Subagents => AutoReason::Subagents,
          _ => AutoReason::AccountSwitch,
        }),
        goal_continue: origin == Origin::GoalContinue,
        ..Default::default()
      },
      Origin::User => UserTurn {
        id: Some(c.phase.staging_prompt.as_ref().and_then(Turn::as_user).and_then(|u| u.id.clone()).unwrap_or_else(random_uuid)),
        text: text.to_owned(),
        settings: Some(before.clone()),
        command,
        edited,
        plan_id: plan_id.map(str::to_owned),
        attachments: (!prepared.attachments.is_empty()).then(|| prepared.attachments.clone()),
        ..Default::default()
      },
    };
    if user_turn.id.as_deref().is_some_and(|id| id.starts_with("side:")) {
      user_turn.auto = Some(true);
      user_turn.auto_reason = Some(AutoReason::Subagents);
    }
    Some(Accepted {
      user_turn,
      prepared,
      compacting: is_compact_command(text),
      command_name,
      before,
      forked: fork_history.is_some(),
      fork_lineage_sent,
      edited_staged,
    })
  }

  /// The over-budget /compact that goes out ahead of an accepted prompt, which waits below it as `pending_prompt`.
  /// false = the session did not come back Ready: the bubble is kept and the prompt goes no further
  async fn compact_before(self: &Arc<Self>, user_turn: &UserTurn) -> bool {
    {
      let mut c = self.core.lock();
      self.log_usage_threshold(&c, "auto /compact before prompt");
      c.phase.staging_prompt = None;
      c.pending_prompt = Some(Turn::User(user_turn.clone()));
      c.phase.running = false;
    }
    self.compact(true).await.ok();
    let mut c = self.core.lock();
    c.pending_prompt = None;
    // Keep the accepted bubble even if the peer disconnected during compaction
    if c.status != SessionStatus::Ready {
      c.state.turns.push(Turn::User(user_turn.clone()));
      self.touch(&mut c);
      return false;
    }
    c.phase.running = true;
    true
  }

  /// Record the user turn, title an untitled session after it and open the agent turn the answer streams into
  fn open_turn(&self, text: &str, origin: Origin, plan_id: Option<&str>, accepted: &mut Accepted) -> OpenTurn {
    let mut c = self.core.lock();
    c.proc_turn_seen = true;
    c.lineage.agent_title_muted = c.lineage.history_context || c.lineage.forked_from.is_some() || accepted.forked || accepted.edited_staged || (c.unprompted && c.lineage.agent_title_muted);
    c.compaction.completion = Some(CompactionCompletion::new(accepted.compacting.then_some(self.agent.as_str())));
    c.turn_failure = None;
    c.phase.cancelling = None;
    c.phase.staging_prompt = None;
    let should_title = origin == Origin::User
      && plan_id.is_none()
      && !accepted.compacting
      && c.lineage.needs_prompt_title(c.state.title.as_deref(), &c.state.turns);
    c.state.turns.push(Turn::User(std::mem::take(&mut accepted.user_turn)));
    if should_title {
      let next = prompt_title(text, &accepted.prepared.attachments);
      if !next.is_empty() {
        c.state.title = Some(next);
      }
    }
    let started_at = now_ms();
    let activity = activity_of(&c.state.turns);
    c.state.turns.push(Turn::Agent(AgentTurn {
      started_at: Some(started_at),
      activity,
      command: accepted.command_name.clone().map(|n| CommandReceipt { name: n, mode: None, options: None }),
      ..Default::default()
    }));
    let agent_idx = c.state.turns.len() - 1;
    // Antigravity `/goal <objective>` activates a Stop hook without sending a goal snapshot on the wire
    if origin == Origin::Goal && text == antigravity::GOAL_CANCEL_PROMPT {
      c.goal_clearing = true;
    } else {
      c.goal_clearing = false;
      if origin != Origin::Compact
        && self.synthesizes_goal(&c)
        && let Some(objective) = antigravity::goal_objective(text)
      {
        apply_goal(&mut c.state, Some(antigravity::active_goal(objective, started_at)), true);
      }
    }
    if std::mem::take(&mut c.retry_pending) {
      c.retried_turn = Some(started_at);
    }
    self.touch(&mut c);
    self.schedule_usage_poll(&mut c);
    OpenTurn {
      proc: c.proc.clone(),
      acp_id: c.acp_session_id.clone(),
      proc_gen: c.proc_gen,
      usage_before: c.usage.revision,
      agent_idx,
      started_at,
    }
  }

  /// The user's stop (and a send-now's): steers the agent will drop unanswered go back to the queue
  pub async fn cancel(self: &Arc<Self>) {
    self.cancel_turn(true).await
  }

  /// A stop for a handover to another engine: the queue stays behind, so the steers stay where the transcript has them
  pub async fn cancel_for_handover(self: &Arc<Self>) {
    self.cancel_turn(false).await
  }

  async fn cancel_turn(self: &Arc<Self>, requeue: bool) {
    // Claude Code's project tools still running on an SSH host stop with the turn
    self.stop_remote_calls();
    let Some(proc) = ({
      let mut c = self.core.lock();
      // Summoned children outlive the tool call that started them, not the user's stop: each gets its own cancel, whatever
      // state the root turn is in
      let summoned = c.tree.relay_running();
      if !summoned.is_empty() {
        self.relay_cancel(&mut c, &summoned);
        self.touch(&mut c);
      }
      // Nothing they finished is delivered after a stop either
      c.relays.void(None);
      let proc = c.proc.clone();
      if proc.is_none() || !c.phase.running {
        None
      } else {
        if let Some(f) = c.usage.finish_refresh.take() {
          let _ = f.send(true);
        }
        c.perms.epoch += 1;
        proc
      }
    }) else {
      return;
    };
    self.log("cancel");
    let force = {
      let mut c = self.core.lock();
      // Nothing is on the wire yet: the prompt being staged never goes out, and stops waiting for its staging now
      if c.phase.staging {
        c.phase.staging_aborted = true;
        c.phase.staging_stop.notify_waiters();
        return;
      }
      self.cancel_all_permissions(&mut c);
      self.cancel_all_questions(&mut c);
      // A turn parked behind a background compaction has no request left on the wire; releasing the latch lets it settle
      if let Some(comp) = c.compaction.completion.as_mut() {
        comp.close();
      }
      // Before the cancel goes out, so no answer to a steer can stream in between
      if requeue {
        self.requeue_unanswered_steers(&mut c);
      }
      if let Some(sid) = c.acp_session_id.clone() {
        // A Factory prompt written after this cancel could start a fresh turn on the peer.
        if self.vendor.batches_prompts(&proc.init) {
          c.peer.idle = true;
          c.peer.droid_steers = None;
        }
        proc.notify("session/cancel", json!({ "sessionId": sid }));
      }
      // After the cancel, so Codex takes its host command's end as the stop's and not as a failure to retry
      self.stop_exec_commands();
      // An autonomous cycle has no prompt response to settle it, nor has a late reply's turn: the stop does
      if c.peer.autonomous || c.late.open {
        // The stop is the user's: the watcher that followed the late reply retires, a replay it is reading is dropped,
        // and what the CLI still streams of the reply is not followed
        if c.late.open {
          c.late.watch += 1;
          c.late.stopped = true;
        }
        self.end_detached(&mut c, TurnStop::Cancelled);
        self.touch(&mut c);
        return;
      }
      // Bound an unanswered `session/cancel`: if the agent's prompt handler wedged or died in a background task without
      // answering `session/prompt`, drop the process and settle the turn instead of leaving Working stuck forever.
      let started_at = c.state.turns.last().and_then(|t| match t {
        Turn::Agent(a) if a.stop.is_none() => a.started_at,
        _ => None,
      });
      let Some(started_at) = started_at else { return };
      let gen_id = c.proc_gen;
      let now = tokio::time::Instant::now();
      match c.phase.cancelling {
        Some((s, first)) if s == started_at && now.saturating_duration_since(first) >= CANCEL_FORCE_DEBOUNCE => Some((gen_id, started_at)),
        Some((s, _)) if s == started_at => None,
        _ => {
          c.phase.cancelling = Some((started_at, now));
          let me = self.clone();
          tokio::spawn(async move {
            tokio::time::sleep(CANCEL_FORCE_WAIT).await;
            me.force_cancel_unanswered(gen_id, started_at).await;
          });
          None
        }
      }
    };
    if let Some((gen_id, started_at)) = force {
      self.clone().force_cancel_unanswered(gen_id, started_at).await;
    }
  }

  /// Close an agent process that ignored `session/cancel` and left `session/prompt` unanswered, then settle the turn
  /// into an error notice so Retry reconnects cleanly.
  async fn force_cancel_unanswered(self: Arc<Self>, gen_id: u64, started_at: i64) {
    let (closing, next_gen) = {
      let mut c = self.core.lock();
      if c.proc_gen != gen_id
        || !c.phase.running
        || c.phase.cancelling.map(|(s, _)| s) != Some(started_at)
        || c.status == SessionStatus::Closed
      {
        return;
      }
      self.log("session/prompt did not settle after session/cancel; closing the agent process");
      let closing = self.drop_process(&mut c);
      (closing, c.proc_gen)
    };
    // Keep the turn claimed until the old CLI exits so an immediate Retry never collides with its native session lock.
    if let Some(closing) = closing {
      closing.await;
    }
    let mut c = self.core.lock();
    if c.proc_gen != next_gen || !c.phase.running || c.status == SessionStatus::Closed {
      return;
    }
    c.status = SessionStatus::Error;
    c.error = Some(t("host.cancelTimeout"));
    self.settle(&mut c, TurnStop::Cancelled, None);
    self.touch(&mut c);
  }
}

/// The agent turn a prompt opened, if the transcript still has it where it was put
pub(crate) fn agent_turn_mut(c: &mut Core, idx: usize, started_at: i64) -> Option<&mut AgentTurn> {
  match c.state.turns.get_mut(idx) {
    Some(Turn::Agent(a)) if a.started_at == Some(started_at) => Some(a),
    _ => None,
  }
}

pub(crate) use crate::acp::transcript::merge_usage;

pub(super) fn prompt_title(text: &str, attachments: &[Attachment]) -> String {
  crate::util::tidy_title(&summarize_prompt(text, attachments), TITLE_MAX)
}

/// First line of the text, or what was attached when there is no text
pub(crate) fn summarize_prompt(text: &str, attachments: &[Attachment]) -> String {
  let first = text.trim().split('\n').next().unwrap_or("").trim();
  if first.is_empty() { crate::acp::session::attachments::describe_drafts(attachments) } else { first.to_owned() }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::session::test_support::{attach_duplex, make_session};
  use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

  fn ready_session() -> (tempfile::TempDir, Arc<AcpSession>, tokio::io::DuplexStream) {
    let (dir, s) = make_session(json!({
      "id": "s-prompt", "agent": "hermes", "acpSessionId": "sid-1", "cwd": "/tmp", "title": "t",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "controls": { "modes": [], "options": [] }, "commands": []
    }));
    let (_proc, peer) = attach_duplex(&s, json!({ "protocolVersion": 1 }));
    s.core.lock().status = SessionStatus::Ready;
    (dir, s, peer)
  }

  #[tokio::test]
  async fn hermes_not_found_on_prompt_marks_error_with_details() {
    let (_dir, s, peer) = ready_session();
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      let mut lines = BufReader::new(r).lines();
      while let Ok(Some(line)) = lines.next_line().await {
        let req: Value = serde_json::from_str(&line).unwrap();
        if req["method"].as_str() == Some("session/prompt") {
          let resp = json!({
            "jsonrpc": "2.0", "id": req["id"],
            "error": { "code": -32603, "message": "Internal error", "data": { "details": "not_found" } }
          });
          w.write_all(format!("{resp}\n").as_bytes()).await.unwrap();
          w.flush().await.unwrap();
          break;
        }
      }
    });
    s.prompt("hi".into(), vec![], false, None, None).await;
    server.await.unwrap();
    let c = s.core.lock();
    assert!(!c.phase.running);
    assert_eq!(c.status, SessionStatus::Error);
    assert_eq!(c.error.as_deref(), Some("Internal error: not_found"));
  }

  async fn wait_until_prompt_open(s: &AcpSession) {
    while {
      let c = s.core.lock();
      !c.phase.running || c.phase.staging || c.state.turns.len() < 2
    } {
      tokio::task::yield_now().await;
    }
  }

  #[tokio::test(start_paused = true)]
  async fn unanswered_cancel_closes_wedged_process_and_clears_running() {
    let (_dir, s, _peer) = ready_session();
    let task = tokio::spawn(s.prompt("hi".into(), vec![], false, None, None));
    wait_until_prompt_open(&s).await;
    s.cancel().await;
    assert!(s.is_running(), "first cancel gives the agent a grace period");
    tokio::time::advance(CANCEL_FORCE_WAIT + Duration::from_secs(1)).await;
    task.await.unwrap();
    while s.is_running() {
      tokio::task::yield_now().await;
    }
    let c = s.core.lock();
    assert!(!c.phase.running);
    assert_eq!(c.status, SessionStatus::Error);
    assert!(c.error.as_deref().is_some_and(|e| e.contains("stop")), "{:?}", c.error);
  }

  #[tokio::test(start_paused = true)]
  async fn second_stop_after_debounce_forces_cancel_immediately() {
    let (_dir, s, _peer) = ready_session();
    let task = tokio::spawn(s.prompt("hi".into(), vec![], false, None, None));
    wait_until_prompt_open(&s).await;
    s.cancel().await;
    // An accidental immediate double-click stays in grace
    s.cancel().await;
    assert!(s.is_running());
    // A deliberate second Stop after the debounce forces teardown right away
    tokio::time::advance(CANCEL_FORCE_DEBOUNCE).await;
    s.cancel().await;
    task.await.unwrap();
    assert!(!s.is_running());
    assert_eq!(s.status(), SessionStatus::Error);
  }
}
