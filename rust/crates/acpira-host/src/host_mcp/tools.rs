//! The tools' definitions as `tools/list` hands them out, and the calls this server answers by itself: `show_image`,
//! `show_widget` and `workspace_hooks` check their arguments here and answer a receipt

use std::path::Path;

use serde_json::{Map, Value, json};

use acpira_shared::attachments::image_mime_of;
use acpira_shared::host_tools::{
  COMPUTER_ACT, COMPUTER_APPS, COMPUTER_OBSERVE, COMPUTER_SEE,
  ASK_AGENT as ASK_TOOL, ASK_CALLER as CALLER_TOOL, OPEN_BROWSER as BROWSER_TOOL, PLUGIN_ACTIVATE, PLUGIN_GUIDE, READ_SESSION as READ_SESSION_TOOL,
  SEARCH_SESSIONS as SEARCH_SESSIONS_TOOL, SHOW_IMAGE as TOOL_NAME, SHOW_VIDEO as VIDEO_TOOL, SHOW_WIDGET as WIDGET_TOOL, WORKSPACE_HOOKS as HOOKS_TOOL,
};

use crate::limits::{MAX_OUT_IMAGE_BYTES, MAX_OUT_VIDEO_BYTES, MAX_WIDGET_BYTES};

const SEARCH_SESSIONS_DESCRIPTION: &str = "Find earlier Acpira sessions, the user's conversations with any agent (Claude, \
Codex, Kimi, Devin, the built-in agent …), by words in their title or conversation; without a query, list the most recent ones. \
Searches this project unless scope is \"all\". With `session` (a link or id), it searches inside that one session instead, \
tool output included, and answers turn numbers. Sessions come back as `[title](acpira://session/<id>)` links: pass one to \
read_session, and quote it as it is when you mention the session to the user.";

const READ_SESSION_DESCRIPTION: &str = "Read another Acpira session, whichever agent ran it. Without from / to it answers \
the outline (about 12 KB): what was asked, edited files, plan state, one line per turn and the last reply — unless `session` \
is a link naming specific turns (`?turn=5`, `?turn=5-7`, optionally `&text=…`), in which case it reads only those turns \
directly (pass explicit from / to to read other turns, or omit the query for the outline). Each range read is one page of \
about 16 KB, and a page that stops early names where to go on (a turn longer than a page goes on with offset). detail \
\"full\" adds tool output and diffs. `session` takes a link (acpira://session/<id>, vscode://hotic.acpira/session/<id>, \
with optional ?turn=N), an id, or the agent's own session id.";

const PLUGIN_GUIDE_DESCRIPTION: &str = "How to write an Acpira plugin (the plugin.json format, TypeScript definitions and React \
pieces, tools, hooks, commands, schedules, dependencies, themes, with complete examples) and the state of every plugin \
here, with what its last check found. Read it before writing or fixing a plugin.";

const PLUGIN_ACTIVATE_DESCRIPTION: &str = "Offer the plugin in ~/.acpira/plugins/<id>/ that you wrote or changed, once \
it is finished. It is frozen and checked first; a problem comes back for you to fix, nothing is offered. Otherwise a card \
for it joins your reply and the call returns at once: the user applies it with one click whenever they like, and that \
click is the hand-off. A failed apply reaches you later as a message. Call it again after every change: an edit alone \
takes no effect.";

const CALLER_DESCRIPTION: &str = "Ask the agent that summoned you a question and wait for its answer. Use it only for a \
decision that blocks you and that you cannot reasonably make yourself; one question at a time, short and self-contained, with \
`options` when there are clear choices. The caller answers, and brings the user in when the decision is theirs. When no answer \
comes in time the result says so: go on with the most reasonable assumption and state it in your final reply.";

const BROWSER_DESCRIPTION: &str = "Open an http(s) page in a browser tab inside the user's editor, next to the chat. \
Use it when the user asks to see a page or would clearly want to: a local dev server, a tool's web UI, a preview. \
A URL on this machine's loopback (localhost, 127.0.0.1, 0.0.0.0) must be served here first; when the user's editor runs \
on another machine (SSH, containers), Acpira forwards the port to it and checks from there that the page answers. \
The result says whether the page opened and at which address. Loading a page can change the state of the app behind it \
(one that hands its session to the open page, for example), so open it when it is wanted, not as a check. \
A loopback page opens in Acpira's browser panel, where it gets `window.acpira.context`: `add({ source: { id, name }, \
items: [{ label, text }] })` from a click handler pins text to the user's next message to you, so a page you serve \
can hand back what the user picked there. You cannot read the page or its console yourself; ask the user, or have \
the page post what you need to its own server.";

const DESCRIPTION: &str = "Display local image files (PNG, JPEG, GIF, WebP) to the user, inline in the conversation. \
Use it whenever the user should look at an image you produced or found: a screenshot, a rendered UI, a chart, a generated picture. \
Paths must be absolute. The image is shown to the user only; it is not returned to you. \
Prefer this tool. To place an image at a specific point of a reply instead, embed it there with Markdown image syntax and an absolute path \
(`![caption](/abs/path.png)`), which renders the same way; use one or the other for a given image, never both.";

const WIDGET_DESCRIPTION: &str = "Show an interactive HTML widget to the user, inline in the conversation: a small \
self-contained view (sliders, toggles, tabs, a live calculator, a mini chart) that lets them explore numbers or options without \
more back-and-forth. Write it to an .html file first (absolute path, under 512 KB), then call this tool. Call it again \
after editing the file to show the new version.\n\n\
What the user does in it stays there unless the widget sends it: `window.acpira.sendPrompt(text)` sends text as the \
user's next message to you (queued while you are still working), so a choice, a vote, a form or picked settings come \
back as data you can act on. Call it from a click or key handler (a button such as Submit); a call without one is \
refused. Write the text so it reads on its own in the conversation, e.g. `Picked option B (dark, 14 px)`, with any \
data you need appended, and guard it with `window.acpira?.sendPrompt`, since an older Acpira lacks it.\n\n\
It runs in a sandboxed frame with no network: no CDN, fetch, external images or fonts, so put all CSS and JavaScript inline \
(classic scripts; inline event handlers such as onclick work). Tailwind CSS v4 is built in: use utility classes directly, no \
build step (`<style type=\"text/tailwindcss\">` works too). Follow the conversation's light or dark theme with these colours \
instead of fixed ones: bg-background, bg-card, bg-muted, text-foreground, text-muted-foreground, border-border, bg-primary with \
text-primary-foreground, text-primary, ring-ring, and text-success / text-warning / text-danger; the same values are CSS \
variables (--background, --card, --primary …) for canvas or SVG. The page background is transparent and the font is the \
editor's. The frame already lines up with the conversation column (from about 300 px wide on phones) and grows to fit its content: \
keep it compact (ideally under 600 px tall), leave body without outer padding or margin so cards sit flush with the \
thread (put padding inside cards instead) and make multi-column layouts responsive (e.g. `grid-cols-1 sm:grid-cols-3`). \
On phones, leave 8px inside both edges of a table or data grid, keeping headers and rows aligned. Put wide tables or \
matrices inside `overflow-x-auto` with fixed or `max-content` tracks rather than `minmax(0, 1fr)` around fixed-width \
cells. Support tap/click alongside hover for interactive details. Forms do not submit and alerts, \
dialogs and new windows are blocked.";

/// The groups' part of `ask_agent`'s description: each with its members, and what one call naming it does
fn group_lines(groups: &[acpira_shared::subagents::SubagentGroup]) -> String {
  if groups.is_empty() {
    return String::new();
  }
  let lines: Vec<String> = groups
    .iter()
    .map(|g| {
      let when = if g.when.trim().is_empty() { String::new() } else { format!(": {}", g.when.trim()) };
      let members = g.members.iter().map(|id| match g.member_settings.get(id) {
        Some(setting) => format!("{id} (max {}{})", setting.limit, if setting.role.is_empty() { String::new() } else { format!(", {}", setting.role) }),
        None => id.clone(),
      }).collect::<Vec<_>>();
      format!("- {} (@{}){when} [group: {}]", g.id, g.name, members.join(", "))
    })
    .collect();
  format!(
    "\n\nGroups: one call naming a group creates a shared task board. You coordinate, integrate and verify. Pass the common \
goal in `prompt` and one `assignments` entry per worker (required for multi-member groups). Choose only the members needed. Give each a distinct scope. \
Repeat an id for parallel tasks up to its maximum (default 1). Each gets its own conversation, even on your own model. \
Use `board` with the group and new assignments for another batch on that board. Follow up with one member via its `thread`.\n{}",
    lines.join("\n")
  )
}

/// A worker at the nesting limit can still coordinate through its board without any summon options.
pub(super) fn board_only_def() -> Value {
  json!({
    "name": ASK_TOOL, "title": "Shared task board",
    "description": "Read your group's task board or post an update to it.",
    "inputSchema": { "type": "object", "properties": {
      "board": { "type": "string", "description": "The board id from your assignment." },
      "note": { "type": "string", "description": "An optional update for the team." }
    }, "required": ["board"] }
  })
}

/// `ask_agent`: the personas (and groups) are the enum of `agent`, and their "when" lines are the menu the model picks from. The
/// description is also where the caller learns to brief (goal, constraints, done, leads, what to return), to keep a
/// review independent of its own account, and to weigh a reply against the code before acting on it
pub(super) fn ask_tool_def(personas: &[acpira_shared::subagents::SubagentPersona], groups: &[acpira_shared::subagents::SubagentGroup], root: bool) -> Value {
  use acpira_shared::subagents::{RelayMode, SIDEKICK_ID, SubagentDuty};
  let named = || personas.iter().filter(|p| p.id != SIDEKICK_ID);
  let lines: Vec<String> = personas
    .iter()
    .map(|p| {
      let duty = match p.duty {
        SubagentDuty::General => "",
        SubagentDuty::Peer => "peer · ",
        SubagentDuty::Guided => "guided · ",
        SubagentDuty::Scout => "scout · ",
        SubagentDuty::Executor => "executor · ",
        SubagentDuty::Reviewer => "reviewer · ",
      };
      let model = p.model.as_deref().map(|m| format!(" · {m}")).unwrap_or_default();
      // The effort is its own field: a model id may carry an unrelated level (Devin's `gemini-4-argon-medium` runs at `high`)
      let effort = p.effort.as_deref().map(|e| format!(" · {e} effort")).unwrap_or_default();
      let mode = match p.mode {
        _ if p.id == SIDEKICK_ID => " · your own access",
        RelayMode::Consult => " · read-only",
        RelayMode::Work => "",
        RelayMode::Bypass => " · edits without approval",
        RelayMode::Inherit => " · follows your mode",
      };
      let when = if p.when.trim().is_empty() { String::new() } else { format!(": {}", p.when.trim()) };
      format!("- {} (@{}){when} [{duty}{}{model}{effort}{mode}]", p.id, p.name, p.agent)
    })
    .collect();
  // A cached definition must accept `sidekick` even if the pick first appears in a later turn's note.
  let sidekick = if root { "\n\nIf the session has a configured sidekick, use `agent: \"sidekick\"` to summon it with your own access. The latest sidekick note supersedes the list below." } else { "" };
  let description = format!(
    "Summon another coding agent that runs in its own CLI on this same repository, and answer with its reply. \
Call it when the user names one with @name (those names are these agents, not your own subagents, so call this tool \
directly without listing or searching for agents), when the user asks you to hand work to another agent or has set one up \
for you (a sidekick), or when your current mode makes you lead a team. Otherwise do the work yourself, even when an agent \
below looks suited to it. To ask several agents, make one call per agent in the same message; they run in parallel.\n\n\
It cannot see this conversation unless `user_request` is attached (explicitly, by persona setting, or by host routing on round 1; pass `user_request: false` to omit), and reads files and runs commands itself, so tailor the prompt to the agent's collaboration style:\n\
- `peer` (autonomous frontier agent): state the goal, real hard constraints (with why), verification criteria, file paths, and what its reply should contain. Do not micromanage step-by-step plans, invent function signatures, or freeze unverified constants — leave design and problem-solving variables open for it to verify and solve.\n\
- `guided` (faster/smaller worker): narrow the scope and give explicit steps, target interfaces or output format, and exact verification commands.\n\
- `reviewer` (or any review task): give the original requirement and where the change is (or `changes: true`), not your own account of it, so the reviewer judges the change itself.\n\
- Any other agent: state the goal, constraints, what counts as done, known paths (do not paste code), and what its reply should contain.\n\
A reply is advice: check each point against the code before acting on it, and tell the user which points you rejected and why.\n\n\
A new task answers at once with its thread while the agent works: carry on with other work or end your turn, and Acpira \
sends you its reply in a message when it is done (several sent together come back together), so do not poll and do not do \
the task yourself meanwhile. Tasks that race each other (rival hypotheses of a diagnosis, say) take `early`: each reply \
comes as soon as it is done, naming the ones still running, so you can stop those it makes moot. Set `wait` when you need the reply before going on; a call with a thread and an empty prompt \
waits for that thread; `stop` with a thread stops it. Send new guidance with the same `thread` and a nonempty `prompt` \
to steer a running agent if its CLI supports it. After the round ends, this starts a follow-up. If a round fails, check \
what it already did. To finish any remaining work, try its `thread` with a new `prompt` if the conversation is still \
available. A guided worker, scout, or executor continues its idle conversation in this session even without `thread` (set `new_thread` \
to start over); a reviewer starts fresh on every call without `thread`, which keeps it independent.\n\n\
Set `changes` to hand the agent your uncommitted changes as a pack (their diff and the small changed files in full), so it \
starts from them instead of reading its way there; a later round of the same thread is told only what moved since. Set \
`user_request` to attach the user's latest raw message from this session alongside your handoff on round 1, so the agent \
sees the user's own wording while still following your scoped subtask. Agents whose user switched either on get it without asking.{sidekick}\n\nAgents:\n{}{}",
    lines.join("\n"),
    group_lines(groups)
  );
  let ids: Vec<&str> = named().map(|p| p.id.as_str()).chain(groups.iter().map(|g| g.id.as_str())).chain(root.then_some(SIDEKICK_ID)).collect();
  json!({
    "name": ASK_TOOL,
    "title": "Ask another agent",
    "description": description,
    "inputSchema": {
      "type": "object",
      "properties": {
        "board": { "type": "string", "description": "Read a shared task board by id. Omit agent and prompt when reading or posting." },
        "note": { "type": "string", "description": "With board, post a brief update visible to the other workers and the caller." },
        "assignments": { "type": "array", "description": "Group only. One item per worker, up to six in total.",
          "items": { "type": "object", "properties": { "member": { "type": "string" }, "task": { "type": "string" } }, "required": ["member", "task"] } },
        "agent": { "type": "string", "enum": ids, "description": "Which agent (or group) to summon. Not needed with `thread`." },
        "prompt": { "type": "string", "description": "The task, guidance for a running thread, or a reply to its single open question. Leave empty to wait." },
        "title": { "type": "string", "description": "A few words naming the task, shown to the user." },
        "mode": { "type": "string", "enum": ["consult", "work", "bypass"], "description": "Only for an agent marked \"follows your mode\": consult = read-only opinion; work = may edit files; bypass = edits without approval. Without it that agent takes your own current access. Every other agent always runs in the access its user set, whatever you pass." },
        "thread": { "type": "string", "description": "Continue the conversation an earlier answer named." },
        "new_thread": { "type": "boolean", "description": "Start a new conversation with a guided worker, scout, or executor instead of continuing its idle one." },
        "early": { "type": "boolean", "description": "A task sent off: deliver its reply as soon as it is done instead of with the rest sent in the same message. For tasks that race each other." },
        "wait": { "type": "boolean", "description": "Wait in this call for the reply (up to your tool timeout) instead of getting it in a message later." },
        "answers": { "type": "array", "items": { "type": "string" }, "description": "With `thread`, when that agent asks you something: one answer per question, in order (an option's label or your own words). Leave it out otherwise." },
        "changes": { "type": "boolean", "description": "Hand over your uncommitted changes (diff plus small changed files in full) with a new task." },
        "user_request": { "type": "boolean", "description": "Attach the user's latest raw message from this session as background intent with a new task (round 1 only), while your prompt defines this agent's scope." },
        "stop": { "type": "boolean", "description": "With `thread`: stop that agent's running work, e.g. a task that turned out too big or no longer needed. Its conversation stays open for a later prompt." },
      },
      "required": [],
    },
    // readOnlyHint doubles as the concurrency flag in Claude Code (2.1.224:
    // `isConcurrencySafe() { return annotations?.readOnlyHint ?? false }`), so
    // `false` made it run several ask_agent calls of one message one after
    // another. The call itself only relays a prompt: a work-mode child's own
    // edits still go through its CLI's permission cards, routed to Acpira.
    "annotations": { "readOnlyHint": true, "openWorldHint": false },
    // Claude Code defers MCP tools behind ToolSearch, which cost a summon a search step (and the model, seeing only
    // the name, took `@name` for one of its own agents and listed those first). `anthropic/alwaysLoad` keeps this
    // tool and its persona list in the prompt (read per tool since 2.1.224 / agent SDK 0.3.284); `searchHint` is
    // what a client that still defers it matches
    "_meta": {
      "anthropic/alwaysLoad": true,
      "anthropic/searchHint": "summon ask subagent persona @name second opinion review delegate another agent CLI",
    },
  })
}

/// `ask_caller`, offered only to a summoned child's server
pub(super) fn plugin_guide_def() -> Value {
  json!({
    "name": PLUGIN_GUIDE,
    "title": "Acpira plugin guide",
    "description": PLUGIN_GUIDE_DESCRIPTION,
    "inputSchema": { "type": "object", "properties": {} },
    "annotations": { "readOnlyHint": true },
  })
}

pub(super) fn plugin_activate_def() -> Value {
  json!({
    "name": PLUGIN_ACTIVATE,
    "title": "Enable an Acpira plugin",
    "description": PLUGIN_ACTIVATE_DESCRIPTION,
    "inputSchema": {
      "type": "object",
      "properties": { "id": { "type": "string", "description": "The plugin's folder name under ~/.acpira/plugins" } },
      "required": ["id"],
    },
  })
}

pub(super) fn caller_tool_def() -> Value {
  json!({
    "name": CALLER_TOOL,
    "title": "Ask the caller",
    "description": CALLER_DESCRIPTION,
    "inputSchema": {
      "type": "object",
      "properties": {
        "question": { "type": "string", "description": "The question, self-contained: the caller has not seen your work." },
        "options": { "type": "array", "items": { "type": "string" }, "description": "Suggested answers, when there are clear choices; the caller may still answer in its own words." },
      },
      "required": ["question"],
    },
    "annotations": { "readOnlyHint": true, "openWorldHint": false },
    "_meta": { "anthropic/searchHint": "ask caller parent question decision clarify summoned" },
  })
}

pub(super) fn tool_def() -> Value {
  json!({
    "name": TOOL_NAME,
    "title": "Show image",
    "description": DESCRIPTION,
    "inputSchema": {
      "type": "object",
      "properties": {
        "path": { "type": "string", "description": "Absolute path of the image file to show." },
        "paths": { "type": "array", "items": { "type": "string" }, "description": "Several absolute image paths, shown in order." },
        "caption": { "type": "string", "description": "Optional short caption naming what the image shows." },
      },
    },
    "annotations": { "readOnlyHint": true, "openWorldHint": false },
  })
}

pub(super) fn video_tool_def() -> Value {
  json!({
    "name": VIDEO_TOOL,
    "title": "Show video",
    "description": "Display a local MP4 or WebM recording inline in the conversation. Pass its absolute path (under 64 MiB); prefer H.264 MP4 for compatibility. The player starts paused, with playback, seeking and fullscreen controls. It pauses when out of view. The video is saved with the session and shown to the user only, not returned to you. Use this instead of converting recordings to GIF; do not also embed or link the same video.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "path": { "type": "string", "description": "Absolute path of the MP4 or WebM file." },
        "caption": { "type": "string", "description": "Optional short caption naming what the recording shows." },
      },
      "required": ["path"],
    },
    "annotations": { "readOnlyHint": true, "openWorldHint": false },
  })
}

pub(super) fn widget_tool_def() -> Value {
  json!({
    "name": WIDGET_TOOL,
    "title": "Show widget",
    "description": WIDGET_DESCRIPTION,
    "inputSchema": {
      "type": "object",
      "properties": {
        "path": { "type": "string", "description": "Absolute path of the .html file to show." },
        "title": { "type": "string", "description": "Optional short title naming what the widget shows." },
      },
      "required": ["path"],
    },
    "annotations": { "readOnlyHint": true, "openWorldHint": false },
    "_meta": { "anthropic/searchHint": "show interactive html widget ui component slider chart calculator inline generative ui" },
  })
}

const COMPUTER_APPS_DESCRIPTION: &str = "List the apps running on the user's computer with their window titles. Start \
here to find the name the other computer tools take as `app`.";

const COMPUTER_OBSERVE_DESCRIPTION: &str = "Read one window of an app on the user's computer as an indented outline, \
one element per line: `b3 button \"Save\"`, `t1 textfield \"Name\" = \"Ada\"`. The leading word is the element's ref, which \
stays the same across calls. The first call for a window answers the whole outline, later ones only what changed since \
(`+` added, `~` changed, `-` removed); `full` asks for the outline again. A large window is cut short: `(+N not read)` \
can be read on its own with `focus` (reads that subtree without moving keyboard focus), and `(+N off screen)` marks \
rows outside the scroll viewport. Lines starting with `!` flag modal sheets/dialogs or truncation. The window may be \
in the background or covered, and the user's pointer, keyboard focus and front app stay untouched.";

/// `KEYS` stands for the key step's example, which names the system's own modifier keys (`computer_keys`)
const COMPUTER_ACT_DESCRIPTION: &str = "Operate an app's window in the background. Batch steps whose targets are \
already known, stopping where a step opens a dialog, sheet or path prompt so the next call can observe its refs first. \
The reply shows what changed; for a virtual machine, canvas or visual check, set `screenshot:true` to see the result in \
this call. A blue frame shows the window. Steps: \
{do:\"click\", on:\"b3\"} (also \"double_click\" and \"right_click\"); \
{do:\"type\", on:\"t1\", text:\"…\"} inserts at the caret (without `on` it types into whatever has focus); \
{do:\"set\", on:\"t1\", value:\"…\"} replaces the whole value; \
{do:\"key\", KEYS; \
{do:\"scroll\", on:\"e5\", down:5} in lines (also up, left, right); \
{do:\"menu\", path:\"File > Save As…\"}, with the titles in the language the app shows them in; \
{do:\"wait\", ms:500}. \
Prefer refs from computer_observe (they work without Screen Recording); use `at:[x, y]` with computer_see only for \
canvases or unlabelled controls. The steps stop at the first one that fails.";

/// The key step's example for the system the engine runs on: the Windows driver has no cmd key to press
fn computer_keys() -> &'static str {
  if cfg!(windows) {
    "keys:\"ctrl+s\"} (enter, tab, escape, space, delete, arrows, f1-f12, with ctrl / shift / alt)"
  } else {
    "keys:\"cmd+s\"} (enter, tab, escape, space, delete, arrows, f1-f12, with cmd / shift / alt / ctrl)"
  }
}

const COMPUTER_SEE_DESCRIPTION: &str = "Take a picture of one app window on the user's computer, also when other \
windows cover it. Use it for what the outline cannot tell: canvases, images, charts, custom-drawn views, visual \
checks. For everything else computer_observe is faster and far cheaper.";

/// A phone shows one app at a time and has no pointer to leave alone: what the tools say there
const ON_PHONE: bool = cfg!(any(target_os = "android", target_os = "ios"));

const PHONE_APPS_DESCRIPTION: &str = "List the apps of this phone: the ones on screen with their window titles, then \
every installed app that can be opened. Start here to find the name the other computer tools take as `app`.";

const PHONE_OBSERVE_DESCRIPTION: &str = "Read the screen of an app on this phone as an indented outline, one element \
per line: `b3 button \"Save\"`, `t1 textfield \"Name\" = \"Ada\"`. The leading word is the element's ref, which stays the \
same across calls. An app that is not on screen is opened first, in front of what the user was looking at. The first \
call for a screen answers the whole outline, later ones only what changed since (`+` added, `~` changed, `-` \
removed); `full` asks for the outline again. A long screen is cut short: a line ending in `(+N not read)` can be read \
on its own with `focus`, and `(+N off screen)` means scrolling shows more.";

const PHONE_ACT_DESCRIPTION: &str = "Operate an app on this phone's screen. Batch the steps that are already known, \
stopping where the next choice depends on the result. The reply shows what changed; for a game, canvas or visual \
check, set `screenshot:true` to see the result in this call. The app is brought to the screen first. Steps: \
{do:\"click\", on:\"b3\"} is a tap (also \"double_click\"; \"right_click\" is a long press); \
{do:\"type\", on:\"t1\", text:\"…\"} inserts at the caret (without `on` it types into whatever has focus); \
{do:\"set\", on:\"t1\", value:\"…\"} replaces the whole value, and sets a switch (\"on\" / \"off\") or a slider; \
{do:\"key\", keys:\"back\"} (back, home, recents, notifications, enter, delete; in a text field also ctrl+a, ctrl+c, \
ctrl+x, ctrl+v); \
{do:\"scroll\", on:\"e5\", down:5} is a swipe that moves the content by rows (also up, left, right); \
{do:\"wait\", ms:500}. \
Use refs from the outline, or `at:[x, y]` from the last picture of this window. Use computer_see for a picture before acting. The steps stop at the first one that fails. A reply line \
starting with `!` says what got in the way, such as another app's dialog in front.";

const PHONE_SEE_DESCRIPTION: &str = "Take a picture of an app's screen on this phone; the app is brought to the screen \
first. Use it for what the outline cannot tell: canvases, images, charts, custom-drawn views, games, visual checks. \
For everything else computer_observe is faster and far cheaper.";
/// The computer-use tools (`computer.rs`). The ones that only read say so, which lets a client run them without a card
pub(super) fn computer_tool_defs() -> Vec<Value> {
  let app = json!({ "type": "string", "description": "The app, as computer_apps names it, or the id that list gives after the name." });
  let window = json!({ "type": "string", "description": "A window title, or part of one. Default: the app's front window." });
  let hint = |words: &str| json!({ "anthropic/searchHint": words });
  vec![
    json!({
      "name": COMPUTER_APPS,
      "title": "List apps",
      "description": if ON_PHONE { PHONE_APPS_DESCRIPTION } else { COMPUTER_APPS_DESCRIPTION },
      "inputSchema": { "type": "object", "properties": {} },
      "annotations": { "readOnlyHint": true, "openWorldHint": false },
      "_meta": hint("computer use desktop mac windows apps running list control gui"),
    }),
    json!({
      "name": COMPUTER_OBSERVE,
      "title": "Read a window",
      "description": if ON_PHONE { PHONE_OBSERVE_DESCRIPTION } else { COMPUTER_OBSERVE_DESCRIPTION },
      "inputSchema": {
        "type": "object",
        "properties": {
          "app": app,
          "window": window,
          "focus": { "type": "string", "description": "A ref from an earlier outline (such as a modal sheet or container): read only what is under that element, without changing keyboard focus." },
          "rows": { "type": "integer", "minimum": 20, "maximum": 1500, "description": "Maximum outline rows to return (default 400)." },
          "full": { "type": "boolean", "description": "Answer the whole outline even when this window was read before." },
        },
        "required": ["app"],
      },
      "annotations": { "readOnlyHint": true, "openWorldHint": false },
      "_meta": hint("computer use desktop mac windows app window read observe accessibility ui elements gui test"),
    }),
    json!({
      "name": COMPUTER_ACT,
      "title": "Act in a window",
      "description": if ON_PHONE { PHONE_ACT_DESCRIPTION.to_owned() } else { COMPUTER_ACT_DESCRIPTION.replace("KEYS", computer_keys()) },
      "inputSchema": {
        "type": "object",
        "properties": {
          "app": app,
          "window": window,
          "screenshot": { "type": "boolean", "description": "Include one picture after the steps finish or stop at a failed step. Default: text changes only." },
          "steps": {
            "type": "array",
            "minItems": 1,
            "items": {
              "type": "object",
              "properties": {
                "do": { "type": "string", "enum": ["click", "double_click", "right_click", "type", "set", "key", "scroll", "menu", "wait"] },
                "on": { "type": "string", "description": "The element's ref." },
                "at": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": "A point in the latest picture of this window, instead of `on`." },
                "text": { "type": "string" },
                "value": { "type": "string" },
                "keys": { "type": "string" },
                "repeat": { "type": "integer", "minimum": 1 },
                "down": { "type": "integer" },
                "up": { "type": "integer" },
                "left": { "type": "integer" },
                "right": { "type": "integer" },
                "path": { "type": "string" },
                "ms": { "type": "integer", "minimum": 0 },
              },
              "required": ["do"],
            },
          },
        },
        "required": ["app", "steps"],
      },
      "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true },
      "_meta": hint("computer use desktop mac windows app click type press key scroll menu control operate gui test"),
    }),
    json!({
      "name": COMPUTER_SEE,
      "title": "Picture a window",
      "description": if ON_PHONE { PHONE_SEE_DESCRIPTION } else { COMPUTER_SEE_DESCRIPTION },
      "inputSchema": { "type": "object", "properties": {
        "app": app, "window": window,
        "full": { "type": "boolean", "description": "Take the sharp picture after a reply said its picture was reduced." }
      }, "required": ["app"] },
      "annotations": { "readOnlyHint": true, "openWorldHint": false },
      "_meta": hint("computer use desktop mac windows app window screenshot picture see look visual"),
    }),
  ]
}

/// The session tools, offered with the relay env. Read-only (Claude Code runs them concurrently); not `alwaysLoad`, so a
/// Claude session that never needs them does not carry their definitions: the server instructions name them instead
pub(super) fn session_tool_defs() -> Vec<Value> {
  let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });
  vec![
    json!({
      "name": SEARCH_SESSIONS_TOOL,
      "title": "Search sessions",
      "description": SEARCH_SESSIONS_DESCRIPTION,
      "inputSchema": {
        "type": "object",
        "properties": {
          "query": { "type": "string", "description": "Words that must all occur in the title or the conversation. Empty lists the most recent sessions." },
          "scope": { "type": "string", "enum": ["project", "all"], "description": "project (default): this folder's sessions; all: every project." },
          "agent": { "type": "string", "description": "Only sessions of this agent (id or name, e.g. codex, Claude)." },
          "session": { "type": "string", "description": "Search inside this one session (link or id) instead; needs a query." },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "At most this many results (default 8)." },
        },
      },
      "annotations": read_only,
      "_meta": { "anthropic/searchHint": "search find earlier previous past acpira session conversation chat history link" },
    }),
    json!({
      "name": READ_SESSION_TOOL,
      "title": "Read session",
      "description": READ_SESSION_DESCRIPTION,
      "inputSchema": {
        "type": "object",
        "properties": {
          "session": { "type": "string", "description": "The session's link (acpira://session/<id>, optionally with ?turn=N or ?turn=N-M), id, or the agent's own session id." },
          "from": { "type": "integer", "minimum": 1, "description": "First turn to read (1-based). Omit from and to for the outline." },
          "to": { "type": "integer", "minimum": 1, "description": "Last turn to read (inclusive); defaults to the last turn." },
          "offset": { "type": "integer", "minimum": 0, "description": "Where to go on inside the from turn, as named by a page that cut it." },
          "detail": { "type": "string", "enum": ["brief", "full"], "description": "full adds tool output and diffs to the turns." },
        },
        "required": ["session"],
      },
      "annotations": read_only,
      "_meta": { "anthropic/searchHint": "read open acpira session link transcript outline turns another conversation" },
    }),
  ]
}

pub(super) fn browser_tool_def() -> Value {
  json!({
    "name": BROWSER_TOOL,
    "title": "Open in browser",
    "description": BROWSER_DESCRIPTION,
    "inputSchema": {
      "type": "object",
      "properties": {
        "url": { "type": "string", "description": "The page's absolute http:// or https:// URL, as it is reached from this machine (e.g. http://localhost:3000/)." },
      },
      "required": ["url"],
    },
    "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true },
    "_meta": { "anthropic/searchHint": "open web page browser url localhost preview dev server port forward show site" },
  })
}

pub(super) fn hooks_tool_def() -> Value {
  json!({
    "name": HOOKS_TOOL,
    "title": "Workspace hooks",
    "description": "Explain the format of `.agents/hooks.json`, the gates and reviews Acpira runs for every agent in a project (context files sent with the first prompt, a check before each edit, a check when a turn ends that can send findings back), and report whether the project's current file is valid. Call it before writing or changing that file or the scripts it runs, and again afterwards to check the result.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "cwd": { "type": "string", "description": "Absolute path of the project (or any directory inside it)." },
      },
      "required": ["cwd"],
    },
    "annotations": { "readOnlyHint": true, "openWorldHint": false },
  })
}

/// The format guide plus the state of the project's own file
pub(super) fn call_workspace_hooks(args: &Map<String, Value>) -> Value {
  workspace_hooks_with(args, &|cwd| crate::hooks::describe(cwd))
}

/// `describe`: the check of the project at a path (on the session's SSH host, through the hub, for a folder there)
pub(super) fn workspace_hooks_with(args: &Map<String, Value>, describe: &dyn Fn(&str) -> String) -> Value {
  let cwd = args.get("cwd").and_then(Value::as_str).map(str::trim).unwrap_or("");
  let status = if cwd.is_empty() {
    "Pass `cwd` (the project's absolute path) to have its current file checked.".to_owned()
  } else {
    describe(cwd)
  };
  json!({ "content": [{ "type": "text", "text": format!("{}

## This project

{status}", crate::hooks::GUIDE) }], "isError": false })
}

/// Validate the named files; the host shows them once the call completes. Failures go back to the model as a tool error
pub(super) fn call_show_image(args: &Map<String, Value>) -> Value {
  show_image_with(args, &check_image)
}

/// `check`: one file's problem, if any (a session on an SSH host had the hub check them there first)
pub(super) fn show_image_with(args: &Map<String, Value>, check: &dyn Fn(&str) -> Result<(), String>) -> Value {
  let one = args.get("path").and_then(Value::as_str).into_iter();
  let many = args.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
  let paths: Vec<&str> = one.chain(many).map(str::trim).filter(|p| !p.is_empty()).collect();
  if paths.is_empty() {
    return tool_error("Pass `path` (or `paths`) with the absolute path of an image file.".into());
  }
  let problems: Vec<String> = paths.iter().filter_map(|p| check(p).err()).collect();
  if !problems.is_empty() {
    return tool_error(problems.join("\n"));
  }
  let names: Vec<&str> = paths.iter().map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p)).collect();
  json!({
    "content": [{ "type": "text", "text": format!("Shown to the user: {}. It is displayed in the conversation; no need to link or describe it again.", names.join(", ")) }],
    "isError": false,
  })
}

/// Video MIME is deliberately limited to containers the webview can play without a bundled decoder.
pub use acpira_shared::host_tools::{video_mime_of, widget_mime_of};

pub(super) fn call_show_video(args: &Map<String, Value>) -> Value {
  show_video_with(args, &|path| {
    if !Path::new(path).is_absolute() {
      return Err(format!("{path}: not an absolute path"));
    }
    if video_mime_of(path).is_none() {
      return Err(format!("{path}: not an MP4 or WebM file"));
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("{path}: {e}"))?;
    if !meta.is_file() {
      return Err(format!("{path}: not a file"));
    }
    if meta.len() > MAX_OUT_VIDEO_BYTES {
      return Err(format!("{path}: larger than 64 MiB"));
    }
    Ok(())
  })
}

pub(super) fn show_video_with(args: &Map<String, Value>, check: &dyn Fn(&str) -> Result<(), String>) -> Value {
  let Some(path) = args.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) else {
    return tool_error("Pass `path` with the absolute path of an MP4 or WebM file.".into());
  };
  if let Err(e) = check(path) {
    return tool_error(e);
  }
  json!({ "content": [{ "type": "text", "text": "Shown to the user as a paused video player in the conversation; no need to link or display it again." }], "isError": false })
}

fn check_image(path: &str) -> Result<(), String> {
  let p = Path::new(path);
  if !p.is_absolute() {
    return Err(format!("{path}: not an absolute path"));
  }
  if image_mime_of(path).is_none() {
    return Err(format!("{path}: not a PNG, JPEG, GIF or WebP file"));
  }
  let meta = std::fs::metadata(p).map_err(|e| format!("{path}: {e}"))?;
  if !meta.is_file() {
    return Err(format!("{path}: not a file"));
  }
  if meta.len() > MAX_OUT_IMAGE_BYTES {
    return Err(format!("{path}: larger than {} MB", MAX_OUT_IMAGE_BYTES / (1024 * 1024)));
  }
  Ok(())
}

/// `.html` / `.htm`: the files `show_widget` takes, stored as `text/html` blobs beside the session's images
/// Validate the widget file; the host reads it into the session once the call completes
pub(super) fn call_show_widget(args: &Map<String, Value>) -> Value {
  show_widget_with(args, &check_widget)
}

pub(super) fn show_widget_with(args: &Map<String, Value>, check: &dyn Fn(&str) -> Result<(), String>) -> Value {
  let path = args.get("path").and_then(Value::as_str).map(str::trim).unwrap_or("");
  if path.is_empty() {
    return tool_error("Pass `path` with the absolute path of an .html file.".into());
  }
  if let Err(problem) = check(path) {
    return tool_error(problem);
  }
  let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
  json!({
    "content": [{ "type": "text", "text": format!("Shown to the user: {name}, as an interactive widget in the conversation. You do not see it; what the user picks in it reaches you only through acpira.sendPrompt. No need to describe it again.") }],
    "isError": false,
  })
}

fn check_widget(path: &str) -> Result<(), String> {
  let p = Path::new(path);
  if !p.is_absolute() {
    return Err(format!("{path}: not an absolute path"));
  }
  if widget_mime_of(path).is_none() {
    return Err(format!("{path}: not an .html file"));
  }
  let meta = std::fs::metadata(p).map_err(|e| format!("{path}: {e}"))?;
  if !meta.is_file() {
    return Err(format!("{path}: not a file"));
  }
  if meta.len() > MAX_WIDGET_BYTES {
    return Err(format!("{path}: larger than {} KB; inline less data or split it into several widgets", MAX_WIDGET_BYTES / 1024));
  }
  Ok(())
}

pub(super) fn tool_error(text: String) -> Value {
  json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}
