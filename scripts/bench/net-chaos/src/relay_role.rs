//! Real embedded `iroh-relay` server running inside the dedicated `acpira_chaos_relay` netns.

use std::io::Write;
use std::net::SocketAddr;

use anyhow::{Context, Result, anyhow};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::protocol::RelayReady;

pub async fn run(bind: SocketAddr) -> Result<()> {
  let mut cfg = ServerConfig::default();
  cfg.relay = Some(RelayConfig::new(bind));

  let server = Server::spawn(cfg).await.map_err(|e| anyhow!("spawn iroh-relay on {bind}: {e}"))?;
  let http_addr = server.http_addr().ok_or_else(|| anyhow!("iroh-relay started without http_addr"))?;
  let url = format!("http://{http_addr}/");

  let ready = RelayReady { url, bind: http_addr.to_string() };
  let line = serde_json::to_string(&ready)?;
  {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}")?;
    stdout.flush()?;
  }

  // Stay alive until the orchestrator closes stdin or sends SIGTERM/SIGINT.
  let mut stdin = BufReader::new(tokio::io::stdin()).lines();
  tokio::select! {
    _ = async {
      while let Ok(Some(line)) = stdin.next_line().await {
        if line.trim() == "stop" {
          break;
        }
      }
    } => {}
    _ = tokio::signal::ctrl_c() => {}
  }

  server.shutdown().await.context("shutdown iroh-relay")?;
  Ok(())
}
