//! The SSH hosts this machine works on and their helper channels. `connections.json` under ACPIRA_HOME keeps each host's
//! alias, the disabled flag and the machine id seen on the first connection; it is shared by every
//! engine on the machine, so edits go through the file lock and re-read the file first.
//!
//! A host connects on demand (an op from the page, or `ensure` from a session). One driver task per host runs the
//! attempt (resolve, probe, download and upload when needed, start the helper), then watches the channel and reconnects with a
//! backoff when it drops. Failures only the user can settle (a host key, a locked key, a refusal, another machine behind
//! the alias, an unsupported platform, no ssh) stop the driver; the rest retry. Every change is pushed to the pages

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use acpira_shared::remote::{
  ConnectFailure, ConnectStep, ConnectionError, ConnectionOp, ConnectionState, ConnectionView, InboundPeer, RemoteDirEntry, SshHost, is_alias,
  normalize_remote_path, parse_remote_folder,
};
use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::client::{ClientOpts, RemoteClient};
use super::deploy;
use super::ssh::{self, Host};
use crate::accounts::account_manager::RunInTerminal;
use crate::store::transcript_store::LogFn;

pub type Listener = Arc<dyn Fn(&[ConnectionView]) + Send + Sync>;
/// Every project folder of the list, `ssh://` forms among them (the session manager's categories)
pub type ProjectsFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;
/// The helper binary for a platform name, None when this machine has none
pub type BinaryFn = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// How often a connected host's round trip is looked at for the page
const RTT_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct ConnectionsOpts {
  pub ssh: PathBuf,
  pub binary: BinaryFn,
  pub version: String,
  pub client: ClientOpts,
  pub retry_base: Duration,
  pub retry_max: Duration,
  /// Where a missing platform build is fetched from and what vouches for it (GitHub, the mirror and Open VSX; a local
  /// server and a test key in tests)
  pub releases: super::fetch::Sources,
}

impl Default for ConnectionsOpts {
  fn default() -> ConnectionsOpts {
    ConnectionsOpts {
      ssh: ssh::ssh_program(),
      binary: Arc::new(deploy::local_binary),
      version: acpira_shared::version::VERSION.to_owned(),
      client: ClientOpts::default(),
      retry_base: Duration::from_secs(1),
      retry_max: Duration::from_secs(60),
      releases: super::fetch::Sources::default(),
    }
  }
}

/// One host in connections.json
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
  alias: String,
  // A `mode` left by engines that had one run mode per host is ignored: the agent decides (`sshLocalAgents`), unless
  // `local_agents` says otherwise for it here
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  disabled: bool,
  /// What the first connection found behind the alias (`/etc/machine-id`, the Mac's hardware UUID)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  machine_id: Option<String>,
  /// This machine's model sources stay off the host (`host_models.rs`)
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  models_off: bool,
  /// `ConnectionView::local_agents`
  #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
  local_agents: BTreeMap<String, bool>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  session_control: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileShape {
  #[serde(default)]
  hosts: Vec<Saved>,
}

/// A host's runtime state beside what is saved
#[derive(Default)]
struct Live {
  state: ConnectionState,
  step: Option<ConnectStep>,
  detail: Option<String>,
  error: Option<ConnectionError>,
  address: Option<String>,
  identity_file: Option<String>,
  rtt_ms: Option<u32>,
  remote_version: Option<String>,
  launchable_agents: Vec<String>,
  client: Option<Arc<RemoteClient>>,
  // Foreground requests still establishing the channel (including a terminal opening).
  opening: Arc<()>,
  driver: Option<tokio::task::AbortHandle>,
  /// Bumped by each connect / disconnect; a driver whose generation is no longer current stops touching the state
  generation: u64,
  /// The user disconnected it: background work (`follow`) leaves it off until something else connects it
  parked: bool,
}

struct Entry {
  saved: Saved,
  live: Live,
}

/// Why an attempt failed
struct Failure {
  kind: ConnectFailure,
  step: ConnectStep,
  message: String,
  /// The attempt started a copy already on the host (no upload): a start failure may mean that copy is broken
  used_installed: bool,
}

impl Failure {
  fn new(kind: ConnectFailure, step: ConnectStep, message: impl Into<String>) -> Failure {
    Failure { kind, step, message: message.into(), used_installed: false }
  }

  /// Only the user can settle these: no retry
  fn is_final(&self) -> bool {
    !matches!(self.kind, ConnectFailure::Network | ConnectFailure::Other)
  }
}

pub struct Connections {
  file: PathBuf,
  draining: std::sync::atomic::AtomicBool,
  cache: PathBuf,
  /// Platform builds fetched from a release (`fetch.rs`), under the upload cache
  builds: PathBuf,
  home: PathBuf,
  opts: ConnectionsOpts,
  log: LogFn,
  terminal: Option<RunInTerminal>,
  hosts: Mutex<Vec<Entry>>,
  /// The peers reaching this engine over SSH right now, by their wire (`sidecar/server.rs`)
  inbound: Mutex<Vec<(u64, InboundPeer)>>,
  listeners: Mutex<Vec<(u64, Listener)>>,
  seq: AtomicU64,
  projects: Mutex<Option<ProjectsFn>>,
  /// Bumped on every push: `ensure` waits on it
  changed: tokio::sync::watch::Sender<u64>,
  /// Wakes drivers waiting out a backoff (back from sleep, a network switch)
  kick: tokio::sync::Notify,
  /// What each host's engine said it takes beyond the protocol (`helloOk.features`), and the helper channel it said
  /// it through (`session_manager/hosts.rs`). Holds only while that channel is the host's current one and the link
  /// stays up: the engine that answers next may be an update
  engine_features: Mutex<std::collections::HashMap<String, (super::client::ClientToken, Vec<String>)>>,
  /// Where this machine's built-in agent settings last landed on each host (`remote/host_models.rs`): kept apart
  /// (true) or merged into the host's own (false). Kept while the host is away
  settings_apart: Mutex<std::collections::HashMap<String, bool>>,
  /// Opens a Codex session's way to its `codex exec-server` on a host (`remote/codex_exec.rs`)
  pub codex: super::codex_exec::Tunnels,
  me: Weak<Connections>,
}

impl Connections {
  /// `root` is ACPIRA_HOME (connections.json, the upload cache under `run/`), `home` the user's home (~/.ssh/config)
  pub fn new(root: &Path, home: &Path, log: LogFn, terminal: Option<RunInTerminal>, opts: ConnectionsOpts) -> Arc<Connections> {
    let file = root.join("connections.json");
    let hosts = match read_file(&file) {
      Ok(f) => f.hosts.into_iter().map(|saved| Entry { saved, live: Live::default() }).collect(),
      Err(e) => {
        log(&format!("{}: {e}", file.display()));
        vec![]
      }
    };
    Arc::new_cyclic(|me| Connections {
      file,
      draining: Default::default(),
      cache: root.join("run").join("remote"),
      builds: root.join("run").join("remote").join("builds"),
      home: home.to_path_buf(),
      opts,
      log,
      terminal,
      hosts: Mutex::new(hosts),
      inbound: Default::default(),
      listeners: Default::default(),
      seq: AtomicU64::new(1),
      projects: Default::default(),
      changed: tokio::sync::watch::channel(0).0,
      kick: Default::default(),
      engine_features: Default::default(),
      settings_apart: Default::default(),
      codex: Default::default(),
      me: me.clone(),
    })
  }

  pub fn set_projects(&self, f: ProjectsFn) {
    *self.projects.lock() = Some(f);
  }

  pub fn subscribe(&self, f: Listener) -> u64 {
    let id = self.seq.fetch_add(1, Ordering::Relaxed);
    self.listeners.lock().push((id, f));
    id
  }

  pub fn unsubscribe(&self, id: u64) {
    self.listeners.lock().retain(|(i, _)| *i != id);
  }

  pub fn views(&self) -> Vec<ConnectionView> {
    let projects = self.projects.lock().clone().map(|f| f()).unwrap_or_default();
    self
      .hosts
      .lock()
      .iter()
      .map(|e| ConnectionView {
        alias: e.saved.alias.clone(),
        disabled: e.saved.disabled,
        models_off: e.saved.models_off,
        local_agents: e.saved.local_agents.clone(),
        session_control: e.saved.session_control,
        launchable_agents: e.live.launchable_agents.clone(),
        state: e.live.state,
        step: e.live.step,
        detail: e.live.detail.clone(),
        error: e.live.error.clone(),
        address: e.live.address.clone(),
        identity_file: e.live.identity_file.clone(),
        rtt_ms: e.live.rtt_ms,
        remote_version: e.live.remote_version.clone(),
        projects: projects.iter().filter(|p| parse_remote_folder(p).is_some_and(|f| f.alias == e.saved.alias)).cloned().collect(),
      })
      .collect()
  }

  /// The peer's list view supplies the picker even when the session on screen runs locally.
  pub(crate) fn set_launchable_agents(&self, alias: &str, agents: Vec<String>) {
    {
      let mut hosts = self.hosts.lock();
      let Some(e) = hosts.iter_mut().find(|e| e.saved.alias == alias) else { return };
      if e.live.launchable_agents == agents {
        return;
      }
      e.live.launchable_agents = agents;
    }
    self.emit();
  }

  /// The computers reaching this engine over SSH, one entry per machine (a reconnect overlaps its old wire for a
  /// moment), by name
  pub fn inbound(&self) -> Vec<InboundPeer> {
    let mut list: Vec<InboundPeer> = vec![];
    // The newest wire of a machine describes it
    for (_, p) in self.inbound.lock().iter().rev() {
      if !list.iter().any(|q| q.machine == p.machine) {
        list.push(p.clone());
      }
    }
    list.sort_by(|a, b| (a.name.as_deref().unwrap_or(""), &a.machine).cmp(&(b.name.as_deref().unwrap_or(""), &b.machine)));
    list
  }

  /// A peer wire joined from another machine's engine; the pages hear of it
  pub fn peer_joined(&self, wire: u64, peer: InboundPeer) {
    self.inbound.lock().push((wire, peer));
    self.emit();
  }

  /// A wire left; the pages hear of it when it was such a peer's
  pub fn peer_left(&self, wire: u64) {
    let mut inbound = self.inbound.lock();
    let before = inbound.len();
    inbound.retain(|(w, _)| *w != wire);
    let gone = inbound.len() != before;
    drop(inbound);
    if gone {
      self.emit();
    }
  }

  pub fn emit(&self) {
    let views = self.views();
    let ls: Vec<Listener> = self.listeners.lock().iter().map(|(_, f)| f.clone()).collect();
    for f in ls {
      f(&views);
    }
    self.changed.send_modify(|n| *n += 1);
  }

  /// What the host's engine said it takes (`helloOk.features`), heard on reaching it through `client`; listeners
  /// hear of it
  pub fn set_engine_features(&self, alias: &str, client: &RemoteClient, features: Vec<String>) {
    let token = client.token();
    let changed = {
      let mut known = self.engine_features.lock();
      let same = known.get(alias).is_some_and(|(t, f)| t.is(client) && *f == features);
      if !same {
        known.insert(alias.to_owned(), (token, features));
      }
      !same
    };
    if changed {
      self.emit();
    }
  }

  /// The host's engine link dropped: what it takes is not known again until it answers anew
  pub fn forget_engine_features(&self, alias: &str) {
    if self.engine_features.lock().remove(alias).is_some() {
      self.emit();
    }
  }

  /// Where the last push of this machine's settings landed on the host (`settings_apart`)
  pub fn set_settings_apart(&self, alias: &str, apart: bool) {
    self.settings_apart.lock().insert(alias.to_owned(), apart);
  }

  /// Whether the host keeps this machine's settings apart and reads them for its sessions; None before the first push
  pub fn settings_apart(&self, alias: &str) -> Option<bool> {
    self.settings_apart.lock().get(alias).copied()
  }

  /// Whether this machine's model sources go to the host (its `modelsOff` switch is off)
  pub fn models_on(&self, alias: &str) -> bool {
    self.hosts.lock().iter().find(|e| e.saved.alias == alias).is_some_and(|e| !e.saved.models_off)
  }

  /// Where the host itself says `agent` runs in its folders (`ConnectionView::local_agents`): on this machine or not;
  /// None when it leaves that to the agent's own setting
  pub fn local_agent(&self, alias: &str, agent: &str) -> Option<bool> {
    self.hosts.lock().iter().find(|e| e.saved.alias == alias).and_then(|e| e.saved.local_agents.get(agent).copied())
  }

  /// Whether the host's engine takes `feature`; None until this engine has reached it through the helper channel
  /// that is up now (a reconnected helper may lead to an updated engine before the old link has wound down)
  pub fn engine_offers(&self, alias: &str, feature: &str) -> Option<bool> {
    self.engine_client(alias, feature).map(|(_, offers)| offers)
  }

  /// The helper channel up now with whether the engine that answered through it takes `feature`, as one pair: what
  /// goes through this channel is decided by its own engine's answer even if the helper is replaced meanwhile
  pub fn engine_client(&self, alias: &str, feature: &str) -> Option<(RemoteClient, bool)> {
    let current = self.client(alias)?;
    let offers = self.engine_features.lock().get(alias).filter(|(t, _)| t.is(&current)).map(|(_, f)| f.iter().any(|x| x == feature))?;
    Some((current, offers))
  }

  /// The host as this manager's ssh reaches it, for a command of its own beside the helper channel (a bulk upload)
  pub(crate) fn host(&self, alias: &str) -> Host {
    Host::new(self.opts.ssh.clone(), alias)
  }

  /// Where uploads are prepared: `<ACPIRA_HOME>/run/remote`
  pub(crate) fn cache_dir(&self) -> &Path {
    &self.cache
  }

  pub(crate) fn log_line(&self, line: &str) {
    (self.log)(line);
  }

  /// The host's helper channel while it is up
  pub fn client(&self, alias: &str) -> Option<RemoteClient> {
    self.hosts.lock().iter().find(|e| e.saved.alias == alias).and_then(|e| e.live.client.as_deref().cloned())
  }

  /// Whether the host's helper channel is up now
  pub fn is_up(&self, alias: &str) -> bool {
    self.client(alias).is_some_and(|c| c.closed_reason().is_none())
  }

  /// Resolves once the host's helper channel is up (at once when it already is)
  pub async fn until_up(&self, alias: &str) {
    let mut rx = self.changed.subscribe();
    while !self.is_up(alias) {
      // The sender lives as long as `self`, so this never ends in an error while anyone can still call
      if rx.changed().await.is_err() {
        std::future::pending::<()>().await;
      }
    }
  }

  /// The host's channel, connecting when it is not already: waits up to `wait` for the attempt (a reconnect in
  /// progress included). A disabled or unknown host, or a failure only the user can settle, answers at once
  pub async fn ensure(&self, alias: &str, wait: Duration) -> Result<Arc<RemoteClient>> {
    let _opening = self.hosts.lock().iter().find(|e| e.saved.alias == alias).map(|e| e.live.opening.clone());
    self.reach(alias, wait, false).await
  }

  /// `ensure` for background work (the host's list, `session_manager/hosts.rs`): it starts a host that is simply off,
  /// but never one the user disconnected, nor retries a failure only the user can settle; it waits for those instead
  pub async fn follow(&self, alias: &str, wait: Duration) -> Result<RemoteClient> {
    self.reach(alias, wait, true).await.map(|c| (*c).clone())
  }

  async fn reach(&self, alias: &str, wait: Duration, background: bool) -> Result<Arc<RemoteClient>> {
    let mut rx = self.changed.subscribe();
    let deadline = tokio::time::Instant::now() + wait;
    let mut started = false;
    loop {
      let (state, error, disabled, driving, parked) = {
        let hosts = self.hosts.lock();
        if background && self.draining.load(Ordering::Acquire) {
          bail!("the engine is draining");
        }
        let Some(e) = hosts.iter().find(|e| e.saved.alias == alias) else { bail!("{alias} is not among the connections") };
        if let Some(c) = &e.live.client
          && c.closed_reason().is_none()
        {
          return Ok(c.clone());
        }
        (e.live.state, e.live.error.clone(), e.saved.disabled, e.live.driver.is_some(), e.live.parked)
      };
      if disabled {
        bail!("the connection to {alias} is turned off");
      }
      match (state, driving) {
        (ConnectionState::Off, _) if background && parked => {}
        (ConnectionState::Error, false) if background => {}
        // A failure that stopped the driver: only this caller's own fresh attempt may answer it
        (ConnectionState::Error, false) | (ConnectionState::Off, _) if !started => {
          started = true;
          self.start_driver(alias, false, background);
        }
        (ConnectionState::Error, false) => {
          let e = error.map(|e| e.message).unwrap_or_default();
          bail!("cannot connect to {alias}: {e}");
        }
        _ => {}
      }
      if tokio::time::timeout_at(deadline, rx.changed()).await.is_err() {
        let why = error.map(|e| format!(": {}", e.message)).unwrap_or_default();
        bail!("no connection to {alias} yet{why}");
      }
    }
  }

  /// Wake every driver waiting out a backoff
  pub fn kick(&self) {
    self.kick.notify_waiters();
  }

  /// The hosts ~/.ssh/config names, for the add dialog
  pub async fn ssh_hosts(&self) -> Vec<SshHost> {
    let home = self.home.clone();
    tokio::task::spawn_blocking(move || super::ssh_config::list_hosts(&home)).await.unwrap_or_default()
  }

  /// A folder on the host for the folder picker (the host's home when `path` is None): the normalized path and its
  /// entries, folders and files, by name
  pub async fn browse(&self, alias: &str, path: Option<&str>) -> Result<(String, Vec<RemoteDirEntry>)> {
    let client = self.ensure(alias, Duration::from_secs(60)).await?;
    let path = match path {
      Some(p) => normalize_remote_path(p).ok_or_else(|| anyhow!("{p} is not an absolute path"))?,
      None => normalize_remote_path(&client.hello().home).unwrap_or_else(|| "/".into()),
    };
    let reply = client.call("list", json!({ "path": path })).await?;
    let entries = reply
      .value
      .get("entries")
      .and_then(Value::as_array)
      .map(|list| {
        list
          .iter()
          .filter_map(|e| {
            let name = e.get("name")?.as_str()?.to_owned();
            let dir = e.get("kind").and_then(Value::as_str) == Some("dir");
            let git = e.get("git").and_then(Value::as_bool).unwrap_or(false);
            Some(RemoteDirEntry { name, dir, git })
          })
          .collect()
      })
      .unwrap_or_default();
    Ok((path, entries))
  }

  pub async fn op(&self, op: ConnectionOp) -> Result<()> {
    match op {
      ConnectionOp::Add { alias } => {
        if !is_alias(&alias) {
          bail!("\"{alias}\" is not a host name ssh takes");
        }
        let a = alias.clone();
        self
          .edit(move |hosts| match hosts.iter_mut().find(|h| h.alias == a) {
            Some(h) => h.disabled = false,
            None => hosts.push(Saved { alias: a, disabled: false, machine_id: None, models_off: false, local_agents: BTreeMap::new(), session_control: false }),
          })
          .await?;
        self.connect(&alias, false);
      }
      ConnectionOp::Remove { alias } => {
        self.stop(&alias, None);
        let a = alias.clone();
        self.edit(move |hosts| hosts.retain(|h| h.alias != a)).await?;
      }
      ConnectionOp::SetDisabled { alias, disabled } => {
        if disabled {
          self.stop(&alias, None);
        }
        let a = alias.clone();
        self.edit(move |hosts| hosts.iter_mut().filter(|h| h.alias == a).for_each(|h| h.disabled = disabled)).await?;
      }
      ConnectionOp::SetModels { alias, on } => {
        let a = alias.clone();
        self.edit(move |hosts| hosts.iter_mut().filter(|h| h.alias == a).for_each(|h| h.models_off = !on)).await?;
      }
      ConnectionOp::SetSessionControl { alias, on } => {
        self.edit(move |hosts| hosts.iter_mut().filter(|h| h.alias == alias).for_each(|h| h.session_control = on)).await?;
      }
      ConnectionOp::SetLocalAgent { alias, agent, on } => {
        let (a, agent) = (alias.clone(), agent.trim().to_owned());
        if agent.is_empty() {
          bail!("no agent named");
        }
        self
          .edit(move |hosts| {
            for h in hosts.iter_mut().filter(|h| h.alias == a) {
              match on {
                Some(on) => h.local_agents.insert(agent.clone(), on),
                None => h.local_agents.remove(&agent),
              };
            }
          })
          .await?;
      }
      ConnectionOp::Connect { alias, accept_new_machine } => {
        let disabled = self.hosts.lock().iter().find(|e| e.saved.alias == alias).map(|e| e.saved.disabled);
        match disabled {
          None => bail!("{alias} is not among the connections"),
          Some(true) => bail!("the connection to {alias} is turned off"),
          Some(false) => self.connect(&alias, accept_new_machine),
        }
      }
      ConnectionOp::Disconnect { alias } => {
        self.stop(&alias, None);
        if let Some(e) = self.hosts.lock().iter_mut().find(|e| e.saved.alias == alias) {
          e.live.parked = true;
        }
      }
      ConnectionOp::OpenTerminal { alias } => {
        let terminal = self.terminal.clone().ok_or_else(|| anyhow!("this shell has no terminal"))?;
        let host = Host::new(self.opts.ssh.clone(), &alias);
        terminal(format!("ssh {alias}"), self.opts.ssh.to_string_lossy().into_owned(), host.terminal_args(), None);
      }
    }
    self.emit();
    Ok(())
  }

  /// The local `(program, args)` that runs an interactive terminal command on `alias` over `ssh -t`
  pub fn terminal_command(
    &self,
    alias: &str,
    command: &str,
    args: &[String],
    env: Option<&serde_json::Map<String, Value>>,
  ) -> (String, Vec<String>) {
    let host = Host::new(self.opts.ssh.clone(), alias);
    let prog = self.opts.ssh.to_string_lossy().into_owned();
    if self.client(alias).is_some_and(|c| c.hello().os == "windows") {
      // A Windows host engine has already encoded `command` + `args` via `windows_launch`.
      return (prog, host.interactive_args(std::iter::once(command.to_owned()).chain(args.iter().cloned())));
    }
    let mut script = String::new();
    for (k, v) in env.into_iter().flatten().filter(|(k, _)| is_env_name(k)) {
      if v.is_null() {
        script.push_str(&format!("unset {k}; "));
      } else if let Some(s) = v.as_str() {
        script.push_str(&format!("export {k}={}; ", super::ssh::sh_quote(s)));
      }
    }
    let words: Vec<String> = std::iter::once(command).chain(args.iter().map(String::as_str)).map(super::ssh::sh_quote).collect();
    script.push_str(&format!("exec {}", words.join(" ")));
    (prog, host.interactive_args([super::ssh::remote_command(&script)]))
  }

  pub(crate) fn begin_drain(&self) {
    self.draining.store(true, Ordering::Release);
    self.changed.send_modify(|v| *v = v.wrapping_add(1));
  }

  /// Drop only the driver's ownership. A terminal, TCP stream or other outstanding Call
  /// owns the channel independently; RemoteClient closes it when the last owner leaves.
  pub(crate) fn retire_idle(&self, keep: &std::collections::HashSet<String>) {
    for e in self.hosts.lock().iter_mut() {
      let l = &mut e.live;
      if keep.contains(&e.saved.alias) || Arc::strong_count(&l.opening) > 1
        || l.client.as_ref().is_some_and(|c| Arc::strong_count(c) > 1) {
        continue;
      }
      if l.driver.is_some() {
        l.client.take();
        stop_live(l, None);
      }
    }
  }

  pub(crate) fn foreground_aliases(&self) -> Vec<String> {
    self.hosts.lock().iter().filter(|e| Arc::strong_count(&e.live.opening) > 1
      || e.live.client.as_ref().is_some_and(|c| Arc::strong_count(c) > 1)).map(|e| e.saved.alias.clone()).collect()
  }

  /// End every channel and driver. The runtime calls it on its way out: a running driver holds the manager, so the
  /// last handle going away does not end it
  pub fn dispose(&self) {
    let mut hosts = self.hosts.lock();
    for e in hosts.iter_mut() {
      stop_live(&mut e.live, None);
    }
  }

  /// Start a fresh driver for the host, replacing any running one
  fn connect(&self, alias: &str, accept_new_machine: bool) {
    self.start_driver(alias, accept_new_machine, false);
  }

  fn start_driver(&self, alias: &str, accept_new_machine: bool, background: bool) {
    let Some(me) = self.me.upgrade() else { return };
    let mut hosts = self.hosts.lock();
    if background && self.draining.load(Ordering::Acquire) {
      return;
    }
    let Some(e) = hosts.iter_mut().find(|e| e.saved.alias == alias) else { return };
    stop_live(&mut e.live, None);
    e.live.parked = false;
    let generation = e.live.generation;
    e.live.state = ConnectionState::Connecting;
    e.live.step = Some(ConnectStep::Ssh);
    e.live.detail = None;
    e.live.error = None;
    let alias = alias.to_owned();
    e.live.driver = Some(tokio::spawn(async move { me.drive(alias, generation, accept_new_machine).await }).abort_handle());
  }

  /// Stop the host's driver and channel; `error` leaves it in the error state instead of off
  fn stop(&self, alias: &str, error: Option<ConnectionError>) {
    if let Some(e) = self.hosts.lock().iter_mut().find(|e| e.saved.alias == alias) {
      stop_live(&mut e.live, error);
    }
  }

  /// Apply `f` to the host's live state when `generation` is still current, then push. False: the driver is stale
  fn update(&self, alias: &str, generation: u64, f: impl FnOnce(&mut Live)) -> bool {
    {
      let mut hosts = self.hosts.lock();
      let Some(e) = hosts.iter_mut().find(|e| e.saved.alias == alias) else { return false };
      if e.live.generation != generation {
        return false;
      }
      f(&mut e.live);
    }
    self.emit();
    true
  }

  async fn drive(self: Arc<Self>, alias: String, generation: u64, mut accept_new_machine: bool) {
    let mut delay = self.opts.retry_base;
    let mut force_upload = false;
    loop {
      match self.attempt(&alias, generation, accept_new_machine, force_upload).await {
        Ok(client) => {
          accept_new_machine = false;
          force_upload = false;
          delay = self.opts.retry_base;
          let version = client.hello().version.clone();
          let c = client.clone();
          let current = self.update(&alias, generation, move |l| {
            l.state = ConnectionState::Connected;
            l.step = None;
            l.detail = None;
            l.error = None;
            l.remote_version = Some(version);
            l.client = Some(Arc::new(c));
          });
          if !current {
            client.close();
            return;
          }
          (self.log)(&format!("remote: connected to {alias} (helper pid {})", client.hello().pid));
          let why = loop {
            tokio::select! {
              why = client.closed() => break why,
              () = tokio::time::sleep(RTT_EVERY) => {
                let rtt = client.rtt_ms();
                let old = self.hosts.lock().iter().find(|e| e.saved.alias == alias).and_then(|e| e.live.rtt_ms);
                if rtt > 0 && old.is_none_or(|o| o.abs_diff(rtt) * 5 > o.max(1) && o.abs_diff(rtt) >= 3) {
                  self.update(&alias, generation, |l| l.rtt_ms = Some(rtt));
                }
              }
            }
          };
          (self.log)(&format!("remote: lost {alias}: {why}"));
          let current = self.update(&alias, generation, |l| {
            l.client = None;
            l.state = ConnectionState::Connecting;
            l.step = Some(ConnectStep::Ssh);
            l.detail = Some(format!("connection lost ({why}), reconnecting"));
          });
          if !current {
            return;
          }
          // The first retry follows at once: most drops are a single broken TCP connection
          continue;
        }
        Err(f) => {
          // A copy already on the host that does not start may be broken: upload it again, once
          if f.step == ConnectStep::Start && f.used_installed && !force_upload {
            force_upload = true;
            continue;
          }
          (self.log)(&format!("remote: {alias}: {:?} at {:?}: {}", f.kind, f.step, f.message));
          let is_final = f.is_final();
          let error = ConnectionError { kind: f.kind, step: f.step, message: f.message };
          let current = self.update(&alias, generation, move |l| {
            l.state = ConnectionState::Error;
            l.step = None;
            l.detail = None;
            l.error = Some(error);
            l.client = None;
            if is_final {
              l.driver = None;
            }
          });
          if !current || is_final {
            return;
          }
          tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = self.kick.notified() => {}
          }
          delay = (delay * 2).min(self.opts.retry_max);
        }
      }
    }
  }

  async fn attempt(&self, alias: &str, generation: u64, accept_new_machine: bool, force_upload: bool) -> Result<RemoteClient, Failure> {
    use ConnectFailure as K;
    use ConnectStep as S;
    let stale = || Failure::new(K::Other, S::Ssh, "superseded");
    let host = Host::new(self.opts.ssh.clone(), alias);
    let version = self.opts.version.clone();
    if !self.update(alias, generation, |l| {
      l.state = ConnectionState::Connecting;
      l.step = Some(S::Ssh);
    }) {
      return Err(stale());
    }

    // What ssh will use: the address and key the page shows
    let resolved = tokio::time::timeout(Duration::from_secs(10), host.resolve_command().output()).await;
    match resolved {
      Ok(Ok(out)) if out.status.success() => {
        let r = super::ssh_config::parse_ssh_g(&String::from_utf8_lossy(&out.stdout), &self.home);
        self.update(alias, generation, |l| {
          l.address = Some(r.address()).filter(|a| !a.is_empty());
          l.identity_file = r.identity_file.clone();
        });
      }
      Ok(Ok(out)) => {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(Failure::new(K::Other, S::Ssh, ssh::classify(&stderr).1));
      }
      Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return Err(Failure::new(K::NoSsh, S::Ssh, "there is no ssh on this machine")),
      Ok(Err(e)) => return Err(Failure::new(K::Other, S::Ssh, format!("cannot run ssh: {e}"))),
      Err(_) => return Err(Failure::new(K::Other, S::Ssh, "ssh -G did not answer")),
    }

    let probe = match deploy::probe(&host, &version).await {
      Ok(p) => p,
      Err(e) if e.no_ssh => return Err(Failure::new(K::NoSsh, S::Ssh, e.message)),
      Err(e) => {
        let (kind, _) = ssh::classify(&e.stderr);
        // Anything ssh itself names is the ssh step; a connection that gave no usable answer is the probe's
        let step = if kind == K::Other { S::Probe } else { S::Ssh };
        return Err(Failure::new(kind, step, e.message));
      }
    };
    if !self.update(alias, generation, |l| l.step = Some(S::Probe)) {
      return Err(stale());
    }

    // The alias is the identity; the machine behind it must stay the one first seen
    let known = self.hosts.lock().iter().find(|e| e.saved.alias == alias).and_then(|e| e.saved.machine_id.clone());
    let seen = probe.machine_id.clone();
    match known.as_deref() {
      Some(k) if !k.is_empty() && !seen.is_empty() && k != seen && !accept_new_machine => {
        return Err(Failure::new(K::MachineChanged, S::Probe, format!("{alias} now leads to another machine (id {seen}, first seen {k})")));
      }
      Some(k) if k == seen => {}
      _ if seen.is_empty() => {}
      _ => {
        let a = alias.to_owned();
        if let Err(e) = self.edit(move |hosts| hosts.iter_mut().filter(|h| h.alias == a).for_each(|h| {
          if h.machine_id.is_some() { h.session_control = false; }
          h.machine_id = Some(seen.clone());
        })).await {
          return Err(Failure::new(K::Other, S::Probe, format!("cannot save the machine id: {e}")));
        }
      }
    }

    // A local build (`X.Y.Z-dev.<stamp>`) was never published: without a build of its own for the host's platform it
    // deploys the release it was built on, which its engine speaks with like any older one
    let released = env!("CARGO_PKG_VERSION");
    let (binary, version) = match (self.opts.binary)(&probe.platform).or_else(|| super::fetch::installed(&self.builds, &version, &probe.platform)) {
      Some(b) => (b, version),
      None if crate::platform::engine_layout::is_local_package(&version) => {
        match super::fetch::installed(&self.builds, released, &probe.platform) {
          Some(b) => (b, released.to_owned()),
          None => (self.fetch_build(alias, generation, released, &probe.platform).await?, released.to_owned()),
        }
      }
      // Nothing here for the host's platform: the release build of this version, checked against its SHA256SUMS, as an
      // app update would be. Users rarely read a "download" step as part of connecting, so it is one
      None => (self.fetch_build(alias, generation, &version, &probe.platform).await?, version),
    };
    let artifact =
      deploy::prepare(&probe.platform, &binary, &self.cache).await.map_err(|e| Failure::new(K::Unsupported, S::Probe, format!("{e:#}")))?;

    let used_installed = !force_upload && probe.has(&artifact.digest);
    if !used_installed {
      if !self.update(alias, generation, |l| {
        l.step = Some(S::Upload);
        l.detail = Some(progress_text(0, artifact.gz_len));
      }) {
        return Err(stale());
      }
      let me = self.me.clone();
      let a = alias.to_owned();
      // One push per whole percent at most
      let last = Arc::new(AtomicU64::new(0));
      let progress = Arc::new(move |sent: u64, total: u64| {
        let pct = sent * 100 / total.max(1);
        if last.swap(pct, Ordering::Relaxed) != pct
          && let Some(me) = me.upgrade()
        {
          me.update(&a, generation, |l| l.detail = Some(progress_text(sent, total)));
        }
      });
      if let Err(e) = deploy::upload(&host, &version, &artifact, progress).await {
        let message = format!("{e:#}");
        let kind = match ssh::classify(&message).0 {
          K::Network => K::Network,
          _ => K::Other,
        };
        return Err(Failure::new(kind, S::Upload, message));
      }
    }

    if !self.update(alias, generation, |l| {
      l.step = Some(S::Start);
      l.detail = None;
    }) {
      return Err(stale());
    }
    let cmd = host.command(&deploy::start_script(&version, &artifact.digest), false);
    match RemoteClient::start(cmd, self.opts.client.clone()).await {
      Ok(c) => Ok(c),
      Err(e) => {
        let (kind, line) = ssh::classify(&e.stderr);
        let kind = if kind == K::Network { K::Network } else { K::Other };
        let message = if line.is_empty() { e.message } else { format!("{}: {line}", e.message) };
        Err(Failure { kind, step: S::Start, message, used_installed })
      }
    }
  }

  /// Download the release build for `platform` (step `fetch`, its megabytes as the detail). Any failure is final and
  /// keeps the `unsupported` kind, so the page offers a retry with the reason beside it
  async fn fetch_build(&self, alias: &str, generation: u64, version: &str, platform: &str) -> Result<PathBuf, Failure> {
    use ConnectFailure as K;
    use ConnectStep as S;
    if !self.update(alias, generation, |l| {
      l.step = Some(S::Fetch);
      l.detail = None;
    }) {
      return Err(Failure::new(K::Other, S::Fetch, "superseded"));
    }
    let (me, a, sources, builds, v, p) =
      (self.me.clone(), alias.to_owned(), self.opts.releases.clone(), self.builds.clone(), version.to_owned(), platform.to_owned());
    let joined = tokio::task::spawn_blocking(move || {
      // One push per whole percent at most
      let mut last = u64::MAX;
      super::fetch::fetch(&sources, &builds, &v, &p, &mut |got, total| {
        let Some(total) = total.filter(|t| *t > 0) else { return };
        let pct = got * 100 / total;
        if pct != last
          && let Some(me) = me.upgrade()
        {
          last = pct;
          me.update(&a, generation, |l| l.detail = Some(progress_text(got, total)));
        }
      })
    })
    .await;
    match joined {
      Ok(Ok(path)) => {
        (self.log)(&format!("remote: fetched the {platform} build of {version} into {}", path.display()));
        Ok(path)
      }
      Ok(Err(e)) => Err(Failure::new(K::Unsupported, S::Fetch, format!("{e:#}"))),
      Err(e) => Err(Failure::new(K::Unsupported, S::Fetch, format!("the download stopped: {e}"))),
    }
  }

  /// Read connections.json under the lock, change the host list, write it back, and take the result as the list
  /// here (another engine's edits come along)
  async fn edit(&self, f: impl FnOnce(&mut Vec<Saved>) + Send + 'static) -> Result<()> {
    let file = self.file.clone();
    let hosts = crate::store::file_lock::with_file_lock(&self.file, || async move {
      let mut shape = read_file(&file)?;
      f(&mut shape.hosts);
      let text = serde_json::to_vec_pretty(&shape)?;
      if let Some(dir) = file.parent() {
        tokio::fs::create_dir_all(dir).await?;
      }
      crate::store::file_lock::write_atomic(&file, &text, None).await?;
      Ok(shape.hosts)
    })
    .await?;
    let mut entries = self.hosts.lock();
    let mut old: Vec<Entry> = std::mem::take(&mut *entries);
    for saved in hosts {
      let live = match old.iter().position(|e| e.saved.alias == saved.alias) {
        Some(i) => old.swap_remove(i).live,
        None => Live::default(),
      };
      entries.push(Entry { saved, live });
    }
    // Hosts another engine removed: their channels end here too
    for mut e in old {
      stop_live(&mut e.live, None);
    }
    Ok(())
  }
}

fn stop_live(live: &mut Live, error: Option<ConnectionError>) {
  live.generation += 1;
  if let Some(d) = live.driver.take() {
    d.abort();
  }
  if let Some(c) = live.client.take() {
    c.close();
  }
  live.state = if error.is_some() { ConnectionState::Error } else { ConnectionState::Off };
  live.step = None;
  live.detail = None;
  live.error = error;
  live.rtt_ms = None;
  live.launchable_agents.clear();
}

fn read_file(file: &Path) -> Result<FileShape> {
  match std::fs::read(file) {
    Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(FileShape::default()),
    Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FileShape::default()),
    Err(e) => Err(e.into()),
  }
}

/// `3.2 / 12.5 MB`
fn progress_text(sent: u64, total: u64) -> String {
  let mb = |n: u64| n as f64 / 1_000_000.0;
  format!("{:.1} / {:.1} MB", mb(sent), mb(total))
}

fn is_env_name(name: &str) -> bool {
  !name.is_empty()
    && name.bytes().enumerate().all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit()))
}

impl crate::remote_seam::RemoteConnector for Connections {
  fn ensure(&self, alias: String, wait: Duration) -> crate::acp::transport::rpc::BoxFuture<Result<Arc<dyn crate::remote_seam::RemoteClientPort>>> {
    let me = self.me.clone();
    Box::pin(async move {
      let Some(c) = me.upgrade() else { bail!("SSH connections manager is gone") };
      let client = Connections::ensure(&c, &alias, wait).await?;
      Ok(client as Arc<dyn crate::remote_seam::RemoteClientPort>)
    })
  }

  fn client(&self, alias: &str) -> Option<Arc<dyn crate::remote_seam::RemoteClientPort>> {
    Connections::client(self, alias).map(|c| Arc::new(c) as Arc<dyn crate::remote_seam::RemoteClientPort>)
  }

  fn open_codex_exec(
    &self,
    alias: String,
    remote_cwd: String,
    binary: String,
    def: crate::acp::agents::registry::AgentDef,
  ) -> crate::acp::transport::rpc::BoxFuture<Result<crate::remote_seam::CodexExecOpened>> {
    let me = self.me.clone();
    Box::pin(async move {
      let Some(c) = me.upgrade() else { bail!("SSH connections manager is gone") };
      let codex = super::codex_exec::local_codex(&binary, &def).await?;
      let tunnel = c.codex.open(&c, &alias, &codex).await?;
      let url = tunnel.url();
      let redacted_url = super::codex_exec::redact(&url).to_string();
      let mut extra_env = acpira_shared::transcript::StrMap::new();
      if super::codex_proxy::needs_proxy(crate::platform::command::Os::current(), &remote_cwd) {
        if let (Ok(exe), Some(target)) = (std::env::current_exe(), super::codex_proxy::resolve_local_target(&codex, &def).await) {
          c.log_line(&format!("remote: proxying Codex app-server for {alias} ({remote_cwd})"));
          extra_env = super::codex_proxy::proxy_env(&exe, &target, &remote_cwd);
        } else {
          c.log_line(&format!("remote: could not resolve local Codex binary for cross-OS proxy on {alias}"));
        }
      }
      Ok(crate::remote_seam::CodexExecOpened {
        version: codex.version,
        env_key: super::codex_exec::ENV,
        url,
        redacted_url,
        extra_env,
        tunnel: Box::new(tunnel),
      })
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A host's own say on where an agent runs is saved with the host, shown in its view, and gone again when taken back
  #[tokio::test]
  async fn a_host_keeps_its_own_say_on_where_an_agent_runs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("connections.json"), r#"{ "hosts": [{ "alias": "box" }, { "alias": "other" }] }"#).unwrap();
    let c = Connections::new(dir.path(), dir.path(), Arc::new(|_| {}), None, ConnectionsOpts::default());
    assert_eq!(c.local_agent("box", "claude"), None);

    c.op(ConnectionOp::SetLocalAgent { alias: "box".into(), agent: "claude".into(), on: Some(false) }).await.unwrap();
    assert_eq!((c.local_agent("box", "claude"), c.local_agent("other", "claude"), c.local_agent("box", "codex")), (Some(false), None, None));
    let view = c.views().into_iter().find(|v| v.alias == "box").unwrap();
    assert_eq!(view.local_agents.get("claude"), Some(&false));
    // Another engine of the machine reads it from the file
    let again = Connections::new(dir.path(), dir.path(), Arc::new(|_| {}), None, ConnectionsOpts::default());
    assert_eq!(again.local_agent("box", "claude"), Some(false));

    c.op(ConnectionOp::SetLocalAgent { alias: "box".into(), agent: "claude".into(), on: None }).await.unwrap();
    assert_eq!(c.local_agent("box", "claude"), None);
    assert!(!std::fs::read_to_string(dir.path().join("connections.json")).unwrap().contains("localAgents"));
  }

  /// A machine reconnecting holds two wires for a moment: it is listed once, as its newest wire describes it, until
  /// its last wire is gone; the pages hear of every change
  #[test]
  fn a_machine_reaching_this_one_is_listed_once() {
    let dir = tempfile::tempdir().unwrap();
    let c = Connections::new(dir.path(), dir.path(), Arc::new(|_| {}), None, ConnectionsOpts::default());
    let pushes = Arc::new(AtomicU64::new(0));
    let n = pushes.clone();
    c.subscribe(Arc::new(move |_| {
      n.fetch_add(1, Ordering::Relaxed);
    }));
    let peer = |machine: &str, name: &str, address: Option<&str>| InboundPeer { machine: machine.into(), name: Some(name.into()), address: address.map(str::to_owned) };

    c.peer_joined(1, peer("m1", "studio", None));
    c.peer_joined(2, peer("m2", "air", Some("203.0.113.7")));
    c.peer_joined(3, peer("m1", "studio", Some("203.0.113.9")));
    assert_eq!(c.inbound(), vec![peer("m2", "air", Some("203.0.113.7")), peer("m1", "studio", Some("203.0.113.9"))]);

    c.peer_left(3);
    assert_eq!(c.inbound().len(), 2);
    c.peer_left(1);
    // A window's wire leaving is no news
    c.peer_left(9);
    assert_eq!(c.inbound(), vec![peer("m2", "air", Some("203.0.113.7"))]);
    assert_eq!(pushes.load(Ordering::Relaxed), 5);
  }
}
