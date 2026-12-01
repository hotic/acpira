import { useSyncExternalStore } from 'react';

// The session row being dragged out of the session list, if any, for the drop layers over plugin frames
// (plugins/SessionDrop.tsx): a sandboxed frame hears no drag started in the page, so the page catches the drop itself.
// Set by every row's drag, movable or not (pinned rows and lists without filing drag too), and cleared when it ends
let held: string | undefined;
const listeners = new Set<() => void>();

// A row that scrolls out of a chunk mid-drag hears no dragend: any drop or dragend reaching the window ends it too,
// after the drop's own handlers have read it
const release = () => { setTimeout(() => holdSession(undefined)); };

export function holdSession(id: string | undefined) {
  if (held === id) return;
  if (!held && id) { window.addEventListener('dragend', release, true); window.addEventListener('drop', release, true); }
  if (held && !id) { window.removeEventListener('dragend', release, true); window.removeEventListener('drop', release, true); }
  held = id;
  for (const l of listeners) l();
}

export const heldSession = () => held;

const subscribe = (l: () => void) => { listeners.add(l); return () => { listeners.delete(l); }; };

export function useHeldSession(): string | undefined {
  return useSyncExternalStore(subscribe, heldSession, heldSession);
}
