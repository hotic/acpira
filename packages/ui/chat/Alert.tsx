import { useEffect, useState, type ReactNode } from 'react';
import { Check, Copy, X } from 'lucide-react';
import type { AgentTurn, TurnStop } from '@acpira/shared/transcript';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { isContextLengthError, isQuotaExhaustedError } from '@acpira/shared/turnErrors';
import { Card } from '../ui/Card';
import { Button, IconButton } from '../ui/Button';
import { t } from '../i18n';

export interface AlertProps {
  turn: AgentTurn;
  // Carry the failed turn on, or send an empty attempt again; a second failure reconnects first (error) / ask the agent to carry on (limits)
  onRetry: () => void;
  onContinue: () => void;
  onDismiss: () => void;
  onCompact?: () => void;
  // AIR sessionFailure 'new_session' action
  onNewSession?: () => void;
}

// Shared by the dock's alert cards (this one and chat/Notice): actions use the small in-card button height so a single-line
// card stays compact instead of growing to a full toolbar control
export const DOCK_BUTTON = 'h-ctl-sm px-2 text-3';

// A turn stopped short above the composer: a classified title and the agent's message on the left, the remedy action
// (retry for an error — demoted to secondary when marked non-retryable — carry on for a limit, compact for overflow)
// on the right, followed by copy-details and dismiss icons in the trail slot
export function Alert({ turn, onRetry, onContinue, onDismiss, onCompact, onNewSession }: AlertProps) {
  const stop = turn.stop as ShortStop;
  const err = turn.error;
  const contextTooLong = stop === 'error' && isContextLengthError(err);
  const quotaExhausted = stop === 'error' && !contextTooLong && isQuotaExhaustedError(err);
  const detail = [err?.code !== undefined ? String(err.code) : '', err?.kind ?? ''].filter(Boolean).join(t('common.metaSep'));
  const copyable = [err?.message, detail].filter(Boolean).join('\n');
  const titleKey: MsgKey = contextTooLong ? 'alert.contextLength.title'
    : quotaExhausted ? 'alert.quotaExhausted.title' : TITLE[stop];
  const message = contextTooLong ? t(onCompact ? 'alert.contextLength.text' : 'alert.contextLength.unsupported')
    : stop === 'error' ? err?.message || t('alert.error.unknown') : TEXT[stop] && t(TEXT[stop]);
  const retry = stop === 'error' && !contextTooLong && (err?.actions === undefined || err.actions.includes('retry'));
  const retryVariant = err?.retryable === false ? 'secondary' : 'primary';
  return (
    <DockCard
      role="alert"
      title={t(titleKey)}
      detail={copyable && <CopyDetail text={copyable} label={detail} />}
      text={message}
      // An AIR sessionFailure names its own remedies; 'login' has no button here because the Notice card owns sign-in.
      // Retry is the only remedy otherwise: it continues where the turn stopped and reconnects by itself on a repeat failure
      alt={stop === 'error' && !contextTooLong && err?.actions?.includes('new_session') === true && onNewSession
        && <Button variant="secondary" className={DOCK_BUTTON} onClick={onNewSession}>{t('notice.continueNew')}</Button>}
      actions={<>
        {retry && <Button variant={retryVariant} className={DOCK_BUTTON} title={t('alert.retryHint')} onClick={onRetry}>{t('common.retry')}</Button>}
        {(stop === 'max_tokens' || stop === 'max_turn_requests') && <Button variant="primary" className={DOCK_BUTTON} onClick={onContinue}>{t('alert.continue')}</Button>}
        {contextTooLong && onCompact && <Button variant="primary" className={DOCK_BUTTON} onClick={onCompact}>{t('alert.contextLength.compact')}</Button>}
      </>}
      trail={<IconButton size="sm" aria-label={t('common.close')} onClick={onDismiss}><X strokeWidth={1.5} /></IconButton>}
    />
  );
}

// The skeleton every dock card shares (this alert, chat/Notice): a title with its explanation as one block, the
// actions beside that block and centred on it, the primary last, and small icon controls (copy details, dismiss, re-check)
// at the end. `alt` is the way around the primary (a menu or a second button): with one, a card below the notice tier takes
// the question card's shape, the actions in a footer under a hairline with `alt` at its start (styles/chat.css).
// No glyph leads the title: beside two lines of text it read as a stray mark
export function DockCard({ title, detail, text, textRole, alt, actions, trail, role, busy }: {
  title: string; detail?: ReactNode; text?: ReactNode; textRole?: 'status'; alt?: ReactNode; actions?: ReactNode; trail?: ReactNode; role?: 'alert'; busy?: boolean;
}) {
  const hasTrail = !!(detail || trail);
  return (
    <div className="px-dock">
      <Card role={role} className="dock-card">
        <div className="dock-card-body" data-foot={alt ? '' : undefined}>
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="min-w-0 truncate text-2 font-medium text-fg-1" title={title}>{title}</span>
            {text && <p role={textRole} className="m-0 whitespace-pre-wrap text-3 text-fg-2 [overflow-wrap:anywhere]">{text}</p>}
          </div>
          <fieldset disabled={busy} aria-busy={busy} className="dock-card-actions disabled:opacity-60">
            {alt && <span className="dock-card-alt flex min-w-0">{alt}</span>}
            {actions}
          </fieldset>
          {hasTrail && <span className="dock-card-trail flex items-center gap-0.5">{detail}{trail}</span>}
        </div>
      </Card>
    </div>
  );
}

type ShortStop = Exclude<TurnStop, 'end_turn' | 'cancelled'>;

const TITLE: Record<ShortStop, MsgKey> = {
  error: 'alert.error.title',
  refusal: 'alert.refusal.title',
  max_tokens: 'alert.maxTokens.title',
  max_turn_requests: 'alert.maxTurns.title',
};

const TEXT: Record<ShortStop, MsgKey | undefined> = {
  error: undefined,
  refusal: 'alert.refusal.text',
  max_tokens: 'alert.maxTokens.text',
  max_turn_requests: 'alert.maxTurns.text',
};

// Quiet trail icon button that copies the raw error details (including protocol code/kind) without cluttering the title row
export function CopyDetail({ text, label }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const h = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(h);
  }, [copied]);
  const caption = copied ? t('alert.copied') : label ? t('alert.copyWith', { detail: label }) : t('alert.copy');
  return (
    <IconButton
      size="sm"
      aria-label={caption}
      title={copied ? t('alert.copied') : `${caption}\n${text}`}
      onClick={() => { void navigator.clipboard.writeText(text).then(() => setCopied(true)); }}
    >
      {copied ? <Check className="text-ok" strokeWidth={1.75} /> : <Copy strokeWidth={1.5} />}
    </IconButton>
  );
}

// Whether this turn is one the card should stand up for: it ended short and the session is otherwise usable (a login problem has the Notice)
export function isShortStop(turn: AgentTurn | undefined): turn is AgentTurn & { stop: ShortStop } {
  return !!turn?.stop && turn.stop !== 'end_turn' && turn.stop !== 'cancelled';
}
