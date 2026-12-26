import { memo, useLayoutEffect, useRef, useState } from 'react';
import { Archive, MessagesSquare, Pencil } from 'lucide-react';
import { BranchDetachIcon } from '../BranchDetachIcon';
import { RenameInput, SessionRowAction } from '../SessionRows';
import { AgentMark } from '../AgentMark';
import { Chip } from '../../ui/Button';
import { imeKey } from '../../ui/ime';
import { Popover } from '../../ui/Popover';
import { Row } from '../../ui/Row';
import { t, useLocale } from '../../i18n';
import type { AgentInfo, SessionSummary } from '@acpira/shared/transcript';

export const ChatList = memo(function ChatList({ entries, show, rename, detach, remove, suggest, agents }: {
  entries: Pick<SessionSummary, 'id' | 'title' | 'agent'>[];
  suggest?: (id: string) => Promise<string | undefined>;
  agents: Pick<AgentInfo, 'id' | 'name'>[];
  show: (id: string) => void;
  rename: (id: string, name: string) => void;
  detach?: (id: string) => void;
  remove: (id: string) => void;
}) {
  useLocale();
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<string>();
  const list = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (!editing) return;
    const field = list.current?.querySelector('input');
    if (!field) return;
    // WebKit can select before React writes the suggested title. Select again once the field is editable.
    const observer = new MutationObserver(() => {
      if (!field.readOnly && field === document.activeElement && field.selectionStart === field.selectionEnd) field.select();
    });
    observer.observe(field, { attributeFilter: ['readonly'] });
    return () => observer.disconnect();
  }, [editing]);
  // Keep focus inside the list when a rename ends.
  function finish(index: number) {
    setEditing(undefined);
    requestAnimationFrame(() => (list.current?.querySelector<HTMLElement>('[data-branch="' + index + '"]') ??
      list.current?.querySelector<HTMLElement>('[data-branch]') ?? trigger.current)?.focus({ preventScroll: true }));
  }
  return <Popover.Root open={open} onOpenChange={(next, detail) => {
    if (!next && editing && detail.reason === 'escape-key') {
      detail.cancel();
      finish(entries.findIndex(e => e.id === editing));
      return;
    }
    if (!next) {
      // Commit the field on blur before the popup unmounts.
      list.current?.querySelector('input')?.blur();
      setEditing(undefined);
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
            const renaming = editing === id;
            return <Row key={id} className="st-history-row" data-edit={renaming || undefined}
              trailing={renaming ? undefined : <>
                <SessionRowAction icon={Pencil} action="rename" title={t('common.rename')} label={t('common.rename') + ' · ' + label}
                  onClick={() => setEditing(id)} />
                {detach && (
                  <SessionRowAction icon={BranchDetachIcon} action="detach" title={t('session.detachBranch')} label={t('session.detachBranch') + ' · ' + label}
                    onClick={() => { setEditing(undefined); setOpen(false); detach(id); }} />
                )}
                <SessionRowAction icon={Archive} action="delete" title={t('common.delete')} label={t('common.delete') + ' · ' + label}
                  onClick={() => {
                    if (entries.length === 1) setOpen(false);
                    else finish(Math.min(i, entries.length - 2));
                    remove(id);
                  }} />
              </>}>
              <div className="flex min-w-0 flex-1 items-center gap-2 pl-2">
                <AgentMark id={agent} name={agents.find(a => a.id === agent)?.name ?? agent} className="size-icon shrink-0 text-fg-1" />
                {renaming ? <RenameInput initial={label} label={t('sideChat.title')}
                  onSuggest={suggest ? () => suggest(id) : undefined}
                  onDone={value => {
                    const title = value.trim();
                    if (title && title !== label) rename(id, title);
                    if (document.activeElement === list.current?.querySelector('input')) finish(i);
                    else setEditing(current => current === id ? undefined : current);
                  }} /> :
                <button type="button" className="st-open-chat min-w-0 flex-1 truncate text-left text-fg-1 outline-none"
                  data-branch={i} title={label} onClick={() => { setEditing(undefined); setOpen(false); show(id); }}>
                  {label}
                </button>}
              </div>
            </Row>;
          })}
        </div>
      </Popover.Popup>
    </Popover.Positioner></Popover.Portal>
  </Popover.Root>;
});
