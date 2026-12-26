// @vitest-environment happy-dom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { appearanceFromSettings, BASE_APPEARANCE, decodeAppearance, encodeAppearance } from '@acpira/shared/appearance';
import { DEFAULT_SETTINGS } from '@acpira/shared/settings';
import type { SettingsHandlers } from '../settings/SettingsShell';

function setDocHidden(hidden: boolean) {
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
}

describe('pauseMotionOnBlur', () => {
  beforeEach(() => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    setDocHidden(false);
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    document.documentElement.removeAttribute('data-window-blurred');
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
    document.documentElement.removeAttribute('data-window-blurred');
    delete window.__acpiraFocus;
    vi.resetModules();
  });

  it('defaults to pausing unfocused animations and round-trips through appearance helpers', () => {
    expect(BASE_APPEARANCE.pauseMotionOnBlur).toBe('on');
    const off = appearanceFromSettings(k => (k === 'pauseMotionOnBlur' ? 'off' : undefined));
    expect(off.pauseMotionOnBlur).toBe('off');
    expect(decodeAppearance(encodeAppearance(off), BASE_APPEARANCE)).toEqual(off);
    expect(appearanceFromSettings(k => (k === 'pauseMotionOnBlur' ? 'bogus' : undefined)).pauseMotionOnBlur).toBe('on');
  });

  it('pauses on blur by default, keeps animating when disabled, and still pauses while hidden', async () => {
    const motion = await import('../chrome/motion');
    const calls: boolean[] = [];
    const unsub = motion.subscribeWindowFocused(() => calls.push(motion.isWindowFocused()));

    expect(motion.isWindowFocused()).toBe(true);
    expect(document.documentElement.hasAttribute('data-window-blurred')).toBe(false);

    // Default on: losing window focus marks html[data-window-blurred] and notifies subscribers
    window.__acpiraFocus?.(false);
    expect(motion.isWindowFocused()).toBe(false);
    expect(document.documentElement.hasAttribute('data-window-blurred')).toBe(true);
    expect(calls).toEqual([false]);

    // Turning pauseMotionOnBlur off while unfocused immediately resumes animations
    motion.setPauseMotionOnBlur(false);
    expect(motion.isWindowFocused()).toBe(true);
    expect(document.documentElement.hasAttribute('data-window-blurred')).toBe(false);
    expect(calls).toEqual([false, true]);

    // Further blur events while off do not pause visible windows
    window.__acpiraFocus?.(true);
    window.__acpiraFocus?.(false);
    expect(motion.isWindowFocused()).toBe(true);
    expect(document.documentElement.hasAttribute('data-window-blurred')).toBe(false);
    expect(calls).toEqual([false, true]);

    // Fully hidden / minimized documents still pause even when pauseMotionOnBlur is off
    setDocHidden(true);
    document.dispatchEvent(new Event('visibilitychange'));
    expect(motion.isWindowFocused()).toBe(false);
    expect(document.documentElement.hasAttribute('data-window-blurred')).toBe(true);

    // Becoming visible again (still unfocused) resumes immediately when pauseMotionOnBlur is off
    setDocHidden(false);
    vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    document.dispatchEvent(new Event('visibilitychange'));
    expect(motion.isWindowFocused()).toBe(true);
    expect(document.documentElement.hasAttribute('data-window-blurred')).toBe(false);

    // Turning pauseMotionOnBlur back on while still unfocused restores the blurred state immediately
    motion.setPauseMotionOnBlur(true);
    expect(motion.isWindowFocused()).toBe(false);
    expect(document.documentElement.hasAttribute('data-window-blurred')).toBe(true);

    unsub();
  });

  it('keeps useAttended active while unfocused and past REST_MS when pauseMotionOnBlur is off', async () => {
    vi.useFakeTimers();
    const motion = await import('../chrome/motion');
    const { REST_MS, useAttended } = await import('../effects/attention');
    motion.watchWindowFocus();

    let attended = false;
    function Probe() {
      attended = useAttended(true);
      return null;
    }

    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);

    try {
      await act(async () => { root.render(createElement(Probe)); });
      expect(attended).toBe(true);

      // Default on: blur immediately rests, and idle past REST_MS while focused also rests
      await act(async () => { window.__acpiraFocus?.(false); });
      expect(attended).toBe(false);

      await act(async () => { window.__acpiraFocus?.(true); });
      expect(attended).toBe(true);
      await act(async () => { vi.advanceTimersByTime(REST_MS + 50); });
      expect(attended).toBe(false);

      // Disabling pauseMotionOnBlur keeps it active even unfocused and well past REST_MS
      await act(async () => {
        window.__acpiraFocus?.(false);
        motion.setPauseMotionOnBlur(false);
      });
      expect(attended).toBe(true);
      await act(async () => { vi.advanceTimersByTime(REST_MS * 3); });
      expect(attended).toBe(true);

      // Hidden documents still rest
      await act(async () => {
        setDocHidden(true);
        document.dispatchEvent(new Event('visibilitychange'));
      });
      expect(attended).toBe(false);

      // Re-enabling pauseMotionOnBlur while unfocused and visible returns to resting
      await act(async () => {
        setDocHidden(false);
        vi.spyOn(document, 'hasFocus').mockReturnValue(false);
        document.dispatchEvent(new Event('visibilitychange'));
        motion.setPauseMotionOnBlur(true);
      });
      expect(attended).toBe(false);
    } finally {
      await act(async () => { root.unmount(); });
    }
  });

  it('disables dependent settings controls across Appearance and General without unmounting them', async () => {
    const [{ AppearancePage }, { General }, { DesktopContext }] = await Promise.all([
      import('../settings/Appearance'),
      import('../settings/General'),
      import('../desktop'),
    ]);
    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);
    const on = { setSetting: vi.fn(), setAppearance: vi.fn() } as unknown as SettingsHandlers;

    try {
      // Appearance: enabled baseline
      await act(async () => {
        root.render(createElement(
          DesktopContext.Provider,
          { value: true },
          createElement(AppearancePage, { settings: DEFAULT_SETTINGS, appearance: { ...BASE_APPEARANCE, motion: 'on' }, on }),
        ));
      });
      const toggleOn = host.querySelector('button[aria-label="Pause animation when unfocused"]') as HTMLButtonElement | null;
      expect(toggleOn?.disabled).toBe(false);
      expect((host.querySelector('button[aria-label="Layout"]') as HTMLButtonElement | null)?.disabled).toBe(false);
      expect((host.querySelector('button[aria-label="Tool panel scope"]') as HTMLButtonElement | null)?.disabled).toBe(false);
      expect((host.querySelector('button[aria-label="Show step icons"]') as HTMLButtonElement | null)?.disabled).toBe(false);

      // Appearance: motion off, all steps off, all tool panels off -> dependent rows stay mounted and disabled
      await act(async () => {
        root.render(createElement(
          DesktopContext.Provider,
          { value: true },
          createElement(AppearancePage, {
            settings: { ...DEFAULT_SETTINGS, panelFiles: false, panelTerminal: false, panelBrowser: false },
            appearance: {
              ...BASE_APPEARANCE,
              motion: 'none',
              pauseMotionOnBlur: 'off',
              showThoughts: 'off',
              showCommentary: 'off',
              showReads: 'off',
              showCommands: 'off',
              showEdits: 'off',
              showOtherTools: 'off',
            },
            on,
          }),
        ));
      });
      const toggleOff = host.querySelector('button[aria-label="Pause animation when unfocused"]') as HTMLButtonElement | null;
      expect(toggleOff?.disabled).toBe(true);
      expect(toggleOff?.getAttribute('aria-checked')).toBe('false');
      expect((host.querySelector('button[aria-label="Layout"]') as HTMLButtonElement | null)?.disabled).toBe(true);
      expect((host.querySelector('button[aria-label="Tool panel scope"]') as HTMLButtonElement | null)?.disabled).toBe(true);
      for (const label of ['Show step icons', 'Open the running step’s details', 'Keep the process open when done', 'Show tool call input']) {
        expect((host.querySelector(`button[aria-label="${label}"]`) as HTMLButtonElement | null)?.disabled, label).toBe(true);
      }

      // General: autoCompact off disables both the custom NumberField input and the Select trigger
      await act(async () => {
        root.render(createElement(General, {
          settings: { ...DEFAULT_SETTINGS, autoCompact: false, compactAtTokens: 300_000 },
          agents: [{ id: 'acpira', name: 'Acpira', available: true }],
          on,
        }));
      });
      expect((host.querySelector('input[aria-label="Compaction threshold"]') as HTMLInputElement | null)?.disabled).toBe(true);
      expect((host.querySelector('button[aria-label="Compaction threshold"]') as HTMLButtonElement | null)?.disabled).toBe(true);
    } finally {
      await act(async () => { root.unmount(); });
    }
  });
});
