import type { ConfigControl, SessionOption } from './transcriptCore';
import type { ModelFamily, ModelVariant } from './models';
import { groupModels, hasEmbeddedEfforts } from './models';

// Display Codex's long-task mode before Ultra (automatic delegation). Claude's host-made Ultra uses the same slot.
const LEVELS = ['None', 'Minimal', 'Low', 'Medium', 'High', 'XHigh', 'Max', 'Persistent', 'Ultra', 'Thinking'];
const REASONING_IDS = /^(reasoning_effort|thought_level|thinking|thinking_level)$/;

function compact(value: string): string {
  return value.toLowerCase().replace(/(?:reasoning|thinking|effort|level)/g, '').replace(/[\s_-]/g, '');
}

// Normalize presentation only; the original option IDs remain the wire values.
export function effortLabel(option: SessionOption): string {
  const canonical = (value: string) => {
    const key = compact(value);
    return key === 'extrahigh' ? 'XHigh' : LEVELS.find(level => level.toLowerCase() === key);
  };
  return canonical(option.id) ?? canonical(option.name) ?? option.name;
}

export function effortOptions(options: SessionOption[]): SessionOption[] {
  const rank = (name: string) => { const i = LEVELS.indexOf(name); return i < 0 ? LEVELS.length : i; };
  return options.map(o => ({ ...o, name: effortLabel(o) })).sort((a, b) => rank(a.name) - rank(b.name));
}

// The overdrive tier the model panel tints (the last segment of the scale, the chip's badge)
export function isUltraLevel(label: string | undefined): boolean {
  return label === 'Ultra';
}

export function isReasoningControl(control: Pick<ConfigControl, 'id' | 'category'>): boolean {
  return control.category === 'thought_level' || (!control.category && REASONING_IDS.test(control.id));
}

// Kimi folds thinking enabled/disabled into the same select as effort levels (`on` / `off`).
function toggleSide(option: SessionOption): 'on' | 'off' | undefined {
  const key = compact(option.id) || compact(option.name);
  return key === 'on' || key === 'off' ? key : undefined;
}

// Kimi appends the previous model's thinking value when the new model does not offer it:
// K3 keeps a leftover `on`, K2.7 keeps a leftover `high`. Drop the stranger, keep the native set.
function nativeThoughtOptions(options: SessionOption[]): SessionOption[] {
  const toggles = options.filter(o => toggleSide(o));
  const efforts = options.filter(o => !toggleSide(o));
  const ons = toggles.filter(o => toggleSide(o) === 'on');
  if (toggles.some(o => toggleSide(o) === 'off')) return options;
  if (ons.length && efforts.length > 1) return efforts;
  if (ons.length && efforts.length === 1) return ons;
  return options;
}

export interface ReasoningPresentation {
  efforts: SessionOption[];
  offId?: string;
  onId?: string;
  value?: string;
  off: boolean;
}

export function presentReasoning(control: ConfigControl): ReasoningPresentation {
  const native = nativeThoughtOptions(control.options);
  const efforts = effortOptions(native.filter(o => !toggleSide(o)));
  const offId = native.find(o => toggleSide(o) === 'off')?.id;
  const onId = native.find(o => toggleSide(o) === 'on')?.id;
  const value = native.some(o => o.id === control.value) ? control.value : thoughtValue(native);
  return { efforts, offId, onId, value, off: !!offId && value === offId };
}

function thoughtValue(native: SessionOption[]): string | undefined {
  const efforts = native.filter(o => !toggleSide(o));
  return efforts.find(o => o.id === 'high')?.id ?? efforts[0]?.id ?? native.find(o => toggleSide(o) === 'on')?.id ?? native[0]?.id;
}

// Host uses this after a model switch so the wire value is one the new model actually offers.
export function thoughtCorrection(control: ConfigControl): string | undefined {
  if (!isReasoningControl(control)) return;
  const native = nativeThoughtOptions(control.options);
  if (!control.value || native.some(o => o.id === control.value)) return;
  return thoughtValue(native);
}

export function reasoningVisible(control: ConfigControl): boolean {
  const p = presentReasoning(control);
  return p.efforts.length > 1 || !!p.offId;
}

export function reasoningChip(control: ConfigControl): string | undefined {
  const p = presentReasoning(control);
  if (p.off) return;
  return p.efforts.find(o => o.id === p.value)?.name;
}

export type SpeedTier = 'standard' | 'fast' | 'ultrafast';

const STANDARD_OPTION_IDS = ['standard', 'default', 'off'] as const;
const FAST_OPTION_IDS = ['fast', 'priority', 'ultrafast'] as const;

function speedOptions(control: ConfigControl): { standard: string; fast?: string; ultrafast?: string } | undefined {
  if (control.type === 'boolean' || control.options.length < 2) return;
  const standard = control.options.find(o => (STANDARD_OPTION_IDS as readonly string[]).includes(o.id))?.id;
  if (!standard) return;
  const fast = control.options.find(o => o.id === 'fast' || o.id === 'priority')?.id;
  const ultrafast = control.options.find(o => o.id === 'ultrafast')?.id;
  if (!fast && !ultrafast) return;
  const allKnown = control.options.every(o =>
    (STANDARD_OPTION_IDS as readonly string[]).includes(o.id) || (FAST_OPTION_IDS as readonly string[]).includes(o.id));
  return allKnown ? { standard, fast, ultrafast } : undefined;
}

// Any speed control whatever the wire shape: boolean Fast (`fast-mode`, `fast`), 2-option Standard / Fast select,
// Devin's 2-option Standard / Ultrafast select, or 3-option Standard / Fast / Ultra Fast select
export function isFastControl(control: ConfigControl): boolean {
  if (control.type === 'boolean') return /(^|[\s_-])fast($|[\s_-])/i.test(control.id) || /^fast( mode)?$/i.test(control.name);
  return !!speedOptions(control);
}

// Pure on/off Fast renders as a switch row; controls with Ultra Fast (3-tier or Devin's Off / Ultrafast) render as a select row
export function isFastToggle(control: ConfigControl): boolean {
  if (control.type === 'boolean') return isFastControl(control);
  const s = speedOptions(control);
  return !!s && !s.ultrafast && control.options.length === 2;
}

export function speedTier(control: ConfigControl): SpeedTier {
  if (!isFastControl(control)) return 'standard';
  if (control.type === 'boolean') return control.value === 'true' ? 'fast' : 'standard';
  if (control.value === 'ultrafast') return 'ultrafast';
  if (control.value === 'fast' || control.value === 'priority') return 'fast';
  return 'standard';
}

export function fastOn(control: ConfigControl): boolean {
  return speedTier(control) !== 'standard';
}

// The value for an exact tier; a model with no such tier must not silently substitute a different one.
export function speedValue(control: ConfigControl, tier: SpeedTier): string | undefined {
  if (control.type === 'boolean') return isFastControl(control) && tier !== 'ultrafast' ? String(tier === 'fast') : undefined;
  return speedOptions(control)?.[tier];
}

// The wire value that turns a Fast control on or off
export function fastValue(control: ConfigControl, on: boolean): string {
  if (control.type === 'boolean') return String(on);
  const s = speedOptions(control);
  return on ? (s?.fast ?? s?.ultrafast ?? 'fast') : (s?.standard ?? 'standard');
}

export function modelConfigChip(control: ConfigControl): string | undefined {
  if (isFastControl(control)) {
    const tier = speedTier(control);
    return tier === 'ultrafast' ? 'Ultra Fast' : tier === 'fast' ? 'Fast' : undefined;
  }
  // A boolean shows its name only while on — an off toggle adds no chip clutter
  if (control.type === 'boolean') return control.value === 'true' ? control.name : undefined;
  return control.options.find(option => option.id === control.value)?.name;
}

// A badge's compact form on a narrow toolbar. `short` is what replaces the label there: '' leaves only the icon (Fast's
// bolt); absent keeps the label as is (1M, an unknown parameter value)
export interface ChipTagItem { label: string; short?: string; ultra?: boolean; fast?: boolean; ultraFast?: boolean }

// One letter where the scale allows it; Minimal / Medium / Max share an M, so the outer two keep a short word
const LEVEL_SHORT: Record<string, string> = { None: 'N', Minimal: 'Min', Low: 'L', Medium: 'M', High: 'H', XHigh: 'XH', Max: 'Max', Ultra: 'U', Thinking: 'T' };

function levelTag(label: string): ChipTagItem {
  return { label, short: LEVEL_SHORT[label], ultra: isUltraLevel(label) };
}

// The model chip's badges, in the order they give way when the toolbar is narrow: effort (or Ultra), then Fast, then the
// rest — regardless of whether a parameter comes from the model name (Droid's "Opus 5.5 Fast Mode") or a native control.
// Provider identity stays in the expanded list; the chip reads as one model name plus its parameters. `standard` is the
// localized name of an embedded family's level-less variant
export function chipTags(cur: ModelFamily | undefined, curVar: ModelVariant | undefined, reasoning: ConfigControl[], modelConfig: ConfigControl[], standard: string): ChipTagItem[] {
  const efforts: ChipTagItem[] = [];
  const speeds: ChipTagItem[] = [];
  const rest: ChipTagItem[] = [];
  const fast: ChipTagItem = { label: 'Fast', short: '', fast: true };
  const ultraFast: ChipTagItem = { label: 'Ultra Fast', short: '', fast: true, ultraFast: true };
  // Native reasoning controls (Devin's thought_level, etc.) carry the effort that actually runs: when present, any
  // default level baked into the model or Fusion name ("SWE-2.1 Medium", "Claude Fable 5.2 Medium + …") yields to it
  const nativeLevel = reasoning.some(control => !!reasoningChip(control));
  if (cur && curVar && (curVar.lead || hasEmbeddedEfforts(cur) || curVar.effort || curVar.fast || curVar.ultraFast || curVar.long || curVar.priority)) {
    if (!nativeLevel) {
      if (curVar.effort) efforts.push(levelTag(curVar.effort));
      // The localized Standard shortens to its first character (S, 标)
      else if (!curVar.lead && hasEmbeddedEfforts(cur)) efforts.push({ label: standard, short: Array.from(standard)[0] ?? '' });
    }
    if (curVar.ultraFast) speeds.push(ultraFast);
    else if (curVar.fast) speeds.push(fast);
    if (curVar.priority) rest.push({ label: 'Priority' });
    if (curVar.long) rest.push({ label: '1M' });
  }
  // Codex's real `ultra` effort and Claude's host-made Ultra level (ultracode) read the same: an Ultra badge
  for (const control of reasoning) {
    const level = reasoningChip(control);
    if (level) efforts.push(levelTag(level));
  }
  for (const control of modelConfig) {
    const label = modelConfigChip(control);
    if (!label) continue;
    if (isFastControl(control)) speeds.push(speedTier(control) === 'ultrafast' ? ultraFast : fast);
    else rest.push({ label });
  }
  return [...efforts, ...speeds, ...rest];
}

// Settings rows reuse composer labels; hide/show keys stay on the original ACP names.
export function familyLabel(control: Pick<ConfigControl, 'id' | 'category'>, family: Pick<ModelFamily, 'name' | 'variants'>): string {
  const option = family.variants[0];
  if (option && isReasoningControl(control)) return effortLabel(option);
  return family.name;
}

// The built-in agent's sidekick select (custom category): the model panel's second side, never a chip or a badge
export const SIDEKICK_CATEGORY = '_sidekick';
// Its value for none
export const NO_SIDEKICK = 'none';
// The sidekick's effort select, offered while the sidekick's model has levels (custom category, so it is never the lead's)
export const SIDEKICK_EFFORT_CATEGORY = '_sidekick_effort';
// The sidekick's Fast switch, offered while the sidekick's model has a fast tier (custom category, so it is never the lead's)
export const SIDEKICK_FAST_CATEGORY = '_sidekick_fast';

// One CLI a sidekick can run in, with its models in the select's order
export interface SidekickCli { id: string; name: string; options: SessionOption[] }

// The sidekick select's models by the CLI each runs in: the host's select (host_sidekick.rs) files every option under its
// CLI in `group`, the session's own CLI first. None and options without a CLI (the built-in agent's own select) stay out,
// so a list with fewer than two CLIs has no CLI to choose between
export function sidekickClis(options: SessionOption[]): SidekickCli[] {
  const clis = new Map<string, SidekickCli>();
  for (const o of options) {
    if (o.id === NO_SIDEKICK || !o.group) continue;
    const cli = clis.get(o.group.id) ?? { id: o.group.id, name: o.group.name, options: [] };
    cli.options.push(o);
    clis.set(cli.id, cli);
  }
  return [...clis.values()];
}

// The channel a sidekick option comes through, the label its rows are filed under inside one CLI: its source; on the
// built-in agent's own select (no CLI in `group`) the provider it puts in `description`. The host's select keeps the
// CLI's name in `description`, which is no channel
export function sidekickChannel(o: SessionOption): string | undefined {
  return o.source?.name ?? (o.group ? undefined : o.description);
}

// Group sidekick options into the same ModelFamily shape the lead's model list uses (collapsing embedded effort / Fast /
// 1M variants such as Factory's "Opus 5.5 Fast Mode" or Devin's "SWE-2 High Fast"). Inside a host-sidekick CLI slice
// (`cliId`), strip the synthetic CLI `group` and CLI-name `description` first (channel already lives in `source`), then
// namespace `key` with `${cliId}\0` so equally named models from different CLIs stay distinct during cross-CLI search.
// For a native select (no `cliId`), promote a provider `description` without `source` into `source` so channel grouping
// matches the lead's.
export function sidekickFamilies(options: SessionOption[], cliId?: string): ModelFamily[] {
  const real = options.filter(o => o.id !== NO_SIDEKICK);
  const normalized = cliId
    ? real.map(o => ({ ...o, group: undefined, description: undefined }))
    : real.map(o => (o.source || o.group || !o.description
      ? o
      : { ...o, source: { id: o.description, name: o.description, kind: 'custom' as const }, description: undefined }));
  const families = groupModels(normalized);
  return cliId ? families.map(f => ({ ...f, key: `${cliId}\0${f.key}` })) : families;
}

// Resolve the currently picked sidekick's family and variant across either a host-sidekick CLI list or a native select
export function findSidekickFamily(options: SessionOption[], value: string | undefined): { family: ModelFamily; variant: ModelVariant; cli?: SidekickCli } | undefined {
  if (!value || value === NO_SIDEKICK) return;
  const clis = sidekickClis(options);
  if (clis.length > 0) {
    for (const cli of clis) {
      const family = sidekickFamilies(cli.options, cli.id).find(f => f.variants.some(v => v.id === value));
      if (family) return { family, variant: family.variants.find(v => v.id === value)!, cli };
    }
    return;
  }
  const family = sidekickFamilies(options).find(f => f.variants.some(v => v.id === value));
  return family && { family, variant: family.variants.find(v => v.id === value)! };
}

// A level as the folded side of the model panel's lead / sidekick switch shows it: the narrow chip's short form
export function levelShort(label: string): string {
  return LEVEL_SHORT[label] ?? label;
}

// ACP capabilities choose the contents of one composer, never its layout.
// Recognize native reasoning and model parameters before applying model-name decomposition.
// Codex's `collaboration_mode` (default / plan) is a working mode next to the permission modes, so it sits on the left,
// and so do a permission level offered as a config option (custom category `_permission_mode`, the built-in agent's and
// split CLI approval levels) and a main-thread agent persona select (`agent`). The right side is the model's
export function composerControls(options: ConfigControl[]) {
  const models: ConfigControl[] = [], reasoning: ConfigControl[] = [], modelConfig: ConfigControl[] = [], collaboration: ConfigControl[] = [], permission: ConfigControl[] = [], agent: ConfigControl[] = [], sidekick: ConfigControl[] = [], sidekickEffort: ConfigControl[] = [], sidekickFast: ConfigControl[] = [], other: ConfigControl[] = [];
  for (const c of options) {
    if (isReasoningControl(c)) reasoning.push(c);
    else if (c.category === 'collaboration_mode' && c.type !== 'boolean') collaboration.push(c);
    else if (c.category === '_permission_mode' && c.type !== 'boolean') permission.push(c);
    else if (c.type !== 'boolean' && (c.category === 'agent' || (!c.category && c.id === 'agent'))) agent.push(c);
    else if (c.category === SIDEKICK_CATEGORY && c.type !== 'boolean') sidekick.push(c);
    else if (c.category === SIDEKICK_EFFORT_CATEGORY && c.type !== 'boolean') sidekickEffort.push(c);
    else if (c.category === SIDEKICK_FAST_CATEGORY) sidekickFast.push(c);
    else if (c.category === 'model_config' || c.category === 'speed') modelConfig.push(c);
    // A boolean's synthetic Off/On pair is not a model family even under a `model` category; it chips in `other`
    else if (c.type !== 'boolean' && (c.category === 'model' || (!c.category && (c.id === 'model' || groupModels(c.options).length < c.options.length)))) models.push(c);
    else other.push(c);
  }
  return { models, reasoning, modelConfig, collaboration, permission, agent, sidekick, sidekickEffort, sidekickFast, other };
}
