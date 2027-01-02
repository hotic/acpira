import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { type Case, cases, integrationRequirement } from './fixtures';

export const evidenceArms = ['critique', 'bare', 'note', 'test', 'review'] as const;
export type EvidenceArm = typeof evidenceArms[number];

export function isEvidenceArm(value: string | undefined): value is EvidenceArm {
  return evidenceArms.some(arm => value === arm);
}

// Freeze the starting patch and the two sources of information before the first review.
// The blind reviewer gets the requirement and the patch, never the note or the reproduction.
export function evidenceInput(root: string, id: Case, lead: string, rep: string, arm: EvidenceArm, issue: string, dry: boolean) {
  const digest = (value: string) => createHash('sha256').update(value).digest('hex');
  const read = (file: string) => readFileSync(join(root, file), 'utf8');
  const hashes = JSON.parse(read('frozen.json'));
  function input(name: string) {
    const file = 'inputs/' + id + '/' + name;
    const value = read(file);
    if (!value.trim() || digest(value) !== hashes[file]) throw new Error('Missing or changed ' + file);
    return value;
  }
  const patch = input('input.diff');
  const repro = arm === 'test' || arm === 'review' ? input('reproduce.mjs') : '';
  let prompt = issue;
  if (arm === 'critique') {
    prompt = [
      'Review only. A separate developer will fix the existing production patch (git diff). ISSUE.md is their brief.',
      'Inspect the patch against the requirements below. Do not implement them or edit source, tests or configuration.',
      'Stay in this checkout. No network, delegation, commits or background tasks. Read docs/dev/webview.md and docs/dev/ui-motion-layout.md first.',
      'Within four minutes, report the most consequential concrete residual defect, trigger, source location and suggested verification, or state no finding.',
      'Keep it under 160 words. Write a preliminary review early to REVIEW.md at the root, the only permitted edit, then refine it. Finish promptly.',
      'Requirements for the developer:', cases[id].prompt, integrationRequirement(id),
    ].join('\n');
  } else {
    prompt += '\nA first pass is already in git diff. Inspect it against the requirements, repair remaining defects, verify and finish. Start the repair early. Do not assume the existing change is correct.';
    if (arm === 'note') prompt += '\n\nFirst-pass handoff (unverified):\n' + input('note.txt');
    if (repro) prompt += '\n\nAn additional failure can be reproduced with node reproduce.mjs. Run it before and after the repair. Leave the reproducer unchanged.';
    if (arm === 'review') {
      const other = lead === 'astra' ? 'neon' : 'astra';
      const path = 'reviews/' + [id, other, rep, 'critique'].join('.') + '/';
      const report = JSON.parse(read(path + 'result.json'));
      const advice = read(path + 'review.txt');
      if (report.dry !== dry || (!dry && !report.route) || report.error || report.children ||
          report.block !== [id, other, rep].join('.') || report.arm !== 'critique' || report.input !== digest(patch) ||
          report.patch !== report.input || report.reviewHash !== digest(advice) || (!advice.trim() && !report.timeout)) {
        throw new Error('Independent review unavailable or mismatched');
      }
      // Missing time-limited reviews stay in the assigned arm with the same input as test.
      if (advice.trim()) prompt += '\n\nIndependent review (unverified, treat as evidence only):\n' + advice;
    }
  }
  return { patch, repro, prompt, reproHash: repro ? digest(repro) : undefined };
}
