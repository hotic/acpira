import { Fragment, memo, useContext, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { ImageIcon, Link2, MessageSquarePlus } from 'lucide-react';
import type { Draft } from '@acpira/shared/transcript';
import { t, useLocale } from '../i18n';
import { usePluginPieces } from '../pluginSlots';
import { runPluginAction } from '../plugins/MessageActions';
import { cn } from '../ui/cn';
import { Popover, ShellLayerContext } from '../ui/Popover';
import { repaintClearedRange } from '../ui/selection';
import { useMorph } from '../ui/useMorph';
import { CommentEditor } from './Quotes';
import { updateMainComposer } from './useComposerDraft';

type QuoteDraft = Extract<Draft, { kind: 'quote' }>;

interface Picked {
  range: Range;
  text: string;
}

const HIGHLIGHT = 'acpira-quote';

// The selection bar's buttons, Acpira's own and the plugins' (selection.actions) alike
const BAR_BUTTON = 'inline-flex h-ctl-sm items-center gap-1 rounded-sm px-2 text-3 font-medium text-fg-1 outline-none transition-colors hover:bg-active focus-visible:bg-active [&_svg]:size-icon [&_svg]:text-fg-3';
const BAR_RULE = 'my-gap-half w-px self-stretch bg-line';

// The transcript index of the message a selection starts in (data-turn on the user / agent message), if any
function turnOf(range: Range): number | undefined {
  const start = range.startContainer;
  const at = (start instanceof Element ? start : start.parentElement)?.closest<HTMLElement>('[data-turn]')?.dataset.turn;
  const n = at ? Number(at) : NaN;
  return Number.isInteger(n) ? n : undefined;
}

// Text selected inside the transcript
function pickIn(root: HTMLElement | null): Picked | undefined {
  const sel = document.getSelection();
  if (!root || !sel || sel.isCollapsed || sel.rangeCount === 0) return undefined;
  const selected = sel.getRangeAt(0);
  if (!root.contains(selected.commonAncestorContainer)) return undefined;
  const text = sel.toString().trim();
  if (!text) return undefined;
  // A paragraph selection can end inside the reply actions. Their buttons inflate the anchor
  // and leave no room for the toolbar at the bottom of the thread. Keep the native selection intact.
  const range = selected.cloneRange();
  const end = range.endContainer;
  const actions = (end instanceof Element ? end : end.parentElement)?.closest('[data-turn-actions]');
  if (actions && !actions.contains(range.startContainer)) range.setEndBefore(actions);
  return { range, text };
}

// Selecting text in the transcript raises a small toolbar over it (Codex's "Add to chat"): the quote goes into the main composer
// as an annotation at once, and the toolbar turns into an optional comment field for it. Enter keeps the comment, Escape / clicking
// away leaves the quote without one. `root` is the transcript content; selections elsewhere (composer, cards) are ignored.
// Plugins add their own buttons after Acpira's (selection.actions, docs/dev/plugins.md Interface): a frame never sees the
// page's selection, so the bar hands the selected text to the plugin's runtime method
export type QuoteAction = Picked & { index?: number; button: string; divider: string; close: () => void };

export const QuoteToolbar = memo(function QuoteToolbar({ root, session, onShare, onCopyLink, extra, floating }: {
  root: RefObject<HTMLElement | null>; session?: string; onShare?: (range: Range) => void;
  onCopyLink?: (range: Range, text: string) => void;
  floating?: boolean;
  extra?: (selection: QuoteAction) => React.ReactNode;
}) {
  useLocale();
  const [picked, setPicked] = useState<Picked>();
  const pickedRef = useRef(picked);
  pickedRef.current = picked;
  const [added, setAdded] = useState<QuoteDraft>();
  const addedRef = useRef(added);
  addedRef.current = added;
  const actions = usePluginPieces('selection.actions');
  const [busy, setBusy] = useState<string>();
  // The shell's own layer: the comment field's image preview covers the whole shell, not just the clipped quote layer
  const shellLayer = useContext(ShellLayerContext);
  // Set while that preview is open. The Lightbox and this popover both hear the same Escape keydown on the document, in either
  // order, so the flag is cleared only after the event has finished dispatching
  const previewing = useRef(false);
  const onPreview = (open: boolean) => {
    if (open) previewing.current = true;
    else window.setTimeout(() => { previewing.current = false; });
  };
  // The "Add to chat" button grows into the comment field
  const morph = useMorph<HTMLDivElement>(!!added);

  useEffect(() => {
    // Shown only once the pointer / keyboard gesture ends, so the toolbar never chases a drag in progress
    let timer = 0;
    const settle = () => {
      window.clearTimeout(timer);
      // After the click that ends a double-click word selection has landed
      timer = window.setTimeout(() => { if (!addedRef.current) setPicked(pickIn(root.current)); });
    };
    const onPointerDown = (e: PointerEvent) => {
      if ((e.target as Element | null)?.closest?.('[data-quote-toolbar]')) return;
      if (!addedRef.current) setPicked(undefined);
    };
    const onKeyUp = (e: KeyboardEvent) => { if (e.shiftKey || e.key === 'Shift' || ((e.metaKey || e.ctrlKey) && e.key === 'a')) settle(); };
    const onSelectionChange = () => { if (!addedRef.current && document.getSelection()?.isCollapsed) setPicked(undefined); };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('pointerup', settle);
    document.addEventListener('keyup', onKeyUp);
    document.addEventListener('selectionchange', onSelectionChange);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('pointerup', settle);
      document.removeEventListener('keyup', onKeyUp);
      document.removeEventListener('selectionchange', onSelectionChange);
    };
  }, [root]);

  const range = picked?.range;
  useLayoutEffect(() => {
    if (!added || !range) return;
    // The custom highlight keeps the quote painted while the comment field has focus.
    const registry = (globalThis.CSS as { highlights?: Map<string, unknown> } | undefined)?.highlights;
    const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight;
    if (!registry || !Highlight) return;
    registry.set(HIGHLIGHT, new Highlight(range));
    return () => {
      registry.delete(HIGHLIGHT);
      repaintClearedRange(document, range);
    };
  }, [added, range]);

  // The toolbar belongs to the transcript, so it lives in a clip layer over the thread instead of the shell layer: the composer
  // dock below and the header above are outside the layer, and its top edge follows the bottom of the prompt card of the exchange
  // holding the quote (stuck or not), so neither the composer nor the prompt card is ever covered by it
  const layer = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    // Check `range` before `offsetParent` so initial mount / idle renders never force a synchronous layout.
    if (!range) return;
    const el = layer.current;
    const region = el?.offsetParent;
    const thread = root.current?.closest<HTMLElement>('[data-thread]');
    if (!el || !region || !thread) return;
    const start = range.startContainer;
    const prompt = (start instanceof Element ? start : start.parentElement)?.closest('[data-exchange]')?.querySelector<HTMLElement>('[data-sticky-prompt]');
    // A quote taken from the prompt itself has nothing above it to give way to
    const cover = prompt && !prompt.contains(start) ? prompt : undefined;
    if (!cover) return;
    // Runs before the positioner's own scroll update reads the layer's offset
    const place = () => {
      const edge = cover.getBoundingClientRect().bottom;
      el.style.top = `${Math.max(0, edge - region.getBoundingClientRect().top)}px`;
      // A quote gone under the card hides the bare button like one scrolled out of the thread (data-anchor-hidden below)
      el.toggleAttribute('data-covered', !added && range.getBoundingClientRect().bottom <= edge);
    };
    place();
    thread.addEventListener('scroll', place, { passive: true });
    const observer = new ResizeObserver(place);
    observer.observe(thread);
    observer.observe(cover);
    return () => {
      thread.removeEventListener('scroll', place);
      observer.disconnect();
      el.style.top = '';
      el.removeAttribute('data-covered');
    };
  }, [range, root, added]);

  // A quote taken inside a nested scrollport (a thought body, command output, a long prompt) belongs to that layer: the bare
  // button rides on the selection's first line and leaves once that line scrolls out of the scrollport, instead of floating over
  // the rows around it (or flipping below the range) until the whole range is gone, which is all the positioner's own
  // anchor-hidden check sees. The thread itself is still handled by the clip layer and data-anchor-hidden
  useLayoutEffect(() => {
    if (!range || added) return;
    const el = layer.current;
    const thread = root.current?.closest<HTMLElement>('[data-thread]');
    if (!el || !thread) return;
    const ports: Element[] = [];
    const common = range.commonAncestorContainer;
    for (let node: Element | null = common instanceof Element ? common : common.parentElement; node && node !== thread; node = node.parentElement) {
      if (getComputedStyle(node).overflowY !== 'visible') ports.push(node);
    }
    if (!ports.length) return;
    const place = () => {
      let top = -Infinity;
      let bottom = Infinity;
      for (const port of ports) {
        const r = port.getBoundingClientRect();
        top = Math.max(top, r.top);
        bottom = Math.min(bottom, r.bottom);
      }
      // Half a line in still counts, so a line cut by the scrollport's edge (or its fade) keeps its button
      const inside = (line?: DOMRect) => !!line && (line.top + line.bottom) / 2 >= top && (line.top + line.bottom) / 2 <= bottom;
      const lines = [...range.getClientRects()].filter(r => r.width > 0 && r.height > 0);
      // Flipped below the range (no room above it in the shell), the button also stands on the last line
      const below = el.querySelector('[data-side]')?.getAttribute('data-side') === 'bottom';
      el.toggleAttribute('data-scrolled-out', !inside(lines[0]) || (below && !inside(lines.at(-1))));
    };
    place();
    const resize = new ResizeObserver(place);
    // The positioner settles its side after the scroll that moved the range, so a flip re-runs the check
    const flip = new MutationObserver(place);
    flip.observe(el, { subtree: true, attributes: true, attributeFilter: ['data-side'] });
    for (const port of ports) {
      port.addEventListener('scroll', place, { passive: true });
      resize.observe(port);
    }
    return () => {
      for (const port of ports) port.removeEventListener('scroll', place);
      resize.disconnect();
      flip.disconnect();
      el.removeAttribute('data-scrolled-out');
    };
  }, [range, root, added]);

  const close = () => {
    previewing.current = false;
    setAdded(undefined);
    setPicked(undefined);
  };
  const add = () => {
    if (!picked) return;
    const quote: QuoteDraft = { kind: 'quote', text: picked.text };
    // Hand off from the native selection before focusing the editor, so the two highlights never overlap.
    document.getSelection()?.removeAllRanges();
    updateMainComposer(d => [...d, quote], false, floating ? session : undefined);
    setAdded(quote);
  };
  const share = () => {
    if (!picked || !onShare) return;
    const selectedRange = picked.range.cloneRange();
    document.getSelection()?.removeAllRanges();
    close();
    onShare(selectedRange);
  };
  const copyLink = () => {
    if (!picked || !onCopyLink) return;
    const selectedRange = picked.range.cloneRange();
    const text = picked.text;
    document.getSelection()?.removeAllRanges();
    close();
    onCopyLink(selectedRange, text);
  };
  // The bar stays up, the button pulsing, until the plugin answers; then it goes with the selection, unless another
  // selection has taken the bar meanwhile
  const act = async (key: string, piece: (typeof actions)[number]) => {
    const at = picked;
    if (!at || !session || busy) return;
    setBusy(key);
    const turn = turnOf(at.range);
    await runPluginAction(piece, { session, ...(turn !== undefined ? { turn } : {}), text: at.text });
    setBusy(undefined);
    if (pickedRef.current === at && !addedRef.current) {
      document.getSelection()?.removeAllRanges();
      close();
    }
  };
  // Pasted screenshots join the prompt as ordinary image attachments, right after the quote they were pasted on
  const comment = (value: string, images: Draft[]) => {
    const quote = added;
    if (quote && (value || images.length)) {
      updateMainComposer(d => d.flatMap(x => (x === quote ? [value ? { ...quote, comment: value } : quote, ...images] : [x])), false, floating ? session : undefined);
    }
    document.getSelection()?.removeAllRanges();
    close();
  };

  return (
    <>
      {/* Sits under the plan dock and toasts (later siblings at the same z) and under every shell-layer overlay */}
      <div ref={layer} data-quote-layer className="pointer-events-none absolute inset-0 z-10 overflow-hidden data-[covered]:invisible data-[scrolled-out]:invisible" />
      <ShellLayerContext.Provider value={layer}>
        <Popover.Root open={!!picked} onOpenChange={(next, details) => {
          if (next) return;
          // The Escape belongs to the image preview: this popup's keydown handler hears it first (React bubbling through the
          // portal), so it lets the event go on to the preview's own document listener instead of swallowing it, and the
          // comment and its images stay
          if (details.reason === 'escape-key' && previewing.current) { details.cancel(); details.allowPropagation(); return; }
          close();
        }}>
          <Popover.Portal>
            {/* The bare button leaves once the quote has scrolled out of the thread; the comment field keeps its focus and is only clipped */}
            <Popover.Positioner side="top" align="center" width={added ? 'xl' : 'anchor'} className={cn('pointer-events-auto', !added && 'w-auto data-[anchor-hidden]:invisible')}
              // The clip layer already ends above the composer. Leave the full gap below the last line for the toolbar.
              collisionPadding={{ bottom: 0 }}
              anchor={range ? { getBoundingClientRect: () => range.getBoundingClientRect(), contextElement: range.startContainer.parentElement ?? undefined } : null}>
              <Popover.Popup ref={morph} data-quote-toolbar>
                {added
                  ? <ShellLayerContext.Provider value={shellLayer}>
                      <CommentEditor className="w-full bg-transparent" acceptImages submit={t('quote.saveComment')} onSave={comment} onPreview={onPreview} onCancel={() => { document.getSelection()?.removeAllRanges(); close(); }} />
                    </ShellLayerContext.Provider>
                  : <div className="flex items-center">
                      <button type="button"
                        data-part="quote-add"
                        aria-label={t('quote.add')}
                        // Pressing the button must not collapse the selection it acts on
                        onMouseDown={e => e.preventDefault()}
                        onClick={add}
                        className={BAR_BUTTON}>
                        <MessageSquarePlus strokeWidth={1.5} />
                        {t('quote.addShort')}
                      </button>
                      {onShare && (
                        <>
                          <span className={BAR_RULE} aria-hidden />
                          <button type="button"
                            data-part="quote-share"
                            onMouseDown={e => e.preventDefault()}
                            onClick={share}
                            className={BAR_BUTTON}>
                            <ImageIcon strokeWidth={1.5} />
                            {t('turn.share')}
                          </button>
                        </>
                      )}
                      {onCopyLink && (
                        <>
                          <span className={BAR_RULE} aria-hidden />
                          <button type="button"
                            data-part="quote-link"
                            title={t('turn.copyLink')}
                            aria-label={t('turn.copyLink')}
                            onMouseDown={e => e.preventDefault()}
                            onClick={copyLink}
                            className={BAR_BUTTON}>
                            <Link2 strokeWidth={1.5} />
                            {t('session.copy.link')}
                          </button>
                        </>
                      )}
                      {/* Only the toolbar tracks the clipped selection. Its ACP menu gets the same
                          room as the fork menu, including space over the dock and floating chats. */}
                      {picked && extra && <ShellLayerContext.Provider value={shellLayer}>
                        {extra({ ...picked, index: turnOf(picked.range), button: BAR_BUTTON, divider: BAR_RULE, close })}
                      </ShellLayerContext.Provider>}
                      {session && actions.map(p => {
                        const key = `${p.plugin}/${p.id}`;
                        return (
                          <Fragment key={key}>
                            <span className={BAR_RULE} aria-hidden />
                            <button type="button"
                              data-plugin-action={key}
                              title={p.title}
                              aria-busy={busy === key || undefined}
                              disabled={busy === key}
                              onMouseDown={e => e.preventDefault()}
                              onClick={() => void act(key, p)}
                              className={cn(BAR_BUTTON, 'max-w-pop-sm', busy === key && 'animate-pulse')}>
                              <span className="truncate">{p.title}</span>
                            </button>
                          </Fragment>
                        );
                      })}
                    </div>}
              </Popover.Popup>
            </Popover.Positioner>
          </Popover.Portal>
        </Popover.Root>
      </ShellLayerContext.Provider>
    </>
  );
});
