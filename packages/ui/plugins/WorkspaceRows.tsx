import { memo, useState, type CSSProperties, type KeyboardEvent } from 'react';
import {
  Bell, Bookmark, Bot, Check, CircleCheck, CircleDot, Diamond, Flag, Folder, GitBranch, GitPullRequest, Globe,
  Inbox, Kanban, Layers, Lock, ScrollText, Shield, Sparkles, SquareTerminal, Target, Ticket, Users, Workflow, Zap,
  type LucideIcon,
} from 'lucide-react';
import { pluginViewId, type PluginAvatarShape, type PluginRow, type PluginRowGroup, type PluginRowLead, type PluginRowState } from '@acpira/shared/plugins';
import { cn } from '../ui/cn';
import { useTapActivate } from '../ui/useTapActivate';
import { ROW_INDENT_CLASS, StateMark, type Mark, type RowIndent } from '../chat/SessionRows';
import { callPluginMethod } from '../pluginSlots';
import { pushShellToast } from '../desktop';

// Whitelisted icons a plugin row or hosted view header may pick by name.
// Kept in parity with `ROW_ICONS` in `rust/crates/acpira-shared/src/plugins.rs` (checked by test/pluginRowIcons.test.ts).
export const ROW_ICONS: Record<string, LucideIcon> = {
  bell: Bell,
  bookmark: Bookmark,
  bot: Bot,
  'check-circle': CircleCheck,
  'circle-dot': CircleDot,
  diamond: Diamond,
  flag: Flag,
  folder: Folder,
  'git-branch': GitBranch,
  'git-pull-request': GitPullRequest,
  globe: Globe,
  inbox: Inbox,
  kanban: Kanban,
  layers: Layers,
  lock: Lock,
  scroll: ScrollText,
  shield: Shield,
  sparkles: Sparkles,
  target: Target,
  terminal: SquareTerminal,
  ticket: Ticket,
  users: Users,
  workflow: Workflow,
  zap: Zap,
};

const RING_STATES = new Set<PluginRowState>(['working', 'waiting', 'done', 'error']);

// Compact avatar tile: 16px rounded square by default (14px in collapsed project previews), falling back to an OKLCH
// monogram tile when no image is given or the image fails to load under CSP / network failures.
export const PluginAvatar = memo(function PluginAvatar({ text, hue, image, ring, shape, size = 'md', dim, title }: {
  text: string;
  hue?: number;
  image?: string;
  ring?: PluginRowState;
  shape?: PluginAvatarShape;
  size?: 'md' | 'sm';
  dim?: boolean;
  title?: string;
}) {
  const [failedSrc, setFailedSrc] = useState<string>();
  const showImage = !!image && failedSrc !== image;
  const ringAttr = ring && RING_STATES.has(ring) ? ring : undefined;
  const monogram = (text || '?').slice(0, 2).toUpperCase();
  const style = hue !== undefined ? ({ '--avatar-hue': hue } as CSSProperties) : undefined;
  return (
    <span
      className="plugin-avatar"
      data-size={size === 'sm' ? 'sm' : undefined}
      data-shape={shape === 'circle' ? 'circle' : undefined}
      data-ring={ringAttr}
      data-dim={dim || undefined}
      style={style}
      title={title}
      aria-hidden={!title || undefined}
    >
      {showImage
        ? <img className="plugin-avatar-img" src={image} alt="" decoding="async" onError={() => setFailedSrc(image)} />
        : monogram}
    </span>
  );
});

// Leading visual of a workspace row or hosted view header: avatar, whitelisted Lucide icon, or validated 24x24 SVG paths.
export const PluginLead = memo(function PluginLead({ lead, state, dim, size = 'md', title }: {
  lead?: PluginRowLead;
  state?: PluginRowState;
  dim?: boolean;
  size?: 'md' | 'sm';
  title?: string;
}) {
  if (!lead) {
    if (state === 'locked') return <Lock className="size-3 text-fg-3" strokeWidth={1.75} />;
    return null;
  }
  if (lead.kind === 'avatar') {
    return (
      <PluginAvatar
        text={lead.text}
        hue={lead.hue}
        image={lead.image}
        ring={lead.ring}
        shape={lead.shape}
        size={size}
        dim={dim}
        title={title}
      />
    );
  }
  if (lead.kind === 'icon') {
    const Icon = ROW_ICONS[lead.icon] ?? CircleDot;
    return <Icon className="size-icon text-fg-3" strokeWidth={1.5} />;
  }
  return (
    <svg viewBox="0 0 24 24" className="size-icon text-fg-3" fill="currentColor" aria-hidden="true">
      {lead.paths.map((d, i) => <path key={i} d={d} />)}
    </svg>
  );
});

function rowMatchesTerms(row: PluginRow, terms: readonly string[]): boolean {
  if (!terms.length) return true;
  const hay = `${row.name ?? ''} ${row.title} ${row.suffix ?? ''}`.toLowerCase();
  return terms.every(term => hay.includes(term));
}

function filterRow(row: PluginRow, terms: readonly string[]): PluginRow | undefined {
  if (!terms.length) return row;
  if (rowMatchesTerms(row, terms)) return row;
  if (!row.children?.length) return undefined;
  const children = row.children.filter(c => rowMatchesTerms(c, terms));
  return children.length ? { ...row, children } : undefined;
}

const SUFFIX_TONE = {
  muted: 'text-fg-3/70',
  strong: 'text-fg-1',
  warn: 'text-warn',
} as const;

const RowItem = memo(function RowItem({ plugin, folder, row, depth, indent, activeId, onSelect }: {
  plugin: string;
  folder: string;
  row: PluginRow;
  depth: 0 | 1;
  indent?: RowIndent;
  activeId?: string;
  onSelect: (id: string) => void;
}) {
  const viewId = row.view ? pluginViewId(plugin, row.view) : undefined;
  const interactive = !!viewId || !!row.action;
  const active = !!viewId && viewId === activeId;
  const muted = !!row.dim || row.state === 'queued' || row.state === 'locked';

  const activate = () => {
    if (viewId) { onSelect(viewId); return; }
    if (!row.action) return;
    void callPluginMethod(plugin, 'rows.open', { id: row.id, folder }).catch(e => {
      pushShellToast({ type: 'toast', level: 'error', text: e instanceof Error ? e.message : String(e) });
    });
  };
  const tap = useTapActivate(activate, interactive);
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (!interactive || e.target !== e.currentTarget) return;
    if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); activate(); }
  };

  const lead = <PluginLead lead={row.lead} state={row.state} dim={muted} />;
  const hasLead = !!row.lead || row.state === 'locked';

  return (
    <div
      role="option"
      aria-selected={active}
      tabIndex={interactive ? 0 : undefined}
      title={row.tooltip}
      data-plugin-row={`${plugin}:${row.id}`}
      data-state={row.state}
      {...tap}
      onKeyDown={onKey}
      className={cn(
        'group flex min-h-row items-center gap-gap rounded-md px-2 text-2 transition-colors select-none',
        depth === 0 && indent && ROW_INDENT_CLASS[indent],
        interactive && 'cursor-pointer hover:bg-hover hover:text-fg-1 focus-visible:bg-hover',
        active
          ? 'bg-active text-fg-strong hover:bg-active'
          : muted
            ? 'text-fg-3'
            : depth === 0
              ? 'text-fg-1'
              : 'text-fg-2',
      )}
    >
      {hasLead && (
        <span className="-mr-gap-half flex size-lead shrink-0 items-center justify-center">
          {lead}
        </span>
      )}
      {row.name
        ? (
          <span className="flex min-w-0 flex-1 items-baseline gap-gap">
            <span className={cn('shrink-0', !muted && !active && 'text-fg-1')}>{row.name}</span>
            <span className="min-w-0 truncate">{row.title}</span>
          </span>
        )
        : <span className="min-w-0 flex-1 truncate">{row.title}</span>}
      {(row.suffix || row.state === 'done' || row.state === 'working' || row.state === 'waiting' || row.state === 'error') && (
        <span className="ml-auto flex shrink-0 items-center justify-end gap-2 text-3 text-fg-3 tabular-nums">
          {row.suffix && (
            <span className={cn('truncate', SUFFIX_TONE[row.suffixTone ?? 'muted'])}>{row.suffix}</span>
          )}
          {row.state === 'done'
            ? <Check className="size-3 shrink-0 text-fg-3" strokeWidth={2} />
            : (row.state === 'working' || row.state === 'waiting' || row.state === 'error')
              ? <StateMark state={row.state} />
              : null}
        </span>
      )}
    </div>
  );
});

// Native workspace rows mounted at the top of a project group in `SessionList`.
export const WorkspaceRows = memo(function WorkspaceRows({ groups, indent, activeId, terms, onSelect }: {
  groups: readonly PluginRowGroup[];
  indent?: RowIndent;
  activeId?: string;
  terms: readonly string[];
  onSelect: (id: string) => void;
}) {
  const filtered = groups.flatMap(g => {
    const rows = g.rows.map(r => filterRow(r, terms)).filter((r): r is PluginRow => !!r);
    return rows.length ? [{ group: g, rows }] : [];
  });
  if (!filtered.length) return null;
  const indented = indent === 'project' || indent === 'category';
  return (
    <div data-plugin-rows className="flex flex-col">
      {filtered.map(({ group, rows }) => (
        <ul
          key={`${group.plugin}:${group.folder}`}
          className="branch-tree plugin-row-tree"
          data-indented={indented || undefined}
        >
          {rows.map(row => (
            <li key={row.id}>
              <RowItem plugin={group.plugin} folder={group.folder} row={row} depth={0} indent={indent} activeId={activeId} onSelect={onSelect} />
              {row.children && row.children.length > 0 && (
                <ul>
                  {row.children.map(child => (
                    <li key={child.id}>
                      <RowItem plugin={group.plugin} folder={group.folder} row={child} depth={1} activeId={activeId} onSelect={onSelect} />
                    </li>
                  ))}
                </ul>
              )}
            </li>
          ))}
        </ul>
      ))}
    </div>
  );
});

type AvatarLead = Extract<PluginRowLead, { kind: 'avatar' }>;
const MAX_PREVIEW_AVATARS = 4;

// Collect up to 4 distinct avatar leads for a collapsed project row's preview: explicit `group.preview` leads first,
// then avatar leads from active/waiting rows, then remaining rows.
export function previewAvatars(groups: readonly PluginRowGroup[]): AvatarLead[] {
  const out: AvatarLead[] = [];
  const seen = new Set<string>();
  const add = (lead?: PluginRowLead) => {
    if (!lead || lead.kind !== 'avatar' || out.length >= MAX_PREVIEW_AVATARS) return;
    const key = lead.image ? `img:${lead.image}` : `txt:${lead.text}:${lead.hue ?? ''}`;
    if (seen.has(key)) return;
    seen.add(key);
    out.push(lead);
  };
  for (const g of groups) {
    if (g.preview?.length) {
      for (const lead of g.preview) add(lead);
    }
  }
  if (out.length < MAX_PREVIEW_AVATARS) {
    const urgent: PluginRow[] = [];
    const rest: PluginRow[] = [];
    for (const g of groups) {
      if (g.preview?.length) continue;
      for (const r of g.rows) {
        const all = [r, ...(r.children ?? [])];
        for (const item of all) {
          if (item.state === 'working' || item.state === 'waiting' || item.state === 'error') urgent.push(item);
          else rest.push(item);
        }
      }
    }
    for (const r of urgent) add(r.lead);
    for (const r of rest) add(r.lead);
  }
  return out;
}

export const WorkspacePreview = memo(function WorkspacePreview({ groups }: { groups: readonly PluginRowGroup[] }) {
  const avatars = previewAvatars(groups);
  if (!avatars.length) return null;
  return (
    <span className="plugin-preview-stack">
      {avatars.map((a, i) => (
        <span key={i} className="plugin-preview-item" data-shape={a.shape === 'circle' ? 'circle' : undefined}>
          <PluginAvatar text={a.text} hue={a.hue} image={a.image} shape={a.shape} size="sm" />
        </span>
      ))}
    </span>
  );
});

const PLUGIN_STATE_RANK: readonly ('working' | 'waiting' | 'error')[] = ['working', 'waiting', 'error'];

// Combine a collapsed project's session aggregate state with its plugin rows' urgent states.
export function combinePluginState(sessionMark: Mark | undefined, groups: readonly PluginRowGroup[] | undefined): Mark | undefined {
  if (!groups?.length) return sessionMark;
  const states = new Set<PluginRowState>();
  for (const g of groups) {
    for (const r of g.rows) {
      if (r.state) states.add(r.state);
      for (const c of r.children ?? []) if (c.state) states.add(c.state);
    }
  }
  const pluginState = PLUGIN_STATE_RANK.find(s => states.has(s));
  if (!pluginState) return sessionMark;
  if (!sessionMark) return { state: pluginState };
  const rank = (s: Mark['state']) => (s === 'working' ? 0 : s === 'waiting' ? 1 : s === 'error' ? 2 : 3);
  return rank(pluginState) < rank(sessionMark.state) ? { state: pluginState } : sessionMark;
}

// Compact signature so FlipRows knows when plugin rows changed height/order
export function pluginRowsSignature(groups: readonly PluginRowGroup[]): string {
  return groups
    .map(g => `${g.plugin}:${g.folder}=${g.rows.map(r => `${r.id}(${(r.children ?? []).map(c => c.id).join(',')})`).join(',')}`)
    .join(';');
}
