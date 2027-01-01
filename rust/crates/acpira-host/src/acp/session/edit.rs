//! History editing. ACP cannot rewind to a message: a fresh peer session receives the retained transcript as context,
//! never replayed as executable prompts. An agent that can rewind its own history (`_session/rewind`, the built-in one)
//! goes back to just before the edited message instead

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use acpira_shared::plan_execution::plan_execution_id;
use acpira_shared::protocol::{EditIntent, EditTurnRequest};
use acpira_shared::transcript::*;
use acpira_shared::turn_errors::is_context_length_error;
use acpira_shared::model_shapes::{is_model_control, offered_model};
use acpira_shared::turn_settings::capture_turn_settings;

use crate::acp::transport::process::AgentProcess;
use crate::acp::vendors::codex_persistent;
use crate::acp::session::attachments::{PromptCaps, prepare_prompt, restore_drafts};
use crate::acp::transcript::normalize::{apply_config_options, apply_goal, config_option_set_value};
use crate::acp::session::access::{self, AccessState};
use crate::acp::session::{AcpSession, Core};
use crate::acp::session::prompt::{Origin, Staged};
use crate::i18n::{t, tp};
use crate::json::{len16, slice16};
use crate::limits::EDIT_CONTEXT_MAX_BYTES;

use crate::store::record::ForkedFrom;
use crate::store::session_digest::{OUTLINE_BYTES, handoff_outline, round_numbers};
use crate::store::transcript_store::TranscriptStore;

const EDIT_ORIGINAL_QUOTE_MAX: usize = 2_000;
/// How long an edit waits for the turn it stopped to settle before giving up
const EDIT_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
const EDIT_STOP_POLL: std::time::Duration = std::time::Duration::from_millis(50);

mod history;
mod lineage;
pub use history::{Handoff, HistoryContext, history_context};
use history::clip;

/// Acpira's own extension: the agent cuts its history back to just before a turn named in that turn's `session/prompt`
/// (`_meta["acpira/turn"]`); `dryRun` only asks whether it can
const REWIND_METHOD: &str = "_session/rewind";

/// Advertised at initialize (`_meta["acpira/rewind"].supported`); the built-in agent does
pub(crate) fn rewinds(init: &Value) -> bool {
  init.pointer("/_meta/acpira~1rewind/supported").and_then(Value::as_bool) == Some(true)
}

/// Host-written context for the model: an embedded resource when the agent takes one, plain text otherwise
fn context_block(proc: &AgentProcess, uri: &str, text: String) -> Value {
  let embedded = crate::json::truthy(proc.caps().get("promptCapabilities").and_then(|p| p.get("embeddedContext")));
  if embedded {
    json!({ "type": "resource", "resource": { "uri": uri, "mimeType": "text/plain", "text": text } })
  } else {
    json!({ "type": "text", "text": text })
  }
}

/// One-shot lineage pointer attached to the first new prompt of a native fork so the peer learns its session id and
/// parent/root ancestry without modifying the cached prefix.
pub(crate) async fn fork_lineage_block(
  session_id: &str,
  turns: &[Turn],
  fork: &ForkedFrom,
  proc: &AgentProcess,
  blobs: &TranscriptStore,
  policy: Option<&dyn crate::acp::session::SessionPolicy>,
) -> Option<Value> {
  let numbers = round_numbers(turns);
  let lineage = lineage::resolve_store_lineage(session_id, fork, &numbers, blobs, policy).await?;
  let pointer = lineage::read_pointer(session_id, Some(&lineage));
  Some(context_block(proc, &format!("acpira://lineage/{session_id}"), pointer))
}

/// The note an edit continuing in the native session sends ahead of the edited message (`lead` is the prompt
/// `edit/continue`): the peer still holds the original and everything after it, while the transcript has replaced them
fn superseded_note(lead: &str, original: &str) -> String {
  format!("{lead}\n\nOriginal message:\n{}", clip(original, EDIT_ORIGINAL_QUOTE_MAX))
}

/// Decoded non-image text bytes a single ACP prompt block contributes toward CLI prompt-size limits.
/// Image pixels are excluded because CLIs pass media outside the text prompt budget.
fn block_text_bytes(b: &Value) -> usize {
  match b.get("type").and_then(Value::as_str) {
    Some("image") => 0,
    Some("text") => b.get("text").and_then(Value::as_str).map_or(0, str::len),
    Some("resource") => {
      let r = b.get("resource");
      let uri = r.and_then(|x| x.get("uri")).and_then(Value::as_str).map_or(0, str::len);
      let text = r.and_then(|x| x.get("text")).and_then(Value::as_str).map_or(0, str::len);
      uri.saturating_add(text).saturating_add(16)
    }
    Some("resource_link") => {
      let uri = b.get("uri").and_then(Value::as_str).map_or(0, str::len);
      let name = b.get("name").and_then(Value::as_str).map_or(0, str::len);
      uri.saturating_add(name).saturating_add(16)
    }
    _ => serde_json::to_string(b).map(|s| s.len()).unwrap_or(usize::MAX),
  }
}

/// Decoded non-image text bytes a prompt spends across all its blocks; used to enforce `EDIT_CONTEXT_MAX_BYTES`
pub(crate) fn prompt_text_bytes(blocks: &[Value]) -> usize {
  blocks.iter().map(block_text_bytes).fold(0, usize::saturating_add)
}

/// View-only preview placed at the tail atomically with `turns.truncate(idx)` so neither replayed edit
/// notifications nor async prompt staging can publish a truncated transcript missing the edited message
fn staged_edit_turn(id: &str, text: &str, edited: bool, attachments: &[Attachment]) -> Turn {
  Turn::User(UserTurn {
    id: Some(id.to_owned()),
    text: text.to_owned(),
    edited,
    attachments: (!attachments.is_empty()).then(|| attachments.to_vec()),
    ..Default::default()
  })
}

fn context_length_hint(c: &Core) -> String {
  t(if AcpSession::can_compact_of(c) { "alert.contextLength.text" } else { "alert.contextLength.unsupported" })
}

/// Resending an unchanged message after empty failures / cancellations is a retry on the native context
fn unchanged_failed_retry(c: &Core, edit: &EditTurnRequest) -> bool {
  let turns = &c.state.turns;
  let idx = edit.turn_index as usize;
  let Some(Turn::User(user)) = turns.get(idx) else { return false };
  let n = user.attachments.as_ref().map(Vec::len).unwrap_or(0);
  if user.edited
    || edit.text != user.text
    || !edit.attachments.is_empty()
    || edit.retained_attachments.len() != n
    || edit.retained_attachments.iter().enumerate().any(|(i, v)| *v != i as i64)
  {
    return false;
  }
  let suffix = &turns[idx..];
  if suffix.len() < 2 || !suffix.len().is_multiple_of(2) {
    return false;
  }
  suffix.iter().enumerate().all(|(i, turn)| {
    if i % 2 == 0 {
      matches!(turn, Turn::User(u) if u.auto != Some(true) && !u.edited && u.text == user.text && u.attachments.clone().unwrap_or_default() == user.attachments.clone().unwrap_or_default())
    } else {
      matches!(turn, Turn::Agent(a) if matches!(a.stop, Some(TurnStop::Error | TurnStop::Cancelled)) && a.blocks.is_empty())
    }
  })
}

impl AcpSession {
  /// Whether this session's agent can read the session back through Acpira's MCP server: the last session request
  /// carried it, the agent has not refused it since, and the agent launches handed-over servers at all (Pi takes the
  /// list and starts none of it)
  pub(crate) fn reads_itself(&self) -> bool {
    let sent = self.core.lock().mcp_sent.iter().any(|n| n == acpira_shared::host_tools::SERVER);
    sent
      && self.deps.host_mcp.as_ref().is_some_and(|h| !h.refused(&self.agent))
      && crate::agent_ext::agent_ext(&self.agent).is_none_or(|e| e.shared.mcp)
  }

  fn check_edit_active(&self) -> Result<()> {
    let c = self.core.lock();
    if c.phase.staging_aborted || c.status != SessionStatus::Ready { Err(anyhow!(t("history.cancelled"))) } else { Ok(()) }
  }

  fn is_model_id(controls: &SessionControls, id: &str) -> bool {
    let c = controls.options.iter().find(|c| c.id == id);
    c.and_then(|c| c.category.as_deref()) == Some("model") || (c.is_none_or(|c| c.category.is_none()) && id == "model")
  }

  /// Apply the editor's selections on a native session (live or fresh); only the model is strict
  async fn apply_edit_settings(
    self: &Arc<Self>,
    proc: &AgentProcess,
    session_id: &str,
    controls: &mut SessionControls,
    access: &mut AccessState,
    settings: &TurnSettings,
  ) -> Result<()> {
    let live = self.core.lock().acp_session_id.as_deref() == Some(session_id);
    // A split agent's level goes out as a mode, with the turn's mode (`access.rs`); a turn recorded before the split names
    // the level's own mode, which picks the level
    let levels = self.access_levels().filter(|_| !access.offered.is_empty());
    let mut level_mode = None;
    if let Some(levels) = &levels {
      let has_approval = if let Some(l) = settings.config.get(access::APPROVAL).filter(|l| access::offers(access, l)) {
        access.level = Some(l.clone());
        true
      } else {
        false
      };
      let rest = access::rest_of(levels);
      let asked = settings.mode_id.clone().or_else(|| controls.mode_id.clone()).unwrap_or_else(|| rest.to_owned());
      level_mode = Some(if has_approval && access::is_level_mode(levels, &asked) {
        rest.to_owned()
      } else {
        access::shown_mode(levels, access, &asked)
      });
    }
    // A session without modes has none to restore; turns recorded while pi-acp's mirrored modes leaked still carry one
    let mode_id = settings.mode_id.clone().filter(|_| !controls.modes.is_empty() && levels.is_none());
    if let Some(m) = &mode_id
      && !controls.modes.iter().any(|x| &x.id == m)
    {
      return Err(anyhow!(tp("history.optionUnavailable", &[("name", m)])));
    }
    // Claude's Ultra is no effort value of the agent: its wire target goes out (or nothing, when the select has none) and
    // the session request carries ultracode
    let mut selections: Vec<(String, String)> = settings
      .config
      .iter()
      .filter(|(k, _)| levels.is_none() || k.as_str() != access::APPROVAL)
      .filter_map(|(k, v)| {
        if !self.vendor.ultracode() || v != crate::acp::vendors::claude_ultracode::LEVEL_ID {
          return Some((k.clone(), v.clone()));
        }
        crate::acp::vendors::claude_ultracode::wire_value(&controls.options, k, v).map(|wire| (k.clone(), wire))
      })
      .collect();
    // The editor picked the model from the live session's list; the native session that takes the edit (a fresh one
    // after a rebuild) can spell the same model with another id
    for (id, value) in &mut selections {
      let model = controls.options.iter().find(|c| &c.id == id).filter(|c| is_model_control(c));
      if let Some(offered) = model.and_then(|m| offered_model(m, value)) {
        *value = offered.to_owned();
      }
    }
    selections.sort_by_key(|(id, _)| !Self::is_model_id(controls, id));
    let mut settled: HashSet<String> = HashSet::new();
    for (config_id, value) in &selections {
      let persistent = codex_persistent::requested(self.vendor, config_id, value);
      if persistent {
        self.core.lock().model_facts.persistent.restrict(&mut controls.options);
      }
      let ctl = match controls.options.iter().find(|c| &c.id == config_id).cloned() {
        Some(ctl) if ctl.options.iter().any(|o| &o.id == value) => ctl,
        ctl => {
          if persistent {
            return Err(anyhow!(codex_persistent::unavailable()));
          }
          if Self::is_model_id(controls, config_id) {
            return Err(anyhow!(tp("history.optionUnavailable", &[("name", config_id)])));
          }
          let keep = ctl.and_then(|c| c.value).unwrap_or_else(|| "no control".into());
          self.log(&format!("edit: {config_id}={value} is not offered after the model switch; keeping {keep}"));
          settled.insert(config_id.clone());
          continue;
        }
      };
      if ctl.value.as_ref() == Some(value) {
        continue;
      }
      self.check_edit_active()?;
      let mut params = json!({ "sessionId": session_id, "configId": config_id });
      for (k, v) in config_option_set_value(Some(&ctl), value) {
        params[k] = v;
      }
      let r = proc.request("session/set_config_option", params).await?;
      apply_config_options(controls, r.get("configOptions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]));
      if controls.options.iter().find(|c| &c.id == config_id).and_then(|c| c.value.as_ref()) != Some(value) {
        return Err(anyhow!(tp("history.optionUnavailable", &[("name", config_id)])));
      }
    }
    if let Some(mode) = &mode_id {
      // A gateless stand-in's full access stays the engine's (`set_mode`): the CLI keeps its asking mode
      let hosted = self.hosts_full_access(controls, mode);
      if live && self.remote_stand().is_some_and(|s| s.profile.gates.is_empty()) {
        self.core.lock().perms.auto_approve = hosted;
      }
      if hosted {
        // Nothing reaches the CLI
      } else if let Some(mode_config) = controls.mode_config_id.clone() {
        if controls.mode_id.as_ref() != Some(mode) {
          self.check_edit_active()?;
          let r =
            proc.request("session/set_config_option", json!({ "sessionId": session_id, "configId": mode_config, "value": mode })).await?;
          apply_config_options(controls, r.get("configOptions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]));
          if controls.mode_id.as_ref() != Some(mode) {
            return Err(anyhow!(tp("history.optionUnavailable", &[("name", mode)])));
          }
        }
      } else if controls.mode_id.as_ref() != Some(mode) {
        self.check_edit_active()?;
        let wire = if self.synthetic_modes().is_some() && mode == "yolo" { "default" } else { mode.as_str() };
        proc.request("session/set_mode", json!({ "sessionId": session_id, "modeId": wire })).await?;
      }
      controls.mode_id = Some(mode.clone());
      if live && self.synthetic_modes().is_some() {
        self.core.lock().perms.auto_approve = mode == "yolo";
      }
    }
    if let (Some(levels), Some(shown)) = (&levels, level_mode) {
      let (wire, host) = access::wire_for(levels, access, &shown);
      if access.wire.as_deref() != Some(wire.as_str()) {
        self.check_edit_active()?;
        proc.request("session/set_mode", json!({ "sessionId": session_id, "modeId": wire })).await?;
        access.wire = Some(wire);
      }
      controls.mode_id = Some(shown);
      access::place(controls, access);
      if live {
        self.core.lock().perms.auto_approve = host;
      }
    }
    for (id, value) in &selections {
      if !settled.contains(id) && controls.options.iter().find(|c| &c.id == id).and_then(|c| c.value.as_ref()) != Some(value) {
        return Err(anyhow!(tp("history.optionUnavailable", &[("name", id)])));
      }
    }
    self.check_edit_active()
  }

  /// Replay the notifications parked while editing that still belong to the given native session
  fn replay_edit_notifications(self: &Arc<Self>, notes: Vec<Value>, session: Option<&str>, usage_too: bool) {
    for n in notes {
      let kind = n.get("update").and_then(|u| u.get("sessionUpdate")).and_then(Value::as_str).unwrap_or("");
      let ok = kind == "available_commands_update" || (usage_too && kind == "usage_update");
      if ok && n.get("sessionId").and_then(Value::as_str) == session {
        self.on_update(n);
      }
    }
  }

  /// An edit may come while the agent still answers (any agent: it is a stop plus the ordinary edit): the running turn is
  /// stopped and settles as cancelled first, then the edit replaces it like any earlier turn
  pub async fn edit_turn(self: &Arc<Self>, edit: EditTurnRequest) -> Result<()> {
    self.stop_for_edit().await?;
    let result = self.edit_turn_now(edit).await;
    // The edit never took the session: the queue flush the stop held back goes now
    if std::mem::take(&mut self.core.lock().phase.edit_waiting) {
      self.flush_queue();
    }
    result
  }

  async fn stop_for_edit(self: &Arc<Self>) -> Result<()> {
    {
      let mut c = self.core.lock();
      if !c.phase.running {
        return Ok(());
      }
      // Stopping a preview would discard it before the edit could address it in the transcript.
      if c.phase.staging_prompt.is_some() || c.phase.editing || c.phase.edit_waiting || c.status != SessionStatus::Ready {
        return Err(anyhow!(t("history.unavailable")));
      }
      c.phase.edit_waiting = true;
    }
    self.log("edit: stopping the running turn first");
    self.cancel().await;
    // `session/cancel` is a notification; the turn is over once the prompt response settles it
    let deadline = tokio::time::Instant::now() + EDIT_STOP_WAIT;
    loop {
      if !self.core.lock().phase.running {
        return Ok(());
      }
      if tokio::time::Instant::now() >= deadline {
        self.core.lock().phase.edit_waiting = false;
        self.flush_queue();
        return Err(anyhow!(t("history.unavailable")));
      }
      tokio::time::sleep(EDIT_STOP_POLL).await;
    }
  }

  /// Commit locally only after attachments, session creation and all selections succeed
  async fn edit_turn_now(self: &Arc<Self>, edit: EditTurnRequest) -> Result<()> {
    let (user, proc) = {
      let mut c = self.core.lock();
      let Some(proc) = c.proc.clone() else { return Err(anyhow!(t("history.unavailable"))) };
      if c.phase.running || c.phase.editing || c.status != SessionStatus::Ready {
        return Err(anyhow!(t("history.unavailable")));
      }
      let idx = edit.turn_index as usize;
      let user = match c.state.turns.get(idx) {
        Some(Turn::User(u)) => u.clone(),
        _ => return Err(anyhow!(t("history.stale"))),
      };
      let previous = idx.checked_sub(1).and_then(|i| c.state.turns.get(i));
      if edit.session_id != self.id
        || edit.turn_count as usize != c.state.turns.len()
        || user.auto == Some(true)
        || plan_execution_id(&Turn::User(user.clone()), previous).is_some()
        || user.text != edit.original_text
        || user.id != edit.turn_id
      {
        return Err(anyhow!(t("history.stale")));
      }
      let kept = &edit.retained_attachments;
      let n = user.attachments.as_ref().map(Vec::len).unwrap_or(0) as i64;
      if kept.iter().collect::<HashSet<_>>().len() != kept.len() || kept.iter().any(|i| *i < 0 || *i >= n) {
        return Err(anyhow!(t("history.stale")));
      }
      if edit.text.trim().is_empty() && kept.is_empty() && edit.attachments.is_empty() {
        return Err(anyhow!(t("history.empty")));
      }
      if let Err(reason) = self.lease_turn(&mut c) {
        return Err(anyhow!(reason));
      }
      c.phase.editing = true;
      c.phase.running = true;
      c.phase.staging = true;
      // The edit owns the session from here; its own end (sent prompt or rollback) flushes the queue
      c.phase.edit_waiting = false;
      c.phase.edit_notifications.clear();
      c.phase.staging_aborted = false;
      self.bump(&mut c);
      (user, proc)
    };
    let mut accepted = false;
    let mut ultracode_before = None;
    let result: Result<()> = async {
      let idx = edit.turn_index as usize;
      let prefix: Vec<Turn> = self.core.lock().state.turns.get(..idx).ok_or_else(|| anyhow!(t("history.stale")))?.to_vec();
      let attachments = user.attachments.clone().unwrap_or_default();
      let kept: Vec<Attachment> = edit.retained_attachments.iter().map(|i| attachments[*i as usize].clone()).collect();
      let restored = restore_drafts(&self.id, &kept, &self.deps.blobs).await?;
      if restored.len() != kept.len() {
        return Err(anyhow!(t("history.missingAttachment")));
      }
      let mut drafts = restored;
      drafts.extend(edit.attachments.iter().cloned());
      let caps = self.caps(&self.core.lock());
      let files = self.file_reader(Some(&drafts)).await;
      let mut prepared = prepare_prompt(&self.id, &edit.text, &drafts, &self.deps.blobs, &files, Some(caps)).await;
      if !prepared.problems.is_empty() {
        return Err(anyhow!(prepared.problems.join("\n")));
      }
      // A fork or rebound session whose history has not gone out yet has nothing native to rebuild or supersede:
      // truncate the local history and hand the shortened prefix over on its first prompt.
      // `stale`: the history is owed again after a first prompt that ended without output (`reclaim_fork_history`), yet
      // that prompt went out and the peer may hold it, so a fresh native session takes the handoff instead
      let (pending, stale) = {
        let c = self.core.lock();
        (c.lineage.history_pending && c.unprompted, c.lineage.history_pending && !c.unprompted)
      };
      let retry = !stale && unchanged_failed_retry(&self.core.lock(), &edit);
      let mut continuing = !stale && edit.intent == Some(EditIntent::Continue);
      // An agent that rewinds its own history (the built-in one) goes back to just before the edited message the way the
      // transcript does, so the edit is a plain prompt with nothing to rebuild or supersede. A turn it holds no mark of
      // (sent before marks existed, or on an earlier native session) takes the paths below
      let rewind_to = match user.id.clone() {
        Some(turn_id) if !continuing && !pending && !stale && rewinds(&proc.init) => {
          let sid = self.core.lock().acp_session_id.clone().unwrap_or_default();
          match proc.request(REWIND_METHOD, json!({ "sessionId": sid, "turnId": turn_id, "dryRun": true })).await {
            Ok(_) => Some(turn_id),
            Err(e) => {
              self.log(&format!("edit: no native rewind to this turn ({}), falling back", e.message));
              None
            }
          }
        }
        _ => None,
      };
      let mut rebuilt = None;
      if rewind_to.is_none() && !continuing && !retry && !pending && !stale && !prefix.is_empty() {
        let (mut fork, cwd) = {
          let c = self.core.lock();
          (c.lineage.forked_from.clone(), self.cwd.clone())
        };
        if let Some(f) = fork.as_mut() {
          f.turn_index = f.turn_index.min(prefix.len() as i64 - 1);
        }
        let readable = self.reads_itself();
        let lead = self.prompts().text("edit/history", acpira_agent::prompt::BASE);
        let spec = Handoff {
          lead: &lead,
          fork: fork.as_ref(),
          cwd: &cwd,
          trim: false,
          readable,
          reserved_bytes: prompt_text_bytes(&prepared.blocks),
          policy: Some(self.deps.policy.as_ref()),
        };
        let files = self.file_reader(None).await;
        let history = history_context(&self.id, &prefix, &proc, &self.deps.blobs, &files, caps, spec).await?;
        let blocks = history.map(|h| {
          let mut b = prepared.blocks.clone();
          b.extend(h.blocks);
          b
        });
        continuing = blocks.as_ref().is_none_or(|b| prompt_text_bytes(b) > EDIT_CONTEXT_MAX_BYTES);
        if !continuing {
          rebuilt = blocks;
        }
      }
      if rewind_to.is_some() || continuing || retry || pending {
        {
          let c = self.core.lock();
          if retry
            && !continuing
            && !pending
            && let Some(Turn::Agent(last)) = c.state.turns.last()
            && is_context_length_error(last.error.as_ref())
          {
            return Err(anyhow!(context_length_hint(&c)));
          }
        }
        let (sid, mut controls, mut access) = {
          let c = self.core.lock();
          (c.acp_session_id.clone().unwrap_or_default(), c.state.controls.clone(), c.access.clone())
        };
        let applied = self.apply_edit_settings(&proc, &sid, &mut controls, &mut access, &edit.settings).await;
        self.core.lock().access = access;
        if applied.is_err() {
          // A later selection failed, yet the earlier ones already landed on the live peer: the view follows that agent truth
          self.core.lock().state.controls = controls.clone();
        }
        applied?;
        self.check_edit_active()?;
        let mut rewound_goal = None;
        // The settings went first so a refused one leaves the native history whole; the rewind is the last step that can
        // fail, and from its success on the transcript has to follow
        if let Some(turn_id) = &rewind_to {
          match proc.request(REWIND_METHOD, json!({ "sessionId": sid, "turnId": turn_id })).await {
            Ok(r) => rewound_goal = crate::acp::vendors::goal::snapshot_of(&r),
            Err(e) => {
              self.core.lock().state.controls = controls;
              return Err(anyhow!(e.message));
            }
          }
        }
        // Both replace the edited turn and what followed it on screen; a continuing edit tells the peer, which still holds
        // the original, that it is superseded, so the transcript and the model agree on where the conversation resumes
        if continuing && !pending {
          prepared.blocks.insert(0, context_block(&proc, &format!("acpira://edit/{}", self.id), superseded_note(&self.prompts().text("edit/continue", acpira_agent::prompt::BASE), &user.text)));
        }
        let edited = (continuing && !pending) || (pending && !retry) || (rewind_to.is_some() && !retry);
        let turn_id = crate::util::random_uuid();
        let preview = staged_edit_turn(&turn_id, &edit.text, edited, &prepared.attachments);
        let notes = {
          let mut c = self.core.lock();
          self.settle_edit_lifecycle(&mut c);
          c.picks.persistent_required = codex_persistent::confirmed(&controls.options);
          c.state.controls = controls;
          if rewind_to.is_some() {
            c.hooks.routed = Default::default();
            // The context shrank with the history; the next call reports it again
            c.state.usage = None;
            // The goal went back with it (the agent's answer: the updates are held while editing), without a milestone
            // row, since the rows of the cut turns go too
            if let Some(goal) = rewound_goal.take() {
              apply_goal(&mut c.state, goal, false);
            }
            // Back to before the first message, the agent holds none: the edited one is its first again and carries
            // what a first prompt does (the workspace hooks' context files)
            if idx == 0 {
              c.unprompted = true;
            }
          }
          c.state.turns.truncate(idx);
          c.lineage.truncated(idx);
          self.relay_truncate(&mut c, idx);
          // The edited turn's ultracode: the prompt below rebuilds the native session with it first when it differs
          // from what that session was built with (`claim`)
          self.seed_ultracode(&mut c, Some(&edit.settings));
          c.phase.editing = false;
          c.phase.running = true;
          c.phase.staging = true;
          c.phase.staging_prompt = Some(preview);
          c.invalidate_view_caches();
          std::mem::take(&mut c.phase.edit_notifications)
        };
        self.replay_edit_notifications(notes, Some(sid.as_str()), true);
        accepted = true;
        self.log(if rewind_to.is_some() {
          "Rewound the native session to before the edited message"
        } else if pending {
          "Edit before retained history went out: the prompt hands over the shortened prefix"
        } else if continuing {
          "Continuing in the native session without rebuilding history"
        } else {
          "Retrying unchanged failed or cancelled message in the native session"
        });
        let me = self.clone();
        let text = edit.text.clone();
        crate::util::run_prefix(me.prompt(text, drafts, false, Some(Staged { prepared, edited, id: Some(turn_id), from_edit: true }), None));
        return Ok(());
      }
      if let Some(b) = rebuilt {
        prepared.blocks = b;
      }
      // The fresh session is built with the edited turn's ultracode; the live one keeps its own if the edit fails
      {
        let mut c = self.core.lock();
        ultracode_before = Some((c.ultracode.on, c.ultracode.sent));
        self.seed_ultracode(&mut c, Some(&edit.settings));
      }
      let req = self.session_request(&proc, None).await;
      let fresh = proc.request("session/new", req).await?;
      let fresh_id = fresh.get("sessionId").and_then(Value::as_str).filter(|id| !id.is_empty()).ok_or_else(|| anyhow!("session/new returned no session id"))?.to_owned();
      let mut controls = SessionControls::default();
      if !self.protocol_controls(&mut controls, fresh.get("modes"), fresh.get("configOptions"))
        && controls.modes.is_empty()
        && let Some(syn) = self.synthetic_modes()
      {
        controls.modes = syn;
        controls.mode_id = Some("default".into());
      }
      // The fresh peer reports its own mode list: split like a start (`access.rs`), keeping the level on screen
      let mut access = AccessState { level: self.core.lock().access.level.clone(), ..Default::default() };
      self.split_access(&mut controls, &mut access);
      if let Err(e) = self.apply_edit_settings(&proc, &fresh_id, &mut controls, &mut access, &edit.settings).await {
        // The live session stays; the fresh one would otherwise keep its query (Claude: a `claude` process) in the adapter
        if self.acp_session_id().as_deref() != Some(&fresh_id) {
          self.close_replaced(&proc, &fresh_id).await;
        }
        return Err(e);
      }
      let turn_id = crate::util::random_uuid();
      let preview = staged_edit_turn(&turn_id, &edit.text, true, &prepared.attachments);
      let (notes, replaced) = {
        let mut c = self.core.lock();
        self.settle_edit_lifecycle(&mut c);
        // An old query can own work after its prompt answered. Inspect it before truncating
        // rows or disconnecting task observers, including tasks with no visible transcript row.
        let live_tasks = |state: &crate::acp::transcript::normalize::NormalizeState| {
          state.tasks.tasks.values().any(|t| matches!(t.state, AsyncTaskState::Running | AsyncTaskState::Paused))
        };
        let keep = c.tree.any_running() || live_tasks(&c.state) || c.tree.states_mut().any(|(_, state)| live_tasks(state))
          || !c.relays.rounds.is_empty() || !c.questions.pending.is_empty() || !c.perms.pending.is_empty()
          || c.wake.pending(crate::util::now_ms()).is_some();
        let replaced = c.acp_session_id.replace(fresh_id.clone()).filter(|id| !keep && id != &fresh_id);
        c.unprompted = true;
        c.picks.persistent_required = codex_persistent::confirmed(&controls.options);
        c.state.controls = controls;
        c.state.turns.truncate(idx);
        c.lineage.truncated(idx);
        c.lineage.lineage_pending = false;
        c.lineage.history_context |= !prefix.is_empty();
        self.relay_truncate(&mut c, idx);
        // Background tasks and a scheduled wakeup in the retained turns ran in the replaced native session: their end
        // never reaches the fresh one, so left live they would keep the session in `background` for good
        self.disconnect_tasks(&mut c);
        c.state.usage = None;
        if self.synthesizes_goal(&c) {
          c.state.goal = None;
          c.goal_clearing = false;
        }
        c.state.commands = vec![];
        c.command_skill_paths.clear();
        c.compaction.at = None;
        c.access = access;
        c.perms.auto_approve = (self.synthetic_modes().is_some() && edit.settings.mode_id.as_deref() == Some("yolo")) || self.access_host_full(&c);
        c.phase.editing = false;
        c.phase.running = true;
        c.phase.staging = true;
        c.phase.staging_prompt = Some(preview);
        c.invalidate_view_caches();
        (std::mem::take(&mut c.phase.edit_notifications), replaced)
      };
      // Only the new session's command inventory replays, never old content or usage
      self.replay_edit_notifications(notes, Some(fresh_id.as_str()), false);
      accepted = true;
      let me = self.clone();
      let text = edit.text.clone();
      crate::util::run_prefix(me.prompt(text, drafts, false, Some(Staged { prepared, edited: true, id: Some(turn_id), from_edit: true }), None));
      if let Some(old) = replaced {
        self.close_replaced(&proc, &old).await;
      }
      Ok(())
    }
    .await;
    if !accepted {
      let (notes, sid) = {
        let mut c = self.core.lock();
        self.settle_edit_lifecycle(&mut c);
        if let Some((on, sent)) = ultracode_before {
          c.ultracode.on = on;
          c.ultracode.sent = sent;
        }
        c.phase.editing = false;
        c.phase.running = false;
        c.phase.staging = false;
        (std::mem::take(&mut c.phase.edit_notifications), c.acp_session_id.clone())
      };
      self.replay_edit_notifications(notes, sid.as_deref(), true);
      {
        let mut c = self.core.lock();
        self.touch(&mut c);
      }
      self.flush_queue();
    }
    result
  }

  /// Retry the last turn that stopped on an error. Once the attempt produced output the peer already holds the message and
  /// the work done so far, so the attempt stays and a hidden continue prompt carries the task on (sending the message
  /// again would have the agent start over on top of its own partial work). An empty attempt may never have reached the
  /// peer: it is dropped and the message sent again, an empty edited failure rebuilding its context. A continue that fails
  /// is retried with another continue. Retrying a turn a Retry itself opened restarts the connection first (`reconnect`:
  /// a live process that keeps failing on its old session, Grok's -32603, needs a fresh one), so a single Retry covers both
  pub async fn retry_turn(self: &Arc<Self>) -> Result<()> {
    let (user, agent, len, turn_id_check, plan_id, again) = {
      let c = self.core.lock();
      if c.phase.running || c.status != SessionStatus::Ready {
        return Ok(());
      }
      let len = c.state.turns.len();
      let (Some(Turn::User(user)), Some(Turn::Agent(agent))) =
        (len.checked_sub(2).and_then(|i| c.state.turns.get(i)), c.state.turns.last())
      else {
        return Ok(());
      };
      // Only the continues (Retry's own, an account switch's, the gate's) and a delivery of summoned agents' replies are
      // retried among automatic turns; /compact is not
      if user.auto == Some(true) && !is_continue(user) && !is_delivery(user) {
        return Ok(());
      }
      if is_context_length_error(agent.error.as_ref()) {
        return Err(anyhow!(context_length_hint(&c)));
      }
      if agent.stop.is_none_or(|s| matches!(s, TurnStop::EndTurn | TurnStop::Cancelled)) {
        return Ok(());
      }
      let plan_id = plan_execution_id(&Turn::User(user.clone()), len.checked_sub(3).and_then(|i| c.state.turns.get(i)));
      let again = agent.started_at.is_some() && c.retried_turn == agent.started_at;
      (user.clone(), agent.clone(), len, agent.started_at, plan_id, again)
    };
    let has_output = agent.blocks.iter().any(|b| !matches!(b, AgentBlock::Text(x) if x.markdown.trim().is_empty()));
    let continuing = has_output || is_continue(&user);
    if again {
      self.log("retry: the retried turn failed again, reconnecting first");
      self.reconnect().await?;
      if self.status() != SessionStatus::Ready {
        return Ok(());
      }
    }
    if continuing {
      {
        let mut c = self.core.lock();
        let same = matches!(c.state.turns.last(), Some(Turn::Agent(a)) if a.started_at == turn_id_check && *a == agent);
        if c.phase.running || c.status != SessionStatus::Ready || !same {
          return Ok(());
        }
        // A continue that failed before doing anything leaves no trace; the turn it continues keeps its own error row
        if !has_output {
          let keep = c.state.turns.len() - 2;
          c.state.turns.truncate(keep);
          c.lineage.truncated(keep);
          self.relay_truncate(&mut c, keep);
          c.invalidate_view_caches();
        }
        c.retry_pending = true;
      }
      // A goal's next turn that failed before doing anything goes out again as itself, so the agent runs it as a goal turn
      let (text, origin) = if user.is_goal_continue() && !has_output { (user.text.clone(), Origin::GoalContinue) } else { (t("host.retryContinuePrompt"), Origin::Retry) };
      self.clone().prompt_inner(text, vec![], origin, None, None).await;
      self.core.lock().retry_pending = false;
      return Ok(());
    }
    if user.edited && !has_output {
      // Retry follows the composer's live selections, just like an unedited failed prompt.
      let settings = capture_turn_settings(&self.core.lock().state.controls);
      let n = user.attachments.as_ref().map(Vec::len).unwrap_or(0);
      return self
        .edit_turn(EditTurnRequest {
          session_id: self.id.clone(),
          turn_index: (len - 2) as u64,
          turn_count: len as u64,
          original_text: user.text.clone(),
          turn_id: user.id.clone(),
          text: user.text.clone(),
          attachments: vec![],
          retained_attachments: (0..n as i64).collect(),
          settings,
          intent: None,
        })
        .await;
    }
    // A delivery of summoned agents' replies that failed before any output goes out again as the same automatic message:
    // its rounds were marked delivered when it was claimed, so nothing else would bring their results back
    if is_delivery(&user) {
      {
        let mut c = self.core.lock();
        let same = matches!(c.state.turns.last(), Some(Turn::Agent(a)) if a.started_at == turn_id_check && *a == agent);
        // The claim takes a delivery only into a free session with an empty queue: checked first, so a refused resend
        // never drops the failed turn
        if c.phase.running || c.status != SessionStatus::Ready || !same || !c.queue.entries.is_empty() || c.pending_prompt.is_some() {
          return Ok(());
        }
        let keep = c.state.turns.len() - 2;
        c.state.turns.truncate(keep);
        c.lineage.truncated(keep);
        self.relay_truncate(&mut c, keep);
        c.invalidate_view_caches();
        c.retry_pending = true;
      }
      self.clone().prompt_inner(user.text, vec![], Origin::Subagents, None, None).await;
      self.core.lock().retry_pending = false;
      return Ok(());
    }
    let drafts = restore_drafts(&self.id, user.attachments.as_deref().unwrap_or(&[]), &self.deps.blobs).await?;
    {
      // Attachment reads yield; a second click or another send may have claimed the turn
      let mut c = self.core.lock();
      let same = matches!(c.state.turns.last(), Some(Turn::Agent(a)) if a.started_at == turn_id_check && *a == agent);
      if c.phase.running || c.status != SessionStatus::Ready || !same {
        return Ok(());
      }
      let keep = c.state.turns.len() - 2;
      c.state.turns.truncate(keep);
      c.lineage.truncated(keep);
      self.relay_truncate(&mut c, keep);
      c.invalidate_view_caches();
      c.retry_pending = true;
    }
    self.prompt(user.text, drafts, false, None, plan_id).await;
    self.core.lock().retry_pending = false;
    Ok(())
  }
}

/// The automatic message delivering summoned agents' replies to the root
fn is_delivery(user: &UserTurn) -> bool {
  user.auto == Some(true) && user.auto_reason == Some(AutoReason::Subagents)
}

/// A hidden turn that asks the agent to carry on from its own context: Retry's, the one after an account switch, the
/// workspace gate's findings, or an active goal's next turn
fn is_continue(user: &UserTurn) -> bool {
  (user.auto == Some(true) && matches!(user.auto_reason, Some(AutoReason::Retry | AutoReason::AccountSwitch | AutoReason::Gate))) || user.is_goal_continue()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn prompt_text_bytes_ignores_images_and_counts_decoded_text() {
    let text = r#"{"a":"\"hello\"\nworld"}"#;
    let blocks = vec![
      json!({ "type": "text", "text": text }),
      json!({ "type": "image", "mimeType": "image/png", "data": "a".repeat(500_000) }),
      json!({ "type": "resource", "resource": { "uri": "acpira://history/s1", "mimeType": "text/plain", "text": text } }),
    ];
    assert_eq!(prompt_text_bytes(&blocks), text.len() + "acpira://history/s1".len() + text.len() + 16);
  }
}
