import { useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { ArrowLeft, ChevronRight, FileText, Folder, Image as ImageIcon, LoaderCircle, MessageSquareText, Sparkles, SquareDashedMousePointer, TextSelect, Users } from 'lucide-react';
import type { PluginMentionItem, PluginMentionSource } from '@acpira/shared/plugins';
import type { FileHit } from '@acpira/shared/protocol';
import type { Draft } from '@acpira/shared/transcript';
import { imageMimeOf } from '@acpira/shared/attachments';
import { sessionIdOfLink } from '@acpira/shared/sessionLinks';
import { getLocale, t } from '../i18n';
import { ROW_ICONS } from '../plugins/WorkspaceRows';
import { AgentMark } from './AgentMark';
import { CompletionList, type CompletionDismissReason } from './Completion';
import { isFolderUri } from './drafts';
import { draftIdentity, draftPreview, draftSubtitle, refLabel } from './inlineRefs';
import { personaHits, personaOfHit, type MentionPersona } from './personaHits';
import { SIGIL_LEAD } from './slashCommands';

export { PERSONA_SCHEME, personaHits, personaOfHit, type MentionPersona } from './personaHits';

// What leads a summonable entry: its CLI's mark, or for a group the people glyph
export function SummonMark({ persona, className }: { persona: MentionPersona; className: string }) {
  return persona.group
    ? <Users className={className} strokeWidth={1.5} aria-hidden />
    : <AgentMark id={persona.agent} name={persona.name} className={className} />;
}

// An @ token under the caret: where it starts in the text and what has been typed after it
export interface MentionSpan {
  start: number;
  query: string;
}

// The @ must sit at the start, after whitespace or after CJK text (`SIGIL_LEAD`), and the query runs up to the caret without
// whitespace; anything else is a plain @ (emails, decorators)
const MENTION_TOKEN = new RegExp(`${SIGIL_LEAD}@([^\\s@]*)$`, 'u');
export function mentionAt(text: string, caret: number): MentionSpan | undefined {
  const m = MENTION_TOKEN.exec(text.slice(0, caret));
  return m ? { start: caret - m[2]!.length - 1, query: m[2]! } : undefined;
}

// Kept exported for QuickOpen.tsx and file-only search callers
export function useMentionHits(query: string | undefined, search: (q: string) => Promise<FileHit[]>, personas?: MentionPersona[]) {
  const local = useMemo(() => query !== undefined && personas ? personaHits(personas, query) : [], [personas, query]);
  const localOnly = query === '' && local.length > 0;
  const fileDelay = local.length ? 300 : 60;
  const [files, setFiles] = useState<{ query: string; list: FileHit[] }>();
  const [index, setIndex] = useState(0);
  useEffect(() => {
    setIndex(0);
    if (query === undefined || localOnly) { setFiles(undefined); return; }
    let live = true;
    const receive = (list: FileHit[]) => { if (live) setFiles({ query, list }); };
    const timer = setTimeout(() => { void search(query).then(receive, () => receive([])); }, fileDelay);
    return () => { live = false; clearTimeout(timer); };
  }, [query, search, localOnly, fileDelay]);

  const answered = !localOnly && files !== undefined && files.query === query;
  const hits = !local.length ? files?.list ?? local : answered ? local.concat(files.list) : local;
  const ready = local.length > 0 || answered;
  const active = index < hits.length ? index : 0;
  const setActive = (i: number) => { if (ready) setIndex(i); };
  const move = (dir: 1 | -1) => { if (hits.length) setActive((active + dir + hits.length) % hits.length); };
  return { hits, ready, active, setActive, move };
}

export type MentionScope =
  | { kind: 'files' }
  | { kind: 'plugin'; source: PluginMentionSource };

export interface ActiveDraftOffer {
  id: string;
  draft: Draft;
  detail?: string;
  onConsume: () => void;
}

export type MentionEntry =
  | { kind: 'staged'; index: number; draft: Draft; label: string; detail?: string; preview?: string }
  | { kind: 'active'; offer: ActiveDraftOffer; label: string; detail?: string; preview?: string }
  | { kind: 'persona'; persona: MentionPersona; hit: FileHit }
  | { kind: 'source'; scope: MentionScope; id: string; label: string; description?: string; icon?: string; badge?: string }
  | { kind: 'file'; hit: FileHit }
  | { kind: 'pluginItem'; source: PluginMentionSource; item: PluginMentionItem };

export function scopeKey(scope: MentionScope | undefined): string {
  if (!scope) return '';
  if (scope.kind === 'plugin') return `plugin:${scope.source.plugin}:${scope.source.id}`;
  return scope.kind;
}

// Match `@alias:rest` at root level to jump straight into a built-in or plugin scope
export function matchScopeAlias(
  query: string,
  pluginSources: readonly PluginMentionSource[],
): { scope: MentionScope; rest: string } | undefined {
  const sep = query.indexOf(':');
  if (sep <= 0) return undefined;
  const prefix = query.slice(0, sep).toLowerCase();
  const rest = query.slice(sep + 1);
  if (prefix === 'file' || prefix === 'files') return { scope: { kind: 'files' }, rest };
  for (const source of pluginSources) {
    const names = [source.id, source.label, ...(source.aliases ?? [])].map(s => s.toLowerCase());
    if (names.includes(prefix)) return { scope: { kind: 'plugin', source }, rest };
  }
  return undefined;
}

function matchesQuery(q: string, ...fields: (string | undefined)[]): boolean {
  if (!q) return true;
  return fields.some(f => f && f.toLowerCase().includes(q));
}

function matchesSource(q: string, s: { label: string; id: string; description?: string; badge?: string; aliases?: readonly string[] }): boolean {
  if (!q) return true;
  return matchesQuery(q, s.label, s.id, s.description, s.badge, ...(s.aliases ?? []));
}

export function normalizePluginItems(raw: unknown): PluginMentionItem[] {
  const list = Array.isArray(raw) ? raw : (raw && typeof raw === 'object' && Array.isArray((raw as { items?: unknown }).items) ? (raw as { items: unknown[] }).items : []);
  const out: PluginMentionItem[] = [];
  for (const entry of list.slice(0, 64)) {
    if (!entry || typeof entry !== 'object') continue;
    const obj = entry as Record<string, unknown>;
    if (typeof obj.id !== 'string' || !obj.id.trim() || typeof obj.label !== 'string' || !obj.label.trim()) continue;
    out.push({
      id: obj.id.trim().slice(0, 128),
      label: obj.label.trim().slice(0, 120),
      detail: typeof obj.detail === 'string' && obj.detail.trim() ? obj.detail.trim().slice(0, 160) : undefined,
      preview: typeof obj.preview === 'string' && obj.preview.trim() ? obj.preview.trim().slice(0, 1000) : undefined,
      icon: typeof obj.icon === 'string' && Object.hasOwn(ROW_ICONS, obj.icon) ? obj.icon : undefined,
      draft: obj.draft && typeof obj.draft === 'object' && typeof (obj.draft as { kind?: unknown }).kind === 'string' ? obj.draft as Draft : undefined,
    });
  }
  return out;
}

export interface UseMentionMenuOptions {
  query: string | undefined;
  scope: MentionScope | undefined;
  staged: readonly Draft[];
  activeOffers: readonly ActiveDraftOffer[];
  personas?: MentionPersona[];
  pluginSources: readonly PluginMentionSource[];
  searchFiles: (q: string) => Promise<FileHit[]>;
  searchPlugin?: (source: PluginMentionSource, q: string) => Promise<PluginMentionItem[]>;
}

const EMPTY_PLUGIN_ITEMS: PluginMentionItem[] = [];

export function useMentionMenu(opts: UseMentionMenuOptions) {
  const { query, scope, staged, activeOffers, personas, pluginSources, searchFiles, searchPlugin } = opts;
  const locale = getLocale();
  const q = query?.toLowerCase() ?? '';
  const curScopeKey = scopeKey(scope);

  // Drill-down sources appear only when external plugin mention sources are registered;
  // otherwise workspace files list directly under Staged / Active / Subagents on bare `@`.
  const sources = useMemo<Extract<MentionEntry, { kind: 'source' }>[]>(() => (
    pluginSources.length > 0
      ? [
          { kind: 'source', scope: { kind: 'files' }, id: 'core:files', label: t('mention.sourceFiles'), description: t('mention.sourceFilesDesc') },
          ...pluginSources.map(source => ({
            kind: 'source' as const,
            scope: { kind: 'plugin' as const, source },
            id: `plugin:${source.plugin}:${source.id}`,
            label: source.label,
            description: source.description,
            icon: source.icon,
            badge: source.pluginName ?? source.plugin,
          })),
        ]
      : []
  ), [pluginSources, locale]);

  // Synchronous local entries (staged tray items, active editor/tool selections, personas, sources, cached plugin items)
  const local = useMemo<MentionEntry[]>(() => {
    if (query === undefined) return [];
    if (scope?.kind === 'files') return [];
    if (scope?.kind === 'plugin') {
      return (scope.source.items ?? [])
        .filter(item => matchesQuery(q, item.label, item.detail, item.id))
        .map(item => ({ kind: 'pluginItem', source: scope.source, item }));
    }

    // Root level
    const out: MentionEntry[] = [];
    const stagedIds = new Set<string>();
    let unnamedImageCount = 0;
    staged.forEach((draft, index) => {
      stagedIds.add(draftIdentity(draft));
      const label = draft.kind === 'image' && !draft.name
        ? `${t('common.image')} ${++unnamedImageCount}`
        : refLabel(draft, staged);
      const detail = draftSubtitle(draft);
      if (matchesQuery(q, label, detail)) {
        out.push({ kind: 'staged', index, draft, label, detail, preview: draftPreview(draft) });
      }
    });
    for (const offer of activeOffers) {
      if (stagedIds.has(draftIdentity(offer.draft))) continue;
      const label = refLabel(offer.draft);
      const detail = offer.detail ?? draftSubtitle(offer.draft);
      if (matchesQuery(q, label, detail)) {
        out.push({ kind: 'active', offer, label, detail, preview: draftPreview(offer.draft) });
      }
    }
    if (personas?.length) {
      for (const hit of personaHits(personas, query)) {
        const persona = personaOfHit(hit, personas);
        if (persona) out.push({ kind: 'persona', persona, hit });
      }
    }
    for (const s of sources) {
      const aliases = s.scope.kind === 'plugin' ? s.scope.source.aliases : ['file', 'files'];
      if (matchesSource(q, { label: s.label, id: s.id, description: s.description, badge: s.badge, aliases })) {
        out.push(s);
      }
    }
    if (q) {
      // Root query also surfaces cached plugin items immediately (zero RPC latency)
      for (const source of pluginSources) {
        for (const item of source.items ?? []) {
          if (matchesQuery(q, item.label, item.detail, item.id)) {
            out.push({ kind: 'pluginItem', source, item });
          }
        }
      }
    }
    return out;
  }, [query, q, scope, staged, activeOffers, personas, sources, pluginSources, locale]);

  // Workspace file search runs in `files` scope, on any non-empty root query, or on bare `@` when no plugin sources exist
  const bareWithFiles = query === '' && !scope && pluginSources.length === 0;
  const needFiles = query !== undefined && (scope?.kind === 'files' || (!scope && (query.length > 0 || bareWithFiles)));
  const fileDelay = !scope && local.length > 0 ? 180 : 60;
  const [filesState, setFilesState] = useState<{ key: string; list: FileHit[] }>();
  const fileReqKey = needFiles ? `${curScopeKey}\n${query}` : undefined;

  useEffect(() => {
    if (!fileReqKey || query === undefined) { setFilesState(undefined); return; }
    let live = true;
    const receive = (list: FileHit[]) => { if (live) setFilesState({ key: fileReqKey, list }); };
    const timer = setTimeout(() => { void searchFiles(query).then(receive, () => receive([])); }, fileDelay);
    return () => { live = false; clearTimeout(timer); };
  }, [fileReqKey, query, searchFiles, fileDelay]);

  // Async plugin search when drilled into a plugin source declaring `searchMethod`
  const pluginSearchSource = scope?.kind === 'plugin' && scope.source.searchMethod && searchPlugin ? scope.source : undefined;
  const pluginReqKey = query !== undefined && pluginSearchSource ? `${curScopeKey}\n${query}` : undefined;
  const [pluginState, setPluginState] = useState<{ key: string; list: PluginMentionItem[] }>();
  const pluginSeq = useRef(0);

  useEffect(() => {
    if (!pluginReqKey || !pluginSearchSource || query === undefined || !searchPlugin) {
      setPluginState(undefined);
      return;
    }
    const seq = ++pluginSeq.current;
    let live = true;
    const timer = setTimeout(() => {
      void searchPlugin(pluginSearchSource, query).then(
        list => { if (live && pluginSeq.current === seq) setPluginState({ key: pluginReqKey, list }); },
        () => { if (live && pluginSeq.current === seq) setPluginState({ key: pluginReqKey, list: EMPTY_PLUGIN_ITEMS }); },
      );
    }, query ? 150 : 0);
    return () => { live = false; clearTimeout(timer); };
  }, [pluginReqKey, pluginSearchSource, query, searchPlugin]);

  // Assemble combined ordered entries
  const filesAnswered = !fileReqKey || filesState?.key === fileReqKey;
  const pluginAnswered = !pluginReqKey || pluginState?.key === pluginReqKey;
  const entries = useMemo<MentionEntry[]>(() => {
    if (query === undefined) return [];
    if (scope?.kind === 'plugin' && pluginSearchSource) {
      const live = pluginState && pluginState.key === pluginReqKey ? pluginState.list : undefined;
      if (!live) return local;
      // Live plugin search results take precedence, falling back to local cached items not already returned
      const seen = new Set(live.map(i => i.id));
      const merged: MentionEntry[] = live.map(item => ({ kind: 'pluginItem', source: scope.source, item }));
      for (const entry of local) {
        if (entry.kind === 'pluginItem' && !seen.has(entry.item.id)) merged.push(entry);
      }
      return merged;
    }
    const fileList = needFiles && filesState && filesState.key === fileReqKey ? filesState.list : [];
    if (!fileList.length) return local;
    return local.concat(fileList.map(hit => ({ kind: 'file', hit })));
  }, [query, scope, pluginSearchSource, pluginState, pluginReqKey, local, needFiles, filesState, fileReqKey]);

  const loading = (!!fileReqKey && !filesAnswered) || (!!pluginReqKey && !pluginAnswered);
  const ready = entries.length > 0 || !loading;

  const [index, setIndex] = useState(0);
  useEffect(() => { setIndex(0); }, [query, curScopeKey]);
  const active = index < entries.length ? index : 0;
  const setActive = (i: number) => { if (ready) setIndex(i); };
  const move = (dir: 1 | -1) => { if (entries.length) setActive((active + dir + entries.length) % entries.length); };

  return { entries, active, setActive, move, ready, loading };
}

function DraftLeadIcon({ draft }: { draft: Draft }) {
  if (draft.kind === 'image' && draft.data) {
    return <img src={`data:${draft.mimeType};base64,${draft.data}`} alt="" className="size-icon-ctl shrink-0 rounded-xs object-cover" />;
  }
  if (draft.kind === 'selection') return <TextSelect className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (draft.kind === 'quote') return <MessageSquareText className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (draft.kind === 'image') return <ImageIcon className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (draft.kind === 'text' && draft.context) return <SquareDashedMousePointer className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (draft.kind === 'file' && isFolderUri(draft.uri)) return <Folder className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  if (draft.kind === 'file' && sessionIdOfLink(draft.uri)) return <MessageSquareText className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
  return <FileText className="size-icon shrink-0 text-reference" strokeWidth={1.5} />;
}

function PluginIcon({ name, className }: { name?: string; className: string }) {
  const Icon = (name && ROW_ICONS[name]) || Sparkles;
  return <Icon className={className} strokeWidth={1.5} />;
}

function entryKey(e: MentionEntry): string {
  switch (e.kind) {
    case 'staged': return `staged:${e.index}:${draftIdentity(e.draft)}`;
    case 'active': return `active:${e.offer.id}`;
    case 'persona': return `persona:${e.hit.uri}`;
    case 'source': return `source:${e.id}`;
    case 'file': return `file:${e.hit.uri}`;
    case 'pluginItem': return `plugin:${e.source.plugin}:${e.source.id}:${e.item.id}`;
  }
}

function entrySection(e: MentionEntry, scoped: boolean, hasPluginSources: boolean): string | undefined {
  if (scoped) return undefined;
  switch (e.kind) {
    case 'staged': return t('mention.sectionStaged');
    case 'active': return t('mention.sectionActive');
    case 'persona': return t('mention.sectionPersonas');
    case 'source': return t('mention.sectionSources');
    case 'file': return hasPluginSources ? t('mention.sectionItems') : t('mention.sourceFiles');
    case 'pluginItem': return t('mention.sectionItems');
  }
}

function entryPreview(e: MentionEntry | undefined): string | undefined {
  if (!e) return undefined;
  switch (e.kind) {
    case 'staged': return e.draft.kind === 'image' ? undefined : e.preview;
    case 'active': return e.preview;
    case 'pluginItem': return e.item.preview ?? e.item.detail;
    default: return undefined;
  }
}

function entryImageSrc(e: MentionEntry | undefined): string | undefined {
  if (e?.kind === 'staged' && e.draft.kind === 'image' && e.draft.data) {
    return `data:${e.draft.mimeType};base64,${e.draft.data}`;
  }
  return undefined;
}

function scopeLabel(scope: MentionScope): string {
  if (scope.kind === 'files') return t('mention.sourceFiles');
  return scope.source.pluginName ? `${scope.source.pluginName} › ${scope.source.label}` : scope.source.label;
}

interface MentionListProps {
  anchor: RefObject<HTMLElement | null>;
  ignoreOutside?: RefObject<HTMLElement | null>;
  entries: MentionEntry[];
  scope?: MentionScope;
  hasPluginSources?: boolean;
  active: number;
  empty: boolean;
  loading: boolean;
  onExitScope: () => void;
  onHover: (index: number) => void;
  onPick: (entry: MentionEntry, toTray: boolean) => void;
  onDismiss?: (reason: CompletionDismissReason) => void;
}

// Root -> drill-down `@` mention picker anchored above the composer field.
export function MentionList({ anchor, ignoreOutside, entries, scope, hasPluginSources = false, active, empty, loading, onExitScope, onHover, onPick, onDismiss }: MentionListProps) {
  const placeholder = loading ? t('settings.loading') : empty || scope ? (scope?.kind === 'files' ? t('mention.noFiles') : t('mention.noMatches')) : undefined;
  const activeEntry = entries[active];
  const preview = entryPreview(activeEntry);
  const previewImage = entryImageSrc(activeEntry);
  const canAttachTop = !!activeEntry && (activeEntry.kind === 'file' || activeEntry.kind === 'pluginItem' || activeEntry.kind === 'active');

  const header = scope ? (
    <div className="flex items-center gap-1.5 border-b border-line px-2 py-1.5 text-3 text-fg-2">
      <button
        type="button"
        onMouseDown={e => e.preventDefault()}
        onClick={onExitScope}
        className="inline-flex items-center gap-1 rounded-sm px-1 py-0.5 text-fg-2 transition-colors hover:bg-hover hover:text-fg-1"
      >
        <ArrowLeft className="size-3 shrink-0" strokeWidth={1.75} />
        {scope.kind === 'files' ? <FileText className="size-3 shrink-0 text-fg-3" strokeWidth={1.5} />
          : <PluginIcon name={scope.source.icon} className="size-3 shrink-0 text-reference" />}
        <span className="font-medium text-fg-1">{scopeLabel(scope)}</span>
      </button>
      {loading && <LoaderCircle className="ml-auto size-3 shrink-0 animate-spin live-spin text-fg-3" strokeWidth={1.75} />}
    </div>
  ) : undefined;

  const footer = (preview || previewImage || activeEntry) ? (
    <div className="flex flex-col border-t border-line bg-bg-0/60">
      {previewImage && (
        <div className="flex items-center gap-2 border-b border-line/60 px-2.5 py-1.5">
          <img src={previewImage} alt="" className="max-h-24 max-w-40 rounded-sm object-contain" />
        </div>
      )}
      {preview && (
        <div className="line-clamp-2 border-b border-line/60 px-2.5 py-1.5 text-3 whitespace-pre-wrap break-words text-fg-2">
          {preview}
        </div>
      )}
      <div className="flex items-center gap-2.5 px-2.5 py-1 text-4 text-fg-3 select-none">
        <span>{activeEntry?.kind === 'source' ? t('mention.hintOpen') : t('mention.hintInsert')}</span>
        {canAttachTop && <span>{t('mention.hintAttachTop')}</span>}
        {scope && <span>{t('mention.hintBack')}</span>}
        <span className="ml-auto">{t('mention.hintClose')}</span>
      </div>
    </div>
  ) : undefined;

  return (
    <CompletionList
      anchor={anchor}
      ignoreOutside={ignoreOutside}
      items={entries}
      active={active}
      keyOf={entryKey}
      sectionOf={e => entrySection(e, !!scope, hasPluginSources)}
      header={header}
      footer={footer}
      empty={placeholder}
      onHover={onHover}
      onPick={onPick}
      onDismiss={onDismiss}
    >
      {e => {
        switch (e.kind) {
          case 'staged':
            return <>
              <DraftLeadIcon draft={e.draft} />
              <span className="min-w-0 truncate">{e.label}</span>
              {e.detail && e.detail !== e.label && <span className="min-w-0 truncate text-3 text-fg-3">{e.detail}</span>}
              <span className="ml-auto shrink-0 rounded-xs bg-chip px-1 text-4 text-fg-3">{t('mention.stagedBadge')}</span>
            </>;
          case 'active':
            return <>
              <DraftLeadIcon draft={e.offer.draft} />
              <span className="min-w-0 truncate">{e.label}</span>
              {e.detail && e.detail !== e.label && <span className="min-w-0 truncate text-3 text-fg-3">{e.detail}</span>}
              <span className="ml-auto shrink-0 rounded-xs bg-reference/15 px-1 text-4 text-reference">{t('mention.activeBadge')}</span>
            </>;
          case 'persona':
            return <>
              <SummonMark persona={e.persona} className="size-icon shrink-0 text-fg-2" />
              <span className="shrink-0 truncate">{e.persona.name}</span>
              {e.persona.cli && <span className="shrink-0 text-3 text-fg-2">{e.persona.cli}</span>}
              {e.persona.model && <span className="min-w-0 truncate text-3 text-fg-3/70">{e.persona.model}</span>}
              {e.persona.effort && <span className="shrink-0 text-3 text-fg-3/70">{e.persona.effort}</span>}
            </>;
          case 'source':
            return <>
              {e.scope.kind === 'files' ? <FileText className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />
                : <PluginIcon name={e.icon} className="size-icon shrink-0 text-reference" />}
              <span className="shrink-0 truncate font-medium">{e.label}</span>
              {e.description && <span className="min-w-0 flex-1 truncate text-3 text-fg-3">{e.description}</span>}
              {e.badge && <span className="shrink-0 text-4 text-fg-3">{e.badge}</span>}
              <ChevronRight className="ml-auto size-3 shrink-0 text-fg-3" strokeWidth={1.75} />
            </>;
          case 'file': {
            const cut = e.hit.path.lastIndexOf('/');
            const Icon = imageMimeOf(e.hit.path) ? ImageIcon : FileText;
            return <>
              <Icon className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />
              <span className="truncate font-mono text-mono">{cut >= 0 ? e.hit.path.slice(cut + 1) : e.hit.path}</span>
              {cut >= 0 && <span className="truncate text-3 text-fg-3">{e.hit.path.slice(0, cut)}</span>}
            </>;
          }
          case 'pluginItem':
            return <>
              <PluginIcon name={e.item.icon ?? e.source.icon} className="size-icon shrink-0 text-reference" />
              <span className="shrink-0 truncate font-medium">{e.item.label}</span>
              {e.item.detail && <span className="min-w-0 flex-1 truncate text-3 text-fg-3">{e.item.detail}</span>}
              {!scope && <span className="ml-auto shrink-0 text-4 text-fg-3">{e.source.label}</span>}
            </>;
        }
      }}
    </CompletionList>
  );
}
