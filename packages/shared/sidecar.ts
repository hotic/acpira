import type { HostMsg, ScmReply, ToastOpen, WebviewHost, WebviewMsg } from './protocol';

// Envelope protocol between a shell (the VS Code extension, the IntelliJ plugin, the browser harness) and the Rust sidecar (`acpira`):
// ndjson, one envelope per line, stdout carries only these (logs go to stderr). An engine accepts every protocolVersion from
// SIDECAR_PROTOCOL_MIN to its own: changes are additive (unknown fields and envelope types are skipped on both sides), and only
// a breaking change raises the number. A shell that restarts the sidecar re-sends hello and every attachView

export const SIDECAR_PROTOCOL_VERSION = 1;
// Mirrors acpira_shared::sidecar::SIDECAR_PROTOCOL_MIN
export const SIDECAR_PROTOCOL_MIN = 1;

// IDE actions the sidecar may ask the shell for. Arguments are already resolved (absolute paths, allowlisted URLs, install lines):
// the shell executes, it does not decide. Methods without a result are notifications (no requestId, no response expected)
export type PlatformRequest =
  | { method: 'openResolvedFile'; path: string; line?: number }
  | { method: 'openPlanDocument'; target: { path: string } | { markdown: string } }
  | { method: 'revealInOS'; path: string }
  | { method: 'openDefaultApp'; path: string }
  | { method: 'searchFiles'; query: string }
  | { method: 'writeSetting'; key: string; value: unknown }
  | { method: 'openExternal'; url: string }
  // An http(s) page in a browser tab inside the editor, next to the chat (the agent's `open_browser` tool). The shell
  // forwards the port when the workspace is remote, checks from the user's machine that the page answers, and only then
  // opens it; it answers with the URL the user's side loaded, or fails with the reason
  // `folder`: the session folder on an SSH host (ssh://alias/path); a loopback page is that host's dev server, which the
  // engine has found listening there and reaches through its preview proxy for the host
  // `sessionId` / `cwd`: the session whose agent asked and its folder, so a shell that keeps browser tabs per project or
  // per session puts the page with that session's, not with whatever is on screen
  | { method: 'openBrowser'; url: string; folder?: string; sessionId?: string; cwd?: string }
  | { method: 'openInEditor'; sessionId?: string }
  | { method: 'runInTerminal'; title: string; command: string; args: string[]; env?: Record<string, string | null> }
  // `open` adds an Open button for a file (label already localized); the shell opens it only when clicked
  | { method: 'toast'; level: 'info' | 'error'; text: string; open?: ToastOpen }
  // A session needs the user or has settled: a chime (`sound`) and / or a system notification (`system`), each sent only when its
  // setting is on. The shell stays quiet when its window is focused and a visible view shows the session
  // `open` is the label of the button that brings the session up (already localized)
  | { method: 'notify'; sessionId: string; title: string; body: string; open: string; sound: boolean; system: boolean };

export type PlatformMethod = PlatformRequest['method'];

// openBrowser's answer: the URL the browser tab shows on the user's side (a forwarded port has its own local address), and
// whether a tab open_browser opened before was reused: `revealed` = it already showed that URL and was only brought to the
// front (not reloaded), `navigated` = it showed another page of the same site and moved to this one
export interface BrowserOpened { url: string; reused?: 'revealed' | 'navigated' }

// Requests the shell must answer (platformResponse); the rest are fire-and-forget
export const PLATFORM_RPC_METHODS = ['openResolvedFile', 'openPlanDocument', 'revealInOS', 'openDefaultApp', 'searchFiles', 'writeSetting', 'openBrowser'] as const satisfies readonly PlatformMethod[];

// Shell → sidecar facts about the IDE, sent with hello and refreshed by platformEvents
export interface ShellEnv {
  // Workspace folder sessions open in (the agent's working directory); the sidecar's homedir when there is none
  cwd?: string;
  hostLanguage: string;
  // Where the view loads attachment blobs from: `${blobBase}/${sessionId}/${blob}`; the shell serves them from helloOk.sessionsDir
  blobBase?: string;
  // The shell organizes sessions by project folder and has no single workspace (the desktop app): whatever needs a folder
  // follows the view's session instead of cwd, and no session starts on its own without a project (helloOk.features has
  // 'projects' on engines that know this)
  projects?: boolean;
}

// Reverse session subscription over an SSH peer wire. Only the machine that owns the session publishes views.
export type PeerUpdate =
  | { kind: 'offer'; sessions: import('./transcript').SessionSummary[]; control: boolean }
  | { kind: 'view'; id: string; token: number; body: Extract<HostMsg, { type: 'session' | 'sessionPatch' | 'subagent' }> }
  | { kind: 'result'; seq: number; error?: string | null; queued?: import('./transcript').QueuedPrompt[] };
export type PeerRequest =
  | { kind: 'watch' | 'ack' | 'unwatch' }
  | { kind: 'nodes'; ids: string[] }
  | { kind: 'action'; seq: number; message: WebviewMsg }
  | { kind: 'release'; seq: number };

export type ShellMsg =
  | {
    type: 'hello'; protocolVersion: number; requestId: string;
    // sshConnection: the shell process's SSH_CONNECTION (a remote workspace), i.e. which SSH login and macOS security
    // session the window runs in; a persistent engine started under another login retires when its keychain is locked
    // role 'peer': another engine rather than a window (docs/dev/remote.md); it never rebinds the platform or serves the
    // windows' IDE actions, and the platform requests its own views cause go back to it alone
    // `machine`: a peer engine's machine id; the built-in agent sessions it drives read the settings it keeps there
    client: { name: string; version: string; capabilities: PlatformMethod[]; sshConnection?: string; role?: 'peer'; machine?: string };
    env: ShellEnv;
    // Flat acpira.* keys (`defaultAgent`, `appearance.motion`, …): the shell owns the settings store, the sidecar reads this snapshot
    settings: Record<string, unknown>;
  }
  // blobBase: this view's own blob base (VS Code maps the sessions directory per webview); env.blobBase when absent
  // initial { empty: true }: the view never opens or starts a session by itself (a peer engine's list view)
  | { type: 'attachView'; viewId: string; host: WebviewHost; initial?: string | { mostRecent: true } | { empty: true } | { sessionList: SessionListScope; session?: string }; blobBase?: string }
  | { type: 'detachView'; viewId: string }
  | { type: 'setSessionList'; viewId: string; scope: SessionListScope }
  | { type: 'webviewMessage'; viewId: string; message: WebviewMsg }
  | { type: 'sessionFeed'; update: PeerUpdate }
  | { type: 'platformResponse'; requestId: string; result?: unknown; error?: string }
  | { type: 'platformEvent'; event: PlatformEvent }
  // A browser panel wants a loopback dev page through a preview proxy (helloOk.features has 'preview'); answered by
  // previewOpened. `picker` is the script file the proxy adds to the page. Sent again when the panel navigates elsewhere
  // `folder`: the session folder on an SSH host (ssh://alias/path) the panel belongs to; the page is that host's dev server
  | { type: 'previewOpen'; requestId: string; panelId: string; url: string; picker: string; folder?: string }
  | { type: 'previewClose'; panelId: string }
  | { type: 'shutdown' }
  // Machine socket controls before hello. Only a Mac advertising projectGit handles a local SSH helper's request.
  | { type: 'projectGit'; requestId: string; cwd: string; ask: { op: 'fetch' | 'pull' | 'push'; repo: string } }
  | { type: 'probe'; requestId: string }
  | { type: 'drain'; requestId: string; version: string; allowDev?: boolean; replaceLocked?: boolean };

export type PlatformEvent =
  | { type: 'windowFocus' }
  // The shell's settings store changed (the settings page wrote through writeSetting, or the IDE's own settings UI): the new snapshot plus what changed
  | { type: 'settingsChanged'; keys: string[]; settings: Record<string, unknown> }
  | { type: 'envChanged'; env: Partial<ShellEnv> };

export type SidecarMsg =
  // features: additions a shell may use without a protocol bump; absent on engines before them ('preview': previewOpen,
  // 'projects': ShellEnv.projects with newSession / listNativeSessions cwd and the project list ops, 'localDir',
  // 'providers' and 'usage': a paired device may browse the computer's folders, edit the built-in agent's model
  // sources, and read usage statistics, 'suggestTitle': suggestSessionTitle is answered,
  // 'forkLatest': forkSession accepts omitted turnIndex, 'forkBranch': forkSession accepts branch: true,
  // 'detachBranch': detachBranch is handled, 'sideChat': peer views support side-chat subscriptions)
  // safeMode: the engine has every user plugin unloaded (docs/dev/plugins.md); features has 'plugins' once it serves them
  | { type: 'helloOk'; requestId: string; protocolVersion: number; sidecar: { version: string; pid: number }; sessionsDir: string; features?: string[]; safeMode?: boolean }
  | { type: 'helloReject'; requestId: string; protocolVersion: number; reason: string }
  | { type: 'hostMessage'; viewId: string; message: HostMsg }
  | { type: 'sessionFollow'; id: string; token: number; request: PeerRequest }
  | { type: 'platformRequest'; requestId?: string; request: PlatformRequest }
  // The proxied address of a previewed page and the token its picker stamps messages with, or why not
  | { type: 'previewOpened'; requestId: string; url?: string; token?: string; error?: string }
  | { type: 'shutdownOk' }
  | { type: 'probeOk'; requestId: string; version: string; pid: number; protocolVersion: number; protocolMin: number; draining: boolean; keychainLockedSsh?: boolean; projectGit?: boolean }
  | { type: 'projectGitResult'; requestId: string; reply?: ScmReply; error?: string; declined?: boolean }
  | { type: 'drainOk'; requestId: string }
  | { type: 'drainRefused'; requestId: string; reason: string };

// Local folders only. Selectors are a union; null folders selects all, [] selects none.
export interface SessionListScope {
  folders: string[] | null;
  ids?: string[];
}

export function isShellMsg(v: unknown): v is ShellMsg {
  return !!v && typeof v === 'object' && typeof (v as { type?: unknown }).type === 'string';
}
