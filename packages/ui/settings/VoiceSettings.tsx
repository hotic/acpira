import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { Download, Mic, RotateCw, X } from 'lucide-react';
import { MAX_VOICE_WORDS, MAX_VOICE_WORD_CHARS, VOICE_LANGUAGE_AUTO, voiceWords, type VoiceEngine } from '@acpira/shared/settings';
import { getLocale, t } from '../i18n';
import { Button, IconButton } from '../ui/Button';
import { askVoiceInfo, canRecognize, hasSystemSpeech, packFor, postVoice, useVoice, voiceEngine, voiceLanguage, type VoicePack } from '../voice';
import { DialogBody, Field, Section, Select, SettingsDialog, Switch } from '../chrome/controls';
import type { SettingsHandlers } from './SettingsShell';

const languageName = (lang: string) => {
  const name = new Intl.DisplayNames([getLocale()], { type: 'language' }).of(lang) ?? lang;
  return name.charAt(0).toLocaleUpperCase(getLocale()) + name.slice(1);
};

// A pack's download in whole megabytes, as the update page counts
const packSize = (bytes: number) => `${Math.max(1, Math.round(bytes / 1_000_000))} MB`;

const SEPARATORS = /[,，、;；\n]/;

// Voice input's rows in General's Input group: the switch, and the way to everything else. With nothing to recognize
// speech yet, switching it on leads to the packs, and the first one there switches it on, whether or not the dialog is
// still open. Its shortcut is on the Shortcuts page
export function VoiceRows({ on, onManage }: { on: SettingsHandlers; onManage: () => void }) {
  const voice = useVoice();
  const needsPack = !canRecognize(voice);
  // The first pack is what was missing. Saying so has the engine look again and tell every other window
  const have = voice.packs?.some(p => p.installed);
  const had = useRef(have);
  useEffect(() => {
    if (have && had.current === false) on.setSetting('voiceInput', true);
    had.current = have;
  }, [have, on]);
  return (
    <>
      <Field label={t('voice.start')} desc={t(needsPack ? 'settings.voice.needsPack' : 'settings.voice.inputDesc')}>
        <Switch checked={!needsPack && voice.prefs.voiceInput} onChange={v => { if (needsPack) onManage(); else on.setSetting('voiceInput', v); }} label={t('voice.start')} />
      </Field>
      <Field label={t('settings.voice.setup')} desc={t('settings.voice.desc')}>
        <Button aria-haspopup="dialog" onClick={onManage}>{t('settings.providers.manage')}</Button>
      </Field>
    </>
  );
}

// Everything about voice input but its switch: what recognizes, from which microphone, in which language, and the user's
// own words. Open to a switched-off voice input too
export function VoiceDialog({ on, onClose }: { on: SettingsHandlers; onClose: () => void }) {
  const voice = useVoice();
  const { voiceDevice, voiceLanguage: picked } = voice.prefs;
  // The offline engine picked here before it has a pack: the packs show, and the system's recognizer serves until one is there
  const [picking, setPicking] = useState(false);
  const pending = voiceEngine(voice) === 'system' && voice.prefs.voiceEngine === 'local' && (picking || !!voice.packs?.some(p => p.progress !== undefined || p.error));
  const engine = pending ? 'local' : voiceEngine(voice);
  // A microphone plugged in while the window was in the background shows once the window is back
  useEffect(() => {
    askVoiceInfo();
    window.addEventListener('focus', askVoiceInfo);
    return () => window.removeEventListener('focus', askVoiceInfo);
  }, []);
  const engines = [
    { value: 'local' as const, label: t('settings.voice.engine.local'), description: t('settings.voice.engine.localDesc') },
    { value: 'system' as const, label: t('settings.voice.engine.system'), description: t('settings.voice.engine.systemDesc') },
  ];
  const usual = voice.devices.find(d => d.default);
  const devices = [
    { value: '', label: t('settings.voice.device.default'), description: usual?.name },
    ...voice.devices.map(d => ({ value: d.id, label: d.name })),
  ];
  // Unplugged: the system's default one records meanwhile, and the choice stays for when it is back
  if (voiceDevice && !devices.some(d => d.value === voiceDevice)) devices.push({ value: voiceDevice, label: t('settings.voice.device.missing') });
  const languages = [
    { value: VOICE_LANGUAGE_AUTO, label: t('settings.voice.language.auto') },
    ...(voice.system ?? []).map(lang => ({ value: lang, label: languageName(lang) })),
  ];
  // A tag picked with the other engine reads as its language here
  const language = languages.find(l => l.value === picked) ?? languages.find(l => l.value.split('-')[0] === picked.split('-')[0]);
  // Offline every language of every pack is a choice, and picking one fetches its pack when that is not here yet. Meanwhile
  // the dictation goes on with a pack that is, and a download called off leaves that one picked
  const wanted = packFor(voice, (picked === VOICE_LANGUAGE_AUTO ? voice.prefs.locale : picked).split('-')[0]!);
  const using = voiceLanguage(voice, 'local');
  const coming = wanted && (wanted.progress !== undefined || !!wanted.error);
  const lang = coming ? wanted.langs.find(l => l === picked.split('-')[0]) ?? wanted.langs[0]! : using;
  const pack = packFor(voice, lang);
  const choices = !voice.packs ? [{ value: lang, label: languageName(lang) }] : voice.packs.flatMap(p => p.langs.map(l => ({
    value: l, label: p.langs.length > 1 ? languageName(l) : packName(p),
    description: p.installed ? undefined : t('settings.voice.language.download', { size: packSize(p.bytes) }),
  })));
  const pick = (next: string) => {
    on.setSetting('voiceLanguage', next);
    const to = packFor(voice, next);
    for (const p of voice.packs ?? []) if (p.progress !== undefined && p.id !== to?.id) postVoice({ type: 'voice', op: 'cancelDownload', pack: p.id });
    if (to && !to.installed && to.progress === undefined) postVoice({ type: 'voice', op: 'download', pack: to.id });
  };
  return (
    <SettingsDialog icon={<Mic />} title={t('settings.voice.setup')} pinTop onClose={onClose}><DialogBody>
      <Section>
        {hasSystemSpeech() && (
          <Field label={t('settings.voice.engine')} desc={pending ? t('settings.voice.engine.untilPack') : undefined}>
            <Select<VoiceEngine> options={engines} value={engine} onChange={v => { setPicking(v === 'local'); on.setSetting('voiceEngine', v); }} label={t('settings.voice.engine')} />
          </Field>
        )}
        <Field label={t('settings.voice.device')}>
          <Select options={devices} value={voiceDevice} onChange={v => on.setSetting('voiceDevice', v)} label={t('settings.voice.device')} />
        </Field>
        {engine === 'system' ? (
          <Field label={t('settings.voice.language')}>
            <Select options={languages} value={language?.value ?? VOICE_LANGUAGE_AUTO} onChange={v => on.setSetting('voiceLanguage', v)} label={t('settings.voice.language')} />
          </Field>
        ) : (
          <Field label={t('settings.voice.language')} desc={pack ? <PackState pack={pack} /> : t('settings.loading')}>
            {pack && !pack.installed && <PackAction pack={pack} />}
            <Select options={choices} value={lang} disabled={!voice.packs} onChange={pick} label={t('settings.voice.language')} />
          </Field>
        )}
        <Dictionary words={voice.prefs.voiceWords} auto={voice.prefs.voiceAutoWords} on={on} />
      </Section>
    </DialogBody></SettingsDialog>
  );
}

const packName = (pack: VoicePack) => [...pack.langs, ...(pack.also ?? [])].map(languageName).join(t('common.listSep'));

// The picked language's pack as the row's second line, always there so a download moves nothing below
function PackState({ pack }: { pack: VoicePack }) {
  if (pack.progress !== undefined) return <PackProgress value={pack.progress} label={packName(pack)} className="w-(--update-bar-w)" />;
  if (pack.error) return <span title={pack.error}>{t('voice.pack.failed')}</span>;
  return pack.installed ? t('settings.voice.language.downloaded') : t('settings.voice.language.download', { size: packSize(pack.bytes) });
}

// The one thing to do about a pack that is not here, beside the select
function PackAction({ pack }: { pack: VoicePack }) {
  const [op, icon, label] = pack.progress !== undefined ? ['cancelDownload', <X strokeWidth={1.75} />, t('voice.pack.cancel')] as const
    : ['download', pack.error ? <RotateCw strokeWidth={1.75} /> : <Download strokeWidth={1.75} />, t(pack.error ? 'common.retry' : 'voice.pack.download')] as const;
  return <IconButton title={label} aria-label={label} onClick={() => postVoice({ type: 'voice', op, pack: pack.id })}>{icon}</IconButton>;
}

function PackProgress({ value, label, className }: { value: number; label: string; className?: string }) {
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

// Names and terms the recognizer is told about, held by the field they are typed in. Enter, a comma or leaving the field
// keeps what is typed; a pasted list comes in as its words
function Dictionary({ words, auto, on }: { words: string[]; auto: boolean; on: SettingsHandlers }) {
  const [text, setText] = useState('');
  const input = useRef<HTMLInputElement>(null);
  const keep = (typed: string) => {
    // The newest stands last, next to the caret
    const next = voiceWords([...words, ...typed.split(SEPARATORS).map(w => w.trim()).filter(Boolean)]);
    if (next.length > words.length) on.setSetting('voiceWords', next);
    setText('');
  };
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.nativeEvent.isComposing) return;
    if (e.key === 'Enter') { e.preventDefault(); keep(text); }
    // Held down to clear the text, the key stops at the words
    else if (e.key === 'Backspace' && !text && !e.repeat && words.length) on.setSetting('voiceWords', words.slice(0, -1));
  };
  return (
    <>
      <Field stack label={t('settings.voice.words')}>
        <div className="flex min-h-ctl w-full min-w-0 cursor-text flex-wrap items-center gap-1.5 rounded-md border border-line bg-chip p-[calc(--spacing(2)-1px)] focus-within:border-line-strong"
          onMouseDown={e => { if (e.target === e.currentTarget) { e.preventDefault(); input.current?.focus(); } }}>
          {words.map(w => (
            <span key={w} className="inline-flex h-ctl-sm max-w-full items-center rounded-sm bg-hover pl-2 text-3 text-fg-1">
              <span className="truncate">{w}</span>
              <button type="button" title={t('common.remove')} aria-label={t('common.removeNamed', { name: w })} onClick={() => on.setSetting('voiceWords', words.filter(x => x !== w))}
                className="flex size-ctl-sm shrink-0 items-center justify-center rounded-sm text-fg-3 transition-colors hover:text-fg-1 focus-visible:text-fg-1"><X className="size-3" strokeWidth={2} /></button>
            </span>
          ))}
          <input ref={input} value={text} maxLength={MAX_VOICE_WORDS * MAX_VOICE_WORD_CHARS} disabled={words.length >= MAX_VOICE_WORDS} spellCheck={false}
            aria-label={t('settings.voice.words.add')} placeholder={t('settings.voice.words.add')}
            onChange={e => { const v = e.target.value; if (!(e.nativeEvent as InputEvent).isComposing && SEPARATORS.test(v)) keep(v); else setText(v); }}
            // A one-line field would run a pasted list's lines together
            onPaste={e => { const v = e.clipboardData.getData('text/plain'); if (SEPARATORS.test(v.trim())) { e.preventDefault(); keep(`${text}${v}`); } }}
            onBlur={() => keep(text)} onKeyDown={onKeyDown}
            className="h-ctl-sm min-w-24 flex-1 border-0 bg-transparent px-2 text-2 text-fg-1 outline-none placeholder:text-fg-3" />
        </div>
      </Field>
      <Field label={t('settings.voice.words.auto')} desc={t('settings.voice.words.autoDesc')}>
        <Switch checked={auto} onChange={v => on.setSetting('voiceAutoWords', v)} label={t('settings.voice.words.auto')} />
      </Field>
    </>
  );
}
