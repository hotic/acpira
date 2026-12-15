import type { WebviewMsg } from '@acpira/shared/protocol';
import { vscodeApi } from './vscodeApi';

// Errors the page did not handle, told to the host for its log (WebviewMsg `pageError`): a render that threw
// (RootBoundary), an uncaught exception and an unhandled promise rejection. Without this they reach only the webview's
// own console, which no shell keeps

export type PageError = Extract<WebviewMsg, { type: 'pageError' }>;

const TEXT_LIMIT = 4000;
const MAX_REPORTS = 20;

const cut = (text: string) => (text.length > TEXT_LIMIT ? `${text.slice(0, TEXT_LIMIT)}…` : text);

function textOf(thrown: unknown): string {
  if (typeof thrown === 'string') return thrown;
  try { return JSON.stringify(thrown) ?? String(thrown); } catch { return String(thrown); }
}

export function describeError(kind: PageError['kind'], thrown: unknown, componentStack?: string | null): PageError {
  const error = thrown instanceof Error ? thrown : undefined;
  const message = error ? `${error.name}: ${error.message}` : textOf(thrown);
  // V8 repeats the headline as the stack's first line, WebKit does not
  const stack = error?.stack?.startsWith(message) ? error.stack.slice(message.length).replace(/^\n/, '') : error?.stack;
  return {
    type: 'pageError',
    kind,
    message: cut(message),
    ...(stack ? { stack: cut(stack) } : {}),
    ...(componentStack ? { componentStack: cut(componentStack.replace(/^\n/, '')) } : {}),
  };
}

// What "Copy details" puts on the clipboard
export function errorDetails(error: PageError): string {
  return [error.message, error.stack, error.componentStack && `Component stack:\n${error.componentStack}`].filter(Boolean).join('\n\n');
}

// An error thrown on every frame or every render would otherwise fill the log: each distinct error goes out once, and
// only so many per page load
export function createReporter(post: (error: PageError) => void): (error: PageError) => void {
  const seen = new Set<string>();
  return error => {
    const key = `${error.kind}\n${error.message}\n${error.stack ?? ''}`;
    if (seen.has(key) || seen.size >= MAX_REPORTS) return;
    seen.add(key);
    // No host to tell (LAB, tests), or one that is gone: reporting must never throw in turn
    try { post(error); } catch { /* nothing to do */ }
  };
}

export const reportPageError = createReporter(error => vscodeApi().postMessage(error));

export function watchPageErrors(report: (error: PageError) => void = reportPageError) {
  window.addEventListener('error', e => {
    // The browser's own note that an observer callback resized what it observes: frequent, and nothing is broken
    if (!e.error && e.message.startsWith('ResizeObserver loop')) return;
    report(describeError('error', e.error ?? e.message));
  });
  window.addEventListener('unhandledrejection', e => report(describeError('rejection', e.reason)));
}
