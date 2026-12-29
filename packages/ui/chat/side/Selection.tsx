import { useRef } from 'react';
import { CornerUpLeft, MessagesSquare } from 'lucide-react';
import type { SideHandoffMode } from '@acpira/shared/settings';
import type { AgentInfo } from '@acpira/shared/transcript';
import { t } from '../../i18n';
import { DropdownMenu } from '../../ui/DropdownMenu';
import { OptionContent } from '../../ui/Panel';
import { AgentMark } from '../AgentMark';
import type { QuoteAction } from '../QuoteToolbar';
import { handoffButtonHint, handoffButtonLabel } from './handoff';

// Side chat entry in the selection toolbar: hovers/clicks directly into the ACP list
// (matching the Fork branch menu) so the user picks the agent before opening the clean draft.
export function AgentPicker({ pick, agents, onPick }: {
  pick: QuoteAction; agents: AgentInfo[]; onPick: (agent: string) => void;
}) {
  const trigger = useRef<HTMLButtonElement>(null);
  if (!agents.length) return null;
  if (agents.length === 1) {
    const only = agents[0]!;
    return <>
      <span className={pick.divider} aria-hidden />
      <button type="button" className={pick.button} data-action="choose-acp"
        disabled={only.available === false}
        aria-label={t('sideChat.title')}
        onMouseDown={e => e.preventDefault()} onClick={() => {
          window.getSelection()?.removeAllRanges();
          pick.close();
          onPick(only.id);
        }}>
        <MessagesSquare strokeWidth={1.5} />{t('quote.sideChat')}
      </button>
    </>;
  }
  // WebKit collapses the native selection when the menu's first item takes focus.
  function keepSelection() {
    const selection = document.getSelection();
    if (selection?.isCollapsed && pick.range.startContainer.isConnected) selection.addRange(pick.range.cloneRange());
  }
  return <>
    <span className={pick.divider} aria-hidden />
    <DropdownMenu.Root>
      <DropdownMenu.Trigger ref={trigger} openOnHover delay={120} closeDelay={220} data-action="choose-acp"
        className={pick.button + ' data-[popup-open]:bg-active'}
        aria-label={t('sideChat.title')}
        onMouseDown={e => e.preventDefault()} onFocusCapture={keepSelection}>
        <MessagesSquare strokeWidth={1.5} />{t('quote.sideChat')}
      </DropdownMenu.Trigger>
      <DropdownMenu.Portal>
        <DropdownMenu.Positioner className="pointer-events-auto" side="right" align="start" width="md"
          anchor={() => trigger.current?.closest('[data-quote-toolbar]') ?? null}
          collisionAvoidance={{ side: 'flip', align: 'shift', fallbackAxisSide: 'start' }}>
          <DropdownMenu.Popup data-quote-toolbar="" data-action="acp-options" aria-label={t('sideChat.choose')} finalFocus={false} onFocusCapture={keepSelection}>
            <div className="scroll-none flex max-h-pop flex-col overflow-y-auto">
              {agents.map(agent => <DropdownMenu.Item key={agent.id} data-agent={agent.id}
                disabled={agent.available === false}
                title={agent.available === false ? t('agent.notInstalled') : undefined}
                onClick={() => {
                  window.getSelection()?.removeAllRanges();
                  pick.close();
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

export function ShareExcerpt({ pick, mode, send }: { pick: QuoteAction; mode?: SideHandoffMode; send: (text: string, altKey: boolean) => void }) {
  const hint = handoffButtonHint(mode, true);
  return <>
    <span className={pick.divider} aria-hidden />
    <button type="button" className={pick.button + ' min-w-0'} data-action="handoff-selection" title={hint} aria-label={hint}
      onMouseDown={e => e.preventDefault()} onClick={e => {
        window.getSelection()?.removeAllRanges();
        pick.close();
        send(pick.text, e.altKey);
      }}>
      <CornerUpLeft className="shrink-0" strokeWidth={1.5} /><span className="truncate">{handoffButtonLabel(mode, true)}</span>
    </button>
  </>;
}
