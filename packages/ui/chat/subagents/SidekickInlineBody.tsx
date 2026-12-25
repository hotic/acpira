import { memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties } from 'react';
import { FileText, Shrink, TriangleAlert } from 'lucide-react';
import type { SubagentSummary } from '@acpira/shared/subagents';
import type { AgentBlock, AgentTurn, CompactionBlock, FullDiffSource, TextBlock, ToolCallBlock, Turn, UserTurn } from '@acpira/shared/transcript';
import { t, useLocale } from '../../i18n';
import { AgentImage } from '../../markdown/AgentImage';
import { CommandStopContext, DiffSourceContext } from '../../markdown/fileLinks';
import { Prose } from '../../markdown/Prose';
import { Disclosure } from '../../ui/Disclosure';
import { QuietEntranceContext, Row, RowLabel, RowTarget } from '../../ui/Row';
import { Shimmer } from '../../ui/Shimmer';
import { TurnAttachments } from '../Attachments';
import { AutoFoldContext, AutoFoldItem, AutoFoldStore } from '../autoFold';
import { GoalRow } from '../Goal';
import { Permission } from '../Permission';
import { Plan } from '../Plan';
import { QuestionRecord } from '../Questions';
import { Thought } from '../Thought';
import { ToolCall } from '../ToolCall';
import { SidekickInlineContext, type ChildTranscript } from './sidekickInlineContext';
import { resultText, stateLabel } from './subagentState';

type PaintedBand = { cx: number; top: number; bottom: number };

const bandBySignature = new Map<string, PaintedBand>();
const bandBySvg = new WeakMap<SVGSVGElement, { sig: string; band: PaintedBand }>();
const BAND_CACHE_MAX = 256;

// Sample the full 1 px line footprint across the icon's centerline so open outlines and spokes
// (like Claude's sunburst or Kimi's diagonal stroke) attach directly without threading through gaps.
// Keyed by SVG geometry signature so a reused <svg> whose paths or scale changed never returns stale bounds.
function paintedBand(svg: SVGSVGElement, width: number): PaintedBand | null {
  const box = svg.viewBox?.baseVal;
  if (!box || !box.width || !box.height) return null;
  if (typeof DOMPoint === 'undefined' || typeof SVGGeometryElement === 'undefined' || typeof svg.getScreenCTM !== 'function') {
    return null;
  }
  try {
    const ctm = svg.getScreenCTM();
    if (!ctm) return null;
    const scaleX = Math.hypot(ctm.a, ctm.b);
    if (!scaleX) return null;
    const style = getComputedStyle(svg);
    const sig = `${svg.innerHTML}|${svg.getAttribute('viewBox')}|${width.toFixed(2)}|${scaleX.toFixed(2)}|${style.strokeWidth}|${style.stroke === 'none'}|${style.fill === 'none'}`;
    const cached = bandBySvg.get(svg);
    if (cached && cached.sig === sig) return cached.band;
    let hitBand = bandBySignature.get(sig);
    if (!hitBand) {
      const cx = box.x + box.width / 2;
      const radius = Math.max(0.05, width / (2 * scaleX));
      const svgCtm = svg.getCTM();
      const shapes = [...svg.querySelectorAll('*')]
        .filter((s): s is SVGGeometryElement => s instanceof SVGGeometryElement)
        .map(shape => {
          const shapeStyle = getComputedStyle(shape);
          const shapeCtm = shape.getCTM();
          return {
            shape,
            matrix: svgCtm && shapeCtm ? shapeCtm.inverse().multiply(svgCtm) : null,
            fill: shapeStyle.fill !== 'none',
            stroke: shapeStyle.stroke !== 'none',
          };
        });
      const rays = Array.from({ length: 17 }, (_, i) => cx + radius * (i - 8) / 8);
      const hit = (y: number) => rays.some(x => shapes.some(({ shape, matrix, fill, stroke }) => {
        const pt = matrix ? new DOMPoint(x, y).matrixTransform(matrix) : new DOMPoint(x, y);
        return (fill && shape.isPointInFill(pt)) || (stroke && shape.isPointInStroke(pt));
      }));
      const edge = (from: number, step: number) => {
        for (let y = from; Math.abs(y - from) <= box.height; y += step) {
          if (!hit(y)) continue;
          for (let delta = step / 2; Math.abs(delta) > 0.001; delta /= 2) {
            if (hit(y - delta)) y -= delta;
          }
          return y;
        }
        return from;
      };
      hitBand = { cx, top: edge(box.y, 0.125), bottom: edge(box.y + box.height, -0.125) };
      if (bandBySignature.size >= BAND_CACHE_MAX) bandBySignature.clear();
      bandBySignature.set(sig, hitBand);
    }
    bandBySvg.set(svg, { sig, band: hitBand });
    return hitBand;
  } catch {
    return null;
  }
}

function logoAnchor(svg: SVGSVGElement, width: number): { x: number; top: number; bottom: number } | null {
  const rect = svg.getBoundingClientRect();
  if (!rect.width || !rect.height) return null;
  const band = paintedBand(svg, width);
  const ctm = typeof svg.getScreenCTM === 'function' ? svg.getScreenCTM() : null;
  if (!band || !ctm || typeof DOMPoint === 'undefined') {
    return { x: rect.left + rect.width / 2, top: rect.top, bottom: rect.bottom };
  }
  const top = new DOMPoint(band.cx, band.top).matrixTransform(ctm);
  const bottom = new DOMPoint(band.cx, band.bottom).matrixTransform(ctm);
  return { x: bottom.x, top: top.y, bottom: bottom.y };
}

interface SidekickConnectorTarget {
  host: HTMLElement;
  line: HTMLSpanElement;
}

// One shared ResizeObserver across mounted SidekickConnector instances so multiple subagent cards batch
// all geometry reads (Phase 1) before writing connector insets (Phase 2), avoiding O(N) forced layouts on resize.
const connectorTargets = new Map<Element, SidekickConnectorTarget>();
let sharedConnectorRO: ResizeObserver | undefined;

function readConnector(target: SidekickConnectorTarget) {
  const { host, line } = target;
  if (!host.isConnected || !line.isConnected) return null;
  const head = host.querySelector<SVGSVGElement>('.sidekick-head .sidekick-flip-back > svg:not(.sidekick-cli)');
  if (!head) return null;
  const back = host.querySelector<SVGSVGElement>('.sidekick-back .sidekick-mark > svg');
  const rect = host.getBoundingClientRect();
  const w = line.offsetWidth || 1;
  const from = logoAnchor(head, w);
  if (!from) return null;
  const to = back ? logoAnchor(back, w) : null;
  return {
    line,
    left: `${from.x - rect.left}px`,
    top: `${from.bottom - rect.top}px`,
    bottom: `${to ? Math.max(0, rect.bottom - to.top) : 0}px`,
  };
}

function flushConnectors(targets: Iterable<SidekickConnectorTarget>) {
  const writes: NonNullable<ReturnType<typeof readConnector>>[] = [];
  for (const target of targets) {
    const geom = readConnector(target);
    if (geom) writes.push(geom);
  }
  for (const { line, left, top, bottom } of writes) {
    line.style.left = left;
    line.style.top = top;
    line.style.bottom = bottom;
  }
}

function connectorRO(): ResizeObserver | null {
  if (typeof ResizeObserver === 'undefined') return null;
  return (sharedConnectorRO ??= new ResizeObserver(entries => {
    const dirty = new Set<SidekickConnectorTarget>();
    for (const entry of entries) {
      const target = connectorTargets.get(entry.target);
      if (target) dirty.add(target);
    }
    if (dirty.size) flushConnectors(dirty);
  }));
}

// Logo-to-logo rail anchored directly to the painted edges of the head and handback model marks.
// Pinned by top/bottom insets so nested disclosures and live steps move its bottom in the same layout.
export function SidekickConnector({ running, open, handback }: { running: boolean; open: boolean; handback: boolean }) {
  const ref = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const line = ref.current;
    const host = line?.parentElement;
    if (!line || !host) return;
    const target: SidekickConnectorTarget = { host, line };
    const place = () => flushConnectors([target]);
    place();
    const ro = connectorRO();
    const head = host.querySelector<SVGSVGElement>('.sidekick-head .sidekick-flip-back > svg:not(.sidekick-cli)');
    if (ro) {
      connectorTargets.set(host, target);
      ro.observe(host);
      if (head) {
        connectorTargets.set(head, target);
        ro.observe(head);
      }
    }
    // Track transform-only handback pop/slide frames from start to final settle.
    let frame = 0;
    const follow = () => {
      place();
      if (handback || host.querySelector('.sidekick-back[data-enter]')) {
        frame = requestAnimationFrame(follow);
      }
    };
    if (handback || host.querySelector('.sidekick-back[data-enter]')) {
      frame = requestAnimationFrame(follow);
    }
    return () => {
      if (ro) {
        ro.unobserve(host);
        if (connectorTargets.get(host) === target) connectorTargets.delete(host);
        if (head) {
          ro.unobserve(head);
          if (connectorTargets.get(head) === target) connectorTargets.delete(head);
        }
      }
      if (frame) cancelAnimationFrame(frame);
    };
  }, [running, open, handback]);
  return <span ref={ref} className="sidekick-rail" aria-hidden />;
}

function hasTextReply(turns: Turn[]): boolean {
  for (const turn of turns) {
    if (turn.role !== 'agent') continue;
    for (const block of turn.blocks) {
      if (block.type === 'text' && block.markdown.trim()) return true;
    }
  }
  return false;
}

function InlineCompaction({ block }: { block: CompactionBlock }) {
  const running = block.status === 'in_progress';
  const label = running ? t('turns.compacting')
    : block.status === 'completed' ? t('turns.compacted')
      : block.status === 'failed' ? t('turns.compactFailed')
        : t('turns.compactCancelled');
  const Icon = block.status === 'failed' ? TriangleAlert : Shrink;
  return (
    <Row tone="action" lead={<Icon className="size-icon" strokeWidth={1.5} />}>
      <RowLabel shimmer={running}>{label}</RowLabel>
      {block.status === 'failed' && block.error && <RowTarget className="text-fg-3">{block.error}</RowTarget>}
    </Row>
  );
}

const InlineAgentBlock = memo(function InlineAgentBlock({
  block, thoughtId, onPermission, blobUrl,
}: {
  block: AgentBlock;
  thoughtId?: string;
  onPermission?: (blockId: string, optionId: string) => void;
  blobUrl?: (blob: string) => string;
}) {
  useLocale();
  switch (block.type) {
    case 'thought':
      return thoughtId ? <AutoFoldItem id={thoughtId}><Thought block={block} /></AutoFoldItem> : <Thought block={block} />;
    case 'tool_call':
      return <ToolCall block={block} grouped />;
    case 'text':
      return <div className="sidekick-inline-reply"><Prose block={block} /></div>;
    case 'permission':
      return !block.planId && onPermission ? <Permission compact block={block} onChoose={opt => onPermission(block.id, opt)} /> : null;
    case 'plan':
      return <Plan block={block} />;
    case 'plan_document':
      return (
        <Disclosure
          className="action-details"
          tone="action"
          lead={<FileText className="size-icon" strokeWidth={1.5} />}
          body={<Prose block={{ type: 'text', markdown: block.markdown }} />}
        >
          <RowLabel>{block.title || t('plan.title')}</RowLabel>
        </Disclosure>
      );
    case 'image':
      return <AgentImage image={block} />;
    case 'question':
      return block.outcome ? <QuestionRecord block={block} /> : null;
    case 'steer':
      return (
        <div className="sidekick-inline-steer flex flex-col gap-gap text-3 text-fg-3">
          {block.attachments?.length ? <TurnAttachments attachments={block.attachments} blobUrl={blobUrl} /> : null}
          {block.text.trim() ? <span>{block.text}</span> : null}
        </div>
      );
    case 'compaction':
      return <InlineCompaction block={block} />;
    case 'goal':
      return <GoalRow block={block} />;
    case 'notice':
      return <Row dense className="text-3 text-fg-3">{block.title || block.details}</Row>;
    default: {
      const _exhaustive: never = block;
      return _exhaustive;
    }
  }
});

const InlineUserItem = memo(function InlineUserItem({ turn, blobUrl }: { turn: UserTurn; blobUrl?: (blob: string) => string }) {
  return (
    <div className="sidekick-inline-steer flex flex-col gap-gap text-3 text-fg-3">
      {turn.attachments?.length ? <TurnAttachments attachments={turn.attachments} blobUrl={blobUrl} /> : null}
      {turn.text.trim() ? <span>{turn.text}</span> : null}
    </div>
  );
});

interface ItemDescriptor {
  key: string;
  kind: 'user' | 'block' | 'step' | 'result' | 'loading';
  user?: UserTurn;
  block?: AgentBlock;
  step?: ToolCallBlock;
  thoughtId?: string;
}

function isRenderableBlock(block: AgentBlock, hasPermission: boolean): boolean {
  switch (block.type) {
    case 'thought': return Boolean(block.text.trim() || block.streaming);
    case 'text': return Boolean(block.markdown.trim());
    case 'permission': return !block.planId && hasPermission;
    case 'question': return Boolean(block.outcome);
    case 'steer': return Boolean(block.text.trim() || block.attachments?.length);
    case 'notice': return Boolean(block.title.trim() || block.details?.trim());
    case 'tool_call':
    case 'plan':
    case 'plan_document':
    case 'image':
    case 'compaction':
    case 'goal':
      return true;
    default: {
      const _exhaustive: never = block;
      return _exhaustive;
    }
  }
}

function turnBlockKey(block: AgentBlock, ti: number, bi: number): string {
  if (block.type === 'tool_call') return `tc:${ti}:${block.id}`;
  if (block.type === 'permission') return `pm:${block.id}`;
  if (block.type === 'notice') return `nt:${block.id}:${bi}`;
  if (block.type === 'thought') return `sk-thought:${ti}:${bi}`;
  return `${block.type}:${ti}:${bi}`;
}

const InlineItemRow = memo(function InlineItemRow({
  kind, user, block, step, thoughtId, order, arriving, loadingLabel, resultBlock, onPermission, blobUrl,
}: {
  kind: ItemDescriptor['kind'];
  user?: UserTurn;
  block?: AgentBlock;
  step?: ToolCallBlock;
  thoughtId?: string;
  order: number;
  arriving: boolean;
  loadingLabel?: string;
  resultBlock?: TextBlock;
  onPermission?: (blockId: string, optionId: string) => void;
  blobUrl?: (blob: string) => string;
}) {
  return (
    <div
      className="sidekick-item"
      data-arrive={arriving || undefined}
      style={{ '--order': order } as CSSProperties}
    >
      <div className="sidekick-item-content">
        {kind === 'user' && user && <InlineUserItem turn={user} blobUrl={blobUrl} />}
        {kind === 'block' && block && (
          <InlineAgentBlock block={block} thoughtId={thoughtId} onPermission={onPermission} blobUrl={blobUrl} />
        )}
        {kind === 'step' && step && <ToolCall block={step} grouped />}
        {kind === 'result' && resultBlock && (
          <div className="sidekick-inline-reply"><Prose block={resultBlock} /></div>
        )}
        {kind === 'loading' && loadingLabel && (
          <Row dense className="text-3 text-fg-3"><Shimmer active>{loadingLabel}</Shimmer></Row>
        )}
      </div>
    </div>
  );
});

const NOOP_SUBSCRIBE = () => () => {};
const UNDEFINED_SNAPSHOT = () => undefined;

export function SidekickInlineBody({ node, open, id }: { node: SubagentSummary; open: boolean; id: string }) {
  useLocale();
  const env = useContext(SidekickInlineContext);
  const sessionId = env?.sessionId;
  const key = sessionId ? `${sessionId}:${node.id}` : undefined;
  const running = node.state === 'running';

  // Freeze the last committed transcript so closing animates out with the visible content instead of snapping
  // back to the compact summary on frame 1.
  const frozenRef = useRef<ChildTranscript | undefined>(undefined);

  // Live rounds hold a streaming subscription; settled rounds hold a pinned one-shot snapshot while expanded
  // so large transcripts stay in store until collapsed and never interfere with a sibling live observer.
  useEffect(() => {
    if (!open || !sessionId || !env?.observe) return;
    const opts = running ? undefined : { settled: true };
    env.observe(sessionId, node.id, opts);
    return () => env.unobserve?.(sessionId, node.id, opts);
  }, [open, running, sessionId, node.id, env]);

  const subscribe = useCallback((listener: () => void) => (
    open && key && env ? env.store.subscribe(key, listener) : NOOP_SUBSCRIBE()
  ), [open, key, env]);
  const getSnapshot = useCallback(() => (
    open && key && env ? env.store.get(key) : UNDEFINED_SNAPSHOT()
  ), [open, key, env]);
  const liveTranscript = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);

  if (liveTranscript !== undefined) {
    frozenRef.current = liveTranscript;
  }
  const transcript = liveTranscript ?? frozenRef.current;

  // Local fold store keeps inner thoughts and tool disclosures independent of the parent turn.
  const [fold] = useState(() => {
    const manual = new Map<string, boolean>();
    const store = new AutoFoldStore((foldId, isOpen) => {
      manual.set(foldId, isOpen);
      store.write(new Map(manual));
      store.notify();
    });
    return { store, manual };
  });

  // Scope diff lookups and command stops to this sidekick node so shared toolCallIds never collide with the lead.
  const diffSource = useMemo(() => (
    env?.diffSource ? (toolCallId: string, nth: number): Promise<FullDiffSource | undefined> => env.diffSource!(node.id, toolCallId, nth) : undefined
  ), [env, node.id]);
  const stopCommand = useMemo(() => (
    env?.stopCommand && !(env.localSsh && node.harness) ? (toolCallId: string) => env.stopCommand!(node.id, toolCallId) : undefined
  ), [env, node.id, node.harness]);
  const onPermission = env?.onPermission;
  const blobUrl = env?.blobUrl;

  const resultBlock = useMemo<TextBlock | undefined>(() => {
    const text = node.result !== undefined ? resultText(node.result) : '';
    return text ? { type: 'text', markdown: text } : undefined;
  }, [node.result]);

  // Build stable item descriptors referencing immutable turn/block objects so unchanged rows stay memoized.
  const { items, thoughtIds } = useMemo<{ items: ItemDescriptor[]; thoughtIds: string[] }>(() => {
    const out: ItemDescriptor[] = [];
    const thoughts: string[] = [];
    const turns = transcript?.turns;
    if (turns !== undefined) {
      turns.forEach((turn, ti) => {
        if (turn.role === 'user') {
          if (turn.auto) return;
          if (!turn.text.trim() && !turn.attachments?.length) return;
          out.push({ key: `u:${ti}`, kind: 'user', user: turn });
          return;
        }
        (turn as AgentTurn).blocks.forEach((block, bi) => {
          if (!isRenderableBlock(block, Boolean(onPermission))) return;
          const blockKey = turnBlockKey(block, ti, bi);
          if (block.type === 'thought') thoughts.push(blockKey);
          out.push({
            key: blockKey,
            kind: 'block',
            block,
            thoughtId: block.type === 'thought' ? blockKey : undefined,
          });
        });
      });
      // Native orchestrators (e.g. Antigravity) keep prose on the root and store the handback report in `node.result`.
      if (!running && resultBlock && !hasTextReply(turns)) {
        out.push({ key: 'result', kind: 'result' });
      }
      if (running && out.length === 0) {
        out.push({ key: 'loading', kind: 'loading' });
      }
      return { items: out, thoughtIds: thoughts };
    }
    // Immediate preview while the full transcript loads, or in contexts without a live host.
    for (const step of node.steps ?? []) {
      out.push({ key: `step:${step.id}`, kind: 'step', step });
    }
    if (!running && resultBlock) {
      out.push({ key: 'result', kind: 'result' });
    } else if (running && out.length === 0) {
      out.push({ key: 'loading', kind: 'loading' });
    }
    return { items: out, thoughtIds: thoughts };
  }, [transcript?.turns, node.steps, resultBlock, running, onPermission]);

  // Default unseen thoughts to open after mount without mutating the store during render.
  useLayoutEffect(() => {
    let changed = false;
    for (const thoughtId of thoughtIds) {
      if (!fold.manual.has(thoughtId)) {
        fold.manual.set(thoughtId, true);
        changed = true;
      }
    }
    if (changed) {
      fold.store.write(new Map(fold.manual));
      fold.store.notify();
    }
  }, [thoughtIds, fold]);

  // Stay quiet until the first authoritative non-catchingUp transcript snapshot has committed (or immediately when
  // no host observe handler exists), so historical turns in the initial snapshot never animate as newly arrived.
  const expectsHost = Boolean(sessionId && env?.observe);
  const authoritative = expectsHost ? Boolean(transcript !== undefined && !transcript.catchingUp) : true;
  const quiet = useRef(true);
  const hydrated = useRef(false);
  const seen = useRef<Set<string>>(new Set());

  if (!hydrated.current || transcript?.catchingUp) {
    seen.current = new Set(items.map(item => item.key));
  }
  const arriving = new Set<string>();
  if (hydrated.current && !quiet.current && !transcript?.catchingUp) {
    for (const item of items) {
      if (!seen.current.has(item.key)) arriving.add(item.key);
    }
  }
  useLayoutEffect(() => {
    for (const item of items) seen.current.add(item.key);
    if (authoritative) {
      hydrated.current = true;
      quiet.current = false;
    }
  }, [items, authoritative]);

  return (
    <div id={id} className="sidekick-reveal">
      <DiffSourceContext.Provider value={diffSource}>
        <CommandStopContext.Provider value={stopCommand}>
          <AutoFoldContext.Provider value={fold.store}>
            <QuietEntranceContext.Provider value={quiet}>
              <div className="sidekick-detail process-rows">
                {items.map((item, i) => (
                  <InlineItemRow
                    key={item.key}
                    kind={item.kind}
                    user={item.user}
                    block={item.block}
                    step={item.step}
                    thoughtId={item.thoughtId}
                    order={i}
                    arriving={arriving.has(item.key)}
                    loadingLabel={item.kind === 'loading' && running ? stateLabel(node, t) : undefined}
                    resultBlock={item.kind === 'result' ? resultBlock : undefined}
                    onPermission={onPermission}
                    blobUrl={blobUrl}
                  />
                ))}
              </div>
            </QuietEntranceContext.Provider>
          </AutoFoldContext.Provider>
        </CommandStopContext.Provider>
      </DiffSourceContext.Provider>
    </div>
  );
}
