//! Which tool a call is: its kind and verb from the adapter's kind, title or name (shell, web search, image
//! generation, Acpira's own MCP tools, other MCP servers), and the English verb stripped from a title

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use acpira_shared::session_links::{parse_session_ref, session_link};
use acpira_shared::transcript::*;

use crate::i18n::t;
use crate::json::str_of;

use super::tool_target::Target;

pub(super) fn verb_key(kind: ToolKind) -> &'static str {
  match kind {
    ToolKind::Read => "verb.read",
    ToolKind::Edit => "verb.edit",
    ToolKind::Delete => "verb.delete",
    ToolKind::Move => "verb.move",
    ToolKind::Search => "verb.search",
    ToolKind::Execute => "verb.execute",
    ToolKind::Think => "verb.think",
    ToolKind::Fetch => "verb.fetch",
    ToolKind::SwitchMode => "verb.switch_mode",
    ToolKind::Other => "verb.other",
  }
}

pub fn verb_of(kind: ToolKind) -> String {
  t(verb_key(kind))
}

pub(super) static TODO_TITLE: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?i)^todo([_\s-]?(write|update|read|list))?$"));
pub(super) static ASK_TITLE: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(ask_?user_?questions?|ask(ed|ing)?\s+(the\s+)?(user\s+)?(\d+\s+)?questions?\b)"));
/// Devin's `get_output` / `kill_shell`, and the built-in agent's `job` tool: the bare name its row opens with, then
/// "Check job 3 (wait 30s)" / "Stop job 3" once the arguments are known (`acpira-agent` `tools/mod.rs`)
static SHELL_WAIT: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(get_output|read(ing)?\s+shell(\s+output)?|job|check\s+job\s+\S+(\s+\(wait\s+\d+s\))?)$"));
static SHELL_KILL: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(kill_shell|kill(ing)?\s+shell|stop\s+job\s+\S+)$"));
/// The built-in agent's `job` typing into an interactive job: the typed text is the row's point, so it keeps its title
pub(super) static JOB_INPUT: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?i)^type\s+into\s+job\s"));
/// Image generation tools by name: codex-acp's "Image generation" title, Grok's `image_gen` / `image_edit` (`x.ai/tool` name)
pub(super) static IMAGE_GEN: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(image[_\s-]?gen(eration)?|generate[_\s-]?image|image[_\s-]?edit)$"));
/// Grok's display titles for the same tools (`imagine: <prompt>` / `imagine-edit: <prompt>`; source strings, not yet seen on the wire)
pub(super) static IMAGE_GEN_TITLE: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?i)^imagine(-edit)?:\s"));
/// An absolute image path (POSIX, `C:\`, or file://) inside a tool's text result; group 1 is the path. The leading boundary keeps
/// a relative `images/1.jpg` from matching as `/1.jpg`
pub(super) static SAVED_IMAGE_PATH: LazyLock<Regex> = LazyLock::new(|| {
  acpira_shared::re::compile(r#"(?i)(?:^|[\s"'`(<\[=:])((?:file://|[A-Za-z]:[\\/]|/)[^\s"'`<>()\[\]]*?\.(?:png|jpe?g|gif|webp))\b"#)
});
pub const IMAGE_GEN_VERB: &str = "verb.imagegen";
/// A web search keeps the plain search verb as its key: the `fetch` kind (globe icon) tells it from a local search,
/// and the key marks the row so later packets keep it a web search
pub const WEB_SEARCH_VERB: &str = "verb.search";
/// A web search by title: the placeholder "Web search" (claude-agent-acp 0.83, codex-acp 1.13) and codex-acp's
/// "Web search: <query>"; group 1 is the query
static WEB_SEARCH_TITLE: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?i)^web[ _]?search(?::\s*(.*))?$"));
/// claude-agent-acp 0.83's WebSearch once its input is complete: `Search "<query>"` (counted only on a `fetch` row,
/// since a grep could be titled the same); group 1 is the query
static CLAUDE_SEARCH_TITLE: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r#"^Search "(.+)"$"#));

pub(super) enum WebTool {
  Search,
  OpenPage,
}

/// Which web tool a call is. claude-agent-acp 0.83 files WebSearch as `fetch` titled "Web search", then `Search "<query>"`
/// with `rawInput.query` (WebFetch keeps `fetch` with `rawInput.url`); codex-acp 1.13 files its web_search item as `search`
/// titled "Web search[: <query>]" / "Open page: <url>" with `rawInput { type: "webSearch", query, action }`
pub(super) fn web_tool(b: &ToolCallBlock, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<WebTool> {
  if b.mcp_server.is_some() || b.verb_key.as_deref().is_some_and(|k| k != WEB_SEARCH_VERB) {
    return None;
  }
  // codex-acp's action decides, and may only arrive with the completion
  if let Some(raw) = raw.filter(|r| r.get("type").and_then(Value::as_str) == Some("webSearch")) {
    return match raw.get("action").and_then(|a| a.get("type")).and_then(Value::as_str) {
      Some("openPage") => Some(WebTool::OpenPage),
      Some("findInPage") => None,
      _ => Some(WebTool::Search),
    };
  }
  let title = title.map(str::trim).unwrap_or("");
  let fetch_query = b.kind == ToolKind::Fetch
    && (CLAUDE_SEARCH_TITLE.is_match(title) || raw.is_some_and(|r| r.get("query").is_some_and(Value::is_string) && r.get("url").is_none()));
  (b.verb_key.is_some() || WEB_SEARCH_TITLE.is_match(title) || fetch_query).then_some(WebTool::Search)
}

/// The query of a web search: codex-acp's `action.query` / `action.queries`, then `rawInput.query`, then the title
pub(super) fn web_search_query(title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<String> {
  let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
  if let Some(raw) = raw {
    let action = raw.get("action");
    if let Some(q) = text(action.and_then(|a| a.get("query"))) {
      return Some(q);
    }
    let queries: Vec<&str> = action
      .and_then(|a| a.get("queries"))
      .and_then(Value::as_array)
      .into_iter()
      .flatten()
      .filter_map(Value::as_str)
      .map(str::trim)
      .filter(|q| !q.is_empty())
      .collect();
    if !queries.is_empty() {
      return Some(queries.join(", "));
    }
    if let Some(q) = text(raw.get("query")) {
      return Some(q);
    }
  }
  let title = title?.trim();
  let found = WEB_SEARCH_TITLE.captures(title).and_then(|c| c.get(1)).or_else(|| CLAUDE_SEARCH_TITLE.captures(title).and_then(|c| c.get(1)));
  found.map(|m| m.as_str().trim().to_owned()).filter(|q| !q.is_empty())
}
static KIND_BY_TITLE: LazyLock<Vec<(Regex, ToolKind)>> = LazyLock::new(|| {
  [
    (r"(?i)^(read|open|view|cat)(_[a-z]+)*$", ToolKind::Read),
    (r"(?i)^(write|edit|create|patch|apply_?patch|str_?replace|insert)(_[a-z]+)*$", ToolKind::Edit),
    (r"(?i)^(list|ls|dir|glob|grep|find|search)(_[a-z]+)*$", ToolKind::Search),
    (r"(?i)^(web_?search|google|bing)(_[a-z]+)*$", ToolKind::Search),
    (r"(?i)^(bash|shell|terminal|exec|execute|run|command)(_[a-z]+)*$", ToolKind::Execute),
    (r"(?i)^(web_?fetch|fetch|browse|curl)(_[a-z]+)*$", ToolKind::Fetch),
  ]
  .into_iter()
  .map(|(r, k)| (acpira_shared::re::compile(r), k))
  .collect()
});
static STRIP_VERB: LazyLock<Regex> = LazyLock::new(|| {
  acpira_shared::re::compile(r"(?i)^(read(ing)?|edit(ing)?|write|writing|search(ing)?|run(ning)?|execute|executing|fetch(ing)?|delete|deleting|move|moving|list(ing)?)\s+(?:(?:files?|directory|command)(?:\s+|$))?")
});
pub(super) static DATA_URL: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?s)^data:([\w.+-]+/[\w.+-]+)?;base64,(.+)$"));

pub(super) fn shell_verb(meta: Option<&Map<String, Value>>, title: Option<&str>) -> Option<&'static str> {
  match meta.and_then(|m| m.get("cognition.ai/inferenceToolName")).and_then(Value::as_str) {
    Some("get_output") => return Some("verb.wait"),
    Some("kill_shell") => return Some("verb.kill"),
    _ => {}
  }
  let title = title.filter(|t| !t.is_empty())?.trim();
  if SHELL_WAIT.is_match(title) {
    Some("verb.wait")
  } else if SHELL_KILL.is_match(title) {
    Some("verb.kill")
  } else {
    None
  }
}

pub(super) fn infer_kind(title: Option<&str>) -> Option<ToolKind> {
  let name = title.filter(|t| !t.is_empty())?.trim();
  KIND_BY_TITLE.iter().find(|(re, _)| re.is_match(name)).map(|(_, k)| *k)
}

/// Acpira's own MCP tool (`acpira mcp`, see `host_mcp.rs`) as each adapter names it: claude-agent-acp
/// `mcp__acpira__show_image`, codex-acp `mcp.acpira.show_image` (+ rawInput `{ server, tool, arguments }`), OpenCode
/// `acpira_show_image`, `agy acp` `mcp_acpira_show_image` or, under its alias for the server (`AGY_MCP`),
/// `mcp_acpira_0db272fb_show_image`, Factory Droid `acpira___show_image` (+ `_meta.factory`), and a bare `show_image`
/// from adapters that drop the server prefix. Anchored at the start so a multi-tool title (such as Droid's
/// `Search tools: ..., tools.mcp.acpira.search_sessions`) never matches on its trailing item.
static SHOW_IMAGE: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(?:(?:run\s+)?(?:mcp[_.:/-]{1,2})?acpira[_.:/-]{1,3}(?:[0-9a-f]{8}_)?)?show_image$"));
pub const SHOW_IMAGE_VERB: &str = "verb.showImage";

/// Factory Droid (`droid` 1.27.0) tags MCP calls with `_meta.factory { source: "mcp", server, tool }`
/// (`source: "connector"` is a Factory connector, not an MCP server).
fn factory_mcp(meta: Option<&Map<String, Value>>) -> Option<(&str, &str)> {
  let f = meta?.get("factory")?.as_object()?;
  if f.get("source").and_then(Value::as_str) != Some("mcp") {
    return None;
  }
  let server = f.get("server").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
  let tool = f.get("tool").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
  Some((server, tool))
}

/// Strips `agy`'s duplicate-registration `_<8 hex>` suffix from a server name (`acpira_0db272fb` -> `acpira`).
fn strip_agy_server_alias(server: &str) -> &str {
  if let Some((base, suffix)) = server.rsplit_once('_')
    && !base.is_empty()
    && suffix.len() == 8
    && suffix.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
  {
    return base;
  }
  server
}

/// Antigravity (`agy` 1.5.26+) invokes lazy-loaded MCP tools through `call_mcp_tool` with
/// `rawInput { ServerName, ToolName, Arguments }` and reports `kind: "execute"`, `title: "MCP Tool ..."`.
fn agy_call_mcp<'a>(u: &Value, title: Option<&str>, raw: Option<&'a Map<String, Value>>) -> Option<(&'a str, &'a str)> {
  let raw = raw?;
  let server = raw.get("ServerName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
  let tool = raw.get("ToolName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
  let named = str_of(u, "name") == Some("call_mcp_tool");
  let titled = title.is_some_and(|t| t.trim_start().starts_with("MCP Tool"));
  let wrapped = raw.get("Arguments").is_some_and(Value::is_object);
  (named || titled || wrapped).then_some((strip_agy_server_alias(server), tool))
}

/// Cursor CLI (`agent acp` / `cursor-agent acp`) wraps MCP calls in `rawInput: { providerIdentifier, toolName, args }`.
fn cursor_mcp_raw(raw: Option<&Map<String, Value>>) -> Option<(&str, &str)> {
  let raw = raw?;
  let server = raw.get("providerIdentifier").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
  let tool = raw.get("toolName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
  Some((server, tool))
}

/// Cursor CLI files MCP calls as `kind: "other"` (or omits `kind` on `tool_call_update`) with
/// `rawInput: { providerIdentifier, toolName, args }`.
fn cursor_mcp<'a>(u: &Value, raw: Option<&'a Map<String, Value>>) -> Option<(&'a str, &'a str)> {
  if str_of(u, "kind").is_some_and(|k| !k.is_empty() && k != "other") {
    return None;
  }
  cursor_mcp_raw(raw)
}

/// Devin (3000.16.16) puts the qualified MCP name in `toolName` on the call and `inferenceToolName` on updates.
fn devin_mcp_name(meta: Option<&Map<String, Value>>) -> Option<&str> {
  let meta = meta?;
  ["cognition.ai/toolName", "cognition.ai/inferenceToolName"]
    .into_iter()
    .filter_map(|key| meta.get(key).and_then(Value::as_str))
    .find(|name| name.starts_with("mcp__"))
}

/// Candidate names for Acpira's own MCP tools: title, `name`, codex-acp's `rawInput.tool` (when `server` is absent or
/// `"acpira"`), codex-acp 2.x's `"acpira: <tool>"` title, Droid's `_meta.factory`, `agy`'s `call_mcp_tool`, Cursor
/// CLI's `rawInput { providerIdentifier, toolName }` and Devin's qualified name
pub(crate) fn acpira_tool_candidates<'a>(
  u: &'a Value,
  meta: Option<&'a Map<String, Value>>,
  title: Option<&'a str>,
  raw: Option<&'a Map<String, Value>>,
) -> [Option<&'a str>; 8] {
  let factory = factory_mcp(meta)
    .filter(|(server, _)| server.eq_ignore_ascii_case(acpira_shared::host_tools::SERVER))
    .map(|(_, tool)| tool);
  let raw_tool = raw
    .filter(|r| {
      r.get("server")
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().eq_ignore_ascii_case(acpira_shared::host_tools::SERVER))
    })
    .and_then(|r| r.get("tool"))
    .and_then(Value::as_str);
  let colon_tool = title.and_then(|t| {
    let (server, tool) = t.trim().split_once(": ")?;
    server.trim().eq_ignore_ascii_case(acpira_shared::host_tools::SERVER).then(|| tool.trim())
  });
  let agy_mcp = agy_call_mcp(u, title, raw)
    .filter(|(server, _)| server.eq_ignore_ascii_case(acpira_shared::host_tools::SERVER))
    .map(|(_, tool)| tool);
  let cursor_mcp = cursor_mcp(u, raw)
    .filter(|(server, _)| server.eq_ignore_ascii_case(acpira_shared::host_tools::SERVER))
    .map(|(_, tool)| tool);
  [title, str_of(u, "name"), raw_tool, colon_tool, factory, agy_mcp, cursor_mcp, devin_mcp_name(meta)]
}

pub(super) fn is_show_image_call(u: &Value, meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> bool {
  acpira_tool_candidates(u, meta, title, raw).into_iter().flatten().any(|x| SHOW_IMAGE.is_match(x.trim()))
}

/// Acpira's `show_video`, in the same adapter namings as show_image.
static SHOW_VIDEO: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(?:(?:run\s+)?(?:mcp[_.:/-]{1,2})?acpira[_.:/-]{1,3}(?:[0-9a-f]{8}_)?)?show_video$"));
pub const SHOW_VIDEO_VERB: &str = "verb.showVideo";

pub(super) fn is_show_video_call(u: &Value, meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> bool {
  acpira_tool_candidates(u, meta, title, raw).into_iter().flatten().any(|x| SHOW_VIDEO.is_match(x.trim()))
}

/// Acpira's `show_widget`, in the same namings as show_image
static SHOW_WIDGET: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(?:(?:run\s+)?(?:mcp[_.:/-]{1,2})?acpira[_.:/-]{1,3}(?:[0-9a-f]{8}_)?)?show_widget$"));
pub const SHOW_WIDGET_VERB: &str = "verb.showWidget";

pub(super) fn is_show_widget_call(u: &Value, meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> bool {
  acpira_tool_candidates(u, meta, title, raw).into_iter().flatten().any(|x| SHOW_WIDGET.is_match(x.trim()))
}

/// Acpira's session tools (`host_mcp.rs` search_sessions / read_session), in the same namings as show_image
static SESSION_TOOL: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(?:(?:run\s+)?(?:mcp[_.:/-]{1,2})?acpira[_.:/-]{1,3}(?:[0-9a-f]{8}_)?)?(search_sessions|read_session)$"));
pub const SEARCH_SESSIONS_VERB: &str = "verb.searchSessions";
pub const READ_SESSION_VERB: &str = "verb.readSession";

pub(super) fn session_tool_verb(
  u: &Value,
  meta: Option<&Map<String, Value>>,
  title: Option<&str>,
  raw: Option<&Map<String, Value>>,
) -> Option<&'static str> {
  let tool = acpira_tool_candidates(u, meta, title, raw)
    .into_iter()
    .flatten()
    .find_map(|x| SESSION_TOOL.captures(x.trim()).map(|c| c[1].to_ascii_lowercase()))?;
  Some(if tool == "search_sessions" { SEARCH_SESSIONS_VERB } else { READ_SESSION_VERB })
}

/// Acpira's computer-use tools (`host_mcp/tools.rs`), in the same namings as show_image
static COMPUTER_TOOL: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(?:(?:run\s+)?(?:mcp[_.:/-]{1,2})?acpira[_.:/-]{1,3}(?:[0-9a-f]{8}_)?)?computer_(apps|observe|act|see)$"));
pub const COMPUTER_APPS_VERB: &str = "verb.computerApps";
pub const COMPUTER_OBSERVE_VERB: &str = "verb.computerObserve";
pub const COMPUTER_ACT_VERB: &str = "verb.computerAct";
pub const COMPUTER_SEE_VERB: &str = "verb.computerSee";
pub const COMPUTER_VERBS: [&str; 4] = [COMPUTER_APPS_VERB, COMPUTER_OBSERVE_VERB, COMPUTER_ACT_VERB, COMPUTER_SEE_VERB];

/// Codex's bundled computer-use MCP server (`unified-computer-use@openai-bundled`): `cua_repl` exposes `js` and
/// `js_reset`, arriving via codex-acp 2.x (`cua_repl: js` + `rawInput { server, tool, arguments }`) or 1.x (`mcp.cua_repl.js`)
fn is_codex_cua_call(meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> bool {
  let matches = |server: &str, tool: &str| {
    server.eq_ignore_ascii_case("cua_repl") && matches!(tool.to_ascii_lowercase().as_str(), "js" | "js_reset")
  };
  if let Some((server, tool)) = codex_mcp(meta, title, raw)
    && matches(&server, &tool)
  {
    return true;
  }
  if let (Some(server), Some(tool)) = (
    raw.and_then(|r| r.get("server")).and_then(Value::as_str),
    raw.and_then(|r| r.get("tool")).and_then(Value::as_str),
  ) && matches(server.trim(), tool.trim())
  {
    return true;
  }
  title.and_then(|t| t.trim().split_once(": ")).is_some_and(|(s, tool)| matches(s.trim(), tool.trim()))
}

pub(super) fn computer_tool_verb(
  u: &Value,
  meta: Option<&Map<String, Value>>,
  title: Option<&str>,
  raw: Option<&Map<String, Value>>,
) -> Option<&'static str> {
  if let Some(tool) = acpira_tool_candidates(u, meta, title, raw)
    .into_iter()
    .flatten()
    .find_map(|x| COMPUTER_TOOL.captures(x.trim()).map(|c| c[1].to_ascii_lowercase()))
  {
    return Some(match tool.as_str() {
      "apps" => COMPUTER_APPS_VERB,
      "observe" => COMPUTER_OBSERVE_VERB,
      "act" => COMPUTER_ACT_VERB,
      _ => COMPUTER_SEE_VERB,
    });
  }
  is_codex_cua_call(meta, title, raw).then_some(COMPUTER_ACT_VERB)
}

/// A computer tool's target, which the webview reads back (`chat/computerTools.ts`): the app as the agent named it (a
/// path or bundle id cut to its last part), and for `act` a second line with what the steps do, in the driver's `> `
/// line format (`click "Select", type "hello"`). Refs mean nothing on a row, so a click names its element only once the
/// driver's reply has said which one it was (`computer_did`). Codex's `cua_repl` carries no app argument, only a
/// user-facing `title`, which goes on the second line with an empty first line so consecutive calls group together
pub(super) fn computer_tool_target(key: &str, args: Option<&Map<String, Value>>) -> Option<Target> {
  let args = args?;
  if let Some(app) = args.get("app").and_then(Value::as_str).map(str::trim).filter(|a| !a.is_empty()) {
    let app = app.rsplit(['/', '\\']).next().unwrap_or(app);
    let app = app.strip_suffix(".exe").or_else(|| app.strip_suffix(".app")).unwrap_or(app);
    let text = match (key, args.get("steps").and_then(Value::as_array)) {
      (COMPUTER_ACT_VERB, Some(steps)) => format!("{app}\n{}", steps.iter().map(step_label).collect::<Vec<_>>().join(", ")),
      _ => app.to_owned(),
    };
    return Some(Target { text, mono: false, from_title: false });
  }
  if key == COMPUTER_ACT_VERB
    && let Some(title) = args.get("title").and_then(Value::as_str)
  {
    let cleaned: String = title.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let cleaned = cleaned.trim();
    if !cleaned.is_empty() {
      return Some(Target { text: format!("\n{cleaned}"), mono: false, from_title: false });
    }
  }
  None
}

/// One step as the driver's `> ` line writes it, from the step the agent sent (object or short array form)
fn step_label(step: &Value) -> String {
  let field = |object: &str, index: usize| match step {
    Value::Array(parts) => parts.get(index).and_then(Value::as_str),
    _ => step.get(object).and_then(Value::as_str),
  };
  let verb = field("do", 0).or_else(|| step.get("action").and_then(Value::as_str)).unwrap_or("").trim();
  let what = match verb {
    // The short form `["type", text]` has no target; `["type", ref, text]` has one
    "type" => match step {
      Value::Array(parts) if parts.len() > 2 => field("text", 2),
      _ => field("text", 1),
    },
    "set" => field("value", 2),
    "key" => field("keys", 1),
    "menu" => field("path", 1),
    _ => None,
  };
  match what {
    Some(what) => format!("{verb} {}", Value::from(what.chars().map(|c| if c.is_control() { ' ' } else { c }).take(40).collect::<String>())),
    None => verb.to_owned(),
  }
}

/// The driver's `> ` line in a computer_act reply (`acpira-computer` `did_line`): what each step did, with the elements named
pub(super) fn computer_did(reply: &str) -> Option<&str> {
  reply.lines().take(3).find_map(|line| line.strip_prefix("> ")).map(str::trim).filter(|line| !line.is_empty())
}

/// A session tool's target, which the webview reads back (`splitSessionTarget`): the session as its canonical link first
/// when the call names one, then the turn range (`3-5`, `3-`, `-5`) of a read or the query of a search
pub(super) fn session_tool_target(key: &str, args: Option<&Map<String, Value>>) -> Option<Target> {
  let args = args?;
  let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
  let num = |k: &str| args.get(k).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())));
  let raw_session = text("session");
  let parsed = raw_session.and_then(parse_session_ref);
  let session = raw_session.map(|r| parsed.as_ref().map(|p| session_link(&p.id)).unwrap_or_else(|| r.to_owned()));
  let rest = if key == READ_SESSION_VERB {
    match (num("from"), num("to")) {
      (None, None) => parsed.as_ref().and_then(|p| p.locator.turn_range()).map(|(a, b)| format!("{a}-{b}")),
      (from, to) => Some(format!("{}-{}", from.map(|n| n.to_string()).unwrap_or_default(), to.map(|n| n.to_string()).unwrap_or_default())),
    }
  } else {
    text("query").map(str::to_owned)
  };
  let joined: Vec<String> = [session, rest].into_iter().flatten().collect();
  (!joined.is_empty()).then(|| Target { text: joined.join(" "), mono: false, from_title: false })
}

/// The tool's own arguments: codex-acp nests them under `arguments`, `agy`'s `call_mcp_tool` under `Arguments`,
/// Cursor CLI under `args` (alongside `providerIdentifier` / `toolName`), and the others send them as rawInput itself
pub(crate) fn mcp_tool_args(raw: Option<&Map<String, Value>>) -> Option<&Map<String, Value>> {
  let raw = raw?;
  if cursor_mcp_raw(Some(raw)).is_some() {
    return raw.get("args").and_then(Value::as_object);
  }
  raw.get("arguments").or_else(|| raw.get("Arguments")).and_then(Value::as_object).or(Some(raw))
}

/// claude-agent-acp's `mcp__<server>__<tool>` and codex-acp's `mcp.<server>.<tool>`
static CLAUDE_MCP: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"^mcp__([A-Za-z0-9-][A-Za-z0-9_-]*?)__(.+)$"));
static CODEX_MCP: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"^mcp\.([^.\s]+)\.(\S+)$"));
/// `agy acp`'s `mcp_<server>_<tool>` (agy 1.5.9, in `name`, with the title `Run <name>`). The server ends at the first
/// underscore, so a server whose own name holds one is cut short. A server whose name the process already holds under
/// another configuration is registered as `<server>_<8 hex>` (agy 1.5.13: a second session request of one process, each
/// carrying a fresh hub grant), which is no part of the tool's name
static AGY_MCP: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"^mcp_([^_\s]+)_(?:[0-9a-f]{8}_)?(\S+)$"));

/// An MCP tool call: the server's name as configured, the tool's own name, and its title when the agent knows it
pub(super) struct McpCall {
  pub(super) server: String,
  pub(super) tool: String,
  pub(super) title: Option<String>,
}

/// codex-acp's MCP call shape: 1.x titles `mcp.<server>.<tool>` and 2.x titles `<server>: <tool>` with
/// `_meta.is_mcp_tool_call: true` and `rawInput: { server, tool, arguments }`
fn codex_mcp(meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<(String, String)> {
  let s = |v: Option<&Value>| v.and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
  if let Some(c) = title.and_then(|x| CODEX_MCP.captures(x.trim())) {
    let server = s(raw.and_then(|r| r.get("server"))).unwrap_or_else(|| c[1].to_owned());
    let tool = s(raw.and_then(|r| r.get("tool"))).unwrap_or_else(|| c[2].to_owned());
    return Some((server, tool));
  }
  if meta.and_then(|m| m.get("is_mcp_tool_call")) == Some(&Value::Bool(true)) {
    if let (Some(server), Some(tool)) = (s(raw.and_then(|r| r.get("server"))), s(raw.and_then(|r| r.get("tool")))) {
      return Some((server, tool));
    }
    if let Some((server, tool)) = title.and_then(|t| t.trim().split_once(": ")) {
      let (server, tool) = (server.trim(), tool.trim());
      if !server.is_empty()
        && !tool.is_empty()
        && !server.chars().any(char::is_whitespace)
        && !tool.chars().any(char::is_whitespace)
      {
        return Some((server.to_owned(), tool.to_owned()));
      }
    }
  }
  None
}

/// Who an MCP call went to, from whichever naming the adapter used: the built-in agent says so in
/// `_meta["acpira/mcp"] { server, tool, title }`; Factory Droid tags MCP calls in
/// `_meta.factory { source: "mcp", server, tool }`; claude-agent-acp names the call `mcp__<server>__<tool>` (title or
/// `name`); codex-acp 1.x titles it `mcp.<server>.<tool>` and 2.x titles it `<server>: <tool>` with
/// `_meta.is_mcp_tool_call: true` and rawInput `{ server, tool, arguments }`; Cursor CLI sends `kind: "other"` with
/// rawInput `{ providerIdentifier, toolName, args }`. OpenCode's
/// `<server>_<tool>` cannot be told from an ordinary tool name and is left alone; `agy acp` names the call
/// `mcp_<server>_<tool>` and titles it `Run <name>`, and only that pair counts. The engine's own `ask_agent` keeps its
/// row as it is: the summoned agent's node stands for it
pub(super) fn mcp_identity(u: &Value, meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<McpCall> {
  let s = |v: Option<&Value>| v.and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
  let call = if let Some(m) = meta.and_then(|m| m.get("acpira/mcp")) {
    McpCall { server: s(m.get("server"))?, tool: s(m.get("tool"))?, title: s(m.get("title")) }
  } else if let Some((server, tool)) = factory_mcp(meta) {
    McpCall { server: server.to_owned(), tool: tool.to_owned(), title: None }
  } else if let Some(c) = [title, str_of(u, "name"), devin_mcp_name(meta)].into_iter().flatten().find_map(|x| CLAUDE_MCP.captures(x.trim())) {
    McpCall { server: c[1].to_owned(), tool: c[2].to_owned(), title: None }
  } else if let Some(c) = str_of(u, "name").filter(|n| title.is_some_and(|t| t.trim().strip_prefix("Run ") == Some(*n))).and_then(|n| AGY_MCP.captures(n)) {
    McpCall { server: c[1].to_owned(), tool: c[2].to_owned(), title: None }
  } else if let Some((server, tool)) = agy_call_mcp(u, title, raw) {
    McpCall { server: server.to_owned(), tool: tool.to_owned(), title: None }
  } else if let Some((server, tool)) = cursor_mcp(u, raw) {
    McpCall { server: server.to_owned(), tool: tool.to_owned(), title: None }
  } else if let Some((server, tool)) = codex_mcp(meta, title, raw) {
    McpCall { server, tool, title: None }
  } else {
    return None;
  };
  (!(call.server == acpira_shared::host_tools::SERVER && call.tool == acpira_shared::host_tools::ASK_AGENT)).then_some(call)
}

/// A server name as the row shows it: the configured name unchanged (`chrome-devtools`, `acpira`), as Claude Code and
/// Codex print it, so it reads the same as skill names and the MCP settings list
pub(super) fn mcp_label(server: &str) -> String {
  server.trim().to_owned()
}

/// A tool title that opens with its server's name ("Acpira plugin guide" on server acpira) drops it, since the verb
/// already names the server. Separators in the name match any separator or space (`chrome-devtools` ~ "Chrome DevTools")
pub(super) fn drop_server_prefix(target: String, label: &str) -> String {
  let sep = |c: char| matches!(c, ' ' | ':' | '-' | '_' | '.');
  let mut rest = target.chars();
  for want in label.chars() {
    match rest.next() {
      Some(got) if got.eq_ignore_ascii_case(&want) || (sep(got) && sep(want)) => {}
      _ => return target,
    }
  }
  let rest = rest.as_str();
  if !rest.starts_with(sep) {
    return target;
  }
  let rest = rest.trim_start_matches(sep);
  if rest.is_empty() { target } else { rest.to_owned() }
}

/// An agent's title is often like "Read file foo.ts"; the verb is ours, so strip the English one
pub(super) fn strip_verb(title: &str) -> String {
  let s = STRIP_VERB.replace(title, "");
  let s = s.strip_prefix('`').unwrap_or(&s);
  let s = s.strip_suffix('`').unwrap_or(s);
  let s = s.trim();
  if s.is_empty() { title.to_owned() } else { s.to_owned() }
}

/// A row named by the tool behind it, whose title is only that tool's bare name: Claude's agent-control tools and
/// Antigravity's own ones. Its target, when any, is the one the row shows; the title never is
pub(super) struct NamedTool {
  pub(super) verb: &'static str,
  pub(super) target: Option<Target>,
  pub(super) meta: Option<String>,
  /// `update_steps` always sends the whole list and answers a bare `OK`, so its input is the resulting list
  pub(super) steps: Option<Vec<PlanEntry>>,
}

pub(super) const FIND_TOOLS_VERB: &str = "verb.findTools";

/// The verb keys `named_tool` gives besides the shared ones (`verb.todo` / `ask` / `wait` / `kill`)
pub(super) const NAMED_TOOL_VERBS: [&str; 17] = [
  "verb.awaitSubagent",
  "verb.stopSubagent",
  "verb.readBoard",
  "verb.sendMessage",
  "verb.subagentStatus",
  "verb.swarmTitle",
  "verb.listTasks",
  "verb.checkTask",
  "verb.stopTask",
  "verb.sendTaskInput",
  "verb.schedule",
  "verb.scheduleCron",
  "verb.loadTools",
  FIND_TOOLS_VERB,
  "verb.monitor",
  "verb.listSessions",
  "verb.notify",
];

pub(super) fn named_tool(u: &Value, meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<NamedTool> {
  tool_discovery(meta, title, raw)
    .or_else(|| claude_tool(u, meta, title, raw))
    .or_else(|| droid_tool(u, title, raw))
    .or_else(|| agy_tool(u, title, raw))
}

fn str_arg<'a>(raw: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
  raw.and_then(|r| r.get(key)).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn plain(text: &str) -> Target {
  Target { text: text.to_owned(), mono: false, from_title: false }
}

/// Tool discovery is separate from calling a tool. Devin titles even the opening packet `Listed MCP tools for …`;
/// Grok titles the search `Use tool <query>`. The adapter's tool identity, not these titles, tells the two apart.
fn tool_discovery(meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<NamedTool> {
  let meta = meta?;
  let (arg, prefix) = if meta.get("cognition.ai/inferenceToolName").and_then(Value::as_str) == Some("mcp_list_tools") {
    ("server_name", "Listed MCP tools for ")
  } else if meta.get("x.ai/tool").and_then(|v| v.get("name")).and_then(Value::as_str) == Some("search_tool") {
    ("query", "Use tool ")
  } else {
    return None;
  };
  let target = str_arg(raw, arg).or_else(|| title?.trim().strip_prefix(prefix).map(str::trim).filter(|s| !s.is_empty() && *s != "search_tool"));
  Some(NamedTool { verb: FIND_TOOLS_VERB, target: target.map(plain), meta: None, steps: None })
}

/// Formats one tool name selected via `ToolSearch` (`select:...` or Droid's `Search tools: ...`).
/// Droid's native Script tools (`tools.WebSearch`) and Acpira's own MCP tools show only the tool name;
/// third-party MCP servers stay readable as `<server>: <tool>`.
fn format_loaded_tool(item: &str) -> String {
  let item = item.trim();
  let mcp = item
    .strip_prefix("tools.mcp.")
    .and_then(|rest| rest.split_once('.'))
    .filter(|(server, tool)| {
      !server.is_empty()
        && !tool.is_empty()
        && !server.chars().any(char::is_whitespace)
        && !tool.chars().any(char::is_whitespace)
    })
    .or_else(|| {
      let c = CLAUDE_MCP.captures(item)?;
      Some((c.get(1)?.as_str(), c.get(2)?.as_str()))
    })
    .or_else(|| {
      let c = CODEX_MCP.captures(item)?;
      Some((c.get(1)?.as_str(), c.get(2)?.as_str()))
    })
    .or_else(|| {
      let c = AGY_MCP.captures(item)?;
      Some((c.get(1)?.as_str(), c.get(2)?.as_str()))
    })
    .or_else(|| {
      let (server, tool) = item.split_once("___")?;
      (!server.is_empty()
        && !tool.is_empty()
        && !server.chars().any(char::is_whitespace)
        && !tool.chars().any(char::is_whitespace))
      .then_some((server, tool))
    });
  match mcp {
    Some((server, tool)) if server.eq_ignore_ascii_case(acpira_shared::host_tools::SERVER) => tool.to_owned(),
    Some((server, tool)) => format!("{server}: {tool}"),
    None => item
      .strip_prefix("tools.")
      .filter(|name| !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
      .unwrap_or(item)
      .to_owned(),
  }
}

fn format_loaded_tools(list: &str) -> Option<Target> {
  let names: Vec<String> = list
    .split(',')
    .map(str::trim)
    .filter(|n| !n.is_empty())
    .map(format_loaded_tool)
    .collect();
  (!names.is_empty()).then(|| plain(&names.join(", ")))
}

fn strip_select_prefix(q: &str) -> Option<&str> {
  let (prefix, rest) = q.split_once(':')?;
  prefix.eq_ignore_ascii_case("select").then_some(rest)
}

/// Target for `ToolSearch` (Claude Code and Factory Droid): `select:A,B` lists the loaded tools with
/// internal MCP namespaces cleaned up; keyword queries stay as entered. Falls back to Droid's
/// `"Search tools: ..."` title when `rawInput` is absent.
fn tool_search_target(raw: Option<&Map<String, Value>>, title: Option<&str>) -> Option<Target> {
  if let Some(q) = str_arg(raw, "query") {
    return match strip_select_prefix(q) {
      Some(names) => format_loaded_tools(names),
      None => Some(plain(q)),
    };
  }
  let rest = title?.trim().strip_prefix("Search tools:")?.trim();
  if rest.is_empty() {
    return None;
  }
  if let Some(names) = strip_select_prefix(rest) {
    return format_loaded_tools(names);
  }
  // Droid formats `select:` titles as comma-separated tool paths without the `select:` prefix,
  // while keyword queries stay plain text.
  let parts: Vec<&str> = rest.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
  if !parts.is_empty() && parts.iter().all(|p| !p.chars().any(char::is_whitespace)) {
    let cleaned: Vec<String> = parts.into_iter().map(format_loaded_tool).collect();
    return Some(plain(&cleaned.join(", ")));
  }
  Some(plain(rest))
}

/// The first of a question tool's `questions: [{ question, … }]`, both CLIs' shape
fn first_question(raw: Option<&Map<String, Value>>) -> Option<Target> {
  let first = raw?.get("questions")?.as_array()?.first()?;
  first.get("question").and_then(Value::as_str).map(str::trim).filter(|q| !q.is_empty()).map(plain)
}

/// A message's first line of prose
fn prose(text: Option<&str>) -> Option<Target> {
  text.and_then(crate::acp::vendors::antigravity_subagents::first_plain_line).map(|text| Target { text, mono: false, from_title: false })
}

/// claude-agent-acp (0.111.0) titles these with the bare tool name and names the tool in `_meta.claudeCode.toolName`
/// on the call and on its result. `AskUserQuestion` is titled with its question or "Asking for your input"
fn claude_tool(u: &Value, meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<NamedTool> {
  let name = meta?.get("claudeCode")?.get("toolName")?.as_str()?;
  let arg = |k: &str| str_arg(raw, k);
  let (verb, target) = match name {
    "AskUserQuestion" => ("verb.ask", first_question(raw)),
    // `select:A,B` loads those tools by name; anything else is a keyword search
    "ToolSearch" => ("verb.loadTools", tool_search_target(raw, title)),
    "Monitor" => ("verb.monitor", arg("description").map(plain).or_else(|| arg("command").map(|c| Target { mono: true, ..plain(c) }))),
    "TaskStop" => ("verb.kill", stopped_command(u).or_else(|| arg("task_id").map(|id| Target { mono: true, ..plain(id) }))),
    "ListAgents" => ("verb.listSessions", None),
    // `to` is often an agent id, `summary` the few words the model gave the message
    "SendMessage" => ("verb.sendMessage", arg("summary").map(plain).or_else(|| prose(arg("message")))),
    "PushNotification" => ("verb.notify", prose(arg("message"))),
    _ => return None,
  };
  Some(NamedTool { verb, target, meta: None, steps: None })
}

/// Factory Droid (`droid` 1.28.0) sends built-in control tool names in top-level `name` (without `_meta.claudeCode`)
/// and titles `ToolSearch` as `"Search tools: ..."`.
fn droid_tool(u: &Value, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<NamedTool> {
  let name = str_of(u, "name").map(str::trim).filter(|n| !n.is_empty());
  if name == Some("ToolSearch") || title.is_some_and(|t| t.trim().starts_with("Search tools:")) {
    return Some(NamedTool { verb: "verb.loadTools", target: tool_search_target(raw, title), meta: None, steps: None });
  }
  if name == Some("TaskStop") {
    let target = stopped_command(u).or_else(|| str_arg(raw, "task_id").map(|id| Target { mono: true, ..plain(id) }));
    return Some(NamedTool { verb: "verb.kill", target, meta: None, steps: None });
  }
  if name == Some("TaskOutput") {
    return task_output(title, raw);
  }
  None
}

/// Droid 1.28.0 `TaskOutput` reads a `Task` it started: the title names that task as `Wait for <type>: <description>`,
/// `Check …` when `block` is false, and the bare `task` when the id names no subagent task. Its result update carries
/// neither title nor input, so the row keeps what the call set
fn task_output(title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<NamedTool> {
  let title = title.map(str::trim).filter(|t| !t.is_empty());
  if title.is_none() && raw.is_none() {
    return None;
  }
  let checked = title.and_then(|t| t.strip_prefix("Check "));
  let check = checked.is_some() || raw.and_then(|r| r.get("block")) == Some(&Value::Bool(false));
  let rest = checked.or_else(|| title.and_then(|t| t.strip_prefix("Wait for ")));
  let target = rest.map(str::trim).filter(|r| !r.is_empty() && *r != "task").map(plain);
  Some(NamedTool { verb: if check { "verb.subagentStatus" } else { "verb.awaitSubagent" }, target, meta: None, steps: None })
}

/// The command a `TaskStop` result names (`{ message, task_id, task_type, command }`, as JSON text or blocks of it)
fn stopped_command(u: &Value) -> Option<Target> {
  let parsed;
  let result = match u.get("rawOutput")? {
    Value::Object(_) => u.get("rawOutput")?,
    Value::String(s) => {
      parsed = serde_json::from_str::<Value>(s).ok()?;
      &parsed
    }
    Value::Array(items) => {
      parsed = serde_json::from_str::<Value>(items.iter().find_map(|i| i.get("text").and_then(Value::as_str))?).ok()?;
      &parsed
    }
    _ => return None,
  };
  let command = result.get("command")?.as_str()?.trim();
  (!command.is_empty()).then(|| Target { mono: true, ..plain(command) })
}

fn uint_arg(raw: Option<&Map<String, Value>>, key: &str) -> Option<u64> {
  raw?.get(key).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
}

/// Antigravity's own tools (`agy` 1.5.16), all `Run <name>` rows of kind `other`: the step list, the swarm board,
/// swarm / subagent bookkeeping and background tasks. `swarm add` and `invoke_subagent` stay with the subagent tree
fn agy_tool(u: &Value, title: Option<&str>, raw: Option<&Map<String, Value>>) -> Option<NamedTool> {
  let name = str_of(u, "name")
    .map(str::trim)
    .filter(|n| !n.is_empty())
    .or_else(|| title.map(str::trim).map(|t| t.strip_prefix("Run ").unwrap_or(t)))?;
  let arg = |k: &str| str_arg(raw, k);
  // `<conversation>/task-<n>`: the conversation half repeats the session id
  let task = || arg("TaskId").map(|id| Target { mono: true, ..plain(id.rsplit('/').next().unwrap_or(id)) });
  let since = |suffix: &str| uint_arg(raw, "since").filter(|n| *n > 0).map(|n| Target { mono: true, ..plain(&format!("#{n}{suffix}")) });
  let (verb, target, meta) = match (name, arg("action").or_else(|| arg("Action"))) {
    ("update_steps", _) => ("verb.todo", None, None),
    // Its questions go over `elicitation/create`; the row is only the call
    ("ask_question", _) => ("verb.ask", first_question(raw), None),
    ("swarm_wait", _) => ("verb.awaitSubagent", since(""), None),
    ("read_board", _) => ("verb.readBoard", since("+"), None),
    ("post_message", _) => ("verb.sendMessage", prose(arg("text")), None),
    ("send_message", _) => ("verb.sendMessage", prose(arg("Message")), None),
    ("swarm", Some("status")) | ("manage_subagents", Some("list")) => ("verb.subagentStatus", None, None),
    ("swarm", Some("title")) => ("verb.swarmTitle", arg("title").map(plain), None),
    ("swarm", Some("kill")) => ("verb.stopSubagent", arg("name").map(plain), None),
    ("manage_subagents", Some("kill")) => ("verb.stopSubagent", None, None),
    // `manage_task` inspects, sends stdin to, stops, or lists background tasks (commands and timers alike).
    // The short `task-<n>` target is replaced with the original command / timer description once disk enrichment runs
    ("manage_task", Some("status")) => ("verb.checkTask", task(), None),
    ("manage_task", Some("kill")) => ("verb.stopTask", task(), None),
    ("manage_task", Some("send_input")) => ("verb.sendTaskInput", task(), None),
    ("manage_task", Some("list")) => ("verb.listTasks", None, None),
    // One-shot timer (`DurationSeconds`) or recurring cron (`CronExpression`); separate from Claude's `verb.wakeup`
    ("schedule", _) => {
      let target = prose(arg("Prompt"));
      if let Some(cron) = arg("CronExpression") {
        ("verb.scheduleCron", target, Some(cron.to_owned()))
      } else {
        let secs = raw
          .and_then(|r| r.get("DurationSeconds"))
          .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())))
          .filter(|n| n.is_finite() && *n > 0.0)
          .map(|n| format!("{}s", n.round() as u64));
        ("verb.schedule", target, secs)
      }
    }
    _ => return None,
  };
  let steps = (name == "update_steps").then(|| raw.and_then(|r| r.get("steps")).and_then(agy_steps)).flatten();
  Some(NamedTool { verb, target, meta, steps })
}

/// `[{ title, status: pending | in_progress | done }]`, as an array or its JSON text
fn agy_steps(value: &Value) -> Option<Vec<PlanEntry>> {
  let parsed;
  let list = match value {
    Value::String(s) => {
      parsed = serde_json::from_str::<Value>(s).ok()?;
      parsed.as_array()?
    }
    other => other.as_array()?,
  };
  list
    .iter()
    .map(|item| {
      let title = item.get("title")?.as_str()?.trim();
      let status = match item.get("status")?.as_str()? {
        "pending" => PlanStatus::Pending,
        "in_progress" => PlanStatus::InProgress,
        "done" | "completed" => PlanStatus::Completed,
        _ => return None,
      };
      (!title.is_empty()).then(|| PlanEntry { title: title.to_owned(), status, priority: None })
    })
    .collect()
}

/// A skill load reads "Load skill <name>" whichever way the agent ran it
pub const SKILL_VERB: &str = "verb.skill";
/// Claude's `ScheduleWakeup` (`vendors::claude_wakeup`): setting a wakeup, or `stop: true` ending them. The keys also mark
/// the row for the session's pending-wakeup tracking
pub const WAKEUP_VERB: &str = "verb.wakeup";
pub const WAKEUP_STOP_VERB: &str = "verb.wakeupStop";
pub const WAKEUP_VERBS: [&str; 2] = [WAKEUP_VERB, WAKEUP_STOP_VERB];

/// A `ScheduleWakeup` row's verb key, by the tool name claude-agent-acp puts in `_meta.claudeCode.toolName`; a row
/// already named one keeps it, since later packets may carry only a status
pub(super) fn wakeup_verb(b: &ToolCallBlock, meta: Option<&Map<String, Value>>, raw: Option<&Map<String, Value>>) -> Option<&'static str> {
  let named = meta.and_then(|m| m.get("claudeCode")).and_then(|c| c.get("toolName")).and_then(Value::as_str)
    == Some(crate::acp::vendors::claude_wakeup::TOOL);
  let before = b.verb_key.as_deref().and_then(|k| WAKEUP_VERBS.iter().copied().find(|v| *v == k));
  if !named && before.is_none() {
    return None;
  }
  match raw.and_then(|r| r.get("stop")).and_then(Value::as_bool) {
    Some(true) => Some(WAKEUP_STOP_VERB),
    Some(false) => Some(WAKEUP_VERB),
    None => before.or(Some(WAKEUP_VERB)),
  }
}

/// "Next wakeup scheduled for 02:22:00 (in 1860s)": the clock time, to the minute, as the CLI printed it
pub(super) fn wakeup_time(text: &str) -> Option<String> {
  let (_, rest) = text.split_once("scheduled for ")?;
  let time: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == ':').collect();
  let mut parts = time.split(':');
  let (h, m) = (parts.next()?, parts.next()?);
  (!h.is_empty() && m.len() == 2).then(|| format!("{h}:{m}"))
}
/// claude-agent-acp's `Skill` ("Load skill" until the input is known, then "Load skill: <name>"), the built-in agent's
/// `skill` ("Skill <name>") and OpenCode's bare `skill`; group 1 or 2 is the name when the title carries it
static SKILL_TITLE: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?i)^(?:load\s+skill(?::\s*(\S.*))?|skill(?:\s+(\S+))?)$"));
/// A skill's instructions file: `.../skills/<name>/SKILL.md`; group 1 is the name
static SKILL_FILE: LazyLock<Regex> = LazyLock::new(|| acpira_shared::re::compile(r"(?:^|[\\/])skills[\\/]([^\\/]+)[\\/]SKILL\.md$"));
/// A command that only prints one SKILL.md (Codex, Kimi and Grok load a skill this way); group 1 is the file
static SKILL_PRINT: LazyLock<Regex> = LazyLock::new(|| {
  acpira_shared::re::compile(
    r#"^(?:cat|head(?:\s+-n\s*\d+|\s+-\d+)?|sed\s+-n\s+['"]?1(?:,\d+)?p['"]?|nl\s+-ba)\s+['"]?([^\s'"]*[\\/]skills[\\/][^\\/\s'"]+[\\/]SKILL\.md)['"]?$"#,
  )
});

pub(super) struct SkillLoad {
  pub(super) name: Option<String>,
  pub(super) path: Option<String>,
}

/// Whether a call loads a skill, and which: claude-agent-acp names its tool in `_meta.claudeCode.toolName` and, for an
/// AIR client, the skill and its file in `_meta.jetbrains.air.skill { name, path }` (0.84 source); the built-in agent and
/// OpenCode by title; any other agent by reading one `skills/<name>/SKILL.md`, as a read or a one-file print command.
/// A row that already has another identity (to-do, MCP, …) is left alone
pub(super) fn skill_load(
  b: &ToolCallBlock, meta: Option<&Map<String, Value>>, title: Option<&str>, raw: Option<&Map<String, Value>>, siblings: [&[AgentBlock]; 2],
) -> Option<SkillLoad> {
  if b.mcp_server.is_some() || b.verb_key.as_deref().is_some_and(|k| k != SKILL_VERB) {
    return None;
  }
  let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
  let air = meta.and_then(|m| m.get("jetbrains")).and_then(|j| j.get("air")).and_then(|a| a.get("skill"));
  let claude = meta.and_then(|m| m.get("claudeCode")).and_then(|c| c.get("toolName")).and_then(Value::as_str) == Some("Skill");
  let titled = title.map(str::trim).and_then(|x| SKILL_TITLE.captures(x));
  let file = |path: &str| SKILL_FILE.captures(path).map(|c| (c[1].to_owned(), path.to_owned()));
  // The file the call read: its one location, or the one file a print command names
  let read = match b.kind {
    ToolKind::Read if b.read_range.as_ref().is_none_or(|r| r.start == 1) => b.locations.as_deref().and_then(|locs| match locs {
      [loc] if loc.line.unwrap_or(0) <= 1 => file(&loc.path),
      _ => None,
    }),
    ToolKind::Execute if b.target_mono == Some(true) => {
      b.target.as_deref().and_then(|c| SKILL_PRINT.captures(c.trim())).and_then(|c| file(&c[1]))
    }
    _ => None,
  };
  if b.verb_key.is_none() && air.is_none() && !claude && titled.is_none() {
    let (name, _) = read.as_ref()?;
    // A file read is only a hint. Once this turn names the skill, leave later reads and their output intact.
    if siblings.into_iter().flatten().any(|row| matches!(row, AgentBlock::ToolCall(tc)
      if tc.verb_key.as_deref() == Some(SKILL_VERB) && tc.target.as_ref() == Some(name) && tc.status != ToolStatus::Failed)) {
      return None;
    }
  }
  let name = text(air.and_then(|a| a.get("name")))
    .or_else(|| text(raw.and_then(|r| r.get("skill"))))
    .or_else(|| text(raw.and_then(|r| r.get("name"))))
    .or_else(|| titled.as_ref().and_then(|c| c.get(1).or_else(|| c.get(2))).map(|m| m.as_str().trim().to_owned()))
    .or_else(|| read.as_ref().map(|(n, _)| n.clone()));
  let path = text(air.and_then(|a| a.get("path"))).or_else(|| read.map(|(_, p)| p));
  Some(SkillLoad { name, path })
}
