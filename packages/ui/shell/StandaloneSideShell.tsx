import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Check, CornerUpLeft, Pin } from 'lucide-react';
import { parseRemoteFolder } from '@acpira/shared/remote';
import type { WebviewMsg } from '@acpira/shared/protocol';
import type { AgentTurn, QuestionBlock, SessionView, Turn } from '@acpira/shared/transcript';
import { AppearanceContext, appearanceDataAttrs } from '../appearance';
import { lookAttrs } from '../look';
import { DesktopContext, desktopOS, pageCaption, pendingPopoutPrepare, postDockSideChat, postGrowSideChat, postHandoffSideChat, postSideChatHandoffReady, postWindowControl, subscribeSideChatHandoff, useShellCommands, useWindowLights, useWindowPinned } from '../desktop';
import { t, useLocale } from '../i18n';
import { AsyncTaskStopContext, BlobUrlContext, CommandStopContext, DiffSourceContext, FileStagerContext, OpenBlobContext, OpenToolFileContext } from '../markdown/fileLinks';
import { IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { DockStack } from '../ui/DockStack';
import { ShellLayerContext } from '../ui/Overlay';
import { useStableList } from '../ui/useStableList';
import { Composer } from '../chat/Composer';
import { ConnectingNotice, Notice } from '../chat/Notice';
import { Questions } from '../chat/Questions';
import { Queue, useQueueHandlers } from '../chat/Queue';
import { SideQuoteContext } from '../chat/Quotes';
import { QuoteToolbar, type QuoteAction } from '../chat/QuoteToolbar';
import { PromptMarksContext } from '../chat/Turns';
import { TurnActionsContext } from '../chat/TurnActions';
import { heldPrompt } from '../chat/heldPrompt';
import { restoreStashedDraft, stashDraft } from '../chat/useComposerDraft';
import { buildSideHandoffDraft, handoffButtonHint, resolveHandoffMode } from '../chat/side/handoff';
import { ShareExcerpt } from '../chat/side/Selection';
import { PopoutDockIcon } from '../chat/side/windows';
import { WindowCaption } from './DesktopFrame';
import { useFileStager } from './fileStager';
import { StartingTitle, offsetOf } from './SideWindow';
import type { ShellProps } from './ShellProps';
import { Thread } from './Thread';
import { useShellComposer, type ComposerHandlers } from './useShellComposer';
import '../chat/side/side.css';

const NO_TURNS: Turn[] = [];
const NO_CONTROLS = { modes: [], options: [] };

export interface StandaloneSideShellProps extends Pick<ShellProps,
  'appearance' | 'theme' | 'look' | 'agent' | 'agents' | 'accounts' | 'accountId' | 'hidden'
  | 'title' | 'status' | 'error' | 'errorNote' | 'authMethods' | 'turns' | 'earlier'
  | 'running' | 'queued' | 'canStopCommands' | 'forkedFrom' | 'controls' | 'commands'
  | 'steerQueued' | 'sideHandoffMode' | 'personas' | 'activeSessionId' | 'sessions' | 'cwd' | 'blobBase' | 'subagents' | 'on'> {
  session?: SessionView;
  post: (m: WebviewMsg) => void;
  handoffResult?: { requestId: string; error?: string };
}

// Standalone native OS window for a detached side chat: keeps only the side chat's own thread,
// composer, StartPicker (while empty), always-on-top pin, dock-back action, and handoff to parent.
export function StandaloneSideShell(p: StandaloneSideShellProps) {
  useLocale();
  const root = useRef<HTMLDivElement>(null);
  const contentEl = useRef<HTMLDivElement>(null);
  const contentRef = useCallback((el: HTMLDivElement | null) => { contentEl.current = el; }, []);
  const pinned = useWindowPinned();
  useWindowLights(root, true, [p.appearance.density]);
  useShellCommands(useCallback(cmd => {
    if (cmd === 'close') postWindowControl('close');
  }, []));

  const [notice, setNotice] = useState('');
  const [delivered, setDelivered] = useState<Set<string>>(() => new Set());
  const [pendingHandoff, setPendingHandoff] = useState<Set<string>>(() => new Set());
  const inflightRef = useRef(new Map<string, { key: string; id: string; parentId: string }>());
  const [insertedKey, setInsertedKey] = useState<string>();
  const [popoutToken, setPopoutToken] = useState<string | undefined>(() => pendingPopoutPrepare()?.token);
  const [handoffPhase, setHandoffPhase] = useState<'popout-prepare' | 'popout' | undefined>(() => pendingPopoutPrepare() ? 'popout-prepare' : undefined);
  const [dockToken, setDockToken] = useState<string>();
  useEffect(() => subscribeSideChatHandoff(e => {
    if (e.role === 'popout') {
      if (e.phase === 'prepare') {
        setPopoutToken(e.token);
        setHandoffPhase('popout-prepare');
      } else if (e.phase === 'commit') {
        setPopoutToken(undefined);
        setHandoffPhase('popout');
        window.setTimeout(() => setHandoffPhase(undefined), 210);
      } else {
        setPopoutToken(undefined);
        setHandoffPhase(undefined);
      }
    } else if (e.role === 'dock' && e.phase === 'cancel') {
      setDockToken(undefined);
    }
  }), []);
  useEffect(() => {
    const res = p.handoffResult;
    if (!res) return;
    const entry = inflightRef.current.get(res.requestId);
    if (!entry) {
      if (res.error) setNotice(res.error);
      return;
    }
    inflightRef.current.delete(res.requestId);
    setPendingHandoff(prev => { const next = new Set(prev); next.delete(entry.key); return next; });
    if (res.error) {
      setNotice(res.error);
      return;
    }
    setDelivered(prev => new Set(prev).add(entry.key));
    postHandoffSideChat(entry.id, entry.parentId);
  }, [p.handoffResult]);
  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(''), 3800);
    return () => window.clearTimeout(timer);
  }, [notice]);
  useEffect(() => {
    if (!insertedKey) return;
    const timer = window.setTimeout(() => setInsertedKey(undefined), 1800);
    return () => window.clearTimeout(timer);
  }, [insertedKey]);

  const id = p.activeSessionId;
  const auth = p.session?.remoteAuth;
  const connected = !auth || !!auth.sideChat;
  // Without copied turns the view omits forkedFrom, but the list still names the direct parent.
  const parentId = useMemo(() => {
    if (!connected) return;
    if (p.forkedFrom) return p.forkedFrom.sessionId;
    const summary = p.sessions.find(s => s.id === id);
    return summary?.sideChatOf ?? summary?.branchOf;
  }, [id, p.forkedFrom, p.sessions, connected]);
  const base = p.earlier?.turns ?? 0;
  const start = offsetOf(p.session);
  const turns = useMemo(() => start === base ? p.turns : p.turns.slice(start - base), [p.turns, start, base]);
  const earlier = useMemo(() => start === base ? p.earlier : { turns: start, blocks: 0 }, [start, base, p.earlier]);
  const held = useMemo(() => heldPrompt(turns, p.running, p.status, p.queued), [turns, p.running, p.status, p.queued]);
  const empty = !held.turns.length;
  const wasEmptyRef = useRef(empty);
  // Signal native once the popped-out session has painted its first frame so reveal happens with zero white flash.
  useEffect(() => {
    if (!popoutToken || !id || p.session?.id !== id) return;
    let cancelled = false;
    let f1 = 0;
    let f2 = 0;
    f1 = requestAnimationFrame(() => {
      f2 = requestAnimationFrame(() => {
        if (!cancelled) postSideChatHandoffReady(id, popoutToken, 'popout');
      });
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(f1);
      cancelAnimationFrame(f2);
    };
  }, [popoutToken, id, p.session?.id]);
  // A popped-out compact draft starts at the floating draft's exact height (0 px jump); grow upward on first message.
  useEffect(() => {
    if (wasEmptyRef.current && !empty && window.innerHeight < 380) {
      postGrowSideChat(480);
    }
    wasEmptyRef.current = empty;
  }, [empty]);
  const editable = p.status === 'ready' || p.status === 'starting';
  const last = turns.at(-1);
  const question = p.running && last?.role === 'agent' && Array.isArray(last.blocks)
    && last.blocks.find((b): b is QuestionBlock => b?.type === 'question' && !b.outcome);

  const summons = useStableList(useMemo(() => p.personas?.map(x => x.name) ?? [], [p.personas]));
  const marks = useMemo(() => ({ commands: p.commands, summons }), [p.commands, summons]);
  const { blobBase, on, post } = p;
  const blobUrl = useMemo(() => blobBase && id ? (blob: string) => blobBase + '/' + id + '/' + blob : undefined, [blobBase, id]);
  const fileStager = useFileStager(id, on.imageBlob, blobUrl);
  const openBlob = useMemo(() => id && on.openBlob ? (name: string) => on.openBlob!(id, name) : undefined, [id, on.openBlob]);
  const openToolFile = useMemo(() => id && on.openFile ? (path: string, line?: number) => on.openFile!(id, path, line) : undefined, [id, on.openFile]);
  const diffSource = useMemo(() => id && on.diffSource ? (tool: string, nth: number) => on.diffSource!(id, tool, nth) : undefined, [id, on.diffSource]);
  const stopCommand = useMemo(() => id && p.canStopCommands && on.stopCommand
    ? (tool: string) => on.stopCommand!(id, tool) : undefined, [id, p.canStopCommands, on.stopCommand]);
  const stopTask = useMemo(() => id && p.status !== 'readonly' && on.stopAsyncTask
    ? (task: string) => on.stopAsyncTask!(id, task) : undefined, [id, p.status, on.stopAsyncTask]);
  const permission = useCallback((block: string, option: string) => { if (id) on.permission(id, block, option); }, [id, on.permission]);

  const sideHandoffModeRef = useRef(p.sideHandoffMode);
  sideHandoffModeRef.current = p.sideHandoffMode;
  const titleRef = useRef(p.title);
  titleRef.current = p.title;
  const earlierRef = useRef(p.earlier);
  earlierRef.current = p.earlier;
  const sendHandoff = useCallback((turnIndex: number, text: string, altKey = false) => {
    if (!id || !parentId) return;
    const mode = resolveHandoffMode(sideHandoffModeRef.current, altKey);
    if (mode === 'composer') {
      const draft = buildSideHandoffDraft({ sessionId: id, title: titleRef.current, turnIndex, turns: turnsRef.current, earlier: earlierRef.current, text });
      postHandoffSideChat(id, parentId, draft);
      setInsertedKey(`${turnIndex}:${text}`);
      return;
    }
    const key = `${turnIndex}:${text}`;
    const requestId = `standalone:${crypto.randomUUID()}`;
    inflightRef.current.set(requestId, { key, id, parentId });
    setPendingHandoff(prev => new Set(prev).add(key));
    post({ type: 'sideChat', sessionId: parentId, requestId, op: { action: 'handoff', id, turnIndex, text } });
  }, [id, parentId, post]);

  const handoff = useCallback((turn: AgentTurn, index: number, text: string) => {
    if (!id || !parentId || !text || !turn.stop || ['error', 'cancelled'].includes(turn.stop)) return;
    const key = `${index}:${text}`;
    const justInserted = insertedKey === key;
    const busy = pendingHandoff.has(key);
    const sendDone = delivered.has(key) && p.sideHandoffMode === 'send';
    const Icon = (justInserted || sendDone) ? Check : CornerUpLeft;
    const label = justInserted ? t('sideChat.inserted') : sendDone ? t('sideChat.sent') : handoffButtonHint(p.sideHandoffMode);
    return <span className="inline-flex" title={sendDone ? label : undefined}>
      <IconButton size="sm" data-action="hand-off" data-delivery={(justInserted || sendDone) ? 'sent' : 'ready'}
        disabled={sendDone || busy} title={label} aria-label={label}
        onClick={e => sendHandoff(index, text, e.altKey)}>
        <Icon strokeWidth={1.5} />
      </IconButton>
    </span>;
  }, [id, parentId, delivered, pendingHandoff, insertedKey, p.sideHandoffMode, sendHandoff]);
  const actions = useMemo(() => id ? { sessionId: id, controls: p.controls, start: handoff } : undefined, [id, p.controls, handoff]);

  const bound = useMemo<ComposerHandlers>(() => ({
    searchFiles: on.searchFiles,
    permission: on.permission,
    send: (text, attachments, steer) => { if (id) post({ type: 'send', sessionId: id, text, attachments, steer: p.session?.canSteer && steer }); },
    stop: () => { if (id) post({ type: 'stop', sessionId: id }); },
    setMode: mode => { if (id) post({ type: 'setMode', sessionId: id, id: mode }); },
    setConfig: (configId, value, also) => { if (id) post({ type: 'setConfig', sessionId: id, configId, value, also }); },
    compact: () => { if (id) post({ type: 'compact', sessionId: id }); },
  }), [id, post, p.session?.canSteer, on.searchFiles, on.permission]);
  const steerQueued = !!(p.session?.canSteer && p.steerQueued);
  const composer = useShellComposer({
    ...p.session, activeSessionId: id, agent: p.agent, status: connected ? p.status : 'readonly',
    controls: p.controls ?? NO_CONTROLS, turns, earlier, running: p.running, floating: true,
    theme: p.theme, hidden: p.hidden, personas: p.personas, steerQueued, on: bound,
  }, p.running, setNotice);
  const queue = useQueueHandlers(on, id, steerQueued && p.running);

  // Preserve unsent draft text across pop-out handoff.
  if (id) restoreStashedDraft(id);

  const turnsRef = useRef(p.turns);
  turnsRef.current = p.turns;
  const baseRef = useRef(base);
  baseRef.current = base;
  const quoteExtra = useCallback((pick: QuoteAction) => {
    const index = pick.index;
    if (index === undefined || !parentId) return;
    const turn = turnsRef.current[index - baseRef.current];
    if (turn?.role !== 'agent' || !turn.stop || ['error', 'cancelled'].includes(turn.stop)) return;
    if (sideHandoffModeRef.current !== 'send' || !delivered.has(`${index}:${pick.text}`)) {
      return <ShareExcerpt pick={pick} mode={sideHandoffModeRef.current} send={(text, altKey) => sendHandoff(index, text, altKey)} />;
    }
  }, [parentId, delivered, sendHandoff]);

  const fontSizes = p.look && `${p.look.uiFontSize}/${p.look.codeFontSize}`;
  const headerTitle = !empty ? p.title : '';
  const pinLabel = t(pinned ? 'sideChat.unpin' : 'sideChat.pin');
  const windowAction = pageCaption
    ? 'h-hdr w-(--caption-w) rounded-none text-fg-1 hover:bg-fg-1/9 active:bg-fg-1/6'
    : 'size-send';

  return (
    <AppearanceContext.Provider value={p.appearance}>
    <DesktopContext.Provider value={true}>
    <SideQuoteContext.Provider value>
    <ShellLayerContext.Provider value={root}>
    <BlobUrlContext.Provider value={blobUrl}>
    <OpenBlobContext.Provider value={openBlob}>
    <OpenToolFileContext.Provider value={openToolFile}>
    <FileStagerContext.Provider value={fileStager}>
    <DiffSourceContext.Provider value={diffSource}>
    <CommandStopContext.Provider value={stopCommand}>
    <AsyncTaskStopContext.Provider value={stopTask}>
      <div
        ref={root}
        className="acp-shell acp-wide relative flex h-full min-h-0 w-full overflow-clip"
        data-theme={p.theme}
        data-surface-host="editor"
        data-agent={p.agent.id}
        data-desktop=""
        data-side-shell=""
        data-os={desktopOS}
        data-caption={pageCaption ? '' : undefined}
        {...appearanceDataAttrs(p.appearance)}
        {...lookAttrs(p.look)}
      >
        <div className="st-standalone" data-handoff={handoffPhase}>
          <header className="st-standalone-bar" data-title-row="" data-drag-region="">
            <div className="flex min-w-0 flex-1 items-center gap-2" data-drag-region="" data-handoff-title="">
              {empty
                ? <StartingTitle status={p.status} agent={p.agent} fallback={t('sideChat.newBranch')} />
                : headerTitle && <h2 className="m-0 truncate text-2 font-medium text-fg-strong">{headerTitle}</h2>}
            </div>
            <div className={cn('flex shrink-0 items-center', !pageCaption && 'gap-1')}>
              <IconButton size="sm" className={cn(windowAction, pinned && 'bg-active text-fg-strong')}
                data-action="pin" data-pinned={pinned || undefined} aria-pressed={pinned} aria-label={pinLabel} title={pinLabel}
                onClick={() => postWindowControl(pinned ? 'unpin' : 'pin')}>
                <Pin strokeWidth={1.5} fill={pinned ? 'currentColor' : 'none'}
                  className={cn('transition-transform duration-150', pinned ? 'rotate-0' : 'rotate-45')} />
              </IconButton>
              {id && parentId && (
                <IconButton size="sm" className={cn(windowAction, pageCaption && '[&_svg]:size-icon-ctl')}
                  data-action="dock" data-waiting={dockToken ? '' : undefined}
                  disabled={!!dockToken} aria-label={t('sideChat.dock')} title={t('sideChat.dock')}
                  onClick={() => {
                    const tok = crypto.randomUUID();
                    setDockToken(tok);
                    stashDraft(id, false);
                    postDockSideChat(id, parentId, tok);
                  }}>
                  <PopoutDockIcon mode="dock" />
                </IconButton>
              )}
            </div>
          </header>
          {pageCaption && <WindowCaption />}
          <div className="relative flex min-h-0 flex-1 flex-col [overflow-wrap:anywhere] [&_[data-thread]]:overscroll-x-contain">
            {p.session && !empty && (
              <TurnActionsContext.Provider value={actions}>
                <PromptMarksContext.Provider value={marks}>
                  <Thread session={id} fontSizes={fontSizes} turns={held.turns} running={held.running}
                    earlier={earlier} wide blobUrl={blobUrl} contentRef={contentRef}
                    commands={p.commands} summons={summons} subagents={p.subagents}
                    agents={p.agents} agentId={p.agent.id} onPermission={permission} />
                </PromptMarksContext.Provider>
              </TurnActionsContext.Provider>
            )}
            {!empty && p.status === 'starting' && (
              <div data-plan-dock className={cn('pointer-events-none absolute inset-x-0 bottom-0 z-10 flex flex-col', p.appearance.composer === 'island' && 'mx-auto w-full max-w-[calc(var(--chat-w)+2*var(--page))]')}>
                <ConnectingNotice status={p.status} agent={p.agent} />
              </div>
            )}
            <QuoteToolbar root={contentEl} session={id} floating extra={quoteExtra} />
          </div>
          <DockStack className={cn(p.appearance.composer === 'island' && 'mx-auto w-full max-w-[calc(var(--chat-w)+2*var(--page))]')} data-editor={id}>
            {(notice || p.error) && <div role="status" className="st-notice text-3">{notice || p.error}</div>}
            {p.session && !editable && (
              <Notice status={p.status} agent={p.agent} error={p.error} errorNote={p.errorNote}
                authMethods={p.authMethods} accounts={p.accounts?.filter(a => a.agent === p.agent.id)}
                accountId={p.accountId} accountAction={auth?.action} install={auth?.install}
                remoteAuth={!!auth} remoteHost={auth && p.cwd ? parseRemoteFolder(p.cwd)?.alias : undefined}
                onLogin={methodId => id && post({ type: 'login', sessionId: id, methodId })}
                onRetry={() => id && post({ type: 'retry', sessionId: id })}
                onSelectAccount={account => id && post({ type: 'selectAccount', sessionId: id, id: account })}
                onAddAccount={via => id && post({ type: 'addAccount', sessionId: id, agent: p.agent.id, via })}
                onAddAccountKey={auth ? undefined : key => post({ type: 'addAccountKey', agent: p.agent.id, key })}
                onUnlock={auth ? undefined : () => id && post({ type: 'unlockCredentials', sessionId: id, agent: p.agent.id })} />
            )}
            {question && id && (
              <Questions block={question} draftKey={id + ':' + question.id}
                onAnswer={(...args) => on.answer?.(id, ...args)} />
            )}
            {!!held.queued?.length && <Queue items={held.queued} composer={composer} blobUrl={blobUrl} on={queue} />}
            <Composer {...composer} main floating resetKey="standalone" draftKey={id} sessionId={id}
              placeholder={t(empty ? 'sideChat.ask' : 'sideChat.continue')} />
          </DockStack>
        </div>
      </div>
    </AsyncTaskStopContext.Provider>
    </CommandStopContext.Provider>
    </DiffSourceContext.Provider>
    </FileStagerContext.Provider>
    </OpenToolFileContext.Provider>
    </OpenBlobContext.Provider>
    </BlobUrlContext.Provider>
    </ShellLayerContext.Provider>
    </SideQuoteContext.Provider>
    </DesktopContext.Provider>
    </AppearanceContext.Provider>
  );
}
