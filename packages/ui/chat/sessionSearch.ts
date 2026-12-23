import type { SessionFindOptions, SessionMatch } from '@acpira/shared/protocol';
import type { SessionCategories, SessionSummary } from '@acpira/shared/transcript';
import { projectName } from './sessionTime';
import { isChatFolder, projectOf } from './sessionTree';

// The distinct lower-cased terms of a query; a session matches when it carries every one of them
export function searchTerms(query: string): string[] {
  return [...new Set(query.trim().toLowerCase().split(/\s+/).filter(Boolean))];
}

// The title / agent side of a search: every term must occur in one of the two
export function matchesTitle(title: string, agentName: string, terms: string[]): boolean {
  const hay = `${title.toLowerCase()}\n${agentName.toLowerCase()}`;
  return terms.every(term => hay.includes(term));
}

type FindRequest = { text: string; options: SessionFindOptions };

// Filter changes bypass the typing delay. A superseded or unmounted effect cannot publish its reply.
export function scheduleSessionFind<T>(previous: FindRequest, request: FindRequest, composing: boolean,
  search: (text: string, options: SessionFindOptions) => Promise<T>, receive: (value: T) => void) {
  if (composing) return;
  let live = true;
  const send = () => { void search(request.text, request.options).then(result => { if (live) receive(result); }); };
  const typing = previous.options === request.options && previous.text !== request.text;
  const timer = typing ? setTimeout(send, 60) : undefined;
  if (!typing) send();
  return () => { live = false; clearTimeout(timer); };
}

export type SessionResult = { session: SessionSummary; hit?: SessionMatch };
type Project = { cwd: string; name: string };
type FindInput = {
  sessions: SessionSummary[];
  hits?: SessionMatch[];
  names: Map<string, string>;
  options: SessionFindOptions;
  // Empty for recent sessions, absent when only the engine can decide a match.
  terms?: string[];
  limit: number;
  meta?: SessionCategories['projectMeta'];
  chats?: string;
  chatLabel: string;
};

// Keep the title/agent/project projection across keystrokes. Search-only SSH summaries can arrive after it is built.
export function sessionFindProjection({ sessions, names, meta, chats, chatLabel }: Pick<FindInput, 'sessions' | 'names' | 'meta' | 'chats' | 'chatLabel'>) {
  const folders = new Map<string, Project>();
  const rows = new WeakMap<SessionSummary, { project: Project; text: string }>();
  const projectSession = (s: SessionSummary) => {
    const prior = rows.get(s);
    if (prior) return prior;
    let project = folders.get(s.cwd);
    if (!project) {
      const cwd = isChatFolder(chats, s.cwd) ? '' : projectOf(meta, s.cwd);
      project = { cwd, name: cwd ? meta?.[cwd]?.name || projectName(cwd) : chatLabel };
      folders.set(s.cwd, project);
    }
    const row = { project, text: `${s.title}\n${names.get(s.agent) ?? s.agent}\n${project.name}`.toLowerCase() };
    rows.set(s, row);
    return row;
  };
  sessions.forEach(projectSession);
  return projectSession;
}

export function sessionFindGroups(input: FindInput, projectSession = sessionFindProjection(input)) {
  const { sessions, hits, options, terms, limit } = input;
  const byId = new Map(hits?.map(hit => [hit.id, hit]));
  const results: (SessionResult & { project: Project })[] = [];
  const add = (s: SessionSummary, hit?: SessionMatch) => {
    if (s.archived && options.session !== s.id) return;
    if (options.session && s.id !== options.session) return;
    if (options.folders && !options.folders.includes(s.cwd)) return;
    if (options.agent && s.agent !== options.agent) return;
    if (!hit && !terms) return;
    const { project, text } = projectSession(s);
    if (!hit && terms?.some(term => !text.includes(term))) return;
    results.push({ session: s, hit, project });
  };
  for (const s of sessions) {
    add(s, byId.get(s.id));
    byId.delete(s.id);
  }
  // Remote summaries outside the subscription exist only inside this result list.
  for (const hit of byId.values()) if (hit.summary) add(hit.summary, hit);

  // Cap globally before grouping. Insertion order puts the project with the newest match first.
  results.sort((a, b) => b.session.updatedAt.localeCompare(a.session.updatedAt));
  const groups = new Map<string, Project & { rows: SessionResult[] }>();
  for (const row of results.slice(0, limit)) {
    const group = groups.get(row.project.cwd);
    if (group) group.rows.push(row);
    else groups.set(row.project.cwd, { ...row.project, rows: [row] });
  }
  return [...groups.values()];
}

// Splits text around every occurrence of the terms (longest first, case-insensitive); matches sit at the odd indices
function markPattern(terms: string[], exact: boolean) {
  if (!terms.length) return undefined;
  const pattern = [...terms].sort((a, b) => b.length - a.length).map(term => term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|');
  return new RegExp(`(${pattern})`, exact ? 'gu' : 'giu');
}

export function sessionFindMarks(terms: string[], exact = false) {
  const ordinary = markPattern(terms, exact);
  const matches = new Map<string, RegExp>();
  return (matched?: string) => {
    if (!matched) return ordinary;
    const prior = matches.get(matched);
    if (prior) return prior;
    const pattern = markPattern([matched], exact)!;
    matches.set(matched, pattern);
    return pattern;
  };
}

export function markParts(text: string, terms: string[] | RegExp | undefined, exact = false): string[] {
  const pattern = Array.isArray(terms) ? markPattern(terms, exact) : terms;
  return pattern ? text.split(pattern) : [text];
}
