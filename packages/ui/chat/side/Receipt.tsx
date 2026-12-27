import { createContext, useContext, useState } from 'react';
import { ChevronRight, CornerUpLeft } from 'lucide-react';
import { firstPlainLine } from '@acpira/shared/subagents';
import { Chip } from '../../ui/Button';
import { cn } from '../../ui/cn';
import { Disclosure } from '../../ui/Disclosure';
import { Prose } from '../../markdown/Prose';
import { t } from '../../i18n';

export const SideSourceContext = createContext<Map<string, (turn: number) => void> | undefined>(undefined);
export const unwrapResult = (text: string) => text.replace(/^<side_chat_result>\n/, '').replace(/\n<\/side_chat_result>$/, '');

export function SideReceipt({ id, text }: { id: string; text: string }) {
  const [open, setOpen] = useState(true);
  const [, source, turn] = id.split(':');
  const visit = useContext(SideSourceContext)?.get(source!);
  const body = unwrapResult(text);
  const preview = !open && firstPlainLine(body);
  // Only join a preceding reply. A receipt inside a running turn already has process spacing.
  return <div className="st-receipt [[data-part=agent-message]+&]:-mt-msg-join">
    <Disclosure rail={false} lead={<CornerUpLeft className="size-icon text-fg-2" />} open={open} onToggle={setOpen}
      data-action="receipt" body={<div className="st-report">
        <Prose block={{ type: 'text', markdown: body }} />
        {visit && <Chip caret={false} data-action="source" onClick={() => visit(Number(turn))}>{t('sideChat.source')}</Chip>}
      </div>}>
      <span className="shrink-0 text-fg-2">{t('sideChat.from')}</span>
      {preview && <span className="truncate">{preview}</span>}
      <ChevronRight className={cn('size-3 shrink-0 self-center transition-transform', open && 'rotate-90')} strokeWidth={1.75} />
    </Disclosure>
  </div>;
}
