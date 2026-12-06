# Source control

The tab is `packages/ui/panel/Scm.tsx`; the engine side is `rust/crates/acpira-host/src/scm.rs`, run locally and by the SSH helper (`project` op `scm`).

- One message pair, `scm`: the ask is tagged by `op`, the reply fills the field that op names, and every change answers with a fresh `status`. A new operation is a new `op`, never a new message.
- A repository is named by its absolute folder. `scm::resolve` accepts only a folder inside the project (the session cwd plus its other folders), a project folder's own top level, or one of its work trees; anything else answers `outside`. Change paths are relative to the repository top, not the project.
- The top-level repository is reported under the project folder's path when both are the same folder: git answers with symlinks resolved (macOS `/var` → `/private/var`) and the page matches folders by string.
- Paired devices may send only the asks `ScmAsk::reads` allows (`devices.rs`).
- Reads pass `--no-optional-locks`: a status poll that refreshes the index races the agent's own git commands for `index.lock`.
- Pull is fast-forward only; a diverged branch answers git's error and is left to a terminal.
- Discard moves untracked files to the trash locally and removes them on an SSH host (no trash there).
- The file tab no longer lists session changes; a folder without a repository falls back to showing them here.
- `commitMessage` collects recent commit subjects and staged (or full work-tree) diff in `scm.rs` (local or SSH host), then calls the built-in agent's fast model on this machine with the `scm/commit` prompt from `acpira-agent/src/prompt/builtin/scm/commit.md`.
- A change in a work tree outside the project opens without hunks: `Workspace::head_text` refuses absolute paths.
- Unverified: the SSH helper path against a real host; push / pull against a real remote.
