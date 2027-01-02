import { describe, expect, it, vi } from 'vitest';
import { createCompletionDismiss, isCompletionDismissed } from './Completion';

describe('isCompletionDismissed', () => {
  it('suppresses any edit at the same token start after Escape', () => {
    const escaped = { start: 6 };
    expect(isCompletionDismissed(escaped, { start: 6, query: '' })).toBe(true);
    expect(isCompletionDismissed(escaped, { start: 6, query: 'foo' })).toBe(true);
    expect(isCompletionDismissed(escaped, { start: 0, query: 'foo' })).toBe(false);
    expect(isCompletionDismissed(escaped, undefined)).toBe(false);
  });

  it('stays closed on refocus after an outside click, then reopens when the query changes', () => {
    const clickedOut = { start: 0, query: '' };
    expect(isCompletionDismissed(clickedOut, { start: 0, query: '' })).toBe(true);
    expect(isCompletionDismissed(clickedOut, { start: 0, query: 'a' })).toBe(false);
    expect(isCompletionDismissed(clickedOut, { start: 5, query: '' })).toBe(false);
  });
});

describe('createCompletionDismiss', () => {
  const popup = { id: 'popup' };
  const input = { id: 'textarea' };
  const outside = { id: 'transcript' };
  const toolbar = { id: 'toolbar' };

  function make() {
    const onDismiss = vi.fn();
    const ctl = createCompletionDismiss({
      isInsidePopup: t => t === popup,
      isInsideInput: t => t === input,
      onDismiss,
    });
    return { ctl, onDismiss };
  }

  it('dismisses immediately when clicking outside both the popup and the textarea', () => {
    const { ctl, onDismiss } = make();
    ctl.onPointerDown(outside);
    expect(onDismiss).toHaveBeenCalledExactlyOnceWith('outside');

    ctl.onPointerDown(toolbar);
    expect(onDismiss).toHaveBeenCalledTimes(2);
  });

  it('keeps the popup open when clicking inside the textarea or popup', () => {
    const { ctl, onDismiss } = make();
    ctl.onPointerDown(input);
    ctl.onPopoverOpenChange(false, 'outside-press', input);
    ctl.onPointerDown(popup);
    expect(ctl.onPointerEnd()).toBe(true);
    expect(onDismiss).not.toHaveBeenCalled();
  });

  it('keeps the popup open during a scrollbar drag that blurs the textarea', () => {
    const { ctl, onDismiss } = make();
    ctl.onPointerDown(popup);
    // WebKit overlay scrollbars can blur the textarea with relatedTarget=null while pointer is down in the popup
    ctl.onInputBlur(null, false);
    expect(onDismiss).not.toHaveBeenCalled();
    expect(ctl.onPointerEnd()).toBe(true);

    // Subsequent outside blur (e.g. clicking an iframe or tabbing away) dismisses normally
    ctl.onInputBlur(outside, false);
    expect(onDismiss).toHaveBeenCalledExactlyOnceWith('outside');
  });

  it('dismisses on in-app textarea blur (iframe / Tab) but not when switching OS windows', () => {
    const { ctl, onDismiss } = make();
    // OS window blur keeps document.activeElement on the textarea
    ctl.onInputBlur(null, true);
    expect(onDismiss).not.toHaveBeenCalled();

    // Moving focus into the popup itself does not dismiss
    ctl.onInputBlur(popup, false);
    expect(onDismiss).not.toHaveBeenCalled();

    // Moving focus to an iframe or another control dismisses
    ctl.onInputBlur(null, false);
    expect(onDismiss).toHaveBeenCalledExactlyOnceWith('outside');
  });

  it('dismisses on Escape and non-input outside-press via Popover onOpenChange even when blurred', () => {
    const { ctl, onDismiss } = make();
    ctl.onPopoverOpenChange(false, 'escape-key');
    expect(onDismiss).toHaveBeenCalledExactlyOnceWith('escape');

    ctl.onPopoverOpenChange(false, 'outside-press', outside);
    expect(onDismiss).toHaveBeenLastCalledWith('outside');
  });
});
