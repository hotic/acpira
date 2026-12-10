import { useId, useState, type RefObject } from 'react';
import { Plus } from 'lucide-react';
import type { ConnectionState, ConnectionView, InboundPeer } from '@acpira/shared/remote';
import { cn } from '../ui/cn';
import { Popover } from '../ui/Popover';
import { Row } from '../ui/Row';
import { PanelHeader } from '../ui/Panel';
import { Shimmer } from '../ui/Shimmer';
import type { SettingsPage } from '../chrome/settingsPage';
import { t } from '../i18n';
import { CONNECTION_STATE_NAME as STATE_NAME, useConnections, useInbound } from './api';
import { DeviceGlyph } from './Pairing';

// The desktop app's host card (devices.css): a host button before the phone at the end of the session column's foot
// opens a card rising from the two, the devices card's sibling. It lists the SSH hosts this computer reaches, each with its
// state, and under one rule the computers reaching this one over SSH right now (the peers of docs/dev/remote.md), which
// no other place shows. Hosts are managed in Settings → Connections, where a host's row and the bar's "+" lead

/** A square button of the foot's line (the gear, the host button, the phone): a control-sized hover fill around a
 *  control-sized glyph */
export const FOOT_SQUARE = 'flex size-ctl shrink-0 items-center justify-center rounded-md text-fg-2 transition-colors hover:bg-hover hover:text-fg-1 focus-visible:bg-hover data-[popup-open]:bg-hover data-[popup-open]:text-fg-1';

// What a host or the button says at a glance. A failure the user must act on is amber; one that passes by itself (the
// host is away and the engine keeps retrying) stays quiet, so a laptop that sleeps never holds the button amber
type Mark = 'live' | 'warn' | undefined;
const failed = (c: ConnectionView) => c.state === 'error' && c.error?.kind !== 'network';
const markOf = (c: ConnectionView): Mark => (c.state === 'connected' ? 'live' : failed(c) ? 'warn' : undefined);

// Live links first, then the ones that need a look, the idle ones last; within a state the order they were added in
const RANK: Record<ConnectionState, number> = { connected: 0, connecting: 1, error: 1, off: 2 };

const RACKS = <>
  <rect x="3.5" y="4" width="17" height="7" rx="2" /><rect x="3.5" y="13" width="17" height="7" rx="2" />
  <path d="M7.25 7.5h.01M7.25 16.5h.01" strokeWidth={1.9} />
</>;

// The foot button's host, drawn in the phone's hand (DevicesCard.tsx PhoneGlyph): two racks, the mark notched out of
// the top right corner
function HostGlyph({ mark }: { mark: Mark }) {
  const id = useId().replace(/:/g, '');
  return <svg viewBox="0 0 24 24" className="dv-phone size-icon-ctl" fill="none" stroke="currentColor" strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
    <defs><mask id={id}><rect width="24" height="24" fill="#fff" />{mark && <circle cx="19.5" cy="4.5" r="5" fill="#000" />}</mask></defs>
    <g mask={`url(#${id})`}>{RACKS}</g>
    {mark && <circle className="dv-phone-dot" data-mark={mark} cx="19.5" cy="4.5" r="2.9" stroke="none" />}
  </svg>;
}

// A host row's glyph: the racks with the devices card's presence dot (Pairing.tsx DeviceGlyph), amber for a failure
function RowGlyph({ mark }: { mark: Mark }) {
  return <span className="dv-glyph" data-online={mark ? true : undefined}>
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" aria-hidden>{RACKS}</svg>
    {mark && <span className="dv-glyph-dot" data-mark={mark} />}
  </span>;
}

/** The foot's host button and its card, once the engine answered with its hosts (only pages that offer SSH hosts ask,
 *  remote/api.ts `useHostsKnown`). `anchor`: what the card rises from (DevicesCard.tsx `DevicesButton`) */
export function HostsButton({ onOpenSettings, anchor, connectedOnly }: { onOpenSettings?: (page?: SettingsPage) => void; anchor?: RefObject<HTMLElement | null>; connectedOnly?: boolean }) {
  const list = useConnections();
  const inbound = useInbound();
  const [open, setOpen] = useState(false);
  if (!list) return null;
  const live = list.filter(c => c.state === 'connected').length;
  if (connectedOnly && !live && !inbound.length && !open) return null;
  const bad = list.filter(failed).length;
  const mark: Mark = bad ? 'warn' : live || inbound.length ? 'live' : undefined;
  const title = [
    t('connections.hosts'),
    live ? t('hosts.out', { n: live }) : undefined,
    inbound.length ? t('hosts.in', { n: inbound.length }) : undefined,
    bad ? t('hosts.failed', { n: bad }) : undefined,
  ].filter(Boolean).join(t('common.metaSep'));
  const settings = () => { setOpen(false); onOpenSettings?.({ kind: 'connections' }); };
  return <Popover.Root open={open} onOpenChange={setOpen}>
    <Popover.Trigger render={<button type="button" title={title} aria-label={title} className={FOOT_SQUARE}><HostGlyph mark={mark} /></button>} />
    <Popover.Portal>
      <Popover.Positioner side="top" align="end" anchor={anchor} className="w-(--dv-card-w)">
        <Popover.Popup aria-label={t('connections.hosts')} className="dv-card">
          <List hosts={list} inbound={inbound} onOpen={settings} />
        </Popover.Popup>
      </Popover.Positioner>
    </Popover.Portal>
  </Popover.Root>;
}

// The devices card's list (DevicesCard.tsx List): a bar with "+", one line per machine, its state quiet at the line's
// end. The hosts scroll by themselves, so the computers reaching this one stay in sight under however many hosts
function List({ hosts, inbound, onOpen }: { hosts: ConnectionView[]; inbound: readonly InboundPeer[]; onOpen: () => void }) {
  const rows = hosts.map((c, i) => ({ c, i })).sort((a, b) => RANK[a.c.state] - RANK[b.c.state] || a.i - b.i).map(r => r.c);
  return <>
    <PanelHeader action={{ label: t('connections.add'), icon: <Plus strokeWidth={1.75} />, onClick: onOpen }}>{t('connections.hosts')}</PanelHeader>
    <div className="scroll-none flex min-h-0 flex-col overflow-y-auto">
      {rows.length + inbound.length === 0 && <div className="p-2 text-3 text-fg-3">{t('connections.empty')}</div>}
      {rows.map(c => {
        const mark = markOf(c);
        const live = c.state === 'connected';
        return <Row key={c.alias} as="button" interactive onClick={onOpen}
          // The lead slot is the glyph's own box, so the glyph stands on the text edge the bar's title starts on
          className="dv-row mx-0 w-full shrink-0 px-2 [&>.row-lead]:size-icon-ctl"
          lead={<span className={cn('flex', live ? 'text-fg-2' : 'text-fg-3')}><RowGlyph mark={mark} /></span>}
          trailing={<span className={cn('dv-row-text', mark === 'warn' && 'text-warn')} title={c.state === 'error' ? c.error?.message : c.address}>
            {live && c.rttMs !== undefined ? t('connections.rttValue', { ms: c.rttMs })
              : c.state === 'error' && !failed(c) ? t('connections.reason.network')
                : <Shimmer active={c.state === 'connecting'}>{t(STATE_NAME[c.state])}</Shimmer>}
          </span>}>
          <span className={cn('dv-row-text min-w-0 truncate', live ? 'text-fg-1' : 'text-fg-2')} title={c.alias}>{c.alias}</span>
        </Row>;
      })}
    </div>
    {inbound.length > 0 && <>
      {/* The bar's own rule, so the card has one kind of line */}
      <div className="my-1 h-px shrink-0 bg-line" />
      {inbound.map(p => {
        // A peer of an older version gives no name: its address stands for it
        const name = p.name ?? p.address ?? t('hosts.unknown');
        return <Row key={p.machine} className="dv-row mx-0 w-full shrink-0 px-2 [&>.row-lead]:size-icon-ctl"
          lead={<span className="flex text-fg-2"><DeviceGlyph kind="computer" online /></span>}
          trailing={p.name && p.address ? <span className="dv-row-text">{p.address}</span> : undefined}>
          <span className="dv-row-text min-w-0 truncate text-fg-1" title={name}>{name}</span>
        </Row>;
      })}
    </>}
  </>;
}
