//! Real-network connection chaos benchmark for Acpira's paired mobile stack
//! (`acpira-net`, `acpira-gateway`, `acpira-mobile`, and the locked iroh stack).

mod client_role;
mod gateway_role;
mod netns;
mod protocol;
mod relay_role;
mod scenarios;
mod stats;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

use crate::protocol::PolicyConfig;
use crate::scenarios::RunConfig;
use crate::stats::BenchReport;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PolicyPreset {
  Current,
  Fast,
}

#[derive(Debug, Parser)]
#[command(name = "acpira-net-chaos", about = "Real-network Linux netns chaos benchmark for Acpira mobile/gateway")]
struct Cli {
  #[command(subcommand)]
  command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
  /// Run the full chaos benchmark suite across isolated Linux network namespaces (requires root).
  Run {
    /// Policy preset: `current` reproduces unmodified iOS/Android (`RELAY_PROBE_MS=15000`, `await close()`).
    #[arg(long, value_enum, default_value_t = PolicyPreset::Current)]
    policy: PolicyPreset,
    /// Override short-background foreground probe timeout (ms).
    #[arg(long)]
    fg_probe_ms: Option<u64>,
    /// Override network-switch live probe timeout (ms).
    #[arg(long)]
    net_probe_ms: Option<u64>,
    /// Override LAN dial timeout (ms).
    #[arg(long)]
    lan_dial_ms: Option<u64>,
    /// Override Relay dial timeout (ms).
    #[arg(long)]
    relay_dial_ms: Option<u64>,
    /// Override quick redial delay (ms).
    #[arg(long)]
    redial_delay_ms: Option<u64>,
    /// Override whether node rebuild awaits `node.close()` before binding a new endpoint.
    #[arg(long)]
    await_close: Option<bool>,
    /// Override whether foreground probe failure immediately rebuilds the node.
    #[arg(long)]
    rebuild_on_probe_fail: Option<bool>,
    /// Enable parallel fresh-node race after this delay (ms); 0 disables.
    #[arg(long)]
    race_fresh_node_ms: Option<u64>,
    /// Iterations per scenario for S1–S4.
    #[arg(long, default_value_t = 5)]
    iters: usize,
    /// Randomized soak cycles for S6.
    #[arg(long, default_value_t = 30)]
    soak_cycles: usize,
    /// Storm window duration in seconds for S5.
    #[arg(long, default_value_t = 60)]
    storm_secs: u64,
    /// Deterministic RNG seed for S6.
    #[arg(long, default_value_t = 42)]
    seed: u64,
    /// Comma-separated subset of scenarios (e.g. `S1,S2,S5`); omit to run all S1–S6.
    #[arg(long, value_delimiter = ',')]
    scenarios: Vec<String>,
    /// Write structured JSON report to this path.
    #[arg(long)]
    json_out: Option<PathBuf>,
    /// Write Markdown scorecard table to this path.
    #[arg(long)]
    md_out: Option<PathBuf>,
    /// Forward gateway/client/relay stderr logs.
    #[arg(long, default_value_t = false)]
    verbose: bool,
  },
  /// Internal subcommand: run embedded `iroh-relay` inside `acpira_chaos_relay`.
  Relay {
    #[arg(long)]
    bind: SocketAddr,
  },
  /// Internal subcommand: run real `acpira-gateway` inside `acpira_chaos_gw`.
  Gateway {
    #[arg(long)]
    home: PathBuf,
    #[arg(long)]
    relay_url: String,
  },
  /// Internal subcommand: run real `acpira-mobile` client inside `acpira_chaos_client`.
  Client,
  /// Clean up any lingering `acpira_chaos_*` network namespaces.
  Cleanup,
}

#[tokio::main]
async fn main() -> Result<()> {
  let cli = Cli::parse();
  match cli.command {
    Cmd::Relay { bind } => relay_role::run(bind).await,
    Cmd::Gateway { home, relay_url } => gateway_role::run(home, relay_url).await,
    Cmd::Client => client_role::run().await,
    Cmd::Cleanup => {
      netns::cleanup_all_namespaces();
      Ok(())
    }
    Cmd::Run {
      policy,
      fg_probe_ms,
      net_probe_ms,
      lan_dial_ms,
      relay_dial_ms,
      redial_delay_ms,
      await_close,
      rebuild_on_probe_fail,
      race_fresh_node_ms,
      iters,
      soak_cycles,
      storm_secs,
      seed,
      scenarios,
      json_out,
      md_out,
      verbose,
    } => {
      let mut pol = match policy {
        PolicyPreset::Current => PolicyConfig::current(),
        PolicyPreset::Fast => PolicyConfig::fast(),
      };
      let mut customized = false;
      if let Some(v) = fg_probe_ms {
        pol.fg_probe_ms = v;
        customized = true;
      }
      if let Some(v) = net_probe_ms {
        pol.net_probe_ms = v;
        customized = true;
      }
      if let Some(v) = lan_dial_ms {
        pol.lan_dial_ms = v;
        customized = true;
      }
      if let Some(v) = relay_dial_ms {
        pol.relay_dial_ms = v;
        customized = true;
      }
      if let Some(v) = redial_delay_ms {
        pol.redial_delay_ms = v;
        customized = true;
      }
      if let Some(v) = await_close {
        pol.await_close = v;
        customized = true;
      }
      if let Some(v) = rebuild_on_probe_fail {
        pol.rebuild_on_probe_fail = v;
        customized = true;
      }
      if let Some(v) = race_fresh_node_ms {
        pol.race_fresh_node_ms = (v > 0).then_some(v);
        customized = true;
      }
      if customized {
        pol.name = format!("{}+custom", pol.name);
      }

      let exe = std::env::current_exe().context("resolve current executable path")?;
      let run_cfg = RunConfig { policy: pol.clone(), seed, iters, soak_cycles, storm_secs, verbose, scenarios };
      let results = scenarios::run_all(&exe, &run_cfg).await?;
      let now_s = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
      let report = BenchReport { schema_version: 1, timestamp_unix_s: now_s, policy: pol, seed, scenarios: results };

      let md = report.to_markdown();
      let json_str = serde_json::to_string_pretty(&report)?;
      if let Some(path) = json_out {
        std::fs::write(&path, &json_str).with_context(|| format!("write {}", path.display()))?;
      }
      if let Some(path) = md_out {
        std::fs::write(&path, &md).with_context(|| format!("write {}", path.display()))?;
      }
      println!("{md}");
      Ok(())
    }
  }
}
