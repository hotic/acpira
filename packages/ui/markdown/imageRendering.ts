import { useSyncExternalStore } from 'react';
import { DEFAULT_SETTINGS, type ImageRendering } from '@acpira/shared/settings';
import { vscodeApi } from '../vscodeApi';

// The `imageRendering` setting, held outside the component tree: the Lightbox and the panel's image viewer read it
// wherever they mount, a choice in either's menu applies to every picture after and is written back as a shared
// setting. The App seeds it from each settings push; without a host (LAB, tests) a choice stays in memory
let mode: ImageRendering = DEFAULT_SETTINGS.imageRendering;
const listeners = new Set<() => void>();

function emit(next: ImageRendering): void {
  if (next === mode) return;
  mode = next;
  for (const l of listeners) l();
}

// Apply a Settings edit or host push without posting another change.
export function syncImageRendering(next: ImageRendering | undefined): void {
  emit(next ?? DEFAULT_SETTINGS.imageRendering);
}

// A choice from an image menu: applied at once, then persisted; the host's settings push echoes it back
export function setImageRendering(next: ImageRendering): void {
  emit(next);
  try { vscodeApi().postMessage({ type: 'setSetting', key: 'imageRendering', value: next }); } catch { /* no host */ }
}

function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => { listeners.delete(l); };
}

export function useImageRendering(): ImageRendering {
  return useSyncExternalStore(subscribe, () => mode);
}
