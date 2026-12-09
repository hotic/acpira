import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, open, readFile, realpath, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { getStreamFixture } from '../fixtures.mjs';

const scenario = 'stream-append';
const page = (method, ...args) => `window.__streamAppend.${method}(${args.map(x => JSON.stringify(x)).join(',')})`;
const sha256 = text => createHash('sha256').update(text, 'utf8').digest('hex');
const errorText = error => error instanceof Error ? error.message : String(error);
const isPush = row => row.dir === 'down' && (row.msgType === 'session' || row.msgType === 'sessionPatch');
const resyncBytes = Buffer.byteLength(JSON.stringify({ type: 'resync' }));
const isResync = row => row.dir === 'up' && row.msgType === 'other' && row.bytes === resyncBytes;

function textBlocks(view) {
  return view?.turns.flatMap(turn => turn.role === 'agent'
    ? turn.blocks.filter(block => block.type === 'text').map(block => block.markdown) : []) ?? [];
}

// Serialized into the WebView, with the production SessionViews (including applySessionPatch) bundled as a shadow.
function installSpy(SessionViews, textBlocks, marker, focusAfterMs) {
  const views = new SessionViews();
  let phase = 'setup', previousId, targetId, initial, recovery, focusTimer, focusFrame;
  let sentPageMs, markerWireIndex, markerDomMs, markerObserver, focusProbe;
  const observed = [];
  const interruptions = [];
  const hasTextChange = p => p.textAppend !== undefined || p.textStreaming !== undefined || p.textEndedAt !== undefined;
  function equal(a, b) {
    if (a === b) return true;
    if (!a || !b || typeof a !== 'object' || typeof b !== 'object' || Array.isArray(a) !== Array.isArray(b)) return false;
    const keys = Object.keys(a);
    return keys.length === Object.keys(b).length && keys.every(key => Object.hasOwn(b, key) && equal(a[key], b[key]));
  }
  const composer = () => document.querySelector('textarea[data-main-composer]:not([disabled])');
  const hasMarker = view => {
    const blocks = view?.turns.at(-1)?.blocks;
    return blocks?.some(block => block.type === 'text' && block.markdown.endsWith(marker));
  };
  function markerInDom() {
    const last = [...document.querySelectorAll('[data-thread] [data-part="agent-message"]')].at(-1);
    return !!last?.textContent.includes(marker);
  }
  function watchMarker() {
    markerObserver = new MutationObserver(() => {
      if (!markerInDom()) return;
      markerDomMs = performance.now();
      markerObserver.disconnect();
    });
    markerObserver.observe(document.body, { subtree: true, childList: true, characterData: true });
  }
  function scheduleFocus() {
    const plannedPageMs = performance.now() + focusAfterMs;
    focusTimer = setTimeout(() => {
      if (phase !== 'stream' || views.current?.running !== true) return;
      const field = composer();
      const dispatchedPageMs = performance.now();
      focusProbe = { plannedPageMs, dispatchedPageMs, alreadyFocused: !!field && document.activeElement === field };
      if (!field) return;
      field.focus({ preventScroll: true });
      if (document.activeElement !== field) return;
      focusProbe.handledPageMs = performance.now();
      focusFrame = requestAnimationFrame(() => { focusProbe.nextRafPageMs = performance.now(); });
    }, focusAfterMs);
  }
  function onMessage(event) {
    // init.js registered its capture listener first, so trusted host tickets are already decoded here.
    if (!event.isTrusted || event.source !== window) return;
    const msg = event.data;
    if (msg?.type === 'init' && phase === 'setup') { views.init(msg.state.active); return; }
    if (phase === 'stream' && ['init', 'noSession', 'sessionUnavailable', 'sessionEarlier'].includes(msg?.type)) {
      interruptions.push(msg.type);
    }
    const whole = msg?.type === 'session';
    if (!whole && msg?.type !== 'sessionPatch') return;
    const id = whole ? msg.session.id : msg.patch.id;
    if (phase === 'fresh' && targetId === undefined && whole && msg.session.agent === 'fake' && id !== previousId) targetId = id;
    if (phase !== 'setup' && id !== targetId) return;
    if (phase === 'recovery') {
      if (whole && !recovery) recovery = msg.session;
      return;
    }
    if (phase === 'stopped') return;
    const pageReceivedMs = performance.now();
    const next = whole ? views.whole(msg.session) : views.patch(msg.patch);
    views.evict(msg.evicted);
    const applyMs = performance.now() - pageReceivedMs;
    if (phase !== 'stream') return;
    observed.push({ msg, next, pageReceivedMs, applyMs });
    if (next && next !== 'stale') {
      if (next.running && focusTimer === undefined) scheduleFocus();
      if (markerWireIndex === undefined && hasMarker(next)) {
        markerWireIndex = observed.length - 1;
        watchMarker();
      }
    }
  }
  window.addEventListener('message', onMessage, true);
  window.__streamAppend = {
    fresh(cwd) {
      const current = views.current;
      previousId = current?.id ?? targetId;
      // newSession keeps a clean matching draft, for example the one just created by the project picker.
      const clean = current?.agent === 'fake' && current.running === false && current.turns.length === 0 &&
        (current.status === 'starting' || current.status === 'ready');
      targetId = clean ? current.id : undefined;
      recovery = undefined;
      phase = 'fresh';
      window.__acpiraApi.postMessage({ type: 'newSession', agent: 'fake', cwd });
    },
    freshReady: () => !!targetId && views.current?.id === targetId && views.current.status === 'ready' &&
      views.current.running === false && views.current.turns.length === 0 && !!composer() &&
      !document.querySelector('[data-thread] [data-turn]'),
    send(text) {
      initial = views.current;
      phase = 'stream';
      observed.length = interruptions.length = 0;
      focusTimer = focusFrame = focusProbe = markerDomMs = markerWireIndex = undefined;
      sentPageMs = performance.now();
      window.__acpiraApi.postMessage({ type: 'send', sessionId: targetId, text });
    },
    settled: () => views.current?.running === false && hasMarker(views.current) && markerDomMs !== undefined,
    stop() {
      phase = 'stopped';
      clearTimeout(focusTimer);
      cancelAnimationFrame(focusFrame);
      markerObserver?.disconnect();
    },
    snapshot({ prefixLengths, finalBlocks, promptCommand, rewrite }) {
      let full = initial, lastChunks = 0, reusedTurns = 0, reusedBlocks = 0, sawDraft = false, sawRewrite = false;
      const toolBlock = view => rewrite && view?.turns.at(-1)?.blocks?.find(b => b.type === 'tool_call' && b.id === rewrite.toolCallId);
      const toolText = block => block?.content?.type === 'text' ? block.content.text : null;
      // Re-encoding and deep parity checks run outside the timing window.
      const encoder = new TextEncoder();
      const chunkForLength = new Map(prefixLengths.map((length, n) => [length, n]));
      const finalText = finalBlocks.join('');
      const steps = observed.map(({ msg, next, pageReceivedMs, applyMs }) => {
        const before = full;
        const p = msg.patch;
        if (!p) full = msg.session;
        else if (full?.id === p.id && full.rev === p.base) {
          // Independent full-view reconstruction; compare all fields against the incremental production reducer.
          const tail = p.turns.slice();
          const base = full.turns[p.keep];
          const kept = p.keepBlocks === undefined ? undefined : base?.blocks?.slice(0, p.keepBlocks);
          const target = kept?.at(-1);
          const textChanged = hasTextChange(p);
          if (p.keepBlocks !== undefined && (base?.role !== 'agent' || tail[0]?.role !== 'agent' || !Number.isSafeInteger(p.keepBlocks) || p.keepBlocks < 0 || kept?.length !== p.keepBlocks) ||
            textChanged && (target?.type !== 'text' || (p.textAppend !== undefined && typeof p.textAppend !== 'string') ||
              (p.textStreaming !== undefined && typeof p.textStreaming !== 'boolean' && p.textStreaming !== 'sealed') ||
              (p.textEndedAt !== undefined && (target.endedAt !== undefined || !Number.isSafeInteger(p.textEndedAt))))) {
            full = undefined;
          } else {
            if (kept) {
              if (textChanged) {
                const block = { ...target, markdown: target.markdown + (p.textAppend ?? '') };
                if (p.textStreaming === true) block.streaming = true;
                else if (p.textStreaming === false) delete block.streaming;
                else if (p.textStreaming === 'sealed') block.streaming = false;
                if (p.textEndedAt !== undefined) block.endedAt = p.textEndedAt;
                kept[kept.length - 1] = block;
              }
              tail[0] = { ...tail[0], blocks: kept.concat(p.blocks ?? []) };
            }
            full = { ...p.view, turns: full.turns.slice(0, p.keep).concat(tail) };
          }
        }
        const updated = next === 'stale' ? undefined : next;
        const blocks = textBlocks(updated);
        const text = blocks.join('');
        const tool = toolText(toolBlock(updated));
        if (rewrite && tool === rewrite.before) sawDraft = true;
        if (rewrite && p && sawDraft && tool === rewrite.after) sawRewrite = true;
        const chunks = chunkForLength.get(text.length);
        const replayEqual = !!next && next !== 'stale' && (!p || p.base === before?.rev && next.rev >= before.rev) &&
          equal(next, full) && chunks !== undefined && chunks >= lastChunks &&
          finalText.startsWith(text) && blocks.every((block, i) => finalBlocks[i]?.startsWith(block) &&
            (i === blocks.length - 1 || block === finalBlocks[i])) &&
          (next.turns.length === 0 || next.turns[0]?.role === 'user' && next.turns[0].text === promptCommand);
        lastChunks = chunks ?? lastChunks;
        return { msgType: msg.type, pageReceivedMs, applyMs, rev: (p?.view ?? msg.session).rev,
          base: p?.base ?? null, keep: p?.keep ?? null, keepBlocks: p?.keepBlocks ?? null,
          utf8Bytes: encoder.encode(JSON.stringify(msg)).length, chunks: chunks ?? null, running: updated?.running, replayEqual,
          ...(p?.textStreaming !== undefined ? { textStreaming: p.textStreaming } : {}),
          ...(p?.textEndedAt !== undefined ? { textEndedAt: p.textEndedAt } : {}),
          ...(rewrite ? { toolText: tool } : {}) };
      });
      let previous = initial;
      for (const [i, { msg, next }] of observed.entries()) {
        const p = msg.patch;
        const checks = [];
        if (p && previous && next && next !== 'stale') {
          const userKept = previous.turns[0]?.role === 'user' && next.turns[0]?.id === previous.turns[0].id;
          for (let j = 0; j < Math.max(p.keep, userKept ? 1 : 0); j++) {
            checks.push(previous.turns[j] === next.turns[j]);
            reusedTurns++;
          }
          const unchangedBlocks = (p.keepBlocks ?? 0) - Number(hasTextChange(p));
          for (let j = 0; j < unchangedBlocks; j++) {
            const held = previous.turns[p.keep]?.blocks?.[j];
            checks.push(held !== undefined && held === next.turns[p.keep]?.blocks?.[j]);
            reusedBlocks++;
          }
        }
        steps[i].referencesReused = checks.every(Boolean);
        if (next && next !== 'stale') previous = next;
      }
      const final = views.current;
      const tool = toolBlock(final);
      return { steps, targetId, initialRev: initial?.rev, finalRev: final?.rev, finalBlocks: textBlocks(final),
        toolText: toolText(tool), toolStatus: tool?.status, sawDraft, sawRewrite,
        reusedTurns, reusedBlocks, interruptions, markerWireIndex, markerDomMs, sentPageMs, focusProbe,
        settled: this.settled(), healthy: final?.status === 'ready' && !final.error && final.turns.at(-1)?.stop === 'end_turn' };
    },
    injectBadBase() {
      const current = views.current;
      phase = 'recovery';
      // A bad base with a newer target rev reaches the resync branch; an equal rev is merely stale.
      const patch = { id: targetId, base: -999999, keep: current.turns.length, turns: [],
        view: { ...current, turns: [], rev: current.rev + 1 } };
      window.dispatchEvent(new MessageEvent('message', { source: window, data: { type: 'sessionPatch', patch } }));
    },
    recovered: () => !!recovery,
    recoveryResult() {
      const settled = views.current;
      return { rev: recovery?.rev, fullViewEqual: !!recovery && equal(recovery, settled),
        text: textBlocks(recovery).join(''), idle: recovery?.running === false, markerInDom: markerInDom() };
    },
  };
  return true;
}

async function makeShadowBundle() {
  if (process.env.ACPIRA_SESSION_VIEWS_BUNDLE) return readFile(process.env.ACPIRA_SESSION_VIEWS_BUNDLE, 'utf8');
  const { build } = await import('esbuild');
  const entry = fileURLToPath(new URL('../../../../packages/ui/sessionViews.ts', import.meta.url));
  const result = await build({ entryPoints: [entry], bundle: true, write: false, format: 'iife',
    platform: 'browser', globalName: 'StreamAppendShadow', target: 'es2018' });
  return result.outputFiles[0].text;
}

async function readSourceLog(path, offset, fixture) {
  const file = await open(path, 'r');
  try {
    const size = (await file.stat()).size;
    const bytes = Buffer.alloc(Math.max(0, size - offset));
    const { bytesRead } = await file.read(bytes, 0, bytes.length, offset);
    const rows = bytes.subarray(0, bytesRead).toString('utf8').trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
    const summary = rows.at(-1);
    const chunks = rows.filter(row => row.summary !== true);
    let sourceBytes = 0;
    const complete = chunks.map((row, index) => {
      const expected = fixture.events[index];
      sourceBytes += row.utf8Bytes;
      return row.scenario === scenario && row.variant === fixture.kind && row.seq === index && row.blockKind === 'text' &&
        row.scheduledMs === index * fixture.intervalMs && Number.isFinite(row.sentMs) && row.sentMs >= row.scheduledMs &&
        row.sentMs >= (chunks[index - 1]?.sentMs ?? 0) && expected && row.utf8Bytes === Buffer.byteLength(expected.text) &&
        row.totalUtf8Bytes === sourceBytes;
    }).every(Boolean) && rows.length === chunks.length + 1 && chunks.length === fixture.stats.appendCount &&
      sourceBytes === fixture.stats.sourceUtf8Bytes && summary?.summary === true && summary.scenario === scenario &&
      summary.variant === fixture.kind && summary.chunks === chunks.length && summary.totalUtf8Bytes === sourceBytes &&
      summary.finalSha256 === fixture.expectedFinalTextHash && summary.marker === fixture.expectedMarkers[0] &&
      Number.isFinite(summary.durationMs) && summary.durationMs >= (chunks.at(-1)?.sentMs ?? 0);
    return { chunks, summary, sourceBytes, complete };
  } finally { await file.close(); }
}

function analyzeHops(bridge, spy, source, calibration) {
  const { steps, markerDomMs, markerWireIndex } = spy;
  const full = bridge.byType.session, patch = bridge.byType.sessionPatch;
  const pushes = bridge.samples.filter(isPush);
  const bridgeBytes = full.bytes + patch.bytes;
  const enginePushes = full.count + patch.count;
  const matchingHops = !bridge.samplesDropped && enginePushes === pushes.length && steps.length === pushes.length &&
    steps.every((step, i) => step.msgType === pushes[i].msgType);
  const { offsetMs: offset, uncertaintyMs } = calibration?.clocks?.pagePerformanceNow ?? {};
  const clockAligned = matchingHops && Number.isFinite(offset);
  let backlogMax = null;
  if (clockAligned) {
    let drained = 0;
    backlogMax = 0;
    for (const [i, push] of pushes.entries()) {
      while (drained < i && steps[drained].pageReceivedMs + offset <= push.hostMs) drained++;
      backlogMax = Math.max(backlogMax, i + 1 - drained);
    }
  }
  const markerStep = steps[markerWireIndex], markerPush = clockAligned ? pushes[markerWireIndex] : undefined;
  const apply = steps.filter(s => s.msgType === 'sessionPatch').map(s => s.applyMs).sort((a, b) => a - b);
  const firstChunk = source.chunks[0], lastChunk = source.chunks.at(-1);
  return {
    matchingHops,
    hopByteMetrics: { sourceChunks: source.chunks.length, sourceBytes: source.sourceBytes, enginePushes,
      bridgeMessages: bridge.downMessages, bridgeBytes, bridgePatchMessages: patch.count, bridgePatchBytes: patch.bytes,
      bridgeFullSessionMessages: full.count, bridgeFullSessionBytes: full.bytes,
      pageMessages: steps.length, pageBytes: steps.reduce((sum, step) => sum + step.utf8Bytes, 0),
      amplificationRatio: bridgeBytes / Math.max(1, source.sourceBytes) },
    stageTimings: {
      streamDurationMs: lastChunk ? lastChunk.sentMs - firstChunk.sentMs : null,
      lastSegmentDisplayDelayMs: markerPush && markerDomMs !== undefined ? Math.max(0, markerDomMs + offset - markerPush.hostMs) : null,
      bridgeToPageClockUncertaintyMs: clockAligned ? uncertaintyMs : null,
      lastSegmentPageToDomMs: markerStep && markerDomMs !== undefined ? markerDomMs - markerStep.pageReceivedMs : null,
      pageApplyP95Ms: apply[Math.ceil(apply.length * 0.95) - 1] ?? null,
      backlogMax,
    },
  };
}

async function checkBadBase(session, expectedHash) {
  await session.bridgeStats({ reset: true, bridgeTrace: true });
  await session.eval(page('injectBadBase'));
  let error;
  try { await session.waitFor('full session after bad base', page('recovered'), 10_000); }
  catch (caught) { error = errorText(caught); }
  const result = await session.eval(page('recoveryResult'));
  const bridge = await session.bridgeStats({ reset: false });
  // The smoke bridge groups unclassified uplink types under "other". Match the exact compact resync payload size
  // and require an ordered, trusted full reply for the active session.
  const reply = bridge.samples.find(row => row.dir === 'down' && row.msgType === 'session');
  const requests = bridge.samples.filter(isResync);
  const { text, ...view } = result;
  const hash = sha256(text);
  return { ...view, hash, error, bridge, passed: !error && !bridge.samplesDropped && requests.length === 1 &&
    !!reply && requests[0].hostMs <= reply.hostMs && result.idle && result.markerInDom && result.fullViewEqual && hash === expectedHash };
}

async function runRound(ctx, session, caseId, round, fixture, projectDir, logPath) {
  const { harness, outDir } = ctx;
  const trialId = harness.makeTrialId(scenario, caseId, round);
  const sample = { scenario, caseId, trialId, pairId: harness.makePairId(caseId, round), valid: true, invalidReason: null,
    rafMetrics: {}, presentationMetrics: {}, hopByteMetrics: {}, stageTimings: {}, inputTimings: {}, correctnessAssertions: {}, rawTraces: [] };
  const errors = [];
  const capture = async (description, run) => {
    try { return await run(); }
    catch (error) { errors.push(`${description}: ${errorText(error)}`); return null; }
  };
  try {
    await session.eval(page('fresh', projectDir));
    await session.waitFor('fresh idle fake session with an empty transcript', page('freshReady'), 30_000);
    if (ctx.mode !== 'diagnostic') await session.ensureForeground();
    const file = await open(logPath, 'a');
    let offset;
    try { offset = (await file.stat()).size; } finally { await file.close(); }
    await session.bridgeStats({ reset: true, bridgeTrace: true });
    const started = await capture('start native trace', () => session.traceStart());
    let raf, trace;
    try {
      await session.startRaf();
      await session.eval(page('send', fixture.promptCommand));
      await capture('settled stream and rendered marker', () => session.waitFor('settled stream and rendered marker', page('settled'), 60_000));
    } finally {
      await capture('stop page spy', () => session.eval(page('stop')));
      raf = await capture('stop rAF', () => session.stopRaf());
      if (started) trace = await capture('stop native trace', () => session.traceStop(started.traceId));
    }
    const bridge = await session.bridgeStats({ reset: false });
    const source = await capture('read fake-agent log', () => readSourceLog(logPath, offset, fixture));
    if (!source?.complete) errors.push('Fake-agent log does not account for every fixture chunk and its final summary');
    let length = 0;
    const prefixLengths = [0, ...fixture.events.map(event => length += event.text.length)];
    const spy = await session.eval(page('snapshot', { prefixLengths, finalBlocks: fixture.finalBlocks,
      promptCommand: fixture.promptCommand, rewrite: fixture.rewrite }));
    const calibration = session.clockCalibration;
    const hops = analyzeHops(bridge, spy, source ?? { chunks: [], sourceBytes: 0 }, calibration);
    if (!hops.matchingHops) errors.push('Bridge and page session/patch samples do not align');
    const refreshHz = session.envInfo?.refreshHz;
    if (raf) sample.rafMetrics = harness.computeFrameMetrics(raf.intervalsMs ?? raf, refreshHz, 'raf');
    if (trace) sample.presentationMetrics = harness.traceToPresentationMetrics(trace, refreshHz);
    sample.hopByteMetrics = hops.hopByteMetrics;
    sample.stageTimings = hops.stageTimings;
    sample.inputTimings = { probed: !!spy.focusProbe, source: 'dom-focus', ...spy.focusProbe };
    const finalHash = sha256(spy.finalBlocks.join(''));
    const recovery = spy.settled ? await capture('bad-base recovery', () => checkBadBase(session, fixture.expectedFinalTextHash)) : null;
    const hasPatch = spy.steps.some(step => step.msgType === 'sessionPatch');
    const replay = hasPatch && spy.steps.every(step => step.replayEqual);
    sample.correctnessAssertions = {
      finalTextHash: finalHash === fixture.expectedFinalTextHash,
      perStepReplayEqual: replay && spy.settled && !!recovery?.fullViewEqual,
      unchangedReferencesReused: spy.reusedTurns > 0 && spy.steps.every(step => step.referencesReused),
      // The first push can establish the live turn with a whole view; after that the patch chain must be continuous.
      noUnexpectedResync: hops.matchingHops && !bridge.samples.some(isResync) && spy.interruptions.length === 0 &&
        spy.steps.every((step, i) => step.msgType === 'sessionPatch' || i === 0 && step.running && step.replayEqual),
      badBaseRecovery: !!recovery?.passed,
      compatibilityFallback: replay && spy.healthy && spy.finalBlocks.length === fixture.stats.blockCount &&
        finalHash === fixture.expectedFinalTextHash && (!fixture.rewrite ||
          spy.sawRewrite && spy.toolText === fixture.rewrite.after && spy.toolStatus === 'completed'),
    };
    const name = trialId.replace(/[^\w.-]/g, '_');
    const { finalBlocks: _text, ...pageReport } = spy;
    sample.rawTraces.push(await harness.writeRawTrace(outDir, `${name}.hops.json`, {
      kind: 'stream-hops', source, bridge, page: pageReport, finalHash, calibratedClocks: calibration, recovery,
    }));
    if (raf) sample.rawTraces.push(await harness.writeRawTrace(outDir, `${name}.raf.json`, { kind: 'raf', ...raf }, 'pagePerformanceNow'));
    if (trace) sample.rawTraces.push(await harness.writeRawTrace(outDir, `${name}.native.json`, trace, calibration?.referenceClock));
    if (round === 0) {
      const path = await capture('round zero screenshot', () => session.screenshot(`${name}.png`));
      if (path) sample.rawTraces.push({ kind: 'screenshot', path });
    }
    await capture('refresh environment', () => session.refreshEnv());
    sample.envInfo = session.envInfo;
  } catch (error) { errors.push(errorText(error)); }
  if (errors.length) { sample.valid = false; sample.invalidReason = errors.join('; '); }
  return sample;
}

export async function runStreamAppend(ctx) {
  const { manifest, harness, appPath, enginePath, fakeAgentPath, outDir, casesFilter, rounds } = ctx;
  const cases = Object.keys(manifest.scenarios[scenario].cases).filter(caseId => !casesFilter || casesFilter.has(caseId));
  if (!cases.length) return [];
  const bundle = await makeShadowBundle();
  const samples = [];
  for (const caseId of cases) {
    const fixture = getStreamFixture(caseId, manifest);
    const root = await mkdtemp(join(tmpdir(), 'acpira-stream-append-'));
    let session;
    try {
      const perfLogPath = join(root, 'source.ndjson');
      const projectDir = join(root, 'project');
      await mkdir(projectDir);
      const canonicalProjectDir = await realpath(projectDir);
      session = await harness.launchSession({ appPath, enginePath, fakeAgentPath, projectDir: canonicalProjectDir,
        extraEnv: { FAKE_PERF_LOG: perfLogPath }, foreground: ctx.suite !== 'diagnostic', outDir });
      await session.installPageBench();
      await session.eval(`(() => { ${bundle}\nreturn (${installSpy})(StreamAppendShadow.SessionViews, ${textBlocks}, ${JSON.stringify(fixture.expectedMarkers[0])}, 500); })()`);
      await session.openProjectFolder(canonicalProjectDir);
      await session.calibrateClock();
      for (let round = 0; round < rounds; round++) {
        const sample = await runRound(ctx, session, caseId, round, fixture, canonicalProjectDir, perfLogPath);
        await ctx.onSample?.(sample);
        samples.push(sample);
      }
    } finally {
      try { await session?.quit(); } finally { await rm(root, { recursive: true, force: true }); }
    }
  }
  return samples;
}
