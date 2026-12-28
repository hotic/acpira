import { useEffect, useMemo, useState, type RefObject } from 'react';
import { Boxes, Goal, SquareSlash, type LucideIcon } from 'lucide-react';
import type { MsgKey } from '@acpira/shared/i18n/core';
import type { SlashCommand } from '@acpira/shared/transcript';
import { presentCommand } from '@acpira/shared/commandPresentation';
import { getLocale, t } from '../i18n';
import { CompletionList, type CompletionDismissReason } from './Completion';
import type { ModeIcon } from './modeIcons';
import { matchCommands, promptCommand, type PromptCommand } from './slashCommands';

export { commandAt, commandHint, commandMarks, completeCommand, matchCommands, promptCommand, promptMarks, removeCommand, summonMarks, type CommandMark, type PromptCommand, type SlashSpan } from './slashCommands';

// Something the shell does itself, listed by name ahead of the agent's commands: entering a working mode, compacting.
// `id` is its English handle, matched beside the localized label so `/plan` finds it in any language
export interface HostAction { id: string; label: string; description?: string; icon: ModeIcon; run: () => void }
export type SlashHit = SlashCommand | HostAction;
export const isHostAction = (hit: SlashHit): hit is HostAction => 'run' in hit;

function matchActions(actions: readonly HostAction[], query: string): HostAction[] {
  const q = query.toLowerCase();
  if (!q) return [...actions];
  const of = (a: HostAction) => [a.label.toLowerCase(), a.id.toLowerCase()];
  const prefix = actions.filter(a => of(a).some(x => x.startsWith(q)));
  return [...prefix, ...actions.filter(a => !prefix.includes(a) && a.label.toLowerCase().includes(q))];
}

// The slash menu and the composer's removable tag share a name and glyph.
export const PROMPT_COMMANDS: Record<PromptCommand, { label: MsgKey; placeholder: MsgKey; icon: LucideIcon }> = {
  goal: { label: 'composer.action.goal', placeholder: 'composer.placeholder.goal', icon: Goal },
  swarm: { label: 'composer.action.swarm', placeholder: 'composer.placeholder.swarm', icon: Boxes },
};
function named(c: SlashCommand) {
  const name = promptCommand(c);
  return name && PROMPT_COMMANDS[name];
}

// Named commands first, then staged skills, then remaining matches in the agent's order; a query also finds a named command by its localized label
function withNamed(commands: readonly SlashCommand[], matched: SlashCommand[], query: string, staged?: readonly string[]): SlashCommand[] {
  const q = query.toLowerCase();
  const byLabel = q ? commands.filter(c => !matched.includes(c) && named(c) && t(named(c)!.label).toLowerCase().startsWith(q)) : [];
  const all = [...byLabel, ...matched];
  const rest = all.filter(c => !named(c));
  const ordered = staged?.length
    ? [...rest.filter(c => staged.includes(c.name)), ...rest.filter(c => !staged.includes(c.name))]
    : rest;
  return [...all.filter(c => named(c)), ...ordered];
}

// Filters synchronously (the list is already in the session view) and keeps the active row in range; the row resets whenever the query changes
export function useSlashHits(
  commands: readonly SlashCommand[] | undefined,
  query: string | undefined,
  actions: readonly HostAction[] = NO_ACTIONS,
  stagedSkills?: readonly string[],
) {
  const locale = getLocale();
  const matched = useMemo(
    () => (query === undefined || !commands ? [] : withNamed(commands, matchCommands(commands, query, locale), query, stagedSkills)),
    [commands, query, locale, stagedSkills],
  );
  const hits: SlashHit[] = query === undefined ? matched : [...matchActions(actions, query), ...matched];
  const [active, setActive] = useState(0);
  useEffect(() => setActive(0), [query]);
  const index = active < hits.length ? active : 0;
  const move = (dir: 1 | -1) => setActive(i => (hits.length ? (i + dir + hits.length) % hits.length : 0));
  return { hits, active: index, setActive, move };
}
const NO_ACTIONS: readonly HostAction[] = [];

interface SlashListProps {
  anchor: RefObject<HTMLElement | null>;
  ignoreOutside?: RefObject<HTMLElement | null>;
  hits: SlashHit[];
  active: number;
  stagedSkills?: readonly string[];
  canStage?: (hit: SlashHit) => boolean;
  onHover: (index: number) => void;
  onPick: (hit: SlashHit, toTray?: boolean) => void;
  onDismiss?: (reason: CompletionDismissReason) => void;
}

// The command list floating over the composer in the shared completion shell. A host action reads as its name and one
// line on what it does; an agent command as `/name` bright, the input hint faint beside it, the description trailing.
// Only ever shown with hits — without a match the slash stays ordinary text and Enter sends it as typed
export function SlashList({ anchor, ignoreOutside, hits, active, stagedSkills, canStage, onHover, onPick, onDismiss }: SlashListProps) {
  const activeHit = hits[active];
  const activeStaged = !!activeHit && !isHostAction(activeHit) && !!stagedSkills?.includes(activeHit.name);
  const stageable = !!activeHit && (canStage ? canStage(activeHit) : !isHostAction(activeHit) && !named(activeHit));
  const footer = activeHit ? (
    <div className="flex items-center gap-2.5 border-t border-line bg-bg-0/60 px-2.5 py-1 text-4 text-fg-3 select-none">
      <span>{stageable ? t('mention.hintInsert') : t('mention.hintSelect')}</span>
      {stageable && !activeStaged && <span>{t('mention.hintAttachTop')}</span>}
      <span className="ml-auto">{t('mention.hintClose')}</span>
    </div>
  ) : undefined;

  return <CompletionList anchor={anchor} ignoreOutside={ignoreOutside} items={hits} active={active} keyOf={hit => (isHostAction(hit) ? `host:${hit.id}` : hit.name)} footer={footer} onHover={onHover} onPick={onPick} onDismiss={onDismiss}>
    {hit => {
      if (isHostAction(hit)) return <>
        <hit.icon className="size-icon shrink-0" strokeWidth={1.75} />
        <span className="shrink-0">{hit.label}</span>
        {hit.description && <span title={hit.description} className="min-w-0 flex-1 truncate text-3 text-fg-3">{hit.description}</span>}
      </>;
      const c = presentCommand(hit, getLocale());
      const known = named(hit);
      if (known) return <>
        <known.icon className="size-icon shrink-0" strokeWidth={1.75} />
        <span className="shrink-0">{t(known.label)}</span>
        {c.input?.hint && <span className="max-w-[30%] shrink-0 truncate font-mono text-mono text-fg-3">{c.input.hint}</span>}
        <span className="min-w-0 flex-1 truncate text-3 text-fg-3" title={c.description}>{c.description || t(known.placeholder)}</span>
      </>;
      const isStaged = !!stagedSkills?.includes(hit.name);
      return <>
        <SquareSlash className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />
        <span title={`/${c.name}`} className="max-w-[60%] shrink-0 truncate font-mono text-mono">/{c.name}</span>
        {c.input?.hint && <span className="max-w-[30%] shrink-0 truncate font-mono text-mono text-fg-3">{c.input.hint}</span>}
        {c.description && <span title={c.description} className="min-w-0 flex-1 truncate text-3 text-fg-3">{c.description}</span>}
        {isStaged && <span className="ml-auto shrink-0 rounded-xs bg-chip px-1 text-4 text-fg-3">{t('mention.stagedBadge')}</span>}
      </>;
    }}
  </CompletionList>;
}
