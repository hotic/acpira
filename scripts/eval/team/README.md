# Acpira team pilot

A paired, local repair exercise for the real Acpira sidecar. The live command spends model quota. Each cell runs in its own process with an isolated checkout, home, temporary folder, roster and optional SQLite board. It does not change the user's roster. The macOS sandbox keeps the source repository and sibling answers out of the session. Historical snapshots share the installed pnpm dependency store read-only.

Use macOS, Node 22.23 or newer, installed workspace dependencies, a debug sidecar (or ACPIRA_SIDECAR_BIN), and the two fix commits with their parents. Astra uses the official Codex CLI through ACP. Set `TEAM_CODEX_PROFILE` to the exact email of the saved Acpira Codex Pro profile. Each cell uses a clean Codex home, with a read-only link to just the selected login. A missing, ambiguous, mismatched or expiring login stops the run. The native CLI authenticates the account. Do not use this setup for untrusted tasks since the selected login is readable within the session. Neon uses a signed-in Antigravity CLI and its macOS keychain login. Only the named DeepSeek helpers can send inference requests through the eval proxy. Keep raw runs private.

Use `pnpm exec tsx scripts/eval/team/run.ts team-ready tail astra crew --preflight` to open the selected driver and check the model and effort controls without sending a prompt. It uses a new folder and requires the profile. It cannot establish an inference result. In the live run, verify the native driver, provider, subscription plan, exact model, effort and absence of metered lead calls. Permission review is counted separately. Older Acpira gateway runs and subscription runs have different drivers and must be reported separately.

## Check the fixtures without sending prompts

```sh
pnpm exec tsx scripts/eval/team/check.ts
pnpm exec tsx scripts/eval/team/run.ts team-smoke tail astra board --dry
```

The preflight tests simultaneous claims, rejected updates and event delivery. The calibration verifies the old public tests on the parent and checks that the post-fix tests fail on the parent and pass on the reference solution. The fake lead summons Crew once. Its unchanged tree should fail the hidden tests. The dry run exercises the relay, not the board protocol.

| Case | Fix | Focus | Reference suite | Parent failures |
| --- | --- | --- | ---: | ---: |
| stream | 8048bd2c6 | Incremental reference links, safe destinations, glyph lifetime across reparses | 88 | 3 |
| tail | f855895d4 | Edit resubmission, delayed clamp events, windowed prompt identity | 22 | 2 |

The historical regression suites are applied to a separate parent checkout after the engine stops. Only production TS/TSX files under the named directories are copied into it. The tail prompt specifies the exported helper signature required by the historical test. Check Thread wiring in the patch too. The suites do not cover real browser layout or every requirement. Report whole-task results and newly fixed regressions separately from existing passing assertions.

## Live matrix

Each invocation runs one cell for up to 12 minutes, including subagents. Choose a new folder name for every repetition. A started cell is never overwritten. The following loop runs 12 paid cells.

```sh
for task in stream tail; do
  for lead in neon astra; do
    for arm in solo free board; do
      pnpm exec tsx scripts/eval/team/run.ts team-pilot "$task" "$lead" "$arm" --live
    done
  done
done
pnpm exec tsx scripts/eval/team/report.ts team-pilot
```

- Solo has no roster. Free offers three named DeepSeek V4.1 Flash workers and one group including them. The lead may use none.
- Stream board adds a shared board to the same optional delegation prompt. Tail board explicitly calls @Crew once to exercise a real group. This second contrast changes staffing and communication together. For a separate controlled comparison use the modes `crew` and `crew-board` on either case. Both request the same group immediately. Only the latter includes the board. These two additional modes are outside the 12-cell loop.
- The shared board supports atomic claims, addressed posts, blocking, completion and reads from a cursor. Each command returns current tasks and events. Posts do not automatically wake idle workers. Names are conventions within the experiment, not authenticated identities.
- Both leads use high effort within their own driver. Compare modes within each lead. Different drivers, single repetitions and simultaneous runs limit model and timing comparisons.
- Results live under output/FOLDER/runs. Inspect answer.diff, hidden.json, outcome.json and board.json where present. Session nodes identify actual workers. A helper route can also handle title generation, so a request alone does not prove delegation.
- report.ts accepts one or more folder names. It checks model IDs, counts unique worker threads, and combines proxy usage with the Antigravity planner counters in planner.json or the native Codex cumulative counters in codex.json. The latter include the model from turn context and the plan from rate-limit events. Permission reviewers are separate from lead and helper output. The disposable homes are removed on exit. The summary uses the complete request log, which may contain a final response draining after the snapshot at timeout. Input includes cache hits. The native and proxy counters differ in coverage and do not represent a bill. A delivered post appeared on a peer's subsequent board operation, which does not establish that it changed the solution.

## Paired comparison

For the follow-up, run `crew` and `crew-board` in separate processes on the same task with the same lead. Both require one immediate group call and use the same file assignments in ISSUE.md. The board arm also teaches the board commands and asks members to coordinate. Verify that the lead sent `agent` and `prompt` together. A call using `message` instead of `prompt` can report a missing group. Dispatching each of the same three people separately after that failure is a protocol deviation. Report all assignments and fully grouped pairs separately. This measures the entire board workflow, including its instructions. It cannot isolate the effect of peer messages. The lead still controls the exact brief and integration. Actual group membership and time to delegation must be checked.

The paired prompt names the extra editing requirement at a window boundary and multi-link integration. Compare the two arms within this protocol, separately from the pilot. To counterbalance order, use two folders with these sequences. One row is a batch. Wait for it to finish before starting the next. A full matrix spends 16 live runs.

| Folder | Batch | Stream Astra | Stream Neon | Tail Astra | Tail Neon |
| --- | ---: | --- | --- | --- | --- |
| team-paired-a | 1 | crew | crew-board | crew-board | crew |
| team-paired-a | 2 | crew-board | crew | crew | crew-board |
| team-paired-b | 3 | crew-board | crew | crew | crew-board |
| team-paired-b | 4 | crew | crew-board | crew-board | crew |

`checkpoints/` holds diffs at minute boundaries and within about one second of observing all three completed. A snapshot includes concurrent lead changes. A passing snapshot places an upper bound on the time a solution first worked. It does not show who made it or whether later changes regress. A partial build may be ungradable.

## Offline checks

These commands spend no model calls. Use one summary per repetition.

```sh
pnpm exec tsx scripts/eval/team/report.ts team-paired-a
pnpm exec tsx scripts/eval/team/report.ts team-paired-b
pnpm exec tsx scripts/eval/team/deep.ts --timeline team-paired-a team-paired-b
```

`deep.ts` calibrates the probes on each historical parent and its reference fix. It replays saved diffs and checks the original test verdict before running expanded tests. The extra probes exercise incremental Markdown, animation and reader gestures in the historical React test mounts. A separate editor probe uses the submitted HistoryMessage click handler and selection function together with the corresponding Shell state and hooks, with controlled transcript inputs. It checks a visible prompt carried by earlier.prompt, a prepend and a replacement. It is a partial component test. A changed hook structure requires inspection.

The historical fake DOM stores style as a plain object. A CSS custom property may fail with `style.setProperty is not a function` even when the real animation works. Preserve this raw verdict, then independently check both list transitions in a browser using the historical motion CSS and computed animation timings. The editor probe is exploratory for the original pilot, whose prompt did not spell out that requirement.

Keep three outcomes separate. Record the original suite, the extended suite and whether the lead and all three workers delivered on time. Report incomplete or misconfigured teams explicitly. Verify timeouts against stored patches and record same-condition flips across repetitions. Time and output tokens are descriptive, particularly when a pair includes a timeout or a driver reports incomplete usage.

## Paired handoff experiment

`relay.ts` tests one handoff at a fixed boundary. One block spends up to **four real prompts** at six minutes each. It runs without a roster, other models or a gateway. Check the native profile and obtain approval for the total number of prompts before using `--live`. As in the pilot the original account and keychain remain outside the disposable homes. The program refuses to overwrite a started block.

```sh
pnpm exec tsx scripts/eval/team/relay.ts team-dry stream astra a --dry
pnpm exec tsx scripts/eval/team/relayReport.ts team-dry
pnpm exec tsx scripts/eval/team/relay.ts team-ready tail neon a --preflight
```

Use a different folder for real runs. Use the same folder for both tasks, both models and both repetitions. The first pass requests an early HANDOFF.md. On completion or timeout, capture the production diff and up to 800 characters of notes, falling back to the last visible response. Missing notes leave the two fresh prompts identical. Separate missing notes and empty first patches in the analysis.

- Rebuild the historical checkout for all three branches. Verify equal starting Git trees and production diff hashes. The original live conversation continues with the same prompt as the clean code-only session. The third session adds the unverified notes. Two clean sessions have separate homes and sidecars. No scores or extra test files pass between legs.
- The three follow-ups start together, in reversed launch order on repetition b. The six-minute clock starts on send, excluding startup and fixture restoration. Cold-session setup is not included in reported times. Timeout patches are retained for a separate quality check.
- A block is one observation. Compare code only against continuing, then notes against code only. Distinguish recovery from regression, incomplete starts from genuine handoffs, and on-time delivery from a passing saved patch. The initial leg is counted once. The continued session's output subtracts its first-pass counter.
- This does not test a plateau detector, best-of-N selection, a shared board, or changes of model. The dry writer replies to a trivial prompt and the driver injects a sentinel diff and note to exercise transfer. Dry usage cannot establish a real route.

```sh
pnpm exec tsx scripts/eval/team/deep.ts --relay=a team-EXPERIMENT
pnpm exec tsx scripts/eval/team/deep.ts --relay=b team-EXPERIMENT
pnpm exec tsx scripts/eval/team/relayReport.ts team-EXPERIMENT team-deep-RESULTA team-deep-RESULTB
```

The two result folders are printed by the grading commands. This report audits session IDs, content, prompt, note, native model and usage evidence, and returns the **raw** scores for all available blocks. Check the planned block count and inspect any ungraded probes. Browser adjudication and targeted type checking are separate from the raw score.

### Fixed starting patches and evidence

Each `--evidence-live` invocation sends **one** real prompt. A complete one-pass comparison needs four independent critiques and sixteen fresh repairs. Check the quota and confirm the total first. Both models get the same production patch for each task, including any new files. Use isolated output folders for fake and real sessions.

Under `output/team-FOLDER/inputs/{stream,tail}/`, prepare `input.diff` (the full production patch against the historical parent), `note.txt` (the contemporaneous handoff) and a self-contained `reproduce.mjs` (run with Node from the checkout root). Calibrate the script on the failed patch and the historical fix. Freeze SHA-256 digests in `output/team-FOLDER/frozen.json` keyed by relative path, e.g. `inputs/tail/input.diff`. Do not put hidden tests or reference implementation code in the reproducer.

```sh
pnpm exec tsx scripts/eval/team/relay.ts team-FOLDER stream astra a --evidence-dry critique
pnpm exec tsx scripts/eval/team/relay.ts team-FOLDER stream neon a --evidence-dry review
```

For each task run `critique` on each model first (four minutes, no note or reproducer). The four repair conditions (eight minutes each) are `bare`, `note`, `test` and `review`. Only the last two receive the reproducer. The last also receives the opposite model's critique for the same task and repetition. A reviewer timeout with a saved draft is visible in the audit. If the reviewer times out without a draft, the assigned repair receives the test-only prompt. Report this separately and exclude it from comparisons conditional on an actual critique.

Use `pnpm exec tsx scripts/eval/team/evidenceReport.ts team-FOLDER a` for a complete live repetition. It checks the frozen inputs, startup prompts, native traces, per-task trees, direction of review, session uniqueness and output patch digests. Use `deep.ts --relay=a team-FOLDER` for separate offline grading. Keep timing, reviewer overhead, mock DOM errors, integration probe failures and targeted type diagnostics visible.
