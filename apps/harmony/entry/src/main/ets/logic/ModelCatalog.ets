import { AGENT_BRANDS, MODEL_BRANDS } from '../generated/Assets.generated';
import { ConfigControl, SessionControls, SessionOption } from '../wire/Wire';

// apps/ios Logic/ModelCatalog.swift (shared/models.ts, shared/composerControls.ts): the model list rebuilt from flat
// option names (Devin flattens model × effort × Fast × 1M into one select, and Fusion pairs into "Fusion (lead +
// sidekick)"), the native reasoning / Fast controls, the sidekick and the built-in agent's approval level. What the
// model chip offers is logic/ModelChoices.ets, the modes' glyphs and labels logic/Modes.ets. The wire ids stay
// untouched; only the presentation is derived.

/** One option of a family: the wire id plus the dimensions parsed from its name */
export interface ModelVariant {
  id: string;
  name: string;
  /** None / Minimal / Low / Medium / High / XHigh / Max / Thinking; "" is the level-less (Standard) variant */
  effort: string;
  fast: boolean;
  ultraFast: boolean;
  long: boolean;
  priority: boolean;
  deprecated: boolean;
  /** Fusion only: the lead family (effort / fast describe it) and the sidekick label ("SWE-2 High") */
  lead?: string;
  sidekick?: string;
}

export interface FusionSides {
  leads: string[];
  sidekicks: string[];
}

/** A model family: one row of the model panel, its variants the params underneath */
export interface ModelFamily {
  /** Namespaced identity (the TS key verbatim: settings `hiddenOptions` stores it) */
  key: string;
  name: string;
  brand?: string;
  source?: string;
  sourceKind?: string;
  variants: ModelVariant[];
  /** Effort labels by strength, deduplicated */
  efforts: string[];
  hasFast: boolean;
  hasUltraFast: boolean;
  hasLong: boolean;
  hasPriority: boolean;
  deprecated: boolean;
  fusion?: FusionSides;
}

interface Parsed {
  family: string;
  effort: string;
  fast: boolean;
  ultraFast: boolean;
  long: boolean;
  priority: boolean;
  deprecated: boolean;
  lead?: string;
  sidekick?: string;
}

interface EffortTokens {
  rest: string[];
  effort: string;
}

function familyBrand(value: string): string | undefined {
  const text = value.toLowerCase().replace(/_/g, '-');
  for (const rule of MODEL_BRANDS) {
    if (rule[0].test(text)) return rule[1];
  }
  return undefined;
}

/** A routed model keeps its own vendor before the label or CLI supplies a fallback. */
export function vendorBrand(id: string, name?: string, agent?: string): string | undefined {
  const slash = id.lastIndexOf('/');
  const brand = familyBrand(id.substring(slash + 1));
  const named = brand === undefined && name !== undefined && name !== id ? familyBrand(name.substring(name.lastIndexOf('/') + 1)) : undefined;
  return brand ?? named ?? (slash >= 0 ? familyBrand(id) ?? AGENT_BRANDS.get(id.substring(0, id.indexOf('/'))) : undefined)
    ?? (agent !== undefined ? AGENT_BRANDS.get(agent) : undefined);
}

/** The vendor of an option: its wire id is the real identity ("asgard/kimi-k3"), the name only a label */
export function optionBrand(o: SessionOption): string | undefined {
  return vendorBrand(o.id, o.name);
}

const LEVELS: Map<string, string> = new Map<string, string>([
  ['none', 'None'], ['minimal', 'Minimal'], ['low', 'Low'], ['medium', 'Medium'], ['high', 'High'], ['xhigh', 'XHigh'],
  ['x-high', 'XHigh'], ['max', 'Max']
]);
const EFFORT_ORDER: string[] = ['', 'Thinking', 'None', 'Minimal', 'Low', 'Medium', 'High', 'XHigh', 'Max'];
const FUSION = /^Fusion\s*\((.+?)\s+\+\s+(.+)\)$/i;
const HYPHEN_ULTRA_FAST = /^(.*[a-z0-9])-(?:ultra-fast|ultrafast|ultraspeed)$/i;
const HYPHEN_FAST = /^(.*[a-z0-9])-(?:fast|high-speed|highspeed)$/i;

export class ModelCatalog {
  static rank(effort: string): number {
    const at = EFFORT_ORDER.indexOf(effort);
    return at >= 0 ? at : EFFORT_ORDER.length;
  }

  private static speedRank(v: ModelVariant): number {
    return v.ultraFast ? 2 : v.fast ? 1 : 0;
  }

  /**
   * "Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)": lead GPT-6 Astra at High, sidekick
   * "GPT-5.6 Luna High", Fast from either side (one pair-level switch on the wire)
   */
  static parseFusion(name: string): Parsed | undefined {
    const m = name.trim().match(FUSION);
    if (m === null) {
      return undefined;
    }
    const lead = ModelCatalog.parse(m[1]);
    const sk = ModelCatalog.parse(m[2]);
    const ultraFast = lead.ultraFast || sk.ultraFast;
    const parsed: Parsed = {
      family: 'Fusion', effort: lead.effort, fast: !ultraFast && (lead.fast || sk.fast), ultraFast: ultraFast,
      long: lead.long, priority: false, deprecated: false, lead: lead.family,
      sidekick: [sk.family, sk.effort].filter((s: string) => s.length > 0).join(' ')
    };
    return parsed;
  }

  private static effortTokens(tokens: string[]): EffortTokens {
    const w = tokens.slice();
    let thinking = false;
    let effort = '';
    if (w.length > 0 && w[w.length - 1].toLowerCase() === 'thinking') {
      thinking = true;
      w.pop();
    }
    const last = w.length > 0 ? w[w.length - 1].toLowerCase() : '';
    if (last === 'high' && w.length >= 2 && w[w.length - 2].toLowerCase() === 'extra') {
      effort = 'XHigh';
      w.pop();
      w.pop();
    } else if (LEVELS.has(last)) {
      effort = LEVELS.get(last) ?? '';
      w.pop();
    } else if (last === 'no' && thinking) {
      effort = 'None';
      thinking = false;
      w.pop();
    }
    if (effort.length === 0 && thinking) {
      effort = 'Thinking';
    }
    const out: EffortTokens = { rest: w, effort: effort };
    return out;
  }

  /** `<family> [effort] [Thinking] [Fast | Ultra Fast] [1M] [Priority] [[Deprecated]]`, the effort also in parentheses */
  static parse(name: string): Parsed {
    const fusion = ModelCatalog.parseFusion(name);
    if (fusion !== undefined) {
      return fusion;
    }
    let tk: string[] = name.trim().split(/\s+/).filter((s: string) => s.length > 0);
    let fast = false;
    let ultraFast = false;
    let long = false;
    let priority = false;
    let deprecated = false;
    let effort = '';
    // [Deprecated], Ultra Fast, Fast [Mode], Highspeed, 1M and Priority may trail, in any order
    const stripFlags = () => {
      while (tk.length > 0) {
        const last = tk[tk.length - 1].toLowerCase();
        const prev = tk.length > 1 ? tk[tk.length - 2].toLowerCase() : '';
        const prev2 = tk.length > 2 ? tk[tk.length - 3].toLowerCase() : '';
        if (tk.length > 1 && (last === '[deprecated]' || last === '(deprecated)')) {
          deprecated = true;
          tk.pop();
        } else if (tk.length > 3 && last === 'mode' && prev === 'fast' && prev2 === 'ultra') {
          ultraFast = true;
          tk.pop();
          tk.pop();
          tk.pop();
        } else if (tk.length > 2 && last === 'mode' && (prev === 'ultrafast' || prev === 'ultra-fast' || prev === 'ultraspeed')) {
          ultraFast = true;
          tk.pop();
          tk.pop();
        } else if (tk.length > 2 && last === 'fast' && prev === 'ultra') {
          ultraFast = true;
          tk.pop();
          tk.pop();
        } else if (tk.length > 1 && (last === 'ultrafast' || last === 'ultra-fast' || last === 'ultraspeed')) {
          ultraFast = true;
          tk.pop();
        } else if (tk.length > 2 && last === 'mode' && prev === 'fast') {
          // Droid / Factory spells it "Opus 5.5 Fast Mode"
          fast = true;
          tk.pop();
          tk.pop();
        } else if (tk.length > 2 && last === 'speed' && prev === 'high') {
          fast = true;
          tk.pop();
          tk.pop();
        } else if (tk.length > 1 && (last === 'fast' || last === 'highspeed' || last === 'high-speed')) {
          fast = true;
          tk.pop();
        } else if (tk.length > 1 && last === '1m') {
          long = true;
          tk.pop();
        } else if (tk.length > 1 && last === 'priority') {
          priority = true;
          tk.pop();
        } else {
          const uh = tk[tk.length - 1].match(HYPHEN_ULTRA_FAST);
          if (uh !== null) {
            ultraFast = true;
            tk[tk.length - 1] = uh[1];
          } else {
            const fh = tk[tk.length - 1].match(HYPHEN_FAST);
            if (fh !== null) {
              fast = true;
              tk[tk.length - 1] = fh[1];
            } else {
              break;
            }
          }
        }
      }
    };
    stripFlags();
    if (tk.length > 1 && tk[tk.length - 1].endsWith(')')) {
      let open = -1;
      for (let i = tk.length - 1; i >= 1; i--) {
        if (tk[i].startsWith('(')) {
          open = i;
          break;
        }
      }
      if (open >= 0) {
        const group = tk.slice(open);
        group[0] = group[0].slice(1);
        group[group.length - 1] = group[group.length - 1].slice(0, -1);
        const inner = group.filter((s: string) => s.length > 0);
        if (inner.length > 0 && inner.every((s: string) => !s.includes('(') && !s.includes(')'))) {
          const p = ModelCatalog.effortTokens(inner);
          if (p.effort.length > 0 && p.rest.length === 0) {
            effort = p.effort;
            tk = tk.slice(0, open);
            stripFlags();
          }
        }
      }
    }
    if (effort.length === 0 && tk.length > 1) {
      const p = ModelCatalog.effortTokens(tk.slice(1));
      if (p.effort.length > 0) {
        effort = p.effort;
        tk = [tk[0]].concat(p.rest);
        stripFlags();
      }
    }
    const out: Parsed = {
      family: tk.join(' '), effort: effort, fast: !ultraFast && fast, ultraFast: ultraFast,
      long: long, priority: priority, deprecated: deprecated
    };
    return out;
  }

  /** `JSON.stringify` of a short array of strings and nulls, as models.ts builds a family's key */
  static jsonKey(parts: (string | null)[]): string {
    return JSON.stringify(parts);
  }

  private static lastOptions: SessionOption[] | undefined = undefined;
  private static lastFamilies: ModelFamily[] = [];
  private static lastAgent: string | undefined = undefined;

  /** `group` for the chip, which reads the same list on every redraw: the last list's families are kept */
  static grouped(options: SessionOption[], agent?: string): ModelFamily[] {
    if (ModelCatalog.lastOptions === options && ModelCatalog.lastAgent === agent) {
      return ModelCatalog.lastFamilies;
    }
    const families = ModelCatalog.group(options, agent);
    ModelCatalog.lastOptions = options;
    ModelCatalog.lastAgent = agent;
    ModelCatalog.lastFamilies = families;
    return families;
  }

  /** Options grouped into families in first-seen order, variants sorted by lead, effort, sidekick, speed, 1M */
  static group(options: SessionOption[], agent?: string): ModelFamily[] {
    // With no provider metadata, equal parameter tuples are ambiguous, not interchangeable
    const tuples: Set<string> = new Set<string>();
    const ambiguous: Set<string> = new Set<string>();
    const parsed: Parsed[] = options.map((o: SessionOption) => ModelCatalog.parse(o.name));
    options.forEach((o: SessionOption, i: number) => {
      const p = parsed[i];
      const base = JSON.stringify([o.source?.id ?? o.group?.id ?? null, p.family]);
      const tuple = JSON.stringify([base, p.effort, p.fast, p.ultraFast, p.long, p.priority, p.lead ?? null, p.sidekick ?? null]);
      if (tuples.has(tuple)) {
        ambiguous.add(base);
      }
      tuples.add(tuple);
    });
    const order: string[] = [];
    const map: Map<string, ModelFamily> = new Map<string, ModelFamily>();
    options.forEach((o: SessionOption, i: number) => {
      const p = parsed[i];
      const namespace: string | undefined = o.source?.id ?? o.group?.id;
      const separate = ambiguous.has(JSON.stringify([namespace ?? null, p.family]));
      const source: string | undefined = o.source?.name ?? o.group?.name ?? (separate ? o.id : undefined);
      const key = separate ? ModelCatalog.jsonKey([namespace ?? null, p.family, o.id])
        : namespace !== undefined ? ModelCatalog.jsonKey([namespace, p.family]) : p.family;
      let f = map.get(key);
      if (f === undefined) {
        order.push(key);
        const made: ModelFamily = {
          key: key, name: p.family, source: source, sourceKind: o.source?.kind, variants: [], efforts: [],
          hasFast: false, hasUltraFast: false, hasLong: false, hasPriority: false, deprecated: false
        };
        f = made;
        map.set(key, made);
      }
      // Fusion pairs are Devin's own routing, like Adaptive
      if (f.brand === undefined) {
        f.brand = p.lead !== undefined ? 'devin' : optionBrand(o);
      }
      if (p.lead !== undefined) {
        const fu: FusionSides = f.fusion ?? { leads: [], sidekicks: [] };
        if (!fu.leads.includes(p.lead)) {
          fu.leads.push(p.lead);
        }
        if (p.sidekick !== undefined && !fu.sidekicks.includes(p.sidekick)) {
          fu.sidekicks.push(p.sidekick);
        }
        f.fusion = fu;
      }
      const v: ModelVariant = {
        id: o.id, name: o.name, effort: p.effort, fast: p.fast, ultraFast: p.ultraFast, long: p.long,
        priority: p.priority, deprecated: p.deprecated, lead: p.lead,
        sidekick: p.lead !== undefined ? p.sidekick : undefined
      };
      f.variants.push(v);
    });
    return order.map((key: string) => {
      const f = map.get(key) as ModelFamily;
      const fusion = f.fusion;
      const leadRank = (v: ModelVariant): number => Math.max(0, fusion?.leads.indexOf(v.lead ?? '') ?? 0);
      const skRank = (v: ModelVariant): number => Math.max(0, fusion?.sidekicks.indexOf(v.sidekick ?? '') ?? 0);
      f.variants.sort((a: ModelVariant, b: ModelVariant): number => {
        const keys: number[] = [leadRank(a) - leadRank(b), (a.priority ? 1 : 0) - (b.priority ? 1 : 0),
          ModelCatalog.rank(a.effort) - ModelCatalog.rank(b.effort),
          skRank(a) - skRank(b), ModelCatalog.speedRank(a) - ModelCatalog.speedRank(b), (a.long ? 1 : 0) - (b.long ? 1 : 0),
          (a.deprecated ? 1 : 0) - (b.deprecated ? 1 : 0)];
        return keys.find((k: number) => k !== 0) ?? 0;
      });
      const seen: Set<string> = new Set<string>();
      f.efforts = f.variants.map((v: ModelVariant) => v.effort).filter((e: string) => {
        if (seen.has(e)) {
          return false;
        }
        seen.add(e);
        return true;
      }).sort((a: string, b: string) => ModelCatalog.rank(a) - ModelCatalog.rank(b));
      f.hasFast = f.variants.some((v: ModelVariant) => v.fast);
      f.hasUltraFast = f.variants.some((v: ModelVariant) => v.ultraFast);
      f.hasLong = f.variants.some((v: ModelVariant) => v.long);
      if (f.brand === undefined && agent !== undefined) f.brand = AGENT_BRANDS.get(agent);
      f.hasPriority = f.variants.some((v: ModelVariant) => v.priority);
      f.deprecated = f.variants.length > 0 && f.variants.every((v: ModelVariant) => v.deprecated);
      return f;
    });
  }

  /** True when the family offers multiple effort choices on the same (speed, long, priority) tier */
  static hasEmbeddedEfforts(f: ModelFamily): boolean {
    if (f.efforts.length <= 1) {
      return false;
    }
    const byTier: Map<number, Set<string>> = new Map<number, Set<string>>();
    for (const v of f.variants) {
      const key = (v.ultraFast ? 8 : 0) | (v.fast ? 4 : 0) | (v.long ? 2 : 0) | (v.priority ? 1 : 0);
      let set = byTier.get(key);
      if (set === undefined) {
        set = new Set<string>();
        byTier.set(key, set);
      }
      set.add(v.effort);
      if (set.size > 1) {
        return true;
      }
    }
    return false;
  }

  /** Exact effort / speed / 1M first on the requested priority tier (defaulting to standard / non-priority) */
  static findVariant(f: ModelFamily, effort: string, fast: boolean, long: boolean, priority = false, ultraFast = false): ModelVariant | undefined {
    const search = (pool: ModelVariant[]): ModelVariant | undefined => {
      const hit = (fa: boolean, uf: boolean, lo: boolean): ModelVariant | undefined =>
        pool.find((v: ModelVariant) => v.effort === effort && v.fast === fa && v.ultraFast === uf && v.long === lo);
      if (ultraFast) {
        return hit(false, true, long) ?? hit(false, true, false)
          ?? hit(true, false, long) ?? hit(true, false, false)
          ?? hit(false, false, long) ?? hit(false, false, false)
          ?? pool.find((v: ModelVariant) => v.effort === effort);
      }
      return hit(fast, false, long) ?? hit(fast, false, false)
        ?? hit(false, false, long) ?? hit(false, false, false)
        ?? pool.find((v: ModelVariant) => v.effort === effort);
    };
    return search(f.variants.filter((v: ModelVariant) => v.priority === priority)) ?? (priority ? search(f.variants) : undefined);
  }

  /** The offered Fusion pair nearest to lead × effort × sidekick × fast */
  static findFusionVariant(f: ModelFamily, lead: string, effort: string, sidekick: string | undefined,
    fast: boolean): ModelVariant | undefined {
    const ofLead = f.variants.filter((v: ModelVariant) => v.lead === lead);
    const pool = ofLead.length === 0 ? f.variants : ofLead;
    const hit = (e: string, sk: string | undefined, fa: boolean): ModelVariant | undefined =>
      pool.find((v: ModelVariant) => v.effort === e && (sk === undefined || v.sidekick === sk) && v.fast === fa);
    const at = (e: string): ModelVariant | undefined =>
      hit(e, sidekick, fast) ?? hit(e, sidekick, false) ?? hit(e, undefined, fast) ?? hit(e, undefined, false);
    const seen: Set<string> = new Set<string>();
    const nearest = pool.map((v: ModelVariant) => v.effort).filter((e: string) => {
      if (e === effort || seen.has(e)) {
        return false;
      }
      seen.add(e);
      return true;
    }).sort((a: string, b: string): number => {
      const da = Math.abs(ModelCatalog.rank(a) - ModelCatalog.rank(effort));
      const db = Math.abs(ModelCatalog.rank(b) - ModelCatalog.rank(effort));
      return da !== db ? da - db : ModelCatalog.rank(b) - ModelCatalog.rank(a);
    });
    const direct = at(effort);
    if (direct !== undefined) {
      return direct;
    }
    for (const e of nearest) {
      const v = at(e);
      if (v !== undefined) {
        return v;
      }
    }
    return pool[0];
  }

  /** A Standard / Thinking pair is a Thinking switch rather than two levels */
  static thinkingOnly(f: ModelFamily): boolean {
    return ModelCatalog.hasEmbeddedEfforts(f) && f.efforts.length === 2 && f.efforts.includes('') && f.efforts.includes('Thinking');
  }

  static variantScale(f: ModelFamily): boolean {
    return ModelCatalog.hasEmbeddedEfforts(f) && !ModelCatalog.thinkingOnly(f);
  }

  static fusionEfforts(f: ModelFamily, v: ModelVariant): string[] {
    const lead = v.lead ?? f.fusion?.leads[0] ?? '';
    return f.efforts.filter((e: string) => f.variants.some((x: ModelVariant) => x.lead === lead && x.effort === e));
  }

  /** ModelVisibility.visibleOptions: hidden families dropped, the current value always kept, never an empty list */
  static visibleOptions(options: SessionOption[], hidden: string[] | undefined, current: string | undefined): SessionOption[] {
    if (hidden === undefined || hidden.length === 0) {
      return options;
    }
    const off: Set<string> = new Set<string>();
    for (const f of ModelCatalog.group(options)) {
      const legacy: string[] = f.source !== undefined ? [f.name, `${f.source}/${f.name}`] : [f.name];
      const allNamed = f.variants.length > 0 && f.variants.every((v: ModelVariant) => hidden.includes(v.name));
      if (hidden.includes(f.key) || legacy.some((k: string) => hidden.includes(k)) || allNamed) {
        f.variants.forEach((v: ModelVariant) => off.add(v.id));
      }
    }
    const kept = options.filter((o: SessionOption) => o.id === current || !off.has(o.id));
    return kept.length === 0 ? options : kept;
  }
}

/** Presentation of an agent's controls whatever the wire shape (composerControls.ts) */
const EFFORT_LABELS: string[] = ['None', 'Minimal', 'Low', 'Medium', 'High', 'XHigh', 'Max', 'Persistent', 'Ultra', 'Thinking'];

export interface Reasoning {
  efforts: SessionOption[];
  offId?: string;
  onId?: string;
  value?: string;
  off: boolean;
}

/** The toolbar's split of an agent's controls */
export interface ControlSplit {
  models: ConfigControl[];
  reasoning: ConfigControl[];
  modelConfig: ConfigControl[];
  collaboration: ConfigControl[];
  permission: ConfigControl[];
  agent: ConfigControl[];
  sidekick: ConfigControl[];
  sidekickEffort: ConfigControl[];
  sidekickFast: ConfigControl[];
}

/** One CLI a sidekick can run in, with its models in the select's order */
export interface SidekickCli {
  id: string;
  name: string;
  options: SessionOption[];
}

/** A run of sidekick model families under one channel ('' for those without one) */
export interface FamilyChannelGroup {
  channel: string;
  families: ModelFamily[];
}

/** A resolved sidekick pick: its model family, active variant and CLI when cross-CLI */
export interface PickedSidekick {
  family: ModelFamily;
  variant: ModelVariant;
  cli?: SidekickCli;
}

/** A run of sidekick models under one channel ('' for those without one) */
export interface ChannelGroup {
  channel: string;
  options: SessionOption[];
}

export enum SpeedTier { Standard = 'Off', Fast = 'Fast', UltraFast = 'Ultra Fast' }
export enum FastControlKind { Toggle, Tiers }

export class ComposerControls {
  static readonly sidekickCategory: string = '_sidekick';
  static readonly sidekickEffortCategory: string = '_sidekick_effort';
  static readonly sidekickFastCategory: string = '_sidekick_fast';
  /** The sidekick's value for none */
  static readonly noSidekick: string = 'none';
  /** A permission level offered as a config option (the built-in agent's approval, Claude's levels split off its modes) */
  static readonly permissionCategory: string = '_permission_mode';

  /**
   * Composer.tsx `split`: beside a permission control the modes get no bean. The first is the resting one; the rest are
   * working modes, entered by name from the `/` list and shown as a pill while in force. undefined without that split
   */
  static workingModes(controls: SessionControls | undefined): SessionOption[] | undefined {
    if (controls === undefined || controls.modes.length === 0 ||
      !controls.options.some((c: ConfigControl) => c.category === ComposerControls.permissionCategory && c.type !== 'boolean')) {
      return undefined;
    }
    return controls.modes.slice(1);
  }

  /** The working mode in force (the pill), undefined at rest or without the split */
  static workingMode(controls: SessionControls | undefined): SessionOption | undefined {
    return ComposerControls.workingModes(controls)?.find((m: SessionOption) => m.id === controls?.modeId);
  }

  /**
   * composerControls.ts `sidekickClis`: the select's models by the CLI each runs in, which the host's select
   * (host_sidekick.rs) puts in `group`, the session's own CLI first. None and options without a CLI (the built-in
   * agent's own select) stay out, so fewer than two CLIs leave none to choose between
   */
  static sidekickClis(options: SessionOption[]): SidekickCli[] {
    const out: SidekickCli[] = [];
    for (const o of options) {
      const g = o.group;
      if (o.id === ComposerControls.noSidekick || g === undefined) {
        continue;
      }
      const cli = out.find((c: SidekickCli) => c.id === g.id);
      if (cli !== undefined) {
        cli.options.push(o);
      } else {
        const added: SidekickCli = { id: g.id, name: g.name, options: [o] };
        out.push(added);
      }
    }
    return out;
  }

  /**
   * composerControls.ts `sidekickChannel`: the channel a sidekick option comes through, its source; on the built-in
   * agent's own select (no CLI in `group`) the provider it puts in `description`. The host's select keeps the CLI's
   * name there, which is no channel
   */
  static sidekickChannel(o: SessionOption): string | undefined {
    if (o.source !== undefined) {
      return o.source.name;
    }
    return o.group === undefined ? o.description : undefined;
  }

  /**
   * composerControls.ts `sidekickFamilies`: group sidekick options into the same ModelFamily shape the lead's list
   * uses (collapsing embedded effort / Fast / 1M variants such as Factory's "Opus 5.5 Fast Mode" or Devin's "SWE-2 High Fast").
   */
  static sidekickFamilies(options: SessionOption[], cliId?: string): ModelFamily[] {
    const real = options.filter((o: SessionOption) => o.id !== ComposerControls.noSidekick);
    const normalized: SessionOption[] = [];
    for (const o of real) {
      if (cliId !== undefined) {
        const copy: SessionOption = { id: o.id, name: o.name, source: o.source, kind: o.kind };
        normalized.push(copy);
      } else if (o.source === undefined && o.group === undefined && o.description !== undefined && o.description.length > 0) {
        const copy: SessionOption = {
          id: o.id, name: o.name, source: { id: o.description, name: o.description, kind: 'custom' }, kind: o.kind
        };
        normalized.push(copy);
      } else {
        normalized.push(o);
      }
    }
    const families = ModelCatalog.group(normalized);
    if (cliId === undefined) {
      return families;
    }
    return families.map((f: ModelFamily) => {
      const copy: ModelFamily = {
        key: `${cliId}\0${f.key}`, name: f.name, brand: f.brand, source: f.source,
        sourceKind: f.sourceKind, variants: f.variants, efforts: f.efforts, hasFast: f.hasFast,
        hasUltraFast: f.hasUltraFast, hasLong: f.hasLong, hasPriority: f.hasPriority, deprecated: f.deprecated, fusion: f.fusion
      };
      return copy;
    });
  }

  /** Resolve the currently picked sidekick's family and variant across either a host-sidekick CLI list or a native select */
  static findSidekickFamily(options: SessionOption[], value: string | undefined): PickedSidekick | undefined {
    if (value === undefined || value.length === 0 || value === ComposerControls.noSidekick) {
      return undefined;
    }
    const clis = ComposerControls.sidekickClis(options);
    if (clis.length > 0) {
      for (const cli of clis) {
        const f = ComposerControls.sidekickFamilies(cli.options, cli.id)
          .find((fam: ModelFamily) => fam.variants.some((v: ModelVariant) => v.id === value));
        if (f !== undefined) {
          const v = f.variants.find((item: ModelVariant) => item.id === value);
          if (v !== undefined) {
            const hit: PickedSidekick = { family: f, variant: v, cli: cli };
            return hit;
          }
        }
      }
      return undefined;
    }
    const f = ComposerControls.sidekickFamilies(options)
      .find((fam: ModelFamily) => fam.variants.some((v: ModelVariant) => v.id === value));
    const v = f?.variants.find((item: ModelVariant) => item.id === value);
    if (f === undefined || v === undefined) {
      return undefined;
    }
    const hit: PickedSidekick = { family: f, variant: v };
    return hit;
  }

  /**
   * Families filed under their channel in first-seen order, those without one first unlabelled; undefined with fewer than
   * two channels, where the list stays flat (ModelPicker.tsx `bySource`)
   */
  static byChannelFamilies(families: ModelFamily[]): FamilyChannelGroup[] | undefined {
    const groups: FamilyChannelGroup[] = [];
    for (const f of families) {
      const channel = f.source !== undefined && !f.variants.some((v: ModelVariant) => v.id === f.source) ? f.source : '';
      const group = groups.find((g: FamilyChannelGroup) => g.channel === channel);
      if (group !== undefined) {
        group.families.push(f);
      } else {
        const added: FamilyChannelGroup = { channel: channel, families: [f] };
        groups.push(added);
      }
    }
    if (groups.filter((g: FamilyChannelGroup) => g.channel.length > 0).length < 2) {
      return undefined;
    }
    return groups.filter((g: FamilyChannelGroup) => g.channel.length === 0)
      .concat(groups.filter((g: FamilyChannelGroup) => g.channel.length > 0));
  }

  /**
   * Rows filed under their channel in first-seen order, those without one first unlabelled; undefined with fewer than
   * two channels, where the list stays flat (ModelPicker.tsx `bySource`)
   */
  static byChannel(options: SessionOption[]): ChannelGroup[] | undefined {
    const groups: ChannelGroup[] = [];
    for (const o of options) {
      const channel = ComposerControls.sidekickChannel(o) ?? '';
      const group = groups.find((g: ChannelGroup) => g.channel === channel);
      if (group !== undefined) {
        group.options.push(o);
      } else {
        const added: ChannelGroup = { channel: channel, options: [o] };
        groups.push(added);
      }
    }
    if (groups.filter((g: ChannelGroup) => g.channel.length > 0).length < 2) {
      return undefined;
    }
    return groups.filter((g: ChannelGroup) => g.channel.length === 0).concat(groups.filter((g: ChannelGroup) => g.channel.length > 0));
  }

  private static compact(value: string): string {
    return value.toLowerCase().replace(/reasoning|thinking|effort|level/g, '').replace(/[\s_-]/g, '');
  }

  /** Low / Medium / High / XHigh / Max / Persistent / Ultra; the wire ids stay */
  static effortLabel(option: SessionOption): string {
    const canonical = (value: string): string | undefined => {
      const key = ComposerControls.compact(value);
      return key === 'extrahigh' ? 'XHigh' : EFFORT_LABELS.find((l: string) => l.toLowerCase() === key);
    };
    return canonical(option.id) ?? canonical(option.name) ?? option.name;
  }

  static isReasoning(c: ConfigControl): boolean {
    return c.category === 'thought_level' ||
      (c.category === undefined && /^(reasoning_effort|thought_level|thinking|thinking_level)$/.test(c.id));
  }

  /** Kimi folds thinking on / off into the effort select */
  private static toggleSide(o: SessionOption): string | undefined {
    const id = ComposerControls.compact(o.id);
    const key = id.length === 0 ? ComposerControls.compact(o.name) : id;
    return key === 'on' || key === 'off' ? key : undefined;
  }

  /** Kimi keeps the previous model's leftover value: drop the stranger, keep the native set */
  private static nativeThoughtOptions(options: SessionOption[]): SessionOption[] {
    const toggles = options.filter((o: SessionOption) => ComposerControls.toggleSide(o) !== undefined);
    const efforts = options.filter((o: SessionOption) => ComposerControls.toggleSide(o) === undefined);
    const ons = toggles.filter((o: SessionOption) => ComposerControls.toggleSide(o) === 'on');
    if (toggles.some((o: SessionOption) => ComposerControls.toggleSide(o) === 'off')) {
      return options;
    }
    if (ons.length > 0 && efforts.length > 1) {
      return efforts;
    }
    if (ons.length > 0 && efforts.length === 1) {
      return ons;
    }
    return options;
  }

  static presentReasoning(c: ConfigControl): Reasoning {
    const native = ComposerControls.nativeThoughtOptions(c.options);
    const plain = native.filter((o: SessionOption) => ComposerControls.toggleSide(o) === undefined);
    const rank = (name: string): number => {
      const at = EFFORT_LABELS.indexOf(name);
      return at >= 0 ? at : EFFORT_LABELS.length;
    };
    const labelled: SessionOption[] = plain.map((o: SessionOption) => {
      const out: SessionOption = { id: o.id, name: ComposerControls.effortLabel(o) };
      return out;
    });
    const efforts = labelled.map((o: SessionOption, i: number) => i).sort((a: number, b: number): number => {
      const d = rank(labelled[a].name) - rank(labelled[b].name);
      return d !== 0 ? d : a - b;
    }).map((i: number) => labelled[i]);
    const offId = native.find((o: SessionOption) => ComposerControls.toggleSide(o) === 'off')?.id;
    const onId = native.find((o: SessionOption) => ComposerControls.toggleSide(o) === 'on')?.id;
    const value = native.some((o: SessionOption) => o.id === c.value) ? c.value
      : plain.find((o: SessionOption) => o.id === 'high')?.id ?? plain[0]?.id ?? onId ?? native[0]?.id;
    const out: Reasoning = { efforts: efforts, offId: offId, onId: onId, value: value, off: offId !== undefined && value === offId };
    return out;
  }

  static reasoningVisible(c: ConfigControl): boolean {
    const p = ComposerControls.presentReasoning(c);
    return p.efforts.length > 1 || p.offId !== undefined;
  }

  static speedTier(id: string | undefined): SpeedTier | undefined {
    switch (id) {
      case 'standard': case 'default': case 'off': return SpeedTier.Standard;
      case 'fast': case 'priority': return SpeedTier.Fast;
      case 'ultrafast': return SpeedTier.UltraFast;
      default: return undefined;
    }
  }

  static fastKind(c: ConfigControl): FastControlKind | undefined {
    if (c.type === 'boolean') {
      const fast = c.category === ComposerControls.sidekickFastCategory || /(^|[\s_-])fast($|[\s_-])/i.test(c.id) || /^fast( mode)?$/i.test(c.name);
      return fast ? FastControlKind.Toggle : undefined;
    }
    const tiers = c.options.map((o: SessionOption) => ComposerControls.speedTier(o.id));
    if (tiers.includes(undefined) || !tiers.includes(SpeedTier.Standard) || !tiers.some(t => t !== SpeedTier.Standard)) {
      return undefined;
    }
    return tiers.length === 2 && !tiers.includes(SpeedTier.UltraFast) ? FastControlKind.Toggle : FastControlKind.Tiers;
  }

  static speedTierOf(c: ConfigControl): SpeedTier {
    if (c.type === 'boolean') {
      return c.value === 'true' ? SpeedTier.Fast : SpeedTier.Standard;
    }
    const direct = ComposerControls.speedTier(c.value);
    if (direct !== undefined) {
      return direct;
    }
    const name = c.options.find((o: SessionOption) => o.id === c.value)?.name;
    if (name === SpeedTier.UltraFast) {
      return SpeedTier.UltraFast;
    }
    if (name === SpeedTier.Fast) {
      return SpeedTier.Fast;
    }
    return SpeedTier.Standard;
  }

  static fastOn(c: ConfigControl): boolean {
    return ComposerControls.speedTierOf(c) !== SpeedTier.Standard;
  }

  static fastValue(c: ConfigControl, on: boolean): string {
    if (c.type === 'boolean') {
      return `${on}`;
    }
    return c.options.find((o: SessionOption) => (ComposerControls.speedTier(o.id) !== SpeedTier.Standard) === on)?.id ??
      (on ? 'fast' : 'standard');
  }

  static split(options: ConfigControl[]): ControlSplit {
    const s: ControlSplit = {
      models: [], reasoning: [], modelConfig: [], collaboration: [], permission: [], agent: [], sidekick: [], sidekickEffort: [],
      sidekickFast: []
    };
    for (const c of options) {
      const plain = c.type !== 'boolean';
      if (ComposerControls.isReasoning(c)) {
        s.reasoning.push(c);
      } else if (c.category === 'collaboration_mode' && plain) {
        s.collaboration.push(c);
      } else if (c.category === ComposerControls.permissionCategory && plain) {
        s.permission.push(c);
      } else if (plain && (c.category === 'agent' || (c.category === undefined && c.id === 'agent'))) {
        s.agent.push(c);
      } else if (c.category === ComposerControls.sidekickCategory && plain) {
        s.sidekick.push(c);
      } else if (c.category === ComposerControls.sidekickEffortCategory && plain) {
        s.sidekickEffort.push(c);
      } else if (c.category === ComposerControls.sidekickFastCategory) {
        s.sidekickFast.push(c);
      } else if (c.category === 'model_config' || c.category === 'speed') {
        s.modelConfig.push(c);
      } else if (plain && (c.category === 'model' ||
        (c.category === undefined && (c.id === 'model' || ModelCatalog.group(c.options).length < c.options.length)))) {
        s.models.push(c);
      }
    }
    return s;
  }
}

/** One switch whatever its source (an embedded Fast variant, a Fusion pair, a native control, Thinking) */
export class Toggle {
  on: boolean;
  disabled: boolean;
  set: (on: boolean) => void;

  constructor(on: boolean, disabled: boolean, set: (on: boolean) => void) {
    this.on = on;
    this.disabled = disabled;
    this.set = set;
  }
}

export interface EffortLevel {
  id: string;
  name: string;
}

/** The reasoning levels on offer, Fast beside them, and the Thinking switch where thinking can be turned off */
export class Effort {
  levels: EffortLevel[];
  value: string;
  pick: (id: string) => void;
  fast: Toggle | undefined;
  thinking: Toggle | undefined;

  constructor(levels: EffortLevel[], value: string, pick: (id: string) => void, fast: Toggle | undefined,
    thinking: Toggle | undefined) {
    this.levels = levels;
    this.value = value;
    this.pick = pick;
    this.fast = fast;
    this.thinking = thinking;
  }
}
