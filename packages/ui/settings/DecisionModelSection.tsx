import { useEffect, useRef, useState } from 'react';
import type { DecisionEndpoint, DecisionOption, DecisionProtocol, ProvidersView } from '@acpira/shared/providers';
import { Dot, Field, Select, TextBox, type Option } from '../chrome/controls';
import { KeyBox } from '../ui/KeyBox';
import { t } from '../i18n';
import type { SettingsHandlers } from './SettingsShell';
import type { ProvidersState } from './ProvidersSection';

const GOOGLE = 'https://generativelanguage.googleapis.com';
const DEFAULTS: Record<DecisionProtocol, string> = { systemone: 'clef-2', 'gemini-decisions': 'gemini-decision-2' };
let probeSeq = 0;

function origin(raw?: string) {
  try { const u = new URL(raw ?? ''); return /^https?:$/.test(u.protocol) && !u.username && !u.password && !u.search && !u.hash ? u.origin : undefined; } catch { return undefined; }
}
function isLoopback(raw?: string) {
  try { return ['localhost', '127.0.0.1', '::1', '[::1]'].includes(new URL(raw ?? '').hostname); } catch { return false; }
}
const autoKey = (provider: string, protocol: DecisionProtocol, id: string) => `auto:${provider}:${protocol}:${id}`;

export function DecisionModelFields({ view, saved, probes, on }: { view: ProvidersView; saved: ProvidersView; probes?: ProvidersState['probes']; on: SettingsHandlers }) {
  const cfg = view.decisionModel ?? { enabled: false };
  const [draft, setDraft] = useState<DecisionEndpoint>();
  const [customMode, setCustomMode] = useState(false);
  const [probeId, setProbeId] = useState('');
  const lastSig = useRef('');
  const ep = draft ?? (cfg.enabled ? cfg.primary : undefined);
  const sources = view.providers.filter(p => p.enabled && !p.syncedFrom && (p.hasKey || isLoopback(p.baseUrl)));
  const sig = sources.map(p => `${p.id}:${p.baseUrl}:${p.hasKey ? 1 : 0}`).join('|');

  useEffect(() => {
    if (!sig || !on.providerProbe || sig === lastSig.current) return;
    lastSig.current = sig;
    const id = `decision-models-${++probeSeq}`;
    setProbeId(id);
    on.providerProbe(id, { kind: 'decisionModels' });
  }, [sig, on]);

  // Accept either our live probe reply or a pre-seeded probe entry (SSR tests / LAB previews)
  const outcome = (probeId ? probes?.[probeId] : undefined) ?? Object.values(probes ?? {}).find(o => o.kind === 'decisionModels');
  const discovered: DecisionOption[] = outcome?.kind === 'decisionModels' ? outcome.models : [];

  const write = (next: DecisionEndpoint | null, key?: string) => {
    const incomplete = next && next.via === undefined && !origin(next.baseUrl);
    setDraft(incomplete && next ? next : undefined);
    const config = next ? { ...cfg, enabled: !incomplete, primary: incomplete ? null : next } : { ...cfg, enabled: false };
    on.providerAction?.({ kind: 'decisionModel', config, ...(key ? { keys: { primary: key } } : {}) }, true);
  };

  const official = !!ep && ep.protocol === 'gemini-decisions' && origin(ep.baseUrl) === GOOGLE;
  const savedViaKey = ep?.via ? autoKey(ep.via, ep.protocol, ep.model) : undefined;
  const pickValue = !ep ? 'off' : customMode ? 'custom' : official ? 'google' : savedViaKey ?? 'custom';

  const sourceName = (id: string) => view.providers.find(p => p.id === id)?.name?.trim() || id;
  const labels = discovered.map(m => m.name?.trim() || m.id);
  const autoOptions: Option<string>[] = discovered.map((m, i) => ({
    value: autoKey(m.provider, m.protocol, m.id),
    label: labels[i]!,
    ...(labels.indexOf(labels[i]!) !== labels.lastIndexOf(labels[i]!) ? { description: sourceName(m.provider) } : {}),
    hint: `${sourceName(m.provider)} · ${m.id}`,
  }));
  // Keep an already-saved gateway pick visible before the background probe completes (or offline)
  if (savedViaKey && !autoOptions.some(o => o.value === savedViaKey)) {
    autoOptions.unshift({ value: savedViaKey, label: ep!.model, hint: `${sourceName(ep!.via!)} · ${ep!.model}` });
  }
  const mainOptions: Option<string>[] = [
    { value: 'off', label: t('settings.agent.fastModel.off') },
    ...autoOptions,
    { value: 'google', label: t('decision.google') },
    { value: 'custom', label: t('decision.customOption') },
  ];

  const onPickMain = (value: string) => {
    if (value === pickValue) return;
    if (value === 'off') { setCustomMode(false); return write(null); }
    if (value === 'google') { setCustomMode(false); return write({ protocol: 'gemini-decisions', model: DEFAULTS['gemini-decisions'], baseUrl: GOOGLE }); }
    if (value === 'custom') {
      setCustomMode(true);
      if (ep && !official) return;
      const fallback = sources[0] ? { via: sources[0].id } : { baseUrl: '' };
      return write({ protocol: 'systemone', model: DEFAULTS.systemone, ...fallback });
    }
    const found = discovered.find(m => autoKey(m.provider, m.protocol, m.id) === value);
    if (found) { setCustomMode(false); write({ protocol: found.protocol, model: found.id, via: found.provider }); }
  };

  const inCustom = pickValue === 'custom' && !!ep;
  const channel = ep?.via ? `via:${ep.via}` : 'custom';
  const channelOptions = [...sources.map(p => ({ value: `via:${p.id}`, label: p.name || p.id })), { value: 'custom', label: t('decision.custom') }];
  const setChannel = (value: string) => {
    if (!ep || value === channel) return;
    write({ protocol: ep.protocol, model: ep.model, ...(value.startsWith('via:') ? { via: value.slice(4) } : { baseUrl: '' }) });
  };
  const setProtocol = (protocol: DecisionProtocol) => {
    if (!ep || protocol === ep.protocol) return;
    const model = ep.model === DEFAULTS[ep.protocol] ? DEFAULTS[protocol] : ep.model;
    write({ ...ep, protocol, model });
  };

  const bound = origin(ep?.baseUrl);
  const stored = !!bound && bound === origin(saved.decisionModel?.primary?.baseUrl) && !!saved.decisionKeys?.includes('primary');
  const title = t('decision.title'), modelLabel = t('decision.model'), keyLabel = t('settings.providers.key');
  const showDetail = pickValue === 'google' || inCustom;

  return <>
    <Field label={title} desc={t('decision.desc')}>
      <Select label={title} options={mainOptions} value={pickValue} onChange={onPickMain} />
    </Field>
    {showDetail && ep && <>
      {inCustom && <>
        <Field label={t('settings.providers.format')} desc={t('decision.format.desc')}>
          <Select<DecisionProtocol> label={t('settings.providers.format')} value={ep.protocol} onChange={setProtocol}
            options={[{ value: 'systemone', label: 'System One' }, { value: 'gemini-decisions', label: 'Gemini Decisions' }]} />
        </Field>
        <Field label={t('decision.source')} desc={t('decision.source.desc')}>
          <Select label={t('decision.source')} options={channelOptions} value={channel} onChange={setChannel} />
        </Field>
        {!ep.via && <Field label={t('settings.providers.baseUrl')} desc={t('decision.baseUrl.desc')}>
          <TextBox label={t('settings.providers.baseUrl')} value={ep.baseUrl ?? ''} placeholder="https://example.com"
            onCommit={v => write({ protocol: ep.protocol, model: ep.model, baseUrl: v.trim() })} />
        </Field>}
      </>}
      {!ep.via && <Field label={keyLabel} desc={<span className="inline-flex items-center gap-1.5"><Dot ok={stored} warn={!stored} />{t(stored ? 'settings.providers.keySaved' : 'settings.providers.noKey')}</span>}>
        <KeyBox key={bound ?? ''} label={keyLabel} disabled={!bound} placeholder={stored ? t('settings.providers.keyKept') : keyLabel} onSave={key => write(ep, key)} />
      </Field>}
      <Field label={modelLabel} desc={t('decision.model.desc', { model: DEFAULTS[ep.protocol] })}>
        <TextBox key={`${ep.protocol}:${pickValue}`} label={modelLabel} value={ep.model} onCommit={v => write({ ...ep, model: v.trim() || DEFAULTS[ep.protocol] })} />
      </Field>
    </>}
  </>;
}
