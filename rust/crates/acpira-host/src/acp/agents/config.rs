//! Machine-local agent launch definitions. IDE settings are a one-time migration source only;
//! every shell on this host subsequently reads the same agents.json.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, bail};
use serde_json::{Map, Value};
use tokio::fs;

use crate::acp::agents::registry::{CustomAgentSetting, builtin_def, same_launcher};
use crate::platform::command::Os;
use crate::store::file_lock::{with_file_lock, write_atomic};

// Coarse timestamps and network metadata caches can hide same-size edits.
const CONTENT_RECHECK: Duration = Duration::from_secs(30);

#[derive(PartialEq, Eq)]
struct Stamp {
  modified: SystemTime,
  len: u64,
  #[cfg(unix)]
  identity: (u64, u64, i64, i64),
  #[cfg(windows)]
  created: Option<SystemTime>,
}

impl Stamp {
  fn of(meta: std::fs::Metadata) -> Option<Self> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(Self {
      modified: meta.modified().ok()?,
      len: meta.len(),
      #[cfg(unix)]
      identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
      #[cfg(windows)]
      created: meta.created().ok(),
    })
  }
}

struct Verified {
  stamp: Stamp,
  at: Instant,
  // Only parse/schema errors are cached. I/O failures are retried on the next poll.
  error: Option<String>,
}

pub struct AgentConfig {
  path: PathBuf,
  value: parking_lot::RwLock<Value>,
  verified: tokio::sync::Mutex<Option<Verified>>,
}

impl AgentConfig {
  pub fn new(root: &Path) -> Self {
    Self { path: root.join("agents.json"), value: parking_lot::RwLock::new(Value::Object(Map::new())), verified: Default::default() }
  }

  pub fn path(&self) -> &Path {
    &self.path
  }

  pub fn snapshot(&self) -> Value {
    self.value.read().clone()
  }

  /// First writer wins, including an empty file: another IDE must never re-import its old overrides.
  /// A malformed existing file is preserved and reported, never replaced with migrated settings.
  pub async fn initialize(&self, legacy: Option<Value>) -> Result<()> {
    if let Some(parent) = self.path.parent() {
      fs::create_dir_all(parent).await?;
    }
    with_file_lock(&self.path, || async {
      match fs::metadata(&self.path).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
          let value = migrate(legacy.as_ref(), Os::current());
          let mut bytes = serde_json::to_vec_pretty(&value)?;
          bytes.push(b'\n');
          // Definitions may carry credentials in env; use the same permissions as the vault.
          write_atomic(&self.path, &bytes, Some(0o600)).await?;
        }
        Err(e) => return Err(e.into()),
      }
      Ok(())
    })
    .await?;
    self.reload().await?;
    Ok(())
  }

  /// Only a complete, valid replacement changes the registry. Partial editor saves retain the last good definitions.
  pub async fn reload(&self) -> Result<bool> {
    self.load(false).await
  }

  pub(crate) async fn poll(&self) -> Result<bool> {
    self.load(true).await
  }

  async fn load(&self, polling: bool) -> Result<bool> {
    let mut verified = self.verified.lock().await;
    if polling
      && let Some(last) = verified.as_ref()
      && last.at.elapsed() < CONTENT_RECHECK
      && fs::metadata(&self.path).await.ok().and_then(Stamp::of).as_ref() == Some(&last.stamp)
    {
      return match &last.error {
        Some(error) => Err(anyhow::Error::msg(error.clone())),
        None => Ok(false),
      };
    }
    *verified = None;
    let path = self.path.clone();
    let (stamp, parsed) = tokio::task::spawn_blocking(move || {
      for _ in 0..2 {
        // Both stats describe the open file even if an editor renames a replacement over the path mid-read.
        let mut file = std::fs::File::open(&path)?;
        let before = file.metadata().ok().and_then(Stamp::of);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let after = file.metadata().ok().and_then(Stamp::of);
        if before.is_some() && after.is_some() && before != after {
          continue;
        }
        return Ok((after.filter(|s| before.as_ref() == Some(s)), parse(&bytes)));
      }
      bail!("agent definitions changed while being read")
    }).await??;
    *verified = stamp.map(|stamp| Verified { stamp, at: Instant::now(), error: parsed.as_ref().err().map(ToString::to_string) });
    let value = parsed?;
    let mut current = self.value.write();
    if *current == value {
      return Ok(false);
    }
    *current = value;
    Ok(true)
  }

  /// The executable override currently saved for a built-in agent, when any; None when automatic discovery applies
  pub fn command_override(&self, agent: &str) -> Option<String> {
    let builtin = builtin_def(agent)?;
    let snap = self.value.read();
    let cmd = snap.as_object()?.get(agent)?.as_object()?.get("command")?.as_str()?.trim();
    if cmd.is_empty() || cmd == builtin.command {
      return None;
    }
    Some(cmd.to_owned())
  }

  /// Set or clear an agent's executable path in agents.json (`None` / empty resets a built-in agent to default discovery)
  pub async fn set_command(&self, agent: &str, command: Option<&str>) -> Result<()> {
    let mut verified = self.verified.lock().await;
    let trimmed = command.map(str::trim).filter(|s| !s.is_empty());
    let builtin = builtin_def(agent);
    if trimmed.is_none() && builtin.is_none() {
      bail!("cannot reset a custom agent without a built-in default");
    }
    if let Some(parent) = self.path.parent() {
      fs::create_dir_all(parent).await?;
    }
    let next = with_file_lock(&self.path, || async {
      let mut root = match read(&self.path).await {
        Ok(Value::Object(map)) => map,
        Ok(_) => Map::new(),
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) => Map::new(),
        Err(e) => return Err(e),
      };
      match trimmed {
        Some(cmd) => {
          let entry = root.entry(agent.to_owned()).or_insert_with(|| Value::Object(Map::new()));
          if !entry.is_object() {
            *entry = Value::Object(Map::new());
          }
          if let Some(obj) = entry.as_object_mut() {
            obj.insert("command".into(), Value::String(cmd.to_owned()));
            // Pointing a built-in agent at a differently named binary replaces the built-in entry in AgentRegistry;
            // carry over its default args when none are declared yet so e.g. `agy-beta.exe` still launches `acp`.
            if let Some(b) = &builtin
              && !same_launcher(&b.command, cmd)
              && !b.args.is_empty()
              && !obj.contains_key("args")
            {
              obj.insert("args".into(), Value::Array(b.args.iter().cloned().map(Value::String).collect()));
            }
          }
        }
        None => {
          if let Some(b) = &builtin
            && let Some(Value::Object(obj)) = root.get_mut(agent)
          {
            obj.remove("command");
            // Drop default args we may have copied when overriding with a differently named binary
            let default_args: Vec<Value> = b.args.iter().cloned().map(Value::String).collect();
            if obj.get("args").and_then(Value::as_array).is_some_and(|a| *a == default_args) {
              obj.remove("args");
            }
            if obj.is_empty() {
              root.remove(agent);
            } else {
              obj.insert("command".into(), Value::String(b.command.clone()));
            }
          }
        }
      }
      let value = Value::Object(root);
      let mut bytes = serde_json::to_vec_pretty(&value)?;
      bytes.push(b'\n');
      write_atomic(&self.path, &bytes, Some(0o600)).await?;
      Ok(value)
    })
    .await?;
    *verified = None;
    *self.value.write() = next;
    Ok(())
  }
}

pub async fn read(path: &Path) -> Result<Value> {
  parse(&fs::read(path).await?)
}

fn parse(bytes: &[u8]) -> Result<Value> {
  let value: Value =
    serde_json::from_slice(bytes).map_err(|e| anyhow::anyhow!("invalid JSON at line {}, column {}", e.line(), e.column()))?;
  let Some(entries) = value.as_object() else { bail!("expected an object of agent definitions") };
  for (id, raw) in entries {
    // Do not include serde's value-bearing error: an env value may contain a credential.
    if id.trim().is_empty() || serde_json::from_value::<CustomAgentSetting>(raw.clone()).is_err() {
      bail!("invalid agent definition; command, args and env must match the agent schema");
    }
  }
  Ok(value)
}

fn migrate(legacy: Option<&Value>, os: Os) -> Value {
  let mut entries = Map::new();
  for (id, raw) in legacy.and_then(Value::as_object).into_iter().flatten() {
    let Ok(def) = serde_json::from_value::<CustomAgentSetting>(raw.clone()) else { continue };
    let command = def.command.trim();
    let drive = command.as_bytes().get(1) == Some(&b':') && command.as_bytes()[0].is_ascii_alphabetic();
    let windows_path = drive || command.starts_with("\\\\");
    // Older shells can still send a synced path from another OS. Discard that entire override,
    // so the built-in definition retains its arguments, authentication and discovery rules.
    if command.is_empty() || (os != Os::Windows && windows_path) || (os == Os::Windows && command.starts_with('/')) {
      continue;
    }
    entries.insert(id.clone(), raw.clone());
  }
  Value::Object(entries)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[tokio::test]
  async fn migrates_once_and_preserves_machine_config_across_shells() {
    let dir = tempfile::tempdir().unwrap();
    let a = AgentConfig::new(dir.path());
    let b = AgentConfig::new(dir.path());
    let custom = json!({"mine": {"command": "my-agent", "args": ["acp"], "env": {"CUSTOM": "value"}}});
    a.initialize(Some(custom.clone())).await.unwrap();
    b.initialize(Some(json!({"devin": {"command": "wrong"}}))).await.unwrap();
    assert_eq!(a.snapshot(), custom);
    assert_eq!(b.snapshot(), custom);
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      assert_eq!(fs::metadata(a.path()).await.unwrap().permissions().mode() & 0o777, 0o600);
    }
  }

  #[tokio::test]
  async fn empty_config_is_authoritative_and_concurrent_initialization_is_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let a = AgentConfig::new(dir.path());
    let b = AgentConfig::new(dir.path());
    let (x, y) = tokio::join!(a.initialize(None), b.initialize(None));
    x.unwrap();
    y.unwrap();
    b.initialize(Some(json!({"devin": {"command": "wrong"}}))).await.unwrap();
    assert_eq!(b.snapshot(), json!({}));
  }

  #[tokio::test]
  async fn poll_skips_verified_reads_and_recovers_after_missing_or_invalid_files() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = AgentConfig::new(dir.path());
    cfg.initialize(None).await.unwrap();
    let original = Instant::now() - Duration::from_secs(1);
    cfg.verified.lock().await.as_mut().unwrap().at = original;
    assert!(!cfg.poll().await.unwrap());
    assert_eq!(cfg.verified.lock().await.as_ref().unwrap().at, original);

    fs::remove_file(cfg.path()).await.unwrap();
    assert!(cfg.poll().await.is_err());
    assert!(cfg.verified.lock().await.is_none());
    fs::write(cfg.path(), br#"{"x":{"command":"one"}}"#).await.unwrap();
    assert!(cfg.poll().await.unwrap());
    fs::write(cfg.path(), b"{broken").await.unwrap();
    let error = cfg.poll().await.unwrap_err().to_string();
    cfg.verified.lock().await.as_mut().unwrap().at = original;
    assert_eq!(cfg.poll().await.unwrap_err().to_string(), error);
    assert_eq!(cfg.verified.lock().await.as_ref().unwrap().at, original);
    assert_eq!(cfg.snapshot()["x"]["command"], "one");
    fs::write(cfg.path(), br#"{"x":{"command":"two"}}"#).await.unwrap();
    assert!(cfg.poll().await.unwrap());

    // Simulate storage returning the same metadata for different bytes until a content recheck.
    fs::write(cfg.path(), br#"{"x":{"command":"six"}}"#).await.unwrap();
    let stale = Stamp::of(fs::metadata(cfg.path()).await.unwrap()).unwrap();
    *cfg.verified.lock().await = Some(Verified { stamp: stale, at: original, error: None });
    assert!(!cfg.poll().await.unwrap());
    cfg.verified.lock().await.as_mut().unwrap().at = Instant::now() - CONTENT_RECHECK;
    assert!(cfg.poll().await.unwrap());
    assert_eq!(cfg.snapshot()["x"]["command"], "six");
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn poll_sees_same_mtime_and_length_atomic_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = AgentConfig::new(dir.path());
    fs::write(cfg.path(), br#"{"x":{"command":"one"}}"#).await.unwrap();
    assert!(cfg.poll().await.unwrap());
    let modified = fs::metadata(cfg.path()).await.unwrap().modified().unwrap();
    let next = dir.path().join("next");
    fs::write(&next, br#"{"x":{"command":"two"}}"#).await.unwrap();
    std::fs::File::open(&next).unwrap().set_modified(modified).unwrap();
    fs::rename(next, cfg.path()).await.unwrap();
    assert!(cfg.poll().await.unwrap());
    assert_eq!(cfg.snapshot()["x"]["command"], "two");
  }

  #[test]
  fn migration_drops_foreign_paths_without_losing_other_agents() {
    let old = json!({
      "devin": {"command": "C:\\Users\\Dev\\AppData\\Local\\devin\\cli\\bin\\devin.exe", "args": ["acp"]},
      "network": {"command": "\\\\server\\tools\\agent.exe"},
      "posix": {"command": "/home/user/bin/agent"},
      "portable": {"command": "my-agent"}
    });
    let posix = migrate(Some(&old), Os::Posix);
    assert!(posix.get("devin").is_none());
    assert!(posix.get("network").is_none());
    assert_eq!(posix["portable"], old["portable"]);
    let windows = migrate(Some(&old), Os::Windows);
    assert!(windows.get("posix").is_none());
    assert_eq!(windows["devin"], old["devin"]);
  }

  #[tokio::test]
  async fn invalid_edits_and_startup_never_overwrite_the_file_or_last_good_config() {
    let dir = tempfile::tempdir().unwrap();
    let a = AgentConfig::new(dir.path());
    a.initialize(None).await.unwrap();
    let custom = json!({"mine": {"command": "agent"}});
    fs::write(a.path(), custom.to_string()).await.unwrap();
    assert!(a.reload().await.unwrap());
    fs::write(a.path(), b"{broken").await.unwrap();
    assert!(a.reload().await.is_err());
    assert_eq!(a.snapshot(), custom);
    assert!(a.initialize(Some(json!({}))).await.is_err());
    assert_eq!(fs::read(a.path()).await.unwrap(), b"{broken");
    fs::write(a.path(), br#"{"mine":{"command":"agent","env":{"API_KEY":12345}}}"#).await.unwrap();
    let error = a.reload().await.unwrap_err().to_string();
    assert!(!error.contains("12345"));
    assert_eq!(a.snapshot(), custom);
    fs::write(a.path(), b"{}").await.unwrap();
    assert!(a.reload().await.unwrap());
    assert_eq!(a.snapshot(), json!({}));
  }

  #[tokio::test]
  async fn set_command_overrides_and_resets_built_in_agents_while_preserving_other_fields() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = AgentConfig::new(dir.path());
    cfg.initialize(None).await.unwrap();
    assert_eq!(cfg.command_override("antigravity"), None);

    // Same launcher basename keeps the built-in overlay without duplicating args
    cfg.set_command("antigravity", Some(r"C:\Users\sky\.gemini\bin\agy.exe")).await.unwrap();
    assert_eq!(cfg.command_override("antigravity").as_deref(), Some(r"C:\Users\sky\.gemini\bin\agy.exe"));
    assert_eq!(cfg.snapshot()["antigravity"], json!({ "command": r"C:\Users\sky\.gemini\bin\agy.exe" }));

    // Resetting removes the now-empty entry cleanly
    cfg.set_command("antigravity", None).await.unwrap();
    assert_eq!(cfg.command_override("antigravity"), None);
    assert_eq!(cfg.snapshot(), json!({}));

    // Differently named binary carries over default args (`acp`), and custom env survives a reset
    fs::write(cfg.path(), r#"{"antigravity":{"command":"agy","env":{"FOO":"1"}}}"#).await.unwrap();
    cfg.reload().await.unwrap();
    cfg.set_command("antigravity", Some(r"D:\tools\agy-beta.exe")).await.unwrap();
    assert_eq!(cfg.snapshot()["antigravity"], json!({ "command": r"D:\tools\agy-beta.exe", "args": ["acp"], "env": { "FOO": "1" } }));
    cfg.set_command("antigravity", None).await.unwrap();
    assert_eq!(cfg.command_override("antigravity"), None);
    assert_eq!(cfg.snapshot()["antigravity"], json!({ "command": "agy", "env": { "FOO": "1" } }));
  }
}
