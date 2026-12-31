//! Zero-JSON-roundtrip fork snapshots and parent view/row-cache seeding for `AcpSession`.

use acpira_shared::session_patch::{DirtyTurns, ViewParts};
use acpira_shared::transcript::Turn;
use anyhow::Result;

use super::AcpSession;
use super::view::visible_turns;
use crate::store::record::{SessionRecord, TurnPartCache};

/// Cached encodings from a live parent session so a newly forked child reuses `ViewParts` and `TurnPartCache` in O(1).
pub struct ForkParentSeed {
  pub view_parts: Option<(ViewParts, usize)>,
  pub record_cache: TurnPartCache,
}

/// Snapshot returned by [`AcpSession::fork_snapshot`].
pub type ForkSnapshot = (SessionRecord, Option<usize>, Vec<usize>, Option<ForkParentSeed>, bool);

impl AcpSession {
  /// Build a consistent single-lock fork snapshot from a live parent session: resolves `cut` and extracts the prefix
  /// `SessionRecord`, matching subagent indices, `ForkParentSeed`, and effective `running` flag under one `core.lock()`.
  pub fn fork_snapshot(
    &self,
    turn_index: Option<i64>,
    external_running: bool,
    blank_side: bool,
    resolve: impl Fn(&[Turn], bool, Option<i64>) -> Result<usize>,
  ) -> Result<ForkSnapshot> {
    let settings_from = self.settings_from();
    let client_ids: Vec<String> = self.client_ids.lock().iter().cloned().collect();
    let c = self.core.lock();
    let running = c.phase.running || external_running;
    if blank_side {
      let mut record = SessionRecord {
        id: self.id.clone(),
        agent: self.agent.clone(),
        account_id: c.account_id.clone(),
        acp_session_id: c.acp_session_id.clone(),
        agy_anchors: c.lineage.agy_anchors.clone(),
        cwd: self.cwd.clone(),
        title: Self::title_of(&c),
        renamed: c.lineage.renamed,
        created_at: self.created_at.clone(),
        updated_at: c.updated_at.clone(),
        turns: Vec::new(),
        controls: c.state.controls.clone(),
        usage: c.state.usage,
        commands: c.state.commands.clone(),
        pinned: c.pinned,
        archived: c.archived,
        category: c.category.clone(),
        history_pending: c.lineage.history_pending,
        lineage_pending: c.lineage.lineage_pending,
        history_context: c.lineage.history_context,
        forked_from: c.lineage.forked_from.clone(),
        import_pending: c.lineage.import_pending,
        imported_from: c.lineage.imported_from.clone(),
        subagents: None,
        goal: c.state.goal.clone(),
        copy_of: self.copy_owner.clone(),
        client_ids,
        plugin_menus: c.plugin_state.menus.clone(),
        settings_from,
      };
      record.fold_turn_usage();
      return Ok((record, None, Vec::new(), None, running));
    }

    let parent_turn_count = c.state.turns.len() + usize::from(c.pending_prompt.is_some());
    let cut = if let Some(pending) = c.pending_prompt.as_ref() {
      if turn_index == Some(c.state.turns.len() as i64) {
        let single = [pending.clone()];
        let _ = resolve(&single, running, Some(0))?;
        c.state.turns.len()
      } else if matches!(pending, Turn::User(u) if u.auto == Some(true)) {
        let mut all = Vec::with_capacity(parent_turn_count);
        all.extend(c.state.turns.iter().cloned());
        all.push(pending.clone());
        resolve(&all, running, turn_index)?
      } else {
        resolve(&c.state.turns, false, turn_index)?
      }
    } else {
      resolve(&c.state.turns, running, turn_index)?
    };

    let limit = (cut + 1).min(parent_turn_count);
    let turns: Vec<Turn> = visible_turns(&c).take(limit).cloned().collect();
    let (subagents, sub_indices) = if c.tree.is_empty() {
      (None, Vec::new())
    } else {
      let (list, indices) = c.tree.to_records_up_to(Some(cut));
      ((!list.is_empty()).then_some(list), indices)
    };
    let view_parts = c.cached_view.as_ref().map(|(_, _, _, _, _, parts)| (parts.clone(), parent_turn_count));
    let record_cache = c.state.record_cache.prefix(limit);
    let mut record = SessionRecord {
      id: self.id.clone(),
      agent: self.agent.clone(),
      account_id: c.account_id.clone(),
      acp_session_id: c.acp_session_id.clone(),
      agy_anchors: c.lineage.agy_anchors.clone(),
      cwd: self.cwd.clone(),
      title: Self::title_of(&c),
      renamed: c.lineage.renamed,
      created_at: self.created_at.clone(),
      updated_at: c.updated_at.clone(),
      turns,
      controls: c.state.controls.clone(),
      usage: c.state.usage,
      commands: c.state.commands.clone(),
      pinned: c.pinned,
      archived: c.archived,
      category: c.category.clone(),
      history_pending: c.lineage.history_pending,
      lineage_pending: c.lineage.lineage_pending,
      history_context: c.lineage.history_context,
      forked_from: c.lineage.forked_from.clone(),
      import_pending: c.lineage.import_pending,
      imported_from: c.lineage.imported_from.clone(),
      subagents,
      goal: c.state.goal.clone(),
      copy_of: self.copy_owner.clone(),
      client_ids,
      plugin_menus: c.plugin_state.menus.clone(),
      settings_from,
    };
    record.fold_turn_usage();
    Ok((record, Some(cut), sub_indices, Some(ForkParentSeed { view_parts, record_cache }), running))
  }

  /// Build a `SessionRecord` directly in memory up to `max_turn` (inclusive) without a full JSON serialize/deserialize
  /// round trip, returning `(record, retained_subagent_indices, ForkParentSeed)` so a child fork can reuse cached encodings.
  pub fn to_record_up_to(&self, max_turn: Option<usize>) -> (SessionRecord, Vec<usize>, ForkParentSeed) {
    let settings_from = self.settings_from();
    let client_ids: Vec<String> = self.client_ids.lock().iter().cloned().collect();
    let c = self.core.lock();
    let parent_turn_count = c.state.turns.len() + usize::from(c.pending_prompt.is_some());
    let limit = max_turn.map_or(parent_turn_count, |cut| (cut + 1).min(parent_turn_count));
    let turns: Vec<Turn> = visible_turns(&c).take(limit).cloned().collect();
    let (subagents, sub_indices) = if c.tree.is_empty() {
      (None, Vec::new())
    } else {
      let (list, indices) = c.tree.to_records_up_to(max_turn);
      ((!list.is_empty()).then_some(list), indices)
    };
    let view_parts = c.cached_view.as_ref().map(|(_, _, _, _, _, parts)| (parts.clone(), parent_turn_count));
    let record_cache = c.state.record_cache.prefix(limit);
    let mut record = SessionRecord {
      id: self.id.clone(),
      agent: self.agent.clone(),
      account_id: c.account_id.clone(),
      acp_session_id: c.acp_session_id.clone(),
      agy_anchors: c.lineage.agy_anchors.clone(),
      cwd: self.cwd.clone(),
      title: Self::title_of(&c),
      renamed: c.lineage.renamed,
      created_at: self.created_at.clone(),
      updated_at: c.updated_at.clone(),
      turns,
      controls: c.state.controls.clone(),
      usage: c.state.usage,
      commands: c.state.commands.clone(),
      pinned: c.pinned,
      archived: c.archived,
      category: c.category.clone(),
      history_pending: c.lineage.history_pending,
      lineage_pending: c.lineage.lineage_pending,
      history_context: c.lineage.history_context,
      forked_from: c.lineage.forked_from.clone(),
      import_pending: c.lineage.import_pending,
      imported_from: c.lineage.imported_from.clone(),
      subagents,
      goal: c.state.goal.clone(),
      copy_of: self.copy_owner.clone(),
      client_ids,
      plugin_menus: c.plugin_state.menus.clone(),
      settings_from,
    };
    record.fold_turn_usage();
    (record, sub_indices, ForkParentSeed { view_parts, record_cache })
  }

  /// Seed a newly forked `AcpSession` with its live parent's pre-encoded `ViewParts` (up to `clean_view_turns`) and
  /// `TurnPartCache` (up to `record_cache_turns`, re-heading any agent turns whose `acp_fork_point`/`activity` was
  /// stripped so multi-kilobyte block encodings and hashes stay cached in O(1)).
  pub fn apply_fork_parent_seed(
    &self,
    mut seed: ForkParentSeed,
    clean_view_turns: usize,
    record_cache_turns: usize,
    rehead_turns: &[usize],
  ) {
    let mut c = self.core.lock();
    let total = c.state.turns.len() + usize::from(c.pending_prompt.is_some());
    let mut cache = seed.record_cache.prefix(record_cache_turns.min(total));
    for &idx in rehead_turns {
      if let Some(turn) = c.state.turns.get_mut(idx) {
        cache.rehead_agent_turn(idx, turn);
      }
    }
    c.state.record_cache = cache;
    if let Some((parts, parent_total)) = seed.view_parts.take()
      && clean_view_turns > 0
      && total > 0
    {
      c.encoded.keep(&parts);
      c.turns_dirty = if clean_view_turns >= total && total == parent_total {
        DirtyTurns::CLEAN
      } else {
        DirtyTurns {
          from_turn: clean_view_turns.min(total.saturating_sub(1)),
          live_head: true,
          live_blocks_from: 0,
        }
      };
    }
  }
}
