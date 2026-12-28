import { createContext, useContext, useEffect, useLayoutEffect, useRef, useSyncExternalStore, type DependencyList, type RefObject } from 'react';
import type { DesktopMenu, HostMsg, ShellCommand, UpdateState, WebviewMsg, WindowControl } from '@acpira/shared/protocol';
import type { Draft } from '@acpira/shared/transcript';
import { vscodeApi } from './vscodeApi';

// The standalone desktop app (window.__acpira.shell === 'desktop', rust/crates/acpira-desktop/src/page.rs): its own window frame, the project
// registry's order in the session column and the start page of an empty session. Shell provides it; pages in an IDE never
// see it on
export const DesktopContext = createContext(false);
export const useDesktop = () => useContext(DesktopContext);

// Webview state: the window's column folded away by its title row's toggle (Shell); the settings page reads it too, so its
// rail opens from where the column was
export const COLUMN_HIDDEN_KEY = 'desktopColumnHidden';

// Read once: the shell injects it before the bundle runs
export const desktopShell = () => typeof window !== 'undefined' && window.__acpira?.shell === 'desktop';

// The OS the page runs on, for the platform's own words (Finder / File Explorer), shortcut hints (⌘N / Ctrl+N) and the
// window's frame. The desktop shell says so (page.rs `platform`); an IDE's webview is guessed from its user agent
const agent = typeof navigator === 'undefined' ? '' : navigator.userAgent;
const told = typeof window === 'undefined' ? undefined : window.__acpira?.platform;
export const macOS = told ? told === 'mac' : /Macintosh|Mac OS X/.test(agent);
export const windowsOS = told ? told === 'win' : /Windows/.test(agent);
// True only inside the standalone macOS desktop WKWebView (never macOS VS Code / Cursor Chromium hosts)
export const macWebKit = () => macOS && desktopShell();
// The desktop window's frame: macOS keeps the system's title bar buttons (the traffic lights) and its global menu bar;
// Windows and Linux windows have no system title bar, so the page draws the caption's buttons and the menu
// (chat/DesktopFrame.tsx), which desktop.css lays out under `data-caption`
export const desktopOS = macOS ? 'mac' : windowsOS ? 'win' : 'linux';
export const pageCaption = !macOS;
export const shortcutLabel = (key: string) => (macOS ? `⌘${key}` : `Ctrl+${key}`);

// The shell's toasts (HostMsg toast), kept here rather than in a page: whichever page is up shows them, the chat in its own
// toast stack and the settings page in its shell layer, and one that arrives during a page switch is not lost
export type ShellToast = Omit<Extract<HostMsg, { type: 'toast' }>, 'type'> & { key: string };
let shellToasts: ShellToast[] = [];
let toastSeq = 0;
const toastListeners = new Set<() => void>();
const toastsChanged = () => { for (const l of toastListeners) l(); };

export function pushShellToast({ type: _type, ...toast }: Extract<HostMsg, { type: 'toast' }>) {
  // The same message again (a second click on a link that leads nowhere) takes the place of the one showing, with a
  // fresh key so its timer starts over, instead of stacking a copy
  const others = shellToasts.filter(t => t.level !== toast.level || t.text !== toast.text);
  shellToasts = [...others, { ...toast, key: `shell:${++toastSeq}` }];
  toastsChanged();
}

export function dropShellToast(key: string) {
  shellToasts = shellToasts.filter(t => t.key !== key);
  toastsChanged();
}

const subscribeToasts = (l: () => void) => { toastListeners.add(l); return () => { toastListeners.delete(l); }; };
export const useShellToasts = () => useSyncExternalStore(subscribeToasts, () => shellToasts);

// The shell's updater (HostMsg updateState), kept here like the toasts: the settings page reads it whenever it mounts, and
// the state sent with init is not lost while the chat is up. Undefined outside the desktop app
let updateState: UpdateState | undefined;
const updateListeners = new Set<() => void>();

export function setUpdateState(state: UpdateState) {
  updateState = state;
  for (const l of updateListeners) l();
}

const subscribeUpdate = (l: () => void) => { updateListeners.add(l); return () => { updateListeners.delete(l); }; };
export const useUpdateState = () => useSyncExternalStore(subscribeUpdate, () => updateState);

// Dictation's messages (HostMsg dictation) go to the prompt field that listens (chat/dictation.ts)
export type DictationMsg = Extract<HostMsg, { type: 'dictation' }>;
let dictationSink: ((m: DictationMsg) => void) | undefined;
export const onDictation = (run: (m: DictationMsg) => void) => { dictationSink = run; };
export const receiveDictation = (m: DictationMsg) => dictationSink?.(m);

// The updater's actions go to the shell, which keeps them (like pickFolder); the engine never sees them
export function postUpdate(m: Extract<WebviewMsg, { type: 'updateCheck' | 'updateInstall' | 'updateAuto' }>) {
  vscodeApi().postMessage(m);
}

// The menu bar's commands (HostMsg shellCommand) run the chat's own shortcuts (Shell); one that arrives while the chat is
// not mounted (App leaves the settings page for it) waits for it
let commandSink: ((command: ShellCommand) => void) | undefined;
const queuedCommands: ShellCommand[] = [];

export function runShellCommand(command: ShellCommand) {
  if (commandSink) commandSink(command);
  else if (command === 'close') postWindowControl('close');
  else queuedCommands.push(command);
}

// `run` must keep its identity across renders (read changing state through a ref)
export function useShellCommands(run: ((command: ShellCommand) => void) | undefined) {
  useEffect(() => {
    if (!run) return;
    commandSink = run;
    for (const c of queuedCommands.splice(0)) run(c);
    return () => { if (commandSink === run) commandSink = undefined; };
  }, [run]);
}

// The menu bar a window without a global one draws in its title row (HostMsg desktopMenu, Windows), and whether the window
// is maximized (HostMsg windowState: the caption's restore glyph). Kept here like the toasts, so both pages read them
let desktopMenu: DesktopMenu[] = [];
let maximized = false;
let pinned = false;
const frameListeners = new Set<() => void>();
const frameChanged = () => { for (const l of frameListeners) l(); };

export function setDesktopMenu(menus: DesktopMenu[]) {
  desktopMenu = menus;
  frameChanged();
}

export function setWindowMaximized(on: boolean) {
  maximized = on;
  frameChanged();
}

export function setWindowPinned(on: boolean) {
  pinned = on;
  frameChanged();
}

const subscribeFrame = (l: () => void) => { frameListeners.add(l); return () => { frameListeners.delete(l); }; };
export const useDesktopMenu = () => useSyncExternalStore(subscribeFrame, () => desktopMenu);
export const useWindowMaximized = () => useSyncExternalStore(subscribeFrame, () => maximized);
export const useWindowPinned = () => useSyncExternalStore(subscribeFrame, () => pinned);

export function postMenuCommand(id: string) {
  vscodeApi().postMessage({ type: 'menuCommand', id });
}

export function postWindowControl(op: WindowControl) {
  vscodeApi().postMessage({ type: 'windowControl', op });
}

export interface SidePopoutRect {
  x?: number;
  y?: number;
  width?: number;
  height?: number;
  viewportW?: number;
  viewportH?: number;
}

export interface SideChatHandoffEvent {
  sessionId: string;
  token: string;
  phase: 'prepare' | 'reveal' | 'commit' | 'cancel';
  role: 'popout' | 'dock';
}

const handoffListeners = new Set<(e: SideChatHandoffEvent) => void>();
let lastPopoutPrepare: SideChatHandoffEvent | undefined;

export function deliverSideChatHandoff(e: SideChatHandoffEvent) {
  if (e.role === 'popout') {
    if (e.phase === 'prepare') lastPopoutPrepare = e;
    else if (lastPopoutPrepare?.token === e.token) lastPopoutPrepare = undefined;
  }
  handoffListeners.forEach(fn => fn(e));
}

export function pendingPopoutPrepare(): SideChatHandoffEvent | undefined {
  return lastPopoutPrepare;
}

export function subscribeSideChatHandoff(fn: (e: SideChatHandoffEvent) => void) {
  handoffListeners.add(fn);
  return () => { handoffListeners.delete(fn); };
}

export function postPopoutSideChat(sessionId: string, parentId: string, rect?: SidePopoutRect, token?: string) {
  vscodeApi().postMessage({
    type: 'popoutSideChat',
    sessionId,
    parentId,
    ...(token ? { token } : {}),
    ...(rect?.x !== undefined ? { x: rect.x } : {}),
    ...(rect?.y !== undefined ? { y: rect.y } : {}),
    ...(rect?.width !== undefined ? { width: rect.width } : {}),
    ...(rect?.height !== undefined ? { height: rect.height } : {}),
    ...(rect?.viewportW !== undefined ? { viewportW: rect.viewportW } : {}),
    ...(rect?.viewportH !== undefined ? { viewportH: rect.viewportH } : {}),
  });
}

export function postDockSideChat(sessionId: string, parentId: string, token?: string) {
  vscodeApi().postMessage({ type: 'dockSideChat', sessionId, parentId, ...(token ? { token } : {}) });
}

export function postDetachSideChat(sessionId: string, parentId: string) {
  vscodeApi().postMessage({ type: 'detachSideChat', sessionId, parentId });
}

export function postHandoffSideChat(sessionId: string, parentId: string, attachment?: Draft) {
  vscodeApi().postMessage({ type: 'handoffSideChat', sessionId, parentId, ...(attachment ? { attachment } : {}) });
}

export interface SideHandoffReadyOptions extends SidePopoutRect {
  hidden?: boolean;
  animate?: boolean;
}

export function postSideChatHandoffReady(
  sessionId: string,
  token: string,
  role: 'popout' | 'dock' | 'dock-reveal',
  opts?: SideHandoffReadyOptions,
) {
  vscodeApi().postMessage({
    type: 'sideChatHandoffReady',
    sessionId,
    token,
    role,
    ...(opts?.x !== undefined ? { x: opts.x } : {}),
    ...(opts?.y !== undefined ? { y: opts.y } : {}),
    ...(opts?.width !== undefined ? { width: opts.width } : {}),
    ...(opts?.height !== undefined ? { height: opts.height } : {}),
    ...(opts?.viewportW !== undefined ? { viewportW: opts.viewportW } : {}),
    ...(opts?.viewportH !== undefined ? { viewportH: opts.viewportH } : {}),
    ...(opts?.hidden !== undefined ? { hidden: opts.hidden } : {}),
    ...(opts?.animate !== undefined ? { animate: opts.animate } : {}),
  });
}

export function postGrowSideChat(height: number) {
  vscodeApi().postMessage({ type: 'growSideChat', height });
}

// The room the title row leaves the traffic lights beyond their left edge (desktop.css --lights-w less --lights-x): the
// three lights' span and a breath
const LIGHTS_ROOM = 67;

function postWindowLights(x: number) {
  vscodeApi().postMessage({ type: 'windowLights', x });
}

// macOS: keeps the traffic lights anchored on the cards' line (desktop.css --lights-x), which depends on density only
// (never on layouts, panels, drawers or pages). Read once on mount (to sync non-default density) and whenever `deps`
// change; unmounting never resets them, avoiding a flash when switching between chat and settings at non-default density
export function useWindowLights(root: RefObject<HTMLElement | null>, on: boolean, deps: DependencyList) {
  const at = useRef<number>(undefined);
  useLayoutEffect(() => {
    const row = on && desktopOS === 'mac' ? root.current?.querySelector<HTMLElement>('[data-title-row]') : undefined;
    if (!row) return;
    const x = Number.parseFloat(getComputedStyle(row).paddingLeft) - LIGHTS_ROOM;
    if (Number.isFinite(x) && x !== at.current) postWindowLights(at.current = x);
  }, [on, ...deps]);
}
