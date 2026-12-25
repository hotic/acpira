import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useDocumentHidden, useReducedMotion, useWindowFocused } from '../chrome/motion';
import { useAppearance } from '../appearance';
import { FRAME_KIT } from '../chrome/pluginKit';
import { desktopShell } from '../desktop';
import { cn } from '../ui/cn';
import {
  RUNTIME_MARK,
  cachedPluginRuntime,
  currentSessionOutline,
  loadPluginRuntime,
  registerPluginFrame,
  usePluginPiece,
} from '../pluginSlots';
import { buildPluginFrameDoc, digest, pluginPageNonce, tokensOf } from './pluginFrameDoc';

// What a frame hears of the session on screen (acpira.onState in /plugin-frame.html or srcdoc): whether it works or
// waits for the user, nothing of its content
export interface FrameState { working: boolean; waiting: boolean }

interface Props {
  plugin: string;
  // Unique among the plugin's frames on the page
  piece: string;
  // The document, when the page holds it (a backdrop); else the plugin's piece of that id in effect
  html?: string;
  options?: unknown;
  previewFile?: File;
  // Paused or running, for a backdrop (`{ acpira: 'backdrop', run }`)
  run?: boolean;
  offscreen?: boolean;
  state?: FrameState;
  onDrawn?: () => void;
  // A piece the user works with takes focus with Tab; a backdrop or a decoration does not
  focusable?: boolean;
  title: string;
  className?: string;
  'aria-hidden'?: boolean;
  'data-skin-frame'?: string;
}

let cachedNonce: string | undefined;

// A plugin document in a sandboxed iframe without allow-same-origin, so plugin code never runs in the page. On desktop
// the frame loads `/plugin-frame.html`; on other webview hosts (VS Code, IntelliJ, browser harness) it runs as a
// nonce-tagged `srcDoc` built with `buildPluginFrameDoc`. A new document is a new frame
export function SandboxFrame({ plugin, piece, html, options, previewFile, run, offscreen = false, state, onDrawn, focusable, title, className, ...data }: Props) {
  const ref = useRef<HTMLIFrameElement>(null);
  const drawn = useRef(onDrawn);
  drawn.current = onDrawn;
  const inline = !desktopShell();
  // A piece in effect is read from the slots, so a new version of it makes a new frame too
  const found = usePluginPiece(plugin, piece);
  const sourceHtml = html ?? found?.html;
  const snapshot = html === undefined ? found?.snapshot : undefined;
  const version = snapshot ?? digest(sourceHtml ?? '');
  const focused = useWindowFocused();
  const hidden = useDocumentHidden();
  const reduced = useReducedMotion();
  const { motion } = useAppearance();
  const [inView, setInView] = useState(true);
  const blurred = !focused;
  const paused = blurred || hidden || reduced || motion === 'none' || run === false || offscreen || (html === undefined && !inView);
  const live = useRef({ run, state, options, paused, blurred });
  live.current = { run, state, options, paused, blurred };
  const syncMotion = () => {
    const { paused, blurred } = live.current;
    ref.current?.contentWindow?.postMessage({ acpira: 'motion', paused, blurred }, '*');
  };

  const wantsLib = inline && !!sourceHtml && sourceHtml.includes(RUNTIME_MARK);
  const [lib, setLib] = useState<string | null | undefined>(() => (wantsLib ? cachedPluginRuntime() : null));
  useEffect(() => {
    if (!wantsLib) { setLib(null); return; }
    const cached = cachedPluginRuntime();
    if (cached !== undefined) { setLib(cached); return; }
    let alive = true;
    loadPluginRuntime().then(
      text => { if (alive) setLib(text); },
      () => { if (alive) setLib(null); },
    );
    return () => { alive = false; };
  }, [wantsLib]);

  const doc = useMemo(() => {
    if (!inline || sourceHtml === undefined || (wantsLib && lib === undefined)) return undefined;
    const hostEl = typeof document !== 'undefined' ? document.querySelector('.acp-shell') ?? document.documentElement : undefined;
    const css = hostEl ? tokensOf(hostEl) : '';
    return buildPluginFrameDoc(sourceHtml, {
      nonce: cachedNonce ??= pluginPageNonce(),
      css,
      kit: FRAME_KIT,
      paused: live.current.paused,
      blurred: live.current.blurred,
      lib: lib ?? undefined,
      options: live.current.options,
      state: live.current.state,
      session: html === undefined ? currentSessionOutline() : undefined,
    });
    // Live run, state and theme changes are posted to the running frame below rather than reloading it
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [inline, sourceHtml, wantsLib, lib, version, html === undefined]);

  // Keep the iframe invisible until its themed document has committed, preventing WebKit's cross-color-scheme
  // white backdrop flash while `about:blank` or `/plugin-frame.html` loads (especially under non-1x page zoom)
  const frameKey = `${plugin}\0${piece}\0${version}\0${doc ?? ''}`;
  const [loaded, setLoaded] = useState(false);
  const [loadedKey, setLoadedKey] = useState(frameKey);
  if (loadedKey !== frameKey) {
    setLoadedKey(frameKey);
    setLoaded(false);
  }
  const revealRef = useRef<(() => void) | undefined>(undefined);

  // Layout effect registers the frame before a srcDoc iframe parses and runs its scripts, so early calls never race
  useLayoutEffect(() => {
    const el = ref.current;
    const win = el?.contentWindow;
    if (!el || !win) return;
    const css = () => tokensOf(el);
    const syncLive = () => {
      syncMotion();
      const target = el.contentWindow;
      if (!target) return;
      const { run, state } = live.current;
      if (run !== undefined) target.postMessage({ acpira: 'backdrop', run }, '*');
      if (state) target.postMessage({ acpira: 'state', state }, '*');
    };
    let raf = 0;
    const reveal = () => {
      if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(raf);
      if (document.hidden || typeof requestAnimationFrame !== 'function') { setLoaded(true); return; }
      raf = requestAnimationFrame(() => { raf = 0; setLoaded(true); });
    };
    revealRef.current = reveal;
    const off = registerPluginFrame(win, plugin, piece, css, {
      element: el,
      ...(html !== undefined ? { html: () => html } : {}),
      options: live.current.options,
      previewFile,
      snapshot,
      inline,
      // What the session does now, in the document's first load (a piece that never posts `drawn` would miss it)
      state: () => live.current.state,
      ready: inline ? () => { syncLive(); reveal(); } : undefined,
      loaded: inline ? undefined : reveal,
      drawn: () => {
        // What changed while it loaded
        syncLive();
        reveal();
        drawn.current?.();
      },
    });
    // display:none tabs and clipped slots stay mounted. Incoming skin frames have their own first-draw protocol.
    const visible = html === undefined && typeof IntersectionObserver !== 'undefined'
      ? new IntersectionObserver(([entry]) => setInView(!!entry?.isIntersecting)) : undefined;
    visible?.observe(el);
    let last = css();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const restyle = () => { timer = undefined; const next = css(); if (next !== last) { last = next; el.contentWindow?.postMessage({ acpira: 'theme', css: next }, '*'); } };
    // A drag writes the shell's style attribute every frame (its width): that only settles the look once it stops
    const watch = new MutationObserver(records => {
      if (records.every(r => r.type === 'attributes' && r.attributeName === 'style')) { clearTimeout(timer); timer = setTimeout(restyle, 150); } else restyle();
    });
    const shell = el.closest('.acp-shell');
    if (shell) watch.observe(shell, { attributes: true });
    watch.observe(document.body, { attributes: true, attributeFilter: ['class'] });
    // The plugins' theme layer is a style element of its own
    watch.observe(document.head, { childList: true, subtree: true, characterData: true });
    return () => {
      if (typeof cancelAnimationFrame === 'function') cancelAnimationFrame(raf);
      revealRef.current = undefined;
      clearTimeout(timer);
      watch.disconnect();
      visible?.disconnect();
      off();
    };
    // A new document or another piece makes the frame anew; the rest is posted to it below
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [plugin, piece, version, doc, previewFile]);

  useLayoutEffect(syncMotion, [paused, blurred]);
  useEffect(() => { if (run !== undefined) ref.current?.contentWindow?.postMessage({ acpira: 'backdrop', run }, '*'); }, [run]);
  useEffect(() => { if (state) ref.current?.contentWindow?.postMessage({ acpira: 'state', state }, '*'); }, [state?.working, state?.waiting]);

  if (inline) {
    if (doc === undefined) return null;
    return (
      <iframe key={version} ref={ref} onLoad={() => { syncMotion(); revealRef.current?.(); }} title={title} {...data} srcDoc={doc} sandbox="allow-scripts" tabIndex={focusable ? undefined : -1}
        className={cn('block border-0 bg-transparent', className, !loaded && 'opacity-0')} />
    );
  }
  return (
    <iframe key={version} ref={ref} onLoad={syncMotion} title={title} {...data} src={`${location.origin}/plugin-frame.html`} sandbox="allow-scripts" tabIndex={focusable ? undefined : -1}
      className={cn('block border-0 bg-transparent', className, !loaded && 'opacity-0')} />
  );
}
