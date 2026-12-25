import { useLayoutEffect, useRef, useState } from 'react';
import { MessagesSquare, Pencil, Trash2 } from 'lucide-react';
import { RenameInput } from '../SessionRows';
import { AgentMark } from '../AgentMark';
import { Button, Chip, IconButton } from '../../ui/Button';
import { imeKey } from '../../ui/ime';
import { Popover } from '../../ui/Popover';
import { Row } from '../../ui/Row';
import { t } from '../../i18n';
import type { AgentInfo, SessionSummary } from '@acpira/shared/transcript';
import { AgentPicker } from './Selection';

type Edit = { id: string; kind: 'rename' | 'delete' };

export function ChatList({ entries, show, rename, remove, suggest, agents, create }: {
  entries: SessionSummary[];
  suggest?: (id: string) => Promise<string | undefined>;
  agents: AgentInfo[];
  create: (agent: string) => void;
  show: (id: string) => void;
  rename: (id: string, name: string) => void;
  remove: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [edit, setEdit] = useState<Edit>();
  const list = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (edit?.kind !== 'rename') return;
    const field = list.current?.querySelector('input');
    if (!field) return;
    // WebKit can select before React writes the suggested title. Select again once the field is editable.
    const observer = new MutationObserver(() => {
      if (!field.readOnly && field === document.activeElement && field.selectionStart === field.selectionEnd) field.select();
    });
    observer.observe(field, { attributeFilter: ['readonly'] });
    return () => observer.disconnect();
  }, [edit]);
  // Keep focus inside the list when a rename ends.
  function finish(index: number) {
    setEdit(undefined);
    requestAnimationFrame(() => (list.current?.querySelector<HTMLElement>('[data-branch="' + index + '"]') ??
      list.current?.querySelector<HTMLElement>('[data-branch]') ?? trigger.current)?.focus({ preventScroll: true }));
  }
  return <Popover.Root open={open} onOpenChange={(next, detail) => {
    if (!next && edit && detail.reason === 'escape-key') {
      detail.cancel();
      finish(entries.findIndex(e => e.id === edit.id));
      return;
    }
    if (!next) {
      // Commit the field on blur before the popup unmounts.
      list.current?.querySelector('input')?.blur();
      setEdit(undefined);
    }
    setOpen(next);
  }}>
    <Popover.Trigger render={<Chip ref={trigger} narrow="icon" caret={false} className="shrink-0"
      data-action="threads" icon={<MessagesSquare strokeWidth={1.5} />} aria-label={t('sideChat.title')} title={t('sideChat.title')}>{t('sideChat.title')}</Chip>} />
    <Popover.Portal><Popover.Positioner side="top" align="start" width="lg">
      <Popover.Popup data-action="history" palette="menu" aria-label={t('sideChat.title')} initialFocus={true} finalFocus={false}>
        <div className="scroll-none flex max-h-pop flex-col overflow-y-auto" ref={list}
          onKeyDown={e => {
            if (e.target instanceof HTMLInputElement || imeKey(e.nativeEvent) || !['ArrowUp', 'ArrowDown'].includes(e.key)) return;
            const items = [...e.currentTarget.querySelectorAll<HTMLButtonElement>('[data-branch]')];
            if (!items.length) return;
            e.preventDefault();
            const at = items.indexOf(document.activeElement as HTMLButtonElement);
            items[(at + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length]?.focus();
          }}>
          {entries.map(({ id, title: label, agent }, i) => {
            const mode = edit?.id === id ? edit.kind : undefined;
            return <Row key={id} className="st-history-row" data-edit={mode}
              trailing={mode === 'delete' ? <>
                <Button size="sm" onClick={() => finish(i)}>{t('common.cancel')}</Button>
                <Button size="sm" tone="danger" data-action="confirm-delete" onClick={() => {
                  if (entries.length === 1) setOpen(false);
                  remove(id);
                  finish(Math.min(i, entries.length - 2));
                }}>{t('common.delete')}</Button>
              </> : mode === 'rename' ? undefined : <>
                <IconButton size="sm" data-action="rename" title={t('common.rename')} aria-label={t('common.rename') + ' · ' + label} onClick={() => {
                  setEdit({ id, kind: 'rename' });
                }}><Pencil /></IconButton>
                <IconButton size="sm" data-action="delete" title={t('common.delete')} aria-label={t('common.delete') + ' · ' + label}
                  onClick={() => setEdit({ id, kind: 'delete' })}><Trash2 /></IconButton>
              </>}>
              {mode === 'delete'
                ? <span className="flex min-w-0 items-center whitespace-nowrap pl-2 text-fg-1" title={label}><span className="truncate">{t('sideChat.delete', { title: label })}</span></span>
                : <div className="flex min-w-0 flex-1 items-center gap-2 pl-2">
                  <AgentMark id={agent} name={agents.find(a => a.id === agent)?.name ?? agent} className="size-icon shrink-0 text-fg-1" />
                  {mode === 'rename' ? <RenameInput initial={label} label={t('sideChat.title')}
                    onSuggest={suggest ? () => suggest(id) : undefined}
                    onDone={value => {
                      const title = value.trim();
                      if (title && title !== label) rename(id, title);
                      if (document.activeElement === list.current?.querySelector('input')) finish(i);
                      else setEdit(current => current?.id === id ? undefined : current);
                    }} /> :
                  <button type="button" className="st-open-chat min-w-0 flex-1 truncate text-left text-fg-1 outline-none"
                    data-branch={i} title={label} onClick={() => { setEdit(undefined); setOpen(false); show(id); }}>
                    {label}
                  </button>}
                </div>}
            </Row>;
          })}
          <AgentPicker agents={agents} onPick={agent => { setOpen(false); create(agent); }} />
        </div>
      </Popover.Popup>
    </Popover.Positioner></Popover.Portal>
  </Popover.Root>;
}
