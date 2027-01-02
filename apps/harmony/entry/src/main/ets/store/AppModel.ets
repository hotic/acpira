import {
  AccountInfo, AgentInfo, applySessionsPatch, Attachment, ComposerHostMsg,
  defaultSettings, HostMsg, InitState, ListHostMsg, SessionCategories, SessionEarlierMsg, SessionPatchMsg,
  SessionsPatchMsg, SessionSummary, sessionUpdateId, SessionView, SettingsView, Turn, UsageView, validSessionView, viewWithTurns
} from '../wire/Wire';
import { Branches } from './Branches';
import { ChatImages } from './ChatImages';
import { sampleUsageView } from '../logic/UsageStats';
import { needsTakeOver } from '../logic/RunLocation';
import { EngineClient, EngineTransport, replayable, ResyncWaiters, WebviewMsg } from '../wire/EngineClient';
import { EarlierRequests, SessionViews } from '../wire/SessionViews';
import { demoAccounts, demoAgents, demoNow, demoSessions, demoView } from './Demo';
import { common, ConfigurationConstant } from '@kit.AbilityKit';
import { ListHost, SessionLists } from './SessionLists';
import { loadDisplayPrefs, PrefKey, prefs } from './Prefs';
import { offlineModels } from './OfflineModels';
import { tinyVoice } from '../remote/TinyVoice';
import { resolveTextSize, setTextSize } from '../design/Tokens';
import { setLocale, t } from './L10n';
import { arrangeAgents, isUnread, newestSummaries } from './SessionLogic';
import { ChatActions, ChatActionsHost } from './ChatActions';
import { ComposerHost, ComposerState } from './ComposerState';
import { PairingModel } from './PairingModel';
import { ThreadContext } from './Thread';
import { PairingService } from '../remote/PairingService';
import { PairedTransport } from '../remote/PairedTransport';
import { PairedComputer } from '../remote/Stores';

// The app's state (apps/ios Store/AppModel.swift, apps/android store/AppModel.kt): the engine's list and the chat on
// screen, kept from the wire's pushes. Without an engine the demo fills it, as the other apps' fixtures do.

export enum Connection {
  Demo,
  Connecting,
  Live,
  Closed
}

@ObservedV2
export class AppModel implements ListHost, ChatActionsHost, ComposerHost {
  /** What the open chat's cards and docks do, and what its composer and the new-session page's hold */
  readonly images: ChatImages = new ChatImages(this);
  readonly chat: ChatActions = new ChatActions(this);
  readonly branches: Branches = new Branches(this);
  readonly composer: ComposerState = new ComposerState(this);
  @Trace connection: Connection = Connection.Demo;
  @Trace agents: AgentInfo[] = [];
  /** Every stored login the engine lists, across agents (the `accounts` push) */
  @Trace accounts: AccountInfo[] = [];
  @Trace summaries: SessionSummary[] = [];
  /** Asked by the alert card's Continue in a new session action */
  @Trace newSessionAsked: number = 0;
  /** The chat on screen, as the engine last pushed it */
  @Trace view: SessionView | undefined = undefined;
  /** The session the chat page shows; its view may still be on its way */
  @Trace openId: string | undefined = undefined;
  /** Why the session the chat page waits for never showed (`sessionUnavailable`); a retry or its view clears it */
  @Trace unavailable: string | undefined = undefined;
  private readonly sessionViews: SessionViews = new SessionViews();
  private readonly earlierRequests: EarlierRequests = new EarlierRequests();
  /** Whole views taken from the engine (`session`): by it the thread tells a fresh window from one patched or grown */
  windows: number = 0;
  /** What the chat's rows read from the view beyond their own turn; the chat page keeps it in step with `view` */
  readonly thread: ThreadContext = new ThreadContext();
  @Trace toast: string | undefined = undefined;
  @Trace home: string = '';

  /** A prompt to start a session with once the engine's first list lands (a development run's DEV_PROMPT) */
  startOnConnect: string | undefined = undefined;
  private client: EngineClient | undefined = undefined;
  private activeTransport: EngineTransport | undefined = undefined;
  private readonly resyncWaiters: ResyncWaiters = new ResyncWaiters();
  /** The list exactly as the engine sent it, and its revision: what the next `sessionsPatch` applies to */
  private engineSummaries: SessionSummary[] = [];
  private engineListRev: number | undefined = 0;
  /** A new session's first prompt, sent once the engine shows the session it made; `awaitingFork` waits on a fork */
  private awaiting: string | undefined = undefined;
  private awaitingFrom: string | undefined = undefined;
  private awaitingFork: boolean = false;
  /**
   * Session actions for a paired computer held until its wire's init: those posted while no wire was synced and those
   * the lost wire may not have delivered (`reopen` sends them)
   */
  private replay: WebviewMsg[] = [];
  /** The app is in the background: the chat on screen is not watched (no unread mark would show for it) */
  @Trace away: boolean = false;
  private demoSeq: number = 0;
  /** The fixtures' "now" while the demo shows: their timestamps are written relative to it */
  private demoClock: number | undefined = undefined;

  /** The demo list and chat, until an engine is given */
  demo(): void {
    this.connection = Connection.Demo;
    this.sessionViews.reset(undefined);
    this.earlierRequests.clear();
    this.agents = demoAgents();
    this.accounts = demoAccounts();
    this.summaries = demoSessions();
    this.home = '/Users/demo';
    this.demoClock = demoNow();
    this.listDemo();
    this.composer.forgetNewSessionState();
  }

  /** The time rows are dated against */
  now(): number {
    return this.connection === Connection.Demo ? (this.demoClock ?? Date.now()) : Date.now();
  }

  /** Dials the development engine `acpira --ws` at `address` (`host:port`) with its token */
  connect(address: string, token: string, language: string): void {
    this.images.reset();
    this.activeTransport = undefined;
    this.client?.stop();
    this.sessionViews.reset(undefined);
    // A lost wire's answer never comes: a new wire asks again
    this.composer.forgetControlRequests();
    this.connection = Connection.Connecting;
    const client = new EngineClient(address, token, language, {
      connected: (features: string[]) => {
        this.engineFeatures = features;
        this.connection = Connection.Live;
      },
      host: (message: HostMsg) => this.receive(message),
      closed: (reason: string | undefined) => {
        this.connection = Connection.Closed;
        this.composer.outgoing.clear();
        if (reason !== undefined) {
          this.toast = reason;
        }
      }
    });
    this.client = client;
    client.ready();
    client.start();
  }

  get live(): boolean {
    // A paired computer's lists stay live between its wires: the pairing model dials again
    return this.computer !== undefined || this.connection === Connection.Live || this.connection === Connection.Connecting;
  }

  /** Paired remote access: the computer whose engine the lists come from (its EndpointId) */
  @Trace computer: string | undefined = undefined;
  /** The current wire's init arrived: until then the pairing pages cover the list */
  @Trace synced: boolean = false;
  /** The paired computers, when the app follows them instead of an engine by address (or the demo) */
  @Trace pairing: PairingModel | undefined = undefined;

  /**
   * Turns paired remote access on when this build carries its library (scripts/build-net.sh): the followed computer is
   * dialed, or with none paired yet the demo shows until one is. False without the library (the Previewer, a build
   * without it) or a context
   */
  startPairing(): boolean {
    if (this.pairing !== undefined) {
      return true;
    }
    if (this.context === undefined || !PairingService.available()) {
      return false;
    }
    this.pairWith(new PairingModel(new PairingService(this.context)));
    return true;
  }

  /** Follows the paired computers: every wire the pairing model opens to the followed one feeds this model */
  pairWith(pairing: PairingModel): void {
    pairing.onConnection = (computer: PairedComputer, wire: PairedTransport) => {
      this.connectPaired(computer.id, wire, this.systemLanguage);
    };
    pairing.onEmpty = () => {
      // The last computer went: back to the demo, as before the first pairing
      this.images.reset();
      this.activeTransport = undefined;
      this.client?.stop();
      this.client = undefined;
      this.computer = undefined;
      this.view = undefined;
      this.openId = undefined;
      this.demo();
    };
    this.pairing = pairing;
    pairing.load();
    if (pairing.computers.length === 0) {
      this.demo();
    }
  }

  /** The list follows a paired computer (as opposed to an engine by address or the demo) */
  get paired(): boolean {
    return this.pairing !== undefined && this.pairing.computers.length > 0;
  }

  /**
   * Follows a paired computer's engine over `transport` (store/PairingModel.ets hands each new wire here). A wire to the
   * computer already on screen keeps the screens and selects the open chat again; another computer starts empty
   */
  connectPaired(computer: string, transport: EngineTransport, language: string): void {
    // Re-adopting the active transport must be a no-op so we never close a shared link or spawn a second client
    if (this.activeTransport === transport) return;
    this.images.reset(transport);
    this.activeTransport = transport;
    const previous = this.client;
    previous?.stop();
    this.resyncWaiters.settle(false);
    this.restorePendingStart();
    this.sessionViews.reset(undefined);
    const resumed = this.computer === computer;
    if (resumed) {
      // What the lost wire may not have delivered goes again once this one's init is in (the engine runs a stamped
      // action once)
      this.replay = this.replay.concat(previous?.unsent() ?? []);
    } else {
      this.agents = [];
      this.accounts = [];
      this.summaries = [];
      this.view = undefined;
      this.openId = undefined;
      this.takeList([]);
      this.replay = [];
      this.composer.forgetNewSessionState();
    }
    this.composer.forgetControlRequests();
    this.computer = computer;
    this.synced = false;
    this.connection = Connection.Connecting;
    const client: EngineClient = new EngineClient('', '', language, {
      connected: (features: string[]) => {
        if (this.client === client) {
          this.engineFeatures = features;
          this.connection = Connection.Live;
        }
      },
      host: (message: HostMsg) => {
        if (this.client === client) this.receive(message);
      },
      // The pairing model hears the end from the transport and dials again; the screens keep what they showed, and
      // session actions wait for the next wire's init
      closed: () => {
        if (this.client === client) {
          this.connection = Connection.Closed;
          this.synced = false;
          this.resyncWaiters.settle(false);
          this.restorePendingStart();
        }
      }
    }, transport);
    this.client = client;
    // The open chat is selected again once init is in (`reopen`): the engine refuses actions before it
    client.ready();
    client.start();
  }

  /** A paired computer's wire is down or not synced yet: session actions wait for its init */
  private get holding(): boolean {
    return this.computer !== undefined && !this.synced;
  }

  /**
   * After a paired wire's init (apps/android AppModel.kt `reopen`): its view starts on no session, so the chat on screen
   * is selected again (unless the app is away), then the held actions go out in order. The engine refuses an action for
   * a session its view does not show, so one for another session switches the view to it first and back after
   */
  private reopen(): void {
    const open = this.away ? undefined : this.openId;
    if (open !== undefined) {
      this.post({ type: 'selectSession', id: open });
    }
    const held = this.replay;
    this.replay = [];
    let shown = open;
    for (const action of held) {
      const target = action.sessionId;
      if (target !== undefined && target !== shown) {
        this.post({ type: 'selectSession', id: target });
        shown = target;
      }
      this.post(action);
    }
    if (open !== undefined && shown !== open) {
      this.post({ type: 'selectSession', id: open });
    } else if (open === undefined && shown !== undefined) {
      this.post({ type: 'deselectSession', id: shown });
    }
  }

  /** The app went to the background (true) or came back: the chat on screen stops or starts being watched */
  setAway(away: boolean): void {
    if (away === this.away) {
      return;
    }
    this.away = away;
    if (away) this.sessionViews.leave();
    const open = this.openId;
    if (open !== undefined && this.live && !this.holding) {
      this.post({ type: away ? 'deselectSession' : 'selectSession', id: open });
    }
  }

  @Computed
  get agentMap(): Map<string, AgentInfo> {
    const out = new Map<string, AgentInfo>();
    for (const a of this.agents) {
      out.set(a.id, a);
    }
    return out;
  }

  @Computed
  get summaryMap(): Map<string, SessionSummary> {
    const out = new Map<string, SessionSummary>();
    for (const s of this.summaries) {
      out.set(s.id, s);
    }
    return out;
  }

  /** Cached unread check across all sessions */
  @Computed
  get hasUnread(): boolean {
    for (const s of this.summaries) {
      if (isUnread(s)) {
        return true;
      }
    }
    return false;
  }

  /** Summaries sorted once newest-first with fast string comparison, cached until `summaries` changes */
  @Computed
  get sortedSummaries(): SessionSummary[] {
    return newestSummaries(this.summaries);
  }

  summary(id: string): SessionSummary | undefined {
    return this.summaryMap.get(id);
  }

  agentName(id: string): string {
    return this.agentMap.get(id)?.name ?? id;
  }

  /** The chat page opens on session `id` */
  open(id: string): void {
    this.awaitingFork = false;
    this.openId = id;
    // A new pick is a new try
    this.unavailable = undefined;
    if (this.live) {
      // Keep the carried view visible while a reconnecting wire waits for init instead of blanking to a spinner
      const preview = this.sessionViews.select(id, this.summary(id));
      if (preview !== undefined) {
        this.composer.outgoing.accept(preview);
        this.view = preview;
      } else if (!this.holding || this.view?.id !== id) this.view = undefined;
      if (!this.holding) this.post({ type: 'selectSession', id: id });
    } else {
      this.view = this.demoCache.get(id) ?? demoView(id, this.summary(id)?.title ?? '');
    }
  }

  /** The chat page closed: the engine stops pushing its view */
  close(): void {
    this.awaitingFork = false;
    const id = this.openId;
    this.openId = undefined;
    this.sessionViews.leave();
    this.view = undefined;
    if (id !== undefined && this.live && !this.holding) {
      this.post({ type: 'deselectSession', id: id });
    }
  }

  attachmentBytes(blob: string): Promise<Uint8Array> {
    return this.images.attachmentBytes(blob);
  }

  send(text: string, attachments: Attachment[] = []): void {
    const body = text.trim();
    const view = this.view;
    if ((body.length === 0 && attachments.length === 0) || view === undefined || needsTakeOver(view)) return;
    if (this.live) {
      this.post(this.composer.outgoing.send(view, body, attachments, this.composer.steering()));
      return;
    }
    // The demo answers in place
    const user: Turn = { role: 'user', text: body, attachments: attachments.length > 0 ? attachments : undefined };
    const agent: Turn = { role: 'agent', stop: 'end_turn', blocks: [{ type: 'text', markdown: 'Demo reply: the engine is not connected.' }] };
    const next = viewWithTurns(view, view.turns.concat([user, agent]));
    next.running = false;
    next.rev = (view.rev ?? 0) + 1;
    this.demoCache.set(next.id, next);
    this.view = next;
  }

  /** A new session in the newest session's folder; `text` goes as its first prompt */
  start(text: string): void {
    const cwd = this.summaries.length > 0 ? this.summaries[0].cwd : undefined;
    if (this.live) {
      this.awaiting = text.trim();
      this.awaitingFrom = this.openId ?? this.view?.id;
      this.openId = undefined;
      this.view = undefined;
      this.post({ type: 'newSession', cwd: cwd, chat: cwd === undefined ? true : undefined });
      return;
    }
    const id = `demo-new-${++this.demoSeq}`;
    const now = new Date().toISOString();
    const title = text.trim().slice(0, 40);
    this.summaries = [{ id: id, title: title, agent: 'claude', cwd: cwd ?? this.home, updatedAt: now } as SessionSummary]
      .concat(this.summaries);
    this.openId = id;
    this.view = { id: id, agent: 'claude', title: title, cwd: cwd ?? this.home, status: 'ready', running: false, rev: 0, turns: [] };
    this.send(text);
  }

  get loadingEarlier(): boolean {
    return this.earlierRequests.pending(this.view?.id);
  }

  /** Asks for the part ahead of the window, at most one pending request per session. */
  loadEarlier(): void {
    const view: SessionView | undefined = this.view;
    if (view?.earlier !== undefined && this.live && !this.holding && this.earlierRequests.ask(view.id)) {
      this.post({ type: 'loadEarlier', sessionId: view.id });
    }
  }

  showDemo(view: SessionView): void {
    this.view = view;
  }

  /** The chat waits on the fork the engine makes without clearing the current chat if the fork is refused */
  requestFork(id: string, turnIndex?: number, agent?: string, branch?: boolean, excerpt?: string): void {
    this.branches.prepareFork(id, turnIndex, excerpt);
    this.awaitingFork = true;
    this.awaitingFrom = this.openId ?? id;
    const msg: WebviewMsg = { type: 'forkSession', sessionId: id, turnIndex: turnIndex, agent: agent, branch: branch === true ? true : undefined };
    this.post(msg);
  }

  /** The demo's fork: first in the list, and opened in place of the chat it was cut from */
  openDemoFork(fork: SessionView, branchOf?: string, excerpt?: string): void {
    const summary: SessionSummary = { id: fork.id, title: fork.title, agent: fork.agent, cwd: fork.cwd, updatedAt: new Date().toISOString(), branchOf: branchOf };
    this.summaries = [summary].concat(this.summaries);
    this.openId = fork.id;
    this.view = fork;
    this.demoCache.set(fork.id, fork);
    if (excerpt !== undefined) this.composer.quote(excerpt);
    this.toast = t('mobile.forked');
  }

  post(message: WebviewMsg): void {
    // A paired computer's session actions wait for its wire's init (`reopen`), so a send during a redial is not lost
    if (this.holding && replayable(message)) {
      this.replay.push(message);
      return;
    }
    this.client?.post(message);
  }

  private receive(message: HostMsg): void {
    switch (message.type) {
      case 'sideChat': return this.branches.answered(message.requestId ?? '', message.error);
      case 'imageBlob': return this.images.receive(message);
      case 'projectFile': return this.chat.file.receive(message);
      case 'init': {
        const state = message.state;
        if (state === undefined) return;
        this.earlierRequests.clear();
        const active: SessionView | undefined = this.sessionViews.reset(
          state.active !== undefined && validSessionView(state.active) ? state.active : undefined);
        if (active !== undefined) {
          this.openId = active.id;
          this.composer.outgoing.accept(active);
          this.view = active;
        }
        this.agents = state.agents;
        this.accounts = state.accounts ?? [];
        this.home = state.home;
        this.takeList(state.sessions);
        this.takeInit(state);
        this.synced = true;
        if (this.activeTransport instanceof PairedTransport) this.pairing?.initialized(this.activeTransport);
        if (this.computer !== undefined) {
          this.reopen();
        } else if (active === undefined && this.openId !== undefined && !this.away) {
          this.post({ type: 'selectSession', id: this.openId });
        }
        if (this.startOnConnect !== undefined) {
          const prompt = this.startOnConnect;
          this.startOnConnect = undefined;
          this.start(prompt);
        }
        break;
      }
      case 'agents':
        this.agents = message.agents ?? [];
        break;
      case 'accounts':
        this.accounts = message.accounts ?? [];
        break;
      case 'sessions':
        this.takeList(message.sessions ?? []);
        break;
      case 'sessionsPatch': {
        const rev = this.engineListRev;
        if (rev === undefined) return;
        const patch = (message as Object as SessionsPatchMsg).patch;
        const list = applySessionsPatch(this.engineSummaries, rev, patch);
        if (list === undefined) {
          // A patch that does not fit the held list asks for the whole list, once
          this.engineListRev = undefined;
          this.post({ type: 'resyncSessions' });
          return;
        }
        this.engineSummaries = list;
        this.engineListRev = patch.rev;
        this.summaries = list;
        break;
      }
      case 'session': {
        const next: SessionView | undefined = message.session;
        if (next === undefined || !validSessionView(next)) {
          const id: string | undefined = sessionUpdateId(next) ?? this.openId;
          const present: boolean = id !== undefined && id === this.openId && !this.away;
          this.sessionViews.invalidate(id, present);
          if (present && id !== undefined && this.sessionViews.requestResync(id)) this.post({ type: 'resync' });
          break;
        }
        this.earlierRequests.settle(next.id);
        // A late push of the old session is not the new one made for the waiting prompt or fork.
        const forked: boolean = this.awaitingFork && this.branches.accepts(next) && next.id !== this.awaitingFrom && next.id !== this.openId;
        const prompt: string | undefined = this.openId === undefined && next.id !== this.awaitingFrom ? this.awaiting : undefined;
        const present: boolean = (next.id === this.openId && !this.away) || prompt !== undefined || forked;
        const view: SessionView = this.sessionViews.whole(next, present);
        this.composer.outgoing.accept(view);
        this.sessionViews.evict(message.evicted);
        if (!present) break;
        this.windows++;
        this.view = view;
        this.unavailable = undefined;
        if (forked) {
          this.awaitingFork = false;
          this.awaitingFrom = undefined;
          this.openId = view.id;
          this.branches.opened(view);
        } else if (prompt !== undefined) {
          this.awaiting = undefined;
          this.openId = view.id;
          const extras = this.composer.finishStart();
          this.composer.applyPicks(view.id, extras?.controls, view.controls);
          if (prompt.length > 0 || (extras?.attachments ?? []).length > 0) this.send(prompt, extras?.attachments ?? []);
        }
        break;
      }
      case 'noSession':
        if (this.openId !== undefined) this.composer.outgoing.clear(this.openId);
        this.sessionViews.leave();
        this.earlierRequests.clear();
        this.openId = undefined;
        this.view = undefined;
        this.unavailable = undefined;
        break;
      case 'sessionUnavailable':
        if (message.id === this.openId && this.view === undefined) {
          this.unavailable = message.reason ?? '';
        }
        break;
      case 'sessionPatch':
      case 'sessionEarlier': {
        const patch = (message as Object as SessionPatchMsg).patch;
        const chunk = (message as Object as SessionEarlierMsg).chunk;
        const isPatch: boolean = message.type === 'sessionPatch';
        const id: string | undefined = sessionUpdateId(isPatch ? patch : chunk) ?? this.openId;
        const present: boolean = id !== undefined && id === this.openId && !this.away;
        if (!isPatch && id !== undefined) this.earlierRequests.settle(id);
        const next: SessionView | string | undefined = isPatch ? this.sessionViews.patch(patch, present) :
          this.sessionViews.earlier(chunk, present);
        if (isPatch) this.sessionViews.evict(message.evicted);
        if (next === undefined) {
          if (present && id !== undefined && this.sessionViews.requestResync(id)) this.post({ type: 'resync' });
        } else if (typeof next !== 'string') {
          this.composer.outgoing.accept(next);
          this.view = next;
          this.unavailable = undefined;
        }
        break;
      }
      case 'usage':
        if (message.view !== undefined) {
          this.usageView = message.view;
        }
        break;
      case 'toast':
        this.toast = message.text;
        break;
      default:
        this.receiveList(message as Object as ListHostMsg);
        this.composer.receive(message as Object as ComposerHostMsg);
        break;
    }
  }

  // Session list, settings, prefs (list agent): the list's state and actions (store/SessionLists.ets), the engine's
  // settings the phone edits (apps/ios AppModel+Settings.swift), the phone's own look, and the engine it follows

  /** The engine's settings, shared with the computer; the demo keeps them here */
  @Trace settings: SettingsView = defaultSettings();
  /** Where chats' folders live (InitState.chats): a session directly inside is a chat, not a project */
  @Trace chatRoot: string | undefined = undefined;
  /** Engine capability flags from helloOk.features (empty in demo and on older engines) */
  @Trace engineFeatures: string[] = [];
  /** Usage statistics across every session (Settings → Usage), undefined until loaded */
  @Trace usageView: UsageView | undefined = undefined;

  /** The engine answers `suggestSessionTitle`: the rename prompt offers its wand (the demo always does) */
  get suggestsTitles(): boolean {
    return !this.live || this.engineFeatures.includes('suggestTitle');
  }

  get supportsUsage(): boolean {
    return !this.live || this.engineFeatures.includes('usage');
  }

  /** Asks the engine for a fresh usage view, or builds the deterministic demo year when offline */
  loadUsage(): void {
    if (this.live) {
      if (this.supportsUsage) {
        this.post({ type: 'usage' });
      }
    } else if (this.usageView === undefined) {
      this.usageView = sampleUsageView(this.now(), this.chatRoot);
    }
  }
  /** The project order every project shell on the machine shares */
  @Trace projectOrder: string[] = [];
  /** Folders added by hand, the latest first */
  @Trace addedProjects: string[] = [];
  /** The phone's own look: system | light | dark, auto | a dictionary id, motion on or off */
  @Trace theme: string = 'system';
  @Trace language: string = 'auto';
  @Trace textSize: string = 'default';
  @Trace motion: boolean = true;
  /** `host:port` of the engine followed, empty for the demo */
  @Trace engineAddress: string = '';
  private engineToken: string = '';
  /** The session list's state and the session actions */
  lists: SessionLists = new SessionLists(this);
  private context: common.Context | undefined = undefined;
  private systemLanguage: string = 'en';
  private demoCache: Map<string, SessionView> = new Map<string, SessionView>();

  /** The app's context and the system language, once the root page appears: prefs load and apply */
  attach(context: common.Context | undefined, systemLanguage: string): void {
    this.context = context;
    this.systemLanguage = systemLanguage;
    if (context !== undefined) {
      prefs.open(context);
    }
    this.theme = prefs.string(PrefKey.theme, 'system');
    this.language = prefs.string(PrefKey.locale, 'auto');
    this.textSize = resolveTextSize(prefs.string(PrefKey.textSize, 'default'));
    this.motion = prefs.bool(PrefKey.motion, true);
    loadDisplayPrefs();
    offlineModels.load(context !== undefined ? tinyVoice(context) : undefined);
    this.lists.restore();
    setLocale(this.language, systemLanguage);
    setTextSize(this.textSize);
    this.applyTheme();
  }

  appContext(): common.Context | undefined {
    return this.context;
  }

  pickTheme(id: string): void {
    this.theme = id;
    prefs.set(PrefKey.theme, id);
    this.applyTheme();
  }

  /** Switches the table first, so the screens rebuilt under the new language read it */
  pickLanguage(id: string): void {
    setLocale(id, this.systemLanguage);
    prefs.set(PrefKey.locale, id);
    this.language = id;
  }

  /** Updates the active type scale first, so the rebuilt pages read the new sizes */
  pickTextSize(id: string): void {
    const picked = resolveTextSize(id);
    setTextSize(picked);
    prefs.set(PrefKey.textSize, picked);
    this.textSize = picked;
  }

  pickMotion(on: boolean): void {
    this.motion = on;
    prefs.set(PrefKey.motion, on);
  }

  private applyTheme(): void {
    const mode = this.theme === 'dark' ? ConfigurationConstant.ColorMode.COLOR_MODE_DARK :
      this.theme === 'light' ? ConfigurationConstant.ColorMode.COLOR_MODE_LIGHT : ConfigurationConstant.ColorMode.COLOR_MODE_NOT_SET;
    try {
      this.context?.getApplicationContext().setColorMode(mode);
    } catch (e) {
      // The Previewer runs no application: its colour mode comes from the launch
    }
  }

  /** Follows the engine at `host:port` with its token; `keep` stores it for the next launch */
  follow(address: string, token: string, keep: boolean): void {
    if (keep) {
      prefs.set(PrefKey.engine, `${address}:${token}`);
    }
    // The engine by address takes over from paired computers (forgetEngine hands back to them)
    if (this.pairing !== undefined) {
      this.pairing.stop();
      this.pairing = undefined;
      this.computer = undefined;
    }
    if (address !== this.engineAddress || token !== this.engineToken) {
      this.composer.forgetNewSessionState();
    }
    this.engineAddress = address;
    this.engineToken = token;
    this.connect(address, token, this.systemLanguage);
  }

  /** The engine followed, dialled again after its wire ended */
  reconnect(): void {
    if (this.engineAddress.length > 0 && this.connection === Connection.Closed) {
      this.connect(this.engineAddress, this.engineToken, this.systemLanguage);
    }
  }

  /** The stored engine (`host:port:token`), or undefined */
  storedEngine(): string | undefined {
    const engine = prefs.string(PrefKey.engine, '');
    return engine.split(':').length === 3 ? engine : undefined;
  }

  /** Stops following the engine: the demo shows again */
  forgetEngine(): void {
    prefs.remove(PrefKey.engine);
    this.client?.stop();
    this.client = undefined;
    this.engineAddress = '';
    this.view = undefined;
    this.openId = undefined;
    this.demo();
    // Paired computers take over from the engine by address
    this.startPairing();
  }

  /** Sends an action when an engine is followed; false for the demo, which then applies it itself */
  postLive(message: WebviewMsg): boolean {
    if (!this.live) {
      return false;
    }
    this.post(message);
    return true;
  }

  /** A toast with nothing to undo */
  showToast(text: string): void {
    this.lists.toast(text);
  }

  isChat(cwd: string): boolean {
    const root = this.chatRoot;
    if (root === undefined) {
      return false;
    }
    return cwd.startsWith(`${root}/`) && !cwd.substring(root.length + 1).includes('/');
  }

  /** The place a row names: its project, or the chats */
  placeName(cwd: string): string {
    return this.isChat(cwd) ? t('session.group.chats') : this.lists.projectTitle(cwd);
  }

  /** Agents a new session can start on, in the user's order */
  startable(): AgentInfo[] {
    const order = this.settings.agentOrder;
    const rank = (id: string): number => {
      const at = order.indexOf(id);
      return at < 0 ? Number.MAX_SAFE_INTEGER : at;
    };
    return this.agents.filter((a: AgentInfo) => a.disabled !== true && !this.settings.disabledAgents.includes(a.id) && a.available !== false)
      .sort((a: AgentInfo, b: AgentInfo) => rank(a.id) - rank(b.id));
  }

  heldView(id: string): SessionView | undefined {
    if (this.view?.id === id) return this.view;
    if (this.live) return undefined;
    const s = this.summary(id);
    return s === undefined ? undefined : this.demoViewOf(s);
  }

  demoViews(): SessionView[] {
    return this.summaries.map((s: SessionSummary) => this.demoViewOf(s));
  }

  private demoViewOf(s: SessionSummary): SessionView {
    const hit = this.demoCache.get(s.id);
    if (hit !== undefined) return hit;
    const v = demoView(s.id, s.title);
    const view: SessionView = {
      id: s.id, agent: s.agent, title: s.title, cwd: s.cwd, status: v.status, running: false, rev: v.rev, turns: v.turns
    };
    this.demoCache.set(s.id, view);
    return view;
  }

  /** A folder picked by hand: first in the folder menus, and registered with the engine */
  addProject(cwd: string): void {
    const folder = cwd.trim();
    if (folder.length === 0 || this.lists.projectOf(folder) !== folder) {
      return;
    }
    this.addedProjects = [folder].concat(this.addedProjects.filter((c: string) => c !== folder));
    if (!this.postLive({ type: 'categoryOp', op: 'addProject', cwd: folder }) && !this.projectOrder.includes(folder)) {
      this.projectOrder = this.projectOrder.concat([folder]);
    }
  }

  closeIf(id: string): void {
    if (this.openId === id) {
      this.close();
      this.view = undefined;
    }
  }

  /** A new session of `agent` in `cwd` (undefined: a chat); `text` goes as its first prompt */
  startIn(agent: string, cwd: string | undefined, text: string): void {
    if (this.live) {
      // Ignore double taps while a newSession request is already in flight
      if (this.awaiting !== undefined) return;
      if (this.connection === Connection.Closed) { this.composer.restoreFailedStart(text.trim()); return; }
      this.awaiting = text.trim();
      this.awaitingFrom = this.openId ?? this.view?.id;
      this.openId = undefined;
      this.view = undefined;
      this.post({ type: 'newSession', agent: agent, cwd: cwd, chat: cwd === undefined ? true : undefined, settings: this.composer.firstSettings() });
      return;
    }
    const extras = this.composer.finishStart();
    const id = `demo-new-${++this.demoSeq}`;
    const now = new Date(this.now()).toISOString();
    const title = text.trim().split('\n')[0].slice(0, 40);
    const folder = cwd ?? `${this.chatRoot ?? this.home}/chat-${this.demoSeq}`;
    const s: SessionSummary = { id: id, title: title, agent: agent, cwd: folder, updatedAt: now };
    this.summaries = [s].concat(this.summaries);
    this.openId = id;
    this.view = {
      id: id, agent: agent, title: title, cwd: folder, status: 'ready', running: false, rev: 0, turns: [],
      controls: extras?.controls ?? this.composer.controlsFor(agent)
    };
    this.send(text, extras?.attachments ?? []);
  }

  // Engine settings (settings.ts SettingKey): shown at once, confirmed by the engine's `settings` push

  private setSetting(next: SettingsView, key: string, value: Object): void {
    this.settings = next;
    if (key === 'agentOrder' || key === 'disabledAgents') {
      this.agents = arrangeAgents(this.agents, next);
    }
    this.postLive({ type: 'setSetting', key: key, value: value });
  }

  private withSettings(change: (s: SettingsView) => void): SettingsView {
    const s = this.settings;
    const next: SettingsView = {
      defaultAgent: s.defaultAgent, agentOrder: s.agentOrder, disabledAgents: s.disabledAgents, autoCompact: s.autoCompact,
      compactAtTokens: s.compactAtTokens, accountSwitch: s.accountSwitch, steerQueued: s.steerQueued,
      planAutoApprove: s.planAutoApprove, hiddenOptions: s.hiddenOptions, subagents: s.subagents,
      subagentGroups: s.subagentGroups, unavailableSubagents: s.unavailableSubagents, sideHandoffMode: s.sideHandoffMode, voiceWords: s.voiceWords
    };
    change(next);
    return next;
  }

  setDefaultAgent(id: string): void {
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.defaultAgent = id;
    }), 'defaultAgent', id);
  }

  /** Switches an agent on or off for new sessions; the last one on stays on */
  setAgentEnabled(id: string, on: boolean): void {
    const enabled = this.startable().map((a: AgentInfo) => a.id);
    if (!on && enabled.length === 1 && enabled[0] === id) {
      return;
    }
    const rest = this.settings.disabledAgents.filter((x: string) => x !== id);
    const list = on ? rest : rest.concat([id]);
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.disabledAgents = list;
    }), 'disabledAgents', list);
  }

  /** The listed agent at `from` moved to `to`; ids the list does not show keep their place after them */
  moveAgent(from: number, to: number): void {
    const ids = this.agents.map((a: AgentInfo) => a.id);
    if (from < 0 || to < 0 || from >= ids.length || to >= ids.length || from === to) {
      return;
    }
    const moved = ids.splice(from, 1);
    ids.splice(to, 0, moved[0]);
    const list = ids.concat(this.settings.agentOrder.filter((x: string) => !ids.includes(x)));
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.agentOrder = list;
    }), 'agentOrder', list);
  }

  setPlanAutoApprove(id: string, on: boolean): void {
    const rest = this.settings.planAutoApprove.filter((x: string) => x !== id);
    const list = on ? rest.concat([id]) : rest;
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.planAutoApprove = list;
    }), 'planAutoApprove', list);
  }

  setAccountSwitch(value: string): void {
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.accountSwitch = value;
    }), 'accountSwitch', value);
  }

  setSteerQueued(on: boolean): void {
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.steerQueued = on;
    }), 'steerQueued', on);
  }

  setAutoCompact(on: boolean): void {
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.autoCompact = on;
    }), 'autoCompact', on);
  }

  setCompactAt(tokens: number): void {
    this.setSetting(this.withSettings((s: SettingsView) => {
      s.compactAtTokens = tokens;
    }), 'compactAtTokens', tokens);
  }

  /** agentOrder.ts pickDefaultAgent: the configured default unless it is off or missing, then the first enabled one */
  defaultAgent(): string {
    const preferred = this.settings.defaultAgent;
    const own = this.agents.find((a: AgentInfo) => a.id === preferred);
    if (own === undefined || (own.disabled !== true && own.available !== false)) {
      return preferred;
    }
    const open = this.agents.filter((a: AgentInfo) => a.disabled !== true);
    const pick = open.find((a: AgentInfo) => a.available !== false) ?? (own.disabled === true && open.length > 0 ? open[0] : undefined);
    return pick?.id ?? preferred;
  }

  /** Only an explicit tap asks the engine to read a manual-only provider. */
  refreshQuota(agent: string, sessionId?: string, manual?: boolean): void {
    this.post({ type: 'refreshQuota', agent: agent, sessionId: sessionId, manual: manual });
  }

  private takeInit(state: InitState): void {
    this.chatRoot = state.chats;
    if (state.settings !== undefined) {
      this.settings = state.settings;
    }
    if (state.categories !== undefined) {
      this.takeCategories(state.categories);
    }
  }

  private takeCategories(c: SessionCategories): void {
    if (c.projects !== undefined) {
      this.projectOrder = c.projects;
    }
    this.lists.follow(c);
  }

  private receiveList(message: ListHostMsg): void {
    switch (message.type) {
      case 'categories':
        if (message.categories !== undefined) {
          this.takeCategories(message.categories);
        }
        break;
      case 'settings':
        if (message.settings !== undefined) {
          this.settings = message.settings;
        }
        break;
      default:
        this.lists.receive(message);
        break;
    }
  }

  /** The demo's extras, as the other apps dress it: one session with background work, chats, the default agent */
  private listDemo(): void {
    this.chatRoot = '/Users/dev/.acpira/chats';
    this.demoCache.clear();
    this.summaries = this.summaries.map((s: SessionSummary) => {
      if (s.title !== '上下文压缩') {
        return s;
      }
      const x: SessionSummary = {
        id: s.id, title: s.title, agent: s.agent, cwd: s.cwd, updatedAt: s.updatedAt, pinned: s.pinned, state: 'background'
      };
      return x;
    });
  }

  /** Pull-to-refresh list resync with bounded wait so zombie wires trigger a fresh dial */
  resyncSessions(withinMs: number = 3000): Promise<boolean> {
    if (!this.live || this.connection === Connection.Closed) return Promise.resolve(false);
    const waiting = this.resyncWaiters.wait(withinMs);
    this.postLive({ type: 'resyncSessions' });
    return waiting;
  }

  private restorePendingStart(): void {
    if (this.awaiting === undefined) return;
    this.composer.restoreFailedStart(this.awaiting);
    this.awaiting = undefined;
    this.awaitingFrom = undefined;
  }

  private takeList(list: SessionSummary[]): void { this.engineSummaries = list; this.engineListRev = 0; this.summaries = list; this.resyncWaiters.settle(true); }

  /** "Continue in a new session": the root opens the new-session page */
  continueNew(): void { this.newSessionAsked++; }
}

/** The model the whole app shares */
export const appModel: AppModel = new AppModel();
