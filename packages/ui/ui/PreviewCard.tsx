import { useContext, type ComponentProps } from 'react';
import { PreviewCard as Base } from '@base-ui/react/preview-card';
import { ShellLayerContext, overlayWidth, popupClass, useShellPosition, type OverlayWidth } from './Overlay';
import { cn, cnState } from './cn';

// Hover cards: read-only detail for a row, opened by pointer rest or keyboard focus, never by a click. One Root with
// a handle serves a whole list; each row is a Trigger carrying its own payload
function Portal(props: Omit<ComponentProps<typeof Base.Portal>, 'container'>) {
  const layer = useContext(ShellLayerContext);
  return <Base.Portal {...props} container={layer ?? undefined} />;
}

// Beside the row first; a narrow shell (an IDE sidebar webview) falls back above or below it
function Positioner({ width = 'lg', className, side = 'right', align = 'start', sideOffset, collisionPadding, collisionBoundary, collisionAvoidance, ...props }: ComponentProps<typeof Base.Positioner> & { width?: OverlayWidth }) {
  const { shell, gap, pad, width: shellWidth } = useShellPosition();
  return (
    <Base.Positioner
      side={side}
      align={align}
      sideOffset={sideOffset ?? gap}
      collisionBoundary={collisionBoundary ?? shell}
      collisionPadding={collisionPadding ?? pad}
      collisionAvoidance={collisionAvoidance ?? { side: 'flip', align: 'shift', fallbackAxisSide: 'end' }}
      {...props}
      className={cnState(cn('z-30', overlayWidth[width]), className)}
      style={state => ({
        maxWidth: shellWidth ? shellWidth - pad * 2 : undefined,
        ...(typeof props.style === 'function' ? props.style(state) : props.style),
      })}
    />
  );
}

function Popup({ className, palette = 'widget', ...props }: ComponentProps<typeof Base.Popup> & { palette?: 'widget' | 'menu' | 'suggest' }) {
  return <Base.Popup data-palette={palette} {...props} className={cnState(cn(popupClass), className)} />;
}

export const PreviewCard = {
  Root: Base.Root,
  Trigger: Base.Trigger,
  Portal,
  Positioner,
  Popup,
  createHandle: Base.createHandle,
};
