import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { ArrowDown, ArrowUp, Search, X } from 'lucide-react';
import { hitShortcut, keyHint } from '../keybindings';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { imeKey } from '../ui/ime';
import { StableText } from '../ui/StableText';
import { focusMainComposer } from './useComposerDraft';
import type { SearchLocation, SessionMatch } from '@acpira/shared/protocol';
import type { Turn, ViewEarlier } from '@acpira/shared/transcript';
import type { ShellHandlers } from './shellHandlers';
import { collectTextMatches, matchAt, matchGroups, type MatchPosition } from './chatMatches';
import { scrollRangeIntoView, type SessionLinkTarget } from './linkJump';

const FIND_ALL = 'acpira-find';
const FIND_ACTIVE = 'acpira-find-active';

function paintMatches(ranges: Range[], active?: Range) {
  const registry = (globalThis.CSS as { highlights?: Map<string, unknown> } | undefined)?.highlights;
  const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight;
  if (!registry || !Highlight) return;
  if (ranges.length) {
    // A common character can exceed the engine's call-argument limit.
    const all = new Highlight() as Set<Range>;
    for (const range of ranges) all.add(range);
    registry.set(FIND_ALL, all);
  } else registry.delete(FIND_ALL);
  if (active) registry.set(FIND_ACTIVE, new Highlight(active));
  else registry.delete(FIND_ACTIVE);
}

export { collectTextMatches } from './chatMatches';

export interface ThreadSearchBridge {
  seek: (location?: SearchLocation, ordinal?: number) => void;
  mountAll: () => void;
  setFinding?: (active: boolean) => void;
  releaseFollow: () => void;
}

export function useChatFind(root: RefObject<HTMLElement | null>, sessionId: string | undefined, target: SessionLinkTarget | undefined, enabled: boolean) {
  const searchBridge = useRef<ThreadSearchBridge | undefined>(undefined);
  const [state, setChatFind] = useState<{ seq: number; query?: string; initial?: SearchLocation }>();
  // A palette selection can arrive before its session. Never run it against the previous thread.
  const link = target?.sessionId === sessionId ? target : undefined;
  useEffect(() => {
    if (!link) { setChatFind(cur => cur?.initial ? undefined : cur); return; }
    const initial = link.search;
    setChatFind(initial ? { seq: link.seq, query: initial.text, initial } : undefined);
  }, [link]);
  const openChatFind = useCallback(() => {
    if (!enabled) return;
    const sel = window.getSelection();
    const raw = sel && !sel.isCollapsed && root.current?.contains(sel.anchorNode) ? sel.toString().trim() : '';
    const query = raw && !raw.includes('\n') ? raw : undefined;
    setChatFind(cur => ({ seq: (cur?.seq ?? 0) + 1, query: query ?? cur?.query }));
  }, [enabled, root]);
  const chatFind = state?.initial && state.initial !== link?.search ? undefined : state;
  return { chatFind, setChatFind, openChatFind, searchBridge };
}

export function ChatFind({
  root,
  sessionId,
  turns,
  earlier,
  search,
  initial,
  initialQuery,
  focusSeq,
  bridge,
  onClose,
}: {
  root: RefObject<HTMLElement | null>;
  sessionId?: string;
  turns: readonly Turn[];
  earlier?: ViewEarlier;
  search?: ShellHandlers['findSessions'];
  initial?: SearchLocation;
  initialQuery?: string;
  focusSeq: number;
  bridge: RefObject<ThreadSearchBridge | undefined>;
  onClose: () => void;
}) {
  useLocale();
  const input = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState(initialQuery ?? '');
  const [state, setState] = useState({ index: 0, count: 0, pending: false });
  const view = useRef({ turns, earlier });
  view.current = { turns, earlier };
  const stepRef = useRef<(back: boolean) => void>(undefined);
  const queryRef = useRef(query);
  queryRef.current = query;

  // Opening or pressing ⌘F again adopts any fresh selection text and selects the field
  useLayoutEffect(() => {
    if (initialQuery !== undefined && initialQuery !== queryRef.current) {
      setQuery(initialQuery);
      queryRef.current = initialQuery;
    }
    input.current?.focus();
    input.current?.select();
  }, [focusSeq, initialQuery]);

  useEffect(() => {
    const body = root.current;
    const text = query.trim().replace(/\s+/g, ' ');
    if (!body || !text) {
      setState({ index: 0, count: 0, pending: false });
      return;
    }
    const thread = body.closest<HTMLElement>('[data-thread]');
    const seed = initial?.text === query ? initial : undefined;
    // The preview can start a jump immediately, before the single-session index has answered.
    let saved: SessionMatch['occurrences'] = seed ? [[seed.turn, seed.source, 1]] : [];
    let active: MatchPosition | undefined = seed && { ...seed, ordinal: 0 };
    let pending = !!search && !!sessionId && [...text].length <= 200;
    let live = true;
    let frame = 0;
    const refresh = (scroll: boolean, direction = 0) => {
      const ranges = collectTextMatches(body, text);
      const groups = matchGroups(view.current.turns, view.current.earlier, ranges, saved);
      let hit = matchAt(groups, active ?? 0);
      if (hit && direction) hit = matchAt(groups, hit.index + direction);
      if (hit && (!pending || seed || direction)) active = hit.position;
      paintMatches(ranges, hit?.range);
      setState({ index: hit?.index ?? 0, count: hit?.count ?? 0, pending });
      if (!scroll || !hit) return;
      if (hit.range && thread && (!seed || direction)) {
        bridge.current?.seek();
        bridge.current?.releaseFollow();
        scrollRangeIntoView(thread, hit.range, true);
      } else if (hit.position.turn) {
        const { turn, source, ordinal } = hit.position;
        bridge.current?.seek({ turn, source, text }, ordinal);
      }
    };
    stepRef.current = back => refresh(true, back ? -1 : 1);
    const fallback = () => {
      bridge.current?.setFinding?.(true);
      bridge.current?.mountAll();
    };
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (pending && search && sessionId) {
      timer = setTimeout(() => {
        void search(text, { session: sessionId, inChat: true }).then(reply => {
          if (!live) return;
          pending = false;
          const result = reply.hits.find(h => h.id === sessionId);
          if (result?.occurrences) saved = result.occurrences;
          else if (!reply.filtered || result) fallback();
          refresh(!active);
        });
      }, seed ? 0 : 100);
    } else fallback();
    refresh(!!seed || !pending);
    // Streaming, mounting or recycling must not take the reader back to the first match.
    const observer = new MutationObserver(() => {
      if (!frame) frame = requestAnimationFrame(() => { frame = 0; refresh(false); });
    });
    observer.observe(body, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ['inert'] });
    return () => {
      live = false;
      clearTimeout(timer);
      cancelAnimationFrame(frame);
      observer.disconnect();
      stepRef.current = undefined;
      bridge.current?.seek();
      bridge.current?.setFinding?.(false);
      paintMatches([]);
    };
  }, [root, query, sessionId, bridge, initial, search]);

  const step = useCallback((back: boolean) => stepRef.current?.(back), []);

  const close = useCallback(() => {
    paintMatches([]);
    onClose();
    focusMainComposer();
  }, [onClose]);

  // ⌘G / ⇧⌘G (Ctrl+G / Ctrl+Shift+G or F3 / Shift+F3 elsewhere, or custom findNext / findPrev) steps matches anywhere in the chat
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing || e.defaultPrevented) return;
      if (hitShortcut(e, 'findPrev')) { e.preventDefault(); step(true); }
      else if (hitShortcut(e, 'findNext')) { e.preventDefault(); step(false); }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [step]);

  const count = !query.trim() ? '' : state.count ? `${state.index + 1}/${state.count}` : state.pending ? '…' : t('terminal.noResults');

  return (
    <div data-find data-chat-find role="search" className="absolute top-gap right-pad z-10 flex h-ctl items-center gap-1 rounded-md border border-line-strong bg-bg-1 pr-1 pl-2 shadow-pop">
      <Search strokeWidth={1.5} className="size-icon shrink-0 text-fg-3" />
      <input
        ref={input}
        value={query}
        spellCheck={false}
        placeholder={t('terminal.find')}
        aria-label={t('terminal.find')}
        onChange={e => setQuery(e.target.value)}
        onKeyDown={e => {
          if (imeKey(e.nativeEvent)) return;
          if (e.key === 'Enter') { e.preventDefault(); step(e.shiftKey); }
          else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); close(); }
        }}
        className="w-term-find min-w-0 bg-transparent text-2 text-fg-1 outline-none placeholder:text-fg-3"
      />
      <StableText
        className="shrink-0 text-3 text-fg-3 tabular-nums"
        current="now"
        items={[{ key: 'now', text: count }, { key: 'wide', text: '999/999' }, { key: 'none', text: t('terminal.noResults') }]}
      />
      <IconButton size="sm" title={`${t('terminal.findPrevious')} ${keyHint('Shift+Enter')}`} aria-label={t('terminal.findPrevious')} disabled={!state.count} onClick={() => step(true)}>
        <ArrowUp strokeWidth={1.5} />
      </IconButton>
      <IconButton size="sm" title={`${t('terminal.findNext')} ${keyHint('Enter')}`} aria-label={t('terminal.findNext')} disabled={!state.count} onClick={() => step(false)}>
        <ArrowDown strokeWidth={1.5} />
      </IconButton>
      <IconButton size="sm" title={`${t('common.close')} Esc`} aria-label={t('common.close')} onClick={close}>
        <X strokeWidth={1.5} />
      </IconButton>
    </div>
  );
}
