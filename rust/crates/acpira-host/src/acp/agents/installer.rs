//! In-app agent installs. The registry's install line runs as a background child of the engine instead of in an IDE
//! terminal, so it always lands on the machine the engine runs on (the remote host of an SSH / Remote window) and the
//! settings page shows its progress, result and log.
//!
//! On top of the vendor line:
//! - the network route of `net_proxy` (the local 7890 proxy by default), for curl / npm / PowerShell alike
//! - POSIX `npm install -g` whose global prefix is not writable (a system Node on a shared server) goes to
//!   `~/.local` instead of failing with EACCES; the copyable line shown in settings says so too
//! - a missing Node.js is reported before anything runs
//! - Windows runs the PowerShell source with UTF-8 output, TLS 1.2, no progress bars and the proxy on .NET's default
//!   web proxy (Windows PowerShell 5.1 ignores HTTPS_PROXY)
//!
//! - an npm install that fails on the backup folder an interrupted earlier install left behind (`ENOTEMPTY` renaming
//!   `<pkg>` to `.<pkg>-<hash>`) has that folder removed and runs once more
//! - Devin's POSIX installer drops its trailing interactive `devin setup` wizard, which exits 1 without a TTY
//!
//! Cancelling ends the whole process tree: a POSIX process group, a Windows job object.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use acpira_shared::protocol::{AgentInstallProgress, AgentInstallStatus};
use base64::Engine;
use parking_lot::Mutex;
use regex::Regex;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use crate::platform::command::Os;
use super::registry::AgentRegistry;

mod native;

/// Lines kept from an installer's output (the page shows the tail; a failure needs enough context)
const LOG_LINES: usize = 400;
/// Progress pushes per second at most while output streams
const PUSH_EVERY: Duration = Duration::from_millis(200);
/// How long a cancelled POSIX group gets after SIGTERM before SIGKILL
#[cfg(unix)]
const TERM_GRACE: Duration = Duration::from_secs(3);
/// Where npm puts packages when its global prefix is not writable (bins in `~/.local/bin`)
pub const USER_PREFIX: &str = "~/.local";

// ---- the install line ---------------------------------------------------------------------------------------------

/// Whether the line is an `npm install -g …` (the installs that need Node and a writable global prefix)
pub fn is_npm_global(line: &str) -> bool {
  let words: Vec<&str> = line.split_whitespace().collect();
  matches!(words.first(), Some(&"npm") | Some(&"npm.cmd"))
    && words.iter().any(|w| matches!(*w, "install" | "i" | "add"))
    && words.iter().any(|w| matches!(*w, "-g" | "--global"))
}

/// The copyable POSIX line with npm sent to the user prefix: `--prefix "$HOME/.local"` right after `-g`
pub fn with_user_prefix(line: &str) -> String {
  let mut out: Vec<String> = vec![];
  let mut done = false;
  for w in line.split_whitespace() {
    out.push(w.to_owned());
    if !done && (w == "-g" || w == "--global") {
      out.push("--prefix".into());
      out.push("\"$HOME/.local\"".into());
      done = true;
    }
  }
  out.join(" ")
}

/// npm's global prefix as last probed: Some(true) when it is not writable (POSIX installs go to USER_PREFIX)
static NPM_PREFIX_BLOCKED: Mutex<Option<bool>> = Mutex::new(None);

pub fn npm_prefix_blocked() -> bool {
  NPM_PREFIX_BLOCKED.lock().unwrap_or(false)
}

/// Ask npm where its global prefix is and whether this user may write there; None when npm is not installed. POSIX
/// only: Windows' default prefix is `%APPDATA%\npm`, always the user's own
pub async fn probe_npm_prefix(os: Os) -> Option<bool> {
  let npm = find_npm(os).await?;
  if os == Os::Windows {
    return Some(false);
  }
  let mut cmd = super::launch::command(&npm, &["prefix".into(), "-g".into()]);
  cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
  crate::platform::agent_process::configure(&mut cmd);
  let out = tokio::time::timeout(Duration::from_secs(15), cmd.output()).await.ok()?.ok()?;
  let prefix = String::from_utf8_lossy(&out.stdout).trim().to_owned();
  if !out.status.success() || prefix.is_empty() {
    return None;
  }
  let blocked = !prefix_writable(Path::new(&prefix));
  *NPM_PREFIX_BLOCKED.lock() = Some(blocked);
  Some(blocked)
}

/// npm writes `<prefix>/lib/node_modules` and `<prefix>/bin`: the deepest of those that exists must be writable
fn prefix_writable(prefix: &Path) -> bool {
  let mut probe = prefix.join("lib").join("node_modules");
  while !probe.exists() {
    match probe.parent() {
      Some(p) if p != probe => probe = p.to_path_buf(),
      _ => return false,
    }
  }
  writable(&probe) && (!prefix.join("bin").exists() || writable(&prefix.join("bin")))
}

#[cfg(unix)]
fn writable(p: &Path) -> bool {
  use std::os::unix::ffi::OsStrExt;
  let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return false };
  // SAFETY: a NUL-terminated path; access(2) only reads it
  unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(not(unix))]
fn writable(p: &Path) -> bool {
  std::fs::metadata(p).is_ok_and(|m| !m.permissions().readonly())
}

async fn find_npm(os: Os) -> Option<String> {
  super::registry::resolve_command("npm", &[], os, &super::launch::ProcessEnv).await
}

// ---- the plan -----------------------------------------------------------------------------------------------------

/// What one install runs, and the facts the page shows next to its log
#[derive(Debug, Clone)]
pub struct Plan {
  pub program: String,
  pub args: Vec<String>,
  pub env: Vec<(String, String)>,
  pub proxy: Option<String>,
  pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
  /// An npm line on a machine without npm
  NodeMissing,
}

/// The process for `line` on this OS
pub async fn plan(line: &str, os: Os) -> Result<Plan, PlanError> {
  let proxy = crate::net_proxy::current();
  let mut env: Vec<(String, String)> = vec![
    // Plain output for a log, and installers that stay quiet about colours and prompts
    ("NO_COLOR".into(), "1".into()),
    ("TERM".into(), "dumb".into()),
    ("npm_config_progress".into(), "false".into()),
    ("npm_config_fund".into(), "false".into()),
    ("npm_config_audit".into(), "false".into()),
    ("npm_config_update_notifier".into(), "false".into()),
  ];
  if let Some(url) = &proxy {
    env.extend(crate::net_proxy::env_pairs(url));
    // A line that runs this engine's own subcommands takes the same route; they have no settings of their own
    env.push((crate::net_proxy::OVERRIDE_ENV.into(), url.clone()));
  }
  let mut prefix = None;
  if is_npm_global(line) {
    let blocked = match probe_npm_prefix(os).await {
      Some(b) => Some(b),
      None => {
        // The user may have just installed Node.js externally: re-read login shell / registry PATH once before reporting it missing
        super::login_path::refresh(Duration::ZERO).await;
        probe_npm_prefix(os).await
      }
    };
    match blocked {
      None => return Err(PlanError::NodeMissing),
      Some(true) => {
        let dir = super::registry::expand_home(&format!("{USER_PREFIX}/"));
        let dir = dir.trim_end_matches('/').to_owned();
        env.push(("npm_config_prefix".into(), dir.clone()));
        prefix = Some(dir);
      }
      Some(false) => {}
    }
  }
  let (program, args) = match os {
    Os::Windows => powershell(line, proxy.as_deref()),
    Os::Posix => (posix_shell(), vec!["-c".into(), posix_line(line)]),
  };
  Ok(Plan { program, args, env, proxy, prefix })
}

/// Devin's `install.sh` (3000.18.13) ends with `"$VERSION_DIR/bin/$COMPILED_BIN_NAME" setup`, an interactive TUI login
/// wizard that exits 1 ("Error: Login canceled") without a controlling terminal — or stalls on SIGTTIN when the host
/// inherited one. Fetch the script first so a curl error still fails the run, and neutralize the trailing `setup` call;
/// ACP mode (`ACP_BACKEND=windsurf`) ignores CLI credentials anyway.
fn posix_line(line: &str) -> String {
  let Some((fetch, shell)) = devin_posix_pipe(line) else { return line.to_owned() };
  format!(
    "set -eu; acpira_script=\"$({fetch})\"; printf '%s\\n' \"$acpira_script\" | sed \
     -e 's@^[[:space:]]*\\(exec[[:space:]]\\{{1,\\}}\\)\\{{0,1\\}}[^[:space:]#;|&]*[$\"/][^[:space:]#;|&]*[[:space:]]\\{{1,\\}}setup\\([[:space:]][^#;|&]*\\)\\{{0,1\\}}[[:space:]]*$@:@' \
     -e 's@^[[:space:]]*\\(exec[[:space:]]\\{{1,\\}}\\)\\{{0,1\\}}devin[[:space:]]\\{{1,\\}}setup\\([[:space:]][^#;|&]*\\)\\{{0,1\\}}[[:space:]]*$@:@' \
     | {shell}"
  )
}

fn devin_posix_pipe(line: &str) -> Option<(&str, &str)> {
  let (left, right) = line.split_once('|')?;
  let (fetch, shell) = (left.trim(), right.trim());
  let is_curl = fetch.split_whitespace().next() == Some("curl") && !fetch.contains([';', '&', '\n', '`']);
  let is_devin = fetch.contains("https://cli.devin.ai/install.sh") || fetch.contains("https://static.devin.ai/cli/setup.sh");
  let is_shell = matches!(shell, "bash" | "sh" | "/bin/bash" | "/bin/sh");
  (is_curl && is_devin && is_shell).then_some((fetch, shell))
}

/// The vendor lines are written for bash (`curl … | bash`); a machine without it still gets a POSIX shell
fn posix_shell() -> String {
  ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash", "/opt/homebrew/bin/bash"]
    .iter()
    .find(|p| Path::new(p).exists())
    .map_or_else(|| "/bin/sh".into(), |p| (*p).into())
}

/// Windows PowerShell 5.1 source for `line`, UTF-16LE base64 like the terminal launch (no second quoting layer)
fn powershell(line: &str, proxy: Option<&str>) -> (String, Vec<String>) {
  // `$LASTEXITCODE` starts defined: a vendor script run through `iex` may turn on `Set-StrictMode -Version Latest` in
  // this scope (agy's install.ps1), and reading an unset variable then throws when no native command ran
  let mut script = String::from(
    "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
     $ProgressPreference = 'SilentlyContinue'; \
     [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; \
     $global:LASTEXITCODE = 0; ",
  );
  if let Some(url) = proxy.filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
    // Invoke-RestMethod / WebClient in 5.1 read this, not the environment; loopback stays direct
    script.push_str(&format!("[System.Net.WebRequest]::DefaultWebProxy = New-Object System.Net.WebProxy('{}', $true); ", url.replace('\'', "''")));
  }
  script.push_str(line);
  // The line's own last pipeline decides: a failed native command (npm.cmd) keeps its exit code, a failed cmdlet exits 1.
  // A code a vendor script left behind after absorbing a failure itself (agy's `agy install` step) does not count
  script.push_str("\nif (-not $?) { exit $(if ($global:LASTEXITCODE) { $global:LASTEXITCODE } else { 1 }) }");
  let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
  // Not `-EncodedCommand`: 5.1 then assumes a PowerShell parent whenever stderr is redirected and writes Write-Host
  // and errors as CLIXML there, whatever `-OutputFormat` says. A quote-free `-Command` decodes the same source instead;
  // the dot-sourced script block keeps one scope, and a top-level error names the decoded source, not the base64
  let bootstrap = format!(
    "$acpiraScript = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{}')); . ([scriptblock]::Create($acpiraScript))",
    base64::engine::general_purpose::STANDARD.encode(bytes)
  );
  (
    "powershell.exe".into(),
    vec![
      "-NoLogo".into(),
      "-NoProfile".into(),
      "-NonInteractive".into(),
      "-ExecutionPolicy".into(),
      "Bypass".into(),
      "-Command".into(),
      bootstrap,
    ],
  )
}

// ---- output -------------------------------------------------------------------------------------------------------

static ANSI: LazyLock<Regex> =
  LazyLock::new(|| acpira_shared::re::compile(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]"));

/// Printable text of one output line
pub fn clean(s: &str) -> String {
  ANSI.replace_all(s, "").chars().filter(|c| !c.is_control() || *c == '\t').collect::<String>().trim_end().to_owned()
}

/// One piece of a stream: a finished line, or a carriage-return update that the next piece of the same stream replaces
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
  Line(String),
  Progress(String),
}

/// Splits one stream's bytes into pieces; a multi-byte character cut by a read boundary waits for its other half, and so
/// does a `\r` until the next byte tells a Windows line end (`\r\n`) from a progress update
#[derive(Default)]
struct Splitter {
  pending: Vec<u8>,
  cr: bool,
}

impl Splitter {
  fn feed(&mut self, bytes: &[u8]) -> Vec<Piece> {
    let mut out = vec![];
    for &b in bytes {
      if std::mem::take(&mut self.cr) && b != b'\n' {
        out.push(Piece::Progress(self.take()));
      }
      match b {
        b'\n' => out.push(Piece::Line(self.take())),
        b'\r' => self.cr = true,
        _ => self.pending.push(b),
      }
    }
    out
  }
  fn finish(&mut self) -> Option<Piece> {
    self.cr = false;
    (!self.pending.is_empty()).then(|| Piece::Line(self.take()))
  }
  fn take(&mut self) -> String {
    String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned()
  }
}

/// The merged log of both streams
#[derive(Default)]
pub struct Log {
  lines: VecDeque<String>,
  /// Lines dropped from the front so far: `progress` holds absolute positions
  dropped: usize,
  /// Per stream, where its carriage-return update sits: the stream's next piece rewrites that line in place, so a
  /// progress bar stays one line even when the other stream printed in between
  progress: [Option<usize>; 2],
}

impl Log {
  fn apply(&mut self, stream: u8, piece: Piece) {
    let (text, progress) = match piece {
      Piece::Line(t) => (clean(&t), false),
      Piece::Progress(t) => (clean(&t), true),
    };
    let slot = usize::from(stream.min(1));
    // A bare `\r` with nothing before it (a cursor reset) changes nothing
    if text.is_empty() && progress {
      return;
    }
    if let Some(at) = self.progress[slot].take().and_then(|abs| abs.checked_sub(self.dropped))
      && at < self.lines.len()
    {
      self.lines[at] = text;
      if progress {
        self.progress[slot] = Some(at + self.dropped);
      }
      return;
    }
    if text.is_empty() && self.lines.back().is_some_and(String::is_empty) {
      return;
    }
    self.push(text);
    if progress {
      self.progress[slot] = Some(self.dropped + self.lines.len() - 1);
    }
  }
  pub fn push(&mut self, line: String) {
    self.lines.push_back(line);
    while self.lines.len() > LOG_LINES {
      self.lines.pop_front();
      self.dropped += 1;
    }
  }
  /// Replace the current carriage-return progress line on stream 0, or append one
  pub(super) fn set_progress(&mut self, line: String) {
    self.apply(0, Piece::Progress(line));
  }
  pub fn lines(&self) -> Vec<String> {
    let mut v: Vec<String> = self.lines.iter().cloned().collect();
    while v.last().is_some_and(String::is_empty) {
      v.pop();
    }
    v
  }
}

// ---- running ------------------------------------------------------------------------------------------------------

/// How a run ended
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
  Success,
  Failed(Option<i32>),
  Cancelled,
  /// The process could not be started at all
  Spawn(String),
  /// npm finished but the selected adapter still cannot run, or a file lock prevented installation.
  Incomplete(String),
}

/// Stops a run from anywhere; the first call wins
#[derive(Clone, Default)]
pub struct Cancel(Arc<(Mutex<bool>, tokio::sync::Notify)>);

impl Cancel {
  pub fn cancel(&self) {
    *self.0.0.lock() = true;
    self.0.1.notify_waiters();
    self.0.1.notify_one();
  }
  pub(super) fn is_cancelled(&self) -> bool {
    *self.0.0.lock()
  }
  async fn wait(&self) {
    if self.is_cancelled() {
      return;
    }
    self.0.1.notified().await;
  }
}

/// Run `plan` to its end, handing the log to `update` (throttled) as it grows
pub async fn run(plan: &Plan, cancel: Cancel, log: Arc<Mutex<Log>>, update: impl Fn() + Send + Sync) -> Outcome {
  let mut cmd = crate::platform::command::command(&plan.program, &plan.args);
  if let Some(path) = super::launch::spawn_path() {
    cmd.env("PATH", path);
  }
  for (k, v) in &plan.env {
    cmd.env(k, v);
  }
  cmd.current_dir(crate::store::data_dir::home_dir()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
  #[cfg(unix)]
  cmd.process_group(0);
  let spawned = crate::platform::agent_process::spawn(cmd).await;
  let (mut child, job) = match spawned {
    Ok(c) => c,
    Err(e) => return Outcome::Spawn(format!("{}: {e}", plan.program)),
  };
  #[cfg(not(windows))]
  let _ = &job;
  let (tx, mut rx) = mpsc::unbounded_channel::<(u8, Piece)>();
  let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|s| Box::new(s) as _)]
    .into_iter()
    .enumerate()
    .filter_map(|(i, s)| s.map(|s| (i as u8, s)))
    .map(|(stream, mut src)| {
      let tx = tx.clone();
      tokio::spawn(async move {
        let mut split = Splitter::default();
        let mut buf = vec![0u8; 8192];
        loop {
          match src.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
              for p in split.feed(&buf[..n]) {
                let _ = tx.send((stream, p));
              }
            }
          }
        }
        if let Some(p) = split.finish() {
          let _ = tx.send((stream, p));
        }
      })
    })
    .collect();
  drop(tx);
  #[cfg(unix)]
  let pid = child.id();
  let mut last_push = tokio::time::Instant::now() - PUSH_EVERY;
  let mut streams_open = true;
  let mut cancelled = false;
  let status = loop {
    tokio::select! {
      piece = rx.recv(), if streams_open => match piece {
        Some((stream, piece)) => {
          log.lock().apply(stream, piece);
          if last_push.elapsed() >= PUSH_EVERY {
            last_push = tokio::time::Instant::now();
            update();
          }
        }
        None => streams_open = false,
      },
      status = child.wait() => break status.ok(),
      _ = cancel.wait(), if !cancelled => {
        cancelled = true;
        #[cfg(unix)]
        if let Some(pid) = pid {
          kill_group(pid).await;
        }
        #[cfg(windows)]
        job.terminate();
        let _ = child.start_kill();
      }
    }
  };
  // Whatever the readers still hold (a grandchild may keep a pipe open: give it a moment, not forever)
  let drain = async {
    while let Some((stream, piece)) = rx.recv().await {
      log.lock().apply(stream, piece);
    }
  };
  let _ = tokio::time::timeout(Duration::from_secs(2), drain).await;
  for r in readers {
    r.abort();
  }
  #[cfg(unix)]
  if let Some(pid) = pid {
    // Helpers the installer left running in its group (a daemon it started) go with it
    // SAFETY: signalling the process group this run created
    unsafe {
      libc::killpg(pid as i32, libc::SIGKILL);
    }
  }
  update();
  if cancelled || cancel.is_cancelled() {
    return Outcome::Cancelled;
  }
  match status {
    Some(s) if s.success() => Outcome::Success,
    Some(s) => Outcome::Failed(s.code()),
    None => Outcome::Failed(None),
  }
}

#[cfg(unix)]
async fn kill_group(pid: u32) {
  // SAFETY: signalling the process group this run created (its leader's pid)
  unsafe {
    libc::killpg(pid as i32, libc::SIGTERM);
  }
  tokio::time::sleep(TERM_GRACE).await;
  // SAFETY: the same process group; killpg takes plain integers and touches no memory of this process
  unsafe {
    libc::killpg(pid as i32, libc::SIGKILL);
  }
}

// ---- the engine's installs ----------------------------------------------------------------------------------------

struct Entry {
  progress: AgentInstallProgress,
  log: Arc<Mutex<Log>>,
  cancel: Option<Cancel>,
}

/// Every agent's latest install on this engine; `emit` pushes the list to every webview
pub struct Installs {
  entries: Mutex<HashMap<String, Entry>>,
  order: Mutex<Vec<String>>,
  emit: Arc<dyn Fn(Vec<AgentInstallProgress>) + Send + Sync>,
}

/// Texts the page shows for a failure, localized by the caller
pub struct Messages {
  pub node_missing: String,
  pub failed: Box<dyn Fn(Option<i32>) -> String + Send + Sync>,
  pub spawn: Box<dyn Fn(&str) -> String + Send + Sync>,
}

impl Installs {
  pub fn new(emit: Arc<dyn Fn(Vec<AgentInstallProgress>) + Send + Sync>) -> Arc<Self> {
    Arc::new(Installs { entries: Default::default(), order: Default::default(), emit })
  }

  pub fn list(&self) -> Vec<AgentInstallProgress> {
    let entries = self.entries.lock();
    self.order.lock().iter().filter_map(|id| entries.get(id)).map(|e| {
      let mut p = e.progress.clone();
      p.log = e.log.lock().lines();
      p
    }).collect()
  }

  pub fn running(&self, agent: &str) -> bool {
    self.entries.lock().get(agent).is_some_and(|e| e.progress.status == AgentInstallStatus::Running)
  }

  fn push(&self) {
    (self.emit)(self.list());
  }

  fn set(&self, agent: &str, f: impl FnOnce(&mut Entry)) {
    if let Some(e) = self.entries.lock().get_mut(agent) {
      f(e);
    }
    self.push();
  }

  fn clear_stale_missing_node(&self, except: &str) {
    let mut dropped = Vec::new();
    {
      let mut entries = self.entries.lock();
      entries.retain(|id, e| {
        let stale = id != except && e.progress.status == AgentInstallStatus::Failed && e.progress.missing_node == Some(true);
        if stale {
          dropped.push(id.clone());
        }
        !stale
      });
      if !dropped.is_empty() {
        self.order.lock().retain(|id| !dropped.contains(id));
      }
    }
    if !dropped.is_empty() {
      self.push();
    }
  }

  /// Start `line` for `agent` unless an install is running already; `install_node` downloads Acpira's private portable
  /// Node.js LTS first when npm is missing. `done(success)` runs after the end has been pushed
  pub fn start(
    self: &Arc<Self>,
    agent: &str,
    line: String,
    registry: Arc<AgentRegistry>,
    install_node: bool,
    messages: Messages,
    done: impl FnOnce(bool) + Send + 'static,
  ) -> bool {
    {
      let mut entries = self.entries.lock();
      // Only one in-app install runs at a time on an engine: two concurrent installs would race on a missing portable
      // Node.js runtime or shared global npm prefix
      if entries.values().any(|e| e.progress.status == AgentInstallStatus::Running) {
        return false;
      }
      let log = Log::default();
      let cancel = Cancel::default();
      entries.insert(
        agent.to_owned(),
        Entry {
          progress: AgentInstallProgress {
            agent: agent.to_owned(),
            status: AgentInstallStatus::Running,
            log: vec![],
            proxy: None,
            prefix: None,
            error: None,
            missing_node: None,
          },
          log: Arc::new(Mutex::new(log)),
          cancel: Some(cancel),
        },
      );
      let mut order = self.order.lock();
      order.retain(|a| a != agent);
      order.push(agent.to_owned());
    }
    self.push();
    let me = self.clone();
    let agent = agent.to_owned();
    tokio::spawn(async move {
      let (log, cancel) = {
        let entries = me.entries.lock();
        let e = &entries[&agent];
        (e.log.clone(), e.cancel.clone().unwrap_or_default())
      };
      let push = {
        let me = me.clone();
        move || me.push()
      };
      let os = Os::current();
      let plan = match plan(&line, os).await {
        Ok(p) => p,
        Err(PlanError::NodeMissing) if install_node => {
          me.set(&agent, |e| {
            e.progress.proxy = crate::net_proxy::current();
          });
          let target = match super::node_runtime::PlatformTarget::current() {
            Ok(t) => t,
            Err(err) => {
              me.set(&agent, |e| {
                e.progress.status = AgentInstallStatus::Failed;
                e.progress.error = Some(format!("{err:#}"));
                e.cancel = None;
              });
              done(false);
              return;
            }
          };
          let installed = super::node_runtime::ensure_managed_node(
            super::node_runtime::managed_root(),
            target,
            None,
            cancel.clone(),
            log.clone(),
            Arc::new(push.clone()),
          )
          .await;
          match installed {
            Ok(_) => {
              // Portable Node.js is now installed: clear stale missing-Node failures on other agents
              me.clear_stale_missing_node(&agent);
              match plan(&line, os).await {
                Ok(p) => p,
                Err(PlanError::NodeMissing) => {
                  me.set(&agent, |e| {
                    e.progress.status = AgentInstallStatus::Failed;
                    e.progress.error = Some(messages.node_missing.clone());
                    e.progress.missing_node = Some(true);
                    e.cancel = None;
                  });
                  done(false);
                  return;
                }
              }
            }
            Err(err) if err.downcast_ref::<crate::http::archive::DownloadCancelled>().is_some() || cancel.is_cancelled() => {
              me.set(&agent, |e| {
                e.progress.status = AgentInstallStatus::Cancelled;
                e.cancel = None;
              });
              done(false);
              return;
            }
            Err(err) => {
              me.set(&agent, |e| {
                e.progress.status = AgentInstallStatus::Failed;
                e.progress.error = Some(format!("{err:#}"));
                e.cancel = None;
              });
              done(false);
              return;
            }
          }
        }
        Err(PlanError::NodeMissing) => {
          me.set(&agent, |e| {
            e.progress.status = AgentInstallStatus::Failed;
            e.progress.error = Some(messages.node_missing.clone());
            e.progress.missing_node = Some(true);
            e.cancel = None;
          });
          done(false);
          return;
        }
      };
      let native = registry.try_get(&agent).filter(|def| native::managed(def, &line));
      let repair = native.is_some() && registry.resolve_launcher(&agent).await.is_some_and(|l| l.native_missing().is_some());
      me.set(&agent, |e| {
        e.progress.proxy = plan.proxy.clone();
        e.progress.prefix = if repair { None } else { plan.prefix.clone() };
      });
      // Repair in place before trying any global rename. A running Windows CLI can lock the
      // adapter directory, and a different npm prefix would install a copy we never launch.
      let mut outcome = if repair { Outcome::Success } else { install_line(&line, &plan, &cancel, &log, &push).await };
      if let Some(def) = native && outcome == Outcome::Success {
        if !repair {
          registry.forget_resolved(&agent);
        }
        outcome = native::verify(&registry, def, &plan, &cancel, &log, &push).await;
      }
      if cancel.is_cancelled() {
        outcome = Outcome::Cancelled;
      }
      let ok = outcome == Outcome::Success;
      me.set(&agent, |e| {
        e.cancel = None;
        match &outcome {
          Outcome::Success => e.progress.status = AgentInstallStatus::Success,
          Outcome::Cancelled => e.progress.status = AgentInstallStatus::Cancelled,
          Outcome::Failed(code) => {
            e.progress.status = AgentInstallStatus::Failed;
            e.progress.error = Some((messages.failed)(*code));
          }
          Outcome::Incomplete(why) => {
            e.progress.status = AgentInstallStatus::Failed;
            e.progress.error = Some(why.clone());
          }
          Outcome::Spawn(why) => {
            e.progress.status = AgentInstallStatus::Failed;
            e.progress.error = Some((messages.spawn)(why));
          }
        }
      });
      done(ok);
    });
    true
  }

  pub fn cancel(&self, agent: &str) {
    if let Some(c) = self.entries.lock().get(agent).and_then(|e| e.cancel.clone()) {
      c.cancel();
    }
  }

  /// Stop every running install (engine shutdown)
  pub fn cancel_all(&self) {
    for c in self.entries.lock().values().filter_map(|e| e.cancel.clone()) {
      c.cancel();
    }
  }
}

/// Retry an interrupted npm upgrade once. EBUSY refers to the live source, never
/// evidence that deleting the destination is safe.
async fn install_line(line: &str, plan: &Plan, cancel: &Cancel, log: &Arc<Mutex<Log>>, push: &(impl Fn() + Send + Sync)) -> Outcome {
  for attempt in 0..=1 {
    if cancel.is_cancelled() {
      return Outcome::Cancelled;
    }
    log.lock().push(format!("$ {}", first_line(line)));
    push();
    let result = run(plan, cancel.clone(), log.clone(), push).await;
    if !matches!(result, Outcome::Failed(_)) || cancel.is_cancelled() {
      return result;
    }
    let lines = log.lock().lines();
    let last = lines.iter().rposition(|s| s.starts_with("$ ")).map_or(0, |i| i + 1);
    let lines = &lines[last..];
    if is_npm_global(line) && npm_field(lines, "code") == Some("EBUSY") && npm_field(lines, "syscall") == Some("rename") {
      if attempt == 1 {
        return Outcome::Incomplete(crate::i18n::t("host.installBusy"));
      }
      tokio::select! {
        _ = cancel.wait() => return Outcome::Cancelled,
        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
      }
    } else if attempt == 0 && let Some(dir) = stale_npm_backup(lines).filter(|p| p.is_dir()) {
      if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
        log.lock().push(format!("Could not remove {}: {e}", dir.display()));
        return result;
      }
      log.lock().push(format!("Removed {}, left by an interrupted npm install; retrying", dir.display()));
    } else {
      return result;
    }
  }
  Outcome::Failed(None)
}

fn npm_field<'a>(log: &'a [String], name: &str) -> Option<&'a str> {
  log.iter().rev().find_map(|l| {
    let rest = l.strip_prefix("npm error ").or_else(|| l.strip_prefix("npm ERR! "))?;
    rest.strip_prefix(name)?.strip_prefix(' ').map(str::trim)
  })
}

/// The backup folder npm names in a failed upgrade's log, when that is why it failed. Upgrading `<dir>/<pkg>`, npm
/// first renames it to `<dir>/.<pkg>-<hash>` (arborist `retire-path.js`: 8 characters of a hash of the path, so the same
/// every time) and deletes that after the new copy is in place. An install killed in between leaves the backup behind,
/// and every later install fails renaming onto it with ENOTEMPTY / EEXIST / EPERM. Only a destination of exactly that
/// shape, next to the package and inside `node_modules`, is returned, so nothing but npm's own leftover is ever removed.
fn stale_npm_backup(log: &[String]) -> Option<std::path::PathBuf> {
  let field = |name: &str| npm_field(log, name);
  if !matches!(field("code")?, "ENOTEMPTY" | "EEXIST" | "EPERM") || field("syscall")? != "rename" {
    return None;
  }
  let (from, dest) = (Path::new(field("path")?), Path::new(field("dest")?));
  let name = from.file_name()?.to_str()?;
  let backup = dest.file_name()?.to_str()?;
  let hash = backup.strip_prefix('.')?.strip_prefix(name)?.strip_prefix('-')?;
  let in_node_modules = from.ancestors().any(|a| a.file_name().is_some_and(|n| n == "node_modules"));
  (dest.parent()? == from.parent()? && in_node_modules && hash.len() == 8 && hash.chars().all(|c| c.is_ascii_alphanumeric()))
    .then(|| dest.to_path_buf())
}

/// The first line of a multi-line PowerShell block, for the log's command echo
fn first_line(line: &str) -> String {
  let mut lines = line.lines().map(str::trim).filter(|l| !l.is_empty());
  let first = lines.next().unwrap_or_default().to_owned();
  if lines.next().is_some() { format!("{first} …") } else { first }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn npm_global_lines_are_recognized_and_get_the_user_prefix() {
    assert!(is_npm_global("npm install -g --include=optional @agentclientprotocol/codex-acp@2.1.1"));
    assert!(is_npm_global("npm i --global pi-acp"));
    assert!(!is_npm_global("npm install pi-acp"));
    assert!(!is_npm_global("curl -fsSL https://opencode.ai/install | bash"));
    assert_eq!(
      with_user_prefix("npm install -g --ignore-scripts @earendil-works/pi-coding-agent pi-acp"),
      "npm install -g --prefix \"$HOME/.local\" --ignore-scripts @earendil-works/pi-coding-agent pi-acp"
    );
  }

  #[test]
  fn output_is_cleaned_and_carriage_return_progress_collapses() {
    assert_eq!(clean("\x1b[32m✓\x1b[0m Installed\x1b]8;;https://x\x07link\x1b]8;;\x07  "), "✓ Installedlink");
    let mut log = Log::default();
    let mut out = Splitter::default();
    let mut err = Splitter::default();
    for p in out.feed(b"Downloading\n 10%\r 50%\r") {
      log.apply(0, p);
    }
    for p in err.feed(b"warn: slow\n") {
      log.apply(1, p);
    }
    for p in out.feed(b"100%\r\ndone\n") {
      log.apply(0, p);
    }
    // The progress line is rewritten in place even though stderr printed after it
    assert_eq!(log.lines(), vec!["Downloading", "100%", "warn: slow", "done"]);
    // A UTF-8 character split across two reads arrives whole
    let mut s = Splitter::default();
    let bytes = "安装完成\n".as_bytes();
    let mut pieces = s.feed(&bytes[..4]);
    pieces.extend(s.feed(&bytes[4..]));
    assert_eq!(pieces, vec![Piece::Line("安装完成".into())]);
  }

  #[test]
  fn the_log_keeps_only_its_tail() {
    let mut log = Log::default();
    for i in 0..(LOG_LINES + 10) {
      log.apply(0, Piece::Line(format!("line {i}")));
    }
    let lines = log.lines();
    assert_eq!(lines.len(), LOG_LINES);
    assert_eq!(lines[0], "line 10");
  }

  /// The PowerShell source inside a Windows plan's bootstrap
  fn windows_source(args: &[String]) -> String {
    let boot = args.last().unwrap();
    let b64 = boot.split_once("FromBase64String('").unwrap().1.split_once("')").unwrap().0;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
    String::from_utf16(&bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect::<Vec<_>>()).unwrap()
  }

  #[test]
  fn the_windows_plan_carries_utf8_tls_the_proxy_and_the_exit_code() {
    let (program, args) = powershell("npm install -g pi-acp", Some("http://127.0.0.1:7890"));
    assert_eq!(program, "powershell.exe");
    assert!(args.contains(&"-NonInteractive".to_owned()) && args.contains(&"Bypass".to_owned()));
    // The bootstrap crosses the process command line: no double quotes for a second parser to mangle
    assert!(!args.iter().any(|a| a == "-EncodedCommand") && !args.last().unwrap().contains('"'));
    let src = windows_source(&args);
    assert!(src.contains("OutputEncoding"));
    assert!(src.contains("Tls12"));
    assert!(src.contains("New-Object System.Net.WebProxy('http://127.0.0.1:7890', $true)"));
    assert!(src.contains("npm install -g pi-acp\nif (-not $?)"));
    // A SOCKS proxy is left to the environment: .NET's WebProxy speaks HTTP only
    let (_, args) = powershell("irm x | iex", Some("socks5://127.0.0.1:1080"));
    assert!(!windows_source(&args).contains("WebProxy"));
  }

  /// Windows PowerShell runs these; `ACPIRA_TEST_POWERSHELL` points elsewhere
  fn real_powershell() -> Option<String> {
    std::env::var("ACPIRA_TEST_POWERSHELL").ok().or_else(|| cfg!(windows).then(|| "powershell.exe".into()))
  }

  #[tokio::test]
  async fn windows_install_exit_codes_follow_the_line_and_stderr_stays_text() {
    let Some(shell) = real_powershell() else { return };
    for (line, code) in [
      // agy's install.ps1 when agy.exe is already there: strict mode and no native command
      ("iex 'Set-StrictMode -Version Latest; $ErrorActionPreference = \"Stop\"; Write-Host \"already installed\"'", 0),
      // A vendor script that absorbs its own native failure
      ("iex 'try { cmd /c exit 4 } catch {}; $done = 1'", 0),
      ("cmd /c exit 3", 3),
      ("Get-Item 'C:\\acpira-missing\\nothing'", 1),
      ("iex 'throw \"Fatal: Installation failed.\"'", 1),
    ] {
      let (_, args) = powershell(line, None);
      // The engine's own spawn path, so its Windows argument quoting is what PowerShell parses
      let output = crate::platform::command::command(&shell, &args).output().await.unwrap();
      let stderr = String::from_utf8_lossy(&output.stderr);
      assert_eq!(output.status.code(), Some(code), "{line}: {stderr}");
      assert!(!stderr.contains("CLIXML"), "{line}: {stderr}");
    }
  }

  #[cfg(unix)]
  #[test]
  fn an_unwritable_prefix_is_detected() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mine = dir.path().join("mine");
    std::fs::create_dir_all(mine.join("lib/node_modules")).unwrap();
    assert!(prefix_writable(&mine));
    // A prefix whose lib does not exist yet is judged by the deepest existing parent
    assert!(prefix_writable(&dir.path().join("fresh")));
    let locked = dir.path().join("locked");
    std::fs::create_dir_all(locked.join("lib/node_modules")).unwrap();
    std::fs::set_permissions(locked.join("lib/node_modules"), std::fs::Permissions::from_mode(0o555)).unwrap();
    // root writes anywhere: the check is only meaningful for an ordinary user
    // SAFETY: geteuid takes no arguments and cannot fail
    if unsafe { libc::geteuid() } != 0 {
      assert!(!prefix_writable(&locked));
    }
    std::fs::set_permissions(locked.join("lib/node_modules"), std::fs::Permissions::from_mode(0o755)).unwrap();
  }

  #[cfg(unix)]
  fn posix_plan(line: &str) -> Plan {
    Plan { program: posix_shell(), args: vec!["-c".into(), line.into()], env: vec![], proxy: None, prefix: None }
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn a_run_streams_both_outputs_and_reports_the_exit_code() {
    let log = Arc::new(Mutex::new(Log::default()));
    let ok = run(&posix_plan("echo out; echo err >&2; printf '1%%\\r2%%\\r'; echo done"), Cancel::default(), log.clone(), || {}).await;
    assert_eq!(ok, Outcome::Success);
    let lines = log.lock().lines();
    for want in ["out", "err", "done"] {
      assert!(lines.iter().any(|l| l == want), "{want} in {lines:?}");
    }
    assert!(!lines.iter().any(|l| l == "1%"), "{lines:?}");
    let log = Arc::new(Mutex::new(Log::default()));
    assert_eq!(run(&posix_plan("echo nope; exit 3"), Cancel::default(), log, || {}).await, Outcome::Failed(Some(3)));
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn cancelling_ends_the_whole_group() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("child.pid");
    // The installer starts a grandchild that would outlive a plain kill of the shell
    let line = format!("sleep 30 & echo $! > '{}'; wait", marker.display());
    let cancel = Cancel::default();
    let c = cancel.clone();
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(300)).await;
      c.cancel();
    });
    let log = Arc::new(Mutex::new(Log::default()));
    let started = std::time::Instant::now();
    assert_eq!(run(&posix_plan(&line), cancel, log, || {}).await, Outcome::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid: i32 = std::fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
    // SAFETY: signal 0 only checks whether the pid exists
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    assert!(!alive, "grandchild {pid} survived the cancel");
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn a_busy_rename_retries_once_without_deleting_the_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let pkg = tmp.path().join("node_modules/@scope/adapter");
    let backup = pkg.with_file_name(".adapter-12345678");
    std::fs::create_dir_all(&backup).unwrap();
    let plan = posix_plan(&format!(
      "printf 'npm error code EBUSY\\nnpm error syscall rename\\nnpm error path {}\\nnpm error dest {}\\n' >&2; exit 1",
      pkg.display(), backup.display()
    ));
    let log = Arc::new(Mutex::new(Log::default()));
    let result = install_line("npm install -g @scope/adapter", &plan, &Cancel::default(), &log, &|| {}).await;
    assert!(matches!(result, Outcome::Incomplete(_)));
    assert_eq!(log.lock().lines().iter().filter(|l| l.contains("EBUSY")).count(), 2);
    assert!(backup.is_dir());
  }

  #[test]
  fn only_npms_own_backup_folder_is_named_as_stale() {
    let log = |code: &str, path: &str, dest: &str| -> Vec<String> {
      [format!("npm error code {code}"), "npm error syscall rename".into(), format!("npm error path {path}"), format!("npm error dest {dest}"), "npm error errno -66".into()].into()
    };
    let pkg = "/u/.local/lib/node_modules/@agentclientprotocol/claude-agent-acp";
    let backup = "/u/.local/lib/node_modules/@agentclientprotocol/.claude-agent-acp-dcSYAPpJ";
    assert_eq!(stale_npm_backup(&log("ENOTEMPTY", pkg, backup)), Some(backup.into()));
    // The old prefix of npm 6
    let old: Vec<String> = log("ENOTEMPTY", pkg, backup).iter().map(|l| l.replace("npm error ", "npm ERR! ")).collect();
    assert_eq!(stale_npm_backup(&old), Some(backup.into()));
    // Another failure, another folder, or one outside node_modules is left alone
    assert_eq!(stale_npm_backup(&log("EACCES", pkg, backup)), None);
    assert_eq!(stale_npm_backup(&log("ENOTEMPTY", pkg, "/u/.local/lib/node_modules/@agentclientprotocol/codex-acp")), None);
    assert_eq!(stale_npm_backup(&log("ENOTEMPTY", pkg, "/u/elsewhere/.claude-agent-acp-dcSYAPpJ")), None);
    assert_eq!(stale_npm_backup(&log("ENOTEMPTY", "/u/x/claude-agent-acp", "/u/x/.claude-agent-acp-dcSYAPpJ")), None);
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn an_npm_backup_left_in_the_way_is_cleared_and_the_install_retried() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().join("lib/node_modules/@scope");
    let pkg = scope.join("pkg");
    let backup = scope.join(".pkg-AbCd1234");
    std::fs::create_dir_all(backup.join("dist")).unwrap();
    // A stand-in for npm: fails like it while the backup exists, succeeds once it is gone
    let script = dir.path().join("npm");
    std::fs::write(
      &script,
      format!(
        "#!/bin/sh\nif [ -d '{b}' ]; then printf 'npm error code ENOTEMPTY\\nnpm error syscall rename\\nnpm error path {p}\\nnpm error dest {b}\\n' >&2; exit 190; fi\necho installed\n",
        b = backup.display(),
        p = pkg.display()
      ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let installs = Installs::new(Arc::new(|_| {}));
    let messages = Messages { node_missing: "node".into(), failed: Box::new(|c| format!("failed {c:?}")), spawn: Box::new(|w| w.to_owned()) };
    let (tx, rx) = tokio::sync::oneshot::channel();
    // The PATH entry makes `npm` the stand-in (and keeps the plan from probing the real npm)
    let line = format!("PATH='{}':$PATH npm install -g @scope/pkg", dir.path().display());
    installs.start("mine", line, Arc::new(AgentRegistry::new(&serde_json::Value::Null)), false, messages, move |ok| {
      let _ = tx.send(ok);
    });
    let ok = rx.await.unwrap();
    let last = installs.list().pop().unwrap();
    assert!(ok, "{:?}", last.log);
    assert!(!backup.exists());
    assert!(last.log.iter().any(|l| l == "installed"), "{:?}", last.log);
  }

  #[tokio::test]
  async fn installs_push_progress_and_end_with_the_outcome() {
    let pushed: Arc<Mutex<Vec<Vec<AgentInstallProgress>>>> = Default::default();
    let p = pushed.clone();
    let installs = Installs::new(Arc::new(move |list| p.lock().push(list)));
    let messages = || Messages {
      node_missing: "node".into(),
      failed: Box::new(|code| format!("failed {code:?}")),
      spawn: Box::new(|why| format!("spawn {why}")),
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let registry = Arc::new(AgentRegistry::new(&serde_json::Value::Null));
    let line = if cfg!(windows) { "Write-Output hello; exit 2" } else { "echo hello; exit 2" };
    assert!(installs.start("mine", line.into(), registry.clone(), false, messages(), move |ok| {
      let _ = tx.send(ok);
    }));
    // A second click (same agent or another agent) while one runs starts nothing
    assert!(!installs.start("mine", "echo again".into(), registry.clone(), false, messages(), |_| {}));
    assert!(!installs.start("other", "echo other".into(), registry.clone(), false, messages(), |_| {}));
    assert!(!rx.await.unwrap());
    let last = installs.list().pop().unwrap();
    assert_eq!(last.status, AgentInstallStatus::Failed);
    assert_eq!(last.error.as_deref(), Some("failed Some(2)"));
    assert!(last.log.iter().any(|l| l == "hello"), "{:?}", last.log);
    assert_eq!(pushed.lock().first().unwrap()[0].status, AgentInstallStatus::Running);
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn devin_posix_install_skips_interactive_setup_and_keeps_real_failures() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let curl = dir.path().join("curl");
    let target = dir.path().join("installed-devin");
    let devin_line = super::super::registry::AgentRegistry::with_os(&serde_json::json!({}), Os::Posix)
      .install("devin")
      .and_then(|i| i.command)
      .expect("devin POSIX install command");
    let base_plan = plan(&devin_line, Os::Posix).await.expect("devin plan");
    assert_ne!(base_plan.args[1], devin_line, "devin POSIX plan should wrap the raw curl|bash line");

    let path_env = format!("{}:{}", dir.path().display(), std::env::var("PATH").unwrap_or_default());
    let run_with_curl = |body: String| {
      std::fs::write(&curl, body).unwrap();
      std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
      let mut p = base_plan.clone();
      p.env.push(("PATH".into(), path_env.clone()));
      let log = Arc::new(Mutex::new(Log::default()));
      async move {
        let outcome = run(&p, Cancel::default(), log.clone(), || {}).await;
        (outcome, log.lock().lines())
      }
    };

    // Realistic install.sh ending with `"$VERSION_DIR/bin/$COMPILED_BIN_NAME" setup`, where `devin setup` exits 1 without a TTY
    let vendor_ok = format!(
      "#!/bin/sh\ncat <<'EOF'\n#!/usr/bin/env bash\nset -euo pipefail\nVERSION_DIR='{d}'\nCOMPILED_BIN_NAME='devin'\n\
       mkdir -p \"$VERSION_DIR/bin\"\n\
       printf '#!/bin/sh\\nif [ \"$1\" = setup ]; then echo \"Error: Login canceled\" >&2; exit 1; fi\\n' > \"$VERSION_DIR/bin/$COMPILED_BIN_NAME\"\n\
       chmod +x \"$VERSION_DIR/bin/$COMPILED_BIN_NAME\"\n\
       cp \"$VERSION_DIR/bin/$COMPILED_BIN_NAME\" '{t}'\n\
       echo 'Installed devin v3000.18.13'\n\
       echo 'Run devin setup'\n\
       \"$VERSION_DIR/bin/$COMPILED_BIN_NAME\" setup\n\
       EOF\n",
      d = dir.path().join("ver").display(),
      t = target.display(),
    );
    let (outcome, lines) = run_with_curl(vendor_ok).await;
    assert_eq!(outcome, Outcome::Success, "lines: {lines:?}");
    assert!(target.exists(), "installer body must still run");
    assert!(lines.iter().any(|l| l == "Installed devin v3000.18.13"), "{lines:?}");
    assert!(lines.iter().any(|l| l == "Run devin setup"), "echo prose ending in setup must stay intact: {lines:?}");
    assert!(!lines.iter().any(|l| l.contains("Login canceled")), "interactive setup must not run: {lines:?}");

    // Download error from curl itself still fails with curl's exit code instead of running an empty bash script
    let (outcome, lines) = run_with_curl("#!/bin/sh\necho 'curl: (22) 502 Bad Gateway' >&2\nexit 22\n".into()).await;
    assert_eq!(outcome, Outcome::Failed(Some(22)), "lines: {lines:?}");

    // Failure inside install.sh before the trailing setup step still fails
    let vendor_checksum_fail = "#!/bin/sh\ncat <<'EOF'\n#!/usr/bin/env bash\nset -euo pipefail\necho 'Error: Checksum mismatch' >&2\nexit 1\n\"$VERSION_DIR/bin/$COMPILED_BIN_NAME\" setup\nEOF\n";
    let (outcome, lines) = run_with_curl(vendor_checksum_fail.into()).await;
    assert_eq!(outcome, Outcome::Failed(Some(1)), "lines: {lines:?}");
    assert!(lines.iter().any(|l| l.contains("Checksum mismatch")), "{lines:?}");
  }
}
