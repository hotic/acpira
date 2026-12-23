import { execFileSync } from 'node:child_process';
import { expect, it } from 'vitest';

it('sends the decision request unchanged through the JavaScript SDK and propagates rejection', () => {
  const script = `
import assert from 'node:assert/strict';
import { PassThrough } from 'node:stream';
import { plugin } from './rust/crates/acpira-host/src/plugins/sdk.mjs';
const input = new PassThrough(), output = new PassThrough();
const p = plugin({ input, output, keepConsole: true });
const params = { state: 'sample', questions: { q: 'A question?' } };
let calls = 0;
output.on('data', line => { const m = JSON.parse(line); assert.equal(m.method, 'model/decide'); assert.deepEqual(m.params, params);
  input.write(JSON.stringify({ id: m.id, jsonrpc: '2.0', ...(calls++ ? { error: { code: -32000, message: 'decision: Disabled' } } : { result: { scores: { q: 0.9 } } }) }) + '\\n'); });
assert.deepEqual(await p.model.decide(params), { scores: { q: 0.9 } });
await assert.rejects(p.model.decide(params), /Disabled/); assert.equal(calls, 2);
`;
  expect(() => execFileSync(process.execPath, ['--input-type=module', '-e', script])).not.toThrow();
});

it('uses the same decision contract in the Python SDK', () => {
  const script = `
import io, runpy
sdk = runpy.run_path('rust/crates/acpira-host/src/plugins/sdk.py')
class Peer(sdk['Plugin']):
    def request(self, method, params):
        assert method == 'model/decide' and params == request
        if self.fail: raise sdk['EngineError']('decision: Disabled', -32000)
        return {'scores': {'q': 0.9}}
request = {'state': 'sample', 'questions': {'q': 'A question?'}}
p = Peer(input=io.StringIO(), output=io.StringIO()); p.fail = False
assert p.model.decide(request) == {'scores': {'q': 0.9}}
p.fail = True
try: p.model.decide(request)
except sdk['EngineError'] as e: assert e.code == -32000
else: raise AssertionError('expected RPC error')
`;
  expect(() => execFileSync('python3', ['-c', script])).not.toThrow();
});
