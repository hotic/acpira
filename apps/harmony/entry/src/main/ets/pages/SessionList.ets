import { SessionFindBar } from '../components/SessionFindBar';
import { ProjectMeta, SessionFindOptions, SessionSection, SessionSummary } from '../wire/Wire';
import { GLASS_PILL, systemGlass } from '../design/Glass';
import { ListMetrics, Metrics, Type } from '../design/Tokens';
import { AppModel, Connection } from '../store/AppModel';
import { currentLocale, t } from '../store/L10n';
import {
  BranchLine, BranchRootMeta, compareUpdatedAtDesc, flatBranchEntries, MoreSummary, Pressing, PressingBuilder, ProjectBranchEntry,
  searchMatches, SessionQuery, SessionListGroupRows,
  sessionTimeSample, TimeContext
} from '../store/SessionLogic';
import { LazyDataSource } from '../store/LazyDataSource';
import { AgentMark, Lucide } from '../components/Glyphs';
import { StateMark } from '../components/StateMark';
import { MenuCaption, MenuCard, MenuGap, menuOptions, MenuRow } from '../components/Menu';
import { openTextPrompt, PromptArgs } from '../components/Dialogs';
import { connectionNote, ConnectionBanner, GlassButton, topFade } from '../components/Chrome';
import { PairBar } from './Pairing';
import { ForkBranchGuide, ProjectHeader, SectionCaptionHeader, SessionRowItem } from '../components/SessionRows';

// The session list (apps/ios Sessions/SessionListScreen.swift, apps/android ui/SessionListScreen.kt): every session,
// grouped as picked in the bar's filter menu. By time: the sessions pinned to the top, then day captions. By project:
// the same pinned run (or each project's pins leading it), then the desktop app's sections, each project as a header
// folding open in place, the latest few, the rest behind "N more", then the chats. By channel: pinned, then a caption
// per agent. Ungrouped: one run. The archived view lists the archived sessions alone. A search lists one run across
// every project, matching the conversations too (a content hit shows the text around its match under the title). A
// row's long press opens the session menu; a swipe bares Delete, whose toast can undo it. On a phone the search field
// and the new-session button ride the bottom; in a wide window's sidebar the search stands under the bar and the foot
// holds settings and the engine.

const SEARCH_PROGRESS_MS: number = 150;
const SIDEBAR_FADE_HEIGHT: number = ListMetrics.footH + ListMetrics.topFadeTail;
const NO_TERMS: string[] = [];

/** One line of the list: what it draws and the facts it draws from */
class ListEntry {
  kind: string = '';
  key: string = '';
  text: string = '';
  session: SessionSummary | undefined = undefined;
  place: string | undefined = undefined;
  time: string | undefined = undefined;
  snippet: string | undefined = undefined;
  hitRound: number | undefined = undefined;
  divider: boolean = false;
  nested: boolean = false;
  branch: BranchLine | undefined = undefined;
  branchRoot: BranchRootMeta | undefined = undefined;
  cwd: string = '';
  sectionId: string = '';
  open: boolean = false;
  first: boolean = false;
  canMoveUp: boolean = false;
  canMoveDown: boolean = false;
  mark: Pressing | undefined = undefined;
  moreSummary: MoreSummary | undefined = undefined;
  terms: string[] = NO_TERMS;
  exact: boolean = false;
}

interface RowMemo {
  group: string;
  showPlace: boolean;
  active: boolean;
  entry: ListEntry;
}

/** A row's identity for ForEach: everything it draws, so a changed summary renders again */
function rowKey(s: SessionSummary): string {
  return `${s.id}:${s.title}:${s.agent}:${s.state ?? ''}:${s.unread === true}:${s.updatedAt}:${s.pinned === true}:${s.cwd}`;
}

const CHATS_KEY: string = ' chats';
const TIME_GROUPS: string[] = ['today', 'yesterday', 'week', 'month', 'older'];

@ComponentV2
export struct SessionList {
  @Require @Param model: AppModel;
  /** The chat open beside the sidebar */
  @Param openId: string | undefined = undefined;
  /** Drawn as a wide window's sidebar: search on top, settings in the foot */
  @Param sidebar: boolean = false;
  /** A query typed on launch (screenshots of its hits; the Previewer cannot type) */
  @Param initialQuery: string = '';
  @Event onOpen: (id: string) => void = () => {};
  /** A new session, in `cwd` when given ('' a chat) */
  @Event onNew: (cwd: string | undefined) => void = () => {};
  @Event onEditProject: (cwd: string) => void = () => {};
  @Event onSettings: () => void = () => {};
  @Event onHide: () => void = () => {};
  /** The paired computers page, from the bar's computer name */
  @Event onComputers: () => void = () => {};

  @Local query: string = '';
  @Local filters: SessionFindOptions = {};
  @Local findHeight: number = ListMetrics.footH;
  @Local archivedOnly: boolean = false;
  @Local viewMenu: boolean = false;
  /** The list has moved off its top: the fade under the bar shows */
  @Local scrolled: boolean = false;
  @Local refreshing: boolean = false;
  private listScroller: ListScroller = new ListScroller();
  /** Per open project, how many sessions past its latest few are out */
  @Local moreShown: Map<string, number> = new Map<string, number>();
  /** Fork branch roots folded closed by the user */
  @Local foldedBranches: Set<string> = new Set<string>();
  private searchTimer: number = -1;
  @Local waiting: boolean = false;
  @Local previous: SessionQuery | undefined = undefined;
  private entrySource: LazyDataSource<ListEntry> = new LazyDataSource<ListEntry>();
  private rowMemo: WeakMap<SessionSummary, RowMemo> = new WeakMap<SessionSummary, RowMemo>();
  private rowContext: string = '';
  private rowMeta: Record<string, ProjectMeta> | undefined = undefined;

  aboutToAppear(): void {
    if (this.initialQuery.length > 0) {
      this.query = this.initialQuery;
      this.submit();
    }
    this.syncEntries();
  }

  @Monitor('entryList')
  onEntryListChanged(): void {
    this.syncEntries();
  }

  @Monitor('openId')
  onOpenIdChanged(): void {
    if (this.openId === undefined) return;
    const active = this.model.summaries.find((s: SessionSummary) => s.id === this.openId);
    if (active?.branchOf !== undefined && this.foldedBranches.has(active.branchOf)) {
      const next = new Set<string>(this.foldedBranches);
      next.delete(active.branchOf);
      this.foldedBranches = next;
    }
  }

  private toggleBranchFold(rootId: string): void {
    const next = new Set<string>(this.foldedBranches);
    if (next.has(rootId)) next.delete(rootId);
    else next.add(rootId);
    this.getUIContext().animateTo({ duration: 220, curve: Curve.EaseOut }, () => {
      this.foldedBranches = next;
    });
  }

  private syncEntries(): void {
    this.entrySource.replace(this.entryList, (e: ListEntry) => e.key);
  }

  aboutToDisappear(): void {
    clearTimeout(this.searchTimer);
  }

  @Computed
  get advanced(): boolean {
    return !this.archivedOnly && (!this.model.live || this.model.engineFeatures.includes('findInSessions'));
  }

  @Computed
  get request(): SessionQuery {
    return new SessionQuery(this.query, this.filters, this.advanced);
  }

  @Monitor('advanced')
  capabilityChanged(): void {
    this.choose(this.request.find);
  }

  private submit(): void {
    const request = this.request;
    this.model.lists.search(request);
    if (request.needsSearch && this.model.live) {
      this.searchTimer = setTimeout(() => {
        if (this.model.lists.hitsQuery !== request.key) this.waiting = true;
      }, SEARCH_PROGRESS_MS);
    }
  }

  /** Debounce typing only. Changing a filter, clearing and cancelling invalidate a pending keystroke. */
  typed(value: string): void {
    this.waiting = false;
    this.previous = undefined;
    this.query = value;
    clearTimeout(this.searchTimer);
    if (value.length === 0) {
      this.submit();
    } else {
      this.searchTimer = setTimeout(() => this.submit(), ListMetrics.searchDebounceMs);
    }
  }

  choose(filters: SessionFindOptions): void {
    clearTimeout(this.searchTimer);
    this.waiting = false;
    this.previous = this.request;
    this.filters = filters;
    this.submit();
  }

  /** Listed folders alone keep the filter too: from another view its menu is the way back to them */
  showsFilter(): boolean {
    if (this.request.results) {
      return false;
    }
    return this.model.summaries.length > 0 || this.model.lists.sections.length > 0 || this.model.lists.listedProjects().length > 0;
  }

  /** Prevent taps on the previous result set during a quick filter change. */
  @Computed
  get holding(): boolean {
    const lists = this.model.lists;
    return this.request.needsSearch && !this.waiting && !lists.invalid && this.request.key !== lists.hitsQuery &&
      this.previous?.key === lists.hitsQuery && this.previous?.needsSearch === true;
  }

  // The entries (cached via @Computed so scroll-only state flips like `scrolled` never rebuild the list)

  @Computed
  get entryList(): ListEntry[] {
    const model: AppModel = this.model;
    const lists = model.lists;
    const locale: string = currentLocale();
    const time: TimeContext = new TimeContext(model.now(), locale);
    const request = this.holding && this.previous !== undefined ? this.previous : this.request;
    const terms = request.terms;
    const searching = request.results;
    const queryKey = request.key;
    const sorted: SessionSummary[] = model.sortedSummaries;
    // Content hits count for the query they answered only
    const snippets = request.needsSearch && lists.hitsQuery === queryKey ? lists.hits : undefined;
    const byProject: boolean = lists.view === 'project' && !searching && !this.archivedOnly;
    const pinsInProject: boolean = byProject && lists.pinPlace === 'project';
    const activeId: string | undefined = this.sidebar ? this.openId : undefined;
    const rowContext: string = `${locale}\u0000${model.chatRoot ?? ''}`;
    if (rowContext !== this.rowContext || lists.projectMeta !== this.rowMeta) {
      // Place labels depend on the locale, the chats root and custom project names.
      this.rowContext = rowContext;
      this.rowMeta = lists.projectMeta;
      this.rowMemo = new WeakMap<SessionSummary, RowMemo>();
    }
    const memo: WeakMap<SessionSummary, RowMemo> = this.rowMemo;
    const out: ListEntry[] = [];

    const row = (s: SessionSummary, group: string, showPlace: boolean, formattedTime: string | undefined, divider: boolean,
      nested: boolean, branch?: BranchLine, branchRoot?: BranchRootMeta): void => {
      const active: boolean = s.id === activeId;
      const bSig: string = branch !== undefined ? `${branch.rootId}:${branch.last}` : '';
      const rSig: string = branchRoot !== undefined ? `${branchRoot.count}:${branchRoot.folded}:${branchRoot.mark?.state ?? ''}:${branchRoot.mark?.unread === true}` : '';
      const hit: RowMemo | undefined = searching || branch !== undefined || branchRoot !== undefined ? undefined : memo.get(s);
      if (hit !== undefined && hit.group === group && hit.showPlace === showPlace && hit.active === active &&
        hit.entry.time === formattedTime && hit.entry.divider === divider && hit.entry.nested === nested) {
        out.push(hit.entry);
        return;
      }
      const e: ListEntry = new ListEntry();
      e.kind = 'row';
      e.session = s;
      e.place = showPlace ? model.placeName(s.cwd) : undefined;
      e.time = formattedTime;
      e.divider = divider;
      e.nested = nested;
      e.branch = branch;
      e.branchRoot = branchRoot;
      const literal = snippets !== undefined ? lists.literals.get(s.id) : undefined;
      e.terms = literal === undefined ? terms : [literal];
      e.exact = request.exact;
      e.snippet = snippets?.get(s.id) || undefined;
      e.hitRound = snippets !== undefined ? lists.hitRounds.get(s.id) : undefined;
      e.key = `${group}:${rowKey(s)}:${e.place ?? ''}:${formattedTime ?? ''}:${divider}:${nested}:${bSig}:${rSig}:${active}`;
      if (searching) {
        e.key += `:${queryKey}:${literal ?? ''}:${e.snippet ?? ''}:${e.hitRound ?? ''}`;
      } else if (branch === undefined && branchRoot === undefined) {
        memo.set(s, { group: group, showPlace: showPlace, active: active, entry: e });
      }
      out.push(e);
    };
    const simple = (kind: string, key: string, text: string): ListEntry => {
      const e = new ListEntry();
      e.kind = kind;
      e.key = key;
      e.text = text;
      out.push(e);
      return e;
    };

    const emitFlat = (items: SessionSummary[], scope: string, dated: boolean, withDiv: boolean, nested: boolean = false, showPlace: boolean = true): void => {
      const entries = (!searching && !this.archivedOnly)
        ? flatBranchEntries(items, this.moreShown, this.sidebar ? this.openId : undefined, (c: string) => lists.projectOf(c), this.foldedBranches)
        : items.map((s: SessionSummary) => { const e = new ProjectBranchEntry(); e.session = s; return e; });
      entries.forEach((pe: ProjectBranchEntry, idx: number) => {
        if (pe.kind === 'session' && pe.session !== undefined) {
          const s = pe.session;
          const next = idx + 1 < entries.length ? entries[idx + 1] : undefined;
          const nextS = next?.kind === 'session' ? next.session : undefined;
          const pinEnd = withDiv && s.pinned === true && nextS !== undefined && nextS.pinned !== true;
          const nextBranch = next?.branch !== undefined;
          row(s, scope, showPlace && pe.branch === undefined, dated ? undefined : time.sessionTime(s.updatedAt), withDiv && idx < entries.length - 1 && !pinEnd && pe.branch === undefined && !nextBranch, nested, pe.branch, pe.branchRoot);
          if (pinEnd) simple('pinRule', `pinEnd:${scope}`, '');
        } else if (pe.kind === 'branchMore' && pe.branch !== undefined) {
          const bKey = `branch:${pe.branch.rootId}`;
          const summary = MoreSummary.of(pe.rest, ListMetrics.moreMarks);
          const more = simple('more', `more:${scope}:${bKey}:${summary.sig}`, '');
          more.cwd = bKey;
          more.moreSummary = summary;
          more.nested = nested;
          more.branch = pe.branch;
        }
      });
    };

    if (byProject) {
      const listedProjects = lists.listedProjects();
      const openSet = new Set<string>(lists.openProjects());
      const topPins: SessionSummary[] = [];
      const openPins = new Map<string, SessionSummary[]>();
      const openSessions = new Map<string, SessionSummary[]>();
      const foldedMarks = new Map<string, PressingBuilder>();
      const chatEnabled = model.chatRoot !== undefined;
      const chatPins: SessionSummary[] = [];
      const chatSessions: SessionSummary[] = [];
      let hasAny = false;

      // Single pass over already-sorted summaries: folded projects allocate no arrays and run no sorts
      for (const s of sorted) {
        if (s.archived === true) {
          continue;
        }
        hasAny = true;
        const pinned = s.pinned === true;
        if (pinned && !pinsInProject) {
          topPins.push(s);
        }
        const raw = s.cwd;
        if (chatEnabled && model.isChat(raw)) {
          if (pinned) {
            if (pinsInProject) {
              chatPins.push(s);
            }
          } else {
            chatSessions.push(s);
          }
          continue;
        }
        const cwd = lists.projectOf(raw);
        if (openSet.has(cwd)) {
          if (pinned) {
            if (pinsInProject) {
              let list = openPins.get(cwd);
              if (list === undefined) {
                list = [];
                openPins.set(cwd, list);
              }
              list.push(s);
            }
          } else {
            let list = openSessions.get(cwd);
            if (list === undefined) {
              list = [];
              openSessions.set(cwd, list);
            }
            list.push(s);
          }
        } else {
          let builder = foldedMarks.get(cwd);
          if (builder === undefined) {
            builder = new PressingBuilder();
            foldedMarks.set(cwd, builder);
          }
          builder.add(s);
        }
      }

      if (!hasAny && listedProjects.length === 0 && lists.sections.length === 0 && !chatEnabled) {
        const note = this.emptyNote(false, false);
        simple('empty', `empty:${note}`, note);
      }

      if (topPins.length > 0) {
        simple('caption', 'caption:pinned', t('session.group.pinned'));
        emitFlat(topPins, 'pinned', false, false);
      }

      const firstProject = listedProjects.length > 0 ? listedProjects[0] : '';
      const project = (cwd: string): void => {
        const open = openSet.has(cwd);
        const title = lists.projectTitle(cwd);
        const head = new ListEntry();
        head.kind = 'project';
        head.cwd = cwd;
        head.text = title;
        head.open = open;
        head.first = firstProject === cwd;
        head.mark = open ? undefined : foldedMarks.get(cwd)?.build();
        head.key = `project:${cwd}:${title}:${open}:${head.first}:${head.mark?.state ?? ''}:${head.mark?.unread === true}`;
        out.push(head);
        if (!open) {
          return;
        }
        const pins = openPins.get(cwd) ?? [];
        const sessions = openSessions.get(cwd) ?? [];
        const page = SessionListGroupRows.of(sessions, ListMetrics.perProject, this.moreShown.get(cwd) ?? 0, this.moreShown, this.sidebar ? this.openId : undefined, (c: string) => lists.projectOf(c), this.foldedBranches);
        // Inside its project a row is one line; no caption says when, so every row keeps its time
        emitFlat(pins, `p:${cwd}`, false, false, true, false);
        if (pins.length > 0 && (page.entries.length > 0 || page.canFold)) {
          simple('pinRule', `pinEnd:${cwd}`, '');
        }
        page.entries.forEach((pe: ProjectBranchEntry) => {
          if (pe.kind === 'session' && pe.session !== undefined) {
            row(pe.session, `p:${cwd}`, false, time.sessionTime(pe.session.updatedAt), false, true, pe.branch, pe.branchRoot);
          } else if (pe.kind === 'branchMore' && pe.branch !== undefined) {
            const bKey = `branch:${pe.branch.rootId}`;
            const summary = MoreSummary.of(pe.rest, ListMetrics.moreMarks);
            const more = simple('more', `more:${bKey}:${summary.sig}`, '');
            more.cwd = bKey;
            more.moreSummary = summary;
            more.nested = true;
            more.branch = pe.branch;
          }
        });
        if (page.canFold) {
          const summary = MoreSummary.of(page.rest, ListMetrics.moreMarks);
          const more = simple('more', `more:${cwd}:${summary.sig}`, '');
          more.cwd = cwd;
          more.moreSummary = summary;
          more.nested = true;
        }
      };

      if (lists.sections.length === 0) {
        listedProjects.forEach((c: string) => project(c));
      } else {
        const listedSet = new Set<string>(listedProjects);
        const runs = lists.sections.map((s: SessionSection) => s.projects.filter((c: string) => listedSet.has(c)));
        const filed = new Set<string>();
        lists.sections.forEach((section: SessionSection, i: number) => {
          runs[i].forEach((c: string) => filed.add(c));
          const open = section.collapsed !== true;
          const label = section.name.length > 0 ? section.name : t('session.section.untitled');
          const sec = simple('sectionHeader', `section:${section.id}:${open}:${label}:${i}:${lists.sections.length}`, label);
          sec.sectionId = section.id;
          sec.open = open;
          sec.canMoveUp = i > 0;
          sec.canMoveDown = i < lists.sections.length - 1;
          if (open) {
            if (runs[i].length === 0) {
              simple('sectionEmpty', `sectionEmpty:${section.id}`, t('session.section.empty'));
            } else {
              runs[i].forEach((c: string) => project(c));
            }
          }
        });
        const rest = listedProjects.filter((c: string) => !filed.has(c));
        if (rest.length > 0) {
          simple('caption', 'section:', t('session.group.projects'));
          rest.forEach((c: string) => project(c));
        }
      }

      if (chatEnabled) {
        const page = SessionListGroupRows.of(chatSessions, ListMetrics.perProject, this.moreShown.get(CHATS_KEY) ?? 0, this.moreShown, this.sidebar ? this.openId : undefined, (c: string) => lists.projectOf(c), this.foldedBranches);
        simple('caption', 'caption:chats', t('session.group.chats'));
        emitFlat(chatPins, 'c', false, false, false, false);
        if (chatPins.length > 0 && page.entries.length > 0) {
          simple('pinRule', 'pinEnd:chats', '');
        }
        page.entries.forEach((pe: ProjectBranchEntry) => {
          if (pe.kind === 'session' && pe.session !== undefined) {
            row(pe.session, 'c', false, time.sessionTime(pe.session.updatedAt), false, false, pe.branch, pe.branchRoot);
          } else if (pe.kind === 'branchMore' && pe.branch !== undefined) {
            const bKey = `branch:${pe.branch.rootId}`;
            const summary = MoreSummary.of(pe.rest, ListMetrics.moreMarks);
            const more = simple('more', `more:${bKey}:${summary.sig}`, '');
            more.cwd = bKey;
            more.moreSummary = summary;
            more.nested = false;
            more.branch = pe.branch;
          }
        });
        if (page.canFold) {
          const summary = MoreSummary.of(page.rest, ListMetrics.moreMarks);
          const more = simple('more', `more:chats:${summary.sig}`, '');
          more.cwd = CHATS_KEY;
          more.moreSummary = summary;
        }
        if (chatPins.length === 0 && chatSessions.length === 0) {
          simple('newChat', 'newChat', t('session.chat.new'));
        }
      }
      return out;
    }

    // Non-project views: partition pins and date groups in one pass, in the order already held.
    const mode: string = lists.view;
    const byDate: boolean = !searching && mode !== 'agent' && mode !== 'none';
    const dateGroups: SessionSummary[][] = byDate ? [[], [], [], [], []] : [];
    const pinnedOut: SessionSummary[] = [];
    const restOut: SessionSummary[] = [];
    let hasRows: boolean = false;
    const consider = (s: SessionSummary): void => {
      if ((s.archived === true) !== this.archivedOnly) {
        return;
      }
      if (!request.accepts(s)) return;
      if (request.needsSearch && snippets?.has(s.id) !== true && (request.needsEngineMatch ||
        !searchMatches([s.title, model.agentName(s.agent), model.placeName(s.cwd)], terms))) {
        return;
      }
      hasRows = true;
      if (s.pinned === true) {
        pinnedOut.push(s);
      } else if (byDate) {
        dateGroups[time.bucket(s)].push(s);
      } else {
        restOut.push(s);
      }
    };
    for (const s of sorted) {
      consider(s);
    }
    if (snippets !== undefined && lists.hitSummaries.length > 0) {
      const known = model.summaryMap;
      let added = false;
      for (const s of lists.hitSummaries) {
        if (!known.has(s.id)) {
          consider(s);
          added = true;
        }
      }
      if (added) {
        pinnedOut.sort(compareUpdatedAtDesc);
        restOut.sort(compareUpdatedAtDesc);
      }
    }

    if (!hasRows) {
      if (request.needsSearch && snippets === undefined && !this.waiting) return out;
      const note = snippets !== undefined && lists.invalid ? t('session.find.invalid') :
        this.emptyNote(searching, !request.needsSearch || snippets !== undefined);
      simple('empty', `empty:${note}`, note);
      return out;
    }

    if (searching || mode === 'none') {
      const ordered = pinnedOut.length === 0 ? restOut : (restOut.length === 0 ? pinnedOut : pinnedOut.concat(restOut));
      emitFlat(ordered, 'all', false, true);
    } else {
      if (pinnedOut.length > 0) {
        simple('caption', 'caption:pinned', t('session.group.pinned'));
        emitFlat(pinnedOut, 'pinned', false, false);
      }
      if (mode === 'agent') {
        const byAgent = new Map<string, SessionSummary[]>();
        const agents: string[] = [];
        for (const s of restOut) {
          let list = byAgent.get(s.agent);
          if (list === undefined) {
            list = [];
            byAgent.set(s.agent, list);
            agents.push(s.agent);
          }
          list.push(s);
        }
        for (const a of agents) {
          simple('caption', `caption:agent.${a}`, model.agentName(a));
          emitFlat(byAgent.get(a) ?? [], `agent.${a}`, false, false);
        }
      } else {
        for (let i: number = 0; i < TIME_GROUPS.length; i++) {
          const items: SessionSummary[] = dateGroups[i];
          if (items.length === 0) continue;
          const key: string = TIME_GROUPS[i];
          simple('caption', `caption:${key}`, t(`session.when.${key}`));
          // A day caption already says when.
          emitFlat(items, key, true, false);
        }
      }
    }
    return out;
  }

  /** What the list says with nothing to show: still searching, no match, or none yet (and where the engine stands) */
  emptyNote(searching: boolean, answered: boolean): string {
    if (searching) {
      return t(answered ? 'session.noMatch' : 'session.searching');
    }
    return connectionNote(this.model) ?? t('session.none');
  }

  more(cwd: string, count: number): void {
    const next = new Map<string, number>(this.moreShown);
    if (count === 0) {
      next.delete(cwd);
    } else {
      next.set(cwd, (next.get(cwd) ?? 0) + ListMetrics.morePage);
    }
    this.moreShown = next;
  }

  /** Pull-to-refresh: probes or reconnects a paired computer, else resyncs the current session list */
  private triggerRefresh(): void {
    if (this.refreshing) {
      return;
    }
    this.refreshing = true;
    const done = (): void => {
      this.refreshing = false;
    };
    const pairing = this.model.pairing;
    if (this.model.paired && pairing !== undefined) {
      pairing.refresh(() => this.model.resyncSessions()).then(done).catch(done);
    } else {
      if (this.model.connection === Connection.Closed) {
        this.model.reconnect();
        setTimeout(done, 300);
      } else {
        this.model.resyncSessions().then(done).catch(done);
      }
    }
  }

  // The page

  build() {
    Column() {
      this.bar()
      ConnectionBanner({ model: this.model, onRetry: () => this.model.reconnect() })
      if (this.sidebar) {
        this.findBar()
      }
      // The list runs under the bottom bar (the sidebar's foot), whose fade lets the rows go out rather than cut them
      Stack({ alignContent: Alignment.Bottom }) {
        if (this.model.connection === Connection.Connecting && this.model.summaries.length === 0) {
          // The engine's first list is on its way: its state takes the page, so the list giving way moves nothing
          Column({ space: Metrics.gap }) {
            Lucide({ name: 'laptop', tint: $r('app.color.fg2'), extent: Metrics.barCtl })
            Row({ space: Metrics.s2 }) {
              LoadingProgress().color($r('app.color.fg3')).width(Metrics.iconCtl).height(Metrics.iconCtl)
              Text(t('connections.state.connecting')).fontSize(Type.text2).fontColor($r('app.color.fg2'))
            }
          }
          .id('list.connecting')
          .justifyContent(FlexAlign.Center)
          .padding({ bottom: ListMetrics.footH })
          .height('100%')
          .width('100%')
        } else {
          Refresh({ refreshing: this.refreshing }) {
            List({ scroller: this.listScroller }) {
              LazyForEach(this.entrySource, (e: ListEntry) => {
                if (e.kind === 'row' && e.session !== undefined) {
                  ListItem() {
                    SessionRowItem({
                      model: this.model,
                      session: e.session,
                      place: e.place,
                      time: e.time,
                      snippet: e.snippet,
                      terms: e.terms, exact: e.exact,
                      divider: e.divider,
                      nested: e.nested,
                      branch: e.branch,
                      branchRoot: e.branchRoot,
                      onToggleBranch: (rootId: string) => this.toggleBranchFold(rootId),
                      active: this.sidebar && e.session.id === this.openId,
                      onOpen: (id: string) => {
                        this.model.branches.target = e.hitRound === undefined ? undefined : { id: id, turn: e.hitRound };
                        this.onOpen(id);
                      }
                    })
                  }
                  .swipeAction({
                    start: { builder: () => { this.swipeButton(e.session, false); } },
                    end: { builder: () => { this.swipeButton(e.session, true); } },
                    edgeEffect: SwipeEdgeEffect.Spring
                  })
                } else {
                  ListItem() {
                    this.entry(e)
                  }
                }
              }, (e: ListEntry) => e.key)
            }
            .id('list.sessions')
            .enabled(!this.holding)
            .cachedCount(8)
            .scrollBar(BarState.Off)
            .edgeEffect(EdgeEffect.Spring, { alwaysEnabled: true })
            .contentEndOffset((this.sidebar ? ListMetrics.footH : this.findHeight) + Metrics.msgGap)
            .onDidScroll(() => {
              const moved = this.listScroller.currentOffset().yOffset > 0;
              if (moved !== this.scrolled) {
                this.scrolled = moved;
              }
            })
            .height('100%')
            .width('100%')
          }
          .onRefreshing(() => this.triggerRefresh())
          .height('100%')
          .width('100%')
          // Rows leave under the bar through a fade, not a cut
          Column()
            .width('100%')
            .height(ListMetrics.topFadeTail)
            .linearGradient(topFade())
            .opacity(this.scrolled ? 1 : 0)
            .animation({ duration: ListMetrics.topFadeMs })
            .hitTestBehavior(HitTestMode.None)
            .position({ x: 0, y: 0 })
        }
        if (this.sidebar) {
          // Fade to solid above the controls so a row never peeks through the gap between them.
          Column()
            .width('100%')
            .height(SIDEBAR_FADE_HEIGHT)
            .linearGradient(footFade(ListMetrics.topFadeTail / SIDEBAR_FADE_HEIGHT))
            .hitTestBehavior(HitTestMode.None)
          SidebarFoot({ model: this.model, onSettings: this.onSettings, onComputers: this.onComputers })
        } else {
          Column() {
            this.findBar()
          }
          .width('100%')
          .linearGradient(footFade())
        }
      }
      .layoutWeight(1)
      .width('100%')
    }
    .backgroundColor($r('app.color.bg0'))
    .height('100%')
    .width('100%')
  }

  /** The grouping filter and its menu */
  @Builder
  filterButton() {
    GlassButton({ icon: 'listFilter', tag: 'list.view', onTap: () => { this.viewMenu = true; } })
      .bindMenu(this.viewMenu, this.viewMenuCard(), menuOptions(() => { this.viewMenu = false; }, Placement.BottomLeft))
  }

  /**
   * The bar: the grouping filter at the start, the title centred, settings at the end; in the sidebar no title, and
   * the end hides the sidebar instead (Navigation's split has no toggle of its own once its title bar is off; iOS has
   * the system's toggle there), settings standing in the foot
   */
  @Builder
  bar() {
    Stack() {
      // The sidebar shows no title, as iOS keeps it off there
      if (!this.sidebar && this.model.paired) {
        // A paired computer's name, which opens the computers page (apps/ios ComputerMenu)
        Row() {
          PairBar({ title: this.model.pairing?.selected?.name ?? '', menu: true, onTitle: () => this.onComputers() })
        }
        .justifyContent(FlexAlign.Center)
        // A long name stops short of the buttons at both ends instead of running under them. The room is what the
        // title's content gets, its own padding coming on top: that much more is held back here
        .padding({ left: Metrics.pad + Metrics.barCtl + Metrics.s2 * 2, right: Metrics.pad + Metrics.barCtl + Metrics.s2 * 2 })
        .width('100%')
      } else if (!this.sidebar) {
        Text(t('mobile.home'))
          .fontSize(Type.barTitle)
          .fontWeight(FontWeight.Bold)
          .fontColor($r('app.color.fg_strong'))
      }
      Row({ space: Metrics.s2 }) {
        if (this.showsFilter()) {
          this.filterButton()
        }
        Blank()
        if (this.sidebar) {
          GlassButton({ icon: 'panelLeft', tag: 'split.hide', onTap: () => this.onHide() })
        } else {
          GlassButton({ icon: 'settings', tag: 'list.settings', onTap: () => this.onSettings() })
        }
      }
      .width('100%')
      .padding({ left: Metrics.pad, right: Metrics.pad })
    }
    .height(Metrics.barCtl + Metrics.gap)
    .width('100%')
  }

  /** The list's grouping filter: the grouping ticked, where pins sit by project, archived, mark all read */
  @Builder
  viewMenuCard() {
    MenuCard() {
      MenuCaption({ title: t('session.view.group') })
      MenuRow({ text: t('mobile.view.time'), checked: this.model.lists.view === 'time', icon: 'clock', tag: 'view.time', onTap: () => this.pickView('time') })
      MenuRow({ text: t('mobile.view.project'), checked: this.model.lists.view === 'project', icon: 'folder', tag: 'view.project', onTap: () => this.pickView('project') })
      MenuRow({ text: t('mobile.view.agent'), checked: this.model.lists.view === 'agent', icon: 'bot', tag: 'view.agent', onTap: () => this.pickView('agent') })
      MenuRow({ text: t('mobile.view.none'), checked: this.model.lists.view === 'none', icon: 'list', tag: 'view.none', onTap: () => this.pickView('none') })
      if (this.model.lists.view === 'project') {
        MenuGap()
        MenuCaption({ title: t('session.view.pinned') })
        MenuRow({
          text: t('session.view.pinned.top'), checked: this.model.lists.pinPlace === 'top', icon: 'pin', tag: 'view.pin.top',
          onTap: () => { this.model.lists.pickPinPlace('top'); this.viewMenu = false; }
        })
        MenuRow({
          text: t('session.view.pinned.project'), checked: this.model.lists.pinPlace === 'project', icon: 'folder', tag: 'view.pin.project',
          onTap: () => { this.model.lists.pickPinPlace('project'); this.viewMenu = false; }
        })
        if (!this.archivedOnly) {
          MenuGap()
          MenuRow({
            text: t('session.section.newEllipsis'), checked: false, icon: 'plus', tag: 'view.newSection',
            onTap: () => { this.viewMenu = false; this.promptCreateSection(undefined); }
          })
        }
      }
      MenuGap()
      MenuRow({
        text: t('session.view.status.archived'), checked: this.archivedOnly, icon: 'archive', tag: 'view.archived',
        onTap: () => { this.archivedOnly = !this.archivedOnly; this.viewMenu = false; }
      })
      if (this.model.hasUnread) {
        MenuRow({
          text: t('session.view.markAllRead'), checked: false, icon: 'mailCheck', tag: 'view.markAllRead',
          onTap: () => { this.model.lists.markAllRead(); this.viewMenu = false; }
        })
      }
    }
  }

  pickView(view: string): void {
    this.model.lists.pickView(view);
    this.viewMenu = false;
  }

  promptCreateSection(project: string | undefined): void {
    const ui = this.getUIContext();
    const lists = this.model.lists;
    const args = new PromptArgs();
    args.title = t('session.section.new');
    args.placeholder = t('session.section.untitled');
    args.allowBlank = true;
    args.onSave = (text: string) => lists.createSection(text, project);
    openTextPrompt(ui, args);
  }

  @Builder
  entry(e: ListEntry) {
    if (e.kind === 'sectionHeader') {
      SectionCaptionHeader({
        model: this.model,
        sectionId: e.sectionId,
        label: e.text,
        open: e.open,
        canMoveUp: e.canMoveUp,
        canMoveDown: e.canMoveDown
      })
    } else if (e.kind === 'sectionEmpty') {
      Text(e.text)
        .fontSize(Type.text3)
        .fontColor($r('app.color.fg3'))
        .padding({ left: Metrics.pad, right: Metrics.pad })
        .constraintSize({ minHeight: ListMetrics.sheetRow })
        .width('100%')
    } else if (e.kind === 'caption') {
      Text(e.text)
        .fontSize(Type.text3)
        .fontWeight(FontWeight.Medium)
        .fontColor($r('app.color.fg3'))
        .padding({ left: Metrics.pad, right: Metrics.pad, bottom: Metrics.s1 })
        .constraintSize({ minHeight: ListMetrics.groupCaption })
        .align(Alignment.BottomStart)
        .width('100%')
    } else if (e.kind === 'pinRule') {
      // The end of a pinned run: the desktop's short faded rule
      Column()
        .height(Metrics.hairline)
        .width('100%')
        .margin({ top: Metrics.s1, bottom: Metrics.s1 })
        .linearGradient({
          angle: 90,
          colors: [[$r('app.color.bg0'), 0], [$r('app.color.line_strong'), 0.5], [$r('app.color.bg0'), 1]]
        })
        .padding({ left: Metrics.pad, right: Metrics.pad })
    } else if (e.kind === 'project') {
      ProjectHeader({
        model: this.model, cwd: e.cwd, title: e.text, open: e.open, first: e.first, mark: e.mark,
        onNew: (cwd: string) => this.onNew(cwd),
        onEdit: (cwd: string) => this.onEditProject(cwd),
        onToggle: () => {
          // Reopening starts at the latest few, as on desktop.
          if (!e.open && this.moreShown.has(e.cwd)) {
            this.more(e.cwd, 0);
          }
          this.model.lists.toggleOpen(e.cwd);
        }
      })
    } else if (e.kind === 'more') {
      this.moreRow(e)
    } else if (e.kind === 'newChat') {
      Row({ space: Metrics.gap }) {
        Stack() {
          Lucide({ name: 'plus', tint: $r('app.color.fg3'), extent: Metrics.icon })
        }
        .width(Metrics.lead)
        .alignContent(Alignment.Start)
        Text(e.text).fontSize(Type.text2).fontColor($r('app.color.fg3')).layoutWeight(1)
      }
      .id('list.newChat')
      .constraintSize({ minHeight: ListMetrics.sheetRow })
      .padding({ left: Metrics.pad, right: Metrics.pad })
      .width('100%')
      .onClick(() => this.onNew(''))
    } else if (e.kind === 'empty') {
      Text(e.text)
        .id('list.empty')
        .fontSize(Type.text2)
        .fontColor($r('app.color.fg3'))
        .textAlign(TextAlign.Center)
        .constraintSize({ minHeight: ListMetrics.sheetRow })
        .width('100%')
    }
  }

  /**
   * SessionListSections.tsx MoreRow, under an open project's latest few: how many the rest holds, the agents among them
   * and the most urgent state inside; with all of them out it reads "show less", the chevron turned over
   */
  @Builder
  moreRow(e: ListEntry) {
    Row() {
      if (e.branch !== undefined) {
        ForkBranchGuide({
          line: e.branch,
          nested: e.nested,
          onFold: (rootId: string) => this.toggleBranchFold(rootId)
        })
      }
      Row({ space: Metrics.gap }) {
        Stack() {
          Lucide({ name: 'chevronDown', tint: $r('app.color.fg3'), extent: ListMetrics.chevron })
            .rotate({ angle: (e.moreSummary?.count ?? 0) === 0 ? 180 : 0 })
        }
        .width(Metrics.rowMark)
        .margin({ right: Metrics.lead - Metrics.rowMark })
        Text((e.moreSummary?.count ?? 0) === 0 ? t('session.showLess') :
          t('session.showMore', new Map<string, string>([['n', `${e.moreSummary?.count ?? 0}`]])))
          .fontSize(Type.text2)
          .fontColor($r('app.color.fg3'))
          .maxLines(1)
        if ((e.moreSummary?.count ?? 0) > 0) {
          Row({ space: Metrics.s1 }) {
            ForEach(e.moreSummary?.agents ?? [], (a: string) => {
              AgentMark({ agent: a, name: this.model.agentName(a), tint: $r('app.color.fg2'), extent: ListMetrics.moreMark })
            }, (a: string) => a)
          }
        }
        Blank()
        if (e.moreSummary?.mark !== undefined) {
          Row({ space: Metrics.s2 }) {
            StateMark({ state: e.moreSummary.mark.state, unread: e.moreSummary.mark.unread, motion: this.model.motion })
            Stack({ alignContent: Alignment.End }) {
              Text(sessionTimeSample(currentLocale(), true))
                .fontSize(Type.text3).fontFeature('"tnum" on').maxLines(1).visibility(Visibility.Hidden)
              Text(sessionTimeSample(currentLocale(), false))
                .fontSize(Type.text3).fontFeature('"tnum" on').maxLines(1).visibility(Visibility.Hidden)
            }
          }
        }
      }
      .constraintSize({ minHeight: ListMetrics.sheetRow })
      .padding({
        left: e.branch !== undefined ? 0 : Metrics.pad + (e.nested ? ListMetrics.nest : 0),
        right: Metrics.pad
      })
      .layoutWeight(1)
      .onClick(() => this.more(e.cwd, e.moreSummary?.count ?? 0))
    }
    .id(`more:${e.cwd}`)
    .width('100%')
  }

  /** A swipe reveals the button; only its tap changes the session. */
  @Builder
  swipeButton(session: SessionSummary | undefined, remove: boolean) {
    if (session !== undefined) {
      Row() {
        Text(t(remove ? 'common.delete' : session.pinned === true ? 'common.unpin' : 'common.pin'))
          .fontSize(Type.text2)
          .fontWeight(FontWeight.Medium)
          .fontColor(remove ? Color.White : $r('app.color.btn1_fg'))
          .maxLines(1)
      }
      .id(`session.${remove ? 'delete' : 'pin'}:${session.id}`)
      .justifyContent(FlexAlign.Center)
      .width(ListMetrics.swipeAction)
      .height('100%')
      .padding({ top: Metrics.s2, bottom: Metrics.s2 })
      .margin({ left: remove ? Metrics.s2 : Metrics.pad, right: remove ? Metrics.pad : Metrics.s2 })
      .borderRadius(ListMetrics.sheetRow / 2)
      .backgroundColor(remove ? $r('app.color.swipe_delete') : $r('app.color.btn1_bg'))
      .onClick(() => {
        this.listScroller.closeAllSwipeActions();
        if (remove) {
          this.model.lists.delete(session.id);
        } else {
          this.model.lists.pin(session.id);
        }
      })
    }
  }

  @Builder
  findBar() {
    SessionFindBar({
      model: this.model, sidebar: this.sidebar, advanced: this.advanced, query: this.query, filters: this.request.find,
      onTyped: (value: string) => this.typed(value), onChoice: (filters: SessionFindOptions) => this.choose(filters),
      onClose: () => {
        this.query = '';
        this.choose({});
      },
      onNew: () => this.onNew(this.model.lists.projects()[0])
    })
      .constraintSize({ maxWidth: Metrics.contentW })
      .width('100%')
      .onAreaChange((_: Area, area: Area) => {
        if (!this.sidebar) this.findHeight = Number(area.height);
      })
  }
}

/** Settings and the followed computer at the bottom of a wide window's session list. */
@ComponentV2
struct SidebarFoot {
  @Require @Param model: AppModel;
  @Event onSettings: () => void = () => {};
  @Event onComputers: () => void = () => {};

  /** A paired computer or the engine by address; the demo has neither. */
  @Computed
  get computerName(): string | undefined {
    if (this.model.paired) return this.model.pairing?.selected?.name;
    return this.model.engineAddress.length > 0 ? this.model.engineAddress : undefined;
  }

  build() {
    Row({ space: Metrics.gap }) {
      Stack() {
        GlassButton({ icon: 'settings', tag: 'sidebar.settings', onTap: this.onSettings })
      }
      .footPlate()
      if (this.computerName !== undefined) {
        Stack() {
          Row({ space: ListMetrics.s1_5 }) {
            Lucide({ name: 'laptop', tint: $r('app.color.fg2'), extent: Metrics.icon })
            Text(this.computerName)
              .fontSize(Type.text2)
              .fontColor($r('app.color.fg1'))
              .maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
              .layoutWeight(1)
            Circle()
              .width(ListMetrics.footDot)
              .height(ListMetrics.footDot)
              .fill(this.model.connection === Connection.Live ? $r('app.color.ok') : $r('app.color.fg3'))
          }
          .id('sidebar.engine')
          .padding({ left: Metrics.pad, right: Metrics.pad })
          .width('100%')
          .height(Metrics.barCtl)
          .borderRadius(Metrics.barCtl / 2)
          .attributeModifier(GLASS_PILL)
          .onClick(() => this.model.paired ? this.onComputers() : this.onSettings())
        }
        .layoutWeight(1)
        .footPlate()
      }
    }
    .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s2, bottom: Metrics.s2 })
    .width('100%')
  }
}

// System glass can be clear over a flat page and owns its node's fill and border. Back it on a separate
// layer so the circle and capsule remain visible. The fallback already draws both on the control itself.
@Extend(Stack)
function footPlate() {
  .borderRadius(Metrics.barCtl / 2)
  .backgroundColor(systemGlass() ? $r('app.color.glass_bg') : Color.Transparent)
  .outline(systemGlass() ? {
    width: Metrics.hairline, color: $r('app.color.glass_line'), radius: Metrics.barCtl / 2 + Metrics.hairline
  } : undefined)
}

/** The iOS FootFade curve: half strength two fifths of the way to solid. */
function footFade(solidAt: number = 0.5): LinearGradientOptions {
  return {
    direction: GradientDirection.Bottom,
    colors: [[$r('app.color.bg0_clear'), 0], [$r('app.color.bg0_half'), solidAt * 0.4], [$r('app.color.bg0'), solidAt], [$r('app.color.bg0'), 1]]
  };
}
