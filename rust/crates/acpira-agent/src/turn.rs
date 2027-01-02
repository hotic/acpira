//! One turn: the user's prompt, then model calls and tool rounds until the model stops. The configuration, tool set,
//! system prompt and model parameters are read once at the start and stay fixed for the turn; a settings change applies
//! from the next one.
//!
//! Cancellation: `session/cancel` fires the turn's signal, the turn answers `cancelled` at once and sends nothing after
//! it. Its future is dropped, which kills a running command's process group; a model stream's reading thread notices
//! the closed channel at its next chunk and drops the connection. The history keeps what finished, plus the cut-off
//! text and a "cancelled" result for every tool call left without one, so the next request is well formed
//!
//! Steering (`steer.rs`): a message the client steers in while the turn runs goes in front of the turn's next model
//! call, and a stop that would end the turn (a reply without tool calls, a rejected card) does not while one waits

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use acpira_rpc::cancel::Cancel;
use acpira_rpc::rpc::RpcError;

use crate::acp::{Server, Session};
#[cfg(test)]
use crate::acp::SessionState;
pub(crate) use crate::acp::settle;
use crate::compact::{self, Policy, Reason};
pub use crate::config::limits;
pub use crate::defs::{DEFAULT_CONTEXT, prompt_parts, user_home};
pub(crate) use crate::defs::prompt_text;
use crate::goal;
use crate::llm::{self, Event, Item, LlmError, Part, Request, StopReason, Usage};
#[cfg(test)]
use crate::llm::ToolCall;
use crate::modes;
use crate::skills;
use crate::tools;
pub(crate) use crate::tools::names::kind_of;

mod approval;
mod arg_path;
mod calls;
mod repeat;
mod request;
mod riders;
mod setup;

use self::calls::{Flow, RoundState, ToolPolicy, call_title, hidden, mcp_meta, run_tools};
use self::repeat::RepeatGuard;
use self::request::{
  EMPTY_REPLY, MAX_ATTEMPTS, Unfinished, approx, describe, empty_reply, log_request, log_view, max_tokens, request_event, retriable,
  retry_delay, retry_notice, stream_idle,
};
pub(crate) use self::setup::opened_context;
use self::setup::{
  compact_history, offers_ask, plugin_tools, refresh_limits, report_usage, send_usage, setup, sidekick_note, sidekick_unlisted,
  summary_call,
};

/// Misnamed tool calls taken as the tool they map to, per turn; later ones get the error so a confused model stops
const MAX_CORRECTIONS: u32 = 2;

/// Minimum observable decode span for a single call before falling back to an earlier marker or full call time
const MIN_CALL_DECODE: Duration = Duration::from_millis(200);

/// Per-call timing marks used to compute `_meta.usage.decodeMs`
struct CallClock {
  started: Instant,
  first_output: Option<Instant>,
  last_output: Option<Instant>,
  first_reasoning_start: Option<Instant>,
  first_alive: Option<Instant>,
  raw_reasoning: bool,
}

impl CallClock {
  fn start(started: Instant) -> Self {
    Self { started, first_output: None, last_output: None, first_reasoning_start: None, first_alive: None, raw_reasoning: false }
  }

  fn observe(&mut self, ev: &Event) {
    match ev {
      Event::Text(_) | Event::Reasoning(_) | Event::ToolCallStart { .. } | Event::ToolCallArgs { .. } => {
        let now = Instant::now();
        self.first_output.get_or_insert(now);
        self.last_output = Some(now);
        self.raw_reasoning |= matches!(ev, Event::Reasoning(_));
      }
      Event::ReasoningStart if self.first_output.is_none() => {
        self.first_reasoning_start.get_or_insert_with(Instant::now);
      }
      Event::Alive if self.first_output.is_none() => {
        self.first_alive.get_or_insert_with(Instant::now);
      }
      _ => {}
    }
  }

  /// Prefer the exact visible stream span when every billed token streamed; otherwise fall back per call to the
  /// reasoning-start marker, a pre-output watchdog pulse, or the full call duration so hidden reasoning and buffered
  /// tool bursts neither inflate TPS nor erase it
  fn finish(self, done_at: Instant, usage: Option<Usage>) -> Duration {
    let clean_stream = usage.is_some_and(|u| u.reasoning == 0 || self.raw_reasoning);
    if clean_stream
      && let Some((first, last)) = self.first_output.zip(self.last_output)
    {
      let span = last.saturating_duration_since(first);
      if span >= MIN_CALL_DECODE {
        return span;
      }
    }
    for mark in [self.first_reasoning_start, self.first_alive].into_iter().flatten() {
      let span = done_at.saturating_duration_since(mark);
      if span >= MIN_CALL_DECODE {
        return span;
      }
    }
    done_at.saturating_duration_since(self.started)
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
  EndTurn,
  MaxTokens,
  MaxTurnRequests,
  Refusal,
  Cancelled,
}

impl Stop {
  fn wire(self) -> &'static str {
    match self {
      Stop::EndTurn => "end_turn",
      Stop::MaxTokens => "max_tokens",
      Stop::MaxTurnRequests => "max_turn_requests",
      Stop::Refusal => "refusal",
      Stop::Cancelled => "cancelled",
    }
  }
}

/// Token totals over the turn's model calls
#[derive(Default, Clone)]
struct Stats {
  usage: Usage,
  calls: u64,
  /// The model of the last call
  pick: Option<String>,
  /// (variant, version, digest) of the last call's system prompt
  prompt: Option<(String, String, String)>,
  /// Tool calls other than goal and to-do bookkeeping (`goal::end_turn`)
  tools: u64,
  /// Per-call decode durations summed across the turn's completed model calls
  decode: Duration,
  /// The turn ended waiting for the user: an action rejected, the questions closed, the plan not approved
  held: bool,
}

pub async fn run(server: Arc<Server>, params: Value, cancel: Cancel) -> Result<Value, RpcError> {
  let sid = params.get("sessionId").and_then(Value::as_str).ok_or_else(|| RpcError::new(-32602, "sessionId is required"))?;
  let session = server.session(sid)?;
  let prompt = params.get("prompt").unwrap_or(&Value::Null);
  let text = prompt_text(prompt);
  let compacting = skills::is_compact(&text);
  // A `/goal …` command (`goal.rs`): set, resume and continue run a goal turn, the others are answered at once
  let command = goal::command(&text);
  let instant = matches!(command, Some(goal::Command::Show | goal::Command::Pause | goal::Command::Clear));
  let first = {
    let mut st = session.state.lock();
    if st.turn.is_some() {
      return Err(RpcError::new(-32603, "A turn is already running in this session"));
    }
    st.turn = Some(cancel.clone());
    // Messages may be steered in from now on, except into a turn that calls no model they could reach (a /compact, a
    // goal command answered at once)
    st.steerable = !compacting && !instant;
    goal::start_clock(&mut st);
    // A turn the client named can be rewound to (`_session/rewind`): the mark goes before anything the turn writes, with
    // what the model had been told so far, which the turn may change in its user message, and the goal as it stood
    if let Some(turn) = params.pointer("/_meta/acpira~1turn").and_then(Value::as_str).filter(|t| !t.is_empty()) {
      session.store.append(json!({
        "type": "mark", "turn": turn, "announced": st.announced, "mcp_note": st.mcp_note, "sidekick_told": st.sidekick_told,
        "goal": st.goal,
      }));
    }
    !st.titled && !st.items.iter().any(|i| matches!(i, Item::User(_)))
  };
  // The turn reads the settings of the machine that sent it, its controls updated first
  server.follow_settings(&session, &params);
  let (answer, kind) = match command.clone().map(|c| goal::begin(&server, &session, c)) {
    Some(goal::Begin::Answer(a)) => (Some(a), None),
    Some(goal::Begin::Turn(k)) => (None, Some(k)),
    None => (None, None),
  };
  if answer.is_some() {
    // A continue that found nothing to continue calls no model either
    session.state.lock().steerable = false;
  }
  // The first prompt also names the session, beside the turn and outside its cancel: a goal set by its objective; a
  // /compact and the other goal commands name nothing
  let skip_title = params.get("_meta").is_some_and(|m| {
    m.get(crate::acp::REQUIRED_MODEL_META).and_then(Value::as_str).is_some()
      || m.get(crate::acp::SKIP_TITLE_META).and_then(Value::as_bool) == Some(true)
  });
  if first && !compacting && !skip_title {
    let source = match (&command, kind) {
      (None, _) => Some(prompt.clone()),
      (Some(goal::Command::Set(objective)), Some(goal::Kind::Set)) => Some(json!([{ "type": "text", "text": objective }])),
      _ => None,
    };
    if let Some(source) = source
      && crate::title::spawn(&server, &session, &source)
    {
      session.state.lock().titled = true;
    }
  }
  let stats = Arc::new(parking_lot::Mutex::new(Stats::default()));
  let mut prompt_stored = false;
  let result = match &answer {
    Some(reply) => {
      answer_goal_command(&server, &session, prompt, reply, command == Some(goal::Command::Continue));
      Ok(Stop::EndTurn)
    }
    None => tokio::select! {
      r = body(&server, &session, &params, &stats, kind, &mut prompt_stored) => r,
      _ = cancel.cancelled() => Ok(Stop::Cancelled),
    },
  };
  // Tool discovery and plugin setup can still be waiting when the user stops. Keep the accepted input ahead of
  // any steering, without turning /compact or a goal control into an ordinary user message.
  if matches!(result, Ok(Stop::Cancelled)) && !prompt_stored && !compacting && command.is_none() {
    let pick = session.state.lock().model.clone();
    let images = pick.and_then(|p| limits(&session.config(), &server.catalog.get(), &p)).is_some_and(|m| m.takes_images());
    let item = Item::User(prompt_parts(prompt, images));
    session.store.item(&item);
    session.state.lock().items.push(item);
    record_prompt(&session, prompt);
  }
  // No more steering. A message no call carried (cancelled, failed, stopped at a limit) stays in the history behind
  // what the turn left, so the next turn's model gets what the user sent and saw land in this turn
  let leftover = crate::steer::close(&server, &session);
  {
    let mut st = session.state.lock();
    st.turn = None;
    let before = st.items.len();
    settle(&mut st);
    if let Some((item, prompts)) = leftover {
      crate::steer::record(&session, &prompts);
      st.items.push(item);
    }
    for item in &st.items[before..] {
      session.store.item(item);
    }
  }
  // The goal's side of the end: a turn that ran the model may leave it paused or blocked (`goal::end_turn`), before the
  // response, so the client decides on continuing with the goal's new status
  if answer.is_none() && !compacting {
    let (worked, held) = {
      let s = stats.lock();
      (s.tools, s.held)
    };
    let outcome = match &result {
      Ok(Stop::Cancelled) => {
        session.jobs.discard_pending_deliveries();
        goal::Outcome::Cancelled
      }
      Ok(Stop::Refusal) | Err(_) => goal::Outcome::Failed,
      Ok(_) if held => goal::Outcome::Held,
      Ok(_) => goal::Outcome::Ended,
    };
    goal::end_turn(&server, &session, kind, outcome, worked);
  } else {
    goal::stop_clock(&server, &session);
  }
  // Old tool output is cleared between turns, as OpenCode does, once enough of it has piled up and a compaction is near
  let pick = stats.lock().pick.clone();
  if prune_due(&server, &session, &params, pick.as_deref()) {
    compact::prune(&session);
  }
  session.store.flush();
  let stop = result.map_err(|e| RpcError::new(-32603, e))?;
  // A later unnamed prompt has no mark, so the next mark is not a reliable end for this reply.
  if matches!(stop, Stop::EndTurn) {
    let turn = params.pointer("/_meta/acpira~1turn").and_then(Value::as_str).filter(|s| !s.is_empty());
    let mcp = session.state.lock().mcp_note.clone();
    session.store.append(json!({ "type": "forkPoint", "turn": turn, "mcp": mcp }));
  }
  let s = stats.lock().clone();
  let mut response = json!({ "stopReason": stop.wire() });
  if s.calls > 0 {
    let u = s.usage;
    response["usage"] = json!({
      "inputTokens": u.input, "outputTokens": u.output, "totalTokens": u.input + u.output,
      "thoughtTokens": u.reasoning, "cachedReadTokens": u.cache_read, "cachedWriteTokens": u.cache_write,
    });
    let decode_ms = u64::try_from(s.decode.as_millis()).unwrap_or(u64::MAX);
    response["_meta"] = json!({ "modelId": s.pick, "usage": { "modelCalls": s.calls, "decodeMs": decode_ms } });
    if let Some((variant, version, digest)) = &s.prompt {
      response["_meta"]["acpira/prompt"] = json!({ "variant": variant, "version": version, "digest": digest });
    }
  }
  Ok(response)
}

/// Replay the original content blocks, without the model-only notes.
fn record_prompt(session: &Session, prompt: &Value) {
  for block in prompt.as_array().into_iter().flatten() {
    session.store.record_update(&json!({ "sessionUpdate": "user_message_chunk", "content": block }));
  }
}

/// A goal command answered at once: the prompt and the answer go into the replay, nothing into the history. A
/// continuation is the client's, not the user's, so the replay leaves its prompt out
fn answer_goal_command(server: &Server, session: &Session, prompt: &Value, reply: &str, continuation: bool) {
  if !continuation {
    record_prompt(session, prompt);
  }
  if !reply.is_empty() {
    server.update(&session.id, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": reply } }));
  }
}

/// The share of the compaction threshold (tenths) the last call must reach before old tool output is pruned
const PRUNE_AT_TENTHS: u64 = 7;

/// Whether to prune after this turn. A prune rewrites the history from the first result it clears, so the provider's
/// prompt cache misses there once (seen 2026-10-13: the call after a prune read only the system prompt and tools from
/// cache); far from the threshold that miss costs more than the smaller requests save before the next compaction.
/// So only with automatic compaction on, the summary strategy picked (chunks fold the finished turns' output
/// themselves) and the last call at `PRUNE_AT_TENTHS` of the threshold or more, where the prune puts a compaction off
fn prune_due(server: &Server, session: &Session, params: &Value, pick: Option<&str>) -> bool {
  let policy = Policy::from_prompt(params);
  let config = session.config();
  if !policy.auto || config.chunked() || session.state.lock().mode == modes::RAW {
    return false;
  }
  let Some((used, size)) = session.state.lock().reported else { return false };
  let output = pick.and_then(|p| limits(&config, &server.catalog.get(), p)).and_then(|m| m.output);
  used >= policy.threshold(size, output) * PRUNE_AT_TENTHS / 10
}

async fn body(
  server: &Arc<Server>, session: &Arc<Session>, params: &Value, stats: &Arc<parking_lot::Mutex<Stats>>, kind: Option<goal::Kind>, prompt_stored: &mut bool,
) -> Result<Stop, String> {
  // The MCP servers still starting are waited for here, so the tool set is complete from the first request on
  let mut offer = session.mcp.offer(&tools::names::ALL).await;
  // A sidekick picked where acpira offered no ask_agent at all (no persona when its tools were listed) has no tool a
  // note could name: acpira lists its tools once more, and the table grows by ask_agent with the sidekick first
  if sidekick_unlisted(session, &offer) {
    session.mcp.relist(crate::acp::ACPIRA_SERVER);
    offer = session.mcp.offer(&tools::names::ALL).await;
    let config = session.config();
    let mut st = session.state.lock();
    st.sidekick_told = crate::acp::sidekick_of(&config, &st);
  }
  let mut s = setup(server, session, params, &offer.tools)?;
  // Which of the plugins' hooks into this loop are declared, for this turn
  crate::plugin_hooks::refresh(server, session).await;
  plugin_tools(server, session, &mut s).await;
  let prompt = params.get("prompt").unwrap_or(&Value::Null);
  let text = prompt_text(prompt);
  // /compact summarizes the history and ends the turn; nothing of it enters the history
  if skills::is_compact(&text) {
    match compact_history(server, session, &s, Reason::Manual, None).await {
      Ok(Some(_)) => report_usage(server, session, &s),
      Ok(None) => server.update(&session.id, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Nothing to compact yet." } })),
      Err(_) => {}
    }
    return Ok(Stop::EndTurn);
  }
  // A goal turn's message opens with the goal's note (`goal::turn_parts`); the goal may have been cleared meanwhile
  let (goal_now, family) = {
    let st = session.state.lock();
    (st.goal.clone(), st.prompt.variant.clone())
  };
  let (mut parts, words) = match (kind, &goal_now) {
    (None, _) => (prompt_parts(prompt, s.model.takes_images()), text.as_str()),
    (Some(kind), Some(g)) => {
      let note = goal::note(kind, g, &goal::objective_file(server, session), &session.prompts, &family);
      let words = if kind == goal::Kind::Set { g.objective.as_str() } else { "" };
      (goal::turn_parts(kind, note, Some(&g.objective), prompt, s.model.takes_images()), words)
    }
    (Some(_), None) => return Ok(Stop::EndTurn),
  };
  // A `/name` anywhere in the user's words puts the skill's instructions behind the message (a goal's objective, not
  // the `/goal` in front of it)
  let expansion = skills::expansion(&skills::mentioned(words, &s.skills));
  if !expansion.is_empty() {
    match parts.last_mut() {
      Some(Part::Text(t)) => t.push_str(&expansion),
      _ => parts.push(Part::Text(expansion.trim_start().to_owned())),
    }
  }
  {
    let mut st = session.state.lock();
    // Keep the shared prefix intact. A fork, rewind or compaction can leave only a previous folder in view.
    if !s.raw
      && session.cache_key != session.id
      && (!st.scratch_told || st.announced.is_empty())
      && (session.scratch.path().is_some() || st.prompt.text.contains("Scratch folder: "))
    {
      st.scratch_told = true;
      let folder = session.scratch.path().map(|p| p.display().to_string()).unwrap_or_else(|| "disabled".into());
      let note = format!("<environment>\nScratch folder: {folder}. Disregard any earlier scratch folder.\n</environment>");
      match parts.first_mut() {
        Some(Part::Text(t)) => *t = format!("{note}\n\n{t}"),
        _ => parts.insert(0, Part::Text(note)),
      }
    }
    // A mode entered since the model last heard about it is announced in the user message: the system prompt stays fixed.
    // Raw mode is announced to no one, and Agent mode right after it needs no note: its system prompt says it all
    if st.mode != st.announced {
      let overlay = modes::get(&st.mode).note(&session.prompts, &st.prompt.variant, &server.plan_file(&session.id));
      let silent = s.raw || (st.mode == modes::AGENT && st.announced == modes::RAW);
      st.announced = st.mode.clone();
      if !silent {
        match parts.first_mut() {
          Some(Part::Text(t)) => *t = format!("<mode>\n{overlay}\n</mode>\n\n{t}"),
          _ => parts.insert(0, Part::Text(format!("<mode>\n{overlay}\n</mode>"))),
        }
      }
    }
    // The MCP servers' instructions (and the ones that failed) the same way, when they changed since the model heard.
    // Raw mode offers no MCP tools; servers whose tools a profile or hook excluded are omitted too
    let mcp_note = offer.note_for(&s.specs, server.profile.as_deref());
    let digest = mcp_note.as_deref().map(crate::prompt::digest);
    if !s.raw && digest != st.mcp_note {
      st.mcp_note = digest;
      if let Some(note) = &mcp_note {
        match parts.first_mut() {
          Some(Part::Text(t)) => *t = format!("<mcp>\n{note}\n</mcp>\n\n{t}"),
          _ => parts.insert(0, Part::Text(format!("<mcp>\n{note}\n</mcp>"))),
        }
      }
    }
    // A sidekick picked, changed or dropped since the model learned of it is told the same way while ask_agent is
    // offered: the tool table stays as it was listed, so the prompt cache holds
    let sidekick = crate::acp::sidekick_of(&session.config(), &st);
    if !s.raw && sidekick != st.sidekick_told && offers_ask(&offer) {
      let note = sidekick_note(&session.config(), &session.prompts, &st.prompt.variant, st.sidekick_told.is_some(), sidekick.as_deref());
      st.sidekick_told = sidekick;
      match parts.first_mut() {
        Some(Part::Text(t)) => *t = format!("<sidekick>\n{note}\n</sidekick>\n\n{t}"),
        _ => parts.insert(0, Part::Text(format!("<sidekick>\n{note}\n</sidekick>"))),
      }
    }
    let item = Item::User(parts);
    session.store.item(&item);
    st.items.push(item);
    *prompt_stored = true;
  }
  // The replay shows the prompt as the user sent it, without the mode note; a continuation is the client's, not the
  // user's, and stays out
  if kind != Some(goal::Kind::Continue) {
    record_prompt(session, prompt);
  }
  let mut corrections = 0u32;
  let mut repeat = RepeatGuard::default();
  let mut step = 0u32;
  let mut wrap_up_refusals = 0u32;
  loop {
    if s.model.max_steps.is_some_and(|max| step >= max) {
      return Ok(Stop::MaxTurnRequests);
    }
    step += 1;
    // What the user steered in since the last call goes in front of this one, behind the round's tool results. The
    // first call carries the prompt alone, as Codex samples a turn's own input first
    if step > 1 {
      // A plugin applied since the last call: the model gets its tools now
      if !s.raw && session.mcp.pending() {
        offer = session.mcp.offer(&tools::names::ALL).await;
        // Only the tools are taken over: setup reads the live model and mode, which a pick made meanwhile may have
        // changed (raw mode would empty the table under a history of tool calls, a removed model would fail the
        // turn). Those keep the table this turn started with
        if let Ok(mut fresh) = setup(server, session, params, &offer.tools)
          && !fresh.raw
        {
          plugin_tools(server, session, &mut fresh).await;
          s.retool(fresh);
        }
      }
      if crate::steer::take(session, s.model.takes_images(), &s.skills) {
        repeat.reset();
      }
      // The goal's budget ran out in this turn: the model is told to wrap up (`goal::account`)
      goal::take_note(session);
    }
    let final_step = s.model.max_steps.is_some_and(|max| max > 1 && step == max);
    let goal_wrap = goal::wrapping_up(session);
    let tool_policy = if final_step || goal_wrap { ToolPolicy::WrapUp } else { ToolPolicy::Normal };
    let step_items = || {
      let mut items = session.state.lock().items.clone();
      if final_step && !goal_wrap {
        items.push(Item::User(vec![Part::Text(format!(
          "{}Step budget reached ({step} of {step} steps). Do not call any more tools; summarize what you found or completed so far, and state anything left unfinished.\n</steer>",
          crate::llm::STEER_OPEN
        ))]));
      }
      items
    };
    {
      let mut st = stats.lock();
      st.pick = Some(s.pick.clone());
      st.prompt = Some(s.prompt.clone());
    }
    refresh_limits(server, session, &mut s);
    let mut request = Request {
      model: s.model.id.clone(),
      system: s.system.clone(),
      items: step_items(),
      tools: s.specs.clone(),
      max_tokens: max_tokens(&s.model),
      output_limit: s.model.output,
      sampling: s.sampling.clone(),
      thinking: s.thinking,
      effort: s.effort.clone(),
      cache_key: Some(session.cache_key.clone()),
      fast: s.fast,
    };
    // The `context` hook: this call's system prompt, messages, tools and options, for this call only; `model.request`
    // adds headers to it
    if let Some(out) = crate::plugin_hooks::ask(server, session, "context", crate::plugin_hooks::request_json(&request)).await {
      crate::plugin_hooks::apply_request(&mut request, &out);
    }
    let mut endpoint = s.endpoint.clone();
    if let Some(out) = crate::plugin_hooks::ask(server, session, "model.request", json!({ "model": request.model, "url": endpoint.url, "headers": {} })).await {
      endpoint.headers.extend(crate::plugin_hooks::headers_of(&out));
    }
    log_view(session, &s, &request);
    let mut input_estimate = approx(&request.system, &request.items, &request.tools);
    // Model tool-call id → ACP tool call id: providers reuse ids across calls, ACP needs them unique per session
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut attempt = 0u32;
    // A request refused for its size is compacted and sent again: once, or twice when chunks went first and the
    // retry still overflowed, which the summary then answers
    let mut overflows = 0u32;
    let mut summarized_overflow = false;
    let mut decode = Duration::ZERO;
    let (reply, stop, usage, started) = loop {
      attempt += 1;
      let started = std::time::Instant::now();
      let mut unfinished = Unfinished { session, event: Some(request_event(&s)), started };
      let mut rx = llm::stream(server.http.clone(), endpoint.clone(), request.clone());
      let mut outcome = Err(LlmError::Protocol("the stream ended without a result".into()));
      let idle = stream_idle();
      let mut clock = CallClock::start(started);
      // The edits whose file is still to be read out of their streaming arguments, by model call id
      let mut naming: HashMap<String, arg_path::PathScan> = HashMap::new();
      loop {
        let ev = match tokio::time::timeout(idle, rx.recv()).await {
          Ok(Some(ev)) => ev,
          Ok(None) => break,
          // A stream gone silent is dropped (its reader thread stops at the next chunk) and retried like a broken one
          Err(_) => {
            outcome = Err(LlmError::Network(format!("no data from the provider for {} s", idle.as_secs())));
            break;
          }
        };
        if let Ok(event) = &ev {
          clock.observe(event);
        }
        match ev {
          Ok(Event::Text(t)) => {
            session.state.lock().partial_text.push_str(&t);
            server.update(&session.id, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": t } }));
          }
          Ok(Event::Reasoning(t) | Event::ReasoningSummary(t)) => {
            session.state.lock().partial_reasoning.push_str(&t);
            server.update(&session.id, json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": t } }));
          }
          Ok(Event::ToolCallStart { id, name }) => {
            let names = s.names();
            if hidden(&name, &names) {
              continue;
            }
            let acp = session.next_tool_id();
            let mut call = json!({ "sessionUpdate": "tool_call", "toolCallId": acp, "title": call_title(&name, &names), "kind": kind_of(&name, &names), "status": "pending" });
            if let Some(meta) = mcp_meta(&name, &s) {
              call["_meta"] = meta;
            }
            server.update(&session.id, call);
            if kind_of(&name, &names) == "edit" {
              naming.insert(id.clone(), arg_path::PathScan::default());
            }
            ids.insert(id, acp);
          }
          // A file takes the model minutes to write, and the call cannot run before its last byte: from the moment
          // its arguments name the file, the row shows the edit under way rather than a call still to start
          Ok(Event::ToolCallArgs { id, piece }) => {
            if let Some(path) = naming.get_mut(&id).and_then(|scan| scan.feed(&piece)) {
              naming.remove(&id);
              if let Some(acp) = ids.get(&id) {
                let at = tools::Location { path: tools::resolve(&path, &session.cwd), line: None };
                server.update(&session.id, json!({ "sessionUpdate": "tool_call_update", "toolCallId": acp, "status": "in_progress", "locations": [at.json()] }));
              }
            }
          }
          // Already counted: receiving it restarted the idle timeout and updated `clock`
          Ok(Event::Alive | Event::ReasoningStart) => {}
          Ok(Event::Done { reply, stop, usage }) => {
            decode = clock.finish(Instant::now(), usage);
            outcome = Ok((reply, stop, usage));
            break;
          }
          Err(e) => {
            outcome = Err(e);
            break;
          }
        }
      }
      unfinished.event = None;
      let e = match outcome {
        Ok((reply, stop, usage)) if !empty_reply(&reply, &stop) => break (reply, stop, usage, started),
        // Nothing but reasoning: retried like a broken stream, the attempt logged with what it cost
        Ok((reply, stop, usage)) => {
          let e = LlmError::Protocol(EMPTY_REPLY.into());
          log_request(session, &s, started, attempt, Some(&stop), usage.as_ref(), false, Some(&e.to_string()), Some(&reply));
          e
        }
        Err(e) => {
          log_request(session, &s, started, attempt, None, None, false, Some(&e.to_string()), None);
          e
        }
      };
      // Refused for its size: the provider says so, or refuses a request near the window without saying why
      let near = input_estimate >= s.model.context.unwrap_or(DEFAULT_CONTEXT) * 4 / 5;
      // Raw mode leaves the provider's refusal as the turn's error rather than writing a summary of its own
      let overflow = !s.raw && (compact::is_overflow(&e) || (near && compact::is_refusal(&e))) && !summarized_overflow && overflows < 2;
      if !overflow && (attempt >= MAX_ATTEMPTS || !retriable(&e)) {
        return Err(describe(s.provider.display_name(), &e));
      }
      // The failed attempt's output is dropped: its tool rows are settled and the next attempt streams afresh
      for acp in ids.drain().map(|(_, acp)| acp) {
        server.update(&session.id, json!({ "sessionUpdate": "tool_call_update", "toolCallId": acp, "status": "failed" }));
      }
      {
        let mut st = session.state.lock();
        st.partial_text.clear();
        st.partial_reasoning.clear();
      }
      if overflow {
        overflows += 1;
        // On a first overflow under summary compaction, try deterministic mid-turn head/tail pruning when it reclaims
        // enough to drop clearly under the window before spending a full summarization call
        if overflows == 1 && !session.config().chunked() && !s.raw {
          let plan = compact::prune_mid_turn_plan(&request.items);
          let window = s.model.context.unwrap_or(DEFAULT_CONTEXT);
          if !plan.indices.is_empty()
            && input_estimate.saturating_sub(plan.freed_tokens) < window * 9 / 10
            && compact::apply_mid_turn_prune(session, &plan) > 0
          {
            request.items = step_items();
            input_estimate = approx(&request.system, &request.items, &request.tools);
            report_usage(server, session, &s);
            continue;
          }
        }
        // Compacted, the same step goes out again with the compacted history; nothing to compact (or a failed
        // summary) leaves the provider's refusal as the turn's error
        let compacted = if overflows == 1 {
          compact_history(server, session, &s, Reason::Overflow, None).await
        } else {
          compact::run(server, session, &summary_call(server, session, &s), Reason::Overflow).await.map(|done| done.then_some(false))
        };
        match compacted {
          Ok(Some(chunked)) => {
            summarized_overflow = !chunked;
            request.items = step_items();
            input_estimate = approx(&request.system, &request.items, &request.tools);
            report_usage(server, session, &s);
            continue;
          }
          _ => return Err(describe(s.provider.display_name(), &e)),
        }
      }
      let wait = retry_delay(&e, attempt);
      server.update(&session.id, retry_notice(s.provider.display_name(), &e, attempt + 1, wait));
      tokio::time::sleep(wait).await;
    };
    // A window edited while the call ran decides this step's compaction already
    refresh_limits(server, session, &mut s);
    let context = s.model.context.unwrap_or(DEFAULT_CONTEXT);
    // A call always has input, so a reported 0 is a provider gap (a gateway's streamed usage): estimate it instead
    let estimated = usage.is_some_and(|u| u.input == 0);
    let usage = usage.map(|u| if estimated { Usage { input: input_estimate, ..u } } else { u });
    log_request(session, &s, started, attempt, Some(&stop), usage.as_ref(), estimated, None, Some(&reply));
    // The call's tokens toward the goal, and its budget (`goal::account`)
    goal::account(server, session, usage.as_ref());
    if reply.cut.is_some() {
      // The call that was still streaming is lost: its row is settled
      for (_, acp) in ids.extract_if(|id, _| !reply.tool_calls.iter().any(|c| &c.id == id)) {
        server.update(&session.id, json!({ "sessionUpdate": "tool_call_update", "toolCallId": acp, "status": "failed" }));
      }
    }
    // The call's own size against the threshold: at or over it the history is compacted once this step's tool
    // results are in, so the next call is the small one (Claude Code and Codex compact mid-turn the same way)
    let mut over = false;
    let mut step_used = 0u64;
    // The provider's own count of this call, for chunk compaction to scale its estimates by (a stand-in is no count)
    let mut measured = None;
    {
      let mut st = stats.lock();
      st.calls += 1;
      st.decode += decode;
    }
    if let Some(u) = usage {
      let mut st = stats.lock();
      st.usage.input += u.input;
      st.usage.output += u.output;
      st.usage.cache_read += u.cache_read;
      st.usage.cache_write += u.cache_write;
      st.usage.reasoning += u.reasoning;
      let used = u.input + u.output;
      step_used = used;
      send_usage(server, session, used, context);
      over = s.policy.auto && used >= s.policy.threshold(context, s.model.output);
      measured = (!estimated).then_some(crate::chunk::Measured { input: u.input, items: request.items.len() });
    }
    {
      let mut st = session.state.lock();
      st.partial_text.clear();
      st.partial_reasoning.clear();
      let item = Item::Assistant {
        text: reply.text.clone(),
        reasoning: reply.reasoning.clone(),
        tool_calls: reply.tool_calls.clone(),
        native: reply.native.clone(),
      };
      session.store.item(&item);
      // What the ring now shows, for the context report; a call the provider did not count leaves the last one
      if let Some(u) = usage {
        let wire = crate::context::Wire { format: s.endpoint.format, url: s.endpoint.url.clone(), family: s.endpoint.family };
        let setting = crate::context::Setting { system: &s.system, sections: &s.sections, mcp: &s.mcp };
        let snap = crate::context::Snapshot::of_call(request, item.clone(), wire, setting, u, estimated, st.summarized, st.folded);
        st.context = Some(Arc::new(snap));
      }
      st.items.push(item);
    }
    // `stopped`: the user stopped the round (an action rejected, the questions closed, the plan not approved)
    let (flow, stopped) = match stop {
      _ if !reply.tool_calls.is_empty() && stop != StopReason::MaxTokens => {
        let names = s.names();
        // A checklist alone must not reset the goal's idle counter. A read carrying a checklist still counts.
        let work = reply.tool_calls.iter().filter(|c| match tools::names::resolve(&c.name, &names) {
          tools::names::Resolved::Exact(n) | tools::names::Resolved::Corrected(n) => n != tools::TODO && !goal::is_tool(n),
          tools::names::Resolved::Unknown(_) => false,
        }).count();
        if tool_policy == ToolPolicy::Normal {
          stats.lock().tools += work as u64;
        }
        let flow = run_tools(server, session, &s, &reply.tool_calls, RoundState { ids: &mut ids, corrections: &mut corrections, repeat: &mut repeat, policy: tool_policy }).await;
        if tool_policy == ToolPolicy::WrapUp && work > 0 {
          wrap_up_refusals += 1;
          // One refusal lets a budget-limited goal turn write its summary; a second straight attempt ends the turn
          if wrap_up_refusals >= 2 {
            return Ok(Stop::MaxTurnRequests);
          }
        }
        let stopped = matches!(flow, Flow::Stop);
        (flow, stopped)
      }
      StopReason::MaxTokens => return Ok(Stop::MaxTokens),
      StopReason::Refusal => return Ok(Stop::Refusal),
      _ => (Flow::Stop, false),
    };
    if over {
      let threshold = s.policy.threshold(context, s.model.output);
      // An explicit `_meta` threshold drives compaction directly; only a threshold derived from the model window waits
      // for enough fresh history that a summary + tail can actually shrink the request
      let (items_now, uncompacted_start) = {
        let st = session.state.lock();
        (st.items.clone(), usize::from(st.summarized) + st.folded)
      };
      let fixed_est = approx(&s.system, &[], &s.specs);
      let uncompacted_est = approx("", items_now.get(uncompacted_start..).unwrap_or_default(), &[]);
      // An explicit `_meta` threshold and the chunk strategy's test rigs drive compaction directly; only a derived
      // summary threshold waits for enough fresh history that a summary + tail can actually shrink the request
      if s.policy.at_tokens.is_some()
        || session.config().chunked()
        || fixed_est < threshold
        || uncompacted_est >= compact::MIN_HISTORY_FOR_THRESHOLD
      {
        let now_est = approx(&s.system, &items_now, &s.specs);
        // Try deterministic mid-turn head/tail pruning only when it drops projected usage safely below 90% of the
        // threshold; otherwise leave history untouched so fork-prefix compaction hits the warm KV cache
        let pruned_enough = !session.config().chunked() && !s.raw && {
          let plan = compact::prune_mid_turn_plan(&items_now);
          let added = now_est.saturating_sub(input_estimate);
          let projected = step_used.saturating_add(added).saturating_sub(plan.freed_tokens).max(now_est.saturating_sub(plan.freed_tokens));
          !plan.indices.is_empty() && projected < threshold * 9 / 10 && compact::apply_mid_turn_prune(session, &plan) > 0
        };
        if pruned_enough {
          report_usage(server, session, &s);
        } else if let Ok(Some(_)) = compact_history(server, session, &s, Reason::Threshold, measured).await {
          report_usage(server, session, &s);
        }
      }
    }
    match flow {
      Flow::Continue => {}
      Flow::Stop if crate::steer::may_end(session) => {
        // A turn the user stopped waits for their direction, and so does its goal (`goal::Outcome::Held`)
        stats.lock().held = stopped;
        return Ok(Stop::EndTurn);
      }
      // A message steered in meanwhile keeps the turn going: the model answers it here (Codex's follow-up rule), also
      // after a rejected card, where the message is the direction the model was told to wait for
      Flow::Stop => {}
      // The approved plan is carried out in this turn, with Agent mode's tools and rules
      Flow::Switched => {
        s = setup(server, session, params, &offer.tools)?;
        plugin_tools(server, session, &mut s).await;
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn settle_answers_every_open_call_and_keeps_cut_text() {
    let mut st = SessionState::default();
    st.items.push(Item::User(vec![Part::Text("go".into())]));
    st.items.push(Item::Assistant {
      text: String::new(),
      reasoning: String::new(),
      tool_calls: vec![
        ToolCall { id: "a".into(), name: "read".into(), arguments: "{}".into() },
        ToolCall { id: "b".into(), name: "bash".into(), arguments: "{}".into() },
      ],
      native: None,
    });
    st.items.push(Item::ToolResult { call_id: "a".into(), name: "read".into(), content: "ok".into(), is_error: false, images: vec![] });
    settle(&mut st);
    assert!(matches!(&st.items[3], Item::ToolResult { call_id, is_error: true, .. } if call_id == "b"));
    st.partial_text = "half an ans".into();
    settle(&mut st);
    assert!(matches!(st.items.last(), Some(Item::Assistant { text, .. }) if text == "half an ans"));
  }

  #[test]
  fn settle_ignores_an_earlier_result_with_a_reused_call_id() {
    let mut st = SessionState::default();
    let call = |name: &str| Item::Assistant {
      text: String::new(),
      reasoning: String::new(),
      tool_calls: vec![ToolCall { id: "c1".into(), name: name.into(), arguments: "{}".into() }],
      native: None,
    };
    st.items.push(call("read"));
    st.items.push(Item::ToolResult { call_id: "c1".into(), name: "read".into(), content: "ok".into(), is_error: false, images: vec![] });
    st.items.push(call("bash"));
    settle(&mut st);
    assert_eq!(st.items.len(), 4);
    assert!(matches!(&st.items[3], Item::ToolResult { call_id, name, is_error: true, .. } if call_id == "c1" && name == "bash"));
  }

  #[test]
  fn prompt_blocks_become_parts() {
    let parts = prompt_parts(
      &json!([
        { "type": "text", "text": "look" },
        { "type": "resource", "resource": { "uri": "file:///a.rs", "text": "fn a() {}" } },
        { "type": "image", "data": "AAA", "mimeType": "image/png" },
      ]),
      false,
    );
    let [Part::Text(t)] = &parts[..] else { panic!("{parts:?}") };
    assert!(t.contains("look") && t.contains("<attachment uri=\"file:///a.rs\">") && t.contains("does not accept images"));
  }

  #[test]
  fn call_clock_uses_exact_span_for_clean_streams_and_falls_back_per_call() {
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    let plain = Some(Usage { input: 100, output: 50, cache_read: 0, cache_write: 0, reasoning: 0 });
    let hidden = Some(Usage { input: 100, output: 505, cache_read: 0, cache_write: 0, reasoning: 500 });

    // Clean stream ignores pre-output Alive and trailing completion wait
    let clean = CallClock {
      started: t0,
      first_output: Some(ms(2400)),
      last_output: Some(ms(2900)),
      first_reasoning_start: None,
      first_alive: Some(ms(1200)),
      raw_reasoning: false,
    };
    assert_eq!(clean.finish(ms(3400), plain), Duration::from_millis(500));

    // Raw streamed reasoning keeps the exact stream span even when reasoning_tokens > 0
    let raw = CallClock {
      started: t0,
      first_output: Some(ms(1000)),
      last_output: Some(ms(4500)),
      first_reasoning_start: Some(ms(800)),
      first_alive: None,
      raw_reasoning: true,
    };
    assert_eq!(raw.finish(ms(4700), hidden), Duration::from_millis(3500));

    // Hidden reasoning prefers ReasoningStart (end of prefill) over an earlier prefill Alive pulse
    let with_reasoning_start = CallClock {
      started: t0,
      first_output: Some(ms(8000)),
      last_output: Some(ms(8500)),
      first_reasoning_start: Some(ms(2500)),
      first_alive: Some(ms(1200)),
      raw_reasoning: false,
    };
    assert_eq!(with_reasoning_start.finish(ms(8600), hidden), Duration::from_millis(6100));

    // Buffered tool burst (< 200 ms) falls back to pre-output Alive when present
    let buffered_with_alive = CallClock {
      started: t0,
      first_output: Some(ms(18900)),
      last_output: Some(ms(18900)),
      first_reasoning_start: None,
      first_alive: Some(ms(1000)),
      raw_reasoning: false,
    };
    assert_eq!(buffered_with_alive.finish(ms(18900), plain), Duration::from_millis(17900));

    // Silent hidden-reasoning or silent buffered call falls back to the full call duration
    let silent_hidden = CallClock {
      started: t0,
      first_output: Some(ms(10800)),
      last_output: Some(ms(11200)),
      first_reasoning_start: None,
      first_alive: None,
      raw_reasoning: false,
    };
    assert_eq!(silent_hidden.finish(ms(11300), hidden), Duration::from_millis(11300));
  }
}
