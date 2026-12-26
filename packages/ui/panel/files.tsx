import type { GitMark, ScmMediaKind } from '@acpira/shared/protocol';
import { parseRemoteFolder } from '@acpira/shared/remote';
import { File, FileCode2, FileJson, FileMusic, FileText, FileVideo, Image as ImageIcon } from 'lucide-react';
import { normalizeAbsolutePath } from '../markdown/fileLinks';
import { cn } from '../ui/cn';

// Small pieces the tree, the viewer and the review share

export const nameOf = (path: string) => path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1);
export const dirOf = (path: string) => {
  const cut = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  return cut >= 0 ? path.slice(0, cut) : '';
};

// The absolute path of `rel` under the project folder, in the folder's own separators
export function absPath(root: string, rel: string): string {
  if (/^([a-z]:)?[\\/]/i.test(rel)) return normalizeAbsolutePath(rel);
  const sep = root.includes('\\') && !root.includes('/') ? '\\' : '/';
  return normalizeAbsolutePath(`${root.replace(/[\\/]+$/, '')}${sep}${sep === '\\' ? rel.replace(/\//g, '\\') : rel}`);
}

// `path` (absolute, as a tool call names it) relative to the project folder, undefined when outside it
export function relPath(root: string, path: string): string | undefined {
  const slashed = (p: string) => normalizeAbsolutePath(p).replace(/\\/g, '/');
  const base = slashed(root).replace(/\/+$/, '');
  const p = slashed(path);
  const windows = /^[a-z]:/i.test(base);
  const inside = windows ? p.toLowerCase().startsWith(`${base.toLowerCase()}/`) : p.startsWith(`${base}/`);
  return inside ? p.slice(base.length + 1) || undefined : undefined;
}

// A path a tool call names, relative to the project when inside it (undefined outside). A folder on an SSH host is named
// by its path there, as the agent's tools name its files
export function projectPath(root: string, path: string): string | undefined {
  if (path === '~' || /^~[\\/]/.test(path)) return undefined;
  const base = parseRemoteFolder(root)?.path ?? root;
  if (/^([a-z]:)?[\\/]/i.test(path)) return relPath(base, path);
  return relPath(base, absPath(base, path));
}

// A Markdown target joined to its document's folder; a parent above the project has no target.
export function joinFrom(dir: string, target: string): string | undefined {
  const parts: string[] = [];
  for (const part of `${dir}/${target}`.replace(/\\/g, '/').split('/')) {
    if (!part || part === '.') continue;
    if (part !== '..') parts.push(part);
    else if (!parts.pop()) return;
  }
  return parts.join('/') || undefined;
}

// Project-relative path of a Markdown resource reference from `document`, or undefined when invalid or outside.
export function documentResourcePath(document: string, reference: string): string | undefined {
  const raw = reference.split(/[?#]/, 1)[0];
  if (!raw) return;
  let path: string;
  try { path = decodeURIComponent(raw); } catch { return; }
  if (/[:\\\x00-\x1f]|^\/\//.test(path)) return;
  return joinFrom(path.startsWith('/') ? '' : dirOf(document), path);
}

// Project-relative path of an automatic Markdown raster image reference, or undefined when invalid, outside or non-image.
export function documentImagePath(document: string, reference: string): string | undefined {
  const rel = documentResourcePath(document, reference);
  if (rel && mediaKind(rel) === 'image') return rel;
}

// Only relative repository images load automatically. The host repeats containment after resolving symlinks.
export function documentImageUrl(base: string, root: string, document: string, reference: string): string | undefined {
  const rel = documentImagePath(document, reference);
  if (rel) return `${base}?root=${encodeURIComponent(root)}&image=${encodeURIComponent(rel)}`;
}

// Relative repository SVGs cannot be served directly from /file (scripts in a navigated SVG would share the app origin),
// so the viewer reads them over projectFile and draws them as inert data: images.
export function documentSvgPath(document: string, reference: string): string | undefined {
  const rel = documentResourcePath(document, reference);
  if (rel && /\.svg$/i.test(rel)) return rel;
}

export function svgDataUrl(text: string): string | undefined {
  if (!/<(?:[a-z_][\w-]*:)?svg[\s>/]/i.test(text)) return undefined;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(text)}`;
}

const extOf = (name: string) => (name.includes('.') ? name.slice(name.lastIndexOf('.') + 1).toLowerCase() : '');

// Files the viewer shows as media rather than as text: one table mirrored in acpira-shared/src/media.rs, which both the
// desktop shell's /file route and SCM's commit media use. SVG stays text, previewed from its source
export type MediaKind = ScmMediaKind;
export function mediaKind(name: string): MediaKind | undefined {
  const ext = extOf(name);
  if (/^(png|jpe?g|gif|webp|avif|bmp|ico|tiff?|heic|heif)$/.test(ext)) return 'image';
  if (/^(mp4|m4v|mov|webm|ogv)$/.test(ext)) return 'video';
  if (/^(mp3|wav|m4a|aac|flac|ogg|oga|opus)$/.test(ext)) return 'audio';
  if (ext === 'pdf') return 'pdf';
  return undefined;
}

// Where the page loads a local file by absolute path; undefined in a shell without the route (only the desktop app has it)
export function mediaUrl(absolute: string): string | undefined {
  const base = typeof window === 'undefined' ? undefined : window.__acpira?.fileBase;
  return base ? `${base}?path=${encodeURIComponent(absolute)}` : undefined;
}

// Blob URLs have no query, whereas the shell's /file URL already carries its path there.
export const refreshMediaUrl = (src: string, refresh: number): string => `${src}${src.includes('?') ? '&' : '?'}v=${refresh}`;

export function FileGlyph({ name, className }: { name: string; className?: string }) {
  const ext = extOf(name);
  const media = mediaKind(name);
  const Icon = /^(tsx?|jsx?|mjs|cjs|rs|kt|kts|swift|css|scss|html|py|go|sh|java|c|cc|cpp|h|hpp|rb|php|lua|zig|vue|svelte)$/.test(ext) ? FileCode2
    : /^(md|mdx|txt|log|rst)$/.test(ext) ? FileText
    : /^(json|jsonc|toml|ya?ml|lock|xml|ini)$/.test(ext) ? FileJson
    : media === 'image' || /^(svg|icns)$/.test(ext) ? ImageIcon
    : media === 'video' ? FileVideo
    : media === 'audio' ? FileMusic
    : File;
  return <Icon strokeWidth={1.5} className={cn('size-icon shrink-0', className)} />;
}

// git marks as the tree shows them: severity for a folder's dot (its most severe descendant), the letter's colour
const SEVERITY: Record<GitMark, number> = { D: 3, M: 2, A: 1, U: 1, I: 0 };
export const MARK_TEXT: Record<GitMark, string> = { M: 'text-warn', A: 'text-ok', U: 'text-ok', D: 'text-danger', I: 'text-fg-3' };
export const MARK_DOT: Record<GitMark, string> = { M: 'bg-warn', A: 'bg-ok', U: 'bg-ok', D: 'bg-danger', I: 'bg-fg-3' };

// A path's mark: its own, or the one of a folder above it listed as a whole (`dist/` ignored, `new/` untracked); a folder
// takes its most severe descendant's, ignored ones aside. Built once per status, so a row looks its mark up instead of
// walking every mark
export type MarkLookup = (path: string, dir: boolean) => GitMark | undefined;
export function markIndex(marks: Record<string, GitMark>): MarkLookup {
  const wholes = Object.keys(marks).filter(p => p.endsWith('/'));
  const folders = new Map<string, GitMark>();
  for (const [p, m] of Object.entries(marks)) {
    if (m === 'I') continue;
    const parts = p.replace(/\/$/, '').split('/');
    for (let i = 1; i < parts.length; i++) {
      const dir = parts.slice(0, i).join('/');
      const held = folders.get(dir);
      if (!held || SEVERITY[m] > SEVERITY[held]) folders.set(dir, m);
    }
  }
  return (path, dir) => {
    const self = dir ? `${path}/` : path;
    for (const w of wholes) if (self.startsWith(w)) return marks[w];
    return dir ? folders.get(path) : marks[path];
  };
}

// Group every relative path under each of its ancestor folder paths once in O(N * depth), so folder row actions look up
// their descendant paths in O(1) instead of rescanning the full change list per rendered directory row.
export function folderPaths(paths: readonly string[]): Map<string, string[]> {
  const map = new Map<string, string[]>();
  for (const path of paths) {
    for (let slash = path.indexOf('/'); slash !== -1; slash = path.indexOf('/', slash + 1)) {
      const dir = path.slice(0, slash);
      let list = map.get(dir);
      if (!list) map.set(dir, list = []);
      list.push(path);
    }
  }
  return map;
}

// Folders first, then files, without case: the order an editor's explorer uses (the engine lists folders the same way)
export interface TreeNode { name: string; path: string; dir: boolean; children: TreeNode[] }
export function buildTree(paths: string[]): TreeNode[] {
  const root: TreeNode = { name: '', path: '', dir: true, children: [] };
  for (const path of paths) {
    const parts = path.split('/').filter(Boolean);
    let at = root;
    parts.forEach((name, i) => {
      let child = at.children.find(c => c.name === name);
      if (!child) {
        child = { name, path: parts.slice(0, i + 1).join('/'), dir: i < parts.length - 1, children: [] };
        at.children.push(child);
      }
      at = child;
    });
  }
  const order = (n: TreeNode) => {
    n.children.sort((a, b) => (a.dir !== b.dir ? (a.dir ? -1 : 1) : a.name.toLowerCase().localeCompare(b.name.toLowerCase())));
    n.children.forEach(order);
  };
  order(root);
  return root.children;
}
