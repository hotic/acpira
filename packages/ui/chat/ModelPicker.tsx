import { Fragment, memo, useCallback, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from 'react';
import { Ban, Check, ChevronRight, Plus, Zap } from 'lucide-react';
import type { ConfigControl } from '@acpira/shared/transcript';
import { shapeFor, type ModelMemory, type ModelShapes } from '@acpira/shared/modelShapes';
import { findFusionVariant, findVariant, fusionLabel, fusionSidekick, groupModels, hasEmbeddedEfforts, modelBrand, optionBrand, parseModelName, visibleOptions, type ModelFamily, type ModelVariant } from '@acpira/shared/models';
import { chipTags, composerControls, fastOn, fastValue, findSidekickFamily, isFastControl, isFastToggle, isUltraLevel, levelShort, NO_SIDEKICK, presentReasoning, reasoningChip, reasoningVisible, sidekickClis, sidekickFamilies, type SidekickCli } from '@acpira/shared/composerControls';
import { t, useLocale } from '../i18n';
import { Chip, CORNER_CHIP } from '../ui/Button';
import { SelectRow, SwitchRow } from '../ui/Field';
import { cn } from '../ui/cn';
import { Popover } from '../ui/Popover';
import { DropdownMenu } from '../ui/DropdownMenu';
import { Command, SEARCH_FROM } from '../ui/Command';
import { RadioGroup } from '../ui/RadioGroup';
import { OptionContent } from '../ui/Panel';
import { AgentMark } from './AgentMark';
import { ModelMark } from './ModelMark';
import { PairSwitch, PairViews, type PairRole } from './SidekickPair';
import { brandStyle } from './subagents/SidekickRelay';
import { useFitStage, type SqueezeLevel } from './useFitStage';
import { useScrollFade } from '../ui/useScrollFade';


interface OptionMenuProps {
  control: ConfigControl;
  onSelect?: (value: string) => void;
  onSetConfig?: (id: string, value: string) => void;
  onOpenChange: (open: boolean) => void;
  // Right-side controls (the model slot) align their panel to the chip's right edge so it doesn't overflow the composer
  end?: boolean;
}

// Non-model options stay flat; reasoning must never be parsed as model families.
export const OptionControl = memo(function OptionControl({ control, hidden, ...rest }: OptionMenuProps & { hidden?: string[] }) {
  useLocale();
  const shown = useMemo(() => ({ ...control, options: visibleOptions(control.options, hidden, control.value) }), [control, hidden]);
  return <OptionMenu {...rest} control={shown} />;
});

// The lead model panel can live behind another trigger (the plan's Build menu or a subagent's model field).
// A settings caller supplies the model parameters it can save, including the label for an unset effort.
export function ModelOptions({ control, agent, hidden, onSelect, close, params }: {
  control: ConfigControl;
  agent?: string;
  hidden?: string[];
  onSelect: ModelPanelProps['onSelect'];
  close: () => void;
  params?: Pick<ModelPanelProps, 'reasoning' | 'modelConfig' | 'shapes' | 'onSetConfig' | 'defaultLabel'>;
}) {
  const shown = useMemo(() => visibleOptions(control.options, hidden, control.value), [control, hidden]);
  const families = useMemo(() => groupModels(shown, agent), [shown, agent]);
  const cur = families.find(f => f.variants.some(v => v.id === control.value));
  const curVar = cur?.variants.find(v => v.id === control.value);
  return <LeadPanel families={families} cur={cur} curVar={curVar} onSelect={onSelect} close={close}
    model={params && control} searchable={params ? families.length > 1 : families.length >= SEARCH_FROM} {...params} />;
}

// Each model row owns its parameters, whether they come from native controls or embedded variant IDs.
export const ModelControl = memo(function ModelControl({ control, agent, hidden, reasoning = [], modelConfig = [], sidekick, sidekickEffort, sidekickFast, sidekickLive, sidekickShapes, hiddenConfig, onSetConfig, memory, shapes, onSqueeze, onOpenChange, onConfigure, toggleRef }: OptionMenuProps & {
  agent?: string;
  hidden?: string[];
  reasoning?: ConfigControl[];
  modelConfig?: ConfigControl[];
  // The built-in agent's sidekick select and its effort: the panel's second side (PairSwitch); a picked one is spelled out on the chip
  sidekick?: ConfigControl;
  sidekickEffort?: ConfigControl;
  // Its Fast switch, while its model has a fast tier: the toggle on its side of the panel
  sidekickFast?: ConfigControl;
  // The sidekick is working a round (chat/subagents/SidekickRelay.tsx)
  sidekickLive?: boolean;
  // What each sidekick option runs with once picked (SessionView.sidekickShapes)
  sidekickShapes?: ModelShapes;
  hiddenConfig?: Record<string, string[]>;
  // `also`: parameters to set once the pick has landed (a model picked together with its level)
  onSetConfig: (id: string, value: string, also?: Record<string, string>) => void;
  // What each model was last run with and the parameters it came with (engine prefs): the rows' own levels
  memory?: ModelMemory;
  shapes?: ModelShapes;
  // Asks the toolbar to give way while the chip cannot keep its name, then its last form (useFitStage squeeze)
  onSqueeze?: (level: SqueezeLevel) => void;
  // Opens an agent's model settings (the current agent by default, or the open CLI on the sidekick rail)
  onConfigure?: (agentId?: string) => void;
  // Imperative toggle for the ⌘⇧M / Ctrl+Shift+M model picker shortcut
  toggleRef?: RefObject<(() => void) | undefined>;
}) {
  useLocale();
  const [open, setOpen] = useState(false);
  if (toggleRef) toggleRef.current = () => setOpen(o => !o);
  const c = useMemo(() => ({ ...control, options: visibleOptions(control.options, hidden, control.value) }), [control, hidden]);
  const families = useMemo(() => groupModels(c.options, agent), [c.options, agent]);
  const cur = families.find(f => f.variants.some(v => v.id === c.value));
  const curVar = cur?.variants.find(v => v.id === c.value);
  // A Fusion pair is a lead and a sidekick of Devin's own: the chip and the panel spell it like a picked sidekick, and the
  // host's sidekick is not offered beside it (the engine sets its select aside too, host_sidekick.rs)
  const fusion = curVar && fusionSidekick(curVar);
  const own = !fusion;
  // The sidekick offers the models the model list does: the ones hidden there stay out (unless picked).
  // Cross-CLI host sidekicks (`sidekickClis(options).length > 0`) are already filtered per CLI by the engine
  // (`host_sidekick.rs`), so applying the lead's hidden list here would leak its hidden names into other CLIs.
  const sk = useMemo(() => {
    if (!own || !sidekick) return undefined;
    return sidekickClis(sidekick.options).length > 0
      ? sidekick
      : { ...sidekick, options: visibleOptions(sidekick.options, hidden, sidekick.value) };
  }, [own, sidekick, hidden]);
  const tags = chipTags(cur, curVar, reasoning, modelConfig, t('composer.standard'));
  // A picked sidekick is spelled out after the lead, `Opus 5.5 [High] + GPT-6 Luna [Medium]`, stepping down (CHIP_STAGES)
  // when the toolbar has no room; without it the pair was only visible with the panel open (reported 2026-10-26)
  const skPicked = useMemo(() => (own && sk ? findSidekickFamily(sk.options, sk.value) : undefined), [own, sk]);
  const skTags = skPicked
    ? chipTags(skPicked.family, skPicked.variant, sidekickEffort ? [sidekickEffort] : [], sidekickFast ? [sidekickFast] : [], t('composer.standard'))
    : [];
  const skLevel = skTags.find(tag => !tag.fast)?.label;
  const skFastTag = skTags.find(tag => tag.fast);
  const skFast = skFastTag ? (skFastTag.ultraFast ? 'ultrafast' as const : 'fast' as const) : undefined;
  const tail = fusion
    ? { name: fusion.name, brand: modelBrand(fusion.name), level: fusion.effort || undefined, fast: undefined }
    : skPicked && { name: skPicked.family.name, brand: skPicked.family.brand, level: skLevel, fast: skFast };
  const skLabel = tail && [tail.name, tail.level, tail.fast === 'ultrafast' ? 'Ultra Fast' : tail.fast ? 'Fast' : undefined].filter(Boolean).join(' ');
  const leadName = curVar?.lead ?? cur?.name ?? c.name;
  const lead = [leadName, tags.map(tag => tag.label).join(' ')].filter(Boolean).join(' ');
  const pair = skLabel ? `${lead} + ${skLabel}` : lead;
  const title = fusion ? `${cur!.name} (${pair})` : pair;
  // A single model steps down too (its level to the short form first), not only a pair: it used to keep its full width and
  // run past the send button in a narrow window. Below the compact form the toolbar folds its other chips first (onSqueeze)
  // The title spells every form's text: a pick that changes it fits the chip again before it paints
  const fit = useFitStage<HTMLButtonElement, HTMLSpanElement>(true, onSqueeze && { stage: 1, set: onSqueeze }, title);
  // The chip follows every pick at once, also while the panel is open (effort / Fast keep it open): it used to hold its
  // content until close, which read as a pick that had not landed (reported 2026-10-16). The panel is end-aligned to the
  // chip's right edge, so a chip resizing leftwards does not move the panel
  const chip = { title, family: leadName, brand: fusion ? undefined : cur?.brand, tags, name: fusion ? leadName : cur?.name ?? c.options.find(o => o.id === c.value)?.name ?? c.name };
  const at = (stage: number, ref?: typeof fit.item) => {
    const on = CHIP_STAGES[stage]!;
    return <Chip ref={ref} data-land="models" data-part={ref ? 'composer-model' : undefined} narrow="text" title={chip.title} caret={on.caret} data-compact={on.compact ? '' : undefined} icon={<ModelMark family={chip.family} brand={chip.brand} />}
      trail={tail && <SidekickTail live={!!sidekickLive} name={tail.name} brand={tail.brand} named={on.names} level={on.levels ? tail.level : undefined} fast={on.levels ? tail.fast : undefined} />}
      tags={on.levels && chip.tags.length ? chip.tags.map((tag, i) => <ChipParam key={i} tag={tag} />) : undefined}>
      {on.names ? chip.name : null}
    </Chip>;
  };
  // The glyph sits in the rows' check column: the chip's own padding hangs past the line's inset
  const addFor = onConfigure && ((agentId?: string) => <Chip caret={false} className={cn('-mr-1.5 shrink-0', CORNER_CHIP)} icon={<Plus strokeWidth={1.75} />}
    title={t('settings.providers.addModel')} aria-label={t('settings.providers.addModel')}
    onClick={() => { setOpen(false); onConfigure(agentId); }}>{null}</Chip>);
  return (<>
    <Popover.Root open={open} onOpenChange={setOpen} onOpenLifecycle={onOpenChange}>
      <Popover.Trigger render={at(fit.stage, fit.item)} />
      <Popover.Portal><Popover.Positioner side="top" align="end" width="lg"><Popover.Popup palette="menu" aria-label={t('settings.agentTab.models')}>
        <ModelPanel families={families} cur={cur} curVar={curVar} onSelect={(value, also) => onSetConfig(c.id, value, also)} close={() => setOpen(false)} addFor={addFor}
          model={c} memory={memory} shapes={shapes}
          reasoning={reasoning} modelConfig={modelConfig} sidekick={sk} sidekickEffort={sidekickEffort} sidekickFast={sidekickFast} sidekickShapes={sidekickShapes} hiddenConfig={hiddenConfig} onSetConfig={onSetConfig} />
      </Popover.Popup></Popover.Positioner></Popover.Portal>
    </Popover.Root>
    {/* Every stage laid out once, out of sight and out of the row's flow, for useFitStage to measure */}
    <span inert aria-hidden className="pointer-events-none invisible absolute size-0 overflow-hidden">
      <span ref={fit.box} className="flex w-max flex-col items-start">{CHIP_STAGES.map((_, i) => <Fragment key={i}>{at(i)}</Fragment>)}</span>
    </span>
  </>);
});

// How the chip steps down, one step per stage while the toolbar is short of room. With a sidekick the two sides always step
// together (both names or neither, both levels in the same form): both levels to their short form, then the caret, then both
// names (the marks stay), then both levels
const CHIP_STAGES = [
  { compact: false, caret: true, names: true, levels: true },
  { compact: true, caret: true, names: true, levels: true },
  { compact: true, caret: false, names: true, levels: true },
  { compact: true, caret: false, names: false, levels: true },
  { compact: true, caret: false, names: false, levels: false },
];

// A parameter on the model chip, read as part of the name: the level as faint text a word space after it, Fast as its
// bolt alone. No box and no motion: a pick changes the words in place. The short form takes over below the sm container
// tier and on a chip stepping down to fit (`data-compact`, useFitStage)
function ChipParam({ tag }: { tag: { label: string; short?: string; fast?: boolean; ultraFast?: boolean; ultra?: boolean } }) {
  if (tag.fast) return <FastIcon ultra={tag.ultraFast} />;
  const compact = tag.short !== undefined;
  return <span className={cn('shrink-0', tag.ultra ? 'text-ultra' : 'text-fg-3')}>
    <span className={cn(compact && '@max-sm:hidden group-data-[compact]/chip:hidden')}>{tag.label}</span>
    {tag.short && <span className="hidden @max-sm:inline group-data-[compact]/chip:inline">{tag.short}</span>}
  </span>;
}

// The sidekick's part of the model chip: + and its mark in the icon tone, then its name and level like the lead's.
// While it works a round its mark takes its vendor's colour with a breathing dot and its name the chip's strong text
function SidekickTail({ live, name, brand, named, level, fast }: { live: boolean; name: string; brand?: string; named: boolean; level?: string; fast?: 'fast' | 'ultrafast' }) {
  return (
    <span className="sidekick-tail flex shrink-0" style={brandStyle(brand)} data-live={live ? '' : undefined}>
      <span className="flex items-center gap-1 whitespace-nowrap">
        <span className="text-fg-3">+</span>
        <span className="flex shrink-0 items-center gap-1">
          <span className="sidekick-tail-mark relative flex shrink-0 items-center [&_svg]:size-icon"><ModelMark family={name} brand={brand} colored={live} /><i className="sidekick-pulse" aria-hidden /></span>
          {named && <span className="sidekick-tail-name whitespace-nowrap">{name}</span>}
        </span>
        {level && <ChipParam tag={{ label: level, short: levelShort(level), ultra: isUltraLevel(level) }} />}
        {fast && <FastIcon ultra={fast === 'ultrafast'} />}
      </span>
    </span>
  );
}

// Exact Lucide Zap geometry stacked with a clean knockout gap so Fast (one bolt) and Ultra Fast (two stacked bolts)
// share the same rounded silhouette in --fast amber, keeping --ultra purple reserved for the Ultra reasoning level
const LUCIDE_ZAP_D =
  'M15.914 4a1.5 1.5 0 00-2.474-1.561l-9 9A1.5 1.5 0 005.5 14h4.002a.5.5 0 01.471.666L8.086 20a1.5 1.5 0 002.475 1.56l9-9A1.5 1.5 0 0018.5 10h-3.997a.5.5 0 01-.472-.667z';

function DoubleZap({ className, filled = true, label }: { className?: string; filled?: boolean; label?: string }) {
  const maskId = useId();
  return (
    <svg viewBox="0 0 33.5 24" className={cn('h-3 w-auto shrink-0', className)} fill={filled ? 'currentColor' : 'none'}
      stroke="currentColor" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" aria-hidden={label ? undefined : true} aria-label={label}>
      <defs>
        <mask id={maskId}>
          <rect width="33.5" height="24" fill="white" />
          <path d={LUCIDE_ZAP_D} transform="translate(9.5 0)" fill="black" stroke="black" strokeWidth={5.6} strokeLinejoin="round" />
        </mask>
      </defs>
      <path d={LUCIDE_ZAP_D} mask={`url(#${maskId})`} />
      <path d={LUCIDE_ZAP_D} transform="translate(9.5 0)" />
    </svg>
  );
}

export function FastIcon({ ultra, className, label }: { ultra?: boolean; className?: string; label?: string }) {
  if (ultra) return <DoubleZap className={cn('text-fast', className)} label={label} />;
  return <Zap className={cn('size-3 shrink-0 fill-current text-fast', className)} strokeWidth={2} aria-hidden={label ? undefined : true} aria-label={label} />;
}

// Agents without a model selector still use the same reasoning field and labels.
export const ReasoningControl = memo(function ReasoningControl({ control: c, onSelect, onSetConfig, onOpenChange }: OptionMenuProps) {
  useLocale();
  // Shows the live level, also while the panel is open, like the model chip
  if (!reasoningVisible(c)) return null;
  const pick = (id: string, value: string) => (onSelect ? onSelect(value) : onSetConfig?.(id, value));
  return <Popover.Root onOpenLifecycle={onOpenChange}>
    <Popover.Trigger render={<Chip narrow="text" title={t('composer.effort')}>
      {reasoningChip(c) ?? t('composer.effort')}
    </Chip>} />
    <Popover.Portal><Popover.Positioner side="top" align="end" width="sm"><Popover.Popup palette="menu" initialFocus aria-label={t('composer.effort')}>
      <ParamList {...reasoningRows([c], pick)} />
    </Popover.Popup></Popover.Positioner></Popover.Portal>
  </Popover.Root>;
});

interface ModelPanelProps {
  families: ModelFamily[];
  cur?: ModelFamily;
  curVar?: ModelVariant;
  onSelect: (value: string, also?: Record<string, string>) => void;
  close: () => void;
  // The model control with what the engine remembers of its models, for the rows' own levels
  model?: ConfigControl;
  memory?: ModelMemory;
  shapes?: ModelShapes;
  reasoning?: ConfigControl[];
  modelConfig?: ConfigControl[];
  sidekick?: ConfigControl;
  // The add-model button factory, placed at the end of the model search when the list shows one
  addFor?: (agentId?: string) => ReactNode;
  sidekickEffort?: ConfigControl;
  sidekickFast?: ConfigControl;
  // What each sidekick option runs with once picked (SessionView.sidekickShapes)
  sidekickShapes?: ModelShapes;
  hiddenConfig?: Record<string, string[]>;
  onSetConfig?: (id: string, value: string, also?: Record<string, string>) => void;
  // In settings, effort can be left to the CLI instead of forcing a specific value.
  defaultLabel?: string;
}

// One Fast toggle per panel, whatever its source: an embedded model-name variant, a Fusion pair, or a native model_config control
interface FastState { on: boolean; disabled: boolean; set: (on: boolean) => void }

// Multi-tier speed (or Devin's Off / Ultrafast) as a plain SelectRow
function SpeedRow({ control, hidden, onChange }: {
  control: ConfigControl; hidden?: string[]; onChange: (value: string) => void;
}) {
  const options = visibleOptions(control.options, hidden, control.value);
  const optionLabel = (o: ConfigControl['options'][number]) => {
    if (o.id === 'ultrafast') return 'Ultra Fast';
    if (o.id === 'standard' || o.id === 'default') return 'Off';
    return o.name;
  };
  return <SelectRow label="Fast" value={control.value ?? ''} onChange={onChange}
    options={options.map(o => ({ value: o.id, label: optionLabel(o) }))} />;
}

function ModelPanel(props: ModelPanelProps) {
  const { cur, curVar, reasoning = [], modelConfig = [], sidekick, sidekickEffort, sidekickFast, onSetConfig, onSelect } = props;
  // Every open starts on the lead
  const [role, setRole] = useState<PairRole>('lead');
  // A Fusion pair in the composer switches between its own two sides: the model list, and the sidekicks Devin pairs with
  // the lead in use
  const fusion = curVar && fusionSidekick(curVar);
  if (fusion && cur?.fusion && curVar?.lead) {
    const sidekicks = cur.fusion.sidekicks.filter(s => cur.variants.some(v => v.lead === curVar.lead && v.sidekick === s));
    const leadLevel = chipTags(cur, curVar, reasoning, modelConfig, t('composer.standard')).find(tag => !tag.fast)?.label;
    return <>
      <PairViews role={role} lead={<LeadPanel {...props} searchable />} rows={sidekicks.length}
        sidekick={<FusionSidekicks add={props.addFor?.()} family={cur} variant={curVar} sidekicks={sidekicks} onSelect={id => onSelect(id)} />} />
      <PairSwitch role={role} onRole={setRole}
        lead={{ name: curVar.lead, brand: modelBrand(curVar.lead), level: leadLevel }}
        sidekick={{ name: fusion.name, brand: modelBrand(fusion.name), level: fusion.effort || undefined }} />
    </>;
  }
  if (!sidekick) return <LeadPanel {...props} />;
  const picked = findSidekickFamily(sidekick.options, sidekick.value);
  // Keep an already picked sidekick reachable even when only one lead remains, so it can be switched off.
  if (!picked && props.families.length === 1 && cur && viewHasParams(cur, familyView(cur, props))) return <LeadPanel {...props} />;
  const leadLevel = chipTags(cur, curVar, reasoning, modelConfig, t('composer.standard')).find(tag => !tag.fast)?.label;
  const skLevel = picked
    ? chipTags(picked.family, picked.variant, sidekickEffort ? [sidekickEffort] : [], sidekickFast ? [sidekickFast] : [], t('composer.standard')).find(tag => !tag.fast)?.label
    : undefined;
  const skClis = sidekickClis(sidekick.options);
  const countRows = (fs: ModelFamily[]) => 1 + fs.length + (bySource(fs, familySource)?.length ?? 0);
  const skRows = skClis.length > 1
    ? Math.max(1, ...skClis.map(cli => countRows(sidekickFamilies(cli.options, cli.id))))
    : countRows(sidekickFamilies(sidekick.options, skClis[0]?.id));
  return <>
    <PairViews role={role} lead={<LeadPanel {...props} searchable />} rows={skRows}
      sidekick={<SidekickPanel addFor={props.addFor} control={sidekick} effort={sidekickEffort} fast={sidekickFast} shapes={props.sidekickShapes} onSetConfig={(id, value, also) => onSetConfig?.(id, value, also)} />} />
    {/* Under the lists, next to the chip it spells out: the search line stays the panel's top edge on either side */}
    <PairSwitch role={role} onRole={setRole}
      lead={{ name: cur?.name, brand: cur?.brand, level: leadLevel }}
      sidekick={{ name: picked?.family.name, brand: picked?.family.brand, level: skLevel }} />
  </>;
}

// What a model row stands for: the variant a click on it picks and the parameters it would run with. The current model
// reads the live controls. Another one offers its advertised or learned parameters and its embedded variants.
// `recent`: the variant is one this model last ran, not one carried over from the model in use
interface FamilyView { variant: ModelVariant; reasoning: ConfigControl[]; modelConfig: ConfigControl[]; live: boolean; recent?: boolean; picks?: Record<string, string> }

function familyView(f: ModelFamily, { cur, curVar, reasoning = [], modelConfig = [], model, memory, shapes, defaultLabel }: ModelPanelProps): FamilyView {
  // With an inherited value, even one advertised level is a choice (set it or use the CLI's default).
  const visible = defaultLabel ? (c: ConfigControl) => c.options.length > 0 : reasoningVisible;
  if (f === cur && curVar) return { variant: curVar, reasoning: reasoning.filter(visible), modelConfig, live: true };
  // The variant last used, else the one a family switch lands on. Into Fusion: the model in use becomes the lead when it
  // is one (Claude Opus 5 High → Fusion (Claude Opus 5 High + …)); out of it: the lead's effort carries over. 1M variants
  // are not offered by the panel, so a family switch lands on the standard-context variant
  const recent = memory?.recent.map(id => f.variants.find(v => v.id === id)).find(Boolean);
  const carried = f.fusion
    ? findFusionVariant(f, { lead: curVar?.lead ?? cur?.name ?? '', effort: curVar?.effort ?? '', sidekick: curVar?.sidekick, fast: curVar?.fast ?? false })
    : curVar && findVariant(f, curVar.effort, curVar.fast, false, false, !!curVar.ultraFast);
  const variant = recent ?? carried ?? f.variants[0]!;
  const picks = memory?.picks[variant.id];
  const shape = model && shapeFor(shapes, model, variant.id);
  if (!shape) return { variant, reasoning: [], modelConfig: [], live: false, recent: !!recent };
  // The value a switch lands on: the model's own remembered pick, else the live value carried over, else the shape's
  const live = new Map([...reasoning, ...modelConfig].map(c => [c.id, c.value]));
  const landed = (c: ConfigControl) => [picks?.[c.id], live.get(c.id)].find(v => v !== undefined && c.options.some(o => o.id === v));
  const kept = composerControls(shape.map(c => { const value = landed(c); return value === undefined ? c : { ...c, value }; }));
  return { variant, reasoning: kept.reasoning.filter(visible), modelConfig: kept.modelConfig, live: false, recent: !!recent, picks };
}

// A 1M suffix alone has no editable row in the menu.
const viewHasParams = (f: ModelFamily, v: FamilyView) => v.reasoning.length > 0 || v.modelConfig.length > 0
  || (f.variants.length > 1 && (!!f.fusion || hasEmbeddedEfforts(f) || f.hasFast || f.hasUltraFast || f.hasPriority));

// A row's parameters after its name, read as one phrase with it: the level faint on the name's baseline, Fast as its bolt
function RowParams({ family: f, view }: { family: ModelFamily; view: FamilyView }) {
  if (f.fusion) {
    // The pair in use runs its lead at the agent's own level select when there is one (chipTags), not the one in its name
    const level = view.live ? view.reasoning.map(reasoningChip).find(Boolean) : undefined;
    return <span className="min-w-0 truncate text-3 text-fg-3">{fusionLabel(level ? { ...view.variant, effort: level } : view.variant)}</span>;
  }
  // Another model's row spells out only its own settings: a level carried over from the model in use (what a switch would
  // land on) stays in the menu, else every never-picked row would follow the live effort. A model whose effort comes from
  // a native reasoning select drops any single baked default level from its name so it does not linger as an own pick.
  const own = (c: ConfigControl) => c.value !== undefined && (view.live || view.picks?.[c.id] === c.value);
  const variant = view.live || view.recent
    ? (view.reasoning.length > 0 && !hasEmbeddedEfforts(f) ? { ...view.variant, effort: '' } : view.variant)
    : undefined;
  const tags = chipTags(f, variant, view.reasoning.filter(own), view.modelConfig.filter(own), t('composer.standard'));
  if (!tags.length) return null;
  return <span className="flex shrink-0 items-baseline gap-0.5 text-3 text-fg-3">
    {tags.map((tag, i) => (tag.fast
      ? <FastIcon key={i} ultra={tag.ultraFast} className="inline self-center" label={tag.label} />
      : <span key={i} className={tag.ultra ? 'text-ultra' : undefined}>{tag.label}</span>))}
  </span>;
}

// The end of a model row: the check of the current model, and where the row has parameters the arrow into them, shown
// while the row is highlighted or its menu is open. A span, since the row itself is the button
function RowTrail({ checked, label, onOpen }: { checked: boolean; label?: string; onOpen?: (row: HTMLElement) => void }) {
  // The current row keeps its check under the keyboard's highlight (the panel opens on it); only the pointer swaps it
  const check = <Check className={cn('size-icon shrink-0 text-fg-1', onOpen && 'group-hover/row:hidden group-data-[params]/row:hidden')} strokeWidth={2} />;
  if (!onOpen) return checked ? check : <span className="size-icon shrink-0" aria-hidden />;
  return (
    <span role="button" tabIndex={-1} title={label} aria-label={label}
      onClick={e => { e.preventDefault(); e.stopPropagation(); const row = e.currentTarget.closest<HTMLElement>('[data-family]'); if (row) onOpen(row); }}
      className="-mx-1 flex h-row-trail shrink-0 items-center rounded-row-trail px-1 text-fg-3 hover:bg-active hover:text-fg-1">
      {checked && check}
      <ChevronRight strokeWidth={1.75} className={cn('size-icon shrink-0 group-data-[params]/row:block group-data-[params]/row:opacity-100',
        checked ? 'hidden group-hover/row:block' : 'opacity-0 group-data-[highlighted]/row:opacity-100')} />
    </span>
  );
}

// A model row's own menu, beside the row: its levels as a list, then its switches. Opened from the row's arrow or with
// the right arrow key; the left arrow key or Escape goes back to the list
function ParamsMenu({ anchor, onClose, children }: { anchor: HTMLElement; onClose: () => void; children: ReactNode }) {
  return (
    <Popover.Root open onOpenChange={next => { if (!next) onClose(); }}>
      {/* The menu rides along with its row while the list scrolls and hides once the list has clipped the row away
          (Floating UI's hide middleware sets data-anchor-hidden), back when the row scrolls into view again */}
      <Popover.Portal><Popover.Positioner anchor={anchor} side="right" align="end" width="sm" className="data-[anchor-hidden]:invisible">
        <Popover.Popup palette="menu" initialFocus aria-label={t('composer.effort')}
          onKeyDownCapture={e => {
            // Handle Back before the radio group can interpret it as a change to the previous level.
            if (e.key !== 'ArrowLeft' || (e.target as HTMLElement).closest('input, [role="menu"], [role="listbox"]')) return;
            e.preventDefault();
            e.stopPropagation();
            onClose();
          }}>
          {children}
        </Popover.Popup>
      </Popover.Positioner></Popover.Portal>
    </Popover.Root>
  );
}

// An ordinal single-select as rows, the current level checked: the levels in a model row's own menu
function LevelList({ options, value, onChange, pickModel }: {
  options: { value: string; label: string; ultra?: boolean }[]; value: string; onChange: (value: string) => void; pickModel: boolean;
}) {
  return (
    <RadioGroup.Root value={value} onValueChange={v => onChange(v as string)} aria-label={t('composer.effort')} className="flex flex-col">
      {/* A checked radio emits no value change. Its level can still select the model being previewed. */}
      {options.map(o => <RadioGroup.Item key={o.value} value={o.value} className={o.ultra ? 'text-ultra' : undefined}
        onClick={pickModel && o.value === value ? () => onChange(value) : undefined}>
        <OptionContent checked={o.value === value} checkSlot>{o.label}</OptionContent>
      </RadioGroup.Item>)}
    </RadioGroup.Root>
  );
}

// Native controls use the same rows in a model menu and behind a standalone effort chip.
type SetParam = (id: string, value: string) => void;
function reasoningRows(controls: ConfigControl[], setParam: SetParam, pickModel = false, defaultLabel?: string) {
  const levels: ReactNode[] = [];
  const switches: ReactNode[] = [];
  for (const control of controls) {
    const p = presentReasoning(control);
    const efforts = p.efforts.map(o => ({ value: o.id, label: o.name, ultra: isUltraLevel(o.name) }));
    const pick = (value: string) => setParam(control.id, value);
    if (defaultLabel) {
      const toggles = control.options.filter(o => o.id === p.onId || o.id === p.offId).map(o => ({ value: o.id, label: o.name }));
      levels.push(<LevelList key={control.id} options={[{ value: '', label: defaultLabel }, ...efforts.filter(o => o.value !== ''), ...toggles]}
        value={control.value ?? ''} onChange={pick} pickModel={pickModel} />);
      continue;
    }
    if (efforts.length > 1) {
      levels.push(<LevelList key={control.id} options={efforts} value={p.off ? '' : (p.value ?? '')} onChange={pick} pickModel={pickModel} />);
    }
    const { offId } = p;
    if (offId) {
      const turnOn = p.efforts.find(o => o.id === 'high')?.id ?? p.efforts[0]?.id ?? p.onId;
      switches.push(<SwitchRow key={control.id} label="Thinking" checked={!p.off} onChange={on => {
        const value = on ? turnOn : offId;
        if (value !== undefined) pick(value);
      }} />);
    }
  }
  return { levels, switches };
}

// Let the levels scroll first so Fast stays in reach, then the whole menu if even the switches cannot fit.
function ParamList({ levels, switches }: { levels: ReactNode[]; switches: ReactNode[] }) {
  const fade = useScrollFade<HTMLDivElement>();
  return <div className="scroll-none flex min-h-0 flex-col overflow-y-auto">
    {levels.length > 0 && <div ref={fade} className="scroll-none scroll-fade flex min-h-row flex-col overflow-y-auto">{levels}</div>}
    {switches.length > 0 && <div className={cn('flex shrink-0 flex-col', levels.length > 0 && 'mt-1 border-t border-line pt-1')}>{switches}</div>}
  </div>;
}

// What a row's menu holds, for the current model or any other: an embedded family's levels (a Fusion pair as its lead,
// level and sidekick), the native reasoning levels, then Fast and the model's other parameters. `setParam` sets a native
// parameter of this row's model, `onSelect` picks one of its variants
function FamilyParams({ family: f, view, hidden, defaultLabel, onSelect, setParam }: {
  family: ModelFamily; view: FamilyView; hidden?: Record<string, string[]>; defaultLabel?: string;
  onSelect: (id: string, also?: Record<string, string>) => void; setParam: SetParam;
}) {
  const v = view.variant;
  const embedded = f.variants.length > 1;
  const nativeToggle = view.modelConfig.find(isFastToggle);
  const nativeSpeed = !nativeToggle ? view.modelConfig.find(isFastControl) : undefined;
  const embeddedSpeed = embedded && !f.fusion && f.hasUltraFast
    ? variantSpeedSelect(f, v, onSelect, view.reasoning)
    : undefined;
  const fast: FastState | undefined = embeddedSpeed
    ? undefined
    : embedded && f.hasFast
      ? (f.fusion ? fusionFast(f, v, onSelect) : variantFast(f, v, onSelect, view.reasoning))
      : nativeToggle && nativeFastState(nativeToggle, hidden?.[nativeToggle.id], value => setParam(nativeToggle.id, value));
  const usedNative = fast && !(embedded && f.hasFast) ? nativeToggle : undefined;
  const speedSelect = !fast && !embeddedSpeed ? nativeSpeed : undefined;
  const priority = embedded && !f.fusion && f.hasPriority ? variantPriority(f, v, onSelect, view.reasoning) : undefined;
  const rest = view.modelConfig.filter(control => control !== usedNative && control !== speedSelect);
  const pickEffort = (e: string) => { const hit = findVariant(f, e, v.fast, false, !!v.priority, !!v.ultraFast); if (hit) onSelect(hit.id); };
  const { levels, switches } = reasoningRows(view.reasoning, setParam, !view.live, defaultLabel);
  const embeddedEfforts = embedded && !view.reasoning.length && hasEmbeddedEfforts(f);
  if (embedded && f.fusion) {
    levels.unshift(<FusionParams key="fusion" family={f} variant={v} onSelect={onSelect} />);
  } else if (embeddedEfforts && thinkingOnly(f)) {
    switches.unshift(<SwitchRow key="thinking" label="Thinking" checked={v.effort === 'Thinking'}
      disabled={!findVariant(f, v.effort === 'Thinking' ? '' : 'Thinking', v.fast, false, !!v.priority, !!v.ultraFast)} onChange={on => pickEffort(on ? 'Thinking' : '')} />);
  } else if (embeddedEfforts) {
    levels.unshift(<LevelList key="embedded" options={f.efforts.map(e => ({ value: e, label: e || t('composer.standard') }))} value={v.effort} onChange={pickEffort} pickModel={!view.live} />);
  }
  if (fast) switches.push(<SwitchRow key="fast" label="Fast" checked={fast.on} disabled={fast.disabled} onChange={fast.set} />);
  if (embeddedSpeed) switches.push(<SelectRow key="embedded-speed" label="Fast" value={embeddedSpeed.value} options={embeddedSpeed.options} onChange={embeddedSpeed.set} />);
  if (speedSelect) switches.push(<SpeedRow key="speed" control={speedSelect} hidden={hidden?.[speedSelect.id]} onChange={value => setParam(speedSelect.id, value)} />);
  if (priority) switches.push(<SwitchRow key="priority" label="Priority" checked={priority.on} disabled={priority.disabled} onChange={priority.set} />);
  for (const control of rest) {
    switches.push(<ModelConfigParams key={control.id} control={control} hidden={hidden?.[control.id]} onChange={value => setParam(control.id, value)} />);
  }
  return <ParamList levels={levels} switches={switches} />;
}

// Rows filed under their source like files under a folder, in first-seen order; rows without one lead, unlabelled.
// Nothing to file with fewer than two sources: the list stays flat
interface SourceGroup<T> { value: string; items: T[] }
function bySource<T>(items: T[], sourceOf: (item: T) => string | undefined): SourceGroup<T>[] | undefined {
  const groups = new Map<string, T[]>();
  for (const item of items) {
    const source = sourceOf(item) ?? '';
    let list = groups.get(source);
    if (!list) { list = []; groups.set(source, list); }
    list.push(item);
  }
  if ([...groups.keys()].filter(Boolean).length < 2) return undefined;
  return [...groups].sort(([a], [b]) => Number(!!a) - Number(!!b)).map(([value, items]) => ({ value, items }));
}
// A Command list's rows: flat, or each source's rows under its label
function grouped<T>(groups: SourceGroup<T>[] | undefined, row: (item: T) => ReactNode) {
  if (!groups) return row;
  return (group: SourceGroup<T>) => (
    <Command.Group key={group.value} items={group.items}>
      {group.value && <Command.GroupLabel>{group.value}</Command.GroupLabel>}
      <Command.Collection>{row}</Command.Collection>
    </Command.Group>
  );
}
type SidekickOption = ConfigControl['options'][number];
// A family's source as a category. An id that only tells two equally named models apart is no category: it stays on the row
const familySource = (f: ModelFamily) => (f.source && !f.variants.some(v => v.id === f.source) ? f.source : undefined);

// Shared row-params menu state and keyboard navigation (ArrowRight opens the highlighted row's parameters,
// Escape / ArrowLeft returns focus to the search input or list) for both LeadPanel and SidekickPanel.
function useParamsMenu() {
  const [menu, setMenu] = useState<{ key: string; row: HTMLElement }>();
  const list = useRef<HTMLDivElement>(null);
  const closeMenu = () => {
    setMenu(undefined);
    // Back where the keys were: the search line, or the list itself
    requestAnimationFrame(() => (list.current?.querySelector<HTMLElement>('input') ?? list.current?.querySelector<HTMLElement>('[role="listbox"]'))?.focus({ preventScroll: true }));
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    // The right arrow steps into the highlighted row's parameters, unless it is moving the caret through a query
    const input = e.target instanceof HTMLInputElement ? e.target : undefined;
    if (e.key !== 'ArrowRight' || (input && input.selectionStart !== input.value.length)) return;
    const row = list.current?.querySelector<HTMLElement>('[data-highlighted][data-family][data-has-params]');
    if (!row) return;
    e.preventDefault();
    setMenu({ key: row.dataset.family!, row });
  };
  const toggleMenu = (key: string, row: HTMLElement) => setMenu(m => (m?.key === key ? undefined : { key, row }));
  return { menu, setMenu, list, closeMenu, onKeyDown, toggleMenu };
}

// One model family row, shared by LeadPanel and SidekickPanel: mark, name, live/remembered params, and check / params-menu trigger
function ModelFamilyRow<T>({ family: f, value, view, checked, paramsOpen, twoLine, onPick, onToggleParams }: {
  family: ModelFamily;
  value: T;
  view: FamilyView;
  checked: boolean;
  paramsOpen: boolean;
  twoLine?: boolean;
  onPick: (row: HTMLElement) => void;
  onToggleParams?: (row: HTMLElement) => void;
}) {
  return <Command.Item key={f.key} value={value} title={f.description} data-family={f.key} data-has-params={onToggleParams ? '' : undefined}
    data-params={paramsOpen ? '' : undefined} className={cn('group/row', twoLine && 'min-h-0 py-1.5')} onClick={e => onPick(e.currentTarget)}>
    <OptionContent icon={<ModelMark family={f.name} brand={f.brand} />} description={familySource(f) ? undefined : f.source}
      trail={<RowTrail checked={checked} label={onToggleParams ? t('composer.modelParams', { model: f.name }) : undefined} onOpen={onToggleParams} />}>
      <span className="flex min-w-0 items-baseline gap-1">
        <span className={f.fusion ? 'shrink-0' : 'truncate'}>{f.name}</span>
        <RowParams family={f} view={view} />
      </span>
    </OptionContent>
  </Command.Item>;
}

// The model list: the whole panel, or the lead's side of PairSwitch (which sets the panel's height). Every row carries
// the level and Fast its model runs with; a row with parameters opens them in a menu beside it.
function LeadPanel(props: ModelPanelProps & { searchable?: boolean }) {
  const { families, cur, curVar, onSelect, close, reasoning = [], modelConfig = [], hiddenConfig, onSetConfig, addFor, defaultLabel } = props;
  const groups = useMemo(() => bySource(families, familySource), [families]);
  const twoLine = families.some(f => f.source && !familySource(f));
  const { menu, list, closeMenu, onKeyDown, toggleMenu } = useParamsMenu();
  const searchable = props.searchable ?? families.length > 1;
  const add = addFor?.();
  const views = useMemo(() => new Map(families.map(f => [f.key, familyView(f, props)])),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [families, cur, curVar, reasoning, modelConfig, props.model, props.memory, props.shapes, defaultLabel]);
  const opened = menu && families.find(f => f.key === menu.key);
  const openedView = opened && views.get(opened.key);
  return (
    <>
      {add && !searchable && <div className="mb-1 flex shrink-0 items-center justify-between px-2 pt-0.5">
        <span className="text-3 text-fg-3">{t('settings.agentTab.models')}</span>
        {add}
      </div>}
      {/* Always listed, a lone model too: its checked row is what the panel is about */}
      <div ref={list} className="flex min-h-0 flex-col" onKeyDown={onKeyDown}>
        <Command.Root<ModelFamily> items={groups ?? families} value={cur ?? null} itemToStringLabel={f => [f.name, f.source].filter(Boolean).join(' ')}
          itemToStringValue={f => f.key} isItemEqualToValue={(a, b) => a.key === b.key}>
          <Command.Input visible={searchable} action={add} />
          <Command.Empty />
          <Command.List searchable={searchable} aria-label={props.model?.name || t('settings.agentTab.models')}>
            {grouped(groups, (f: ModelFamily) => {
              const view = views.get(f.key)!;
              const toggle = viewHasParams(f, view) ? (row: HTMLElement) => toggleMenu(f.key, row) : undefined;
              // With only the current model to pick, the whole row opens its parameters instead of reselecting it.
              const only = families.length === 1 && view.live && !defaultLabel;
              return <ModelFamilyRow key={f.key} family={f} value={f} view={view} checked={f === cur}
                paramsOpen={menu?.key === f.key} twoLine={twoLine} onToggleParams={toggle}
                onPick={only && toggle ? toggle : () => { onSelect(view.variant.id); close(); }} />;
            })}
          </Command.List>
        </Command.Root>
      </div>
      {opened && openedView && viewHasParams(opened, openedView) && menu.row.isConnected && <ParamsMenu anchor={menu.row} onClose={closeMenu}>
        <FamilyParams family={opened} view={openedView} hidden={hiddenConfig} defaultLabel={defaultLabel}
          // Another model's parameter is picked together with the model: the engine sets it once the model has landed
          onSelect={onSelect}
          setParam={(id, value) => (openedView.live ? onSetConfig?.(id, value) : onSelect(openedView.variant.id, { ...openedView.picks, [id]: value }))} />
      </ParamsMenu>}
    </>
  );
}

// The pair switch's sidekick side of a Fusion pair: the sidekicks Devin pairs with the lead in use, each with its level as
// the pair names it. A pick is the pair with that sidekick, the lead, its level and Fast staying (findFusionVariant)
function FusionSidekicks({ family: f, variant: v, sidekicks, onSelect, add }: { add?: ReactNode; family: ModelFamily; variant: ModelVariant; sidekicks: string[]; onSelect: (id: string) => void }) {
  const pick = (sidekick: string) => {
    const hit = findFusionVariant(f, { lead: v.lead ?? '', effort: v.effort, sidekick, fast: v.fast });
    if (hit) onSelect(hit.id);
  };
  return <div className="flex min-h-0 flex-1 flex-col">
    <Command.Root<string> items={sidekicks} value={v.sidekick ?? null}>
      <Command.Input action={add} />
      <Command.Empty />
      <Command.List searchable fill aria-label={t('composer.sidekick')}>
        {(s: string) => {
          const p = parseModelName(s);
          return <Command.Item key={s} value={s} onClick={() => pick(s)}>
            <OptionContent icon={<ModelMark family={p.family} />} checked={s === v.sidekick} checkSlot>
              <span className="flex min-w-0 items-baseline gap-1"><span className="truncate">{p.family}</span>{p.effort && <span className="shrink-0 text-3 text-fg-3">{p.effort}</span>}</span>
            </OptionContent>
          </Command.Item>;
        }}
      </Command.List>
    </Command.Root>
  </div>;
}

// Every native Fast shape (Devin's Standard / Fast select, an adapter boolean) as one toggle; hidden values stay respected
function nativeFastState(control: ConfigControl, hidden: string[] | undefined, onChange: (value: string) => void): FastState {
  const on = fastOn(control);
  const next = fastValue(control, !on);
  return { on, disabled: !visibleOptions(control.options, hidden, control.value).some(option => option.id === next), set: () => onChange(next) };
}

// Embedded Fast: the same effort with Fast flipped, standard context first (1M is not offered), else the current context.
// The flip is a model switch (Droid's `claude-opus-5-5` / `claude-opus-5-5-fast`), so the native levels shown ride along
// as `also`: otherwise the engine replays what the other variant last ran with and the effort jumps with the switch
function variantFast(f: ModelFamily, v: ModelVariant, onSelect: (id: string, also?: Record<string, string>) => void, reasoning: ConfigControl[] = []): FastState {
  const at = (long: boolean) => f.variants.find(x => x.effort === v.effort && x.fast === !v.fast && !x.ultraFast && x.long === long && !!x.priority === !!v.priority);
  const hit = at(false) ?? at(v.long);
  const levels = Object.fromEntries(reasoning.flatMap(c => (c.value === undefined ? [] : [[c.id, c.value]])));
  return { on: v.fast, disabled: !hit, set: () => { if (hit) onSelect(hit.id, Object.keys(levels).length ? levels : undefined); } };
}

// Embedded multi-tier speed (e.g. Droid's GPT-6.2 Sol with Off / Fast / Ultra Fast, or GPT-6 Astra with Off / Ultra Fast):
// renders the same SelectRow as native multi-tier speed controls and carries native reasoning levels along in `also`
function variantSpeedSelect(f: ModelFamily, v: ModelVariant, onSelect: (id: string, also?: Record<string, string>) => void, reasoning: ConfigControl[] = []) {
  type Tier = 'standard' | 'fast' | 'ultrafast';
  const match = (tier: Tier) => {
    const at = (long: boolean) => f.variants.find(x =>
      x.effort === v.effort && x.long === long && !!x.priority === !!v.priority
      && (tier === 'ultrafast' ? !!x.ultraFast : tier === 'fast' ? x.fast : !x.fast && !x.ultraFast));
    return at(false) ?? at(v.long);
  };
  const tiers: { value: Tier; label: string; present: boolean }[] = [
    { value: 'standard', label: 'Off', present: f.variants.some(x => !x.fast && !x.ultraFast) },
    { value: 'fast', label: 'Fast', present: f.hasFast },
    { value: 'ultrafast', label: 'Ultra Fast', present: f.hasUltraFast },
  ];
  const options = tiers.filter(tier => tier.present).map(tier => ({ value: tier.value, label: tier.label, disabled: !match(tier.value) }));
  if (options.length < 2) return undefined;
  const levels = Object.fromEntries(reasoning.flatMap(c => (c.value === undefined ? [] : [[c.id, c.value]])));
  const value: Tier = v.ultraFast ? 'ultrafast' : v.fast ? 'fast' : 'standard';
  return {
    value,
    options,
    set: (tier: Tier) => {
      const hit = match(tier);
      if (hit) onSelect(hit.id, Object.keys(levels).length ? levels : undefined);
    },
  };
}

// Embedded Priority (Devin's paid Priority tier beside Free SWE-2 models): flip priority while keeping effort / speed /
// context when offered, otherwise land on the target tier's first variant ("SWE-2 High" ↔ "SWE-2 Medium Priority").
// Native reasoning levels ride along in `also` so the user's effort stays put across the model switch.
function variantPriority(f: ModelFamily, v: ModelVariant, onSelect: (id: string, also?: Record<string, string>) => void, reasoning: ConfigControl[] = []): FastState {
  const pool = f.variants.filter(x => !!x.priority === !v.priority);
  const hit = pool.find(x => x.effort === v.effort && x.fast === v.fast && !!x.ultraFast === !!v.ultraFast && !x.long)
    ?? pool.find(x => x.effort === v.effort && x.fast === v.fast && !!x.ultraFast === !!v.ultraFast && x.long === v.long)
    ?? pool.find(x => x.fast === v.fast && !!x.ultraFast === !!v.ultraFast && !x.long)
    ?? pool[0];
  const levels = Object.fromEntries(reasoning.flatMap(c => (c.value === undefined ? [] : [[c.id, c.value]])));
  return { on: !!v.priority, disabled: !hit, set: () => { if (hit) onSelect(hit.id, Object.keys(levels).length ? levels : undefined); } };
}

// Fusion Fast is pair-level: offered when the same lead, effort and sidekick exist with Fast flipped
function fusionFast(f: ModelFamily, v: ModelVariant, onSelect: (id: string) => void): FastState {
  const lead = v.lead ?? f.fusion?.leads[0] ?? '';
  const can = f.variants.some(x => x.lead === lead && x.effort === v.effort && x.sidekick === v.sidekick && x.fast === !v.fast);
  return { on: v.fast, disabled: !can, set: on => {
    const hit = findFusionVariant(f, { lead, effort: v.effort, sidekick: v.sidekick, fast: on });
    if (hit) onSelect(hit.id);
  } };
}

// A family whose only levels are Standard / Thinking gets a Thinking switch.
const thinkingOnly = (f: ModelFamily) => f.efforts.length === 2 && f.efforts.includes('') && f.efforts.includes('Thinking');
const fusionEfforts = (f: ModelFamily, v: ModelVariant) => {
  const lead = v.lead ?? f.fusion?.leads[0] ?? '';
  return f.efforts.filter(e => f.variants.some(x => x.lead === lead && x.effort === e));
};

// Category chooses placement; unfamiliar model parameters retain their advertised labels and wire values.
// Fast never reaches here when the panel already shows its toggle
function ModelConfigParams({ control, hidden, onChange }: { control: ConfigControl; hidden?: string[]; onChange: (value: string) => void }) {
  const options = visibleOptions(control.options, hidden, control.value);
  if (isFastToggle(control)) {
    const fast = nativeFastState(control, hidden, onChange);
    return <SwitchRow label="Fast" checked={fast.on} disabled={fast.disabled} onChange={fast.set} />;
  }
  if (isFastControl(control)) {
    return <SpeedRow control={control} hidden={hidden} onChange={onChange} />;
  }
  // An ACP boolean arrives as a synthetic Off/On pair; the panel shows it as the switch it really is
  if (control.type === 'boolean') {
    return <SwitchRow label={control.name} checked={control.value === 'true'} onChange={on => onChange(on ? 'true' : 'false')} />;
  }
  return <SelectRow label={control.name} options={options.map(option => ({ value: option.id, label: option.name }))} value={control.value ?? ''} onChange={onChange} />;
}

// Devin's Fusion pair as its own picker's controls, three rows each opening a menu: Lead, Effort (what that lead offers),
// Sidekick. Every change resolves to a real option through findFusionVariant, so a combination the agent
// doesn't offer lands on the nearest one instead of failing; a sidekick the current lead cannot take is disabled rather than hidden
function FusionParams({ family: f, variant: v, onSelect }: { family: ModelFamily; variant: ModelVariant; onSelect: (id: string) => void }) {
  const { leads, sidekicks } = f.fusion!;
  const lead = v.lead ?? leads[0] ?? '';
  const ofLead = f.variants.filter(x => x.lead === lead);
  const efforts = fusionEfforts(f, v);
  const pick = (want: Partial<{ lead: string; effort: string; sidekick: string; fast: boolean }>) => {
    const hit = findFusionVariant(f, { lead, effort: v.effort, sidekick: v.sidekick, fast: v.fast, ...want });
    if (hit) onSelect(hit.id);
  };
  const offers = (sidekick: string) => ofLead.some(x => x.effort === v.effort && x.sidekick === sidekick);
  return (
    <div className="flex flex-col">
      <SelectRow label={t('composer.lead')} options={leads.map(l => ({ value: l, label: l }))} value={lead} onChange={l => pick({ lead: l })} />
      {efforts.length > 1 && <SelectRow label={t('composer.effort')} options={efforts.map(e => ({ value: e, label: e || t('composer.standard') }))} value={v.effort} onChange={e => pick({ effort: e })} />}
      <SelectRow label={t('composer.sidekick')} options={sidekicks.map(s => ({ value: s, label: s, disabled: !offers(s) }))} value={v.sidekick ?? ''} onChange={s => pick({ sidekick: s })} />
    </div>
  );
}

type SidekickItem = { kind: 'none'; key: string; option: SidekickOption } | { kind: 'family'; key: string; family: ModelFamily; cli?: SidekickCli };
const sidekickItemSource = (item: SidekickItem) => (item.kind === 'family' ? familySource(item.family) : undefined);

// What a sidekick family row stands for: the picked family reads the live effort / Fast selects and active variant,
// another reads the shape the engine remembers for its variant (falling back to a sibling variant in the same family).
// That shape carries the pick in use over (what a switch would land on), so its rows stay in the menu while the row
// itself spells nothing out (RowParams `own` reads `picks`): else every never-picked row would follow the live effort
function sidekickFamilyView(
  f: ModelFamily,
  cur: ModelFamily | undefined,
  curVar: ModelVariant | undefined,
  effort: ConfigControl | undefined,
  fastControl: ConfigControl | undefined,
  shapes: ModelShapes | undefined,
): FamilyView {
  if (f === cur && curVar) {
    return {
      variant: curVar,
      reasoning: effort && reasoningVisible(effort) ? [effort] : [],
      modelConfig: fastControl ? [fastControl] : [],
      live: true,
    };
  }
  const variant = f.variants[0]!;
  const shape = shapes?.[variant.id] ?? f.variants.map(v => shapes?.[v.id]).find(Boolean);
  if (!shape) return { variant, reasoning: [], modelConfig: [], live: false };
  const split = composerControls(shape);
  return { variant, reasoning: split.sidekickEffort.filter(reasoningVisible), modelConfig: split.sidekickFast, live: false };
}

// The sidekick side: none, or any model family the sidekick select offers, grouped identically to LeadPanel (collapsing
// embedded effort / Fast / 1M variants into one row with a params menu beside it). A pick keeps the panel open, since
// the level or Fast is set from that row. The side fills the lead's height (`.pair-view`).
// Models from two or more CLIs (the host's select) get a rail of CLI marks down the left edge: the list holds the open
// CLI's families, filed by channel, so a group label always names a channel, never a CLI. A query searches every CLI, each
// one's matches under its mark and, inside it, their channel (picked in lab/sidekick-source-pick.preview.html)
function SidekickPanel({ control, effort, fast: fastControl, shapes, onSetConfig, addFor }: {
  addFor?: (agentId?: string) => ReactNode;
  control: ConfigControl; effort?: ConfigControl; fast?: ConfigControl; shapes?: ModelShapes; onSetConfig: (id: string, value: string, also?: Record<string, string>) => void;
}) {
  const { menu, setMenu, list, closeMenu, onKeyDown, toggleMenu } = useParamsMenu();
  const clis = useMemo(() => sidekickClis(control.options), [control.options]);
  const railed = clis.length > 1;
  const noneItems: SidekickItem[] = useMemo(
    () => control.options.filter(o => o.id === NO_SIDEKICK).map(option => ({ kind: 'none', key: option.id, option })),
    [control.options],
  );
  const { entriesByCli, allEntries } = useMemo(() => {
    const byCli = new Map<string, SidekickItem[]>();
    if (clis.length > 0) {
      const all: SidekickItem[] = [];
      for (const cli of clis) {
        const list: SidekickItem[] = sidekickFamilies(cli.options, cli.id).map(family => ({ kind: 'family', key: family.key, family, cli }));
        byCli.set(cli.id, list);
        all.push(...list);
      }
      return { entriesByCli: byCli, allEntries: all };
    }
    return {
      entriesByCli: byCli,
      allEntries: sidekickFamilies(control.options).map((family): SidekickItem => ({ kind: 'family', key: family.key, family })),
    };
  }, [clis, control.options]);
  const pickedEntry = useMemo(() => {
    const val = control.value;
    if (!val || val === NO_SIDEKICK) return;
    return allEntries.find(e => e.kind === 'family' && e.family.variants.some(v => v.id === val));
  }, [allEntries, control.value]);
  const pickedFamily = pickedEntry?.kind === 'family' ? pickedEntry.family : undefined;
  const pickedVariant = pickedFamily?.variants.find(v => v.id === control.value);
  const pickedCliId = pickedEntry?.kind === 'family' ? pickedEntry.cli?.id : undefined;
  const cur: SidekickItem | undefined = pickedEntry ?? (control.value === undefined || control.value === NO_SIDEKICK ? noneItems[0] : undefined);
  // Every open starts on the picked sidekick's CLI, else the session's own (the select lists it first)
  const [openCli, setOpenCli] = useState(() => pickedCliId);
  const open = clis.find(c => c.id === openCli) ?? clis.find(c => c.id === pickedCliId) ?? clis[0];
  const [query, setQuery] = useState('');
  const searching = railed && query.trim() !== '';
  const views = useMemo(
    () => new Map(allEntries.map(e => [e.key, sidekickFamilyView((e as Extract<SidekickItem, { kind: 'family' }>).family, pickedFamily, pickedVariant, effort, fastControl, shapes)])),
    [allEntries, pickedFamily, pickedVariant, effort, fastControl, shapes],
  );
  const visibleEntries = !railed || !open ? allEntries : searching ? allEntries : (entriesByCli.get(open.id) ?? []);
  const twoLine = visibleEntries.some(e => e.kind === 'family' && e.family.source && !familySource(e.family));
  const items = useMemo((): SidekickItem[] | SidekickGroup[] => {
    if (!railed || !open) {
      const shown = [...noneItems, ...allEntries];
      return bySource(shown, sidekickItemSource) ?? shown;
    }
    if (!searching) {
      const shown = [...noneItems, ...(entriesByCli.get(open.id) ?? [])];
      return bySource(shown, sidekickItemSource) ?? shown;
    }
    return [{ value: '', items: noneItems }, ...clis.flatMap(cli => {
      const es = entriesByCli.get(cli.id) ?? [];
      return (bySource(es, sidekickItemSource) ?? [{ value: '', items: es }])
        .map(g => ({ value: `${cli.id}/${g.value}`, items: g.items, cli, channel: g.value || undefined }));
    })];
  }, [noneItems, allEntries, entriesByCli, railed, open, searching, clis]);
  const openedEntry = menu && allEntries.find(e => e.key === menu.key);
  const openedFamily = openedEntry?.kind === 'family' ? openedEntry.family : undefined;
  const openedCli = openedEntry?.kind === 'family' ? openedEntry.cli : undefined;
  const openedView = openedFamily && views.get(openedFamily.key);
  const openOn = (cli: string | undefined) => {
    setMenu(undefined);
    setQuery('');
    setOpenCli(cli);
  };
  const row = (item: SidekickItem) => {
    if (item.kind === 'none') {
      return <Command.Item key={item.key} value={item} data-family={item.key}
        onClick={() => onSetConfig(control.id, item.option.id)} className="group/row">
        <OptionContent icon={<Ban className="text-fg-3" strokeWidth={1.75} />} checked={item === cur} checkSlot={!!cur}>{t('composer.sidekickNone')}</OptionContent>
      </Command.Item>;
    }
    const view = views.get(item.key)!;
    return <ModelFamilyRow key={item.key} family={item.family} value={item} view={view} checked={item === cur}
      paramsOpen={menu?.key === item.key} twoLine={twoLine}
      // A pick found by a query lands the list on its CLI
      onPick={() => { onSetConfig(control.id, view.variant.id); if (searching && item.cli) openOn(item.cli.id); }}
      onToggleParams={viewHasParams(item.family, view) ? el => toggleMenu(item.key, el) : undefined} />;
  };
  const body = <Command.List searchable fill aria-label={t('composer.sidekick')}>
    {searching ? searchGroup(row) : grouped(isGroups(items) ? items : undefined, row)}
  </Command.List>;
  const add = addFor?.(railed && !searching ? open?.id : undefined);
  return <>
    <div ref={list} className="flex min-h-0 flex-1 flex-col" onKeyDown={onKeyDown}>
      <Command.Root<SidekickItem> items={items} value={cur ?? null} itemToStringValue={i => i.key} isItemEqualToValue={(a, b) => a.key === b.key}
        inputValue={query} onInputValueChange={setQuery}
        itemToStringLabel={i => (i.kind === 'none' ? t('composer.sidekickNone') : [i.family.name, familySource(i.family), i.cli?.name].filter(Boolean).join(' '))}>
        <Command.Input action={add} />
        {railed && open
          ? <div className="flex min-h-0 flex-1">
            <CliRail clis={clis} open={searching ? undefined : open.id} onOpen={openOn} />
            <div className="flex min-w-0 flex-1 flex-col"><Command.Empty />{body}</div>
          </div>
          : <><Command.Empty />{body}</>}
      </Command.Root>
    </div>
    {menu && openedFamily && openedView && menu.row.isConnected && <ParamsMenu anchor={menu.row} onClose={closeMenu}>
      <FamilyParams family={openedFamily} view={openedView}
        onSelect={(id, also) => { onSetConfig(control.id, id, also); if (searching && openedCli) openOn(openedCli.id); }}
        setParam={(id, value) => (openedView.live ? onSetConfig(id, value) : onSetConfig(control.id, openedView.variant.id, { [id]: value }))} />
    </ParamsMenu>}
  </>;
}

// A group of the sidekick list: a channel's rows; while a query searches every CLI, also the CLI they run in
interface SidekickGroup extends SourceGroup<SidekickItem> { cli?: SidekickCli; channel?: string }
const isGroups = (items: SidekickItem[] | SidekickGroup[]): items is SidekickGroup[] => !!items[0] && 'items' in items[0];

// The CLIs down the sidekick list's left edge, one mark per row so each lines up with a row beside it; the open one is
// lit, none while a query searches them all. It scrolls on its own, with no bar, however many CLIs there are
function CliRail({ clis, open, onOpen }: { clis: SidekickCli[]; open?: string; onOpen: (cli: string) => void }) {
  const rail = useRef<HTMLDivElement>(null);
  const fade = useScrollFade<HTMLDivElement>();
  const scroller = useCallback((el: HTMLDivElement | null) => { rail.current = el; return fade(el); }, [fade]);
  // The open CLI in view when the panel opens, scrolling the rail alone (scrollIntoView would move the conversation too)
  useLayoutEffect(() => {
    const el = rail.current, on = el?.querySelector<HTMLElement>('[aria-pressed="true"]');
    if (!el || !on) return;
    const er = el.getBoundingClientRect(), or = on.getBoundingClientRect();
    if (or.top < er.top || or.bottom > er.bottom) el.scrollTop += or.top - er.top - (er.height - or.height) / 2;
  }, []);
  // A scrolled rail fades the edge that still hides marks instead of slicing one in half; the rule sits on the outer box
  // so it stays whole while the marks fade
  return <div className="mr-1 flex shrink-0 border-r border-line pr-1">
    <div ref={scroller} role="group" aria-label={t('common.agent')} className="scroll-none scroll-fade flex flex-col overflow-y-auto">
      {clis.map(cli => {
        const on = cli.id === open;
        return <button key={cli.id} type="button" title={cli.name} aria-label={cli.name} aria-pressed={on} onClick={() => onOpen(cli.id)}
          className={cn('flex size-row shrink-0 items-center justify-center rounded-md outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-fg-2',
            on ? 'bg-active text-fg-1' : 'text-fg-3 hover:text-fg-1')}>
          <AgentMark id={cli.id} name={cli.name} />
        </button>;
      })}
    </div>
  </div>;
}

// A query's matches across every CLI, one group per CLI and channel under one label: the CLI's mark and name, then the
// channel in the fainter ink. No second, stepped-in label line: a bare channel name between rows read as a broken row
function searchGroup(row: (item: SidekickItem) => ReactNode) {
  return (g: SidekickGroup) => (
    <Command.Group key={g.value} items={g.items}>
      {g.cli && <Command.GroupLabel className="flex items-center gap-2 pl-2">
        <span className="flex size-icon shrink-0 items-center justify-center [&_svg]:size-3"><AgentMark id={g.cli.id} name={g.cli.name} /></span>
        <span className="flex min-w-0 items-baseline gap-1.5"><span className="shrink-0 text-fg-2">{g.cli.name}</span>{g.channel && <span className="truncate">{g.channel}</span>}</span>
      </Command.GroupLabel>}
      <Command.Collection>{row}</Command.Collection>
    </Command.Group>
  );
}

// Flat configOption menu; long lists are searchable. Vendor marks only appear when at least one option has a known brand
// (Grok's monolithic model list) — a thought_level menu of "Low / High" stays text-only instead of earning letter tiles
function OptionMenu({ control: c, end, onSelect, onSetConfig, onOpenChange }: OptionMenuProps) {
  const pick = (v: string) => (onSelect ? onSelect(v) : onSetConfig?.(c.id, v));
  const branded = c.options.some(o => optionBrand(o));
  const cur = c.options.find(o => o.id === c.value);
  const curIcon = branded && cur && optionBrand(cur) ? <ModelMark family={cur.name} brand={optionBrand(cur)} /> : undefined;
  const [open, setOpen] = useState(false);
  const trigger = <Chip narrow="text" title={c.name} icon={curIcon}>{cur?.name ?? c.name}</Chip>;
  const twoLine = c.options.some(o => o.description);
  const content = (o: ConfigControl['options'][number]) => <OptionContent
    icon={branded ? <ModelMark family={o.name} brand={optionBrand(o)} /> : undefined}
    description={o.description} checked={o.id === c.value} checkSlot={!!cur}>{o.name}</OptionContent>;
  if (c.options.length >= SEARCH_FROM) return <Popover.Root open={open} onOpenChange={setOpen} onOpenLifecycle={onOpenChange}>
    <Popover.Trigger render={trigger} />
    <Popover.Portal><Popover.Positioner side="top" align={end ? 'end' : 'start'} width="md"><Popover.Popup palette="menu">
      <Command.Root items={c.options} value={cur ?? null} itemToStringValue={o => o.id} itemToStringLabel={o => [o.name, o.description].filter(Boolean).join(' ')}
        isItemEqualToValue={(a, b) => a.id === b.id}>
        <Command.Input /><Command.Empty />
        <Command.List searchable>{(o: ConfigControl['options'][number]) => <Command.Item key={o.id} value={o}
          className={twoLine ? 'min-h-0 py-1.5' : undefined} onClick={() => { pick(o.id); setOpen(false); }}>{content(o)}</Command.Item>}</Command.List>
      </Command.Root>
    </Popover.Popup></Popover.Positioner></Popover.Portal>
  </Popover.Root>;
  return <DropdownMenu.Root onOpenLifecycle={onOpenChange}>
    <DropdownMenu.Trigger render={trigger} />
    <DropdownMenu.Portal><DropdownMenu.Positioner side="top" align={end ? 'end' : 'start'} width="md"><DropdownMenu.Popup>
      <DropdownMenu.RadioGroup value={c.value} className="scroll-none flex max-h-pop flex-col overflow-y-auto">
        {c.options.map(o => <DropdownMenu.RadioItem key={o.id} value={o.id} onClick={() => pick(o.id)} className={twoLine ? 'min-h-0 py-1.5' : undefined}>{content(o)}</DropdownMenu.RadioItem>)}
      </DropdownMenu.RadioGroup>
    </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
  </DropdownMenu.Root>;
}
