import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import esbuild from 'esbuild';
import { getStreamFixture } from '../desktop-perf/fixtures.mjs';
import { launchEngine, seedHistoryHome, seedLargeSessionListHome } from './engine.mjs';

const REPO = fileURLToPath(new URL('../../../', import.meta.url));
const sha256 = text => createHash('sha256').update(text, 'utf8').digest('hex');

function quantile(values, q) {
  if (!values.length) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const at = (sorted.length - 1) * q;
  const lo = Math.floor(at);
  return sorted[lo] + (sorted[Math.ceil(at)] - sorted[lo]) * (at - lo);
}

/**
 * Transform ArkTS UI syntax (.ets) into plain TypeScript so esbuild can bundle HarmonyOS's real production modules
 * (AppModel, EngineClient, Wire, ThreadContext, TurnViews, LazyDataSource, Prose, Markdown, ReplyPieces, Syntax,
 * SessionList) and execute them against a live `acpira --ws` engine.
 */
function transformArkTs(source) {
  let out = source;
  // Remove ArkUI @Builder and struct build() methods (UI tree DSL) while keeping every state/logic/computed method.
  out = stripUiBlocks(out);
  // Strip ArkUI V2 decorators cleanly (including parameterized decorators like @Provider('...'), @Consumer('...')).
  out = out.replace(/(?<![\w$])@(?:ObservedV2|ComponentV2|Entry|Trace|Computed|Param|Local|Event|Require|Provider|Consumer|Monitor|BuilderParam|Builder|ReusableV2|Extend|Styles)(?:\([^)]*\))?\s*/g, '');
  // Convert `export struct Foo` / `struct Foo` to `class Foo`.
  out = out.replace(/\b(export\s+)?struct\s+([A-Za-z_]\w*)/g, '$1class $2');
  // Replace ArkUI resource helper $r('...') with its string key.
  out = out.replace(/\$r\(([^)]+)\)/g, '$1');
  return out;
}

/** Count net `{` / `}` on a line while ignoring strings and comments. */
function braceDelta(line, state) {
  let delta = 0;
  let sawOpen = false;
  for (let k = 0; k < line.length; k++) {
    const ch = line[k];
    const next = line[k + 1];
    if (state.blockComment) {
      if (ch === '*' && next === '/') { state.blockComment = false; k++; }
      continue;
    }
    if (state.quote) {
      if (ch === '\\') { k++; continue; }
      if (ch === state.quote) state.quote = '';
      continue;
    }
    if (ch === '/' && next === '/') break;
    if (ch === '/' && next === '*') { state.blockComment = true; k++; continue; }
    if (ch === '\'' || ch === '"' || ch === '`') { state.quote = ch; continue; }
    if (ch === '{') { delta++; sawOpen = true; }
    else if (ch === '}') delta--;
  }
  return { delta, sawOpen };
}

/** Remove `build() { ... }` and `@Builder ...() { ... }` method bodies that contain ArkUI DSL statements. */
function stripUiBlocks(source) {
  const lines = source.split('\n');
  const out = [];
  let i = 0;
  while (i < lines.length) {
    const trimmed = lines[i].trim();
    const isBuilder = trimmed === '@Builder';
    const isExtend = /^@(?:Extend|Styles)\b/.test(trimmed);
    const isBuild = /^build\s*\(\s*\)\s*(?::\s*\w+\s*)?\{/.test(trimmed);
    if (isBuilder || isExtend || isBuild) {
      let depth = 0;
      let started = false;
      const state = { blockComment: false, quote: '' };
      if (isBuilder || isExtend) i++;
      while (i < lines.length) {
        const { delta, sawOpen } = braceDelta(lines[i], state);
        depth += delta;
        if (sawOpen) started = true;
        i++;
        if (started && depth <= 0) break;
      }
      continue;
    }
    out.push(lines[i]);
    i++;
  }
  return out.join('\n');
}

const KIT_STUB = `
export const hilog = { info() {}, warn() {}, error() {}, debug() {} };
export const accessibility = { isOpenTouchGuideSync() { return false; } };
export const util = { generateRandomUUID() { return globalThis.crypto.randomUUID(); } };
export const webSocket = { createWebSocket() { return { on() {}, connect() {}, send() {}, close() {} }; } };
export const ConfigurationConstant = { ColorMode: { COLOR_MODE_DARK: 0, COLOR_MODE_LIGHT: 1, COLOR_MODE_NOT_SET: -1 } };
export const preferences = { getPreferencesSync() { return { getSync(_k, d) { return d; }, putSync() {}, deleteSync() {}, flush() {} }; } };
export const LengthMetrics = { vp(v) { return v; } };
export const i18n = { System: { getSystemLanguage() { return 'en'; }, getSystemLocale() { return 'en-US'; } } };
export const pasteboard = {};
export const picker = {};
export const fileUri = {};
export const fileIo = {};
export const emitter = { on() {}, off() {}, emit() {} };
export const image = {};
export const text = { RectWidthStyle: { TIGHT: 0 }, RectHeightStyle: { MAX: 0 } };
export const common = {};
export const connection = { getDefaultNetSync() { return {}; } };
export const photoAccessHelper = {};
export const componentSnapshot = {};
export const promptAction = {};
export const media = {};
export const audio = {};
export const avSession = {};
export const window = {};
export const display = {};
export const deviceInfo = { sdkApiVersion: 26 };
export const bundleManager = {};
export const abilityAccessCtrl = {};
export const camera = {};
export const http = {};
export const cameraPicker = {};
export const webview = {};
export const buffer = { from(s) { return Buffer.from(s); } };
export class ComponentContent {}
export const mdns = {};
export const systemDateTime = { getTime() { return Date.now(); } };
export const asset = {};
export const FontWeight = { Normal: 400, Medium: 500, SemiBold: 600, Bold: 700 };
export const Color = { Black: '#000', Transparent: 'transparent', White: '#fff' };
export const Curve = { Smooth: 0 };
export const Edge = { Bottom: 0 };
export const ScrollState = { Scroll: 1, Fling: 2, Idle: 0 };
export const ScrollAlign = { END: 2 };
export const ModalTransition = { ALPHA: 0 };
export const HorizontalAlign = { Start: 0, Center: 1, End: 2 };
export const VerticalAlign = { Top: 0, Center: 1, Bottom: 2 };
export const FlexAlign = { Start: 0, Center: 1, End: 2 };
export const TextOverflow = { Ellipsis: 0 };
export const CopyOptions = { LocalDevice: 1 };
export const ScrollDirection = { Horizontal: 0 };
export const BarState = { Off: 0 };
export const EdgeEffect = { None: 0 };
export const Alignment = { TopStart: 0 };
export const ImageFit = { Contain: 0 };
export const TextAlign = { Center: 1 };
export const TransitionEffect = { OPACITY: { animation() { return {}; } } };
export default {};
`;

const GEN_ASSETS_STUB = [
  'export const I18N: Map<string, string> = new Map<string, string>();',
  'export const FIXTURES: Map<string, string> = new Map<string, string>();',
  'export const MODEL_BRANDS: Map<RegExp, string> = new Map<RegExp, string>();',
  'export const AGENT_BRANDS: Map<string, string> = new Map<string, string>();',
  'export const DEV_ENGINE = ""; export const DEV_PROMPT = ""; export const DEV_NEARBY = "";',
  'export const PREVIEW_FIXTURE = ""; export const PREVIEW_OPEN = false; export const PREVIEW_FRAME = 0;',
].join('\n');

/** Hash the Harmony ArkTS source tree and this bundler so parallel Vitest workers share one built bundle. */
function harmonyBundleKey(etsRoot) {
  const hash = createHash('sha256');
  hash.update(readFileSync(fileURLToPath(import.meta.url)));
  const walk = dir => {
    for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith('.ets') || entry.name.endsWith('.ts')) {
        hash.update(full.slice(etsRoot.length));
        hash.update('\0');
        hash.update(readFileSync(full));
        hash.update('\0');
      }
    }
  };
  walk(etsRoot);
  return hash.digest('hex').slice(0, 20);
}

/** Bundle HarmonyOS's real ArkTS modules from `repoRoot` into a runnable ESM bundle, cached by source hash. */
export async function buildHarmonyBundle(repoRoot = REPO) {
  const etsRoot = join(repoRoot, 'apps/harmony/entry/src/main/ets');
  const cacheDir = join(tmpdir(), 'acpira-mperf-ohos-cache');
  mkdirSync(cacheDir, { recursive: true });
  const cachedFile = join(cacheDir, `bundle-${harmonyBundleKey(etsRoot)}.mjs`);

  if (!existsSync(cachedFile)) {
    const work = mkdtempSync(join(cacheDir, 'build-'));
    try {
      const entry = join(work, 'entry.ts');
      writeFileSync(entry, `
    globalThis.FontWeight = { Normal: 400, Medium: 500, SemiBold: 600, Bold: 700 };
    globalThis.Color = { Black: '#000', Transparent: 'transparent', White: '#fff' };
    globalThis.TextAlign = { Center: 1 };
    globalThis.HorizontalAlign = { Start: 0, Center: 1, End: 2 };
    globalThis.TextController = class TextController { closeSelectionMenu() {} getLayoutManager() { return {}; } };
    globalThis.ListScroller = class ListScroller {};
    globalThis.Scroller = class Scroller { scrollEdge() {} scrollToIndex() {} currentOffset() { return { yOffset: 0 }; } isAtEnd() { return true; } };
    globalThis.canIUse = () => false;
    export * as Wire from ${JSON.stringify(join(etsRoot, 'wire/Wire.ets'))};
    export * as EngineClientMod from ${JSON.stringify(join(etsRoot, 'wire/EngineClient.ets'))};
    export * as AppModelMod from ${JSON.stringify(join(etsRoot, 'store/AppModel.ets'))};
    export * as PrefsMod from ${JSON.stringify(join(etsRoot, 'store/Prefs.ets'))};
    ${existsSync(join(etsRoot, 'store/VoiceDraft.ets')) ? `
    export * as VoiceLogic from ${JSON.stringify(join(etsRoot, 'logic/VoiceLogic.ets'))};
    export * as VoiceDraftMod from ${JSON.stringify(join(etsRoot, 'store/VoiceDraft.ets'))};
    export * as DictationMod from ${JSON.stringify(join(etsRoot, 'store/Dictation.ets'))};
    export * as OfflineModelsMod from ${JSON.stringify(join(etsRoot, 'store/OfflineModels.ets'))};` : ''}
    export { pickPhotos, pickFiles } from ${JSON.stringify(join(etsRoot, 'store/AttachPickers.ets'))};
    export { photoAccessHelper } from '@kit.MediaLibraryKit';
    export { fileIo, picker } from '@kit.CoreFileKit';
    export { image } from '@kit.ImageKit';
    export { util } from '@kit.ArkTS';
    export { PairingModel } from ${JSON.stringify(join(etsRoot, 'store/PairingModel.ets'))};
    export { PairedTransport } from ${JSON.stringify(join(etsRoot, 'remote/PairedTransport.ets'))};
    export * as ThreadMod from ${JSON.stringify(join(etsRoot, 'store/Thread.ets'))};
    export * as LazyMod from ${JSON.stringify(join(etsRoot, 'store/LazyDataSource.ets'))};
    export * as TurnViewsMod from ${JSON.stringify(join(etsRoot, 'components/TurnViews.ets'))};
    export { LoadedPhoto, Photo } from ${JSON.stringify(join(etsRoot, 'store/ChatImages.ets'))};
    export * as ChatImageMod from ${JSON.stringify(join(etsRoot, 'components/ChatImage.ets'))};
    export * as FoldingMod from ${JSON.stringify(join(etsRoot, 'logic/Folding.ets'))};
    export * as L10nMod from ${JSON.stringify(join(etsRoot, 'store/L10n.ets'))};
    export * as TurnStatsMod from ${JSON.stringify(join(etsRoot, 'logic/TurnStats.ets'))};
    export * as ProseMod from ${JSON.stringify(join(etsRoot, 'components/Prose.ets'))};
    export * as MarkdownMod from ${JSON.stringify(join(etsRoot, 'logic/Markdown.ets'))};
    export * as ReplyPiecesMod from ${JSON.stringify(join(etsRoot, 'logic/ReplyPieces.ets'))};
    export * as SyntaxMod from ${JSON.stringify(join(etsRoot, 'logic/Syntax.ets'))};
    export * as SessionListMod from ${JSON.stringify(join(etsRoot, 'pages/SessionList.ets'))};
    export * as SessionLogicMod from ${JSON.stringify(join(etsRoot, 'store/SessionLogic.ets'))};
    export * as RunLocationMod from ${JSON.stringify(join(etsRoot, 'logic/RunLocation.ets'))};
  `);

      const tmpOut = join(work, 'bundle.mjs');
      const plugin = {
        name: 'arkts-node-loader',
        setup(build) {
          build.onResolve({ filter: /^@kit\./ }, args => ({ path: args.path, namespace: 'ohos-kit' }));
          build.onResolve({ filter: /^@ohos\./ }, args => ({ path: args.path, namespace: 'ohos-kit' }));
          build.onResolve({ filter: /libacpira_mobile_ohos/ }, args => ({ path: args.path, namespace: 'ohos-kit' }));
          build.onLoad({ filter: /.*/, namespace: 'ohos-kit' }, () => ({ contents: KIT_STUB, loader: 'js' }));
          build.onResolve({ filter: /generated\/Assets\.generated/ }, args => {
            const real = resolve(args.resolveDir, args.path.endsWith('.ets') ? args.path : `${args.path}.ets`);
            if (existsSync(real)) return { path: real, namespace: 'arkts' };
            return { path: 'Assets.generated.ets', namespace: 'ohos-gen-assets' };
          });
          build.onLoad({ filter: /.*/, namespace: 'ohos-gen-assets' }, () => ({ contents: GEN_ASSETS_STUB, loader: 'ts' }));
          build.onResolve({ filter: /^\./ }, args => {
            const base = resolve(args.resolveDir, args.path);
            for (const ext of ['', '.ets', '.ts']) {
              if (existsSync(base + ext) && !existsSync(join(base + ext, 'package.json'))) {
                if ((base + ext).endsWith('.ets')) return { path: base + ext, namespace: 'arkts' };
              }
            }
            return null;
          });
          build.onResolve({ filter: /\.ets$/ }, args => ({ path: args.path, namespace: 'arkts' }));
          build.onLoad({ filter: /.*/, namespace: 'arkts' }, args => ({
            contents: transformArkTs(readFileSync(args.path, 'utf8')),
            loader: 'ts',
            resolveDir: dirname(args.path),
          }));
        },
      };

      await esbuild.build({
        entryPoints: [entry],
        bundle: true,
        format: 'esm',
        platform: 'node',
        outfile: tmpOut,
        plugins: [plugin],
        logLevel: 'silent',
      });
      try { renameSync(tmpOut, cachedFile); } catch { if (!existsSync(cachedFile)) throw new Error(`failed to stage ${cachedFile}`); }
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
  }

  const baseUrl = pathToFileURL(cachedFile).href;
  let seq = 0;
  return {
    /** Load a fresh module instance per trial so module-level caches never leak across rounds. */
    async fresh() { return import(`${baseUrl}?round=${++seq}&t=${Date.now()}&r=${randomUUID()}`); },
    cleanup() {},
  };
}

/** Real Node WebSocket transport implementing Harmony's EngineTransport interface. */
class NodeWsTransport {
  constructor(port, token, onFrame) {
    this.port = port;
    this.token = token;
    this.onFrame = onFrame;
    this.ws = null;
    this.sentMessages = [];
  }

  start(handlers) {
    const url = `ws://127.0.0.1:${this.port}/ws?token=${this.token}`;
    // Node 22 built-in undici WebSocket supports custom headers via constructor init or undici; verify Origin.
    const ws = new WebSocket(url, { headers: { Origin: `http://127.0.0.1:${this.port}` } });
    this.ws = ws;
    ws.addEventListener('open', () => handlers.opened());
    ws.addEventListener('message', ev => {
      const text = typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data).toString('utf8');
      this.onFrame?.(text);
      handlers.frame(text);
    });
    ws.addEventListener('close', () => handlers.closed(undefined));
    ws.addEventListener('error', () => handlers.closed('ws error'));
  }

  send(text) {
    this.sentMessages.push(text);
    if (this.ws?.readyState !== WebSocket.OPEN) return false;
    this.ws.send(text);
    return true;
  }

  close() {
    try { this.ws?.close(); } catch {}
  }
}

async function waitFor(predicate, timeoutMs = 45_000, label = 'condition') {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    if (predicate()) return;
    await sleep(10);
  }
  throw new Error(`Timed out waiting for ${label}`);
}

function collectReplyText(view) {
  const turns = view?.turns ?? [];
  const last = turns[turns.length - 1];
  if (!last || last.role !== 'agent') return '';
  return (last.blocks ?? []).filter(b => b.type === 'text').map(b => b.markdown ?? '').join('');
}

/** Materialize a lazy slice block into rendered AST blocks when present on candidate builds. */
function materializeBlock(mod, b) {
  if (b && b.kind === 'slice' && typeof mod.MarkdownMod.parseMarkdownSlice === 'function') {
    return mod.MarkdownMod.parseMarkdownSlice(b.slice !== undefined ? b.slice : b);
  }
  return [b];
}

function measureRenderPass(mod, model, rowSource, proseInstances, view, { parseVisible = false, inspectHead = false } = {}) {
  const t0 = performance.now();
  model.thread.follow(view);
  const rows = mod.TurnViewsMod.buildThreadRows(view, model.thread.subagents, []);
  rowSource.replace(rows, r => r.key);
  let visibleParsedCount = 0;

  if (parseVisible) {
    // Parse visible viewport agent/reply rows (tail on open/warm-switch, head when loadEarlier prepends) including lazy slices.
    const replyRows = rows.filter(r => r?.piece?.slice !== undefined || (r?.piece?.blocks?.length ?? 0) > 0 || r?.turn?.role === 'agent');
    const visible = inspectHead ? replyRows.slice(0, 6) : replyRows.slice(-6);
    for (const row of visible) {
      if (row?.piece?.slice !== undefined && typeof mod.MarkdownMod.parseMarkdownSlice === 'function') {
        const realized = mod.MarkdownMod.parseMarkdownSlice(row.piece.slice);
        visibleParsedCount += realized.length;
        for (const rb of realized) {
          if (rb?.kind === 'code') mod.ProseMod.codeRuns(rb.text, rb.lang);
        }
        continue;
      }
      const blocks = row?.piece?.blocks ?? [];
      for (const b of blocks) {
        const realized = materializeBlock(mod, b);
        visibleParsedCount += realized.length;
        for (const rb of realized) {
          if (rb?.kind === 'code') mod.ProseMod.codeRuns(rb.text, rb.lang);
        }
      }
      if (!blocks.length && row?.turn?.role === 'agent') {
        for (const tb of (row.turn.blocks ?? []).filter(x => x.type === 'text')) {
          const prose = new mod.ProseMod.Prose();
          prose.markdown = tb.markdown ?? '';
          prose.streaming = tb.streaming === true;
          if ('streamBlock' in prose) prose.streamBlock = tb;
          const pBlocks = prose.blocks ?? [];
          const pick = inspectHead ? pBlocks.slice(0, 2) : pBlocks.slice(-2);
          for (const b of pick) {
            const realized = materializeBlock(mod, b);
            visibleParsedCount += realized.length;
            for (const rb of realized) {
              if (rb?.kind === 'code') mod.ProseMod.codeRuns(rb.text, rb.lang);
            }
          }
        }
      }
    }
  } else {
    // Render active streaming blocks through Harmony's real Prose pipeline.
    const turns = view?.turns ?? [];
    const lastTurn = turns[turns.length - 1];
    if (lastTurn && lastTurn.role === 'agent') {
      const textBlocks = (lastTurn.blocks ?? []).filter(b => b.type === 'text');
      for (let i = 0; i < textBlocks.length; i++) {
        const tb = textBlocks[i];
        const key = `${view.id}:${turns.length - 1}:${i}`;
        let prose = proseInstances.get(key);
        if (!prose) {
          prose = new mod.ProseMod.Prose();
          proseInstances.set(key, prose);
        }
        prose.markdown = tb.markdown ?? '';
        prose.streaming = tb.streaming === true;
        if ('streamBlock' in prose) prose.streamBlock = tb;
        const blocks = prose.blocks;
        visibleParsedCount += blocks.length;
        for (const b of blocks) {
          if (b.kind === 'code') mod.ProseMod.codeRuns(b.text, b.lang);
        }
      }
    }
  }
  return { ms: performance.now() - t0, visibleParsedCount, rowCount: rows.length };
}

/** Verify 64-bit mirror rev, bad-base recovery, and window-mismatch guard on Harmony's real Wire.applySessionPatch. */
function runSyncUnitAssertions(mod) {
  const MIRROR_REV = -(2 ** 40);
  const baseView = {
    id: 's-mirror', agent: 'fake', title: 'M', cwd: '/tmp', status: 'ready', running: true, rev: MIRROR_REV,
    earlier: { turns: 5, blocks: 0 },
    turns: [{ role: 'agent', blocks: [{ type: 'text', markdown: 'hello', streaming: true }] }],
  };
  const mirrorPatch = {
    id: 's-mirror', base: MIRROR_REV,
    view: { ...baseView, rev: MIRROR_REV + 1, turns: [] },
    keep: 0, turns: [{ role: 'agent', blocks: [] }], keepBlocks: 1, blocks: [],
  };
  const applied = mod.Wire.applySessionPatch(baseView, mirrorPatch);
  const mirrorRev64Bit = applied !== undefined && applied.rev === MIRROR_REV + 1;

  const badBase = mod.Wire.applySessionPatch(baseView, { ...mirrorPatch, base: MIRROR_REV + 99 });
  const badBaseRecovery = badBase === undefined;

  // Window guard: a patch whose view.earlier differs from current.earlier must be rejected (resync).
  const mismatchWindow = mod.Wire.applySessionPatch(baseView, {
    ...mirrorPatch,
    view: { ...baseView, rev: MIRROR_REV + 1, earlier: { turns: 2, blocks: 0 }, turns: [] },
  });
  const windowGuard = mismatchWindow === undefined;

  return { mirrorRev64Bit, badBaseRecovery, windowGuard };
}

export async function runHarmonySuite({ repoRoot = REPO, engineBin, fakeAgentPath, cases, rounds, onSample }) {
  const bundle = await buildHarmonyBundle(repoRoot);

  try {
    for (const spec of cases) {
      for (let r = 0; r < rounds; r++) {
        // Fresh module instance per round so module-level caches never bleed across independent rounds.
        const mod = await bundle.fresh();
        const syncAssertions = runSyncUnitAssertions(mod);
        const pairId = `${spec.caseId}#r${r}`;
        const trialId = `harmony-${spec.scenario}-${spec.caseId}-r${r}-${randomUUID().slice(0, 8)}`;

        if (spec.scenario === 'stream-append' || spec.scenario === 'stream-interact') {
          const fixture = getStreamFixture(spec.caseId);
          const engine = await launchEngine({ engineBin, fakeAgentPath });
          try {
            const sample = await runHarmonyStreamTrial({
              mod, engine, fixture, spec, pairId, trialId, syncAssertions,
            });
            onSample(sample);
          } finally {
            await engine.stop();
          }
        } else if (spec.scenario === 'history-open') {
          const shape = spec.caseId.split('/')[1];
          const engine = await launchEngine({
            engineBin,
            fakeAgentPath,
            seedFn: ({ home, cwd }) => seedHistoryHome(home, {
              targetBytes: 10 * 1024 * 1024, shape, seed: 27183, cwd, sessionId: 'mobile-perf-history',
            }),
          });
          try {
            const sample = await runHarmonyHistoryTrial({ mod, engine, spec, pairId, trialId });
            onSample(sample);
          } finally {
            await engine.stop();
          }
        } else if (spec.scenario === 'session-list') {
          const engine = await launchEngine({
            engineBin,
            fakeAgentPath,
            seedFn: ({ home, cwd }) => seedLargeSessionListHome(home, { count: 500, projectCount: 20, baseCwd: cwd }),
          });
          try {
            const sample = await runHarmonySessionListTrial({ mod, engine, spec, pairId, trialId });
            onSample(sample);
          } finally {
            await engine.stop();
          }
        }
      }
    }
  } finally {
    bundle.cleanup();
  }
}

function attachModel(mod, engine, onHostMessage) {
  const model = new mod.AppModelMod.AppModel();
  let lastFrameDecodeMs = 0;
  let frameMsgs = [];
  const transport = new NodeWsTransport(engine.proxyPort, engine.token);
  const origStart = transport.start.bind(transport);
  transport.start = (handlers) => {
    const origFrame = handlers.frame;
    handlers.frame = (text) => {
      const t0 = performance.now();
      frameMsgs = [];
      origFrame(text);
      const totalMs = performance.now() - t0;
      lastFrameDecodeMs = totalMs;
      // Report every envelope decoded in the frame (sharing frame decode time across its envelopes).
      const perMsgMs = frameMsgs.length > 0 ? totalMs / frameMsgs.length : totalMs;
      for (const msg of frameMsgs) onHostMessage?.(msg, perMsgMs);
    };
    origStart(handlers);
  };
  const origReceive = model.receive.bind(model);
  model.receive = (msg) => {
    frameMsgs.push(msg);
    origReceive(msg);
  };
  // Use connectPaired so AppModel executes its real EngineClient + ready() call over our NodeWsTransport.
  model.connectPaired('bench-host', transport, 'en');
  return { model, transport, getLastFrameDecodeMs: () => lastFrameDecodeMs };
}

async function runHarmonyStreamTrial({ mod, engine, fixture, spec, pairId, trialId, syncAssertions }) {
  const decodeApplySamples = [];
  const renderSamples = [];
  const interactSamples = [];
  let fullReloads = 0;
  let incrementalChanges = 0;
  let measuring = false;
  let settled = false;
  let pushCounter = 0;
  let interactTurnIdx = -1;

  const rowSource = new mod.LazyMod.LazyDataSource();
  rowSource.registerDataChangeListener({
    onDataReloaded() { if (measuring) fullReloads++; },
    onDataAdd() { if (measuring) incrementalChanges++; },
    onDataAdded() { if (measuring) incrementalChanges++; },
    onDataChange() { if (measuring) incrementalChanges++; },
    onDataChanged() { if (measuring) incrementalChanges++; },
    onDataDelete() { if (measuring) incrementalChanges++; },
    onDataDeleted() { if (measuring) incrementalChanges++; },
    onDataMove() { if (measuring) incrementalChanges++; },
    onDataMoved() { if (measuring) incrementalChanges++; },
    onDatasetChange() { if (measuring) incrementalChanges++; },
  });
  const proseInstances = new Map();

  let model;
  const { model: m, transport } = attachModel(mod, engine, (msg, applyMs) => {
    if (!measuring) return;
    if (msg.type === 'session' || msg.type === 'sessionPatch') {
      decodeApplySamples.push(applyMs);
      if (model.view) {
        const pass = measureRenderPass(mod, model, rowSource, proseInstances, model.view);
        renderSamples.push(pass.ms);
        pushCounter++;
        // For stream-interact, execute real product toggles on the older settled turn and verify visible state changed.
        if (spec.scenario === 'stream-interact' && interactTurnIdx >= 0 && pushCounter % 10 === 0
          && model.thread.newest > interactTurnIdx) {
          const ti0 = performance.now();
          const olderTurn = model.view.turns[interactTurnIdx];
          if (olderTurn && olderTurn.role === 'agent') {
            const msgView = new mod.TurnViewsMod.AgentMessage();
            msgView.turn = olderTurn;
            msgView.index = interactTurnIdx;
            msgView.thread = model.thread;
            msgView.actions = true;
            const revealable = msgView.revealable();
            const beforeShown = msgView.actionsShown();
            model.thread.toggleReveal(interactTurnIdx);
            const afterShown = msgView.actionsShown();
            const split = mod.FoldingMod.splitCodexBlocks((olderTurn.blocks ?? []).map(mod.FoldingMod.observed));
            const shownSteps = mod.FoldingMod.visibleSteps(split.process, []);
            const hiddenSteps = mod.FoldingMod.visibleSteps(split.process, ['thought']);
            const rowsHidden = mod.TurnViewsMod.buildThreadRows(model.view, model.thread.subagents, ['thought']);
            const rowsShown = mod.TurnViewsMod.buildThreadRows(model.view, model.thread.subagents, []);
            model.thread.toggleReveal(interactTurnIdx);
            const restoredShown = msgView.actionsShown();
            if (revealable && !beforeShown && afterShown && !restoredShown
              && shownSteps.length > 0 && hiddenSteps.length < shownSteps.length
              && rowsHidden.length > 0 && rowsShown.length > 0) {
              interactSamples.push(performance.now() - ti0);
            }
          }
        }
        if (!model.view.running && collectReplyText(model.view).includes(fixture.expectedMarkers[0])) {
          settled = true;
        }
      }
    }
  });
  model = m;

  try {
    await waitFor(() => model.synced, 15_000, 'harmony init');
    // Create a clean fake session before resetting counters and sending the perf prompt.
    model.post({ type: 'newSession', agent: 'fake', cwd: engine.cwd });
    await waitFor(() => model.summaries.length > 0, 15_000, 'newSession summary');
    const sessionId = model.summaries[0].id;
    model.open(sessionId);
    await waitFor(() => model.view?.id === sessionId && model.view.status === 'ready', 15_000, 'fresh session ready');
    if (spec.scenario === 'stream-interact') {
      // Seed one settled older turn (thought + text) before measuring so mid-stream interaction targets a real hidden/collapsible turn.
      model.send('default');
      await waitFor(
        () => model.view?.id === sessionId && !model.view.running && model.view.turns.length >= 2
          && model.view.turns[model.view.turns.length - 1]?.role === 'agent',
        15_000,
        'seed older turn settled',
      );
      interactTurnIdx = mod.Wire.earlierTurns(model.view) + model.view.turns.length - 1;
    }
    // Seed initial render pass outside the measurement window.
    measureRenderPass(mod, model, rowSource, proseInstances, model.view);

    engine.proxy.reset();
    const sentBefore = transport.sentMessages.length;
    measuring = true;
    model.send(fixture.promptCommand);
    await waitFor(() => settled, 90_000, `${spec.scenario}/${spec.caseId} stream settle`);
    measuring = false;

    const wire = engine.proxy.stats();
    const resyncs = transport.sentMessages.slice(sentBefore).filter(s => s.includes('"type":"resync"')).length;
    const finalText = collectReplyText(model.view);
    const actualHash = sha256(finalText);

    const assertions = {
      finalTextHash: actualHash === fixture.expectedFinalTextHash,
      tailMarker: finalText.includes(fixture.expectedMarkers[0]),
      noUnexpectedResync: resyncs === 0,
      ...(spec.scenario === 'stream-append' ? syncAssertions : {}),
      ...(spec.scenario === 'stream-interact' ? { interactionExecuted: interactSamples.length >= 5 } : {}),
    };

    const renderTotal = renderSamples.reduce((a, b) => a + b, 0);
    const decodeTotal = decodeApplySamples.reduce((a, b) => a + b, 0);
    return {
      scenario: spec.scenario,
      caseId: spec.caseId,
      trialId,
      pairId,
      valid: true,
      invalidReason: null,
      wire: { downBytes: wire.downBytes, upBytes: wire.upBytes },
      pipeline: {
        pushCount: decodeApplySamples.length,
        decodeApplyTotalMs: decodeTotal,
        decodeApplyP95Ms: quantile(decodeApplySamples, 0.95),
        renderWorkTotalMs: renderTotal,
        renderWorkP95Ms: quantile(renderSamples, 0.95),
        renderWorkMaxMs: renderSamples.length ? Math.max(...renderSamples) : 0,
        ...(spec.scenario === 'stream-interact' ? {
          interactCount: interactSamples.length,
          interactP95Ms: quantile(interactSamples, 0.95),
        } : {}),
        fullReloadCount: fullReloads,
        incrementalChangeCount: incrementalChanges,
        resyncCount: resyncs,
      },
      correctnessAssertions: assertions,
    };
  } finally {
    transport.close();
  }
}

async function runHarmonyHistoryTrial({ mod, engine, spec, pairId, trialId }) {
  const rowSource = new mod.LazyMod.LazyDataSource();
  const proseInstances = new Map();
  let model;
  let waitingWarmTarget = null;
  let warmReplyApplied = false;
  const { model: m, transport } = attachModel(mod, engine, (msg) => {
    // Baseline (no SessionViews): open() clears model.view, so any applied session/patch restores model.view.
    if (!waitingWarmTarget || model.sessionViews) return;
    if ((msg.type === 'session' && msg.session?.id === waitingWarmTarget && model.view?.id === waitingWarmTarget)
      || (msg.type === 'sessionPatch' && msg.patch?.id === waitingWarmTarget && model.view?.id === waitingWarmTarget)) {
      warmReplyApplied = true;
    }
  });
  model = m;
  // Candidate (SessionViews present): complete warm catch-up ONLY when whole() or patch() actually applies (rejecting 'stale' / undefined).
  if (model.sessionViews) {
    const sv = model.sessionViews;
    const origWhole = sv.whole.bind(sv);
    const origPatch = sv.patch.bind(sv);
    sv.whole = (next, present = true) => {
      const res = origWhole(next, present);
      if (waitingWarmTarget && present !== false && next?.id === waitingWarmTarget && res?.id === waitingWarmTarget) {
        warmReplyApplied = true;
      }
      return res;
    };
    sv.patch = (p, present = true) => {
      const res = origPatch(p, present);
      if (waitingWarmTarget && present !== false && p?.id === waitingWarmTarget && res !== undefined && res !== 'stale') {
        warmReplyApplied = true;
      }
      return res;
    };
  }

  try {
    await waitFor(() => model.synced && model.summaries.length >= 2, 15_000, 'history init');
    const targetId = engine.seedMeta.sessionId;
    const siblingId = engine.seedMeta.siblingId;

    // 1. Cold open of 10 MiB session from tail window (including visible viewport slice parsing).
    engine.proxy.reset();
    const sentBeforeCold = transport.sentMessages.length;
    const tCold0 = performance.now();
    model.open(targetId);
    await waitFor(() => model.view?.id === targetId && model.view.turns.length > 0, 30_000, 'cold open tail');
    const coldPass = measureRenderPass(mod, model, rowSource, proseInstances, model.view, { parseVisible: true, inspectHead: false });
    const coldRenderMs = coldPass.ms;
    const coldOpenMs = performance.now() - tCold0;
    const coldWire = engine.proxy.stats();

    const tailText = collectReplyText(model.view);
    const earlierPresent = model.view.earlier !== undefined && (model.view.earlier.turns > 0 || model.view.earlier.blocks > 0);
    const lastGlobalIdx = mod.Wire.earlierTurns(model.view) + model.view.turns.length - 1;
    const globalTurnIndexOk = lastGlobalIdx === engine.seedMeta.turnCount - 1;
    let visibleParsedOk = coldPass.visibleParsedCount > 0;

    // 2. Load earlier (3 pages), parsing the newly revealed top slice(s) on every page.
    const earlierTimes = [];
    for (let page = 0; page < 3; page++) {
      if (model.view.earlier === undefined) break;
      const beforeTurns = model.view.turns.length;
      const beforeBlocks = model.view.earlier.blocks;
      const t0 = performance.now();
      model.loadEarlier();
      await waitFor(
        () => model.view.turns.length > beforeTurns || (model.view.earlier?.blocks ?? 0) < beforeBlocks || model.view.earlier === undefined,
        20_000,
        `loadEarlier page ${page}`,
      );
      const ep = measureRenderPass(mod, model, rowSource, proseInstances, model.view, { parseVisible: true, inspectHead: true });
      if (ep.visibleParsedCount <= 0) visibleParsedOk = false;
      earlierTimes.push(performance.now() - t0);
    }

    // 3. Switch to sibling and back (warm switch: record preview time AND wait for real engine catch-up reply!).
    model.open(siblingId);
    await waitFor(() => model.view?.id === siblingId, 15_000, 'open sibling');

    engine.proxy.reset();
    const sentBeforeWarm = transport.sentMessages.length;
    warmReplyApplied = false;
    waitingWarmTarget = targetId;
    const tWarm0 = performance.now();
    model.open(targetId);
    await waitFor(() => model.view?.id === targetId && model.view.turns.length > 0, 20_000, 'warm preview');
    const warmPreviewMs = performance.now() - tWarm0;
    // Wait until the engine's actual session / sessionPatch reply is applied (not stale or rejected) before sampling wire bytes!
    await waitFor(() => warmReplyApplied && model.view?.id === targetId && model.view.turns.length > 0, 20_000, 'warm engine catch-up');
    waitingWarmTarget = null;
    const warmPass = measureRenderPass(mod, model, rowSource, proseInstances, model.view, { parseVisible: true, inspectHead: false });
    if (warmPass.visibleParsedCount <= 0) visibleParsedOk = false;
    const warmSwitchMs = performance.now() - tWarm0;
    const warmWire = engine.proxy.stats();
    const coldResyncs = transport.sentMessages.slice(sentBeforeCold, sentBeforeWarm).filter(s => s.includes('"type":"resync"')).length;
    const warmResyncs = transport.sentMessages.slice(sentBeforeWarm).filter(s => s.includes('"type":"resync"')).length;

    return {
      scenario: spec.scenario,
      caseId: spec.caseId,
      trialId,
      pairId,
      valid: true,
      invalidReason: null,
      wire: { coldOpenBytes: coldWire.downBytes, warmSwitchBytes: warmWire.downBytes },
      stage: {
        coldOpenMs,
        renderWorkMs: coldRenderMs,
        warmPreviewMs,
        warmSwitchMs,
        loadEarlierP95Ms: quantile(earlierTimes, 0.95),
        warmResyncCount: warmResyncs,
      },
      correctnessAssertions: {
        tailMarker: tailText.includes(engine.seedMeta.tailMarker),
        earlierWindowPresent: earlierPresent,
        globalTurnIndex: globalTurnIndexOk,
        visibleParsed: visibleParsedOk,
        noUnexpectedResync: coldResyncs === 0 && warmResyncs === 0,
      },
    };
  } finally {
    transport.close();
  }
}

async function runHarmonySessionListTrial({ mod, engine, spec, pairId, trialId }) {
  let initDecodeMs = 0;
  const listPatchTimes = [];
  const listBuildTimes = [];
  let model;
  let sessionList;

  const { model: m, transport } = attachModel(mod, engine, (msg, applyMs) => {
    if (msg.type === 'init') initDecodeMs = applyMs;
    if (msg.type === 'sessionsPatch') listPatchTimes.push(applyMs);
  });
  model = m;

  try {
    await waitFor(() => model.synced && model.summaries.length === 500, 20_000, '500-session init');
    sessionList = new mod.SessionListMod.SessionList();
    sessionList.model = model;
    sessionList.sidebar = false;
    sessionList.aboutToAppear();

    // Time initial entryList build + LazyDataSource replace on 500 sessions.
    const measureListBuild = () => {
      const t0 = performance.now();
      const entries = sessionList.entryList;
      sessionList.onEntryListChanged();
      const elapsed = performance.now() - t0;
      listBuildTimes.push(elapsed);
      return entries.length;
    };

    const initialEntryCount = measureListBuild();
    engine.proxy.reset();
    const sentBefore = transport.sentMessages.length;

    // Trigger 10 real pin/unpin mutations on the engine -> 10 real sessionsPatch pushes.
    const targetIds = engine.seedMeta.ids.slice(10, 20);
    for (let i = 0; i < targetIds.length; i++) {
      const beforeCount = listPatchTimes.length;
      model.post({ type: 'pinSession', id: targetIds[i], pinned: true });
      await waitFor(() => listPatchTimes.length > beforeCount, 10_000, `sessionsPatch ${i}`);
      measureListBuild();
    }

    const wire = engine.proxy.stats();
    const resyncs = transport.sentMessages.slice(sentBefore).filter(s => s.includes('"type":"resyncSessions"')).length;
    const pinnedCount = model.summaries.filter(s => s.pinned === true).length;

    return {
      scenario: spec.scenario,
      caseId: spec.caseId,
      trialId,
      pairId,
      valid: true,
      invalidReason: null,
      wire: { listPatchBytes: wire.downBytes },
      stage: {
        initDecodeMs,
        listPatchP95Ms: quantile(listPatchTimes, 0.95),
        listBuildP95Ms: quantile(listBuildTimes, 0.95),
        entryCount: initialEntryCount,
      },
      correctnessAssertions: {
        sessionCount500: model.summaries.length === 500,
        noUnexpectedResync: resyncs === 0,
        listParity: pinnedCount === 15,
      },
    };
  } finally {
    transport.close();
  }
}
