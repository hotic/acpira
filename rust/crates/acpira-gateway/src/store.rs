//! `<ACPIRA_HOME>/devices/`: the gateway's key, the devices it admits and its own settings. Not `remote/`: SSH deploys
//! already use that name on hosts. The gateway is the only writer of its key and `devices.json` (the settings page and
//! the CLI change them through its control socket); `gateway.json` is the settings page's, which the gateway only reads.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use acpira_host_base::json_file::{read_json, write_json_strict};
use acpira_shared::devices::Relays;
use anyhow::Result;
use serde::{Deserialize, Serialize};

pub struct Paths {
  pub dir: PathBuf,
  pub identity: PathBuf,
  pub devices: PathBuf,
  pub config: PathBuf,
  /// The last bound UDP port, reused across restarts so paired devices' cached addresses stay valid
  pub port: PathBuf,
  /// The control channel: a socket beside the engines' sockets, or this user's pipe on Windows
  pub socket: PathBuf,
}

impl Paths {
  pub fn new(home: &Path) -> Self {
    let dir = home.join("devices");
    Self {
      identity: dir.join("identity.key"),
      devices: dir.join("devices.json"),
      config: dir.join("gateway.json"),
      port: dir.join("gateway.port"),
      socket: acpira_shared::local_ipc::gateway_endpoint(home),
      dir,
    }
  }
}

/// The UDP port the gateway last bound, or none if absent, unreadable or zero
pub fn load_port(path: &Path) -> Option<u16> {
  std::fs::read_to_string(path).ok()?.trim().parse::<u16>().ok().filter(|&p| p != 0)
}

/// Remember the bound UDP port across restarts (tmp + rename, skipped when unchanged)
pub fn save_port(path: &Path, port: u16) {
  if port == 0 || load_port(path) == Some(port) {
    return;
  }
  if let Some(dir) = path.parent() {
    let _ = std::fs::create_dir_all(dir);
  }
  let tmp = path.with_file_name(format!("{}.{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("gateway.port"), std::process::id()));
  if std::fs::write(&tmp, format!("{port}\n")).is_ok() {
    let _ = std::fs::rename(&tmp, path);
  }
}

/// A directory of secrets (the gateway's key, the APNs key): on Windows its ACL admits this user alone, inherited by what
/// it holds, as mode 700 does on Unix (the key files themselves are 600 there). A data root outside the user's profile
/// may otherwise let other local users read it
pub fn private(dir: &Path) {
  let _ = std::fs::create_dir_all(dir);
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
  }
  #[cfg(windows)]
  let _ = acpira_shared::win_pipe::owner_only_dir(dir);
}

pub fn now_ms() -> u64 {
  SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub use acpira_shared::devices::DeviceInfo as Device;

#[derive(Debug, Default, Serialize, Deserialize)]
struct DeviceFile {
  #[serde(default)]
  devices: Vec<Device>,
}

pub struct Devices {
  path: PathBuf,
  list: parking_lot::Mutex<Vec<Device>>,
}

impl Devices {
  pub fn load(path: &Path) -> Self {
    let list = read_json(path).and_then(|v| serde_json::from_value::<DeviceFile>(v).ok()).map(|f| f.devices).unwrap_or_default();
    Self { path: path.to_path_buf(), list: parking_lot::Mutex::new(list) }
  }

  pub fn list(&self) -> Vec<Device> {
    self.list.lock().clone()
  }

  pub fn get(&self, id: &str) -> Option<Device> {
    self.list.lock().iter().find(|d| d.id == id).cloned()
  }

  /// Add or replace (pairing again from the same device keeps one entry)
  pub fn put(&self, d: Device) -> Result<()> {
    let mut list = self.list.lock();
    list.retain(|x| x.id != d.id);
    list.push(d);
    self.save(&list)
  }

  pub fn remove(&self, id: &str) -> Result<bool> {
    let mut list = self.list.lock();
    let before = list.len();
    list.retain(|x| x.id != id);
    if list.len() == before {
      return Ok(false);
    }
    self.save(&list)?;
    Ok(true)
  }

  pub fn rename(&self, id: &str, name: &str) -> Result<bool> {
    let mut list = self.list.lock();
    let Some(d) = list.iter_mut().find(|d| d.id == id) else { return Ok(false) };
    d.name = name.to_owned();
    self.save(&list)?;
    Ok(true)
  }

  pub fn seen(&self, id: &str) {
    let mut list = self.list.lock();
    if let Some(d) = list.iter_mut().find(|d| d.id == id) {
      d.last_seen = Some(now_ms());
      let _ = self.save(&list);
    }
  }

  fn save(&self, list: &[Device]) -> Result<()> {
    write_json_strict(&self.path, &serde_json::to_value(DeviceFile { devices: list.to_vec() })?)?;
    Ok(())
  }
}

/// The gateway's settings (`gateway.json`); absent fields take their defaults
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
  #[serde(default)]
  pub relays: Relays,
  /// The name devices see; the computer's own name when absent
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  /// The engine binary the gateway starts its engine from (the shell that turned remote access on wrote it)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub engine: Option<String>,
  /// Keep the computer from idle sleep while a device is connected
  #[serde(default = "yes")]
  pub keep_awake: bool,
}

fn yes() -> bool {
  true
}

/// Whether these relays can be bound: own ones need an address, each an http(s) URL. Checked before `gateway.json`
/// takes them, so a typo is refused at the settings page instead of stopping the gateway at its next start.
/// - No credentials inside the address: n0's lookup publishes the home relay's whole url, a token belongs in `tokens`.
/// - A token no longer than a pairing ticket can carry (`ticket::put_str` cuts a string at 255 bytes)
pub fn check_relays(relays: &Relays) -> Result<()> {
  if let Relays::Custom { urls, .. } = relays {
    anyhow::ensure!(!urls.is_empty(), "no relay address");
    for u in urls {
      let url = u.parse::<acpira_net::RelayUrl>().map_err(|e| anyhow::anyhow!("relay address {u}: {e}"))?;
      anyhow::ensure!(matches!(url.scheme(), "http" | "https") && url.host_str().is_some(), "relay address {u}: not an http(s) address");
      anyhow::ensure!(url.username().is_empty() && url.password().is_none() && url.query().is_none(), "relay address {u}: holds credentials");
      anyhow::ensure!(url.as_str().len() <= 255, "relay address {u}: too long");
      anyhow::ensure!(relays.token_for(u).is_none_or(|t| t.len() <= 255), "relay address {u}: its token is too long");
    }
  }
  Ok(())
}

impl Config {
  pub fn load(path: &Path) -> Self {
    read_json(path).and_then(|v| serde_json::from_value(v).ok()).unwrap_or(Config { keep_awake: true, ..Default::default() })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn own_relays_are_checked_before_they_are_saved() {
    let own = |url: &str, token: &str| Relays::Custom { urls: vec![url.into()], token: None, tokens: [(url.to_owned(), token.to_owned())].into(), fallback: true };
    assert!(check_relays(&own("https://relay.example.com", "s3cret")).is_ok());
    assert!(check_relays(&own("http://203.0.113.5:3340", "")).is_ok());
    assert!(check_relays(&Relays::Custom { urls: vec![], token: None, tokens: Default::default(), fallback: true }).is_err());
    assert!(check_relays(&own("relay.example.com", "")).is_err());
    assert!(check_relays(&own("wss://relay.example.com", "")).is_err());
    // n0's lookup publishes the url: a token inside it would be public
    assert!(check_relays(&own("https://user:s3cret@relay.example.com", "")).is_err());
    assert!(check_relays(&own("https://relay.example.com/?token=s3cret", "")).is_err());
    // A pairing ticket cuts a longer token
    assert!(check_relays(&own("https://relay.example.com", &"k".repeat(256))).is_err());
  }

  #[test]
  fn persists_and_validates_the_gateway_port() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("devices/gateway.port");
    assert_eq!(load_port(&path), None);

    save_port(&path, 0);
    assert_eq!(load_port(&path), None);

    save_port(&path, 41234);
    assert_eq!(load_port(&path), Some(41234));

    save_port(&path, 52345);
    assert_eq!(load_port(&path), Some(52345));

    // No leftover temp files beside the persisted port
    let entries: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(entries, [std::ffi::OsString::from("gateway.port")]);

    std::fs::write(&path, "0\n").unwrap();
    assert_eq!(load_port(&path), None);
    std::fs::write(&path, "not-a-port\n").unwrap();
    assert_eq!(load_port(&path), None);
  }
}
