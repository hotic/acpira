import { linkedIndex } from '../logic/SessionLinks';
import { LengthMetrics } from '@kit.ArkUI';
import {
  AccountInfo, AgentBlock, AgentInfo, Attachment, earlierTurns, QuestionAnswer, QueuedPrompt, SessionControls, SessionSummary, SessionView, SlashCommand, Turn
} from '../wire/Wire';
import { Cmp, ListMetrics, Metrics, Type, WebMetrics } from '../design/Tokens';
import { ChatImages } from '../store/ChatImages';
import { AppModel } from '../store/AppModel';
import { hasLiveBranchRoot } from '../store/SessionLogic';
import { t } from '../store/L10n';
import { canEditPrompts, dockPlan, goalHeadActions, openQuestion, pendingPlanReview, shortStop } from '../logic/Composing';
import { ModelChoices } from '../logic/ModelChoices';
import { lockNotice, sharedDevice, watchDraft, WatchDraft } from '../logic/RunLocation';
import { MentionPersona, SlashCommands } from '../logic/SlashCommands';
import { Lucide } from '../components/Glyphs';
import { MenuBack, MenuCard, MenuCaption, MenuGap, MenuRow, menuOptions } from '../components/Menu';
import {
  AgentHeadItem, AgentMessage, AgentReplyPieceItem, AgentTailItem, buildThreadRows, ThreadRow, UserBubble
} from '../components/TurnViews';
import { LazyDataSource } from '../store/LazyDataSource';
import { ThreadContext } from '../store/Thread';
import { heldStage } from '../store/Outgoing';
import { AcpRow, RowSpec } from '../components/Rows';
import { processLook, voicePrefs } from '../store/Prefs';
import { CodexSplit } from '../logic/Folding';
import { Composer } from '../components/Composer';
import { AlertCard, EditingBar, PlanDock, QuestionCard, QueueBubble, TakeOverCard } from '../components/Dock';
import { attachBeans, Bean, modelBeans } from '../components/composer/Beans';
import { GooLayer } from '../components/composer/GooLayer';
import { ProseFiles } from '../components/Copy';
import { FileLink } from '../logic/FileLinks';
import { ChatBar, ChatBarActions } from '../components/ChatBar';
import { CardButton } from '../components/Cards';
import { GlassButton, topFade } from '../components/Chrome';
import { AccountQuotaSection } from './Settings';
import { voiceFlight } from '../store/VoiceFlight';

// The chat (apps/ios Chat/ChatView.swift): the bar with back and the title, the thread in the reading column, the
// dock under it (Chat/Dock.swift: question, alert, the prompt being edited, the composer), the to-do card floating over
// the thread's foot, and the liquid picker's beans over everything while one is out. The thread follows new output
// while it is at its end. A view that starts at the session's tail (SessionView.earlier) gets the part ahead as the
// reader scrolls near the thread's top, under a spinner row, and what is in sight keeps its place when it lands. Only
// the reader's own scrolling asks: a finished turn's steps sit in a closed fold, so the parts of a huge cut turn add no
// height, and a thread that asked again whenever its top stayed in sight would pull the whole turn part after part.

/** Where the thread's rows sit for a view: its session, where its window starts, its turns, and the spinner row ahead */
function forkTargets(model: AppModel, current: string): AgentInfo[] {
  const open = model.startable();
  const own = open.find((a: AgentInfo) => a.id === current) ?? model.agents.find((a: AgentInfo) => a.id === current);
  return own === undefined ? open : [own].concat(open.filter((a: AgentInfo) => a.id !== current));
}

interface Shown {
  id: string;
  ahead: number;
  cut: number;
  turns: number;
  head: number;
}

interface HistoryAnchor {
  key: string;
  turnAt: number;
  offset: number;
}

function shownOf(view: SessionView | undefined): Shown {
  const shown: Shown = {
    id: view?.id ?? '', ahead: earlierTurns(view), cut: view?.earlier?.blocks ?? 0, turns: view?.turns.length ?? 0,
    head: view?.earlier !== undefined ? 1 : 0
  };
  return shown;
}

@ComponentV2
export struct ChatPage {
  @Require @Param model: AppModel;
  @Provider('proseFiles') proseFiles: ProseFiles = {
    branches: this.model.branches,
    fork: (index: number, text: string): void => this.openForkPicker(index, text),
    cwd: (): string => this.model.view?.cwd ?? '',
    open: (file: FileLink): void => this.actions.openFile(file),
    quote: (label: string): void => this.model.composer.quote(label)
  };
  @Provider('chatImages') chatImages: ChatImages = this.model.images;
  @Provider('chatThread') chatThread: ThreadContext = this.model.thread;
  @Provider('attachmentBytes') attachmentBytes: (blob: string) => Promise<Uint8Array> =
    (blob: string): Promise<Uint8Array> => this.model.attachmentBytes(blob);
  /** False at the detail column's root beside an open sidebar: nothing to go back to */
  @Param showBack: boolean = true;
  /** Screenshots (`-popup` on iOS): focus, context, quotes, edit, expand */
  @Param popup: string = '';
  @Event onBack: () => void = () => {};
  /** Where the bar's entries lead (list agent) */
  @Param actions: ChatBarActions = new ChatBarActions();
  /** The alert card's ✕ hides it for this stop (alertKey; the transcript row stays) */
  @Local dismissedAlert: string = '';
  /** The to-do card's height over the thread's foot, so the last turn can scroll clear of it */
  @Local planHeight: number = 0;
  @Local pageHeight: number = 0;
  /** The thread has moved off its top: the fade under the bar shows */
  @Local scrolled: boolean = false;
  @Local accountOpen: boolean = false;
  @Local forkOpen: boolean = false;
  @Local forkKind: string = '';
  @Local forkIndex: number = 0;
  @Local forkExcerpt: string | undefined = undefined;
  private scroller: Scroller = new Scroller();
  private atEnd: boolean = true;
  /** The thread's first row in sight (a list index) and its height: what holds the reader's place when a part lands */
  private first: number = 0;
  private threadH: number = 0;
  /** The view the thread's rows were last built for, and the model's count of whole views when it came */
  private shown: Shown = shownOf(undefined);
  private windows: number = 0;
  /** Parts the thread may still ask for on its own: a fresh window too short to scroll gives the reader no way to */
  private fill: number = 0;
  /** The gesture under way began on a thread too short to scroll (only a pull down at its top asks), and has asked */
  private shortPull: boolean = false;
  private pulled: boolean = false;
  private rowSource: LazyDataSource<ThreadRow> = new LazyDataSource<ThreadRow>();

  aboutToAppear(): void {
    const view = this.threadView;
    this.shown = shownOf(view);
    this.windows = this.model.windows;
    this.fill = Metrics.earlierFill;
    this.syncRows(view);
  }

  @Computed
  get watch(): WatchDraft | undefined {
    return watchDraft(this.model.view);
  }

  @Computed
  get locked(): boolean {
    return lockNotice(this.model.view);
  }

  @Computed
  get threadView(): SessionView | undefined {
    const view = this.model.view;
    return view === undefined ? undefined : this.model.composer.outgoing.thread(view);
  }

  private syncRows(view: SessionView | undefined): ThreadRow[] {
    this.model.thread.follow(view);
    const next = buildThreadRows(view, this.model.thread.subagents, processLook.hidden, this.model.view?.turns.length ?? 0);
    this.rowSource.replace(next, (r: ThreadRow) => r.key);
    return next;
  }

  @Monitor('threadView')
  onView(): void {
    const view = this.threadView;
    // Capture the previously laid-out rows before updating the LazyForEach source
    const held: Shown = this.shown;
    this.shown = shownOf(view);
    const moved: boolean = view !== undefined && held.id === view.id && (held.ahead !== this.shown.ahead || held.cut !== this.shown.cut);
    // onDataAdd shifts the list's held indices. Read the old geometry before it receives the patch.
    const anchor: HistoryAnchor | undefined = moved && !this.atEnd ? this.historyAnchor(held) : undefined;
    const nextRows: ThreadRow[] = this.syncRows(view);
    if (held.id !== this.shown.id) this.atEnd = true;
    if (this.locate()) return;
    // A whole view from the engine, not a patch or a part in front: a fresh window may be filled again
    const fresh = this.windows !== this.model.windows;
    if (fresh) {
      this.windows = this.model.windows;
      this.fill = Metrics.earlierFill;
    }
    // A new or longer thread keeps its end in view, unless the reader scrolled up
    if (this.atEnd) {
      if (moved) {
        // Rows came in front: asked for now, the end is kept by the layout that brings them
        this.scroller.scrollEdge(Edge.Bottom);
      }
      setTimeout(() => {
        if (this.atEnd) this.scroller.scrollEdge(Edge.Bottom);
      }, 0);
    } else if (anchor !== undefined) {
      this.holdPlace(anchor, nextRows);
    }
    if ((fresh || moved) && this.fill > 0 && this.shown.head > 0) {
      // Once the list has laid the new rows out (a list already on the page reports no layout of its own)
      setTimeout(() => this.fillShort(), Metrics.earlierSettleMs);
    }
  }

  @Computed
  get requestedLink(): string {
    const link = this.model.branches.target;
    return link === undefined ? '' : `${link.id}:${link.turn}`;
  }

  @Monitor('requestedLink')
  onLink(): void {
    this.locate();
  }

  private locate(): boolean {
    const target = this.model.branches.target;
    const view = this.model.view;
    // A cached view and its link can arrive together. Let onView replace the previous chat's rows first.
    if (view === undefined || this.shown.id !== view.id || target?.id !== view.id || target.turn === undefined) return false;
    const at = linkedIndex(view, target.turn);
    if (at === -1) {
      this.model.loadEarlier();
      return true;
    }
    this.model.branches.target = undefined;
    if (at === undefined) return false;
    const row = this.rowSource.all().findIndex((r: ThreadRow) => r.turnAt >= at);
    if (row < 0) return false;
    this.atEnd = false;
    setTimeout(() => {
      if (this.model.view?.id === target.id) this.scroller.scrollToIndex(row, false, ScrollAlign.START);
    }, 0);
    return true;
  }

  private historyAnchor(held: Shown): HistoryAnchor | undefined {
    const rowIdx: number = Math.max(this.first, held.head);
    const row: ThreadRow | undefined = this.rowSource.all()[rowIdx];
    if (row === undefined || row.turnAt < 0 || this.threadH <= 0) return undefined;
    try {
      const rect: RectResult = this.scroller.getItemRect(rowIdx);
      if (rect.height <= 0) return undefined;
      // END puts the row's bottom at the viewport's foot; the offset restores its old position.
      return { key: row.key, turnAt: row.turnAt, offset: this.threadH - this.footPad() - (rect.y + rect.height) };
    } catch (e) {
      return undefined; // No list on the page to hold a place in.
    }
  }

  private holdPlace(anchor: HistoryAnchor, nextRows: ThreadRow[]): void {
    let nextIdx: number = nextRows.findIndex((r: ThreadRow): boolean => r.key === anchor.key);
    // A cut turn gains a new object when blocks land ahead of it, but keeps its global index.
    if (nextIdx < 0) nextIdx = nextRows.findIndex((r: ThreadRow): boolean => r.turnAt === anchor.turnAt);
    if (nextIdx >= 0) {
      this.scroller.scrollToIndex(nextIdx, false, ScrollAlign.END, { extraOffset: LengthMetrics.vp(anchor.offset) });
    }
  }

  /**
   * Asks for the part ahead of a windowed view when the reader's own scrolling leaves the thread's top within reach.
   * Reuses the already-read yOffset from onDidScroll to avoid redundant native bridge calls per scroll frame.
   */
  private readerScrolled(state: ScrollState, offset: number | undefined): void {
    if ((state !== ScrollState.Scroll && state !== ScrollState.Fling) || this.model.view?.earlier === undefined) {
      return;
    }
    if (offset === undefined || offset > Metrics.earlierAhead) {
      return;
    }
    if (this.shortPull) {
      // Nothing to scroll: a pull down past the top asks, once however long it is held
      if (this.pulled || offset >= 0) {
        return;
      }
      this.pulled = true;
    }
    this.model.loadEarlier();
  }

  /** The thread's content does not fill the page: there is nothing to scroll */
  private short(): boolean {
    // No offset while the list is off the page
    const offset = this.scroller.currentOffset()?.yOffset;
    return offset !== undefined && offset <= 0 && this.scroller.isAtEnd();
  }

  /**
   * A fresh window too short to scroll asks for the part ahead on its own, since the reader cannot: a few parts at
   * most (they may add no height), and no more once the thread scrolls
   */
  private fillShort(): void {
    if (this.fill <= 0 || this.model.view?.earlier === undefined || this.model.loadingEarlier) {
      return;
    }
    if (!this.short()) {
      this.fill = 0;
      return;
    }
    this.fill--;
    this.model.loadEarlier();
  }

  /** The list index of the last row in the LazyForEach source */
  private lastRow(): number {
    return Math.max(0, this.rowSource.totalCount() - 1);
  }

  /** The thread's bottom padding: the to-do card floats over its foot, so the end stops above it */
  private footPad(): number {
    return Metrics.gap + (this.planShown() ? this.planHeight : 0);
  }

  /** The composer's pickers act on a rewritten prompt's own selections while one is edited */
  private controls(): SessionControls | undefined {
    const view = this.model.view;
    if (view === undefined) {
      return undefined;
    }
    return this.model.composer.draftFor(view.id).edit?.controls ?? view.controls;
  }

  /** The open chip's beans, for the screen's layer; a closing picker keeps the beans it goes home with */
  private beans(): Bean[] {
    if (this.watch !== undefined || this.locked) return [];
    const goo = this.model.composer.goo;
    if (goo.last === 'attach') {
      return attachBeans(goo, false, this.model.composer.personas(this.model.view?.cwd), (p: MentionPersona) => this.summon(p));
    }
    const model = this.model;
    const choices = new ModelChoices(this.controls(), model.composer.hiddenFor(model.view?.agent ?? ''),
      (id: string, value: string) => model.composer.setConfig(id, value), model.view?.agent);
    return modelBeans(choices, goo, {
      setMode: (mode: string) => model.composer.setMode(mode),
      setConfig: (id: string, value: string) => model.composer.setConfig(id, value)
    });
  }

  /** SummonMenu: `@name ` at the draft's end, the field focused */
  private summon(persona: MentionPersona): void {
    const view = this.model.view;
    if (view === undefined) {
      return;
    }
    const draft = this.model.composer.draftFor(view.id);
    draft.text = SlashCommands.summon(draft.text, persona.name, draft.text.length, 0).text;
    draft.focusKey++;
  }

  /** While a plan waits, a send revises it */
  private placeholder(): string {
    const view = this.model.view;
    if (view === undefined || this.model.composer.draftFor(view.id).edit !== undefined) {
      return '';
    }
    const review = pendingPlanReview(view.turns);
    const revise = review?.options?.some((o) => o.kind === 'reject_once' && !o.id.toLowerCase().includes('exit')) ?? false;
    return revise ? t('composer.placeholder.revisePlan') : '';
  }

  private question(): AgentBlock | undefined {
    return this.model.view !== undefined ? openQuestion(this.model.view) : undefined;
  }

  private alertTurn(): Turn | undefined {
    return this.model.view !== undefined ? shortStop(this.model.view) : undefined;
  }

  /**
   * Which stop the alert card speaks for: a retry that fails again leaves as many turns, but a new turn. The count is
   * the session's, so earlier turns landing in front of a windowed view bring no dismissed card back
   */
  private alertKey(turn: Turn): string {
    const view = this.model.view;
    return `${earlierTurns(view) + (view?.turns.length ?? 0)}:${turn.id ?? ''}:${turn.startedAt ?? ''}:${turn.endedAt ?? ''}`;
  }

  /** The to-do card shows (a plan or a goal): only then does its height push the thread's end up */
  private planShown(): boolean {
    const view = this.model.view;
    return view !== undefined && (dockPlan(view.turns, view.running) !== undefined || view.goal !== undefined);
  }

  private trackTop(offset: number | undefined): void {
    const moved = (offset ?? 0) > 0;
    if (moved !== this.scrolled) {
      this.scrolled = moved;
    }
  }

  private receded(): boolean {
    return this.model.composer.goo.open !== undefined;
  }

  private accountAgent(): AgentInfo | undefined {
    const view = this.model.view;
    if (sharedDevice(view) !== undefined) return undefined;
    const agent = view?.remoteAuth?.agent ?? this.model.agents.find((a: AgentInfo) => a.id === view?.agent);
    return agent?.accounts === true || agent?.localAccount !== undefined ? agent : undefined;
  }

  @Builder
  accountSheet() {
    Column() {
      if (this.accountAgent() !== undefined) {
        AccountBar({ agent: this.accountAgent() as AgentInfo, accounts: this.model.view?.remoteAuth?.accounts ?? this.model.accounts,
          onClose: () => { this.accountOpen = false; },
          onRefresh: (agent: string) => this.model.refreshQuota(agent, this.model.view?.id, true) })
        Scroll() {
          AccountQuotaSection({ model: this.model, agent: this.accountAgent() as AgentInfo, sessionId: this.model.view?.id,
            accounts: this.model.view?.remoteAuth?.accounts ?? this.model.accounts })
            .padding({ left: Metrics.pad, right: Metrics.pad, top: Metrics.s2, bottom: Metrics.page })
        }
        .layoutWeight(1)
        .width('100%')
      }
    }
    .width('100%')
    .height('100%')
  }

  build() {
    Column() {
      // The bar and its "…" menu (components/ChatBar.ets)
      ChatBar({ model: this.model, actions: this.actions,
        onAccount: this.accountAgent() === undefined ? undefined : () => { this.accountOpen = true; } })
        .blur(this.receded() ? Cmp.gooBlur : 0)

      // Context menus choose the turn first, then this anchored menu chooses the continuation agent.
      if (this.forkOpen) {
        Row()
          .width(Metrics.hairline)
          .height(Metrics.hairline)
          .bindMenu(this.forkOpen, this.forkAgentMenu(), menuOptions(() => { this.forkOpen = false; this.forkKind = ''; }, Placement.BottomRight))
      }

      if (this.model.view === undefined && this.model.unavailable !== undefined) {
        // The engine said why the session will not come: its sentence and a way to ask again (ChatScreen.swift)
        // A short headline carries the page; the engine's own sentence sits under it, small and in a narrow column
        Column({ space: Metrics.s1 }) {
          Text(t('mobile.session.unavailable'))
            .fontSize(Type.text1)
            .fontWeight(FontWeight.Medium)
            .fontColor($r('app.color.fg1'))
          Text(this.model.unavailable)
            .fontSize(Type.text3)
            .fontColor($r('app.color.fg3'))
            .textAlign(TextAlign.Center)
            .constraintSize({ maxWidth: Cmp.waitNoteW })
            .margin({ bottom: Metrics.s3 })
          CardButton({
            label: t('common.retry'),
            onTap: () => {
              const id = this.model.openId;
              if (id !== undefined) {
                this.model.open(id);
              }
            }
          })
        }
        .justifyContent(FlexAlign.Center)
        .width('100%')
        .layoutWeight(1)
      } else if (this.model.view === undefined) {
        LoadingProgress()
          .color($r('app.color.fg3'))
          .width(Metrics.barCtl)
          .height(Metrics.barCtl)
          .layoutWeight(1)
      } else {
        Stack({ alignContent: Alignment.Bottom }) {
          this.thread()
          // Messages leave under the bar through a fade, not a cut
          Column()
            .width('100%')
            .height(ListMetrics.topFadeTail)
            .linearGradient(topFade())
            .opacity(this.scrolled ? 1 : 0)
            .animation({ duration: ListMetrics.topFadeMs })
            .hitTestBehavior(HitTestMode.None)
            .position({ x: 0, y: 0 })
          // The to-do card floats over the thread's foot, headed by the session goal
          PlanDock({
            entries: dockPlan(this.model.view.turns, this.model.view.running), running: this.model.view.running,
            goal: this.model.view.goal,
            goalActions: this.watch === undefined && !this.locked && this.model.view.goal !== undefined ?
              goalHeadActions(this.model.view.goal, this.model.view.goalActions) : [],
            onGoal: (action: string) => this.model.chat.goal(action)
          })
            .padding({ left: Metrics.pad, right: Metrics.pad, bottom: Cmp.dockGap })
            // A definite width under the cap: the card's own 100% resolves against this, not the whole Stack
            .width('100%')
            .constraintSize({ maxWidth: Metrics.contentW + Metrics.pad * 2 })
            .onAreaChange((_: Area, now: Area) => {
              this.planHeight = Number(now.height);
            })
        }
        .layoutWeight(1)
        .blur(this.receded() ? Cmp.gooBlur : 0)

        if (this.watch === undefined) {
          this.dockCards()
        }

        Row() {
          Composer({
            draft: this.model.composer.draftFor(this.model.view.id),
            sessionTitle: (id: string): string => this.model.summary(id)?.title || id,
            pageHeight: this.pageHeight,
            watch: this.watch,
            locked: this.locked,
            onTakeOver: () => this.model.chat.takeOver(),
            placeholder: this.placeholder(),
            running: this.model.view.running,
            controls: this.controls(),
            agentId: this.model.view.agent,
            hidden: this.model.composer.hiddenFor(this.model.view.agent),
            usage: this.model.view.usage,
            compactAt: this.model.composer.compactAt,
            commands: this.model.view.commands ?? [],
            personas: this.watch === undefined && !this.locked ? this.model.composer.personas(this.model.view.cwd) : [],
            files: this.model.composer.files,
            goo: this.model.composer.goo,
            popup: this.popup,
            voiceInput: voicePrefs.enabled,
            voiceWords: this.model.settings.voiceWords ?? [],
            voiceScope: this.model.view.id,
            flightFrom: this.model.composer.draftFor(this.model.view.id).edit === undefined && this.placeholder().length === 0 ? earlierTurns(this.model.view) + this.model.view.turns.length : -1,
            motion: voicePrefs.effectiveMotion(this.model.motion),
            away: this.model.away,
            onToast: (message: string) => this.model.showToast(message),
            onSend: (text: string, staged: Attachment[]) => {
              this.atEnd = true;
              this.model.composer.send(text, staged);
            },
            onStop: () => this.model.chat.stop(),
            onCompact: () => this.model.chat.compact(),
            onSetMode: (mode: string) => this.model.composer.setMode(mode)
          })
            .enabled(!this.locked)
        }
        .justifyContent(FlexAlign.Center)
        .padding({ left: Metrics.pad, right: Metrics.pad, top: Cmp.dockGap, bottom: Metrics.s2 })
        .width('100%')
        .zIndex(2)
      }

      // The picker's backdrop, under the composer and over the rest of the page
      Column()
        .position({ x: 0, y: 0 })
        .width('100%')
        .height('100%')
        .backgroundColor($r('app.color.goo_dim'))
        .opacity(this.receded() ? 1 : 0)
        .animation({ curve: Curve.Friction, duration: Cmp.quickMs * 2 })
        .hitTestBehavior(HitTestMode.None)
        .zIndex(1)
      GooLayer({ goo: this.model.composer.goo, beans: this.beans() })
        .position({ x: 0, y: 0 })
        .width('100%')
        .height('100%')
        .zIndex(3)
        // The component's own wrapper node covers the page too: closed, it must let touches through like its Stack
        .hitTestBehavior(this.model.composer.goo.open !== undefined ? HitTestMode.Default : HitTestMode.None)
    }
    .backgroundColor($r('app.color.bg0'))
    .height('100%')
    .width('100%')
    .onAreaChange((_: Area, now: Area) => { this.pageHeight = Number(now.height); })
    .bindSheet(this.accountOpen, this.accountSheet(), {
      preferType: SheetType.CENTER, detents: [SheetSize.MEDIUM, SheetSize.LARGE], dragBar: true, showClose: false,
      onDisappear: () => { this.accountOpen = false; }
    })
  }

  private heldRow(): RowSpec {
    const spec = new RowSpec();
    const view = this.model.view;
    spec.height = WebMetrics.chatRow;
    spec.lead = 'orb';
    spec.shimmer = true;
    spec.label = view === undefined ? '' : heldStage(view, this.model.agentName(view.agent));
    return spec;
  }

  @Builder
  thread() {
    // A chat opens at its end, as the other apps do; LazyForEach virtualizes turns and sliced long replies
    List({ scroller: this.scroller, space: Metrics.msgGap, initialIndex: this.lastRow() }) {
      LazyForEach(this.rowSource, (row: ThreadRow) => {
        if (row.kind === 'earlier') {
          ListItem() {
            LoadingProgress()
              .color($r('app.color.fg3'))
              .enableLoading(this.model.loadingEarlier)
              .width(Metrics.icon)
              .height(Metrics.icon)
          }
          .id('chat.earlier')
          .height(Metrics.lead)
        } else if (row.kind === 'held' && row.turn !== undefined) {
          ListItem() {
            if (row.turn.role === 'user') {
              UserBubble({ text: row.turn.text ?? '', turn: row.turn, thread: this.model.thread, turnIndex: row.turnAt, sessionId: this.model.view?.id ?? '' })
            } else {
              AcpRow({ spec: this.heldRow() }).opacity(voiceFlight.agentOpacity(this.model.view?.id ?? '', row.turnAt)).animation({ duration: voiceFlight.agentRevealMs(this.model.view?.id ?? '', row.turnAt), curve: Curve.EaseOut })
            }
          }
          .constraintSize({ maxWidth: Metrics.contentW })
          .width('100%')
        } else if (row.kind === 'user' && row.turn !== undefined) {
          ListItem() {
            UserBubble({ text: row.turn.text ?? '', turn: row.turn, thread: this.model.thread, turnIndex: row.turnAt, sessionId: this.model.view?.id ?? '' })
              .bindContextMenu(this.promptMenu(row.turnAt, row.turn), ResponseType.LongPress)
          }
          .constraintSize({ maxWidth: Metrics.contentW })
          .width('100%')
        } else if (row.kind === 'agentWhole' && row.turn !== undefined) {
          ListItem() {
            AgentMessage({
              turn: row.turn,
              onPermission: (blockId: string, optionId: string) => this.model.chat.permission(blockId, optionId),
              index: row.turnAt,
              scope: this.model.view?.id ?? '',
              thread: this.model.thread,
              now: (): number => this.model.now(),
              actions: true,
              onFork: (turnIndex: number) => this.openForkPicker(turnIndex),
              onRetry: () => this.model.chat.retry(),
              onBuild: (planId: string, optionId: string, configId: string, value: string) =>
                this.model.chat.buildPlan(planId, optionId, configId, value)
            })
              .bindContextMenu(this.replyMenu(row.turnAt), ResponseType.LongPress)
          }
          .constraintSize({ maxWidth: Metrics.contentW })
          .width('100%')
        } else if (row.kind === 'agentHead' && row.turn !== undefined) {
          ListItem() {
            AgentHeadItem({
              turn: row.turn,
              index: row.turnAt,
              scope: this.model.view?.id ?? '',
              split: row.split ?? new CodexSplit(),
              hasTools: row.hasTools,
              thread: this.model.thread,
              now: (): number => this.model.now(),
              onPermission: (blockId: string, optionId: string) => this.model.chat.permission(blockId, optionId)
            })
              .bindContextMenu(this.replyMenu(row.turnAt), ResponseType.LongPress)
          }
          .constraintSize({ maxWidth: Metrics.contentW })
          .width('100%')
        } else if (row.kind === 'agentReply' && row.turn !== undefined) {
          ListItem() {
            AgentReplyPieceItem({
              turn: row.turn,
              index: row.turnAt,
              piece: row.piece, imageRefs: row.imageRefs,
              markdown: row.markdown,
              thread: this.model.thread
            })
              .bindContextMenu(this.replyMenu(row.turnAt), ResponseType.LongPress)
          }
          .margin({ top: row.pullInner ? -(Metrics.msgGap - Metrics.gap) : 0 })
          .constraintSize({ maxWidth: Metrics.contentW })
          .width('100%')
        } else if (row.kind === 'agentTail' && row.turn !== undefined) {
          ListItem() {
            AgentTailItem({
              turn: row.turn,
              index: row.turnAt,
              split: row.split ?? new CodexSplit(),
              thread: this.model.thread,
              actions: true,
              onPermission: (blockId: string, optionId: string) => this.model.chat.permission(blockId, optionId),
              onFork: (turnIndex: number) => this.openForkPicker(turnIndex),
              onRetry: () => this.model.chat.retry()
            })
              .bindContextMenu(this.replyMenu(row.turnAt), ResponseType.LongPress)
          }
          .margin({ top: row.pullInner ? -(Metrics.msgGap - Metrics.gap) : 0 })
          .constraintSize({ maxWidth: Metrics.contentW })
          .width('100%')
        } else if (row.kind === 'queue') {
          ListItem() {
            Column({ space: Metrics.s2 }) {
              ForEach(row.queued ?? [], (item: QueuedPrompt) => {
                QueueBubble({
                  item: item, steer: this.model.composer.steering(),
                  onSend: () => this.model.composer.sendQueued(item.id),
                  onEdit: () => this.model.composer.editQueued(item.id),
                  onRemove: () => this.model.composer.removeQueued(item.id)
                }).enabled(!this.model.thread.readOnly && (!this.model.live || this.model.synced))
              }, (item: QueuedPrompt) => `${item.id}:${item.sending === true}`)
            }
          }
          .constraintSize({ maxWidth: Metrics.contentW })
          .width('100%')
        }
      }, (row: ThreadRow) => row.key)
    }
    .id('chat.thread')
    .cachedCount(6)
    .alignListItem(ListItemAlign.Center)
    .padding({
      left: Metrics.pad + Metrics.s1, right: Metrics.pad + Metrics.s1, top: Metrics.gap, bottom: this.footPad()
    })
    .scrollBar(BarState.Off)
    // A list shorter than the page takes no drag by default: with more of the session ahead, a pull at its top asks
    .edgeEffect(EdgeEffect.Spring, { alwaysEnabled: this.model.view?.earlier !== undefined })
    .onReachEnd(() => {
      this.atEnd = true;
    })
    .onScrollStart(() => {
      this.shortPull = this.short();
      this.pulled = false;
    })
    .onDidScroll((delta: number, state: ScrollState) => {
      // The last turn may span several screens. Its index stays visible during a short drag away from the end.
      if (delta !== 0 && (state === ScrollState.Scroll || state === ScrollState.Fling)) {
        this.atEnd = this.scroller.isAtEnd();
      }
      const offset = this.scroller.currentOffset()?.yOffset;
      this.trackTop(offset);
      this.readerScrolled(state, offset);
    })
    // A chat opens at its end without a scroll of its own to report
    .onAppear(() => {
      this.locate();
      setTimeout(() => this.trackTop(this.scroller.currentOffset()?.yOffset), 0);
    })
    .onScrollIndex((start: number) => {
      this.first = start;
      // The first layout of a list just put on the page
      this.fillShort();
    })
    .onAreaChange((_: Area, now: Area) => {
      this.threadH = Number(now.height);
    })
    .height('100%')
    .width('100%')
  }

  /** The surfaces under the thread: the open question, a turn that stopped short, the prompt being rewritten */
  @Builder
  dockCards() {
    Column({ space: Cmp.dockGap }) {
      if (this.locked && this.model.view !== undefined) {
        TakeOverCard({
          mirror: this.model.view.status === 'readonly', error: this.model.view.error ?? '', note: this.model.view.errorNote,
          canTakeOver: this.model.view.canTakeOver === true,
          onTakeOver: () => this.model.chat.takeOver(), onRetry: () => this.model.chat.restart(),
          onNewSession: () => this.model.continueNew()
        })
      } else if (this.question() !== undefined) {
        QuestionCard({
          block: this.question() as AgentBlock,
          onAnswer: (answers: Record<string, QuestionAnswer>, skipped: boolean) =>
            this.model.chat.answer(this.question()?.id ?? '', answers, skipped)
        })
          .id(`question:${this.question()?.id ?? ''}`)
      }
      if (!this.locked && this.model.view !== undefined && this.alertTurn() !== undefined &&
        this.dismissedAlert !== this.alertKey(this.alertTurn() as Turn)) {
        AlertCard({
          turn: this.alertTurn() as Turn,
          canCompact: (this.model.view.commands ?? []).some((c: SlashCommand) => c.name === 'compact'),
          onDismiss: () => {
            const turn = this.alertTurn();
            this.dismissedAlert = turn !== undefined ? this.alertKey(turn) : '';
          },
          onRetry: () => this.model.chat.retry(),
          onContinue: () => this.model.chat.carryOn(),
          onCompact: () => this.model.chat.compact(),
          onNewSession: () => this.model.continueNew()
        })
      }
      if (!this.locked && this.model.view !== undefined && this.model.composer.draftFor(this.model.view.id).edit !== undefined) {
        EditingBar({
          original: this.model.composer.draftFor(this.model.view.id).edit?.original.text ?? '',
          onCancel: () => this.model.composer.cancelEdit()
        })
      }
    }
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .constraintSize({ maxWidth: Metrics.contentW + Metrics.pad * 2 })
    .width('100%')
    .blur(this.receded() ? Cmp.gooBlur : 0)
  }

  private openForkPicker(index: number, excerpt?: string): void {
    this.forkExcerpt = excerpt;
    if (this.forkAgentTargets().length === 0) return;
    this.forkIndex = index;
    this.forkKind = '';
    this.forkOpen = true;
  }

  private currentForkAgent(): string {
    return this.model.view?.agent ?? '';
  }

  private forkAgentTargets(): AgentInfo[] {
    return forkTargets(this.model, this.currentForkAgent());
  }

  private isInBranch(): boolean {
    const id = this.model.view?.id;
    if (id === undefined) return false;
    const summary = this.model.summaries.find((s: SessionSummary) => s.id === id);
    return hasLiveBranchRoot(summary, this.model.summaries, (cwd: string) => this.model.lists.projectOf(cwd));
  }

  private pickForkKind(): boolean {
    return this.forkExcerpt === undefined && this.model.chat.supportsForkBranch() && !this.isInBranch();
  }

  private directForkBranch(): boolean {
    return this.model.chat.supportsForkBranch() && (this.forkExcerpt !== undefined || this.isInBranch());
  }

  @Builder
  forkAgentMenu() {
    MenuCard() {
      if (!this.pickForkKind()) {
        MenuCaption({ title: t('turn.fork') })
        ForEach(this.forkAgentTargets(), (agent: AgentInfo) => {
          MenuRow({
            text: agent.name, agent: agent.id, agentName: agent.name,
            selectable: agent.available !== false,
            onTap: () => {
              this.forkOpen = false;
              this.forkKind = '';
              this.model.chat.fork(this.forkIndex, agent.id, this.directForkBranch(), this.forkExcerpt);
            }
          })
        }, (agent: AgentInfo) => agent.id)
      } else if (this.forkKind === '') {
        MenuCaption({ title: t('turn.fork') })
        if (this.forkAgentTargets().length > 1) {
          MenuRow({ text: t('session.fork.branch'), icon: 'chevronRight', onTap: () => { this.forkKind = 'branch'; } })
          MenuRow({ text: t('session.fork.sibling'), icon: 'chevronRight', onTap: () => { this.forkKind = 'sibling'; } })
        } else if (this.forkAgentTargets().length === 1) {
          MenuRow({
            text: t('session.fork.branch'), icon: 'gitBranch',
            selectable: this.forkAgentTargets()[0].available !== false,
            onTap: () => {
              const only = this.forkAgentTargets()[0];
              this.forkOpen = false;
              this.forkKind = '';
              if (only !== undefined) this.model.chat.fork(this.forkIndex, only.id, true);
            }
          })
          MenuRow({
            text: t('session.fork.sibling'), icon: 'gitBranch',
            selectable: this.forkAgentTargets()[0].available !== false,
            onTap: () => {
              const only = this.forkAgentTargets()[0];
              this.forkOpen = false;
              this.forkKind = '';
              if (only !== undefined) this.model.chat.fork(this.forkIndex, only.id, false);
            }
          })
        }
      } else {
        MenuBack({ title: t(this.forkKind === 'branch' ? 'session.fork.branch' : 'session.fork.sibling'), onTap: () => { this.forkKind = ''; } })
        MenuGap()
        ForEach(this.forkAgentTargets(), (agent: AgentInfo) => {
          MenuRow({
            text: agent.name, agent: agent.id, agentName: agent.name,
            selectable: agent.available !== false,
            onTap: () => {
              const branch = this.forkKind === 'branch';
              this.forkOpen = false;
              this.forkKind = '';
              this.model.chat.fork(this.forkIndex, agent.id, branch);
            }
          })
        }, (agent: AgentInfo) => agent.id)
      }
    }
  }

  /**
   * A sent prompt's long press: rewrite it in the composer (while the session is ready and idle). `index` counts from
   * the session's first turn, here and in the reply's menu
   */
  @Builder
  promptMenu(index: number, turn: Turn) {
    Menu() {
      if (this.threadView !== undefined && canEditPrompts(this.threadView) && turn.auto !== true) {
        MenuItem({ content: t('history.edit') })
          .onClick(() => this.model.composer.beginEdit(index))
      }
      MenuItem({ content: t('turn.fork') })
        .onClick(() => this.openForkPicker(index))
    }
  }

  /** A reply's long press: fork the conversation from it */
  @Builder
  replyMenu(index: number) {
    Menu() {
      MenuItem({ content: t('turn.fork') })
        .onClick(() => this.openForkPicker(index))
    }
  }
}

/** NativeAccountSheet: the system sheet's trailing close gives way to a refresh, with close on the left. */
@ComponentV2
struct AccountBar {
  @Require @Param agent: AgentInfo;
  @Require @Param accounts: AccountInfo[];
  @Event onClose: () => void = () => {};
  @Event onRefresh: (agent: string) => void = () => {};
  @Local refreshing: boolean = false;
  @Local cooling: boolean = false;
  private tappedUntil: number = 0;
  private cooldownTimer: number = -1;
  private timeout: number = -1;

  @Computed
  get saved(): AccountInfo[] {
    return this.accounts.filter((a: AccountInfo) => a.agent === this.agent.id && !a.plugin);
  }

  @Computed
  get timestamps(): string[] {
    const local = this.agent.localAccount;
    if (local !== undefined) {
      return ['loading', 'login_required', 'expired'].includes(local.status) ? [] : [local.quota?.fetchedAt ?? ''];
    }
    return this.agent.credentialsLocked ? [] : this.saved.map((a: AccountInfo) => a.quota?.fetchedAt ?? '');
  }

  @Computed
  get limited(): boolean {
    return !this.agent.localAccount && this.saved.length > 0 && this.saved.every((a: AccountInfo) => a.quotaIssue === 'rate_limited' || !!a.quotaRetryAt);
  }

  @Computed
  get answer(): string {
    const retries = this.saved.map((a: AccountInfo) => a.quotaRetryAt ?? '');
    return `${this.agent.id}:${this.timestamps.join('|')}:${retries.join('|')}:${this.limited}`;
  }

  private cooldown(): number {
    return (this.agent.quotaCooldown ?? 15) * 1000;
  }

  aboutToAppear(): void {
    this.updateCooldown();
  }

  aboutToDisappear(): void {
    clearTimeout(this.cooldownTimer);
    clearTimeout(this.timeout);
  }

  @Monitor('answer')
  onAnswer(): void {
    clearTimeout(this.timeout);
    this.refreshing = false;
    this.updateCooldown();
  }

  private updateCooldown(): void {
    clearTimeout(this.cooldownTimer);
    const dates = this.timestamps.map((s: string, index: number) => {
      const retry = this.agent.localAccount ? 0 : Date.parse(this.saved[index]?.quotaRetryAt ?? '');
      return Math.max((Date.parse(s) || 0) + this.cooldown(), retry || 0);
    });
    const dataUntil = dates.length > 0 ? Math.min(...dates) : 0;
    const delay = Math.max(this.tappedUntil, dataUntil) - Date.now();
    this.cooling = delay > 0;
    if (this.cooling) {
      this.cooldownTimer = setTimeout(() => { this.cooling = false; }, delay);
    }
  }

  private refresh(): void {
    if (this.refreshing || this.cooling || this.limited) {
      return;
    }
    this.tappedUntil = Date.now() + this.cooldown();
    this.updateCooldown();
    this.refreshing = true;
    this.timeout = setTimeout(() => { this.refreshing = false; }, 15000);
    this.onRefresh(this.agent.id);
  }

  build() {
    Row({ space: Metrics.s2 }) {
      GlassButton({ icon: 'x', tag: 'account.close', onTap: () => this.onClose() })
        .accessibilityText(t('common.close'))
      Column() {
        Text(t('common.account')).fontSize(Type.text1).fontWeight(FontWeight.Medium).fontColor($r('app.color.fg_strong'))
        Text(this.agent.name).fontSize(Type.text4).fontColor($r('app.color.fg3')).maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
      }
      .layoutWeight(1)
      GlassButton({ icon: 'refreshCw', tag: 'account.refresh', busy: this.refreshing, onTap: () => this.refresh() })
        .accessibilityText(t('common.refresh'))
        .visibility(this.timestamps.length > 0 ? Visibility.Visible : Visibility.Hidden)
        .enabled(!this.refreshing && !this.cooling && !this.limited)
        .opacity(!this.refreshing && (this.cooling || this.limited) ? Cmp.dimmed : 1)
    }
    .padding({ left: Metrics.pad, right: Metrics.pad })
    .height(Metrics.barCtl + Metrics.gap)
    .width('100%')
  }
}
