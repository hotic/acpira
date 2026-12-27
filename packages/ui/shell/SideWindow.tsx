import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { Check, Clock3, CornerUpLeft } from 'lucide-react';
import { parseRemoteFolder } from '@acpira/shared/remote';
import type { SideHandoffMode } from '@acpira/shared/settings';
import type { AgentInfo, AgentTurn, QuestionBlock, SessionStatus, SessionView, Turn } from '@acpira/shared/transcript';
import type { ShellProps } from './ShellProps';
import { useFileStager } from './fileStager';
import { AsyncTaskStopContext, BlobUrlContext, CommandStopContext, DiffSourceContext, FileStagerContext, OpenBlobContext } from '../markdown/fileLinks';
import { t, useLocale } from '../i18n';
import { IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { DockStack } from '../ui/DockStack';
import { imeKey } from '../ui/ime';
import { ShellLayerContext } from '../ui/Overlay';
import { Surface } from '../ui/Surface';
import { Orb } from '../effects/Orb';
import { Composer } from '../chat/Composer';
import { ConnectingNotice, Notice } from '../chat/Notice';
import { Questions } from '../chat/Questions';
import { SideQuoteContext } from '../chat/Quotes';
import { QuoteToolbar, type QuoteAction } from '../chat/QuoteToolbar';
import { PromptMarksContext } from '../chat/Turns';
import { TurnActionsContext } from '../chat/TurnActions';
import { Queue, useQueueHandlers } from '../chat/Queue';
import { heldPrompt } from '../chat/heldPrompt';
import { useStableList } from '../ui/useStableList';
import { postPopoutSideChat, postSideChatHandoffReady, subscribeSideChatHandoff } from '../desktop';
import { appendSessionDraft, dropDraft, stashDraft } from '../chat/useComposerDraft';
import { Thread } from './Thread';
import { useShellComposer, type ComposerHandlers } from './useShellComposer';
import type { SideChatClient, SideView } from '../chat/side/client';
import { buildSideHandoffDraft, handoffButtonHint, resolveHandoffMode, sameSideHandoffDraft } from '../chat/side/handoff';
import { ShareExcerpt } from '../chat/side/Selection';
import { FloatingEdges, FloatingTitle, paneStyle, type Place } from '../chat/side/windows';

const NO_TURNS: Turn[] = [];
const NO_CONTROLS = { modes: [], options: [] };
const UNFOLD_EASING = 'cubic-bezier(0.2, 0.85, 0.25, 1)';
const UNFOLD_MS = 240;
const STARTING_DELAY_MS = 400;

type Box = { left: number; top: number; right: number; bottom: number; width: number; height: number };
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));
function boxInStage(frame: HTMLElement, stage: HTMLElement): Box {
  const f = frame.getBoundingClientRect();
  const s = stage.getBoundingClientRect();
  return { left: f.left - s.left, top: f.top - s.top, right: f.right - s.left, bottom: f.bottom - s.top, width: f.width, height: f.height };
}

// Inline starting status for the side window's header (matches main chat's ConnectingNotice delay and visuals);
// renders the optional placeholder title (e.g. "New branch") until a slow connection notice takes its place.
export function StartingTitle({ status, agent, fallback }: { status: SessionStatus; agent: AgentInfo; fallback?: string }) {
  useLocale();
  const [late, setLate] = useState(false);
  useEffect(() => {
    setLate(false);
    if (status !== 'starting') return;
    const timer = window.setTimeout(() => setLate(true), STARTING_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [status, agent.id]);
  if (status !== 'starting' || !late) {
    return fallback ? <h2 className="m-0 truncate text-2 font-medium text-fg-strong">{fallback}</h2> : null;
  }
  const label = t('notice.connecting', { agent: agent.name });
  return (
    <span key={agent.id} className="fade-in inline-flex min-w-0 items-center gap-2 text-2 text-fg-2" role="status" aria-live="polite" aria-atomic="true" title={label}>
      <span aria-hidden="true" className="inline-flex shrink-0"><Orb kind="fetch" /></span>
      <span className="truncate">{label}</span>
    </span>
  );
}

// Narrow host slice for floating windows: omits volatile main-session fields (`turns`, `running`,
// `usage`, `queued`, `controls`) so main-chat streaming never invalidates SideWindow memoization.
export interface SideHost {
  host: ShellProps['host'];
  desktop?: boolean;
  theme: ShellProps['theme'];
  motion: ShellProps['appearance']['motion'];
  composer: ShellProps['appearance']['composer'];
  fontSizes?: string;
  agents: ShellProps['agents'];
  targets: ShellProps['agents'];
  accounts: ShellProps['accounts'];
  hidden: ShellProps['hidden'];
  personas: ShellProps['personas'];
  sideHandoffs: ShellProps['sideHandoffs'];
  sideHandoffMode?: SideHandoffMode;
  steerQueued: ShellProps['steerQueued'];
  blobBase: ShellProps['blobBase'];
  on: ShellProps['on'];
  onOpenMain?: (id: string) => void;
  resolveHandoffParent?: (directParentId: string | undefined, fallbackParent: string) => string;
}

type Props = {
  host: SideHost;
  item: SideView;
  client: SideChatClient;
  place: Place;
  raise: () => void;
  stage: RefObject<HTMLDivElement | null>;
  sent: Map<string, Set<string>>;
};

export function offsetOf(view?: SessionView) {
  return Math.max(view?.earlier?.turns ?? 0, (view?.forkedFrom?.turnIndex ?? -1) + 1);
}

export const SideWindow = memo(function SideWindow({ host, item, client, place, raise, stage, sent }: Props) {
  useLocale();
  const { view } = item;
  const { post } = client;
  const layer = useRef<HTMLDivElement>(null);
  const upperRef = useRef<HTMLDivElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const contentRef = useCallback((el: HTMLDivElement | null) => { root.current = el; }, []);
  const wasDraftRef = useRef(false);
  const draftBoxRef = useRef<Box | undefined>(undefined);
  const unfoldRef = useRef<Animation[]>([]);
  const cancelUnfold = useCallback(() => {
    for (const a of unfoldRef.current) a.cancel();
    unfoldRef.current = [];
  }, []);
  useEffect(() => cancelUnfold, [cancelUnfold]);
  const [notice, setNotice] = useState('');
  const [insertedKey, setInsertedKey] = useState<string>();
  const [popoutToken, setPopoutToken] = useState<string>();
  const [docked, setDocked] = useState(() => !!item.dockRect);
  const [dockPhase, setDockPhase] = useState<'dock-flight' | 'dock-prepare' | 'dock' | undefined>(() => item.dockRect ? 'dock-flight' : undefined);
  const [dockRevealToken, setDockRevealToken] = useState<string>();
  const dockAppliedRef = useRef<string | undefined>(undefined);
  const dockFlightRef = useRef(!!item.dockRect);
  const hostMotionRef = useRef(host.motion);
  hostMotionRef.current = host.motion;
  const id = view?.id;
  const base = view?.earlier?.turns ?? 0;
  const start = offsetOf(view);
  // Current engines already send a branch window. Older ones include the copied parent.
  const source = view?.turns ?? NO_TURNS;
  const turns = useMemo(() => start === base ? source : source.slice(start - base), [source, start, base]);
  const earlier = useMemo(() => start === base ? view?.earlier : { turns: start, blocks: 0 }, [start, base, view?.earlier]);
  const held = useMemo(() => heldPrompt(turns, !!view?.running, view?.status ?? 'starting',
    item.pending ? [item.pending] : view?.queued), [turns, view?.running, view?.status, view?.queued, item.pending]);
  const empty = !held.turns.length;
  const last = turns.at(-1);
  const question = view?.running && last?.role === 'agent' && Array.isArray(last.blocks)
    && last.blocks.find((b): b is QuestionBlock => b?.type === 'question' && !b.outcome);
  const activeAgentId = view?.agent ?? item.agent ?? host.targets[0]?.id ?? host.agents[0]?.id ?? '';
  const auth = view?.remoteAuth;
  const foundAgent = auth?.agent ?? host.agents.find(a => a.id === activeAgentId);
  const activeAgent: AgentInfo = foundAgent ?? { id: activeAgentId, name: activeAgentId };
  const status: SessionStatus = view?.status ?? (item.error ? 'error' : 'starting');
  const error = item.error || (!foundAgent ? view?.error : undefined);
  useEffect(() => {
    const { pending } = item;
    if (!pending) return;
    const timeout = window.setTimeout(() => client.restorePending(pending), 15_000);
    return () => window.clearTimeout(timeout);
  }, [client, item.pending]);
  useEffect(() => {
    if (!notice) return;
    const timeout = window.setTimeout(() => setNotice(''), 3800);
    return () => window.clearTimeout(timeout);
  }, [notice]);
  useEffect(() => {
    if (!insertedKey) return;
    const timeout = window.setTimeout(() => setInsertedKey(undefined), 1800);
    return () => window.clearTimeout(timeout);
  }, [insertedKey]);
  useLayoutEffect(() => {
    const frame = layer.current;
    const dock = frame?.querySelector<HTMLElement>('[data-editor]');
    if (!empty || !frame || !dock) return;
    const sync = () => {
      frame.style.setProperty('--draft-h', dock.offsetHeight + 'px');
      if (stage.current) draftBoxRef.current = boxInStage(frame, stage.current);
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(dock);
    return () => observer.disconnect();
  }, [empty, item.layout, stage]);
  useLayoutEffect(() => {
    layer.current?.querySelector('textarea')?.focus({ preventScroll: true });
  }, [item.layout, item.focus]);
  const { parent, key } = item;
  const handoffParent = host.resolveHandoffParent?.(view?.forkedFrom?.sessionId, parent) ?? parent;
  const handoffParentRef = useRef(handoffParent);
  handoffParentRef.current = handoffParent;
  const sideHandoffModeRef = useRef(host.sideHandoffMode);
  sideHandoffModeRef.current = host.sideHandoffMode;
  const delivery = useCallback((index: number, turn: AgentTurn, text: string) => {
    if (handoffParent !== parent) return { pending: undefined, done: false };
    const key = 'side:' + id + ':' + index + ':' + (turn.startedAt ?? 0) + ':';
    const pending = host.sideHandoffs?.find(i => i.startsWith(key));
    return { pending, done: !!sent.get(key)?.has(text) };
  }, [id, parent, handoffParent, host.sideHandoffs, sent]);
  const performHandoff = useCallback((index: number, text: string, altKey: boolean) => {
    if (!id) return;
    const targetParent = handoffParentRef.current;
    const mode = resolveHandoffMode(sideHandoffModeRef.current, altKey);
    if (mode === 'composer') {
      const curView = itemRef.current.view;
      const draft = buildSideHandoffDraft({ sessionId: id, title: curView?.title, turnIndex: index, turns: curView?.turns, earlier: curView?.earlier, text });
      appendSessionDraft(targetParent, draft, sameSideHandoffDraft, false);
      setInsertedKey(`${index}:${text}`);
      return;
    }
    client.handoff({ parent, key, id }, index, text, targetParent);
  }, [id, parent, key, client]);
  const handoff = useCallback((turn: AgentTurn, index: number, text: string) => {
    if (!id || !text || !turn.stop || ['error', 'cancelled'].includes(turn.stop)) return;
    const { pending, done } = delivery(index, turn, text);
    const justInserted = insertedKey === `${index}:${text}`;
    const sendDone = done && !pending && host.sideHandoffMode === 'send';
    const Icon = pending ? Clock3 : (justInserted || sendDone) ? Check : CornerUpLeft;
    const label = pending ? t('sideChat.queued') : justInserted ? t('sideChat.inserted') : sendDone ? t('sideChat.sent') : '';
    const hint = pending ? label + ' · ' + t('sideChat.cancel') : justInserted || sendDone ? label : handoffButtonHint(host.sideHandoffMode);
    const deliveryState = pending ? 'queued' : (justInserted || sendDone) ? 'sent' : 'ready';
    return <span className="inline-flex" title={sendDone ? label : undefined}>
      <IconButton size="sm" data-action="hand-off" data-delivery={deliveryState}
        disabled={sendDone} title={hint} aria-label={hint}
        onClick={e => pending ? post({ type: 'dequeue', sessionId: parent, id: pending }) : performHandoff(index, text, e.altKey)}>
        <Icon strokeWidth={1.5} />
      </IconButton>
      <span className="sr-only" role="status">{label}</span>
    </span>;
  }, [id, parent, post, delivery, insertedKey, host.sideHandoffMode, performHandoff]);
  const actions = useMemo(() => id && view ? { sessionId: id, controls: view.controls, start: handoff } : undefined,
    [id, view?.controls, handoff]);
  const summons = useStableList(useMemo(() => host.personas?.map(x => x.name) ?? [], [host.personas]));
  const marks = useMemo(() => ({ commands: view?.commands, summons }), [view?.commands, summons]);
  // Unlike a subagent inspector, a side chat owns its tool call ids and blob store.
  // Provide even absent actions locally so they cannot fall through to the main session.
  const { blobBase, on } = host;
  const blobUrl = useMemo(() => blobBase && id ? (blob: string) => blobBase + '/' + id + '/' + blob : undefined, [blobBase, id]);
  const fileStager = useFileStager(id, on.imageBlob, blobUrl);
  const openBlob = useMemo(() => id && on.openBlob ? (name: string) => on.openBlob!(id, name) : undefined, [id, on.openBlob]);
  const diffSource = useMemo(() => id && on.diffSource ? (tool: string, nth: number) => on.diffSource!(id, tool, nth) : undefined, [id, on.diffSource]);
  const stopCommand = useMemo(() => id && view?.canStopCommands && on.stopCommand
    ? (tool: string) => on.stopCommand!(id, tool) : undefined, [id, view?.canStopCommands, on.stopCommand]);
  const stopTask = useMemo(() => id && view?.status !== 'readonly' && on.stopAsyncTask
    ? (task: string) => on.stopAsyncTask!(id, task) : undefined, [id, view?.status, on.stopAsyncTask]);
  const editable = status === 'ready' || status === 'starting';
  const draft = empty && editable && !notice && !error && !view?.queued?.length;
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const placeRef = useRef(place);
  placeRef.current = place;
  const itemRef = useRef(item);
  itemRef.current = item;
  const baseRef = useRef(base);
  baseRef.current = base;
  useLayoutEffect(() => {
    const frame = layer.current;
    const area = stage.current;
    if (draft && frame && area) draftBoxRef.current = boxInStage(frame, area);
  }, [draft, stage, place.slot, place.point?.x, place.point?.y, place.point?.width, place.point?.height]);
  useLayoutEffect(() => {
    const frame = layer.current;
    const area = stage.current;
    if (draft) {
      cancelUnfold();
      wasDraftRef.current = true;
      if (frame && area) draftBoxRef.current = boxInStage(frame, area);
      return;
    }
    const prev = wasDraftRef.current ? draftBoxRef.current : undefined;
    wasDraftRef.current = false;
    draftBoxRef.current = undefined;
    if (!prev || !frame || !area) return;
    const dock = frame.querySelector<HTMLElement>('[data-editor]');
    const inset = parseFloat(getComputedStyle(frame).getPropertyValue('--side-inset')) || 0;
    const areaBox = area.getBoundingClientRect();
    const currentPlace = placeRef.current;
    // A dragged or resized draft carries a top-anchored point. Re-anchor it on the draft's bottom edge
    // so the composer stays put and the conversation unfolds upward above it.
    if (currentPlace.point) {
      const customW = currentPlace.point.width !== undefined
        ? Math.round(Math.min(currentPlace.point.width, areaBox.width - 2 * inset))
        : undefined;
      const customH = currentPlace.point.height !== undefined && currentPlace.point.height >= 314
        ? Math.round(currentPlace.point.height)
        : undefined;
      if (customW !== undefined) frame.style.setProperty('--preferred-w', customW + 'px');
      else frame.style.removeProperty('--preferred-w');
      if (customH !== undefined) frame.style.setProperty('--preferred-h', customH + 'px');
      else frame.style.removeProperty('--preferred-h');
      const measured = frame.getBoundingClientRect();
      const targetW = Math.round(measured.width);
      const targetH = Math.round(measured.height);
      const x = Math.round(clamp(prev.left, inset, areaBox.width - inset - targetW));
      const y = Math.round(clamp(prev.bottom - targetH, inset, areaBox.height - inset - targetH));
      frame.style.setProperty('--wx', x + 'px');
      frame.style.setProperty('--wy', y + 'px');
      currentPlace.position({ x, y, ...(customW !== undefined ? { width: customW } : {}), ...(customH !== undefined ? { height: customH } : {}) });
    }
    if (host.motion === 'none' || window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    const next = boxInStage(frame, area);
    const dockH = dock ? Math.round(dock.getBoundingClientRect().height) : 0;
    const startH = Math.min(Math.round(next.height), Math.max(dockH, Math.round(prev.height)));
    if (next.height - startH < 8) return;
    const startTop = Math.round(next.bottom - startH);
    const startLeft = Math.round(clamp(prev.left, inset, areaBox.width - inset - next.width));
    cancelUnfold();
    const anims: Animation[] = [];
    if (typeof frame.animate === 'function') {
      const a = frame.animate(
        [
          { left: `${startLeft}px`, top: `${startTop}px`, height: `${startH}px` },
          { left: `${Math.round(next.left)}px`, top: `${Math.round(next.top)}px`, height: `${Math.round(next.height)}px` },
        ],
        { duration: UNFOLD_MS, easing: UNFOLD_EASING },
      );
      a.onfinish = () => { unfoldRef.current = unfoldRef.current.filter(x => x !== a); };
      anims.push(a);
    }
    const upper = upperRef.current;
    if (upper && typeof upper.animate === 'function') {
      const a = upper.animate(
        [
          { opacity: 0, transform: 'translateY(8px)' },
          { opacity: 1, transform: 'translateY(0)' },
        ],
        { duration: 190, delay: 30, easing: 'ease-out', fill: 'backwards' },
      );
      a.onfinish = () => { unfoldRef.current = unfoldRef.current.filter(x => x !== a); };
      anims.push(a);
    }
    unfoldRef.current = anims;
  }, [draft, stage, host.motion, cancelUnfold]);
  const wide = host.host === 'editor';
  const permission = useCallback((block: string, option: string) => on.permission(id!, block, option), [id, on.permission]);
  const sendTarget = id ?? item.layout;
  const bound = useMemo(() => ({
    searchFiles: on.searchFiles, permission: on.permission,
    send: (text, attachments, steer) => client.prompt(sendTarget, text, attachments, view?.canSteer && steer),
    stop: () => { if (id) post({ type: 'stop', sessionId: id }); },
    setMode: mode => { if (id) post({ type: 'setMode', sessionId: id, id: mode }); },
    setConfig: (configId, value, also) => { if (id) post({ type: 'setConfig', sessionId: id, configId, value, also }); },
    compact: () => { if (id) post({ type: 'compact', sessionId: id }); },
  } satisfies ComposerHandlers), [client, id, sendTarget, post, view?.canSteer, on.searchFiles, on.permission]);
  const steerQueued = !!(view?.canSteer && host.steerQueued);
  const composer = useShellComposer({
    ...view, activeSessionId: id ?? item.layout, agent: activeAgent, status,
    controls: view?.controls ?? NO_CONTROLS, turns, earlier, running: !!view?.running, floating: true,
    theme: host.theme, hidden: host.hidden, personas: host.personas, steerQueued, on: bound,
  }, !!view?.running, setNotice);
  const queue = useQueueHandlers(on, id, steerQueued && !!view?.running);
  // Option C in-place handoff: keep the floating pane visible until the standalone OS window paints
  // right over it, then silently close on commit (or restore interactivity on cancel).
  useEffect(() => {
    if (!popoutToken) return;
    return subscribeSideChatHandoff(e => {
      if (e.role !== 'popout' || e.token !== popoutToken) return;
      setPopoutToken(undefined);
      if (e.phase === 'commit') {
        const cur = itemRef.current;
        if (cur.id) dropDraft(cur.id);
        client.close(cur, false);
      }
    });
  }, [popoutToken, client]);
  // Re-dock from standalone OS window: clamp to the nearest edge inside .st-stage before first paint.
  // Note: when SideWindows mounts its first pane, child useLayoutEffect runs before React attaches the parent
  // `stage` ref, so fall back to `layer.current`'s live DOM ancestor (`[data-side-stage]`) to never miss clamping.
  // When dragged outside (> 3 px travel), keep the host pane invisible (`dock-flight`) while the standalone OS
  // window glides into place, flip to `dock-prepare` (`opacity: 1`) on `reveal`, then run the 140 ms chrome morph on `commit`.
  const dockRect = item.dockRect;
  useLayoutEffect(() => {
    if (!dockRect || dockAppliedRef.current === dockRect.token) return;
    const area = stage.current ?? layer.current?.closest<HTMLElement>('[data-side-stage]') ?? layer.current?.parentElement;
    if (!area) return;
    dockAppliedRef.current = dockRect.token;
    setDocked(true);
    const reduced = hostMotionRef.current === 'none' || window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    let willFly = false;
    if (dockRect.x !== undefined && dockRect.y !== undefined && dockRect.width !== undefined && dockRect.height !== undefined) {
      const areaBox = area.getBoundingClientRect();
      const zx = dockRect.hostW && dockRect.hostW > 1 ? window.innerWidth / dockRect.hostW : 1;
      const zy = dockRect.hostH && dockRect.hostH > 1 ? window.innerHeight / dockRect.hostH : 1;
      const inset = parseFloat(getComputedStyle(area).getPropertyValue('--side-inset')) || 14;
      const rawW = dockRect.width * zx;
      const rawH = dockRect.height * zy;
      const rawX = dockRect.x * zx - areaBox.left;
      const rawY = dockRect.y * zy - areaBox.top;
      const width = Math.round(clamp(rawW, Math.min(338, areaBox.width - 2 * inset), areaBox.width - 2 * inset));
      const height = Math.round(clamp(rawH, Math.min(140, areaBox.height - 2 * inset), areaBox.height - 2 * inset));
      const x = Math.round(clamp(rawX, inset, areaBox.width - inset - width));
      const y = Math.round(clamp(rawY, inset, areaBox.height - inset - height));
      willFly = !reduced && (Math.hypot(x - rawX, y - rawY) > 3 || Math.abs(width - rawW) > 3 || Math.abs(height - rawH) > 3);
      if (layer.current) {
        layer.current.style.setProperty('--wx', x + 'px');
        layer.current.style.setProperty('--wy', y + 'px');
        layer.current.style.setProperty('--preferred-w', width + 'px');
        layer.current.style.setProperty('--preferred-h', height + 'px');
      }
      placeRef.current.position({ x, y, width, height });
    }
    dockFlightRef.current = willFly;
    setDockRevealToken(undefined);
    setDockPhase(willFly ? 'dock-flight' : 'dock-prepare');
  }, [dockRect, stage]);
  useEffect(() => {
    if (!dockRect || !id || view?.id !== id) return;
    let cancelled = false;
    let f1 = 0;
    let f2 = 0;
    f1 = requestAnimationFrame(() => {
      f2 = requestAnimationFrame(() => {
        if (cancelled) return;
        const rect = layer.current?.getBoundingClientRect();
        const reduced = hostMotionRef.current === 'none' || window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        postSideChatHandoffReady(id, dockRect.token, 'dock', {
          ...(rect ? {
            x: Math.round(rect.left),
            y: Math.round(rect.top),
            width: Math.round(rect.width),
            height: Math.round(rect.height),
            viewportW: window.innerWidth,
            viewportH: window.innerHeight,
          } : {}),
          hidden: dockFlightRef.current,
          animate: !reduced,
        });
      });
    });
    const unsub = subscribeSideChatHandoff(e => {
      if (e.role !== 'dock' || e.token !== dockRect.token) return;
      if (e.phase === 'reveal') {
        dockFlightRef.current = false;
        setDockPhase('dock-prepare');
        setDockRevealToken(dockRect.token);
      } else if (e.phase === 'commit') {
        dockFlightRef.current = false;
        setDockRevealToken(undefined);
        setDockPhase('dock');
        window.setTimeout(() => {
          setDockPhase(undefined);
          client.clearDockRect(itemRef.current.key);
        }, 180);
      } else if (e.phase === 'cancel') {
        dockFlightRef.current = false;
        setDockRevealToken(undefined);
        setDockPhase(undefined);
        client.clearDockRect(itemRef.current.key);
      }
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(f1);
      cancelAnimationFrame(f2);
      unsub();
    };
  }, [dockRect, id, view?.id, client]);
  // After a native flight lands, confirm `opacity: 1` has committed underneath the standalone window before hiding it.
  useEffect(() => {
    if (!dockRevealToken || dockPhase !== 'dock-prepare' || !id) return;
    let cancelled = false;
    const f = requestAnimationFrame(() => {
      if (!cancelled) postSideChatHandoffReady(id, dockRevealToken, 'dock-reveal');
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(f);
    };
  }, [dockRevealToken, dockPhase, id]);
  const popout = useMemo(() => {
    if (!host.desktop || !id) return undefined;
    return () => {
      if (popoutToken) return;
      const token = crypto.randomUUID();
      setPopoutToken(token);
      // Keep the in-memory draft intact until native commits so cancel/timeout never loses text.
      stashDraft(id, false);
      const rect = layer.current?.getBoundingClientRect();
      postPopoutSideChat(id, handoffParent, rect ? {
        x: Math.round(rect.left),
        y: Math.round(rect.top),
        width: Math.round(rect.width),
        height: Math.round(rect.height),
        viewportW: window.innerWidth,
        viewportH: window.innerHeight,
      } : undefined, token);
    };
  }, [host.desktop, id, handoffParent, popoutToken]);
  const openMain = useMemo(() => {
    if (!id || !host.onOpenMain) return undefined;
    return () => {
      if (popoutToken) return;
      host.onOpenMain!(id);
    };
  }, [id, popoutToken, host.onOpenMain]);
  const fold = useCallback(() => {
    const cur = itemRef.current;
    const discardEmpty = draftRef.current && !cur.pending && !cur.view?.queued?.length && !(cur.view?.turns.length && cur.view.turns.length > offsetOf(cur.view) - (cur.view.earlier?.turns ?? 0));
    client.close(cur, discardEmpty);
  }, [client]);
  const titlePlace = useMemo<Place>(() => ({ ...place, fold, openMain, popout, popoutBusy: !!popoutToken }), [place, fold, openMain, popout, popoutToken]);
  const style = useMemo(() => paneStyle(place),
    [place.level, place.slot, place.point?.x, place.point?.y, place.point?.width, place.point?.height]);
  const onPointerDownCapture = useCallback(() => { cancelUnfold(); raise(); }, [cancelUnfold, raise]);
  const onPointerUpCapture = useCallback(() => {
    if (draftRef.current && layer.current && stage.current) draftBoxRef.current = boxInStage(layer.current, stage.current);
  }, [stage]);
  const onKeyDown = useCallback((e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'Escape' || e.defaultPrevented || imeKey(e.nativeEvent) || !layer.current?.contains(e.target as Node)) return;
    e.stopPropagation();
    fold();
  }, [fold]);
  // Stable callback keeps memoized QuoteToolbar quiet across streaming ticks while still
  // updating when handoff delivery state changes.
  const quoteExtra = useCallback((pick: QuoteAction) => {
    const index = pick.index;
    if (index === undefined) return;
    const current = itemRef.current;
    const turn = current.view?.turns[index - baseRef.current];
    if (turn?.role !== 'agent' || !turn.stop || ['error', 'cancelled'].includes(turn.stop)) return;
    const state = delivery(index, turn, pick.text);
    if (!state.pending && (sideHandoffModeRef.current !== 'send' || !state.done)) {
      return <ShareExcerpt pick={pick} mode={sideHandoffModeRef.current} send={(text, altKey) => performHandoff(index, text, altKey)} />;
    }
  }, [delivery, performHandoff]);
  return <SideQuoteContext.Provider value><ShellLayerContext.Provider value={layer}>
    <BlobUrlContext.Provider value={blobUrl}>
    <OpenBlobContext.Provider value={openBlob}>
    <FileStagerContext.Provider value={fileStager}>
    <DiffSourceContext.Provider value={diffSource}>
    <CommandStopContext.Provider value={stopCommand}>
    <AsyncTaskStopContext.Provider value={stopTask}>
    <Surface ref={layer} data-draft={draft || undefined} data-handoff={dockPhase} data-docked={docked || undefined} className="st-pane" data-side-id={id ?? item.layout} style={style}
      data-empty={empty || undefined} data-slot={place.slot} data-placement="floating" data-thread-page="branch"
      role="dialog" aria-modal={false} aria-label={place.title || t('sideChat.title')}
      onPointerDownCapture={onPointerDownCapture}
      onPointerUpCapture={onPointerUpCapture}
      onFocusCapture={raise} onKeyDown={onKeyDown}>
      <FloatingEdges place={titlePlace} />
      <div ref={upperRef} className="st-upper">
        <header className="st-title">
          <FloatingTitle place={titlePlace} leading={empty ? <StartingTitle status={status} agent={activeAgent} fallback={t('sideChat.newBranch')} /> : undefined} />
        </header>
        <div className="st-thread-wrap relative flex min-h-0 flex-1 flex-col [overflow-wrap:anywhere] [&_[data-thread]]:overscroll-x-contain">
          {view && !empty && <TurnActionsContext.Provider value={actions}>
            <PromptMarksContext.Provider value={marks}>
              <Thread session={id} focus={item.focus} jump={item.jump} fontSizes={host.fontSizes}
                turns={held.turns} running={held.running} earlier={earlier} wide={wide} blobUrl={blobUrl} contentRef={contentRef}
                commands={view.commands} summons={summons} subagents={view.subagents} agents={auth?.agents ?? host.agents} agentId={view.agent} onPermission={permission} />
            </PromptMarksContext.Provider>
          </TurnActionsContext.Provider>}
          {view && !empty && status === 'starting' && (
            <div data-plan-dock className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex flex-col">
              <ConnectingNotice status={status} agent={activeAgent} />
            </div>
          )}
          <QuoteToolbar root={root} session={id} floating extra={quoteExtra} />
        </div>
      </div>
      <ShellLayerContext.Provider value={empty ? stage : layer}>
        <DockStack className={cn('st-dock', wide && host.composer === 'island' && 'mx-auto w-full max-w-[calc(var(--chat-w)+2*var(--page))]')} data-editor={id ?? item.layout}>
          {(notice || error) && <div role="status" className="st-notice text-3">{notice || error}</div>}
          {view && foundAgent && !editable && <Notice status={view.status}
            agent={foundAgent} error={view.error} errorNote={view.errorNote} authMethods={view.authMethods}
            accounts={auth?.accounts ?? host.accounts?.filter(a => a.agent === view.agent)} accountId={view.accountId}
            remoteAuth={!!auth} remoteHost={auth ? parseRemoteFolder(view.cwd)?.alias : undefined}
            accountAction={auth?.action} install={auth?.install}
            onLogin={methodId => post({ type: 'login', sessionId: view.id, methodId })}
            onRetry={() => post({ type: 'retry', sessionId: view.id })}
            onSelectAccount={account => post({ type: 'selectAccount', sessionId: view.id, id: account })}
            onAddAccount={via => post({ type: 'addAccount', sessionId: view.id, agent: view.agent, via })}
            onAddAccountKey={auth ? undefined : key => post({ type: 'addAccountKey', agent: view.agent, key })}
            onUnlock={auth ? undefined : () => post({ type: 'unlockCredentials', sessionId: view.id, agent: view.agent })} />}
          {view && question && <Questions block={question} draftKey={id + ':' + question.id}
            onAnswer={(...args) => host.on.answer?.(view.id, ...args)} />}
          {view && !!held.queued?.length && <Queue items={held.queued} composer={composer} blobUrl={blobUrl} on={queue} />}
          <Composer {...composer} main floating resetKey={item.layout} draftKey={id ?? item.layout} sessionId={id ?? item.layout}
            placeholder={t(empty ? 'sideChat.ask' : 'sideChat.continue')} />
        </DockStack>
      </ShellLayerContext.Provider>
    </Surface>
    </AsyncTaskStopContext.Provider>
    </CommandStopContext.Provider>
    </DiffSourceContext.Provider>
    </FileStagerContext.Provider>
    </OpenBlobContext.Provider>
    </BlobUrlContext.Provider>
  </ShellLayerContext.Provider></SideQuoteContext.Provider>;
});
