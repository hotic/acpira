import { ArrowUpRight, ArrowUpToLine, FileText, Image as ImageIcon, MessageSquareText, SquareDashedMousePointer, SquareSlash, TextSelect, Trash2 } from 'lucide-react';
import type { Attachment, Draft } from '@acpira/shared/transcript';
import { t } from '../i18n';
import { macOS } from '../desktop';
import { Button } from '../ui/Button';
import { Popover } from '../ui/Popover';
import { draftPreview, draftSubtitle, refLabel } from './inlineRefs';

function RefIcon({ item }: { item: Draft | Attachment }) {
  if (item.kind === 'selection') return <TextSelect className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (item.kind === 'quote') return <MessageSquareText className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (item.kind === 'image') return <ImageIcon className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (item.kind === 'text' && item.context) return <SquareDashedMousePointer className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  return <FileText className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
}

// Popover shown when clicking an inline reference or `/skill` pill in the composer: shows its origin & preview
// plus actions to open/preview, pop it up into the top attachment tray (`Opt+↑`), or remove it from the sentence.
export function InlineRefPopover({ anchor, item, skill, blobUrl, open, onOpenChange, onOpenSource, onMoveToTray, onRemove }: {
  anchor: HTMLElement | null;
  item?: Draft | Attachment;
  skill?: { name: string; description?: string };
  blobUrl?: (blob: string) => string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onOpenSource?: () => void;
  onMoveToTray?: () => void;
  onRemove?: () => void;
}) {
  if (!open || !anchor || (!item && !skill)) return null;
  const label = skill ? `/${skill.name}` : refLabel(item!);
  const subtitle = skill ? undefined : draftSubtitle(item!);
  const preview = skill ? skill.description : draftPreview(item!);
  const imageSrc = item?.kind === 'image'
    ? ('data' in item ? `data:${item.mimeType};base64,${item.data}` : (item.blob && blobUrl ? blobUrl(item.blob) : undefined))
    : undefined;
  return (
    <Popover.Root open onOpenChange={onOpenChange}>
      <Popover.Portal>
        <Popover.Positioner anchor={anchor} side="top" align="start" width="lg">
          <Popover.Popup className="flex flex-col gap-2 p-2">
            <div className="flex min-w-0 items-center gap-1.5">
              {skill
                ? <SquareSlash className="size-icon shrink-0 text-command" strokeWidth={1.5} />
                : <RefIcon item={item!} />}
              <div className="flex min-w-0 flex-1 flex-col">
                <span className="truncate text-2 font-medium text-fg-1">{label}</span>
                {subtitle && subtitle !== label && <span className="truncate text-3 text-fg-3">{subtitle}</span>}
              </div>
            </div>
            {imageSrc
              ? <img src={imageSrc} alt={label} className="max-h-pop-sm max-w-full rounded-sm object-contain" />
              : preview && preview !== label && (
                <pre className="scroll-thin m-0 max-h-pop-sm overflow-y-auto rounded-sm bg-bg-0 px-2 py-1.5 font-mono text-3 whitespace-pre-wrap break-words text-fg-2">
                  {preview}
                </pre>
              )}
            <div className="flex flex-wrap items-center gap-1 border-t border-line pt-1.5">
              {onOpenSource && item && (
                <Button size="sm" variant="secondary" onClick={() => { onOpenChange(false); onOpenSource(); }}>
                  <ArrowUpRight className="size-icon" strokeWidth={1.5} />
                  <span>{item.kind === 'text' || item.kind === 'image' ? t('mention.preview') : t('mention.open')}</span>
                </Button>
              )}
              {onMoveToTray && (
                <Button size="sm" variant="secondary" kbd={macOS ? '⌥↑' : 'Alt+↑'} onClick={() => { onOpenChange(false); onMoveToTray(); }}>
                  <ArrowUpToLine className="size-icon" strokeWidth={1.5} />
                  <span>{t('mention.moveToTray')}</span>
                </Button>
              )}
              {onRemove && (
                <Button size="sm" variant="secondary" tone="danger" className="ml-auto" onClick={() => { onOpenChange(false); onRemove(); }}>
                  <Trash2 className="size-icon" strokeWidth={1.5} />
                  <span>{t('common.remove')}</span>
                </Button>
              )}
            </div>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
