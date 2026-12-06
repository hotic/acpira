//! JSON-line IPC messages between the chaos orchestrator and child processes
//! running inside isolated Linux network namespaces (`relay`, `gateway`, `client`).

use acpira_mobile::{ComputerAddr, LinkPath, RelayToken};
use serde::{Deserialize, Serialize};

/// Mirror of `acpira_mobile::LinkPath` with stable lowercase JSON tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PathLabel {
  Lan,
  Tailscale,
  Direct,
  Relay,
}

impl From<LinkPath> for PathLabel {
  fn from(p: LinkPath) -> Self {
    match p {
      LinkPath::Lan => Self::Lan,
      LinkPath::Tailscale => Self::Tailscale,
      LinkPath::Direct => Self::Direct,
      LinkPath::Relay => Self::Relay,
    }
  }
}

impl std::fmt::Display for PathLabel {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Lan => write!(f, "lan"),
      Self::Tailscale => write!(f, "tailscale"),
      Self::Direct => write!(f, "direct"),
      Self::Relay => write!(f, "relay"),
    }
  }
}

/// Serializable form of `acpira_mobile::ComputerAddr` persisted by the phone app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAddr {
  pub id: String,
  pub relay: Option<String>,
  pub addrs: Vec<String>,
  #[serde(default)]
  pub relay_tokens: Vec<StoredRelayToken>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRelayToken {
  pub url: String,
  pub token: String,
}

impl StoredAddr {
  pub fn to_computer_addr(&self) -> ComputerAddr {
    ComputerAddr {
      id: self.id.clone(),
      relay: self.relay.clone(),
      addrs: self.addrs.clone(),
      relay_tokens: self
        .relay_tokens
        .iter()
        .map(|t| RelayToken { url: t.url.clone(), token: t.token.clone() })
        .collect(),
    }
  }
}

/// Configurable client foreground/background/network recovery policy.
/// Defaults match the unmodified iOS/Android `RemotePairingService` + `PairingModel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyConfig {
  /// Policy preset name recorded in reports (e.g. "current", "fast", "custom").
  pub name: String,
  /// Probe timeout on short-background foreground wake (`RELAY_PROBE_MS = 15_000` before R1; `1_500` in final mobile policy).
  pub fg_probe_ms: u64,
  /// Probe timeout on network interface/gateway switch (`RELAY_PROBE_MS = 15_000` before R1; `4_000` in R1).
  #[serde(default = "default_net_probe_ms")]
  pub net_probe_ms: u64,
  /// Initial dial timeout when last known path was LAN (`LAN_PROBE_MS = 3_000`).
  pub lan_dial_ms: u64,
  /// Dial timeout when reaching via relay or unknown path (`RELAY_PROBE_MS = 15_000`).
  pub relay_dial_ms: u64,
  /// Wait before the first quick redial (`QUICK_REDIALS_MS[0] = 300` before R1; `0` on `resumeFromForeground` in R1).
  pub redial_delay_ms: u64,
  /// Whether rebuilding a node awaits `node.close()` first (true before R1; false fire-and-forget in R1).
  pub await_close: bool,
  /// When the live probe fails, immediately detach/rebuild the node instead of redialing on the old node first.
  pub rebuild_on_probe_fail: bool,
  /// Optional parallel fresh-node race delay (ms): if the live probe has not answered by
  /// this threshold, start a fresh node in parallel.
  pub race_fresh_node_ms: Option<u64>,
}

fn default_net_probe_ms() -> u64 {
  15_000
}

impl PolicyConfig {
  /// Exact reproduction of pre-Round-1 iOS (`RemotePairingService.swift`) and Android (`RemotePairingService.kt`).
  pub fn current() -> Self {
    Self {
      name: "current".to_owned(),
      fg_probe_ms: 15_000,
      net_probe_ms: 15_000,
      lan_dial_ms: 3_000,
      relay_dial_ms: 15_000,
      redial_delay_ms: 300,
      await_close: true,
      rebuild_on_probe_fail: false,
      race_fresh_node_ms: None,
    }
  }

  /// Exact reproduction of the refined mobile policy shipped in iOS/Android/Harmony `RemotePairingService` + `PairingModel`.
  pub fn fast() -> Self {
    Self {
      name: "fast".to_owned(),
      fg_probe_ms: 1_500,
      net_probe_ms: 4_000,
      lan_dial_ms: 3_000,
      relay_dial_ms: 15_000,
      redial_delay_ms: 0,
      await_close: false,
      rebuild_on_probe_fail: true,
      race_fresh_node_ms: None,
    }
  }
}

/// Printed once by `relay` role when the embedded `iroh-relay` server is listening.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayReady {
  pub url: String,
  pub bind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum GatewayCmd {
  OpenPairing,
  Info,
  Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GatewayReply {
  Ready {
    id: String,
    addrs: Vec<String>,
    bound_ports: Vec<u16>,
    relay: Option<String>,
    relay_connected: bool,
  },
  Pairing {
    link: String,
    id: String,
    addrs: Vec<String>,
    bound_ports: Vec<u16>,
  },
  Info {
    id: String,
    addrs: Vec<String>,
    bound_ports: Vec<u16>,
    relay: Option<String>,
    relay_connected: bool,
    /// Path transitions logged by the gateway since start (e.g. `["relay", "lan"]`).
    #[serde(default)]
    observed_paths: Vec<String>,
  },
  Stopped,
  Error {
    message: String,
  },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ClientCmd {
  StartNode {
    relay_url: String,
  },
  PairLink {
    link: String,
    within_ms: u64,
  },
  Connect {
    addr: StoredAddr,
    within_ms: u64,
  },
  Ping {
    within_ms: u64,
  },
  ForegroundWake {
    policy: PolicyConfig,
    deadline_ms: u64,
  },
  NetworkSwitchRecover {
    policy: PolicyConfig,
    deadline_ms: u64,
  },
  LongBgDrop {
    await_close: bool,
  },
  LongBgReconnect {
    addr: StoredAddr,
    relay_url: String,
    dial_within_ms: u64,
    ping_within_ms: u64,
  },
  StartStorm {
    interval_ms: u64,
    ping_timeout_ms: u64,
  },
  StopStorm,
  NetworkChanged,
  State,
  ForceReset {
    relay_url: String,
  },
  Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WakeOutcome {
  pub ok: bool,
  pub elapsed_ms: u64,
  pub how_recovered: String,
  pub probe_ms: Option<u64>,
  pub close_ms: Option<u64>,
  pub dial_ms: Option<u64>,
  pub pong_rtt_ms: Option<u64>,
  pub final_path: Option<PathLabel>,
  pub node_rebuilt: bool,
  pub probe_timed_out: bool,
  pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconnectOutcome {
  pub ok: bool,
  pub time_to_link_ms: u64,
  pub time_to_pong_ms: u64,
  pub first_ping_rtt_ms: Option<u64>,
  pub initial_path: Option<PathLabel>,
  pub settled_path: Option<PathLabel>,
  pub stored_addr: Option<StoredAddr>,
  pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PingSample {
  pub seq: u64,
  pub sent_at_ms: u64,
  pub rtt_ms: u64,
  pub ok: bool,
  pub path_before: Option<PathLabel>,
  pub path_after: Option<PathLabel>,
  pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathTransition {
  pub at_ms: u64,
  pub path: PathLabel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StormReport {
  pub duration_ms: u64,
  pub pings: Vec<PingSample>,
  pub path_events: Vec<PathTransition>,
  pub link_died: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClientReply {
  Ready {
    pid: u32,
  },
  NodeStarted {
    id: String,
    relay_connected: bool,
    took_ms: u64,
  },
  Paired {
    addr: StoredAddr,
    took_ms: u64,
  },
  Connected {
    path: Option<PathLabel>,
    took_ms: u64,
    stored_addr: Option<StoredAddr>,
  },
  Pong {
    ok: bool,
    rtt_ms: u64,
    path: Option<PathLabel>,
    error: Option<String>,
  },
  Wake(WakeOutcome),
  Dropped {
    close_ms: u64,
  },
  Reconnected(ReconnectOutcome),
  StormStarted,
  Storm(StormReport),
  State {
    pid: u32,
    has_node: bool,
    relay_connected: bool,
    has_link: bool,
    current_path: Option<PathLabel>,
    last_path: Option<PathLabel>,
    stored_addr: Option<StoredAddr>,
  },
  Ack,
  Error {
    message: String,
  },
}
