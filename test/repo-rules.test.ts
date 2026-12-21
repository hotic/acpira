import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, realpathSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, posix } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { PLUGIN_UI_SLOTS } from '@acpira/shared/plugins';
import { SETTING_KEYS, SHELL_SETTING_KEYS } from '@acpira/shared/settings';
import { SIDECAR_PROTOCOL_MIN, SIDECAR_PROTOCOL_VERSION } from '@acpira/shared/sidecar';

// Repository rules a grep can settle, kept here instead of in prose: each case names the rule and why it exists, so a
// failure reads like the sentence a contributor guide would have carried. Layering and cycles: architecture-layers;
// file length: file-size; the docs' own rules: docs-rules

const ROOT = fileURLToPath(new URL('..', import.meta.url));
const TRACKED = execFileSync('git', ['ls-files', '-z', '--cached', '--others', '--exclude-standard'], { cwd: ROOT, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 })
  .split('\0')
  // New files count before they are staged; a file deleted but not yet staged is still listed and counts as gone
  .filter(f => f !== '' && existsSync(join(ROOT, f)));

const read = (file: string) => readFileSync(join(ROOT, file), 'utf8');
const isTest = (file: string) => /(^|\/)(test|tests|Tests|__tests__)\/|\.test\.\w+$/.test(file);
// Translation dictionaries, vendored bundles and eval task fixtures are not hand-written source
const GENERATED = [/\/i18n\/[a-z]{2}(-[A-Z]{2})?\.ts$/, /\.min\.js$/, /\/Resources\/web\//, /^scripts\/eval\/tasks\//];
const sources = (dir: string, ext: RegExp) => TRACKED.filter(f => f.startsWith(dir) && ext.test(f) && !GENERATED.some(re => re.test(f)));
const isCommentLine = (line: string) => /^\s*(\/\/|\/\*|\*)/.test(line);

// `file:line: text` for every line of `files` that `pick` takes
function hits(files: string[], pick: (line: string, file: string) => boolean): string[] {
  const out: string[] = [];
  for (const file of files) {
    read(file).split('\n').forEach((line, i) => {
      if (pick(line, file)) out.push(`${file}:${i + 1}: ${line.trim().slice(0, 160)}`);
    });
  }
  return out;
}

// The string items of a Rust `pub const NAME: … = [ … ];`
function rustStrings(file: string, name: string): string[] {
  const body = new RegExp(`pub const ${name}: [^=]+=\\s*&?\\[([\\s\\S]*?)\\];`).exec(read(file))?.[1];
  if (body === undefined) throw new Error(`${name} is no longer a string list in ${file}`);
  return [...body.matchAll(/"([^"]*)"/g)].map(m => m[1] ?? '');
}

function rustNumber(file: string, pattern: RegExp): number {
  const found = pattern.exec(read(file))?.[1];
  if (found === undefined) throw new Error(`${pattern} no longer matches ${file}`);
  return Number(found);
}

describe('import boundaries', () => {
  it('only the VS Code shell entry files import `vscode`', () => {
    const importers = TRACKED.filter(f => /\.(ts|tsx|mts|mjs)$/.test(f) && /(?:from\s+|require\(|import\()\s*['"]vscode['"]/.test(read(f)));
    // packages/ui and packages/engine-client run outside VS Code too (desktop app, IntelliJ, browser harness)
    expect(importers.sort()).toEqual(['apps/vscode/src/bridge.ts', 'apps/vscode/src/extension.ts', 'apps/vscode/src/files.ts', 'apps/vscode/src/vscodePlatform.ts']);
  });

  it('a package reaches another by name, never by a relative path out of its own folder', () => {
    const escapes: string[] = [];
    // Suites sit beside the code and may reach fixtures; the rule is about what a package ships
    for (const file of sources('packages/', /\.(ts|tsx)$/).filter(f => !isTest(f))) {
      const home = file.split('/').slice(0, 2).join('/');
      for (const [, spec] of read(file).matchAll(/(?:from\s+|import\()\s*['"](\.[^'"]+)['"]/g)) {
        const target = posix.normalize(posix.join(posix.dirname(file), spec ?? ''));
        if (!target.startsWith(`${home}/`)) escapes.push(`${file} -> ${spec}`);
      }
    }
    expect(escapes, 'import through the package name (@acpira/shared/x) instead').toEqual([]);
  });
});

describe('typescript projects', () => {
  it('the root tsconfig.json holds references only, one per tracked project', () => {
    const root = JSON.parse(read('tsconfig.json')) as { files?: string[]; references?: { path: string }[] };
    expect(Object.keys(root).sort()).toEqual(['files', 'references']);
    expect(root.files).toEqual([]);
    const projects = TRACKED.filter(f => /\/tsconfig\.json$/.test(f)).map(f => dirname(f)).sort();
    // `pnpm typecheck` runs what the root references: a directory missing here is never typechecked
    expect((root.references ?? []).map(r => r.path.replace(/^\.\//, '')).sort()).toEqual(projects);
  });
});

describe('engine', () => {
  // Sidecar stdout carries envelopes only (ndjson, one per line): a stray print corrupts the stream for every shell.
  // The files below are one-shot subcommands whose answer is their stdout; logs and diagnostics use eprintln!
  const STDOUT_FILES: Record<string, string> = {
    'rust/crates/acpira-desktop/src/bin/acpira-update-pack.rs': 'packaging tool',
    'rust/crates/acpira-gateway/src/cli.rs': 'gateway subcommands',
    'rust/crates/acpira-host/src/accounts/quota_cli.rs': '`acpira quota`',
    'rust/crates/acpira-host/src/agents_cli.rs': '`acpira agents`',
    'rust/crates/acpira-host/src/cli.rs': 'one-shot subcommands',
    'rust/crates/acpira-host/src/handoff.rs': '`acpira handoff-pack`',
    'rust/crates/acpira-host/src/machine_engine/ensure.rs': '`acpira engine` prints the socket',
    'rust/crates/acpira-host/src/plugins/cli.rs': '`acpira plugin`',
  };

  it('only one-shot subcommands print to stdout', () => {
    const printing = sources('rust/crates/', /\.rs$/)
      .filter(f => !isTest(f) && !f.endsWith('/build.rs'))
      .filter(f => /^\s*(println!|print!\()/m.test(read(f)));
    expect(printing.sort(), 'log with eprintln!; a new subcommand that answers on stdout is listed in STDOUT_FILES').toEqual(Object.keys(STDOUT_FILES).sort());
  });

  it('the engine gives up on its agents before a shell gives up on the engine', () => {
    const dispose = rustNumber('rust/crates/acpira-host/src/session_manager.rs', /const DISPOSE_GRACE: Duration = Duration::from_millis\((\d+)\)/);
    const shell = rustNumber('packages/engine-client/SidecarClient.ts', /private async stop\([^)]*graceMs = (\d+)\)/);
    // Otherwise the shell kills the engine while it still waits for agents, and they outlive both
    expect(dispose).toBeLessThan(shell);
  });

  it('every workflow builds with one Rust toolchain', () => {
    const versions = new Set<string>();
    for (const file of TRACKED.filter(f => /^\.github\/workflows\/.*\.ya?ml$/.test(f))) {
      for (const [, version] of read(file).matchAll(/^\s*toolchain:\s*['"]?([\w.-]+)/gm)) versions.add(version ?? '');
    }
    expect([...versions]).toHaveLength(1);
  });
});

describe('contracts mirrored in Rust and TypeScript', () => {
  const settings = 'rust/crates/acpira-shared/src/settings.rs';
  const sidecar = 'rust/crates/acpira-shared/src/sidecar.rs';

  it('setting keys', () => {
    expect(rustStrings(settings, 'SETTING_KEYS')).toEqual(SETTING_KEYS);
    expect(rustStrings(settings, 'SHELL_SETTING_KEYS')).toEqual([...SHELL_SETTING_KEYS]);
  });

  it('sidecar protocol versions', () => {
    expect(rustNumber(sidecar, /pub const SIDECAR_PROTOCOL_VERSION: i64 = (\d+);/)).toBe(SIDECAR_PROTOCOL_VERSION);
    expect(rustNumber(sidecar, /pub const SIDECAR_PROTOCOL_MIN: i64 = (\d+);/)).toBe(SIDECAR_PROTOCOL_MIN);
    expect(rustNumber('apps/harmony/entry/src/main/ets/wire/Wire.ets', /export const SIDECAR_PROTOCOL_VERSION:\s*number\s*=\s*(\d+);/)).toBe(
      SIDECAR_PROTOCOL_VERSION,
    );
  });

  it('plugin interface slots', () => {
    expect(rustStrings('rust/crates/acpira-shared/src/plugins.rs', 'UI_SLOTS')).toEqual([...PLUGIN_UI_SLOTS]);
  });

  it('acpira.context.set / add are contributed and hidden from the palette', () => {
    const manifest = JSON.parse(read('apps/vscode/package.json')) as {
      contributes: { commands: { command: string }[]; menus: { commandPalette: { command: string; when?: string }[] } };
    };
    // Only a contributed command activates the extension when another extension calls it (docs/context-api.md)
    for (const command of ['acpira.context.set', 'acpira.context.add']) {
      expect(manifest.contributes.commands.map(c => c.command)).toContain(command);
      expect(manifest.contributes.menus.commandPalette).toContainEqual({ command, when: 'false' });
    }
  });
});

describe('webview', () => {
  const ui = sources('packages/ui/', /\.(ts|tsx)$/).filter(f => !isTest(f));
  const css = sources('packages/ui/', /\.css$/);

  // Every stream chunk pushes a session view; these keep an unchanged turn from rendering again (docs/dev/webview.md)
  it.each([
    ['packages/ui/chat/Turns.tsx', 'AgentMessage'],
    ['packages/ui/chat/ToolCall.tsx', 'ToolCall'],
    ['packages/ui/chat/ToolGroup.tsx', 'ToolGroup'],
    ['packages/ui/chat/Thought.tsx', 'Thought'],
    ['packages/ui/chat/Plan.tsx', 'Plan'],
    ['packages/ui/chat/HistoryMessage.tsx', 'HistoryMessage'],
    ['packages/ui/markdown/Prose.tsx', 'Prose'],
  ])('%s keeps %s memoized', (file, name) => {
    expect(read(file)).toMatch(new RegExp(`export const ${name} = memo\\(`));
  });

  it('imports the en-only i18n entry', () => {
    // @acpira/shared/i18n bundles every locale into the page's entry chunk
    expect(hits(ui, line => /from '@acpira\/shared\/i18n'/.test(line)), "import '@acpira/shared/i18n/core'").toEqual([]);
  });

  it('never remounts on a language change', () => {
    // It replays every entrance, closes open menus and resets scroll; components read useLocale() instead
    expect(hits(ui, line => !isCommentLine(line) && /key=\{locale\}/.test(line))).toEqual([]);
  });

  it('sets scrollbar-color / scrollbar-width nowhere but the shell reset', () => {
    // Chromium ignores every ::-webkit-scrollbar rule on an element whose scrollbar-color is not auto
    const set = hits(css, line => /scrollbar-(color|width)\s*:/.test(line)).map(h => h.replace(/:\d+:/, ':'));
    expect(set).toEqual(['packages/ui/styles/base.css: .acp-shell { scrollbar-color: auto; }']);
  });

  it('has no size container', () => {
    // WebKit: a `container-type: size` thread collapses the sticky prompt cap
    expect(hits(css, line => /container-type:\s*size/.test(line))).toEqual([]);
  });

  it('uses minmax(0, …fr) for vertical grid folds', () => {
    // WebKit skips re-measuring a bare 1fr row track on inline-width resizes when its clip carries min-height: 0, clipping wrapped text
    expect(hits([...ui, ...css], line => !isCommentLine(line) && (
      /grid-rows-\[\d*\.?\d+fr\]/.test(line)
      || /grid-template-rows:\s*\d*\.?\d+fr\b/.test(line)
      || /gridTemplateRows:\s*['"]\d*\.?\d+fr['"]/.test(line)
    ))).toEqual([]);
  });

  it('pairs animate-spin with live-spin', () => {
    // .live-spin steps the rotation (cheap on high-refresh WebView2) and is the one spinner that survives motion: none
    expect(hits(ui, line => /\banimate-spin\b/.test(line) && !/\blive-spin\b/.test(line))).toEqual([]);
  });

  it('gives a blockList no overflow-hidden', () => {
    // tailwind-merge would drop the list's own overflow-y-auto
    expect(hits(ui, line => /\bblockList\b/.test(line) && /overflow-hidden/.test(line))).toEqual([]);
  });

  it('plugin drags do not read dataTransfer.types', () => {
    // WKWebView hides the types during a drag: held rows go through plugins/heldSession.ts
    expect(hits(ui.filter(f => f.startsWith('packages/ui/plugins/')), line => /dataTransfer\.types/.test(line))).toEqual([]);
  });

  it('skins derive from their seeds, not from the editor theme', () => {
    expect(hits(['packages/ui/styles/skin.css'], line => /--vscode-/.test(line))).toEqual([]);
  });

  // Sizes, type scale, spacing and radii come from token classes (h-ctl, px-pad, gap-gap, rounded-md, …). The files below
  // predate the rule; the count only goes down, and a file that reaches zero leaves the list
  const ARBITRARY_LENGTHS: Record<string, number> = {
    'packages/ui/chat/Plan.tsx': 2,
    'packages/ui/usage/UsagePage.tsx': 1,
  };

  it('components add no arbitrary lengths', () => {
    const counts: Record<string, number> = {};
    for (const file of ui.filter(f => f.endsWith('.tsx'))) {
      const n = read(file).match(/[\w:-]-\[-?\d[\d.]*(?:px|rem|em)\]/g)?.length ?? 0;
      if (n > 0) counts[file] = n;
    }
    expect(counts, 'use a token class; after removing one, lower the count in ARBITRARY_LENGTHS').toEqual(ARBITRARY_LENGTHS);
  });
});

describe('Windows', () => {
  it('links shared config without cmd /c mklink', () => {
    // mklink writes to the sidecar's stdout
    expect(hits(sources('rust/', /\.rs$/), line => /\bmklink\b/.test(line))).toEqual([]);
  });

  it('computer use never calls SetFocus', () => {
    // It brings a background app to the front
    expect(hits(sources('rust/crates/acpira-computer/src/win/', /\.rs$/), line => !isCommentLine(line) && /\bSetFocus\b/.test(line))).toEqual([]);
  });
});

describe('comments and private data', () => {
  const code = TRACKED.filter(f => /\.(rs|ts|tsx|swift|kt|kts|ets|mjs|js|css|sh)$/.test(f) && !GENERATED.some(re => re.test(f)));

  // The comment part of a line: a whole-line comment, or what follows a trailing `// `
  function commentOf(line: string, file: string): string | undefined {
    if (isCommentLine(line) || (file.endsWith('.sh') && /^\s*#/.test(line))) return line;
    const at = line.search(/(?<![:'"`\w])\/\/ /);
    return at < 0 ? undefined : line.slice(at);
  }

  // Comments are written in English. Quoting interface text is fine, so a line counts only when it is mostly Chinese.
  // Fixture text that looks like a comment is listed here
  const FIXTURE_LINES = ['rust/crates/acpira-host/src/hooks/mod.rs'];

  it('comments are in English', () => {
    const chinese = hits(code.filter(f => !FIXTURE_LINES.includes(f)), (line, file) => {
      const comment = commentOf(line, file);
      if (comment === undefined) return false;
      const han = comment.match(/\p{Script=Han}/gu)?.length ?? 0;
      return han >= 4 && han > (comment.match(/[A-Za-z]/g)?.length ?? 0);
    });
    expect(chinese).toEqual([]);
  });

  it('no file carries a path of the machine it was written on', () => {
    // Examples use /Users/dev, example.com and 203.0.113.x; real endpoints come from the environment
    // A checkout under a shared temp root (a release worktree in /tmp, seen as /private/tmp on macOS) leaves only the
    // home folder as a machine path: the temp root itself is named on purpose in code and tests
    const temp = new Set(['/tmp', '/private/tmp', tmpdir(), realpathSync(tmpdir())]);
    const needles = [homedir(), dirname(ROOT)].filter(p => p.length >= 8 && p.split(/[\\/]/).length > 2 && !temp.has(p));
    let found = '';
    try {
      found = execFileSync('git', ['grep', '--untracked', '-nIF', ...needles.flatMap(n => ['-e', n])], { cwd: ROOT, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
    } catch (e) {
      // git grep exits 1 when nothing matches
      if ((e as { status?: number }).status !== 1) throw e;
    }
    expect(found.split('\n').filter(Boolean).map(l => l.slice(0, 200))).toEqual([]);
  });
});
