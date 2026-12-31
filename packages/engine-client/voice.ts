import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { createInterface } from 'node:readline';
import type { VoiceMsg, VoiceOp } from '@acpira/shared/protocol';

export interface VoiceWorkerOpts {
  // The engine binary, looked up at each start: an update may have moved it
  binary: () => string | undefined;
  // After `voice`
  args: string[];
  // A message for the page of one view, or for every page
  deliver: (view: string | undefined, msg: VoiceMsg) => void;
  log: (line: string) => void;
}

interface Running { proc: ChildProcessWithoutNullStreams; wrote: number }

// The shell's side of voice input: the page's `voice` messages go to a listening process of the shell's own, `acpira voice`,
// and its answers to the page they name (rust/crates/acpira-voice/src/worker.rs has the protocol). It is a child of the app the
// user talks into because macOS grants the microphone to that app; the first message starts it, and it goes when it has been
// idle. Mirror of rust/crates/acpira-desktop/src/voice.rs
export class VoiceWorker {
  private running?: Running;

  constructor(private opts: VoiceWorkerOpts) {}

  // A page's `voice` message as it came
  send(view: string, msg: VoiceOp) {
    this.running ??= this.start();
    if (this.running) this.write(this.running, { view, msg });
    else this.goneWithoutAWord();
  }

  // The page of `view` closed or reloads: what it was recording ends
  pageGone(view: string) {
    if (this.running) this.write(this.running, { view, gone: true });
  }

  // Its end of input is the worker's end
  dispose() {
    const r = this.running;
    this.running = undefined;
    r?.proc.stdin.end();
  }

  private write(r: Running, line: object) {
    r.wrote++;
    r.proc.stdin.write(`${JSON.stringify(line)}\n`);
  }

  private start(): Running | undefined {
    const binary = this.opts.binary();
    if (!binary) { this.opts.log('voice: the engine binary is missing'); return undefined; }
    const proc = spawn(binary, ['voice', ...this.opts.args], { stdio: 'pipe', windowsHide: true });
    const r: Running = { proc, wrote: 0 };
    proc.on('error', e => this.ended(r, String(e)));
    proc.on('exit', code => this.ended(r, `the listening process ended (${code})`));
    // A write to a process that just died; its exit says so
    proc.stdin.on('error', () => {});
    createInterface({ input: proc.stdout, crlfDelay: Infinity }).on('line', line => this.onLine(r, line));
    createInterface({ input: proc.stderr, crlfDelay: Infinity }).on('line', line => this.opts.log(line));
    return r;
  }

  private onLine(r: Running, line: string) {
    let m: { view?: string; msg?: VoiceMsg; idle?: number };
    try { m = JSON.parse(line) as typeof m; } catch { this.opts.log(`voice: unreadable answer: ${line.slice(0, 200)}`); return; }
    if (m.msg) this.opts.deliver(m.view, m.msg);
    // With a line still on its way the count differs, and the process stays for that one
    if (m.idle !== undefined && this.running === r && m.idle === r.wrote) this.dispose();
  }

  private ended(r: Running, why: string) {
    if (this.running !== r) return;
    // Not closed by us: it crashed, and a page may still be showing a recording
    this.running = undefined;
    this.opts.log(`voice: ${why}`);
    this.goneWithoutAWord();
  }

  private goneWithoutAWord() { this.opts.deliver(undefined, { type: 'voice', state: 'gone' }); }
}
