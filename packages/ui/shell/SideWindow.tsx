import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { Check, Clock3, CornerUpLeft, X } from 'lucide-react';
import type { AgentTurn, QuestionBlock, SessionView } from '@acpira/shared/transcript';
import type { ShellProps } from './ShellProps';
import { t } from '../i18n';
import { IconButton } from '../ui/Button';
import { DockStack } from '../ui/DockStack';
import { imeKey } from '../ui/ime';
import { ShellLayerContext } from '../ui/Overlay';
import { Surface } from '../ui/Surface';
import { Composer } from '../chat/Composer';
import { Notice } from '../chat/Notice';
import { Questions } from '../chat/Questions';
import { SideQuoteContext } from '../chat/Quotes';
import { QuoteToolbar } from '../chat/QuoteToolbar';
import { AgentMessage, UserMessage } from '../chat/Turns';
import { TurnActions } from '../chat/TurnActions';
import { replyMarkdown } from '../chat/turnActionHelpers';
import type { SideChatClient, SideView } from '../chat/side/client';
import { ShareExcerpt } from '../chat/side/Selection';
import { FloatingTitle, paneStyle, type Place } from '../chat/side/windows';

type Props = {
  shell: ShellProps;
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

export function SideWindow({ shell, item, client, place, raise, stage, sent }: Props) {
  const { view } = item;
  const { post } = client;
  const layer = useRef<HTMLDivElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const nearEnd = useRef(true);
  const [notice, setNotice] = useState('');
  const id = view?.id;
  const base = view?.earlier?.turns ?? 0;
  const start = offsetOf(view);
  const turns = view?.turns.slice(start - base) ?? [];
  const empty = turns.length === 0;
  const last = turns.at(-1);
  const question = view?.running && last?.role === 'agent' && last.blocks.find((b): b is QuestionBlock => b.type === 'question' && !b.outcome);
  const agent = view && shell.agents.find(a => a.id === view.agent);
  const error = item.error || (!agent ? view?.error : undefined);
  useEffect(() => {
    if (!notice) return;
    const timeout = window.setTimeout(() => setNotice(''), 3800);
    return () => window.clearTimeout(timeout);
  }, [notice]);
  useLayoutEffect(() => {
    const frame = layer.current;
    const dock = frame?.querySelector<HTMLElement>('[data-editor]');
    if (!empty || !frame || !dock) return;
    const sync = () => frame.style.setProperty('--draft-h', dock.offsetHeight + 'px');
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(dock);
    return () => observer.disconnect();
  }, [empty, id]);
  useLayoutEffect(() => {
    const el = scroll.current;
    if (!el || !root.current) return;
    const observer = new ResizeObserver(() => {
      if (nearEnd.current) el.scrollTop = el.scrollHeight;
    });
    observer.observe(el);
    observer.observe(root.current);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    const el = scroll.current;
    if (!el || !id) return;
    if (item.jump !== undefined) {
      const target = el.querySelector<HTMLElement>('[data-message="' + item.jump + '"]');
      if (target) {
        nearEnd.current = false;
        target.scrollIntoView({ block: 'center' });
      }
    } else el.scrollTop = el.scrollHeight;
    layer.current?.querySelector('textarea')?.focus({ preventScroll: true });
  }, [id, item.focus, item.jump]);
  function delivery(index: number, turn: AgentTurn, text: string) {
    const key = 'side:' + id + ':' + index + ':' + (turn.startedAt ?? 0) + ':';
    const pending = shell.sideHandoffs?.find(i => i.startsWith(key));
    return { pending, done: !!sent.get(key)?.has(text) };
  }
  function reply(turn: AgentTurn, index: number) {
    const text = turn.stop && !['error', 'cancelled'].includes(turn.stop) ? replyMarkdown(turn) : '';
    const { pending, done } = delivery(index, turn, text);
    const Icon = pending ? Clock3 : done ? Check : CornerUpLeft;
    const label = t(pending ? 'sideChat.queued' : done ? 'sideChat.sent' : 'sideChat.send');
    const hint = pending ? label + ' · ' + t('sideChat.cancel') : label;
    return <div className="st-reply group/turn">
      <AgentMessage turn={turn} index={index} turnIndex={index} running={!!view?.running && turn === last}
        last={turn === last} actions={false} onPermission={(block, option) => shell.on.permission(id!, block, option)} />
      {text && <div className="st-actions">
        <span className="inline-flex" title={done && !pending ? label : undefined}>
          <IconButton size="sm" data-action="hand-off" data-delivery={pending ? 'queued' : done ? 'sent' : 'ready'}
            disabled={done && !pending} title={hint} aria-label={hint}
            onClick={() => pending ? post({ type: 'dequeue', sessionId: item.parent, id: pending }) : client.handoff(item, index, text)}>
            <Icon strokeWidth={1.5} />
          </IconButton>
          <span className="sr-only" role="status">{pending || done ? label : ''}</span>
        </span>
        <TurnActions turn={turn} turnIndex={index} />
      </div>}
    </div>;
  }
  const blobUrl = shell.blobBase && id ? (blob: string) => shell.blobBase + '/' + id + '/' + blob : undefined;
  const steer = !!(view?.running && view.canSteer && shell.steerQueued);
  return <SideQuoteContext.Provider value><ShellLayerContext.Provider value={layer}>
    <Surface ref={layer} data-sized={(place.point?.height ?? 0) >= 190 || undefined} className="st-pane" data-side-id={id} style={paneStyle(place)}
      data-empty={empty || undefined} data-slot={place.slot} data-placement="floating" data-thread-page="branch"
      role="dialog" aria-modal={false} aria-label={place.title || t('sideChat.title')}
      onPointerDownCapture={raise} onFocusCapture={raise} onKeyDown={e => {
        if (e.key !== 'Escape' || e.defaultPrevented || imeKey(e.nativeEvent) || !layer.current?.contains(e.target as Node)) return;
        e.stopPropagation();
        place.fold();
      }}>
      <header className="st-title"><FloatingTitle place={place} /></header>
      <div className="relative flex min-h-0 flex-1 flex-col">
        <div className="st-timeline scroll-stable" data-thread="" ref={scroll} onScroll={e => {
          const el = e.currentTarget;
          nearEnd.current = el.scrollHeight - el.clientHeight - el.scrollTop < 20;
        }}>
          <div className="st-column">
            <div className="st-messages" ref={root}>
              {turns.map((turn, i) => <section key={i + start} data-message={i + start} data-turn={i + start}>
                {turn.role === 'user'
                  ? <UserMessage commands={view?.commands} turn={turn} blobUrl={blobUrl} index={i + start} />
                  : reply(turn, i + start)}
              </section>)}
            </div>
          </div>
        </div>
        <QuoteToolbar root={root} session={id} floating extra={pick => {
          const index = pick.index;
          if (index === undefined) return;
          const turn = view?.turns[index - base];
          if (turn?.role !== 'agent' || !turn.stop || ['error', 'cancelled'].includes(turn.stop)) return;
          const state = delivery(index, turn, pick.text);
          if (!state.done && !state.pending) return <ShareExcerpt pick={pick} send={text => client.handoff(item, index, text)} />;
        }} />
      </div>
      <ShellLayerContext.Provider value={empty ? stage : layer}>
        <DockStack className="st-dock" data-editor={id ?? item.key}>
          {(notice || error || !view) && <div role="status" className="st-notice text-3">{notice || error || t('sideChat.loading')}
          </div>}
          {view && <>
            {agent && view.status !== 'ready' && view.status !== 'starting' && <Notice status={view.status}
              agent={agent} error={view.error} errorNote={view.errorNote} authMethods={view.authMethods}
              accounts={shell.accounts?.filter(a => a.agent === view.agent)} accountId={view.accountId}
              onLogin={methodId => post({ type: 'login', sessionId: view.id, methodId })}
              onRetry={() => post({ type: 'retry', sessionId: view.id })}
              onNewSession={() => { client.close(item); client.create(item.parent, view.agent); }}
              onSelectAccount={account => post({ type: 'selectAccount', sessionId: view.id, id: account })}
              onAddAccount={via => post({ type: 'addAccount', sessionId: view.id, agent: view.agent, via })}
              onAddAccountKey={key => post({ type: 'addAccountKey', agent: view.agent, key })}
              onUnlock={() => post({ type: 'unlockCredentials', sessionId: view.id, agent: view.agent })} />}
            {question && <Questions block={question} draftKey={id + ':' + question.id}
              onAnswer={(...args) => shell.on.answer?.(view.id, ...args)} />}
            {view.queued?.map(q => <div key={q.id} className="flex items-center gap-1 px-dock text-3">
              <span className="truncate">{q.text}</span>
              <IconButton size="sm" disabled={q.sending} aria-label={t('common.cancel')}
                onClick={() => post({ type: 'dequeue', sessionId: view.id, id: q.id })}><X /></IconButton>
            </div>)}
            <Composer main floating resetKey={id} draftKey={id} sessionId={id} agentId={view.agent} running={view.running}
              placeholder={t(empty ? 'sideChat.ask' : 'sideChat.continue')} disabled={view.status !== 'ready' && view.status !== 'starting'}
              controlsLocked={view.status !== 'ready'} controls={view.controls} commands={view.commands} theme={shell.theme} cwd={view.cwd}
              usage={view.usage} modelMemory={view.modelMemory} modelShapes={view.modelShapes} sidekickShapes={view.sidekickShapes}
              hidden={shell.hidden?.[view.agent]} turns={turns} steer={steer} onSearchFiles={shell.on.searchFiles} onNotice={setNotice}
              onSend={(text, attachments, invert) => post({ type: 'send', sessionId: view.id, text, attachments, steer: !!view.canSteer && (invert ? !steer : steer) })}
              onStop={() => post({ type: 'stop', sessionId: view.id })}
              onSetMode={mode => post({ type: 'setMode', sessionId: view.id, id: mode })}
              onSetConfig={(configId, value, also) => post({ type: 'setConfig', sessionId: view.id, configId, value, also })}
              onCompact={() => post({ type: 'compact', sessionId: view.id })} />
          </>}
        </DockStack>
      </ShellLayerContext.Provider>
    </Surface>
  </ShellLayerContext.Provider></SideQuoteContext.Provider>;
}
