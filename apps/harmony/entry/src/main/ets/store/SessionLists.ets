import { sessionLink } from '../logic/SessionLinks';
import { pasteboard } from '@kit.BasicServicesKit';
import { util } from '@kit.ArkTS';
import { picker, fileIo } from '@kit.CoreFileKit';
import { common } from '@kit.AbilityKit';
import { ListHostMsg, ProjectMeta, SessionCategories, SessionHit, SessionSection, SessionSummary, SessionView } from '../wire/Wire';
import { WebviewMsg } from '../wire/EngineClient';
import { t } from './L10n';
import { exportFileName, exportJson, exportMarkdown, exportText, folderLabel, searchSnippet, SessionQuery } from './SessionLogic';
import { PrefKey, prefs } from './Prefs';

// The session list's state and the session actions its rows, its menus and the chat's "…" menu post (apps/ios
// AppModel's list, projects and session actions; apps/android store/SessionLists.kt): the grouping prefs, the desktop's
// sections and removed folders, the content search's hits, open projects and the toast's undo. Without an engine the
// actions apply to the demo's list in place.

/** A toast's button: Undo after a delete, an archive or a project taken off the list */
export class ToastAction {
  label: string = '';
  /** The toast it belongs to: a later toast never shows it */
  toast: string = '';
  run: () => void = () => {};
}

/** What the session menu's Copy puts on the clipboard */
export enum SessionCopy {
  Link,
  Markdown,
  Cwd
}

/** The engine's exports, as `sessionMarkdown`'s format names them */
export enum ExportFormat {
  Markdown,
  Json,
  Text
}

/** What the lists need from the app model (store/AppModel.ets implements it) */
export interface ListHost {
  summaries: SessionSummary[];
  projectOrder: string[];
  addedProjects: string[];
  chatRoot: string | undefined;
  toast: string | undefined;
  readonly live: boolean;
  postLive(message: WebviewMsg): boolean;
  agentName(id: string): string;
  summary(id: string): SessionSummary | undefined;
  now(): number;
  isChat(cwd: string): boolean;
  /** The view the phone holds for a session: the open chat, or the demo's */
  heldView(id: string): SessionView | undefined;
  /** Every view the demo can search */
  demoViews(): SessionView[];
  appContext(): common.Context | undefined;
  addProject(cwd: string): void;
  /** The chat page on `id` leaves (a deleted or archived session) */
  closeIf(id: string): void;
}

const SSH: string = 'ssh://';
/** How long an export waits for the engine's answer */
const ASK_TIMEOUT_MS: number = 15000;
const TITLE_TIMEOUT_MS: number = 60000;
const DEMO_TITLE_MS: number = 1000;

/** Hears what came of a title request (apps/ios SuggestedTitle): the model's title, or why there is none */
export type TitleDone = (title: string | undefined, failure: string) => void;

class Ask {
  seq: number = 0;
  done: (markdown: string | undefined) => void = () => {};
}

@ObservedV2
export class SessionLists {
  /** time | project | agent | none, kept on the phone */
  @Trace view: string = 'time';
  /** top | project */
  @Trace pinPlace: string = 'top';
  /** The desktop app's sections, each holding whole projects in its own order */
  @Trace sections: SessionSection[] = [];
  /** Folders taken off the list, shared with every project shell on the machine */
  @Trace removedProjects: string[] = [];
  /** What a project holds beyond its primary folder (SessionCategories.projectMeta): custom name and further folders */
  @Trace projectMeta: Record<string, ProjectMeta> = {};
  /** The history search's content hits (id → snippet), for the query they answered */
  @Trace hits: Map<string, string> | undefined = undefined;
  @Trace hitsQuery: string = '';
  @Trace literals: Map<string, string> = new Map<string, string>();
  @Trace hitRounds: Map<string, number> = new Map<string, number>();
  @Trace invalid: boolean = false;
  /** Summaries a content search brought that the list does not hold */
  @Trace hitSummaries: SessionSummary[] = [];
  /** Projects folded open in the by-project view; undefined until one is toggled (the demo opens the latest one) */
  @Trace opened: string[] | undefined = undefined;
  /** The current toast's button */
  @Trace toastAction: ToastAction | undefined = undefined;

  private host: ListHost;
  private trash: Map<string, SessionSummary> = new Map<string, SessionSummary>();
  private searchSeq: number = 0;
  private searchQuery: SessionQuery | undefined = undefined;
  private askSeq: number = 0;
  private asks: Ask[] = [];
  /** Title requests waiting for `suggestSessionTitleResult`, by request id */
  private titleWaits: Map<string, TitleDone> = new Map<string, TitleDone>();

  constructor(host: ListHost) {
    this.host = host;
  }

  /** The stored grouping and pin placement */
  restore(): void {
    this.view = prefs.string(PrefKey.listView, 'time');
    this.pinPlace = prefs.string(PrefKey.pinPlace, 'top');
  }

  pickView(next: string): void {
    this.view = next;
    prefs.set(PrefKey.listView, next);
  }

  pickPinPlace(next: string): void {
    this.pinPlace = next;
    prefs.set(PrefKey.pinPlace, next);
  }

  openProjects(): string[] {
    if (this.opened !== undefined) {
      return this.opened;
    }
    const first = this.host.summaries.length > 0 ? this.projectOf(this.host.summaries[0].cwd) : undefined;
    return this.host.live || first === undefined ? [] : [first];
  }

  toggleOpen(cwd: string): void {
    const now = this.openProjects();
    this.opened = now.includes(cwd) ? now.filter((c: string) => c !== cwd) : now.concat([cwd]);
  }

  // Toasts

  /** A toast, with a button that keeps it longer */
  toast(text: string, label?: string, run?: () => void): void {
    if (label !== undefined && run !== undefined) {
      const action = new ToastAction();
      action.label = label;
      action.toast = text;
      action.run = run;
      this.toastAction = action;
    } else {
      this.toastAction = undefined;
    }
    // A repeat of the same text still shows again
    this.host.toast = undefined;
    this.host.toast = text;
  }

  /** The toast's button was tapped: its action runs and the toast goes */
  runToastAction(): void {
    const action = this.toastAction;
    if (action === undefined) {
      return;
    }
    this.toastAction = undefined;
    this.host.toast = undefined;
    action.run();
  }

  // The engine's messages

  follow(categories: SessionCategories): void {
    this.removedProjects = categories.removedProjects ?? [];
    this.sections = categories.sections ?? [];
    this.projectMeta = categories.projectMeta ?? {};
  }

  receive(message: ListHostMsg): void {
    switch (message.type) {
      case 'sessionHits':
      case 'sessionMatches': {
        // A reply to an older query is dropped rather than mixed in
        const request = this.searchQuery;
        if (message.seq !== this.searchSeq || request === undefined || request.filtered !== (message.type === 'sessionMatches')) {
          return;
        }
        const found = new Map<string, string>();
        const extra: SessionSummary[] = [];
        const literals = new Map<string, string>();
        const rounds = new Map<string, number>();
        (message.hits ?? []).forEach((h: SessionHit) => {
          if (found.has(h.id)) return;
          found.set(h.id, h.snippet);
          if (h.matched !== undefined) literals.set(h.id, h.matched);
          if (h.location !== undefined) rounds.set(h.id, h.location.turn);
          if (h.summary !== undefined) {
            extra.push(h.summary);
          }
        });
        this.hitsQuery = request.key;
        this.literals = literals;
        this.hitRounds = rounds;
        this.invalid = message.filtered === false;
        this.hitSummaries = extra;
        this.hits = found;
        break;
      }
      case 'sessionMarkdown': {
        const at = this.asks.findIndex((a: Ask) => a.seq === message.seq);
        if (at >= 0) {
          const ask = this.asks[at];
          this.asks.splice(at, 1);
          ask.done(message.markdown);
        }
        break;
      }
      case 'suggestSessionTitleResult': {
        // As App.tsx: an answer without a title is a refusal, with the engine's reason when it gave one
        const title = message.title;
        const ok = title !== undefined && title.length > 0 && message.error === undefined;
        this.titleAnswered(message.requestId ?? '', ok ? title : undefined, message.error ?? t('session.suggestTitle.failed'));
        break;
      }
      default:
        break;
    }
  }

  // Projects

  /**
   * The project a folder belongs to: the one whose primary folder it is or that lists it as a further folder; else
   * the folder stands for itself (sessionTree.ts `projectOf`)
   */
  projectOf(folder: string): string {
    if (folder.length === 0) {
      return folder;
    }
    const meta = this.projectMeta;
    if (meta[folder] !== undefined) {
      return folder;
    }
    const keys = Object.keys(meta);
    for (let i: number = 0; i < keys.length; i++) {
      const key = keys[i];
      const extra = meta[key]?.extra;
      if (extra !== undefined && extra.includes(folder)) {
        return key;
      }
    }
    return folder;
  }

  /** A project's display name: its custom name when set, else the primary folder's basename */
  projectTitle(cwd: string): string {
    const key = this.projectOf(cwd);
    const custom = this.projectMeta[key]?.name;
    if (custom !== undefined && custom.length > 0) {
      return custom;
    }
    return folderLabel(key);
  }

  /** Every folder belonging to `cwd`'s project, the primary folder first */
  projectFolders(cwd: string): string[] {
    const key = this.projectOf(cwd);
    const extra = (this.projectMeta[key]?.extra ?? []).filter((f: string) => f.length > 0 && f !== key);
    return [key].concat(extra);
  }

  // Cached single-pass project lists keyed by input references
  private projSummaries: SessionSummary[] | undefined = undefined;
  private projOrder: string[] | undefined = undefined;
  private projAdded: string[] | undefined = undefined;
  private projRemoved: string[] | undefined = undefined;
  private projMeta: Record<string, ProjectMeta> | undefined = undefined;
  private projChatRoot: string | undefined = undefined;
  private cachedProjects: string[] = [];
  private cachedListedProjects: string[] = [];

  private ensureProjectsCache(): void {
    const summaries = this.host.summaries;
    const order = this.host.projectOrder;
    const added = this.host.addedProjects;
    const removed = this.removedProjects;
    const meta = this.projectMeta;
    const chatRoot = this.host.chatRoot;
    if (this.projSummaries === summaries && this.projOrder === order && this.projAdded === added &&
      this.projRemoved === removed && this.projMeta === meta && this.projChatRoot === chatRoot) {
      return;
    }
    this.projSummaries = summaries;
    this.projOrder = order;
    this.projAdded = added;
    this.projRemoved = removed;
    this.projMeta = meta;
    this.projChatRoot = chatRoot;

    const parentOf = new Map<string, string>();
    const metaKeys = Object.keys(meta);
    for (let i: number = 0; i < metaKeys.length; i++) {
      const primary = metaKeys[i];
      const extras = meta[primary]?.extra ?? [];
      for (let j: number = 0; j < extras.length; j++) {
        const f = extras[j];
        if (f !== primary && !parentOf.has(f)) {
          parentOf.set(f, primary);
        }
      }
    }
    const owner = (cwd: string): string => {
      if (meta[cwd] !== undefined) {
        return cwd;
      }
      return parentOf.get(cwd) ?? cwd;
    };

    const removedSet = new Set<string>(removed);
    const registered = order.concat(added).map((c: string) => owner(c));
    const registeredSet = new Set<string>(registered);
    const latest = new Map<string, string>();
    for (const s of summaries) {
      const raw = s.cwd;
      if (raw.length === 0 || this.host.isChat(raw)) {
        continue;
      }
      const cwd = owner(raw);
      if (removedSet.has(cwd)) {
        continue;
      }
      const prev = latest.get(cwd);
      if (prev === undefined || s.updatedAt > prev) {
        latest.set(cwd, s.updatedAt);
      }
    }
    const usedPairs: Array<[string, string]> = [];
    latest.forEach((ts: string, cwd: string) => {
      usedPairs.push([cwd, ts]);
    });
    usedPairs.sort((a: [string, string], b: [string, string]) => (b[1] < a[1] ? -1 : (b[1] > a[1] ? 1 : 0)));

    const seenAll = new Set<string>();
    const allOut: string[] = [];
    const addAll = (items: string[]): void => {
      for (const raw of items) {
        const c = owner(raw);
        if (c.length > 0 && !removedSet.has(c) && !this.host.isChat(c) && !seenAll.has(c)) {
          seenAll.add(c);
          allOut.push(c);
        }
      }
    };
    addAll(added);
    for (const pair of usedPairs) {
      const c = pair[0];
      if (!seenAll.has(c)) {
        seenAll.add(c);
        allOut.push(c);
      }
    }
    addAll(order);
    this.cachedProjects = allOut;

    const seenListed = new Set<string>();
    const listedOut: string[] = [];
    for (const c of registered) {
      if (c.length > 0 && !removedSet.has(c) && !this.host.isChat(c) && !seenListed.has(c)) {
        seenListed.add(c);
        listedOut.push(c);
      }
    }
    for (const pair of usedPairs) {
      const c = pair[0];
      if (seenListed.has(c)) {
        continue;
      }
      if (!c.startsWith(SSH) || registeredSet.has(c)) {
        seenListed.add(c);
        listedOut.push(c);
      }
    }
    this.cachedListedProjects = listedOut;
  }

  /** Every known project for the folder menus, the latest first: added by hand, used by sessions, registered */
  projects(): string[] {
    this.ensureProjectsCache();
    return this.cachedProjects;
  }

  /** The by-project view's projects (sessionTree.ts buildSessionTree): the user's order, then folders sessions ran in */
  listedProjects(): string[] {
    this.ensureProjectsCache();
    return this.cachedListedProjects;
  }

  /** The project leads the by-project view: registered if it was not, then moved before the first one */
  moveProjectToTop(cwd: string): void {
    const listed = this.listedProjects();
    if (listed.length > 0 && listed[0] === cwd) {
      return;
    }
    if (this.host.live) {
      if (!this.host.projectOrder.includes(cwd)) {
        this.host.postLive({ type: 'categoryOp', op: 'addProject', cwd: cwd });
      }
      this.host.postLive({ type: 'categoryOp', op: 'reorderProject', cwd: cwd, before: this.host.projectOrder.find((c: string) => c !== cwd) });
      return;
    }
    this.host.projectOrder = [cwd].concat(listed.filter((c: string) => c !== cwd));
  }

  /** Takes a project off the list (its sessions stay and a search still finds them); the toast puts it back */
  removeProject(cwd: string): void {
    const previous = this.projectMeta[cwd];
    const label = this.projectTitle(cwd);
    if (!this.host.postLive({ type: 'categoryOp', op: 'removeProject', cwd: cwd })) {
      this.host.projectOrder = this.host.projectOrder.filter((c: string) => c !== cwd);
      const extra = previous?.extra ?? [];
      const nextMeta: Record<string, ProjectMeta> = {};
      const keys = Object.keys(this.projectMeta);
      for (let i: number = 0; i < keys.length; i++) {
        if (keys[i] !== cwd) {
          nextMeta[keys[i]] = this.projectMeta[keys[i]];
        }
      }
      this.projectMeta = nextMeta;
      const removed = this.removedProjects.slice();
      [cwd].concat(extra).forEach((f: string) => {
        if (f.length > 0 && !removed.includes(f)) {
          removed.push(f);
        }
      });
      this.removedProjects = removed;
      this.sections = this.sections.map((s: SessionSection) => {
        const next: SessionSection = {
          id: s.id, name: s.name, projects: s.projects.filter((p: string) => p !== cwd), collapsed: s.collapsed
        };
        return next;
      });
    }
    const name = new Map<string, string>([['name', label]]);
    this.toast(t('mobile.project.removed', name), t('common.undo'), () => {
      if (previous !== undefined && ((previous.name !== undefined && previous.name.length > 0) || (previous.extra !== undefined && previous.extra.length > 0))) {
        this.editProject(cwd, cwd, previous.name, previous.extra ?? []);
      } else {
        this.host.addProject(cwd);
        if (!this.host.live) {
          this.removedProjects = this.removedProjects.filter((c: string) => c !== cwd);
        }
      }
    });
  }

  /** Edits a project's custom name, primary folder and further folders (categories.rs `edit_project`) */
  editProject(cwd: string, primary: string, name: string | undefined, extra: string[]): void {
    const trimmedPrimary = primary.trim();
    const resolvedPrimary = trimmedPrimary.length > 0 ? trimmedPrimary : cwd;
    if (resolvedPrimary.length === 0) {
      return;
    }
    const trimmedName = name !== undefined ? name.trim() : '';
    const cleanName: string | undefined = trimmedName.length > 0 ? trimmedName : undefined;
    const folders: string[] = [resolvedPrimary];
    for (let i: number = 0; i < extra.length; i++) {
      const f = extra[i].trim();
      if (f.length > 0 && !folders.includes(f)) {
        folders.push(f);
      }
    }
    const cleanExtra = folders.slice(1);
    if (resolvedPrimary !== cwd && this.opened !== undefined && this.opened.includes(cwd)) {
      this.opened = this.opened.filter((c: string) => c !== cwd).concat([resolvedPrimary]);
    }
    this.host.addedProjects = this.host.addedProjects.filter((c: string) => c === resolvedPrimary || !folders.includes(c));
    if (this.host.postLive({
      type: 'categoryOp', op: 'editProject', cwd: cwd, primary: resolvedPrimary, name: cleanName, extra: cleanExtra
    })) {
      return;
    }
    const nextMeta: Record<string, ProjectMeta> = {};
    const oldKeys = Object.keys(this.projectMeta);
    for (let i: number = 0; i < oldKeys.length; i++) {
      const k = oldKeys[i];
      if (k === cwd) {
        continue;
      }
      const m = this.projectMeta[k];
      const copy: ProjectMeta = { name: m.name, extra: m.extra !== undefined ? m.extra.slice() : undefined };
      nextMeta[k] = copy;
    }
    let nextOrder = this.host.projectOrder.slice();
    let nextSections = this.sections.slice();
    for (let i: number = 0; i < folders.length; i++) {
      const f = folders[i];
      if (f === cwd) {
        continue;
      }
      const own = nextMeta[f] !== undefined || nextOrder.includes(f);
      if (own) {
        nextOrder = nextOrder.filter((p: string) => p !== f);
        nextSections = nextSections.map((s: SessionSection) => {
          const updated: SessionSection = {
            id: s.id, name: s.name, projects: s.projects.filter((p: string) => p !== f), collapsed: s.collapsed
          };
          return updated;
        });
      }
      const curKeys = Object.keys(nextMeta);
      for (let j: number = 0; j < curKeys.length; j++) {
        const mk = curKeys[j];
        if (mk === f) {
          continue;
        }
        const entry = nextMeta[mk];
        if (entry.extra !== undefined) {
          const kept = entry.extra.filter((x: string) => x !== f);
          entry.extra = kept.length > 0 ? kept : undefined;
        }
      }
    }
    const filteredMeta: Record<string, ProjectMeta> = {};
    const keepKeys = Object.keys(nextMeta);
    for (let i: number = 0; i < keepKeys.length; i++) {
      const k = keepKeys[i];
      if (k !== cwd && folders.includes(k)) {
        continue;
      }
      const m = nextMeta[k];
      if ((m.name !== undefined && m.name.length > 0) || (m.extra !== undefined && m.extra.length > 0)) {
        filteredMeta[k] = m;
      }
    }
    if (resolvedPrimary !== cwd) {
      const at = nextOrder.indexOf(cwd);
      if (at >= 0) {
        nextOrder[at] = resolvedPrimary;
      } else {
        nextOrder.push(resolvedPrimary);
      }
      nextSections = nextSections.map((s: SessionSection) => {
        const mapped: SessionSection = {
          id: s.id, name: s.name, projects: s.projects.map((p: string) => p === cwd ? resolvedPrimary : p), collapsed: s.collapsed
        };
        return mapped;
      });
    } else if (!nextOrder.includes(resolvedPrimary)) {
      nextOrder.push(resolvedPrimary);
    }
    this.removedProjects = this.removedProjects.filter((p: string) => !folders.includes(p));
    if (cleanName !== undefined || cleanExtra.length > 0) {
      const metaEntry: ProjectMeta = { name: cleanName, extra: cleanExtra.length > 0 ? cleanExtra : undefined };
      filteredMeta[resolvedPrimary] = metaEntry;
    }
    this.host.projectOrder = nextOrder;
    this.sections = nextSections;
    this.projectMeta = filteredMeta;
  }

  /** Files a folder into a section at its end, or takes it out (`section` undefined) */
  setProjectSection(cwd: string, section: string | undefined): void {
    if (this.host.postLive({ type: 'categoryOp', op: 'setProjectSection', cwd: cwd, section: section })) {
      return;
    }
    this.sections = this.sections.map((s: SessionSection) => {
      const rest = s.projects.filter((c: string) => c !== cwd);
      const next: SessionSection = { id: s.id, name: s.name, projects: s.id === section ? rest.concat([cwd]) : rest, collapsed: s.collapsed };
      return next;
    });
  }

  /** Creates a custom project section, optionally filing `project` into it in the same edit */
  createSection(name: string, project: string | undefined): void {
    const trimmed = name.trim();
    const label = trimmed.length > 0 ? trimmed : t('session.section.untitled');
    const id = `sec-${Date.now().toString(36)}-${Math.floor(Math.random() * 65536).toString(16)}`;
    if (this.host.postLive({ type: 'categoryOp', op: 'createSection', id: id, name: label, project: project })) {
      return;
    }
    const base = project === undefined ? this.sections : this.sections.map((s: SessionSection) => {
      const updated: SessionSection = { id: s.id, name: s.name, projects: s.projects.filter((c: string) => c !== project), collapsed: s.collapsed };
      return updated;
    });
    const created: SessionSection = { id: id, name: label, projects: project === undefined ? [] : [project] };
    this.sections = base.concat([created]);
  }

  renameSection(id: string, name: string): void {
    const trimmed = name.trim();
    if (trimmed.length === 0) {
      return;
    }
    if (this.host.postLive({ type: 'categoryOp', op: 'renameSection', id: id, name: trimmed })) {
      return;
    }
    this.sections = this.sections.map((s: SessionSection) => {
      const next: SessionSection = { id: s.id, name: s.id === id ? trimmed : s.name, projects: s.projects, collapsed: s.collapsed };
      return next;
    });
  }

  deleteSection(id: string): void {
    if (this.host.postLive({ type: 'categoryOp', op: 'deleteSection', id: id })) {
      return;
    }
    this.sections = this.sections.filter((s: SessionSection) => s.id !== id);
  }

  collapseSection(id: string, collapsed: boolean): void {
    if (this.host.postLive({ type: 'categoryOp', op: 'collapseSection', id: id, collapsed: collapsed })) {
      return;
    }
    this.sections = this.sections.map((s: SessionSection) => {
      const next: SessionSection = { id: s.id, name: s.name, projects: s.projects, collapsed: s.id === id ? (collapsed ? true : undefined) : s.collapsed };
      return next;
    });
  }

  reorderSection(id: string, before: string | undefined): void {
    if (this.host.postLive({ type: 'categoryOp', op: 'reorderSection', id: id, before: before })) {
      return;
    }
    const moving = this.sections.find((s: SessionSection) => s.id === id);
    if (moving === undefined) {
      return;
    }
    const rest = this.sections.filter((s: SessionSection) => s.id !== id);
    const at = before === undefined ? rest.length : rest.findIndex((s: SessionSection) => s.id === before);
    const pos = at >= 0 ? at : rest.length;
    this.sections = rest.slice(0, pos).concat([moving]).concat(rest.slice(pos));
  }

  copyPath(cwd: string): void {
    this.clip(cwd);
    this.toast(t('session.project.copied'));
  }

  // Session actions

  pin(id: string): void {
    const s = this.summary(id);
    const pinned = s?.pinned !== true;
    if (!this.host.postLive({ type: 'pinSession', id: id, pinned: pinned })) {
      this.patch(id, (x: SessionSummary) => {
        x.pinned = pinned ? true : undefined;
      });
    }
    this.toast(t(pinned ? 'mobile.pinned' : 'mobile.unpinned'));
  }

  /** Archived sessions leave the list (its view menu's "archived" shows them); the toast's undo brings one back */
  setArchived(id: string, archived: boolean): void {
    if (!this.host.postLive({ type: 'archiveSession', id: id, archived: archived })) {
      this.patch(id, (x: SessionSummary) => {
        x.archived = archived ? true : undefined;
      });
    }
    if (!archived) {
      return;
    }
    this.host.closeIf(id);
    const title = new Map<string, string>([['title', this.titleOf(id)]]);
    this.toast(t('session.archived', title), t('common.undo'), () => this.setArchived(id, false));
  }

  detachBranch(id: string): void {
    if (!this.host.postLive({ type: 'detachBranch', id: id })) {
      this.patch(id, (x: SessionSummary) => {
        x.branchOf = undefined;
        x.sideChatOf = undefined;
        x.pinned = undefined;
      });
    }
  }

  setUnread(id: string, unread: boolean): void {
    if (this.host.postLive({ type: 'setSessionUnread', id: id, unread: unread })) {
      return;
    }
    this.patch(id, (s: SessionSummary) => {
      if (s.state === 'background') {
        s.unread = unread ? true : undefined;
      } else if (unread && s.state === undefined) {
        s.state = 'unread';
      } else if (!unread && s.state === 'unread') {
        s.state = undefined;
      }
    });
  }

  rename(id: string, title: string): void {
    const trimmed = title.trim();
    if (trimmed.length === 0) {
      return;
    }
    if (this.host.postLive({ type: 'renameSession', id: id, title: trimmed })) {
      return;
    }
    this.patch(id, (s: SessionSummary) => {
      s.title = trimmed;
    });
  }

  /**
   * A title for the session from its conversation, written by the fast model on the computer (apps/ios
   * AppModel.suggestTitle, App.tsx `suggestSessionTitle`). The demo has no model: after a model's pause, the
   * fixture's own title
   */
  suggestTitle(id: string, done: TitleDone): void {
    if (!this.host.live) {
      setTimeout(() => done(this.titleOf(id), ''), DEMO_TITLE_MS);
      return;
    }
    const request = util.generateRandomUUID();
    this.titleWaits.set(request, done);
    this.host.postLive({ type: 'suggestSessionTitle', requestId: request, id: id });
    // A model call on the computer: one that never answers ends the wait
    setTimeout(() => this.titleAnswered(request, undefined, t('session.suggestTitle.failed')), TITLE_TIMEOUT_MS);
  }

  private titleAnswered(request: string, title: string | undefined, failure: string): void {
    const done = this.titleWaits.get(request);
    this.titleWaits.delete(request);
    if (done !== undefined) {
      done(title, failure);
    }
  }

  /** Deletes at once, as the desktop does; the toast's undo restores the session */
  delete(id: string): void {
    const summary = this.summary(id);
    const title = new Map<string, string>([['title', this.titleOf(id)]]);
    if (!this.host.postLive({ type: 'deleteSession', id: id }) && summary !== undefined) {
      this.trash.set(id, summary);
    }
    this.host.summaries = this.host.summaries.filter((s: SessionSummary) => s.id !== id);
    this.host.closeIf(id);
    this.toast(t('session.deleted', title), t('common.undo'), () => this.restoreSession(id));
  }

  private restoreSession(id: string): void {
    if (this.host.postLive({ type: 'restoreSession', id: id })) {
      return;
    }
    const s = this.trash.get(id);
    if (s !== undefined) {
      this.trash.delete(id);
      this.host.summaries = this.host.summaries.concat([s]);
    }
  }

  /** Every unread mark goes, for every engine and window on the machine */
  markAllRead(): void {
    if (this.host.postLive({ type: 'markAllRead' })) {
      return;
    }
    this.host.summaries = this.host.summaries.map((s: SessionSummary) => {
      const x = copySummary(s);
      x.unread = undefined;
      if (x.state === 'unread') {
        x.state = undefined;
      }
      return x;
    });
  }

  /** Moves a session to another project folder: the agent works there from its next open on */
  move(id: string, cwd: string): void {
    if (!this.host.postLive({ type: 'moveSession', id: id, cwd: cwd })) {
      this.patch(id, (s: SessionSummary) => {
        s.cwd = cwd;
      });
    }
    const words = new Map<string, string>([['title', this.titleOf(id)], ['project', this.projectTitle(cwd)]]);
    this.toast(t('session.movedTo', words));
  }

  /** Scope and agent can narrow the list even without engine support. */
  search(request: SessionQuery): void {
    this.searchSeq++;
    this.searchQuery = request;
    this.hitRounds = new Map<string, number>();
    if (!request.needsSearch) {
      this.hitsQuery = '';
      this.hits = undefined;
      this.hitSummaries = [];
      this.literals = new Map<string, string>();
      this.invalid = false;
      return;
    }
    const msg: WebviewMsg = {
      type: request.filtered ? 'findInSessions' : 'searchSessions', query: request.text, seq: this.searchSeq,
      find: request.filtered ? request.find : undefined
    };
    if (this.host.postLive(msg)) return;
    const found = new Map<string, string>();
    this.host.demoViews().forEach((v: SessionView) => {
      const snippet = searchSnippet(v, request, this.host.agentName(v.agent));
      if (snippet !== undefined) found.set(v.id, snippet);
    });
    this.hitsQuery = request.key;
    this.invalid = false;
    this.literals = new Map<string, string>();
    this.hitSummaries = [];
    this.hits = found;
  }

  /** The session as the engine's Markdown (or text) export; the demo exports the view it holds */
  sessionMarkdown(id: string, format: ExportFormat, done: (text: string | undefined) => void): void {
    if (!this.host.live) {
      const view = this.host.heldView(id);
      if (view === undefined) {
        done(undefined);
        return;
      }
      const name = this.host.agentName(view.agent);
      done(format === ExportFormat.Text ? exportText(view, name) : exportMarkdown(view, name, this.host.now()));
      return;
    }
    const ask = new Ask();
    ask.seq = ++this.askSeq;
    let answered = false;
    ask.done = (markdown: string | undefined): void => {
      if (!answered) {
        answered = true;
        done(markdown);
      }
    };
    this.asks.push(ask);
    // Markdown asks without the field, as before it existed
    this.host.postLive({ type: 'sessionMarkdown', id: id, seq: ask.seq, format: format === ExportFormat.Text ? 'text' : undefined });
    setTimeout(() => {
      this.asks = this.asks.filter((a: Ask) => a !== ask);
      ask.done(undefined);
    }, ASK_TIMEOUT_MS);
  }

  copy(id: string, kind: SessionCopy): void {
    const finish = (text: string | undefined): void => {
      if (text === undefined || text.length === 0) {
        this.toast(t('session.copyFailed', new Map<string, string>([['detail', t('mobile.engineNeeded')]])));
        return;
      }
      this.clip(text);
      this.toast(t(kind === SessionCopy.Link ? 'session.copied.link' : kind === SessionCopy.Markdown ? 'session.copied.markdown' : 'session.copied.cwd'));
    };
    if (kind === SessionCopy.Link) {
      finish(sessionLink(id));
    } else if (kind === SessionCopy.Cwd) {
      finish(this.host.heldView(id)?.cwd ?? this.summary(id)?.cwd);
    } else {
      this.sessionMarkdown(id, ExportFormat.Markdown, finish);
    }
  }

  /** The phone holds the session's view (a JSON export needs it) */
  holdsView(id: string): boolean {
    return this.host.heldView(id) !== undefined;
  }

  /** Writes the export where the system's save dialog says: Markdown and text are the engine's, JSON the held view */
  export(id: string, format: ExportFormat): void {
    const write = (body: string | undefined): void => {
      if (body === undefined || body.length === 0) {
        this.toast(t('mobile.engineNeeded'));
        return;
      }
      const ext = format === ExportFormat.Json ? 'json' : format === ExportFormat.Text ? 'txt' : 'md';
      this.save(`${exportFileName(this.titleOf(id))}.${ext}`, body);
    };
    if (format === ExportFormat.Json) {
      const view = this.host.heldView(id);
      write(view === undefined ? undefined : exportJson(view));
    } else {
      this.sessionMarkdown(id, format, write);
    }
  }

  private save(name: string, body: string): void {
    const context = this.host.appContext();
    if (context === undefined) {
      this.toast(t('mobile.engineNeeded'));
      return;
    }
    try {
      const options = new picker.DocumentSaveOptions();
      options.newFileNames = [name];
      new picker.DocumentViewPicker(context).save(options).then((uris: string[]) => {
        if (uris.length === 0) {
          return;
        }
        const file = fileIo.openSync(uris[0], fileIo.OpenMode.READ_WRITE | fileIo.OpenMode.CREATE | fileIo.OpenMode.TRUNC);
        fileIo.writeSync(file.fd, body);
        fileIo.closeSync(file);
      }).catch((e: Error) => this.toast(e.message));
    } catch (e) {
      this.toast(`${e}`);
    }
  }

  private clip(text: string): void {
    try {
      pasteboard.getSystemPasteboard().setDataSync(pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, text));
    } catch (e) {
      // No pasteboard (the Previewer)
    }
  }

  summary(id: string): SessionSummary | undefined {
    return this.host.summary(id);
  }

  titleOf(id: string): string {
    return this.host.heldView(id)?.title ?? this.summary(id)?.title ?? '';
  }

  /** The demo's list with one session changed in place (a copy, so the rows render again) */
  private patch(id: string, change: (s: SessionSummary) => void): void {
    this.host.summaries = this.host.summaries.map((s: SessionSummary) => {
      if (s.id !== id) {
        return s;
      }
      const x = copySummary(s);
      change(x);
      return x;
    });
  }
}

export function copySummary(s: SessionSummary): SessionSummary {
  const x: SessionSummary = {
    id: s.id, title: s.title, agent: s.agent, cwd: s.cwd, updatedAt: s.updatedAt, pinned: s.pinned,
    archived: s.archived, state: s.state, unread: s.unread, branchOf: s.branchOf
  };
  return x;
}
