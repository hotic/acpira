import { createContext, useContext, type ComponentProps } from 'react';
import { useTheme } from '../look';
import { decodeLocalImageSrc } from './fileLinks';

// Supplied only for a document in a working tree the viewer can actually read.
type ImageResolver = (reference: string) => string | undefined;
export const DocumentImageUrl = createContext<ImageResolver | undefined>(undefined);

function imageUrl(reference: string, resolve: ImageResolver | undefined): string | undefined {
  return /^https?:\/\//i.test(reference) ? reference : resolve?.(reference);
}

// No button or attachment caption: the surrounding link, if any, owns the click.
export function DocumentImage({ src, alt, title, width, height }: ComponentProps<'img'>) {
  const resolve = useContext(DocumentImageUrl);
  const ref = typeof src === 'string' ? decodeLocalImageSrc(src) ?? src : undefined;
  return <img src={ref ? imageUrl(ref, resolve) : undefined} loading="lazy" alt={alt ?? ref ?? ''} title={title} width={width} height={height} className="inline-block h-auto max-w-full align-middle" />;
}

// rehype-harden handles img.src, not source.srcset. Resolve each picture candidate rather than
// letting a relative URL fall through to the webview origin. The app theme may differ from the OS.
export function DocumentSource({ srcSet, type, media }: ComponentProps<'source'>) {
  const resolve = useContext(DocumentImageUrl);
  const theme = useTheme();
  const scheme = /^\(\s*prefers-color-scheme\s*:\s*(light|dark)\s*\)$/i.exec(media ?? '');
  if (scheme && scheme[1]!.toLowerCase() !== theme) return null;
  const candidates: string[] = [];
  for (const entry of srcSet?.split(',') ?? []) {
    const match = /^(\S+?)(?:\s+(\d+w|\d+(?:\.\d+)?x))?$/.exec(entry.trim());
    if (!match) continue;
    const url = imageUrl(match[1]!, resolve);
    if (url) candidates.push(match[2] ? `${url} ${match[2]}` : url);
  }
  return candidates.length ? <source srcSet={candidates.join(', ')} type={type} media={scheme ? undefined : media} /> : null;
}
