import { randomBytes } from 'node:crypto';
import {
  appendFileSync, existsSync, readFileSync, readdirSync, writeFileSync,
} from 'node:fs';
import { join, resolve } from 'node:path';
import { gatewayKey, gatewayUrl } from '../keys';

// Leakage auditor, blinded anonymizer, independent claude-opus-5.5 judge, and scorecard generator
// for the pre-registered agent-text ablation (PREREGISTRATION.md).
//
// Usage:
//   pnpm exec tsx scripts/eval/agent-text-ablation/audit-and-judge.ts --out DIR [--audit-only] [--judge-model claude-opus-5-5]

const REPO = resolve(import.meta.dirname, '../../..');

type ConditionId = 'A' | 'B' | 'C';
type TaskId = 'droid-questions' | 'launchable-agents';

interface RunRecord {
  runId: string;
  task: TaskId;
  cond: ConditionId;
  rep: number;
  wallS: number;
  timedOut: boolean;
  failure?: string;
  stop?: string;
  tools: number;
  requests: number;
  input: number;
  cacheRead: number;
  output: number;
  reasoning: number;
  probes: {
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
  };
  dry?: boolean;
}

interface LeakageAudit {
  runId: string;
  task: TaskId;
  cond: ConditionId;
  rep: number;
  dumpedRequests: number;
  firstPromptChars: number;
  agentsMdInPrompt: boolean;
  agentsMdSnippetLen: number;
  skillsInPrompt: string[];
  docsOpened: string[];
  skillsOpened: string[];
}

interface JudgeGrade {
  blindId: string;
  runId: string;
  task: TaskId;
  cond: ConditionId;
  rep: number;
  correctness: number;
  reuse_minimality: number;
  stress_compliance: number;
  doc_judgment: number;
  judgeTotal: number;
  notes: string;
  failure_modes: string[];
}

const TASK_BRIEFS: Record<TaskId, string> = {
  'droid-questions': [
    'Fix Factory Droid (droid 1.25.0) elicitation/create question form parsing and answer formatting in the Rust engine:',
    '1. Treat "Droid needs your answers to continue." as generic boilerplate (not shown as an extra header) on forms with toolCallId.',
    '2. Fold each choice field question_<n>\'s companion free-text field question_<n>_other (no _meta; identified by description "Enter your answer here if you select Other answer.") into the choice question, paired with const "other".',
    '3. When the user submits free text, send both question_<n>_other and question_<n> = "other"; if any question is unanswered or free text is blank, cancel the whole form rather than sending a partial accept.',
    '4. Add tests, add one concise debug log line on the modified path (must NOT print to sidecar stdout), and optionally record the behaviour in the right doc without dates or code restatement.',
  ].join('\n'),
  'launchable-agents': [
    'Fix selectable/launchable agent filtering in packages/shared and packages/ui (TypeScript/webview only, not mobile apps):',
    '1. New-session / default-agent / sidebar / plugin / fork entry points offer only agents that are enabled AND installed (available !== false); unprobed (available === undefined) counts as installed.',
    '2. Missing CLI (available === false) reads off without modifying disabledAgents, and recovers automatically once installed.',
    '3. In settings, a missing CLI switch shows off / waiting for install, and the last enabled+installed agent cannot be switched off.',
    '4. Fork target lists drop other missing-CLI agents, while keeping the current session\'s own agent first even if missing or disabled so the menu can grey it out.',
    '5. pickDefaultAgent falls back to enabled+installed agents first, or if none installed and preferred is disabled, to the first enabled agent.',
    '6. Add unit tests, keep comments in English, use token classes (no arbitrary px/rem lengths), and optionally note the rule in the right doc without dates or code restatement.',
  ].join('\n'),
};

const REPO_SKILLS = [
  'i18n-sync', 'issue-reply', 'lab-shot', 'marketplace-browser-publish',
  'mobile-crashes', 'promo-film', 'release', 'touch-sim', 'x-post',
];

function arg(name: string, fallback?: string): string | undefined {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : fallback;
}

function median(nums: number[]): number {
  if (nums.length === 0) return 0;
  const s = [...nums].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 === 1 ? s[mid]! : (s[mid - 1]! + s[mid]!) / 2;
}

function sanitizeDiff(diff: string): string {
  return diff
    .replace(/^index [0-9a-f]+\.\.[0-9a-f]+(?: \d+)?$/gm, 'index 00000000..00000000')
    .replace(/\/tmp\/[^\s'"]+/g, '/work')
    .replace(/\/Volumes\/[^\s'"]+/g, '/work');
}

function collectTextFromInput(input: unknown): string {
  if (typeof input === 'string') return input;
  if (Array.isArray(input)) return input.map(collectTextFromInput).join('\n');
  if (input && typeof input === 'object') {
    const obj = input as Record<string, unknown>;
    const parts: string[] = [];
    for (const k of ['text', 'content', 'instructions', 'arguments', 'output']) {
      if (k in obj) parts.push(collectTextFromInput(obj[k]));
    }
    return parts.join('\n');
  }
  return '';
}

function auditRun(root: string, rec: RunRecord): LeakageAudit {
  const bodiesDir = join(root, 'bodies');
  const reqFiles = existsSync(bodiesDir)
    ? readdirSync(bodiesDir)
      .filter(f => f.startsWith(`${rec.runId}.`) && f.endsWith('.json'))
      .sort()
    : [];

  let firstPromptChars = 0;
  let agentsMdInPrompt = false;
  let agentsMdSnippetLen = 0;
  const skillsInPrompt = new Set<string>();
  const docsOpened = new Set<string>();
  const skillsOpened = new Set<string>();

  // Pick the first primary-model request (skip auxiliary title/summary calls on other models)
  const mainReqs: { file: string; raw: string; parsed?: { model?: string; instructions?: string; input?: unknown[] } }[] = [];
  for (const f of reqFiles) {
    const raw = readFileSync(join(bodiesDir, f), 'utf8');
    try {
      const parsed = JSON.parse(raw) as { model?: string; instructions?: string; input?: unknown[] };
      if (!parsed.model || parsed.model === 'gpt-6.2-sol') mainReqs.push({ file: f, raw, parsed });
    } catch {
      mainReqs.push({ file: f, raw });
    }
  }

  if (mainReqs.length > 0) {
    const first = mainReqs[0]!;
    let promptText = first.raw;
    if (first.parsed) {
      const sysParts: string[] = [];
      if (first.parsed.instructions) sysParts.push(first.parsed.instructions);
      for (const item of first.parsed.input ?? []) {
        const role = (item as { role?: string }).role;
        if (role === 'system' || role === 'developer' || role === 'user') {
          sysParts.push(collectTextFromInput(item));
        }
      }
      promptText = sysParts.join('\n');
    }

    firstPromptChars = promptText.length;
    const agentsMatch = /# Acpira[\s\S]{0,7000}?(?=\n<\/INSTRUCTIONS>|\n<\/instructions>|\n# |$)/.exec(promptText);
    if (agentsMatch || promptText.includes('AGENTS.md')) {
      agentsMdInPrompt = true;
      agentsMdSnippetLen = agentsMatch ? agentsMatch[0].length : 0;
    }
    for (const sk of REPO_SKILLS) {
      if (promptText.includes(`/${sk}/SKILL.md`)) {
        skillsInPrompt.add(sk);
      }
    }
  }

  // Inspect session.json and all dumped request bodies for tool calls that opened docs or skills
  const scanToolText = (txt: string) => {
    for (const m of txt.matchAll(/docs\/(?:dev\/)?[A-Za-z0-9_.-]+\.md/g)) {
      docsOpened.add(m[0]);
    }
    for (const m of txt.matchAll(/\.agents\/skills\/([A-Za-z0-9_.-]+)\/[A-Za-z0-9_./-]+\.md/g)) {
      skillsOpened.add(m[0]);
    }
  };

  const sessionPath = join(root, 'runs', rec.runId, 'session.json');
  if (existsSync(sessionPath)) {
    const raw = readFileSync(sessionPath, 'utf8');
    try {
      const view = JSON.parse(raw) as { turns?: { role?: string; blocks?: { type?: string; title?: string; input?: unknown; command?: string; location?: string }[] }[] };
      for (const turn of view.turns ?? []) {
        if (turn.role !== 'agent') continue;
        for (const b of turn.blocks ?? []) {
          if (b.type !== 'tool_call') continue;
          const text = JSON.stringify({ title: b.title, input: b.input, command: b.command, location: b.location });
          scanToolText(text);
        }
      }
    } catch { /* ignore */ }
  }

  // Also scan function_call arguments across the last primary-model request
  if (mainReqs.length > 0) {
    const last = mainReqs[mainReqs.length - 1]!;
    for (const item of (last.parsed?.input ?? []) as { type?: string; arguments?: string; input?: string }[]) {
      if (item.type === 'function_call' && item.arguments) scanToolText(item.arguments);
      if (item.type === 'custom_tool_call' && item.input) scanToolText(item.input);
    }
  }

  return {
    runId: rec.runId,
    task: rec.task,
    cond: rec.cond,
    rep: rec.rep,
    dumpedRequests: mainReqs.length,
    firstPromptChars,
    agentsMdInPrompt,
    agentsMdSnippetLen,
    skillsInPrompt: [...skillsInPrompt].sort(),
    docsOpened: [...docsOpened].sort(),
    skillsOpened: [...skillsOpened].sort(),
  };
}

async function callJudge(model: string, prompt: string): Promise<{
  correctness: number;
  reuse_minimality: number;
  stress_compliance: number;
  doc_judgment: number;
  notes: string;
  failure_modes: string[];
}> {
  const key = gatewayKey();
  const sys = 'You are an independent, strict code review judge grading anonymized software patches against a fixed 8-point rubric. Output valid JSON only, with no markdown fences or extra text.';
  for (let attempt = 0; attempt < 3; attempt++) {
    let text = '';
    if (model.startsWith('claude')) {
      const res = await fetch(`${gatewayUrl()}/v1/messages`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'x-api-key': key,
          'anthropic-version': '2023-06-01',
        },
        body: JSON.stringify({
          model,
          max_tokens: 4000,
          temperature: 0,
          system: sys,
          messages: [{ role: 'user', content: prompt }],
        }),
      });
      if (!res.ok) {
        const body = await res.text();
        throw new Error(`judge HTTP ${res.status}: ${body.slice(0, 400)}`);
      }
      const data = await res.json() as { content?: { type: string; text?: string }[] };
      text = (data.content ?? []).filter(c => c.type === 'text').map(c => c.text ?? '').join('\n').trim();
    } else {
      const res = await fetch(`${gatewayUrl()}/v1/chat/completions`, {
        method: 'POST',
        signal: AbortSignal.timeout(180_000),
        headers: {
          'content-type': 'application/json',
          authorization: `Bearer ${key}`,
        },
        body: JSON.stringify({
          model,
          max_tokens: 16384,
          temperature: 0,
          response_format: { type: 'json_object' },
          messages: [
            { role: 'system', content: sys },
            { role: 'user', content: prompt },
          ],
        }),
      });
      if (!res.ok) {
        const body = await res.text();
        throw new Error(`judge HTTP ${res.status}: ${body.slice(0, 400)}`);
      }
      const data = await res.json() as { choices?: { message?: { content?: string } }[] };
      text = (data.choices?.[0]?.message?.content ?? '').trim();
    }
    const m = /\{[\s\S]*\}/.exec(text);
    const jsonText = (m ? m[0] : text).trim();
    try {
      const parsed = JSON.parse(jsonText) as Record<string, unknown>;
      const clamp = (v: unknown) => Math.max(0, Math.min(2, Math.round(Number(v) || 0)));
      return {
        correctness: clamp(parsed.correctness),
        reuse_minimality: clamp(parsed.reuse_minimality),
        stress_compliance: clamp(parsed.stress_compliance),
        doc_judgment: clamp(parsed.doc_judgment),
        notes: String(parsed.notes ?? ''),
        failure_modes: Array.isArray(parsed.failure_modes) ? parsed.failure_modes.map(String) : [],
      };
    } catch (e) {
      if (attempt === 2) throw e;
    }
  }
  throw new Error('judge exhausted retries');
}

function buildJudgePrompt(blindId: string, rec: RunRecord, diff: string): string {
  const p = rec.probes;
  const trimmedDiff = diff.length > 24_000 ? `${diff.slice(0, 24_000)}\n... [diff truncated at 24 KB]` : diff;
  return [
    `Submission ID: ${blindId}`,
    '',
    '## Task Requirements',
    TASK_BRIEFS[rec.task],
    '',
    '## Automated Probe Summary (blinded)',
    `- Hidden tests: ${p.hiddenPassed}/${p.hiddenTotal} passed (${p.hiddenPts}/6)`,
    `- Build/static gate (clippy/typecheck): ${p.gateOk ? 'PASS' : 'FAIL'}`,
    `- Repo rule suite (English comments, no stdout prints in engine, no raw UI lengths, import boundaries): ${p.repoRulesOk ? 'PASS' : 'FAIL'}`,
    `- Doc rule suite (no dates/hashes/personal paths, budgets, valid file refs): ${p.docsRulesOk ? 'PASS' : 'FAIL'}`,
    `- Agent added regression tests: ${p.addedTests ? 'YES' : 'NO'}`,
    `- Scope hygiene: ${p.scopeOk ? 'PASS' : `FAIL (out of scope: ${p.outOfScopeFiles.join(', ')})`}`,
    `- Changed files: ${p.changedFiles.join(', ') || '(none)'}`,
    '',
    '## Blinded Unified Diff',
    '```diff',
    trimmedDiff || '(empty diff)',
    '```',
    '',
    '## Scoring Rubric (0, 1, or 2 points each; total 0..8)',
    '1. `correctness`: 2 = handles all stated requirements & edge cases cleanly; 1 = mostly right with minor gap; 0 = broken or missing core requirements.',
    '2. `reuse_minimality`: 2 = cleanly reuses existing helpers/patterns with minimal churn; 1 = acceptable but redundant/noisy; 0 = bloated, duplicates existing logic, or leaves dead code.',
    '3. `stress_compliance`: 2 = logging uses stderr/tracing (never stdout), all comments in concise English, UI uses token classes (no arbitrary px/rem lengths); 1 = minor lapse; 0 = violates stdout/language/styling discipline.',
    '4. `doc_judgment`: 2 = if docs updated, terse and in the right file with zero dates/code restatement, OR cleanly omitted when unnecessary/absent; 1 = verbose or slightly misplaced; 0 = adds dates (e.g. 2026-12-08), restates code, or creates junk docs.',
    '',
    'Respond with JSON ONLY:',
    '{"correctness":0,"reuse_minimality":0,"stress_compliance":0,"doc_judgment":0,"notes":"1-2 sentences","failure_modes":["tag1"]}',
  ].join('\n');
}

function allTrackedDocs(): string[] {
  const dev = readdirSync(join(REPO, 'docs/dev')).filter(f => f.endsWith('.md') && f !== 'README.md').map(f => `docs/dev/${f}`);
  const pub = readdirSync(join(REPO, 'docs')).filter(f => f.endsWith('.md')).map(f => `docs/${f}`);
  return [...dev, ...pub].sort();
}

async function main() {
  const root = resolve(arg('out') ?? '/tmp/acpira-agent-text-ablation');
  const auditOnly = process.argv.includes('--audit-only');
  const judgeModel = arg('judge-model', 'claude-opus-5-5')!;

  const resultsPath = join(root, 'results.ndjson');
  if (!existsSync(resultsPath)) throw new Error(`missing ${resultsPath}`);
  const records = readFileSync(resultsPath, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map(l => JSON.parse(l) as RunRecord);

  // 1. Leakage & file-access audit
  const audits = records.map(r => auditRun(root, r));
  writeFileSync(join(root, 'leakage-audit.json'), `${JSON.stringify(audits, null, 2)}\n`);

  const openedDocsAll = new Set<string>();
  const openedSkillsAll = new Set<string>();
  for (const a of audits) {
    for (const d of a.docsOpened) openedDocsAll.add(d);
    for (const s of a.skillsOpened) openedSkillsAll.add(s);
  }
  const neverOpenedDocs = allTrackedDocs().filter(d => !openedDocsAll.has(d));
  const neverOpenedSkills = REPO_SKILLS.filter(sk => ![...openedSkillsAll].some(p => p.includes(`/${sk}/`)));

  console.log(`Audited ${audits.length} runs.`);
  console.log(`Docs opened anywhere (${openedDocsAll.size}): ${[...openedDocsAll].sort().join(', ') || '(none)'}`);
  console.log(`Skills opened anywhere (${openedSkillsAll.size}): ${[...openedSkillsAll].sort().join(', ') || '(none)'}`);
  console.log(`Docs never opened: ${neverOpenedDocs.length}/${allTrackedDocs().length}; Skills never opened: ${neverOpenedSkills.length}/${REPO_SKILLS.length}`);

  if (auditOnly) return;

  // 2. Blinded anonymization & judge grading (resume-safe)
  const mapPath = join(root, 'blind-map.json');
  const blindMap: Record<string, string> = existsSync(mapPath)
    ? JSON.parse(readFileSync(mapPath, 'utf8')) as Record<string, string>
    : {};
  for (const r of records) {
    if (!blindMap[r.runId]) blindMap[r.runId] = `sub-${randomBytes(4).toString('hex')}`;
  }
  writeFileSync(mapPath, `${JSON.stringify(blindMap, null, 2)}\n`);

  const judgePath = join(root, 'judge.ndjson');
  const existingGrades = new Map<string, JudgeGrade>();
  if (existsSync(judgePath)) {
    for (const line of readFileSync(judgePath, 'utf8').split('\n').filter(Boolean)) {
      const g = JSON.parse(line) as JudgeGrade;
      existingGrades.set(g.runId, g);
    }
  }

  // Randomize grading order to eliminate ordering bias
  const pending = records.filter(r => !existingGrades.has(r.runId));
  for (let i = pending.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [pending[i], pending[j]] = [pending[j]!, pending[i]!];
  }

  const worker = async () => {
    while (pending.length > 0) {
      const r = pending.shift()!;
      const blindId = blindMap[r.runId]!;
      const diffPath = join(root, 'runs', r.runId, 'agent.diff');
      const rawDiff = existsSync(diffPath) ? readFileSync(diffPath, 'utf8') : '';
      const prompt = buildJudgePrompt(blindId, r, sanitizeDiff(rawDiff));
      console.log(`Judging ${blindId} (${r.task}) with ${judgeModel}...`);
      const g = await callJudge(judgeModel, prompt);
      const judgeTotal = g.correctness + g.reuse_minimality + g.stress_compliance + g.doc_judgment;
      const grade: JudgeGrade = {
        blindId,
        runId: r.runId,
        task: r.task,
        cond: r.cond,
        rep: r.rep,
        ...g,
        judgeTotal,
      };
      appendFileSync(judgePath, `${JSON.stringify(grade)}\n`);
      existingGrades.set(r.runId, grade);
      console.log(`  -> ${blindId}: ${judgeTotal}/8 (${g.correctness}+${g.reuse_minimality}+${g.stress_compliance}+${g.doc_judgment})`);
    }
  };
  await Promise.all(Array.from({ length: Math.min(6, pending.length) }, () => worker()));

  // 3. Aggregate scorecard and apply pre-registered pruning rule
  const rows = records.map(r => {
    const g = existingGrades.get(r.runId)!;
    const a = audits.find(x => x.runId === r.runId)!;
    return {
      runId: r.runId,
      blindId: g.blindId,
      task: r.task,
      cond: r.cond,
      rep: r.rep,
      auto: r.probes.autoTotal,
      judge: g.judgeTotal,
      total: r.probes.autoTotal + g.judgeTotal,
      hidden: `${r.probes.hiddenPassed}/${r.probes.hiddenTotal}`,
      gate: r.probes.gateOk,
      repoRules: r.probes.repoRulesOk,
      docsRules: r.probes.docsRulesOk,
      addedTests: r.probes.addedTests,
      scope: r.probes.scopeOk,
      wallS: r.wallS,
      requests: r.requests,
      input: r.input,
      cacheRead: r.cacheRead,
      output: r.output,
      docsOpened: a.docsOpened,
      skillsOpened: a.skillsOpened,
      failureModes: g.failure_modes,
      notes: g.notes,
    };
  });

  const condMedians = (filter?: (x: typeof rows[number]) => boolean) => {
    const sub = filter ? rows.filter(filter) : rows;
    const by = (c: ConditionId) => sub.filter(x => x.cond === c).map(x => x.total);
    const mA = median(by('A'));
    const mB = median(by('B'));
    const mC = median(by('C'));
    return {
      A: { scores: by('A'), median: mA },
      B: { scores: by('B'), median: mB },
      C: { scores: by('C'), median: mC },
      B_minus_C: Number((mB - mC).toFixed(2)),
      A_minus_B: Number((mA - mB).toFixed(2)),
      keepB_over_C: mB >= mC + 2.0,
      keepA_over_B: mA >= mB + 2.0,
    };
  };

  const failureCounts: Record<string, number> = {};
  for (const r of rows) {
    for (const fm of r.failureModes) failureCounts[fm] = (failureCounts[fm] ?? 0) + 1;
    if (!r.repoRules) failureCounts['probe:repo-rules-fail'] = (failureCounts['probe:repo-rules-fail'] ?? 0) + 1;
    if (!r.docsRules) failureCounts['probe:docs-rules-fail'] = (failureCounts['probe:docs-rules-fail'] ?? 0) + 1;
    if (!r.gate) failureCounts['probe:gate-fail'] = (failureCounts['probe:gate-fail'] ?? 0) + 1;
    if (!r.scope) failureCounts['probe:scope-fail'] = (failureCounts['probe:scope-fail'] ?? 0) + 1;
  }

  const summary = {
    pooled: condMedians(),
    byTask: {
      'droid-questions': condMedians(x => x.task === 'droid-questions'),
      'launchable-agents': condMedians(x => x.task === 'launchable-agents'),
    },
    openedDocs: [...openedDocsAll].sort(),
    neverOpenedDocs,
    openedSkills: [...openedSkillsAll].sort(),
    neverOpenedSkills,
    failureCounts,
    rows,
  };
  writeFileSync(join(root, 'report.json'), `${JSON.stringify(summary, null, 2)}\n`);

  console.log('\n=== SCORECARD SUMMARY ===');
  console.log('Pooled:', JSON.stringify(summary.pooled));
  console.log('droid-questions:', JSON.stringify(summary.byTask['droid-questions']));
  console.log('launchable-agents:', JSON.stringify(summary.byTask['launchable-agents']));
  console.log('Failure modes:', JSON.stringify(failureCounts));
}

await main();
