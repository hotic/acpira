import {
  AgentBlock, Attachment, earlierTurns, QuestionAnswer, SessionView, Turn, viewWithTurns
} from '../wire/Wire';
import { WebviewMsg } from '../wire/EngineClient';
import { t } from './L10n';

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
  requestFork(id: string, turnIndex: number, agent?: string): void;
  openDemoFork(fork: SessionView): void;
}

/** What the open chat's cards, docks and stop button ask of its session. */
export class ChatActions {
  private readonly host: ChatActionsHost;
  private forkSeq: number = 0;

  constructor(host: ChatActionsHost) {
    this.host = host;
  }

  permission(blockId: string, optionId: string): void {
    const view = this.host.view;
    if (view !== undefined) {
      this.host.post({ type: 'permission', sessionId: view.id, blockId: blockId, optionId: optionId });
    }
  }

  stop(): void {
    const view = this.host.view;
    if (view !== undefined) {
      this.host.post({ type: 'stop', sessionId: view.id });
    }
  }

  /** A saved plan's Build: the approval option it answers (if any) and the execution model picked on the card */
  buildPlan(planId: string, optionId: string, configId: string, value: string): void {
    const view = this.host.view;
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
    const view = this.host.view;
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
    const view = this.host.view;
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
    const view = this.host.view;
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
    const view = this.host.view;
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

  /**
   * Fork from a turn (`turnIndex` counted from the session's first turn): a new session holding the transcript up to
   * and including it, opened in place of this one
   */
  fork(turnIndex: number, agent?: string): void {
    const view = this.host.view;
    const at = turnIndex - earlierTurns(view);
    if (view === undefined || at < 0 || at >= view.turns.length) {
      return;
    }
    if (this.host.live) {
      // The engine shows the fork it made: the chat opens on it (`session`, as a new session's)
      this.host.requestFork(view.id, turnIndex, agent);
      return;
    }
    const fork = viewWithTurns(view, view.turns.slice(0, at + 1));
    fork.id = `demo-fork-${++this.forkSeq}`;
    fork.agent = agent ?? view.agent;
    fork.title = t('session.forkTitle', new Map<string, string>([['title', view.title]]));
    fork.running = false;
    fork.queued = undefined;
    this.host.openDemoFork(fork);
  }
}
