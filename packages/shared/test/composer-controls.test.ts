import { describe, expect, it } from 'vitest';
import { chipTags, composerControls, effortOptions, familyLabel, fastOn, fastValue, findSidekickFamily, isFastControl, isFastToggle, isUltraLevel, levelShort, modelConfigChip, presentReasoning, reasoningChip, reasoningVisible, sidekickChannel, sidekickClis, sidekickFamilies, speedTier, thoughtCorrection } from '../composerControls';
import { groupModels } from '../models';
import type { ConfigControl } from '../transcript';

const kimiThink = (value: string, names: string[]): ConfigControl => ({
  id: 'thinking', name: 'Thinking', category: 'thought_level', value,
  options: names.map(name => ({ id: name, name: `Thinking ${name[0]!.toUpperCase()}${name.slice(1)}` })),
});

describe('shared composer controls', () => {
  it('keeps native Kimi reasoning out of model-name grouping', () => {
    const thinking: ConfigControl = {
      id: 'thinking', name: 'Thinking', category: 'thought_level', value: 'high',
      options: ['Low', 'High', 'Max'].map(name => ({ id: name.toLowerCase(), name: `Thinking ${name}` })),
    };
    const model: ConfigControl = { id: 'model', name: 'Model', category: 'model', options: [{ id: 'asgard/kimi-k3', name: 'K3' }] };
    expect(composerControls([model, thinking])).toEqual({ models: [model], reasoning: [thinking], modelConfig: [], collaboration: [], permission: [], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [] });
    expect(composerControls([{ ...thinking, category: undefined }]).reasoning).toHaveLength(1);
  });

  it('places native model_config beside reasoning without parsing it into model families', () => {
    const speed: ConfigControl = { id: 'speed', name: 'Speed', category: 'model_config', value: 'standard', options: [
      { id: 'standard', name: 'Standard' }, { id: 'fast', name: 'Fast' },
    ] };
    const model: ConfigControl = { id: 'model', name: 'Model', category: 'model', value: 'claude-opus-5-medium', options: [
      { id: 'claude-opus-5-medium', name: 'Claude Opus 5' },
    ] };
    const reasoning = kimiThink('medium', ['low', 'medium', 'high', 'xhigh', 'max']);
    const custom = { ...speed, id: 'custom-speed', category: '_custom' };
    const parameter: ConfigControl = { id: 'context', name: 'Context', category: 'model_config', value: 'context:1m', options: [
      { id: 'context:normal', name: 'Context Standard' }, { id: 'context:1m', name: 'Context 1M' },
    ] };
    expect(composerControls([model, speed, reasoning, parameter, custom])).toEqual({
      models: [model], reasoning: [reasoning], modelConfig: [speed, parameter], collaboration: [], permission: [], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [custom],
    });
    expect(composerControls([speed]).modelConfig).toEqual([speed]);
    expect(isFastControl(speed)).toBe(true);
    expect(modelConfigChip(speed)).toBeUndefined();
    expect(modelConfigChip({ ...speed, value: 'fast' })).toBe('Fast');
    expect(isFastControl(parameter)).toBe(false);
    expect(modelConfigChip(parameter)).toBe('Context 1M');
    expect(isFastControl({ ...speed, options: [...speed.options, { id: 'auto', name: 'Auto' }] })).toBe(false);
    expect(isFastControl({ ...speed, options: [{ id: 's', name: 'Standard' }, { id: 'f', name: 'Fast' }] })).toBe(false);
  });

  it('every Fast shape reads as one "Fast" switch: Devin speed select, codex fast-mode and claude fast booleans', () => {
    const fast: ConfigControl = { id: 'fast-mode', name: 'Fast mode', category: 'model_config', type: 'boolean', value: 'true',
      options: [{ id: 'false', name: 'Off' }, { id: 'true', name: 'On' }] };
    // claude-agent-acp 0.108.1+ classifies Fast mode under the unstable ACP `speed` category
    const claude: ConfigControl = { ...fast, id: 'fast', name: 'Fast mode', category: 'speed' };
    const speed: ConfigControl = { id: 'speed', name: 'Speed', category: 'model_config', value: 'fast', options: [
      { id: 'standard', name: 'Standard' }, { id: 'fast', name: 'Fast' },
    ] };
    // Devin 3000.14.30821 spells the SWE-2 family's fast tier `ultrafast`
    const ultrafast: ConfigControl = { id: 'speed', name: 'Speed', category: 'model_config', value: 'ultrafast', options: [
      { id: 'standard', name: 'Standard' }, { id: 'ultrafast', name: 'Ultrafast' },
    ] };
    // Three-tier speed select: Standard / Fast / Ultra Fast (built-in agent & future codex-acp)
    const threeTier: ConfigControl = { id: 'fast', name: 'Fast', category: 'speed', value: 'ultrafast', options: [
      { id: 'standard', name: 'Off' }, { id: 'fast', name: 'Fast' }, { id: 'ultrafast', name: 'Ultra Fast' },
    ] };
    expect(composerControls([claude]).modelConfig).toEqual([claude]);
    for (const c of [fast, claude, speed]) {
      expect(isFastControl(c)).toBe(true);
      expect(isFastToggle(c)).toBe(true);
      expect(fastOn(c)).toBe(true);
      expect(speedTier(c)).toBe('fast');
      expect(modelConfigChip(c)).toBe('Fast');
    }
    for (const c of [ultrafast, threeTier]) {
      expect(isFastControl(c)).toBe(true);
      expect(isFastToggle(c)).toBe(false);
      expect(fastOn(c)).toBe(true);
      expect(speedTier(c)).toBe('ultrafast');
      expect(modelConfigChip(c)).toBe('Ultra Fast');
    }
    expect(speedTier({ ...threeTier, value: 'fast' })).toBe('fast');
    expect(modelConfigChip({ ...threeTier, value: 'fast' })).toBe('Fast');
    expect(modelConfigChip({ ...threeTier, value: 'standard' })).toBeUndefined();
    expect(chipTags(undefined, undefined, [], [threeTier], 'Standard')).toEqual([{ label: 'Ultra Fast', short: '', fast: true, ultraFast: true }]);
    expect(modelConfigChip({ ...fast, value: 'false' })).toBeUndefined();
    expect(modelConfigChip({ ...ultrafast, value: 'standard' })).toBeUndefined();
    expect(fastOn({ ...ultrafast, value: 'standard' })).toBe(false);
    expect(fastValue(fast, false)).toBe('false');
    expect(fastValue(speed, false)).toBe('standard');
    expect(fastValue(ultrafast, true)).toBe('ultrafast');
    expect(fastValue(ultrafast, false)).toBe('standard');
    // "breakfast" is not Fast
    expect(isFastControl({ ...fast, id: 'breakfast', name: 'Breakfast' })).toBe(false);
  });

  it('codex collaboration_mode joins the working modes on the left, not the right-side option chips', () => {
    const collab: ConfigControl = { id: 'collaboration_mode', name: 'Collaboration mode', category: 'collaboration_mode', value: 'default', options: [
      { id: 'default', name: 'Default' }, { id: 'plan', name: 'Plan', description: 'Plan before making changes' },
    ] };
    expect(composerControls([collab])).toEqual({ models: [], reasoning: [], modelConfig: [], collaboration: [collab], permission: [], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [] });
  });

  it('a `_permission_mode` approval level sits on the left beside the modes, leaving the right side to the model', () => {
    const approval: ConfigControl = { id: 'approval', name: 'Approval', category: '_permission_mode', value: 'full', options: [
      { id: 'ask', name: 'Ask' }, { id: 'full', name: 'Full access', kind: 'full_access' },
    ] };
    expect(composerControls([approval])).toEqual({ models: [], reasoning: [], modelConfig: [], collaboration: [], permission: [approval], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [] });
  });

  it('a main-thread agent persona select sits on the left beside modes and permissions', () => {
    const persona: ConfigControl = { id: 'agent', name: 'Agent', value: 'default', options: [
      { id: 'default', name: 'Default', description: 'Standard Claude Code agent' },
      { id: 'reviewer', name: 'reviewer', description: 'Code reviewer' },
    ] };
    expect(composerControls([persona])).toEqual({ models: [], reasoning: [], modelConfig: [], collaboration: [], permission: [], agent: [persona], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [] });
    const categorized: ConfigControl = { ...persona, id: 'persona', category: 'agent' };
    expect(composerControls([categorized]).agent).toEqual([categorized]);
  });

  it('the built-in agent\'s `_sidekick` select, its `_sidekick_effort` and `_sidekick_fast` are the model panel\'s second side: never a chip, never the lead\'s effort', () => {
    const sidekick: ConfigControl = { id: 'sidekick', name: 'Sidekick', category: '_sidekick', value: 'mock/m2', options: [
      { id: 'none', name: 'None' }, { id: 'mock/m1', name: 'Model One', description: 'Mock' }, { id: 'mock/m2', name: 'Model Two', description: 'Mock' },
    ] };
    const effort: ConfigControl = { id: 'sidekick_effort', name: 'Sidekick effort', category: '_sidekick_effort', value: 'medium', options: [
      { id: 'low', name: 'Low' }, { id: 'medium', name: 'Medium' }, { id: 'max', name: 'Max' },
    ] };
    // Its Fast switch has its own category too, so it never lands in the lead's model_config (where it would be the lead's Fast)
    const fast: ConfigControl = { id: 'sidekick_fast', name: 'Sidekick fast', category: '_sidekick_fast', type: 'boolean', value: 'true',
      options: [{ id: 'false', name: 'Off' }, { id: 'true', name: 'On' }] };
    const model: ConfigControl = { id: 'model', name: 'Model', category: 'model', value: 'mock/m1', options: sidekick.options.slice(1) };
    const split = composerControls([model, sidekick, effort, fast]);
    expect(split).toEqual({ models: [model], reasoning: [], modelConfig: [], collaboration: [], permission: [], agent: [], sidekick: [sidekick], sidekickEffort: [effort], sidekickFast: [fast], other: [] });
    // The folded side of the switch reads the narrow chip's short level
    expect(['Low', 'Medium', 'Max', 'Ultra', 'Turbo'].map(levelShort)).toEqual(['L', 'M', 'Max', 'U', 'Turbo']);
    const families = groupModels(model.options);
    const cur = families.find(f => f.variants.some(v => v.id === model.value));
    expect(chipTags(cur, cur?.variants[0], split.reasoning, split.modelConfig, 'Standard')).toEqual([]);
  });

  it('a non-Fast boolean control chips as its own name only while on', () => {
    const toggle: ConfigControl = { id: 'auto-review', name: 'Auto review', category: 'model_config', type: 'boolean', value: 'true',
      options: [{ id: 'false', name: 'Off' }, { id: 'true', name: 'On' }] };
    expect(modelConfigChip(toggle)).toBe('Auto review');
    expect(modelConfigChip({ ...toggle, value: 'false' })).toBeUndefined();
    expect(isFastControl(toggle)).toBe(false);
    // The synthetic Off/On pair must never read as a model family
    expect(composerControls([toggle])).toEqual({ models: [], reasoning: [], modelConfig: [toggle], collaboration: [], permission: [], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [] });
    // Even a `model`-categorized boolean stays out of the models bucket — Off/On is never a family
    expect(composerControls([{ ...toggle, category: 'model' }])).toEqual({ models: [], reasoning: [], modelConfig: [], collaboration: [], permission: [], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [{ ...toggle, category: 'model' }] });
  });

  it('normalizes and orders Grok labels while preserving exact wire IDs', () => {
    expect(effortOptions([
      { id: 'xhigh', name: 'Extra High Effort' },
      { id: 'opaque-high', name: 'High Effort' },
      { id: 'low', name: 'Low Effort' },
      { id: 'vendor-auto', name: 'Adaptive budget' },
    ])).toEqual([
      { id: 'low', name: 'Low' },
      { id: 'opaque-high', name: 'High' },
      { id: 'xhigh', name: 'XHigh' },
      { id: 'vendor-auto', name: 'Adaptive budget' },
    ]);
  });

  it('keeps Codex ultra as the tier past Max', () => {
    const levels = effortOptions(['ultra', 'low', 'max', 'medium'].map(id => ({ id, name: id[0]!.toUpperCase() + id.slice(1) })));
    expect(levels.map(o => o.id)).toEqual(['low', 'medium', 'max', 'ultra']);
    expect(levels.map(o => isUltraLevel(o.name))).toEqual([false, false, false, true]);
  });

  it('settings thinking rows drop Effort without changing hide keys', () => {
    const control: ConfigControl = {
      id: 'reasoning_effort', name: 'Reasoning', category: 'thought_level',
      options: [
        { id: 'xhigh', name: 'Extra High Effort' },
        { id: 'high', name: 'High Effort' },
        { id: 'medium', name: 'Medium Effort' },
        { id: 'low', name: 'Low Effort' },
      ],
    };
    const families = groupModels(control.options);
    expect(families.map(f => f.name)).toEqual(['Extra High Effort', 'High Effort', 'Medium Effort', 'Low Effort']);
    expect(families.map(f => familyLabel(control, f))).toEqual(['XHigh', 'High', 'Medium', 'Low']);
  });

  it('drops a leftover thinking toggle when Kimi appends it onto K3 efforts', () => {
    const control = kimiThink('on', ['low', 'high', 'max', 'on']);
    expect(presentReasoning(control)).toMatchObject({
      value: 'high', off: false, offId: undefined,
      efforts: [{ id: 'low', name: 'Low' }, { id: 'high', name: 'High' }, { id: 'max', name: 'Max' }],
    });
    expect(thoughtCorrection(control)).toBe('high');
    expect(reasoningChip(control)).toBe('High');
    expect(reasoningVisible(control)).toBe(true);
  });

  it('drops a leftover effort when Kimi appends it onto a toggle-only model', () => {
    const control = kimiThink('high', ['on', 'high']);
    expect(presentReasoning(control)).toMatchObject({ value: 'on', efforts: [], onId: 'on', off: false });
    expect(thoughtCorrection(control)).toBe('on');
    expect(reasoningChip(control)).toBeUndefined();
    expect(reasoningVisible(control)).toBe(false);
  });

  it('keeps DeepSeek off beside Low/Medium/High/Max and does not treat off as a pill', () => {
    const control = kimiThink('off', ['off', 'low', 'medium', 'high', 'max']);
    const p = presentReasoning(control);
    expect(p.off).toBe(true);
    expect(p.offId).toBe('off');
    expect(p.efforts.map(o => o.name)).toEqual(['Low', 'Medium', 'High', 'Max']);
    expect(thoughtCorrection(control)).toBeUndefined();
    expect(reasoningChip(control)).toBeUndefined();
    expect(reasoningVisible(control)).toBe(true);
    expect(reasoningChip({ ...control, value: 'high' })).toBe('High');
  });

  it('leaves a clean K3 effort list alone', () => {
    const control = kimiThink('max', ['low', 'high', 'max']);
    expect(presentReasoning(control).value).toBe('max');
    expect(thoughtCorrection(control)).toBeUndefined();
    expect(reasoningChip(control)).toBe('Max');
  });

  it('does not rewrite a model control', () => {
    expect(thoughtCorrection({ id: 'model', name: 'Model', category: 'model', value: 'asgard/kimi-k3', options: [] })).toBeUndefined();
  });

  it('retains legacy Devin model variants and respects explicit custom categories', () => {
    const model: ConfigControl = { id: 'legacy', name: 'Model', options: [
      { id: 'penguin-medium', name: 'Penguin Medium' }, { id: 'penguin-max', name: 'Penguin Max' },
    ] };
    const custom = { ...model, id: 'custom', category: 'custom' };
    expect(composerControls([model, custom])).toEqual({ models: [model], reasoning: [], modelConfig: [], collaboration: [], permission: [], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [custom] });
  });
  it('keeps Ultra last when Codex appends Persistent to its catalog', () => {
    const control: ConfigControl = { id: 'reasoning_effort', name: 'Effort', value: 'persistent',
      options: ['max', 'ultra', 'persistent'].map(id => ({ id, name: id })) };
    const { efforts, value } = presentReasoning(control);
    expect(efforts.map(o => o.name)).toEqual(['Max', 'Persistent', 'Ultra']);
    expect(efforts.filter(o => isUltraLevel(o.name)).map(o => o.id)).toEqual(['ultra']);
    expect(value).toBe('persistent');
    expect(reasoningChip(control)).toBe('Persistent');
  });

  // Claude's ultracode is the Ultra level the engine appends to the effort select: the Codex Ultra path draws it
  it('reads Claude\'s host-made Ultra level like Codex\'s, as the last segment and the chip badge', () => {
    const effort: ConfigControl = { id: 'effort', name: 'Effort', category: 'thought_level', value: 'ultra', options: [
      { id: 'low', name: 'Low' }, { id: 'medium', name: 'Medium' }, { id: 'high', name: 'High' }, { id: 'xhigh', name: 'Extra high' }, { id: 'max', name: 'Max' }, { id: 'ultra', name: 'Ultra' },
    ] };
    const fast: ConfigControl = { id: 'fast', name: 'Fast mode', category: 'model_config', type: 'boolean', value: 'true',
      options: [{ id: 'false', name: 'Off' }, { id: 'true', name: 'On' }] };
    const model: ConfigControl = { id: 'model', name: 'Model', category: 'model', value: 'opus', options: [{ id: 'opus', name: 'Opus 5.5' }] };
    // The last segment, tinted (the wire id stays `ultra`; the engine never sends it)
    const p = presentReasoning(effort);
    expect(p.efforts.map(o => o.name)).toEqual(['Low', 'Medium', 'High', 'XHigh', 'Max', 'Ultra']);
    expect(p.efforts.map(o => isUltraLevel(o.name))).toEqual([false, false, false, false, false, true]);
    expect(p.value).toBe('ultra');
    expect(reasoningChip(effort)).toBe('Ultra');
    expect(thoughtCorrection(effort)).toBeUndefined();
    expect(composerControls([model, effort, fast])).toEqual({ models: [model], reasoning: [effort], modelConfig: [fast], collaboration: [], permission: [], agent: [], sidekick: [], sidekickEffort: [], sidekickFast: [], other: [] });
    const cur = groupModels(model.options)[0];
    const curVar = cur?.variants[0];
    // Opus 5.5 [Ultra] [Fast]: Ultra in place of the effort badge
    expect(chipTags(cur, curVar, [effort], [fast], 'Standard')).toEqual([{ label: 'Ultra', short: 'U', ultra: true }, { label: 'Fast', short: '', fast: true }]);
    expect(chipTags(cur, curVar, [{ ...effort, value: 'high' }], [{ ...fast, value: 'false' }], 'Standard')).toEqual([{ label: 'High', short: 'H', ultra: false }]);
  });

  it('reads a Fusion pair or plain model at its thought_level, not the level baked into its id', () => {
    // Devin 3000.12.57: `fusion-claude-fable-5-2-medium-sidekick-swe-2-medium` plus its own thought_level select
    const [cur] = groupModels([{ id: 'fusion-claude-fable-5-2-medium-sidekick-swe-2-medium', name: 'Fusion (Claude Fable 5.2 Medium + SWE-2 Medium)' }]);
    const thought: ConfigControl = { id: 'thought_level', name: 'Thought level', category: 'thought_level', value: 'xhigh',
      options: ['low', 'medium', 'high', 'xhigh', 'max'].map(id => ({ id, name: id[0]!.toUpperCase() + id.slice(1) })) };
    expect(chipTags(cur, cur?.variants[0], [thought], [], 'Standard').map(tag => tag.label)).toEqual(['XHigh']);
    expect(chipTags(cur, cur?.variants[0], [], [], 'Standard').map(tag => tag.label)).toEqual(['Medium']);

    // Devin 3000.17.16: SWE-2 free + paid Priority variants merge into one family alongside native thought_level;
    // the native select wins (no double effort), and Priority renders as its own badge when active
    const [swe] = groupModels([
      { id: 'swe-2-1-medium', name: 'SWE-2.1 Medium' },
      { id: 'swe-2-1-priority', name: 'SWE-2.1 Priority' },
    ]);
    expect(chipTags(swe, swe?.variants[0], [thought], [], 'Standard').map(tag => tag.label)).toEqual(['XHigh']);
    expect(chipTags(swe, swe?.variants[1], [thought], [], 'Standard').map(tag => tag.label)).toEqual(['XHigh', 'Priority']);
    expect(chipTags(swe, swe?.variants[0], [], [], 'Standard').map(tag => tag.label)).toEqual(['Medium']);
    expect(chipTags(swe, swe?.variants[1], [], [], 'Standard').map(tag => tag.label)).toEqual(['Priority']);
  });

  it('orders effort before Fast and 1M even when Fast or 1M comes from the model name', () => {
    // Factory Droid: embedded Fast Mode and Ultra Fast in the model name beside a native reasoning_effort control
    const [droid] = groupModels([
      { id: 'gpt-6.2-sol', name: 'GPT-6.2 Sol' },
      { id: 'gpt-6.2-sol-fast', name: 'GPT-6.2 Sol Fast Mode' },
      { id: 'gpt-6.2-sol-ultrafast', name: 'GPT-6.2 Sol Ultra Fast' },
    ]);
    const fastVar = droid?.variants.find(v => v.id === 'gpt-6.2-sol-fast');
    const ultraVar = droid?.variants.find(v => v.id === 'gpt-6.2-sol-ultrafast');
    const medium: ConfigControl = { id: 'reasoning_effort', name: 'Reasoning', category: 'thought_level', value: 'medium',
      options: ['low', 'medium', 'high'].map(id => ({ id, name: id[0]!.toUpperCase() + id.slice(1) })) };
    expect(chipTags(droid, fastVar, [medium], [], 'Standard')).toEqual([
      { label: 'Medium', short: 'M', ultra: false },
      { label: 'Fast', short: '', fast: true },
    ]);
    expect(chipTags(droid, ultraVar, [medium], [], 'Standard')).toEqual([
      { label: 'Medium', short: 'M', ultra: false },
      { label: 'Ultra Fast', short: '', fast: true, ultraFast: true },
    ]);

    // Fusion with embedded Fast + native thought_level still reads effort before Fast
    const [fusion] = groupModels([{ id: 'fusion-gpt-6-astra-medium-fast-sidekick-swe-2-medium', name: 'Fusion (GPT-6 Astra Medium Fast + SWE-2 Medium)' }]);
    expect(chipTags(fusion, fusion?.variants[0], [medium], [], 'Standard').map(tag => tag.label)).toEqual(['Medium', 'Fast']);

    // Embedded 1M + native reasoning + native non-Fast parameter + native Fast keeps effort → Fast → rest
    const [longModel] = groupModels([{ id: 'opus-1m', name: 'Opus 5.5 1M' }]);
    const ctxParam: ConfigControl = { id: 'context', name: 'Context', category: 'model_config', value: 'extended',
      options: [{ id: 'extended', name: 'Extended' }] };
    const nativeFast: ConfigControl = { id: 'fast', name: 'Fast mode', category: 'speed', type: 'boolean', value: 'true',
      options: [{ id: 'false', name: 'Off' }, { id: 'true', name: 'On' }] };
    expect(chipTags(longModel, longModel?.variants[0], [medium], [ctxParam, nativeFast], 'Standard').map(tag => tag.label))
      .toEqual(['Medium', 'Fast', '1M', 'Extended']);
  });

  it('files host sidekick options by CLI, and by channel inside one', () => {
    const cli = (id: string, name: string) => ({ id, name });
    const host = [
      { id: 'none', name: 'None' },
      { id: 'claude/opus', name: 'Opus 5.5', description: 'Claude Code', group: cli('claude', 'Claude Code') },
      { id: 'acpira/or/opus', name: 'Opus 5.5', description: 'Acpira', group: cli('acpira', 'Acpira'), source: { id: 'or', name: 'OpenRouter', kind: 'custom' as const } },
      { id: 'acpira/ds/flash', name: 'DeepSeek V4.1 Flash', description: 'Acpira', group: cli('acpira', 'Acpira'), source: { id: 'ds', name: 'DeepSeek', kind: 'custom' as const } },
    ];
    expect(sidekickClis(host).map(c => [c.id, c.options.length])).toEqual([['claude', 1], ['acpira', 2]]);
    // The host's description is the CLI, never a channel; the built-in agent's own select puts its provider there
    expect(host.map(sidekickChannel)).toEqual([undefined, undefined, 'OpenRouter', 'DeepSeek']);
    const own = [{ id: 'none', name: 'None' }, { id: 'ds/flash', name: 'DeepSeek V4.1 Flash', description: 'DeepSeek' }];
    expect(sidekickClis(own)).toEqual([]);
    expect(sidekickChannel(own[1]!)).toBe('DeepSeek');
  });

  it('groups sidekick variants into the same model families as the lead list', () => {
    const cli = (id: string, name: string) => ({ id, name });
    const host = [
      { id: 'none', name: 'None' },
      { id: 'factory/opus-5-5', name: 'Opus 5.5', description: 'Factory', group: cli('factory', 'Factory') },
      { id: 'factory/opus-5-5-fast', name: 'Opus 5.5 Fast Mode', description: 'Factory', group: cli('factory', 'Factory') },
      { id: 'devin/swe-2-medium', name: 'SWE-2 Medium', description: 'Devin', group: cli('devin', 'Devin') },
      { id: 'devin/swe-2-high', name: 'SWE-2 High', description: 'Devin', group: cli('devin', 'Devin') },
      { id: 'devin/swe-2-high-fast', name: 'SWE-2 High Fast', description: 'Devin', group: cli('devin', 'Devin') },
      { id: 'claude/opus-5-5', name: 'Opus 5.5', description: 'Claude Code', group: cli('claude', 'Claude Code') },
    ];
    const [factory, devin, claude] = sidekickClis(host);
    const factoryFams = sidekickFamilies(factory!.options, factory!.id);
    expect(factoryFams).toHaveLength(1);
    expect(factoryFams[0]!.name).toBe('Opus 5.5');
    expect(factoryFams[0]!.hasFast).toBe(true);
    expect(factoryFams[0]!.source).toBeUndefined();
    expect(factoryFams[0]!.variants.map(v => [v.id, v.fast])).toEqual([['factory/opus-5-5', false], ['factory/opus-5-5-fast', true]]);

    // Same model name across two CLIs keeps distinct keys for cross-CLI search
    const claudeFams = sidekickFamilies(claude!.options, claude!.id);
    expect(factoryFams[0]!.key).not.toBe(claudeFams[0]!.key);

    const devinFams = sidekickFamilies(devin!.options, devin!.id);
    expect(devinFams).toHaveLength(1);
    expect(devinFams[0]!.efforts).toEqual(['Medium', 'High']);
    expect(devinFams[0]!.hasFast).toBe(true);

    const picked = findSidekickFamily(host, 'factory/opus-5-5-fast');
    expect(picked?.family.name).toBe('Opus 5.5');
    expect(picked?.variant.fast).toBe(true);
    expect(picked?.cli?.id).toBe('factory');
  });
});
