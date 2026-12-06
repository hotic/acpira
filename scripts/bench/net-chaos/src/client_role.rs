//! Real `acpira-mobile` client running inside the `acpira_chaos_client` network namespace.
//! Drives `Node` and `Link` with exact timing instrumentation and configurable recovery policies.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acpira_mobile::{DeviceType, Link, LinkEvent, Node, RelayChoice, generate_key, protocol_version, start_node};
use anyhow::Result;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::protocol::{
  ClientCmd, ClientReply, PathLabel, PathTransition, PingSample, PolicyConfig, ReconnectOutcome, StoredAddr, StoredRelayToken, StormReport, WakeOutcome,
};

type SharedPathLog = Arc<Mutex<Option<(Instant, Vec<PathTransition>)>>>;
type SharedInFlight = Arc<Mutex<Option<(u64, Instant, Option<PathLabel>)>>>;

struct ActiveLink {
  link: Arc<Link>,
  ended: Arc<AtomicBool>,
  current_path: Arc<Mutex<Option<PathLabel>>>,
  path_log: SharedPathLog,
  tasks: Vec<JoinHandle<()>>,
}

impl ActiveLink {
  fn spawn(link: Arc<Link>, shared_addr: Arc<Mutex<Option<StoredAddr>>>, shared_last_path: Arc<Mutex<Option<PathLabel>>>) -> Self {
    let ended = Arc::new(AtomicBool::new(false));
    let initial_path = link.path().map(PathLabel::from);
    let current_path = Arc::new(Mutex::new(initial_path));
    if let Some(p) = initial_path
      && let Ok(mut lp) = shared_last_path.lock()
    {
      *lp = Some(p);
    }
    let path_log: SharedPathLog = Arc::new(Mutex::new(None));

    // Pump incoming events so address updates persist and flow control never stalls.
    let recv_task = {
      let link = link.clone();
      let ended = ended.clone();
      let shared_addr = shared_addr.clone();
      tokio::spawn(async move {
        loop {
          match link.recv().await {
            Ok(Some(LinkEvent::Addresses { relay, addrs, relay_tokens })) => {
              if let Ok(mut slot) = shared_addr.lock()
                && let Some(stored) = slot.as_mut()
              {
                if let Some(r) = relay {
                  stored.relay = Some(r);
                }
                if !addrs.is_empty() {
                  stored.addrs = addrs;
                }
                stored.relay_tokens = relay_tokens
                  .into_iter()
                  .map(|t| StoredRelayToken { url: t.url, token: t.token })
                  .collect();
              }
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => {
              ended.store(true, Ordering::Relaxed);
              break;
            }
          }
        }
      })
    };

    // Watch path transitions continuously for S3/S4/S5 reporting.
    let path_task = {
      let link = link.clone();
      let current_path = current_path.clone();
      let path_log = path_log.clone();
      let shared_last_path = shared_last_path.clone();
      tokio::spawn(async move {
        while let Some(next) = link.next_path().await {
          let label = PathLabel::from(next);
          if let Ok(mut cp) = current_path.lock() {
            *cp = Some(label);
          }
          if let Ok(mut lp) = shared_last_path.lock() {
            *lp = Some(label);
          }
          if let Ok(mut log) = path_log.lock()
            && let Some((origin, events)) = log.as_mut()
          {
            let at_ms = origin.elapsed().as_millis() as u64;
            let changed = events.last().is_none_or(|prev| prev.path != label);
            if changed {
              events.push(PathTransition { at_ms, path: label });
            }
          }
        }
      })
    };

    Self { link, ended, current_path, path_log, tasks: vec![recv_task, path_task] }
  }

  fn path(&self) -> Option<PathLabel> {
    self.current_path.lock().ok().and_then(|g| *g).or_else(|| self.link.path().map(PathLabel::from))
  }

  fn close_and_abort(&self) {
    self.link.close();
    for t in &self.tasks {
      t.abort();
    }
  }
}

struct StormHandle {
  started: Instant,
  stop_tx: oneshot::Sender<()>,
  task: JoinHandle<Vec<PingSample>>,
  in_flight_start: SharedInFlight,
}

struct ClientState {
  key: Vec<u8>,
  relay_url: Option<String>,
  node: Option<Arc<Node>>,
  active: Option<ActiveLink>,
  stored_addr: Arc<Mutex<Option<StoredAddr>>>,
  last_path: Arc<Mutex<Option<PathLabel>>>,
  storm: Option<StormHandle>,
}

impl ClientState {
  fn new() -> Self {
    Self {
      key: generate_key(),
      relay_url: None,
      node: None,
      active: None,
      stored_addr: Arc::new(Mutex::new(None)),
      last_path: Arc::new(Mutex::new(None)),
      storm: None,
    }
  }

  fn relay_choice(url: &str) -> RelayChoice {
    RelayChoice::Custom { urls: vec![url.to_owned()], token: None }
  }

  fn get_stored_addr(&self) -> Option<StoredAddr> {
    self.stored_addr.lock().ok().and_then(|g| g.clone())
  }

  fn set_stored_addr(&self, addr: StoredAddr) {
    if let Ok(mut g) = self.stored_addr.lock() {
      *g = Some(addr);
    }
  }

  fn get_last_path(&self) -> Option<PathLabel> {
    self.last_path.lock().ok().and_then(|g| *g)
  }

  fn set_last_path(&self, path: Option<PathLabel>) {
    if let Ok(mut g) = self.last_path.lock() {
      *g = path;
    }
  }

  fn hello_json() -> String {
    json!({
      "type": "hello",
      "protocolVersion": protocol_version(),
      "requestId": "chaos-h1",
      "client": { "name": "chaos-phone", "version": "1.0", "capabilities": ["toast"] },
      "env": { "hostLanguage": "en" },
      "settings": {},
    })
    .to_string()
  }

  async fn start_fresh_node(&mut self, relay_url: String) -> Result<(Arc<Node>, u64)> {
    let t0 = Instant::now();
    let node = start_node(self.key.clone(), Self::relay_choice(&relay_url))
      .await
      .map_err(|e| anyhow::anyhow!("start_node: {e:?}"))?;
    self.relay_url = Some(relay_url);
    self.node = Some(node.clone());
    Ok((node, t0.elapsed().as_millis() as u64))
  }

  async fn wait_for_relay_connected(node: &Node, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
      if node.relay_connected() {
        return true;
      }
      tokio::time::sleep(Duration::from_millis(25)).await;
    }
    node.relay_connected()
  }

  async fn connect_and_hello(node: &Node, addr: &StoredAddr, within_ms: u64) -> std::result::Result<Arc<Link>, String> {
    let link = node
      .connect(addr.to_computer_addr(), protocol_version(), within_ms.max(1))
      .await
      .map_err(|e| format!("{e:?}"))?;
    let _ = link.send(Self::hello_json()).await;
    Ok(link)
  }

  fn install_link(&mut self, link: Arc<Link>) -> Option<PathLabel> {
    if let Some(old) = self.active.take() {
      old.close_and_abort();
    }
    let active = ActiveLink::spawn(link, self.stored_addr.clone(), self.last_path.clone());
    let path = active.path();
    self.active = Some(active);
    path
  }

  /// Close existing node according to `await_close` and return the time spent blocking on `close()`.
  async fn close_node(&mut self, await_close: bool) -> u64 {
    if let Some(old) = self.active.take() {
      old.close_and_abort();
    }
    let Some(old_node) = self.node.take() else {
      return 0;
    };
    if await_close {
      let t0 = Instant::now();
      old_node.close().await;
      t0.elapsed().as_millis() as u64
    } else {
      tokio::spawn(async move {
        old_node.close().await;
      });
      0
    }
  }

  /// Execute foreground wake or network switch recovery using the exact configured policy.
  async fn run_recovery(&mut self, policy: PolicyConfig, deadline_ms: u64, clear_lan_hint: bool) -> WakeOutcome {
    let t0 = Instant::now();
    let deadline = t0 + Duration::from_millis(deadline_ms);
    let mut probe_ms = None;
    let mut close_ms = None;
    let mut dial_ms = None;
    let mut node_rebuilt = false;
    let mut probe_timed_out = false;
    let mut last_err: Option<String> = None;

    if clear_lan_hint && self.get_last_path() == Some(PathLabel::Lan) {
      self.set_last_path(None);
    }

    // Step 1: Notify iroh of potential network change and probe the existing link.
    if let Some(node) = self.node.clone() {
      node.network_changed();
      if let Some(active) = &self.active {
        let link = active.link.clone();
        let rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
        let configured_probe = if clear_lan_hint { policy.net_probe_ms } else { policy.fg_probe_ms };
        let p_timeout = configured_probe.min(rem.max(1));
        let probe_start = Instant::now();

        if let Some(race_delay_ms) = policy.race_fresh_node_ms {
          // Optional A/B policy: probe live link, and if silent past `race_delay_ms`,
          // start a fresh Node + dial in parallel and take whichever produces a Pong first.
          if let Some(outcome) = self.race_probe_and_fresh(&link, p_timeout, race_delay_ms, &policy, t0, deadline).await {
            return outcome;
          }
          probe_ms = Some(probe_start.elapsed().as_millis() as u64);
          probe_timed_out = true;
        } else {
          match link.ping(p_timeout).await {
            Ok(rtt) => {
              let p_elapsed = probe_start.elapsed().as_millis() as u64;
              return WakeOutcome {
                ok: true,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                how_recovered: "same_link".to_owned(),
                probe_ms: Some(p_elapsed),
                close_ms: None,
                dial_ms: None,
                pong_rtt_ms: Some(rtt),
                final_path: active.path(),
                node_rebuilt: false,
                probe_timed_out: false,
                error: None,
              };
            }
            Err(e) => {
              let p_elapsed = probe_start.elapsed().as_millis() as u64;
              probe_ms = Some(p_elapsed);
              probe_timed_out = p_elapsed + 100 >= p_timeout;
              last_err = Some(format!("probe: {e:?}"));
            }
          }
        }
        // Probe failed: close the dead link before redialing (matches `c.fail(.offline)`).
        if let Some(old) = self.active.take() {
          old.close_and_abort();
        }
      }
    }

    let Some(addr) = self.get_stored_addr() else {
      return WakeOutcome {
        ok: false,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        how_recovered: "failed".to_owned(),
        probe_ms,
        close_ms,
        dial_ms,
        pong_rtt_ms: None,
        final_path: None,
        node_rebuilt,
        probe_timed_out,
        error: Some("no stored computer address".to_owned()),
      };
    };

    // Quick redial backoff (`QUICK_REDIALS_MS[0] = 300ms` in current PairingModel).
    if policy.redial_delay_ms > 0 {
      let rem = deadline.saturating_duration_since(Instant::now());
      if !rem.is_zero() {
        tokio::time::sleep(Duration::from_millis(policy.redial_delay_ms).min(rem)).await;
      }
    }

    // Step 2 (current policy): try redialing on the existing Node before rebuilding it.
    if !policy.rebuild_on_probe_fail
      && let Some(node) = self.node.clone()
    {
      let rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
      if rem > 100 {
        let within = if self.get_last_path() == Some(PathLabel::Lan) {
          policy.lan_dial_ms
        } else {
          policy.relay_dial_ms
        };
        let d_timeout = within.min(rem);
        let d_start = Instant::now();
        match Self::connect_and_hello(&node, &addr, d_timeout).await {
          Ok(new_link) => {
            let d_elapsed = d_start.elapsed().as_millis() as u64;
            dial_ms = Some(d_elapsed);
            let ping_rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            match new_link.ping(5_000u64.min(ping_rem.max(1))).await {
              Ok(rtt) => {
                let final_path = self.install_link(new_link);
                return WakeOutcome {
                  ok: true,
                  elapsed_ms: t0.elapsed().as_millis() as u64,
                  how_recovered: "redial_same_node".to_owned(),
                  probe_ms,
                  close_ms,
                  dial_ms,
                  pong_rtt_ms: Some(rtt),
                  final_path,
                  node_rebuilt: false,
                  probe_timed_out,
                  error: None,
                };
              }
              Err(e) => {
                new_link.close();
                last_err = Some(format!("post-redial ping: {e:?}"));
              }
            }
          }
          Err(e) => {
            dial_ms = Some(d_start.elapsed().as_millis() as u64);
            if within < policy.relay_dial_ms {
              self.set_last_path(None);
            }
            last_err = Some(format!("redial_same_node: {e}"));
          }
        }
      }
    }

    // Step 3: Rebuild the Node (close old endpoint according to `policy.await_close`, bind fresh sockets, dial).
    let rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
    if rem <= 100 {
      return WakeOutcome {
        ok: false,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        how_recovered: "hung".to_owned(),
        probe_ms,
        close_ms,
        dial_ms,
        pong_rtt_ms: None,
        final_path: None,
        node_rebuilt,
        probe_timed_out,
        error: Some(last_err.unwrap_or_else(|| "deadline exceeded before node rebuild".to_owned())),
      };
    }

    let Some(relay_url) = self.relay_url.clone() else {
      return WakeOutcome {
        ok: false,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        how_recovered: "failed".to_owned(),
        probe_ms,
        close_ms,
        dial_ms,
        pong_rtt_ms: None,
        final_path: None,
        node_rebuilt,
        probe_timed_out,
        error: Some("no relay_url configured".to_owned()),
      };
    };

    let c_ms = self.close_node(policy.await_close).await;
    close_ms = Some(c_ms);
    node_rebuilt = true;

    let new_node = match self.start_fresh_node(relay_url).await {
      Ok((n, _)) => n,
      Err(e) => {
        return WakeOutcome {
          ok: false,
          elapsed_ms: t0.elapsed().as_millis() as u64,
          how_recovered: "failed".to_owned(),
          probe_ms,
          close_ms,
          dial_ms,
          pong_rtt_ms: None,
          final_path: None,
          node_rebuilt,
          probe_timed_out,
          error: Some(format!("rebuild start_node: {e:#}")),
        };
      }
    };

    let rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
    if rem <= 50 {
      return WakeOutcome {
        ok: false,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        how_recovered: "hung".to_owned(),
        probe_ms,
        close_ms,
        dial_ms,
        pong_rtt_ms: None,
        final_path: None,
        node_rebuilt,
        probe_timed_out,
        error: Some(last_err.unwrap_or_else(|| "deadline exceeded after node rebuild".to_owned())),
      };
    }

    let d_start = Instant::now();
    let d_timeout = policy.relay_dial_ms.min(rem);
    match Self::connect_and_hello(&new_node, &addr, d_timeout).await {
      Ok(new_link) => {
        dial_ms = Some(d_start.elapsed().as_millis() as u64);
        let ping_rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
        match new_link.ping(5_000u64.min(ping_rem.max(1))).await {
          Ok(rtt) => {
            let final_path = self.install_link(new_link);
            WakeOutcome {
              ok: true,
              elapsed_ms: t0.elapsed().as_millis() as u64,
              how_recovered: "rebuilt_node".to_owned(),
              probe_ms,
              close_ms,
              dial_ms,
              pong_rtt_ms: Some(rtt),
              final_path,
              node_rebuilt,
              probe_timed_out,
              error: None,
            }
          }
          Err(e) => {
            new_link.close();
            WakeOutcome {
              ok: false,
              elapsed_ms: t0.elapsed().as_millis() as u64,
              how_recovered: "hung".to_owned(),
              probe_ms,
              close_ms,
              dial_ms,
              pong_rtt_ms: None,
              final_path: None,
              node_rebuilt,
              probe_timed_out,
              error: Some(format!("rebuilt ping failed: {e:?}")),
            }
          }
        }
      }
      Err(e) => {
        dial_ms = Some(d_start.elapsed().as_millis() as u64);
        WakeOutcome {
          ok: false,
          elapsed_ms: t0.elapsed().as_millis() as u64,
          how_recovered: "hung".to_owned(),
          probe_ms,
          close_ms,
          dial_ms,
          pong_rtt_ms: None,
          final_path: None,
          node_rebuilt,
          probe_timed_out,
          error: Some(format!("rebuilt dial failed: {e}")),
        }
      }
    }
  }

  /// Parallel race between probing the existing link and starting a fresh Node after `race_delay_ms`.
  async fn race_probe_and_fresh(
    &mut self,
    link: &Arc<Link>,
    probe_timeout_ms: u64,
    race_delay_ms: u64,
    policy: &PolicyConfig,
    t0: Instant,
    deadline: Instant,
  ) -> Option<WakeOutcome> {
    let probe_start = Instant::now();
    let probe_link = link.clone();
    let mut probe_fut = Box::pin(async move { probe_link.ping(probe_timeout_ms).await });

    tokio::select! {
      res = &mut probe_fut => {
        if let Ok(rtt) = res {
          return Some(WakeOutcome {
            ok: true,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            how_recovered: "same_link".to_owned(),
            probe_ms: Some(probe_start.elapsed().as_millis() as u64),
            close_ms: None,
            dial_ms: None,
            pong_rtt_ms: Some(rtt),
            final_path: self.active.as_ref().and_then(ActiveLink::path),
            node_rebuilt: false,
            probe_timed_out: false,
            error: None,
          });
        }
        return None;
      }
      () = tokio::time::sleep(Duration::from_millis(race_delay_ms)) => {}
    }

    let relay_url = self.relay_url.clone()?;
    let addr = self.get_stored_addr()?;
    let key = self.key.clone();
    let dial_cap = policy.relay_dial_ms;

    let mut fresh_fut = Box::pin(async move {
      let n = start_node(key, Self::relay_choice(&relay_url)).await.ok()?;
      let rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
      let d_start = Instant::now();
      let l = Self::connect_and_hello(&n, &addr, dial_cap.min(rem.max(1))).await.ok()?;
      let d_ms = d_start.elapsed().as_millis() as u64;
      let ping_rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
      let rtt = l.ping(5_000u64.min(ping_rem.max(1))).await.ok()?;
      Some((n, l, d_ms, rtt))
    });

    tokio::select! {
      res = &mut probe_fut => {
        if let Ok(rtt) = res {
          return Some(WakeOutcome {
            ok: true,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            how_recovered: "same_link".to_owned(),
            probe_ms: Some(probe_start.elapsed().as_millis() as u64),
            close_ms: None,
            dial_ms: None,
            pong_rtt_ms: Some(rtt),
            final_path: self.active.as_ref().and_then(ActiveLink::path),
            node_rebuilt: false,
            probe_timed_out: false,
            error: None,
          });
        }
        // Old probe failed: await the already-started fresh node attempt.
        if let Some((n, l, d_ms, rtt)) = fresh_fut.await {
          let c_ms = self.close_node(policy.await_close).await;
          self.node = Some(n);
          let final_path = self.install_link(l);
          return Some(WakeOutcome {
            ok: true,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            how_recovered: "raced_fresh_node".to_owned(),
            probe_ms: Some(probe_start.elapsed().as_millis() as u64),
            close_ms: Some(c_ms),
            dial_ms: Some(d_ms),
            pong_rtt_ms: Some(rtt),
            final_path,
            node_rebuilt: true,
            probe_timed_out: true,
            error: None,
          });
        }
        None
      }
      fresh = &mut fresh_fut => {
        if let Some((n, l, d_ms, rtt)) = fresh {
          let c_ms = self.close_node(policy.await_close).await;
          self.node = Some(n);
          let final_path = self.install_link(l);
          return Some(WakeOutcome {
            ok: true,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            how_recovered: "raced_fresh_node".to_owned(),
            probe_ms: Some(probe_start.elapsed().as_millis() as u64),
            close_ms: Some(c_ms),
            dial_ms: Some(d_ms),
            pong_rtt_ms: Some(rtt),
            final_path,
            node_rebuilt: true,
            probe_timed_out: false,
            error: None,
          });
        }
        None
      }
    }
  }
}

fn write_reply(reply: &ClientReply) -> Result<()> {
  let line = serde_json::to_string(reply)?;
  let mut stdout = std::io::stdout().lock();
  writeln!(stdout, "{line}")?;
  stdout.flush()?;
  Ok(())
}

pub async fn run() -> Result<()> {
  let mut state = ClientState::new();
  write_reply(&ClientReply::Ready { pid: std::process::id() })?;

  let mut lines = BufReader::new(tokio::io::stdin()).lines();
  while let Ok(Some(line)) = lines.next_line().await {
    let trimmed = line.trim();
    if trimmed.is_empty() {
      continue;
    }
    let cmd: ClientCmd = match serde_json::from_str(trimmed) {
      Ok(c) => c,
      Err(e) => {
        write_reply(&ClientReply::Error { message: format!("bad command: {e}") })?;
        continue;
      }
    };

    let reply = match cmd {
      ClientCmd::StartNode { relay_url } => match state.start_fresh_node(relay_url).await {
        Ok((node, took_ms)) => {
          let relay_connected = ClientState::wait_for_relay_connected(&node, Duration::from_secs(5)).await;
          ClientReply::NodeStarted { id: node.id(), relay_connected, took_ms }
        }
        Err(e) => ClientReply::Error { message: format!("{e:#}") },
      },
      ClientCmd::PairLink { link, within_ms } => {
        let Some(node) = state.node.clone() else {
          write_reply(&ClientReply::Error { message: "no active node".to_owned() })?;
          continue;
        };
        let t0 = Instant::now();
        match node.pair_link(link, "chaos-phone".to_owned(), DeviceType::Phone, "1.0".to_owned(), within_ms).await {
          Ok(p) => {
            let stored = StoredAddr {
              id: p.id,
              relay: p.relay,
              addrs: p.addrs,
              relay_tokens: p.relay_tokens.into_iter().map(|t| StoredRelayToken { url: t.url, token: t.token }).collect(),
            };
            state.set_stored_addr(stored.clone());
            ClientReply::Paired { addr: stored, took_ms: t0.elapsed().as_millis() as u64 }
          }
          Err(e) => ClientReply::Error { message: format!("pair_link: {e:?}") },
        }
      }
      ClientCmd::Connect { addr, within_ms } => {
        let Some(node) = state.node.clone() else {
          write_reply(&ClientReply::Error { message: "no active node".to_owned() })?;
          continue;
        };
        state.set_stored_addr(addr.clone());
        let t0 = Instant::now();
        match ClientState::connect_and_hello(&node, &addr, within_ms).await {
          Ok(link) => {
            let took_ms = t0.elapsed().as_millis() as u64;
            let path = state.install_link(link);
            // Allow initial `Control::Addresses` frame to arrive shortly after `Welcome`.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let path = state.active.as_ref().and_then(ActiveLink::path).or(path);
            ClientReply::Connected { path, took_ms, stored_addr: state.get_stored_addr() }
          }
          Err(e) => ClientReply::Error { message: format!("connect: {e}") },
        }
      }
      ClientCmd::Ping { within_ms } => {
        let Some(active) = &state.active else {
          write_reply(&ClientReply::Error { message: "no active link".to_owned() })?;
          continue;
        };
        let t0 = Instant::now();
        match active.link.ping(within_ms).await {
          Ok(rtt_ms) => ClientReply::Pong { ok: true, rtt_ms, path: active.path(), error: None },
          Err(e) => ClientReply::Pong {
            ok: false,
            rtt_ms: t0.elapsed().as_millis() as u64,
            path: active.path(),
            error: Some(format!("{e:?}")),
          },
        }
      }
      ClientCmd::ForegroundWake { policy, deadline_ms } => {
        let outcome = state.run_recovery(policy, deadline_ms, false).await;
        ClientReply::Wake(outcome)
      }
      ClientCmd::NetworkSwitchRecover { policy, deadline_ms } => {
        let outcome = state.run_recovery(policy, deadline_ms, true).await;
        ClientReply::Wake(outcome)
      }
      ClientCmd::LongBgDrop { await_close } => {
        // Matches `RemotePairingService.swift:275`: clearing LAN hint after long background.
        if state.get_last_path() == Some(PathLabel::Lan) {
          state.set_last_path(None);
        }
        let close_ms = state.close_node(await_close).await;
        ClientReply::Dropped { close_ms }
      }
      ClientCmd::LongBgReconnect { addr, relay_url, dial_within_ms, ping_within_ms } => {
        let t0 = Instant::now();
        state.set_stored_addr(addr.clone());
        match state.start_fresh_node(relay_url).await {
          Ok((node, _)) => match node.connect(addr.to_computer_addr(), protocol_version(), dial_within_ms).await {
            Ok(link) => {
              let time_to_link_ms = t0.elapsed().as_millis() as u64;
              let initial_path = link.path().map(PathLabel::from);
              let ping_res = link.ping(ping_within_ms).await;
              let time_to_pong_ms = t0.elapsed().as_millis() as u64;
              let _ = link.send(ClientState::hello_json()).await;
              let _ = state.install_link(link);
              // Give Control::Addresses and path selection a brief moment to settle.
              tokio::time::sleep(Duration::from_millis(150)).await;
              let settled_path = state.active.as_ref().and_then(ActiveLink::path).or(initial_path);
              match ping_res {
                Ok(rtt) => ClientReply::Reconnected(ReconnectOutcome {
                  ok: true,
                  time_to_link_ms,
                  time_to_pong_ms,
                  first_ping_rtt_ms: Some(rtt),
                  initial_path,
                  settled_path,
                  stored_addr: state.get_stored_addr(),
                  error: None,
                }),
                Err(e) => ClientReply::Reconnected(ReconnectOutcome {
                  ok: false,
                  time_to_link_ms,
                  time_to_pong_ms,
                  first_ping_rtt_ms: None,
                  initial_path,
                  settled_path,
                  stored_addr: state.get_stored_addr(),
                  error: Some(format!("ping after reconnect: {e:?}")),
                }),
              }
            }
            Err(e) => ClientReply::Reconnected(ReconnectOutcome {
              ok: false,
              time_to_link_ms: t0.elapsed().as_millis() as u64,
              time_to_pong_ms: t0.elapsed().as_millis() as u64,
              first_ping_rtt_ms: None,
              initial_path: None,
              settled_path: None,
              stored_addr: state.get_stored_addr(),
              error: Some(format!("connect: {e:?}")),
            }),
          },
          Err(e) => ClientReply::Reconnected(ReconnectOutcome {
            ok: false,
            time_to_link_ms: t0.elapsed().as_millis() as u64,
            time_to_pong_ms: t0.elapsed().as_millis() as u64,
            first_ping_rtt_ms: None,
            initial_path: None,
            settled_path: None,
            stored_addr: state.get_stored_addr(),
            error: Some(format!("start_node: {e:#}")),
          }),
        }
      }
      ClientCmd::StartStorm { interval_ms, ping_timeout_ms } => {
        let Some(active) = &state.active else {
          write_reply(&ClientReply::Error { message: "no active link for storm".to_owned() })?;
          continue;
        };
        let started = Instant::now();
        let initial = active.path();
        if let Ok(mut log) = active.path_log.lock() {
          let mut seed = Vec::new();
          if let Some(p) = initial {
            seed.push(PathTransition { at_ms: 0, path: p });
          }
          *log = Some((started, seed));
        }

        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let link = active.link.clone();
        let cur_path = active.current_path.clone();
        let in_flight_start = Arc::new(Mutex::new(None::<(u64, Instant, Option<PathLabel>)>));
        let in_flight_clone = in_flight_start.clone();

        let task = tokio::spawn(async move {
          let mut samples = Vec::new();
          let mut seq = 0u64;
          loop {
            if stop_rx.try_recv().is_ok() {
              break;
            }
            seq += 1;
            let sent_instant = Instant::now();
            let sent_at_ms = started.elapsed().as_millis() as u64;
            let path_before = cur_path.lock().ok().and_then(|g| *g).or_else(|| link.path().map(PathLabel::from));
            if let Ok(mut f) = in_flight_clone.lock() {
              *f = Some((seq, sent_instant, path_before));
            }

            let ping_fut = link.ping(ping_timeout_ms);
            tokio::select! {
              res = ping_fut => {
                if let Ok(mut f) = in_flight_clone.lock() {
                  *f = None;
                }
                let path_after = cur_path.lock().ok().and_then(|g| *g).or_else(|| link.path().map(PathLabel::from));
                match res {
                  Ok(rtt_ms) => samples.push(PingSample { seq, sent_at_ms, rtt_ms, ok: true, path_before, path_after, error: None }),
                  Err(e) => samples.push(PingSample {
                    seq,
                    sent_at_ms,
                    rtt_ms: sent_instant.elapsed().as_millis() as u64,
                    ok: false,
                    path_before,
                    path_after,
                    error: Some(format!("{e:?}")),
                  }),
                }
              }
              _ = &mut stop_rx => {
                // Record any in-flight stalled ping so boundary stalls are never hidden.
                if let Ok(mut f) = in_flight_clone.lock()
                  && let Some((s, st, pb)) = f.take()
                {
                  let elapsed = st.elapsed().as_millis() as u64;
                  if elapsed >= 500 {
                    let pa = cur_path.lock().ok().and_then(|g| *g).or_else(|| link.path().map(PathLabel::from));
                    samples.push(PingSample {
                      seq: s,
                      sent_at_ms,
                      rtt_ms: elapsed,
                      ok: false,
                      path_before: pb,
                      path_after: pa,
                      error: Some("stalled_at_window_end".to_owned()),
                    });
                  }
                }
                break;
              }
            }

            // Pace to `interval_ms` between ping starts when healthy.
            let spent = sent_instant.elapsed();
            let step = Duration::from_millis(interval_ms);
            if spent < step {
              tokio::select! {
                () = tokio::time::sleep(step - spent) => {}
                _ = &mut stop_rx => break,
              }
            }
          }
          samples
        });

        state.storm = Some(StormHandle { started, stop_tx, task, in_flight_start });
        ClientReply::StormStarted
      }
      ClientCmd::StopStorm => {
        let Some(handle) = state.storm.take() else {
          write_reply(&ClientReply::Error { message: "no active storm".to_owned() })?;
          continue;
        };
        let duration_ms = handle.started.elapsed().as_millis() as u64;
        let _ = handle.stop_tx.send(());
        let pings = handle.task.await.unwrap_or_default();
        drop(handle.in_flight_start);

        let (path_events, link_died) = match &state.active {
          Some(active) => {
            let events = active
              .path_log
              .lock()
              .ok()
              .and_then(|mut g| g.take())
              .map(|(_, v)| v)
              .unwrap_or_default();
            (events, active.ended.load(Ordering::Relaxed))
          }
          None => (Vec::new(), true),
        };
        ClientReply::Storm(StormReport { duration_ms, pings, path_events, link_died })
      }
      ClientCmd::NetworkChanged => {
        if let Some(node) = &state.node {
          node.network_changed();
        }
        ClientReply::Ack
      }
      ClientCmd::State => ClientReply::State {
        pid: std::process::id(),
        has_node: state.node.is_some(),
        relay_connected: state.node.as_ref().is_some_and(|n| n.relay_connected()),
        has_link: state.active.as_ref().is_some_and(|a| !a.ended.load(Ordering::Relaxed)),
        current_path: state.active.as_ref().and_then(ActiveLink::path),
        last_path: state.get_last_path(),
        stored_addr: state.get_stored_addr(),
      },
      ClientCmd::ForceReset { relay_url } => {
        let _ = state.close_node(false).await;
        match state.start_fresh_node(relay_url).await {
          Ok((node, took_ms)) => {
            let relay_connected = ClientState::wait_for_relay_connected(&node, Duration::from_secs(5)).await;
            ClientReply::NodeStarted { id: node.id(), relay_connected, took_ms }
          }
          Err(e) => ClientReply::Error { message: format!("{e:#}") },
        }
      }
      ClientCmd::Shutdown => {
        let _ = state.close_node(false).await;
        write_reply(&ClientReply::Ack)?;
        return Ok(());
      }
    };

    write_reply(&reply)?;
  }

  let _ = state.close_node(false).await;
  Ok(())
}
