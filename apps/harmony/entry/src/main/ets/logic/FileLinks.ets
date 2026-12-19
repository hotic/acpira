// The workspace paths in Markdown (apps/ios Logic/FileLinks.swift, apps/android logic/FileLinks.kt).
const WEB_TLDS: string[] = ['com', 'org', 'net', 'io', 'edu', 'gov', 'cn', 'co', 'dev', 'info', 'xyz', 'me', 'ai'];

export class FileLink {
  path: string;
  line?: number;

  constructor(path: string, line?: number) {
    this.path = path;
    this.line = line;
  }

  /** The known directories need no engine read. Leave extensionless files such as Makefile alone. */
  isKnownDirectory(cwd: string): boolean {
    const name = this.path.replace(/\\/g, '/');
    const root = cwd.replace(/\\/g, '/');
    return name.endsWith('/') || name.endsWith('/.') || name.endsWith('/..') ||
      root === name || root.startsWith(name + '/');
  }
}

function isPath(path: string): boolean {
  if (/^(?:\.{0,2}\/|[a-zA-Z]:[\\/]|\\\\[^\\]+\\[^\\]+)/.test(path)) return true;
  if (/[\\/]/.test(path)) return path.startsWith('.') || /\.[a-zA-Z][\w-]*$/.test(path);
  const bare = /^[^\s/\\]+\.([a-zA-Z][\w-]{1,15})$/.exec(path);
  return bare !== null && !WEB_TLDS.includes(bare[1].toLowerCase());
}

/** Strip source line references before decoding file URLs: %23L2 can be part of the file name. */
export function fileTarget(text: string): FileLink | undefined {
  const raw = text.trim();
  if (raw.length === 0 || raw.startsWith('#') || /\s/.test(raw)) return undefined;
  if (raw.startsWith('acpira-file:')) {
    const path = /[?&]path=([^&]+)/.exec(raw);
    const line = /[?&]line=(\d+)/.exec(raw);
    if (path === null) return undefined;
    try {
      return new FileLink(decodeURIComponent(path[1]), line === null ? undefined : Number(line[1]));
    } catch (_) {
      return undefined;
    }
  }
  const url = /^file:/i.test(raw);
  let path = url ? raw.replace(/^file:(?:\/\/(?:localhost)?(?=\/))?/i, '') : raw;
  const suffix = /(?:#[Ll](\d+)(?:-\d+)?|:(\d+)(?:[–-]\d+)?(?::\d+)?)$/.exec(path);
  if (suffix !== null) path = path.slice(0, suffix.index);
  if (!url && /^[a-z][\w+.-]+:/i.test(path)) return undefined;
  if (url) {
    try {
      path = decodeURIComponent(path.replace(/^\/(?=[a-zA-Z]:)/, ''));
    } catch (_) {
      return undefined;
    }
  }
  if (!isPath(path)) return undefined;
  return new FileLink(path, suffix === null ? undefined : Number(suffix[1] ?? suffix[2]));
}
