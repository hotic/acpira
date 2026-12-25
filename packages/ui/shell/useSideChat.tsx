import { useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import type { AgentInfo, Turn } from '@acpira/shared/transcript';
import type { ShellProps } from './ShellProps';
import type { ShellHandlers } from '../chat/shellHandlers';
import type { QuoteAction } from '../chat/QuoteToolbar';
import { forkTargets } from '../chat/turnActionHelpers';
import { dropDraft } from '../chat/useComposerDraft';
import { ChatList } from '../chat/side/List';
import { AgentPicker } from '../chat/side/Selection';
import { unwrapResult } from '../chat/side/Receipt';
import { SideWindow, offsetOf } from './SideWindow';
import { useSideWindows } from '../chat/side/windows';
import type { SideChatClient } from '../chat/side/client';
import '../chat/side/side.css';

export function useSideChat(p: ShellProps, on: ShellHandlers, agents: AgentInfo[], enabled: boolean) {
  const parent = p.activeSessionId;
  const client = p.sideChats;
  const sessions = useMemo(() => {
    if (!client || !p.sessions.some(s => s.sideChatOf)) return p.sessions;
    const ids = new Set(p.sessions.map(s => s.id));
    return p.sessions.filter(s => !s.sideChatOf || !ids.has(s.sideChatOf) || s.id === parent);
  }, [p.sessions, client, parent]);
  const entries = useMemo(() => parent ? p.sessions.filter(s => s.sideChatOf === parent) : [], [p.sessions, parent]);
  const targets = useMemo(() => forkTargets(agents, p.agent.id), [agents, p.agent.id]);
  const sources = useMemo(() => new Map(entries.map(s => [s.id, (at: number) => client?.open(parent!, s.id, at)])), [entries, client, parent]);
  if (!client || !parent || !enabled) return { sessions };
  function remove(id: string) {
    for (const key of p.sideHandoffs ?? []) if (key.startsWith('side:' + id + ':')) on.dequeue?.(parent!, key);
    const item = client!.snapshot().find(i => i.id === id);
    if (item) client!.close(item);
    dropDraft(id);
    void on.deleteSession(id);
  }
  return { sessions, sources,
    entry: <ChatList entries={entries} agents={targets} show={id => client.open(parent, id)}
      rename={on.renameSession} suggest={on.suggestSessionTitle} remove={remove} create={agent => client.create(parent, agent)} />,
    extra: (pick: QuoteAction) => <AgentPicker pick={pick} agents={targets} onPick={agent => client.create(parent, agent, pick.text)} />,
    windows: <SideWindows key={parent} parent={parent} client={client} shell={p} />,
  };
}

function delivered(turns: Turn[]) {
  const sent = new Map<string, Set<string>>();
  function add(id: string | undefined, text: string) {
    if (!id?.startsWith('side:')) return;
    const key = id.slice(0, id.lastIndexOf(':') + 1);
    if (!sent.has(key)) sent.set(key, new Set());
    sent.get(key)!.add(unwrapResult(text));
  }
  for (const turn of turns) {
    if (turn.role === 'user') add(turn.id, turn.text);
    else for (const b of turn.blocks) if (b.type === 'steer') add(b.id, b.text);
  }
  return sent;
}

function SideWindows({ client, parent, shell }: { client: SideChatClient; parent: string; shell: ShellProps }) {
  const all = useSyncExternalStore(client.subscribe, client.snapshot);
  const items = useMemo(() => all.filter(i => i.parent === parent), [all, parent]);
  const sent = useMemo(() => items.length ? delivered(shell.turns) : new Map<string, Set<string>>(), [shell.turns, !!items.length]);
  const stage = useRef<HTMLDivElement>(null);
  const panes = useSideWindows();
  const layouts = useRef(new Map<string, string>());
  const active = useRef(new Map<string, number>());
  useLayoutEffect(() => () => {
    for (const item of client.snapshot()) if (item.parent === parent) client.close(item);
  }, [client, parent]);
  useLayoutEffect(() => {
    const next = new Map(items.map(i => {
      if (i.id && !layouts.current.has(i.id)) layouts.current.set(i.id, i.layout);
      return [(i.id && layouts.current.get(i.id)) || i.layout, i.focus];
    }));
    for (const key of active.current.keys()) if (!next.has(key)) panes.hide(key);
    for (const [key, focus] of next) if (active.current.get(key) !== focus) panes.open(key);
    active.current = next;
  }, [items]);
  if (!items.length) return null;
  return <div ref={stage} className="st-stage" data-side-stage="" data-theme={shell.theme}>
    {items.map(item => {
      const { view } = item;
      const key = (item.id && layouts.current.get(item.id)) || item.layout;
      const title = view && view.turns.length + (view.earlier?.turns ?? 0) > offsetOf(view) ? view.title : '';
      const place = panes.place(key, title, () => client.close(item));
      return <SideWindow key={key} client={client} shell={shell} place={place} item={item} sent={sent}
        raise={() => panes.raise(key)} stage={stage} />;
    })}
  </div>;
}
