//! Building an endpoint and dialing: the one place that decides relays and address lookup, shared by the gateway and the
//! phone. Every wait has a timeout: iroh's `online()` never returns while no relay is reachable.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use iroh::endpoint::{BindOpts, Connection, QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, SecretKey, Watcher};
use n0_future::StreamExt;

use crate::path::{self, PathKind};
use crate::path_selector::StablePathSelector;
use crate::tun::{self, Bypass};

/// Pairing: the only ALPN a stranger may use, and only while a pairing window is open
pub const ALPN_PAIR: &[u8] = b"acpira/pair/1";
/// Everything after pairing; only paired devices are admitted
pub const ALPN_LINK: &[u8] = b"acpira/link/1";

/// Direct-path keep-alive and idle timeout (3x ratio). iroh automatically overrides relay paths to
/// `RELAY_PATH_MAX_IDLE_TIMEOUT` (30s) and refuses to abandon the last open path, so direct-only (`Relays::Off`) links
/// keep the 30s connection idle timeout while direct blackholes fail over to relay in ~6s instead of 15s
const DIRECT_PATH_KEEP_ALIVE: Duration = Duration::from_secs(2);
const DIRECT_PATH_MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(6);

pub use acpira_shared::devices::Relays;

#[derive(Clone)]
pub struct Options {
  pub secret: SecretKey,
  pub relays: Relays,
  /// The ALPNs this endpoint answers; a dial-only endpoint passes none
  pub alpns: Vec<Vec<u8>>,
  /// Bind IPv4 to this address only (tests: 127.0.0.1:0)
  pub bind: Option<SocketAddr>,
  /// Preferred UDP port when `bind` is none (the gateway's saved port); falls back to `:0` if unavailable
  pub port: Option<u16>,
  /// Past a proxy TUN (`tun::detect`, the gateway only): IPv4 binds on the physical interface and DNS goes over TLS
  pub bypass: Option<Bypass>,
}

/// Binds the endpoint. A preferred port that cannot be bound falls back to `:0` before dropping any proxy TUN bypass;
/// a bypass that still fails to bind (its address gone meanwhile) falls back to the default sockets, so the caller can
/// tell which one holds from `Endpoint::bound_sockets`
pub async fn bind(o: Options) -> Result<Endpoint> {
  let preferred = o.port.filter(|&p| p != 0);
  if let Some(by) = &o.bypass
    && o.bind.is_none()
  {
    if let Some(port) = preferred {
      match bind_bypassing(&o, by, port).await {
        Ok(ep) => return Ok(ep),
        Err(e) => eprintln!("acpira-net: binding on {}:{} failed ({e:#}), trying an ephemeral port", by.interface, port),
      }
    }
    match bind_bypassing(&o, by, 0).await {
      Ok(ep) => return Ok(ep),
      Err(e) => eprintln!("acpira-net: binding on {} failed ({e:#}), using the default sockets", by.interface),
    }
  }
  if let Some(addr) = o.bind {
    let b = builder(&o)?.clear_ip_transports().bind_addr(addr).map_err(|e| anyhow!("bind {addr}: {e}"))?;
    return b.bind().await.map_err(|e| anyhow!("endpoint: {e}"));
  }
  if let Some(port) = preferred {
    match bind_on_port(&o, port).await {
      Ok(ep) => return Ok(ep),
      Err(e) => eprintln!("acpira-net: binding UDP port {port} failed ({e:#}), trying an ephemeral port"),
    }
  }
  builder(&o)?.bind().await.map_err(|e| anyhow!("endpoint: {e}"))
}

/// Whether this host can bind an IPv6 wildcard UDP socket at all
fn ipv6_available() -> bool {
  std::net::UdpSocket::bind((std::net::Ipv6Addr::UNSPECIFIED, 0)).is_ok()
}

/// The default wildcard sockets on a preferred UDP port (IPv4 required, IPv6 optional with IPV6_V6ONLY). If IPv6 works
/// on this host but `[::]:port` was busy while `0.0.0.0:port` succeeded, rebind keeping IPv4 on `port` and IPv6 on
/// iroh's default `[::]:0` so dual-stack IPv6 is never silently dropped
async fn bind_on_port(o: &Options, port: u16) -> Result<Endpoint> {
  let b = builder(o)?
    .bind_addr_with_opts((std::net::Ipv4Addr::UNSPECIFIED, port), BindOpts::default())?
    .bind_addr_with_opts((std::net::Ipv6Addr::UNSPECIFIED, port), BindOpts::default().set_is_required(false))?;
  let ep = b.bind().await?;
  if !ep.bound_sockets().iter().any(SocketAddr::is_ipv6) && ipv6_available() {
    ep.close().await;
    drop(ep);
    let b = builder(o)?.bind_addr_with_opts((std::net::Ipv4Addr::UNSPECIFIED, port), BindOpts::default())?;
    return Ok(b.bind().await?);
  }
  Ok(ep)
}

/// The endpoint past a proxy TUN: the physical address takes the IPv4 default route from the wildcard socket, the
/// Tailscale one serves only its own range, IPv6 keeps its wildcard socket
async fn bind_bypassing(o: &Options, by: &Bypass, port: u16) -> Result<Endpoint> {
  let build = |v6_port: Option<u16>| -> Result<iroh::endpoint::Builder> {
    let mut b = builder(o)?.dns_resolver(tun::resolver());
    // Before the default one: iroh refuses any IPv4 bind after a user-defined default
    if let Some(ts) = by.tailscale {
      let opts = BindOpts::default().set_prefix_len(10).set_is_default_route(false).set_is_required(false);
      b = b.bind_addr_with_opts((ts, port), opts)?;
    }
    b = b.bind_addr_with_opts((by.v4, port), BindOpts::default().set_prefix_len(by.prefix).set_is_default_route(true))?;
    if let Some(p) = v6_port {
      b = b.bind_addr_with_opts((std::net::Ipv6Addr::UNSPECIFIED, p), BindOpts::default().set_is_required(false))?;
    }
    Ok(b)
  };
  let ep = build((port != 0).then_some(port))?.bind().await?;
  if port != 0 && !ep.bound_sockets().iter().any(SocketAddr::is_ipv6) && ipv6_available() {
    ep.close().await;
    drop(ep);
    return Ok(build(None)?.bind().await?);
  }
  Ok(ep)
}

/// Shared QUIC transport tuning for gateway and mobile endpoints
fn transport_config() -> QuicTransportConfig {
  QuicTransportConfig::builder()
    .default_path_keep_alive_interval(DIRECT_PATH_KEEP_ALIVE)
    .default_path_max_idle_timeout(DIRECT_PATH_MAX_IDLE_TIMEOUT)
    .build()
}

/// The builder with this endpoint's identity, relays, ALPNs, transport tuning and path selector, before any bind
fn builder(o: &Options) -> Result<iroh::endpoint::Builder> {
  let b = match &o.relays {
    Relays::N0 => Endpoint::builder(presets::N0),
    Relays::Custom { fallback, .. } => {
      // The own relays alone either way: iroh homes on the fastest relay in its map and knows no preference, so the
      // public ones come in only while no own relay connects (`prefer_own_relays`). With the fallback n0's lookup
      // stays, without it no n0 service is touched
      let map = RelayMap::empty();
      for (url, config) in own_relays(&o.relays)? {
        map.insert(url, config);
      }
      let b = if *fallback { Endpoint::builder(presets::N0) } else { Endpoint::builder(presets::Minimal) };
      b.relay_mode(RelayMode::Custom(map))
    }
    Relays::Off => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
  };
  Ok(b.secret_key(o.secret.clone()).alpns(o.alpns.clone()).transport_config(transport_config()).path_selector(Arc::new(StablePathSelector::new())))
}

/// The relays `Relays::Custom` lists, each with the token it asks for
fn own_relays(relays: &Relays) -> Result<Vec<(RelayUrl, Arc<iroh::RelayConfig>)>> {
  let Relays::Custom { urls, .. } = relays else { return Ok(vec![]) };
  urls
    .iter()
    .map(|u| {
      let url = u.parse::<RelayUrl>().with_context(|| format!("relay url {u}"))?;
      let mut config = iroh::RelayConfig::from(url.clone());
      if let Some(t) = relays.token_for(u) {
        config = config.with_auth_token(t);
      }
      Ok((url, Arc::new(config)))
    })
    .collect()
}

/// A peer's own relay and the token it asks for, added to this endpoint before the first dial through it. iroh dials
/// any relay url an address names but reads the token from its own relay map only, so a device learns it from the
/// computer (`link::RelayToken`). A relay dialed before its token was added keeps being refused until the connection
/// idles out, about a minute after the last dial
pub async fn admit_relay(ep: &Endpoint, url: &str, token: &str) {
  let Ok(url) = url.parse::<RelayUrl>() else { return };
  let mut config = iroh::RelayConfig::from(url.clone());
  if !token.is_empty() {
    config = config.with_auth_token(token);
  }
  ep.insert_relay(url, Arc::new(config)).await;
}

/// Whether `prev` can transition to `next` by mutating the live endpoint's relay map instead of rebinding it.
/// Changing to or from `Relays::Off` (no relay actor) or across `presets::N0` / `presets::Minimal` (n0 lookup) still
/// needs a fresh endpoint
pub fn can_hot_swap_relays(prev: &Relays, next: &Relays) -> bool {
  match (prev, next) {
    (Relays::N0 | Relays::Custom { fallback: true, .. }, Relays::N0 | Relays::Custom { fallback: true, .. }) => true,
    (Relays::Custom { fallback: false, .. }, Relays::Custom { fallback: false, .. }) => true,
    _ => false,
  }
}

/// Replaces the endpoint's live relay map from `prev` to `next` without closing direct connections. Inserts desired
/// relays before removing stale ones so the relay map never empties mid-swap
pub async fn hot_swap_relays(ep: &Endpoint, prev: &Relays, next: &Relays) -> Result<()> {
  anyhow::ensure!(can_hot_swap_relays(prev, next), "relay change requires endpoint restart");
  let public: Vec<Arc<iroh::RelayConfig>> = RelayMode::Default.relay_map().relays();
  let desired: Vec<(RelayUrl, Arc<iroh::RelayConfig>)> = match next {
    Relays::Custom { .. } => own_relays(next)?,
    Relays::N0 => public.iter().map(|c| (c.url.clone(), c.clone())).collect(),
    Relays::Off => unreachable!("checked by can_hot_swap_relays"),
  };
  for (url, cfg) in &desired {
    ep.insert_relay(url.clone(), cfg.clone()).await;
  }
  let mut stale: Vec<RelayUrl> = own_relays(prev).unwrap_or_default().into_iter().map(|(u, _)| u).collect();
  stale.extend(public.into_iter().map(|c| c.url.clone()));
  stale.extend(ep.home_relay_status().get().iter().map(|s| s.url().clone()));
  stale.sort();
  stale.dedup();
  for url in stale {
    if !desired.iter().any(|(d, _)| *d == url) {
      ep.remove_relay(&url).await;
    }
  }
  Ok(())
}

/// Whether the endpoint reached its home relay within `within` (with relays off: at once)
pub async fn online(ep: &Endpoint, within: Duration) -> bool {
  tokio::time::timeout(within, ep.online()).await.is_ok()
}

/// How this endpoint can be reached now: its home relay and the addresses worth giving a peer (no proxy TUN address,
/// no loopback). What goes into a ticket and the `addresses` update
pub fn reachable_at(ep: &Endpoint) -> (Option<RelayUrl>, Vec<SocketAddr>) {
  reachable_without(ep, &[])
}

/// `reachable_at` without the addresses in `skip` (adapters no device reaches this computer through), dropped before
/// the few are picked so they never take a real address's place
pub fn reachable_without(ep: &Endpoint, skip: &[std::net::IpAddr]) -> (Option<RelayUrl>, Vec<SocketAddr>) {
  let a = ep.addr();
  let relay = a.relay_urls().next().cloned();
  (relay, worth_giving(a.ip_addrs().copied().filter(|sa| !skip.contains(&sa.ip()))))
}

/// At most a few addresses of each kind, the likeliest first: a Mac on IPv6 lists half a dozen rotating privacy
/// addresses, which would make the QR code dense without adding a path (iroh finds the rest once connected)
pub fn worth_giving(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
  let mut addrs: Vec<SocketAddr> = addrs.into_iter().filter(|sa| !path::is_local_only(sa)).collect();
  let class = |sa: &SocketAddr| match (path::classify_ip(sa.ip()), sa.is_ipv4()) {
    (PathKind::Lan, true) => 0,
    (PathKind::Tailscale, true) => 1,
    (PathKind::Direct, true) => 2,
    (PathKind::Direct, false) => 3,
    (PathKind::Lan, false) => 4,
    _ => 5,
  };
  const KEEP: [usize; 6] = [2, 1, 1, 2, 0, 1];
  addrs.sort_by_key(class);
  let mut kept = [0usize; 6];
  addrs.retain(|sa| {
    let c = class(sa);
    kept[c] += 1;
    kept[c] <= KEEP[c]
  });
  addrs
}

/// Dial with a deadline. The address may carry no IP at all: with n0 relays, lookup finds the peer's home relay
pub async fn dial(ep: &Endpoint, addr: EndpointAddr, alpn: &[u8], within: Duration) -> Result<Connection> {
  match tokio::time::timeout(within, ep.connect(addr, alpn)).await {
    Ok(Ok(c)) => Ok(c),
    Ok(Err(e)) => Err(anyhow!("{e}")),
    Err(_) => Err(anyhow!("no answer within {} s", within.as_secs())),
  }
}

/// The path a connection uses right now, and its round trip
pub fn selected_path(conn: &Connection) -> Option<(PathKind, Duration)> {
  conn.paths().iter().find(|p| p.is_selected()).map(|p| (path::classify(p.remote_addr()), p.rtt()))
}

/// The relay a connection's selected path runs through; none on a direct path
pub fn selected_relay(conn: &Connection) -> Option<RelayUrl> {
  conn.paths().iter().find(|p| p.is_selected()).and_then(|p| match p.remote_addr() {
    iroh::TransportAddr::Relay(url) => Some(url.clone()),
    _ => None,
  })
}

/// Calls `f` with the kind of every newly selected path until the connection closes
pub fn on_path_change(conn: &Connection, f: impl Fn(PathKind) + Send + 'static) -> tokio::task::JoinHandle<()> {
  let mut events = conn.path_events();
  let conn = conn.clone();
  tokio::spawn(async move {
    if let Some((k, _)) = selected_path(&conn) {
      f(k);
    }
    let mut last = None;
    while let Some(e) = events.next().await {
      let kind = match e {
        iroh::endpoint::PathEvent::Selected { remote_addr, .. } => path::classify(&remote_addr),
        // Dropped events: read the selection again
        iroh::endpoint::PathEvent::Lagged { .. } => match selected_path(&conn) {
          Some((k, _)) => k,
          None => continue,
        },
        _ => continue,
      };
      if last != Some(kind) {
        last = Some(kind);
        f(kind);
      }
    }
  })
}

/// Whether the home relay is connected right now (`relays_on` false: true, there is none to lose). With relays on, no
/// home relay yet counts as down: an endpoint that cannot resolve or reach any relay (a proxy's fake-ip DNS) never
/// picks one, and reading that as connected hid the outage and kept `RelayDog` from nudging
pub fn relay_connected(ep: &Endpoint, relays_on: bool) -> bool {
  !relays_on || ep.home_relay_status().get().iter().any(|s| s.is_connected())
}

/// When to nudge iroh about a home relay that stays down: a relay connection can die quietly across sleep or a network
/// switch and not come back by itself, and telling iroh the network changed makes it probe and reconnect. The first
/// nudge comes after `first` of downtime, later ones back off to `MAX_NUDGE_WAIT`
pub struct RelayDog {
  first: Duration,
  wait: Duration,
  down_since: Option<std::time::Instant>,
}

const MAX_NUDGE_WAIT: Duration = Duration::from_secs(5 * 60);

impl RelayDog {
  pub fn new(first: Duration) -> Self {
    Self { first, wait: first, down_since: None }
  }

  /// One look at the relay; true when iroh should hear the network changed now
  pub fn tick(&mut self, connected: bool, now: std::time::Instant) -> bool {
    if connected {
      self.down_since = None;
      self.wait = self.first;
      return false;
    }
    let since = *self.down_since.get_or_insert(now);
    if now.duration_since(since) < self.wait {
      return false;
    }
    self.down_since = Some(now);
    self.wait = (self.wait * 2).min(MAX_NUDGE_WAIT);
    true
  }
}

/// Calls `f` after the endpoint's reachable addresses or home relay change, coalescing bursts within `debounce`,
/// until the endpoint closes
pub fn on_addr_change(ep: &Endpoint, debounce: Duration, f: impl Fn() + Send + 'static) -> tokio::task::JoinHandle<()> {
  let mut stream = ep.watch_addr().stream();
  let closed = ep.closed();
  tokio::spawn(async move {
    closed
      .run_until(async move {
        while stream.next().await.is_some() {
          let deadline = tokio::time::Instant::now() + debounce;
          loop {
            match tokio::time::timeout_at(deadline, stream.next()).await {
              Ok(Some(_)) => continue,
              Ok(None) => return,
              Err(_) => break,
            }
          }
          f();
        }
      })
      .await;
  })
}

/// Watch the home relay until the endpoint closes, nudging iroh when it stays down (`RelayDog`); only for an endpoint
/// with relays on
pub fn watch_relay(ep: Endpoint, first: Duration, log: impl Fn(&str) + Send + 'static) -> tokio::task::JoinHandle<()> {
  tokio::spawn(async move {
    let mut dog = RelayDog::new(first);
    let closed = ep.closed();
    closed
      .run_until(async move {
        while !ep.is_closed() {
          if dog.tick(relay_connected(&ep, true), std::time::Instant::now()) {
            log("the home relay stayed down: telling iroh the network changed");
            ep.network_change().await;
          }
          tokio::time::sleep(Duration::from_secs(2)).await;
        }
      })
      .await;
  })
}

/// How long no own relay may answer before the public ones take over
const OWN_RELAY_GRACE: Duration = Duration::from_secs(10);
/// The first look back at the own relays once the public ones carry the links; later ones back off to `MAX_NUDGE_WAIT`
const OWN_RELAY_RETRY: Duration = Duration::from_secs(30);
/// How long a look at the own relays waits for one of them
const OWN_RELAY_PROBE: Duration = Duration::from_secs(8);

/// What `OwnFirst` asks for next
#[derive(Debug, PartialEq, Eq)]
pub enum RelayStep {
  /// No own relay answered for `OWN_RELAY_GRACE`: put the public relays in their place
  ToPublic,
  /// See whether an own relay answers again, and tell `OwnFirst::probed`
  ProbeOwn,
}

/// Own relays before public ones: when to give up on the own relays and when to look at them again. The public relays
/// replace the own ones instead of joining them, or a nearer public relay would win the home relay by latency, and an
/// own relay that answers probes but refuses the token would win it and leave the endpoint with none
pub struct OwnFirst {
  public: bool,
  connected: bool,
  down_since: Option<std::time::Instant>,
  /// The wait before the first look once the public relays take over: longer after a return to the own relays that
  /// did not hold, so a relay that answers the look but not the endpoint is not tried every half minute
  retry: Duration,
  wait: Duration,
  probe_at: Option<std::time::Instant>,
}

impl Default for OwnFirst {
  fn default() -> Self {
    Self { public: false, connected: false, down_since: None, retry: OWN_RELAY_RETRY, wait: OWN_RELAY_RETRY, probe_at: None }
  }
}

impl OwnFirst {
  /// One look at the home relay
  pub fn tick(&mut self, connected: bool, now: std::time::Instant) -> Option<RelayStep> {
    let came_up = connected && !self.connected;
    self.connected = connected;
    if !self.public {
      if connected {
        self.down_since = None;
        self.retry = OWN_RELAY_RETRY;
        return None;
      }
      if now.duration_since(*self.down_since.get_or_insert(now)) < OWN_RELAY_GRACE {
        return None;
      }
      self.public = true;
      self.wait = self.retry;
      self.probe_at = Some(now + self.wait);
      return Some(RelayStep::ToPublic);
    }
    // A public relay just connected: the network is back, so the own relays may be too
    if came_up {
      self.wait = self.retry;
      self.probe_at = self.probe_at.map(|at| at.min(now + self.wait));
    }
    let due = self.probe_at.is_some_and(|at| now >= at);
    if due {
      // Held until `probed` answers
      self.probe_at = None;
    }
    due.then_some(RelayStep::ProbeOwn)
  }

  /// The answer to `RelayStep::ProbeOwn`; with `up` the own relays are back in the map
  pub fn probed(&mut self, up: bool, now: std::time::Instant) {
    let longer = (self.wait * 2).min(MAX_NUDGE_WAIT);
    if up {
      *self = Self { retry: longer, ..Self::default() };
      return;
    }
    self.wait = longer;
    self.probe_at = Some(now + self.wait);
  }

  /// Whether the public relays stand in right now
  pub fn on_public(&self) -> bool {
    self.public
  }
}

/// The home relays that refuse this endpoint's token or id, with the reason each gives. iroh keeps presenting the same
/// credentials, so such a relay never connects by waiting
fn refusing(ep: &Endpoint) -> Vec<(RelayUrl, String)> {
  ep.home_relay_status().get().iter().filter_map(|s| Some((s.url().clone(), s.auth_denied_reason()?.to_owned()))).collect()
}

/// Keeps an endpoint built with `Relays::Custom` on the own relays that take it, until the endpoint closes. `own` is
/// how the endpoint was bound.
/// - iroh homes on the relay that answers its probes fastest, and the probes carry no token: an own relay that refuses
///   this endpoint would stay the home relay with a working one beside it, so it is taken out of the map (until the
///   gateway starts again).
/// - With `fallback`, the public relays stand in while no own relay connects (`OwnFirst`). The look back at the own
///   relays binds a second endpoint from `own` (same key, since a relay may admit by endpoint id; no ALPNs, the own
///   relays only), so the links the public relays carry are not disturbed by it
pub fn prefer_own_relays(ep: Endpoint, own: Options, log: impl Fn(&str) + Send + 'static) -> tokio::task::JoinHandle<()> {
  let fallback = matches!(own.relays, Relays::Custom { fallback: true, .. });
  let mut probe = Options { relays: own.relays.clone().without_fallback(), alpns: vec![], port: None, ..own };
  tokio::spawn(async move {
    let Ok(mut own) = own_relays(&probe.relays) else { return };
    let public: Vec<Arc<iroh::RelayConfig>> = RelayMode::Default.relay_map().relays();
    let mut plan = OwnFirst::default();
    let closed = ep.closed();
    closed
      .run_until(async move {
        while !ep.is_closed() {
          if !plan.on_public() {
            for (url, reason) in refusing(&ep) {
              if let Some(i) = own.iter().position(|(u, _)| *u == url) {
                log(&format!("relay {url} refuses this computer ({reason}): leaving it out"));
                own.remove(i);
                if let Relays::Custom { urls, .. } = &mut probe.relays {
                  urls.retain(|u| u.parse::<RelayUrl>().ok().as_ref() != Some(&url));
                }
                ep.remove_relay(&url).await;
              }
            }
          }
          let step = if fallback { plan.tick(relay_connected(&ep, true), std::time::Instant::now()) } else { None };
          match step {
            Some(RelayStep::ToPublic) => {
              log("no own relay connects: using the public relays");
              for c in &public {
                ep.insert_relay(c.url.clone(), c.clone()).await;
              }
              // A relay listed as an own one too stays, with the token given for it
              for (url, config) in &own {
                if public.iter().any(|c| c.url == *url) {
                  ep.insert_relay(url.clone(), config.clone()).await;
                } else {
                  ep.remove_relay(url).await;
                }
              }
            }
            Some(RelayStep::ProbeOwn) => {
              let up = match bind(probe.clone()).await {
                Ok(p) if !own.is_empty() => {
                  let up = online(&p, OWN_RELAY_PROBE).await;
                  p.close().await;
                  up
                }
                _ => false,
              };
              if up {
                log("an own relay connects again: leaving the public relays");
                for (url, config) in &own {
                  ep.insert_relay(url.clone(), config.clone()).await;
                }
                for c in public.iter().filter(|c| !own.iter().any(|(u, _)| *u == c.url)) {
                  ep.remove_relay(&c.url).await;
                }
              }
              plan.probed(up, std::time::Instant::now());
            }
            None => {}
          }
          tokio::time::sleep(Duration::from_secs(2)).await;
        }
      })
      .await;
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn own_relays_give_way_after_the_grace_and_are_looked_at_again() {
    let t0 = std::time::Instant::now();
    let s = Duration::from_secs;
    let mut p = OwnFirst::default();
    assert_eq!(p.tick(true, t0), None);
    // A short drop is not worth leaving for
    assert_eq!(p.tick(false, t0 + s(2)), None);
    assert_eq!(p.tick(true, t0 + s(6)), None);
    assert_eq!(p.tick(false, t0 + s(20)), None);
    assert_eq!(p.tick(false, t0 + s(29)), None);
    assert_eq!(p.tick(false, t0 + s(30)), Some(RelayStep::ToPublic));
    // On the public relays: the first look back comes after the retry wait, then they back off
    assert_eq!(p.tick(true, t0 + s(32)), None);
    assert_eq!(p.tick(true, t0 + s(59)), None);
    assert_eq!(p.tick(true, t0 + s(60)), Some(RelayStep::ProbeOwn));
    assert_eq!(p.tick(true, t0 + s(62)), None);
    p.probed(false, t0 + s(68));
    assert_eq!(p.tick(true, t0 + s(127)), None);
    assert_eq!(p.tick(true, t0 + s(128)), Some(RelayStep::ProbeOwn));
    p.probed(false, t0 + s(136));
    // The network came back: look soon instead of waiting out the back-off
    assert_eq!(p.tick(false, t0 + s(140)), None);
    assert_eq!(p.tick(true, t0 + s(150)), None);
    assert_eq!(p.tick(true, t0 + s(180)), Some(RelayStep::ProbeOwn));
    // Back on the own relays, the grace counts from scratch
    p.probed(true, t0 + s(182));
    assert_eq!(p.tick(false, t0 + s(184)), None);
    assert_eq!(p.tick(false, t0 + s(194)), Some(RelayStep::ToPublic));
    // That return did not hold: the next look waits longer than the first one did
    assert_eq!(p.tick(true, t0 + s(196)), None);
    assert_eq!(p.tick(true, t0 + s(252)), None);
    assert_eq!(p.tick(true, t0 + s(254)), Some(RelayStep::ProbeOwn));
    // A return that holds forgets it
    p.probed(true, t0 + s(256));
    assert_eq!(p.tick(true, t0 + s(258)), None);
    assert_eq!(p.tick(false, t0 + s(300)), None);
    assert_eq!(p.tick(false, t0 + s(310)), Some(RelayStep::ToPublic));
    assert_eq!(p.tick(true, t0 + s(339)), None);
    assert_eq!(p.tick(true, t0 + s(340)), Some(RelayStep::ProbeOwn));
  }

  #[test]
  fn the_relay_dog_nudges_after_downtime_and_backs_off() {
    let t0 = std::time::Instant::now();
    let s = Duration::from_secs;
    let mut d = RelayDog::new(s(30));
    assert!(!d.tick(false, t0));
    assert!(!d.tick(false, t0 + s(29)));
    assert!(d.tick(false, t0 + s(30)));
    // Next nudge waits twice as long, counted from the last one
    assert!(!d.tick(false, t0 + s(89)));
    assert!(d.tick(false, t0 + s(90)));
    // Back up: the wait starts over
    assert!(!d.tick(true, t0 + s(100)));
    assert!(!d.tick(false, t0 + s(101)));
    assert!(d.tick(false, t0 + s(131)));
    // The wait never grows past the cap
    let mut d = RelayDog::new(s(200));
    let mut t = t0;
    d.tick(false, t);
    for _ in 0..4 {
      t += s(1000);
      assert!(d.tick(false, t));
    }
    assert_eq!(d.wait, MAX_NUDGE_WAIT);
  }

  #[test]
  fn a_ticket_keeps_a_few_of_each_kind() {
    let given: Vec<SocketAddr> = [
      "[240e::1]:5", "[240e::2]:5", "[240e::3]:5", "[fe80::1]:5", "198.18.0.1:5", "100.64.10.70:5", "198.51.100.35:5", "192.168.50.85:5",
      "192.168.50.147:5", "10.0.0.9:5", "127.0.0.1:5",
    ]
    .iter()
    .map(|s| s.parse().unwrap())
    .collect();
    let kept: Vec<String> = worth_giving(given).iter().map(ToString::to_string).collect();
    assert_eq!(kept, ["192.168.50.85:5", "192.168.50.147:5", "100.64.10.70:5", "198.51.100.35:5", "[240e::1]:5", "[240e::2]:5"]);
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn reuses_a_preferred_udp_port_and_falls_back_when_busy() {
    let has_v6 = ipv6_available();
    // A port freed by `ep1` can be handed to a concurrent test's ephemeral bind before `ep2` asks for it (seen on
    // Windows CI), so a lost port starts the round again with a fresh one
    let mut attempt = 0;
    let (port, ep2) = loop {
      attempt += 1;
      let ep1 = bind(Options { secret: SecretKey::generate(), relays: Relays::Off, alpns: vec![], bind: None, port: None, bypass: None }).await.unwrap();
      let port = ep1.bound_sockets().into_iter().find_map(|s| s.is_ipv4().then_some(s.port())).unwrap();
      assert_ne!(port, 0);
      ep1.close().await;
      drop(ep1);

      let ep2 = bind(Options { secret: SecretKey::generate(), relays: Relays::Off, alpns: vec![], bind: None, port: Some(port), bypass: None }).await.unwrap();
      let reused = ep2.bound_sockets().into_iter().find_map(|s| s.is_ipv4().then_some(s.port())).unwrap();
      if reused == port || attempt == 5 {
        assert_eq!(reused, port, "reuses the preferred UDP port when free");
        break (port, ep2);
      }
      ep2.close().await;
    };
    let sockets2 = ep2.bound_sockets();
    if has_v6 {
      assert!(sockets2.iter().any(SocketAddr::is_ipv6), "keeps dual-stack IPv6 alongside persisted IPv4 port: {sockets2:?}");
    }

    // While `ep2` holds `port`, another bind asking for the same port falls back to an ephemeral one
    let ep3 = bind(Options { secret: SecretKey::generate(), relays: Relays::Off, alpns: vec![], bind: None, port: Some(port), bypass: None }).await.unwrap();
    let sockets3 = ep3.bound_sockets();
    let fallback = sockets3.iter().find_map(|s| s.is_ipv4().then_some(s.port())).unwrap();
    assert_ne!(fallback, 0);
    assert_ne!(fallback, port);
    if has_v6 {
      assert!(sockets3.iter().any(SocketAddr::is_ipv6), "keeps dual-stack IPv6 after port fallback: {sockets3:?}");
    }

    ep3.close().await;
    ep2.close().await;
  }

  #[test]
  fn hot_swap_relays_matches_endpoint_presets() {
    let custom = |fallback: bool| Relays::Custom { urls: vec!["https://relay.example.com".into()], token: None, tokens: Default::default(), fallback };
    assert!(can_hot_swap_relays(&Relays::N0, &custom(true)));
    assert!(can_hot_swap_relays(&custom(true), &Relays::N0));
    assert!(can_hot_swap_relays(&custom(true), &custom(true)));
    assert!(can_hot_swap_relays(&custom(false), &custom(false)));
    assert!(!can_hot_swap_relays(&Relays::N0, &custom(false)));
    assert!(!can_hot_swap_relays(&custom(true), &custom(false)));
    assert!(!can_hot_swap_relays(&Relays::Off, &Relays::N0));
    assert!(!can_hot_swap_relays(&Relays::Off, &custom(true)));
    assert!(!can_hot_swap_relays(&custom(true), &Relays::Off));
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn watch_relay_exits_promptly_when_endpoint_closes() {
    let ep = bind(Options { secret: SecretKey::generate(), relays: Relays::Off, alpns: vec![], bind: Some("127.0.0.1:0".parse().unwrap()), port: None, bypass: None })
      .await
      .unwrap();
    let handle = watch_relay(ep.clone(), Duration::from_secs(60), |_| {});
    ep.close().await;
    tokio::time::timeout(Duration::from_secs(1), handle).await.expect("watch_relay exited with endpoint").unwrap();
  }
}
