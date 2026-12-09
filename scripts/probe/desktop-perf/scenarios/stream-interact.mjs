import { createHash } from 'node:crypto';
import { mkdtemp, realpath, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { getStreamFixture } from '../fixtures.mjs';

const SCENARIO = 'stream-interact';
const COMPOSER = '.composer-field textarea[data-main-composer]';
const THREAD = '[data-thread]';
const PROSE = '[data-part="agent-message"] .acp-prose:not(.acp-thought)';
const SETTLE_MS = 500;
const IDLE_PRELOAD_MS = 800;
const BOTTOM_PX = 32;
const ANCHOR_DRIFT_PX = 8;
const OBSERVER = 'window.__perfStreamInteract';
const query = selector => `document.querySelector(${JSON.stringify(selector)})`;
const invoke = (fn, ...args) => `(${fn.toString()})(${args.map(value => JSON.stringify(value)).join(', ')})`;

// Read the running edge from the production bridge, without reconstructing or retaining every transcript push.
function installObserver(sessionId, selectors, scrollUp, bottomPx, anchorAfterMs) {
  const bench = window.__perfStreamInteract = { echoes: [], scroll: [], wheels: [], settleIntervalsMs: [] };
  const thread = document.querySelector(selectors.thread);
  let frame;
  let input;
  let inputListener;
  let anchor;
  let lastFrameMs;
  let startedAt = Infinity;
  let lastWheelAt = -Infinity;
  let lastScrollAt = -Infinity;
  const message = ({ data, isTrusted, source }) => {
    if (!isTrusted || source !== window) return;
    const view = data?.type === 'session' ? data.session : data?.type === 'sessionPatch' ? data.patch.view : null;
    if (view?.id !== sessionId || bench.sentAt == null || bench.endedAt != null) return;
    if (view.running) bench.runningAt ??= performance.now();
    else if (bench.runningAt != null && view.running === false) bench.endedAt = performance.now();
  };
  window.addEventListener('message', message);

  bench.send = text => {
    bench.runningAt = bench.endedAt = null;
    bench.sentAt = performance.now();
    window.__acpiraApi.postMessage({ type: 'send', sessionId, text });
    return bench.sentAt;
  };
  bench.trackTyping = () => {
    input = document.querySelector(selectors.composer);
    inputListener = event => {
      const row = { seq: bench.echoes.length, valueLen: input.value.length, value: input.value, inputPageMs: performance.now(), trusted: event.isTrusted };
      bench.echoes.push(row);
      requestAnimationFrame(() => requestAnimationFrame(() => { row.visiblePageMs = performance.now(); }));
    };
    input.addEventListener('input', inputListener);
  };
  bench.composerReady = () => {
    const el = document.querySelector(selectors.composer);
    return el === input && document.activeElement === el && el.value === '' && !el.disabled && !el.readOnly;
  };
  const wheel = e => {
    if (!e.isTrusted || !e.deltaY) return;
    lastWheelAt = performance.now();
    bench.wheels.push({ pageMs: lastWheelAt, dy: e.deltaY });
    if (scrollUp) anchor = null;
  };
  const scrolled = () => { lastScrollAt = performance.now(); };
  const onScrollFrame = pageMs => {
    const { scrollTop, scrollHeight, clientHeight } = thread;
    const distance = scrollHeight - scrollTop - clientHeight;
    const detached = thread.hasAttribute('data-more-below');
    // Let every scheduled wheel burst and its smooth scroll finish before establishing the fixed reading anchor.
    if (scrollUp && !anchor && bench.wheels.length >= 1 && pageMs - startedAt >= anchorAfterMs
      && detached && distance > bottomPx && pageMs - Math.max(lastWheelAt, lastScrollAt) >= 150) {
      const view = thread.getBoundingClientRect();
      const middle = (view.top + view.bottom) / 2;
      let best = Infinity;
      for (const node of thread.querySelectorAll(`${selectors.prose} :is(p, pre)`)) {
        const box = node.getBoundingClientRect();
        if (box.height <= 0 || box.bottom <= view.top || box.top >= view.bottom) continue;
        const gap = Math.abs((box.top + box.bottom) / 2 - middle);
        if (gap < best) { best = gap; anchor = { node }; }
      }
      if (anchor) {
        const { node } = anchor;
        const owner = node.closest('[data-part="agent-message"]');
        anchor.turn = owner.getAttribute('data-turn');
        anchor.tag = node.localName;
        anchor.text = node.textContent;
        anchor.index = Array.from(owner.querySelectorAll(`${selectors.prose} ${anchor.tag}`)).indexOf(node);
        bench.anchor = { turn: anchor.turn, tag: anchor.tag, index: anchor.index, text: anchor.text };
      }
    }
    if (anchor && !anchor.node.isConnected) {
      // Streamdown can rebuild a settled block. Measure the same prose block across the renderer swap.
      const owner = thread.querySelector(`[data-part="agent-message"][data-turn="${anchor.turn}"]`);
      const next = owner?.querySelectorAll(`${selectors.prose} ${anchor.tag}`)[anchor.index];
      if (next?.textContent === anchor.text) anchor.node = next;
    }
    bench.scroll.push({ pageMs, scrollTop, scrollHeight, clientHeight, distance, detached,
      anchorTop: anchor?.node.isConnected ? anchor.node.getBoundingClientRect().top : null });
  };
  const noteBlur = () => { bench.lostFocus = true; };
  bench.start = (streaming, trackScroll, settleMs) => {
    startedAt = performance.now();
    window.addEventListener('blur', noteBlur);
    if (trackScroll) {
      thread.addEventListener('wheel', wheel, { passive: true, capture: true });
      thread.addEventListener('scroll', scrolled, { passive: true });
    }
    if (streaming) {
      const tick = now => {
        const end = bench.endedAt;
        if (end != null && now > end && lastFrameMs < end + settleMs && now > lastFrameMs) {
          bench.settleIntervalsMs.push(now - lastFrameMs);
          if (now >= end + settleMs) bench.settleObserved = true;
        }
        lastFrameMs = now;
        if (trackScroll) onScrollFrame(performance.now());
        if (trackScroll || !bench.settleObserved) frame = requestAnimationFrame(tick);
      };
      frame = requestAnimationFrame(tick);
    }
    return performance.now();
  };
  bench.stop = () => {
    cancelAnimationFrame(frame);
    window.removeEventListener('blur', noteBlur);
    thread.removeEventListener('wheel', wheel, true);
    thread.removeEventListener('scroll', scrolled);
    if (inputListener) input.removeEventListener('input', inputListener);
    window.removeEventListener('message', message);
    return { echoes: bench.echoes, scroll: bench.scroll, wheels: bench.wheels, anchor: bench.anchor, sentAt: bench.sentAt,
      runningAt: bench.runningAt, endedAt: bench.endedAt, draft: input?.value, lostFocus: !!bench.lostFocus,
      settleIntervalsMs: bench.settleIntervalsMs };
  };
}

// Ask for the canonical final view only after timing; a resync in the measured window re-sends the whole transcript.
function readFinalTurn(sessionId) {
  return new Promise((resolve, reject) => {
    const stop = () => { clearTimeout(timeout); window.removeEventListener('message', receive); };
    const receive = ({ data, isTrusted, source }) => {
      const view = data?.session;
      if (!isTrusted || source !== window || data?.type !== 'session' || view?.id !== sessionId) return;
      stop();
      const turn = view.turns.at(-1);
      resolve({ index: view.turns.length - 1, finished: !view.running && turn?.role === 'agent' && turn.stop === 'end_turn',
        text: (turn?.blocks ?? []).filter(block => block.type === 'text').map(block => block.markdown).join('') });
    };
    const timeout = setTimeout(() => { stop(); reject(new Error('No final session view from the desktop bridge')); }, 10_000);
    window.addEventListener('message', receive);
    window.__acpiraApi.postMessage({ type: 'resync' });
  });
}

function verifyProse(threadSelector, proseSelector, index, marker, links, linkPrefix, expectedParagraph) {
  const thread = document.querySelector(threadSelector);
  const prose = [...thread.querySelectorAll(proseSelector)].filter(el =>
    el.closest('[data-part="agent-message"]').getAttribute('data-turn') === String(index));
  const descendants = selector => prose.flatMap(el => Array.from(el.querySelectorAll(selector)));
  const normalized = text => text.replace(/\s+/g, ' ').trim();
  const renderedLinks = descendants('a[href]').map(a => ({ href: a.getAttribute('href'), label: normalized(a.textContent) }))
    .filter(link => link.href.startsWith(linkPrefix));
  const tailMarker = prose.some(el => el.textContent.includes(marker));
  const linkSemantics = renderedLinks.length === links.length
    && links.every(link => renderedLinks.some(row => row.href === link.href && row.label === link.label));
  const markdownSemantics = descendants('strong, [data-streamdown="strong"]').length > 0
    && descendants('code').some(code => !code.closest('pre') && code.textContent === 'code_token_0')
    && descendants('pre code').some(code => code.textContent.includes('const sample_0'));
  const paragraph = descendants('p').find(el => el.textContent.includes('code_token_0'));
  const selection = window.getSelection();
  let selectedText = '';
  let selectionStable = false;
  if (paragraph && selection) {
    const range = document.createRange();
    range.selectNodeContents(paragraph);
    const { scrollTop, scrollHeight } = thread;
    const before = paragraph.getBoundingClientRect();
    try {
      selection.removeAllRanges();
      selection.addRange(range);
      selectedText = normalized(selection.toString());
      const after = paragraph.getBoundingClientRect();
      selectionStable = paragraph.isConnected && before.top === after.top && before.height === after.height
        && thread.scrollTop === scrollTop && thread.scrollHeight === scrollHeight;
    } finally {
      selection.removeAllRanges();
    }
  }
  return { tailMarker, linkSemantics, markdownSemantics, selectionAndCopy: selectionStable && selectedText === normalized(expectedParagraph),
    renderedLinks, selectedText };
}

const clickActions = (point, atMs = 0) => [
  { kind: 'mouseDown', atMs, ...point }, { kind: 'mouseUp', atMs: atMs + 20, ...point },
];

async function inputSchedule(session, actions) {
  const report = await session.inputCall({ op: 'inputSchedule', mode: 'global', actions });
  if (report.modeUsed !== 'global' || report.cleanupError || report.events?.length !== actions.length
    || report.events.some((event, i) => event.index !== i || event.kind !== actions[i].kind || !event.ok
      || !Number.isFinite(event.dispatchedMs) || !Number.isFinite(event.scheduledMs))) {
    throw new Error(`Incomplete global input schedule: ${JSON.stringify(report)}`);
  }
  return report;
}

function targetPoint(selector, x, y) {
  const element = document.querySelector(selector);
  const rect = element?.getBoundingClientRect();
  if (!rect?.width || !rect.height) throw new Error(`No visible geometry for ${selector}`);
  const point = { x: Math.round(rect.left + x * rect.width), y: Math.round(rect.top + y * rect.height) };
  if (!element.contains(document.elementFromPoint(point.x, point.y))) throw new Error(`Obstructed input target: ${selector}`);
  return point;
}

async function prepareInput(session, fixture, typing, scroll) {
  if (typing) {
    await inputSchedule(session, clickActions(await session.eval(invoke(targetPoint, COMPOSER, 0.5, 0.5))));
    await session.eval(`${OBSERVER}.trackTyping()`);
    await session.waitFor('focused, empty main composer', `${OBSERVER}.composerReady()`);
    return fixture.inputTimeline.flatMap(({ atMs, intervalMs, text }) =>
      [...text].map((ch, i) => ({ kind: 'keyText', atMs: atMs + i * intervalMs, text: ch })));
  }
  if (scroll) {
    const actions = [];
    let point;
    for (const step of fixture.inputTimeline) {
      if (step.action === 'wheel') {
        point = await session.eval(invoke(targetPoint, THREAD, step.x, step.y));
        actions.push({ kind: 'wheel', atMs: step.atMs, ...point, lines: Math.round(-12 * step.dy) });
      } else if (step.action === 'go-to-bottom') {
        // The production main Thread has no jump button. Staggered down-wheels catch up with live growth during smooth scroll.
        for (const offset of [0, 100, 200, 300, 400]) actions.push({ kind: 'wheel', atMs: step.atMs + offset, ...point, lines: -30 });
      }
    }
    return actions;
  }
  return [];
}

const percentile = (sorted, p) => sorted.length ? sorted[Math.ceil(sorted.length * p) - 1] : null;

function typingMetrics(actions, input, page, offsetMs) {
  const expected = actions.map(a => a.text).join('');
  const timing = actions.map((action, i) => {
    const echo = page.echoes[i];
    const dispatch = input.events[i];
    const matches = echo?.trusted && echo.value === expected.slice(0, i + 1);
    const visible = matches ? echo.visiblePageMs : undefined;
    const dispatchedPageMs = dispatch.dispatchedMs + offsetMs;
    const scheduledPageMs = dispatch.scheduledMs + offsetMs;
    return { seq: i, text: action.text, ...echo, matches: Boolean(matches), dispatchedPageMs, scheduledPageMs,
      echoMs: visible == null ? null : Math.max(0, visible - dispatchedPageMs),
      inputToPaintMs: visible == null ? null : visible - echo.inputPageMs,
      scheduledToVisibleMs: visible == null ? null : visible - scheduledPageMs };
  });
  const noDroppedKeys = page.draft === expected && page.echoes.length === actions.length && timing.every(row => row.matches);
  const latencies = noDroppedKeys ? timing.map(row => row.echoMs).filter(Number.isFinite).sort((a, b) => a - b) : [];
  const complete = latencies.length === actions.length;
  return { noDroppedKeys, complete, timing, metrics: {
    echoP95Ms: complete ? percentile(latencies, 0.95) : null, echoP99Ms: complete ? percentile(latencies, 0.99) : null,
    echoWorstMs: complete ? latencies.at(-1) : null, charsScheduled: actions.length,
    charsReceived: [...(page.draft ?? '')].length, droppedKeys: Math.max(0, actions.length - [...(page.draft ?? '')].length),
  } };
}

function scrollMetrics(caseId, input, page, offsetMs) {
  const [first, second, third] = input.events.map(event => event.dispatchedMs + offsetMs);
  const detached = page.scroll.find(row => row.pageMs >= first && row.pageMs < second && row.detached && row.distance > BOTTOM_PX);
  const end = page.scroll.at(-1);
  const tail = page.scroll.filter(row => row.pageMs >= (third ?? second));
  if (caseId === 'stream-scroll-up') {
    const anchorIndex = tail.findIndex(row => row.anchorTop != null);
    const tracked = anchorIndex >= 0 ? tail.slice(anchorIndex) : [];
    const anchor = tracked[0];
    const maxAnchorDriftPx = anchor && tracked.every(row => row.anchorTop != null)
      ? Math.max(...tracked.map(row => Math.abs(row.anchorTop - anchor.anchorTop))) : null;
    const stayDetached = Boolean(detached && page.scroll.filter(row => row.pageMs >= detached.pageMs)
      .every(row => row.detached && row.distance > BOTTOM_PX));
    return { maxAnchorDriftPx, stayDetached, stableScrollAnchor: stayDetached && page.wheels.filter(event => event.dy < 0).length >= 2
      && maxAnchorDriftPx != null && maxAnchorDriftPx <= ANCHOR_DRIFT_PX
      && anchor.pageMs < page.endedAt && end.pageMs >= page.endedAt && end.scrollHeight > anchor.scrollHeight };
  }
  const resumed = tail.find(row => row.pageMs < page.endedAt && !row.detached && row.distance <= BOTTOM_PX);
  return { detachedBeforeReturn: Boolean(detached), resumedAtPageMs: resumed?.pageMs ?? null, distanceFromBottomPx: end?.distance ?? null,
    tailFollowResumed: Boolean(detached && resumed && page.wheels.some(event => event.pageMs >= second && event.dy > 0)
      && end.pageMs >= page.endedAt && !end.detached && end.distance <= BOTTOM_PX
      && end.scrollHeight > resumed.scrollHeight && tail.filter(row => row.pageMs >= resumed.pageMs).every(row => !row.detached)) };
}

async function runTrial(ctx, caseId, round, projectDir) {
  const { harness, manifest, outDir, appPath, enginePath, fakeAgentPath, mode } = ctx;
  const spec = manifest.scenarios[SCENARIO];
  const fixture = getStreamFixture(caseId, manifest);
  const [marker] = fixture.expectedMarkers;
  const staticMode = caseId === 'static';
  const typing = caseId === 'stream-typing';
  const scroll = caseId.startsWith('stream-scroll-');
  const trialId = harness.makeTrialId(SCENARIO, caseId, round);
  const path = `${SCENARIO}/${caseId}/round-${round}`;
  const sample = { scenario: SCENARIO, caseId, trialId, pairId: harness.makePairId(caseId, round),
    rafMetrics: {}, presentationMetrics: {}, hopByteMetrics: {}, stageTimings: {}, inputTimings: {},
    correctnessAssertions: {}, rawTraces: [], valid: true, invalidReason: null };
  const raw = { trialId, promptCommand: fixture.promptCommand, inputTimeline: fixture.inputTimeline };
  const invalid = reason => { sample.valid = false; sample.invalidReason ??= reason; };
  let session;
  let tracing;
  let rafActive = false;
  try {
    session = await harness.launchSession({ appPath, enginePath, fakeAgentPath, projectDir, foreground: true, outDir });
    await session.ensureForeground();
    await session.openProjectFolder(projectDir);
    await session.waitFor('ready main composer and thread', `!!${query(`${COMPOSER}:enabled`)} && ${query(THREAD)}?.clientHeight > 0`);
    const windows = await session.call({ op: 'windows' });
    const sessionId = windows.find(window => window.focused && window.ready)?.session;
    if (!sessionId) throw new Error('No active session in the focused desktop window');
    await session.installPageBench();
    const wheelSteps = fixture.inputTimeline.filter(step => step.action === 'wheel');
    const anchorAfterMs = wheelSteps.length ? Math.max(...wheelSteps.map(step => step.atMs)) + 450 : 0;
    await session.eval(invoke(installObserver, sessionId, { composer: COMPOSER, thread: THREAD, prose: PROSE }, caseId === 'stream-scroll-up', BOTTOM_PX, anchorAfterMs));
    const send = () => session.eval(`${OBSERVER}.send(${JSON.stringify(fixture.promptCommand)})`);
    const ended = `${OBSERVER}.endedAt != null`;
    if (staticMode || scroll) {
      await send();
      await session.waitFor('preload turn to end', ended);
      await session.waitFor('preload Markdown to render', `[...document.querySelectorAll(${JSON.stringify(PROSE)})].some(el => el.textContent.includes(${JSON.stringify(marker)}))`);
      await harness.sleep(IDLE_PRELOAD_MS);
      if (scroll) {
        await session.waitFor('preload scroll room', `(() => { const el = ${query(THREAD)}; return el.scrollTop >= el.clientHeight * 0.5 && !el.hasAttribute('data-more-below'); })()`);
      }
    }
    const actions = raw.actions = await prepareInput(session, fixture, typing, scroll);
    await session.refreshEnv();
    raw.envBefore = session.envInfo;
    await session.calibrateClock();
    const clock = raw.clock = session.clockCalibration;
    // Offsets map named clocks to the reference clock. Convert in the other direction for native events.
    const pageOffset = -clock?.clocks?.pagePerformanceNow?.offsetMs;
    if ((typing || scroll) && !Number.isFinite(pageOffset)) throw new Error('Missing host-to-page clock calibration for native input');
    try { tracing = raw.traceStart = await session.traceStart(); }
    catch (error) { raw.traceError = String(error); }
    await session.startRaf();
    rafActive = true;
    await session.bridgeStats({ reset: true });
    const start = `${OBSERVER}.start(${!staticMode}, ${scroll}, ${SETTLE_MS})`;
    const begin = raw.observationStartPageMs = await session.eval(staticMode
      ? start : `(${start}, ${OBSERVER}.send(${JSON.stringify(fixture.promptCommand)}))`);
    if (typing) {
      await harness.sleep(50);
      if (!await session.eval(`${OBSERVER}.composerReady()`)) throw new Error('Sending directly to the session disturbed the empty, focused composer');
    }
    if (actions.length) raw.input = await inputSchedule(session, actions);
    await harness.sleep(Math.max(0, fixture.observationMs - (await session.eval('performance.now()') - begin)));
    const endCondition = staticMode ? 'true' : `${ended} && ${OBSERVER}.settleObserved`;
    await session.waitFor('full observation window and turn settle',
      `performance.now() >= ${begin + fixture.observationMs} && ${endCondition}`, 10_000);
    const raf = raw.raf = await session.stopRaf();
    rafActive = false;
    let trace;
    if (tracing) {
      try { trace = raw.presentation = await session.traceStop(tracing.traceId); }
      catch (error) { raw.traceError = String(error); }
      tracing = null;
    }
    const bridge = raw.bridge = await session.bridgeStats({ reset: false });
    const page = raw.page = await session.eval(`${OBSERVER}.stop()`);
    await session.refreshEnv();
    raw.envAfter = session.envInfo;
    const refreshHz = session.envInfo?.refreshHz;
    sample.rafMetrics = harness.computeFrameMetrics(raf.intervalsMs, refreshHz, 'raf');
    if (trace) sample.presentationMetrics = harness.traceToPresentationMetrics(trace, refreshHz) ?? {};
    sample.envInfo = Object.fromEntries(['foreground', 'focused', 'visible', 'unoccluded'].map(key =>
      [key, raw.envBefore?.[key] === true && raw.envAfter?.[key] === true]));
    if (page.lostFocus) sample.envInfo.focused = false;
    if (trace?.windowOccludedStart || trace?.windowOccludedEnd) sample.envInfo.unoccluded = false;
    if (!sample.rafMetrics.frameCount) invalid('Missing page rAF frame intervals');
    if (mode === 'core' && (!['native', 'screen'].includes(sample.presentationMetrics.source) || !sample.presentationMetrics.frameCount)) {
      invalid(raw.traceError ?? 'Missing native presentation evidence');
    }
    if (mode === 'core' && Object.values(sample.envInfo).some(ok => !ok)) invalid('The desktop was not visibly foreground and unoccluded');
    sample.hopByteMetrics = { bridgeBytes: bridge.downBytes, bridgeMessages: bridge.downMessages };
    if (!staticMode) {
      const gaps = page.settleIntervalsMs;
      sample.stageTimings.settleSpikeMs = gaps.length ? Math.max(...gaps) : null;
      if (!gaps.length) invalid('Missing rAF intervals in the turn-end settle window');
    }
    if (typing) {
      const result = typingMetrics(actions, raw.input, page, pageOffset);
      sample.inputTimings = result.metrics;
      raw.echoTiming = result.timing;
      sample.correctnessAssertions.noDroppedKeys = result.noDroppedKeys;
      if (result.noDroppedKeys && !result.complete) invalid('Missing a next-paint timestamp for a received keystroke');
      if (result.noDroppedKeys && page.echoes.some(echo => echo.inputPageMs < page.runningAt || echo.inputPageMs >= page.endedAt)) {
        invalid('Typing did not occur entirely during the active stream');
      }
    }
    if (scroll) {
      const { stableScrollAnchor, tailFollowResumed, ...metrics } = scrollMetrics(caseId, raw.input, page, pageOffset);
      Object.assign(sample.inputTimings, metrics);
      if (caseId === 'stream-scroll-up') sample.correctnessAssertions.stableScrollAnchor = stableScrollAnchor;
      else sample.correctnessAssertions.tailFollowResumed = tailFollowResumed;
    }
    const final = await session.eval(invoke(readFinalTurn, sessionId), 12_000);
    raw.final = { index: final.index, finished: final.finished, textHash: createHash('sha256').update(final.text).digest('hex') };
    sample.correctnessAssertions.finalTextHash = final.finished && raw.final.textHash === fixture.expectedFinalTextHash;
    // The fixture's first paragraph has exactly one bold span, external link and inline code token.
    const paragraph = fixture.finalText.split('\n\n', 1)[0].replace(/\*\*|`/g, '').replace(/\[([^\]]+)\]\([^)]+\)/g, '$1');
    const verification = raw.verification = await session.eval(invoke(verifyProse, THREAD, PROSE, final.index, marker,
      fixture.expectedLinks, spec.links.hrefPrefix, paragraph));
    for (const assertion of spec.assertions) {
      if (assertion !== 'finalTextHash') sample.correctnessAssertions[assertion] = verification[assertion];
    }
    const failed = Object.keys(sample.correctnessAssertions).filter(key => !sample.correctnessAssertions[key]);
    if (failed.length) invalid(`Unmet assertions: ${failed.join(', ')}`);
  } catch (error) {
    raw.error = error instanceof Error ? error.stack ?? error.message : String(error);
    invalid(error instanceof Error ? error.message : String(error));
  } finally {
    if (session) {
      if (rafActive) await session.stopRaf().catch(() => {});
      if (tracing) await session.traceStop(tracing.traceId).catch(() => {});
      if (round === 0) {
        try {
          const shotPath = await session.screenshot(`${path}/verification.png`);
          sample.rawTraces.push({ kind: 'screenshot', path: shotPath });
        } catch (error) {
          raw.screenshotError = String(error);
          invalid(`Verification screenshot: ${raw.screenshotError}`);
        }
      }
      await session.quit().catch(error => { raw.cleanupError = String(error); invalid(raw.cleanupError); });
    }
    sample.rawTraces.push(await harness.writeRawTrace(outDir, `${path}/measurements.json`, raw));
  }
  return sample;
}

export async function runStreamInteract(ctx) {
  const samples = [];
  const cases = Object.keys(ctx.manifest.scenarios[SCENARIO].modes).filter(caseId => !ctx.casesFilter || ctx.casesFilter.has(caseId));
  for (let round = 0; round < ctx.rounds; round++) {
    for (const caseId of cases) {
      const projectDir = await mkdtemp(join(tmpdir(), 'acpira-stream-interact-'));
      try {
        const sample = await runTrial(ctx, caseId, round, await realpath(projectDir));
        samples.push(sample);
        await ctx.onSample?.(sample);
      } finally { await rm(projectDir, { recursive: true, force: true }); }
    }
  }
  return samples;
}
