import { Block } from '../wire/Blocks';
import { t } from '../store/L10n';

// chat/computerTools.ts, as apps/ios AcpiraUI/Logic/ComputerTools.swift and apps/android logic/ComputerTools.kt port it:
// Acpira's computer-use rows (engine `computer_tool_target`). The target is the app the call went to, and an act's target
// has a second line saying what its steps did, in the driver's `> ` line format: `click "Select", type "hello"`. Each
// step is a verb, then what it acted on as a JSON string when there is something to name

const COMPUTER_ICONS: Map<string, string> = new Map<string, string>([
  ['verb.computerApps', 'layoutGrid'],
  ['verb.computerObserve', 'scanEye'],
  ['verb.computerAct', 'mousePointerClick'],
  ['verb.computerSee', 'camera'],
]);

export function isComputerTool(b: Block): boolean {
  return b.verbKey !== undefined && COMPUTER_ICONS.has(b.verbKey);
}

export function computerIcon(b: Block): string {
  return COMPUTER_ICONS.get(b.verbKey ?? '') ?? 'mousePointerClick';
}

function targetLine(b: Block, at: number): string {
  const lines = (b.target ?? '').split('\n');
  return at < lines.length ? lines[at] : '';
}

/** The app a call went to; computer_apps names none ('') */
export function computerApp(b: Block): string {
  return targetLine(b, 0);
}

export class ComputerStep {
  verb: string = '';
  /** What the step acted on; undefined when it names nothing */
  what: string | undefined = undefined;
}

const STEP = /\s*([a-z_]+)(?: ("(?:[^"\\]|\\.)*"))?\s*(?:,|$)/y;

export function computerSteps(b: Block): ComputerStep[] {
  const line = targetLine(b, 1);
  const steps: ComputerStep[] = [];
  STEP.lastIndex = 0;
  while (STEP.lastIndex < line.length) {
    const at = STEP.lastIndex;
    const m = STEP.exec(line);
    if (m === null || STEP.lastIndex === at) {
      return [];
    }
    const step = new ComputerStep();
    step.verb = m[1];
    const raw: string | undefined = m[2];
    if (raw !== undefined) {
      try {
        step.what = JSON.parse(raw) as string;
      } catch (e) {
        step.what = raw;
      }
    }
    steps.push(step);
  }
  return steps;
}

/** A free-form step description on the second line when the call does not use structured step tokens (e.g. Codex cua_repl) */
export function computerNote(b: Block): string {
  const line = targetLine(b, 1).trim();
  return line.length > 0 && computerSteps(b).length === 0 ? line : '';
}

const STEP_KEYS: Map<string, string> = new Map<string, string>([
  ['click', 'computer.click'],
  ['double_click', 'computer.doubleClick'],
  ['right_click', 'computer.rightClick'],
  ['type', 'computer.type'],
  ['set', 'computer.set'],
  ['key', 'computer.key'],
  ['scroll', 'computer.scroll'],
  ['menu', 'computer.menu'],
  ['wait', 'computer.wait'],
]);

/** Keys as a keyboard prints them: ctrl+shift+a reads Ctrl+Shift+A */
function keyName(keys: string): string {
  return keys.split('+').map((k: string) => k.charAt(0).toUpperCase() + k.slice(1)).join('+');
}

/** An act's steps as plain text, with no quotes around what they acted on: 点击 选择、输入 hello、按 Ctrl+A; '' without steps */
export function computerStepsLabel(b: Block): string {
  return computerSteps(b).map((step: ComputerStep) => {
    const key = STEP_KEYS.get(step.verb);
    const verb = key !== undefined ? t(key) : step.verb;
    if (step.what === undefined) {
      return verb;
    }
    return `${verb} ${step.verb === 'key' ? keyName(step.what) : step.what}`;
  }).join(t('turns.nameSep'));
}

/** One call inside a run on the same app: what that call did */
export function computerEntryLabel(b: Block): string {
  if (b.verbKey === 'verb.computerObserve') {
    return t('computer.observeEntry');
  }
  if (b.verbKey === 'verb.computerSee') {
    return t('computer.seeEntry');
  }
  const note = computerNote(b);
  if (note.length > 0) {
    return note;
  }
  const steps = computerStepsLabel(b);
  return steps.length > 0 ? steps : t('verb.computerAct');
}
