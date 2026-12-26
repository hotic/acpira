//! Forks: a new session from a source's turns up to an agent turn, on the same agent or another, with the blobs the
//! copied turns point at

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};

use acpira_shared::model_shapes::is_model_control;
use acpira_shared::subagents::{StateSource, SubagentState};
use acpira_shared::transcript::*;
use acpira_shared::turn_settings::capture_turn_settings;

use super::{SessionManager, Viewer};
use crate::acp::session::AcpSession;
use crate::i18n::{t, tp};
use crate::limits::RENAME_MAX;
use crate::store::record::{ForkedFrom, SessionRecord};
use crate::store::transcript_store::is_session_id;
use crate::util::{clip, ms_of_iso, now_iso, random_uuid};

/// Keep an omitted `branch` distinct from an explicit false when forwarding a fork to another engine.
pub(super) struct ForkOptions {
  pub turn_index: Option<i64>,
  pub agent: Option<String>,
  pub branch: Option<bool>,
  pub side_chat: bool,
}

/// Whether the preceding user prompt ran `/compact` (`Thread.tsx` `isCompacting`)
fn is_compacting(prev: Option<&Turn>) -> bool {
  let Some(Turn::User(u)) = prev else { return false };
  let trimmed = u.text.trim();
  trimmed == "/compact" || trimmed.strip_prefix("/compact").is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// Whether the following user turn continues the reply before it without starting a fresh action row (`Thread.tsx` `joinsReply`)
fn joins_reply(next: Option<&Turn>) -> bool {
  let Some(Turn::User(u)) = next else { return false };
  if u.auto != Some(true) {
    return false;
  }
  matches!(u.auto_reason, Some(AutoReason::AccountSwitch | AutoReason::Retry | AutoReason::Gate | AutoReason::Subagents))
    || u.is_goal_continue()
}

/// Whether a settled agent turn carries forkable content or an outcome that shows the fork action
/// (`turnOutcome.ts` `hasTurnContent` / `hasTurnStats` + failure / refusal stops)
fn is_forkable_agent_turn(turn: &AgentTurn) -> bool {
  let has_content = turn.blocks.iter().any(|b| !matches!(b, AgentBlock::Notice(_) | AgentBlock::Goal(_) | AgentBlock::Compaction(_)));
  if has_content {
    return true;
  }
  if turn.stop == Some(TurnStop::Cancelled) && ((turn.started_at.is_some() && turn.ended_at.is_some()) || turn.usage.is_some()) {
    return true;
  }
  matches!(turn.stop, Some(TurnStop::Error | TurnStop::Refusal | TurnStop::MaxTokens | TurnStop::MaxTurnRequests))
}

/// The last turn in `turns` that offers the fork action in the message stream (`None` when none has settled yet).
pub(super) fn last_forkable_turn(turns: &[Turn], running: bool) -> Option<usize> {
  let last = turns.len().checked_sub(1)?;
  for i in (0..=last).rev() {
    let Turn::Agent(a) = &turns[i] else { continue };
    if running && i == last {
      continue;
    }
    if is_compacting(i.checked_sub(1).and_then(|p| turns.get(p))) {
      continue;
    }
    if joins_reply(turns.get(i + 1)) {
      continue;
    }
    if is_forkable_agent_turn(a) {
      return Some(i);
    }
  }
  None
}

/// Resolve an explicit `turn_index` or fall back to the session's last forkable agent turn when omitted.
pub(super) fn resolve_fork_turn(turns: &[Turn], running: bool, turn_index: Option<i64>) -> Result<usize> {
  if let Some(turn_index) = turn_index {
    let idx = usize::try_from(turn_index)
      .ok()
      .filter(|i| matches!(turns.get(*i), Some(Turn::Agent(_))))
      .ok_or_else(|| anyhow!(t("host.forkStale")))?;
    if running && idx == turns.len() - 1 {
      return Err(anyhow!(t("host.forkRunning")));
    }
    return Ok(idx);
  }
  if let Some(idx) = last_forkable_turn(turns, running) {
    return Ok(idx);
  }
  if running {
    return Err(anyhow!(t("host.forkRunning")));
  }
  Err(anyhow!(t("host.forkEmpty")))
}

/// A handed-over history may clip or omit turns even after it was sent: self-read recovers the full local record.
/// Older forks predate `history_context`, so their copied prefix still grants access on its own.
pub(super) fn holds_unseen_turns(record: &SessionRecord) -> bool {
  record.history_pending || record.history_context || record.forked_from.as_ref().is_some_and(|f| f.turn_index >= 0)
}

/// Same agent / account / cwd and still empty: keep the process instead of spawning another
/// The model the forked reply came from, as the source showed it: the prompt's recorded model resolved against the
/// source's model list, else the id the turn's usage reported, else the source's current model
fn fork_model_label(source: &SessionRecord, idx: usize) -> Option<String> {
  let control = source.controls.options.iter().find(|c| is_model_control(c));
  let name_of = |id: &str| control.and_then(|c| c.options.iter().find(|o| o.id == id)).map(|o| o.name.clone()).unwrap_or_else(|| id.to_owned());
  let prompt = source.turns[..idx].iter().rev().find_map(|t| match t {
    Turn::User(u) => Some(u),
    _ => None,
  });
  let chosen = control.and_then(|c| prompt.and_then(|u| u.settings.as_ref()).and_then(|s| s.config.get(&c.id)));
  let reported = source.turns[idx].as_agent().and_then(|a| a.usage.as_ref()).and_then(|u| u.model.as_deref());
  chosen.map(|id| name_of(id)).or_else(|| reported.map(name_of)).or_else(|| control.and_then(|c| c.value.as_deref()).map(name_of))
}

/// Every blob reference in a transcript: prompt and steer attachments, agent image blocks, images a reply's markdown
/// embeds, and image results of tool calls
pub(super) fn blob_slots<'a>(turns: &'a mut [Turn], out: &mut Vec<&'a mut Option<String>>) {
  fn image(c: &mut ToolContent) -> Option<&mut Option<String>> {
    match c {
      ToolContent::Image(r) => Some(&mut r.blob),
      _ => None,
    }
  }
  for turn in turns {
    match turn {
      Turn::User(u) => attachment_blob_slots(&mut u.attachments, out),
      Turn::Agent(a) => {
        for b in &mut a.blocks {
          match b {
            AgentBlock::Steer(s) => attachment_blob_slots(&mut s.attachments, out),
            AgentBlock::Image(i) => out.push(&mut i.blob),
            AgentBlock::Text(t) => out.extend(t.images.iter_mut().flatten().map(|r| &mut r.blob)),
            AgentBlock::Question(q) => out.extend(q.answer_images.iter_mut().flat_map(|m| m.values_mut()).flatten().map(|r| &mut r.blob)),
            AgentBlock::ToolCall(c) => {
              out.extend(c.content.as_mut().and_then(image));
              out.extend(c.contents.iter_mut().flatten().filter_map(image));
            }
            _ => {}
          }
        }
      }
    }
  }
}

pub(super) fn attachment_blob_slots<'a>(list: &'a mut Option<Vec<Attachment>>, out: &mut Vec<&'a mut Option<String>>) {
  for a in list.iter_mut().flatten() {
    match a {
      Attachment::Image { blob, .. } | Attachment::Text { blob, .. } | Attachment::Selection { blob, .. } => out.push(blob),
      Attachment::File { .. } | Attachment::Quote { .. } => {}
    }
  }
}

/// Every diff source in `turns` whose texts the record keeps as blobs (`store::diff_texts`)
pub(super) fn diff_slots<'a>(turns: &'a mut [Turn], out: &mut Vec<&'a mut DiffSource>) {
  for turn in turns {
    let Turn::Agent(a) = turn else { continue };
    for b in &mut a.blocks {
      let AgentBlock::ToolCall(c) = b else { continue };
      for item in c.content.iter_mut().chain(c.contents.iter_mut().flatten()) {
        if let ToolContent::Diff { source: Some(src), .. } = item
          && src.in_blobs()
        {
          out.push(src);
        }
      }
    }
  }
}

impl SessionManager {
  /// Fork from an agent turn (or the last forkable agent turn when `turn_index` is absent): a fresh session whose
  /// transcript is the source's turns up to that reply. `agent` moves the fork onto another agent, which starts the way
  /// a new session of it does (default account, remembered settings)
  pub async fn fork_session(self: &Arc<Self>, v: &Arc<Viewer>, source_id: &str, turn_index: Option<i64>, agent: Option<String>, branch: bool) -> Result<()> {
    if !is_session_id(source_id) {
      return Ok(());
    }
    let live = self.live(source_id);
    let source = match &live {
      Some(l) => l.to_record(),
      None => match self.deps.store.load_detailed(source_id).await {
        Ok(record) => record,
        Err(error) => return Err(anyhow!(self.record_load_message(source_id, &error))),
      },
    };
    let running = live.as_ref().is_some_and(|l| l.is_running())
      || self
        .state
        .lock()
        .elsewhere
        .values()
        .flatten()
        .any(|s| s.id == source_id && matches!(s.state, Some(SummaryState::Working | SummaryState::Waiting)));
    self.fork_record(v, source, running, None, ForkOptions { turn_index, agent, branch: Some(branch), side_chat: false }).await
  }

  /// `fork_session` from the source's record. `host`: the source is a session of that SSH host's engine forked onto this
  /// machine (`fork_host_session`), so nothing of where it ran comes along: the fork starts on the account a new
  /// session here would, is filed where this machine filed its source, and copies blobs fetched from the host
  pub(super) async fn fork_record(
    self: &Arc<Self>,
    v: &Arc<Viewer>,
    source: SessionRecord,
    running: bool,
    host: Option<&Arc<super::hosts::HostRun>>,
    options: ForkOptions,
  ) -> Result<()> {
    let ForkOptions { turn_index, agent, branch, side_chat: opt_side } = options;
    let branch = branch.unwrap_or(false);
    let source_id = source.id.as_str();
    let side_chat = opt_side || v.state.lock().is_side;
    // A blank window, or one opened while the very first answer is streaming, has no completed prefix.
    let cut = if side_chat && turn_index == Some(-1) { None } else { Some(resolve_fork_turn(&source.turns, running, turn_index)?) };
    let turn_index = cut.map_or(-1, |i| i as i64);
    // Another agent only when it is one this engine can launch; naming the source's own agent is a plain fork
    let target = agent.filter(|a| a != &source.agent);
    if let Some(id) = &target
      && !self.agents().iter().any(|a| &a.id == id)
    {
      return Err(anyhow!(tp("host.forkAgentUnknown", &[("agent", id)])));
    }
    let model = target.as_ref().and(cut).and_then(|idx| fork_model_label(&source, idx));
    let mut turns: Vec<Turn> = source.turns[..cut.map_or(0, |i| i + 1)].to_vec();
    // Live-only state does not travel
    for turn in turns.iter_mut().filter_map(Turn::as_agent_mut) {
      turn.activity = None;
      turn.acp_fork_point = None;
      for b in &mut turn.blocks {
        match b {
          AgentBlock::Text(x) if x.streaming == Some(true) => x.streaming = Some(false),
          AgentBlock::Thought(x) if x.streaming == Some(true) => x.streaming = Some(false),
          _ => {}
        }
      }
    }
    let now = now_iso();
    let subagents: Vec<_> = source
      .subagents
      .clone()
      .unwrap_or_default()
      .into_iter()
      .filter(|n| cut.is_some_and(|idx| n.core.turn_index as usize <= idx))
      .map(|mut n| {
        if n.core.state == SubagentState::Running {
          n.core.state = SubagentState::Disconnected;
          n.core.state_source = StateSource::Local;
          n.core.ended_at = ms_of_iso(&now);
        }
        n.core.cancel_requested = None;
        n
      })
      .collect();
    // A fork onto another agent takes nothing of the source's agent setup: the target's default account, and its
    // controls come from its own start (seeded below like a new session's), not the source's model list
    let (agent_id, account_id, controls) = match &target {
      Some(id) => (id.clone(), self.default_account(id), SessionControls::default()),
      None if host.is_some() => (source.agent.clone(), self.default_account(&source.agent), source.controls.clone()),
      None => (source.agent.clone(), source.account_id.clone(), source.controls.clone()),
    };
    // A fork stays in its source's category; a host's session is filed in this machine's own list (`host_filed`)
    let category = match host {
      Some(_) => self.categories().host_filed.get(source_id).cloned(),
      None => source.category.clone(),
    };
    // Keep inheriting an existing sub-branch's root only while that root still lives in the same visibility scope;
    // once the root is deleted, archived, or moved elsewhere, the orphaned branch stands on its own as a new root.
    let existing_root = source
      .forked_from
      .as_ref()
      .and_then(|f| f.branch_of.as_deref())
      .filter(|root_id| self.is_live_branch_root(root_id, &source, category.as_deref()));
    let branch_of = branch.then(|| {
      existing_root
        .map(str::to_owned)
        .unwrap_or_else(|| source.id.clone())
    });
    // Avoid stacking repeated "Fork: " / "分支：" prefixes when forking a session that already carries one (or spawning a peer branch)
    let keep_title = (branch && existing_root.is_some()) || has_fork_prefix(&source.title);
    let title = if side_chat {
      t("session.untitled").to_string()
    } else if keep_title {
      clip(&source.title, RENAME_MAX)
    } else {
      clip(&tp("session.forkTitle", &[("title", &source.title)]), RENAME_MAX)
    };
    let mut record = SessionRecord {
      id: random_uuid(),
      agent: agent_id,
      account_id,
      acp_session_id: None,
      cwd: source.cwd.clone(),
      title,
      created_at: now.clone(),
      updated_at: now,
      turns,
      controls,
      usage: None,
      commands: vec![],
      pinned: None,
      archived: None,
      category,
      renamed: false,
      history_pending: cut.is_some(),
      lineage_pending: false,
      history_context: cut.is_some(),
      forked_from: Some(ForkedFrom {
        session_id: source.id.clone(),
        turn_index,
        agent: target.as_ref().map(|_| source.agent.clone()),
        model,
        branch_of,
        side_chat,
      }),
      import_pending: false,
      imported_from: None,
      subagents: (!subagents.is_empty()).then_some(subagents),
      goal: None,
      copy_of: None,
      client_ids: Vec::new(),
      // The fork keeps the plugin menus as they were picked
      plugin_menus: source.plugin_menus.clone(),
      agy_anchors: vec![],
      settings_from: source.settings_from.clone().filter(|_| host.is_none()),
    };
    // Every blob the copied turns point at (prompt / steer attachments and the images the agent produced, subagent
    // transcripts included) is re-saved under the fork's own blob dir; content-hash names keep the same file name
    let fork_id = record.id.clone();
    // Diff texts keep their names (a hash of the text, not of the stored bytes); a source missing one loses both and
    // reads as one without texts, never as an empty file
    let mut diffs = Vec::new();
    diff_slots(&mut record.turns, &mut diffs);
    for node in record.subagents.iter_mut().flatten() {
      diff_slots(&mut node.turns, &mut diffs);
    }
    let mut copied_texts: HashMap<String, bool> = HashMap::new();
    for src in diffs {
      let mut whole = true;
      for name in [src.old_blob.clone(), src.new_blob.clone()].into_iter().flatten() {
        if !copied_texts.contains_key(&name) {
          if let Some(run) = host {
            self.ensure_host_blob(run, &source.id, &name).await;
          }
          let ok = self.deps.store.copy_blob(&source.id, &fork_id, &name).await;
          copied_texts.insert(name.clone(), ok.map_err(|e| self.log(&format!("fork: diff text {name} not copied ({e})"))).is_ok());
        }
        whole &= copied_texts[&name];
      }
      if !whole {
        (src.old_blob, src.new_blob) = (None, None);
      }
    }
    let mut slots = Vec::new();
    blob_slots(&mut record.turns, &mut slots);
    for node in record.subagents.iter_mut().flatten() {
      blob_slots(&mut node.turns, &mut slots);
    }
    // One copy per distinct blob; a name that could not be copied is dropped everywhere it appears
    let mut copied: HashMap<String, Option<String>> = HashMap::new();
    for blob in slots {
      let Some(name) = blob.clone() else { continue };
      if !copied.contains_key(&name) {
        let ext = std::path::Path::new(&name).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        if let Some(run) = host {
          self.ensure_host_blob(run, &source.id, &name).await;
        }
        let hashed = name
          .rsplit_once('.')
          .is_some_and(|(stem, _)| stem.len() == 16 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        // Already content-hashed blobs link straight into the fork without reading file bytes into RAM;
        // legacy pre-hash names still re-hash through `save_blob`.
        let result = if hashed {
          self.deps.store.copy_blob(&source.id, &fork_id, &name).await.map(|()| name.clone())
        } else {
          match self.deps.store.read_blob(&source.id, &name).await {
            Ok(bytes) => self.deps.store.save_blob(&fork_id, &ext, &bytes).await.map(|(n, _)| n),
            Err(e) => Err(e),
          }
        };
        let next = result.map_err(|e| self.log(&format!("fork: blob {name} not copied ({e})"))).ok();
        copied.insert(name.clone(), next);
      }
      *blob = copied[&name].clone();
    }
    self.deps.store.flush(Arc::new(record.clone())).await?;
    if !side_chat {
      self.drop_empty_current(v).await;
    }
    let s = AcpSession::new(record, self.session_deps());
    s.sent_by(&v.sent_from());
    s.set_last_wire(v.wire());
    s.emit("session.created", || serde_json::json!({ "how": "fork", "forkedFrom": source_id }));
    // The target's controls the way new_session_for seeds them: its known controls with the remembered settings laid
    // over before the spawn (held, so a prompt sent while it spawns waits for them), adopted once it is up
    // A side window accepts input as soon as the child is ready, before replay finishes.
    // Even a same-agent fork must hold the source model across that interval.
    let last = match &target {
      Some(id) => self.last_settings(id),
      None if side_chat => Some(capture_turn_settings(&source.controls)),
      None => None,
    };
    if let Some(id) = &target {
      s.preview_controls(&self.known_start_controls(id, last.as_ref()).await, last.as_ref());
    }
    if let Some(last) = &last {
      s.hold_settings(last);
    }
    self.state.lock().live.insert(s.id.clone(), s.clone());
    self.set_active(v, Some(s.id.clone()));
    self.process_change(&s.id);
    // Side chats may fork a settled, precisely addressed reply while later work is running.
    // start_fork still checks the native session id, account, model and exact-cut capability.
    if let Some(idx) = cut.filter(|_| host.is_none() && target.is_none() && (!running || side_chat)) {
      s.start_fork(&source, idx).await;
    } else {
      s.start().await;
    }
    self.note_session_controls(&s);
    if let Some(last) = last {
      let picked = s.adopt_controls(last).await;
      self.remember_picked(&s, &picked);
    } else if target.is_none() && s.status() == SessionStatus::Ready {
      s.adopt_controls(capture_turn_settings(&source.controls)).await;
    }
    Ok(())
  }
  /// True when `root_id` still exists under the same archive / category / project scope as `source`.
  /// Checks trash/deleting and mounted live state first so an immediately preceding archive, delete, pin, or move
  /// on a live root is never stale behind `st.index` (closed records update `st.index` synchronously in `patch_record`).
  fn is_live_branch_root(&self, root_id: &str, source: &SessionRecord, category: Option<&str>) -> bool {
    {
      let st = self.state.lock();
      if st.trash.contains_key(root_id) || st.deleting.contains_key(root_id) {
        return false;
      }
    }
    let summary = self
      .live(root_id)
      .map(|l| l.summary())
      .or_else(|| self.sessions().into_iter().find(|s| s.id == root_id));
    let Some(root) = summary else { return false };
    let cats = self.categories();
    root.archived.unwrap_or(false) == source.archived.unwrap_or(false)
      && root.category.as_deref() == category
      && cats.project_of(&root.cwd) == cats.project_of(&source.cwd)
  }
}

/// Matches known localized `session.forkTitle` prefixes so repeated forks never stack "Fork: Fork: …".
fn has_fork_prefix(title: &str) -> bool {
  const KNOWN: &[&str] = &[
    "fork:",
    "分支：",
    "分支:",
    "フォーク：",
    "フォーク:",
    "포크:",
    "포크：",
    "bifurcación:",
    "abzweigung:",
    "bifurcation:",
    "bifurcation :",
    "ответвление:",
  ];
  let trimmed = title.trim_start();
  let localized = tp("session.forkTitle", &[("title", "")]);
  let localized = localized.trim();
  if !localized.is_empty() && trimmed.starts_with(localized) {
    return true;
  }
  let head: String = trimmed.chars().take(16).collect::<String>().to_lowercase();
  KNOWN.iter().any(|prefix| head.starts_with(prefix))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn user(text: &str) -> Turn {
    Turn::User(UserTurn { text: text.into(), ..Default::default() })
  }

  fn agent_text(markdown: &str, stop: Option<TurnStop>) -> Turn {
    Turn::Agent(AgentTurn {
      blocks: vec![AgentBlock::Text(TextBlock {
        id: Some("t".into()),
        phase: None,
        markdown: markdown.into(),
        streaming: Some(false),
        images: None,
        ended_at: None,
        resumed_at: None,
      })],
      stop,
      ..Default::default()
    })
  }

  fn agent_blocks(blocks: Vec<AgentBlock>, stop: Option<TurnStop>) -> Turn {
    Turn::Agent(AgentTurn { blocks, stop, ..Default::default() })
  }

  #[test]
  fn resolve_omitted_turn_picks_last_forkable_reply() {
    // Trailing /compact and goal-only turns are skipped in favour of the last real reply.
    let turns = vec![
      user("first"),
      agent_text("answer 1", Some(TurnStop::EndTurn)),
      user("/compact"),
      agent_blocks(vec![AgentBlock::Compaction(CompactionBlock { id: "c".into(), status: CompactionStatus::Completed, error: None })], Some(TurnStop::EndTurn)),
      Turn::User(UserTurn { text: "/goal pause".into(), auto: Some(true), auto_reason: Some(AutoReason::Goal), ..Default::default() }),
      agent_blocks(vec![AgentBlock::Goal(GoalBlock { event: GoalEvent::Paused, objective: None, iterations: None, tokens_used: None, time_used_seconds: None })], Some(TurnStop::EndTurn)),
    ];
    assert_eq!(resolve_fork_turn(&turns, false, None).unwrap(), 1);
  }

  #[test]
  fn resolve_omitted_turn_skips_running_tail_and_continued_predecessor() {
    let turns = vec![
      user("first"),
      agent_text("answer 1", Some(TurnStop::EndTurn)),
      user("second"),
      agent_text("partial", Some(TurnStop::Error)),
      Turn::User(UserTurn { text: "continue".into(), auto: Some(true), auto_reason: Some(AutoReason::Retry), ..Default::default() }),
      agent_text("streaming", None),
    ];
    // Turn 5 is running, turn 3 was continued by turn 4, so turn 1 is the last forkable turn.
    assert_eq!(resolve_fork_turn(&turns, true, None).unwrap(), 1);
    // Once turn 5 finishes, it becomes the last forkable turn.
    assert_eq!(resolve_fork_turn(&turns, false, None).unwrap(), 5);
  }

  #[test]
  fn resolve_omitted_turn_reports_running_or_empty_when_none_is_forkable() {
    let empty: Vec<Turn> = vec![];
    assert_eq!(resolve_fork_turn(&empty, false, None).unwrap_err().to_string(), t("host.forkEmpty"));
    let first_running = vec![user("hi"), agent_text("...", None)];
    assert_eq!(resolve_fork_turn(&first_running, true, None).unwrap_err().to_string(), t("host.forkRunning"));
    let error_only = vec![user("hi"), agent_blocks(vec![], Some(TurnStop::Error))];
    assert_eq!(resolve_fork_turn(&error_only, false, None).unwrap(), 1);
  }

  #[test]
  fn has_fork_prefix_detects_known_prefixes_case_insensitively() {
    assert!(has_fork_prefix("Fork: Demo"));
    assert!(has_fork_prefix("  fork: Demo"));
    assert!(has_fork_prefix("分支：Art-Workspace"));
    assert!(has_fork_prefix("分支: Art-Workspace"));
    assert!(has_fork_prefix("Bifurcation : Test"));
    assert!(!has_fork_prefix("Art-Workspace"));
    assert!(!has_fork_prefix("Forklift notes"));
  }
}
