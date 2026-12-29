# Acpira

A chat shell for VS Code / Cursor, IntelliJ, desktop and mobile that drives official agent CLIs (`grok`, `devin`, `kimi`, Codex, Claude, OpenCode, `agy`, or any ACP CLI) over [ACP](https://agentclientprotocol.com) (JSON-RPC over stdio). The shell owns UI, sessions, permissions, accounts and context budget; model calls and execution stay in the CLIs.

## Working rules

- Scope checks to the change: iterate narrowly (`swift test --filter`, `:app:compileDebugKotlin`, `pnpm check --changed --fast`), then run `pnpm check --changed` once to finish (parallel across areas; `--print` / `--serial`; never `--rerun-tasks`, `clean`, or extra `DerivedData*`). Reserve full workspace runs (`pnpm test`, `cargo test --workspace`, workspace clippy) for release validation unless asked; check visual changes in `pnpm harness` or LAB when a browser is available, else say they were not.
- Keep going while the next step needs no decision. Stop and ask before: deleting files this task did not create, force-pushing or rewriting history, deleting/rewriting data outside the repo (`~/.acpira`, CLI stores), or sending real prompts to a CLI (probe scripts, evals — they spend model calls).
- Read the area's doc from the table below before changing it; recorded wire behaviour outranks the ACP spec and memory of it.
- For fixes or behavior changes, trace sibling shells and ACP adapters and fix the same bug there too unless scoped to one; report parity, gaps or N/A.
- For extra UI polish or aesthetic audit hits, ask first or show A/B; keep production on A unless B is approved.
- `docs/dev/` is published and records only what source cannot: observed CLI wire behaviour (with version), cross-file invariants, non-obvious why, traps, open questions. Typical changes add nothing; never restate code or UI appearance, edit in place. Local scratch goes in untracked `docs/`; long work uses `docs/TASKS.md`.
- Close a run that changed files with: any decision still needed first, what changed, commands actually run, and what was left unverified (and why).

## Commands & traps

- Builds cap each source definition at 1000 lines. Native builds also need Node.js and `pnpm install`; `pnpm check:source-units` scans the worktree.
- Scripts live in `package.json` (`pnpm build`, `pnpm typecheck`, `pnpm check`, `pnpm test`, `pnpm harness`, `pnpm probe`, `pnpm package`, `pnpm install:local`).
- Golden normalize/diff fixtures (`test/fixtures/engine-*.json`): update after an intended change with `ACPIRA_UPDATE_FIXTURES=1 cargo test golden` in `rust/`.
- After tests that spawn `test/fake-agent.ts`, verify no orphans remain (`ps -eo pid,ppid,command | awk '$2==1 && /fake-agent/'`).
- `pnpm probe <agent> <prompt>`, `scripts/probe/*-host.ts` and real `scripts/eval/` runs spend model calls.

## Architecture invariants

See `test/repo-rules.test.ts`, `test/docs-rules.test.ts`, `test/architecture-layers.test.ts` and `test/file-size.test.ts`. Remaining:

- Engine behaviour lives in `rust/` (`HostRuntime::create` in `rust/crates/acpira-host/src/runtime.rs` is the single composition root); shells under `apps/` stay thin.
- `packages/shared/{transcript,protocol,sidecar}.ts` are the only host ↔ webview and sidecar contracts.
- `~/.acpira` is shared across windows/engines: write tmp + rename, and edit `accounts.json`, `secrets.json`, `settings.json` and `sessions/prefs.json` under the file lock.
- Stream chunks push `sessionPatch` (changed tail only); preserve `shared/reuse.ts` reference reuse (`docs/dev/webview.md`).
- Every "row" (thought / plan / tool / status / session item, including command execution) uses `ui/Row`.
- Use `example.com`, `203.0.113.x` and `/Users/dev` for public examples; real endpoints come from the environment.

## Layout

- `rust/`: `acpira-shared`, `acpira-host-base`, `acpira-store`, `acpira-plugin-build`, `acpira-host`, `acpira-agent`, binary `acpira`
- `packages/`: `shared/`, `ui/`, `engine-client/`, `picker/` (export TS sources; shared build output in `dist/`)
- `apps/`: `vscode/`, `desktop/` (own Cargo workspace + `rust/crates/acpira-desktop`), `intellij/`, `ios/`, `android/`, `harmony/`
- `test/` contracts, `fake-agent.ts`, fixtures; `scripts/` probes, evals, release; `lab/` local LAB

## Read before changing

| Area | Doc |
|---|---|
| Engine composition, sidecar protocol/shells, machine engine, push bus, browser panel, session links, terminals, stores, accounts, gateway, probes | `docs/dev/host-architecture.md` |
| Session records on disk (`sessions.db`, lazy migration, stubs, fallback) | `docs/dev/session-store.md` |
| Source control tab (`scm`, repo scope) | `docs/dev/source-control.md` |
| Agent registry/installs, cross-harness subagents, handoff pack, shared config, prompt library | `docs/dev/host-agents.md` |
| Transcript normalization, attachments, tools, import, subagents, usage, fork, export | `docs/dev/transcript-pipeline.md` |
| `packages/ui` structure, styles, markdown links, slash commands, render budget | `docs/dev/webview.md` |
| Session view sync: patches, view cache, phone windows | `docs/dev/view-sync.md` |
| Motion, rails, sticky prompts, scrollbars, folding, appearance | `docs/dev/ui-motion-layout.md` |
| Edits/retries, model identity, plans, permissions, controls, queue, hooks, scope, prefs, compaction, questions, to-dos | `docs/dev/protocol-gotchas.md` |
| Built-in agent (`acpira-agent`): providers, ACP, MCP, Plan, goals, compaction | `docs/dev/builtin-agent.md` |
| Plugins (manifest, runtime, hooks); computer use | `docs/dev/plugins.md`, `computer-use.md` |
| SSH remote workspaces; local run | `docs/dev/remote.md`, `local-run.md` |
| Eval benches | `docs/dev/evals.md` |
| CLI-specific behaviour | `docs/dev/agent-quirks.md` (`agent-quirks-<cli>.md`) |
| Shells: IntelliJ / Desktop / iOS / Android / Harmony | `docs/dev/intellij.md`, `desktop.md`, `ios.md`, `ios-ui.md`, `android.md`, `harmony.md` |
| Windows compatibility boundaries & regressions | `docs/dev/windows-compatibility.md` |
