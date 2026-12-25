# ACP agent compatibility baseline: built-in adapters

Facts the built-in agent integrations rest on, with their provenance. Three grades:

- **verified** — observed on this machine with the version named, through `AgentProcess` or the full `SessionManager` path (the same client code the extension uses)
- **source** — read in the vendor's source or docs at the version named; not yet exercised end to end
- **unverified** — assumed from documentation or the plan; must be checked before it is relied on

Re-run the raw probes with `pnpm probe <agent> [--wait MS] [prompt]`; a temp `DSH_HOME` / `PI_CODING_AGENT_DIR` keeps probe sessions out of the real stores (`session/new` persists a session in every one of these CLIs). Host-path runs: `scripts/probe/agent-host.ts <agent> [--attach] [--shell] [--write] [--plan] [--image] [--raw]` (booleans flip, permission-card / plan-review / image-output scenarios) and `scripts/probe/restore-host.ts <agent>` (new → dispose → same-store restore → fresh-store native import).

## Codex / Claude (official ACP adapters)

Both are npm-packaged adapters bundling the vendor runtime; the host reads versions off `package.json` files (`acp/agents/adapter_info.rs`), never by running the CLI. Verified 2026-09-23 against `@agentclientprotocol/codex-acp` 1.13.0 (bundled `@openai/codex` 0.155.1) and `@agentclientprotocol/claude-agent-acp` 0.81.0 (bundled `@anthropic-ai/claude-agent-sdk` 0.3.280).

| Fact | Codex (`codex-acp`) | Claude (`claude-agent-acp`) | Grade |
|---|---|---|---|
| install / engine override | `npm install -g @agentclientprotocol/codex-acp`; `CODEX_PATH` replaces the bundled Codex binary | `npm install -g @agentclientprotocol/claude-agent-acp`; `CLAUDE_CODE_EXECUTABLE` replaces the bundled native binary | verified |
| `agentInfo` | `@agentclientprotocol/codex-acp 1.13.0` | `@agentclientprotocol/claude-agent-acp 0.81.0`, title "Claude Agent" | verified |
| `loadSession` / `sessionCapabilities` | true / `list resume close delete fork additionalDirectories subagents` | same set | verified |
| `promptCapabilities` | image + embeddedContext true | image + embeddedContext true | verified |
| `authMethods` | `api-key` (reads `CODEX_API_KEY` / `OPENAI_API_KEY`), `chat-gpt` (adapter opens a browser) | **empty unless the client sends `clientCapabilities.auth.terminal: true`** — then two `type: 'terminal'` methods: `claude-ai-login` (args `--cli auth login --claudeai`), `console-login` (`--console`); a single `claude-login` (args `--cli`) over SSH / `NO_BROWSER` | verified |
| terminal auth semantics | n/a (no terminal methods advertised) | a terminal method means the client runs the agent binary with `args` appended and `env` applied in a terminal; the method id must **not** go to `authenticate` | verified |
| terminal login fallback | `codex-acp cli login` — `codex-acp login` shells out to a separately installed `codex` and fails without one | `claude-agent-acp --cli auth login` | verified |
| `modes` | `read-only` / `agent` / `agent-full-access` (plus a `mode` configOption) | `default` / `acceptEdits` / `plan` / `auto` / `bypassPermissions` | verified |
| configOptions | `model` (5), `reasoning_effort` (`thought_level`, 6), `fast-mode` (`model_config` off/on), `collaboration_mode` (default/plan — rendered as a generic select) | `model` (5), `effort` (`thought_level`, 6) | verified |
| commands | `/plan /mcp /skills /status /review /compact /goal /rename /logout` … plus every discovered skill as `/$<name>` (`/$dig`, `/$release`, …) | skills and built-ins as plain `/<name>` (`/dig`, `/compact`, `/model`, …) | verified |
| usage | `usage_update` per turn + context window | `usage_update` with `{ used: 0, size }` (zeroed) | verified |
| `session/resume` | restores context; same `acpSessionId`, no duplicated turns, remembers the earlier reply | same | verified |
| `session/list` | canonicalizes the thread cwd (macOS `/var` → `/private/var`) and `arePathsEqual`s it against the request cwd **per 25-thread page**, so a symlinked project path yields empty pages that still carry `nextCursor`; the host pages through (≤40 pages / 200 sessions) and retries once with `realpath(cwd)` | newest first with title; import replays ≥2 sealed turns and re-listing marks `localId` | verified |
| boolean configOption | `fast-mode` (`model_config`) arrives as `type: 'boolean'` once the client advertises `session.configOptions.boolean` (otherwise a degraded off/on select); `set_config_option` carries a real boolean — the synthetic Off/On pair is host-side only | capability checked the same way; no boolean option advertised today | verified |
| `_meta.permission` (v1) | request carries `{ version: 1, title, description? }` ("Run command?" / "Make edits?" / …), per-option `_meta.permission.description`; the card's quick buttons are the first `allow_once` / `reject_once` by kind — labels are display text only | same shape; ExitPlanMode's "Ready to code?" also sets `defaultToNo`, which makes the reject button the emphasized one | verified |
| terminal output | always streams `_meta.terminal_output_delta` + `terminal_exit`; the completion `rawOutput { formatted_output, exit_code }` renders as its plain text (not JSON) once the client advertises `clientCapabilities._meta.terminal_output_delta` | `terminal` content + `_meta.terminal_info` / `terminal_output(_delta)` / `terminal_exit` on the same advertised flag | verified |
| image output | `view_image` answers a `content` item holding a `resource_link` to the local PNG (`rawInput.path`, kind `read`); the host reads the file into the blob store via `save_image_file` | base64 tool-result images arrive as `content` items carrying `{ type: 'image' }` → saved to the session blob dir under the content-hash name and rendered inline | verified |
| `_meta.kind` on modes / mode options | `standard` / `auto_review` / `full_access`; `full_access` is shown with the warning glyph and, since 2026-10-12, the toolbar's short Full access label (`modeLabel`; the agent's name stays in the tooltip) | same set plus `plan` | verified |
| plan review | `kind: 'switch_mode'` + `rawInput.plan` (toolCallId `plan-review:*`, "Implement this plan?", `implement_plan` allow_once / `revise_plan` reject_once) → `plan_document` linked to the permission card; reject resolves the card and marks the plan `rejected` | ExitPlanMode: `exit-plan-default` (allow_once), `exit-plan-*-auto` (allow_always), `reject` (reject_once), the option id returned verbatim | verified |
| process teardown | killing the adapter takes the app-server and MCP children down; no orphans at idle | same for the native `claude` child | verified |

Regression check (2026-09-23, initialize only, vs. without `auth.terminal`): grok, kimi, codex, opencode, dsh, pi — identical responses; devin additionally offered `devin-terminal-login` and is now opted out on purpose (`AgentDef.terminal_auth` false — with `ACP_BACKEND=windsurf` the ACP process ignores the local login a terminal method would write); claude gains the two terminal methods above. No capability shrank anywhere.

## Versions used

| Agent | CLI | ACP layer | Client SDK |
|---|---|---|---|
| Codex | bundled `@openai/codex` 0.155.1 (`CODEX_PATH` overrides); 0.159.3 under 2.1.1 | `codex-acp` 1.13.0 (`@agentclientprotocol/codex-acp`); the install line pins 2.7.0 since 2026-11-18 | `@agentclientprotocol/sdk` 1.4.0 |
| Claude | bundled `@anthropic-ai/claude-agent-sdk` 0.3.280 + native `claude` binary (`CLAUDE_CODE_EXECUTABLE` overrides); 0.3.287 under 0.87.0 | `claude-agent-acp` 0.81.0 (`@agentclientprotocol/claude-agent-acp`); the install line pins 0.108.0 since 2026-11-18 | same |
| OpenCode | `opencode` 1.18.15 (Homebrew); 1.18.35 (npm, Windows) handshakes the same | built in (`opencode acp`), `agentInfo` `OpenCode 1.18.15` | same |
| DeepSeek Harness | `dsh` 0.1.5-rc.2 (`@deepseek-ai/dsh`) | `dsh --profile acp`, `agentInfo` `deepseek-harness-acp 0.0.1` (the ACP package version, not the CLI's) | same |
| Pi | `pi` 0.86.0 (`@earendil-works/pi-coding-agent`) | `pi-acp` 0.0.33 (svkozak/pi-acp; spawns `pi --mode rpc`) | same |
| Droid | `droid` 1.6.0 (bundled with the Factory desktop app 1.6.0) | built in (`droid exec --output-format acp`) | same |
| Hermes Agent | `hermes-agent` 0.22.5 (git install, Python 3.14) | built in (`hermes acp`) | same |
| AstraCode | `astracode-cli` 0.7.2-nolicense (`astracode --version`) | built in (`astracode acp`). Exec-server env is `ASTRACODE_EXEC_SERVER_URL`, so SSH local run is the generic stand-in. Not probed end to end | same |
| Oh My Pi | `omp` 19.4.4 (`omp.sh/install` standalone binary) | built in (`omp acp`) | same |
| FX | `fx` 0.0.18 (standalone binary from the [install script](https://fx.sh/setup.sh)) | built in (`fx acp`) | same |

Source checkouts consulted: `deepseek-ai/deepseek-harness` `packages/acp/acp` @ 0.1.6-alpha.2, `svkozak/pi-acp` @ 0.0.33 (`src/acp/agent.ts`, `translate/bash.ts`, `session-store.ts`).

## initialize

| Fact | OpenCode | DSH | Pi (pi-acp) | Grade |
|---|---|---|---|---|
| handshake time (cold) | ~0.9 s | ~1.0 s (profile already initialised) | ~0.1 s (adapter only; `pi` starts at session/new, +1.4 s) | verified |
| `loadSession` | true | absent | true | verified |
| `sessionCapabilities` | `list`, `resume`, `fork`, `close` | `list`, `resume`, `close` | `list`, `delete` (no resume) | verified |
| `promptCapabilities.image` | true | true (depends on the configured route: `supportsAcpImagePrompts`) | true | verified |
| `promptCapabilities.embeddedContext` | true | **false** (embedded `resource` blocks are rejected) | **false** | verified |
| `mcpCapabilities` | `http`, `sse` | `http` | none | verified |
| `authMethods` | one: `opencode-login` — "Run `opencode auth login` in the terminal" | **none** | one: `pi_terminal_login` (`type: terminal`, re-launch with `--terminal-login`) | verified |
| `authenticate` semantics | returns `{}` for the known id; real login is the terminal command | no-op (credentials live in the DSH config / Web UI) | no-op; terminal login out of band | source |

Consequences implemented: text attachments become marked-up `text` blocks when `embeddedContext` is false (`acp/session/attachments.rs` `PromptCaps`); images are gated on the advertised flag except for agents declaring `AgentDef.images_regardless` (Grok); `session/close` is sent before the process is killed when `close` is advertised.

## session/new

| Fact | OpenCode | DSH | Pi | Grade |
|---|---|---|---|---|
| `modes` | none — a `mode` config option (`category: mode`) stands in: `build` / `plan` / plus the user's custom agents | none | thinking levels `off … xhigh` named `Thinking: <level>` — hidden by `controls.ignoreModes` because the same list comes as `thought_level` | verified |
| model option | `model`, 65 flat values `provider/model`, current from the CLI config | `model`, **grouped** select (`group: deepseek-official`, …), values are JSON tuple strings `["provider","model"]` — opaque ids, never parsed | `model`, 32 flat `provider/model` | verified |
| reasoning option | `effort` (`thought_level`): low / medium / high | `reasoning_effort` (`thought_level`): `""` "Provider default", off, low, medium, high | `thought_level`: off, minimal, low, medium, high, xhigh | verified |
| `available_commands_update` | ~5 ms after the response; the user's `~/.config/opencode/commands` + built-ins (`/init`, `/review`, …) | none observed | after the response: `/skill:<name>` for every discovered skill + `/compact /autocompact /export /session /name /steering /follow-up /changelog` | verified |
| content streamed around session/new | none | none | **yes** — the startup banner (`pi v0.86.0 --- ## Context … ## Skills …`) as one `agent_message_chunk`, sent a tick **after** the response (`setTimeout(0)`), the same text in the response's `_meta.piAcp.startupInfo`. Without a filter it opened a ghost agent turn, or led the first reply when a prompt was queued during start; `AcpSession` drops the chunk matching `startupInfo` once (and any content before a session id exists) | verified |
| persistence side effect | a `New session - <iso>` row appears in `session/list` of the next process | a session directory under `~/.dsh/sessions/<cwd>/` (listed by the *next* process, not the one that created it) | a session file under `<PI dir>/sessions/<cwd>/` only after the first message | verified |

## session/prompt and updates

| Fact | OpenCode | DSH | Pi | Grade |
|---|---|---|---|---|
| chunk shape | `agent_thought_chunk` / `agent_message_chunk` carry `messageId` | standard semantic updates, no raw token stream | standard chunks; bash tools as `terminal` content + `_meta.terminal_info` / `terminal_output.data` (deltas) / `terminal_exit.exit_code` — the host folds them into the tool row's output | verified (all three, host-path probes) |
| prompt response | `stopReason` + `usage { inputTokens, outputTokens, totalTokens, thoughtTokens, cachedReadTokens }` | standard | `stopReason` only; a pi error maps to `end_turn` unless cancelled | OpenCode verified · others source |
| `usage_update` | `{ used, size, cost: { amount, currency } }` after each turn — `cost` is the session's cumulative spend | `{ used, size }` after each turn | **none**; the host reads the context from pi's session file instead (`acp/vendors/pi_usage.rs`, see `docs/dev/agent-quirks.md`) | verified |
| permission options | `once` (allow_once) / `always` (allow_always) / `reject` (reject_once); the request's embedded `toolCall` is low-fidelity (`kind: other`, parent dir as title, file + dir as locations) and races the real `tool_call_update` — merged as an upgrade only | `once` / `reject` only — no `allow_always` | `allow_once` / `reject` shapes from the adapter | OpenCode verified · DSH source · Pi source |
| tool result shapes | `edit`: `[content text "Edit applied successfully.", diff]`; `write` (new file): text only, content in the in_progress `rawInput.content`, `rawOutput.metadata.exists: false` → the host synthesizes the all-add diff; `bash`: `title` = command, text output, `rawOutput.metadata.exit` | shell: kind execute, command as target, text output | bash via `_meta.terminal_*` | verified |
| commands advertised | user commands + built-ins after the first turn | **none** | `/skill:<name>` + `/compact /autocompact /export /session /name /steering /follow-up /changelog` | verified |

## Restore paths

| Fact | OpenCode | DSH | Pi | Grade |
|---|---|---|---|---|
| `session/resume` | restores the native context, **no replay** | restores, no replay; requires the same `cwd` and reconnects the MCP declarations of the request | not offered | OpenCode verified · DSH source |
| `session/load` | replays the whole history: `user_message_chunk`, `agent_thought_chunk` (whole thought in one chunk), `agent_message_chunk`, each with `messageId`; no `stop`, no `usage_update`; response carries `configOptions` | not offered | replays through the adapter's synthetic `tool_call`s for historic tools | OpenCode verified · Pi source |
| `session/list` | newest first: `{ sessionId, cwd, title, updatedAt }`, filtered by `cwd` | `{ sessionId, cwd }` only — no title, no time | `{ sessionId, cwd, title, updatedAt }`, page size 50, numeric cursor, filtered by `cwd` (defaults to the last session's cwd) | verified · verified · source |
| `-32602` on resume | not observed | `unknown session: <id>` (gone) · `session is already active: <id>` (locked) · `session is not resumable: <id>` (read-only) · `session cwd does not match: <cwd>` / MCP config errors (retryable failure) — classified in `acp/transport/errors.rs` `classify_restore_error` | — | source |
| `session/close` | `{}`; the session stays listable | `{}`; the session stays listable and resumable | not offered | verified |
| `session/delete` | not offered | not offered | **removes the pi session file** — deliberately unused | source |
| graceful exit | — | up to 5 s of its own teardown after `session/close` (`KILL_GRACE` in `acp/transport/process.rs`) | — | source |

## Host-path runs

The webview's path through the sidecar (`scripts/probe/agent-host.ts`: new session, controls, a one-word reply, a dropped text attachment, a shell command, permission cards answered like a click) passes against DSH 0.1.5-rc.2 (`reasoning_effort` current `""`, `usage_update { used: 8000, size: 300000 }`, no commands) and pi-acp 0.0.33 / pi 0.86.0 (modes hidden, `thought_level` current `medium`, 15 commands, no usage).

`scripts/probe/opencode-host.ts` passes against OpenCode 1.18.15: mode and effort switching, per-turn usage, a two-file write, and `session/list` import on a fresh store (turns replayed, the record sealed, re-listing marks it imported, a follow-up recalls the imported context). The write's permission cards arrive as `Edit a.txt` / `Edit b.txt` with `allow_once / allow_always / reject_once`; each write row ends with two contents, the receipt text and the synthesized all-add diff (`diffStat { add: 1, del: 0 }`). When the provider's default route fails, OpenCode retries silently, so a first prompt that never finishes points at the provider, not the host.

## Client MCP servers and shared files (2026-09-30)

`pnpm probe <agent> --mcp` passes one stdio server (`scripts/lib/mcp-marker.mjs`, which appends every method it receives to a marker file) in `session/new` and waits; no prompt is sent, so no model call is spent. Every agent below launched the server and sent `initialize` + `tools/list` before or right after the response, except Pi.

| Agent | Version | `mcpCapabilities` | stdio server launched | Grade |
|---|---|---|---|---|
| Grok | 1.0.18 | http, sse | yes | verified |
| Devin | 3000.11.3 | http, sse | yes (after `--import-local`) | verified |
| Kimi | 0.41.0 | http, sse | yes | verified |
| Codex | codex-acp 1.13.0 | **http only** | yes | verified |
| Claude | claude-agent-acp 0.83.0 | http, sse | yes | verified |
| OpenCode | 1.18.15 | http, sse | yes | verified |
| DSH | deepseek-harness-acp 0.0.1 | http | yes | verified |
| Pi | pi-acp 0.0.33 | none | **no** (the list is ignored) | verified |
| Acpira (built-in) | acpira 1.10.2 (2026-10-14) | http | yes | verified |

`tools/list_changed` (2026-10-26, `pnpm probe <agent> --list-changed`, no prompt): the marker server adds a tool and sends the notification 2 s after the first `tools/list`; the probe waits 10 s for a second `tools/list`.

| Agent | Version | Lists again at once | Grade |
|---|---|---|---|
| Claude | claude-agent-acp 0.93.0 | yes | verified |
| OpenCode | 1.18.15 | yes | verified |
| DSH | deepseek-harness-acp 0.0.1 | yes | verified |
| Codex | codex-acp 2.2.2 | no (next turn unverified) | verified |
| Grok | 1.0.62 | no (next turn unverified) | verified |
| Kimi | 2.2.0 | no (next turn unverified) | verified |
| Devin | 3000.11.205 | no `tools/list` before a prompt | verified |
| Acpira (built-in) | acpira 1.11.0 | no, at its next turn by design | verified (wire), source |
| Antigravity | agy 1.5.9 (`agy acp`) | unchecked | unverified |
| Pi | pi-acp 0.0.34 | server not launched | verified |

Session tools (2026-10-16): with the relay env every agent that launches the server above is offered `search_sessions` / `read_session` (`host-architecture.md`, session links); Pi, which launches none, has no way to read another session yet. Unverified on every real CLI: whether the model finds the tools from a pasted link (Claude Code defers them behind ToolSearch, the server instructions name them), whether it reads the outline first, how the answers sit against Claude Code's MCP output warning, and whether Claude or Codex ask before the first call. The row namings are those recorded for `show_image`, not observed for these tools.

Shared skills and prompts (the Shared tab's wiring, `agent_ext.rs` `AgentExt.shared`):

- Grok 1.0.18's embedded docs: skills are scanned from `.agents/skills` at each tier (user and project) and deduplicated by name, and gitignore does not apply to skill roots; its global rules file is `~/.grok/AGENTS.md` (source).
- Kimi 0.41.0 reads `~/.agents/skills` and `.agents/skills` (source).
- Claude Code reads no `.agents/skills` at either level, so it gets per-skill symlinks; from 2.1.277 it reads a directory's `AGENTS.md` only when that directory has no `CLAUDE.md`, hence the `@AGENTS.md` import offered for a project `CLAUDE.md` (source).
- DSH reads `$DSH_HOME/AGENTS.md` (default `~/.dsh/AGENTS.md`) as its global instruction file (`dsh-agent-instructions`, source). Pi's is `~/.pi/agent/AGENTS.md` (source).
- No agent reads `~/.agents/AGENTS.md` natively; each global instruction file is linked (Claude: imported) to it.

Project `.agents/skills`, verified 2026-10-01: a temp git project with a marker skill `zz-acpira-probe` in `.agents/skills`, then `pnpm probe <agent> --wait 6000` without a prompt, checking `available_commands_update` (or Pi's `startupInfo`) for the marker.

| Agent | Version | Project `.agents/skills` | Grade |
|---|---|---|---|
| Grok | 1.0.18 | seen | verified |
| Devin | 3000.11.3 | seen (with `--import-local`) | verified |
| Kimi | 0.41.0 | seen | verified |
| Codex | codex-acp 1.13.0 | seen | verified |
| Claude | claude-agent-acp 0.83.0 | **not seen** (nor `~/.agents/skills`) | verified |
| OpenCode | 1.18.15 | seen | verified |
| Pi | pi 0.86.0, pi-acp 0.0.33 | **not seen in an untrusted project**; `~/.agents/skills` is loaded | verified |
| DSH | dsh 0.1.5-rc.2 | no commands advertised, so not observable; `dsh-skill-filesystem` reads `.agents/skills`, `.dsh/skills`, `~/.dsh/skills`, `~/.agents/skills` | source |

Project `.mcp.json`, verified 2026-10-01: a temp git project whose `.mcp.json` declares the marker server, then `pnpm probe <agent> --wait 10000` without a prompt and without `--mcp`.

| Agent | Version | Launched the `.mcp.json` server | Grade |
|---|---|---|---|
| Claude | claude-agent-acp 0.83.0 | yes (`initialize`, `tools/list`), no approval prompt | verified |
| Devin | 3000.11.3 (`--import-local`) | yes (`initialize`) | verified |
| Grok | 1.0.18 | no; its docs load `.mcp.json` only until the Claude import prompt was answered, which it was on the probing machine | verified / source |
| Kimi | 0.41.0 | no | verified |
| Codex | codex-acp 1.13.0 | no | verified |
| OpenCode | 1.18.15 | no | verified |

The Shared tab therefore keeps project servers in `.mcp.json` and sends them over ACP to every agent except Claude and Devin. Whether Claude / Devin honour a `"disabled": true` entry in `.mcp.json` is unverified.

Pi's project trust (pi 0.86.0 `core/trust-manager.js`, `core/project-trust.js`, source): project resources, `.agents/skills` included, load only when `<agent dir>/trust.json` (`PI_CODING_AGENT_DIR`, default `~/.pi/agent`) maps the project or its nearest listed ancestor to `true`, or `settings.json` has `defaultProjectTrust: "always"`. RPC mode (what pi-acp runs) never asks, so an untrusted project silently goes without its skills. Context files such as `AGENTS.md` load regardless. The store is written sorted and pretty under a `trust.json.lock` directory (proper-lockfile, 10 s stale); the Shared tab's "Trust this project" writes the same entry the same way.

## Google Antigravity (`agy acp`, agy 1.5.9)

The Antigravity CLI's ACP mode, the server antigravity.google documents for ACP clients ("Other editors (ACP)"). It replaced Google's separate `agy_acp_server` package (ACP Registry `antigravity-acp`, a Python wrapper of the Antigravity SDK), which offers non-Gemini models only to an allowlist of `clientInfo.name` values. "verified" rows come from raw wire runs on macOS arm64 (handshakes, plus prompts on Claude Sonnet 5.5 and on Gemini models with an exhausted quota).

| Fact | agy 1.5.9 | Grade |
|---|---|---|
| install | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` (`~/.local/bin/agy`), Windows `irm https://antigravity.google/cli/install.ps1 \| iex` (`%LOCALAPPDATA%\agy\bin`); Homebrew also ships `agy` | docs; Windows unverified |
| `initialize` | `agentInfo { name: Antigravity ACP Server, version: 1.5.9 }`; `loadSession`, `promptCapabilities { image, embeddedContext }`, `sessionCapabilities { resume, close, load, list, additionalDirectories }`, `auth.logout`, `_meta.antigravity { tier, systemPrompt.append }` | verified |
| `authMethods` | `oauth-personal`, `oauth-business`, `gemini-api-key`, `agent-platform`, `terminal-login` (`type: terminal`, args `--login`) | verified |
| login store | macOS keychain `gemini` / `antigravity`, shared with the interactive CLI; `--gemini-dir` moves config and conversations but not the login. With `SSH_CONNECTION`, `SSH_CLIENT` or `SSH_TTY` set the keychain is left alone and the login is `<gemini dir>/antigravity-cli/antigravity-oauth-token` (`{ token, auth_method, id_token_email }`); `--login` then prints the link and takes the pasted authorization code. `ANTIGRAVITY_GEMINI_DIR` does not move the store | verified |
| quota | Not over ACP. `agy -p /usage --output-format json` answers without an agent turn or a conversation (`usage` all zero): `command.data.groups[].buckets[]` `{ id, window, remaining_fraction, reset_time }`, two groups (Gemini; Claude and GPT) with a `5h` and a `weekly` bucket each. Print mode has no `--gemini-dir`: `HOME` moves its store. Signed out it waits 60 s on a sign-in prompt, then answers `status: ERROR`. Each run leaves a log file unless `--log-file` says otherwise. A plain bearer call to `v1internal:retrieveUserQuotaSummary` is refused (403) | verified |
| controls | `configOptions` `model` (families: Gemini 4 Carbon / Argon / Hydrogen, Gemini 3.8 Flash, Claude Opus 5.5, Claude Sonnet 5.5, gpt-oss-120b, orchestrators), `thought_level` (low / medium / high), `mode` (default / accept-edits / auto / plan); the legacy `models` list keeps one id per family and level | verified |
| prompt | the prompt is echoed as `user_message_chunk`; Claude's result carries `usage`; a trivial Claude turn reported ~17.4k input tokens | verified |
| failed turn | `end_turn` with `\n⚠ <text>\n` as the last chunk (quota exhausted on the Gemini bucket) | verified |
| restore | `session/resume` keeps the session without replay; `session/load` replays; an unknown id fails resume with `-32603 Failed to read session …` while load "succeeds" empty; `session/list` lists sessions with title and `updatedAt` | verified |
| skills / commands | `available_commands_update` lists built-ins (`/goal /compact /schedule /browser /plan …`) plus skills from `~/.gemini/config/skills` and the project's `.agents/skills` | verified |
| client MCP servers | launches a stdio server from `session/new` (`initialize`, `tools/list`, `tools/call`); a call is a `tool_call` with `name` `mcp_<server>_<tool>`, title `Run <name>`, kind `other` and `rawInput` = the arguments plus the model's `toolSummary`; the `completed` update carries no result | verified |
| permission options | `allow` (allow_once "Allow") / `deny` (reject_once "Deny"), for an MCP call and for `run_command` | verified |
| background command | `run_command` (`rawInput` `CommandLine`, `WaitMsBeforeAsync`) stays `in_progress` and the prompt answers `end_turn`. When the command exits the CLI wakes the model and stores its reply, but sends nothing over ACP. `session/list` `updatedAt` moves at the exit and again at the reply; `session/load`, on the live process too, replays the row as `completed` with its receipt (`rawOutput`, `content`) and then the reply, and keeps the picked model and mode. 1.5.12 streams the exit (`tool_call_update`) and the woken run live, permission requests included, and a load restarts that stream. The engine shows the streamed run and reads replays only for a process that streams nothing (`late_reply.rs`), checked through the sidecar | verified (1.5.12: raw wire and sidecar), agy 1.5.9 bug |
| usage | `usage_update { used, size: 1048576 }` during the turn | verified |
| steering | 1.5.12: no `_session/steering`; a mid-turn `session/prompt` steers. The running prompt answers `end_turn` at once, the new one owns the rest of the turn; refused while a permission / question card waits. The host steers this way (`vendors/antigravity.rs`) | verified (`scripts/probe/steering.ts --via-prompt`, `steering-host.ts`) |
| orchestrators | 1.5.16: `Orchestrator (Neon / Carbon / Argon)` models run a planning and an execution model in one session; `exit_plan_mode` hands the plan over, `enter_plan_mode` hands back. The host draws each stretch as a sidekick relay round (`agent-quirks-antigravity.md`) | verified (raw wire and sidecar, `scripts/probe/orchestrator-host.ts`); `enter_plan_mode` from the binary only |

## Factory Droid and Hermes Agent (droid 1.6.0, hermes-agent 0.22.5)

Both speak ACP natively. Droid runs as `droid exec --output-format acp`, the command Factory's docs give. The ACP Registry entry uses `acp-daemon` instead, which left its process running for a while after the parent exited, so the built-in entry does not use it. The Factory desktop app bundles a `droid` (`/Applications/Factory.app/Contents/Resources/bin/droid`), which is one of the candidates. Hermes runs as `hermes acp`, from the launcher its installer writes to `~/.local/bin`. Rows marked verified come from `pnpm probe` and real turns through `scripts/probe/agent-host.ts` and `restore-host.ts`.

| Fact | Droid | Hermes Agent | Grade |
|---|---|---|---|
| `agentInfo` | `@factory/cli` 1.6.0, title "Factory Droid" | `hermes-agent` 0.22.5 | verified |
| `loadSession` / `sessionCapabilities` | true / `list resume close fork`; `auth.logout` | true / `list resume fork` | verified |
| `promptCapabilities` | image + embeddedContext | image only | verified |
| client MCP servers | `mcpCapabilities` `http`, `sse`; launches a stdio server from `session/new` (`initialize`, `tools/list`) | no `mcpCapabilities`; launches a stdio server the same way | verified |
| `authMethods` | `device-pairing` (a pairing code in the browser), `factory-api-key` (`FACTORY_API_KEY`); none `type: terminal` | `custom` (the credentials already configured), `hermes-setup` (`type: terminal`, args `--setup`) | verified (shape); the flows are unverified |
| modes | `normal` "Auto (Off)" (asks before edits), `spec` (read only), `auto-low`, `auto-medium`, `auto-high` (approves everything), mirrored by an `autonomy_level` select (`category: mode`); the current mode comes from the user's settings | `default`, `accept_edits`, `dont_ask` | verified |
| model controls | `model` select (Factory-routed models), `reasoning_effort` (`thought_level`) | no configOptions; the legacy `models` field only, ids `custom:<provider>:<model>` with "Provider: <name>" as the description; `transport/legacy_models.rs` presents it as a model select switched through `session/set_model` | verified |
| `available_commands_update` | after the response: the discovered skills (`~/.agents/skills` among them) and built-ins | after the response: `/help /model /tools /context /reset /compress /steer /queue /usage /status /version /title /undo /retry` | verified |
| `session/new` extras | none | `_meta.hermes.sessionProvenance` (root / parent ids, compression depth) | verified |
| steering | 1.27.0 advertises `agentCapabilities._meta.factory.promptWhileRunning`; a concurrent `session/prompt` joins the running batch | no advertised steering capability | Droid handshake verified, batch semantics from adapter source and fake-agent tests |
| teardown | exits when stdin closes; no orphan | exits on SIGTERM; no orphan | verified |
| skills | `~/.factory/skills`, `~/.agents/skills`, `.factory/skills`, `.agents/skills` | user: `~/.hermes/skills` only, nested by category. Project `.hermes/skills` and `.agents/skills` load only once `hermes skills trust` lists the project (`config.yaml` `skills.trusted_project_dirs`). The Shared tab still counts the project scope as native | source |
| rules | `AGENTS.md` / `CLAUDE.md` from the cwd up to the git root, also in `.factory/` and `.agents/`; global `~/.factory/` and `~/.agents/`, so the shared prompt needs no link | `AGENTS.override.md` / `AGENTS.md`, `CLAUDE.md`, `.hermes.md` / `HERMES.md`, `.cursorrules`; the global `~/.hermes/SOUL.md` is an identity, so the shared prompt has no place there | source |
| own MCP config | `~/.factory/mcp.json`, `.factory/mcp.json` (`mcpServers`) | `config.yaml` `mcp_servers` (YAML, not read by the inventory) | source |
| permission options | `proceed_once` (allow_once), `proceed_always` (allow_always), `cancel` (reject_once) | `allow_once` and a deny only | verified |
| plan review | `spec` ends with a permission request whose `plan_document` the card links; rejecting it settles the turn | none | verified |
| login and allowance | not over ACP (droid 1.12.1 / 1.14.0). The login is `.factory/auth.v2.*` under `FACTORY_HOME_OVERRIDE` (else `~`), which moves every droid path; on macOS it is sealed with a login-keychain key, elsewhere with a keytar keyring key. No login subcommand: the interactive `droid` signs in. Allowance: `GET /api/billing/limits` (Standard 5-hour / weekly / monthly windows); plan: `factoryTier` of `GET /api/organization/managed-settings` | none | source; verified on macOS with the local login |
| usage | `usage_update` sends last-call context tokens as `used` and `getCompactionTokenLimitForModel` (250000 by default, Droid's auto-compaction threshold rather than the model's full window) as `size`, so `used` can exceed `size` before compaction; no `/compact` command or `compaction_update` over ACP v1 (1.14.0 / 1.30.0 source); manual compaction uses the native worker (1.28.0 / 1.30.0; `agent-quirks.md`) | `usage_update` with input / output / cached read | verified / source |
| images | `image` content is accepted, but its Read tool hands the model the text `[Image: image/png]` only | the vision tool gets no image bytes, so answers about the picture are guesses | verified |
| reply shape | plain message chunks | with `display.show_reasoning` (default) one extra chunk repeats the last reasoning in a `💭` fence plus the whole reply; tool titles are `<tool>: <preview>`, terminal results a Markdown list. `vendors/hermes.rs` drops the repeat and tidies the rows | verified |
| restore | `session/resume` keeps the history; no replay, no duplicates | `session/resume` replays the history like `session/load` (the engine treats it as a replay); resuming an unknown id silently starts a fresh session | verified |
| `session/list` | lists its sessions; import replays them | always empty: sessions with messages are stored with `source = 'local'` (`created_source = 'acp'`), while the ACP catalog filters on `source = 'acp'` (`acp_adapter/catalog.py`), which holds only empty shells. Native import has nothing to offer; the engine's own records are unaffected | verified, Hermes bug |

Open:

- Droid `device-pairing` and Hermes `custom` on a signed-out machine.
- A second Droid account signed in through the "+" terminal, and an EU-region login's API host.
- How a consult round behaves in Droid's `spec` mode.
- Whether Hermes's `accept_edits` / `dont_ask` skip its permission requests.
- Hermes `/steer` as a stand-in for `_session/steering`, which Hermes does not advertise.
- Windows: Hermes's `%LOCALAPPDATA%\hermes\bin` comes from its install docs, and neither CLI has run on Windows.

## Oh My Pi (omp 19.4.4)

omp runs as `omp acp` (its own server, not `pi-acp`) from the standalone binary `omp.sh/install` drops in `~/.local/bin`; its npm package's launcher needs bun. The same version handshakes identically on Linux x86_64 (found through the registry's lookup).

Probed but not built in, for lack of a usable personal sign-in:

- GitHub Copilot CLI 1.0.121: `copilot --acp` answers `session/new` with -32603 `403 unauthorized` on an account without Copilot, and works through `COPILOT_PROVIDER_*` (BYOK) without a GitHub login.
- CodeBuddy 2.189.0 (`codebuddy --acp`, `@tencent-ai/codebuddy-code`): auth methods `iOA`, `external`, `internal` (WeChat), `selfhosted`, none `type: terminal`; signed out, `session/new` → -32000 with data `{ category: auth }`. Sign-in is the interactive `codebuddy`, behind a phone check with a daily code limit.
- TRAE CLI 0.219.0 (`traecli acp serve`, public channel, a Codex fork): auth methods only `trae-tob-browser` / `trae-tob-pat`, and `traecli login` opens the enterprise sign-in; `--from-app` needs a signed-in TRAE App. Signed out, `session/new` → -32000 with no data. Advertises `_meta.steering` and `_meta.goal`.

| Fact | omp | Grade |
|---|---|---|
| `agentInfo` | `omp` 19.4.4 | verified |
| `loadSession` / `sessionCapabilities` | true / `list fork resume close` | verified |
| `promptCapabilities` | image + embeddedContext | verified |
| client MCP servers | `http`, `sse`; launches a stdio server from `session/new` (`initialize`, `tools/list`) | verified |
| `authMethods` | `agent` (the providers in `~/.omp`), plus `terminal` (`type: terminal`, args `--acp-terminal-auth`) once the client advertises `auth.terminal` | verified (shape) |
| signed out | `session/new` works with no provider; there is then no `model` option | verified |
| modes and controls | `default` / `plan`, mirrored by a `mode` select; `thinking` (`thought_level`), `model` (`<provider>/<id>`) | verified |
| `available_commands_update` | after `session/new`: built-ins plus skills as `/skill:<name>` | verified |
| steering | advertises `_meta.steering.supported`; a steered prompt joins the running turn | verified (`steering-host.ts`) |
| permissions | bash asks (`allow_once` / `allow_always` / `reject_once` / `reject_always`); writes and edits in `default` never ask | verified |
| plan review | `plan` writes the plan to `local://<slug>-plan.md` and its `propose` tool asks through a form `elicitation/create` (one `value` select: "Approve and execute" / "Refine plan"), shown as a question card; no `plan_document`. Refine keeps plan mode on and the agent proposes again in the same turn | verified |
| shell rows | every update repeats the whole `content`: a `$ <command>` echo, the output streamed so far and the same output trimmed; `vendors/omp.rs` keeps the output once | verified |
| images | the model reads an inline image (answered its colour) | verified |
| cancel | a stop during `sleep 30` ends the prompt `cancelled`; the next prompt is a turn of its own | verified |
| restore | `session/resume` keeps the history, no replay, no duplicates; `session/list` import replays sealed turns | verified |
| teardown | exits on SIGTERM (prints `omp --resume <id>` on stderr, exit 143); no orphan | verified |
| skills / rules | `~/.omp/agent/skills`, `.omp/skills`, `~/.agents/skills`, `.agents/skills`, `.claude/skills`; `AGENTS.md` / `CLAUDE.md` up to the repo root, `.agents/rules`, `~/.omp/agent/AGENTS.md` and `~/.agents/AGENTS.md`, so the shared prompt needs no link | source (omp 19.4.4 `discovery/`) |
| own MCP config | `~/.omp/agent/mcp.json`, `.omp/mcp.json`, `.mcp.json` | source |
| update feed | `build.stencil.so/api/products/omp/latest/<target>?channel=stable` (what `omp.sh/install` reads) | verified |

Open:

- omp in a consult round: `plan` is its read-only mode, but a review question there still ends in `propose`, whose approval goes back to the caller as a question; with nobody approving, a small model (DeepSeek V4.1 Flash) kept proposing for minutes.
- Windows: omp's `%LOCALAPPDATA%\omp` comes from its install script; omp has not run on Windows.

## FX (fx 0.0.18)

fx runs as `fx acp` from the standalone binary its [install script](https://fx.sh/setup.sh) drops in `~/.local/bin` (macOS and Linux, x86_64 and aarch64; no Windows build). Verified on macOS arm64 and Linux x86_64, including the musl engine on Alpine, through raw ACP and the sidecar with real turns on a custom OpenAI-compatible connection.

| Fact | fx | Grade |
|---|---|---|
| discovery | the coding agent and the JSON viewer both print a bare version; only the coding agent lists an `acp` command in `--help` | verified |
| `agentInfo` | `fx` 0.0.18 | verified |
| `loadSession` / `sessionCapabilities` | true / `list resume close systemPrompt` | verified |
| `promptCapabilities` | image + embeddedContext | verified |
| client MCP servers | `http` only, no `sse`; a stdio server starts on the first prompt, not at `session/new` | verified |
| client MCP limits | a stdio `command` must be absolute, HTTP must be HTTPS or loopback | source |
| `authMethods` | none | verified |
| signed out | `initialize` itself fails -32600 naming `fx login`; `is_auth` reads that text, so the notice offers the terminal login. `AI_GATEWAY_API_KEY` in the environment is enough for the handshake | verified |
| modes | `auto` / `ask` / `full-access`, with `_meta.fx.permissionMode` (`auto` / `ask` / `yolo`) and no `_meta.kind`; the engine classes them `auto_review` / `standard` / `full_access` | verified |
| mode behaviour | `auto` asks for neither shell nor writes; `ask` raises a card per change with allow once / allow this tool for the session / reject; `full-access` asks nothing | verified |
| controls | `provider` and `model`, both `category: model` with provider first (the engine drops the provider's category); a `mode` select mirroring the modes; `effort` where the connection offers it | verified |
| mode persistence | a pick is written to `~/.fx/settings.json` (`permission_mode`) and starts later sessions in any project; `FX_PERMISSION_MODE` overrides it for one process | verified |
| tool calls | `shell` is `execute` with a command and a `command_result`; `write_file` / `edit_file` are `edit` with path and content / old-new strings; edit results carry text but no diff. Reads, glob and grep map to `read` / `search` | verified |
| usage | the prompt response carries per-turn input / output / cache-read tokens; no `usage_update` or context snapshot was seen | verified |
| cancel / restore | stop settles `cancelled` and the next prompt works; `session/resume` keeps the native id without duplicate turns, and `session/list` import replays and marks the record imported | verified |
| `available_commands_update` | empty after `session/new` on this build, although the docs list `compact` | verified / source |
| steering | `agentCapabilities._meta.fx.steering`; a text-only `session/prompt` with `_meta.fx.steer: true` (≤64 KiB) joins the running turn. A live user chunk echoes the request id on delivery. A summoned FX can acknowledge guidance through `ask_agent` then, before the final reply. The RPC returns `absorbed`, `dropped`, or -32600 if the turn ended first. The main session queues undelivered text; a summoned session reports it to the caller | verified |
| sessions per process | one session and one running prompt per connection; an idle marked steer can run as an ordinary new turn | source / verified |
| skills / rules | `.fx/skills` and the `skills` of `.agents`, `.claude`, `.codex`, in the project and the home; `AGENTS.md` from the cwd up to the home (exclusive) and `~/.fx/AGENTS.md`, not `~/.agents/AGENTS.md`, so the shared prompt is linked | source |
| own MCP config | `~/.fx/mcp.json`, a project `.mcp.json` once approved | source |
| update feed | `releases.fx.sh/latest.txt` (`v0.0.18`); `fx upgrade` updates in place, and fx upgrades itself unless `FX_AUTO_UPGRADE=0` | verified (feed) / source |

Open:

- Vercel's own gateway / login flow remains unverified.

## Open items (not yet verified)

- Antigravity (`agy acp`): a permission card, an `ask_question` card, `terminal-login` through the Notice, `session/list` import, and Linux / Windows.
- Whether OpenCode deduplicates a skill seen both through `.agents/skills` and a `.claude/skills` link by real path (`OPENCODE_DISABLE_CLAUDE_CODE_SKILLS` would switch the Claude folders off); only Claude gets skill links today, so this matters only for project `.claude/skills` links.
- An agent actually calling a tool of a shared MCP server in a turn (needs a model call); only the launch and `tools/list` are verified.
- Shared-config links on Windows (junction / hard-link fallbacks).
- Permission request shapes on DSH and Pi (OpenCode's are verified above); what OpenCode's `always` actually scopes to.
- Whether OpenCode / DSH accept `_meta`-less `session/set_config_option` for the `mode` option while a turn runs.
- OpenCode's `question.asked` → `elicitation/create` bridge (the plan found no such path in the source): a structured question could hang a turn without a card.
- Pi `steer` / `follow_up` (in-flight instructions) and `session/fork` / `clone` / `get_tree` — none used yet; the host queue stands in.
- DSH image acceptance per model route after a model switch (the flag is computed once at initialize).
- Windows `.cmd` launch of `pi-acp` / `dsh` (npm shims) — `platform/command.rs` `spawn_spec` implements cross-spawn's escaping but has not run on a Windows machine.
- Codex `/$<name>` commands — the adapter publishes skill names like `$dig`; `/$dig` reaches Codex as plain text and how the app-server resolves it is unverified.
- Codex `collaboration_mode` (default/plan) renders as a generic select; plan-mode proposals do reach the host as linked `plan_document` + permission cards (verified via `--plan`), but there is no dedicated plan-mode UI.
- Codex read-only approval scope — `read-only` mode applies `workspaceWrite` with `$TMPDIR` / `/tmp` kept writable, so in-workspace and tmp writes pass without a card; only writes outside writable roots (or commands / network) raise `session/request_permission`.
- Codex image output — `view_image` carries the file as a `resource_link` (rendered via `save_image_file`, verified); whether any Codex tool emits inline `{ type: 'image' }` payloads (image generation) is unverified.
- `steering` (`_session/steering`, advertised as `InitializeResponse._meta.steering.supported`): the host steers every peer that advertises it (`vendors/steering.rs`, behind the `acpira.steerQueued` setting), today Claude, Codex and the built-in agent (`acpira agent`, 2026-10-14 from its source and tests only: it answers `injected`, honours `idleBehavior: promptRequired` like claude-agent-acp and never starts a turn of its own; `docs/dev/builtin-agent.md`). Verified 2026-09-29 with `scripts/probe/steering.ts` (raw wire) and `scripts/probe/steering-host.ts` (through the sidecar), claude-agent-acp 0.83.0 on Sonnet and codex-acp 1.13.0 on GPT-6 Astra: a mid-turn steer answers `injected` at once, the running `session/prompt` settles once (`end_turn`) and the reply after the steer follows it. Claude does not kill a running tool: a steer sent during `sleep 10` waited for it, then the next generation took the instruction (source, claude-agent-acp 0.78.0 / 0.83.0 `steer`: pushed into the SDK input at priority `now`, `later` while a permission / elicitation waits; the echo is dropped). Idle, claude-agent-acp honours `_meta.steering.idleBehavior: 'promptRequired'` (`{ outcome: 'promptRequired', reason: 'noRunningTurn' }`, nothing started); codex-acp ignores it and answers `startedNewTurn`, running a turn no host `session/prompt` owns. Codex brackets every turn, that one included, with root `session_info_update` `_meta.codex.threadStatus` `{ type: 'active' }` … `{ type: 'idle' }`, the idle one ahead of the prompt response; the host reads that bracket to avoid and absorb the race (`docs/dev/protocol-gotchas.md`, follow-up queue). Antigravity (`agy acp` 1.5.12) does not advertise it either but takes a mid-turn `session/prompt` as a steer, which the host uses (Antigravity table above). Not advertised over ACP (source): Devin 3000.11.3 (its method table has no steering; a second prompt answers "A turn is already running"), Kimi 0.41.0 (steering exists in its TUI only), pi-acp 0.0.33 (pi's RPC has `steer`, the adapter only sends `prompt` / `abort`).

## JetBrains AIR extensions (2026-09-23)

The host advertises `_meta.jetbrains.air = { version: 1, capabilities: ['nativeSubagentSessions', 'sessionFailure', 'asyncTasks'] }` at `initialize` (`nativeSubagentSessions` unless `AgentDef.subagents` is false).

| extension | Claude (claude-agent-acp 0.81.0) | Codex (codex-acp 1.13.0) | status |
|---|---|---|---|
| `sessionFailure` turn-ending error | `ANTHROPIC_BASE_URL=http://127.0.0.1:9`: `end_turn` response with `_meta.jetbrains.air.sessionFailure { category: 'service', severity: 'error', title: 'API Error: Connection refused …', actions: ['retry'] }`; the host settled the turn as `stop: 'error'` with `failureId` and `actions` | not reached: the dead-provider run was stopped while Codex was still retrying | Claude verified, Codex source |
| `sessionFailure` warnings | each reconnect attempt is a **new id** (`<session>:session-error:<epoch>:1` … `:10`, "Reconnecting to Claude, attempt N of 10."), so each is its own notice row per the spec | one id `<turnId>:error` with revisions 1 → 10+ ("Reconnecting... waiting for network"), which the host updates in place | wire verified; host rendering covered by fake-agent tests |
| `asyncTasks` | `scripts/probe/agent-host.ts claude --background` 14/14: a backgrounded Bash gets `async_task_spawned { taskType: 'shell', showInTranscript: false, canStop: true }`, then `async_task_progress` with `toolCallId` and `outputFilePath`; the row stayed running past `end_turn` and settled `completed` about 15 s later with no prompt in flight. The terminal edge arrives as `stopped` immediately followed (same millisecond) by `completed` — the adapter's documented correction of a best-effort level close — so the host lets `completed` / `failed` supersede `stopped` | `scripts/probe/agent-host.ts codex --background` 16/16: backgrounded `tool_call_update` then `async_task_spawned { taskType: 'shell', canStop: true, toolCallId }` (task id = the command item id), `completed` after the turn ended. Only a command that keeps its own shell running becomes a task: Codex detached one unprompted run itself (`(…) >/tmp/….log 2>&1 &`), which returned at once and produced no task | verified |
| `_session/async_task/stop` | stopped a `sleep 120` task: `stopped` state, row `cancelled`, the `sleep` process gone | same result | verified |
| goal (`_session/goal`) | capability at `_meta.jetbrains.air.goal` (claude-agent-acp 0.83.0 source; sent only to clients advertising AIR), actions `set` / `clear`; `_session/goal` runs as a steer, or as its own prompt when idle, so the host sends set and clear as `/goal …` prompts; snapshots carry `iterations` (stop-hook rounds) | codex-acp 1.13.0 (source): capability at the bare `_meta.goal`, actions `set` / `pause` / `resume` / `clear`, snapshots with `tokenBudget` / `tokensUsed` / `timeUsedSeconds`, republished on session new / load; codex-acp 2.x moves both to `_meta.jetbrains.air.goal`; `usageLimited` / `budgetLimited` map to `limited` | Codex verified 2026-10-18 (codex-acp 1.13.0 / 2.2.2, `scripts/probe/goal-host.ts`: set, automatic continuation, pause, resume, complete, clear); Claude set / clear seen live 2026-10-11; fake-agent dialects in `tests/engine/acp_session/goal.rs` |
| native subagents | `scripts/probe/subagents-host.ts claude` 13/13 on 0.81.0 (0.78/0.79 earlier): two `session` children completed by the agent, root spawn rows carry `subagentId`, persisted round trip | `scripts/probe/subagents-host.ts codex` 12/12: two parallel children, `session` visibility, own transcripts with their tool calls, none on the root turn, `controls.cancel: false`, states `completed` from the agent, persisted round trip. The root turn keeps the two spawn calls as generic `other` rows: nothing on the wire links them to the child nodes | verified |
| workflow agents (Claude ultracode) | `scripts/probe/workflow-host.ts` 6/6 on claude-agent-acp 0.83.0 / Claude Code 2.1.284 (2026-10-03, opus · low): with `CLAUDE_CODE_WORKFLOWS=1` and `emitRawSDKMessages` the `Workflow` task is one `taskType: 'workflow'` async task plus raw `task_progress` frames; two receipt nodes outlived `end_turn` and completed with their results, the Workflow row stayed the task row | `scripts/probe/workflow-host.ts --agent codex` on codex-acp 1.13.0 (2026-10-03, gpt-6-astra · `ultra`): ultra's automatic delegation is Codex's own subagent spawn, two `session` children completed with their results through the regular native-subagent path, nothing workflow-specific needed | verified |

Open: whether a burst of Claude reconnect warnings (ten rows, one per attempt) needs visual grouping; the payload gives no shared incident id to group by, and the spec forbids deduplicating by text.
