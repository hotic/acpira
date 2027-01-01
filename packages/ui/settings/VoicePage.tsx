import { useEffect, useState, type KeyboardEvent } from 'react';
import { Download, Plus, Trash2, X } from 'lucide-react';
import { MAX_VOICE_WORDS, MAX_VOICE_WORD_CHARS, VOICE_LANGUAGE_AUTO, voiceWords, type SettingsView, type VoiceEngine } from '@acpira/shared/settings';
import { t } from '../i18n';
import { Button, IconButton } from '../ui/Button';
import { askVoiceInfo, hasSystemSpeech, postVoice, useVoice, voiceEngine, type VoicePack } from '../voice';
import { languageName, packSize, PackProgress } from '../chat/VoiceBar';
import { Field, inputBox, ItemRow, Note, Section, SectionAction, Select, Switch } from '../chrome/controls';
import type { SettingsHandlers } from './SettingsShell';
import { useShortcutRows } from './ShortcutsPage';

// Voice input: what recognizes, from which microphone, in which language, the packs on disk and the user's own words
export function VoicePage({ settings, on }: { settings: SettingsView; on: SettingsHandlers }) {
  const voice = useVoice();
  const { voiceDevice, voiceLanguage } = voice.prefs;
  const engine = voiceEngine(voice);
  const shortcuts = useShortcutRows(settings, on);
  // A microphone plugged in while the page was in the background shows once the window is back
  useEffect(() => {
    askVoiceInfo();
    window.addEventListener('focus', askVoiceInfo);
    return () => window.removeEventListener('focus', askVoiceInfo);
  }, []);
  const packs = voice.packs ?? [];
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
  const spoken = engine === 'system' ? (voice.system ?? []).map(lang => ({ lang, there: true }))
    : packs.flatMap(p => p.langs.map(lang => ({ lang, there: p.installed })));
  const languages = [
    { value: VOICE_LANGUAGE_AUTO, label: t('settings.voice.language.auto'), description: undefined as string | undefined },
    ...spoken.map(({ lang, there }) => ({ value: lang, label: languageName(lang), description: there ? undefined : t('settings.voice.language.missing') })),
  ];
  // A tag picked with the other engine reads as its language here
  const language = languages.find(l => l.value === voiceLanguage) ?? languages.find(l => l.value.split('-')[0] === voiceLanguage.split('-')[0]);
  const dictate = shortcuts.defs.find(d => d.id === 'dictate');
  return (
    <>
      <Section title={t('settings.voice.recognition')}>
        {hasSystemSpeech() && (
          <Field label={t('settings.voice.engine')}>
            <Select<VoiceEngine> options={engines} value={engine} onChange={v => on.setSetting('voiceEngine', v)} label={t('settings.voice.engine')} />
          </Field>
        )}
        <Field label={t('settings.voice.device')}>
          <Select options={devices} value={voiceDevice} onChange={v => on.setSetting('voiceDevice', v)} label={t('settings.voice.device')} />
        </Field>
        <Field label={t('settings.voice.language')}>
          <Select options={languages} value={language?.value ?? VOICE_LANGUAGE_AUTO} onChange={v => on.setSetting('voiceLanguage', v)} label={t('settings.voice.language')} />
        </Field>
        {dictate && <div ref={shortcuts.box}>{shortcuts.renderRow(dictate, t('settings.voice.shortcut'))}</div>}
      </Section>

      {engine === 'local' && (
        <Section title={t('settings.voice.packs')}>
          {voice.packs ? packs.map(p => <PackRow key={p.id} pack={p} />) : <Note shimmer>{t('settings.loading')}</Note>}
        </Section>
      )}

      <Dictionary words={voice.prefs.voiceWords} auto={voice.prefs.voiceAutoWords} on={on} />
    </>
  );
}

function PackRow({ pack }: { pack: VoicePack }) {
  const name = pack.langs.map(languageName).join(t('common.listSep'));
  const post = (op: 'download' | 'cancelDownload' | 'remove') => postVoice({ type: 'voice', op, pack: pack.id });
  return (
    <ItemRow
      title={name}
      desc={<span title={pack.error}>{pack.error && pack.progress === undefined ? t('voice.pack.failed') : packSize(pack.bytes)}</span>}
      trailing={pack.progress !== undefined ? <>
        <PackProgress value={pack.progress} label={name} className="w-(--update-bar-w)" />
        <IconButton size="sm" className="-mr-ctl-sm-bleed" title={t('voice.pack.cancel')} aria-label={t('voice.pack.cancel')} onClick={() => post('cancelDownload')}><X strokeWidth={1.75} /></IconButton>
      </> : pack.installed
        ? <IconButton size="sm" className="-mr-ctl-sm-bleed" title={t('common.remove')} aria-label={t('common.removeNamed', { name })} onClick={() => post('remove')}><Trash2 strokeWidth={1.75} /></IconButton>
        : <SectionAction icon={<Download />} onClick={() => post('download')}>{t(pack.error ? 'common.retry' : 'voice.pack.download')}</SectionAction>}
    />
  );
}

// Names and terms the recognizer is told about. One field finds and adds: what is typed narrows the list, Enter keeps it.
// Several at once come separated by commas or line breaks
function Dictionary({ words, auto, on }: { words: string[]; auto: boolean; on: SettingsHandlers }) {
  const [text, setText] = useState('');
  const typed = text.split(/[,，、;；\n]/).map(w => w.trim()).filter(Boolean);
  const next = voiceWords([...typed, ...words]);
  const full = words.length >= MAX_VOICE_WORDS;
  const canAdd = !full && next.length > words.length;
  const add = () => {
    if (!canAdd) return;
    on.setSetting('voiceWords', next);
    setText('');
  };
  const query = typed.length === 1 ? typed[0]!.toLowerCase() : '';
  const shown = query && words.some(w => w.toLowerCase().includes(query)) ? words.filter(w => w.toLowerCase().includes(query)) : words;
  return (
    <Section title={t('settings.voice.words')} count={words.length || undefined}>
      <Field label={t('settings.voice.words.auto')} desc={t('settings.voice.words.autoDesc')}>
        <Switch checked={auto} onChange={v => on.setSetting('voiceAutoWords', v)} label={t('settings.voice.words.auto')} />
      </Field>
      <div className="flex flex-col gap-gap py-(--setting-row-pad)">
        <div className="flex items-center gap-2">
          <input value={text} maxLength={MAX_VOICE_WORDS * MAX_VOICE_WORD_CHARS} aria-label={t('settings.voice.words.find')} placeholder={t('settings.voice.words.find')} spellCheck={false}
            onChange={e => setText(e.target.value)} className={`${inputBox} h-ctl flex-1`}
            // A list pasted from elsewhere: a one-line field would run its lines together
            onPaste={e => { const v = e.clipboardData.getData('text/plain'); if (/\n/.test(v.trim())) { e.preventDefault(); setText(x => x + v.trim().replace(/\s*\n\s*/g, ', ')); } }}
            onKeyDown={(e: KeyboardEvent) => { if (e.key === 'Enter' && !e.nativeEvent.isComposing) { e.preventDefault(); add(); } }} />
          <Button disabled={!canAdd} onClick={add}><Plus className="size-icon" strokeWidth={1.75} />{t('settings.voice.words.add')}</Button>
        </div>
        {shown.length > 0 && (
          <ul className="m-0 flex list-none flex-wrap gap-1.5 p-0">
            {shown.map(w => (
              <li key={w} className="inline-flex h-ctl-sm max-w-full items-center gap-1 rounded-md bg-chip pl-2 text-3 text-fg-1">
                <span className="truncate">{w}</span>
                <button type="button" title={t('common.remove')} aria-label={t('common.removeNamed', { name: w })} onClick={() => on.setSetting('voiceWords', words.filter(x => x !== w))}
                  className="flex size-ctl-sm shrink-0 items-center justify-center rounded-md text-fg-3 transition-colors hover:text-fg-1 focus-visible:text-fg-1"><X className="size-3" strokeWidth={2} /></button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Section>
  );
}
