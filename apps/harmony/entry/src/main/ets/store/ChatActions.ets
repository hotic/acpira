import {
  AgentBlock, AgentInfo, Attachment, earlierTurns, QuestionAnswer, SessionSummary, SessionView, Turn, viewWithTurns
} from '../wire/Wire';
import { WebviewMsg } from '../wire/EngineClient';
import { lockNotice, needsTakeOver, resolveRunLocation, sharedDevice, watchDraft } from '../logic/RunLocation';
import { ProjectFile } from './ProjectFile';
import { hasLiveBranchRoot, stripForkPrefix } from './SessionLogic';
import { t } from './L10n';

/** The fork menu's agents: the session's own first, then the launchable ones (turnActionHelpers.ts forkTargets). */
export function forkTargetsOf(agents: AgentInfo[], open: AgentInfo[], current: string): AgentInfo[] {
  const own = open.find((a: AgentInfo) => a.id === current) ?? agents.find((a: AgentInfo) => a.id === current);
  return own === undefined ? open : [own].concat(open.filter((a: AgentInfo) => a.id !== current));
}

function isCompactPrompt(turn: Turn | undefined): boolean {
  if (turn === undefined || turn.role !== 'user') return false;
  const text = (turn.text ?? '').trim();
  return text === '/compact' || text.startsWith('/compact ') || text.startsWith('/compact\n') || text.startsWith('/compact\t');
}

function joinsReply(turn: Turn | undefined): boolean {
  if (turn === undefined || turn.role !== 'user' || turn.auto !== true) return false;
  const r = turn.autoReason;
  return r === 'accountSwitch' || r === 'retry' || r === 'gate' || r === 'subagents' || (r === 'goal' && turn.goalContinue === true);
}

/** Session-global index of the last turn in `view` that offers Fork (rust `session_manager::fork::last_forkable_turn`). */
export function lastForkableTurn(view: SessionView): number | undefined {
  const turns = view.turns;
  if (turns.length === 0) return undefined;
  const last = turns.length - 1;
  const base = earlierTurns(view);
  for (let i = last; i >= 0; i--) {
    const turn = turns[i];
    if (turn.role !== 'agent') continue;
    if (view.running && i === last) continue;
    if (isCompactPrompt(i > 0 ? turns[i - 1] : undefined)) continue;
    if (joinsReply(i + 1 < turns.length ? turns[i + 1] : undefined)) continue;
    const blocks = turn.blocks ?? [];
    const hasContent = blocks.some((b: AgentBlock) => b.type !== 'notice' && b.type !== 'goal' && b.type !== 'compaction');
    const cancelledWithStats = turn.stop === 'cancelled' && ((turn.startedAt !== undefined && turn.endedAt !== undefined) || turn.usage !== undefined);
    const shortStop = turn.stop === 'error' || turn.stop === 'refusal' || turn.stop === 'max_tokens' || turn.stop === 'max_turn_requests';
    if (hasContent || cancelledWithStats || shortStop) return base + i;
  }
  return undefined;
}

/** The open chat as its actions and its composer read it, and their way to the engine. */
export interface ChatHost {
  readonly live: boolean;
  readonly view: SessionView | undefined;
  post(message: WebviewMsg): void;
  send(text: string, attachments?: Attachment[]): void;
  /** The demo has no engine to answer an action: the chat on screen takes the outcome here */
  showDemo(view: SessionView): void;
}

/** A fork also moves the chat page to the session it makes */
export interface ChatActionsHost extends ChatHost {
  readonly engineFeatures: string[];
  readonly agents: AgentInfo[];
  readonly summaries: SessionSummary[];
  toast: string | undefined;
  heldView(id: string): SessionView | undefined;
  requestFork(id: string, turnIndex?: number, agent?: string, branch?: boolean, excerpt?: string): void;
  openDemoFork(fork: SessionView, branchOf?: string, excerpt?: string): void;
}

/** What the open chat's cards, docks and stop button ask of its session. */
export class ChatActions {
  readonly file: ProjectFile = new ProjectFile();
  private readonly host: ChatActionsHost;
  private forkSeq: number = 0;

  constructor(host: ChatActionsHost) {
    this.host = host;
  }

  private actionable(): SessionView | undefined {
    const view = this.host.view;
    return needsTakeOver(view) ? undefined : view;
  }

  permission(blockId: string, optionId: string): void {
    const view = this.actionable();
    if (view !== undefined) {
      this.host.post({ type: 'permission', sessionId: view.id, blockId: blockId, optionId: optionId });
    }
  }

  stop(): void {
    const view = this.actionable();
    if (view !== undefined) {
      this.host.post({ type: 'stop', sessionId: view.id });
    }
  }

  /** A saved plan's Build: the approval option it answers (if any) and the execution model picked on the card */
  buildPlan(planId: string, optionId: string, configId: string, value: string): void {
    const view = this.actionable();
    if (view === undefined) {
      return;
    }
    const message: WebviewMsg = { type: 'buildPlan', sessionId: view.id, planId: planId };
    if (optionId.length > 0) {
      message.optionId = optionId;
    }
    if (configId.length > 0 && value.length > 0) {
      message.model = { configId: configId, value: value };
    }
    this.host.post(message);
  }

  /** Retry: the failed turn goes, its prompt runs again (`retryTurn`) */
  retry(): void {
    const view = this.actionable();
    if (view === undefined) {
      return;
    }
    if (this.host.live) {
      this.host.post({ type: 'retryTurn', sessionId: view.id });
      return;
    }
    const turns = view.turns.slice();
    if (turns.length < 2 || turns[turns.length - 1].role !== 'agent' || turns[turns.length - 2].role !== 'user') {
      return;
    }
    turns.pop();
    const prompt = turns.pop() as Turn;
    this.host.showDemo(viewWithTurns(view, turns));
    this.host.send(prompt.text ?? '', prompt.attachments ?? []);
  }

  /** Continue after a limit: a follow-up asking the agent to carry on */
  carryOn(): void {
    this.host.send(t('alert.continueText'));
  }

  /** /compact (the ring's card, a context that no longer fits) */
  compact(): void {
    const view = this.actionable();
    if (view === undefined) {
      return;
    }
    if (this.host.live) {
      this.host.post({ type: 'compact', sessionId: view.id });
      return;
    }
    if (view.running) {
      return;
    }
    const prompt: Turn = { role: 'user', text: '/compact', auto: true };
    const done: Turn = { role: 'agent', stop: 'end_turn', blocks: [{ type: 'compaction', status: 'completed' }] };
    const next = viewWithTurns(view, view.turns.concat([prompt, done]));
    if (view.usage !== undefined) {
      next.usage = { used: view.usage.used, size: view.usage.size, compactedFrom: view.usage.used };
    }
    this.host.showDemo(next);
  }

  /** A question answered or skipped: it closes, and its card leaves the dock */
  answer(blockId: string, answers: Record<string, QuestionAnswer>, skipped: boolean): void {
    const view = this.actionable();
    if (view === undefined) {
      return;
    }
    if (this.host.live) {
      const none: Record<string, QuestionAnswer> = {};
      this.host.post({
        type: 'answer', sessionId: view.id, blockId: blockId, answers: skipped ? none : answers,
        skip: skipped ? true : undefined
      });
      return;
    }
    this.host.showDemo(viewWithTurns(view, view.turns.map((turn: Turn) => {
      if (turn.role !== 'agent' || !(turn.blocks ?? []).some((b: AgentBlock) => b.id === blockId)) {
        return turn;
      }
      const out: Turn = {
        role: turn.role, id: turn.id, stop: turn.stop, startedAt: turn.startedAt, endedAt: turn.endedAt, error: turn.error,
        blocks: (turn.blocks ?? []).map((b: AgentBlock) => {
          if (b.id !== blockId) {
            return b;
          }
          const settled: AgentBlock = {
            type: b.type, id: b.id, message: b.message, questions: b.questions, outcome: skipped ? 'skipped' : 'answered'
          };
          return settled;
        })
      };
      return out;
    })));
  }

  /** A goal control (Goal.tsx): pause / resume / clear */
  goal(action: string): void {
    const view = this.actionable();
    if (view === undefined) {
      return;
    }
    if (this.host.live) {
      this.host.post({ type: 'goal', sessionId: view.id, action: action });
      return;
    }
    const goal = view.goal;
    const next = viewWithTurns(view, view.turns);
    if (action === 'clear' || goal === undefined) {
      next.goal = undefined;
    } else {
      next.goal = {
        objective: goal.objective, status: action === 'pause' ? 'paused' : 'active', iterations: goal.iterations,
        tokenBudget: goal.tokenBudget, tokensUsed: goal.tokensUsed, timeUsedSeconds: goal.timeUsedSeconds
      };
    }
    this.host.showDemo(next);
  }

  supportsForkLatest(): boolean {
    return !this.host.live || this.host.engineFeatures.includes('forkLatest');
  }

  supportsForkBranch(): boolean {
    return !this.host.live || this.host.engineFeatures.includes('forkBranch');
  }

  supportsDetachBranch(): boolean {
    return !this.host.live || this.host.engineFeatures.includes('detachBranch');
  }

  canForkSession(id: string): boolean {
    if (this.supportsForkLatest()) return true;
    const view = this.host.heldView(id);
    return view !== undefined && lastForkableTurn(view) !== undefined;
  }

  /** A shared copy uses the header's destination. A native session lock stays on its own engine. */
  takeOver(): void {
    const view = this.host.view;
    if (view === undefined || !(watchDraft(view)?.canTakeOver || (lockNotice(view) && view.canTakeOver))) return;
    const device = sharedDevice(view);
    if (device !== undefined && resolveRunLocation(view.cwd, view.remoteAuth !== undefined, view.agent,
      this.host.agents, undefined, device)?.canTakeOverLocal) {
      this.takeOverLocal(view.id);
      return;
    }
    if (this.host.live) this.host.post({ type: 'takeOverSession', sessionId: view.id });
    else this.host.showDemo(this.readyDemo(view, view.turns));
  }

  /** Retry opening the locked session without ending the other engine's agent. */
  restart(): void {
    const view = this.host.view;
    if (view === undefined || view.status !== 'error' || !lockNotice(view)) return;
    if (this.host.live) this.host.post({ type: 'retry', sessionId: view.id });
    else this.host.showDemo(this.readyDemo(view, view.turns));
  }

  /** Move an SSH host-run session onto the directly connected computer with the same id */
  takeOverLocal(id: string): void {
    const view = this.host.heldView(id);
    if (view?.runDevice?.state === 'disconnected') return;
    if (this.host.live) {
      this.host.post({ type: 'takeOverSession', sessionId: id, local: true });
      return;
    }
    if (view === undefined) return;
    const next = this.readyDemo(view, view.turns);
    next.remoteAuth = undefined;
    this.host.showDemo(next);
  }

  private readyDemo(view: SessionView, turns: Turn[]): SessionView {
    const next = viewWithTurns(view, turns);
    next.status = 'ready';
    next.runDevice = undefined;
    next.standbyCopy = undefined;
    next.canTakeOver = undefined;
    next.error = undefined;
    next.errorNote = undefined;
    return next;
  }

  /** Fork `id` from its last forkable reply (used by session list long-press and chat header menus). */
  forkSession(id: string, agent?: string, branch?: boolean): void {
    if (this.host.live) {
      if (branch === true && !this.supportsForkBranch()) {
        this.host.toast = t('host.forkBranchUnsupported', new Map<string, string>([['host', t('host.sessionCopyAnother')]]));
        return;
      }
      if (this.supportsForkLatest()) {
        this.host.requestFork(id, undefined, agent, branch);
        return;
      }
      const view = this.host.heldView(id);
      if (view === undefined) {
        this.host.toast = t('host.forkEmpty');
        return;
      }
      const index = lastForkableTurn(view);
      if (index === undefined) {
        this.host.toast = t(view.running ? 'host.forkRunning' : 'host.forkEmpty');
        return;
      }
      this.host.requestFork(id, index, agent, branch);
      return;
    }
    const view = this.host.heldView(id);
    if (view === undefined) {
      this.host.toast = t('host.forkEmpty');
      return;
    }
    const index = lastForkableTurn(view);
    if (index === undefined) {
      this.host.toast = t(view.running ? 'host.forkRunning' : 'host.forkEmpty');
      return;
    }
    this.finishDemoFork(view, index - earlierTurns(view), agent, branch);
  }

  /**
   * Fork from a turn (`turnIndex` counted from the session's first turn): a new session holding the transcript up to
   * and including it, opened in place of this one
   */
  fork(turnIndex: number, agent?: string, branch?: boolean, excerpt?: string): void {
    const view = this.host.view;
    const at = turnIndex - earlierTurns(view);
    if (view === undefined || at < 0 || at >= view.turns.length) {
      return;
    }
    if (this.host.live) {
      if (branch === true && !this.supportsForkBranch()) {
        this.host.toast = t('host.forkBranchUnsupported', new Map<string, string>([['host', t('host.sessionCopyAnother')]]));
        return;
      }
      // The engine shows the fork it made: the chat opens on it (`session`, as a new session's)
      this.host.requestFork(view.id, turnIndex, agent, branch, excerpt);
      return;
    }
    this.finishDemoFork(view, at, agent, branch, excerpt);
  }

  private finishDemoFork(view: SessionView, at: number, agent?: string, branch?: boolean, excerpt?: string): void {
    const fork = this.readyDemo(view, view.turns.slice(0, at + 1));
    const source = this.host.summaries.find((s: SessionSummary) => s.id === view.id);
    const liveRoot = hasLiveBranchRoot(source, this.host.summaries);
    const branchOf = branch === true ? ((liveRoot ? source?.branchOf : undefined) ?? view.id) : undefined;
    fork.id = `demo-fork-${++this.forkSeq}`;
    fork.agent = agent ?? view.agent;
    const localizedPrefix = t('session.forkTitle', new Map<string, string>([['title', '']]));
    const keepTitle = (branch === true && liveRoot) || stripForkPrefix(view.title, localizedPrefix) !== view.title.trim();
    fork.title = keepTitle
      ? view.title
      : t('session.forkTitle', new Map<string, string>([['title', view.title]]));
    fork.running = false;
    fork.queued = undefined;
    fork.forkedFrom = { sessionId: view.id, turnIndex: earlierTurns(view) + at };
    this.host.openDemoFork(fork, branchOf, excerpt);
  }
}
