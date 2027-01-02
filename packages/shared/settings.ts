import type { AgentId } from './transcript';
import { sanitizePersonas, type SubagentGroup, type SubagentPersona } from './subagents';
import { isLanguage, type Language, type Locale } from './i18n/core';
import { sanitizeKeybindings, type KeybindingMap } from './keybindings';

// Hidden option families (acpira.hiddenOptions): agent → configOption id → source-qualified family keys (legacy family names remain readable; see models.ts) kept out of the composer menus.
// Long lists (Devin's 210 models) are trimmed to what is actually used via this; the option currently selected is never hidden
export type HiddenMap = Record<AgentId, Record<string, string[]>>;

// Explicit per-agent overrides for running an agent on this machine in an SSH host folder (`true` = here, `false` =
// host; absent = automatic: on for installed external ACPs, off for the built-in agent and uninstalled CLIs)
export type SshLocalMap = Record<AgentId, boolean>;

// Which saved account takes over when the bound one runs out of quota (acpira.accountSwitch, one choice for every agent; default off):
// the one whose nearest allowance window resets first, the one with the most allowance left, the next one in list order, or no automatic switch
export type AccountSwitchStrategy = 'off' | 'earliestReset' | 'mostRemaining' | 'listOrder';
export const ACCOUNT_SWITCH_STRATEGIES: AccountSwitchStrategy[] = ['off', 'earliestReset', 'mostRemaining', 'listOrder'];

// Color scheme of the Acpira panels: `auto` follows the VS Code theme, a fixed scheme ignores the host palette
export type ThemeSetting = 'auto' | 'light' | 'dark';
export const THEMES: ThemeSetting[] = ['auto', 'light', 'dark'];

// How diffs mark changed lines: tinted backgrounds, or the +/− signs alone
export type DiffMarkers = 'color' | 'signs';
export const DIFF_MARKERS: DiffMarkers[] = ['color', 'signs'];

// How enlarged raster pictures (Lightbox, the panel's image viewer) scale: smoothed, or nearest-neighbour for pixel art
export type ImageRendering = 'linear' | 'nearest';
export const IMAGE_RENDERINGS: ImageRendering[] = ['linear', 'nearest'];

// How the side-chat handoff action delivers a reply or excerpt back to its parent session:
// `composer` attaches it as a text chip in the parent composer; `send` submits immediately (queuing or steering if busy).
export type SideHandoffMode = 'send' | 'composer';
export const SIDE_HANDOFF_MODES: SideHandoffMode[] = ['composer', 'send'];

// How the desktop app opens file links and plan documents (acpira.openFilesWith): the system's default application, or an
// editor's command line at the line. IDE shells open files in themselves and never read it
export type FileOpener = 'system' | 'code' | 'cursor' | 'windsurf' | 'zed' | 'subl' | 'idea';
export const FILE_OPENERS: FileOpener[] = ['system', 'code', 'cursor', 'windsurf', 'zed', 'subl', 'idea'];
// Product names, the same in every language
export const FILE_OPENER_NAMES: Record<Exclude<FileOpener, 'system'>, string> = {
  code: 'VS Code', cursor: 'Cursor', windsurf: 'Windsurf', zed: 'Zed', subl: 'Sublime Text', idea: 'IntelliJ IDEA',
};

// What the desktop app's window centres on (acpira.desktopLayout): the conversation (sessions | chat | tool panel), or the
// files and pages of the session's project (explorer | files | chat | sessions), as an editor lays out. IDE shells never
// read it
export type DesktopLayout = 'chat' | 'files';
export const DESKTOP_LAYOUTS: DesktopLayout[] = ['chat', 'files'];

// How the desktop tool panel scopes its open files, browser tabs and terminals (acpira.panelScope): one set per project
// folder, one per conversation, or one shared across every project
export type PanelScope = 'project' | 'session' | 'global';
export const PANEL_SCOPES: PanelScope[] = ['project', 'session', 'global'];

// Font size bounds (px); the type scale in tokens.css derives every size and line height from these two
export const UI_FONT_SIZE = { min: 10, max: 20, default: 13 } as const;
export const CODE_FONT_SIZE = { min: 9, max: 20, default: 12 } as const;

// Share of all logical cores every agent process and its descendants may use together (%); 100 lifts the cap. Windows only:
// the engine applies it to the job object all agents run in
export const AGENT_CPU_CAP = { min: 10, max: 100, default: 80 } as const;

// Scheduling of new agent process trees: `belowNormal` yields to the foreground, `normal` inherits the host's priority
export type AgentPriority = 'belowNormal' | 'normal';
export const AGENT_PRIORITIES: AgentPriority[] = ['belowNormal', 'normal'];

// How `secrets.json` is stored at rest: plain `0600` JSON (`file`) or AES-256-GCM encrypted with an OS keyring master
// key (`keyring`, failing if the keyring is unavailable or locked)
export type SecretsStoreMode = 'file' | 'keyring';
export const SECRETS_STORE_MODES: SecretsStoreMode[] = ['file', 'keyring'];
export const DEFAULT_SECRETS_STORE: SecretsStoreMode = 'file';

// Network route of agents (their model requests), installers and the engine's downloads: `auto` uses a local proxy on
// 127.0.0.1:7890 while one listens there and the inherited environment otherwise, `off` adds nothing, anything else is a proxy URL
export const DEFAULT_PROXY = 'auto';
export const AUTO_PROXY_URL = 'http://127.0.0.1:7890';

// A proxy URL with a supported scheme and a host, trailing slash dropped; a bare `host:port` reads as `http://host:port`
export function proxyUrl(raw: string): string | undefined {
  const v = raw.trim().replace(/\/+$/, '');
  const withScheme = v.includes('://') ? v : `http://${v}`;
  const i = withScheme.indexOf('://');
  const scheme = withScheme.slice(0, i).toLowerCase();
  const rest = withScheme.slice(i + 3);
  const authority = rest.includes('@') ? rest.slice(rest.lastIndexOf('@') + 1) : rest;
  const okScheme = ['http', 'https', 'socks5', 'socks5h'].includes(scheme);
  const okHost = authority !== '' && !authority.startsWith(':') && !rest.includes('/') && !/\s/.test(rest);
  return okScheme && okHost ? withScheme : undefined;
}

// Which sessions the list shows: those opened in the current workspace folder (a session's cwd), or every session on this machine
export type SessionScope = 'workspace' | 'all';
export const SESSION_SCOPES: SessionScope[] = ['workspace', 'all'];

// Navigation stays inside the webview; narrow panels open a drawer on the selected side.
export type SessionListPosition = 'hidden' | 'left' | 'right';
export const SESSION_LIST_POSITIONS: SessionListPosition[] = ['hidden', 'left', 'right'];

// What turns speech into text (acpira.voiceEngine): the offline model of a downloaded language pack, or the system's own
// recognizer where the shell has one (macOS desktop app, iOS)
export type VoiceEngine = 'local' | 'system';
export const VOICE_ENGINES: VoiceEngine[] = ['local', 'system'];
// `voiceLanguage`: the interface's language, or a language code (`zh`, or a full tag with the system's recognizer)
export const VOICE_LANGUAGE_AUTO = 'auto';
// The voice dictionary: names and terms the recognizer is told about
export const MAX_VOICE_WORDS = 100;
export const MAX_VOICE_WORD_CHARS = 60;

// Whether a session belongs to the workspace shown: its cwd is that folder (sessions opened without a folder carry the home directory)
export function inWorkspace(session: { cwd: string }, workspace: string): boolean {
  return session.cwd === workspace;
}

// The settings the page shows and edits; the host builds it from acpira.* and pushes it on every change
export interface SettingsView {
  language: Language;
  // Language resolved against the host's display language
  locale: Locale;
  defaultAgent: AgentId;
  // Agent order of every list (ids not listed follow in registry order) and the agents kept out of the new-session entry points
  agentOrder: AgentId[];
  disabledAgents: AgentId[];
  sessionScope: SessionScope;
  sessionListPosition: SessionListPosition;
  // Auto-name external-agent sessions with the built-in fast model after their first turn when the CLI sends no title
  autoTitle: boolean;
  autoCompact: boolean;
  compactAtTokens: number;
  hiddenOptions: HiddenMap;
  accountSwitch: AccountSwitchStrategy;
  theme: ThemeSetting;
  uiFontSize: number;
  codeFontSize: number;
  diffMarkers: DiffMarkers;
  // Scaling of enlarged pictures, shared by Appearance and the image context menus (IMAGE_RENDERINGS)
  imageRendering: ImageRendering;
  // -webkit-font-smoothing: antialiased (thinner strokes on macOS) instead of the platform default
  fontSmoothing: boolean;
  // The IDE editor's current selection rides along with the next prompt (a chip in the composer toolbar)
  shareEditorSelection: boolean;
  // A queued prompt's send button steers it into the running turn on agents that support `_session/steering`
  steerQueued: boolean;
  // Default action when handing off a side-chat reply or excerpt back to the parent session (SIDE_HANDOFF_MODES)
  sideHandoffMode: SideHandoffMode;
  // A chime / a system notification when a session needs the user or finishes while they are not looking (the chime on by default, the notification off)
  notifySound: boolean;
  notifySystem: boolean;
  // Agents whose Plan mode approves tool requests without a card (plan approvals and adapter safety asks still ask)
  planAutoApprove: AgentId[];
  // Local loopback forwarding of agy's Cloud Code requests so Gemini native forks can reuse prompt prefixes (off by default)
  antigravityForkCache: boolean;
  // Explicit per-agent overrides for running an agent on this machine in an SSH host folder (`true` = here, `false` =
  // host; absent = automatic: on for installed external ACPs whose definition supports local run, off for the built-in
  // agent and uninstalled CLIs). Empty by default
  sshLocalAgents: SshLocalMap;
  // Cross-harness subagents: kept in ~/.acpira/subagents.json (shared by every window and IDE), not a host setting
  subagents: SubagentPersona[];
  // Persona ids with an unavailable pinned model. Derived by the engine, separate from the saved switches.
  unavailableSubagents: string[];
  // Groups of those personas, summoned together (the same file's `groups`)
  subagentGroups: SubagentGroup[];
  // CPU hard cap over every agent process tree, percent of all cores (AGENT_CPU_CAP)
  agentCpuCap: number;
  // Priority of newly started agent process trees (AGENT_PRIORITIES)
  agentPriority: AgentPriority;
  // `auto`, `off` or a proxy URL (DEFAULT_PROXY)
  proxy: string;
  // How `secrets.json` is stored at rest (`file` or `keyring`)
  secretsStore: SecretsStoreMode;
  // Desktop app: the system's default application or an editor for file links and plans (FILE_OPENERS)
  openFilesWith: FileOpener;
  // Desktop app: the window's layout (DESKTOP_LAYOUTS)
  desktopLayout: DesktopLayout;
  // Desktop app: how the tool panel scopes its open files, browser tabs and terminals (PANEL_SCOPES)
  panelScope: PanelScope;
  // Desktop app: whether the built-in File Tree, Terminal and Browser modules are enabled in the tool panel
  panelFiles: boolean;
  panelTerminal: boolean;
  panelBrowser: boolean;
  // Voice input: whether it is there at all, the recognizer (VOICE_ENGINES), the microphone's id ('' is the system's default one), the spoken language
  // (VOICE_LANGUAGE_AUTO or a code), the user's own words, and whether names from the workspace join them
  voiceInput: boolean;
  voiceEngine: VoiceEngine;
  voiceDevice: string;
  voiceLanguage: string;
  voiceWords: string[];
  voiceAutoWords: boolean;
  // Whether a language pack is on disk. Nobody's setting: the engine looks (an older one does not say)
  voicePack?: boolean;
  // User-customized keyboard shortcuts (missing: default, "": unbound)
  keybindings: KeybindingMap;
}

// Keys the webview may write back; the host maps them onto acpira.<key> at user scope
export type SettingKey = 'language' | 'defaultAgent' | 'agentOrder' | 'disabledAgents' | 'sessionScope' | 'sessionListPosition' | 'autoTitle' | 'autoCompact' | 'compactAtTokens' | 'hiddenOptions' | 'accountSwitch' | 'theme' | 'uiFontSize' | 'codeFontSize' | 'diffMarkers' | 'imageRendering' | 'fontSmoothing' | 'shareEditorSelection' | 'steerQueued' | 'sideHandoffMode' | 'notifySound' | 'notifySystem' | 'planAutoApprove' | 'antigravityForkCache' | 'sshLocalAgents' | 'subagents' | 'agentCpuCap' | 'agentPriority' | 'proxy' | 'secretsStore' | 'openFilesWith' | 'desktopLayout' | 'panelScope' | 'panelFiles' | 'panelTerminal' | 'panelBrowser' | 'voiceInput' | 'voiceEngine' | 'voiceDevice' | 'voiceLanguage' | 'voiceWords' | 'voiceAutoWords' | 'keybindings';
export const SETTING_KEYS: SettingKey[] = ['language', 'defaultAgent', 'agentOrder', 'disabledAgents', 'sessionScope', 'sessionListPosition', 'autoTitle', 'autoCompact', 'compactAtTokens', 'hiddenOptions', 'accountSwitch', 'theme', 'uiFontSize', 'codeFontSize', 'diffMarkers', 'imageRendering', 'fontSmoothing', 'shareEditorSelection', 'steerQueued', 'sideHandoffMode', 'notifySound', 'notifySystem', 'planAutoApprove', 'antigravityForkCache', 'sshLocalAgents', 'subagents', 'agentCpuCap', 'agentPriority', 'proxy', 'secretsStore', 'openFilesWith', 'desktopLayout', 'panelScope', 'panelFiles', 'panelTerminal', 'panelBrowser', 'voiceInput', 'voiceEngine', 'voiceDevice', 'voiceLanguage', 'voiceWords', 'voiceAutoWords', 'keybindings'];

// The settings each shell keeps in its own store, since they follow the window's shape: the session list's side and scope
// (the desktop app always lists every project on the left) and sharing the editor selection (IDE shells only). Every
// other setting is one value for all shells, in <ACPIRA_HOME>/settings.json (2026-10-23), like the transcripts; `subagents`
// has a file of its own. Mirrors acpira_shared::settings::SHELL_SETTING_KEYS
export const SHELL_SETTING_KEYS: readonly SettingKey[] = ['sessionScope', 'sessionListPosition', 'shareEditorSelection'];

// Whether `key` (an acpira.* key without the prefix) lives in the shared settings file: a setting outside the shell's own,
// or an appearance axis
export function isSharedSetting(key: string): boolean {
  return ((SETTING_KEYS as string[]).includes(key) && !(SHELL_SETTING_KEYS as string[]).includes(key) && key !== 'subagents') || key.startsWith('appearance.');
}

export const MIN_COMPACT_AT_TOKENS = 10_000;
// `compactAtTokens` value meaning "the model's own window": each session compacts near the context size its agent reports
export const COMPACT_AT_MODEL = 0;

// Agents whose settings page offers the Plan mode auto-approval switch: Claude Code 2.1.284 asks for every tool call in
// Plan mode under the SDK (docs/dev/agent-quirks-claude.md)
export const PLAN_AUTO_APPROVE_AGENTS: readonly AgentId[] = ['claude'];

export const DEFAULT_SETTINGS: SettingsView = {
  language: 'auto',
  locale: 'en',
  // The built-in agent ships inside the sidecar, so a fresh install can open a session without any CLI
  defaultAgent: 'acpira',
  agentOrder: [],
  disabledAgents: [],
  sessionScope: 'workspace',
  sessionListPosition: 'hidden',
  autoTitle: false,
  autoCompact: true,
  compactAtTokens: 300_000,
  hiddenOptions: {},
  accountSwitch: 'off',
  theme: 'auto',
  uiFontSize: UI_FONT_SIZE.default,
  codeFontSize: CODE_FONT_SIZE.default,
  diffMarkers: 'color',
  imageRendering: 'linear',
  fontSmoothing: false,
  shareEditorSelection: true,
  steerQueued: false,
  sideHandoffMode: 'composer',
  notifySound: true,
  notifySystem: false,
  planAutoApprove: [],
  antigravityForkCache: false,
  // Installed external ACPs default to running here on SSH hosts; the built-in agent defaults to the host
  sshLocalAgents: {},
  subagents: [],
  unavailableSubagents: [],
  subagentGroups: [],
  agentCpuCap: AGENT_CPU_CAP.default,
  agentPriority: 'belowNormal',
  proxy: DEFAULT_PROXY,
  secretsStore: DEFAULT_SECRETS_STORE,
  openFilesWith: 'system',
  desktopLayout: 'chat',
  panelScope: 'project',
  panelFiles: true,
  panelTerminal: true,
  panelBrowser: true,
  voiceInput: true,
  voiceEngine: 'local',
  voiceDevice: '',
  voiceLanguage: VOICE_LANGUAGE_AUTO,
  voiceWords: [],
  voiceAutoWords: true,
  keybindings: {},
};

// A hand-edited settings.json or a forged webview message can send anything; fall back per key so the page never sees an illegal value
export function sanitizeSetting<K extends SettingKey>(key: K, value: unknown): SettingsView[K] {
  const fallback = DEFAULT_SETTINGS[key];
  switch (key) {
    case 'language':
      return (isLanguage(value) ? value : fallback) as SettingsView[K];
    case 'defaultAgent':
      return (typeof value === 'string' && value.trim() ? value.trim() : fallback) as SettingsView[K];
    case 'autoTitle':
    case 'autoCompact':
    case 'fontSmoothing':
    case 'shareEditorSelection':
    case 'steerQueued':
    case 'notifySound':
    case 'notifySystem':
    case 'antigravityForkCache':
    case 'panelFiles':
    case 'panelTerminal':
    case 'panelBrowser':
    case 'voiceInput':
    case 'voiceAutoWords':
      return (typeof value === 'boolean' ? value : fallback) as SettingsView[K];
    case 'compactAtTokens': {
      const n = typeof value === 'number' && Number.isFinite(value) ? Math.round(value) : fallback as number;
      return (n <= COMPACT_AT_MODEL ? COMPACT_AT_MODEL : Math.max(MIN_COMPACT_AT_TOKENS, n)) as SettingsView[K];
    }
    case 'uiFontSize':
      return clampSize(value, UI_FONT_SIZE) as SettingsView[K];
    case 'codeFontSize':
      return clampSize(value, CODE_FONT_SIZE) as SettingsView[K];
    case 'agentCpuCap':
      return clampSize(value, AGENT_CPU_CAP) as SettingsView[K];
    case 'agentPriority':
      return (oneOf(value, AGENT_PRIORITIES) ?? fallback) as SettingsView[K];
    case 'secretsStore':
      return (oneOf(value, SECRETS_STORE_MODES) ?? fallback) as SettingsView[K];
    case 'theme':
      return (oneOf(value, THEMES) ?? fallback) as SettingsView[K];
    case 'diffMarkers':
      return (oneOf(value, DIFF_MARKERS) ?? fallback) as SettingsView[K];
    case 'imageRendering':
      return (oneOf(value, IMAGE_RENDERINGS) ?? fallback) as SettingsView[K];
    case 'sessionScope':
      return (oneOf(value, SESSION_SCOPES) ?? fallback) as SettingsView[K];
    case 'sessionListPosition':
      return (oneOf(value, SESSION_LIST_POSITIONS) ?? fallback) as SettingsView[K];
    case 'sideHandoffMode':
      return (oneOf(value, SIDE_HANDOFF_MODES) ?? fallback) as SettingsView[K];
    case 'hiddenOptions': {
      if (!isHiddenMap(value)) return fallback as SettingsView[K];
      // Built-in model visibility belongs to providers.json; a legacy hidden list must not hide enabled models again.
      if (!value.acpira || !Object.hasOwn(value.acpira, 'model')) return value as SettingsView[K];
      const { model: _model, ...controls } = value.acpira;
      const { acpira: _agent, ...others } = value;
      return (Object.keys(controls).length ? { ...others, acpira: controls } : others) as SettingsView[K];
    }
    case 'accountSwitch':
      return (oneOf(value, ACCOUNT_SWITCH_STRATEGIES) ?? fallback) as SettingsView[K];
    case 'openFilesWith':
      return (oneOf(value, FILE_OPENERS) ?? fallback) as SettingsView[K];
    case 'desktopLayout':
      return (oneOf(value, DESKTOP_LAYOUTS) ?? fallback) as SettingsView[K];
    case 'panelScope':
      return (oneOf(value, PANEL_SCOPES) ?? fallback) as SettingsView[K];
    case 'agentOrder':
    case 'disabledAgents':
    case 'planAutoApprove':
      return idList(value) as SettingsView[K];
    case 'sshLocalAgents':
      return sanitizeSshLocalAgents(value) as SettingsView[K];
    case 'subagents':
      return sanitizePersonas(value) as SettingsView[K];
    case 'proxy': {
      const raw = typeof value === 'string' ? value.trim() : '';
      const lower = raw.toLowerCase();
      if (lower === '' || lower === 'auto') return DEFAULT_PROXY as SettingsView[K];
      if (lower === 'off' || lower === 'none' || lower === 'direct') return 'off' as SettingsView[K];
      return (proxyUrl(raw) ?? DEFAULT_PROXY) as SettingsView[K];
    }
    case 'voiceEngine':
      return (oneOf(value, VOICE_ENGINES) ?? fallback) as SettingsView[K];
    case 'voiceDevice':
      return (typeof value === 'string' ? value : fallback) as SettingsView[K];
    case 'voiceLanguage':
      return (typeof value === 'string' && /^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/.test(value) ? value : fallback) as SettingsView[K];
    case 'voiceWords':
      return voiceWords(value) as SettingsView[K];
    case 'keybindings':
      return sanitizeKeybindings(value) as SettingsView[K];
  }
}

// One entry per word whatever its case, spaces collapsed, each and all of them within their caps
export function voiceWords(v: unknown): string[] {
  const seen = new Set<string>();
  return idList(v).map(w => w.replace(/\s+/g, ' ')).filter(w => {
    const key = w.toLowerCase();
    return [...w].length <= MAX_VOICE_WORD_CHARS && !seen.has(key) && !!seen.add(key);
  }).slice(0, MAX_VOICE_WORDS);
}

// Trimmed, non-empty, first occurrence wins; anything that is not an array reads as empty
function idList(v: unknown): string[] {
  if (!Array.isArray(v)) return [];
  return [...new Set(v.filter((x): x is string => typeof x === 'string').map(x => x.trim()).filter(Boolean))];
}

// Explicit `agent -> boolean` map; a legacy opt-in array preserves only an explicit built-in `acpira` opt-in, since
// installed external ACPs now default to running here automatically
function sanitizeSshLocalAgents(v: unknown): SshLocalMap {
  const out: SshLocalMap = {};
  if (Array.isArray(v)) {
    if (v.some(x => typeof x === 'string' && x.trim() === 'acpira')) out.acpira = true;
    return out;
  }
  if (!v || typeof v !== 'object') return out;
  for (const [k, raw] of Object.entries(v as Record<string, unknown>)) {
    const id = k.trim();
    if (id && typeof raw === 'boolean') out[id] = raw;
  }
  return out;
}

function oneOf<T extends string>(v: unknown, list: readonly T[]): T | undefined {
  return typeof v === 'string' && (list as readonly string[]).includes(v) ? v as T : undefined;
}

// Whole numbers within the bounds; anything else is the default
function clampSize(v: unknown, bounds: { min: number; max: number; default: number }): number {
  if (typeof v !== 'number' || !Number.isFinite(v)) return bounds.default;
  return Math.min(bounds.max, Math.max(bounds.min, Math.round(v)));
}

function isHiddenMap(v: unknown): v is HiddenMap {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return false;
  for (const families of Object.values(v as Record<string, unknown>)) {
    if (!families || typeof families !== 'object' || Array.isArray(families)) return false;
    for (const names of Object.values(families as Record<string, unknown>)) {
      if (!Array.isArray(names) || names.some(n => typeof n !== 'string')) return false;
    }
  }
  return true;
}
