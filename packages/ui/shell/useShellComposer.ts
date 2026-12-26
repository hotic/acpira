import { useMemo } from 'react';
import type { Draft, SessionControls } from '@acpira/shared/transcript';
import { BUILTIN_AGENT_ID } from '@acpira/shared/providers';
import type { ComposerProps } from '../chat/Composer';
import { composerCommands } from '../chat/slashCommands';
import { pendingPlanReview, reviseOption } from '../chat/planReview';
import { compactingNow } from '../chat/usageBreakdown';
import { panel } from '../panel/store';
import type { ShellProps } from './ShellProps';

const EMPTY_CONTROLS: SessionControls = { modes: [], options: [] };

export type ComposerHandlers = Pick<ShellProps['on'], 'send' | 'stop' | 'permission' | 'searchFiles' | 'setMode' | 'setConfig' | 'compact'>;
type ComposerInputs = Pick<ShellProps,
  'onOpenSettings' | 'pluginView' | 'runDevice' | 'activeSessionId' | 'agent' | 'status' | 'running' | 'turns' | 'earlier' | 'noProject' | 'cwd' | 'theme'
  | 'controls' | 'hidden' | 'usage' | 'commands' | 'goalActions' | 'compactAt' | 'steerQueued' | 'personas' | 'modelMemory' | 'modelShapes' | 'sidekickShapes'> & {
    on: ComposerHandlers;
    floating?: boolean;
  };

// The main composer's props: a plugin view's routed composer, else the session's own.
export function useShellComposer(p: ComposerInputs, stoppable: boolean, notice: ComposerProps['onNotice']): ComposerProps {
  const { on } = p;
  const isPluginView = !!p.pluginView;
  const pluginComposer = p.pluginView?.composer?.enabled ? p.pluginView.composer : undefined;
  const canSetGoal = !!p.goalActions?.includes('set');
  const commands = useMemo(() => composerCommands(p.commands, canSetGoal), [p.commands, canSetGoal]);
  // With steering on, a message sent mid-turn joins that turn right away; a queued row's button steers the rest
  const steering = !!p.steerQueued && p.running;
  // A plan card waiting on the user turns the composer into its revision box, as Cursor's "Steer the plan": a send answers
  // the card's Revise (Claude, Codex and the built-in agent then end the turn) and queues the words as the next prompt,
  // so they reach the agent after the rejection instead of being steered into a turn that is blocked on the card
  const review = useMemo(() => pendingPlanReview(p.turns), [p.turns]);
  // Plain ids keep the composer props memo stable between stream pushes
  const reviseBlock = review?.id;
  const reviseChoice = review && reviseOption(review)?.id;
  const turnCount = (p.earlier?.turns ?? 0) + p.turns.length;
  const isCompacting = useMemo(() => compactingNow(p.turns, p.running), [p.turns, p.running]);
  return useMemo<ComposerProps>(() => (isPluginView ? {
    running: p.running,
    stoppable: !!pluginComposer?.canStop && p.running,
    steer: false,
    revisePlan: false,
    disabled: !pluginComposer,
    controlsLocked: true,
    theme: p.theme,
    turnCount,
    compacting: false,
    controls: EMPTY_CONTROLS,
    cwd: p.cwd ?? '',
    placeholder: pluginComposer?.placeholder,
    allowAttachments: pluginComposer?.attachments !== false,
    onSend: (text: string, attachments: Draft[], invertSteer?: boolean) => {
      if (p.running && invertSteer) on.send(text, attachments, true);
      else on.send(text, attachments);
    },
    onSearchFiles: on.searchFiles,
    onNotice: notice,
    onStop: on.stop,
    onSetMode: on.setMode,
    onSetConfig: on.setConfig,
    onCompact: on.compact,
  } : {
    // Empty home keeps the chat pane mounted but hidden while no session exists; its composer stays disabled until a session lands
    running: p.running, stoppable, steer: steering, revisePlan: !!reviseChoice, disabled: !!p.noProject || (p.status !== 'ready' && p.status !== 'starting'),
    // Picks stay open while the session starts: the host defers them over the held settings and replays them once the
    // agent is up (`defer_pick`), so the chip is never dead during a slow CLI spawn
    controlsLocked: (p.status !== 'ready' && p.status !== 'starting') || p.runDevice?.state === 'control',
    theme: p.theme, turnCount, compacting: isCompacting, controls: p.controls, agentId: p.agent.id, hidden: p.hidden?.[p.agent.id],
    usage: p.usage, commands, compactAt: p.compactAt, cwd: p.cwd ?? '',
    onSend: reviseBlock && reviseChoice && p.activeSessionId ? (text: string, attachments: Draft[]) => {
      on.permission(p.activeSessionId!, reviseBlock, reviseChoice);
      on.send(text, attachments);
    } : (text: string, attachments: Draft[], invertSteer?: boolean) => {
      const steerNow = p.running ? (invertSteer ? !steering : steering) : false;
      if (steerNow) on.send(text, attachments, true);
      else on.send(text, attachments);
    }, onSearchFiles: on.searchFiles, onNotice: notice, onStop: on.stop,
    onSetMode: on.setMode, onSetConfig: on.setConfig, onCompact: on.compact, onOpenReport: p.floating ? undefined : () => panel.openContext(), personas: p.personas, modelMemory: p.modelMemory, modelShapes: p.modelShapes, sidekickShapes: p.sidekickShapes,
    onAddModel: p.onOpenSettings
      ? (agentId?: string) => {
        const id = agentId ?? p.agent.id;
        p.onOpenSettings!({ kind: 'agent', id, tab: id === BUILTIN_AGENT_ID ? 'sources' : 'models' });
      }
      : undefined,
    canAddModel: p.agent.id === BUILTIN_AGENT_ID,
  }), [isPluginView, pluginComposer, p.floating, p.running, stoppable, steering, reviseBlock, reviseChoice, p.activeSessionId, on.permission, p.noProject, p.status, p.runDevice?.state, p.theme, turnCount, isCompacting, p.controls, p.hidden, p.agent.id, p.usage, commands, p.compactAt, p.cwd, on.send, on.searchFiles, notice, on.stop, on.setMode, on.setConfig, on.compact, p.personas, p.onOpenSettings, p.modelMemory, p.modelShapes, p.sidekickShapes]);
}
