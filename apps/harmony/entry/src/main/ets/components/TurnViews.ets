import { image } from '@kit.ImageKit';
import { WebMetrics, Metrics } from '../design/Tokens';
import { AgentBlock, QueuedPrompt, Turn } from '../wire/Wire';
import { asTurn, Attachment, ImageRef, Block, SubagentSummary, TurnX } from '../wire/Blocks';
import {
  clockStart, CodexSplit, elapsedLabel, FoldPart, groupProcess, LiveActivity, liveActivity, observed, PlanSection,
  processParts, splitCodexBlocks, splitPlanSections, turnOutcome, visibleSteps
} from '../logic/Folding';
import { delegatedIds, Placement, placeNodes, SidekickModels, sidekickModels } from '../logic/Subagents';
import { liveTail } from '../logic/Composing';
import { t } from '../store/L10n';
import { ChatImages } from '../store/ChatImages';
import { processLook } from '../store/Prefs';
import { ThreadContext } from '../store/Thread';
import { Bubble } from './Bubble';
import { PermissionCard, PlanDocumentCard, showsTurnActions, TurnActions } from './Cards';
import { Prose, ProsePiece, ProseSelection } from './Prose';
import { ReplyPiece, REPLY_SPLIT_MINIMUM, splitSettledReply } from '../logic/ReplyPieces';
import { MdBlock, parseMarkdownSlice } from '../logic/Markdown';
import { earlierTurns, SessionView } from '../wire/Wire';
import { turnKey } from '../store/Thread';
import { captureShare, shareBlocks, shareMeta, SharePayload, SharePreview } from './ShareCard';
import { CompactionRow, GoalMilestone, itemSig, NoticeRow, OutcomeRow, ProcessHistory, SteeredMessage } from './ProcessViews';
import { AcpRow, folds, RowSpec, TapRow } from './Rows';
import { ChildPermissions, DelegatedSubagents, SubagentGroup } from './SubagentViews';
import { blockSig, ImageResults } from './ToolViews';
import { voiceFlight } from '../store/VoiceFlight';

// The transcript's turns (apps/ios Transcript/AgentMessage.swift, chat/Turns.tsx under fold = codex; apps/android
// ui/Transcript.kt): the prompt as a right-hand bubble, each agent turn as one process fold whose head carries the live
// activity or the finished time, the reply outside it, permission cards after the reply, the outcome row last. A saved
// plan cuts the turn: its card stands between the stretch before it and the continuation after it.

/** The sent prompt (Cards.swift UserMessageCard): the bubble with its attachments and command / persona pills */
@ComponentV2
export struct UserBubble {
  @Param text: string = '';
  /** The whole turn, when the chat has it: attachments, the recorded command, `auto` */
  @Param turn: Turn | undefined = undefined;
  /** The agent's advertised command names (observed: a kept row keeps its params), and the personas it can summon */
  @Param thread: ThreadContext | undefined = undefined;
  @Param summons: string[] = [];
  @Param turnIndex: number = -1;
  @Param sessionId: string = '';

  attachments(): Attachment[] {
    return this.turn !== undefined ? (asTurn(this.turn).attachments ?? []) : [];
  }

  /** A recorded command keeps its pill even after the agent stops advertising it */
  names(): string[] {
    const recorded = this.turn !== undefined ? asTurn(this.turn).command : undefined;
    const commands = this.thread?.commands ?? [];
    return typeof recorded === 'string' && recorded.length > 0 ? commands.concat([recorded]) : commands;
  }

  build() {
    Bubble({
      text: this.turn?.text ?? this.text, attachments: this.attachments(),
      auto: this.turn !== undefined && asTurn(this.turn).auto === true, commands: this.names(), summons: this.summons,
      turnIndex: this.turnIndex, sessionId: this.sessionId
    })
  }
}

/**
 * A stretch as its own message: only the continuation owns the live activity and the turn's outcome; each stretch reads
 * its own boundary timestamps (undefined on legacy records, so an untimed split keeps showing bare Done)
 */
function sectionTurn(turn: TurnX, section: PlanSection, first: boolean, last: boolean): TurnX {
  const out: TurnX = { role: turn.role };
  out.id = turn.id;
  out.blocks = section.blocks;
  out.observation = turn.observation;
  out.retry = turn.retry;
  out.usage = turn.usage;
  if (last) {
    out.stop = turn.stop;
    out.error = turn.error;
    out.command = turn.command;
  }
  out.startedAt = first ? turn.startedAt : section.startedAt;
  out.respondedAt = first ? turn.respondedAt : section.startedAt;
  out.endedAt = last ? turn.endedAt : section.endedAt;
  return out;
}

/** A section's identity for a ForEach key: its key and what its message would show differently */
function sectionSig(s: PlanSection): string {
  return `${s.key}|${s.startedAt ?? ''}:${s.endedAt ?? ''}|${s.blocks.map(blockSig).join(',')}|${s.plan !== undefined ? blockSig(s.plan) : ''}`;
}

/** One agent turn: its stretches (each a CodexMessage) with the plan cards between them, then the reply's actions */
@ComponentV2
export struct AgentMessage {
  @Provider('replyIndex') replyIndex: () => number = (): number => this.index;
  @Consumer('chatImages') chatImages: ChatImages = new ChatImages();
  @Param turn: Turn = { role: 'agent' };
  /**
   * The turn's place in the session, counted from its first turn whatever the view's window holds (fork from here, the
   * subagents announced in it), and the scope its fold choices are kept under
   */
  @Param index: number = 0;
  @Param scope: string = '';
  /**
   * What the turn reads from the view (subagents, controls, agent, which turn runs, which one Retry answers): observed,
   * since a row whose turn did not change keeps the params it was built with
   */
  @Param thread: ThreadContext = new ThreadContext();
  @Param now: () => number = () => Date.now();
  /** Fork and retry are offered when the chat wires them */
  @Param actions: boolean = false;
  @Event onPermission: (blockId: string, optionId: string) => void = (blockId: string, optionId: string) => {};
  @Event onBuild: (planId: string, optionId: string, configId: string, value: string) => void =
    (planId: string, optionId: string, configId: string, value: string) => {};
  @Event onFork: (turnIndex: number) => void = (turnIndex: number) => {};
  @Event onRetry: () => void = () => {};
  @Local shot: image.PixelMap | undefined = undefined;
  private sharing: boolean = false;

  // The turn owns the preview so it survives a replaced streaming paragraph.
  private share(selection?: ProseSelection): void {
    if (this.sharing) {
      return;
    }
    const payload = new SharePayload();
    payload.meta = shareMeta(this.thread.title, this.thread.agent, this.thread.controls, this.turnX());
    payload.selection = selection;
    if (selection === undefined) {
      payload.blocks = shareBlocks(this.turnX());
    }
    payload.cardWidth = Metrics.contentW;
    payload.images = this.chatImages;
    this.sharing = true;
    captureShare(this.getUIContext(), payload).then((picture: image.PixelMap | undefined) => {
      this.sharing = false;
      this.shot = picture;
    });
  }

  @Builder
  sharePreview() {
    SharePreview({ picture: this.shot, onClose: () => { this.shot = undefined; } })
  }

  turnX(): TurnX {
    return asTurn(this.turn);
  }

  /** This turn is the one running */
  get running(): boolean {
    return this.thread.live === this.index;
  }

  /** The view's subagents: every node, for counts and provenance; this turn's are those announced in it */
  get subagents(): SubagentSummary[] {
    return this.thread.subagents;
  }

  blocks(): Block[] {
    return (this.turn.blocks ?? []) as Block[];
  }

  @Computed
  get turnNodes(): SubagentSummary[] {
    return this.subagents.filter((n: SubagentSummary) => n.turnIndex === this.index);
  }

  @Computed
  get delegated(): Set<string> {
    return delegatedIds(this.blocks(), this.turnNodes, this.index === this.thread.partialTurn);
  }

  @Computed
  get placement(): Placement {
    return placeNodes(this.turnNodes, this.delegated);
  }

  /** The sidekick's model names for its relays, from the view's controls */
  @Computed
  get sidekick(): SidekickModels {
    return sidekickModels(this.thread.controls, this.thread.agent);
  }

  @Computed
  get sections(): PlanSection[] {
    return splitPlanSections(this.blocks(), this.delegated);
  }

  scopeKey(): string {
    return `${this.scope}:${this.index}`;
  }

  /**
   * Whether a stretch draws a message: a plan approval renders on its card, so a stretch holding nothing else while the
   * card waits has no working row to show; the last stretch still draws a live turn, an outcome or unplaced children
   */
  shows(section: PlanSection, i: number): boolean {
    const visible = section.blocks.some((b: Block) => b.type !== 'permission' || b.planId === undefined);
    const planWait = section.blocks.some((b: Block) => b.type === 'permission' && b.planId !== undefined);
    const last = i === this.sections.length - 1;
    return visible || (last && ((this.running && !planWait) || turnOutcome(this.turnX()) !== undefined ||
      this.placement.rest.length > 0));
  }

  approval(plan: Block): Block | undefined {
    return this.blocks().find((b: Block) => b.type === 'permission' && b.planId === plan.id);
  }

  /** An older settled reply in a chat opens and closes its action row on a tap; the newest one always shows it */
  revealable(): boolean {
    return this.actions && this.index !== this.thread.newest && showsTurnActions(this.turnX(), this.running);
  }

  /** The action row shows at rest on the newest reply, outside a chat, under the touch guide, or once tapped open */
  actionsShown(): boolean {
    return !this.actions || this.index === this.thread.newest || this.thread.touchGuide ||
      this.thread.revealed === this.index;
  }

  build() {
    Column({ space: Metrics.gap }) {
      ForEach(this.sections, (section: PlanSection, i: number) => {
        Column({ space: Metrics.gap }) {
          if (this.shows(section, i)) {
            CodexMessage({
              turn: sectionTurn(this.turnX(), section, i === 0, i === this.sections.length - 1),
              scopeKey: this.sections.length > 1 && i > 0 ? `${this.scopeKey()}/${section.key}` : this.scopeKey(),
              running: i === this.sections.length - 1 && this.running,
              now: this.now,
              rest: i === this.sections.length - 1 ? this.placement.rest : [],
              delegations: this.placement.byId,
              all: this.subagents,
              models: this.sidekick,
              onPermission: this.onPermission,
              onScreenshot: (selection: ProseSelection) => this.share(selection)
            })
          }
          if (section.plan !== undefined) {
            PlanDocumentCard({
              block: section.plan, permission: this.approval(section.plan), running: this.running,
              controls: this.thread.controls, agent: this.thread.agent,
              onBuild: (optionId: string, configId: string, value: string) =>
                this.onBuild(section.plan?.id ?? '', optionId, configId, value),
              onPermission: this.onPermission
            })
          }
        }
        .width('100%')
      }, (section: PlanSection) => sectionSig(section))
      if (showsTurnActions(this.turnX(), this.running)) {
        TurnActions({
          index: this.index, turn: this.turnX(), thread: this.thread,
          retry: this.thread.retry === this.index, actions: this.actions, shown: this.actionsShown(),
          onRetry: () => this.onRetry(), onFork: () => this.onFork(this.index), onShare: () => this.share()
        })
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
    .opacity(voiceFlight.agentOpacity(this.scope, this.index))
    .animation({ duration: voiceFlight.agentRevealMs(this.scope, this.index), curve: Curve.EaseOut })
    // Rows, links and buttons inside keep their own taps; a tap anywhere else on an older reply flips its action row
    .onClick(() => {
      if (this.revealable()) {
        this.thread.toggleReveal(this.index);
      }
    })
    .bindContentCover(this.shot !== undefined, this.sharePreview(), {
      modalTransition: ModalTransition.ALPHA,
      backgroundColor: Color.Black,
      onDisappear: () => { this.shot = undefined; }
    })
  }
}

/**
 * One stretch of a turn as its own message (CodexMessage): goal milestones, the process fold, notices, the reply,
 * permission cards (a plan's approval renders on the plan card) and the outcome row
 */
@ComponentV2
struct CodexMessage {
  @Param turn: TurnX = { role: 'agent' };
  @Param scopeKey: string = '';
  @Param running: boolean = false;
  @Param now: () => number = () => Date.now();
  /** The turn's children with no delegation row to sit at: they follow the process, before the reply */
  @Param rest: SubagentSummary[] = [];
  @Param delegations: Map<string, SubagentSummary[]> = new Map<string, SubagentSummary[]>();
  @Param all: SubagentSummary[] = [];
  @Param models: SidekickModels = new SidekickModels();
  @Event onPermission: (blockId: string, optionId: string) => void = (blockId: string, optionId: string) => {};
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;

  @Computed
  get split(): CodexSplit {
    // A call whose observation was lost reads as settled before anything groups or draws it
    return splitCodexBlocks((this.turn.blocks ?? []).map(observed), this.running);
  }

  hasTools(): boolean {
    return (this.turn.blocks ?? []).some((b: AgentBlock) => b.type === 'tool_call');
  }

  @Computed
  get steps(): Block[] {
    return visibleSteps(this.split.foldSteps(), processLook.hidden);
  }

  build() {
    Column({ space: Metrics.gap }) {
      // Goal milestones before anything else open the turn above the fold
      ForEach(this.split.goalsLead, (b: Block) => {
        GoalMilestone({ block: b })
      }, (b: Block) => blockSig(b))
      // The step kinds switched off leave the fold; the head still counts the whole turn
      OpeningProse({ split: this.split, onScreenshot: this.onScreenshot })
      if (this.split.showsProcess(this.turn, this.running, this.steps, this.hasTools(), !processLook.hidden.includes('commentary'))) {
        CodexFold({
          turn: this.turn, blocks: this.steps, running: this.running, hasTools: this.hasTools(), scopeKey: this.scopeKey,
          replyBelow: this.split.reply.length > 0, replying: this.split.reply[this.split.reply.length - 1]?.streaming === true, now: this.now, delegations: this.delegations, all: this.all, models: this.models, onPermission: this.onPermission
        })
      }
      ForEach(this.split.notices, (b: Block) => {
        NoticeRow({ block: b, scope: this.scopeKey, now: this.now })
      }, (b: Block) => blockSig(b))
      if (this.rest.length > 0) {
        SubagentGroup({ nodes: this.rest, all: this.all, now: this.now, models: this.models })
        ChildPermissions({ nodes: this.rest, all: this.all, onPermission: this.onPermission })
      }
      ForEach(this.split.reply, (b: Block) => {
        if ((b.markdown ?? '').trim().length > 0) {
          Prose({ markdown: b.markdown ?? '', streaming: b.streaming === true, streamBlock: b, onScreenshot: this.onScreenshot })
        }
      }, (b: Block, i: number) => `${i}:${blockSig(b)}`)
      // A compaction run after the reply was written: a status row under it, outside the fold
      ForEach(this.split.compactions, (b: Block) => {
        CompactionRow({ block: b })
      }, (b: Block) => blockSig(b))
      // Later milestones (paused, met, cleared …) close the reply they followed
      ForEach(this.split.goals, (b: Block) => {
        GoalMilestone({ block: b })
      }, (b: Block) => blockSig(b))
      ForEach(this.split.permissions.filter((b: Block) => b.planId === undefined), (b: Block) => {
        PermissionCard({ block: b, onPick: (optionId: string) => this.onPermission(b.id ?? '', optionId) })
      }, (b: Block) => blockSig(b))
      if (!this.running && turnOutcome(this.turn) !== undefined) {
        OutcomeRow({ turn: this.turn, outcome: turnOutcome(this.turn) ?? '' })
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
  }
}

@ComponentV2
struct OpeningProse {
  @Param split: CodexSplit = new CodexSplit();
  @Event onScreenshot: ((selection: ProseSelection) => void) | undefined = undefined;

  build() {
    ForEach(processLook.hidden.includes('commentary') ? [] : this.split.process.slice(0, this.split.openingCount()), (b: Block) => {
      if ((b.markdown ?? '').trim().length > 0) {
        Prose({ markdown: b.markdown ?? '', streaming: b.streaming === true, streamBlock: b, onScreenshot: this.onScreenshot })
      }
    }, (b: Block, i: number) => `${i}:${blockSig(b)}`)
  }
}

/** Below this a finished turn shows the bare Done label */
const HALF_SECOND_MS: number = 500;

/** A part's identity for a ForEach key */
function partSig(p: FoldPart): string {
  return `${p.kind}:${p.id}|${p.items.map(itemSig).join(',')}|${p.ids.join(',')}|${p.block !== undefined ? blockSig(p.block) : ''}`;
}

/**
 * The process fold: open while the turn works, closed once it is done; a tap on the head always wins (Turns.tsx
 * CodexFold). A turn with no process worth a head (a plain reply, or only a compaction status) shows no head. A steered
 * prompt and a delegation's rows stay in view while the parts around them fold
 */
@ComponentV2
struct CodexFold {
  @Param turn: TurnX = { role: 'agent' };
  @Param blocks: Block[] = [];
  @Param running: boolean = false;
  @Param hasTools: boolean = false;
  @Param scopeKey: string = '';
  /** The stretch's reply follows the fold: a steered prompt ending what the fold shows keeps the message gap above it */
  @Param replyBelow: boolean = false;
  @Param replying: boolean = false;
  @Param now: () => number = () => Date.now();
  @Param delegations: Map<string, SubagentSummary[]> = new Map<string, SubagentSummary[]>();
  @Param all: SubagentSummary[] = [];
  @Param models: SidekickModels = new SidekickModels();
  @Event onPermission: (blockId: string, optionId: string) => void = (blockId: string, optionId: string) => {};

  retired(): boolean {
    return !this.running && !this.hasTools && this.blocks.every((b: Block) => b.type === 'compaction');
  }

  /** Open while the turn works, or for good with the process kept open; a tap on the head still wins */
  auto(): boolean {
    return this.running || processLook.keepProcess;
  }

  open(): boolean {
    return this.retired() || folds.isOpen(`${this.scopeKey}:fold`, this.auto());
  }

  @Computed
  get parts(): FoldPart[] {
    return processParts(groupProcess(this.blocks));
  }

  foldable(): boolean {
    return this.parts.some((p: FoldPart) => p.kind === 'items');
  }

  /** The head: the Orb (or hand, plan, question) and the activity while live; a tick, ✗ or warning and the time once done */
  head(): RowSpec {
    const activity = liveActivity(this.turn, this.running && !this.open() ? this.blocks : undefined, this.replying);
    const outcome = turnOutcome(this.turn);
    const s = new RowSpec();
    s.height = WebMetrics.chatRow;
    s.iconTint = $r('app.color.fg2');
    if (!this.running) {
      s.icon = this.turn.stop === 'cancelled' ? 'x' : outcome !== undefined ? 'triangleAlert' : 'check';
    } else if (activity.lead === 'orb') {
      s.lead = 'orb';
    } else {
      s.icon = activity.lead === 'hand' ? 'hand' : activity.lead === 'question' ? 'messageCircleQuestion' : 'listTodo';
    }
    s.label = this.running ? activity.label : (outcome ?? t('turns.done'));
    s.shimmer = this.running && activity.active;
    s.target = activity.target;
    s.targetMono = activity.mono;
    s.liveCaption = this.running;
    const since = clockStart(this.turn);
    if (this.running && since !== undefined && activity.lead !== 'plan') {
      s.since = since;
      s.now = this.now;
    }
    // A turn that rounds to 0s shows the bare Done label, as the live counter stays hidden for its first second
    const end = this.turn.endedAt;
    if (!this.running && this.turn.startedAt !== undefined && end !== undefined && (since === undefined || end - since >= HALF_SECOND_MS)) {
      s.elapsed = elapsedLabel(this.turn);
    }
    if (this.foldable()) {
      s.chevron = 'right';
      s.open = this.open();
    }
    return s;
  }

  partTop(i: number): number {
    return this.retired() ? 0 : i === 0 ? Metrics.s1 : WebMetrics.processProseGap;
  }

  /** Space under a steered prompt: a message gap above the reply when it ends what the fold shows (Turns.tsx `steerTail`) */
  steerBottom(part: FoldPart): number {
    if (!this.replyBelow) return 0;
    // Closed, only the parts outside the reveals stay in view
    const shown = this.open() ? this.parts : this.parts.filter((p: FoldPart) => p.kind !== 'items');
    return shown.length > 0 && shown[shown.length - 1].id === part.id ? Metrics.msgGap - Metrics.gap : 0;
  }

  partBottom(i: number): number {
    return !this.retired() && i === this.parts.length - 1 ? WebMetrics.s1_5 : 0;
  }

  build() {
    if (!(this.retired() && this.blocks.length === 0)) {
      Column() {
        if (!this.retired()) {
          if (this.foldable()) {
            TapRow({ spec: this.head(), onTap: () => folds.toggle(this.getUIContext(), `${this.scopeKey}:fold`, this.auto()) })
          } else {
            AcpRow({ spec: this.head() })
          }
        }
        ForEach(this.parts, (part: FoldPart, i: number) => {
          if (part.kind === 'steer') {
            Column() {
              SteeredMessage({ block: part.block ?? { type: 'steer' } })
            }
            .padding({ top: WebMetrics.processProseGap, bottom: this.steerBottom(part) })
            .width('100%')
          } else if (part.kind === 'subagents') {
            Column() {
              DelegatedSubagents({
                ids: part.ids, delegations: this.delegations, all: this.all, now: this.now, models: this.models,
                onPermission: this.onPermission
              })
            }
            .padding({ top: WebMetrics.processProseGap })
            .width('100%')
          } else if (part.kind === 'media') {
            Column() {
              ImageResults({ block: part.block ?? { type: 'tool_call' } })
            }
            .padding({ top: Metrics.gap, bottom: this.partBottom(i) })
            .width('100%')
          } else if (this.open()) {
            Column() {
              ProcessHistory({ items: part.items, scope: this.scopeKey, now: this.now })
            }
            .padding({ top: this.partTop(i), bottom: this.partBottom(i) })
            .width('100%')
            .transition(TransitionEffect.OPACITY.animation({ duration: WebMetrics.foldMs, curve: Curve.Smooth }))
          }
        }, (part: FoldPart) => partSig(part))
      }
      .alignItems(HorizontalAlign.Start)
      .width('100%')
    }
  }
}

/** One LazyForEach row of a chat thread; long settled replies slice into head + pieces + tail */
export class ThreadRow {
  imageRefs: ImageRef[] = [];
  kind: string = '';
  key: string = '';
  turnAt: number = -1;
  pullInner: boolean = false;
  turn: Turn | undefined = undefined;
  queued?: QueuedPrompt[];
  split: CodexSplit | undefined = undefined;
  piece: ReplyPiece | undefined = undefined;
  markdown: string = '';
  hasTools: boolean = false;
}

interface SettledRows {
  at: number;
  hidden: string;
  nodes: SubagentSummary[];
  rows: ThreadRow[];
}

const settledRows: WeakMap<Turn, SettledRows> = new WeakMap<Turn, SettledRows>();
const nodesByTurn: WeakMap<SubagentSummary[], Map<number, SubagentSummary[]>> =
  new WeakMap<SubagentSummary[], Map<number, SubagentSummary[]>>();
const NO_NODES: SubagentSummary[] = [];

function groupNodes(nodes: SubagentSummary[]): Map<number, SubagentSummary[]> {
  const hit: Map<number, SubagentSummary[]> | undefined = nodesByTurn.get(nodes);
  if (hit !== undefined) return hit;
  const grouped: Map<number, SubagentSummary[]> = new Map<number, SubagentSummary[]>();
  for (const node of nodes) {
    let list: SubagentSummary[] | undefined = grouped.get(node.turnIndex);
    if (list === undefined) {
      list = [];
      grouped.set(node.turnIndex, list);
    }
    list.push(node);
  }
  nodesByTurn.set(nodes, grouped);
  return grouped;
}

/** Rows depend only on placement; the head observes current node details through ThreadContext. */
function sameNodeLayout(a: SubagentSummary[], b: SubagentSummary[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i: number = 0; i < a.length; i++) {
    if (a[i].id !== b[i].id || a[i].parentId !== b[i].parentId) return false;
  }
  return true;
}

function wholeTurnRow(turn: Turn, at: number, key: string): ThreadRow {
  const row: ThreadRow = new ThreadRow();
  row.kind = turn.role === 'user' ? 'user' : 'agentWhole';
  row.key = key;
  row.turnAt = at;
  row.turn = turn;
  return row;
}

/** Flattens a SessionView into LazyForEach rows, reusing the rows of each unchanged settled turn. */
export function buildThreadRows(view: SessionView | undefined, allSubagents: SubagentSummary[], hidden: string[], wireTurns: number): ThreadRow[] {
  const out: ThreadRow[] = [];
  if (view === undefined) {
    return out;
  }
  const ahead: number = earlierTurns(view);
  const cutBlocks: number = view.earlier?.blocks ?? 0;
  if (view.earlier !== undefined) {
    const lead: ThreadRow = new ThreadRow();
    lead.kind = 'earlier';
    lead.key = 'earlier';
    out.push(lead);
  }
  const turns: Turn[] = view.turns;
  const grouped: Map<number, SubagentSummary[]> = groupNodes(allSubagents);
  const hiddenSig: string = hidden.join('\u0000');
  for (let i: number = 0; i < turns.length; i++) {
    const turn: Turn = turns[i];
    const at: number = ahead + i;
    const isAgent: boolean = turn.role === 'agent';
    // A held prompt and its working row have no engine turn to fork or edit yet.
    if (i >= wireTurns) {
      const held = wholeTurnRow(turn, at, turnKey(turn, at));
      held.kind = 'held';
      out.push(held);
      continue;
    }
    if (isAgent && ((i === turns.length - 1 && liveTail(turns, view.running)) || (i === 0 && cutBlocks > 0))) {
      out.push(wholeTurnRow(turn, at, turnKey(turn, at)));
      continue;
    }
    const nodes: SubagentSummary[] = isAgent ? (grouped.get(at) ?? NO_NODES) : NO_NODES;
    let memo: SettledRows | undefined = settledRows.get(turn);
    if (memo === undefined || memo.at !== at || memo.hidden !== hiddenSig || !sameNodeLayout(memo.nodes, nodes)) {
      const key: string = turnKey(turn, at);
      const sliced: ThreadRow[] | undefined = isAgent ? sliceSettledHarmonyTurn(turn, at, key, nodes, hidden) : undefined;
      memo = { at: at, hidden: hiddenSig, nodes: nodes, rows: sliced ?? [wholeTurnRow(turn, at, key)] };
      settledRows.set(turn, memo);
    }
    for (const row of memo.rows) out.push(row);
  }

  const queued: QueuedPrompt[] = view.queued ?? [];
  if (queued.length > 0) {
    const q: ThreadRow = new ThreadRow();
    q.kind = 'queue';
    q.queued = queued;
    q.key = `queue:${view.id}:${queued.map((item: QueuedPrompt): string => `${item.id}:${item.sending === true}`).join(',')}`;
    q.turnAt = -2;
    out.push(q);
  }
  return out;
}

function sliceSettledHarmonyTurn(
  turn: Turn,
  at: number,
  baseKey: string,
  turnNodes: SubagentSummary[],
  hidden: string[],
): ThreadRow[] | undefined {
  const tx: TurnX = asTurn(turn);
  const blocks: Block[] = (turn.blocks ?? []) as Block[];
  const delegated: Set<string> = delegatedIds(blocks, turnNodes);
  const sections: PlanSection[] = splitPlanSections(blocks, delegated);
  if (sections.length !== 1 || sections[0].plan !== undefined) {
    return undefined;
  }
  const split = splitCodexBlocks(blocks.map(observed));
  if (split.reply.length === 0) {
    return undefined;
  }
  let hasMulti = false;
  const perBlock: Array<[Block, ReplyPiece[]]> = [];
  for (const b of split.reply) {
    const md = b.markdown ?? '';
    if (md.trim().length === 0) {
      continue;
    }
    const pieces = md.length >= REPLY_SPLIT_MINIMUM ? splitSettledReply(md) : [];
    if (pieces.length >= 2) {
      hasMulti = true;
    }
    perBlock.push([b, pieces]);
  }
  if (!hasMulti) {
    return undefined;
  }
  const placement = placeNodes(turnNodes, delegated);
  const hasTools = blocks.some((b: Block) => b.type === 'tool_call');
  const process = visibleSteps(split.process, hidden);
  const hasFold = hasTools || process.length > 0;
  const hasHead = split.goalsLead.length > 0 || hasFold || split.notices.length > 0 || placement.rest.length > 0;
  const hasTail = split.compactions.length > 0 || split.goals.length > 0 ||
    split.permissions.some((b: Block) => b.planId === undefined) || turnOutcome(tx) !== undefined ||
    showsTurnActions(tx, false);

  const rows: ThreadRow[] = [];
  let first = true;
  if (hasHead) {
    const r = new ThreadRow();
    r.kind = 'agentHead';
    r.key = `${baseKey}:h`;
    r.turnAt = at;
    r.pullInner = false;
    r.turn = turn;
    r.split = split;
    r.hasTools = hasTools;
    rows.push(r);
    first = false;
  }
  perBlock.forEach((entry: [Block, ReplyPiece[]], bIdx: number) => {
    const md = entry[0].markdown ?? '';
    const pieces = entry[1];
    if (pieces.length === 0) {
      const r = new ThreadRow();
      r.kind = 'agentReply';
      r.key = `${baseKey}:b${bIdx}:${first}`;
      r.turnAt = at;
      r.pullInner = !first;
      r.turn = turn;
      r.imageRefs = entry[0].images ?? [];
      r.markdown = md;
      rows.push(r);
      first = false;
    } else {
      pieces.forEach((p: ReplyPiece, pIdx: number) => {
        const r = new ThreadRow();
        r.kind = 'agentReply';
        r.key = `${baseKey}:b${bIdx}p${pIdx}:${first}`;
        r.turnAt = at;
        r.pullInner = !first;
        r.turn = turn;
        r.imageRefs = entry[0].images ?? [];
        r.piece = p;
        rows.push(r);
        first = false;
      });
    }
  });
  if (hasTail) {
    const r = new ThreadRow();
    r.kind = 'agentTail';
    r.key = `${baseKey}:t`;
    r.turnAt = at;
    r.pullInner = !first;
    r.turn = turn;
    r.split = split;
    rows.push(r);
  }
  return rows;
}

@ComponentV2
export struct AgentHeadItem {
  @Param turn: Turn = { role: 'agent' };
  @Param index: number = 0;
  @Param scope: string = '';
  @Param split: CodexSplit = new CodexSplit();
  @Param hasTools: boolean = false;
  @Param thread: ThreadContext = new ThreadContext();
  @Param now: () => number = () => Date.now();
  @Event onPermission: (blockId: string, optionId: string) => void = () => {};

  @Computed
  get sidekick(): SidekickModels {
    return sidekickModels(this.thread.controls, this.thread.agent);
  }

  @Computed
  get placement(): Placement {
    const nodes: SubagentSummary[] = groupNodes(this.thread.subagents).get(this.index) ?? NO_NODES;
    return placeNodes(nodes, delegatedIds((this.turn.blocks ?? []) as Block[], nodes));
  }

  build() {
    Column({ space: Metrics.gap }) {
      ForEach(this.split.goalsLead, (b: Block) => {
        GoalMilestone({ block: b })
      }, (b: Block) => blockSig(b))
      OpeningProse({ split: this.split })
      CodexFold({
        turn: asTurn(this.turn), blocks: visibleSteps(this.split.foldSteps(), processLook.hidden), running: false,
        hasTools: this.hasTools, scopeKey: `${this.scope}:${this.index}`, replyBelow: true, now: this.now,
        delegations: this.placement.byId, all: this.thread.subagents, models: this.sidekick, onPermission: this.onPermission
      })
      ForEach(this.split.notices, (b: Block) => {
        NoticeRow({ block: b, scope: `${this.scope}:${this.index}`, now: this.now })
      }, (b: Block) => blockSig(b))
      if (this.placement.rest.length > 0) {
        SubagentGroup({ nodes: this.placement.rest, all: this.thread.subagents, now: this.now, models: this.sidekick })
        ChildPermissions({ nodes: this.placement.rest, all: this.thread.subagents, onPermission: this.onPermission })
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
    .opacity(voiceFlight.agentOpacity(this.scope, this.index))
    .animation({ duration: voiceFlight.agentRevealMs(this.scope, this.index), curve: Curve.EaseOut })
    .onClick(() => {
      if (this.index !== this.thread.newest && showsTurnActions(asTurn(this.turn), false)) {
        this.thread.toggleReveal(this.index);
      }
    })
  }
}

@ComponentV2
export struct AgentReplyPieceItem {
  @Provider('replyIndex') replyIndex: () => number = (): number => this.index;
  @Consumer('chatImages') chatImages: ChatImages = new ChatImages();
  @Param imageRefs: ImageRef[] = [];
  @Param turn: Turn = { role: 'agent' };
  @Param index: number = 0;
  @Param piece: ReplyPiece | undefined = undefined;
  @Param markdown: string = '';
  @Param thread: ThreadContext = new ThreadContext();
  @Local shot: image.PixelMap | undefined = undefined;
  private sharing: boolean = false;

  private share(selection?: ProseSelection): void {
    if (this.sharing) {
      return;
    }
    const payload = new SharePayload();
    const tx = asTurn(this.turn);
    payload.meta = shareMeta(this.thread.title, this.thread.agent, this.thread.controls, tx);
    payload.selection = selection;
    if (selection === undefined) {
      payload.blocks = shareBlocks(tx);
    }
    payload.cardWidth = Metrics.contentW;
    payload.images = this.chatImages;
    this.sharing = true;
    captureShare(this.getUIContext(), payload).then((picture: image.PixelMap | undefined) => {
      this.sharing = false;
      this.shot = picture;
    });
  }

  @Builder
  sharePreview() {
    SharePreview({ picture: this.shot, onClose: () => { this.shot = undefined; } })
  }

  @Computed
  get blocks(): MdBlock[] {
    const piece: ReplyPiece | undefined = this.piece;
    return piece?.slice === undefined ? (piece?.blocks ?? []) : parseMarkdownSlice(piece.slice);
  }

  build() {
    Column() {
      if (this.piece !== undefined) {
        ProsePiece({
          blocks: this.blocks, imageRefs: this.imageRefs, firstInReply: this.piece.first,
          onScreenshot: (selection: ProseSelection) => this.share(selection)
        })
      } else {
        Prose({ markdown: this.markdown, imageRefs: this.imageRefs, streaming: false, onScreenshot: (selection: ProseSelection) => this.share(selection) })
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
    .onClick(() => {
      if (this.index !== this.thread.newest && showsTurnActions(asTurn(this.turn), false)) {
        this.thread.toggleReveal(this.index);
      }
    })
    .bindContentCover(this.shot !== undefined, this.sharePreview(), {
      modalTransition: ModalTransition.ALPHA,
      backgroundColor: Color.Black,
      onDisappear: () => { this.shot = undefined; }
    })
  }
}

@ComponentV2
export struct AgentTailItem {
  @Consumer('chatImages') chatImages: ChatImages = new ChatImages();
  @Param turn: Turn = { role: 'agent' };
  @Param index: number = 0;
  @Param split: CodexSplit = new CodexSplit();
  @Param thread: ThreadContext = new ThreadContext();
  @Param actions: boolean = true;
  @Event onPermission: (blockId: string, optionId: string) => void = () => {};
  @Event onFork: (turnIndex: number) => void = () => {};
  @Event onRetry: () => void = () => {};
  @Local shot: image.PixelMap | undefined = undefined;
  private sharing: boolean = false;

  private share(): void {
    if (this.sharing) {
      return;
    }
    const payload = new SharePayload();
    const tx = asTurn(this.turn);
    payload.meta = shareMeta(this.thread.title, this.thread.agent, this.thread.controls, tx);
    payload.blocks = shareBlocks(tx);
    payload.cardWidth = Metrics.contentW;
    payload.images = this.chatImages;
    this.sharing = true;
    captureShare(this.getUIContext(), payload).then((picture: image.PixelMap | undefined) => {
      this.sharing = false;
      this.shot = picture;
    });
  }

  @Builder
  sharePreview() {
    SharePreview({ picture: this.shot, onClose: () => { this.shot = undefined; } })
  }

  actionsShown(): boolean {
    return !this.actions || this.index === this.thread.newest || this.thread.touchGuide ||
      this.thread.revealed === this.index;
  }

  build() {
    Column({ space: Metrics.gap }) {
      ForEach(this.split.compactions, (b: Block) => {
        CompactionRow({ block: b })
      }, (b: Block) => blockSig(b))
      ForEach(this.split.goals, (b: Block) => {
        GoalMilestone({ block: b })
      }, (b: Block) => blockSig(b))
      ForEach(this.split.permissions.filter((b: Block) => b.planId === undefined), (b: Block) => {
        PermissionCard({ block: b, onPick: (optionId: string) => this.onPermission(b.id ?? '', optionId) })
      }, (b: Block) => blockSig(b))
      if (turnOutcome(asTurn(this.turn)) !== undefined) {
        OutcomeRow({ turn: asTurn(this.turn), outcome: turnOutcome(asTurn(this.turn)) ?? '' })
      }
      if (showsTurnActions(asTurn(this.turn), false)) {
        TurnActions({
          index: this.index, turn: asTurn(this.turn), thread: this.thread,
          retry: this.thread.retry === this.index, actions: this.actions, shown: this.actionsShown(),
          onRetry: () => this.onRetry(), onFork: () => this.onFork(this.index), onShare: () => this.share()
        })
      }
    }
    .alignItems(HorizontalAlign.Start)
    .width('100%')
    .onClick(() => {
      if (this.actions && this.index !== this.thread.newest && showsTurnActions(asTurn(this.turn), false)) {
        this.thread.toggleReveal(this.index);
      }
    })
    .bindContentCover(this.shot !== undefined, this.sharePreview(), {
      modalTransition: ModalTransition.ALPHA,
      backgroundColor: Color.Black,
      onDisappear: () => { this.shot = undefined; }
    })
  }
}
