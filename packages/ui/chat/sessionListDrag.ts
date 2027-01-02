import { useCallback, useEffect, useRef, useState, type DragEvent } from 'react';
import type { CategoryOp, SessionCategory, SessionSection, SessionSummary } from '@acpira/shared/transcript';
import { dropAction, type MoveTarget, type ProjectNode, type SessionTree } from './sessionTree';
import type { Section } from './SessionListSections';

// The drag payload's type: WebKit starts no drag without data. Telling a row's drag goes by `held`, not by this type.
const DRAG_TYPE = 'application/x-acpira-session';
// A drop zone's marks, set by the drag handlers straight on the DOM (`paint`), never by a render. `data-hot` frames the
// zone: a thin light outline drawn inset (never shifts layout) around the whole block, header and children. `data-insert`
// ("top" / "bottom") draws the insert line on that edge in the frame's colour, so every drop reads in one style; that
// zone needs `relative`.
export const FRAME = 'transition-shadow data-hot:ring-1 data-hot:ring-inset data-hot:ring-fg-1/70';
export const LINE = 'data-insert:before:pointer-events-none data-insert:before:absolute data-insert:before:inset-x-2 data-insert:before:z-10 data-insert:before:h-0.5 data-insert:before:rounded-full data-insert:before:bg-fg-1/70 data-[insert=top]:before:-top-px data-[insert=bottom]:before:-bottom-px';

// A project is held by its folder; a section by its id.
export type Held = { kind: 'session' | 'category' | 'project' | 'section'; id: string };
type Over =
  | { kind: 'category'; id: string; cwd: string }
  // A project's loose area; for a session of another project, anywhere on that project's group (header included)
  | { kind: 'loose'; cwd: string }
  // Reordering categories: the dragged one goes before `before` (absent: after the project's last)
  | { kind: 'gap'; cwd: string; before?: string }
  // Placing a project (desktop): into `section` (absent: under Projects), before the project `before` (absent: at the end)
  | { kind: 'slot'; section?: string; before?: string }
  // Reordering sections (desktop): the dragged one goes before `before` (absent: after the last section), with the
  // insert line drawn on `anchor`'s `edge` so the mark stays under the pointer across expanded sections
  | { kind: 'sectionGap'; before?: string; anchor: string; edge: 'top' | 'bottom' };

// The [data-section] of the Projects section, the one holding the projects filed in no section.
export const REST = 'rest';

const sameOver = (a?: Over, b?: Over) => JSON.stringify(a) === JSON.stringify(b);

interface SessionListDragOptions {
  sessions: SessionSummary[];
  categories: SessionCategory[];
  tree: SessionTree;
  sections: SessionSection[];
  sectionNodes: { section: SessionSection; projects: ProjectNode[] }[];
  unsectioned: ProjectNode[];
  folded: Section[];
  q: string;
  dragged: string | undefined;
  projectOf: (cwd: string) => string;
  sectionOf: (cwd: string) => SessionSection | undefined;
  onFile?: (id: string, category: string | null) => void;
  onMove?: (id: string, to?: MoveTarget) => void;
  onCategoryOp?: (op: CategoryOp, file?: string) => void;
}

// Native drag and drop for sessions, categories, projects and custom sections. One handler pair on the list resolves
// the hovered zone from [data-drop], [data-category], [data-project] and [data-section] and paints drop markers directly
// onto the DOM so hovering never re-renders a large session list.
export function useSessionListDrag({
  sessions,
  categories,
  tree,
  sections,
  sectionNodes,
  unsectioned,
  folded,
  q,
  dragged,
  projectOf,
  sectionOf,
  onFile,
  onMove,
  onCategoryOp,
}: SessionListDragOptions) {
  const [held, setHeld] = useState<Held>();
  // The hovered zone and the elements marked for it: a ref, not state, so hovering never re-renders the list.
  const over = useRef<Over>(undefined);
  const marked = useRef<HTMLElement[]>([]);

  const resolve = (h: Held, target: Element, y: number): Over | undefined => {
    if (h.kind === 'section') {
      const block = target.closest<HTMLElement>('[data-section]');
      const hovered = block?.dataset.section;
      if (!block || !hovered) return undefined;
      const ids = sectionNodes.map(n => n.section.id);
      // Dropping onto Projects ("rest") appends after the last custom section unless this one is already last
      if (hovered === REST) {
        const last = ids.at(-1);
        return last && last !== h.id ? { kind: 'sectionGap', anchor: last, edge: 'bottom' } : undefined;
      }
      if (hovered === h.id || !ids.includes(hovered)) return undefined;
      const siblings = ids.filter(id => id !== h.id);
      const box = block.getBoundingClientRect();
      const after = y > box.top + box.height / 2;
      const before = after ? siblings[siblings.indexOf(hovered) + 1] : hovered;
      return { kind: 'sectionGap', ...(before ? { before } : {}), anchor: hovered, edge: after ? 'bottom' : 'top' };
    }
    if (h.kind === 'project') {
      // Over a project: before it (its upper half) or after it, in whichever section it sits; over a section's label or
      // empty row: at that section's end
      const block = target.closest<HTMLElement>('[data-project]');
      const hovered = block?.dataset.project;
      if (block && hovered !== undefined) {
        if (hovered === h.id) return undefined;
        const section = sectionOf(hovered)?.id;
        const run = (section ? sectionNodes.find(n => n.section.id === section)?.projects ?? [] : unsectioned).map(p => p.cwd).filter(c => c !== h.id);
        const box = block.getBoundingClientRect();
        const before = y < box.top + box.height / 2 ? hovered : run[run.indexOf(hovered) + 1];
        return { kind: 'slot', ...(section ? { section } : {}), ...(before ? { before } : {}) };
      }
      const zone = target.closest<HTMLElement>('[data-section]')?.dataset.section;
      if (!zone) return undefined;
      return zone === REST ? { kind: 'slot' } : { kind: 'slot', section: zone };
    }
    if (h.kind === 'category') {
      const moving = categories.find(c => c.id === h.id);
      const block = target.closest<HTMLElement>('[data-category]');
      const hovered = categories.find(c => c.id === block?.dataset.category);
      if (!moving || !block || !hovered || hovered.cwd !== moving.cwd || hovered.id === moving.id) return undefined;
      const box = block.getBoundingClientRect();
      const siblings = categories.filter(c => c.cwd === hovered.cwd && c.id !== moving.id);
      const next = siblings[siblings.indexOf(hovered) + 1];
      return { kind: 'gap', cwd: hovered.cwd, before: y > box.top + box.height / 2 ? next?.id : hovered.id };
    }
    const zone = target.closest<HTMLElement>('[data-drop]')?.dataset.drop;
    if (!zone) return undefined;
    const split = zone.indexOf(':');
    const [kind, ref] = [zone.slice(0, split), zone.slice(split + 1)];
    if (kind === 'category') {
      const c = categories.find(x => x.id === ref);
      return c && { kind: 'category', id: ref, cwd: c.cwd };
    }
    return { kind: 'loose', cwd: ref };
  };

  // Session rows also publish their drag through heldSession.ts, whose window-level cleanup covers a source that lost its
  // own dragend. Use that store as the session drag's source of truth so a late local cleanup cannot leave the row dimmed.
  const heldSession = dragged ? sessions.find(s => s.id === dragged) : undefined;
  const begin = (h: Held) => (e: DragEvent) => {
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData(DRAG_TYPE, h.id);
    setHeld(h);
  };

  // Marks the zone a drop would land in. Straight on the DOM, in the dragover that found it: re-rendering a list of a
  // thousand sessions per zone change left the frame behind the pointer (and WebKit's cursor with it). React leaves the
  // data attributes alone, since no prop names them.
  const unpaint = useCallback(() => {
    for (const el of marked.current) { delete el.dataset.hot; delete el.dataset.insert; }
    marked.current = [];
  }, []);

  const paint = (root: HTMLElement, next?: Over) => {
    unpaint();
    if (!next) return;
    const find = (attr: string, value?: string) => value === undefined ? null : root.querySelector<HTMLElement>(`[${attr}="${CSS.escape(value)}"]`);
    const mark = (el: HTMLElement | null, insert?: 'top' | 'bottom') => {
      if (!el) return;
      if (insert) el.dataset.insert = insert; else el.dataset.hot = '';
      marked.current.push(el);
    };
    if (next.kind === 'category') mark(find('data-category', next.id));
    // Only a session of this project lights its loose area; one from elsewhere frames the whole project group
    else if (next.kind === 'loose') mark(heldSession && projectOf(heldSession.cwd) === next.cwd ? find('data-loose', next.cwd) : onMove && heldSession ? find('data-group', next.cwd) : null);
    else if (next.kind === 'gap') {
      if (next.before) mark(find('data-category', next.before), 'top');
      else mark(find('data-category', tree.projects.find(p => p.cwd === next.cwd)?.categories.at(-1)?.category.id), 'bottom');
    } else if (next.kind === 'sectionGap') {
      mark(find('data-section', next.anchor), next.edge);
    } else {
      // A held project: the line above the project it would precede, or under its run's last one; landing in another
      // section (or out of one) also frames where it lands, as a session landing in another project does
      const run = next.section ? sectionNodes.find(n => n.section.id === next.section)?.projects ?? [] : unsectioned;
      if (next.before) mark(find('data-project', next.before), 'top');
      else mark(find('data-project', run.at(-1)?.cwd), 'bottom');
      if (held?.kind === 'project' && sectionOf(held.id)?.id !== next.section) {
        const zone = next.section ?? REST;
        // A folded section, or Projects with every project filed elsewhere, has no body in sight: its label takes the frame
        const shut = next.section ? !q && !!sections.find(s => s.id === zone)?.collapsed : folded.includes(REST) || !unsectioned.length;
        mark(find(shut ? 'data-section-label' : 'data-section-body', zone));
      }
    }
  };

  const end = () => { setHeld(undefined); over.current = undefined; unpaint(); };

  // A row may miss its own dragend when the browser ends the drag outside this list. The shared store is cleared from the
  // window event, so release the list-only state as well and remove any stale drop marks.
  useEffect(() => {
    if (held?.kind !== 'session' || dragged) return;
    setHeld(undefined);
    over.current = undefined;
    unpaint();
  }, [dragged, held, unpaint]);

  // A dropped project: filed in its section at the slot, or out of any section and placed among the rest. The two ops of
  // the second case touch different fields, so they compose in either order.
  const placeProject = (cwd: string, slot: { section?: string; before?: string }) => {
    const before = slot.before ? { before: slot.before } : {};
    if (slot.section) { onCategoryOp?.({ op: 'setProjectSection', cwd, section: slot.section, ...before }); return; }
    if (sectionOf(cwd)) onCategoryOp?.({ op: 'setProjectSection', cwd });
    onCategoryOp?.({ op: 'reorderProject', cwd, ...before });
  };

  const onDragOver = (e: DragEvent) => {
    // `held` alone tells a row's drag: the desktop app's WKWebView may list "Files" and leave the payload's type out of
    // `types` (the column's folder frame lit while no zone did)
    if (!held) return;
    const target = e.target as Element;
    // The margin between two zones (above a project) belongs to none: the pointer keeps the zone it came from on its way
    // to the next, instead of the frame blinking off and the cursor flipping to "no drop" in between
    const between = held.kind !== 'section' && !!over.current && !target.closest('[data-drop]') && !!target.querySelector(':scope > [data-drop]');
    const next = between ? over.current : resolve(held, target, e.clientY);
    // Moving to another project needs the host's move; without it only same-project zones take the drop
    const ok = !!next && (next.kind === 'gap' || next.kind === 'slot' || next.kind === 'sectionGap' || !heldSession || projectOf(heldSession.cwd) === next.cwd || !!onMove);
    if (ok) e.preventDefault();
    e.dataTransfer.dropEffect = ok ? 'move' : 'none';
    // A push that re-mounted a marked block took its marks along: paint again
    if (!sameOver(next, over.current) || marked.current.some(el => !el.isConnected)) {
      over.current = next;
      paint(e.currentTarget as HTMLElement, next);
    }
  };

  const onDrop = (e: DragEvent) => {
    if (!held) return;
    e.preventDefault();
    const at = over.current;
    const zone = heldSession && at && at.kind !== 'gap' && at.kind !== 'slot' && at.kind !== 'sectionGap' ? { cwd: at.cwd, ...(at.kind === 'category' ? { category: at.id } : {}) } : undefined;
    const action = heldSession && zone ? dropAction(heldSession, zone, categories, projectOf) : undefined;
    if (action?.kind === 'file') onFile?.(heldSession!.id, action.category);
    if (action?.kind === 'move') onMove?.(heldSession!.id, action.to);
    if (held.kind === 'category' && at?.kind === 'gap') onCategoryOp?.({ op: 'reorder', id: held.id, ...(at.before ? { before: at.before } : {}) });
    if (held.kind === 'project' && at?.kind === 'slot') placeProject(held.id, at);
    if (held.kind === 'section' && at?.kind === 'sectionGap') {
      const currentNext = sections[sections.findIndex(s => s.id === held.id) + 1]?.id;
      if (at.before !== currentNext) onCategoryOp?.({ op: 'reorderSection', id: held.id, ...(at.before ? { before: at.before } : {}) });
    }
    end();
  };

  return { held, heldSession, begin, end, onDragOver, onDrop };
}
