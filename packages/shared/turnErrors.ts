import type { TurnError } from './transcript';

const QUOTA_EXHAUSTED_RE = /usage (?:quota|limit) has been (?:exhausted|reached)|usage limit reached|^You've (?:hit|reached) your|out of usage|individual quota reached/i;

// Provider retryable flags can describe transport policy even when the same
// model input cannot fit. Keep the original error intact for copying/logging.
export function isContextLengthError(error: TurnError | undefined): boolean {
  if (!error) return false;
  return ['context_length_exceeded', 'context_window_exceeded', 'prompt_too_long'].includes(error.kind ?? '')
    || /\bprompt (?:to the model )?(?:was|is) too long\b|\bcontext (?:length|window) (?:exceeded|limit exceeded)\b|\bmaximum context length\b/i.test(error.message);
}

// Mirrors the host's is_quota_exhausted: resource_exhausted, an AIR limit failure with no remedies,
// or the plain quota messages CLIs emit when AIR is not negotiated.
export function isQuotaExhaustedError(error: TurnError | undefined): boolean {
  if (!error) return false;
  if (error.kind === 'resource_exhausted') return true;
  if (error.failureId !== undefined) return error.kind === 'limit' && Array.isArray(error.actions) && error.actions.length === 0;
  return QUOTA_EXHAUSTED_RE.test(error.message);
}
