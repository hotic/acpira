import { asBlock } from '../wire/Blocks';
import { AgentBlock, AgentInfo, SessionFindOptions, SessionSection, SessionSummary, SessionView, SettingsView, Turn } from '../wire/Wire';
import { t } from './L10n';

// Pure pieces of the session list, its menus and exports: apps/ios Logic/SessionListRows.swift, SessionSearch.swift,
// SessionExport.swift (apps/android logic/ of the same names), and the list's dates and folder names.

const DAY_MS: number = 86400000;
const SSH: string = 'ssh://';

/** agentOrder.ts arrangeAgents: the saved order first, the rest in registry order; switched-off agents flagged. */
export function arrangeAgents(list: AgentInfo[], settings: SettingsView): AgentInfo[] {
  const rank = (id: string, i: number): number => {
    const at: number = settings.agentOrder.indexOf(id);
    return (at < 0 ? settings.agentOrder.length : at) * 10000 + i;
  };
  return list.map((a: AgentInfo, i: number): AgentInfo => {
    const x: AgentInfo = { id: a.id, name: a.name, available: a.available, disabled: settings.disabledAgents.includes(a.id) ? true : undefined };
    return x;
  }).map((a: AgentInfo, i: number): [number, AgentInfo] => [rank(a.id, i), a])
    .sort((x: [number, AgentInfo], y: [number, AgentInfo]): number => x[0] - y[0]).map((p: [number, AgentInfo]): AgentInfo => p[1]);
}

/** Whether the list shows the session's unread mark (a background session carries it beside its ring) */
export function isUnread(s: SessionSummary): boolean {
  return s.state === 'unread' || s.unread === true;
}

function needsAttention(s: SessionSummary): boolean {
  return isUnread(s) || s.state === 'waiting' || s.state === 'error';
}

/** Match LIVE_KEEP: many pure live sessions stay paged, but attention is never capped */
const LIVE_KEEP: number = 5;

/**
 * A project's rows in the by-project list (SessionList.tsx cutRows): the latest `cut`, `extra` more paged out, and past
 * them the sessions needing attention and the open chat, which never hide, plus a small live tail
 */
export class SessionListRows {
  rows: SessionSummary[] = [];
  /** The sessions still hidden behind "N more" */
  rest: SessionSummary[] = [];
  /** Anything pages at all: the "N more" row stands */
  canFold: boolean = false;

  static of(sessions: SessionSummary[], cut: number, extra: number, activeId: string | undefined): SessionListRows {
    const out = new SessionListRows();
    const beyond = sessions.slice(cut + extra);
    const live = beyond.filter((s: SessionSummary) => (s.state === 'working' || s.state === 'background') && !needsAttention(s));
    const kept = new Set<string>(beyond.filter((s: SessionSummary) => needsAttention(s)).map((s: SessionSummary) => s.id));
    if (live.length <= LIVE_KEEP) {
      live.forEach((s: SessionSummary) => kept.add(s.id));
    }
    if (activeId !== undefined && beyond.some((s: SessionSummary) => s.id === activeId)) {
      kept.add(activeId);
    }
    const pageable = sessions.slice(cut).filter((s: SessionSummary) => !kept.has(s.id));
    out.rows = sessions.slice(0, cut).concat(pageable.slice(0, extra)).concat(beyond.filter((s: SessionSummary) => kept.has(s.id)));
    out.rest = pageable.slice(extra);
    out.canFold = pageable.length > 0;
    return out;
  }
}

/** Position of a single-level fork branch row on its root's vertical trunk */
export class BranchLine {
  first: boolean = false;
  last: boolean = false;
  parentTall: boolean = false;

  constructor(first: boolean, last: boolean, parentTall: boolean = false) {
    this.first = first;
    this.last = last;
    this.parentTall = parentTall;
  }
}

/** One root session with its single-level sub-branches (`packages/ui/chat/forkBranches.ts`) */
export class ForkGroup {
  root: SessionSummary;
  branches: SessionSummary[];
  all: SessionSummary[];

  constructor(root: SessionSummary, branches: SessionSummary[]) {
    this.root = root;
    this.branches = branches;
    this.all = branches.length === 0 ? [root] : [root].concat(branches);
  }
}

const FORK_PREFIXES: string[] = [
  'Fork:', '分支：', '分支:', 'フォーク：', 'フォーク:', '포크：', '포크:',
  'Bifurcación:', 'Abzweigung:', 'Bifurcation :', 'Bifurcation:', 'Ответвление:'
];

/** Strip repeated leading fork prefixes ("Fork: ", "分支：", etc.) for sub-branch rows nested under their root */
export function stripForkPrefix(title: string, localizedPrefix: string = ''): string {
  const loc = localizedPrefix.trim();
  let out = title.trim();
  for (let pass = 0; pass < 4; pass++) {
    const before = out;
    if (loc.length > 0 && out.startsWith(loc)) {
      out = out.substring(loc.length).trimStart();
    }
    const lower = out.toLowerCase();
    for (let i = 0; i < FORK_PREFIXES.length; i++) {
      const p = FORK_PREFIXES[i];
      if (lower.startsWith(p.toLowerCase())) {
        out = out.substring(p.length).trimStart();
        break;
      }
    }
    if (out === before) {
      break;
    }
  }
  return out.length > 0 ? out : title;
}

class RankedForkGroup {
  group: ForkGroup;
  first: number;

  constructor(group: ForkGroup, first: number) {
    this.group = group;
    this.first = first;
  }
}

/** Metadata attached to a branch root row so the list can draw a fold toggle and folded rollup state */
export class BranchRootMeta {
  count: number;
  folded: boolean;
  mark: Pressing | undefined;

  constructor(count: number, folded: boolean, mark: Pressing | undefined) {
    this.count = count;
    this.folded = folded;
    this.mark = mark;
  }
}

function sameBranchScope(child: SessionSummary, parent: SessionSummary, projectOf?: (cwd: string) => string): boolean {
  if ((child.pinned === true) !== (parent.pinned === true)) return false;
  if ((child.archived === true) !== (parent.archived === true)) return false;
  if (projectOf !== undefined && projectOf(child.cwd) !== projectOf(parent.cwd)) return false;
  return true;
}

/** True when `session` still attaches to a live ancestor in `sessions` within the same scope boundary */
export function hasLiveBranchRoot(
  session: SessionSummary | undefined,
  sessions: SessionSummary[],
  projectOf?: (cwd: string) => string
): boolean {
  if (session === undefined || session.branchOf === undefined) return false;
  const byId = new Map<string, SessionSummary>();
  for (let i: number = 0; i < sessions.length; i++) {
    byId.set(sessions[i].id, sessions[i]);
  }
  const seen = new Set<string>([session.id]);
  let cur: string | undefined = session.branchOf;
  while (cur !== undefined) {
    if (seen.has(cur)) return false;
    seen.add(cur);
    const parent = byId.get(cur);
    if (parent === undefined || !sameBranchScope(session, parent, projectOf)) return false;
    if (parent.branchOf === undefined) return true;
    cur = parent.branchOf;
  }
  return false;
}

/** Group one bucket's ordered sessions into a single-level forest; orphans stay top-level rows */
export function groupForkBranches(sessions: SessionSummary[], projectOf?: (cwd: string) => string): ForkGroup[] {
  let hasBranch = false;
  for (let i = 0; i < sessions.length; i++) {
    if (sessions[i].branchOf !== undefined) {
      hasBranch = true;
      break;
    }
  }
  if (!hasBranch) {
    return sessions.map((s: SessionSummary) => new ForkGroup(s, []));
  }
  const byId = new Map<string, SessionSummary>();
  const rank = new Map<string, number>();
  for (let i = 0; i < sessions.length; i++) {
    byId.set(sessions[i].id, sessions[i]);
    rank.set(sessions[i].id, i);
  }
  const visibleRoot = (s: SessionSummary): string | undefined => {
    const seen = new Set<string>([s.id]);
    let cur = s.branchOf;
    let top: string | undefined = undefined;
    while (cur !== undefined) {
      const parent = byId.get(cur);
      if (parent === undefined || !sameBranchScope(s, parent, projectOf)) break;
      if (seen.has(cur)) return undefined;
      seen.add(cur);
      top = cur;
      cur = parent.branchOf;
    }
    return top;
  };
  const children = new Map<string, SessionSummary[]>();
  const roots: SessionSummary[] = [];
  for (let i = 0; i < sessions.length; i++) {
    const s = sessions[i];
    const rootId = visibleRoot(s);
    if (rootId !== undefined) {
      const list = children.get(rootId);
      if (list !== undefined) list.push(s);
      else children.set(rootId, [s]);
    } else {
      roots.push(s);
    }
  }
  const ranked: RankedForkGroup[] = [];
  for (let i = 0; i < roots.length; i++) {
    const g = new ForkGroup(roots[i], children.get(roots[i].id) ?? []);
    let best = Number.MAX_SAFE_INTEGER;
    for (let j = 0; j < g.all.length; j++) {
      const r = rank.get(g.all[j].id) ?? Number.MAX_SAFE_INTEGER;
      if (r < best) best = r;
    }
    ranked.push(new RankedForkGroup(g, best));
  }
  ranked.sort((a: RankedForkGroup, b: RankedForkGroup) => a.first - b.first);
  return ranked.map((x: RankedForkGroup) => x.group);
}

/** Flattened entry yielded directly into LazyForEach so nested branches stay flat and lazy */
export class ProjectBranchEntry {
  kind: string = 'session';
  session: SessionSummary | undefined = undefined;
  rootId: string = '';
  rest: SessionSummary[] = [];
  branch: BranchLine | undefined = undefined;
  branchRoot: BranchRootMeta | undefined = undefined;
}

class BranchCutResult {
  rows: SessionSummary[] = [];
  rest: SessionSummary[] = [];
  canFold: boolean = false;
}

/** Inner branch cut: strictly respects `BRANCH_CAP = 2`, exempting only active and attention rows */
function cutBranchTail(branches: SessionSummary[], extra: number, activeId: string | undefined): BranchCutResult {
  const out = new BranchCutResult();
  const cut = Math.min(SessionListGroupRows.BRANCH_CAP, branches.length);
  const beyond = branches.slice(cut + extra);
  const kept = new Set<string>(beyond.filter((s: SessionSummary) => needsAttention(s)).map((s: SessionSummary) => s.id));
  if (activeId !== undefined && beyond.some((s: SessionSummary) => s.id === activeId)) {
    kept.add(activeId);
  }
  const pageable = branches.slice(cut).filter((s: SessionSummary) => !kept.has(s.id));
  out.rows = branches.slice(0, cut).concat(pageable.slice(0, extra)).concat(beyond.filter((s: SessionSummary) => kept.has(s.id)));
  out.rest = pageable.slice(extra);
  out.canFold = pageable.length > 0;
  return out;
}

function flattenForkGroupEntries(
  groups: ForkGroup[],
  branchExtra: Map<string, number>,
  activeId: string | undefined,
  foldedBranches?: Set<string>,
  parentTall: boolean = false
): ProjectBranchEntry[] {
  const out: ProjectBranchEntry[] = [];
  for (let gi = 0; gi < groups.length; gi++) {
    const g = groups[gi];
    const rootEntry = new ProjectBranchEntry();
    rootEntry.kind = 'session';
    rootEntry.session = g.root;
    if (g.branches.length > 0) {
      const folded = foldedBranches !== undefined && foldedBranches.has(g.root.id);
      let rollup: Pressing | undefined = undefined;
      if (folded) {
        const builder = new PressingBuilder();
        for (let ai = 0; ai < g.all.length; ai++) {
          builder.add(g.all[ai]);
        }
        rollup = builder.build();
      }
      rootEntry.branchRoot = new BranchRootMeta(g.branches.length, folded, rollup);
      out.push(rootEntry);
      if (folded) {
        continue;
      }
    } else {
      out.push(rootEntry);
      continue;
    }
    const bKey = `branch:${g.root.id}`;
    const bPage = cutBranchTail(g.branches, branchExtra.get(bKey) ?? 0, activeId);
    const total = bPage.rows.length + (bPage.canFold ? 1 : 0);
    for (let bi = 0; bi < bPage.rows.length; bi++) {
      const be = new ProjectBranchEntry();
      be.kind = 'session';
      be.session = bPage.rows[bi];
      be.branch = new BranchLine(bi === 0, bi === total - 1, parentTall);
      out.push(be);
    }
    if (bPage.canFold) {
      const me = new ProjectBranchEntry();
      me.kind = 'branchMore';
      me.rootId = g.root.id;
      me.rest = bPage.rest;
      me.branch = new BranchLine(bPage.rows.length === 0, true, parentTall);
      out.push(me);
    }
  }
  return out;
}

/** Project one non-search bucket (by time, by agent, or ungrouped) into lazy branch entries without outer paging */
export function flatBranchEntries(
  sessions: SessionSummary[],
  branchExtra: Map<string, number>,
  activeId: string | undefined,
  projectOf: (cwd: string) => string,
  foldedBranches?: Set<string>
): ProjectBranchEntry[] {
  let hasBranch = false;
  for (let i = 0; i < sessions.length; i++) {
    if (sessions[i].branchOf !== undefined) {
      hasBranch = true;
      break;
    }
  }
  if (!hasBranch) {
    return sessions.map((s: SessionSummary) => {
      const e = new ProjectBranchEntry();
      e.kind = 'session';
      e.session = s;
      return e;
    });
  }
  return flattenForkGroupEntries(groupForkBranches(sessions, projectOf), branchExtra, activeId, foldedBranches, true);
}

/** Whole-tree outer cut + per-root branch cap (`BRANCH_CAP = 2`) mirroring `ForkBranchTree.tsx` */
export class SessionListGroupRows {
  static readonly BRANCH_CAP: number = 2;
  entries: ProjectBranchEntry[] = [];
  rest: SessionSummary[] = [];
  canFold: boolean = false;

  static of(
    sessions: SessionSummary[],
    perProject: number,
    extra: number,
    branchExtra: Map<string, number>,
    activeId: string | undefined,
    projectOf?: (cwd: string) => string,
    foldedBranches?: Set<string>
  ): SessionListGroupRows {
    const out = new SessionListGroupRows();
    const groups = groupForkBranches(sessions, projectOf);
    const cut = groups.length <= perProject + 1 ? groups.length : perProject;
    const beyond = groups.slice(cut + extra);
    const groupAttention = (g: ForkGroup): boolean => g.all.some((s: SessionSummary) => needsAttention(s));
    const groupLive = (g: ForkGroup): boolean =>
      g.all.some((s: SessionSummary) => s.state === 'working' || s.state === 'background') && !groupAttention(g);
    const live = beyond.filter(groupLive);
    const kept = new Set<string>(beyond.filter(groupAttention).map((g: ForkGroup) => g.root.id));
    if (live.length <= LIVE_KEEP) {
      live.forEach((g: ForkGroup) => kept.add(g.root.id));
    }
    if (activeId !== undefined) {
      const hit = beyond.find((g: ForkGroup) => g.all.some((s: SessionSummary) => s.id === activeId));
      if (hit !== undefined) kept.add(hit.root.id);
    }
    const pageable = groups.slice(cut).filter((g: ForkGroup) => !kept.has(g.root.id));
    const visibleGroups = groups.slice(0, cut).concat(pageable.slice(0, extra)).concat(beyond.filter((g: ForkGroup) => kept.has(g.root.id)));
    const hiddenGroups = pageable.slice(extra);
    hiddenGroups.forEach((g: ForkGroup) => {
      g.all.forEach((s: SessionSummary) => out.rest.push(s));
    });
    out.canFold = pageable.length > 0;
    out.entries = flattenForkGroupEntries(visibleGroups, branchExtra, activeId, foldedBranches);
    return out;
  }
}

/** Fast ISO-8601 descending comparator: avoids slow Intl collation in localeCompare */
export function compareUpdatedAtDesc(a: SessionSummary, b: SessionSummary): number {
  return b.updatedAt < a.updatedAt ? -1 : (b.updatedAt > a.updatedAt ? 1 : 0);
}

/** Keep the engine's order when it is already newest first; demo edits and restored records may be out of order. */
export function newestSummaries(sessions: SessionSummary[]): SessionSummary[] {
  for (let i: number = 1; i < sessions.length; i++) {
    if (sessions[i - 1].updatedAt < sessions[i].updatedAt) return sessions.slice().sort(compareUpdatedAtDesc);
  }
  return sessions;
}

/** The project's mark, ranked as the desktop's project rows rank it (SessionList.tsx STATE_RANK) */
export class Pressing {
  state: string = '';
  unread: boolean = false;
}

function stateRank(st: string | undefined): number {
  if (st === 'working') {
    return 0;
  }
  if (st === 'waiting') {
    return 1;
  }
  if (st === 'error') {
    return 2;
  }
  if (st === 'unread') {
    return 3;
  }
  if (st === 'background') {
    return 4;
  }
  return 99;
}

/** Single-pass accumulator for Pressing without scanning or holding per-project session arrays */
export class PressingBuilder {
  private bestRank: number = 99;
  private bestState: string = '';
  private bgUnread: boolean = false;

  add(s: SessionSummary): void {
    const r = stateRank(s.state);
    if (r === 99) {
      return;
    }
    if (r === 4 && s.unread === true) {
      this.bgUnread = true;
    }
    if (r < this.bestRank) {
      this.bestRank = r;
      this.bestState = s.state ?? '';
    }
  }

  build(): Pressing | undefined {
    if (this.bestState.length === 0) {
      return undefined;
    }
    const out = new Pressing();
    out.state = this.bestState;
    out.unread = this.bestState === 'background' && this.bgUnread;
    return out;
  }
}

export function pressing(sessions: SessionSummary[]): Pressing | undefined {
  const b = new PressingBuilder();
  for (const s of sessions) {
    b.add(s);
  }
  return b.build();
}

/** Lightweight summary of folded "N more" sessions so rows never carry huge arrays or join thousands of keys */
export class MoreSummary {
  count: number = 0;
  agents: string[] = [];
  mark: Pressing | undefined = undefined;
  sig: string = '0';

  static of(rest: SessionSummary[], maxMarks: number): MoreSummary {
    const out = new MoreSummary();
    out.count = rest.length;
    if (rest.length === 0) {
      return out;
    }
    const b = new PressingBuilder();
    for (const s of rest) {
      if (out.agents.length < maxMarks && !out.agents.includes(s.agent)) {
        out.agents.push(s.agent);
      }
      b.add(s);
    }
    out.mark = b.build();
    out.sig = `${out.count}:${out.agents.join(',')}:${out.mark?.state ?? ''}:${out.mark?.unread === true}`;
    return out;
  }
}

// The history search (packages/ui chat/sessionSearch.ts)

/** The distinct lower-cased terms of a query */
export function searchTerms(query: string): string[] {
  const out: string[] = [];
  for (const term of query.toLowerCase().split(/\s+/)) {
    if (term.length > 0 && !out.includes(term)) {
      out.push(term);
    }
  }
  return out;
}

/** Every term occurs in one of the row's own words: the title, the agent's name or the project's */
export function searchMatches(fields: string[], terms: string[]): boolean {
  const hay = fields.join('\n').toLowerCase();
  return terms.every((term: string) => hay.includes(term));
}

/** `text` split around every occurrence of the terms, longest first, case-insensitively; matches at the odd indices */
export function searchParts(text: string, terms: string[], exact: boolean = false): string[] {
  const sorted = terms.filter((x: string) => x.length > 0).sort((a: string, b: string) => b.length - a.length);
  if (sorted.length === 0) {
    return [text];
  }
  const lower = exact ? text : text.toLowerCase();
  const out: string[] = [];
  let plain = '';
  let i = 0;
  while (i < text.length) {
    const hit = sorted.find((term: string) => lower.startsWith(term, i));
    if (hit !== undefined) {
      out.push(plain);
      out.push(text.substring(i, i + hit.length));
      plain = '';
      i += hit.length;
    } else {
      plain += text.charAt(i);
      i++;
    }
  }
  out.push(plain);
  return out;
}

const EXCERPT_LEAD: number = 8;
const EXCERPT_LENGTH: number = 160;

/** The complete request identifies an answer, including a change of scope with the same query. */
export class SessionQuery {
  text: string;
  terms: string[];
  find: SessionFindOptions;
  filtered: boolean;
  needsSearch: boolean;
  results: boolean;
  exact: boolean;
  needsEngineMatch: boolean;
  key: string;

  constructor(query: string, filters: SessionFindOptions, advanced: boolean) {
    const f: SessionFindOptions = advanced ? filters : { folders: filters.folders, agent: filters.agent };
    this.find = f;
    this.exact = f.matchCase === true || f.regex === true;
    this.needsEngineMatch = this.exact || f.wholeWord === true || f.source !== undefined;
    const scoped = f.folders !== undefined || f.agent !== undefined;
    this.filtered = advanced && (scoped || this.needsEngineMatch);
    const trimmed = query.trim();
    const raw = trimmed.length > 200 ? Array.from(trimmed).slice(0, 200).join('') : trimmed;
    this.terms = f.regex ? [] : f.matchCase && raw.length > 0 ? raw.split(/\s+/) : searchTerms(raw);
    this.text = this.filtered ? raw : this.terms.join(' ');
    this.needsSearch = this.text.length > 0 || f.source !== undefined;
    this.results = this.needsSearch || scoped;
    this.key = JSON.stringify([this.text, JSON.stringify(f), String(advanced)]);
  }

  accepts(s: SessionSummary): boolean {
    return this.find.folders?.includes(s.cwd) !== false && (this.find.agent === undefined || s.agent === this.find.agent);
  }
}

/** Demo fixtures only. Regex mode is engine-only, and tool search never reads output. */
function messages(view: SessionView, source: string | undefined): string[] {
  const out: string[] = [];
  const user = source === undefined || source === 'user';
  for (const turn of view.turns) {
    if (turn.role === 'user') {
      if (user) out.push(turn.text ?? '');
    } else {
      for (const b of turn.blocks ?? []) {
        if (b.type === 'text' && (source === undefined || source === 'reply')) {
          out.push(b.markdown ?? '');
        } else if (b.type === 'steer' && user) {
          out.push(b.text ?? '');
        } else if (b.type === 'tool_call' && source === 'tool') {
          const tool = asBlock(b);
          const labels: string[] = [(tool.target ?? '').split(/[\r\n]/)[0], tool.mcpServer ?? ''];
          for (const loc of tool.locations ?? []) labels.push(loc.path);
          const label = labels.join(' ').trim();
          if (label.length > 0) out.push(label);
        }
      }
    }
  }
  return out;
}

/** Word boundaries around a literal, including non-Latin letters. */
function literalIndex(text: string, term: string, whole: boolean): number {
  let pos = text.indexOf(term);
  if (!whole) return pos;
  const word = /[\p{L}\p{N}_]/u;
  while (pos >= 0) {
    if (!word.test(text.charAt(pos - 1)) && !word.test(text.charAt(pos + term.length))) return pos;
    pos = text.indexOf(term, pos + 1);
  }
  return -1;
}

export function searchSnippet(view: SessionView, request: SessionQuery, agent: string): string | undefined {
  const said = messages(view, request.find.source);
  if (request.text.length === 0) return said.length > 0 ? '' : undefined;
  const normalize = (text: string): string => request.exact ? text : text.toLowerCase();
  const whole = request.find.wholeWord === true;
  const title = normalize(view.title + '\n' + agent);
  if (request.find.source === undefined && request.terms.every((term: string) => literalIndex(title, term, whole) >= 0)) return '';
  const all = normalize(said.join('\n'));
  if (!request.terms.every((term: string) => literalIndex(all, term, whole) >= 0)) return undefined;
  for (const message of said) {
    const flat = message.split(/[\n\r]+/).filter((l: string) => l.length > 0).join(' ');
    const lower = normalize(flat);
    let from = -1;
    let length = 0;
    for (const term of request.terms) {
      const at = literalIndex(lower, term, whole);
      if (at >= 0 && (from < 0 || at < from)) {
        from = at;
        length = term.length;
      }
    }
    if (from < 0) {
      continue;
    }
    const start = Math.max(0, from - EXCERPT_LEAD);
    const end = Math.min(flat.length, start + EXCERPT_LENGTH);
    return (start > 0 ? '…' : '') + flat.substring(start, Math.max(end, from + length)) + (end < flat.length ? '…' : '');
  }
  return undefined;
}

// Dates

function startOfDay(ms: number): number {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

// A list patch keeps the unchanged summary objects. Re-evaluate their buckets as time moves without parsing ISO again.
const summaryDates: WeakMap<SessionSummary, number> = new WeakMap<SessionSummary, number>();

/** Precomputed day boundaries and per-pass formatted timestamp cache for list builds */
export class TimeContext {
  private now: number;
  private today: number;
  private yesterday: number;
  private locale: string;
  private formatted: Map<string, string> = new Map<string, string>();

  constructor(now: number, locale: string) {
    this.now = now;
    this.today = startOfDay(now);
    this.yesterday = this.today - DAY_MS;
    this.locale = locale;
  }

  /** Index into the chronological headings, newest first. */
  bucket(summary: SessionSummary): number {
    let at: number | undefined = summaryDates.get(summary);
    if (at === undefined) {
      at = Date.parse(summary.updatedAt);
      summaryDates.set(summary, at);
    }
    if (at >= this.today) return 0;
    if (at >= this.yesterday) return 1;
    const days: number = (this.now - at) / DAY_MS;
    return days < 7 ? 2 : days < 30 ? 3 : 4;
  }

  sessionTime(iso: string): string {
    const hit = this.formatted.get(iso);
    if (hit !== undefined) {
      return hit;
    }
    const at = Date.parse(iso);
    if (isNaN(at)) {
      this.formatted.set(iso, '');
      return '';
    }
    const d = new Date(at);
    let label: string;
    if (at >= this.today) {
      const h = d.getHours();
      const m = `${d.getMinutes()}`.padStart(2, '0');
      if (this.locale.startsWith('zh') || this.locale.startsWith('ja') || this.locale.startsWith('ko')) {
        label = `${h}:${m}`;
      } else if (this.locale.startsWith('en')) {
        label = `${h % 12 === 0 ? 12 : h % 12}:${m} ${h < 12 ? 'AM' : 'PM'}`;
      } else {
        label = `${`${h}`.padStart(2, '0')}:${m}`;
      }
    } else {
      label = `${d.getMonth() + 1}/${d.getDate()}`;
    }
    this.formatted.set(iso, label);
    return label;
  }
}

/** The day caption a session falls under: today, yesterday, week, month or older */
export function recency(iso: string, now: number): string {
  const at = Date.parse(iso);
  if (isNaN(at)) {
    return 'older';
  }
  const today = startOfDay(now);
  if (at >= today) {
    return 'today';
  }
  if (at >= today - DAY_MS) {
    return 'yesterday';
  }
  const days = (now - at) / DAY_MS;
  return days < 7 ? 'week' : days < 30 ? 'month' : 'older';
}

/** Today: the time of day; earlier: month/day, as the UI locale writes them */
export function sessionTime(iso: string, now: number, locale: string): string {
  const at = Date.parse(iso);
  if (isNaN(at)) {
    return '';
  }
  const d = new Date(at);
  if (at >= startOfDay(now)) {
    const h = d.getHours();
    const m = `${d.getMinutes()}`.padStart(2, '0');
    // Chinese and Japanese read the 24-hour clock; English the 12-hour one with its marker
    if (locale.startsWith('zh') || locale.startsWith('ja') || locale.startsWith('ko')) {
      return `${h}:${m}`;
    }
    if (locale.startsWith('en')) {
      return `${h % 12 === 0 ? 12 : h % 12}:${m} ${h < 12 ? 'AM' : 'PM'}`;
    }
    return `${`${h}`.padStart(2, '0')}:${m}`;
  }
  return `${d.getMonth() + 1}/${d.getDate()}`;
}

/** Widest locale-formatted short time ("23:59" / "11:59 PM") or month/day ("12/28") for a uniform trailing time column */
export function sessionTimeSample(locale: string, clock: boolean): string {
  if (!clock) {
    return '12/28';
  }
  return locale.startsWith('en') ? '11:59 PM' : '23:59';
}

// Folders

/** A folder's last path part, the name the list shows for its project */
export function projectName(cwd: string): string {
  let end = cwd.length;
  while (end > 0 && (cwd.charAt(end - 1) === '/' || cwd.charAt(end - 1) === '\\')) {
    end--;
  }
  if (end === 0) {
    return cwd;
  }
  let start = end - 1;
  while (start >= 0 && cwd.charAt(start) !== '/' && cwd.charAt(start) !== '\\') {
    start--;
  }
  return cwd.substring(start + 1, end);
}

/** `ssh://<alias>/<path>`'s alias (apps/ios RemoteFolder.parse); undefined for a local folder */
export function remoteAlias(folder: string): string | undefined {
  if (!folder.startsWith(SSH)) {
    return undefined;
  }
  const rest = folder.substring(SSH.length);
  const slash = rest.indexOf('/');
  return slash > 0 ? rest.substring(0, slash) : undefined;
}

export function hostPath(folder: string): string {
  const alias = remoteAlias(folder);
  return alias === undefined ? folder : folder.substring(SSH.length + alias.length);
}

/** A folder's own name, on a host its path's */
export function folderLabel(folder: string): string {
  return projectName(hostPath(folder));
}

/** The folder's parent as a short subtitle (NativeProjectMenu.subtitle): its last two parts, `…/` before more */
export function folderSubtitle(folder: string): string {
  const path = hostPath(folder);
  const parts = path.split(/[\/\\]/).filter((p: string) => p.length > 0);
  parts.pop();
  if (parts.length === 0) {
    return path.startsWith('/') ? '/' : '.';
  }
  const tail = parts.slice(-2).join('/');
  return parts.length > 2 ? `…/${tail}` : (path.startsWith('/') ? '/' : '') + tail;
}

/** A folder's subtitle naming its SSH host when inside a custom section */
export function folderSubtitleWithHost(folder: string): string {
  const alias = remoteAlias(folder);
  const sub = folderSubtitle(folder);
  return alias === undefined ? sub : `${alias} · ${sub}`;
}

export class SectionPlaces {
  id: string = '';
  name: string = '';
  projects: string[] = [];
}

/** Folders split by custom section first, then remaining folders on this computer and each SSH host by alias */
export class Places {
  sections: SectionPlaces[] = [];
  filed: Set<string> = new Set<string>();
  local: string[] = [];
  hosts: string[] = [];
  byHost: Map<string, string[]> = new Map<string, string[]>();

  static of(folders: string[], sections: SessionSection[] = []): Places {
    const out = new Places();
    const unique: string[] = [];
    for (const f of folders) {
      if (f.length > 0 && !unique.includes(f)) {
        unique.push(f);
      }
    }
    for (const sec of sections) {
      const items = sec.projects.filter((p: string) => unique.includes(p) && !out.filed.has(p));
      if (items.length === 0) {
        continue;
      }
      items.forEach((p: string) => out.filed.add(p));
      const sp = new SectionPlaces();
      sp.id = sec.id;
      sp.name = sec.name;
      sp.projects = items;
      out.sections.push(sp);
    }
    for (const f of unique) {
      if (out.filed.has(f)) {
        continue;
      }
      const alias = remoteAlias(f);
      if (alias === undefined) {
        out.local.push(f);
        continue;
      }
      const list = out.byHost.get(alias) ?? [];
      list.push(f);
      out.byHost.set(alias, list);
      if (!out.hosts.includes(alias)) {
        out.hosts.push(alias);
      }
    }
    return out;
  }
}

// Exports (apps/ios Logic/SessionExport.swift): Markdown for reading, plain text, the view as JSON

function exportBlock(b: AgentBlock): string | undefined {
  switch (b.type) {
    case 'thought':
      return `<details><summary>${t('export.label.thinking')}</summary>\n\n${b.text ?? ''}\n\n</details>`;
    case 'text':
      return b.markdown ?? '';
    case 'tool_call':
      return `- **${b.verb ?? ''}**` + (b.target !== undefined ? ` \`${b.target}\`` : '');
    case 'compaction':
      return `_${t('export.label.compacted')}_`;
    default:
      return undefined;
  }
}

export function exportMarkdown(view: SessionView, agentName: string, exportedAt: number): string {
  const parts: string[] = [
    `# ${view.title}`,
    `- **${t('export.label.agent')}**: ${agentName}\n- **${t('export.label.project')}**: ${view.cwd}\n- **${t('export.label.exported')}**: ${new Date(exportedAt).toISOString()}`,
    '---'
  ];
  for (const turn of view.turns) {
    if (turn.role === 'user') {
      parts.push(`### ${t('export.label.user')}\n\n${turn.text ?? ''}`);
      continue;
    }
    const out: string[] = [`### ${agentName}`];
    for (const b of turn.blocks ?? []) {
      const text = exportBlock(b);
      if (text !== undefined) {
        out.push('');
        out.push(text);
      }
    }
    if (turn.stop !== undefined && turn.stop !== 'end_turn') {
      out.push('');
      out.push(`> ${turn.stop}`);
    }
    parts.push(out.join('\n'));
  }
  return parts.join('\n\n') + '\n';
}

class Said {
  user: boolean = false;
  body: string = '';
}

/** The engine's plain-text export for the demo: the title, then each run of one speaker under its label */
export function exportText(view: SessionView, agentName: string): string {
  const said: Said[] = [];
  const say = (user: boolean, raw: string): void => {
    const body = raw.trim();
    if (body.length === 0) {
      return;
    }
    const last = said.length > 0 ? said[said.length - 1] : undefined;
    if (last !== undefined && last.user === user) {
      last.body = last.body + '\n\n' + body;
    } else {
      const s = new Said();
      s.user = user;
      s.body = body;
      said.push(s);
    }
  };
  view.turns.forEach((turn: Turn) => {
    if (turn.role === 'user') {
      say(true, turn.text ?? '');
    } else {
      (turn.blocks ?? []).filter((b: AgentBlock) => b.type === 'text').forEach((b: AgentBlock) => say(false, b.markdown ?? ''));
    }
  });
  const label = t('export.label.user');
  const parts: string[] = [view.title].concat(said.map((s: Said) => `[${s.user ? label : agentName}]\n${s.body}`));
  return parts.join('\n\n') + '\n';
}

export function exportJson(view: SessionView): string {
  return JSON.stringify(view, null, 2);
}

const FILE_NAME_MAX: number = 60;

/** The title as a file name: path separators and control characters out, at most 60 characters */
export function exportFileName(title: string): string {
  const cleaned = title.replace(/[\/\\:*?"<>|\u0000-\u001f]/g, '-').trim();
  return cleaned.length === 0 ? 'session' : cleaned.substring(0, FILE_NAME_MAX);
}
