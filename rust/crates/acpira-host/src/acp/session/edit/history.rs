//! The handed-over history a fresh peer session receives on an edit or a fork: earlier turns compacted to fit the
//! prompt budget (older tool outputs slimmed first, then rounds dropped, then an outline only), with earlier
//! attachments carried along where they still fit

use super::*;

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

pub(super) fn clip(text: &str, max: usize) -> String {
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
  /// Optional live-session lookup so lineage resolution reads in-memory ancestors before falling back to the store
  pub policy: Option<&'a dyn crate::acp::session::SessionPolicy>,
}

fn header_overhead(lead: &str, omit_note: &str, pointer: Option<&str>, uri: &str) -> usize {
  lead.len() + omit_note.len() + pointer.map_or(0, |p| p.len() + 1) + uri.len() + 20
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
  let lineage = match spec.fork {
    Some(fork) if spec.readable => super::lineage::resolve_store_lineage(session_id, fork, &numbers, blobs, spec.policy).await,
    _ => None,
  };
  let pointer = if spec.readable { super::lineage::read_pointer(session_id, lineage.as_ref()) } else { String::new() };
  let uri = format!("acpira://history/{session_id}");
  let header_overhead = header_overhead(&lead, &omit_note(last), spec.readable.then_some(pointer.as_str()), &uri);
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
  fn non_fork_read_pointer_and_overhead_are_unchanged() {
    let pointer = super::lineage::read_pointer("session-1", None);
    assert_eq!(
      pointer,
      "This conversation is the Acpira session acpira://session/session-1. read_session {session: \"acpira://session/session-1\", from, to, detail: \"full\"} returns any of its turns in full, tool output included; search_sessions {session: \"acpira://session/session-1\", query} finds text in it."
    );
    let lead = "Conversation before the edited message above follows as JSON.";
    let omit = "\n2 earlier turns were omitted to fit the size limit.";
    let uri = "acpira://history/session-1";
    let base_oh = header_overhead(lead, omit, Some(&pointer), uri);
    assert_eq!(base_oh, lead.len() + omit.len() + pointer.len() + 1 + uri.len() + 20);
    assert_eq!(header_overhead(lead, omit, None, uri), lead.len() + omit.len() + uri.len() + 20);
    let longer = format!("{pointer} Forked from root session acpira://session/root-1 (\"Main\", turn 1).");
    assert_eq!(header_overhead(lead, omit, Some(&longer), uri) - base_oh, longer.len() - pointer.len());
  }
}
