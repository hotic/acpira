import { useEffect, useRef } from 'react';
import { useAppearance } from '../appearance';
import { mountOrb } from './orbEngine';
import type { OrbKind } from './presets';

// 20px inline Orb, exactly filling the lead slot, drawn by orbEngine.ts. Theme follows the nearest ancestor data-theme.
// Under motion: none (or OS reduced motion) it still paints a crisp static frame as the working indicator without rAF churn.
export function Orb({ kind, paused }: { kind: OrbKind; paused?: boolean }) {
  const { motion } = useAppearance();
  const still = !!paused || motion === 'none';
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current;
    return canvas ? mountOrb(canvas, kind, still) : undefined;
  }, [kind, still]);
  return (
    // `data-part="orb"` is a plugin style hook (STYLE_HOOKS); hidden, the canvas leaves the view and the engine stops drawing it
    <span data-part="orb" className="flex size-lead items-center justify-center">
      <canvas ref={ref} aria-hidden className="block size-lead" />
    </span>
  );
}
