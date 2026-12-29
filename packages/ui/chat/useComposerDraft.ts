import { useCallback, useEffect, useRef, useState } from 'react';
import type { Draft } from '@acpira/shared/transcript';
import type { PromptCommand } from './slashCommands';
import { sameSideHandoffDraft } from './side/handoff';

function mergeDraftAttachments(cur: Draft[], incoming: Draft[], replace: boolean): Draft[] {
  if (replace) return [...incoming];
  const next = [...cur];
  for (const d of incoming) {
    if (next.some(x => sameSideHandoffDraft(x, d))) continue;
    next.push(d);
  }
  return next;
}

// Unsent drafts by session id. Each session has its own composer state: switching away parks what was typed / pasted here, switching back
// restores it, and a draft never leaks into another session's field. Webview memory only — a window reload starts clean
interface ComposerDraft { text: string; drafts: Draft[]; inline?: Draft[]; skills?: string[]; command?: PromptCommand }
const DRAFTS = new Map<string, ComposerDraft>();

type Update = (drafts: Draft[]) => Draft[];
interface Sink { update: (u: Update) => void; focus: () => void; empty?: () => boolean; write?: (text: string, replace: boolean) => void; key?: string }

// The main composer (never an inline history / queue editor) also takes drafts from outside it: the editor's "Add to chat" and quotes
// picked in the transcript. Updates made while no main composer is mounted wait for the next one
let sink: Sink | undefined;
const windows = new Map<string, Sink>();
const pending: Update[] = [];
let pendingFocus = false;
let pendingFocusSession: string | undefined;

export function updateMainComposer(update: Update, focus = false, session?: string) {
  if (session) {
    const local = windows.get(session);
    if (local) { local.update(update); if (focus) local.focus(); }
    return;
  }
  if (!sink) { pending.push(update); if (focus) pendingFocus = true; return; }
  sink.update(update);
  if (focus) sink.focus();
}

export function focusMainComposer(session?: string) {
  if (session) {
    if (sink?.key === session) { pendingFocusSession = undefined; sink.focus(); }
    else pendingFocusSession = session;
    return;
  }
  pendingFocusSession = undefined;
  if (sink) sink.focus();
  else pendingFocus = true;
}

// Whether the main composer currently holds neither typed text nor staged attachments (permission quick-approve check)
export function mainComposerEmpty(): boolean {
  return sink?.empty ? sink.empty() : true;
}

// Text / attachments for the main composer from a plugin's process (`ui/composer`): at the caret, or in place of the
// draft. With a session: applied immediately when that session is on screen, or parked in DRAFTS when off-screen so
// navigating to it restores the staged text and attachments. Without a session: only in the focused window.
export function writeMainComposer(text: string, replace: boolean, session?: string, attachments?: Draft[]) {
  const applyAttachments = attachments !== undefined && (replace || attachments.length > 0);
  if (session !== undefined) {
    const target = windows.get(session) ?? (sink?.key === session ? sink : undefined);
    if (target) {
      if (text || replace) target.write?.(text, replace);
      if (applyAttachments) target.update(cur => mergeDraftAttachments(cur, attachments!, replace));
      return;
    }
    const prev = DRAFTS.get(session);
    const nextText = replace ? text : `${prev?.text ?? ''}${text}`;
    const nextDrafts = applyAttachments
      ? mergeDraftAttachments(prev?.drafts ?? [], attachments!, replace)
      : (prev?.drafts ?? []);
    const nextInline = replace ? undefined : prev?.inline;
    const nextSkills = replace ? undefined : prev?.skills;
    if (nextText || nextDrafts.length || nextInline?.length || nextSkills?.length || prev?.command) {
      DRAFTS.set(session, {
        text: nextText,
        drafts: nextDrafts,
        ...(nextInline?.length ? { inline: nextInline } : {}),
        ...(nextSkills?.length ? { skills: nextSkills } : {}),
        ...(prev?.command ? { command: prev.command } : {}),
      });
    } else DRAFTS.delete(session);
    return;
  }
  if (!document.hasFocus()) return;
  if (text || replace) sink?.write?.(text, replace);
  if (applyAttachments) sink?.update(cur => mergeDraftAttachments(cur, attachments!, replace));
}

// Append a single attachment draft to a session's composer (live or off-screen) with caller-supplied dedupe,
// optionally focusing the main composer once that session becomes active.
export function appendSessionDraft(session: string, draft: Draft, isSame?: (a: Draft, b: Draft) => boolean, focus = false) {
  const target = windows.get(session) ?? (sink?.key === session ? sink : undefined);
  if (target) {
    target.update(cur => (isSame && cur.some(x => isSame(x, draft)) ? cur : [...cur, draft]));
    if (focus) target.focus();
    return;
  }
  const prev = DRAFTS.get(session);
  const existing = prev?.drafts ?? [];
  const nextDrafts = isSame && existing.some(x => isSame(x, draft)) ? existing : [...existing, draft];
  DRAFTS.set(session, { ...prev, text: prev?.text ?? '', drafts: nextDrafts });
  if (focus) focusMainComposer(session);
}

// A draft command's text that came back after its composer went (the user switched sessions): parked as that
// session's draft, so it is there on the way back
export function parkDraftText(draftKey: string, text: string) {
  DRAFTS.set(draftKey, { drafts: [], ...DRAFTS.get(draftKey), text });
}

interface DraftState {
  key: string | undefined;
  text: string;
  drafts: Draft[];
  inline: Draft[];
  skills: string[];
  command?: PromptCommand;
}

function readDraft(draftKey?: string, editText?: string): DraftState {
  const parked = draftKey ? DRAFTS.get(draftKey) : undefined;
  return {
    key: draftKey,
    text: parked?.text ?? editText ?? '',
    drafts: parked?.drafts ?? [],
    inline: parked?.inline ?? [],
    skills: parked?.skills ?? [],
    command: parked?.command,
  };
}

export function useComposerDraft(draftKey?: string, editText?: string, main?: { focus: () => void; empty?: () => boolean; write?: (text: string, replace: boolean) => void }, floating = false) {
  // An inline history editor parks under its own key too, so what was typed there outlives a click elsewhere and wins over the
  // original message text on the next open
  const [state, setState] = useState<DraftState>(() => readDraft(draftKey, editText));
  let current = state;
  if (state.key !== draftKey) {
    // Switching sessions without unmounting the composer loads the target draft at once and never writes the previous
    // session's text under the new key
    current = readDraft(draftKey, editText);
    setState(current);
  }
  const keyRef = useRef(draftKey);
  keyRef.current = draftKey;
  const editRef = useRef(editText);
  editRef.current = editText;
  const setText = useCallback((next: string | ((cur: string) => string)) => {
    const key = keyRef.current;
    setState(prev => {
      const base = prev.key === key ? prev : readDraft(key, editRef.current);
      const text = typeof next === 'function' ? next(base.text) : next;
      return { ...base, text };
    });
  }, []);
  const setCommand = useCallback((command?: PromptCommand) => {
    const key = keyRef.current;
    setState(prev => {
      const base = prev.key === key ? prev : readDraft(key, editRef.current);
      return base.command === command ? base : { ...base, command };
    });
  }, []);
  const setDrafts = useCallback((next: Draft[] | ((cur: Draft[]) => Draft[])) => {
    const key = keyRef.current;
    setState(prev => {
      const base = prev.key === key ? prev : readDraft(key, editRef.current);
      const drafts = typeof next === 'function' ? next(base.drafts) : next;
      return { ...base, drafts };
    });
  }, []);
  const setInline = useCallback((next: Draft[] | ((cur: Draft[]) => Draft[])) => {
    const key = keyRef.current;
    setState(prev => {
      const base = prev.key === key ? prev : readDraft(key, editRef.current);
      const inline = typeof next === 'function' ? next(base.inline) : next;
      return { ...base, inline };
    });
  }, []);
  const setSkills = useCallback((next: string[] | ((cur: string[]) => string[])) => {
    const key = keyRef.current;
    setState(prev => {
      const base = prev.key === key ? prev : readDraft(key, editRef.current);
      const skills = typeof next === 'function' ? next(base.skills) : next;
      return { ...base, skills };
    });
  }, []);
  useEffect(() => {
    if (!draftKey || state.key !== draftKey) return;
    if (state.text || state.drafts.length || state.inline.length || state.skills.length || state.command) {
      DRAFTS.set(draftKey, {
        text: state.text,
        drafts: state.drafts,
        ...(state.inline.length ? { inline: state.inline } : {}),
        ...(state.skills.length ? { skills: state.skills } : {}),
        ...(state.command ? { command: state.command } : {}),
      });
    } else DRAFTS.delete(draftKey);
  }, [draftKey, state]);
  const isMain = !!main;
  const focus = main?.focus;
  const empty = main?.empty;
  const write = main?.write;
  useEffect(() => {
    if (!isMain || !focus) return;
    const own: Sink = { update: u => setDrafts(u), focus, empty, write, get key() { return keyRef.current; } };
    if (floating && draftKey) {
      windows.set(draftKey, own);
      return () => { if (windows.get(draftKey) === own) windows.delete(draftKey); };
    }
    sink = own;
    for (const u of pending.splice(0)) setDrafts(u);
    if (pendingFocus || (pendingFocusSession && pendingFocusSession === draftKey)) {
      pendingFocus = false;
      pendingFocusSession = undefined;
      focus();
    }
    return () => { if (sink === own) sink = undefined; };
  }, [isMain, floating, focus, empty, write, draftKey, setDrafts]);
  return {
    text: current.text,
    setText,
    drafts: current.drafts,
    setDrafts,
    inline: current.inline,
    setInline,
    skills: current.skills,
    setSkills,
    command: current.command,
    setCommand,
  };
}

// What an inline editor parked under this key, read when its card renders closed
export function parkedDraft(draftKey: string): { text: string; drafts: Draft[]; inline?: Draft[] } | undefined {
  return DRAFTS.get(draftKey);
}

// A history edit that was sent or cancelled leaves nothing parked behind
export function dropDraft(draftKey: string) {
  DRAFTS.delete(draftKey);
}

// The desktop start page starts its empty session over when the agent or project changes: what was typed there moves to the
// new session, before that session's composer mounts and reads it
export function moveDraft(from: string, to: string) {
  const parked = DRAFTS.get(from);
  if (!parked || DRAFTS.has(to)) return;
  DRAFTS.set(to, parked);
  DRAFTS.delete(from);
}

// Short-lived cross-window handoff (pop out / dock back between same-origin desktop WebviewWindows)
// so unsent text and staged quote chips survive detaching or re-docking a side chat.
const HANDOFF_PREFIX = 'acpira:side-draft:';
const HANDOFF_TTL_MS = 60_000;

export function stashDraft(draftKey: string, clear = true) {
  const parked = DRAFTS.get(draftKey);
  if (!parked) return;
  try {
    localStorage.setItem(HANDOFF_PREFIX + draftKey, JSON.stringify({ ...parked, ts: Date.now() }));
  } catch { /* storage unavailable or quota exceeded */ }
  if (clear) DRAFTS.delete(draftKey);
}

export function restoreStashedDraft(draftKey: string) {
  if (DRAFTS.has(draftKey)) return;
  let raw: string | null = null;
  try {
    const key = HANDOFF_PREFIX + draftKey;
    raw = localStorage.getItem(key);
    if (raw !== null) localStorage.removeItem(key);
  } catch { return; }
  if (!raw) return;
  try {
    const parsed = JSON.parse(raw) as Partial<ComposerDraft> & { ts?: number };
    if (typeof parsed.ts === 'number' && Date.now() - parsed.ts > HANDOFF_TTL_MS) return;
    const text = typeof parsed.text === 'string' ? parsed.text : '';
    const drafts = Array.isArray(parsed.drafts) ? parsed.drafts : [];
    const inline = Array.isArray(parsed.inline) ? parsed.inline : [];
    const skills = Array.isArray(parsed.skills) ? parsed.skills.filter((s): s is string => typeof s === 'string') : [];
    const command = parsed.command === 'goal' || parsed.command === 'swarm' ? parsed.command : undefined;
    if (text || drafts.length || inline.length || skills.length || command) {
      DRAFTS.set(draftKey, {
        text,
        drafts,
        ...(inline.length ? { inline } : {}),
        ...(skills.length ? { skills } : {}),
        ...(command ? { command } : {}),
      });
    }
  } catch { /* ignore malformed entry */ }
}
