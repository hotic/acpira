import { useContext, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { imageMimeOf } from '@acpira/shared/attachments';
import type { PluginSlot } from '@acpira/shared/plugins';
import { t } from '../i18n';
import { SandboxFrame } from '../plugins/SandboxFrame';
import { Button } from '../ui/Button';
import { cn } from '../ui/cn';
import { ImageMenu } from '../markdown/ImageMenu';
import { setImageRendering, useImageRendering } from '../markdown/imageRendering';
import { useImageZoom } from '../markdown/Lightbox';
import { BlobUrlContext } from '../markdown/fileLinks';
import { project } from './api';
import { nameOf, type MediaKind } from './files';

// A read error as the viewer says it
export function readError(error: string): string {
  if (error === 'missing') return t('panel.error.missing');
  if (error === 'binary') return t('panel.error.binary');
  if (error === 'tooLarge') return t('panel.error.tooLarge');
  if (error === 'outside') return t('panel.error.outside');
  return t('panel.error.other', { error });
}

// What the viewer says in place of the file (a read error, media it cannot play), with the system's own app or a
// remote download as a way out
export function Notice({ text, onOpenDefault, onDownload }: { text: string; onOpenDefault?: () => void; onDownload?: () => void }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-gap px-page text-center text-2 text-fg-3">
      {text}
      {onOpenDefault
        ? <Button onClick={onOpenDefault}>{t('panel.openDefault')}</Button>
        : onDownload && <Button onClick={onDownload}>{t('file.download')}</Button>}
    </div>
  );
}

// How far a picture zooms past its fitted size whatever its own (an icon a few dozen pixels wide still fills the pane),
// and what a click multiplies it by
const IMAGE_MAX_ZOOM = 16;
const IMAGE_CLICK_ZOOM = 2;

// A picture zoomed where it stands, not in the chat's Lightbox: a click steps in at the pointer and, at the limit, back
// to the fitted size (Alt-click steps out), the wheel or a pinch zooms freely and a drag pans. `vector`: an SVG, which
// stays smooth however far in
function ZoomImage({ src, name, path, mimeType, vector, onLoad, onError }: {
  src: string;
  name: string;
  path?: string;
  mimeType?: string;
  vector?: boolean;
  onLoad?: (img: HTMLImageElement) => void;
  onError?: () => void;
}) {
  // A shared setting: every picture keeps the scaling last chosen from any image menu
  const rendering = useImageRendering();
  const zoom = useImageZoom(src, {
    maxScale: IMAGE_MAX_ZOOM,
    commitScale: true,
    // Written to the picture itself: the zoom's own writes never render either
    onViewChange: () => {
      const img = zoom.imgRef.current;
      if (!img) return;
      const scale = zoom.getScale();
      img.toggleAttribute('data-maxed', scale >= zoom.getMaxScale() - 0.01);
    },
  });
  return (
    <div ref={zoom.surfaceRef} className="flex min-h-0 min-w-0 flex-1 touch-none items-center justify-center overflow-hidden p-pad">
      <button
        type="button"
        title={name}
        aria-label={t('common.previewImage', { name })}
        onClick={e => {
          // The end of a pan is no click
          if (zoom.consumeDrag()) return;
          // A key press has no pointer: the picture's middle holds
          const at: [number?, number?] = e.detail ? [e.clientX, e.clientY] : [];
          const scale = zoom.getScale();
          if (e.altKey) zoom.zoomTo(Math.max(1, scale / IMAGE_CLICK_ZOOM), ...at);
          else if (scale >= zoom.getMaxScale() - 0.01) zoom.reset();
          else zoom.zoomTo(scale * IMAGE_CLICK_ZOOM, ...at);
        }}
        className="flex max-h-full max-w-full items-center justify-center overflow-visible rounded-md outline-none focus-visible:ring-1 focus-visible:ring-focus"
      >
        <ImageMenu
          src={src}
          mimeType={mimeType}
          path={path}
          rendering={vector ? undefined : rendering}
          onRenderingChange={vector ? undefined : setImageRendering}
        >
          <img ref={zoom.imgRef} src={src} alt={name} draggable={false} onPointerDown={zoom.onPointerDown} onError={onError}
            data-image-rendering={vector ? undefined : rendering}
            onLoad={e => onLoad?.(e.currentTarget)}
            className={cn(
              'max-h-full max-w-full object-contain select-none',
              !vector && rendering === 'nearest' && '[image-rendering:pixelated]',
              zoom.dragging ? 'cursor-grabbing' : 'cursor-zoom-in data-maxed:cursor-zoom-out',
            )} />
        </ImageMenu>
      </button>
    </div>
  );
}

// An SVG drawn from its source: as an image, so its scripts never run
export function SvgPreview({ text, name, path }: { text: string; name: string; path: string }) {
  const src = useMemo(() => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(text)}`, [text]);
  return <div className="absolute inset-0 flex" data-media="image"><ZoomImage src={src} name={name} path={path} mimeType="image/svg+xml" vector /></div>;
}

// Stage through the session's workspace, including SSH. Keep the running preview on a refresh of the same blob.
export function PluginPreview({ piece, blobUrl, sessionId, path, refresh, shown, onOpenDefault, onDownload }: {
  piece: PluginSlot;
  blobUrl: (blob: string) => string;
  sessionId: string;
  path: string;
  refresh: number;
  shown?: boolean;
  onOpenDefault?: () => void;
  onDownload?: () => void;
}) {
  const [preview, setPreview] = useState<{ blob: string; file: File }>();
  const [error, setError] = useState<string>();
  const currentBlob = useRef<string>(undefined);
  currentBlob.current = preview?.blob;
  useEffect(() => {
    if (shown === false) return;
    const controller = new AbortController();
    const { signal } = controller;
    async function load() {
      const staged = await project.stageFile(sessionId, path);
      if (signal.aborted) return;
      if (!staged?.blob) {
        setError(staged?.error ?? 'timeout');
        setPreview(undefined);
        return;
      }
      if (staged.blob === currentBlob.current) {
        setError(undefined);
        return;
      }
      const response = await fetch(blobUrl(staged.blob), { signal });
      if (!response.ok) throw new Error();
      const file = new File([await response.blob()], nameOf(path));
      if (!signal.aborted) {
        setError(undefined);
        setPreview({ blob: staged.blob, file });
      }
    }
    void load().catch(() => {
      if (!signal.aborted) { setError('media'); setPreview(undefined); }
    });
    return () => controller.abort();
  }, [sessionId, path, refresh, shown, blobUrl]);
  if (error) {
    const text = error === 'media' || error === 'tooLarge' || error === 'timeout' ? t('panel.error.media') : readError(error);
    return <Notice text={text} onOpenDefault={onOpenDefault} onDownload={error === 'missing' || error === 'outside' ? undefined : onDownload} />;
  }
  if (!preview) return <Notice text={t('attach.loading')} />;
  return <SandboxFrame key={preview.blob} plugin={piece.plugin} piece={piece.id} title={piece.title || piece.plugin}
    options={{ preview: true }} previewFile={preview.file} offscreen={shown === false} focusable={shown !== false} className="absolute inset-0 size-full" />;
}

// Working-tree media without a local /file URL (SSH, or shells without /file): staged into the session's blob store on
// demand (`stageFile`, covering images, audio, video and PDF up to MAX_STAGED_FILE_BYTES). Keeping the current URL on a
// refresh of the same blob avoids restarting playback or resetting zoom when a turn ends without touching this file.
export function WorkspaceMedia({ kind, sessionId, path, shown, refresh, onOpenDefault, onDownload }: {
  kind: MediaKind;
  sessionId: string;
  path: string;
  shown?: boolean;
  refresh: number;
  onOpenDefault?: () => void;
  onDownload?: () => void;
}) {
  const blobUrl = useContext(BlobUrlContext);
  const [media, setMedia] = useState<{ blob: string; src: string }>();
  const [error, setError] = useState<string>();
  const currentBlob = useRef<string>(undefined);
  currentBlob.current = media?.blob;
  useEffect(() => {
    if (shown === false || !blobUrl) return;
    let live = true;
    void project.stageFile(sessionId, path).then(staged => {
      if (!live) return;
      if (!staged?.blob) {
        setError(staged?.error ?? 'media');
        setMedia(undefined);
        return;
      }
      setError(undefined);
      if (staged.blob === currentBlob.current) return;
      setMedia({ blob: staged.blob, src: blobUrl(staged.blob) });
    }, () => {
      if (live) { setError('media'); setMedia(undefined); }
    });
    return () => { live = false; };
  }, [sessionId, path, shown, refresh, blobUrl]);
  if (!blobUrl) return <Notice text={t('panel.error.media')} onOpenDefault={onOpenDefault} onDownload={onDownload} />;
  if (error) {
    const text = error === 'media' || error === 'tooLarge' || error === 'timeout' ? t('panel.error.media') : readError(error);
    return <Notice text={text} onOpenDefault={onOpenDefault} onDownload={error === 'missing' || error === 'outside' ? undefined : onDownload} />;
  }
  if (!media) return <Notice text={t('attach.loading')} />;
  return <MediaView key={media.src} kind={kind} src={media.src} name={nameOf(path)} path={path} onOpenDefault={onOpenDefault} onDownload={onDownload} />;
}

// A picture or video keeps a caption line for its size from the start, so the size arriving never moves it
export function MediaView({ kind, src, name, path, onOpenDefault, onDownload }: {
  kind: MediaKind;
  src: string;
  name: string;
  path: string;
  onOpenDefault?: () => void;
  onDownload?: () => void;
}) {
  const [failed, setFailed] = useState(false);
  const [size, setSize] = useState<string>();
  const player = useRef<HTMLMediaElement>(null);
  // A player out of sight (its tab hidden, the panel closed) stops instead of playing on unseen
  useEffect(() => {
    const el = player.current;
    if (!el) return;
    const io = new IntersectionObserver(([e]) => { if (!e?.isIntersecting) el.pause(); });
    io.observe(el);
    return () => io.disconnect();
  }, [kind, src, failed]);
  if (failed) return <Notice text={t('panel.error.media')} onOpenDefault={onOpenDefault} onDownload={onDownload} />;
  if (kind === 'pdf') return <iframe src={src} title={name} className="absolute inset-0 size-full border-0" data-media="pdf" />;
  const fail = () => setFailed(true);
  return (
    <div className="absolute inset-0 flex flex-col" data-media={kind}>
      {kind === 'image' ? <ZoomImage src={src} name={name} path={path} mimeType={imageMimeOf(path)} onError={fail} onLoad={img => setSize(`${img.naturalWidth} × ${img.naturalHeight}`)} /> : (
        <div className="flex min-h-0 flex-1 items-center justify-center p-pad">
          {kind === 'video' && <video ref={player as RefObject<HTMLVideoElement>} src={src} controls preload="metadata" className="max-h-full max-w-full" onError={fail}
            onLoadedMetadata={e => {
              const v = e.currentTarget;
              setSize(`${v.videoWidth} × ${v.videoHeight}`);
              // With only the metadata loaded WebKit paints no frame; a tiny seek loads just the first one as the poster
              if (!v.currentTime) v.currentTime = 0.001;
            }} />}
          {kind === 'audio' && <audio ref={player as RefObject<HTMLAudioElement>} src={src} controls preload="metadata" className="w-full" onError={fail} />}
        </div>
      )}
      {kind !== 'audio' && <div className="flex h-ctl shrink-0 items-center justify-center text-3 text-fg-3 tabular-nums">{size}</div>}
    </div>
  );
}
