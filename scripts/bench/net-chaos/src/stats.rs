//! Latency percentile statistics, JSON report schema, and Markdown scorecard rendering.

use serde::{Deserialize, Serialize};

use crate::protocol::PolicyConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatencySummary {
  pub count: usize,
  pub min_ms: u64,
  pub p50_ms: u64,
  pub p95_ms: u64,
  pub max_ms: u64,
  pub mean_ms: f64,
}

impl LatencySummary {
  pub fn from_samples(samples: &[u64]) -> Self {
    if samples.is_empty() {
      return Self { count: 0, min_ms: 0, p50_ms: 0, p95_ms: 0, max_ms: 0, mean_ms: 0.0 };
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let sum: u128 = sorted.iter().map(|&x| u128::from(x)).sum();
    let mean_ms = (sum as f64) / (n as f64);
    Self {
      count: n,
      min_ms: sorted[0],
      p50_ms: percentile(&sorted, 50.0),
      p95_ms: percentile(&sorted, 95.0),
      max_ms: sorted[n - 1],
      mean_ms: (mean_ms * 10.0).round() / 10.0,
    }
  }
}

/// Nearest-rank percentile over a pre-sorted non-empty slice.
fn percentile(sorted: &[u64], pct: f64) -> u64 {
  let rank = ((pct / 100.0) * (sorted.len() as f64)).ceil() as usize;
  let idx = rank.saturating_sub(1).min(sorted.len() - 1);
  sorted[idx]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioResult {
  pub id: String,
  pub title: String,
  pub target: String,
  pub iterations: usize,
  pub latency: LatencySummary,
  pub raw_samples_ms: Vec<u64>,
  pub path_flaps: usize,
  pub flaps_per_10m: Option<f64>,
  pub max_stall_ms: u64,
  pub hang_count: usize,
  pub notes: String,
  pub details: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
  pub schema_version: u32,
  pub timestamp_unix_s: u64,
  pub policy: PolicyConfig,
  pub seed: u64,
  pub scenarios: Vec<ScenarioResult>,
}

impl BenchReport {
  pub fn to_markdown(&self) -> String {
    let mut out = String::new();
    out.push_str(&format!(
      "### Connection Chaos Benchmark Scorecard (policy: `{}`, fg_probe={}ms, net_probe={}ms, await_close={}, rebuild_on_probe_fail={}, seed={})\n\n",
      self.policy.name,
      self.policy.fg_probe_ms,
      self.policy.net_probe_ms,
      self.policy.await_close,
      self.policy.rebuild_on_probe_fail,
      self.seed,
    ));
    out.push_str("| Scenario | Iters | P50 (ms) | P95 (ms) | Max (ms) | Flaps (rate/10m) | Max Stall (ms) | Hangs | Target / Notes |\n");
    out.push_str("|---|---:|---:|---:|---:|---:|---:|---:|---|\n");
    for s in &self.scenarios {
      let flaps_col = match s.flaps_per_10m {
        Some(rate) => format!("{} ({rate:.1}/10m)", s.path_flaps),
        None => s.path_flaps.to_string(),
      };
      let notes = if s.notes.is_empty() {
        s.target.clone()
      } else {
        format!("{} — {}", s.target, s.notes)
      };
      out.push_str(&format!(
        "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} |\n",
        s.id,
        s.iterations,
        s.latency.p50_ms,
        s.latency.p95_ms,
        s.latency.max_ms,
        flaps_col,
        s.max_stall_ms,
        s.hang_count,
        notes,
      ));
    }
    out
  }
}
