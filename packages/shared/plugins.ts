// The plugin page's view and actions (mirror of rust/crates/acpira-shared/src/plugins.rs; the contract is
// docs/dev/plugins.md): the user's plugins with their state, the built-in tool groups, recent changes and safe mode

import type { Draft } from './transcriptCore';

export type PluginLayer = 'agents' | 'tools' | 'interface' | 'automation';
export const PLUGIN_LAYERS: readonly PluginLayer[] = ['agents', 'tools', 'interface', 'automation'];

export type PluginContribution = 'tools' | 'mcp' | 'hooks' | 'theme' | 'style' | 'prompts' | 'agent' | 'runtime' | 'skills' | 'commands' | 'providers' | 'ui' | 'schedules';

// The plugins page's filters, read off what a plugin contributes (never its manifest `layer`): a plugin carries every
// kind it touches. The resident `runtime` and the pieces that ride with others (skills, prompts, commands) open none;
// a skill on its own belongs to the Shared page
export type PluginKind = 'look' | 'ui' | 'models' | 'tools' | 'automation';
export const PLUGIN_KINDS: readonly { kind: PluginKind; of: readonly PluginContribution[] }[] = [
  { kind: 'look', of: ['theme', 'style'] },
  { kind: 'ui', of: ['ui'] },
  { kind: 'models', of: ['agent', 'providers'] },
  { kind: 'tools', of: ['tools', 'mcp'] },
  { kind: 'automation', of: ['hooks', 'schedules'] },
];
export const pluginKinds = (contributes: readonly PluginContribution[]): PluginKind[] =>
  PLUGIN_KINDS.filter(k => k.of.some(c => contributes.includes(c))).map(k => k.kind);

// Who made a change: user (a page), session (a card in a session, with its agent and model), cli or plugin (self-reload)
export interface PluginProvenance {
  by: 'user' | 'session' | 'cli' | 'plugin' | (string & {});
  session?: string;
  agent?: string;
  model?: string;
}

// A frozen version waiting for the user to confirm it
export interface PluginProposal {
  snapshot: string;
  provenance: PluginProvenance;
  at: number;
}

// What the static check of the source folder found
export interface PluginFindings {
  errors?: string[];
  notes?: string[];
}

// One user plugin: a source folder, an entry of the state, or both
export interface PluginInfo {
  id: string;
  name: string;
  description: string;
  version: string;
  layer: PluginLayer;
  contributes: PluginContribution[];
  // The names its script tools are served under (`<id>_<tool>`)
  tools?: string[];
  enabled: boolean;
  // Enabled and in effect: not under safe mode, its frozen copy intact
  loaded: boolean;
  snapshot?: string;
  canRollback: boolean;
  provenance?: PluginProvenance;
  committedAt?: number;
  proposal?: PluginProposal;
  // The source folder differs from the version in use ("changes not enabled")
  changed: boolean;
  // Why an enabled plugin is not in effect, or why its source cannot be read
  error?: string;
  findings?: PluginFindings;
  // The source folder
  path: string;
  // `contributes.schedules` with when they ran and run next
  schedules?: PluginScheduleInfo[];
  // The plugins it depends on, met when one is in effect at a version the range accepts
  dependencies?: PluginDependencyInfo[];
  // Other loaded plugins whose contributions overlap this one, where tile order decides load precedence
  overlaps?: PluginOverlap[];
}

export type PluginOverlapKind = 'command' | 'provider' | 'mcp' | 'hook' | 'style' | 'prompt' | 'skill';

// An overlap with another loaded plugin where tile order decides which loads or wins first
export interface PluginOverlap {
  plugin: string;
  kind: PluginOverlapKind;
  // Colliding names when known (e.g. '/review', 'prompt', '[data-session]')
  items?: string[];
}

export interface PluginScheduleInfo {
  id: string;
  cron: string;
  description?: string;
  // Milliseconds since the epoch
  next?: number;
  last?: number;
  running: boolean;
  error?: string;
  // Stopped after failing runs in a row, until the plugin changes
  paused: boolean;
}

export interface PluginDependencyInfo {
  id: string;
  range: string;
  optional: boolean;
  met: boolean;
}

export type ToolGroupId = 'summon' | 'sessions' | 'display' | 'browser' | 'computer';
export const TOOL_GROUPS: readonly ToolGroupId[] = ['summon', 'sessions', 'display', 'browser', 'computer'];
// Prefix for built-in tool groups inside PluginsView.order so they never collide with user plugin ids
export const BUILTIN_ORDER_PREFIX = 'builtin:';

// A built-in tool group of Acpira's MCP server
export interface ToolGroupInfo {
  id: ToolGroupId;
  on: boolean;
  tools: string[];
}

// skin: a theme enabled already became the skin; undo: a plugin card put back what applying it replaced
export type PluginChangeAction = 'enable' | 'disable' | 'rollback' | 'remove' | 'propose' | 'dismiss' | 'safeMode' | 'toolGroup' | 'skin' | 'undo';

// One committed change (changes.jsonl)
export interface PluginChange {
  generation: number;
  at: number;
  id: string;
  action: PluginChangeAction;
  snapshot?: string;
  on?: boolean;
  provenance: PluginProvenance;
}

export interface PluginsView {
  // The plugins folder (~/.acpira/plugins)
  root: string;
  generation: number;
  // User plugins are unloaded
  safeMode: boolean;
  // Safe mode comes from the engine's launch (--safe-mode, ACPIRA_SAFE_MODE), not the switch
  safeModeForced: boolean;
  plugins: PluginInfo[];
  toolGroups: ToolGroupInfo[];
  // The newest first
  changes: PluginChange[];
  // The plugin whose theme is the skin in effect (one at a time)
  skin?: string;
  // Plugin load and display order on Settings → Plugins (plugin ids and `builtin:<group>` entries)
  order?: string[];
}

// The plugin page's actions. Its switch is the user's confirmation: enable freezes the source folder, checks it and
// commits it, like a card in a session
export type PluginAction =
  | { op: 'enable'; id: string }
  // Enable the version a proposal froze
  | { op: 'confirm'; id: string; snapshot: string }
  | { op: 'dismiss'; id: string }
  | { op: 'disable'; id: string }
  | { op: 'rollback'; id: string }
  | { op: 'remove'; id: string }
  // Show the source folder in the OS file manager
  | { op: 'reveal'; id: string }
  | { op: 'safeMode'; on: boolean }
  // Make a theme in effect the skin, or show none (no id)
  | { op: 'skin'; id?: string }
  | { op: 'toolGroup'; id: ToolGroupId; on: boolean }
  // Save the plugin load and display order on Settings → Plugins (plugin ids and `builtin:<group>` entries)
  | { op: 'reorder'; ids: string[] };

// The places of the page a plugin's interface may take (contributes.ui, docs/dev/plugins.md, Interface): above the
// composer, in its toolbar, the session's side panel, the session list's side, the status bar, the start page, the
// actions of a message, a tool panel tab and a page of its own
export const PLUGIN_UI_SLOTS = ['composer.above', 'composer.toolbar', 'session.panel', 'sidebar', 'statusbar', 'start', 'message.actions', 'prompt.actions', 'selection.actions', 'panel.tab', 'page'] as const;
export type PluginUiSlot = (typeof PLUGIN_UI_SLOTS)[number];

// One interface piece of a plugin in effect: the HTML runs in a sandboxed frame of its own, never in the page, and
// talks to its plugin through the page (pluginCall, pluginPost)
export interface PluginSlot {
  plugin: string;
  // Unique within the plugin
  id: string;
  // account.rows is synthesized from the runtime method, not a manifest UI slot (older hosts ignore it).
  slot: PluginUiSlot | 'account.rows';
  title: string;
  snapshot?: string;
  // The document, read from the frozen copy; empty for a button slot (message.actions, prompt.actions, selection.actions)
  html: string;
  // A panel tab can also preview matching working-tree files. Lowercase extensions without the dot.
  previewExtensions?: string[];
  // The piece's box in CSS pixels, along the sides its slot does not size
  width?: number;
  height?: number;
  // A button slot: a native button calling this runtime method with { session, turn, text } (the reply's Markdown,
  // the prompt's text, or the selected text)
  method?: string;
  // A frame piece: the runtime method a session row dropped on it calls with { session }
  drop?: string;
}

// The skin in effect (HostMsg pluginTheme): a theme plugin, its look and the backdrop it runs behind the page on hosts
// that frame plugin documents
export interface PluginSkin {
  plugin: string;
  name: string;
  // The frozen version in effect
  snapshot: string;
  // The page's scheme it fixes; absent: the host's
  base?: 'dark' | 'light';
  // How much of the backdrop the surfaces let through
  glass?: 'veil' | 'calm' | 'frost';
  // Its --brand, the colour of the reveal's edge
  brand?: string;
  backdrop?: string;
}

// What a plugin card does: enable the version it offers (and make it the skin), or put back what applying it changed
export type PluginCardOp = 'apply' | 'undo';

// Virtual session ids supplied by plugins (`plugin:<plugin>:<id>`): never collide with persisted session ids
export const PLUGIN_VIEW_PREFIX = 'plugin:';

export function pluginViewId(plugin: string, id: string): string {
  return `${PLUGIN_VIEW_PREFIX}${plugin}:${id}`;
}

export function parsePluginViewId(id: string): { plugin: string; id: string } | undefined {
  if (!id.startsWith(PLUGIN_VIEW_PREFIX)) return undefined;
  const rest = id.slice(PLUGIN_VIEW_PREFIX.length);
  const sep = rest.indexOf(':');
  if (sep <= 0 || sep === rest.length - 1) return undefined;
  return { plugin: rest.slice(0, sep), id: rest.slice(sep + 1) };
}

export function isPluginViewId(id: string): boolean {
  return parsePluginViewId(id) !== undefined;
}

export type PluginRowState = 'working' | 'waiting' | 'done' | 'queued' | 'locked' | 'error';
export type PluginAvatarShape = 'rounded' | 'circle';
export type PluginRowSuffixTone = 'muted' | 'strong' | 'warn';

// Leading visual of a workspace row or hosted view header: never raw HTML
export type PluginRowLead =
  | { kind: 'avatar'; text: string; hue?: number; image?: string; ring?: PluginRowState; shape?: PluginAvatarShape }
  | { kind: 'icon'; icon: string }
  | { kind: 'path'; paths: string[] };

// One native row mounted inside a matching project group in the session list (`rows/set`)
export interface PluginRow {
  id: string;
  lead?: PluginRowLead;
  name?: string;
  title: string;
  suffix?: string;
  suffixTone?: PluginRowSuffixTone;
  state?: PluginRowState;
  dim?: boolean;
  tooltip?: string;
  // Virtual session view id within this plugin: clicking selects `plugin:<plugin>:<view>`
  view?: string;
  // True when clicking a row without `view` calls runtime method `rows.open`
  action?: boolean;
  // One level of nested child rows, drawn on `.branch-tree`
  children?: PluginRow[];
}

// A plugin's workspace rows for one project folder (local path or `ssh://alias/path`)
export interface PluginRowGroup {
  plugin: string;
  folder: string;
  rows: PluginRow[];
  preview?: PluginRowLead[];
}

export interface PluginViewGateAction {
  label: string;
  busy?: boolean;
}

export interface PluginViewGate {
  line: string;
  action?: PluginViewGateAction;
}

export interface PluginViewComposer {
  enabled: boolean;
  placeholder?: string;
  canStop?: boolean;
  attachments?: boolean;
}

// Metadata stamped onto a SessionView supplied by a plugin runtime (`view/set`)
export interface PluginSessionView {
  plugin: string;
  id: string;
  lead?: PluginRowLead;
  subtitle?: string;
  gate?: PluginViewGate;
  composer?: PluginViewComposer;
}

// One item offered inside a plugin's `@` mention source (`mentions/set` or returned by `searchMethod`).
// When `draft` is present, picking the item inserts it immediately; otherwise the page calls `resolveMethod`.
export interface PluginMentionItem {
  id: string;
  label: string;
  detail?: string;
  preview?: string;
  icon?: string;
  draft?: Draft;
}

// One `@` mention source registered by a resident plugin (`mentions/set`), memory-only per snapshot
export interface PluginMentionSource {
  plugin: string;
  pluginName?: string;
  id: string;
  label: string;
  description?: string;
  icon?: string;
  aliases?: string[];
  items?: PluginMentionItem[];
  searchMethod?: string;
  resolveMethod?: string;
}
