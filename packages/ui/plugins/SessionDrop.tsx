import { useEffect, useRef, useState, type DragEvent } from 'react';
import type { PluginSlot } from '@acpira/shared/plugins';
import { useHeldSession } from '../chat/heldSession';
import { pushShellToast } from '../desktop';
import { t } from '../i18n';
import { callPluginMethod, postToPiece } from '../pluginSlots';
import { cn } from '../ui/cn';

// A session handed to a piece's `drop` method: `{ kind: 'session', session, x, y }`, the point in CSS pixels from the
// piece's top-left corner (absent when sent from the session menu). `kind` leaves room for other things dropped later
export function sendSession(piece: PluginSlot, session: string, at?: { x: number; y: number }) {
  if (!piece.drop) return;
  callPluginMethod(piece.plugin, piece.drop, { kind: 'session', session, ...at }).catch(err => {
    pushShellToast({ type: 'toast', level: 'error', text: t('plugin.actionFailed', { name: piece.title || piece.plugin, error: err instanceof Error ? err.message : String(err) }) });
  });
}

// A piece's drop target for session rows (`contributes.ui[].drop`, docs/dev/plugins.md Interface). The frame is sandboxed
// with an opaque origin, so it never hears a drag started in the page: while a row is held, a clear layer over the frame
// takes the drop and tells the frame where the row is (`{ acpira: 'drag' }`, acpira.onDrag), so the piece can mark its
// own target. Mounted only during the drag, so it never takes the frame's clicks. The parent must be positioned
export function SessionDrop({ piece }: { piece: PluginSlot | undefined }) {
  const session = useHeldSession();
  const [over, setOver] = useState(false);
  const last = useRef('');
  const live = !!session && !!piece?.drop;
  const tell = (drag: { kind: 'session'; session: string; x: number; y: number } | null) => {
    if (!piece) return;
    const key = JSON.stringify(drag);
    if (key === last.current) return;
    last.current = key;
    postToPiece(piece.plugin, piece.id, { acpira: 'drag', drag });
  };
  // The drag ending anywhere (a drop elsewhere, Escape) unmounts the layer: the frame hears it leave
  useEffect(() => {
    if (!live) return;
    return () => { if (last.current && last.current !== 'null') tell(null); last.current = ''; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [live]);
  if (!live || !piece || !session) return null;
  const at = (e: DragEvent) => {
    const box = e.currentTarget.getBoundingClientRect();
    return { x: Math.round(e.clientX - box.left), y: Math.round(e.clientY - box.top) };
  };
  const take = (e: DragEvent) => {
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
    if (!over) setOver(true);
    tell({ kind: 'session', session, ...at(e) });
  };
  const leave = () => { setOver(false); tell(null); };
  const drop = (e: DragEvent) => {
    e.preventDefault();
    leave();
    sendSession(piece, session, at(e));
  };
  return (
    <div data-session-drop className={cn('absolute inset-0 z-10 rounded-[inherit] transition-shadow', over && 'ring-1 ring-inset ring-(--brand)')}
      onDragEnter={take} onDragOver={take} onDragLeave={leave} onDrop={drop} />
  );
}
