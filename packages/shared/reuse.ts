import type { SessionView } from './transcript';

// postMessage hands the webview a freshly cloned SessionView on every push, so no
// subtree keeps its identity even when nothing in it changed. Walk the new value
// against the previous one and return the previous reference wherever the two are
// deep-equal; memoized turn / block components then skip unchanged history.
export function reuse<T>(previous: T, next: T): T {
  if (previous === next) return next;
  return reuseInner(previous, next, hasEnumerableObjectProto());
}

function hasEnumerableObjectProto(): boolean {
  for (const _ in Object.prototype) return true;
  return false;
}

function reuseInner<T>(previous: T, next: T, checkHasOwn: boolean): T {
  if (previous === next) return next;
  if (typeof previous !== 'object' || previous === null || typeof next !== 'object' || next === null) return next;
  if (Array.isArray(previous)) {
    if (!Array.isArray(next)) return next;
    const length = next.length;
    const prevLen = previous.length;
    let out: unknown[] | undefined = prevLen === length ? undefined : new Array(length);
    for (let i = 0; i < length; i++) {
      const after = next[i];
      if (after === undefined && !(i in next)) continue;
      if (i < prevLen) {
        const before = previous[i];
        const kept = before === after
          ? after
          : typeof before === 'object' && before !== null && typeof after === 'object' && after !== null
            ? reuseInner(before, after, checkHasOwn)
            : after;
        if (!out && kept !== before) {
          out = new Array(length);
          for (let j = 0; j < i; j++) {
            // Keep the incoming array's holes and the sign of its zeroes when copying.
            const nj = next[j];
            if (nj !== undefined || j in next) out[j] = previous[j] === 0 ? nj : previous[j];
          }
        }
        if (out) out[i] = kept;
      } else {
        out![i] = after;
      }
    }
    return (out ?? previous) as T;
  }
  if (Array.isArray(next)) return next;
  const pProto = Object.getPrototypeOf(previous);
  if (pProto !== Object.prototype && pProto !== null) return next;
  const nProto = Object.getPrototypeOf(next);
  if (nProto !== Object.prototype && nProto !== null) return next;
  const prevObj = previous as Record<string, unknown>;
  const nextObj = next as Record<string, unknown>;
  let keys = 0;
  let out: Record<string, unknown> | undefined;
  for (const key in nextObj) {
    if (checkHasOwn && !Object.hasOwn(nextObj, key)) continue;
    const before = prevObj[key];
    const after = nextObj[key];
    const kept = before === after
      ? after
      : typeof before === 'object' && before !== null && typeof after === 'object' && after !== null
        ? reuseInner(before, after, checkHasOwn)
        : after;
    if (!out && (kept !== before || (before === undefined && !Object.hasOwn(prevObj, key)))) {
      out = copyUnchangedKeys(prevObj, nextObj, checkHasOwn, key);
    }
    if (out) out[key] = kept;
    keys++;
  }
  if (out) return out as T;
  for (const key in prevObj) {
    if (checkHasOwn && !Object.hasOwn(prevObj, key)) continue;
    keys--;
  }
  return (keys === 0 ? previous : copyUnchangedKeys(prevObj, nextObj, checkHasOwn)) as T;
}

function copyUnchangedKeys(
  previous: Record<string, unknown>,
  next: Record<string, unknown>,
  checkHasOwn: boolean,
  until?: string,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const key in next) {
    if (key === until) break;
    if (checkHasOwn && !Object.hasOwn(next, key)) continue;
    const before = previous[key];
    // Strict equality treats signed zeroes as equal, but reuse returns the incoming zero.
    out[key] = before === 0 ? next[key] : before;
  }
  return out;
}

// `reuse` for a list whose entries carry an id (the session list): entries are matched by id instead of position, so a
// session added or removed at the top leaves every other entry its previous reference. The previous array comes back
// when nothing in it changed
export function reuseById<T extends { id: string }>(previous: readonly T[], next: T[]): T[] {
  if (previous === next) return next;
  const checkHasOwn = hasEnumerableObjectProto();
  const byId = new Map<string, T>();
  for (let i = 0; i < previous.length; i++) {
    const item = previous[i]!;
    byId.set(item.id, item);
  }
  let same = previous.length === next.length;
  const out = new Array<T>(next.length);
  for (let i = 0; i < next.length; i++) {
    const item = next[i]!;
    const old = byId.get(item.id);
    const kept = old === undefined ? item : reuseInner(old, item, checkHasOwn);
    if (same && kept !== previous[i]) same = false;
    out[i] = kept;
  }
  return same ? (previous as T[]) : out;
}

// Keep the newer snapshot when two session payloads race. Missing rev (LAB fixtures, first paint)
// always applies so an unversioned host still updates.
export function applySession(current: SessionView | undefined, next: SessionView): SessionView {
  if (current?.id === next.id && next.rev != null && current.rev != null && next.rev <= current.rev) return current;
  return current?.id === next.id ? reuse(current, next) : next;
}
