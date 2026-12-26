import { describe, expect, it } from 'vitest';
import { applyModelSources } from '../modelSources';
import type { SessionOption } from '../transcript';
import { agentBrand, brandColor, familyHidden, findFusionVariant, findVariant, fusionLabel, groupModels, hasEmbeddedEfforts, modelBrand, optionBrand, parseFusionName, parseModelName, setFamilyVisible, setProviderBrands, variantLabel, visibleOptions } from '../models';

// Real name samples issued by Devin (measured via pnpm probe devin), covering all suffix combinations
const DEVIN = [
  'Claude Opus 5 Medium', 'Claude Opus 5 Low', 'Claude Opus 5 Max', 'Claude Opus 5 Low Fast', 'Claude Opus 5 Max Fast',
  'GPT-5.6 Sol Medium Thinking', 'GPT-5.6 Sol No Thinking', 'GPT-5.6 Sol XHigh Thinking', 'GPT-5.6 Sol No Thinking Fast', 'GPT-5.6 Sol Low Thinking Fast',
  'GLM-5.2 High', 'GLM-5.2 Max 1M', 'GLM-5.2 No Thinking', 'GLM-5.2 No Thinking 1M',
  'Claude Opus 4.6', 'Claude Opus 4.6 Thinking', 'Claude Opus 4.6 1M', 'Claude Opus 4.6 Thinking 1M',
  'GPT-5.3-Codex X-High', 'GPT-5.3-Codex XHigh Fast', 'Gemini 3 Flash Minimal', 'Inkling None', 'Nemotron 3 Ultra None',
  'SWE-1.7 Max', 'SWE-1.7 Lightning Medium', 'SWE-1.6', 'SWE-1.6 Fast', 'Adaptive', 'Kimi K2.7',
];
const opts = (names: string[]) => names.map(n => ({ id: n.toLowerCase().replace(/[^a-z0-9]+/g, '-'), name: n }));

// Real Kimi aliases: official models and the gateway may have identical display names.
const KIMI: SessionOption[] = [
  { id: 'kimi-code/k3', name: 'K3' },
  { id: 'asgard/kimi-k3', name: 'K3' },
  { id: 'asgard/deepseek-v4-flash', name: 'DeepSeek V4 Flash' },
];

applyModelSources('kimi', [{ id: 'model', name: 'Model', category: 'model', options: KIMI }]);

describe('model sources', () => {
  it('keeps selecting the gateway K3 on the gateway instead of taking the first official variant', () => {
    const families = groupModels(KIMI);
    expect(families).toHaveLength(3);
    expect(new Set(families.map(f => f.key)).size).toBe(3);
    const gateway = families.find(f => f.source === 'asgard' && f.name === 'K3')!;
    expect(findVariant(gateway, '', false, false)?.id).toBe('asgard/kimi-k3');
  });

  it('hides one source independently and keeps a hidden current model reachable', () => {
    const official = groupModels(KIMI)[0]!;
    const hidden = setFamilyVisible(KIMI, [], official.key, false);
    expect(visibleOptions(KIMI, hidden).map(o => o.id)).toEqual(['asgard/kimi-k3', 'asgard/deepseek-v4-flash']);
    expect(visibleOptions(KIMI, hidden, 'kimi-code/k3')).toEqual(KIMI);
  });

  it('expands legacy name-only hiding when enabling one source, leaving the other source hidden', () => {
    const [official, gateway] = groupModels(KIMI);
    expect(familyHidden(official!, ['K3'])).toBe(true);
    expect(familyHidden(gateway!, ['K3'])).toBe(true);
    const hidden = setFamilyVisible(KIMI, ['K3'], gateway!.key, true);
    expect(hidden).toEqual([official!.key]);
    expect(visibleOptions(KIMI, hidden).map(o => o.id)).toContain('asgard/kimi-k3');
    // A filtered menu still produces the same source-qualified identity.
    expect(groupModels(visibleOptions(KIMI, hidden))[0]!.key).toBe(gateway!.key);
  });
});

describe('model name parsing', () => {
  it('suffix split: effort / Thinking / No Thinking / Fast / 1M in various combinations', () => {
    expect(parseModelName('Claude Opus 5 Low Fast')).toEqual({ family: 'Claude Opus 5', effort: 'Low', fast: true, long: false });
    expect(parseModelName('GPT-5.6 Sol No Thinking Fast')).toEqual({ family: 'GPT-5.6 Sol', effort: 'None', fast: true, long: false });
    expect(parseModelName('GPT-5.6 Sol Low Thinking')).toEqual({ family: 'GPT-5.6 Sol', effort: 'Low', fast: false, long: false });
    expect(parseModelName('GLM-5.2 No Thinking 1M')).toEqual({ family: 'GLM-5.2', effort: 'None', fast: false, long: true });
    expect(parseModelName('Claude Opus 4.6 Thinking 1M')).toEqual({ family: 'Claude Opus 4.6', effort: 'Thinking', fast: false, long: true });
    expect(parseModelName('Claude Opus 4.6')).toEqual({ family: 'Claude Opus 4.6', effort: '', fast: false, long: false });
    expect(parseModelName('GPT-5.3-Codex X-High')).toEqual({ family: 'GPT-5.3-Codex', effort: 'XHigh', fast: false, long: false });
    expect(parseModelName('Gemini 3 Flash Minimal').effort).toBe('Minimal');
    expect(parseModelName('Inkling None')).toEqual({ family: 'Inkling', effort: 'None', fast: false, long: false });
    // Lightning is not an effort word, it's another family (Devin groups it the same way)
    expect(parseModelName('SWE-1.7 Lightning Medium')).toEqual({ family: 'SWE-1.7 Lightning', effort: 'Medium', fast: false, long: false });
    expect(parseModelName('SWE-1.6 Fast')).toEqual({ family: 'SWE-1.6', effort: '', fast: true, long: false });
    // Droid: Fast Mode, Ultra Fast, and [Deprecated] fold into the base family while "Nemotron 3 Ultra" stays intact
    expect(parseModelName('Opus 5.5 Fast Mode')).toEqual({ family: 'Opus 5.5', effort: '', fast: true, long: false });
    expect(parseModelName('Opus 4.8 Fast Mode [Deprecated]')).toEqual({ family: 'Opus 4.8', effort: '', fast: true, long: false, deprecated: true });
    expect(parseModelName('GPT-6.2 Sol Ultra Fast')).toEqual({ family: 'GPT-6.2 Sol', effort: '', fast: false, ultraFast: true, long: false });
    expect(parseModelName('GPT-6.2 Sol Ultra Fast Mode [Deprecated]')).toEqual({ family: 'GPT-6.2 Sol', effort: '', fast: false, ultraFast: true, long: false, deprecated: true });
    expect(parseModelName('Nemotron 3 Ultra')).toEqual({ family: 'Nemotron 3 Ultra', effort: '', fast: false, long: false });
    expect(parseModelName('Inkling [Deprecated]')).toEqual({ family: 'Inkling', effort: '', fast: false, long: false, deprecated: true });
    // Kimi Highspeed, Pi UltraSpeed and hyphenated raw ids (Hermes) fold into speed tiers
    expect(parseModelName('K2.7 Coding Highspeed')).toEqual({ family: 'K2.7 Coding', effort: '', fast: true, long: false });
    expect(parseModelName('MiMo V2.5 Pro UltraSpeed')).toEqual({ family: 'MiMo V2.5 Pro', effort: '', fast: false, ultraFast: true, long: false });
    expect(parseModelName('claude-opus-5.5-fast')).toEqual({ family: 'claude-opus-5.5', effort: '', fast: true, long: false });
    expect(parseModelName('gpt-6.2-sol-ultrafast')).toEqual({ family: 'gpt-6.2-sol', effort: '', fast: false, ultraFast: true, long: false });
    expect(parseModelName('kimi-k3.1-pro-highspeed')).toEqual({ family: 'kimi-k3.1-pro', effort: '', fast: true, long: false });
    // Trailing Priority tier folds into the base family as a priority flag (Devin SWE-2 Priority beside Free base)
    expect(parseModelName('SWE-2.1 Priority')).toEqual({ family: 'SWE-2.1', effort: '', fast: false, long: false, priority: true });
    expect(parseModelName('SWE-2 Medium Priority')).toEqual({ family: 'SWE-2', effort: 'Medium', fast: false, long: false, priority: true });
    expect(parseModelName('SWE-2 Flash Medium Priority')).toEqual({ family: 'SWE-2 Flash', effort: 'Medium', fast: false, long: false, priority: true });
    expect(parseModelName('SWE-2.1 High Priority')).toEqual({ family: 'SWE-2.1', effort: 'High', fast: false, long: false, priority: true });
    // a single-word name must not be split away as pure suffix
    expect(parseModelName('Adaptive')).toEqual({ family: 'Adaptive', effort: '', fast: false, long: false });
    expect(parseModelName('Max')).toEqual({ family: 'Max', effort: '', fast: false, long: false });
  });

  it('parenthesized effort suffixes: Antigravity and OpenCode names collapse into families while keeping non-effort tags', () => {
    expect(parseModelName('Gemini 4 Argon (Medium)')).toEqual({ family: 'Gemini 4 Argon', effort: 'Medium', fast: false, long: false });
    expect(parseModelName('Gemini 4 Argon (High)')).toEqual({ family: 'Gemini 4 Argon', effort: 'High', fast: false, long: false });
    expect(parseModelName('Gemini 4 Argon (Low)')).toEqual({ family: 'Gemini 4 Argon', effort: 'Low', fast: false, long: false });
    expect(parseModelName('Gemini 3.8 Flash (High)')).toEqual({ family: 'Gemini 3.8 Flash', effort: 'High', fast: false, long: false });
    expect(parseModelName('Gemini 3.1 Pro (Low thinking)')).toEqual({ family: 'Gemini 3.1 Pro', effort: 'Low', fast: false, long: false });
    expect(parseModelName('Claude Opus 4.6 (Thinking)')).toEqual({ family: 'Claude Opus 4.6', effort: 'Thinking', fast: false, long: false });
    expect(parseModelName('[OAuth] GPT-5.1-Codex-Max (Extra High)')).toEqual({ family: '[OAuth] GPT-5.1-Codex-Max', effort: 'XHigh', fast: false, long: false });
    // Non-effort parenthesized suffixes stay in the family name
    expect(parseModelName('Claude Haiku 4.5 (latest)')).toEqual({ family: 'Claude Haiku 4.5 (latest)', effort: '', fast: false, long: false });
    expect(parseModelName('Default (recommended)')).toEqual({ family: 'Default (recommended)', effort: '', fast: false, long: false });
    expect(parseModelName('GPT-4o (2024-11-20)')).toEqual({ family: 'GPT-4o (2024-11-20)', effort: '', fast: false, long: false });

    const agy = opts([
      'Gemini 4 Argon (Medium)', 'Gemini 4 Argon (High)', 'Gemini 4 Argon (Low)',
      'Gemini 3.8 Flash (High)', 'Gemini 3.8 Flash (Medium)', 'Gemini 3.8 Flash (Low)',
      'Gemini 3.7 Flash (High)', 'Gemini 3.7 Flash (Medium)', 'Gemini 3.7 Flash (Low)',
    ]);
    const fams = groupModels(agy);
    expect(fams.map(f => [f.name, f.efforts])).toEqual([
      ['Gemini 4 Argon', ['Low', 'Medium', 'High']],
      ['Gemini 3.8 Flash', ['Low', 'Medium', 'High']],
      ['Gemini 3.7 Flash', ['Low', 'Medium', 'High']],
    ]);
    // Legacy variant-level hidden entries: a family with all variants hidden stays hidden, while a family with only one
    // variant previously hidden (Gemini 3.8 Flash (Medium)) stays visible with all three effort segments offered
    const legacyHidden = ['Gemini 3.7 Flash (High)', 'Gemini 3.7 Flash (Medium)', 'Gemini 3.7 Flash (Low)', 'Gemini 3.8 Flash (Medium)'];
    expect(familyHidden(fams[1]!, legacyHidden)).toBe(false);
    expect(familyHidden(fams[2]!, legacyHidden)).toBe(true);
    expect(groupModels(visibleOptions(agy, legacyHidden)).map(f => [f.name, f.efforts])).toEqual([
      ['Gemini 4 Argon', ['Low', 'Medium', 'High']],
      ['Gemini 3.8 Flash', ['Low', 'Medium', 'High']],
    ]);
    expect(setFamilyVisible(agy, legacyHidden, 'Gemini 4 Argon', false)).toEqual(['Gemini 3.7 Flash', 'Gemini 4 Argon']);
  });

  it('grouping: keep first-seen order, variants sorted by strength, efforts / hasFast / hasLong aggregated', () => {
    const fams = groupModels(opts(DEVIN));
    expect(fams.map(f => f.name)).toEqual([
      'Claude Opus 5', 'GPT-5.6 Sol', 'GLM-5.2', 'Claude Opus 4.6', 'GPT-5.3-Codex', 'Gemini 3 Flash', 'Inkling', 'Nemotron 3 Ultra',
      'SWE-1.7', 'SWE-1.7 Lightning', 'SWE-1.6', 'Adaptive', 'Kimi K2.7',
    ]);
    const opus = fams[0]!;
    expect(opus.efforts).toEqual(['Low', 'Medium', 'Max']);
    expect(opus.hasFast).toBe(true);
    expect(opus.variants.map(v => v.name)).toEqual(['Claude Opus 5 Low', 'Claude Opus 5 Low Fast', 'Claude Opus 5 Medium', 'Claude Opus 5 Max', 'Claude Opus 5 Max Fast']);
    const sol = fams[1]!;
    expect(sol.efforts).toEqual(['None', 'Low', 'Medium', 'XHigh']);
    const glm = fams[2]!;
    expect(glm).toMatchObject({ efforts: ['None', 'High', 'Max'], hasFast: false, hasLong: true });
    const opus46 = fams[3]!;
    expect(opus46.efforts).toEqual(['', 'Thinking']);
    expect(fams.find(f => f.name === 'SWE-1.6')).toMatchObject({ efforts: [''], hasFast: true, hasLong: false });
  });

  it('list with no parseable structure (Grok): family count = option count', () => {
    const fams = groupModels(opts(['Grok 4.6', 'Grok 4.5', 'grok-4.6', 'grok-build']));
    expect(fams).toHaveLength(4);
    expect(fams.every(f => f.variants.length === 1)).toBe(true);
  });

  it('findVariant: exact match first, else drop 1M → Fast, finally fall back to any variant of that effort', () => {
    const [opus, , glm] = groupModels(opts(DEVIN));
    expect(findVariant(opus!, 'Max', true, false)?.name).toBe('Claude Opus 5 Max Fast');
    // Medium has no Fast version → fall back to Medium
    expect(findVariant(opus!, 'Medium', true, false)?.name).toBe('Claude Opus 5 Medium');
    // GLM High has no 1M → fall back to High; Max does
    expect(findVariant(glm!, 'High', false, true)?.name).toBe('GLM-5.2 High');
    expect(findVariant(glm!, 'Max', false, true)?.name).toBe('GLM-5.2 Max 1M');
    expect(findVariant(glm!, 'Low', false, false)).toBeUndefined();
  });

  it('variant label: effort Fast 1M; families without effort words use Standard', () => {
    const fams = groupModels(opts(DEVIN));
    const opus = fams[0]!, opus46 = fams[3]!, swe16 = fams.find(f => f.name === 'SWE-1.6')!, adaptive = fams.find(f => f.name === 'Adaptive')!;
    expect(variantLabel(opus.variants.find(v => v.name === 'Claude Opus 5 Max Fast')!, opus)).toBe('Max Fast');
    expect(variantLabel(opus46.variants.find(v => v.name === 'Claude Opus 4.6 Thinking 1M')!, opus46)).toBe('Thinking 1M');
    expect(variantLabel(opus46.variants.find(v => v.name === 'Claude Opus 4.6')!, opus46)).toBe('Standard');
    expect(variantLabel(swe16.variants.find(v => v.fast)!, swe16)).toBe('Fast');
    expect(variantLabel(swe16.variants.find(v => !v.fast)!, swe16)).toBe('Standard');
    expect(variantLabel(adaptive.variants[0]!, adaptive)).toBe('Standard');
  });

  it('hidden families: every variant of a hidden family goes, the current value stays, hiding everything hides nothing', () => {
    const all = opts(DEVIN);
    const shown = visibleOptions(all, ['GLM-5.2', 'Adaptive'], 'claude-opus-5-max');
    expect(shown.some(o => o.name.startsWith('GLM-5.2'))).toBe(false);
    expect(shown.some(o => o.name === 'Adaptive')).toBe(false);
    expect(shown).toHaveLength(all.length - 5);
    // the family in use is hidden, but its selected variant is still offered
    expect(visibleOptions(all, ['Claude Opus 5'], 'claude-opus-5-max').filter(o => o.name.startsWith('Claude Opus 5 ')).map(o => o.name)).toEqual(['Claude Opus 5 Max']);
    expect(visibleOptions(all, groupModels(all).map(f => f.name))).toBe(all);
    expect(visibleOptions(all, undefined)).toBe(all);
    // Devin SWE-2 free + paid Priority variants merge into one family with the free default first, no fake effort scale,
    // and switching into the family defaults to the free tier rather than matching Priority on empty effort
    const sweOpts = [
      { id: 'swe-2-1-medium', name: 'SWE-2.1 Medium' },
      { id: 'swe-2-1-priority', name: 'SWE-2.1 Priority' },
      { id: 'swe-2-high', name: 'SWE-2 High' },
      { id: 'swe-2-medium-priority', name: 'SWE-2 Medium Priority' },
      { id: 'swe-2-flash-medium', name: 'SWE-2 Flash Medium' },
      { id: 'swe-2-flash-medium-priority', name: 'SWE-2 Flash Medium Priority' },
    ];
    const [swe21, swe2, sweFlash] = groupModels(sweOpts);
    expect([swe21?.name, swe2?.name, sweFlash?.name]).toEqual(['SWE-2.1', 'SWE-2', 'SWE-2 Flash']);
    expect([swe21?.variants[0]?.id, swe2?.variants[0]?.id, sweFlash?.variants[0]?.id]).toEqual(['swe-2-1-medium', 'swe-2-high', 'swe-2-flash-medium']);
    expect([swe21?.hasPriority, swe2?.hasPriority, sweFlash?.hasPriority]).toEqual([true, true, true]);
    expect([hasEmbeddedEfforts(swe21!), hasEmbeddedEfforts(swe2!), hasEmbeddedEfforts(sweFlash!)]).toEqual([false, false, false]);
    expect(findVariant(swe21!, '', false, false)).toBeUndefined();
    expect(findVariant(swe21!, '', false, false, true)?.id).toBe('swe-2-1-priority');
    // Hiding only the old separate Priority entry does not hide the merged free family
    expect(familyHidden(swe21!, ['SWE-2.1 Priority'])).toBe(false);
    expect(familyHidden(swe2!, ['SWE-2'])).toBe(true);
  });

  it('merges Droid Ultra Fast and [Deprecated] Fast Mode into their base families with speed fallback', () => {
    const droid = [
      { id: 'gpt-6.2-sol', name: 'GPT-6.2 Sol' },
      { id: 'gpt-6.2-sol-fast', name: 'GPT-6.2 Sol Fast Mode' },
      { id: 'gpt-6.2-sol-ultrafast', name: 'GPT-6.2 Sol Ultra Fast' },
      { id: 'gpt-6-astra', name: 'GPT-6 Astra' },
      { id: 'gpt-6-astra-ultrafast', name: 'GPT-6 Astra Ultra Fast' },
      { id: 'claude-opus-4-8', name: 'Opus 4.8' },
      { id: 'claude-opus-4-8-fast', name: 'Opus 4.8 Fast Mode [Deprecated]' },
      { id: 'inkling', name: 'Inkling [Deprecated]' },
    ];
    const [sol, astra, opus48, inkling] = groupModels(droid);
    expect([sol?.name, astra?.name, opus48?.name, inkling?.name]).toEqual(['GPT-6.2 Sol', 'GPT-6 Astra', 'Opus 4.8', 'Inkling']);
    expect(sol).toMatchObject({ hasFast: true, hasUltraFast: true });
    expect(sol?.deprecated).toBeUndefined();
    expect(sol?.variants.map(v => v.id)).toEqual(['gpt-6.2-sol', 'gpt-6.2-sol-fast', 'gpt-6.2-sol-ultrafast']);
    expect(astra).toMatchObject({ hasFast: false, hasUltraFast: true });
    expect(opus48).toMatchObject({ hasFast: true, hasUltraFast: false });
    expect(opus48?.deprecated).toBeUndefined();
    expect(opus48?.variants.map(v => v.id)).toEqual(['claude-opus-4-8', 'claude-opus-4-8-fast']);
    expect(inkling?.deprecated).toBe(true);
    // Speed carry-over clamps Ultra Fast → Fast → Standard and never upgrades Fast → Ultra Fast
    expect(findVariant(sol!, '', false, false, false, true)?.id).toBe('gpt-6.2-sol-ultrafast');
    expect(findVariant(opus48!, '', false, false, false, true)?.id).toBe('claude-opus-4-8-fast');
    expect(findVariant(astra!, '', true, false, false, false)?.id).toBe('gpt-6-astra');
    expect(findVariant(astra!, '', false, false, false, true)?.id).toBe('gpt-6-astra-ultrafast');
    expect(variantLabel(sol!.variants[2]!, sol!)).toBe('Ultra Fast');
    // Existing hidden entries under the old unmerged [Deprecated] / Ultra Fast names stay compatible
    expect(familyHidden(inkling!, ['Inkling [Deprecated]'])).toBe(true);
    expect(familyHidden(inkling!, ['Inkling'])).toBe(true);
    expect(familyHidden(sol!, ['GPT-6.2 Sol Ultra Fast'])).toBe(false);
    expect(familyHidden(opus48!, ['Opus 4.8 Fast Mode [Deprecated]'])).toBe(false);
    expect(setFamilyVisible(droid, ['GPT-6.2 Sol', 'GPT-6.2 Sol Ultra Fast', 'Inkling [Deprecated]'], 'GPT-6.2 Sol', true)).toEqual(['Inkling']);
  });
});

// Real Fusion samples from Devin 3000.10.21 (210 pairs on the wire): Fast is one pair-level switch — `-fast-` after the lead,
// `-priority` on the sidekick — and the name marks it on whichever side supports it (a Fable lead never says Fast itself)
const FUSION: SessionOption[] = [
  ['fusion-claude-fable-5-1-high-sidekick-swe-2-medium', 'Fusion (Claude Fable 5.1 High + SWE-2 Medium)'],
  ['fusion-claude-fable-5-1-high-sidekick-gpt-5-6-luna-high', 'Fusion (Claude Fable 5.1 High + GPT-5.6 Luna High Thinking)'],
  ['fusion-claude-fable-5-1-high-fast-sidekick-gpt-5-6-luna-high-priority', 'Fusion (Claude Fable 5.1 High + GPT-5.6 Luna High Thinking Fast)'],
  ['fusion-claude-fable-5-1-max-sidekick-swe-2-high', 'Fusion (Claude Fable 5.1 Max + SWE-2 High)'],
  ['fusion-gpt-6-astra-high-sidekick-swe-2-medium', 'Fusion (GPT-6 Astra High Thinking + SWE-2 Medium)'],
  ['fusion-gpt-6-astra-high-fast-sidekick-swe-2-medium', 'Fusion (GPT-6 Astra High Thinking Fast + SWE-2 Medium)'],
  ['fusion-gpt-6-astra-high-sidekick-gpt-5-6-luna-high', 'Fusion (GPT-6 Astra High Thinking + GPT-5.6 Luna High Thinking)'],
  ['fusion-gpt-6-astra-high-fast-sidekick-gpt-5-6-luna-high-priority', 'Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)'],
  ['fusion-gpt-6-astra-low-sidekick-swe-2-medium', 'Fusion (GPT-6 Astra Low Thinking + SWE-2 Medium)'],
  ['fusion-claude-opus-5-medium-sidekick-glm-5-2-high', 'Fusion (Claude Opus 5 Medium + GLM-5.2 High)'],
].map(([id, name]) => ({ id: id!, name: name!, description: 'Pairs frontier intelligence with cost-efficient execution' }));

describe('fusion pairs', () => {
  it('parses the pair: lead family + effort, sidekick label without Thinking / Fast, Fast from either side', () => {
    expect(parseFusionName('Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)'))
      .toEqual({ family: 'Fusion', effort: 'High', fast: true, long: false, lead: 'GPT-6 Astra', sidekick: 'GPT-5.6 Luna High' });
    expect(parseFusionName('Fusion (Claude Fable 5.1 High + GPT-5.6 Luna High Thinking Fast)')).toMatchObject({ lead: 'Claude Fable 5.1', effort: 'High', fast: true, sidekick: 'GPT-5.6 Luna High' });
    expect(parseFusionName('Fusion (Claude Opus 5 Medium + GLM-5.2 High)')).toMatchObject({ lead: 'Claude Opus 5', effort: 'Medium', fast: false, sidekick: 'GLM-5.2 High' });
    expect(parseFusionName('Claude Opus 5 Medium')).toBeUndefined();
    // Not a pair: a plain model that happens to be called Fusion stays an ordinary name
    expect(parseModelName('Fusion')).toEqual({ family: 'Fusion', effort: '', fast: false, long: false });
  });

  it('collapses every pair into one Fusion family with Devin as brand and the blurb as description', () => {
    const fams = groupModels([...opts(DEVIN), ...FUSION]);
    const fusion = fams.filter(f => f.fusion);
    expect(fusion).toHaveLength(1);
    const f = fusion[0]!;
    expect(f).toMatchObject({ name: 'Fusion', brand: 'devin', description: 'Pairs frontier intelligence with cost-efficient execution', hasFast: true, hasLong: false });
    expect(f.variants).toHaveLength(FUSION.length);
    expect(f.efforts).toEqual(['Low', 'Medium', 'High', 'Max']);
    expect(f.fusion).toEqual({ leads: ['Claude Fable 5.1', 'GPT-6 Astra', 'Claude Opus 5'], sidekicks: ['SWE-2 Medium', 'GPT-5.6 Luna High', 'SWE-2 High', 'GLM-5.2 High'] });
    // Variants are lead-major, so a lead's pairs sit together in effort order
    expect(f.variants.slice(0, 4).map(v => v.id)).toEqual(FUSION.slice(0, 4).map(o => o.id));
    // Other families are untouched and a family with differing blurbs carries none
    expect(fams.find(f => f.name === 'Claude Opus 5')!.variants).toHaveLength(5);
    expect(fams.find(f => f.name === 'Claude Opus 5')!.description).toBeUndefined();
  });

  it('findFusionVariant: exact pair, then drop Fast, then the lead\'s first sidekick, then the nearest effort', () => {
    const f = groupModels(FUSION)[0]!;
    expect(findFusionVariant(f, { lead: 'GPT-6 Astra', effort: 'High', sidekick: 'GPT-5.6 Luna High', fast: true })?.id).toBe('fusion-gpt-6-astra-high-fast-sidekick-gpt-5-6-luna-high-priority');
    // Fable + SWE-2 Medium has no Fast pair → the same pair without Fast
    expect(findFusionVariant(f, { lead: 'Claude Fable 5.1', effort: 'High', sidekick: 'SWE-2 Medium', fast: true })?.id).toBe('fusion-claude-fable-5-1-high-sidekick-swe-2-medium');
    // Switching the lead keeps effort, takes the first sidekick that lead offers at that effort
    expect(findFusionVariant(f, { lead: 'GPT-6 Astra', effort: 'High', sidekick: 'SWE-2 High', fast: false })?.id).toBe('fusion-gpt-6-astra-high-sidekick-swe-2-medium');
    // Opus has no High → nearest effort (Medium)
    expect(findFusionVariant(f, { lead: 'Claude Opus 5', effort: 'High', sidekick: 'SWE-2 Medium', fast: false })?.id).toBe('fusion-claude-opus-5-medium-sidekick-glm-5-2-high');
    // A model that is not a lead (SWE-2 → Fusion) lands on the first lead at that effort
    expect(findFusionVariant(f, { lead: 'SWE-2', effort: 'Max', fast: false })?.id).toBe('fusion-claude-fable-5-1-max-sidekick-swe-2-high');
  });

  it('labels the pair with Fast trailing, and the one settings row hides all pairs at once', () => {
    const f = groupModels(FUSION)[0]!;
    expect(fusionLabel(f.variants.find(v => v.id === 'fusion-claude-fable-5-1-high-fast-sidekick-gpt-5-6-luna-high-priority')!)).toBe('Claude Fable 5.1 High + GPT-5.6 Luna High Fast');
    expect(variantLabel(f.variants[0]!, f)).toBe('Claude Fable 5.1 High + SWE-2 Medium');
    const all = [...opts(DEVIN), ...FUSION];
    const shown = visibleOptions(all, ['Fusion'], 'claude-opus-5-max');
    expect(shown).toHaveLength(all.length - FUSION.length);
    expect(visibleOptions(all, ['Fusion'], FUSION[3]!.id).filter(o => o.id.startsWith('fusion-'))).toEqual([FUSION[3]]);
  });
});

describe('modelBrand', () => {
  it('maps known families to their vendor key', () => {
    expect(modelBrand('GLM-5.2')).toBe('zhipu');
    expect(modelBrand('Kimi K3')).toBe('kimi');
    expect(modelBrand('SWE-1.7 Lightning')).toBe('windsurf');
    expect(modelBrand('Adaptive')).toBe('devin');
    expect(modelBrand('Claude Opus 5')).toBe('claude');
    expect(modelBrand('GPT-6 Astra')).toBe('openai');
    expect(modelBrand('GPT-5.3-Codex')).toBe('openai');
    expect(modelBrand('Gemini 3.8 Flash')).toBe('gemini');
    expect(modelBrand('Cursor Grok 4.6')).toBe('grok');
    expect(modelBrand('K3')).toBe('kimi');
    expect(modelBrand('K3-256k')).toBe('kimi');
    expect(modelBrand('K2.7 Coding')).toBe('kimi');
    expect(modelBrand('K2.7 Coding Highspeed')).toBe('kimi');
  });

  it('matches family words with the version glued on', () => {
    expect(modelBrand('Qwen3.8-27B')).toBe('qwen');
    expect(modelBrand('colab/qwen3.8-flash-next')).toBe('qwen');
    expect(modelBrand('glm4.6')).toBe('zhipu');
    expect(modelBrand('chatglm3-6b')).toBe('zhipu');
    expect(modelBrand('gemma3-27b')).toBe('gemini');
    expect(modelBrand('llama3.3-70b')).toBe('llama');
    expect(modelBrand('gpt4o-mini')).toBe('openai');
  });

  it('maps model-only vendors and product lines', () => {
    expect(modelBrand('Composer 2.5')).toBe('cursor');
    expect(modelBrand('Nemotron 3 Ultra')).toBe('nvidia');
    expect(modelBrand('minimax-m3')).toBe('minimax');
    expect(modelBrand('muse-spark-open')).toBe('meta');
    expect(modelBrand('clef')).toBe('cloudflare');
    expect(modelBrand('Beam')).toBe('reflection');
    expect(modelBrand('asgard/beam')).toBe('reflection');
    expect(modelBrand('reflection/beam')).toBe('reflection');
    expect(modelBrand('Inkling')).toBe('thinkingmachines');
    expect(modelBrand('Inkling 2 Small Free')).toBe('thinkingmachines');
    expect(modelBrand('thinkingmachines/inkling-2-small')).toBe('thinkingmachines');
    expect(modelBrand('Flint 40B Free')).toBe('recursive');
    expect(modelBrand('recursive/flint')).toBe('recursive');
    expect(modelBrand('qwq-plus')).toBe('qwen');
    expect(modelBrand('ministral-14b-2512')).toBe('mistral');
    expect(modelBrand('o4-mini')).toBe('openai');
    expect(modelBrand('text-embedding-3-large')).toBe('openai');
    expect(modelBrand('veo-3.1-generate-preview')).toBe('google');
    expect(modelBrand('ernie-4.5-turbo')).toBe('wenxin');
    expect(modelBrand('ring-flash-2.0')).toBe('antgroup');
    expect(modelBrand('Agent-Venus-125BA6B')).toBe('antgroup');
    expect(modelBrand('Agent-Venus-35BA3B')).toBe('antgroup');
    expect(modelBrand('UI-Venus-2-9B')).toBe('antgroup');
    expect(modelBrand('Realtime-Venus')).toBe('antgroup');
    expect(modelBrand('Ming-Omni')).toBe('antgroup');
    expect(modelBrand('ming-flash-omni-preview')).toBe('antgroup');
    expect(modelBrand('inclusionAI/Agent-Venus-125BA6B')).toBe('antgroup');
    expect(modelBrand('hunyuan-t1')).toBe('hunyuan');
    expect(modelBrand('hy4')).toBe('hunyuan');
    expect(modelBrand('hy-2.0-instruct')).toBe('hunyuan');
    expect(modelBrand('Tencent Hy4')).toBe('hunyuan');
    expect(modelBrand('tencent/hy-mt1.5')).toBe('hunyuan');
  });

  it('prefers a derived model\'s vendor over its base family', () => {
    expect(modelBrand('o3-deep-research')).toBe('openai');
    expect(modelBrand('google/deep-research-preview-04-2026')).toBe('google');
    expect(modelBrand('deepcogito/cogito-v2-preview-llama-405b')).toBe('cogito');
    expect(modelBrand('nvidia/llama-3.1-nemotron-70b-instruct')).toBe('nvidia');
    expect(modelBrand('doubao-seed-1.6')).toBe('doubao');
    expect(modelBrand('bytedance-seed/seed-oss-36b')).toBe('bytedance');
    expect(modelBrand('Cursor Grok 4.6')).toBe('grok');
  });

  it('resolves a wire id whose provider prefix is a registered private provider to that prefix', () => {
    setProviderBrands(['acme', 'internal-gw']);
    expect(modelBrand('acme/asga-1')).toBe('acme');
    expect(modelBrand('acme/asga-1-xhigh')).toBe('acme');
    expect(modelBrand('internal-gw/asga')).toBe('internal-gw');
    expect(modelBrand('acme/anything')).toBe('acme');
    // optionBrand reaches it too (its id is checked first): a pick like "acme/asga-1" keeps the prefix even when the
    // display name alone would not resolve to any built-in brand
    expect(optionBrand({ id: 'acme/asga-1', name: 'Asga 1' })).toBe('acme');
    // A vendor rule wins over the source's logo: a gateway that also serves Claude or Qwen keeps those vendors' marks
    expect(modelBrand('acme/claude-opus')).toBe('claude');
    expect(modelBrand('acme/Qwen3.8-27B')).toBe('qwen');
    // A model id that merely contains the prefix word is not a registered provider
    expect(modelBrand('acme-ish/model')).toBeUndefined();
    // A registered prefix with no slash in the id at all still resolves by the whole id as its own prefix
    expect(modelBrand('acme')).toBe('acme');
  });

  it('leaves an unregistered provider prefix to the built-in rules', () => {
    setProviderBrands([]);
    expect(modelBrand('acme/asga-1')).toBeUndefined();
    // A name whose prefix collides with a built-in brand still follows the built-in rule once no provider is registered
    expect(modelBrand('acme/gpt-6-astra')).toBe('openai');
  });

  it('returns undefined for unbranded names', () => {
    expect(modelBrand('big-pickle')).toBeUndefined();
    expect(modelBrand('iceman-free')).toBeUndefined();
    expect(modelBrand('Sunbeam')).toBeUndefined();
    expect(modelBrand('Beaming')).toBeUndefined();
    expect(modelBrand('Flintlock')).toBeUndefined();
    expect(modelBrand('hybrid-7b')).toBeUndefined();
    expect(modelBrand('hydrogen')).toBeUndefined();
  });

  it('matches on word boundaries only', () => {
    expect(modelBrand('Glmer 1')).toBeUndefined();
    expect(modelBrand('Adaptation X')).toBeUndefined();
  });
});

describe('brandColor', () => {
  it('gives Meta and its Llama line the bright blue, not the neutral ink', () => {
    expect(brandColor('meta')).toBe('#0081FB');
    // llama resolves to its own brand key (it only borrows the Meta mark), so it needs the entry too
    expect(brandColor('llama')).toBe('#0081FB');
    expect(brandColor('antgroup')).toBe('#1677FF');
    expect(brandColor('unknown')).toBeUndefined();
  });
});

describe('agentBrand', () => {
  it('names the vendor of a CLI whose model labels carry none', () => {
    // Codex labels its models "6 Luna": neither the label nor a round's reported name says OpenAI
    expect(modelBrand('6 Luna')).toBeUndefined();
    expect(agentBrand('codex')).toBe('openai');
    // An agent that routes to many vendors has no brand of its own
    expect(agentBrand('acpira')).toBeUndefined();
  });
});

describe('optionBrand', () => {
  it('prefers the wire id over the display name', () => {
    expect(optionBrand({ id: 'kimi-code/k3', name: 'K3' })).toBe('kimi');
    expect(optionBrand({ id: 'asgard/kimi-k3', name: 'K3' })).toBe('kimi');
    expect(optionBrand({ id: 'asgard/deepseek-v4-flash', name: 'DeepSeek V4 Flash' })).toBe('deepseek');
    // An opaque id falls back to the display name
    expect(optionBrand({ id: 'asgard', name: 'K3' })).toBe('kimi');
    expect(optionBrand({ id: 'custom-1', name: 'Claude Opus 5' })).toBe('claude');
    expect(optionBrand({ id: 'model-1', name: 'Composer 2.5' })).toBe('cursor');
    expect(optionBrand({ id: 'model-1', name: 'Beam' })).toBe('reflection');
    expect(optionBrand({ id: 'inkling-2-small-free', name: 'Inkling 2 Small Free' })).toBe('thinkingmachines');
    expect(optionBrand({ id: 'flint-40b-free', name: 'Flint 40B Free' })).toBe('recursive');
    // claude-agent-acp's short ids: no "claude" anywhere, the family word alone is the brand
    expect(optionBrand({ id: 'opus[1m]', name: 'Opus 5.5' })).toBe('claude');
    expect(optionBrand({ id: 'sonnet', name: 'Sonnet 5' })).toBe('claude');
    expect(optionBrand({ id: 'haiku', name: 'Haiku 4.5' })).toBe('claude');
    expect(optionBrand({ id: 'claude-fable-5[1m]', name: 'Fable 5' })).toBe('claude');
  });

  it('recognizes versioned family aliases without matching longer words', () => {
    for (const id of ['Opus4.6', 'gateway/team_sonnet4_5', 'Haiku4', 'fable5', 'Anthropic', '克劳德']) expect(modelBrand(id)).toBe('claude');
    expect(modelBrand('SWE2')).toBe('windsurf');
    for (const id of ['Opuscular', 'Fabled', 'Sweet', 'corpus4']) expect(modelBrand(id)).toBeUndefined();
  });

  it('takes the model identity before its label, its route and finally its owning CLI', () => {
    expect(optionBrand({ id: 'claude/gpt-5', name: 'Opus' })).toBe('openai');
    expect(optionBrand({ id: 'devin/opaque', name: 'Gemini Flash' })).toBe('gemini');
    expect(optionBrand({ id: 'antigravity/flash', name: 'Flash' })).toBe('gemini');
    expect(optionBrand({ id: 'dsh/default', name: 'Default' })).toBe('deepseek');
    expect(modelBrand('opaque', '6.3 Astra', 'codex')).toBe('openai');
    expect(modelBrand('opaque', '6.3 Astra', 'opencode')).toBeUndefined();
  });

  it('groupModels carries the resolved brand on the family', () => {
    expect(groupModels(KIMI).map(f => f.brand)).toEqual(['kimi', 'kimi', 'deepseek']);
  });
});
