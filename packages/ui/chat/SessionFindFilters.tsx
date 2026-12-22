import { useLayoutEffect, useRef } from 'react';
import { X } from 'lucide-react';
import type { SessionFindOptions } from '@acpira/shared/protocol';
import { t } from '../i18n';
import { Chip } from '../ui/Button';
import { Collapsible } from '../ui/Collapsible';
import { revealInline, useRoving } from '../ui/roving';

export type FindFilters = Omit<SessionFindOptions, 'session' | 'folders'> & { scope?: 'project' | 'current' };
type Item = { value: string; label: string; disabled?: boolean };
type Group = { key: 'scope' | 'source' | 'agent'; label: string; choices: Item[] };
const modes = ['matchCase', 'wholeWord', 'regex'] as const;
const modeLabel = (mode: typeof modes[number]) =>
  t(mode === 'matchCase' ? 'session.find.case' : mode === 'wholeWord' ? 'session.find.word' : 'session.find.regex');

export function filterGroups(agents: Map<string, string>, project: boolean, current: boolean): Group[] {
  const all = { label: t('common.all'), value: '' };
  return [
    { key: 'scope', label: t('session.find.scope'), choices: [all,
      { value: 'project', label: t('session.find.project'), disabled: !project },
      { value: 'current', label: t('session.find.current'), disabled: !current },
    ] },
    { key: 'source', label: t('session.find.content'), choices: [all,
      { value: 'user', label: t('session.find.user') }, { value: 'reply', label: t('context.node.reply') },
      { value: 'tool', label: t('session.find.tool') },
    ] },
    { key: 'agent', label: t('session.find.agent'), choices: [all, ...Array.from(agents, ([value, label]) => ({ value, label }))] },
  ];
}

function Choice({ group, value, select }: { group: Group; value?: string; select: (v: string) => void }) {
  const roving = useRoving<HTMLDivElement>({ select: true });
  return <>
    <span>{group.label}</span>
    <div {...roving} className="flex min-w-0 flex-wrap gap-1" role="radiogroup" aria-label={group.label}>
      {group.choices.map(item => <Chip key={item.value} role="radio" caret={false} disabled={item.disabled}
        className="max-w-full disabled:opacity-40" aria-checked={item.value === (value ?? '')}
        variant={item.value === (value ?? '') ? 'solid' : 'quiet'} onClick={() => select(item.value)}>{item.label}</Chip>)}
    </div>
  </>;
}

type Props = { groups: Group[]; value: FindFilters; change: (next: FindFilters) => void };

export function SessionFindFilters({ id, expanded, groups, value, change }: Props & { id: string; expanded: boolean }) {
  return <Collapsible.Section open={expanded} className="session-find-panel">
    <div id={id} className="grid grid-cols-[auto_minmax(0,1fr)] items-center gap-x-pad gap-y-gap-half border-b border-line px-card-pad py-gap text-3 text-fg-3">
      {groups.map(group => <Choice key={group.key} group={group} value={value[group.key]}
        select={v => change({ ...value, [group.key]: v || undefined })} />)}
      <span>{t('session.find.match')}</span>
      <div role="group" aria-label={t('session.find.match')} className="flex flex-wrap gap-1">
        {modes.map(key =>
          <Chip key={key} caret={false} aria-pressed={!!value[key]} variant={value[key] ? 'solid' : 'quiet'}
            onClick={() => change({ ...value, [key]: !value[key] })}>{modeLabel(key)}</Chip>)}
      </div>
    </div>
  </Collapsible.Section>;
}

// The same tags remain mounted while the panel opens. Wheel and keyboard reveal only move this strip.
export function SessionFindTags({ groups, value, change }: Props) {
  const strip = useRef<HTMLDivElement>(null);
  const previous = useRef(value);
  const tags = groups.flatMap(({ key, choices }) => value[key]
    ? [{ key: key as keyof FindFilters, name: choices.find(c => c.value === value[key])?.label ?? value[key] }]
    : []);
  for (const key of modes) if (value[key]) tags.push({ key, name: modeLabel(key) });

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
