//! Orchestration of all 6 real-network chaos benchmark scenarios (S1–S6).

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::netns::{ChaosTopology, ClientNet, GwNet, NS_CLIENT, NS_GW, NS_RELAY, RELAY_BIND, RELAY_URL};
use crate::protocol::{
  ClientCmd, ClientReply, GatewayCmd, GatewayReply, PathLabel, PolicyConfig, ReconnectOutcome, RelayReady, StoredAddr, StormReport, WakeOutcome,
};
use crate::stats::{LatencySummary, ScenarioResult};

#[derive(Debug, Clone)]
pub struct RunConfig {
  pub policy: PolicyConfig,
  pub seed: u64,
  pub iters: usize,
  pub soak_cycles: usize,
  pub storm_secs: u64,
  pub verbose: bool,
  pub scenarios: Vec<String>,
}

struct RelayProc {
  child: Child,
  stdin: ChildStdin,
  pub url: String,
}

impl RelayProc {
  async fn spawn(exe: &Path, verbose: bool) -> Result<Self> {
    let mut child = Command::new("ip")
      .args(["netns", "exec", NS_RELAY])
      .arg(exe)
      .args(["relay", "--bind", RELAY_BIND])
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(if verbose { Stdio::inherit() } else { Stdio::null() })
      .kill_on_drop(true)
      .spawn()
      .context("spawn relay child")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("relay stdin missing"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("relay stdout missing"))?;
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(15), lines.next_line())
      .await
      .context("relay ready timeout")??
      .ok_or_else(|| anyhow!("relay exited before ready"))?;
    let ready: RelayReady = serde_json::from_str(&line).with_context(|| format!("parse relay ready: {line}"))?;
    Ok(Self { child, stdin, url: ready.url })
  }

  async fn stop(mut self) {
    let _ = self.stdin.write_all(b"stop\n").await;
    let _ = self.stdin.flush().await;
    let _ = tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await;
    let _ = self.child.kill().await;
  }
}

struct GatewayProc {
  child: Child,
  stdin: ChildStdin,
  lines: Lines<BufReader<ChildStdout>>,
  pub bound_ports: Vec<u16>,
}

impl GatewayProc {
  async fn spawn(exe: &Path, home: &Path, relay_url: &str, verbose: bool) -> Result<Self> {
    let mut child = Command::new("ip")
      .args(["netns", "exec", NS_GW])
      .arg(exe)
      .args(["gateway", "--home"])
      .arg(home)
      .args(["--relay-url", relay_url])
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(if verbose { Stdio::inherit() } else { Stdio::null() })
      .kill_on_drop(true)
      .spawn()
      .context("spawn gateway child")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("gateway stdin missing"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("gateway stdout missing"))?;
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
      .await
      .context("gateway ready timeout")??
      .ok_or_else(|| anyhow!("gateway exited before ready"))?;
    let reply: GatewayReply = serde_json::from_str(&line).with_context(|| format!("parse gateway ready: {line}"))?;
    match reply {
      GatewayReply::Ready { bound_ports, .. } => Ok(Self { child, stdin, lines, bound_ports }),
      other => bail!("unexpected gateway ready reply: {other:?}"),
    }
  }

  async fn send(&mut self, cmd: &GatewayCmd) -> Result<GatewayReply> {
    let line = serde_json::to_string(cmd)?;
    self.stdin.write_all(line.as_bytes()).await?;
    self.stdin.write_all(b"\n").await?;
    self.stdin.flush().await?;
    let raw = tokio::time::timeout(Duration::from_secs(15), self.lines.next_line())
      .await
      .context("gateway reply timeout")??
      .ok_or_else(|| anyhow!("gateway closed stdout"))?;
    let reply: GatewayReply = serde_json::from_str(&raw).with_context(|| format!("parse gateway reply: {raw}"))?;
    if let GatewayReply::Error { message } = reply {
      bail!("gateway error: {message}");
    }
    Ok(reply)
  }

  async fn open_pairing(&mut self) -> Result<String> {
    match self.send(&GatewayCmd::OpenPairing).await? {
      GatewayReply::Pairing { link, .. } => Ok(link),
      other => bail!("unexpected open_pairing reply: {other:?}"),
    }
  }

  async fn observed_paths(&mut self) -> Result<Vec<String>> {
    match self.send(&GatewayCmd::Info).await? {
      GatewayReply::Info { observed_paths, .. } => Ok(observed_paths),
      other => bail!("unexpected info reply: {other:?}"),
    }
  }

  async fn stop(mut self) {
    let _ = self.send(&GatewayCmd::Stop).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
    let _ = self.child.kill().await;
  }
}

struct ClientProc {
  child: Child,
  stdin: ChildStdin,
  lines: Lines<BufReader<ChildStdout>>,
  pub pid: u32,
}

impl ClientProc {
  async fn spawn(exe: &Path, verbose: bool) -> Result<Self> {
    let mut child = Command::new("ip")
      .args(["netns", "exec", NS_CLIENT])
      .arg(exe)
      .arg("client")
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(if verbose { Stdio::inherit() } else { Stdio::null() })
      .kill_on_drop(true)
      .spawn()
      .context("spawn client child")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("client stdin missing"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("client stdout missing"))?;
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(15), lines.next_line())
      .await
      .context("client ready timeout")??
      .ok_or_else(|| anyhow!("client exited before ready"))?;
    let reply: ClientReply = serde_json::from_str(&line).with_context(|| format!("parse client ready: {line}"))?;
    match reply {
      ClientReply::Ready { pid } => Ok(Self { child, stdin, lines, pid }),
      other => bail!("unexpected client ready reply: {other:?}"),
    }
  }

  async fn send(&mut self, cmd: &ClientCmd, wait_secs: u64) -> Result<ClientReply> {
    let line = serde_json::to_string(cmd)?;
    self.stdin.write_all(line.as_bytes()).await?;
    self.stdin.write_all(b"\n").await?;
    self.stdin.flush().await?;
    let raw = tokio::time::timeout(Duration::from_secs(wait_secs), self.lines.next_line())
      .await
      .with_context(|| format!("client reply timeout ({wait_secs}s) for {cmd:?}"))??
      .ok_or_else(|| anyhow!("client closed stdout"))?;
    let reply: ClientReply = serde_json::from_str(&raw).with_context(|| format!("parse client reply: {raw}"))?;
    Ok(reply)
  }

  async fn start_node(&mut self, relay_url: &str) -> Result<(String, bool)> {
    match self.send(&ClientCmd::StartNode { relay_url: relay_url.to_owned() }, 20).await? {
      ClientReply::NodeStarted { id, relay_connected, .. } => Ok((id, relay_connected)),
      other => bail!("unexpected start_node reply: {other:?}"),
    }
  }

  async fn pair_link(&mut self, link: String) -> Result<StoredAddr> {
    match self.send(&ClientCmd::PairLink { link, within_ms: 20_000 }, 25).await? {
      ClientReply::Paired { addr, .. } => Ok(addr),
      other => bail!("unexpected pair_link reply: {other:?}"),
    }
  }

  async fn connect(&mut self, addr: StoredAddr, within_ms: u64) -> Result<(Option<PathLabel>, StoredAddr)> {
    match self.send(&ClientCmd::Connect { addr: addr.clone(), within_ms }, (within_ms / 1000) + 15).await? {
      ClientReply::Connected { path, stored_addr, .. } => Ok((path, stored_addr.unwrap_or(addr))),
      other => bail!("unexpected connect reply: {other:?}"),
    }
  }

  async fn ping(&mut self, within_ms: u64) -> Result<(bool, u64, Option<PathLabel>)> {
    match self.send(&ClientCmd::Ping { within_ms }, (within_ms / 1000) + 10).await? {
      ClientReply::Pong { ok, rtt_ms, path, .. } => Ok((ok, rtt_ms, path)),
      other => bail!("unexpected ping reply: {other:?}"),
    }
  }

  async fn foreground_wake(&mut self, policy: &PolicyConfig, deadline_ms: u64) -> Result<WakeOutcome> {
    match self
      .send(&ClientCmd::ForegroundWake { policy: policy.clone(), deadline_ms }, (deadline_ms / 1000) + 15)
      .await?
    {
      ClientReply::Wake(w) => Ok(w),
      other => bail!("unexpected foreground_wake reply: {other:?}"),
    }
  }

  async fn network_switch_recover(&mut self, policy: &PolicyConfig, deadline_ms: u64) -> Result<WakeOutcome> {
    match self
      .send(&ClientCmd::NetworkSwitchRecover { policy: policy.clone(), deadline_ms }, (deadline_ms / 1000) + 15)
      .await?
    {
      ClientReply::Wake(w) => Ok(w),
      other => bail!("unexpected network_switch_recover reply: {other:?}"),
    }
  }

  async fn long_bg_drop(&mut self, await_close: bool) -> Result<u64> {
    match self.send(&ClientCmd::LongBgDrop { await_close }, 15).await? {
      ClientReply::Dropped { close_ms } => Ok(close_ms),
      other => bail!("unexpected long_bg_drop reply: {other:?}"),
    }
  }

  async fn long_bg_reconnect(&mut self, addr: StoredAddr, relay_url: &str, dial_within_ms: u64, ping_within_ms: u64) -> Result<ReconnectOutcome> {
    let wait = (dial_within_ms + ping_within_ms) / 1000 + 15;
    match self
      .send(
        &ClientCmd::LongBgReconnect { addr, relay_url: relay_url.to_owned(), dial_within_ms, ping_within_ms },
        wait,
      )
      .await?
    {
      ClientReply::Reconnected(r) => Ok(r),
      other => bail!("unexpected long_bg_reconnect reply: {other:?}"),
    }
  }

  async fn start_storm(&mut self, interval_ms: u64, ping_timeout_ms: u64) -> Result<()> {
    match self.send(&ClientCmd::StartStorm { interval_ms, ping_timeout_ms }, 10).await? {
      ClientReply::StormStarted => Ok(()),
      other => bail!("unexpected start_storm reply: {other:?}"),
    }
  }

  async fn stop_storm(&mut self) -> Result<StormReport> {
    match self.send(&ClientCmd::StopStorm, 15).await? {
      ClientReply::Storm(r) => Ok(r),
      other => bail!("unexpected stop_storm reply: {other:?}"),
    }
  }

  async fn force_reset(&mut self, relay_url: &str) -> Result<bool> {
    match self.send(&ClientCmd::ForceReset { relay_url: relay_url.to_owned() }, 20).await? {
      ClientReply::NodeStarted { relay_connected, .. } => Ok(relay_connected),
      other => bail!("unexpected force_reset reply: {other:?}"),
    }
  }

  async fn stop(mut self) {
    let _ = self.send(&ClientCmd::Shutdown, 5).await;
    let _ = tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await;
    let _ = self.child.kill().await;
  }
}

fn should_run(selected: &[String], id: &str) -> bool {
  if selected.is_empty() {
    return true;
  }
  let upper = id.to_ascii_uppercase();
  selected.iter().any(|s| {
    let f = s.trim().to_ascii_uppercase();
    upper == f || upper.starts_with(&format!("{f}_"))
  })
}

pub async fn run_all(exe: &Path, cfg: &RunConfig) -> Result<Vec<ScenarioResult>> {
  let topo = ChaosTopology::setup().context("setup Linux network namespaces")?;
  topo.set_relay_rtt_ms(40)?;
  topo.set_5g_rtt_ms(20)?;

  let relay = RelayProc::spawn(exe, cfg.verbose).await.context("start embedded iroh-relay")?;
  eprintln!("[chaos] embedded iroh-relay listening at {}", relay.url);

  let mut results = Vec::new();

  if should_run(&cfg.scenarios, "S1_short_bg_alive") {
    eprintln!("[chaos] === Running S1_short_bg_alive ({} iters) ===", cfg.iters);
    results.push(run_s1_short_bg_alive(exe, &topo, cfg).await?);
  }
  if should_run(&cfg.scenarios, "S2_short_bg_blackhole") {
    eprintln!("[chaos] === Running S2_short_bg_blackhole ({} iters) ===", cfg.iters);
    results.push(run_s2_short_bg_blackhole(exe, &topo, cfg).await?);
  }
  if should_run(&cfg.scenarios, "S3_long_bg_lan_port_change") {
    eprintln!("[chaos] === Running S3_long_bg_lan_port_change ({} iters) ===", cfg.iters);
    results.push(run_s3_long_bg_lan_port_change(exe, &topo, cfg).await?);
  }
  if should_run(&cfg.scenarios, "S4_wifi_to_5g_switch") {
    eprintln!("[chaos] === Running S4_wifi_to_5g_switch ({} iters) ===", cfg.iters);
    results.push(run_s4_wifi_to_5g_switch(exe, &topo, cfg).await?);
  }
  if should_run(&cfg.scenarios, "S5_nat_flap_udp_qos") {
    eprintln!("[chaos] === Running S5_nat_flap_udp_qos ({}s window) ===", cfg.storm_secs);
    results.push(run_s5_nat_flap_udp_qos(exe, &topo, cfg).await?);
  }
  if should_run(&cfg.scenarios, "S6_chaos_soak") {
    eprintln!("[chaos] === Running S6_chaos_soak ({} cycles, seed={}) ===", cfg.soak_cycles, cfg.seed);
    results.push(run_s6_chaos_soak(exe, &topo, cfg).await?);
  }

  relay.stop().await;
  drop(topo);
  Ok(results)
}

async fn run_s1_short_bg_alive(exe: &Path, topo: &ChaosTopology, cfg: &RunConfig) -> Result<ScenarioResult> {
  topo.clear_client_blackhole()?;
  topo.set_direct_udp_blackhole(false)?;
  topo.set_gateway_mode(GwNet::Lan)?;
  topo.set_client_mode(ClientNet::Wifi)?;
  topo.set_relay_rtt_ms(40)?;

  let gw_home = tempfile::tempdir()?;
  let mut gw = GatewayProc::spawn(exe, gw_home.path(), RELAY_URL, cfg.verbose).await?;
  let mut client = ClientProc::spawn(exe, cfg.verbose).await?;
  let _ = client.start_node(RELAY_URL).await?;
  let pair_link = gw.open_pairing().await?;
  let addr = client.pair_link(pair_link).await?;
  let (_, _) = client.connect(addr, 15_000).await?;
  let (ok, rtt, path) = client.ping(5_000).await?;
  anyhow::ensure!(ok, "S1 initial ping failed");
  eprintln!("[S1] initial link up: path={path:?} rtt={rtt}ms");

  let mut samples = Vec::new();
  let mut outcomes = Vec::new();
  let mut hang_count = 0usize;
  let mut reconnects = 0usize;

  for i in 0..cfg.iters {
    // Short background (< 20s grace) with untouched healthy socket.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let w = client.foreground_wake(&cfg.policy, 20_000).await?;
    eprintln!(
      "[S1] iter {}/{}: ok={} elapsed={}ms how={} pong={:?}ms path={:?}",
      i + 1,
      cfg.iters,
      w.ok,
      w.elapsed_ms,
      w.how_recovered,
      w.pong_rtt_ms,
      w.final_path
    );
    samples.push(w.elapsed_ms);
    if !w.ok {
      hang_count += 1;
    } else if w.how_recovered != "same_link" {
      reconnects += 1;
    }
    outcomes.push(w);
  }

  client.stop().await;
  gw.stop().await;

  let latency = LatencySummary::from_samples(&samples);
  Ok(ScenarioResult {
    id: "S1_short_bg_alive".to_owned(),
    title: "Short background (socket alive)".to_owned(),
    target: "< 200ms".to_owned(),
    iterations: cfg.iters,
    max_stall_ms: latency.max_ms,
    latency,
    raw_samples_ms: samples,
    path_flaps: 0,
    flaps_per_10m: None,
    hang_count,
    notes: format!("reconnects={reconnects}"),
    details: json!({ "outcomes": outcomes }),
  })
}

async fn run_s2_short_bg_blackhole(exe: &Path, topo: &ChaosTopology, cfg: &RunConfig) -> Result<ScenarioResult> {
  topo.clear_client_blackhole()?;
  topo.set_direct_udp_blackhole(false)?;
  topo.set_gateway_mode(GwNet::Lan)?;
  topo.set_client_mode(ClientNet::Wifi)?;
  topo.set_relay_rtt_ms(40)?;

  let gw_home = tempfile::tempdir()?;
  let mut gw = GatewayProc::spawn(exe, gw_home.path(), RELAY_URL, cfg.verbose).await?;
  let mut client = ClientProc::spawn(exe, cfg.verbose).await?;
  let _ = client.start_node(RELAY_URL).await?;
  let pair_link = gw.open_pairing().await?;
  let mut addr = client.pair_link(pair_link).await?;

  let mut samples = Vec::new();
  let mut outcomes = Vec::new();
  let mut hang_count = 0usize;
  let mut probe_timeouts = 0usize;
  let mut node_rebuilds = 0usize;

  for i in 0..cfg.iters {
    topo.clear_client_blackhole()?;
    let _ = client.force_reset(RELAY_URL).await?;
    let (_, updated) = client.connect(addr.clone(), 15_000).await?;
    addr = updated;
    let (ok, rtt, path) = client.ping(5_000).await?;
    anyhow::ensure!(ok, "S2 iter {} warmup ping failed", i + 1);

    // Wait briefly so both UDP socket and Relay TCP connection are established before capturing 5-tuples.
    let mut udp_ports = Vec::new();
    let mut tcp_ports = Vec::new();
    for _ in 0..20 {
      let (u, t) = topo.discover_client_sockets(client.pid)?;
      udp_ports = u;
      tcp_ports = t;
      if !udp_ports.is_empty() && !tcp_ports.is_empty() {
        break;
      }
      tokio::time::sleep(Duration::from_millis(100)).await;
    }
    anyhow::ensure!(!udp_ports.is_empty(), "S2 failed to discover client UDP port(s)");

    // Simulate short background where iOS/NAT silently kills the active UDP + Relay TCP 5-tuples
    // without changing local IP or interface state (netwatch sees zero interface change).
    tokio::time::sleep(Duration::from_millis(500)).await;
    topo.blackhole_client_tuples(&udp_ports, &tcp_ports)?;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let w = client.foreground_wake(&cfg.policy, 45_000).await?;
    eprintln!(
      "[S2] iter {}/{}: warmup=({:?}, {}ms) dropped_udp={:?} dropped_tcp={:?} => ok={} elapsed={}ms how={} probe={:?}ms close={:?}ms dial={:?}ms path={:?}",
      i + 1,
      cfg.iters,
      path,
      rtt,
      udp_ports,
      tcp_ports,
      w.ok,
      w.elapsed_ms,
      w.how_recovered,
      w.probe_ms,
      w.close_ms,
      w.dial_ms,
      w.final_path,
    );
    samples.push(w.elapsed_ms);
    if !w.ok {
      hang_count += 1;
    }
    if w.probe_timed_out {
      probe_timeouts += 1;
    }
    if w.node_rebuilt {
      node_rebuilds += 1;
    }
    outcomes.push(json!({
      "iter": i + 1,
      "dropped_udp_ports": udp_ports,
      "dropped_tcp_ports": tcp_ports,
      "outcome": w,
    }));
    topo.clear_client_blackhole()?;
  }

  client.stop().await;
  gw.stop().await;

  let latency = LatencySummary::from_samples(&samples);
  Ok(ScenarioResult {
    id: "S2_short_bg_blackhole".to_owned(),
    title: "Short background (silent 5-tuple blackhole)".to_owned(),
    target: "fast wake recovery".to_owned(),
    iterations: cfg.iters,
    max_stall_ms: latency.max_ms,
    latency,
    raw_samples_ms: samples,
    path_flaps: 0,
    flaps_per_10m: None,
    hang_count,
    notes: format!("probe_timeouts={probe_timeouts}, node_rebuilds={node_rebuilds}"),
    details: json!({ "outcomes": outcomes }),
  })
}

async fn run_s3_long_bg_lan_port_change(exe: &Path, topo: &ChaosTopology, cfg: &RunConfig) -> Result<ScenarioResult> {
  topo.clear_client_blackhole()?;
  topo.set_direct_udp_blackhole(false)?;
  topo.set_gateway_mode(GwNet::Lan)?;
  topo.set_client_mode(ClientNet::Wifi)?;
  // Simulate an overseas n0 relay at 120ms end-to-end RTT while LAN is < 1ms.
  topo.set_relay_rtt_ms(120)?;

  let gw_home = tempfile::tempdir()?;
  let mut gw = GatewayProc::spawn(exe, gw_home.path(), RELAY_URL, cfg.verbose).await?;
  let mut client = ClientProc::spawn(exe, cfg.verbose).await?;
  let _ = client.start_node(RELAY_URL).await?;
  let pair_link = gw.open_pairing().await?;
  let mut stored = client.pair_link(pair_link).await?;
  let (_, updated) = client.connect(stored, 15_000).await?;
  stored = updated;
  let (ok, rtt, path) = client.ping(5_000).await?;
  anyhow::ensure!(ok, "S3 initial ping failed");
  eprintln!("[S3] initial pair & link: path={path:?} rtt={rtt}ms gw_ports={:?} stored_addrs={:?}", gw.bound_ports, stored.addrs);

  let mut samples_pong = Vec::new();
  let mut samples_link = Vec::new();
  let mut details = Vec::new();
  let mut hang_count = 0usize;
  let mut lan_hits = 0usize;
  let mut relay_detours = 0usize;
  let mut port_changes = 0usize;

  for i in 0..cfg.iters {
    let old_ports = gw.bound_ports.clone();
    let old_stored = stored.clone();

    // Long background (> 20s): client closes its node and drops LAN hint.
    let drop_close_ms = client.long_bg_drop(cfg.policy.await_close).await?;

    // Restart gateway with the same home dir (keeps identity.key + devices.json).
    gw.stop().await;
    gw = GatewayProc::spawn(exe, gw_home.path(), RELAY_URL, cfg.verbose).await?;
    let new_ports = gw.bound_ports.clone();
    let port_changed = old_ports != new_ports;
    if port_changed {
      port_changes += 1;
    }

    // Client wakes from long background and dials using the pre-restart stored address.
    let rec: ReconnectOutcome = client
      .long_bg_reconnect(old_stored.clone(), RELAY_URL, cfg.policy.relay_dial_ms, 10_000)
      .await?;
    let gw_paths = gw.observed_paths().await.unwrap_or_default();
    let detoured_via_relay = rec.initial_path == Some(PathLabel::Relay) || gw_paths.iter().any(|p| p == "relay");

    eprintln!(
      "[S3] iter {}/{}: port_changed={} ({:?} -> {:?}) ok={} to_link={}ms to_pong={}ms ping_rtt={:?}ms initial={:?} gw_paths={:?} relay_detour={}",
      i + 1,
      cfg.iters,
      port_changed,
      old_ports,
      new_ports,
      rec.ok,
      rec.time_to_link_ms,
      rec.time_to_pong_ms,
      rec.first_ping_rtt_ms,
      rec.initial_path,
      gw_paths,
      detoured_via_relay,
    );

    samples_pong.push(rec.time_to_pong_ms);
    samples_link.push(rec.time_to_link_ms);
    if !rec.ok {
      hang_count += 1;
    }
    if detoured_via_relay {
      relay_detours += 1;
    } else if rec.initial_path == Some(PathLabel::Lan) || gw_paths.first().map(String::as_str) == Some("lan") {
      lan_hits += 1;
    }
    if let Some(next_stored) = &rec.stored_addr {
      stored = next_stored.clone();
    }
    details.push(json!({
      "iter": i + 1,
      "drop_close_ms": drop_close_ms,
      "old_ports": old_ports,
      "new_ports": new_ports,
      "port_changed": port_changed,
      "gw_observed_paths": gw_paths,
      "detoured_via_relay": detoured_via_relay,
      "outcome": rec,
    }));
  }

  client.stop().await;
  gw.stop().await;

  let latency = LatencySummary::from_samples(&samples_pong);
  let link_latency = LatencySummary::from_samples(&samples_link);
  Ok(ScenarioResult {
    id: "S3_long_bg_lan_port_change".to_owned(),
    title: "Long background + gateway restart on LAN (120ms relay)".to_owned(),
    target: "hit LAN directly, avoid 120ms relay detour".to_owned(),
    iterations: cfg.iters,
    max_stall_ms: latency.max_ms,
    latency,
    raw_samples_ms: samples_pong,
    path_flaps: 0,
    flaps_per_10m: None,
    hang_count,
    notes: format!(
      "port_changed={port_changes}/{}, initial_lan={lan_hits}/{}, relay_detour={relay_detours}/{}, link_p50={}ms",
      cfg.iters, cfg.iters, cfg.iters, link_latency.p50_ms
    ),
    details: json!({ "link_latency": link_latency, "iterations": details }),
  })
}

async fn run_s4_wifi_to_5g_switch(exe: &Path, topo: &ChaosTopology, cfg: &RunConfig) -> Result<ScenarioResult> {
  topo.clear_client_blackhole()?;
  topo.set_direct_udp_blackhole(false)?;
  topo.set_gateway_mode(GwNet::Lan)?;
  topo.set_client_mode(ClientNet::Wifi)?;
  topo.set_5g_to_lan_blocked(true)?;
  topo.set_relay_rtt_ms(80)?;
  topo.set_5g_rtt_ms(20)?;

  let gw_home = tempfile::tempdir()?;
  let mut gw = GatewayProc::spawn(exe, gw_home.path(), RELAY_URL, cfg.verbose).await?;
  let mut client = ClientProc::spawn(exe, cfg.verbose).await?;
  let _ = client.start_node(RELAY_URL).await?;
  let pair_link = gw.open_pairing().await?;
  let mut addr = client.pair_link(pair_link).await?;

  let mut samples = Vec::new();
  let mut outcomes = Vec::new();
  let mut hang_count = 0usize;
  let mut migrated_in_place = 0usize;

  for i in 0..cfg.iters {
    topo.set_client_mode(ClientNet::Wifi)?;
    let _ = client.force_reset(RELAY_URL).await?;
    let (_, updated) = client.connect(addr.clone(), 15_000).await?;
    addr = updated;
    let (ok, rtt, path) = client.ping(5_000).await?;
    anyhow::ensure!(ok, "S4 iter {} Wi-Fi warmup ping failed", i + 1);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Move active interface/route from Wi-Fi (10.10.1.2) to 5G (10.20.1.2 behind NAT) while connected.
    let t_switch = Instant::now();
    topo.set_client_mode(ClientNet::Cellular5g)?;
    let switch_overhead_ms = t_switch.elapsed().as_millis() as u64;
    let w = client.network_switch_recover(&cfg.policy, 40_000).await?;
    let total_ms = switch_overhead_ms + w.elapsed_ms;

    eprintln!(
      "[S4] iter {}/{}: wifi=({:?}, {}ms) => ok={} total={}ms how={} probe={:?}ms dial={:?}ms final_path={:?} pong={:?}ms",
      i + 1,
      cfg.iters,
      path,
      rtt,
      w.ok,
      total_ms,
      w.how_recovered,
      w.probe_ms,
      w.dial_ms,
      w.final_path,
      w.pong_rtt_ms,
    );
    samples.push(total_ms);
    if !w.ok {
      hang_count += 1;
    } else if w.how_recovered == "same_link" {
      migrated_in_place += 1;
    }
    outcomes.push(json!({
      "iter": i + 1,
      "switch_overhead_ms": switch_overhead_ms,
      "total_ms": total_ms,
      "outcome": w,
    }));
  }

  topo.set_client_mode(ClientNet::Wifi)?;
  client.stop().await;
  gw.stop().await;

  let latency = LatencySummary::from_samples(&samples);
  Ok(ScenarioResult {
    id: "S4_wifi_to_5g_switch".to_owned(),
    title: "Wi-Fi (10.10.1.2) -> 5G (10.20.1.2 + NAT) live handover".to_owned(),
    target: "fast handover to live Pong".to_owned(),
    iterations: cfg.iters,
    max_stall_ms: latency.max_ms,
    latency,
    raw_samples_ms: samples,
    path_flaps: 0,
    flaps_per_10m: None,
    hang_count,
    notes: format!("migrated_in_place={migrated_in_place}/{}", cfg.iters),
    details: json!({ "outcomes": outcomes }),
  })
}

async fn run_s5_nat_flap_udp_qos(exe: &Path, topo: &ChaosTopology, cfg: &RunConfig) -> Result<ScenarioResult> {
  topo.clear_client_blackhole()?;
  topo.set_direct_udp_blackhole(false)?;
  // Gateway on WAN-direct (203.0.113.10) behind router, client on 5G (10.20.1.2) behind NAT MASQUERADE.
  topo.set_gateway_mode(GwNet::WanDirect)?;
  topo.set_client_mode(ClientNet::Cellular5g)?;
  topo.set_relay_rtt_ms(80)?;
  topo.set_5g_rtt_ms(16)?;

  let gw_home = tempfile::tempdir()?;
  let mut gw = GatewayProc::spawn(exe, gw_home.path(), RELAY_URL, cfg.verbose).await?;
  let mut client = ClientProc::spawn(exe, cfg.verbose).await?;
  let _ = client.start_node(RELAY_URL).await?;
  let pair_link = gw.open_pairing().await?;
  let addr = client.pair_link(pair_link).await?;
  let (mut cur_path, _) = client.connect(addr, 15_000).await?;

  // Wait up to 8s for iroh to settle on Direct UDP (~16ms) before starting the 60s storm.
  for _ in 0..32 {
    let (ok, rtt, p) = client.ping(5_000).await?;
    cur_path = p;
    if ok && cur_path == Some(PathLabel::Direct) {
      eprintln!("[S5] baseline Direct path established: rtt={rtt}ms");
      break;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  eprintln!("[S5] starting {}s storm on initial path={cur_path:?}", cfg.storm_secs);

  client.start_storm(1_000, 25_000).await?;
  let storm_start = Instant::now();
  let window = Duration::from_secs(cfg.storm_secs);

  // Deterministic pure-network chaos schedule: periodic direct UDP blackholes (16s drop > 15s
  // PATH_MAX_IDLE_TIMEOUT, 4s clear) while TCP relay stays 100% clean and zero artificial client
  // nudges are injected.
  let mut cycle = 0u64;
  while storm_start.elapsed() < window {
    let lead = if cycle == 0 { Duration::from_secs(3) } else { Duration::from_secs(4) };
    let rem = window.saturating_sub(storm_start.elapsed());
    if rem.is_zero() {
      break;
    }
    tokio::time::sleep(lead.min(rem)).await;
    if storm_start.elapsed() >= window {
      break;
    }

    cycle += 1;
    eprintln!("[S5] t={:.1}s: DROP direct UDP (pulse #{cycle}, TCP relay stays clean)", storm_start.elapsed().as_secs_f64());
    topo.set_direct_udp_blackhole(true)?;
    let drop_dur = Duration::from_secs(16).min(window.saturating_sub(storm_start.elapsed()));
    tokio::time::sleep(drop_dur).await;

    topo.set_direct_udp_blackhole(false)?;
    eprintln!("[S5] t={:.1}s: RESTORE direct UDP (pulse #{cycle})", storm_start.elapsed().as_secs_f64());
  }

  let rem = window.saturating_sub(storm_start.elapsed());
  if !rem.is_zero() {
    tokio::time::sleep(rem).await;
  }
  topo.set_direct_udp_blackhole(false)?;
  let report: StormReport = client.stop_storm().await?;

  topo.set_gateway_mode(GwNet::Lan)?;
  topo.set_client_mode(ClientNet::Wifi)?;
  client.stop().await;
  gw.stop().await;

  let ping_rtts: Vec<u64> = report.pings.iter().map(|p| p.rtt_ms).collect();
  let latency = LatencySummary::from_samples(&ping_rtts);
  let max_stall_ms = latency.max_ms;
  let path_flaps = report.path_events.windows(2).filter(|w| w[0].path != w[1].path).count();
  let flaps_per_10m = (path_flaps as f64) * (600_000.0 / report.duration_ms.max(1) as f64);
  let hang_count = report.pings.iter().filter(|p| !p.ok && p.error.as_deref() != Some("stalled_at_window_end")).count()
    + usize::from(report.link_died);
  let stalls_over_3s = ping_rtts.iter().filter(|&&ms| ms >= 3_000).count();
  let stalls_over_10s = ping_rtts.iter().filter(|&&ms| ms >= 10_000).count();

  eprintln!(
    "[S5] storm done ({}ms): pings={} p50={}ms p95={}ms max_stall={}ms flaps={} ({:.1}/10m) stalls>=10s={} link_died={}",
    report.duration_ms,
    ping_rtts.len(),
    latency.p50_ms,
    latency.p95_ms,
    max_stall_ms,
    path_flaps,
    flaps_per_10m,
    stalls_over_10s,
    report.link_died,
  );

  Ok(ScenarioResult {
    id: "S5_nat_flap_udp_qos".to_owned(),
    title: "5G NAT expiry / UDP QoS blackhole storm (60s, 80ms relay)".to_owned(),
    target: "low max_stall & low flap rate".to_owned(),
    iterations: ping_rtts.len(),
    latency,
    raw_samples_ms: ping_rtts,
    path_flaps,
    flaps_per_10m: Some((flaps_per_10m * 10.0).round() / 10.0),
    max_stall_ms,
    hang_count,
    notes: format!(
      "stalls>=3s={stalls_over_3s}, stalls>=10s={stalls_over_10s}, link_died={}",
      report.link_died
    ),
    details: json!({
      "duration_ms": report.duration_ms,
      "path_events": report.path_events,
      "pings": report.pings,
      "link_died": report.link_died,
    }),
  })
}

async fn run_s6_chaos_soak(exe: &Path, topo: &ChaosTopology, cfg: &RunConfig) -> Result<ScenarioResult> {
  topo.clear_client_blackhole()?;
  topo.set_direct_udp_blackhole(false)?;
  topo.set_gateway_mode(GwNet::Lan)?;
  topo.set_client_mode(ClientNet::Wifi)?;
  topo.set_5g_to_lan_blocked(true)?;
  topo.set_relay_rtt_ms(60)?;
  topo.set_5g_rtt_ms(20)?;

  let gw_home = tempfile::tempdir()?;
  let mut gw = GatewayProc::spawn(exe, gw_home.path(), RELAY_URL, cfg.verbose).await?;
  let mut client = ClientProc::spawn(exe, cfg.verbose).await?;
  let _ = client.start_node(RELAY_URL).await?;
  let pair_link = gw.open_pairing().await?;
  let mut addr = client.pair_link(pair_link).await?;
  let (_, updated) = client.connect(addr, 15_000).await?;
  addr = updated;
  let (ok, _, _) = client.ping(5_000).await?;
  anyhow::ensure!(ok, "S6 initial ping failed");

  let mut rng = StdRng::seed_from_u64(cfg.seed);
  let mut net_mode = ClientNet::Wifi;
  let mut samples = Vec::new();
  let mut cycle_logs = Vec::new();
  let mut hang_count = 0usize;
  let cycle_deadline_ms = 30_000u64;

  for cycle in 1..=cfg.soak_cycles {
    let kind: u8 = rng.random_range(0..5);
    let kind_name = match kind {
      0 => "short_bg_alive",
      1 => "short_bg_blackhole",
      2 => "long_bg_rebuild",
      3 => "interface_flap",
      _ => "udp_blackhole_pulse",
    };

    let (ok, elapsed_ms, note) = match kind {
      0 => {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let w = client.foreground_wake(&cfg.policy, cycle_deadline_ms).await?;
        (w.ok, w.elapsed_ms, format!("how={} path={:?}", w.how_recovered, w.final_path))
      }
      1 => {
        let (u, t) = topo.discover_client_sockets(client.pid)?;
        topo.blackhole_client_tuples(&u, &t)?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let w = client.foreground_wake(&cfg.policy, cycle_deadline_ms).await?;
        topo.clear_client_blackhole()?;
        (w.ok, w.elapsed_ms, format!("how={} u={:?} t={:?} path={:?}", w.how_recovered, u, t, w.final_path))
      }
      2 => {
        let t0 = Instant::now();
        let drop_ms = client.long_bg_drop(cfg.policy.await_close).await?;
        let rec = client.long_bg_reconnect(addr.clone(), RELAY_URL, cfg.policy.relay_dial_ms, 8_000).await?;
        if let Some(updated) = &rec.stored_addr {
          addr = updated.clone();
        }
        (
          rec.ok,
          t0.elapsed().as_millis() as u64,
          format!("drop={drop_ms}ms to_pong={}ms path={:?}", rec.time_to_pong_ms, rec.initial_path),
        )
      }
      3 => {
        net_mode = match net_mode {
          ClientNet::Wifi => ClientNet::Cellular5g,
          ClientNet::Cellular5g => ClientNet::Wifi,
        };
        let t0 = Instant::now();
        topo.set_client_mode(net_mode)?;
        let sw = t0.elapsed().as_millis() as u64;
        let w = client.network_switch_recover(&cfg.policy, cycle_deadline_ms).await?;
        (w.ok, sw + w.elapsed_ms, format!("net={net_mode:?} how={} path={:?}", w.how_recovered, w.final_path))
      }
      _ => {
        let (u, _) = topo.discover_client_sockets(client.pid)?;
        topo.blackhole_client_udp_only(&u)?;
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        let w = client.foreground_wake(&cfg.policy, cycle_deadline_ms).await?;
        topo.clear_client_blackhole()?;
        (w.ok, w.elapsed_ms, format!("how={} u={:?} path={:?}", w.how_recovered, u, w.final_path))
      }
    };

    eprintln!("[S6] cycle {cycle:02}/{:02} ({kind_name}): ok={ok} elapsed={elapsed_ms}ms ({note})", cfg.soak_cycles);
    samples.push(elapsed_ms);
    if !ok {
      hang_count += 1;
      // Recover harness cleanly so all 30 cycles run to completion.
      topo.clear_client_blackhole()?;
      net_mode = ClientNet::Wifi;
      topo.set_client_mode(net_mode)?;
      let _ = client.force_reset(RELAY_URL).await;
      let _ = client.connect(addr.clone(), 15_000).await;
    }
    cycle_logs.push(json!({
      "cycle": cycle,
      "kind": kind_name,
      "ok": ok,
      "elapsed_ms": elapsed_ms,
      "note": note,
    }));
  }

  topo.clear_client_blackhole()?;
  topo.set_client_mode(ClientNet::Wifi)?;
  client.stop().await;
  gw.stop().await;

  let latency = LatencySummary::from_samples(&samples);
  let slow_over_5s = samples.iter().filter(|&&ms| ms >= 5_000).count();
  let slow_over_15s = samples.iter().filter(|&&ms| ms >= 15_000).count();
  Ok(ScenarioResult {
    id: "S6_chaos_soak".to_owned(),
    title: format!("{}-cycle randomized chaos soak", cfg.soak_cycles),
    target: "0 hangs".to_owned(),
    iterations: cfg.soak_cycles,
    max_stall_ms: latency.max_ms,
    latency,
    raw_samples_ms: samples,
    path_flaps: 0,
    flaps_per_10m: None,
    hang_count,
    notes: format!("slow>=5s={slow_over_5s}, slow>=15s={slow_over_15s}"),
    details: json!({ "cycles": cycle_logs }),
  })
}
