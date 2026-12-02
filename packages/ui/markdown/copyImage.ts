import { hostImageCopy } from '../vscodeApi';

const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

// `path` is the image's file where it has one, which names the copy the shell puts on the clipboard
export async function copyImage(src: string, mimeType: string, path?: string): Promise<void> {
  // The web clipboard takes PNG only, so a GIF would paste as its first frame: where the shell has a clipboard of its own,
  // the GIF goes there as a file. Decided from the declared type and names, before any await: the PNG path below must
  // reach the clipboard inside the click (WebKit refuses a write once the gesture has passed)
  const shell = hostImageCopy();
  if (shell && isGif(mimeType, src, path)) {
    const blob = await readImage(src);
    return shell(new Uint8Array(await blob.arrayBuffer()), gifName(path));
  }
  // Pass the pending image to ClipboardItem before the user gesture expires while the blob loads.
  const png = readImage(src).then(async blob => {
    // Trust the bytes rather than the declared MIME type: the clipboard rejects a PNG entry that does not decode as PNG
    if (await isPng(blob)) return new Blob([blob], { type: 'image/png' });
    return toPng(await decode(blob, mimeType));
  });
  await navigator.clipboard.write([new ClipboardItem({ 'image/png': png })]);
}

// A recording copies as a file, which only a shell with a clipboard of its own can put there (the web clipboard takes
// no video): undefined elsewhere, and the menu leaves the item out
export function videoCopy(): ((src: string, name: string) => Promise<void>) | undefined {
  const shell = hostImageCopy();
  return shell && (async (src, name) => shell(new Uint8Array(await (await readImage(src)).arrayBuffer()), name));
}

// A composer draft previews from a data: URL, which the webview CSP's connect-src keeps fetch() from reading,
// so those bytes are decoded in place; everything else (blob store resources) is fetched
async function readImage(src: string): Promise<Blob> {
  const inline = /^data:([^;,]*)(;base64)?,(.*)$/s.exec(src);
  if (inline) {
    const [, type = '', base64, payload = ''] = inline;
    const text = base64 ? atob(payload) : decodeURIComponent(payload);
    return new Blob([Uint8Array.from(text, c => c.charCodeAt(0))], { type });
  }
  const response = await fetch(src);
  if (!response.ok) throw new Error(`Image request failed: ${response.status}`);
  return response.blob();
}

function isGif(mimeType: string, src: string, path?: string): boolean {
  if (mimeType) return mimeType.toLowerCase() === 'image/gif';
  if (/^data:image\/gif[;,]/i.test(src)) return true;
  return [path, src.split(/[?#]/)[0]].some(name => name !== undefined && /\.gif$/i.test(name));
}

// The file's own name where there is one, else a generic one; the clipboard file always ends in .gif
function gifName(path?: string): string {
  const base = path?.split(/[\\/]/).pop()?.trim();
  if (!base) return 'image.gif';
  return /\.gif$/i.test(base) ? base : `${base}.gif`;
}

async function isPng(blob: Blob): Promise<boolean> {
  const head = new Uint8Array(await blob.slice(0, PNG_SIGNATURE.length).arrayBuffer());
  return PNG_SIGNATURE.every((byte, i) => head[i] === byte);
}

// Raster formats decode from the fetched bytes, which keeps the canvas untainted even though VS Code serves
// webview resources from another origin. createImageBitmap rejects SVG, so SVG goes through a data: URL <img>
// (the webview CSP allows data: images but not blob: ones).
async function decode(blob: Blob, mimeType: string): Promise<{ source: CanvasImageSource; width: number; height: number; close?: () => void }> {
  if (mimeType !== 'image/svg+xml' && blob.type !== 'image/svg+xml') {
    const bitmap = await createImageBitmap(blob);
    return { source: bitmap, width: bitmap.width, height: bitmap.height, close: () => bitmap.close() };
  }
  const image = new Image();
  image.src = await dataUrl(new Blob([blob], { type: 'image/svg+xml' }));
  await image.decode();
  return { source: image, width: image.naturalWidth, height: image.naturalHeight };
}

function dataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error ?? new Error('Image read failed'));
    reader.readAsDataURL(blob);
  });
}

async function toPng(image: { source: CanvasImageSource; width: number; height: number; close?: () => void }): Promise<Blob> {
  try {
    // An SVG without width / height or a viewBox has no intrinsic size and would paint nothing
    if (!image.width || !image.height) throw new Error('Image has no intrinsic size');
    const canvas = document.createElement('canvas');
    canvas.width = image.width;
    canvas.height = image.height;
    const context = canvas.getContext('2d');
    if (!context) throw new Error('Canvas is unavailable');
    context.drawImage(image.source, 0, 0);
    return await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob(result => result ? resolve(result) : reject(new Error('Image conversion failed')), 'image/png');
    });
  } finally {
    image.close?.();
  }
}
