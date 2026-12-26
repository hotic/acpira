import type { SessionOption } from './transcriptCore';

// Reconstructing the model list: Devin flattens the cartesian product of "model × reasoning effort × Fast × 1M" into 210 flat options
// (no grouping, and no separate thought_level configOption; _meta only has supportsImages), so the structure can only be recovered
// from the names.
// Name pattern: <family> [effort] [Thinking] [Fast] [1M]; see parseModelName for how effort words combine with Thinking.
// When no structure can be parsed (Grok's 4 monolithic names), groupModels yields family count = option count, and callers just render flat as before.
// Devin's Fusion pairs ("Fusion (<lead> + <sidekick>)", 210 more flat options) collapse into one family whose variants carry
// the lead / sidekick dimensions; see parseFusionName

export interface ModelVariant {
  // Option value of the configOption; required when calling set_config_option
  id: string;
  name: string;
  // Reasoning effort label: None / Minimal / Low / Medium / High / XHigh / Max / Thinking; '' means this dimension is absent (Standard)
  effort: string;
  fast: boolean;
  // Ultra Fast speed tier (e.g. Droid's "GPT-6.2 Sol Ultra Fast", Pi's "MiMo V2.5 Pro UltraSpeed")
  ultraFast?: boolean;
  // 1M context variant
  long: boolean;
  // Paid priority-queue variant (Devin SWE-2 Priority beside Free base)
  priority?: boolean;
  // Trailing [Deprecated] / (Deprecated) tag stripped from the display name
  deprecated?: boolean;
  // Fusion only: the lead model family (effort / fast above describe the lead) and the sidekick label ("SWE-2 High")
  lead?: string;
  sidekick?: string;
}

export interface ModelFamily {
  // Namespaced identity keeps equal display names from different providers separate.
  key: string;
  name: string;
  // Vendor mark key resolved from the options' wire ids (see optionBrand); undefined when unbranded
  brand?: string;
  // Agent-supplied blurb, when every option of the family carries the same one (Devin's Fusion / Adaptive)
  description?: string;
  source?: string;
  sourceKind?: 'official' | 'custom';
  variants: ModelVariant[];
  // Effort labels sorted by strength (deduplicated)
  efforts: string[];
  hasFast: boolean;
  hasUltraFast: boolean;
  hasLong: boolean;
  hasPriority: boolean;
  // True when every variant in the family is marked deprecated
  deprecated?: boolean;
  // Fusion only: lead families and sidekick labels in first-seen order
  fusion?: { leads: string[]; sidekicks: string[] };
}

export const FUSION = 'Fusion';
const FUSION_NAME = /^Fusion\s*\((.+?)\s+\+\s+(.+)\)$/i;

// "Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)" → lead GPT-6 Astra at High, sidekick "GPT-5.6 Luna High", fast.
// Fast is one pair-level switch on the wire (`-fast-` after the lead, `-priority` on the sidekick): the name marks it on whichever
// side supports it, so a Fable lead (no Fast) still reads Fast from its sidekick. The sidekick's own effort stays in its label
export function parseFusionName(name: string): (Omit<ModelVariant, 'id' | 'name'> & { family: string }) | undefined {
  const m = FUSION_NAME.exec(name.trim());
  if (!m) return;
  const lead = parseModelName(m[1]!), sk = parseModelName(m[2]!);
  const ultraFast = !!(lead.ultraFast || sk.ultraFast);
  return {
    family: FUSION, effort: lead.effort, fast: !ultraFast && (lead.fast || sk.fast), long: lead.long,
    ...(ultraFast ? { ultraFast: true } : {}),
    lead: lead.family, sidekick: [sk.family, sk.effort].filter(Boolean).join(' '),
  };
}

// Effort word → unified label (both X-High and XHigh spellings occur)
const LEVEL: Record<string, string> = {
  none: 'None', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', xhigh: 'XHigh', 'x-high': 'XHigh', max: 'Max',
};
const EFFORT_ORDER = ['', 'Thinking', 'None', 'Minimal', 'Low', 'Medium', 'High', 'XHigh', 'Max'];

// Extract trailing `[<effort> | Extra High | No] [Thinking]` from a token slice; returns the remaining tokens and the
// resolved effort label ('' when nothing matched)
function parseEffortTokens(tokens: string[]): { rest: string[]; effort: string } {
  const w = [...tokens];
  let thinking = false, effort = '';
  if (w.length > 0 && w[w.length - 1]!.toLowerCase() === 'thinking') { thinking = true; w.pop(); }
  const last = w[w.length - 1]?.toLowerCase();
  if (last === 'high' && w.length >= 2 && w[w.length - 2]!.toLowerCase() === 'extra') { effort = 'XHigh'; w.pop(); w.pop(); }
  else if (last && last in LEVEL) { effort = LEVEL[last]!; w.pop(); }
  else if (last === 'no' && thinking) { effort = 'None'; thinking = false; w.pop(); }
  // For names like "Claude Opus 4.6 Thinking" with no effort word, just a toggle, Thinking itself counts as a level
  if (!effort && thinking) effort = 'Thinking';
  return { rest: w, effort };
}

// Hyphenated speed suffixes on raw model ids ("claude-opus-5.5-fast", "gpt-6.2-sol-ultrafast", "kimi-k3.1-pro-highspeed")
const HYPHEN_ULTRA_FAST = /^(.*[a-z0-9])-(?:ultra-fast|ultrafast|ultraspeed)$/i;
const HYPHEN_FAST = /^(.*[a-z0-9])-(?:fast|high-speed|highspeed)$/i;

export function parseModelName(name: string): Omit<ModelVariant, 'id' | 'name'> & { family: string } {
  const fusion = parseFusionName(name);
  if (fusion) return fusion;
  const t = name.trim().split(/\s+/);
  let fast = false, ultraFast = false, long = false, priority = false, deprecated = false, effort = '';
  // Strip suffixes first: [Deprecated] / Ultra Fast / Fast [Mode] / Highspeed / 1M / Priority may appear at the tail
  const stripTrailingFlags = () => {
    for (;;) {
      const last = t[t.length - 1]?.toLowerCase();
      const prev = t.length > 1 ? t[t.length - 2]!.toLowerCase() : '';
      const prev2 = t.length > 2 ? t[t.length - 3]!.toLowerCase() : '';
      if (t.length > 1 && (last === '[deprecated]' || last === '(deprecated)')) { deprecated = true; t.pop(); }
      else if (t.length > 3 && last === 'mode' && prev === 'fast' && prev2 === 'ultra') { ultraFast = true; t.splice(-3); }
      else if (t.length > 2 && last === 'mode' && (prev === 'ultrafast' || prev === 'ultra-fast' || prev === 'ultraspeed')) { ultraFast = true; t.splice(-2); }
      else if (t.length > 2 && last === 'fast' && prev === 'ultra') { ultraFast = true; t.splice(-2); }
      else if (t.length > 1 && (last === 'ultrafast' || last === 'ultra-fast' || last === 'ultraspeed')) { ultraFast = true; t.pop(); }
      // Droid spells it "Opus 5.5 Fast Mode"; Kimi spells it "K2.7 Coding Highspeed"
      else if (t.length > 2 && last === 'mode' && prev === 'fast') { fast = true; t.splice(-2); }
      else if (t.length > 2 && last === 'speed' && prev === 'high') { fast = true; t.splice(-2); }
      else if (t.length > 1 && (last === 'fast' || last === 'highspeed' || last === 'high-speed')) { fast = true; t.pop(); }
      else if (t.length > 1 && last === '1m') { long = true; t.pop(); }
      else if (t.length > 1 && last === 'priority') { priority = true; t.pop(); }
      else if (t.length > 0 && HYPHEN_ULTRA_FAST.test(t[t.length - 1]!)) {
        ultraFast = true;
        t[t.length - 1] = HYPHEN_ULTRA_FAST.exec(t[t.length - 1]!)![1]!;
      } else if (t.length > 0 && HYPHEN_FAST.test(t[t.length - 1]!)) {
        fast = true;
        t[t.length - 1] = HYPHEN_FAST.exec(t[t.length - 1]!)![1]!;
      } else break;
    }
  };
  stripTrailingFlags();
  // Parenthesized effort suffixes ("Gemini 4 Argon (Medium)", "[OAuth] GPT-5.1-Codex-Max (Extra High)",
  // "Claude Opus 4.6 (Thinking)", "Gemini 3.1 Pro (Low thinking)"): only strip when the entire `(...)` group is a
  // valid effort/thinking suffix, so non-effort tags like "(latest)" or "(recommended)" stay in the family name
  if (t.length > 1 && t[t.length - 1]!.endsWith(')')) {
    let open = -1;
    for (let i = t.length - 1; i >= 1; i--) {
      if (t[i]!.startsWith('(')) { open = i; break; }
    }
    if (open >= 1) {
      const group = t.slice(open);
      group[0] = group[0]!.slice(1);
      group[group.length - 1] = group[group.length - 1]!.slice(0, -1);
      const inner = group.filter(Boolean);
      if (inner.length > 0 && inner.every(w => !w.includes('(') && !w.includes(')'))) {
        const p = parseEffortTokens(inner);
        if (p.effort && p.rest.length === 0) {
          effort = p.effort;
          t.splice(open);
          stripTrailingFlags();
        }
      }
    }
  }
  if (!effort && t.length > 1) {
    const p = parseEffortTokens(t.slice(1));
    if (p.effort) {
      effort = p.effort;
      t.splice(1, t.length - 1, ...p.rest);
      stripTrailingFlags();
    }
  }
  return {
    family: t.join(' '), effort, fast: ultraFast ? false : fast, long,
    ...(ultraFast ? { ultraFast: true } : {}),
    ...(priority ? { priority: true } : {}),
    ...(deprecated ? { deprecated: true } : {}),
  };
}

const speedRank = (v: Pick<ModelVariant, 'fast' | 'ultraFast'>) => (v.ultraFast ? 2 : v.fast ? 1 : 0);

export function groupModels(options: SessionOption[], agent?: string): ModelFamily[] {
  const map = new Map<string, ModelFamily>();
  // With no provider/group metadata, equal parameter tuples are ambiguous, not interchangeable.
  const tuples = new Set<string>();
  const ambiguous = new Set<string>();
  for (const o of options) {
    const p = parseModelName(o.name);
    const base = JSON.stringify([o.source?.id ?? o.group?.id, p.family]);
    const tuple = JSON.stringify([base, p.effort, p.fast, !!p.ultraFast, p.long, !!p.priority, p.lead, p.sidekick]);
    if (tuples.has(tuple)) ambiguous.add(base);
    tuples.add(tuple);
  }
  for (const o of options) {
    const p = parseModelName(o.name);
    const namespace = o.source?.id ?? o.group?.id;
    const separate = ambiguous.has(JSON.stringify([namespace, p.family]));
    const source = o.source?.name ?? o.group?.name ?? (separate ? o.id : undefined);
    const key = separate ? JSON.stringify([namespace ?? null, p.family, o.id]) : namespace ? JSON.stringify([namespace, p.family]) : p.family;
    let f = map.get(key);
    if (!f) { f = { key, name: p.family, description: o.description, source, sourceKind: o.source?.kind, variants: [], efforts: [], hasFast: false, hasUltraFast: false, hasLong: false, hasPriority: false }; map.set(key, f); }
    // Fusion ids start with the lead's vendor ("fusion-claude-…"); the pair is Devin's own routing, like Adaptive
    f.brand ??= p.lead ? 'devin' : optionBrand(o);
    if (f.description !== o.description) f.description = undefined;
    if (p.lead) {
      f.fusion ??= { leads: [], sidekicks: [] };
      if (!f.fusion.leads.includes(p.lead)) f.fusion.leads.push(p.lead);
      if (p.sidekick && !f.fusion.sidekicks.includes(p.sidekick)) f.fusion.sidekicks.push(p.sidekick);
    }
    f.variants.push({
      id: o.id, name: o.name, effort: p.effort, fast: p.fast, long: p.long,
      ...(p.ultraFast ? { ultraFast: true } : {}),
      ...(p.priority ? { priority: true } : {}),
      ...(p.deprecated ? { deprecated: true } : {}),
      ...(p.lead ? { lead: p.lead, sidekick: p.sidekick } : {}),
    });
  }
  const rank = (e: string) => { const i = EFFORT_ORDER.indexOf(e); return i < 0 ? EFFORT_ORDER.length : i; };
  for (const f of map.values()) {
    const leadRank = (v: ModelVariant) => f.fusion?.leads.indexOf(v.lead ?? '') ?? 0;
    const skRank = (v: ModelVariant) => f.fusion?.sidekicks.indexOf(v.sidekick ?? '') ?? 0;
    // Standard (non-priority, standard speed) variants sort ahead of paid Priority and faster tiers so the base default stays variants[0]
    f.variants.sort((a, b) => leadRank(a) - leadRank(b) || Number(!!a.priority) - Number(!!b.priority) || rank(a.effort) - rank(b.effort) || skRank(a) - skRank(b) || speedRank(a) - speedRank(b) || Number(a.long) - Number(b.long) || Number(!!a.deprecated) - Number(!!b.deprecated));
    f.efforts = [...new Set(f.variants.map(v => v.effort))].sort((a, b) => rank(a) - rank(b));
    f.hasFast = f.variants.some(v => v.fast);
    f.hasUltraFast = f.variants.some(v => !!v.ultraFast);
    f.hasLong = f.variants.some(v => v.long);
    f.hasPriority = f.variants.some(v => !!v.priority);
    if (f.variants.length > 0 && f.variants.every(v => !!v.deprecated)) f.deprecated = true;
    if (agent && f.variants.some(v => v.id)) f.brand ??= agentBrand(agent);
  }
  return [...map.values()];
}

// The pair a Fusion variant stands for: lead × effort × sidekick × fast. Exact match first, then the nearest offered pair:
// drop Fast → keep lead + effort and take the first sidekick → keep lead and take the nearest effort → any variant of that lead
export function findFusionVariant(f: ModelFamily, want: { lead: string; effort: string; sidekick?: string; fast: boolean }): ModelVariant | undefined {
  const of = (lead: string) => f.variants.filter(v => v.lead === lead);
  const pool = of(want.lead).length ? of(want.lead) : f.variants;
  const hit = (effort: string, sidekick: string | undefined, fast: boolean) => pool.find(v => v.effort === effort && (sidekick === undefined || v.sidekick === sidekick) && v.fast === fast);
  const at = (effort: string) => hit(effort, want.sidekick, want.fast) ?? hit(effort, want.sidekick, false) ?? hit(effort, undefined, want.fast) ?? hit(effort, undefined, false);
  return at(want.effort) ?? nearestEffort(pool, want.effort).map(at).find(Boolean) ?? pool[0];
}

// Efforts of the pool ordered by distance from the wanted one (ties: the stronger first)
function nearestEffort(pool: ModelVariant[], effort: string): string[] {
  const rank = (e: string) => { const i = EFFORT_ORDER.indexOf(e); return i < 0 ? EFFORT_ORDER.length : i; };
  return [...new Set(pool.map(v => v.effort))].filter(e => e !== effort).sort((a, b) => Math.abs(rank(a) - rank(effort)) - Math.abs(rank(b) - rank(effort)) || rank(b) - rank(a));
}

// "GPT-6 Astra High + SWE-2 High Fast": the full pair for tooltips and settings rows; Fast belongs to the pair, so it trails
export function fusionLabel(v: ModelVariant): string {
  return [[v.lead, v.effort].filter(Boolean).join(' '), [v.sidekick, v.fast && 'Fast'].filter(Boolean).join(' ')].filter(Boolean).join(' + ');
}

// A Fusion pair's sidekick as its model and level ("SWE-2 Medium" → SWE-2 at Medium), for the chip's and the pair switch's
// sidekick side
export function fusionSidekick(v: ModelVariant): { name: string; effort: string } | undefined {
  if (!v.lead || !v.sidekick) return;
  const p = parseModelName(v.sidekick);
  return { name: p.family, effort: p.effort };
}

// Preferences stored before the family had a source: its bare name, or the `Provider/Name` Pi and OpenCode used to show
const nameLegacyKeys = (f: ModelFamily, name: string): string[] => {
  const keys = f.source ? [name, `${f.source}/${name}`] : [name];
  if (f.key.startsWith('[')) {
    try {
      const parsed: unknown = JSON.parse(f.key);
      if (Array.isArray(parsed) && parsed.length === 2 && typeof parsed[0] === 'string') {
        keys.push(JSON.stringify([parsed[0], name]));
      }
    } catch { /* ignore */ }
  }
  return keys;
};

const legacyKeys = (f: ModelFamily): string[] => nameLegacyKeys(f, f.name);

export const familyLegacyKeys = (f: ModelFamily): string[] => [
  ...legacyKeys(f),
  ...f.variants.flatMap(v => nameLegacyKeys(f, v.name)),
];

const allVariantsHidden = (f: ModelFamily, hidden: string[]): boolean =>
  f.variants.length > 0 && f.variants.every(v => nameLegacyKeys(f, v.name).some(k => hidden.includes(k)));

export const familyHidden = (f: ModelFamily, hidden: string[]): boolean =>
  hidden.includes(f.key) || legacyKeys(f).some(k => hidden.includes(k)) || allVariantsHidden(f, hidden);

// Expand legacy name-only preferences before toggling one source, preserving its siblings.
export function setFamilyVisible(options: SessionOption[], hidden: string[], key: string, show: boolean): string[] {
  const families = groupModels(options);
  const next = new Set(hidden);
  for (const f of families) {
    const wasHidden = familyHidden(f, hidden);
    for (const k of familyLegacyKeys(f)) next.delete(k);
    if (wasHidden) next.add(f.key);
  }
  if (show) next.delete(key); else next.add(key);
  return [...next];
}

// Drop the options whose family is hidden; the current value always stays reachable, and a list that would hide everything shows everything
export function visibleOptions(options: SessionOption[], hidden: string[] | undefined, current?: string): SessionOption[] {
  if (!hidden?.length) return options;
  const hiddenIds = new Set(groupModels(options).filter(f => familyHidden(f, hidden)).flatMap(f => f.variants.map(v => v.id)));
  const kept = options.filter(o => o.id === current || !hiddenIds.has(o.id));
  return kept.length ? kept : options;
}

// True when the family offers multiple effort variants on the same (speed, long, priority) tier — distinct from Devin
// emitting a free base ("SWE-2 High") beside a paid Priority variant ("SWE-2 Medium Priority"), where each tier has
// only one baked default effort and real effort comes from the native thought_level control.
export function hasEmbeddedEfforts(f: ModelFamily): boolean {
  if (f.efforts.length <= 1) return false;
  const byTier = new Map<string, Set<string>>();
  for (const v of f.variants) {
    const k = `${speedRank(v)}:${Number(v.long)}${Number(!!v.priority)}`;
    let set = byTier.get(k);
    if (!set) { set = new Set(); byTier.set(k, set); }
    set.add(v.effort);
    if (set.size > 1) return true;
  }
  return false;
}

// Find a variant on the requested priority tier (defaulting to standard / non-priority so switching families never
// accidentally jumps onto a paid Priority variant): exact speed match first (clamping Ultra Fast → Fast → Standard,
// never upgrading Fast → Ultra Fast), dropping 1M before speed, else any variant at that effort
export function findVariant(f: ModelFamily, effort: string, fast: boolean, long: boolean, priority = false, ultraFast = false): ModelVariant | undefined {
  const pool = f.variants.filter(v => !!v.priority === priority);
  const search = (list: ModelVariant[]) => {
    const hit = (fa: boolean, uf: boolean, lo: boolean) =>
      list.find(v => v.effort === effort && v.fast === fa && !!v.ultraFast === uf && v.long === lo);
    if (ultraFast) {
      return hit(false, true, long) ?? hit(false, true, false)
        ?? hit(true, false, long) ?? hit(true, false, false)
        ?? hit(false, false, long) ?? hit(false, false, false)
        ?? list.find(v => v.effort === effort);
    }
    return hit(fast, false, long) ?? hit(fast, false, false)
      ?? hit(false, false, long) ?? hit(false, false, false)
      ?? list.find(v => v.effort === effort);
  };
  return search(pool) ?? (priority ? search(f.variants) : undefined);
}

// Text on the params chip: "Max Fast Priority 1M"; when the family has an embedded effort scale but this variant has no
// effort word, call it Standard; also Standard when there's nothing at all.
// Callers that show this in the UI pass a translated `standard`; tests and host-side labels keep the English default
export function variantLabel(v: ModelVariant, f: ModelFamily, labels?: { standard: string }): string {
  if (v.lead) return fusionLabel(v);
  const standard = labels?.standard ?? 'Standard';
  const parts = [v.effort || (hasEmbeddedEfforts(f) ? standard : ''), v.ultraFast ? 'Ultra Fast' : v.fast && 'Fast', v.priority && 'Priority', v.long && '1M'].filter(Boolean);
  return parts.join(' ') || standard;
}

// Model → vendor brand key (see webview chat/marks.tsx for the matching logos). Purely heuristic: case-insensitive keyword
// rules on word boundaries, first hit wins. Ids are slugs like "asgard/kimi-k3", so / and - count as word boundaries.
// Model family words end in (?![a-z]) rather than \b, since ids often glue the version on ("qwen3.8-27b", "glm4.6",
// "gemma3-27b"); a following letter ("Glmer") still rules the word out.
// "Adaptive" / "Fusion" map to devin because they are Devin's own routing models; no match yields undefined and the renderer falls
// back to an initial-letter tile
const BRAND: [RegExp, string][] = [
  // claude-agent-acp's short ids ("opus[1m]", "sonnet", "haiku") and names ("Opus 5.5") carry no "claude" keyword
  [/\b(?:claude|opus|sonnet|haiku|fable)(?![a-z])|\banthropic\b|克劳德/, 'claude'],
  [/\bglm(?![a-z])|\bzhipu\b|\bchatglm(?![a-z])|\bzai\b|\bz\.ai\b/, 'zhipu'],
  [/\bkimi(?![a-z])|\bmoonshot\b/, 'kimi'],
  // Moonshot's bare K-series names (K2.7 Coding, K3, K3-256k) carry no "kimi" keyword — a last resort for
  // options whose wire id is also opaque (e.g. a gateway alias like "asgard")
  [/\bk\d+(\.\d+)?\b/, 'kimi'],
  [/\bswe(?![a-z])|\bwindsurf\b/, 'windsurf'],
  [/\badaptive\b|\bdevin\b|\bfusion\b/, 'devin'],
  // Models trained on another family's weights carry the base family's word too ("cogito-v2-preview-llama-405b",
  // "llama-3.1-nemotron-70b"), so their own vendor is checked before the base families
  [/\bcogito(?![a-z])/, 'cogito'],
  [/\bnemotron(?![a-z])|\bnvidia\b/, 'nvidia'],
  [/\bsonar(?![a-z])|\bperplexity\b|\br1-1776\b/, 'perplexity'],
  [/\bcomposer(?![a-z])/, 'cursor'],
  [/\bbeam(?![a-z])|\breflection\b/, 'reflection'],
  [/\binkling(?![a-z])|\bthinking[- ]?machines\b/, 'thinkingmachines'],
  [/\bflint(?![a-z])|\brecursive(?:si)?\b/, 'recursive'],
  // o-series ids ("o3", "o4-mini", "o3-deep-research") and OpenAI's media / embedding lines
  [/\bgpt(?![a-z])|\bopenai\b|\bcodex\b|\bchatgpt\b|\bo\d(?![a-z])|\bdall-?e(?![a-z])|\bwhisper(?![a-z])|\btts-\d|\btext-embedding\b|\bsora(?![a-z])/, 'openai'],
  [/\bgemini(?![a-z])|\bgemma(?![a-z])/, 'gemini'],
  [/\bveo(?![a-z])|\blyria(?![a-z])|\bimagen(?![a-z])|\bdeep-research\b|\bnano-?banana\b|\bpalm(?![a-z])/, 'google'],
  [/\bgrok(?![a-z])/, 'grok'],
  [/\bdeepseek(?![a-z])/, 'deepseek'],
  [/\bqwen(?![a-z])|\btongyi\b|\bqwq(?![a-z])|\bqvq(?![a-z])/, 'qwen'],
  [/\b(?:mistral|mixtral|codestral|devstral|ministral|magistral|pixtral|voxtral|leanstral)(?![a-z])/, 'mistral'],
  [/\bminimax(?![a-z])|\babab\d/, 'minimax'],
  [/\bmuse(?![a-z])/, 'meta'],
  [/\bclef(?![a-z])/, 'cloudflare'],
  [/\bcommand(?![a-z])|\bcohere\b|\baya(?![a-z])/, 'cohere'],
  [/\bjamba(?![a-z])|\bai21\b/, 'ai21'],
  [/\bphi(?![a-z])|\bmai-ds(?![a-z])/, 'microsoft'],
  [/\bnova(?![a-z])|\bergo(?![a-z])|\bamazon\b/, 'aws'],
  [/\bernie(?![a-z])|\bwenxin\b/, 'wenxin'],
  // Doubao's ids name the Seed models too ("doubao-seed-1.6"); bare Seed / UI-TARS ids are ByteDance's
  [/\bdoubao(?![a-z])/, 'doubao'],
  [/\bseed(?![a-z])|\bui-tars\b|\bbytedance\b/, 'bytedance'],
  [/\bhunyuan(?![a-z])|\bhy[- ]?\d|\btencent\b/, 'hunyuan'],
  [/\bstep-?\d|\bstepfun\b/, 'stepfun'],
  [/\bmimo(?![a-z])/, 'mimo'],
  [/\bbaichuan(?![a-z])/, 'baichuan'],
  [/\byi(?![a-z])/, 'yi'],
  [/\bmercury(?![a-z])/, 'inception'],
  [/\blfm(?![a-z])/, 'liquid'],
  [/\bgranite(?![a-z])/, 'ibm'],
  [/\barcee\b|\btrinity(?![a-z])|\bvirtuoso(?![a-z])/, 'arcee'],
  [/\bkat(?![a-z])|\bkwaipilot\b/, 'kwaipilot'],
  [/\blongcat(?![a-z])/, 'longcat'],
  // Ant Group / inclusionAI lines ("ling-1t", "ring-flash-2.0", "ming-omni", "Agent-Venus-125BA6B", "UI-Venus-2-9B")
  [/\b(?:ling|ring|ming)[- ]?(?:\d|flash|mini|lite|plus|omni|image)|\b(?:agent|ui|realtime)[- ]?venus(?![a-z])|\binclusionai\b/, 'antgroup'],
  [/\bsolar(?![a-z])|\bupstage\b/, 'upstage'],
  [/\breka(?![a-z])/, 'reka'],
  [/\bfalcon(?![a-z])/, 'tii'],
  [/\bdbrx(?![a-z])/, 'dbrx'],
  [/\bskywork(?![a-z])/, 'skywork'],
  [/\bllama(?![a-z])/, 'llama'],
];

// Providers that carry a logo of their own (HostMsg::ProviderMarks): a wire id whose provider prefix is in this set
// resolves to that prefix as its brand key, so MarkSvg can look it up in the runtime mark table
let providerBrands: ReadonlySet<string> = new Set();

export function setProviderBrands(ids: readonly string[]): void {
  providerBrands = new Set(ids);
}

function familyBrand(value: string): string | undefined {
  const text = value.toLowerCase().replaceAll('_', '-');
  return BRAND.find(([rule]) => rule.test(text))?.[1];
}

// The last path component identifies the model; a CLI or provider in front can serve another vendor.
export function modelBrand(id: string, name?: string, agent?: string): string | undefined {
  const slash = id.lastIndexOf('/');
  const prefix = slash < 0 ? id : id.slice(0, id.indexOf('/'));
  return familyBrand(id.slice(slash + 1))
    ?? (name && name !== id ? familyBrand(name.slice(name.lastIndexOf('/') + 1)) : undefined)
    ?? (slash >= 0 ? familyBrand(id) ?? agentBrand(prefix) : undefined)
    ?? (providerBrands.has(prefix) ? prefix : undefined)
    ?? (agent ? agentBrand(agent) : undefined);
}

// A vendor's own colour (@lobehub/icons' COLOR_PRIMARY, the backdrop of its official avatar), for a mark that should read
// as that vendor at a glance: the built-in agent's sidekick. OpenAI takes ChatGPT's green and Gemini the base of its colour
// logo (BRAND_LAYERS paints the rest); logos that are black or white by design (Grok, Kimi, Cursor, Windsurf …) and
// primaries too dark to show on a dark page (under 3:1 against it: ByteDance, Hunyuan, TII) are absent: their mark
// keeps the neutral ink. Meta takes its bright blue (#0081FB, 4.85:1 on a dark page), not the dark primary #0064D2;
// llama borrows the Meta mark (MARK_ALIAS), so it takes the same blue
const BRAND_COLOR: Record<string, string> = {
  claude: '#D97757', openai: '#10A37F', gemini: '#3186FF', zhipu: '#3859FF', nvidia: '#74B71B', perplexity: '#22B8CD', deepseek: '#4D6BFE', qwen: '#615CED',
  mistral: '#FA520F', minimax: '#F23F5D', cloudflare: '#F38020', ai21: '#E91E63', microsoft: '#00A4EF',
  wenxin: '#167ADF', stepfun: '#005AFF', baichuan: '#FF6933', ibm: '#0F62FE', meta: '#0081FB', llama: '#0081FB',
  antgroup: '#1677FF', arcee: '#008C8C', upstage: '#908AF9', dbrx: '#EE3D2C',
};

export function brandColor(brand: string | undefined): string | undefined {
  return brand ? BRAND_COLOR[brand] : undefined;
}

// A colour logo's washes over its base colour, as the vendor's colour mark lays them (@lobehub/icons Color components): each
// one colour fading out between two points of the 24 grid, by `fade` of the way
export interface BrandLayer { from: [number, number]; to: [number, number]; color: string; fade: number }
const BRAND_LAYERS: Record<string, BrandLayer[]> = {
  gemini: [
    { from: [7, 15.5], to: [11, 12], color: '#08B962', fade: 1 },
    { from: [8, 5.5], to: [11.5, 11], color: '#F94543', fade: 1 },
    { from: [3.5, 13.5], to: [17.5, 12], color: '#FABC12', fade: 0.46 },
  ],
};

export function brandLayers(brand: string | undefined): BrandLayer[] | undefined {
  return brand ? BRAND_LAYERS[brand] : undefined;
}

// Brand of a session option: the wire id is the real model identity ("kimi-code/k3", "asgard/kimi-k3") while the
// display name is only a label ("K3"), so the id is checked first and the name is just a fallback for opaque ids
export function optionBrand(o: Pick<SessionOption, 'id' | 'name'>, agent?: string): string | undefined {
  return modelBrand(o.id, o.name, agent);
}

// The vendors whose models an agent runs natively: its own mark already names the model's maker. Agents that route to
// many vendors (the built-in agent, OpenCode, Pi, custom commands) have none
export const OWN_BRANDS: Readonly<Record<string, readonly [string, ...string[]]>> = {
  claude: ['claude'], codex: ['openai'], grok: ['grok'], kimi: ['kimi'], dsh: ['deepseek'], antigravity: ['gemini', 'google'], devin: ['devin', 'windsurf'],
};

// The vendor of an agent's own models, for a model label that names none (Codex calls its models "6 Luna")
export function agentBrand(agent: string): string | undefined {
  return OWN_BRANDS[agent]?.[0];
}

// The model's mark key when its vendor is not the agent's own (Devin on Claude, OpenCode on GPT): the session list turns
// such a row's agent mark over to it on hover
export function foreignBrand(agent: string, model: Pick<SessionOption, 'id' | 'name'> | undefined): string | undefined {
  const brand = model && optionBrand(model);
  return brand && !OWN_BRANDS[agent]?.includes(brand) ? brand : undefined;
}
