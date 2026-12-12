//! Real `acpira-gateway` server running inside the `acpira_chaos_gw` network namespace.
//! Uses a persistent `--home` directory so restarts keep the same `identity.key` and `devices.json`
//! while exercising real UDP socket binding and port changes.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acpira_gateway::gateway::{Gateway, Opts};
use acpira_net::endpoint::{self, Relays};
use acpira_shared::sidecar::SIDECAR_PROTOCOL_VERSION;
use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use crate::protocol::{GatewayCmd, GatewayReply};

/// Minimal mock engine that answers `hello` with `helloOk` and keeps the wire open
/// so `acpira-gateway`'s real `bridge::run` serves `Control::Ping`/`Pong` and envelopes.
fn mock_engine() -> acpira_gateway::engine::Link {
  Arc::new(|_| {
    let (to_tx, mut to_rx) = mpsc::unbounded_channel::<String>();
    let (from_tx, from_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
      while let Some(line) = to_rx.recv().await {
        if let Ok(v) = serde_json::from_str::<Value>(&line)
          && v["type"] == "hello"
        {
          let req_id = v["requestId"].as_str().unwrap_or("h1");
          let reply = json!({
            "type": "helloOk",
            "requestId": req_id,
            "protocolVersion": SIDECAR_PROTOCOL_VERSION,
            "serverVersion": "chaos-bench",
          });
          let _ = from_tx.send(reply.to_string());
        }
      }
      let _ = from_tx.send(String::new());
    });
    (to_tx, from_rx)
  })
}

fn write_reply(reply: &GatewayReply) -> Result<()> {
  let line = serde_json::to_string(reply)?;
  let mut stdout = std::io::stdout().lock();
  writeln!(stdout, "{line}")?;
  stdout.flush()?;
  Ok(())
}

fn bound_ports(gw: &Gateway) -> Vec<u16> {
  let mut ports: Vec<u16> = gw.endpoint().bound_sockets().into_iter().map(|s| s.port()).collect();
  ports.sort_unstable();
  ports.dedup();
  ports
}

fn gateway_addrs(gw: &Gateway) -> (Option<String>, Vec<String>) {
  let (relay, addrs) = endpoint::reachable_at(gw.endpoint());
  (relay.map(|r| r.to_string()), addrs.into_iter().map(|a| a.to_string()).collect())
}

pub async fn run(home: PathBuf, relay_url: String) -> Result<()> {
  let relays = Relays::Custom {
    urls: vec![relay_url],
    token: None,
    tokens: Default::default(),
    fallback: false,
  };
  let observed_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
  let paths_for_log = observed_paths.clone();
  let gw = Gateway::start(Opts {
    home,
    engine: mock_engine(),
    relays: Some(relays),
    plugin_relays: vec![],
    bind: None,
    ssh: None,
    log: Arc::new(move |msg: &str| {
      eprintln!("[gateway] {msg}");
      // Capture gateway-observed path selections (e.g. "chaos-phone: path relay, rtt 123 ms").
      if let Some((_, rest)) = msg.split_once(": path ") {
        let kind = rest.split([',', ' ']).next().unwrap_or("").trim();
        if !kind.is_empty()
          && let Ok(mut list) = paths_for_log.lock()
        {
          list.push(kind.to_owned());
        }
      }
    }),
  })
  .await?;

  // Wait for the gateway endpoint to connect to the local iroh-relay.
  let online = endpoint::online(gw.endpoint(), Duration::from_secs(10)).await;
  let (relay, addrs) = gateway_addrs(&gw);
  write_reply(&GatewayReply::Ready {
    id: gw.endpoint().id().to_string(),
    addrs,
    bound_ports: bound_ports(&gw),
    relay,
    relay_connected: online && gw.relay_up(),
  })?;

  let mut lines = BufReader::new(tokio::io::stdin()).lines();
  while let Ok(Some(line)) = lines.next_line().await {
    let trimmed = line.trim();
    if trimmed.is_empty() {
      continue;
    }
    let cmd: GatewayCmd = match serde_json::from_str(trimmed) {
      Ok(c) => c,
      Err(e) => {
        write_reply(&GatewayReply::Error { message: format!("bad command: {e}") })?;
        continue;
      }
    };
    match cmd {
      GatewayCmd::OpenPairing => {
        let pairing = gw.open_pairing();
        let (_, addrs) = gateway_addrs(&gw);
        write_reply(&GatewayReply::Pairing {
          link: pairing.link,
          id: gw.endpoint().id().to_string(),
          addrs,
          bound_ports: bound_ports(&gw),
        })?;
      }
      GatewayCmd::Info => {
        let (relay, addrs) = gateway_addrs(&gw);
        let paths = observed_paths.lock().map(|g| g.clone()).unwrap_or_default();
        write_reply(&GatewayReply::Info {
          id: gw.endpoint().id().to_string(),
          addrs,
          bound_ports: bound_ports(&gw),
          relay,
          relay_connected: gw.relay_up(),
          observed_paths: paths,
        })?;
      }
      GatewayCmd::Stop => {
        gw.stop().await;
        write_reply(&GatewayReply::Stopped)?;
        return Ok(());
      }
    }
  }

  gw.stop().await;
  Ok(())
}
