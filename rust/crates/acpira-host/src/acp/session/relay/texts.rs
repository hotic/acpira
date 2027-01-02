//! What the child and the caller read of a round: the brief, the note on what the round changed, and the answers
//! an `ask_agent` call returns (dispatched, waiting, a question, done)

use std::path::PathBuf;

use anyhow::anyhow;
use serde_json::Value;

use acpira_agent::prompt::{BASE, Library};
use acpira_shared::subagents::{REVIEWER_BRIEF, RelayMode, SubagentDuty, SubagentGroup, SubagentPersona, SubagentState};
use acpira_shared::transcript::{AgentBlock, DiffKind, ToolContent, ToolKind, ToolStatus, Turn};
use acpira_store::session_digest::TurnCounter;

use super::{NOTE_FILES, route_key};
use super::personas::{node_persona, who};
use crate::acp::session::hooks::{Reach, edit_paths, row_reach};
use crate::acp::session::{AcpSession, Core};
use crate::relay_wire::HubReply;

pub(super) fn short(id: &str) -> String {
  id.chars().take(8).collect()
}

pub(super) fn clip(s: &str, max: usize) -> String {
  let line = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
  let mut out: String = line.chars().take(max).collect();
  if line.chars().count() > max {
    out.push('…');
  }
  out
}

/// Maximum characters kept when attaching the parent session's latest raw user message
const USER_REQUEST_MAX_CHARS: usize = 4000;
/// Head and tail slices kept when a long user message is truncated so both the goal and trailing constraints survive
const USER_REQUEST_HEAD_CHARS: usize = 2400;
const USER_REQUEST_TAIL_CHARS: usize = 1400;

/// The parent session's latest raw user turn, attached on round 1 when enabled by the persona or call
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UserRequestContext {
  /// Parent session link (`acpira://session/<id>`) so the child can `read_session` if it needs earlier turns
  pub session_link: String,
  /// 1-based turn number matching `read_session`'s `from` / `to` arguments
  pub turn: u32,
  /// Display label of the calling agent (e.g. `Antigravity (gemini-4-neon)` or a summoned persona)
  pub caller: String,
  /// Raw user message text (head + tail preserved when exceeding `USER_REQUEST_MAX_CHARS`)
  pub text: String,
  /// Attachment names/labels on that user turn, if any (not inlined as media)
  pub attachments: Vec<String>,
}

/// Escape attribute characters so user or persona labels cannot break the wrapper tags
fn escape_attr(s: &str) -> String {
  s.chars()
    .map(|c| match c {
      '"' => "&quot;".to_owned(),
      '>' => "&gt;".to_owned(),
      '<' => "&lt;".to_owned(),
      '\n' | '\r' => " ".to_owned(),
      other => other.to_string(),
    })
    .collect()
}

/// Extract the parent session's latest non-automatic user turn (plus any subsequent steered user follow-ups on the
/// active turn) for round-1 intent passthrough
pub(super) fn latest_user_request(turns: &[Turn], session_id: &str, caller: String) -> Option<UserRequestContext> {
  let mut counter = TurnCounter::default();
  let mut latest: Option<(usize, u32, &acpira_shared::transcript::UserTurn)> = None;
  for (idx, t) in turns.iter().enumerate() {
    match t {
      Turn::User(u) => {
        let n = counter.user(u.auto == Some(true));
        if u.auto != Some(true) {
          latest = Some((idx, n, u));
        }
      }
      Turn::Agent(_) => {
        counter.agent();
      }
    }
  }
  let (user_idx, turn, user) = latest?;
  let mut parts: Vec<&str> = Vec::new();
  let first = user.text.trim();
  if !first.is_empty() {
    parts.push(first);
  }
  let mut attachments: Vec<String> = Vec::new();
  let mut collect_attachments = |list: Option<&[acpira_shared::transcript::Attachment]>| {
    for a in list.into_iter().flatten() {
      if let Some(label) = match a {
        acpira_shared::transcript::Attachment::Image { name, .. } => Some(name.clone().unwrap_or_else(|| "image".into())),
        other => other.label(),
      } {
        attachments.push(label);
      }
    }
  };
  collect_attachments(user.attachments.as_deref());
  // Mid-turn steers live as `AgentBlock::Steer` inside the following agent turn(s): append them chronologically so
  // user scope clarifications sent during the turn are never dropped
  for t in &turns[user_idx + 1..] {
    if let Turn::Agent(a) = t {
      for b in &a.blocks {
        if let acpira_shared::transcript::AgentBlock::Steer(s) = b {
          let steered = s.text.trim();
          if !steered.is_empty() {
            parts.push(steered);
          }
          collect_attachments(s.attachments.as_deref());
        }
      }
    }
  }
  if parts.is_empty() && attachments.is_empty() {
    return None;
  }
  let raw = parts.join("\n\n");
  let session_link = format!("acpira://session/{session_id}");
  let chars: Vec<char> = raw.chars().collect();
  let text = if chars.len() > USER_REQUEST_MAX_CHARS {
    let head: String = chars[..USER_REQUEST_HEAD_CHARS].iter().collect();
    let tail: String = chars[chars.len() - USER_REQUEST_TAIL_CHARS..].iter().collect();
    format!("{head}\n… (middle truncated; use read_session on {session_link} with from={turn} to={turn} for the full turn) …\n{tail}")
  } else {
    raw
  };
  Some(UserRequestContext { session_link, turn, caller, text, attachments })
}

/// Optional per-round additions produced by `beforeRelay` hooks and semantic routing
#[derive(Debug, Default)]
pub(super) struct BriefExtras<'a> {
  pub extra_context: &'a [String],
  pub review_frame: bool,
}

/// The task the child receives: optionally the parent session's raw user request separated from the caller's handoff,
/// the persona's standing brief, the read-only rule for a consult, what is handed over of the caller's changes, and
/// how to end (by collaboration style and mode)
#[cfg_attr(not(test), allow(dead_code, reason = "convenience wrapper used by unit tests"))]
pub(super) fn compose_brief(
  prompt: &str,
  persona: &SubagentPersona,
  mode: RelayMode,
  handover: Option<&str>,
  user_request: Option<&UserRequestContext>,
  prompts: &Library,
) -> String {
  compose_brief_with(prompt, persona, mode, handover, user_request, &BriefExtras::default(), prompts)
}

pub(super) fn compose_brief_with(
  prompt: &str,
  persona: &SubagentPersona,
  mode: RelayMode,
  handover: Option<&str>,
  user_request: Option<&UserRequestContext>,
  extras: &BriefExtras<'_>,
  prompts: &Library,
) -> String {
  let mut parts = vec![];
  if let Some(req) = user_request {
    let mut user_block = format!("<user-request session=\"{}\" turn=\"{}\">\n", escape_attr(&req.session_link), req.turn);
    if !req.text.is_empty() {
      user_block.push_str(&req.text);
    }
    if !req.attachments.is_empty() {
      if !req.text.is_empty() {
        user_block.push('\n');
      }
      user_block.push_str(&format!("[Attachments on this turn (names only, not inlined): {}]", req.attachments.join(", ")));
    }
    user_block.push_str("\n</user-request>");
    let caller_block = format!("<caller-handoff from=\"{}\">\n{}\n</caller-handoff>", escape_attr(&req.caller), prompt.trim());
    parts.push(format!("{user_block}\n\n{caller_block}"));
    parts.push(prompts.text("relay/user-request", BASE));
  } else {
    parts.push(prompt.trim().to_owned());
  }
  if let Some(b) = persona.brief.as_deref().filter(|b| !b.trim().is_empty()) {
    parts.push(b.trim().to_owned());
  }
  for ctx in extras.extra_context {
    let trimmed = ctx.trim();
    if !trimmed.is_empty() {
      parts.push(trimmed.to_owned());
    }
  }
  if mode == RelayMode::Consult {
    parts.push(prompts.text("relay/consult", BASE));
  }
  if let Some(h) = handover {
    parts.push(h.to_owned());
  }
  let effective_duty = if extras.review_frame { SubagentDuty::Reviewer } else { persona.duty };
  let closing = prompts.text(closing(effective_duty, mode), BASE);
  parts.push(prompts.render(frame_name(persona, extras.review_frame), BASE, &[("closing", &closing)]));
  parts.join("\n\n")
}

/// Which relay closing frame matches the persona's collaboration style; reviewers still carrying the legacy
/// `REVIEWER_BRIEF` preset keep the neutral frame to avoid duplicating review instructions, while short custom notes
/// (such as language preferences) keep `relay/frame-reviewer`
fn frame_name(persona: &SubagentPersona, review_frame: bool) -> &'static str {
  let effective = if review_frame { SubagentDuty::Reviewer } else { persona.duty };
  match effective {
    SubagentDuty::Peer => "relay/frame-peer",
    SubagentDuty::Guided => "relay/frame-guided",
    SubagentDuty::Reviewer => {
      let has_legacy_review_brief = persona.brief.as_deref().map(str::trim).is_some_and(|b| b == REVIEWER_BRIEF || b.starts_with("You are a reviewer."));
      if has_legacy_review_brief { "relay/frame" } else { "relay/frame-reviewer" }
    }
    _ => "relay/frame",
  }
}

/// The prompt saying what the final reply ends with, by what the round was for
pub(super) fn closing(duty: SubagentDuty, mode: RelayMode) -> &'static str {
  match (duty, mode) {
    (SubagentDuty::Reviewer, _) => "relay/closing-review",
    (_, RelayMode::Consult) => "relay/closing-consult",
    _ => "relay/closing-work",
  }
}

/// The files a round's edit rows name, with the lines their diffs add and remove (repeated edits of a file add up), and
/// whether it also ran something that can write anywhere (a command, an MCP tool, an edit naming no file): the rule the
/// workspace gate's `row_reach` follows
pub(super) fn round_edits(turns: &[Turn]) -> (Vec<(String, u64, u64)>, bool) {
  let mut files: Vec<(String, u64, u64)> = vec![];
  let mut anywhere = false;
  let mut bump = |path: &str, add: u64, del: u64| match files.iter_mut().find(|f| f.0 == path) {
    Some(f) => {
      f.1 += add;
      f.2 += del;
    }
    None => files.push((path.to_owned(), add, del)),
  };
  for turn in turns.iter().filter_map(Turn::as_agent) {
    for b in &turn.blocks {
      let AgentBlock::ToolCall(tc) = b else { continue };
      if row_reach(tc) == Reach::Any {
        anywhere = true;
      }
      if !matches!(tc.kind, ToolKind::Edit | ToolKind::Delete | ToolKind::Move) || tc.status == ToolStatus::Failed {
        continue;
      }
      // `contents` holds every item when there are several, `content` the primary one otherwise
      let items: Vec<&ToolContent> = match &tc.contents {
        Some(list) => list.iter().collect(),
        None => tc.content.iter().collect(),
      };
      let mut counted = false;
      for item in items {
        if let ToolContent::Diff { lines, source: Some(src) } = item {
          let n = |k: DiffKind| lines.iter().filter(|l| l.kind == k).count() as u64;
          bump(&src.path, n(DiffKind::Add), n(DiffKind::Del));
          counted = true;
        }
      }
      if !counted {
        let paths = edit_paths(tc);
        let stat = tc.diff_stat.filter(|_| paths.len() == 1);
        for p in paths {
          bump(&p, stat.map_or(0, |s| s.add), stat.map_or(0, |s| s.del));
        }
      }
    }
  }
  (files, anywhere)
}

/// A path as the caller reads it: relative to the session's folder when inside it
fn shown_path(cwd: &str, path: &str) -> String {
  let p = std::path::Path::new(path);
  let rel = p.strip_prefix(cwd).ok().map(|r| r.to_path_buf()).or_else(|| {
    let top = std::fs::canonicalize(cwd).ok()?;
    let canon = std::fs::canonicalize(p).ok().or_else(|| Some(std::fs::canonicalize(p.parent()?).ok()?.join(p.file_name()?)))?;
    canon.strip_prefix(&top).ok().map(|r| r.to_path_buf())
  });
  match rel {
    Some(r) if !r.as_os_str().is_empty() => r.to_string_lossy().replace('\\', "/"),
    _ => path.to_owned(),
  }
}

/// The round's change note the caller reads after the reply: what its edit rows changed, and, when it also ran something
/// that can write anywhere, the other files whose state changed meanwhile (`changed`: None outside a git work tree,
/// where nothing can be seen)
pub(super) fn change_note(cwd: &str, edits: &[(String, u64, u64)], anywhere: bool, changed: Option<&[PathBuf]>) -> String {
  let listed: Vec<(String, u64, u64)> = {
    let mut out: Vec<(String, u64, u64)> = vec![];
    for (p, a, d) in edits {
      let shown = shown_path(cwd, p);
      match out.iter_mut().find(|f| f.0 == shown) {
        Some(f) => {
          f.1 += a;
          f.2 += d;
        }
        None => out.push((shown, *a, *d)),
      }
    }
    out
  };
  let extra: Vec<String> = match (anywhere, changed) {
    (true, Some(paths)) => {
      paths.iter().map(|p| shown_path(cwd, &p.to_string_lossy())).filter(|p| !listed.iter().any(|f| &f.0 == p)).collect()
    }
    _ => vec![],
  };
  let names = |list: Vec<String>| {
    let more = list.len().saturating_sub(NOTE_FILES);
    let mut out = list.into_iter().take(NOTE_FILES).collect::<Vec<_>>().join(", ");
    if more > 0 {
      out.push_str(&format!(" and {more} more"));
    }
    out
  };
  let edited = names(listed.iter().map(|(p, a, d)| if a + d > 0 { format!("{p} (+{a} -{d})") } else { p.clone() }).collect());
  match (listed.is_empty(), extra.is_empty()) {
    (true, true) if anywhere && changed.is_none() => {
      "it reported no file edits, and outside a git work tree Acpira cannot see what its commands changed".into()
    }
    (true, true) => "it changed no files".into(),
    (false, true) => format!("files it edited: {edited}"),
    (true, false) => format!("it edited no file itself, but these changed while its commands ran: {}", names(extra)),
    (false, false) => format!("files it edited: {edited}; these also changed while its commands ran: {}", names(extra)),
  }
}

pub(super) fn norm(s: &str) -> String {
  s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn busy(persona: &SubagentPersona, thread: &str) -> anyhow::Error {
  anyhow!("{} is still working on the previous round of thread {thread}. Call ask_agent with this thread and an empty prompt to wait for it.", who(persona))
}

/// A caller-facing note when a summoned round ended on its own for a reason other than `end_turn`
pub(super) fn stop_note(stop: &str) -> Option<String> {
  match stop {
    "" | "end_turn" | "cancelled" => None,
    "max_tokens" => Some("stopped at the output token limit (stopReason: max_tokens); the reply may be incomplete — follow up on this thread to continue".into()),
    "max_turn_requests" => Some("stopped at its step limit (stopReason: max_turn_requests) before finishing — follow up on this thread to continue or ask for a summary".into()),
    "refusal" => Some("stopped with a model refusal (stopReason: refusal)".into()),
    other => Some(format!("stopped early with stopReason: {other}")),
  }
}

/// A finished round as the caller reads it, the same live and later: the reply (and the round's notes: its setup and
/// what it changed), or why there is none (with the same notes: a stopped round may have changed files already)
pub(super) fn round_result(c: &Core, node: &str) -> std::result::Result<String, String> {
  let Some((state, reply, result)) = c.tree.relay_outcome(node) else { return Err("is gone.".into()) };
  let notes = c.relays.notes.get(node).filter(|n| !n.is_empty()).map(|n| format!("\n\n(Acpira: {}.)", n.join("; "))).unwrap_or_default();
  match state {
    SubagentState::Completed if notes.is_empty() => Ok(reply),
    SubagentState::Completed if reply.trim().is_empty() => Ok(format!("(no reply text){notes}")),
    SubagentState::Completed => Ok(format!("{}{notes}", reply.trim())),
    SubagentState::Cancelled if reply.trim().is_empty() => Err(format!("was cancelled.{notes}")),
    SubagentState::Cancelled => Err(format!("was cancelled. Its last words:\n\n{}{notes}", reply.trim())),
    SubagentState::Failed | SubagentState::Disconnected => {
      let reason = result.as_deref().map(str::trim).filter(|r| !r.is_empty()).unwrap_or("no reason given");
      let mut failure = format!("failed: {reason}{notes}");
      if let Some(thread) = c.tree.relay_thread_of(node) {
        failure.push_str(&format!("\n\n---\nthread: {thread}"));
        // A failed open or restore has a thread id too, but never bound this round to a conversation.
        if c.tree.node_for_peer(&route_key(&thread)).as_deref() == Some(node) {
          failure.push_str(" — Check existing results first. If work remains, try ask_agent with this `thread` and a new `prompt` to continue the same conversation.");
        }
      }
      Err(failure)
    }
    SubagentState::Running => Err("is still working.".into()),
  }
}

pub(super) fn final_reply(end: std::result::Result<String, String>, thread: &str, persona: &SubagentPersona) -> HubReply {
  match end {
    Ok(reply) => HubReply::Done(done_text(&reply, thread, persona)),
    Err(e) => HubReply::Error(format!("{} {e}", who(persona))),
  }
}

/// What a group call that sent its task off answers: each selected worker's thread, and that the replies come together
pub(super) fn group_dispatched_text(group: &SubagentGroup, started: &[(String, SubagentPersona)]) -> String {
  let members: Vec<String> = started.iter().map(|(th, p)| format!("{} (thread: {th})", who(p))).collect();
  let whom = if started.len() == 1 { "the one member".to_owned() } else { format!("the {} members", started.len()) };
  format!(
    "Sent to {whom} of {}: {}. Workers share this task board and can post updates to it. Carry on with other work that does not \
depend on them, or end your turn if there is none: Acpira sends you their replies together in one message when all are \
done. Do not poll, and do not do this task yourself meanwhile.",
    group.name,
    members.join(", ")
  )
}

/// What a call that sent a task off answers: the thread, and that the reply comes by itself
pub(super) fn dispatched_text(thread: &str, persona: &SubagentPersona) -> String {
  format!(
    "Sent to {} (thread: {thread}). Carry on with other work that does not depend on it, or end your turn if there is none: \
Acpira sends you its reply in a message when it is done. Do not poll, and do not do this task yourself meanwhile.",
    who(persona)
  )
}

/// The automatic message delivering finished rounds (each one as a call would have read it, under its persona and
/// thread) and the questions of rounds still running; `owner` is the caller it goes to (None = the root)
pub(super) fn wake_text(c: &Core, owner: Option<&str>, nodes: &[String], asking: &[String]) -> String {
  let mut parts = vec![];
  if !nodes.is_empty() {
    parts.push(if nodes.len() == 1 {
      "(Acpira) A summoned agent you sent off has finished. Its reply:".to_owned()
    } else {
      format!("(Acpira) The {} summoned agents you sent off have finished. Their replies:", nodes.len())
    });
  }
  for node in asking {
    let Some((h, name)) = c.tree.relay_harness(node) else { continue };
    let Some((_, questions)) = AcpSession::relay_question(c, node) else { continue };
    let persona = node_persona(&h, name.as_deref());
    parts.push(format!("## {} asks\n\n{}", who(&persona), question_text(&questions, &h.thread, &persona)));
  }
  for node in nodes {
    let Some((h, name)) = c.tree.relay_harness(node) else { continue };
    let persona = node_persona(&h, name.as_deref());
    let text = match final_reply(round_result(c, node), &h.thread, &persona) {
      HubReply::Done(t) | HubReply::Error(t) => t,
      _ => continue,
    };
    parts.push(format!("## {}\n\n{text}", who(&persona)));
  }
  // Delivered while other rounds it sent off still run (an `early` batch, or one sent in an earlier turn): the caller
  // may stop what a reply made moot instead of waiting for it
  let running: Vec<String> = c
    .relays
    .still_running(owner)
    .iter()
    .filter_map(|n| c.tree.relay_harness(n).map(|(h, name)| format!("{} (thread: {})", who(&node_persona(&h, name.as_deref())), h.thread)))
    .collect();
  if !nodes.is_empty() && !running.is_empty() {
    parts.push(format!(
      "Still running: {}. If a reply above settles what they were sent for, stop them (`stop` with the thread); otherwise their replies follow when they end.",
      running.join(", ")
    ));
  }
  parts.join("\n\n")
}

/// A child's open question as its caller reads it: every question with its options, and how to answer
pub(super) fn question_text(questions: &[acpira_shared::transcript::Question], thread: &str, persona: &SubagentPersona) -> String {
  let mut out = vec![format!("{} is waiting for an answer before it goes on (thread: {thread}):", who(persona))];
  for (i, q) in questions.iter().enumerate() {
    let title = q.title.as_deref().filter(|t| !t.trim().is_empty() && t.trim() != q.text.trim()).map(|t| format!("{}: ", t.trim())).unwrap_or_default();
    let many = if q.kind == acpira_shared::transcript::QuestionKind::Multiple { " (one or more)" } else { "" };
    out.push(format!("{}. {title}{}{many}", i + 1, q.text.trim()));
    for o in &q.options {
      out.push(match o.description.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(d) => format!("   - {}: {}", o.label, d.trim()),
        None => format!("   - {}", o.label),
      });
    }
    if !q.options.is_empty() && q.other != Some(false) {
      out.push("   - (or an answer of your own)".into());
    }
  }
  let how = if questions.len() == 1 {
    "pass the answer as `prompt`, or as `answers` with one entry"
  } else {
    "pass `answers`, one entry per question in this order"
  };
  out.push(format!(
    "Answer with ask_agent, thread {thread:?}: {how} (an option's label, or your own words). Only you are asked: decide it yourself when you can. When only the user can, \
tell them and end your turn without answering; the question then goes to them."
  ));
  out.join("\n")
}

/// A caller's answers as the card's would be: by question order, an option's label or id (any case) picks it, anything
/// else is the question's own text; one question may take the prompt instead
pub(super) fn caller_answers(
  questions: &[acpira_shared::transcript::Question],
  given: Option<&[String]>,
  prompt: &str,
) -> std::result::Result<acpira_shared::transcript::QuestionAnswers, String> {
  use acpira_shared::transcript::QuestionKind;
  let fallback = [prompt.to_owned()];
  let given = match given {
    Some(g) if !g.is_empty() => g,
    _ if questions.len() == 1 && !prompt.trim().is_empty() => &fallback[..],
    _ => return Err(format!("asks {} questions: pass `answers`, one entry per question.", questions.len())),
  };
  let mut out = acpira_shared::transcript::QuestionAnswers::new();
  for (q, a) in questions.iter().zip(given) {
    let a = a.trim();
    if a.is_empty() {
      continue;
    }
    let pick = |x: &str| q.options.iter().find(|o| o.label.trim().eq_ignore_ascii_case(x.trim()) || o.id.eq_ignore_ascii_case(x.trim())).map(|o| o.id.clone());
    let closed = !q.options.is_empty() && q.other == Some(false);
    let one = |x: &str| -> std::result::Result<String, String> {
      match pick(x) {
        Some(id) => Ok(id),
        None if closed => Err(format!(
          "only takes one of its options for {:?}: {}.",
          q.text.trim(),
          q.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>().join(", ")
        )),
        None => Ok(x.trim().to_owned()),
      }
    };
    let value = if q.kind == QuestionKind::Multiple && pick(a).is_none() {
      let items = a.split([',', '\n']).map(str::trim).filter(|x| !x.is_empty()).map(one).collect::<std::result::Result<Vec<_>, _>>()?;
      Value::from(items)
    } else if q.kind == QuestionKind::Multiple {
      Value::from(vec![one(a)?])
    } else {
      Value::from(one(a)?)
    };
    out.insert(q.id.clone(), value);
  }
  Ok(out)
}

/// An answer as `ask_caller` reports it: the text, or the picks joined
pub(super) fn answer_text(a: &Value) -> String {
  match a {
    Value::String(s) => s.trim().to_owned(),
    Value::Array(l) => l.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
    other => other.to_string(),
  }
}

fn done_text(reply: &str, thread: &str, persona: &SubagentPersona) -> String {
  let body = if reply.trim().is_empty() { "(no reply text)" } else { reply.trim() };
  format!("{body}\n\n---\nthread: {thread} — {}. Pass this thread to ask_agent to follow up in the same conversation.", who(persona))
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_shared::transcript::{Attachment, UserTurn};

  fn stub(duty: SubagentDuty) -> SubagentPersona {
    SubagentPersona {
      id: "p".into(),
      name: "P".into(),
      agent: "codex".into(),
      model: None,
      effort: None,
      fast: None,
      mode: RelayMode::Work,
      when: String::new(),
      brief: None,
      enabled: true,
      duty,
      changes: false,
      user_request: false,
    }
  }

  #[test]
  fn collaboration_styles_select_matching_relay_frames_without_duplicating_legacy_reviewer_brief() {
    let lib = Library::builtin();
    let peer = compose_brief("design the solver", &stub(SubagentDuty::Peer), RelayMode::Work, None, None, &lib);
    assert!(peer.contains("as an autonomous peer") && peer.contains("Respect explicit ownership"), "{peer}");
    assert!(!peer.contains("file splits"), "peer frame should not invite breaking file splits: {peer}");
    let guided = compose_brief("rename foo to bar", &stub(SubagentDuty::Guided), RelayMode::Work, None, None, &lib);
    assert!(guided.contains("Stay strictly within the requested scope") && guided.contains("stop early"), "{guided}");
    let reviewer = compose_brief("check diff", &stub(SubagentDuty::Reviewer), RelayMode::Consult, None, None, &lib);
    assert!(reviewer.contains("independent review") && reviewer.contains("severity (high / medium / low)"), "{reviewer}");
    // Short custom instructions (e.g. reply language) keep the independent reviewer frame
    let chinese_reviewer = SubagentPersona { brief: Some("Always reply in Chinese.".into()), ..stub(SubagentDuty::Reviewer) };
    let custom = compose_brief("check diff", &chinese_reviewer, RelayMode::Consult, None, None, &lib);
    assert!(custom.contains("Always reply in Chinese.") && custom.contains("asked you for an independent review"), "{custom}");
    // A reviewer carrying the legacy REVIEWER_BRIEF preset uses the neutral frame so review rules are not duplicated
    let legacy_reviewer = SubagentPersona { brief: Some(REVIEWER_BRIEF.into()), ..stub(SubagentDuty::Reviewer) };
    let legacy = compose_brief("check diff", &legacy_reviewer, RelayMode::Consult, None, None, &lib);
    assert!(legacy.contains(REVIEWER_BRIEF) && !legacy.contains("asked you for an independent review"), "{legacy}");
  }

  #[test]
  fn user_request_separates_raw_user_intent_from_caller_handoff() {
    let lib = Library::builtin();
    let ctx = UserRequestContext {
      session_link: "acpira://session/s-1".into(),
      turn: 3,
      caller: "Antigravity (gemini-4-neon)".into(),
      text: "Make the cave look like the concept art.".into(),
      attachments: vec!["concept.png".into()],
    };
    let out = compose_brief("Build the eastern bridge at Y=63.", &stub(SubagentDuty::Peer), RelayMode::Work, None, Some(&ctx), &lib);
    assert!(
      out.contains(
        "<user-request session=\"acpira://session/s-1\" turn=\"3\">\nMake the cave look like the concept art.\n[Attachments on this turn (names only, not inlined): concept.png]\n</user-request>"
      ),
      "{out}"
    );
    assert!(out.contains("<caller-handoff from=\"Antigravity (gemini-4-neon)\">\nBuild the eastern bridge at Y=63.\n</caller-handoff>"), "{out}");
    assert!(out.contains("authoritative for the user's actual intent"), "{out}");
  }

  #[test]
  fn latest_user_request_skips_auto_turns_records_turn_number_and_preserves_head_and_tail() {
    let long = format!("START_GOAL {} END_CONSTRAINT_DO_NOT_DEPLOY", "x".repeat(USER_REQUEST_MAX_CHARS + 200));
    let turns = vec![
      Turn::User(UserTurn { text: "first turn".into(), ..Default::default() }),
      Turn::Agent(Default::default()),
      Turn::User(UserTurn {
        text: long,
        attachments: Some(vec![Attachment::Image { blob: None, mime_type: "image/png".into(), name: None }]),
        ..Default::default()
      }),
      Turn::User(UserTurn { text: "(Acpira) auto wake".into(), auto: Some(true), ..Default::default() }),
    ];
    let ctx = latest_user_request(&turns, "sess-9", "Antigravity".into()).expect("latest non-auto user turn");
    assert_eq!(ctx.session_link, "acpira://session/sess-9");
    assert_eq!(ctx.turn, 2);
    assert_eq!(ctx.attachments, vec!["image"]);
    assert!(ctx.text.starts_with("START_GOAL"), "{}", ctx.text);
    assert!(ctx.text.ends_with("END_CONSTRAINT_DO_NOT_DEPLOY"), "{}", ctx.text);
    assert!(ctx.text.contains("from=2 to=2"), "{}", ctx.text);
  }

  #[test]
  fn latest_user_request_includes_mid_turn_steers_in_chronological_order() {
    let turns = vec![
      Turn::User(UserTurn { text: "Refactor the auth layer.".into(), ..Default::default() }),
      Turn::Agent(acpira_shared::transcript::AgentTurn {
        blocks: vec![acpira_shared::transcript::AgentBlock::Steer(acpira_shared::transcript::SteerBlock {
          id: "s1".into(),
          text: "Do not touch database migrations.".into(),
          attachments: Some(vec![Attachment::Image { blob: None, mime_type: "image/png".into(), name: Some("schema.png".into()) }]),
        })],
        ..Default::default()
      }),
    ];
    let ctx = latest_user_request(&turns, "sess-steer", "Antigravity".into()).expect("user request with steer");
    assert_eq!(ctx.turn, 1);
    assert_eq!(ctx.text, "Refactor the auth layer.\n\nDo not touch database migrations.");
    assert_eq!(ctx.attachments, vec!["schema.png"]);
  }

  #[test]
  fn brief_extras_inject_relay_context_and_promote_peer_to_review_frame() {
    let lib = Library::builtin();
    let extra = vec!["<relay-guidance>\nVerify caller constants.\n</relay-guidance>".into()];
    let out = compose_brief_with(
      "Review the auth diff",
      &stub(SubagentDuty::Peer),
      RelayMode::Work,
      None,
      None,
      &BriefExtras { extra_context: &extra, review_frame: true },
      &lib,
    );
    assert!(out.contains("Verify caller constants."), "{out}");
    assert!(out.contains("asked you for an independent review") && out.contains("severity (high / medium / low)"), "{out}");
  }

  #[test]
  fn non_normal_stop_reasons_yield_actionable_caller_notes() {
    assert_eq!(stop_note("end_turn"), None);
    assert_eq!(stop_note("cancelled"), None);
    assert!(stop_note("max_tokens").unwrap().contains("output token limit"));
    assert!(stop_note("max_turn_requests").unwrap().contains("step limit"));
    assert!(stop_note("refusal").unwrap().contains("refusal"));
  }
}
