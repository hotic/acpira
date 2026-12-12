import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { AnimateOptions } from 'streamdown';
import type { TextBlock } from '@acpira/shared/transcript';
import { useAppearance } from '../appearance';

// Reveal pacing: the visible text advances at the agent's measured throughput (characters per ms, a time-weighted
// EMA that counts stalls too), so a burst after a pause plays at the speed the stream has been running at instead
// of all at once. Lag beyond `lagMs` raises the target speed proportionally (never above `maxLagMs` of backlog),
// the actual speed eases toward the target over `easeMs`, and `finishMs` flushes the rest once the stream ends.
export interface StreamPace { tickMs: number; lagMs: number; maxLagMs: number; easeMs: number; windowMs: number; finishMs: number }
export interface StreamMotion { pace: StreamPace | false; animation: AnimateOptions }

// Per-glyph entrance on top of the pacing: the pacing already spreads the text over time, so the graphemes of
// one tick start together (no stagger). A stagger schedules glyphs ahead of the clock, and streamdown clamps
// each new render pass to `maxBacklogMs` ahead: a burst then let a later block start fading in while an earlier
// block was still waiting, i.e. text appearing out of order. The entrance is short to keep the leading edge crisp.
// The CSS side (`--stream-char-duration` in tokens.css, `sd-acpGlyph` in motion.css) owns the actual duration.
export const STREAM_STAGGER_MS = 0;
export const STREAM_BACKLOG_MS = 48;
export const STREAM_DURATION_MS = 180;
// Chosen in lab/stream-pace.preview.html: a 500 ms lag budget covers agents that push 30–60 characters about
// twice a second (Devin, Grok) without pauses; 66 ms (15 Hz) pacing still overlaps 2.7x with the 180 ms glyph fade
// while substantially reducing WebKit layouts, tile paints and IOSurface reallocations during sustained streaming.
export const STREAM_PACE: StreamPace = { tickMs: 66, lagMs: 500, maxLagMs: 1500, easeMs: 180, windowMs: 800, finishMs: 220 };
export const STREAM_MOTION: StreamMotion = {
  pace: STREAM_PACE,
  animation: { animation: 'acpGlyph', sep: 'char', duration: STREAM_DURATION_MS, stagger: STREAM_STAGGER_MS, maxBacklogMs: STREAM_BACKLOG_MS },
};

// Renderer bench switch (lab/tauri-shell), set on the page before the bundle loads: `nopace` drops the reveal pacing and
// `noglyph` the per-glyph entrance, so each is measured apart from the other and from `motion: none`, which also stops
// every transition. Production pages never set it
const BENCH = (globalThis as { __acpiraStreamBench?: unknown }).__acpiraStreamBench;
const BENCH_NO_PACE = BENCH === 'nopace';
const BENCH_NO_GLYPH = BENCH === 'noglyph';

const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });

// First grapheme boundary at or after `n`, so a cut never splits a surrogate pair, a ZWJ emoji or a combining mark.
export function graphemeEnd(text: string, n: number, from?: number) {
  if (n <= 0) return 0;
  if (n >= text.length) return text.length;
  const before = text.charCodeAt(n - 1);
  if (before < 0x80 && before !== 0x0d && text.charCodeAt(n) < 0x80) return n;
  // A known boundary permits exact segmentation, even for a long combining sequence or flag run.
  if (from !== undefined) {
    for (let lookahead = 16; ; lookahead *= 2) {
      let hi = Math.min(text.length, n + lookahead);
      const last = text.charCodeAt(hi - 1);
      if (hi < text.length && last >= 0xd800 && last <= 0xdbff) hi++;
      const part = segmenter.segment(text.slice(from, hi)).containing(n - from)!;
      const start = from + part.index;
      if (start === n) return n;
      const end = start + part.segment.length;
      if (end < hi || hi === text.length) return end;
    }
  }
  const lo = Math.max(0, n - 16);
  for (const { index } of segmenter.segment(text.slice(lo, n + 16))) if (lo + index >= n) return lo + index;
  return Math.min(text.length, n + 16);
}

// Markdown punctuation and whitespace a visible prefix must not end on. streamdown's animate plugin remembers how
// many characters of each block it has already animated and renders that many as settled on the next pass; a
// transient literal ("- *", "**", "1") counts toward that, so the real text replacing it ("- **节奏**") showed
// up without an entrance while the text before it was still fading in
const SYNTAX_TAIL = /[\s*_`~#>|+=\-[\]()!\\]$/u;
const LIST_MARKER = /(^|\n)[ \t]*\d+[.)]?$/u;
const SYNTAX_REACH = 64;

// Tested on a short window so a long reply does not rescan from its start every tick; a window that does not
// reach a line start cannot prove an ordered-list marker
function endsOnSyntax(text: string, cut: number) {
  const lo = Math.max(0, cut - 24);
  const head = text.slice(lo, cut);
  if (SYNTAX_TAIL.test(head)) return true;
  const marker = LIST_MARKER.exec(head);
  return !!marker && (marker[1] === '\n' || lo === 0);
}

// Cut point at or after `n` that lands on a grapheme boundary and after a content character. While streaming,
// received text that itself ends on syntax is held back to its last content character until more arrives
function cutAt(text: string, n: number, streaming: boolean) {
  let cut = graphemeEnd(text, n);
  const limit = Math.min(text.length, cut + SYNTAX_REACH);
  while (cut > 0 && cut < limit && endsOnSyntax(text, cut)) cut = graphemeEnd(text, cut + 1);
  // Syntax characters are ASCII, so stepping back over them one code unit at a time stays on grapheme boundaries
  if (streaming && cut === text.length) while (cut > 0 && endsOnSyntax(text, cut)) cut--;
  return cut;
}

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));
// Under motion: none (Track B), coalesce rapid streaming IPC commits into coarse trailing updates without pacing
// animation: first visible token, session switches, rewrites and stream completion still flush immediately.
const STILL_STREAM_COALESCE_MS = 100;

// Only the snapshot accumulated under Settings or in a hidden window skips replay. The next
// append has a new block identity. Avoid a context change that wakes every historical paragraph.
export const restoredStreamText = new WeakSet<TextBlock>();

// The visible prefix of a streamed text. Text that is not an extension of the previous value (an edit, a
// replay) shows at once; `draining` stays true until the visible text catches up.
// `resume`: the text was already on screen before this mount (a session reopened while its turn still streams), so
// it shows at once and only what arrives afterwards is paced; the next chunk measures the rate from scratch
// `skip`: this render's growth was written while the reader was away (the catch-up after switching back to a session),
// so it shows at once in this very render and the rate is measured from scratch again, like `resume`
export function useSmoothText(text: string, streaming: boolean, pace: StreamPace | false = STREAM_PACE, resume = false, skip = false) {
  const { motion } = useAppearance();
  const stillCoalesce = !!pace && motion === 'none' && !BENCH_NO_PACE;
  const off = !pace || motion === 'none' || BENCH_NO_PACE;
  const [count, setCount] = useState(() => (streaming && !off && !resume ? 0 : text.length));
  const wasOffRef = useRef(off);
  const enteringPaced = !off && wasOffRef.current;

  const [stillText, setStillText] = useState(text);
  const stillEnteredRef = useRef(stillCoalesce);
  const stillLatestRef = useRef(text);
  const stillShownRef = useRef(text);
  const stillPrevInputRef = useRef(text);
  const stillTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const stillLastFlushRef = useRef(0);
  stillLatestRef.current = text;
  const enteringStill = stillCoalesce && !stillEnteredRef.current;
  // Immediate flush in Track B when entering Track B, idle, skip, first visible text arrives, or text is
  // rewritten/shortened relative to the previous received input.
  const stillImmediate = !stillCoalesce || enteringStill || !streaming || skip
    || !text.startsWith(stillPrevInputRef.current)
    || (!/\S/.test(stillShownRef.current) && /\S/.test(text));
  useLayoutEffect(() => {
    const clearStill = () => {
      if (stillTimerRef.current !== undefined) {
        clearTimeout(stillTimerRef.current);
        stillTimerRef.current = undefined;
      }
    };
    if (!stillCoalesce) {
      clearStill();
      stillEnteredRef.current = false;
      stillPrevInputRef.current = text;
      return;
    }
    stillEnteredRef.current = true;
    stillPrevInputRef.current = text;
    if (stillImmediate) {
      clearStill();
      stillLastFlushRef.current = performance.now();
      stillShownRef.current = text;
      setStillText(text);
      return;
    }
    if (text === stillShownRef.current) {
      setStillText(text);
      return;
    }
    const elapsed = performance.now() - stillLastFlushRef.current;
    if (elapsed >= STILL_STREAM_COALESCE_MS) {
      clearStill();
      stillLastFlushRef.current = performance.now();
      stillShownRef.current = text;
      setStillText(text);
      return;
    }
    if (stillTimerRef.current !== undefined) return;
    stillTimerRef.current = setTimeout(() => {
      stillTimerRef.current = undefined;
      const latest = stillLatestRef.current;
      stillLastFlushRef.current = performance.now();
      stillShownRef.current = latest;
      setStillText(latest);
    }, STILL_STREAM_COALESCE_MS - elapsed);
  }, [stillCoalesce, stillImmediate, text]);
  useEffect(() => () => {
    if (stillTimerRef.current !== undefined) {
      clearTimeout(stillTimerRef.current);
      stillTimerRef.current = undefined;
    }
  }, []);
  // throughput: chars / ms of the incoming stream; speed: chars / ms actually revealed
  const state = useRef({ target: resume ? text : '', pos: count, at: 0, throughput: 0, speed: 0, streaming });
  useLayoutEffect(() => {
    const s = state.current;
    const prevOff = wasOffRef.current;
    wasOffRef.current = off;
    const appended = text.startsWith(s.target);
    const added = text.length - s.target.length;
    s.target = text;
    s.streaming = streaming;
    if (off) {
      s.pos = text.length;
      s.speed = 0;
      s.at = 0;
      return;
    }
    if (prevOff || !appended || skip) {
      s.pos = text.length;
      s.speed = 0;
      if (prevOff || skip) s.at = 0;
      setCount(text.length);
      return;
    }
    if (added <= 0 || !pace) return;
    const now = performance.now();
    if (!s.at) {
      // First chunk: no rate yet, assume it covers one lag budget
      s.throughput = s.speed = added / pace.lagMs;
    } else {
      // Time-weighted EMA: a stall lowers the measured rate instead of making the next burst look fast
      const gap = clamp(now - s.at, 16, pace.maxLagMs);
      s.throughput += (added / gap - s.throughput) * (1 - Math.exp(-gap / pace.windowMs));
    }
    s.at = now;
  }, [text, streaming, off, pace, skip]);
  // Stop the pacing timer once `count` reaches the furthest revealable prefix (`cutAt` may hold back trailing
  // whitespace or Markdown punctuation while streaming); new text or `streaming = false` wakes it back up.
  const effectiveCount = enteringPaced ? text.length : count;
  const revealableEnd = off || skip ? text.length : cutAt(text, text.length, streaming);
  const pending = !off && !skip && effectiveCount < revealableEnd;
  const paceTimerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const paceLastRef = useRef(0);
  const paceRef = useRef(pace);
  paceRef.current = pace;
  const stopPaceTimer = () => {
    if (paceTimerRef.current !== undefined) {
      clearTimeout(paceTimerRef.current);
      paceTimerRef.current = undefined;
    }
  };
  const advanceRef = useRef<() => void>(() => {});
  advanceRef.current = () => {
    paceTimerRef.current = undefined;
    const activePace = paceRef.current;
    if (!activePace || (typeof document !== 'undefined' && document.hidden)) return;
    const s = state.current;
    const now = performance.now();
    const dt = now - paceLastRef.current;
    paceLastRef.current = now;
    const maxVisible = cutAt(s.target, s.target.length, s.streaming);
    const backlog = s.target.length - s.pos;
    // Proportional catch-up past the lag budget, a hard floor at maxLagMs, and a quick flush once the stream ends
    const lag = s.throughput > 0 ? backlog / s.throughput : activePace.lagMs;
    let want = Math.max(s.throughput * (1 + Math.max(0, lag - activePace.lagMs) / activePace.lagMs), backlog / activePace.maxLagMs);
    if (!s.streaming) want = Math.max(want, backlog / activePace.finishMs);
    s.speed += (want - s.speed) * (1 - Math.exp(-dt / activePace.easeMs));
    s.pos = Math.min(s.target.length, s.pos + s.speed * dt);
    const next = cutAt(s.target, Math.floor(s.pos), s.streaming);
    setCount(value => Math.max(value, next));
    if (next < maxVisible) {
      paceTimerRef.current = setTimeout(() => advanceRef.current(), activePace.tickMs);
    }
  };
  useEffect(() => {
    if (!pending || !pace) {
      stopPaceTimer();
      return;
    }
    const onVisibility = () => {
      if (document.hidden) {
        stopPaceTimer();
      } else if (paceTimerRef.current === undefined) {
        paceLastRef.current = performance.now();
        paceTimerRef.current = setTimeout(() => advanceRef.current(), 0);
      }
    };
    if (typeof document !== 'undefined') document.addEventListener('visibilitychange', onVisibility);
    return () => {
      stopPaceTimer();
      if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [pending, pace]);
  // Arm a pacing tick after any commit that leaves revealable text pending with no running timer (including when a
  // previous target's final advance commits in the same batch as a newly grown target) without delaying an active timer.
  useEffect(() => {
    if (!pending || !pace) return;
    if (typeof document !== 'undefined' && document.hidden) return;
    if (paceTimerRef.current !== undefined) return;
    paceLastRef.current = performance.now();
    paceTimerRef.current = setTimeout(() => advanceRef.current(), pace.tickMs);
  }, [pending, pace, effectiveCount, revealableEnd, streaming]);
  const out = stillCoalesce
    ? (stillImmediate ? text : stillText)
    : (off || skip || enteringPaced ? text : text.slice(0, Math.min(count, text.length)));
  return { text: out, draining: pending };
}

export function useStreamMotion(streaming: boolean, config: StreamMotion = STREAM_MOTION) {
  const { motion } = useAppearance();
  const [settling, setSettling] = useState(streaming);
  const { duration = STREAM_DURATION_MS, maxBacklogMs = STREAM_BACKLOG_MS } = config.animation;
  useEffect(() => {
    if (streaming || motion === 'none') { setSettling(streaming); return; }
    // A history mount never started a fade. Only a live → settled transition needs a timer.
    if (!settling) return;
    const timer = setTimeout(() => setSettling(false), maxBacklogMs + duration);
    return () => clearTimeout(timer);
  }, [streaming, settling, motion, maxBacklogMs, duration]);
  return { animated: motion === 'none' || BENCH_NO_GLYPH ? false as const : config.animation, animating: streaming || settling };
}
