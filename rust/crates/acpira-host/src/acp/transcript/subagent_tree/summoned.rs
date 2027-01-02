//! Summoned children (`acp/session/relay.rs`): a `session` node per round, bound to the child's native session once it
//! is known, and what the relay reads back of it (its thread, reply, controls and outcome)

use acpira_shared::subagents::{SIDEKICK_ID, SubagentHarness, SubagentPeer, SubagentState, SubagentVisibility};
use acpira_shared::num::Num;
use acpira_shared::transcript::{AgentBlock, AgentTurn, ContextUse, SteerBlock, ToolCallBlock, Turn, TurnStop, TurnUsage};

use super::{Node, RelayOpen, RelayRound, RouteCtx, SubagentTree};
use crate::acp::transcript::merge_usage;
use crate::acp::transcript::normalize::{end_turn, push_steer};
use crate::i18n::t;
use crate::util::now_ms;

/// Tool rows the root transcript keeps of a sidekick round: its fixed-height window shows the latest few
const SIDEKICK_STEPS: usize = 4;

impl SubagentTree {
  /// A round of a sidekick, which the root transcript draws as a relay, not a row: one Acpira runs (`relay/hub.rs`), or
  /// the agent's own (`fusion.rs`)
  pub(super) fn is_sidekick(n: &Node) -> bool {
    n.harness.as_ref().is_some_and(|h| h.persona.as_deref() == Some(SIDEKICK_ID))
  }

  /// The round's latest foreground tool rows, oldest first, stripped to what a row shows
  pub(super) fn sidekick_steps(turns: &[Turn]) -> Vec<ToolCallBlock> {
    let mut steps: Vec<ToolCallBlock> = turns
      .iter()
      .rev()
      .filter_map(Turn::as_agent)
      .flat_map(|t| t.blocks.iter().rev())
      .filter_map(|b| match b {
        AgentBlock::ToolCall(tc) if tc.background != Some(true) => Some(tc),
        _ => None,
      })
      .take(SIDEKICK_STEPS)
      // Field by field, so a long output is never cloned only to be dropped
      .map(|tc| ToolCallBlock {
        observation: tc.observation,
        id: tc.id.clone(),
        kind: tc.kind,
        verb: tc.verb.clone(),
        verb_key: tc.verb_key.clone(),
        mcp_server: tc.mcp_server.clone(),
        tool_input: None,
        target: tc.target.clone(),
        target_mono: tc.target_mono,
        locations: None,
        read_range: None,
        status: tc.status,
        background: tc.background,
        async_task: None,
        started_at: tc.started_at,
        ended_at: tc.ended_at,
        meta: None,
        diff_stat: tc.diff_stat,
        todo_entries: None,
        content: None,
        contents: None,
        subagent_id: tc.subagent_id.clone(),
      })
      .collect();
    steps.reverse();
    steps
  }

  /// A child Acpira is about to run in another CLI: a `session` node without a peer yet (`relay_bind` adds it once
  /// session/new answers). `parent` is another node when a summoned child summons in turn
  /// An empty `harness.thread` starts a new thread named after this node
  pub fn relay_open(&mut self, o: RelayOpen) -> String {
    let RelayOpen { parent, turn_index, mut harness, role, title, task, model } = o;
    let mut node = self.new_node(SubagentVisibility::Session, SubagentPeer::default(), turn_index, true, None);
    if harness.thread.is_empty() {
      harness.thread = node.id.clone();
    }
    node.parent_id = parent.filter(|p| self.idx(p).is_some());
    node.title = Some(title);
    node.task = Some(task);
    node.role = Some(role);
    node.model = model;
    node.harness = Some(harness);
    let id = node.id.clone();
    self.nodes.push(node);
    self.bump(&id);
    id
  }

  /// The child's native session id is known: its updates and requests route to the node from now on, and whatever
  /// arrived under that id before (session/new still in flight) is replayed first
  /// `route` is the key the child's handlers stamp on its traffic (`relay:<thread>`), `native` the CLI's own session id
  pub fn relay_bind(&mut self, id: &str, route: &str, native: &str, ctx: &mut RouteCtx) {
    let Some(i) = self.idx(id) else { return };
    self.nodes[i].peer.session_id = Some(route.to_owned());
    if let Some(h) = self.nodes[i].harness.as_mut() {
      h.session_id = Some(native.to_owned());
    }
    self.by_session.insert(route.to_owned(), id.to_owned());
    self.replay_orphans(route, id, ctx);
    self.bump(id);
  }

  /// The child's prompt answered while rounds it sent off are still out: its row says it waits for them
  pub fn relay_waiting(&mut self, id: &str) {
    let Some(i) = self.idx(id) else { return };
    let label = t("verb.awaitSubagent");
    let Some(Turn::Agent(turn)) = self.nodes[i].state.turns.last_mut() else { return };
    if turn.activity.as_ref().is_some_and(|a| a.label == label) {
      return;
    }
    turn.activity = Some(acpira_shared::transcript::Activity { kind: acpira_shared::transcript::ToolKind::Other, label });
    self.bump(id);
  }

  /// The results of rounds the child sent off go back to it within its own round: its answer so far is sealed, and the
  /// automatic message carrying them opens the next turn of its transcript
  pub fn relay_follow_up(&mut self, id: &str, text: &str) {
    let Some(i) = self.idx(id) else { return };
    let st = &mut self.nodes[i].state;
    end_turn(st, TurnStop::EndTurn);
    st.turns.push(Turn::User(acpira_shared::transcript::UserTurn {
      text: text.to_owned(),
      auto: Some(true),
      auto_reason: Some(acpira_shared::transcript::AutoReason::Subagents),
      ..Default::default()
    }));
    st.turns.push(Turn::Agent(AgentTurn { started_at: Some(now_ms()), ..Default::default() }));
    self.bump(id);
  }

  /// Seal a summoned round's closing turn with an explicit non-default stop reason before `relay_end` settles the node
  pub fn relay_seal_turn(&mut self, id: &str, stop: TurnStop) {
    let Some(i) = self.idx(id) else { return };
    if matches!(self.nodes[i].state.turns.last(), Some(Turn::Agent(a)) if a.stop.is_none()) {
      end_turn(&mut self.nodes[i].state, stop);
      self.bump(id);
    }
  }

  /// The round ended (`result` = the child's reply, or the error shown in its place)
  pub fn relay_end(&mut self, id: &str, state: SubagentState, result: Option<String>) {
    let Some(i) = self.idx(id) else { return };
    if result.is_some() {
      self.nodes[i].result = result;
    }
    if self.nodes[i].status == SubagentState::Running {
      self.transition(id, state);
    }
    self.bump(id);
  }

  /// The root's `ask_agent` call that summoned this node: the row hides behind the node, as a delegation row does
  pub fn relay_link_call(&mut self, id: &str, tool_call_id: &str, ctx: &mut RouteCtx) -> bool {
    let Some(i) = self.idx(id) else { return false };
    if self.nodes[i].peer.tool_call_id.is_none() {
      self.nodes[i].peer.tool_call_id = Some(tool_call_id.to_owned());
      self.by_tool.insert(tool_call_id.to_owned(), id.to_owned());
    }
    let Some(block) = ctx.root_tool(tool_call_id) else { return false };
    block.subagent_id = Some(id.to_owned());
    self.bump(id);
    true
  }

  /// The latest round of a thread
  pub fn relay_latest(&self, thread: &str) -> Option<RelayRound> {
    let n = self.nodes.iter().rev().find(|n| Self::summoned(n).is_some_and(|h| h.thread == thread || n.id == thread))?;
    let harness = n.harness.clone()?;
    let native = harness.session_id.clone();
    Some(RelayRound { node: n.id.clone(), harness, persona: n.role.clone(), native, state: n.status })
  }

  /// A summoned node's harness and persona name
  pub fn relay_harness(&self, id: &str) -> Option<(SubagentHarness, Option<String>)> {
    self.nodes.iter().find(|n| n.id == id).and_then(|n| Some((Self::summoned(n)?.clone(), n.role.clone())))
  }

  /// Whether a summoned node runs without approvals (its round's mode is bypass)
  pub fn relay_bypass(&self, id: &str) -> bool {
    self.nodes.iter().find(|n| n.id == id).and_then(Self::summoned).is_some_and(|h| h.mode == acpira_shared::subagents::RelayMode::Bypass)
  }

  /// Whether a summoned node runs a consult round
  pub fn relay_consult(&self, id: &str) -> bool {
    self.nodes.iter().find(|n| n.id == id).and_then(Self::summoned).is_some_and(|h| h.mode == acpira_shared::subagents::RelayMode::Consult)
  }

  /// The thread a node belongs to, when it is a summoned one
  pub fn relay_thread_of(&self, id: &str) -> Option<String> {
    self.nodes.iter().find(|n| n.id == id).and_then(Self::summoned).map(|h| h.thread.clone())
  }

  /// The oldest summoned node of `turn_index` not yet tied to the root call that summoned it, with the call's task and
  /// a harness / persona name the call fits (`fits`: two personas asked the same thing must not swap rows)
  pub fn relay_unlinked(&self, task: &str, turn_index: usize, fits: impl Fn(&SubagentHarness, Option<&str>) -> bool) -> Option<String> {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let want = norm(task);
    self
      .nodes
      .iter()
      .find(|n| {
        n.turn_index == turn_index as u64
          && n.peer.tool_call_id.is_none()
          && Self::summoned(n).is_some_and(|h| fits(h, n.role.as_deref()))
          && n.task.as_deref().map(norm).as_deref() == Some(want.as_str())
      })
      .map(|n| n.id.clone())
  }

  /// Whether a root tool row already belongs to a node
  pub fn relay_linked(&self, tool_call_id: &str) -> bool {
    self.by_tool.contains_key(tool_call_id)
  }

  /// A running round's access changed mid-round (a sidekick following its caller)
  pub fn relay_set_mode(&mut self, id: &str, mode: acpira_shared::subagents::RelayMode) {
    let Some(i) = self.idx(id) else { return };
    match self.nodes[i].harness.as_mut() {
      Some(h) if h.mode != mode => h.mode = mode,
      _ => return,
    }
    self.bump(id);
  }

  pub(crate) fn relay_steer(&mut self, id: &str, text: String) {
    let Some(i) = self.idx(id) else { return };
    let block = SteerBlock { id: crate::util::random_uuid(), text, attachments: None };
    push_steer(&mut self.nodes[i].state, block);
    self.bump(id);
  }

  /// The model and reasoning effort the child really runs (what its config options say after the persona's choice was
  /// applied)
  pub fn relay_set_controls(&mut self, id: &str, model: Option<String>, effort: Option<String>) {
    let Some(i) = self.idx(id) else { return };
    let n = &mut self.nodes[i];
    let effort_changed = n.harness.as_ref().is_some_and(|h| h.effort != effort);
    if n.model == model && !effort_changed {
      return;
    }
    n.model = model;
    if let Some(h) = n.harness.as_mut() {
      h.effort = effort;
    }
    self.bump(id);
  }

  /// The child's session/prompt answered: its token tally lands on the turn it closes, as the root's own does, so the
  /// inspector's stats card has more than the timings. The model falls back to what the round runs on, the context
  /// mark to the child's last usage_update
  pub fn relay_turn_usage(&mut self, id: &str, usage: Option<TurnUsage>) {
    let Some(i) = self.idx(id) else { return };
    let n = &mut self.nodes[i];
    let (model, context) = (n.model.clone(), n.usage);
    let Some(Turn::Agent(turn)) = n.state.turns.last_mut() else { return };
    let into = turn.usage.get_or_insert_with(Default::default);
    if let Some(u) = usage {
      merge_usage(into, u);
    }
    if into.model.is_none() {
      into.model = model;
    }
    if into.context.is_none()
      && let Some((used, size)) = context.filter(|(_, size)| *size > 0.0)
    {
      into.context = Some(ContextUse { used: Num(used), size: Num(size) });
    }
    self.bump(id);
  }

  /// Mark a running summoned node cancelled-on-request, bound to its native session or not yet (a round still
  /// connecting checks `relay_cancel_requested` before it sends the prompt)
  pub fn relay_cancel(&mut self, id: &str) -> bool {
    let Some(i) = self.idx(id) else { return false };
    let n = &mut self.nodes[i];
    if Self::summoned(n).is_none() || n.status != SubagentState::Running {
      return false;
    }
    n.cancel_requested = true;
    self.bump(id);
    true
  }

  /// Cancelled on request, or gone: an edit truncating the turn removes the node right after flagging it, so a round
  /// still connecting must read a missing node as cancelled too
  pub fn relay_cancel_requested(&self, id: &str) -> bool {
    self.nodes.iter().find(|n| n.id == id).is_none_or(|n| n.cancel_requested)
  }

  /// How a summoned round ended: its state, the last text the child wrote, and the error shown in its place
  pub fn relay_outcome(&self, id: &str) -> Option<(SubagentState, String, Option<String>)> {
    let n = self.nodes.iter().find(|n| n.id == id)?;
    Some((n.status, self.relay_reply(id).unwrap_or_default(), n.result.clone()))
  }

  /// A summoned node's own transcript: the turns of its round
  pub fn relay_turns(&self, id: &str) -> Option<&[Turn]> {
    self.nodes.iter().find(|n| n.id == id && Self::summoned(n).is_some()).map(|n| n.state.turns.as_slice())
  }

  /// Every round of a thread so far, oldest first: the turns of each
  pub fn relay_thread_turns(&self, thread: &str) -> Vec<&[Turn]> {
    self.nodes.iter().filter(|n| Self::summoned(n).is_some_and(|h| h.thread == thread)).map(|n| n.state.turns.as_slice()).collect()
  }

  /// The last text the child wrote in its current round
  pub fn relay_reply(&self, id: &str) -> Option<String> {
    let n = self.nodes.iter().find(|n| n.id == id)?;
    let t = n.state.turns.last().and_then(Turn::as_agent)?;
    t.blocks.iter().rev().find_map(|b| match b {
      AgentBlock::Text(tx) if !tx.markdown.trim().is_empty() => Some(tx.markdown.clone()),
      _ => None,
    })
  }

  /// Running summoned nodes (the session ends their processes when it settles or closes)
  pub fn relay_running(&self) -> Vec<String> {
    self.nodes.iter().filter(|n| Self::summoned(n).is_some() && n.status == SubagentState::Running).map(|n| n.id.clone()).collect()
  }

  /// Running summoned nodes announced at or after turn_index: the ones an edit's `truncate` would take away
  pub fn relay_running_from(&self, turn_index: usize) -> Vec<String> {
    self
      .nodes
      .iter()
      .filter(|n| Self::summoned(n).is_some() && n.status == SubagentState::Running && n.turn_index >= turn_index as u64)
      .map(|n| n.id.clone())
      .collect()
  }
}

#[cfg(test)]
mod tests {
  use acpira_shared::transcript::{AgentBlock, AgentTurn, ToolContent, Turn};

  use crate::acp::transcript::subagent_tree::SubagentTree;
  use crate::acp::transcript::normalize::empty_tool;

  // The window keeps the newest foreground rows across follow-up turns, oldest first, and never carries their output
  #[test]
  fn sidekick_steps_keep_the_latest_foreground_rows_without_output() {
    let tool = |id: &str, background: bool| {
      let mut tc = empty_tool(id.into());
      tc.background = background.then_some(true);
      tc.content = Some(ToolContent::Text { text: "long output".into() });
      AgentBlock::ToolCall(tc)
    };
    let turn = |blocks: Vec<AgentBlock>| Turn::Agent(AgentTurn { blocks, ..Default::default() });
    let turns = vec![turn(vec![tool("a", false), tool("b", false)]), turn(vec![tool("c", false), tool("bg", true), tool("d", false), tool("e", false)])];
    let steps = SubagentTree::sidekick_steps(&turns);
    assert_eq!(steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b", "c", "d", "e"]);
    assert!(steps.iter().all(|s| s.content.is_none()));
  }

  // A later round of a thread reads back the earlier rounds first, each led by its task; another thread stays out
  #[test]
  fn a_round_shows_its_thread_up_to_itself() {
    use std::sync::Arc;

    use acpira_shared::subagents::{RelayMode, SubagentHarness};

    use crate::acp::transcript::normalize::ToolCtx;
    use crate::acp::transcript::subagent_tree::RelayOpen;

    let mut tree = SubagentTree::new(Arc::new(|_: &str| {}), ToolCtx::default(), None, None, false);
    let open = |tree: &mut SubagentTree, thread: &str, round: u32, task: &str, reply: &str| {
      let harness = SubagentHarness { agent: "claude".into(), persona: None, mode: RelayMode::Consult, thread: thread.into(), round, session_id: None, effort: None, group: None };
      let id = tree.relay_open(RelayOpen { parent: None, turn_index: 0, harness, role: "Claude".into(), title: task.into(), task: task.into(), model: None });
      let i = tree.idx(&id).unwrap();
      let reply = AgentBlock::ToolCall(empty_tool(reply.into()));
      // The node opens with an empty agent turn, which the reply fills
      match tree.nodes[i].state.turns.last_mut() {
        Some(Turn::Agent(turn)) => turn.blocks.push(reply),
        _ => tree.nodes[i].state.turns.push(Turn::Agent(AgentTurn { blocks: vec![reply], ..Default::default() })),
      }
      id
    };
    let first = open(&mut tree, "", 1, "hello", "hi");
    let thread = tree.nodes[tree.idx(&first).unwrap()].harness.as_ref().unwrap().thread.clone();
    open(&mut tree, "other", 1, "elsewhere", "no");
    let second = open(&mut tree, &thread, 2, "still there?", "yes");
    let text = |t: &Turn| match t {
      Turn::User(u) => u.text.clone(),
      Turn::Agent(a) => match &a.blocks[0] {
        AgentBlock::ToolCall(tc) => tc.id.clone(),
        _ => String::new(),
      },
    };
    let (turns, _, _) = tree.transcript(&second).unwrap();
    assert_eq!(turns.iter().map(|t| text(t)).collect::<Vec<_>>(), ["hello", "hi", "still there?", "yes"]);
    let (turns, _, _) = tree.transcript(&first).unwrap();
    assert_eq!(turns.iter().map(|t| text(t)).collect::<Vec<_>>(), ["hello", "hi"]);
  }

  #[test]
  fn sidekick_transcript_stays_per_round_without_internal_brief() {
    use std::borrow::Cow;
    use std::sync::Arc;

    use acpira_shared::subagents::{RelayMode, SIDEKICK_ID, SubagentHarness};

    use crate::acp::transcript::normalize::ToolCtx;
    use crate::acp::transcript::subagent_tree::RelayOpen;

    let mut tree = SubagentTree::new(Arc::new(|_: &str| {}), ToolCtx::default(), None, None, false);
    let open = |tree: &mut SubagentTree, thread: &str, round: u32, task: &str, reply: &str| {
      let harness = SubagentHarness {
        agent: "codex".into(),
        persona: Some(SIDEKICK_ID.into()),
        mode: RelayMode::Work,
        thread: thread.into(),
        round,
        session_id: None,
        effort: None,
        group: None,
      };
      let id = tree.relay_open(RelayOpen {
        parent: None,
        turn_index: round as usize,
        harness,
        role: "Sidekick".into(),
        title: task.into(),
        task: task.into(),
        model: None,
      });
      let i = tree.idx(&id).unwrap();
      let call = AgentBlock::ToolCall(empty_tool(reply.into()));
      match tree.nodes[i].state.turns.last_mut() {
        Some(Turn::Agent(turn)) => turn.blocks.push(call),
        _ => tree.nodes[i].state.turns.push(Turn::Agent(AgentTurn { blocks: vec![call], ..Default::default() })),
      }
      id
    };
    let first = open(&mut tree, "", 1, "internal brief 1", "step1");
    let thread = tree.nodes[tree.idx(&first).unwrap()].harness.as_ref().unwrap().thread.clone();
    let second = open(&mut tree, &thread, 2, "internal brief 2", "step2");
    let ids = |turns: &[Cow<'_, Turn>]| -> Vec<String> {
      turns
        .iter()
        .map(|t| match t.as_ref() {
          Turn::User(u) => format!("user:{}", u.text),
          Turn::Agent(a) => match &a.blocks[0] {
            AgentBlock::ToolCall(tc) => tc.id.clone(),
            _ => String::new(),
          },
        })
        .collect()
    };
    let (t1, _, _) = tree.transcript(&first).unwrap();
    let (t2, _, _) = tree.transcript(&second).unwrap();
    assert_eq!(ids(&t1), ["step1"]);
    assert_eq!(ids(&t2), ["step2"]);
    let (live, _, _) = tree.transcript_live_if_newer(&second, None).unwrap();
    let parsed: Vec<Turn> = serde_json::from_str(live.to_array_raw().0.get()).unwrap();
    assert_eq!(parsed.len(), 1);
    assert!(matches!(&parsed[0], Turn::Agent(_)));
  }
}
