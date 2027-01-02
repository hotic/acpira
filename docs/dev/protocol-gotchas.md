# Protocol gotchas

Observed ACP behaviour outranks the spec. See `agent-quirks.md` for CLI details and `docs/acp-agents-compat.md` for verification status.

## Edits and retries

- ACP has no turn-addressed rewind, so an edit rebuilds: fresh `session/new` with the current prompt first, then recent earlier attachments, then the retained transcript (`edit.rs`, history in `edit/history.rs`, budget `EDIT_CONTEXT_MAX_BYTES`). Never truncate only the UI while the peer keeps the old context; never replay past tool actions as prompts; workspace files do not roll back.
- Oversized history continues in the same native session behind a `superseded_note`; else the agent saw a duplicate send.
- `_meta["acpira/rewind"].supported` (the built-in agent) rewinds natively (`rewind_to`); settings apply first — the transcript must follow a rewind that succeeded.
- An edit during a running turn cancels it first and holds the queue flush, else a queued prompt takes the freed turn.
- An unchanged message after only empty failed attempts is a retry, not an edit (native session kept): reserializing a multi-MB transcript overflowed Devin's window.
- An edit in a fork or rebound session whose history has not gone out (`pending` / `stale`) truncates and goes out as the peer's first prompt, carrying the shortened prefix once; editing the first turn owes no history.
- Tool call ids are unique per agent session only (a rebuilt peer reuses them, e.g. `call-N`): an id naming a settled row of an earlier turn opens a new row (`settled_before`, `annotate_root`).
- Edit controls prefer the learned per-model shape (`modelShapes`) over the live view, which mid-switch pairs a model with another's parameters. `apply_edit_settings` is strict about model and mode; a dependent value the new model lacks yields to the agent's.
- `retry_turn` uses current controls and never resends a message the peer acted on (an attempt with output gets a hidden continue): resending made Claude restart atop partial work.
- A failed `session/prompt` leaves the session `ready`, except auth (`is_auth`) → `auth_required` and a gone native session or dead process → `error`. A second Retry reconnects first (Grok keeps answering `-32603` on a broken session).

## Model identity

- Identity is the option id plus source / group, never the display name (Kimi's `kimi-code/k3` and `gateway/kimi-k3` both read `K3`); keep select groups through normalization.
- Sources come from each CLI's config (`model_sources.rs`); Pi and OpenCode prefix display names with the provider; it moves into `source.name` once, so a republish never strips twice.
- **Effort narrowing** (`model_catalog.rs`): reasoning selects cut to what the model takes. Custom-source models intersect the models.dev catalogue; official ones trust the agent unless it reports native levels (Pi). Unknown models and off-scale labels (`on`, `ultra`) stay. Never narrow the built-in agent: its scale is the settings page's (`builtin-agent.md`).

## Plans

- Plan approval dialects: Grok 1.0.18 `_x.ai/exit_plan_mode` (`vendors/grok.rs`; an unhandled method misreports as a client disconnect); Devin / Kimi `session/request_permission` (Devin marks `cognition.ai/isPlanFileEdit` / `isExitPlan`, Kimi puts the plan in content); Codex `kind: 'switch_mode'` + `rawInput.plan`; Claude ExitPlanMode. All land as `plan_document` linked by `planId`; the chosen option id returns verbatim.
- Claude's refinement drops `kind` / `title`, so `capture_plan` reads a `rawInput.plan` on an applied `switch_mode` row as the approval. A later ExitPlanMode replaces the document; Devin's exit `plan` is a summary and never does.
- Claude ends the turn `cancelled` on a Revise `reject`, so Revise goes with the user's words as the queued next prompt; that turn counts as settled, not stopped (`revisedPlanEnd`).
- A failed model switch leaves plan approval pending. Kimi 0.41.0 omits `current_mode_update` after approval: sync to Default only once its ExitPlanMode output confirms.

## Permissions

- Requests often carry only `toolCall.title`. Get the verb from the tool call. Codex / Claude `_meta.permission` or `_meta.jetbrains.air.permission` v1 override card text and `defaultToNo`. Hide model-supplied `rawInput.description`.
- Host full access (Grok `yolo`, Antigravity full) prefers `allow_always`. Native bypass prefers `allow_once` so residual CLI safety checks create no lasting rule.
- Quick choices take the first `allow_once` / `reject_once` by kind. Multiple `allow_once` without `allow_always` are peer answers, so yolo abstains. Codex's pair under `allow_always` forms a ladder.
- For built-in Antigravity, `interaction_*` with empty `rawInput` asks a single-choice question (`Vendor::question_permission`). Skip or withdrawal returns `cancelled`. Questions bypass yolo and require separate support from plans.
- Remote-tool cards and FX share explicit session grants per project MCP tool and owning live session or summoned thread. Auto-answers never grant persistence. Read-only modes and hooks still win.

## Controls

- Nothing is hardcoded into model / mode buckets: every select or boolean configOption is a control; `modes` keep `_meta.kind`.
- Booleans go out as real `type: 'boolean'` values (a `"false"` string parses truthy on some agents); the client advertises `session.configOptions.boolean` so adapters do not degrade them to selects.
- A `category=mode` configOption stands in for modes only when none were sent (legacy Grok); beside modes it duplicates.
- Claude / Antigravity / Droid mix permission levels and working modes in one list: `session/access.rs` shows the levels as the `approval` select beside the resting mode (`default`, or `normal` for Droid) + working modes, so `mode_id` is that view; the CLI's mode is `AccessState::wire`. agy 1.5.9 has no full-access mode over ACP: full access is `accept-edits` plus host approval (`agent-quirks-antigravity.md`).
- User picks overlay the view and revert on failure; `agentControls` / `toRecord()` stay agent truth.
- Advertising AIR `recommendedValue` makes claude-agent-acp report concrete values, not `default` rows.
- A model switch re-sets the previous effort when offered (Devin resets `thought_level`, Claude re-seeds effort per model). While in flight, dependent controls use the target's learned shape; an unknown target hides the old effort / model parameters. Queued picks validate after earlier model answers; prompts wait until picks settle: an old menu cannot send an unsupported effort or race the new model.
- Claude's Ultra is host-added and never hits the wire (`agent-quirks-claude.md`, Orchestration levels).

## Queue

- Prompts sent during a turn queue host-side (memory, send order). Send-now cancels and lets completion flush; never send a concurrent prompt from the cancel response.
- **Steering**: `_session/steering` (advertised `_meta.steering.supported`) uses `idleBehavior: promptRequired` and ordered replies. agy and Droid / fx instead take concurrent `session/prompt`: agy hands the turn to the newest; Droid / fx settle the batch together (`batches_prompts`). fx marks `_meta.fx.steer`, takes text only (≤64 KiB), and requeues `dropped` / turn-ended -32600. A steer that cannot land waits; it never cancels the turn, not even from the row's button.
- No steer during a compaction (it aborted the agent's own) or while agy waits on a card (it refuses the prompt); steers park until that ends.
- Claude autonomous cycles and agy late replies take a plain `session/prompt` (no cancel, no `/compact` ahead) only with `prompt_joins_run`; else it stays queued.
- codex-acp can answer an idle steer `startedNewTurn`: `_meta.codex.threadStatus` `idle` blocks steering; a late start marks the session detached until the next idle.
- **Stop**: claude-agent-acp ≥ 0.86.0 drops unanswered steers on cancel, so cancel requeues them first (version-gated). A handover cancel leaves them.
- UI siblings of a session use role-prefixed React keys (`plan:` / `queue:` / `composer:…`, `shell/Shell.tsx`): a session-only key orphans and duplicates queue rows.

## Workspace hooks

- All CLIs share `HookPoint` for `beforePrompt`, `beforeEdit`, `beforePermission`, `beforeRelay`, `afterRelay`, `afterTurn` and `beforeCompact`. Command keys and `decisions[].on` accept the same aliases. Keep `hooks::GUIDE` in sync.
- Run workspace then plugin commands, batch eligible rules in one decision-model call, then run resident handlers (`plugins.md`). A block skips later stages. Scoring failure preserves script verdicts. Edit audits have no runtime hook. Permission hooks cannot approve. A `beforePermission` / `permission` denial answers `rejected_permission` (`reject_once`, `reject_always` or cancel), never entering `hooks.denied`: ACP has no denial-reason field, so `reason` stays host-only and a CLI may stop the turn as a user rejection (unlike `beforeEdit`, which queues a follow-up).
- In `.agents/hooks.json`, warn on unknown keys and skip rules with unknown fields. Unreadable files, malformed JSON, invalid known fields or duplicate command aliases invalidate the config. Scripts use Claude-style verdicts. Other failures warn (`hooks/run.rs`).
- Context files ride the peer's first prompt, including forks and rebuilds. Rules reserve batch slots before skills. Only acceptance consumes once/revision marks. Slash commands stay bare. Suggestions prove neither loading nor cache reuse.
- Detached turns gate once children settle. Hold queue and lease through correction. Command spans can capture concurrent edits, later read-only spans miss background writes, and stopped spans need another prompt for audit (`acp/session/hooks.rs`).

## Scope and deletion

- Host picks (most recent, next after delete) respect `ManagerDeps.scope`, never another project's session. `moveSession` refuses a missing destination (the agent would spawn there).
- **Categories** (`sessions/categories.json`) ops hit the disk copy under the file lock; placement is exclusive (pin clears category, filing unpins). View messages run concurrently (`util::run_prefix`), so "create and file" is one op. An older engine drops `sections` on its next category edit: every shell sharing `~/.acpira` needs a current one.
- **Deletion** is soft (`sessions/trash/`); `init` sweeps only expired entries — another host may still undo. A session another local engine holds deletes after its stop / save / release handshake. `deleteSessionResult` echoes `requestId` after the move; only `undo: true` may offer Restore; list gaps and elapsed time never confirm deletion. A built-in agent session's log goes unless another record drives it.
- Deletion wins over a live window: `TranscriptStore::write` never recreates a record it knew and lost; `sync_index` treats a vanished live session as deleted elsewhere.

## Prefs and account binding

- `sessions/prefs.json` remembers only the user's own mode / config picks per agent across projects. Apply just the pick under the file lock: saving a whole session on an approval change or a whole agent on learning a shape put an older model back. A mode the agent switches itself (Devin's bypass answer, Kimi leaving plan) never touches it.
- New sessions replay remembered values (model before effort) and hold prompts until done: a first prompt never runs on defaults. They hold even with nothing remembered, so a pick made during start (iOS) defers, never drops.
- Model memory (`modelMemory`): per model, the user's picks of its own parameters only (reasoning level, `model_config`), never approval, sidekick or modes. A model pick replays it once the switch has landed, effort carry-over included; a failed replay never fails the switch.
- A model picked with its level is one `setConfig` with `also` (it wins over the memory): view messages run concurrently, so two could land in either order.
- **Restored sessions** keep persisted controls, not the restore answer's (claude-agent-acp 0.83.0 answers resume with defaults): `load_session` captures `TurnSettings` before `start` and replays them.
- Accounts bind per session (one process, one credential); a switch resumes the same `acpSessionId` under the new login. Never clear the native id or serialize the UI transcript into a prompt: long histories overflow.
- Quota auto-switch reserves the session under the turn-settling lock; parked exhausted accounts make repeats walk the list instead of looping; unbound sessions never switch.

## Compaction and context usage

- ACP lacks a compact request. Host auto-compaction sends advertised `/compact` between turns without resizing the window (Droid fallback in `agent-quirks.md`). The built-in agent compacts mid-turn using `_meta["acpira/compaction"]` on each `session/prompt`.
- TS, Rust and Swift share `compactAtTokens` 0. Compact near the CLI's reported `size`, which may differ from model limits. Wait if unknown.
- `usage_update` replaces usage (Grok polls `_x.ai/session/info`). Wait briefly for Kimi 0.41.0 usage after prompt acknowledgement.
- Never infer usage from history that still includes compacted text. After `/compact`, missing both a fresh snapshot and Devin's `Tokens after` marks usage stale (`compactedFrom`).
- Hold the queue until compaction finishes (`acp/session/compaction.rs`). Releasing on early RPC acknowledgement cancels Devin 3000.6.14 compaction or loses Kimi 0.41.0's reply. Grok 1.0.18 waits in the request.
- `clientCapabilities.session.compaction` enables `compaction_update` on claude-agent-acp / codex-acp. For Devin / Kimi / Pi, match whole-chunk sentences exactly in `compaction_text.rs` and record the version.
- For the context ring (`shared/context.ts`), live built-in `_meta["acpira/context"]` uses the last request or restored history before the first call. Otherwise `context_estimate.rs` scales post-compaction history to reported usage (history can exceed what was sent), leaving one `agent` remainder.

## Questions

- Every ask-user dialect lands in one `QuestionBlock` (`acp/transcript/questions.rs`).
- Devin 3000.6.14: gated on the client's `elicitation.form` capability; `elicitation/create` form **without** `toolCallId`, label in `const`, description in `title` (opposite of the spec). Missing keys in `accept` read as decline. Without one, the latest tool input with the same question count supplies labels.
- Kimi 0.41.0: the same form **with** `toolCallId`, no descriptions, question texts joined in `message`; partial `accept` is fine.
- Grok 1.0.18: private `_x.ai/ask_user_question`, `outcome` `accepted` / `skip_interview` / `chat_about_this`. A model claiming the tool unavailable is not a client failure.
- Claude (claude-agent-acp ≥ 0.81.0), Codex (codex-acp 1.13.0) and Antigravity (`agy acp` 1.5.12) add a free-text companion property per question (Claude's AIR `customAnswer` marker from 0.83.0, Codex `<id>_note` + a `None of the above` choice, Antigravity `q<n>_other` with no `_meta` and `Optional free-form answer to: …` description) and fixed English `message`s; companions fold into `other`, those messages drop.
- Answer images only where Acpira owns both ends (ACP form answers are flat primitives): `_meta["acpira/answerImages"]` on the form and the `accept`.

## To-dos

- `plan_update` / `plan_removed` go only to clients advertising `clientCapabilities.plan`, which Acpira does not: agents keep sending legacy `plan`.
- A turn's list is its `plan` block, else its last completed todo tool row (`todoTools.ts`): the built-in agent and OpenCode 1.18.15 report only via the tool, Grok both, Devin only `plan`.
- A list written while the turn's `plan_document` is unapproved never docks.

## Errors and SDK traps

- The ACP SDK answers a thrown `Error` with `-32603 "Internal error"`, real text in `data.details`; `error_text` (`acp/transport/errors.rs`) appends `data` fields.
- VS Code `getConfiguration().get()` returns a read-only Proxy that cannot be posted: JSON round-trip it.
