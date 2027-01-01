//! Claude can create an ACP session with no credentials. Ask the same bundled CLI for its auth status before declaring
//! the session ready; the saved-account list cannot decide this (API keys and cloud providers work too). This command
//! is not read-only: native initialization can refresh OAuth and clear credentials rejected with invalid_grant.

use std::process::Stdio;
use std::time::Duration;

use anyhow::Result;
use serde_json::Value;
use tokio::io::AsyncReadExt;

use acpira_shared::transcript::StrMap;

use crate::acp::launch;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const OUTPUT_LIMIT: u64 = 64 * 1024;

/// Host-level Anthropic credentials scrubbed when a saved Claude account provides its own environment.
pub const ACCOUNT_SCRUB_ENV: [&str; 7] = [
  "ANTHROPIC_API_KEY",
  "ANTHROPIC_AUTH_TOKEN",
  "ANTHROPIC_BASE_URL",
  "ANTHROPIC_DEFAULT_FABLE_MODEL",
  "ANTHROPIC_DEFAULT_HAIKU_MODEL",
  "ANTHROPIC_DEFAULT_OPUS_MODEL",
  "ANTHROPIC_DEFAULT_SONNET_MODEL",
];

/// Explicit launch variables can route a saved login's process to a different provider.
pub fn overrides_login(env: Option<&StrMap>) -> bool {
  ["ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"]
    .iter()
    .any(|key| env.and_then(|e| e.get(*key)).is_some_and(|v| !v.is_empty()))
}

/// A first 401 can be the CLI refreshing OAuth. A second rejected attempt is a failed credential, not useful progress.
/// claude-agent-acp suppresses its normal retry notice for these frames, leaving the host's Working row otherwise empty.
pub fn repeated_auth_retry(params: &Value) -> bool {
  let Some(msg) = params.get("message") else { return false };
  msg.get("type").and_then(Value::as_str) == Some("system")
    && msg.get("subtype").and_then(Value::as_str) == Some("api_retry")
    && msg.get("error_status").and_then(Value::as_u64) == Some(401)
    && msg.get("error").and_then(Value::as_str) == Some("authentication_failed")
    && msg.get("attempt").and_then(Value::as_u64).is_some_and(|n| n >= 2)
}

/// None means the CLI did not establish a status, not that the user is signed out. Only a definite false blocks ACP.
pub async fn authenticated(base_args: &[String], def_env: Option<&StrMap>, binary: &str, cwd: &str, account_env: Option<&StrMap>) -> Result<Option<bool>> {
  let mut args = base_args.to_vec();
  args.extend(["--cli", "auth", "status", "--json"].map(str::to_owned));
  let mut cmd = launch::command(binary, &args);
  cmd.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
  for (k, v) in def_env.into_iter().flatten().chain(account_env.into_iter().flatten()) {
    cmd.env(k, v);
  }
  #[cfg(unix)]
  cmd.process_group(0);
  let (mut child, _job) = crate::platform::agent_process::spawn(cmd).await?;
  #[cfg(unix)]
  let mut group = launch::ProbeGroup(child.id());
  let mut stdout = child.stdout.take().ok_or_else(|| anyhow::anyhow!("Claude auth status stdout is not piped"))?.take(OUTPUT_LIMIT + 1);
  let mut output = Vec::new();
  tokio::time::timeout(PROBE_TIMEOUT, async {
    // Drain before reaping: a timed-out wrapper's PID still identifies its group while its native child owns stdout.
    stdout.read_to_end(&mut output).await?;
    anyhow::ensure!(output.len() <= OUTPUT_LIMIT as usize, "Claude auth status output exceeded its limit");
    child.wait().await?;
    #[cfg(unix)]
    {
      group.0 = None;
    }
    Ok::<_, anyhow::Error>(())
  })
  .await??;
  // A signed-out CLI exits 1 with valid JSON, so the exit code is deliberately not used as the login state.
  Ok(serde_json::from_slice::<Value>(&output).ok().and_then(|v| status_of(&v)))
}

fn status_of(v: &Value) -> Option<bool> {
  let logged_in = v.get("loggedIn")?.as_bool()?;
  let provider = v.get("apiProvider").and_then(Value::as_str);
  let key = v.get("apiKeySource").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
  if logged_in || key || provider.is_some_and(|p| !p.is_empty() && p != "firstParty") {
    Some(true)
  } else if provider == Some("firstParty") && v.get("authMethod").and_then(Value::as_str) == Some("none") {
    Some(false)
  } else {
    None
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn a_refresh_attempt_or_a_non_auth_retry_is_not_terminal() {
    let frame = json!({ "message": { "type": "system", "subtype": "api_retry", "attempt": 2,
      "error_status": 401, "error": "authentication_failed" } });
    assert!(repeated_auth_retry(&frame));
    for (field, value) in [
      ("attempt", json!(1)),
      ("error_status", json!(429)),
      ("error_status", Value::Null),
      ("error", json!("rate_limit")),
      ("subtype", json!("task_progress")),
    ] {
      let mut other = frame.clone();
      other["message"][field] = value;
      assert!(!repeated_auth_retry(&other), "{other}");
    }
  }

  #[test]
  fn only_a_definite_missing_first_party_credential_requires_login() {
    assert_eq!(status_of(&json!({ "loggedIn": false, "authMethod": "none", "apiProvider": "firstParty" })), Some(false));
    for status in [
      json!({ "loggedIn": true, "authMethod": "oauth_token", "apiProvider": "firstParty" }),
      json!({ "loggedIn": true, "authMethod": "api_key", "apiProvider": "firstParty" }),
      json!({ "loggedIn": false, "authMethod": "none", "apiProvider": "bedrock" }),
      json!({ "loggedIn": false, "authMethod": "none", "apiProvider": "firstParty", "apiKeySource": "apiKeyHelper" }),
    ] {
      assert_eq!(status_of(&status), Some(true), "{status}");
    }
    for status in [Value::Null, json!({}), json!({ "loggedIn": false }), json!({ "loggedIn": "false" })] {
      assert_eq!(status_of(&status), None, "{status}");
    }
  }
}
