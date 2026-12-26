import { useRef, type ReactNode } from 'react';
import { Check, GitBranch, LoaderCircle, RefreshCw } from 'lucide-react';
import { t } from '../i18n';
import { cn } from '../ui/cn';

// Wrapped in a span rather than spinning the SVG directly so Blink keeps the transform on the compositor;
// size-full! overrides parent IconButton [&_svg]:size-icon rules so the rotating box and SVG share one centre
export const Spin = ({ className = 'size-icon', strokeWidth = 1.75 }: { className?: string; strokeWidth?: number }) => (
  <span className={cn('inline-flex shrink-0 items-center justify-center animate-spin live-spin', className)}>
    <LoaderCircle className="size-full!" strokeWidth={strokeWidth} />
  </span>
);
// Mirrors VS Code's $(sync) / $(sync~spin): rotate the sync glyph in place instead of swapping to a loader ring
export const SyncIcon = ({ spinning, className = 'size-icon' }: { spinning?: boolean; className?: string }) => (
  <span className={cn('inline-flex shrink-0 items-center justify-center', spinning && 'animate-spin live-spin', className)}><RefreshCw className="size-full!" strokeWidth={1.5} /></span>
);

// Cross-fade in a single slot. The sync glyph itself turns, then holds its angle while
// fading out. Other controls use a separate spinner; display:none stops it after the fade.
// Keep the outgoing arrow's color steady: WebKit restarts its opacity transition on
// every frame of a color transition inherited from the button.
export function ActionIcon({ icon: Icon, busy, done, className }: { icon: typeof Check; busy?: boolean; done?: boolean; className?: string }) {
  const layer = 'absolute inset-0 flex transition-[opacity,scale] duration-(--dur-open) ease-in-out';
  const out = 'scale-95 opacity-0';
  const sync = Icon === RefreshCw;
  return (
    <span aria-hidden className={cn('pointer-events-none relative inline-flex size-icon shrink-0', className)}>
      <span className={cn(layer, (done || (busy && !sync)) && out, sync && (busy || done) && 'text-fg-1')}>
        {sync ? <SyncIcon spinning={busy || done} className={cn('size-full', done && '[animation-play-state:paused]')} />
          : <Icon className="size-full!" strokeWidth={1.5} />}
      </span>
      {!sync && (
        <span className={cn(layer, 'transition-[opacity,scale,display] transition-discrete starting:scale-95 starting:opacity-0', !busy && 'hidden scale-95 opacity-0')}>
          {Icon === GitBranch || Icon === Check ? <Spin /> : <SyncIcon spinning />}
        </span>
      )}
      {Icon !== Check && <span className={cn(layer, 'text-ok', !done && out)}><Check className="size-full!" strokeWidth={2} /></span>}
    </span>
  );
}

// Each counter takes its gap with it as it folds. Keep the last number for the fade,
// otherwise clearing a count moves the branch and the spinning icon in a single frame.
function CountTrail({ children }: { children: ReactNode }) {
  const last = useRef(children);
  if (children) last.current = children;
  return (
    <span className="chip-trail tabular-nums" data-open={children ? '' : undefined} aria-hidden={!children || undefined}>
      <span>{last.current}</span>
    </span>
  );
}

// Commits to bring in and to send out, matching VS Code's typographic "1↓ 2↑" format.
// The repository row keeps its sync button after the last count folds; the primary action changes entirely.
export function Counts({ behind, ahead, fold }: { behind: number; ahead: number; fold?: boolean }) {
  const pull = behind > 0 && <span title={t('scm.behind', { n: behind })}>{behind}↓</span>;
  const push = ahead > 0 && <span title={t('scm.ahead', { n: ahead })}>{ahead}↑</span>;
  return fold
    ? <><CountTrail>{pull}</CountTrail><CountTrail>{push}</CountTrail></>
    : <span className="inline-flex items-center gap-1 tabular-nums">{pull}{push}</span>;
}
