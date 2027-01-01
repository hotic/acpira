import { useEffect, useState, type KeyboardEvent, type ReactNode } from 'react';
import { useDesktop } from '../desktop';
import type { AgentInfo } from '@acpira/shared/transcript';
import { ACCOUNT_SWITCH_STRATEGIES, AGENT_CPU_CAP, AGENT_PRIORITIES, AUTO_PROXY_URL, FILE_OPENER_NAMES, FILE_OPENERS, COMPACT_AT_MODEL, DEFAULT_SETTINGS, MIN_COMPACT_AT_TOKENS, proxyUrl, SECRETS_STORE_MODES, SESSION_SCOPES, SIDE_HANDOFF_MODES, type AccountSwitchStrategy, type AgentPriority, type FileOpener, type SecretsStoreMode, type SessionScope, type SettingsView, type SideHandoffMode } from '@acpira/shared/settings';
import { LANGUAGES, type Language } from '@acpira/shared/i18n/core';
import { launchable, pickDefaultAgent } from '@acpira/shared/agentOrder';
import { AgentMark } from '../chat/AgentMark';
import { MarkSvg } from '../chrome/marks';
import { playChime } from '../effects/chime';
import { t } from '../i18n';
import { Button } from '../ui/Button';
import { canDictate, canRecognize, useVoice, useVoiceOn } from '../voice';
import { Field, NumberField, Section, Select, Switch } from '../chrome/controls';
import type { SettingsHandlers } from './SettingsShell';
import { TourSection } from './TourSection';
import { VoiceDialog } from './VoiceDialog';

// The threshold field works in thousands of tokens
const K = 1000;

// Editor mark ids in chat/marks.tsx; `cursor` is scaled slightly to match the optical inset of the other solid editor marks
const FILE_OPENER_MARK: Record<FileOpener, string> = {
  system: 'systemApp', code: 'vscode', cursor: 'cursor', windsurf: 'windsurf', zed: 'zed', subl: 'subl', idea: 'intellij',
};
const openerIcon = (o: FileOpener): ReactNode => (
  <MarkSvg
    id={FILE_OPENER_MARK[o]}
    name={o === 'system' ? undefined : FILE_OPENER_NAMES[o]}
    className={o === 'cursor' ? 'scale-90' : undefined}
  />
);

// General: the shell's own knobs. Rendering preferences live on the Appearance page; the LAB appearance axes (bar motion) stay design decisions.
// The settings shell owns the page heading and content measure. `onTour`: getting started at the foot (VS Code, which has
// no About page). `voice`: the voice input dialog is open
export function General({ settings, agents, on, onTour, voice, onVoice }: { settings: SettingsView; agents: AgentInfo[]; on: SettingsHandlers; onTour?: () => void; voice?: boolean; onVoice?: (open: boolean) => void }) {
  const desktop = useDesktop();
  const voiceOn = useVoiceOn();
  const needsPack = !canRecognize(useVoice());
  // `auto` follows the host's language: the editor's in an IDE, the system's in the desktop app (app.getLocale)
  const languages = LANGUAGES.map(l => ({ value: l, label: t(desktop && l === 'auto' ? 'settings.language.system' : `settings.language.${l}` as const) }));
  // Switched-off and missing agents are not offered; a default that is either reads as the agent new sessions actually fall back to
  const agentOptions = launchable(agents).map(a => ({ value: a.id, label: a.name, icon: <AgentMark id={a.id} name={a.name} /> }));
  const scopes = SESSION_SCOPES.map(s => ({ value: s, label: t(`settings.sessionScope.${s}` as const) }));
  const switchStrategies = ACCOUNT_SWITCH_STRATEGIES.map(s => ({ value: s, label: t(`settings.accountSwitch.${s}` as const) }));
  const agentPriorities = AGENT_PRIORITIES.map(p => ({ value: p, label: t(`settings.agentPriority.${p}` as const) }));
  const secretsStoreModes = SECRETS_STORE_MODES.map(m => ({ value: m, label: t(`settings.secretsStore.${m}` as const) }));
  const sideHandoffModes = SIDE_HANDOFF_MODES.map(m => ({ value: m, label: t(`settings.sideHandoffMode.${m}` as const) }));
  const fileOpeners = FILE_OPENERS.map(o => ({ value: o, label: o === 'system' ? t('settings.openFilesWith.system') : FILE_OPENER_NAMES[o], icon: openerIcon(o) }));
  return (
    <>
      <Section title={t('settings.group.basic')}>
        <Field label={t('settings.language')} desc={t('settings.language.desc')}>
          <Select<Language> options={languages} value={settings.language} onChange={v => on.setSetting('language', v)} label={t('settings.language')} />
        </Field>
        <Field label={t('settings.defaultAgent')} desc={t('settings.defaultAgent.desc')}>
          <Select options={agentOptions} value={pickDefaultAgent(agents, settings.defaultAgent)} onChange={v => on.setSetting('defaultAgent', v)} label={t('settings.defaultAgent')} />
        </Field>
        {/* IDE shells open files in their own editor; the desktop app asks the system or an editor's command line */}
        {desktop && (
          <Field label={t('settings.openFilesWith')} desc={t('settings.openFilesWith.desc')}>
            <Select<FileOpener> options={fileOpeners} value={settings.openFilesWith} onChange={v => on.setSetting('openFilesWith', v)} label={t('settings.openFilesWith')} />
          </Field>
        )}
        <Field label={t('settings.autoTitle')} desc={t('settings.autoTitle.desc')}>
          <Switch checked={settings.autoTitle} onChange={v => on.setSetting('autoTitle', v)} label={t('settings.autoTitle')} />
        </Field>
        {/* The desktop app always lists every project, grouped (rust/crates/acpira-desktop/src/settings.rs seeds `all`) */}
        {!desktop && <Field label={t('settings.sessionScope')} desc={t('settings.sessionScope.desc')}>
          <Select<SessionScope> options={scopes} value={settings.sessionScope} onChange={v => on.setSetting('sessionScope', v)} label={t('settings.sessionScope')} />
        </Field>}
      </Section>

      <Section title={t('settings.group.input')}>
        {canDictate() && <>
          {/* With nothing to recognize speech yet, switching it on leads to the packs; the first one there switches it on */}
          <Field label={t('voice.start')} desc={t(needsPack ? 'settings.voice.needsPack' : 'settings.voice.inputDesc')}>
            <Switch checked={voiceOn} onChange={v => { if (needsPack) onVoice?.(true); else on.setSetting('voiceInput', v); }} label={t('voice.start')} />
          </Field>
          <Field label={t('settings.voice.setup')} desc={t('settings.voice.desc')} disabled={!voiceOn}>
            <Button disabled={!voiceOn} aria-haspopup="dialog" onClick={() => onVoice?.(true)}>{t('settings.providers.manage')}</Button>
          </Field>
        </>}
        <Field label={t('settings.shareEditorSelection')} desc={t('settings.shareEditorSelection.desc')}>
          <Switch checked={settings.shareEditorSelection} onChange={v => on.setSetting('shareEditorSelection', v)} label={t('settings.shareEditorSelection')} />
        </Field>
        <Field label={t('settings.steerQueued')} desc={t('settings.steerQueued.desc')}>
          <Switch checked={settings.steerQueued} onChange={v => on.setSetting('steerQueued', v)} label={t('settings.steerQueued')} />
        </Field>
        <Field label={t('settings.sideHandoffMode')} desc={t('settings.sideHandoffMode.desc')}>
          <Select<SideHandoffMode> options={sideHandoffModes} value={settings.sideHandoffMode} onChange={v => on.setSetting('sideHandoffMode', v)} label={t('settings.sideHandoffMode')} />
        </Field>
      </Section>

      <Section title={t('settings.compaction.title')}>
        <Field label={t('settings.autoCompact')} desc={t('settings.autoCompact.desc')}>
          <Switch checked={settings.autoCompact} onChange={v => on.setSetting('autoCompact', v)} label={t('settings.autoCompact')} />
        </Field>
        <Field label={t('settings.compactAt')} desc={t('settings.compactAt.desc')} disabled={!settings.autoCompact}>
          <CompactAtField value={settings.compactAtTokens} disabled={!settings.autoCompact} onCommit={v => on.setSetting('compactAtTokens', v)} />
        </Field>
      </Section>

      <Section title={t('settings.group.run')}>
        <Field label={t('settings.accountSwitch')} desc={t('settings.accountSwitch.desc')}>
          <Select<AccountSwitchStrategy> options={switchStrategies} value={settings.accountSwitch} onChange={v => on.setSetting('accountSwitch', v)} label={t('settings.accountSwitch')} />
        </Field>
        <Field label={t('settings.agentCpuCap')} desc={t('settings.agentCpuCap.desc')}>
          <NumberField
            value={settings.agentCpuCap}
            min={AGENT_CPU_CAP.min}
            max={AGENT_CPU_CAP.max}
            step={10}
            unit="%"
            label={t('settings.agentCpuCap')}
            onCommit={v => on.setSetting('agentCpuCap', v)}
          />
        </Field>
        <Field label={t('settings.agentPriority')} desc={t('settings.agentPriority.desc')}>
          <Select<AgentPriority> options={agentPriorities} value={settings.agentPriority} onChange={v => on.setSetting('agentPriority', v)} label={t('settings.agentPriority')} />
        </Field>
        <Field label={t('settings.proxy')} desc={t('settings.proxy.desc')}>
          <ProxyField value={settings.proxy} onCommit={v => on.setSetting('proxy', v)} />
        </Field>
        <Field label={t('settings.secretsStore')} desc={t('settings.secretsStore.desc')}>
          <Select<SecretsStoreMode> options={secretsStoreModes} value={settings.secretsStore} onChange={v => on.setSetting('secretsStore', v)} label={t('settings.secretsStore')} />
        </Field>
      </Section>

      <Section title={t('settings.notifications.title')}>
        <Field label={t('settings.notifySound')} desc={t('settings.notifySound.desc')}>
          {/* Switching it on plays a preview: the user hears it, and the click lets the page's audio start later on its own.
              The setting is saved first, so the switch flips even if audio output is slow to come up */}
          <Switch checked={settings.notifySound} onChange={v => { on.setSetting('notifySound', v); if (v) playChime(); }} label={t('settings.notifySound')} />
        </Field>
        <Field label={t('settings.notifySystem')} desc={t('settings.notifySystem.desc')}>
          <Switch checked={settings.notifySystem} onChange={v => on.setSetting('notifySystem', v)} label={t('settings.notifySystem')} />
        </Field>
      </Section>
      {onTour && <TourSection onStart={onTour} />}
      {voice && (voiceOn || needsPack) && <VoiceDialog on={on} onClose={() => onVoice?.(false)} />}
    </>
  );
}

type ProxyChoice = 'auto' | 'off' | 'custom';

// The `proxy` setting: Auto / Off, or Custom with a URL field. Picking Custom shows the field without writing anything; a URL
// is written on Enter or blur once it parses (proxyUrl), otherwise the field goes back to the saved value
type CompactChoice = 'model' | 'custom';

// The compaction threshold: the model's own window, or a fixed token count typed beside the picker (as ProxyField)
function CompactAtField({ value, disabled, onCommit }: { value: number; disabled?: boolean; onCommit: (v: number) => void }) {
  const saved: CompactChoice = value === COMPACT_AT_MODEL ? 'model' : 'custom';
  const choices: { value: CompactChoice; label: string }[] = [
    { value: 'model', label: t('settings.compactAt.model') },
    { value: 'custom', label: t('settings.compactAt.custom') },
  ];
  // Leaving the model's window lands on the default count, ready to edit
  const pick = (next: CompactChoice) => {
    if (next !== saved) onCommit(next === 'model' ? COMPACT_AT_MODEL : DEFAULT_SETTINGS.compactAtTokens);
  };
  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      {saved === 'custom' && (
        <NumberField
          value={Math.round(value / K)}
          min={MIN_COMPACT_AT_TOKENS / K}
          step={10}
          unit={t('settings.compactAt.unit')}
          label={t('settings.compactAt')}
          disabled={disabled}
          onCommit={v => onCommit(v * K)}
        />
      )}
      <Select<CompactChoice> options={choices} value={saved} disabled={disabled} onChange={pick} label={t('settings.compactAt')} />
    </div>
  );
}

function ProxyField({ value, onCommit }: { value: string; onCommit: (v: string) => void }) {
  const saved: ProxyChoice = value === 'auto' || value === 'off' ? value : 'custom';
  const [choice, setChoice] = useState<ProxyChoice>(saved);
  const [text, setText] = useState(saved === 'custom' ? value : '');
  // A change from elsewhere (another window, settings.json) wins; picking Custom alone changes nothing saved, so it stays shown
  useEffect(() => {
    setChoice(saved);
    if (saved === 'custom') setText(value);
  }, [saved, value]);
  const choices: { value: ProxyChoice; label: string }[] = [
    { value: 'auto', label: t('settings.proxy.auto') },
    { value: 'off', label: t('settings.proxy.off') },
    { value: 'custom', label: t('settings.proxy.custom') },
  ];
  const pick = (next: ProxyChoice) => {
    setChoice(next);
    if (next !== 'custom') onCommit(next);
    else if (proxyUrl(text)) onCommit(proxyUrl(text)!);
  };
  const commit = () => {
    const url = proxyUrl(text);
    if (!url) { setText(saved === 'custom' ? value : ''); return; }
    setText(url);
    if (url !== value) onCommit(url);
  };
  const onKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') (e.target as HTMLInputElement).blur();
    if (e.key === 'Escape') setText(saved === 'custom' ? value : '');
  };
  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      {choice === 'custom' && (
        <label className="inline-flex h-ctl w-(--ctl-w) max-w-full items-center rounded-md border border-line bg-hover px-3 text-2 text-fg-1 transition-colors focus-within:bg-active hover:border-line-strong">
          <input
            aria-label={t('settings.proxy.url')}
            placeholder={AUTO_PROXY_URL}
            spellCheck={false}
            value={text}
            onChange={e => setText(e.target.value)}
            onBlur={commit}
            onKeyDown={onKey}
            className="w-full min-w-0 bg-transparent font-mono text-mono outline-none placeholder:text-fg-3"
          />
        </label>
      )}
      <Select<ProxyChoice> options={choices} value={choice} onChange={pick} label={t('settings.proxy')} />
    </div>
  );
}
