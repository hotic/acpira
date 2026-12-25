# Plugins

The plugin system's design contract: the engine (`rust/crates/acpira-host/src/plugins/`) and the hand-written `plugin_guide` text (`plugins/guide.rs`) both follow it. Status: draft, pending the repository owner's sign-off.

A plugin is a folder `~/.acpira/plugins/<id>/` with one `plugin.json`. Nothing in it runs until the user confirms it, and a confirmed version is frozen.

## Kernel and plugins

- The kernel (sessions, storage, push bus, permission cards, hook runner, plugin host, Acpira's MCP server, the built-in agent's loop) is never a plugin and has no switch: a broken plugin must never take away the means to repair it.
- Built-in plugins only describe what the engine has; not frozen.
- User plugins come only from `~/.acpira/plugins/`: cloning a repository must never add code that runs.

## Threat model

- Guarded against: loading a half-written plugin; a change taking effect unnoticed; a model on the documented path enabling a plugin without the user; a broken plugin leaving no way back.
- Not guarded against: a same-user process forging `state.json` or a snapshot (as it could `~/.zshrc`); the digest proves integrity, not consent. The built-in agent's file tools ask before touching plugin state (`permission.rs` `Guard`); its shell is not covered.
- A plugin runs with the user's rights.

## Layout

- Folder map: `plugins/store.rs`. Only frozen read-only copies under `.versions/<id>/<hash>/` are ever loaded; `.sdk/` is not a valid id, so never read as a plugin.
- `state.json` is the single source of truth, written under its lock; unknown fields survive a write (an older engine loses nothing). It keeps its last change, so a crash before the `changes.jsonl` append is repaired on the next start or commit.
- Other engines learn of changes via the bus `touch` or config poll, never by watching the source.
- `.blobs/` hard-links `node_modules` into snapshots on Unix only (on Windows the read-only flag is the file's, so they copy).

## Manifest

- Fields: `plugins/manifest.rs` (parser and static check in `manifest/validate.rs`). A `package.json` is read only for dependencies.
- `id` = folder name, capped (`NAME_MAX`) so `mcp__acpira__<id>_<tool>` fits 64-char tool names; no `_`, so `<id>_<name>` is unique.
- An unknown `schema` skips the plugin; unknown keys elsewhere are reported and ignored.

## Contributions

- `tools`: changes emit `tools/list_changed`; CLIs that do not re-list pick them up next session (`agent-quirks.md`).
- `mcp`: appended after shared servers on new local sessions (shared entries win clashes). Skipped on SSH sessions.
- `hooks`: chained after `.agents/hooks.json` (`HooksConfig.chained`), even when absent. Runs in the frozen copy with project `cwd` / `ACPIRA_PROJECT_DIR`; only the project's `watch` / `rounds` count. Skipped on SSH sessions.
- `theme`: exclusive (`state.json` `skin`; absent = last committed, `""` = none), dropped in safe mode; page drops stale generations.
  - Tokens live on `.acp-shell.acp-shell[data-skin]` to beat `palette.css` auto-derivation; `styles/skin.css` derives the rest from seeds, never `--vscode-*`. Glass tiers are page CSS.
- `style`: every plugin's sheet layers after the skin; detail rules (rows by state) belong here.
- `prompts`: read at session start only (mid-session changes break prompt cache). Skills reach external agents as a `<plugin-skills>` block, never linked into CLI folders.
- `providers`: literal keys refused (use vault or `keyEnv`); fast-model pick reads only user providers.
- `agent`: `agents.json` wins clashes; built-in ids reserved. Missing CLIs pass check. `mark` is path data only (`acpira-shared/src/providers.rs` `mark_paths`).
- `agent.builtin` (`acpira-agent/src/profile.rs`): agent and static check load profiles identically; tool allowlist is fixed per session for prompt cache. `runtime.scope: "agent"` scopes hooks only, not events.

## Commands

- After the agent's own (agent wins clashes), expanded before `prompt`.
- `button` is a native composer chip (`plugins/CommandButtons.tsx`), working in every host. No-draft buttons (`CommandDef::takes_draft`) send `/name` alone and preserve typed text.
- `menu` picks persist per session (`PluginState::menus`), so menus never wait on a runtime; hooks read `menus`, stored before `menu` hears a pick.
- `draft` + `menu` splits the chip.
- Stale `draft` results are dropped if text changed, or parked if the composer unmounted. Steering a queued plugin `/name` sends immediately (`queue.rs`).

## Script tools

- The timeout stays inside the 50 s answer every non-Claude client gets. Every call re-checks committed / enabled / not safe mode, refusing calls in the seconds before a client re-lists. On SSH sessions the tool runs locally and only learns the remote path.
- In the built-in agent a plugin tool is an ordinary MCP tool (asks unless `readOnly`, in Plan mode too); only the engine's own tools are exempt (`acpira-shared/src/host_tools.rs`).

## Runtime

- One process per enabled plugin, ndjson JSON-RPC 2.0; exits on stdin EOF. Events queue per process and drop with a count when full.
- `initialize` may narrow manifest hooks, never widen. Failed/late calls count as no opinion; repeated failures pause the plugin.
- Within one engine a new plugin initializes before the old one stops. Failed starts keep the old version. Disabled plugins stay stopped. Dependency changes restart the process. A plugin that answers initialize after a bind error must retry the listener itself. Machine-engine upgrades stop resident plugins before giving up the endpoint, including plugins that supplied hooks to unfinished turns.
- **SDK** (`sdk.rs`): Node/Python freeze their copy; TypeScript compiles against the engine's `@acpira/plugin`, so wire changes stay backward compatible.
- `migrate` (skipped on first install) and `activate` run before `initialize` answers; concurrent engines serialize migration via `storage/swap`. Dynamic-check `probe` runs neither.

## Building

- `plugins/build.rs` compiles TypeScript with oxc after the freeze and before the card: transforms only, types stripped not checked, no plugin code runs.
- No bundler for the runtime: one `.mjs` per module, Node's own resolution; resolution never leaves the plugin folder.
- An interface piece becomes one self-contained HTML document; React and `@acpira/plugin-ui` are sent in by the page (the webview build's `plugin-ui` bundle), so plugin code still never runs in the page.

## Dependencies

- The engine never runs an npm install; `node_modules` is frozen with the plugin, links refused (pnpm needs `node-linker=hoisted`). Python packages are not frozen (`.venv` is full of links); they live in the data folder.
- Confirming refuses an unmet hard dependency; one switched off later leaves dependants running, shown unmet. A ring is refused inside the commit against the shared state (`PluginStore::guard`), so two engines cannot each close half of one.
- `plugin/call` reaches only plugins the caller declared. `acpira plugin vendor` copies, never links: a dependency's update arrives only when vendored again.

## Schedules

- Run inside an engine, never an OS scheduler.
- `schedules.json` under its lock makes one run per occurrence across engines; a claim holds `running_until` and a token, so a dead engine's run is not retried early and outcomes are written only under the claim (`plugins/schedule.rs`).
- A run cut short by its plugin stopping or changing version is no failure.
- `schedules/set` (`runtime.dynamicSchedules`): memory only, per snapshot. A record goes only when a list drops its id, not by absence: catch-up survives a restart.

## Events

- Live only, from the engine owning the session; an SSH host's list entry raises a bare `turn.ended` and `session.attention` here (`session_manager/hosts/events.rs`). `text.delta` / `thought.delta` only by exact name, never through `*`. `permission.asked` fires before any gate, yolo or card decides.

## Session API

- `session_manager/plugin_api.rs`: a pending `ui/ask` holds no other request; its card names the plugin, unseen by the agent.
- `session/act` uses the plugin's own viewer, never moving a window's selection. Permission answers, plugin / account / settings messages and full-access modes are refused.
- `session/start`: one cursor per call (shared cursors overwrite empty sessions); picks skip `pick_config`, keeping user last picks untouched while inheriting them (full access included).
- `ui/composer` accepts optional `attachments`; targeting a `session` off-screen parks text and attachments in `DRAFTS` (`useComposerDraft.ts`) so `ui/open` restores them without a race. `ui/open` navigates only the focused page (`HostMsg::PluginOpen`).

## Workspace rows and hosted views

- `plugins/surfaces.rs`, `session_manager/plugin_views.rs`, `packages/ui/plugins/WorkspaceRows.tsx`, `PluginViewGate.tsx`: memory-only, scoped to the publishing plugin's active snapshot, cleared on crash / upgrade / disable / safe mode (same lifecycle as `accounts/set`).
- `rows/set` (`HostMsg::PluginRows`): replaces a plugin's workspace row groups (local or `ssh://alias/path`, normalized to match `SessionList` project keys; unregistered desktop projects stay hidden). Caps and lead validation: `plugins/surfaces.rs`; the `ROW_ICONS` whitelist is pinned by `test/pluginRowIcons.test.ts`, and avatar sources stay within the webview CSP (never SVG or other schemes). Clicking opens `plugin:<plugin>:<view>` or calls `rows.open` `{ id, folder }`.
- `view/set` / `view/delete`: virtual sessions `plugin:<plugin>:<id>` (`is_session_id` refuses `:`, so they never touch `sessions.db` or disk). Strips `AgentTurn.plugin_cards` and builds `ViewParts` so `BridgeCore`/`SentViews` streams `HostMsg::SessionPatch` deltas identically to real sessions. Supports read-only `gate` (`view.action`) or interactive `composer.enabled` (`Send` -> `view.send`, `Stop` -> `view.stop`; all other session mutations ignored), plus refcounted `view.open` / `view.close` lifecycle calls.

## Accounts

- `accounts/set` (`accounts/plugin_accounts.rs`): memory only, replaced whole, gone with its process; agents with an account layer only. Ids `plugin:<plugin>:<id>` never meet saved uuids.
- `env`: no loader variables, no relative or shared store (`AccountProvider::plugin_env_error`; a Droid key needs a home). A changed `env` reopens warm processes and its sessions (`credential_rotated`).
- An unlisted one never runs on the CLI's unmanaged login (`AccountManager::unavailable`). Once its plugin is settled (or gone), `replacement` moves a session off a vanished plugin account to another of that plugin or a remaining saved/default one. Quota auto-switch from a plugin account stays within that plugin (a leased account never silently spends the user's own login); an exhausted saved login may overflow onto a plugin account of the same agent.

## Relays

- `relays/set` / `relays/status` (`acpira-gateway/src/relays.rs`, `RelayHost`): memory-only per snapshot (`Relays::Off` wins, tokens stripped from `GatewayStatus`); same-preset changes hot-swap in place, cross-preset restarts inherit `GatewayEngine::plugin_relays`.

## Hooks

- External CLI tools reach `permission`, not MCP `tool.before/after` (`acp/session/plugin_hooks.rs`). Chained hooks see prior changes; permission can deny or force a card, never approve.
- Plugin `prompt` follows workspace `beforePrompt`; redirects cannot redirect again. `session.mcp` hides the engine server. `agent.launch` hides account variables and precludes warm reuse.
- `transcript` splits/retypes sealed root replies and thoughts, preserving words. Replay skips it; elicitation alone does not seal a thought (`reclassify.rs`).
- `model/decide`: state and 1–32 questions, no endpoint or key. Off sends nothing. Enabling the owner’s decision model enables rules and skill suggestions unless `allowHooks` or `skillRouting.enabled` is explicitly false. After-turn rules receive audited metadata only.

## Built-in agent hooks

- `acpira-agent/src/plugin_hooks.rs`, asked once per turn which are declared. Answer fields replace the payload's, `block` stops the chain; nothing goes to the session log.
- A tool left out by `tools` does not run even if called. `context` changes defeat the prompt cache from the changed point, and a rebuilt item loses signed thinking and images.
- The MCP server's `tool.before` / `tool.after` skip built-in agent sessions (their hooks see those calls).

## Interface

- Pieces mount in `UI_SLOTS` (`acpira-shared`); empty pushes and safe mode clear them.
- Frames run in `<iframe sandbox="allow-scripts">` (opaque origin `null`): desktop loads `/plugin-frame.html` (`document.open` keeps no-network + `acpira` in WKWebView); other hosts use nonce-stamped `srcdoc` (`plugins/pluginFrameDoc.ts`).
- `App.tsx` ignores child-frame messages so pieces cannot spoof `pluginUi`. The bridge accepts only registered `null`-origin frames; outlines carry counts only, never text/paths/commands.
- Page-held documents (backdrop, thumbnails) may be unconfirmed, so they cannot call methods or hear `ui/post`. Thumbnails render 2D.
- The sandbox isolates page state from a piece, not the host from the plugin.
- Only the matching frame and snapshot get the staged File. Never stage a commit preview, which would silently show today's file.
- Frame and page isolate drags and keys. `drop` overlays catch held rows (`plugins/SessionDrop.tsx` + `heldSession.ts`, avoiding `dataTransfer.types` in WKWebView). Forwarded keys replay only `FRAME_SHORTCUTS` (`pluginSlots.ts`), never send/steer/mode keys.
- `composer.above` is pointer-events-none and joins dock clearance.
- Theme `css` / `style` target `STYLE_HOOKS` only (`test/pluginStyleHooks.test.ts`).

## Activation

- `source → freeze → static check → user confirms → dynamic check → commit`, bound to one hash; edits after freeze need a new activation. Freeze refuses symlinks and re-verifies hashes on load.
- Confirmation happens only in host UI (plugin page or `plugin_activate` card). `acpira plugin propose` never enables a plugin. `reloadPlugin` (user gesture) and `plugin/reload` re-freeze and run both checks, keeping rollback.
- Cards live on `AgentTurn.pluginCards` (not a new block kind, preserving older / mobile decoders) and read live state from `PluginsView`. Rendered after a reply settles (`Turns.tsx`); `PluginCard.after` names the offering row.
- Skin reveal (`plugins/skin.ts`) runs only for local clicks; WebKitGTK skips View Transitions (UI-process crashes).
- `plugin_activate` returns once shown; dynamic checks run plugin code only after confirmation. Failed checks return verbatim output (static inline; dynamic queued to the offering session with stderr tail).
- Removal keeps snapshots and data; leftovers (`store::leftovers`) under a day old survive pending cards (re-frozen once if cleaned).

## Provenance

- Card confirmation takes session, agent and model from the relay grant of the calling MCP entry (`host_mcp.rs`), never from the caller.
- The card names what a program runs (a manifest `check` counts). Tools an applied plugin adds reach the agent through `tools/list_changed` only.

## Safe mode

- `safeMode` in `state.json`: every engine unloads the user's plugins at once, surviving restarts. Built-in plugins are unaffected.
- A stored switch, not a flag, so the persistent engine's socket does not depend on it and a shell reconnects to the engine it had. `--safe-mode` / `ACPIRA_SAFE_MODE=1` serve an engine whose plugin host cannot start.
- Every way in sits outside the plugin page (a broken theme may cover it) and runs `acpira safe-mode`, working while the engine is stuck.

## Telling the model

- The MCP server instructions name the plugins folder from `HubOp::Features`. How to write a plugin reaches every agent only through them and `plugin_guide`. Only the built-in agent gets the engine's `skill-creator` (safe mode too): other CLIs ship their own.
