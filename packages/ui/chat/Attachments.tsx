import { useContext, useEffect, useRef, useState, type DragEvent, type ReactNode } from 'react';
import { ArrowUpToLine, CornerUpLeft, FileText, FileVideo, Folder, Image as ImageIcon, MessageSquareText, SquareDashedMousePointer, SquareSlash, TextSelect, X } from 'lucide-react';
import type { Attachment, Draft } from '@acpira/shared/transcript';
import { attachmentLabel, imageMimeOf } from '@acpira/shared/attachments';
import { parseSessionLink, sessionIdOfLink, type SessionLocator } from '@acpira/shared/sessionLinks';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { Dialog } from '../ui/Dialog';
import { cn } from '../ui/cn';
import { Removable } from '../ui/Removable';

export { Removable };
import { AnimatedImage } from '../markdown/AnimatedImage';
import { Lightbox } from '../markdown/Lightbox';
import { TextPeek } from './TextPeek';
import { isFolderUri } from './drafts';
import { BlobUrlContext, FileStagerContext, OpenBlobContext, OpenSessionContext, OpenToolFileContext, parseFileLink, type FileStager } from '../markdown/fileLinks';
import { QuoteChip } from './Quotes';
import { REF_DRAG_MIME, endRefDrag, getActiveRefDrag, startTrayDrag, startTraySkillDrag, useActiveRefDrag } from './inlineDrag';
import { draftToken } from './inlineRefs';

// An image open in the Lightbox: the source to show, the name for labels, and what its right-click menu needs
// (the MIME type for Copy image, an editor opener when the pixels are a stored blob)
interface Preview {
  src: string;
  name?: string;
  mimeType?: string;
  openInEditor?: () => void;
}

// The Lightbox state for an attachment image shown from `src`; a sent image's blob also opens in an editor tab
function previewOf(a: Named, src: string, openBlob?: (blob: string) => void): Preview {
  if (a.kind !== 'image') return { src, name: a.name };
  const blob = 'blob' in a ? a.blob : undefined;
  return { src, name: a.name, mimeType: a.mimeType, openInEditor: blob && openBlob ? () => openBlob(blob) : undefined };
}

// A text chip opened for reading; `url` doubles as the race token — a blob answer lands only while its peek is still the one on screen
interface Peek {
  name: string;
  // Shared context's remark, shown above the text
  comment?: string;
  url?: string;
  text?: string;
  failed?: boolean;
}

// Blob names are content hashes, so a fetched text never changes: reads are cached, failures are not. The cache is
// least-recently-used under a total size budget; a text larger than the budget alone is read but never kept, and the
// peek on screen holds its own copy, so an eviction never blanks an open card.
const BLOB_TEXT_BUDGET = 2 * 1024 * 1024; // UTF-16 code units, i.e. ~4 MiB of strings
const blobTexts = new Map<string, { text: Promise<string>; size: number }>();
let blobTextSize = 0;

function dropBlobText(url: string) {
  const entry = blobTexts.get(url);
  if (!entry) return;
  blobTexts.delete(url);
  blobTextSize -= entry.size;
}

function readBlobText(url: string): Promise<string> {
  const hit = blobTexts.get(url);
  if (hit) {
    // Re-insert so Map order stays least-recently-used first
    blobTexts.delete(url);
    blobTexts.set(url, hit);
    return hit.text;
  }
  const entry = { text: fetch(url).then(r => { if (!r.ok) throw new Error(String(r.status)); return r.text(); }), size: 0 };
  blobTexts.set(url, entry);
  entry.text.then(text => {
    if (blobTexts.get(url) !== entry) return;
    if (text.length > BLOB_TEXT_BUDGET) { dropBlobText(url); return; }
    entry.size = text.length;
    blobTextSize += entry.size;
    for (const key of blobTexts.keys()) {
      if (blobTextSize <= BLOB_TEXT_BUDGET) break;
      if (key !== url) dropBlobText(key);
    }
  }, () => { if (blobTexts.get(url) === entry) dropBlobText(url); });
  return entry.text;
}

// Shared open-a-text-attachment state for the chip rows below: `open` takes a draft's in-memory text, `openBlob` fetches a staged one
export function useTextPeek() {
  const [peek, setPeek] = useState<Peek | null>(null);
  const open = (name: string, text: string, comment?: string) => setPeek({ name, text, comment });
  const openBlob = (name: string, url: string, comment?: string) => {
    setPeek({ name, url, comment });
    readBlobText(url).then(
      text => setPeek(p => (p?.url === url ? { name, url, text, comment } : p)),
      () => setPeek(p => (p?.url === url ? { name, url, failed: true, comment } : p)),
    );
  };
  // Keyed on the blob url / the draft text itself so view state (raw vs rendered) resets between attachments
  const card = peek && <TextPeek key={peek.url ?? peek.text} name={peek.name} text={peek.text} failed={peek.failed} comment={peek.comment} onClose={() => setPeek(null)} />;
  return { open, openBlob, card };
}

// What a chip click does, by kind: a text draft shows its in-memory text, a staged text blob is fetched into the peek,
// a file opens in the editor (`openFile` only exists inside the thread context, so composer's file chips stay inert on their own).
// Images never come through here — they keep the Lightbox on `onPreview`
export function openFor(a: Draft | Attachment, ctx: {
  blobUrl?: (blob: string) => string;
  openFile?: (path: string, line?: number) => void;
  openSession?: (id: string, locator?: SessionLocator) => void;
  peek: { open: (name: string, text: string, comment?: string) => void; openBlob: (name: string, url: string, comment?: string) => void };
}): (() => void) | undefined {
  if (a.kind === 'text') {
    const comment = a.context?.comment;
    if ('text' in a) return () => ctx.peek.open(a.name, a.text, comment);
    const url = a.blob && ctx.blobUrl ? ctx.blobUrl(a.blob) : undefined;
    return url ? () => ctx.peek.openBlob(a.name, url, comment) : undefined;
  }
  // A session dragged in from the list (or pasted as a turn/excerpt link) opens that session at its target
  const session = a.kind === 'file' ? parseSessionLink(a.uri) : undefined;
  if (session) {
    const open = ctx.openSession;
    return open && (() => open(session.id, session));
  }
  // A folder link (a dropped folder) has nothing to open as a file
  if ((a.kind === 'file' || a.kind === 'selection') && ctx.openFile && !(a.kind === 'file' && isFolderUri(a.uri))) {
    const file = parseFileLink(a.uri);
    const open = ctx.openFile;
    const line = a.kind === 'selection' ? a.startLine : file?.line;
    if (file) return () => open(file.path, line);
  }
}

type Named = Exclude<Attachment | Draft, { kind: 'quote' }>;
type Quote = Extract<Attachment | Draft, { kind: 'quote' }>;

// Stable React key of a non-quote chip
function chipKey(a: Named, i: number): string {
  // Pasted OS files share the placeholder `attachment:` uri of their name, so two of them are told apart by position
  if (a.kind === 'file') return 'data' in a && a.data ? `${a.uri}-${i}` : a.uri;
  if (a.kind === 'selection') return `${a.uri}#${a.startLine}-${a.endLine}`;
  return ('blob' in a && a.blob) || `${a.name ?? a.kind}-${i}`;
}

// A session rides on the `file` kind as its acpira://session link, named by its title, so older engines and clients read it
const isSession = (a: Named) => a.kind === 'file' && !!sessionIdOfLink(a.uri);
const isImage = (a: Named) => a.kind === 'image' || (a.kind === 'file' && !isFolderUri(a.uri) && !isSession(a) && !!imageMimeOf(a.name));
const chipIcon = (a: Named) => (a.kind === 'selection' ? <TextSelect strokeWidth={1.5} />
  : a.kind === 'file' && isFolderUri(a.uri) ? <Folder strokeWidth={1.5} />
  : isSession(a) ? <MessageSquareText strokeWidth={1.5} />
  : a.kind === 'text' && a.context?.sourceId === 'acpira.sideChat' ? <CornerUpLeft strokeWidth={1.5} />
  : a.kind === 'text' && a.context ? <SquareDashedMousePointer strokeWidth={1.5} /> : undefined);
const chipTitle = (a: Named) => {
  if (a.kind === 'file') return 'data' in a && a.data ? a.name : a.uri;
  if (a.kind === 'selection') return `${a.uri}#L${a.startLine}-${a.endLine}`;
  // Shared context: the tool it came from, where, and the remark sent with it
  if (a.kind === 'text' && a.context) return [`${a.context.sourceName}: ${a.name}`, a.context.uri, a.context.comment].filter(Boolean).join('\n');
};

// Quotes and everything else, each with its index in the original list
function split<T extends Attachment | Draft>(items: readonly T[], indices?: readonly number[]) {
  const quotes: { item: Quote; index: number }[] = [];
  const named: { item: Exclude<T, { kind: 'quote' }>; index: number }[] = [];
  (indices ?? items.map((_, i) => i)).forEach(index => {
    const item = items[index]!;
    if (item.kind === 'quote') quotes.push({ item: item as Quote, index }); else named.push({ item: item as Exclude<T, { kind: 'quote' }>, index });
  });
  return { quotes, named };
}

// Whether an attachment row leads with a rounded pill (annotations or non-image file tag) rather than an image thumbnail
export function attachmentsPillLead(items: readonly (Attachment | Draft)[], indices?: readonly number[]): boolean {
  const { quotes, named } = split(items, indices);
  return quotes.length > 0 || (named.length > 0 && !isImage(named[0]!.item));
}

type VideoSource = { data: string; mimeType: string } | { load: () => Promise<string | undefined> };
type DraftVideo = { draft: Extract<Draft, { kind: 'file' }>; source: VideoSource };

// Videos are still file drafts. An OS drop or paste carries bytes; a workbench drop or @ mention carries a path.
function draftVideo(draft: Draft, load?: FileStager['loadAttachment'], blobUrl?: (blob: string) => string): DraftVideo | undefined {
  if (draft.kind !== 'file' || isFolderUri(draft.uri)) return;
  const ext = /\.(mp4|webm)$/i.exec(draft.name)?.[1]?.toLowerCase();
  if (!ext) return;
  if (draft.data !== undefined) return { draft, source: { data: draft.data, mimeType: `video/${ext}` } };
  if (!load || !blobUrl || !/^file:/i.test(draft.uri)) return;
  return { draft, source: { load: async () => {
    const blob = await load(draft.uri);
    return blob ? blobUrl(blob) : undefined;
  } } };
}

// The dialog owns the video source: resolve it only when opened, and release the player and any local URL on close.
function VideoPeek({ name, source, onClose }: { name: string; source: VideoSource; onClose: () => void }) {
  useLocale();
  const [src, setSrc] = useState<string | null>();
  const player = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    let live = true;
    let localUrl: string | undefined;
    const load = async () => {
      if ('load' in source) return source.load();
      // Keep the base64 out of the DOM and hand the browser a seekable Blob URL.
      const raw = atob(source.data);
      const bytes = new Uint8Array(raw.length);
      for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
      return localUrl = URL.createObjectURL(new Blob([bytes], { type: source.mimeType }));
    };
    void load().then(url => { if (live) setSrc(url ?? null); }, () => { if (live) setSrc(null); });
    return () => { live = false; if (localUrl) URL.revokeObjectURL(localUrl); };
  }, [source]);
  useEffect(() => {
    const el = player.current;
    if (!el) return;
    return () => {
      el.pause();
      if (!el.isConnected) { el.removeAttribute('src'); el.load(); }
    };
  }, [src]);

  return <Dialog.Root open modal onOpenChange={open => { if (!open) onClose(); }}>
    <Dialog.Portal>
      <Dialog.Popup aria-label={name} initialFocus finalFocus onScrimClick={onClose}
        className="absolute inset-0 z-40 flex items-center justify-center overflow-hidden bg-scrim p-page">
        <IconButton className="absolute top-page right-page" title={t('common.close')} aria-label={t('common.close')} onClick={onClose}><X strokeWidth={1.5} /></IconButton>
        {src
          ? <video ref={player} src={src} controls playsInline preload="metadata" aria-label={name}
              className="block max-h-(--lightbox-max-h) max-w-(--lightbox-max-w) rounded-md bg-code object-contain shadow-pop"
              onError={() => setSrc(null)}
              onLoadedMetadata={e => {
                // WebKit needs a seek to paint the first frame while paused, as in AgentVideo.
                if (!e.currentTarget.currentTime) e.currentTarget.currentTime = 0.001;
              }} />
          : <div role="status" className="rounded-md bg-bg-1 p-pad text-2 text-fg-2 shadow-pop">
              {t(src === null ? 'panel.error.media' : 'attach.loading')}
            </div>}
      </Dialog.Popup>
    </Dialog.Portal>
  </Dialog.Root>;
}

// Composer images use individual thumbnails; other attachments keep compact file labels.
// An inline editor's retained attachments (`before`) share this one wrapping row, so a newly pasted image lands beside them instead of on a second row.
// Quotes from the transcript lead the row as one annotations chip; its corner button drops them all, the card edits or removes one
export function DraftChips({
  drafts, skills, before, beforePill, onRemove, onUpdate, onMoveToInline, onDropFromInline,
  onRemoveSkill, onMoveSkillToInline, onDropSkillFromInline, className,
}: {
  drafts: Draft[];
  // Slash skills staged in the top tray (draggable inline into text, prefixed on send if left staged)
  skills?: string[];
  before?: ReactNode;
  // Whether `before` leads with a rounded pill (so retained attachments keep the same --spacing-draft-chip alignment)
  beforePill?: boolean;
  onRemove?: (indices: number[]) => void;
  onUpdate?: (index: number, draft: Draft) => void;
  // Move a staged top-tray draft inline into the composer text at the caret
  onMoveToInline?: (index: number) => void;
  // Receive an inline pill dragged upward onto the top tray
  onDropFromInline?: (span: { start: number; end: number; token: string }, draft?: Draft) => void;
  onRemoveSkill?: (index: number) => void;
  onMoveSkillToInline?: (index: number) => void;
  onDropSkillFromInline?: (span: { start: number; end: number; token: string }, name: string) => void;
  // Replaces the composer's padding (a question card passes p-0 to align with its own px-card-pad; inline editors pass
  // pt-gap to match UserMessage's py-gap while keeping px-draft-chip / px-pad). Pill-led rows align with leading
  // /command and @summon pills (--pad - --mark-overhang) while image-led rows stay on the --pad content spine
  className?: string;
}) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const [video, setVideo] = useState<DraftVideo>();
  const [dropOver, setDropOver] = useState(false);
  const peek = useTextPeek();
  const openFile = useContext(OpenToolFileContext);
  const openSession = useContext(OpenSessionContext);
  const loadAttachment = useContext(FileStagerContext)?.loadAttachment;
  const blobUrl = useContext(BlobUrlContext);
  const activeDrag = useActiveRefDrag();
  const receivingSkill = activeDrag?.from === 'inlineSkill' && !!onDropSkillFromInline;
  const receivingRef = activeDrag?.from === 'inline' && !!onDropFromInline;
  const receivingInline = receivingRef || receivingSkill;
  if (video && !drafts.includes(video.draft)) setVideo(undefined);
  if (!receivingInline && dropOver) setDropOver(false);
  if (!drafts.length && !skills?.length && !before && !receivingInline) return null;
  const { quotes, named } = split(drafts);
  const pillLead = before ? !!beforePill : (quotes.length > 0 || !!skills?.length || (named.length > 0 && !isImage(named[0]!.item)) || receivingInline);
  const startDrag = (index: number, draft: Draft, e: DragEvent) => {
    startTrayDrag(index, draft);
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData(REF_DRAG_MIME, JSON.stringify({ from: 'tray', index }));
    e.dataTransfer.setData('text/plain', draftToken(draft));
  };
  const startSkillDrag = (index: number, name: string, e: DragEvent) => {
    startTraySkillDrag(index, name);
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData(REF_DRAG_MIME, JSON.stringify({ from: 'traySkill', index, name }));
    e.dataTransfer.setData('text/plain', `/${name}`);
  };
  const onTrayDragOver = (e: DragEvent) => {
    const drag = getActiveRefDrag();
    const ok = (drag?.from === 'inline' && !!onDropFromInline) || (drag?.from === 'inlineSkill' && !!onDropSkillFromInline);
    if (!ok) return;
    e.preventDefault();
    e.stopPropagation();
    e.dataTransfer.dropEffect = 'move';
    setDropOver(true);
  };
  const onTrayDragLeave = (e: DragEvent) => {
    if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropOver(false);
  };
  const onTrayDrop = (e: DragEvent) => {
    const drag = getActiveRefDrag();
    if (!drag) return;
    if (drag.from === 'inline' && onDropFromInline) {
      e.preventDefault();
      e.stopPropagation();
      setDropOver(false);
      endRefDrag();
      onDropFromInline(drag.span, drag.draft);
    } else if (drag.from === 'inlineSkill' && onDropSkillFromInline) {
      e.preventDefault();
      e.stopPropagation();
      setDropOver(false);
      endRefDrag();
      onDropSkillFromInline(drag.span, drag.name);
    }
  };
  return (
    <div
      onDragOver={onTrayDragOver}
      onDragLeave={onTrayDragLeave}
      onDrop={onTrayDrop}
      className={cn(
        'flex flex-wrap items-start gap-chip-gap transition-colors',
        pillLead ? 'px-draft-chip pt-draft-chip' : 'px-pad pt-3',
        receivingInline && 'rounded-t-lg pb-1',
        dropOver && (receivingSkill ? 'bg-command/10' : 'bg-reference/10'),
        className,
      )}
    >
      {before}
      {quotes.length > 0 && (
        <Removable
          label={t('quote.removeAll')}
          onRemove={onRemove ? () => onRemove(quotes.map(q => q.index)) : undefined}
          onInsert={onMoveToInline && quotes.length === 1 ? () => onMoveToInline(quotes[0]!.index) : undefined}
        >
          <span
            draggable={!!onMoveToInline && quotes.length === 1}
            onDragStart={onMoveToInline && quotes.length === 1 ? e => startDrag(quotes[0]!.index, quotes[0]!.item, e) : undefined}
            onDragEnd={endRefDrag}
            className={cn(
              'tray-drag-chip inline-flex max-w-full min-w-0 transition-opacity',
              onMoveToInline && quotes.length === 1 && 'cursor-grab active:cursor-grabbing',
              activeDrag?.from === 'tray' && activeDrag.index === quotes[0]!.index && 'opacity-40',
            )}
          >
            <QuoteChip quotes={quotes.map(q => q.item)}
              onInsertInline={onMoveToInline && (i => onMoveToInline(quotes[i]!.index))}
              onEdit={onUpdate && ((i, comment) => { const q = quotes[i]!; onUpdate(q.index, { ...q.item, comment: comment || undefined }); })}
              onRemove={onRemove && (i => onRemove([quotes[i]!.index]))} />
          </span>
        </Removable>
      )}
      {skills?.map((name, i) => (
        <Removable
          key={`skill:${name}:${i}`}
          label={t('common.removeNamed', { name: `/${name}` })}
          onRemove={onRemoveSkill ? () => onRemoveSkill(i) : undefined}
          onInsert={onMoveSkillToInline ? () => onMoveSkillToInline(i) : undefined}
        >
          <span
            draggable={!!onMoveSkillToInline}
            onDragStart={onMoveSkillToInline ? e => startSkillDrag(i, name, e) : undefined}
            onDragEnd={endRefDrag}
            title={`/${name}`}
            className={cn(
              'tray-drag-chip inline-flex h-ctl-sm max-w-full min-w-0 shrink-0 items-center gap-1 rounded-sm bg-command/15 px-2 font-mono text-3 font-medium text-command transition-[background-color,opacity] hover:bg-command/25',
              onMoveSkillToInline && 'cursor-grab active:cursor-grabbing',
              activeDrag?.from === 'traySkill' && activeDrag.index === i && 'opacity-40',
            )}
          >
            <SquareSlash className="size-icon shrink-0" strokeWidth={1.5} />
            <span className="truncate">/{name}</span>
          </span>
        </Removable>
      ))}
      {named.map(({ item: d, index: i }) => {
        const playable = draftVideo(d, loadAttachment, blobUrl);
        return (
          <Removable
            key={chipKey(d, i)}
            label={t('common.removeNamed', { name: attachmentLabel(d) ?? t('common.image') })}
            onRemove={onRemove ? () => onRemove([i]) : undefined}
            onInsert={onMoveToInline ? () => onMoveToInline(i) : undefined}
          >
            <AttachmentTag
              thumbnail
              draggable={!!onMoveToInline}
              dragging={activeDrag?.from === 'tray' && activeDrag.index === i}
              onDragStart={onMoveToInline ? e => startDrag(i, d, e) : undefined}
              onDragEnd={onMoveToInline ? endRefDrag : undefined}
              name={attachmentLabel(d)}
              image={isImage(d)}
              icon={playable ? <FileVideo strokeWidth={1.5} /> : chipIcon(d)}
              title={chipTitle(d)}
              src={d.kind === 'image' ? `data:${d.mimeType};base64,${d.data}` : undefined}
              onPreview={src => setPreview(previewOf(d, src))}
              onOpen={playable ? () => setVideo(playable) : openFor(d, { openFile, openSession, peek })}
            />
          </Removable>
        );
      })}
      {receivingInline && (
        <span className={cn(
          'inline-flex h-ctl-sm items-center gap-1 rounded-sm border border-dashed px-2 text-3 transition-colors',
          dropOver
            ? (receivingSkill ? 'border-command bg-command/15 text-command' : 'border-reference bg-reference/15 text-reference')
            : 'border-line-strong text-fg-3',
        )}>
          <ArrowUpToLine className="size-icon shrink-0" strokeWidth={1.5} />
          <span>{t('mention.dropToTray')}</span>
        </span>
      )}
      {preview && <Lightbox {...preview} onClose={() => setPreview(null)} />}
      {video && <VideoPeek name={video.draft.name} source={video.source} onClose={() => setVideo(undefined)} />}
      {peek.card}
    </div>
  );
}

// Sent images reuse the editor thumbnails and wrap to the available width.
// Names remain in tooltips; non-image attachments keep their file labels.
export function TurnAttachments({ attachments, blobUrl }: { attachments: Attachment[]; blobUrl?: (blob: string) => string }) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const peek = useTextPeek();
  const openFile = useContext(OpenToolFileContext);
  const openBlob = useContext(OpenBlobContext);
  const openSession = useContext(OpenSessionContext);
  const { quotes, named } = split(attachments);
  const pillLead = quotes.length > 0 || (named.length > 0 && !isImage(named[0]!.item));
  return (
    <div className={cn('flex shrink-0 flex-wrap items-start gap-chip-gap', pillLead && '-mx-mark-overhang')}>
      {quotes.length > 0 && <QuoteChip quotes={quotes.map(q => q.item)} />}
      {named.map(({ item: a, index: i }) => (
        <AttachmentTag
          key={chipKey(a, i)}
          thumbnail
          name={attachmentLabel(a)}
          image={isImage(a)}
          icon={chipIcon(a)}
          src={a.kind === 'image' && blobUrl && a.blob ? blobUrl(a.blob) : undefined}
          mimeType={a.kind === 'image' ? a.mimeType : undefined}
          title={chipTitle(a)}
          onPreview={src => setPreview(previewOf(a, src, openBlob))}
          onOpen={openFor(a, { blobUrl, openFile, openSession, peek })}
        />
      ))}
      {preview && <Lightbox {...preview} onClose={() => setPreview(null)} />}
      {peek.card}
    </div>
  );
}

// Attachments of a queued prompt, inline before its text: images as square tiles (the "little grid" Cursor shows), the rest as the usual pill
export function AttachmentTiles({ attachments, blobUrl }: { attachments: Attachment[]; blobUrl?: (blob: string) => string }) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const peek = useTextPeek();
  const openBlob = useContext(OpenBlobContext);
  const openSession = useContext(OpenSessionContext);
  return (
    <span className="flex shrink-0 self-center items-center gap-1">
      {split(attachments).quotes.length > 0 && <QuoteChip quotes={split(attachments).quotes.map(q => q.item)} />}
      {split(attachments).named.map(({ item: a, index: i }) => {
        const key = chipKey(a, i);
        const src = a.kind === 'image' && blobUrl && a.blob ? blobUrl(a.blob) : undefined;
        return src
          ? <button key={key} type="button" title={a.name} aria-label={t('common.previewImage', { name: a.name ?? t('common.image') })} onClick={() => setPreview(previewOf(a, src, openBlob))}
              className="relative flex size-lead shrink-0 cursor-zoom-in overflow-hidden rounded-xs outline-none hover:ring-1 hover:ring-fg-3 focus-visible:ring-1 focus-visible:ring-focus">
              <AnimatedImage src={src} mimeType={a.kind === 'image' ? a.mimeType : undefined} alt="" fit="cover" className="size-full object-cover" />
            </button>
          : <AttachmentTag key={key} name={attachmentLabel(a)} image={isImage(a)} icon={chipIcon(a)} title={chipTitle(a)}
              onOpen={openFor(a, { blobUrl, openSession, peek })} />;
      })}
      {preview && <Lightbox {...preview} onClose={() => setPreview(null)} />}
      {peek.card}
    </span>
  );
}

// Retained attachments share the draft thumbnails, including the corner removal button.
// Renders bare items: the Composer places them at the head of the `DraftChips` row, so kept and new attachments wrap together.
export function EditAttachments({ attachments, retained, blobUrl, disabled, onRemove }: {
  attachments: Attachment[]; retained: number[]; blobUrl?: (blob: string) => string; disabled?: boolean; onRemove: (index: number) => void;
}) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const peek = useTextPeek();
  const openFile = useContext(OpenToolFileContext);
  const openBlob = useContext(OpenBlobContext);
  const openSession = useContext(OpenSessionContext);
  if (!retained.length) return null;
  const { quotes, named } = split(attachments, retained);
  return (
    <>
      {quotes.length > 0 && (
        <Removable disabled={disabled} label={t('quote.removeAll')} onRemove={() => { for (const q of quotes) onRemove(q.index); }}>
          <QuoteChip quotes={quotes.map(q => q.item)} onRemove={disabled ? undefined : i => onRemove(quotes[i]!.index)} />
        </Removable>
      )}
      {named.map(({ item: attachment, index: i }) => {
        const src = attachment.kind === 'image' && blobUrl && attachment.blob ? blobUrl(attachment.blob) : undefined;
        return <Removable key={i} disabled={disabled} label={t('common.removeNamed', { name: attachmentLabel(attachment) ?? t('common.image') })} onRemove={() => onRemove(i)}>
          <AttachmentTag thumbnail name={attachmentLabel(attachment)} src={src} mimeType={attachment.kind === 'image' ? attachment.mimeType : undefined}
            image={isImage(attachment)} icon={chipIcon(attachment)}
            title={chipTitle(attachment)}
            onPreview={src => setPreview(previewOf(attachment, src, openBlob))}
            onOpen={openFor(attachment, { blobUrl, openFile, openSession, peek })} />
        </Removable>;
      })}
      {preview && <Lightbox {...preview} onClose={() => setPreview(null)} />}
      {peek.card}
    </>
  );
}

function AttachmentTag({ name = 'image.png', src, mimeType, image, icon, title, thumbnail, draggable, dragging, onDragStart, onDragEnd, onPreview, onOpen }: {
  name?: string;
  src?: string;
  mimeType?: string;
  image: boolean;
  // Replaces the file glyph (an editor selection)
  icon?: ReactNode;
  title?: string;
  thumbnail?: boolean;
  draggable?: boolean;
  dragging?: boolean;
  onDragStart?: (e: DragEvent<HTMLElement>) => void;
  onDragEnd?: () => void;
  onPreview?: (src: string) => void;
  onOpen?: () => void;
}) {
  const click = src && onPreview ? () => onPreview(src) : onOpen;
  const Tag = click ? 'button' : 'span';
  return (
    <Tag
      type={click ? 'button' : undefined}
      title={title ?? name}
      aria-label={src ? t('common.previewImage', { name }) : click ? t('attach.view', { name }) : undefined}
      draggable={draggable}
      onDragStart={onDragStart}
      onDragEnd={onDragEnd}
      onClick={click}
      className={cn(
        'inline-flex max-w-full min-w-0 shrink-0 items-center rounded-sm bg-chip text-fg-2 transition-opacity [&_svg]:size-icon [&_svg]:shrink-0 [&_svg]:text-fg-3',
        draggable && 'tray-drag-chip',
        dragging && 'opacity-40',
        // `relative`: a GIF thumbnail's video covers the image (AnimatedImage)
        thumbnail && image ? 'relative size-thumb justify-center overflow-hidden' : 'h-ctl-sm gap-1 px-2 text-3 font-medium',
        click && 'outline-none hover:bg-chip-hover focus-visible:ring-1 focus-visible:ring-focus active:bg-active',
        draggable ? 'cursor-grab active:cursor-grabbing' : src ? 'cursor-zoom-in' : click && 'cursor-pointer',
      )}
    >
      {src
        ? thumbnail && image
          ? <AnimatedImage src={src} mimeType={mimeType} alt="" fit="cover" draggable={false} className="size-full object-cover" />
          : <img src={src} alt="" draggable={false} className="size-icon-ctl shrink-0 rounded-xs object-cover" />
        : image ? <ImageIcon strokeWidth={1.5} /> : icon ?? <FileText strokeWidth={1.5} />}
      {!(thumbnail && image) && <span className="truncate">{name}</span>}
    </Tag>
  );
}
