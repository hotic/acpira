import { useCallback, useContext, useEffect, useMemo, useRef, useState, type ClipboardEvent, type DragEvent, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import type { PluginMentionItem, PluginMentionSource } from '@acpira/shared/plugins';
import type { EditorSelection, FileHit } from '@acpira/shared/protocol';
import type { Attachment, Draft, SlashCommand } from '@acpira/shared/transcript';
import { presentCommand } from '@acpira/shared/commandPresentation';
import { getLocale, t } from '../i18n';
import { callPluginMethod } from '../pluginSlots';
import { usePluginMentions } from '../plugins/pluginSurfaces';
import { BlobUrlContext, OpenSessionContext, OpenToolFileContext } from '../markdown/fileLinks';
import { Lightbox } from '../markdown/Lightbox';
import { isCompletionDismissed, type CompletionDismissReason, type CompletionDismissed } from './Completion';
import { openFor, useTextPeek } from './Attachments';
import { InlineRefPopover } from './InlineRefPopover';
import {
  attachmentToClipboardEntry,
  isDraftShape,
  readInlineClipboard,
  resolveClipboardEntries,
  syncDraftsOf,
  writeInlineClipboard,
  type InlineClipboardEntry,
} from './inlineClipboard';
import { REF_DRAG_MIME, startInlineDrag, startInlineSkillDrag, type ActiveRefDrag } from './inlineDrag';
import {
  DEFAULT_INLINE_PLACEMENT,
  adjacentRef,
  allPromptMarks,
  assignUniqueImageNames,
  draftIdentity,
  draftToken,
  ensureDistinctDraft,
  expandSelectionOverRefs,
  findInlineRefs,
  insertTokenAt,
  isBoundRefToken,
  isPillGuardSpace,
  moveSpanTo,
  padPlainInsert,
  prepareInlinePaste,
  reconcileInlineTokens,
  refLabel,
  removeSpanAt,
  snapCaret,
  upsertDraft,
  type InlineRefSpan,
  type TextSpan,
  type UnifiedMark,
} from './inlineRefs';
import { contextDrafts, selectionDraft, type LiveContext } from './editorContext';
import { sigilLeads } from './slashCommands';
import {
  MentionList,
  matchScopeAlias,
  mentionAt,
  normalizePluginItems,
  useMentionMenu,
  type ActiveDraftOffer,
  type MentionEntry,
  type MentionPersona,
  type MentionScope,
} from './Mention';

export interface RetainedInlineBridge {
  attachments: readonly Attachment[];
  retained: readonly number[];
  onMoveToTray: (attachmentIndex: number) => void;
  onRemove: (attachmentIndex: number) => void;
}

export interface UseComposerMentionsOptions {
  textarea: RefObject<HTMLTextAreaElement | null>;
  fieldRef: RefObject<HTMLDivElement | null>;
  resetKey?: string;
  sessionId?: string;
  cwd: string;
  text: string;
  setText: (value: string) => void;
  drafts: Draft[];
  setDrafts: (next: Draft[] | ((cur: Draft[]) => Draft[])) => void;
  inline: Draft[];
  setInline: (next: Draft[] | ((cur: Draft[]) => Draft[])) => void;
  skills: string[];
  setSkills: (next: string[] | ((cur: string[]) => string[])) => void;
  caret: number;
  setCaret: (offset: number) => void;
  collapsed: boolean;
  dismissed?: CompletionDismissed;
  setDismissed: (at: CompletionDismissed | undefined) => void;
  attachmentsOn: boolean;
  disabled?: boolean;
  commands?: SlashCommand[];
  personas?: MentionPersona[];
  offered?: EditorSelection;
  offeredOn: boolean;
  onConsumeOffered: () => void;
  contexts: LiveContext[];
  contextOn: (c: LiveContext) => boolean;
  onConsumeContext: (c: LiveContext) => void;
  onSearchFiles: (query: string) => Promise<FileHit[]>;
  onNotice: (text: string) => void;
  retainedBridge?: RetainedInlineBridge;
}

function fallbackPluginDraft(source: PluginMentionSource, item: PluginMentionItem, extraText?: string): Draft {
  return {
    kind: 'text',
    name: item.label,
    text: extraText ?? item.preview ?? item.detail ?? item.label,
    context: {
      sourceId: `plugin:${source.plugin}:${source.id}`,
      sourceName: source.pluginName ? `${source.pluginName} · ${source.label}` : source.label,
    },
  };
}

// Manages the root -> drill-down `@` mention picker, inline reference tokens, atomic keyboard navigation,
// tray <-> inline movement, plugin search/resolve RPCs, and the inline chip inspection popover.
export function useComposerMentions(opts: UseComposerMentionsOptions) {
  const {
    textarea, fieldRef, resetKey, sessionId, cwd,
    text, setText, drafts, setDrafts, inline, setInline, skills, setSkills,
    caret, setCaret, collapsed, dismissed, setDismissed,
    attachmentsOn, disabled, commands, personas,
    offered, offeredOn, onConsumeOffered, contexts, contextOn, onConsumeContext,
    onSearchFiles, onNotice, retainedBridge,
  } = opts;

  const pluginSources = usePluginMentions();
  const [scope, setScope] = useState<MentionScope>();
  const [popped, setPopped] = useState<
    | { kind: 'ref'; span: InlineRefSpan<Draft | Attachment>; anchor: HTMLElement }
    | { kind: 'skill'; start: number; end: number; name: string; anchor: HTMLElement }
  >();
  const [hoveredThumb, setHoveredThumb] = useState<{ src: string; label: string; left: number; top: number }>();
  const [lastReset, setLastReset] = useState(resetKey);
  if (resetKey !== lastReset) {
    setLastReset(resetKey);
    setScope(undefined);
    setPopped(undefined);
    setHoveredThumb(undefined);
  }

  // Keep refs to mutable values used inside async plugin resolve callbacks and caret normalization
  const textRef = useRef(text);
  textRef.current = text;
  const caretRef = useRef(caret);
  caretRef.current = caret;
  const prevCaretRef = useRef(caret);
  const draftsRef = useRef(drafts);
  draftsRef.current = drafts;
  const inlineRef = useRef(inline);
  inlineRef.current = inline;

  // Retained attachments from a history edit are matched alongside newly created inline drafts
  const combinedItems = useMemo<(Draft | Attachment)[]>(() => {
    if (!retainedBridge?.retained.length) return inline;
    const kept = retainedBridge.retained.map(i => retainedBridge.attachments[i]).filter((a): a is Attachment => !!a);
    return [...inline, ...kept];
  }, [inline, retainedBridge]);

  const inlineSpans = useMemo(() => findInlineRefs(text, combinedItems), [text, combinedItems]);
  const summons = useMemo(() => personas?.map(x => x.name) ?? [], [personas]);
  const marks = useMemo(() => allPromptMarks(commands ?? [], summons, inlineSpans, text), [commands, summons, inlineSpans, text]);
  const commandSpans = useMemo<TextSpan[]>(() => marks
    .filter(m => m.kind === 'command')
    .map(m => ({ start: m.start, end: m.start + m.name.length + 1 })), [marks]);
  // Both `@ref` pills and `/skill` pills behave as atomic single objects for caret jumping, selection, and deletion
  const atomicSpans = useMemo<TextSpan[]>(() => (
    commandSpans.length
      ? [...inlineSpans, ...commandSpans].sort((a, b) => a.start - b.start)
      : inlineSpans
  ), [inlineSpans, commandSpans]);
  const atomicSpansRef = useRef(atomicSpans);
  atomicSpansRef.current = atomicSpans;

  const span = collapsed ? mentionAt(text, caret) : undefined;
  // Never reopen the `@` picker when the caret sits inside or flush against an already-bound inline pill
  // (e.g. `@img5|` after deleting its trailing space): atomic Backspace / Arrow keys own that span instead.
  const boundAtCaret = !!span && isBoundRefToken(inlineSpans, span.start, caret);
  const mentionOpen = attachmentsOn && !!span && !boundAtCaret && !isCompletionDismissed(dismissed, span) && !disabled;

  const dismissMention = useCallback((reason: CompletionDismissReason) => {
    setScope(undefined);
    if (!span) return;
    setDismissed(reason === 'escape' ? { start: span.start } : { start: span.start, query: span.query });
  }, [span, setDismissed]);

  // Reset scope once the caret leaves the `@` token
  useEffect(() => {
    if (!mentionOpen && scope) setScope(undefined);
  }, [mentionOpen, scope]);

  // Auto-enter scoped mode when the user types `@alias:` at root level
  useEffect(() => {
    if (!mentionOpen || scope || !span || !span.query.includes(':')) return;
    const hit = matchScopeAlias(span.query, pluginSources);
    if (!hit) return;
    setScope(hit.scope);
    const next = `${text.slice(0, span.start + 1)}${hit.rest}${text.slice(caret)}`;
    const nextCaret = span.start + 1 + hit.rest.length;
    setText(next);
    setCaret(nextCaret);
    requestAnimationFrame(() => textarea.current?.setSelectionRange(nextCaret, nextCaret));
  }, [mentionOpen, scope, span, pluginSources, text, caret, setText, setCaret, textarea]);

  // Passive active editor selection & tool contexts offered at the top of `@` so picking one promotes it inline
  const activeOffers = useMemo<ActiveDraftOffer[]>(() => {
    const out: ActiveDraftOffer[] = [];
    if (offered && offeredOn) {
      const draft = selectionDraft(offered, cwd);
      out.push({ id: `editor:${draftIdentity(draft)}`, draft, onConsume: onConsumeOffered });
    }
    for (const c of contexts) {
      if (!contextOn(c)) continue;
      for (const draft of contextDrafts(c.source, c.items)) {
        out.push({ id: `ctx:${c.source.id}:${draftIdentity(draft)}`, draft, detail: c.source.name, onConsume: () => onConsumeContext(c) });
      }
    }
    return out;
  }, [offered, offeredOn, cwd, onConsumeOffered, contexts, contextOn, onConsumeContext]);

  const searchPlugin = useCallback(async (source: PluginMentionSource, query: string): Promise<PluginMentionItem[]> => {
    if (!source.searchMethod) return [];
    const res = await callPluginMethod(source.plugin, source.searchMethod, { source: source.id, query, session: sessionId, cwd });
    return normalizePluginItems(res);
  }, [sessionId, cwd]);

  const menu = useMentionMenu({
    query: mentionOpen ? span.query : undefined,
    scope,
    staged: drafts,
    activeOffers,
    personas,
    pluginSources,
    searchFiles: onSearchFiles,
    searchPlugin,
  });

  const placeCaret = useCallback((pos: number) => {
    prevCaretRef.current = pos;
    setCaret(pos);
    requestAnimationFrame(() => {
      textarea.current?.focus();
      textarea.current?.setSelectionRange(pos, pos);
    });
  }, [setCaret, textarea]);

  const normalizeSelection = useCallback((el: HTMLTextAreaElement): { caret: number; collapsed: boolean } => {
    const start = el.selectionStart;
    const end = el.selectionEnd;
    if (start === end && atomicSpansRef.current.length) {
      const snapped = snapCaret(atomicSpansRef.current, start, prevCaretRef.current);
      if (snapped !== start) {
        el.setSelectionRange(snapped, snapped);
        prevCaretRef.current = snapped;
        return { caret: snapped, collapsed: true };
      }
    }
    prevCaretRef.current = start;
    return { caret: start, collapsed: start === end };
  }, []);

  const insertDraftInline = useCallback((rawDraft: Draft, at: number, replaceEnd = at) => {
    const prevAll = [...inlineRef.current, ...draftsRef.current];
    const draft = ensureDistinctDraft(rawDraft, prevAll);
    const nextInline = upsertDraft(inlineRef.current, draft);
    const nextAll = [...nextInline, ...draftsRef.current];
    const reconciled = reconcileInlineTokens(textRef.current, prevAll, nextAll, [at, replaceEnd]);
    const [adjAt, adjEnd] = reconciled.offsets as [number, number];
    const token = draftToken(draft, nextAll);
    const next = insertTokenAt(reconciled.text, adjAt, token, adjEnd);
    textRef.current = next.text;
    inlineRef.current = nextInline;
    setInline(nextInline);
    setText(next.text);
    setScope(undefined);
    placeCaret(next.caret);
  }, [setInline, setText, placeCaret]);

  // Insert one or more drafts (e.g. pasted/dropped images) sequentially at the current caret without stale-closure races
  const insertDraftsInline = useCallback((rawDrafts: readonly Draft[], atOffset?: number) => {
    if (!rawDrafts.length) return;
    const prevAll = [...inlineRef.current, ...draftsRef.current];
    const distinct = assignUniqueImageNames(rawDrafts, prevAll);
    const el = textarea.current;
    let curInline = inlineRef.current;
    for (const draft of distinct) curInline = upsertDraft(curInline, draft);
    const nextAll = [...curInline, ...draftsRef.current];
    const rawPos = atOffset ?? (el ? el.selectionStart : caretRef.current);
    const rawEnd = atOffset ?? (el ? el.selectionEnd : rawPos);
    const reconciled = reconcileInlineTokens(textRef.current, prevAll, nextAll, [rawPos, rawEnd]);
    let curText = reconciled.text;
    let [pos, replaceEnd] = reconciled.offsets as [number, number];
    for (const draft of distinct) {
      const next = insertTokenAt(curText, pos, draftToken(draft, nextAll), replaceEnd);
      curText = next.text;
      pos = next.caret;
      replaceEnd = next.caret;
    }
    textRef.current = curText;
    inlineRef.current = curInline;
    setInline(curInline);
    setText(curText);
    setScope(undefined);
    placeCaret(pos);
  }, [textarea, setInline, setText, placeCaret]);

  const stageSkill = useCallback((name: string) => {
    setSkills(cur => (cur.includes(name) ? cur : [...cur, name]));
  }, [setSkills]);

  const summon = useCallback((name: string, at: number, cut = 0) => {
    const cur = textRef.current;
    const before = cur.slice(0, at);
    const lead = before && !/\s$/.test(before) ? ' ' : '';
    const token = `${lead}@${name} `;
    const next = before + token + cur.slice(at + cut);
    setText(next);
    setScope(undefined);
    placeCaret(at + token.length);
  }, [setText, placeCaret]);

  const stripMentionToken = useCallback((at: number, end: number) => {
    const cur = textRef.current;
    setText(cur.slice(0, at) + cur.slice(end));
    setScope(undefined);
    placeCaret(at);
  }, [setText, placeCaret]);

  const resolvePluginDraft = useCallback(async (source: PluginMentionSource, item: PluginMentionItem): Promise<Draft> => {
    if (item.draft) return item.draft;
    if (!source.resolveMethod) return fallbackPluginDraft(source, item);
    const res = await callPluginMethod(source.plugin, source.resolveMethod, { source: source.id, id: item.id, session: sessionId, cwd });
    if (isDraftShape(res)) return res;
    if (res && typeof res === 'object') {
      const obj = res as Record<string, unknown>;
      if (isDraftShape(obj.draft)) return obj.draft;
      if (typeof obj.text === 'string') return fallbackPluginDraft(source, item, obj.text);
    }
    return fallbackPluginDraft(source, item);
  }, [sessionId, cwd]);

  const pickEntry = useCallback((entry: MentionEntry, toTray: boolean) => {
    if (!span) return;
    if (entry.kind === 'source') {
      setScope(entry.scope);
      const next = text.slice(0, span.start + 1) + text.slice(caret);
      setText(next);
      placeCaret(span.start + 1);
      return;
    }
    if (entry.kind === 'persona') {
      summon(entry.persona.name, span.start, caret - span.start);
      return;
    }
    if (entry.kind === 'staged') {
      if (toTray) {
        stripMentionToken(span.start, caret);
        return;
      }
      setDrafts(cur => cur.filter((_, i) => i !== entry.index));
      insertDraftInline(entry.draft, span.start, caret);
      return;
    }
    if (entry.kind === 'active') {
      entry.offer.onConsume();
      if (toTray) {
        stripMentionToken(span.start, caret);
        setDrafts(cur => upsertDraft(cur, entry.offer.draft));
      } else {
        insertDraftInline(entry.offer.draft, span.start, caret);
      }
      return;
    }
    if (entry.kind === 'file') {
      const draft: Draft = { kind: 'file', uri: entry.hit.uri, name: entry.hit.path };
      if (toTray) {
        stripMentionToken(span.start, caret);
        setDrafts(cur => upsertDraft(cur, draft));
      } else {
        insertDraftInline(draft, span.start, caret);
      }
      return;
    }
    if (entry.kind === 'pluginItem') {
      const start = span.start;
      const end = caret;
      const snapshot = text;
      const apply = (draft: Draft) => {
        // Ignore stale resolution if the user edited away the mention while waiting
        if (textRef.current !== snapshot) return;
        if (toTray) {
          stripMentionToken(start, end);
          setDrafts(cur => upsertDraft(cur, draft));
        } else {
          insertDraftInline(draft, start, end);
        }
      };
      if (entry.item.draft || !entry.source.resolveMethod) {
        apply(entry.item.draft ?? fallbackPluginDraft(entry.source, entry.item));
        return;
      }
      void resolvePluginDraft(entry.source, entry.item).then(apply, err => {
        onNotice(t('mention.resolveFailed', { name: entry.item.label, error: err instanceof Error ? err.message : String(err) }));
      });
    }
  }, [span, text, caret, setText, setDrafts, placeCaret, summon, stripMentionToken, insertDraftInline, resolvePluginDraft, onNotice]);

  // Top tray -> inline (click ↓ button or drag into text)
  const moveTrayToInline = useCallback((index: number, atOffset?: number) => {
    const target = drafts[index];
    if (!target) return;
    setDrafts(cur => cur.filter((_, i) => i !== index));
    const el = textarea.current;
    const offset = atOffset ?? (el ? el.selectionStart : caretRef.current);
    insertDraftInline(target, offset, offset);
  }, [drafts, setDrafts, textarea, insertDraftInline]);

  const moveTraySkillToInline = useCallback((index: number, atOffset?: number) => {
    const name = skills[index];
    if (!name) return;
    setSkills(cur => cur.filter((_, i) => i !== index));
    const el = textarea.current;
    const offset = atOffset ?? (el ? el.selectionStart : caretRef.current);
    const next = insertTokenAt(textRef.current, offset, `/${name}`, offset);
    setText(next.text);
    setScope(undefined);
    placeCaret(next.caret);
  }, [skills, setSkills, textarea, setText, placeCaret]);

  // Inline -> top tray (drag upward onto tray, popover ↑ Move to tray, or Opt+↑)
  const moveInlineToTray = useCallback((target: { start: number; end: number; token: string }, item: Draft | Attachment, itemIndex?: number) => {
    const next = removeSpanAt(textRef.current, target.start, target.end);
    setText(next.text);
    placeCaret(next.caret);
    if (itemIndex !== undefined && itemIndex >= inline.length && retainedBridge) {
      const attIndex = retainedBridge.retained[itemIndex - inline.length];
      if (attIndex !== undefined) retainedBridge.onMoveToTray(attIndex);
      return;
    }
    if (isDraftShape(item)) {
      setDrafts(cur => upsertDraft(cur, item));
    }
  }, [setText, placeCaret, inline.length, retainedBridge, setDrafts]);

  const moveInlineSkillToTray = useCallback((target: { start: number; end: number }, name: string) => {
    const next = removeSpanAt(textRef.current, target.start, target.end);
    setText(next.text);
    placeCaret(next.caret);
    stageSkill(name);
  }, [setText, placeCaret, stageSkill]);

  const removeInlineSpan = useCallback((target: { start: number; end: number }, itemIndex?: number) => {
    const next = removeSpanAt(textRef.current, target.start, target.end);
    setText(next.text);
    placeCaret(next.caret);
    if (itemIndex !== undefined && itemIndex >= inline.length && retainedBridge) {
      const attIndex = retainedBridge.retained[itemIndex - inline.length];
      if (attIndex !== undefined) retainedBridge.onRemove(attIndex);
    }
  }, [setText, placeCaret, inline.length, retainedBridge]);

  const onRefDrop = useCallback((drag: ActiveRefDrag, offset: number) => {
    if (drag.from === 'tray') {
      moveTrayToInline(drag.index, offset);
      return;
    }
    if (drag.from === 'traySkill') {
      moveTraySkillToInline(drag.index, offset);
      return;
    }
    const moved = moveSpanTo(textRef.current, drag.span, offset);
    setText(moved.text);
    placeCaret(moved.caret);
  }, [moveTrayToInline, moveTraySkillToInline, setText, placeCaret]);

  const onDropFromInline = useCallback((target: { start: number; end: number; token: string }, draft?: Draft) => {
    const match = inlineSpans.find(s => s.start === target.start && s.end === target.end);
    const item = match?.item ?? draft;
    if (item) moveInlineToTray(target, item, match?.index);
  }, [inlineSpans, moveInlineToTray]);

  const onDropSkillFromInline = useCallback((target: { start: number; end: number; token: string }, name: string) => {
    moveInlineSkillToTray(target, name);
  }, [moveInlineSkillToTray]);

  // Native-undo-friendly atomic deletion of an inline pill range (collapsing redundant double/leading spaces
  // while preserving a leading space after prose like `3. ` when deleting at end of line)
  const deleteRangeWithUndo = useCallback((rawStart: number, rawEnd: number, removedSpans: readonly InlineRefSpan<Draft | Attachment>[]) => {
    const cur = textRef.current;
    let start = rawStart;
    let end = rawEnd;
    if (start > 0 && cur[start - 1] === ' ' && cur[end] === ' ') end += 1;
    else if ((start === 0 || cur[start - 1] === '\n') && cur[end] === ' ') end += 1;
    const notifyRetained = () => {
      if (!retainedBridge) return;
      for (const s of removedSpans) {
        if (s.index >= inline.length) {
          const attIndex = retainedBridge.retained[s.index - inline.length];
          if (attIndex !== undefined) retainedBridge.onRemove(attIndex);
        }
      }
    };
    const el = textarea.current;
    if (el) {
      el.focus();
      el.setSelectionRange(start, end);
      if (document.execCommand('delete')) {
        prevCaretRef.current = start;
        setCaret(start);
        notifyRetained();
        return;
      }
    }
    const next = cur.slice(0, start) + cur.slice(end);
    setText(next);
    placeCaret(start);
    notifyRetained();
  }, [textarea, inline.length, retainedBridge, setCaret, setText, placeCaret]);

  const deleteSpanWithUndo = useCallback((hit: TextSpan) => {
    const matchedRefs = inlineSpans.filter(s => s.start >= hit.start && s.end <= hit.end);
    deleteRangeWithUndo(hit.start, hit.end, matchedRefs);
  }, [inlineSpans, deleteRangeWithUndo]);

  const handleKeyDown = useCallback((e: KeyboardEvent<HTMLTextAreaElement>): boolean => {
    if (mentionOpen) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); menu.move(e.key === 'ArrowDown' ? 1 : -1); return true; }
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); dismissMention('escape'); return true; }
      if (e.key === 'Backspace' && scope && span!.query === '') {
        e.preventDefault();
        setScope(undefined);
        return true;
      }
      const entry = menu.entries[menu.active];
      if (e.key === 'Tab') {
        if (!menu.ready) { e.preventDefault(); return true; }
        if (entry) { e.preventDefault(); pickEntry(entry, DEFAULT_INLINE_PLACEMENT.mention === 'tray'); return true; }
      }
      if (e.key === 'Enter') {
        const defaultToTray = DEFAULT_INLINE_PLACEMENT.mention === 'tray';
        if (e.shiftKey) {
          if (entry && (entry.kind === 'file' || entry.kind === 'pluginItem' || entry.kind === 'active')) {
            e.preventDefault();
            pickEntry(entry, !defaultToTray);
            return true;
          }
          return false;
        }
        if (!menu.ready) { e.preventDefault(); return true; }
        if (entry) { e.preventDefault(); pickEntry(entry, defaultToTray); return true; }
      }
      return false;
    }

    const el = e.currentTarget;
    const start = el.selectionStart;
    const end = el.selectionEnd;

    // Opt+Up pops the touching inline reference or `/skill` pill up into the top tray
    if (e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey && e.key === 'ArrowUp') {
      const hit = adjacentRef(inlineSpans, start, end, 'touching');
      if (hit) {
        e.preventDefault();
        moveInlineToTray(hit, hit.item, hit.index);
        return true;
      }
      const cmdMark = marks.find(m => {
        if (m.kind !== 'command') return false;
        const mEnd = m.start + m.name.length + 1;
        return start === end ? start >= m.start && start <= mEnd : end > m.start && start < mEnd;
      });
      if (cmdMark) {
        e.preventDefault();
        moveInlineSkillToTray({ start: cmdMark.start, end: cmdMark.start + cmdMark.name.length + 1 }, cmdMark.name);
        return true;
      }
    }
    if (!atomicSpans.length) return false;

    const noMods = !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey;
    const altOnly = e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey;
    const shiftOnly = e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey;

    // Atomic deletion for both `@ref` and `/skill` pills: never split a pill or expose raw `@img` text
    if ((noMods || altOnly) && e.key === 'Backspace') {
      if (start !== end) {
        const expanded = expandSelectionOverRefs(atomicSpans, start, end);
        if (expanded.spans.length && (expanded.start !== start || expanded.end !== end)) {
          e.preventDefault();
          const refs = inlineSpans.filter(s => s.end > expanded.start && s.start < expanded.end);
          deleteRangeWithUndo(expanded.start, expanded.end, refs);
          return true;
        }
        return false;
      }
      const hit = adjacentRef(atomicSpans, start, end, 'before');
      if (hit) { e.preventDefault(); deleteSpanWithUndo(hit); return true; }
      // Keep a sole separating space / newline before an atomic pill (`together |@img1` or `line1\n|@img1`) from fusing onto it
      if (noMods && start > 0 && atomicSpans.some(s => s.start === start)) {
        if (text[start - 1] === '\n' && !sigilLeads(text, start - 1)) {
          e.preventDefault();
          el.setSelectionRange(start - 1, start);
          if (!document.execCommand('insertText', false, ' ')) {
            setText(`${text.slice(0, start - 1)} ${text.slice(start)}`);
          }
          el.setSelectionRange(start - 1, start - 1);
          prevCaretRef.current = start - 1;
          setCaret(start - 1);
          return true;
        }
        if (isPillGuardSpace(text, atomicSpans, inlineSpans, start - 1)) {
          e.preventDefault();
          el.setSelectionRange(start - 1, start - 1);
          prevCaretRef.current = start - 1;
          setCaret(start - 1);
          return true;
        }
      }
      if (altOnly && start > 0 && text[start - 1] === ' ') {
        const prevHit = adjacentRef(atomicSpans, start - 1, start - 1, 'before');
        if (prevHit) {
          e.preventDefault();
          const refs = inlineSpans.filter(s => s.start >= prevHit.start && s.end <= start);
          deleteRangeWithUndo(prevHit.start, start, refs);
          return true;
        }
      }
      return false;
    }
    if (noMods && e.key === 'Delete') {
      if (start !== end) {
        const expanded = expandSelectionOverRefs(atomicSpans, start, end);
        if (expanded.spans.length && (expanded.start !== start || expanded.end !== end)) {
          e.preventDefault();
          const refs = inlineSpans.filter(s => s.end > expanded.start && s.start < expanded.end);
          deleteRangeWithUndo(expanded.start, expanded.end, refs);
          return true;
        }
        return false;
      }
      const hit = adjacentRef(atomicSpans, start, end, 'after');
      if (hit) { e.preventDefault(); deleteSpanWithUndo(hit); return true; }
      // Step over a sole separating space before/after a pill rather than fusing surrounding text onto the pill
      if (isPillGuardSpace(text, atomicSpans, inlineSpans, start)) {
        e.preventDefault();
        el.setSelectionRange(start + 1, start + 1);
        prevCaretRef.current = start + 1;
        setCaret(start + 1);
        return true;
      }
      return false;
    }

    // Atomic horizontal caret movement across `@ref` and `/skill` pills (plain arrows and Opt+Arrow word jumps)
    if ((noMods || altOnly) && start === end) {
      if (e.key === 'ArrowLeft') {
        const hit = adjacentRef(atomicSpans, start, end, 'before');
        if (hit) {
          e.preventDefault();
          el.setSelectionRange(hit.start, hit.start);
          prevCaretRef.current = hit.start;
          setCaret(hit.start);
          return true;
        }
      } else if (e.key === 'ArrowRight') {
        const hit = adjacentRef(atomicSpans, start, end, 'after');
        if (hit) {
          e.preventDefault();
          el.setSelectionRange(hit.end, hit.end);
          prevCaretRef.current = hit.end;
          setCaret(hit.end);
          return true;
        }
      }
    }

    // Atomic Shift+Arrow selection expansion so selection boundaries never land inside a pill
    if (shiftOnly && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      const dir = start === end ? (e.key === 'ArrowLeft' ? 'backward' : 'forward') : (el.selectionDirection === 'backward' ? 'backward' : 'forward');
      const focus = dir === 'backward' ? start : end;
      const anchor = dir === 'backward' ? end : start;
      const hit = e.key === 'ArrowLeft'
        ? atomicSpans.find(s => focus > s.start && focus <= s.end)
        : atomicSpans.find(s => focus >= s.start && focus < s.end);
      if (hit) {
        e.preventDefault();
        const nextFocus = e.key === 'ArrowLeft' ? hit.start : hit.end;
        const lo = Math.min(anchor, nextFocus);
        const hi = Math.max(anchor, nextFocus);
        el.setSelectionRange(lo, hi, nextFocus < anchor ? 'backward' : 'forward');
        prevCaretRef.current = lo;
        setCaret(lo);
        return true;
      }
    }

    // Guard against typing a printable character flush before ANY atomic pill (`|@img1` + `a` -> `a| @img1`) or
    // flush after a bare `@ref` pill (`@img1|` + `a` -> `@img1 a`). Right-side stays scoped to `inlineSpans` (not
    // `/skill`) so typing a longer command like `/review-security` from scratch stays uninterrupted.
    if (start === end && !e.metaKey && !e.ctrlKey && !e.altKey && e.key.length === 1) {
      const padded = padPlainInsert(atomicSpans, inlineSpans, e.key, start, end);
      if (padded) {
        e.preventDefault();
        const nextPos = start + padded.caretDelta;
        if (!document.execCommand('insertText', false, padded.text)) {
          const next = text.slice(0, start) + padded.text + text.slice(end);
          setText(next);
          placeCaret(nextPos);
        } else {
          el.setSelectionRange(nextPos, nextPos);
          prevCaretRef.current = nextPos;
          setCaret(nextPos);
        }
        return true;
      }
    }

    return false;
  }, [mentionOpen, menu, span, scope, dismissMention, pickEntry, inlineSpans, atomicSpans, marks, text, moveInlineToTray, moveInlineSkillToTray, deleteRangeWithUndo, deleteSpanWithUndo, setCaret, setText, placeCaret]);

  // Click-to-inspect popover + hover image thumbnail + Lightbox / TextPeek for inline pills inside the composer
  const [lightbox, setLightbox] = useState<{ src: string; name?: string; mimeType?: string }>();
  const peek = useTextPeek();
  const openFile = useContext(OpenToolFileContext);
  const openSession = useContext(OpenSessionContext);
  const blobUrl = useContext(BlobUrlContext);

  // Close popover if text edited away its span
  const activePoppedRef = popped?.kind === 'ref'
    ? inlineSpans.find(s => s.start === popped.span.start && s.end === popped.span.end && s.token === popped.span.token)
    : undefined;
  const activePoppedSkill = popped?.kind === 'skill'
    ? marks.find(m => m.kind === 'command' && m.start === popped.start && m.name === popped.name)
    : undefined;
  const poppedSkillInfo = useMemo(() => {
    if (!activePoppedSkill) return undefined;
    const cmd = commands?.find(c => c.name === activePoppedSkill.name);
    return {
      name: activePoppedSkill.name,
      description: cmd ? presentCommand(cmd, getLocale()).description || undefined : undefined,
      start: activePoppedSkill.start,
      end: activePoppedSkill.start + activePoppedSkill.name.length + 1,
    };
  }, [activePoppedSkill, commands]);

  const refThumb = useCallback((mark: UnifiedMark): string | undefined => {
    if (mark.kind !== 'reference') return undefined;
    const hit = inlineSpans.find(s => s.start === mark.start && s.token === mark.token);
    if (!hit || hit.item.kind !== 'image') return undefined;
    return 'data' in hit.item
      ? `data:${hit.item.mimeType};base64,${hit.item.data}`
      : (hit.item.blob && blobUrl ? blobUrl(hit.item.blob) : undefined);
  }, [inlineSpans, blobUrl]);

  const onRefHover = useCallback((mark: UnifiedMark | undefined, anchor?: HTMLElement) => {
    if (!mark || !anchor || mark.kind !== 'reference') {
      setHoveredThumb(undefined);
      return;
    }
    const hit = inlineSpans.find(s => s.start === mark.start && s.token === mark.token);
    if (!hit || hit.item.kind !== 'image') {
      setHoveredThumb(undefined);
      return;
    }
    const src = 'data' in hit.item
      ? `data:${hit.item.mimeType};base64,${hit.item.data}`
      : (hit.item.blob && blobUrl ? blobUrl(hit.item.blob) : undefined);
    if (!src) {
      setHoveredThumb(undefined);
      return;
    }
    const rect = anchor.getBoundingClientRect();
    setHoveredThumb({ src, label: refLabel(hit.item), left: rect.left, top: rect.top - 6 });
  }, [inlineSpans, blobUrl]);

  const onRefClick = useCallback((mark: UnifiedMark, anchor: HTMLElement) => {
    setHoveredThumb(undefined);
    if (mark.kind === 'command') {
      const end = mark.start + mark.name.length + 1;
      setPopped(cur => (cur?.kind === 'skill' && cur.start === mark.start && cur.name === mark.name
        ? undefined
        : { kind: 'skill', start: mark.start, end, name: mark.name, anchor }));
      return;
    }
    const hit = inlineSpans.find(s => s.start === mark.start && s.token === mark.token);
    if (!hit) return;
    setPopped(cur => (cur?.kind === 'ref' && cur.span.start === hit.start && cur.span.end === hit.end
      ? undefined
      : { kind: 'ref', span: hit, anchor }));
  }, [inlineSpans]);

  const onRefDragStart = useCallback((mark: UnifiedMark, e: DragEvent<HTMLElement>) => {
    setPopped(undefined);
    setHoveredThumb(undefined);
    if (mark.kind === 'command') {
      const end = mark.start + mark.name.length + 1;
      const token = `/${mark.name}`;
      startInlineSkillDrag({ start: mark.start, end, token }, mark.name);
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData(REF_DRAG_MIME, JSON.stringify({ from: 'inlineSkill', start: mark.start, end, name: mark.name }));
      e.dataTransfer.setData('text/plain', token);
      return;
    }
    const hit = inlineSpans.find(s => s.start === mark.start && s.token === mark.token);
    if (!hit) return;
    startInlineDrag({ start: hit.start, end: hit.end, token: hit.token }, isDraftShape(hit.item) ? hit.item : undefined);
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData(REF_DRAG_MIME, JSON.stringify({ from: 'inline', start: hit.start, end: hit.end }));
    e.dataTransfer.setData('text/plain', hit.token);
  }, [inlineSpans]);

  const openPoppedSource = useMemo(() => {
    if (!activePoppedRef) return undefined;
    const item = activePoppedRef.item;
    if (item.kind === 'image') {
      const src = 'data' in item ? `data:${item.mimeType};base64,${item.data}` : (item.blob && blobUrl ? blobUrl(item.blob) : undefined);
      return src ? () => setLightbox({ src, name: item.name, mimeType: item.mimeType }) : undefined;
    }
    if (item.kind === 'quote') {
      return () => peek.open(t('mention.quoteLabel'), item.text, item.comment);
    }
    return openFor(item, { blobUrl, openFile, openSession, peek });
  }, [activePoppedRef, blobUrl, openFile, openSession, peek]);

  const overlays: ReactNode = (
    <>
      {mentionOpen && (
        <MentionList
          anchor={fieldRef}
          ignoreOutside={textarea}
          entries={menu.entries}
          scope={scope}
          hasPluginSources={pluginSources.length > 0}
          active={menu.active}
          empty={span!.query.length > 0}
          loading={menu.loading}
          onExitScope={() => setScope(undefined)}
          onHover={menu.setActive}
          onPick={(entry, shift) => pickEntry(entry, DEFAULT_INLINE_PLACEMENT.mention === 'tray' ? !shift : shift)}
          onDismiss={dismissMention}
        />
      )}
      {hoveredThumb && !popped && typeof document !== 'undefined' && createPortal(
        <div
          aria-hidden="true"
          className="pointer-events-none fixed z-40 overflow-hidden rounded-md border border-line bg-bg-1 p-1 shadow-pop"
          style={{ left: hoveredThumb.left, top: hoveredThumb.top, transform: 'translateY(-100%)' }}
        >
          <img src={hoveredThumb.src} alt="" className="block max-h-pop-sm max-w-48 rounded-sm object-contain" />
        </div>,
        document.body,
      )}
      {activePoppedRef && (
        <InlineRefPopover
          anchor={popped!.anchor}
          item={activePoppedRef.item}
          blobUrl={blobUrl}
          open
          onOpenChange={open => { if (!open) setPopped(undefined); }}
          onOpenSource={openPoppedSource}
          onMoveToTray={() => { setPopped(undefined); moveInlineToTray(activePoppedRef, activePoppedRef.item, activePoppedRef.index); }}
          onRemove={() => { setPopped(undefined); removeInlineSpan(activePoppedRef, activePoppedRef.index); }}
        />
      )}
      {poppedSkillInfo && (
        <InlineRefPopover
          anchor={popped!.anchor}
          skill={poppedSkillInfo}
          open
          onOpenChange={open => { if (!open) setPopped(undefined); }}
          onMoveToTray={() => { setPopped(undefined); moveInlineSkillToTray(poppedSkillInfo, poppedSkillInfo.name); }}
          onRemove={() => { setPopped(undefined); removeInlineSpan(poppedSkillInfo); }}
        />
      )}
      {lightbox && <Lightbox {...lightbox} onClose={() => setLightbox(undefined)} />}
      {peek.card}
    </>
  );

  // Structured copy/cut/paste so inline files, images, selections, quotes, and plugin refs survive across composers & sent messages
  const copyOrCut = useCallback((e: ClipboardEvent<HTMLTextAreaElement>, isCut: boolean) => {
    const el = e.currentTarget;
    const rawStart = el.selectionStart;
    const rawEnd = el.selectionEnd;
    if (rawStart === rawEnd) return;
    const expanded = expandSelectionOverRefs(atomicSpans, rawStart, rawEnd);
    const lo = expanded.start;
    const hi = expanded.end;
    const copied = textRef.current.slice(lo, hi);
    const refsInSlice = inlineSpans.filter(s => s.start >= lo && s.end <= hi);
    const seen = new Set<string>();
    const entries: InlineClipboardEntry[] = [];
    for (const s of refsInSlice) {
      const id = draftIdentity(s.item);
      if (seen.has(id)) continue;
      seen.add(id);
      const entry = attachmentToClipboardEntry(s.item, blobUrl);
      if (entry) entries.push(entry);
    }
    if (entries.length) {
      e.preventDefault();
      writeInlineClipboard(e.clipboardData, copied, entries);
      if (isCut) deleteRangeWithUndo(lo, hi, refsInSlice);
      return;
    }
    if (lo !== rawStart || hi !== rawEnd) {
      e.preventDefault();
      e.clipboardData.setData('text/plain', copied);
      if (isCut) deleteRangeWithUndo(lo, hi, []);
    }
  }, [atomicSpans, inlineSpans, blobUrl, deleteRangeWithUndo]);

  const onCopy = useCallback((e: ClipboardEvent<HTMLTextAreaElement>) => copyOrCut(e, false), [copyOrCut]);
  const onCut = useCallback((e: ClipboardEvent<HTMLTextAreaElement>) => copyOrCut(e, true), [copyOrCut]);

  const pasteInline = useCallback((
    dt: DataTransfer | null,
    onAsync?: { start: () => void; finish: () => void; isLive: () => boolean },
  ): boolean => {
    if (!attachmentsOn || disabled) return false;
    const payload = readInlineClipboard(dt);
    if (!payload || !payload.entries.length) return false;
    const el = textarea.current;
    const selStart = el ? el.selectionStart : caretRef.current;
    const selEnd = el ? el.selectionEnd : selStart;
    const apply = (resolved: Draft[], atStart: number, atEnd: number) => {
      if (!resolved.length) return;
      const next = prepareInlinePaste(textRef.current, inlineRef.current, draftsRef.current, payload.plain, resolved, atStart, atEnd);
      textRef.current = next.text;
      inlineRef.current = next.inline;
      setInline(next.inline);
      setText(next.text);
      setScope(undefined);
      placeCaret(next.caret);
    };
    const sync = syncDraftsOf(payload.entries);
    if (sync) {
      apply(sync, selStart, selEnd);
      return true;
    }
    onAsync?.start();
    void resolveClipboardEntries(payload.entries).then(
      resolved => {
        if (onAsync && !onAsync.isLive()) return;
        const curEl = textarea.current;
        const atStart = curEl ? curEl.selectionStart : selStart;
        const atEnd = curEl ? curEl.selectionEnd : selEnd;
        apply(resolved, atStart, atEnd);
      },
      () => {},
    ).finally(() => onAsync?.finish());
    return true;
  }, [attachmentsOn, disabled, textarea, setInline, setText, placeCaret]);

  const padPlainPaste = useCallback((pasted: string): { text: string; caret: number } | undefined => {
    const el = textarea.current;
    if (!el || !atomicSpans.length) return undefined;
    const padded = padPlainInsert(atomicSpans, inlineSpans, pasted, el.selectionStart, el.selectionEnd);
    if (!padded) return undefined;
    return { text: padded.text, caret: el.selectionStart + padded.caretDelta };
  }, [textarea, atomicSpans, inlineSpans]);

  return {
    marks,
    inlineSpans,
    commandSpans,
    mentionOpen,
    overlays,
    handleKeyDown,
    normalizeSelection,
    onCopy,
    onCut,
    pasteInline,
    padPlainPaste,
    insertDraftsInline,
    moveTrayToInline,
    moveTraySkillToInline,
    onDropFromInline,
    onDropSkillFromInline,
    refThumb,
    onRefHover,
    onRefClick,
    onRefDragStart,
    onRefDrop,
    resetScope: () => { setScope(undefined); setPopped(undefined); setHoveredThumb(undefined); },
  };
}
