import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { generateScmRepo } from '../fixtures.mjs';

const scenario = 'scm-drag';
const panel = '[data-tool-panel-wrap][data-shown]:not([data-moving])';
const splitter = `${panel} > [role="separator"]`;
const scm = `${panel} [data-scm]`;
const toggle = '[data-panel-toggle] button[aria-pressed]';
const tabs = `${panel} [data-panel-tabs]`;
const scmTab = `${tabs} [role="tab"][title="Source Control"]`;
const js = JSON.stringify;
const page = (method, ...args) => `window.__scmDrag.${method}(${args.map(arg => js(arg)).join(',')})`;
const query = selector => `document.querySelector(${js(selector)})`;
const errorText = error => error instanceof Error ? error.message : String(error);

// Serialized into the WebView; keep all page state and selectors inside this closure.
function installScmPage(panel, splitter, scm) {
  const $ = (selector, root = document) => root?.querySelector(selector);
  const all = (selector, root) => [...(root?.querySelectorAll(selector) ?? [])];
  const scroll = () => $(`${scm} [data-scm-scroll]`) ?? $(`${scm} .list-fade.overflow-auto`) ?? $(`${scm} [data-scm-row]`)?.closest('.list-fade');
  const files = '[data-scm-row][data-file]';
  const group = id => $(`[data-scm-row="group:${id}"]`, scroll());
  const open = row => row?.getAttribute('aria-expanded') === 'true';
  const count = id => Number($('.row-trailing > span > span:last-child', group(id))?.textContent ?? NaN);
  const pathOf = row => row.getAttribute('data-scm-row').replace(/^file:([su]:)?/, '');
  const laidOut = el => !!el?.getClientRects().length && !el.closest('[data-fold]:not([data-open])')
    && getComputedStyle(el).visibility === 'visible';

  function inViewport(el, box) {
    if (!laidOut(el)) return false;
    const r = el.getBoundingClientRect(), v = box.getBoundingClientRect();
    return r.bottom > v.top && r.top < v.bottom && r.right > v.left && r.left < v.right;
  }

  function viewport() {
    const box = scroll();
    if (!box?.clientHeight) return null;
    const rows = all('[data-scm-row]', box).filter(row => inViewport(row, box));
    const pending = all('[data-block][data-pending]', box).some(block => inViewport(block, box));
    return !pending && rows.some(row => row.matches(files)) && rows.every(row =>
      row.getBoundingClientRect().height > 0 && $('.row-content', row)?.textContent.trim())
      ? { top: box.scrollTop, max: box.scrollHeight - box.clientHeight } : null;
  }

  function geometry() {
    const wrap = $(panel), edge = $(splitter);
    if (!wrap || !edge) return null;
    const r = edge.getBoundingClientRect();
    return { panelWidth: wrap.getBoundingClientRect().width, splitterLeft: r.left,
      x: r.left + r.width / 2, y: r.top + r.height / 2, ariaWidth: edge.getAttribute('aria-valuenow'),
      visible: r.width > 0 && r.height > 0 && laidOut(edge) && Number(getComputedStyle(wrap).opacity) > 0
        && document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2) === edge };
  }

  let focusedRow;
  let stop;
  let gestureDone = () => false;
  window.__scmDrag = {
    counts: () => ({ staged: count('staged'), unstaged: count('changes') }),
    ready(staged, unstaged) {
      if ($(scm)?.getAttribute('aria-busy') === 'true' || count('staged') !== staged || count('changes') !== unstaged
        || !open(group('staged')) || !open(group('changes'))) return false;
      return viewport() && !scroll().getAnimations().some(animation => animation.playState === 'running');
    },
    reset() {
      scroll().scrollTop = 0;
      $(splitter).dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }));
    },
    geometry,
    startTracker() {
      const wrap = $(panel), edge = $(splitter), list = scroll();
      if (!wrap || !edge || !list) throw new Error('Tool panel splitter or SCM scroller is missing');
      const initial = geometry();
      const samples = [];
      let frame, pointerId, pointerClientX, down, up, cancelled = false;
      let lostFocus = !document.hasFocus() || document.hidden;
      const checkVisibility = () => { if (document.hidden) lostFocus = true; };
      const onBlur = () => { lostFocus = true; };
      function record(source) {
        const r = edge.getBoundingClientRect(), panelWidth = wrap.getBoundingClientRect().width;
        const shown = wrap.hasAttribute('data-shown') && panelWidth > 0 && r.height > 0 && list.clientHeight > 0
          && getComputedStyle(list).visibility === 'visible' && Number(getComputedStyle(wrap).opacity) > 0;
        samples.push({ source, pageNowMs: performance.now(), panelWidth, splitterLeft: r.left, pointerClientX, shown });
      }
      const onDown = event => {
        if (!event.isTrusted || event.button !== 0 || !edge.contains(event.target) || down != null) return;
        pointerId = event.pointerId;
        down = performance.now();
        pointerClientX = event.clientX;
        record('pointerdown');
      };
      const onMove = event => {
        if (!event.isTrusted || event.pointerId !== pointerId || up != null) return;
        pointerClientX = event.clientX;
        record('pointermove');
      };
      const onUp = event => {
        if (!event.isTrusted || event.pointerId !== pointerId || up != null) return;
        up = performance.now();
        cancelled = event.type === 'pointercancel';
      };
      function tick() {
        if (down != null && up == null) record('raf');
        frame = requestAnimationFrame(tick);
      }
      document.addEventListener('pointerdown', onDown, true);
      document.addEventListener('pointermove', onMove);
      document.addEventListener('pointerup', onUp, true);
      document.addEventListener('pointercancel', onUp, true);
      document.addEventListener('visibilitychange', checkVisibility);
      window.addEventListener('blur', onBlur);
      frame = requestAnimationFrame(tick);
      gestureDone = () => up != null;
      stop = () => {
        gestureDone = () => false;
        cancelAnimationFrame(frame);
        document.removeEventListener('pointerdown', onDown, true);
        document.removeEventListener('pointermove', onMove);
        document.removeEventListener('pointerup', onUp, true);
        document.removeEventListener('pointercancel', onUp, true);
        document.removeEventListener('visibilitychange', checkVisibility);
        window.removeEventListener('blur', onBlur);
        return { initial, down, up, cancelled, lostFocus, samples, final: geometry() };
      };
    },
    isUp() { return gestureDone(); },
    stopTracker() { const result = stop?.(); stop = undefined; return result; },
    scrollTo(fraction) {
      const box = scroll();
      box.scrollTop = fraction * (box.scrollHeight - box.clientHeight);
    },
    at(fraction) {
      const view = viewport();
      return !!view && Math.abs(view.top - fraction * view.max) <= 2;
    },
    focusFirst() {
      focusedRow = all(files, scroll()).find(row => inViewport(row, scroll()));
      if (!focusedRow) return null;
      // Change rows are divs; exercise ChangeBlocks' focus pin without firing the row's open-file action.
      focusedRow.setAttribute('tabindex', '-1');
      focusedRow.focus({ preventScroll: true });
      const box = scroll(), distance = box.scrollHeight - box.clientHeight - box.scrollTop;
      return { acquired: document.activeElement === focusedRow,
        visibleAtBottom: focusedRow.getBoundingClientRect().bottom - distance > box.getBoundingClientRect().top };
    },
    focusHeld(visible) {
      return !!focusedRow?.isConnected && document.activeElement === focusedRow
        && inViewport(focusedRow, scroll()) === visible;
    },
    releaseFocus() { focusedRow?.blur(); focusedRow?.removeAttribute('tabindex'); focusedRow = undefined; },
    async findPaths(paths) {
      const unseen = new Set(paths), box = scroll();
      const collect = () => { for (const row of all(files, box)) unseen.delete(pathOf(row)); };
      collect();
      // List order differs from the fixture's path order; sweep the virtualized scrollport rather than assuming mounts.
      try {
        for (let top = 0; unseen.size;) {
          box.scrollTop = top;
          const deadline = performance.now() + 1000;
          while (!viewport() && performance.now() < deadline) await new Promise(resolve => setTimeout(resolve, 35));
          collect();
          const max = box.scrollHeight - box.clientHeight;
          if (top >= max || !box.clientHeight) break;
          top = Math.min(top + box.clientHeight, max);
        }
        return [...unseen];
      } finally { box.scrollTop = 0; }
    },
    toggleGroup() { group('staged')?.click(); },
    groupIs(expanded) {
      const row = group('staged');
      if (!row || open(row) !== expanded) return false;
      const body = row.parentElement;
      const visible = all(files, body).some(file => inViewport(file, scroll()));
      if (expanded) return visible;
      // The fold is animated; wait until its measured height is gone before restoring it.
      return !visible && body.getBoundingClientRect().height <= row.getBoundingClientRect().height + 1;
    },
    openMenu() {
      const row = all(`${files}[data-scm-menu]`, scroll()).find(el => inViewport(el, scroll()));
      if (!row) return null;
      const r = row.getBoundingClientRect(), v = scroll().getBoundingClientRect();
      const x = r.left + r.width / 2, y = (Math.max(r.top, v.top) + Math.min(r.bottom, v.bottom)) / 2;
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: x, clientY: y }));
      return row.getAttribute('data-scm-row');
    },
    menuIs(key) {
      const marked = all('[data-scm-menu][data-menu-open]', $(scm));
      return marked.length === 1 && marked[0].getAttribute('data-scm-row') === key
        && all('[role="menu"] [role="menuitem"]', document).some(laidOut);
    },
    closeMenu() {
      document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Escape' }));
    },
  };
  return true;
}

async function openScm(session, view) {
  const click = selector => session.eval(`(${query(selector)}.click(), true)`);
  const wait = selector => session.waitFor(selector, `!!${query(selector)}`);
  await wait(toggle);
  if (!await session.eval(`!!${query(`${toggle}[aria-pressed="true"]`)}`)) await click(toggle);
  await wait(splitter);
  if (await session.eval(`!!${query(scmTab)}`)) await click(scmTab);
  else {
    const tile = `${panel} [data-new-tab] button[title="Changes, commits and branches of the project"]`;
    await click(`${tabs} button[data-part="tab-new"]`);
    await wait(tile);
    await click(tile);
  }
  await wait(`${scmTab}[aria-selected="true"]`);
  const viewButton = action => `${scm} button[aria-label="View as ${action}"]`;
  await wait(`${viewButton('tree')}, ${viewButton('list')}`);
  if (await session.eval(`!!${query(viewButton(view))}`)) await click(viewButton(view));
  await wait(viewButton(view === 'tree' ? 'list' : 'tree'));
  await session.eval(`(${installScmPage})(${js(panel)}, ${js(splitter)}, ${js(scm)})`);
  await session.installPageBench();
}

function positionAt(trajectory, atMs, origin, window) {
  const points = trajectory.points;
  const t = Math.min(Math.max(atMs, points[0].atMs), points.at(-1).atMs);
  const right = points.findIndex((point, i) => i > 0 && point.atMs >= t);
  const a = points[right - 1], b = points[right];
  const p = (t - a.atMs) / (b.atMs - a.atMs);
  return { x: origin.x + (a.dx + (b.dx - a.dx) * p) * window.width,
    y: origin.y + (a.dy + (b.dy - a.dy) * p) * window.height,
    speedPxPerMs: Math.abs(b.dx - a.dx) * window.width / (b.atMs - a.atMs) };
}

function makeActions({ trajectory, window }, origin) {
  const end = trajectory.points.at(-1).atMs;
  const action = (kind, atMs) => {
    const { x, y } = positionAt(trajectory, atMs, origin, window);
    return { kind, atMs, x, y };
  };
  const actions = [action('mouseDown', 0)];
  for (let t = trajectory.tickMs; t <= end; t += trajectory.tickMs) actions.push(action('mouseDrag', t));
  // Mouse-up coordinates alone do not update InspectorSplitter's last pointermove on Quartz.
  actions.push(action('mouseUp', end));
  return actions;
}

function measureDrag(config, tracker, input, calibration) {
  const before = tracker?.initial, after = tracker?.final;
  const frames = tracker?.samples?.filter(s => s.source === 'raf' && s.shown && s.pageNowMs < tracker.up) ?? [];
  const widthChangesDuringDrag = new Set(frames.map(s => Math.round(s.panelWidth))
    .filter(width => width !== Math.round(before.panelWidth))).size;
  const last = input?.events?.at(-1);
  const offsetMs = calibration?.clocks?.pagePerformanceNow?.offsetMs;
  const startRefMs = input?.startHostMs;
  const lag = Number.isFinite(offsetMs) && Number.isFinite(startRefMs) ? frames.map(frame => {
    const atMs = frame.pageNowMs + offsetMs - startRefMs;
    const tick = config.trajectory.tickMs;
    const planned = positionAt(config.trajectory, Math.floor(atMs / tick) * tick, before, config.window);
    const renderedX = frame.splitterLeft + before.x - before.splitterLeft;
    const splitterLagPx = Math.abs(planned.x - renderedX);
    // Equivalent travel time on this leg, not a presentation timestamp or an estimate of input dispatch jitter.
    return { atMs, scheduledX: planned.x, renderedX, splitterLagPx, splitterLagMs: splitterLagPx / planned.speedPxPerMs };
  }) : [];
  const percentile = (key, p) => {
    const values = lag.map(frame => frame[key]).sort((a, b) => a - b);
    return values[Math.ceil(p * values.length) - 1] ?? null;
  };
  const complete = tracker?.up > tracker?.down && !tracker.cancelled;
  const shown = complete && frames.length > 0 && tracker.samples.every(s => s.shown);
  return {
    complete, lag,
    stageTimings: { dragDurationMs: last ? last.dispatchedMs - input.events[0].dispatchedMs : null,
      splitterLagP95Px: percentile('splitterLagPx', 0.95), splitterLagMaxPx: percentile('splitterLagPx', 1),
      splitterLagP95Ms: percentile('splitterLagMs', 0.95), splitterLagMaxMs: percentile('splitterLagMs', 1), widthChangesDuringDrag },
    assertions: { widthChangesDuringDrag: shown && widthChangesDuringDrag >= 5,
      finalWidth: !!(shown && after?.visible && Math.abs(after.panelWidth - before.panelWidth) <= 24) },
  };
}

async function auditScm(session, expected, fixture, stem, roundIndex, sample, evidence, errors) {
  const checks = sample.correctnessAssertions;
  const run = (method, ...args) => session.eval(page(method, ...args));
  const wait = (desc, method, ...args) => session.waitFor(desc, page(method, ...args), 5000);
  async function verify(name, check) {
    try { checks[name] = !!await check(); }
    catch (error) { checks[name] = false; evidence[name] = errorText(error); }
  }
  const counts = await run('counts');
  // A partially staged path contributes one row to each group; their sum is not the number of unique paths.
  checks.fileCount = counts.staged === expected.stagedCount && counts.unstaged === expected.unstagedCount
    && counts.staged === fixture.stagedCount && counts.unstaged === fixture.unstagedCount;
  evidence.counts = counts;
  let focus, focusAtBottom, focusBack;
  try {
    focus = await run('focusFirst');
    await verify('midAndBottomRows', async () => {
      await run('scrollTo', 0.5);
      await wait('populated middle SCM viewport', 'at', 0.5);
      await run('scrollTo', 1);
      return await wait('populated bottom SCM viewport', 'at', 1);
    });
    if (roundIndex === 0) {
      try { sample.rawTraces.push({ kind: 'screenshot', path: await session.screenshot(`${stem}-bottom.png`) }); }
      catch (error) { errors.push(`Screenshot: ${errorText(error)}`); }
    }
    focusAtBottom = focus?.acquired && await run('focusHeld', focus.visibleAtBottom);
    await run('scrollTo', 0);
    await wait('populated top SCM viewport', 'at', 0);
    focusBack = await run('focusHeld', true);
  } finally {
    checks.focusPreserved = !!(focusAtBottom && focusBack);
    await run('releaseFocus');
  }
  await verify('statusChecksum', async () => {
    evidence.missingPaths = await session.eval(page('findPaths', fixture.samplePaths), 45_000);
    // generateScmRepo checks Git porcelain against the fixture before returning this checksum.
    return expected.checksum === fixture.expectedChecksum && evidence.missingPaths.length === 0;
  });
  await wait('top SCM viewport after path verification', 'at', 0);
  await verify('collapseBehavior', async () => {
    await wait('initially expanded staged group', 'groupIs', true);
    await run('toggleGroup');
    try { await wait('collapsed staged rows', 'groupIs', false); }
    finally { await run('toggleGroup'); }
    return await wait('restored staged rows', 'groupIs', true);
  });
  await verify('menuTarget', async () => {
    const key = await run('openMenu');
    if (!key) return false;
    try { return await wait(`open context menu on ${key}`, 'menuIs', key); }
    finally {
      await run('closeMenu');
      await session.waitFor('SCM menu closed', `!${query(`${scm} [data-menu-open]`)}`, 5000);
    }
  });
}

const emptySample = (harness, caseId, roundIndex) => ({
  scenario, caseId, trialId: harness.makeTrialId(scenario, caseId, roundIndex), pairId: harness.makePairId(caseId, roundIndex),
  valid: false, invalidReason: null, envInfo: {}, correctnessAssertions: {},
  rafMetrics: {}, presentationMetrics: {}, hopByteMetrics: {}, stageTimings: {}, inputTimings: {}, rawTraces: [],
});

async function runRound(ctx, config, session, fixture, expected, sample, roundIndex) {
  const { harness, mode } = ctx;
  const stem = `${scenario}-${sample.caseId.replace('/', '-')}-${roundIndex}`;
  const errors = [], evidence = {};
  let origin, actions, tracker, raf, trace, input, drag;
  let traceStarted, rafStarted = false, trackerStarted = false;
  try {
    await session.ensureForeground();
    await session.eval(page('reset'));
    const ready = page('ready', expected.stagedCount, expected.unstagedCount);
    await session.waitFor('loaded SCM status and rows', ready, 30_000);
    // The tab requests status again when it receives window focus or selects its repository.
    await harness.sleep(500);
    await session.waitFor('settled SCM status and rows', ready, 10_000);
    await session.refreshEnv();
    const envBefore = evidence.envBefore = session.envInfo;
    await session.calibrateClock();
    origin = await session.waitFor('visible dock splitter', `(() => { const g = ${page('geometry')}; return g?.visible && g; })()`);
    actions = makeActions(config, origin);
    try {
      traceStarted = await session.traceStart();
    } catch (error) { errors.push(`Start presentation trace: ${errorText(error)}`); }
    try {
      await session.startRaf();
      rafStarted = true;
      await session.eval(page('startTracker'));
      trackerStarted = true;
      input = await session.inputCall({ op: 'inputSchedule', actions });
      await session.waitFor('drag release settled', page('isUp'), 5_000).catch(() => {});
      await harness.sleep(100);
    } finally {
      if (trackerStarted) {
        try { tracker = await session.eval(page('stopTracker')); }
        catch (error) { errors.push(`Stop width tracker: ${errorText(error)}`); }
      }
      if (rafStarted) {
        try { raf = await session.stopRaf(); }
        catch (error) { errors.push(`Stop rAF tracker: ${errorText(error)}`); }
      }
      if (traceStarted) {
        try { trace = await session.traceStop(traceStarted.traceId ?? traceStarted); }
        catch (error) { errors.push(`Stop presentation trace: ${errorText(error)}`); }
      }
    }
    await session.refreshEnv();
    const envAfter = evidence.envAfter = session.envInfo;
    if ([envBefore, envAfter].some(env => env?.window?.width !== config.window.width || env?.window?.height !== config.window.height)) {
      errors.push(`Unexpected window size; SCM requires ${config.window.width}×${config.window.height}`);
    }
    for (const key of ['foreground', 'focused', 'visible', 'unoccluded']) {
      sample.envInfo[key] = envBefore?.[key] === false || envAfter?.[key] === false ? false
        : envBefore?.[key] === true && envAfter?.[key] === true ? true : null;
    }
    if (tracker?.lostFocus) sample.envInfo.focused = false;
    if (trace?.windowOccludedStart || trace?.windowOccludedEnd) sample.envInfo.unoccluded = false;
    if (mode === 'core' && Object.values(sample.envInfo).some(value => value !== true)) errors.push('Window was not verified as foreground, focused, visible and unoccluded');

    const events = input?.events ?? [];
    const okEvents = events.filter(event => event.ok).length;
    const inputComplete = input?.modeUsed === 'global' && !input.cleanupError && events.length === actions.length && okEvents === actions.length;
    sample.inputTimings = { scheduledEvents: actions.length, okEvents,
      maxJitterMs: events.length ? Math.max(...events.map(event => Math.abs(event.jitterMs))) : null };
    if (!inputComplete) errors.push(`Native input incomplete (${okEvents}/${actions.length})`);
    drag = measureDrag(config, tracker, input, session.clockCalibration);
    sample.stageTimings = drag.stageTimings;
    if (inputComplete) Object.assign(sample.correctnessAssertions, drag.assertions);
    if (!drag.complete) errors.push('No complete trusted splitter gesture recorded');
    if (!drag.lag.length) errors.push('No clock-aligned splitter samples');

    const refreshHz = envBefore?.refreshHz ?? trace?.refreshHz;
    sample.rafMetrics = harness.computeFrameMetrics(raf?.intervalsMs ?? [], refreshHz, 'raf');
    if (trace) sample.presentationMetrics = harness.traceToPresentationMetrics(trace, refreshHz);
    if (trace?.error) errors.push(`Presentation trace: ${trace.error}`);
    if (!(sample.rafMetrics.frameCount > 0)) errors.push('No rAF intervals recorded');
    if (sample.presentationMetrics.source !== 'native' || !(sample.presentationMetrics.frameCount > 0)) {
      errors.push('No native presentation intervals recorded');
    }
    await auditScm(session, expected, fixture, stem, roundIndex, sample, evidence, errors);
  } catch (error) {
    errors.push(errorText(error));
  }
  const failures = config.assertions.filter(name => sample.correctnessAssertions[name] !== true);
  if (failures.length) errors.push(`Unmet assertions: ${failures.join(', ')}`);
  try {
    sample.rawTraces.push(await harness.writeRawTrace(ctx.outDir, `${stem}.json`, {
      kind: scenario, origin, actions, tracker, raf, trace, input, splitterLag: drag?.lag, clockCalibration: session.clockCalibration,
      envInfo: sample.envInfo, fixture: { checksum: fixture.expectedChecksum, samplePaths: fixture.samplePaths }, evidence, errors,
    }));
  } catch (error) { errors.push(`Write raw trace: ${errorText(error)}`); }
  sample.valid = errors.length === 0;
  sample.invalidReason = sample.valid ? null : errors.join('; ');
}

export async function runScmDrag(ctx) {
  const { harness, outDir, mode, rounds, appPath, enginePath, fakeAgentPath, casesFilter } = ctx;
  const config = ctx.manifest.scenarios[scenario], samples = [];
  const selected = Object.entries(config.sizes).map(([size, fileCount]) => [size, fileCount,
    config.views.filter(view => !casesFilter || casesFilter.has(`${size}/${view}`))]).filter(([, , views]) => views.length);
  if (!selected.length) return samples;
  const root = await mkdtemp(join(tmpdir(), `${scenario}-`));
  try {
    for (const [size, fileCount, views] of selected) {
      const projectDir = join(root, size);
      const fixture = generateScmRepo(projectDir, { fileCount, seed: config.seed });
      for (const view of views) {
        const caseId = `${size}/${view}`;
        let session, setupError;
        try {
          try {
            session = await harness.launchSession({ appPath, enginePath, fakeAgentPath, projectDir, windowSize: config.window,
              foreground: true, outDir });
            await session.ensureForeground();
            await session.openProjectFolder(projectDir);
            await openScm(session, view);
          } catch (error) {
            setupError = `SCM setup: ${errorText(error)}`;
          }
          for (let roundIndex = 0; roundIndex < rounds; roundIndex++) {
            const sample = emptySample(harness, caseId, roundIndex);
            if (setupError) sample.invalidReason = setupError;
            else await runRound(ctx, config, session, fixture, config.expected[size], sample, roundIndex);
            await ctx.onSample?.(sample);
            samples.push(sample);
          }
        } finally {
          await session?.quit();
        }
      }
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
  return samples;
}
