import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { connect } from 'node:net';
import { arch, hostname, release, tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const REPO = fileURLToPath(new URL('../../../', import.meta.url));
const WIN = process.platform === 'win32';
const DEFAULT_TIMEOUT = 30_000;
export { sleep };

export function detectPlatform() {
  if (WIN) return 'windows';
  if (process.platform === 'darwin') return 'macos';
  if (process.platform === 'linux') return 'linux';
  throw new Error(`Unsupported desktop benchmark platform: ${process.platform}`);
}

// The smoke listener serves one command at a time per connection. The driver must not queue input behind page evals.
class Hook {
  static async connect(path, appExit) {
    const end = performance.now() + DEFAULT_TIMEOUT;
    while (performance.now() < end) {
      if (appExit()) throw new Error('App exited before the smoke hook opened');
      if (WIN || existsSync(path)) {
        const sock = connect(path);
        const hook = new Hook(sock);
        const connected = await new Promise(done => {
          const timer = setTimeout(() => { sock.destroy(); done(false); }, 1000);
          sock.once('connect', () => { clearTimeout(timer); done(true); });
          sock.once('close', () => { clearTimeout(timer); done(false); });
        });
        if (connected) return hook;
      }
      await sleep(100);
    }
    throw new Error('Timed out waiting for the desktop smoke hook (use an app built with the smoke feature)');
  }

  constructor(socket) {
    this.socket = socket;
    this.pending = new Map();
    this.seq = 0;
    let buffer = '';
    socket.setEncoding('utf8');
    socket.on('data', chunk => {
      buffer += chunk;
      for (let i = buffer.indexOf('\n'); i !== -1; i = buffer.indexOf('\n')) {
        const line = buffer.slice(0, i);
        buffer = buffer.slice(i + 1);
        try {
          const message = JSON.parse(line);
          this.pending.get(message.id)?.(message.ok, message.value);
        } catch (error) {
          socket.destroy(new Error('Malformed smoke hook reply', { cause: error }));
          return;
        }
      }
    });
    socket.on('error', error => { this.error = error; });
    socket.on('close', () => {
      for (const done of this.pending.values()) done(false, this.error?.message ?? 'the smoke hook closed');
    });
  }

  call(cmd, timeoutMs = DEFAULT_TIMEOUT) {
    return new Promise((res, rej) => {
      if (this.socket.destroyed) { rej(new Error(`${cmd.op}: the smoke hook closed`)); return; }
      const id = ++this.seq;
      const line = `${JSON.stringify({ ...cmd, id })}\n`;
      const done = (ok, value) => {
        clearTimeout(timer);
        this.pending.delete(id);
        if (ok) res(value);
        else rej(new Error(`${cmd.op}: ${value}`));
      };
      const timer = setTimeout(() => done(false, `no response in ${timeoutMs} ms`), timeoutMs);
      this.pending.set(id, done);
      this.socket.write(line, error => { if (error) done(false, error.message); });
    });
  }

  eval(js, timeoutMs = DEFAULT_TIMEOUT) {
    const budget = Math.min(300_000, Math.max(1, Math.ceil(timeoutMs)));
    return this.call({ op: 'eval', js, timeoutMs: budget }, budget + 1000);
  }

  async waitFor(desc, js, timeoutMs = DEFAULT_TIMEOUT) {
    const deadline = performance.now() + timeoutMs;
    let error;
    do {
      try {
        const value = await this.eval(js, Math.min(3000, deadline - performance.now()));
        if (value) return value;
      } catch (e) {
        if (this.socket.destroyed) throw e;
        error = e;
      }
      if (performance.now() < deadline) await sleep(80);
    } while (performance.now() < deadline);
    throw new Error(`Timed out waiting for ${desc}${error ? ` (${error.message})` : ''}`);
  }

  close() { this.socket.destroy(); }
}

const metricQuantile = (sorted, q) => sorted[Math.ceil(sorted.length * q) - 1] ?? 0;
const median = values => {
  const sorted = [...values].sort((a, b) => a - b);
  return (sorted[Math.floor((sorted.length - 1) / 2)] + sorted[Math.floor(sorted.length / 2)]) / 2;
};

export function computeFrameMetrics(intervalsMs, refreshHz, source) {
  const sorted = intervalsMs.filter(ms => Number.isFinite(ms) && ms > 0).sort((a, b) => a - b);
  const frameCount = sorted.length;
  const period = 1000 / (Number.isFinite(refreshHz) && refreshHz > 0 ? refreshHz : 60);
  const slowThreshold = Math.max(33.33, period * 1.5);
  return {
    p95Ms: metricQuantile(sorted, 0.95), p99Ms: metricQuantile(sorted, 0.99), worstPauseMs: sorted.at(-1) ?? 0,
    slowFrameRatio: frameCount ? sorted.filter(ms => ms > slowThreshold).length / frameCount : 0,
    frameCount, over33MsCount: sorted.filter(ms => ms > 33).length,
    missedRefreshCount: sorted.reduce((sum, ms) => sum + Math.max(0, Math.round(ms / period) - 1), 0),
    meanMs: frameCount ? sorted.reduce((sum, ms) => sum + ms, 0) / frameCount : 0,
    ...(source ? { source } : {}),
  };
}

export function traceToPresentationMetrics(traceReport, refreshHz) {
  // P1 normalizes hostMs to one timeBasis per capture. refreshIntervalMs is nominal, not a measured frame gap.
  const stamps = traceReport.frames.map(frame => frame.hostMs).filter(Number.isFinite).sort((a, b) => a - b);
  const { p95Ms, p99Ms, worstPauseMs, slowFrameRatio, frameCount } = computeFrameMetrics(
    stamps.slice(1).map((stamp, i) => stamp - stamps[i]), refreshHz ?? traceReport.refreshHz,
  );
  const { droppedFrames, missedVsyncCount, overheadEstimateMs } = traceReport.summary;
  return { source: 'native', p95Ms, p99Ms, worstPauseMs, slowFrameRatio, frameCount,
    timeBasis: traceReport.timeBasis, droppedFrames, missedVsyncCount, overheadEstimateMs };
}

function tracePath(outDir, relName) {
  const parts = relName.split(/[\\/]/);
  if (parts.some(part => !part || part === '.' || part === '..' || part.includes(':'))) {
    throw new Error(`Invalid relative trace path: ${relName}`);
  }
  const path = resolve(outDir, 'traces', ...parts);
  mkdirSync(dirname(path), { recursive: true });
  return { path, relative: `traces/${parts.join('/')}` };
}

export function writeRawTrace(outDir, relName, data, clock) {
  const { path, relative } = tracePath(outDir, relName);
  writeFileSync(path, `${JSON.stringify(data)}\n`);
  const kind = typeof data?.kind === 'string' && data.kind.trim() ? data.kind : basename(path).replace(/\.json$/i, '');
  return { kind, path: relative, ...(clock ? { clock } : {}) };
}

export const makePairId = (caseId, roundIndex) => `${caseId}#r${roundIndex}`;
export const makeTrialId = (scenario, caseId, roundIndex, extra) =>
  `${scenario}:${makePairId(caseId, roundIndex)}${extra == null ? '' : `:${extra}`}:${randomUUID()}`;

export async function bundleFakeAgent(destPath, existingPath) {
  const path = resolve(destPath);
  mkdirSync(dirname(path), { recursive: true });
  if (existingPath) {
    if (resolve(existingPath) !== path) copyFileSync(existingPath, path);
  } else {
    const { buildSync } = await import('esbuild');
    buildSync({ entryPoints: [join(REPO, 'test', 'fake-agent.ts')], outfile: path,
      bundle: true, platform: 'node', format: 'esm', logLevel: 'warning' });
  }
  return path;
}

function bundledEngine(bin, platform) {
  if (WIN) return bin;
  const dir = dirname(bin);
  if (platform === 'macos' && basename(dir) === 'MacOS' && basename(dirname(dir)) === 'Contents') {
    return [join(dir, 'acpira-engine'), join(dir, '..', 'Resources', 'bin', 'acpira')].find(existsSync);
  }
  if (platform === 'linux') {
    const prefix = basename(bin) === 'AppRun' ? join(dir, 'usr') : dirname(dir);
    const path = join(prefix, 'libexec', 'acpira', 'acpira-engine');
    if (existsSync(path)) return path;
  }
  const roots = [];
  for (let path = dir; path !== dirname(path); path = dirname(path)) {
    if (existsSync(join(path, 'dist', 'webview')) && existsSync(join(path, 'rust'))) { roots.push(path); break; }
  }
  if (!roots.length) roots.push(REPO);
  const cpu = arch() === 'x64' ? 'x86_64' : arch();
  const target = `${platform === 'macos' ? 'mac' : 'linux'}-${cpu}`;
  return [join(roots[0], 'dist', 'sidecar', target, 'acpira'), join(roots[0], 'rust', 'target', 'debug', 'acpira')].find(existsSync);
}

function launchEnv({ root, platform, homeDir, dataHome, userDir, enginePath, projectDir, foreground, extraEnv }) {
  const ignored = new Set(['ACPIRA_ENGINE', 'ACPIRA_SIDECAR_BIN', 'SSH_CONNECTION', 'SSH_CLIENT', 'SSH_TTY',
    'ACPIRA_DESKTOP_BACKGROUND', 'ACPIRA_DESKTOP_PICK', 'ACPIRA_DESKTOP_UPDATE_URL', 'ACPIRA_DESKTOP_UPDATE_KEY',
    'HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME',
    'XDG_STATE_HOME', 'ACPIRA_HOME', 'ACPIRA_DESKTOP_USER_DATA', 'ACPIRA_DESKTOP_HOOK']);
  const env = Object.fromEntries(Object.entries({ ...process.env, ...extraEnv }).filter(([key]) => !ignored.has(key.toUpperCase())));
  Object.assign(env, { HOME: homeDir, ACPIRA_HOME: dataHome, ACPIRA_DESKTOP_USER_DATA: userDir,
    ACPIRA_DESKTOP_HOOK: WIN ? `\\\\.\\pipe\\acpira-perf-${basename(root)}` : join(root, 'hook.sock') });
  if (WIN) Object.assign(env, { USERPROFILE: homeDir, APPDATA: join(homeDir, 'AppData', 'Roaming'), LOCALAPPDATA: join(homeDir, 'AppData', 'Local') });
  if (platform === 'linux') Object.assign(env, { XDG_CONFIG_HOME: join(homeDir, '.config'), XDG_CACHE_HOME: join(homeDir, '.cache'),
    XDG_DATA_HOME: join(homeDir, '.local', 'share'), XDG_STATE_HOME: join(homeDir, '.local', 'state') });
  if (foreground === false) env.ACPIRA_DESKTOP_BACKGROUND = '1';
  if (projectDir) env.ACPIRA_DESKTOP_PICK = projectDir;
  if (enginePath) env.ACPIRA_SIDECAR_BIN = enginePath;
  return env;
}

function preseed({ root, bin, engine, fakeAgentPath, dataHome, userDir, platform, env, extraSettings }) {
  const probe = engine ?? bundledEngine(bin, platform);
  if (!probe) throw new Error('Cannot locate the bundled engine for agents --json; use --engine');
  const raw = execFileSync(probe, ['agents', '--json'], { encoding: 'utf8', windowsHide: true,
    timeout: DEFAULT_TIMEOUT, env: { ...env, ACPIRA_HOME: join(root, 'agents-probe') } });
  const builtins = JSON.parse(raw).agents.map(agent => agent.id).filter(id => id !== 'fake');
  mkdirSync(dataHome, { recursive: true, mode: 0o700 });
  if (!WIN) chmodSync(dataHome, 0o700);
  writeFileSync(join(userDir, 'settings.json'), `${JSON.stringify({
    sessionListPosition: 'left', sessionScope: 'all', language: 'en', defaultAgent: 'fake', agentOrder: ['fake'],
    disabledAgents: builtins, agents: { fake: { name: 'Fake', command: process.execPath, args: [fakeAgentPath] } },
    ...extraSettings,
  }, null, 2)}\n`);
}

function gpuDriver(platform, raw) {
  if (platform === 'linux') {
    if (/nvidia|0x10de/i.test(raw.gpu ?? '')) try {
      const version = execFileSync('nvidia-smi', ['--query-gpu=driver_version', '--format=csv,noheader'],
        { encoding: 'utf8', timeout: 2000, stdio: ['ignore', 'pipe', 'ignore'] }).trim();
      if (version) return `NVIDIA ${[...new Set(version.split(/\r?\n/))].join(', ')}`;
    } catch { /* Keep the kernel identity if the driver tool is unavailable. */ }
    return `Linux kernel ${release()} (driver version unavailable)`;
  }
  const osVersion = raw.osVersion || release();
  return platform === 'macos' ? osVersion : `${osVersion} (OS build; driver version unavailable)`;
}

function normalizeEnv(raw, platform, windowSize, driver) {
  const { window: w, display, power, capabilities } = raw;
  const cpu = raw.arch ?? arch();
  return {
    os: `${raw.platform} ${raw.osVersion ?? release()} (${cpu})`, webview: `${raw.webviewEngine} ${raw.webviewVersion ?? 'unknown'}`,
    gpu: raw.gpu?.trim() || 'unknown', gpuDriver: driver, power: `${power.source}${power.lowPowerMode ? ' (low-power)' : ''}`,
    referenceMachine: `${hostname()}-${cpu}`, dpi: Math.round(96 * (w.scaleFactor ?? 1)), refreshHz: display.refreshHz ?? 60,
    window: { width: Math.round(w.innerLogical?.width ?? windowSize.width), height: Math.round(w.innerLogical?.height ?? windowSize.height) },
    foreground: !raw.background && Boolean(w.focused && w.visible), focused: Boolean(w.focused), visible: Boolean(w.visible),
    unoccluded: w.occluded === false || (w.occluded === null && Boolean(w.visible && w.focused)),
    displayServer: raw.displayServer, inputAdapter: capabilities.globalInput ? `${platform}-global-input` : 'none',
    presentationTracer: capabilities.nativeTrace ? capabilities.nativeTraceKind : 'none',
  };
}

function installPageBench() {
  if (window.__perfBench) return true;
  let raf;
  let spy;
  window.__perfBench = {
    startRaf() {
      if (raf) throw new Error('rAF collection is already active');
      const state = raf = { intervalsMs: [], frameCount: 0, startPageMs: performance.now(), last: null, token: null };
      const tick = time => {
        if (state.last !== null && time > state.last) state.intervalsMs.push(time - state.last);
        state.last = time;
        state.frameCount++;
        state.token = requestAnimationFrame(tick);
      };
      state.token = requestAnimationFrame(tick);
      return state.startPageMs;
    },
    stopRaf() {
      if (!raf) throw new Error('rAF collection is not active');
      const { intervalsMs, frameCount, startPageMs, token } = raf;
      cancelAnimationFrame(token);
      raf = undefined;
      return { intervalsMs, frameCount, startPageMs, endPageMs: performance.now() };
    },
    startMessageSpy(types) {
      if (spy) throw new Error('The message spy is already active');
      const selected = types && new Set(types);
      const messages = [];
      const listener = e => {
        const type = e.data?.type;
        if (e.isTrusted && e.source === window && typeof type === 'string' && (!selected || selected.has(type)) && messages.length < 4096) {
          messages.push({ type, pageMs: performance.now() });
        }
      };
      spy = { messages, listener };
      window.addEventListener('message', listener);
    },
    stopMessageSpy() {
      if (!spy) return [];
      const { messages, listener } = spy;
      window.removeEventListener('message', listener);
      spy = undefined;
      return messages;
    },
  };
  return true;
}

function logText(path) {
  return existsSync(path) ? readFileSync(path, 'utf8') : '';
}

function alive(pid) {
  try { process.kill(pid, 0); return true; }
  catch (error) { return error.code === 'EPERM'; }
}

function fakeAgentPids(path) {
  const variants = WIN ? [path.toLowerCase(), realpathSync.native(path).toLowerCase()] : [path];
  const winCommand = 'Get-CimInstance Win32_Process | Select-Object ProcessId,Name,CommandLine | ConvertTo-Json -Compress';
  const opts = { encoding: 'utf8', windowsHide: true, timeout: 15_000, maxBuffer: 64 << 20 };
  const rows = WIN
    ? [].concat(JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-Command', winCommand], opts))).map(
      row => [row.ProcessId, row.Name, row.CommandLine?.toLowerCase() ?? ''],
    )
    : execFileSync('ps', ['-axww', '-o', 'pid=', '-o', 'comm=', '-o', 'command='], opts).split('\n')
      .map(line => /^\s*(\d+)\s+(\S+)\s+(.*)$/.exec(line)?.slice(1)).filter(Boolean);
  return rows.filter(([pid, name, command]) => Number(pid) !== process.pid
    && basename(name).toLowerCase() === basename(process.execPath).toLowerCase()
    && variants.some(path => command.includes(path))).map(([pid]) => Number(pid));
}

export async function launchSession(opts) {
  const { windowSize = { width: 1440, height: 900 }, outDir, foreground = true, preseedSettings = true, keep = false } = opts;
  const platform = detectPlatform();
  const appPath = resolve(opts.appPath);
  const bin = appPath.toLowerCase().endsWith('.app') ? join(appPath, 'Contents', 'MacOS', 'Acpira') : appPath;
  const engine = opts.enginePath && resolve(opts.enginePath);
  const fakeAgentPath = resolve(opts.fakeAgentPath);
  for (const path of [bin, fakeAgentPath, ...(engine ? [engine] : [])]) {
    if (!existsSync(path) || !statSync(path).isFile()) throw new Error(`Missing benchmark input file: ${path}`);
  }
  const projectDir = opts.projectDir && realpathSync(opts.projectDir);
  const root = mkdtempSync(join(WIN ? tmpdir() : '/tmp', 'acpira-perf-'));
  const dataHome = resolve(opts.dataHome ?? join(root, 'data'));
  const userDir = resolve(opts.userDir ?? join(root, 'user'));
  const homeDir = resolve(opts.homeDir ?? join(root, 'home'));
  const desktopLog = join(userDir, 'logs', 'desktop.log');
  const appLogPath = join(root, 'app.log');
  let appExit, app, spawned, spawnError, hook, inputHook, quitPromise, driver, pickerUsed = false, activeProject;
  let existingFakeAgents = new Set();
  const recentLog = [];
  const appLog = () => [recentLog.join(''), logText(desktopLog)].filter(Boolean).join('\n');
  const env = launchEnv({ root, platform, homeDir, dataHome, userDir, projectDir, enginePath: engine, foreground, extraEnv: opts.extraEnv });
  const quit = () => quitPromise ??= (async () => {
    try {
      if (app && !appExit) {
        await hook?.call({ op: 'quit' }, 5000).catch(() => {});
        const waitExit = async ms => {
          const deadline = performance.now() + ms;
          while (!appExit && performance.now() < deadline) await sleep(50);
        };
        await waitExit(hook ? 10_000 : 0);
        if (!appExit) { app.kill(); await waitExit(3000); }
        if (!appExit) { app.kill('SIGKILL'); await waitExit(3000); }
        if (!appExit) throw new Error('Desktop benchmark app did not exit');
      }
    } finally {
      hook?.close();
      inputHook?.close();
    }
    if (spawned) {
      // The shell disconnects on quit; wait for the isolated engine's idle grace before checking its agents.
      if (keep || appExit?.code !== 0) writeFileSync(appLogPath, recentLog.join(''));
      const enginePids = [...new Set(Array.from(appLog().matchAll(/sidecar ready: pid (\d+)/g), m => Number(m[1])))];
      const deadline = performance.now() + 45_000;
      while (enginePids.some(alive) && performance.now() < deadline) await sleep(250);
      const engines = enginePids.filter(alive);
      const agents = fakeAgentPids(fakeAgentPath).filter(pid => !existingFakeAgents.has(pid));
      if (engines.length || agents.length) throw new Error(`Benchmark processes still running (engine: ${engines.join(', ') || 'none'}; fake agent: ${agents.join(', ') || 'none'})`);
    }
    if (!keep) rmSync(root, { recursive: true, force: true, maxRetries: 3 });
    if (spawned && appExit?.code !== 0) throw new Error(`Desktop benchmark app exited with ${appExit?.signal ?? appExit?.code}`);
  })();

  try {
    for (const dir of [homeDir, userDir]) mkdirSync(dir, { recursive: true, mode: 0o700 });
    if (preseedSettings) preseed({ root, bin, engine, fakeAgentPath, dataHome, userDir, platform, env, extraSettings: opts.extraSettings });
    existingFakeAgents = new Set(fakeAgentPids(fakeAgentPath));
    const [spawnCmd, spawnArgs] = opts.spawnWrapper
      ? [opts.spawnWrapper[0], [...opts.spawnWrapper.slice(1), bin]]
      : [bin, []];
    app = spawn(spawnCmd, spawnArgs, { env, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    app.once('spawn', () => { spawned = true; });
    app.once('error', error => { spawnError = error; if (!spawned) appExit = { code: null, signal: null }; });
    app.once('exit', (code, signal) => { appExit = { code, signal }; });
    for (const stream of [app.stdout, app.stderr]) {
      stream.setEncoding('utf8');
      stream.on('data', chunk => { recentLog.push(chunk); if (recentLog.length > 100) recentLog.shift(); });
    }
    const callExit = () => {
      if (spawnError) throw spawnError;
      return appExit;
    };
    hook = await Hook.connect(env.ACPIRA_DESKTOP_HOOK, callExit);
    inputHook = await Hook.connect(env.ACPIRA_DESKTOP_HOOK, callExit);
    const session = {
      pid: app.pid,
      root, dataHome, userDir, homeDir, hook, inputHook, rawEnvInfo: null, envInfo: null, clockCalibration: null,
      appLog, quit,
      call: cmd => hook.call(cmd),
      inputCall: cmd => inputHook.call(cmd, cmd.op === 'inputSchedule' ? 330_000 : DEFAULT_TIMEOUT),
      eval: (js, timeoutMs) => hook.eval(js, timeoutMs),
      waitFor: (desc, js, timeoutMs) => hook.waitFor(desc, js, timeoutMs),
      async ensureForeground() {
        let state;
        for (let i = 0; i < 6; i++) {
          state = await hook.call({ op: 'foreground' });
          if (state.focused && state.visible) return state;
          await sleep(120);
        }
        throw new Error('Desktop window could not be made focused and visible');
      },
      async refreshEnv() {
        const raw = await hook.call({ op: 'envInfo' });
        session.rawEnvInfo = raw;
        driver ??= gpuDriver(platform, raw);
        return session.envInfo = normalizeEnv(raw, platform, windowSize, driver);
      },
      async calibrateClock() {
        const samples = [];
        for (let i = 0; i < 5; i++) {
          const { hostBeforeMs, hostAfterMs, pageNowMs } = await hook.call({ op: 'clockSync' });
          if (![hostBeforeMs, hostAfterMs, pageNowMs].every(Number.isFinite) || hostAfterMs < hostBeforeMs) {
            throw new Error('Invalid desktop clockSync reply');
          }
          samples.push({ rtt: hostAfterMs - hostBeforeMs, offset: (hostBeforeMs + hostAfterMs) / 2 - pageNowMs });
        }
        const low = samples.sort((a, b) => a.rtt - b.rtt).slice(0, 3);
        const offsetMs = median(low.map(sample => sample.offset));
        const uncertaintyMs = Math.max(...low.map(sample => sample.rtt / 2 + Math.abs(sample.offset - offsetMs)));
        return session.clockCalibration = { referenceClock: 'hostMonotonicMs', clocks: { pagePerformanceNow: { offsetMs, uncertaintyMs } } };
      },
      installPageBench: () => hook.eval(`(${installPageBench.toString()})()`),
      async startRaf() { await session.installPageBench(); return hook.eval('window.__perfBench.startRaf()'); },
      stopRaf: () => hook.eval('window.__perfBench.stopRaf()'),
      traceStart: () => hook.call({ op: 'traceStart' }),
      traceStop: id => hook.call({ op: 'traceStop', traceId: typeof id === 'object' ? id?.traceId : id }),
      bridgeStats: ({ reset, bridgeTrace } = {}) => hook.call({ op: 'bridgeStats', reset, bridgeTrace }),
      async screenshot(relName) {
        const { path, relative } = tracePath(outDir, relName);
        await hook.call({ op: 'screenshot', path });
        if (!existsSync(path)) throw new Error(`The desktop did not save ${relative}`);
        return relative;
      },
      async openProjectFolder(dir) {
        const target = realpathSync(dir);
        if (!statSync(target).isDirectory()) throw new Error(`Not a project folder: ${target}`);
        if (activeProject === target) return;
        const quoted = JSON.stringify(target);
        await hook.eval(`(() => {
          const target = ${quoted};
          const pathKey = p => ${WIN} ? p.replaceAll('\\\\', '/').toLowerCase() : p;
          window.__perfProjectReady = false;
          const listener = e => {
            const session = e.data?.session;
            if (!e.isTrusted || e.source !== window || e.data?.type !== 'session' || typeof session?.cwd !== 'string' || pathKey(session.cwd) !== pathKey(target)) return;
            window.__perfProjectReady = true;
            window.removeEventListener('message', listener);
          };
          window.addEventListener('message', listener);
          setTimeout(() => window.removeEventListener('message', listener), 30000);
          const open = ${!pickerUsed && target === projectDir} && [...document.querySelectorAll('button')].find(b => b.innerText.includes('Open folder'));
          if (open) { open.click(); return true; }
          window.__acpiraApi.postMessage({ type: 'categoryOp', op: 'addProject', cwd: target });
          window.__acpiraApi.postMessage({ type: 'newSession', agent: 'fake', cwd: target });
          return false;
        })()`).then(used => { pickerUsed ||= used; });
        await hook.waitFor('the project start page', `window.__perfProjectReady && !!document.querySelector('[data-start-dock] textarea')`);
        activeProject = target;
      },
    };
    await hook.waitFor('the desktop chat shell', preseedSettings
      ? `!!document.querySelector('.acp-shell') && !document.querySelector('[data-sample-shell], .wl-layer')`
      : `!!document.querySelector('.acp-shell')`);
    await hook.call({ op: 'resize', ...windowSize });
    if (foreground !== false) await session.ensureForeground();
    for (let i = 0; i < 15; i++) {
      await session.refreshEnv();
      if (Math.abs((session.envInfo.window?.width ?? 0) - windowSize.width) <= 2
        && Math.abs((session.envInfo.window?.height ?? 0) - windowSize.height) <= 2) break;
      if (i === 5) await hook.call({ op: 'resize', ...windowSize });
      await sleep(100);
    }
    await session.calibrateClock();
    await session.refreshEnv();
    return session;
  } catch (error) {
    let cleanup;
    try { await quit(); } catch (e) { cleanup = e; }
    const log = appLog().trim().split('\n').slice(-12).join('\n');
    throw new Error(`${error.message}${cleanup ? `; cleanup: ${cleanup.message}` : ''}${log ? `\n${log}` : ''}`, { cause: error });
  }
}
