import { Component, useEffect, useRef, useState, type ErrorInfo, type ReactNode } from 'react';
import type { HostMsg, RecoveryAction, RecoveryState, UpdateState, WindowControl } from '@acpira/shared/protocol';
import { desktopOS, desktopShell, pageCaption, postUpdate, postWindowControl, useUpdateState, windowsOS } from './desktop';
import { type PageError } from './pageErrors';
import { safeDescribeError, safeErrorDetails, safeT } from './ui/SectionBoundary';
import { vscodeApi } from './vscodeApi';

const BUSY_UPDATE = new Set<UpdateState['phase']>(['checking', 'downloading', 'staging', 'applying']);
const CAPTION_GLYPH = { minimize: '\uE921', maximize: '\uE922', restore: '\uE923', close: '\uE8BB' };
const LINUX_GLYPH = { minimize: '\u2013', maximize: '\u25A1', restore: '\u2750', close: '\u00D7' };
const PRIMARY_BTN = 'inline-flex h-ctl items-center justify-center rounded-md bg-fg-strong px-3 text-2 font-medium text-bg-0 transition-opacity hover:opacity-90 disabled:pointer-events-none disabled:opacity-45';
const SECONDARY_BTN = 'inline-flex h-ctl items-center justify-center rounded-md border border-line bg-bg-1 px-3 text-2 font-medium text-fg-1 transition-colors hover:bg-hover disabled:pointer-events-none disabled:opacity-45';

let recoveryReqSeq = 0;

function nextRecoveryRequestId(action: RecoveryAction): string {
  recoveryReqSeq += 1;
  const nonce = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
  return `${action}:${nonce}:${recoveryReqSeq}`;
}

function postRecovery(action: RecoveryAction, options?: { url?: string; requestId?: string }) {
  try {
    vscodeApi().postMessage({
      type: 'recovery',
      action,
      ...(options?.url ? { url: options.url } : {}),
      ...(options?.requestId ? { requestId: options.requestId } : {}),
    });
  } catch { /* host bridge may be absent in standalone tests */ }
}

function updateStatusText(s: UpdateState): string {
  const version = s.version ?? '';
  switch (s.phase) {
    case 'checking': return safeT('settings.update.checking', 'Checking for updates…');
    case 'upToDate': return safeT('settings.update.upToDateNow', 'Up to date');
    case 'available': return safeT('settings.update.available', `Version ${version} is available`, { version });
    case 'downloading': {
      const base = safeT('settings.update.downloading', `Downloading ${version}`, { version });
      if (s.total && s.total > 0) {
        const pct = Math.min(100, Math.round(((s.done ?? 0) / s.total) * 100));
        return `${base} (${pct}%)`;
      }
      return base;
    }
    case 'staging': return safeT('settings.update.staging', `Preparing ${version}…`, { version });
    case 'ready': return safeT('settings.update.ready', `${version} is ready. Restart Acpira to finish updating.`, { version });
    case 'applying': return safeT('settings.update.applying', `Installing ${version}…`, { version });
    case 'failed': return s.error
      ? `${safeT('settings.update.failed', 'Update failed')}: ${s.error}`
      : safeT('settings.update.failed', 'Update failed');
    default: return '';
  }
}

function manualReasonText(manual: NonNullable<UpdateState['manual']>): string {
  const fallbacks: Record<NonNullable<UpdateState['manual']>, string> = {
    notBundled: 'A development build: it does not update itself.',
    translocated: 'Running from a temporary location. Move Acpira to Applications to update automatically.',
    extracted: 'Running straight from a zip. Extract Acpira.exe to a folder of its own to update automatically.',
    readOnly: 'Running from the disk image. Copy Acpira to Applications to update automatically.',
    notWritable: 'Acpira folder is not writable. Download new versions from the download page.',
    unsigned: 'This build is not signed for automatic updates. Download new versions from the download page.',
    unconfigured: 'Automatic updates are not set up in this build.',
    system: 'The new version needs a newer version of macOS.',
  };
  return safeT(`settings.update.manual.${manual}` as const, fallbacks[manual]);
}

export interface RootBoundaryProps {
  report?: (error: PageError) => void;
  initialError?: PageError;
  children?: ReactNode;
}

// A render or bootstrap failure unmounts the tree; this boundary stays self-contained (plain native buttons,
// English fallbacks, direct desktop recovery handshake independent of engine init) so users can always recover.
export class RootBoundary extends Component<RootBoundaryProps, { error?: PageError }> {
  override state: { error?: PageError } = { error: this.props.initialError };

  static getDerivedStateFromError(thrown: unknown) {
    return { error: safeDescribeError('render', thrown) };
  }

  override componentDidCatch(thrown: unknown, info: ErrorInfo) {
    const error = safeDescribeError('render', thrown, info.componentStack);
    try { this.props.report?.(error); } catch { /* reporting must never throw */ }
    this.setState({ error });
  }

  override render() {
    const error = this.state.error ?? this.props.initialError;
    return error ? <ErrorPage error={error} /> : this.props.children;
  }
}

function RecoveryCaption({ maximized }: { maximized: boolean }) {
  const glyphs = windowsOS ? CAPTION_GLYPH : LINUX_GLYPH;
  const run = (op: WindowControl) => {
    try { postWindowControl(op); } catch { /* ignore */ }
  };
  const button = (op: WindowControl, label: string, glyph: keyof typeof CAPTION_GLYPH) => (
    <button type="button" data-op={op} title={label} aria-label={label} onClick={() => run(op)}>
      {glyphs[glyph]}
    </button>
  );
  return (
    <div className="win-caption" data-window-caption>
      {button('minimize', safeT('desktop.menu.minimize', 'Minimize'), 'minimize')}
      {maximized
        ? button('maximize', safeT('desktop.window.restore', 'Restore'), 'restore')
        : button('maximize', safeT('desktop.window.maximize', 'Maximize'), 'maximize')}
      {button('close', safeT('desktop.menu.closeWindow', 'Close'), 'close')}
    </div>
  );
}

function ErrorPage({ error }: { error: PageError }) {
  const host = typeof window !== 'undefined' ? window.__acpira?.host : undefined;
  const isDesktopChat = desktopShell() && host !== 'browser';
  const isSide = host === 'side';
  const cachedUpdate = useUpdateState();
  const [recovery, setRecovery] = useState<RecoveryState>();
  const [liveUpdate, setLiveUpdate] = useState<UpdateState | undefined>(cachedUpdate);
  const [maximized, setMaximized] = useState(false);
  const [safeModeBusy, setSafeModeBusy] = useState(false);
  const safeModeReqRef = useRef<string | undefined>(undefined);
  const openEmptyReqRef = useRef<string | undefined>(undefined);
  const [statusError, setStatusError] = useState<string>();
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!isDesktopChat) return;
    // Subscribe first, then ask the desktop shell for a direct `post_now` snapshot (independent of engine init).
    const onMsg = (e: MessageEvent<HostMsg>) => {
      // Desktop host messages arrive from this top-level window via init.js (`e.source === window`).
      if (e.source !== window) return;
      if (e.origin && window.location.origin && e.origin !== window.location.origin) return;
      const m = e.data;
      if (!m || typeof m !== 'object') return;
      if (m.type === 'recoveryState' && m.state) {
        const next = m.state;
        // Validate action receipts before applying any state so stale/cross-reload replies never mutate this page.
        if (next.action === 'enableSafeMode') {
          if (safeModeReqRef.current === undefined || next.requestId !== safeModeReqRef.current) return;
          safeModeReqRef.current = undefined;
          setSafeModeBusy(false);
          setRecovery(next);
          if (next.update !== undefined) setLiveUpdate(next.update);
          if (next.maximized !== undefined) setMaximized(next.maximized);
          if (next.ok) {
            window.location.reload();
          } else {
            setStatusError(next.error || 'Could not enable Safe Mode.');
          }
          return;
        }
        if (next.action === 'openEmpty') {
          if (openEmptyReqRef.current === undefined || next.requestId !== openEmptyReqRef.current) return;
          openEmptyReqRef.current = undefined;
          setRecovery(next);
          if (next.update !== undefined) setLiveUpdate(next.update);
          if (next.maximized !== undefined) setMaximized(next.maximized);
          if (next.ok === false) {
            setStatusError(next.error || 'Could not open a new window.');
          }
          return;
        }
        if (next.action !== undefined) return;
        setRecovery(next);
        if (next.update !== undefined) setLiveUpdate(next.update);
        if (next.maximized !== undefined) setMaximized(next.maximized);
      } else if (m.type === 'updateState' && m.state) {
        setLiveUpdate(m.state);
      } else if (m.type === 'windowState') {
        setMaximized(!!m.maximized);
      }
    };
    window.addEventListener('message', onMsg);
    postRecovery('init');
    return () => window.removeEventListener('message', onMsg);
  }, [isDesktopChat]);

  const update = liveUpdate ?? recovery?.update;
  const busyUpdate = !!update && BUSY_UPDATE.has(update.phase);
  const manual = update?.manual;
  const canCheckUpdate = manual !== 'unconfigured' && manual !== 'notBundled';
  const releasesUrl = update?.releaseUrl || recovery?.releasesUrl || 'https://github.com/hotic/acpira/releases';

  let updateStatus = '';
  if (update) {
    updateStatus = manual && !canCheckUpdate ? manualReasonText(manual) : updateStatusText(update);
  }

  let updateButton: ReactNode = null;
  if (isDesktopChat) {
    if (update?.phase === 'ready') {
      updateButton = (
        <button type="button" data-recovery="update-install" className={PRIMARY_BTN} onClick={() => {
          try { postUpdate({ type: 'updateInstall' }); } catch { /* ignore */ }
        }}>
          {safeT('settings.update.restart', 'Restart to update')}
        </button>
      );
    } else if (update && manual && (update.version || !canCheckUpdate)) {
      updateButton = (
        <button type="button" data-recovery="open-releases" className={SECONDARY_BTN} onClick={() => postRecovery('openReleases', { url: releasesUrl })}>
          {safeT('settings.update.openRelease', 'Download page')}
        </button>
      );
    } else if (update) {
      const label = update.phase === 'available' || (update.phase === 'failed' && update.version)
        ? safeT('settings.update.download', 'Download')
        : safeT('settings.update.check', 'Check for updates');
      updateButton = (
        <button type="button" data-recovery="update-check" disabled={busyUpdate} className={SECONDARY_BTN} onClick={() => {
          try { postUpdate({ type: 'updateCheck', download: true }); } catch { /* ignore */ }
        }}>
          {label}
        </button>
      );
    } else if (recovery) {
      // Platforms without a built-in updater (Linux) link directly to the official downloads page.
      updateButton = (
        <button type="button" data-recovery="open-releases" className={SECONDARY_BTN} onClick={() => postRecovery('openReleases', { url: releasesUrl })}>
          {safeT('settings.update.openRelease', 'Download page')}
        </button>
      );
    }
  }

  const canSkipSession = isDesktopChat && !isSide && (recovery ? recovery.canSkipSession : true);
  const canEnableSafeMode = isDesktopChat && !!recovery?.canSafeMode && !recovery.safeMode;

  const copyDetails = () => {
    const text = safeErrorDetails(error);
    try {
      void navigator.clipboard?.writeText(text).then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1800);
      }, () => {});
    } catch { /* clipboard unavailable */ }
  };

  return (
    <div
      className="acp-shell relative flex h-full w-full flex-col items-center justify-center gap-3 px-page"
      data-root-error=""
      data-desktop={isDesktopChat ? '' : undefined}
      data-os={isDesktopChat ? desktopOS : undefined}
      data-caption={isDesktopChat && pageCaption ? '' : undefined}
      role="alert"
    >
      {/* The desktop window has no system title bar: keep it movable and closable even after a root crash. */}
      <div className="absolute inset-x-0 top-0 h-hdr" data-drag-region />
      {isDesktopChat && pageCaption && <RecoveryCaption maximized={maximized} />}
      <div className="text-h font-medium text-fg-strong">{safeT('notice.error.title', 'Something went wrong')}</div>
      <div className="max-h-1/3 max-w-full overflow-y-auto text-center font-mono text-mono break-words whitespace-pre-wrap text-fg-2 select-text">
        {error.message}
      </div>
      {updateStatus && (
        <div data-recovery-status="" className="max-w-(--chat-w) text-center text-3 text-fg-2">
          {updateStatus}
        </div>
      )}
      {statusError && (
        <div data-recovery-error="" className="max-w-(--chat-w) text-center text-3 text-danger">
          {statusError}
        </div>
      )}
      <div className="flex flex-wrap items-center justify-center gap-2">
        {update?.phase === 'ready' ? updateButton : (
          <button type="button" data-recovery="reload" className={PRIMARY_BTN} onClick={() => window.location.reload()}>
            {safeT('host.reloadWindow', 'Reload Window')}
          </button>
        )}
        {update?.phase === 'ready' && (
          <button type="button" data-recovery="reload" className={SECONDARY_BTN} onClick={() => window.location.reload()}>
            {safeT('host.reloadWindow', 'Reload Window')}
          </button>
        )}
        {update?.phase !== 'ready' && updateButton}
        {canSkipSession && (
          <button
            type="button"
            data-recovery="open-empty"
            className={SECONDARY_BTN}
            onClick={() => {
              const requestId = nextRecoveryRequestId('openEmpty');
              openEmptyReqRef.current = requestId;
              setStatusError(undefined);
              postRecovery('openEmpty', { requestId });
            }}
          >
            {safeT('desktop.menu.newWindow', 'New Window')}
          </button>
        )}
        {canEnableSafeMode && (
          <button
            type="button"
            data-recovery="safe-mode"
            disabled={safeModeBusy}
            className={SECONDARY_BTN}
            onClick={() => {
              const requestId = nextRecoveryRequestId('enableSafeMode');
              safeModeReqRef.current = requestId;
              setStatusError(undefined);
              setSafeModeBusy(true);
              postRecovery('enableSafeMode', { requestId });
            }}
          >
            {safeT('host.safeMode', 'Safe Mode')}
          </button>
        )}
        {isDesktopChat && (
          <button type="button" data-recovery="show-log" className={SECONDARY_BTN} onClick={() => postRecovery('showLog')}>
            {safeT('desktop.menu.showLog', 'Show Log')}
          </button>
        )}
        <button type="button" data-recovery="copy" className={SECONDARY_BTN} onClick={copyDetails}>
          {copied ? safeT('alert.copied', 'Copied') : safeT('alert.copy', 'Copy')}
        </button>
      </div>
    </div>
  );
}
