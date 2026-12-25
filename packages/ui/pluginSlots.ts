import { useSyncExternalStore } from 'react';
import type { PluginSlot } from '@acpira/shared/plugins';
import type { HostMsg } from '@acpira/shared/protocol';
import type { Draft } from '@acpira/shared/transcript';
import { vscodeApi } from './vscodeApi';
import { FRAME_KIT } from './chrome/pluginKit';
import type { SessionOutline } from './chrome/sessionOutline';
import type { ShortcutId } from '@acpira/shared/keybindings';
import { hitShortcut } from './keybindings';

// The plugins' interface pieces in effect (HostMsg pluginUi, docs/dev/plugins.md Interface) and the bridge between their
// sandboxed frames and the engine. A frame is a document of the app's own `/plugin-frame.html` loaded in an
// `<iframe sandbox="allow-scripts">`, so it has an opaque origin: it reaches nothing of the page, only postMessage. It may
// call only its own plugin's methods (`pluginCall`) and hears only what its runtime posts (`ui/post`)

let slots: PluginSlot[] = [];
// Per slot, so a hook's snapshot keeps its reference until a push changes the list
const bySlot = new Map<string, PluginSlot[]>();
const listeners = new Set<() => void>();

export const pieceKey = (plugin: string, id: string) => `${plugin}/${id}`;

export function setPluginSlots(next: PluginSlot[]) {
  slots = next;
  bySlot.clear();
  // A frame whose piece changed (a new version) is made anew, one whose piece went (switched off, safe mode) goes
  for (const l of listeners) l();
}

export function pluginPieces(slot: PluginSlot['slot']): PluginSlot[] {
  let list = bySlot.get(slot);
  if (!list) { list = slots.filter(s => s.slot === slot); bySlot.set(slot, list); }
  return list;
}

export function pluginPiece(plugin: string, id: string): PluginSlot | undefined {
  return slots.find(s => s.plugin === plugin && s.id === id);
}

export function previewsFile(piece: PluginSlot, name: string): boolean {
  const dot = name.lastIndexOf('.');
  return dot > 0 && piece.slot === 'panel.tab' && !!piece.previewExtensions?.includes(name.slice(dot + 1).toLowerCase());
}

const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };

export function usePluginPieces(slot: PluginSlot['slot']): PluginSlot[] {
  return useSyncExternalStore(subscribe, () => pluginPieces(slot), () => pluginPieces(slot));
}

export function usePluginPiece(plugin: string, id: string): PluginSlot | undefined {
  return useSyncExternalStore(subscribe, () => pluginPiece(plugin, id));
}

// The frames on screen, by their window: the only sources whose messages are read. A frame of a document the page holds
// itself (a skin's backdrop, a card's thumbnail) brings `html` and the `options` it starts with, and hears its first
// frame. Such a document may be a version nobody confirmed (a card's thumbnail), so it neither calls the plugin's
// methods nor hears its runtime: those belong to the version in effect. `inline` marks a srcdoc frame (non-desktop
// hosts), whose document already carries the piece and runtime; its `ready` only asks for the latest live theme / state
interface Frame {
  win: Window;
  element?: HTMLIFrameElement;
  plugin: string;
  piece: string;
  snapshot?: string;
  reloadUntil?: number;
  inline?: boolean;
  css: () => string;
  html?: () => string;
  options?: unknown;
  previewFile?: File;
  state?: () => unknown;
  drawn?: () => void;
  ready?: () => void;
  loaded?: () => void;
}
const frames = new Map<Window, Frame>();
const frameWindow = (f: Frame): Window | null => (f.element ? f.element.contentWindow : f.win);

// Re-inserting an iframe in the DOM (e.g. plugin load-order reorder) destroys its browsing context and creates a new
// contentWindow without unmounting SandboxFrame; rebind the entry so the reloaded frame's handshake and calls still work
function frameForSource(source: Window): Frame | undefined {
  const direct = frames.get(source);
  if (direct) return direct;
  for (const [oldWin, f] of frames) {
    if (f.element?.contentWindow !== source) continue;
    frames.delete(oldWin);
    for (const [id, c] of calls) if (c.win === oldWin) calls.delete(id);
    f.reloadUntil = undefined;
    f.win = source;
    frames.set(source, f);
    return f;
  }
  return undefined;
}
// Only a chat with a tool panel registers an opener, scoped to the project on screen.
let openPanelTab: ((piece: PluginSlot) => void) | undefined;
export function registerPanelTabOpener(open: (piece: PluginSlot) => void) {
  openPanelTab = open;
  return () => { if (openPanelTab === open) openPanelTab = undefined; };
}

let sessionConsumers = 0;
const consumerListeners = new Set<(active: boolean) => void>();

export function subscribeSessionOutlineConsumers(listener: (active: boolean) => void): () => void {
  consumerListeners.add(listener);
  listener(sessionConsumers > 0);
  return () => { consumerListeners.delete(listener); };
}

function updateSessionConsumers(delta: number) {
  const wasActive = sessionConsumers > 0;
  sessionConsumers += delta;
  const active = sessionConsumers > 0;
  if (wasActive === active) return;
  if (!active) {
    outline = undefined;
    outlineText = '';
  }
  for (const listener of consumerListeners) listener(active);
}
// Calls in flight: the engine's answer goes back to the frame that asked, under the frame's own id
const calls = new Map<string, { win: Window; id: unknown }>();
let seq = 0;
let listenTarget: Window | undefined;

function onMessage(e: MessageEvent) {
  // A sandboxed frame without allow-same-origin always says "null"; anything else is not one of ours
  if (e.origin !== 'null') return;
  const win = e.source as Window | null;
  const f = win && frameForSource(win);
  if (!f) return;
  const m = e.data as { acpira?: unknown; id?: unknown; method?: unknown; params?: unknown; turn?: unknown; key?: unknown } | null;
  if (!m || typeof m !== 'object') return;
  if (m.acpira === 'ready') {
    if (f.inline) {
      // A srcdoc frame already carries the piece and runtime; sync live theme / state / session in case anything moved while it mounted
      win.postMessage({ acpira: 'theme', css: f.css() }, '*');
      const state = f.state?.();
      if (state !== undefined) win.postMessage({ acpira: 'state', state }, '*');
      const session = !f.html ? currentSessionOutline() : undefined;
      if (session) win.postMessage({ acpira: 'session', session }, '*');
      f.ready?.();
      return;
    }
    // Read when sent, so state, theme and session that changed while the runtime was fetched are not sent stale
    const send = (lib?: string) => {
      // The frame may have gone meanwhile, or registered again with new callbacks
      const f = frames.get(win);
      if (!f) return;
      const html = f.html ? f.html() : pluginPiece(f.plugin, f.piece)?.html ?? '';
      const state = f.state?.();
      // A document the page holds hears nothing of the session either
      const session = !f.html ? currentSessionOutline() : undefined;
      win.postMessage({ acpira: 'load', html, css: f.css(), kit: FRAME_KIT, ...(f.options !== undefined ? { options: f.options } : {}), ...(state !== undefined ? { state } : {}), ...(session ? { session } : {}), ...(lib !== undefined ? { lib } : {}) }, '*');
    };
    // A component piece gets the React runtime with it; without one (an older build, a failed fetch) its loader says so
    const first = f.html ? f.html() : pluginPiece(f.plugin, f.piece)?.html ?? '';
    if (first.includes(RUNTIME_MARK)) loadPluginRuntime().then(lib => send(lib), () => send());
    else send();
  } else if (m.acpira === 'scrollTo' && typeof m.turn === 'number' && !f.html) {
    scrollToExchange?.(m.turn);
  } else if (m.acpira === 'loaded') {
    f.loaded?.();
  } else if (m.acpira === 'drawn') {
    f.drawn?.();
  } else if (m.acpira === 'key' && !f.html) {
    replayKey(win, m.key);
  } else if (m.acpira === 'call' && m.method === '@acpira/previewFile') {
    // A File is structured-cloned to this frame only, never serialized into HTML or broadcast to the plugin's other tabs.
    const piece = pluginPiece(f.plugin, f.piece);
    const file = f.previewFile;
    const allowed = !f.html && file && piece && f.snapshot && piece.snapshot === f.snapshot && previewsFile(piece, file.name);
    win.postMessage({ acpira: 'result', id: m.id, ...(allowed ? { result: file } : { error: 'No file preview in this frame' }) }, '*');
  } else if (m.acpira === 'call' && m.method === '@acpira/openPanelTab') {
    // Resolve both pieces from the active slots. A thumbnail or a frame being removed cannot navigate the host.
    const target = !f.html && typeof m.params === 'string' && pluginPiece(f.plugin, f.piece)
      ? pluginPiece(f.plugin, m.params) : undefined;
    const open = openPanelTab;
    const available = !!open && target?.slot === 'panel.tab';
    if (available) open(target);
    win.postMessage({ acpira: 'result', id: m.id, result: available }, '*');
  } else if (m.acpira === 'call' && typeof m.method === 'string' && !f.html) {
    const snapshot = f.snapshot;
    if (m.method === '@acpira/reload') {
      const reply = (error?: string) => win.postMessage({ acpira: 'result', id: m.id, error }, '*');
      const piece = pluginPiece(f.plugin, f.piece);
      if (!snapshot || piece?.snapshot !== snapshot || piece.method) {
        reply('Only an active plugin frame can reload its plugin');
        return;
      }
      if (m.params === 'begin') {
        const focused = document.activeElement;
        if (!navigator.userActivation?.isActive || !(focused instanceof HTMLIFrameElement) || focused.contentWindow !== win) {
          reply('Reload requires a user gesture in this plugin frame');
          return;
        }
        // The click authorizes this frame once, including time for the plugin's asynchronous preparation.
        f.reloadUntil = performance.now() + 150_000;
        reply();
        return;
      }
      const until = f.reloadUntil;
      f.reloadUntil = undefined;
      if (m.params === 'cancel') {
        reply();
        return;
      }
      if (m.params !== 'apply' || until === undefined || performance.now() > until) {
        reply('The reload request has expired');
        return;
      }
      const id = `pf-${++seq}`;
      calls.set(id, { win, id: m.id });
      vscodeApi().postMessage({ type: 'pluginReload', id, plugin: f.plugin, snapshot });
      return;
    }
    const id = `pf-${++seq}`;
    calls.set(id, { win, id: m.id });
    vscodeApi().postMessage({ type: 'pluginCall', id, plugin: f.plugin, method: m.method, ...(snapshot ? { snapshot } : {}), ...(m.params !== undefined ? { params: m.params } : {}) });
  }
}

// The page's shortcuts a frame may hand on (keys typed in a frame never reach the page's listeners). Navigation only: a
// plugin can post any key it likes, so nothing that sends, steers or switches the permission mode is replayed
const FRAME_SHORTCUTS: readonly ShortcutId[] = [
  'openSettings', 'openShortcuts', 'openFolder', 'quickOpen', 'toggleSidebar', 'back', 'forward', 'closeTab', 'focusComposer',
  'findInChat', 'findNext', 'findPrev', 'newSession', 'searchSessions', 'nextSession', 'prevSession', 'nextAttention',
  'toggleToolPanel', 'toggleTerminal', 'openChanges', 'toggleBrowser',
];

// A keydown a frame forwarded, replayed on its iframe element (so it bubbles through the page like one typed there) when it
// is one of FRAME_SHORTCUTS
function replayKey(win: Window, raw: unknown) {
  if (!raw || typeof raw !== 'object') return;
  const k = raw as Record<string, unknown>;
  if (typeof k.key !== 'string') return;
  const e = new KeyboardEvent('keydown', {
    key: k.key, code: typeof k.code === 'string' ? k.code : '',
    metaKey: k.metaKey === true, ctrlKey: k.ctrlKey === true, altKey: k.altKey === true, shiftKey: k.shiftKey === true,
    bubbles: true, cancelable: true,
  });
  if (!FRAME_SHORTCUTS.some(id => hitShortcut(e, id))) return;
  const el = [...document.querySelectorAll('iframe')].find(x => x.contentWindow === win);
  (el ?? window).dispatchEvent(e);
}

// A message to the frames of a piece in effect, never a document the page holds: what a drop layer sees over them
export function postToPiece(plugin: string, piece: string, message: unknown) {
  for (const f of frames.values()) if (f.plugin === plugin && f.piece === piece && !f.html) frameWindow(f)?.postMessage(message, '*');
}

// Every piece in effect that takes a dropped session (`drop`), for the session menu's "Send to"
export function sessionDropPieces(): PluginSlot[] {
  return slots.filter(s => s.drop);
}

// What a document carries to ask for the runtime: every piece the engine compiles from an `entry` (plugins/build.rs)
export const RUNTIME_MARK = '<meta name="acpira-runtime" content="react">';
// Built beside main.js by packages/ui's build (packages/plugin-ui/lib.ts); a variable so the bundler leaves the URL alone
const RUNTIME_FILE = 'plugin-ui.js';
let runtime: Promise<string> | undefined;
let runtimeText: string | undefined;

export const cachedPluginRuntime = (): string | undefined => runtimeText;

// The runtime's text, fetched once per page; a `</script` inside it would end the frame's script element early and a
// `<!--` change how the rest is read (the same escapes as the engine's documents, plugins/build.rs `script_safe`)
export function loadPluginRuntime(): Promise<string> {
  runtime ??= fetch(new URL(RUNTIME_FILE, import.meta.url))
    .then(r => (r.ok ? r.text() : Promise.reject(new Error(`plugin runtime: ${r.status}`))))
    .then(t => {
      const safe = t.replace(/<\/script/gi, '<\\/script').replace(/<!--/g, '<\\!--');
      runtimeText = safe;
      return safe;
    })
    .catch(e => {
      runtime = undefined;
      throw e;
    });
  return runtime;
}

// A frame of `plugin`'s piece; `css` gives the page's theme tokens as declarations for the frame's root; `own` for a
// document the page holds rather than a piece in effect
export function registerPluginFrame(win: Window, plugin: string, piece: string, css: () => string, own?: Pick<Frame, 'element' | 'html' | 'options' | 'previewFile' | 'state' | 'drawn' | 'snapshot' | 'inline' | 'ready' | 'loaded'>): () => void {
  if (listenTarget !== window) {
    listenTarget?.removeEventListener('message', onMessage);
    listenTarget = window;
    window.addEventListener('message', onMessage);
  }
  const previous = frames.get(win);
  const frame: Frame = { win, plugin, piece, css, ...own };
  const wasConsumer = previous !== undefined && !previous.html;
  const isConsumer = !frame.html;
  frames.set(win, frame);
  if (wasConsumer !== isConsumer) updateSessionConsumers(isConsumer ? 1 : -1);
  return () => {
    if (frames.get(frame.win) !== frame) return;
    frames.delete(frame.win);
    for (const [id, c] of calls) if (c.win === frame.win) calls.delete(id);
    if (isConsumer) updateSessionConsumers(-1);
  };
}

// A call the page makes itself (a message.actions button), answered through the same pluginCalled
const ownCalls = new Map<string, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();
export function callPluginMethod(plugin: string, method: string, params?: unknown): Promise<unknown> {
  const id = `pc-${++seq}`;
  return new Promise((resolve, reject) => {
    ownCalls.set(id, { resolve, reject });
    vscodeApi().postMessage({ type: 'pluginCall', id, plugin, method, ...(params !== undefined ? { params } : {}) });
  });
}

// A command button with `draft` (plugins/CommandButtons.tsx): the text that replaces the draft, if the command gave one.
// The draft's attachments go along, so a rewrite can read the pasted images too
export function callPluginCommand(sessionId: string, name: string, args: string, attachments?: readonly Draft[]): Promise<string | undefined> {
  const id = `pc-${++seq}`;
  return new Promise<unknown>((resolve, reject) => {
    ownCalls.set(id, { resolve, reject });
    vscodeApi().postMessage({ type: 'pluginCommand', id, sessionId, name, arguments: args, ...(attachments?.length ? { attachments: [...attachments] } : {}) });
  }).then(r => {
    const text = (r as { text?: unknown } | undefined)?.text;
    return typeof text === 'string' ? text : undefined;
  });
}

export function deliverPluginCalled(m: Extract<HostMsg, { type: 'pluginCalled' }>) {
  const own = ownCalls.get(m.id);
  if (own) {
    ownCalls.delete(m.id);
    if (m.error !== undefined) own.reject(new Error(m.error)); else own.resolve(m.result);
    return;
  }
  const c = calls.get(m.id);
  if (!c) return;
  calls.delete(m.id);
  c.win.postMessage({ acpira: 'result', id: c.id, ...(m.error !== undefined ? { error: m.error } : { result: m.result }) }, '*');
}

// The conversation on screen as frames hear it (plugins/outline.ts); posted only when it changed, so a streamed chunk
// that adds no tool call costs a string compare
let outline: SessionOutline | undefined;
let outlineText = '';
let outlineProvider: (() => SessionOutline | undefined) | undefined;

export function registerSessionOutlineProvider(provider: () => SessionOutline | undefined): () => void {
  outlineProvider = provider;
  return () => {
    if (outlineProvider !== provider) return;
    outlineProvider = undefined;
    publishSessionOutline(undefined);
  };
}

// A srcdoc frame asks before it registers, so the published snapshot may be absent or older than the view.
export const currentSessionOutline = (): SessionOutline | undefined => outlineProvider ? outlineProvider() : outline;
export function publishSessionOutline(next: SessionOutline | undefined) {
  if (!sessionConsumers) return;
  const text = next ? JSON.stringify(next) : '';
  if (text === outlineText) return;
  outline = next;
  outlineText = text;
  for (const f of frames.values()) if (!f.html) frameWindow(f)?.postMessage({ acpira: 'session', session: next ?? null }, '*');
}

// acpira.scrollTo(turn): the thread on screen brings that exchange into view
let scrollToExchange: ((turn: number) => void) | undefined;
// Cleared by the same thread that set it (`was`): a thread mounting for another session may have taken over already
export function setScrollToExchange(fn: ((turn: number) => void) | undefined, was?: (turn: number) => void) {
  if (fn || scrollToExchange === was) scrollToExchange = fn;
}

export function deliverPluginPost(m: Extract<HostMsg, { type: 'pluginPost' }>) {
  for (const f of frames.values()) if (f.plugin === m.plugin && !f.html) frameWindow(f)?.postMessage({ acpira: 'post', message: m.message }, '*');
}
