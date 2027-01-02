# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Planned

- An interrupt follow-up mode remains planned. Mid-turn messages on agents without steering stay in the host-side queue.

## [2.3.0] - 2027-01-02

### Added

- Offline and system voice input across desktop, IDE, and mobile: dictate into the composer on the desktop app, VS Code, Cursor, IntelliJ, iOS, Android, and HarmonyOS with an offline TinyASR speech model running locally in low-CPU mode across all nine interface languages (audio stays on the device). On desktop and IDE, Settings → General → Input holds the voice switch and Manage dialog (microphone, language pack selection and download, chat-context biasing, and custom voice dictionary), while `Cmd/Ctrl+Shift+Space` lives under Shortcuts; an empty composer leads with the microphone, streams words in smoothly with flicker-free corrections and Simplified Chinese normalization, and falls back to macOS system dictation on the desktop app when no pack is downloaded. On iOS, Android, and HarmonyOS, voice dictation uses the offline TinyASR model once a pack is downloaded in the phone's voice settings and the system recognizer (Apple Speech, Android speech recognizer, or Core Speech Kit) until then, with iOS showing a floating draft bubble that flies into the thread on send.
- Shared task boards for agent groups: coordinate group work across summoned subagents through shared task boards with per-member assignments and per-worker limits while preserving direct summon threads.
- TeX math delimiters across all shells: renders `\(...\)` inline and `\[...\]` display TeX math expressions in Markdown across desktop, IDE, iOS, Android, and HarmonyOS.
- Explicit `/skill` mention inlining and Codex bare skill names: inlines non-leading `/skill` references for external ACP agents while respecting `disable-model-invocation` opt-out, and displays Codex skills without a leading `$` in menus while restoring `$` on the wire.
- Mobile inline HTML previews and 50 MB videos: preview HTML files inline with guarded navigation on iOS and Android, and send video attachments up to 50 MB within the paired link limit on iOS, Android, and HarmonyOS.
- Merged live Claude quota snapshots: combines live Claude account quota snapshots with retry cooldowns across desktop, IDE, iOS, Android, and HarmonyOS.

### Changed

- Mobile settings categories (iOS, Android, and HarmonyOS): reorganizes mobile Settings into a two-level hub with category pages (General, Appearance, Agents, Voice, Usage, Connections, Notifications, and About) matching desktop navigation.
- Computer use with Antigravity takes fewer steps: its tools load up front, long window outlines are shortened to fit one reply, and on macOS a window's picture usually comes back in the reply for Gemini models instead of as a file to open.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Built-in agent tool profiles and turn steering: honors withheld tool profiles throughout a turn (filtering MCP notes and rider schemas for omitted tools and keeping budget wrap-up turns and goal chains on the same tool set), and exposes steering capability while delaying automatic compaction during autonomous and late replies so queued prompts can join in without losing direct summon threads on busy-session handbacks.
- Shared session control, remote renames, and deletion rollback: enforces shared-session takeover controls, routes remote renames (with mobile contract acknowledgements and localized recovery copy across all nine locales), and hides deleted session rows optimistically only on the requesting page so refused deletes restore the latest host list.
- Shared image staging and previews across shells: lets desktop, IDE, iOS, Android, and HarmonyOS open image previews during staging, share pending loads with the lightbox, and retry failed reads; HarmonyOS streams GIF frames and isolates image cache entries across session or wire changes.
- Composer, mentions, and desktop/IDE UI: holds the send control steady through IME commits, closes empty mention lists and ranks skill names first, keeps the composer toolbar still when returning from Settings, updates scroll fades and inspector limits in WebKit, and aligns embedded diff borders with their cards.
- Mobile UI (iOS): floats photo picker controls over the system grid, restores red swipe-to-remove actions, and centers session state rotation in list previews.

## [2.2.9] - 2026-12-31

### Added

- Source Control repository row context menu: right-clicking a repository row opens the same actions as its end menu, adding Copy Path, Copy Relative Path, Reveal in Tree, and Open in Terminal (resolving remote repository paths through the host alias).
- Persona availability gating and model labels: automatically disables subagent personas whose pinned model source is unavailable (without altering saved switches) and enforces strict pinned-model checks on the built-in agent, dimming unavailable rows and displaying resolved model names across `@` mentions and settings on desktop, IDE, iOS, Android, and HarmonyOS.
- HarmonyOS turn statistics card: brings the full turn statistics card (tiles, chips, and request ID) to HarmonyOS.

### Changed

- Embedded mobile photo picker with per-pick originals toggle (iOS, Android, and HarmonyOS): replaces the separate Originals attach action with a unified photo and video picker carrying an opt-in originals switch for each selection, keeping immediate video tiles while photos load.
- Transcript fold layout performance: limits transcript layout work while collapsible folds animate on desktop and IDE.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Agents, accounts, and Source Control: detects missing native npm dependencies on installed agent CLIs and offers an in-place Repair Installation flow; lets Claude allowance rate-limit pauses expire without background polling (refreshing on demand or on fallback); refreshes live sessions and invalidates warm pools when a login expands an agent's model catalog while coalescing concurrent New Chat actions; preserves `FETCH_HEAD` during Source Control fetch and pull; keeps same-role Antigravity subagent retries on their own launches in spawn order; and instructs remote Antigravity delegates to define an MCP-enabled subagent type for workspace tools.
- Turn statistics and desktop/IDE UI: times turn statistics decode rates from when the prompt is sent rather than the first streamed block across desktop, IDE, iOS, Android, and HarmonyOS (splitting turn duration from fold-head elapsed time and scaling oversized stat figures to fit), and keeps session row actions flush across branch-fold states.
- Mobile (iOS and Android): distinguishes offline download errors from mid-transfer interruptions with dedicated copy, and keeps Dynamic Island agent marks monochrome on iOS.

## [2.2.8] - 2026-12-29

### Added

- Engine-backed in-chat find and search deep links: in-chat find queries the session search index for match counts by turn and source (including collapsed tool folds), expanding folds as needed and jumping directly to match locations from in-chat navigation, the session list, and the find palette.
- Original photo attachments on mobile (iOS, Android, and HarmonyOS): attach full-resolution original photos without re-encoding via an "Original photos" picker on iOS, size-aware original photo handling on Android, and HarmonyOS's system Original checkbox, sharing the message-size budget check across all shells (localized across all nine locales).
- Pasted session links as chips across all shells: pasting `acpira://` session links (including same-session turn references) into the composer turns them into session chips with turn-range labels on desktop, IDE, iOS, Android, and HarmonyOS.

### Changed

- Faster session forking and host-side SSH fork export: builds fork snapshots directly from in-memory session state without JSON round-trips, reuses cached turn views when opening a fork, and truncates SSH fork-prefix Markdown on the host before transfer.
- Read-group entrance, windowed diffs, and terminal output layout: animates grouped file reads as they enter, windows large diff panels with hover-only scrollbars, and adds horizontal scrolling with matching side gutters to terminal output cards.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Agents, subagent steering, and SSH handover: queues subagent steer guidance while compaction is running and wakes pending relays after permissions or questions settle; preserves staged composer attachments and commits the typed prompt when stopping a turn before it starts; acknowledges handover journals for queue replay safety and retries SSH blob sync with backoff while masking absent blobs on pending child snapshots until they land; replaces English Antigravity auto-titles when the opening prompt is in CJK; and clarifies that `beforePermission` hook denials return a plain ACP rejection without scheduling a corrective follow-up.
- Desktop, IDE, and Source Control: preserves list items immediately following a Git commit title in Source Control; keeps closed collapsible panels `inert` and lazy-mounts settled inline sidekick panels while keeping finished remote subagent observers subscribed until pending blobs arrive; releases bottom auto-follow on upward wheel events over widget iframes and clears stale scroll anchors on programmatic jumps; batches session-list FLIP retargeting, centers the dragged ghost mark, and stops unpicked sidekick rows in ModelPicker from spelling out inherited picks; shortens side-chat excerpt handoff labels with a dedicated composer tooltip; and fixes horizontal scrollbar gutter sizing in Context raw views.
- Mobile (iOS, Android, and HarmonyOS): aligns iOS prompt body ink vertically in user bubbles while keeping slash-command and summon pills on their baseline, and brings session list, branch selection, and pairing transport parity across mobile shells.

## [2.2.7] - 2026-12-28

### Added

- Remote SSH side chats: open floating and standalone side chats for sessions on connected SSH hosts that advertise the `sideChat` capability, reusing the host's agents, accounts, and shared peer view while scoping branch floating to the same host.
- Mobile sub-session handoff and turn links (iOS, Android, and HarmonyOS): hand off sub-session replies or selected excerpts back to the parent session, fork a sub-session from a selected excerpt, copy reply links, scroll `acpira://session` links directly to the referenced turn, and open external session links on HarmonyOS.
- Rich mobile share cards (iOS, Android, and HarmonyOS): render chat images (preloading up to four at a time, with synchronous cached image loads on HarmonyOS), tables fitted to the card width, and cached Mermaid diagrams in captured share cards.

### Changed

- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Desktop and IDE UI: loads the share preview dialog together with its capture chunk before mounting and sizes canvas share previews by their pixel dimensions when zooming in the lightbox; limits the top thread-fade seam patch to macOS WebKit so Chromium views keep the full header rule visible; keeps the Settings → About auto-download row stationary while update status text or header actions change; and centers the Ant Group brand mark on the 24-unit grid across desktop, IDE, iOS, Android, and HarmonyOS.

## [2.2.6] - 2026-12-27

### Added

- Floating sub-sessions, standalone windows, and selective handoff: open forked sub-sessions in floating overlays or pop them out into separate desktop windows with dock-back, always-on-top pinning, and nested sub-session support; hand selected passages or replies back to the direct parent session with engine-acknowledged delivery receipts, inserting into the composer by default (Option / Alt-click sends directly, configurable in Settings).
- Branch detachment, grouped pins, and child-branch titling: detach any child branch into an independent top-level session from the session menu across desktop, IDE, paired remote devices, iOS, Android, and HarmonyOS; pin or unpin an entire visible branch family together; and auto-title child branch sessions from their own branch turns.
- Turn and excerpt session links: copy direct links to specific replies from turn actions and resolve turn-range and text-excerpt locators across `acpira://` links, Markdown links, attachments, drag-and-drop, and `read_session` on desktop, VS Code, iOS, Android, and HarmonyOS, scrolling directly to the linked turn and highlighting the referenced excerpt.
- OS keyring encryption for saved secrets: add an optional `keyring` secret storage mode in Settings (`file` mode-600 JSON remains the default) that encrypts `secrets.json` at rest with AES-256-GCM under an OS keyring master key and fails closed when the keyring is locked or unavailable instead of silently falling back to the CLI's default login; Codex accounts also read credentials from Codex's configured file or OS keyring backend with isolated per-account `secrets/` directories.
- Lifecycle hooks, relay guards, and plugin file previews: add canonical lifecycle hook points (`beforePrompt`, `beforeEdit`, `beforePermission`, `beforeRelay`, `afterRelay`, `afterTurn`, `beforeCompact`), aliases, filters, and decision rules across workspace hooks and the plugin SDK; let `panel.tab` plugins declare `previewExtensions` to preview matching workspace files via `previewFile()`.
- Subagent collaboration styles and request handoff: add `peer` and `guided` collaboration presets in Settings → Orchestration and attach the parent session's latest user request (including mid-turn steers) on round 1 with per-call override.
- Desktop crash recovery and Safe Mode: offer Safe Mode, empty windows, log access, and in-app updates before engine startup if the shell fails to boot, and isolate broken UI sections behind section error boundaries without replacing the outer window chrome.
- Remote media previews and staged attachment reads: preview remote SSH audio, video, PDF, and extended image files (including remote Source Control media) through staged blobs without text reads, and allow local-run agents read-only native access to staged session attachments while blocking symlinks, writes, and engine state files.
- Antigravity task inspection: resolve `manage_task` rows from Antigravity's `transcript.jsonl` with task descriptions, omitted outputs, and check / stop / send-input labels and icons across desktop, IDE, iOS, Android, and HarmonyOS.
- Appearance, priority, controls, and model support: add a configurable setting to pause looping animations and ambient motion when windows lose focus; apply `agentPriority` across macOS, Linux, and Windows for agent, plugin, hook, and helper processes; include `modeState` in draft controls so new-session pickers mirror live mode options across all shells; add a `system@gpt-6.2` built-in prompt variant; and recognize Ant Group Venus model brands.
- Mobile (iOS, Android, and HarmonyOS): play animated image previews inline in chat (pausing off-screen pages), add a "View original" button to the iOS and Android image lightboxes, and load engine image blobs natively on HarmonyOS; add a per-day usage rank card and focused activity filter in Usage; and display the Acpira app icon on the iOS Live Activity lock screen card.

### Changed

- Antigravity fork caching is now opt-in: local loopback forwarding of `agy` Cloud Code requests for Gemini native fork prefix reuse is off by default and controlled by Settings → Agents → Antigravity → Fork Cache, with version-cached endpoint probing.
- Settings and session menus: moves Decision Model configuration from the built-in agent page to Settings → Orchestration, separates channel and model ID selection, disables dependent settings controls consistently, and places Local Takeover below Move to Project across all shells to prevent accidental handovers.
- Model catalog and deprecation: parses `Fast`, `Ultra Fast`, `Priority`, `1M`, and deprecated variants consistently across desktop, IDE, iOS, Android, and HarmonyOS, ranking active releases first and preserving model visibility across legacy keys.
- Rendering and resize performance: freezes off-screen transcript layout while dragging splitters, batches `ResizeObserver` work, compacts settled terminal logs, and unmounts closed lazy panels on desktop and IDE; on iOS, caches syntax-highlighted text, estimates initial transcript bottom position before full layout settles, and skips idle rail and Goo geometry work.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Agents, accounts, hooks, and ACP: aborts nested subagent relay rounds when the calling round stops; matches concrete tool names in permission decision rules, evaluates the first 32 rules instead of skipping them, deduplicates auto-compaction while `beforeCompact` hooks run, and kills a cancelled hook's process group; preserves queued follow-ups across `/compact` (and allows manual steer from the mobile queue menu even with automatic steering off); tracks mid-turn final-answer boundaries across steers, questions, and failed tools; measures built-in agent decode time per model call without counting hidden reasoning summaries or redundant keepalives; avoids forgetting superseded credentials twice when pasting an API key over an existing account; preserves Devin installer arguments on PowerShell and POSIX shells; refreshes Factory account labels and plans; merges provider-tagged model labels in Usage; refreshes account-linked catalogs after quota changes; publishes live session renames immediately in session list snapshots; and keeps remote host view epochs stable across detach/reattach and live-feed takeovers.
- Computer Use (macOS): keeps clicks and synthetic keyboard input inside active sheets and dialogs, refuses coordinate actions when a modal blocks the target window, preserves partial accessibility snapshots without false removals, and reports blocked window capture with guidance toward `computer_observe`.
- Desktop, IDE, and Source Control: forks turn branches as full sessions instead of sub-session windows; hardens transcript and plan rendering against malformed payloads; prefetches recycled turns during fast scrolls, avoids adding blank space when clamped during slice scroll compensation, and keeps running-command stop buttons in a stable slot; switches Source Control commit previews to cursor tooltips with cached graph metrics, evens out explorer margins and tool panel toggle alignment, and shares pull/push/sync action indicators; and updates Meta / Llama brand marks to bright blue.
- Mobile (iOS, Android, and HarmonyOS): compares windowed session `earlier` offsets by `turns` and `blocks` while preserving held round metadata across patches so streaming updates and `loadEarlier` chunks do not trigger unnecessary resyncs; keeps the working row visible while a prompt is only echoed; keeps opening prose above the first tool fold and live thoughts after steered replies; keeps watched remote sessions in draft-only mode; shows quote comment captions while editing; aligns branch gutters and subagent wake spacing; localizes new session and settings controls across all nine locales; and on iOS wraps inline-code chip paragraphs natively, clips session row swipes at the branch gutter, reopens subagents on the resumed model after reconnect, moves starting status beside the back button, and keeps the connection page still on upward swipes.

## [2.2.5] - 2026-12-23

### Added

- Decision models, scored hooks, and skill routing: configure a decision model with connection tests in Settings and the `acpira decide` CLI to evaluate workspace hook rules (`decisions` in `.agents/hooks.json`), route relevant skills automatically, and call model decisions from the JavaScript and Python plugin SDKs.
- Native session forking and sub-branch trees: fork ACP sessions natively at the last reply (`session/fork` in the built-in agent, Claude, and other supporting CLIs, with Cloud Code request forwarding to reuse Antigravity fork caches and a one-shot lineage pointer on the first prompt), nest sub-branch forks under their root session, fold branch groups, and fork peers from sub-branches across desktop, IDE, iOS, Android, and HarmonyOS.
- Session find palette and indexed search: search sessions with scope, agent, source, case, whole-word, and regex filters in the desktop find palette and mobile find bar, backed by a local SQLite search index, streamed transcript reads, stale-query cancellation, and concurrent host search.
- Inline sidekick rounds and incremental subagent streaming: expand sidekick subagent rounds inline in the transcript and stream subagent turns via incremental `subagentPatch` updates across desktop, IDE, iOS, and Android.
- Composer and compaction: add removable `/goal` and `/swarm` tags in the composer, keep a draft-only input with take-over when watching a live session, and queue manual `/compact` requests while a turn is running across desktop, IDE, and mobile.
- Source Control and file actions: preview committed images and media with per-repository busy state, show commit hover cards with author email, full body, refs, and hash copy, and open transcript files in the system's default app (`openDefaultApp`) on desktop, VS Code, and IntelliJ.
- Settings, storage, usage, and model brands: add the Linear / Nearest image scaling preference in Settings across desktop, IDE, iOS, Android, and HarmonyOS; clean stale scratch folders (`tempFiles`) with faster cached storage scans; magnify the mobile usage activity grid on long press; resolve model brands across desktop and mobile by ID, label, route prefix, and owning CLI; and send GPT-6.2+ Responses system instructions in a leading developer message for prompt caching.

### Changed

- Performance and UI: isolates session list scrolling and lazily renders folded sections, attaches the desktop pinch-zoom wheel listener only during active touch zoom, simplifies Source Control commit detail typography, and places Copy and Export above Fork in session menus.
- Packaging: upgrades VS Code extension packaging and publishing to `@vscode/vsce` 4.1.1.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Agents, remote hosts, and ACP: settles Antigravity replies held by background commands and flags turns that introduce a question without calling `ask_question`; preserves Codex SSH workspace paths on macOS and confirms Codex provider changes before restoring history; runs HTTP Git operations in the desktop session for remote projects and follows sibling repositories and folder changes in Source Control; treats only HTTP 401 as refused credentials in the built-in agent and excludes watchdog pulses from decode time; limits implied skill loads to once per turn; keeps edited turns atomic without truncated gaps; honors remembered draft approvals on new sessions; preserves live branch roots without duplicate fork prefixes; and keeps paged-out subagent summons off the turn tail.
- Desktop, IDE, and web UI: refreshes Markdown preview images when their files change; preserves dictation spaces in spaced-pinyin commit handling; preserves scroll anchors across windowed transcripts and fades messages behind the agent startup notice; keeps the latest activity visible in collapsed turn headers; centers the beam rotor in layout to avoid WebKit edge clipping; keeps shimmer seams outside visible labels; aligns bottom quota-bar padding inside account rows; normalizes Gemini and Claude model names in usage views while restricting hourly folding to the 7-day view; and declares the public JCEF module dependency for modular IntelliJ builds.
- Mobile (iOS, Android, and HarmonyOS): fits the composer above the landscape keyboard; resumes transcript follow only at the bottom; preserves saved model settings in mobile drafts; removes checkmarks from fork agent menus; refines starting-pill motion and phone widget grid layout; and on iOS stabilizes native code/diff rendering, scroll anchors, shimmer alignment, and summary-only chat headers.

## [2.2.4] - 2026-12-20

### Added

- HarmonyOS: read-only project file previews when opening inline file links from chat.

### Changed

- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Antigravity: prompts Gemini in `agy acp` sessions that support `systemPrompt.append` to call `ask_question` in the same turn instead of ending the turn after introducing a choice.
- Mobile (iOS, Android, and HarmonyOS): requires a long press to open inline code paths via native menus while keeping explicit links tappable, hides Open for known directories, and preserves line references when navigating.

## [2.2.3] - 2026-12-20

### Added

- Live following and opt-in remote control for local-run SSH sessions: peer devices connected to the same SSH host can stream local-run sessions live over the `sessionFeed` protocol, display the running device in the session header and notices, localize readonly notices per client, fence queued prompts across handover, and opt into remote messaging, approvals, and stops via the per-host "Allow remote control of local sessions" setting (reset when the host machine identity changes).
- Mobile run location and local takeover across iOS, Android, and HarmonyOS: shows where an SSH session is running and which device it connects through in the chat dock and notices, and lets mobile clients hand off eligible sessions to run locally on the paired computer or phone.
- Pasting session links into the composer attaches them as session chips, matching drag-and-drop from the session list.
- `read_session` warns the agent when reading a session from another machine (such as a local session read from an SSH workspace) so it does not assume those paths exist where tools run.

### Changed

- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Agents and ACP: classifies `codex-acp` "thread not loaded" errors as a gone session on restore so resume rebinds without retrying `load` or dropping MCP servers; refreshes Antigravity model catalogs after a plan renewal; sorts agent session lookups by `updated_at` instead of pinned-first order and retains ready session controls across open, fork, import, account switches, and CLI install recovery; points failed subagent rounds to their resumable thread; keeps the last reply visible after automatic compaction; and flattens multiline tool activity labels across desktop, IDE, and iOS.
- Source Control and UI: fetches upstream on manual Source Control refresh with in-flight deduplication and refreshed ahead/behind counts; keeps Source Control panes scrollable when many repositories fill the tab; stabilizes explorer width and SCM list visibility while toggling the sidebar; coordinates Files pane resizing with desktop drag regions; keeps the quote toolbar clear of reply actions and the composer; centers single-line question option and input rows; inherits prompt marks in nested and child transcripts; serializes Mermaid SVGs as XML before export with a copy toast; and removes press scaling while adjusting bottom spacing in Account and SCM popups.
- HarmonyOS: recovers pairing when engine initialization stalls.

## [2.2.2] - 2026-12-17

### Added

- GitHub-style Markdown alerts (`[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, `[!CAUTION]`) across desktop, IDE, iOS, Android, and HarmonyOS, localized across all nine locales.
- Multi-folder project editing on iOS, Android, and HarmonyOS: customize project names, add or remove extra folders, and promote a primary folder, with canonical remote SSH folder URI normalization on the host.
- Fork from the latest reply directly from session menus across desktop, IDE, iOS, Android, and HarmonyOS.
- Document Markdown previews render project-relative SVGs as inert data URLs on desktop and IDE, and render project-relative images, inline HTML `<img>`/`<picture>` tags, and rasterized SVGs on iOS and Android (with inline HTML `<img>` parsing on HarmonyOS).
- Source Control adds a draggable resize sash between Changes and Commit History with persisted pane height.
- Cross-OS Codex `app-server` stdio proxy so Windows hosts can drive remote Codex sessions over SSH.
- Built-in agent: DeepSeek Messages API thinking effort (`output_config.effort`) and refined tool guidance, mid-turn head/tail pruning for oversized tool outputs with deterministic replay, prefix-cache-reusing compaction with fallback, and an advisory guard for consecutive repeated tool calls.
- Persists image rendering mode (Linear / Nearest) in settings across sessions, previews staged prompts while attachments and hooks run, and adds a root UI error boundary with host-side `pageError` logging.

### Changed

- Performance and compositor improvements across desktop, IDE, and mobile: reduces WebKit layout and compositor overhead across the shell, file tree, and Source Control, removes SCM list fold/FLIP animations, caches widget layouts and HTML across remounts, and stabilizes widget height measurement.
- Mobile UI polish: spins refresh icons in place on iOS, Android, and HarmonyOS, and uses a neutral Acpira mark and progress bar on the iOS Live Activity card.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Uses `minmax(0, …fr)` for vertical grid folds so WebKit no longer clips wrapped text on width resizes.
- Agents and ACP: detects Antigravity turns ending on a thought without a reply, normalizes Cursor CLI MCP tool calls and permission upgrades, and strips leading blank lines from tool text output.
- UI and panels: clamps exchange window bounds on shrink, clears session drag state when `dragend` is missed, shows outcome and duration on wait tool groups, refines empty File Tree and Source Control panes and ahead/behind count arrows, and aligns mobile prose list spacing and iOS layout/chip sizing.
- Dependencies: patches Vite and `semver` advisories in the pnpm lockfile.

## [2.2.1] - 2026-12-14

### Added

- Source Control: commit graph with branch lanes and merge parents, diverged-branch and merge-conflict dialogs with "Ask Agent" and "Resolve with Agent" handoff prompts, and fixed-width commit dates.
- Image lightbox and file viewer: display mode menu (Linear / Nearest) with an offscreen sharp-pixel overlay when zooming in, localized across all nine locales.
- Model picker: folds Devin paid `Priority` variants into their base families with a `Priority` toggle across desktop, IDE and mobile clients.
- Mobile (iOS, Android and HarmonyOS): turn fork menu, explicit manual quota refresh, idle subagent state indicator, and embedded inline media viewers (images, video, audio, PDF and documents) on iOS and Android.

### Changed

- Explorer navigation and tool panel tab overflow, unified `QuietBadge` metadata pills across the chat header and settings shell, pinned chats separated from regular chats in the sidebar, and turn durations showing hours on long runs.
- Simplified iOS Dynamic Island status presentation, and placed Delete on the trailing session swipe across mobile clients.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Fixed

- Shared config: wires Antigravity user-global skills through `~/.gemini/config/skills.json` and removes legacy symlinks that `agy` 1.5.29 and later reject under its `<gemini_dir>` protection rule.
- Antigravity and Droid: recovers missing Antigravity model controls after transient startup catalog failures, ignores post-cancel `user_message_chunk` flushes, sniffs real image MIME headers on pasted and attached images, corrects Droid context window sizing, and parses Droid JSON glob and grep hit arrays.
- Engine and storage: preserves concurrent `prefs.json` updates under the file lock, skips redundant transcript rewrites when content is unchanged, throttles mid-turn remote host uploads, bounds spilled bash output to 16 MiB, keeps hook edit advisories inline, and resolves parent (`..`) segments in file viewer paths.
- Transcript windowing and scrolling: carries the lead prompt in `earlier.prompt` so sticky prompts stay visible in windowed views, avoids interrupting wheel scrolls when earlier tools land inside closed folds, and excludes auto-compaction turns from bottom-follow triggers.
- UI and mobile: aligns header content and equalizes stats tiles, restricts the empty-composer "+ Add model" shortcut to the built-in agent, preserves iOS IME composition across empty init frames, keeps native text rendering for wide terminal output on iOS, and refines mobile lightbox paging across image-free transcript windows.

## [2.2.0] - 2026-12-12

### Changed

- Broad performance and power improvements across the desktop app, IDE webviews and engine:
  - Streaming replies now splice growing Markdown lists and tables at settled row boundaries so only the active block re-parses, with checkpointed reveal pacing and linear-time inline math scanning.
  - Lower idle and streaming CPU and GPU load in the webview: the monochrome beam rotor pre-renders once to a cached PNG rotated on the GPU instead of per-frame `@property` repaints and live blur, status orbs share a single canvas per kind, theme and DPR and slow down when unfocused, turn and tool clocks subscribe only to live rows without re-rendering tool history on visibility changes, transcript bottom-follow uses a coarse timer and skips post-land rect loops on WKWebView, and fixed plugin backdrops pause when covered by an opaque layout.
  - Faster session switching and Source Control browsing: recent sessions keep cached views so returning to a kept session applies a patch instead of resending the full transcript, and Source Control shares a bounded commit history cache with a per-locale date formatter.
  - Smoother macOS desktop scrolling and touch input: synthetic smooth wheel ticks pace against `CLOCK_UPTIME_RAW` at each window's display refresh rate instead of a fixed 240 Hz cap, and touch input yields to the page until controls settle to avoid blank holes in large WebKit documents.
  - Engine and transport efficiency: host MCP relay calls run on worker threads, and remote networking upgrades to iroh 1.7 (pinning `tls-ring` for a compact ClientHello) and `simple-dns` 0.13.1 with replayable streams and improved path selection.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview.

### Added

- Public iOS TestFlight beta: Acpira for iPhone is now open for public testing at https://testflight.apple.com/join/8Jt98JRD (pair it with a computer running Acpira via Remote Access).
- Take over SSH host sessions locally: a session on an SSH host whose agent can run on this computer shows a run-location pill and a "Take over on this computer" action in the header and session menu, transferring ownership as a standby copy without promoting on the remote host.
- Single-dollar inline math: webview Markdown renders currency-safe `$...$` inline math expressions.
- Mobile (iOS, Android and HarmonyOS): session list rows support swipe actions, wide Markdown tables format cleanly at phone width, and pending outgoing prompts stay held across the composer.
- Codex Persistent reasoning tier and effort controls: supports the Persistent effort tier across desktop, IDE and mobile clients, and preserves manual effort overrides instead of freezing inferred effort scales.
- Working-tree images render in the file viewer and document Markdown over SSH without requiring a local `/file` URL.
- Computer use: macOS Safari supports typing into background web form fields and live AX hit lookups for browser clicks; Windows sends keys as addressed window messages with a UIA fallback.

### Fixed

- Engine handoff now stops resident plugin trees, joins activation probes before yielding the endpoint, closes idle agents under their leases, and bounds unobserved background tasks and stalled turns.
- Built-in agent goal runs detect no-progress continuations, background jobs add wait and kill actions, and sidekick model sources read the sender's built-in model settings.
- Localized the session takeover and run-location copy across all nine locales, and clarified the compaction notice to note that Acpira cannot trigger compaction while the agent may still compact on its own.

## [2.1.16] - 2026-12-11

### Added

- Tool panel: chat now gets a shared file stage and singleton explorer (switching between Files and Source Control beside open file, diff, terminal, browser and plugin tabs), matching the Files layout.
- Reveal in file tree from chat file links, image menus, panel tabs and Source Control.
- MCP tool rows show the tool name before its server, display call duration, format JSON results, and add a "Show tool call input" setting to display compact JSON arguments at the top of expanded details, across desktop, IDE and mobile clients.
- Factory Droid (1.28.0 and later): sessions compact through Droid's native worker and resume in place.
- Computer use: `computer_act` accepts `screenshot: true` to return a screenshot after an action batch finishes or stops on an error.
- MP4 and WebM attachments preview in the composer before sending.
- Settings → Appearance adds "Hide disconnected icons" to show the SSH hosts and Remote Access foot buttons only while a connection is active.
- Changing the agent on a blank draft keeps its row in place in the session list.
- HarmonyOS: chat adds an account sheet showing the executing engine's accounts and quotas.

### Changed

- Streaming and long sessions do far less work across desktop, IDE and mobile clients: session patches send only appended text suffixes, desktop and IDE webviews open long sessions from the transcript tail and load older exchanges on demand, oversized replies paginate and defer Markdown parsing and highlighting, Source Control virtualizes large change lists, and iOS, Android and HarmonyOS share suffix patches, paged replies and lazy session-list layout.
- Settings: "Open files with" moves under the default agent in General, and the redundant host list under the SSH local-agent switch is removed.
- Balanced the Grok and Droid agent marks across all clients.

### Fixed

- Draft session settings (model, mode and config options) are applied before the first turn runs, on desktop, SSH hosts and phones.
- Accounts: Grok and Kimi CLI login changes are detected automatically, and iOS, Android and HarmonyOS read logins and run quota or removal actions against the session's executing engine instead of showing another machine's accounts.
- Remote hosts: deleted and dropped sessions stay off a host's session list until the host catches up.
- Devin and MCP: tool discovery calls are shown as tool discovery instead of MCP tool calls.
- Antigravity: lazy `ask_agent` calls stay anchored to their relay rows.
- Computer use (macOS): the target overlay stays aligned with its window and skips window animations when switching targets.
- Streamed Markdown reference links stay inert until their definitions complete and no longer replay earlier fades when a late definition arrives.
- Scrolling back to the tail reattaches bottom follow, question card drafts survive switching between cards, cleared quote highlights repaint in WebKit, provider selections stay put until their writes settle, and switches transition colors smoothly.
- Mobile (iOS, Android and HarmonyOS): reopening a folded project resets to its latest sessions, narrow Statistics headers keep the trend reading steady while inspecting columns, paged replies preserve code fences, inline markup, tables and ordered numbering, and malformed session updates recover cleanly.
- iOS: retries loading paired computers after unlock instead of showing first-run setup, keeps long drafts and suggestions clear of the toolbar, holds bottom follow until a drag starts, decodes inline images off the first pass with a loading ring, presents lightbox shares and theme changes reliably on iOS 18, keeps Live Activity content clear of Dynamic Island edges, sizes host tags to their aliases, removes chip backgrounds without Liquid Glass, keeps the compact action's glyph beside its label, and fixes loop observers, chip measuring and sidekick back navigation.
- Raised the `css-what` override to 8.1.0.

## [2.1.15] - 2026-12-09

### Added

- FX (`fx acp`) as a built-in agent: install, sign-in detection, updates from its release feed, its modes and permission levels, and its marks on iOS, Android and HarmonyOS. A message sent mid-turn steers the running turn, and a steer FX drops goes back to the queue.
- Droid's approval levels (normal and the auto levels) show as an approval select beside its working modes, with spec as Plan.
- A remote-tool permission card can allow that tool for the rest of the session, shared with FX's own session allow for the same tool. Only an explicit click records it; full-access auto-answers never do, and read-only modes and hooks still win.
- External-agent sessions can be named with the built-in agent's fast model after the first turn when the CLI sends no title (Settings → General, off by default).
- Subagent personas get a speed tier (standard, fast, ultra fast) and a model picker in Subagents settings, on iOS and Android too. A persona saved with the old fast switch keeps it.
- Plugins can add relays to Remote Access with `relays/set` and read them with `relays/status`. They are kept in memory only and listed read-only in Remote Access settings, without their tokens.
- Tool panel tabs reorder by dragging.
- Each settings page says where it applies: this computer, SSH hosts or the machine running the agent. Usage is renamed Statistics and is in the app menu.
- The session menu copies a session as plain text as well as Markdown.
- Key chords in replies (such as ⌘⇧E) show as key glyphs and still copy as text. Quoted image thumbnails open in the lightbox.
- The remote folder dialog accepts a typed path.
- The built-in agent uses a system prompt variant for GPT-6 models.
- iOS, Android and HarmonyOS: widgets fit the screen, switch to actual size and expand; Fast selects with three tiers offer Ultra Fast; personas are offered through @ on the new-session screen; the session state mark sits before a fixed time column. The iOS Live Activity is redesigned around to-do progress.

### Changed

- New-session pickers in an SSH folder offer only the agents that host can launch, and the host refuses a new session for an agent switched off there.
- Usage-limit alerts carry a title, and Droid's exhausted-quota message is shorter.
- Host group headers in the session list drop the connection dot.
- The phones respond faster: menus are built when first opened, the session list and chat thread cache their lookups and Markdown work, and push, pop and Android's Predictive Back follow the gesture 1:1.

### Fixed

- Stop ends a prompt that is still being staged at once, instead of waiting for an attachment read, a hook or an SSH host that stopped answering.
- Codex: a failed MCP server start is shown once per engine, not again after every resume.
- Antigravity 1.5.26 and later: Acpira's own tools load up front, so agy's lazy MCP loading no longer hides them or costs a schema round trip.
- Droid: factory MCP calls read as remote tools, and `TaskOutput` reads as waiting for its subagent.
- Reopening a session that is still loaded clears its unread mark, on an SSH host's list too.
- Composer plugin frames stay mounted across session switches.
- Desktop app (WebKit): exchanges no longer paint blank for a frame, and a session switch keeps the chat's scroll layer instead of replacing it, which could leave its graphics memory behind.
- Source control: expanding a commit works and grows inside the graph instead of over Changes, and a clean work tree shows a row.
- The @ in the prompt input no longer changes shape while a name is deleted.
- Agent settings list only the config files that exist.
- iOS: engine features and media survive a reconnect, the bar morph stays smooth on tapped push and pop, and process panels fold without a jump. Android: very wide tool output, images and math fall back before they exceed Compose's size limits.
- serde_json is raised to 1.0.157 for RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659.
## [2.1.14] - 2026-12-06

### Added

- A source control tab in the tool panel lists the project folders' repositories, nested ones and their work trees. It stages, unstages, discards to the trash, commits, amends, pulls, pushes and switches branches, on SSH folders too (a paired phone may only read). A commit in the graph opens its files as diff tabs or review cards, and the message box drafts a commit message with the built-in agent's fast model. On the files layout the explorer switches between the tree and source control.
- Oh My Pi (`omp acp`) as a built-in agent: install, updates from omp's release feed, Windows lookup, read-only `plan` for consult rounds, shared config and sign-in labels, on the phones too. Each shell output shows once.
- Droid 1.27.0 and later take steering: a message sent mid-turn joins the running turn, and a refused steer goes back to its place in the queue.
- Renaming a session offers a wand that suggests a title with the built-in agent's fast model, on the desktop and on iOS, Android and HarmonyOS. A missing model source or an empty session says why.
- Sessions on an SSH host can be forked to this machine ("Use this machine's agent") up to the last reply, and their attention rings this machine's chime, notifications and paired phones once.
- The session column foot gets a host button listing the hosts this machine reaches, the machines reaching it over SSH, and failures.
- Remote Access takes own relays, each with its own token, with the public relays as a fallback unless turned off. The lowest-latency relay is picked with direct LAN paths first, and the gateway keeps its UDP port across restarts so phones' saved addresses stay valid. Relays are checked before they are saved, and tokens reach phones in the pairing reply, never typed on the phone or printed in logs.
- The turn in flight on the phone: iOS shows it as a Live Activity on the lock screen and in the Dynamic Island (the gateway needs an APNs key), Android as a Live Update whose notice answers a waiting permission with Allow / Reject.
- Plugins: `rows/set` adds rows to matching project groups of the session list, `view/set` / `view/delete` host memory-only plugin sessions whose composer can be gated or routed to the plugin, `ui/composer` takes attachments and `ui/open` navigates.
- Shortcuts for send, answer submit (from anywhere in the question card) and archive (Cmd+Shift+E). Session rows get an archive toggle on hover.
- Code viewers size their text with Ctrl/⌘ + wheel, kept for every viewer. Panel tabs get a right-click menu to close the others or those to the right.
- Codex: codex-acp 2.x MCP calls are recognised as Acpira's tools, and Codex's computer use reads as computer acts.
- Antigravity: an idle swarm worker waiting on its board reads as standby with its timer stopped, and board reads and swarm status rows are filled from disk.
- iOS, Android and HarmonyOS: a text size setting in five steps, each agent's account quotas on its settings page, SVG files drawn and PDFs read in the file page, and pulling the session list probes the link and resyncs.

### Changed

- Streaming costs less end to end. The engine re-encodes only what a chunk changed, the desktop app and VS Code route and batch messages without scanning whole views, and the chat keeps settled turns stable, renders plain Markdown statically, highlights only the diff rows on screen, loads the browser panel, settings and onboarding as separate chunks, and keeps typing, rows and effects off forced layout.
- Only agents that are switched on and installed are offered where a session starts. A missing CLI comes back by itself once it is found. The phones follow the same rule.
- The plan dock drops the priority glyphs, and its collapsed form keeps one row that swaps with the next entry.
- Effort comes before Fast in model chips on every client, Droid's included. Ergo models carry the AWS mark.
- Computer use hands the front back to the app being worked in when a step brought its target forward.

### Fixed

- A model, mode or option switch that never answers fails after a wait instead of parking prompts, resume and load wait a bounded time, and a turn that ignores cancel has its process closed (a second Stop closes at once). Hermes's bare `not_found` reads as a session gone.
- A session copy promoted from another machine starts on this machine's account, a stalled copy is listed as failed, and taking a copy over stops the owner's running turn so two agents never write one folder.
- Remote Access: a phone's presence probe no longer evicts its live session, and phones redial at once when the network returns, keep a newer healthy link and probe the link on return instead of racing a teardown.
- Droid: Acpira's own tools are recognised under Droid's MCP naming, and `ask_agent` from Droid is tracked as a relay call.
- Storage cleanups run one at a time, and a scan started earlier can no longer overwrite a newer result.
- Plugin frames stay bound when the page moves them.
- Desktop app (WebKit): a reply no longer paints blank on a session switch, scroll edge fades show, a restored screenshot paints at once, and the thread no longer dims while a picked session loads.
- Linux (preview): the AppImage bundles GStreamer so audio playback no longer aborts WebKitGTK, and a window whose web process ended reloads.
- A folder opened under the file tree's sticky stack stays under the pointer.
- Phones: `.mts` files read as TypeScript, text selection and share previews stay stable, an unsent first prompt survives leaving the page, and iOS inline links are hit where they are drawn.

## [2.1.13] - 2026-12-03

### Added

- Plugins can start sessions of their own with `session.start`: the agent, folder, model, config, mode and an optional first prompt apply to that session only, and a full-access pick is refused. `agents.list` and `agents.controls` feed a plugin's own agent and model picker. A start that fails says why and leaves no session behind.
- Plugins with `runtime.dynamicSchedules` in `plugin.json` set schedules of their own while running through `schedules.set` (up to 64 per process), answered by the `*` schedule handler with the schedule's `id`. The plugin card and plugin info list them beside the manifest's schedules.
- `ask_agent`: a summoned CLI runs in a folder on an SSH host as a session of that CLI would there, with its remote calls, rows and permission requests kept on its own round. The host-owned sidekick is offered in SSH folders too, and only sidekicks that can run there are offered.
- `ask_agent`: a summoned CLI idle for five minutes gives its process back when the CLI can resume, and the next round on the thread restores the same native session.
- Sessions on an SSH host: file and image menus offer Download, which copies the host file into this machine's Downloads folder under a free name. Agent videos get a menu with Copy video, which puts the file on the clipboard where the shell can.
- The tool panel's file tree retries a folder whose listing failed from its row, with timeouts and missing folders in plain words. An empty project's tree offers a new file row.
- A session column docked on the right gets the same new session, search and settings foot as the left one. Importing an agent's sessions moves into the section label's actions.
- iOS, Android and HarmonyOS: computer-use calls on one app fold under one head naming the app and the call count, each act lists its steps, and schedule rows show their timer or cadence in words.

### Changed

- Long-open windows hold less memory and do less work out of sight. Settled exchanges far out of view are recycled into boxes of their measured height (open folds, selections, media and running work stay mounted). Cached host replies, review diffs and closed subagent transcripts are capped, and highlight, Mermaid and GIF memory is bounded. Animations and plugin frames pause in blurred windows or out of view, hidden terminals release their WebGL renderer, and the desktop app rescans drag regions and refits panel tab titles only when something changed.
- The engine gives back idle search, usage and SQLite memory, and Claude context reports read session logs in chunks instead of whole.

### Fixed

- An engine handing over to a newer one starts no new plugin, SSH or pool work and waits for its native closes and pending saves before it exits.
- Deleting a session that is still starting stops its process at once, without counting against the agent's health.
- An edit closes the replaced native session once nothing on it is still running, and a failed edit no longer drops a background task's completion.
- Remote access: a page refuses a patch built on another history window and forgets the copies the host evicted.
- Files an agent shows from an SSH host are copied off before the call answers, so a temporary file deleted right after stays viewable.
- Moving a local-run session to another machine starts a fresh native session there, with the retained history in its first prompt.
- Droid: its free-text field folds into its choice question, and typed text sends the other choice beside it, as Droid 1.25.0 requires.
- Fast keeps the chosen reasoning effort when it switches a model variant.
- Copying selected command output in WebKit no longer adds a newline.
- Share images wrap long code lines and show the streamed tail.
- Panel tabs beside the selected tab no longer hide whole short titles.
- Plugins: style overlap warnings appear only for sheets on a shared known hook.
- iOS: the session list keeps its scroll across a brief reconnect, a pairing dropped in the background redials on return instead of flipping to the offline page, and the list mark keeps turning for a send waiting out a reconnect.
- Build tooling: `glob` and `minimatch` are updated for their latest advisories.

## [2.1.12] - 2026-12-01

### Added

- Session rows drag into the composer as attachments. The chip opens that session, and the agent receives its canonical `acpira://session` link to read through `read_session`, whichever CLI it is. Pinned rows drag too.
- Plugin frames take dropped sessions: a frame piece with a `drop` method receives `{ session }` when a session row is dropped on it or sent to it from Send to. A plugin tab that takes drops opens while a held row hovers over it, so the row can go on into the frame.
- Plugins: `openPanelTab` from `@acpira/plugin-ui` (`acpira.openPanelTab` in plain HTML) opens or selects the plugin's own panel tab from its other pieces, while a chat with a tool panel is on screen. A plugin panel tab alone now enables the desktop tool panel.
- Plugins can reload themselves from their local source folder with `ctx.reload()` (also in `sdk.mjs` and `sdk.py`), and `reloadPlugin` from `@acpira/plugin-ui` now works after a click in any active interface frame, not only settings pages. Only the active snapshot may ask, and the reload is recorded with the plugin's provenance and a toast naming the version.
- Settings → Plugins: an enabled tile with a proposal or changed source has an update button that applies the new version in one click.
- `ask_agent`: a nonempty prompt on a thread that is still running steers that round when its CLI can steer, and starts a follow-up otherwise. Guidance queued for a round never reaches a later round of the same thread.
- Codex: commentary between steps is kept apart from the final answer and opens the process fold from its first chunk.
- SSH hosts under local run: the stand-in CLI may read this machine's shared skills under `~/.agents/skills` and `~/.agents/AGENTS.md`. Writes there and reads of `~/.agents/mcp.json` stay refused. Host skills lead the slash menu instead of sinking under the CLI's own list.
- iOS: the context ring breathes while a compaction runs.

### Changed

- Desktop updates and SSH helper downloads fall back to the `dl.acpira.com` mirror when GitHub fails, and SSH helpers then to Open VSX. Each version's `SHA256SUMS` is now signed, and the engine trusts no helper digest from any source before that signature verifies.
- Long chats and large session lists do much less work per stream chunk and per scroll: the session list updates by patches, settled exchanges, markdown and code blocks are reused while a reply streams, the outline and skip layout stop measuring every exchange, and the desktop app hands large engine messages to the page without copying them. Session storage, search and usage indexing are faster too.
- The desktop tool panel stays mounted under Settings and across project-less chats, so browser pages and terminals survive. The active browser tab no longer sleeps on blur or occlusion, background tabs sleep after 30 minutes, and hidden panels stop reading files.
- Settings: a shared skill's reach problem shows as a dim suffix on its title line.
- Rendered Mermaid diagrams are reused when the thread remounts at stream end or on a session switch, instead of being drawn again.

### Fixed

- Edits and forks put the current prompt first, then earlier attachments, then the handed-over history. History slims older tool outputs before dropping rounds and stays under Antigravity's input truncation, so the request itself is never cut. An edit on a fresh session lets go of background tasks from the replaced one.
- A desktop browser tab opened on an SSH folder keeps that folder when switching sessions.
- Cmd/Ctrl+A in the desktop file viewer selects the file instead of the whole window.
- Commands with very long unbroken words, such as base64 written through `echo`, no longer stall the window for seconds. Runs past 1000 characters end in an ellipsis on the row and in the command card.
- A summoned thread's row opens its newest round in the inspector, and a round started while the inspector is open is followed there.
- Plugin frames in the session rail no longer reload and pop in late while the tool panel or session column eases.
- The armed remove button in Settings keeps its rounded corners once it widens.
- iOS: a crash when SwiftUI laid out transcript blocks off the main thread.
- The browser element picker removes its injected script tag before the page hydrates, so server-rendered React pages no longer report a hydration mismatch.
- A steered prompt that ends the folded steps keeps a message gap above the reply, on the desktop and on iOS, Android and HarmonyOS.
- Remote access: a host session whose promotion stopped before Ready (a sign-in or a missing CLI) gives the lease back, so copies sent from the owner are no longer refused meanwhile. Signing in to that agent promotes them again, their queued prompts first.
- Remote access: files a host session shows are staged on paired pages instead of staying bare chips.
- Plugin frames in the macOS desktop header receive hover.
- `curve25519-dalek` is updated to 5.1.0 for RUSTSEC-2026-0620.

### Removed

- The automatic cross-family critic from 2.1.10. The built-in agent no longer sends its plans and edited drafts to a model from another family, and the turn-end gate no longer asks one why work is stuck. Another model is called only when the lead summons the picked sidekick.

## [2.1.11] - 2026-11-28

### Added

- Plugin interface pieces, composer pieces and skin backdrops now show in VS Code and IntelliJ too, not just the desktop app. Hosts without the plugin frame page render a self-contained frame under a stricter no-network policy.
- Plugins: a click in a plugin's own settings page can reload that plugin from its local source with `reloadPlugin` from `@acpira/plugin-ui`. The authorization is bound to the active snapshot and used once.
- SSH hosts under local run: the host's skills for the folder are offered to the stand-in CLI, listed in its note and in the composer's slash menu. A prompt that calls one with `/name` carries its instructions along and is not steered into a running turn.
- Antigravity `schedule` calls show as timer rows (`DurationSeconds`) or recurring schedule rows (`CronExpression`), with the delay or cadence in plain words in every locale.
- A model source in `providers.json` or a plugin can carry its own logo, drawn on its private models. Models a vendor rule already knows keep their vendor's mark, so a gateway serving Claude still shows Claude's.
- The desktop file tree folds a chain of single-folder directories into one row (`main/kotlin/com`).

### Changed

- Settled process chunks in long chats skip style, layout and paint, and dragging the inspector pane no longer re-renders the window until release.
- Attachment pills line up with leading `/command` and `@summon` pills in the composer, sent prompts, queued items and inline editors.

### Fixed

- Antigravity's "Individual quota reached" reply now counts as exhaustion and switches to the next account. An exhausted saved login may overflow onto a plugin's accounts.
- A session kept busy by background work (such as a `tail -f` monitor) reopens on a rotated plugin credential before the next prompt instead of failing its first request after the old ticket lapsed. An automatic `/compact` that hits an expired sign-in does the same.
- An engine started over SSH whose macOS keychain is locked is taken over by the local desktop app or login service, and repeated unlock clicks reopen the unlock terminal instead of being ignored for minutes.
- The engine keeps accepting connections when it runs out of file descriptors, and raises its own open-file limit at start so a LaunchAgent-started engine leaves launchd's low default.
- The desktop app's hidden empty-home composer stays disabled, so a prompt cannot fire before a session lands.
- Wrapping text fields no longer grow a horizontal scrollbar when the page is zoomed in.

## [2.1.10] - 2026-11-27

### Added

- Built-in agent: a critic on another model family checks a plan before its card opens and a draft after edits, and the lead revises once. Read-only turns skip it. From the second round on, the turn-end gate asks the same critic why the work is stuck, and when retries run out it hands off with a summary. It runs when a configured provider has a strong model from another family. `ACPIRA_CRITIC_ENABLED=0` turns it off.
- Built-in agent: models that serve an ultrafast tier offer Ultra Fast next to Fast, billed at the tier served. Speed controls with more than one tier, Devin's Ultrafast included, are a select with stacked bolt glyphs in the composer and the sidekick picker. Boolean Fast stays a switch.
- Antigravity: `/swarm` members and `invoke_subagent` children open as child sessions. Their names, briefs, board posts and completion are read from agy's own records, and an idle child wakes up again on a later turn.
- Antigravity quota refreshes on demand from a button in the account panel and on the agent's settings page. The button stays disabled through a cooldown, since agy reads usage outside ACP.
- Plugin tiles in Settings → Plugins reorder by dragging or Alt+arrow to set load order. Tiles whose commands, model sources, MCP servers, hooks, styles, prompts or skills collide show what loads before and after them.
- SSH hosts under local run: the host `Write` tool can copy a file the CLI produced locally to the host byte for byte, so images and other binary files never pass through the model as base64. Symlink escapes and the engine's private state files are refused, and workspace `beforeEdit` hooks still apply.

### Changed

- **Computer use.** Switching computer use on is the consent: the per-app approval card is gone. The driven window gets a white frame with the agent's own pointer, and clones show the steps of a batch. The overlay sits below anything covering the target and fades once the agent goes idle. Each act's reply names what every step acted on, and the transcript shows the four computer tools as rows on the target app, with each act's steps on a second line. The Windows driver has now run on a real Windows 11 desktop.
- Built-in agent: `bash` folds repetitive build, test and install progress for the model, keeping diagnostics, their context and the summary after saving the raw output to disk. `read` uses compact line-number prefixes. A finished background job is delivered once on the next tool result and dropped on cancel or rewind.
- The composer, inline editors, sent messages and dock cards share one card fill and border. Light themes use a wider luminance step so cards read on both off-white and pure white canvases.
- The composer, question cards and inline editors start their text on the same padding line, so clicking a message to edit no longer nudges the text. The working mode chip is a borderless removable token.
- Mermaid diagrams and images zoom on the GPU in the lightbox and redraw sharp once a zoom settles, both inline and in the lightbox. A pinch on a touch display zooms the diagram under the finger instead of the whole window.
- iOS and Android show a running `/compact` as one compacting row and hide automatic prompts that show nothing.

### Fixed

- Opening a prompt for editing from a card stuck at the top opens the editor where it stands, and the submitted text stays shown until the new turn lands, so the old text no longer flashes back.
- Zoomed Mermaid diagrams render in the mono font instead of Courier in the zoom overlay, the lightbox and Copy image.
- Codex no longer splits streaming prose with config notices re-sent when native subagents spawn.
- The model select's preview of a model never picked before matches what picking it gives, instead of following the live effort.
- After a finished `/compact` the engine waits for fresh usage before compacting again.
- iOS: a long-press menu no longer hides the whole thread behind black. Looping animations on iOS and Android resume in phase when a view returns to screen.

## [2.1.9] - 2026-11-26

### Added

- **Computer use.** Agents can list, read and operate the windows of other desktop apps through Acpira's MCP tools, asking once per app on a card. Password stores, system prompts and Acpira itself are never driven. The `computer` tool group stays off until switched on from its tile on the plugin page. macOS is supported. The Windows driver ships as a preview that has not yet run on a real Windows desktop.
- Installed Antigravity, Grok, Devin, Kimi, OpenCode, Droid and Hermes CLIs are checked against their vendors' release feeds and offer an in-app update. agy and Hermes update in place.
- Antigravity: `/swarm` workers, `invoke_subagent` children and orchestrator planner / executor rounds show as threads and sidekick relay rounds, with their permissions and questions routed into the child.
- Antigravity: `/goal` turns get set and clear controls and an active goal, tracked from the prompt and the agent's completion markers until agy reports goals itself.
- Devin: SWE-2's Standard / Ultrafast speed is the Fast switch in the composer, the sidekick picker and the iOS, Android and HarmonyOS apps.
- Subagents and their groups reorder by dragging.
- Tool rows that only carried a bare agent-control tool name (agy's board, swarm and task tools, claude-agent-acp's agent tools) read as a verb and its target.
- HarmonyOS: sidekick rounds render as a handoff / steps / handback relay, as on the webview and iOS.

### Changed

- Browser panel tabs sleep sooner in hidden or unfocused windows, and a sleeping tab in a visible window shows a placeholder that wakes on a click. An agent navigation wakes it too. The bar no longer warns that a page cannot be picked.
- To-do and question cards line their text, icons and option keys up with the composer text.
- iOS: long replies are split into rows and text views are built on touch, so opening a long session no longer freezes, and state marks at rest no longer redraw every frame. Android: breathing state marks no longer recompose every frame.

### Fixed

- Two in-app agent installs no longer race on the shared Node.js download and npm prefix: the second waits and its buttons name the agent installing.
- Saved Antigravity accounts keep their own token file instead of the OS keyring, and a saved account without a login reports its quota as unavailable. A `session/new` timeout on Antigravity points at the network proxy.
- Every session request of an agent gets the same MCP grant, so agy no longer registers Acpira's server again when its environment changes.
- Dragging a selection out of a dialog onto the backdrop no longer closes it, and a text selection no longer stays stuck after clicking window chrome.
- After an appended turn such as an automatic `/compact`, the gap under the thread on WebKit is right again.
- Widgets sit flush with the thread column.
- A long sidekick task no longer clips the model name in the relay head, on the webview and Android.
- Tencent Hy models carry the Hunyuan mark on every client.
- iOS: a chat opens at its end from the first frame, and the thread no longer jumps back when a row re-measures during a fling or a streamed line.

## [2.1.8] - 2026-11-23

### Added

- **Projects that mix local and SSH folders.** With hosts connected, Add folder in the project dialog offers a local folder or a host, whose folder picker opens over the dialog. Host folders show the host's name and connection dot.
- **Per-host choice of where agents run.** The SSH host dialog lists agents as exceptions with a Local / Remote choice that outranks the agent's own switch for that host only, and the agent page names the hosts that override it.
- SSH host sessions can be filed into this machine's categories. A new session started on a host is filed once its id lands.
- Mermaid diagrams zoom and pan, with an expanded view and a source toggle. Web images in replies and SVG or image previews in the file viewer open in the lightbox on click.
- Settings has an agent priority on Windows: agents run below normal priority by default, or at normal. Lowering applies to running agents at once, raising applies to agents started afterwards. `ACPIRA_AGENT_PRIORITY` overrides it.
- A turn reopened after its reply or continued after a plan times each stretch on its own, so earlier stretches show their own duration instead of a bare Done. Older records keep Done.
- Install and sign-in notices name the SSH host when the session runs on one, and Run on this computer stays offered there.

### Changed

- Summoned agents' returns read as one answer: report, handback and finished children's preview lines drop markdown marks, and the woken reply follows the report rows at their pitch. The iOS, Android and HarmonyOS apps follow.
- In the desktop layout a divider separates New session / Search from the session list, and the column foot keeps only the gear and the devices row. Usage stays under Settings → Usage.
- Category folders show open and shut folder icons and indent one step further. Settings dialog titles use the heading size, and tight nested controls get concentric corners.
- Decorative motion pauses while the window is unfocused and steps at a lower cadence, and the orb and metal ring effects draw on a paced 2D canvas instead of SVG filters, keeping idle and high-refresh windows lighter.
- Handoff packs for large change sets are built without a git process per file, and a long path list no longer overflows the Windows command line.

### Fixed

- A session whose account was removed or vanished moves to another account of that agent instead of stopping on sign-in, and adding an account also unblocks other sessions stuck on sign-in. Login terminals inherit the agent's `agents.json` environment.
- A corrupt `secrets.json` is set aside as `secrets.json.corrupt-<stamp>` on the next key save instead of blocking every key, and the providers view says why a key is missing. Atomic writes sync the temp file before the rename.
- Agents get up to 120 s to answer `initialize`, so cold Node CLIs on loaded Windows machines under antivirus scanning no longer fail to start.
- On Windows, agy's background updater no longer flashes console windows.
- A session id held by two SSH hosts resolves to its newest copy in the list, search and viewer, and moving a session off a host removes the standby copy left there.
- Sending to a session whose standby copy is being promoted shows the prompt at once instead of only Starting…, and a failed promotion keeps the prompt queued beside the error.
- Only finished replies are marked unread, and a crashed turn shows the error dot.
- Cancelling a relay round stops it at once instead of waiting for its connection, sign-in or handoff pack.
- In SSH folders, the built-in agent and plugin profile agents stay native, host tools are named from their MCP metadata, select-based permission modes are honoured for host writes, and a locally run CLI's own plans, skills and step media open from this machine.
- Antigravity: a silent `/compact` after stray work from a detached run is counted, and spilled step files keep their step number in tool rows.
- `BashOutput` rows resolve to the background command they wait on.
- A settled transcript no longer alternates between two scroll positions on WebKit while following the tail, and an upward wheel keeps control.
- Provider form errors show again after a field changes and sit in the footer, and Manage models lists models from the unsaved address and key.
- A repeated shell toast replaces the earlier one instead of stacking. A newly offered plugin card no longer reads as removed. Closing a shrunk docked tool panel no longer jumps.
- iOS: tables, code and diff previews stay inside their cells, and streamed text fades by rendered glyphs per paragraph. Android: a tapped fold stays under the finger while following the bottom. Mobile: a compaction after the reply stays outside the process fold.
- `cookie` in the desktop app is updated to 0.18.3 (RUSTSEC-2026-0594).

## [2.1.7] - 2026-11-22

### Added

- **Usage page.** Settings → Usage adds up every saved session: tokens, working time, the longest turn and the streak, an activity lattice, a trend, and a breakdown by model, agent or project. The chat column's foot has a shortcut beside the gear, and the iOS, Android and HarmonyOS apps show the same page for computers on this version.
- **Categories in the desktop session list.** Each open project lists its latest loose sessions followed by its categories, and a category takes new sessions in that project's folder. Custom section headers drag to reorder like category headers.
- **A CLI's own executable path and a private Node.js.** The agent page can point an agent at a custom executable, with a file picker on desktop, and set a built-in agent back to automatic discovery. An npm install that finds no Node.js offers to download the official portable Node.js LTS into `~/.acpira/runtime/node` and continue. That runtime goes last on PATH, so a system Node.js always wins.
- Images in the lightbox and the share preview zoom with a pinch, on trackpads and touch screens, under the fingers.
- A provider source's models reorder by dragging a row or with Alt+Up / Alt+Down, and the built-in agent's picker follows. Image input that the configuration leaves open is taken from the model catalogue until the editor saves a choice.
- An agent in an SSH folder can open a page with `open_browser`: it opens in this machine's browser panel, with the host's loopback ports tunnelled.
- The Open files with picker shows marks for the system app, VS Code, Zed, Sublime Text and IntelliJ.

### Changed

- **One engine per machine on Windows.** Every shell on Windows now reaches one engine per data folder over an owner-only named pipe, as on macOS and Linux, instead of starting one per window. That engine runs the remote access gateway and winds down the per-window engines left by 2.1.6 and earlier.
- **Installed agents run on this machine in SSH folders by default.** An installed external ACP agent runs locally for SSH folders unless switched off on its page. The built-in agent and CLIs missing here stay on the host. An earlier opt-in list keeps only an explicit opt-in of the built-in agent.
- On narrow desktop windows the settings rail becomes a full-window page like the session drawer, toggled with ⌘B and closed with Esc. The Models page in settings is now called Agents.
- On the macOS desktop app, the traffic lights stay put across layouts, panels, drawers and pages without flickering, and only a density change moves them. The session column's foot moves into the window's corner.
- About shows the version and update status on one line, and subagent and group sections drop their counts.
- The built-in model catalogue is refreshed.

### Fixed

- On Windows, agent CLIs installed through npm, pnpm, scoop, bun, volta, WinGet or agy's installer are found, and refreshing the settings page re-reads PATH and the registry, so a CLI installed meanwhile shows without a restart.
- In an SSH folder, Codex run on this machine keeps Acpira's tools, project shims and stdio MCP servers. Codex 0.170.0 refuses client stdio servers there, so they ride a loopback HTTP bridge.
- Workspace hooks in SSH folders resolve from a Windows machine.
- codex-acp 2.8.0's config, deprecation and false model-mismatch warnings around a resume no longer show in the transcript, and an MCP server that fails to start is reported in a toast instead of an empty turn.
- Antigravity: agy 1.5.13's renamed MCP server alias no longer strips Acpira's tools of their names, cards and SSH routing. A late reply or automatic `/compact` that ends on agy's failure line shows as that error, and an expired sign-in reconnects and continues the task.
- An imported Antigravity login gets a private copy of its token, so agy no longer writes back into the keyring the Antigravity desktop app signs in with. A different identity in the CLI's store adds an account instead of renaming the old one.
- Local run of Antigravity on a saved or plugin account honours that account's folder. On Windows, agy's drive-letter file paths are read as the CLI's own, and the tool guard runs through the desktop app, where a missing guard let tools through.
- Images, videos and widgets a tool shows stay mounted when a fold opens or closes, so later rows no longer flash and video and widget state survives. Long notice titles wrap instead of widening the thread, and connected rail segments stay attached while folds move.
- Blocks inside list items are spaced evenly, and bullets stay beside their text at every density and text size.
- The built-in agent's tile in settings shows only Built in until a version is known.
- On iOS, a session link that launched the app opens once the first paired computer connects instead of reporting the session missing. Long chats open and scroll faster.

## [2.1.6] - 2026-11-20

### Added

- **Plugin accounts.** A plugin can list accounts in an agent's account menu beside the saved ones, with its badge. A session on one starts with the environment the plugin gives it and stays tied to the plugin's process: a changed environment reopens idle sessions on it, and an account the plugin drops, or a plugin that exits, stops the session instead of letting it run on the CLI's own login. Removing one goes to the plugin, and the automatic switch never picks one or moves off it. The plugin SDKs and guide cover `accounts/set`.
- **Saved Antigravity and Droid accounts on Linux and Windows.** Antigravity's login is read from the Windows credential store, and saved Droid logins keep a file pair every system can read.
- **Claude's agent select.** Claude Code's custom agents show as a select beside the modes, on desktop and the phone apps. Claude Code's built-in web-fetch no longer makes it appear when there are no custom agents.
- Settings show an agent's installed CLI version before any session has started, and tell probing, unknown and not installed apart.
- Droid 1.14 streams a Task's child session into its row. A Task still running when the turn answers continues as a background task, Droid's reply after it arrives as a turn of its own, and a background Task closed without text takes the child's last words as its result.
- A turn that fails because the CLI's sign-in expired mid-session (agy 1.5.13 reads its token once) reconnects on the stored credential and continues the task.
- The context report of a session on an SSH host is answered by the host engine, and the context card asks again on open when an earlier report came back empty.

### Changed

- **Local run for any ACP agent.** An agent without a built-in profile runs locally for an SSH folder behind a generic one, while Pi, Hermes and Kimi Code stay on the host. A gate file that cannot be written stops the start, and an SSH folder never falls back to this machine's login when the host engine is missing.
- **The built-in agent's temp files leave the project.** Session temp folders now sit under Acpira's data folder by default. The Temp files setting picks the data folder, the project's `.acpira/tmp` or the system temp folder, existing sessions keep the folder they have, and leftover folders of removed sessions are swept in both places.
- Phone apps group sidekick models into families with their own effort and Fast, and the account sheet's quota bars match desktop. A saved account whose usage read fails greys its last-known bars.
- On the macOS desktop app, the traffic lights stand on the cards' line with the session column's and the settings rail's icons, so they stay put as the column folds or the window narrows. They glide to the explorer's line in the files layout and to the panel's over a narrow window.
- Empty states and sign-in notices say what is missing in a few words, without step-by-step hints.
- Form labels sit inside rounded controls' corners, dialog footers pad evenly, and the popup search line is as tall as the model panel's sidekick band.

### Fixed

- Fast on claude-agent-acp 0.108.1 and codex-acp 2.8.0, which file it under ACP's speed category, works as a model setting again. Ultra Fast tiers stay their own model family, and the models page no longer lists approval levels or Fast selects as model catalogs.
- When Droid's Standard usage runs out, Droid's own switch to a Droid Core model is refused: the turn stops with the exhaustion as its error and the picked model is set back, or, with another saved account, the account switch carries the turn on with the picked model.
- Antigravity 1.5.13's silent `/compact` shows as a finished compaction instead of an empty reply.
- A session whose saved account was removed opens on the account strategy's pick, or the agent's default, instead of asking to sign in.
- On Windows, a WebView2 renderer crash reloads the desktop page instead of leaving Edge's error page, and a toggled fold no longer blanks its image.
- Hosts on Chromium before 138 no longer crash the renderer when stylesheets rebuild during a transition.
- On paired phones, a request past the gateway's stream cap reads busy instead of failing.
- Droid's automatic `/compact` waits for a background command's late reply.
- On Android, the session list keeps its scroll position and filter across navigation.

## [2.1.5] - 2026-11-19

### Added

- **A signed Android APK on every release.** The GitHub Release carries `Acpira-2.1.5-android.apk`, signed with one release key and versioned after Acpira, so each release installs over the last. A debug-signed test build has to be uninstalled before the first one.
- **Any CLI can run locally for an SSH folder.** Local-run profiles replace the Claude and Antigravity special cases: an agent that supports it gets "run here" in settings, and a custom agent opts in with `localRun`. Its native file and command tools stay refused, also when a permission request names them sparsely. `acpira tool-guard <agent>` replaces `agy-guard`, which older hook files still run.
- **Droid accounts and API key accounts.** Droid (Factory) logins save as separate accounts, with the allowance read from Factory's billing limits (macOS). A provider that takes an API key can save a pasted key as an account, checked with the vendor before it is stored. Droid turns now show their token usage.
- Antigravity on `agy acp` 1.5 takes messages sent mid-turn: each goes in as a prompt of its own, waiting while a permission or question card is open. Its free-text "other" answers fold into their choice questions.
- Antigravity 1.5.12's reply after a background command streams into a turn of its own. A stop ends that reply for good, and agy's "The stream was interrupted" note is no longer shown.
- The phone apps get the desktop's Process settings (which step kinds a turn lists, step icons, keeping a finished process open), and open web links in an in-app browser. A long press on a link offers opening it outside and copying it.
- File tabs in the tool panel get the file tree's context menu.
- The stop button and Escape stay while sidekick rounds Acpira summoned are still running, and stop them too.
- Plugins can hear `session.attention` when a session waits on the user, finishes or fails, and `turn.ended` for sessions run on an SSH host. Draft buttons get the draft's attachments and can call models with up to 8 images, a command can be a split chip, a message action's note answer opens in a popover, and a plugin can add read-only rows to the account menu, also for a plugin agent without one of its own.

### Changed

- The sidekick list applies each CLI's own hidden model families and groups effort, Fast and 1M variants under their model. The add-model button on the sidekick rail opens the settings of the CLI being browsed, and the model picker keeps its add-model button in the search field beside a sidekick list.
- Settings read the built-in agent's models from its providers on every visit, and an agent no session has run yet is probed once so its controls show.
- Large attachment previews open in parts instead of in one frame, reopening the docked tool panel no longer lays its tabs out from scratch, and review diffs highlight as soon as their lines arrive, with plain rows when highlighting is slow.
- The to-do dock folds in and out, image results move with an opening fold, the thread fades under a sticky prompt, and a narrow window shows the title alone in its header.
- Dock card controls and composer text line up on the 8px corner line, and dialog footer actions such as remove and refresh are real buttons.
- The pinned adapters move to codex-acp 2.7.0 and claude-agent-acp 0.108.0.

### Fixed

- After Acpira updates a CLI adapter, the agent's live sessions reopen on the new one, at once when idle and after the current turn otherwise. Codex no longer fails every command after an in-app upgrade.
- A Droid request on a managed Gemini model that keeps ending on thinking alone shows each retry, and a second identical cut stops it with advice instead of looping.
- An approval level picked after the mode / approval split wins over a mode remembered from before it.
- Opening a session of a disconnected SSH host connects the host, and says why if that fails within 30 seconds.
- On the phone apps, a new session passes over the built-in agent while it has no model source. On iOS, a fold tapped while a running turn is followed stays under the finger.
- A turn shows one card per offered plugin, and a removed plugin's card reads removed with a disabled button.
- Asking to stop a sidekick that has already ended says how its last round ended instead of "nothing to stop".
- Windows CLI install scripts keep their exit codes and readable error output.

## [2.1.4] - 2026-11-17

### Added

- **Long sessions open fast on paired phones.** iOS, Android and HarmonyOS open a long session at its tail and load earlier parts as the reader nears the top, keeping their place when one lands. The engine sends only the turns that changed. An older phone app that cannot take a session this large is told to update instead of losing the link.
- **Codex in SSH folders.** Codex runs locally while its commands and file edits run on the SSH host, and joins the local-run switch in settings. Claude Code running locally for an SSH host also gets MultiEdit, LS and background Bash there.
- **Sidekicks filed by CLI.** When sidekick models come from two or more CLIs, the desktop sidekick panel gets a rail of CLI marks and lists the open CLI's models by channel, and search covers every CLI. The phone apps lead with a CLI pick the same way.
- Devin's Fusion pairs read as a lead plus Devin's own sidekick: the chip and model panel name both, switch between the sidekicks Devin pairs with the lead, and the sidekick's calls show as relay rounds.
- Antigravity accounts show their quota: Gemini and Claude/GPT groups as 5-hour and weekly windows. The last known bars stay, greyed with the problem, when a re-read fails.
- Plugins can add buttons under each typed prompt and on the transcript's selection bar.
- A long file write from the built-in agent shows as under way, with its file, as soon as the model names the path.
- On the phone apps, the working modes lead the `/` list beside an approval control, and the mode in force shows as a pill that leaves it on a tap. Only the newest reply shows its action row; a tap opens an older reply's row. Screen readers keep every row.

### Changed

- Antigravity under full access runs with edits accepted and Acpira approving the rest, so `git pull` and commits work. Its file tools are refused outside its own files in SSH folders.
- An Antigravity account saved in 2.1.3 needs to sign in again: saved accounts now keep their files in a layout `agy` also reads quota from.
- The composer beam lights only while the window is focused and input is recent, and the orb and metal ring cost less to draw in WebKit.
- Popup lists scroll without a bar. The desktop sheet title and header buttons line up with the cards' edges, and session rows open on a single finger tap.
- English interface text no longer uses semicolons.

### Fixed

- A desktop update already verified stays installable while a newer one downloads, and an older install without a delta jumps straight to the latest full package.
- An Antigravity reply written after a background command keeps its turn open until the model finishes, and a prompt sent meanwhile waits behind it.
- A restored session that brings nothing new no longer leaves the thread treating every later update as restored history.
- The Android app reads mirrored sessions again, and reads pairing codes from dark-theme cards with zxing-cpp. Its toast follows the theme.
- On iOS, a computer that does not answer after a switch shows as offline, a composer picker wins over a folder menu opened in the same tap, and wide inline code no longer leaves an empty chip on the line before.
- A shared reply's watermark sits inside the sheet's rounded corner, and the sidekick flip no longer shows its front face in screenshots.

## [2.1.3] - 2026-11-16

### Added

- **Every CLI session gets a sidekick pick.** When a CLI offers no sidekick of its own and has Acpira's tools, the session offers one as `<agent>/<model>`: the sidekick runs in that CLI, and the lead hears of a new pick ahead of the next prompt. A read-only session whose sidekick CLI has no read-only mode refuses the round. Relay rows on the desktop and the phone apps carry the sidekick CLI's mark when it differs from the session's.
- **Antigravity in SSH folders.** Antigravity runs locally with its own workspace tools blocked, and project tools, files and the host's instructions come from the SSH host through Acpira's tools.
- Antigravity logins can be saved as separate accounts on macOS; conversations, settings and MCP configuration stay shared with the regular `~/.gemini`.
- An Antigravity command left running in the background stays a background task, and the reply the model writes after it is read back into the transcript. Antigravity's MCP calls show as the tools they call.
- Claude and Antigravity show their permission levels as an approval select beside the working modes; Plan returns to the level it left. Antigravity has no full-access mode over ACP, so full access runs in auto with Acpira approving what still asks.
- On an SSH host, a session can install a missing CLI with progress and a failure log, and terminal sign-ins open a local terminal on the host. Sessions waiting for the CLI start once it is installed.
- Each machine connected to an SSH host keeps its own built-in agent model sources and keys there; a built-in agent session uses the settings of whoever sent its last prompt.
- A model the model panel has never seen offers the live reasoning levels, marked as a guess.
- Pinned sessions offer Move to category; filing one unpins it.
- The phone apps (iOS, Android and HarmonyOS) say why a session cannot open, with a retry, instead of an endless spinner.

### Changed

- Over remote access and SSH, controls and ordinary requests stay ahead of large uploads, and native session logs sync only what changed.
- Menu lists no longer reserve a scrollbar gutter, so rows keep the same inset on both sides.
- Blocks inside list items are spaced like the rest of a reply, and code blocks reserve their scrollbar height.
- Fixed key hints use the platform's notation.

### Fixed

- A new session in an SSH folder starts with an agent the host can run, and the start page lists only those, instead of opening a missing-CLI error.
- A prompt with a large dropped file, or a large paste into a terminal, on an SSH host no longer ends the connection.
- An interrupted download of the SSH helper resumes instead of starting over, and Windows clients identify their machine to the host.
- A new sign-in replaces a terminal sign-in still waiting, and sign-in and import stay available after the view reloads.
- Rolling DeepSeek model ids resolve to their catalogue entries, and a model's confirmed reasoning levels replace estimated ones without losing the saved pick.
- An agent configured with an absolute path to a built-in launcher keeps its built-in behaviour and update offer, and runs from that path.
- A reopened session restores its folds and plan without animating them.
- A reply screenshot keeps the card's full height.
- On Windows, the compaction label no longer flashes coloured fringes.
- A short selected tool panel tab keeps its natural width, desktop sheet titles line up with the window controls, and the docked subagent inspector's close sits at the trailing edge off macOS.
- On iOS before 26, bar buttons and the back button get a glass base; a paired link that drops while the app is in front reconnects; selecting text no longer shows a blank link preview.

## [2.1.2] - 2026-11-15

### Added

- **Keyboard shortcuts can be customized.** A Shortcuts settings page records, unbinds and resets every shortcut, and the desktop menu follows the same bindings. New shortcuts find text in the conversation, quick open files, go to the next or previous session and to the next one needing attention. The desktop menu gains Quick Open, Close, Terminal and All Changes, Close closes the current tab before the window, and CmdOrCtrl+B toggles the left column.
- VS Code and IntelliJ get a Focus Chat Input command (Cmd/Ctrl+Esc) that moves between the editor and the chat input; Alt+K adds the editor selection to the chat.
- Appearance settings choose which process steps show (thinking, commentary, reads, commands, edits, other tools), can keep the process open once a turn ends, can draw steps as beads without icons, set the chat width from narrow to full, and wrap long lines in code blocks. Folded projects can show the agent marks their sessions use most.
- Each model remembers its own parameters: switching back to a model restores its reasoning level and other picks, and the model panel shows every row's level and Fast with a menu of its parameters.
- Plan, Raw, Team and Compact lead the `/` menu and run at once, and Shift+Tab cycles the working mode. An agent whose approval is its own control shows it as one chip with a shield per level, and a working mode shows as a removable pill.
- The phone apps (iOS, Android and HarmonyOS) create, rename, fold, reorder and delete project sections like the desktop, falling back to a local copy offline. Folder pickers and Move to project list the custom sections first, and an empty section stays listed so a project can be filed into it.
- Settings fields carry a one-line description.
- Tab lists and radio groups are one tab stop and move with the arrow keys.
- The file viewer marks changed lines with signs and tints like the transcript diff.
- Thinking Machines and Recursive models show their vendors' marks.

### Changed

- **Antigravity runs the Antigravity CLI's own `agy acp`** instead of Google's separate `agy_acp_server` package. Acpira installs `agy` with Google's install script and signs in through the CLI's terminal login, which shares the login of the interactive `agy` CLI. The managed `agy_acp_server` install and `acpira install-agent` are gone.
- On the phone, a reply screenshot is drawn at the desktop width and opens framed in the image viewer, clear of the bars and screen edges until zoomed.
- Buttons share one outline look, with the primary one firmer, on the desktop and the phone apps. Alerts, notices, permission and question cards share one layout and move their actions to a footer strip when narrow; Allow once reads as Allow.
- The transcript's rows, lists and replies sit closer together.
- Steering is described as joining the running turn, on Acpira, Claude and Codex.
- The HarmonyOS app builds against SDK 26 and uses the system's immersive material for its glass bars.
- Shimmer, beam and ring glow animations cost less in WebKit.

### Fixed

- An Antigravity turn that fails ends with its error instead of a reply, a command row keeps only the command's output, and a session `agy` cannot resume gets a fresh native session.
- An in-app install of an npm agent no longer fails on a stale npm backup folder left by an earlier run.
- A reply screenshot shows the reply's body and media whatever folds the reader left open.
- A markdown image shows its file name until the image has been read, instead of an empty box.
- Over remote access, the host keeps its own model sources when a client syncs its list.
- Opening a session on an SSH host waits briefly for its first view instead of starting empty.
- The HarmonyOS app reads the desktop's dotted pairing code.

## [2.1.1] - 2026-11-13

### Added

- The phone apps (iOS, Android and HarmonyOS) take reply screenshots: the action on a turn row draws the reply as a watermarked card and opens it in the chat's image viewer, from where it can be saved or shared.
- The reply screenshot preview zooms with the wheel, pans by dragging and resets on a double click, like the image viewer. The card frames its sheet and names Acpira in the watermark instead of the session, and the screenshot action sits ahead of fork.
- Picking a session in the list selects it at once while its transcript loads, instead of waiting with the old thread selected.

### Changed

- On wide phone and tablet windows, the sidebar and thread are laid out like the desktop column, the filter leads the sidebar's bar, and the pairing form gets a wide column with a growing camera card.
- On short or wide phone windows, pages leave out their less important pieces and then scroll instead of squashing them; the new-session ring scales down and the pairing code page stays usable with the keyboard up.
- Android and HarmonyOS fade scrolled content under the top and bottom bars.

### Fixed

- Reading back through a long session no longer jumps: history slices wait while the transcript is scrolled and keep the reading position when they land, a re-wrap after a width change keeps the block being read in place, and a long process fold renders in parts.
- A steer sent from the composer no longer flashes up as a queued follow-up while it is being injected; it shows in the queue only when it stays there.
- The model chip no longer flashes its full label for a frame after a pick that no longer fits.
- The narrow header's title and subtitle fit the 40 px bar.
- The reply screenshot keeps its bottom border in WebKit (the desktop app and Safari).
- On Windows, allowing remote access on the local network writes the firewall rules directly instead of through an encoded PowerShell command, which some security software blocks.
- On iOS, typing Chinese (or any input method with marked text) in the composer no longer moves the caret before the characters being composed, and an edited queue item or a longer multi-byte replacement no longer crashes the app on iOS 18.
- On iOS, a transcript row laid out before the app theme applied no longer draws a light bubble in a dark chat, and pages opened from a sliding sidebar fold it away.
- On Android, running clocks keep ticking after a reconnect.
- On HarmonyOS, scanning a pairing code shown on a dark-themed desktop works.

## [2.1.0] - 2026-11-12

### Added

- **Sessions are stored in a SQLite database.** Transcripts move into `sessions.db` in the sessions folder as compressed rows, one session at a time on its first save after this update; a session that is never saved again stays in its file. A save writes only what changed (a debounced save of a 21 MB session takes about 8 ms instead of 200 ms), and the session list, search, the Storage page and the model and mode chips read only the rows they need. A migrated session keeps a small `<id>.json` that versions before 2.1.0 can still list and open, plus a compressed copy of its old file for when the database cannot be opened. A damaged database is set aside and the record files take over. `ACPIRA_STORE=files` writes whole record files again, and `acpira store revert <id>` moves one session back to its file. A data folder created by 2.1.0 or later keeps its sessions in the database alone, with no `<id>.json` at all; versions before 2.1.0 show no sessions in such a folder.
- **The file tree in the tool panel creates, renames and deletes entries.** Its context menu adds a file or folder, renames or moves one, and deletes it, never over an existing entry or outside the project. A delete goes to the system trash on this computer and is final on an SSH host. The menu also copies paths and opens a folder in the terminal. Paired devices cannot make these edits.
- **A session copy another computer left in an SSH host's folder can be continued from Acpira on the host.** Sending, editing or a list edit there takes the copy over, resuming the built-in agent's synced log when there is one. The computer it came from then follows the host's session, keeps anything it added meanwhile as a separate branch, and never deletes the host's session.
- A running command inside a subagent's transcript can be stopped from the subagent inspector, except for summoned agents in an SSH folder that runs locally.
- A question from a summoned agent goes to the agent that summoned it first; the question card reaches the user only when that agent cannot answer. `ask_agent` takes `early`, delivering each round's reply as soon as it ends and naming the rounds still running so the caller can stop them.
- Model sources read a model's fast tier from the endpoint's model list. Refreshing an agent re-detects every source's models and says how many are new.
- The phone apps say why a paired computer could not be reached (no network, relay blocked, Acpira not answering, version mismatch) and show the details on tap.
- The new-session agent picker for an SSH folder offers agents by the host's own installed CLIs.
- Exporting, copying or reading (`read_session`) a session an SSH host runs on its own asks the host for the record when none is stored here.
- The built-in agent runs a skill's `bin` commands by name, on this computer and on an SSH host; a newly added skill works at once.
- A relative file link that is not in the session folder is looked up under the project's other folders, then the folders above them. Absolute, `~` and `./` or `../` paths still mean exactly what they say.
- Reply screenshots include videos (at their first frame), animated GIFs and widgets, and leave reasoning rows out. The card frames the reply on a darker sheet with a watermark line, and the action is now called Screenshot.

### Changed

- **A session whose native agent session is lost gets a fresh one instead of turning read-only.** When the agent's own session is gone, cannot be resumed or the agent has no restore, Acpira starts a new native session in place and hands the transcript so far over with the next prompt. Edits and retries right afterwards hand over only the shortened history.
- The composer toolbar no longer has a summon menu: typing `@` lists the agents and starts a summon.
- Long session lists and long process folds opened by hand render in parts, so they open without a stall.
- The macOS desktop app's header line is 40 px tall, with the window buttons centred on it.
- Managed native agent installs, such as Antigravity's, live in `installs/` in the data folder instead of `agents/`. An existing install moves on first use.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview. GNOME and Plasma on Wayland, NVIDIA drivers, input methods and fractional scaling are not checked yet.

### Fixed

- A model pick carries across the ids one model goes by, such as Claude's `fable` and `fable[1m]`, in replayed turn settings, remembered picks and edits.
- Paired devices are no longer left without a computer when the engine running remote access retires: a successor engine starts.
- A turn label naming a model that is no longer listed drops the model source's prefix.
- In the desktop app, dragging a session row no longer lights the folder drop frame.
- Pressing a row while the transcript grows above it keeps the press on that row, a hidden anchor no longer scrolls the thread to the top, and pinned prompts close the gap under the header.
- The wide transcript column sits on a whole pixel, so the turn mark no longer twitches when a fold opens at odd window widths.
- In a narrow composer, the item kept for the overflow menu no longer runs under the send button.
- On iOS 18, the composer caret no longer gets stuck past the end of the text after an outside change.
- On iOS, the pill behind a `/command` or `@name` in the prompt being written sits on its text instead of slightly low, Chinese lines included.

## [2.0.12] - 2026-11-11

### Added

- **A running command can be stopped on its own.** A command row that is still running shows a stop square. Stopping it ends that command alone: the agent reads a failed call and the turn goes on. It is offered on macOS and Linux while the agent's process is alive, and in Claude sessions on an SSH host, where it cancels the remote call. The phone apps stop a command from its row too. Windows has no such stop yet.
- **A reply or a selection can be shared as a screenshot.** Share on an agent's reply and in the selection toolbar renders the text into a card footed by the session title, the model family and its vendor mark. The preview copies the image or saves it as a PNG through the save dialog of the desktop app or VS Code.
- **Model sources follow this computer to its SSH hosts.** A session an SSH host runs reads the host's own model sources, which no settings page here could edit. This computer's sources and their keys are now copied to every connected host, on connect and after each edit. This is on by default, so after this update the keys reach a host the next time it connects. "Carry model sources" in a host's Connections page turns it off and takes back what was brought. A source the host already had under the same id is kept and comes back, and loopback addresses and local-server presets never travel.
- Account quota shows Claude's weekly Fable allowance.
- Adapter updates for Claude and Codex are offered up to npm's latest version, not only the version Acpira pins, since new models reach the model list only through a newer adapter. The pinned version stays the floor and is what a machine without npm gets.
- In the desktop app, a page an agent opens lands in the tool panel of the session that asked for it, in the background when that session is off screen.
- A plugin can answer an open question card through `session/act`. Permission answers stay refused, and an answer to a card that is no longer open is an error.
- The phone apps play haptics on send and stop, permission and plan answers, question picks, copy buttons, pairing results and a turn ending in the open chat. Widgets shown by `show_widget` can send prompts from the phone, as they do on the computer.
- On iOS, a paired computer shows its Acpira version, a sent prompt shows its quotes as a read-only chip, and an `acpira://pair/demo` link enters the demo.

### Changed

- The macOS desktop app declares macOS 15 as its minimum system version instead of macOS 26. The system WebKit is the real floor.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview. GNOME and Plasma on Wayland, NVIDIA drivers, input methods and fractional scaling are not checked yet.

### Fixed

- **Agents no longer fail with `Operation not permitted` after a desktop update on macOS.** Swapping the app bundle took the privacy grants away from the engine still running under the old one, so Claude Code, Droid and the built-in agent could not read external volumes or protected folders until the engine restarted. The engine now notices its launcher was replaced and, once nothing is running, hands over to a fresh engine under the new bundle.
- A Claude subagent that keeps running after its parent's turn ended on its own is no longer marked disconnected. The rest of its stream and its final state still arrive. A stopped or failed turn still cuts it.
- Workspace hooks no longer count a commit made or undone during a turn, such as by another session, as that turn's file changes. This holds on an SSH host too.
- Moving a built-in agent session to another folder recomposes its system prompt, so the next turn names the new folder and its `AGENTS.md` instead of the old ones.
- A read that mixes text and image files shows each picture on its own file row, also when the adapter leaves out the image's path.
- A turn's output speed leaves out the time it spent waiting: compaction, an API retry, an unanswered permission or question card, running subagents and a pending wakeup.
- A session shows as working while its first prompt waits to start.
- Claude sessions on an SSH host no longer all fail with `spawn EACCES` when a folder under the data root's `remote` cannot be entered by its owner. The folder is reopened, and a start error names the start folder when that is what cannot be entered.
- Claude's own ultracode switch no longer shows beside the Ultra effort level.
- An `agents.json` entry that reuses a built-in agent's id and command keeps the built-in's install line and update offer.
- A fold animating in a thread that fits its viewport no longer twitches every row, the goal strip's button stays inside the exchange when it comes last, and the sidekick chip's live dot is no longer clipped flat.
- On the phone, file rows and video attachments open over a paired link, tapping a navigation twice opens one page, and a live session's list row takes its date from the computer.
- On iOS, opening a chat or a fold with hundreds of steps no longer freezes the phone: an open fold draws its newest steps under an "earlier steps" row. Long tables draw a page of rows at a time, a very large command output no longer crashes the app, an oversized animation is turned down, the tapped attachment is the one removed, and a subagent row's detail lines no longer draw over the next row.

## [2.0.11] - 2026-11-09

### Added

- **The desktop app follows a finger on macOS touch displays.** Dragging the title bar with a finger moves the window, and a finger pinch steps the View menu zoom. A trackpad pinch behaves as before.
- Settings' About page opens acpira.com first. The READMEs, the VS Code and JetBrains listings, the desktop app and the Windows signature now point to acpira.com instead of the repository.

### Changed

- The Appearance switch that links the context report to the transcript is now off by default.

### Fixed

- **On macOS, Acpira holds privacy grants as one app.** With the desktop app installed in Applications, the engine, remote access and every command an agent runs are charged to Acpira.app. App Management, Screen Recording and the other lists show Acpira once, and updates keep the grants. The switch happens when the engine next starts, such as after this update. Without the desktop app, the engine stays under the `Acpira Engine` launcher, which now shows the Acpira icon. A grant given only to `Acpira Engine` is asked once more for Acpira.app. Leftover rows from earlier versions (`acpira`, `acpira-gateway`, `Acpira Engine`) are no longer used and can be removed with "−" in System Settings.
- Replacing the desktop app, by its own update or a local install, no longer drops the grants of an engine still running from the old copy. The old copy is moved aside and deleted once nothing runs from it.
- Remote access still starts at login after the desktop app is moved or deleted.
- With the context report linked to the transcript, a call under a closed fold lights only that fold's head row instead of half the thread. Hovering a call whose row is off screen leaves the thread in place, picking one scrolls to it even under a pinned prompt, and a dimmed pinned prompt no longer shows rows through it.
- In a session on an SSH host, editing an earlier message runs on the host, and a stale edit or the finished turn reaches the page that asked. Plans and other files outside the project open in the viewer on the host too.
- A refused reply counts as a failure in summaries and forks. The built-in agent's compaction no longer keeps a filter notice as the summary, and forking a session whose last reply was refused hands its request over like a failed reply.
- Dragging the edge of the subagent pane or the session column moves only that edge. Before, the tool panel's far edge moved instead.
- Following an in-page link in the browser panel, such as a footnote, no longer turns off element picking and history for that page.
- Reading above the end of a streaming reply no longer twitches the thread by a pixel as content grows below.
- Droid's Fast Mode models read as the fast variant. Droid's autonomy levels and Hermes's edit modes show the access they actually grant.
- The reply and prompt action rows leave room around their buttons, and the session moved toast shows a plain folder icon.

## [2.0.10] - 2026-11-08

### Added

- **Factory Droid and Hermes Agent are built-in agents.** Droid runs as `droid exec --output-format acp`, and the copy bundled with the Factory desktop app is found too. Hermes runs as `hermes acp`, and its model list shows as an ordinary model picker. Both get their marks, mode icons, sign-in methods and shared-config reach. Droid's Spec mode counts as read-only and Auto (High) as full access.
- **Account menus and settings offer the CLI's own sign-in.** When a CLI's login is missing or expired, the account panel, the narrow window's account menu and the agent's settings offer a sign-in. Adding an account for an agent outside the account layer runs its login command in a terminal, such as `kimi login`. A locked keychain turns the account header's action into Unlock.
- **The context report links to the transcript.** Hovering or picking a call in the report lights its row in the thread and dims the rest, with a switch in Appearance. Claude Code sessions show Claude Code's own split of system prompt, tools, MCP, memory files and skills, read without a model call. Conversation parts are shaded by what they hold, with a key under the map.
- **A paired phone can download any project file.** Files up to the link's blob limit download to the phone and resume after a dropped link. On iOS, videos and pictures open in Quick Look, and video cards show their download progress.
- The export toast can show the exported file in Finder, Explorer or the Linux file manager.
- An update dot on the app menu leads into Settings, which opens straight on the page that has the update.

### Changed

- Account rows share one layout: a state dot with its reason as the tooltip, the identity with its plan as a tag, and quota bars under it. The phone's account sheet no longer offers "+", since adding a login needs the computer's terminal.
- Every settings card, including cards inside dialogs, uses the same fill.
- The phone's pairing sentence sits centred between its glyph and its action.
- The Linux desktop packages (deb, rpm and AppImage) remain a preview. GNOME and Plasma on Wayland, NVIDIA drivers, input methods and fractional scaling are not checked yet.

### Fixed

- On macOS, Screen Recording and other privacy grants are no longer asked again after each update. Every engine start runs through one fixed `Acpira Engine` launcher under `~/.acpira/engine/launcher`, so macOS keeps the grants.
- Paired phones connect while Clash, sing-box or Surge route traffic through a TUN on macOS or Windows. The gateway binds the physical interface and resolves names over DNS over TLS, and it restarts on a fresh endpoint when the network changes under it.
- A prompt that fails with rejected credentials asks for a sign-in, whatever error code the provider uses, such as Grok's 401 answer. Sign-in methods are offered before API-key ones.
- Workspace hooks find node, python and Homebrew tools when the engine was started from the Dock or at login.
- A reply flooded with `<br>` tags no longer freezes or kills the phone app. Long replies draw a page of blocks at a time, with a "more" line for the rest.
- Code highlighting on iOS retries a line that ran past the highlighter's time limit instead of keeping it in one colour.
- A chat following its newest output no longer jitters by a pixel in the desktop app and other WebKit views.
- Typing in a menu's search box no longer nudges the whole window.

### Removed

- The ChatGPT conversation mirror is gone: the Connect ChatGPT Session command, the ChatGPT entry in Settings → Connections, the `acpira bridge` CLI and the ChatGPT channel in session lists. Mirrors already written under `~/.acpira/bridges/chatgpt` are no longer listed and stay on disk untouched.

### Security

- Dependencies flagged by the npm and RustSec advisory databases are patched, including KaTeX 0.19.1. Every push and a daily schedule now audit the Node and Rust lockfiles.

## [2.0.9] - 2026-11-06

### Added

- **A desktop project can hold several folders.** Edit project in a project header's menu gives the project a name of its own and adds further folders. Sessions run in the primary folder, and agents that support ACP `additionalDirectories` get the other folders each time a session opens; the built-in agent names them in its environment section. Sessions from every folder list under the project, and a file in another folder opens with that folder's git changes. A project on an SSH host keeps one folder.
- **Every agent's context card shows what fills it.** For agents that report no split, the engine estimates the parts from the transcript since the last compaction, scaled to the agent's figure, and shows the rest as the agent's own part. Claude Code's split comes from its own session log and Grok's from its session info. Sessions without a running agent get the estimate too, and the built-in agent shows its restored context after a reopen before its next call. Estimates are marked as such and have no raw request.
- **A paired phone can add projects and models.** It browses the computer's folders to add a project, and can add, edit or remove the built-in agent's model sources. A key typed on the phone is stored on the computer and never sent back. The agent-wide switches stay on the computer.

### Changed

- A new session in an SSH host folder lists the models of the host's CLI when the agent runs in the host's engine, and keeps the last list while the host is away.
- In Settings, the agent tiles slide into place while one is dragged, and the dragged tile follows the pointer.
- Settings rows are shorter.

### Fixed

- A history prompt closed with an unsent edit shows the edited text and attachments instead of the original.
- Opening an SSH host session from a paired phone while the desktop shows it clears its unread mark.
- OpenAI-compatible streams that send an empty message beside every reasoning delta keep one Thinking row instead of starting a new one per batch.

## [2.0.8] - 2026-11-05

### Added

- **See what fills the built-in agent's context.** The context ring's card splits the last request into system prompt, tools, instruction files, skills, MCP and conversation. In the desktop app, View report opens a Context tab in the tool panel with a treemap and a tree of every part, and each leaf opens what was sent. After a compaction the parts are estimates until the next call.
- **Every model-facing text of the built-in agent can be overridden.** The system prompt, mode notes, plan, compaction, goal and title texts, MCP instructions and sidekick notes are Markdown files. A same-name file in `~/.acpira/prompts`, a plugin's prompt folder or the project's `.acpira/prompts` replaces them, and a `name@family` file targets one model family.
- **The built-in agent keeps its temp files in the project.** Commands and writes get the session's own folder under `.acpira/tmp/` as their temp directory, and it is removed with the session. The Temp files in the project switch on the agent's settings page turns it off. Remote and SSH sessions do not use one.

### Changed

- **The sidekick works with the lead's access.** Every sidekick round takes the root session's mode and approval level, and a running round follows a change at once. The composer's hint now says the sidekick does the work while the lead plans and reviews.
- **Consults stay read-only.** The built-in agent offers a Read-only mode to summoned sessions, so a consult no longer lands in Plan mode and ends in an approval. A consulted agent's request to leave its mode, such as Claude Code's ExitPlanMode, is declined without a card.
- **Prompt overrides moved.** Files in `~/.agents/acpira/prompts` or a project's `.agents/acpira/prompts` are no longer read. Move them to `~/.acpira/prompts` or `.acpira/prompts`, and rename `base.md` to `system.md`.
- The Windows desktop app and the Windows engines in the VS Code and IntelliJ packages are Authenticode-signed, so Smart App Control lets them run.
- Turns under ten seconds show tenths in the stats card, like finished commands. The shortest duration reads 0.1 s instead of <0.1 s.
- The add-model button sits at the end of the model search.

### Fixed

- Effort and other model parameters apply to the model a switch selects. While the switch is in flight, the controls follow the target model, and picks made meanwhile are checked once it lands.
- A Claude Code subagent resumed with SendMessage reads as that agent's thread, with a round label in the subagent list. This also holds when the adapter never announces the resumed run after a session resume.
- `ask_agent` accepts an empty answer list sent with a plain follow-up, which clients that fill every schema field send.
- Built-in model source settings no longer drop a toggle when a dialog closes or a reply arrives late. A legacy hidden-model list no longer hides models enabled in `providers.json`, and a keyless custom source is no longer flagged as missing a key.
- Clicking beside a session group header's actions toggles the group.
- The add-host dialog's cards fit their rows.

## [2.0.7] - 2026-11-04

### Added

- **Add models from the model panel.** The panel's header has an Add chip for every agent. It opens that agent's settings on Models, or on Sources for the built-in agent.
- **The built-in agent's sidekick has its own Fast switch** while its model offers a fast tier, saved with the session and tagged on the chip. A lone model's panel fits on one row with a short effort scale.
- **Remote access names a blocked network on Windows.** When Windows Firewall turns away devices on this network, the pairing card offers an Allow button. While no relay is reachable it asks to join the same Wi-Fi.
- The built-in agent's Raw mode settings apply to sessions already open, and an edited Raw system prompt applies from the next message.
- The desktop app's window drags from the settings page's title strip.

### Changed

- **One engine per machine on macOS and Linux.** VS Code, the desktop app, IntelliJ and SSH peers share it, running from a copy under `~/.acpira/engine/`. A newer build takes over while the older one finishes its running turns, and a window whose engine was replaced offers a reload. Windows keeps one engine per shell.
- **Remote access runs inside the engine.** The separate `acpira-gateway` program is gone, and the login service starts the engine instead. A gateway left by 2.0.6 or older is stopped when the new engine takes over.
- Output speed leaves out tool waits and background waits, and Claude Code's tool rows carry their timing.
- Pairing addresses leave out WSL, Hyper-V, VM bridge and proxy TUN adapters on Linux and Windows.
- Paired devices receive session list changes as patches instead of the whole list.
- Long transcripts skip style, layout and paint for exchanges out of sight, except in WebKit.
- The Linux AppImage, still a preview, is compressed with zstd.

### Fixed

- A session whose agent does not answer its start within 90 seconds fails instead of waiting forever.
- A settings file that never opens no longer wedges a session's start.
- Editing a message in a session another engine runs takes effect in that engine.
- Toasts and other engine messages use the language of the window that asked, and a missing file link is reported in that language instead of the OS opener's error.
- The built-in agent runs the default model it shows when the session's model was switched off.
- An open history editor shows newly added models without losing its picks, and a failed history edit is reported in the composer's toast.
- `show_widget` frames can play `data:` audio.
- A plan with a single to-do shows it without a fold.
- The About page in Settings is titled About.

## [2.0.6] - 2026-11-02

### Added

- **Linux desktop app, preview.** Each release ships x64 deb, rpm and AppImage packages, built on Ubuntu 22.04. They have no in-app updates yet.
- **Widgets can answer.** A `show_widget` widget's buttons can send a pick as the next message with `window.acpira.sendPrompt(text)`, queued behind a running turn. Only a live session's main thread takes it; inspectors and imported sessions stay one-way.
- **Auto-compaction can follow the model's window.** The Model limit option compacts each session a little below the context size its agent reports. A custom count works as before.
- **Plugin menus and hooks.** A command button can open a menu of radio, toggle and action rows, kept per session and shared with every hook. A transcript hook can split a settled thought or reply into thought and reply parts. Skins get style hooks on tabs, composer chips, header and session-list actions and turn actions, and a skin's card lands on the parts it restyles.
- **Custom and plugin agents can carry a vendor and an SVG mark**, drawn wherever the agent shows. A plugin agent whose CLI is not installed yet passes the check, and its tile offers the install line.
- **A summoned round's inspector shows the whole thread**, with every earlier round of the same session.
- A new session's `/` menu offers the agent's known slash commands before its first turn.
- The built-in agent ships a skill-creator skill in place of the plugin author skill. How to write a plugin reaches every agent through the MCP instructions.

### Changed

- **SSH folders run every agent on the host by default.** No agent, the built-in one included, runs on this machine until it is picked in Settings. Folders with a saved pick keep it.
- **A macOS host's engine starts in the user's GUI session**, where the login keychain is unlocked. A session running in a host's engine no longer offers a local keychain unlock and asks to unlock on that computer instead.
- `plugin_activate` returns as soon as its card is shown, so a turn never waits on a click. A failed apply reaches the agent later as a queued message.
- The GitHub Release lists only what people download: the desktop apps, the update manifest and one `SHA256SUMS`. VSIXes and desktop update packages move to a shared `packages` prerelease, the IntelliJ plugin's per-platform zips leave GitHub (the plugin installs from the JetBrains Marketplace), and the Windows desktop app is `Acpira-<version>-windows-x86_64.zip` again. SSH folders take a missing helper build from the platform's VSIX there.
- A trailing read or edit phase stays in progress across the gaps between completed calls.
- Tabs on Windows and Linux put their close button at the end.
- An agent's switch in Settings reads Enabled / Enable {agent}.

### Fixed

- A steer during Claude Code's autonomous cycle goes out as a prompt that takes the session over, with claude-agent-acp 0.95.0 or newer. Older adapters keep it queued until the cycle ends.
- A turn that runs again without a prompt, such as an autonomous cycle, a goal continuation or a steer, keeps its closing prose as the reply instead of folding it into the process.
- A session another engine runs no longer flashes read-only when it opens.
- A message resent from a paired device runs once, even after the engine restarted while the device was away.
- A retry after signing in to another account runs with that account.
- Controls brought by an earlier answer are restored again.
- In a narrow composer the model chip steps down and the other chips fold to icons, so it no longer runs past the send button.
- Spaced pinyin commits are fixed in every text field, not only the composer.
- What a press landed on stays under the pointer while content above it grows.
- `composer.above` plugin pieces no longer cover the last reply's actions.
- Re-observing a subagent no longer replays its inspector's entrances.
- The desktop app no longer aborts when WebKit stops a custom-scheme request.

## [2.0.5] - 2026-11-01

### Added

- **Agents can show videos.** The new `show_video` tool plays a recording inline once it scrolls into view, in every shell. Pasted media loads from the session's own files, also in the file viewer.
- **Stop a summoned agent.** `ask_agent` can stop a summoned thread's running round the way the stop button does, then answers with its last words. The thread stays open for another prompt.
- **Summoned agents' returns lead the reply they woke**, and a short sidekick round no longer leaves empty slots behind.
- **Claude Code's ScheduleWakeup keeps the session alive.** A session with a pending wakeup is not released while idle, and its row and the session list name when it resumes.
- **Settings search.** The settings rail searches pages, groups and fields. Models get their own page, and plugins become one list filtered by what they add.
- **Adapter updates.** An agent whose ACP adapter is older than the pinned version is offered an update, marked on its tile, the settings rail and the desktop gear. An updated adapter starts fresh instead of reusing a warm or cached old process.
- **Effort levels from more gateways.** Levels are read from capability lists, Codex's supported reasoning levels and New API listings, and parenthesized effort suffixes fold into one model family. The built-in model catalogue is refreshed.
- **The built-in agent** takes images with question answers, rechecks waiting cards when the mode or approval level changes, and restores the files it worked on most behind a compaction summary.
- **Plugins land where they live.** After an apply the engine relists its MCP tools mid-turn, so the model can call what it just built. A failed runtime start returns its stderr to the agent, plugin cards sit at the call that offered them, and a newer card offers an update. Applying charges the card and flies lit frames in the skin's colour.
- **Choose which agents run locally in SSH folders.** Settings pick the agents that run on this machine in a host folder; every other agent runs in the host's own engine. Session search reaches host sessions, and connecting downloads the helper build for the host's platform and names failures in the host list.
- Project rows of SSH folders name the host instead of the parent folder when two folders share a name.

### Changed

- **The per-host SSH run mode is replaced by the per-agent setting.** By default only the built-in agent runs locally in an SSH folder. Claude Code and the other agents run in the host's own engine unless they are picked in Settings.
- **Storage stays smaller.** Identical attachments are shared across sessions, large diff texts move out of session records into compressed files read on demand, and records untouched for a month are packed into an archive that older engines still open through a stub.
- GIFs and their thumbnails play as video encoded in the page, which costs WebKit a fraction of the CPU. Any failure keeps the GIF, and GIF decoding is bounded by frame size.
- Only the active language's dictionary loads, instead of all nine.
- The thinking orb, composer beam, send button ring and image mosaic are drawn in-house. The send ring uses canvas 2D, so a lost WebGL context can no longer hide send or stop.
- MCP tool rows name the server as configured, as Claude Code and Codex print it, and titles drop a repeated server prefix.
- The permission card lines up with the tool rows and puts its choices beside the title. Crowded tool panel tabs shrink to their icon instead of scrolling.
- Claude plans are named Max and Ultra, as the service sells them.
- Codex patches are titled from their diffs when the adapter only says "Edit files".

### Fixed

- On macOS the engine and gateway are signed with the Developer ID and the gateway stays at one fixed path, so privacy grants such as App Management survive upgrades.
- New sessions opened in an SSH folder from its category or the current session run on the host, and an offline host no longer stalls opening an unknown session.
- Images, videos and widgets an SSH session shows keep the host path and are fetched when a page shows them, instead of a copy a repeated completion could drop.
- Question answer images survive forks, submit waits while pasted images are still being read, and pictures the agent could not pass on are reported instead of reading the answer as skipped.
- An automatic allow answered after the built-in agent's approval level went back to asking now asks a person.
- Sessions stay off an engine whose login keychain is locked.
- The desktop Dock badge clears for sessions read or answered elsewhere, including waiting cards answered on another device.
- A search-only session row's unread mark clears when it is opened, and session list hover actions hide once the pointer leaves a clicked row.
- In WebKit a wide code card no longer grows by its scrollbar after a session switch, and typing no longer restyles the whole shell.
- Push notifications no longer repeat a subtitle.
- The Windows desktop icon renders full-bleed without a shadow and stays sharp at small sizes.

## [2.0.1] - 2026-10-31

### Added

- **Archive sessions and mark them unread.** Archived sessions leave the list unless the view filter asks for them. A session marked unread from its menu keeps the mark until it is opened again.
- **Team mode for the built-in agent.** Only in Team mode does the agent summon other agents on its own. Switching modes keeps the prompt cache.
- **Per-session approval for the built-in agent.** The approval level is chosen in the mode chip's menu and kept with the session.
- **An automatic fast model.** When no fast model is set, the built-in agent titles sessions with the cheapest catalogue model that has a key. Setting it to off is the only way to turn titles off.
- **Retries on one row.** Claude Code's API retries are logged as attempts on a single row that settles as recovered, failed or cancelled.
- **Skill loads show as skill rows** that name the skill and its description, instead of a file read.
- **The sidekick's round draws as a relay** tinted with the model vendor's colour, kept out of the subagent tree and counts, with its own usage.
- **Prompt recall in the composer.** The arrow keys recall the prompts, steers and queued messages typed in the shown session, never a CLI's global history.
- **Dropped folders attach.** A folder dragged in from the system is sent for the agent to read, instead of as an empty file.
- **Desktop Dock badge.** The Dock icon counts sessions that finished, failed or are waiting, and clears once a window shows them. The completion chime has its own setting, on by default, separate from system notifications.
- **TypeScript plugins.** Plugin `.ts` and `.tsx` files are compiled when a version is frozen. `plugin.json` can declare npm dependencies, plugins can run on schedules, and a command can show as a composer toolbar button. Removed plugins' leftover files appear on the storage page.
- **Remote access on Linux and Windows.** Every engine build now carries the paired-device gateway, which runs as a login service on macOS, Linux and Windows. Paired devices can open terminals of their own. Settings say why remote access cannot run on a system and when the system refused to keep it awake.
- Strings for plugins, Team mode, retries, archive and the composer in every locale.

### Changed

- The Windows desktop download is now `Acpira-<version>-windows-x86_64-portable.zip`, so it no longer collides with the IntelliJ plugin's zip name.
- The IntelliJ plugin's universal zip is no longer attached to the GitHub Release; the plugin installs from the JetBrains Marketplace. The per-platform zips stay, since SSH remote hosts download their engine from them.
- The turn stats card is quieter and names the model family alone.
- A running command holds its outcome slot, and the thread keeps room for the connecting row, so the transcript no longer shifts when either appears.
- The welcome tour moves on with a click anywhere on the veil. The intro and consent pages are shorter, and the intro mark's light draws as one continuous stroke.
- A renamed session keeps its name for good, and retrying a turn uses the current composer controls instead of the failed turn's.

### Fixed

- Plain path links with spaces or percent-encoded non-ASCII characters open again.
- A pinyin IME commit with spaces between syllables lands without them.
- Turn input counts the whole prompt, cache included.
- On Windows, installing an agent waits for the installer's exit code.
- Docked desktop sidebars animate to their fitted width, and the window chrome lines up with the traffic lights.

## [2.0.0] - 2026-10-30

### Added

- **The Acpira desktop app, first public release.** A standalone app with the same Rust engine, sessions, accounts and settings in `~/.acpira` as the VS Code and JetBrains plugins, drawn with the system WebView instead of Electron. macOS on Apple silicon (macOS 26 or later) gets a Developer ID signed and notarized dmg. Windows x64 gets one portable `Acpira.exe` in a zip; it is not Authenticode-signed yet, so SmartScreen may ask before the first start. Linux packages (deb, rpm, AppImage) build from source but are not published yet.
- **The desktop app updates itself.** It reads a signed update manifest from the latest GitHub Release, downloads a delta from the installed version where one exists, verifies every file and the macOS code signature, and swaps the app in place. Turns that are running when the update applies finish on the previous engine.
- **A tool panel beside the desktop chat.** Files, Terminal and Browser tabs open from the new-tab page and stay mounted across session and project switches. The file viewer previews images, audio, video and PDF and offers "Open with default app" for the rest. Settings choose whether the panel follows the project, the session or the whole window, and which modules it offers. The panel folds away for an empty chat.
- **SSH remote folders in the desktop app.** Open a folder on any host your `ssh` reaches. Under local run the agent loop stays on this machine and only tools run on the host, now including Claude Code's file and shell tools beside the built-in agent's. Under remote run the host's own engine runs the session. Each host folder keeps one session history in the host's own store, missing helper builds are fetched and verified on demand, and opening a host file opens a read-only local copy.
- **First-run welcome.** A short intro and an interface tour run over a sample session, and nothing is written to `~/.acpira` until the data folder is approved on the consent card. The tour can be replayed from Settings.
- **Plugins.** A plugin is a folder with a `plugin.json` that can add script tools served to every agent, MCP servers, workspace hooks, slash commands, skills, model sources for the built-in agent, a theme layer, interface pieces, tool panel tabs, or a whole specialised agent on the built-in loop. Plugins go live without a build or a restart. An agent proposes one with `plugin_activate`, the user approves it on a card in the chat, and each version is frozen as a read-only copy that can be rolled back. Settings has a Plugins page, and `acpira plugin list|propose|disable|rollback` covers the command line.
- **Plugin runtimes.** A plugin can keep a resident process that receives session, turn, tool, permission and usage events, hooks into prompts, permissions, retries and the built-in agent's loop, reads and drives sessions through an allowlisted session API, asks the user questions, and offers methods to pages and other plugins. A new version starts before the old one stops. Hooks can deny or insist on a permission card but can never approve one. `acpira plugin new` scaffolds a plugin in JavaScript or Python with a dependency-free SDK.
- **Skins from the chat.** A plugin card in a reply can apply a skin or interface pieces with one click and undo them later. One skin is active at a time.
- **Safe Mode.** `acpira safe-mode on|off`, the VS Code command and engine failure toast, the desktop Help menu and the IntelliJ gear menu all turn every plugin off at once, even while the engine is stuck or down.
- **Chats without a project.** The start page and the empty desktop window offer a chat with no project folder, listed in their own section.
- **Edit a message while the agent is still replying.** The running turn stops, settles as cancelled, and the conversation continues from the edited message, for every ACP agent. Queued prompts wait for the edit. Clicking outside the inline editor keeps its draft for the next open.
- **Pinned sessions inside their project.** The view menu's Pinned row places pinned sessions first in their own project or at the top of the list. Projects can be dragged within and across sections, and view filters keep project folds.
- **Image file references open in the Lightbox**, with wheel zoom and drag to pan. Image and file references get a menu with Open in editor, Reveal in Finder or Explorer, and Copy path.
- **Copied GIFs stay animated.** In the desktop app and in VS Code on local macOS and Windows, copying a GIF puts the file on the system clipboard instead of a single PNG frame.
- **Paired remote access, groundwork for the mobile app.** The engine can pair devices by scanning a code over an end-to-end encrypted connection with no account, and the macOS builds ship the `acpira-gateway` process for it. The iPhone and iPad app is not released yet, so the devices row in the desktop column only announces it until remote access is turned on in Settings → Connections.
- The picked sidekick shows on the model chip, which steps its labels down to fit a narrow toolbar.
- Settings pages follow the window's back and forward, including ⌘[ and ⌘] on macOS.
- Subagent replies in the inspector offer copy and stats.
- Reflection Beam models are recognised, with their vendor mark.

### Changed

- **Settings are redesigned.** A Plugins page holds a tile per agent with its switch, order and version, opening a tabbed agent dialog. Editors for model sources, subagents, groups, SSH hosts, ChatGPT and storage reviews open as sub-pages, and ChatGPT moves onto Connections. Models are managed per source with searchable selects, and General and Appearance are grouped into titled cards.
- Optimized engine and desktop builds abort on a panic instead of unwinding, which makes the binaries smaller. The built-in agent parses PDFs in a child process, so a parser crash fails that file rather than the engine.
- Packages carry only the woff2 KaTeX fonts, about 0.9 MB less each.
- Streaming in WebKit hosts no longer relays out whole paragraphs and code fences on every reveal, which cuts the desktop app's page memory growth during long replies. Syntax highlighting runs in budgeted slices for the active theme only, and long file views and trees render only near the viewport.
- Background job checks are named after their command, and repeated checks fold into one row.
- Picks made while a new session is still starting apply to its first turn instead of being dropped.
- Deleting a session is confirmed only after it completes, and Undo is offered only by the engine that owns the session.

### Fixed

- Permission requests are approved automatically in agents' own full-access modes, and new option labels are localized.
- The @ and / lists open right after CJK text, and WebKit IME composition keys no longer act as shortcuts.
- Claude subagents appear where they were delegated, summoned CLIs sign in with a saved account, and subagent reasoning efforts match by exact value or equivalent level.
- Reasoning levels stay consistent from model discovery to requests.
- A task notification the model wrote renders as one quiet row, and a fenced tool error renders as plain text with one copy button.
- The built-in agent counts every non-keepalive stream event toward its idle watchdog and allows only the engine's own MCP tools without a card.
- Pinned rows, the devices card, the Set as goal strip and the reply stats card no longer jump while they update.
- Session list rows and headers no longer select text on drag or double click, and a project's extra sessions reset when its fold reopens.
- The gear menu and memoized views refresh on a language switch.
- The composer beam has its inner glow and bloom back.
- On macOS the desktop app opens file types no app claims in the text editor.

## [1.11.0] - 2026-10-25

### Added

- **Sessions stay live across windows.** Acpira engines on the same machine now share a local bus. A session that another window or engine runs shows its turns live, and sends, stops, permission answers, questions and queue actions go to the engine that runs it, instead of a read-only copy with Take over. Renames, pins and category edits are forwarded the same way. The session list shows other engines' sessions with their state, title and pin as they change, unread marks clear everywhere once any window looks and survive restarts, and observed subagent transcripts follow too. Windows and engines older than 1.11.0 keep the read-only copy with Take over.
- **Interactive HTML widgets.** Agents can call `show_widget` with an `.html` file, and the chat shows it inline in a sandboxed frame without network access. Widgets get the editor theme's colours, follow theme switches and size themselves to their content.
- **Live context from local pages.** A page open in the Acpira browser panel can call `window.acpira.context.set` / `add` to set or pin context, as other extensions do through `acpira.context.set` / `add`. A page clears only what its own panel's pages set, and its context goes away when the page is replaced or the panel closes. See "Web pages" in `docs/context-api.md`.
- **Animated GIFs reach models as motion.** Models read only a GIF's first frame, so an attached GIF now also goes out as a sheet of 6 to 16 frames sampled evenly in time, with a note of its duration and frame times. The transcript still plays the original, and retry and edit rebuild the same sheet.
- **Goal mode for the built-in agent**, modelled on Codex's. The goal strip, milestone rows and Set as goal work as they do with Codex. The engine sends each next goal turn once a turn ends with the goal active and nothing queued, so Stop, the queue, Retry and workspace hooks apply to every goal turn. The goal pauses on a stop or a rejected action, stops after three continuations without a tool call, wraps up once its budget is spent, and comes back paused after a restart.
- **Editing a message rewinds the built-in agent.** The edited message and everything after it leave the model's context, along with compactions made since, and a goal returns to where it stood. Before, long sessions continued with a note that the earlier message was superseded.
- **The built-in agent reads images and PDFs.** `read` returns a PNG, JPEG, GIF or WebP file as a picture when the model takes images, and a PDF as text page by page with a `pages` argument.
- **Interactive commands for the built-in agent.** `bash` with `interactive: true` runs a command in a pseudo terminal, ConPTY on Windows, so prompts, REPLs and installers that ask behave as they do for a person. The agent types into it with `job`, and approving the command covers typing into it.
- **A reworked session list.** A view menu sets grouping, ordering and the status, channel and date filters, can show each row's model at its end, and marks everything read. In the docked column, categories become quiet sub-labels and nothing indents, Pinned and Projects / Sessions fold from their labels, and the column's inner edge drags to resize it.
- Subagent personas and groups added, edited or removed in Settings reach `ask_agent` in running sessions without starting a new one.

### Changed

- **Settings live in one shared file.** Every Acpira setting except the session list's position and scope and editor selection sharing now lives in `~/.acpira/settings.json`, so VS Code, Cursor and JetBrains IDEs no longer disagree on agents, look or language. The first engine started after the upgrade copies the current values into the file, and changes made in any window reach the others within a second. The VS Code Settings editor no longer lists those keys, and `acpira.*` entries left in VS Code's `settings.json` stop applying once the file exists, so these settings no longer follow VS Code Settings Sync or per-workspace overrides. Change them on Acpira's settings page.
- Session notices share one compact layout: one primary action, other ways behind an "Other ways" menu, retry as an icon and one line of text. Sign-in and take-over errors read in the interface language, and the agent's raw error sits behind a copy-details button.
- The session goal is the floating to-do card's head row instead of a strip on the composer's top edge. Its controls unfold on hover or focus, the head folds the list below it, and a goal without to-dos is a one-line card.
- The plan card shows only the plan: no header or Revise button, with an open-file button on hover. A message sent from the composer while the card waits answers Revise and goes out as the next prompt. The to-do dock stays hidden until the plan is approved, and a plan rejected by cancelling the turn reads as settled rather than stopped.
- Switching sessions is faster: a click shows a kept session at once, and long transcripts mount their last exchanges first. A session list with hundreds of sessions no longer freezes for about a second when one is added or removed.
- Streamed text fades in by batches instead of per character, and the view keeps following the bottom while you read there.

### Removed

- The text-only tool line style. Process rows always lead with their icon, rail and plan dots, and a stored `text` value falls back to the icon style.

### Fixed

- JetBrains IDEs drew process rows without their icons, rails and plan dots, because the default tool line style decoded to text outside VS Code.
- ⌘C copies a transcript selection in VS Code again, instead of the composer's empty selection.
- A page keeps following a session that moved to another engine, instead of freezing while its turns ran there unseen.
- File links in a session another window holds open the file instead of doing nothing.
- After an edit or retry, the built-in agent's new tool calls open their own rows instead of rewriting finished rows of earlier turns that had the same call ids.
- The built-in agent retries a reply that holds only reasoning, and fails the turn once retries run out, instead of ending the turn as if it had answered.
- Devin's output speed is timed over the last model call, instead of reading about 3 tok/s on turns with many tool calls.
- A subagent persona's effort select offers the levels of the persona's own model, not those of the latest session's model, and drops an effort the newly picked model does not offer.
- The connecting row appears only after a session has been starting for 400 ms, so quick starts no longer flash it.
- The quote button hides once its line scrolls out of a nested scroll area, row hover actions stay under the pointer after their fade, and the subagent inspector and the subagents-reported row line up with the chat column.
- The Storage bar on the settings page fills from zero only on Refresh, not again when a scan from an earlier visit lands.

## [1.10.8] - 2026-10-22

### Added

- **Summoned agents report back in a fixed shape.** A summoned agent is asked to end with what it changed, how it checked the work and what it assumed, and a reviewer with findings by severity and location. Acpira then adds the files the round really changed, with line counts, including files its commands wrote.
- **Subagent duties.** A subagent can be a scout, an executor or a reviewer. Picking one fills in its access and standing instructions, which stay editable. Scouts and executors keep their conversation within a session when they are asked again, and reviewers start fresh every time.
- **Hand a summoned agent your changes.** `ask_agent` can pass `changes`, or a subagent can have "Hand over this session's changes" switched on. Its first round then starts with a pack of the session's uncommitted diff, and the small changed files in full. Later rounds of the same conversation hear only which files moved since.
- **Subagent groups.** Settings → Orchestration, formerly Subagents, now has a Groups section. One `@name` of a group summons every member with the same task and the same changes. The members work independently, and their replies come back together in one message.
- **A sidekick for the built-in agent.** Its model panel switches between the lead and a sidekick, each side with its own model list and reasoning effort. The sidekick's effort scale appears once a model is picked for it, and a level picked later applies to its next round. The lead model can then hand well-specified work to it through `ask_agent`, in one conversation that later tasks continue, and check its diff. The lead is steered to hand it work that runs while the lead does something else, or a second look at a finished change. A sidekick picked before the first message is part of the tool list from the start. Picked later, it is announced with the next message, so the prompt cache holds.
- `acpira quota [--json] [codex|claude|devin…]` prints each CLI's plan and quota windows from its own local login. Nothing is imported or stored, and no token is refreshed.
- `acpira handoff-pack --cwd DIR [--base REV] [--json]` prints the pack a summoned agent receives for a work tree's uncommitted changes.

### Fixed

- **The Acpira browser panel shows the page in VS Code.** In 1.10.7 a VS Code panel dropped every message from its own shell and never loaded the page.
- Pasting a mix of image and text keeps the text. Text that only the HTML flavour carried, as WeChat and other Qt chat apps write it, was lost, as was text Chrome on macOS withholds once the clipboard holds files. Undo still works after such a paste, in the composer and in the quote comment field.
- **The JetBrains plugin is published again.** 1.10.7 reached the VS Code Marketplace and Open VSX but not JetBrains Marketplace, because the plugin verifier began flagging a module dependency on IDE 2026.1 that never loads there. 1.10.8 carries the 1.10.7 changes to JetBrains IDEs.

## [1.10.7] - 2026-10-20

### Added

- **Acpira browser panel for local pages.** "Open Local Page in Acpira Browser" opens an empty panel on its address bar with recent pages under it. Loopback http pages load through the engine's preview proxy. In a remote window the proxy runs on the remote and its port is forwarded to the panel. Pages an agent opens with `open_browser` on localhost now land in this panel beside the chat without taking focus. https pages and other hosts still go to VS Code's integrated browser. Panels come back after a window reload on the page they showed.
- **Pick page elements into the chat.** In the browser panel, a click picks an element and Ctrl / Cmd or Shift adds more. "Add" sends the pick to the chat as browser context, and "Comment" opens a field for a remark first. A double-click adds at once, and Escape leaves picking. The pick carries each element's HTML and CSS path with secrets, handlers and code redacted.
- **Context API for other extensions.** `acpira.context.set` shows another extension's live selection as a chip in the composer, and `acpira.context.add` pins content into the chat used last. Each source gets its own chip, and the agent reads the content headed by its source as reference data. The contract is documented in `docs/context-api.md`.
- Vendor marks for MiniMax, Meta Muse and 29 more model makers, so their models no longer fall back to a letter tile.

### Changed

- **New sessions default to the built-in agent.** A fresh install opens on Acpira's own agent instead of Grok. Installs that never set `acpira.defaultAgent` switch too, so set it to `grok` to keep the old default. A default agent whose CLI is missing falls back to the first enabled installed agent.
- The docked left session column is a desktop-style sidebar. New session, search and import lead it as full-width rows, and settings sits at its foot. The chat header drops its own new-session and settings buttons while the column is docked.
- Each native list on an agent's settings page (MCP, skills, rules, config) sits in a titled card with a count.
- Rows of a multi-file read or search result fade in one after another, and the rail draws down to each.
- Pinning the same context again replaces the earlier chip, so a re-picked element with a new comment is kept.
- The editor-selection sharing setting now covers selections from other tools too.
- **Summoned agents' access follows the persona setting.** A persona set to consult, work or bypass now always runs in that access, whatever mode the call asks for. A consult call to a bypass persona no longer brings Codex's approval cards back. An inherit persona takes the call's mode in either direction, bypass included, and the caller's own access when the call names none.

### Fixed

- Claude's task notices no longer reopen a finished turn until a stop. They show as an info row on the last reply.
- The to-do bar now docks lists reported through todo tools, such as the built-in agent's and OpenCode's.
- Claude's Fast toggle no longer blinks out while an ultracode rebuild replays, and menu highlights no longer flash on open.
- A summoned round that asked for consult or work is no longer sent when the agent's CLI cannot leave its full-access mode. The caller gets an error naming why instead.
- Info notices are stored so that Acpira 1.10.6 engines, such as an IntelliJ sidecar sharing `~/.acpira`, can still open the session.

## [1.10.6] - 2026-10-18

### Added

- **Forks can continue on another agent.** The fork button opens the agent list with the session's own agent first, and unavailable agents are greyed out. The new agent gets one handoff of the copied conversation that names the source agent and model, warns that the other agent's tool names are not its own and asks it to re-read files before editing. An oversized history keeps its most recent turns behind an outline of the left-out ones. A fork's agent can read its own session back through Acpira's session tools when it runs Acpira's MCP server.
- **Fork boundary row.** A fork draws a row where its copied turns end, naming the source session, which a click opens. Across agents the row shows both agents' marks. Editing into the copied turns moves the boundary up.
- **Fork from a failed reply.** A reply that failed before producing anything now shows an action row with the fork menu alone. The handoff says whether the forked reply produced nothing or failed partway.
- **Summoned agents work in the background.** An `ask_agent` call that starts a new task answers at once with its thread, and the reply comes back in one automatic message once the session is free. A call can pass `wait` to block for the reply as before. The delivered replies show as one row naming who reported. Stopping the turn or editing history drops replies still owed.
- **Summoned agents can ask their caller.** A summoned child gets an `ask_caller` tool, and its own CLI's questions also reach the caller. The caller answers through `ask_agent`, and whichever of the caller or the user answers first wins. An unanswered question tells the child to state its assumption and go on.
- **Inherit access mode for summoned agents.** New personas default to `inherit`: each round takes the caller's current access, from read-only up to full access, and a call can only narrow it. Existing personas keep their saved mode. The root session's yolo setting no longer approves a summoned child's cards.
- **Raw mode for the built-in agent.** Raw turns send the conversation to the endpoint alone, without tools, skills, MCP servers, project instructions or the agent's own prompt. The system prompt is set in a new Raw mode section on the agent's settings page, and a blank one sends none. Raw mode never compacts on its own, and it cannot be entered once the history holds tool calls.
- Summoned rows and the subagent settings list show the reasoning effort next to the child's model.

### Changed

- Consecutive reads of one session fold under one head that names the session and counts the turns read. Session tools now fold with other read-only calls.

### Fixed

- A summoned child that outlives the root turn keeps its permission cards. The session counts it as background work, and the workspace gate waits for it and covers what it wrote.
- Forks and edited histories now get the workspace hooks' context files on their first prompt.
- A fork's history goes out exactly once. An edit before it went out shortens it, and a first prompt that failed or was stopped without output hands it over again on Retry or the next message.
- An earlier message's attachment that is gone or cannot be sent is named in a rebuilt history instead of voiding the whole history.
- A reply followed by an automatic compaction no longer folds away entirely. The compaction shows as a status row under the reply, and the copy button copies the reply again.

## [1.10.5] - 2026-10-18

### Added

- **Fewer steps for the built-in agent.** One tool call can carry more of a step. Read, write, edit and shell calls can set the to-do list, which shows as its own row above the call. An edit or write can name a command to run once the change is made, shown on its own command row and skipped when the change fails, is denied or changes nothing. One edit call can change several files at once, all or none, behind one permission card. Reads take line ranges and show where each window starts, and grep takes optional context lines. In a paired eval this cut requests per run by roughly a fifth to a third with pass rates unchanged.
- **DeepSeek web search for the built-in agent.** Web search can use DeepSeek's Search API, either with a DeepSeek key or through a model source that serves `/v1/tools/search`. An empty DeepSeek answer counts as a failure, and a saved Jina key and the free services back it up.
- **Background state in the session list.** A turn that ends while a background task still runs, such as a background shell command, a monitor or a workflow, shows a still ring instead of the unread dot. A reply that arrives meanwhile puts a dot inside the ring, and the done notification waits until the task ends.
- The turn statistics card shows time to first token and output speed. The tool call and model round counts are gone from it.

### Changed

- Every session list state mark is animated. Background work orbits a small dot, waiting beats and an error double-flashes, so states differ by motion as well as colour. Reduced motion stops them on their resting frame.
- An agent's own MCP servers, skills and rules are always shown on its settings page, without a Show / Hide toggle.
- A session read that covers a single turn names one turn instead of a range such as 3–3.

### Fixed

- Workspace hooks no longer count edits made by other sessions in a shared work tree as the turn's own. A turn of reads takes no files, and a turn of edits that name their files takes only those. The audit and after-turn payloads add `turn_tools` and `file_sources`.
- A built-in agent edit that names one file under two spellings, such as a `..` path or a symlink, merges into one change instead of dropping the earlier edits. A write that fails partway restores the files already written, and any it cannot restore are named on the card.
- A failed turn is announced at once instead of waiting for a running background task.
- The built-in agent's compaction work index keeps the diffs of every changed file instead of only the first.
- Renaming a session from its right-click menu keeps the input focused instead of cancelling the rename, and the row keeps its hover fill while its menu is open.
- A closed window's view no longer receives posts from the engine after it detaches.

## [1.10.4] - 2026-10-16

### Added

- **Session links.** Every session has a link, `acpira://session/<id>`, copied as a clickable `vscode://` or `cursor://` link in those editors. A Copy submenu in the session menu (list row, its right-click menu and the header) copies the link, the session as Markdown, or its working directory, and a short toast confirms it. A session link in a reply opens that session, a copied link opened from outside the editor brings the session up through the extension, and a link to a session this window does not have shows a warning.
- **Agents can read other sessions.** Acpira's MCP server offers `search_sessions` and `read_session` to every agent, summoned subagents included. An agent finds sessions by query, project or agent, reads an outline first and then pages of turns, and a long turn continues on the next page. A summoned subagent reads the session that summoned it. Their tool rows show the session's title and the turns read.
- **Plain-text export.** Export in the session menus is one submenu with Markdown, JSON and plain text. Plain text keeps the prompts, including quotes and steers, and the agent's prose, and leaves out thinking, tools, plans and notices.

### Changed

- **Thorough compaction summaries for the built-in agent.** The summary follows Claude Code's nine-section format, the writer may think at its own level with up to 32k output tokens, and a summary cut off at that limit falls back to the next writer. The user's own messages, the last to-do list and the files touched last are carried verbatim beside it. A fast model whose context window would cut the start of the transcript is passed over.
- Under Full access, the built-in agent's Plan mode runs commands and non-read-only MCP tools without a card. It still writes only its plan file.
- The turn clock starts at the agent's first output instead of the moment the prompt was sent; older transcripts still count from the send. The live clock stays hidden until its first second, and a finished turn's head no longer shows 0s.
- The chat column and composer are wider, moved one scrollbar outward, and the header, thread and composer area share one side margin.
- Scrollbar thumbs fade in and widen under the pointer, and the session list's thumb rides its panel edge.
- The model chip updates while its panel is open, so an effort or Fast pick shows at once.
- Dropdown carets turn over while their menu is open.
- The last reply's actions appear on hover like the others.
- The session row's more button is gone. Move and pin stay on hover, and rename, export, delete and filing are in the row's right-click menu.
- Success colours share one teal, and light themes get a clearer composer lift and fainter card shadows.

### Fixed

- A `~/…` path clicked in an agent reply opens the file in the home directory instead of a missing `~` folder under the session's working directory.
- Reopening a session whose reply is still streaming shows the reply at once instead of replaying it from the first character, such as a Claude turn held open by background subagents. A thought after the reply text stays below it in the process fold while the turn runs.
- Reloading a window after a VSIX reinstall no longer lands idle sessions on Take over. An engine with no window on an idle session hands it to the engine whose window opens it.
- Overlay scrollbar thumbs show again in VS Code 1.141, and a stray horizontal scrollbar under the transcript is gone.
- Arrow keys in a menu no longer leave a second row lit, and radio rows no longer fill the checked row.
- Model ids with the version glued on, such as `qwen3.8-27b`, `glm4.6`, `gemma3-27b` and `gpt4o-mini`, get their vendor mark.
- The session context menu opens at the pointer in a narrow column instead of one fixed spot.
- A subagent row's hover fill covers both of its lines, and the summoned CLI's badge tile is no longer transparent.

## [1.10.3] - 2026-10-15

### Added

- **A Storage page in settings** shows how much the data directory holds, split into sessions, images and attachments, built-in agent logs, files that can be cleaned and everything else, with the largest other entries and a button that reveals the directory. From there:
  - **Clean old sessions** picks sessions by last use, sorted by size or age, and deletes them like the history list does, with 30 seconds to undo. Pinned, running and elsewhere-open sessions are kept and say why.
  - **Clean leftovers** removes files that no session, engine or setting uses any more, such as logs of deleted built-in agent sessions and of stopped engines.
  - **Slim old sessions** drops the whole-file copies stored with each edit. The diff lines stay in the transcript, but an old edit no longer opens as a full-file diff, and this cannot be undone.
- **MCP servers for the built-in agent.** The shared `~/.agents/mcp.json` and the project's `.mcp.json` servers reach the model over stdio and streamable HTTP, next to Acpira's own server. Read-only tools run without a card; other tools ask, with an always-allow per tool, and Plan mode always asks.
- **Steering for the built-in agent.** A message sent while a turn runs reaches the model at its next call, after the current round's tool results, without cutting running tools or replies short.
- **Questions and Cursor-style planning for the built-in agent.** The agent can ask one to four questions on the question card, with choices, multi-select and free text. Plan mode asks first when a request is unclear, writes the plan in fixed sections, puts its steps on the to-do list, and works the list in order after approval.
- **Chunk compaction for the built-in agent**, picked under Context on the agent's settings page. Finished turns fold into the user's messages and the final replies with no model call, and the agent can search the folded steps when it needs them. Summary compaction stays the default, and the Quick tasks model now writes its summaries too.
- **Agents can open a page in a browser tab next to the chat** in VS Code, such as a dev server they started. Remote windows forward the port first, a local address that nothing answers on is refused, and each site keeps one tab.
- **Bypass permissions** for subagent personas: the summoned CLI runs in its full-access mode and its permission requests are approved without cards. A call can narrow a persona's access but never ask for bypass.
- A running turn counts its elapsed time next to Working, and hovering a sent prompt shows when it was sent.

### Changed

- Panels open faster. The engine answers before the login shell's `PATH` is read, the chat page loads about a quarter of its former script and fetches diagrams and syntax highlighting on demand, and a large stored session reaches the page in far less time. The first frame in VS Code now uses the configured font instead of re-wrapping a moment later.
- MCP tool calls from Claude, Codex and the built-in agent name the server and the tool's title, such as "Call Blockbench  Take Screenshot".
- Web searches from Claude and Codex show as searches with their query instead of "Fetched Web search". Rows stored earlier keep their old text.
- A turn that summons subagents keeps one process fold that reads Working until the turn ends, with the subagent rows in view under it.
- The subagent inspector shows the delegated task as a user message that scrolls inside its card, replacing the six-line clamp.
- Subagent access levels read Read-only, Can edit and Bypass permissions.
- An in-app agent install shows one status line with its log folded behind a chevron; a failure opens the log.
- Each model source sits in its own card inside the sources card, and a source check reads Connected.
- The built-in agent prunes old tool output only when a summary compaction is near, so earlier calls keep their prompt cache.
- The transcript fades out above the composer instead of ending in a flat edge.
- Hover fills of clickable settings rows reach the card's edges.

### Fixed

- Pasting images together with text keeps both, and images copied from a web page or the transcript paste as images. File names from a Finder copy are no longer typed into the field.
- The chime switch no longer freezes the settings page on first use, and the chime plays in IntelliJ.
- Deleting a built-in agent session removes its log too, so the conversation no longer comes back through the history import.
- Temp files left by interrupted writes in the data directory are cleaned up at start.
- Stopping a Claude turn gives steered messages that Claude had not picked up back to the queue. claude-agent-acp 0.86.0 and later dropped them silently.
- A subagent summoned by Claude stays at its place in the turn instead of being drawn at the end, below later rows.
- A subagent row and its wait progress no longer name a Codex command that never ran.
- A project `.mcp.json` server named `acpira` no longer replaces Acpira's own server.
- The built-in agent answers an HTTP MCP server's requests during a tool call instead of letting the call time out.
- A command list no longer scrolls under the pointer, which made a click land on the neighbouring row.
- The add-model dialog and the agent facts card keep their size while they load, and an async task's stop button fits its row.

## [1.10.2] - 2026-10-14

### Added

- **Notifications** when a session needs attention: a chime, a system notification, or both, switched in the new Notifications section of General settings (`acpira.notifySound` and `acpira.notifySystem`, both off by default). A new permission card or question is announced at once, and a finished or failed turn once it has stayed settled for a moment; a cancelled turn stays quiet. Nothing is announced while the window is focused and a visible chat shows that session. VS Code uses macOS, Windows or Linux's own notifications, and a remote window shows an in-window message that opens the session instead. In IntelliJ a balloon offers to open the session.
- **Context compaction for the built-in agent.** Old tool output is pruned after each turn, and the history is rewritten into a summary on `/compact`, when the session reaches the Auto compact threshold, or after a provider refuses a request as too long. The running turn's prompt is kept behind the summary.
- **Skills as slash commands in the built-in agent.** Skills under `~/.agents` and the project's `.agents` are offered as slash commands next to `/compact`. Naming one with `/name` in a prompt includes it, and the agent can also load a skill on its own.
- **Web fetch and web search for the built-in agent.** Fetched pages are converted to Markdown. Search uses free hosted search services by default, or Jina with its own key, picked in the new Web section of the agent's settings page. Public pages and searches are allowed by default; requests to private or local hosts ask through a permission card.
- **Fast mode for the built-in agent** on models with a premium speed tier, such as Claude Opus and recent GPT models. The Fast switch sits in the composer, is remembered per session, and is billed at the faster tier's cost. The model editor can force it on or off for a model.
- **Session titles from a fast model.** The new Quick tasks section of the built-in agent's settings page picks a model that names each session after its first prompt. Without one, or when the call fails, the title stays the prompt text.
- Claude workflow runs get their own tool row, with the run's name, finished and total agents, the summary, usage, and links to the script and output.

### Changed

- The model editor on the built-in agent's settings page opens in a dialog with the common fields only: name, token limits with a list of common sizes, thinking levels, image input, Fast mode and a test. Family, sampling and tool-round values stay in `providers.json` and are kept on save. Clicking an added model again in the Add model dialog removes it.
- A model that a gateway marks as reasoning-capable but that has no catalogue entry now gets estimated low, medium and high effort levels, so it can think.
- A context window edited in the settings applies at once: the usage meter follows between turns, and a running turn uses it for its next compaction threshold.
- Mode chips use short labels for the built-in integrations' modes, with the agent's full name and description in the tooltip. The model and effort chips keep their size while their panel is open, and settings choices such as the approval level no longer resize their card.
- Subagent rows show two lines with status and elapsed time, and finished subagents stay listed instead of folding away.
- Buttons, chips and the settings dropdown show a clearer hover state, and Remove buttons stay red on hover.

### Fixed

- A built-in agent session opened before any model was configured now follows the picker's model and effort. Previously the first effort change failed with `Unknown effort` and the first prompt went out without a level.
- A session waiting on a permission card or question shows as waiting, not working, in the session list.
- History search snippets keep the matched term visible in narrow rows and long messages.
- Codex's advisory notices, such as the one after each automatic compaction, stay in place inside the process fold instead of piling up under the running turn.
- Reopening a Codex session whose thread was never prompted starts a new session, or turns read-only when it has turns, instead of showing an error whose Retry never succeeds. A thread held by another Codex process is reported as open in another window.
- Switching a never-prompted Claude session to Ultra no longer turns it into an error.
- A fork that was opened but never prompted keeps working after a restart instead of turning read-only.
- The session rename field no longer draws its own background, and menu and command rows no longer shrink in a long list.

## [1.10.1] - 2026-10-12

### Added

- **Built-in Acpira agent** for models without a harness of their own: any OpenAI Chat Completions, OpenAI Responses or Anthropic Messages endpoint, such as DeepSeek, GLM, Kimi, MiniMax, OpenRouter or a local Ollama or LM Studio server. It runs inside the engine, so it needs no Node.js or separate install. It appears first in the agent list unless an agent order has been saved; the default agent setting is unchanged. It reads files (several per call), writes and edits them (several changes to one file per call), runs commands, including background jobs, searches with grep, glob and list, and keeps a to-do list. Its Plan mode writes only the session's plan file and hands the plan to the usual plan approval card. Edits and commands ask through permission cards by default; the Permissions section of the agent's settings page sets ask, auto-edit or full, applied from each session's next turn, and edits to Acpira's own configuration or `.agents/hooks.json` always ask. Sessions are saved and reopen like other agents' sessions. Failed or stalled model calls are retried up to three times. Claude models start at medium effort, Gemini at low and the rest at high. Same-name prompt files under `~/.agents/acpira/prompts` or the project's `.agents/acpira/prompts` replace or extend sections of the system prompt, and `AGENTS.md` files are included. Tested end to end against a scripted model server and on real GPT, Claude, Gemini, GLM, MiniMax and DeepSeek endpoints; other endpoints remain unverified.
- **Model sources** on the built-in agent's settings page: add an endpoint with its base URL and key (stored in Acpira's secrets file, not in `providers.json`), check the connection, fetch its model list or add a model by id, and test a model with one small request. Limits the endpoint does not report are filled from the model catalogue and marked Unconfirmed until saved. Ollama and LM Studio servers running on this machine are offered as one-click sources. A saved model shows up in open sessions' model pickers, and with no usable model the composer offers an Add model shortcut.
- Agent installs run in the background inside the engine, remote hosts included, with a streamed log, a cancel button and a terminal fallback. On macOS and Linux a global npm install goes to `~/.local` when the global prefix is not writable, and a missing Node.js is reported up front.
- The new `acpira.proxy` setting applies a network proxy to agents (their model requests included), logins, installs and engine downloads. The default `auto` uses `127.0.0.1:7890` while something listens there and the system environment otherwise; `off` adds no proxy, or enter a proxy URL. Loopback and `NO_PROXY` hosts stay direct, and SOCKS proxies are honoured.
- A `beforePrompt` workspace hook in `.agents/hooks.json` runs before every user or goal prompt. Context it returns goes to the agent with the prompt as a hidden block (slash commands excepted); a block keeps the prompt from being sent and leaves a warning with the reason and the prompt text.
- The context ring shows a compaction: it breathes while `/compact` runs, then stays dimmed as stale until the agent reports new usage, for agents such as Devin that report no token count after compacting. The usage panel reads "Compacted · before N" meanwhile.

### Changed

- Notices with details fold into one line like a thought row, showing the title and the first detail line; errors open by default. Workspace hook notices carry a shield mark, and the file paths they list open the file.
- **Set as goal** is a small goal icon under the prompt, revealed on hover, and no longer pushes the reply down. While a goal turn runs, the goal strip's flag waves and the whole goal line shimmers.
- Set, resume and clear from the goal strip go out as hidden turns, with no prompt bubble, and are left out of exports.
- On a narrow composer the model chip shortens effort levels to L / M / H / XH / Max / U and Fast to its bolt instead of clipping them.
- A long live turn opened from the session list shows its last rows first and mounts the rest in idle slices, opening in tens of milliseconds instead of seconds.
- Model rows on the agent settings pages are one compact line, and settings dropdowns match their field's width and look.
- Unknown keys in `.agents/hooks.json` are skipped with a one-time notice instead of invalidating the whole file, so a newer key no longer switches every gate off.

### Fixed

- Reopening a session keeps its own model, mode and effort. claude-agent-acp 0.83.0 reset them to its defaults on resume, and the reset was saved to the session.
- Claude goals end when met instead of staying active, a Claude goal cleared during a running turn is cleared, and Claude Code's "Goal set", "Goal cleared" and "No goal set" echoes no longer repeat the goal row.
- Codex's automatic goal continuations run as a turn: the stop button works and queued prompts wait, instead of the updates landing in the finished turn while the session looked idle.
- An edited prompt that continues in the same session (an oversized edit, or one meant to continue) replaces the edited turn and everything after it, instead of appending what looked like a duplicate send.
- Claude's custom answer box (claude-agent-acp 0.83.0) is the question's Other row again instead of a separate English question page.
- Claude subagent runs resumed through SendMessage show their work, read from Claude's subagent log, instead of staying empty.
- A forked session keeps the images the agent produced, which used to show as broken.

## [1.10.0] - 2026-10-12

Unpublished: the release build stopped at the Windows checks before reaching any marketplace. Its changes shipped in 1.10.1.

## [1.9.1] - 2026-10-10

### Added

- **Session goal** for Codex and Claude: when the agent advertises the goal extension, a one-line goal strip hangs off the composer with the goal's status, its objective and the pause / resume / clear buttons the agent offers. Each status or objective change leaves a milestone row in the transcript, the goal is saved with the session and shown again when it reopens, and the newest typed prompt offers **Set as goal**. Built from the codex-acp and claude-agent-acp sources and covered by fixture-agent tests; real CLIs remain unverified.
- On Windows, agents and everything they start run below normal priority, together capped at a share of total CPU so heavy builds and test runs no longer freeze the desktop. The new `acpira.agentCpuCap` setting (10–100%, default 80) applies live, 100 lifts the cap, and `ACPIRA_AGENT_CPU_CAP` overrides it. Agent work that used every core may now run somewhat slower.

### Changed

- Opening a session shows its transcript as soon as the record is loaded instead of waiting for the agent to start and resume, and a long session's view is sent once instead of three times.
- The context card no longer shows the session cost, and its compact button stays in place whenever the agent supports `/compact`, disabled while a turn runs.
- Setting descriptions on the settings page and in VS Code's settings are shorter in all nine languages.

### Fixed

- A steer sent while Claude compacts its context now waits for the compaction to end instead of aborting it and making it start over. If the turn ends first, the held messages go out as ordinary follow-ups.
- Kimi and Pi turns that failed upstream (a provider error, an unknown model, a timeout) show the error the CLI logged instead of a generic empty-reply card, because both CLIs report such failures over ACP as an empty completion.
- Reopening a Claude session that was created but never prompted starts a fresh session instead of showing a resume error whose Retry could never succeed. A session with turns stays read-only as before.
- On macOS and Linux, a window that joins over a different SSH login no longer stays on an engine whose keychain is locked: when no other window is connected and no turn runs, that engine retires and the window starts one in its own login session.
- The keychain unlock notice keeps its buttons usable while it waits and says to reload the window if nothing happens after the password.
- Merging an agent's own prompt file into the shared `AGENTS.md` no longer leaves orphan structural lines behind, such as a table separator row whose table rows were all known.

## [1.9.0] - 2026-10-09

### Added

- **Workspace hooks**: a project's `.agents/hooks.json` gates every agent the same way, whatever its CLI does with hooks of its own. `context` files go with a session's first prompt; `beforeEdit` checks each edit before its permission card (auto-approval included) and again over the files a turn changed without asking; `afterTurn` reviews a finished turn. Hook scripts answer like Claude Code hooks (exit 2, or a JSON deny / block with a reason), so existing ones work unchanged. A blocked turn's findings go back to the agent as a hidden follow-up for up to `rounds` rounds (2 by default) while queued prompts wait; a hook that times out or fails only shows a warning. A turn that is stopped, fails or runs out of quota is reviewed together with the next turn that finishes, Claude's background follow-up cycles go through the same gate, and an edit `beforeEdit` already passed at its permission card is not checked a second time. An unreadable `hooks.json` is reported instead of being treated as absent. Agents learn the format from Acpira's MCP `workspace_hooks` tool, which also checks the project's file. Covered by fixture-agent tests; real CLIs remain unverified.
- Claude sessions expose an **Ultra** effort level after Max when dynamic workflows are available. It maps to the model's `xhigh` level (or its highest available level) and can be switched while keeping the native session.
- Claude workflow subagents show their live process transcript in the inspector when the CLI writes a sidechain log.
- Sessions can move between projects by drag and drop or the session menu, including filing the session in a category in the destination project.
- Quote comments accept pasted images and add them to the main composer after the quoted text.

### Changed

- Install buttons now pin `claude-agent-acp` 0.87.0 (Claude Agent SDK 0.3.287), `codex-acp` 2.1.1 (Codex 0.159.3) and Antigravity's `agy-acp-server` 1.3.0, with new SHA-256 digests for all six archives. Codex adds a **Workspace access** permission mode, and Claude adds a **Fast** switch.
- Retrying a failed turn with output continues the existing native session instead of sending the original prompt a second time; an empty attempt is still sent again.
- When a Claude background task finishes after the turn ended, the follow-up the model streams reopens that turn as running work: prompts sent meanwhile queue until its result arrives, and Stop ends it.

### Fixed

- Late autonomous or nested workflow packets no longer reopen a cancelled or completed root turn, while a second background task in the same turn still reopens it for its own follow-up.
- A Claude workflow subagent's final transcript entry appears even when its log file ends without a trailing newline.
- Image previews and the Lightbox now use Acpira's image menu for Copy image and Open in editor instead of the webview's native context menu.
- The quote toolbar stays below the composer and prompt cards, and disappears when its quote scrolls out of the thread.
- Command output cards keep their copy button in the card corner.

## [1.8.10] - 2026-10-07

### Fixed

- One-shot login terminals no longer persist across VS Code reloads, so authentication commands are not rerun on startup.

## [1.8.9] - 2026-10-07

### Added

- Claude's settings page has a **Plan mode auto-approve** switch (`acpira.planAutoApprove`). Claude Code 2.1.284 asks for every tool call in Plan mode over ACP; with the switch on, those requests are approved once without a card. Plan approvals and requests the adapter marks as risky still ask, and no lasting allow rule is written.
- Background sessions with no viewer and no work in flight release their agent process after being idle. Reopening resumes the native session, restores its controls and keeps the existing session entry and unread state.

### Changed

- Claude plan approvals show the revised plan document, and the plan card now has a titled status header, a scrollable body and an action bar that keeps approval controls visible.
- Streamed Markdown settles completed blocks behind the live tail. Generated images stay beside their tool row, and steered prompts move with the process fold while it opens and closes.
- Windows shared configuration and transcript exports preserve ordinary drive and UNC path spelling. Account subscription plans refresh after an account upgrade.

### Fixed

- Claude authentication keeps saved account credentials ahead of inherited host API variables, detects missing credentials before retrying, stops repeated unauthorized retries while preserving partial output and surfaces the peer's reason when resume fails.
- Reopening an idle session waits for its previous agent process to close before resuming it.
- Sidecar framing splits only on newline boundaries, so Unicode line-separator characters remain part of a JSON message.
- Command rows show the verbatim command before output arrives.

### Removed

- The session list no longer shows the category deletion hint.

## [1.8.8] - 2026-10-06

### Added

- The session list can group sessions into user categories within each project. Sessions are filed by native drag and drop or the row menu's move-to-category submenu; categories can be created, renamed, reordered and deleted, and a deleted category leaves its sessions in the project. Categories are stored per project in `~/.acpira/sessions/categories.json` and shared across windows. Filing a session unpins it, pinning removes it from its category, and a session can only be filed under its own project.
- An **Acpira: Open in Editor Columns** command closes the side bars, panel and open editors, then opens 2–6 chats side by side in equal editor groups. The picker starts on four columns.
- Markdown code blocks in replies show a copy button on hover.

### Changed

- Sent prompt cards are capped at five lines of text, and attachments scroll with the text inside the card instead of keeping a fixed share of the height.
- Switching back to one of the eight most recently viewed sessions sends only a patch, and session views no longer carry full diff texts. Over Remote-SSH, returning to a long session drops from a multi-second full view to a patch of about 1 KB. Copying a file from a diff fetches its text on demand.

### Fixed

- Folds and connected rails in the packaged extension close with their transition again instead of snapping shut, because CSS time tokens minified to seconds are now read with their unit.
- Over Remote-SSH on macOS and Linux, the persistent engine now stays alive for 3 hours after the connection drops instead of 30 seconds, so a reconnected window can still use the engine that unlocked the login keychain. An explicit `--idle-grace` still takes precedence.
- The subagent inspector shows a child's own diff when the child reuses its parent's tool call ID.

## [1.8.7] - 2026-10-06

### Fixed

- Windows release validation no longer rejects the persistent-engine binary for Unix-only timing constants, allowing the Windows compatibility and cross-platform package jobs to complete.

## [1.8.6] - 2026-10-06

### Added

- VS Code and Cursor sessions on macOS and Linux now run in a persistent `acpira serve --socket` engine. Closing or reloading a window, or losing a remote connection, leaves active turns running and reconnects the next window; idle engines exit after 30 seconds, upgraded binaries drain the previous engine, and another engine can take over a session through its read-only mirror.

### Changed

- Closed process-detail folds release their body after the close transition, attachment text previews use a bounded least-recently-used cache, and the webview retains only the environment fields from initialization. Long-session navigation therefore keeps far less DOM and transcript data in memory.

## [1.8.5] - 2026-10-05

### Added

- Cross-agent subagents can be defined in Settings → Subagents with an agent CLI, model, reasoning effort, Consult / Work mode and a Good at description. The composer offers them through its summon menu and `@name` completion; agents call them through Acpira's `ask_agent` tool. Child rounds run in their own CLI sessions, support parallel calls and follow-up rounds, and appear in the subagent tree with progress, approvals and cancellation. Host routing is covered by fixture-agent tests; end-to-end rounds across real CLIs remain unverified.
- Interface language choices now include Traditional Chinese, Japanese, Korean, Spanish, German, French and Russian alongside Simplified Chinese and English. Automatic language selection follows the editor's language and Chinese script / region, and translated count labels use the locale's plural rules. The new translations have not received native-speaker review.
- Shared settings can explicitly make `~/.agents` the source for agents' user-level instructions and skills. Before enabling overwrite, the page offers to merge unique instruction lines; private skills move into the shared folder and conflicts are backed up. Turning overwrite off restores the previous agent entries. Shared instruction text can also be edited directly on the page, with a changed-on-disk check before saving.

### Changed

- Pasted or dropped text attachments can contain up to 1 MB of text. Binary files and larger text files up to 50 MB are saved in the session's attachment storage and sent as file links instead of being rejected; inline images retain their separate size limit.
- Long conversations send only their changed tail to the webview. Slow editor links combine pending updates and recover a full view after a missed delivery, reducing repeated transcript transfers during streaming and model changes.
- Thought text renders Markdown headings, lists, emphasis and code through the reply renderer, while retaining its bounded scrolling area and streamed-tail following.
- Subagent mentions use distinct pills in both the composer and sent messages. Persona lists and summon menus separate agent, model and mode more clearly, and Claude Code keeps `ask_agent` loaded for direct calls.
- Running context compaction animates its Shrink icon and settles at the resting position when it completes. Reply actions and dock overlays use consistent spacing.

### Fixed

- Editing a message with a large image no longer counts the image's base64 bytes against the history-text limit or unexpectedly keeps the old attempt above the edited message.
- A failed turn folds related error notices into its outcome details instead of showing repeated warning cards and remedies. Turns containing only failure notices no longer show copy, fork or statistics actions.
- Generated session titles shorten absolute paths to filenames, collapse whitespace and cap their length so a long export path does not occupy the whole title.

## [1.8.4] - 2026-10-04

### Changed

- Conversation exports show a notification with an Open button in VS Code, Cursor and IntelliJ. The editor opens only after the button is clicked, and exporting an unchanged conversation again reuses its existing file.
- Model menus spell out every reasoning level in a segmented scale, with Fast beside the effort heading. Model chips show compact effort and Fast badges, including a distinct Ultra badge when the agent offers that level; Fusion uses the same controls.
- Fetch-tool results containing Markdown render as formatted prose inside the existing scrollable output card, with copying and live-output scrolling preserved.

### Fixed

- A prompt held while a session starts, restores remembered controls or switches accounts immediately appears as a sent message with a working reply. Its message card stays in place when the agent accepts it, while later follow-ups remain queued.
- Dragging multiple files from VS Code or Cursor includes every path in the workbench URI list. Extension-tree drags that provide no readable path report the received formats instead of disappearing silently.
- Steered messages keep the original prompt card's width both inside expanded process details and below a collapsed process.
- Process rows that arrive while the chat page is hidden no longer replay their entrance animations when the page returns. Rows arriving on a visible page retain their animations.

### Removed

- The model menu no longer offers the 1M context switch. Changing model families or effort levels selects the standard-context variant when available.

## [1.8.3] - 2026-10-03

### Added

- Claude Code dynamic workflow agents, including ultracode runs, appear in the subagent tree with their phase, task, model and result previews. Their progress continues after the launching reply ends, and the Workflow row retains its background-task controls. Explicit Claude workflow settings remain respected.
- The Shared settings page can remove shared and agent-private skills, moving their folders to Acpira's shared-configuration backups and removing managed links left dangling by the deletion.

### Changed

- With steering enabled, sending from the composer during a running turn injects the message immediately. If steering cannot be accepted, the message stays queued without cancelling the current turn. Accepted messages stay inside the running process and remain visible when its details fold.
- Reasoning effort uses a single-row step scale across model menus and Fusion, keeping longer level lists within narrow panels.
- Menus use one neutral pointer or keyboard highlight, with a check mark identifying the current value. The composer focus border stays neutral outside high-contrast themes. Command and subagent rows no longer show native browser tooltips.

### Fixed

- Files and plans opened from chat reuse an existing editor group in VS Code and Cursor; a split is created only when the chat occupies the sole group.
- Bold Markdown closes correctly when CJK punctuation directly precedes CJK text, and receives the intended bold styling.
- Fenced code uses language-aware highlighting only for recognized language labels. Unlabelled blocks, commit messages and plain-text fences remain uncoloured; streamed code retains the colours of completed lines while its tail arrives.

### Removed

- The General settings shortcut for opening agent launch configuration and the introductory MCP hints are removed. Agent launch definitions continue to use the host machine's `~/.acpira/agents.json`.

## [1.8.2] - 2026-10-02

### Changed

- This release includes the Windows compatibility, machine-local agent configuration, file navigation and theme changes listed in 1.8.1. Version 1.8.1's marketplace publication stopped at the Windows regression checks before any packages were uploaded.

### Fixed

- Windows paths passed to Pi project trust and native-session lookups now match Node's regular `realpathSync`: drive / UNC paths retain their case and 8.3 short names while symbolic links and junctions resolve to their targets. A short directory name such as `RUNNER~1` no longer changes the trust key or canonical workspace spelling.

## [1.8.1] - 2026-10-02

Marketplace publication did not complete. These changes are included in 1.8.2.

### Changed

- Agent launch definitions now live in `~/.acpira/agents.json` on the machine running the agents. Open the file from Settings → General → Agent launch configuration; valid edits apply to new sessions, while invalid edits preserve the last working definitions. Local legacy `acpira.agents` settings migrate once when the file is absent. Remote connections no longer import client IDE definitions; existing remote custom agents need to be copied into the remote file explicitly.

### Fixed

- Remote sessions no longer replace a Linux agent command with a synced Windows executable path, such as a local Devin installation. Migration also discards paths from another operating system.
- Windows agent discovery skips npm's extensionless POSIX shims, finds installed EXE / CMD launchers and refreshes installer-added PATH entries without restarting the IDE. Adapter diagnostics also recognize project-local npm packages.
- Windows installation and sign-in terminals preserve quoted paths, Chinese characters, empty arguments and account environment settings. Updating Devin keeps a running executable recoverable instead of failing to overwrite it; a failed installation retains or restores the previous entry.
- Devin account import and sign-in use the Windows CLI's actual credential location. An unchanged existing login no longer completes a new sign-in flow, cancellation preserves the CLI's credentials, and saved keys are not labelled using another account's login.
- Windows agent helpers are cleaned up when their agent exits or the sidecar is stopped. Session takeover checks process ownership before terminating a lock holder, and file locks no longer mistake a live Windows process for a stale owner.
- Shared skills and account homes support native Windows junction and hard-link fallbacks, recognize existing hard links and remove dangling directory links without deleting their targets. Pi trust entries and native-session lookups use ordinary Windows paths at the CLI boundary.
- File attachments, tool images and Markdown file navigation preserve Windows drive / UNC paths and literal filename punctuation. Malformed file-URL encoding no longer breaks Markdown rendering, and URI query / fragment text is excluded from filenames.
- ChatGPT bridge commands preserve quoted Windows shell source, clean up owned helpers and drain final output before completing.
- Clicking a file name in a single or grouped edit opens it in the editor at the first changed line, while the surrounding row still folds its details independently.
- Automatic theme mode follows the host's menu, popup and input colors, with readable selection states and visible high-contrast boundaries. Fixed light and dark themes retain their own palettes.

## [1.8.0] - 2026-10-01

### Added

- **Shared skills, MCP servers and prompts**: a new Shared settings page manages user and project resources across agents. Skills live in `~/.agents/skills` and `.agents/skills`, shared user instructions in `~/.agents/AGENTS.md`, and project instructions in `AGENTS.md`. Agents that need a different location get links or imports, with explicit conflict choices, backups and undo; Pi projects can be trusted from the same page.
- Shared MCP servers live in `~/.agents/mcp.json` and the project's `.mcp.json`, with project definitions taking precedence. New and restored sessions receive enabled servers whose transports the agent advertises; Claude Code and Devin read project `.mcp.json` themselves. Legacy project `.agents/mcp.json` remains readable. Pi's ACP adapter ignores client MCP servers. Server startup and tool discovery have been verified on the existing adapters that accept them; model tool calls remain unverified.
- **Google Antigravity** is a built-in agent, using the official `antigravity-acp` 1.2.1 server. The settings install action downloads a pinned, SHA-256-checked native archive for the host platform; the host handles its permission-based question cards. This server uses its own login, separate from the `agy` CLI. Initialization and the unauthenticated handshake are verified on macOS arm64; logged-in turns, restore and Linux / Windows execution remain unverified.
- **Search saved conversations** from the history list: matches include conversation text as well as titles, with highlighted snippets and the existing workspace and agent filters.
- Sessions that finish while no chat viewer is showing them gain an unread mark, cleared when opened; waiting, working and error states share an aligned status column.
- Local images embedded in reply Markdown render inline. Acpira also supplies an MCP `show_image` tool so an agent can display a local image outside the process fold without sending its pixels back to the model. Rendering and the host tool contract are covered by tests; real model calls to the tool remain unverified.
- Process details gain an **Auto-expand** appearance setting, off by default. When enabled, the current thought or tool details open as work advances, with manual choices preserved and automatic closing paused while the reader is away from the bottom.

### Changed

- Consecutive file reads and edits share compact process rows. Edits to the same file stack their diffs, with changed-line ranges and combined counts; process folding waits for the visible reply to finish drawing.
- Sidebar and editor chats share one palette and message surfaces, with tighter dock spacing and rails that fade in. Text tool results use the command output card.
- Account menus share the same identity and quota layout. Quota reads reuse a cache across Acpira hosts on the same machine, respect provider rate limits and show why a read failed.
- An automatic account switch reads as one continued reply with a single switch notice.
- Agent discovery includes the login shell's PATH on macOS and Linux, and reports missing helper or native binaries. Install and documentation actions remain reachable for installed agents too.
- Agent labels use **Claude Code** and **Antigravity**.

### Fixed

- Editor chat tabs restore their saved session after an editor restart, and remembered model and control choices appear in a session's first frame.
- Reopened conversations stay at their tail while images and other asynchronous content arrive, until the reader interacts with the transcript.
- Plan approval choices and mode-switch actions are localized; a question card no longer repeats the tool row it already represents.
- Clicking an agent image opens its Lightbox preview; opening the file in an editor is available from its context menu.
- An excluded editor-selection chip is dimmed while its file and line range remain visible.
- Failed session-record loads report a concrete reason and error code. New and restored sessions retry without Acpira's own MCP server when an agent refuses it.
- Antigravity failure replies become turn errors, including quota, region and MCP initialization failures. A failed shared MCP server is left out when the session reconnects, while failures from the agent's own configuration identify that configuration.
- Shared MCP edits are locked against concurrent updates, and undo preserves unrelated skill changes. Multibyte local image paths no longer panic the file-URI check.

## [1.7.4] - 2026-09-30

### Added

- **Steer queued messages** (Settings → General, `acpira.steerQueued`, off by default): on agents that advertise steering (Claude, Codex), a queued message's send button becomes Steer while a turn runs, and the message joins the running turn between its steps instead of stopping it. The steered prompt shows as a user card at the point it joined, is kept with its attachments in rebuilt history and forks, and exports as a user section inside the reply. Other agents keep Send now.
- **Share editor selection** (`acpira.shareEditorSelection`, on by default): lines selected in the editor show as a chip beside the mode and go out with the next message; clicking the chip leaves them out. A selection is sent as an embedded resource with a `#Lstart:end` range, or as marked-up text to agents without embedded context. Pasting text copied from an editor turns into the same range chip.
- **Add to Chat** in the editor context menu and command palette pins the selection, or the caret's line, into the chat last focused, regardless of the live-selection setting. The IntelliJ plugin gains the same action and relays editor selections and copies.
- Selecting text in the transcript offers an **Add to chat** toolbar that quotes it into the composer with an optional comment. Quotes lead the prompt as Markdown blockquotes, and an annotations chip lists, edits and removes them.

### Changed

- Command rows show the whole command on one line, cut by the row width, instead of the program and subcommand summary.
- Quota bars animate width and color changes.
- Claude runs on `claude-agent-acp` 0.84.0, which bundles the SDK with Sonnet 5.5 in the model select. The built-in model catalogue is refreshed.

### Fixed

- Claude thought rows reappear: recent Claude models omit thinking text under stream-json by default, so sessions now ask for summarized thinking. A positive `MAX_THINKING_TOKENS` keeps its budget and `0` sends nothing.
- Drags from extension trees and editor tabs are accepted when the URI list arrives blank, UNC file URIs resolve on Windows, and a drag of remote-only resources reports that only local files can be dropped instead of failing silently.

## [1.7.3] - 2026-09-28

### Changed

- Command rows name the program and up to two subcommand words, with the full command as tooltip, and end with the outcome glyph and run time. The full command opens the output card behind a muted `$`, clamped to three lines with a **Show full command** toggle, and the card hangs from the row icon on the body rail.
- The subagent summon graph is a vertical tree of the same rows as the transcript (state mark, title, role · elapsed · live state), one indent per level with elbow lines under a plain session label.
- When the panel is too narrow to dock the subagent inspector, its overlay covers the whole column including the session header, so the child's title with a back arrow replaces the session title; the overlay header carries only back / close, the title and cancel.
- Fading scrollers (user prompts, thoughts, questions, the to-do dock, terminal output) drop the vertical scrollbar and keep the faded edge; a terminal's horizontal scrollbar stays.

### Fixed

- Sticky user prompts keep one height and their inner scroll position before and after sticking, instead of folding to three lines when stuck.
- A running subagent's state mark matches the size of the Working orb.

## [1.7.2] - 2026-09-27

### Added

- A session held by an orphaned Acpira instance on the same machine (typically a window left behind by a dropped Remote-SSH connection, whose sidecar and `devin acp` keep the session locked) offers **Take over here**: the holder is checked again, its agent process is ended and the session reconnects like Retry. Any other holder, such as Devin running in a terminal, keeps the plain retryable error.
- Claude over a remote session on macOS (such as Remote-SSH), where the login keychain is locked for that session while the desktop has it open, shows one **Unlock keychain** action instead of import / sign-in. It runs `security unlock-keychain` in a terminal; once unlocked, sessions waiting on sign-in reconnect on the same native session. Signing in again is not offered, since it would rotate the desktop login's refresh token.

### Changed

- Subagent rows are unframed and take the process-fold shape (state mark, title, fainter activity, chevron after the text). A running child keeps showing its latest tool step between tools instead of flickering back to Working, and the inspector uses the main thread's column width, capped at the content width in the editor panel.

### Fixed

- Scrolling up in small wheel or trackpad steps while a reply streams no longer snaps back to the bottom; following resumes only at the actual bottom.
- Scrolling down past a sticky user prompt as it folds no longer snaps back near the bottom of the thread.
- The connecting notice sits slightly higher above the composer.
- A quota window with full remaining and no reset time yet (Claude starts the 5-hour clock on the first message) reads "Not started" instead of an unknown reset.

## [1.7.1] - 2026-09-27

### Added

- The Claude and Codex login already present in the CLI's own home is listed as an account without clicking **+**: it is picked up at startup, on window focus and when the accounts view refreshes quotas. Signing in again as another identity renames that local account instead of adding a second one, and a removed local login stays hidden (`~/.acpira/accounts-dismissed.json`) until it is imported again.
- The docked subagent inspector can be resized by dragging its edge; double-click resets the width.
- Subagent rows sit in a frame, and a live child's dotted running mark folds into a check when it finishes.

### Changed

- Provider retries (Claude `api_retry`, pi-acp retry chunks) show in the working label as "Retrying (attempt N/M)", with the adapter's text as tooltip, instead of stacking a transcript row per attempt. Streamed content, an error or the end of the turn clears it; a turn that ends mid-retry keeps the warning as its reason.
- Claude's per-question **Other** box and Codex's note field become the question's own Other row instead of an extra English question, and the adapters' fixed English form messages are dropped. Choices stay on the question and typed text goes back to the adapter's companion field.

### Fixed

- A fresh Claude session no longer shows a 200k context window (and a false budget-exceeds-window warning) on models with a larger one while the first turn runs; the window a finished turn confirmed for the same account and model, or the built-in catalogue for official Anthropic models, is used. Models behind a custom `ANTHROPIC_BASE_URL` keep the adapter's value.
- Subagent rows stay at the point of delegation in the turn instead of trailing the latest content.
- Completed edits no longer repeat an "Edit applied successfully." / "Wrote file successfully." receipt below their diff; other output and failures stay visible.
- Refreshing an agent's settings page keeps its inventory and controls on screen while the probe runs (the button spins until it replies and also re-reads quotas), and header actions line up with the cards' right edge.

## [1.7.0] - 2026-09-26

### Added

- Automatic account switch: when a turn fails because the bound account ran out of quota (Devin `resource_exhausted`, AIR `quota_exhausted`, Codex / Claude usage-limit errors), Acpira binds another saved account, resumes the same native session and continues the task with a hidden continue prompt in the host language. The exhausted turn keeps its output with a switch notice in place of the error. One global strategy, `acpira.accountSwitch` on the General settings page: `off` (default), `earliestReset`, `mostRemaining` or `listOrder`. Exhausted accounts stay parked until their empty quota windows reset; with no usable account or a failed hand-off the original error stays and the queue moves on.
- Codex and Claude saved accounts: each login lives in a private CLI home under `~/.acpira/accounts/<agent>/`, with import of the existing CLI login, terminal sign-in, quota display and cleanup on removal (including the Claude keychain item on macOS).
- The reasoning effort list follows the current model: a built-in models.dev catalogue (cached under `~/.acpira`, refreshed at startup) and the reasoning levels in Pi, OpenCode, Codex and Claude configs narrow the offered efforts, and a value the model does not support is corrected after a model switch or at session start.
- Pi and OpenCode models are grouped by provider (the `Provider/` prefix of the model name becomes its source), and Codex / Claude models show the configured endpoint as their source. Hidden-model preferences saved under the old `Provider/Name` keep working.
- Compaction and provider retries appear as rows for every agent: Codex and Claude send structured compaction updates (the client advertises `session.compaction`), adapter compaction prose becomes the same row with a failed compaction's reason, and pi-acp's retry chunks fold into one notice per retry run instead of reply text.
- Pi reports context usage, read from its session file and the model's window while a prompt runs (pi-acp sends no `usage_update`).
- Image generation calls (Codex "Image generation", Grok `image_gen` / `image_edit`) show their images below the process fold, with an animated placeholder while the call runs; images a tool only names by path are loaded too.
- Right-clicking an agent image offers **Copy image**; clicking still opens the lightbox.
- Codex `$`-prefixed skill commands (`/$name`) are recognized and highlighted as commands in the composer.
- `acpira agents [--json]` prints how each built-in CLI resolves, its spawn line and the exact `initialize` request.

### Changed

- The host (sessions, agent processes, accounts, settings) runs as a native sidecar process written in Rust in VS Code, Cursor and IntelliJ alike; the extension and the plugin are thin shells around it over the same envelope protocol. On the measured harness the host starts in about 5 ms instead of 58 ms and idles at about 7 MB instead of 71 MB. Sessions, accounts and settings in `~/.acpira` are unchanged and remain readable by earlier versions.
- VS Code / Cursor installs a platform package (macOS, Linux, Alpine and Windows on x64 and arm64) that carries the sidecar binary. There is no universal package any more: other platforms, such as 32-bit ARM Linux, can no longer install the extension.
- The ChatGPT bridge CLI in the copied connection instructions is `acpira bridge` from the packaged binary; Node.js is no longer required on the machine.
- The IntelliJ packages carry the six sidecar binaries instead of six Node.js runtimes; Node.js is no longer used at all.
- Diffs use git's histogram algorithm: a small edit in a large file shows only the changed lines, and a full rewrite keeps every line so the stat is exact, instead of falling back to a truncated head beyond 800 lines.
- Settings pickers that used segmented buttons are Select menus.

### Fixed

- Agent processes are ended before the host shuts down; one still alive after 2.5 s is killed instead of being left orphaned.
- pi-acp's startup banner is no longer lost to a race with the `session/new` response, and a sign-in reason printed to stderr after an auth error still reaches the view.
- A queued follow-up or a historical edit's continuation can no longer be overtaken by a message sent in between; an edit whose settings fail half-way keeps the controls the agent already switched to; a turn shorter than one flush still refreshes quota; a rename still waiting to be saved reaches other windows.
- Preference and transcript writes land in order and are flushed before anything reads them back.
- Modes that only mirror the reasoning select (pi-acp's thinking levels) stay hidden across historical edits, whichever agent definition launched the adapter.
- A sticky long prompt folds to three lines without shifting the thread or flickering at the bottom, and trailing blank lines of a prompt are no longer shown.
- Slash command pills use one fixed colour for every agent; they were transparent for agents other than Devin and Grok.
- Automatic compaction no longer shows a redundant status line, the connected rail animation no longer runs backward, and the collaboration mode heading is localized.

## [1.6.0] - 2026-09-24

### Added

- Codex (`codex-acp`, the official `@agentclientprotocol/codex-acp` adapter) and Claude (`claude-agent-acp`, `@agentclientprotocol/claude-agent-acp`) are built-in agents with install, login and extension entries, named sign-in methods (ChatGPT, device code, `OPENAI_API_KEY`; Claude subscription or Anthropic Console in a terminal) and the Claude mark on the adapter's bare model ids (`opus`, `sonnet`, `haiku`). A user-defined `acpira.agents.codex` / `.claude` entry still overrides the built-in.
- The agent settings page shows the adapter package version and its bundled engine version (read off npm `package.json` files, the CLI is never launched), an active engine-override variable (`CODEX_PATH` / `CLAUDE_CODE_EXECUTABLE`) with its value, and the last launch stage — `spawn_failed` / `handshake_failed` / `auth_required` / `ready` — from probes and real session starts.
- `type: 'terminal'` ACP auth methods are supported: the client advertises `clientCapabilities.auth.terminal` and runs the method's binary + args in a host terminal instead of calling `authenticate` (Claude's `claude-ai-login` / `console-login`, pi-acp's `pi_terminal_login`). An agent can opt out (`acpira.agents.<id>.terminalAuth`); the Devin built-in does — its ACP process ignores a locally written login.
- Boolean ACP config options render as switches (Codex `fast-mode`) and send a real boolean to `session/set_config_option`.
- Permission cards show the adapter's own title / reason from `_meta.permission` (Codex "Run command?", Claude's "Ready to code?"), offer quick Allow / Reject buttons picked by option kind, and emphasize the reject button when the adapter flags `defaultToNo`.
- Agent-emitted images render inline in the transcript (click for the lightbox; the agent's saved path is an openable caption) and export as file links in Markdown exports.
- Plan-mode approval is recognized for Codex (the `switch_mode` "Implement this plan?" review) and Claude (ExitPlanMode), linking the plan document to its permission card.
- Structured agent failures (the AIR `sessionFailure` extension of Codex / Claude) show as warning and error rows in the transcript, updated in place by revision. A failure that ends a turn with a successful `end_turn` response now shows as an error with exactly the remedies the adapter offers (retry, new session, sign-in) instead of an empty reply. A failure published mid-turn (Claude's sign-out) also owns the prompt the adapter then rejects with a bare JSON-RPC error, so the turn shows the sign-in remedy rather than a generic internal error.
- Background tasks reported through the AIR `asyncTasks` extension stay live on their tool row after the reply ends, show progress and output file, and can be stopped when the adapter allows it. A task whose process went away is marked as no longer observed rather than stopped, and a completed update that follows a best-effort stopped one (Claude) marks the task completed.
- The historical turn editor switches models with each model's own parameters: controls learned from live model switches are remembered in `sessions/prefs.json` and shared across windows, a turn opens with its own model's controls, and a model pick re-shapes them. A model not yet seen keeps the turn's snapshot, and a value the chosen model no longer offers yields to the agent's own value when the edit is applied.

### Changed

- Agent-managed terminal output (Codex's `_meta.terminal_output_delta`, Claude's `_meta.terminal_*`) streams into the tool row as plain text; a completed command's `{ formatted_output, exit_code }` receipt no longer renders as raw JSON.
- Modes tagged `full_access` by the adapter (Codex / Claude) keep their own name but carry the warning glyph in the mode picker.
- Fast reads the same everywhere: Devin's Standard / Fast select, Codex's "Fast mode" and Claude's fast toggle are one "Fast" switch in the model panel and "Fast" on the model chip.
- Codex's collaboration mode moves to the left of the composer as a Build / Plan chip next to the permission modes, instead of a "Default" chip among the model controls.
- The context usage panel no longer shows the chat-history category estimate; it shows only the agent-reported context and the auto-compaction threshold.
- Switching to a long session is faster: folds of finished turns build their contents on first open instead of up front (about 310 ms down to 25 ms measured on a 700-block session), and toggling a fold while a long thought streams no longer stalls frames.

### Fixed

- Claude no longer offers placeholder "Default" model and effort entries: the client advertises the AIR `recommendedValue` capability, so the adapter reports concrete models and effort levels.
- Switching models keeps the chosen reasoning effort when the new model offers it (Devin reset it to the model's default after every switch, briefly showing the previous level first).
- Long user prompts keep a stable capped viewport while sticky instead of shrinking to a few lines as the conversation reaches the bottom.
- The transcript stays pinned to the bottom while a reply streams: only an upward scroll releases the pin, so a late scroll event after the viewport shrinks no longer hides the tail under the composer.

## [1.5.0] - 2026-09-23

### Added

- OpenCode (`opencode acp`), DSH (`dsh --profile acp`) and Pi (`pi-acp`) are built-in agents with install and login entries. Pi needs both `pi` and `pi-acp` on the PATH; a missing helper command is named on the agent's settings page.
- The history list's Import button lists an agent's own native sessions for the current project and imports one into Acpira, replaying its history through `session/load`. Listing runs only `initialize` and `session/list` in a short-lived process and never creates a native session; already imported sessions open their local copy. An agent that can resume but not load (DSH) continues the session without replayed history and says so.
- Subagents get their own transcript, lifecycle and inspector instead of being flattened into the parent conversation: Devin's nested subagents, Kimi's Agent tool and `claude-agent-acp` child sessions (as a custom agent). The announcing turn shows compact rows, the inspector docks beside the thread at wide widths or overlays it, permission and question cards stay with the subagent that asked, and a session-wide summon graph, opened from a composer chip or the inspector, drills into any node. Children still running when the parent finishes are marked disconnected rather than failed. Custom agents that reject unknown client capabilities can opt out with `subagents: false` in `acpira.agents`.
- Agents can be reordered by drag or Alt+↑/↓ and switched off in the settings navigation (`acpira.agentOrder`, `acpira.disabledAgents`). Every list follows the same order; switched-off agents leave the new-session menu, the default-agent picker and the import picker while their existing sessions keep working, and the last enabled agent cannot be switched off.
- Text attachment previews render Markdown for `.md` files and Markdown-looking text, with a toggle back to the source.
- Vendor marks for z.ai, OpenCode and Pi; DSH, GLM / Zhipu, Llama and ChatGPT models reuse their parent brand's mark.

### Changed

- The process fold opens with the Working indicator from the first moment of a turn, so early thoughts read as its children, and a turn that ends with no process retires the fold with a fade. Process rows play their entrance once per tool rather than again when a tool changes shape.
- Streamed text is revealed at the measured arrival rate: a burst after a stall plays at the running speed instead of all at once, cut points avoid half-typed Markdown syntax, and the glyph fade keeps CJK line breaking intact.
- The person icon in the header is account-only: Devin's stored logins or Grok / Kimi's official account, hidden for agents without an account layer. New sessions of another agent start from the plus menu.
- Model settings combine search, the master switch and disclosure in one card, list newer releases first and collapse catalogs beyond ten model families.
- Native model parameters (`model_config`) sit below reasoning in the model picker, and an active Fast option appears in the model label.
- Mode, effort and Fast picks show immediately instead of waiting for the agent's confirmation; rapid picks collapse to the last value and a refused pick reverts to the agent's state.
- DeepSeek Harness is displayed as DSH.
- Tighter spacing between conversation turns and around the composer; cards docked above the composer keep a gap below them.

### Fixed

- A turn that ends with no output and no error from the CLI shows a retryable empty-response error instead of a blank reply. Slash command receipts and tool-only turns are unaffected.
- Follow-up messages sent during a running turn or automatic compaction stay visible below the compaction in send order, and the send button remains available for them.
- Forking a long conversation compacts the handed-over history (clipped tool output and plan documents, oldest turns omitted with a note) instead of refusing it, and a trim or real failure gets its own notice.
- Changing only the Devin Fusion sidekick keeps the lead model's reasoning level.
- A skill installed under both `~/.agents/skills` and `~/.claude/skills` appears once in slash command completion.
- Reasoning level controls no longer appear among the model visibility switches in agent settings.
- Restoring a session distinguishes gone, locked, read-only and retryable failures from the agent's error message instead of treating every invalid-parameter error as a vanished session.
- OpenCode edits keep their file diff when a permission request arrives late, and new files written by OpenCode show an all-added diff. Pi's startup banner no longer appears as a message, and its shell output streams into the tool card.
- Agents that do not accept embedded context receive dropped text attachments as delimited text, and image attachments are refused with a notice when an agent does not support images.
- Agent startup gives up after 30 seconds instead of waiting indefinitely.
- The folded prompt frame shrinks together with its fold instead of leaving an empty strip.
- The composer keeps the same height whether or not the context usage ring is shown, across agents and after a model switch.

## [1.4.0] - 2026-09-20

### Added

- Finished agent replies offer Markdown copy, fork-from-reply and a response statistics card. Statistics include the model, duration, tool calls and the token counts, model rounds, context snapshot and request ID available from the CLI; unreported usage is omitted.
- Fork an ACP conversation at a finished reply into a new session with the same agent, account and project. The copied transcript and attachments become retained context on the fork's first prompt; the original conversation stays unchanged, and the fork title remains available for manual renaming.
- Session menus in the header and list group the applicable rename, pin, move, open-in-editor and delete actions. Native ACP sessions can export Markdown or JSON to `~/.acpira/exports/`, with the exported file opened in the editor.
- Opt-in ChatGPT conversation mirrors through an explicit project-bound local bridge. The Connect ChatGPT Session command and Settings → ChatGPT → Desktop Commander provide connection instructions; the packaged bridge records explicitly forwarded visible messages, streaming command output, guarded file edits and completion receipts without starting an ACP agent. Calls outside the bridge are not captured automatically, and remote send, model-switch and stop controls are unavailable.

### Changed

- The context usage panel shows exact localized token counts and marks the auto-compaction threshold on the native window bar. Threshold state and limitations remain available in tooltips, with retained-history estimates kept separate from reported context usage.
- ChatGPT setup stays in external-integration settings and out of the launchable-agent and default-agent menus. Existing mirrors remain available in session history and channel filtering; local component detection, cloud pairing and observed project activity are reported separately.
- Metadata separators follow the interface language across tool details, account labels and composer controls.

### Fixed

- Refreshing an agent's settings re-reads model and reasoning options through a fresh ACP probe and renews its warm process. CLI configuration changes appear without creating a conversation; a failed probe preserves the last known options.
- ChatGPT mirror replay deduplicates event retries, keeps late tool output on its original turn and resumes observation without re-executing commands. Empty or stale mirrors report awaiting messages or unknown remote state, and source cancellation does not claim to terminate local processes.
- The published VSIX includes the ChatGPT bridge setup and limitations guide referenced by the integration.

## [1.3.3] - 2026-09-16

Unpublished development snapshot; shipped as part of 1.4.0.

### Changed

- ChatGPT is configured as an external integration in settings, with a Desktop Commander section, not listed as a launchable agent in the plus menu or default-agent picker. Historical ChatGPT sessions remain filterable.
- Local component/process detection is kept separate from cloud pairing and project message receipts. Unknown pairing is never reported as paired or unpaired from configuration artifacts alone.
- Follow-ups can explicitly supersede an unfinished observation without inventing a completion. Transport retries are idempotent by turn ID, late tool receipts stay with their original turn, and resuming observation never re-executes commands.
- Empty mirrors report awaiting their first message. Unobserved turns/tools show unknown state without continued execution timers or a success receipt. Stopping source generation does not claim termination of local processes.

## [1.3.2] - 2026-09-16

Unpublished development snapshot; shipped as part of 1.4.0.

### Added

- Opt-in **ChatGPT** session mirrors: a separate external channel reuses the existing conversation history, tool cards, output/diff display, pinning and project scope without starting Codex or an ACP process.
- `Acpira: Connect ChatGPT Session` opens a project-bound mirror and copies connection instructions. The VSIX includes a local `chatgpt-bridge.cjs` CLI for visible messages, streaming command execution, guarded file edits and explicit completion receipts.
- Cross-host mirror persistence, idempotent event replay and stale-connection indicators. Unobserved completion, hidden reasoning and unsupported remote controls are not synthesized. See `docs/chatgpt-bridge.md` for the explicit-binding boundary and limits.

## [1.3.1] - 2026-09-15

### Added

- `Acpira: Open in New Window` command and view title action open a chat editor tab straight into a new VS Code window; each invocation makes another floating window.
- The session list can dock beside the conversation (`acpira.sessionListPosition`, collapsed by default); narrow panels open it as a drawer on the selected side, and its agent filter is a searchable channel picker instead of a chip row.
- The account quota display shows Devin's reported on-demand USD balance under the quota windows, including explicit zero and negative balances.

### Changed

- The mode picked in the composer (Code / Plan / Bypass Permissions, …) is remembered per agent like the model and comes back on the agent's next new session. Only manual picks count: a mode the agent switches by itself stays with that conversation.
- Slash commands complete and highlight mid-sentence like `@` mentions: a `/` at the start or after whitespace opens the list, and every advertised `/name` token keeps its accent pill in the composer and in the sent prompt, not just a leading one.
- Editing or resending a prompt keeps the live native session when the conversation allows it: an unchanged resend after turns that only failed or cancelled empty, and an edit whose rebuilt history would exceed the context budget, continue on the same peer with changed model / mode / config picks applied, instead of replaying the transcript into a fresh session.
- Read and search file result rows no longer carry a raw-output toggle; the file list is the whole presentation.

### Fixed

- A context-length error parks the queued prompts and its alert offers Compact context instead of a blind retry; when the agent has not advertised `/compact`, it suggests shortening the message or starting a new conversation.
- Reloading the window settles persisted in-flight turns as cancelled instead of reviving them: streams, background tools and approvals no longer appear live, and a late prompt result from a disposed process cannot overwrite the settled turn.

## [1.3.0] - 2026-09-12

### Added

- IntelliJ Remote Development support: the conversation UI runs in JetBrains Client while the sidecar, agent CLIs, settings and project access run on the remote host. File links open remote files at the requested line; directory links select the directory in the project tree.
- Text attachment previews for drafts and conversation history. Large pasted text becomes an attachment, and file attachments in messages open in the editor.
- Devin Fusion model controls group lead model, reasoning effort, sidekick and Fast options into one model picker.
- Reconnect action for requests that repeatedly fail over a live agent connection, preserving the native session and its selected settings.

### Changed

- JetBrains Marketplace uses one universal plugin package with Node.js runtimes for all six supported OS and CPU combinations. Each backend selects its own runtime, including when the client runs on another platform. Smaller platform-specific archives remain available on GitHub.
- Context usage consistently reflects the agent-reported model window; retained history estimates and the automatic-compaction threshold are shown separately.
- The live plan overlays the conversation without shrinking its scroll area. Animation is a single on/off setting; working indicators continue rotating in both modes.

### Fixed

- JCEF loads correctly in 2026.2 and later Clients while retaining 2026.1 compatibility through separate browser adapters.
- Grok context polling continues through quiet streaming intervals; Kimi's delayed usage update is considered before queued prompts and automatic compaction. Context usage refreshes after background compaction completes.
- Session actions remain targeted to their original conversation, concurrent views share one session load, and new sessions use the agent's default mode. Restore failures retain actionable error states, and continuing in a new session keeps the selected agent.
- Long conversations avoid continuous shimmer repainting and excessive repaint work when process folds open. Pre-tool content remains visible during folding, streaming thoughts follow their own scroll tail, and file links wrapped in inline code remain clickable.

## [1.2.1] - 2026-09-10

This release includes the IntelliJ support prepared in 1.2.0 and the following updates since the last stable GitHub Release, 1.1.2. JetBrains Marketplace availability remains subject to review.

### Added

- IntelliJ IDEA support for 2026.1 and later, with the shared conversation UI in a tool window and editor tabs, IDE terminal logins and installs, project-indexed `@` file search, persistent settings, and live theme updates. Six macOS, Windows, and Linux packages cover ARM64 and x86-64, each with a bundled Node.js 22 runtime.
- Stable GitHub Releases build and attach the IntelliJ packages with SHA-256 checksums and submit all six variants to JetBrains Marketplace, alongside VS Code Marketplace and Open VSX publication.
- Agent-provided slash commands and skills appear in the composer with keyboard completion and argument hints, including history and queued-message editors. Known CLI descriptions and hints support Chinese search; custom descriptions and command names remain unchanged.

### Changed

- Recognized slash-command tokens are highlighted in the composer and sent prompts. Empty command responses explain that the CLI returned no text; mode and option changes are shown only when observed in the agent's state updates.
- Session scope is configured on the General settings page instead of chips in the session list. Inner thought, plan, diff, terminal, and question regions continue scrolling the conversation when they reach an edge.

### Fixed

- Switching accounts, reconnecting, and resending unchanged messages after empty failures preserve the native session and its compacted context. A replaced CLI process can no longer mark the new connection as failed.
- Concurrent VS Code, Cursor, and IntelliJ windows preserve each other's shared accounts, rotated secrets, and per-agent preferences. Continuous streaming periodically saves the transcript and reconciles the session list instead of postponing writes until streaming stops.
- Plan approvals and subsequent replies stay below their plan card. Out-of-order plan-file updates retain the existing approval, and unchanged completed to-do snapshots no longer reappear in follow-up replies or restored history.
- First-time diff expansion moves syntax highlighting off the UI thread and omits leading and trailing omission rows. Restored sticky prompts fold before the first paint, and the composer toolbar keeps its height as context usage appears or disappears.
- Dismissed context cards stay closed, and manually opened process folds stay open while messages stream.
- Permission and question answers remain attached to their originating session when the active view changes. Session and attachment paths reject invalid IDs and symlinks outside their storage roots; the browser harness requires its handshake token and a local origin.
- IntelliJ sidecar startup serializes view attachment and message delivery, rejects stale process callbacks, and stops repeated restart failures. Windows resource paths remain slash-separated, and IDE settings survive an application restart.

## [1.2.0] - 2026-09-10

### Added

- IntelliJ IDEA plugin (2026.1 and later). The same conversation UI, sessions, accounts and settings as the extension, hosted in a tool window and in editor tabs, with the agent CLIs driven by a Node.js sidecar. Terminal logins and installs open an IDE terminal, `@` file search uses the project index, the theme follows the IDE live, and settings persist in the IDE. Distributed as one zip per OS and CPU (`acpira-<version>-<os>-<arch>.zip`, six variants) with a bundled Node.js 22 runtime; `ACPIRA_NODE` or a Node ≥ 22 on the shell `PATH` is used when no bundled runtime fits.
- Stable GitHub Releases also build the plugin zips, attach them to the Release and upload them to the JetBrains Marketplace.

### Changed

- The taglines describe the agent CLIs as harnesses and no longer present Acpira as a VS Code product.
- The session list no longer shows session-scope chips; the scope is set on the General settings page (`acpira.sessionScope`) only.
- Scrollable regions inside a message (thoughts, plans, diffs, terminal output, questions) hand the wheel back to the conversation once they reach their end instead of trapping it.

### Fixed

- Switching accounts or retrying keeps the agent's native session: the replacement CLI is re-authenticated and resumes the same session instead of replaying the transcript into a new one, so Devin's compacted context is not lost and the old process exiting no longer marks the session as failed.
- VS Code, Cursor and IntelliJ sidecars that share `~/.acpira` edit `accounts.json`, `secrets.json` and `sessions/prefs.json` under a file lock, so an account removed in one window is not resurrected by another and a preference write only replaces its own agent's entry.
- The context usage card stays closed after being dismissed; a process fold opened by hand stays open when the message is rebuilt during streaming.

## [1.1.2] - 2026-09-09

### Fixed

- Agent availability tests no longer assume Grok, Devin, and Kimi are already installed, so a clean CI runner matches a developer machine. 1.1.1's GitHub Release did not finish marketplace publication.

## [1.1.1] - 2026-09-09

### Added

- Settings now has an Appearance page: follow the VS Code theme or pin light/dark, UI and code font sizes, color vs +/- diff markers, font smoothing, and motion.
- Missing agent CLIs are detected live (poll while missing, re-check on focus) instead of staying grey until a reload. The agent page offers a one-line install, a terminal run, and a docs link; custom agents can declare `acpira.agents.<id>.install`.
- Official Grok and Kimi CLI quota is shown next to the local login without importing it as a switchable account. Remaining share and reset countdown sit on colored tubes.
- The session list is scoped to the current workspace by default (`acpira.sessionScope`). Under All, rows from other projects show the folder name and a "move here" action; a running session refuses the move.
- Workspace paths in markdown and inline code open in the editor, including `file://` links and `#L` line targets.
- Code diffs keep syntax highlighting, line numbers, and a copy control. Highlighting waits until the output is visible.
- Confirmed Grok and Kimi todo-tool results render as a plan list in the conversation, without replacing the live to-do dock.

### Changed

- Sessions, accounts, and secrets now live in `~/.acpira` (override with `ACPIRA_HOME`) instead of VS Code `globalStorage` and SecretStorage. Existing data is copied once on first launch; the previous location is left untouched. Secrets are stored in `secrets.json` (mode 600), not the OS keychain. VS Code and Cursor share the directory, so opening the other IDE still brings its sessions and accounts along.
- Auto `/compact` now runs after a turn ends and again before the next user-facing prompt when usage is still over the threshold. The context panel shows the agent window, the budget marker, and that compact waits for the next message.
- Grok context usage refreshes while a turn is running instead of waiting for it to finish.
- Streaming a turn no longer re-renders unchanged history, so long sessions stay responsive while tokens arrive.
- README now has a product story, bilingual roadmap, and demo stills/GIFs of the real interface.
- Process action rows (tools and thoughts) use a quieter verb color until hover.

### Fixed

- Two windows no longer overwrite each other's session list: `index.json` is a cache, record files are the truth, and a deletion in one window wins over a live session in the other. Soft-deleted sessions move to `sessions/trash/` for the undo window. A new session's first write no longer races the index reconcile (that used to toast as if the chat had been deleted elsewhere).
- Kept and newly pasted attachments share one row in the history and queue inline editors.
- A trailing thought or to-do update after the last tool call no longer swallows the reply into the process fold. An opened thought stays visible when the first tool call starts a fold, and question records stay at the point they were asked.
- The send button stays visible if the metal shader never paints a first frame.
- Stale "running" snapshots no longer keep a finished turn on Working.
- Menus near the top of the shell (including the history editor) flip down instead of clipping.
- Hiding the sidebar no longer leaves a still-visible prompt folded as if the history had been compressed.
- Connected rails grow with an opening panel instead of freezing. The working row fades out instead of dropping, and clicking a prompt opens the history editor without a transition so the click lands in the text.
- Empty session-list search stays the height of one item row.

## [1.1.0] - 2026-09-09

### Added

- Activity Bar chat view (primary sidebar), plus **Acpira: Open Chat**. The view can be moved to the secondary sidebar from the icon context menu.
- User prompts stick to the top of their exchange and fold to a few lines once stuck, so a long message does not wall off the reply. Click the card to edit (and copy from the editor); hover copy actions are gone.
- Overlay-style scrollbars: the hairline thumb shows while a pane is scrolling or under the pointer, never as a permanent grey bar.
- Model panels use a searchable command list once a catalog is large; menus, switches, radios, dialogs, and toasts share Base UI primitives.

### Changed

- Chat overlays and settings controls share one primitive set (`DropdownMenu`, `Command`, `Switch`, `RadioGroup`, `Dialog`, `Collapsible`). Stylesheets are split into tokens / base / prose / motion / chat with explicit cascade layers.
- Tool rows distinguish queued from in-progress (`Read queued` vs `Read…`). Compaction's live label is just Compacting.
- Context usage caps the ring at the auto-compact threshold when that budget is smaller than the agent's reported window.

### Fixed

- Devin background shells no longer look like a hung generic tool. A parked exec is skipped as current activity; `get_output` / `kill_shell` show as wait/stop on the parked command.
- Opening an attachment uses `vscode.open`, so images and other binaries preview instead of failing as "the file appears to be binary".

## [1.0.2] - 2026-09-08

### Added

- Each sidebar and editor webview now keeps its own active session. Session events go only to viewers showing that conversation; the shared list and process pool stay global.
- New chats reuse a warm, initialize-only agent process. Opening `+` on an empty same-agent session keeps that session instead of killing it, and the composer can accept the first prompt while startup finishes.
- Streamed text fades in per grapheme with a bounded visual backlog and no chunk batching. Live row slots enter in sequence; connected rails attach to icon strokes and end in a short solid dot.

### Changed

- The turn heading owns the only activity orb. Working stays visible across tool changes and fold expansion; thought rows use a static icon plus shimmer; initialization reuses the connecting orb; approval and question waits pause on static icons.
- Permission cards use a compact approvals menu instead of a stacked option list.
- Native reasoning presentation splits on/off from Low / High / Max, so DeepSeek Off is a Thinking switch rather than a radio sibling. Vendor marks resolve from option IDs, so a bare K3 name still brands as Kimi.
- History stays static. Disabled motion and reduced-motion settings also stop rail animations.
- Local `.agents/skills` is ignored in the packaged extension, and the marketplace description is tighter.

### Fixed

- After a Kimi model switch, leftover thinking values the new model does not offer are dropped, and a native thinking id is written so the phantom value does not stay on the wire.
- Empty thought blocks stay hidden. Completed edit diffs keep their stats in every tool-line mode, including collapsed rows.
- Tool generation time is no longer counted as thinking duration.
- A finished to-do dock stays visible only while its own turn is still running; open entries remain pinned across turns. To-do expansion spacing is tighter and no longer jumps when the list updates.
- Account quota is fetched as soon as an account is imported or logged in, without waiting for a session. Settings rows re-read when the account set changes while the page is open. Stored account details no longer include the user name.
- Menu content columns stay aligned when a row is checked.
- The session list popover empty state matches the search field inset, skips the trailing list container so padding stays symmetric, and uses a neutral working spinner.

## [1.0.1] - 2026-09-08

### Changed

- Renamed the project and extension to Acpira, published as `hotic.acpira`.
- Updated command IDs, settings, client metadata, and repository links to the `acpira` namespace.
- Updated GitHub Release automation to publish the renamed extension to both marketplaces.
- Extension storage and saved credentials use the new identity; earlier development installs require account re-import and settings reconfiguration.

## [1.0.0] - 2026-09-08

### Added

- Chat shell in the VS Code / Cursor secondary sidebar that drives official ACP CLIs (`grok agent stdio`, `devin acp`, `kimi acp`) and custom ACP commands.
- Sessions, permission approvals, multi-account logins, image and file attachments, a mid-turn prompt queue, and auto-compaction via `/compact`.
- Plan document cards (preview, View Plan, Build) kept outside the process fold.
- Historical message editing by reconstructing context into a fresh `session/new`.
- Settings for language, default agent, compact threshold, hidden option families, and appearance axes.

### Changed

- Follow-up steer / interrupt and MCP injection settings are not shipped in 1.0; mid-turn sends always queue.
