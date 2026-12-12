import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

// `pnpm typecheck`: every TypeScript project the root tsconfig.json references (each package, each Node shell, test/,
// scripts/), plus the local LAB when lab/tsconfig.json exists (git-ignored, so CI never has it; pass `--no-lab` to skip
// it, as `pnpm check --changed` does). Projects run in parallel with incremental build info cached under node_modules.
const root = fileURLToPath(new URL('..', import.meta.url));
const tsc = join(root, 'node_modules', 'typescript', 'bin', 'tsc');
const cacheDir = join(root, 'node_modules', '.cache', 'acpira-tsc');
const argv = process.argv.slice(2);
const noLab = argv.includes('--no-lab');
const noIncremental = argv.includes('--no-incremental');
const projects = JSON.parse(readFileSync(join(root, 'tsconfig.json'), 'utf8')).references.map(r => r.path.replace(/^\.\//, ''));
if (!noLab && existsSync(join(root, 'lab', 'tsconfig.json'))) projects.push('lab');
if (!noIncremental) mkdirSync(cacheDir, { recursive: true });

function check(project) {
  return new Promise(resolve => {
    const args = [tsc, '-p', project, '--noEmit'];
    if (!noIncremental) {
      const info = join(cacheDir, `${project.replace(/[\\/]/g, '__')}.tsbuildinfo`);
      args.push('--incremental', '--tsBuildInfoFile', info);
    }
    const child = spawn(process.execPath, args, { cwd: root });
    let out = '';
    child.stdout.on('data', d => { out += d; });
    child.stderr.on('data', d => { out += d; });
    child.on('close', code => resolve({ project, code, out }));
  });
}

const results = await Promise.all(projects.map(check));
for (const { project, code, out } of results) {
  console.log(`${code === 0 ? '✓' : '✗'} ${project}`);
  if (out.trim()) console.log(out.trimEnd());
}
process.exitCode = results.some(r => r.code !== 0) ? 1 : 0;
