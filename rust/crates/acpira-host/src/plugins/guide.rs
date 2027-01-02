//! What `plugin_guide` answers a model: the contract of docs/dev/plugins.md in short, how to start from `plugin new` (TypeScript
//! first) and the SDK, complete examples and
//! the state of every plugin with what its last check found, so a model can write a plugin, enable it and fix it

use crate::plugins::host::PluginHost;
use crate::plugins::manifest::{NAME_MAX, THEME_TOKENS, TOOL_TIMEOUT_SECS};
use crate::plugins::run::OUTPUT_MAX_BYTES;
use crate::plugins::store::{DEP_MAX_BYTES, DEP_MAX_FILES, MAX_BYTES, MAX_FILES};

const CONTRACT: &str = r##"# Acpira plugins

A plugin is a folder `{root}/<id>/` holding a `plugin.json` and its files. It extends Acpira for every agent without a build or a restart. Writing the folder changes nothing: call `plugin_activate` with the id, a card for it joins your reply, and the version you wrote is frozen and applied when the user clicks it (a later edit needs another `plugin_activate`). The call returns as soon as the card is shown, and the card stays in the conversation: the user applies it when they like, and may undo it. Offer a finished plugin: the click is the hand-off, so test its code yourself first (run its scripts or modules with the plugin's own runtime). The static check runs before the card and its findings come back for you to fix; the dynamic check runs when the card is applied, and its failure reaches you as a message with the output. Once applied, the plugin's tools are on Acpira's MCP server (a client that lists tools again sees them). Plugins run with the user's rights, without a sandbox.

## Starting point

`{exe} plugin new <id> --kind runtime,tool,ui,schedule --home {home}` writes `{root}/<id>/` with a working example of each kind asked for (`runtime`, `tool`, `command`, `skill`, `provider`, `theme`, `style`, `agent`, `ui`, `schedule`), which passes the check as written; edit it from there. The default language is TypeScript (`--lang ts`); `--lang node` or `--lang python` write a plain process with the SDK file copied in instead. A `theme` alone is a skin with a live backdrop: `--scene` picks it ({scenes}).

### TypeScript and React (the default)

Acpira compiles `.ts` / `.tsx` itself when the version is frozen (types are stripped, not checked; a syntax error is a check error with its file and line), so there is no build step, bundler or `npm install` for the plugin's own code. `runtime.main` names the module; it runs on Node 18+ (`requires: ["node"]`) and default-exports one definition:

```ts
import { definePlugin } from '@acpira/plugin';
export default definePlugin({
  activate(ctx) { const t = setInterval(() => ctx.log('tick'), 60_000); return () => clearInterval(t); },  // the return runs on stop
  migrate: async (from, to, ctx) => {},              // the stored version differs from this one
  hooks: { prompt: ({ text }) => (text.includes('deploy') ? { context: 'Deploys go through `make ship`.' } : null) },
  events: { 'turn.ended': (e, ctx) => ctx.storage.set('last', e.data.session) },
  methods: { ping: async (params, ctx) => ({ pong: true }) },     // interface pieces and dependants call these
  tools: { hello: ({ name }: { name: string }) => `Hello, ${name}!` },  // tools of plugin.json without `command`
  schedules: { daily: async ctx => ctx.ui.toast('Morning') },    // `ctx.due` is the occurrence
  commands: { review: (args, ctx) => `Review ${args || 'the last change'}` },  // commands without `prompt`
});
// ctx: plugin { id, version, dir, data }, signal, log, storage.get/set/delete/list, session.list/get/act/send/start,
// ui.toast/ask/post/composer/open, rows.set, view.set/delete, model.generate, providers.set, accounts.set, relays.set/status, plugins.require(id) / plugins.get(id), request
```

Every key used (hook, event, method, tool, schedule, command) must also be listed in `plugin.json`: the engine calls only what the user confirmed. An interface piece is `ui[].entry` naming a `.tsx` whose default export is a React component; React and `@acpira/plugin-ui` are provided in the frame (never bundled, not counted against the size):

```tsx
import { useState } from 'react';
import { Button, Card, Dot, Row, Stack, Text, Title, rpc, useMessage, useSession, useSessionState } from '@acpira/plugin-ui';
export default function Panel() {
  const { working } = useSessionState();              // also: useSession() (counts per exchange), useMessage() (ctx.ui.post)
  const [n, setN] = useState(0);
  return <Stack row><Dot tone={working ? 'brand' : 'ok'} /><Button onClick={async () => setN((await rpc.ping<{ n: number }>()).n)}>{n}</Button></Stack>;
}
```

The scaffold's `acpira.d.ts` types both modules for the editor (`npm i -D @types/react` adds React's). A piece imports its own relative files, JSON, CSS and small assets; it has no network.

To open a tool panel from a status badge or composer chip, declare a `panel.tab` piece and pass its `id` to `openPanelTab('board')` from `@acpira/plugin-ui` (plain HTML: `acpira.openPanelTab('board')`). It opens or selects this plugin's tab in the current desktop project chat, resolving to `true` on success or `false` if the tab or panel is unavailable. A `session.panel` is a separate rail.

A `panel.tab` can add `"previewExtensions": ["xyz"]` (1–16 lowercase letters or digits per extension, no dots). Opening a matching working-tree file in Files or Source Control uses the first matching piece in a separate frame. Built-in media, Markdown, SVG and historical diffs keep their viewers. Use `await previewFile()` from `@acpira/plugin-ui` (plain HTML: `acpira.options.preview ? await acpira.call('@acpira/previewFile') : null`). It returns a read-only File with its basename and bytes, or null in a standalone tab. Never run scripts from a file.

For workspace-specific UI, pass the session id from `useSession()?.session` to a method of your plugin. Its runtime can read the folder as `(await ctx.session.get(id, 0))?.cwd` without requesting any turns.

### Packages, other plugins, schedules, removal

- npm packages: a `package.json` with `dependencies` only, its lockfile, and `node_modules` installed in the folder (`npm install --ignore-scripts`; pnpm needs `node-linker=hoisted`, since links are refused). Acpira never installs anything; `node_modules` is frozen with the plugin (at most {dep_files} files and {dep_mb} MB, shared between versions). Native `.node` files are allowed and flagged on the card.
- Other plugins: `"dependencies": { "<id>": "^1.2" }` (npm ranges; a bare version is exact) must be enabled at a matching version before this one is, without a ring; `"optionalDependencies"` may be absent. Their methods: `ctx.plugins.require('<id>').rate({ from: 'EUR' })`; calling a plugin not declared is refused. Shared code: the dependency names a module in `"exports": "lib.ts"`, and `{exe} plugin vendor <id> --home {home}` copies its enabled version to `node_modules/@acpira-plugin/<dep>/`, imported as `@acpira-plugin/<dep>` and frozen with this plugin.
- `contributes.schedules`: `[{ "id", "cron" (5 fields, local time), "description", "catchUp": "once" | "skip", "timeout" (s, default 600, at most 3600) }]`, answered by the runtime's `schedules`. A schedule runs only while an Acpira engine runs (the window open, or remote access on); one missed meanwhile runs once when the engine is back (within 7 days) unless `catchUp` is `skip`. Every engine on the machine agrees on one run; five failures in a row stop it until the plugin changes. What it does (`session.send` included) happens while nobody watches, and the card says so. Schedules made while it runs (the user's own automations): `"dynamicSchedules": true` in `runtime`, then `ctx.schedules.set([{ "id", "cron", "description", "catchUp", "timeout" }])` (request `schedules/set`, at most 64) replaces the process's own list and answers `[{ id, next }]`, `next` the next run in milliseconds; the key `*` of the runtime's `schedules` answers them, `ctx.id` telling which. The list is not kept across a restart: set it again in `activate` from `storage`. A run missed meanwhile still catches up, and a schedule taken off the list forgets its past.
- Removal (Settings, Plugins, or `{exe} plugin remove <id>`) moves the folder to `{root}/.removed/` and keeps the data; Settings, Storage cleans both.

### Without TypeScript

A Node or Python process speaks the wire below through the copied SDK, `acpira-plugin.mjs` (Node 18+) or `acpira_plugin.py` (Python 3.8+, `@p.hook`, `@p.on`, `@p.method`, `@p.tool`, `@p.schedule`, then `p.run()`); for a folder written by hand, copy it from `{root}/.sdk/`:

```js
import { plugin } from './acpira-plugin.mjs';
const p = plugin();                       // console.log goes to Acpira's log, not the wire
p.hook('prompt', ({ text }) => null);     // the fields to change, or null
p.on('turn.ended', e => p.storage.set('last', e.data.session));
p.method('ping', (params, { from }) => ({ pong: from }));
p.schedule('daily', ({ due }) => p.ui.toast('Morning'));
```

## plugin.json (schema 1)

- `schema`: 1. `id`: the folder's name, lowercase letters, digits and `-`, at most {name_max} characters. `version`, `name`, `description` (one line each).
- `requires`: programs that must be on PATH (`["python3"]`). `check` (optional): a self-test command run once the user confirmed; a non-zero exit cancels the activation.
- `contributes`, one or more of:
  - `tools`: `[{ "name", "description", "input" (JSON Schema, type object), "command" (argv), "readOnly", "timeout" (s, at most {timeout}) }]`; without `command` the runtime answers it (`tools` of the definition, request `tool/<name>`). Served by Acpira's MCP server to every agent as `<id>_<name>`. `name`: lowercase letters, digits and `_`, at most {name_max} characters.
  - `mcp`: `{ "<server>": <entry> }`, the shape of `.mcp.json`'s `mcpServers`; new sessions on this machine get it. A `command` naming a file of the plugin runs from the frozen copy; `${ACPIRA_PLUGIN_DIR}` and `${ACPIRA_PLUGIN_DATA}` are filled in in `command`, `args` and `env`. Activation starts each server once: it must answer `initialize` and `tools/list` within {timeout} s.
  - `hooks`: same shape as `.agents/hooks.json`. Use `beforePrompt`, `beforeEdit`, `beforePermission`, `beforeRelay`, `afterRelay`, `afterTurn` or `beforeCompact` as command keys or as `on` in `decisions[]` rules (`{ id, on, question, action, message, threshold?, when? }`). See `workspace_hooks` for aliases and filters.
    - At each point, run project scripts followed by `contributes.hooks` scripts. The configured decision model scores eligible rules in one call. Resident `contributes.runtime.hooks` handlers run last. A block stops the chain.
    - `beforeEdit` checks edits at permission time and audits other writes (including shell commands) at turn end (`phase: "audit"`). It takes scripts and rules only. Plugin scripts and `context` paths use the frozen copy, with `ACPIRA_PROJECT_DIR` pointing to the project. These contributions apply from the next local turn and skip SSH sessions.
  - `theme`: `{ "base": "dark", "glass": "veil", "scene": "scene.js", "tokens": { "--bg-0": "#1b1a18", "--fg-1": "#e8e4dc", "--brand": "#d08a4a" }, "css": "theme.css" }`, a skin. One theme is the skin at a time: applying another replaces it. Tokens a theme may set: {tokens}; `--bg-0`, `--fg-1` and `--brand` are enough, the other colours are derived from them. `--action-fg` is the dim ink of tool rows, a text colour on the page like `--fg-2`; the text on a `--brand` fill is `--brand-fg`. `base` (`dark`, `light`) fixes the page's scheme. What runs behind the whole window in the desktop app, in a sandboxed frame like `ui`, is one of: `scene` (a script of at most 64 KB that only says what each cell of a glyph grid shows; Acpira's own renderer draws it, paces it and pauses it, so start from the scaffold's `scene.js`), or `backdrop` (an HTML document of at most 256 KB that draws itself: at most 30 frames a second, paused while `document.hidden`, and `parent.postMessage({ acpira: "drawn" }, "*")` after its first frame, which the reveal waits for). `glass` (`veil`, `calm`, `frost`) is how much of it the surfaces let through. Every plugin's pieces read the skin's tokens, so a skin restyles them as it lands: before writing one, read the `ui` pieces under `{root}`, choose tokens that suit them too, and rework a piece that fixes its own colours to read the tokens (its plugin gets a card of its own). `css` may style the page through these hooks only, which stay stable across releases (anything else may change): {hooks}. A control's hook (`composer-send`, `header-new`, `turn-copy` and the like) sits on its row's flex child, so `order` moves it within that row. `composer-beam` is the light turning around the focused composer and `orb` the animated mark of a working turn: `display: none` on either also stops its drawing.
  - `style`: `"style.css"`, a stylesheet laid over the page whatever the skin; every plugin's style applies, after the skin's. It goes through the same hooks as a theme's `css` and leaves the palette to the skin (`var(--brand)`, `var(--warn)` …). A session list row carries `data-state` while it has one (`working`, `background`, `permission`, `question`, `error`, `unread`) and `data-done` while its last turn finished, with `--done-at` the time it ended; the list carries `--now`, refreshed every few seconds. Both are seconds, so `calc((var(--now) - var(--done-at)) / 3600)` is the hours since it finished.
  - `prompts`: a folder of prompt files laid over Acpira's built-in texts by name, the shape of `~/.acpira/prompts/`: `system.md` (Acpira's own agent's system prompt), `mode/plan.md`, `compact/instructions.md`, `steer/note.md`, `mcp/base.md` (every agent's server instructions) and the like; `<name>@<family>.md` only for one model family, `system@<family>.md` declaring it with `match` patterns. A file with `## ` sections replaces those sections, one without replaces the text; it must keep the `{placeholders}` the built-in one has. New sessions.
  - `agent`: `{ "name", "command", "args", "env", "vendor", "mark", "login", "install": { "command", "docs" }, "localRun" }`, one more ACP agent under the plugin's id (an `agents.json` entry of that id wins); `command` and the placeholders as in `mcp`; new sessions. A CLI not installed yet passes the check and shows as not installed with `install`; `login` is the CLI's login line; `localRun: true` (or `{ "prefix", "instructions" }`: how the CLI names Acpira's MCP tools, the instruction files it reads) lets it run on this machine for a folder on an SSH host, in a stand-in folder whose `AGENTS.md` says where the project is, Acpira's project tools working on the host, and its own writes and commands refused only when it asks permission for them; `vendor` names the maker on its tile; `mark` is its logo as SVG path data on a 24 x 24 box (at most 16 strings of path commands and numbers). Or `{ "name", "builtin": { "prompt", "tools", "model", "instructions" } }` instead of `command`: a specialised agent, Acpira's own loop with this plugin's prompt file in place of Acpira's whole prompt, only the listed tools (`read`, `grep`, `question` …, `*` matches; `plugin:<name>` is one of this plugin's `tools`; a tool not listed is never offered or run), `model` (`<source>/<model>`) to start on, AGENTS.md only with `"instructions": true`, only this plugin's skills (when `skill` is listed), Agent mode only (Plan too when `exit_plan` is listed). Guards belong in the runtime's `tool.before` with `"scope": "agent"`, not in the prompt. `--kind agent,tool,runtime` writes one.
  - `skills`: a folder of `<name>/SKILL.md` (frontmatter `name`, `description`). Acpira's own agent lists and loads them like the user's; every other agent is told of them on a session's first prompt. New sessions.
  - `commands`: `[{ "name", "description", "hint", "prompt", "button", "draft", "input", "icon", "look", "menu" }]`, slash commands in every session's menu at once. `/name args` sends `prompt` with `$ARGUMENTS` replaced (appended without one); a command without `prompt` is answered by the runtime's `command` hook. An agent's own command of the same name wins. `button` (a label of at most 16 characters) also puts it in the composer's toolbar, in every host: a click runs it with the draft as `args`, and sends the result like `/name <draft>`; with `"draft": true` the result replaces the draft instead, for the user to read and send (a prompt rewriter answers the `command` hook with `model/generate`'s text, passing on the pasted images the hook's `attachments` hold). A button whose `prompt` has no `$ARGUMENTS` and no `draft` sends `/name` alone and leaves the draft and its attachments in the field; `"input": "draft"` or `"none"` says so explicitly. One click is the whole command, so `"button": "Commit", "prompt": "Commit the changes you made in this session"` is a button that asks for a commit. The plugin picks the chip: `icon` one of `bolt wand sparkles git-commit git-branch git-pull-request check play rocket bug test search eye file list message languages refresh terminal package star heart flame bot`, `look` one of `brand` (default), `solid`, `outline`, `icon` (the glyph alone, the label as its tooltip). A per-session setting is a `menu` on the button instead (a click opens it, upwards like the mode chip's; no `prompt` needed): `[{ "id", "kind", "group", "label", "description", "default" }]`, `kind` one of `radio` (one choice of its `group`, `default` marks the starting one, else the first), `toggle` (`default`: starts on), `action` (calls the runtime's `menu` hook, keeps nothing) and `separator`; at most 16 rows, labels of at most 24 characters. Acpira keeps the picks per session and shows the first group's pick on the chip; a `menu` beside `"draft": true` splits the chip instead, its body running the command on the draft and its caret opening the menu (the model a rewriter uses, say); every hook's payload carries them as `menus` (`{ "<command>": { "<group>": "<id>", "<toggle>": true } }`), which is how a `prompt` hook adds context by level. For example `"menu": [{ "id": "off", "kind": "radio", "group": "level", "label": "Off" }, { "id": "eager", "kind": "radio", "group": "level", "label": "Eager", "description": "Delegate whatever splits", "default": true }]`.
  - `providers`: `[{ "id", "name", "format" (`openai-chat`, `openai-responses`, `anthropic`), "baseUrl", "headers", "keyEnv", "models": [{ "id", "name", "context" }] }]`, model sources for Acpira's own agent, listed after the user's in the model picker of new sessions. Never put a key in the file: `keyEnv` names the environment variable that holds it. A source id the user already has wins.
  - `ui`: `[{ "id", "slot", "title", "entry" or "html", "width", "height" }]`, a React component (`entry`, see above) or an HTML file (`html`, at most 256 KB) shown in a sandboxed frame without network in a slot of the desktop app. Slots and the box sides (CSS pixels, at most 480) each requires: `composer.above` (on the dock's top edge at its end, overhanging the conversation, taking no clicks; `width`, `height`), `composer.toolbar` (beside the composer's chips; `width`, `height`), `statusbar` (leading the header's buttons; `width`, `height`), `session.panel` (a rail along the conversation's right edge in a wide window; `width`), `sidebar` (the session column's foot, full width; `height`), `start` (under the start page's agent picker, full width; `height`), `panel.tab` (a tool panel tab) and `page` (the plugin's own page, opened from its tile in Settings, Plugins). A frame piece (not `composer.above`) may add `"drop": "<method>"`, one of the runtime's `methods`: a session row dropped on the piece, or its session menu's Send to item, calls it with `{ kind: "session", session, x, y }` (the session id; `x`, `y` the drop point in CSS pixels from the piece's corner, absent from the menu), a thrown error showing as a toast. The frame never hears the drag itself: `acpira.onDrag(fn)` (`useDrag()`) gets `{ kind, session, x, y }` while a row is over the piece and null once it leaves, to mark where it would land. Acpira's navigation shortcuts (Cmd / Ctrl + key) typed inside a frame still work unless the piece calls `preventDefault()` on that keydown. `message.actions` is a native button under each finished reply instead of a document: `{ "id", "slot": "message.actions", "title", "method" }`, where a click calls that runtime method with `{ session, turn, text }` (the reply's Markdown) and a thrown error shows as a toast; the click opens a popover under the button, like the reply's stats card, and an answer `{ note: { markdown, title } }` fills it (`title` dim beside the button's title, the model that wrote it say); any other answer closes it. Clicking again closes it; each opening calls the method again, so cache what you would give again. `prompt.actions` is the same kind of button under each prompt the user sent, shown while the prompt is hovered: `{ "id", "slot": "prompt.actions", "title", "method" }`, called with `{ session, turn, text }` where `text` is the prompt's text; Acpira shows nothing of its own there. `selection.actions` is the same kind of button in the bar that rises over text selected in the conversation, beside Add to chat and Screenshot: `{ "id", "slot": "selection.actions", "title", "method" }`, called with `{ session, turn, text }` where `text` is the selected text and `turn` the transcript index of the message it starts in (absent when it starts outside one); the bar stays up, the button pulsing, until the method answers. A frame never sees the page's selection, so this button is how a plugin acts on it. In the frame, `acpira.call(method, params)` calls one of the plugin runtime's `methods` and returns a promise; `acpira.on(fn)` hears what the runtime sends with `ui/post`; `acpira.onState(fn)` hears `{ working, waiting }` of the session on screen; `acpira.onSession(fn)` hears its shape, `{ session, running, exchanges: [{ turn, edits: { files, add, del }, runs, reads, tools, failed }], seen: [first, last] }` (no text, paths or commands), and `acpira.scrollTo(turn)` brings an exchange into view. The page's tokens (`--fg-1`, `--bg-0`, `--brand`, `--font` …) are on the frame's root and follow the skin: take every colour and font from them (`var(--brand)`, `color-mix()` of them for tints, a canvas reading `getComputedStyle(document.documentElement)` as it draws), never fixed values, so a skin applied now or later restyles the piece with the rest of the window. A `panel.tab` piece fills its tab edge to edge and also gets `--frame-lead` and `--frame-trail`, the side insets the tabs above it stand on: `padding-inline: var(--frame-lead, var(--pad)) var(--frame-trail, var(--pad))` on its content starts it under the first tab and ends it under the panel's toggle, with `var(--gap)` between the tab row and the first box as the built-in tabs keep; a band that spans the tab (a header's fill, a rule) stays full width and pads what is inside it. A kit of classes draws like Acpira: `a-btn` (`.primary`, `.icon`), `a-chip` (`.on`), `a-row`, `a-card`, `a-input`, `a-title`, `a-muted`, `a-mono`, `a-stack`, `a-line`, `a-truncate`, `a-rule`, `a-dot` (`.ok`, `.warn`, `.danger`, `.brand`).
  - `runtime`: `{ "main" (a TypeScript or JavaScript module, see above) or "command" (argv), "hooks": [...], "events": [...], "methods": [...], "timeout" (s, at most 10), "scope" }`, a process Acpira keeps running while the plugin is on; `"scope": "agent"` asks its hooks only in sessions of the plugin's own `agent`. See below.

## Resident process (`runtime`)

- ndjson JSON-RPC 2.0 on stdin / stdout, one message per line; stderr goes to Acpira's log. Exit when stdin closes.
- First `initialize` `{ protocolVersion: 1, plugin: { id, version, dir, data }, hooks, events }`: answer `{ "protocolVersion": 1 }` within 10 s. `plugin.data` is a writable folder of the plugin's own.
- List each name in `runtime.hooks` and register that exact spelling in the SDK. `initialize` can narrow the list. Answer `hook/<name>` with an object or null for no opinion within `timeout`. A draft button's `command` or a page method may take 150 s for `model/generate`. Host payloads may include `session`, `agent`, `cwd` and `menus`. Return only the fields to change. A `block` is a reason string.
  - `beforePrompt` → `prompt` or `prompt.before` `{ text, attachments, origin, first, command? }` → `{ text, context, attachments: [{ name, text }], block, redirect }` (redirect names an agent).
  - `beforePermission` → `permission` or `permission.before` `{ toolCall, options, row?, autoApprove }` → `{ decision: "deny", reason }`, `{ block }` or `{ decision: "ask" }` (force a card even under yolo). Hooks cannot grant permission. A denial answers the CLI with a plain ACP reject (`reject_once`, `reject_always` or cancel) and keeps `reason` / `block` in Acpira's log and a toast, never sending it to the model, so the CLI (Acpira's own agent included) may treat it as a user rejection and end the turn. Use it for hard access blocks only, not to steer the model another way: `tool.before` or `shell` gives a model-visible tool error, `prompt` or `relay.before` gives guidance.
  - `beforeRelay` → `relay.before` `{ caller?, depth, round, persona, mode, prompt, changes, userRequest }` → `{ prompt, context, userRequest, reviewFrame, block }`. Both relay hooks describe a summoned agent with `persona: { id, name, agent, duty, model? }`.
  - `afterRelay` → `relay.after` `{ caller?, depth, round, gateRound, thread, persona, mode, stop, reply, changedFiles, edits }` → `{ context, block }`.
  - `afterTurn` → `turn.after` `{ round, stopHookActive, turnFiles, changedFiles, readFiles, turnTools, fileSources }` → `{ block }`.
  - `beforeCompact` → `compact.before` `{ auto, usedTokens?, windowSize? }` → `{ instructions, block }` before host compaction. The built-in agent's `compaction` hook supplies a summary instead.
  - `retry` `{ error, attempt, max }` → `{ retry: true, delayMs }`. `title` `{ title, source, prompt }` → `{ title }`.
  - `transcript` `{ blocks: [{ type, text }], next, ended }`, once a thought (`type: "thought"`) or reply text (`"text"`) has settled; `next` is what followed it (`{ type }`, for a tool call also `kind`, `target` and `asksUser`, true for a question tool), null when the turn `ended` → `{ blocks }` splitting it into thought and text parts with the same words in the same order (only whitespace may differ, at most 8 parts); the record keeps the split. A model that writes its message to the user inside its thinking before asking a question shows it as a reply this way.
  - `session.mcp` `{ servers }` → `{ servers }`. `agent.launch` `{ command, args, env }` → `{ args, env }` (a null value drops a variable).
  - `tool.before` `{ tool, arguments }` → `{ arguments }` or `{ block }`; `tool.after` `{ tool, arguments, result }` → `{ result }`: Acpira's own MCP tools. `{ block }` returns the reason to the model as a tool error and the turn goes on; it never covers an external CLI's own tools such as bash or edit.
  - `command` `{ name, arguments, draft, attachments }` (`attachments`: the draft's, from its button: pasted images as `{ kind: "image", mimeType, data }`) → `{ text }` to send (with `draft`: to put in place of the composer's draft), or `{}` for nothing; `{ picks }` beside it moves the command's menu (`/subagent off` typed by hand). `menu` `{ name, item, picks }`: a row of a command's menu was picked, `picks` already holding the result → `{ picks }` to change them (a reset), or nothing. In a `main` module: `commands` and `menus` of the definition, keyed by command.
  - Acpira's own agent only (answer with the fields to change): `tools` `{ tools }` per turn; `context` `{ system, items, tools, options }` per model call (`{ "keep": i }` keeps item i as it was); `model.request` → `{ headers }`; `tool.before` → `{ arguments }`, `{ block }` or `{ result: { text, isError } }`; `tool.after` → `{ result }`; `shell` `{ command, workdir?, background? }` → `{ command, env }` or `{ block }`; `websearch` `{ query }` → `{ text }`; `compaction` `{ items, previous }` → `{ summary }`. A `{ block }` on `tool.before` or `shell` returns the reason to the model as a tool error (`Refused by a plugin: ...`), so the turn goes on.
- Events are notifications `event` `{ type, at, data }` for what `events` lists (`turn.*`, `tool.*`, `session.*`, `permission.*`, `files.changed`, `usage.updated`, `model.*`, `plugin.changed`, `*`; `text.delta` / `thought.delta` only by name). `session.attention` `{ kind, reason, title, detail }` fires when Acpira's own notification would: `kind` `waiting` (`reason` `permission`, `question`, or `lost_connection` when the agent's process died mid-turn) as a card appears, `done` / `error` once a turn has settled (a stop by the user is silent).
- Accounts a plugin lists: `accounts/set` `{ accounts: [{ id, agent, label, badge, env, quota: { windows: [{ id, remaining, resetsAt }] } }] }` (`ctx.accounts.set`) puts them in the account menu of an agent Acpira keeps accounts for on this machine (Claude, Codex, Antigravity, Droid), beside the user's own and picked the same way. The agent then starts with `env` on top of its own variables (Antigravity: `ACPIRA_ANTIGRAVITY_GEMINI_DIR` names the gemini dir holding the login; Droid: `FACTORY_API_KEY`, with `FACTORY_HOME_OVERRIDE` naming a private home. A store named so must be an absolute path of its own, outside the regular one, and is linked to it like a saved account's, so sessions resume across accounts; loader variables such as `PATH`, `NODE_OPTIONS`, `LD_*` and `DYLD_*` are refused); `badge` is the tag beside the label and `quota` the bars, `remaining` a share from 0 to 1. Each call replaces the list. It lives in memory and goes when the plugin stops; a session bound to an account the plugin no longer lists stops with an error rather than run on the user's login. A changed `env` (a renewed credential) reopens the sessions on that account: idle ones at once, one kept busy by background work before the user's next prompt. Optional runtime method `account.remove` `{ agent, id }`: the user removed one of them; let go of it and list the rest (without the method there is no remove button). Older hosts answer `accounts/set` with an unknown method.
- Optional runtime method `account.rows`: while the local account menu is open it asks `{ agent, session? }` for an array of `{ label, badge, selected?, windows?: [{ id, remaining, resetsAt? }] }`. Read-only display, never send credentials; older hosts ignore it.
- Remote-access relays a plugin overlays: `relays/set` `{ relays: [{ url, token?, label? }], fallback? }` (`ctx.relays.set`) layers custom iroh relays in memory beside `gateway.json` and hot-swaps the running gateway without restarting when the preset matches; pass `relays: []` to clear. It lives in memory, goes when the plugin stops, and respects a user's `off` (direct-only) setting. `relays/status` (`ctx.relays.status`) reports `{ enabled, running, mode, relay, relayConnected, pluginRelays, devices }` without tokens. Older hosts answer with an unknown method.
- Native workspace rows and hosted views (memory only, gone when the plugin stops):
  - `rows/set` `{ groups: [{ folder, rows: [{ id, lead?, name?, title, suffix?, suffixTone?, state?, dim?, tooltip?, view?, action?, children? }], preview? }] }` (`ctx.rows.set`) puts native rows above a project folder's own sessions (depth 1: rows + optional `children`, up to 32 groups, 32 rows/group, 16 children/row). `lead` is `{ kind: "avatar", text, hue?, image?, shape?: "rounded" | "circle", ring? }` (`image`: `https://` or raster `data:image/(png|jpeg|webp|gif);base64,` up to 64 KB), `{ kind: "icon", icon }` (`icon` in {row_icons}), or `{ kind: "path", paths }` (24×24 SVG paths). `state` is `working`, `waiting`, `done`, `queued`, `locked` or `error`; `suffixTone` is `muted`, `strong` or `warn`. Clicking a row with `view` opens `plugin:<id>:<view>`; clicking a row with `action` (default when `rows.open` is declared and the row is not `locked`) calls runtime method `rows.open` `{ id, folder }`.
  - `mentions/set` `{ sources: [{ id, label, description?, icon?, aliases?, items?, searchMethod?, resolveMethod? }] }` (`ctx.mentions.set`) registers `@` mention sources in the composer's inline-reference picker (up to 16 sources, 64 cached `items` each, `icon` in {row_icons}, `aliases` for `@alias:` drill-down). Each item carries `{ id, label, detail?, preview?, icon?, draft? }`; `searchMethod` and `resolveMethod` name declared `runtime.methods` called with `{ source, query|id, session, cwd }`. Memory only, gone when the plugin stops.
  - `view/set` `{ id, title?, subtitle?, lead?, cwd?, agent?, running?, turns?, patch?, gate?, composer? }` (`ctx.view.set`) creates or updates a memory-only virtual session `plugin:<id>:<viewId>` rendered by Acpira's real thread (`turns` use Acpira's transcript shape; user turns may carry `author: { name, text?, hue?, image? }`; `patch: { keep, turns?, keepBlocks?, blocks?, activity?, stop?, endedAt?, error? }` streams incremental block patches). `gate: { line, action?: { label, busy? } }` shows a read-only footer with an optional single button calling `view.action` `{ id }`. `composer: { enabled: true, placeholder?, canStop?, attachments? }` enables Acpira's composer, forwarding sends to runtime method `view.send` `{ id, text, attachments, steer }` and stops to `view.stop` `{ id }`. Optional lifecycle methods `view.open` `{ id }` (first viewer selects) and `view.close` `{ id }` (last viewer leaves) let a plugin stream lazily; `view/delete` `{ id }` (`ctx.view.delete`) removes the view.
- Requests to Acpira: `storage/get|set|delete|list` (`{ key, value }`, 1 MB per plugin), `session/start` `{ agent, cwd, category, model, config, mode, prompt, attachments }` (`ctx.session.start`: a new session of the plugin's own, answered `{ session }` at once while its first turn runs, its end heard through `turn.ended`; it starts from the user's last picks for the agent, and `model`, `config` (`{ "effort": "high" }`) and `mode` replace them for this session only; a full-access value is refused, and a start that fails says why and leaves no session), `agents/list` (`[{ id, name, available, disabled }]`) and `agents/controls` `{ agent }` (`ctx.agents`: what a new session of it would offer, `modes` and `options` with the model choice under `category: "model"`, empty for an agent never run here), `session/list`, `session/get` `{ session, turns }`, `session/act` `{ message }` (a page message such as `{ "type": "send", "sessionId", "text" }`, `renameSession`, `newSession`, `setMode`, or `{ "type": "answer", "sessionId", "blockId", "answers": { "<question id>": "<option id or text>" } }` for an open question card, an array for a multiple choice; never answering a permission card), `ui/toast` `{ text, level }`, `ui/ask` `{ session, questions, message }` (a question card naming the plugin), `model/decide` `{ state, questions: { id: instructions }, timeoutMs? }` (returns `{ scores }` for all 1–32 questions or an RPC error; uses only the owning engine's authorized endpoint), `model/generate` `{ prompt, system, model, maxTokens, images }` (one call through Acpira's own agent's models; `images` `[{ mimeType, data }]`, base64, at most 8), `providers/set` `{ providers }` (replace the model sources this process contributes, shaped as `contributes.providers`), `plugin/call` `{ plugin, method, params }` (another plugin's method), `plugin/reload` (`ctx.plugin.reload()`: freeze, check and switch to this plugin's updated local source folder, returning `{ reloaded, version, snapshot }`, with a toast on update), `ui/post` `{ message }` (to this plugin's frames), `ui/composer` `{ text?, replace?, session?, attachments? }` (into the composer of the page showing `session`, parked as its draft if off-screen; without `session`, the focused page's), `ui/open` `{ session }` (`ctx.ui.open`: navigate the focused page to a session or hosted view).
- Methods you list in `methods` are called as `rpc/<name>` `{ params, from }` by pages and other plugins (`from`: `page` or the caller's id); answer like a hook. Tools without a `command` are `tool/<name>` `{ arguments, workspace, session }` → `{ text }`; schedules are `schedule/<id>` `{ due }`.

## Script tools

- `command[0]` is a file of the plugin (`convert.py`, `bin/tool`) or a program on PATH; the working directory is the frozen copy of the plugin.
- stdin: `{ "arguments": {...}, "workspace": "<session folder>", "session": "<id>" }`. stdout is the result. A non-zero exit is an error, its text the end of stderr.
- Environment: `ACPIRA_PLUGIN_DIR` (the frozen copy, read-only), `ACPIRA_PLUGIN_DATA` (a writable folder of the plugin's own), `ACPIRA_WORKSPACE`.
- Limits: {timeout} s, {output_kb} KB of output. The folder: at most {max_files} files and {max_mb} MB besides `node_modules`; `.git`, `__pycache__` and `.venv` are left out, symbolic links refused. Python dependencies go in `ACPIRA_PLUGIN_DATA`.
- After activation: clients that list tools again (Claude Code, OpenCode, DeepSeek Harness at once, Acpira's own agent at its next turn) see the tool in this session, others in a new one.

## Examples

A script tool, `{root}/currency/plugin.json` and `convert.py`:

```json
{ "schema": 1, "id": "currency", "version": "0.1.0", "description": "Convert amounts between currencies", "requires": ["python3"],
  "contributes": { "tools": [{ "name": "convert", "description": "Convert an amount from one currency to another",
    "input": { "type": "object", "properties": { "amount": { "type": "number" }, "from": { "type": "string" }, "to": { "type": "string" } }, "required": ["amount", "from", "to"] },
    "command": ["python3", "convert.py"], "readOnly": true }] } }
```

```python
import json, sys
call = json.load(sys.stdin)["arguments"]
rates = {"USD": 1.0, "EUR": 0.92, "CNY": 7.1}
print(round(call["amount"] / rates[call["from"]] * rates[call["to"]], 2))
```

A theme, `{root}/warm-grey/plugin.json`:

```json
{ "schema": 1, "id": "warm-grey", "version": "0.1.0", "description": "Warm grey surfaces",
  "contributes": { "theme": { "tokens": { "--bg-0": "#1c1b19", "--bg-1": "#23221f", "--bg-2": "#2b2926" } } } }
```

A hook that keeps lock files from being edited, by edit tools and shell commands alike, `{root}/no-lockfiles/plugin.json` and `deny.sh`:

```json
{ "schema": 1, "id": "no-lockfiles", "version": "0.1.0", "description": "Lock files are not edited by hand",
  "contributes": { "hooks": { "beforeEdit": "sh \"$ACPIRA_PLUGIN_DIR/deny.sh\"" } } }
```

```sh
grep -q '\.lock"' && { echo "lock files are generated, not edited" >&2; exit 2; }
exit 0
```

A resident process that refuses `rm -rf` for every agent and counts finished turns, `{root}/guard/plugin.json` and `guard.mjs` (node, no dependencies). Its `permission` hook is a hard block: `reason` goes to the user and the log only, and rejecting the call may stop the turn like a user decline:

```json
{ "schema": 1, "id": "guard", "version": "0.1.0", "description": "No rm -rf, and a turn count", "requires": ["node"],
  "contributes": { "runtime": { "command": ["node", "guard.mjs"], "hooks": ["permission"], "events": ["turn.ended"] } } }
```

```js
import { createInterface } from 'node:readline';
const send = m => process.stdout.write(JSON.stringify(m) + '\n');
let next = 1, turns = 0;
createInterface({ input: process.stdin }).on('line', line => {
  const m = JSON.parse(line);
  if (m.method === 'initialize') return send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: 1 } });
  if (m.method === 'hook/permission') {
    const cmd = JSON.stringify(m.params.toolCall?.rawInput ?? {});
    return send({ jsonrpc: '2.0', id: m.id, result: /rm\s+-rf/.test(cmd) ? { decision: 'deny', reason: 'rm -rf is off' } : null });
  }
  if (m.method === 'event' && m.params.type === 'turn.ended') send({ jsonrpc: '2.0', id: next++, method: 'storage/set', params: { key: 'turns', value: ++turns } });
}).on('close', () => process.exit(0));
```
"##;

/// The guide with this host's folder and limits, then the state of every plugin
pub fn text(host: &PluginHost) -> String {
  let root = host.store().root().display().to_string();
  // The engine's own binary, which serves `plugin new` too
  let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "acpira".into());
  let mut out = CONTRACT
    .replace("{root}", &root)
    .replace("{exe}", &exe)
    .replace("{home}", &host.store().root().parent().map(|p| p.display().to_string()).unwrap_or_default())
    .replace("{name_max}", &NAME_MAX.to_string())
    .replace("{timeout}", &TOOL_TIMEOUT_SECS.to_string())
    .replace("{output_kb}", &(OUTPUT_MAX_BYTES / 1024).to_string())
    .replace("{max_files}", &MAX_FILES.to_string())
    .replace("{max_mb}", &(MAX_BYTES >> 20).to_string())
    .replace("{dep_files}", &DEP_MAX_FILES.to_string())
    .replace("{dep_mb}", &(DEP_MAX_BYTES >> 20).to_string())
    .replace("{hooks}", &acpira_shared::plugins::STYLE_HOOKS.iter().map(|h| format!("`{h}`")).collect::<Vec<_>>().join(", "))
    .replace("{row_icons}", &acpira_shared::plugins::ROW_ICONS.iter().map(|i| format!("`{i}`")).collect::<Vec<_>>().join(", "))
    .replace("{scenes}", &super::sdk::SCENES.iter().map(|s| format!("`{}`", s.id)).collect::<Vec<_>>().join(", "))
    .replace("{tokens}", &THEME_TOKENS.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", "));
  let view = host.view();
  out.push_str("\n## Plugins here\n\n");
  if view.safe_mode {
    out.push_str("Safe mode is on: every plugin is unloaded until the user turns it off.\n\n");
  }
  if view.plugins.is_empty() {
    out.push_str("None yet.\n");
  }
  for p in &view.plugins {
    let state = match (p.enabled, p.loaded) {
      (true, true) => "enabled",
      (true, false) => "enabled, not loaded",
      _ if p.proposal.is_some() => "waiting for the user",
      _ => "not enabled",
    };
    out.push_str(&format!("- {} {} ({state}{}): {}\n", p.id, p.version, if p.changed { ", the folder has changes not enabled" } else { "" }, p.path));
    if let Some(e) = &p.error {
      out.push_str(&format!("  error: {e}\n"));
    }
    for e in p.findings.iter().flat_map(|f| f.errors.iter()) {
      out.push_str(&format!("  error: {e}\n"));
    }
    for n in p.findings.iter().flat_map(|f| f.notes.iter()) {
      out.push_str(&format!("  note: {n}\n"));
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_guide_fills_in_this_host_and_lists_the_plugins() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("broken")).unwrap();
    std::fs::write(tmp.path().join("broken/plugin.json"), r#"{"schema":1,"id":"broken","contributes":{}}"#).unwrap();
    let host = PluginHost::new(tmp.path().to_path_buf(), false, std::sync::Arc::new(|_| {}));
    let text = text(&host);
    assert!(!text.contains("{root}") && !text.contains("{exe}") && !text.contains("{home}") && !text.contains("{timeout}") && text.contains(&format!("{}/currency/plugin.json", tmp.path().display())));
    assert!(text.contains("- broken  (not enabled)") && text.contains("error: contributes nothing"), "{text}");
    assert!(text.contains("`--bg-0`") && !text.contains("{dep_mb}") && text.contains("definePlugin"));
  }
}
