import { Component, type ErrorInfo, type ReactNode } from 'react';
import { t } from './i18n';
import { describeError, errorDetails, type PageError } from './pageErrors';
import { Button } from './ui/Button';
import { useCopied } from './ui/useCopied';

// A render that throws unmounts the whole tree, which left the window as an empty background with nothing to act on.
// The root shows the error with a way back instead, and tells the host so the error is in its log
export class RootBoundary extends Component<{ report?: (error: PageError) => void; children?: ReactNode }, { error?: PageError }> {
  override state: { error?: PageError } = {};

  static getDerivedStateFromError(thrown: unknown) {
    return { error: describeError('render', thrown) };
  }

  override componentDidCatch(thrown: unknown, info: ErrorInfo) {
    const error = describeError('render', thrown, info.componentStack);
    this.props.report?.(error);
    this.setState({ error });
  }

  override render() {
    return this.state.error ? <ErrorPage error={this.state.error} /> : this.props.children;
  }
}

function ErrorPage({ error }: { error: PageError }) {
  const { state, copy } = useCopied(errorDetails(error));
  return (
    <div className="acp-shell relative flex h-full w-full flex-col items-center justify-center gap-3 px-page" role="alert">
      {/* The desktop window has no system title bar: keep it movable (the shell reads data-drag-region) */}
      <div className="absolute inset-x-0 top-0 h-hdr" data-drag-region />
      <div className="text-h font-medium text-fg-strong">{t('notice.error.title')}</div>
      <div className="max-h-1/3 max-w-full overflow-y-auto text-center font-mono text-mono break-words whitespace-pre-wrap text-fg-2 select-text">{error.message}</div>
      <div className="flex gap-2">
        <Button variant="primary" onClick={() => window.location.reload()}>{t('host.reloadWindow')}</Button>
        <Button onClick={() => void copy()}>{state === 'copied' ? t('alert.copied') : t('alert.copy')}</Button>
      </div>
    </div>
  );
}
