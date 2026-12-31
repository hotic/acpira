// The voice input packs (rust/crates/acpira-voice/src/packs.rs): the model author's files at a pinned commit, published
// again unchanged where the apps look first. The apps trust neither place: every file is checked against the size and
// SHA-256 compiled into them, and so is each one here before it goes anywhere.
//
//   node scripts/release/voice-models.mjs check     fetch every file from the author's repository and check it
//   node scripts/release/voice-models.mjs publish   put them on the GitHub Release the table names (a prerelease)
//   node scripts/release/voice-models.mjs mirror    put them on dl.acpira.com; the release workflow runs this
//
// Files already in place stay: a new set of packs gets a new number in packs.rs, never new bytes under the old one.
// `publish` needs gh (GH_TOKEN, GH_REPO), `mirror` what mirror-r2.mjs needs
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { ROOT, keys, put } from './mirror-r2.mjs';

const TABLE = fileURLToPath(new URL('../../rust/crates/acpira-voice/src/packs.rs', import.meta.url));
const NOTES =
  'Speech recognition packs the apps download for voice input. Unchanged files of [TinyASR](https://github.com/dkaraush/tinyasr) ' +
  '(Apache License 2.0; trained on YODAS v3, CC BY 3.0) and [Silero VAD](https://github.com/snakers4/silero-vad) (MIT).';

/** The table in packs.rs: the release's tag, the author's commit, and every file with its size and digest */
export function table(source = readFileSync(TABLE, 'utf8')) {
  const text = name => source.match(new RegExp(`pub const ${name}: &str = "([^"]+)"`))?.[1];
  const files = [...source.matchAll(/name: "([^"]+)",\s*size: ([\d_]+),\s*sha256: "([0-9a-f]{64})"/g)]
    .map(([, name, size, sha256]) => ({ name, size: Number(size.replaceAll('_', '')), sha256 }));
  const [release, revision] = [text('RELEASE'), text('REVISION')];
  if (!release || !revision || files.length < 2) throw new Error(`${TABLE} does not read as the pack table`);
  return { release, revision, files };
}

/** `files` in a new folder, from the author's repository, each checked against the table; returns the folder */
async function fetched({ revision }, files) {
  const dir = mkdtempSync(join(tmpdir(), 'voice-models-'));
  for (const f of files) {
    const res = await fetch(`https://raw.githubusercontent.com/dkaraush/tinyasr/${revision}/models/${f.name}`);
    if (!res.ok) throw new Error(`${f.name}: HTTP ${res.status}`);
    const bytes = Buffer.from(await res.arrayBuffer());
    const sha256 = createHash('sha256').update(bytes).digest('hex');
    if (bytes.length !== f.size || sha256 !== f.sha256) throw new Error(`${f.name}: ${bytes.length} bytes, ${sha256}: not the file in packs.rs`);
    writeFileSync(join(dir, f.name), bytes);
    console.log(`ok ${f.name} (${bytes.length} bytes)`);
  }
  return dir;
}

const gh = (...args) => execFileSync('gh', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });

async function publish(t) {
  const have = () => gh('release', 'view', t.release, '--json', 'assets', '--jq', '.assets[].name').split('\n');
  let there;
  try { there = have(); } catch { there = undefined; }
  const missing = t.files.filter(f => !there?.includes(f.name));
  const dir = await fetched(t, missing);
  // A prerelease never becomes the latest Release, and release.yml skips it
  if (!there) gh('release', 'create', t.release, '--prerelease', '--title', 'Voice input packs', '--notes', NOTES);
  for (const f of missing) gh('release', 'upload', t.release, join(dir, f.name));
  console.log(`${t.release}: ${missing.length} added, ${t.files.length - missing.length} already there`);
}

async function mirror(t) {
  const key = f => `${ROOT}/download/${t.release}/${f.name}`;
  let there = [];
  // An empty folder is an error to `aws s3 ls`; one that is anything else fails the copy below too
  try { there = keys(`${ROOT}/download/${t.release}/`); } catch {}
  const missing = t.files.filter(f => !there.includes(key(f)));
  const dir = await fetched(t, missing);
  for (const f of missing) put(join(dir, f.name), key(f));
  console.log(`dl.acpira.com ${t.release}: ${missing.length} added, ${t.files.length - missing.length} already there`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const run = { check: t => fetched(t, t.files), publish, mirror }[process.argv[2]];
  if (!run) {
    console.error('usage: voice-models.mjs check | publish | mirror');
    process.exit(2);
  }
  await run(table());
}
