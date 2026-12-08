//! Session view patches (mirror of packages/shared/sessionPatch.ts). A view is encoded turn by turn once per change; a viewer that
//! already holds the previous encoding gets only the turns from the first one that differs, and for a changed last agent turn
//! only the blocks from the first one that differs. Streaming into a long conversation then costs the size of the tail, not
//! the size of the whole transcript, on every hop (sidecar stdout, the extension host, Remote-SSH, the webview)

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use serde::Serialize;
use serde_json::value::RawValue;

use crate::protocol::RawJson;
use crate::session_window::{self, Earlier, window_patch};
use crate::transcript::Turn;

/// The last visible turn when it is an agent turn: the turn with `blocks` emptied, and every block on its own
#[derive(Debug)]
pub struct LastTurnParts {
  pub head: Box<RawValue>,
  pub blocks: Vec<Box<RawValue>>,
}

/// One session view in fragments
#[derive(Debug)]
pub struct ViewPartsData {
  pub id: String,
  /// The line of views `rev` counts in (one per opened session instance, shared by a mirror's copies); never sent. A patch
  /// is only computed between two views of the same epoch
  pub epoch: u64,
  pub rev: i64,
  /// The view without its turns (an empty `turns` array)
  pub head: Box<RawValue>,
  /// Every visible turn, in order
  pub turns: Vec<Box<RawValue>>,
  pub last: Option<LastTurnParts>,
}

/// A borrowed sequence of validated fragments, from either an incoming frame or the live encoder.
#[derive(Clone, Copy)]
pub(crate) enum Pieces<'a> {
  Owned(&'a [Box<RawValue>]),
  Shared(&'a [Arc<RawValue>]),
}

impl<'a> Pieces<'a> {
  pub(crate) fn len(self) -> usize {
    match self {
      Self::Owned(v) => v.len(),
      Self::Shared(v) => v.len(),
    }
  }

  pub(crate) fn at(self, i: usize) -> &'a RawValue {
    match self {
      Self::Owned(v) => &v[i],
      Self::Shared(v) => &v[i],
    }
  }

  pub(crate) fn iter(self) -> impl DoubleEndedIterator<Item = &'a RawValue> {
    (0..self.len()).map(move |i| self.at(i))
  }

  fn common(self, other: Self) -> usize {
    self.iter().zip(other.iter()).take_while(|(a, b)| same_raw(a, b)).count()
  }
}

fn same_raw(a: &RawValue, b: &RawValue) -> bool {
  std::ptr::eq(a, b) || a.get() == b.get()
}

#[derive(Debug)]
struct LiveTail {
  head: Arc<RawValue>,
  blocks: Vec<Arc<RawValue>>,
  // Byte offset just inside the top-level blocks array.
  insert: usize,
  bytes: usize,
  split_bytes: usize,
  whole: OnceLock<Arc<RawValue>>,
}

impl LiveTail {
  fn write_to(&self, out: &mut String) {
    if let Some(whole) = self.whole.get() {
      out.push_str(whole.get());
      return;
    }
    let (before, after) = self.head.get().split_at(self.insert);
    out.push_str(before);
    join_json(out, self.blocks.iter().map(AsRef::as_ref));
    out.push_str(after);
  }

  fn whole(&self) -> &Arc<RawValue> {
    self.whole.get_or_init(|| {
      let mut out = String::with_capacity(self.bytes);
      self.write_to(&mut out);
      // All fragments are validated JSON and the insertion point is an empty array.
      RawValue::from_string(out).map(Arc::from).unwrap_or_else(|_| self.head.clone())
    })
  }
}

/// The immutable history and optional split live turn captured under the session lock.
#[derive(Debug)]
pub struct LiveTurns {
  before: Vec<Arc<RawValue>>,
  tail: Option<LiveTail>,
  before_bytes: usize,
}

#[derive(Debug)]
enum Storage {
  Owned(Arc<ViewPartsData>),
  Live { header: Box<RawValue>, turns: LiveTurns, owned: OnceLock<ViewPartsData> },
}

/// Session identity is available without requesting the bus's owned turn vectors.
#[derive(Debug)]
pub struct ViewStorage {
  pub id: String,
  pub epoch: u64,
  pub rev: i64,
  storage: Storage,
  size: usize,
}

impl ViewStorage {
  pub fn size(&self) -> usize {
    self.size
  }
}

impl Deref for ViewStorage {
  type Target = ViewPartsData;

  fn deref(&self) -> &ViewPartsData {
    match &self.storage {
      Storage::Owned(data) => data,
      Storage::Live { header, turns, owned } => owned.get_or_init(|| {
        let parts = PartsRef::from(self);
        ViewPartsData {
          id: self.id.clone(),
          epoch: self.epoch,
          rev: self.rev,
          head: header.clone(),
          turns: (0..parts.len()).map(|i| parts.turn(i).to_owned()).collect(),
          last: turns
            .tail
            .as_ref()
            .map(|t| LastTurnParts { head: (*t.head).to_owned(), blocks: t.blocks.iter().map(|b| (**b).to_owned()).collect() }),
        }
      }),
    }
  }
}

/// Shared between every viewer of one revision.
#[derive(Debug)]
pub struct Snapshot(pub ViewStorage);

impl PartialEq for Snapshot {
  fn eq(&self, other: &Self) -> bool {
    match (&self.0.storage, &other.0.storage) {
      (Storage::Owned(a), Storage::Owned(b)) => Arc::ptr_eq(a, b),
      _ => std::ptr::eq(self, other),
    }
  }
}

pub type ViewParts = Arc<Snapshot>;
// Keep the owned-frame constructor used by mirrors and the bus.
pub use owned_view_parts as ViewParts;

pub fn owned_view_parts(data: Arc<ViewPartsData>) -> ViewParts {
  Arc::new(Snapshot(ViewStorage {
    id: data.id.clone(),
    epoch: data.epoch,
    rev: data.rev,
    size: data.size(),
    storage: Storage::Owned(data),
  }))
}

impl LiveTurns {
  pub fn view(self, id: String, epoch: u64, rev: i64, header: Box<RawValue>) -> ViewParts {
    // Keep the same eviction budget as an owned frame, even when its whole tail stays lazy.
    let tail_size = self.tail.as_ref().map_or(0, |t| t.bytes + t.split_bytes);
    Arc::new(Snapshot(ViewStorage {
      id,
      epoch,
      rev,
      size: self.before_bytes + tail_size + header.get().len(),
      storage: Storage::Live { header, turns: self, owned: OnceLock::new() },
    }))
  }

  /// Splice all encoded turns into a single JSON array (`[t0,t1,...]`), reusing every cached turn and block encoding.
  /// Produces byte-for-byte identical JSON to `RawJson::new(&turns)`.
  pub fn to_array_raw(&self) -> RawJson {
    let tail_len = self.tail.as_ref().map_or(0, |t| t.bytes);
    let count = self.before.len() + usize::from(self.tail.is_some());
    if count == 0 {
      return RawJson(Arc::from(RawValue::from_string("[]".to_owned()).unwrap_or_else(|_| raw(&serde_json::Value::Array(Vec::new())))));
    }
    let commas = count.saturating_sub(1);
    let mut out = String::with_capacity(2 + self.before_bytes + tail_len + commas);
    out.push('[');
    for (idx, turn) in self.before.iter().enumerate() {
      if idx > 0 {
        out.push(',');
      }
      out.push_str(turn.get());
    }
    if let Some(tail) = &self.tail {
      if !self.before.is_empty() {
        out.push(',');
      }
      if tail.insert > 0
        && let Some((head_before, head_after)) = tail.head.get().split_at_checked(tail.insert)
      {
        out.push_str(head_before);
        for (idx, block) in tail.blocks.iter().enumerate() {
          if idx > 0 {
            out.push(',');
          }
          out.push_str(block.get());
        }
        out.push_str(head_after);
      } else {
        out.push_str(tail.whole().get());
      }
    }
    out.push(']');
    RawJson(Arc::from(RawValue::from_string(out).unwrap_or_else(|_| raw(&serde_json::Value::Array(Vec::new())))))
  }
}

/// A read-only view of either representation. Only a request for the live turn whole joins its blocks.
#[derive(Clone, Copy)]
pub struct PartsRef<'a> {
  pub(crate) id: &'a str,
  epoch: u64,
  rev: i64,
  pub(crate) head: &'a RawValue,
  turns: Pieces<'a>,
  pub(crate) last: Option<(&'a RawValue, Pieces<'a>)>,
  tail: Option<&'a LiveTail>,
  before_bytes: Option<usize>,
}

impl<'a> From<&'a ViewPartsData> for PartsRef<'a> {
  fn from(p: &'a ViewPartsData) -> Self {
    Self {
      id: &p.id,
      epoch: p.epoch,
      rev: p.rev,
      head: &p.head,
      turns: Pieces::Owned(&p.turns),
      last: p.last.as_ref().map(|l| (&*l.head, Pieces::Owned(&l.blocks))),
      tail: None,
      before_bytes: None,
    }
  }
}

impl<'a> From<&'a ViewStorage> for PartsRef<'a> {
  fn from(p: &'a ViewStorage) -> Self {
    match &p.storage {
      Storage::Owned(data) => Self::from(data.as_ref()),
      Storage::Live { header, turns, .. } => Self {
        id: &p.id,
        epoch: p.epoch,
        rev: p.rev,
        head: header,
        turns: Pieces::Shared(&turns.before),
        last: turns.tail.as_ref().map(|l| (&*l.head, Pieces::Shared(&l.blocks))),
        tail: turns.tail.as_ref(),
        before_bytes: Some(turns.before_bytes),
      },
    }
  }
}

impl<'a> PartsRef<'a> {
  pub(crate) fn len(self) -> usize {
    self.turns.len() + usize::from(self.tail.is_some())
  }

  pub(crate) fn turn(self, i: usize) -> &'a RawValue {
    if i == self.turns.len()
      && let Some(tail) = self.tail
    {
      return tail.whole();
    }
    self.turns.at(i)
  }

  pub(crate) fn turn_bytes(self, i: usize) -> usize {
    if i == self.turns.len()
      && let Some(tail) = self.tail
    {
      return tail.bytes;
    }
    self.turns.at(i).get().len()
  }

  /// Write straight into the view so a whole push needs no intermediate live-turn string.
  pub(crate) fn view_range(self, head: &RawValue, start: usize, cut: Option<&RawValue>) -> Option<Box<RawValue>> {
    let count = self.len().checked_sub(start)?;
    let bytes = match (start, cut, self.before_bytes) {
      (0, None, Some(before)) => before + self.tail.map_or(0, |t| t.bytes),
      _ => (start..self.len())
        .map(|i| {
          if i == start
            && let Some(first) = cut
          {
            first.get().len()
          } else {
            self.turn_bytes(i)
          }
        })
        .sum(),
    };
    splice_with(head, "turns", bytes, count, |out| {
      for i in start..self.len() {
        if i > start {
          out.push(',');
        }
        if i == start
          && let Some(first) = cut
        {
          out.push_str(first.get());
        } else if i == self.turns.len()
          && let Some(tail) = self.tail
        {
          tail.write_to(out);
        } else {
          out.push_str(self.turns.at(i).get());
        }
      }
    })
  }
}

impl ViewPartsData {
  /// Bytes the encoding holds, what a cache of sent views budgets by
  pub fn size(&self) -> usize {
    let last = self.last.as_ref().map_or(0, |l| l.head.get().len() + l.blocks.iter().map(|b| b.get().len()).sum::<usize>());
    self.head.get().len() + self.turns.iter().map(|t| t.get().len()).sum::<usize>() + last
  }
}

#[expect(clippy::expect_used, reason = "only the protocol's own types come here; one that cannot serialize is a bug of the build")]
pub fn raw<T: Serialize + ?Sized>(v: &T) -> Box<RawValue> {
  serde_json::value::to_raw_value(v).expect("serializable")
}

/// Every visible turn encoded on its own: `before` are the turns ahead of `last`; `last`, when an agent turn, is also split
/// into its head and blocks (`blocks` is emptied for the head encoding and handed back before this returns)
pub fn encode_turns(before: &[&Turn], last: Option<&mut Turn>) -> (Vec<Box<RawValue>>, Option<LastTurnParts>) {
  let mut encoded: Vec<Box<RawValue>> = before.iter().map(|t| raw(*t)).collect();
  let Some(t) = last else { return (encoded, None) };
  let Turn::Agent(a) = t else {
    encoded.push(raw(&*t));
    return (encoded, None);
  };
  let blocks: Vec<Box<RawValue>> = a.blocks.iter().map(raw).collect();
  let kept = std::mem::take(&mut a.blocks);
  let head = raw(&*t);
  if let Turn::Agent(a) = t {
    a.blocks = kept;
  }
  // The whole turn is the head with its blocks spliced in, so the live turn (often the largest) is encoded once
  encoded.push(splice_blocks(&head, &blocks).unwrap_or_else(|| raw(&*t)));
  (encoded, Some(LastTurnParts { head, blocks }))
}

/// Mutation watermarks since the last kept encoding so `Reuse::encode_dirty` reuses untouched turns and live-turn
/// blocks in O(1) without deep `PartialEq` or keeping a duplicate `Vec<Turn>` copy in RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyTurns {
  /// Earliest turn index that may have been replaced, rewritten, inserted, or removed (`usize::MAX` = none).
  pub from_turn: usize,
  /// Earliest block index in the live last agent turn that may have been mutated (`usize::MAX` = none).
  pub live_blocks_from: usize,
  /// Whether non-block header fields of the live last agent turn (`stop`, `error`, `activity`, ...) may have changed.
  pub live_head: bool,
}

impl Default for DirtyTurns {
  fn default() -> Self {
    Self::ALL
  }
}

impl DirtyTurns {
  /// Nothing changed since the last encoded view.
  pub const CLEAN: Self = Self { from_turn: usize::MAX, live_blocks_from: usize::MAX, live_head: false };
  /// Conservative full re-encode (initial state, edit/fork/import/replay).
  pub const ALL: Self = Self { from_turn: 0, live_blocks_from: 0, live_head: true };

  pub fn mark_all(&mut self) {
    *self = Self::ALL;
  }

  /// Mark turn `index` and any structural changes from `index` onward as dirty.
  pub fn mark_turn(&mut self, index: usize) {
    self.from_turn = self.from_turn.min(index);
  }

  /// Mark block `block_index` onward of the live last agent turn as dirty (leaving earlier turns and earlier blocks clean).
  pub fn mark_live_block(&mut self, block_index: usize) {
    self.live_blocks_from = self.live_blocks_from.min(block_index);
  }

  /// Mark header fields of the live last agent turn as dirty.
  pub fn mark_live_head(&mut self) {
    self.live_head = true;
  }
}

/// What the last encoding of a session's turns was made of, so the next one encodes only what changed. Every turn, and
/// every block of the live turn, is compared with its copy here and keeps its encoding while equal: a streamed chunk
/// then costs a comparison of the transcript (a fraction of encoding it) plus the blocks that changed, where
/// `encode_turns` alone encodes every turn again on every change. Callers that track mutation watermarks can use
/// `encode_dirty` to skip deep comparisons and avoid storing the duplicate `seen` copy altogether.
#[derive(Default)]
pub struct Reuse {
  /// The turns as they were last encoded, in order; the live turn with its blocks (populated only by value-comparing `encode`)
  seen: Vec<Turn>,
  /// The view those encodings went into (`keep`); None until then, and nothing is reused without it
  parts: Option<ViewParts>,
  /// Standalone turns kept by `keep_turns` (used for subagent transcripts that emit a raw JSON array without a ViewParts header)
  kept_turns: Option<LiveTurns>,
}

// JSON map equality ignores insertion order, which is visible in the raw patch bytes.
fn reusable_block(block: &crate::transcript::AgentBlock) -> bool {
  !matches!(block, crate::transcript::AgentBlock::Question(q) if q.answers.is_some())
}

fn reusable_turn(turn: &Turn) -> bool {
  turn.as_agent().is_none_or(|t| t.blocks.iter().all(reusable_block))
}

impl Reuse {
  /// `encode_turns`, byte for byte, reusing what `keep` was last given
  pub fn encode(&mut self, before: &[Turn], last: Option<&mut Turn>) -> LiveTurns {
    fn put<T>(held: &mut Vec<T>, i: usize, v: T) {
      match held.get_mut(i) {
        Some(slot) => *slot = v,
        None => held.push(v),
      }
    }
    // Taken, so an encoding that is never kept leaves nothing a later one could wrongly reuse
    let prev_parts = self.parts.take();
    let prev_turns = self.kept_turns.take();
    let prev = prev_parts
      .as_ref()
      .and_then(|p| match &p.0.storage {
        Storage::Live { turns, .. } => Some(turns),
        Storage::Owned(_) => None,
      })
      .or(prev_turns.as_ref());
    let n = before.len() + usize::from(last.is_some());
    let mut encoded = Vec::with_capacity(n);
    let mut before_bytes = 0;
    let mut encode_whole = |i: usize, t: &Turn| {
      let same = prev
        .filter(|_| self.seen.get(i) == Some(t) && reusable_turn(t))
        .and_then(|p| p.before.get(i).or_else(|| (i == p.before.len()).then(|| p.tail.as_ref().map(LiveTail::whole)).flatten()));
      let fragment: Arc<RawValue> = match same {
        Some(same) => same.clone(),
        None => {
          put(&mut self.seen, i, t.clone());
          Arc::from(raw(t))
        }
      };
      before_bytes += fragment.get().len();
      encoded.push(fragment);
    };
    for (i, t) in before.iter().enumerate() {
      encode_whole(i, t);
    }
    let i = before.len();
    let Some(t) = last else {
      self.seen.truncate(n);
      return LiveTurns { before: encoded, tail: None, before_bytes };
    };
    let Turn::Agent(a) = t else {
      encode_whole(i, t);
      self.seen.truncate(n);
      return LiveTurns { before: encoded, tail: None, before_bytes };
    };
    // The live turn's blocks have encodings of their own only where the last view had the same turn live
    let live = prev.filter(|p| p.before.len() == i).and_then(|p| p.tail.as_ref());
    let mut seen_blocks = match self.seen.get_mut(i) {
      Some(Turn::Agent(s)) => std::mem::take(&mut s.blocks),
      _ => Vec::new(),
    };
    let mut blocks: Vec<Arc<RawValue>> = Vec::with_capacity(a.blocks.len());
    let mut block_bytes = 0;
    for (j, b) in a.blocks.iter().enumerate() {
      let fragment = match live.and_then(|l| l.blocks.get(j)).filter(|_| seen_blocks.get(j) == Some(b) && reusable_block(b)) {
        Some(same) => same.clone(),
        None => {
          put(&mut seen_blocks, j, b.clone());
          Arc::from(raw(b))
        }
      };
      block_bytes += fragment.get().len();
      blocks.push(fragment);
    }
    seen_blocks.truncate(a.blocks.len());
    // The head, and the copy kept of it, are taken with the blocks out: neither encodes nor clones them again
    let kept = std::mem::take(&mut a.blocks);
    let head = match live.filter(|_| self.seen.get(i) == Some(&*t)) {
      Some(same) => same.head.clone(),
      None => {
        put(&mut self.seen, i, t.clone());
        Arc::from(raw(&*t))
      }
    };
    if let Turn::Agent(a) = t {
      a.blocks = kept;
    }
    if let Some(Turn::Agent(seen)) = self.seen.get_mut(i) {
      seen.blocks = seen_blocks;
    }
    self.seen.truncate(n);
    let split_bytes = head.get().len() + block_bytes;
    let bytes = split_bytes + blocks.len().saturating_sub(1);
    let mark = "\"blocks\":[]";
    let insert = head.get().split_once(mark).filter(|(_, after)| !after.contains(mark)).map(|(before, _)| before.len() + mark.len() - 1);
    let tail = match insert {
      Some(insert) => LiveTail { head, blocks, insert, bytes, split_bytes, whole: OnceLock::new() },
      None => {
        // Preserve serde's spelling when the splice marker is ambiguous.
        let full: Arc<RawValue> = raw(t).into();
        LiveTail { head, blocks, bytes: full.get().len(), insert: 0, split_bytes, whole: OnceLock::from(full) }
      }
    };
    LiveTurns { before: encoded, tail: Some(tail), before_bytes }
  }

  /// `encode_turns`, byte for byte, reusing untouched turns and live-turn blocks in O(1) using caller-maintained
  /// mutation watermarks (`dirty`). Leaves `seen` empty to avoid holding a duplicate transcript in RAM.
  pub fn encode_dirty(&mut self, before: &[Turn], last: Option<&mut Turn>, dirty: DirtyTurns) -> LiveTurns {
    self.seen.clear();
    let prev_parts = self.parts.take();
    let prev_turns = self.kept_turns.take();
    let prev = prev_parts
      .as_ref()
      .and_then(|p| match &p.0.storage {
        Storage::Live { turns, .. } => Some(turns),
        Storage::Owned(_) => None,
      })
      .or(prev_turns.as_ref());
    let n = before.len() + usize::from(last.is_some());
    let mut encoded = Vec::with_capacity(n);
    let mut before_bytes = 0;
    let tail_clean = !dirty.live_head && dirty.live_blocks_from == usize::MAX;
    let mut encode_whole = |i: usize, t: &Turn| {
      let same = prev.filter(|_| i < dirty.from_turn).and_then(|p| {
        p.before.get(i).or_else(|| {
          (i == p.before.len() && tail_clean && t.as_agent().is_some()).then(|| p.tail.as_ref().map(LiveTail::whole)).flatten()
        })
      });
      let fragment: Arc<RawValue> = match same {
        Some(same) => same.clone(),
        None => Arc::from(raw(t)),
      };
      before_bytes += fragment.get().len();
      encoded.push(fragment);
    };
    for (i, t) in before.iter().enumerate() {
      encode_whole(i, t);
    }
    let i = before.len();
    let Some(t) = last else {
      return LiveTurns { before: encoded, tail: None, before_bytes };
    };
    let Turn::Agent(a) = t else {
      encode_whole(i, t);
      return LiveTurns { before: encoded, tail: None, before_bytes };
    };
    let live = prev.filter(|p| p.before.len() == i && i < dirty.from_turn).and_then(|p| p.tail.as_ref());
    let mut blocks: Vec<Arc<RawValue>> = Vec::with_capacity(a.blocks.len());
    let mut block_bytes = 0;
    for (j, b) in a.blocks.iter().enumerate() {
      let fragment = match live.filter(|_| j < dirty.live_blocks_from).and_then(|l| l.blocks.get(j)) {
        Some(same) => same.clone(),
        None => Arc::from(raw(b)),
      };
      block_bytes += fragment.get().len();
      blocks.push(fragment);
    }
    let kept = std::mem::take(&mut a.blocks);
    let head = match live.filter(|_| !dirty.live_head) {
      Some(same) => same.head.clone(),
      None => Arc::from(raw(&*t)),
    };
    if let Turn::Agent(a) = t {
      a.blocks = kept;
    }
    let split_bytes = head.get().len() + block_bytes;
    let bytes = split_bytes + blocks.len().saturating_sub(1);
    let mark = "\"blocks\":[]";
    let insert = head.get().split_once(mark).filter(|(_, after)| !after.contains(mark)).map(|(before, _)| before.len() + mark.len() - 1);
    let tail = match insert {
      Some(insert) => LiveTail { head, blocks, insert, bytes, split_bytes, whole: OnceLock::new() },
      None => {
        let full: Arc<RawValue> = raw(t).into();
        LiveTail { head, blocks, bytes: full.get().len(), insert: 0, split_bytes, whole: OnceLock::from(full) }
      }
    };
    LiveTurns { before: encoded, tail: Some(tail), before_bytes }
  }

  /// The view the last `encode` went into: what the next one reuses
  pub fn keep(&mut self, parts: &ViewParts) {
    self.kept_turns = None;
    self.parts = Some(parts.clone());
  }

  /// Standalone turns from the last `encode` / `encode_dirty`: what the next one reuses (for array-only encodings)
  pub fn keep_turns(&mut self, turns: LiveTurns) {
    self.parts = None;
    self.kept_turns = Some(turns);
  }
}

/// `head` with its `"blocks":[]` replaced by the encoded blocks. Inside a JSON string every quote is escaped, so the marker
/// can only be a key; None when it is not unique (a nested object with an empty `blocks` key), and the caller encodes the turn
fn splice_blocks(head: &RawValue, blocks: &[Box<RawValue>]) -> Option<Box<RawValue>> {
  splice_array(head, "blocks", blocks)
}

/// `head` with its one empty `"<key>":[]` replaced by `items`; None when that key is missing or not unique
pub fn splice_array(head: &RawValue, key: &str, items: &[Box<RawValue>]) -> Option<Box<RawValue>> {
  splice_items(head, key, items.iter().map(AsRef::as_ref), items.iter().map(|b| b.get().len()).sum(), items.len())
}

fn join_json<'a>(out: &mut String, items: impl Iterator<Item = &'a RawValue>) {
  for (i, item) in items.enumerate() {
    if i > 0 {
      out.push(',');
    }
    out.push_str(item.get());
  }
}

pub(crate) fn splice_items<'a>(
  head: &RawValue,
  key: &str,
  items: impl Iterator<Item = &'a RawValue>,
  bytes: usize,
  count: usize,
) -> Option<Box<RawValue>> {
  splice_with(head, key, bytes, count, |out| join_json(out, items))
}

fn splice_with(head: &RawValue, key: &str, bytes: usize, count: usize, write_items: impl FnOnce(&mut String)) -> Option<Box<RawValue>> {
  let mark = format!("\"{key}\":[]");
  let (before, after) = head.get().split_once(&mark)?;
  if after.contains(&mark) {
    return None;
  }
  let mut out = String::with_capacity(head.get().len() + bytes + count.saturating_sub(1));
  out.push_str(before);
  out.push('"');
  out.push_str(key);
  out.push_str("\":[");
  write_items(&mut out);
  out.push(']');
  out.push_str(after);
  RawValue::from_string(out).ok()
}

/// The whole view, falling back to a structured merge if another key in the head is also named turns.
pub fn whole_view<'a>(parts: impl Into<PartsRef<'a>>) -> RawJson {
  let p = parts.into();
  let whole = p.view_range(p.head, 0, None).or_else(|| {
    let mut v: serde_json::Value = serde_json::from_str(p.head.get()).ok()?;
    let turns: Result<Vec<serde_json::Value>, _> = (0..p.len()).map(|i| serde_json::from_str(p.turn(i).get())).collect();
    v.as_object_mut()?.insert("turns".to_owned(), serde_json::Value::Array(turns.ok()?));
    serde_json::value::to_raw_value(&v).ok()
  });
  RawJson(Arc::from(whole.unwrap_or_else(|| p.head.to_owned())))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PatchRef<'a> {
  pub(crate) id: &'a str,
  pub(crate) base: i64,
  pub(crate) view: &'a RawValue,
  pub(crate) keep: usize,
  pub(crate) turns: Vec<&'a RawValue>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) keep_blocks: Option<usize>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) blocks: Option<Vec<&'a RawValue>>,
}

pub fn common_prefix(a: &[Box<RawValue>], b: &[Box<RawValue>]) -> usize {
  Pieces::Owned(a).common(Pieces::Owned(b))
}

/// The patch that turns the viewer's previous revision into the next one.
pub fn session_patch<'a>(prev: impl Into<PartsRef<'a>>, next: impl Into<PartsRef<'a>>) -> Option<RawJson> {
  diff(prev.into(), next.into()).map(|patch| RawJson::new(&patch))
}

pub(crate) fn diff<'a>(prev: PartsRef<'a>, next: PartsRef<'a>) -> Option<PatchRef<'a>> {
  if prev.id != next.id || prev.epoch != next.epoch {
    return None;
  }
  let mut keep = prev.turns.common(next.turns);
  let mut keep_blocks = None;
  let mut blocks = None;
  if keep + 1 == next.len()
    && keep + 1 == prev.len()
    && let (Some((ph, pb)), Some((nh, nb))) = (prev.last, next.last)
  {
    let kb = pb.common(nb);
    // Two local tails have canonical, identical splices exactly when their heads and blocks match.
    let equal = if prev.tail.is_some() && next.tail.is_some() {
      kb == pb.len() && kb == nb.len() && same_raw(ph, nh)
    } else {
      same_raw(prev.turn(keep), next.turn(keep))
    };
    if equal {
      keep += 1;
    } else if kb > 0 {
      keep_blocks = Some(kb);
      blocks = Some((kb..nb.len()).map(|i| nb.at(i)).collect());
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
  Some(PatchRef { id: next.id, base: prev.rev, view: next.head, keep, turns, keep_blocks, blocks })
}

/// Sessions whose last sent view a page keeps (`packages/shared/sessionPatch.ts` `VIEW_CACHE_ENTRIES` keeps at least as many):
/// switching back to one of them is sent as a patch against that view instead of the whole transcript again
pub const SENT_VIEWS_MAX: usize = 12;
/// Encoded bytes the kept views may hold per page; the view on screen stays even when it alone is larger
pub const SENT_VIEWS_BUDGET: usize = 64 << 20;

/// How one view goes to a page
pub enum Delivery {
  /// Older than the view on screen in the same epoch (two flushes racing, a batch after a resync): nothing to send. A view
  /// of another epoch (the session reopened, or moved to another engine and followed from here) is never stale: its revs
  /// count on their own line, often below the old one (a follower's start at -2^40)
  Stale,
  Whole,
  Patch(RawJson),
  /// Only for a page that takes windowed views: the view from its tail on, in place of the whole one
  Window(RawJson),
}

/// One session's last view sent to a page
struct Kept {
  view: ViewParts,
  /// The encoding's size
  size: usize,
  /// Where the page's copy starts (`session_window.rs`); the whole view unless the page takes windows
  at: Earlier,
}

/// What a page holds, as far as patches go: the view on screen and the last view sent of each recent session. Kept in step
/// with the page's own cache by sending through it in order; a page that cannot apply a patch asks for the whole view
/// (`forget` then makes the next one whole)
#[derive(Default)]
pub struct SentViews {
  /// The view on screen; None after anything without parts replaced it (a page that does not patch)
  current: Option<ViewParts>,
  /// Least recently sent first
  kept: Vec<Kept>,
  bytes: usize,
  /// Cold session ids evicted since the caller last drained them to attach onto an outgoing delivery.
  evicted: Vec<String>,
}

impl SentViews {
  /// The page starts over (init): it holds nothing
  pub fn clear(&mut self) {
    *self = SentViews::default();
  }

  /// The page could not apply a patch for `id`: whatever it holds of that session is unknown
  pub fn forget(&mut self, id: &str) {
    if self.current.as_ref().is_some_and(|c| c.0.id == id) {
      self.current = None;
    }
    if let Some(i) = self.kept.iter().position(|k| k.view.0.id == id) {
      self.bytes -= self.kept.remove(i).size;
    }
  }

  /// Record that `next` goes to the page and say how: a patch against the last view of that session the page was sent,
  /// or the whole view. None is a view with nothing to patch against (no parts), which replaces the one on screen
  pub fn deliver(&mut self, next: Option<&ViewParts>) -> Delivery {
    let Some(next) = next else {
      self.current = None;
      return Delivery::Whole;
    };
    if self.stale(next) {
      return Delivery::Stale;
    }
    let patch = self.kept.iter().find(|k| k.view.0.id == next.0.id).and_then(|prev| session_patch(&prev.view.0, &next.0));
    self.record(next, Earlier::default());
    patch.map_or(Delivery::Whole, Delivery::Patch)
  }

  /// `deliver` for a page that takes windowed views: a patch counted inside the window the page holds, else the view
  /// opened at its tail again (`Whole` when that is all of it)
  pub fn deliver_window(&mut self, next: &ViewParts, budget: usize) -> Delivery {
    if self.stale(next) {
      return Delivery::Stale;
    }
    let patch = self.kept.iter().find(|k| k.view.0.id == next.0.id).and_then(|prev| Some((window_patch(&prev.view.0, &next.0, prev.at, budget)?, prev.at)));
    if let Some((patch, at)) = patch {
      self.record(next, at);
      return Delivery::Patch(patch);
    }
    let at = session_window::open(&next.0, budget);
    match (!at.is_whole()).then(|| session_window::window_view(&next.0, at)).flatten() {
      Some(view) => {
        self.record(next, at);
        Delivery::Window(view)
      }
      None => {
        self.record(next, Earlier::default());
        Delivery::Whole
      }
    }
  }

  /// The part right ahead of what the page holds of `id`, as `sessionEarlier` carries it, and the page's window moved
  /// over it. None when the page holds no view of that session, or all of it
  pub fn earlier(&mut self, id: &str, budget: usize) -> Option<RawJson> {
    let kept = self.kept.iter_mut().find(|k| k.view.0.id == id)?;
    if kept.at.is_whole() {
      return None;
    }
    let chunk = session_window::earlier_chunk(&kept.view.0, kept.at, budget)?;
    let json = session_window::chunk_json(id, kept.at, &chunk);
    kept.at = chunk.earlier;
    Some(json)
  }

  /// The page was sent a view of `id` it may still hold
  pub fn holds(&self, id: &str) -> bool {
    self.kept.iter().any(|k| k.view.0.id == id)
  }

  /// Where the page's copy of `id` starts
  pub fn window_of(&self, id: &str) -> Option<Earlier> {
    self.kept.iter().find(|k| k.view.0.id == id).map(|k| k.at)
  }

  /// Cold session ids evicted by the latest delivery, so the page drops copies the host can no longer patch.
  pub fn take_evicted(&mut self) -> Vec<String> {
    std::mem::take(&mut self.evicted)
  }

  fn stale(&self, next: &ViewParts) -> bool {
    self.current.as_ref().is_some_and(|cur| cur.0.id == next.0.id && cur.0.epoch == next.0.epoch && next.0.rev < cur.0.rev)
  }

  fn record(&mut self, next: &ViewParts, at: Earlier) {
    self.forget(&next.0.id);
    let size = next.0.size();
    self.kept.push(Kept { view: next.clone(), size, at });
    self.bytes += size;
    self.current = Some(next.clone());
    // The oldest go first; the one just sent stays even alone over budget, it is what the next push patches against
    while self.kept.len() > 1 && (self.kept.len() > SENT_VIEWS_MAX || self.bytes > SENT_VIEWS_BUDGET) {
      let dropped = self.kept.remove(0);
      self.bytes -= dropped.size;
      self.evicted.push(dropped.view.0.id.clone());
    }
  }

  #[cfg(test)]
  fn kept_ids(&self) -> Vec<&str> {
    self.kept.iter().map(|k| k.view.0.id.as_str()).collect()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::{Value, json};

  fn turn(v: Value) -> Turn {
    serde_json::from_value(v).unwrap()
  }

  fn parts(rev: i64, mut turns: Vec<Turn>) -> ViewPartsData {
    let mut last = turns.pop();
    let before: Vec<&Turn> = turns.iter().collect();
    let (turns, last) = encode_turns(&before, last.as_mut());
    ViewPartsData { id: "s".into(), epoch: 1, rev, head: raw(&json!({ "id": "s", "rev": rev, "turns": [] })), turns, last }
  }

  fn user(id: &str) -> Turn {
    turn(json!({ "role": "user", "id": id, "text": id }))
  }

  fn agent(texts: &[&str]) -> Turn {
    turn(json!({ "role": "agent", "blocks": texts.iter().map(|t| json!({ "type": "text", "markdown": t })).collect::<Vec<_>>() }))
  }

  fn value(r: &RawJson) -> Value {
    serde_json::from_str(r.get()).unwrap()
  }

  #[test]
  fn every_turn_is_encoded_and_the_last_agent_turn_also_block_by_block() {
    let p = parts(3, vec![user("u1"), agent(&["a", "b"])]);
    assert_eq!(p.turns.len(), 2);
    let whole: Value = serde_json::from_str(p.turns[1].get()).unwrap();
    assert_eq!(whole["blocks"][1]["markdown"], "b");
    let last = p.last.as_ref().unwrap();
    assert_eq!(serde_json::from_str::<Value>(last.head.get()).unwrap(), json!({ "role": "agent", "blocks": [] }));
    assert_eq!(last.blocks.len(), 2);
    assert!(parts(1, vec![agent(&["a"]), user("u2")]).last.is_none());
  }

  #[test]
  fn the_spliced_last_turn_is_the_turn_as_serde_writes_it() {
    // a block whose text holds the marker, and an empty turn
    for t in [agent(&["a", "\"blocks\":[]", "c"]), agent(&[])] {
      let expected = raw(&t).get().to_owned();
      let mut last = t.clone();
      let (turns, _) = encode_turns(&[], Some(&mut last));
      assert_eq!(turns[0].get(), expected);
      assert_eq!(last, t);
    }
  }

  #[test]
  fn a_streamed_chunk_carries_only_the_changed_blocks_of_the_last_turn() {
    let prev = parts(1, vec![user("u1"), agent(&["a"]), user("u2"), agent(&["x", "y"])]);
    let next = parts(2, vec![user("u1"), agent(&["a"]), user("u2"), agent(&["x", "yz"])]);
    let p = value(&session_patch(&prev, &next).unwrap());
    assert_eq!((p["base"].clone(), p["keep"].clone(), p["keepBlocks"].clone()), (json!(1), json!(3), json!(1)));
    assert_eq!(p["turns"], json!([{ "role": "agent", "blocks": [] }]));
    assert_eq!(p["blocks"], json!([{ "type": "text", "markdown": "yz" }]));
    assert_eq!(p["view"]["rev"], 2);
  }

  #[test]
  fn a_new_turn_is_sent_whole_after_the_kept_ones() {
    let prev = parts(1, vec![user("u1"), agent(&["a"])]);
    let next = parts(2, vec![user("u1"), agent(&["a"]), user("u2")]);
    let p = value(&session_patch(&prev, &next).unwrap());
    assert_eq!(p["keep"], 2);
    assert_eq!(p["turns"], json!([{ "role": "user", "id": "u2", "text": "u2" }]));
    assert!(p.get("keepBlocks").is_none());
    // dropped turns (a retry) shrink the list from `keep`
    let p = value(&session_patch(&next, &parts(3, vec![user("u1")])).unwrap());
    assert_eq!((p["keep"].clone(), p["turns"].clone()), (json!(1), json!([])));
  }

  fn sent(id: &str, epoch: u64, rev: i64, turns: Vec<Turn>) -> ViewParts {
    let mut p = parts(rev, turns);
    p.id = id.into();
    p.epoch = epoch;
    ViewParts(std::sync::Arc::new(p))
  }

  fn kind(d: &Delivery) -> &'static str {
    match d {
      Delivery::Stale => "stale",
      Delivery::Whole => "whole",
      Delivery::Patch(_) => "patch",
      Delivery::Window(_) => "window",
    }
  }

  #[test]
  fn switching_back_to_a_kept_session_is_a_patch_against_its_last_sent_view() {
    let mut v = SentViews::default();
    let long = vec![user("u1"), agent(&["a", "b"])];
    assert_eq!(kind(&v.deliver(Some(&sent("a", 1, 1, long.clone())))), "whole");
    assert_eq!(kind(&v.deliver(Some(&sent("b", 2, 1, vec![user("x")])))), "whole");
    // back to a: only what changed since the page last saw it
    let d = v.deliver(Some(&sent("a", 1, 2, long.clone())));
    let Delivery::Patch(p) = &d else { panic!("expected a patch, got {}", kind(&d)) };
    let p = value(p);
    assert_eq!((p["base"].clone(), p["keep"].clone(), p["turns"].clone()), (json!(1), json!(2), json!([])));
    // a reopened instance (another epoch) is sent whole even at a lower rev: it is not the view on screen
    assert_eq!(kind(&v.deliver(Some(&sent("b", 3, 0, vec![user("x")])))), "whole");
    // the view on screen never goes back to an older rev
    assert_eq!(kind(&v.deliver(Some(&sent("b", 3, -1, vec![user("x")])))), "stale");
  }

  #[test]
  fn the_view_on_screen_moving_to_another_epoch_is_sent_whole_even_at_a_lower_rev() {
    let mut v = SentViews::default();
    let turns = vec![user("u1"), agent(&["a"])];
    assert_eq!(kind(&v.deliver(Some(&sent("s", 1, 50, turns.clone())))), "whole");
    // another engine took the session over: this engine now shows a follower view whose revs start far below 0
    let follower = -(1_i64 << 40);
    assert_eq!(kind(&v.deliver(Some(&sent("s", 2, follower, turns.clone())))), "whole");
    // and patches from there on, within its own epoch
    assert_eq!(kind(&v.deliver(Some(&sent("s", 2, follower + 1, turns.clone())))), "patch");
    assert_eq!(kind(&v.deliver(Some(&sent("s", 2, follower, turns)))), "stale");
  }

  #[test]
  fn kept_views_are_bounded_by_count_and_bytes_but_the_view_on_screen_stays() {
    let mut v = SentViews::default();
    for i in 0..SENT_VIEWS_MAX + 2 {
      v.deliver(Some(&sent(&format!("s{i}"), i as u64, 1, vec![user("u")])));
    }
    assert_eq!(v.kept_ids().len(), SENT_VIEWS_MAX);
    assert_eq!(v.kept_ids()[0], "s2");
    assert_eq!(v.take_evicted(), vec!["s0", "s1"]);
    let huge = "x".repeat(SENT_VIEWS_BUDGET + 1);
    v.deliver(Some(&sent("big", 99, 1, vec![agent(&[huge.as_str()])])));
    assert_eq!(v.kept_ids(), vec!["big"]);
    assert_eq!(v.take_evicted().len(), SENT_VIEWS_MAX);
    assert!(v.take_evicted().is_empty());
    // forget (a failed patch on the page) makes the next view of that session whole
    v.forget("big");
    assert_eq!(kind(&v.deliver(Some(&sent("big", 99, 2, vec![agent(&[huge.as_str()])])))), "whole");
    // a view without parts replaces the one on screen but keeps the rest
    v.deliver(Some(&sent("s9", 9, 1, vec![user("u")])));
    assert_eq!(kind(&v.deliver(None)), "whole");
    assert_eq!(kind(&v.deliver(Some(&sent("s9", 9, 2, vec![user("u")])))), "patch");
  }

  #[test]
  fn a_windowed_page_gets_the_tail_then_patches_and_chunks_in_step() {
    let mut v = SentViews::default();
    let long = "x".repeat(200);
    let turns = |last: &str| vec![user("u1"), agent(&[&long]), user("u2"), agent(&[&long]), user("u3"), agent(&["a", last])];
    let d = v.deliver_window(&sent("s", 1, 1, turns("b")), 300);
    let Delivery::Window(w) = &d else { panic!("expected a window, got {}", kind(&d)) };
    let w = value(w);
    let at = w["earlier"]["turns"].as_u64().unwrap();
    assert!(at >= 3);
    // the streamed tail patches inside the window
    let d = v.deliver_window(&sent("s", 1, 2, turns("bc")), 300);
    let Delivery::Patch(p) = &d else { panic!("expected a patch, got {}", kind(&d)) };
    let p = value(p);
    assert_eq!(p["keep"].as_u64().unwrap(), 5 - at);
    assert_eq!(p["view"]["earlier"]["turns"].as_u64().unwrap(), at);
    // the page asks for more: the window moves, and the next patch counts from there
    let c = value(&v.earlier("s", 300).unwrap());
    assert_eq!(c["from"]["turns"].as_u64().unwrap(), at);
    let moved = c.get("earlier").map_or(0, |e| e["turns"].as_u64().unwrap());
    assert!(moved < at);
    let d = v.deliver_window(&sent("s", 1, 3, turns("bcd")), 300);
    let Delivery::Patch(p) = &d else { panic!("expected a patch, got {}", kind(&d)) };
    assert_eq!(value(p)["keep"].as_u64().unwrap(), 5 - moved);
    // a page that lost its copy starts at the tail again; a short view is whole, with nothing earlier to ask for
    v.forget("s");
    assert_eq!(kind(&v.deliver_window(&sent("s", 1, 4, turns("bcd")), 300)), "window");
    assert_eq!(kind(&v.deliver_window(&sent("t", 2, 1, vec![user("u")]), 300)), "whole");
    assert!(v.earlier("t", 300).is_none());
    assert!(v.earlier("unknown", 300).is_none());
  }

  /// One view through `Reuse`, checked against `encode_turns` byte for byte
  fn reused(r: &mut Reuse, rev: i64, turns: &[Turn]) {
    let fresh = parts(rev, turns.to_vec());
    let mut owned = turns.to_vec();
    let mut last = owned.pop();
    let live = r.encode(&owned, last.as_mut());
    let parts = live.view("s".into(), 1, rev, fresh.head.clone());
    assert_eq!(last.as_ref(), turns.last(), "the live turn gets its blocks back");
    assert_eq!(whole_view(&parts.0).get(), whole_view(&fresh).get());
    assert_eq!(parts.0.size, fresh.size());
    let split = PartsRef::from(&parts.0).last.map(|(h, blocks)| (h.get(), blocks.iter().map(RawValue::get).collect::<Vec<_>>()));
    let expected = fresh.last.as_ref().map(|l| (l.head.get(), l.blocks.iter().map(|b| b.get()).collect::<Vec<_>>()));
    assert_eq!(split, expected);
    assert_eq!(r.seen, turns);
    r.keep(&parts);
  }

  #[test]
  fn reused_encodings_are_what_a_fresh_encoding_gives() {
    let mut r = Reuse::default();
    let mut turns = vec![user("u1"), agent(&["a", "b"])];
    reused(&mut r, 1, &turns);
    // a streamed chunk, then a new block
    turns[1] = agent(&["a", "bc"]);
    reused(&mut r, 2, &turns);
    turns[1] = agent(&["a", "bc", "d"]);
    reused(&mut r, 3, &turns);
    // the live turn ends and a prompt follows: it is now a turn ahead
    turns.push(user("u2"));
    reused(&mut r, 4, &turns);
    turns.push(agent(&["x"]));
    reused(&mut r, 5, &turns);
    // an earlier turn rewritten in place, the live one growing
    turns[1] = agent(&["a", "rewritten", "d"]);
    turns[3] = agent(&["x", "y"]);
    reused(&mut r, 6, &turns);
    // a block of the live turn changed ahead of the others, and one dropped
    turns[3] = agent(&["x2", "y"]);
    reused(&mut r, 7, &turns);
    turns[3] = agent(&["x2"]);
    reused(&mut r, 8, &turns);
    // turns dropped (a retry), then the transcript ending on a user turn, then empty
    turns.truncate(3);
    reused(&mut r, 9, &turns);
    turns.truncate(2);
    reused(&mut r, 10, &turns);
    turns[1] = agent(&[]);
    reused(&mut r, 11, &turns);
    reused(&mut r, 12, &[]);
    reused(&mut r, 13, &[agent(&["only"])]);
    // a block whose text holds the splice marker, then nothing changed at all
    reused(&mut r, 14, &[agent(&["only", "\"blocks\":[]"])]);
    reused(&mut r, 15, &[agent(&["only", "\"blocks\":[]"])]);
    // another conversation in the same place: a user turn where the live agent turn was
    reused(&mut r, 16, &[user("z1"), user("z2")]);
    reused(&mut r, 17, &[user("z1"), agent(&["q"]), user("z2")]);
  }

  #[test]
  fn shared_views_and_patches_match_the_wire_across_splices_and_rewinds() {
    use crate::protocol::ViewJson;
    let mut reuse = Reuse::default();
    let mut previous = None;
    for (rev, mut turns, keep, kb) in [
      (1, vec![user("u"), agent(&["first", "a"])], 0, None),
      (2, vec![user("u"), agent(&["first", "ab"])], 1, Some(1)),
      (3, vec![user("u"), agent(&["first", "ab", "c"])], 1, Some(2)),
      (4, vec![user("u"), agent(&["first", "ab", "c"]), user("v")], 2, None),
      (5, vec![user("u"), agent(&["first", "ab", "c"])], 2, None),
      (6, vec![user("u"), agent(&["rewritten", "ab", "c"])], 1, None),
      (7, vec![], 0, None),
    ] {
      let eager = parts(rev, turns.clone());
      let mut tail = turns.pop();
      let snap = reuse.encode(&turns, tail.as_mut()).view("s".into(), 1, rev, eager.head.clone());
      if let Some(prev) = &previous {
        let expected = PatchRef {
          id: "s",
          base: rev - 1,
          view: &eager.head,
          keep,
          keep_blocks: kb,
          turns: match kb {
            Some(_) => vec![&*eager.last.as_ref().unwrap().head],
            None => eager.turns[keep..].iter().map(AsRef::as_ref).collect(),
          },
          blocks: kb.map(|k| eager.last.as_ref().unwrap().blocks[k..].iter().map(AsRef::as_ref).collect()),
        };
        let want = serde_json::to_string(&expected).unwrap();
        let prev: &ViewParts = prev;
        assert_eq!(session_patch(&prev.0, &snap.0).unwrap().get(), want);
        if kb.is_some() {
          let tail = PartsRef::from(&snap.0).tail.unwrap();
          assert!(tail.whole.get().is_none());
          let at = session_window::open(&snap.0, 1);
          assert_eq!(session_window::window_view(&snap.0, at).unwrap().get(), session_window::window_view(&eager, at).unwrap().get());
          assert!(tail.whole.get().is_none(), "a cut tail also needs no whole turn");
          let prior = PartsRef::from(&prev.0);
          assert!(std::ptr::eq(prior.turn(0), PartsRef::from(&snap.0).turn(0)));
          assert!(Arc::ptr_eq(&prior.tail.unwrap().blocks[0], &tail.blocks[0]));
          assert!(Arc::ptr_eq(&prior.tail.unwrap().head, &tail.head));
        }
      }
      let expected =
        serde_json::to_string(&json!({ "id": "s", "rev": rev, "turns": turns.iter().chain(tail.as_ref()).collect::<Vec<_>>() })).unwrap();
      assert_eq!(serde_json::to_string(&ViewJson::of(snap.clone())).unwrap(), expected);
      assert_eq!(snap.0.size, eager.size());
      reuse.keep(&snap);
      previous = Some(snap);
    }
  }

  #[test]
  fn an_encoding_never_kept_is_not_reused() {
    let mut r = Reuse::default();
    let turns = vec![user("u1"), agent(&["a"])];
    reused(&mut r, 1, &turns);
    // encoded but dropped: the copies moved on while no view holds their encodings
    let mut owned = vec![user("u1"), agent(&["a", "b"])];
    let mut last = owned.pop();
    r.encode(&owned, last.as_mut());
    assert!(r.parts.is_none());
    reused(&mut r, 3, &[user("u1"), agent(&["a", "b"])]);
  }

  #[test]
  fn another_session_or_nothing_in_common_is_not_patched() {
    let prev = parts(1, vec![user("u1")]);
    let mut other = parts(2, vec![user("u1")]);
    other.id = "t".into();
    assert!(session_patch(&prev, &other).is_none());
    // the same session reopened (a new instance) counts its revs again: never patched across
    let mut reopened = parts(2, vec![user("u1")]);
    reopened.epoch = 2;
    assert!(session_patch(&prev, &reopened).is_none());
    assert!(session_patch(&prev, &parts(2, vec![user("u9")])).is_none());
    // an unchanged transcript still patches (controls, usage …), with no turns at all
    let p = value(&session_patch(&prev, &parts(2, vec![user("u1")])).unwrap());
    assert_eq!((p["keep"].clone(), p["turns"].clone()), (json!(1), json!([])));
  }

  #[test]
  fn encode_dirty_matches_fresh_encoding_byte_for_byte_across_mutations() {
    let mut r = Reuse::default();
    let mut turns = vec![user("u1"), agent(&["a", "b"])];
    let check = |r: &mut Reuse, rev: i64, turns: &[Turn], dirty: DirtyTurns| -> ViewParts {
      let fresh = parts(rev, turns.to_vec());
      let mut owned = turns.to_vec();
      let mut last = owned.pop();
      let live = r.encode_dirty(&owned, last.as_mut(), dirty);
      let array_raw = live.to_array_raw();
      assert_eq!(array_raw.get(), serde_json::to_string(turns).unwrap());
      let snap = live.view("s".into(), 1, rev, fresh.head.clone());
      assert_eq!(last.as_ref(), turns.last());
      assert_eq!(whole_view(&snap.0).get(), whole_view(&fresh).get());
      assert_eq!(snap.0.size, fresh.size());
      let split = PartsRef::from(&snap.0).last.map(|(h, blocks)| (h.get(), blocks.iter().map(RawValue::get).collect::<Vec<_>>()));
      let expected = fresh.last.as_ref().map(|l| (l.head.get(), l.blocks.iter().map(|b| b.get()).collect::<Vec<_>>()));
      assert_eq!(split, expected);
      assert!(r.seen.is_empty());
      r.keep(&snap);
      snap
    };

    // Initial full encode
    let v1 = check(&mut r, 1, &turns, DirtyTurns::ALL);
    // Streamed text chunk on last block only -> earlier turn & block 0 reused by pointer
    turns[1] = agent(&["a", "bc"]);
    let mut d = DirtyTurns::CLEAN;
    d.mark_live_block(1);
    let v2 = check(&mut r, 2, &turns, d);
    assert!(std::ptr::eq(PartsRef::from(&v1.0).turn(0), PartsRef::from(&v2.0).turn(0)));
    assert!(Arc::ptr_eq(&PartsRef::from(&v1.0).tail.unwrap().blocks[0], &PartsRef::from(&v2.0).tail.unwrap().blocks[0]));
    assert!(Arc::ptr_eq(&PartsRef::from(&v1.0).tail.unwrap().head, &PartsRef::from(&v2.0).tail.unwrap().head));

    // Clean re-encode (head-only metadata change)
    let v3 = check(&mut r, 3, &turns, DirtyTurns::CLEAN);
    assert!(Arc::ptr_eq(&PartsRef::from(&v2.0).tail.unwrap().blocks[1], &PartsRef::from(&v3.0).tail.unwrap().blocks[1]));

    // Live turn modified + new user turn appended before next encode: old tail must NOT be blindly reused
    turns[1] = agent(&["a", "bcd"]);
    turns.push(user("u2"));
    let mut d = DirtyTurns::CLEAN;
    d.mark_live_block(1);
    d.mark_turn(2);
    check(&mut r, 4, &turns, d);

    // Untouched tail followed by new agent turn: previous user turn reused, new agent turn encoded
    turns.push(agent(&["x"]));
    let mut d = DirtyTurns::CLEAN;
    d.mark_turn(3);
    check(&mut r, 5, &turns, d);

    // Historical turn rewritten in place + live turn grown
    turns[1] = agent(&["rewritten"]);
    turns[3] = agent(&["x", "y"]);
    let mut d = DirtyTurns::CLEAN;
    d.mark_turn(1);
    d.mark_live_block(1);
    check(&mut r, 6, &turns, d);

    // Truncation / retry
    turns.truncate(2);
    let mut d = DirtyTurns::CLEAN;
    d.mark_turn(2);
    check(&mut r, 7, &turns, d);

    // Empty transcript
    check(&mut r, 8, &[], DirtyTurns::ALL);
  }
}
