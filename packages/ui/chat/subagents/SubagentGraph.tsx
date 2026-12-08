import { useMemo, useRef } from 'react';
import { GitBranch, X } from 'lucide-react';
import type { SubagentSummary } from '@acpira/shared/subagents';
import { t } from '../../i18n';
import { IconButton } from '../../ui/Button';
import { Dialog } from '../../ui/Dialog';
import { Row } from '../../ui/Row';
import { stateIcon } from './icons';
import { useElapsed } from './useElapsed';
import { isIdle, isWaiting, secondLine, stateLabel, subagentTitle } from './subagentState';

interface SubagentGraphProps {
  nodes: SubagentSummary[];
  // The main session's title names the root node
  sessionTitle?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onInspect: (id: string) => void;
  // The child the inspector shows, marked in place
  selectedId?: string;
}

interface Branch {
  node: SubagentSummary;
  children: Branch[];
}

// Preserve parent links and announcement order; missing parents attach to the main session.
// Break one edge per cycle before rendering, including cycles with no natural root.
function graphRoots(nodes: SubagentSummary[]): Branch[] {
  const branches = new Map<string, Branch>();
  for (const node of nodes) {
    if (!branches.has(node.id)) branches.set(node.id, { node, children: [] });
  }
  const parents = new Map<string, string>();
  for (const { node } of branches.values()) {
    if (node.parentId !== undefined && branches.has(node.parentId)) parents.set(node.id, node.parentId);
  }
  const resolved = new Set<string>();
  for (const id of branches.keys()) {
    const path = new Set<string>();
    let current: string | undefined = id;
    while (current !== undefined && !resolved.has(current)) {
      if (path.has(current)) {
        parents.delete(current);
        break;
      }
      path.add(current);
      current = parents.get(current);
    }
    for (const visited of path) resolved.add(visited);
  }
  const roots: Branch[] = [];
  for (const [id, branch] of branches) {
    const parentId = parents.get(id);
    const parent = parentId === undefined ? undefined : branches.get(parentId);
    if (parent) parent.children.push(branch);
    else roots.push(branch);
  }
  return roots;
}

// One row per child, in the transcript's row language: state mark, title, then spaced role, elapsed, model (when the
// children differ) and state (live activity, a pending decision, or how it ended short). A completed
// child says so with its mark. Children hang one indent step deeper, joined by the tree's elbow lines.
function GraphBranch({ branch, onSelect, selectedId, showModel }: { branch: Branch; onSelect: (id: string) => void; selectedId?: string; showModel: boolean }) {
  const { node, children } = branch;
  const elapsed = useElapsed(node);
  const idle = isIdle(node);
  const status = node.state === 'running' || isWaiting(node) ? secondLine(node, t) : node.state === 'completed' ? undefined : stateLabel(node, t);
  const meta = [
    node.role !== undefined && node.role !== subagentTitle(node, t) ? node.role : undefined,
    idle ? stateLabel(node, t) : elapsed,
    showModel ? node.model : undefined,
    status && status !== (idle ? stateLabel(node, t) : undefined) ? status : undefined,
  ].filter(Boolean);
  return <li>
    <Row as="button" interactive className="subagent-graph-node w-full min-w-0" data-node-id={node.id}
      aria-current={node.id === selectedId ? 'true' : undefined}
      aria-label={[subagentTitle(node, t), stateLabel(node, t), ...meta].filter(Boolean).join(', ')}
      onClick={() => onSelect(node.id)}
      lead={stateIcon(node)}>
      <span className={`min-w-0 shrink-0 truncate text-fg-1 ${status ? 'max-w-1/2' : 'max-w-3/4'}`} title={subagentTitle(node, t)}>{subagentTitle(node, t)}</span>
      <span className="flex min-w-0 items-baseline gap-gap overflow-hidden text-3 text-fg-3 tabular-nums" title={meta.join(' ')}>
        {meta.map((part, index) => <span key={index} className={`min-w-0 truncate ${index === meta.length - 1 ? 'flex-1' : 'max-w-1/2 shrink-0'}`}>{part}</span>)}
      </span>
    </Row>
    {children.length > 0 && <ul>{children.map(child => <GraphBranch key={child.node.id} branch={child} onSelect={onSelect} selectedId={selectedId} showModel={showModel} />)}</ul>}
  </li>;
}

export function SubagentGraph({ nodes, sessionTitle, open, onOpenChange, onInspect, selectedId }: SubagentGraphProps) {
  const roots = useMemo(() => graphRoots(nodes), [nodes]);
  // A model line repeated on every card says nothing; it earns its place only when the children differ
  const showModel = useMemo(() => new Set(nodes.map(n => n.model)).size > 1, [nodes]);
  const closeRef = useRef<HTMLButtonElement>(null);
  const inspecting = useRef(false);
  const select = (id: string) => {
    inspecting.current = true;
    onOpenChange(false);
    onInspect(id);
  };
  return <Dialog.Root open={open} onOpenChange={onOpenChange} modal={true}>
    <Dialog.Portal>
      <Dialog.Popup initialFocus={() => { inspecting.current = false; return closeRef.current; }}
        // Ordinary dismissal restores the opener; inspecting hands focus to the real child session.
        finalFocus={() => !inspecting.current}
        onScrimClick={() => onOpenChange(false)}
        className="absolute inset-0 z-40 flex items-center justify-center bg-scrim p-pad">
        {/* Live activity can be an entire command; keep it from sizing the dialog. */}
        <div className="flex max-h-full w-full min-w-0 max-w-(--content-w) flex-col overflow-hidden rounded-lg border border-line bg-bg-1 shadow-pop">
          <header className="flex shrink-0 items-center gap-gap border-b border-line py-gap pl-pad pr-gap">
            <GitBranch className="size-icon shrink-0 text-fg-3" strokeWidth={1.5} aria-hidden="true" />
            <Dialog.Title className="m-0 min-w-0 flex-1 text-2 font-medium text-fg-1">{t('subagents.graph')}</Dialog.Title>
            <IconButton ref={closeRef} size="sm" title={t('common.close')} aria-label={t('common.close')}
              onClick={() => onOpenChange(false)}><X strokeWidth={1.5} /></IconButton>
          </header>
          <div className="subagent-graph-scroll scroll-thin" tabIndex={0} role="region" aria-label={t('subagents.graph')}>
            <ul className="branch-tree subagent-graph-tree"><li>
              {/* The session itself labels the tree; it is not a node to open */}
              <Row lead={<GitBranch className="size-icon" strokeWidth={2.4} />}>
                <span className="min-w-0 truncate font-medium text-fg-1" title={sessionTitle}>{sessionTitle || t('subagents.root')}</span>
                <span className="shrink-0 text-3 text-fg-3">{t('subagents.entry', { n: nodes.length })}</span>
              </Row>
              {roots.length > 0 && <ul>{roots.map(branch => <GraphBranch key={branch.node.id} branch={branch} onSelect={select} selectedId={selectedId} showModel={showModel} />)}</ul>}
            </li></ul>
          </div>
        </div>
      </Dialog.Popup>
    </Dialog.Portal>
  </Dialog.Root>;
}
