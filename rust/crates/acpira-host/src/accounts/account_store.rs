//! Secret vault and account metadata (mirror of apps/vscode/src/accounts/AccountStore.ts). `secrets.json` is either a
//! mode-600 plaintext JSON table (`file`, the default) or an AES-256-GCM `$acpiraVault` envelope whose 256-bit master
//! key lives in the OS keyring (`keyring`); both files are shared by every host and edited read → change → write under
//! their file lock

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::fs;

use acpira_host_base::keyring::{KeyringStore, OsKeyring};
use acpira_host_base::vault::{
  KeyCache, MigrationPlan, SecretsStoreMode, VaultReadOutcome, decode_vault_bytes, encode_vault_bytes, looks_like_vault_bytes, plan_migration,
};
use acpira_shared::transcript::{AccountInfo, AccountQuota, AgentId};

use crate::store::file_lock::{with_file_lock, write_atomic};
use crate::store::transcript_store::LogFn;
use crate::util::{now_iso, random_uuid};

/// Shared process-wide master-key cache for [`OsKeyring`]-backed vaults so ephemeral helpers (`decision.rs`, SSH mirror)
/// reuse warm keys instead of spawning OS keyring tools on every read.
static SHARED_KEY_CACHE: LazyLock<Arc<KeyCache>> = LazyLock::new(|| Arc::new(KeyCache::new()));

pub const SECRET_PREFIX: &str = "acpira.account.";

pub fn account_secret_key(id: &str) -> String {
  format!("{SECRET_PREFIX}{id}")
}

/// The `meta` entry naming how a credential signs in, when it is not the provider's usual login; `AUTH_API_KEY` marks a
/// pasted API key (the secret), which no sign-in renews
pub const META_AUTH: &str = "auth";
pub const AUTH_API_KEY: &str = "apiKey";

#[derive(Debug, Clone, PartialEq, Eq)]
enum VaultIssue {
  Corrupt(String),
  Locked(String),
}

/// Persistent vault at secrets.json: every change re-reads the file under its lock, so a secret another host stored
/// meanwhile survives. A corrupt file is never overwritten in place: reads report it and the next store quarantines
/// it beside the file (`secrets.json.corrupt-<stamp>`) before writing a clean table. An encrypted vault whose OS
/// keyring is locked or unavailable is never quarantined or overwritten
pub struct FileVault {
  file: PathBuf,
  log: LogFn,
  mode: parking_lot::Mutex<SecretsStoreMode>,
  keyring: Arc<dyn KeyringStore>,
  key_cache: Arc<KeyCache>,
  issue: parking_lot::Mutex<Option<VaultIssue>>,
}

impl FileVault {
  pub fn new(file: PathBuf, log: LogFn) -> Self {
    FileVault {
      file,
      log,
      mode: parking_lot::Mutex::new(SecretsStoreMode::File),
      keyring: OsKeyring::shared(),
      key_cache: SHARED_KEY_CACHE.clone(),
      issue: parking_lot::Mutex::new(None),
    }
  }

  /// Override the OS keyring backend with an isolated key cache (for tests).
  pub fn with_keyring(mut self, keyring: Arc<dyn KeyringStore>) -> Self {
    self.keyring = keyring;
    self.key_cache = Arc::new(KeyCache::new());
    self
  }

  pub fn mode(&self) -> SecretsStoreMode {
    *self.mode.lock()
  }

  /// Update the in-memory storage mode (startup load or when another engine changed `settings.json`).
  pub fn set_mode(&self, mode: SecretsStoreMode) {
    *self.mode.lock() = mode;
  }

  /// Whether an encrypted `secrets.json` on disk cannot currently be unlocked by this engine (e.g. locked macOS keychain over SSH).
  pub async fn is_locked(&self) -> bool {
    let raw = match fs::read(&self.file).await {
      Ok(raw) => raw,
      Err(_) => return false,
    };
    if !looks_like_vault_bytes(&raw) {
      return false;
    }
    matches!(self.decode_raw(raw).await, VaultReadOutcome::Locked(_))
  }

  /// Why secrets.json could not be read on the last access, if it is corrupt or its keyring master key is locked
  pub fn error(&self) -> Option<String> {
    match self.issue.lock().clone()? {
      VaultIssue::Corrupt(why) => {
        Some(format!("{} cannot be read ({why}); saving a new key will archive the corrupt file and recreate it", self.file.display()))
      }
      VaultIssue::Locked(why) => Some(format!("{} cannot be unlocked ({why})", self.file.display())),
    }
  }

  async fn decode_raw(&self, raw: Vec<u8>) -> VaultReadOutcome {
    let outcome = if looks_like_vault_bytes(&raw) {
      let (kr, cache) = (self.keyring.clone(), self.key_cache.clone());
      match tokio::task::spawn_blocking(move || decode_vault_bytes(&raw, kr.as_ref(), &cache)).await {
        Ok(o) => o,
        Err(e) => VaultReadOutcome::Locked(e.to_string()),
      }
    } else {
      decode_vault_bytes(&raw, self.keyring.as_ref(), &self.key_cache)
    };
    match &outcome {
      VaultReadOutcome::Plain(_) | VaultReadOutcome::Encrypted { .. } | VaultReadOutcome::Missing => {
        *self.issue.lock() = None;
      }
      VaultReadOutcome::Corrupt(why) => {
        let mut slot = self.issue.lock();
        if !matches!(slot.as_ref(), Some(VaultIssue::Corrupt(_))) {
          (self.log)(&format!("secrets.json unreadable ({why})"));
        }
        *slot = Some(VaultIssue::Corrupt(why.clone()));
      }
      VaultReadOutcome::Locked(why) => {
        let mut slot = self.issue.lock();
        if !matches!(slot.as_ref(), Some(VaultIssue::Locked(_))) {
          (self.log)(&format!("secrets.json locked ({why})"));
        }
        *slot = Some(VaultIssue::Locked(why.clone()));
      }
      VaultReadOutcome::Io(_) => {}
    }
    outcome
  }

  // An absent file reads as Missing; an encrypted envelope decrypts via the OS keyring on a blocking worker
  async fn read(&self) -> VaultReadOutcome {
    match fs::read(&self.file).await {
      Ok(raw) => self.decode_raw(raw).await,
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
        *self.issue.lock() = None;
        VaultReadOutcome::Missing
      }
      Err(e) => VaultReadOutcome::Io(e),
    }
  }

  async fn quarantine_corrupt(&self, why: &str) -> Result<PathBuf> {
    let stamp = crate::util::now_ms();
    let mut name = self.file.as_os_str().to_owned();
    name.push(format!(".corrupt-{stamp}"));
    let mut target = PathBuf::from(name);
    if fs::metadata(&target).await.is_ok() {
      let mut name = self.file.as_os_str().to_owned();
      name.push(format!(".corrupt-{stamp}-{}", crate::util::random_hex(4)));
      target = PathBuf::from(name);
    }
    fs::rename(&self.file, &target).await?;
    *self.issue.lock() = None;
    (self.log)(&format!("secrets.json unreadable ({why}); moved corrupt file to {} and starting fresh", target.display()));
    Ok(target)
  }

  async fn write_bytes(&self, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = self.file.parent() {
      fs::create_dir_all(dir).await?;
    }
    write_atomic(&self.file, bytes, Some(0o600)).await?;
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      let _ = fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o600)).await;
    }
    Ok(())
  }

  /// Switch storage mode and migrate `secrets.json` in place under its file lock. Fails before changing mode when
  /// switching to `Keyring` in an unavailable/locked session or when an existing encrypted vault cannot be unlocked.
  pub async fn migrate_mode(&self, target: SecretsStoreMode) -> Result<()> {
    with_file_lock(&self.file, || async {
      let raw = match fs::read(&self.file).await {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
      };
      let (kr, cache) = (self.keyring.clone(), self.key_cache.clone());
      let plan = tokio::task::spawn_blocking(move || plan_migration(raw.as_deref(), target, kr.as_ref(), &cache)).await??;
      match plan {
        MigrationPlan::NoFileChange => {}
        MigrationPlan::Rewrite(bytes) => {
          self.write_bytes(&bytes).await?;
        }
      }
      *self.mode.lock() = target;
      *self.issue.lock() = None;
      Ok(())
    })
    .await
  }

  pub async fn get(&self, key: &str) -> Result<Option<String>> {
    // Hold the cross-process file lock only for the raw byte read so slow OS keyring calls never block or stall other hosts
    let raw = with_file_lock(&self.file, || async {
      match fs::read(&self.file).await {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
      }
    })
    .await?;
    let outcome = match raw {
      None => {
        *self.issue.lock() = None;
        VaultReadOutcome::Missing
      }
      Some(bytes) => self.decode_raw(bytes).await,
    };
    match outcome {
      VaultReadOutcome::Plain(m) | VaultReadOutcome::Encrypted { data: m, .. } => {
        Ok(m.get(key).and_then(Value::as_str).map(str::to_owned))
      }
      VaultReadOutcome::Missing | VaultReadOutcome::Corrupt(_) => Ok(None),
      VaultReadOutcome::Locked(why) => Err(anyhow!("{} cannot be unlocked ({why})", self.file.display())),
      VaultReadOutcome::Io(e) => Err(e.into()),
    }
  }

  pub async fn store(&self, key: &str, value: &str) -> Result<()> {
    self
      .mutate(true, |d| {
        d.insert(key.to_owned(), Value::from(value));
      })
      .await
  }

  pub async fn delete(&self, key: &str) -> Result<()> {
    self
      .mutate(false, |d| {
        d.remove(key);
      })
      .await
  }

  async fn mutate(&self, recover_corrupt: bool, f: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
    with_file_lock(&self.file, || async {
      let (mut data, existing_key_id) = match self.read().await {
        VaultReadOutcome::Missing => (Map::new(), None),
        VaultReadOutcome::Plain(data) => (data, None),
        VaultReadOutcome::Encrypted { data, key_id } => (data, Some(key_id)),
        VaultReadOutcome::Corrupt(why) if recover_corrupt => {
          self.quarantine_corrupt(&why).await?;
          (Map::new(), None)
        }
        VaultReadOutcome::Corrupt(_) => return Ok(()),
        VaultReadOutcome::Locked(why) => return Err(anyhow!("{} cannot be unlocked ({why})", self.file.display())),
        VaultReadOutcome::Io(e) => return Err(e.into()),
      };
      f(&mut data);
      let mode = self.mode();
      // Security invariant: an already-encrypted vault stays encrypted on ordinary writes regardless of `self.mode()`;
      // only an explicit `migrate_mode(File)` may convert ciphertext back to plaintext.
      let bytes = if mode == SecretsStoreMode::File && existing_key_id.is_none() {
        serde_json::to_vec_pretty(&data)?
      } else {
        let (kr, cache) = (self.keyring.clone(), self.key_cache.clone());
        tokio::task::spawn_blocking(move || encode_vault_bytes(&data, mode, existing_key_id.as_deref(), kr.as_ref(), &cache)).await??
      };
      self.write_bytes(&bytes).await?;
      Ok(())
    })
    .await
  }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAccount {
  pub id: String,
  pub agent: AgentId,
  pub label: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub detail: Option<String>,
  #[serde(default)]
  pub added_at: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub last_used_at: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub quota: Option<AccountQuota>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub meta: Option<BTreeMap<String, String>>,
  // Fields another build wrote survive our rewrite
  #[serde(flatten)]
  pub extra: Map<String, Value>,
}

impl StoredAccount {
  pub fn info(&self) -> AccountInfo {
    AccountInfo {
      id: self.id.clone(),
      agent: self.agent.clone(),
      label: self.label.clone(),
      detail: self.detail.clone(),
      added_at: self.added_at.clone(),
      last_used_at: self.last_used_at.clone(),
      quota: self.quota.clone(),
      quota_issue: None,
      quota_retry_at: None,
      key_auth: self.meta.as_ref().is_some_and(|m| m.get(META_AUTH).is_some_and(|a| a == AUTH_API_KEY)).then_some(true),
      plugin: None,
      badge: None,
      removable: None,
    }
  }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountCredential {
  pub secret: String,
  pub meta: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountDraft {
  pub label: String,
  pub detail: Option<String>,
  pub secret: String,
  pub meta: Option<BTreeMap<String, String>>,
}

/// Account metadata in accounts.json, secrets in the vault keyed by id. `items` is a cache; every change re-reads the
/// file under its lock, and the whole store is serialized by one async mutex (reload and mutate share the queue)
pub struct AccountStore {
  file: PathBuf,
  vault: std::sync::Arc<FileVault>,
  log: LogFn,
  items: parking_lot::Mutex<Vec<StoredAccount>>,
  queue: tokio::sync::Mutex<()>,
}

fn legacy_detail(d: &Option<String>) -> Option<String> {
  d.as_deref().and_then(|s| s.split(" · ").next()).filter(|s| !s.is_empty()).map(str::to_owned)
}

impl AccountStore {
  pub fn new(file: PathBuf, vault: std::sync::Arc<FileVault>, log: LogFn) -> Self {
    AccountStore { file, vault, log, items: Default::default(), queue: tokio::sync::Mutex::new(()) }
  }

  pub fn vault(&self) -> &std::sync::Arc<FileVault> {
    &self.vault
  }

  async fn read(&self) -> Vec<StoredAccount> {
    let Ok(raw) = fs::read(&self.file).await else { return vec![] };
    match serde_json::from_slice::<Value>(&raw) {
      Ok(Value::Array(items)) => items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
      Ok(_) => {
        (self.log)("accounts.json unreadable, starting with no accounts (not an array)");
        vec![]
      }
      Err(e) => {
        (self.log)(&format!("accounts.json unreadable, starting with no accounts ({e})"));
        vec![]
      }
    }
  }

  pub async fn load(&self) -> Result<()> {
    {
      let _q = self.queue.lock().await;
      let items = self.read().await;
      *self.items.lock() = items;
    }
    // Older drafts stored detail as '{tier} · {name}': keep the leading segment
    let stale = self.items.lock().iter().any(|a| a.detail != legacy_detail(&a.detail));
    if stale {
      self
        .mutate(|items| {
          for a in items.iter_mut() {
            a.detail = legacy_detail(&a.detail);
          }
          Ok(())
        })
        .await?;
    }
    Ok(())
  }

  /// Re-read what other hosts wrote; true when the list differs
  pub async fn reload(&self) -> bool {
    let _q = self.queue.lock().await;
    let fresh = self.read().await;
    let mut items = self.items.lock();
    let changed = *items != fresh;
    *items = fresh;
    changed
  }

  async fn mutate(&self, f: impl FnOnce(&mut Vec<StoredAccount>) -> Result<()>) -> Result<()> {
    let _q = self.queue.lock().await;
    with_file_lock(&self.file, || async {
      let mut items = self.read().await;
      f(&mut items)?;
      if let Some(dir) = self.file.parent() {
        fs::create_dir_all(dir).await?;
      }
      write_atomic(&self.file, serde_json::to_string_pretty(&items)?.as_bytes(), Some(0o600)).await?;
      *self.items.lock() = items;
      Ok(())
    })
    .await
  }

  pub fn list(&self, agent: Option<&str>) -> Vec<AccountInfo> {
    self.items.lock().iter().filter(|a| agent.is_none_or(|g| a.agent == g)).map(StoredAccount::info).collect()
  }

  pub fn get(&self, id: &str) -> Option<AccountInfo> {
    self.items.lock().iter().find(|a| a.id == id).map(StoredAccount::info)
  }

  /// The most recently used one is the default; if none has ever been used, the earliest added
  pub fn default_for(&self, agent: &str) -> Option<AccountInfo> {
    let mut list = self.list(Some(agent));
    list.sort_by(|a, b| {
      b.last_used_at.as_deref().unwrap_or("").cmp(a.last_used_at.as_deref().unwrap_or("")).then_with(|| a.added_at.cmp(&b.added_at))
    });
    list.into_iter().next()
  }

  /// Same label under the same agent counts as the same account: re-login swaps the secret
  pub async fn add(&self, agent: &str, draft: AccountDraft) -> Result<AccountInfo> {
    let vault = self.vault.clone();
    let _q = self.queue.lock().await;
    with_file_lock(&self.file, || async {
      let mut items = self.read().await;
      let idx = match items.iter().position(|x| x.agent == agent && x.label == draft.label) {
        Some(i) => {
          items[i].detail = draft.detail.clone();
          items[i].meta = draft.meta.clone();
          i
        }
        None => {
          items.push(StoredAccount {
            id: random_uuid(),
            agent: agent.to_owned(),
            label: draft.label.clone(),
            detail: draft.detail.clone(),
            added_at: now_iso(),
            last_used_at: None,
            quota: None,
            meta: draft.meta.clone(),
            extra: Map::new(),
          });
          items.len() - 1
        }
      };
      vault.store(&account_secret_key(&items[idx].id), &draft.secret).await?;
      let added = items[idx].info();
      if let Some(dir) = self.file.parent() {
        fs::create_dir_all(dir).await?;
      }
      write_atomic(&self.file, serde_json::to_string_pretty(&items)?.as_bytes(), Some(0o600)).await?;
      *self.items.lock() = items;
      Ok(added)
    })
    .await
  }

  pub async fn remove(&self, id: &str) -> Result<()> {
    if !self.items.lock().iter().any(|x| x.id == id) {
      return Ok(());
    }
    let vault = self.vault.clone();
    let _q = self.queue.lock().await;
    with_file_lock(&self.file, || async {
      let mut items = self.read().await;
      items.retain(|x| x.id != id);
      vault.delete(&account_secret_key(id)).await?;
      write_atomic(&self.file, serde_json::to_string_pretty(&items)?.as_bytes(), Some(0o600)).await?;
      *self.items.lock() = items;
      Ok(())
    })
    .await
  }

  pub async fn credential(&self, id: &str) -> Result<Option<AccountCredential>> {
    let meta = match self.items.lock().iter().find(|x| x.id == id) {
      Some(a) => a.meta.clone(),
      None => return Ok(None),
    };
    let secret = self.vault.get(&account_secret_key(id)).await?;
    Ok(secret.filter(|s| !s.is_empty()).map(|secret| AccountCredential { secret, meta }))
  }

  /// A new identity for an account (the local login it stands for now belongs to someone else); the secret stays
  pub async fn set_identity(&self, id: &str, label: &str, detail: Option<String>) -> Result<()> {
    let (id, label) = (id.to_owned(), label.to_owned());
    self
      .mutate(move |items| {
        if let Some(a) = items.iter_mut().find(|x| x.id == id) {
          a.label = label;
          a.detail = detail;
        }
        Ok(())
      })
      .await
  }

  /// The plan a quota read reported; only the detail changes, so a rename that raced the read is kept
  pub async fn set_detail(&self, id: &str, detail: Option<String>) -> Result<()> {
    let id = id.to_owned();
    self
      .mutate(move |items| {
        if let Some(a) = items.iter_mut().find(|x| x.id == id) {
          a.detail = detail;
        }
        Ok(())
      })
      .await
  }

  /// accounts-dismissed.json next to accounts.json: `{ agent: [label, …] }`, the local logins the user removed and the
  /// automatic import must leave alone (a separate file, so accounts.json keeps the array older builds read)
  /// quota-cache.json next to accounts.json (`accounts::quota_cache`)
  pub fn quota_cache_file(&self) -> PathBuf {
    self.file.with_file_name("quota-cache.json")
  }

  /// Whether the underlying encrypted `secrets.json` cannot currently be unlocked by this engine.
  pub async fn vault_locked(&self) -> bool {
    self.vault.is_locked().await
  }

  fn dismissed_file(&self) -> PathBuf {
    self.file.with_file_name("accounts-dismissed.json")
  }

  async fn read_dismissed(&self) -> Map<String, Value> {
    let Ok(raw) = fs::read(self.dismissed_file()).await else { return Map::new() };
    serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()
  }

  pub async fn is_dismissed(&self, agent: &str, label: &str) -> bool {
    self.read_dismissed().await.get(agent).and_then(Value::as_array).is_some_and(|l| l.iter().any(|x| x.as_str() == Some(label)))
  }

  /// Record (`on`) or clear a dismissal
  pub async fn set_dismissed(&self, agent: &str, label: &str, on: bool) -> Result<()> {
    let file = self.dismissed_file();
    with_file_lock(&file, || async {
      let mut data = self.read_dismissed().await;
      let mut labels: Vec<String> =
        data.get(agent).and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
      let had = labels.iter().any(|l| l == label);
      if had == on {
        return Ok(());
      }
      labels.retain(|l| l != label);
      if on {
        labels.push(label.to_owned());
      }
      if labels.is_empty() {
        data.remove(agent);
      } else {
        data.insert(agent.to_owned(), Value::from(labels));
      }
      if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).await?;
      }
      write_atomic(&file, serde_json::to_string_pretty(&data)?.as_bytes(), Some(0o600)).await
    })
    .await
  }

  /// Marks the account used; one another host removed meanwhile is not resurrected
  pub async fn touch(&self, id: &str) -> Result<()> {
    if !self.items.lock().iter().any(|x| x.id == id) {
      return Ok(());
    }
    let id = id.to_owned();
    self
      .mutate(move |items| {
        if let Some(a) = items.iter_mut().find(|x| x.id == id) {
          a.last_used_at = Some(now_iso());
        }
        Ok(())
      })
      .await
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::Arc;

  #[tokio::test]
  async fn add_touch_remove_and_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let log: LogFn = Arc::new(|_| {});
    let vault = Arc::new(FileVault::new(dir.path().join("secrets.json"), log.clone()));
    let store = AccountStore::new(dir.path().join("accounts.json"), vault.clone(), log);
    store.load().await.unwrap();
    let a =
      store.add("devin", AccountDraft { label: "a@b".into(), detail: Some("Pro".into()), secret: "s1".into(), meta: None }).await.unwrap();
    let again = store.add("devin", AccountDraft { label: "a@b".into(), detail: None, secret: "s2".into(), meta: None }).await.unwrap();
    assert_eq!(a.id, again.id);
    assert_eq!(store.credential(&a.id).await.unwrap().unwrap().secret, "s2");
    store.touch(&a.id).await.unwrap();
    assert!(store.default_for("devin").unwrap().last_used_at.is_some());
    store.remove(&a.id).await.unwrap();
    assert!(store.list(None).is_empty());
    assert_eq!(vault.get(&account_secret_key(&a.id)).await.unwrap(), None);
    // A corrupt vault reports its error, leaves delete as a no-op, and quarantines itself on the next store
    std::fs::write(dir.path().join("secrets.json"), "{oops").unwrap();
    assert_eq!(vault.get("k").await.unwrap(), None);
    assert!(vault.error().is_some());
    vault.delete("k").await.unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("secrets.json")).unwrap(), "{oops");
    vault.store("k", "v").await.unwrap();
    assert_eq!(vault.error(), None);
    assert_eq!(vault.get("k").await.unwrap().as_deref(), Some("v"));
    let backup = std::fs::read_dir(dir.path())
      .unwrap()
      .filter_map(Result::ok)
      .map(|e| e.path())
      .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("secrets.json.corrupt-")))
      .expect("corrupt vault archived");
    assert_eq!(std::fs::read_to_string(backup).unwrap(), "{oops");
  }

  #[tokio::test]
  async fn file_vault_migrates_between_file_and_keyring_and_refuses_to_clobber_locked_vault() {
    use acpira_host_base::keyring::{KeyringError, MemoryKeyring};
    use acpira_host_base::vault::VAULT_ENVELOPE_KEY;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets.json");
    let kr = Arc::new(MemoryKeyring::new());
    let log: LogFn = Arc::new(|_| {});
    let vault = FileVault::new(file.clone(), log.clone()).with_keyring(kr.clone());

    vault.store("acpira.provider.a", "sk-plain").await.unwrap();
    assert!(std::fs::read_to_string(&file).unwrap().contains("sk-plain"));

    // Migrate to keyring: file is now encrypted and readable by a fresh vault sharing the same keyring
    vault.migrate_mode(SecretsStoreMode::Keyring).await.unwrap();
    assert_eq!(vault.mode(), SecretsStoreMode::Keyring);
    let raw = std::fs::read_to_string(&file).unwrap();
    assert!(!raw.contains("sk-plain"));
    assert!(raw.contains(VAULT_ENVELOPE_KEY));
    let other = FileVault::new(file.clone(), log.clone()).with_keyring(kr.clone());
    assert_eq!(other.get("acpira.provider.a").await.unwrap().as_deref(), Some("sk-plain"));

    // HIGH 1: Another FileVault still in default File mode MUST preserve encryption on ordinary store/delete
    other.store("acpira.provider.b", "sk-other").await.unwrap();
    let after_other = std::fs::read_to_string(&file).unwrap();
    assert!(!after_other.contains("sk-plain"), "default-mode writer must never downgrade encrypted vault");
    assert!(!after_other.contains("sk-other"));
    assert!(after_other.contains(VAULT_ENVELOPE_KEY));
    assert_eq!(vault.get("acpira.provider.b").await.unwrap().as_deref(), Some("sk-other"));
    other.delete("acpira.provider.b").await.unwrap();
    assert!(!std::fs::read_to_string(&file).unwrap().contains("sk-plain"));

    // While locked: reads, writes, and is_locked report locked, and the encrypted file is NEVER quarantined
    let locked_raw = std::fs::read_to_string(&file).unwrap();
    kr.set_fault(Some(KeyringError::Locked));
    let locked_vault = FileVault::new(file.clone(), log.clone()).with_keyring(kr.clone());
    locked_vault.set_mode(SecretsStoreMode::Keyring);
    assert!(locked_vault.is_locked().await);
    assert!(locked_vault.get("acpira.provider.a").await.is_err());
    assert!(locked_vault.error().as_deref().is_some_and(|e| e.contains("unlocked")));
    assert!(locked_vault.store("acpira.provider.b", "sk-new").await.is_err());
    assert!(locked_vault.migrate_mode(SecretsStoreMode::File).await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), locked_raw);
    assert!(!std::fs::read_dir(dir.path()).unwrap().filter_map(Result::ok).any(|e| e.file_name().to_string_lossy().contains(".corrupt-")));

    // HIGH 2: Engine A switches back to File, Engine B (with stale warm cache) switches back to Keyring;
    // a fresh cold Engine C must still decrypt everything, and a copied backup of the old ciphertext still decrypts too
    kr.set_fault(None);
    assert!(!locked_vault.is_locked().await);
    let backup = dir.path().join("secrets.backup.json");
    std::fs::copy(&file, &backup).unwrap();
    vault.migrate_mode(SecretsStoreMode::File).await.unwrap();
    assert_eq!(vault.mode(), SecretsStoreMode::File);
    assert_eq!(vault.error(), None);
    assert!(std::fs::read_to_string(&file).unwrap().contains("sk-plain"));

    other.migrate_mode(SecretsStoreMode::Keyring).await.unwrap();
    let cold = FileVault::new(file.clone(), log.clone()).with_keyring(kr.clone());
    assert_eq!(cold.get("acpira.provider.a").await.unwrap().as_deref(), Some("sk-plain"));
    let backup_vault = FileVault::new(backup, log).with_keyring(kr);
    assert_eq!(backup_vault.get("acpira.provider.a").await.unwrap().as_deref(), Some("sk-plain"));
  }
}
