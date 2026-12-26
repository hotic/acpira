// Session links: `acpira://session/<id>` is the canonical form (tool results, IDEA, the harness); the VS Code shell injects a
// clickable base (`vscode://hotic.acpira/session/`, `cursor://…`) the page copies instead. Optional query parameters locate a
// turn (`?turn=5`, `?turn=5-7`) and an excerpt inside it (`?turn=5&text=…&end=…`). Parsing is plain string work so the
// Rust mirror (acpira_shared::session_links) and the mobile mirrors agree on every case of test/fixtures/session-links.json

export const SESSION_LINK_PREFIX = 'acpira://session/';

const RESERVED = new Set(['index', 'prefs', 'categories', 'trash']);
export const MAX_EXCERPT_CHARS = 200;
const SHORT_EXCERPT_CHARS = 64;
const ANCHOR_EXCERPT_CHARS = 32;
const ANCHOR_WORD_MIN = 18;
const MAX_U32 = 0xffff_ffff;

/** Optional position inside a session link (`?turn=5`, `?turn=5-7`, `?turn=5&text=…&end=…`) */
export interface SessionLocator {
  /** 1-based turn number as TurnCounter / read_session counts it */
  turn?: number;
  /** Inclusive 1-based end turn when a range is named; always strictly greater than `turn` */
  to?: number;
  /** Whitespace-collapsed excerpt text (or its leading anchor when `end` is also present) */
  text?: string;
  /** Trailing anchor when a long excerpt was shortened to start + end */
  end?: string;
}

/** A parsed session link: its session id and any optional turn / excerpt locator */
export interface ParsedSessionLink extends SessionLocator {
  id: string;
}

/** A session id names files under the store root: ASCII letters, digits, `_` and `-` only (TranscriptStore's is_session_id) */
export function isSessionId(id: string): boolean {
  return /^[A-Za-z0-9_-]+$/.test(id) && !RESERVED.has(id);
}

function cleanExcerpt(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const collapsed = raw.trim().replace(/\s+/g, ' ');
  if (!collapsed) return undefined;
  const chars = [...collapsed];
  const capped = chars.length > MAX_EXCERPT_CHARS ? chars.slice(0, MAX_EXCERPT_CHARS).join('').trim() : collapsed;
  return capped || undefined;
}

const B64URL_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder('utf-8', { fatal: true });

/** Unpadded RFC 4648 Base64URL encoding: strictly `[A-Za-z0-9-_]`, surviving VS Code URI query pre-decoding and Markdown */
function encodeB64Url(value: string): string {
  const bytes = utf8Encoder.encode(value);
  let out = '';
  for (let i = 0; i < bytes.length; i += 3) {
    const b0 = bytes[i]!;
    const b1 = i + 1 < bytes.length ? bytes[i + 1]! : 0;
    const b2 = i + 2 < bytes.length ? bytes[i + 2]! : 0;
    out += B64URL_ALPHABET[b0 >> 2];
    out += B64URL_ALPHABET[((b0 & 0x03) << 4) | (b1 >> 4)];
    if (i + 1 < bytes.length) out += B64URL_ALPHABET[((b1 & 0x0f) << 2) | (b2 >> 6)];
    if (i + 2 < bytes.length) out += B64URL_ALPHABET[b2 & 0x3f];
  }
  return out;
}

function b64UrlVal(code: number): number {
  if (code >= 0x41 && code <= 0x5a) return code - 0x41;
  if (code >= 0x61 && code <= 0x7a) return code - 0x61 + 26;
  if (code >= 0x30 && code <= 0x39) return code - 0x30 + 52;
  if (code === 0x2d) return 62;
  if (code === 0x5f) return 63;
  return -1;
}

function decodeB64Url(raw: string): string | undefined {
  if (!raw || raw.length % 4 === 1) return undefined;
  const out = new Uint8Array(Math.floor((raw.length * 3) / 4));
  let len = 0;
  for (let i = 0; i < raw.length; i += 4) {
    const rem = raw.length - i;
    const a = b64UrlVal(raw.charCodeAt(i));
    const b = b64UrlVal(raw.charCodeAt(i + 1));
    if (a < 0 || b < 0) return undefined;
    if (rem === 2) {
      if ((b & 0x0f) !== 0) return undefined;
      out[len++] = (a << 2) | (b >> 4);
      break;
    }
    const c = b64UrlVal(raw.charCodeAt(i + 2));
    if (c < 0) return undefined;
    if (rem === 3) {
      if ((c & 0x03) !== 0) return undefined;
      out[len++] = (a << 2) | (b >> 4);
      out[len++] = ((b & 0x0f) << 4) | (c >> 2);
      break;
    }
    const d = b64UrlVal(raw.charCodeAt(i + 3));
    if (d < 0) return undefined;
    out[len++] = (a << 2) | (b >> 4);
    out[len++] = ((b & 0x0f) << 4) | (c >> 2);
    out[len++] = ((c & 0x03) << 6) | d;
  }
  try {
    return utf8Decoder.decode(out.subarray(0, len));
  } catch {
    return undefined;
  }
}

function decodeQueryValue(raw: string): string | undefined {
  try {
    return decodeURIComponent(raw.replace(/\+/g, '%20'));
  } catch {
    return undefined;
  }
}

function parsePositiveU32(raw: string): number | undefined {
  if (!/^\d+$/.test(raw)) return undefined;
  const n = Number(raw);
  return Number.isSafeInteger(n) && n >= 1 && n <= MAX_U32 ? n : undefined;
}

function parseTurnParam(raw: string): { turn: number; to?: number } | undefined {
  const dash = raw.indexOf('-');
  if (dash < 0) {
    const turn = parsePositiveU32(raw);
    return turn !== undefined ? { turn } : undefined;
  }
  const a = parsePositiveU32(raw.slice(0, dash));
  const b = parsePositiveU32(raw.slice(dash + 1));
  if (a === undefined || b === undefined) return undefined;
  const lo = Math.min(a, b);
  const hi = Math.max(a, b);
  return hi > lo ? { turn: lo, to: hi } : { turn: lo };
}

function parseQuery(query: string): SessionLocator {
  let turnRaw: string | undefined;
  let t64Raw: string | undefined;
  let textRaw: string | undefined;
  let e64Raw: string | undefined;
  let endRaw: string | undefined;
  for (const part of query.split('&')) {
    if (!part) continue;
    const eq = part.indexOf('=');
    const key = eq < 0 ? part : part.slice(0, eq);
    const val = eq < 0 ? '' : part.slice(eq + 1);
    if (key === 'turn' && turnRaw === undefined) turnRaw = val;
    else if (key === 't64' && t64Raw === undefined) t64Raw = val;
    else if (key === 'text' && textRaw === undefined) textRaw = val;
    else if (key === 'e64' && e64Raw === undefined) e64Raw = val;
    else if (key === 'end' && endRaw === undefined) endRaw = val;
  }
  const turn = turnRaw !== undefined ? parseTurnParam(turnRaw) : undefined;
  const text = (t64Raw !== undefined ? cleanExcerpt(decodeB64Url(t64Raw)) : undefined)
    ?? (textRaw !== undefined ? cleanExcerpt(decodeQueryValue(textRaw)) : undefined);
  const end = text !== undefined
    ? ((e64Raw !== undefined ? cleanExcerpt(decodeB64Url(e64Raw)) : undefined)
      ?? (endRaw !== undefined ? cleanExcerpt(decodeQueryValue(endRaw)) : undefined))
    : undefined;
  return {
    ...(turn ? turn : {}),
    ...(text !== undefined ? { text } : {}),
    ...(end !== undefined ? { end } : {}),
  };
}

/** Normalize a locator: drops invalid values (`turn < 1`, `to <= turn`, empty text, `end` without `text`) */
export function normalizeSessionLocator(locator?: SessionLocator): SessionLocator {
  if (!locator) return {};
  const valid = (n?: number) => (n !== undefined && Number.isSafeInteger(n) && n >= 1 && n <= MAX_U32 ? n : undefined);
  const a = valid(locator.turn);
  const b = valid(locator.to);
  let turn: number | undefined;
  let to: number | undefined;
  if (a !== undefined) {
    if (b !== undefined) {
      turn = Math.min(a, b);
      const hi = Math.max(a, b);
      if (hi > turn) to = hi;
    } else {
      turn = a;
    }
  }
  const text = cleanExcerpt(locator.text);
  const end = text !== undefined ? cleanExcerpt(locator.end) : undefined;
  return {
    ...(turn !== undefined ? { turn } : {}),
    ...(to !== undefined ? { to } : {}),
    ...(text !== undefined ? { text } : {}),
    ...(end !== undefined ? { end } : {}),
  };
}

export function hasSessionLocator(locator?: SessionLocator): boolean {
  const norm = normalizeSessionLocator(locator);
  return norm.turn !== undefined || norm.text !== undefined;
}

/** Canonical query string without leading `?`, or empty when no locator fields survive normalization */
export function sessionLocatorQuery(locator?: SessionLocator): string {
  const norm = normalizeSessionLocator(locator);
  const parts: string[] = [];
  if (norm.turn !== undefined) {
    parts.push(norm.to !== undefined ? `turn=${norm.turn}-${norm.to}` : `turn=${norm.turn}`);
  }
  if (norm.text !== undefined) {
    parts.push(`t64=${encodeB64Url(norm.text)}`);
    if (norm.end !== undefined) parts.push(`e64=${encodeB64Url(norm.end)}`);
  }
  return parts.join('&');
}

/** Build a compact excerpt locator from selected text inside an optional 1-based turn: short selections stay whole,
 *  longer ones store a word-aligned start and end anchor */
export function excerptLocator(turn: number | undefined, selectedText: string): SessionLocator {
  const collapsed = selectedText.trim().replace(/\s+/g, ' ');
  const base: SessionLocator = turn !== undefined ? { turn } : {};
  if (!collapsed) return normalizeSessionLocator(base);
  const chars = [...collapsed];
  if (chars.length <= SHORT_EXCERPT_CHARS) return normalizeSessionLocator({ ...base, text: collapsed });
  let start = chars.slice(0, ANCHOR_EXCERPT_CHARS).join('');
  const lastSpace = start.lastIndexOf(' ');
  if (lastSpace >= ANCHOR_WORD_MIN) start = start.slice(0, lastSpace);
  let end = chars.slice(-ANCHOR_EXCERPT_CHARS).join('');
  const firstSpace = end.indexOf(' ');
  if (firstSpace >= 0 && end.length - firstSpace - 1 >= ANCHOR_WORD_MIN) end = end.slice(firstSpace + 1);
  return normalizeSessionLocator({ ...base, text: start, end });
}

/** The link for a session; `base` ends with `/session/` (the page's injected base or the canonical prefix) */
export function sessionLink(id: string, base: string = SESSION_LINK_PREFIX, locator?: SessionLocator): string {
  const q = sessionLocatorQuery(locator);
  return q ? `${base}${id}?${q}` : base + id;
}

// Surrounding `<…>` or backticks are what models and chat clients wrap links in
function unwrap(input: string): string {
  const s = input.trim();
  if (s.length >= 2 && ((s.startsWith('<') && s.endsWith('>')) || (s.startsWith('`') && s.endsWith('`')))) return s.slice(1, -1).trim();
  return s;
}

/** Parse a session link into its session id and any optional turn / excerpt locator (`?turn=5`, `?turn=5-7`, `?turn=5&text=…&end=…`).
 *  Bare ids are not links */
export function parseSessionLink(href: string): ParsedSessionLink | undefined {
  const unwrapped = unwrap(href);
  const hash = unwrapped.indexOf('#');
  const beforeHash = hash < 0 ? unwrapped : unwrapped.slice(0, hash);
  const qmark = beforeHash.indexOf('?');
  let s = qmark < 0 ? beforeHash : beforeHash.slice(0, qmark);
  const query = qmark < 0 ? undefined : beforeHash.slice(qmark + 1);
  if (s.endsWith('/')) s = s.slice(0, -1);
  const m = /^([A-Za-z][A-Za-z0-9+.-]*):\/\/(.*)$/.exec(s);
  if (!m) return undefined;
  const scheme = m[1]!.toLowerCase();
  const rest = m[2]!;
  const slash = rest.indexOf('/');
  const authority = slash < 0 ? rest : rest.slice(0, slash);
  const path = slash < 0 ? '' : rest.slice(slash);
  let id: string | undefined;
  if (scheme === 'acpira' && authority.toLowerCase() === 'session') {
    const candidate = path.slice(1);
    if (isSessionId(candidate)) id = candidate;
  } else {
    // `/session/` must sit in the path, and "acpira" anywhere before it (scheme, authority or an earlier path segment)
    const at = path.lastIndexOf('/session/');
    if (at >= 0) {
      const candidate = path.slice(at + '/session/'.length);
      const before = `${scheme}://${authority}${path.slice(0, at)}`.toLowerCase();
      if (isSessionId(candidate) && before.includes('acpira')) id = candidate;
    }
  }
  if (!id) return undefined;
  return { id, ...(query !== undefined ? parseQuery(query) : {}) };
}

/** The session a link points at: `acpira://session/<id>`, or any `scheme://…/session/<id>` with "acpira" before the path's end
 *  (`vscode://hotic.acpira/session/<id>`); query, fragment and one trailing slash are ignored. Bare ids are not links */
export function sessionIdOfLink(href: string): string | undefined {
  return parseSessionLink(href)?.id;
}

/** A session reference as a tool or the composer takes it: a link (with optional locator), else a bare id */
export function parseSessionRef(input: string): ParsedSessionLink | undefined {
  const s = unwrap(input);
  return parseSessionLink(s) ?? (isSessionId(s) ? { id: s } : undefined);
}

/** A session reference as a tool or the composer takes it: a link, else a bare id */
export function sessionRefId(input: string): string | undefined {
  return parseSessionRef(input)?.id;
}

/** Format a session turn tag `(#5)` or `(#5-7)` for attachment chips (mirrors selection's `(12-19)`). */
export function sessionTurnTag(locator: Pick<SessionLocator, 'turn' | 'to'>): string | undefined {
  const norm = normalizeSessionLocator(locator);
  if (norm.turn === undefined) return undefined;
  return norm.to !== undefined ? `(#${norm.turn}-${norm.to})` : `(#${norm.turn})`;
}

// 1-based round numbering matching Rust's TurnCounter (acpira-shared/src/transcript/turns.rs):
// one typed user message plus its agent replies is one round; automatic user turns stay in the current round;
// an agent turn not preceded by a user turn opens a round of its own.
export interface TurnLike {
  readonly role: string;
  readonly auto?: boolean;
}

export interface EarlierRoundState {
  readonly turns?: number;
  readonly blocks?: number;
  readonly rounds?: number;
  readonly afterUser?: boolean;
}

/** 1-based round number for each turn in `turns`, resuming from `earlier.rounds` / `earlier.afterUser` when windowed */
export function roundNumbers(turns: readonly TurnLike[], earlier?: Pick<EarlierRoundState, 'rounds' | 'afterUser'>): number[] {
  let n = earlier?.rounds ?? 0;
  let afterUser = earlier?.afterUser ?? false;
  return turns.map(turn => {
    if (turn.role === 'user') {
      if (!turn.auto || n === 0) n += 1;
      afterUser = true;
    } else {
      if (!afterUser || n === 0) n += 1;
      afterUser = false;
    }
    return n;
  });
}

/** 1-based round number of session-wide `turnIndex` (or `earlier.prompt`), if present in the loaded window */
export function roundOfTurn(
  turns: readonly TurnLike[],
  turnIndex: number,
  earlier?: EarlierRoundState & { readonly prompt?: { readonly index: number; readonly round?: number } },
): number | undefined {
  const offset = earlier?.turns ?? 0;
  // An older engine without `earlier.rounds` cannot report session-wide round numbers once the head is trimmed
  if (offset > 0 && earlier?.rounds === undefined) return undefined;
  if (earlier?.prompt && turnIndex === earlier.prompt.index) {
    // Use the exact round carried for the lead prompt; never guess `earlier.rounds`, which may include later agent rounds
    return earlier.prompt.round;
  }
  const local = turnIndex - offset;
  if (!Number.isInteger(local) || local < 0 || local >= turns.length) return undefined;
  return roundNumbers(turns, earlier)[local];
}

/** Whether 1-based `round` (its prompt and every block) is completely loaded in the current window */
export function isRoundLoaded(round: number, turns: readonly TurnLike[], earlier?: EarlierRoundState): boolean {
  if (!earlier || ((earlier.turns ?? 0) === 0 && (earlier.blocks ?? 0) === 0)) return true;
  if ((earlier.turns ?? 0) > 0 && earlier.rounds === undefined) return false;
  const before = earlier.rounds ?? 0;
  if (round <= before) return false;
  if ((earlier.blocks ?? 0) > 0 && turns.length > 0) {
    const first = roundNumbers([turns[0]!], earlier)[0];
    if (first === round) return false;
  }
  return true;
}

/** Session-wide turn indices belonging to 1-based `round` (or inclusive range `round..=to`) in the loaded window */
export function turnIndicesOfRound(
  round: number,
  turns: readonly TurnLike[],
  earlier?: EarlierRoundState,
  to?: number,
): number[] {
  const offset = earlier?.turns ?? 0;
  // Never map round numbers against a trimmed window whose pre-window round count is unknown
  if (offset > 0 && earlier?.rounds === undefined) return [];
  const hi = to !== undefined && to > round ? to : round;
  const nums = roundNumbers(turns, earlier);
  const out: number[] = [];
  for (let i = 0; i < nums.length; i++) {
    const r = nums[i]!;
    if (r >= round && r <= hi) out.push(offset + i);
  }
  return out;
}

// Acpira's session tools (`acpira mcp` search_sessions / read_session), recognized host-side across the adapters' namings and
// carried in verbKey. Their target is the session as its canonical link first when the call names one, then a read's turn
// range (`3-5`, `3-`, `-5`) or a search's query (normalize.rs session_tool_target)
export function isSessionTool(block: { verbKey?: string }): boolean {
  return block.verbKey === 'verb.searchSessions' || block.verbKey === 'verb.readSession';
}

export function splitSessionTarget(target: string | undefined): { id?: string; rest?: string } {
  const text = (target ?? '').trim();
  const space = text.indexOf(' ');
  const head = space < 0 ? text : text.slice(0, space);
  const id = sessionIdOfLink(head);
  const rest = (id ? (space < 0 ? '' : text.slice(space + 1)) : text).trim();
  return { ...(id ? { id } : {}), ...(rest ? { rest } : {}) };
}

// What a read_session call read, from its range (`3-5`, `3-`, `-5`): no range is the session's outline, an open range
// runs to the last turn, and a closed one lists its turns unless it is too long to list (`span`)
export type SessionRead =
  | { type: 'outline' }
  | { type: 'turns'; turns: number[] }
  | { type: 'from'; from: number }
  | { type: 'span'; from: number; to: number };

export const LISTED_TURNS = 20;

export function sessionRead(range: string | undefined): SessionRead {
  const m = /^(\d*)-(\d*)$/.exec(range ?? '');
  if (!m || (!m[1] && !m[2])) return { type: 'outline' };
  const from = m[1] ? Number(m[1]) : 1;
  if (!m[2]) return { type: 'from', from };
  const lo = Math.min(from, Number(m[2]));
  const hi = Math.max(from, Number(m[2]));
  return hi - lo < LISTED_TURNS ? { type: 'turns', turns: Array.from({ length: hi - lo + 1 }, (_, i) => lo + i) } : { type: 'span', from: lo, to: hi };
}
