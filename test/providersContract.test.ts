import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, type IncomingHttpHeaders } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { FAST_MODEL_OFF, newModel, type Provider } from '@acpira/shared/providers';
import { Shell } from './sidecarShell';

// The built-in agent's model sources against the Rust sidecar: the page edits providers.json through actions, the key
// lands in secrets.json and never comes back, and the agent itself (spawned by a fresh controls probe, no prompt sent)
// offers the saved models

describe('providers contract', () => {
  const shells: Shell[] = [];
  const dirs: string[] = [];
  afterEach(async () => {
    for (const s of shells.splice(0)) await s.kill();
    for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });

  it('saves a source with its key apart, lists it to the agent and deletes both', async () => {
    const temp = (p: string) => { const d = mkdtempSync(join(tmpdir(), p)); dirs.push(d); return d; };
    const data = temp('acpira-providers-data-');
    const s = new Shell(data, temp('acpira-providers-ws-'));
    shells.push(s);
    await s.hello({ client: { name: 'contract', version: '0', capabilities: [] } });
    await s.open('V');

    s.view('V', { type: 'providers' });
    const empty = await s.hostMsg('V', 'providers');
    expect(empty.view.providers).toEqual([]);

    const draft: Provider = { id: '', name: 'Deep Seek', preset: 'custom', format: 'openai-chat', baseUrl: 'https://api.deepseek.com/v1/', fullUrl: false, enabled: true, models: [newModel('deepseek-chat')] };
    s.view('V', { type: 'providerAction', action: { kind: 'save', provider: draft, key: 'sk-contract' } });
    const saved = await s.hostMsg('V', 'providers', m => m.view.providers.length === 1);
    expect(saved.error).toBeUndefined();
    expect(saved.view.providers[0]).toMatchObject({ id: 'deep-seek', baseUrl: 'https://api.deepseek.com/v1', hasKey: true });
    expect(JSON.stringify(saved)).not.toContain('sk-contract');
    expect(readFileSync(join(data, 'providers.json'), 'utf8')).not.toContain('sk-contract');
    expect(JSON.parse(readFileSync(join(data, 'secrets.json'), 'utf8'))['acpira.provider.deep-seek']).toBe('sk-contract');

    // Saving publishes the picker controls without a separate redetection request from the page.
    const controls = await s.hostMsg('V', 'controls', m => m.agent === 'acpira' && m.controls.some(c => c.id === 'model' && c.value === 'deep-seek/deepseek-chat'));
    const model = controls.controls.find(c => c.id === 'model');
    expect(model?.value).toBe('deep-seek/deepseek-chat');
    expect(model?.options.map(o => o.id)).toEqual(['deep-seek/deepseek-chat']);

    // A refused edit keeps the view and says why
    s.view('V', { type: 'providerAction', action: { kind: 'save', provider: { ...draft, baseUrl: 'api.test' } } });
    expect((await s.hostMsg('V', 'providers', m => !!m.error)).error).toContain('http');

    // The fast model takes only a usable pick or off, lands in the file as `fastModel`, and an absent pick is automatic:
    // the only keyed model here
    expect(saved.view.fastModel).toBeUndefined();
    expect(saved.view.fastModelAuto).toBe('deep-seek/deepseek-chat');
    s.view('V', { type: 'providerAction', action: { kind: 'fastModel', pick: 'deep-seek/gone' } });
    expect((await s.hostMsg('V', 'providers', m => !!m.error?.includes('gone'))).view.fastModel).toBeUndefined();
    s.view('V', { type: 'providerAction', action: { kind: 'fastModel', pick: 'deep-seek/deepseek-chat' } });
    await s.hostMsg('V', 'providers', m => m.view.fastModel === 'deep-seek/deepseek-chat');
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8')).fastModel).toBe('deep-seek/deepseek-chat');
    // Only a reply that arrives after the unset counts: earlier views have no fastModel either
    const earlier = new Set(s.hostMsgs('V'));
    s.view('V', { type: 'providerAction', action: { kind: 'fastModel' } });
    await s.hostMsg('V', 'providers', m => !earlier.has(m) && m.view.fastModel === undefined && !m.error);
    s.view('V', { type: 'providerAction', action: { kind: 'fastModel', pick: FAST_MODEL_OFF } });
    await s.hostMsg('V', 'providers', m => m.view.fastModel === FAST_MODEL_OFF);
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8')).fastModel).toBe(FAST_MODEL_OFF);

    // Web search: Jina with a key stores the key in the vault (never in the view), and back to default keeps it
    s.view('V', { type: 'providerAction', action: { kind: 'webSearch', backend: 'jina', key: 'jina-contract' } });
    const jina = await s.hostMsg('V', 'providers', m => m.view.webSearch === 'jina');
    expect(jina.view.webKeys).toEqual(['jina']);
    expect(JSON.stringify(jina)).not.toContain('jina-contract');
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8')).webSearch).toBe('jina');
    expect(JSON.parse(readFileSync(join(data, 'secrets.json'), 'utf8'))['acpira.web.jina']).toBe('jina-contract');
    const beforeDefault = new Set(s.hostMsgs('V'));
    s.view('V', { type: 'providerAction', action: { kind: 'webSearch', backend: 'default' } });
    const back = await s.hostMsg('V', 'providers', m => !beforeDefault.has(m) && m.view.webSearch === undefined && !m.error);
    expect(back.view.webKeys).toEqual(['jina']);
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8'))).not.toHaveProperty('webSearch');
    // DeepSeek through a model source lands as `webSearchVia`; an empty via goes back to DeepSeek's own API
    s.view('V', { type: 'providerAction', action: { kind: 'webSearch', backend: 'deepseek', via: 'deep-seek' } });
    const via = await s.hostMsg('V', 'providers', m => m.view.webSearch === 'deepseek' && m.view.webSearchVia === 'deep-seek');
    expect(via.error).toBeUndefined();
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8'))).toMatchObject({ webSearch: 'deepseek', webSearchVia: 'deep-seek' });
    s.view('V', { type: 'providerAction', action: { kind: 'webSearch', backend: 'deepseek', via: '' } });
    await s.hostMsg('V', 'providers', m => m.view.webSearch === 'deepseek' && m.view.webSearchVia === undefined && !m.error);
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8'))).not.toHaveProperty('webSearchVia');

    // Compaction: chunk is written, the default summary leaves no entry
    s.view('V', { type: 'providerAction', action: { kind: 'compaction', strategy: 'chunk' } });
    await s.hostMsg('V', 'providers', m => m.view.compaction === 'chunk');
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8')).compaction).toBe('chunk');
    const beforeSummary = new Set(s.hostMsgs('V'));
    s.view('V', { type: 'providerAction', action: { kind: 'compaction', strategy: 'summary' } });
    await s.hostMsg('V', 'providers', m => !beforeSummary.has(m) && m.view.compaction === undefined && !m.error);
    expect(JSON.parse(readFileSync(join(data, 'providers.json'), 'utf8'))).not.toHaveProperty('compaction');

    s.view('V', { type: 'providerAction', action: { kind: 'delete', id: 'deep-seek' } });
    // hostMsg scans everything received so far: the first, empty view must not stand in for the delete's reply
    await s.hostMsg('V', 'providers', m => m !== empty && m.view.providers.length === 0 && !m.error);
    expect(JSON.parse(readFileSync(join(data, 'secrets.json'), 'utf8'))).not.toHaveProperty(['acpira.provider.deep-seek']);
  });

  it('updates other views when a pinned model or its source is switched off and back on', async () => {
    const data = mkdtempSync(join(tmpdir(), 'acpira-persona-model-'));
    dirs.push(data);
    const persona = { name: 'Reviewer', agent: 'acpira', model: 'local/one', enabled: true };
    writeFileSync(join(data, 'subagents.json'), JSON.stringify([persona]));
    const s = new Shell(data, data);
    shells.push(s);
    await s.hello();
    await s.open('settings');
    await s.open('chat');
    const save = async (source: boolean, model: boolean) => {
      const provider: Provider = { id: 'local', name: 'Local', preset: 'custom', format: 'openai-chat',
        baseUrl: 'https://example.com/v1', fullUrl: false, enabled: source,
        models: [{ ...newModel('one'), enabled: model }, newModel('two')] };
      const before = new Set(s.hostMsgs('chat'));
      s.view('settings', { type: 'providerAction', action: { kind: 'save', provider } });
      const { settings } = await s.hostMsg('chat', 'settings', m => !before.has(m));
      expect(settings.subagents[0]).toMatchObject(persona);
      expect(settings.unavailableSubagents ?? []).toEqual(source && model ? [] : ['reviewer']);
    };
    await save(true, true);
    await save(false, true);
    await save(true, false);
    await save(true, true);
    expect(JSON.parse(readFileSync(join(data, 'subagents.json'), 'utf8'))).toEqual([persona]);
  });

  it('offers keyless sources despite legacy hiding and keeps both settings views consistent', async () => {
    const temp = (p: string) => { const d = mkdtempSync(join(tmpdir(), p)); dirs.push(d); return d; };
    const data = temp('acpira-providers-data-');
    const hidden = { acpira: { model: ['["colab","Qwen3.8-Flash-Next"]'], effort: ['Low'] }, codex: { model: ['GPT'] } };
    writeFileSync(join(data, 'settings.json'), JSON.stringify({ hiddenOptions: hidden }));
    const s = new Shell(data, temp('acpira-providers-ws-'));
    shells.push(s);
    const server = createServer((_req, res) => {
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ data: [{ id: 'Qwen3.8-Flash-Next' }] }));
    });
    await new Promise<void>(r => server.listen(0, '127.0.0.1', r));
    try {
      await s.hello({ client: { name: 'contract', version: '0', capabilities: [] } });
      const init = await s.open('V');
      const expected = { acpira: { effort: ['Low'] }, codex: { model: ['GPT'] } };
      expect(init.state.hidden).toEqual(expected);
      expect(init.state.settings.hiddenOptions).toEqual(expected);

      const provider: Provider = { id: 'colab', name: 'colab', preset: 'custom', format: 'openai-chat',
        baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`, fullUrl: false, enabled: true,
        models: [newModel('Qwen3.8-Flash-Next')] };
      s.view('V', { type: 'providerAction', action: { kind: 'save', provider } });
      expect((await s.hostMsg('V', 'providers', m => m.view.providers.length === 1)).view.providers[0]).toMatchObject({ enabled: true, hasKey: false });
      s.view('V', { type: 'providerProbe', id: 'keyless', probe: { kind: 'check', provider } });
      expect((await s.hostMsg('V', 'providerProbed', m => m.id === 'keyless')).outcome).toEqual({ kind: 'check', count: 1 });
      s.view('V', { type: 'controls', agent: 'acpira', fresh: true });
      const controls = await s.hostMsg('V', 'controls', m => m.agent === 'acpira');
      expect(controls.controls.find(c => c.id === 'model')?.options.map(o => o.id)).toEqual(['colab/Qwen3.8-Flash-Next']);

      // A stale page posting the old map cannot revive the second model-visibility switch.
      const before = new Set(s.hostMsgs('V'));
      s.view('V', { type: 'setSetting', key: 'hiddenOptions', value: hidden });
      expect((await s.hostMsg('V', 'hidden', m => !before.has(m))).hidden).toEqual(expected);
      expect((await s.hostMsg('V', 'settings', m => !before.has(m))).settings.hiddenOptions).toEqual(expected);
    } finally {
      server.close();
    }
  });

  it('carries the families, and answers a model fetch with the stored key', async () => {
    const temp = (p: string) => { const d = mkdtempSync(join(tmpdir(), p)); dirs.push(d); return d; };
    const data = temp('acpira-providers-data-');
    const s = new Shell(data, temp('acpira-providers-ws-'));
    shells.push(s);
    // A stand-in model list: ids only, so everything past the id comes from the catalogue or the defaults
    const seen: IncomingHttpHeaders[] = [];
    const server = createServer((req, res) => {
      seen.push(req.headers);
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ object: 'list', data: [{ id: 'deepseek-v4-flash' }, { id: 'text-embedding-v4' }, { id: 'my-finetune' }] }));
    });
    await new Promise<void>(r => server.listen(0, '127.0.0.1', r));
    try {
      const port = (server.address() as AddressInfo).port;
      await s.hello({ client: { name: 'contract', version: '0', capabilities: [] } });
      await s.open('V');
      const draft: Provider = { id: '', name: 'Stub', preset: 'custom', format: 'openai-chat', baseUrl: `http://127.0.0.1:${port}/v1`, fullUrl: false, enabled: true, models: [] };
      s.view('V', { type: 'providerAction', action: { kind: 'save', provider: draft, key: 'sk-stored' } });
      const view = (await s.hostMsg('V', 'providers', m => m.view.providers.length === 1)).view;
      expect(view.families[0]).toBe('generic');

      s.view('V', { type: 'providerProbe', id: 'fetch-1', probe: { kind: 'models', provider: view.providers[0]! } });
      const got = await s.hostMsg('V', 'providerProbed', m => m.id === 'fetch-1');
      expect(got.outcome.kind).toBe('models');
      const models = got.outcome.kind === 'models' ? got.outcome.models : [];
      expect(models.map(m => m.id)).toEqual(['deepseek-v4-flash', 'my-finetune']);
      expect(models[0]!.estimated).toEqual(expect.arrayContaining(['context', 'output']));
      expect(models[1]).toMatchObject({ context: 128000, estimated: ['context', 'input'] });
      expect(seen[0]!.authorization).toBe('Bearer sk-stored');

      // A key typed into the form wins over the stored one; a closed port is a failed outcome, not a dropped reply
      s.view('V', { type: 'providerProbe', id: 'check-1', probe: { kind: 'check', provider: view.providers[0]!, key: 'sk-typed' } });
      expect((await s.hostMsg('V', 'providerProbed', m => m.id === 'check-1')).outcome).toEqual({ kind: 'check', count: 3 });
      expect(seen[1]!.authorization).toBe('Bearer sk-typed');
      s.view('V', { type: 'providerProbe', id: 'check-2', probe: { kind: 'check', provider: { ...draft, baseUrl: 'http://127.0.0.1:9/v1' } } });
      expect((await s.hostMsg('V', 'providerProbed', m => m.id === 'check-2')).outcome.kind).toBe('failed');
    } finally {
      server.close();
    }
  });
});
