import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { CaseSensitive, Folder, MessageSquare, Regex, Search, SlidersHorizontal, WholeWord, X } from 'lucide-react';
import type { SearchLocation, SessionFindOptions, SessionMatch } from '@acpira/shared/protocol';
import type { AgentInfo, SessionCategories, SessionSummary } from '@acpira/shared/transcript';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { Dialog } from '../ui/Dialog';
import { Row } from '../ui/Row';
import { imeKey } from '../ui/ime';
import { isChatFolder, projectOf } from './sessionTree';
import { fmtTime, startOfDay } from './sessionTime';
import { markParts, scheduleSessionFind, searchTerms, sessionFindGroups, sessionFindMarks, sessionFindProjection, type SessionResult } from './sessionSearch';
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
  onSelect: (id: string, location?: SearchLocation) => void;
  onClose: (draft: SessionFindDraft) => void;
};

type Answer = { request: { text: string; options: SessionFindOptions }; hits: SessionMatch[]; filtered?: boolean };

const matchModes = [
  ['matchCase', 'session.find.case', CaseSensitive],
  ['wholeWord', 'session.find.wholeWord', WholeWord],
  ['regex', 'session.find.pattern', Regex],
] as const;

function Marked({ text, pattern }: { text: string; pattern?: RegExp }) {
  return <>{markParts(text, pattern).map((part, i) => i % 2 ? <mark key={i}>{part}</mark> : part)}</>;
}

// The input, tags and filter button stay mounted for the lifetime of the dialog. Only the options fold.
export function SessionFindDialog({ sessions, agents, activeId, cwd, categories, chats, initial, search, onSelect, onClose }: Props) {
  const locale = useLocale();
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const pointer = useRef(false);
  const [query, setQuery] = useState(initial?.query ?? '');
  const [composing, setComposing] = useState(false);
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
  const placeholder = t(filters.source === 'user' ? 'session.find.promptUser'
    : filters.source === 'reply' ? 'session.find.promptAssistant'
    : filters.source === 'tool' ? 'session.find.promptTool' : 'session.find.prompt');
  const names = useMemo(() => {
    const ids = new Set(sessions.map(s => s.agent));
    const map = new Map(agents.filter(a => ids.has(a.id)).map(a => [a.id, a.name]));
    for (const key of ids) if (!map.has(key)) map.set(key, key);
    return map;
  }, [sessions, agents]);
  const groups = useMemo(() => filterGroups(names, !!project, !!activeId), [names, project, activeId, locale]);
  const options = useMemo(() => {
    const { scope, ...rest } = filters;
    const options: SessionFindOptions = rest;
    if (scope === 'project' && project) options.folders = [project, ...(meta?.[project]?.extra ?? [])];
    if (scope === 'current') options.session = activeId;
    return options;
  }, [filters, project, meta, activeId]);
  const request = useMemo(() => ({ text, options }), [text, options]);
  const previous = useRef(request);
  const ask = !!search && (!!text || !!filters.source);
  const advanced = !!(filters.source || filters.matchCase || filters.wholeWord || filters.regex || text.includes('"'));
  useEffect(() => {
    const last = previous.current;
    previous.current = request;
    if (ask && search) return scheduleSessionFind(last, request, composing, search, reply => setAnswer({ request, ...reply }));
  }, [request, ask, search, composing]);

  const reply = answer?.request === request ? answer : undefined;
  const error = reply?.filtered === false ? t('session.find.invalid')
    : advanced && (!search || (reply && !reply.filtered)) ? t('session.find.unsupported') : '';
  const terms = useMemo(() => filters.regex ? [] : filters.matchCase ? text.split(/["\s]+/).filter(Boolean)
    : searchTerms(text.replaceAll('"', ' ')), [text, filters.regex, filters.matchCase]);
  const marksFor = useMemo(() => sessionFindMarks(terms, filters.matchCase), [terms, filters.matchCase]);
  const chatLabel = t('session.group.chats');
  const scopeData = useMemo(() => ({ sessions, names, meta, chats, chatLabel }), [sessions, names, meta, chats, chatLabel]);
  const projection = useMemo(() => sessionFindProjection(scopeData), [scopeData]);
  const projects = useMemo(() => error ? [] : sessionFindGroups({
    ...scopeData, hits: reply?.hits, options, terms: advanced && (ask || text) ? undefined : terms, limit: text ? 200 : 6,
  }, projection), [scopeData, projection, reply, options, terms, advanced, ask, text, error]);
  // Keyboard selection follows the displayed order and skips the project headings.
  const rows = useMemo(() => projects.flatMap(p => p.rows), [projects]);
  const index = active ? rows.findIndex(r => r.session.id === active) : -1;
  const selected = index >= 0 ? index : text && rows.length ? 0 : -1;

  const close = () => onClose({ query, filters });
  const pick = (row: SessionResult) => { close(); onSelect(row.session.id, row.hit?.location); };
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
      const option = box.querySelector('[data-highlighted]');
      if (!option) return;
      const row = option.getBoundingClientRect();
      // The project heading stays pinned above its rows while the list scrolls.
      const heading = option.parentElement?.firstElementChild?.clientHeight ?? 0;
      const bounds = box.getBoundingClientRect();
      const pad = parseFloat(getComputedStyle(box).paddingTop);
      const top = bounds.top + pad + heading;
      if (row.top < top) box.scrollTop += row.top - top;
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
  let optionIndex = 0;
  return <Dialog.Root open modal disablePointerDismissal onOpenChange={open => { if (!open) close(); }}>
    <Dialog.Portal>
      <Dialog.Popup onScrimClick={close} className="acp-settings absolute inset-0 z-50 flex justify-center bg-dialog-scrim p-gap"
        initialFocus={() => { input.current?.select(); return input.current ?? false; }}
        onKeyDownCapture={e => {
          if (imeKey(e.nativeEvent)) { e.stopPropagation(); return; }
          // Escape in the portaled agent picker belongs to that picker first.
          if (e.key !== 'Escape' || !e.currentTarget.contains(e.target as Node)) return;
          e.preventDefault();
          e.stopPropagation();
          if (expanded) { setExpanded(false); input.current?.focus(); }
          else close();
        }}>
        <div className="session-find-frame pointer-events-none flex min-h-0 w-(--dialog-w) max-w-full flex-col">
          <section data-session-find data-palette="dialog"
            className="popup-surface @container pointer-events-auto flex max-h-full min-h-0 flex-col overflow-clip rounded-lg border shadow-pop">
            <Dialog.Title className="sr-only">{t('session.search')}</Dialog.Title>
            <div className="session-find-bar flex shrink-0 flex-wrap items-center gap-gap-half border-b border-line py-card-corner pr-card-corner pl-card-pad">
              <div className="flex h-ctl min-w-0 flex-1 items-center gap-gap">
                <Search className="size-icon-ctl shrink-0 text-fg-3" strokeWidth={1.7} aria-hidden />
                <input ref={input} value={query} autoComplete="off" maxLength={200} spellCheck={false}
                  placeholder={placeholder} aria-label={placeholder} role="combobox"
                  aria-controls={id} aria-autocomplete="list" aria-expanded="true"
                  aria-activedescendant={selected >= 0 ? id + selected : undefined}
                  className="min-w-0 flex-1 bg-transparent text-(length:--text-h) text-fg-1 placeholder:text-fg-3"
                  onCompositionStart={() => setComposing(true)}
                  onCompositionEnd={e => { setQuery(e.currentTarget.value); setComposing(false); }}
                  onChange={e => { setQuery(e.target.value); reset(); }}
                  onKeyDown={navigate} />
                {query && <IconButton aria-label={t('panel.clear')} onClick={() => { setQuery(''); reset(); input.current?.focus(); }}>
                  <X strokeWidth={1.6} />
                </IconButton>}
              </div>
              <SessionFindTags groups={groups} value={filters} change={next => { change(next); input.current?.focus(); }} />
              <div role="group" aria-label={t('session.find.matchMode')} className="flex shrink-0 items-center gap-0.5">
                {matchModes.map(([key, label, Icon]) =>
                  <IconButton key={key} size="sm" title={t(label)} aria-label={t(label)} aria-pressed={!!filters[key]}
                    className="aria-pressed:bg-active aria-pressed:text-fg-1 aria-pressed:inset-ring aria-pressed:inset-ring-line-strong [&_svg]:size-icon-ctl"
                    onMouseDown={e => e.preventDefault()}
                    onClick={e => {
                      change({ ...filters, [key]: !filters[key] });
                      if (e.detail) input.current?.focus({ preventScroll: true });
                    }}>
                    <Icon strokeWidth={1.8} />
                  </IconButton>)}
              </div>
              <IconButton aria-label={t('session.view.filters')} title={t('session.view.filters')} aria-controls={id + 'filters'}
                aria-expanded={expanded} data-popup-open={expanded ? '' : undefined}
                onClick={() => { setExpanded(!expanded); if (expanded) input.current?.focus(); }}>
                <SlidersHorizontal strokeWidth={1.6} />
              </IconButton>
            </div>
            <SessionFindFilters id={id + 'filters'} expanded={expanded} groups={groups} value={filters} change={change} />
            <div id={id} ref={list} role="listbox" onKeyDown={navigate} aria-label={text ? t('session.search') : t('session.history')}
              className="scroll-none flex min-h-0 flex-col overflow-y-auto overscroll-contain p-card-corner">
              {projects.map(group => {
                const Icon = group.cwd ? Folder : MessageSquare;
                return <div key={group.cwd} role="group" aria-label={group.name} className="mt-(--find-group-gap) shrink-0 first:mt-0">
                  <div className="sticky top-0 z-10 flex h-(--find-heading) items-center gap-1.5 bg-(--popup-bg) px-card-bleed text-3 text-fg-3">
                    <Icon size={13} strokeWidth={1.55} aria-hidden className="shrink-0" />
                    <span className="truncate font-medium" title={group.cwd || undefined}>
                      <Marked text={group.name} pattern={advanced ? undefined : marksFor()} />
                    </span>
                    <span className="tabular-nums opacity-75">{group.rows.length}</span>
                  </div>
                  {group.rows.map(row => {
                    const i = optionIndex++;
                    const { session, hit } = row;
                    const pattern = marksFor(hit?.matched);
                    const days = Math.floor((today - startOfDay(new Date(session.updatedAt))) / 86_400_000);
                    return <Row key={session.id} as="button" role="option" tabIndex={-1} aria-selected={selected === i} id={id + i}
                      data-highlighted={selected === i ? '' : undefined}
                      onPointerMove={e => { if (e.pointerType === 'mouse' && (e.movementX || e.movementY)) { pointer.current = true; setActive(session.id); } }}
                      onMouseDown={e => e.preventDefault()} onClick={() => pick(row)}
                      className="min-h-(--find-row) w-full cursor-pointer rounded-md py-(--find-row-pad) pr-card-bleed pl-[calc(var(--pad)+11px)] text-fg-1 data-highlighted:bg-active">
                      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                        <span className="flex items-baseline gap-gap">
                          <span className="min-w-0 flex-1 truncate">
                            <Marked text={session.title || t('session.untitled')} pattern={filters.source ? undefined : pattern} />
                          </span>
                          <span className="shrink-0 text-3 text-fg-3 tabular-nums">{fmtTime(session.updatedAt, days, locale)}</span>
                        </span>
                        {!!text && !!hit?.snippet && <span className="truncate text-3 text-fg-3">
                          {hit.scattered && <span className="mr-gap">{t('session.find.scattered')}</span>}
                          <Marked text={hit.snippet} pattern={pattern} />
                        </span>}
                      </span>
                    </Row>;
                  })}
                </div>;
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
