import type { GitMark, HostMsg, ProjectBase, ProjectChange, ProjectEdit, ProjectEntry, ProjectHunk, ScmAsk, ScmMediaKind, ScmReply, WebviewMsg } from '@acpira/shared/protocol';
import { vscodeApi } from '../vscodeApi';
import { requestTable } from '../requestTable';
import { RecentReplies } from '../context/api';

// The desktop tool panel's reads of a session's project, answered by the engine (rust/.../project_files.rs) with the
// request's seq. A read nobody answers (an engine from before these messages) settles empty after the timeout, with
// `timeout` as its error

type ProjectReply = Extract<HostMsg, { type: 'projectDir' | 'projectStatus' | 'projectFile' | 'projectEdit' | 'sessionChanges' | 'stagedFile' }>;
type ProjectAsk = Extract<WebviewMsg, { type: ProjectReply['type'] }>;

// A git status of a large tree or a file near the size cap can take a while; nothing waits on it but the panel
const requests = requestTable<ProjectReply | undefined>(20000, undefined);
// Staging large remote media (up to MAX_STAGED_FILE_BYTES) over SSH can take longer than an ordinary metadata read
const stageRequests = requestTable<Extract<ProjectReply, { type: 'stagedFile' }> | undefined>(60000, undefined);

// App's message switch hands every reply here
export const settleProject = (m: ProjectReply) => (m.type === 'stagedFile' ? stageRequests.settle(m.seq, m) : requests.settle(m.seq, m));

// Source control asks wait as long as the engine lets a commit's hooks or a push run (scm.rs WRITE_WAIT / NET_WAIT)
type ScmAnswer = Extract<HostMsg, { type: 'scm' }>;
const scmRequests = requestTable<ScmAnswer | undefined>(320000, undefined);
export const settleScm = (m: ScmAnswer) => scmRequests.settle(m.seq, m);

function ask<T extends ProjectReply['type']>(type: T, rest: Omit<Extract<ProjectAsk, { type: T }>, 'seq' | 'type'>): Promise<Extract<ProjectReply, { type: T }> | undefined> {
  return requests.ask(seq => vscodeApi().postMessage({ type, ...rest, seq })) as Promise<Extract<ProjectReply, { type: T }> | undefined>;
}

export interface DirListing { entries: ProjectEntry[]; error?: string }
export interface GitStatus { root?: string; marks: Record<string, GitMark> }
export interface FileRead { text?: string; image?: string; mime?: string; media?: { kind: ScmMediaKind; path: string }; hunks: ProjectHunk[]; error?: string }

// The last answers, per project root (folder listings, git status) and per session (its changes): a Files view mounted
// again (a session switch remounts the tool panel) paints them at once and refreshes behind them, instead of flashing an
// empty tree and then unmarked rows. Keep the project root listing and the folders most recently refreshed.
class RecentDirectories extends RecentReplies<Record<string, DirListing>> {
  // Separate ordering also handles numeric directory names, which object enumeration sorts by number.
  private order = new WeakMap<Record<string, DirListing>, string[]>();
  override set(root: string, dirs: Record<string, DirListing>): this {
    const previous = this.get(root);
    // FileTree replaces the refreshed listing by reference, including for an already cached folder.
    const order = previous ? this.order.get(previous)!.filter(path => Object.hasOwn(dirs, path) && dirs[path] === previous[path]) : [];
    for (const path of Object.keys(dirs)) if (path && (!previous || dirs[path] !== previous[path])) order.push(path);
    if (order.length > 127) {
      const dropped = order.splice(0, order.length - 127);
      dirs = { ...dirs };
      for (const path of dropped) delete dirs[path];
    }
    this.order.set(dirs, order);
    return super.set(root, dirs);
  }
}
export const lastRead = {
  dirs: new RecentDirectories(8),
  status: new RecentReplies<GitStatus>(16),
  changes: new RecentReplies<ProjectChange[]>(24),
};

const RESIZE_IDLE_MS = 120;
let lastShellResizeAt = -RESIZE_IDLE_MS;
export function markShellResize() { lastShellResizeAt = performance.now(); }
export function shellResizeIdleIn(): number {
  const elapsed = performance.now() - lastShellResizeAt;
  return elapsed >= RESIZE_IDLE_MS ? 0 : RESIZE_IDLE_MS - elapsed + 16;
}
// A fresh answer equal to the one shown keeps the shown object, so nothing re-renders for it
export function sameRead(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!sameRead(a[i], b[i])) return false;
    return true;
  }
  if (Array.isArray(b)) return false;
  const left = a as Record<string, unknown>, right = b as Record<string, unknown>;
  for (const key in left) if (Object.hasOwn(left, key) && (!Object.hasOwn(right, key) || !sameRead(left[key], right[key]))) return false;
  for (const key in right) if (Object.hasOwn(right, key) && !Object.hasOwn(left, key)) return false;
  return true;
}

export const project = {
  async stageFile(sessionId: string, path: string) {
    return stageRequests.ask(seq => vscodeApi().postMessage({ type: 'stageFile', sessionId, path, seq }));
  },
  async dir(sessionId: string, dir: string): Promise<DirListing> {
    const m = await ask('projectDir', { sessionId, dir });
    return m ? { entries: m.entries, ...(m.error ? { error: m.error } : {}) } : { entries: [], error: 'timeout' };
  },
  async status(sessionId: string): Promise<GitStatus> {
    const m = await ask('projectStatus', { sessionId });
    return { ...(m?.root ? { root: m.root } : {}), marks: m?.marks ?? {} };
  },
  async file(sessionId: string, path: string, base?: ProjectBase): Promise<FileRead> {
    const m = await ask('projectFile', { sessionId, path, ...(base ? { base } : {}) });
    if (!m) return { hunks: [], error: 'timeout' };
    return { ...(m.text !== undefined ? { text: m.text } : {}), hunks: m.hunks ?? [], ...(m.error ? { error: m.error } : {}) };
  },
  // A change from the tree's menu; what went wrong when nothing changed
  async edit(sessionId: string, edit: ProjectEdit): Promise<string | undefined> {
    const m = await ask('projectEdit', { sessionId, edit });
    return m ? m.error : 'timeout';
  },
  // Source control (the Scm tab): what was asked, or git's own words when it failed
  async scm(sessionId: string, ask: ScmAsk): Promise<ScmReply & { error?: string }> {
    const m = await scmRequests.ask(seq => vscodeApi().postMessage({ type: 'scm', sessionId, ask, seq }));
    return m ? { ...m.reply, ...(m.error ? { error: m.error } : {}) } : { error: 'timeout' };
  },
  async changes(sessionId: string): Promise<ProjectChange[]> {
    return (await ask('sessionChanges', { sessionId }))?.files ?? [];
  },
};
