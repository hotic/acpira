//! A link to a paired computer (acpira-net `link`, ALPN `acpira/link/1`): one envelope stream read by a task of its own,
//! one short stream per blob, tunnels to a project folder's machine (`tunnel.rs`), and the connection's path changes. The gateway admits the device by its key before reading
//! anything and greets it with `Welcome`; it tells why it closed a link in the QUIC close code (`link::close`), which
//! becomes the `LinkFailure` Swift shows.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use acpira_net::endpoint;
#[cfg(test)]
use acpira_net::endpoint::ALPN_LINK;
use acpira_net::frame::FrameKind;
use acpira_net::iroh::endpoint::{Connection, ConnectionError};
use acpira_net::link::{self, BlobRequest, Control, EnvelopeRx, EnvelopeTx, close};
use acpira_net::{Endpoint, EndpointAddr};
use acpira_shared::devices::PushTarget;
use tokio::sync::{Mutex, Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::tunnel::{self, Tunnel};
use crate::{DialStep, LinkFailure, LinkPath, Welcome, ms, on_runtime};

/// Frames read ahead of Swift. Bounded, so a reader that falls behind backs up into QUIC flow control and the gateway's
/// own limit drops the link (`Behind`), instead of this side buffering without end
const READ_AHEAD: usize = 256;
/// How long a closed envelope stream waits for the connection's close to say why
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// Hears a download's progress (`Link::fetch_blob_to`): the bytes on the device and the blob's size
#[uniffi::export(with_foreign)]
pub trait BlobProgress: Send + Sync {
  fn progress(&self, have: u64, total: u64);
}

/// How far a download moves between two progress calls into Swift, past the first and before the last
const PROGRESS_STEP: u64 = 256 << 10;

/// Where a device's notifications go (acpira-shared `devices::PushTarget`)
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PushRegistration {
  /// The APNs device token, hex
  pub token: String,
  /// The app's bundle id
  pub topic: String,
  /// The team the app is signed by
  pub team: String,
  /// A development build (APNs' sandbox)
  pub sandbox: bool,
}

/// What arrives on a link besides its end
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum LinkEvent {
  /// One sidecar envelope (JSON, no newline)
  Envelope { line: String },
  /// Where the computer can be reached now, to keep for the next dial
  Addresses {
    relay: Option<String>,
    addrs: Vec<String>,
    /// The computer's own relays that ask for a token: the whole set, replacing what the app kept
    #[uniffi(default = [])]
    relay_tokens: Vec<crate::RelayToken>,
  },
  /// The gateway did not pass a message on: only the computer itself may send `what`
  Denied { what: String },
}

#[derive(uniffi::Object)]
pub struct Link {
  conn: Connection,
  welcome: Welcome,
  tx: Arc<Mutex<EnvelopeTx>>,
  events: Mutex<mpsc::Receiver<LinkEvent>>,
  /// How the link ended, once it did: `None` is closed from this side
  end: Arc<OnceLock<Option<LinkFailure>>>,
  paths: Mutex<mpsc::UnboundedReceiver<LinkPath>>,
  path_now: Arc<parking_lot::Mutex<Option<LinkPath>>>,
  pings: Arc<parking_lot::Mutex<HashMap<u64, oneshot::Sender<()>>>>,
  ping_seq: AtomicU64,
  closed_here: Arc<AtomicBool>,
  tasks: Vec<JoinHandle<()>>,
  /// Capabilities from this gateway's Welcome. Older gateways can close the link on an unknown stream kind.
  features: Vec<String>,
  /// Tunnel streams this link may hold open, shared by its tunnels
  tunnel_slots: Arc<Semaphore>,
}

/// A dial that opened no link: the failure the screens act on, and how far it got (`DialReport`)
pub(crate) struct OpenFailure {
  pub failure: LinkFailure,
  pub step: DialStep,
  /// What the connection said, in its own words
  pub detail: String,
  /// The computer's Acpira and protocol versions, when its gateway greeted
  pub greeted: Option<(String, i64)>,
}

impl OpenFailure {
  fn at(step: DialStep, failure: LinkFailure, detail: impl Into<String>) -> Self {
    Self { failure, step, detail: detail.into(), greeted: None }
  }
}

/// Dials, opens the envelope stream and waits for the gateway's `Welcome`, all within `within`. Runs on the runtime
pub(crate) async fn open(ep: Endpoint, addr: EndpointAddr, protocol_version: i64, within: Duration) -> Result<Link, OpenFailure> {
  let deadline = tokio::time::Instant::now() + within;
  // Nothing at the addresses, no route to the relay, or no answer in time: the computer is not there for this device
  let (conn, early) = match tokio::time::timeout_at(deadline, link::dial_device(&ep, addr)).await {
    Ok(Ok(dial)) => dial,
    Ok(Err(e)) => return Err(OpenFailure::at(DialStep::Dial, LinkFailure::Offline, format!("{e:#}"))),
    Err(_) => return Err(OpenFailure::at(DialStep::Dial, LinkFailure::Offline, format!("no answer within {} s", within.as_secs()))),
  };
  let greeted = tokio::time::timeout_at(deadline, async {
    let (tx, mut rx) = match early {
      Some((tx, recv)) => (tx, EnvelopeRx::start(recv).await.ok()?),
      None => link::open_envelopes(&conn).await.ok()?,
    };
    loop {
      let (kind, body) = rx.next().await.ok()??;
      if kind == FrameKind::Control
        && let Ok(Control::Welcome { name, version, protocol, features }) = serde_json::from_slice(&body)
      {
        return Some((tx, rx, Welcome { name, version, protocol_version: protocol }, features));
      }
    }
  })
  .await;
  let (tx, rx, welcome, features) = match greeted {
    Ok(Some(g)) => g,
    // The gateway closes a device it does not admit right after the handshake: read why
    Ok(None) => {
      let why = ended(&conn).await;
      let said = conn.close_reason().map_or_else(|| "the stream ended before the greeting".to_owned(), |e| e.to_string());
      conn.close(0u32.into(), b"no welcome");
      return Err(OpenFailure::at(DialStep::Greeting, why.unwrap_or(LinkFailure::Offline), said));
    }
    Err(_) => {
      conn.close(0u32.into(), b"no welcome");
      return Err(OpenFailure::at(DialStep::Greeting, LinkFailure::Offline, format!("connected, no greeting within {} s", within.as_secs())));
    }
  };
  if welcome.protocol_version != protocol_version {
    conn.close(0u32.into(), b"incompatible");
    let side = if welcome.protocol_version > protocol_version { "update this app" } else { "update Acpira on the computer" };
    let message = format!("the computer speaks protocol {}, this app {protocol_version}: {side}", welcome.protocol_version);
    return Err(OpenFailure { failure: LinkFailure::Incompatible { message: message.clone() }, step: DialStep::Greeting, detail: message, greeted: Some((welcome.version, welcome.protocol_version)) });
  }
  Ok(Link::start(conn, tx, rx, welcome, features))
}

/// Why a link ended, from the connection's close: `None` when this side closed it
fn failure_of(e: &ConnectionError) -> Option<LinkFailure> {
  Some(match e {
    ConnectionError::LocallyClosed => return None,
    ConnectionError::ApplicationClosed(_) => match link::close_code(e) {
      // Unknown: the computer's list has no entry for this device, which is how a removal looks once it reconnects
      Some(close::UNKNOWN | close::REVOKED) => LinkFailure::Revoked,
      Some(close::BEHIND) => LinkFailure::Behind,
      Some(close::ENGINE) => LinkFailure::Engine { message: "the computer's engine stopped".into() },
      // Shutting down (remote access turned off), replaced, or no reason given
      _ => LinkFailure::Offline,
    },
    ConnectionError::TimedOut | ConnectionError::Reset => LinkFailure::Offline,
    ConnectionError::VersionMismatch => LinkFailure::Incompatible { message: "update Acpira on both sides".into() },
    other => LinkFailure::Other { message: other.to_string() },
  })
}

/// Called once the envelope stream ended: the close usually lands right after the stream's end
async fn ended(conn: &Connection) -> Option<LinkFailure> {
  match tokio::time::timeout(CLOSE_GRACE, conn.closed()).await {
    Ok(e) => failure_of(&e),
    Err(_) => Some(LinkFailure::Other { message: "the computer ended the stream".into() }),
  }
}

impl Link {
  /// Starts the reader and the path watcher. Runs on the runtime (both spawn)
  fn start(conn: Connection, tx: EnvelopeTx, rx: EnvelopeRx, welcome: Welcome, features: Vec<String>) -> Link {
    let tx = Arc::new(Mutex::new(tx));
    let (events_tx, events) = mpsc::channel(READ_AHEAD);
    let (paths_tx, paths) = mpsc::unbounded_channel();
    let path_now = Arc::new(parking_lot::Mutex::new(None));
    let watcher = {
      let now = path_now.clone();
      endpoint::on_path_change(&conn, move |k| {
        let k = LinkPath::from(k);
        *now.lock() = Some(k);
        let _ = paths_tx.send(k);
      })
    };
    let pings: Arc<parking_lot::Mutex<HashMap<u64, oneshot::Sender<()>>>> = Default::default();
    let end = Arc::new(OnceLock::new());
    let closed_here = Arc::new(AtomicBool::new(false));
    let reader = Reader { conn: conn.clone(), tx: tx.clone(), events: events_tx, pings: pings.clone(), end: end.clone(), closed_here: closed_here.clone() };
    let reader = tokio::spawn(reader.run(watcher, rx));
    Link {
      conn,
      welcome,
      tx,
      events: Mutex::new(events),
      end,
      paths: Mutex::new(paths),
      path_now,
      pings,
      ping_seq: AtomicU64::new(1),
      closed_here,
      tasks: vec![reader],
      features,
      tunnel_slots: Arc::new(Semaphore::new(acpira_net::tunnel::MAX_STREAMS)),
    }
  }

  /// Compatibility with gateways that only understand in-band Ping/Pong.
  async fn envelope_ping(&self, within: Duration) -> bool {
    let n = self.ping_seq.fetch_add(1, Ordering::Relaxed);
    let (answered, answer) = oneshot::channel();
    self.pings.lock().insert(n, answered);
    // Guard both the caller's future (immediate cleanup on cancel) and the spawned task (cleanup on completion/unwind)
    let _outer_guard = PingGuard { pings: self.pings.clone(), n };
    let inner_guard = PingGuard { pings: self.pings.clone(), n };
    let tx = self.tx.clone();
    let conn = self.conn.clone();
    let result = on_runtime(async move {
      let _guard = inner_guard;
      let deadline = tokio::time::Instant::now() + within;
      let mut guard = tokio::time::timeout_at(deadline, tx.lock()).await.ok()?;
      match tokio::time::timeout_at(deadline, guard.send(FrameKind::Control, &link::control(&Control::Ping { n }))).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => return None,
        Err(_) => {
          // Cancelling FrameWriter::send mid-frame can desync the deflate codec; close while holding `tx` so nothing writes after it
          conn.close(0u32.into(), b"ping write timeout");
          return None;
        }
      }
      drop(guard);
      tokio::time::timeout_at(deadline, answer).await.ok()?.ok()
    })
    .await;
    matches!(result, Ok(Some(())))
  }

  fn supports(&self, feature: &str) -> bool {
    self.features.iter().any(|f| f == feature)
  }

  /// The failure a write or a probe reports: how the link ended if it did, else what the connection says
  fn failure_now(&self, fallback: &str) -> LinkFailure {
    match self.end.get() {
      Some(Some(f)) => f.clone(),
      Some(None) => LinkFailure::Other { message: "the link is closed".into() },
      None => self.conn.close_reason().and_then(|e| failure_of(&e)).unwrap_or_else(|| LinkFailure::Other { message: fallback.into() }),
    }
  }
}

impl Drop for Link {
  fn drop(&mut self) {
    self.closed_here.store(true, Ordering::Relaxed);
    self.conn.close(0u32.into(), b"bye");
    for t in &self.tasks {
      t.abort();
    }
  }
}

/// Removes a pending ping entry on drop so timeouts, errors, and caller cancellation never leak `Link::pings`
struct PingGuard {
  pings: Arc<parking_lot::Mutex<HashMap<u64, oneshot::Sender<()>>>>,
  n: u64,
}

impl Drop for PingGuard {
  fn drop(&mut self) {
    self.pings.lock().remove(&self.n);
  }
}

#[uniffi::export]
impl Link {
  pub fn welcome(&self) -> Welcome {
    self.welcome.clone()
  }

  /// Whether the computer can update a Live Activity this device starts (`set_live`): its gateway holds an APNs key.
  /// Without one the device starts none, since nothing would change or end it once the app is suspended
  pub fn live_updates(&self) -> bool {
    self.supports(link::FEATURE_LIVE)
  }

  /// Sends envelopes: one JSON line, or several separated by newlines (each goes as its own frame)
  pub async fn send(&self, line: String) -> Result<(), LinkFailure> {
    let tx = self.tx.clone();
    let sent = on_runtime(async move {
      let mut tx = tx.lock().await;
      for l in line.split('\n').map(str::trim).filter(|l| !l.is_empty()) {
        tx.send(FrameKind::Envelope, l.as_bytes()).await?;
      }
      std::io::Result::Ok(())
    })
    .await;
    match sent {
      Ok(Ok(())) => Ok(()),
      _ => Err(self.failure_now("the write failed")),
    }
  }

  /// The next envelope or link message; `None` once the link was closed from this side, the failure once it ended
  /// otherwise (and on every call after)
  pub async fn recv(&self) -> Result<Option<LinkEvent>, LinkFailure> {
    let next = self.events.lock().await.recv().await;
    match next {
      Some(e) => Ok(Some(e)),
      None => match self.end.get() {
        Some(Some(f)) => Err(f.clone()),
        _ => Ok(None),
      },
    }
  }

  /// One blob of a session (an image its transcript shows), within the deadline
  pub async fn fetch_blob(&self, session_id: String, name: String, within_ms: u64) -> Result<Vec<u8>, LinkFailure> {
    let conn = self.conn.clone();
    let req = BlobRequest { session_id, name, offset: None };
    let got = on_runtime(async move { link::fetch_blob(&conn, &req, ms(within_ms)).await }).await.map_err(|message| LinkFailure::Other { message })?;
    got.map_err(|e| match self.end.get() {
      Some(Some(f)) => f.clone(),
      _ => LinkFailure::Other { message: format!("{e:#}") },
    })
  }

  /// One blob of a session downloaded into the file at `path` (a video, a file opened from the phone), resuming after
  /// what the file already holds; answers the blob's size. Ends only after `idle_ms` without a byte, never on the
  /// whole file's time, and leaves the partial file for the next call
  pub async fn fetch_blob_to(&self, session_id: String, name: String, path: String, idle_ms: u64, progress: Arc<dyn BlobProgress>) -> Result<u64, LinkFailure> {
    let conn = self.conn.clone();
    let got = on_runtime(async move {
      let mut told = None::<u64>;
      link::fetch_blob_to(&conn, &session_id, &name, std::path::Path::new(&path), ms(idle_ms), |have, total| {
        if told.is_none_or(|t| have >= t + PROGRESS_STEP || have == total) {
          told = Some(have);
          progress.progress(have, total);
        }
      })
      .await
    })
    .await
    .map_err(|message| LinkFailure::Other { message })?;
    got.map_err(|e| match self.end.get() {
      Some(Some(f)) => f.clone(),
      _ => LinkFailure::Other { message: format!("{e:#}") },
    })
  }

  /// Round trip to the gateway in milliseconds. The deadline includes waiting for stream credit. Never retry an
  /// unanswered probe on the envelope stream: that would wait behind the very data the probe should bypass.
  pub async fn ping(&self, within_ms: u64) -> Result<u64, LinkFailure> {
    let within = ms(within_ms);
    let started = Instant::now();
    let answered = if self.supports(link::FEATURE_PROBE) {
      let conn = self.conn.clone();
      let result = on_runtime(async move { tokio::time::timeout(within, link::probe(&conn)).await }).await;
      matches!(result, Ok(Ok(Ok(()))))
    } else {
      self.envelope_ping(within).await
    };
    if answered {
      Ok(started.elapsed().as_millis() as u64)
    } else {
      Err(self.end.get().cloned().flatten().unwrap_or(LinkFailure::Offline))
    }
  }

  /// Where this device's notifications go (an APNs registration), or `None` to stop them. The gateway keeps it until
  /// it changes or the device is removed, so sending it on every connect is enough
  pub async fn set_push(&self, target: Option<PushRegistration>) -> Result<(), LinkFailure> {
    let target = target.map(|t| PushTarget { token: t.token, topic: t.topic, team: t.team, sandbox: t.sandbox });
    let tx = self.tx.clone();
    let sent = on_runtime(async move { tx.lock().await.send(FrameKind::Control, &link::control(&Control::Push { target })).await }).await;
    match sent {
      Ok(Ok(())) => Ok(()),
      _ => Err(self.failure_now("the write failed")),
    }
  }

  /// The Live Activity this device shows for `session`: where its updates go (`target.token` is the activity's own
  /// ActivityKit token), or `None` once the device ended it. The gateway forgets it when the turn ends
  pub async fn set_live(&self, session: String, target: Option<PushRegistration>) -> Result<(), LinkFailure> {
    let target = target.map(|t| PushTarget { token: t.token, topic: t.topic, team: t.team, sandbox: t.sandbox });
    let tx = self.tx.clone();
    let sent = on_runtime(async move { tx.lock().await.send(FrameKind::Control, &link::control(&Control::Live { session, target })).await }).await;
    match sent {
      Ok(Ok(())) => Ok(()),
      _ => Err(self.failure_now("the write failed")),
    }
  }

  /// A tunnel to the machine `folder` lives on (a local path on the computer, or `ssh://<alias>/<path>`), for a webview
  /// to show a dev server there through its SOCKS proxy or a forward. The computer checks first that it can reach that
  /// machine: an SSH host it is not connected to fails here with its words. A computer whose Acpira predates tunnels
  /// fails as `Incompatible`, without asking it anything (it would drop the whole link on the unknown stream)
  pub async fn open_tunnel(&self, folder: String) -> Result<Arc<Tunnel>, LinkFailure> {
    if !self.supports(acpira_net::tunnel::FEATURE) {
      return Err(LinkFailure::Incompatible { message: "the computer's Acpira cannot open its pages here: update Acpira on the computer".into() });
    }
    let (conn, slots) = (self.conn.clone(), self.tunnel_slots.clone());
    let opened = on_runtime(tunnel::open(conn, folder, slots)).await.map_err(|message| LinkFailure::Other { message })?;
    match opened {
      Ok(t) => Ok(Arc::new(t)),
      Err(tunnel::OpenFailure::Refused(message)) => Err(LinkFailure::Other { message }),
      Err(tunnel::OpenFailure::Link(message)) => Err(match self.end.get() {
        Some(Some(f)) => f.clone(),
        _ => LinkFailure::Other { message },
      }),
    }
  }

  /// The path the link travels on now (none selected yet: `None`)
  pub fn path(&self) -> Option<LinkPath> {
    *self.path_now.lock()
  }

  /// The next change of path; `None` once the link ended
  pub async fn next_path(&self) -> Option<LinkPath> {
    self.paths.lock().await.recv().await
  }

  /// Ends the link; `recv` then returns `None`
  pub fn close(&self) {
    self.closed_here.store(true, Ordering::Relaxed);
    self.conn.close(0u32.into(), b"bye");
  }
}

struct Reader {
  conn: Connection,
  tx: Arc<Mutex<EnvelopeTx>>,
  events: mpsc::Sender<LinkEvent>,
  pings: Arc<parking_lot::Mutex<HashMap<u64, oneshot::Sender<()>>>>,
  end: Arc<OnceLock<Option<LinkFailure>>>,
  closed_here: Arc<AtomicBool>,
}

impl Reader {
  async fn run(self, watcher: JoinHandle<()>, mut rx: EnvelopeRx) {
    while let Ok(Some((kind, body))) = rx.next().await {
      let event = match kind {
        FrameKind::Envelope => match String::from_utf8(body) {
          Ok(line) => LinkEvent::Envelope { line },
          Err(_) => continue,
        },
        FrameKind::Control => match serde_json::from_slice::<Control>(&body) {
          Ok(Control::Pong { n }) => {
            if let Some(t) = self.pings.lock().remove(&n) {
              let _ = t.send(());
            }
            continue;
          }
          Ok(Control::Ping { n }) => {
            // Answered off the read loop, which a long write holding the stream must not stall
            let tx = self.tx.clone();
            tokio::spawn(async move {
              let _ = tx.lock().await.send(FrameKind::Control, &link::control(&Control::Pong { n })).await;
            });
            continue;
          }
          Ok(Control::Addresses { relay, relay_tokens, addrs }) => LinkEvent::Addresses { relay, addrs, relay_tokens: crate::tokens(relay_tokens) },
          Ok(Control::Denied { what }) => LinkEvent::Denied { what },
          // A second welcome, a device's own message echoed, or one a newer gateway sends that this build does not know
          Ok(Control::Welcome { .. } | Control::Push { .. } | Control::Live { .. }) | Err(_) => continue,
        },
      };
      // The Link was dropped
      if self.events.send(event).await.is_err() {
        break;
      }
    }
    let outcome = if self.closed_here.load(Ordering::Relaxed) { None } else { ended(&self.conn).await };
    if outcome.is_some() {
      // The gateway ended the stream but may keep the connection: nothing more comes on it
      self.conn.close(0u32.into(), b"ended");
    }
    let _ = self.end.set(outcome);
    watcher.abort();
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_net::SecretKey;
  use acpira_net::endpoint::{Options, Relays};

  #[tokio::test(flavor = "multi_thread")]
  async fn open_enforces_a_single_overall_deadline_across_dial_and_greeting() {
    let silent = endpoint::bind(Options {
      secret: SecretKey::generate(),
      relays: Relays::Off,
      alpns: vec![ALPN_LINK.to_vec()],
      bind: Some("127.0.0.1:0".parse().unwrap()),
      port: None,
      bypass: None,
    })
    .await
    .unwrap();
    let server = {
      let silent = silent.clone();
      tokio::spawn(async move {
        if let Some(incoming) = silent.accept().await
          && let Ok(conn) = incoming.await
          && let Ok((_send, _recv)) = conn.accept_bi().await
        {
          conn.closed().await;
        }
      })
    };

    let client = endpoint::bind(Options {
      secret: SecretKey::generate(),
      relays: Relays::Off,
      alpns: vec![],
      bind: Some("127.0.0.1:0".parse().unwrap()),
      port: None,
      bypass: None,
    })
    .await
    .unwrap();
    let addr = EndpointAddr::from_parts(silent.id(), silent.bound_sockets().into_iter().map(acpira_net::iroh::TransportAddr::Ip));

    let t = Instant::now();
    let err = match open(client.clone(), addr, 1, Duration::from_millis(600)).await {
      Err(f) => f,
      Ok(_) => panic!("silent peer must not greet"),
    };
    let elapsed = t.elapsed();
    assert_eq!(err.step, DialStep::Greeting);
    assert_eq!(err.failure, LinkFailure::Offline);
    assert!(elapsed < Duration::from_millis(1_100), "single deadline held: {elapsed:?}");

    server.abort();
    client.close().await;
    silent.close().await;
  }

  /// Opens a loopback `Link` on the library runtime against a peer that greets and then ignores pings
  async fn open_silent_pong_link() -> (Link, JoinHandle<()>, Endpoint, Endpoint) {
    on_runtime(async move {
      let peer = endpoint::bind(Options {
        secret: SecretKey::generate(),
        relays: Relays::Off,
        alpns: vec![ALPN_LINK.to_vec()],
        bind: Some("127.0.0.1:0".parse().unwrap()),
        port: None,
        bypass: None,
      })
      .await
      .unwrap();
      let server = {
        let peer = peer.clone();
        tokio::spawn(async move {
          if let Some(incoming) = peer.accept().await
            && let Ok(conn) = incoming.await
            && let Ok(link::Incoming::Envelopes(mut tx, mut rx)) = link::accept(&conn).await
          {
            let welcome = Control::Welcome { name: "test".into(), version: "0".into(), protocol: 1, features: vec![] };
            let _ = tx.send(FrameKind::Control, &link::control(&welcome)).await;
            while let Ok(Some(_)) = rx.next().await {}
            conn.closed().await;
          }
        })
      };
      let client = endpoint::bind(Options {
        secret: SecretKey::generate(),
        relays: Relays::Off,
        alpns: vec![],
        bind: Some("127.0.0.1:0".parse().unwrap()),
        port: None,
        bypass: None,
      })
      .await
      .unwrap();
      let addr = EndpointAddr::from_parts(peer.id(), peer.bound_sockets().into_iter().map(acpira_net::iroh::TransportAddr::Ip));
      let link = open(client.clone(), addr, 1, Duration::from_secs(5)).await.ok().unwrap();
      (link, server, client, peer)
    })
    .await
    .unwrap()
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn ping_enforces_deadline_while_tx_is_locked() {
    let (link, server, client, peer) = open_silent_pong_link().await;
    let held = link.tx.lock().await;
    let t = Instant::now();
    let res = link.ping(200).await;
    let elapsed = t.elapsed();
    assert_eq!(res, Err(LinkFailure::Offline));
    assert!(elapsed < Duration::from_millis(700), "ping must fail within deadline while tx is held: {elapsed:?}");
    assert!(link.pings.lock().is_empty(), "timed-out ping must remove its entry from pings");
    drop(held);

    link.close();
    server.abort();
    let _ = on_runtime(async move {
      client.close().await;
      peer.close().await;
    })
    .await;
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn dropping_pending_ping_cleans_up_pings_immediately() {
    let (link, server, client, peer) = open_silent_pong_link().await;
    {
      let mut fut = Box::pin(link.ping(5_000));
      tokio::select! {
        res = &mut fut => panic!("ping without pong unexpectedly resolved: {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(50)) => {}
      }
      assert_eq!(link.pings.lock().len(), 1, "pending ping must be registered before drop");
    }
    assert!(link.pings.lock().is_empty(), "dropping a pending ping future must immediately remove its pings entry");

    link.close();
    server.abort();
    let _ = on_runtime(async move {
      client.close().await;
      peer.close().await;
    })
    .await;
  }
}
