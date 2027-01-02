import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { VoiceWorker } from '../voice';

// A worker whose process is a shell script, so not on Windows (the Rust mirror has the same two cases)
describe.skipIf(process.platform === 'win32')('VoiceWorker', () => {
  const dirs: string[] = [];
  afterEach(() => { for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true }); });

  function scripted(script: string) {
    const dir = mkdtempSync(join(tmpdir(), 'acpira-voice-'));
    dirs.push(dir);
    const binary = join(dir, 'acpira');
    writeFileSync(binary, `#!/bin/sh\n${script}\n`);
    chmodSync(binary, 0o755);
    const got: string[] = [];
    const worker = new VoiceWorker({
      binary: () => binary, args: [], log: () => {},
      deliver: (view, msg) => { got.push(`${view ?? '*'} ${JSON.stringify(msg)}`); },
    });
    return { worker, got };
  }

  it('closes an idle process, and the next message starts another', async () => {
    const { worker, got } = scripted(`while read -r l; do echo "{\\"view\\":\\"v\\",\\"msg\\":$$}"; echo '{"idle":1}'; done; echo '{"view":"v","msg":1}'`);
    worker.send('v', { type: 'voice', op: 'info' });
    // Its input ended, so it said its last line; that is no crash
    await vi.waitFor(() => expect(got).toHaveLength(2), 10_000);
    worker.send('v', { type: 'voice', op: 'info' });
    await vi.waitFor(() => expect(got).toHaveLength(4), 10_000);
    expect(got[2]).not.toBe(got[0]);
    expect(got.join()).not.toContain('gone');
  });

  it('tells every page about a crash, and the next message starts over', async () => {
    const { worker, got } = scripted('read -r l; exit 134');
    for (const n of [1, 2]) {
      worker.send('v', { type: 'voice', op: 'info' });
      await vi.waitFor(() => expect(got).toHaveLength(n), 10_000);
    }
    expect(got).toEqual(Array(2).fill('* {"type":"voice","state":"gone"}'));
  });
});
