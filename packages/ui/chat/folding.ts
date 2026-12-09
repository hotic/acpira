import { isSessionTool, sessionRead, splitSessionTarget, type SessionRead } from '@acpira/shared/sessionLinks';
import type { AgentBlock, AgentTurn, CompactionBlock, GoalBlock, NoticeBlock, PermissionBlock, TextBlock, ToolCallBlock, ToolKind } from '@acpira/shared/transcript';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { getLocale, t } from '../i18n';
import { commandDuration } from './commandDuration';
import { planApprovalTitle } from './permissionOptions';
import { visibleToolContents } from './toolDetails';
import { isImageResultBlock } from '@acpira/shared/imageTools';
import type { Appearance } from '@acpira/shared/appearance';
import { computerApp, computerNote, isComputerTool } from './computerTools';

// The kinds of process step the reader can leave out of a turn (Appearance `show*`). Everything else always shows:
// plans, questions, notices, steered prompts, delegations, and a call whose result is a picture or a widget
export type StepKind = 'thought' | 'commentary' | 'read' | 'command' | 'edit' | 'other';

// `text` counts as commentary: callers pass process blocks only, never the reply
export function stepKind(b: AgentBlock): StepKind | undefined {
  if (b.type === 'thought') return 'thought';
  if (b.type === 'text') return 'commentary';
  if (b.type !== 'tool_call' || b.subagentId !== undefined) return;
  const shown: boolean = isImageResultBlock(b);
  if (shown) return;
  if (b.kind === 'think') return 'thought';
  if (b.kind === 'read' || b.kind === 'search' || b.kind === 'fetch' || isSessionTool(b)) return 'read';
  if (b.kind === 'execute' || b.verbKey === 'verb.wait') return 'command';
  if (b.kind === 'edit' || b.kind === 'delete' || b.kind === 'move') return 'edit';
  return 'other';
}

const STEP_AXES: [StepKind, 'showThoughts' | 'showCommentary' | 'showReads' | 'showCommands' | 'showEdits' | 'showOtherTools'][] = [
  ['thought', 'showThoughts'], ['commentary', 'showCommentary'], ['read', 'showReads'], ['command', 'showCommands'], ['edit', 'showEdits'], ['other', 'showOtherTools'],
];

// The process blocks left after the hidden kinds; the same array when nothing is hidden, so memo chains hold
export function visibleSteps<B extends AgentBlock>(blocks: B[], a: Appearance): B[] {
  if (a.showThoughts !== 'off' && a.showCommentary !== 'off' && a.showReads !== 'off'
    && a.showCommands !== 'off' && a.showEdits !== 'off' && a.showOtherTools !== 'off') return blocks;
  const hidden = new Set<StepKind>();
  for (const [kind, axis] of STEP_AXES) if (a[axis] === 'off') hidden.add(kind);
  return blocks.filter(b => { const kind = stepKind(b); return !kind || !hidden.has(kind); });
}

// Thinking and to-do bookkeeping between closing paragraphs do not end the reply; in a foldable turn they join
// the process fold instead, so a summary followed by one more thought and a short coda stays visible as a whole.
const TAIL_PROCESS: ReadonlySet<AgentBlock['type']> = new Set<AgentBlock['type']>(['thought', 'plan']);

// A notice that only informs: nothing to act on and no known transient cause
function isAdvisory(b: NoticeBlock) {
  return b.severity === 'warning' && b.category === 'unknown' && b.actions.length === 0;
}

// ACP has no final/commentary distinction: the text after the last action stays outside the process fold.
// If another action arrives, that text becomes process history on the next render.
// Turns without tool calls render flat and chronological, so there only the trailing text run is the reply.
// The open question card is pinned above the composer; a resolved one stays in the process history
// at the point where it was asked, so the answers read in sequence with the actions around them.
// `live`: the turn is still running. Its blocks then keep arrival order: a thought after the trailing text is the
// agent working again (Claude writes a hand-off, then thinks over a background subagent's report), and joining the
// fold it rendered above the text it follows. The open fold shows that text in place, and once the turn settles a
// thought between closing paragraphs joins the fold again so summary and coda read as one reply
export function splitCodexBlocks(blocks: AgentBlock[], live = false) {
  const n = blocks.length;
  // Goal milestones are status rows too: the ones before any other content (a `/goal` prompt's own "Goal set") open
  // the turn above the fold, the ones after the last action (met, cleared …) follow the reply. A milestone that more
  // actions follow (a `/goal` steered into a running turn) keeps its place in the process history; lifted out, it would
  // sit under the whole live process until the turn ends.
  const isAction = (b: AgentBlock) => b.type !== 'goal' && b.type !== 'text' && b.type !== 'permission' && b.type !== 'notice' && (b.type !== 'question' || !!b.outcome);
  // A compaction after the reply (the built-in agent's threshold compaction once the last call is answered) or after
  // trailing work with no reply is upkeep for the next turn, not work the reply came out of: counted as an action it
  // turned the whole reply into process history, and a collapsed fold showed nothing of it. It follows as a status row
  // instead; a compaction before the reply text stays in the process where it happened, and a compaction-only turn
  // keeps its row in place
  let lastWork = n - 1;
  while (lastWork >= 0 && (!isAction(blocks[lastWork]!) || blocks[lastWork]!.type === 'compaction')) lastWork--;
  let firstReply = -1;
  for (let i = lastWork + 1; i < n; i++) {
    if (blocks[i]!.type === 'text') { firstReply = i; break; }
  }
  const upkeepAfter = firstReply >= 0 ? firstReply : lastWork >= 0 ? lastWork : n;
  let firstOther = -1;
  for (let i = 0; i < n; i++) {
    if (blocks[i]!.type !== 'goal') { firstOther = i; break; }
  }
  let lastAction = n - 1;
  while (lastAction >= 0) {
    const b = blocks[lastAction]!;
    if (isAction(b) && !(b.type === 'compaction' && lastAction > upkeepAfter)) break;
    lastAction--;
  }

  // AIR sessionFailure notices are status rows, not process detail: they never fold away under tools. An advisory
  // (warning, category unknown, no remedy) is the exception: codex-acp sends "Heads up: Long threads and multiple
  // compactions …" after every automatic compaction inside a turn, each under a new id, and lifted out they would
  // stack under the live fold for the rest of the turn, so they keep their place after the compaction row instead.
  // A retry row is process too: a step of the work like a tool call, folding away with it once the turn is done
  const permissions: PermissionBlock[] = [];
  const notices: NoticeBlock[] = [];
  const goalsLead: GoalBlock[] = [];
  const goals: GoalBlock[] = [];
  const compactions: CompactionBlock[] = [];
  const content: AgentBlock[] = [];
  let foldable = false;
  for (let i = 0; i < n; i++) {
    const b = blocks[i]!;
    switch (b.type) {
      case 'permission':
        permissions.push(b);
        break;
      case 'notice':
        if (!isAdvisory(b) && !b.retry) notices.push(b);
        else content.push(b);
        break;
      case 'compaction':
        if (i > upkeepAfter) compactions.push(b);
        else content.push(b);
        break;
      case 'goal':
        if (firstOther < 0 || i < firstOther) goalsLead.push(b);
        else if (i > lastAction) goals.push(b);
        else content.push(b);
        break;
      case 'question':
        if (b.outcome) content.push(b);
        break;
      case 'tool_call':
        foldable = true;
        content.push(b);
        break;
      default:
        content.push(b);
        break;
    }
  }

  let end = content.length;
  while (end > 0) {
    const type = content[end - 1]!.type;
    if (type === 'text' || (foldable && !live && TAIL_PROCESS.has(type))) end--;
    else break;
  }
  const process: AgentBlock[] = [];
  const reply: TextBlock[] = [];
  // Explicit source phases win; unannotated ACP text keeps the trailing-text heuristic.
  for (let i = 0; i < content.length; i++) {
    const b = content[i]!;
    if (b.type === 'text') {
      if (i < end) {
        if (b.phase === 'final') reply.push(b);
        else process.push(b);
      } else if (b.phase === 'commentary') {
        process.push(b);
      } else {
        reply.push(b);
      }
    } else {
      process.push(b);
    }
  }
  return { process, reply, permissions, notices, goalsLead, goals, compactions };
}

const FOLD_KEY: Record<ToolCallBlock['status'], MsgKey> = {
  pending: 'fold.queued',
  in_progress: 'fold.pending',
  completed: 'fold.done',
  failed: 'fold.failed',
  cancelled: 'fold.cancelled',
};

export function toolVerb(block: ToolCallBlock, status = block.status): string {
  if (block.observation === 'unknown') return t('observation.unknownTool');
  // Stored verbs use the host locale at creation time; render from semantic kind, or from verbKey when the verb came from the tool's identity.
  // An MCP call uses the generic Call verb; the row puts the tool name first and the server as a muted aside
  const verb = block.mcpServer && !block.verbKey ? t('verb.call')
    : t(block.verbKey ?? (isWorkflowRun(block) ? 'verb.workflow' : `verb.${block.kind}`));
  return t(FOLD_KEY[status], { verb });
}

// A skill load (`verb.skill`): one row naming the skill, whichever agent ran it
export function isSkillTool(block: ToolCallBlock): boolean {
  return block.verbKey === 'verb.skill';
}

// Claude's Workflow tool reaches the transcript as a generic `other` call titled "Workflow"; its async task says what
// it is and names the run. Read here rather than in the engine so transcripts stored before this render the same way
export function isWorkflowRun(block: ToolCallBlock): boolean {
  return block.asyncTask?.taskType === 'workflow';
}

// Only mode-switch headings are adapter UI; commands and file targets stay verbatim.
export function toolTarget(block: ToolCallBlock): string | undefined {
  // Older transcripts may retain the adapter's generic patch title (or its stripped "s").
  if (block.kind === 'edit') {
    const paths = [...new Set(visibleToolContents(block).flatMap(c => c.type === 'diff' && c.source?.path ? [c.source.path] : []))];
    if (paths.length) return paths.map(path => path.split(/[\\/]/).pop()).join(', ');
  }
  if (isWorkflowRun(block)) return block.asyncTask!.name ?? block.target;
  // A computer row names the app, or the step note when there is no app (Codex cua_repl)
  if (isComputerTool(block)) return computerApp(block) ?? computerNote(block);
  // A session tool's session shows as its title on the row (ToolCall SessionToolTarget); this is the rest: a read's turns, a search's query
  if (isSessionTool(block)) {
    const { rest } = splitSessionTarget(block.target);
    return block.verbKey === 'verb.readSession' ? sessionReadLabel(sessionRead(rest)) : rest;
  }
  return block.kind === 'switch_mode' && block.target && !block.targetMono
    ? planApprovalTitle(block.target, getLocale()) : clampTarget(block.target);
}

// Longest unbroken run a target keeps; the rest of the run becomes an ellipsis. An agent writing a file as base64 through
// `echo '…' >> file` sends 64 KB single-word commands, and WebKit stalled for seconds laying one out in the wrapped
// command card (each row's truncated copy cost too). Runs this long are never read, and normal scripts, heredocs
// included, break at whitespace well before it
const TARGET_RUN_MAX = 1000;
const LONG_RUN = new RegExp(`\\S{${TARGET_RUN_MAX + 1},}`, 'g');
export function clampTarget<T extends string | undefined>(target: T): T {
  if (!target || target.length <= TARGET_RUN_MAX) return target;
  return target.replace(LONG_RUN, run => run.slice(0, TARGET_RUN_MAX) + '…') as T;
}

// A short run of turns is listed ("turns 2, 3"); only a long one shows as a span
const LISTED_ON_ROW = 5;

export function sessionReadLabel(read: SessionRead): string {
  if (read.type === 'outline') return t('tool.sessionOutline');
  if (read.type === 'from') return t('tool.sessionTurnsFrom', { n: read.from });
  const [from, to] = read.type === 'span' ? [read.from, read.to] : [read.turns[0]!, read.turns.at(-1)!];
  return t('tool.sessionTurns', { range: read.type === 'turns' && read.turns.length <= LISTED_ON_ROW ? read.turns.join(t('turns.nameSep')) : `${from}–${to}` });
}

export interface FoldActivity {
  kind: ToolKind | 'compaction';
  label: string;
  target?: string;
  mono?: boolean;
  active?: boolean;
}

export function foldActivity(turn: AgentTurn): FoldActivity {
  if (turn.observation === 'unknown') return { kind: 'other', label: t('observation.unknownTurn') };
  if (turn.blocks.some(b => b.type === 'permission')) return { kind: 'other', label: t('host.awaitingApproval') };
  if (turn.blocks.some(b => b.type === 'question' && !b.outcome)) return { kind: 'other', label: t('host.awaitingAnswers') };
  // Concurrent calls can finish out of order; a newer completed call must not hide an active one.
  // A command parked in the background keeps running on its own and is never the agent's current action.
  for (let i = turn.blocks.length - 1; i >= 0; i--) {
    const b = turn.blocks[i]!;
    if (b.type === 'tool_call' && !b.background && (b.status === 'pending' || b.status === 'in_progress')) {
      const target = toolTarget(b);
      const mono = b.mcpServer && !b.verbKey ? (b.targetMono ?? (!!target && !target.includes(' '))) : b.targetMono;
      return { kind: b.kind, label: toolVerb(b), target, mono, active: true };
    }
    if (b.type === 'compaction' && b.status === 'in_progress') return { kind: 'compaction', label: t('turns.compacting') };
  }
  // Read current transcript state before a cached, already-localized activity label.
  // Completed tools stay visible between notifications without claiming they still run.
  for (let i = turn.blocks.length - 1; i >= 0; i--) {
    const b = turn.blocks[i]!;
    if (b.type === 'text' && b.streaming) return { kind: 'other', label: t('host.replying'), active: true };
    // An open thought may already be followed by unreported tool-argument generation.
    if (b.type === 'thought' && b.streaming) return { kind: 'think', label: t('host.working'), active: true };
    if (b.type === 'tool_call' && !b.background) {
      const target = toolTarget(b);
      const mono = b.mcpServer && !b.verbKey ? (b.targetMono ?? (!!target && !target.includes(' '))) : b.targetMono;
      return { kind: b.kind, label: toolVerb(b), target, mono };
    }
  }
  return { kind: 'other', label: t('host.working'), active: true };
}

// Where the turn's clock starts: the first streamed output, not the send, so the wait for the agent to answer is not
// counted. A turn that already has blocks but no stamp (older transcripts, mirrors fed outside the ACP stream) falls
// back to the send time; a live turn with no output yet has no clock.
export function clockStart(turn: AgentTurn): number | undefined {
  if (turn.respondedAt !== undefined) return turn.respondedAt;
  return turn.blocks.length > 0 || turn.endedAt !== undefined ? turn.startedAt : undefined;
}

// Thought durations omit tool execution and waiting, so they cannot substitute for turn timing.
// Bare "5m 35s", the same on the turn's fold head and its live counter; `precise` keeps tenths under ten seconds,
// like a finished command row.
export function elapsedDuration(turn: AgentTurn, precise = false): string {
  const from = clockStart(turn);
  if (from === undefined || turn.endedAt === undefined) return '';
  const ms = turn.endedAt - from;
  return precise ? commandDuration(ms) : durationText(ms);
}

// "5m 35s" for a span in ms; shared by the finished label and the live counter on a running turn's head
export function durationText(ms: number): string {
  const seconds = Math.max(0, Math.round(ms / 1000));
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return minutes
    ? (rest ? t('turns.elapsed.ms', { m: minutes, s: rest }) : t('turns.elapsed.m', { m: minutes }))
    : t('turns.elapsed.s', { s: rest });
}
