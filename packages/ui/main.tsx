// First: its request starts before the rest of the bundle evaluates
import './fontPreload';
import { registerCssProperties } from './registerProperties';
import { createRoot } from 'react-dom/client';
import '@fontsource-variable/inter';
import '@fontsource-variable/geist';
import 'katex/dist/katex.min.css';
import './styles/index.css';
import { isLocale, resolveLocale, type Locale } from '@acpira/shared/i18n/core';
import { loadLocale } from '@acpira/shared/i18n/load';
import { setLocale } from './i18n';
import { loadPluginRuntime } from './pluginSlots';
import { fixSpacedPinyinCommits } from './ui/ime';
import { fixStaleSelection } from './ui/selection';
import { watchWindowFocus } from './chrome/motion';
import { macWebKit } from './desktop';
import { reportPageError, watchPageErrors } from './pageErrors';
import { RootBoundary } from './RootBoundary';
import { safeDescribeError } from './ui/SectionBoundary';

// The browser panel's page speaks BrowserMsg, which has no error report: it gets the error page only.
const report = window.__acpira?.host === 'browser' ? undefined : reportPageError;
const rootEl = document.getElementById('root');
const root = rootEl ? createRoot(rootEl) : undefined;

function renderFatal(thrown: unknown) {
  const error = safeDescribeError('error', thrown);
  if (report) {
    try { report(error); } catch { /* reporting must never throw */ }
  }
  root?.render(<RootBoundary initialError={error} report={report} />);
}

async function boot() {
  // Register custom properties before any stylesheet transition runs (avoids Chromium < 138 CVE-2025-6555 UAF)
  registerCssProperties();
  // Tag macOS desktop WKWebView so CoreAnimation/scroll paths target WebKit without affecting macOS Chromium IDE hosts
  document.documentElement.toggleAttribute('data-macos-webkit', macWebKit());
  fixSpacedPinyinCommits();
  fixStaleSelection();
  watchWindowFocus();
  // Anchor pluginSlots.ts in main.js so `new URL('plugin-ui.js', import.meta.url)` resolves beside main.js, not under assets/.
  if (typeof loadPluginRuntime !== 'function') throw new Error('plugin runtime loader missing');
  if (report) watchPageErrors(report);

  // Before any engine (the first run, VS Code's tour tab) load the shell's language dictionary before first render.
  // Locale loading failure falls back to English rather than stranding startup on a blank page.
  const bootTag = (window.__acpira?.firstRun ?? window.__acpira?.tourPage)?.locale;
  const bootLocale: Locale | undefined = bootTag === undefined ? undefined : isLocale(bootTag) ? bootTag : resolveLocale(undefined, bootTag);
  if (bootLocale) setLocale(bootLocale);
  const bootReady: Promise<void> = bootLocale ? loadLocale(bootLocale).catch(() => {}) : Promise.resolve();

  // Split the browser panel and chat app into separate chunks so browser tabs never parse the chat bundle (and vice versa).
  const loadRoot = window.__acpira?.host === 'browser'
    ? () => import('./browser/BrowserPanel').then(m => <m.BrowserPanel />)
    : () => import('./App').then(m => <m.App />);

  const [, tree] = await Promise.all([bootReady, loadRoot()]);
  root?.render(<RootBoundary report={report}>{tree}</RootBoundary>);
}

void boot().catch(renderFatal);
