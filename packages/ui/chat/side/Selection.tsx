import { useRef } from 'react';
import { ChevronRight, CornerUpLeft, MessagesSquare, Plus } from 'lucide-react';
import type { AgentInfo } from '@acpira/shared/transcript';
import { t } from '../../i18n';
import { DropdownMenu } from '../../ui/DropdownMenu';
import { OptionContent } from '../../ui/Panel';
import { AgentMark } from '../AgentMark';
import type { QuoteAction } from '../QuoteToolbar';

export function AgentPicker({ pick, agents, onPick }: {
  pick?: QuoteAction; agents: AgentInfo[]; onPick: (id: string) => void;
}) {
  const trigger = useRef<HTMLButtonElement>(null);
  // WebKit collapses the native selection when the menu's first item takes focus.
  function keepSelection() {
    const selection = document.getSelection();
    if (pick && selection?.isCollapsed && pick.range.startContainer.isConnected) selection.addRange(pick.range.cloneRange());
  }
  return <>
    {pick && <span className={pick.divider} aria-hidden />}
    <DropdownMenu.Root>
      <DropdownMenu.Trigger ref={trigger} openOnHover delay={160} closeDelay={240} data-action="choose-acp"
        className={(pick?.button ?? 'flex h-ctl w-full items-center gap-2 rounded-md px-2 text-2 text-fg-2 hover:bg-active') + ' data-[popup-open]:bg-active'}
        onMouseDown={e => e.preventDefault()} onFocusCapture={keepSelection}>
        {pick ? <MessagesSquare strokeWidth={1.5} /> : <Plus className="size-icon" />}
        {t(pick ? 'sideChat.title' : 'sideChat.create')}
        <ChevronRight className={pick ? 'st-caret' : 'ml-auto size-icon'} strokeWidth={1.5} />
      </DropdownMenu.Trigger>
      <DropdownMenu.Portal>
        <DropdownMenu.Positioner className="pointer-events-auto" side="right" align="start" width="md"
          anchor={pick ? () => trigger.current?.closest('[data-quote-toolbar]') ?? null : undefined}
          collisionAvoidance={{ side: 'flip', align: 'shift', fallbackAxisSide: 'start' }}>
          <DropdownMenu.Popup data-quote-toolbar="" data-action="acp-options" aria-label={t('sideChat.choose')} finalFocus={false} onFocusCapture={keepSelection}>
            <div className="scroll-none flex max-h-pop flex-col overflow-y-auto">
              {agents.map(agent => <DropdownMenu.Item key={agent.id} data-agent={agent.id} onClick={() => {
                window.getSelection()?.removeAllRanges();
                pick?.close();
                onPick(agent.id);
              }}>
                <OptionContent icon={<AgentMark id={agent.id} name={agent.name} />}>{agent.name}</OptionContent>
              </DropdownMenu.Item>)}
            </div>
          </DropdownMenu.Popup>
        </DropdownMenu.Positioner>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  </>;
}

export function ShareExcerpt({ pick, send }: { pick: QuoteAction; send: (text: string) => void }) {
  return <>
    <span className={pick.divider} aria-hidden />
    <button type="button" className={pick.button} data-action="handoff-selection"
      onMouseDown={e => e.preventDefault()} onClick={() => {
        window.getSelection()?.removeAllRanges();
        pick.close();
        send(pick.text);
      }}>
      <CornerUpLeft strokeWidth={1.5} />{t('sideChat.excerpt')}
    </button>
  </>;
}
