import { Component, type ErrorInfo, type ReactNode } from 'react';
import { t } from '../i18n';
import { describeError, errorDetails, reportPageError, type PageError } from '../pageErrors';
import { Button } from './Button';
import { cn } from './cn';
import { useCopied } from './useCopied';

// Fall back to a plain English string when translation state itself is broken or unloaded.
export function safeT(key: Parameters<typeof t>[0], fallback: string, params?: Record<string, string | number>): string {
  try {
    return t(key, params) || fallback;
  } catch {
    return fallback;
  }
}

export function safeDescribeError(kind: PageError['kind'], thrown: unknown, componentStack?: string | null): PageError {
  try {
    return describeError(kind, thrown, componentStack);
  } catch {
    return { type: 'pageError', kind, message: 'Unexpected render error' };
  }
}

export function safeErrorDetails(error: PageError): string {
  try {
    return errorDetails(error);
  } catch {
    return error.message || 'Unexpected render error';
  }
}

export interface SectionBoundaryProps {
  name: string;
  // Changing this key (for example switching sessions) clears a caught error automatically.
  resetKey?: string | number;
  // Decorative or optional plugin regions render nothing instead of an inline card when broken.
  silent?: boolean;
  // Full-view overlay fallback (for example SettingsShell over the hidden chat shell).
  centered?: boolean;
  theme?: string;
  // Optional escape action rendered before Retry (for example Back or Close).
  action?: { label: string; onClick: () => void };
  className?: string;
  fallback?: (error: PageError, reset: () => void) => ReactNode;
  onError?: (error: PageError) => void;
  children?: ReactNode;
}

interface State {
  error?: PageError;
  prevResetKey?: string | number;
}

// Isolates localized render failures so one broken transcript, side window, panel, plugin card or settings view
// never unmounts the rest of the workbench. Renders children directly without a wrapper element while healthy.
export class SectionBoundary extends Component<SectionBoundaryProps, State> {
  override state: State = { prevResetKey: this.props.resetKey };

  static getDerivedStateFromError(thrown: unknown): Partial<State> {
    return { error: safeDescribeError('render', thrown) };
  }

  static getDerivedStateFromProps(props: SectionBoundaryProps, state: State): Partial<State> | null {
    if (props.resetKey !== state.prevResetKey) {
      return { error: undefined, prevResetKey: props.resetKey };
    }
    return null;
  }

  override componentDidCatch(thrown: unknown, info: ErrorInfo) {
    const error = safeDescribeError('render', thrown, info.componentStack);
    try { reportPageError(error); } catch { /* reporting must never throw */ }
    try { this.props.onError?.(error); } catch { /* listener must never throw */ }
    this.setState({ error });
  }

  private reset = () => {
    this.setState({ error: undefined });
  };

  override render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    if (this.props.silent) return null;
    if (this.props.fallback) return this.props.fallback(error, this.reset);
    const extra = this.props.action
      ? <Button size="sm" onClick={this.props.action.onClick}>{this.props.action.label}</Button>
      : undefined;
    const card = (
      <SectionErrorCard
        name={this.props.name}
        error={error}
        onReset={this.reset}
        extra={extra}
        className={this.props.centered ? cn('max-w-(--chat-w)', this.props.className) : this.props.className}
      />
    );
    if (!this.props.centered) return card;
    return (
      <div className="acp-shell relative flex h-full w-full items-center justify-center p-page" data-theme={this.props.theme}>
        {card}
      </div>
    );
  }
}

export function SectionErrorCard({ name, error, onReset, extra, className }: {
  name: string;
  error: PageError;
  onReset: () => void;
  extra?: ReactNode;
  className?: string;
}) {
  const { state, copy } = useCopied(safeErrorDetails(error));
  return (
    <div
      data-section-error={name}
      role="alert"
      className={cn('m-pad flex flex-col items-start gap-2 rounded-md border border-line bg-bg-1 p-pad text-fg-1', className)}
    >
      <div className="text-2 font-medium text-fg-strong">{safeT('notice.error.title', 'Something went wrong')}</div>
      <div className="max-h-32 w-full overflow-y-auto font-mono text-mono break-words whitespace-pre-wrap text-fg-2 select-text">
        {error.message}
      </div>
      <div className="flex flex-wrap gap-2">
        {extra}
        <Button size="sm" variant="primary" onClick={onReset}>{safeT('common.retry', 'Retry')}</Button>
        <Button size="sm" onClick={() => void copy()}>
          {state === 'copied' ? safeT('alert.copied', 'Copied') : safeT('alert.copy', 'Copy')}
        </Button>
      </div>
    </div>
  );
}
