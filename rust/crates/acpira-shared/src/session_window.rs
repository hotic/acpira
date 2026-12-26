//! Windowed session views (mirror of packages/shared/sessionWindow.ts). A page that said `window` in `ready` gets a view
//! that starts at its tail: the last turns that fit a byte budget, the first of them cut inside its blocks when it alone
//! is larger. `SessionView.earlier` says what is left out, and the page asks for the part right ahead of what it holds
//! (`loadEarlier`, answered with one `sessionEarlier`). Nothing sent to such a page grows with the transcript, so a paired
//! phone opens a session of any size, over a link whose send queue is bounded.
//!
//! Patches stay as they are for the page: the engine moves their indices into the window (`window_patch`). Indices
//! elsewhere (`editTurn`, `forkSession`, `SubagentSummary.turnIndex`, search hits) keep counting from the session's first
//! turn; the page adds `earlier.turns` to its own.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::protocol::RawJson;
use crate::session_patch::{DiffOptions, PartsRef, Pieces, diff_with_options, raw, splice_items};

/// Encoded bytes of turns a windowed view opens with, and one `sessionEarlier` carries. A single block or an uncut turn
/// larger than this still goes whole: something must be shown
pub const VIEW_WINDOW_BYTES: usize = 512 << 10;

/// What a windowed view leaves out ahead of its first turn: `turns` whole turns, and the first `blocks` blocks of the
/// first turn it does hold (an agent turn)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Earlier {
  pub turns: usize,
  pub blocks: usize,
}

impl Earlier {
  pub fn is_whole(self) -> bool {
    self == Earlier::default()
  }
}

/// An agent turn taken apart: the turn with `blocks` emptied, and every block on its own
struct Split<'a> {
  head: Cow<'a, RawValue>,
  blocks: SplitBlocks<'a>,
}

enum SplitBlocks<'a> {
  Borrowed(Pieces<'a>),
  Owned(Vec<Box<RawValue>>),
}

impl SplitBlocks<'_> {
  fn pieces(&self) -> Pieces<'_> {
    match self {
      Self::Borrowed(p) => *p,
      Self::Owned(p) => Pieces::Owned(p),
    }
  }
}

fn split(parts: PartsRef<'_>, i: usize) -> Option<Split<'_>> {
  if i >= parts.len() {
    return None;
  }
  let spliceable = |head: &RawValue| head.get().matches("\"blocks\":[]").count() == 1;
  if i + 1 == parts.len()
    && let Some((head, blocks)) = parts.last
  {
    return spliceable(head).then_some(Split { head: Cow::Borrowed(head), blocks: SplitBlocks::Borrowed(blocks) });
  }
  // `Turn` is internally tagged with `role` first, so user turns skip JSON parsing.
  if !parts.turn(i).get().starts_with(r#"{"role":"agent""#) {
    return None;
  }
  let mut turn: Value = serde_json::from_str(parts.turn(i).get()).ok()?;
  if turn["role"] != "agent" {
    return None;
  }
  let blocks = turn.get_mut("blocks")?.as_array_mut()?.drain(..).map(|b| raw(&b)).collect();
  let head = raw(&turn);
  spliceable(&head).then_some(Split { head: Cow::Owned(head), blocks: SplitBlocks::Owned(blocks) })
}

fn cut_split(s: &Split<'_>, start: usize) -> Option<Box<RawValue>> {
  let blocks = s.blocks.pieces();
  let count = blocks.len().checked_sub(start)?;
  let items = || (start..blocks.len()).map(|i| blocks.at(i));
  splice_items(&s.head, "blocks", items(), items().map(|b| b.get().len()).sum(), count)
}

/// The first trailing block that fits; optionally keep the last even if it exceeds the budget.
fn tail_start(blocks: Pieces<'_>, end: usize, mut left: usize, at_least_one: bool) -> usize {
  let mut start = end;
  while start > 0 {
    let size = blocks.at(start - 1).get().len();
    if size > left && !(at_least_one && start == end) {
      break;
    }
    left = left.saturating_sub(size);
    start -= 1;
  }
  start
}

/// Open at the tail, packing whole turns and using the remaining budget to take trailing blocks from the
/// preceding agent turn when it does not fit whole. Otherwise a short trailing exchange (e.g. a brief follow-up
/// or automatic `/compact`) behind a large folded reply would leave the viewport half-empty until `loadEarlier`.
pub fn open<'a>(parts: impl Into<PartsRef<'a>>, budget: usize) -> Earlier {
  let parts = parts.into();
  let n = parts.len();
  let mut left = budget;
  let mut i = n;
  while i > 0 {
    let size = parts.turn_bytes(i - 1);
    if size <= left {
      left -= size;
      i -= 1;
      continue;
    }
    let last = i == n;
    if let Some(s) = split(parts, i - 1) {
      let blocks = s.blocks.pieces();
      let room = if last { left } else { left.saturating_sub(s.head.get().len()) };
      let start = tail_start(blocks, blocks.len(), room, last);
      if last || start < blocks.len() {
        return Earlier { turns: i - 1, blocks: start };
      }
    }
    // Only an indivisible last turn may go over budget.
    if last {
      i -= 1;
    }
    break;
  }
  Earlier { turns: i, blocks: 0 }
}

/// Whether a turn is a prompt the user typed: the head of an exchange on every page (automatic turns and plan executions
/// stay in the exchange before them)
fn typed_prompt(turn: &RawValue) -> bool {
  #[derive(Deserialize)]
  #[serde(rename_all = "camelCase")]
  struct Who {
    role: String,
    #[serde(default)]
    auto: Option<bool>,
    #[serde(default)]
    plan_id: Option<String>,
  }
  // `Turn` is internally tagged, so its role comes first: a reply, often the largest turn, is skipped unparsed
  if turn.get().starts_with(r#"{"role":"agent""#) {
    return false;
  }
  serde_json::from_str::<Who>(turn.get()).is_ok_and(|w| w.role == "user" && w.auto != Some(true) && w.plan_id.is_none())
}

/// The typed prompt heading the first exchange a window holds, when the window leaves it out: a reply cut inside its
/// blocks, or turns held after their prompt. Pages show it as that exchange's head, so the sticky prompt of the exchange
/// on screen is there before `loadEarlier` reaches it
fn lead_prompt(parts: PartsRef<'_>, at: Earlier) -> Option<usize> {
  if at.is_whole() || (at.blocks == 0 && at.turns < parts.len() && typed_prompt(parts.turn(at.turns))) {
    return None;
  }
  (0..at.turns).rev().find(|&i| typed_prompt(parts.turn(i)))
}

/// `TurnCounter` state right before index `turns`: `((rounds, after_user), lead_round)`. Agent turns are skipped
/// unparsed because `Turn` is internally tagged with `"role"` first.
fn round_state_for_window(parts: PartsRef<'_>, turns: usize, lead: Option<usize>) -> ((u32, bool), Option<u32>) {
  #[derive(Deserialize)]
  struct UserAuto {
    role: String,
    #[serde(default)]
    auto: Option<bool>,
  }
  let mut counter = crate::transcript::TurnCounter::default();
  let mut lead_round = None;
  for i in 0..turns.min(parts.len()) {
    let raw = parts.turn(i).get();
    let r = if raw.starts_with(r#"{"role":"agent""#) {
      counter.agent()
    } else if let Ok(w) = serde_json::from_str::<UserAuto>(raw)
      && w.role == "user"
    {
      counter.user(w.auto == Some(true))
    } else {
      counter.agent()
    };
    if lead == Some(i) {
      lead_round = Some(r);
    }
  }
  (counter.state(), lead_round)
}

fn is_zero_u32(v: &u32) -> bool {
  *v == 0
}

/// `ViewEarlier` as pages read it: the window's start, its round-numbering state ahead of `turns[0]`, and its lead prompt
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EarlierRef<'a> {
  turns: usize,
  blocks: usize,
  #[serde(skip_serializing_if = "is_zero_u32")]
  rounds: u32,
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  after_user: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  prompt: Option<PromptRef<'a>>,
}

#[derive(Serialize)]
struct PromptRef<'a> {
  index: usize,
  #[serde(skip_serializing_if = "Option::is_none")]
  round: Option<u32>,
  turn: &'a RawValue,
}

fn earlier_ref(at: Earlier, round_state: (u32, bool), prompt: Option<(usize, Option<u32>, &RawValue)>) -> EarlierRef<'_> {
  EarlierRef {
    turns: at.turns,
    blocks: at.blocks,
    rounds: round_state.0,
    after_user: round_state.1,
    prompt: prompt.map(|(index, round, turn)| PromptRef { index, round, turn }),
  }
}

/// `head` naming what the view leaves out; unchanged for a whole view. Only a window carries the lead prompt and round
/// state: a patch keeps the window's start, and the page keeps the held `earlier` it received with the window
fn stamp<'a>(head: &'a RawValue, at: Earlier, round_state: (u32, bool), prompt: Option<(usize, Option<u32>, &RawValue)>) -> Cow<'a, RawValue> {
  if at.is_whole() {
    return Cow::Borrowed(head);
  }
  let earlier = serde_json::to_string(&earlier_ref(at, round_state, prompt)).ok();
  let stamped = head.get().strip_prefix('{').zip(earlier).map(|(rest, earlier)| {
    let comma = if rest.trim_start().starts_with('}') { "" } else { "," };
    format!("{{\"earlier\":{earlier}{comma}{rest}")
  });
  match stamped.and_then(|s| RawValue::from_string(s).ok()) {
    Some(s) => Cow::Owned(s),
    None => Cow::Borrowed(head),
  }
}

/// Turn `at.turns` without its first `at.blocks` blocks
fn cut_turn(parts: PartsRef<'_>, at: Earlier) -> Option<Box<RawValue>> {
  let s = split(parts, at.turns)?;
  cut_split(&s, at.blocks)
}

/// A side window starts just after the copied reply, even before the child has a prompt.
/// Never carry over a lead prompt from the parent. Read only the head, leaving live turns lazy.
pub(crate) fn branch_view(parts: PartsRef<'_>) -> Option<(Earlier, RawJson)> {
  #[derive(Deserialize)]
  struct Head {
    #[serde(rename = "forkedFrom")]
    origin: Option<crate::transcript::ForkOrigin>,
  }
  let origin = serde_json::from_str::<Head>(parts.head.get()).ok()?.origin?;
  let turns = usize::try_from(origin.turn_index).ok()?.checked_add(1)?;
  let at = Earlier { turns, blocks: 0 };
  let (rounds, _) = round_state_for_window(parts, at.turns, None);
  let view = parts.view_range(&stamp(parts.head, at, rounds, None), turns, None)?;
  Some((at, RawJson(view.into())))
}

/// Only the turns and blocks inside the requested window are materialized.
pub fn window_view<'a>(parts: impl Into<PartsRef<'a>>, at: Earlier) -> Option<RawJson> {
  let parts = parts.into();
  let cut = if at.blocks > 0 { Some(cut_turn(parts, at)?) } else { None };
  let lead_idx = lead_prompt(parts, at);
  let (rounds, lead_round) = if at.is_whole() { ((0, false), None) } else { round_state_for_window(parts, at.turns, lead_idx) };
  let prompt = lead_idx.map(|i| (i, lead_round, parts.turn(i)));
  parts.view_range(&stamp(parts.head, at, rounds, prompt), at.turns, cut.as_deref()).map(|v| RawJson(v.into()))
}

/// The patch from `prev` to `next` for a page that holds `prev` from `at` on, its indices counted inside the window.
/// None when the change reaches ahead of the window or the patch is larger than a fresh window: the page then gets
/// `next` opened at its tail again
pub fn window_patch<'a>(prev: impl Into<PartsRef<'a>>, next: impl Into<PartsRef<'a>>, at: Earlier, budget: usize) -> Option<RawJson> {
  window_patch_with_options(prev.into(), next.into(), at, budget, DiffOptions::default())
}

pub(crate) fn window_patch_with_options(prev: PartsRef<'_>, next: PartsRef<'_>, at: Earlier, budget: usize, options: DiffOptions) -> Option<RawJson> {
  let head = stamp(next.head, at, (0, false), None);
  let mut p = diff_with_options(prev, next, options)?;
  if p.keep < at.turns {
    return None;
  }
  // The cut turn changed: only a block-level change behind the cut reaches the page as one
  if p.keep == at.turns && at.blocks > 0 {
    let kept = p.keep_blocks?.checked_sub(at.blocks)?;
    if kept == 0 && p.has_text_delta() {
      return None;
    }
    p.keep_blocks = Some(kept);
  }
  p.keep -= at.turns;
  p.view = &head;
  let size = p.turns.iter().map(|t| t.get().len()).sum::<usize>()
    + p.blocks.iter().flatten().map(|b| b.get().len()).sum::<usize>()
    + p.text_delta_bytes();
  (size <= budget).then(|| RawJson::new(&p))
}

/// What comes right ahead of a view held from `from` on, one budget's worth: the rest of the cut turn's blocks first, then
/// whole turns, a turn larger than the budget in pieces of its own
#[derive(Debug)]
pub struct Chunk {
  /// Blocks to put ahead of the first held turn's
  pub blocks: Vec<Box<RawValue>>,
  /// Turns to put ahead of the held ones, in order; the first is cut when `earlier.blocks` is not 0
  pub turns: Vec<Box<RawValue>>,
  /// What is still left out after this chunk
  pub earlier: Earlier,
  /// `TurnCounter` state right before `earlier.turns`
  pub round_state: (u32, bool),
  /// The lead prompt of the window after this chunk (`lead_prompt`), with its session index and 1-based round
  pub prompt: Option<(usize, Option<u32>, Box<RawValue>)>,
}

/// None when `from` does not fit `parts` (the page and the engine's record of it disagree)
pub fn earlier_chunk<'a>(parts: impl Into<PartsRef<'a>>, from: Earlier, budget: usize) -> Option<Chunk> {
  let parts = parts.into();
  let mut chunk = chunk_ahead(parts, from, budget)?;
  let lead_idx = lead_prompt(parts, chunk.earlier);
  let (rounds, lead_round) = if chunk.earlier.is_whole() { ((0, false), None) } else { round_state_for_window(parts, chunk.earlier.turns, lead_idx) };
  chunk.round_state = rounds;
  chunk.prompt = lead_idx.map(|i| (i, lead_round, parts.turn(i).to_owned()));
  Some(chunk)
}

fn chunk_ahead(parts: PartsRef<'_>, from: Earlier, budget: usize) -> Option<Chunk> {
  if from.turns > parts.len() {
    return None;
  }
  let mut left = budget;
  let mut blocks = Vec::new();
  let mut at = from;
  let mut took = false;
  if from.blocks > 0 {
    let s = split(parts, from.turns)?;
    let ahead = s.blocks.pieces();
    if from.blocks > ahead.len() {
      return None;
    }
    let start = tail_start(ahead, from.blocks, left, true);
    blocks = (start..from.blocks).map(|i| ahead.at(i).to_owned()).collect();
    left = left.saturating_sub(blocks.iter().map(|b| b.get().len()).sum());
    at = Earlier { turns: from.turns, blocks: start };
    if start > 0 {
      return Some(Chunk { blocks, turns: Vec::new(), earlier: at, round_state: (0, false), prompt: None });
    }
    took = true;
  }
  let mut turns = Vec::new();
  let mut i = at.turns;
  while i > 0 {
    let size = parts.turn_bytes(i - 1);
    if size <= left {
      turns.push(parts.turn(i - 1).to_owned());
      left -= size;
      i -= 1;
      took = true;
      continue;
    }
    // Larger than what is left: take trailing blocks from a preceding agent turn within the remaining budget
    // so folded tail remnants plus short auto turns do not waste a chunk before reaching visible content.
    if let Some(s) = split(parts, i - 1) {
      let piece_blocks = s.blocks.pieces();
      let room = if !took { left } else { left.saturating_sub(s.head.get().len()) };
      let start = tail_start(piece_blocks, piece_blocks.len(), room, !took);
      if !took || start < piece_blocks.len() {
        if start > 0
          && let Some(cut) = cut_split(&s, start)
        {
          turns.push(cut);
          turns.reverse();
          return Some(Chunk { blocks, turns, earlier: Earlier { turns: i - 1, blocks: start }, round_state: (0, false), prompt: None });
        }
        turns.push(parts.turn(i - 1).to_owned());
        i -= 1;
        break;
      }
    } else if !took {
      turns.push(parts.turn(i - 1).to_owned());
      i -= 1;
    }
    break;
  }
  turns.reverse();
  Some(Chunk { blocks, turns, earlier: Earlier { turns: i, blocks: 0 }, round_state: (0, false), prompt: None })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChunkRef<'a> {
  id: &'a str,
  from: Earlier,
  turns: Vec<&'a RawValue>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  blocks: Vec<&'a RawValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  earlier: Option<EarlierRef<'a>>,
}

/// A chunk as `sessionEarlier` carries it: the page applies it only while its view of `id` still starts at `from`
pub fn chunk_json(id: &str, from: Earlier, chunk: &Chunk) -> RawJson {
  RawJson::new(&ChunkRef {
    id,
    from,
    turns: chunk.turns.iter().map(|t| &**t).collect(),
    blocks: chunk.blocks.iter().map(|b| &**b).collect(),
    earlier: (!chunk.earlier.is_whole()).then(|| earlier_ref(chunk.earlier, chunk.round_state, chunk.prompt.as_ref().map(|(i, r, t)| (*i, *r, &**t)))),
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::session_patch::{ViewPartsData, encode_turns, session_patch};
  use crate::transcript::Turn;
  use serde_json::json;

  fn user(id: &str) -> Turn {
    serde_json::from_value(json!({ "role": "user", "id": id, "text": id })).unwrap()
  }

  fn agent(texts: &[&str]) -> Turn {
    serde_json::from_value(json!({ "role": "agent", "blocks": texts.iter().map(|t| json!({ "type": "text", "markdown": t })).collect::<Vec<_>>() })).unwrap()
  }

  fn parts(rev: i64, mut turns: Vec<Turn>) -> ViewPartsData {
    let mut last = turns.pop();
    let before: Vec<&Turn> = turns.iter().collect();
    let (turns, last) = encode_turns(&before, last.as_mut());
    ViewPartsData { id: "s".into(), epoch: 1, rev, head: raw(&json!({ "id": "s", "rev": rev, "turns": [] })), turns, last }
  }

  fn value(r: &RawJson) -> Value {
    serde_json::from_str(r.get()).unwrap()
  }

  fn whole(p: &ViewPartsData) -> Value {
    value(&window_view(p, Earlier::default()).unwrap())
  }

  /// What a page does with a chunk (sessionWindow.ts applySessionEarlier)
  fn apply_chunk(view: &mut Value, chunk: &Value) {
    let at = view.get("earlier").map_or(json!({ "turns": 0, "blocks": 0 }), |e| json!({ "turns": e["turns"], "blocks": e["blocks"] }));
    assert_eq!(at, chunk["from"]);
    let held = view["turns"].as_array_mut().unwrap();
    if let Some(blocks) = chunk.get("blocks").and_then(Value::as_array) {
      let first = held[0]["blocks"].as_array_mut().unwrap();
      first.splice(0..0, blocks.iter().cloned());
    }
    held.splice(0..0, chunk["turns"].as_array().unwrap().iter().cloned());
    match chunk.get("earlier") {
      Some(e) => view["earlier"] = e.clone(),
      None => {
        view.as_object_mut().unwrap().remove("earlier");
      }
    }
  }

  /// A page that opens at the tail and asks until nothing is left ends up with the whole view, whatever the budget
  fn loads_back_to(p: &ViewPartsData, budget: usize) -> usize {
    let mut at = open(p, budget);
    let mut view = value(&window_view(p, at).unwrap());
    let mut asked = 0;
    while !at.is_whole() {
      let chunk = earlier_chunk(p, at, budget).unwrap();
      assert!(chunk.earlier != at, "a chunk always moves the window");
      apply_chunk(&mut view, &value(&chunk_json("s", at, &chunk)));
      at = chunk.earlier;
      asked += 1;
    }
    assert_eq!(view, whole(p));
    asked
  }

  #[test]
  fn a_view_within_the_budget_is_whole() {
    let p = parts(1, vec![user("u1"), agent(&["a", "b"])]);
    assert!(open(&p, 1 << 20).is_whole());
    assert!(whole(&p).get("earlier").is_none());
    assert_eq!(whole(&p)["turns"][1]["blocks"][1]["markdown"], "b");
  }

  #[test]
  fn a_long_view_opens_at_its_tail_and_loads_back_in_chunks() {
    let turns: Vec<Turn> = (0..20).flat_map(|i| [user(&format!("u{i}")), agent(&[&"x".repeat(100)])]).collect();
    let p = parts(1, turns);
    let at = open(&p, 400);
    assert!(at.turns > 0 && at.turns < 40 && at.blocks == 0);
    let v = value(&window_view(&p, at).unwrap());
    assert_eq!((v["earlier"]["turns"].clone(), v["earlier"]["blocks"].clone()), (json!(at.turns), json!(0)));
    assert_eq!(v["turns"].as_array().unwrap().len(), 40 - at.turns);
    assert_eq!(v["turns"].as_array().unwrap().last().unwrap()["role"], "agent");
    assert!(loads_back_to(&p, 400) > 3);
  }

  #[test]
  fn a_turn_larger_than_the_budget_is_cut_inside_its_blocks() {
    let big: Vec<String> = (0..30).map(|i| format!("{i}:{}", "y".repeat(60))).collect();
    let big: Vec<&str> = big.iter().map(String::as_str).collect();
    // the last turn (encoded block by block already) and one in the middle (taken apart on demand)
    for turns in [vec![user("u1"), agent(&big)], vec![user("u1"), agent(&big), user("u2"), agent(&["end"])]] {
      let p = parts(1, turns);
      let at = open(&p, 300);
      assert!(!at.is_whole());
      assert!(loads_back_to(&p, 300) > 5);
    }
    // the last turn alone opens cut, its tail blocks on screen
    let p = parts(1, vec![user("u1"), agent(&big)]);
    let at = open(&p, 300);
    assert_eq!(at.turns, 1);
    assert!(at.blocks > 0 && at.blocks < 30);
    let v = value(&window_view(&p, at).unwrap());
    assert_eq!(v["turns"][0]["blocks"].as_array().unwrap().len(), 30 - at.blocks);
    assert!(v["turns"][0]["blocks"][0]["markdown"].as_str().unwrap().starts_with(&format!("{}:", at.blocks)));
  }

  #[test]
  fn one_block_or_a_user_turn_larger_than_the_budget_still_goes() {
    let huge = "z".repeat(5000);
    let p = parts(1, vec![user(&huge), agent(&[&huge]), user(&huge)]);
    let at = open(&p, 100);
    assert_eq!(at, Earlier { turns: 2, blocks: 0 });
    assert_eq!(loads_back_to(&p, 100), 2);
    let p = parts(1, vec![user("u"), agent(&["a", &huge])]);
    assert_eq!(open(&p, 100), Earlier { turns: 1, blocks: 1 });
    loads_back_to(&p, 100);
  }

  #[test]
  fn opening_after_auto_compaction_keeps_the_reply_in_the_first_window() {
    let auto = serde_json::from_value(json!({ "role": "user", "text": "/compact", "auto": true })).unwrap();
    let compacted =
      serde_json::from_value(json!({ "role": "agent", "blocks": [{ "type": "compaction", "id": "c", "status": "completed" }] })).unwrap();
    let p = parts(1, vec![user("question"), agent(&[&"x".repeat(1000), "answer"]), auto, compacted]);
    let at = open(&p, 300);
    let view = value(&window_view(&p, at).unwrap());
    assert_eq!(view["earlier"]["prompt"]["index"], 0);
    assert_eq!(view["turns"][0]["blocks"][0]["markdown"], "answer");
    assert_eq!(view["turns"][2]["blocks"][0]["type"], "compaction");
    loads_back_to(&p, 300);

    // No room for even the last reply block: leave it for the next chunk, without an empty agent turn.
    let tail = p.turns[2].get().len() + p.turns[3].get().len();
    assert_eq!(open(&p, tail), Earlier { turns: 2, blocks: 0 });
    loads_back_to(&p, tail);
  }

  #[test]
  fn a_window_that_leaves_out_its_first_prompt_carries_it() {
    let big: Vec<String> = (0..30).map(|i| format!("{i}:{}", "y".repeat(60))).collect();
    let big: Vec<&str> = big.iter().map(String::as_str).collect();
    let prompt = |v: &Value| v["earlier"].get("prompt").cloned();
    // The last reply is cut inside its blocks: its prompt rides along with its session index
    let p = parts(1, vec![user("u1"), agent(&["a"]), user("u2"), agent(&big)]);
    let at = open(&p, 300);
    assert_eq!(at.turns, 3);
    let v = value(&window_view(&p, at).unwrap());
    assert_eq!(prompt(&v), Some(json!({ "index": 2, "round": 2, "turn": { "role": "user", "id": "u2", "text": "u2" } })));
    // Each chunk that still leaves it out carries it again; the one that holds it carries none
    let mut at = at;
    while at.turns == 3 {
      let chunk = earlier_chunk(&p, at, 300).unwrap();
      let c = value(&chunk_json("s", at, &chunk));
      at = chunk.earlier;
      assert_eq!(c["earlier"].get("prompt").is_some(), at.turns == 3, "{c}");
    }
    // Automatic turns stay in the exchange before them: the prompt is the typed one ahead of them
    let auto: Turn = serde_json::from_value(json!({ "role": "user", "text": "/compact", "auto": true })).unwrap();
    let p = parts(1, vec![user("u1"), agent(&["a"]), auto, agent(&big)]);
    assert_eq!(prompt(&value(&window_view(&p, open(&p, 300)).unwrap())).unwrap()["index"], 0);
    // A window starting on a typed prompt holds its own head
    let p = parts(1, vec![user("u1"), agent(&big), user("u2"), agent(&["end"])]);
    let at = Earlier { turns: 2, blocks: 0 };
    assert_eq!(prompt(&value(&window_view(&p, at).unwrap())), None);
    // Patches never carry it: the page keeps the one its window came with
    let next = parts(2, vec![user("u1"), agent(&big), user("u2"), agent(&["end", "more"])]);
    let cut = Earlier { turns: 3, blocks: 0 };
    let patch = value(&window_patch(&p, &next, cut, 1 << 20).unwrap());
    assert_eq!(patch["view"]["earlier"], json!({ "turns": 3, "blocks": 0 }));
  }

  #[test]
  fn a_streamed_patch_is_counted_inside_the_window() {
    let prev = parts(1, vec![user("u1"), agent(&["a"]), user("u2"), agent(&["x", "y"])]);
    let next = parts(2, vec![user("u1"), agent(&["a"]), user("u2"), agent(&["x", "yz"])]);
    let at = Earlier { turns: 2, blocks: 0 };
    let p = value(&window_patch(&prev, &next, at, 1 << 20).unwrap());
    assert_eq!((p["base"].clone(), p["keep"].clone(), p["keepBlocks"].clone()), (json!(1), json!(1), json!(1)));
    assert_eq!(p["view"]["earlier"], json!({ "turns": 2, "blocks": 0 }));
    assert_eq!(p["view"]["rev"], 2);
    // a whole view is patched as ever
    let plain = value(&window_patch(&prev, &next, Earlier::default(), 1 << 20).unwrap());
    assert_eq!(plain, value(&session_patch(&prev, &next).unwrap()));
    // the cut turn streams on: its kept blocks count from the cut
    let at = Earlier { turns: 3, blocks: 1 };
    let p = value(&window_patch(&prev, &next, at, 1 << 20).unwrap());
    assert_eq!((p["keep"].clone(), p["keepBlocks"].clone()), (json!(0), json!(0)));
    assert_eq!(p["blocks"], json!([{ "type": "text", "markdown": "yz" }]));
  }

  #[test]
  fn text_suffix_survives_only_when_its_target_is_held_and_its_payload_fits() {
    let options = DiffOptions { text_appends: true };
    let prev = parts(1, vec![user("u"), agent(&["cut", "held", "tail"])]);
    let next = parts(2, vec![user("u"), agent(&["cut", "held😀", "tail"])]);
    let patch = |blocks, budget| window_patch_with_options((&prev).into(), (&next).into(), Earlier { turns: 1, blocks }, budget, options);
    let p = value(&patch(1, 300).unwrap());
    assert_eq!(p["keep"], 0);
    assert_eq!(p["keepBlocks"], 1);
    assert_eq!(p["textAppend"], "😀");
    assert_eq!(p["blocks"], json!([{"type":"text", "markdown":"tail"}]));
    assert!(patch(2, 300).is_none(), "the changed block was cut out of the held window");
    assert!(patch(3, 300).is_none());
    let parsed = diff_with_options((&prev).into(), (&next).into(), options).unwrap();
    let head_and_blocks: usize = parsed.turns.iter().chain(parsed.blocks.iter().flatten()).map(|r| r.get().len()).sum();
    assert!(patch(1, head_and_blocks).is_none(), "the suffix's encoded bytes count toward the budget");
    assert!(patch(1, head_and_blocks + 6).is_some());
  }

  #[test]
  fn streaming_only_patch_respects_the_cut_and_the_wire_budget() {
    let turns = |streaming: Option<bool>| vec![user("u"), serde_json::from_value(json!({
      "role":"agent", "blocks":[{"type":"text", "markdown":"cut"}, {"type":"text", "markdown":"keep", "streaming":streaming}]
    })).unwrap()];
    let prev = parts(1, turns(Some(true)));
    let next = parts(2, turns(None));
    let options = DiffOptions { text_appends: true };
    for (from, to, flag) in [(&prev, &next, false), (&next, &prev, true)] {
      let patch = |blocks, budget| window_patch_with_options(from.into(), to.into(), Earlier { turns: 1, blocks }, budget, options);
      let parsed = diff_with_options(from.into(), to.into(), options).unwrap();
      let head_bytes = parsed.turns[0].get().len();
      let budget = head_bytes + format!(",\"textStreaming\":{flag}").len();
      let p = value(&patch(1, budget).unwrap());
      assert_eq!(p["keepBlocks"], 1);
      assert_eq!(p["textStreaming"], flag);
      assert_eq!(p["blocks"], json!([]));
      assert!(p.get("textAppend").is_none());
      assert!(patch(1, budget - 1).is_none());
      assert!(patch(2, budget).is_none());
    }
  }

  #[test]
  fn a_text_end_stamp_counts_toward_budget_and_needs_its_target() {
    let ended_at = 1_796_832_382_076_i64;
    let prev = parts(1, vec![user("u"), agent(&["cut", "held"])]);
    let next = parts(2, vec![user("u"), serde_json::from_value(json!({
      "role":"agent", "blocks":[{"type":"text", "markdown":"cut"}, {"type":"text", "markdown":"held", "endedAt":ended_at}]
    })).unwrap()]);
    let options = DiffOptions { text_appends: true };
    let patch = |blocks, budget| window_patch_with_options((&prev).into(), (&next).into(), Earlier { turns: 1, blocks }, budget, options);
    let parsed = diff_with_options((&prev).into(), (&next).into(), options).unwrap();
    let budget = parsed.turns[0].get().len() + format!(",\"textEndedAt\":{ended_at}").len();
    let p = value(&patch(1, budget).unwrap());
    assert_eq!(p["keepBlocks"], 1);
    assert_eq!(p["textEndedAt"], ended_at);
    assert_eq!(p["blocks"], json!([]));
    assert!(p.get("textAppend").is_none());
    assert!(p.get("textStreaming").is_none());
    assert!(patch(1, budget - 1).is_none());
    assert!(patch(2, budget).is_none());
  }

  #[test]
  fn a_change_ahead_of_the_window_or_a_large_patch_opens_the_window_again() {
    let prev = parts(1, vec![user("u1"), agent(&["a"]), user("u2"), agent(&["x", "y"])]);
    let rewritten = parts(2, vec![user("u1"), agent(&["b"]), user("u2"), agent(&["x", "y"])]);
    assert!(window_patch(&prev, &rewritten, Earlier { turns: 2, blocks: 0 }, 1 << 20).is_none());
    // a change inside the cut part of the cut turn
    let cut = parts(2, vec![user("u1"), agent(&["a"]), user("u2"), agent(&["w", "y"])]);
    assert!(window_patch(&prev, &cut, Earlier { turns: 3, blocks: 1 }, 1 << 20).is_none());
    // new turns larger than a window
    let long = "n".repeat(900);
    let grown = parts(2, vec![user("u1"), agent(&["a"]), user("u2"), agent(&["x", "y"]), user(&long)]);
    assert!(window_patch(&prev, &grown, Earlier { turns: 2, blocks: 0 }, 300).is_none());
    assert!(window_patch(&prev, &grown, Earlier { turns: 2, blocks: 0 }, 2000).is_some());
  }

  #[test]
  fn opening_and_chunking_spend_remaining_budget_on_a_preceding_large_reply() {
    let auto: Turn = serde_json::from_value(json!({ "role": "user", "text": "/compact", "auto": true })).unwrap();
    let compacted: Turn =
      serde_json::from_value(json!({ "role": "agent", "blocks": [{ "type": "compaction", "id": "c", "status": "completed" }] })).unwrap();
    let reply1: Vec<String> = (0..12).map(|i| format!("r1.{i}:{}", "a".repeat(80))).collect();
    let reply1_ref: Vec<&str> = reply1.iter().map(String::as_str).collect();
    let reply2: Vec<String> = (0..8).map(|i| format!("r2.{i}:{}", "b".repeat(80))).collect();
    let reply2_ref: Vec<&str> = reply2.iter().map(String::as_str).collect();
    let p = parts(1, vec![
      user("u0"),
      agent(&reply1_ref),
      auto,
      compacted,
      agent(&reply2_ref),
      user("follow"),
      agent(&["short"]),
    ]);
    // Opening cuts into reply2 with the budget left after the short trailing exchange.
    let at = open(&p, 500);
    assert_eq!(at.turns, 4);
    assert!(at.blocks > 0 && at.blocks < reply2.len());
    let view = value(&window_view(&p, at).unwrap());
    assert_eq!(view["earlier"]["prompt"]["index"], 0);
    assert!(view["turns"][0]["blocks"].as_array().unwrap().last().unwrap()["markdown"].as_str().unwrap().starts_with("r2.7:"));

    // When the remaining head of reply2 plus the auto turns leave room, the same chunk cuts into reply1.
    let chunk = earlier_chunk(&p, at, 1000).unwrap();
    assert_eq!(chunk.earlier.turns, 1);
    assert!(chunk.earlier.blocks > 0 && chunk.earlier.blocks < reply1.len());
    assert!(!chunk.blocks.is_empty(), "finishes the held cut turn's leading blocks");
    assert_eq!(chunk.turns.len(), 3, "prepends cut reply1 plus the two auto turns in order");
    assert_eq!(chunk.prompt.as_ref().map(|(idx, round, _)| (*idx, *round)), Some((0, Some(1))));
    loads_back_to(&p, 500);
    loads_back_to(&p, 1000);
  }

  #[test]
  fn lead_prompt_carries_its_own_round_when_userless_agent_turns_follow() {
    let p = parts(1, vec![user("u0"), agent(&["r1"]), agent(&["r2"]), agent(&["r3"])]);
    // Rounds are [1, 1, 2, 3]; opening at raw index 3 leaves rounds=2 ahead, while the lead prompt u0 is still round 1
    let view = value(&window_view(&p, Earlier { turns: 3, blocks: 0 }).unwrap());
    assert_eq!(view["earlier"]["rounds"], 2);
    assert_eq!(view["earlier"]["prompt"]["index"], 0);
    assert_eq!(view["earlier"]["prompt"]["round"], 1);
  }

  #[test]
  fn a_chunk_for_a_window_the_view_does_not_have_is_refused() {
    let p = parts(1, vec![user("u1"), agent(&["a", "b"])]);
    assert!(earlier_chunk(&p, Earlier { turns: 5, blocks: 0 }, 100).is_none());
    assert!(earlier_chunk(&p, Earlier { turns: 1, blocks: 9 }, 100).is_none());
    assert!(earlier_chunk(&p, Earlier { turns: 0, blocks: 1 }, 100).is_none());
  }
}
