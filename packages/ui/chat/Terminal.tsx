import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { flushSync } from 'react-dom';
import { ChevronDown } from 'lucide-react';
import type { ToolCallBlock } from '@acpira/shared/transcript';
import { useScrollFade } from '../ui/useScrollFade';
import { scrollbarRoom } from '../ui/scrollbarRoom';
import { cn } from '../ui/cn';
import { OutputCopy } from '../markdown/OutputCopy';
import { Prose } from '../markdown/Prose';
import { looksLikeMarkdown } from './markdownGuess';
import { t } from '../i18n';
import { isPaneResizing, notifyScrollerRewrap, onPaneResizeEnd, reanchorScrollers } from '../ui/paneResize';

// Like CodeSurface, keep the gutter inside the bottom inset. In compact mode the gutter is taller
// than command-y, so match it on both sides. A share capture drops the bottom override with the bar.
const TERMINAL_INSET = '[--terminal-y:max(--theme(--spacing-command-y_inline),var(--scrollbar-thin))] py-(--terminal-y)';
export const TERMINAL_INSET_BAR = 'pb-[calc(var(--terminal-y)-var(--scrollbar-thin))]';

// Command output (Codex-style "Shell" card). The row above names the program only; the full command heads the card behind a
// muted `$` when `command` is given, and the output area below sticks to the bottom while running until the user scrolls up
// inside it. Height is capped by --code-output-max.
export function TerminalOutput({ block, command }: { block: ToolCallBlock; command?: string }) {
  const text = outputOf(block);
  const follow = outputFollows(block);
  // A lost observation can resume. Keep a live pane's line boundaries through reconnect and
  // completion so appends do not replace the selected text. A fresh open can group settled lines.
  const mayAppend = follow || block.observation === 'unknown';
  const [byLine, setByLine] = useState(mayAppend);
  if (mayAppend && !byLine) setByLine(true);
  const lines = useMemo(() => text && terminalLines(text, byLine), [text, byLine]);
  if (!text && !command) return null;
  return (
    <div className="group/code-output code-output terminal-surface">
      {/* The copy button belongs to the whole card (top-right corner), not to the output pane under the command */}
      {text && <OutputCopy text={text} label={t('code.copyOutput')} />}
      {command && <CommandPrompt command={command} />}
      {/* Output under the command keeps only a half gap above it */}
      {text && <OutputPane text={text} follow={follow} label={t('code.commandOutput')}
        className={cn('terminal-scroll whitespace-pre overflow-x-scroll', TERMINAL_INSET, TERMINAL_INSET_BAR, command && 'pt-gap-half')}>
        {/* The inline-block wrapper and tail keep WebKit from appending an
            extra newline when selecting the whole pane. Carry its end padding past the longest line. */}
        <span className="inline-block w-max min-w-full box-content pe-command-x -me-command-x">
          {lines}
        </span>
      </OutputPane>}
    </div>
  );
}

// Keep npm banners and leading checkmarks styled. Plain preformatted lines can share a single
// block, avoiding thousands of elements on the first frame of a long command's reveal.
const banner = /^(?:> |Done in )/;
const passed = /^\s*✓/;
function terminalLines(text: string, byLine: boolean) {
  const lines = text.trimEnd().split('\n');
  const out: ReactNode[] = [];
  for (let i = 0; i < lines.length;) {
    const start = i;
    const line = lines[i++]!;
    const muted = banner.test(line);
    let content: ReactNode = line;
    if (passed.test(line)) {
      const check = line.indexOf('✓');
      content = <>{line.slice(0, check)}<span className="text-ok">✓</span>{line.slice(check + 1)}</>;
    } else if (!byLine && !muted) {
      while (i < lines.length && !banner.test(lines[i]!) && !passed.test(lines[i]!)) i++;
      if (i > start + 1) content = lines.slice(start, i).join('\n');
    }
    out.push(<span key={start} className={cn('block last:inline-block', muted && 'text-fg-3')}>
      {content}{i < lines.length ? '\n' : ''}
    </span>);
  }
  return out;
}

// Format compact JSON objects and arrays as plain 2-space indented monochrome text; leaves other text untouched.
export function prettyJsonBody(text: string): string {
  const trimmed = text.trim();
  if (!trimmed.startsWith('{') && !trimmed.startsWith('[')) return text;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (typeof parsed === 'object' && parsed !== null) return JSON.stringify(parsed, null, 2);
  } catch { /* plain text or truncated JSON stays verbatim */ }
  return text;
}

// Text a non-command tool returned (MCP results, background task reports, …) in the command card's frame and padding.
// Unlike terminal output it wraps: these are `key: value` reports, JSON and prose, not column-aligned logs, and a horizontal
// scrollbar under a short report cost more than it saved. A wrapped line hangs under its own start
export function ToolOutput({ block, text = '', input }: { block: ToolCallBlock; text?: string; input?: string }) {
  const body = text ? unfence(text.trimEnd()) : '';
  const hasInput = !!input?.trim();
  const hasBody = !!body.trim();
  const shown = useMemo(() => (hasBody && block.kind !== 'fetch' ? prettyJsonBody(body) : body), [body, hasBody, block.kind]);
  if (!hasInput && !hasBody) return null;
  // Fetched pages and web search summaries are usually markdown: render them like a message, inside the same capped card.
  // The engine already cuts each text item to TOOL_OUTPUT_MAX, so the rendered document stays bounded
  if (!hasInput && block.kind === 'fetch' && looksLikeMarkdown(body)) return <FetchMarkdown block={block} text={body} />;
  return (
    <div className="group/code-output code-output">
      {hasInput && (
        <pre aria-label={t('code.toolInput')} className="mcp-input scroll-thin m-0 overflow-auto px-command-x py-command-y font-mono text-mono text-fg-3">
          {input}
        </pre>
      )}
      {hasBody && (
        <OutputPane text={shown} follow={outputFollows(block)} label={t('code.toolOutput')} copyLabel={t('code.copyToolOutput')} className="tool-output">
          {shown.split('\n').map((line, index) => <span key={index} className="tool-output-line">{line || ' '}</span>)}
        </OutputPane>
      )}
    </div>
  );
}

// A body that is one fenced block and nothing else (Claude wraps tool errors as "```\nRequest was aborted.\n```") shows
// its inner text: rendered as markdown it became a code block with its own copy button inside the card's
const WHOLE_FENCE = /^(`{3,}|~{3,})[^\n`]*\n([\s\S]*?)\n?\1[ \t]*$/;
export function unfence(text: string): string {
  const match = WHOLE_FENCE.exec(text.trim());
  if (!match) return text;
  const [, marker = '', inner = ''] = match;
  // A second fence of the same marker inside means several blocks, not one
  return inner.includes(marker) ? text : inner.trimEnd();
}

// Markdown body of a fetch tool. The TextBlock is memoized on the text so Prose's memo holds across unrelated re-renders
function FetchMarkdown({ block, text }: { block: ToolCallBlock; text: string }) {
  const doc = useMemo(() => ({ type: 'text' as const, markdown: text }), [text]);
  return (
    <div className="group/code-output code-output">
      <OutputPane text={text} follow={outputFollows(block)} label={t('code.toolOutput')} copyLabel={t('code.copyToolOutput')} prose>
        <Prose block={doc} />
      </OutputPane>
    </div>
  );
}

// Live output sticks to the bottom; an announced call that is only waiting has nothing to follow yet
const outputFollows = (block: ToolCallBlock) =>
  block.observation !== 'unknown' && (block.status === 'in_progress' || block.status === 'pending');

// The scrolling output area both cards share: capped by --code-output-max with edge fades, a copy button on hover when
// `copyLabel` is given (the command card puts its own at the card corner instead), and while `follow` it sticks to the
// bottom until the user scrolls up inside it
// `prose` swaps the monospace <pre> for a block container that hosts rendered markdown
export function OutputPane({ text, follow, label, copyLabel, className, prose = false, children }: {
  text: string; follow: boolean; label: string; copyLabel?: string; className?: string; prose?: boolean; children: ReactNode;
}) {
  const ref = useRef<HTMLElement>(null);
  const fade = useScrollFade<HTMLElement>();
  const setRef = useCallback((element: HTMLElement | null) => {
    ref.current = element;
    const unfade = fade(element);
    const unroom = element?.classList.contains('overflow-x-scroll') ? undefined : scrollbarRoom(element);
    return () => { unfade?.(); unroom?.(); };
  }, [fade]);
  const pinned = useRef(true);
  useEffect(() => {
    const el = ref.current;
    if (el && follow && pinned.current) el.scrollTop = el.scrollHeight;
  }, [text, follow]);
  const Pane = prose ? 'div' : 'pre';
  const pane = (
    <Pane
      ref={setRef}
      tabIndex={0}
      aria-label={label}
      onScroll={e => { const el = e.currentTarget; pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24; }}
      className={cn('scroll-fade scroll-thin m-0 max-h-code-output overflow-auto px-command-x py-command-y [overflow-anchor:none]',
        prose ? 'min-w-0' : 'font-mono text-mono text-fg-2', className)}
    >
      {children}
    </Pane>
  );
  // Only allocate a positioning wrapper when OutputCopy is actually mounted on this pane.
  return copyLabel ? (
    <div className="relative min-w-0">
      <OutputCopy text={text} label={copyLabel} />
      {pane}
    </div>
  ) : pane;
}

interface PromptEntry {
  wrap: HTMLElement;
  live: HTMLElement;
  getToggle: () => HTMLButtonElement | null;
  command: string;
  // Separate first-mount measurement from resize re-measurement so a rapid second drag never
  // bypasses drag deferral or per-frame probe budgets.
  measured: boolean;
  width: number;
  cut: number;
  expanded: boolean;
  setCut: (next: number) => void;
}

interface PromptStyleMetrics { line: number; limit: number; fontSize: number }

// Ultra-conservative pure-JS single-line fast-path: guarantees `$ ` + `command` fits strictly on line 1 without
// wrapping (making word-wrap expansion impossible). Rejects all ASCII control chars (`\n`, `\r`, `\t`, etc.) and uses
// a conservative 1.5em width factor for non-ASCII glyphs (covering wide CJK and BMP emoji/symbols). Longer commands
// that still fit within `limit` lines fall through to the clean-layout `live.offsetHeight` check with zero probe work.
export function fitsSingleLineFast(command: string, width: number, fontSize: number, limit: number): boolean {
  if (!(width > 0) || !(fontSize > 0) || !(limit >= 1)) return false;
  if (command.length === 0) return true;
  if (command.length > 300 || /[\x00-\x1f]/.test(command)) return false;
  const charFactor = /[^\x20-\x7e]/.test(command) ? 1.5 : 0.72;
  const maxChars = Math.floor((width * 0.9) / (fontSize * charFactor)) - 2;
  return command.length <= maxChars;
}

// One shared ResizeObserver across all mounted CommandPrompt instances. Batches every newly mounted or resized command
// in two phases post-layout (Phase 1: cached typography + width fast-path + live offsetHeight reads on clean layout;
// Phase 2: probe binary search only for overflowing commands; Phase 3: single flushSync before paint so truncated
// commands never flash unclipped).
const promptEntries = new WeakMap<Element, PromptEntry>();
let promptResizeObserver: ResizeObserver | undefined;
let observingPrompt = false;
// Overflowing commands resized during an active splitter drag or a large post-drag unfreeze batch wait here
// and drain under a small per-frame time budget so probe binary-search never stalls a drag or release frame.
const deferredPrompts = new Set<PromptEntry>();
let deferredPromptFrame = 0;
let subscribedPromptEnd = false;
const PROMPT_BUDGET_MS = 3.5;

function readPromptMetrics(el: HTMLElement): PromptStyleMetrics {
  const style = getComputedStyle(el);
  return {
    line: Number.parseFloat(style.lineHeight),
    limit: Number.parseInt(style.getPropertyValue('--command-prompt-lines'), 10),
    fontSize: Number.parseFloat(style.fontSize),
  };
}

function rescuePromptFocus(item: PromptEntry, nextCut: number) {
  if (nextCut < item.command.length || typeof document === 'undefined') return;
  const toggle = item.getToggle();
  if (!toggle || document.activeElement !== toggle) return;
  // Move focus to the owning tool disclosure trigger (or thread scroller) before the chevron button unmounts.
  const fallback = item.wrap.closest('.action-details')?.querySelector<HTMLElement>(':scope > button, :scope > div > button')
    ?? item.wrap.closest<HTMLElement>('[data-thread], [data-subagent-thread]');
  fallback?.focus({ preventScroll: true });
}

function commitPromptUpdates(
  updates: readonly { item: PromptEntry; next: number; initial: boolean }[],
  sync: boolean,
) {
  if (!updates.length) return;
  const resizedWraps: Element[] = [];
  for (const { item, next, initial } of updates) {
    rescuePromptFocus(item, next);
    if (!initial) resizedWraps.push(item.wrap);
  }
  if (resizedWraps.length) notifyScrollerRewrap(resizedWraps);
  const commit = () => {
    for (const { item, next } of updates) {
      item.cut = next;
      item.setCut(next);
    }
  };
  if (sync) flushSync(commit);
  else commit();
  // Compensate reading anchors pre-paint whenever a resize cut changes line count above the reader.
  if (resizedWraps.length) reanchorScrollers(resizedWraps);
}

// Reuse one transient probe element across all CommandPrompt measurements instead of keeping a permanently
// mounted position:absolute RenderLayer inside every open command card.
let sharedProbeEl: HTMLDivElement | undefined;
function measureWithTransientProbe(
  wrap: HTMLElement,
  command: string,
  line: number,
  limit: number,
  fontSize: number,
  wholeCheckedOverflow: boolean,
  knownWidth: number,
): number {
  if (!sharedProbeEl) {
    sharedProbeEl = document.createElement('div');
    sharedProbeEl.className = 'command-prompt-text command-prompt-probe';
    sharedProbeEl.setAttribute('aria-hidden', 'true');
  }
  const prevPos = wrap.style.position;
  wrap.style.position = 'relative';
  wrap.appendChild(sharedProbeEl);
  try {
    return fitCommandWithMetrics(sharedProbeEl, command, line, limit, fontSize, wholeCheckedOverflow, knownWidth);
  } finally {
    sharedProbeEl.remove();
    wrap.style.position = prevPos;
  }
}

function drainDeferredPrompts() {
  deferredPromptFrame = 0;
  if (isPaneResizing() || !deferredPrompts.size) return;
  const metricsByShell = new Map<Element | null, PromptStyleMetrics>();
  const updates: { item: PromptEntry; next: number; initial: boolean }[] = [];
  const start = performance.now();
  let processed = 0;

  for (const item of [...deferredPrompts]) {
    if (processed > 0 && performance.now() - start >= PROMPT_BUDGET_MS) break;
    deferredPrompts.delete(item);
    processed++;
    if (!item.wrap.isConnected || !item.live.isConnected) continue;
    const width = item.wrap.clientWidth;
    if (!(width > 0) || width === item.width) continue;
    item.measured = true;
    item.width = width;
    const shell = item.live.closest('.acp-shell');
    let metrics = metricsByShell.get(shell);
    if (!metrics) {
      metrics = readPromptMetrics(item.live);
      metricsByShell.set(shell, metrics);
    }
    const { line, limit, fontSize } = metrics;
    if (!(line > 0) || !Number.isFinite(limit) || fitsSingleLineFast(item.command, width, fontSize, limit)) {
      if (item.cut !== item.command.length) updates.push({ item, next: item.command.length, initial: false });
      continue;
    }
    const unclipped = item.cut >= item.command.length;
    if (!item.live.style.height && (unclipped || item.expanded)) {
      if (Math.round(item.live.offsetHeight / line) <= limit) {
        if (!unclipped) updates.push({ item, next: item.command.length, initial: false });
        continue;
      }
      const next = measureWithTransientProbe(item.wrap, item.command, line, limit, fontSize, unclipped, width);
      if (next !== item.cut) updates.push({ item, next, initial: false });
    } else {
      const next = measureWithTransientProbe(item.wrap, item.command, line, limit, fontSize, false, width);
      if (next !== item.cut) updates.push({ item, next, initial: false });
    }
  }

  commitPromptUpdates(updates, true);
  if (deferredPrompts.size && typeof requestAnimationFrame === 'function') {
    deferredPromptFrame = requestAnimationFrame(drainDeferredPrompts);
  }
}

function scheduleDeferredPrompts() {
  if (deferredPromptFrame || !deferredPrompts.size || isPaneResizing()) return;
  if (typeof requestAnimationFrame === 'function') {
    deferredPromptFrame = requestAnimationFrame(drainDeferredPrompts);
  } else {
    drainDeferredPrompts();
  }
}

function flushPromptResizeBatch(entries: readonly ResizeObserverEntry[]) {
  const resizing = isPaneResizing();
  const metricsByShell = new Map<Element | null, PromptStyleMetrics>();
  const needsProbe: { item: PromptEntry; metrics: PromptStyleMetrics; wholeCheckedOverflow: boolean }[] = [];
  const updates: { item: PromptEntry; next: number; initial: boolean }[] = [];
  let deferredAny = false;

  // Phase 1: pure reads across all dirty entries before any probe DOM mutation.
  for (const entry of entries) {
    const item = promptEntries.get(entry.target);
    if (!item) continue;
    const width = entry.contentRect.width;
    if (!(width > 0) || width === item.width) continue;
    const initial = !item.measured;
    // Defer every resize of an already-mounted command out of deep ResizeObserver into rAF (drainDeferredPrompts):
    // 1) During an active splitter drag, avoids binary-search probe layouts and flushSync on drag frames.
    // 2) After drag/unfreeze, running flushSync inside a deep ResizeObserver shrinks height below ancestor
    //    [data-thread-body]'s lastReportedSize while the spec depth rule blocks ancestor RO delivery until
    //    the next frame, poisoning WebKit's body RO state and causing 1-line vertical bounces on subsequent frames.
    if (!initial) {
      deferredPrompts.add(item);
      deferredAny = true;
      continue;
    }
    deferredPrompts.delete(item);
    item.measured = true;
    item.width = width;
    const shell = item.live.closest('.acp-shell');
    let metrics = metricsByShell.get(shell);
    if (!metrics) {
      metrics = readPromptMetrics(item.live);
      metricsByShell.set(shell, metrics);
    }
    const { line, limit, fontSize } = metrics;
    if (!(line > 0) || !Number.isFinite(limit)) {
      if (item.cut !== item.command.length) updates.push({ item, next: item.command.length, initial: true });
      continue;
    }
    if (fitsSingleLineFast(item.command, width, fontSize, limit)) {
      if (item.cut !== item.command.length) updates.push({ item, next: item.command.length, initial: true });
      continue;
    }
    const unclipped = item.cut >= item.command.length;
    if (!item.live.style.height && (unclipped || item.expanded)) {
      if (Math.round(item.live.offsetHeight / line) <= limit) {
        if (!unclipped) updates.push({ item, next: item.command.length, initial: true });
        continue;
      }
      needsProbe.push({ item, metrics, wholeCheckedOverflow: unclipped });
      continue;
    }
    needsProbe.push({ item, metrics, wholeCheckedOverflow: false });
  }

  // Phase 2: initial mounts always complete before paint so newly opened commands never flash unclipped.
  for (const { item, metrics, wholeCheckedOverflow } of needsProbe) {
    const next = measureWithTransientProbe(item.wrap, item.command, metrics.line, metrics.limit, metrics.fontSize, wholeCheckedOverflow, item.width);
    if (next !== item.cut) updates.push({ item, next, initial: true });
  }
  if (deferredAny && !resizing) scheduleDeferredPrompts();

  // Phase 3: apply initial cuts synchronously before paint (guarding against synchronous mock RO during observe()).
  commitPromptUpdates(updates, !observingPrompt);
}

function observePromptResize(el: Element, entry: PromptEntry): () => void {
  if (typeof ResizeObserver === 'undefined') return () => {};
  promptEntries.set(el, entry);
  promptResizeObserver ??= new ResizeObserver(flushPromptResizeBatch);
  if (!subscribedPromptEnd) {
    subscribedPromptEnd = true;
    onPaneResizeEnd(scheduleDeferredPrompts);
  }
  observingPrompt = true;
  try { promptResizeObserver.observe(el); }
  finally { observingPrompt = false; }
  return () => {
    deferredPrompts.delete(entry);
    if (promptEntries.get(el) === entry) promptEntries.delete(el);
    promptResizeObserver?.unobserve(el);
  };
}

// The full command, cut to --command-prompt-lines until expanded. Wrapped and heredoc lines hang under the command, not the `$`.
// One chevron follows the text in both states (down while cut, up once open); the cut point is measured so text and chevron
// share the last visible line. Height animates between the two states (off under motion=none / reduced motion).
function CommandPrompt({ command }: { command: string }) {
  const [expanded, setExpanded] = useState(false);
  // Characters shown while collapsed; the whole command when it fits
  const [cut, setCut] = useState(command.length);
  const ref = useRef<HTMLDivElement>(null);
  const toggleBtn = useRef<HTMLButtonElement>(null);
  const from = useRef<number | null>(null);
  const entryRef = useRef<PromptEntry | undefined>(undefined);
  if (entryRef.current) {
    entryRef.current.cut = cut;
    entryRef.current.expanded = expanded;
  }
  useLayoutEffect(() => {
    const live = ref.current;
    const wrap = live?.parentElement;
    if (!live || !wrap) return;
    if (typeof ResizeObserver === 'undefined') {
      if (wrap.clientWidth) {
        const metrics = readPromptMetrics(live);
        if (metrics.line > 0 && Number.isFinite(metrics.limit)) {
          setCut(measureWithTransientProbe(wrap, command, metrics.line, metrics.limit, metrics.fontSize, false, wrap.clientWidth));
        }
      }
      return;
    }
    const entry: PromptEntry = {
      wrap, live, getToggle: () => toggleBtn.current,
      command, measured: false, width: -1, cut, expanded, setCut,
    };
    entryRef.current = entry;
    const unobserve = observePromptResize(wrap, entry);
    return () => {
      if (entryRef.current === entry) entryRef.current = undefined;
      unobserve();
    };
  }, [command]);
  // Runs after the text swapped: grow or shrink from the height it had before the toggle
  useLayoutEffect(() => {
    const el = ref.current;
    const start = from.current;
    from.current = null;
    if (!el || start === null || !Number.parseFloat(getComputedStyle(el).transitionDuration)) return;
    // Natural height first: under a fixed height scrollHeight never reports less than that height
    el.style.height = '';
    const end = el.scrollHeight;
    el.style.height = `${start}px`;
    void el.offsetHeight;
    el.style.height = `${end}px`;
  }, [expanded]);
  const toggle = () => {
    from.current = ref.current?.offsetHeight ?? null;
    setExpanded(!expanded);
  };
  const clipped = cut < command.length;
  const shown = expanded || !clipped ? command : command.slice(0, cut).trimEnd() + (command[cut] === '\n' ? '' : '…');
  const label = expanded ? t('code.commandCollapse') : t('code.commandExpand');
  return (
    <div className="command-prompt px-command-x pt-command-y font-mono text-mono text-fg-3 last:pb-command-y">
      <div className="min-w-0">
        <div ref={ref} className="command-prompt-text"
          onTransitionEnd={e => { if (e.target === e.currentTarget) e.currentTarget.style.height = ''; }}>
          <span className="select-none" aria-hidden="true">$ </span>{shown}
          {clipped && <button ref={toggleBtn} type="button" aria-expanded={expanded} title={label} aria-label={label} onClick={toggle}
            className="command-prompt-toggle ml-gap-half inline-flex align-middle">
            <ChevronDown className="command-prompt-chevron size-3" strokeWidth={1.75} data-open={expanded || undefined} />
          </button>}
        </div>
      </div>
    </div>
  );
}

// Exact upper bound on the clipped prefix length: any prefix extending past the `limit`-th newline puts the trailing
// ellipsis + toggle chevron onto line `limit + 1`, so it can never fit within `limit` lines.
export function commandNewlineBound(command: string, limit: number): number {
  if (limit <= 0) return 0;
  let seen = 0;
  for (let at = command.indexOf('\n'); at >= 0; at = command.indexOf('\n', at + 1)) {
    if (++seen === limit) return at;
  }
  return command.length;
}

function fitCommandWithMetrics(
  probe: HTMLElement,
  command: string,
  line: number,
  limit: number,
  fontSize: number,
  wholeCheckedOverflow: boolean,
  knownWidth?: number,
): number {
  const text = document.createTextNode('');
  const tail = document.createElement('span');
  tail.className = 'command-prompt-toggle ml-gap-half inline-flex align-middle';
  tail.innerHTML = '<span class="inline-block size-3"></span>';
  probe.replaceChildren('$ ', text, tail);
  const fits = (length: number, suffix: string) => {
    text.data = command.slice(0, length) + suffix;
    return Math.round(probe.offsetHeight / line) <= limit;
  };
  if (!wholeCheckedOverflow) {
    tail.hidden = true;
    const whole = fits(command.length, '');
    tail.hidden = false;
    if (whole) return probe.replaceChildren(), command.length;
  }
  let low = 0;
  let high = commandNewlineBound(command, limit);
  // For huge single-line commands without newlines, probe a conservative width-derived bound once to avoid laying out
  // multi-KB prefixes on the first binary-search iterations (exact: narrows `high` if it overflows, or raises `low`).
  const width = knownWidth ?? probe.clientWidth;
  if (fontSize > 0 && width > 0) {
    const guess = Math.ceil((width / Math.max(fontSize * 0.35, 3)) * limit) + 32;
    if (guess > 0 && guess < high) {
      if (fits(guess, '…')) low = guess;
      else high = guess - 1;
    }
  }
  while (low < high) {
    const mid = Math.ceil((low + high) / 2);
    if (fits(mid, '…')) low = mid;
    else high = mid - 1;
  }
  probe.replaceChildren();
  return low;
}

// Longest prefix of `command` that, followed by an ellipsis and the chevron, stays within --command-prompt-lines on the
// probe (an invisible copy of the text box at the same width). Returns the full length when the whole command fits.
export function fitCommand(probe: HTMLElement, command: string, live?: HTMLElement, unclipped = false, expanded = false): number {
  const { line, limit, fontSize } = readPromptMetrics(live ?? probe);
  if (!(line > 0) || !Number.isFinite(limit)) return command.length;
  // Fast-path: when the visible element currently shows the full command at natural height, check its already-laid-out
  // height before mutating `probe`. If unclipped (no chevron), that check is exact in both directions; if expanded
  // (with chevron), fitting with the chevron guarantees fitting without it.
  let wholeCheckedOverflow = false;
  if (live && !live.style.height && (unclipped || expanded)) {
    const liveFits = Math.round(live.offsetHeight / line) <= limit;
    if (liveFits) return command.length;
    if (unclipped) wholeCheckedOverflow = true;
  }
  return fitCommandWithMetrics(probe, command, line, limit, fontSize, wholeCheckedOverflow);
}

function outputOf(b: ToolCallBlock): string {
  // Several text items in wire order render as one output stream
  if (b.contents?.length) {
    const texts = b.contents.filter((c): c is Extract<typeof c, { type: 'text' }> => c.type === 'text');
    if (texts.length) return texts.map(c => c.text).join('\n');
  }
  const c = b.content;
  if (!c) return '';
  if (c.type === 'text') return c.text;
  if (c.type === 'list') return c.items.join('\n');
  if (c.type === 'diff') return c.lines.map(l => l.text).join('\n');
  return '';
}
