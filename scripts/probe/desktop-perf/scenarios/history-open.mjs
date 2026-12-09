import { createHash, randomUUID } from 'node:crypto';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { generateHistoryStore, sessionRowHash } from '../fixtures.mjs';
import { MIN_COLD_LAUNCHES } from '../schema.mjs';

const scenario = 'history-open';
const targetId = 'desktop-perf-history';
const siblingId = 'sibling-session';
const siblingMarker = 'ACPIRA-HISTORY-SIBLING-V1';
const agent = 'fake';
const dbFile = join('sessions', 'sessions.db');
const windowSize = { width: 1440, height: 900 };
const deadlineMs = 120_000;
const anchorTolerancePx = 4;
const page = 'window.__historyBench';
const row = id => `[data-session="${id}"]`;
const selected = id => `document.querySelector(${JSON.stringify(`${row(id)}[aria-selected="true"]`)})`;
const hash = text => createHash('sha256').update(text).digest('hex');

const traceStem = sample => `${scenario}/${sample.caseId}/${sample.trialId.replace(/[^\w-]/g, '-').slice(-64)}`;

function prepareTemplate(template, cwd, completedAt) {
  const db = new DatabaseSync(join(template, dbFile));
  try {
    // A fresh desktop profile opens the newest session. Its transcript cannot satisfy the target tail check.
    const updatedAt = new Date(completedAt + 1000).toISOString();
    const summary = { id: siblingId, title: 'Desktop perf sibling', agent, cwd, updatedAt, createdAt: updatedAt };
    db.exec('BEGIN IMMEDIATE');
    // Keep the workload unchanged, but bind its record and catalogue to the harness's deterministic ACP fixture.
    const target = db.prepare('SELECT summary FROM session WHERE id = ?').get(targetId);
    db.prepare('UPDATE session SET summary = ? WHERE id = ?').run(JSON.stringify({ ...JSON.parse(target.summary), agent }), targetId);
    const headRow = 'session_id = ? AND subagent = -1 AND turn = -1 AND block = -1';
    const head = db.prepare(`SELECT codec, payload FROM item WHERE ${headRow}`).get(targetId);
    if (head.codec !== 0) throw new Error('Expected an uncompressed fixture session head');
    const payload = Buffer.from(JSON.stringify({ ...JSON.parse(Buffer.from(head.payload).toString('utf8')), agent }));
    db.prepare(`UPDATE item SET payload = ?, hash = ? WHERE ${headRow}`).run(payload, sessionRowHash(payload), targetId);
    db.prepare("INSERT INTO session (id, summary, body, revision) VALUES (?, ?, 'db', 1)").run(siblingId, JSON.stringify(summary));
    const insert = db.prepare('INSERT INTO item (session_id, subagent, turn, block, codec, hash, payload) VALUES (?, -1, ?, ?, 0, ?, ?)');
    const put = (index, block, value) => {
      const raw = Buffer.from(JSON.stringify(value));
      insert.run(siblingId, index, block, sessionRowHash(raw), raw);
    };
    put(-1, -1, { ...summary, turns: [], controls: { modes: [], options: [] }, commands: [] });
    put(0, -1, { role: 'user', id: 'sibling-user', text: 'Open the short transcript.' });
    put(1, -1, { role: 'agent', blocks: [], startedAt: completedAt, endedAt: completedAt + 1000, stop: 'end_turn' });
    put(1, 0, { type: 'text', markdown: siblingMarker });
    db.exec('COMMIT; PRAGMA wal_checkpoint(TRUNCATE)');
  } finally {
    db.close();
  }
}

// Runs in the real webview. The wire replay is an observer, not a second source of UI state.
function installHistoryPage(id, tail, applyPatch, applyEarlier) {
  const scrollport = () => document.querySelector('[data-thread]');
  const turnSelector = (index, role) => `[data-part="${role}-message"][data-turn="${index}"]`;
  const lastTurn = view => (view.earlier?.turns ?? 0) + view.turns.length - 1;
  const lastExchange = () => {
    let node = scrollport()?.querySelector('[data-thread-body]')?.lastElementChild;
    while (node && !node.hasAttribute('data-exchange')) node = node.previousElementSibling;
    return node;
  };
  let view, probe, frame, anchor, initial, push;
  let tailRange, tailRoot, searches;

  function visible(range, box) {
    for (const rect of range.getClientRects()) {
      if (rect.width <= 0 || rect.top < Math.max(box.top, 0) || rect.bottom > Math.min(box.bottom, innerHeight)
        || rect.left < Math.max(box.left, 0) || rect.right > Math.min(box.right, innerWidth)) continue;
      const owner = range.startContainer.parentElement;
      const hit = document.elementFromPoint((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
      if (hit && owner.contains(hit) && !owner.closest('[inert], [aria-hidden="true"]') && getComputedStyle(owner).visibility === 'visible') return true;
    }
    return false;
  }

  function markerRange(root, marker) {
    if (!root) return;
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let node; (node = walker.nextNode());) {
      const at = node.data.indexOf(marker);
      if (at < 0) continue;
      const range = document.createRange();
      range.setStart(node, at);
      range.setEnd(node, at + marker.length);
      return range;
    }
  }

  function tailVisible(box = scrollport()?.getBoundingClientRect()) {
    if (!box || !view) return false;
    const root = lastExchange()?.querySelector(turnSelector(lastTurn(view), 'agent'));
    if (root !== tailRoot) { tailRoot = root; tailRange = undefined; }
    if (!tailRange?.startContainer.isConnected) tailRange = markerRange(root, tail.marker);
    return !!tailRange && visible(tailRange, box);
  }

  function hitText(box) {
    // Read a viewport-sized set of points, never the whole text of an oversized reply.
    for (const y of [0.26, 0.39, 0.15, 0.52, 0.63]) for (const x of [0.22, 0.38, 0.52, 0.15, 0.68]) {
      const px = box.left + box.width * x, py = box.top + box.height * y;
      const hit = document.elementFromPoint(px, py);
      const message = hit?.closest('[data-part="agent-message"][data-turn], [data-part="user-message"][data-turn]');
      if (!message || !hit.closest('[data-thread]')) continue;
      const leaf = [...hit.childNodes].find(node => node.nodeType === Node.TEXT_NODE && /\S/.test(node.data));
      if (!leaf) continue;
      const range = document.createRange();
      range.selectNodeContents(leaf);
      // Message elements already carry the session-wide index.
      if (visible(range, box)) return { node: hit, index: Number(message.dataset.turn), offset: hit.getBoundingClientRect().top - box.top };
    }
  }

  function landed(t) {
    if (!probe.tReadable) probe.tReadable = t;
    else if (!probe.tPainted) probe.tPainted = t;
    return !!probe.tPainted;
  }

  function laterFrame() {
    frame = requestAnimationFrame(laterFrame);
    const p = probe;
    if (!p?.tInput) return;
    const scroller = scrollport();
    if (!scroller || !view) return;
    const box = scroller.getBoundingClientRect();
    const now = performance.now();
    if (p.op !== 'load-earlier') {
      if (!document.querySelector(`[data-session="${id}"][aria-selected="true"]`)) return;
      const shown = tailVisible(box);
      if (!p.tPainted) {
        if (!shown) { p.tReadable = null; return; }
        if (landed(now)) p.lastFrame = now;
      } else {
        p.postReadableWorstPauseMs = Math.max(p.postReadableWorstPauseMs, now - p.lastFrame);
        p.lastFrame = now;
        p.tailLost ||= !shown;
      }
      if (p.tReadable) p.maxAnchorDriftPx = Math.max(p.maxAnchorDriftPx, Math.abs(scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop));
      p.done = !!p.tPainted && now - p.tPainted >= p.observationMs;
      if (p.done) cancelAnimationFrame(frame);
      return;
    }
    const top = scroller.scrollTop;
    const first = scroller.querySelector('[data-thread-body]')?.firstElementChild;
    const prepended = p.first !== first || p.seenEarlier !== p.earlierPackets;
    if (top !== p.top || prepended) p.lastChange = now;
    if (top < initial.top - 2) p.moved = true;
    // Compare the same reader anchor across prepends and while idle, excluding native scroll motion.
    const idle = now - Math.max(p.lastWheel, p.lastScroll) >= 150;
    if (anchor?.node.isConnected && ((prepended && now - p.lastWheel >= 150) || (idle && top === p.top))) {
      const drift = Math.abs(anchor.node.getBoundingClientRect().top - box.top - anchor.offset);
      p.maxAnchorDriftPx = Math.max(p.maxAnchorDriftPx, drift);
      p.anchorChecks++;
    }
    p.top = top;
    p.first = first;
    p.seenEarlier = p.earlierPackets;
    const found = hitText(box);
    if (found) anchor = found;
    const globalIndex = found?.index;
    const pulled = initial.earlier && p.earlierPackets > 0 && found && (globalIndex < initial.earlier.turns
      || (globalIndex === initial.earlier.turns && initial.earlier.blocks > (view.earlier?.blocks ?? 0)));
    const revealed = initial.earlier ? pulled : p.moved && found && globalIndex < initial.lastTurn;
    if (!p.tPainted) {
      if (revealed) { p.readableTurn = globalIndex; landed(now); }
      else p.tReadable = null;
    }
    p.done = !!p.tPainted && now - Math.max(p.lastWheel, p.lastScroll, p.lastChange, p.tPainted) >= 350;
    if (p.done) cancelAnimationFrame(frame);
  }

  window.addEventListener('message', e => {
    if (!e.isTrusted || e.source !== window) return;
    const m = e.data;
    const at = performance.now();
    if (m?.type === 'sessionHits' && m.seq === searches?.seq) searches.hits = m.hits;
    const whole = m?.type === 'session' ? m.session : m?.type === 'init' ? m.state.active : null;
    const patch = m?.type === 'sessionPatch' && m.patch.id === id ? m.patch : null;
    const chunk = m?.type === 'sessionEarlier' && m.chunk.id === id ? m.chunk : null;
    if (m?.type === 'init') view = undefined;
    if (probe && ['session', 'sessionPatch', 'sessionEarlier'].includes(m?.type)) {
      const ordinal = probe.packetCounts[m.type] = (probe.packetCounts[m.type] ?? 0) + 1;
      if (probe.tInput && !probe.firstPacket && (whole?.id === id || patch || chunk)) {
        probe.firstPacket = { type: m.type, at, ordinal, earlier: whole?.earlier ?? patch?.view.earlier ?? chunk?.earlier ?? null,
          turnCount: whole?.turns.length ?? patch?.turns.length ?? chunk?.turns.length };
      }
    }
    if (whole?.id === id) view = whole;
    else if (patch) view = applyPatch(view, patch) ?? view;
    else if (chunk) {
      const next = applyEarlier(view, chunk);
      if (next && probe) probe.earlierPackets++;
      view = next ?? view;
    }
  });
  const click = e => {
    if (e.isTrusted && probe && !probe.tInput && e.button === 0 && e.target.closest?.(`[data-session="${id}"]`)) probe.tInput = performance.now();
  };
  // SessionRows activates on native release before the fallback click (useTapActivate).
  document.addEventListener('pointerup', click, true);
  document.addEventListener('click', click, true);
  document.addEventListener('wheel', e => {
    if (e.isTrusted && probe?.op === 'load-earlier' && e.deltaY < 0 && e.target.closest?.('[data-thread]')) {
      probe.lastWheel = performance.now();
      probe.tInput ??= probe.lastWheel;
    }
  }, { capture: true, passive: true });
  document.addEventListener('scroll', e => { if (probe?.tInput && e.target === scrollport()) probe.lastScroll = performance.now(); }, true);
  const loseFocus = () => { if (probe && !probe.done) probe.lostFocus = true; };
  window.addEventListener('blur', loseFocus);
  document.addEventListener('visibilitychange', () => { if (document.hidden) loseFocus(); });

  return {
    hasTarget: () => !!view,
    tailVisible,
    arm(op, observationMs) {
      cancelAnimationFrame(frame);
      const scroller = scrollport();
      if (op === 'load-earlier') {
        const box = scroller.getBoundingClientRect();
        const tailWasVisible = tailVisible(box);
        anchor = hitText(box);
        if (!anchor && tailWasVisible) {
          const node = tailRange.startContainer.parentElement;
          anchor = { node, index: lastTurn(view), offset: node.getBoundingClientRect().top - box.top };
        }
        initial = { top: scroller.scrollTop, earlier: view.earlier ?? null, tailWasVisible,
          lastTurn: lastTurn(view), anchor: anchor && { index: anchor.index, offset: anchor.offset } };
      } else initial = anchor = null;
      probe = { op, observationMs, initial, tInput: null, tReadable: null, tPainted: null, firstPacket: null,
        earlierPackets: 0, seenEarlier: 0, packetCounts: {}, anchorChecks: 0, maxAnchorDriftPx: 0, postReadableWorstPauseMs: 0,
        top: initial?.top, first: scroller?.querySelector('[data-thread-body]')?.firstElementChild, lastWheel: 0, lastScroll: 0, lastChange: 0,
        lostFocus: document.hidden || !document.hasFocus() };
      frame = requestAnimationFrame(laterFrame);
      return initial;
    },
    status() { return probe && { done: !!probe.done, top: probe.top, earlierPackets: probe.earlierPackets }; },
    finish() {
      cancelAnimationFrame(frame);
      if (!probe) return null;
      const { first, ...result } = probe;
      probe = undefined;
      return { ...result, ...(result.op === 'load-earlier' ? { tWheel: result.tInput } : { tClick: result.tInput }),
        tFirstMsg: result.firstPacket?.at ?? null };
    },
    verify() {
      if (!view) return null;
      const offset = view.earlier?.turns ?? 0;
      const local = view.turns.findIndex(t => t.role === 'user' && t.id === 'tail-user-1');
      const editEl = local < 0 ? null : scrollport()?.querySelector(turnSelector(offset + local, 'user'));
      const forkEl = local < 0 ? null : scrollport()?.querySelector(turnSelector(offset + local + 1, 'agent'));
      // The desktop control handlers use the indices from these message components. Protocol indices are global.
      return { count: offset + view.turns.length, earlier: view.earlier ?? null, tailInDom: !!markerRange(lastExchange()?.querySelector(turnSelector(lastTurn(view), 'agent')), tail.marker),
        tailJson: JSON.stringify(view.turns.slice(-4).map(t => t.role === 'user' ? { role: t.role, id: t.id, text: t.text }
          : { role: t.role, blocks: t.blocks.map(b => ({ type: b.type, markdown: b.markdown })), startedAt: t.startedAt, endedAt: t.endedAt, stop: t.stop })),
        search: local >= 0 && view.turns[local].text.includes(tail.searchMarker) ? offset + local : null,
        edit: editEl?.textContent.includes(tail.searchMarker) ? Number(editEl.dataset.turn) : null,
        fork: forkEl?.querySelector('[data-part="turn-fork"]') ? Number(forkEl.dataset.turn) : null };
    },
    search(seq) {
      searches = { seq };
      window.__acpiraApi.postMessage({ type: 'searchSessions', seq, query: tail.searchMarker });
    },
    searchHits: () => searches?.hits,
    send(text, marker, fakeId) {
      if (view?.agent !== fakeId) throw new Error('The verification prompt requires the isolated fake agent');
      push = { before: view, text, marker };
      window.__acpiraApi.postMessage({ type: 'send', sessionId: id, text });
    },
    pushResult() {
      if (!push || !view || view === push.before || view.running) return null;
      const before = push.before;
      const reply = view.turns.at(-1);
      const prompt = view.turns.at(-2);
      if (prompt?.text !== push.text || reply?.role !== 'agent' || !reply.stop) return null;
      const oldTail = scrollport()?.querySelector(turnSelector(lastTurn(before), 'agent'));
      const newTail = lastExchange()?.querySelector(turnSelector(lastTurn(view), 'agent'));
      const replyRendered = newTail?.textContent.includes(push.marker);
      if (reply.stop === 'end_turn' && !replyRendered) return null;
      const keepsPrefix = before.turns.every((t, i) => t === view.turns[i] || JSON.stringify(t) === JSON.stringify(view.turns[i]));
      const result = { stop: reply.stop, beforeTurns: before.turns.length, afterTurns: view.turns.length,
        preserved: keepsPrefix && view.turns.length === before.turns.length + 2
          && JSON.stringify(before.earlier) === JSON.stringify(view.earlier) && !!markerRange(oldTail, tail.marker)
          && reply.stop === 'end_turn' && !!replyRendered };
      push = undefined;
      return result;
    },
  };
}

async function pointFor(session, selector) {
  return await session.waitFor(`clickable ${selector}`, `(() => {
    const selector = ${JSON.stringify(selector)};
    for (const el of document.querySelectorAll(selector)) {
      const r = el.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;
      const hit = document.elementFromPoint(x, y);
      if (hit?.closest(selector) === el && !hit.closest('button, a, input')) return { x, y };
    }
    return false;
  })()`, deadlineMs);
}

async function input(session, actions) {
  const result = await session.inputCall({ op: 'inputSchedule', mode: 'global', actions });
  if (result.modeUsed !== 'global' || result.events?.length !== actions.length || result.events.some(event => !event.ok) || result.cleanupError) {
    throw new Error(`Native history input failed: ${JSON.stringify(result)}`);
  }
  return result;
}

const clickRow = (session, point) => input(session, [
  { kind: 'mouseDown', atMs: 0, ...point }, { kind: 'mouseUp', atMs: 36, ...point },
]);
const readyTail = session => session.waitFor('target tail readable', `${selected(targetId)} && ${page}.tailVisible()`, deadlineMs);

async function armEarlier(session, spec, initial, reports) {
  const { x, y, dy } = spec.timeline[0];
  const point = await session.eval(`(() => {
    const r = document.querySelector('[data-thread]').getBoundingClientRect();
    return { x: r.left + r.width * ${x}, y: r.top + r.height * ${y} };
  })()`);
  const lines = Math.max(1, Math.round(-dy * 10));
  const burst = (notches, count) => input(session, Array.from({ length: count }, (_, i) => ({ kind: 'wheel', atMs: i * 85, ...point, lines: notches })));
  reports.push(await burst(lines, 3));
  // A wire window may be taller than a viewport. Reach its head with real upward input, then reveal a landed part.
  if (!initial.earlier) return;
  for (let i = 0; i < 30; i++) {
    const status = await session.eval(`${page}.status()`);
    if (status.done) return;
    if (status.earlierPackets) return void reports.push(await burst(lines, 3));
    reports.push(await burst(status.top > 1500 ? 100 : lines, 3));
  }
}

function sampleFor(ctx, caseId, round, cold) {
  return { scenario, caseId, trialId: ctx.harness.makeTrialId(scenario, caseId, round), pairId: ctx.harness.makePairId(caseId, round),
    ...(cold ? { launchId: randomUUID(), fileCache: 'warm' } : {}), valid: true, invalidReason: null,
    rafMetrics: {}, presentationMetrics: {}, inputTimings: {}, hopByteMetrics: {}, stageTimings: {}, correctnessAssertions: {}, rawTraces: [] };
}

function invalidate(sample, error) {
  sample.valid = false;
  sample.invalidReason = [sample.invalidReason, error?.message ?? String(error)].filter(Boolean).join('; ');
}

async function measure(ctx, session, sample, op, spec) {
  const h = ctx.harness;
  const reports = [];
  const point = op === 'load-earlier' ? null : await pointFor(session, row(targetId));
  let initial;
  let started, trace, result, bridge, raf, traceError, recordingRaf = false;
  try {
    await session.bridgeStats({ reset: true, bridgeTrace: true });
    try { started = await session.traceStart(); } catch (error) { traceError = String(error); }
    await session.startRaf();
    recordingRaf = true;
    initial = await session.eval(`${page}.arm(${JSON.stringify(op)}, ${spec.postReadableObservationMs ?? 0})`);
    if (op === 'load-earlier' && !initial?.tailWasVisible) throw new Error('Earlier replay did not start at the readable tail');
    if (point) reports.push(await clickRow(session, point));
    else await armEarlier(session, spec, initial, reports);
    await session.waitFor(`${op} readable and settled`, `${page}.status()?.done`, deadlineMs);
  } catch (error) {
    invalidate(sample, error);
  } finally {
    if (recordingRaf) try { raf = await session.stopRaf(); } catch (error) { invalidate(sample, error); }
    if (started) try { trace = await session.traceStop(started.traceId); } catch (error) { traceError = String(error); }
    try { bridge = await session.bridgeStats({ bridgeTrace: false }); } catch (error) { invalidate(sample, error); }
    try { result = await session.eval(`${page}.finish()`); } catch (error) { invalidate(sample, error); }
  }
  const env = await session.refreshEnv() ?? session.envInfo;
  sample.envInfo = Object.fromEntries(['foreground', 'focused', 'visible', 'unoccluded'].map(key => [key, env[key]]));
  if (result?.lostFocus || trace?.windowOccludedStart === true || trace?.windowOccludedEnd === true) {
    invalidate(sample, 'Test window lost focus or was occluded during capture');
  }
  const rafIntervals = Array.isArray(raf) ? raf : raf?.intervalsMs ?? [];
  sample.rafMetrics = h.computeFrameMetrics(rafIntervals, env.refreshHz, 'raf') ?? {};
  sample.presentationMetrics = trace ? h.traceToPresentationMetrics(trace, env.refreshHz) ?? {} : {};
  if ((ctx.mode === 'core' || ctx.suite === 'core' || ctx.suite === 'extended') && !sample.presentationMetrics.frameCount) {
    invalidate(sample, traceError ?? 'No native presentation frames during history capture');
  }
  const byType = bridge?.byType;
  if (byType) {
    const types = [byType.session, byType.sessionPatch, byType.sessionEarlier];
    sample.hopByteMetrics = { bridgeBytes: types.reduce((sum, t) => sum + t.bytes, 0), bridgeMessages: types.reduce((sum, t) => sum + t.count, 0),
      bridgeSessionBytes: byType.session.bytes, bridgePatchBytes: byType.sessionPatch.bytes, bridgeEarlierBytes: byType.sessionEarlier.bytes };
  } else invalidate(sample, 'Missing history bridge counters');
  const first = result?.firstPacket;
  if (first) {
    // Match the page's observed type and ordinal to raw UTF-8 bytes at the Tauri boundary, without serializing 50 MiB on the page.
    const packets = bridge?.samples?.filter(m => m.dir === 'down' && m.msgType === first.type) ?? [];
    if (bridge?.samplesDropped === 0 && packets.length === result.packetCounts[first.type]) {
      first.bytes = packets[first.ordinal - 1]?.bytes;
      if (Number.isFinite(first.bytes)) sample.hopByteMetrics.firstPacketBytes = first.bytes;
    }
  }
  if (op === 'cold-open' && (!result?.tPainted || first?.type !== 'session' || !Number.isFinite(first.bytes) || first.at > result.tPainted)) {
    invalidate(sample, 'Cold open did not show a measured whole-session packet before the tail');
  }
  if (result?.tPainted) {
    sample.stageTimings = op === 'load-earlier'
      ? { earlierToReadableMs: result.tPainted - result.tInput, maxAnchorDriftPx: result.maxAnchorDriftPx }
      : { openToReadableMs: result.tPainted - result.tInput, postReadable3sWorstPauseMs: result.postReadableWorstPauseMs };
    if (op !== 'load-earlier' && first) {
      sample.stageTimings.clickToFirstPacketMs = first.at - result.tInput;
      // An optimistic warm switch can paint before its catch-up packet. Preserve both timestamps in the trace.
      if (first.at <= result.tPainted) sample.stageTimings.firstPacketToReadableMs = result.tPainted - first.at;
    }
  }
  sample.rawTraces.push(await h.writeRawTrace(ctx.outDir, `${traceStem(sample)}.json`,
    { kind: 'history-capture', page: result, bridge, input: reports, raf, trace, traceError, clockCalibration: session.clockCalibration }));
  return result;
}

async function collect(ctx, session, sample, op, fixture, expected, turnCount) {
  await session.ensureForeground();
  const result = await measure(ctx, session, sample, op, fixture.operations[op]);
  const check = await session.eval(`${page}.verify()`);
  const atTail = op === 'load-earlier' ? result?.initial?.tailWasVisible && check?.tailInDom : await session.eval(`${page}.tailVisible()`);
  sample.correctnessAssertions = {
    tailHash: !!check && hash(check.tailJson) === fixture.canonicalTail.sha256 && check.count === turnCount,
    tailMarker: !!atTail && !!result?.tPainted && !result.tailLost,
    globalSearchIndex: check?.search === expected.search,
    globalEditIndex: check?.edit === expected.edit,
    globalForkIndex: check?.fork === expected.fork,
    stableScrollAnchor: !!result?.done && result.maxAnchorDriftPx <= anchorTolerancePx
      && (op !== 'load-earlier' || !!result.initial.anchor && result.anchorChecks > 0) && !result.tailLost,
  };
}

async function verifyPush(ctx, session, sample, fixture, screenshot) {
  try {
    if (!screenshot.saved) {
      sample.rawTraces.push({ kind: 'screenshot', path: await session.screenshot(`${traceStem(sample)}.png`) });
      screenshot.saved = true;
    }
    // History search returns a session and snippet; the session-wide index comes from the received view above.
    if (screenshot.searchOK === undefined) {
      await session.eval(`${page}.search(2147483647)`);
      const hits = await session.waitFor('history search reply', `${page}.searchHits()`, deadlineMs);
      screenshot.searchOK = hits.some(hit => hit.id === targetId && hit.snippet.includes(fixture.canonicalTail.searchMarker));
    }
    const text = `perf:stream-append:single?seed=${fixture.seed}&chunks=4&intervalMs=40&chunkBytes=128`;
    await session.eval(`${page}.send(${JSON.stringify(text)}, ${JSON.stringify(`[[PERF_END:${fixture.seed}:4]]`)}, ${JSON.stringify(agent)})`);
    const check = await session.waitFor('fake-agent push and kept transcript', `${page}.pushResult()`, deadlineMs);
    sample.rawTraces.push(await ctx.harness.writeRawTrace(ctx.outDir, `${traceStem(sample)}-push.json`, { kind: 'history-live-push', ...check }));
    return check.preserved === true;
  } catch (error) {
    invalidate(sample, error);
    return false;
  }
}

export async function runHistoryOpen(ctx) {
  const fixture = ctx.manifest.scenarios[scenario];
  const enabled = id => !ctx.casesFilter || ctx.casesFilter.has(id);
  const core = ctx.mode === 'core' || ctx.suite === 'core' || ctx.suite === 'extended';
  if (core && ctx.coldLaunches < MIN_COLD_LAUNCHES && Object.keys(fixture.sizes).some(size =>
    fixture.shapes.some(shape => enabled(`${size}/${shape}/cold-open`)))) throw new Error(`Core history-open needs ${MIN_COLD_LAUNCHES} independent cold launches per case`);
  // Bundle the wire helpers with their closures, including block-level text append support.
  const replay = process.env.ACPIRA_HISTORY_WIRE_BUNDLE
    ? readFileSync(process.env.ACPIRA_HISTORY_WIRE_BUNDLE, 'utf8')
    : (await (await import('esbuild')).build({
      stdin: { contents: `export { applySessionPatch } from './sessionPatch.ts'; export { applySessionEarlier } from './sessionWindow.ts';`,
        resolveDir: fileURLToPath(new URL('../../../../packages/shared/', import.meta.url)) },
      bundle: true, write: false, format: 'iife', platform: 'browser', globalName: 'HistoryWire',
    })).outputFiles[0].text;
  const samples = [];
  const root = mkdtempSync(join(tmpdir(), 'history-'));
  try {
    const projectPath = join(root, 'project');
    mkdirSync(projectPath, { recursive: true });
    const projectDir = realpathSync(projectPath);
    for (const [size, targetBytes] of Object.entries(fixture.sizes)) for (const shape of fixture.shapes) {
      const base = `${size}/${shape}`;
      const operations = Object.keys(fixture.operations).filter(op => enabled(`${base}/${op}`));
      if (!operations.length) continue;
      const template = join(root, size, shape);
      const { turnCount } = generateHistoryStore(template, { targetBytes, shape, seed: fixture.seed, cwd: projectDir, sessionId: targetId });
      prepareTemplate(template, projectDir, fixture.canonicalTail.turns.at(-1).endedAt);
      const screenshot = {};
      for (const op of operations) {
        const cold = op === 'cold-open';
        const batch = Array.from({ length: cold ? ctx.coldLaunches : ctx.rounds }, (_, round) => sampleFor(ctx, `${base}/${op}`, round, cold));
        // Warm rounds keep both page and host caches. Earlier rounds restart to avoid retaining pulled chunks.
        const launches = op === 'warm-switch' && batch.length ? [batch] : batch.map(sample => [sample]);
        for (const rows of launches) {
          const dataHome = mkdtempSync(join(root, 'run-'));
          let session;
          try {
            mkdirSync(join(dataHome, 'sessions'));
            copyFileSync(join(template, dbFile), join(dataHome, dbFile));
            writeFileSync(join(dataHome, 'agents.json'), JSON.stringify({ [agent]: { name: 'Fake', command: process.execPath, args: [resolve(ctx.fakeAgentPath)] } }));
            session = await ctx.harness.launchSession({ appPath: ctx.appPath, enginePath: ctx.enginePath, fakeAgentPath: ctx.fakeAgentPath,
              dataHome, projectDir, windowSize, foreground: true, outDir: ctx.outDir });
            await session.ensureForeground();
            await session.waitFor('uncached startup on the sibling', `${selected(siblingId)} && document.querySelector('[data-thread]')?.textContent.includes(${JSON.stringify(siblingMarker)})`, deadlineMs);
            await session.eval(`(() => {
              ${replay}
              ${page} = (${installHistoryPage})(${JSON.stringify(targetId)}, ${JSON.stringify(fixture.canonicalTail)}, HistoryWire.applySessionPatch, HistoryWire.applySessionEarlier);
              return true;
            })()`);
            await session.installPageBench();
            await session.calibrateClock();
            const target = await pointFor(session, row(targetId));
            if (await session.eval(`${page}.hasTarget()`)) throw new Error('Target was already available before selecting it');
            if (!cold) {
              await clickRow(session, target);
              await readyTail(session);
              await ctx.harness.sleep(350);
            }
            for (const sample of rows) {
              if (op === 'warm-switch') {
                await clickRow(session, await pointFor(session, row(siblingId)));
                await session.waitFor('warm switch away from target', `${selected(siblingId)} && document.querySelector('[data-thread]')?.textContent.includes(${JSON.stringify(siblingMarker)})`, deadlineMs);
                await ctx.harness.sleep(350);
              }
              await collect(ctx, session, sample, op, fixture, fixture.expectedGlobalTurnIndex[shape][size], turnCount);
            }
            const preserved = await verifyPush(ctx, session, rows.at(-1), fixture, screenshot);
            for (const sample of rows) {
              sample.correctnessAssertions.concurrentPushPreserved = preserved;
              sample.correctnessAssertions.globalSearchIndex &&= screenshot.searchOK === true;
            }
          } catch (error) {
            for (const sample of rows) invalidate(sample, error);
          } finally {
            try { await session?.quit(); } catch (error) { for (const sample of rows) invalidate(sample, error); }
            rmSync(dataHome, { recursive: true, force: true, maxRetries: 4 });
          }
          for (const sample of rows) {
            samples.push(sample);
            await ctx.onSample?.(sample);
          }
        }
      }
    }
    return samples;
  } finally {
    rmSync(root, { recursive: true, force: true, maxRetries: 4 });
  }
}
