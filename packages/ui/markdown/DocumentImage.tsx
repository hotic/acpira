import { createContext, useContext, useEffect, useMemo, useState, type ComponentProps } from 'react';
import { useTheme } from '../look';
import { decodeLocalImageSrc } from './fileLinks';

// Supplied only for a document in a working tree the viewer can actually read.
type ImageResolver = (reference: string) => string | undefined;
export const DocumentImageUrl = createContext<ImageResolver | undefined>(undefined);

// Project-relative SVGs are read as text and encoded into inert data: URLs rather than served over /file.
export interface DocumentSvgLoader {
  resolve: (reference: string) => string | undefined;
  known: (path: string) => string | null | undefined;
  load: (path: string) => Promise<string | undefined>;
}
export const DocumentSvg = createContext<DocumentSvgLoader | undefined>(undefined);

function imageUrl(reference: string, resolve: ImageResolver | undefined): string | undefined {
  return /^https?:\/\//i.test(reference) ? reference : resolve?.(reference);
}

// No button or attachment caption: the surrounding link, if any, owns the click.
export function DocumentImage({ src, alt, title, width, height }: ComponentProps<'img'>) {
  const resolve = useContext(DocumentImageUrl);
  const svg = useContext(DocumentSvg);
  const ref = typeof src === 'string' ? decodeLocalImageSrc(src) ?? src : undefined;
  const direct = ref ? imageUrl(ref, resolve) : undefined;
  const svgPath = !direct && ref ? svg?.resolve(ref) : undefined;
  const cached = svgPath ? svg!.known(svgPath) : undefined;
  const [loaded, setLoaded] = useState<{ svg: DocumentSvgLoader; path: string; url: string | null }>();
  useEffect(() => {
    if (!svg || !svgPath || cached !== undefined) return;
    let live = true;
    void svg.load(svgPath).then(url => {
      if (live) setLoaded({ svg, path: svgPath, url: url ?? null });
    });
    return () => { live = false; };
  }, [svg, svgPath, cached]);
  const resolved = direct ?? (cached !== undefined
    ? (cached ?? undefined)
    : loaded && loaded.path === svgPath && typeof loaded.url === 'string' ? loaded.url : undefined);
  const pending = !!svgPath && cached === undefined && !(loaded && loaded.svg === svg && loaded.path === svgPath);
  return (
    <img
      src={resolved}
      loading="lazy"
      alt={pending && !resolved ? '' : (alt ?? ref ?? '')}
      title={title}
      width={width}
      height={height}
      className="inline-block h-auto max-w-full align-middle"
    />
  );
}

// rehype-harden handles img.src, not source.srcset. Resolve each picture candidate rather than
// letting a relative URL fall through to the webview origin. The app theme may differ from the OS.
export function DocumentSource({ srcSet, type, media }: ComponentProps<'source'>) {
  const resolve = useContext(DocumentImageUrl);
  const svg = useContext(DocumentSvg);
  const theme = useTheme();
  const scheme = /^\(\s*prefers-color-scheme\s*:\s*(light|dark)\s*\)$/i.exec(media ?? '');
  const active = !scheme || scheme[1]!.toLowerCase() === theme;
  const entries = useMemo(() => {
    if (!active) return [];
    const out: { descriptor?: string; direct?: string; svgPath?: string }[] = [];
    for (const entry of srcSet?.split(',') ?? []) {
      const match = /^(\S+?)(?:\s+(\d+w|\d+(?:\.\d+)?x))?$/.exec(entry.trim());
      if (!match) continue;
      const ref = match[1]!;
      const direct = imageUrl(ref, resolve);
      const svgPath = !direct && svg ? svg.resolve(ref) : undefined;
      if (direct || svgPath) out.push({ descriptor: match[2], direct, svgPath });
    }
    return out;
  }, [active, srcSet, resolve, svg]);
  const [loaded, setLoaded] = useState<Record<string, string | null>>({});
  const missing = entries.map(e => e.svgPath).filter((p): p is string => !!p && svg?.known(p) === undefined);
  const missingKey = missing.join('\0');
  useEffect(() => {
    if (!svg || !missingKey) return;
    let live = true;
    for (const path of new Set(missingKey.split('\0'))) {
      void svg.load(path).then(url => {
        if (live) setLoaded(prev => (prev[path] === (url ?? null) ? prev : { ...prev, [path]: url ?? null }));
      });
    }
    return () => { live = false; };
  }, [svg, missingKey]);
  if (!active) return null;
  const candidates: string[] = [];
  for (const e of entries) {
    const cached = e.svgPath ? svg?.known(e.svgPath) : undefined;
    const url = e.direct ?? (cached !== undefined ? (cached ?? undefined) : (e.svgPath ? (loaded[e.svgPath] ?? undefined) : undefined));
    if (url) candidates.push(e.descriptor ? `${url} ${e.descriptor}` : url);
  }
  return candidates.length ? <source srcSet={candidates.join(', ')} type={type} media={scheme ? undefined : media} /> : null;
}
