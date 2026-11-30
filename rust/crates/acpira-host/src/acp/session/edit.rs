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
use crate::acp::session::attachments::{PromptCaps, prepare_prompt, restore_drafts};
use crate::acp::transcript::normalize::{apply_config_options, apply_goal, config_option_set_value};
use crate::acp::session::access::{self, AccessState};
use crate::acp::session::{AcpSession, Core};
use crate::acp::session::prompt::{Origin, Staged};
use crate::i18n::{t, tp};
use crate::json::{len16, slice16};
use crate::limits::EDIT_CONTEXT_MAX_BYTES;
use acpira_shared::session_links::session_link;

use crate::store::record::ForkedFrom;
use crate::store::session_digest::{OUTLINE_BYTES, handoff_outline, round_numbers};
use crate::store::transcript_store::TranscriptStore;

const EDIT_ORIGINAL_QUOTE_MAX: usize = 2_000;
/// How long an edit waits for the turn it stopped to settle before giving up
const EDIT_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
const EDIT_STOP_POLL: std::time::Duration = std::time::Duration::from_millis(50);

const HISTORY_TOOL_OUTPUT_MAX: usize = 2_000;
const HISTORY_PLAN_MAX: usize = 8_000;
/// Tighter plan-document cap when history slims down to fit the prompt budget
const HISTORY_SLIM_PLAN_MAX: usize = 1_500;
/// Recent rounds that keep full tool outputs and attachment payloads during the first slimming pass
const HISTORY_RECENT_FULL_ROUNDS: u32 = 2;
/// Cap for the quoted earlier user message in an attachment label, so long prompts are not repeated verbatim
const HISTORY_ATTACHMENT_LABEL_MAX: usize = 200;
/// Non-image byte cap for earlier text attachments carried in a handoff (images count as 0 text bytes)
const HISTORY_ATTACHMENTS_MAX_BYTES: usize = 24 * 1024;
/// Minimum / maximum UTF-16 length per turn text when trimming a single oversized reply in a fork
const HISTORY_TRIM_TEXT_MIN: usize = 512;
const HISTORY_TRIM_TEXT_MAX: usize = 16 * 1024;
/// Ceiling for the outline-only fork fallback when the current prompt itself consumes almost all of `EDIT_CONTEXT_MAX_BYTES`
const HISTORY_OUTLINE_FALLBACK_CEIL: usize = 160 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnDetail {
  /// Full compacted turn: tool outputs clipped to `HISTORY_TOOL_OUTPUT_MAX`, plan docs to `HISTORY_PLAN_MAX`
  Full,
  /// Drop verbose text/list tool outputs (keeping verb, kind, target, status, diff stats, image refs); keep all prose
  SlimTools,
  /// Same as `SlimTools`, plus clip long user / agent text bodies to fit a single oversized turn in a fork
  ClippedText(usize),
}

fn clip(text: &str, max: usize) -> String {
  let len = len16(text);
  if len > max { format!("{}… [{} chars truncated]", slice16(text, max), len - max) } else { text.to_owned() }
}

fn tool_content_brief(c: &ToolContent, fallback_path: Option<&str>, detail: TurnDetail) -> Option<String> {
  match c {
    ToolContent::Text { text } => (detail == TurnDetail::Full).then(|| clip(text, HISTORY_TOOL_OUTPUT_MAX)),
    ToolContent::List { items } => (detail == TurnDetail::Full).then(|| clip(&items.join("\n"), HISTORY_TOOL_OUTPUT_MAX)),
    ToolContent::Image(i) => {
      Some(format!("image {}{}", i.mime_type, i.uri.as_ref().map(|u| format!(" {u}")).unwrap_or_default()).trim().to_owned())
    }
    ToolContent::Diff { lines, source } => {
      let add = lines.iter().filter(|l| l.kind == DiffKind::Add).count();
      let del = lines.iter().filter(|l| l.kind == DiffKind::Del).count();
      let path = source.as_ref().map(|s| s.path.as_str()).or(fallback_path).unwrap_or("");
      Some(format!("diff {path} +{add} -{del}").trim().to_owned())
    }
  }
}

fn enum_str<T: serde::Serialize>(v: &T) -> String {
  serde_json::to_value(v).ok().and_then(|x| x.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Lean view of an agent block for the model: UI-only state dropped, long bodies clipped per `detail`
fn compact_block(b: &AgentBlock, detail: TurnDetail) -> Option<Value> {
  Some(match b {
    AgentBlock::Text(x) => {
      let text = match detail {
        TurnDetail::ClippedText(max) => clip(&x.markdown, max),
        _ => x.markdown.clone(),
      };
      json!({ "text": text })
    }
    AgentBlock::ToolCall(x) => {
      let items: Vec<&ToolContent> = match (&x.contents, &x.content) {
        (Some(list), _) => list.iter().collect(),
        (None, Some(c)) => vec![c],
        _ => vec![],
      };
      let output: Vec<String> = items.iter().filter_map(|c| tool_content_brief(c, x.target.as_deref(), detail)).collect();
      let mut v = json!({ "tool": x.verb, "kind": enum_str(&x.kind) });
      if let Some(t) = x.target.as_ref().filter(|t| !t.is_empty()) {
        v["target"] = Value::from(t.clone());
      }
      v["status"] = Value::from(enum_str(&x.status));
      if !output.is_empty() {
        v["output"] = json!(output);
      }
      v
    }
    AgentBlock::Plan(p) => {
      json!({ "plan": p.entries.iter().map(|e| format!("[{}] {}", enum_str(&e.status), e.title)).collect::<Vec<_>>() })
    }
    AgentBlock::PlanDocument(p) => {
      let cap = if detail == TurnDetail::Full { HISTORY_PLAN_MAX } else { HISTORY_SLIM_PLAN_MAX };
      let mut v = json!({ "planDocument": p.title, "status": enum_str(&p.status) });
      if let Some(path) = &p.path {
        v["path"] = Value::from(path.clone());
      }
      v["markdown"] = Value::from(clip(&p.markdown, cap));
      v
    }
    AgentBlock::Question(q) => {
      let mut v = json!({ "questions": q.questions.iter().map(|x| x.text.clone()).collect::<Vec<_>>() });
      if let Some(o) = q.outcome {
        v["outcome"] = Value::from(enum_str(&o));
      }
      if let Some(a) = &q.answers {
        v["answers"] = Value::Object(a.clone());
      }
      v
    }
    // The user's message steered into this reply, where it arrived
    AgentBlock::Steer(s) => {
      let text = match detail {
        TurnDetail::ClippedText(max) => clip(&s.text, max),
        _ => s.text.clone(),
      };
      let mut v = json!({ "user": text });
      if let Some(a) = s.attachments.as_ref().filter(|a| !a.is_empty()) {
        v["attachments"] = attachment_labels(a);
      }
      v
    }
    AgentBlock::Image(i) => {
      let mut v = json!({ "image": i.mime_type });
      if let Some(u) = &i.uri {
        v["uri"] = Value::from(u.clone());
      }
      v
    }
    _ => return None,
  })
}

/// How the compacted history names a message's attachments; their content rides alongside as separate blocks
fn attachment_labels(a: &[Attachment]) -> Value {
  json!(
    a.iter()
      .map(|x| match x {
        Attachment::Quote { text, .. } => format!("> {}", text.lines().next().unwrap_or_default()),
        other => other.label().unwrap_or_else(|| "image".into()),
      })
      .collect::<Vec<_>>()
  )
}

/// Every user message in a turn that carried attachments: the prompt itself, or the prompts steered into a reply
fn attached_messages(turn: &Turn) -> Vec<(&str, &[Attachment])> {
  match turn {
    Turn::User(u) => u.attachments.as_deref().filter(|a| !a.is_empty()).map(|a| (u.text.as_str(), a)).into_iter().collect(),
    Turn::Agent(a) => a
      .blocks
      .iter()
      .filter_map(|b| match b {
        AgentBlock::Steer(s) => s.attachments.as_deref().filter(|a| !a.is_empty()).map(|a| (s.text.as_str(), a)),
        _ => None,
      })
      .collect(),
  }
}

fn compact_turn(turn: &Turn, detail: TurnDetail) -> Value {
  match turn {
    Turn::User(u) => {
      let text = match detail {
        TurnDetail::ClippedText(max) => clip(&u.text, max),
        _ => u.text.clone(),
      };
      let mut v = json!({ "role": "user", "text": text });
      // Kept among automatic messages because it carries the results summoned agents delivered; marked so the reader
      // does not take it for the user's own words
      if is_delivery(u) {
        v["from"] = Value::from("acpira: summoned agents' replies");
      }
      if let Some(a) = u.attachments.as_ref().filter(|a| !a.is_empty()) {
        v["attachments"] = attachment_labels(a);
      }
      v
    }
    Turn::Agent(a) => {
      let mut v = json!({ "role": "agent", "blocks": a.blocks.iter().filter_map(|b| compact_block(b, detail)).collect::<Vec<_>>() });
      if let Some(stop) = a.stop.filter(|s| *s != TurnStop::EndTurn) {
        v["stop"] = Value::from(enum_str(&stop));
      }
      if let Some(e) = &a.error {
        v["error"] = Value::from(e.message.clone());
      }
      v
    }
  }
}

/// Round number of the latest completed compaction in `all`, if any.
/// Earlier turns' verbose tool outputs were already dropped by the native peer during compaction.
fn last_compaction_round(all: &[Turn], numbers: &[u32]) -> Option<u32> {
  all.iter().zip(numbers.iter().copied()).rev().find_map(|(turn, round)| {
    let Turn::Agent(a) = turn else { return None };
    a.blocks
      .iter()
      .any(|b| matches!(b, AgentBlock::Compaction(c) if c.status == CompactionStatus::Completed))
      .then_some(round)
  })
}

/// Serialized JSON array byte size of `items` (`[item0,item1,...]`)
fn json_array_bytes(items: &[String]) -> usize {
  if items.is_empty() { 2 } else { 2 + items.iter().map(String::len).sum::<usize>() + items.len() - 1 }
}

/// Index of the first item to keep so the history fits, aligned to the start of a turn as `read_session` numbers them
fn fit_start(items: &[String], rounds: &[u32], budget: i64, trim: bool) -> Option<usize> {
  if items.is_empty() {
    return Some(0);
  }
  let mut total: i64 = json_array_bytes(items) as i64;
  if total <= budget {
    return Some(0);
  }
  if !trim {
    return None;
  }
  for (start, item) in items.iter().enumerate() {
    total -= item.len() as i64 + 1;
    let next = start + 1;
    if total <= budget && rounds.get(next).is_some_and(|n| *n != rounds[start]) {
      return Some(next);
    }
  }
  None
}

pub struct HistoryContext {
  pub blocks: Vec<Value>,
  /// Turns left out, numbered as `read_session` counts them (the kept history starts at turn `omitted + 1`)
  pub omitted: u32,
  /// The history points the agent at read_session, so the turns left out stay within its reach
  pub recoverable: bool,
}

/// How a history goes out: the lead it opens with, the fork it may have come from (another agent's turns get their
/// own note), the session's folder for the outline's paths, whether an oversized history is trimmed (a fork's
/// first prompt) or refused (an edit, which then continues natively), and the non-image bytes already spoken for
/// by the current prompt
pub struct Handoff<'a> {
  pub lead: &'a str,
  pub fork: Option<&'a ForkedFrom>,
  pub cwd: &'a str,
  pub trim: bool,
  /// The agent can call Acpira's read_session on this session: the history says how to read what it clips or leaves out
  pub readable: bool,
  /// Non-image wire text bytes already used by the current prompt so history + current message share one budget
  pub reserved_bytes: usize,
}

/// How an agent that can read its own session gets back what the handoff clipped or left out
fn read_pointer(session_id: &str) -> String {
  let link = session_link(session_id);
  format!(
    "This conversation is the Acpira session {link}. read_session {{session: \"{link}\", from, to, detail: \"full\"}} returns any of its turns in full, tool output included; search_sessions {{session: \"{link}\", query}} finds text in it."
  )
}

/// The lead with the notes a fork's history needs. Turns another agent ran come with that agent's tool names and an
/// older view of the files. A history that ends on the failed reply it was forked from says how far that reply got: no
/// answer at all leaves the last message to take over, a partial one left work to check first. Any other history keeps
/// the lead as it is
fn handoff_lead(lead: &str, fork: Option<&ForkedFrom>, all: &[Turn], rounds: &[u32]) -> String {
  let Some(fork) = fork else { return lead.to_owned() };
  let mut out = lead.to_owned();
  if let Some(agent) = fork.agent.as_deref()
    && let Some(copied) = usize::try_from(fork.turn_index).ok().and_then(|i| rounds.get(i.min(rounds.len().saturating_sub(1))))
  {
    let who = format!("{agent}{}", fork.model.as_deref().map(|m| format!(", model {m}")).unwrap_or_default());
    let span = if rounds.last() == Some(copied) { "All of it".to_owned() } else { format!("Turns 1-{copied} of it") };
    out.push_str(&format!(
      " {span} ran on another agent ({who}), not on you: the tool names in it are that agent's and may not exist here, so use your own tools. Files may have changed since; re-read a file before editing it."
    ));
  }
  let tail = usize::try_from(fork.turn_index).ok().filter(|i| i + 1 == all.len()).and_then(|i| all[i].as_agent());
  // A refusal (a provider's safety filter) stopped the reply short just like a failure
  if let Some(a) = tail.filter(|a| matches!(a.stop, Some(TurnStop::Error | TurnStop::Refusal)) || a.error.is_some()) {
    let answered = a.blocks.iter().any(|b| match b {
      AgentBlock::Text(x) => !x.markdown.trim().is_empty(),
      AgentBlock::Notice(_) | AgentBlock::Goal(_) => false,
      _ => true,
    });
    out.push_str(if answered {
      " Its last reply failed partway through: check the actions it lists, and the workspace, before carrying that request on."
    } else {
      " Its last message got no reply, the agent failed before answering: that request is still open."
    });
  }
  out
}

/// Chosen representation of the history text block before attachments are staged
struct SelectedHistory {
  items: Option<(usize, Vec<String>)>,
  outline: Option<String>,
  omitted: u32,
  slim_note: Option<&'static str>,
  /// Earliest round whose historical attachments may be re-sent as full payloads (older rounds keep labels only)
  entity_from_round: u32,
}

/// Filtered transcript slice paired with `read_session`-aligned round numbers and compaction boundary
struct HistorySource<'a> {
  all: &'a [Turn],
  source: &'a [&'a Turn],
  rounds: &'a [u32],
  compacted_round: Option<u32>,
}

/// Byte accounting shared by `select_history` across its slimming and trimming tiers
struct HistoryBudget {
  history_budget: i64,
  reserved_bytes: usize,
  header_overhead: usize,
}

/// Session resources needed to re-stage historical attachments onto the wire
struct AttachmentStage<'a> {
  session_id: &'a str,
  blobs: &'a TranscriptStore,
  files: &'a crate::acp::session::attachments::FileReader,
  caps: PromptCaps,
}

/// Pick the highest-fidelity history representation that fits within `budget.history_budget` bytes of decoded history text:
/// 1. Full turns (all tool outputs kept)
/// 2. Slim older rounds (before the latest compaction or older than the most recent 2 rounds)
/// 3. Slim all rounds (keep every user / agent message and diff stat, drop verbose tool outputs)
/// 4. When `trim`: drop earliest rounds behind `handoff_outline`
/// 5. When `trim` and a single turn still overflows: clip long turn text bodies behind `handoff_outline`
/// 6. When `trim` and the current prompt leaves no room for JSON turns: outline-only fallback within `HISTORY_OUTLINE_FALLBACK_CEIL`
fn select_history(src: &HistorySource<'_>, cwd: &str, trim: bool, budget: HistoryBudget) -> Option<SelectedHistory> {
  let last_round = src.rounds.last().copied().unwrap_or(0);
  let full_from_round = last_round
    .saturating_sub(HISTORY_RECENT_FULL_ROUNDS.saturating_sub(1))
    .max(src.compacted_round.map_or(1, |r| r.saturating_add(1)));

  let full_items: Vec<String> = src.source.iter().map(|t| compact_turn(t, TurnDetail::Full).to_string()).collect();
  if fit_start(&full_items, src.rounds, budget.history_budget, false).is_some() {
    return Some(SelectedHistory {
      items: Some((0, full_items)),
      outline: None,
      omitted: 0,
      slim_note: None,
      entity_from_round: 1,
    });
  }

  let has_older = src.rounds.iter().any(|&r| r < full_from_round);
  if has_older {
    let note = "\nEarlier tool outputs were omitted to fit the size limit.";
    let items: Vec<String> = src
      .source
      .iter()
      .zip(src.rounds.iter().copied())
      .map(|(t, r)| compact_turn(t, if r < full_from_round { TurnDetail::SlimTools } else { TurnDetail::Full }).to_string())
      .collect();
    if fit_start(&items, src.rounds, budget.history_budget - note.len() as i64, false).is_some() {
      return Some(SelectedHistory {
        items: Some((0, items)),
        outline: None,
        omitted: 0,
        slim_note: Some(note),
        entity_from_round: full_from_round,
      });
    }
  }

  let slim_note = "\nTool outputs were omitted to fit the size limit.";
  let slim_items: Vec<String> = src.source.iter().map(|t| compact_turn(t, TurnDetail::SlimTools).to_string()).collect();
  if fit_start(&slim_items, src.rounds, budget.history_budget - slim_note.len() as i64, false).is_some() {
    return Some(SelectedHistory {
      items: Some((0, slim_items)),
      outline: None,
      omitted: 0,
      slim_note: Some(slim_note),
      entity_from_round: full_from_round,
    });
  }

  if !trim {
    return None;
  }

  let trim_room = budget.history_budget - slim_note.len() as i64 - OUTLINE_BYTES as i64 - 40;
  if let Some(start) = fit_start(&slim_items, src.rounds, trim_room, true) {
    let omitted = if start > 0 { src.rounds[start] - 1 } else { 0 };
    let outline = (omitted > 0).then(|| handoff_outline(src.all, cwd, omitted, None));
    return Some(SelectedHistory {
      items: Some((start, slim_items)),
      outline,
      omitted,
      slim_note: Some(slim_note),
      entity_from_round: full_from_round,
    });
  }

  // A single turn (e.g. a 200 KB reply) exceeded `trim_room`: clip long text bodies so the latest turn still lands
  if trim_room >= 2_048 {
    let text_cap = ((trim_room as usize) / 3).clamp(HISTORY_TRIM_TEXT_MIN, HISTORY_TRIM_TEXT_MAX);
    let clipped_items: Vec<String> = src.source.iter().map(|t| compact_turn(t, TurnDetail::ClippedText(text_cap)).to_string()).collect();
    if let Some(start) = fit_start(&clipped_items, src.rounds, trim_room, true) {
      let omitted = if start > 0 { src.rounds[start] - 1 } else { 0 };
      let outline = (omitted > 0).then(|| handoff_outline(src.all, cwd, omitted, None));
      return Some(SelectedHistory {
        items: Some((start, clipped_items)),
        outline,
        omitted,
        slim_note: Some(slim_note),
        entity_from_round: full_from_round,
      });
    }
  }

  // Current prompt took almost all of `EDIT_CONTEXT_MAX_BYTES`: still hand over a bounded outline if well under the ceiling
  if last_round > 0
    && budget.reserved_bytes.saturating_add(budget.header_overhead).saturating_add(OUTLINE_BYTES) <= HISTORY_OUTLINE_FALLBACK_CEIL
  {
    return Some(SelectedHistory {
      items: None,
      outline: Some(handoff_outline(src.all, cwd, last_round, None)),
      omitted: last_round,
      slim_note: None,
      entity_from_round: last_round.saturating_add(1),
    });
  }

  None
}

/// Stage earlier messages' attachments within `att_budget` non-image text bytes, favouring newer messages when tight.
/// Placed ahead of the history JSON so even an unknown CLI truncating the tail never strands an unlabelled image.
async fn build_earlier_attachments(
  stage: &AttachmentStage<'_>,
  source: &[&Turn],
  rounds: &[u32],
  entity_from_round: u32,
  att_budget: usize,
) -> Vec<Value> {
  let entries: Vec<(u32, &str, &[Attachment])> = source
    .iter()
    .zip(rounds.iter().copied())
    .flat_map(|(t, r)| attached_messages(t).into_iter().map(move |(text, att)| (r, text, att)))
    .collect();
  if entries.is_empty() || att_budget == 0 {
    return vec![];
  }
  let mut remaining = att_budget;
  let mut groups: Vec<Vec<Value>> = Vec::with_capacity(entries.len());
  // Walk newest-first so recent attachments win the budget, then reverse to preserve chronological order
  for (round, text, att) in entries.into_iter().rev() {
    let snippet = clip(text, HISTORY_ATTACHMENT_LABEL_MAX);
    let label = json!({ "type": "text", "text": format!("Attachments from earlier user message: {snippet}") });
    let names: Vec<String> = attachment_labels(att).as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    let fallback = json!({ "type": "text", "text": format!("Attachments from earlier user message: {snippet} (not included: {})", names.join(", ")) });
    let mut chosen = None;
    if round >= entity_from_round {
      let drafts = restore_drafts(stage.session_id, att, stage.blobs).await.ok().filter(|d| d.len() == att.len());
      let old = match drafts {
        Some(d) => Some(prepare_prompt(stage.session_id, "", &d, stage.blobs, stage.files, Some(stage.caps)).await).filter(|p| p.problems.is_empty()),
        None => None,
      };
      if let Some(old) = old {
        let mut group = Vec::with_capacity(1 + old.blocks.len());
        group.push(label);
        group.extend(old.blocks);
        let cost = prompt_text_bytes(&group);
        if cost <= remaining {
          remaining -= cost;
          chosen = Some(group);
        }
      }
    }
    if chosen.is_none() {
      let cost = block_text_bytes(&fallback);
      if cost <= remaining {
        remaining -= cost;
        chosen = Some(vec![fallback]);
      }
    }
    if let Some(group) = chosen {
      groups.push(group);
    }
  }
  groups.reverse();
  groups.into_iter().flatten().collect()
}

/// The retained transcript as prompt context, sized against `EDIT_CONTEXT_MAX_BYTES - spec.reserved_bytes`.
/// Verbose tool outputs are slimmed first before any turns are dropped; on `trim` (fork / rebind), earliest turns fold
/// behind `handoff_outline`. Earlier attachments come ahead of the history JSON so their ownership labels stay out of
/// tail-truncation danger, and stale / oversized attachments degrade to labels instead of voiding the history.
pub async fn history_context(
  session_id: &str,
  all: &[Turn],
  proc: &AgentProcess,
  blobs: &TranscriptStore,
  files: &crate::acp::session::attachments::FileReader,
  caps: PromptCaps,
  spec: Handoff<'_>,
) -> Result<Option<HistoryContext>> {
  let numbers = round_numbers(all);
  let (source, rounds): (Vec<&Turn>, Vec<u32>) =
    all.iter().zip(numbers.iter().copied()).filter(|(t, _)| !matches!(t, Turn::User(u) if u.auto == Some(true) && !is_delivery(u))).unzip();
  if source.is_empty() {
    return Ok(Some(HistoryContext { blocks: vec![], omitted: 0, recoverable: spec.readable }));
  }
  let lead = handoff_lead(spec.lead, spec.fork, all, &numbers);
  let omit_note = |n: u32| format!("\n{n} earlier turns were omitted to fit the size limit.");
  let last = rounds.last().copied().unwrap_or(0);
  let pointer = if spec.readable { read_pointer(session_id) } else { String::new() };
  let uri = format!("acpira://history/{session_id}");
  let header_overhead = lead.len() + omit_note(last).len() + if spec.readable { pointer.len() + 1 } else { 0 } + uri.len() + 20;
  let total_cap = EDIT_CONTEXT_MAX_BYTES as i64 - spec.reserved_bytes as i64;
  // Reserve room for recent earlier attachments when the history carries any, so large turns slim down instead of
  // starving a small attachment label or text payload
  let has_attachments = source.iter().any(|t| !attached_messages(t).is_empty());
  let att_reserve = if has_attachments && total_cap > 8 * 1024 { (total_cap / 8).min(HISTORY_ATTACHMENTS_MAX_BYTES as i64) } else { 0 };
  let src = HistorySource { all, source: &source, rounds: &rounds, compacted_round: last_compaction_round(all, &numbers) };
  let budget = HistoryBudget {
    history_budget: total_cap - header_overhead as i64 - att_reserve,
    reserved_bytes: spec.reserved_bytes,
    header_overhead,
  };
  let Some(selected) = select_history(&src, spec.cwd, spec.trim, budget) else {
    return Ok(None);
  };

  let mut history = lead;
  if selected.omitted > 0 {
    history.push_str(&omit_note(selected.omitted));
  }
  if let Some(note) = selected.slim_note {
    history.push_str(note);
  }
  if spec.readable {
    history.push('\n');
    history.push_str(&pointer);
  }
  if let Some(o) = &selected.outline {
    history.push_str("\n\n");
    history.push_str(o.trim_end());
    if selected.items.is_some() {
      history.push_str("\n\nThe most recent turns follow as JSON.");
    }
  }
  if let Some((start, ref items)) = selected.items {
    history.push_str(&format!("\n[{}]", items[start..].join(",")));
  }
  let history_block = context_block(proc, &uri, history);
  let history_bytes = block_text_bytes(&history_block);
  let att_budget = if total_cap > history_bytes as i64 {
    ((total_cap - history_bytes as i64) as usize).min(HISTORY_ATTACHMENTS_MAX_BYTES)
  } else {
    0
  };
  let stage = AttachmentStage { session_id, blobs, files, caps };
  let mut context = match selected.items {
    Some((start, _)) => build_earlier_attachments(&stage, &source[start..], &rounds[start..], selected.entity_from_round, att_budget).await,
    None => vec![],
  };
  context.push(history_block);
  Ok(Some(HistoryContext { blocks: context, omitted: selected.omitted, recoverable: spec.readable }))
}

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
      let asked = settings.mode_id.clone().or_else(|| controls.mode_id.clone()).unwrap_or_else(|| access::REST.to_owned());
      level_mode = Some(if has_approval && access::is_level_mode(levels, &asked) {
        access::REST.to_owned()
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
      let ctl = match controls.options.iter().find(|c| &c.id == config_id).cloned() {
        Some(ctl) if ctl.options.iter().any(|o| &o.id == value) => ctl,
        ctl => {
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
      if c.phase.editing || c.phase.edit_waiting || c.status != SessionStatus::Ready {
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
        let (fork, cwd) = {
          let c = self.core.lock();
          (c.lineage.forked_from.clone(), self.cwd.clone())
        };
        let readable = self.reads_itself();
        let lead = self.prompts().text("edit/history", acpira_agent::prompt::BASE);
        let spec = Handoff {
          lead: &lead,
          fork: fork.as_ref(),
          cwd: &cwd,
          trim: false,
          readable,
          reserved_bytes: prompt_text_bytes(&prepared.blocks),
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
        let notes = {
          let mut c = self.core.lock();
          c.state.controls = controls;
          if rewind_to.is_some() {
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
          c.phase.running = false;
          c.phase.staging = false;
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
        let edited = (continuing && !pending) || (pending && !retry) || (rewind_to.is_some() && !retry);
        crate::util::run_prefix(me.prompt(text, drafts, false, Some(Staged { prepared, edited, id: None, from_edit: true }), None));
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
      let fresh_id = fresh.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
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
        self.close_replaced(&proc, &fresh_id).await;
        return Err(e);
      }
      let notes = {
        let mut c = self.core.lock();
        c.acp_session_id = Some(fresh_id.clone());
        c.unprompted = true;
        c.state.controls = controls;
        c.state.turns.truncate(idx);
        c.lineage.truncated(idx);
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
        c.compaction.at = None;
        c.access = access;
        c.perms.auto_approve = (self.synthetic_modes().is_some() && edit.settings.mode_id.as_deref() == Some("yolo")) || self.access_host_full(&c);
        c.phase.editing = false;
        c.phase.running = false;
        c.phase.staging = false;
        std::mem::take(&mut c.phase.edit_notifications)
      };
      // Only the new session's command inventory replays, never old content or usage
      self.replay_edit_notifications(notes, Some(fresh_id.as_str()), false);
      accepted = true;
      let me = self.clone();
      let text = edit.text.clone();
      crate::util::run_prefix(me.prompt(text, drafts, false, Some(Staged { prepared, edited: true, id: None, from_edit: true }), None));
      Ok(())
    }
    .await;
    if !accepted {
      let (notes, sid) = {
        let mut c = self.core.lock();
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
    self.core.lock().phase.edit_notifications.clear();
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

  fn turns_of(v: Value) -> Vec<Turn> {
    serde_json::from_value(v).expect("valid turns fixture")
  }

  fn tool_round(idx: usize, output_len: usize) -> Vec<Value> {
    vec![
      json!({ "role": "user", "text": format!("ask-{idx}") }),
      json!({ "role": "agent", "stop": "end_turn", "blocks": [
        { "type": "tool_call", "id": format!("t{idx}"), "kind": "edit", "verb": "Edit", "target": format!("src/f{idx}.rs"), "status": "completed",
          "contents": [
            { "type": "text", "text": "x".repeat(output_len) },
            { "type": "diff", "lines": [{ "kind": "add", "text": "ok" }] },
          ] },
        { "type": "text", "markdown": format!("reply-{idx}") },
      ] }),
    ]
  }

  #[test]
  fn slims_older_and_pre_compaction_tool_outputs_before_dropping_any_turns() {
    let mut raw = vec![];
    for i in 0..8 {
      raw.extend(tool_round(i, 1_900));
    }
    // Completed compaction after round 8, followed by round 9 with verbose tool output
    raw.push(json!({ "role": "user", "text": "/compact", "auto": true, "autoReason": "compact" }));
    raw.push(json!({ "role": "agent", "stop": "end_turn", "blocks": [{ "type": "compaction", "id": "c1", "status": "completed" }] }));
    raw.extend(tool_round(8, 1_900));
    let all = turns_of(Value::Array(raw));
    let numbers = round_numbers(&all);
    assert_eq!(last_compaction_round(&all, &numbers), Some(8));
    let (source, rounds): (Vec<&Turn>, Vec<u32>) =
      all.iter().zip(numbers.iter().copied()).filter(|(t, _)| !matches!(t, Turn::User(u) if u.auto == Some(true) && !is_delivery(u))).unzip();

    // Budget big enough for slimmed older rounds + full round 9, too tight for all 9 rounds with full tool outputs
    let src = HistorySource { all: &all, source: &source, rounds: &rounds, compacted_round: Some(8) };
    let selected = select_history(&src, "/repo", false, HistoryBudget { history_budget: 8_000, reserved_bytes: 0, header_overhead: 512 })
      .expect("slimmed history fits");
    assert_eq!(selected.omitted, 0);
    assert!(selected.slim_note.is_some());
    assert_eq!(selected.entity_from_round, 9);
    let (start, items) = selected.items.expect("kept JSON turns");
    assert_eq!(start, 0);
    let joined = items.join(",");
    // All 9 user prompts, replies and diff stats stay intact
    for i in 0..9 {
      assert!(joined.contains(&format!("ask-{i}")) && joined.contains(&format!("reply-{i}")), "missing round {i}");
      assert!(joined.contains(&format!("diff src/f{i}.rs +1 -0")), "missing diff stat for round {i}");
    }
    // Pre-compaction verbose tool text dropped, post-compaction round 9 tool text kept
    assert!(!items[1].contains(&"x".repeat(100)), "older tool output should be slimmed");
    assert!(items.last().unwrap().contains(&"x".repeat(100)), "recent post-compaction tool output should stay full");
  }

  #[test]
  fn edit_returns_none_when_even_slimmed_prose_exceeds_budget() {
    let all = turns_of(json!([
      { "role": "user", "text": "q1" },
      { "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "a".repeat(120_000) }] },
    ]));
    let numbers = round_numbers(&all);
    let source: Vec<&Turn> = all.iter().collect();
    let src = HistorySource { all: &all, source: &source, rounds: &numbers, compacted_round: None };
    assert!(select_history(&src, "/repo", false, HistoryBudget { history_budget: 64_000, reserved_bytes: 0, header_overhead: 512 }).is_none());
  }

  #[test]
  fn fork_clips_single_oversized_reply_instead_of_dropping_history() {
    let all = turns_of(json!([
      { "role": "user", "text": "first" },
      { "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "done first" }] },
      { "role": "user", "text": "second" },
      { "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "w".repeat(200_000) }] },
    ]));
    let numbers = round_numbers(&all);
    let source: Vec<&Turn> = all.iter().collect();
    let src = HistorySource { all: &all, source: &source, rounds: &numbers, compacted_round: None };
    let selected = select_history(&src, "/repo", true, HistoryBudget { history_budget: 80_000, reserved_bytes: 0, header_overhead: 512 })
      .expect("clipped fork fits");
    let (start, items) = selected.items.expect("kept turns");
    let joined = items[start..].join(",");
    assert!(joined.contains("second") && joined.contains("chars truncated"), "{joined}");
    assert!(json_array_bytes(&items[start..]) <= 80_000);
  }

  #[test]
  fn fork_falls_back_to_outline_only_when_current_prompt_consumes_normal_budget() {
    let all = turns_of(json!([
      { "role": "user", "text": "earlier task" },
      { "role": "agent", "stop": "end_turn", "blocks": [{ "type": "text", "markdown": "earlier answer" }] },
    ]));
    let numbers = round_numbers(&all);
    let source: Vec<&Turn> = all.iter().collect();
    let src = HistorySource { all: &all, source: &source, rounds: &numbers, compacted_round: None };
    // Current prompt already consumed all 96 KB of the normal budget (negative remaining budget),
    // leaving no room for JSON turns but safely under the 160 KB outline ceiling
    let selected = select_history(&src, "/repo", true, HistoryBudget { history_budget: -512, reserved_bytes: 96 * 1024, header_overhead: 512 })
      .expect("outline fallback");
    assert!(selected.items.is_none());
    assert_eq!(selected.omitted, 1);
    assert!(selected.outline.as_deref().unwrap_or("").contains("earlier task"));
    // When the current prompt alone already approaches the ceiling, refuse rather than risk CLI truncation
    assert!(
      select_history(&src, "/repo", true, HistoryBudget { history_budget: -60_000, reserved_bytes: 155 * 1024, header_overhead: 512 }).is_none()
    );
  }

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
