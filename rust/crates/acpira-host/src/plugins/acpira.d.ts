// Types for an Acpira plugin written in TypeScript. `acpira plugin new --lang ts` writes this file beside the code;
// the engine compiles the plugin itself (types are stripped, never checked), so the file only serves the editor.
// For React's own types run `npm i -D @types/react` in the folder; nothing else is installed.
//
// `@acpira/plugin` is what `runtime.main` imports: it default-exports `definePlugin({...})`, and every name in it is
// also declared in plugin.json (hooks, events, methods, tools, schedules, commands), the list the user confirmed.
// `@acpira/plugin-ui` is what an interface piece (`ui[].entry`) imports: it default-exports a React component, which
// runs in a sandboxed frame with React and these components provided by Acpira.

declare module '@acpira/plugin' {
  export interface PluginInfo {
    id: string;
    version: string;
    snapshot: string;
    // The frozen copy the process runs from, read-only
    dir: string;
    // A folder of its own that survives upgrades
    data: string;
    // Freeze, check and switch to this plugin's local source folder when it changed
    reload(): Promise<{ reloaded: boolean; version: string; snapshot: string }>;
  }

  export interface Storage {
    get<T = unknown>(key: string): Promise<T | null>;
    set(key: string, value: unknown): Promise<unknown>;
    delete(key: string): Promise<unknown>;
    list(prefix?: string): Promise<string[]>;
  }

  // An account `accounts.set` lists: picked in the agent's account menu like the user's own, the agent then starts with
  // `env` on top of its definition's (for Antigravity, ACPIRA_ANTIGRAVITY_GEMINI_DIR names the gemini dir holding the login).
  // `id` is the plugin's own; `badge` is the tag beside the label; `quota` the bars, `remaining` a share from 0 to 1
  export interface PluginAccount {
    id: string;
    agent: string;
    label: string;
    badge?: string;
    env?: Record<string, string>;
    quota?: { windows: { id: string; remaining: number; resetsAt?: string }[] };
  }

  export interface SessionStart {
    // Acpira's default agent when absent
    agent?: string;
    // The project folder; where a new session would start when absent
    cwd?: string;
    category?: string;
    // A value of the agent's model choice (`agents.controls`)
    model?: string;
    // Other choices by control id (`{ effort: 'high' }`)
    config?: Record<string, string>;
    mode?: string;
    prompt?: string;
    attachments?: Attachment[];
  }

  export interface ControlOption {
    id: string;
    name: string;
    description?: string;
    // `full_access`: only the user may pick it
    kind?: string;
  }

  export interface AgentControls {
    modes: ControlOption[];
    options: { id: string; name: string; category?: string; value?: string; options: ControlOption[] }[];
    [key: string]: unknown;
  }

  // A schedule a process sets itself: `cron` is five fields in local time, `catchUp` `once` (the default) or `skip`,
  // `timeout` in seconds (600 by default, at most 3600)
  export interface OwnSchedule {
    id: string;
    cron: string;
    description?: string;
    catchUp?: 'once' | 'skip';
    timeout?: number;
  }

  // Native workspace rows in the session list (`ctx.rows.set`) and hosted views (`ctx.view.set`)
  export type PluginRowState = 'working' | 'waiting' | 'done' | 'queued' | 'locked' | 'error';
  export type PluginAvatarShape = 'rounded' | 'circle';
  export type PluginRowLead =
    | { kind?: 'avatar'; text: string; hue?: number; image?: string; shape?: PluginAvatarShape; ring?: PluginRowState }
    | { kind?: 'icon'; icon: string }
    | { kind?: 'path'; paths: string[] };
  export type PluginRowSuffixTone = 'muted' | 'strong' | 'warn';

  export interface PluginRow {
    id: string;
    lead?: PluginRowLead;
    // Optional short actor / prefix label shown before `title`
    name?: string;
    title: string;
    suffix?: string;
    suffixTone?: PluginRowSuffixTone;
    state?: PluginRowState;
    dim?: boolean;
    tooltip?: string;
    // Opens `plugin:<plugin>:<view>` when clicked instead of calling `rows.open`
    view?: string;
    // Clicking a row without `view` calls runtime method `rows.open` (defaults true when `rows.open` is declared and not locked)
    action?: boolean;
    // One nested branch level under this row
    children?: PluginRow[];
  }

  export interface PluginRowGroup {
    folder: string;
    rows: PluginRow[];
    // Optional avatar leads shown on the collapsed project row (up to 4)
    preview?: PluginRowLead[];
  }

  export interface TurnAuthor {
    name: string;
    text?: string;
    hue?: number;
    image?: string;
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

  export interface PluginViewPatch {
    keep: number;
    turns?: Record<string, unknown>[];
    keepBlocks?: number;
    blocks?: Record<string, unknown>[];
    activity?: string;
    stop?: string;
    endedAt?: number;
    error?: string;
  }

  export interface PluginViewSet {
    id: string;
    title?: string;
    subtitle?: string;
    lead?: PluginRowLead;
    cwd?: string;
    agent?: string;
    running?: boolean;
    turns?: Record<string, unknown>[];
    patch?: PluginViewPatch;
    gate?: PluginViewGate;
    composer?: PluginViewComposer;
  }

  export interface PluginRelay {
    url: string;
    token?: string;
    label?: string;
  }

  export interface PluginRelaySet {
    relays: PluginRelay[];
    // Fall back to n0 public relays when none of the own relays connect (default: true)
    fallback?: boolean;
  }

  export interface PluginRelayStatus {
    enabled: boolean;
    running: boolean;
    mode: 'n0' | 'custom' | 'off';
    relay: string | null;
    relayConnected: boolean;
    pluginRelays: { plugin: string; pluginName?: string; url: string; label?: string; hasToken?: boolean }[];
    devices: { id: string; name: string; kind: string; online: boolean; path?: string }[];
  }

  export interface ComposerWrite {
    text?: string;
    replace?: boolean;
    session?: string;
    attachments?: Attachment[];
  }

  export interface PluginMentionItem {
    id: string;
    label: string;
    detail?: string;
    preview?: string;
    icon?: string;
    draft?: Attachment;
  }

  export interface PluginMentionSource {
    id: string;
    label: string;
    description?: string;
    icon?: string;
    aliases?: string[];
    items?: PluginMentionItem[];
    searchMethod?: string;
    resolveMethod?: string;
  }

  // Another plugin's methods: `client.rate({ from: 'EUR' })` calls its `rate` method
  export type Client = Record<string, <T = any>(params?: unknown) => Promise<T>>;

  export interface Context {
    plugin: PluginInfo;
    engine: { version?: string; [key: string]: unknown };
    // Aborted when the process closes (or, inside a handler, when the call is cancelled)
    signal: AbortSignal;
    log(message: unknown): void;
    storage: Storage;
    session: {
      list(cwd?: string): Promise<any[]>;
      get(session: string, turns?: number): Promise<any>;
      act(message: Record<string, unknown>): Promise<any>;
      // Send a prompt into a session, as the user would
      send(sessionId: string, text: string): Promise<any>;
      // A new session with its own picks and, with `prompt`, its first turn under way (heard of through `turn.ended`).
      // It starts from the user's last picks for the agent; `model`, `config` and `mode` replace them for this session
      // only, and a full-access value is refused. Throws with the reason when it cannot start
      start(params?: SessionStart): Promise<{ session: string }>;
    };
    agents: {
      list(): Promise<{ id: string; name: string; available: boolean; disabled: boolean }[]>;
      // What a new session of the agent would offer, as far as Acpira knows without starting one (empty for an agent
      // never run here): `modes`, and `options` holding the model choice (`category: 'model'`) and its parameters
      controls(agent: string): Promise<AgentControls>;
    };
    // With `runtime.dynamicSchedules` in plugin.json: the schedules this process sets itself, replacing its last
    // list (set them again in `activate`, they are not kept across a restart; a run missed meanwhile still catches
    // up). Answered by `schedules['*']` with `ctx.id`. `next` is the next run in milliseconds
    schedules: { set(schedules: OwnSchedule[]): Promise<{ id: string; next?: number }[]> };
    ui: {
      toast(text: string, level?: 'info' | 'warn' | 'error'): Promise<unknown>;
      ask(params: Record<string, unknown>): Promise<any>;
      // To this plugin's interface pieces on every page (`useMessage` there)
      post(message: unknown): Promise<unknown>;
      composer(text: string, replace?: boolean, session?: string, attachments?: Attachment[]): Promise<unknown>;
      composer(params: ComposerWrite): Promise<unknown>;
      // Navigate the focused page to a session or hosted view (`plugin:<id>:<view>`)
      open(session: string): Promise<{ pages: number }>;
    };
    // Native workspace rows in the session list; each call replaces this plugin's list
    rows: { set(groups: PluginRowGroup[]): Promise<{ rows: number }> };
    // Live `@` mention sources in the composer picker; each call replaces this plugin's list
    mentions: { set(sources: PluginMentionSource[]): Promise<{ sources: number }> };
    // Memory-only hosted views (`plugin:<plugin>:<id>`) rendered with Acpira's thread and gate or composer
    view: {
      set(view: PluginViewSet): Promise<{ session: string; rev: number }>;
      delete(id: string): Promise<{ deleted: boolean }>;
    };
    // One call through the built-in agent's models: `{ prompt, system, model, maxTokens, images: [{ mimeType, data }] }`,
    // answered `{ text, model, usage }`
    model: { generate(params: string | Record<string, unknown>): Promise<any>; decide(params: { state: string; questions: Record<string, string>; timeoutMs?: number }): Promise<{ scores: Record<string, number> }> };
    providers: { set(providers: unknown[]): Promise<unknown> };
    // Accounts this plugin lists beside the user's own, for agents Acpira keeps accounts for; each call replaces the last list
    accounts: { set(accounts: PluginAccount[]): Promise<{ accounts: number }> };
    // Remote-access relays this plugin overlays in memory beside gateway.json; hot-swaps without restarting when preset matches
    relays: {
      set(relays: PluginRelay[] | PluginRelaySet): Promise<{ relays: number; applied: boolean }>;
      status(): Promise<PluginRelayStatus>;
    };
    request<T = any>(method: string, params?: Record<string, unknown>): Promise<T>;
    plugins: {
      // A plugin of `optionalDependencies`: undefined when it is not in effect
      get<T = Client>(id: string): T | undefined;
      // One of `dependencies`: always in effect while this plugin runs
      require<T = Client>(id: string): T;
    };
  }

  export interface HostHookPayload {
    session?: string;
    agent?: string;
    cwd?: string;
    // The session's menu picks, keyed by plugin command
    menus?: Record<string, MenuPicks>;
  }

  export interface PromptPayload extends HostHookPayload {
    origin: 'user' | 'goal';
    text: string;
    attachments: unknown[];
    first: boolean;
    command?: string;
    [key: string]: unknown;
  }

  // Replace the text, append context or text attachments, block with a reason, or redirect to another agent
  export interface PromptAnswer {
    text?: string;
    context?: string;
    attachments?: { name: string; text: string }[];
    block?: string;
    redirect?: string;
  }

  export interface PermissionPayload extends HostHookPayload {
    toolCall: Record<string, unknown>;
    options: unknown[];
    row?: Record<string, unknown>;
    autoApprove: boolean;
  }

  // A hook can require a card even under auto-approval. It cannot grant permission: a denial answers the CLI with a
  // plain ACP reject (`reject_once`, `reject_always` or cancel), and `reason` / `block` reaches the host log and the
  // user's toast only, never the model, so the CLI may treat it as a user rejection and stop the turn. For a refusal
  // the model needs in order to adjust and go on, use `tool.before` or `shell` `{ block }` (Acpira's own agent).
  export interface PermissionAnswer {
    decision?: 'deny' | 'ask';
    reason?: string;
    block?: string;
  }

  export interface RelayPersona {
    id: string;
    name: string;
    agent: string;
    duty: string;
    model?: string;
  }

  interface RelayPayload extends HostHookPayload {
    caller?: string;
    depth: number;
    round: number;
    persona: RelayPersona;
    mode: string;
  }

  export interface RelayBeforePayload extends RelayPayload {
    prompt: string;
    changes: boolean;
    userRequest: boolean;
  }

  export interface RelayBeforeAnswer {
    prompt?: string;
    context?: string;
    userRequest?: boolean;
    reviewFrame?: boolean;
    block?: string;
  }

  export interface RelayAfterPayload extends RelayPayload {
    gateRound: number;
    thread: string;
    stop: string;
    reply: string;
    changedFiles: string[];
    edits: string[];
  }

  export interface RelayAfterAnswer {
    context?: string;
    block?: string;
  }

  export interface TurnAfterPayload extends HostHookPayload {
    round: number;
    stopHookActive: boolean;
    turnFiles: string[];
    changedFiles: string[];
    readFiles: string[];
    turnTools: unknown[];
    fileSources: Record<string, string>;
  }

  export interface TurnAfterAnswer {
    block?: string;
  }

  // Host compaction instructions are separate from the built-in agent's `compaction` summary.
  export interface CompactBeforePayload extends HostHookPayload {
    auto: boolean;
    usedTokens?: number;
    windowSize?: number;
  }

  export interface CompactBeforeAnswer {
    instructions?: string;
    block?: string;
  }

  export interface AcpiraEvent {
    type: string;
    data?: any;
    [key: string]: unknown;
  }

  // A command menu's state: each radio group's pick (by group name) and each toggle (by its id)
  export type MenuPicks = Record<string, string | boolean>;

  export interface TextContext {
    sourceId: string;
    sourceName: string;
    uri?: string;
    comment?: string;
  }

  // One of the draft's attachments, as the composer holds it: a pasted image is base64 `data`
  export type Attachment =
    | { kind: 'image'; mimeType: string; data: string; name?: string }
    | { kind: 'text'; name: string; text: string; context?: TextContext }
    | { kind: 'file'; uri: string; name: string }
    | { kind: 'selection'; uri: string; name: string; startLine: number; endLine: number; text: string }
    | { kind: 'quote'; text: string; comment?: string };

  // What a `message.actions` button's method may answer to fill the popover its click opened: this Markdown, `title`
  // dim beside the button's title. Any other answer closes the popover; each opening calls the method again
  export interface NoteAnswer {
    note: string | { markdown: string; title?: string };
  }

  type Maybe<T> = T | null | undefined | void | Promise<T | null | undefined | void>;
  type Handler<P = any, R = unknown> = (payload: P, ctx: Context) => Maybe<R>;

  export interface PluginDefinition {
    // Runs before the plugin is ready; what it returns runs when the process closes
    activate?(ctx: Context): Maybe<() => unknown>;
    // The version stored last differs from this one: move the data along (the first run has nothing to migrate)
    migrate?(from: string, to: string, ctx: Context): Maybe<unknown>;
    // Use the same spelling as in contributes.runtime.hooks. Other hooks include `retry` and `tool.before`.
    hooks?: {
      prompt?: Handler<PromptPayload, PromptAnswer>;
      'prompt.before'?: Handler<PromptPayload, PromptAnswer>;
      permission?: Handler<PermissionPayload, PermissionAnswer>;
      'permission.before'?: Handler<PermissionPayload, PermissionAnswer>;
      'relay.before'?: Handler<RelayBeforePayload, RelayBeforeAnswer>;
      'relay.after'?: Handler<RelayAfterPayload, RelayAfterAnswer>;
      'turn.after'?: Handler<TurnAfterPayload, TurnAfterAnswer>;
      'compact.before'?: Handler<CompactBeforePayload, CompactBeforeAnswer>;
    } & Record<string, Handler>;
    // An exact name (`turn.ended`), a family (`tool.*`) or `*`
    events?: Record<string, (event: AcpiraEvent, ctx: Context) => unknown>;
    // Called by interface pieces (`rpc.name()`) and by plugins that depend on this one. A piece's `drop` method gets
    // `{ kind: 'session', session, x?, y? }` (x / y from the piece's corner; absent when sent from the session menu)
    methods?: Record<string, Handler>;
    // Tools of plugin.json without a `command`: the model's arguments in, the text it reads out
    tools?: Record<string, Handler<any, string | object>>;
    // Schedules of plugin.json: `due` is the occurrence in milliseconds (a missed run catches up once). The key `*`
    // answers the schedules the process set itself (`ctx.schedules.set`), `id` telling which
    schedules?: Record<string, (ctx: Context & { due: number; id: string }) => unknown>;
    // Commands of plugin.json without a `prompt`: the prompt to send in their place, or nothing
    // `menus`: every command button menu's picks in the session, by command; `picks` in an answer moves this command's.
    // `attachments`: what the draft holds when its button runs it (`draft`), images as `{ kind: 'image', mimeType, data }`.
    // `session` here is the session id, so it hides the session API: `ctx.request('session/get', { session })` reads it.
    // A method reads a command menu's picks from the checked rows of that view's `commands`
    commands?: Record<string, (args: string, ctx: Context & { draft: boolean; attachments: Attachment[]; session?: string; menus: Record<string, MenuPicks> }) => Maybe<string | { text?: string; picks?: MenuPicks }>>;
    // Command buttons with a `menu`: a row was picked (`item`, its id), `picks` already holds the result; answer
    // `{ picks }` to change them (an `action` row keeps nothing otherwise)
    menus?: Record<string, (item: string, ctx: Context & { session: string; picks: MenuPicks }) => Maybe<{ picks?: MenuPicks }>>;
  }

  export function definePlugin<T extends PluginDefinition>(definition: T): T;
}

declare module '@acpira/plugin-ui' {
  import type { ButtonHTMLAttributes, ComponentType, HTMLAttributes, InputHTMLAttributes, JSX } from 'react';

  export interface SessionState {
    working: boolean;
    waiting: boolean;
  }

  export interface ExchangeOutline {
    turn: number;
    edits: { files: number; add: number; del: number };
    runs: number;
    reads: number;
    tools: number;
    failed: number;
  }

  export interface SessionOutline {
    session: string;
    running: boolean;
    exchanges: ExchangeOutline[];
    seen: [number, number];
  }

  // A session row dragged over a piece that declares `drop`: the point in CSS pixels from the piece's top-left corner
  export interface SessionDrag {
    kind: 'session';
    session: string;
    x: number;
    y: number;
  }

  // A method of this plugin's process (`methods` in plugin.json)
  export function call<T = unknown>(method: string, params?: unknown): Promise<T>;
  // `rpc.ping(params)` is `call('ping', params)`
  export const rpc: Record<string, <T = unknown>(params?: unknown) => Promise<T>>;
  // What the process posts (`ctx.ui.post`); returns the unsubscribe
  export function onMessage<T = unknown>(fn: (message: T) => void): () => void;
  export function useMessage<T = unknown>(): T | undefined;
  export function useSessionState(): SessionState;
  // Counts per exchange, never text; null without a session on screen
  export function useSession(): SessionOutline | null;
  export function reloadPlugin(prepare?: () => boolean | Promise<boolean>): Promise<boolean>;
  export function useOptions<T extends Record<string, unknown> = Record<string, unknown>>(): T;
  // Only for a panel.tab with previewExtensions. A standalone tab receives null.
  export function previewFile(): Promise<File | null>;
  export function scrollTo(turn: number): void;
  // A session row dragged over this piece, null once it leaves or drops; returns the unsubscribe
  export function onDrag(fn: (drag: SessionDrag | null) => void): () => void;
  export function useDrag(): SessionDrag | null;
  // Open or select this plugin's panel.tab in the current desktop chat. False when unavailable.
  export function openPanelTab(pieceId: string): Promise<boolean>;

  export type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & { variant?: 'default' | 'primary' | 'icon' };
  export function Button(props: ButtonProps): JSX.Element;
  export type ChipProps = ButtonHTMLAttributes<HTMLButtonElement> & { on?: boolean };
  export function Chip(props: ChipProps): JSX.Element;
  export type RowProps = HTMLAttributes<HTMLDivElement> & { onClick?: () => void };
  export function Row(props: RowProps): JSX.Element;
  export function Card(props: HTMLAttributes<HTMLDivElement>): JSX.Element;
  export function Input(props: InputHTMLAttributes<HTMLInputElement>): JSX.Element;
  export function Stack(props: HTMLAttributes<HTMLDivElement> & { row?: boolean }): JSX.Element;
  export function Title(props: HTMLAttributes<HTMLHeadingElement>): JSX.Element;
  export function Text(props: HTMLAttributes<HTMLSpanElement> & { muted?: boolean; mono?: boolean; truncate?: boolean }): JSX.Element;
  export function Rule(): JSX.Element;
  export function Dot(props: { tone?: 'ok' | 'warn' | 'danger' | 'brand' }): JSX.Element;
  // The loader calls this with the entry's default export; a piece never needs it
  export function mount(Piece: ComponentType): void;
}
