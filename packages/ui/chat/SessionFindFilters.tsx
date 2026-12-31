import { useLayoutEffect, useRef } from 'react';
import { X } from 'lucide-react';
import type { SessionFindOptions } from '@acpira/shared/protocol';
import { t } from '../i18n';
import { Chip } from '../ui/Button';
import { Collapsible } from '../ui/Collapsible';
import { revealInline, useRoving } from '../ui/roving';
import { ChannelFilter } from './SessionListSections';

export type FindFilters = Omit<SessionFindOptions, 'session' | 'folders'> & { scope?: 'project' | 'current' };
type Item = { id: string; name: string; disabled?: boolean };
type Groups = Record<'scope' | 'source' | 'agent', Item[]>;

export function filterGroups(agents: Map<string, string>, project: boolean, current: boolean): Groups {
  return {
    scope: [
      { id: '', name: t('session.find.allSessions') },
      { id: 'project', name: t('session.find.project'), disabled: !project },
      { id: 'current', name: t('session.find.current'), disabled: !current },
    ],
    source: [
      { id: '', name: t('session.find.allTypes') },
      { id: 'user', name: t('session.find.userMessages') },
      { id: 'reply', name: t('session.find.assistantMessages') },
      { id: 'tool', name: t('stats.toolCalls') },
    ],
    agent: Array.from(agents, ([id, name]) => ({ id, name })),
  };
}

function Choice({ label, items, value, select }: { label: string; items: Item[]; value?: string; select: (v: string) => void }) {
  const roving = useRoving<HTMLDivElement>({ select: true });
  return <div {...roving} className="flex min-w-0 flex-wrap gap-1" role="radiogroup" aria-label={label}>
    {items.map(item => <Chip key={item.id} role="radio" caret={false} disabled={item.disabled}
      className="max-w-full disabled:opacity-40" aria-checked={item.id === (value ?? '')}
      variant={item.id === (value ?? '') ? 'solid' : 'quiet'} onClick={() => select(item.id)}>{item.name}</Chip>)}
  </div>;
}

type Props = { groups: Groups; value: FindFilters; change: (next: FindFilters) => void };

export function SessionFindFilters({ id, expanded, groups, value, change }: Props & { id: string; expanded: boolean }) {
  const choice = (key: 'scope' | 'source', label: string) =>
    <Choice label={label} items={groups[key]} value={value[key]} select={v => change({ ...value, [key]: v || undefined })} />;
  return <Collapsible.Section open={expanded} className="session-find-panel items-stretch">
    <div id={id} className="grid grid-cols-[fit-content(30%)_minmax(0,1fr)] items-start gap-x-pad gap-y-gap-half border-b border-line px-card-pad py-gap text-3 text-fg-3 [&>span]:flex [&>span]:min-h-ctl-sm [&>span]:items-center">
      <span>{t('session.find.searchScope')}</span>
      <div className="flex min-w-0 flex-wrap items-center gap-1">
        {choice('scope', t('session.find.searchScope'))}
        <ChannelFilter find agents={groups.agent} value={value.agent} onChange={agent => change({ ...value, agent })} />
      </div>
      <span>{t('session.find.contentType')}</span>
      {choice('source', t('session.find.contentType'))}
    </div>
  </Collapsible.Section>;
}

// The same tags remain mounted while the panel opens. Wheel and keyboard reveal only move this strip.
export function SessionFindTags({ groups, value, change }: Props) {
  const strip = useRef<HTMLDivElement>(null);
  const previous = useRef(value);
  const tags: { key: keyof FindFilters; name: string }[] = [];
  for (const key of ['scope', 'source'] as const) {
    const selected = value[key];
    if (selected) tags.push({ key, name: groups[key].find(item => item.id === selected)?.name ?? selected });
  }

  useLayoutEffect(() => {
    const el = strip.current;
    const added = tags.findIndex(({ key }) => value[key] !== previous.current[key]);
    previous.current = value;
    if (!el) return;
    const item = el.children[added];
    if (item instanceof HTMLElement) revealInline(el, item);
    const fade = () => {
      el.toggleAttribute('data-more-left', el.scrollLeft > 1);
      el.toggleAttribute('data-more-right', el.scrollWidth - el.clientWidth - el.scrollLeft > 1);
    };
    const wheel = (e: WheelEvent) => {
      if (e.ctrlKey || Math.abs(e.deltaX) >= Math.abs(e.deltaY)) return;
      const before = el.scrollLeft;
      const unit = e.deltaMode === 1 ? el.clientHeight : e.deltaMode === 2 ? el.clientWidth : 1;
      el.scrollLeft += e.deltaY * unit;
      if (el.scrollLeft !== before) e.preventDefault();
    };
    const resize = new ResizeObserver(fade);
    resize.observe(el);
    el.addEventListener('scroll', fade, { passive: true });
    el.addEventListener('wheel', wheel, { passive: false });
    fade();
    return () => {
      resize.disconnect();
      el.removeEventListener('scroll', fade);
      el.removeEventListener('wheel', wheel);
    };
  }, [value, groups]);

  if (!tags.length) return null;
  return <div ref={strip} role="group" aria-label={t('session.view.filters')}
    className="session-find-tags scroll-none scroll-fade-x flex min-w-0 gap-1 overflow-x-auto overscroll-x-contain">
    {tags.map(({ key, name }) => <Chip key={key} caret={false} variant="solid" className="shrink-0"
      aria-label={t('session.find.remove', { name })} title={t('session.find.remove', { name })}
      trail={<X aria-hidden className="size-3" strokeWidth={1.6} />}
      onFocus={e => { if (strip.current) revealInline(strip.current, e.currentTarget); }}
      onClick={() => change({ ...value, [key]: undefined })}>{name}</Chip>)}
  </div>;
}
