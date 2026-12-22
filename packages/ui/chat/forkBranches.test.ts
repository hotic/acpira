import { Children, createElement, isValidElement, type ReactElement, type ReactNode } from 'react';
import { describe, expect, it } from 'vitest';
import type { SessionSummary } from '@acpira/shared/transcript';
import { BRANCH_CAP, cutBranches, flattenForkGroups, groupForkBranches, hasAnyBranchLink, stripForkPrefix } from './forkBranches';
import { renderFlatForkGroups, renderForkGroup, renderGroupedCut, type GroupedCutOptions } from './ForkBranchTree';
import { needsAttention, orderedSessions } from './sessionNav';

const item = (id: string, overrides: Partial<SessionSummary> = {}): SessionSummary => ({
  id,
  title: id,
  agent: 'claude',
  cwd: '/Users/dev/repo',
  updatedAt: '2026-10-10T00:00:00.000Z',
  ...overrides,
});

const makeCutOpts = (list: SessionSummary[], overrides: Partial<GroupedCutOptions> = {}): GroupedCutOptions => ({
  key: 'test',
  list,
  desktop: false,
  per: 0,
  more: new Map(),
  closingMore: new Map(),
  liveKeep: 5,
  needsAttention,
  isLive: s => s.state === 'working' || s.state === 'background',
  nameOf: id => id,
  stepMore: () => {},
  renderItem: s => createElement('div', { key: s.id, 'data-id': s.id }, s.title),
  ...overrides,
});

describe('forkBranches', () => {
  it('keeps legacy / sibling sessions without branchOf completely flat', () => {
    const list = [item('a'), item('b'), item('c')];
    const groups = groupForkBranches(list);
    expect(groups.map(g => g.root.id)).toEqual(['a', 'b', 'c']);
    expect(groups.every(g => g.branches.length === 0)).toBe(true);
    expect(hasAnyBranchLink(groups)).toBe(false);
  });

  it('flattens single-level and multi-hop branchOf chains under one visible root and bubbles the tree by newest member', () => {
    const list = [
      item('grand', { branchOf: 'child', updatedAt: '2026-10-10T04:00:00.000Z' }),
      item('other', { updatedAt: '2026-10-10T03:00:00.000Z' }),
      item('child', { branchOf: 'root', updatedAt: '2026-10-10T02:00:00.000Z' }),
      item('root', { updatedAt: '2026-10-10T01:00:00.000Z' }),
    ];
    const groups = groupForkBranches(list);
    expect(groups.map(g => g.root.id)).toEqual(['root', 'other']);
    expect(groups[0]!.branches.map(b => b.id)).toEqual(['grand', 'child']);
    expect(flattenForkGroups(groups).map(s => s.id)).toEqual(['root', 'grand', 'child', 'other']);
    expect(hasAnyBranchLink(groups)).toBe(true);
  });

  it('promotes orphans and survives cycles gracefully', () => {
    const list = [
      item('orphan', { branchOf: 'deleted-root' }),
      item('x', { branchOf: 'y' }),
      item('y', { branchOf: 'x' }),
    ];
    const groups = groupForkBranches(list);
    expect(groups.map(g => g.root.id)).toContain('orphan');
    expect(flattenForkGroups(groups).map(s => s.id).sort()).toEqual(['orphan', 'x', 'y']);
    expect(hasAnyBranchLink(groups)).toBe(false);
  });

  it('never attaches across project, category, or pin boundaries', () => {
    const list = [
      item('root', { cwd: '/Users/dev/repo' }),
      item('other-project', { cwd: '/Users/dev/elsewhere', branchOf: 'root' }),
      item('other-cat', { cwd: '/Users/dev/repo', category: 'cat-1', branchOf: 'root' }),
      item('pinned-child', { cwd: '/Users/dev/repo', pinned: true, branchOf: 'root' }),
      item('same-scope', { cwd: '/Users/dev/repo', branchOf: 'root' }),
    ];
    const groups = groupForkBranches(list, { projectOf: cwd => cwd });
    expect(groups.find(g => g.root.id === 'root')!.branches.map(b => b.id)).toEqual(['same-scope']);
    expect(groups.map(g => g.root.id)).toEqual(['root', 'other-project', 'other-cat', 'pinned-child']);
  });

  it('strictly caps plain working/background branches at BRANCH_CAP while keeping active, attention, and editing rows visible', () => {
    const branches = [
      item('b1'),
      item('b2'),
      item('b3', { state: 'working' }),
      item('b4', { state: 'background' }),
      item('b5', { state: 'unread' }),
      item('b6'),
      item('b7'),
    ];
    const res = cutBranches(branches, 'b6', 0, needsAttention, 'b7');
    expect(res.head.map(s => s.id)).toEqual(['b1', 'b2']);
    expect(res.head.length).toBe(BRANCH_CAP);
    expect(res.late.map(s => s.id)).toEqual(['b5', 'b6', 'b7']);
    expect(res.rest.map(s => s.id)).toEqual(['b3', 'b4']);
  });

  it('strips stacked localized fork prefixes cleanly', () => {
    expect(stripForkPrefix('Fork: Fork: Fix rendering')).toBe('Fix rendering');
    expect(stripForkPrefix('分支：分支：排查掉帧')).toBe('排查掉帧');
    expect(stripForkPrefix('Fork: ')).toBe('Fork: ');
  });

  it('aligns orderedSessions keyboard navigation with rendered branch trees across workspace and desktop chat sections', () => {
    const sessions = [
      item('b1', { branchOf: 'root', updatedAt: '2026-10-10T04:00:00.000Z' }),
      item('other', { updatedAt: '2026-10-10T03:00:00.000Z' }),
      item('b2', { branchOf: 'root', updatedAt: '2026-10-10T02:00:00.000Z' }),
      item('root', { updatedAt: '2026-10-10T01:00:00.000Z' }),
    ];
    // Single-workspace IDE navigation
    const wsOrder = orderedSessions({ sessions, workspace: '/Users/dev/repo', scope: 'workspace', desktop: false });
    expect(wsOrder.map(s => s.id)).toEqual(['root', 'b1', 'b2', 'other']);
    // Desktop chats section navigation
    const chatSessions = sessions.map(s => ({ ...s, cwd: '/Users/dev/chats/c1' }));
    const chatOrder = orderedSessions({ sessions: chatSessions, desktop: true, chats: '/Users/dev/chats' });
    expect(chatOrder.map(s => s.id)).toEqual(['root', 'b1', 'b2', 'other']);
  });

  it('preserves lazy RowChunk mounting for large lists and falls back on orphan-only branch lists', () => {
    const orphanList = Array.from({ length: 1100 }, (_, i) => item(`s${i}`, i === 0 ? { branchOf: 'missing' } : {}));
    expect(renderGroupedCut(makeCutOpts(orphanList))).toBeUndefined();
    expect(renderFlatForkGroups(makeCutOpts(orphanList))).toBeUndefined();

    const treeList = Array.from({ length: 1100 }, (_, i) => item(`s${i}`, i === 1 ? { branchOf: 's0' } : {}));
    const rendered = renderGroupedCut(makeCutOpts(treeList))!;
    // Lead rows + RowChunk wrappers stay far below mounting all 1,100 rows eagerly
    expect(rendered.length).toBeLessThan(120);
  });

  it('keeps React child keys stable when a branch moves between head and revealed slots', () => {
    const childKeys = (el: ReactNode): string[] => {
      const ul = el as ReactElement<{ children: ReactElement<{ children: [ReactNode, ReactElement<{ children: ReactNode }>] }> }>;
      const innerUl = ul.props.children.props.children[1];
      return Children.toArray(innerUl.props.children)
        .filter((c): c is ReactElement => isValidElement(c))
        .map(c => String(c.key));
    };
    const root = item('root');
    const b1 = item('b1', { branchOf: 'root' });
    const b2 = item('b2', { branchOf: 'root' });
    const b3 = item('b3', { branchOf: 'root' });
    const more = new Map<string, number>([['branch:root', 1]]);
    const before = childKeys(renderForkGroup({ root, branches: [b1, b2, b3], all: [root, b1, b2, b3] }, false, makeCutOpts([root, b1, b2, b3], { more })));
    const after = childKeys(renderForkGroup({ root, branches: [b1, b3, b2], all: [root, b1, b3, b2] }, false, makeCutOpts([root, b1, b3, b2], { more })));
    expect(before.find(k => k.endsWith('$b3'))).toBe(after.find(k => k.endsWith('$b3')));
    expect(before.find(k => k.endsWith('$b2'))).toBe(after.find(k => k.endsWith('$b2')));
  });
});
