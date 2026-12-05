import { clsx, type ClassValue } from 'clsx';
import { extendTailwindMerge } from 'tailwind-merge';

// Numeric text tokens are font sizes, never colors. Keep text-2 with text-fg-2.
// `spacing` lists every --spacing-* key of the @theme block in styles/tokens.css (packages/ui/test/ui-classnames.test.ts checks it).
// Disable tailwind-merge's internal 500-entry cache in favor of the wider bounded two-generation cache below.
const merge = extendTailwindMerge({ cacheSize: 0, extend: { theme: {
  text: ['1', '2', '3', '4', 'mono'],
  radius: ['ctl-fill', 'tab-close', 'row-trail', 'code-copy'],
  spacing: ['row', 'row-dense', 'turn-actions-below', 'ctl', 'ctl-sm', 'send', 'lead', 'icon', 'icon-ctl', 'ctl-bleed', 'ctl-sm-bleed', 'bar-bleed', 'tick', 'pad', 'pad-y', 'page', 'page-gutter', 'dock', 'dock-gutter', 'chat-column', 'gap', 'gap-half', 'chip-gap', 'share-frame', 'share-mark-x', 'column-pad', 'list-gutter', 'dialog-gutter', 'code-output', 'code-line', 'diff-number', 'diff-sign', 'diff-gutter', 'diff-hunk', 'msg', 'msg-join', 'hdr', 'thumb', 'agent-image', 'widget-placeholder', 'widget-max', 'indent', 'hit', 'hit-end', 'term', 'install-log', 'command-x', 'command-y', 'command-after', 'pop', 'plan', 'question-body', 'plan-body', 'pop-sm', 'pop-md', 'pop-lg', 'pop-xl', 'project', 'host', 'unread-dot', 'session-time', 'subagent-pane', 'switch-track-h', 'switch-track-w', 'switch-thumb', 'switch-on', 'switch-off', 'switch-lg-h', 'switch-lg-w', 'switch-lg-pad', 'switch-lg-knob', 'switch-lg-on', 'subagent-mark', 'corner-b', 'composer-end', 'mark-overhang', 'draft-chip', 'search-line', 'row-trail', 'ctl-fill', 'tab-cap', 'card-corner', 'card-pad', 'card-bleed', 'composer-text'],
  shadow: ['card', 'pop'],
} } });

const CN_CACHE_LIMIT = 2048;
let cnCache: Record<string, string> = Object.create(null);
let cnPrevCache: Record<string, string> = Object.create(null);
let cnCacheSize = 0;

function cnStore(key: string, value: string): void {
  cnCache[key] = value;
  if (++cnCacheSize > CN_CACHE_LIMIT) {
    cnCacheSize = 0;
    cnPrevCache = cnCache;
    cnCache = Object.create(null);
  }
}

// A single ASCII token with no whitespace has nothing to conflict with or trim.
function mayNeedMerge(s: string): boolean {
  for (let i = 0; i < s.length; i++) {
    const code = s.charCodeAt(i);
    if (code <= 32 || code >= 127) return true;
  }
  return false;
}

function cachedMerge(joined: string): string {
  if (!joined) return '';
  let hit = cnCache[joined];
  if (hit !== undefined) return hit;
  hit = cnPrevCache[joined];
  if (hit !== undefined) {
    cnStore(joined, hit);
    return hit;
  }
  if (!mayNeedMerge(joined)) return joined;
  const out = merge(joined);
  cnStore(joined, out);
  return out;
}

export function cn(...inputs: ClassValue[]): string {
  const len = inputs.length;
  if (len === 0) return '';
  if (len === 1) {
    const first = inputs[0];
    if (!first) return '';
    return typeof first === 'string' ? cachedMerge(first) : cachedMerge(clsx(first));
  }
  let joined = '';
  for (let i = 0; i < len; i++) {
    const v = inputs[i];
    if (!v) continue;
    if (typeof v === 'string') joined = joined ? `${joined} ${v}` : v;
    else return cachedMerge(clsx(inputs));
  }
  return cachedMerge(joined);
}

// Base UI also accepts state-dependent classes; preserve that native API.
export function cnState<State>(base: ClassValue, custom?: string | ((state: State) => string | undefined)) {
  return typeof custom === 'function' ? (state: State) => cn(base, custom(state)) : cn(base, custom);
}
