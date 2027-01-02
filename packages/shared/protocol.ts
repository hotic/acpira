import type { ContextContent, ContextRaw, ContextReport } from './context';
import type { RemoteAccessOp, RemoteAccessView } from './devices';
import type { ConnectionOp, ConnectionView, InboundPeer, RemoteDirEntry, SshHost } from './remote';
import type { AccountAction, AccountActionVia, AccountInfo, AddAccountVia, AgentId, AgentInfo, AgentInstallProgress, CategoryOp, ConfigControl, Draft, FullDiffSource, GoalAction, ImageDraft, NativeSessionInfo, QuestionAnswers, QueuedPrompt, SessionCategories, SessionControls, SessionSummary, SlashCommand, Turn, TurnSettings } from './transcriptCore';
import type { SessionView } from './transcript';
export type { AddAccountVia, AccountActionVia, AccountAction, AgentInstallProgress } from './transcriptCore';
import type { Appearance, AxisKey } from './appearance';
import type { HiddenMap, SettingKey, SettingsView, VoiceEngine } from './settings';
import type { Locale } from './i18n';
import type { AgentInventory } from './inventory';
import type { SharedAction, SharedView } from './sharedConfig';
import type { PluginAction, PluginCardOp, PluginMentionSource, PluginRowGroup, PluginSkin, PluginSlot, PluginsView } from './plugins';
import type { StorageAction, StorageDetail, StorageOutcome, StorageView } from './storage';
import type { UsageView } from './usage';
import type { ProbeOutcome, ProviderAction, ProviderMark, ProviderProbe, ProvidersView } from './providers';
import type { SessionPatch, SubagentPatch } from './sessionPatch';
import type { SessionEarlier } from './sessionWindow';
import type { PageContextOp } from './picker';
import type { ModelShapes } from './modelShapes';

// The new session list built from runs: [from, count] copies that many entries of the held list from index `from`, an
// object is a new or changed entry. `base` / `rev`: the list revision it applies to and makes (a whole list is 0, each
// patch one more); `size` is the length of the list it applies to (rust/crates/acpira-shared/src/sessions_patch.rs)
export interface SessionsPatch {
  base: number;
  rev: number;
  size: number;
  runs: Array<[number, number] | SessionSummary>;
}

// Session export formats: Markdown to read, JSON for tooling, plain text holding only what was said (export_transcript.rs export_text)
export type ExportFormat = 'markdown' | 'json' | 'text';

// Message contract between host ↔ webview; both sides trust only this file

export type WebviewHost = 'sidebar' | 'editor';

// The desktop app's menu bar commands the page carries out (HostMsg shellCommand), each what its shortcut does there; the
// layout picks write acpira.desktopLayout as the gear menu does; `about` opens settings on About (the updater's check)
export type ShellCommand = 'newSession' | 'search' | 'openFolder' | 'quickOpen' | 'close' | 'settings' | 'about' | 'sidebar' | 'toolPanel' | 'terminal' | 'changes' | 'browser' | 'layoutChat' | 'layoutFiles';

// The desktop app updating itself (rust/crates/acpira-desktop/src/update/state.rs UpdateState, docs/dev/desktop.md
// "Updates"): made by the shell, never by the sidecar. `manual` says why this install only links to the release page
export type UpdatePhase = 'idle' | 'checking' | 'upToDate' | 'available' | 'downloading' | 'staging' | 'ready' | 'applying' | 'failed';
export type UpdateManualReason = 'notBundled' | 'translocated' | 'extracted' | 'readOnly' | 'notWritable' | 'unsigned' | 'unconfigured' | 'system';
export interface UpdateState {
  phase: UpdatePhase;
  // This build's version, and the newer one found (available and after)
  current: string;
  version?: string;
  notes?: string;
  // Download progress in bytes
  done?: number;
  total?: number;
  error?: string;
  manual?: UpdateManualReason;
  // When the last check finished (ms since the epoch)
  checkedAt?: number;
  // New versions download and stage on their own
  auto: boolean;
  releaseUrl: string;
}

// The desktop app's menu bar as data (rust/crates/acpira-desktop/src/menu.rs page_menu), for a window without a global
// menu bar (Windows): the page draws it in its title row. `id` goes back in menuCommand; `page` items are the page's own
// shortcuts, which it already runs on their keys; `key` is the shortcut as shown (`Ctrl+Shift+N`)
export type DesktopMenuEntry =
  | { kind: 'item'; id: string; label: string; key?: string; page?: boolean; checked?: boolean }
  | { kind: 'submenu'; label: string; items: DesktopMenuEntry[] }
  | { kind: 'separator' };
export interface DesktopMenu { label: string; items: DesktopMenuEntry[] }
// The window controls the page draws when the window has no system title bar (Windows)
export type WindowControl = 'minimize' | 'maximize' | 'close' | 'pin' | 'unpin';

// What a shell toast's button posts back (HostMsg toast `action`)
export type ToastCommand = 'updateInstall';

// Desktop crash recovery (RootBoundary.tsx): works directly with the desktop shell even before engine init.
export type RecoveryAction = 'init' | 'showLog' | 'enableSafeMode' | 'openEmpty' | 'openReleases';

export interface RecoveryState {
  update?: UpdateState;
  safeMode: boolean;
  canSafeMode: boolean;
  canSkipSession: boolean;
  maximized?: boolean;
  releasesUrl: string;
  action?: 'enableSafeMode' | 'openEmpty';
  requestId?: string;
  ok?: boolean;
  error?: string;
}
// A toast's file: the Open button's label and path, and the label of a second button that shows it in the OS file manager
// (labels already localized by the engine)
export interface ToastOpen { label: string; path: string; reveal?: string }

// An agent CLI the shell found on PATH before the engine first ran (the first-run intro's row): its registry id and name
export interface DetectedAgent { id: string; name: string }

export interface EditTurnRequest {
  sessionId: string;
  turnIndex: number;
  turnCount: number;
  originalText: string;
  turnId?: string;
  text: string;
  retainedAttachments: number[];
  attachments: Draft[];
  settings: TurnSettings;
  intent?: 'replace' | 'continue';
}

export interface InitState {
  host: WebviewHost;
  openDefaultApp?: boolean;
  appearance: Appearance;
  agents: AgentInfo[];
  accounts: AccountInfo[];
  accountActions?: AccountAction[];
  agentInstalls?: AgentInstallProgress[];
  hidden: HiddenMap;
  sessions: SessionSummary[];
  // User categories of the session list (absent from an older host)
  categories?: SessionCategories;
  active?: SessionView;
  // The settings page swaps in over the chat, so every webview carries the settings view and the resolved locale from the start
  settings: SettingsView;
  locale: Locale;
  // Home / workspace root, for shortening paths in the inventory lists
  home: string;
  cwd: string;
  // Webview URI of the sessions directory: an attachment blob is loaded from `${blobBase}/${sessionId}/${blob}`
  blobBase?: string;
  // Where chats' folders live (`<ACPIRA_HOME>/chats`): a session whose cwd is directly inside is a chat, not a project
  chats?: string;
}

// One hit of the @ file search: file URI plus the workspace-relative path shown in the list
export interface FileHit {
  uri: string;
  path: string;
}

// The desktop tool panel's reads of a session's project (rust/crates/acpira-host/src/project_files.rs). Paths are relative
// to the project folder with `/` separators
export interface ProjectEntry {
  name: string;
  dir?: boolean;
}
// A changed stretch of a file as it is now: `add` lines from line `at` (1-based) are new, the `del` lines stood just before
// line `at` (one past the last line for lines removed at the end)
export interface ProjectHunk {
  at: number;
  add: number;
  del?: string[];
}
// A file the session changed against what it held before the session's first edit; absolute when outside the project
export interface ProjectChange {
  path: string;
  add: number;
  del: number;
  gone?: boolean;
}
// What a file's hunks are measured against: before the session's first edit of it, or the last commit
export type ProjectBase = 'session' | 'head';
// M modified, A added, D deleted, U untracked, I ignored; a folder as a whole ends in `/`
export type GitMark = 'M' | 'A' | 'D' | 'U' | 'I';
// Why a listing or a read failed; anything else is the system's own message
export type ProjectError = 'noProject' | 'outside' | 'missing' | 'exists' | 'binary' | 'tooLarge';
// A change from the tool panel's tree: an empty file or a folder, a rename or move (never over an existing entry), a
// delete (to the system's trash on this computer, for good on an SSH host)
export type ProjectEdit =
  | { op: 'create'; path: string; dir?: boolean }
  | { op: 'rename'; path: string; to: string }
  | { op: 'delete'; path: string };

// Source control of a session's project, the tool panel's tab (rust/crates/acpira-host/src/scm.rs). A repository is named
// by `dir`, its top folder on the machine the project is on; a change's path is relative to it with `/` separators
export interface ScmRepo {
  dir: string;
  name: string;
  // A linked work tree of `parent`
  worktree?: boolean;
  // The repository it is listed under: the one it is a work tree of, or the one whose folder holds it
  parent?: string;
  // Absent on a detached HEAD, which `head` names by its short hash
  branch?: string;
  head?: string;
  // The branch it tracks; `ahead` / `behind` count against it
  upstream?: string;
  ahead: number;
  behind: number;
  dirty?: boolean;
}
// R renamed (`from`), C in conflict, the rest as GitMark
export type ScmMark = 'M' | 'A' | 'D' | 'R' | 'U' | 'C';
export interface ScmChange {
  path: string;
  mark: ScmMark;
  from?: string;
}
// What the index holds against the last commit, and what the work tree holds against the index (untracked files among
// them); `cut` when the lists stop short of everything
export interface ScmStatus {
  repo: ScmRepo;
  staged: ScmChange[];
  changes: ScmChange[];
  cut?: boolean;
}
export interface ScmCommit {
  hash: string;
  short: string;
  parents: string[];
  author: string;
  // Seconds since the epoch
  time: number;
  refs?: string[];
  subject: string;
  email?: string;
  // Message lines after the subject, trimmed and capped by the engine
  body?: string;
}
export interface ScmBranch {
  name: string;
  remote?: boolean;
  current?: boolean;
}
export type ScmMediaKind = 'image' | 'video' | 'audio' | 'pdf';
export interface ScmFile {
  text?: string;
  // Media: the blob materialized at `path` on the engine's machine (served by the desktop /file route in ranges).
  // Small images also carry base64 `image` + `mime` for shells without that route
  kind?: ScmMediaKind;
  path?: string;
  image?: string;
  mime?: string;
  hunks?: ProjectHunk[];
  error?: ProjectError | string;
}
// No `paths` means every path. A change answers with the repository's status after it. `pull` is fast-forward only,
// `push` sets the upstream on a branch that has none, `discard` sends untracked files to the trash (for good on an SSH host)
export type ScmAsk =
  | { op: 'repos' }
  | { op: 'status' | 'branches' | 'pull' | 'push' | 'fetch' | 'commitMessage'; repo: string }
  | { op: 'log'; repo: string; limit?: number }
  | { op: 'commitFiles'; repo: string; hash: string }
  | { op: 'commitFile'; repo: string; hash: string; path: string; from?: string }
  | { op: 'stage' | 'unstage' | 'discard'; repo: string; paths?: string[] }
  | { op: 'commit'; repo: string; message: string; all?: boolean; amend?: boolean }
  | { op: 'checkout'; repo: string; branch: string; create?: boolean };
export interface ScmReply {
  repos?: ScmRepo[];
  status?: ScmStatus;
  commits?: ScmCommit[];
  branches?: ScmBranch[];
  message?: string;
  files?: ScmChange[];
  file?: ScmFile;
}

// The desktop session palette is independent of the history and mobile search contract.
export interface SessionFindOptions {
  session?: string;
  folders?: string[];
  agent?: AgentId;
  source?: 'user' | 'reply' | 'tool';
  matchCase?: boolean;
  wholeWord?: boolean;
  regex?: boolean;
  // Single-session literal search. Return counts by round instead of one preview per session.
  inChat?: boolean;
}

// A session whose saved conversation contains every term of a history search, with the text around the first match
export interface SessionHit {
  id: string;
  snippet: string;
  location?: SearchLocation;
  // Remote results outside the project's subscription live only for this search.
  summary?: SessionSummary;
}

export interface SearchLocation {
  turn: number; // 1-based session round, as in SessionLocator
  source: NonNullable<SessionFindOptions['source']>;
  text: string;
}

export interface SessionMatch extends SessionHit {
  occurrences?: [turn: number, source: SearchLocation['source'], count: number][];
  // A literal matched by the engine's regex, never a pattern to run on the UI thread.
  matched?: string;
  scattered?: boolean;
}

// A line range of an editor document as the IDE shell reports it: 1-based inclusive lines, the selected text verbatim
export interface EditorSelection {
  uri: string;
  startLine: number;
  endLine: number;
  text: string;
}

// Context another tool shares into the composer (an extension's selection, elements picked on a web page): who shares it,
// and the pieces. The shells validate and cap it before a page sees it (`packages/engine-client/contextApi.ts`)
export interface ContextSource {
  // Stable id, one live slot per id (`asgard.questCanvas`, `browser`)
  id: string;
  // Display name, also written into the prompt header
  name: string;
}

export interface ContextItem {
  // Chip label
  label: string;
  // What the agent receives
  text: string;
  // What it was taken from (a document, a page URL)
  uri?: string;
  comment?: string;
}

// The browser panel: its own webview (window.__acpira.host === 'browser'), with no sidecar view behind it. The shell keeps
// the engine's preview proxy for it and hands picked elements on to the chat as context (apps/vscode/src/browserPanel.ts)
export interface BrowserLook {
  appearance: Appearance;
  theme: SettingsView['theme'];
  uiFontSize: number;
  codeFontSize: number;
  fontSmoothing: boolean;
  locale: Locale;
}

// A page opened in the browser panel before, for the address bar's suggestions (most recent first)
export interface BrowserPage {
  url: string;
  title: string;
}

export type BrowserHostMsg =
  // `target`: the page as asked for (what the address bar shows); `src`: the proxy address as this webview reaches it;
  // `token`: what the picker stamps its messages with
  | { type: 'browserFrame'; target: string; src: string; token: string }
  | { type: 'browserError'; target: string; error: string }
  | { type: 'browserLook'; look: BrowserLook }
  | { type: 'browserHistory'; pages: BrowserPage[] }
  // The answer to browserContext, for the page's promise: `error` when the payload was refused, `shown` for a `set`
  | { type: 'browserContextDone'; id: string; error?: string; shown?: boolean };

export type BrowserMsg =
  | { type: 'browserReady' }
  | { type: 'browserNavigate'; url: string }
  // The page the frame shows now (also after in-page navigation), recorded in the history
  | { type: 'browserTitle'; url: string; title: string }
  // Picked elements with the user's comment, bound for the chat
  | { type: 'browserAdd'; item: ContextItem }
  | { type: 'browserOpenExternal'; url: string }
  // The page's own window.acpira.context call (packages/picker), untrusted: the shell parses it like acpira.context.set / add
  | { type: 'browserContext'; id: string; op: PageContextOp; payload: unknown };

// Links in agent output open on the host side; only these schemes are ever handed to openExternal
export function isSafeExternalUrl(url: string): boolean {
  try {
    return ['https:', 'http:', 'mailto:'].includes(new URL(url).protocol);
  } catch {
    return false;
  }
}

// Voice input. The first three failures are the microphone's (kept from the app, none connected, no recording command on
// Linux), `model` is a language whose pack is not downloaded, `speech` and `off` are the system recognizer's (permission
// refused, Dictation switched off)
export type VoiceFailure = 'microphone' | 'noDevice' | 'noRecorder' | 'model' | 'unavailable' | 'speech' | 'off';
// A pack is downloaded once and covers every language in `langs`. `bytes` is what its download still transfers, the
// published size once installed; `progress` (0..1) while it downloads
// langs: what it can be asked to hear, one at a time; also: what it hears beside any of them
export interface VoicePack { id: string; langs: string[]; also?: string[]; bytes: number; installed: boolean; progress?: number; error?: string }
export interface VoiceDevice { id: string; name: string; default?: boolean }
// `id` is the page's number for one dictation. `text` always carries everything said so far, since a recognizer goes back
// on its words. `packs`, `system` and `gone` reach every page: the packs changed, the languages the system's recognizer
// takes, the listening process ended (whatever was running with it)
export type VoiceMsg = { type: 'voice' } & (
  | { state: 'info'; packs: VoicePack[]; devices: VoiceDevice[] }
  | { state: 'packs'; packs: VoicePack[] }
  | { state: 'system'; langs: string[] }
  | { state: 'listening'; id: number }
  // One loudness (0..1) per 50 ms
  | { state: 'level'; id: number; levels: number[] }
  | { state: 'text'; id: number; text: string }
  | { state: 'done'; id: number }
  | { state: 'failed'; id: number; reason: VoiceFailure; detail?: string | null }
  | { state: 'gone' }
);
// `stop` hears the rest out and answers `done` after the last `text`; `cancel` answers nothing
export type VoiceOp = { type: 'voice' } & (
  | { op: 'info' }
  // script: the offline model's one Chinese pack writes either script; `hans` asks for Simplified
  | { op: 'start'; id: number; engine: VoiceEngine; lang: string; script?: 'hans'; device?: string; words: string[] }
  | { op: 'stop' | 'cancel'; id: number }
  | { op: 'download' | 'cancelDownload' | 'remove'; pack: string }
);

export type HostMsg =
  // requestId is scoped to one viewer. SSH peers negotiate sideChat and translate ids on their shared view.
  | { type: 'sideChat'; requestId: string; session?: SessionView; patch?: SessionPatch; error?: string }
  // The shell's attention chime (a `notify` platform request with `sound`): the page plays it, the shell picks one page to do so
  | { type: 'chime' }
  // The VS Code shell asks the page whether a URL answers from the user's machine (the page renders there even when the
  // extension host is remote); answered with probeResult. Never sent by the sidecar
  | { type: 'probeUrl'; id: string; url: string }
  // The VS Code shell's answer to copyImage / saveImage: the image is on the system clipboard or written to disk, or why not. Never sent by the sidecar
  | { type: 'copiedImage'; id: string; error?: string }
  | { type: 'savedImage'; id: string; saved?: boolean; error?: string }
  // The desktop shell's folder / file dialogs answered pickFolder / pickFile: the path picked, absent when dismissed. Never sent
  // by the sidecar
  | { type: 'pickedFolder'; path?: string }
  | { type: 'pickedFile'; path?: string }
  // The desktop shell's toast (the engine's `toast` platform request), shown in the page's own toast stack; `open` adds a
  // button that opens that file (label already localized), `action` one that posts that shell command back. Never sent by
  // the sidecar
  | { type: 'toast'; level: 'info' | 'error'; text: string; open?: ToastOpen; action?: { label: string; command: ToastCommand } }
  // The desktop shell's updater: its state, sent to each page on init and on every change. Never sent by the sidecar
  | { type: 'updateState'; state: UpdateState }
  // The desktop shell's recovery snapshot and action results, sent directly to RootBoundary without waiting for init
  | { type: 'recoveryState'; state: RecoveryState }
  // The desktop shell's menu bar: the page runs the command as its own shortcut would. Never sent by the sidecar
  | { type: 'shellCommand'; command: ShellCommand }
  // The desktop shell's menu bar for the page to draw (Windows), on init and whenever it changes (language, layout, the
  // updater's item), and whether the window is maximized (the restore glyph). Never sent by the sidecar
  | { type: 'desktopMenu'; menus: DesktopMenu[] }
  | { type: 'windowState'; maximized: boolean; pinned?: boolean }
  // The shell's listening process, or its system recognizer (docs/dev/voice.md). Never sent by the sidecar
  | VoiceMsg
  // Desktop shell only: re-dock a popped-out standalone side chat into its parent window's floating stage
  | { type: 'openSideChat'; sessionId: string; parentId: string; token?: string; x?: number; y?: number; width?: number; height?: number; hostW?: number; hostH?: number }
  // Desktop shell only: Option C pop-out / dock-back handoff phases (prepare -> reveal? -> commit | cancel)
  | { type: 'sideChatHandoff'; sessionId: string; token: string; phase: 'prepare' | 'reveal' | 'commit' | 'cancel'; role: 'popout' | 'dock' }
  // The first-run flow (packages/ui/welcome), never sent by the sidecar: the agent CLIs the shell found on PATH before any
  // engine ran (answering detectAgents), and why the data folder could not be created (answering createDataHome)
  | { type: 'detectedAgents'; agents: DetectedAgent[] }
  | { type: 'firstRunError'; error: string }
  // The desktop tool panel's browser tabs, never sent by the sidecar: a message for the page in tab `tab`, the address bar's
  // history for the new-tab page (`running`: the ones whose server answered just now), and open_browser (`tab` names a tab
  // of this window the shell navigated; absent, the page opens a tab on `url`; `sessionId` / `cwd`: the asking session and
  // its folder, whose tabs the page joins)
  | { type: 'panelBrowser'; tab: string; msg: BrowserHostMsg }
  | { type: 'panelHistory'; pages: BrowserPage[]; running: string[] }
  | { type: 'panelOpenBrowser'; url: string; tab?: string; sessionId?: string | null; cwd?: string | null }
  // The next five come from the IDE shell itself, not the sidecar: editor state is UI, and the engine never sees it until a prompt carries it.
  // The editor's current selection, on every change; absent when nothing (or no file: document) is selected
  | { type: 'editorSelection'; selection?: EditorSelection }
  // The editor's "Add to chat" action: pin this range into the composer
  | { type: 'addSelection'; selection: EditorSelection }
  // Text just copied from an editor, so pasting the same text into the composer becomes a selection chip instead
  | { type: 'editorCopy'; selection: EditorSelection }
  // Another tool's live selection, one slot per source: it replaces what that source offered before, absent items clear it.
  // Shell-originated like the editor's (`acpira.context.set`)
  | { type: 'contextSelection'; source: ContextSource; items?: ContextItem[] }
  // Pin context into the composer like "Add to chat" (`acpira.context.add`, a pick in the browser panel)
  | { type: 'addContext'; source: ContextSource; items: ContextItem[] }
  // The shell brings a session up in this page (a session link opened from outside, a notification's Open button): the page
  // selects it and leaves the settings page if it is there. Never sent by the sidecar
  // The shell asks the page to leave settings if needed and focus the main composer (optionally once `session` becomes active)
  | { type: 'focusComposer'; session?: string }
  | { type: 'showSession'; id: string; detach?: boolean; turn?: number; to?: number; text?: string; end?: string }
  | { type: 'editTurnResult'; requestId: string; error?: string }
  | { type: 'renameSessionResult'; seq: number; error?: string }
  // Completion belongs to this delete request; only the engine holding its undo may offer Restore.
  | { type: 'deleteSessionResult'; requestId: string; undo: boolean; error?: string }
  // Model-generated title suggestion for an inline rename
  | { type: 'suggestSessionTitleResult'; requestId: string; title?: string; error?: string }
  | { type: 'init'; state: InitState }
  | { type: 'appearance'; appearance: Appearance }
  | { type: 'agents'; agents: AgentInfo[] }
  | { type: 'sessions'; sessions: SessionSummary[] }
  // The category list changed (here or in another window)
  | { type: 'categories'; categories: SessionCategories }
  // The view shows no session: a project shell (`ShellEnv.projects`) with no project left shows its empty state
  | { type: 'noSession' }
  // The session this view picked cannot be shown (record gone or unreadable). The webview keeps what it showed and
  // relies on the toast; a page that waits for the view (the phones' chat screen) shows `reason` instead
  | { type: 'sessionUnavailable'; id: string; reason: string }
  | { type: 'session'; session: SessionView; evicted?: string[] }
  // Only to pages that said `patches` in ready: the changes since the view sent last (sessionPatch.ts)
  | { type: 'sessionPatch'; patch: SessionPatch; evicted?: string[] }
  // Reply to loadEarlier, only to pages that said `window` in ready: the part right ahead of what the page holds (sessionWindow.ts)
  | { type: 'sessionEarlier'; chunk: SessionEarlier }
  // Only to pages that said `listPatches` in ready: the session list as runs over the list sent last (sessions_patch.rs)
  | { type: 'sessionsPatch'; patch: SessionsPatch }
  // One observed subagent's transcript, pushed to the viewer that asked for it; rev grows with every change
  | { type: 'subagent'; sessionId: string; subagentId: string; rev: number; running: boolean; pendingBlobs?: boolean; turns: Turn[] }
  // Only to pages that said `subagentPatches` in ready: incremental tail patch against the previous rev (sessionPatch.ts)
  | { type: 'subagentPatch'; patch: SubagentPatch }
  | { type: 'accounts'; accounts: AccountInfo[] }
  | { type: 'accountActions'; actions: AccountAction[] }
  // Every agent's latest in-app install, on each change (throttled while output streams)
  | { type: 'agentInstalls'; installs: AgentInstallProgress[] }
  | { type: 'hidden'; hidden: HiddenMap }
  // The settings view plus the resolved locale (a language change swaps both at once)
  | { type: 'settings'; settings: SettingsView; locale: Locale }
  // Answers to the inventory / controls requests, one agent at a time (both are lazy: scanned / read on demand)
  | { type: 'inventory'; agent: AgentId; inventory: AgentInventory }
  // The Shared tab; error when the action that triggered this reply failed
  | { type: 'shared'; view: SharedView; error?: string }
  // The Storage tab; outcome for the action that triggered this reply, error when it failed
  | { type: 'storage'; view: StorageView; outcome?: StorageOutcome; error?: string }
  // The usage page: every saved session's turns folded by hour
  | { type: 'usage'; view: UsageView }
  // The plugin page, on request and on every change of the plugins (another engine's included); error when the action
  // that triggered this reply failed
  // The plugins' theme layer: after init and whenever it changes; empty takes it away (docs/dev/plugins.md)
  // `skin` names the theme plugin in effect, `generation` the plugins' state it was built from
  | { type: 'pluginTheme'; css: string; skin?: PluginSkin; generation?: number }
  // A frozen theme's backdrop, for a plugin card's thumbnail (pluginBackdrop); none when it has none or is gone
  | { type: 'pluginBackdrop'; plugin: string; snapshot: string; html?: string }
  | { type: 'plugins'; view: PluginsView; error?: string }
  // The plugins' interface pieces: after every init and whenever they change; empty takes them away
  | { type: 'pluginUi'; slots: PluginSlot[] }
  // A message a plugin's process sends its frames (ui/post), for that plugin's frames only
  | { type: 'pluginPost'; plugin: string; message: unknown }
  // Text (and optional attachments) a plugin's process puts into the composer (ui/composer): at the cursor, or in place of
  // the draft. With `session` a page showing it applies at once and other pages park it; without, only the focused page
  | { type: 'pluginComposer'; plugin: string; text: string; replace: boolean; session?: string; attachments?: Draft[] }
  // Native rows plugins mount inside matching project groups of the session list (`rows/set`), memory-only
  | { type: 'pluginRows'; groups: PluginRowGroup[] }
  // Live `@` mention sources plugins register for the composer picker (`mentions/set`), memory-only
  | { type: 'pluginMentions'; sources: PluginMentionSource[] }
  // Bring a session or virtual plugin view forward on the focused page (`ui/open`)
  | { type: 'pluginOpen'; plugin: string; session: string }
  // The answer to the pluginCall with the same id: the method's result, or why there is none
  | { type: 'pluginCalled'; id: string; result?: unknown; error?: string }
  // shapes: the agent's remembered per-model parameters (modelShapes.ts), so a model picked in settings shows its own efforts
  // `commands`: what the agent's newest session advertised, for a page with no session yet (the phone's new session page)
  // `cwd`: the request's, echoed; the answer is for a new session in that folder
  | { type: 'controls'; agent: AgentId; controls: ConfigControl[]; modeState?: SessionControls; shapes?: ModelShapes; commands?: SlashCommand[]; cwd?: string }
  // The sources that carry a logo of their own, on every page (unlike Providers, which Settings alone pulls):
  // optionBrand reads these to give a private model its mark, MarkSvg to draw it
  | { type: 'providerMarks'; marks: ProviderMark[] }
  // The built-in agent's model sources; error when the action that triggered this reply failed
  | { type: 'providers'; view: ProvidersView; error?: string }
  // The answer to the providerProbe with the same id
  | { type: 'providerProbed'; id: string; outcome: ProbeOutcome }
  // Reply to searchFiles; seq echoes the request so stale replies can be dropped
  | { type: 'files'; seq: number; files: FileHit[] }
  // Reply to listNativeSessions: the agent's own sessions in this workspace, with localId marking the ones already imported
  | { type: 'nativeSessions'; agent: AgentId; sessions: NativeSessionInfo[]; error?: string }
  // Reply to searchSessions; seq echoes the request so stale replies can be dropped
  | { type: 'sessionHits'; seq: number; hits: SessionHit[] }
  | { type: 'sessionMatches'; seq: number; hits: SessionMatch[]; filtered: boolean }
  // Reply to diffSource: the whole files behind one diff, absent when the session or the diff is gone
  | { type: 'diffSource'; seq: number; source?: FullDiffSource }
  // Reply to imageBlob: the session blob name for an image file path, absent when unreadable
  | { type: 'imageBlob'; seq: number; blob?: string }
  // Reply to stageFile: the staged file's session blob name and size, or why not (`outside`, `missing`, `tooLarge`, …)
  | { type: 'stagedFile'; seq: number; blob?: string; size?: number; error?: ProjectError | string }
  // Reply to sessionMarkdown: the session as Markdown, or why it could not be read
  | { type: 'sessionMarkdown'; seq: number; markdown?: string; error?: string }
  // Reply to handOverSession: the session's record JSON and any queued prompts, `skipped` when `onlyCopy` found a
  // host-owned session, or `error` when handover was refused
  | { type: 'sessionHandOver'; seq: number; record?: string; queued?: QueuedPrompt[]; skipped?: boolean; error?: string }
  // Replies to the desktop tool panel's reads, each echoing its request's seq
  | { type: 'projectDir'; seq: number; entries: ProjectEntry[]; error?: ProjectError | string }
  | { type: 'projectStatus'; seq: number; root?: string; marks: Record<string, GitMark> }
  | { type: 'projectFile'; seq: number; text?: string; hunks?: ProjectHunk[]; error?: ProjectError | string }
  | { type: 'projectEdit'; seq: number; error?: ProjectError | string }
  | { type: 'scm'; seq: number; reply: ScmReply; error?: ProjectError | string }
  | { type: 'sessionChanges'; seq: number; files: ProjectChange[] }
  // Replies to the context reads (context.ts), each echoing its request's seq: absent when the session's agent reports no
  // split (or no longer holds the conversation it was asked about)
  | { type: 'sessionContext'; seq: number; report?: ContextReport }
  | { type: 'sessionContextItem'; seq: number; content?: ContextContent }
  | { type: 'sessionContextRaw'; seq: number; raw?: ContextRaw; error?: string }
  // SSH hosts (helloOk.features has 'remote'): the list on every change with the computers reaching this one over SSH
  // (`inbound`, absent when none), the add dialog's ~/.ssh/config hosts, and a folder listing of a host for the remote
  // folder picker, echoing its request's seq
  | { type: 'connections'; connections: ConnectionView[]; inbound?: InboundPeer[] }
  | { type: 'sshHosts'; hosts: SshHost[]; error?: string }
  | { type: 'remoteDir'; seq: number; alias: string; path: string; entries: RemoteDirEntry[]; error?: string }
  // A folder of the engine's own computer for a paired device's add-project picker, echoing its request's seq: the
  // normalized path, its parent (absent at a root) and the folders in it (folders only, dot-folders left out)
  | { type: 'localDir'; seq: number; path: string; parent?: string; entries: RemoteDirEntry[]; error?: string }
  // Paired devices (helloOk.features has 'remoteAccess'): the view on every change once asked for
  | { type: 'remoteAccess'; view: RemoteAccessView }
  // The tool panel's terminal tabs (rust/crates/acpira-host/src/terminal.rs): output as it comes, and the state. Answering
  // terminalOpen the state carries the size, the title, the output so far (`replay`, shown instead of what the page had)
  // and the exit if the shell ended; later only what changed. `error`: the shell could not start
  | { type: 'terminalOutput'; id: string; data: string }
  | { type: 'terminalState'; id: string; title?: string; cols?: number; rows?: number; replay?: string; exit?: TerminalExit; error?: string };

// How a terminal's shell ended: its exit code, or the signal that ended it
export interface TerminalExit { code: number; signal?: string }

// What the import popover currently holds for the agent it asked about
export interface NativeSessionsState {
  agent: AgentId;
  loading?: boolean;
  sessions: NativeSessionInfo[];
  error?: string;
}

// AccountAction and AgentInstallProgress live in transcriptCore.ts and are re-exported above.

// Session actions carry the id of the session the view was showing; the host refuses to apply one to a different
// session — a late message must never land on whatever happens to be active. Absent (tests / scripts): the viewer's current
// clientId (send, stop, permission, answer, steerQueued): set by a paired device, which resends with the same id after a
// lost link; the engine running the session runs each id once
export type SideChatOp =
  | { action: 'create'; agent: string; blank?: boolean; turnIndex?: number }
  | { action: 'open'; id: string }
  | { action: 'close'; discardEmpty?: boolean }
  | { action: 'handoff'; id: string; turnIndex: number; text: string };

export type WebviewMsg =
  | { type: 'sideChat'; sessionId: string; requestId: string; op: SideChatOp }
  | { type: 'editTurn'; requestId: string; edit: EditTurnRequest }
  // patches: the page applies sessionPatch messages; without it every push is the whole view
  // window: the page takes a session view that starts at its tail (SessionView.earlier) and asks for the rest with
  // loadEarlier (the paired phone); needs patches
  // textAppends: the page applies sessionPatch.textAppend suffixes; needs patches
  | { type: 'ready'; patches?: boolean; listPatches?: boolean; window?: boolean; textAppends?: boolean; subagentPatches?: boolean }
  // The part of the session right ahead of what the page holds, answered with one sessionEarlier
  | { type: 'loadEarlier'; sessionId: string }
  // A sessionPatch did not fit the view the page holds: the host sends the whole view again
  | { type: 'resync' }
  // A sessionsPatch did not fit the list the page holds: the host sends the whole list again
  | { type: 'resyncSessions' }
  // The page's window got focus. The VS Code shell keeps it (the last-used chat is where "Add to Chat" goes); the sidecar ignores it
  | { type: 'viewFocus' }
  // probeUrl's answer, kept in the VS Code shell like viewFocus: ok when anything answered over HTTP
  | { type: 'probeResult'; id: string; ok: boolean; error?: string }
  // Kept in the VS Code shell like viewFocus, where the page's boot config says imageCopy / imageSave: put the image bytes on the
  // system clipboard as a file named `name` (a GIF the web clipboard would flatten to one PNG frame, or a recording), or save them via the native dialog
  | { type: 'copyImage'; id: string; data: Uint8Array; name: string }
  | { type: 'saveImage'; id: string; data: Uint8Array; name: string }
  // An error the page did not handle: a render that threw (the page shows its error page instead), an uncaught
  // exception, an unhandled promise rejection. The desktop shell keeps it for desktop.log; from any other shell the
  // engine writes it to its own log
  | { type: 'pageError'; kind: 'render' | 'error' | 'rejection'; message: string; stack?: string; componentStack?: string }
  // Desktop shell only, kept there like viewFocus: show the system folder / file dialog; answered with pickedFolder / pickedFile
  | { type: 'pickFolder' }
  | { type: 'pickFile' }
  // Desktop shell only: the updater. Check now (`download`: fetch a newer version even with automatic downloads off),
  // restart into the staged version, switch automatic downloads
  | { type: 'updateCheck'; download?: boolean }
  | { type: 'updateInstall' }
  | { type: 'updateAuto'; on: boolean }
  // Desktop shell only: an item of the menu the page draws (desktopMenu), and the window's own controls
  | { type: 'menuCommand'; id: string }
  | { type: 'windowControl'; op: WindowControl }
  // Desktop shell only: crash-screen recovery actions that bypass engine init
  | { type: 'recovery'; action: RecoveryAction; url?: string; requestId?: string }
  // Desktop shell only: detach a side chat into its own native OS window, dock it back, detach to top-level, or focus/stage a handoff into its parent
  | { type: 'popoutSideChat'; sessionId: string; parentId: string; token?: string; x?: number; y?: number; width?: number; height?: number; viewportW?: number; viewportH?: number }
  | { type: 'dockSideChat'; sessionId: string; parentId: string; token?: string }
  | { type: 'detachSideChat'; sessionId: string; parentId: string }
  | { type: 'handoffSideChat'; sessionId: string; parentId: string; attachment?: Draft }
  | { type: 'sideChatHandoffReady'; sessionId: string; token: string; role: 'popout' | 'dock' | 'dock-reveal'; x?: number; y?: number; width?: number; height?: number; viewportW?: number; viewportH?: number; hidden?: boolean; animate?: boolean }
  | { type: 'growSideChat'; height: number }
  // Desktop shell only, macOS: the traffic lights' left edge in CSS px, the leading line of what the page has under them
  | { type: 'windowLights'; x: number }
  // Shells that can hear the microphone (`window.__acpira.voice`): kept by the shell, the engine never sees them
  | VoiceOp
  // Desktop shell only: the tool panel's browser tabs. A tab opens (on `url`, or empty), its page's messages go up, it
  // closes; the new-tab page asks for the address bar's history (answered with panelHistory)
  // folder: the session folder when it is on an SSH host, whose dev servers the tab shows
  | { type: 'panelBrowserOpen'; tab: string; url?: string; folder?: string }
  | { type: 'panelBrowser'; tab: string; msg: BrowserMsg }
  | { type: 'panelBrowserClose'; tab: string }
  | { type: 'panelHistory' }
  // The first-run flow (packages/ui/welcome), kept in the shell like pickFolder: which agent CLIs are on PATH (answered with
  // detectedAgents), and the user's yes to the data folder: the shell creates it and starts the engine, whose init ends
  // the flow (firstRunError when it could not). VS Code only: play the interface tour in an editor tab of its own, and
  // that tab's tour ended
  | { type: 'detectAgents' }
  | { type: 'createDataHome' }
  | { type: 'openTour' }
  | { type: 'tourDone' }
  // The tool panel's terminal tabs, run by the engine. Open terminal `id` (a login shell in `cwd`), or view it again
  // after a reload; keys and pastes (`binary`: each character one byte, xterm's legacy mouse reports); the laid-out size; how much output (UTF-16 units) the page has rendered, since output
  // pauses while too much is not; the page stops viewing it (it runs on a minute for a reload); the tab closed or restarts
  | { type: 'terminalOpen'; id: string; cwd?: string; cols?: number; rows?: number }
  | { type: 'terminalInput'; id: string; data: string; binary?: boolean }
  | { type: 'terminalResize'; id: string; cols: number; rows: number }
  | { type: 'terminalAck'; id: string; chars: number }
  | { type: 'terminalClose'; id: string }
  | { type: 'terminalKill'; id: string }
  // steer: sent while a turn runs with steering on (SessionView.canSteer); it joins that turn instead of queueing behind it
  | { type: 'send'; sessionId?: string; text: string; attachments?: Draft[]; steer?: boolean; clientId?: string }
  | { type: 'stop'; sessionId?: string; clientId?: string }
  // @ mention: fuzzy search over workspace files, answered with a `files` message
  | { type: 'searchFiles'; query: string; seq: number }
  // Full-text search over saved session conversations (user prompts and agent replies) for the history list
  | { type: 'searchSessions'; query: string; seq: number }
  | { type: 'findInSessions'; query: string; seq: number; find: SessionFindOptions }
  // SSH hosts (helloOk.features has 'remote'): the current list (then pushed on every change), an edit of one host,
  // the ~/.ssh/config hosts, a folder of a host (`path` absent: its home)
  | { type: 'connections' }
  | { type: 'connectionOp'; op: ConnectionOp }
  | { type: 'sshHosts' }
  | { type: 'remoteDir'; alias: string; path?: string; seq: number }
  // A folder of the engine's own computer for a paired device's add-project picker (`path` absent: the user's home, a
  // leading `~` expands to it), answered with localDir. The desktop picks a project with pickFolder instead
  | { type: 'localDir'; path?: string; seq: number }
  // Paired devices (helloOk.features has 'remoteAccess'): the view (then pushed on every change), and a change
  | { type: 'remoteAccess' }
  | { type: 'remoteAccessOp'; op: RemoteAccessOp }
  // The desktop tool panel: a folder of the session's project (`dir` relative, '' for the project itself), its git marks,
  // a file with its hunks against `base` (none: no hunks), the files the session's edits left changed
  | { type: 'projectDir'; sessionId: string; dir: string; seq: number }
  | { type: 'projectStatus'; sessionId: string; seq: number }
  | { type: 'projectFile'; sessionId: string; path: string; base?: ProjectBase; seq: number }
  | { type: 'projectEdit'; sessionId: string; edit: ProjectEdit; seq: number }
  // Source control of the session's project (ScmAsk), answered with scm
  | { type: 'scm'; sessionId: string; ask: ScmAsk; seq: number }
  | { type: 'sessionChanges'; sessionId: string; seq: number }
  // A session's context split (context.ts): the category sums for the composer ring's card, the whole tree (`detail`) for
  // the report tab; one leaf's content in the report `rev` describes; the last request as sent. Each answered with
  // its own message echoing seq
  | { type: 'sessionContext'; sessionId: string; seq: number; detail?: boolean }
  | { type: 'sessionContextItem'; sessionId: string; rev: string; id: string; seq: number }
  | { type: 'sessionContextRaw'; sessionId: string; seq: number }
  // The whole files behind the `nth` diff of a tool call (counted in `contents`, or `content` alone): page views carry
  // diff sources without their texts. Answered with a `diffSource` message echoing seq. subagentId names the subagent
  // transcript the diff was shown in (the inspector); absent, the session's own turns
  | { type: 'diffSource'; sessionId: string; toolCallId: string; nth: number; subagentId?: string; seq: number }
  // Stage a local/remote file path into the session's blob store for the page to show; answered with `imageBlob` echoing seq.
  // shown: a file the session's transcript names (a row's image, video or widget, a Markdown image), staged only when it
  // does; the only form a paired device may send. Without it any path, the computer's own pages only
  | { type: 'imageBlob'; sessionId: string; path: string; seq: number; shown?: boolean }
  // Stage any file of the session's project (or an absolute path), whatever its type, for a paired device to download and
  // open; answered with `stagedFile` echoing seq
  | { type: 'stageFile'; sessionId: string; path: string; seq: number }
  | { type: 'permission'; sessionId: string; blockId: string; optionId: string; clientId?: string }
  // The question card was closed: `answers` holds the answered questions only (option ids / free text); skip tells the agent to go on with what it has
  // `images`: image drafts by question id, for a card that takes them (QuestionBlock.images)
  | { type: 'answer'; sessionId: string; blockId: string; answers: QuestionAnswers; images?: Record<string, ImageDraft[]>; skip?: boolean; clientId?: string }
  | { type: 'buildPlan'; sessionId: string; planId: string; optionId?: string; model?: { configId: string; value: string } }
  | { type: 'openPlan'; sessionId: string; planId: string }
  | { type: 'setMode'; sessionId?: string; id: string }
  // also: parameters to set once the first pick has landed: a model picked together with its level
  | { type: 'setConfig'; sessionId?: string; configId: string; value: string; also?: Record<string, string> }
  | { type: 'selectSession'; id: string }
  // The view stops showing `id` without showing another (a phone back on its session list, or its app in the background),
  // so a turn ending there is no longer watched from it and gets its unread mark. Ignored unless `id` is what the view shows
  | { type: 'deselectSession'; id: string }
  // `category`: file the new session under that category (of the window's project) from the start
  // cwd: the project folder to start in (a project shell, `ShellEnv.projects`); the shell's workspace when absent
  // `chat` (project shells): the engine makes the session a fresh folder under InitState.chats, `cwd` ignored
  // Draft choices ride with creation so the first view and the first turn share the same picks.
  | { type: 'newSession'; agent?: AgentId; category?: string; cwd?: string; chat?: boolean; settings?: TurnSettings }
  // Supply seq to settle an optimistic title, including a rename refused by the owner.
  | { type: 'renameSession'; id: string; title: string; seq?: number }
  | { type: 'suggestSessionTitle'; requestId: string; id: string }
  | { type: 'deleteSession'; id: string; requestId?: string }
  | { type: 'restoreSession'; id: string }
  | { type: 'pinSession'; id: string; pinned: boolean }
  // Archive a session (left out of the list, kept on disk) or bring it back; a new prompt there brings it back too
  | { type: 'archiveSession'; id: string; archived: boolean }
  // The row menu's "mark as unread / read"; a session a page shows keeps the mark until a page selects it again
  | { type: 'setSessionUnread'; id: string; unread: boolean }
  // File a session under a category of its own project, or take it out (null); filing unpins it
  | { type: 'setSessionCategory'; id: string; category: string | null }
  // `file` with a create: file that session under the new category in the same step
  | ({ type: 'categoryOp'; file?: string } & CategoryOp)
  // The list's "mark all as read": every unread mark goes, for every engine and window on the machine (they share them)
  | { type: 'markAllRead' }
  // Re-home a session into another project folder: `cwd` (absent: this window's workspace folder) becomes its cwd and the agent
  // works there from the next open on; `category`, one of that project's, files it there in the same step
  | { type: 'moveSession'; id: string; cwd?: string; category?: string }
  // Start a new session of the same project whose transcript is this session's turns up to and including `turnIndex` (an
  // agent turn; absent forks from the session's last forkable reply); the native context is rebuilt from that transcript
  // on the fork's first prompt, like editTurn. `agent` continues it on another agent (its default account and remembered
  // settings); absent, the same agent and account. `branch` nests the fork as a single-level sub-branch under the root
  // session in the list; absent or false keeps it as an independent sibling session
  | { type: 'forkSession'; sessionId: string; turnIndex?: number; agent?: string; branch?: boolean }
  // Detach a sub-branch or side chat from its parent so it becomes an independent top-level session;
  // `select` switches the asking view to it in the same step (used when detaching a side chat)
  | { type: 'detachBranch'; id: string; select?: boolean }
  // Write the session as a file under the data dir's exports/ folder (an unchanged transcript reuses its last export); the toast offers to open it
  | { type: 'exportSession'; id: string; format: ExportFormat }
  // "Copy as Markdown": the export's Markdown as text, nothing written; answered with a `sessionMarkdown` message echoing seq.
  // `format` asks for another export's content instead (a device saves it itself); an older engine answers Markdown
  | { type: 'sessionMarkdown'; id: string; seq: number; format?: ExportFormat }
  // Peer request to a host engine: hand this session's ownership to the asking machine as a standby copy (`copyOf`)
  | { type: 'handOverSession'; id: string; seq: number; machine: string; name: string; force?: boolean; onlyCopy?: boolean }
  // Rebind the session to this account (also becomes the agent's default account)
  | { type: 'selectAccount'; sessionId?: string; id: string }
  // A session id routes chat account actions to its owning SSH engine; settings omit it and stay local.
  | { type: 'addAccount'; sessionId?: string; agent: AgentId; via: AddAccountVia }
  // A pasted API key as an account (AgentInfo.accountKeys), from the settings page to its own engine
  | { type: 'addAccountKey'; agent: AgentId; key: string }
  | { type: 'removeAccount'; sessionId?: string; id: string }
  // AgentInfo.credentialsLocked: unlock the credential store in a terminal, then reconnect the agent's sessions stuck on sign-in
  | { type: 'unlockCredentials'; sessionId?: string; agent: AgentId }
  // An account list came into view: refresh the quotas of that agent's accounts (recent ones are served from memory).
  // `manual`: explicit user click, required for providers whose quota is read only on demand (AgentInfo.manualQuota)
  | { type: 'refreshQuota'; sessionId?: string; agent: AgentId; manual?: boolean }
  | { type: 'compact'; sessionId?: string }
  | { type: 'login'; sessionId?: string; methodId?: string }
  // Run the agent's install line (AgentInfo.install) in the background on the session's or local engine's machine.
  // `installNode`: download Acpira's private portable Node.js LTS first when npm is missing, then run the install line
  | { type: 'installAgent'; sessionId?: string; agent: AgentId; installNode?: boolean }
  // Stop that install and its whole process tree
  | { type: 'cancelInstall'; sessionId?: string; agent: AgentId }
  // The same install line in an IDE terminal, for an installer that needs a person at the keyboard
  | { type: 'installInTerminal'; sessionId?: string; agent: AgentId }
  | { type: 'retry'; sessionId?: string }
  // Send the last user turn again after its agent turn ended in error / a short stop; both turns are dropped from the transcript first
  | { type: 'retryTurn'; sessionId?: string }
  // Drop the agent process and resume the same native session instead (prompts keep failing on the live connection)
  | { type: 'reconnect'; sessionId?: string }
  // SessionView.canTakeOver: end the other sidecar's agent that holds the native session lock, then start over like retry; on a
  // read-only copy of a session another engine has open, ask that engine to hand it over and open it here. `local`: take a
  // host-run SSH session over onto this computer with the same id
  | { type: 'takeOverSession'; sessionId?: string; local?: boolean }
  // Follow / stop following one subagent's transcript (the `subagent` message stream); per viewer, one at a time
  | { type: 'observeSubagent'; sessionId: string; subagentId: string }
  | { type: 'unobserveSubagent'; sessionId: string; subagentId: string }
  // Ask the agent to cancel one child (sent as session/cancel under its own session id)
  | { type: 'cancelSubagent'; sessionId: string; subagentId: string }
  // Ask the adapter to stop one AIR async task (sent as _session/async_task/stop under the session id that owns it)
  | { type: 'stopAsyncTask'; sessionId: string; taskId: string }
  // End one running command (a live execute row, SessionView.canStopCommands) and leave the turn running: the agent
  // reads it as the command failing. `subagentId` names the subagent transcript the row was shown in (the engine ends
  // that child's process), absent for the session's own turns
  | { type: 'stopCommand'; sessionId: string; toolCallId: string; subagentId?: string }
  // A goal control (SessionView.goalActions): the engine sends turn-starting ones (set / resume, Claude's clear) as a
  // `/goal …` prompt, which queues behind a running turn like any prompt, and the rest as `_session/goal`
  | { type: 'goal'; sessionId: string; action: GoalAction; objective?: string }
  // Queued prompts (waiting for the running turn): drop one, or replace one in place — kept attachments by index, new drafts alongside
  | { type: 'dequeue'; sessionId: string; id: string }
  | { type: 'sendQueued'; sessionId: string; id: string }
  // Inject a queued prompt into the running turn instead of waiting for it to end (SessionView.canSteer)
  | { type: 'steerQueued'; sessionId: string; id: string; clientId?: string }
  | { type: 'editQueued'; sessionId: string; id: string; text: string; retainedAttachments: number[]; attachments: Draft[] }
  // Open an editor tab; each tab is its own viewer with its own active session. The tab starts on this webview's session, or on a fresh one without an id
  | { type: 'openInEditor'; sessionId?: string }
  // A link inside agent output was clicked; host opens it externally after an isSafeExternalUrl check
  | { type: 'openExternal'; url: string }
  // Settings page: write a setting (host maps it onto acpira.<key> at user scope), open a file / directory from the inventory lists,
  // rescan an agent's extension inventory, read the configOptions of its latest session
  | { type: 'setSetting'; key: SettingKey; value: unknown }
  | { type: 'openAgentConfig' }
  // Override a built-in agent's executable path in agents.json (`path` omitted or empty resets to automatic discovery)
  | { type: 'setAgentBinary'; agent: AgentId; path?: string }
  // An appearance axis the page exposes (motion, autoExpand, reportLink, projectMarks); host maps it onto acpira.appearance.<axis> and re-pushes the Appearance
  | { type: 'setAppearance'; axis: AxisKey; value: string }
  // `reveal` shows a file in the OS file manager instead of opening it
  | { type: 'openPath'; path: string; reveal?: boolean }
  // Tool references resolve relative to the originating session and retain their line; `reveal` shows the file in the OS file manager
  // `download`: a file on an SSH host is copied into this machine's Downloads folder instead of opened
  | { type: 'openFile'; sessionId: string; path: string; line?: number; reveal?: boolean; download?: boolean; defaultApp?: boolean }
  // A session blob (agent-produced image, parked attachment) by store name; the host resolves it under the session's blob dir
  | { type: 'openBlob'; sessionId: string; name: string }
  | { type: 'inventory'; agent: AgentId }
  // Shared tab: read the view (links are repaired first once "link all" ran), or apply an action and get the view back
  | { type: 'shared' }
  | { type: 'sharedAction'; action: SharedAction }
  // Storage tab: scan the data root (plus the details a review needs), or run a cleanup and get the view back
  | { type: 'storage'; detail?: StorageDetail[]; fresh?: boolean }
  | { type: 'storageAction'; action: StorageAction; detail?: StorageDetail[] }
  // The usage page: read the view (the first read after an update scans every saved session once)
  | { type: 'usage' }
  // The plugin page: read the view (and follow its changes from then on), or apply an action and get the view back
  | { type: 'plugins' }
  | { type: 'pluginAction'; action: PluginAction }
  // A plugin card in a session's transcript: apply the version it offers, or undo what applying it changed
  | { type: 'pluginCard'; sessionId: string; card: string; op: PluginCardOp }
  // The backdrop of a frozen theme version, for a card's thumbnail; answered by pluginBackdrop
  | { type: 'pluginBackdrop'; plugin: string; snapshot: string }
  // Call a method a plugin's process offers (runtime.methods); answered by pluginCalled
  | { type: 'pluginCall'; id: string; plugin: string; snapshot?: string; method: string; params?: unknown }
  | { type: 'pluginReload'; id: string; plugin: string; snapshot: string }
  // A plugin command's button with `draft`: its text for the draft, answered by pluginCalled with { text }; the draft's
  // attachments (pasted images among them) go to the command hook as they are
  | { type: 'pluginCommand'; id: string; sessionId: string; name: string; arguments: string; attachments?: Draft[] }
  // A row of a plugin command button's menu was picked: the engine keeps the pick and tells the plugin
  | { type: 'pluginMenu'; sessionId: string; name: string; item: string }
  // The built-in agent's model sources: read them, or apply an edit and get the view back
  | { type: 'providers' }
  | { type: 'providerAction'; action: ProviderAction }
  // List a source's models, check it, test a model or find local servers; answered by providerProbed
  | { type: 'providerProbe'; id: string; probe: ProviderProbe }
  // fresh: the refresh button — host spawns a throwaway process to re-read the current configOptions; without it, the latest session's list
  // cwd: the folder a new session would start in; in a folder on an SSH host the agent may run in the host's engine, with that CLI's models
  | { type: 'controls'; agent: AgentId; fresh?: boolean; cwd?: string }
  // History list → "Import from <agent>": the host spawns a throwaway process, initialize + session/list for this workspace; no session is created
  // cwd: the project folder to list for (a project shell); the view's folder when absent
  | { type: 'listNativeSessions'; agent: AgentId; cwd?: string }
  | { type: 'importNativeSession'; agent: AgentId; sessionId: string; cwd: string; title?: string; updatedAt?: string };
