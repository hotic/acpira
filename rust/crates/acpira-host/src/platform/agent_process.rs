//! Scheduling for the engine's agent and tool process trees. The engine itself keeps its priority.

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::process::{Child, Command};

/// Overrides `agentPriority` for newly spawned process trees.
pub const PRIORITY_ENV: &str = "ACPIRA_AGENT_PRIORITY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPriority {
  BelowNormal,
  Normal,
}

impl AgentPriority {
  pub fn from_setting(value: &str) -> Self {
    if value == "normal" { Self::Normal } else { Self::BelowNormal }
  }

  pub fn parse_override(value: &str) -> Option<Self> {
    match value.trim().to_ascii_lowercase().replace(['-', '_'], "").as_str() {
      "normal" => Some(Self::Normal),
      "belownormal" | "below" => Some(Self::BelowNormal),
      _ => None,
    }
  }
}

static BELOW_NORMAL: AtomicBool = AtomicBool::new(true);

pub(super) fn effective_priority() -> AgentPriority {
  std::env::var(PRIORITY_ENV).ok().as_deref().and_then(AgentPriority::parse_override).unwrap_or_else(|| {
    if BELOW_NORMAL.load(Ordering::Relaxed) { AgentPriority::BelowNormal } else { AgentPriority::Normal }
  })
}

/// Unix only changes new process trees; Windows can also lower running jobs.
pub fn set_agent_priority(priority: AgentPriority) {
  BELOW_NORMAL.store(priority == AgentPriority::BelowNormal, Ordering::Relaxed);
  #[cfg(windows)]
  super::windows_process::refresh_priority();
}

#[cfg(windows)]
pub(crate) async fn spawn(mut cmd: Command) -> std::io::Result<(Child, std::sync::Arc<super::windows_process::Job>)> {
  super::windows_process::spawn(&mut cmd).await
}

#[cfg(not(windows))]
pub(crate) async fn spawn(mut cmd: Command) -> std::io::Result<(Child, ())> {
  configure(&mut cmd);
  cmd.spawn().map(|child| (child, ()))
}

/// Also used by host-owned MCP servers and CLI queries with their own stdio/lifetime handling.
pub(crate) fn configure(cmd: &mut Command) {
  #[cfg(not(any(target_os = "macos", target_os = "linux")))]
  let _ = cmd;
  #[cfg(any(target_os = "macos", target_os = "linux"))]
  if effective_priority() == AgentPriority::BelowNormal {
    // SAFETY: runs only in the forked child. Both calls are scalar system calls; the callback
    // does not allocate, lock, log or unwind. A scheduling refusal must not prevent exec.
    unsafe {
      cmd.pre_exec(|| {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        #[cfg(target_os = "macos")]
        darwin::setiopolicy_np(darwin::DISK, darwin::PROCESS, darwin::UTILITY);
        Ok(())
      });
    }
  }
}

#[cfg(target_os = "macos")]
mod darwin {
  use libc::c_int;

  // <sys/resource.h>; UTILITY yields to foreground I/O without the backup-class delays of THROTTLE.
  pub(super) const DISK: c_int = 0;
  pub(super) const PROCESS: c_int = 0;
  pub(super) const UTILITY: c_int = 4;
  unsafe extern "C" {
    pub(super) fn setiopolicy_np(iotype: c_int, scope: c_int, policy: c_int) -> c_int;
    #[cfg(test)]
    pub(super) fn getiopolicy_np(iotype: c_int, scope: c_int) -> c_int;
  }
}
