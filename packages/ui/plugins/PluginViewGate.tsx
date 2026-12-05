import { memo, useState } from 'react';
import type { PluginSessionView } from '@acpira/shared/plugins';
import { useAppearance } from '../appearance';
import { cn } from '../ui/cn';
import { Button } from '../ui/Button';
import { callPluginMethod } from '../pluginSlots';
import { pushShellToast } from '../desktop';

// Read-only composer gate for a hosted plugin view (`view/set` with `gate` and without `composer.enabled`).
// Reuses the exact `.composer-field` geometry and `[data-part="composer"]` hook so skins and dock spacing stay seamless.
export const PluginViewGate = memo(function PluginViewGate({ pluginView }: { pluginView: PluginSessionView }) {
  const { composer } = useAppearance();
  const flush = composer === 'flush';
  const [busyFor, setBusyFor] = useState<string>();
  const gate = pluginView.gate;
  if (!gate) return null;
  const key = `${pluginView.plugin}:${pluginView.id}`;
  const pending = busyFor === key || !!gate.action?.busy;

  const runAction = () => {
    if (pending || !gate.action) return;
    setBusyFor(key);
    void callPluginMethod(pluginView.plugin, 'view.action', { id: pluginView.id })
      .catch(e => {
        pushShellToast({ type: 'toast', level: 'error', text: e instanceof Error ? e.message : String(e) });
      })
      .finally(() => {
        setBusyFor(cur => (cur === key ? undefined : cur));
      });
  };

  return (
    <div className={cn(flush ? 'pt-0' : 'px-dock pb-dock')}>
      <div
        data-part="composer"
        data-plugin-gate
        className={cn('composer-field flex flex-col', flush ? 'rounded-none' : 'rounded-lg')}
      >
        <div className="px-composer-text pt-2.5 pb-1 text-1 text-fg-3 [overflow-wrap:anywhere]">
          {gate.line}
        </div>
        <div className="box-content flex min-h-ctl min-w-0 items-center gap-1 pl-pad pr-composer-end pt-1 pb-corner-b">
          <span className="min-w-0 flex-1" />
          {gate.action && (
            <Button
              variant="primary"
              className="h-ctl-sm"
              disabled={pending}
              aria-busy={pending || undefined}
              onClick={runAction}
            >
              {gate.action.label}
            </Button>
          )}
        </div>
      </div>
    </div>
  );
});
