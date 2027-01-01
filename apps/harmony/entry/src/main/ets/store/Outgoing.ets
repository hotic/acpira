import { Attachment, earlierTurns, QueuedPrompt, SessionView, Turn, turnWithBlocks, viewWithTurns } from '../wire/Wire';
import { Block } from '../wire/Blocks';
import { WebviewMsg } from '../wire/EngineClient';
import { draftsOf, liveTail } from '../logic/Composing';
import { needsTakeOver } from '../logic/RunLocation';
import { t } from './L10n';

// apps/ios Logic/Outgoing.swift and HeldPrompt.swift. Only the thread sees these copies: the engine's view stays the
// patch base and the authority for queue actions, edits and steering. A queue id follows its prompt into a turn or steer.
function turnCount(view: SessionView): number {
  return earlierTurns(view) + view.turns.length;
}

function steerIds(turn: Turn | undefined): string[] {
  const ids: string[] = [];
  for (const b of turn?.blocks ?? []) {
    if (b.type === 'steer' && b.id !== undefined) ids.push(b.id);
  }
  return ids;
}

// View keys only. EngineClient stamps the wire action separately (UUIDs can be empty in the Previewer).
let lastLocalId: number = 0;

class Pending {
  readonly count: number;
  readonly known: Set<string>;
  readonly user: Turn;
  readonly row: QueuedPrompt;
  readonly steer: Block | undefined;
  /** The engine queued this steer and is still injecting it. Its card stands for that row until the block lands. */
  steeringId: string | undefined = undefined;

  constructor(view: SessionView, text: string, attachments: Attachment[], steer: boolean) {
    this.count = turnCount(view);
    this.known = new Set<string>((view.queued ?? []).map((q: QueuedPrompt) => q.id));
    const id = `outgoing:${++lastLocalId}`;
    const files = attachments.length > 0 ? attachments : undefined;
    this.row = { id: id, text: text, attachments: files, sending: true };
    this.user = { role: 'user', text: text, attachments: files };
    if (steer) {
      for (const key of steerIds(view.turns[view.turns.length - 1])) this.known.add(key);
      this.steer = { type: 'steer', id: id, text: text, attachments: files };
    }
  }

  /** Match in send order, never by text: the engine may rewrite a prompt and consecutive sends may be identical. */
  copy(view: SessionView, claimed: Set<string>): string | undefined {
    const base = earlierTurns(view);
    const since = this.count - base;
    const free = (id: string): boolean => !this.known.has(id) && !claimed.has(id);
    for (let i = Math.max(0, since); i < view.turns.length; i++) {
      const turn = view.turns[i];
      const id = turn.id ?? `#${base + i}`;
      if (turn.role === 'user' && turn.auto !== true && free(id)) return id;
    }
    if (this.steer !== undefined) {
      for (let i = Math.max(0, since - 1); i < view.turns.length; i++) {
        for (const id of steerIds(view.turns[i])) {
          if (free(id)) return id;
        }
      }
    }
    return view.queued?.find((q: QueuedPrompt) => free(q.id))?.id;
  }
}

/** A held queue head or a local send keeps the same turn objects across metadata pushes (LazyForEach keys). */
const heldUsers: WeakMap<QueuedPrompt, Turn> = new WeakMap<QueuedPrompt, Turn>();
const emptyReply: Turn = { role: 'agent', blocks: [] };

function heldHead(view: SessionView): QueuedPrompt | undefined {
  const head = view.queued?.[0];
  // A saved queue is not a prompt starting on this computer.
  if (head === undefined || needsTakeOver(view)) return undefined;
  return !view.running && head.sending !== true && (view.status === 'starting' || view.status === 'ready') ? head : undefined;
}

// The engine echoes the prompt while attachments and hooks run. A prompt behind /compact already has settings.
function stagedPrompt(view: SessionView): boolean {
  const last = view.turns[view.turns.length - 1];
  return view.running && last?.role === 'user' && (last.id ?? '') !== '' && last.settings === undefined &&
    last.auto !== true && last.planId === undefined;
}

/** The single working row under a staged prompt, from the tap until the actual reply takes its place. */
export function heldStage(view: SessionView, agent: string): string {
  if (stagedPrompt(view)) return t('host.working');
  if (heldHead(view) === undefined) return t('mobile.sending');
  return view.status === 'starting' ? t('mobile.starting', new Map<string, string>([['agent', agent]])) : t('host.working');
}

function heldUser(head: QueuedPrompt): Turn {
  const kept = heldUsers.get(head);
  if (kept !== undefined) return kept;
  const user: Turn = { role: 'user', id: head.id, text: head.text, attachments: head.attachments };
  heldUsers.set(head, user);
  return user;
}

@ObservedV2
export class Outgoing {
  /** ChatPage's computed thread reads this map so a tap shows up before the engine pushes another view. */
  @Trace private sent: Map<string, Pending[]> = new Map<string, Pending[]>();

  clear(id?: string): void {
    if (id === undefined) this.sent.clear();
    else this.sent.delete(id);
  }

  send(view: SessionView, text: string, attachments: Attachment[], steer: boolean): WebviewMsg {
    const drafts = draftsOf(attachments);
    if (view.status === 'starting' || view.status === 'ready') {
      const next = new Pending(view, text, attachments, steer);
      this.sent.set(view.id, (this.sent.get(view.id) ?? []).concat([next]));
    }
    return {
      type: 'send', sessionId: view.id, text: text,
      attachments: drafts.length > 0 ? drafts : undefined, steer: steer ? true : undefined
    };
  }

  /** Called only with real views, including an offscreen reply. Keep a claimed copy taken for later sends. */
  accept(view: SessionView): void {
    const sent = this.sent.get(view.id);
    if (sent === undefined) return;
    if (view.status !== 'starting' && view.status !== 'ready') {
      this.sent.delete(view.id);
      return;
    }
    const claimed = new Set<string>();
    const left: Pending[] = [];
    for (const p of sent) {
      const id = p.copy(view, claimed);
      p.steeringId = undefined;
      if (id !== undefined) {
        claimed.add(id);
        if (p.steer === undefined || !view.queued?.some((q: QueuedPrompt) => q.id === id && q.sending === true)) continue;
        p.steeringId = id;
      }
      left.push(p);
    }
    for (const p of left) {
      for (const id of claimed) {
        if (id !== p.steeringId) p.known.add(id);
      }
    }
    if (left.length > 0) this.sent.set(view.id, left);
    else this.sent.delete(view.id);
  }

  thread(view: SessionView): SessionView {
    const pending = this.sent.get(view.id) ?? [];
    const head = heldHead(view);
    const echoed = stagedPrompt(view);
    if (!echoed && head === undefined && pending.length === 0) return view;
    const turns = view.turns;
    const last = turns[turns.length - 1];
    const live = liveTail(turns, view.running);
    const first = pending[0];
    // The engine sets running before appending the new turns. A staged send stays in the thread, not in the queue.
    const staged = first !== undefined && first.steer === undefined && first.count === turnCount(view) &&
      first.known.size === 0 && (last === undefined || (last.role === 'agent' && !live));
    const user = head !== undefined ? heldUser(head) : first !== undefined && (!view.running || staged) ? first.user : undefined;
    const queued = (view.queued ?? []).slice(head !== undefined ? 1 : 0).filter((q: QueuedPrompt) =>
      !pending.some((p: Pending) => p.steeringId === q.id));
    const steers: Block[] = [];
    for (const p of pending) {
      if (p.user === user) continue;
      if (live && p.steer !== undefined) steers.push(p.steer);
      else queued.push(p.row);
    }
    let shown = turns;
    if (user !== undefined) shown = turns.concat([user, emptyReply]);
    else if (echoed) shown = turns.concat([emptyReply]);
    else if (steers.length > 0) {
      const reply = turnWithBlocks(last, (last.blocks ?? []).concat(steers));
      shown = turns.slice(0, -1).concat([reply]);
    }
    const out = viewWithTurns(view, shown);
    out.running = view.running || user !== undefined;
    out.queued = queued.length > 0 ? queued : undefined;
    return out;
  }
}
