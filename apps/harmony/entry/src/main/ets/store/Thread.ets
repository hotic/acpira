import { ConfigControl, earlierTurns, SessionControls, SessionOption, SessionView, SlashCommand, Turn, TurnSettings } from '../wire/Wire';
import { asView, SubagentHarness, SubagentSummary } from '../wire/Blocks';
import { isContextLengthError, liveTail, shortStop } from '../logic/Composing';
import { needsTakeOver } from '../logic/RunLocation';
import { accessibility } from '@kit.AccessibilityKit';

// What the chat's rows read from the view beyond their own turn (apps/ios Chat/ThreadItems.swift passes it per item).
// A turn row keeps its ForEach key while its turn object stays the same, and a kept child keeps the params it was built
// with (docs/dev/harmony.md), so these reach the rows through this observed object rather than through params: a patch
// that changes only the view's subagents, controls or running state still reaches the rows of kept turns.

/** Turn objects a patch kept keep their id, so their rows keep their keys; a new or changed turn gets a new one */
const turnIds: WeakMap<Turn, number> = new WeakMap<Turn, number>();
let lastTurnId: number = 0;

/**
 * The thread's ForEach key for `turn` at `i`: stable while the patch keeps the same object at the same place. `i` counts
 * from the session's first turn, not the view's: earlier turns loaded in front of a windowed view move no key
 */
export function turnKey(turn: Turn, i: number): string {
  let id = turnIds.get(turn);
  if (id === undefined) {
    id = ++lastTurnId;
    turnIds.set(turn, id);
  }
  return `${i}:${id}`;
}

const NO_SUBAGENTS: SubagentSummary[] = [];
const NO_COMMANDS: SlashCommand[] = [];
const TOUCH_GUIDE_REFRESH_MS: number = 5000;

function sameItems<T>(a: T[] | undefined, b: T[] | undefined, same: (left: T, right: T) => boolean): boolean {
  if (a === b) return true;
  if (a === undefined || b === undefined || a.length !== b.length) return false;
  for (let i: number = 0; i < a.length; i++) {
    if (!same(a[i], b[i])) return false;
  }
  return true;
}

function sameHarness(a: SubagentHarness | undefined, b: SubagentHarness | undefined): boolean {
  return a === b || (a !== undefined && b !== undefined && a.agent === b.agent && a.persona === b.persona &&
    a.mode === b.mode && a.thread === b.thread && a.round === b.round && a.sessionId === b.sessionId &&
    a.effort === b.effort && a.group === b.group);
}

function sameSubagent(a: SubagentSummary, b: SubagentSummary): boolean {
  // Structured card payloads are opaque here. A new payload must reach the row even when the summary is unchanged.
  return a === b || (a.id === b.id && a.parentId === b.parentId && a.turnIndex === b.turnIndex && a.title === b.title &&
    a.peer?.toolCallId === b.peer?.toolCallId && a.task === b.task && a.role === b.role && a.state === b.state && a.idle === b.idle && a.announcedAt === b.announcedAt &&
    a.endedAt === b.endedAt && a.model === b.model && a.activity === b.activity && a.result === b.result &&
    a.toolCount === b.toolCount && a.permissions === b.permissions && a.question === b.question && a.steps === b.steps &&
    sameHarness(a.harness, b.harness));
}

function sameOption(a: SessionOption, b: SessionOption): boolean {
  return a === b || (a.id === b.id && a.name === b.name && a.description === b.description && a.kind === b.kind &&
    a.group?.id === b.group?.id && a.group?.name === b.group?.name && a.source?.id === b.source?.id &&
    a.source?.name === b.source?.name && a.source?.kind === b.source?.kind);
}

function sameControl(a: ConfigControl, b: ConfigControl): boolean {
  return a === b || (a.id === b.id && a.name === b.name && a.category === b.category && a.type === b.type &&
    a.value === b.value && sameItems(a.options, b.options, sameOption));
}

function sameControls(a: SessionControls | undefined, b: SessionControls | undefined): boolean {
  return a === b || (a !== undefined && b !== undefined && a.modeId === b.modeId && a.modeConfigId === b.modeConfigId &&
    sameItems(a.modes, b.modes, sameOption) && sameItems(a.options, b.options, sameControl));
}

function sameCommands(names: string[], commands: SlashCommand[]): boolean {
  if (names.length !== commands.length) return false;
  for (let i: number = 0; i < names.length; i++) {
    if (names[i] !== commands[i].name) return false;
  }
  return true;
}

@ObservedV2
export class ThreadContext {
  /** Kept queue and reply rows must also follow ownership changes without a new turn. */
  @Trace readOnly: boolean = false;
  /** The view's subagents: every node, for counts and provenance */
  @Trace subagents: SubagentSummary[] = NO_SUBAGENTS;
  /** The session's controls (the plan card's execution model and the sidekick). */
  @Trace controls: SessionControls | undefined = undefined;
  @Trace agent: string = '';
  /** The session's title: a reply's screenshot names it */
  @Trace title: string = '';
  /** The agent's advertised command names: the prompt bubbles tint them */
  @Trace commands: string[] = [];
  /** The running turn's index, -1 while idle; like `retry`, counted from the session's first turn, as the rows' own */
  @Trace live: number = -1;
  /** The first turn when its launch rows may still be outside the loaded window. */
  @Trace partialTurn: number = -1;
  /** The failed turn Retry answers (TurnEdit.swift retryableTurn), -1 for none */
  @Trace retry: number = -1;
  /** The newest turn, counted like `live`: its reply keeps the action row at rest, older ones open theirs on a tap */
  @Trace newest: number = -1;
  /** The older reply whose action row a tap has opened (Cards.swift TurnReveal), -1 for none; another session closes it */
  @Trace revealed: number = -1;
  /** The screen reader's touch guide is on: a tap to open a row is no gesture it offers, so every reply keeps its row */
  @Trace touchGuide: boolean = false;
  private viewId: string = '';
  private view: SessionView | undefined = undefined;
  private guideCheckedAt: number = 0;

  /** A tap on an older reply: opens its action row, closes it again, or moves it there from another reply */
  toggleReveal(turn: number): void {
    this.revealed = this.revealed === turn ? -1 : turn;
  }

  /** The selections captured on the prompt a reply answers; `turn` counts from the session's first turn */
  promptSettings(turn: number): TurnSettings | undefined {
    if (this.view === undefined) {
      return undefined;
    }
    for (let i: number = turn - earlierTurns(this.view); i >= 0; i--) {
      if (this.view.turns[i]?.role === 'user') {
        return this.view.turns[i].settings;
      }
    }
    return undefined;
  }

  follow(view: SessionView | undefined): void {
    this.view = view;
    const viewId: string = view?.id ?? '';
    const switched: boolean = viewId !== this.viewId;
    if (switched) {
      this.viewId = viewId;
      this.revealed = -1;
    }
    // Each patch decodes fresh metadata; only changed values should wake rows observing the context.
    const subagents: SubagentSummary[] = view === undefined ? NO_SUBAGENTS : (asView(view).subagents ?? NO_SUBAGENTS);
    if (!sameItems(this.subagents, subagents, sameSubagent)) this.subagents = subagents;
    if (!sameControls(this.controls, view?.controls)) this.controls = view?.controls;
    const commands: SlashCommand[] = view?.commands ?? NO_COMMANDS;
    if (!sameCommands(this.commands, commands)) this.commands = commands.map((c: SlashCommand): string => c.name);
    this.agent = view?.agent ?? '';
    this.title = view?.title ?? '';
    const last: number = view !== undefined ? earlierTurns(view) + view.turns.length - 1 : -1;
    this.live = view !== undefined && liveTail(view.turns, view.running) ? last : -1;
    this.readOnly = needsTakeOver(view);
    this.retry = !this.readOnly && view !== undefined && retryable(view) ? last : -1;
    this.newest = last;
    this.partialTurn = view?.earlier !== undefined && view.earlier.blocks > 0 ? view.earlier.turns : -1;
    const now: number = Date.now();
    if (switched || now - this.guideCheckedAt >= TOUCH_GUIDE_REFRESH_MS) {
      this.guideCheckedAt = now;
      const guide: boolean = touchGuideOn();
      if (guide !== this.touchGuide) this.touchGuide = guide;
    }
  }
}

/** Whether the screen reader's touch guide is on; false where the module is missing (the Previewer) */
function touchGuideOn(): boolean {
  try {
    return accessibility.isOpenTouchGuideSync();
  } catch (e) {
    return false;
  }
}

/** Retry answers the last turn: an error that is not a context overflow, and that declares retry if it names remedies */
function retryable(view: SessionView): boolean {
  const turn = shortStop(view);
  if (turn === undefined || turn.stop !== 'error' || isContextLengthError(turn.error)) {
    return false;
  }
  const actions = turn.error?.actions;
  return actions === undefined || actions.includes('retry');
}
