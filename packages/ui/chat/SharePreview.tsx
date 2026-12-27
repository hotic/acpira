import { useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode, type Ref } from 'react';
import { ContextMenu } from '@base-ui/react/context-menu';
import { Copy, Download } from 'lucide-react';
import { brandColor } from '@acpira/shared/models';
import { t, useLocale } from '../i18n';
import { Dialog } from '../ui/Dialog';
import { cn } from '../ui/cn';
import { optionClass } from '../ui/DropdownMenu';
import { ShellLayerContext, popupClass } from '../ui/Overlay';
import { hostImageSave } from '../vscodeApi';
import { AgentMark } from './AgentMark';
import { useImageZoom } from '../markdown/Lightbox';
import { ModelMark } from './ModelMark';
import { MarkSvg } from '../chrome/marks';
import { blobToDataUrl, renderShareCard, shareFileName } from './shareCapture';
import type { ShareMeta } from './turnActionHelpers';

const contextMenuCollision = { side: 'flip', align: 'flip', fallbackAxisSide: 'none' } as const;
const positionerClass = 'z-50 w-max min-w-pop-sm';

export interface SharePayload {
  meta: ShareMeta;
  node: HTMLElement;
}

// Screenshot card in two layers: the reply is a raised sheet on a darker frame, and the frame carries a minimal one-line
// watermark footer naming Acpira on the left and the model on the right (plus a subtle vendor-tinted corner glow).
export function ShareCard({ ref, meta, node, children }: {
  ref?: Ref<HTMLDivElement>;
  meta: ShareMeta;
  node?: HTMLElement;
  children?: ReactNode;
}) {
  useLocale();
  const mountRef = useRef<HTMLDivElement>(null);
  const vendorColor = brandColor(meta.brand);

  useLayoutEffect(() => {
    const slot = mountRef.current;
    if (!slot || !node) return;
    slot.replaceChildren(node);
    return () => { slot.replaceChildren(); };
  }, [node]);

  return (
    <div
      ref={ref}
      data-share-card
      style={vendorColor ? ({ '--share-tint': vendorColor } as CSSProperties) : undefined}
      className="acp-share-card flex w-full min-w-0 flex-col overflow-hidden rounded-lg border border-conversation-line px-share-frame pt-share-frame pb-px text-fg-1"
    >
      <div
        data-share-body
        className="acp-share-body flex min-w-0 flex-col rounded-md border p-pad"
      >
        {node ? <div ref={mountRef} className="flex min-w-0 flex-col" /> : children}
      </div>
      <div
        data-share-watermark
        className="flex min-w-0 items-center justify-between gap-gap px-share-mark-x py-pad text-4 text-fg-2 opacity-85 select-none"
      >
        <div className="flex min-w-0 items-center gap-chip-gap">
          <MarkSvg id="acpira" name="Acpira" className="size-icon shrink-0 text-fg-3" />
          <span className="truncate font-medium text-fg-2">Acpira</span>
        </div>
        <div className="flex shrink-0 items-center gap-chip-gap">
          {meta.model ? (
            <span className="inline-flex shrink-0 items-center text-fg-2" style={vendorColor ? { color: vendorColor } : undefined}>
              <ModelMark family={meta.model} brand={meta.brand} colored className="size-icon shrink-0" />
            </span>
          ) : (
            <AgentMark id={meta.agentId} name={meta.agentName} className="size-icon shrink-0 text-fg-3" />
          )}
          <span className="font-medium text-fg-2">{meta.model ?? meta.agentName}</span>
        </div>
      </div>
    </div>
  );
}

// Frameless screenshot overlay: only the finished canvas floats over the scrim, scaled to fit whole;
// wheel zooms (drag to pan while zoomed, double-click to reset), right-clicking opens Copy image and Save image.
export function SharePreviewDialog({ payload, onClose }: {
  payload: SharePayload;
  onClose: () => void;
}) {
  useLocale();
  const layer = useContext(ShellLayerContext);
  const [card, setCard] = useState<HTMLDivElement | null>(null);
  const [rendered, setRendered] = useState<{ payload: SharePayload; shot: Awaited<ReturnType<typeof renderShareCard>> }>();
  const shot = rendered?.payload === payload ? rendered.shot : undefined;
  const zoom = useImageZoom(shot ? 'ready' : undefined, { commitScale: true });
  const { targetRef } = zoom;

  // The portal mounts after its parent. Start as soon as the card has its contents, then reveal the
  // canvas in one frame. A dismissed or superseded capture must never paint over a newer shot.
  useEffect(() => {
    const canvas = targetRef.current;
    if (!card || !(canvas instanceof HTMLCanvasElement)) return;
    const controller = new AbortController();
    void renderShareCard(card, canvas, controller.signal).then(result => {
      if (!controller.signal.aborted) setRendered({ payload, shot: result });
    }).catch(() => {});
    return () => controller.abort();
  }, [card, payload, targetRef]);

  const onCopy = useCallback(() => {
    if (!shot) return;
    if (!navigator.clipboard?.write || typeof ClipboardItem === 'undefined') return;
    const pending = shot.png();
    void navigator.clipboard.write([new ClipboardItem({ 'image/png': pending })]).catch(() => {});
  }, [shot]);

  const onSave = useCallback(async () => {
    if (!shot) return;
    const fileName = shareFileName(payload.meta.sessionTitle);
    try {
      const blob = await shot.png();
      const saveHost = hostImageSave();
      if (saveHost) {
        const bytes = new Uint8Array(await blob.arrayBuffer());
        await saveHost(bytes, fileName);
        return;
      }
      const dataUrl = await blobToDataUrl(blob);
      const link = document.createElement('a');
      link.href = dataUrl;
      link.download = fileName;
      link.click();
    } catch { /* Dismissed or save failed */ }
  }, [shot, payload.meta.sessionTitle]);

  return (
    <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Popup
          ref={zoom.surfaceRef}
          aria-label={t('share.title')}
          onScrimClick={zoom.onBackdropClick(onClose)}
          className="absolute inset-0 z-40 flex touch-none items-center justify-center overflow-hidden bg-scrim p-page backdrop-blur-xs"
        >
          {/* Capture source: laid out at the chat column width but never painted */}
          <div aria-hidden className="pointer-events-none invisible absolute inset-0 flex items-center justify-center p-page">
            <div className="w-chat-column max-w-full">
              <ShareCard ref={setCard} meta={payload.meta} node={payload.node} />
            </div>
          </div>
          <ContextMenu.Root>
            <ContextMenu.Trigger
              render={
                <canvas
                  ref={targetRef as Ref<HTMLCanvasElement>}
                  data-share-dialog={shot ? true : undefined}
                  data-share-image={shot ? true : undefined}
                  role="img"
                  aria-label={payload.meta.sessionTitle}
                  onClick={e => e.stopPropagation()}
                  onDoubleClick={e => { e.stopPropagation(); zoom.reset(); }}
                  onPointerDown={zoom.onPointerDown}
                  style={shot ? ({ '--share-w': `${shot.width}px` } as CSSProperties) : undefined}
                  className={shot ? cn(
                    'acp-share-stage block h-auto max-h-full w-auto shrink-0 rounded-lg shadow-pop select-none',
                    zoom.canPan && (zoom.dragging ? 'cursor-grabbing' : 'cursor-grab'),
                  ) : 'hidden'}
                />
              }
            />
            <ContextMenu.Portal container={layer?.current ?? undefined}>
              <ContextMenu.Positioner className={positionerClass} collisionAvoidance={contextMenuCollision} collisionBoundary={layer?.current ?? undefined}>
                <ContextMenu.Popup finalFocus={false} className={popupClass} onClick={e => e.stopPropagation()}>
                  <ContextMenu.Item data-part="share-copy" onClick={onCopy} className={optionClass}>
                    <Copy className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />
                    {t('image.copy')}
                  </ContextMenu.Item>
                  <ContextMenu.Item data-part="share-save" onClick={() => void onSave()} className={optionClass}>
                    <Download className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />
                    {t('share.saveImage')}
                  </ContextMenu.Item>
                </ContextMenu.Popup>
              </ContextMenu.Positioner>
            </ContextMenu.Portal>
          </ContextMenu.Root>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
