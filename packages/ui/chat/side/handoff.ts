import type { SideHandoffMode } from '@acpira/shared/settings';
import { roundOfTurn, sessionLink } from '@acpira/shared/sessionLinks';
import type { Draft, Turn, ViewEarlier } from '@acpira/shared/transcript';
import { macOS } from '../../desktop';
import { t } from '../../i18n';

export const SIDE_HANDOFF_SOURCE_ID = 'acpira.sideChat';

export function resolveHandoffMode(defaultMode: SideHandoffMode | undefined, altKey: boolean): SideHandoffMode {
  const base: SideHandoffMode = defaultMode === 'send' ? 'send' : 'composer';
  return altKey ? (base === 'send' ? 'composer' : 'send') : base;
}

export function handoffButtonLabel(mode: SideHandoffMode | undefined, excerpt = false): string {
  const composer = mode !== 'send';
  if (excerpt) return t(composer ? 'sideChat.excerptToComposer' : 'sideChat.excerpt');
  return t(composer ? 'sideChat.sendToComposer' : 'sideChat.send');
}

export function handoffButtonHint(mode: SideHandoffMode | undefined, excerpt = false): string {
  const composer = mode !== 'send';
  const mod = macOS ? 'Option' : 'Alt';
  const primary = composer && excerpt ? t('sideChat.excerptToComposerHint') : handoffButtonLabel(mode);
  const alt = t(composer ? 'sideChat.altHintSend' : 'sideChat.altHintComposer', { mod });
  return `${primary} (${alt})`;
}

// Package a side-chat reply or excerpt as a pasted-text attachment chip carrying its canonical `?turn=` session link,
// so the parent composer displays a clean previewable block instead of dumping raw prose into the textarea.
export function buildSideHandoffDraft(opts: {
  sessionId: string;
  title?: string;
  turnIndex: number;
  turns?: readonly Turn[];
  earlier?: ViewEarlier;
  text: string;
}): Draft {
  const cleanTitle = opts.title?.trim();
  const name = cleanTitle || t('sideChat.from');
  const round = opts.turns ? roundOfTurn(opts.turns, opts.turnIndex, opts.earlier) : undefined;
  const uri = sessionLink(opts.sessionId, undefined, round !== undefined ? { turn: round } : undefined);
  return {
    kind: 'text',
    name,
    text: opts.text,
    context: {
      sourceId: SIDE_HANDOFF_SOURCE_ID,
      sourceName: t('sideChat.from'),
      uri,
    },
  };
}

export function sameSideHandoffDraft(a: Draft, b: Draft): boolean {
  return a.kind === 'text' && b.kind === 'text'
    && a.context?.sourceId === SIDE_HANDOFF_SOURCE_ID
    && b.context?.sourceId === SIDE_HANDOFF_SOURCE_ID
    && a.context?.uri === b.context?.uri
    && a.text === b.text;
}
