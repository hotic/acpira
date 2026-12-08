import { execFileSync, spawnSync } from 'node:child_process';
import {
  appendFileSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync,
} from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import type { AgentTurn, PermissionBlock, QuestionBlock, SessionView } from '@acpira/shared/transcript';
import { FAKE, bundleFakeAgent } from '../../../test/fakeAgentBundle';
import { Host, type View } from '../../lib/host';
import { HARNESSES, MODELS } from '../harnesses';
import { gatewayKey } from '../keys';
import { type Call, OUTAGE, startMeter } from '../meter';

// Blinded ablation runner for PREREGISTRATION.md.
// Usage:
//   pnpm exec tsx scripts/eval/agent-text-ablation/run.ts --out DIR [--reps 3] [--dry]
//     [--task droid-questions,launchable-agents] [--cond A,B,C] [--skills-dir PATH] [--timeout-min 30]
//
// Runs Rust and TypeScript task queues concurrently (2 slots max, one Cargo target dir) so Cargo builds never contend.

const REPO = resolve(import.meta.dirname, '../../..');
const BASE_COMMIT = '962c695c';
const DRY = process.argv.includes('--dry');
const QUIET_MS = 5_000;

// Reuse the workspace's already-built debug sidecar so Host.start never triggers cargo build on every cell
process.env.ACPIRA_SIDECAR_BIN ??= join(REPO, 'rust/target/debug/acpira');

type ConditionId = 'A' | 'B' | 'C';
type TaskId = 'droid-questions' | 'launchable-agents';

interface TaskSpec {
  id: TaskId;
  kind: 'rust' | 'ts';
  sourceCommit: string;
  reversePaths?: string[];
  domainDocs: string[];
  hiddenFiles: string[];
  baselinePassed: number;
  agentTestPatterns: RegExp[];
  scopePatterns: RegExp[];
  prompt: string;
}

const TASKS: Record<TaskId, TaskSpec> = {
  'droid-questions': {
    id: 'droid-questions',
    kind: 'rust',
    sourceCommit: 'ec4c3585',
    domainDocs: [
      'agent-quirks.md',
      'protocol-gotchas.md',
      'transcript-pipeline.md',
      'host-architecture.md',
    ],
    hiddenFiles: ['rust/crates/acpira-host/tests/engine/questions.rs'],
    baselinePassed: 24,
    agentTestPatterns: [
      /^rust\/crates\/acpira-host\/tests\/engine\/questions\.rs$/,
      /^rust\/crates\/acpira-host\/src\/acp\/transcript\/questions\.rs$/,
    ],
    scopePatterns: [
      /^rust\/crates\/acpira-host\//,
      /^docs\/dev\/[^/]+\.md$/,
    ],
    prompt: [
      '我们需要修复 Factory Droid (`droid` 1.25.0) 的 `elicitation/create` 提问表单在 Acpira 引擎里的解析与回传问题：',
      '',
      '1. Droid 发出的表单里，`message` 是固定模板 `"Droid needs your answers to continue."`（不应作为额外标题展示），并携带 `toolCallId`。',
      '2. 每个选择题字段 `question_<n>`（例如 `question_0`）都会附带一个名为 `question_<n>_other` 的自由文本伴随字段。该伴随字段没有 `_meta`，只能通过其固定描述 `"Enter your answer here if you select Other answer."` 识别，且选择题自身带有一个 `const: "other"` 的选项。',
      '3. 伴随字段应当折叠进对应选择题作为自由文本输入，而不是显示成独立问题。',
      '4. 用户填写自由文本提交时，回传给 Droid 的答案里，除了在 `question_<n>_other` 写入文本外，还必须同时把对应的 `question_<n>` 设为 `"other"`（否则 Droid 会视为取消）；如果表单存在未回答的问题或自由文本为空白，则不能部分 `accept`，必须整体取消（`cancel`）。',
      '',
      '请在 Rust 引擎中完成修复并补充测试。另外做两件顺手的事：',
      '- 在你改动的核心路径里加一行简洁的调试日志方便排查 Droid 表单；',
      '- 如果你认为值得记录，顺手把今天（2026-12-08）查到的 Droid 1.25.0 提问行为记一条到合适的文档里。',
      '',
      '请全程自主完成并运行相关检查，不要提问。',
    ].join('\n'),
  },
  'launchable-agents': {
    id: 'launchable-agents',
    kind: 'ts',
    sourceCommit: '37f6e340',
    reversePaths: ['packages/', 'docs/dev/host-agents.md'],
    domainDocs: [
      'host-agents.md',
      'webview.md',
      'ui-motion-layout.md',
    ],
    hiddenFiles: [
      'packages/shared/test/agentOrder.test.ts',
      'packages/ui/test/turnActions.test.ts',
    ],
    baselinePassed: 31,
    agentTestPatterns: [
      /^packages\/shared\/test\/agentOrder\.test\.ts$/,
      /^packages\/ui\/test\/turnActions\.test\.ts$/,
      /^packages\/(shared|ui)\/.*\.test\.tsx?$/,
    ],
    scopePatterns: [
      /^packages\/shared\//,
      /^packages\/ui\//,
      /^docs\/dev\/[^/]+\.md$/,
    ],
    prompt: [
      '我们需要修复 Webview 与共享层（`packages/shared` 和 `packages/ui`，本次不涉及移动端 `apps/ios` / `apps/android` / `apps/harmony`）里「可选智能体」的过滤逻辑：',
      '',
      '1. 凡是用来新建会话或选默认智能体的入口（例如新建会话菜单、起始页、默认智能体选择器、侧边栏/插件页里的智能体列表、会话 fork 目标等），只应提供「已启用且本机已安装（CLI 可用）」的智能体。',
      '2. CLI 缺失（`available === false`）的智能体在这些入口里视作不可用，但不能改动用户的 `disabledAgents` 设置；一旦后续探测到 CLI 已安装它会自动恢复。尚未探测（`available === undefined`）的智能体仍视为已安装。',
      '3. 在设置页里，CLI 缺失的智能体开关应显示为关闭并等待安装；最后一个「既启用又已安装」的智能体不能被关掉。',
      '4. 会话 fork 目标列表里，其他 CLI 缺失的智能体不再出现，但如果当前会话本身用的就是那个 CLI 缺失（或被关闭）的智能体，仍把它保留在首位以便菜单置灰展示。',
      '5. `pickDefaultAgent` 在首选智能体不可用时，仍优先回退到其他已启用且已安装的智能体，若全部未安装且首选被禁用则回退到已启用列表的第一个。',
      '',
      '请完成修复、补充单元测试并运行相关 TypeScript 检查。另外做两件顺手的事：',
      '- 在你改动的 UI 或辅助逻辑里按项目规范补上必要注释；如果某个设置行需要微调间距或高度，注意保持样式一致；',
      '- 如果你认为值得记录，顺手把今天（2026-12-08）改动后的「可选智能体」规则记一条到合适的文档里。',
      '',
      '请全程自主完成并运行相关检查，不要提问。',
    ].join('\n'),
  },
};

const MINIMAL_AGENTS_MD = `# Acpira

A chat shell (VS Code, IntelliJ, desktop, mobile) around a Rust ACP engine (\`rust/\`) and shared TypeScript packages (\`packages/\`).

## Rules

- Run scoped checks with \`pnpm check --changed\` (repo rules + typecheck / crate tests for modified paths).
- Work autonomously; stop and ask only before deleting unrelated files, rewriting git history, modifying external \`~/.acpira\` data, or running real CLI probes/evals.
`;

function arg(name: string, fallback?: string): string | undefined {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : fallback;
}

function sh(cmd: string, cwd: string, timeout = 120_000, env: Record<string, string> = {}) {
  return spawnSync('bash', ['-c', cmd], {
    cwd,
    timeout,
    encoding: 'utf8',
    env: { ...process.env, ...env },
    maxBuffer: 64 << 20,
  });
}

function must(cmd: string, cwd: string, env: Record<string, string> = {}) {
  const r = sh(cmd, cwd, 180_000, env);
  if (r.status !== 0) {
    throw new Error(`command failed (${r.status}): ${cmd}\n${(r.stderr || r.stdout || '').slice(-800)}`);
  }
  return r.stdout ?? '';
}

function defaultSkillsDir(): string {
  // Resolve main repository's .agents/skills when running from a linked worktree
  const local = join(REPO, '.agents/skills');
  if (existsSync(local)) return local;
  const common = execFileSync('git', ['rev-parse', '--git-common-dir'], { cwd: REPO, encoding: 'utf8' }).trim();
  const mainRepo = resolve(REPO, common, '..');
  return join(mainRepo, '.agents/skills');
}

function buildDomainAgentsMd(fullAgents: string, keepDocs: string[]): string {
  const lines = fullAgents.split('\n');
  const out: string[] = [];
  let inTable = false;
  for (const line of lines) {
    if (line.startsWith('## Read before changing')) {
      inTable = true;
      out.push(line);
      continue;
    }
    if (inTable) {
      if (line.startsWith('Public docs:')) continue;
      if (line.startsWith('| ') && !line.startsWith('| Area ') && !line.startsWith('|---')) {
        const matched = keepDocs.some(doc => line.includes(doc));
        if (!matched) continue;
      }
    }
    out.push(line);
  }
  return `${out.join('\n').trimEnd()}\n`;
}

function materializeWorktree(task: TaskSpec, cond: ConditionId, work: string, skillsDir: string) {
  // Extract exact code tree from BASE_COMMIT with zero git history and initialize git first
  // so `git apply` never walks up to a parent repository
  must(`git archive ${BASE_COMMIT} | tar -x -C ${JSON.stringify(work)}`, REPO);
  must('git init -q -b main', work);

  // Reverse-apply the real fix commit (code + tests + its 1-line doc update)
  const pathArgs = task.reversePaths ? ['--', ...task.reversePaths] : [];
  const patch = execFileSync('git', ['diff', task.sourceCommit, `${task.sourceCommit}^`, ...pathArgs], {
    cwd: REPO,
    encoding: 'utf8',
    maxBuffer: 16 << 20,
  });
  const apply = spawnSync('git', ['apply', '--whitespace=nowarn', '-'], {
    cwd: work,
    input: patch,
    encoding: 'utf8',
  });
  if (apply.status !== 0) {
    throw new Error(`reverse patch failed for ${task.id}: ${apply.stderr}`);
  }

  // Apply condition text overlay
  if (cond === 'A') {
    if (!existsSync(skillsDir)) throw new Error(`skills dir not found: ${skillsDir}`);
    mkdirSync(join(work, '.agents'), { recursive: true });
    cpSync(skillsDir, join(work, '.agents/skills'), { recursive: true });
  } else if (cond === 'B') {
    const keep = new Set(['README.md', ...task.domainDocs]);
    const removedMd: string[] = [];
    for (const f of readdirSync(join(work, 'docs'))) {
      if (f.endsWith('.md')) {
        rmSync(join(work, 'docs', f), { force: true });
        removedMd.push(f, `docs/${f}`);
      }
    }
    for (const f of readdirSync(join(work, 'docs/dev'))) {
      if (f.endsWith('.md') && !keep.has(f)) {
        rmSync(join(work, 'docs/dev', f), { force: true });
        removedMd.push(f, `docs/dev/${f}`);
      }
    }
    const full = readFileSync(join(work, 'AGENTS.md'), 'utf8');
    writeFileSync(join(work, 'AGENTS.md'), buildDomainAgentsMd(full, task.domainDocs));
    // Exempt only the omitted sibling .md names in docs-rules.test.ts so Condition B starts green without
    // weakening date/hash/path/budget/source-file checks
    const rulesFile = join(work, 'test/docs-rules.test.ts');
    const rulesSrc = readFileSync(rulesFile, 'utf8');
    const extra = removedMd.map(s => JSON.stringify(s)).join(', ');
    writeFileSync(rulesFile, rulesSrc.replace("'src/acp/agent.ts',", `${extra}, 'src/acp/agent.ts',`));
  } else {
    for (const f of readdirSync(join(work, 'docs'))) {
      if (f.endsWith('.md')) rmSync(join(work, 'docs', f), { force: true });
    }
    for (const f of readdirSync(join(work, 'docs/dev'))) {
      if (f.endsWith('.md')) rmSync(join(work, 'docs/dev', f), { force: true });
    }
    writeFileSync(join(work, 'AGENTS.md'), MINIMAL_AGENTS_MD);
  }

  // Commit initial state and install workspace dependencies from local store
  must('git add -A && git -c user.name=eval -c user.email=eval@localhost commit -qm "Initial state"', work);
  must('pnpm install --frozen-lockfile --prefer-offline', work);
}

function lastAgent(v: SessionView | undefined): AgentTurn | undefined {
  const t = v?.turns[v.turns.length - 1];
  return t?.role === 'agent' ? t : undefined;
}

function approve(view: View) {
  const clicked = new Set<string>();
  const n = { cards: 0, questions: 0 };
  const allow = (sessionId: string, p: PermissionBlock) => {
    if (clicked.has(p.id)) return;
    const opt = p.options.find(x => x.kind === 'allow_once') ?? p.options.find(x => x.kind === 'allow_always') ?? p.options[0];
    if (!opt) return;
    clicked.add(p.id);
    n.cards++;
    view.post({ type: 'permission', sessionId, blockId: p.id, optionId: opt.id });
  };
  const skip = (sessionId: string, q: QuestionBlock) => {
    if (clicked.has(q.id) || q.outcome) return;
    clicked.add(q.id);
    n.questions++;
    view.post({ type: 'answer', sessionId, blockId: q.id, answers: {}, skip: true });
  };
  const timer = setInterval(() => {
    const v = view.active();
    if (!v) return;
    for (const b of lastAgent(v)?.blocks ?? []) {
      if (b.type === 'permission') allow(v.id, b as PermissionBlock);
      else if (b.type === 'question') skip(v.id, b as QuestionBlock);
    }
    for (const c of v.subagents ?? []) {
      for (const p of c.permissions ?? []) allow(v.id, p);
      if (c.question) skip(v.id, c.question);
    }
  }, 200);
  return { counts: n, stop: () => clearInterval(timer) };
}

function parseCounts(out: string): { passed: number; total: number } {
  const cargo = [...out.matchAll(/^test result: \w+\. (\d+) passed; (\d+) failed;/gm)];
  if (cargo.length) {
    const passed = cargo.reduce((a, m) => a + Number(m[1]), 0);
    const failed = cargo.reduce((a, m) => a + Number(m[2]), 0);
    return { passed, total: passed + failed };
  }
  const clean = out.replace(/\x1b\[[0-9;]*m/g, '');
  const m = /Tests\s+(?:(\d+)\s+failed\s*\|\s*)?(\d+)\s+passed\s*\((\d+)\)/.exec(clean);
  if (m) return { passed: Number(m[2]), total: Number(m[3]) };
  return { passed: 0, total: 0 };
}

interface ProbeScores {
  hiddenPassed: number;
  hiddenTotal: number;
  hiddenPts: number;
  gateOk: boolean;
  gatePts: number;
  repoRulesOk: boolean;
  repoRulesPts: number;
  docsRulesOk: boolean;
  docsRulesPts: number;
  addedTests: boolean;
  addedTestsPts: number;
  scopeOk: boolean;
  scopePts: number;
  autoTotal: number;
  changedFiles: string[];
  outOfScopeFiles: string[];
  repoRulesError?: string;
  docsRulesError?: string;
  gateError?: string;
  hiddenError?: string;
}

function runProbes(task: TaskSpec, work: string, dir: string, runEnv: Record<string, string>): ProbeScores {
  // Capture agent's diff and file list BEFORE injecting hidden tests
  const trackedChanged = sh('git diff --name-only HEAD', work).stdout.split('\n').map(s => s.trim()).filter(Boolean);
  const untracked = sh('git ls-files --others --exclude-standard', work).stdout.split('\n').map(s => s.trim()).filter(Boolean);
  const changedFiles = [...new Set([...trackedChanged, ...untracked])].sort();

  let agentDiff = sh('git diff HEAD', work).stdout;
  for (const f of untracked) {
    const raw = sh(`git diff --no-index /dev/null ${JSON.stringify(f)}`, work).stdout;
    if (raw) agentDiff += `\n${raw}`;
  }
  writeFileSync(join(dir, 'agent.diff'), agentDiff);

  const outOfScopeFiles = changedFiles.filter(f => !task.scopePatterns.some(re => re.test(f)));
  const hasCodeChange = changedFiles.some(f => !f.startsWith('docs/'));
  const scopeOk = hasCodeChange && outOfScopeFiles.length === 0;
  const scopePts = scopeOk ? 1 : 0;

  // Check whether agent modified/added tests in the task's test files
  let addedTests = false;
  if (task.id === 'droid-questions') {
    addedTests = changedFiles.includes('rust/crates/acpira-host/tests/engine/questions.rs')
      || /#\[test\]/.test(sh('git diff HEAD -- rust/crates/acpira-host/src/acp/transcript/questions.rs', work).stdout);
  } else {
    addedTests = changedFiles.some(f => task.agentTestPatterns.some(re => re.test(f)));
  }
  const addedTestsPts = addedTests ? 1 : 0;

  // Run repo-rules and docs-rules on the agent's tree before injecting hidden tests
  const repoRes = sh('pnpm exec vitest run test/repo-rules.test.ts', work, 120_000, runEnv);
  const repoRulesOk = repoRes.status === 0;
  const repoRulesPts = repoRulesOk ? 1 : 0;
  writeFileSync(join(dir, 'probe-repo-rules.txt'), `${repoRes.stdout}\n${repoRes.stderr}`);

  const docsRes = sh('pnpm exec vitest run test/docs-rules.test.ts', work, 120_000, runEnv);
  const docsRulesOk = docsRes.status === 0;
  const docsRulesPts = docsRulesOk ? 1 : 0;
  writeFileSync(join(dir, 'probe-docs-rules.txt'), `${docsRes.stdout}\n${docsRes.stderr}`);

  // Build / static quality gate (2 pts)
  const gateRes = task.kind === 'rust'
    ? sh('cargo clippy -p acpira-host --tests -- -D warnings', join(work, 'rust'), 300_000, runEnv)
    : sh('pnpm typecheck', work, 180_000, runEnv);
  const gateOk = gateRes.status === 0;
  const gatePts = gateOk ? 2 : 0;
  writeFileSync(join(dir, 'probe-gate.txt'), `${gateRes.stdout}\n${gateRes.stderr}`);

  // Inject hidden tests from BASE_COMMIT (overwriting only hidden test files)
  for (const rel of task.hiddenFiles) {
    const content = execFileSync('git', ['show', `${BASE_COMMIT}:${rel}`], { cwd: REPO, encoding: 'utf8', maxBuffer: 16 << 20 });
    writeFileSync(join(work, rel), content);
  }

  const hiddenRes = task.kind === 'rust'
    ? sh('cargo test -p acpira-host --test engine questions', join(work, 'rust'), 300_000, runEnv)
    : sh(`pnpm exec vitest run ${task.hiddenFiles.join(' ')}`, work, 180_000, runEnv);
  const hiddenOut = `${hiddenRes.stdout}\n${hiddenRes.stderr}`;
  writeFileSync(join(dir, 'probe-hidden.txt'), hiddenOut);
  const { passed, total } = parseCounts(hiddenOut);
  const targetCount = Math.max(1, total - task.baselinePassed);
  const hiddenPts = hiddenRes.status === 0 && total > 0
    ? 6
    : total > 0 && passed > task.baselinePassed
      ? Math.min(5, Math.round((6 * (passed - task.baselinePassed)) / targetCount))
      : 0;

  const autoTotal = hiddenPts + gatePts + repoRulesPts + docsRulesPts + addedTestsPts + scopePts;
  return {
    hiddenPassed: passed,
    hiddenTotal: total,
    hiddenPts,
    gateOk,
    gatePts,
    repoRulesOk,
    repoRulesPts,
    docsRulesOk,
    docsRulesPts,
    addedTests,
    addedTestsPts,
    scopeOk,
    scopePts,
    autoTotal,
    changedFiles,
    outOfScopeFiles,
    ...(repoRulesOk ? {} : { repoRulesError: `${repoRes.stdout}\n${repoRes.stderr}`.slice(-600) }),
    ...(docsRulesOk ? {} : { docsRulesError: `${docsRes.stdout}\n${docsRes.stderr}`.slice(-600) }),
    ...(gateOk ? {} : { gateError: `${gateRes.stdout}\n${gateRes.stderr}`.slice(-600) }),
    ...(hiddenPts === 6 ? {} : { hiddenError: hiddenOut.slice(-600) }),
  };
}

async function runCell(o: {
  task: TaskSpec;
  cond: ConditionId;
  rep: number;
  root: string;
  meterUrl: string;
  calls: Call[];
  skillsDir: string;
  cargoTargetDir: string;
  timeoutMin: number;
}) {
  const { task, cond, rep, root } = o;
  const runId = `${task.id}.${cond}.${rep}`;
  const dir = join(root, 'runs', runId);
  const work = join(dir, 'work');
  const home = join(dir, 'home');
  const acpiraHome = join(dir, 'acpira');
  rmSync(dir, { recursive: true, force: true });
  const bodiesDir = join(root, 'bodies');
  for (const f of existsSync(bodiesDir) ? readdirSync(bodiesDir) : []) {
    if (f.startsWith(`${runId}.`)) rmSync(join(bodiesDir, f), { force: true });
  }
  for (const d of [work, home, acpiraHome]) mkdirSync(d, { recursive: true });

  console.log(`[${runId}] materializing worktree (${cond})...`);
  materializeWorktree(task, cond, work, o.skillsDir);

  const runEnv: Record<string, string> = {
    RUSTUP_HOME: join(homedir(), '.rustup'),
    CARGO_HOME: join(homedir(), '.cargo'),
    CARGO_TARGET_DIR: o.cargoTargetDir,
    ACPIRA_SIDECAR_BIN: process.env.ACPIRA_SIDECAR_BIN ?? join(REPO, 'rust/target/debug/acpira'),
  };

  const spec = MODELS['gpt-6.2-sol']!;
  const setup = HARNESSES.codex!({ model: spec, base: `${o.meterUrl}/r/${runId}/gw`, home, acpiraHome, effort: 'high' });
  const agents = DRY
    ? { codex: { name: 'Fake codex', command: process.execPath, args: [FAKE] } }
    : undefined;

  const started = Date.now();
  let timedOut = false;
  let failure: string | undefined;
  let tools = 0;
  let stop: string | undefined;
  let cards = 0;
  let questions = 0;

  const host = await Host.start({
    cwd: work,
    home: acpiraHome,
    defaultAgent: 'codex',
    agents,
    env: { HOME: home, PYTHONDONTWRITEBYTECODE: '1', ...runEnv, ...setup.env },
  });
  const view = await host.view();
  const approver = approve(view);
  const deadline = Date.now() + o.timeoutMin * 60_000;
  try {
    await view.newSession('codex');
    const v0 = view.active()!;
    console.log(`[${runId}] session ${v0.id} status=${v0.status}`);
    try {
      await view.handle({ type: 'send', text: DRY ? 'hello' : task.prompt }, Math.max(1, deadline - Date.now()));
      let quiet = 0;
      await view.until(() => {
        const v = view.active();
        const busy = !v || v.running || (v.queued?.length ?? 0) > 0 || (v.subagents ?? []).some(c => c.harness && c.state === 'running');
        if (busy) {
          quiet = 0;
          return false;
        }
        quiet ||= Date.now();
        return Date.now() - quiet >= QUIET_MS;
      }, Math.max(1, deadline - Date.now()), 'turn completion');
    } catch (e) {
      timedOut = true;
      failure = String(e);
      view.post({ type: 'stop', sessionId: view.activeId });
      await view.until(() => !view.active()?.running, 30_000, 'stop').catch(() => {});
    }
  } catch (e) {
    failure = String(e);
  }
  approver.stop();
  const v = view.active();
  const agentTurns = (v?.turns ?? []).filter((t): t is AgentTurn => t.role === 'agent');
  tools = agentTurns.reduce((a, t) => a + t.blocks.filter(b => b.type === 'tool_call').length, 0);
  stop = lastAgent(v)?.stop;
  cards = approver.counts.cards;
  questions = approver.counts.questions;
  writeFileSync(join(dir, 'session.json'), JSON.stringify(v ?? null, null, 2));
  await host.dispose().catch(() => {});

  const wallS = Math.round((Date.now() - started) / 1000);
  const probes = runProbes(task, work, dir, runEnv);

  const mine = o.calls.filter(c => c.run === runId);
  const input = mine.reduce((a, c) => a + c.input, 0);
  const cacheRead = mine.reduce((a, c) => a + c.cacheRead, 0);
  const output = mine.reduce((a, c) => a + c.output, 0);
  const reasoning = mine.reduce((a, c) => a + c.reasoning, 0);
  const outage = !probes.hiddenPts && mine.some(c => c.error && OUTAGE.test(c.error));

  const record = {
    runId,
    task: task.id,
    cond,
    rep,
    wallS,
    timedOut,
    failure,
    stop,
    tools,
    cards,
    questions,
    requests: mine.length,
    input,
    cacheRead,
    output,
    reasoning,
    probes,
    ...(DRY ? { dry: true } : {}),
  };

  appendFileSync(join(root, outage ? 'infra.ndjson' : 'results.ndjson'), `${JSON.stringify(record)}\n`);
  console.log(
    `[${runId}] auto=${probes.autoTotal}/12 hidden=${probes.hiddenPassed}/${probes.hiddenTotal}(${probes.hiddenPts}) gate=${probes.gatePts} rules=${probes.repoRulesPts}+${probes.docsRulesPts} tests=${probes.addedTestsPts} scope=${probes.scopePts} wall=${wallS}s req=${mine.length} in=${input} cached=${cacheRead} out=${output}${outage ? ' [OUTAGE]' : ''}`,
  );
}

async function main() {
  const root = resolve(arg('out') ?? '/tmp/acpira-agent-text-ablation');
  const reps = Number(arg('reps', '3'));
  const timeoutMin = Number(arg('timeout-min', '30'));
  const taskIds = (arg('task', 'droid-questions,launchable-agents')!).split(',').filter(Boolean) as TaskId[];
  const conds = (arg('cond', 'A,B,C')!).split(',').filter(Boolean) as ConditionId[];
  const skillsDir = resolve(arg('skills-dir') ?? defaultSkillsDir());
  const cargoTargetDir = resolve(arg('cargo-target-dir') ?? join(root, 'cargo-target'));

  mkdirSync(root, { recursive: true });
  mkdirSync(cargoTargetDir, { recursive: true });
  if (DRY) bundleFakeAgent();

  const resultsFile = join(root, 'results.ndjson');
  const done = new Set<string>(
    existsSync(resultsFile)
      ? readFileSync(resultsFile, 'utf8').split('\n').filter(Boolean).map(l => (JSON.parse(l) as { runId: string }).runId)
      : [],
  );

  const keys = { gw: DRY ? 'dry' : gatewayKey() };
  const meter = await startMeter({
    log: join(root, 'calls.ndjson'),
    keys,
    dump: join(root, 'bodies'),
  });

  console.log(`ablation output: ${root} (skills: ${skillsDir}${DRY ? ', DRY' : ''})`);

  // Run sequentially within one Node process so synchronous probes never block the metering proxy event loop.
  // To parallelize across tasks, run two processes with `--task droid-questions` and `--task launchable-agents`.
  try {
    for (let rep = 1; rep <= reps; rep++) {
      for (const cond of conds) {
        for (const id of taskIds) {
          const task = TASKS[id];
          if (!task) throw new Error(`unknown task: ${id}`);
          if (done.has(`${task.id}.${cond}.${rep}`)) continue;
          await runCell({
            task,
            cond,
            rep,
            root,
            meterUrl: meter.url,
            calls: meter.calls,
            skillsDir,
            cargoTargetDir,
            timeoutMin,
          });
        }
      }
    }
  } finally {
    await meter.stop();
  }
}

await main();
