// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DiffLine, ToolCallBlock } from '@acpira/shared/transcript';
import { collectTextMatches } from '../chat/chatMatches';
import { ToolCall } from '../chat/ToolCall';
import { ToolGroup } from '../chat/ToolGroup';
import { setLocale } from '../i18n';
import { Collapsible, LazyPanelContext } from '../ui/Collapsible';
import { FOLD_MOTION_MS } from '../ui/foldMotion';
import { DiffSearchActiveContext } from '../markdown/fileLinks';

const highlightCalls = vi.hoisted(() => ({ count: 0 }));

vi.mock('../markdown/diffHighlight', async importOriginal => {
  const actual = await importOriginal<typeof import('../markdown/diffHighlight')>();
  return {
    ...actual,
    requestDiffHighlight: vi.fn(async (lines: DiffLine[]) => {
      highlightCalls.count++;
      return lines.map((line, i) => ({
        ...line,
        newLine: i + 1,
        tokens: [{ text: line.kind === 'hunk' ? line.text : line.text.slice(1), dark: '#569CD6', light: '#0000FF' }],
      }));
    }),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
setLocale('en');

function makeLargeDiff(count: number): DiffLine[] {
  return Array.from({ length: count }, (_, i) => ({
    kind: i % 5 === 0 ? 'del' : 'add',
    text: `${i % 5 === 0 ? '-' : '+'}const marker_${i} = "line_${i}_payload";`,
    ...(i % 5 === 0 ? { oldLine: i + 1 } : { newLine: i + 1 }),
  }));
}

describe('chat diff windowing and lazy mounting', () => {
  const origIO = globalThis.IntersectionObserver;

  afterEach(() => {
    globalThis.IntersectionObserver = origIO;
    highlightCalls.count = 0;
  });

  it('windows large chat diffs, exposes all lines to ChatFind without duplicating width keepers, and caches highlights across remounts', async () => {
    const callbacks: IntersectionObserverCallback[] = [];
    globalThis.IntersectionObserver = class {
      constructor(cb: IntersectionObserverCallback) {
        callbacks.push(cb);
      }
      observe(target: Element) {
        // Trigger visibility on the diff surface so syntax highlighting runs, while keeping chunk entries untouched until scrolled.
        if (target.classList.contains('diff-surface')) {
          callbacks.at(-1)?.([{ target, isIntersecting: true, boundingClientRect: { height: 350 } } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
        }
      }
      unobserve() {}
      disconnect() {}
      takeRecords() { return []; }
      root = null;
      rootMargin = '0px';
      thresholds = [0];
    } as unknown as typeof IntersectionObserver;

    const { DiffBlock } = await import('../markdown/CodeBlock');
    const lines = makeLargeDiff(200);
    const source = { path: 'src/big.tsx', omitted: true as const };
    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);

    try {
      await act(async () => {
        root.render(createElement(DiffSearchActiveContext.Provider, { value: false },
          createElement(DiffBlock, { lines, source, path: 'src/big.tsx' })));
      });

      // Only the first two 40-row chunks mount initially; off-screen chunks keep aria-hidden width keepers.
      expect(host.querySelectorAll('.diff-row')).toHaveLength(80);
      expect(host.querySelectorAll('[data-pending]')).toHaveLength(3);
      expect(highlightCalls.count).toBe(1);
      expect(host.querySelectorAll('.diff-source > span').length).toBeGreaterThan(0);

      // Off-screen width keepers never leak into DOM text search, and enabling ChatFind mounts all 200 rows.
      expect(collectTextMatches(host, 'marker_180')).toHaveLength(0);
      await act(async () => {
        root.render(createElement(DiffSearchActiveContext.Provider, { value: true },
          createElement(DiffBlock, { lines, source, path: 'src/big.tsx' })));
      });
      expect(host.querySelectorAll('.diff-row')).toHaveLength(200);
      expect(collectTextMatches(host, 'marker_180 =')).toHaveLength(1);
      expect(collectTextMatches(host, 'marker_10 =')).toHaveLength(1);

      // Closing and reopening remounts already coloured from cache without another worker request.
      await act(async () => { root.render(null); });
      await act(async () => {
        root.render(createElement(DiffSearchActiveContext.Provider, { value: false },
          createElement(DiffBlock, { lines, source, path: 'src/big.tsx' })));
      });
      expect(host.querySelectorAll('.diff-row')).toHaveLength(80);
      expect(host.querySelectorAll('.diff-source > span').length).toBeGreaterThan(0);
      expect(highlightCalls.count).toBe(1);
    } finally {
      act(() => root.unmount());
      host.remove();
    }
  });

  it('mounts the first rows with an opening fold and the rest, in place, once it rests', async () => {
    const { DiffBlock } = await import('../markdown/CodeBlock');
    const lines = makeLargeDiff(60);
    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);
    const render = (open: boolean) => act(async () => {
      root.render(createElement(LazyPanelContext.Provider, { value: true },
        createElement(Collapsible.Section, { open }, createElement(DiffBlock, { lines, path: 'src/mid.tsx' }))));
    });
    vi.useFakeTimers();
    try {
      await render(false);
      await render(true);
      const first = [...host.querySelectorAll('.diff-row')];
      expect(first).toHaveLength(24);
      // The box standing in for the rest holds their height, so the panel opens to its final size
      expect(host.querySelector<HTMLElement>('[data-pending]')?.style.getPropertyValue('--diff-block-rows')).toBe('36');
      await act(async () => { vi.advanceTimersByTime(FOLD_MOTION_MS); });
      const all = [...host.querySelectorAll('.diff-row')];
      expect(all).toHaveLength(60);
      expect(first.every((row, i) => row === all[i])).toBe(true);
      expect(host.querySelector('[data-pending]')).toBeNull();
    } finally {
      vi.useRealTimers();
      act(() => root.unmount());
      host.remove();
    }
  });

  it('keeps closed diff bodies unmounted inside live running edit calls and edit groups', () => {
    const lines = makeLargeDiff(160);
    const liveEditA: ToolCallBlock = {
      type: 'tool_call',
      id: 'edit-a',
      kind: 'edit',
      verb: 'Editing',
      target: 'src/a.tsx',
      status: 'completed',
      locations: [{ path: 'src/a.tsx' }],
      diffStat: { add: 128, del: 32 },
      content: { type: 'diff', lines },
    };
    const liveEditB: ToolCallBlock = {
      ...liveEditA,
      id: 'edit-b',
      target: 'src/b.tsx',
      status: 'in_progress',
      locations: [{ path: 'src/b.tsx' }],
    };

    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);
    try {
      // Simulate a live turn where LazyPanelContext is false.
      act(() => {
        root.render(createElement(LazyPanelContext.Provider, { value: false },
          createElement('div', null,
            createElement(ToolCall, { block: liveEditB }),
            createElement(ToolGroup, { kind: 'edit', blocks: [liveEditA, liveEditB] }),
          )));
      });
      expect(host.querySelectorAll('.diff-row')).toHaveLength(0);

      // Opening the running edit group reveals file headers without mounting closed file diffs.
      const triggers = host.querySelectorAll<HTMLButtonElement>('button[aria-expanded]');
      act(() => { triggers[1]!.click(); });
      expect(host.textContent).toContain('a.tsx');
      expect(host.textContent).toContain('b.tsx');
      expect(host.querySelectorAll('.diff-row')).toHaveLength(0);
    } finally {
      act(() => root.unmount());
      host.remove();
    }
  });
});
