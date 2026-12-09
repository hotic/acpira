//! Droid 1.28.0 and 1.30.0 expose in-place compaction on its native stream-jsonrpc worker, not its ACP adapter.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

use crate::acp::launch;
use crate::acp::transport::process::{AgentProcess, SpawnSpec};

/// Only the verified CLI launch form. Never run a helper from PATH, with a wrapper's flags stripped, or against
/// another account's store. An adapter with its own compact command needs no fallback.
pub(crate) fn launch(proc: &AgentProcess) -> Option<&SpawnSpec> {
  let spec = proc.droid_launch.as_ref()?;
  let caps = &proc.caps()["sessionCapabilities"];
  let version = semver::Version::parse(proc.init.pointer("/agentInfo/version")?.as_str()?).ok()?;
  (spec.args == ["exec", "--output-format", "acp"]
    && proc.init["agentInfo"]["name"] == "@factory/cli"
    && version >= semver::Version::new(1, 28, 0)
    && caps["close"].is_object()
    && caps["resume"].is_object())
  .then_some(spec)
}

/// `false` = stopped. Reap before returning even on stop/timeout: only then may ACP take ownership back.
pub(crate) async fn run(spec: &SpawnSpec, sid: &str, instructions: &str, stop: oneshot::Receiver<()>) -> Result<bool> {
  let mut cmd =
    launch::command(&spec.binary, &["exec", "--input-format", "stream-jsonrpc", "--output-format", "stream-jsonrpc"].map(String::from));
  for key in &spec.env_remove {
    cmd.env_remove(key);
  }
  cmd.envs(&spec.env_set).current_dir(&spec.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
  #[cfg(windows)]
  let (mut child, _job) = crate::platform::windows_process::spawn(&mut cmd).await?;
  #[cfg(not(windows))]
  let mut child = cmd.spawn()?;
  let input = child.stdin.take().context("Missing Droid input")?;
  let output = child.stdout.take().context("Missing Droid output")?;
  let exchange = compact(input, output, sid, instructions);
  let result = tokio::select! {
    biased;
    _ = stop => Ok(false),
    r = tokio::time::timeout(Duration::from_secs(600), exchange) => match r {
      Ok(r) => r.map(|()| true),
      Err(_) => Err(anyhow::anyhow!("Droid compaction timed out")),
    },
  };
  // Closing stdin lets Droid flush its store and release the session lock. Bound a worker ignoring EOF.
  match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
    Ok(status) => {
      status?;
    }
    Err(_) => child.kill().await?,
  }
  result
}

async fn compact(mut input: impl AsyncWrite + Unpin, output: impl AsyncRead + Unpin, sid: &str, instructions: &str) -> Result<()> {
  let mut lines = BufReader::new(output).lines();
  let compact = if instructions.is_empty() { json!({}) } else { json!({"customInstructions": instructions}) };
  for (method, params) in
    [("droid.load_session", json!({"sessionId": sid, "messageLimit": 1, "maxBytes": 65536, "display": false})), ("droid.compact_session", compact)]
  {
    let req = json!({"type": "request", "jsonrpc": "2.0", "factoryApiVersion": "1.0.0", "id": method, "method": method, "params": params});
    input.write_all(format!("{req}\n").as_bytes()).await?;
    input.flush().await?;
    loop {
      let line = lines.next_line().await?.context("Droid closed before answering compaction")?;
      let msg: Value = serde_json::from_str(&line)?;
      if msg["type"] == "request" {
        bail!("Droid requested an interaction during compaction");
      }
      if msg["type"] != "response" || msg["id"] != method {
        continue;
      }
      if let Some(e) = msg.get("error") {
        bail!("{method}: {}", e["message"].as_str().unwrap_or("Unknown Droid error"));
      }
      let result = &msg["result"];
      ensure!(result.is_object(), "Missing {method} result");
      if method == "droid.load_session" {
        ensure!(
          result["workingState"] == "idle" && result["backgroundWork"] == 0 && result["isAgentLoopInProgress"] == false,
          "Droid session still has work in progress"
        );
      } else {
        ensure!(result["newSessionId"] == sid && result["removedCount"].as_u64().is_some(), "Droid did not confirm in-place compaction");
      }
      break;
    }
  }
  Ok(())
}
