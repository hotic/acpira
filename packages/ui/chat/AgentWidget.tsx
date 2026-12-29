import { memo, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { FileCode } from 'lucide-react';
import type { ToolCallBlock } from '@acpira/shared/transcript';
import { toolWidget } from '@acpira/shared/imageTools';
import { useAppearance } from '../appearance';
import { useTheme } from '../look';
import { t, useLocale } from '../i18n';
import { cn } from '../ui/cn';
import { QuietEntranceContext } from '../ui/Row';
import { BlobUrlContext, OpenToolFileContext, WidgetPromptContext, parseFileLink } from '../markdown/fileLinks';
import { useShownBlob } from '../markdown/stagedBlob';
import { FollowContext } from './useBottomFollow';
import { WIDGET_MESSAGE, WIDGET_PROMPT_MAX, buildWidgetDoc, pageNonce, readWidgetTheme, type WidgetPageMsg } from './widgetDoc';

// An HTML widget an agent showed with Acpira's `show_widget`: its page runs in a sandboxed srcdoc frame (see
// `widgetDoc.ts` for the CSP and the head it gets), sized to the height the frame reports and following the editor theme
// by message, so a theme switch keeps the widget's state. The frame mounts once it nears the viewport and stays mounted.

// Tailwind's browser build is its own chunk, fetched by the first widget
let tailwind: Promise<string> | undefined;
let tailwindText: string | undefined;
const loadTailwind = () => tailwind ??= import('./widgetRuntime').then(m => (tailwindText = m.tailwind));
let nonce: string | undefined;

// The frames' windows: the page's own message handlers drop anything they send (a widget could otherwise forge a host message)
const frames = new WeakSet<object>();
export const isWidgetFrame = (source: MessageEventSource | null): boolean => !!source && frames.has(source);

const HEIGHTS_KEY = 'acpira.widgetHeights';
const HEIGHTS_CAP = 200;
const HTML_CACHE_CAP = 32;

function loadHeights(): Map<string, number> {
  const map = new Map<string, number>();
  try {
    const raw = typeof sessionStorage !== 'undefined' ? sessionStorage.getItem(HEIGHTS_KEY) : null;
    if (!raw) return map;
    for (const [k, v] of Object.entries(JSON.parse(raw) as Record<string, unknown>)) {
      if (typeof v === 'number' && v > 0) map.set(k, v);
    }
  } catch {}
  return map;
}

// The last height each widget reported, by blob (mirrored to sessionStorage so reloads and session switches hold their place at once)
const heights = loadHeights();

function rememberHeight(blob: string, h: number) {
  if (heights.get(blob) === h) return;
  heights.delete(blob);
  heights.set(blob, h);
  while (heights.size > HEIGHTS_CAP) {
    const oldest = heights.keys().next().value;
    if (oldest === undefined) break;
    heights.delete(oldest);
  }
  try {
    if (typeof sessionStorage !== 'undefined') {
      sessionStorage.setItem(HEIGHTS_KEY, JSON.stringify(Object.fromEntries(heights)));
    }
  } catch {}
}

// Recently fetched widget HTML by content-hashed blob, so switching back to a visited session mounts synchronously
const htmlCache = new Map<string, string>();

function rememberHtml(blob: string, html: string) {
  htmlCache.delete(blob);
  htmlCache.set(blob, html);
  if (htmlCache.size > HTML_CACHE_CAP) {
    const oldest = htmlCache.keys().next().value;
    if (oldest !== undefined) htmlCache.delete(oldest);
  }
}

// The shortest gap between two prompts of one widget: a double click or a handler bound twice sends once
const PROMPT_GAP_MS = 1000;

// The blob is written while the row completes, so the first read can miss it
async function fetchText(url: string): Promise<string> {
  for (let attempt = 0; ; attempt++) {
    const res = await fetch(url).catch(() => undefined);
    if (res?.ok) return res.text();
    if (attempt >= 4) throw new Error(`widget ${url}: ${res?.status ?? 'unreachable'}`);
    await new Promise(r => setTimeout(r, 250 * (attempt + 1)));
  }
}

// The widget of a completed show_widget row; nothing while it runs or when it failed (the row says so). One kept as a
// path (a session on an SSH host) is read by the host first, its placeholder holding the place meanwhile
export const ShownWidget = memo(function ShownWidget({ block }: { block: ToolCallBlock }) {
  // memo keeps a row from rendering again; the locale context still reaches it after a language change
  useLocale();
  const quiet = useContext(QuietEntranceContext);
  const widget = toolWidget(block);
  const blob = useShownBlob(widget?.blob, widget?.uri);
  if (!widget) return null;
  if (blob === undefined) return <div aria-busy data-share-widget className={cn('h-widget-placeholder w-full rounded-md bg-chip', !quiet.current && 'animate-pulse')} />;
  // The host could not read the file (gone, or the host is unreachable): said in place of the frame
  if (blob === null) return <div role="status" className="text-3 text-fg-3">{t('panel.error.media')}</div>;
  return <AgentWidget blob={blob} uri={widget.uri} title={block.target} />;
});

function AgentWidget({ blob, uri, title }: { blob: string; uri?: string; title?: string }) {
  const blobUrl = useContext(BlobUrlContext);
  const openFile = useContext(OpenToolFileContext);
  const sendPrompt = useContext(WidgetPromptContext);
  const follow = useContext(FollowContext);
  const quietEntrance = useContext(QuietEntranceContext);
  const appearance = useAppearance();
  const dark = useTheme() === 'dark';
  const root = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLIFrameElement | null>(null);
  const [quiet] = useState(() => quietEntrance.current || heights.has(blob));
  const [near, setNear] = useState(() => htmlCache.has(blob) && tailwindText !== undefined);
  const [doc, setDoc] = useState<string>();
  const [failed, setFailed] = useState(false);
  const [height, setHeight] = useState(() => heights.get(blob));
  // The frame fades in on its first report after mounting, a remembered height only holds its place until then
  const [ready, setReady] = useState(false);
  const readyRef = useRef(false);
  const heightRef = useRef(height);
  heightRef.current = height;
  const darkNow = useRef(dark);
  darkNow.current = dark;
  const file = uri ? parseFileLink(uri) : undefined;
  const name = file?.path.split(/[\\/]/).pop() ?? title ?? '';

  useLayoutEffect(() => {
    const cached = htmlCache.get(blob);
    if (!near || cached === undefined || tailwindText === undefined || !root.current) return;
    setDoc(buildWidgetDoc(cached, { nonce: nonce ??= pageNonce(), tailwind: tailwindText, theme: readWidgetTheme(root.current, darkNow.current) }));
  }, [near, blob]);

  useEffect(() => {
    if (near) return;
    const element = root.current;
    if (!element) return;
    const scroller = element.closest('[data-thread]');
    const observer = new IntersectionObserver(entries => {
      if (entries.some(e => e.isIntersecting)) { setNear(true); observer.disconnect(); }
    }, { root: scroller, rootMargin: '50% 0px' });
    observer.observe(element);
    return () => observer.disconnect();
  }, [near]);

  useEffect(() => {
    if (!near || !blobUrl) return;
    if (htmlCache.has(blob) && tailwindText !== undefined) return;
    let alive = true;
    const htmlPromise = htmlCache.has(blob)
      ? Promise.resolve(htmlCache.get(blob)!)
      : fetchText(blobUrl(blob)).then(html => { rememberHtml(blob, html); return html; });
    Promise.all([htmlPromise, loadTailwind()]).then(([html, tw]) => {
      if (!alive || !root.current) return;
      setDoc(buildWidgetDoc(html, { nonce: nonce ??= pageNonce(), tailwind: tw, theme: readWidgetTheme(root.current, darkNow.current) }));
    }, () => { if (alive) setFailed(true); });
    return () => { alive = false; };
  }, [near, blobUrl, blob]);

  // Theme and appearance changes go to the running page; the document it loaded already carries the theme of its build
  useEffect(() => {
    const win = frame.current?.contentWindow;
    if (!win || !doc || !root.current) return;
    const msg: WidgetPageMsg = { [WIDGET_MESSAGE]: 'theme', ...readWidgetTheme(root.current, dark) };
    win.postMessage(msg, '*');
  }, [dark, appearance, doc]);

  useEffect(() => {
    let lastPrompt = 0;
    const onMessage = (e: MessageEvent) => {
      if (!frame.current || e.source !== frame.current.contentWindow) return;
      const data = e.data as { [WIDGET_MESSAGE]?: string; height?: unknown; text?: unknown } | null;
      if (data?.[WIDGET_MESSAGE] === 'wheelUp') {
        follow?.noteWidgetWheelUp?.();
        return;
      }
      if (data?.[WIDGET_MESSAGE] === 'prompt') {
        // The frame's own check (user activation) runs in the widget's code, which could post this itself: the page also
        // wants the frame focused, which a click or key inside it does and a script alone cannot
        const text = typeof data.text === 'string' ? data.text.trim() : '';
        const now = Date.now();
        if (!sendPrompt || !text || text.length > WIDGET_PROMPT_MAX || document.activeElement !== frame.current || now - lastPrompt < PROMPT_GAP_MS) return;
        lastPrompt = now;
        sendPrompt(text);
        return;
      }
      if (data?.[WIDGET_MESSAGE] !== 'height' || typeof data.height !== 'number' || !(data.height > 0)) return;
      // First real height replacing the placeholder (or stale width's remembered height) anchors what the reader is viewing
      if (!readyRef.current && data.height !== heightRef.current) follow?.rewrap();
      readyRef.current = true;
      heightRef.current = data.height;
      rememberHeight(blob, data.height);
      setHeight(data.height);
      setReady(true);
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [blob, sendPrompt, follow]);

  const attach = useCallback((el: HTMLIFrameElement | null) => {
    frame.current = el;
    if (el?.contentWindow) frames.add(el.contentWindow);
  }, []);

  if (failed) return (
    <button type="button" title={uri ?? name} onClick={file && openFile ? () => openFile(file.path, file.line) : undefined} disabled={!(file && openFile)}
      className="inline-flex h-ctl-sm max-w-full min-w-0 items-center gap-1 self-start rounded-sm bg-chip px-2 text-3 font-medium text-fg-2 disabled:cursor-default enabled:cursor-pointer enabled:hover:bg-chip-hover [&_svg]:size-icon [&_svg]:shrink-0 [&_svg]:text-fg-3">
      <FileCode strokeWidth={1.5} />
      <span className="truncate">{t('widget.failed')}{name && ` ｜ ${name}`}</span>
    </button>
  );
  return (
    // `data-share-widget`: a reply screenshot swaps the frame for the snapshot the page draws of itself, or leaves the
    // widget out when none comes back; `data-share-keep` keeps it with the reply's body (shareCapture.ts)
    <div ref={root} data-share-widget data-share-keep className="relative w-full min-w-0">
      {!ready && (!quiet || height === undefined) && <div aria-hidden data-share-skip className={cn('absolute inset-0 rounded-md bg-chip', !quiet && appearance.motion !== 'none' && 'animate-pulse')} />}
      {doc ? (
        <iframe
          ref={attach}
          // Scripts only: no same-origin (the page's DOM, storage and API stay out of reach), no forms, popups or modals
          sandbox="allow-scripts"
          srcDoc={doc}
          title={title || name}
          className={cn('relative block max-h-widget-max w-full border-0 bg-transparent',
            !quiet && 'transition-opacity duration-(--dur-open) ease-out',
            height === undefined && 'h-widget-placeholder', !ready && 'opacity-0')}
          // The frame's own colour scheme matches the page inside, or Chromium paints an opaque canvas behind it
          style={{ height, colorScheme: dark ? 'dark' : 'light' }}
        />
      ) : <div className={cn('max-h-widget-max', height === undefined && 'h-widget-placeholder')} style={{ height }} />}
    </div>
  );
}
