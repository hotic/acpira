import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, symlinkSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';

interface Profile { agent: string; label: string; meta?: { home?: string } }

// Resolve the saved profile, not the default CLI login or the account id as a directory name.
// Require both the saved label and the active credentials to identify the same Pro account.
export function subscription() {
  const email = process.env.TEAM_CODEX_PROFILE;
  if (!email) throw new Error('Set TEAM_CODEX_PROFILE to the exact saved Codex profile email');
  const root = join(homedir(), '.acpira');
  const profiles: Profile[] = JSON.parse(readFileSync(join(root, 'accounts.json'), 'utf8'));
  const matches = profiles.filter(p => p.agent === 'codex' && p.label === email);
  const home = matches[0]?.meta?.home;
  if (matches.length !== 1 || !home || dirname(realpathSync(home)) !== realpathSync(join(root, 'accounts/codex'))) {
    throw new Error('Expected one saved Codex profile with a private home');
  }
  const file = join(realpathSync(home), 'auth.json');
  if (realpathSync(file) !== file) throw new Error('Expected profile-owned Codex authentication');
  const auth = JSON.parse(readFileSync(file, 'utf8'));
  const token = auth.tokens?.access_token?.split('.')[1];
  if (auth.auth_mode !== 'chatgpt' || auth.OPENAI_API_KEY || !token) throw new Error('Expected a ChatGPT subscription');
  // Local identity cross-check only. The Codex CLI authenticates with its own service.
  const claims = JSON.parse(Buffer.from(token, 'base64url').toString());
  const info = claims['https://api.openai.com/auth'];
  if (claims['https://api.openai.com/profile']?.email !== email || info?.chatgpt_plan_type !== 'pro' ||
      !auth.tokens.account_id || info.chatgpt_account_id !== auth.tokens.account_id || !(claims.exp * 1000 > Date.now() + 15 * 60_000)) {
    throw new Error('Codex Pro identity or validity mismatch. Check the selected profile.');
  }
  return file;
}

// A fresh CLI home for each cell. Never duplicate or rotate the user's login. The sandbox
// permits only a read of the selected file, with no access to other profiles or real threads.
export function nativeCodex(home: string, auth: string, model: string) {
  const dir = join(home, '.codex');
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  symlinkSync(auth, join(dir, 'auth.json'));
  writeFileSync(join(dir, 'config.toml'), [
    'model_provider = "openai"', 'forced_login_method = "chatgpt"', 'cli_auth_credentials_store = "file"',
    'model = ' + JSON.stringify(model), 'model_reasoning_effort = "high"', '[features]', 'multi_agent = false', '',
  ].join('\n'));
  return { agent: 'codex', env: { CODEX_HOME: dir }, unmetered: true } as const;
}

// Use the final cumulative token counter per native session. It already includes cache reads.
export function recordCodex(dir: string, home: string) {
  const sessions = join(home, '.codex', 'sessions');
  const traces = [];
  for (const file of existsSync(sessions) ? readdirSync(sessions, { recursive: true, encoding: 'utf8' }) : []) {
    if (!file.endsWith('.jsonl')) continue;
    let provider, usage, plan, child;
    const models = new Set<string>(), efforts = new Set<string>();
    for (const line of readFileSync(join(sessions, file), 'utf8').split('\n')) {
      if (!line) continue;
      const { type, payload } = JSON.parse(line);
      if (type === 'session_meta') { provider = payload.model_provider; child = !!payload.source?.subagent; }
      if (type === 'event_msg' && payload.rate_limits?.plan_type) plan = payload.rate_limits.plan_type;
      if (type === 'turn_context') { models.add(payload.model); efforts.add(payload.effort); }
      if (type === 'event_msg' && payload.type === 'token_count' && payload.info?.total_token_usage) usage = payload.info.total_token_usage;
    }
    if (models.size) traces.push({ provider, plan, child, models: [...models], efforts: [...efforts], input: usage?.input_tokens,
      cached: usage?.cached_input_tokens, output: usage?.output_tokens });
  }
  writeFileSync(join(dir, 'codex.json'), JSON.stringify(traces, null, 2));
  return traces;
}

// Codex may spin up a permission reviewer. Never count that usage as the lead or as a summoned worker.
export interface NativeTrace {
  provider: string; plan?: string; child?: boolean; models: string[]; efforts: string[];
  input: number; cached: number; output: number;
}
export const permissionReview = (s: NativeTrace) => s.models.join() === 'codex-auto-review';
export function verifiedCodex(traces: NativeTrace[], model: string) {
  const leads = traces.filter(t => !permissionReview(t));
  return leads.length === 1 && traces.every(t => t.provider === 'openai' && t.plan === 'pro') &&
    !leads[0]!.child && leads[0]!.models.join() === model && leads[0]!.efforts.join() === 'high' && leads[0]!.output > 0;
}

// Retain only usage fields before removing the disposable native home and imported account.
export function recordPlanner(dir: string, home: string) {
  // An imported native login can move the log into this run's private profile home.
  const profiles = join(dirname(home), 'acpira/accounts/antigravity');
  const homes = [home, ...(!existsSync(profiles) ? [] : readdirSync(profiles, { withFileTypes: true })
    .filter(entry => entry.isDirectory()).map(entry => join(profiles, entry.name)))];
  const sessions = new Map<string, string>();
  for (const base of homes) {
    const brain = join(base, '.gemini/antigravity-cli/brain');
    if (!existsSync(brain)) continue;
    for (const id of readdirSync(brain)) {
      const path = join(brain, id, '.system_generated/logs/transcript.jsonl');
      if (existsSync(path)) sessions.set(id, path);
    }
  }
  const usage = [...sessions.values()].flatMap(path => {
    return readFileSync(path, 'utf8').split('\n').flatMap(line => {
      if (!line) return [];
      const { type, model, input_tokens, cache_read_tokens, output_tokens } = JSON.parse(line);
      return type === 'PLANNER_RESPONSE' && model ? [{ model, input_tokens, cache_read_tokens, output_tokens }] : [];
    });
  });
  writeFileSync(join(dir, 'planner.json'), JSON.stringify(usage, null, 2));
  return usage;
}
