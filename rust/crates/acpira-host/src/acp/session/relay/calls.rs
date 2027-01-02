//! The hub's calls: `ask_agent` for one persona or a group, `ask_caller` from a child, starting a round, and waiting on
//! a thread with progress lines

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use acpira_shared::subagents::{
  RelayMode, SIDEKICK_ID, SubagentDuty, SubagentGroup, SubagentHarness, SubagentPersona, SubagentState,
};

use super::board::{self, Board, Via};
use super::controls::{caller_access, relay_approval, relay_mode, round_mode};
use super::hooks::BeforeRelay;
use super::personas::{
  NO_SIDEKICK, SIDEKICK_CATEGORY, SIDEKICK_CONFIG, SIDEKICK_EFFORT_CATEGORY, SIDEKICK_EFFORT_CONFIG, SIDEKICK_FAST_CATEGORY, SIDEKICK_FAST_CONFIG, call_fits, idle_thread,
  node_persona, thread_persona, who,
};
use super::steer::SteerDelivery;
use super::texts::{
  answer_text, busy, caller_answers, clip, dispatched_text, final_reply, group_dispatched_text, latest_user_request, norm, question_text, round_result, stop_note,
};
use super::{
  DEFAULT_WAIT, Handoff, MAX_WAIT, Owed, Owing, PROGRESS_EVERY, Round, RoundEnd, STOP_WAIT, Start, Starting, TITLE_MAX, Waiting, caller_scope,
};
use crate::acp::session::controls::picked_controls;
use crate::acp::session::updates::current_turn_index;
use crate::acp::session::{AcpSession, Core};
use crate::acp::transcript::subagent_tree::{RelayOpen, RelayRound, RouteCtx};
use crate::handoff;
use crate::relay_roster::Roster;
use crate::relay_wire::{AskArgs, AskCallerArgs, HubReply, MAX_DEPTH, MAX_RUNNING};

impl AcpSession {
  /// The sidekick picked for this session, as the executor the hub lists first for the root: following the caller's
  /// mode, at the effort picked for it, in one conversation that later calls continue. The built-in agent's is its own
  /// `sidekick` select (picks in flight and a reopened record's value included) and runs in the built-in agent; any
  /// other CLI's is the host's select, whose pick names the CLI it runs in (`host_sidekick.rs`)
  pub(crate) fn sidekick_persona(&self) -> Option<SubagentPersona> {
    if let Some((agent, model, effort)) = self.host_sidekick() {
      return Some(self.sidekick_in(agent, model, effort, None));
    }
    let shapes = self.deps.policy.model_shapes(&self.agent);
    let (pick, effort, fast) = {
      let c = self.core.lock();
      let options = picked_controls(&c, shapes.as_ref()).options;
      let value = |id: &str, category: &str| options.iter().find(|o| o.id == id && o.category.as_deref() == Some(category)).and_then(|o| o.value.clone());
      (
        value(SIDEKICK_CONFIG, SIDEKICK_CATEGORY),
        value(SIDEKICK_EFFORT_CONFIG, SIDEKICK_EFFORT_CATEGORY),
        // A boolean option or a Standard / Fast / Ultrafast select, normalized to its canonical tier
        value(SIDEKICK_FAST_CONFIG, SIDEKICK_FAST_CATEGORY).map(|v| match v.as_str() {
          "ultrafast" => "ultrafast".to_owned(),
          "true" | "fast" | "priority" => "fast".to_owned(),
          _ => "standard".to_owned(),
        }),
      )
    };
    let pick = pick?;
    if pick.is_empty() || pick == NO_SIDEKICK {
      return None;
    }
    Some(self.sidekick_in(self.agent.clone(), pick, effort.filter(|e| !e.is_empty()), fast))
  }

  /// The sidekick persona on `model` of the CLI `agent`. What the lead is told of it and its standing instructions are
  /// the prompts `sidekick/lead` and `sidekick/brief`
  fn sidekick_in(&self, agent: String, model: String, effort: Option<String>, fast: Option<String>) -> SubagentPersona {
    let prompts = self.prompts();
    SubagentPersona {
      id: SIDEKICK_ID.into(),
      name: "Sidekick".into(),
      agent,
      model: Some(model),
      effort,
      fast,
      mode: RelayMode::Inherit,
      when: prompts.text("sidekick/lead", acpira_agent::prompt::BASE),
      brief: Some(prompts.text("sidekick/brief", acpira_agent::prompt::BASE)),
      enabled: true,
      duty: SubagentDuty::Executor,
      changes: false,
      user_request: false,
    }
  }

  /// The session's approval level as picked now (the built-in agent's `approval` select), which its sidekick copies
  fn approval_level(&self) -> Option<String> {
    let shapes = self.deps.policy.model_shapes(&self.agent);
    let c = self.core.lock();
    picked_controls(&c, shapes.as_ref()).options.into_iter().find(|o| o.id == acpira_agent::acp::APPROVAL).and_then(|o| o.value)
  }

  /// The root's access changed (its mode or approval level): a sidekick round still running takes it over at once, as
  /// a new round would; other personas keep what their round started with
  pub(crate) fn sync_sidekick_access(self: &Arc<Self>) {
    let running: Vec<_> = {
      let c = self.core.lock();
      c.relays
        .procs
        .iter()
        .filter(|(_, rp)| !rp.peer.is_empty())
        .filter_map(|(th, rp)| {
          let r = c.tree.relay_latest(th)?;
          let live = r.harness.persona.as_deref() == Some(SIDEKICK_ID) && r.state == SubagentState::Running;
          live.then(|| (th.clone(), r.node, r.harness.agent, rp.proc.clone(), rp.peer.clone(), rp.opened.clone(), rp.start_mode.clone(), rp.host.wire_mode(RelayMode::Bypass)))
        })
        .collect()
    };
    if running.is_empty() {
      return;
    }
    let me = self.clone();
    tokio::spawn(async move {
      let mode = caller_access(&me.core.lock(), me.deps.registry.protocol_id(&me.agent), None);
      let approval = me.approval_level();
      for (thread, node, agent, proc, sid, mut opened, start, bypass) in running {
        let mut notes = vec![];
        relay_approval(&proc, &sid, &mut opened, approval.as_deref(), &mut notes).await;
        // `bypass`: the mode its CLI is put in for a bypass round (`HostRun::wire_mode`)
        let wire = if mode == RelayMode::Bypass { bypass } else { mode };
        let ok = relay_mode(&proc, &sid, &mut opened, start.as_deref(), wire, me.deps.registry.protocol_id(&agent), &mut notes).await;
        if !notes.is_empty() {
          me.log(&format!("relay {thread}: sidekick access: {}", notes.join("; ")));
        }
        let mut c = me.core.lock();
        if let Some(rp) = c.relays.procs.get_mut(&thread) {
          rp.opened = opened;
          rp.mode = ok.then_some(mode);
        }
        c.tree.relay_set_mode(&node, mode);
        me.touch(&mut c);
      }
    });
  }

  /// A persona by id or name as this caller sees it: to the root, `sidekick` is its own sidekick while it has one
  fn find_persona(&self, roster: &Roster, caller: Option<&str>, id: &str) -> Option<SubagentPersona> {
    if caller.is_none()
      && id.trim().eq_ignore_ascii_case(SIDEKICK_ID)
      && let Some(p) = self.sidekick_persona()
    {
      return Some(p);
    }
    roster.find(id)
  }

  /// One `ask_agent` call from an agent of this session (the root, or a summoned child when `caller` names its thread)
  pub async fn relay_ask(self: Arc<Self>, roster: Arc<Roster>, caller: Option<String>, depth: u32, args: AskArgs, out: mpsc::UnboundedSender<HubReply>) {
    let thread = args.thread.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(id) = args.board.as_deref() && args.assignments.is_none() {
      if thread.is_some() || !args.prompt.trim().is_empty() || args.stop == Some(true) {
        let _ = out.send(HubReply::Error("Pass only board and an optional note to read or post.".into()));
        return;
      }
      let reply = Board::access(&mut self.core.lock(), id, caller.as_deref(), args.note.as_deref());
      let _ = out.send(match reply { Ok(text) => HubReply::Done(text), Err(e) => HubReply::Error(e.to_string()) });
      return;
    }
    if args.note.is_some() || (args.assignments.is_some() && (args.stop == Some(true) || thread.is_some() || args.prompt.trim().is_empty())) {
      let _ = out.send(HubReply::Error("Use board with note, or a group and a common prompt with assignments.".into()));
      return;
    }
    if let Some(th) = thread
      && let Err(e) = Board::for_thread(&self.core.lock(), th, caller.as_deref())
    {
      let _ = out.send(HubReply::Error(e.to_string()));
      return;
    }
    if args.stop == Some(true) {
      let _ = out.send(self.relay_stop(thread.unwrap_or("")).await);
      return;
    }
    let roster = roster.for_sender(self.settings_from().as_deref());
    if thread.is_none() && !args.prompt.trim().is_empty()
      && self.find_persona(&roster, caller.as_deref(), &args.agent).is_none()
      && let Some((group, members)) = roster.find_group(&args.agent)
    {
      return self.relay_group(roster, caller, depth, args, group, members, out).await;
    }
    if args.assignments.is_some() {
      let _ = out.send(HubReply::Error("Assignments require an enabled group id.".into()));
      return;
    }
    let deadline = args.wait_secs.map(Duration::from_secs).unwrap_or(DEFAULT_WAIT).min(MAX_WAIT);
    // A new task is sent off unless the call asks to wait: the ledger delivers the reply, to the root in an automatic
    // message, to a summoned caller in a follow-up within its own round (`relay_follow_ups`)
    let wait = args.wait.unwrap_or(false);
    match self.clone().relay_start(&roster, caller, depth, args, None).await {
      Ok(Start::Started { thread, persona }) if !wait => {
        let _ = out.send(HubReply::Done(dispatched_text(&thread, &persona)));
      }
      Ok(Start::Answered { thread, persona }) if !wait => {
        let _ = out.send(HubReply::Done(format!(
          "Your answer went to {} (thread: {thread}). It carries on; Acpira sends you its reply in a message when it is done.",
          who(&persona)
        )));
      }
      Ok(Start::Answered { thread, persona }) | Ok(Start::Started { thread, persona }) => self.relay_wait(&thread, None, &persona, deadline, &out).await,
      Ok(Start::Wait { thread, node, persona }) => self.relay_wait(&thread, Some(node), &persona, deadline, &out).await,
      Ok(Start::Ended(reply)) => {
        let _ = out.send(reply);
      }
      Err(e) => {
        let _ = out.send(HubReply::Error(e.to_string()));
      }
    }
  }

  /// The initiating conversation chooses the tasks. All selected workers share a board and one handoff snapshot.
  #[allow(clippy::too_many_arguments, reason = "one round's whole brief, passed once per group call")]
  async fn relay_group(
    self: Arc<Self>,
    roster: Arc<Roster>,
    caller: Option<String>,
    depth: u32,
    args: AskArgs,
    group: SubagentGroup,
    members: Vec<SubagentPersona>,
    out: mpsc::UnboundedSender<HubReply>,
  ) {
    let deadline = args.wait_secs.map(Duration::from_secs).unwrap_or(DEFAULT_WAIT).min(MAX_WAIT);
    if depth >= MAX_DEPTH {
      let _ = out.send(HubReply::Error(format!("Summoned agents may not summon further than {MAX_DEPTH} levels deep.")));
      return;
    }
    let jobs = match board::plan(&self.core.lock(), &group, &members, args.assignments.as_deref(), caller.as_deref(), args.board.as_deref()) {
      Ok(jobs) => jobs,
      Err(e) => {
        let _ = out.send(HubReply::Error(e.to_string()));
        return;
      }
    };
    let board = args.board.clone().unwrap_or_else(crate::util::random_uuid);
    let running = self.core.lock().tree.relay_running().len();
    if running + jobs.len() > MAX_RUNNING {
      let _ = out.send(HubReply::Error(format!(
        "{} has {} members, but {running} summoned agents are already running in this session (at most {MAX_RUNNING} at once). \
Wait for some of them first: call ask_agent with their thread and an empty prompt.",
        group.name,
        jobs.len()
      )));
      return;
    }
    let pack = if members.iter().any(|p| args.changes.unwrap_or(p.changes) && jobs.iter().any(|j| j.member == p.id)) {
      let scope = caller_scope(&self.core.lock(), caller.as_deref());
      let recipe = handoff::recipe_in(&roster.dir());
      let built = self.handoff_build(scope.as_ref(), &recipe, &crate::acp::transport::cancel::Cancel::new()).await.unwrap_or_else(|e| {
        self.log(&format!("relay group {}: handoff pack: {e:#}", group.id));
        None
      });
      Some(Arc::new(built))
    } else {
      None
    };
    let user_request = if args.user_request != Some(false) {
      Some(Arc::new(self.resolve_user_request(caller.as_deref())))
    } else {
      None
    };
    let mut started: Vec<(String, SubagentPersona)> = vec![];
    let mut refused: Vec<String> = vec![];
    for job in jobs {
      let setting = group.member_settings.get(&job.member);
      let via = Via {
        group: group.id.clone(), board: board.clone(), task: job.task,
        role: setting.map(|s| s.role.clone()).unwrap_or_default(), limit: setting.map_or(1, |s| s.limit),
        pack: pack.clone(), user_request: user_request.clone(),
      };
      let one = AskArgs {
        agent: job.member.clone(), new_thread: Some(true), thread: None, answers: None, assignments: None,
        title: (!via.task.is_empty()).then(|| via.task.clone()).or_else(|| args.title.clone()), ..args.clone()
      };
      match self.clone().relay_start(&roster, caller.clone(), depth, one, Some(via)).await {
        Ok(Start::Started { thread, persona }) => started.push((thread, persona)),
        Ok(_) => {}
        Err(e) => refused.push(format!("{}: {e}", job.member)),
      }
    }
    let refused_text = (!refused.is_empty()).then(|| format!("Could not start: {}", refused.join(" ")));
    if started.is_empty() {
      let _ = out.send(HubReply::Error(format!("No member of {} could start. {}", group.name, refused.join(" "))));
      return;
    }
    if !args.wait.unwrap_or(false) {
      let text = format!("{}\nBoard: {board}", group_dispatched_text(&group, &started));
      let _ = out.send(HubReply::Done(refused_text.map(|r| format!("{text} {r}")).unwrap_or(text)));
      return;
    }
    let Some(replies) = self.relay_wait_all(&started, deadline, &out).await else { return };
    let mut parts = vec![format!("The replies of {} ({} of its members):", group.name, started.len())];
    for ((_, persona), r) in started.iter().zip(replies) {
      let text = match r {
        HubReply::Done(t) | HubReply::Error(t) => t,
        _ => continue,
      };
      parts.push(format!("## {}\n\n{text}", who(persona)));
    }
    parts.extend(refused_text);
    parts.push(format!("Board: {board}"));
    let _ = out.send(HubReply::Done(parts.join("\n\n")));
  }

  /// Waits on several threads at once, each the way a single call would (`relay_wait`), with progress lines naming whose
  /// they are. Answers each thread's final line, in order; None once the call was abandoned
  async fn relay_wait_all(self: &Arc<Self>, threads: &[(String, SubagentPersona)], deadline: Duration, out: &mpsc::UnboundedSender<HubReply>) -> Option<Vec<HubReply>> {
    let (tx, mut rx) = mpsc::unbounded_channel::<(usize, HubReply)>();
    for (i, (thread, persona)) in threads.iter().enumerate() {
      let (one, mut lines) = mpsc::unbounded_channel::<HubReply>();
      let (s, th, p) = (self.clone(), thread.clone(), persona.clone());
      tokio::spawn(async move { s.relay_wait(&th, None, &p, deadline, &one).await });
      let tx = tx.clone();
      tokio::spawn(async move {
        while let Some(r) = lines.recv().await {
          if tx.send((i, r)).is_err() {
            break;
          }
        }
      });
    }
    drop(tx);
    let mut finals: Vec<Option<HubReply>> = vec![None; threads.len()];
    while let Some((i, r)) = rx.recv().await {
      match r {
        HubReply::Progress(line) => {
          if out.send(HubReply::Progress(format!("{}: {line}", threads[i].1.name))).is_err() {
            return None;
          }
        }
        r => finals[i] = Some(r),
      }
    }
    Some(finals.into_iter().zip(threads).map(|(r, (_, p))| r.unwrap_or_else(|| HubReply::Error(format!("{} stopped.", who(p))))).collect())
  }

  /// `ask_caller` from the CLI of a summoned thread: the question becomes a card on the thread's running round and travels
  /// like one its CLI asked itself (a call waiting on the thread, the automatic message, the user's card). No answer
  /// within the client's bound settles it skipped, and the child goes on with an assumption it states
  pub async fn relay_ask_caller(self: Arc<Self>, thread: String, args: AskCallerArgs, out: mpsc::UnboundedSender<HubReply>) {
    use acpira_shared::transcript::{Question, QuestionKind, QuestionOption, QuestionOutcome};
    let text = args.question.trim().to_owned();
    if text.is_empty() {
      let _ = out.send(HubReply::Error("`question` is empty: say what you need decided.".into()));
      return;
    }
    let deadline = args.wait_secs.map(Duration::from_secs).unwrap_or(DEFAULT_WAIT).min(MAX_WAIT);
    let mut options: Vec<QuestionOption> = vec![];
    for label in args.options.iter().map(|o| o.trim()).filter(|o| !o.is_empty()) {
      if !options.iter().any(|o| o.label == label) {
        options.push(QuestionOption { id: label.to_owned(), label: label.to_owned(), description: None });
      }
    }
    let kind = if options.is_empty() { QuestionKind::Text } else { QuestionKind::Single };
    let question = Question { id: "answer".into(), title: None, text, kind, options, other: None, numeric: None, required: None };
    let opened = {
      let mut c = self.core.lock();
      match c.tree.relay_latest(&thread) {
        Some(RelayRound { node, state: SubagentState::Running, .. }) if Self::relay_question(&c, &node).is_none() => Ok(self.open_caller_question(&mut c, &node, vec![question])),
        Some(RelayRound { state: SubagentState::Running, .. }) => Err("You already have a question waiting for an answer; wait for it before asking another."),
        _ => Err("Your round is over, so there is no caller waiting to answer."),
      }
    };
    let (mut rx, block) = match opened {
      Ok(o) => o,
      Err(e) => {
        let _ = out.send(HubReply::Error(e.into()));
        return;
      }
    };
    // With the root idle, the automatic message carries the question now
    self.relay_nudge();
    let until = tokio::time::Instant::now() + deadline;
    let mut tick = tokio::time::interval(PROGRESS_EVERY);
    tick.tick().await;
    let reply = loop {
      tokio::select! {
        r = &mut rx => break r.ok(),
        // A progress line that cannot be written: the tool call was abandoned
        _ = tick.tick() => if out.send(HubReply::Progress("Waiting for an answer".into())).is_err() {
          self.close_question(&block, QuestionOutcome::Cancelled);
          return;
        },
        _ = tokio::time::sleep_until(until) => {
          self.close_question(&block, QuestionOutcome::Skipped);
          let _ = out.send(HubReply::Done(
            "No answer came in time. Go on with the most reasonable assumption, and state it in your final reply.".into(),
          ));
          return;
        }
      }
    };
    let _ = out.send(match reply {
      Some(v) if v.get("cancelled").is_some() || v.is_null() => HubReply::Error("The question was withdrawn: your round is being stopped.".into()),
      Some(v) => match v.get("answers").and_then(|a| a.get("answer")).filter(|_| v.get("skipped") != Some(&Value::Bool(true))) {
        Some(a) => HubReply::Done(format!("Answer: {}", answer_text(a))),
        None => HubReply::Done("The question was skipped. Go on with the most reasonable assumption, and state it in your final reply.".into()),
      },
      None => HubReply::Error("The question was withdrawn: your round is being stopped.".into()),
    });
  }

  async fn relay_start(self: Arc<Self>, roster: &Roster, caller: Option<String>, depth: u32, args: AskArgs, via: Option<Via>) -> Result<Start> {
    if depth >= MAX_DEPTH {
      return Err(anyhow!("Summoned agents may not summon further than {MAX_DEPTH} levels deep."));
    }
    let requested_thread = args.thread.as_deref().map(str::trim).filter(|x| !x.is_empty());
    let mut thread = requested_thread.map(str::to_owned);
    let prompt = args.prompt.trim().to_owned();
    let early = args.early == Some(true);
    // `answers` holding no answer counts as left out: a client that fills in every parameter (a strict schema) sends
    // `answers: []` with a plain follow-up, which must not read as an answer to a question nobody asked
    let answers = args.answers.as_deref().filter(|a| a.iter().any(|x| !x.trim().is_empty()));
    // A guided worker, scout, or executor keeps its conversation: a new task without `thread` continues the idle one
    // this caller started unless the call asks for a fresh start or explicitly requests round-1 user_request passthrough
    if thread.is_none() && !prompt.is_empty() && args.new_thread != Some(true) && args.user_request != Some(true)
      && let Some(p) = self.find_persona(roster, caller.as_deref(), &args.agent).filter(|p| p.duty.keeps_thread())
    {
      thread = idle_thread(&self.core.lock(), &p, caller.as_deref());
    }
    let mut latest = thread.as_deref().and_then(|th| self.core.lock().tree.relay_latest(th));
    // A sidekick picked in another CLI since its thread began is another agent: a new task starts its own conversation
    // there instead of failing on the old one
    if !prompt.is_empty()
      && let Some(r) = latest.as_ref().filter(|r| r.harness.persona.as_deref() == Some(SIDEKICK_ID) && r.state != SubagentState::Running)
      && self.sidekick_persona().is_some_and(|p| p.agent != r.harness.agent)
    {
      thread = None;
      latest = None;
    }
    if thread.is_some() && latest.is_none() {
      return Err(anyhow!("Unknown thread {}. Start a new one by leaving `thread` out.", thread.unwrap_or_default()));
    }
    // Waiting on a thread or reading its last round goes by the node alone: a persona edited or removed since then
    // does not take a finished answer away
    if let Some(RelayRound { node, harness: h, persona: name, state, .. }) = &latest {
      let th = thread.clone().unwrap_or_default();
      let shown = node_persona(h, name.as_deref());
      if *state == SubagentState::Running {
        // A task that implicitly picked an idle thread cannot steer a competing call that just claimed it.
        if requested_thread.is_none() {
          return Err(busy(&shown, &th));
        }
        // A child waiting on a question: `answers` (or a prompt, for a single question) answers it, like the user's card
        let open = { Self::relay_question(&self.core.lock(), node) };
        if let Some((block, questions)) = open
          && (answers.is_some() || !prompt.is_empty())
        {
          let answers = caller_answers(&questions, answers, &prompt).map_err(|e| anyhow!("{} {e}", who(&shown)))?;
          self.answer_questions(&block, &answers, false);
          self.core.lock().relays.told.insert(block);
          return Ok(Start::Answered { thread: th, persona: shown });
        }
        if answers.is_some() {
          return Err(anyhow!("{} has no open question now (the user may have answered it already).", who(&shown)));
        }
        if prompt.is_empty() {
          return Ok(Start::Wait { thread: th, node: node.clone(), persona: shown });
        }
        let delivery = self.relay_steer(node, &th, prompt).await?;
        return Ok(if args.wait == Some(true) {
          Start::Wait { thread: th, node: node.clone(), persona: shown }
        } else {
          Start::Ended(HubReply::Done(match delivery {
            SteerDelivery::Sent => format!("Guidance sent to {} (thread: {th}). Its round continues.", who(&shown)),
            SteerDelivery::Queued(hold) => format!(
              "Guidance queued for {} (thread: {th}): {}. Its round continues; do not resend it.",
              who(&shown),
              hold.queued_note()
            ),
          }))
        });
      }
      if answers.is_some() {
        return Err(anyhow!("{} has no open question: its round is over.", who(&shown)));
      }
      if prompt.is_empty() {
        let mut c = self.core.lock();
        c.relays.read(node);
        let end = round_result(&c, node);
        return Ok(Start::Ended(final_reply(end, &th, &shown)));
      }
    }
    // A new round: the thread's persona as it is set now, else the named one
    let persona = match &latest {
      Some(RelayRound { harness: h, persona: name, .. }) => thread_persona(roster, self.sidekick_persona(), h, name.as_deref())?,
      None if args.agent.trim().is_empty() => return Err(anyhow!("Name the agent to summon (`agent`), or a `thread` to continue.")),
      None => self.find_persona(roster, caller.as_deref(), &args.agent).ok_or_else(|| {
        let sidekick = caller.is_none().then(|| self.sidekick_persona()).flatten();
        let ids: Vec<String> = sidekick.into_iter().chain(roster.enabled()).map(|p| p.id).collect();
        anyhow!("No subagent named {:?}. Available: {}.", args.agent, if ids.is_empty() { "none".into() } else { ids.join(", ") })
      })?,
    };
    if prompt.is_empty() {
      return Err(anyhow!("`prompt` is empty: say what {} should do.", who(&persona)));
    }
    // The sidekick is the root's other half, not a helper the root hands access to: it runs in the root's access as it
    // is now, whatever the call asks, and with the root's approval level (the built-in agent's `approval` select)
    let sidekick = persona.id == SIDEKICK_ID;
    let asked = if sidekick { None } else { args.mode.as_deref() };
    let mode = round_mode(persona.mode, asked, || caller_access(&self.core.lock(), self.deps.registry.protocol_id(&self.agent), caller.as_deref()));
    let approval = if sidekick { self.approval_level() } else { None };
    if self.deps.registry.try_get(&persona.agent).is_none() {
      return Err(anyhow!("{} runs in {:?}, which is not an agent Acpira knows.", persona.name, persona.agent));
    }
    // `changes` decides, else the persona's switch; a thread that was handed the pack keeps hearing what moved since
    let told = thread.as_deref().is_some_and(|th| self.core.lock().relays.packs.contains_key(th));
    let handoff = args.changes.unwrap_or(persona.changes || told).then(|| Handoff {
      scope: caller_scope(&self.core.lock(), caller.as_deref()),
      recipe: handoff::recipe_in(&roster.dir()),
      shared: via.as_ref().and_then(|v| v.pack.clone()),
    });
    let round = latest.as_ref().map(|r| r.harness.round + 1).unwrap_or(1);
    let peer = latest.as_ref().and_then(|r| r.native.clone());
    // Freeze any eligible raw user request once for round 1 (root reads the latest user turn; nested calls only forward
    // their caller's frozen snapshot), then run `beforeRelay` scripts, decision rules, and built-in semantic routing
    let candidate_user_request = if round == 1 && args.user_request != Some(false) {
      match via.as_ref().and_then(|v| v.user_request.as_ref()) {
        Some(shared) => shared.as_ref().clone(),
        None => self.resolve_user_request(caller.as_deref()),
      }
    } else {
      None
    };
    // Capture an active calling parent round and its cancel token before awaiting hooks so stopping the parent aborts
    // the wait and prevents admitting a child after the parent stopped or changed state
    let caller_guard = {
      let c = self.core.lock();
      if c.relays.closed {
        return Err(anyhow!("This Acpira session is closing."));
      }
      match caller.as_deref() {
        Some(th) => match c.tree.relay_latest(th) {
          Some(cur) if cur.state == SubagentState::Cancelled || c.tree.relay_cancel_requested(&cur.node) => {
            return Err(anyhow!("The calling subagent round was stopped."));
          }
          Some(cur) if cur.state == SubagentState::Running => {
            let cancel = c.relays.cancels.get(&cur.node).cloned();
            Some((cur.node, cancel))
          }
          _ => None,
        },
        None => None,
      }
    };
    // Keep the common prompt as the MCP row anchor. The scoped task reaches both the policy hooks and the CLI.
    let scoped = via.as_ref().filter(|v| !v.task.is_empty()).map(|v| format!("{prompt}\n\nYour assignment: {}", v.task));
    let before_fut = self.relay_before(BeforeRelay {
      caller: caller.as_deref(),
      depth,
      round,
      persona: &persona,
      mode,
      prompt: scoped.as_deref().unwrap_or(&prompt),
      changes: handoff.is_some(),
      user_request_explicit: args.user_request,
      user_request_preview: candidate_user_request.as_ref().map(|u| u.text.as_str()),
    });
    let mut brief = match caller_guard.as_ref().and_then(|(_, c)| c.as_ref()) {
      Some(parent_cancel) => tokio::select! {
        biased;
        _ = parent_cancel.cancelled() => return Err(anyhow!("The calling subagent round was stopped.")),
        res = before_fut => res?,
      },
      None => before_fut.await?,
    };
    let continuation = latest.as_ref().and_then(|r| r.harness.group.as_deref()).map(|id| {
      let (group, _) = roster.find_group(id).filter(|(g, _)| g.members.contains(&persona.id))
        .ok_or_else(|| anyhow!("This worker is no longer available in group {id}."))?;
      let setting = group.member_settings.get(&persona.id);
      let board = Board::for_thread(&self.core.lock(), requested_thread.unwrap_or_default(), caller.as_deref())?
        .ok_or_else(|| anyhow!("The previous task board has expired. Start a new group task."))?;
      Ok::<_, anyhow::Error>(Via {
        group: id.into(), board, task: String::new(), role: setting.map(|s| s.role.clone()).unwrap_or_default(),
        limit: setting.map_or(1, |s| s.limit), pack: None, user_request: None,
      })
    }).transpose()?;
    let via = via.or(continuation);
    if let Some(v) = &via {
      let role = if v.role.is_empty() { "as assigned by the caller" } else { &v.role };
      brief.extra_context.push(self.prompts().render("relay/board", acpira_agent::prompt::BASE, &[
        ("board", &v.board), ("member", &persona.id), ("role", role),
      ]));
    }
    let title = args.title.as_deref().map(str::trim).filter(|x| !x.is_empty()).map(|x| clip(x, TITLE_MAX)).unwrap_or_else(|| clip(&brief.prompt, TITLE_MAX));
    let user_request = candidate_user_request.filter(|_| brief.user_request);
    let (tx, rx) = watch::channel::<RoundEnd>(None);
    let cancel = crate::acp::transport::cancel::Cancel::new();
    // Everything that decides whether the round may start, and the round's registration, happen under one lock: two
    // calls on one thread cannot both start a round, and a waiter always finds the round it was told about
    let (node, thread, starting, input) = {
      let mut c = self.core.lock();
      if c.relays.closed {
        return Err(anyhow!("This Acpira session is closing."));
      }
      if let Some((caller_node, _)) = &caller_guard {
        let still_running = caller.as_deref().and_then(|th| c.tree.relay_latest(th)).is_some_and(|cur| {
          cur.node == *caller_node && cur.state == SubagentState::Running && !c.tree.relay_cancel_requested(&cur.node)
        });
        if !still_running {
          return Err(anyhow!("The calling subagent round was stopped."));
        }
      }
      if let (Some(th), Some(RelayRound { node: was, .. })) = (&thread, &latest) {
        let now = c.tree.relay_latest(th);
        if !now.as_ref().is_some_and(|r| r.node == *was && r.state != SubagentState::Running) {
          return Err(busy(&persona, th));
        }
      }
      let running = c.tree.relay_running().len();
      if running >= MAX_RUNNING {
        return Err(anyhow!(
          "{running} summoned agents are already running in this session (at most {MAX_RUNNING}). Wait for one first: call ask_agent with its thread and an empty prompt."
        ));
      }
      if let Some(v) = &via {
        board::check_limit(&c, &v.group, &persona.id, v.limit, 1)?;
      }
      let parent = caller.as_deref().and_then(|th| c.tree.relay_latest(th)).map(|r| r.node);
      let turn_index = current_turn_index(&c);
      let harness = SubagentHarness {
        agent: persona.agent.clone(),
        persona: Some(persona.id.clone()),
        mode,
        thread: thread.clone().unwrap_or_default(),
        round,
        session_id: peer.clone(),
        effort: None,
        group: via.as_ref().map(|v| v.group.clone()),
      };
      let model = persona.model.clone();
      let node = c.tree.relay_open(RelayOpen { parent, turn_index, harness, role: persona.name.clone(), title, task: brief.prompt.clone(), model });
      brief.commit_context(&mut c.relays);
      let thread = c.tree.relay_thread_of(&node).unwrap_or_else(|| node.clone());
      if let Some(v) = &via && round == 1 {
        Board::join(&mut c, v, caller.as_deref(), &thread, &persona.id, &prompt);
      }
      // A root row still names the caller's original prompt, even if a plugin rewrote the task.
      let opened = c.tree.relay_latest(&thread).map(|r| r.harness);
      let pending = opened.and_then(|h| {
        c.relays.calls.iter().position(|p| p.turn_index == turn_index && norm(&p.prompt) == norm(&prompt) && call_fits(&p.agent, p.thread.as_deref(), &h, Some(&persona.name)))
      });
      if let Some(i) = pending {
        let call = c.relays.calls.remove(i);
        let Core { tree, state, .. } = &mut *c;
        tree.relay_link_call(&node, &call.tool_call_id, &mut RouteCtx { turn_index, root_turns: &mut state.turns });
      } else if caller.is_none() && prompt != brief.prompt {
        c.relays.rewrites.retain(|w| w.turn_index >= turn_index);
        c.relays.rewrites.push(super::PendingRewrite {
          node: node.clone(), thread: thread.clone(), round, turn_index, original: norm(&prompt),
        });
      }
      if let Some(rp) = c.relays.procs.get_mut(&thread) {
        rp.idle_since = None;
      }
      c.relays.rounds.insert(thread.clone(), rx);
      if let Some(req) = &user_request {
        c.relays.user_requests.insert(thread.clone(), req.clone());
      }
      let input = c.relays.open_input(&node);
      c.relays.cancels.insert(node.clone(), cancel.clone());
      let cohort = match caller.as_deref() {
        None => turn_index,
        Some(th) => c.relays.follow_ups.get(th).copied().unwrap_or(0),
      };
      c.relays.ledger.push(Owing { node: node.clone(), owner: caller.clone(), cohort, state: Owed::Running, early });
      // Counted from here until its process is registered or ended, so a close right now still waits for it
      let starting = Starting::enter(&c.relays.starting);
      self.touch(&mut c);
      (node, thread, starting, input)
    };
    let me = self.clone();
    let round = Round {
      thread: thread.clone(),
      node,
      caller,
      round,
      hooks: brief.hooks,
      persona: persona.clone(),
      mode,
      approval,
      settings_from: roster.sender().map(str::to_owned),
      peer,
      depth,
      prompt: brief.prompt,
      handoff,
      user_request,
      extra_context: brief.extra_context,
      review_frame: brief.review_frame,
      cancel,
    };
    tokio::spawn(async move {
      let end = me.clone().relay_round(&round, starting, input).await;
      let reply = {
        let mut c = me.core.lock();
        match &end {
          Ok(stop) => {
            let cancelled = stop == "cancelled" || c.tree.relay_cancel_requested(&round.node);
            if !cancelled {
              if let Some(note) = stop_note(stop) {
                c.relays.notes.entry(round.node.clone()).or_default().push(note);
              }
              if let Some(ts) = acpira_shared::transcript::TurnStop::parse(stop).filter(|ts| *ts != acpira_shared::transcript::TurnStop::EndTurn) {
                c.tree.relay_seal_turn(&round.node, ts);
              }
            }
            c.tree.relay_end(&round.node, if cancelled { SubagentState::Cancelled } else { SubagentState::Completed }, None);
          }
          Err(e) => {
            if c.tree.relay_cancel_requested(&round.node) {
              c.tree.relay_end(&round.node, SubagentState::Cancelled, None);
            } else {
              c.tree.relay_end(&round.node, SubagentState::Failed, Some(e.to_string()));
            }
          }
        }
        let waited = c.relays.waiters.contains_key(&round.node);
        if let Some(o) = c.relays.owing(&round.node).filter(|o| o.state == Owed::Running) {
          o.state = if waited { Owed::Read } else { Owed::Unread };
        }
        me.drain_terminal(&mut c);
        c.relays.rounds.remove(&round.thread);
        if let Some(rp) = c.relays.procs.get_mut(&round.thread) {
          rp.idle_since = Some(tokio::time::Instant::now());
        }
        c.relays.inputs.remove(&round.node);
        c.relays.cancels.remove(&round.node);
        c.relays.ended.send_modify(|n| *n += 1);
        me.touch(&mut c);
        round_result(&c, &round.node)
      };
      let _ = tx.send(Some(reply));
      me.relay_settled();
    });
    Ok(Start::Started { thread, persona })
  }

  /// `stop`: cancel the thread's running round the way the user's stop does, then wait briefly for it to end so the
  /// call answers with its last words. A round that ends while this call waits counts as read, so no automatic message
  /// repeats it; one that has not ended by then is still delivered when it does
  async fn relay_stop(self: &Arc<Self>, thread: &str) -> HubReply {
    let th = thread.trim();
    if th.is_empty() {
      return HubReply::Error("`stop` needs the `thread` to stop.".into());
    }
    let Some(RelayRound { node, harness: h, persona: name, state, .. }) = self.core.lock().tree.relay_latest(th) else {
      return HubReply::Error(format!("Unknown thread {th}."));
    };
    let shown = who(&node_persona(&h, name.as_deref()));
    // Said how the last round ended: "nothing to stop" alone reads to the caller as if that agent had never run,
    // and the user's own stop (or a round that never started) then gets reported back as a stop that did nothing
    if state != SubagentState::Running {
      let ended = match state {
        SubagentState::Cancelled => "was already stopped".to_owned(),
        SubagentState::Failed => {
          let why = self.core.lock().tree.relay_outcome(&node).and_then(|(.., e)| e).unwrap_or_default();
          if why.trim().is_empty() { "failed".to_owned() } else { format!("failed: {}", why.trim()) }
        }
        SubagentState::Disconnected => "lost its process".to_owned(),
        _ => "already finished".to_owned(),
      };
      return HubReply::Done(format!("{shown}'s last round {ended} (thread: {th}). Nothing of it is running, so there is nothing to stop."));
    }
    let rx = {
      let mut c = self.core.lock();
      let rx = c.relays.rounds.get(th).cloned();
      if rx.is_some() {
        *c.relays.waiters.entry(node.clone()).or_default() += 1;
      }
      rx
    };
    self.cancel_subagent(&node).await;
    if let Some(mut rx) = rx {
      let _waiting = Waiting { session: self, node: &node };
      let _ = tokio::time::timeout(STOP_WAIT, rx.wait_for(Option::is_some)).await;
    }
    let mut c = self.core.lock();
    let end = match c.tree.relay_outcome(&node) {
      Some((SubagentState::Running, ..)) => {
        return HubReply::Done(format!(
          "Asked {shown} to stop (thread: {th}); it has not confirmed yet. Acpira sends you how it ended in a message."
        ));
      }
      Some(_) => {
        c.relays.read(&node);
        round_result(&c, &node)
      }
      None => Err("is gone.".into()),
    };
    HubReply::Done(match end {
      Ok(reply) => format!("{shown} finished before the stop reached it (thread: {th}). Its reply:\n\n{}", reply.trim()),
      Err(e) => format!("{shown} {e}\n\nThe thread ({th}) stays open: pass it with a new prompt to go on."),
    })
  }

  /// Wait for the thread's running round up to the deadline, with progress lines meanwhile
  async fn relay_wait(&self, thread: &str, node: Option<String>, persona: &SubagentPersona, deadline: Duration, out: &mpsc::UnboundedSender<HubReply>) {
    let (node, rx) = {
      let mut c = self.core.lock();
      let latest = c.tree.relay_latest(thread).map(|r| r.node);
      let Some(node) = node.or_else(|| latest.clone()) else {
        let _ = out.send(final_reply(Err("is gone.".into()), thread, persona));
        return;
      };
      let rx = c.relays.rounds.get(thread).filter(|_| latest.as_ref() == Some(&node)).cloned();
      if rx.is_some() {
        *c.relays.waiters.entry(node.clone()).or_default() += 1;
      }
      (node, rx)
    };
    let Some(mut rx) = rx else {
      // The round ended between the call's check and now: its outcome is on the node
      let _ = out.send(self.relay_read(&node, thread, persona));
      return;
    };
    let _waiting = Waiting { session: self, node: &node };
    let mut asked = self.core.lock().relays.asked.subscribe();
    asked.borrow_and_update();
    let until = tokio::time::Instant::now() + deadline;
    let mut tick = tokio::time::interval(PROGRESS_EVERY);
    tick.tick().await;
    loop {
      if rx.borrow().is_some() {
        let _ = out.send(self.relay_read(&node, thread, persona));
        return;
      }
      // The child asks something: the call answers with the question, so the caller can answer it
      if let Some(text) = self.relay_asking(&node, thread, persona) {
        let _ = out.send(HubReply::Done(text));
        return;
      }
      tokio::select! {
        r = asked.changed() => if r.is_err() { return; },
        r = rx.changed() => if r.is_err() { let _ = out.send(HubReply::Error(format!("{} stopped.", who(persona)))); return; },
        _ = tick.tick() => {
          if out.send(HubReply::Progress(self.core.lock().tree.activity(&node).unwrap_or_else(|| "Working".into()))).is_err() {
            return;
          }
        }
        _ = tokio::time::sleep_until(until) => {
          let latest = self.core.lock().tree.activity(&node).map(|a| format!("; latest: {a}")).unwrap_or_default();
          // The caller is owed the reply anyway, unless its entry was settled meanwhile
          let still_owed = {
            let c = self.core.lock();
            c.relays.ledger.iter().any(|o| o.node == node && o.state == Owed::Running)
          };
          let next = if still_owed {
            "Acpira sends you its reply in a message when it is done: carry on with other work or end your turn, and do not poll."
          } else {
            "Call ask_agent again with this thread and an empty prompt to keep waiting for its reply."
          };
          let _ = out.send(HubReply::Done(format!("{} is still working (thread: {thread}{latest}). {next}", who(persona))));
          return;
        }
      }
    }
  }

  /// The question the thread's running round waits on, as a call answers it (marked told)
  fn relay_asking(&self, node: &str, thread: &str, persona: &SubagentPersona) -> Option<String> {
    let mut c = self.core.lock();
    let (block, questions) = Self::relay_question(&c, node)?;
    c.relays.told.insert(block);
    Some(question_text(&questions, thread, persona))
  }

  /// The round this call was waiting on, even if the thread already moved on.
  fn relay_read(&self, node: &str, thread: &str, persona: &SubagentPersona) -> HubReply {
    let mut c = self.core.lock();
    c.relays.read(node);
    final_reply(round_result(&c, node), thread, persona)
  }

  /// Freeze the raw user request for a new round: root calls read the latest non-automatic user turn; nested calls
  /// only forward the frozen snapshot their own calling thread already received so omitted or newer root turns never leak
  fn resolve_user_request(&self, caller: Option<&str>) -> Option<super::texts::UserRequestContext> {
    let shapes = self.deps.policy.model_shapes(&self.agent);
    let c = self.core.lock();
    match caller {
      Some(caller_thread) => {
        let mut inherited = c.relays.user_requests.get(caller_thread)?.clone();
        if let Some(r) = c.tree.relay_latest(caller_thread) {
          let name = r.persona.as_deref().unwrap_or(&r.harness.agent);
          inherited.caller = format!("{name} ({})", r.harness.agent);
        }
        Some(inherited)
      }
      None => {
        let cli = self.deps.registry.try_get(&self.agent).map(|d| d.name.as_str()).unwrap_or(&self.agent);
        let model = picked_controls(&c, shapes.as_ref())
          .options
          .into_iter()
          .find(|o| o.category.as_deref() == Some("model"))
          .and_then(|o| o.value);
        let caller_label = match model.filter(|m| !m.is_empty()) {
          Some(m) => format!("{cli} ({m})"),
          None => cli.to_owned(),
        };
        latest_user_request(&c.state.turns, &self.id, caller_label)
      }
    }
  }
}
