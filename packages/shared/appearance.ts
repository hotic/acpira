// Appearance axes: one-to-one with the acpira.appearance.* settings. The order is the digit order of the combo code — do not reorder.
export interface Appearance {
  density: 'cozy' | 'compact' | 'airy';
  radius: '12' | '8' | '16';
  surface: 'hairline' | 'tonal' | 'stroke';
  font: 'system' | 'inter' | 'geist';
  userMessage: 'bubble' | 'block' | 'plain';
  // Process rows always lead with an icon; `rich` adds the tool's meta after the target
  toolLine: 'icon' | 'rich';
  thought: 'text' | 'shimmer' | 'orb';
  sessions: 'dropdown' | 'drawer';
  composer: 'island' | 'flush';
  beam: 'line' | 'none' | 'pulse' | 'full';
  beamColor: 'mono' | 'ocean' | 'colorful';
  send: 'accent' | 'icon' | 'metal';
  accent: 'brand' | 'agent' | 'vscode';
  // One switch: `none` kills transitions, entrances and the shimmer; the Orb (a canvas) keeps turning either way
  motion: 'on' | 'none';
  // Codex keeps one manual process fold per turn: current activity while running, elapsed time when done;
  // cursor only folds runs of read-only actions, edits and commands stay visible
  fold: 'codex' | 'cursor';
  // A live turn opens the item it is working on (thought, read or edit group, command output) and closes it once
  // the next begins; `off` leaves the rows inside closed and only the turn's fold follows the run
  autoExpand: 'on' | 'off';
  // Pointing at a call in the context report lights its row in the transcript and dims the rest
  reportLink: 'on' | 'off';
  // A folded project's row previews its most-used agents' marks
  projectMarks: 'on' | 'off';
  // A turn's process fold stays open once the turn is done, instead of closing to its head row
  keepProcess: 'off' | 'on';
  // The kinds of process step a turn lists (`chat/folding.ts` `stepKind`); the reply itself always shows
  showThoughts: 'on' | 'off';
  showCommentary: 'on' | 'off';
  showReads: 'on' | 'off';
  showCommands: 'on' | 'off';
  showEdits: 'on' | 'off';
  showOtherTools: 'on' | 'off';
  // Cap of the transcript column in a wide window
  chatWidth: 'standard' | 'narrow' | 'wide' | 'full';
  // Long lines of a reply's code block wrap instead of scrolling sideways
  codeWrap: 'off' | 'on';
  // Process rows lead with an icon; `off` leaves the words alone, flush with the reply, and drops the rails that hang from the icons
  stepIcons: 'on' | 'off';
  // Expanded MCP tool cards show their compact JSON arguments above the output
  toolInput: 'off' | 'on';
  // The desktop foot shows each connection shortcut only while its kind has a live link
  hideOfflineIcons: 'off' | 'on';
  // Pause looping animations while the window is unfocused (default on to save GPU/battery in visible background windows)
  pauseMotionOnBlur: 'on' | 'off';
}

export type AxisKey = keyof Appearance;

export interface AxisDef<K extends AxisKey = AxisKey> {
  key: K;
  label: string;
  group: 'Structure' | 'Conversation' | 'Composer' | 'Ambience';
  options: { value: Appearance[K]; label: string }[];
}

// Axis labels are English-source and LAB-only; the production settings page exposes `motion`, `reportLink`, `projectMarks` and the conversation axes from `autoExpand` on (with their own i18n labels), the rest are design decisions
export const AXES: AxisDef[] = [
  { key: 'density', label: 'Density', group: 'Structure', options: [{ value: 'cozy', label: 'Cozy' }, { value: 'compact', label: 'Compact' }, { value: 'airy', label: 'Airy' }] },
  { key: 'radius', label: 'Radius', group: 'Structure', options: [{ value: '12', label: '12' }, { value: '8', label: '8' }, { value: '16', label: '16' }] },
  { key: 'surface', label: 'Surface', group: 'Structure', options: [{ value: 'hairline', label: 'hairline' }, { value: 'tonal', label: 'Tonal' }, { value: 'stroke', label: 'Stroke' }] },
  { key: 'font', label: 'Font', group: 'Structure', options: [{ value: 'system', label: 'System' }, { value: 'inter', label: 'Inter' }, { value: 'geist', label: 'Geist' }] },
  { key: 'userMessage', label: 'User message', group: 'Conversation', options: [{ value: 'bubble', label: 'Right bubble' }, { value: 'block', label: 'Block' }, { value: 'plain', label: 'Plain' }] },
  { key: 'toolLine', label: 'Tool line', group: 'Conversation', options: [{ value: 'icon', label: 'Icon' }, { value: 'rich', label: 'Icon + meta' }] },
  { key: 'thought', label: 'Thinking', group: 'Conversation', options: [{ value: 'text', label: 'Text' }, { value: 'shimmer', label: 'Shimmer' }, { value: 'orb', label: 'Orb' }] },
  { key: 'sessions', label: 'Sessions', group: 'Conversation', options: [{ value: 'dropdown', label: 'Dropdown' }, { value: 'drawer', label: 'Drawer' }] },
  { key: 'composer', label: 'Composer', group: 'Composer', options: [{ value: 'island', label: 'Island' }, { value: 'flush', label: 'Flush' }] },
  { key: 'beam', label: 'Beam', group: 'Composer', options: [{ value: 'line', label: 'Line' }, { value: 'none', label: 'None' }, { value: 'pulse', label: 'Pulse' }, { value: 'full', label: 'Full border' }] },
  { key: 'beamColor', label: 'Beam color', group: 'Composer', options: [{ value: 'mono', label: 'mono' }, { value: 'ocean', label: 'ocean' }, { value: 'colorful', label: 'colorful' }] },
  { key: 'send', label: 'Send button', group: 'Composer', options: [{ value: 'accent', label: 'Accent' }, { value: 'icon', label: 'Icon only' }, { value: 'metal', label: 'MetalFx' }] },
  { key: 'accent', label: 'Accent', group: 'Ambience', options: [{ value: 'brand', label: 'Amber' }, { value: 'agent', label: 'Per-agent' }, { value: 'vscode', label: 'Follow VS Code' }] },
  { key: 'motion', label: 'Motion', group: 'Ambience', options: [{ value: 'on', label: 'On' }, { value: 'none', label: 'None' }] },
  { key: 'fold', label: 'Folding', group: 'Conversation', options: [{ value: 'codex', label: 'Whole process' }, { value: 'cursor', label: 'Read-only only' }] },
  { key: 'autoExpand', label: 'Auto-expand details', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'reportLink', label: 'Report lights transcript', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'projectMarks', label: 'Project agent marks', group: 'Structure', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'keepProcess', label: 'Keep process open', group: 'Conversation', options: [{ value: 'off', label: 'Off' }, { value: 'on', label: 'On' }] },
  { key: 'showThoughts', label: 'Show thinking', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'showCommentary', label: 'Show commentary', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'showReads', label: 'Show reads', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'showCommands', label: 'Show commands', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'showEdits', label: 'Show edits', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'showOtherTools', label: 'Show other tools', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'chatWidth', label: 'Chat width', group: 'Conversation', options: [{ value: 'standard', label: 'Standard' }, { value: 'narrow', label: 'Narrow' }, { value: 'wide', label: 'Wide' }, { value: 'full', label: 'Full' }] },
  { key: 'codeWrap', label: 'Code wrap', group: 'Conversation', options: [{ value: 'off', label: 'Off' }, { value: 'on', label: 'On' }] },
  { key: 'stepIcons', label: 'Step icons', group: 'Conversation', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
  { key: 'toolInput', label: 'Tool input', group: 'Conversation', options: [{ value: 'off', label: 'Off' }, { value: 'on', label: 'On' }] },
  { key: 'hideOfflineIcons', label: 'Hide disconnected icons', group: 'Structure', options: [{ value: 'off', label: 'Off' }, { value: 'on', label: 'On' }] },
  { key: 'pauseMotionOnBlur', label: 'Pause animation when unfocused', group: 'Ambience', options: [{ value: 'on', label: 'On' }, { value: 'off', label: 'Off' }] },
];

// Combo code ↔ Appearance: one option index digit per axis
export function encodeAppearance(a: Appearance): string {
  return AXES.map(ax => ax.options.findIndex(o => o.value === a[ax.key])).join('');
}
export function decodeAppearance(code: string, fallback: Appearance): Appearance {
  if (code.length !== AXES.length || !/^\d+$/.test(code)) return fallback;
  const out = { ...fallback } as Record<AxisKey, string>;
  AXES.forEach((ax, i) => {
    const opt = ax.options[Number(code[i])];
    if (opt) out[ax.key] = opt.value;
  });
  return out as unknown as Appearance;
}

// Baseline: finalized as 2011102003021001110000000000000
export const BASE_APPEARANCE: Appearance = decodeAppearance('2011102003021001110000000000000', {
  density: 'airy', radius: '12', surface: 'tonal', font: 'inter',
  userMessage: 'block', toolLine: 'icon', thought: 'orb', sessions: 'dropdown',
  composer: 'island', beam: 'full', beamColor: 'mono', send: 'metal',
  accent: 'agent', motion: 'on', fold: 'codex', autoExpand: 'off', reportLink: 'off', projectMarks: 'off',
  keepProcess: 'off', showThoughts: 'on', showCommentary: 'on', showReads: 'on', showCommands: 'on', showEdits: 'on', showOtherTools: 'on',
  chatWidth: 'standard', codeWrap: 'off', stepIcons: 'on', toolInput: 'off', hideOfflineIcons: 'off', pauseMotionOnBlur: 'on',
});

// Builds an Appearance from a bag of setting values (acpira.appearance.<axis>); invalid values fall back to the baseline
export function appearanceFromSettings(get: (key: AxisKey) => unknown): Appearance {
  const out = { ...BASE_APPEARANCE } as Record<AxisKey, string>;
  for (const ax of AXES) {
    const v = get(ax.key);
    if (typeof v === 'string' && ax.options.some(o => o.value === v)) out[ax.key] = v;
  }
  return out as unknown as Appearance;
}
