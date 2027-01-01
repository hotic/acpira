//! `session/update` routing: extension updates, subagent sessions, replay filtering and vendor corrections before the
//! normalizer, then the usage / plan / activity bookkeeping after it

use std::sync::Arc;

use serde_json::Value;

use acpira_shared::model_shapes::is_model_control;
use acpira_shared::models::fusion_sidekick;
use acpira_shared::transcript::*;

use crate::acp::session::compaction::CompactionCompletion;
use crate::acp::session::failure::failure_of;
use crate::acp::session::{AcpSession, Core, late_reply};
use crate::acp::transcript::normalize::{WAKEUP_VERBS, activity_of, apply_async_task, apply_goal, apply_update, find_tool, mark_responded};
use crate::acp::transcript::plans::{capture_plan, plan_documents};
use crate::acp::transcript::subagent_tree::{Route, RouteCtx, native_sidekick_call};
use crate::acp::transcript::title::is_title_user_turn;
use crate::acp::transport::wire::{ExtensionUpdate, extension_of};
use crate::acp::vendors::{Vendor, antigravity, claude_autonomous, claude_wakeup, claude_window, codex_notices, droid_core, droid_usage, goal, hermes, omp, steering};
use crate::util::now_ms;

const RUNNING_KINDS: [&str; 6] =
  ["user_message_chunk", "agent_message_chunk", "agent_thought_chunk", "tool_call", "tool_call_update", "plan"];

impl AcpSession {
  pub(crate) fn on_update(self: &Arc<Self>, mut n: Value) {
    let session_id = n.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut u = n.get_mut("update").map(Value::take).unwrap_or(Value::Null);
    let kind = u.get("sessionUpdate").and_then(Value::as_str).unwrap_or("").to_owned();
    // A stand-in CLI's project tools on an SSH host read as its native tools
    self.nativize_remote(&session_id, &kind, &mut u);
    let mut c = self.core.lock();
    // A replay read for what a background command left behind (`late_reply.rs`): none of it is a live update
    if c.acp_session_id.as_deref() == Some(session_id.as_str())
      && let Some(replay) = c.late.capture.as_mut()
    {
      if RUNNING_KINDS.contains(&kind.as_str()) {
        replay.push(u);
      }
      return;
    }
    // What a background command leaves behind, streamed with no prompt running (`late_reply.rs`)
    if n.get(late_reply::REPLAYED).is_none() && !self.late_live(&mut c, &session_id, &kind, &u) {
      return;
    }
    if c.phase.editing {
      if matches!(kind.as_str(), "available_commands_update" | "usage_update") || crate::acp::transport::wire::raw_extension(&u).is_some() {
        let generation = c.proc_gen;
        if let Some(obj) = n.as_object_mut() {
          obj.insert("update".to_owned(), u);
        }
        c.phase.edit_notifications.push(serde_json::json!({ "generation": generation, "notification": n }));
      }
      return;
    }
    if let Some(ext) = extension_of(&u, &|line| self.log(line)) {
      self.apply_extension(&mut c, &session_id, ext);
      return;
    }
    if c.acp_session_id.as_deref().is_some_and(|a| a != session_id) {
      if !c.replaying
        && let Some(dropped) = self.codex_drop(&mut c, &session_id, &kind, &u, false)
      {
        drop(c);
        self.log_codex_drop(dropped);
        return;
      }
      if c.tree.has_peer_session(&session_id) {
        // Replay content is dropped for a node restored from the record
        if !c.replaying || !c.tree.peer_restored(&session_id) {
          let turn_index = current_turn_index(&c);
          let node = c.tree.node_for_peer(&session_id);
          let Core { tree, state, relays, .. } = &mut *c;
          if let Some(node) = node {
            tree.apply_child(&node, &u, &mut RouteCtx { turn_index, root_turns: &mut state.turns });
            relays.note_child_update(&node);
          }
          // A child's question tool input names its options' descriptions, like the root's
          if matches!(kind.as_str(), "tool_call" | "tool_call_update") {
            c.questions.raw.remember(&session_id, &u);
          }
          self.drain_terminal(&mut c);
        }
        self.touch(&mut c);
      } else {
        c.tree.buffer_orphan(&session_id, u);
      }
      return;
    }
    // Codex brackets every turn with threadStatus: idle during a prompt means that turn is over (no steering into it), and
    // idle while a steer's detached turn runs ends that turn
    if kind == "session_info_update"
      && !c.replaying
      && let Some(idle) = steering::thread_idle(&u)
    {
      c.peer.status_seen = true;
      if !idle {
        self.open_goal_continuation(&mut c);
        c.peer.idle = false;
      } else if c.peer.detached {
        self.end_detached(&mut c, TurnStop::EndTurn);
      } else if c.phase.running {
        c.peer.idle = true;
      }
    }
    // Conversation content cannot belong to a session that does not exist yet (pi-acp's banner during session/new)
    if c.acp_session_id.is_none()
      && c.status == SessionStatus::Starting
      && ["agent_message_chunk", "agent_thought_chunk", "tool_call", "tool_call_update", "plan"].contains(&kind.as_str())
    {
      drop(c);
      self.log(&format!("startup {kind} ignored (no session yet)"));
      return;
    }
    // Hidden modes, or none at all: pi-acp echoes every thinking pick as a mode update that selects nothing here
    if kind == "current_mode_update" && (self.def().ignore_modes || c.state.controls.modes.is_empty()) {
      return;
    }
    // yolo is host-side state: a mode pushed by the CLI must not drag the UI back (split agents map it in access_mode_update)
    if c.perms.auto_approve && kind == "current_mode_update" && c.access.offered.is_empty() {
      u["currentModeId"] = Value::from("yolo");
    }
    if c.replaying && RUNNING_KINDS.contains(&kind.as_str()) {
      return;
    }
    if c.replaying && kind == "session_info_update" && failure_of(u.get("_meta"), None).is_some() {
      return;
    }
    // ACP notices are live events, not history: a replay that repeats one must not stack another row on every reopen
    if c.replaying && kind == "notice" {
      return;
    }
    if let Some(dropped) = self.codex_drop(&mut c, &session_id, &kind, &u, true) {
      drop(c);
      self.log_codex_drop(dropped);
      return;
    }
    if c.phase.running
      && kind == "session_info_update"
      && let Some(f) = failure_of(u.get("_meta"), None).filter(|f| f.severity == Severity::Error)
    {
      c.turn_failure = Some(f);
    }
    if !c.replaying
      && let Some(comp) = c.compaction.completion.as_mut()
    {
      comp.update(&u);
    }
    // Nothing holds steers back any more (the agent's own mid-turn compaction ended, the card agy waited on was answered,
    // which its next update follows): the held ones go in now
    if c.phase.running
      && !c.queue.held_steers.is_empty()
      && !c.compaction.completion.as_ref().is_some_and(CompactionCompletion::running)
      && !self.card_holds_steer(&c)
    {
      let me = self.clone();
      tokio::spawn(async move { me.steer_held().await });
    }
    // Only an initial native-session import (`session/load` while starting) populates user turns from
    // `user_message_chunk`. Any live echo — mid-turn or arriving late after `session/prompt` settles (e.g.
    // `agy acp` flushing a cancelled prompt's echo after returning `cancelled`) — belongs to a turn the host owns.
    if kind == "user_message_chunk" && !(c.lineage.import_pending && c.status == SessionStatus::Starting) {
      return;
    }
    if kind == "session_info_update"
      && let Some(title) = u.get("title").and_then(Value::as_str).filter(|x| !x.is_empty())
      && (c.lineage.agent_title_muted || c.lineage.renamed || self.keeps_agy_summary(&c, title))
    {
      let head: String = title.chars().take(60).collect();
      self.log(&format!("agent title ignored: {head}"));
      u["title"] = Value::Null;
    }
    // Droid resume re-emits last-call occupancy, even when the native worker just compacted those messages.
    // Keep the stale mark until the figure changes or a new model turn supplies its own snapshot.
    if self.vendor == Vendor::Droid && kind == "usage_update"
      && (!c.phase.running || c.compaction.completion.as_ref().is_some_and(CompactionCompletion::running))
      && let Some(before) = c.state.usage.and_then(|v| v.compacted_from)
      && u.get("used").and_then(Value::as_f64) == Some(before.0)
    {
      return;
    }
    if self.vendor.corrects_window()
      && kind == "usage_update"
      && let Some(size) = u.get("size").and_then(Value::as_f64)
    {
      c.usage.reported_window = Some(size);
      if let Some(w) = claude_window::correct(c.account_id.as_deref(), &c.state.controls, size, &crate::model_catalog::current()) {
        u["size"] = w.into();
      }
    }
    if self.vendor == Vendor::Droid
      && kind == "usage_update"
      && let Some(size) = u.get("size").and_then(Value::as_f64)
      && let Some(w) = droid_usage::correct_window(&c.state.controls, size, &crate::model_catalog::current())
    {
      u["size"] = w.into();
    }
    if self.vendor.command_receipt() && matches!(kind.as_str(), "tool_call" | "tool_call_update") {
      antigravity::tidy_command(&mut u);
    }
    if self.vendor.omp_output() && matches!(kind.as_str(), "tool_call" | "tool_call_update") {
      omp::tidy_tool(&mut u);
    }
    if self.vendor.hermes_output() {
      if matches!(kind.as_str(), "tool_call" | "tool_call_update") {
        hermes::tidy_tool(&mut u);
      }
      if kind == "agent_message_chunk"
        && let Some(text) = u.get("content").filter(|x| x.get("type").and_then(Value::as_str) == Some("text")).and_then(|x| x.get("text")).and_then(Value::as_str)
        && hermes::reasoning_recap(text, current_reply(&c.state.turns))
      {
        self.log("reasoning projection ignored");
        return;
      }
    }
    if kind == "agent_message_chunk"
      && let Some(banner) = c.startup_banner.clone()
      && u.get("content").and_then(|x| x.get("type")).and_then(Value::as_str) == Some("text")
      && u["content"].get("text").and_then(Value::as_str) == Some(banner.as_str())
    {
      self.log("startup banner ignored");
      c.startup_banner = None;
      return;
    }
    // Claude Code's "Goal set: …" answer to the `/goal` command just sent (as a prompt, or steered in by a goal control)
    // repeats the goal row
    if kind == "agent_message_chunk"
      && self.vendor.echoes_goal_command()
      && u.get("content").and_then(|x| x.get("type")).and_then(Value::as_str) == Some("text")
      && let Some(text) = u["content"].get("text").and_then(Value::as_str)
    {
      let steered = c.goal_steered.as_deref().is_some_and(|sent| goal::is_command_echo(text, sent));
      if steered || last_sent_text(&c.state.turns).is_some_and(|sent| goal::is_command_echo(text, sent)) {
        if steered {
          c.goal_steered = None;
        }
        self.log("goal command echo ignored");
        return;
      }
    }
    // A goal snapshot (codex-acp / claude-agent-acp goal extension); a replayed history restores it without rows
    if kind == "session_info_update"
      && let Some(next) = goal::snapshot_of(&u)
    {
      let mark = !c.replaying;
      apply_goal(&mut c.state, next, mark);
    }
    let turn_index = current_turn_index(&c);
    // Antigravity child subagent / swarm worker tool calls (`<child_uuid>:<inner_id>`) arrive on the root stream:
    // route them into their child node before root normalization so they never split root text or flood the timeline
    if self.vendor == Vendor::Antigravity {
      let root = c.acp_session_id.clone();
      let consumed = {
        let Core { tree, state, .. } = &mut *c;
        tree.route_antigravity_child(&u, root.as_deref(), &mut RouteCtx { turn_index, root_turns: &mut state.turns })
      };
      if consumed {
        self.drain_terminal(&mut c);
        self.schedule_antigravity_subagents(&mut c, true);
        self.touch(&mut c);
        return;
      }
    }
    // The agent's own sidekick (Devin Fusion) never names its model: the picked pair's name does
    if native_sidekick_call(&u) {
      let pair = c.state.controls.options.iter().find(|o| o.category.as_deref() == Some("model")).and_then(|m| {
        let picked = m.options.iter().find(|o| Some(&o.id) == m.value.as_ref())?;
        fusion_sidekick(&picked.name)
      });
      let (model, effort) = pair.unzip();
      c.tree.set_native_sidekick(model, effort.filter(|e| !e.is_empty()));
    }
    // An Antigravity orchestrator hands its plan to its execution model inside the session (`orchestrator.rs`): the
    // model the session runs decides whether a hand-off opens a sidekick round
    if self.vendor == Vendor::Antigravity && antigravity::plan_relay_of(&u).is_some() {
      let model = c.state.controls.options.iter().find(|o| is_model_control(o)).and_then(|m| m.value.clone());
      let worker = model.filter(|id| antigravity::is_orchestrator(id)).map(|_| antigravity::worker_name(antigravity::ORCHESTRATOR_WORKER, &c.state.controls.options));
      c.tree.set_orchestrator(worker);
    }
    let routed = {
      let Core { tree, state, .. } = &mut *c;
      tree.route_root(&u, &mut RouteCtx { turn_index, root_turns: &mut state.turns })
    };
    self.drain_terminal(&mut c);
    if matches!(routed, Route::Consumed) {
      // A round of the orchestrator's executor learns the model it runs on from the session's transcript
      self.schedule_antigravity_subagents(&mut c, true);
      self.touch(&mut c);
      return;
    }
    // Capture pre-update live-turn shape so streaming chunks can mark exact DirtyTurns and skip refine_controls.
    let stream_kind = matches!(kind.as_str(), "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update");
    let turns_before = c.state.turns.len();
    let (
      last_blocks_before,
      idle_before,
      responded_before,
      retry_before,
      had_activity,
      open_retry_before,
      continuing_tail_len,
    ) = if stream_kind {
      match c.state.turns.last() {
        Some(Turn::Agent(a)) => {
          let tail_len = match (kind.as_str(), a.blocks.last()) {
            ("agent_message_chunk", Some(AgentBlock::Text(t))) if t.streaming == Some(true) => Some(t.markdown.len()),
            ("agent_thought_chunk", Some(AgentBlock::Thought(t))) if t.streaming == Some(true) => Some(t.text.len()),
            _ => None,
          };
          let open_retry = a
            .blocks
            .iter()
            .rev()
            .any(|b| matches!(b, AgentBlock::Notice(n) if n.retry.as_ref().is_some_and(|r| r.status == ToolStatus::InProgress)));
          (Some(a.blocks.len()), a.idle_ms, a.responded_at, a.retry.clone(), a.activity.is_some(), open_retry, tail_len)
        }
        _ => (None, None, None, None, false, false, None),
      }
    } else {
      (None, None, None, None, false, false, None)
    };
    let tool_loc_before = if matches!(kind.as_str(), "tool_call" | "tool_call_update") {
      u.get("toolCallId").and_then(Value::as_str).and_then(|id| crate::acp::transcript::normalize::find_tool(&c.state.turns, id))
    } else {
      None
    };
    let has_async_tasks_before = matches!(kind.as_str(), "tool_call" | "tool_call_update") && !c.state.tasks.tasks.is_empty();
    let tree_stamp_before = c.tree.summary_stamp();
    let mode_before = (kind == "tool_call_update" && self.vendor.plan_exit_in_tool_output()).then(|| c.state.controls.mode_id.clone());
    // Claude's task-notification followups stream with no prompt on the wire: show them running only after routing
    // child updates. A nested tool from a detached child can look like ordinary content, but it must not reopen the root.
    let was_running = c.phase.running;
    self.open_autonomous(&mut c, &kind);
    let title_before = (kind == "session_info_update").then(|| c.state.title.clone());
    // Droid moving the session onto a Droid Core model on its own once Standard usage ran out: refused before it shows
    if kind == "config_option_update"
      && self.vendor == Vendor::Droid
      && !c.replaying
      && c.droid_core.own_picks == 0
      && let Some(swap) = droid_core::swap_of(&c.state.controls, &u)
    {
      self.refuse_core_swap(&mut c, swap);
      return;
    }
    // Antigravity sends model-less config_option_update notifications (e.g. after session/set_mode) while its model
    // catalog is transiently unavailable: keep existing model controls instead of wiping them, and clear the missing
    // flag once a full list arrives.
    if kind == "config_option_update" && self.vendor == Vendor::Antigravity {
      if !crate::acp::session::controls::wire_has_model_option(u.get("configOptions")) {
        c.picks.controls_missing = true;
        if crate::acp::session::controls::has_model_control(&c.state.controls.options) {
          return;
        }
      } else {
        c.picks.controls_missing = false;
      }
    }
    if !apply_update(&mut c.state, &u) {
      return;
    }
    if kind == "available_commands_update" {
      c.command_skill_paths = super::inline_skills::extract_command_skill_paths(&u);
    }
    // Only the root reply can anchor a fork. A subsequent tool or unaddressed reply invalidates an earlier message.
    if matches!(self.vendor, Vendor::Claude | Vendor::Codex | Vendor::Antigravity)
      && matches!(kind.as_str(), "agent_message_chunk" | "tool_call" | "agent_thought_chunk")
      && let Some(Turn::Agent(a)) = c.state.turns.last_mut()
    {
      let id = u.get("messageId").and_then(Value::as_str).filter(|id| !id.trim().is_empty());
      if kind != "agent_message_chunk" || id.is_none() {
        a.acp_fork_point = None;
      } else if let Some(id) = id
        && !a.acp_fork_point.as_ref().is_some_and(|p| p.message_id == id && p.session_id == session_id)
      {
        a.acp_fork_point = Some(AcpForkPoint { session_id: session_id.clone(), message_id: id.to_owned() });
      }
    }
    // If Droid emitted its 250k compaction cap before advertising the model select, correct it once the model is known.
    if self.vendor == Vendor::Droid
      && kind == "config_option_update"
      && let Some(size) = c.state.usage.map(|u| u.size.0)
      && let Some(w) = droid_usage::correct_window(&c.state.controls, size, &crate::model_catalog::current())
      && let Some(usage) = c.state.usage.as_mut()
    {
      usage.size = crate::acp::session::num(w);
    }
    // A split agent's mode report: a level's mode becomes the approval level (`access.rs`)
    if kind == "current_mode_update" {
      self.access_mode_update(&mut c);
    }
    if !c.replaying {
      self.emit_update(&mut c, &kind, &u);
      // A thought or reply text this update closed: a plugin may split it into thought and reply parts
      self.plugin_settled(&mut c, false);
      // The agent titled the session: a plugin may title it otherwise
      if let Some(before) = title_before
        && let Some(title) = c.state.title.clone().filter(|t| before.as_ref() != Some(t))
      {
        c.lineage.agent_titled = true;
        self.plugin_title(title, "agent", None);
      }
    }
    if kind == "usage_update" {
      c.usage.notifications = true;
      c.usage.revision += 1;
      if let Some(f) = c.usage.finish_refresh.take() {
        let _ = f.send(false);
      }
      c.usage.clear_timer();
      // The autonomous cycle's result: its snapshot is stamped on the turn above, now it settles
      if c.peer.autonomous && claude_autonomous::cycle_ended(&u) {
        self.end_detached(&mut c, TurnStop::EndTurn);
        self.touch(&mut c);
        return;
      }
      // The stopped cycle's own result: nothing more of it follows, the next cycle may open
      if c.peer.autonomous_blocked && !c.phase.running && claude_autonomous::cycle_ended(&u) {
        c.peer.autonomous_blocked = false;
        self.log("stopped autonomous cycle settled");
      }
    } else if c.phase.running {
      self.schedule_usage_poll(&mut c);
    }
    let mut plan_captured = false;
    let mut agy_delegated_any = false;
    if matches!(kind.as_str(), "tool_call" | "tool_call_update") {
      let agy_delegated = {
        let Core { tree, state, replaying, .. } = &mut *c;
        tree.annotate_root(&u, !*replaying, &mut RouteCtx { turn_index, root_turns: &mut state.turns });
        self.vendor == Vendor::Antigravity
          && tree.annotate_antigravity_root(&u, &mut RouteCtx { turn_index, root_turns: &mut state.turns })
      };
      agy_delegated_any = agy_delegated;
      if agy_delegated {
        self.schedule_antigravity_subagents(&mut c, true);
      }
      if self.track_antigravity_swarm_call(&mut c, &u) {
        agy_delegated_any = true;
      }
      if self.track_antigravity_task_call(&mut c, &u) {
        agy_delegated_any = true;
      }
      // A delegation that named its child session: the CLI streams the child once it is loaded (`child_sessions.rs`)
      self.load_child_sessions(&mut c);
      // A run the engine opened from a SendMessage result is read from its sidechain log (`workflow_logs.rs`)
      self.schedule_workflow_logs(&mut c);
      self.relay_annotate(&mut c, &u, turn_index);
      self.drain_terminal(&mut c);
      c.questions.raw.remember(&session_id, &u);
      let plan = capture_plan(&mut c.state.turns, &u);
      plan_captured = plan.is_some();
      // Kimi 0.41.0 confirms the plan exit in tool output but omits current_mode_update
      let tool_call_id = u.get("toolCallId").and_then(Value::as_str).unwrap_or("");
      if self.vendor.plan_exit_in_tool_output()
        && let Some(pid) = plan
        && plan_documents(&c.state.turns).iter().any(|p| p.id == pid && p.approval_tool_call_id.as_deref() == Some(tool_call_id))
        && u.get("status").and_then(Value::as_str) == Some("completed")
        && u.get("rawOutput").and_then(Value::as_str).is_some_and(|o| o.starts_with("Exited plan mode. Plan mode deactivated."))
      {
        c.state.controls.mode_id = Some("default".into());
      }
      // Claude's ScheduleWakeup: its row's packets set or cancel the session's pending wakeup
      if self.vendor.autonomous_cycles() && !c.replaying && is_wakeup_row(&c.state.turns, tool_call_id) && c.wake.observe(&u, now_ms()) {
        self.watch_wake(&c);
      }
    }
    let same_live_turn = stream_kind
      && c.pending_prompt.is_none()
      && c.state.turns.len() == turns_before
      && last_blocks_before.is_some()
      && mode_before.as_ref().is_none_or(|m| *m == c.state.controls.mode_id);
    let (same_block_count, tail_still_streaming_and_grew, retry_changed, last_is_compaction) = if same_live_turn {
      match c.state.turns.last() {
        Some(Turn::Agent(a)) => {
          let same_len = Some(a.blocks.len()) == last_blocks_before;
          let grew = continuing_tail_len.is_some_and(|before_len| match (kind.as_str(), a.blocks.last()) {
            ("agent_message_chunk", Some(AgentBlock::Text(t))) => t.streaming == Some(true) && t.markdown.len() > before_len,
            ("agent_thought_chunk", Some(AgentBlock::Thought(t))) => t.streaming == Some(true) && t.text.len() > before_len,
            _ => false,
          });
          let compaction = matches!(a.blocks.last(), Some(AgentBlock::Compaction(_)));
          (same_len, grew, a.retry != retry_before, compaction)
        }
        _ => (false, false, true, false),
      }
    } else {
      (false, false, true, false)
    };
    // Pure tail append: tail stayed streaming, its text actually grew (excluding compaction/retry markers), no retry
    // row/label changed, and block count did not change.
    let pure_tail_chunk = tail_still_streaming_and_grew && same_block_count && !retry_changed && !open_retry_before;
    let mut activity_changed = false;
    if c.phase.running && !(pure_tail_chunk && had_activity) {
      let activity = activity_of(&c.state.turns);
      if let Some(Turn::Agent(last)) = c.state.turns.last_mut()
        && last.activity != activity
      {
        last.activity = activity;
        activity_changed = true;
      }
    }
    if same_live_turn {
      let (idle_after, responded_after) = match c.state.turns.last() {
        Some(Turn::Agent(a)) => (a.idle_ms, a.responded_at),
        _ => (None, None),
      };
      let head_changed = activity_changed || retry_changed || idle_after != idle_before || responded_after != responded_before;
      let tree_changed = c.tree.summary_stamp() != tree_stamp_before;
      let dirty = if pure_tail_chunk {
        let mut d = acpira_shared::session_patch::DirtyTurns::CLEAN;
        d.mark_live_block(last_blocks_before.unwrap_or(1).saturating_sub(1));
        if head_changed {
          d.mark_live_head();
        }
        d
      } else if matches!(kind.as_str(), "tool_call" | "tool_call_update") {
        let cross_turn_risk = plan_captured
          || agy_delegated_any
          || has_async_tasks_before
          || tree_changed
          || open_retry_before
          || tool_loc_before.is_some_and(|(ti, _)| ti + 1 < turns_before);
        if cross_turn_risk {
          acpira_shared::session_patch::DirtyTurns::ALL
        } else if kind == "tool_call_update" {
          if let Some((_, bi)) = tool_loc_before.filter(|_| same_block_count) {
            let mut d = acpira_shared::session_patch::DirtyTurns::CLEAN;
            // A paired question tool moving to `failed` becomes visible in `splitPlanSections` and can stamp an
            // earlier final/plan stretch boundary inside `mark_responded`
            if u.get("status").and_then(Value::as_str) == Some("failed") {
              d.mark_live_block(0);
            } else {
              d.mark_live_block(bi);
            }
            if head_changed {
              d.mark_live_head();
            }
            d
          } else if tool_loc_before.is_some() {
            let mut d = acpira_shared::session_patch::DirtyTurns::CLEAN;
            d.mark_live_block(0);
            d.mark_live_head();
            d
          } else {
            acpira_shared::session_patch::DirtyTurns::ALL
          }
        } else {
          // New `tool_call` in live turn (or merging into an open tool in the live turn): earlier turns stay clean.
          let mut d = acpira_shared::session_patch::DirtyTurns::CLEAN;
          d.mark_live_block(0);
          d.mark_live_head();
          d
        }
      } else if kind == "agent_message_chunk" && (same_block_count || last_is_compaction || retry_changed || open_retry_before) {
        // Non-growing or compaction/retry-bearing message chunks can settle an earlier turn's compaction row or retry notice.
        acpira_shared::session_patch::DirtyTurns::ALL
      } else {
        // New text/thought block appended on the live turn: earlier turns stay clean.
        let mut d = acpira_shared::session_patch::DirtyTurns::CLEAN;
        d.mark_live_block(0);
        d.mark_live_head();
        d
      };
      // Only a growing text/thought block on the same running turn leaves every list fact intact.
      self.touch_stream(&mut c, dirty, pure_tail_chunk && was_running && !tree_changed);
    } else {
      self.touch(&mut c);
    }
    // Kimi reports usage after the prompt response: re-evaluate only the live, successfully completed user turn
    let reevaluate =
      !c.replaying && !c.phase.running && c.compaction.auto_eligible && matches!(kind.as_str(), "usage_update" | "available_commands_update");
    drop(c);
    if reevaluate {
      self.after_prompt(false, TurnStop::EndTurn);
    }
  }

  /// The list reads the pending wakeup at every push, but past its grace nothing else would push: a wakeup that never
  /// fired (the CLI dropped it) leaves the background state here
  fn watch_wake(self: &Arc<Self>, c: &Core) {
    let Some(at) = c.wake.at else { return };
    let me = self.clone();
    tokio::spawn(async move {
      let wait = (at + claude_wakeup::GRACE_MS - now_ms()).max(0);
      tokio::time::sleep(std::time::Duration::from_millis(wait as u64)).await;
      let mut c = me.core.lock();
      if c.wake.at == Some(at) {
        c.wake.at = None;
        me.touch(&mut c);
      }
    });
  }

  /// Apply parked lifecycle frames under the same lock as the edit decision. A later terminal
  /// event cannot overtake an earlier spawn, or attach to a new peer reusing the same task id.
  pub(super) fn settle_edit_lifecycle(self: &Arc<Self>, c: &mut Core) {
    for mut entry in std::mem::take(&mut c.phase.edit_notifications) {
      if entry["generation"].as_u64() != Some(c.proc_gen) {
        continue;
      }
      let n = &entry["notification"];
      let Some(ext) = extension_of(&n["update"], &|line| self.log(line)) else {
        c.phase.edit_notifications.push(entry["notification"].take());
        continue;
      };
      if let Some(peer) = n["sessionId"].as_str()
        && (c.acp_session_id.as_deref() == Some(peer) || c.tree.has_peer_session(peer))
      {
        self.apply_extension(c, peer, ext);
      }
    }
  }

  fn apply_extension(self: &Arc<Self>, c: &mut Core, session_id: &str, ext: ExtensionUpdate) {
    match ext {
      ExtensionUpdate::Ignored(k) => self.log(&format!("{k} ignored")),
      ExtensionUpdate::AsyncTask(e) => self.async_task_update(c, session_id, &e),
      ExtensionUpdate::Workflow(w) => {
        // Raw frames only arrive live; a workflow run under a child session is not observed, so only the root's count
        if c.replaying || c.acp_session_id.as_deref() != Some(session_id) {
          self.log(&format!("workflow progress on {session_id} ignored"));
        } else {
          let turn_index = current_turn_index(c);
          let Core { tree, state, .. } = c;
          let changed = tree.workflow_progress(w, &mut RouteCtx { turn_index, root_turns: &mut state.turns });
          // An agent with an id has a sidechain log to follow (`workflow_logs.rs`)
          self.schedule_workflow_logs(c);
          if !changed {
            return;
          }
          mark_responded(&mut c.state);
          self.drain_terminal(c);
        }
      }
      ExtensionUpdate::Lifecycle(l) => {
        let root = c.acp_session_id.clone();
        let turn_index = current_turn_index(c);
        let Core { tree, state, .. } = c;
        tree.lifecycle(session_id, root.as_deref(), l, &mut RouteCtx { turn_index, root_turns: &mut state.turns });
        if !c.replaying {
          mark_responded(&mut c.state);
        }
        self.drain_terminal(c);
        // A resumed native run is read from its sidechain log (`workflow_logs.rs`)
        self.schedule_workflow_logs(c);
      }
    }
    self.touch(c);
  }

  /// An AIR async task lands on the transcript of the session whose stream carried it
  pub(crate) fn async_task_update(&self, c: &mut Core, peer: &str, e: &crate::acp::transport::wire::AsyncTaskEvent) {
    if c.replaying {
      return;
    }
    let root = c.acp_session_id.as_deref() == Some(peer);
    c.task_peer.insert(e.async_task_id.clone(), peer.to_owned());
    if root {
      apply_async_task(&mut c.state, e);
      // A workflow's agents end with its run (`SubagentTree::workflow_ended`); only workflow agents carry the task id
      if let Some(st) = e.state.filter(|s| matches!(s, AsyncTaskState::Completed | AsyncTaskState::Failed | AsyncTaskState::Stopped)) {
        c.tree.workflow_ended(&e.async_task_id, st);
        self.drain_terminal(c);
        // The agents it ended still get their last lines read
        self.schedule_workflow_logs(c);
      }
      return;
    }
    match c.tree.task_state(peer) {
      Some((state, node)) => {
        if apply_async_task(state, e) {
          c.tree.bump(&node);
        }
      }
      None => {
        c.task_peer.remove(&e.async_task_id);
        self.log(&format!("async task {} on unknown session {peer} dropped", e.async_task_id));
      }
    }
  }

  fn agy_cjk_prompt<'a>(&self, c: &'a Core) -> Option<&'a UserTurn> {
    if self.vendor != Vendor::Antigravity || c.lineage.import_pending || c.lineage.imported_from.is_some() {
      return None;
    }
    let turns = c.lineage.title_turns(&c.state.turns);
    let user = turns.iter().find(|t| is_title_user_turn(t))?.as_user()?;
    antigravity::has_cjk(&user.text).then_some(user)
  }

  pub(super) fn needs_agy_title_translation(&self, c: &Core) -> bool {
    c.lineage.agent_titled && self.agy_cjk_prompt(c).is_some() && c.state.title.as_deref().is_some_and(antigravity::english_title)
  }

  /// An English summary beats the temporary first line. A late or replayed one must not displace a
  /// localized summary, including after a reopen where the source of the saved title is no longer known.
  fn keeps_agy_summary(&self, c: &Core, title: &str) -> bool {
    let Some(user) = self.agy_cjk_prompt(c) else { return false };
    let Some(current) = c.state.title.as_deref() else { return false };
    antigravity::english_title(title) && antigravity::has_cjk(current)
      && (c.lineage.agent_titled || current != super::prompt::prompt_title(&user.text, user.attachments.as_deref().unwrap_or_default()))
  }

  /// Vendor of the CLI that emitted this `session/update`: a summoned child's harness agent, else the root session's
  fn update_vendor(&self, c: &Core, session_id: &str) -> Vendor {
    if let Some(thread) = session_id.strip_prefix("relay:")
      && let Some(r) = c.tree.relay_latest(thread)
    {
      return Vendor::of(self.deps.registry.protocol_id(&r.harness.agent));
    }
    self.vendor
  }

  /// Whether a Codex startup / config notice or MCP startup pseudo tool call should be dropped from the transcript.
  /// Child streams (`allow_toast == false`: summoned `relay:` and native Codex children) log MCP startup failures
  /// without toasting, and root streams deduplicate identical failure toasts per session and engine.
  fn codex_drop(&self, c: &mut Core, session_id: &str, kind: &str, u: &Value, allow_toast: bool) -> Option<CodexDrop> {
    if self.update_vendor(c, session_id) != Vendor::Codex {
      return None;
    }
    if kind == "notice" {
      let turn_seen = if let Some(thread) = session_id.strip_prefix("relay:") {
        c.relays.procs.get(thread).is_some_and(|rp| rp.turn_seen)
      } else if c.acp_session_id.as_deref().is_some_and(|a| a != session_id) {
        // Native Codex child: already spawned inside a turn; still drop global config / deprecation / resume warnings
        true
      } else {
        c.proc_turn_seen
      };
      if codex_notices::drop_on_update(u, turn_seen) {
        let head: String = u.get("title").and_then(Value::as_str).unwrap_or("").lines().next().unwrap_or("").chars().take(80).collect();
        return Some(CodexDrop::Notice(head));
      }
    }
    // codex-acp reports MCP startup skips/failures as failed `tool_call` updates after session/new or resume:
    // keep them out of the transcript so they never fabricate an empty "Done" turn or append to an older turn
    if matches!(kind, "tool_call" | "tool_call_update")
      && let Some(report) = codex_notices::mcp_startup_report(u)
    {
      let toast = if allow_toast && matches!(report, codex_notices::McpStartupReport::Failed { .. }) {
        let text = report.toast_text();
        c.codex_mcp_toasted.insert(text.clone()).then_some(text)
      } else {
        None
      };
      return Some(CodexDrop::Mcp { report, toast });
    }
    None
  }

  fn log_codex_drop(&self, dropped: CodexDrop) {
    match dropped {
      CodexDrop::Notice(head) => self.log(&format!("codex notice ignored: {head}")),
      CodexDrop::Mcp { report, toast } => match &report {
        codex_notices::McpStartupReport::Skipped { server, detail } => {
          self.log(&format!("codex MCP `{server}` skipped: {detail}"));
        }
        codex_notices::McpStartupReport::Failed { server, detail } => {
          self.log(&format!("codex MCP `{server}` startup failed: {detail}"));
          if let Some(text) = toast
            && self.deps.policy.note_mcp_failure_toast(&text)
          {
            self.notify(&text);
          }
        }
      },
    }
  }
}

enum CodexDrop {
  Notice(String),
  Mcp { report: codex_notices::McpStartupReport, toast: Option<String> },
}

/// The newest text the host sent the agent: the last steer into the current agent turn, else the prompt that opened it
/// The running agent turn's last text block: the final reply, after any interim text that went before its tools
fn current_reply(turns: &[Turn]) -> &str {
  let Some(Turn::Agent(a)) = turns.last() else { return "" };
  a.blocks.iter().rev().find_map(|b| if let AgentBlock::Text(t) = b { Some(t.markdown.as_str()) } else { None }).unwrap_or("")
}

fn last_sent_text(turns: &[Turn]) -> Option<&str> {
  for t in turns.iter().rev() {
    match t {
      Turn::User(u) => return Some(&u.text),
      Turn::Agent(a) => {
        if let Some(s) = a.blocks.iter().rev().find_map(|b| match b {
          AgentBlock::Steer(s) => Some(s.text.as_str()),
          _ => None,
        }) {
          return Some(s);
        }
      }
    }
  }
  None
}

/// The root agent turn a new subagent anchors to: the live one, or the index the next update is about to open
pub(crate) fn current_turn_index(c: &Core) -> usize {
  match c.state.turns.last() {
    Some(Turn::Agent(_)) => c.state.turns.len() - 1,
    _ => c.state.turns.len(),
  }
}

/// The row of a Claude `ScheduleWakeup` call, as `merge_tool` named it
fn is_wakeup_row(turns: &[Turn], id: &str) -> bool {
  find_tool(turns, id).is_some_and(|(ti, bi)| {
    matches!(turns[ti].as_agent().and_then(|a| a.blocks.get(bi)), Some(AgentBlock::ToolCall(tc)) if tc.verb_key.as_deref().is_some_and(|k| WAKEUP_VERBS.contains(&k)))
  })
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use parking_lot::Mutex;
  use serde_json::json;

  use acpira_shared::transcript::{AgentBlock, AgentTurn, SessionStatus, ToolContent, Turn, TurnStop, UserTurn};

  use crate::acp::agents::registry::AgentRegistry;
  use crate::acp::session::{AcpSession, Core, InertPolicy, SessionDeps};
  use crate::acp::vendors::Vendor;
  use crate::store::transcript_store::TranscriptStore;

  fn codex_session() -> (Arc<AcpSession>, Arc<Mutex<Vec<String>>>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let notices = Arc::new(Mutex::new(Vec::new()));
    let notify_sink = notices.clone();
    let deps = SessionDeps {
      registry: Arc::new(AgentRegistry::new(&json!({}))),
      log: Arc::new(|_| {}),
      on_change: Arc::new(|_, _| {}),
      blobs: TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_| {}), None),
      notify: Some(Arc::new(move |msg: &str| notify_sink.lock().push(msg.to_owned()))),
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
    let s = AcpSession::fresh("codex", &dir.path().to_string_lossy(), deps, None);
    {
      let mut c = s.core.lock();
      c.acp_session_id = Some("codex-thread-1".into());
      c.status = SessionStatus::Ready;
    }
    (s, notices, dir)
  }

  #[test]
  fn codex_mcp_startup_reports_never_create_an_empty_done_turn() {
    let (s, notices, _dir) = codex_session();
    // Skipped server: logged only, no turn, no toast
    s.on_update(json!({
      "sessionId": "codex-thread-1",
      "update": {
        "sessionUpdate": "tool_call",
        "toolCallId": "mcp_startup.acpira.1111",
        "kind": "other",
        "title": "mcp__acpira__startup",
        "status": "failed",
        "content": [{
          "type": "content",
          "content": { "type": "text", "text": "[codex-acp] MCP server `acpira` was not started, because the Codex config already defines an MCP server with this name." }
        }]
      }
    }));
    assert!(s.core.lock().state.turns.is_empty());
    assert!(notices.lock().is_empty());

    // Failed server: toasted once and logged, still no orphan AgentTurn
    let fail = |id: &str, text: &str| {
      json!({
        "sessionId": "codex-thread-1",
        "update": {
          "sessionUpdate": "tool_call",
          "toolCallId": id,
          "kind": "other",
          "title": "mcp__blockbench__startup",
          "status": "failed",
          "content": [{ "type": "content", "content": { "type": "text", "text": text } }]
        }
      })
    };
    s.on_update(fail("mcp_startup.blockbench.2222", "[codex-acp forwarded startup error] MCP server `blockbench` failed to start: missing binary"));
    // Repeating the same failure (e.g. after resume) logs only without toasting again
    s.on_update(fail("mcp_startup.blockbench.3333", "[codex-acp forwarded startup error] MCP server `blockbench` failed to start: missing binary"));
    // A distinct error or server still toasts once
    s.on_update(fail("mcp_startup.blockbench.4444", "[codex-acp forwarded startup error] MCP server `blockbench` failed to start: auth required"));
    assert!(s.core.lock().state.turns.is_empty());
    assert_eq!(
      notices.lock().as_slice(),
      [
        "MCP server `blockbench` failed to start: missing binary",
        "MCP server `blockbench` failed to start: auth required",
      ]
    );
  }

  fn antigravity_session() -> (Arc<AcpSession>, Arc<parking_lot::Mutex<Vec<String>>>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let notices = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let notify_sink = notices.clone();
    let deps = SessionDeps {
      registry: Arc::new(AgentRegistry::new(&json!({}))),
      log: Arc::new(|_| {}),
      on_change: Arc::new(|_, _| {}),
      blobs: TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_| {}), None),
      notify: Some(Arc::new(move |msg: &str| notify_sink.lock().push(msg.to_owned()))),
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
    let s = AcpSession::fresh("antigravity", &dir.path().to_string_lossy(), deps, None);
    {
      let mut c = s.core.lock();
      c.acp_session_id = Some("10000000-0000-4000-8000-000000000001".into());
      c.status = SessionStatus::Ready;
    }
    (s, notices, dir)
  }

  #[test]
  fn antigravity_english_title_keeps_chinese_prompt_eligible_for_auto_title() {
    let (s, _notices, _dir) = antigravity_session();
    let root = s.acp_session_id().unwrap();
    let update = |title: &str| {
      s.on_update(json!({ "sessionId": root, "update": { "sessionUpdate": "session_info_update", "title": title } }));
    };
    let prompt = "帮忙排查 iOS 登录超时";
    {
      let mut c = s.core.lock();
      c.state.title = Some(prompt.into());
      c.state.turns.push(Turn::User(UserTurn { text: prompt.into(), ..Default::default() }));
      c.state.turns.push(Turn::Agent(AgentTurn::default()));
    }
    update("Debug iOS login timeout");
    assert_eq!(s.title(), "Debug iOS login timeout");
    assert!(s.needs_agy_title_translation(&s.core.lock()));

    update("排查 iOS 登录超时");
    assert!(!s.needs_agy_title_translation(&s.core.lock()));
    update("Debug iOS login timeout");
    assert_eq!(s.title(), "排查 iOS 登录超时");
  }

  #[test]
  fn antigravity_accepts_english_titles_for_english_or_attachment_only_prompts() {
    for (text, title) in [("Why is login slow?", "Why is login slow?"), ("", "图片")] {
      let (s, _notices, _dir) = antigravity_session();
      let root = s.acp_session_id().unwrap();
      {
        let mut c = s.core.lock();
        c.state.title = Some(title.into());
        c.state.turns.push(Turn::User(UserTurn { text: text.into(), ..Default::default() }));
      }
      s.on_update(json!({ "sessionId": root, "update": { "sessionUpdate": "session_info_update", "title": "Debug login" } }));
      assert_eq!(s.title(), "Debug login");
      assert!(!s.needs_agy_title_translation(&s.core.lock()));
    }
  }

  #[tokio::test]
  async fn antigravity_lazy_ask_agent_keeps_a_completed_round_at_its_call_row() {
    use acpira_shared::subagents::{RelayMode, SubagentHarness, SubagentState};
    use crate::acp::transcript::subagent_tree::RelayOpen;

    let (s, _notices, _dir) = antigravity_session();
    let update = |u| s.on_update(json!({ "sessionId": "10000000-0000-4000-8000-000000000001", "update": u }));
    let task = "Check edge cases";
    let thread = "review-thread";
    {
      let mut c = s.core.lock();
      c.phase.running = true;
      c.state.turns.push(Turn::Agent(AgentTurn::default()));
    }
    update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Summon the reviewer first." } }));
    update(json!({ "sessionUpdate": "tool_call", "toolCallId": "summon", "kind": "execute", "title": "MCP Tool ask_agent", "status": "pending" }));
    let node = s.core.lock().tree.relay_open(RelayOpen {
      parent: None,
      turn_index: 0,
      harness: SubagentHarness {
        agent: "acpira".into(),
        persona: Some("reviewer".into()),
        mode: RelayMode::Consult,
        thread: thread.into(),
        round: 2,
        session_id: None,
        effort: None,
        group: None,
      },
      role: "Reviewer".into(),
      title: task.into(),
      task: task.into(),
      model: None,
    });
    // The wrapper's structured input can arrive after the hub starts the round, without repeating the title.
    update(json!({
      "sessionUpdate": "tool_call_update", "toolCallId": "summon", "status": "completed",
      "rawInput": { "ServerName": "acpira_0db272fb", "ToolName": "ask_agent", "Arguments": { "thread": thread, "prompt": task } }
    }));
    update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Carry on with other work." } }));

    let mut c = s.core.lock();
    assert_eq!(c.tree.summaries()[0].core.peer.tool_call_id.as_deref(), Some("summon"));
    c.tree.relay_end(&node, SubagentState::Completed, None);
    let blocks = &c.state.turns[0].as_agent().unwrap().blocks;
    assert!(matches!(blocks.as_slice(), [AgentBlock::Thought(_), AgentBlock::ToolCall(row), AgentBlock::Thought(_)]
      if row.id == "summon" && row.subagent_id.as_deref() == Some(node.as_str())));
    assert_eq!(c.tree.summaries()[0].core.state, SubagentState::Completed);
  }

  #[tokio::test]
  async fn antigravity_child_tool_calls_never_split_root_prose_or_open_root_late_reply() {
    let (s, _notices, _dir) = antigravity_session();
    let root = "10000000-0000-4000-8000-000000000001";
    let child = "20000000-0000-4000-8000-000000000002";
    {
      let mut c = s.core.lock();
      c.phase.running = true;
      c.state.turns.push(Turn::User(UserTurn { text: "/swarm go".into(), ..Default::default() }));
      c.state.turns.push(Turn::Agent(AgentTurn::default()));
    }
    // Coordinator streams Markdown link split across chunks while a swarm worker fires a tool call in between
    s.on_update(json!({
      "sessionId": root,
      "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Review [example-app](file:///Users/dev/example-" } }
    }));
    s.on_update(json!({
      "sessionId": root,
      "update": {
        "sessionUpdate": "tool_call",
        "toolCallId": format!("{child}:call_1"),
        "kind": "execute",
        "title": "Run ls",
        "status": "completed",
        "rawInput": { "command": "ls -la example-app" },
        "content": [{ "type": "content", "content": { "type": "text", "text": "Command exited with code 0.\n\nCommand output:\nREADME.md\n" } }]
      }
    }));
    s.on_update(json!({
      "sessionId": root,
      "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "app) before editing." } }
    }));
    {
      let mut c = s.core.lock();
      let texts: Vec<&str> = c.state.turns[1]
        .as_agent()
        .unwrap()
        .blocks
        .iter()
        .filter_map(|b| match b {
          AgentBlock::Text(t) => Some(t.markdown.as_str()),
          _ => None,
        })
        .collect();
      assert_eq!(texts, ["Review [example-app](file:///Users/dev/example-app) before editing."]);
      // Child tool call landed in its own node, with its command receipt tidied
      let summaries = c.tree.summaries();
      assert_eq!(summaries.len(), 1);
      assert_eq!(summaries[0].core.tool_count, 1);
      let (turns, _, _) = c.tree.transcript(&summaries[0].core.id).unwrap();
      let child_tc = turns[0].as_agent().unwrap().blocks.iter().find_map(|b| match b {
        AgentBlock::ToolCall(tc) => Some(tc),
        _ => None,
      }).unwrap();
      assert_eq!(child_tc.content, Some(ToolContent::Text { text: "README.md".into() }));

      // Settle the coordinator's turn (`end_turn`): worker outlives prompt
      c.phase.running = false;
      s.settle(&mut c, TurnStop::EndTurn, None);
      assert!(c.tree.has_running_antigravity());
    }
    // Background worker fires another tool call after the coordinator's turn settled: must NOT open a root late reply
    s.on_update(json!({
      "sessionId": root,
      "update": {
        "sessionUpdate": "tool_call",
        "toolCallId": format!("{child}:call_2"),
        "kind": "read",
        "title": "Read main.rs",
        "status": "completed",
        "locations": [{ "path": "/Users/dev/example-app/src/main.rs" }]
      }
    }));
    let mut c = s.core.lock();
    assert!(!c.late.open, "background child call must not open a root detached turn");
    assert!(!c.peer.detached);
    assert_eq!(c.tree.summaries()[0].core.tool_count, 2);

    // Child permission targeting `<child>:call_3` resolves to Target::Node, not Target::Root
    let target = s.target_for_call(&mut c, Vendor::Antigravity, Some(root), Some(&format!("{child}:call_3")));
    assert_eq!(target, Some(crate::acp::session::gates::Target::Node(c.tree.summaries()[0].core.id.clone())));
  }

  #[test]
  fn summoned_codex_child_drops_config_notices_and_mcp_startup_reports_without_splitting_prose() {
    use acpira_shared::subagents::{RelayMode, SubagentHarness};
    use crate::acp::transcript::subagent_tree::{RelayOpen, RouteCtx};

    let (s, notices, _dir) = antigravity_session();
    let thread = "t-codex-1";
    let route = crate::acp::session::relay::route_key(thread);
    let node_id = {
      let mut c = s.core.lock();
      let harness = SubagentHarness {
        agent: "codex".into(),
        persona: Some("astra".into()),
        mode: RelayMode::Consult,
        thread: thread.into(),
        round: 1,
        session_id: None,
        effort: Some("max".into()),
        group: None,
      };
      let node = c.tree.relay_open(RelayOpen {
        parent: None,
        turn_index: 0,
        harness,
        role: "Astra".into(),
        title: "Consult @Astra".into(),
        task: "review".into(),
        model: Some("gpt-6.2-astra".into()),
      });
      let Core { tree, state, .. } = &mut *c;
      tree.relay_bind(&node, &route, "codex-native-1", &mut RouteCtx { turn_index: 0, root_turns: &mut state.turns });
      node
    };

    // Mid-turn streaming prose with Codex config/deprecation warnings fired in between (e.g. nested subagent spawn)
    s.on_update(json!({
      "sessionId": route,
      "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "我会沿" } }
    }));
    s.on_update(json!({
      "sessionId": route,
      "update": {
        "sessionUpdate": "notice",
        "severity": "warning",
        "title": "`[features].multi_agent` is deprecated. It still controls the V1 fallback."
      }
    }));
    s.on_update(json!({
      "sessionId": route,
      "update": {
        "sessionUpdate": "notice",
        "severity": "warning",
        "title": "Codex is ignoring 2 unrecognized configuration settings. Check for typos or deprecated settings.\n  user (/Users/dev/.codex/config.toml): `features.remote_connections` is ignored."
      }
    }));
    s.on_update(json!({
      "sessionId": route,
      "update": {
        "sessionUpdate": "tool_call",
        "toolCallId": "mcp_startup.acpira.1111",
        "kind": "other",
        "title": "mcp__acpira__startup",
        "status": "failed",
        "content": [{
          "type": "content",
          "content": { "type": "text", "text": "[codex-acp] MCP server `acpira` was not started, because the Codex config already defines an MCP server with this name." }
        }]
      }
    }));
    s.on_update(json!({
      "sessionId": route,
      "update": {
        "sessionUpdate": "tool_call",
        "toolCallId": "mcp_startup.planetscale.2222",
        "kind": "other",
        "title": "mcp__planetscale__startup",
        "status": "failed",
        "content": [{
          "type": "content",
          "content": { "type": "text", "text": "[codex-acp forwarded startup error] MCP server `planetscale` failed to start: The planetscale MCP server is not logged in." }
        }]
      }
    }));
    s.on_update(json!({
      "sessionId": route,
      "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "文件快照核对。" } }
    }));
    // Error notices always stay even before `turn_seen` is set
    s.on_update(json!({
      "sessionId": route,
      "update": { "sessionUpdate": "notice", "severity": "error", "title": "Rate limit exceeded" }
    }));

    let c = s.core.lock();
    let (turns, _, _) = c.tree.transcript(&node_id).unwrap();
    let blocks = &turns.iter().rev().find_map(|t| t.as_agent()).unwrap().blocks;
    let texts: Vec<&str> = blocks
      .iter()
      .filter_map(|b| match b {
        AgentBlock::Text(t) => Some(t.markdown.as_str()),
        _ => None,
      })
      .collect();
    let notice_titles: Vec<&str> = blocks
      .iter()
      .filter_map(|b| match b {
        AgentBlock::Notice(n) => Some(n.title.as_str()),
        _ => None,
      })
      .collect();
    let tool_count = blocks.iter().filter(|b| matches!(b, AgentBlock::ToolCall(_))).count();
    assert_eq!(texts, ["我会沿文件快照核对。"]);
    assert_eq!(notice_titles, ["Rate limit exceeded"]);
    assert_eq!(tool_count, 0);
    assert!(notices.lock().is_empty(), "summoned codex child MCP startup failure must log only without toasting");
  }

  #[test]
  fn native_codex_child_drops_config_warnings_while_summoned_claude_child_under_codex_keeps_notices() {
    use acpira_shared::subagents::{RelayMode, SubagentHarness};
    use crate::acp::transcript::subagent_tree::{RelayOpen, RouteCtx};

    let (s, _notices, _dir) = codex_session();
    let claude_thread = "t-claude-1";
    let claude_route = crate::acp::session::relay::route_key(claude_thread);
    // Announce a native Codex child session via standard subagent lifecycle
    s.on_update(json!({
      "sessionId": "codex-thread-1",
      "update": { "sessionUpdate": "subagent_update", "subagentSessionId": "codex-child-1", "state": "running", "name": "Topology" }
    }));
    let (native_node, claude_node) = {
      let mut c = s.core.lock();
      let native = c.tree.node_for_peer("codex-child-1").unwrap();
      let harness = SubagentHarness {
        agent: "claude".into(),
        persona: Some("fable".into()),
        mode: RelayMode::Consult,
        thread: claude_thread.into(),
        round: 1,
        session_id: None,
        effort: None,
        group: None,
      };
      let claude = c.tree.relay_open(RelayOpen {
        parent: None,
        turn_index: 0,
        harness,
        role: "Fable".into(),
        title: "Consult @Fable".into(),
        task: "review".into(),
        model: None,
      });
      let Core { tree, state, .. } = &mut *c;
      tree.relay_bind(&claude, &claude_route, "claude-native-1", &mut RouteCtx { turn_index: 0, root_turns: &mut state.turns });
      (native, claude)
    };

    // Native Codex child drops global deprecation warning
    s.on_update(json!({
      "sessionId": "codex-child-1",
      "update": { "sessionUpdate": "notice", "severity": "warning", "title": "`[features].multi_agent` is deprecated." }
    }));
    // Native Codex child keeps genuine live turn warning
    s.on_update(json!({
      "sessionId": "codex-child-1",
      "update": { "sessionUpdate": "notice", "severity": "warning", "title": "PreToolUse hook blocked the command" }
    }));
    // Summoned Claude child under a Codex parent is NOT filtered by Codex notice rules
    s.on_update(json!({
      "sessionId": claude_route,
      "update": { "sessionUpdate": "notice", "severity": "warning", "title": "Configuration warning" }
    }));

    let c = s.core.lock();
    let (native_turns, _, _) = c.tree.transcript(&native_node).unwrap();
    let native_notices: Vec<&str> = native_turns
      .iter()
      .filter_map(|t| t.as_agent())
      .flat_map(|t| &t.blocks)
      .filter_map(|b| match b {
        AgentBlock::Notice(n) => Some(n.title.as_str()),
        _ => None,
      })
      .collect();
    assert_eq!(native_notices, ["PreToolUse hook blocked the command"]);

    let (claude_turns, _, _) = c.tree.transcript(&claude_node).unwrap();
    let claude_notices: Vec<&str> = claude_turns
      .iter()
      .filter_map(|t| t.as_agent())
      .flat_map(|t| &t.blocks)
      .filter_map(|b| match b {
        AgentBlock::Notice(n) => Some(n.title.as_str()),
        _ => None,
      })
      .collect();
    assert_eq!(claude_notices, ["Configuration warning"]);
  }

  #[test]
  fn late_user_message_chunk_after_settled_turn_is_ignored_while_import_keeps_it() {
    let (s, _notices, _dir) = codex_session();
    {
      let mut c = s.core.lock();
      c.state.turns.push(Turn::User(UserTurn { text: "edited prompt".into(), ..Default::default() }));
      c.state.turns.push(Turn::Agent(AgentTurn { stop: Some(TurnStop::Cancelled), ..Default::default() }));
      c.phase.running = false;
      c.status = SessionStatus::Ready;
    }
    // Late echo arriving after `session/prompt` already settled as cancelled (e.g. agy flushing its step stream)
    s.on_update(json!({
      "sessionId": "codex-thread-1",
      "update": { "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "edited prompt" } }
    }));
    s.on_update(json!({
      "sessionId": "codex-thread-1",
      "update": { "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "Attachments from earlier user message: prior" } }
    }));
    assert_eq!(s.core.lock().state.turns.len(), 2, "late user_message_chunk must not append a phantom user turn");

    // Initial native-session import (`import_pending` while `Starting`) still populates turns from `user_message_chunk`
    {
      let mut c = s.core.lock();
      c.state.turns.clear();
      c.status = SessionStatus::Starting;
      c.lineage.import_pending = true;
    }
    s.on_update(json!({
      "sessionId": "codex-thread-1",
      "update": { "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "imported prompt" } }
    }));
    let c = s.core.lock();
    assert_eq!(c.state.turns.len(), 1);
    assert!(matches!(&c.state.turns[0], Turn::User(u) if u.text == "imported prompt"));
  }

  #[test]
  fn droid_default_compaction_cap_is_corrected_on_usage_and_config_updates() {
    let dir = tempfile::tempdir().unwrap();
    let deps = SessionDeps {
      registry: Arc::new(AgentRegistry::new(&json!({}))),
      log: Arc::new(|_| {}),
      on_change: Arc::new(|_, _| {}),
      blobs: TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_| {}), None),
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
    let s = AcpSession::fresh("droid", &dir.path().to_string_lossy(), deps, None);
    {
      let mut c = s.core.lock();
      c.acp_session_id = Some("droid-1".into());
      c.status = SessionStatus::Ready;
    }
    // Usage arriving before model controls starts at 250k, then corrects once the model option lands.
    s.on_update(json!({ "sessionId": "droid-1", "update": { "sessionUpdate": "usage_update", "used": 237_489, "size": 250_000 } }));
    assert_eq!(s.core.lock().state.usage.map(|u| u.size.0), Some(250_000.0));
    s.on_update(json!({
      "sessionId": "droid-1",
      "update": {
        "sessionUpdate": "config_option_update",
        "configOptions": [{
          "id": "model", "name": "Model", "type": "select", "category": "model", "currentValue": "claude-opus-5-5",
          "options": [{ "value": "claude-opus-5-5", "name": "Opus 5.5" }]
        }]
      }
    }));
    assert_eq!(s.core.lock().state.usage.map(|u| (u.used.0, u.size.0)), Some((237_489.0, 1_000_000.0)));
    // Subsequent usage updates replace 250k immediately while preserving smaller windows.
    s.on_update(json!({ "sessionId": "droid-1", "update": { "sessionUpdate": "usage_update", "used": 256_235, "size": 250_000 } }));
    assert_eq!(s.core.lock().state.usage.map(|u| (u.used.0, u.size.0)), Some((256_235.0, 1_000_000.0)));
    s.on_update(json!({ "sessionId": "droid-1", "update": { "sessionUpdate": "usage_update", "used": 12_000, "size": 200_000 } }));
    assert_eq!(s.core.lock().state.usage.map(|u| (u.used.0, u.size.0)), Some((12_000.0, 200_000.0)));
  }
}
