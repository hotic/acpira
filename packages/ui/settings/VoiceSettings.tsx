import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { Download, Plus, Trash2, X } from 'lucide-react';
import { MAX_VOICE_WORDS, MAX_VOICE_WORD_CHARS, VOICE_LANGUAGE_AUTO, voiceWords, type VoiceEngine } from '@acpira/shared/settings';
import { getLocale, t } from '../i18n';
import { IconButton } from '../ui/Button';
import { DropdownMenu } from '../ui/DropdownMenu';
import { askVoiceInfo, canRecognize, hasSystemSpeech, packFor, postVoice, useVoice, voiceEngine, voiceLanguage, type VoicePack } from '../voice';
import { Field, ItemRow, Note, Section, SectionAction, Select, Switch } from '../chrome/controls';
import type { SettingsHandlers } from './SettingsShell';

const languageName = (lang: string) => {
  const name = new Intl.DisplayNames([getLocale()], { type: 'language' }).of(lang) ?? lang;
  return name.charAt(0).toLocaleUpperCase(getLocale()) + name.slice(1);
};

// A pack's download in whole megabytes, as the update page counts
const packSize = (bytes: number) => `${Math.max(1, Math.round(bytes / 1_000_000))} MB`;

const SEPARATORS = /[,，、;；\n]/;

// Voice input's groups on General: the switch, what recognizes, from which microphone, with which pack (the system's
// recognizer: in which language), the packs, and the user's own words. Switched off, only the switch is left; with nothing
// to recognize speech yet, the switch waits for the first pack, offered right under it. Its shortcut is on the Shortcuts page
export function VoiceSettings({ on }: { on: SettingsHandlers }) {
  const voice = useVoice();
  const needsPack = !canRecognize(voice);
  const active = !needsPack && voice.prefs.voiceInput;
  const open = active || needsPack;
  const { voiceDevice, voiceLanguage: picked } = voice.prefs;
  // The offline engine picked here before it has a pack: the packs show, and the system's recognizer serves until one is there
  const [picking, setPicking] = useState(false);
  const pending = voiceEngine(voice) === 'system' && voice.prefs.voiceEngine === 'local' && (picking || !!voice.packs?.some(p => p.progress !== undefined || p.error));
  const engine = pending ? 'local' : voiceEngine(voice);
  // The first pack is what was missing. Saying so has the engine look again and tell every other window
  const have = voice.packs?.some(p => p.installed);
  const had = useRef(have);
  useEffect(() => {
    if (have && had.current === false) on.setSetting('voiceInput', true);
    had.current = have;
  }, [have, on]);
  // A microphone plugged in while the window was in the background shows once the window is back
  useEffect(() => {
    if (!open) return;
    askVoiceInfo();
    window.addEventListener('focus', askVoiceInfo);
    return () => window.removeEventListener('focus', askVoiceInfo);
  }, [open]);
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
  // Offline it is a pack on disk that is chosen. One shared by several languages cannot tell them apart, so each of them is a choice
  const lang = voiceLanguage(voice, 'local');
  const needed = packFor(voice, lang);
  const choices = (voice.packs ?? []).filter(p => p.installed)
    .flatMap(p => (p.langs.length > 1 ? p.langs.map(l => ({ value: l, label: languageName(l) })) : [{ value: p.langs[0]!, label: packName(p) }]));
  return (
    <>
      <Section title={t('settings.group.voice')}>
        <Field label={t('voice.start')} desc={t(needsPack ? 'settings.voice.needsPack' : 'settings.voice.inputDesc')} disabled={needsPack}>
          <Switch checked={active} disabled={needsPack} onChange={v => on.setSetting('voiceInput', v)} label={t('voice.start')} />
        </Field>
        {active && hasSystemSpeech() && (
          <Field label={t('settings.voice.engine')} desc={pending ? t('settings.voice.engine.untilPack') : undefined}>
            <Select<VoiceEngine> options={engines} value={engine} onChange={v => { setPicking(v === 'local'); on.setSetting('voiceEngine', v); }} label={t('settings.voice.engine')} />
          </Field>
        )}
        {active && <Field label={t('settings.voice.device')}>
          <Select options={devices} value={voiceDevice} onChange={v => on.setSetting('voiceDevice', v)} label={t('settings.voice.device')} />
        </Field>}
        {active && (engine === 'system' ? (
          <Field label={t('settings.voice.language')}>
            <Select options={languages} value={language?.value ?? VOICE_LANGUAGE_AUTO} onChange={v => on.setSetting('voiceLanguage', v)} label={t('settings.voice.language')} />
          </Field>
        ) : choices.length > 0 && (
          <Field label={t('settings.voice.pack')}>
            <Select options={choices} value={lang} onChange={v => on.setSetting('voiceLanguage', v)} label={t('settings.voice.pack')} />
          </Field>
        ))}
      </Section>

      {open && engine === 'local' && <Packs packs={voice.packs} needed={needed} />}

      {active && <Dictionary words={voice.prefs.voiceWords} auto={voice.prefs.voiceAutoWords} on={on} />}
    </>
  );
}

const packName = (pack: VoicePack) => [...pack.langs, ...(pack.also ?? [])].map(languageName).join(t('common.listSep'));

// The packs on this machine, and the one the dictation still needs; the others wait in the menu
function Packs({ packs, needed }: { packs: VoicePack[] | undefined; needed: VoicePack | undefined }) {
  const here = (p: VoicePack) => p.installed || p.progress !== undefined || !!p.error || p.id === needed?.id;
  const more = packs?.filter(p => !here(p)) ?? [];
  return (
    <Section title={t('settings.voice.packs')} stableHead action={more.length > 0 && <DropdownMenu.Root>
      <DropdownMenu.Trigger render={<SectionAction icon={<Plus />} className="data-[popup-open]:bg-hover data-[popup-open]:text-fg-1">{t('settings.voice.packs.add')}</SectionAction>} />
      <DropdownMenu.Portal><DropdownMenu.Positioner align="end" width="md"><DropdownMenu.Popup>
        {more.map(p => (
          <DropdownMenu.Item key={p.id} onClick={() => postVoice({ type: 'voice', op: 'download', pack: p.id })}>
            <span className="min-w-0 flex-1 truncate">{packName(p)}</span>
            <span className="shrink-0 text-3 text-fg-3 tabular-nums">{packSize(p.bytes)}</span>
          </DropdownMenu.Item>
        ))}
      </DropdownMenu.Popup></DropdownMenu.Positioner></DropdownMenu.Portal>
    </DropdownMenu.Root>}>
      {packs ? packs.filter(here).map(p => <PackRow key={p.id} pack={p} />) : <Note shimmer>{t('settings.loading')}</Note>}
    </Section>
  );
}

// One line: the languages, then the size (or how far the download is), then the one thing to do about it, all in columns
function PackRow({ pack }: { pack: VoicePack }) {
  const name = packName(pack);
  const post = (op: 'download' | 'cancelDownload' | 'remove') => postVoice({ type: 'voice', op, pack: pack.id });
  const [op, icon, label] = pack.progress !== undefined ? ['cancelDownload', <X strokeWidth={1.75} />, t('voice.pack.cancel')] as const
    : pack.installed ? ['remove', <Trash2 strokeWidth={1.75} />, t('common.removeNamed', { name })] as const
    : ['download', <Download strokeWidth={1.75} />, t(pack.error ? 'common.retry' : 'voice.pack.download')] as const;
  return (
    <ItemRow
      title={name}
      trailing={<>
        {pack.progress !== undefined ? <PackProgress value={pack.progress} label={name} className="w-(--update-bar-w)" />
          : <span className="truncate text-3 text-fg-3 tabular-nums" title={pack.error}>{pack.error ? t('voice.pack.failed') : packSize(pack.bytes)}</span>}
        <IconButton size="sm" className="-mr-ctl-sm-bleed" title={label} aria-label={label} onClick={() => post(op)}>{icon}</IconButton>
      </>}
    />
  );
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
    <Section title={t('settings.voice.words')}>
      {/* As far from the rules above and below as from the block's sides (`px-3`) */}
      <div className="py-3">
        <div className="flex min-h-ctl cursor-text flex-wrap items-center gap-1.5 rounded-md border border-line bg-chip p-[calc(--spacing(2)-1px)] focus-within:border-line-strong"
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
      </div>
      <Field label={t('settings.voice.words.auto')} desc={t('settings.voice.words.autoDesc')}>
        <Switch checked={auto} onChange={v => on.setSetting('voiceAutoWords', v)} label={t('settings.voice.words.auto')} />
      </Field>
    </Section>
  );
}
