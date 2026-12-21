//! Tool rows from tool_call / tool_call_update: a new block, the merge of an update's optional fields into it, and
//! the fields a permission request's copy of the call may improve

use std::collections::HashMap;

use serde_json::{Map, Value};

use acpira_shared::todo_tools::{is_todo_tool, todo_entries};
use acpira_shared::transcript::*;

use crate::acp::transcript::diff::diff_lines;
use crate::i18n::{t, tp};
use crate::json::{pretty, slice16, str_of, text_of};
use crate::limits::TOOL_OUTPUT_MAX;
use crate::util::{js_num, now_ms};

use super::ToolCtx;
use super::content::{
  append_exit_code, attach_read_image_uris, attach_saved_images, attach_shown_images, attach_shown_video, attach_shown_widget, formatted_output,
  mcp_raw_output, pretty_json_text, search_json_hits, show_image_paths, tool_contents,
};
use super::tool_kind::{
  ASK_TITLE, named_tool, FIND_TOOLS_VERB, NAMED_TOOL_VERBS, IMAGE_GEN, IMAGE_GEN_TITLE, IMAGE_GEN_VERB, READ_SESSION_VERB, SEARCH_SESSIONS_VERB, SHOW_IMAGE_VERB, SHOW_VIDEO_VERB, SHOW_WIDGET_VERB,
  JOB_INPUT, SKILL_VERB, COMPUTER_ACT_VERB, COMPUTER_VERBS, computer_did, computer_tool_target, computer_tool_verb, TODO_TITLE, WEB_SEARCH_VERB, WebTool, infer_kind, is_show_image_call, is_show_video_call, is_show_widget_call, mcp_identity, mcp_label, drop_server_prefix, session_tool_target,
  session_tool_verb, shell_verb, mcp_tool_args, skill_load, verb_of, wakeup_time, wakeup_verb, web_search_query, web_tool, WAKEUP_STOP_VERB,
  WAKEUP_VERBS,
};
use super::tool_target::{
  Target, path_from_raw, pick_target, prompt_target, read_range_from_raw, shell_target, show_image_target, show_widget_target,
};

/// Sparse updates retain the first observed start and the first terminal timestamp. An agent that never reports
/// `in_progress` (claude-agent-acp streams the input while `pending`, then runs the call) gets as its start the last
/// moment it sent the call's input while pending. That moment stays parked in `pending_input` until the row closes, so
/// a row that does report `in_progress` keeps that as its start and a pending row shows no running clock
pub fn time_tool(b: &mut ToolCallBlock, live: bool, input: bool, pending_input: &mut HashMap<String, i64>) {
  if live && input && b.status == ToolStatus::Pending && b.started_at.is_none() && b.ended_at.is_none() {
    pending_input.insert(b.id.clone(), now_ms());
  }
  if live && b.status == ToolStatus::InProgress && b.ended_at.is_none() && b.started_at.is_none() {
    b.started_at = Some(now_ms());
  }
  if !b.status.is_open() && b.ended_at.is_none() {
    if b.started_at.is_none() {
      b.started_at = pending_input.get(&b.id).copied();
    }
    if b.started_at.is_some() {
      b.ended_at = Some(now_ms());
    }
  }
  if b.started_at.is_some() || !b.status.is_open() {
    pending_input.remove(&b.id);
  }
}

pub fn empty_tool(id: String) -> ToolCallBlock {
  ToolCallBlock {
    observation: None,
    id,
    kind: ToolKind::Other,
    verb: String::new(),
    verb_key: None,
    mcp_server: None,
    tool_input: None,
    target: None,
    target_mono: None,
    locations: None,
    read_range: None,
    status: ToolStatus::Pending,
    background: None,
    async_task: None,
    started_at: None,
    ended_at: None,
    meta: None,
    diff_stat: None,
    todo_entries: None,
    content: None,
    contents: None,
    subagent_id: None,
  }
}

fn kind_field(u: &Value) -> Option<ToolKind> {
  str_of(u, "kind").filter(|k| !k.is_empty()).and_then(ToolKind::parse)
}

pub(super) fn tool_block(tc: &Value, state: &mut super::NormalizeState, turn: usize) -> ToolCallBlock {
  let kind = kind_field(tc).unwrap_or(ToolKind::Other);
  let mut b = ToolCallBlock {
    kind,
    verb: verb_of(kind),
    status: str_of(tc, "status").and_then(ToolStatus::parse).unwrap_or(ToolStatus::Pending),
    ..empty_tool(str_of(tc, "toolCallId").unwrap_or("").to_owned())
  };
  let rows = state.turns[turn].as_agent().map_or(&[][..], |t| t.blocks.as_slice());
  merge_tool(&mut b, tc, Some(&mut state.ctx), [rows, &[]]);
  b
}

/// Truncate `text` in place to at most `max_utf16` UTF-16 code units, matching `slice16` verbatim without allocating.
fn truncate16_in_place(text: &mut String, max_utf16: usize) {
  // Every UTF-8 byte contributes at most 1 UTF-16 code unit, so a short string never exceeds the cap.
  if text.len() <= max_utf16 {
    return;
  }
  let mut units = 0;
  let mut end = 0;
  for (i, c) in text.char_indices() {
    units += c.len_utf16();
    if units > max_utf16 {
      text.truncate(end);
      return;
    }
    end = i + c.len_utf8();
  }
}

/// Append `_meta.terminal_output` / `_meta.terminal_output_delta` text in place without cloning the existing buffer.
/// Returns whether the stored text changed (false once the output cap has already been reached).
fn append_terminal_output(b: &mut ToolCallBlock, term_out: &Value) -> bool {
  let Some(data) = term_out.get("data").and_then(Value::as_str).filter(|d| !d.is_empty()) else { return false };
  match &mut b.content {
    Some(ToolContent::Text { text }) => {
      // Only check the short `host.terminalNotWired` placeholder when the existing text could match it.
      let mut replaced_placeholder = false;
      if text.len() <= 512
        && term_out
          .get("terminal_id")
          .and_then(Value::as_str)
          .is_some_and(|id| tp("host.terminalNotWired", &[("id", id)]) == text.as_str())
      {
        text.clear();
        replaced_placeholder = true;
      }
      // Once an ASCII buffer has reached the prefix cap, further appended bytes are always truncated away.
      if text.len() >= TOOL_OUTPUT_MAX && text.is_ascii() {
        return replaced_placeholder;
      }
      let before_len = text.len();
      text.push_str(data);
      truncate16_in_place(text, TOOL_OUTPUT_MAX);
      replaced_placeholder || text.len() != before_len
    }
    _ => {
      let mut text = data.to_owned();
      truncate16_in_place(&mut text, TOOL_OUTPUT_MAX);
      b.content = Some(ToolContent::Text { text });
      true
    }
  }
}

/// Pretty-printed JSON of an MCP call's arguments, dropping Antigravity's injected `toolSummary` and skipping empty objects
fn format_mcp_input(raw: Option<&Map<String, Value>>) -> Option<String> {
  let args = mcp_tool_args(raw)?;
  let mut cleaned = Map::new();
  for (k, v) in args {
    if k != "toolSummary" {
      cleaned.insert(k.clone(), v.clone());
    }
  }
  if cleaned.is_empty() {
    return None;
  }
  Some(slice16(&pretty(&Value::Object(cleaned)), TOOL_OUTPUT_MAX))
}

pub(super) fn merge_tool_at(s: &mut super::NormalizeState, loc: (usize, usize), u: &Value) -> bool {
  let (tool, siblings) = super::tasks::tool_with_siblings(&mut s.turns, loc);
  merge_tool(tool, u, Some(&mut s.ctx), siblings)
}

/// Fields of tool_call and tool_call_update are all optional; overwrite only the ones provided.
/// Returns `false` for pure terminal output chunks that were completely discarded by `TOOL_OUTPUT_MAX`.
fn merge_tool(b: &mut ToolCallBlock, u: &Value, mut ctx: Option<&mut ToolCtx>, siblings: [&[AgentBlock]; 2]) -> bool {
  let meta = u.get("_meta").and_then(Value::as_object);
  // Fast-path pure terminal output delta chunks on an already-classified execute row: skips all title/verb/MCP regexes.
  if b.kind == ToolKind::Execute
    && b.verb_key.is_none()
    && let Some(m) = meta
    && !m.is_empty()
    && m.keys().all(|k| matches!(k.as_str(), "terminal_output" | "terminal_output_delta"))
    && u.as_object().is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "sessionUpdate" | "toolCallId" | "_meta")))
  {
    return m
      .get("terminal_output")
      .filter(|v| !v.is_null())
      .or_else(|| m.get("terminal_output_delta"))
      .is_some_and(|term_out| append_terminal_output(b, term_out));
  }
  let raw = u.get("rawInput").and_then(Value::as_object);
  let raw_present = crate::json::truthy(u.get("rawInput"));
  let title = str_of(u, "title");
  // A skill row keeps the name it got from an earlier packet; this one may carry only a status or the command again
  let skill_before = (b.verb_key.as_deref() == Some(SKILL_VERB)).then(|| b.target.clone()).flatten();
  let wake_before = b.verb_key.as_deref().is_some_and(|k| WAKEUP_VERBS.contains(&k)).then(|| b.target.clone()).flatten();
  // MCP and tool-discovery rows stay `other`, including on sparse updates with the adapter's generic kind
  if let Some(k) = kind_field(u).filter(|_| b.mcp_server.is_none() && b.verb_key.as_deref() != Some(FIND_TOOLS_VERB)) {
    b.kind = k;
    b.verb = verb_of(k);
  }
  let set_verb = |b: &mut ToolCallBlock, key: &str| {
    b.verb_key = Some(key.to_owned());
    b.verb = t(key);
  };
  if title.is_some_and(|x| !x.is_empty() && TODO_TITLE.is_match(x.trim())) {
    set_verb(b, "verb.todo");
  }
  let tool_name = meta
    .and_then(|m| m.get("x.ai/tool"))
    .and_then(|x| x.get("name"))
    .filter(|v| !v.is_null())
    .or_else(|| meta.and_then(|m| m.get("cognition.ai/inferenceToolName")));
  if let Some(name) = tool_name.and_then(Value::as_str)
    && TODO_TITLE.is_match(name)
  {
    set_verb(b, "verb.todo");
  }
  if title.is_some_and(|x| !x.is_empty() && ASK_TITLE.is_match(x.trim())) {
    set_verb(b, "verb.ask");
  }
  let mut named_tool = named_tool(u, meta, title, raw);
  if let Some(tool) = named_tool.as_mut() {
    // An input-less completion of `schedule` keeps its recurring cron identity once established
    let keep_cron = b.verb_key.as_deref() == Some("verb.scheduleCron") && tool.verb == "verb.schedule" && tool.meta.is_none();
    if !keep_cron {
      set_verb(b, tool.verb);
    }
    b.kind = ToolKind::Other;
    if let Some(m) = tool.meta.take() {
      b.meta = Some(m);
    }
    if let Some(steps) = tool.steps.take() {
      b.todo_entries = Some(steps);
    }
  }
  if let Some(shell) = shell_verb(meta, title) {
    set_verb(b, shell);
  } else if title.is_some_and(|x| JOB_INPUT.is_match(x.trim())) && b.verb_key.as_deref() == Some("verb.wait") {
    // The row opened as a check under the bare tool name; typing reads as the command it is, with the typed text
    b.verb_key = None;
    b.verb = verb_of(b.kind);
  }
  let image_gen_title = title.map(str::trim).is_some_and(|x| IMAGE_GEN.is_match(x) || IMAGE_GEN_TITLE.is_match(x));
  if image_gen_title || tool_name.and_then(Value::as_str).is_some_and(|n| IMAGE_GEN.is_match(n)) {
    set_verb(b, IMAGE_GEN_VERB);
  }
  // Web tools read the same whichever CLI ran them: a search is "Search" with its query, an opened page a fetch of its URL.
  // Re-applied on every packet, since a later `kind` field would otherwise reset the row to the agent's own kind
  match web_tool(b, title, raw) {
    Some(WebTool::Search) => {
      set_verb(b, WEB_SEARCH_VERB);
      b.kind = ToolKind::Fetch;
    }
    Some(WebTool::OpenPage) => {
      // codex-acp may name the action only on completion, after the start packet looked like a search
      if b.verb_key.as_deref() == Some(WEB_SEARCH_VERB) {
        b.verb_key = None;
      }
      b.kind = ToolKind::Fetch;
      b.verb = verb_of(ToolKind::Fetch);
    }
    None => {}
  }
  if b.verb_key.as_deref() == Some(SHOW_IMAGE_VERB) || (b.verb_key.is_none() && is_show_image_call(u, meta, title, raw)) {
    set_verb(b, SHOW_IMAGE_VERB);
    // codex-acp reports every MCP call as `execute`; this one is no command
    b.kind = ToolKind::Other;
    if let Some(paths) = mcp_tool_args(raw).map(show_image_paths).filter(|p| !p.is_empty()) {
      b.locations = Some(paths.into_iter().map(|path| Location { path, line: None }).collect());
    }
  }
  if b.verb_key.as_deref() == Some(SHOW_VIDEO_VERB) || (b.verb_key.is_none() && is_show_video_call(u, meta, title, raw)) {
    set_verb(b, SHOW_VIDEO_VERB);
    b.kind = ToolKind::Other;
    if let Some(path) = mcp_tool_args(raw).and_then(|a| a.get("path")).and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) {
      b.locations = Some(vec![Location { path: path.to_owned(), line: None }]);
    }
  }
  // Acpira's show_widget: one HTML file, kept as the row's location until the call completes and the file is read
  if b.verb_key.as_deref() == Some(SHOW_WIDGET_VERB) || (b.verb_key.is_none() && is_show_widget_call(u, meta, title, raw)) {
    set_verb(b, SHOW_WIDGET_VERB);
    b.kind = ToolKind::Other;
    if let Some(path) = mcp_tool_args(raw).and_then(|a| a.get("path")).and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) {
      b.locations = Some(vec![Location { path: path.to_owned(), line: None }]);
    }
  }
  // Acpira's session tools read "Search sessions" / "Read session" with what they looked for, not "Call acpira"
  if let Some(key) = b
    .verb_key
    .as_deref()
    .filter(|k| matches!(*k, SEARCH_SESSIONS_VERB | READ_SESSION_VERB))
    .map(str::to_owned)
    .or_else(|| b.verb_key.is_none().then(|| session_tool_verb(u, meta, title, raw)).flatten().map(str::to_owned))
  {
    set_verb(b, &key);
    b.kind = ToolKind::Other;
  }
  // Acpira's computer tools read as what they do to which app, not "Call acpira"
  if let Some(key) = b
    .verb_key
    .as_deref()
    .filter(|k| COMPUTER_VERBS.contains(k))
    .map(str::to_owned)
    .or_else(|| b.verb_key.is_none().then(|| computer_tool_verb(u, meta, title, raw)).flatten().map(str::to_owned))
  {
    set_verb(b, &key);
    b.kind = ToolKind::Other;
  }
  // Any other MCP call reads "Call <tool> <server>" with the server as an aside, whichever naming it came in
  let mut mcp_target = None;
  if b.verb_key.is_none()
    && let Some(call) = mcp_identity(u, meta, title, raw)
  {
    let label = mcp_label(&call.server);
    b.verb = t("verb.call");
    mcp_target = Some(match call.title {
      Some(title) => Target { text: drop_server_prefix(title, &label), mono: false, from_title: false },
      None => Target { text: drop_server_prefix(call.tool, &label), mono: true, from_title: false },
    });
    b.mcp_server = Some(label);
    b.kind = ToolKind::Other;
  }
  if b.mcp_server.is_some()
    && let Some(input) = format_mcp_input(raw)
  {
    b.tool_input = Some(input);
  }
  if b.verb_key.is_none()
    && b.mcp_server.is_none()
    && matches!(b.kind, ToolKind::Other | ToolKind::Think)
    && let Some(inferred) = infer_kind(title)
  {
    b.kind = inferred;
    b.verb = verb_of(inferred);
  }
  // A row an async task owns takes its status from the task's state updates
  if let Some(st) = str_of(u, "status").filter(|x| !x.is_empty()).and_then(ToolStatus::parse)
    && b.async_task.is_none()
  {
    b.status = st;
  }
  if let Some(m) = meta
    && m.get("cognition.ai/background") == Some(&Value::Bool(true))
  {
    b.background = Some(true);
    if let (Some(ctx), Some(shell_id)) = (ctx.as_deref_mut(), m.get("cognition.ai/backgroundShellId").and_then(Value::as_str)) {
      let command = m.get("cognition.ai/backgroundCommand").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned);
      ctx.shells.insert(shell_id.to_owned(), command.or_else(|| b.target.clone()).unwrap_or_else(|| shell_id.to_owned()));
    }
  }
  if meta.and_then(|m| m.get("jetbrains")).and_then(|j| j.get("air")).and_then(|a| a.get("asyncTasks")).and_then(|t| t.get("backgrounded"))
    == Some(&Value::Bool(true))
  {
    b.background = Some(true);
  }
  if let Some(locs) = u.get("locations").and_then(Value::as_array).filter(|_| !matches!(b.verb_key.as_deref(), Some(SHOW_IMAGE_VERB | SHOW_VIDEO_VERB | SHOW_WIDGET_VERB))) {
    // Droid's Glob / Grep report the search scope folder (often with a trailing slash) in `locations`, not matched files.
    let search_scope = b.kind == ToolKind::Search
      && locs.len() == 1
      && locs[0].get("line").is_none_or(Value::is_null)
      && str_of(&locs[0], "path").is_some_and(|p| p.ends_with(['/', '\\']) || matches!(str_of(u, "name"), Some("Glob" | "Grep")));
    if !search_scope {
      b.locations = Some(
        locs
          .iter()
          .map(|l| Location {
            path: crate::acp::local_run::stand::located_path(str_of(l, "path").unwrap_or("")).to_owned(),
            line: l.get("line").and_then(Value::as_f64).map(|n| n.max(0.0) as u64),
          })
          .collect(),
      );
    }
  }
  if b.kind == ToolKind::Read
    && raw_present
    && let Some(range) = raw.and_then(|r| read_range_from_raw(r, b.locations.as_deref()))
  {
    b.read_range = Some(range);
  }
  let file_kind = matches!(b.kind, ToolKind::Read | ToolKind::Edit | ToolKind::Delete | ToolKind::Move);
  if b.locations.as_ref().is_none_or(Vec::is_empty)
    && file_kind
    && let Some(path) = path_from_raw(raw)
  {
    b.locations = Some(vec![Location { path, line: None }]);
  }
  // OpenCode's write sends the contents only in rawInput.content: park them for a new-file completion
  if let Some(ctx) = ctx.as_deref_mut()
    && b.kind == ToolKind::Edit
    && let Some(content) = raw.and_then(|r| r.get("content")).and_then(Value::as_str)
    && let Some(path) = path_from_raw(raw).or_else(|| b.locations.as_ref().and_then(|l| l.first()).map(|l| l.path.clone()))
  {
    ctx.pending_writes.insert(b.id.clone(), (path, content.to_owned()));
  }
  let named = matches!(
    b.verb_key.as_deref(),
    Some(
      "verb.todo"
        | "verb.ask"
        | "verb.wait"
        | "verb.kill"
        | IMAGE_GEN_VERB
        | SHOW_IMAGE_VERB
        | SHOW_VIDEO_VERB
        | SHOW_WIDGET_VERB
        | SEARCH_SESSIONS_VERB
        | READ_SESSION_VERB
        | SKILL_VERB
    )
  ) || b.verb_key.as_deref().is_some_and(|k| NAMED_TOOL_VERBS.contains(&k) || COMPUTER_VERBS.contains(&k));
  // A tool named by its bare-name title shows the target it picked; a packet without its input keeps the earlier one
  let target = if let Some(tg) = named_tool.and_then(|tool| tool.target) {
    Some(tg)
  } else if b.verb_key.as_deref() == Some(FIND_TOOLS_VERB) {
    None
  } else if matches!(b.verb_key.as_deref(), Some("verb.wait" | "verb.kill")) {
    shell_target(raw, ctx.as_deref())
  } else if b.verb_key.as_deref() == Some(WEB_SEARCH_VERB) {
    // No target until the query is known: the placeholder title ("Web search") only repeats the verb
    web_search_query(title, raw).map(|text| Target { text, mono: false, from_title: false })
  } else if b.verb_key.as_deref() == Some(IMAGE_GEN_VERB) {
    prompt_target(raw)
  } else if matches!(b.verb_key.as_deref(), Some(SHOW_IMAGE_VERB | SHOW_VIDEO_VERB)) {
    // A title-less completion must not replace the recording's caption with its file name.
    if b.verb_key.as_deref() == Some(SHOW_VIDEO_VERB) && raw.is_none() && b.target.is_some() {
      None
    } else {
      show_image_target(mcp_tool_args(raw), b.locations.as_deref())
    }
  } else if b.verb_key.as_deref() == Some(SHOW_WIDGET_VERB) {
    show_widget_target(mcp_tool_args(raw), b.locations.as_deref())
  } else if let Some(key @ (SEARCH_SESSIONS_VERB | READ_SESSION_VERB)) = b.verb_key.as_deref() {
    session_tool_target(key, mcp_tool_args(raw))
  } else if let Some(key) = b.verb_key.as_deref().filter(|k| COMPUTER_VERBS.contains(k)) {
    computer_tool_target(key, mcp_tool_args(raw))
  } else if b.mcp_server.is_some() {
    // Set once from the call's identity; a later update's arguments do not replace it
    mcp_target
  } else {
    pick_target(u, b.kind)
  };
  if let Some(tg) = target
    && !(named && tg.from_title)
    && (!tg.from_title || b.target.is_none())
  {
    b.target = Some(tg.text);
    b.target_mono = Some(tg.mono);
  }
  // The built-in agent's `bash` with `background` answers with the job id (`rawOutput.job`): later checks of that id
  // name the command, as Devin's parked shells do
  if let Some(ctx) = ctx.as_deref_mut()
    && b.kind == ToolKind::Execute
    && !named
    && let (Some(id), Some(command)) = (u.get("rawOutput").and_then(|o| o.get("job")).and_then(Value::as_str), b.target.as_ref())
  {
    ctx.shells.insert(id.to_owned(), command.clone());
  }
  let status_completed = str_of(u, "status") == Some("completed");
  let pending_write = match ctx.as_deref_mut() {
    Some(ctx) if status_completed && !matches!(b.content, Some(ToolContent::Diff { .. })) => ctx.pending_writes.remove(&b.id),
    _ => None,
  };
  if let Some((path, content)) = pending_write
    && u.get("rawOutput").and_then(|o| o.get("metadata")).and_then(|m| m.get("exists")) == Some(&Value::Bool(false))
  {
    let lines = diff_lines("", &content);
    let add = lines.iter().filter(|l| l.kind == DiffKind::Add).count() as u64;
    let diff = ToolContent::Diff { lines, source: Some(DiffSource::whole(path, String::new(), content)) };
    let items =
      u.get("content").and_then(Value::as_array).filter(|a| !a.is_empty()).map(|a| tool_contents(a, ctx.as_deref(), false)).unwrap_or_default();
    let receipts: Vec<ToolContent> = items.into_iter().filter(|x| matches!(x, ToolContent::Text { text } if !text.is_empty())).collect();
    b.contents = if receipts.is_empty() {
      None
    } else {
      let mut all = vec![diff.clone()];
      all.extend(receipts);
      Some(all)
    };
    b.content = Some(diff);
    b.diff_stat = Some(DiffStat { add, del: 0 });
  }
  let parsed_search_hits = if b.kind == ToolKind::Search {
    search_json_hits(u)
  } else {
    None
  };
  if let Some(hits) = parsed_search_hits {
    b.content = Some(ToolContent::List { items: hits });
    b.contents = None;
    // Drop a single line-less scope location left from the opening `tool_call` once structured hits arrive.
    if u.get("locations").and_then(Value::as_array).is_none_or(Vec::is_empty)
      && b.locations.as_ref().is_some_and(|l| l.len() == 1 && l[0].line.is_none())
    {
      b.locations = None;
    }
  } else if let Some(items) = u.get("content").and_then(Value::as_array).filter(|a| !a.is_empty()) {
    let list = tool_contents(items, ctx.as_deref(), b.mcp_server.is_some());
    let primary = list.iter().find(|x| matches!(x, ToolContent::Diff { .. })).or(list.first()).cloned();
    // Kimi sends the edit diff before execution, then a plain success receipt: keep the diff
    let keep_diff = b.kind == ToolKind::Edit
      && b.status == ToolStatus::Completed
      && matches!(b.content, Some(ToolContent::Diff { .. }))
      && list.len() == 1
      && matches!(primary, Some(ToolContent::Text { .. }));
    if let Some(c) = primary
      && !keep_diff
    {
      b.content = Some(c);
      let diffs: Vec<&Vec<DiffLine>> = list
        .iter()
        .filter_map(|x| match x {
          ToolContent::Diff { lines, .. } => Some(lines),
          _ => None,
        })
        .collect();
      b.diff_stat = if diffs.is_empty() {
        None
      } else {
        Some(DiffStat {
          add: diffs.iter().map(|d| d.iter().filter(|l| l.kind == DiffKind::Add).count() as u64).sum(),
          del: diffs.iter().map(|d| d.iter().filter(|l| l.kind == DiffKind::Del).count() as u64).sum(),
        })
      };
      b.contents = if list.len() > 1 { Some(list) } else { None };
    }
  }
  // Codex can title a patch only "Edit files" and omit locations. The diff is authoritative about which files changed.
  if b.kind == ToolKind::Edit {
    let mut paths = Vec::new();
    for item in b.contents.as_deref().unwrap_or(b.content.as_slice()) {
      if let ToolContent::Diff { source: Some(source), .. } = item
        && !source.path.is_empty()
        && !paths.contains(&source.path)
      {
        paths.push(source.path.clone());
      }
    }
    if !paths.is_empty() {
      b.target = Some(paths.iter().map(|p| crate::json::basename(p)).collect::<Vec<_>>().join(", "));
      b.target_mono = Some(false);
    }
  }
  if b.kind == ToolKind::Read {
    attach_read_image_uris(b);
  }
  if b.verb_key.as_deref() == Some(IMAGE_GEN_VERB) && !b.status.is_open() {
    attach_saved_images(b, u, ctx.as_deref());
  }
  if b.verb_key.as_deref() == Some(SHOW_IMAGE_VERB) {
    attach_shown_images(b, ctx.as_deref());
  }
  if b.verb_key.as_deref() == Some(SHOW_VIDEO_VERB) {
    attach_shown_video(b, ctx.as_deref());
  }
  if b.verb_key.as_deref() == Some(SHOW_WIDGET_VERB) {
    attach_shown_widget(b, ctx.as_deref());
  }
  // pi-acp and the claude / codex adapters stream terminal output through _meta
  let term_out = meta.and_then(|m| m.get("terminal_output").filter(|v| !v.is_null()).or_else(|| m.get("terminal_output_delta")));
  if let Some(term_out) = term_out {
    append_terminal_output(b, term_out);
  }
  if let Some(code) =
    meta.and_then(|m| m.get("terminal_exit")).and_then(|e| e.get("exit_code")).and_then(Value::as_f64).filter(|c| *c != 0.0)
  {
    let prev = match &b.content {
      Some(ToolContent::Text { text }) => text.clone(),
      _ => String::new(),
    };
    let code_text = js_num(code);
    if !prev.ends_with(&format!("exit code {code_text}")) {
      b.content = Some(ToolContent::Text { text: slice16(&append_exit_code(&prev, &code_text), TOOL_OUTPUT_MAX) });
    }
  }
  // A terminal item the agent cannot stream through _meta expects a client-side terminal, which is not provided
  let agent_wired =
    meta.is_some_and(|m| ["terminal_info", "terminal_output", "terminal_output_delta", "terminal_exit"].iter().any(|k| m.contains_key(*k)));
  if b.content.is_none()
    && !agent_wired
    && let Some(term) = u.get("content").and_then(Value::as_array).and_then(|a| a.iter().find(|c| str_of(c, "type") == Some("terminal")))
  {
    b.content = Some(ToolContent::Text { text: tp("host.terminalNotWired", &[("id", str_of(term, "terminalId").unwrap_or("undefined"))]) });
  }
  // The built-in agent's `{ "job": id }` only links a background command to its checks; it is no output
  let job_link = |o: &Value| o.as_object().is_some_and(|m| m.len() == 1 && m.contains_key("job"));
  if b.content.is_none()
    && let Some(out) = u.get("rawOutput").filter(|v| !v.is_null() && !job_link(v))
  {
    if let Some(list) = mcp_raw_output(out, ctx.as_deref(), b.mcp_server.is_some()) {
      b.content = list.first().cloned();
      b.contents = if list.len() > 1 { Some(list) } else { None };
    } else {
      let text = match formatted_output(out) {
        Some((text, Some(code))) => append_exit_code(&text, &code),
        Some((text, None)) => text,
        None => match out {
          Value::String(s) => if b.mcp_server.is_some() { pretty_json_text(s).into_owned() } else { s.clone() },
          other => pretty(other),
        },
      };
      if !text.trim().is_empty() {
        b.content = Some(ToolContent::Text { text: slice16(&text, TOOL_OUTPUT_MAX) });
      }
    }
  }
  if b.content.is_none()
    && b.verb_key.as_deref() == Some("verb.sendMessage")
    && let Some(full) = raw
      .and_then(|r| r.get("text").or_else(|| r.get("Message")))
      .and_then(Value::as_str)
      .map(str::trim)
      .filter(|s| !s.is_empty() && (s.contains('\n') || b.target.as_deref() != Some(*s)))
  {
    // Preserve the full body of a multi-line or truncated `post_message` / `send_message` call so the row expands
    b.content = Some(ToolContent::Text { text: slice16(full, TOOL_OUTPUT_MAX) });
  }
  if is_todo_tool(b) && b.status == ToolStatus::Completed {
    // Parse the full wire result before the preview's size limit
    let entries = todo_entries(u.get("rawOutput").unwrap_or(&Value::Null)).or_else(|| match &b.content {
      Some(ToolContent::Text { text }) => todo_entries(&Value::String(text.clone())),
      _ => None,
    });
    if entries.is_some() {
      b.todo_entries = entries;
    }
  }
  // A computer_act reply says which elements the steps acted on: the row names them in place of what the call sent
  if b.verb_key.as_deref() == Some(COMPUTER_ACT_VERB)
    && let Some(ToolContent::Text { text }) = &b.content
    && let Some(did) = computer_did(text)
    && let Some((app, _)) = b.target.as_deref().and_then(|t| t.split_once('\n'))
    && !app.is_empty()
  {
    b.target = Some(format!("{app}\n{did}"));
  }
  // A skill load is one row naming the skill, its SKILL.md as the location: the receipt ("Launching skill: …") or the
  // instructions it printed are for the model. A failure keeps its message. Re-applied on every packet, since a later
  // `kind` or command would otherwise turn the row back into a read or a shell command
  if let Some(skill) = skill_load(b, meta, title, raw, siblings) {
    set_verb(b, SKILL_VERB);
    b.kind = ToolKind::Other;
    b.target = skill.name.or(skill_before);
    b.target_mono = Some(false);
    if let Some(path) = skill.path {
      b.locations = Some(vec![Location { path, line: None }]);
    }
    b.read_range = None;
    if b.status != ToolStatus::Failed {
      b.content = None;
      b.contents = None;
    }
  }
  // A ScheduleWakeup row names the time the session resumes; the result's instructions are for the model. A failure keeps
  // its message
  if let Some(key) = wakeup_verb(b, meta, raw) {
    set_verb(b, key);
    b.kind = ToolKind::Other;
    let time = match &b.content {
      Some(ToolContent::Text { text }) => wakeup_time(text),
      _ => None,
    };
    b.target = if key == WAKEUP_STOP_VERB { None } else { time.or(wake_before) };
    b.target_mono = Some(false);
    if b.status != ToolStatus::Failed {
      b.content = None;
      b.contents = None;
    }
  }
  true
}

/// OpenCode's permission request embeds a low-fidelity copy of the call: with a block already there, take only what
/// the request can improve. Without a block the request's toolCall applies whole
pub fn permission_tool_update(existing: Option<&ToolCallBlock>, tc: &Value) -> Value {
  let mut u = Map::new();
  u.insert("sessionUpdate".into(), Value::from("tool_call_update"));
  let Some(existing) = existing else {
    if let Some(o) = tc.as_object() {
      for (k, v) in o {
        u.insert(k.clone(), v.clone());
      }
    }
    return Value::Object(u);
  };
  u.insert("toolCallId".into(), tc.get("toolCallId").cloned().unwrap_or(Value::Null));
  if let Some(st) = text_of(tc, "status") {
    u.insert("status".into(), Value::from(st));
  }
  if let Some(k) = text_of(tc, "kind")
    && k != "other"
    && matches!(existing.kind, ToolKind::Other | ToolKind::Think)
  {
    u.insert("kind".into(), Value::from(k));
  }
  let tc_meta = tc.get("_meta").and_then(Value::as_object);
  let tc_title = str_of(tc, "title");
  let tc_raw = tc.get("rawInput").and_then(Value::as_object);
  // A permission request that carries MCP identity upgrades an unclassified generic row (e.g. a streaming placeholder)
  let gains_mcp = existing.mcp_server.is_none()
    && existing.verb_key.is_none()
    && matches!(existing.kind, ToolKind::Other | ToolKind::Think)
    && mcp_identity(tc, tc_meta, tc_title, tc_raw).is_some();
  let file_kind = matches!(existing.kind, ToolKind::Read | ToolKind::Edit | ToolKind::Delete | ToolKind::Move);
  if existing.target.is_none() || gains_mcp || (file_kind && existing.locations.as_ref().is_none_or(Vec::is_empty)) {
    if let Some(title) = tc.get("title") {
      u.insert("title".into(), title.clone());
    }
    if let Some(raw) = tc.get("rawInput") {
      u.insert("rawInput".into(), raw.clone());
    }
    if gains_mcp {
      if let Some(name) = tc.get("name") {
        u.insert("name".into(), name.clone());
      }
      if let Some(meta) = tc.get("_meta") {
        u.insert("_meta".into(), meta.clone());
      }
    }
  }
  let raw_for_path = u.get("rawInput").or(tc.get("rawInput")).and_then(Value::as_object);
  if let Some(locs) = tc.get("locations").and_then(Value::as_array)
    && !locs.is_empty()
    && existing.locations.as_ref().is_none_or(Vec::is_empty)
    && path_from_raw(raw_for_path).is_none()
  {
    u.insert("locations".into(), Value::Array(locs.clone()));
  }
  Value::Object(u)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn terminal_output_delta_fast_path_appends_in_place_and_caps_utf16() {
    let mut b = empty_tool("tc1".into());
    b.kind = ToolKind::Execute;
    b.content = Some(ToolContent::Text { text: tp("host.terminalNotWired", &[("id", "t1")]) });
    assert!(merge_tool(
      &mut b,
      &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tc1", "_meta": { "terminal_output_delta": { "terminal_id": "t1", "data": "hello " } } }),
      None, [&[], &[]],
    ));
    assert!(merge_tool(
      &mut b,
      &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tc1", "_meta": { "terminal_output_delta": { "terminal_id": "t1", "data": "world" } } }),
      None, [&[], &[]],
    ));
    assert_eq!(b.content, Some(ToolContent::Text { text: "hello world".into() }));

    // UTF-16 cap matches `slice16` exactly, including surrogate pairs (emoji = 2 UTF-16 code units)
    let mut wide = "a".repeat(TOOL_OUTPUT_MAX - 1);
    wide.push('😀');
    b.content = Some(ToolContent::Text { text: "a".repeat(TOOL_OUTPUT_MAX - 1) });
    assert!(!merge_tool(
      &mut b,
      &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tc1", "_meta": { "terminal_output_delta": { "data": "😀tail" } } }),
      None, [&[], &[]],
    ), "a delta fully clipped by TOOL_OUTPUT_MAX leaves the block unchanged");
    assert_eq!(b.content, Some(ToolContent::Text { text: slice16(&(wide + "tail"), TOOL_OUTPUT_MAX) }));

    // Once an ASCII or multi-byte buffer is at TOOL_OUTPUT_MAX, further pure output deltas report no change
    b.content = Some(ToolContent::Text { text: "x".repeat(TOOL_OUTPUT_MAX) });
    assert!(!merge_tool(
      &mut b,
      &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tc1", "_meta": { "terminal_output_delta": { "data": "more" } } }),
      None, [&[], &[]],
    ));
    b.content = Some(ToolContent::Text { text: "中".repeat(TOOL_OUTPUT_MAX) });
    assert!(!merge_tool(
      &mut b,
      &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tc1", "_meta": { "terminal_output_delta": { "data": "更多" } } }),
      None, [&[], &[]],
    ));
  }
}
