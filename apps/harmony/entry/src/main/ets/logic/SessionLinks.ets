import { Attachment, Draft, SessionSummary, SessionView, Turn } from '../wire/Wire';

export const SESSION_LINK_EVENT: string = 'acpira.sessionLink';

export interface SessionLink {
  id: string;
  turn?: number;
  to?: number;
}

/** Accept canonical and IDE links. A range opens on its first round. */
export function parseSessionLink(value: string): SessionLink | undefined {
  const match = /^([a-z][a-z0-9+.\-]*:\/\/[^?#]*?)\/([a-z0-9_\-]+)\/?(?:\?([^#]*))?(?:#.*)?$/i.exec(value.trim());
  if (match === null) return undefined;
  const base = match[1].toLowerCase();
  if (base !== 'acpira://session' && !(base.endsWith('/session') && base.slice(0, -8).includes('acpira'))) return undefined;
  if (['index', 'prefs', 'categories', 'trash'].includes(match[2])) return undefined;
  const link: SessionLink = { id: match[2] };
  const part = (match[3] ?? '').split('&').find((p: string) => p.startsWith('turn='));
  const range = /^turn=(\d+)(?:-(\d+))?$/.exec(part ?? '');
  if (range !== null) {
    const a = Number(range[1]);
    const b = Number(range[2] ?? range[1]);
    if (Math.min(a, b) >= 1 && Math.max(a, b) <= 4294967295) {
      link.turn = Math.min(a, b);
      if (a !== b) link.to = Math.max(a, b);
    }
  }
  return link;
}

export function sessionLink(id: string, round?: number): string {
  return 'acpira://session/' + id + (round === undefined ? '' : '?turn=' + round);
}

/** Keep the complete query (including excerpt anchors) when changing an IDE link to the canonical scheme. */
export function pastedSessionFiles(value: string, title: (id: string) => string): Attachment[] | undefined {
  if (!value.includes('://')) return undefined;
  const files: Attachment[] = [];
  const seen = new Set<string>();
  for (const part of value.trim().split(/\s+/)) {
    const raw = ((part.startsWith('<') && part.endsWith('>')) || (part.startsWith('`') && part.endsWith('`'))) ? part.slice(1, -1) : part;
    const link = parseSessionLink(raw);
    if (link === undefined) return undefined;
    const beforeHash = raw.split('#')[0];
    const query = beforeHash.indexOf('?');
    const uri = sessionLink(link.id) + (query < 0 ? '' : beforeHash.slice(query));
    if (!seen.has(uri)) {
      seen.add(uri);
      files.push({ kind: 'file', uri: uri, name: title(link.id) });
    }
  }
  return files;
}

export function sessionChipLabel(name: string, uri: string): string {
  const link = parseSessionLink(uri);
  return link?.turn === undefined ? name : `${name} (#${link.turn}${link.to === undefined ? '' : '-' + link.to})`;
}

/** shared/sessionLinks.ts roundNumbers, resuming the window's counter. */
function rounds(view: SessionView): number[] {
  if ((view.earlier?.turns ?? 0) > 0 && view.earlier?.rounds === undefined) return [];
  let n = view.earlier?.rounds ?? 0;
  let afterUser = view.earlier?.afterUser === true;
  return view.turns.map((turn: Turn): number => {
    if (turn.role === 'user') {
      if (turn.auto !== true || n === 0) n++;
      afterUser = true;
    } else {
      if (!afterUser || n === 0) n++;
      afterUser = false;
    }
    return n;
  });
}

export function replyLink(view: SessionView, index: number): string {
  return sessionLink(view.id, rounds(view)[index - (view.earlier?.turns ?? 0)]);
}

/** -1 asks for another history chunk. An absent result means the round does not exist. */
export function linkedIndex(view: SessionView, round: number): number | undefined {
  const base = view.earlier?.turns ?? 0;
  const numbers = rounds(view);
  if (base > 0 && (view.earlier?.rounds === undefined || round <= view.earlier.rounds)) return -1;
  if ((view.earlier?.blocks ?? 0) > 0 && numbers[0] === round) return -1;
  const at = numbers.indexOf(round);
  return at < 0 ? undefined : at + base;
}

export function handoffParent(view: SessionView, index: number, summary: (id: string) => SessionSummary | undefined): string | undefined {
  const item = summary(view.id);
  const at = index - (view.earlier?.turns ?? 0);
  const reply = view.turns[at];
  if (reply?.role !== 'agent' || !reply.stop || reply.stop === 'error' || reply.stop === 'cancelled' ||
    (view.running && at === view.turns.length - 1) || index <= (view.forkedFrom?.turnIndex ?? -1)) return undefined;
  const direct = item?.sideChatOf ?? (item?.branchOf === undefined ? undefined : view.forkedFrom?.sessionId);
  if (direct !== undefined && direct !== view.id && summary(direct) !== undefined) return direct;
  const root = item?.branchOf;
  return root !== undefined && root !== view.id && summary(root) !== undefined ? root : undefined;
}

export function handoffDraft(view: SessionView, index: number, text: string, source: string): Draft {
  return { kind: 'text', name: view.title.trim() || source, text: text,
    context: { sourceId: 'acpira.sideChat', sourceName: source, uri: replyLink(view, index) } };
}
