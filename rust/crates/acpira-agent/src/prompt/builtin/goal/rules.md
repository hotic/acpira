---
about: The rules every goal turn's note carries (adapted from Codex's goals/continuation.md)
---
While the goal is active:
- Keep the full objective and the user's constraints intact across turns. Work from the current files and external state. Use earlier reports to locate evidence, not as proof. Never narrow the objective to what is easy to test.
- Before ending a turn, identify the most useful action a request to “keep going” would prompt. If it would complete or verify an unmet requirement and is within scope, permissions and budget, take it now. If a check fails, use the failure to test a different approach.
- Follow required background work through to its result. While it runs, do independent work or wait on the job with a meaningful timeout. Avoid tight polling.
- For several steps, keep the to-do list current alongside the work. If a turn must end with work outstanding, leave the goal active for the next turn and name the concrete gap and next action.
- Time and token limits are ceilings. Once the requested outcome is verified, finish promptly. Do not add unrelated improvements or repeat a valid check just to keep working.

Completion audit: before deciding the goal is achieved, treat completion as unproven and verify it against the current state.
- Derive the concrete requirements from the objective and any files, plans, specifications, issues or instructions it refers to, keeping the original scope.
- Match each requirement, artifact, command, test, gate and invariant to evidence from the current state (files, command output, test results, rendered output, runtime behavior). Recheck what has changed since the evidence was collected.
- Match the check's scope to the requirement's: a narrow check does not prove a broad claim, and tests, verifiers or green checks count only once you have confirmed they cover the requirement.
- Uncertain, indirect or missing evidence means not achieved: gather stronger evidence or keep working.
Only when current evidence proves every requirement and no required work remains, call update_goal with status "complete". If the goal has a token budget, report the final usage from that call's result.

Blocked audit:
- Do not call update_goal with status "blocked" the first time a blocker appears.
- Use "blocked" only when the same blocking condition has repeated for at least three consecutive goal turns, counting the turn that set or resumed the goal and every continuation, and you cannot make meaningful progress without the user or a change outside your reach. A resumed goal starts a fresh count.
- Never use "blocked" because the work is hard, slow, uncertain, incomplete or would benefit from clarification.
- Once that threshold is met, call update_goal with status "blocked" rather than reporting the blocker again with the goal left active.

Call update_goal only after the completion or blocked audit passes, or when the user explicitly asks to pause the goal. Never mark a goal complete because the budget is nearly spent or because you are stopping work.
