import { useEffect, useRef, useState } from 'react';
import { CircleHelp, Plus, QrCode, RotateCw, Server, Unlink } from 'lucide-react';
import type { DeviceStatus, Relays, RemoteAccessView } from '@acpira/shared/devices';
import { Button } from '../ui/Button';
import { StableText } from '../ui/StableText';
import { Tooltip } from '../ui/Tooltip';
import { cn } from '../ui/cn';
import { t } from '../i18n';
import { deviceOrder, remoteAccessOp, unavailableKey } from '../remote/access';
import { DeviceGlyph, KIND_ICON, PairingCore, PathTag, usePairing } from '../remote/Pairing';
import { seenLine } from '../remote/seen';
import { StateCell } from './ConnectionsPage';
import { DangerAction, DialogBody, Dot, Field, ItemRow, Note, Section, SectionAction, Select, SettingsDialog, Switch, TextBox, inputBox } from '../chrome/controls';

// Settings → Connections, at the top: remote access (rust/crates/acpira-host/src/devices/). The switch that installs the
// gateway, its relays and keep-awake, then the paired devices; "Add device" opens the pairing core (remote/Pairing.tsx)
// in a dialog, and a device's dialog renames or revokes it. The IDE shells reach pairing only here; the desktop app also
// from its foot card (remote/DevicesCard.tsx). Every edit goes to the engine, which pushes the whole view back

type RelayPick = Relays['mode'];

export function RemoteAccessSection({ view }: { view: RemoteAccessView }) {
  const [pairing, setPairing] = useState(false);
  const [open, setOpen] = useState<string>();
  const gateway = view.gateway;
  const awakeError = (view.keepAwake ?? true) ? gateway?.awakeError : undefined;
  const devices = deviceOrder(gateway?.devices ?? []);
  const running = !!gateway;
  // The switch shows the pick at once; the pushed view confirms it. Once the op settles (not busy, its error in) the
  // switch takes the engine's state, so an enable that failed does not leave it reading on
  const [on, setOn] = useState(view.enabled);
  useEffect(() => { if (!view.busy) setOn(view.enabled); }, [view.enabled, view.busy, view.error]);
  // A relay change restarts the gateway: what it ran on stays shown until it answers again
  const known = useRef(gateway?.relays);
  if (gateway) known.current = gateway.relays;
  const relays = known.current;
  // As the switch: the pick shows at once and the engine's state takes over once its op settles. Own relays send no op
  // until an address is given (the gateway keeps what it runs on), so that pick holds
  const [pick, setPick] = useState<RelayPick>();
  useEffect(() => { if (!view.busy) setPick(p => p === 'custom' ? p : undefined); }, [gateway?.relays.mode, view.busy, view.error]);
  const relay: RelayPick = pick ?? relays?.mode ?? 'n0';
  const state = !view.enabled ? 'off' : view.busy ? 'busy' : running ? 'running' : 'stopped';
  const STATE = {
    off: t('devices.allowDesc.off'),
    busy: t('devices.starting'),
    running: t('devices.allowDesc.running', { name: gateway?.name ?? '' }),
    stopped: t('devices.allowDesc.stopped'),
  };
  const custom = relays?.mode === 'custom' ? relays : undefined;
  const home = gateway?.relayConnected ? gateway.relay : undefined;
  // The public relays carry the links while own ones are set: none of the own connects (the engine puts them first)
  const onPublic = !!custom && !pick && home !== undefined && !custom.urls.some(u => hostOf(u) === hostOf(home));
  const own = view.enabled && relay === 'custom' && <OwnRelays saved={custom} home={home}
    onNone={() => { setPick(undefined); remoteAccessOp({ op: 'setRelays', relays: { mode: 'n0' } }); }} />;
  const device = devices.find(d => d.id === open);
  // A device revoked (here or elsewhere) closes its dialog
  useEffect(() => { if (open && !device) setOpen(undefined); }, [open, device]);
  return <>
    <Section title={t('devices.section')} desc={t('devices.sectionDesc')}
      action={state === 'stopped' ? <SectionAction icon={<RotateCw />} onClick={() => remoteAccessOp({ op: 'enable' })}>{t('devices.restart')}</SectionAction> : undefined}>
      {view.available
        ? <Field label={t('devices.allow')}
          desc={<span className="flex items-center gap-1.5">{state === 'stopped' && <Dot ok={false} warn />}
            <StableText current={state} items={Object.entries(STATE).map(([key, text]) => ({ key, text }))} /></span>}>
          <Switch checked={on} disabled={view.busy} label={t('devices.allow')}
            onChange={v => { setOn(v); remoteAccessOp({ op: v ? 'enable' : 'disable' }); }} />
        </Field>
        : <Note>{t(unavailableKey(view))}</Note>}
      {view.enabled && <Field label={t('devices.keepAwake')}
        // A hold the system refused: the switch is on, the computer may still sleep
        desc={awakeError ? <span className="flex items-center gap-1.5" title={awakeError}><Dot ok={false} warn />{t('devices.keepAwakeFailed')}</span> : t('devices.keepAwakeDesc')}>
        <Switch checked={view.keepAwake ?? true} label={t('devices.keepAwake')} onChange={v => remoteAccessOp({ op: 'setKeepAwake', on: v })} />
      </Field>}
      {view.enabled && <Field label={<span className="flex items-center gap-1.5">{t('devices.relays')}<Help text={t('devices.relays.help')} /></span>}
        desc={<StableText current={onPublic ? 'public' : 'plain'} items={[
          { key: 'plain', text: t('devices.relaysDesc') },
          { key: 'public', text: <span className="flex items-center gap-1.5"><Dot ok={false} warn />{t('devices.relays.onPublic')}</span> },
        ]} />}>
        <Select<RelayPick> label={t('devices.relays')} value={relay}
          onChange={mode => { setPick(mode); if (mode !== 'custom') remoteAccessOp({ op: 'setRelays', relays: { mode } }); }}
          options={[
            { value: 'n0', label: t('devices.relays.n0') },
            { value: 'custom', label: t('devices.relays.custom') },
            { value: 'off', label: t('devices.relays.off') },
          ]} />
      </Field>}
    </Section>
    {own}
    {view.enabled && <Section title={t('devices.title')} count={devices.length} desc={t('devices.listDesc')}
      action={<SectionAction icon={<Plus />} disabled={!running} onClick={() => setPairing(true)}>{t('devices.add')}</SectionAction>}>
      {devices.length === 0 && <Note>{t('devices.empty')}</Note>}
      {devices.map(d => <ItemRow key={d.id} lead={<DeviceGlyph kind={d.kind} online={d.online} />} title={d.name} editLabel={d.name}
        desc={d.online && d.path ? <PathTag path={d.path} className="justify-items-start" /> : seenLine(d)}
        trailing={<Presence online={d.online} />} onEdit={() => setOpen(d.id)} />)}
    </Section>}
    {pairing && <PairDialog onClose={() => setPairing(false)} />}
    {device && <DeviceDialog device={device} onClose={() => setOpen(undefined)} />}
  </>;
}

type OwnRelays = Extract<Relays, { mode: 'custom' }>;
type OwnRelay = { url: string; token: string };

// One address as typed, a bare host read as https. Undefined when it is no URL
export function relayUrl(text: string): string | undefined {
  const url = /^https?:\/\//i.test(text) ? text : `https://${text}`;
  return !/\s/.test(text) && URL.canParse(url) ? url : undefined;
}

// A saved address as its box shows it: the host alone for https (what `relayUrl` reads a bare host as), so it fits
const shown = (url: string) => url.replace(/^https:\/\//i, '').replace(/\/$/, '');

// The host a relay address names, as rows and the home relay are compared (iroh spells a host with a closing dot)
const hostOf = (url: string) => { try { return new URL(url).host.replace(/\.$/, ''); } catch { return url; } };

// Own relays in the devices' grammar: a row each (the one the computer homes on says so), added and edited in a dialog
// whose button takes the change, so the gateway restarts once. Removing the last one goes back to the public relays.
// Devices get every address and token from the computer, so nothing is typed on a phone. `as`: rows inside the remote
// access card, closed by an add row, or a section of their own with the add action in its header
function OwnRelays({ saved, home, onNone }: { saved?: OwnRelays; home?: string; onNone: () => void }) {
  const rows: OwnRelay[] = saved?.urls.map(url => ({ url, token: saved.tokens?.[url] ?? saved.token ?? '' })) ?? [];
  // The row whose dialog is open; `rows.length` is the one being added
  const [open, setOpen] = useState<number>();
  const put = (i: number, row: OwnRelay | undefined) => {
    const next = row ? [...rows.slice(0, i), row, ...rows.slice(i + 1)] : rows.filter((_, at) => at !== i);
    setOpen(undefined);
    if (!next.length) return onNone();
    const tokens = Object.fromEntries(next.filter(r => r.token).map(r => [r.url, r.token]));
    remoteAccessOp({ op: 'setRelays', relays: {
      mode: 'custom', urls: next.map(r => r.url), ...(Object.keys(tokens).length ? { tokens } : {}), ...(saved?.fallback === false ? { fallback: false } : {}),
    } });
  };
  const list = rows.map((r, i) => <ItemRow key={r.url} lead={<Server />} title={shown(r.url)} editLabel={shown(r.url)}
    desc={t(r.token ? 'devices.relays.hasKey' : 'devices.relays.noKey')}
    trailing={home !== undefined && hostOf(home) === hostOf(r.url) ? <span className="flex shrink-0 items-center gap-1.5 text-2 text-fg-2"><Dot ok />{t('devices.relays.inUse')}</span> : undefined}
    onEdit={() => setOpen(i)} />);
  const dialog = open !== undefined && <RelayDialog relay={rows[open]} taken={rows.filter((_, i) => i !== open).map(r => r.url)}
    onSave={row => put(open, row)} onRemove={() => put(open, undefined)} onClose={() => setOpen(undefined)} />;
  return <Section title={t('devices.relays.custom')} count={rows.length}
    action={<SectionAction icon={<Plus />} onClick={() => setOpen(rows.length)}>{t('devices.relays.add')}</SectionAction>}>
    {rows.length === 0 && <Note>{t('devices.relays.empty')}</Note>}
    {list}
    {dialog}
  </Section>;
}

// One relay: its address and the token it asks for. The button is the gate: it takes only an address that reads as a
// URL and is not listed already
function RelayDialog({ relay, taken, onSave, onRemove, onClose }: {
  relay?: OwnRelay; taken: string[]; onSave: (row: OwnRelay) => void; onRemove: () => void; onClose: () => void;
}) {
  const [address, setAddress] = useState(relay ? shown(relay.url) : '');
  const [token, setToken] = useState(relay?.token ?? '');
  const url = relayUrl(address.trim());
  const ok = !!url && !taken.includes(url) && (url !== relay?.url || token.trim() !== relay.token);
  const save = () => { if (url && ok) onSave({ url, token: token.trim() }); };
  const box = (value: string, set: (v: string) => void, label: string, placeholder: string, focus?: boolean) =>
    <input autoFocus={focus} value={value} onChange={e => set(e.target.value)} aria-label={label} placeholder={placeholder} spellCheck={false}
      onKeyDown={e => { if (e.key === 'Enter') save(); }} className={cn(inputBox, 'h-ctl w-full')} />;
  return <SettingsDialog icon={<Server />} title={relay ? shown(relay.url) : t('devices.relays.add')} onClose={onClose}
    footer={<>
      {relay && <DangerAction onClick={onRemove}>{t('common.remove')}</DangerAction>}
      <span className="flex-1" />
      <Button variant="primary" disabled={!ok} onClick={save}>{t(relay ? 'common.save' : 'devices.relays.add')}</Button>
    </>}>
    <DialogBody>
      <Section>
        <Field stack label={t('devices.relays.address')}>{box(address, setAddress, t('devices.relays.address'), 'relay.example.com', !relay)}</Field>
        <Field stack label={t('devices.relays.key')}>{box(token, setToken, t('devices.relays.key'), t('devices.relays.keyOptional'))}</Field>
      </Section>
    </DialogBody>
  </SettingsDialog>;
}

// The "?" beside a setting's label: what the label cannot say, on hover or focus
function Help({ text }: { text: string }) {
  return <Tooltip.Root>
    <Tooltip.Trigger type="button" aria-label={text} className="flex shrink-0 rounded-full text-fg-3 outline-none transition-colors hover:text-fg-1 focus-visible:text-fg-1">
      <CircleHelp className="size-3" strokeWidth={1.75} aria-hidden />
    </Tooltip.Trigger>
    <Tooltip.Portal>
      <Tooltip.Positioner side="top" align="start" width="sm">
        <Tooltip.Popup className="p-pad text-3 text-fg-2">{text}</Tooltip.Popup>
      </Tooltip.Positioner>
    </Tooltip.Portal>
  </Tooltip.Root>;
}

// Online or not at a row's right edge, in the connections page's one state column
function Presence({ online }: { online: boolean }) {
  return <StateCell ok={online} word={online ? 'devices.state.online' : 'devices.state.offline'} />;
}

// Add device: the pairing core in the dialog's body; a device that pairs turns the same block into its success, the
// dialog keeping its size
function PairDialog({ onClose }: { onClose: () => void }) {
  const pairing = usePairing(true);
  // No footer: the ring counts down, the close button ends it, as the desktop's card
  return <SettingsDialog icon={<QrCode />} title={t('devices.add')} onClose={onClose}>
    <DialogBody>
      <div className="dv-on-dialog flex justify-center">
        <PairingCore pairing={pairing} className="w-(--dv-card-w) py-gap" />
      </div>
    </DialogBody>
  </SettingsDialog>;
}

// One device: how it is connected, its name, and revoking it
function DeviceDialog({ device, onClose }: { device: DeviceStatus; onClose: () => void }) {
  const Kind = KIND_ICON[device.kind];
  const since = t('devices.pairedOn', { date: new Date(device.pairedAt).toLocaleDateString() });
  return <SettingsDialog icon={<Kind />} title={device.name} onClose={onClose}
    footer={<>
      <DangerAction icon={<Unlink strokeWidth={1.75} />} onClick={() => { remoteAccessOp({ op: 'revoke', id: device.id }); onClose(); }}>{t('devices.revoke')}</DangerAction>
      <span className="flex-1" />
      <Button variant="primary" onClick={onClose}>{t('common.done')}</Button>
    </>}>
    <DialogBody>
      <Section title={<span className="flex items-center gap-2"><Dot ok={device.online} />{t(device.online ? 'devices.state.online' : 'devices.state.offline')}</span>}
        desc={device.online ? since : `${seenLine(device)}${t('common.metaSep')}${since}`}>
        {device.online && device.path && <Field label={t('devices.pathLabel')}><PathTag path={device.path} className="justify-items-end" /></Field>}
        <Field label={t('devices.name')}>
          <TextBox value={device.name} label={t('devices.name')} onCommit={name => { if (name.trim()) remoteAccessOp({ op: 'rename', id: device.id, name: name.trim() }); }} />
        </Field>
      </Section>
    </DialogBody>
  </SettingsDialog>;
}
