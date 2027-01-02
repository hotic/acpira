import { memo, useMemo } from 'react';
import { SquareDashedMousePointer, TextSelect, X } from 'lucide-react';
import type { SessionOption } from '@acpira/shared/transcript';
import type { EditorSelection } from '@acpira/shared/protocol';
import { visibleOptions } from '@acpira/shared/models';
import { lineRangeLabel } from '@acpira/shared/attachments';
import { t, useLocale } from '../i18n';
import { cn } from '../ui/cn';
import { Chip } from '../ui/Button';
import { DropdownMenu, optionClass } from '../ui/DropdownMenu';
import { OptionContent } from '../ui/Panel';
import { modeIcon, modeLabel, type ModeIcon } from './modeIcons';
import { selectionDraft, type LiveContext } from './editorContext';

export type LiveNarrow = 'icon' | 'icon-xl';
// Beyond this many sources the toolbar shows one count chip whose menu toggles each
export const MAX_CONTEXT_CHIPS = 2;

// One mode chip and its menu: single-line rows with a glyph each, the agent's own name and description ride along as a tooltip.
// Chip and rows use the same short label (`modeLabel`); a permission control passes its own label and glyph
export const ModeMenu = memo(function ModeMenu({ modes, hidden, value, title, controlId, onSelect, onSetConfig, onOpenChange, labelOf = modeLabel, iconOf = modeIcon }: {
  modes: SessionOption[];
  hidden?: string[];
  value?: string;
  title: string;
  controlId?: string;
  onSelect?: (id: string) => void;
  onSetConfig?: (id: string, value: string) => void;
  onOpenChange: (open: boolean) => void;
  // Codex's collaboration `default` is its Build mode, not the permission default beside it
  labelOf?: (mode: SessionOption) => string;
  iconOf?: (mode: SessionOption) => ModeIcon;
}) {
  useLocale();
  const shownModes = useMemo(() => (hidden ? visibleOptions(modes, hidden, value) : modes), [modes, hidden, value]);
  const pick = (id: string) => (onSelect ? onSelect(id) : controlId !== undefined ? onSetConfig?.(controlId, id) : undefined);
  const mode = shownModes.find(m => m.id === value);
  const ModeIcon = mode ? iconOf(mode) : undefined;
  return (
    <DropdownMenu.Root onOpenLifecycle={onOpenChange}>
      <DropdownMenu.Trigger render={<Chip data-part="composer-mode" className="shrink-0" narrow="icon"
        title={mode ? [mode.name, mode.description].filter(Boolean).join(t('common.metaSep')) : title}
        icon={ModeIcon && <ModeIcon strokeWidth={1.75} />}>
        {mode ? labelOf(mode) : title}
      </Chip>} />
      <DropdownMenu.Portal><DropdownMenu.Positioner side="top" width="sm"><DropdownMenu.Popup>
        <DropdownMenu.RadioGroup value={value} className="scroll-none flex max-h-pop flex-col overflow-y-auto">
          {shownModes.map(m => {
            const Icon = iconOf(m);
            const label = labelOf(m);
            return <DropdownMenu.RadioItem key={m.id} value={m.id} title={[label === m.name ? undefined : m.name, m.description].filter(Boolean).join(t('common.metaSep')) || undefined} onClick={() => pick(m.id)}>
              <OptionContent icon={<Icon strokeWidth={1.75} />} checked={m.id === value} checkSlot={!!mode}>{label}</OptionContent>
            </DropdownMenu.RadioItem>;
          })}
        </DropdownMenu.RadioGroup>
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
});

// Working modes and one-send commands share a single hover fill. Only the glyph and × stay below the sm tier.
export function ModePill({ icon: Icon, name, title, exit = t('composer.modeExit', { mode: name }), onExit }: {
  icon: ModeIcon; name: string; title: string; exit?: string; onExit: () => void;
}) {
  return (
    <span title={title}
      className="inline-flex h-ctl-sm shrink-0 animate-[acp-fade-in_var(--dur-open)_ease-out] items-center gap-1 rounded-sm px-1.5 text-3 text-fg-2 transition-colors hover:bg-active hover:text-fg-1">
      <Icon className="size-icon shrink-0" strokeWidth={1.75} />
      <span className="@max-sm:hidden group-data-[squeezed]/bar:hidden">{name}</span>
      <button type="button" title={exit} aria-label={exit} onClick={onExit}
        className="flex size-4 shrink-0 items-center justify-center rounded-xs text-fg-3 outline-none transition-colors hover:text-fg-strong focus-visible:text-fg-strong">
        <X className="size-3" strokeWidth={1.75} />
      </button>
    </span>
  );
}

// A source's chip label: its one item's label, or the source name with the item count
function contextLabel(c: LiveContext): string {
  return c.items.length === 1 ? c.items[0]!.label : t('composer.context.items', { source: c.source.name, n: c.items.length });
}

// Another tool's live selection in the toolbar, styled and folded like the editor's
export function ContextChip({ context, on, narrow, onToggle }: { context: LiveContext; on: boolean; narrow: LiveNarrow; onToggle: () => void }) {
  const label = contextLabel(context);
  const hint = on ? t('composer.context.include') : t('composer.selection.excluded');
  return (
    <Chip caret={false} narrow={narrow} aria-pressed={on} onClick={onToggle}
      className={cn('min-w-0 max-w-fit flex-1', !on && 'opacity-50 hover:opacity-80')}
      title={`${context.source.name}: ${label}\n${hint}`} aria-label={`${context.source.name}: ${label}. ${hint}`}
      icon={<SquareDashedMousePointer strokeWidth={1.5} />}>
      <span className="min-w-0 truncate">{label}</span>
    </Chip>
  );
}

// More live sources than the toolbar holds: one chip with the count, its menu switching each source in or out
export function ContextsMenu({ contexts, on, narrow, onToggle, onOpenChange }: {
  contexts: LiveContext[];
  narrow: LiveNarrow;
  on: (c: LiveContext) => boolean;
  onToggle: (c: LiveContext) => void;
  onOpenChange: (open: boolean) => void;
}) {
  const included = contexts.filter(on).length;
  return (
    <DropdownMenu.Root onOpenLifecycle={onOpenChange}>
      <DropdownMenu.Trigger render={<Chip caret={false} narrow={narrow} className={cn('min-w-0 max-w-fit flex-1', !included && 'opacity-50 hover:opacity-80')}
        title={t('composer.context.sources', { n: contexts.length })} icon={<SquareDashedMousePointer strokeWidth={1.5} />}>
        <span className="min-w-0 truncate">{t('composer.context.sources', { n: contexts.length })}</span>
      </Chip>} />
      <DropdownMenu.Portal><DropdownMenu.Positioner side="top" width="sm"><DropdownMenu.Popup>
        {contexts.map(c => (
          <DropdownMenu.CheckboxItem key={c.source.id} checked={on(c)} closeOnClick={false} onCheckedChange={() => onToggle(c)}
            render={<button type="button" />} nativeButton className={cn(optionClass)} title={`${c.source.name}: ${contextLabel(c)}`}>
            <OptionContent checked={on(c)} checkSlot
              description={c.items.length === 1 ? c.items[0]!.label : t('composer.context.count', { n: c.items.length })}>{c.source.name}</OptionContent>
          </DropdownMenu.CheckboxItem>
        ))}
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}

// The editor's live selection in the toolbar: `name (12-19)`, dimmed while left out. The name truncates first so the range stays readable
export function SelectionChip({ selection, cwd, on, narrow, onToggle }: { selection: EditorSelection; cwd: string; on: boolean; narrow: LiveNarrow; onToggle: () => void }) {
  const draft = selectionDraft(selection, cwd);
  const range = lineRangeLabel(draft.startLine, draft.endLine);
  const hint = on ? t('composer.selection.include') : t('composer.selection.excluded');
  return (
    // Splits the free width with the right-hand controls (both basis 0, this one capped at its content) and folds to its icon
    // on a narrow toolbar, so a long file name never squeezes the model name
    <Chip caret={false} narrow={narrow} aria-pressed={on} onClick={onToggle}
      className={cn('min-w-0 max-w-fit flex-1', !on && 'opacity-50 hover:opacity-80')}
      title={`${draft.name} ${range}\n${hint}`} aria-label={`${draft.name} ${range}. ${hint}`}
      icon={<TextSelect strokeWidth={1.5} />}>
      <span className="flex min-w-0 gap-1">
        <span className="min-w-0 truncate">{draft.name.split('/').pop()}</span>
        <span className="shrink-0 text-fg-3">{range}</span>
      </span>
    </Chip>
  );
}
