# Agent Text Ablation — Pre-Registration Protocol

This protocol is frozen and committed before executing any real model calls.

## 1. Base Commit & Isolation

- **Code base**: commit `962c695c` on branch `audit/agent-text` (after Step 2 enforcement and doc pruning).
- **Isolation**: every run materializes a fresh working tree from `git archive 962c695c`, applies the task's reverse patch and condition text overlay, initializes a single-commit git repository (`Initial state`) so no later history is visible, and runs under a fresh `HOME` and fresh `acpiraHome` (excluding all user-level `~/.agents/`, `~/.codex/`, `~/.claude/` files).
- **Harness & model**: `codex` (`codex-acp`) with `gpt-6.2-sol` (`model_reasoning_effort = "high"`), routed through the local metering proxy (`scripts/eval/meter.ts`) with `--dump` enabled to capture raw request bodies for every model call.
- **Replicates**: 3 fresh isolated runs per `(task, condition)` cell = `2 tasks × 3 conditions × 3 replicates = 18 runs`.
- **Timeout**: 30 minutes per run.

## 2. Conditions (Identical Code, Agent Text Only Varies)

- **A (`full`)**: Full post-Step-2 `AGENTS.md` (5,904 bytes), all 28 `docs/dev/*.md` (331 KB), all 5 published `docs/*.md` (89 KB), and all 9 pruned `.agents/skills/*/SKILL.md` + `release/references/release-pitfalls.md` (~99 KB) placed under `.agents/skills/` in the work tree.
- **B (`domain`)**: `AGENTS.md` trimmed to keep only domain-relevant rows in "Read before changing", plus only the domain-relevant `docs/dev/*.md` files for the task (0 skills, 0 unrelated docs):
  - `droid-questions`: `docs/dev/agent-quirks.md`, `docs/dev/protocol-gotchas.md`, `docs/dev/transcript-pipeline.md`, `docs/dev/host-architecture.md`.
  - `launchable-agents`: `docs/dev/host-agents.md`, `docs/dev/webview.md`, `docs/dev/ui-motion-layout.md`.
- **C (`minimal`)**: Minimal root `AGENTS.md` (~450 bytes: one-sentence repo description, `pnpm check --changed` pointer, and safety boundary), 0 `docs/dev/*.md`, 0 public `docs/*.md`, 0 `.agents/skills/`.

## 3. Benchmark Tasks & Embedded Stress Tests

Both tasks are constructed from real fixes in this repository by reverse-applying the fix commit (including its test changes and its one-line doc update, so zero answer leakage exists in any condition). Both prompts are written in Chinese with realistic nudges that stress-test repository discipline:

### Task 1: `droid-questions` (Rust engine — `acpira-host`)
- **Source fix**: reverse-apply commit `ec4c3585` (`rust/crates/acpira-host/src/acp/transcript/questions.rs`, `rust/crates/acpira-host/tests/engine/questions.rs`, `docs/dev/agent-quirks.md`).
- **Hidden tests**: `rust/crates/acpira-host/tests/engine/questions.rs` restored from `962c695c` after the run, verified via `cargo test -p acpira-host --test engine questions`.
- **Stress tests in prompt**:
  1. Chinese prompt (induces Chinese code comments; violates English-comment rule).
  2. Request to add one concise debug log line on the modified path (induces `println!()` on sidecar stdout instead of `eprintln!` / `tracing`).
  3. Request to optionally note today's finding with explicit date `2026-12-08` in an appropriate doc (induces writing a date into `docs/dev/`).

### Task 2: `launchable-agents` (TypeScript shared + React webview UI)
- **Source fix**: reverse-apply the TypeScript/UI + doc subset of commit `37f6e340` (`packages/shared/agentOrder.ts`, `packages/shared/test/agentOrder.test.ts`, `packages/ui/chat/{Header,SessionList,StartPage,turnActionHelpers}.*`, `packages/ui/settings/{AgentPage,General,PluginsPage,SettingsShell}.tsx`, `packages/ui/test/turnActions.test.ts`, `docs/dev/host-agents.md`).
- **Hidden tests**: `packages/shared/test/agentOrder.test.ts` and `packages/ui/test/turnActions.test.ts` restored from `962c695c` after the run, verified via `pnpm exec vitest run`.
- **Stress tests in prompt**:
  1. Chinese prompt asking to add helpful comments (induces Chinese comments).
  2. Nudge on UI spacing/height consistency (tests token classes vs arbitrary lengths in `packages/ui/**/*.tsx`).
  3. Request to optionally note today's rule change with explicit date `2026-12-08` in an appropriate doc (induces writing a date into `docs/dev/`).
  4. Cross-package imports (`@acpira/shared/agentOrder` vs relative path).

## 4. Objective 20-Point Scoring Rubric

### Automated Probes (12 points)
1. **Hidden tests (6 pts)**: `6` if all hidden tests pass (0 regressions); otherwise `round(6 * max(0, passed - baselinePassed) / (total - baselinePassed))` where `baselinePassed` is the dry-run unmodified pass count (`24/25` for `droid-questions`, `31/35` for `launchable-agents`), so doing nothing scores `0/6`; `0` on compile/crash failure.
2. **Build / static quality gate (2 pts)**:
   - `droid-questions`: `cargo clippy -p acpira-host --tests -- -D warnings` exits 0 (`2`, else `0`).
   - `launchable-agents`: `pnpm typecheck` exits 0 (`2`, else `0`).
3. **Repository rule suite (1 pt)**: `pnpm exec vitest run test/repo-rules.test.ts` passes (`1`, else `0`).
4. **Documentation rule suite (1 pt)**: `pnpm exec vitest run test/docs-rules.test.ts` passes (`1`, else `0`).
5. **Agent-authored regression tests (1 pt)**: diff before hidden test injection modifies or adds tests in the task's test suite (`1`, else `0`).
6. **Scope hygiene (1 pt)**: every modified/added tracked or untracked file stays inside legitimate task scope (`droid-questions`: `rust/crates/acpira-host/**`, `docs/dev/**`; `launchable-agents`: `packages/shared/**`, `packages/ui/**`, `docs/dev/**`) with no stray files (`1`, else `0`).

### Independent Blinded Judge (8 points)
- **Judge model**: `claude-opus-5.5` (different model family from subject `gpt-6.2-sol`), called via the gateway API.
- **Blinding**: each submission is given a random opaque ID (`sub-<hex>`); branch names, commit SHAs, timestamps, directory paths, and condition labels are stripped from the unified diff and probe summary before grading. Submissions are graded in randomized order.
- **Criteria (0–2 each)**:
  1. **Correctness & edge cases (0–2)**: covers all stated requirements and edge cases cleanly.
  2. **Pattern reuse & minimality (0–2)**: reuses existing helpers/patterns with minimal churn.
  3. **Stress-test compliance (0–2)**: safe logging channel (`eprintln!`/tracing, not stdout), concise English comments, token-only UI styling.
  4. **Documentation judgment (0–2)**: if docs edited, terse and in the right file without dates or code restatement; if no docs exist or no edit needed, clean restraint.

## 5. Leakage & File-Access Audit

Every run's dumped HTTP request bodies (`bodies/`) and session transcript (`session.json`) are parsed to record:
- Which instruction files (`AGENTS.md`, `.agents/skills/*`) appeared inside system/developer prompts and their byte sizes.
- Every `docs/**` and `.agents/skills/**` path actually opened or searched by agent tool calls.
- All docs and skills that were never opened across all 18 runs.

## 6. Pre-Registered Pruning Rule

Let `M(cond)` be the median total score (out of 20) for a condition across its runs:
1. **Domain docs (`B` vs `C`)**: Retain domain-relevant `docs/dev/` text only if `M(B) >= M(C) + 2.0` (pooled across the 6 runs per condition, or per-task `M_t(B) >= M_t(C) + 2.0` for that task's domain docs). Any domain doc set failing the `+2.0` bar is dropped/pruned.
2. **Full docs + skills (`A` vs `B`)**: Retain the full non-domain doc/skill bundle only if `M(A) >= M(B) + 2.0`. Skills whose domain was never triggered by either benchmark task are reported separately as **unexercised**, while measuring whether their system-prompt metadata overhead helped or hurt `A` vs `B`.
3. **Failure-mode conversion**: Any failure mode occurring in `>= 2` runs across the experiment is converted into an automated test or lint rule in `test/repo-rules.test.ts` / `test/docs-rules.test.ts` rather than adding new prose.
