// @vitest-environment happy-dom
import { act, createElement, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Draft } from '@acpira/shared/transcript';
import { DraftChips } from './Attachments';
import type { CompletionDismissed } from './Completion';
import { dropCaretFromPoint, endRefDrag } from './inlineDrag';
import { PromptInput } from './PromptInput';
import { useComposerMentions } from './useComposerMentions';
import { ShellLayerContext, useShellLayer } from '../ui/Overlay';

const QUOTE_DRAFT: Draft = {
  kind: 'quote',
  text: 'Zero-friction Session-1 recording avoids interrupting short sprints.',
};

const IMG1: Draft = {
  kind: 'image',
  mimeType: 'image/png',
  data: 'iVBORw0KGgo=',
  name: 'img1',
};

interface MockLayoutOpts {
  hostLeft?: number;
  hostTop?: number;
  hostWidth?: number;
  hostHeight?: number;
  padLeft?: number;
  padTop?: number;
  charWidth?: number;
  lineHeight?: number;
  glyphHeight?: number;
  wrapAt?: number;
  webkitGhostRects?: boolean;
}

function makeRect(left: number, top: number, width: number, height: number): DOMRect {
  return {
    x: left,
    y: top,
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
    toJSON: () => ({}),
  } as DOMRect;
}

function makeRectList(rects: DOMRect[]): DOMRectList {
  const list = Object.assign([...rects], {
    item: (i: number) => rects[i] ?? null,
  });
  return list as unknown as DOMRectList;
}

// Deterministic character-grid layout mock for happy-dom Range.getClientRects() / Element.getBoundingClientRect().
// Supports explicit `\n`, soft wrapping at `wrapAt` columns, UTF-16 surrogate pairs, trailing `\u200b` sentinels,
// and WebKit's 0-width ghost rect prepended at the start of wrapped/newline lines.
function mockMirrorLayout(mirror: HTMLElement, opts: MockLayoutOpts = {}) {
  const hostLeft = opts.hostLeft ?? 20;
  const hostTop = opts.hostTop ?? 40;
  const padLeft = opts.padLeft ?? 12;
  const padTop = opts.padTop ?? 10;
  const charW = opts.charWidth ?? 8;
  const lineH = opts.lineHeight ?? 20;
  const glyphH = opts.glyphHeight ?? 17;
  const wrapAt = opts.wrapAt ?? 200;
  const webkitGhost = opts.webkitGhostRects ?? false;

  mirror.style.paddingLeft = `${padLeft}px`;
  mirror.style.paddingTop = `${padTop}px`;
  mirror.style.lineHeight = `${lineH}px`;

  const collectText = () => {
    const nodes: { node: Text; start: number; len: number }[] = [];
    const walker = mirror.ownerDocument.createTreeWalker(mirror, NodeFilter.SHOW_TEXT);
    let cur: Node | null;
    let pos = 0;
    while ((cur = walker.nextNode())) {
      const t = cur as Text;
      nodes.push({ node: t, start: pos, len: t.data.length });
      pos += t.data.length;
    }
    const full = nodes.map(n => n.node.data).join('');
    return { nodes, full };
  };

  const layoutSlots = (full: string) => {
    const rects = new Map<number, DOMRect[]>();
    let line = 0;
    let col = 0;
    let prevEndX = hostLeft + padLeft;
    let prevLine = 0;
    let justBroke = false;

    for (let i = 0; i < full.length; ) {
      const ch = full[i]!;
      const code = full.charCodeAt(i);
      const isPair = code >= 0xd800 && code <= 0xdbff && i + 1 < full.length;
      const step = isPair ? 2 : 1;

      if (ch === '\n') {
        const y = hostTop + padTop + 1 + line * lineH;
        const x = hostLeft + padLeft + col * charW;
        const r = makeRect(x, y, 0, glyphH);
        const list = webkitGhost && justBroke
          ? [makeRect(prevEndX, hostTop + padTop + 1 + prevLine * lineH, 0, glyphH), r]
          : [r];
        rects.set(i, list);
        prevEndX = x;
        prevLine = line;
        line += 1;
        col = 0;
        justBroke = true;
        i += step;
        continue;
      }

      if (ch === '\u200b') {
        const y = hostTop + padTop + 1 + line * lineH;
        const x = hostLeft + padLeft + col * charW;
        const r = makeRect(x, y, 0, glyphH);
        const list = webkitGhost && justBroke
          ? [makeRect(prevEndX, hostTop + padTop + 1 + prevLine * lineH, 0, glyphH), r]
          : [r];
        rects.set(i, list);
        i += step;
        continue;
      }

      if (col >= wrapAt) {
        prevEndX = hostLeft + padLeft + col * charW;
        prevLine = line;
        line += 1;
        col = 0;
        justBroke = true;
      }

      const w = isPair ? charW * 2 : charW;
      const x = hostLeft + padLeft + col * charW;
      const y = hostTop + padTop + 1 + line * lineH;
      const r = makeRect(x, y, w, glyphH);
      const list = webkitGhost && justBroke
        ? [makeRect(prevEndX, hostTop + padTop + 1 + prevLine * lineH, 0, glyphH), r]
        : [r];
      rects.set(i, list);
      prevEndX = x + w;
      prevLine = line;
      col += isPair ? 2 : 1;
      justBroke = false;
      i += step;
    }
    return { rects, lineCount: line + 1 };
  };

  vi.spyOn(mirror, 'getBoundingClientRect').mockImplementation(() => {
    const { full } = collectText();
    const { lineCount } = layoutSlots(full);
    const width = opts.hostWidth ?? Math.max(320, padLeft * 2 + wrapAt * charW);
    const height = opts.hostHeight ?? (padTop + lineCount * lineH + 4);
    return makeRect(hostLeft, hostTop, width, height);
  });

  const origCreateRange = mirror.ownerDocument.createRange.bind(mirror.ownerDocument);
  vi.spyOn(mirror.ownerDocument, 'createRange').mockImplementation(() => {
    const range = origCreateRange();
    range.getClientRects = () => {
      if (!mirror.contains(range.startContainer)) return makeRectList([]);
      const { nodes, full } = collectText();
      const hit = nodes.find(n => n.node === range.startContainer);
      if (!hit) return makeRectList([]);
      const globalStart = hit.start + range.startOffset;
      const { rects } = layoutSlots(full);
      return makeRectList(rects.get(globalStart) ?? []);
    };
    return range;
  });

  return {
    charX: (col: number) => hostLeft + padLeft + col * charW,
    lineY: (line: number) => hostTop + padTop + 1 + line * lineH + glyphH / 2,
  };
}

function makeDragEvent(type: string, x: number, y: number): Event {
  const ev = new Event(type, { bubbles: true, cancelable: true }) as Event & {
    clientX: number;
    clientY: number;
    dataTransfer: {
      dropEffect: string;
      effectAllowed: string;
      setData: () => void;
      getData: () => string;
      setDragImage: () => void;
    };
  };
  ev.clientX = x;
  ev.clientY = y;
  ev.dataTransfer = {
    dropEffect: 'move',
    effectAllowed: 'move',
    setData: () => {},
    getData: () => '',
    setDragImage: () => {},
  };
  return ev;
}

describe('dropCaretFromPoint geometry', () => {
  let host: HTMLDivElement;

  beforeEach(() => {
    host = document.createElement('div');
    document.body.appendChild(host);
  });

  afterEach(() => {
    host.remove();
    vi.restoreAllMocks();
  });

  it('places mid-sentence drop offsets accurately even when textarea occludes caretPositionFromPoint', () => {
    const mirror = document.createElement('div');
    const ta = document.createElement('textarea');
    const text = 'I am not sure if this is really';
    mirror.textContent = text;
    ta.value = text;
    host.append(mirror, ta);

    // Simulate the exact browser bug where caretPositionFromPoint hits the overlying <textarea> instead of mirror
    const doc = document as unknown as { caretPositionFromPoint?: (x: number, y: number) => CaretPosition | null };
    const orig = doc.caretPositionFromPoint;
    doc.caretPositionFromPoint = () => ({ offsetNode: ta, offset: 0, getClientRect: () => null });
    try {
      const { charX, lineY } = mockMirrorLayout(mirror);

      // Left half of 's' in "sure" (index 9) -> offset 9; right half -> offset 10
      expect(dropCaretFromPoint(mirror, charX(9) + 1, lineY(0), text.length).offset).toBe(9);
      expect(dropCaretFromPoint(mirror, charX(9) + 6, lineY(0), text.length).offset).toBe(10);

      // Between "sure" and "if" (index 13/14)
      expect(dropCaretFromPoint(mirror, charX(14) + 1, lineY(0), text.length).offset).toBe(14);

      // Left padding -> 0, right margin -> textLength
      expect(dropCaretFromPoint(mirror, charX(0) - 8, lineY(0), text.length).offset).toBe(0);
      expect(dropCaretFromPoint(mirror, charX(text.length) + 40, lineY(0), text.length).offset).toBe(text.length);

      // Slightly below descender in bottom padding still tracks X horizontally (does not snap to end)
      expect(dropCaretFromPoint(mirror, charX(5) + 1, lineY(0) + 11, text.length).offset).toBe(5);
    } finally {
      if (orig === undefined) delete doc.caretPositionFromPoint;
      else doc.caretPositionFromPoint = orig;
    }
  });

  it('handles multi-line newlines, empty middle lines, trailing newline sentinel, soft wraps, and WebKit ghost rects', () => {
    const mirror = document.createElement('div');
    const text = 'word1 word2 word3\n\na🎉b\n';
    mirror.append(document.createTextNode(text), document.createTextNode('\u200b'));
    host.append(mirror);

    // wrapAt=12 wraps line 0 ("word1 word2 " on line 0, "word3\n" on line 1), empty line 2, "a🎉b\n" on line 3, trailing empty line 4
    const { charX, lineY } = mockMirrorLayout(mirror, { wrapAt: 12, webkitGhostRects: true });

    // Start of soft-wrapped line 1 ('w' of "word3", index 12) despite WebKit's ghost rect on line 0
    expect(dropCaretFromPoint(mirror, charX(0) + 1, lineY(1), text.length).offset).toBe(12);

    // Right margin of line 1 lands before '\n' (index 17), NOT at end of document
    expect(dropCaretFromPoint(mirror, charX(20), lineY(1), text.length).offset).toBe(17);

    // Empty middle line (index 18)
    const emptyCaret = dropCaretFromPoint(mirror, charX(10), lineY(2), text.length);
    expect(emptyCaret.offset).toBe(18);
    expect(emptyCaret.left).toBe(12);

    // Surrogate pair 🎉 at [20, 22): never lands at 21
    const emojiStart = text.indexOf('🎉');
    expect(dropCaretFromPoint(mirror, charX(1) + 2, lineY(3), text.length).offset).toBe(emojiStart);
    expect(dropCaretFromPoint(mirror, charX(1) + 14, lineY(3), text.length).offset).toBe(emojiStart + 2);

    // Trailing empty line after final '\n' (via '\u200b' sentinel)
    const trailCaret = dropCaretFromPoint(mirror, charX(5), lineY(4), text.length);
    expect(trailCaret.offset).toBe(text.length);
    expect(trailCaret.left).toBe(12);

    // Far below last line snaps to end of text
    expect(dropCaretFromPoint(mirror, charX(0) + 1, lineY(4) + 60, text.length).offset).toBe(text.length);
  });

  it('snaps drops outside atomic pills instead of splitting an existing pill', () => {
    const mirror = document.createElement('div');
    const text = 'See @img1 here';
    mirror.textContent = text;
    host.append(mirror);

    const { charX, lineY } = mockMirrorLayout(mirror);
    const spans = [{ start: 4, end: 9 }];

    // Left half of @img1 snaps to 4; right half snaps to 9
    const leftSnap = dropCaretFromPoint(mirror, charX(5) + 1, lineY(0), text.length, spans);
    expect(leftSnap.offset).toBe(4);
    expect(leftSnap.left).toBe(12 + 4 * 8);

    const rightSnap = dropCaretFromPoint(mirror, charX(7) + 4, lineY(0), text.length, spans);
    expect(rightSnap.offset).toBe(9);
    expect(rightSnap.left).toBe(12 + 9 * 8);
  });
});

function DragComposerHarness({
  initialText,
  initialDrafts = [],
  initialInline = [],
}: {
  initialText: string;
  initialDrafts?: Draft[];
  initialInline?: Draft[];
}) {
  const shellRef = useRef<HTMLDivElement>(null);
  const fieldRef = useRef<HTMLDivElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  useShellLayer(shellRef);

  const [text, setText] = useState(initialText);
  const [drafts, setDrafts] = useState<Draft[]>(initialDrafts);
  const [inline, setInline] = useState<Draft[]>(initialInline);
  const [skills, setSkills] = useState<string[]>([]);
  const [caret, setCaret] = useState(initialText.length);
  const [collapsed] = useState(true);
  const [dismissed, setDismissed] = useState<CompletionDismissed>();

  const mentions = useComposerMentions({
    textarea,
    fieldRef,
    cwd: '/repo',
    text,
    setText,
    drafts,
    setDrafts,
    inline,
    setInline,
    skills,
    setSkills,
    caret,
    setCaret,
    collapsed,
    dismissed,
    setDismissed,
    attachmentsOn: true,
    commands: [],
    contexts: [],
    contextOn: () => false,
    onConsumeContext: () => {},
    offeredOn: false,
    onConsumeOffered: () => {},
    onSearchFiles: async () => [],
    onNotice: () => {},
  });

  return createElement(
    ShellLayerContext.Provider,
    { value: shellRef },
    createElement(
      'div',
      { ref: shellRef },
      createElement(
        'div',
        { ref: fieldRef },
        createElement(DraftChips, {
          drafts,
          skills,
          onMoveToInline: mentions.moveTrayToInline,
          onDropFromInline: mentions.onDropFromInline,
        }),
        createElement(PromptInput, {
          ref: textarea,
          marks: mentions.marks,
          value: text,
          refThumb: mentions.refThumb,
          onRefHover: mentions.onRefHover,
          onRefClick: mentions.onRefClick,
          onRefDragStart: mentions.onRefDragStart,
          onRefDrop: mentions.onRefDrop,
          onChange: e => setText(e.target.value),
        }),
        mentions.overlays,
      ),
    ),
  );
}

describe('Composer quote and inline pill drag-and-drop placement', () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
  });

  afterEach(async () => {
    endRefDrag();
    await act(async () => {
      root.unmount();
    });
    host.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('drops a dragged quote chip mid-sentence instead of always appending to the end', async () => {
    const initial = 'I am not sure if this is really';
    await act(async () => {
      root.render(createElement(DragComposerHarness, { initialText: initial, initialDrafts: [QUOTE_DRAFT] }));
    });

    const chip = host.querySelector<HTMLElement>('.tray-drag-chip[draggable="true"]');
    expect(chip).not.toBeNull();

    // Start dragging the top-tray quote chip — this mounts PromptInput's invisible mirror
    await act(async () => {
      chip!.dispatchEvent(makeDragEvent('dragstart', 30, 10));
    });

    const ta = host.querySelector('textarea')!;
    const promptWrap = ta.parentElement!;
    const mirror = promptWrap.querySelector<HTMLDivElement>('div[aria-hidden="true"]')!;
    expect(mirror).not.toBeNull();

    const { charX, lineY } = mockMirrorLayout(mirror);

    // Drag over & drop right before "if" (index 14 in "I am not sure if this is really")
    const dropX = charX(14) + 1;
    const dropY = lineY(0);
    await act(async () => {
      ta.dispatchEvent(makeDragEvent('dragover', dropX, dropY));
    });
    const caretBar = promptWrap.querySelector<HTMLDivElement>('.prompt-drop-caret');
    expect(caretBar).not.toBeNull();
    expect(caretBar!.style.left).toBe(`${12 + 14 * 8}px`);

    await act(async () => {
      ta.dispatchEvent(makeDragEvent('drop', dropX, dropY));
    });

    expect(ta.value).toBe('I am not sure @[Quote: Zero-friction Session-1 rec…] if this is really');
    expect(host.querySelector('.tray-drag-chip')).toBeNull();
  });

  it('preserves the last dragover drop offset if drop fires with (0, 0) coordinates', async () => {
    const initial = 'I am not sure if this is really';
    await act(async () => {
      root.render(createElement(DragComposerHarness, { initialText: initial, initialDrafts: [QUOTE_DRAFT] }));
    });

    const chip = host.querySelector<HTMLElement>('.tray-drag-chip[draggable="true"]')!;
    await act(async () => {
      chip.dispatchEvent(makeDragEvent('dragstart', 30, 10));
    });

    const ta = host.querySelector('textarea')!;
    const mirror = ta.parentElement!.querySelector<HTMLDivElement>('div[aria-hidden="true"]')!;
    const { charX, lineY } = mockMirrorLayout(mirror);

    await act(async () => {
      ta.dispatchEvent(makeDragEvent('dragover', charX(14) + 1, lineY(0)));
    });
    await act(async () => {
      ta.dispatchEvent(makeDragEvent('drop', 0, 0));
    });

    expect(ta.value).toBe('I am not sure @[Quote: Zero-friction Session-1 rec…] if this is really');
  });

  it('snaps a dropped quote outside an existing inline image pill instead of splitting it', async () => {
    const initial = 'See @img1 here';
    await act(async () => {
      root.render(createElement(DragComposerHarness, {
        initialText: initial,
        initialDrafts: [QUOTE_DRAFT],
        initialInline: [IMG1],
      }));
    });

    const chip = host.querySelector<HTMLElement>('.tray-drag-chip[draggable="true"]')!;
    await act(async () => {
      chip.dispatchEvent(makeDragEvent('dragstart', 30, 10));
    });

    const ta = host.querySelector('textarea')!;
    const mirror = ta.parentElement!.querySelector<HTMLDivElement>('div[aria-hidden="true"]')!;
    const { charX, lineY } = mockMirrorLayout(mirror);

    // Drop over the left half of "@img1" (index 5 inside [4, 9)): must snap to 4 (before @img1)
    await act(async () => {
      ta.dispatchEvent(makeDragEvent('dragover', charX(5) + 1, lineY(0)));
      ta.dispatchEvent(makeDragEvent('drop', charX(5) + 1, lineY(0)));
    });

    expect(ta.value).toBe('See @[Quote: Zero-friction Session-1 rec…] @img1 here');
  });
});
