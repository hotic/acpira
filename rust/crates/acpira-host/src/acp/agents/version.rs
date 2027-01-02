//! Installed versions of known non-adapter CLIs, without opening an ACP session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{launch, registry::{AgentDef, SELF_AGENT_ID, is_own_binary}};

const TIMEOUT: Duration = Duration::from_secs(3);
const OUTPUT_LIMIT: u64 = 8192;
/// Short TTL so wrapper scripts (e.g. Hermes) whose own mtime does not change after an external upgrade still refresh
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileStamp {
  canonical: PathBuf,
  modified: Option<SystemTime>,
  len: u64,
}

#[derive(Debug, Clone)]
struct CachedVersion {
  stamp: FileStamp,
  at: Instant,
  version: Option<String>,
}

static CACHE: LazyLock<Mutex<HashMap<String, CachedVersion>>> = LazyLock::new(Default::default);

/// Drop any cached version for `agent` (called after an in-app install / update finishes)
pub(crate) fn invalidate(agent: &str) {
  CACHE.lock().remove(agent);
  if agent == "antigravity" {
    super::agy_endpoint::invalidate();
  }
}

pub(super) async fn file_stamp(binary: &str) -> Option<FileStamp> {
  let canonical = tokio::fs::canonicalize(binary).await.unwrap_or_else(|_| PathBuf::from(binary));
  let meta = tokio::fs::metadata(&canonical).await.ok()?;
  Some(FileStamp { canonical, modified: meta.modified().ok(), len: meta.len() })
}

pub(crate) async fn installed_version(binary: &str, def: &AgentDef) -> Option<String> {
  if (def.id == SELF_AGENT_ID || def.args.first().map(String::as_str) == Some("agent")) && is_current_exe(binary) {
    return Some(acpira_shared::version::VERSION.to_owned());
  }
  let prefix = def.version_prefix?;
  let stamp = file_stamp(binary).await;
  if let Some(ref s) = stamp
    && let Some(hit) = CACHE.lock().get(&def.id)
    && hit.stamp == *s
    && hit.at.elapsed() < CACHE_TTL
  {
    return hit.version.clone();
  }
  let version = run_version(binary, def, prefix, &crate::store::data_dir::home_dir()).await;
  if let Some(s) = stamp {
    CACHE.lock().insert(def.id.clone(), CachedVersion { stamp: s, at: Instant::now(), version: version.clone() });
  }
  version
}

pub(super) async fn run_version(binary: &str, def: &AgentDef, prefix: &str, cwd: &std::path::Path) -> Option<String> {
  // The coding agent and the JSON viewer both print a bare semver. Only the coding agent lists an ACP command.
  let fx = def.is_fx_launcher();
  let flag = if fx { "--help" } else { "--version" };
  let mut cmd = launch::command(binary, &[flag.into()]);
  cmd.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
  cmd.envs(def.env.iter().flatten());
  #[cfg(unix)]
  cmd.process_group(0);
  let (mut child, _job) = crate::platform::agent_process::spawn(cmd).await.ok()?;
  #[cfg(unix)]
  let mut group = launch::ProbeGroup(child.id());
  let stdout = child.stdout.take()?;
  let stderr = child.stderr.take()?;
  tokio::time::timeout(TIMEOUT, async {
    // Drain both pipes before reaping the group leader, in case a wrapper hands them to a child.
    let (stdout, stderr) = tokio::try_join!(read_output(stdout), read_output(stderr)).ok()?;
    let status = child.wait().await.ok()?;
    #[cfg(unix)]
    {
      group.0 = None;
    }
    if !status.success() {
      return None;
    }
    let parse = |bytes: &[u8]| {
      let output = String::from_utf8_lossy(bytes);
      if fx { parse_fx_help(&output) } else { parse_version(&output, prefix) }
    };
    parse(&stdout).or_else(|| parse(&stderr))
  })
  .await
  .ok()?
}

fn is_current_exe(binary: &str) -> bool {
  let Ok(exe) = std::env::current_exe() else { return false };
  if is_own_binary(binary, &exe.to_string_lossy()) {
    return true;
  }
  matches!((std::fs::canonicalize(binary), std::fs::canonicalize(&exe)), (Ok(a), Ok(b)) if a == b)
}

async fn read_output(pipe: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
  let mut bytes = Vec::new();
  pipe.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes).await?;
  if bytes.len() as u64 > OUTPUT_LIMIT {
    return Err(std::io::Error::other("CLI version output exceeded its limit"));
  }
  Ok(bytes)
}

fn parse_fx_help(help: &str) -> Option<String> {
  if !help.lines().any(|line| line.split_whitespace().next() == Some("acp")) {
    return None;
  }
  help.lines().find_map(|line| {
    let mut words = line.split_whitespace();
    if !matches!(words.next(), Some("𝒇x" | "fx")) { return None; }
    let version = words.next()?;
    semver::Version::parse(version.trim_start_matches('v')).ok().map(|v| v.to_string())
  })
}

fn parse_version(output: &str, prefix: &str) -> Option<String> {
  output.lines().find_map(|line| {
    let line = line.trim();
    let candidate = match line.split_at_checked(prefix.len()) {
      Some((name, rest)) if name.eq_ignore_ascii_case(prefix) && rest.starts_with(char::is_whitespace) => rest.split_whitespace().next()?,
      // `omp/19.4.4` (omp 19.4.4)
      Some((name, rest)) if name.eq_ignore_ascii_case(prefix) && let Some(rest) = rest.strip_prefix('/') => rest.split_whitespace().next()?,
      _ => line,
    };
    semver::Version::parse(candidate.strip_prefix('v').unwrap_or(candidate)).ok().map(|version| version.to_string())
  })
}

#[cfg(test)]
mod tests {
  use super::{parse_fx_help, parse_version};

  #[test]
  fn fx_identity_requires_an_acp_command() {
    assert_eq!(parse_fx_help("fx 40.0.2\n  Terminal JSON viewer\n  fx data.json"), None);
    assert_eq!(parse_fx_help("𝒇x v0.0.18\nCommands:\n  acp     Start an ACP server over stdio").as_deref(), Some("0.0.18"));
  }

  #[test]
  fn cli_version_formats_ignore_build_banners_and_unrelated_component_versions() {
    for (label, output, expected) in [
      ("agy", "1.5.13\n", Some("1.5.13")),
      ("devin", "devin 3000.14.30821 (a09cd7f323ee)\n", Some("3000.14.30821")),
      ("grok", "grok 1.0.77 (50ca579fa996) [stable]\n", Some("1.0.77")),
      ("Hermes Agent", "Hermes Agent v0.22.5+1115.g930e5ed (2026.9.24)\nPython: 3.14.9", Some("0.22.5+1115.g930e5ed")),
      ("Hermes Agent", "Python: 3.14.9\nOpenAI SDK: 2.54.0", None),
      ("kimi", "Warning: update available to 2.2.0", None),
      ("astracode-cli", "astracode-cli 0.7.2-nolicense\n", Some("0.7.2-nolicense")),
      ("omp", "omp/19.4.4\n", Some("19.4.4")),
      ("fx", "0.0.18\n", Some("0.0.18")),
    ] {
      assert_eq!(parse_version(output, label).as_deref(), expected);
    }
  }
}
