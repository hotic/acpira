//! Linux network namespace topology and fault-injection controller for real-network chaos tests.
//!
//! Topology (all namespaces use the `acpira_chaos_` prefix and clean up on `Drop`):
//!   - `acpira_chaos_router`: IPv4 forwarding, LAN bridge (`lanbr` 10.10.1.1/24), 5G subnet
//!     (10.20.1.1/24 with MASQUERADE NAT), WAN-direct subnet (203.0.113.1/24), Relay subnet
//!     (198.51.100.1/24), `tc netem` latency shaping, and `CHAOS_UDP_BH` forward drop chain.
//!   - `acpira_chaos_relay`: `eth0` = 198.51.100.2/24 (hosts embedded `iroh-relay` on :3340).
//!   - `acpira_chaos_gw`: `eth0` = 10.10.1.100/24 (LAN), `wan0` = 203.0.113.10/24 (direct/WAN for S5).
//!   - `acpira_chaos_client`: `wlan0` = 10.10.1.2/24 (Wi-Fi), `wwan0` = 10.20.1.2/24 (5G),
//!     plus `CHAOS_BH` iptables/ip6tables chain for silent 5-tuple blackholing without IP changes.
//!
//! Interface names inside endpoint namespaces intentionally avoid `veth*` / `br-*` prefixes so
//! `acpira-gateway`'s `virtual_ips()` filter keeps real endpoint addresses in tickets and updates.

use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub const NS_ROUTER: &str = "acpira_chaos_router";
pub const NS_RELAY: &str = "acpira_chaos_relay";
pub const NS_GW: &str = "acpira_chaos_gw";
pub const NS_CLIENT: &str = "acpira_chaos_client";

pub const ALL_NS: [&str; 4] = [NS_ROUTER, NS_RELAY, NS_GW, NS_CLIENT];

pub const RELAY_PORT: u16 = 3340;
pub const RELAY_BIND: &str = "198.51.100.2:3340";
pub const RELAY_URL: &str = "http://198.51.100.2:3340/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientNet {
  Wifi,
  Cellular5g,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GwNet {
  Lan,
  WanDirect,
}

#[derive(Debug)]
pub struct ChaosTopology {
  active: bool,
}

impl ChaosTopology {
  /// Tear down any leftover `acpira_chaos_*` namespaces and build a fresh topology.
  pub fn setup() -> Result<Self> {
    cleanup_all_namespaces();

    for ns in ALL_NS {
      run_cmd("ip", &["netns", "add", ns])?;
      ns_cmd(ns, "ip", &["link", "set", "lo", "up"])?;
    }

    // Create veth pairs in the router namespace and move endpoint ends into target namespaces.
    // Endpoint ends are named eth0/wan0/wlan0/wwan0 so gateway `virtual_ips()` does not filter them.
    create_link(NS_ROUTER, "r_gw_lan", NS_GW, "eth0")?;
    create_link(NS_ROUTER, "r_cli_wifi", NS_CLIENT, "wlan0")?;
    create_link(NS_ROUTER, "r_cli_5g", NS_CLIENT, "wwan0")?;
    create_link(NS_ROUTER, "r_gw_wan", NS_GW, "wan0")?;
    create_link(NS_ROUTER, "r_rel", NS_RELAY, "eth0")?;

    // Router: IPv4 forwarding + LAN bridge + subnet IPs + MASQUERADE NAT.
    ns_cmd(NS_ROUTER, "sysctl", &["-q", "-w", "net.ipv4.ip_forward=1"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "add", "lanbr", "type", "bridge"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "r_gw_lan", "master", "lanbr"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "r_cli_wifi", "master", "lanbr"])?;
    ns_cmd(NS_ROUTER, "ip", &["addr", "add", "10.10.1.1/24", "dev", "lanbr"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "lanbr", "up"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "r_gw_lan", "up"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "r_cli_wifi", "up"])?;

    ns_cmd(NS_ROUTER, "ip", &["addr", "add", "10.20.1.1/24", "dev", "r_cli_5g"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "r_cli_5g", "up"])?;

    ns_cmd(NS_ROUTER, "ip", &["addr", "add", "203.0.113.1/24", "dev", "r_gw_wan"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "r_gw_wan", "up"])?;

    ns_cmd(NS_ROUTER, "ip", &["addr", "add", "198.51.100.1/24", "dev", "r_rel"])?;
    ns_cmd(NS_ROUTER, "ip", &["link", "set", "r_rel", "up"])?;

    // Dedicated router chains for deterministic chaos toggling.
    ns_cmd(NS_ROUTER, "iptables", &["-N", "CHAOS_5G_LAN"])?;
    ns_cmd(NS_ROUTER, "iptables", &["-I", "FORWARD", "1", "-j", "CHAOS_5G_LAN"])?;
    ns_cmd(NS_ROUTER, "iptables", &["-N", "CHAOS_UDP_BH"])?;
    ns_cmd(NS_ROUTER, "iptables", &["-I", "FORWARD", "1", "-j", "CHAOS_UDP_BH"])?;

    // Real NAT MASQUERADE for 5G client (and LAN -> Relay), plus stateful CGNAT firewall
    // blocking unsolicited inbound packets to the 5G phone's private 10.20.1.0/24 IP.
    ns_cmd(NS_ROUTER, "iptables", &["-A", "FORWARD", "-s", "203.0.113.0/24", "-d", "10.20.1.0/24", "-m", "conntrack", "--ctstate", "NEW", "-j", "DROP"])?;
    ns_cmd(NS_ROUTER, "iptables", &["-t", "nat", "-A", "POSTROUTING", "-s", "10.20.1.0/24", "-o", "r_rel", "-j", "MASQUERADE"])?;
    ns_cmd(NS_ROUTER, "iptables", &["-t", "nat", "-A", "POSTROUTING", "-s", "10.20.1.0/24", "-o", "r_gw_wan", "-j", "MASQUERADE"])?;
    ns_cmd(NS_ROUTER, "iptables", &["-t", "nat", "-A", "POSTROUTING", "-s", "10.10.1.0/24", "-o", "r_rel", "-j", "MASQUERADE"])?;

    // Relay namespace.
    ns_cmd(NS_RELAY, "ip", &["addr", "add", "198.51.100.2/24", "dev", "eth0"])?;
    ns_cmd(NS_RELAY, "ip", &["link", "set", "eth0", "up"])?;
    ns_cmd(NS_RELAY, "ip", &["route", "replace", "default", "via", "198.51.100.1", "dev", "eth0"])?;

    // Client blackhole chains (v4 + v6) so silent 5-tuple drops flush cleanly with one command.
    ns_cmd(NS_CLIENT, "iptables", &["-N", "CHAOS_BH"])?;
    ns_cmd(NS_CLIENT, "iptables", &["-I", "OUTPUT", "1", "-j", "CHAOS_BH"])?;
    ns_cmd(NS_CLIENT, "iptables", &["-I", "INPUT", "1", "-j", "CHAOS_BH"])?;
    let _ = ns_cmd(NS_CLIENT, "ip6tables", &["-N", "CHAOS_BH"]);
    let _ = ns_cmd(NS_CLIENT, "ip6tables", &["-I", "OUTPUT", "1", "-j", "CHAOS_BH"]);
    let _ = ns_cmd(NS_CLIENT, "ip6tables", &["-I", "INPUT", "1", "-j", "CHAOS_BH"]);

    let topo = Self { active: true };
    topo.set_gateway_mode(GwNet::Lan)?;
    topo.set_client_mode(ClientNet::Wifi)?;
    topo.set_5g_to_lan_blocked(true)?;
    Ok(topo)
  }

  /// Configure Client <-> Gateway end-to-end RTT through the relay (4 link crossings per RTT).
  pub fn set_relay_rtt_ms(&self, end_to_end_rtt_ms: u32) -> Result<()> {
    if end_to_end_rtt_ms == 0 {
      let _ = ns_cmd(NS_ROUTER, "tc", &["qdisc", "del", "dev", "r_rel", "root"]);
      let _ = ns_cmd(NS_RELAY, "tc", &["qdisc", "del", "dev", "eth0", "root"]);
      return Ok(());
    }
    let one_hop_ms = (end_to_end_rtt_ms / 4).max(1);
    let delay = format!("{one_hop_ms}ms");
    ns_cmd(NS_ROUTER, "tc", &["qdisc", "replace", "dev", "r_rel", "root", "netem", "delay", &delay])?;
    ns_cmd(NS_RELAY, "tc", &["qdisc", "replace", "dev", "eth0", "root", "netem", "delay", &delay])?;
    Ok(())
  }

  /// Configure 5G access link RTT (2 crossings per RTT).
  pub fn set_5g_rtt_ms(&self, rtt_ms: u32) -> Result<()> {
    if rtt_ms == 0 {
      let _ = ns_cmd(NS_ROUTER, "tc", &["qdisc", "del", "dev", "r_cli_5g", "root"]);
      let _ = ns_cmd(NS_CLIENT, "tc", &["qdisc", "del", "dev", "wwan0", "root"]);
      return Ok(());
    }
    let half = (rtt_ms / 2).max(1);
    let delay = format!("{half}ms");
    ns_cmd(NS_ROUTER, "tc", &["qdisc", "replace", "dev", "r_cli_5g", "root", "netem", "delay", &delay])?;
    ns_cmd(NS_CLIENT, "tc", &["qdisc", "replace", "dev", "wwan0", "root", "netem", "delay", &delay])?;
    Ok(())
  }

  /// Switch client between home Wi-Fi (`10.10.1.2/24`) and 5G (`10.20.1.2/24` behind NAT).
  pub fn set_client_mode(&self, mode: ClientNet) -> Result<()> {
    match mode {
      ClientNet::Wifi => {
        ns_cmd(NS_CLIENT, "ip", &["link", "set", "wwan0", "down"])?;
        let _ = ns_cmd(NS_CLIENT, "ip", &["addr", "flush", "dev", "wwan0"]);
        ns_cmd(NS_CLIENT, "ip", &["addr", "replace", "10.10.1.2/24", "dev", "wlan0"])?;
        ns_cmd(NS_CLIENT, "ip", &["link", "set", "wlan0", "up"])?;
        ns_cmd(NS_CLIENT, "ip", &["route", "replace", "default", "via", "10.10.1.1", "dev", "wlan0"])?;
      }
      ClientNet::Cellular5g => {
        ns_cmd(NS_CLIENT, "ip", &["link", "set", "wlan0", "down"])?;
        let _ = ns_cmd(NS_CLIENT, "ip", &["addr", "flush", "dev", "wlan0"]);
        ns_cmd(NS_CLIENT, "ip", &["addr", "replace", "10.20.1.2/24", "dev", "wwan0"])?;
        ns_cmd(NS_CLIENT, "ip", &["link", "set", "wwan0", "up"])?;
        ns_cmd(NS_CLIENT, "ip", &["route", "replace", "default", "via", "10.20.1.1", "dev", "wwan0"])?;
      }
    }
    Ok(())
  }

  /// Switch gateway between LAN (`10.10.1.100/24`) and routed WAN-direct (`203.0.113.10/24` for S5).
  pub fn set_gateway_mode(&self, mode: GwNet) -> Result<()> {
    match mode {
      GwNet::Lan => {
        ns_cmd(NS_GW, "ip", &["link", "set", "wan0", "down"])?;
        let _ = ns_cmd(NS_GW, "ip", &["addr", "flush", "dev", "wan0"]);
        ns_cmd(NS_GW, "ip", &["addr", "replace", "10.10.1.100/24", "dev", "eth0"])?;
        ns_cmd(NS_GW, "ip", &["link", "set", "eth0", "up"])?;
        ns_cmd(NS_GW, "ip", &["route", "replace", "default", "via", "10.10.1.1", "dev", "eth0"])?;
      }
      GwNet::WanDirect => {
        ns_cmd(NS_GW, "ip", &["link", "set", "eth0", "down"])?;
        let _ = ns_cmd(NS_GW, "ip", &["addr", "flush", "dev", "eth0"]);
        ns_cmd(NS_GW, "ip", &["addr", "replace", "203.0.113.10/24", "dev", "wan0"])?;
        ns_cmd(NS_GW, "ip", &["link", "set", "wan0", "up"])?;
        ns_cmd(NS_GW, "ip", &["route", "replace", "default", "via", "203.0.113.1", "dev", "wan0"])?;
      }
    }
    Ok(())
  }

  /// Block direct 5G -> LAN routing (reproduces real home router NAT firewall on S4 Wi-Fi -> 5G).
  pub fn set_5g_to_lan_blocked(&self, blocked: bool) -> Result<()> {
    ns_cmd(NS_ROUTER, "iptables", &["-F", "CHAOS_5G_LAN"])?;
    if blocked {
      ns_cmd(NS_ROUTER, "iptables", &["-A", "CHAOS_5G_LAN", "-s", "10.20.1.0/24", "-d", "10.10.1.0/24", "-j", "DROP"])?;
      ns_cmd(NS_ROUTER, "iptables", &["-A", "CHAOS_5G_LAN", "-s", "10.10.1.0/24", "-d", "10.20.1.0/24", "-j", "DROP"])?;
    }
    Ok(())
  }

  /// Drop/restore direct UDP between 5G client and WAN-direct gateway while keeping Relay TCP clean (S5).
  pub fn set_direct_udp_blackhole(&self, blocked: bool) -> Result<()> {
    ns_cmd(NS_ROUTER, "iptables", &["-F", "CHAOS_UDP_BH"])?;
    if blocked {
      ns_cmd(NS_ROUTER, "iptables", &["-A", "CHAOS_UDP_BH", "-p", "udp", "-s", "10.20.1.0/24", "-d", "203.0.113.0/24", "-j", "DROP"])?;
      ns_cmd(NS_ROUTER, "iptables", &["-A", "CHAOS_UDP_BH", "-p", "udp", "-s", "203.0.113.0/24", "-d", "10.20.1.0/24", "-j", "DROP"])?;
    }
    Ok(())
  }

  /// Inspect the client namespace for all UDP ports and established Relay TCP ports owned by `client_pid`.
  pub fn discover_client_sockets(&self, client_pid: u32) -> Result<(Vec<u16>, Vec<u16>)> {
    let pid_needle = format!("pid={client_pid},");
    let udp_out = ns_cmd_output(NS_CLIENT, "ss", &["-H", "-u", "-a", "-n", "-p"])?;
    let mut udp_ports = Vec::new();
    for line in udp_out.lines() {
      if !line.contains(&pid_needle) {
        continue;
      }
      // `ss -H -u -a -n -p`: col 0=State, 1=Recv-Q, 2=Send-Q, 3=LocalAddr:Port, 4=PeerAddr:Port
      if let Some(port) = extract_local_port(line, 3) {
        udp_ports.push(port);
      }
    }
    udp_ports.sort_unstable();
    udp_ports.dedup();

    let tcp_out = ns_cmd_output(NS_CLIENT, "ss", &["-H", "-t", "-n", "-p", "state", "established"])?;
    let mut tcp_ports = Vec::new();
    let relay_suffix = format!(":{RELAY_PORT}");
    for line in tcp_out.lines() {
      if !line.contains(&pid_needle) || !line.contains(&relay_suffix) {
        continue;
      }
      // `ss -H -t -n -p state established` omits State: col 0=Recv-Q, 1=Send-Q, 2=LocalAddr:Port
      if let Some(port) = extract_local_port(line, 2) {
        tcp_ports.push(port);
      }
    }
    tcp_ports.sort_unstable();
    tcp_ports.dedup();
    Ok((udp_ports, tcp_ports))
  }

  /// Silently DROP the client's existing UDP 5-tuples and Relay TCP 5-tuples without changing IP/link state.
  pub fn blackhole_client_tuples(&self, udp_ports: &[u16], tcp_ports: &[u16]) -> Result<()> {
    self.clear_client_blackhole()?;
    for &p in udp_ports {
      let ps = p.to_string();
      ns_cmd(NS_CLIENT, "iptables", &["-A", "CHAOS_BH", "-p", "udp", "--sport", &ps, "-j", "DROP"])?;
      ns_cmd(NS_CLIENT, "iptables", &["-A", "CHAOS_BH", "-p", "udp", "--dport", &ps, "-j", "DROP"])?;
      let _ = ns_cmd(NS_CLIENT, "ip6tables", &["-A", "CHAOS_BH", "-p", "udp", "--sport", &ps, "-j", "DROP"]);
      let _ = ns_cmd(NS_CLIENT, "ip6tables", &["-A", "CHAOS_BH", "-p", "udp", "--dport", &ps, "-j", "DROP"]);
    }
    let rport = RELAY_PORT.to_string();
    for &p in tcp_ports {
      let ps = p.to_string();
      ns_cmd(NS_CLIENT, "iptables", &["-A", "CHAOS_BH", "-p", "tcp", "--sport", &ps, "--dport", &rport, "-j", "DROP"])?;
      ns_cmd(NS_CLIENT, "iptables", &["-A", "CHAOS_BH", "-p", "tcp", "--sport", &rport, "--dport", &ps, "-j", "DROP"])?;
    }
    Ok(())
  }

  /// Drop only client UDP on the current LAN/direct path while leaving Relay TCP untouched (used in S6).
  pub fn blackhole_client_udp_only(&self, udp_ports: &[u16]) -> Result<()> {
    self.clear_client_blackhole()?;
    for &p in udp_ports {
      let ps = p.to_string();
      ns_cmd(NS_CLIENT, "iptables", &["-A", "CHAOS_BH", "-p", "udp", "--sport", &ps, "-j", "DROP"])?;
      ns_cmd(NS_CLIENT, "iptables", &["-A", "CHAOS_BH", "-p", "udp", "--dport", &ps, "-j", "DROP"])?;
    }
    Ok(())
  }

  /// Remove all client-side 5-tuple blackhole rules.
  pub fn clear_client_blackhole(&self) -> Result<()> {
    ns_cmd(NS_CLIENT, "iptables", &["-F", "CHAOS_BH"])?;
    let _ = ns_cmd(NS_CLIENT, "ip6tables", &["-F", "CHAOS_BH"]);
    Ok(())
  }
}

impl Drop for ChaosTopology {
  fn drop(&mut self) {
    if self.active {
      cleanup_all_namespaces();
      self.active = false;
    }
  }
}

pub fn cleanup_all_namespaces() {
  for ns in ALL_NS {
    let _ = Command::new("ip").args(["netns", "del", ns]).stdout(Stdio::null()).stderr(Stdio::null()).status();
  }
}

/// Extract the port number from the `col`-th whitespace column of `ss -H` output (`addr:port`).
fn extract_local_port(line: &str, col: usize) -> Option<u16> {
  let token = line.split_whitespace().nth(col)?;
  let (_, port_str) = token.rsplit_once(':')?;
  port_str.parse::<u16>().ok()
}

fn create_link(ns_a: &str, if_a: &str, ns_b: &str, if_b: &str) -> Result<()> {
  // Create veth pair inside `ns_a`, then move `if_b` into `ns_b`.
  ns_cmd(ns_a, "ip", &["link", "add", if_a, "type", "veth", "peer", "name", if_b, "netns", ns_b])
}

fn run_cmd(prog: &str, args: &[&str]) -> Result<()> {
  let out = Command::new(prog).args(args).output().with_context(|| format!("spawn {prog} {args:?}"))?;
  if !out.status.success() {
    bail!("{prog} {args:?} failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
  }
  Ok(())
}

fn ns_cmd(ns: &str, prog: &str, args: &[&str]) -> Result<()> {
  let mut full = Vec::with_capacity(args.len() + 3);
  full.extend_from_slice(&["netns", "exec", ns, prog]);
  full.extend_from_slice(args);
  run_cmd("ip", &full)
}

fn ns_cmd_output(ns: &str, prog: &str, args: &[&str]) -> Result<String> {
  let mut full = Vec::with_capacity(args.len() + 3);
  full.extend_from_slice(&["netns", "exec", ns, prog]);
  full.extend_from_slice(args);
  let out = Command::new("ip").args(&full).output().with_context(|| format!("spawn ip {full:?}"))?;
  if !out.status.success() {
    bail!("ip {full:?} failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
  }
  Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
