import { memo, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { Mic, Square, X } from 'lucide-react';
import { useAppearance } from '../appearance';
import { getLocale, t, useLocale } from '../i18n';
import { shortcutHint, useActiveKeybindings } from '../keybindings';
import { Button, IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { still } from '../ui/Fold';
import { Popover } from '../ui/Popover';
import { packFor, postVoice, hasSystemSpeech, useVoice, voiceLanguage } from '../voice';
import type { Dictation, Take } from './dictation';

// The press leaves the caret and the selection in the field, where the words go
const keepFocus = (e: { preventDefault(): void }) => e.preventDefault();

export const languageName = (lang: string) => {
  const name = new Intl.DisplayNames([getLocale()], { type: 'language' }).of(lang) ?? lang;
  return name.charAt(0).toLocaleUpperCase(getLocale()) + name.slice(1);
};

// A pack's download in whole megabytes, as the update page counts
export const packSize = (bytes: number) => `${Math.max(1, Math.round(bytes / 1_000_000))} MB`;

const GIVE_WAY = { duration: 200, easing: 'cubic-bezier(.2, 0, 0, 1)' };

// Whether the microphone stands in send's place, lit: as long as there is nothing to send. A dictation keeps the answer, so the
// row under the recorder comes back as it left, or with send in place when its words went straight out. Typing moves the model
// chip and the glyphs to their new places; around a recording they are hidden and just stand there
export function useVoiceLead({ row, session, empty, recording }: { row: RefObject<HTMLElement | null>; session: string; empty: boolean; recording: boolean }): boolean {
  const [lead, setLead] = useState(empty);
  if (!recording && lead !== empty) setLead(empty);
  const before = useRef({ session, lead, recording });
  useLayoutEffect(() => {
    const { session: last, lead: led, recording: recorded } = before.current;
    before.current = { session, lead, recording };
    const el = row.current;
    const send = el?.lastElementChild;
    // Another session's draft is simply there
    if (!el || !send || last !== session || still(el)) return;
    // Send's arrow comes up where the microphone's glyph was
    if (led && !recorded && (!lead || recording)) send.querySelector('svg')?.animate([{ opacity: 0, transform: 'translateY(5px) scale(.7)' }, { opacity: 1, transform: 'none' }], GIVE_WAY);
    if (led === lead || recording || recorded) return;
    const mic = el.querySelector<HTMLElement>('.voice-mic');
    if (!mic) return;
    const look = getComputedStyle(el);
    const dx = (lead ? -1 : 1) * (mic.querySelector('button')!.offsetWidth + parseFloat(look.getPropertyValue('--mic-room')) + parseFloat(look.columnGap));
    for (let e = mic.previousElementSibling; e; e = e.tagName === 'FIELDSET' ? null : e.previousElementSibling) {
      e.animate([{ transform: `translateX(${dx}px)` }, { transform: 'none' }], GIVE_WAY);
    }
  }, [row, session, lead, recording]);
  return lead;
}

// The microphone: on send's own square while there is nothing to send (`lead`), small beside it otherwise (voice.css).
// Without the language's pack its press opens the download, which goes on into the recording
export const VoiceButton = memo(function VoiceButton({ dictation, disabled, lead, onOpenChange }: { dictation: Dictation; disabled: boolean; lead: boolean; onOpenChange: (open: boolean) => void }) {
  useLocale();
  useActiveKeybindings();
  const { asking, setAsking, begin } = dictation;
  const { send } = useAppearance();
  const hint = shortcutHint('dictate');
  const label = t('voice.start');
  return (
    <span className={cn('voice-mic', send === 'accent' && '[--send-bg-on:var(--accent)] [--send-ink-on:var(--accent-fg)]')} data-lead={lead || undefined}><Popover.Root open={asking} onOpenLifecycle={onOpenChange} onOpenChange={open => { if (open) begin(); else setAsking(false); }}>
      <Popover.Trigger render={<IconButton size="sm" className="rounded-sm" disabled={disabled}
        title={hint ? `${label} (${hint})` : label} aria-label={label} onMouseDown={keepFocus}><Mic strokeWidth={1.75} /></IconButton>} />
      <Popover.Portal><Popover.Positioner side="top" align="end" width="md"><Popover.Popup aria-label={label} className="p-pad">
        <PackPrompt onSystem={dictation.useSystem} />
      </Popover.Popup></Popover.Positioner></Popover.Portal>
    </Popover.Root></span>
  );
});

function PackPrompt({ onSystem }: { onSystem: () => void }) {
  const voice = useVoice();
  const lang = voiceLanguage(voice, 'local');
  const pack = packFor(voice, lang);
  if (!pack) return null;
  const busy = pack.progress !== undefined;
  const get = () => postVoice({ type: 'voice', op: 'download', pack: pack.id });
  return (
    <div className="flex flex-col gap-gap">
      <div className="flex flex-col gap-1">
        <span className="text-2 font-medium text-fg-1">{t('voice.pack.title', { language: languageName(lang) })}</span>
        <span className="text-3 text-fg-2" title={pack.error}>
          {pack.error && !busy ? t('voice.pack.failed') : t('voice.pack.desc', { size: packSize(pack.bytes) })}
        </span>
      </div>
      {/* One line in both states, so the start of the download moves nothing */}
      <div className="flex h-ctl items-center justify-end gap-2">
        {busy ? <>
          <PackProgress value={pack.progress!} label={t('voice.pack.title', { language: languageName(lang) })} className="flex-1" />
          <IconButton size="sm" title={t('voice.pack.cancel')} aria-label={t('voice.pack.cancel')} onMouseDown={keepFocus}
            onClick={() => postVoice({ type: 'voice', op: 'cancelDownload', pack: pack.id })}><X strokeWidth={1.75} /></IconButton>
        </> : <>
          {hasSystemSpeech() && <Button onMouseDown={keepFocus} onClick={onSystem}>{t('voice.pack.useSystem')}</Button>}
          <Button variant="primary" onMouseDown={keepFocus} onClick={get}>{t(pack.error ? 'common.retry' : 'voice.pack.download')}</Button>
        </>}
      </div>
    </div>
  );
}

export function PackProgress({ value, label, className }: { value: number; label: string; className?: string }) {
  const pct = Math.round(value * 100);
  return (
    <span className={`flex min-w-0 items-center gap-2 ${className ?? ''}`}>
      <span role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label={label} className="h-(--quota-track) min-w-0 flex-1 overflow-hidden rounded-full bg-active">
        <span className="block h-full rounded-full bg-fg-3 transition-[width] duration-(--quota-fill-duration) ease-out" style={{ width: `${pct}%` }} />
      </span>
      <span className="w-9 shrink-0 text-right text-3 text-fg-3 tabular-nums">{pct}%</span>
    </span>
  );
}

// The recorder, over the toolbar's own row while a dictation runs (voice.css): cancel, the wave, the time, stop.
// Send stays the toolbar's, where it was
export const VoiceBar = memo(function VoiceBar({ dictation }: { dictation: Dictation }) {
  useLocale();
  const { state, take, cancel, stop } = dictation;
  const on = state !== 'idle';
  return (
    <div className="voice-face" aria-hidden={!on} inert={!on}>
      <IconButton size="sm" className="voice-x shrink-0 rounded-sm" title={`${t('voice.cancel')} (Esc)`} aria-label={t('voice.cancel')} onMouseDown={keepFocus} onClick={cancel}><X strokeWidth={1.75} /></IconButton>
      {on ? <Wave take={take} /> : <span className="voice-wave" />}
      {on && <Clock from={take.from} />}
      <IconButton size="sm" className="shrink-0 rounded-sm" disabled={state === 'ending'} title={t('voice.stop')} aria-label={t('voice.stop')} onMouseDown={keepFocus} onClick={() => stop()}><Square className="size-3! fill-current" strokeWidth={0} /></IconButton>
    </div>
  );
});

const PITCH = 4;
const BAR = 2;
// CSS px a second; the levels come 20 to the second
const SPEED = 44;
// How far the picture runs behind the microphone, so a level is there before its bar is drawn
const LAG_MS = 180;

// Loudness as it was heard, running in from the right. One canvas: a bar per 90 ms would be a thousand elements a minute
function Wave({ take }: { take: Take }) {
  const { motion } = useAppearance();
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current;
    const g = canvas?.getContext('2d');
    if (!canvas || !g) return;
    let frame = 0;
    const draw = () => {
      const dpr = devicePixelRatio || 1;
      const [w, h] = [canvas.clientWidth, canvas.clientHeight];
      if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) { canvas.width = Math.round(w * dpr); canvas.height = Math.round(h * dpr); }
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, w, h);
      g.fillStyle = getComputedStyle(canvas).color;
      const run = take.from === undefined ? 0 : Math.max(0, performance.now() - LAG_MS - take.from) / 1000 * SPEED;
      for (let i = Math.floor(run / PITCH); ; i--) {
        const x = w - (run - i * PITCH) - BAR;
        if (x < -BAR) break;
        const level = i >= 0 ? take.levels[Math.floor(i * PITCH / SPEED * 20)] ?? 0 : 0;
        const bar = BAR + (h - BAR) * level * Math.min(1, (w - x) / 16);
        g.globalAlpha = (level > .04 ? .95 : .3) * Math.min(1, Math.max(0, x / 32));
        g.beginPath();
        g.roundRect(x, (h - bar) / 2, BAR, bar, 1);
        g.fill();
      }
      if (motion !== 'none') frame = requestAnimationFrame(draw);
    };
    draw();
    // Without motion the picture still follows the voice, a few steps a second
    const steps = motion === 'none' ? setInterval(draw, 400) : undefined;
    return () => { cancelAnimationFrame(frame); clearInterval(steps); };
  }, [take, motion]);
  return <canvas ref={ref} className="voice-wave text-fg-1" aria-hidden />;
}

function Clock({ from }: { from?: number }) {
  const [, tick] = useState(0);
  useEffect(() => { const id = setInterval(() => tick(n => n + 1), 250); return () => clearInterval(id); }, []);
  const s = from === undefined ? 0 : Math.max(0, Math.floor((performance.now() - from) / 1000));
  return <span role="timer" className="shrink-0 px-1 text-3 text-fg-3 tabular-nums">{Math.floor(s / 60)}:{String(s % 60).padStart(2, '0')}</span>;
}
