//! Incremental patches for observed subagent transcripts (`HostMsg::SubagentPatch`), sharing the turn/block/text-delta
//! diff with `session_patch.rs` so multi-round subagent streams send only the changed tail instead of re-sending every
//! earlier round on every tick.

use std::sync::Arc;

use serde::Serialize;
use serde_json::value::RawValue;

use crate::protocol::RawJson;
use crate::session_patch::{DiffOptions, LiveTail, LiveTurns, PartsRef, Pieces, StreamingDelta, TextDelta, same_raw, text_delta};

impl LiveTurns {
  /// Prepend pre-encoded turns (such as earlier rounds and task prompts of a multi-round subagent) without re-encoding
  /// or flattening this live turn's blocks.
  pub fn with_prefix(self, mut prefix: Vec<Arc<RawValue>>) -> Self {
    if prefix.is_empty() {
      return self;
    }
    let prefix_bytes: usize = prefix.iter().map(|t| t.get().len()).sum();
    prefix.extend(self.before);
    Self { before: prefix, tail: self.tail, before_bytes: prefix_bytes + self.before_bytes }
  }

  /// All turns as shared fragments, materializing the tail turn at most once (used when a settled round is prepended
  /// ahead of a later round).
  pub fn to_turn_fragments(&self) -> Vec<Arc<RawValue>> {
    let mut out = Vec::with_capacity(self.before.len() + usize::from(self.tail.is_some()));
    out.extend(self.before.iter().cloned());
    if let Some(tail) = &self.tail {
      out.push(tail.whole().clone());
    }
    out
  }
}

/// A read-only view over turn fragments shared by `PartsRef` (session views) and `LiveTurns` (subagent transcripts).
#[derive(Clone, Copy)]
pub(crate) struct TurnsRef<'a> {
  turns: Pieces<'a>,
  last: Option<(&'a RawValue, Pieces<'a>)>,
  tail: Option<&'a LiveTail>,
}

impl<'a> TurnsRef<'a> {
  fn len(self) -> usize {
    self.turns.len() + usize::from(self.tail.is_some())
  }

  fn turn(self, i: usize) -> &'a RawValue {
    if i == self.turns.len()
      && let Some(tail) = self.tail
    {
      return tail.whole();
    }
    self.turns.at(i)
  }
}

impl<'a> From<PartsRef<'a>> for TurnsRef<'a> {
  fn from(p: PartsRef<'a>) -> Self {
    Self { turns: p.turns, last: p.last, tail: p.tail }
  }
}

impl<'a> From<&'a LiveTurns> for TurnsRef<'a> {
  fn from(t: &'a LiveTurns) -> Self {
    Self {
      turns: Pieces::Shared(&t.before),
      last: t.tail.as_ref().map(|l| (&*l.head, Pieces::Shared(&l.blocks))),
      tail: t.tail.as_ref(),
    }
  }
}

/// Tail diff between two turn sequences: shared between `sessionPatch` and `subagentPatch`.
pub(crate) struct TurnsDiff<'a> {
  pub(crate) keep: usize,
  pub(crate) turns: Vec<&'a RawValue>,
  pub(crate) keep_blocks: Option<usize>,
  pub(crate) blocks: Option<Vec<&'a RawValue>>,
  pub(crate) text_append: Option<Box<RawValue>>,
  pub(crate) text_streaming: Option<StreamingDelta>,
  pub(crate) text_ended_at: Option<i64>,
}

pub(crate) fn diff_turns_with_options<'a>(prev: TurnsRef<'a>, next: TurnsRef<'a>, options: DiffOptions) -> Option<TurnsDiff<'a>> {
  let mut keep = prev.turns.common(next.turns);
  let mut keep_blocks = None;
  let mut blocks = None;
  let mut text = None;
  if keep + 1 == next.len()
    && keep + 1 == prev.len()
    && let (Some((ph, pb)), Some((nh, nb))) = (prev.last, next.last)
  {
    let kb = pb.common(nb);
    if options.text_appends && kb < pb.len().min(nb.len()) {
      text = text_delta(pb.at(kb), nb.at(kb));
    }
    // Two local tails have canonical, identical splices exactly when their heads and blocks match.
    let equal = if text.is_some() {
      false
    } else if prev.tail.is_some() && next.tail.is_some() {
      kb == pb.len() && kb == nb.len() && same_raw(ph, nh)
    } else {
      same_raw(prev.turn(keep), next.turn(keep))
    };
    if equal {
      keep += 1;
    } else {
      let kb = kb + usize::from(text.is_some());
      if kb > 0 {
        keep_blocks = Some(kb);
        blocks = Some((kb..nb.len()).map(|i| nb.at(i)).collect());
      }
    }
  } else {
    // A previous live turn may now be one of the settled turns (or the reverse after truncation).
    while keep < prev.len().min(next.len()) && same_raw(prev.turn(keep), next.turn(keep)) {
      keep += 1;
    }
  }
  if keep == 0 && keep_blocks.is_none() && next.len() != 0 {
    return None;
  }
  let turns = match (keep_blocks, next.last) {
    (Some(_), Some((head, _))) => vec![head],
    _ => (keep..next.len()).map(|i| next.turn(i)).collect(),
  };
  let TextDelta { append: text_append, streaming: text_streaming, ended_at: text_ended_at } = text.unwrap_or_default();
  Some(TurnsDiff { keep, turns, keep_blocks, blocks, text_append, text_streaming, text_ended_at })
}

/// One subagent transcript revision in pre-encoded turn and live-block fragments.
#[derive(Debug)]
pub struct SubagentParts {
  pub session_id: String,
  pub subagent_id: String,
  pub rev: i64,
  pub running: bool,
  pub turns: Arc<LiveTurns>,
}

impl PartialEq for SubagentParts {
  fn eq(&self, other: &Self) -> bool {
    self.session_id == other.session_id
      && self.subagent_id == other.subagent_id
      && self.rev == other.rev
      && self.running == other.running
      && Arc::ptr_eq(&self.turns, &other.turns)
  }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubagentPatchRef<'a> {
  session_id: &'a str,
  subagent_id: &'a str,
  base: i64,
  rev: i64,
  running: bool,
  keep: usize,
  turns: Vec<&'a RawValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  keep_blocks: Option<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  blocks: Option<Vec<&'a RawValue>>,
  #[serde(rename = "textAppend", skip_serializing_if = "Option::is_none")]
  text_append: Option<Box<RawValue>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  text_streaming: Option<StreamingDelta>,
  #[serde(skip_serializing_if = "Option::is_none")]
  text_ended_at: Option<i64>,
}

/// Diff two revisions of the same subagent transcript into a wire `SubagentPatch` payload.
/// Returns `None` when the revisions belong to different subagents, `rev` did not advance past `base`, or turn 0 changed.
pub fn subagent_patch(prev: &SubagentParts, next: &SubagentParts, options: DiffOptions) -> Option<RawJson> {
  if prev.session_id != next.session_id || prev.subagent_id != next.subagent_id || next.rev <= prev.rev {
    return None;
  }
  let d = diff_turns_with_options((&*prev.turns).into(), (&*next.turns).into(), options)?;
  Some(RawJson::new(&SubagentPatchRef {
    session_id: &next.session_id,
    subagent_id: &next.subagent_id,
    base: prev.rev,
    rev: next.rev,
    running: next.running,
    keep: d.keep,
    turns: d.turns,
    keep_blocks: d.keep_blocks,
    blocks: d.blocks,
    text_append: d.text_append,
    text_streaming: d.text_streaming,
    text_ended_at: d.text_ended_at,
  }))
}

/// How one subagent transcript update goes to a page.
pub enum SubagentDelivery {
  Stale,
  Whole,
  Patch(RawJson),
}

/// Maximum simultaneously tracked subagent patch bases per viewer (e.g. inline sidekick relays + an open inspector).
const MAX_SENT_SUBAGENTS: usize = 32;

/// Tracks the last sent subagent transcript revision per observed node on a viewer so subsequent pushes diff against it.
#[derive(Default)]
pub struct SentSubagents {
  /// Most recently delivered last.
  entries: Vec<Arc<SubagentParts>>,
}

impl SentSubagents {
  pub fn forget(&mut self, session_id: &str, subagent_id: &str) {
    self.entries.retain(|c| !(c.session_id == session_id && c.subagent_id == subagent_id));
  }

  pub fn deliver(
    &mut self,
    session_id: &str,
    subagent_id: &str,
    next: Option<&Arc<SubagentParts>>,
    options: DiffOptions,
  ) -> SubagentDelivery {
    let Some(next) = next else {
      self.forget(session_id, subagent_id);
      return SubagentDelivery::Whole;
    };
    let prev = self
      .entries
      .iter()
      .position(|c| c.session_id == session_id && c.subagent_id == subagent_id)
      .map(|i| self.entries.remove(i));
    // Drop stale or duplicate deliveries under the send lock so an out-of-order older snapshot never replaces a newer base.
    if let Some(p) = &prev
      && next.rev <= p.rev
    {
      self.entries.push(p.clone());
      return SubagentDelivery::Stale;
    }
    let patch = prev.as_ref().and_then(|p| subagent_patch(p, next, options));
    if self.entries.len() >= MAX_SENT_SUBAGENTS {
      self.entries.remove(0);
    }
    self.entries.push(next.clone());
    patch.map_or(SubagentDelivery::Whole, SubagentDelivery::Patch)
  }
}

#[cfg(test)]
mod tests {
  use serde_json::{Value, json};

  use super::*;
  use crate::session_patch::{Reuse, raw};
  use crate::transcript::Turn;

  fn turn(v: Value) -> Turn {
    serde_json::from_value(v).unwrap()
  }

  fn user(text: &str) -> Turn {
    turn(json!({ "role": "user", "text": text }))
  }

  fn agent(blocks: &[Value]) -> Turn {
    turn(json!({ "role": "agent", "blocks": blocks }))
  }

  #[test]
  fn multi_round_prefix_matches_full_serialization_and_patches_only_live_tail() {
    let r1_task = Arc::from(raw(&user("round 1 prompt")));
    let mut r1_reuse = Reuse::default();
    let mut r1_turns = [agent(&[json!({ "type": "text", "markdown": "round 1 reply" })])];
    let r1_live = r1_reuse.encode(&[], r1_turns.last_mut());
    let mut prefix = vec![r1_task];
    prefix.extend(r1_live.to_turn_fragments());
    prefix.push(Arc::from(raw(&user("round 2 prompt"))));

    let mut r2_reuse = Reuse::default();
    let mut r2_v1 = [agent(&[
      json!({ "type": "tool_call", "id": "c1", "kind": "read", "verb": "Read", "status": "completed" }),
      json!({ "type": "text", "markdown": "hello", "streaming": true }),
    ])];
    let live1 = r2_reuse.encode(&[], r2_v1.last_mut());
    let combined1 = Arc::new(live1.clone().with_prefix(prefix.clone()));
    r2_reuse.keep_turns(live1);

    let expected_v1 = RawJson::new(&[user("round 1 prompt"), r1_turns[0].clone(), user("round 2 prompt"), r2_v1[0].clone()]);
    assert_eq!(combined1.to_array_raw().get(), expected_v1.get());

    let mut r2_v2 = [agent(&[
      json!({ "type": "tool_call", "id": "c1", "kind": "read", "verb": "Read", "status": "completed" }),
      json!({ "type": "text", "markdown": "hello world", "streaming": false, "endedAt": 42 }),
    ])];
    let live2 = r2_reuse.encode(&[], r2_v2.last_mut());
    let combined2 = Arc::new(live2.clone().with_prefix(prefix));
    r2_reuse.keep_turns(live2);

    let p1 = Arc::new(SubagentParts { session_id: "s1".into(), subagent_id: "n2".into(), rev: 5, running: true, turns: combined1 });
    let p2 = Arc::new(SubagentParts { session_id: "s1".into(), subagent_id: "n2".into(), rev: 6, running: false, turns: combined2 });

    let mut sent = SentSubagents::default();
    assert!(matches!(sent.deliver("s1", "n2", Some(&p1), DiffOptions { text_appends: true }), SubagentDelivery::Whole));
    let SubagentDelivery::Patch(patch) = sent.deliver("s1", "n2", Some(&p2), DiffOptions { text_appends: true }) else {
      panic!("expected incremental subagentPatch");
    };
    let v: Value = serde_json::from_str(patch.get()).unwrap();
    assert_eq!(v["sessionId"], "s1");
    assert_eq!(v["subagentId"], "n2");
    assert_eq!(v["base"], 5);
    assert_eq!(v["rev"], 6);
    assert_eq!(v["running"], false);
    assert_eq!(v["keep"], 3);
    assert_eq!(v["keepBlocks"], 2);
    assert_eq!(v["blocks"], json!([]));
    assert_eq!(v["textAppend"], " world");
    assert_eq!(v["textStreaming"], "sealed");
    assert_eq!(v["textEndedAt"], 42);

    // Forget resets to whole delivery (used on re-observe / resync)
    sent.forget("s1", "n2");
    assert!(matches!(sent.deliver("s1", "n2", Some(&p2), DiffOptions { text_appends: true }), SubagentDelivery::Whole));
  }

  #[test]
  fn interleaved_nodes_patch_independently_and_forget_keeps_siblings() {
    let opts = DiffOptions { text_appends: true };
    let mut sent = SentSubagents::default();
    let mut ra = Reuse::default();
    let mut rb = Reuse::default();
    let make = |r: &mut Reuse, id: &str, rev: i64, running: bool, text: &str| {
      let mut turns = [agent(&[json!({ "type": "text", "markdown": text, "streaming": running })])];
      let live = r.encode(&[], turns.last_mut());
      r.keep_turns(live.clone());
      Arc::new(SubagentParts { session_id: "s1".into(), subagent_id: id.into(), rev, running, turns: Arc::new(live) })
    };
    let a1 = make(&mut ra, "a", 1, true, "a1");
    let b1 = make(&mut rb, "b", 1, true, "b1");
    assert!(matches!(sent.deliver("s1", "a", Some(&a1), opts), SubagentDelivery::Whole));
    assert!(matches!(sent.deliver("s1", "b", Some(&b1), opts), SubagentDelivery::Whole));

    let a2 = make(&mut ra, "a", 2, true, "a1+more");
    let b2 = make(&mut rb, "b", 2, false, "b1+done");
    assert!(matches!(sent.deliver("s1", "a", Some(&a2), opts), SubagentDelivery::Patch(_)));
    assert!(matches!(sent.deliver("s1", "b", Some(&b2), opts), SubagentDelivery::Patch(_)));

    // Forgetting node A resets A to Whole while node B continues patching against its kept base.
    sent.forget("s1", "a");
    let b3 = make(&mut rb, "b", 3, false, "b1+done!");
    assert!(matches!(sent.deliver("s1", "a", Some(&a2), opts), SubagentDelivery::Whole));
    assert!(matches!(sent.deliver("s1", "b", Some(&b3), opts), SubagentDelivery::Patch(_)));
  }

  #[test]
  fn stale_out_of_order_delivery_is_dropped_and_keeps_newer_base() {
    let opts = DiffOptions { text_appends: true };
    let mut sent = SentSubagents::default();
    let mut r = Reuse::default();
    let make = |r: &mut Reuse, rev: i64, text: &str| {
      let mut turns = [agent(&[json!({ "type": "text", "markdown": text, "streaming": true })])];
      let live = r.encode(&[], turns.last_mut());
      r.keep_turns(live.clone());
      Arc::new(SubagentParts { session_id: "s1".into(), subagent_id: "n1".into(), rev, running: true, turns: Arc::new(live) })
    };
    let r10 = make(&mut r, 10, "hello");
    let r11 = make(&mut r, 11, "hello world");
    let r12 = make(&mut r, 12, "hello world!");

    // 11 arrives first, then a stale 10 arrives out of order and must be dropped without overwriting the rev-11 base.
    assert!(matches!(sent.deliver("s1", "n1", Some(&r11), opts), SubagentDelivery::Whole));
    assert!(matches!(sent.deliver("s1", "n1", Some(&r10), opts), SubagentDelivery::Stale));
    // Equal rev without an explicit forget is also stale.
    assert!(matches!(sent.deliver("s1", "n1", Some(&r11), opts), SubagentDelivery::Stale));
    // 12 patches cleanly against the preserved rev-11 base.
    let SubagentDelivery::Patch(patch) = sent.deliver("s1", "n1", Some(&r12), opts) else {
      panic!("expected incremental patch from preserved rev 11 to 12");
    };
    let v: Value = serde_json::from_str(patch.get()).unwrap();
    assert_eq!(v["base"], 11);
    assert_eq!(v["rev"], 12);
    assert_eq!(v["textAppend"], "!");
  }
}
