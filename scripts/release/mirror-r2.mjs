// The release mirror on dl.acpira.com: a Cloudflare R2 bucket holding the files the apps fetch under GitHub's own paths,
// so `https://github.com/hotic/acpira/<path>` and `https://dl.acpira.com/<path>` name the same file
// (rust/crates/acpira-shared/src/release.rs):
//
//   releases/download/<tag>/SHA256SUMS(.sig)               the version's signed listing
//   releases/download/<tag>/desktop-update.json(.sig)      the version's signed update manifest
//   releases/download/packages/<file>                      the version's VSIXes, update packages and deltas
//   releases/latest/download/desktop-update.json(.sig)     the latest stable version's manifest, written last
//   releases/download/voice-models-<n>/<file>              the voice input packs, no version's (voice-models.mjs)
//
//   node scripts/release/mirror-r2.mjs sync <tag>     copy one version's files from GitHub to the bucket
//   node scripts/release/mirror-r2.mjs prune <count>  drop every version outside the newest <count> stable Releases
//
// Needs gh (GH_TOKEN, GH_REPO) and the AWS CLI, with R2_ACCOUNT_ID, R2_ACCESS_KEY_ID and R2_SECRET_ACCESS_KEY; the bucket
// is R2_BUCKET, acpira-dl by default. Nothing here is trusted by the apps on its own: the manifest and SHA256SUMS are
// signed, every other file is checked against a digest they list.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { keptVersions, versionOf } from './packages-release.mjs';

const BUCKET = process.env.R2_BUCKET || 'acpira-dl';
export const ROOT = 'releases';
const SIGNED = ['SHA256SUMS', 'SHA256SUMS.sig', 'desktop-update.json', 'desktop-update.json.sig'];
// Versioned files never change; the latest manifest is short-lived so a new release shows up soon
const IMMUTABLE = 'public, max-age=31536000, immutable';
const LATEST = 'public, max-age=300';

const run = (cmd, args, opts = {}) => execFileSync(cmd, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], ...opts });
const gh = (...args) => run('gh', args);

function env(name) {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set`);
  return v;
}

function aws(...args) {
  return run('aws', [...args, '--endpoint-url', `https://${env('R2_ACCOUNT_ID')}.r2.cloudflarestorage.com`, '--region', 'auto'], {
    env: { ...process.env, AWS_ACCESS_KEY_ID: env('R2_ACCESS_KEY_ID'), AWS_SECRET_ACCESS_KEY: env('R2_SECRET_ACCESS_KEY') },
  });
}

export function put(file, key, cacheControl = IMMUTABLE) {
  console.log(`put ${key}`);
  aws('s3', 'cp', file, `s3://${BUCKET}/${key}`, '--cache-control', cacheControl, '--only-show-errors');
}

/** The asset names of a Release */
function assets(tag) {
  return gh('release', 'view', tag, '--json', 'assets', '--jq', '.assets[].name').split('\n').filter(Boolean);
}

/** Downloads `names` of Release `tag` into a new folder; returns it */
function download(tag, names) {
  const dir = mkdtempSync(join(tmpdir(), `mirror-${tag}-`));
  if (names.length) gh('release', 'download', tag, '--dir', dir, '--clobber', ...names.flatMap(n => ['--pattern', n]));
  return dir;
}

function sync(tag) {
  const version = tag.replace(/^v/, '');
  // Packages first, then the files that point at them, then the latest manifest: a reader never sees a manifest or
  // listing whose files are not there yet
  const packages = assets('packages').filter(name => versionOf(name) === version);
  const pkgDir = download('packages', packages);
  for (const name of packages) put(join(pkgDir, name), `${ROOT}/download/packages/${name}`);

  const own = new Set(assets(tag));
  const signed = SIGNED.filter(name => own.has(name));
  if (!signed.includes('SHA256SUMS.sig')) console.log(`::warning::${tag} has no SHA256SUMS.sig: engines cannot fetch its SSH helper from any source`);
  const tagDir = download(tag, signed);
  for (const name of signed) put(join(tagDir, name), `${ROOT}/download/${tag}/${name}`);

  const latest = gh('release', 'view', '--json', 'tagName', '--jq', '.tagName').trim();
  if (latest !== tag) {
    console.log(`${tag} is not the latest Release (${latest}): releases/latest stays as it is`);
    return;
  }
  for (const name of ['desktop-update.json', 'desktop-update.json.sig']) {
    if (existsSync(join(tagDir, name))) put(join(tagDir, name), `${ROOT}/latest/download/${name}`, LATEST);
  }
}

/** Object keys under `prefix` (recursive); throws when there is none, as the listing itself does */
export function keys(prefix) {
  const out = aws('s3', 'ls', `s3://${BUCKET}/${prefix}`, '--recursive');
  // `<date> <time> <size> <key>`; keys carry no spaces
  return out.split('\n').map(line => line.trim().split(/\s+/)[3]).filter(Boolean);
}

/** The version a file under `releases/download/` goes with; undefined for a folder of no version (the voice packs), which stays */
export function versionOfKey(tag, name = '') {
  return tag === 'packages' ? versionOf(name) : tag.match(/^v(\d.*)$/)?.[1];
}

function prune(count) {
  const keep = keptVersions(count);
  for (const key of keys(`${ROOT}/download/`)) {
    const [tag, name] = key.slice(`${ROOT}/download/`.length).split('/');
    const version = versionOfKey(tag, name);
    if (version && !keep.has(version)) {
      console.log(`drop ${key}`);
      aws('s3', 'rm', `s3://${BUCKET}/${key}`, '--only-show-errors');
    }
  }
}

// Run as a script, not when imported by voice-models.mjs
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [cmd, arg] = process.argv.slice(2);
  if (cmd === 'sync' && arg) sync(arg);
  else if (cmd === 'prune' && Number(arg) > 0) prune(Number(arg));
  else {
    console.error('usage: mirror-r2.mjs sync <tag> | prune <count>');
    process.exit(2);
  }
}
