# Source control

The tab is `packages/ui/panel/Scm.tsx`; the engine side is `rust/crates/acpira-host/src/scm.rs`, run locally and by the SSH helper (`project` op `scm`).

- One message pair, `scm`: the ask is tagged by `op`, the reply fills the field that op names, and every change answers with a fresh `status`. A new operation is a new `op`, never a new message.
- A repository is named by its absolute folder. `scm::resolve` accepts only a folder inside the project (the session cwd plus its other folders), a project folder's own top level, or one of its work trees; anything else answers `outside`. Change paths are relative to the repository top, not the project.
- The top-level repository is reported under the project folder's path when both are the same folder: git answers with symlinks resolved (macOS `/var` → `/private/var`) and the page matches folders by string.
- Paired devices may send only the asks `ScmAsk::reads` allows (`devices.rs`).
- Reads pass `--no-optional-locks`: a status poll that refreshes the index races the agent's own git commands for `index.lock`.
- A diverged pull answers git's error and is left to a terminal.
- Discard removes untracked files outright on an SSH host: no trash there.
- Session changes are listed here, not in the file tab, for a folder without a repository.
- `commitMessage` collects recent commit subjects and staged (or full work-tree) diff in `scm.rs` (local or SSH host), then calls the built-in agent's fast model on this machine with the `scm/commit` prompt from `acpira-agent/src/prompt/builtin/scm/commit.md`.
- A change in a work tree outside the project opens without hunks (`Workspace::head_text`).
- Commit media previews share the working tree's `/file` + `MediaView` chain: `scm::commit_file` materializes the blob under `<data root>/run/scm-media/<blob id>.<ext>` (tmp + rename, reused by content id, ≤50 MB), and the viewer loads it through the desktop `/file` route. Images ≤1 MB also carry base64 for shells without that route. Format table: `acpira-shared/src/media.rs` (mirrored in `packages/ui/panel/files.tsx`). SSH: the cached file lives on the host, which the local `/file` cannot reach — inline images still work there, audio / video does not.
- On macOS 27.2.1 (Apple Git 2.54.0), SSH and the desktop had different keychain sessions for the same user. Over loopback SSH, a test credential helper checking `security show-keychain-info` saw exit 36 under SSH and 0 in the desktop engine. HTTPS push, fetch and pull succeeded against a local Git HTTP backend with test credentials. Cross-machine GitHub authentication remains unverified.
- When a locked SSH helper delegates to the host engine, only a refusal before execution permits local fallback. A lost reply can mean a completed push. Check the push URL separately from the fetch URL to preserve SSH agent forwarding.
