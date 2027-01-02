import { createContext, useContext, useRef, useState, type ClipboardEvent, type KeyboardEvent } from 'react';
import { ArrowDownToLine, Check, MessageSquareText, Pencil, Trash2 } from 'lucide-react';
import type { Draft } from '@acpira/shared/transcript';
import { t } from '../i18n';
import { cn } from '../ui/cn';
import { IconButton } from '../ui/Button';
import { Popover } from '../ui/Popover';
import { imeKey } from '../ui/ime';
import { Removable } from '../ui/Removable';
import { Lightbox } from '../markdown/Lightbox';
import { collectDrafts, collectImageSources, hiddenText, imageSources, pastedText, typeInto } from './drafts';
import { useActiveRefDrag } from './inlineDrag';

type ImageDraft = Extract<Draft, { kind: 'image' }>;

export const SideQuoteContext = createContext(false);

export interface QuoteItem {
  text: string;
  comment?: string;
}

// Quotes picked in the transcript collapse into one "N annotations" chip (as Codex shows them); hovering lists each quote with its remark.
// With handlers the list is editable (composer), without it is a read-only receipt (a sent turn)
export function QuoteChip({ quotes, onEdit, onRemove, onInsertInline }: {
  quotes: QuoteItem[];
  onEdit?: (index: number, comment: string) => void;
  onRemove?: (index: number) => void;
  onInsertInline?: (index: number) => void;
}) {
  const [open, setOpen] = useState(false);
  // An edit in progress keeps the card open even when the pointer wanders off it
  const [editing, setEditing] = useState<number>();
  const activeDrag = useActiveRefDrag();
  if (activeDrag && open) setOpen(false);
  const label = useContext(SideQuoteContext) ? t('sideChat.selected', { n: quotes.length }) : quotes.length === 1 ? t('quote.chipOne') : t('quote.chip', { n: quotes.length });
  return (
    <Popover.Root open={open || editing !== undefined} onOpenChange={next => { setOpen(next); if (!next) setEditing(undefined); }}>
      <Popover.Trigger openOnHover delay={120} closeDelay={250}
        render={<button type="button" data-open={open || undefined}
          className={cn(
            'inline-flex h-ctl-sm max-w-full min-w-0 shrink-0 items-center gap-1 rounded-sm bg-chip px-2 text-3 font-medium text-fg-2 outline-none',
            'hover:bg-chip-hover focus-visible:ring-1 focus-visible:ring-focus data-[open]:bg-chip-hover [&_svg]:size-icon [&_svg]:shrink-0 [&_svg]:text-fg-3',
          )}>
          <MessageSquareText strokeWidth={1.5} />
          <span className="truncate">{label}</span>
        </button>} />
      <Popover.Portal><Popover.Positioner side="top" align="start" width="xl"><Popover.Popup>
        <ol className="scroll-none flex max-h-pop flex-col gap-3 overflow-y-auto py-1">
          {quotes.map((q, i) => (
            <QuoteEntry key={i} index={i} quote={q} editing={editing === i}
              onInsertInline={onInsertInline && (() => { onInsertInline(i); if (quotes.length === 1) setOpen(false); })}
              onStartEdit={onEdit && (() => setEditing(i))}
              onSave={onEdit && (comment => { onEdit(i, comment); setEditing(undefined); })}
              onCancel={() => setEditing(undefined)}
              onRemove={onRemove && (() => { onRemove(i); setEditing(undefined); if (quotes.length === 1) setOpen(false); })} />
          ))}
        </ol>
      </Popover.Popup></Popover.Positioner></Popover.Portal>
    </Popover.Root>
  );
}

function QuoteEntry({ index, quote, editing, onInsertInline, onStartEdit, onSave, onCancel, onRemove }: {
  index: number;
  quote: QuoteItem;
  editing: boolean;
  onInsertInline?: () => void;
  onStartEdit?: () => void;
  onSave?: (comment: string) => void;
  onCancel: () => void;
  onRemove?: () => void;
}) {
  return (
    // Codex-style entry: muted index and captions, softer body text, no per-row hover fill so the card reads as one list
    <li className="group/quote flex gap-gap px-2">
      <span className="w-4 shrink-0 text-3 text-fg-3 tabular-nums">{index + 1}.</span>
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="text-3 text-fg-3">{t('quote.selected')}</span>
        <p className="line-clamp-5 text-2 whitespace-pre-wrap break-words text-fg-1">{quote.text}</p>
        {editing && onSave
          ? <CommentEditor className="mt-1.5" initial={quote.comment ?? ''} onSave={onSave} onCancel={onCancel} />
          : quote.comment && <>
              <span className="mt-2 text-3 text-fg-3">{t('quote.comment')}</span>
              <p className="text-2 whitespace-pre-wrap break-words text-fg-1">{quote.comment}</p>
            </>}
      </div>
      {(onInsertInline || onStartEdit || onRemove) && !editing && (
        <div className="flex shrink-0 items-start gap-0.5 opacity-0 transition-opacity group-hover/quote:opacity-100 group-focus-within/quote:opacity-100">
          {onInsertInline && <IconButton size="sm" title={t('mention.insertInline')} aria-label={t('mention.insertInline')} onMouseDown={e => e.preventDefault()} onClick={onInsertInline}><ArrowDownToLine /></IconButton>}
          {onStartEdit && <IconButton size="sm" title={t('quote.edit')} aria-label={t('quote.edit')} onClick={onStartEdit}><Pencil /></IconButton>}
          {onRemove && <IconButton size="sm" title={t('quote.remove')} aria-label={t('quote.remove')} onClick={onRemove}><Trash2 /></IconButton>}
        </div>
      )}
    </li>
  );
}

// One-line remark field shared by the card and the transcript toolbar: Enter saves, Shift+Enter breaks the line, Escape leaves it as it was.
// With `acceptImages` a pasted screenshot shows as a thumbnail under the text and is handed to `onSave` with it (Escape drops it too);
// clicking the thumbnail opens it in the Lightbox, and closing that returns the caret to the field. `onPreview` reports the Lightbox
// opening and closing, so a host popover can keep the Escape that closes the Lightbox from closing itself too.
// No focus ring: the field only exists while it is being typed in, so the caret is focus enough. `submit` adds a confirm
// button at the end of the line, labelled with it, for a field whose Enter is not obvious (the browser panel's pick)
export function CommentEditor({ initial = '', autoFocus = true, acceptImages = false, submit, className, onSave, onCancel, onPreview }: {
  initial?: string;
  autoFocus?: boolean;
  acceptImages?: boolean;
  submit?: string;
  className?: string;
  onSave: (comment: string, images: ImageDraft[]) => void;
  onCancel: () => void;
  onPreview?: (open: boolean) => void;
}) {
  const [value, setValue] = useState(initial);
  const [images, setImages] = useState<ImageDraft[]>([]);
  const [preview, setPreview] = useState<ImageDraft>();
  const field = useRef<HTMLTextAreaElement>(null);
  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (imeKey(e.nativeEvent)) return;
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); onSave(value.trim(), images); }
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onCancel(); }
  };
  // Images are taken (clipboard files, else the <img> copies in the HTML flavour); the text beside them still pastes into the field as usual,
  // typed here when it is not the event's text/plain (only in the HTML flavour, or withheld beside files: drafts.hiddenText)
  const onPaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const dt = e.clipboardData;
    const field = e.currentTarget;
    const text = pastedText(dt);
    if (text.trim() && text !== dt.getData('text/plain')) { e.preventDefault(); typeInto(field, text); }
    else if (!text.trim()) void hiddenText(dt)?.then(more => { if (more.trim()) typeInto(field, more); });
    if (!acceptImages) return;
    const files = [...dt.files].some(f => f.type.startsWith('image/'));
    const sources = files ? [] : imageSources(dt);
    if (!files && !sources.length) return;
    // Only the copied files' names (or nothing) as text: nothing to type
    if (!text.trim()) e.preventDefault();
    void (files ? collectDrafts(dt, '') : collectImageSources(sources)).then(({ drafts }) => {
      const more = drafts.filter((d): d is ImageDraft => d.kind === 'image');
      if (more.length) setImages(list => [...list, ...more]);
    });
  };
  return (
    <div className={cn('flex min-w-0 flex-col rounded-sm bg-bg-0', className)}>
      <div className="flex min-w-0 items-end">
      <textarea
        ref={field}
        rows={1}
        autoFocus={autoFocus}
        value={value}
        placeholder={t('quote.commentPlaceholder')}
        aria-label={t('quote.comment')}
        onChange={e => setValue(e.target.value)}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        className="scroll-none field-sizing-content max-h-[calc(6*var(--text-2-lh))] min-w-0 flex-1 resize-none bg-transparent px-2 py-1 text-2 text-fg-strong outline-none placeholder:text-fg-3"
      />
      {submit && <IconButton size="sm" title={submit} aria-label={submit} onClick={() => onSave(value.trim(), images)}><Check strokeWidth={1.5} /></IconButton>}
      </div>
      {images.length > 0 && (
        // Room above for the remove badges riding each thumbnail's corner
        <div className="flex flex-wrap gap-gap px-2 pt-1 pb-1.5">
          {images.map((img, i) => (
            <Removable key={i} label={t('common.removeNamed', { name: img.name ?? t('common.image') })}
              onRemove={() => setImages(list => list.filter((_, j) => j !== i))}>
              <button type="button" title={img.name} aria-label={t('common.previewImage', { name: img.name ?? t('common.image') })}
                onClick={() => { setPreview(img); onPreview?.(true); }}
                className="flex size-thumb shrink-0 cursor-zoom-in overflow-hidden rounded-sm bg-chip outline-none focus-visible:ring-1 focus-visible:ring-focus">
                <img src={`data:${img.mimeType};base64,${img.data}`} alt="" className="size-full object-cover" />
              </button>
            </Removable>
          ))}
        </div>
      )}
      {preview && <Lightbox src={`data:${preview.mimeType};base64,${preview.data}`} name={preview.name} mimeType={preview.mimeType}
        onClose={() => { setPreview(undefined); onPreview?.(false); field.current?.focus(); }} />}
    </div>
  );
}
