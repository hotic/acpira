import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type RefObject } from 'react';
import { Check, CornerUpLeft } from 'lucide-react';
import { launchable } from '@acpira/shared/agentOrder';
import { firstPlainLine } from '@acpira/shared/subagents';
import type { AgentBlock, AgentInfo, AgentTurn, SessionSummary, Turn } from '@acpira/shared/transcript';
import { canFloatBranch } from '../chat/forkBranches';
import { forkTargets } from '../chat/turnActionHelpers';
import { t } from '../i18n';
import { useStableList } from '../ui/useStableList';
import { Button, IconButton } from '../ui/Button';
import { safeT, SectionBoundary, SectionErrorCard } from '../ui/SectionBoundary';
import type { ShellProps } from './ShellProps';
import type { ShellHandlers } from '../chat/shellHandlers';
import type { QuoteAction } from '../chat/QuoteToolbar';
import { appendSessionDraft, dropDraft } from '../chat/useComposerDraft';
import { pushShellToast } from '../desktop';
import { buildSideHandoffDraft, handoffButtonHint, resolveHandoffMode, sameSideHandoffDraft } from '../chat/side/handoff';
import { ChatList } from '../chat/side/List';
import { AgentPicker, ShareExcerpt } from '../chat/side/Selection';
import { unwrapResult } from '../chat/side/Receipt';
import { SideWindow, offsetOf, type SideHost } from './SideWindow';
import { paneStyle, useSideWindows, type Place, type Point, type SideWindowStore } from '../chat/side/windows';
import { SIDE_STREAM_COMMIT_OFF_MS, SIDE_STREAM_COMMIT_ON_MS, type SideChatClient, type SideOpenMeta } from '../chat/side/client';
import '../chat/side/side.css';

const EMPTY_HANDOFFS: string[] = [];
const EMPTY_RECEIPTS: readonly ReceiptItem[] = [];
const EMPTY_META: SideOpenMeta = { open: [], drafts: [] };
const NOOP_SUBSCRIBE = () => () => {};

type ReceiptItem = { id?: string; text: string };
const blockReceiptCache = new WeakMap<readonly AgentBlock[], readonly ReceiptItem[]>();

function agentReceipts(blocks: readonly AgentBlock[]): readonly ReceiptItem[] {
  if (!Array.isArray(blocks)) return EMPTY_RECEIPTS;
  const cached = blockReceiptCache.get(blocks);
  if (cached) return cached;
  let found: ReceiptItem[] | undefined;
  for (const b of blocks) {
    if (b?.type === 'steer' && b.id?.startsWith('side:')) (found ??= []).push(b);
  }
  const result = found ?? EMPTY_RECEIPTS;
  blockReceiptCache.set(blocks, result);
  return result;
}

// A streaming main reply changes the turns array on every push. Settled agent turns keep their
// `blocks` array reference via `reusePatch`, so only the live tail turn is scanned per push.
function receipts(turns: Turn[]): ReceiptItem[] {
  const found: ReceiptItem[] = [];
  for (const turn of turns) {
    if (!turn) continue;
    if (turn.role === 'user') {
      if (turn.id?.startsWith('side:')) found.push(turn);
    } else {
      const list = agentReceipts(turn.blocks);
      for (const item of list) found.push(item);
    }
  }
  return found;
}

function delivered(items: readonly ReceiptItem[]) {
  const sent = new Map<string, Set<string>>();
  for (const { id, text } of items) {
    if (!id) continue;
    const key = id.slice(0, id.lastIndexOf(':') + 1);
    if (!sent.has(key)) sent.set(key, new Set());
    sent.get(key)!.add(unwrapResult(text));
  }
  return sent;
}

function floatParent(list: SessionSummary[], id: string, origin?: string) {
  const child = list.find(s => s.id === id);
  if (!child) return;
  const direct = child.sideChatOf ?? (child.branchOf ? origin : undefined);
  for (const candidate of [direct, child.branchOf]) {
    if (candidate && candidate !== id && canFloatBranch(child, list.find(s => s.id === candidate))) return candidate;
  }
}

export function useSideChat(p: ShellProps, on: ShellHandlers, agents: AgentInfo[], enabled: boolean, showListEntry = true) {
  const parent = p.activeSessionId;
  const client = p.sideChats;
  const active = !!(client && parent && enabled);
  const subscribeMeta = useCallback(
    (cb: () => void) => (client && parent ? client.subscribeMeta(parent, cb) : NOOP_SUBSCRIBE()),
    [client, parent],
  );
  const getMeta = useCallback(
    () => (client && parent ? client.openMeta(parent) : EMPTY_META),
    [client, parent],
  );
  const meta = useSyncExternalStore(subscribeMeta, getMeta);
  const floatingIds = useMemo(() => (meta.open.length ? new Set(meta.open) : undefined), [meta.open]);
  // All prompted side chats stay visible under their parent in the session tree; only hide unprompted floating drafts
  // until the first message is sent or the draft is expanded into the main view.
  const sessions = useMemo(() => {
    if (!meta.drafts.length) return p.sessions;
    const drafts = new Set(meta.drafts);
    return p.sessions.filter(s => !drafts.has(s.id) || s.id === parent);
  }, [p.sessions, meta.drafts, parent]);
  const entries = useStableList(useMemo(() => {
    if (!parent) return [];
    const drafts = meta.drafts.length ? new Set(meta.drafts) : undefined;
    const root = p.sessions.find(s => s.id === parent);
    return p.sessions.filter(s => s.id !== parent && (s.sideChatOf === parent || s.branchOf === parent)
      && !drafts?.has(s.id) && canFloatBranch(s, root));
  }, [p.sessions, parent, meta.drafts]));
  const targets = useStableList(useMemo(() => launchable(agents), [agents]));
  const forkList = useStableList(useMemo(() => forkTargets(agents, p.agent.id), [agents, p.agent.id]));
  const sources = useMemo(() => new Map(entries.map(s => [s.id, (at: number) => client?.open(parent!, s.id, at)])), [entries, client, parent]);
  const sideHandoffs = useStableList(p.sideHandoffs ?? EMPTY_HANDOFFS);
  const sideHandoffsRef = useRef(sideHandoffs);
  sideHandoffsRef.current = sideHandoffs;
  const parentRef = useRef(parent);
  parentRef.current = parent;
  const sessionsRef = useRef(p.sessions);
  sessionsRef.current = p.sessions;
  const turnsRef = useRef(p.turns);
  turnsRef.current = p.turns;
  const earlierRef = useRef(p.earlier);
  earlierRef.current = p.earlier;
  const baseRef = useRef(p.earlier?.turns ?? 0);
  baseRef.current = p.earlier?.turns ?? 0;
  const pendingOpenRef = useRef<{ parentId: string; id: string } | undefined>(undefined);
  const pendingCreateRef = useRef<{ parentId: string; agent: string } | undefined>(undefined);
  // Open a pending float-back or deferred sub-session creation once the target parent session becomes active.
  useEffect(() => {
    if (!client || !parent || p.catchingUp) return;
    // A legacy peer cannot satisfy a pending request. Drop it instead of replaying after an upgrade.
    const unsupported = p.remoteAuth && !p.remoteSideChat;
    if (!active && !unsupported) return;
    const openReq = pendingOpenRef.current;
    if (openReq && parent === openReq.parentId) {
      pendingOpenRef.current = undefined;
      if (active) client.open(parent, openReq.id);
    }
    const createReq = pendingCreateRef.current;
    if (createReq && parent === createReq.parentId) {
      pendingCreateRef.current = undefined;
      if (active) client.create(parent, createReq.agent);
    }
  }, [active, client, parent, p.catchingUp, p.remoteAuth, p.remoteSideChat]);
  const showSide = useCallback((id: string) => {
    if (client && parentRef.current) client.open(parentRef.current, id);
  }, [client]);
  const createSide = useCallback((agent: string, turnIndex?: number) => {
    if (client && parentRef.current) client.create(parentRef.current, agent, undefined, turnIndex);
  }, [client]);
  const createForSession = useCallback((targetParentId: string, agent: string) => {
    if (!client) return;
    if (targetParentId === parentRef.current) {
      client.create(targetParentId, agent);
      return;
    }
    pendingCreateRef.current = { parentId: targetParentId, agent };
    on.selectSession(targetParentId);
  }, [client, on.selectSession]);
  const resolveHandoffParent = useCallback((directParentId: string | undefined, fallbackParent: string) => {
    if (directParentId && sessionsRef.current.some(s => s.id === directParentId)) return directParentId;
    return fallbackParent;
  }, []);
  const openInMain = useCallback((id: string) => {
    if (!client) return;
    const item = client.snapshot().find(i => i.id === id);
    if (item) client.close(item, false);
    on.selectSession(id);
  }, [client, on.selectSession]);
  const floatSession = useCallback((id: string, explicitParentId?: string) => {
    if (!client) return;
    const targetParent = explicitParentId ?? floatParent(sessionsRef.current, id);
    if (!targetParent || targetParent === id) return;
    if (targetParent === parentRef.current) {
      client.open(targetParent, id);
      return;
    }
    pendingOpenRef.current = { parentId: targetParent, id };
    on.selectSession(targetParent);
  }, [client, on.selectSession]);
  const activeFloatParent = useMemo(
    () => active && parent ? floatParent(p.sessions, parent, p.forkedFrom?.sessionId) : undefined,
    [active, parent, p.sessions, p.forkedFrom?.sessionId],
  );
  const activeFloatParentRef = useRef(activeFloatParent);
  activeFloatParentRef.current = activeFloatParent;
  const floatActive = useMemo(
    () => (activeFloatParent && parent ? () => floatSession(parent, activeFloatParent) : undefined),
    [activeFloatParent, parent, floatSession],
  );
  // Track handoffs sent while viewing a child branch in the main window (matching StandaloneSideShell).
  const [mainDelivered, setMainDelivered] = useState<Set<string>>(() => new Set());
  const [mainPending, setMainPending] = useState<Set<string>>(() => new Set());
  const mainWaitersRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    setMainDelivered(new Set());
    setMainPending(new Set());
  }, [parent]);
  useEffect(() => () => {
    if (!client) return;
    for (const rid of mainWaitersRef.current) client.cancelHandoff(rid);
    mainWaitersRef.current.clear();
  }, [client, parent]);
  const mainDeliveredRef = useRef(mainDelivered);
  mainDeliveredRef.current = mainDelivered;
  const sideHandoffModeRef = useRef(p.sideHandoffMode);
  sideHandoffModeRef.current = p.sideHandoffMode;
  const titleRef = useRef(p.title);
  titleRef.current = p.title;
  const sendMainHandoff = useCallback((turnIndex: number, text: string, altKey = false) => {
    const id = parentRef.current;
    const targetParent = activeFloatParentRef.current;
    if (!client || !id || !targetParent) return;
    const mode = resolveHandoffMode(sideHandoffModeRef.current, altKey);
    if (mode === 'composer') {
      const draft = buildSideHandoffDraft({ sessionId: id, title: titleRef.current, turnIndex, turns: turnsRef.current, earlier: earlierRef.current, text });
      appendSessionDraft(targetParent, draft, sameSideHandoffDraft, true);
      on.selectSession(targetParent);
      return;
    }
    const key = `${turnIndex}:${text}`;
    setMainPending(prev => new Set(prev).add(key));
    const reqId = client.handoffDirect(targetParent, id, turnIndex, text, error => {
      mainWaitersRef.current.delete(reqId);
      setMainPending(prev => { const next = new Set(prev); next.delete(key); return next; });
      if (error) {
        pushShellToast({ type: 'toast', level: 'error', text: error });
        return;
      }
      setMainDelivered(prev => new Set(prev).add(key));
      on.selectSession(targetParent);
    });
    mainWaitersRef.current.add(reqId);
  }, [client, on.selectSession]);
  const forkCut = p.forkedFrom?.turnIndex ?? -1;
  const forkCutRef = useRef(forkCut);
  forkCutRef.current = forkCut;
  const mainTurnStart = useMemo(() => {
    if (!activeFloatParent || !parent) return undefined;
    return (turn: AgentTurn, index: number, text: string) => {
      if (!text || index <= forkCut || !turn.stop || ['error', 'cancelled'].includes(turn.stop)) return null;
      const key = `${index}:${text}`;
      const busy = mainPending.has(key);
      const done = mainDelivered.has(key) && p.sideHandoffMode === 'send';
      const Icon = done ? Check : CornerUpLeft;
      const label = done ? t('sideChat.sent') : handoffButtonHint(p.sideHandoffMode);
      return <span className="inline-flex" title={done ? label : undefined}>
        <IconButton size="sm" data-action="hand-off" data-delivery={done ? 'sent' : 'ready'}
          disabled={done || busy} title={label} aria-label={label}
          onClick={e => sendMainHandoff(index, text, e.altKey)}>
          <Icon strokeWidth={1.5} />
        </IconButton>
      </span>;
    };
  }, [activeFloatParent, parent, forkCut, mainDelivered, mainPending, p.sideHandoffMode, sendMainHandoff]);
  const detachSide = useCallback((id: string) => {
    if (!client || !on.detachBranch) return;
    const item = client.snapshot().find(i => i.id === id);
    if (item) client.close(item, false);
    on.detachBranch(id, true);
  }, [client, on]);
  const removeSide = useCallback((id: string) => {
    const owner = parentRef.current;
    if (!client || !owner) return;
    for (const key of sideHandoffsRef.current) if (key.startsWith('side:' + id + ':')) on.dequeue?.(owner, key);
    const item = client.snapshot().find(i => i.id === id);
    if (item) {
      dropDraft(item.layout);
      client.close(item);
    }
    dropDraft(id);
    void on.deleteSession(id);
  }, [client, on]);
  const fontSizes = p.look && `${p.look.uiFontSize}/${p.look.codeFontSize}`;
  const stableAgents = useStableList(p.remoteAuth ? agents : p.agents);
  const host = useMemo<SideHost>(() => ({
    host: p.host,
    desktop: p.desktop,
    theme: p.theme,
    motion: p.appearance.motion,
    composer: p.appearance.composer,
    fontSizes,
    agents: stableAgents,
    targets,
    accounts: p.accounts,
    hidden: p.hidden,
    personas: p.personas,
    sideHandoffs,
    sideHandoffMode: p.sideHandoffMode,
    steerQueued: p.steerQueued,
    blobBase: p.blobBase,
    on: p.on,
    onOpenMain: openInMain,
    resolveHandoffParent,
  }), [p.host, p.desktop, p.theme, p.appearance.motion, p.appearance.composer, fontSizes, stableAgents, targets, p.accounts, p.hidden, p.personas, sideHandoffs, p.sideHandoffMode, p.steerQueued, p.blobBase, p.on, openInMain, resolveHandoffParent]);
  const results = useStableList(useMemo(() => active ? receipts(p.turns) : [], [active, p.turns]));
  const sent = useMemo(() => delivered(results), [results]);
  const entry = useMemo(() => (active && showListEntry && entries.length
    ? <ChatList key={parent} entries={entries} agents={targets} show={showSide}
      rename={on.renameSession} suggest={on.suggestSessionTitle} detach={on.detachBranch ? detachSide : undefined} remove={removeSide} />
    : null), [active, showListEntry, entries, parent, targets, showSide, on.renameSession, on.suggestSessionTitle, on.detachBranch, detachSide, removeSide]);
  const extra = useCallback((pick: QuoteAction) => {
    const list = sessionsRef.current;
    const current = list.find(s => s.id === parentRef.current);
    const inChild = current && list.some(s => s.id === current.sideChatOf || s.id === current.branchOf);
    if (!inChild) return <AgentPicker pick={pick} agents={forkList} onPick={agent => client?.create(parentRef.current!, agent, pick.text)} />;
    const index = pick.index;
    if (activeFloatParentRef.current && index !== undefined && index > forkCutRef.current) {
      const turn = turnsRef.current[index - baseRef.current];
      if (turn?.role === 'agent' && turn.stop && !['error', 'cancelled'].includes(turn.stop)
        && (sideHandoffModeRef.current !== 'send' || !mainDeliveredRef.current.has(`${index}:${pick.text}`))) {
        return <ShareExcerpt pick={pick} mode={sideHandoffModeRef.current} send={(text, altKey) => sendMainHandoff(index, text, altKey)} />;
      }
    }
  }, [client, forkList, sendMainHandoff]);
  const windows = useMemo(() => (active && client && parent
    ? <SideWindows key={parent} parent={parent} client={client} host={host} sent={sent} viewHidden={!!p.viewHidden} />
    : null), [active, client, parent, host, sent, p.viewHidden]);
  if (!active) return { sessions };
  return { sessions, sources, entry, extra, windows, floatingIds, create: createSide, createForSession, floatSession, floatActive, mainTurnStart };
}

const SideWindowSlot = memo(function SideWindowSlot({ itemKey, layoutKey, client, panes, host, sent, stage }: {
  itemKey: string;
  layoutKey: string;
  client: SideChatClient;
  panes: SideWindowStore;
  host: SideHost;
  sent: Map<string, Set<string>>;
  stage: RefObject<HTMLDivElement | null>;
}) {
  const subscribeItem = useCallback((cb: () => void) => client.subscribeItem(itemKey, cb), [client, itemKey]);
  const getItem = useCallback(() => client.itemSnapshot(itemKey), [client, itemKey]);
  const item = useSyncExternalStore(subscribeItem, getItem);
  const subscribeLayout = useCallback((cb: () => void) => panes.subscribe(layoutKey, cb), [panes, layoutKey]);
  const getLayout = useCallback(() => panes.get(layoutKey), [panes, layoutKey]);
  const layout = useSyncExternalStore(subscribeLayout, getLayout);
  const itemRef = useRef(item);
  itemRef.current = item;
  useLayoutEffect(() => () => panes.hide(layoutKey), [panes, layoutKey]);
  const focus = item?.focus;
  useLayoutEffect(() => {
    if (focus !== undefined) panes.open(layoutKey);
  }, [panes, layoutKey, focus]);
  const raise = useCallback(() => panes.raise(layoutKey), [panes, layoutKey]);
  const position = useCallback((p: Point) => panes.position(layoutKey, p), [panes, layoutKey]);
  const fold = useCallback(() => {
    if (itemRef.current) client.close(itemRef.current);
  }, [client]);
  const view = item?.view;
  const title = view && view.turns.length + (view.earlier?.turns ?? 0) > offsetOf(view)
    ? view.title : firstPlainLine((item?.pending?.text ?? view?.queued?.[0]?.text ?? '').slice(0, 160)) ?? '';
  const place = useMemo<Place>(() => ({
    title, point: layout.point, level: layout.level, slot: layout.slot, position, fold,
  }), [title, layout.point, layout.level, layout.slot, position, fold]);
  if (!item || !item.visible) return null;
  return <SideWindow client={client} host={host} place={place} item={item} sent={sent} raise={raise} stage={stage} />;
});

const SideWindows = memo(function SideWindows({ client, parent, host, sent, viewHidden }: {
  client: SideChatClient;
  parent: string;
  host: SideHost;
  sent: Map<string, Set<string>>;
  viewHidden: boolean;
}) {
  const subscribeKeys = useCallback((cb: () => void) => client.subscribeKeys(parent, cb), [client, parent]);
  const getKeys = useCallback(() => client.visibleKeys(parent), [client, parent]);
  const keys = useSyncExternalStore(subscribeKeys, getKeys);
  const stage = useRef<HTMLDivElement>(null);
  const panes = useSideWindows();
  const layouts = useRef(new Map<string, string>());
  useEffect(() => {
    const sync = () => {
      const pace = host.motion === 'none' ? SIDE_STREAM_COMMIT_OFF_MS : SIDE_STREAM_COMMIT_ON_MS;
      client.configureStream(pace, viewHidden || document.hidden);
    };
    sync();
    document.addEventListener('visibilitychange', sync);
    return () => {
      document.removeEventListener('visibilitychange', sync);
      client.configureStream(0, false);
    };
  }, [client, host.motion, viewHidden]);
  useLayoutEffect(() => () => { client.closeParent(parent); }, [client, parent]);
  if (!keys.length) return null;
  return <div ref={stage} className="st-stage" data-side-stage="" data-multiple={keys.length > 1 || undefined} data-theme={host.theme}>
    {keys.map(itemKey => {
      const item = client.itemSnapshot(itemKey);
      if (item?.id && !layouts.current.has(item.id)) layouts.current.set(item.id, item.layout);
      const layoutKey = (item?.id && layouts.current.get(item.id)) || item?.layout || itemKey;
      return (
        <SectionBoundary
          key={layoutKey}
          name="side-chat"
          resetKey={itemKey}
          fallback={(error, reset) => (
            <div className="st-pane pointer-events-auto" style={paneStyle(panes.get(layoutKey))}>
              <SectionErrorCard
                name="side-chat"
                error={error}
                onReset={reset}
                className="m-0 border-0 bg-transparent"
                extra={
                  <Button size="sm" onClick={() => { const cur = client.itemSnapshot(itemKey); if (cur) client.close(cur); }}>
                    {safeT('common.close', 'Close')}
                  </Button>
                }
              />
            </div>
          )}
        >
          <SideWindowSlot itemKey={itemKey} layoutKey={layoutKey}
            client={client} panes={panes} host={host} sent={sent} stage={stage} />
        </SectionBoundary>
      );
    })}
  </div>;
});
