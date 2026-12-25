import { useEffect, useRef, useState } from 'react';
import type { DecisionEndpoint, DecisionOption, DecisionProtocol, ProvidersView } from '@acpira/shared/providers';
import { Dot, Field, Select, TextBox, type Option } from '../chrome/controls';
import { KeyBox } from '../ui/KeyBox';
import { t } from '../i18n';
import type { SettingsHandlers } from './SettingsShell';
import type { ProvidersState } from './ProvidersSection';

let probeSeq = 0;

function origin(raw?: string) {
  try { const u = new URL(raw ?? ''); return /^https?:$/.test(u.protocol) && !u.username && !u.password && !u.search && !u.hash ? u.origin : undefined; } catch { return undefined; }
}
function isLoopback(raw?: string) {
  try { return ['localhost', '127.0.0.1', '::1', '[::1]'].includes(new URL(raw ?? '').hostname); } catch { return false; }
}
const modelKey = (protocol: DecisionProtocol, id: string) => `${protocol}:${id}`;

export function DecisionModelFields({ view, saved, probes, on }: { view: ProvidersView; saved: ProvidersView; probes?: ProvidersState['probes']; on: SettingsHandlers }) {
  const cfg = view.decisionModel ?? { enabled: false };
  const [draft, setDraft] = useState<DecisionEndpoint>();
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
    const incomplete = next && (!next.model.trim() || (next.via === undefined && !origin(next.baseUrl)));
    setDraft(incomplete && next ? next : undefined);
    const config = next ? { ...cfg, enabled: !incomplete, primary: incomplete ? null : next } : { ...cfg, enabled: false };
    on.providerAction?.({ kind: 'decisionModel', config, ...(key ? { keys: { primary: key } } : {}) }, true);
  };

  // Row 1 chooses strictly where calls go: off, an existing model source, or a custom URL
  const channel = !ep ? 'off' : ep.via ? `via:${ep.via}` : 'custom';
  const channelOptions: Option<string>[] = [
    { value: 'off', label: t('settings.agent.fastModel.off') },
    ...sources.map(p => ({ value: `via:${p.id}`, label: p.name?.trim() || p.id })),
  ];
  if (ep?.via && !sources.some(p => p.id === ep.via)) {
    const savedSource = view.providers.find(p => p.id === ep.via);
    channelOptions.push({ value: `via:${ep.via}`, label: savedSource?.name?.trim() || ep.via });
  }
  channelOptions.push({ value: 'custom', label: t('decision.custom') });

  const onPickChannel = (value: string) => {
    if (value === channel) return;
    if (value === 'off') return write(null);
    if (value === 'custom') return write({ protocol: ep?.protocol ?? 'systemone', model: '', baseUrl: '' });
    if (value.startsWith('via:')) {
      const id = value.slice(4);
      const first = discovered.find(m => m.provider === id);
      return write(first ? { protocol: first.protocol, model: first.id, via: id } : { protocol: 'systemone', model: '', via: id });
    }
  };

  // Models reported by the selected existing channel via /v1/models api_types
  const channelModels = ep?.via ? discovered.filter(m => m.provider === ep.via) : [];
  const waitingProbe = !!ep?.via && !!ep.model && !!probeId && !outcome;
  const pickFromList = !!ep?.via && (channelModels.length > 0 || waitingProbe);
  const modelOptions: Option<string>[] = channelModels.map(m => ({
    value: modelKey(m.protocol, m.id),
    label: m.name?.trim() || m.id,
    hint: m.id,
  }));
  const currentModelKey = ep?.model ? modelKey(ep.protocol, ep.model) : '';
  if (pickFromList && ep?.model && !modelOptions.some(o => o.value === currentModelKey)) {
    modelOptions.unshift({ value: currentModelKey, label: ep.model, hint: ep.model });
  }
  if (pickFromList && !ep?.model) {
    modelOptions.unshift({ value: '', label: t('decision.model.choose') });
  }
  const onPickModel = (value: string) => {
    if (!ep?.via || !value || value === currentModelKey) return;
    const found = channelModels.find(m => modelKey(m.protocol, m.id) === value);
    if (found) write({ protocol: found.protocol, model: found.id, via: ep.via });
  };

  const bound = origin(ep?.baseUrl);
  const stored = !!bound && bound === origin(saved.decisionModel?.primary?.baseUrl) && !!saved.decisionKeys?.includes('primary');
  const sourceLabel = t('decision.source'), modelLabel = t('decision.model'), keyLabel = t('settings.providers.key');
  const canSaveKey = !!bound && !!ep?.model.trim();

  return <>
    <Field label={sourceLabel} desc={t('decision.source.desc')}>
      <Select label={sourceLabel} options={channelOptions} value={channel} onChange={onPickChannel} />
    </Field>
    {ep && (pickFromList ? (
      <Field label={modelLabel} desc={t('decision.model.pickDesc')}>
        <Select label={modelLabel} options={modelOptions} value={currentModelKey} onChange={onPickModel} />
      </Field>
    ) : <>
      <Field label={t('settings.providers.format')} desc={t('decision.format.desc')}>
        <Select<DecisionProtocol> label={t('settings.providers.format')} value={ep.protocol}
          onChange={protocol => { if (protocol !== ep.protocol) write({ ...ep, protocol }); }}
          options={[{ value: 'systemone', label: 'System One' }, { value: 'gemini-decisions', label: 'Gemini Decisions' }]} />
      </Field>
      {!ep.via && <Field label={t('settings.providers.baseUrl')} desc={t('decision.baseUrl.desc')}>
        <TextBox label={t('settings.providers.baseUrl')} value={ep.baseUrl ?? ''} placeholder="https://example.com"
          onCommit={v => write({ protocol: ep.protocol, model: ep.model, baseUrl: v.trim() })} />
      </Field>}
      <Field label={modelLabel} desc={t('decision.model.desc')}>
        <TextBox key={ep.via ?? 'custom'} label={modelLabel} value={ep.model} placeholder={t('decision.model.placeholder')}
          onCommit={v => write({ ...ep, model: v.trim() })} />
      </Field>
      {!ep.via && <Field label={keyLabel} desc={<span className="inline-flex items-center gap-1.5"><Dot ok={stored} warn={!stored} />{t(stored ? 'settings.providers.keySaved' : 'settings.providers.noKey')}</span>}>
        <KeyBox key={bound ?? ''} label={keyLabel} disabled={!canSaveKey} placeholder={stored ? t('settings.providers.keyKept') : keyLabel} onSave={key => write(ep, key)} />
      </Field>}
    </>)}
  </>;
}
