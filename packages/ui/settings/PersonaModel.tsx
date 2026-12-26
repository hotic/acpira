import { useMemo, useState } from 'react';
import { effortLabel, isFastControl, isFastToggle, isReasoningControl, speedTier, speedValue } from '@acpira/shared/composerControls';
import { isModelControl, shapeFor, type ModelShapes } from '@acpira/shared/modelShapes';
import { groupModels, optionBrand } from '@acpira/shared/models';
import type { SubagentPersona } from '@acpira/shared/subagents';
import type { ConfigControl } from '@acpira/shared/transcript';
import { FastIcon, ModelOptions } from '../chat/ModelPicker';
import { ModelMark } from '../chat/ModelMark';
import { SelectTrigger } from '../chrome/controls';
import { t } from '../i18n';
import { Popover } from '../ui/Popover';

const DEFAULT_MODEL = '';

export function modelControlOf(controls?: ConfigControl[]): ConfigControl | undefined {
  return controls?.find(c => c.id === 'model' && c.type !== 'boolean') ?? controls?.find(isModelControl);
}

// Only the parameters a persona can save. Another session's current values are not settings for this subagent.
function modelParams(controls: ConfigControl[], p?: SubagentPersona): ConfigControl[] {
  const effort = controls.find(isReasoningControl);
  const speed = controls.filter(c => c.category === 'speed' || c.category === 'model_config');
  const fast = speed.find(isFastToggle) ?? speed.find(isFastControl);
  const result: ConfigControl[] = [];
  if (effort || p?.effort) {
    const c = effort ?? { id: 'effort', name: t('composer.effort'), category: 'thought_level', options: [] };
    // A saved level no longer offered is still visible and can be cleared.
    const value = p?.effort;
    const options = value && !c.options.some(o => o.id === value) ? [...c.options, { id: value, name: value }] : c.options;
    result.push({ ...c, options, value });
  }
  if (fast) result.push({ ...fast, value: speedValue(fast, p?.speed ?? 'standard') });
  return result;
}

// The chat model panel in a settings field: a row's parameter pick saves the target model and setting together.
export function PersonaModel({ persona: p, controls, shapes, onChange }: {
  persona: SubagentPersona; controls?: ConfigControl[]; shapes?: ModelShapes;
  onChange: (patch: Partial<SubagentPersona>) => void;
}) {
  const [open, setOpen] = useState(false);
  const label = t('subagents.page.model');
  const defaultLabel = t('subagents.page.cliDefault');
  const live = modelControlOf(controls);
  const options = useMemo(() => {
    const offered = live?.options ?? [];
    const stored = p.model && !offered.some(o => o.id === p.model) ? [{ id: p.model, name: p.model }] : [];
    return [{ id: DEFAULT_MODEL, name: defaultLabel }, ...stored, ...offered.filter(o => o.id !== DEFAULT_MODEL)];
  }, [defaultLabel, live, p.model]);
  const model: ConfigControl = { id: live?.id ?? 'model', category: 'model', name: label, value: p.model ?? DEFAULT_MODEL, options };
  const picked = options.find(o => o.id === model.value)!;
  const paramShapes = useMemo<ModelShapes>(() => {
    const known = { ...shapes, ...(controls && { [DEFAULT_MODEL]: controls, ...(live?.value && { [live.value]: controls }) }) };
    return Object.fromEntries(Object.entries(known).map(([id, shape]) => [id, modelParams(shape)]));
  }, [shapes, controls, live?.value]);
  const active = modelParams(shapeFor(paramShapes, model, picked.id) ?? [], p);
  const reasoning = active.filter(isReasoningControl);
  const modelConfig = active.filter(isFastControl);
  const pick = (id: string, also?: Record<string, string>) => {
    if (id === DEFAULT_MODEL && !also) {
      onChange({ model: undefined, effort: undefined, speed: undefined });
      return;
    }
    const target = id === model.value ? active : shapeFor(paramShapes, model, id);
    const effort = target?.find(isReasoningControl);
    const fast = target?.find(isFastControl);
    const level = effort && also?.[effort.id];
    const speed = fast && also?.[fast.id];
    // Carry explicit choices unless the target is known not to support them.
    const keepEffort = !target || effort?.options.some(o => o.id === p.effort);
    const keepSpeed = !target || (p.speed && fast && speedValue(fast, p.speed) !== undefined);
    onChange({
      model: id || undefined,
      effort: level === undefined ? (keepEffort ? p.effort : undefined) : level || undefined,
      speed: speed !== undefined && fast ? speedTier({ ...fast, value: speed }) : (keepSpeed ? p.speed : undefined),
    });
  };
  const pickedFamily = useMemo(
    () => (picked.id ? groupModels(options, p.agent).find(f => f.variants.some(v => v.id === picked.id)) : undefined),
    [options, p.agent, picked.id],
  );
  const pickedVar = pickedFamily?.variants.find(v => v.id === picked.id);
  const levelOption = reasoning[0]?.options.find(o => o.id === p.effort);
  const level = levelOption && effortLabel(levelOption);
  const shownSpeed = p.speed ?? (pickedVar?.ultraFast ? 'ultrafast' : pickedVar?.fast ? 'fast' : undefined);
  const speed = shownSpeed === 'ultrafast' ? 'Ultra Fast' : shownSpeed === 'fast' ? 'Fast' : undefined;
  const displayName = pickedFamily?.name ?? picked.name;
  const summary = [displayName, level, speed].filter(Boolean).join(' ');
  return <Popover.Root open={open} onOpenChange={setOpen}>
    <Popover.Trigger render={<SelectTrigger className="w-full" aria-label={label} title={summary}
      icon={picked.id && <ModelMark family={displayName} brand={pickedFamily?.brand ?? optionBrand(picked, p.agent)} />}>
      <span className="flex min-w-0 flex-1 items-baseline gap-1">
        <span className="min-w-0 truncate">{displayName}</span>
        {level && <span className="shrink-0 text-fg-3">{level}</span>}
        {speed && <FastIcon ultra={shownSpeed === 'ultrafast'} label={speed} className="self-center" />}
      </span>
    </SelectTrigger>} />
    <Popover.Portal><Popover.Positioner align="end" width="lg"><Popover.Popup palette="menu" aria-label={label}>
      <ModelOptions control={model} agent={p.agent} onSelect={pick} close={() => setOpen(false)} params={{
        defaultLabel, reasoning, modelConfig, shapes: paramShapes, onSetConfig: (id, value) => pick(picked.id, { [id]: value }),
      }} />
    </Popover.Popup></Popover.Positioner></Popover.Portal>
  </Popover.Root>;
}
