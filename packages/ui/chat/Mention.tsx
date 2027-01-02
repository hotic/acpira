import { useEffect, useMemo, useState, type RefObject } from 'react';
import { FileText, Image as ImageIcon, Users } from 'lucide-react';
import type { FileHit } from '@acpira/shared/protocol';
import { imageMimeOf } from '@acpira/shared/attachments';
import { t } from '../i18n';
import { AgentMark } from './AgentMark';
import { CompletionList } from './Completion';
import { personaHits, personaOfHit, type MentionPersona } from './personaHits';

export { mentionAt, type MentionSpan } from './slashCommands';
export { PERSONA_SCHEME, personaHits, personaOfHit, type MentionPersona } from './personaHits';

// What leads a summonable entry: its CLI's mark, or for a group the people glyph
export function SummonMark({ persona, className }: { persona: MentionPersona; className: string }) {
  return persona.group
    ? <Users className={className} strokeWidth={1.5} aria-hidden />
    : <AgentMark id={persona.agent} name={persona.name} className={className} />;
}

// Personas and groups are already in the view. A bare @ with a roster needn't walk the workspace at all;
// file-only composers and Quick Open still search on an empty query.
export function useMentionHits(query: string | undefined, search: (q: string) => Promise<FileHit[]>, personas?: MentionPersona[]) {
  const local = useMemo(() => query !== undefined && personas ? personaHits(personas, query) : [], [personas, query]);
  const localOnly = query === '' && local.length > 0;
  // Give a summon time to complete without starting a file search for each letter of the name.
  const fileDelay = local.length ? 300 : 60;
  const [files, setFiles] = useState<{ query: string; list: FileHit[] }>();
  const [index, setIndex] = useState(0);
  useEffect(() => {
    // Reset on typing, never when files arrive under a row already selected with the arrow keys.
    setIndex(0);
    if (query === undefined || localOnly) { setFiles(undefined); return; }
    let live = true;
    const receive = (list: FileHit[]) => { if (live) setFiles({ query, list }); };
    const timer = setTimeout(() => { void search(query).then(receive, () => receive([])); }, fileDelay);
    return () => { live = false; clearTimeout(timer); };
  }, [query, search, localOnly, fileDelay]);

  // File-only results can stay on screen while typing, but only current files may join a pickable local list.
  const answered = !localOnly && files !== undefined && files.query === query;
  const hits = !local.length ? files?.list ?? local : answered ? local.concat(files.list) : local;
  const ready = local.length > 0 || answered;
  const active = index < hits.length ? index : 0;
  const setActive = (i: number) => { if (ready) setIndex(i); };
  const move = (dir: 1 | -1) => { if (hits.length) setActive((active + dir + hits.length) % hits.length); };
  // A search that found nothing closes the list, and typing on keeps it closed until something matches: the @ is prose
  const open = hits.length > 0 || files === undefined;
  return { hits, ready, open, active, setActive, move };
}

interface MentionListProps {
  anchor: RefObject<HTMLElement | null>;
  hits: FileHit[];
  personas?: MentionPersona[];
  active: number;
  ready: boolean;
  onHover: (index: number) => void;
  onPick: (hit: FileHit) => void;
}

// The file list floating over the composer: one row per hit (name bright, directory faint) in the shared completion shell
export function MentionList({ anchor, hits, personas, active, ready, onHover, onPick }: MentionListProps) {
  const placeholder = ready ? undefined : t('settings.loading');
  return <CompletionList anchor={anchor} items={hits} active={active} keyOf={h => h.uri} empty={placeholder} onHover={onHover} onPick={onPick}>
    {h => {
      const persona = personaOfHit(h, personas);
      if (persona) return <>
        <SummonMark persona={persona} className="size-icon shrink-0 text-fg-2" />
        <span className="shrink-0 truncate">{persona.name}</span>
        {persona.cli && <span className="shrink-0 text-3 text-fg-2">{persona.cli}</span>}
        {persona.model && <span className="min-w-0 truncate text-3 text-fg-3/70">{persona.model}</span>}
        {persona.effort && <span className="shrink-0 text-3 text-fg-3/70">{persona.effort}</span>}
      </>;
      const cut = h.path.lastIndexOf('/');
      const Icon = imageMimeOf(h.path) ? ImageIcon : FileText;
      return <>
        <Icon className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} />
        <span className="truncate font-mono text-mono">{cut >= 0 ? h.path.slice(cut + 1) : h.path}</span>
        {cut >= 0 && <span className="truncate text-3 text-fg-3">{h.path.slice(0, cut)}</span>}
      </>;
    }}
  </CompletionList>;
}
