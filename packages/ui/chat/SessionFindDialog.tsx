import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Search, SlidersHorizontal, X } from 'lucide-react';
import type { SessionFindOptions, SessionMatch } from '@acpira/shared/protocol';
import type { AgentInfo, SessionCategories, SessionSummary } from '@acpira/shared/transcript';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { Dialog } from '../ui/Dialog';
import { Row } from '../ui/Row';
import { imeKey } from '../ui/ime';
import { isChatFolder, projectOf } from './sessionTree';
import { fmtTime, startOfDay } from './sessionTime';
import { markParts, matchesTitle, searchTerms } from './sessionSearch';
import { filterGroups, SessionFindFilters, SessionFindTags, type FindFilters } from './SessionFindFilters';
import type { ShellHandlers } from './shellHandlers';

export type SessionFindDraft = { query: string; filters: FindFilters };
type Props = {
  sessions: SessionSummary[];
  agents: AgentInfo[];
  activeId?: string;
  cwd?: string;
  categories?: SessionCategories;
  chats?: string;
  initial?: SessionFindDraft;
  search?: ShellHandlers['findSessions'];
  onSelect: (id: string) => void;
  onClose: (draft: SessionFindDraft) => void;
};

type Result = { session: SessionSummary; hit?: SessionMatch };
type Answer = { request: { text: string; options: SessionFindOptions }; hits: SessionMatch[]; filtered?: boolean };

function Marked({ text, terms, exact }: { text: string; terms: string[]; exact?: boolean }) {
  return <>{markParts(text, terms, exact).map((part, i) => i % 2 ? <mark key={i}>{part}</mark> : part)}</>;
}

// The input, tags and filter button stay mounted for the lifetime of the dialog. Only the options fold.
export function SessionFindDialog({ sessions, agents, activeId, cwd, categories, chats, initial, search, onSelect, onClose }: Props) {
  const locale = useLocale();
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const pointer = useRef(false);
  const [query, setQuery] = useState(initial?.query ?? '');
  const [expanded, setExpanded] = useState(false);
  const [active, setActive] = useState<string>();
  const [answer, setAnswer] = useState<Answer>();
  const meta = categories?.projectMeta;
  const project = cwd && !isChatFolder(chats, cwd) ? projectOf(meta, cwd) : undefined;
  const [filters, setFilters] = useState<FindFilters>(() => {
    const value = initial?.filters ?? {};
    if ((value.scope === 'project' && !project) || (value.scope === 'current' && !activeId)) return { ...value, scope: undefined };
    return value;
  });
  const text = query.trim();
  const names = useMemo(() => {
    const ids = new Set(sessions.map(s => s.agent));
    const map = new Map(agents.filter(a => ids.has(a.id)).map(a => [a.id, a.name]));
    for (const key of ids) if (!map.has(key)) map.set(key, key);
    return map;
  }, [sessions, agents]);
  const groups = useMemo(() => filterGroups(names, !!project, !!activeId), [names, project, activeId, locale]);
  const request = useMemo(() => {
    const { scope, ...rest } = filters;
    const options: SessionFindOptions = rest;
    if (scope === 'project' && project) options.folders = [project, ...(meta?.[project]?.extra ?? [])];
    if (scope === 'current') options.session = activeId;
    return { text, options };
  }, [text, filters, project, meta, activeId]);
  const { options } = request;
  const ask = !!search && (!!text || !!filters.source);
  const advanced = !!(filters.source || filters.matchCase || filters.wholeWord || filters.regex || text.includes('"'));
  useEffect(() => {
    if (!ask || !search) return;
    let live = true;
    const timer = setTimeout(() => {
      void search(request.text, request.options).then(reply => {
        if (live) setAnswer({ request, ...reply });
      });
    }, 180);
    return () => { live = false; clearTimeout(timer); };
  }, [request, ask, search]);

  const reply = answer?.request === request ? answer : undefined;
  const error = reply?.filtered === false ? t('session.find.invalid')
    : advanced && (!search || (reply && !reply.filtered)) ? t('session.find.unsupported') : '';
  const terms = useMemo(() => filters.regex ? [] : filters.matchCase ? text.split(/["\s]+/).filter(Boolean)
    : searchTerms(text.replaceAll('"', ' ')), [text, filters.regex, filters.matchCase]);
  const rows = useMemo(() => {
    if (error) return [];
    const results: Result[] = [];
    const byId = new Map(reply?.hits.map(hit => [hit.id, hit]));
    const add = (s: SessionSummary, hit?: SessionMatch) => {
      if (s.archived && options.session !== s.id) return;
      if (options.session && s.id !== options.session) return;
      if (options.folders && !options.folders.includes(s.cwd)) return;
      if (options.agent && s.agent !== options.agent) return;
      // Ordinary title hits appear as soon as a key is typed. Exact matching stays in the engine.
      if (!hit && (ask || text) && (advanced || !matchesTitle(s.title, names.get(s.agent) ?? s.agent, terms))) return;
      results.push({ session: s, hit });
    };
    for (const s of sessions) {
      add(s, byId.get(s.id));
      byId.delete(s.id);
    }
    // Remote summaries outside the subscription exist only inside this result list.
    for (const hit of byId.values()) if (hit.summary) add(hit.summary, hit);
    results.sort((a, b) => Number(!!a.hit?.scattered) - Number(!!b.hit?.scattered)
      || b.session.updatedAt.localeCompare(a.session.updatedAt));
    return results.slice(0, text ? 200 : 6);
  }, [sessions, names, options, terms, text, reply, advanced, ask, error]);
  const index = active ? rows.findIndex(r => r.session.id === active) : -1;
  const selected = index >= 0 ? index : text && rows.length ? 0 : -1;

  const close = () => onClose({ query, filters });
  const pick = (row: Result) => { close(); onSelect(row.session.id); };
  const reset = () => {
    pointer.current = false;
    setActive(undefined);
    if (list.current) list.current.scrollTop = 0;
  };
  const change = (value: FindFilters) => { setFilters(value); reset(); };
  useLayoutEffect(() => {
    const box = list.current;
    if (!box) return;
    const reveal = () => {
      if (pointer.current) return;
      const row = box.querySelector('[data-highlighted]')?.getBoundingClientRect();
      if (!row) return;
      const bounds = box.getBoundingClientRect();
      const pad = parseFloat(getComputedStyle(box).paddingTop);
      if (row.top < bounds.top + pad) box.scrollTop += row.top - bounds.top - pad;
      else if (row.bottom > bounds.bottom - pad) box.scrollTop += row.bottom - bounds.bottom + pad;
    };
    reveal();
    // A filter change can shrink the viewport without changing the selected result.
    const observer = new ResizeObserver(reveal);
    observer.observe(box);
    return () => observer.disconnect();
  }, [selected, rows]);

  // Keep the combobox as the keyboard owner even when assistive technology focuses an option directly.
  const navigate = (e: React.KeyboardEvent) => {
    if (imeKey(e.nativeEvent) || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || !rows.length) return;
    if (e.key === 'Enter' && e.target === input.current) {
      e.preventDefault();
      pick(rows[Math.max(0, selected)]!);
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      pointer.current = false;
      const next = e.key === 'ArrowDown' ? selected + 1 : Math.max(0, selected) - 1;
      setActive(rows[(next + rows.length) % rows.length]!.session.id);
      input.current?.focus({ preventScroll: true });
    }
  };
  const today = startOfDay(new Date());
  return <Dialog.Root open modal disablePointerDismissal onOpenChange={open => { if (!open) close(); }}>
    <Dialog.Portal>
      <Dialog.Popup onScrimClick={close} className="acp-settings absolute inset-0 z-50 flex justify-center bg-scrim p-gap"
        initialFocus={() => { input.current?.select(); return input.current ?? false; }}
        onKeyDownCapture={e => {
          if (imeKey(e.nativeEvent)) { e.stopPropagation(); return; }
          if (e.key !== 'Escape') return;
          e.preventDefault();
          e.stopPropagation();
          if (expanded) { setExpanded(false); input.current?.focus(); }
          else close();
        }}>
        <div className="session-find-frame pointer-events-none flex min-h-0 w-(--dialog-w) max-w-full flex-col">
          <section data-session-find data-palette="menu"
            className="popup-surface pointer-events-auto flex max-h-full min-h-0 flex-col overflow-clip rounded-lg border shadow-pop">
            <Dialog.Title className="sr-only">{t('session.search')}</Dialog.Title>
            <div className="flex shrink-0 items-center gap-gap-half border-b border-line py-card-corner pr-card-corner pl-card-pad">
              <div className="flex h-ctl min-w-0 flex-1 items-center gap-gap">
                <Search className="size-icon-ctl shrink-0 text-fg-3" strokeWidth={1.7} aria-hidden />
                <input ref={input} value={query} autoComplete="off" maxLength={200} spellCheck={false}
                  placeholder={t('session.find.placeholder')} aria-label={t('session.find.placeholder')} role="combobox"
                  aria-controls={id} aria-autocomplete="list" aria-expanded="true"
                  aria-activedescendant={selected >= 0 ? id + selected : undefined}
                  className="min-w-0 flex-1 bg-transparent text-(length:--text-h) text-fg-1 placeholder:text-fg-3"
                  onChange={e => { setQuery(e.target.value); reset(); }}
                  onKeyDown={navigate} />
                {query && <IconButton aria-label={t('panel.clear')} onClick={() => { setQuery(''); reset(); input.current?.focus(); }}>
                  <X strokeWidth={1.6} />
                </IconButton>}
              </div>
              <SessionFindTags groups={groups} value={filters} change={next => { change(next); input.current?.focus(); }} />
              <IconButton aria-label={t('session.view.filters')} title={t('session.view.filters')} aria-controls={id + 'filters'}
                aria-expanded={expanded} data-popup-open={expanded ? '' : undefined}
                onClick={() => { setExpanded(!expanded); if (expanded) input.current?.focus(); }}>
                <SlidersHorizontal strokeWidth={1.6} />
              </IconButton>
            </div>
            <SessionFindFilters id={id + 'filters'} expanded={expanded} groups={groups} value={filters} change={change} />
            <div id={id} ref={list} role="listbox" onKeyDown={navigate} aria-label={text ? t('session.search') : t('session.history')}
              className="scroll-none flex min-h-0 flex-col overflow-y-auto overscroll-contain p-card-corner">
              {rows.map(({ session, hit }, i) => {
                const marks = hit?.matched ? [hit.matched] : terms;
                const days = Math.floor((today - startOfDay(new Date(session.updatedAt))) / 86_400_000);
                return <Row key={session.id} as="button" role="option" tabIndex={-1} aria-selected={selected === i} id={id + i}
                  data-highlighted={selected === i ? '' : undefined}
                  onPointerMove={e => { if (e.pointerType === 'mouse' && (e.movementX || e.movementY)) { pointer.current = true; setActive(session.id); } }}
                  onMouseDown={e => e.preventDefault()} onClick={() => pick({ session, hit })}
                  className={'w-full shrink-0 cursor-pointer rounded-md px-card-bleed text-fg-1 data-highlighted:bg-active ' +
                    (text && hit?.snippet ? 'h-hdr' : 'h-[calc(var(--row)+var(--gap))]')}>
                  <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="flex items-baseline gap-gap">
                      <span className="min-w-0 flex-1 truncate">
                        <Marked text={session.title || t('session.untitled')} terms={filters.source ? [] : marks} exact={filters.matchCase} />
                      </span>
                      <span className="shrink-0 text-3 text-fg-3 tabular-nums">{fmtTime(session.updatedAt, days, locale)}</span>
                    </span>
                    {!!text && !!hit?.snippet && <span className="truncate text-3 text-fg-3">
                      {hit.scattered && <span className="mr-gap">{t('session.find.scattered')}</span>}
                      <Marked text={hit.snippet} terms={marks} exact={filters.matchCase} />
                    </span>}
                  </span>
                </Row>;
              })}
            </div>
            {!rows.length && <div role="status" className="flex h-hdr shrink-0 items-center justify-center pb-card-pad text-2 text-fg-3">
              {error || (ask && !reply ? t('session.searching') : t('session.noMatch'))}
            </div>}
          </section>
        </div>
      </Dialog.Popup>
    </Dialog.Portal>
  </Dialog.Root>;
}
