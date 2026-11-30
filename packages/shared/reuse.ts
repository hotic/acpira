import type { SessionView } from './transcript';

// postMessage hands the webview a freshly cloned SessionView on every push, so no
// subtree keeps its identity even when nothing in it changed. Walk the new value
// against the previous one and return the previous reference wherever the two are
// deep-equal; memoized turn / block components then skip unchanged history.
export function reuse<T>(previous: T, next: T): T {
  if (previous === next) return next;
  if (Array.isArray(previous) && Array.isArray(next)) {
    const length = next.length;
    let out: unknown[] | undefined = previous.length === length ? undefined : new Array(length);
    for (let i = 0; i < length; i++) {
      if (!(i in next)) continue;
      const before = previous[i];
      const kept = i < previous.length ? reuse(before, next[i]) : next[i];
      if (!out && kept !== before) {
        out = new Array(length);
        for (let j = 0; j < i; j++) {
          // Keep the incoming array's holes and the sign of its zeroes when copying.
          if (j in next) out[j] = previous[j] === 0 ? next[j] : previous[j];
        }
      }
      if (out) out[i] = kept;
    }
    return (out ?? previous) as T;
  }
  if (!isPlainObject(previous) || !isPlainObject(next)) return next;
  let keys = 0;
  let out: Record<string, unknown> | undefined;
  for (const key in next) {
    if (!Object.hasOwn(next, key)) continue;
    const before = previous[key];
    const kept = reuse(before, next[key]);
    if (!out && (kept !== before || (before === undefined && !(key in previous)))) {
      out = copyUnchangedKeys(previous, next, key);
    }
    if (out) out[key] = kept;
    keys++;
  }
  if (out) return out as T;
  for (const key in previous) if (Object.hasOwn(previous, key)) keys--;
  return (keys === 0 ? previous : copyUnchangedKeys(previous, next)) as T;
}

function copyUnchangedKeys(previous: Record<string, unknown>, next: Record<string, unknown>, until?: string): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const key in next) {
    if (key === until) break;
    if (!Object.hasOwn(next, key)) continue;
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
  const byId = new Map(previous.map(item => [item.id, item]));
  let same = previous.length === next.length;
  const out = next.map((item, index) => {
    const old = byId.get(item.id);
    const kept = old === undefined ? item : reuse(old, item);
    if (kept !== previous[index]) same = false;
    return kept;
  });
  return same ? (previous as T[]) : out;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

// Keep the newer snapshot when two session payloads race. Missing rev (LAB fixtures, first paint)
// always applies so an unversioned host still updates.
export function applySession(current: SessionView | undefined, next: SessionView): SessionView {
  if (current?.id === next.id && next.rev != null && current.rev != null && next.rev <= current.rev) return current;
  return current?.id === next.id ? reuse(current, next) : next;
}
