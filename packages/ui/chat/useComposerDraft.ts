import { useEffect, useState } from 'react';
import type { Draft } from '@acpira/shared/transcript';

// Unsent drafts by session id. Each session has its own composer state: switching away parks what was typed / pasted here, switching back
// restores it, and a draft never leaks into another session's field. Webview memory only — a window reload starts clean
const DRAFTS = new Map<string, { text: string; drafts: Draft[] }>();

type Update = (drafts: Draft[]) => Draft[];
interface Sink { update: (u: Update) => void; focus: () => void; empty?: () => boolean; write?: (text: string, replace: boolean) => void; key?: string }

// The main composer (never an inline history / queue editor) also takes drafts from outside it: the editor's "Add to chat" and quotes
// picked in the transcript. Updates made while no main composer is mounted wait for the next one
let sink: Sink | undefined;
const pending: Update[] = [];
let pendingFocus = false;

export function updateMainComposer(update: Update, focus = false) {
  if (!sink) { pending.push(update); if (focus) pendingFocus = true; return; }
  sink.update(update);
  if (focus) sink.focus();
}

export function focusMainComposer() {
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
    if (sink?.key === session) {
      if (text || replace) sink.write?.(text, replace);
      if (applyAttachments) sink.update(cur => (replace ? [...attachments!] : [...cur, ...attachments!]));
      return;
    }
    const prev = DRAFTS.get(session);
    const nextText = replace ? text : `${prev?.text ?? ''}${text}`;
    const nextDrafts = applyAttachments
      ? (replace ? [...attachments!] : [...(prev?.drafts ?? []), ...attachments!])
      : (prev?.drafts ?? []);
    if (nextText || nextDrafts.length) DRAFTS.set(session, { text: nextText, drafts: nextDrafts });
    else DRAFTS.delete(session);
    return;
  }
  if (!document.hasFocus()) return;
  if (text || replace) sink?.write?.(text, replace);
  if (applyAttachments) sink?.update(cur => (replace ? [...attachments!] : [...cur, ...attachments!]));
}

// A draft command's text that came back after its composer went (the user switched sessions): parked as that
// session's draft, so it is there on the way back
export function parkDraftText(draftKey: string, text: string) {
  DRAFTS.set(draftKey, { text, drafts: DRAFTS.get(draftKey)?.drafts ?? [] });
}

export function useComposerDraft(draftKey?: string, editText?: string, main?: { focus: () => void; empty?: () => boolean; write?: (text: string, replace: boolean) => void }) {
  const parked = draftKey ? DRAFTS.get(draftKey) : undefined;
  // An inline history editor parks under its own key too, so what was typed there outlives a click elsewhere and wins over the
  // original message text on the next open
  const [text, setText] = useState(parked?.text ?? editText ?? '');
  const [drafts, setDrafts] = useState<Draft[]>(parked?.drafts ?? []);
  useEffect(() => {
    if (!draftKey) return;
    if (text || drafts.length) DRAFTS.set(draftKey, { text, drafts }); else DRAFTS.delete(draftKey);
  }, [draftKey, text, drafts]);
  const isMain = !!main;
  const focus = main?.focus;
  const empty = main?.empty;
  const write = main?.write;
  useEffect(() => {
    if (!isMain || !focus) return;
    const own: Sink = { update: u => setDrafts(u), focus, empty, write, key: draftKey };
    sink = own;
    for (const u of pending.splice(0)) setDrafts(u);
    if (pendingFocus) { pendingFocus = false; focus(); }
    return () => { if (sink === own) sink = undefined; };
  }, [isMain, focus, empty, write, draftKey]);
  return { text, setText, drafts, setDrafts };
}

// What an inline editor parked under this key, read when its card renders closed
export function parkedDraft(draftKey: string): { text: string; drafts: Draft[] } | undefined {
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
