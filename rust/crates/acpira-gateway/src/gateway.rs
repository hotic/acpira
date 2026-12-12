//! The gateway: the part of the engine facing the network. It admits paired devices by EndpointId before reading
//! anything from them, pairs new ones while a pairing window is open, bridges each device's envelope stream to the
//! engine it runs in, serves its blob requests and tunnel streams (`tunnel.rs`), and reports who is online on which path.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use acpira_net::endpoint::{self, ALPN_LINK, ALPN_PAIR, Options, Relays};
use acpira_net::link::{self, BlobRequest, Control, Incoming, RelayToken, close};
use acpira_net::pair::{self, PairReply, PairingWindow, Refusal};
use acpira_shared::devices::{DeviceStatus, GatewayStatus, PairingStatus, PathKind, PluginRelays};
use acpira_net::ticket::PairTicket;
use acpira_net::tun::{self, Bypass};
use acpira_net::{Endpoint, identity};
use anyhow::Result;
use acpira_net::iroh::endpoint::Connection;

use crate::bridge::{self, Who};
use crate::engine::{Link, Log};
use crate::store::{Config, Device, Devices, Paths, now_ms};
use crate::{tunnel, wire_stats};

pub struct Opts {
  pub home: PathBuf,
  /// The engine this gateway runs in
  pub engine: Link,
  /// Overrides `gateway.json` (tests: relays off)
  pub relays: Option<Relays>,
  /// In-memory plugin relay overlays already active when the gateway starts
  pub plugin_relays: Vec<PluginRelays>,
  /// Tests: IPv4 on this address only, and its bound sockets go into tickets (loopback is never worth one otherwise)
  pub bind: Option<SocketAddr>,
  /// The engine's SSH hosts, for tunnel streams to a folder on one; none: local folders only
  pub ssh: Option<Arc<dyn tunnel::SshDial>>,
  pub log: Log,
}

struct Live {
  conn: Connection,
  path: Option<PathKind>,
}

pub struct Gateway {
  pub paths: Paths,
  ep: Endpoint,
  /// `gateway.json` `name` or the computer's own, read again on `reload`
  name: parking_lot::Mutex<String>,
  /// User's relay setting from `gateway.json` (or test override), reported in `GatewayStatus::relays`
  user_relays: Relays,
  /// In-memory relay overlays contributed by plugins (`relays/set`), keyed by plugin id
  plugin_relays: parking_lot::Mutex<BTreeMap<String, PluginRelays>>,
  /// Effective relays active on `ep` (`user_relays` merged with `plugin_relays`)
  effective_relays: parking_lot::Mutex<Relays>,
  /// Endpoint bind options kept so live relay swaps can respawn `prefer_own_relays`
  bound_base: Options,
  /// Active `prefer_own_relays` task, swapped independently of `tasks` during live relay updates
  prefer_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
  test_bind: bool,
  /// The proxy TUN bypass detected at start (`acpira_net::tun`), what `bypass_moved` compares with
  bypass: Option<Bypass>,
  devices: Devices,
  engine: Link,
  /// `gateway.json` `keepAwake`, read again on `reload`
  keep_awake: std::sync::atomic::AtomicBool,
  /// Why keeping the computer awake failed, while it does
  awake_error: parking_lot::Mutex<Option<String>>,
  /// Windows Firewall turns away devices on this network (`firewall.rs`); read at start and with each pairing window
  lan_blocked: std::sync::atomic::AtomicBool,
  window: parking_lot::Mutex<Option<OpenWindow>>,
  /// Every admitted connection per device id (including pre-hello probes), so `revoke` and `stop` close all of them
  admitted: parking_lot::Mutex<HashMap<String, Vec<Connection>>>,
  live: parking_lot::Mutex<HashMap<String, Live>>,
  changed: tokio::sync::watch::Sender<u64>,
  /// Latest `Control::Addresses` snapshot pushed to connected devices when reachable addresses or relay change
  addrs_tx: tokio::sync::watch::Sender<Option<Control>>,
  /// Background tasks tied to this gateway's endpoint, aborted on `stop`
  tasks: parking_lot::Mutex<Vec<tokio::task::JoinHandle<()>>>,
  /// The devices' notification registrations and the APNs sender
  push: Arc<crate::push::Push>,
  ssh: Option<Arc<dyn tunnel::SshDial>>,
  log: Log,
}

pub const VERSION: &str = acpira_shared::version::VERSION;

/// Coalesce bursty address or home-relay transitions (IPv6 privacy rotation, STUN probes) before pushing to devices
const ADDR_DEBOUNCE: Duration = Duration::from_secs(2);

/// The bound IPv4 UDP port worth remembering across restarts (preferring the physical interface under a proxy TUN)
fn bound_v4_port(ep: &Endpoint, bypass: Option<&Bypass>) -> Option<u16> {
  let sockets = ep.bound_sockets();
  if let Some(by) = bypass
    && let Some(s) = sockets.iter().find(|s| s.ip() == std::net::IpAddr::V4(by.v4))
  {
    return (s.port() != 0).then_some(s.port());
  }
  sockets.iter().find_map(|s| (s.is_ipv4() && s.port() != 0).then_some(s.port()))
}

/// The open pairing window and, while it lasts, its Bonjour advertisement (dropped with it)
struct OpenWindow {
  w: PairingWindow,
  _advert: Option<crate::bonjour::Advert>,
}

impl Gateway {
  pub async fn start(o: Opts) -> Result<Arc<Gateway>> {
    let paths = Paths::new(&o.home);
    let cfg = Config::load(&paths.config);
    let user_relays = o.relays.unwrap_or(cfg.relays.clone());
    let mut plugin_map = BTreeMap::new();
    for pr in o.plugin_relays {
      match crate::relays::normalize_plugin_relays(pr) {
        Ok(n) if !n.relays.is_empty() => {
          plugin_map.insert(n.plugin.clone(), n);
        }
        Ok(_) => {}
        Err(e) => (o.log)(&format!("ignoring invalid plugin relays: {e:#}")),
      }
    }
    let effective = crate::relays::effective_relays(&user_relays, &plugin_map);
    crate::store::private(&paths.dir);
    if o.home.join("apns").is_dir() {
      crate::store::private(&o.home.join("apns"));
    }
    let secret = identity::load_or_create(&paths.identity)?;
    // Tests bind loopback and never look for a proxy TUN or touch persisted UDP ports
    let bypass = if o.bind.is_none() { tun::detect().await } else { None };
    let saved_port = if o.bind.is_none() { crate::store::load_port(&paths.port) } else { None };
    let alpns = vec![ALPN_PAIR.to_vec(), ALPN_LINK.to_vec()];
    let bound = Options { secret, relays: effective.clone(), alpns, bind: o.bind, port: saved_port, bypass: bypass.clone() };
    let ep = endpoint::bind(bound.clone()).await?;
    if o.bind.is_none()
      && let Some(port) = bound_v4_port(&ep, bypass.as_ref())
    {
      crate::store::save_port(&paths.port, port);
    }
    if let Some(b) = &bypass
      && ep.bound_sockets().iter().any(|s| s.ip() == std::net::IpAddr::V4(b.v4))
    {
      (o.log)(&format!("a proxy TUN takes this computer's traffic: direct paths leave through {} ({})", b.interface, b.v4));
    }
    let name = display_name(&cfg).into();
    let g = Arc::new(Gateway {
      devices: Devices::load(&paths.devices),
      paths,
      ep,
      name,
      user_relays,
      plugin_relays: parking_lot::Mutex::new(plugin_map),
      effective_relays: parking_lot::Mutex::new(effective.clone()),
      bound_base: bound.clone(),
      prefer_task: Default::default(),
      test_bind: o.bind.is_some(),
      bypass,
      engine: o.engine,
      keep_awake: cfg.keep_awake.into(),
      awake_error: Default::default(),
      lan_blocked: Default::default(),
      window: Default::default(),
      admitted: Default::default(),
      live: Default::default(),
      changed: tokio::sync::watch::channel(0).0,
      addrs_tx: tokio::sync::watch::channel(None).0,
      tasks: Default::default(),
      push: crate::push::Push::load(&o.home, o.log.clone()),
      ssh: o.ssh,
      log: o.log,
    });
    g.refresh_addresses();
    (g.log)(&format!("gateway {} listening as {}", VERSION, g.ep.id()));
    let mut tasks = vec![tokio::spawn(accept_loop(g.clone())), tokio::spawn(relay_watch(g.clone()))];
    {
      let weak = Arc::downgrade(&g);
      tasks.push(endpoint::on_addr_change(&g.ep, ADDR_DEBOUNCE, move || {
        if let Some(g) = weak.upgrade() {
          g.refresh_addresses();
        }
      }));
    }
    if !g.test_bind {
      tasks.push(tokio::spawn(check_lan(g.clone())));
    }
    if effective != Relays::Off {
      let log = g.log.clone();
      tasks.push(endpoint::watch_relay(g.ep.clone(), Duration::from_secs(30), move |l| log(l)));
    }
    if matches!(effective, Relays::Custom { .. }) {
      let log = g.log.clone();
      *g.prefer_task.lock().await = Some(endpoint::prefer_own_relays(g.ep.clone(), bound, move |l| log(l)));
    }
    *g.tasks.lock() = tasks;
    Ok(g)
  }

  pub fn endpoint(&self) -> &Endpoint {
    &self.ep
  }

  /// Whether the home relay is connected (relays off: always)
  pub fn relay_up(&self) -> bool {
    endpoint::relay_connected(&self.ep, *self.effective_relays.lock() != Relays::Off)
  }

  /// Replaces one plugin's in-memory relay overlay (`relays/set`). Hot-swaps the live relay map when the endpoint
  /// preset matches; returns `true` when the caller should restart the gateway to change presets
  pub async fn set_plugin_relays(self: &Arc<Self>, pr: PluginRelays) -> Result<bool> {
    let pr = crate::relays::normalize_plugin_relays(pr)?;
    let plugin = pr.plugin.clone();
    let count = pr.relays.len();
    let mut prefer = self.prefer_task.lock().await;
    let next = {
      let mut map = self.plugin_relays.lock();
      if pr.relays.is_empty() {
        map.remove(&plugin);
      } else {
        map.insert(plugin.clone(), pr);
      }
      crate::relays::effective_relays(&self.user_relays, &map)
    };
    let prev = self.effective_relays.lock().clone();
    if prev == next {
      self.refresh_addresses();
      self.bump();
      return Ok(false);
    }
    if !endpoint::can_hot_swap_relays(&prev, &next) {
      *self.effective_relays.lock() = next;
      self.bump();
      return Ok(true);
    }
    if let Some(old) = prefer.take() {
      old.abort();
      let _ = old.await;
    }
    endpoint::hot_swap_relays(&self.ep, &prev, &next).await?;
    *self.effective_relays.lock() = next.clone();
    if matches!(next, Relays::Custom { .. }) {
      let log = self.log.clone();
      let bound = Options { relays: next, ..self.bound_base.clone() };
      *prefer = Some(endpoint::prefer_own_relays(self.ep.clone(), bound, move |l| log(l)));
    }
    drop(prefer);
    (self.log)(&format!("relays updated live by plugin {plugin} ({count} node(s))"));
    self.refresh_addresses();
    self.bump();
    Ok(false)
  }

  /// Whether any paired device is connected now
  pub fn anyone_online(&self) -> bool {
    !self.live.lock().is_empty()
  }

  /// Whether the proxy TUN bypass this gateway bound with no longer fits the network: a TUN turned on or off, the
  /// physical interface changed or got another address. Always false for a test bind
  pub async fn bypass_moved(&self) -> bool {
    !self.test_bind && tun::detect().await != self.bypass
  }

  pub fn keep_awake(&self) -> bool {
    self.keep_awake.load(std::sync::atomic::Ordering::Relaxed)
  }

  pub fn name(&self) -> String {
    self.name.lock().clone()
  }

  /// The keep-awake hold's failure, or none; the status changes only when it does
  pub fn set_awake_error(&self, e: Option<&str>) {
    let mut cur = self.awake_error.lock();
    if cur.as_deref() != e {
      *cur = e.map(str::to_owned);
      drop(cur);
      self.bump();
    }
  }

  /// Read `gateway.json` again. Keep-awake and the name apply at once (an open pairing code shows the new name; paired
  /// devices see it when they next connect); relays are bound into the endpoint, so a change there takes a restart
  /// (the settings page restarts the LaunchAgent)
  pub fn reload(&self) {
    let cfg = Config::load(&self.paths.config);
    self.keep_awake.store(cfg.keep_awake, std::sync::atomic::Ordering::Relaxed);
    *self.name.lock() = display_name(&cfg);
    self.bump();
  }

  /// Let devices on this network in through Windows Firewall: a UAC prompt, then the rules read again. The answer comes
  /// back as the status, so the engine's request never waits on the user
  pub fn allow_lan(self: &Arc<Self>) {
    let g = self.clone();
    tokio::spawn(async move {
      match crate::firewall::allow().await {
        Ok(()) => (g.log)("firewall: inbound rule for this network written"),
        Err(e) => (g.log)(&format!("firewall: not allowed ({e:#})")),
      }
      check_lan(g.clone()).await;
      // Declined leaves the answer as it was: the push still tells the page the prompt is over
      g.bump();
    });
  }

  fn bump(&self) {
    self.changed.send_modify(|n| *n += 1);
  }

  /// A receiver that changes whenever the status may have
  pub fn watch(&self) -> tokio::sync::watch::Receiver<u64> {
    self.changed.subscribe()
  }

  pub fn status(&self) -> GatewayStatus {
    let (relay, _) = endpoint::reachable_at(&self.ep);
    let live = self.live.lock();
    let devices = self
      .devices
      .list()
      .into_iter()
      .map(|d| {
        let l = live.get(&d.id);
        DeviceStatus { online: l.is_some(), path: l.and_then(|l| l.path), device: d }
      })
      .collect();
    let pairing = self.window.lock().as_ref().filter(|o| o.w.is_open()).map(|o| pairing_status(self.ticket(o.w.secret()).link(), o.w.code(), o.w.expires_in()));
    let effective_on = *self.effective_relays.lock() != Relays::Off;
    let plugin_relays = crate::relays::plugin_relay_views(&self.plugin_relays.lock());
    GatewayStatus {
      id: self.ep.id().to_string(),
      name: self.name(),
      version: VERSION.to_owned(),
      relays: self.user_relays.clone(),
      plugin_relays,
      relay: relay.map(|u| u.to_string()),
      relay_connected: endpoint::relay_connected(&self.ep, effective_on),
      devices,
      pairing,
      awake_error: self.awake_error.lock().clone(),
      lan_blocked: self.lan_blocked.load(std::sync::atomic::Ordering::Relaxed),
      engine_pid: Some(std::process::id()),
    }
  }

  fn ticket(&self, secret: [u8; 32]) -> PairTicket {
    let (relay, mut addrs) = self.reachable();
    if self.test_bind {
      addrs = self.ep.bound_sockets();
    }
    // The token of the relay the first dial goes through, no more: every other one would only make the QR code denser,
    // and the pairing reply brings the whole list
    let relay_tokens = self.relay_tokens().into_iter().filter(|r| !r.token.is_empty() && relay.as_ref().is_some_and(|h| h.as_str() == r.url)).collect();
    PairTicket { id: self.ep.id(), name: self.name(), secret, relay_tokens, relay, addrs }
  }

  /// Open a pairing window (a fresh secret and code: the previous ones stop working) and advertise it on the network
  pub fn open_pairing(self: &Arc<Self>) -> PairingStatus {
    let w = PairingWindow::open(pair::WINDOW);
    let p = pairing_status(self.ticket(w.secret()).link(), w.code(), w.expires_in());
    // Tests bind loopback and must not announce themselves on the real network
    let advert = if self.test_bind { None } else { crate::bonjour::advertise(&self.name(), &self.ep.id().to_string(), &self.lan_addrs()) };
    let secret = w.secret();
    *self.window.lock() = Some(OpenWindow { w, _advert: advert });
    self.bump();
    // The network may have changed since the last look (a new Wi-Fi is filed as public)
    if !self.test_bind {
      tokio::spawn(check_lan(self.clone()));
    }
    // The window closes on its own: drop it, and with it the advertisement, unless a newer one replaced it
    let me = Arc::downgrade(self);
    tokio::spawn(async move {
      tokio::time::sleep(pair::WINDOW + Duration::from_millis(100)).await;
      let Some(g) = me.upgrade() else { return };
      let mut slot = g.window.lock();
      if slot.as_ref().is_some_and(|o| o.w.secret() == secret) {
        slot.take();
      }
      drop(slot);
      g.bump();
    });
    p
  }

  /// Where devices can reach this computer, as a ticket and a pairing reply give it: the endpoint's addresses without
  /// those on virtual adapters (`virtual_ips`)
  fn reachable(&self) -> (Option<acpira_net::RelayUrl>, Vec<SocketAddr>) {
    endpoint::reachable_without(&self.ep, &virtual_ips())
  }

  /// This computer's own relays (`Relays::Custom`), their urls as iroh spells them, each with the token it asks for
  /// (empty: none). All of them, not only the home relay: a device away while the home relay moves dials the others too
  fn relay_tokens(&self) -> Vec<RelayToken> {
    let effective = self.effective_relays.lock();
    let Relays::Custom { urls, .. } = &*effective else { return vec![] };
    urls
      .iter()
      .filter_map(|u| Some(RelayToken { url: u.parse::<acpira_net::RelayUrl>().ok()?.to_string(), token: effective.token_for(u).unwrap_or_default().to_owned() }))
      .collect()
  }

  /// Whether `url` is one of this computer's own relays
  fn own_relay(&self, url: &acpira_net::RelayUrl) -> bool {
    let effective = self.effective_relays.lock();
    let Relays::Custom { urls, .. } = &*effective else { return false };
    urls.iter().any(|u| u.parse::<acpira_net::RelayUrl>().ok().as_ref() == Some(url))
  }

  /// What a device keeps for its next dial, sent as its link opens and again whenever reachable addresses or the home
  /// relay change while connected. Returns `None` only when nothing is known yet (e.g. a loopback-only test bind with
  /// relays off)
  pub fn addresses(&self) -> Option<Control> {
    let (relay, addrs) = self.reachable();
    let relay_tokens = self.relay_tokens();
    if relay.is_none() && addrs.is_empty() && relay_tokens.is_empty() {
      return None;
    }
    Some(Control::Addresses {
      relay: relay.map(|u| u.to_string()),
      relay_tokens,
      addrs: addrs.iter().map(ToString::to_string).collect(),
    })
  }

  /// Recomputes `addresses` and notifies live devices if the reachable set or home relay moved
  fn refresh_addresses(&self) -> Option<Control> {
    let next = self.addresses();
    if next.is_some() && *self.addrs_tx.borrow() != next {
      self.addrs_tx.send_replace(next.clone());
    }
    next
  }

  /// Closes every link whose selected path runs through a public relay, for its device to dial again through `home`
  /// (a device takes this close as the path dying). Links on a direct path or on another own relay stay
  fn leave_public_relays(&self, home: &acpira_net::RelayUrl) {
    for l in self.live.lock().values() {
      if endpoint::selected_relay(&l.conn).is_some_and(|at| !self.own_relay(&at)) {
        (self.log)(&format!("a link still runs through a public relay: closing it to come back through {home}"));
        l.conn.close(close::SHUTDOWN.into(), b"relay moved");
      }
    }
  }

  /// LAN addresses for the advertisement: a phone on this network dials one of them
  fn lan_addrs(&self) -> Vec<SocketAddr> {
    let (_, addrs) = self.reachable();
    addrs.into_iter().filter(|a| acpira_net::path::classify_ip(a.ip()) == PathKind::Lan).collect()
  }

  pub fn cancel_pairing(&self) {
    self.window.lock().take();
    self.bump();
  }

  /// Forget a device and drop its connection at once
  pub fn revoke(&self, id: &str) -> Result<bool> {
    let removed = self.devices.remove(id)?;
    self.push.forget(id);
    if let Some(conns) = self.admitted.lock().remove(id) {
      for c in conns {
        c.close(close::REVOKED.into(), b"revoked");
      }
    }
    if let Some(l) = self.live.lock().remove(id) {
      l.conn.close(close::REVOKED.into(), b"revoked");
    }
    self.bump();
    Ok(removed)
  }

  /// A session wants the user: tell the phones that registered for notifications
  pub fn notify(&self, note: acpira_shared::devices::PushNote) {
    self.push.send(note, self.ep.id().to_string());
  }

  /// A session's Live Activity changed or ended: update the phones that show one for it
  pub fn live_note(&self, note: acpira_shared::devices::LiveNote) {
    self.push.live(note);
  }

  pub fn rename(&self, id: &str, name: &str) -> Result<bool> {
    let r = self.devices.rename(id, name)?;
    self.bump();
    Ok(r)
  }

  pub async fn stop(&self) {
    let prefer = self.prefer_task.lock().await.take();
    if let Some(t) = &prefer {
      t.abort();
    }
    let tasks: Vec<_> = self.tasks.lock().drain(..).collect();
    for t in &tasks {
      t.abort();
    }
    for (_, conns) in self.admitted.lock().drain() {
      for c in conns {
        c.close(close::SHUTDOWN.into(), b"shutdown");
      }
    }
    for (_, l) in self.live.lock().drain() {
      l.conn.close(close::SHUTDOWN.into(), b"shutdown");
    }
    self.ep.close().await;
    if let Some(t) = prefer {
      let _ = t.await;
    }
    // Wait for aborted tasks to drop their `Arc<Gateway>` / `Endpoint` clones so the OS releases the UDP socket
    for t in tasks {
      let _ = t.await;
    }
  }

  /// Settle a pairing against the open window (`f` checks the secret or the code exchange) and admit the device
  fn settle(&self, conn_id: acpira_net::EndpointId, req: &pair::PairRequest, f: impl FnOnce(&mut PairingWindow) -> Result<(), Refusal>) -> PairReply {
    let mut slot = self.window.lock();
    let Some(o) = slot.as_mut() else { return PairReply::Refused { reason: Refusal::Closed } };
    if let Err(reason) = f(&mut o.w) {
      // Too many wrong tries close it
      if !o.w.is_open() {
        slot.take();
        drop(slot);
        self.bump();
      }
      return PairReply::Refused { reason };
    }
    slot.take();
    drop(slot);
    let device = Device { id: conn_id.to_string(), name: clip(&req.name), kind: req.kind, paired_at: now_ms(), version: req.version.clone(), last_seen: None };
    if let Err(e) = self.devices.put(device) {
      (self.log)(&format!("could not save the paired device: {e}"));
      return PairReply::Refused { reason: Refusal::Closed };
    }
    (self.log)(&format!("paired {} ({})", req.name, conn_id.fmt_short()));
    self.bump();
    let (relay, addrs) = self.reachable();
    PairReply::Paired {
      name: self.name(),
      relay_tokens: self.relay_tokens(),
      relay: relay.map(|u| u.to_string()),
      addrs: addrs.iter().map(ToString::to_string).collect(),
    }
  }
}

/// The name devices see: `gateway.json`'s when set, else the computer's own
fn display_name(cfg: &Config) -> String {
  cfg.name.as_deref().map(clip).filter(|n| !n.is_empty()).unwrap_or_else(computer_name)
}

fn clip(s: &str) -> String {
  s.trim().chars().take(64).collect()
}

async fn accept_loop(g: Arc<Gateway>) {
  while let Some(incoming) = g.ep.accept().await {
    let g = g.clone();
    tokio::spawn(async move {
      let Ok(conn) = incoming.await else { return };
      if conn.alpn() == ALPN_PAIR {
        if let Err(e) = pair::answer(&conn, &*g).await {
          (g.log)(&format!("pairing failed: {e}"));
        }
        return;
      }
      let id = conn.remote_id().to_string();
      // Admission before anything is read from it
      let Some(device) = g.devices.get(&id) else {
        conn.close(close::UNKNOWN.into(), b"unknown device");
        return;
      };
      serve_device(g, conn, device).await;
    });
  }
}

/// Removes a connection from `Gateway::admitted` whenever `serve_device` exits
struct AdmittedGuard {
  g: Arc<Gateway>,
  id: String,
  stable_id: usize,
}

impl Drop for AdmittedGuard {
  fn drop(&mut self) {
    let mut admitted = self.g.admitted.lock();
    if let Some(conns) = admitted.get_mut(&self.id) {
      conns.retain(|c| c.stable_id() != self.stable_id);
      if conns.is_empty() {
        admitted.remove(&self.id);
      }
    }
  }
}

async fn serve_device(g: Arc<Gateway>, conn: Connection, device: Device) {
  let id = device.id.clone();
  g.admitted.lock().entry(id.clone()).or_default().push(conn.clone());
  let _admitted = AdmittedGuard { g: g.clone(), id: id.clone(), stable_id: conn.stable_id() };
  // Close immediately if the gateway stopped or the device was revoked between admission and registration
  if g.ep.is_closed() {
    conn.close(close::SHUTDOWN.into(), b"shutdown");
    return;
  }
  if g.devices.get(&id).is_none() {
    conn.close(close::REVOKED.into(), b"revoked");
    return;
  }
  let became_live = Arc::new(std::sync::atomic::AtomicBool::new(false));
  let paths = {
    let g = g.clone();
    let (id, conn2, name) = (id.clone(), conn.clone(), device.name.clone());
    endpoint::on_path_change(&conn, move |kind| {
      let changed =
        g.live.lock().get_mut(&id).filter(|l| l.conn.stable_id() == conn2.stable_id()).is_some_and(|l| l.path.replace(kind) != Some(kind));
      // The log keeps every move between paths (direct and relay), with the round trip right after it
      if changed {
        (g.log)(&format!("{name}: path {}", wire_stats::path_label(endpoint::selected_path(&conn2))));
        g.bump();
      }
    })
  };
  let sessions_dir = Arc::new(parking_lot::Mutex::new(None::<PathBuf>));
  let who = Who {
    id: id.clone(), device: device.name.clone(), kind: device.kind, computer: g.name(), version: VERSION.to_owned(),
    live: g.push.has_key(), window_budget: wire_stats::window_budget(&conn), addresses: None, addrs_rx: None,
  };
  let mut current: Option<tokio::task::JoinHandle<()>> = None;
  // The device's tunnel streams: dropped with this function, so a link that goes ends every one of them
  let mut tunnels = tokio::task::JoinSet::new();
  let tally = Arc::new(tunnel::Tally::default());
  loop {
    let incoming = tokio::select! {
      r = link::accept(&conn) => r,
      _ = conn.closed() => break,
    };
    match incoming {
      Ok(Incoming::Envelopes(tx, rx)) => {
        // One envelope stream per connection: a new one replaces the old
        if let Some(t) = current.take() {
          t.abort();
        }
        // Subscribe before computing the snapshot so no address update is lost or duplicated between the two
        let mut addrs_rx = g.addrs_tx.subscribe();
        let refreshed = g.refresh_addresses();
        let addresses = addrs_rx.borrow_and_update().clone().or(refreshed);
        let (g2, conn2, who, dir) = (g.clone(), conn.clone(), Who { addresses, addrs_rx: Some(addrs_rx), ..who.clone() }, sessions_dir.clone());
        let (push, device_id) = (g.push.clone(), id.clone());
        let on_push: bridge::OnPush = Arc::new(move |session, target| match session {
          Some(session) => push.set_live(&device_id, &session, target),
          None => push.set(&device_id, target),
        });
        let became_live2 = became_live.clone();
        current = Some(tokio::spawn(async move {
          let stats = Arc::new(wire_stats::WireStats::default());
          // Logs while the stream is up and once when this task ends or is aborted
          let _report = wire_stats::Report::start(&stats, &conn2, &g2.log, format!("{} ({})", who.device, conn2.remote_id().fmt_short()));
          // Defer replacing `g.live[id]` until `hello` so presence probes that only read `Welcome` never evict a live session
          let on_hello = {
            let (g, conn, id, name, became_live) = (g2.clone(), conn2.clone(), who.id.clone(), who.device.clone(), became_live2);
            move || {
              if conn.close_reason().is_some() {
                return;
              }
              let old = {
                let mut live = g.live.lock();
                if conn.close_reason().is_some() || g.devices.get(&id).is_none() {
                  return;
                }
                let prev_path = live.get(&id).filter(|l| l.conn.stable_id() == conn.stable_id()).and_then(|l| l.path);
                let path = endpoint::selected_path(&conn).map(|(k, _)| k).or(prev_path);
                live.insert(id.clone(), Live { conn: conn.clone(), path })
              };
              became_live.store(true, std::sync::atomic::Ordering::Relaxed);
              let same_conn = old.as_ref().is_some_and(|o| o.conn.stable_id() == conn.stable_id());
              if let Some(old) = old
                && !same_conn
              {
                old.conn.close(close::SHUTDOWN.into(), b"replaced");
              }
              if !same_conn {
                (g.log)(&format!("{name} connected"));
              }
              g.devices.seen(&id);
              g.bump();
            }
          };
          let ended = bridge::run(&g2.engine, &g2.log, &who, tx, rx, dir, on_push, on_hello, stats).await;
          (g2.log)(&format!("{}: {ended:?}", who.device));
          match ended {
            bridge::Ended::Behind => conn2.close(close::BEHIND.into(), b"behind"),
            bridge::Ended::Engine(_) => conn2.close(close::ENGINE.into(), b"engine"),
            _ => {}
          }
        }));
      }
      Ok(Incoming::Probe(send)) => {
        // Only enqueue one byte, even before hello. Bound the wait if the peer has exhausted connection credit.
        let _ = tokio::time::timeout(Duration::from_secs(1), link::send_probe(send)).await;
      }
      Ok(Incoming::Blob(req, send)) => {
        let dir = sessions_dir.lock().clone();
        tokio::spawn(async move {
          let data = read_blob(dir.as_deref(), &req).await;
          let _ = link::send_blob(send, data, req.offset).await;
        });
      }
      Ok(Incoming::Tcp(send, recv)) => {
        // Reaped here rather than in the select above, which would cancel an accept halfway through a stream's kind byte
        while tunnels.try_join_next().is_some() {}
        if tunnels.len() >= acpira_net::tunnel::MAX_STREAMS {
          tunnel::busy(send, recv).await;
          continue;
        }
        tunnels.spawn(tunnel::serve(send, recv, g.ssh.clone(), tally.clone(), g.log.clone(), device.name.clone()));
      }
      // A kind from a newer device: that stream goes unanswered, the link stays
      Ok(Incoming::Unknown(_)) => {}
      // A stream that failed before naming its kind; the connection's own end breaks the loop
      Err(_) if conn.close_reason().is_none() => {}
      Err(_) => break,
    }
  }
  tunnels.abort_all();
  if let Some(line) = tally.line() {
    (g.log)(&format!("{}: {line}", device.name));
  }
  if let Some(t) = current.take() {
    t.abort();
  }
  paths.abort();
  {
    let mut live = g.live.lock();
    if live.get(&id).is_some_and(|l| l.conn.stable_id() == conn.stable_id()) {
      live.remove(&id);
    }
  }
  if became_live.load(std::sync::atomic::Ordering::Relaxed) {
    g.devices.seen(&id);
    g.bump();
    (g.log)(&format!("{} disconnected", device.name));
  }
}

/// A file of a session's blob directory: both names single plain path segments, so nothing outside it is reachable
async fn read_blob(sessions_dir: Option<&Path>, req: &BlobRequest) -> std::result::Result<Vec<u8>, String> {
  let plain = |s: &str| !s.is_empty() && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
  let Some(dir) = sessions_dir else { return Err("not connected to the engine yet".into()) };
  if !plain(&req.session_id) || !plain(&req.name) {
    return Err("no such blob".into());
  }
  let path = dir.join(&req.session_id).join(&req.name);
  match tokio::fs::metadata(&path).await {
    Ok(m) if m.is_file() && m.len() <= link::MAX_BLOB => tokio::fs::read(&path).await.map_err(|e| e.to_string()),
    Ok(m) if m.is_file() => Err("blob too large".into()),
    _ => Err("no such blob".into()),
  }
}

/// Whether Windows Firewall turns devices on this network away; the status changes only when the answer does
async fn check_lan(g: Arc<Gateway>) {
  let now = crate::firewall::blocked().await;
  if g.lan_blocked.swap(now, std::sync::atomic::Ordering::Relaxed) != now {
    (g.log)(if now { "firewall: devices on this network are turned away" } else { "firewall: devices on this network get in" });
    g.bump();
  }
}

/// After the home relay came back to an own relay, the looks (2 s apart) at which links still on a public relay are
/// closed. More than one: this endpoint stays on the relay it left for as long as a link uses it, and a device dialing
/// again was seen to come in through it once more. Bounded, so a device that the public relay always serves faster is
/// not closed forever
const MOVE_LOOKS: [u32; 3] = [1, 5, 15];

/// The home relay comes and goes (a network change, a relay restart): the status shows it, and the log keeps each
/// change, so a pairing that found no way through can be told apart from one the LAN alone failed
async fn relay_watch(g: Arc<Gateway>) {
  let mut last = None;
  // Looks since the home relay moved, while `MOVE_LOOKS` still has one to come
  let mut moved: Option<u32> = None;
  loop {
    let relays_on = *g.effective_relays.lock() != Relays::Off;
    let now = (endpoint::relay_connected(&g.ep, relays_on), endpoint::reachable_at(&g.ep).0);
    if let Some(n) = moved.as_mut() {
      *n += 1;
      if MOVE_LOOKS.contains(n)
        && let (true, Some(home)) = &now
        && g.own_relay(home)
      {
        g.leave_public_relays(home);
      }
      if *n >= MOVE_LOOKS[MOVE_LOOKS.len() - 1] {
        moved = None;
      }
    }
    if last.as_ref() != Some(&now) {
      // Own relays: a link keeps the relay it was dialed through, so one that came in over a public relay would stay
      // there after an own relay is back. Its device hears the new address now and is made to dial again a look later
      if now.0 && now.1.as_ref().is_some_and(|home| g.own_relay(home)) {
        g.refresh_addresses();
        moved = Some(0);
      }
      if relays_on {
        let at = now.1.as_ref().map(ToString::to_string).unwrap_or_else(|| "none".into());
        (g.log)(&format!("relay: {} (home {at})", if now.0 { "connected" } else { "not connected" }));
      }
      last = Some(now);
      g.bump();
    }
    if g.ep.is_closed() {
      return;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
  }
}

/// Addresses on virtual adapters: container and VM bridges (Docker, Podman, libvirt, LXC; on Windows WSL and Hyper-V's
/// vEthernet, VMware, VirtualBox) and proxy TUN devices (Clash Verge's Meta / Mihomo). No phone reaches the computer
/// through one, yet each would take one of the few places in the QR code and the TXT record's 255-byte `a=` item, and
/// cut the real address off. Tailscale stays: a phone on the same tailnet does reach it there
#[cfg(any(target_os = "linux", windows))]
fn virtual_ips() -> Vec<std::net::IpAddr> {
  #[cfg(target_os = "linux")]
  const VIRTUAL: &[&str] = &["docker", "br-", "veth", "virbr", "podman", "cni", "flannel", "lxc", "lxd", "meta", "mihomo", "clash"];
  // Adapters' friendly names, as Get-NetIPAddress shows them
  #[cfg(windows)]
  const VIRTUAL: &[&str] = &["vethernet", "vmware", "virtualbox", "meta", "mihomo", "clash"];
  let all = if_addrs::get_if_addrs().unwrap_or_default();
  all.into_iter().filter(|i| virtual_name(&i.name, VIRTUAL)).map(|i| i.ip()).collect()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn virtual_ips() -> Vec<std::net::IpAddr> {
  Vec::new()
}

/// An adapter name starting with one of `prefixes`, case aside
#[cfg_attr(not(any(target_os = "linux", windows, test)), expect(dead_code, reason = "only Linux and Windows read adapter names"))]
fn virtual_name(name: &str, prefixes: &[&str]) -> bool {
  let name = name.to_ascii_lowercase();
  prefixes.iter().any(|p| name.starts_with(p))
}

/// The computer's name as the user set it (macOS: Sharing settings; Linux: the pretty host name), else the host name
pub fn computer_name() -> String {
  #[cfg(target_os = "macos")]
  if let Some(n) = command_line("/usr/sbin/scutil", &["--get", "ComputerName"]) {
    return n;
  }
  #[cfg(target_os = "linux")]
  if let Some(n) = std::fs::read_to_string("/etc/machine-info").ok().as_deref().and_then(pretty_hostname) {
    return n;
  }
  host_name().map(|n| n.trim_end_matches(".local").to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Computer".into())
}

/// `PRETTY_HOSTNAME` of systemd's machine-info (what `hostnamectl --pretty` sets; shell quoting allowed)
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "read on Linux; tested everywhere"))]
fn pretty_hostname(machine_info: &str) -> Option<String> {
  let v = machine_info.lines().find_map(|l| l.trim().strip_prefix("PRETTY_HOSTNAME="))?.trim();
  let v = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\''))).unwrap_or(v);
  let v = v.replace("\\\"", "\"").replace("\\\\", "\\").trim().to_owned();
  (!v.is_empty()).then_some(v)
}

/// A command's first line of output, when it succeeds with one
#[cfg(target_os = "macos")]
fn command_line(program: &str, args: &[&str]) -> Option<String> {
  let o = std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
  let n = String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_owned();
  (o.status.success() && !n.is_empty()).then_some(n)
}

#[cfg(unix)]
pub(crate) fn host_name() -> Option<String> {
  let mut buf = [0u8; 256];
  // SAFETY: the buffer is valid for its length; gethostname NUL-terminates within it on success
  let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
  ok.then(|| String::from_utf8_lossy(&buf[..buf.iter().position(|b| *b == 0).unwrap_or(0)]).into_owned())
}

/// The host name as the user typed it (its DNS label, case kept), not the upper-cased NetBIOS name
#[cfg(windows)]
pub(crate) fn host_name() -> Option<String> {
  use windows_sys::Win32::System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW};
  let mut len = 0u32;
  // SAFETY: the first call only measures (it fails with ERROR_MORE_DATA and sets `len`)
  unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, std::ptr::null_mut(), &mut len) };
  let mut buf = vec![0u16; len as usize + 1];
  len = buf.len() as u32;
  // SAFETY: the buffer holds `len` characters, as `len` says
  (unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf.as_mut_ptr(), &mut len) } != 0)
    .then(|| String::from_utf16_lossy(buf.get(..len as usize).unwrap_or_default()))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn host_name() -> Option<String> {
  None
}

fn pairing_status(link: String, code: &str, expires_in: Duration) -> PairingStatus {
  PairingStatus { qr: qr_rows(&link), link, code: code.to_owned(), expires_in_ms: expires_in.as_millis() as u64 }
}

impl pair::Desk for Gateway {
  fn id(&self) -> acpira_net::EndpointId {
    self.ep.id()
  }

  fn redeem(&self, device: acpira_net::EndpointId, req: &pair::PairRequest) -> PairReply {
    self.settle(device, req, |w| w.redeem(&req.secret))
  }

  fn code(&self) -> Result<String, Refusal> {
    let slot = self.window.lock();
    let o = slot.as_ref().ok_or(Refusal::Closed)?;
    o.w.check().map(|()| o.w.code().to_owned())
  }

  fn try_code(&self, device: acpira_net::EndpointId, req: &pair::PairRequest, proven: bool) -> PairReply {
    self.settle(device, req, |w| w.try_code(proven))
  }
}

/// A QR code as rows of `1` (dark) and `0`; empty when the text does not fit one
pub fn qr_rows(text: &str) -> Vec<String> {
  let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else { return Vec::new() };
  let w = code.width();
  code.to_colors().chunks(w).map(|row| row.iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect()).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn tells_virtual_adapters_by_name() {
    let win = &["vethernet", "vmware", "virtualbox", "meta", "mihomo", "clash"];
    assert!(virtual_name("vEthernet (WSL (Hyper-V firewall))", win));
    assert!(virtual_name("Meta", win));
    assert!(virtual_name("VMware Network Adapter VMnet8", win));
    assert!(!virtual_name("WLAN 3", win));
    assert!(!virtual_name("Tailscale", win));
    assert!(!virtual_name("以太网 2", win));
  }

  #[test]
  fn the_pretty_host_name_reads_as_hostnamectl_writes_it() {
    assert_eq!(pretty_hostname("PRETTY_HOSTNAME=\"Spark's \\\"PC\\\"\"\nCHASSIS=desktop\n").as_deref(), Some("Spark's \"PC\""));
    assert_eq!(pretty_hostname("PRETTY_HOSTNAME=asgard\n").as_deref(), Some("asgard"));
    assert_eq!(pretty_hostname("PRETTY_HOSTNAME=\"\"\n"), None);
    assert_eq!(pretty_hostname("CHASSIS=laptop\n"), None);
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn gateway_persists_port_falls_back_when_busy_and_skips_test_binds() {
    // Test binds (`bind: Some`) never read or write `devices/gateway.port`
    let test_home = tempfile::tempdir().unwrap();
    let g_test = Gateway::start(Opts {
      home: test_home.path().to_path_buf(),
      engine: crate::engine::none(),
      relays: Some(Relays::Off),
      plugin_relays: vec![],
      bind: Some("127.0.0.1:0".parse().unwrap()),
      ssh: None,
      log: Arc::new(|_| {}),
    })
    .await
    .unwrap();
    assert!(!g_test.paths.port.exists());
    // Non-Custom relays still emit `Control::Addresses` once any non-local address is present
    assert_eq!(g_test.addresses(), None);
    g_test.endpoint().add_external_addr("192.168.50.10:42424".parse().unwrap()).await;
    // `add_external_addr` triggers an asynchronous actor refresh before `ep.addr()` reflects it
    let expected = Some(Control::Addresses { relay: None, relay_tokens: vec![], addrs: vec!["192.168.50.10:42424".into()] });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while g_test.addresses() != expected && tokio::time::Instant::now() < deadline {
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(g_test.addresses(), expected);
    g_test.stop().await;

    // Production binds (`bind: None`) save and reuse the bound UDP port across restarts
    let home = tempfile::tempdir().unwrap();
    let g1 = Gateway::start(Opts {
      home: home.path().to_path_buf(),
      engine: crate::engine::none(),
      relays: Some(Relays::Off),
      plugin_relays: vec![],
      bind: None,
      ssh: None,
      log: Arc::new(|_| {}),
    })
    .await
    .unwrap();
    let p1 = bound_v4_port(g1.endpoint(), g1.bypass.as_ref()).unwrap();
    assert_eq!(crate::store::load_port(&g1.paths.port), Some(p1));
    g1.stop().await;
    // `iroh::Endpoint` releases the OS UDP socket only once its last clone drops
    drop(g1);

    let g2 = Gateway::start(Opts {
      home: home.path().to_path_buf(),
      engine: crate::engine::none(),
      relays: Some(Relays::Off),
      plugin_relays: vec![],
      bind: None,
      ssh: None,
      log: Arc::new(|_| {}),
    })
    .await
    .unwrap();
    assert_eq!(bound_v4_port(g2.endpoint(), g2.bypass.as_ref()), Some(p1), "reuses saved UDP port across restart");

    // Another gateway whose saved port collides with `g2` falls back to a free port and updates its port file
    let home2 = tempfile::tempdir().unwrap();
    crate::store::save_port(&Paths::new(home2.path()).port, p1);
    let g3 = Gateway::start(Opts {
      home: home2.path().to_path_buf(),
      engine: crate::engine::none(),
      relays: Some(Relays::Off),
      plugin_relays: vec![],
      bind: None,
      ssh: None,
      log: Arc::new(|_| {}),
    })
    .await
    .unwrap();
    let p3 = bound_v4_port(g3.endpoint(), g3.bypass.as_ref()).unwrap();
    assert_ne!(p3, p1);
    assert_eq!(crate::store::load_port(&g3.paths.port), Some(p3));

    g3.stop().await;
    g2.stop().await;
  }
}
