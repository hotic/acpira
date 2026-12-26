import { isValidElement, memo, useContext, type ComponentProps, type KeyboardEvent, type ReactNode } from 'react';
import { useLocale } from '../i18n';
import type { ExtraProps } from 'streamdown';
import { vscodeApi } from '../vscodeApi';
import { cn } from '../ui/cn';
import { InlineShortcutHint } from '../ui/ShortcutHint';
import { hasSessionLocator, parseSessionLink, sessionLink } from '@acpira/shared/sessionLinks';
import { FileMenu } from './ImageMenu';
import { isIncompleteLink } from './streamReferences';
import { OpenSessionContext, OpenToolFileContext, decodeSessionHref, parseCodeSessionLink, parseFileLink, parseLinkTarget, parseWrappedLink, type FileLink } from './fileLinks';

// Links in agent output: the webview cannot navigate, so clicks are forwarded to the host.
// Workspace paths go through openFile, session links switch to that session; http(s)/mailto stay on openExternal.
// A host is either VS Code (acquireVsCodeApi) or a shell that injected window.__acpiraApi (JCEF, LAB fixtures); without either
// (a bare LAB page) fall back to a plain window.open.
const hasApi = () => !!window.__acpiraApi || typeof acquireVsCodeApi === 'function';

function openExternal(url: string) {
  if (hasApi()) vscodeApi().postMessage({ type: 'openExternal', url });
  else window.open(url, '_blank', 'noopener');
}

function fileFromHref(href: string) {
  return parseLinkTarget(href);
}

// Each reveal rebuilds the HAST and JSX of the active block. A file reference has a
// whole context menu behind it. Compare only text and flat glyph spans, including the
// fade's class and ref; richer children go through normal React reconciliation.
function sameRun(a: ReactNode, b: ReactNode) {
  if (a === b) return true;
  if (!isValidElement<Record<string, unknown>>(a) || !isValidElement<Record<string, unknown>>(b)
    || a.type !== 'span' || b.type !== 'span' || a.key !== b.key) return false;
  const keys = Object.keys(a.props);
  return keys.length === Object.keys(b.props).length
    && keys.every(key => Object.hasOwn(b.props, key) && Object.is(a.props[key], b.props[key]));
}

function sameInline<T extends { children?: ReactNode }>(a: T, b: T) {
  // Only `node` (the parser's source tree) is discarded by both renderers.
  if (Object.keys(a).length !== Object.keys(b).length) return false;
  for (const key in a) {
    if (key !== 'node' && key !== 'children' && (!Object.hasOwn(b, key) || !Object.is(a[key], b[key]))) return false;
  }
  const x = a.children, y = b.children;
  return Array.isArray(x) && Array.isArray(y)
    ? x.length === y.length && x.every((run, i) => sameRun(run, y[i]))
    : sameRun(x, y);
}

export const Link = memo(function Link({ href, children, node: _node, ...rest }: ComponentProps<'a'> & ExtraProps) {
  useLocale();
  const openFile = useContext(OpenToolFileContext);
  const openSession = useContext(OpenSessionContext);
  if (isIncompleteLink(href)) return <>{children}</>;
  const session = href ? (decodeSessionHref(href) ?? parseSessionLink(href)) : undefined;
  const file = href && !session ? fileFromHref(href) : undefined;
  const anchor = (
    <a
      href={href}
      onClick={e => {
        e.preventDefault();
        if (!href) return;
        if (session) {
          openSession?.(session.id, session);
          return;
        }
        if (file) {
          openFile?.(file.path, file.line);
          return;
        }
        // Fragment links (GFM footnotes / back-references) stay in-page; only real URLs go external
        if (href.startsWith('#')) document.getElementById(href.slice(1))?.scrollIntoView();
        else openExternal(href);
      }}
      {...rest}
    >
      {children}
    </a>
  );
  return file && openFile ? <FileMenu path={file.path} line={file.line}>{anchor}</FileMenu> : anchor;
}, sameInline);

// Only a whole key chord gets the shortcut treatment, not paths or code that happen to contain a key glyph.
const MAC_KEY_CHORD = /^[⌃⌥⇧⌘]{1,4}(?: *(?:\+ *)?(?:[a-z\d`.,;'/=[\]\\+\-↵⇥␣↑↓←→⌫⌦⎋]|F(?:[1-9]|1[0-2])))?$/i;

export const InlineCode = memo(function InlineCode({ children, className, node: _node, ...rest }: ComponentProps<'code'> & ExtraProps) {
  useLocale();
  const openFile = useContext(OpenToolFileContext);
  const openSession = useContext(OpenSessionContext);
  const text = textOf(children);
  // A session link in backticks (bare or a whole `[title](link)`) opens the session, showing the label when there is one
  const session = openSession ? parseCodeSessionLink(text) : undefined;
  if (session) return <CodeLink className={className} title={session.label ? undefined : hasSessionLocator(session) ? sessionLink(session.id, undefined, session) : session.id} label={session.label ?? children} open={() => openSession!(session.id, session)} rest={rest} />;
  // Some models wrap the whole `[label](file:///…)` link in backticks; show the label, open the target.
  const wrapped = openFile ? parseWrappedLink(text) : undefined;
  const file = wrapped?.file ?? (openFile ? parseFileLink(text) : undefined);
  if (openFile && file) return <CodeLink className={className} title={file.path} label={wrapped ? wrapped.label : children} open={() => openFile(file.path, file.line)} file={file} rest={rest} />;
  return MAC_KEY_CHORD.test(text)
    ? <code className={className} {...rest} data-inline-shortcut><InlineShortcutHint value={text} /></code>
    : <code className={className} {...rest}>{children}</code>;
}, sameInline);

function CodeLink({ className, title, label, open, file, rest }: { className?: string; title?: string; label: ReactNode; open: () => void; file?: FileLink; rest: ComponentProps<'code'> }) {
  const onKeyDown = (e: KeyboardEvent<HTMLElement>) => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      open();
    }
  };
  const code = (
    <code role="link" tabIndex={0} title={title} className={cn('cursor-pointer hover:underline focus-visible:underline', className)}
      onClick={open} onKeyDown={onKeyDown} {...rest}>{label}</code>
  );
  return file ? <FileMenu path={file.path} line={file.line}>{code}</FileMenu> : code;
}

function textOf(node: ReactNode): string {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (isValidElement(node)) return textOf((node.props as { children?: ReactNode }).children);
  return '';
}
