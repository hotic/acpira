// Local only: pnpm exec tsx scripts/probe/codex-persistent-host.ts [--unsupported]
// Requires codex-acp and CODEX_PATH (defaults to codex on PATH). The Rust host, ACP adapter,
// app-server, tool and rollout are real. Only the catalog and Responses SSE are fixtures.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { presentReasoning, reasoningChip } from '@acpira/shared/composerControls';
import { Host, type View } from '../lib/host';
import { builtinAgent, sidecarBin } from '../lib/sidecarBin';

const unsupported = process.argv.includes('--unsupported');
const executable = process.env.CODEX_PATH || 'codex';
process.env.ACPIRA_SIDECAR_BIN = sidecarBin({ build: true });
const adapter = builtinAgent('codex').binary!;
const root = realpathSync(mkdtempSync(join(tmpdir(), 'persistent-')));
const cwd = join(root, 'project'), home = join(root, 'store'), codex = join(root, 'codex');
for (const path of [cwd, home, codex, join(root, 'tmp')]) mkdirSync(path);
const model = 'gpt-6.3-astra';
const speedModel = 'fixture-ultrafast';
const effort = 'reasoning_effort';
// Synthetic effort order exercises the picker. Ultra is independent of the Ultrafast speed tier.
const levels = ['medium', 'high', 'max', 'ultra', 'persistent'];
const catalogModel = (slug: string, supports: boolean, budget: boolean) => ({
  slug, display_name: slug, description: 'Fixture', default_reasoning_level: 'medium',
  supported_reasoning_levels: levels.filter(e => supports || e !== 'persistent').map(effort => ({ effort, description: effort })),
  shell_type: 'unified_exec', visibility: 'list', supported_in_api: true, priority: 1,
  additional_speed_tiers: slug === speedModel ? ['fast', 'ultrafast'] : ['fast'],
  service_tiers: [
    { id: 'priority', name: 'Fast', description: 'Fast' },
    ...(slug === speedModel ? [{ id: 'ultrafast', name: 'Ultrafast', description: 'Ultrafast' }] : []),
  ],
  base_instructions: 'Local fixture', support_verbosity: false, context_window: 120000,
  truncation_policy: { mode: 'tokens', limit: 10000 }, input_modalities: ['text'], experimental_supported_tools: [],
  supports_reasoning_effort_updates: true,
  model_messages: {
    instructions_template: 'Local fixture', persistent_instructions: 'fixture-long-task',
    persistent_turn_budget: budget ? { instructions: 'fixture-budget', deadline_template: 'fixture-until {{ deadline }}', budget_seconds: 86400 } : null,
  },
});
const models = [catalogModel(model, true, true), catalogModel('no-budget', true, false), catalogModel(speedModel, false, true)];
interface RequestBody {
  model: string; reasoning?: { effort?: string }; service_tier?: string;
  input: { type: string; call_id?: string; output?: string }[];
}
const requests: RequestBody[] = [];
const versions = new Set<string>();
let hold = false;
const server = createServer(async (req, res) => {
  const url = new URL(req.url!, 'http://127.0.0.1');
  if (url.pathname === '/v1/models') {
    versions.add(url.searchParams.get('client_version') ?? '');
    res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ models, data: [{ id: model, object: 'model' }] }));
    return;
  }
  if (url.pathname !== '/v1/responses') { res.writeHead(404).end(); return; }
  let raw = '';
  for await (const chunk of req.setEncoding('utf8')) raw += chunk;
  const body: RequestBody = JSON.parse(raw);
  // Titles and next-prompt suggestions run on their own threads, sometimes on the same model.
  const main = (body.model === model || body.model === speedModel) && req.headers['session-id'] === req.headers['thread-id'];
  if (main) requests.push(body);
  const id = `resp_${requests.length}`;
  const item = main && requests.length === 1
    ? { type: 'function_call', id: 'fc_1', name: 'exec_command', arguments: JSON.stringify({ cmd: 'printf acpira-tool-ok' }), call_id: 'call_1' }
    : { type: 'message', id: `msg_${requests.length}`, role: 'assistant', content: [{ type: 'output_text', text: main ? 'fixture-done' : '{"title":"Test"}' }] };
  const event = (type: string, data: object) => `data: ${JSON.stringify({ type, ...data })}\n\n`;
  res.writeHead(200, { 'Content-Type': 'text/event-stream' });
  res.write(event('response.created', { response: { id } }));
  if (main && hold) return;
  res.end(event('response.output_item.done', { item }) + event('response.completed', { response: { id, status: 'completed', output: [item] } }));
});

const option = (v: View, id: string) => v.active()!.controls.options.find(c => c.id === id)!;
const lastStop = (v: View) => { const t = v.active()?.turns.at(-1); return t?.role === 'agent' ? t.stop : undefined; };
async function pick(v: View, configId: string, value: string) {
  await v.handle({ type: 'setConfig', configId, value });
  await v.until(() => option(v, configId)?.value === value, 8000, `${configId}=${value}`);
}
async function ready(v: View) {
  await v.until(() => ['ready', 'error', 'auth_required', 'readonly'].includes(v.active()?.status ?? ''), 20000, 'session start');
  assert.equal(v.active()?.status, 'ready', v.active()?.error);
}
function deadline(body: RequestBody) {
  assert.equal(body.reasoning?.effort, 'disabled');
  const text = JSON.stringify(body.input);
  assert.match(text, /fixture-long-task/);
  assert.match(text, /fixture-budget/);
  const until = text.match(/fixture-until ([\d-]+ [\d:]+ UTC)/)?.[1];
  assert.ok(until && Math.abs(Date.parse(until) - Date.now() - 86400000) < 60000, `bad deadline ${until}`);
  return until;
}

let host: Host | undefined;
try {
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  assert.ok(address && typeof address !== 'string');
  const url = `http://127.0.0.1:${address.port}/v1`;
  writeFileSync(join(codex, 'config.toml'), `model = "${model}"
model_provider = "fixture"
cli_auth_credentials_store = "file"
[model_providers.fixture]
name = "Fixture"
base_url = "${url}"
model_catalog_url = "${url}/models"
env_key = "FIXTURE_KEY"
wire_api = "responses"
[projects.${JSON.stringify(cwd)}]
trust_level = "trusted"
`);
  const env = { HOME: root, CODEX_HOME: codex, CODEX_PATH: executable, TMPDIR: join(root, 'tmp'), APP_SERVER_LOGS: root,
    PATH: process.env.PATH!, FIXTURE_KEY: 'local', NO_PROXY: '127.0.0.1' };
  const version = execFileSync(executable, ['--version'], { env, cwd, encoding: 'utf8' }).trim().split(' ').at(-1)!;
  // Record only config requests. Keep real credentials and provider overrides out of the child environment.
  const tap = join(root, 'tap.cjs');
  const trace = join(root, 'picks.jsonl');
  writeFileSync(tap, `const child = require('node:child_process').spawn(${JSON.stringify(adapter)}, [], { env: ${JSON.stringify(env)}, stdio: ['pipe', 'inherit', 'inherit'] });
require('node:readline').createInterface({input:process.stdin}).on('line', line => {
  const {method, params} = JSON.parse(line);
  if (method === 'session/set_config_option') require('node:fs').appendFileSync(${JSON.stringify(trace)}, JSON.stringify(params)+'\\n');
  child.stdin.write(line+'\\n');
}).on('close', () => child.stdin.end());
child.on('exit', code => process.exit(code));
`);
  const start = () => Host.start({ cwd, home, env: { ...env, ACPIRA_CATALOG_REFRESH: '0' }, defaultAgent: 'codex',
    agents: { codex: { name: 'Codex', command: process.execPath, args: [tap], env } } });
  host = await start();
  let v = await host.view();
  await v.newSession('codex');
  await ready(v);
  assert.deepEqual([...versions], [version]);
  const offered = () => presentReasoning(option(v, effort)).efforts.map(o => o.id);
  assert.deepEqual(offered(), unsupported ? ['medium', 'high', 'max', 'ultra'] : ['medium', 'high', 'max', 'persistent', 'ultra']);
  console.log(`Local fixture, Codex ${version}: ${offered().join(', ')}`);
  assert.ok(option(v, 'fast-mode'));
  assert.equal(option(v, 'ultrafast-mode'), undefined);
  for (const slug of ['no-budget', speedModel, model]) {
    await pick(v, 'model', slug);
    await v.until(() => !!option(v, effort), 8000, `${slug} options`);
    assert.equal(offered().includes('persistent'), slug === model && !unsupported);
    assert.equal(!!option(v, 'ultrafast-mode'), slug === speedModel, `${slug} speed options`);
  }
  if (unsupported) {
    await v.handle({ type: 'setConfig', configId: effort, value: 'persistent' });
    await v.handle({ type: 'send', text: 'stale pick' }, 10000);
    assert.equal(lastStop(v), 'error');
    assert.equal(requests.length, 0);
    assert.doesNotMatch(readFileSync(trace, 'utf8'), /persistent/);
    console.log('PASS unsupported runtime blocks stale pick before inference');
  } else {
    const id = v.active()!.id;
    await pick(v, effort, 'persistent');
    assert.equal(reasoningChip(option(v, effort)), 'Persistent');
    await v.handle({ type: 'send', text: 'local tool fixture' }, 30000);
    assert.equal(lastStop(v), 'end_turn');
    const sid = v.sessions().find(s => s.id === id)?.acpSessionId;
    assert.ok(sid);
    const picks = readFileSync(trace, 'utf8').trim().split('\n').map(line => JSON.parse(line));
    const selected = { sessionId: sid, configId: effort, value: 'persistent' };
    assert.deepEqual(picks.find(p => p.value === 'persistent'), selected);
    assert.equal(requests.length, 2);
    const until = deadline(requests[0]!);
    assert.equal(deadline(requests[1]!), until);
    const output = requests[1]!.input.find(i => i.type === 'function_call_output' && i.call_id === 'call_1');
    assert.match(output?.output ?? '', /Process exited with code 0[\s\S]*acpira-tool-ok/);
    console.log('PASS session/set_config_option', selected, '→ disabled × 2, tool output, deadline', until);
    await host.dispose();
    host = await start();
    v = await host.view();
    await v.selectSession(id);
    await ready(v);
    assert.equal(v.sessions().find(s => s.id === id)?.acpSessionId, sid);
    assert.equal(option(v, effort).value, 'persistent');
    hold = true;
    const pending = v.handle({ type: 'send', text: 'local interrupt fixture' }, 20000);
    for (let i = 0; i < 200 && requests.length < 3; i++) await delay(50);
    assert.equal(requests.length, 3);
    deadline(requests[2]!);
    await v.handle({ type: 'stop', sessionId: id });
    await pending;
    assert.equal(lastStop(v), 'cancelled');
    hold = false;
    await pick(v, effort, 'high');
    await pick(v, 'fast-mode', 'true');
    await v.handle({ type: 'send', text: 'local ordinary fixture' }, 20000);
    assert.equal(lastStop(v), 'end_turn');
    assert.equal(requests.length, 4);
    assert.equal(requests[3]!.reasoning?.effort, 'high');
    assert.equal(requests[3]!.service_tier, 'priority');
    const wire = readFileSync(join(root, 'app-server.log'), 'utf8').split('\n').flatMap(line => {
      const packet = line.split('[IN] ')[1];
      return packet ? [JSON.parse(packet)] : [];
    });
    assert.ok(wire.some(r => r.method === 'thread/resume' && r.params.threadId === sid));
    assert.ok(wire.some(r => r.method === 'turn/interrupt' && r.params.threadId === sid));
    const turns = wire.filter(r => r.method === 'turn/start' && r.params.threadId === sid).map(r => r.params);
    assert.deepEqual(turns.map(p => [p.model, p.effort]), [[model, 'persistent'], [model, 'persistent'], [model, 'high']]);
    console.log('PASS turn/start efforts', turns.map(p => p.effort), 'same thread resumed, interrupted, high + priority');

    // A saved selection is not a capability: remove the budget and force a cold catalog on the next process.
    await pick(v, effort, 'persistent');
    assert.equal(option(v, 'ultrafast-mode'), undefined);
    await v.handle({ type: 'send', text: 'save persistent' }, 20000);
    deadline(requests[4]!);
    assert.equal(requests[4]!.service_tier, 'priority');
    console.log('PASS Astra fixture: Persistent + Fast, no Ultrafast');
    await host.dispose();
    models[0] = catalogModel(model, true, false);
    rmSync(join(codex, 'models_cache.json'), { force: true });
    host = await start();
    v = await host.view();
    await v.selectSession(id);
    await ready(v);
    assert.equal(offered().includes('persistent'), false);
    await v.handle({ type: 'send', text: 'stale restore' }, 10000);
    assert.equal(lastStop(v), 'error');
    assert.equal(requests.length, 5);
    await pick(v, effort, 'max');
    await v.handle({ type: 'send', text: 'explicit max' }, 20000);
    assert.equal(requests[5]?.reasoning?.effort, 'max');
    console.log('PASS removed budget blocks restore until an explicit pick');
    assert.ok(requests.every(r => r.model === model && r.service_tier !== 'ultrafast'));

    await pick(v, 'model', speedModel);
    await pick(v, 'ultrafast-mode', 'true');
    await v.handle({ type: 'send', text: 'local speed fixture' }, 20000);
    assert.equal(requests[6]?.model, speedModel);
    assert.equal(requests[6]?.service_tier, 'ultrafast');
    console.log('PASS separate synthetic model: Ultrafast');
  }
} catch (e) {
  console.error(host?.logs.slice(-12));
  throw e;
} finally {
  await host?.dispose();
  server.close();
  server.closeAllConnections();
  rmSync(root, { recursive: true, force: true, maxRetries: 3 });
}
