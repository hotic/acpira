//! The persisted session record: view fields plus what resuming needs

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use acpira_shared::model_shapes::session_model;
use acpira_shared::session_patch::DirtyTurns;
use acpira_shared::subagents::SubagentRecord;
use acpira_shared::transcript::{
  AgentBlock, AgentId, SessionControls, SessionGoal, SessionSummary, SlashCommand, ToolContent, Turn, Usage, completed_at,
};

/// 16-byte blake3 prefix used by the row store (`db/body.rs`) to detect changed rows without rehashing unchanged parts.
pub type RowHash = [u8; 16];

pub(crate) fn row_hash(raw: &[u8]) -> RowHash {
  let mut out = [0; 16];
  out.copy_from_slice(&blake3::hash(raw).as_bytes()[..16]);
  out
}

fn is_false(v: &bool) -> bool {
  !*v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkedFrom {
  pub session_id: String,
  #[serde(deserialize_with = "acpira_shared::num::lenient_i64")]
  pub turn_index: i64,
  /// The source's agent when the fork moved to another one (absent: same agent, and every record written before)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub agent: Option<AgentId>,
  /// The source's model as shown when it was forked, for the cross-agent handoff (the fork no longer has its controls)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
  /// Root session id when created as a single-level sub-branch under it in the list (absent for sibling and legacy forks)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub branch_of: Option<String>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub side_chat: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedFrom {
  pub session_id: String,
}

/// The machine that drives a session whose record this is a copy of (`remote::host_store`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyOf {
  /// Its machine id (`remote::helper::machine_id`)
  pub machine: String,
  /// Its name, for the note a copy shows
  #[serde(default)]
  pub name: String,
  /// It had work in flight on the session when it sent this copy: the host keeps the copy read-only until a later
  /// copy says otherwise or the user takes the session over
  #[serde(default, skip_serializing_if = "is_false")]
  pub running: bool,
}

/// Position of a branch's runtime block in agy's model input. Never store a prompt, path or request body here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyAnchor {
  pub session_id: String,
  pub index: usize,
  pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
  pub id: String,
  pub agent: AgentId,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub account_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub acp_session_id: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub agy_anchors: Vec<AgyAnchor>,
  pub cwd: String,
  #[serde(default)]
  pub title: String,
  /// The user renamed the session: the agent's own titles are ignored from then on, since an adapter re-announces
  /// the title it keeps (claude-agent-acp after every restart)
  #[serde(default, skip_serializing_if = "is_false")]
  pub renamed: bool,
  #[serde(default)]
  pub created_at: String,
  pub updated_at: String,
  pub turns: Vec<Turn>,
  #[serde(default)]
  pub controls: SessionControls,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub usage: Option<Usage>,
  #[serde(default)]
  pub commands: Vec<SlashCommand>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pinned: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub archived: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub category: Option<String>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub history_pending: bool,
  /// A native fork skipped JSON history replay; its first prompt still carries a one-shot lineage pointer so the peer
  /// knows its own session id and parent/root ancestry without touching the cached prefix.
  #[serde(default, skip_serializing_if = "is_false")]
  pub lineage_pending: bool,
  /// Some recorded turns reached the native peer only as clipped handoff context; self-read must stay available.
  #[serde(default, skip_serializing_if = "is_false")]
  pub history_context: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub forked_from: Option<ForkedFrom>,
  #[serde(default, skip_serializing_if = "is_false")]
  pub import_pending: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub imported_from: Option<ImportedFrom>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub subagents: Option<Vec<SubagentRecord>>,
  /// The agent's goal when the record was written (`vendors::goal`); the agent's own snapshot replaces it once connected
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub goal: Option<SessionGoal>,
  /// A session another machine drives in a folder of this one: followed passively until a local execution takes over.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub copy_of: Option<CopyOf>,
  /// The `clientId`s of the latest actions a paired device drove the session with (`AcpSession::claim_client_id`),
  /// kept so an engine that opens the session after another one exited still runs a resent action once
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub client_ids: Vec<String>,
  /// What the user picked in plugin command buttons' menus, by command name (`CommandDef::menu_picks`)
  #[serde(default, skip_serializing_if = "PluginMenus::is_empty")]
  pub plugin_menus: PluginMenus,
  /// The machine whose built-in agent settings the session reads (`AcpSession::settings_from`): the one that sent its
  /// last turn over SSH; absent, this machine's own
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub settings_from: Option<String>,
}

/// Menu picks by command name, each a map of group name or toggle id to the pick
pub type PluginMenus = std::collections::BTreeMap<String, serde_json::Map<String, serde_json::Value>>;

impl SessionRecord {
  /// Records written before `TurnUsage::fold_cache_into_input` carry the vendor's own `input` semantics; folding on
  /// load is idempotent, so already folded turns stay as they are
  pub fn fold_turn_usage(&mut self) {
    for turn in &mut self.turns {
      if let Turn::Agent(a) = turn
        && let Some(u) = a.usage.as_mut()
      {
        u.fold_cache_into_input();
      }
    }
  }

  pub fn summary(&self) -> SessionSummary {
    SessionSummary {
      id: self.id.clone(),
      title: self.title.clone(),
      agent: self.agent.clone(),
      account_id: self.account_id.clone(),
      acp_session_id: self.acp_session_id.clone(),
      cwd: self.cwd.clone(),
      updated_at: self.updated_at.clone(),
      created_at: Some(self.created_at.clone()).filter(|c| !c.is_empty()),
      pinned: self.pinned,
      archived: self.archived,
      category: self.category.clone(),
      branch_of: self.forked_from.as_ref().and_then(|f| f.branch_of.clone()),
      side_chat_of: self.forked_from.as_ref().filter(|f| f.side_chat).map(|f| f.session_id.clone()),
      state: None,
      unread: None,
      question: None,
      wake_at: None,
      completed_at: completed_at(self.turns.iter()),
      model: session_model(&self.controls),
      live: None,
      remote_run: None,
      remote_side_chat: None,
    }
  }
}

/// One turn in the pieces the row store keeps: a user turn whole, an agent turn as its head (`blocks` emptied) and each
/// block on its own, so a streaming reply rewrites only the blocks that changed. Precomputed row hashes let `db/body.rs`
/// skip unchanged rows in O(1) without rehashing megabytes of JSON on every periodic save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnPart {
  pub head: Vec<u8>,
  pub head_hash: RowHash,
  pub blocks: Vec<Arc<[u8]>>,
  pub block_hashes: Vec<RowHash>,
}

/// One subagent: its record without turns, and the turns unless the caller already holds them (`stamp` unchanged)
pub struct SubagentPart {
  pub id: String,
  /// Changes whenever the subagent's transcript may have; 0 never matches a stored one
  pub stamp: u64,
  pub head: Vec<u8>,
  pub turns: Option<Vec<TurnPart>>,
}

/// A record serialized piecewise for the row store (`store/db/body.rs`)
pub struct RecordParts {
  pub summary: SessionSummary,
  /// The record with `turns` (and `subagents`, when it has any) emptied
  pub head: Vec<u8>,
  pub turns: Vec<Arc<TurnPart>>,
  pub subagents: Vec<SubagentPart>,
}

/// Encode turns one by one. An agent turn's blocks are taken out for its head encoding and handed back, so nothing is
/// cloned; a value that cannot serialize comes back empty and the row store refuses the save
pub fn turn_parts(turns: &mut [Turn]) -> Vec<TurnPart> {
  turns.iter_mut().map(TurnPart::encode).collect()
}

impl TurnPart {
  pub fn encode(turn: &mut Turn) -> TurnPart {
    let blocks = match turn {
      Turn::User(_) => {
        let head = serde_json::to_vec(turn).unwrap_or_default();
        let head_hash = row_hash(&head);
        return TurnPart { head, head_hash, blocks: vec![], block_hashes: vec![] };
      }
      Turn::Agent(agent) => std::mem::take(&mut agent.blocks),
    };
    let head = serde_json::to_vec(turn).unwrap_or_default();
    let head_hash = row_hash(&head);
    let mut parts = Vec::with_capacity(blocks.len());
    let mut hashes = Vec::with_capacity(blocks.len());
    for b in &blocks {
      let raw = serde_json::to_vec(b).unwrap_or_default();
      hashes.push(row_hash(&raw));
      parts.push(Arc::from(raw));
    }
    if let Turn::Agent(agent) = turn {
      agent.blocks = blocks;
    }
    TurnPart { head, head_hash, blocks: parts, block_hashes: hashes }
  }
}

fn has_diff_source(block: &AgentBlock) -> bool {
  match block {
    AgentBlock::ToolCall(t) => {
      t.content.iter().chain(t.contents.iter().flatten()).any(|c| matches!(c, ToolContent::Diff { source: Some(_), .. }))
    }
    _ => false,
  }
}

fn needs_refresh(block: &AgentBlock) -> bool {
  has_diff_source(block) || matches!(block, AgentBlock::Question(q) if q.answers.is_some())
}

fn collect_refresh_blocks(turn: &Turn, include_questions: bool) -> Vec<usize> {
  turn
    .as_agent()
    .into_iter()
    .flat_map(|a| a.blocks.iter().enumerate())
    .filter_map(|(i, block)| {
      let refresh = if include_questions { needs_refresh(block) } else { has_diff_source(block) };
      refresh.then_some(i)
    })
    .collect()
}

#[derive(Clone)]
struct CachedTurn {
  /// Populated by value-comparing `encode`; `None` when populated by dirty-watermark `encode_dirty`.
  seen: Option<Arc<Turn>>,
  part: Arc<TurnPart>,
  // Diff sources consult this save's blob sink; JSON object equality ignores answer key order.
  refresh_blocks: Vec<usize>,
}

impl CachedTurn {
  fn new(turn: &mut Turn, keep_seen: bool) -> Self {
    let refresh_blocks = collect_refresh_blocks(turn, keep_seen);
    let seen = keep_seen.then(|| Arc::new(turn.clone()));
    Self { seen, part: Arc::new(TurnPart::encode(turn)), refresh_blocks }
  }

  fn from_part(turn: &Turn, part: Arc<TurnPart>, keep_seen: bool) -> Self {
    let refresh_blocks = collect_refresh_blocks(turn, keep_seen);
    let seen = keep_seen.then(|| Arc::new(turn.clone()));
    Self { seen, part, refresh_blocks }
  }

  fn refresh(&mut self, turn: &Turn) {
    if let Some(agent) = turn.as_agent() {
      for &i in &self.refresh_blocks {
        let bytes = serde_json::to_vec(&agent.blocks[i]).unwrap_or_default();
        if bytes.as_slice() != &*self.part.blocks[i] {
          let hash = row_hash(&bytes);
          let part = Arc::make_mut(&mut self.part);
          part.blocks[i] = Arc::from(bytes);
          part.block_hashes[i] = hash;
        }
      }
    }
  }
}

/// Cached live last agent turn: reuses completed blocks (`Arc<[u8]>` + precomputed `RowHash`) across 2 s streaming saves.
#[derive(Clone)]
struct CachedLiveTurn {
  index: usize,
  /// Agent turn with `blocks` emptied, populated only by value-comparing `encode`.
  seen_head: Option<Turn>,
  head: Vec<u8>,
  head_hash: RowHash,
  /// Populated only by value-comparing `encode`.
  seen_blocks: Vec<AgentBlock>,
  blocks: Vec<Arc<[u8]>>,
  block_hashes: Vec<RowHash>,
}

impl CachedLiveTurn {
  fn to_part(&self) -> Arc<TurnPart> {
    Arc::new(TurnPart {
      head: self.head.clone(),
      head_hash: self.head_hash,
      blocks: self.blocks.clone(),
      block_hashes: self.block_hashes.clone(),
    })
  }
}

/// Previous settled turns and live-turn blocks with their row bytes and hashes. Historical tool and permission updates
/// can rewrite any index.
#[derive(Default, Clone)]
pub struct TurnPartCache {
  rows: Vec<Option<CachedTurn>>,
  live: Option<CachedLiveTurn>,
}

impl TurnPartCache {
  /// Retain cached turn encodings up to `len` turns for seeding a forked child session without re-hashing unchanged blocks.
  pub fn prefix(&self, len: usize) -> Self {
    if len == 0 {
      return Self::default();
    }
    let settled = len.saturating_sub(1);
    let rows: Vec<Option<CachedTurn>> = self.rows.iter().take(settled).cloned().collect();
    let live = self.live.as_ref().filter(|l| l.index == settled).cloned();
    Self { rows, live }
  }

  /// Re-encode only the ~100-byte header of a cached agent turn at `index` (e.g. after clearing `acp_fork_point` or
  /// `activity` during a fork) while preserving pre-serialized `blocks` and `RowHash`es in O(1) when `blocks` match
  /// what the cache last observed; invalidates the entry so `encode` rebuilds it if `blocks` mutated since the last save.
  pub fn rehead_agent_turn(&mut self, index: usize, turn: &mut Turn) {
    let head_of = |t: &mut Turn| -> Option<(Vec<u8>, RowHash)> {
      let blocks = std::mem::take(&mut t.as_agent_mut()?.blocks);
      let head = serde_json::to_vec(&*t).unwrap_or_default();
      let hash = row_hash(&head);
      if let Some(a) = t.as_agent_mut() {
        a.blocks = blocks;
      }
      Some((head, hash))
    };
    if let Some(slot) = self.rows.get_mut(index) {
      let blocks_match = match (slot.as_ref(), turn.as_agent()) {
        (Some(cached), Some(cur_a)) => cached
          .seen
          .as_deref()
          .and_then(Turn::as_agent)
          .is_some_and(|prev_a| prev_a.blocks == cur_a.blocks),
        _ => false,
      };
      if blocks_match
        && let Some(cached) = slot.as_mut()
        && let Some((head, head_hash)) = head_of(turn)
      {
        let part = Arc::make_mut(&mut cached.part);
        part.head = head;
        part.head_hash = head_hash;
        cached.seen = Some(Arc::new(turn.clone()));
      } else {
        *slot = None;
      }
      return;
    }
    if self.live.as_ref().is_some_and(|l| l.index == index) {
      let blocks_match = match (self.live.as_ref(), turn.as_agent()) {
        (Some(live), Some(cur_a)) => live.seen_head.is_some() && live.seen_blocks == cur_a.blocks,
        _ => false,
      };
      if blocks_match
        && let Some(live) = self.live.as_mut()
        && let Some((head, head_hash)) = head_of(turn)
      {
        live.head = head;
        live.head_hash = head_hash;
        if let Some(a) = turn.as_agent_mut() {
          let blocks = std::mem::take(&mut a.blocks);
          live.seen_head = Some(turn.clone());
          if let Some(a2) = turn.as_agent_mut() {
            a2.blocks = blocks;
          }
        }
      } else {
        self.live = None;
      }
    }
  }

  /// Pin one consistent save under the session lock (value-comparing mode). Also caches completed blocks of the live
  /// last agent turn so streaming saves avoid re-serializing and rehashing settled blocks in a long turn.
  pub fn encode(&mut self, turns: &mut [Turn]) -> Vec<Arc<TurnPart>> {
    let settled = turns.len().saturating_sub(1);
    self.rows.resize_with(settled, || None);
    let mut out = Vec::with_capacity(turns.len());
    for (i, turn) in turns.iter_mut().enumerate() {
      if let Some(slot) = self.rows.get_mut(i) {
        let row = match slot {
          Some(row) if row.seen.as_deref() == Some(&*turn) => {
            row.refresh(turn);
            row
          }
          _ => slot.insert(CachedTurn::new(turn, true)),
        };
        out.push(row.part.clone());
        continue;
      }
      out.push(self.encode_live_compare(i, turn));
    }
    if turns.is_empty() {
      self.live = None;
    }
    out
  }

  /// Dirty-watermark variant of `encode`: skips deep structural `PartialEq` on untouched turns and blocks and avoids
  /// holding duplicate `Turn` copies in RAM. Still refreshes diff-source blocks so the blob sink observes them.
  pub fn encode_dirty(&mut self, turns: &mut [Turn], dirty: DirtyTurns) -> Vec<Arc<TurnPart>> {
    let settled = turns.len().saturating_sub(1);
    self.rows.resize_with(settled, || None);
    let tail_clean = !dirty.live_head && dirty.live_blocks_from == usize::MAX;
    let prev_live = self.live.take();
    let mut promote_live = None;
    let mut reused_live = None;
    if let Some(live) = prev_live {
      if live.index < settled {
        promote_live = Some(live);
      } else if live.index == settled {
        reused_live = Some(live);
      }
    }
    let mut out = Vec::with_capacity(turns.len());
    for (i, turn) in turns.iter_mut().enumerate() {
      if let Some(slot) = self.rows.get_mut(i) {
        let row = if i < dirty.from_turn {
          if let Some(row) = slot.as_mut() {
            row.refresh(turn);
            row
          } else if tail_clean
            && turn.as_agent().is_some()
            && let Some(live) = promote_live.take_if(|l| l.index == i)
          {
            let mut cached = CachedTurn::from_part(turn, live.to_part(), false);
            cached.refresh(turn);
            slot.insert(cached)
          } else {
            slot.insert(CachedTurn::new(turn, false))
          }
        } else {
          slot.insert(CachedTurn::new(turn, false))
        };
        out.push(row.part.clone());
        continue;
      }
      out.push(self.encode_live_dirty(i, turn, dirty, reused_live.take()));
    }
    if turns.is_empty() {
      self.live = None;
    }
    out
  }

  fn encode_live_compare(&mut self, index: usize, turn: &mut Turn) -> Arc<TurnPart> {
    let Turn::Agent(agent) = turn else {
      self.live = None;
      return Arc::new(TurnPart::encode(turn));
    };
    let prev = self.live.take().filter(|l| l.index == index && l.seen_head.is_some());
    let (mut seen_blocks, mut blocks, mut block_hashes) = match prev {
      Some(ref l) => (l.seen_blocks.clone(), l.blocks.clone(), l.block_hashes.clone()),
      None => (Vec::new(), Vec::new(), Vec::new()),
    };
    let n = agent.blocks.len();
    seen_blocks.truncate(n);
    blocks.truncate(n);
    block_hashes.truncate(n);
    for (j, b) in agent.blocks.iter().enumerate() {
      let same = seen_blocks.get(j) == Some(b) && !needs_refresh(b);
      if !same {
        let raw = serde_json::to_vec(b).unwrap_or_default();
        let hash = row_hash(&raw);
        let arc: Arc<[u8]> = Arc::from(raw);
        if j < blocks.len() {
          seen_blocks[j] = b.clone();
          blocks[j] = arc;
          block_hashes[j] = hash;
        } else {
          seen_blocks.push(b.clone());
          blocks.push(arc);
          block_hashes.push(hash);
        }
      }
    }
    let kept = std::mem::take(&mut agent.blocks);
    let (seen_head, head, head_hash) = match prev {
      Some(l) if l.seen_head.as_ref() == Some(&*turn) => (l.seen_head, l.head, l.head_hash),
      _ => {
        let head = serde_json::to_vec(&*turn).unwrap_or_default();
        let head_hash = row_hash(&head);
        (Some(turn.clone()), head, head_hash)
      }
    };
    if let Turn::Agent(agent) = turn {
      agent.blocks = kept;
    }
    let live = CachedLiveTurn { index, seen_head, head, head_hash, seen_blocks, blocks, block_hashes };
    let part = live.to_part();
    self.live = Some(live);
    part
  }

  fn encode_live_dirty(&mut self, index: usize, turn: &mut Turn, dirty: DirtyTurns, prev: Option<CachedLiveTurn>) -> Arc<TurnPart> {
    let Turn::Agent(agent) = turn else {
      self.live = None;
      return Arc::new(TurnPart::encode(turn));
    };
    let prev = prev.filter(|l| l.index == index && index < dirty.from_turn);
    let (mut blocks, mut block_hashes) = match prev {
      Some(ref l) => (l.blocks.clone(), l.block_hashes.clone()),
      None => (Vec::new(), Vec::new()),
    };
    let n = agent.blocks.len();
    blocks.truncate(n);
    block_hashes.truncate(n);
    for (j, b) in agent.blocks.iter().enumerate() {
      let reuse = prev.is_some() && j < dirty.live_blocks_from && j < blocks.len() && !has_diff_source(b);
      if !reuse {
        let raw = serde_json::to_vec(b).unwrap_or_default();
        let hash = row_hash(&raw);
        let arc: Arc<[u8]> = Arc::from(raw);
        if j < blocks.len() {
          blocks[j] = arc;
          block_hashes[j] = hash;
        } else {
          blocks.push(arc);
          block_hashes.push(hash);
        }
      }
    }
    let kept = std::mem::take(&mut agent.blocks);
    let (head, head_hash) = match prev.filter(|_| !dirty.live_head) {
      Some(l) => (l.head, l.head_hash),
      None => {
        let head = serde_json::to_vec(&*turn).unwrap_or_default();
        let head_hash = row_hash(&head);
        (head, head_hash)
      }
    };
    if let Turn::Agent(agent) = turn {
      agent.blocks = kept;
    }
    let live = CachedLiveTurn { index, seen_head: None, head, head_hash, seen_blocks: Vec::new(), blocks, block_hashes };
    let part = live.to_part();
    self.live = Some(live);
    part
  }
}

impl RecordParts {
  /// A plain record split whole: nothing is skipped
  pub fn of(mut record: SessionRecord) -> Self {
    let summary = record.summary();
    let mut turns = std::mem::take(&mut record.turns);
    let mut subagents = record.subagents.take();
    if subagents.is_some() {
      record.subagents = Some(vec![]);
    }
    let head = serde_json::to_vec(&record).unwrap_or_default();
    let subagents = subagents
      .iter_mut()
      .flatten()
      .map(|sub| {
        let mut turns = std::mem::take(&mut sub.turns);
        SubagentPart { id: sub.core.id.clone(), stamp: 0, head: serde_json::to_vec(sub).unwrap_or_default(), turns: Some(turn_parts(&mut turns)) }
      })
      .collect();
    let turns = turns.iter_mut().map(|turn| Arc::new(TurnPart::encode(turn))).collect();
    RecordParts { summary, head, turns, subagents }
  }
}

/// A session's title and fork origin, read from its head without loading any turns
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLineageHead {
  pub title: String,
  pub forked_from: Option<ForkedFrom>,
}

/// Something the store can persist: a live session serializes itself at write time (no snapshot clone per save),
/// a plain record is its own source
pub trait RecordSource: Send + Sync {
  fn record_id(&self) -> String;
  fn record_json(&self) -> Vec<u8>;
  fn record(&self) -> SessionRecord;
  /// The session's folder, without serializing the rest
  fn record_cwd(&self) -> String {
    self.record().cwd
  }
  /// The session's title and fork origin, without cloning or serializing its turns
  fn record_lineage(&self) -> SessionLineageHead {
    let record = self.record();
    SessionLineageHead { title: record.title, forked_from: record.forked_from }
  }
  /// The record in the pieces the row store writes. `known` maps a subagent id to the stamp of the transcript the store
  /// already holds: unless `full`, such a subagent comes back without its turns, so finished children cost nothing
  fn record_parts(&self, known: &HashMap<String, u64>, full: bool) -> RecordParts {
    let _ = (known, full);
    RecordParts::of(self.record())
  }
}

impl RecordSource for SessionRecord {
  fn record_id(&self) -> String {
    self.id.clone()
  }
  fn record_json(&self) -> Vec<u8> {
    serde_json::to_vec(self).unwrap_or_default()
  }
  fn record(&self) -> SessionRecord {
    self.clone()
  }
  fn record_cwd(&self) -> String {
    self.cwd.clone()
  }
  fn record_lineage(&self) -> SessionLineageHead {
    SessionLineageHead { title: self.title.clone(), forked_from: self.forked_from.clone() }
  }
}

#[cfg(test)]
mod cache_tests {
  use super::*;
  use acpira_shared::transcript::{TextBlobSink, collect_text_blobs};
  use serde_json::json;

  #[test]
  fn a_retry_recollects_blobs_and_an_inline_save_keeps_the_text() {
    let mut turns: Vec<Turn> = serde_json::from_value(json!([
      { "role": "agent", "blocks": [{ "type": "tool_call", "id": "x", "kind": "edit", "verb": "Edit", "status": "completed",
        "content": { "type": "diff", "lines": [], "source": { "path": "a", "oldText": "old", "newText": "new" } } }] },
      { "role": "user", "text": "settled" }, { "role": "user", "text": "tail" }
    ]))
    .unwrap();
    let sink = || TextBlobSink { min_len: 1, name: Box::new(str::to_owned), known: Box::new(|_| false), out: vec![] };
    let mut cache = TurnPartCache::default();
    let baseline = turn_parts(&mut turns);
    let previous = cache.encode(&mut turns);
    for _ in 0..2 {
      let (expected, blobs) = collect_text_blobs(sink(), || turn_parts(&mut turns));
      let (actual, collected) = collect_text_blobs(sink(), || cache.encode(&mut turns));
      assert_eq!(collected, blobs);
      assert_eq!(collected.len(), 2);
      assert_ne!(expected[0], baseline[0]);
      assert_eq!(*actual[0], expected[0]);
      assert!(Arc::ptr_eq(&previous[1], &actual[1]));
    }
    assert_eq!(*cache.encode(&mut turns)[0], baseline[0]);
  }

  #[test]
  fn live_turn_blocks_and_dirty_encode_match_fresh_turn_parts() {
    let mut turns: Vec<Turn> = serde_json::from_value(json!([
      { "role": "user", "text": "hi" },
      { "role": "agent", "blocks": [
        { "type": "text", "markdown": "first" },
        { "type": "text", "markdown": "second" }
      ] }
    ]))
    .unwrap();
    let mut cache = TurnPartCache::default();
    let first = cache.encode_dirty(&mut turns, DirtyTurns::ALL);
    assert_eq!(first.iter().map(|p| (**p).clone()).collect::<Vec<_>>(), turn_parts(&mut turns));

    // Grow only block 1 of the live turn: block 0 Arc<[u8]> is reused by pointer
    if let Turn::Agent(a) = &mut turns[1]
      && let AgentBlock::Text(t) = &mut a.blocks[1]
    {
      t.markdown.push_str(" more");
    }
    let mut dirty = DirtyTurns::CLEAN;
    dirty.mark_live_block(1);
    let second = cache.encode_dirty(&mut turns, dirty);
    assert_eq!(second.iter().map(|p| (**p).clone()).collect::<Vec<_>>(), turn_parts(&mut turns));
    assert!(Arc::ptr_eq(&first[0], &second[0]));
    assert!(Arc::ptr_eq(&first[1].blocks[0], &second[1].blocks[0]));

    // Next turn arrives: live turn 1 promotes into settled cache without re-encoding
    turns.push(serde_json::from_value(json!({ "role": "user", "text": "next" })).unwrap());
    let mut dirty = DirtyTurns::CLEAN;
    dirty.mark_turn(2);
    let third = cache.encode_dirty(&mut turns, dirty);
    assert_eq!(third.iter().map(|p| (**p).clone()).collect::<Vec<_>>(), turn_parts(&mut turns));
    assert!(Arc::ptr_eq(&second[1].blocks[0], &third[1].blocks[0]));
    assert!(Arc::ptr_eq(&second[1].blocks[1], &third[1].blocks[1]));
  }
}
