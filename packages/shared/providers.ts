// Model sources of the built-in agent (`acpira agent`): `<ACPIRA_HOME>/providers.json`, mirror of
// rust/crates/acpira-shared/src/providers.rs. The host writes the file and keeps each source's API key in secrets.json;
// the settings page only ever sees `hasKey`. Unknown fields survive a rewrite, so an entry sent back carries them along

export const PROVIDERS_FILE = 'providers.json';

// `openai-chat` (OpenAI Chat Completions and compatibles) | `anthropic` (Messages); anything else is listed but not used
export type ApiFormat = 'openai-chat' | 'openai-responses' | 'anthropic';

// Whether a model reasons: auto leaves the provider's default, on / off send the family's switch
export type Thinking = 'auto' | 'on' | 'off';

export interface Sampling {
  temperature?: number;
  topP?: number;
  topK?: number;
}

export interface ProviderModel {
  // The id the API takes
  id: string;
  name?: string;
  enabled: boolean;
  // Context window / output limit in tokens
  context?: number;
  output?: number;
  // `text` always, `image` when the model takes images
  input: string[];
  thinking: Thinking;
  // Reasoning levels offered as the effort select (empty = no select)
  efforts: string[];
  // Only an edit to the scale itself overrides automatic matching, including an explicit empty scale.
  effortsManual?: boolean;
  // The prompt / request family pinned for this model; null matches automatically
  family?: string | null;
  // Whether sessions offer the Fast switch (the provider's premium speed tier); absent decides from the endpoint's
  // model list (`fastListed`) and the API format and model id (llm/fast.rs), true / false override that
  fast?: boolean | null;
  // Whether the endpoint's model list advertised a fast tier (`service_tiers`); consulted while `fast` is absent
  fastListed?: boolean | null;
  // Whether sessions also offer the Ultra Fast tier (`service_tier: "ultrafast"`); absent decides from
  // `ultrafastListed` and the known list (llm/fast.rs)
  ultrafast?: boolean | null;
  // Whether the endpoint's model list advertised an `ultrafast` tier (`service_tiers`); consulted while `ultrafast` is absent
  ultrafastListed?: boolean | null;
  sampling: Sampling;
  // Tool-call rounds per turn before the agent pauses; null = no cap
  maxSteps?: number | null;
  // Field names whose values were guessed rather than reported by the endpoint
  estimated: string[];
  [extra: string]: unknown;
}

export interface Provider {
  // Unique, no `/` (model picks are `<provider id>/<model id>`); empty on a new entry, the host makes one from the name
  id: string;
  name: string;
  // `custom`, or `ollama` / `lmstudio` for a local server found on this machine (takes no key); older files may name a
  // vendor (`deepseek`, …), still read as a family hint
  preset: string;
  format: ApiFormat | (string & {});
  // The API root, or the full endpoint when fullUrl is on
  baseUrl: string;
  fullUrl: boolean;
  enabled: boolean;
  headers?: Record<string, string>;
  models: ProviderModel[];
  // The provider's own logo (SVG path data on a 24 x 24 box, checked by mark_paths): drawn when the model's wire id
  // carries this source's prefix. An invalid mark is dropped before it reaches the page
  mark?: string[];
  [extra: string]: unknown;
}

export interface ProviderView extends Provider {
  hasKey: boolean;
}

// `error` when providers.json exists but cannot be read (the host then leaves it alone)
export type DecisionSlot = 'primary' | 'fallback';
export type DecisionProtocol = 'systemone' | 'gemini-decisions';
export interface DecisionOption { provider: string; protocol: DecisionProtocol; id: string; name?: string }
export type DecisionEndpoint = { protocol: DecisionProtocol; model: string } & (
  { via: string; baseUrl?: never } | { via?: never; baseUrl: string }
);
export interface SkillRoutingConfig { enabled: boolean; threshold: number; maxSkills: number; disabledSkills: string[] }
export interface DecisionModelConfig {
  enabled: boolean; allowHooks?: boolean; primary?: DecisionEndpoint | null; fallback?: DecisionEndpoint | null; skillRouting?: SkillRoutingConfig | null;
}

export interface ProvidersView {
  decisionModel?: DecisionModelConfig;
  // An empty list still identifies an engine that understands decision settings.
  decisionKeys?: string[];
  providers: ProviderView[];
  error?: string;
  // The families a model can be pinned to (llm/family.rs), the generic one first
  families: string[];
  // The approval level a new session starts on when no pick of the user's is remembered; absent reads as 'ask'
  approval?: string;
  // Raw mode is offered in the mode picker
  rawMode?: boolean;
  // New sessions keep temp files in the system's temp folder instead of a scratch folder (absent: on)
  scratchFolderOff?: boolean;
  // Where new sessions keep temp files (`SCRATCH_PLACES`); absent from an engine that still puts them in the project
  scratchPlace?: string;
  // The model for quick side jobs such as naming a session (`<provider id>/<model id>`), or FAST_MODEL_OFF; absent picks
  // one (`fastModelAuto`)
  fastModel?: string;
  // The model the automatic pick lands on now: the cheapest catalogued model of a source with a key, else the first one
  fastModelAuto?: string;
  // The websearch backend as the file holds it; absent reads as 'default'
  webSearch?: string;
  // The model source DeepSeek-shaped search goes through (a gateway serving /v1/tools/search); absent is DeepSeek's API
  webSearchVia?: string;
  // The search backends with a stored key (never the key itself)
  webKeys?: string[];
  // The compaction strategy as the file holds it; absent reads as 'summary'
  compaction?: string;
  // The system prompt of the agent's Raw mode; absent sends none
  rawSystemPrompt?: string;
}

// `fastModel`'s value that turns the side jobs' model off (`FAST_MODEL_OFF` in acpira-shared/src/providers.rs)
export const FAST_MODEL_OFF = 'off';

// How the built-in agent compacts its history (`COMPACTION_STRATEGIES` in acpira-shared/src/providers.rs), the default
// first: a model-written summary, or chunks of the finished turns (no model call)
export const COMPACTION_STRATEGIES = ['summary', 'chunk'] as const;
export type CompactionStrategy = typeof COMPACTION_STRATEGIES[number];

// The view's strategy, unknown or absent values reading as the default
export function compactionOf(view?: ProvidersView): CompactionStrategy {
  return COMPACTION_STRATEGIES.find(c => c === view?.compaction) ?? COMPACTION_STRATEGIES[0];
}

// Where the built-in agent's sessions keep temp files (`SCRATCH_PLACES` in acpira-shared/src/providers.rs), the default
// first: a folder per project under Acpira's data folder, the project's `.acpira/tmp`, or the system's temp folder
export const SCRATCH_PLACES = ['data', 'project', 'off'] as const;
export type ScratchPlace = typeof SCRATCH_PLACES[number];

// The view's place; an engine without `scratchPlace` keeps them in the project unless switched off
export function scratchPlaceOf(view?: ProvidersView): ScratchPlace {
  return SCRATCH_PLACES.find(p => p === view?.scratchPlace) ?? (view?.scratchFolderOff ? 'off' : 'project');
}

// The built-in agent's search backends (`WEB_SEARCH_BACKENDS` in acpira-shared/src/providers.rs), the default first:
// the free hosted endpoints, Jina Search with the user's key, or DeepSeek's Search API (its own or through a model
// source); a keyed pick has the other keyed backend and the free ones behind it
export const WEB_SEARCH_BACKENDS = ['default', 'jina', 'deepseek'] as const;
export type WebSearchBackend = typeof WEB_SEARCH_BACKENDS[number];

// The view's backend, unknown or absent values reading as the default
export function webSearchOf(view?: ProvidersView): WebSearchBackend {
  return WEB_SEARCH_BACKENDS.find(b => b === view?.webSearch) ?? WEB_SEARCH_BACKENDS[0];
}

// How much the built-in agent runs without a permission card (`APPROVAL_LEVELS` in acpira-shared/src/providers.rs),
// the default first. The session's `approval` select; `ProvidersView.approval` is only where a new session starts
export const APPROVAL_LEVELS = ['ask', 'auto-edit', 'full'] as const;
export type ApprovalLevel = typeof APPROVAL_LEVELS[number];

// The formats the agent speaks (`ApiFormat::parse`; an empty format reads as openai-chat)
const KNOWN_FORMATS = new Set(['', 'openai-chat', 'openai-responses', 'anthropic']);

// Every model the agent can call, in file order, as `ProvidersFile::usable` picks them: enabled source with a known
// format, enabled model
export function usableModels(view?: ProvidersView): { pick: string; provider: ProviderView; model: ProviderModel }[] {
  return (view?.providers ?? [])
    .filter(p => p.enabled && KNOWN_FORMATS.has(p.format))
    .flatMap(p => p.models.filter(m => m.enabled).map(m => ({ pick: `${p.id}/${m.id}`, provider: p, model: m })));
}

// A network question from the settings page; none changes providers.json. key: typed into the form and not saved yet;
// absent uses the stored key of the source with this id
export type ProviderProbe =
  | { kind: 'decisionTest' }
  | { kind: 'decisionModels' }
  | { kind: 'models'; provider: Provider; key?: string }
  | { kind: 'check'; provider: Provider; key?: string }
  // One tiny real call: spends a few tokens
  | { kind: 'test'; provider: Provider; model: ProviderModel; key?: string }
  | { kind: 'local' };

export type ProbeOutcome =
  | { kind: 'decisionModels'; models: DecisionOption[] }
  | { kind: 'models'; models: ProviderModel[] }
  | { kind: 'check'; count: number }
  | { kind: 'test'; ms: number; text: string }
  | { kind: 'local'; servers: LocalSource[] }
  | { kind: 'failed'; error: string };

// A model server running on this machine, ready to save as a source
export interface LocalSource {
  preset: string;
  name: string;
  baseUrl: string;
  models: ProviderModel[];
}

// key: absent keeps the stored key, empty removes it
export type ProviderAction =
  | { kind: 'decisionModel'; config: DecisionModelConfig; keys?: Partial<Record<DecisionSlot, string>> }
  | { kind: 'save'; provider: Provider; key?: string }
  | { kind: 'delete'; id: string }
  | { kind: 'approval'; level: ApprovalLevel }
  | { kind: 'rawMode'; on: boolean }
  | { kind: 'scratchFolder'; on: boolean }
  | { kind: 'scratchPlace'; place: ScratchPlace }
  // pick: a usable `<provider id>/<model id>` or FAST_MODEL_OFF; absent picks one automatically
  | { kind: 'fastModel'; pick?: string }
  // key: that backend's; absent keeps the stored key, empty removes it. via: the model source DeepSeek-shaped search goes
  // through; absent keeps it, empty goes back to DeepSeek's own API
  | { kind: 'webSearch'; backend: WebSearchBackend; key?: string; via?: string }
  | { kind: 'compaction'; strategy: CompactionStrategy }
  // text: absent or blank removes it
  | { kind: 'rawSystemPrompt'; text?: string };

// A model entry with the file's defaults, for a hand-typed id
export function newModel(id: string): ProviderModel {
  return { id, enabled: true, input: ['text'], thinking: 'auto', efforts: [], sampling: {}, estimated: [] };
}

// Move one model id to another index of the list (no-op when absent or already there)
export function moveModel(models: ProviderModel[], id: string, to: number): ProviderModel[] {
  const from = models.findIndex(m => m.id === id);
  if (from < 0) return models;
  const clamped = Math.max(0, Math.min(models.length - 1, to));
  if (from === clamped) return models;
  const next = [...models];
  const [picked] = next.splice(from, 1);
  next.splice(clamped, 0, picked!);
  return next;
}

// Arrange models in the given id order; any models not listed follow in their existing order
export function orderModels(models: ProviderModel[], ids: readonly string[]): ProviderModel[] {
  const byId = new Map(models.map(m => [m.id, m]));
  const seen = new Set<string>();
  const ordered: ProviderModel[] = [];
  for (const id of ids) {
    const m = byId.get(id);
    if (m && !seen.has(id)) { seen.add(id); ordered.push(m); }
  }
  for (const m of models) if (!seen.has(m.id)) ordered.push(m);
  return ordered;
}

// Saving an unrelated field used to freeze a guessed scale as if the levels had been picked by hand.
export function editedEfforts(model: ProviderModel, thinking: Thinking, levels: string[]) {
  if (thinking === 'off') return { efforts: [], effortsManual: undefined, estimated: [] };
  const changed = levels.length !== model.efforts.length || levels.some((level, i) => level !== model.efforts[i]);
  const effortsManual = changed || model.effortsManual;
  return { efforts: levels, effortsManual, estimated: effortsManual ? [] : model.estimated.filter(field => field === 'efforts') };
}

// Refresh listed fast tiers and replace guessed effort levels / input modalities with what the endpoint confirms.
// Saved / manual values and thinking-off stay intact; undefined when nothing moved.
export function syncListedModels(models: ProviderModel[], listed?: ProviderModel[]): ProviderModel[] | undefined {
  if (!listed?.length || !models.length) return undefined;
  const byId = new Map(listed.map(m => [m.id, m]));
  let changed = false;
  const next = models.map(m => {
    const fresh = byId.get(m.id);
    if (!fresh) return m;
    const fastListed = fresh.fastListed ?? undefined;
    const efforts = !m.effortsManual && m.thinking !== 'off' && m.estimated.includes('efforts')
      && fresh.efforts.length > 0 && !fresh.estimated.includes('efforts');
    const input = m.estimated.includes('input') && !fresh.estimated.includes('input');
    if ((m.fastListed ?? undefined) === fastListed && !efforts && !input) return m;
    changed = true;
    const copy = { ...m };
    if (fastListed === undefined) delete copy.fastListed;
    else copy.fastListed = fastListed;
    const confirmed = new Set<string>();
    if (efforts) {
      copy.efforts = [...fresh.efforts];
      confirmed.add('efforts');
    }
    if (input) {
      copy.input = [...fresh.input];
      confirmed.add('input');
    }
    if (confirmed.size) {
      copy.estimated = m.estimated.filter(field => !confirmed.has(field));
    }
    return copy;
  });
  return changed ? next : undefined;
}

// A provider's logo on the wire: its id and its SVG path data, sent as a resident push (HostMsg::ProviderMarks)
// so the chat surface sees it without opening Settings
export interface ProviderMark {
  id: string;
  mark: string[];
}

// The built-in agent's id in the registry (`SELF_AGENT_ID` in rust/crates/acpira-host/src/acp/agents/registry.rs)
export const BUILTIN_AGENT_ID = 'acpira';
