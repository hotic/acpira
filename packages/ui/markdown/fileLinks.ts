import { createContext } from 'react';
import type { FullDiffSource } from '@acpira/shared/transcript';
import { isSessionId, parseSessionLink, sessionLocatorQuery, type ParsedSessionLink, type SessionLocator } from '@acpira/shared/sessionLinks';

export interface WorkflowProgress { done: number; total: number }

export type FileLink = { path: string; line?: number };

export const OpenToolFileContext = createContext<((path: string, line?: number) => void) | undefined>(undefined);

// Right-click actions and image preview for file references in the transcript
export interface ToolFileActions {
  openDefault?: (path: string) => void;
  openInEditor?: (path: string, line?: number) => void;
  // Reveals a project path in the desktop app's built-in file tree (returns undefined when outside the project)
  revealInTree?: (path: string) => (() => void) | undefined;
  // Reveals a local path in the OS file manager (absent on SSH host sessions)
  revealInOS?: (path: string) => void;
  // Only in a session on an SSH host: the host's file copied into this machine's Downloads folder
  download?: (path: string) => void;
  copyPath?: (path: string) => void;
  previewImage?: (path: string, blob?: string, mimeType?: string) => void;
}

export const ToolFileActionsContext = createContext<ToolFileActions | undefined>(undefined);

// Collapse `.` and `..` segments in an absolute POSIX, Windows drive, or UNC path without crossing its root.
export function normalizeAbsolutePath(path: string): string {
  const fold = (rest: string, sep: '/' | '\\', pattern: RegExp) => {
    const parts: string[] = [];
    for (const seg of rest.split(pattern)) {
      if (!seg || seg === '.') continue;
      if (seg === '..') parts.pop();
      else parts.push(seg);
    }
    return parts.join(sep);
  };
  const unc = /^(\\\\|\/\/)([^\\/]+)[\\/]([^\\/]+)(.*)$/.exec(path);
  if (unc) {
    const sep = unc[1] === '\\\\' ? '\\' : '/';
    const tail = fold(unc[4]!, sep, /[\\/]+/);
    const base = `${unc[1]}${unc[2]}${sep}${unc[3]}`;
    return tail ? `${base}${sep}${tail}` : base;
  }
  const drive = /^([A-Za-z]:)([\\/])(.*)$/.exec(path);
  if (drive) {
    const sep = drive[2] === '\\' ? '\\' : '/';
    return `${drive[1]}${sep}${fold(drive[3]!, sep, /[\\/]+/)}`;
  }
  if (path.startsWith('/')) return `/${fold(path.slice(1), '/', /\/+/)}`;
  return path;
}

// Resolve a file reference against the session's folder (and `~` to the user's home), matching `resolve_open_path` in `bridge_core.rs`
export function resolveSessionPath(path: string, cwd?: string, home?: string): string {
  if (/^file:/i.test(path)) path = parseFileLink(path)?.path ?? path;
  if (home && (path === '~' || path.startsWith('~/') || path.startsWith('~\\'))) {
    if (path === '~') return normalizeAbsolutePath(home);
    const sep = home.includes('\\') && !home.includes('/') ? '\\' : '/';
    return normalizeAbsolutePath(`${home.replace(/[\\/]+$/, '')}${sep}${path.slice(2)}`);
  }
  if (/^(?:[A-Za-z]:[\\/]|\/|\\\\)/.test(path)) return normalizeAbsolutePath(path);
  if (!cwd) return path;
  const sep = cwd.includes('\\') && !cwd.includes('/') ? '\\' : '/';
  return normalizeAbsolutePath(`${cwd.replace(/[\\/]+$/, '')}${sep}${path}`);
}

// The whole files behind the `nth` diff of a tool call on the session on screen: page views carry diff sources without
// their texts, a copy of the source asks for them
export const DiffSourceContext = createContext<((toolCallId: string, nth: number) => Promise<FullDiffSource | undefined>) | undefined>(undefined);

// True while in-thread find (ChatFind) is open so expanded windowed diffs mount all rows for DOM text search
export const DiffSearchActiveContext = createContext(false);

// AIR asyncTasks: the stop affordance on a tool row asks the adapter to stop the task on the session that owns it
export const AsyncTaskStopContext = createContext<((taskId: string) => void) | undefined>(undefined);

// A running command row's stop (SessionView.canStopCommands): ends that command's process, the turn goes on
export const CommandStopContext = createContext<((toolCallId: string) => void) | undefined>(undefined);

// A Claude workflow run's finished / total agents by async task id, from the turn's subagent nodes; only the count on
// the run's tool row reads it, so a progress frame does not re-render every tool of the turn
export const WorkflowProgressContext = createContext<ReadonlyMap<string, WorkflowProgress>>(new Map());

// Session links in replies (`[title](acpira://session/<id>?turn=5)`, `vscode://hotic.acpira/session/<id>`) open that session here
export const OpenSessionContext = createContext<((id: string, locator?: SessionLocator) => void) | undefined>(undefined);

// The title of a session a tool row names (by id or by the agent's own session id), from the session list
export const SessionTitleContext = createContext<((ref: string) => string | undefined) | undefined>(undefined);

// Agent-emitted images are blob-store files: the URL builds them for <img>, the opener hands the host the blob name
export const BlobUrlContext = createContext<((blob: string) => string) | undefined>(undefined);
// A show_widget widget's `acpira.sendPrompt`: the text goes out as the user's next message in the thread's session (queued
// behind a running turn). Absent outside the main thread (a subagent's inspector, an imported session), where widgets stay one-way
export const WidgetPromptContext = createContext<((text: string) => void) | undefined>(undefined);
export const OpenBlobContext = createContext<((blob: string) => void) | undefined>(undefined);

// A row's image, video or widget kept as a path (every one of a session on an SSH host), or a Markdown image the host
// could not read when it streamed: the host reads the file into the session's blob store when the page shows it.
// `known` answers synchronously what this page last staged (null: unreadable), shown while `load` checks again
export type FileStager = {
  known: (path: string) => string | null | undefined;
  load: (path: string) => Promise<string | undefined>;
  // Read a user-attached path on click, before it has a row in the transcript.
  loadAttachment?: (path: string) => Promise<string | undefined>;
};
export const FileStagerContext = createContext<FileStager | undefined>(undefined);

// Hash form survives rehype-sanitize / rehype-harden: file: is a hard block and becomes ` [blocked]`.
export const FILE_HREF_PREFIX = '#acpira-file:';
// Session links take the same route: an acpira:// or vscode:// href would come out of harden as ` [blocked]`
export const SESSION_HREF_PREFIX = '#acpira-session:';
// Local image sources in reply markdown (`![](/abs/shot.png)`) become a path-relative marker; `Prose` resolves them to the blob
// the host read (TextBlock.images). Not the hash form: rehype-harden passes `#` fragments for links only, while a
// path-relative image URL survives both sanitize and harden. Web and data URLs keep their own src.
export const LOCAL_IMAGE_PREFIX = '/__acpira-image__/';
const WEB_IMAGE = /^(?:https?|data|blob):/i;

// The source as written, from a rewritten src
export function decodeLocalImageSrc(src: string): string | undefined {
  if (!src.startsWith(LOCAL_IMAGE_PREFIX)) return;
  return safeDecode(src.slice(LOCAL_IMAGE_PREFIX.length));
}

// The parser percent-encodes spaces and non-ASCII in a src; the host keeps it as written. Compare both decoded
export function sameImageSource(a: string, b: string): boolean {
  return safeDecode(a) === safeDecode(b);
}

function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

const SKIP_SCHEMES = /^(?:https?|mailto|javascript|data|vbscript|blob|tel):/i;
const WEB_TLD = /^(?:com|org|net|io|edu|gov|cn|co|dev|info|xyz|me|ai)$/i;
const LINE_HASH = /^(.*)#L(\d+)(?:-\d+)?$/i;
const LINE_COLON = /^(.+?):(\d+)(?:[–-]\d+)?(?::\d+)?$/;

export function encodeFileHref(path: string, line?: number): string {
  return `${FILE_HREF_PREFIX}${encodeURIComponent(path)}${line != null ? `:${line}` : ''}`;
}

export function decodeFileHref(href: string): FileLink | undefined {
  if (!href.startsWith(FILE_HREF_PREFIX)) return;
  const payload = href.slice(FILE_HREF_PREFIX.length);
  if (!payload) return;
  const numbered = /^(.*):(\d+)$/.exec(payload);
  try {
    if (numbered) return { path: decodeURIComponent(numbered[1]!), line: Number(numbered[2]) };
    return { path: decodeURIComponent(payload) };
  } catch {
    return;
  }
}

// Workspace paths in agent markdown / inline code, including file:// which harden would otherwise drop.
export function parseFileLink(text: string): FileLink | undefined {
  const raw = text.trim();
  if (!raw || /\s/.test(raw)) return;
  const hashed = decodeFileHref(raw);
  if (hashed) return hashed.path ? hashed : undefined;
  if (raw.startsWith('#') || SKIP_SCHEMES.test(raw)) return;
  if (/^file:/i.test(raw)) return parseFileUrl(raw);
  return parsePathAndLine(raw);
}

// A link target as a file. The Markdown parser percent-encodes spaces and non-ASCII in an href (`素材` → `%E7%B4%A0…`), and
// models often encode a path themselves, so a plain path is decoded the way a file: URL already is: after the line suffix
// is read, so an encoded `#` stays in the name
export function parseLinkTarget(href: string): FileLink | undefined {
  const file = parseFileLink(href);
  const raw = href.trim();
  if (!file || raw.startsWith(FILE_HREF_PREFIX) || /^file:/i.test(raw)) return file;
  const path = safeDecode(file.path);
  return path === file.path ? file : { ...file, path };
}

// A whole Markdown link inside inline code (`[Shell.tsx:12](file:///repo/Shell.tsx)`): the target is the file, the label is what was
// meant to show. A line number comes from the target first, then from the label.
export type WrappedLink = { label: string; file: FileLink };

const WRAPPED_LINK = /^\[([^[\]]+)\]\(<?([^\s()<>]+)>?\)$/;

export function parseWrappedLink(text: string): WrappedLink | undefined {
  const hit = WRAPPED_LINK.exec(text.trim());
  if (!hit) return;
  const label = hit[1]!.trim();
  const target = parseLinkTarget(hit[2]!);
  if (!label || !target) return;
  const line = target.line ?? parsePathAndLine(label)?.line;
  return { label, file: line != null ? { path: target.path, line } : { path: target.path } };
}

export function encodeSessionHref(parsed: ParsedSessionLink): string {
  const q = sessionLocatorQuery(parsed);
  return q ? `${SESSION_HREF_PREFIX}${parsed.id}?${q}` : `${SESSION_HREF_PREFIX}${parsed.id}`;
}

export function decodeSessionHref(href: string): ParsedSessionLink | undefined {
  if (!href.startsWith(SESSION_HREF_PREFIX)) return;
  const payload = href.slice(SESSION_HREF_PREFIX.length);
  const q = payload.indexOf('?');
  const id = q < 0 ? payload : payload.slice(0, q);
  if (!isSessionId(id)) return;
  if (q < 0) return { id };
  return parseSessionLink(`acpira://session/${payload}`);
}

// A session link inside inline code: bare (`acpira://session/<id>?turn=5`) or a whole Markdown link (`[title](vscode://…/session/<id>?turn=5)`),
// whose label is what shows
export function parseCodeSessionLink(text: string): (ParsedSessionLink & { label?: string }) | undefined {
  const hit = WRAPPED_LINK.exec(text.trim());
  if (hit) {
    const parsed = parseSessionLink(hit[2]!);
    const label = hit[1]!.trim();
    return parsed && label ? { ...parsed, label } : undefined;
  }
  return parseSessionLink(text);
}

export function toFileHref(url: string): string {
  const file = parseLinkTarget(url);
  return file ? encodeFileHref(file.path, file.line) : url;
}

// Attacher: must run after rehype-raw and before sanitize/harden so file:// and session links are already hashes when those run.
export function rewriteFileHrefs() {
  return (tree: HastNode) => walk(tree, 'chat');
}

// A file is a document: inline images stay in their paragraph and an explicit link can name an
// extensionless sibling (LICENSE). Agent text still uses the narrower file-reference heuristic.
export function rewriteDocumentHrefs() {
  return (tree: HastNode) => walk(tree, 'document');
}

interface HastNode {
  type: string;
  tagName?: string;
  properties?: { href?: unknown; src?: unknown };
  children?: HastNode[];
}

function documentLinkTarget(href: string): FileLink | undefined {
  // The viewer opens the file (and honours #L12); other URL fragments and queries aren't part of its name.
  if (/^(?:file:|[a-z]:[\\/])/i.test(href)) return parseLinkTarget(href);
  if (/^[a-z][a-z\d+.-]*:|^[/\\]{2}/i.test(href)) return;
  const path = href.split(/[?#]/, 1)[0];
  if (!path) return;
  const line = LINE_HASH.exec(href)?.[2];
  return line ? { path: safeDecode(path), line: Number(line) } : parseLinkTarget(path) ?? { path: safeDecode(path) };
}

function walk(node: HastNode, surface: 'chat' | 'document'): void {
  // A paragraph holding a local image renders it as a block card (AgentImage), which a <p> may not contain
  if (surface === 'chat' && node.tagName === 'p' && node.children?.some(isLocalImage)) node.tagName = 'div';
  if (isLocalImage(node)) node.properties!.src = `${LOCAL_IMAGE_PREFIX}${encodeURIComponent(node.properties!.src as string)}`;
  if (node.tagName === 'a' && typeof node.properties?.href === 'string') {
    const href = node.properties.href;
    const session = href.startsWith('#') ? undefined : parseSessionLink(href);
    if (session) node.properties.href = encodeSessionHref(session);
    else if (!href.startsWith(FILE_HREF_PREFIX)) {
      const file = surface === 'document' ? documentLinkTarget(href) : parseLinkTarget(href);
      if (file) node.properties.href = encodeFileHref(file.path, file.line);
    }
  }
  node.children?.forEach(child => walk(child, surface));
}

function isLocalImage(node: HastNode): boolean {
  const src = node.properties?.src;
  return node.tagName === 'img' && typeof src === 'string' && !!src && !src.startsWith(LOCAL_IMAGE_PREFIX) && !WEB_IMAGE.test(src);
}

function parseFileUrl(href: string): FileLink | undefined {
  try {
    const uri = new URL(href);
    if (uri.protocol !== 'file:') return;
    // Read line suffixes before percent decoding: a filename ending in %23L12 is not a line anchor.
    const parsed = parsePathAndLine(uri.pathname);
    let path = decodeURIComponent(parsed?.path ?? uri.pathname);
    if (uri.host && uri.host !== 'localhost') path = `//${uri.host}${path}`;
    else if (/^\/[A-Za-z]:/.test(path)) path = path.slice(1);
    if (!path) return;
    const line = lineFromHash(uri.hash) ?? parsed?.line;
    return line != null ? { path, line } : { path };
  } catch {
    // Malformed agent output must not throw from the markdown render pass.
    return;
  }
}

function parsePathAndLine(text: string): FileLink | undefined {
  const hashed = LINE_HASH.exec(text);
  if (hashed) {
    const path = hashed[1]!;
    return isFilePath(path) ? { path, line: Number(hashed[2]) } : undefined;
  }
  const colon = LINE_COLON.exec(text);
  if (colon && isFilePath(colon[1]!)) return { path: colon[1]!, line: Number(colon[2]) };
  return isFilePath(text) ? { path: text } : undefined;
}

function lineFromHash(hash: string): number | undefined {
  const hit = /^#L(\d+)/i.exec(hash);
  return hit ? Number(hit[1]) : undefined;
}

function isFilePath(path: string): boolean {
  if (!path) return false;
  if (/^\\\\[^\\]+\\[^\\]+/.test(path)) return true;
  if (/^(?:\.{0,2}\/|[A-Za-z]:[\\/]|\/)/.test(path)) return true;
  if (path.startsWith('.') && /[\\/]/.test(path)) return true;
  if (/[\\/]/.test(path) && /\.[A-Za-z][\w-]*$/.test(path)) return true;
  const ext = /^[^\s/\\]+\.([A-Za-z][\w-]{1,15})$/.exec(path);
  return !!ext && !WEB_TLD.test(ext[1]!);
}

// What a skill does, from the description the agent advertised with its slash command; skill rows show it on hover
export const SkillDescriptionContext = createContext<((name: string) => string | undefined) | undefined>(undefined);
