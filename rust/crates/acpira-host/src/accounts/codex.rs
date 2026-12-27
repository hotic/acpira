//! Codex (ChatGPT subscription) accounts. codex-acp's engine reads its login from `$CODEX_HOME/auth.json` (default
//! `file` mode) or the OS keyring (`Codex Auth` / `cli|<sha256(canonical_codex_home)[..16]>` when
//! `cli_auth_credentials_store` is `keyring` or `auto` in `config.toml`) and refreshes tokens in place (refresh tokens
//! rotate, so a login is never copied: two holders would invalidate each other). A saved account is therefore a private
//! CODEX_HOME under ~/.acpira/accounts/codex/ holding only its own auth.json (or its own hashed keyring slot); every
//! other entry is a symlink into the regular Codex home, so threads, config and skills stay one store and a switched
//! session resumes its own thread. The imported local login keeps using the regular home. Quota comes from the ChatGPT
//! usage endpoint the Codex CLI reads (`GET chatgpt.com/backend-api/wham/usage`, verified 2026-09-26 on a Pro plan),
//! whose `plan_type` also keeps the account's plan current: the id_token's `chatgpt_plan_type` is only read at login

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;
use sha2::{Digest, Sha256};

use acpira_host_base::keyring::{KeyringError, KeyringStore, OsKeyring};
use acpira_shared::num::Num;
use acpira_shared::transcript::{AccountQuota, QuotaWindow};

use super::account_store::{AccountCredential, AccountDraft};
use super::cli_home::{
  LOCAL_LOGIN, account_home, create_private_dir, home_meta, is_owned_home, json_file, jwt_claims, link_shared, plan_label, poll_until, remove_home,
};
use super::devin::BinaryFn;
use super::keychain;
use super::provider::{AccountProvider, LoginFlow, QuotaRead};
use crate::acp::transport::rpc::BoxFuture;
use crate::i18n::tp;
use crate::store::data_dir::home_dir;
use crate::util::{iso_of_ms, now_iso, random_uuid};

const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
/// OS keyring service name used by `openai/codex` (`codex-rs/login/src/auth/storage.rs`)
const KEYRING_SERVICE: &str = "Codex Auth";
/// The login files and directories an account home keeps for itself (`auth.json`, and `secrets/` for Codex 0.179+
/// `secret_auth_storage` which stores `$CODEX_HOME/secrets/codex_auth.age`)
const OWN: [&str; 2] = ["auth.json", "secrets"];

/// Value of `cli_auth_credentials_store` in `$CODEX_HOME/config.toml`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexCredentialsStore {
  File,
  Keyring,
  Auto,
  Ephemeral,
}

pub struct CodexAccountProvider {
  homes: PathBuf,
  binary: BinaryFn,
  keyring: Arc<dyn KeyringStore>,
}

/// The regular Codex home: CODEX_HOME when set, otherwise ~/.codex
pub fn default_home() -> PathBuf {
  match std::env::var("CODEX_HOME") {
    Ok(v) if !v.is_empty() => PathBuf::from(v),
    _ => home_dir().join(".codex"),
  }
}

/// Keyring account key matching `openai/codex` (`compute_store_key` in `codex-rs/login/src/auth/storage.rs`):
/// `cli|<first 16 lowercase hex chars of sha256(canonical(codex_home))>`
pub fn compute_store_key(codex_home: &Path) -> String {
  let canonical = std::fs::canonicalize(codex_home).unwrap_or_else(|_| codex_home.to_path_buf());
  store_key_for_raw_path(&canonical)
}

fn store_key_for_raw_path(path: &Path) -> String {
  use std::fmt::Write;
  let digest = Sha256::digest(path.to_string_lossy().as_bytes());
  let mut hex = String::with_capacity(16);
  for b in digest.iter().take(8) {
    let _ = write!(&mut hex, "{b:02x}");
  }
  format!("cli|{hex}")
}

fn configured_store(home: &Path) -> CodexCredentialsStore {
  let Ok(text) = std::fs::read_to_string(home.join("config.toml")) else {
    return CodexCredentialsStore::File;
  };
  let Ok(val) = toml::from_str::<toml::Value>(&text) else {
    return CodexCredentialsStore::File;
  };
  match val.get("cli_auth_credentials_store").and_then(toml::Value::as_str).map(str::trim) {
    Some("keyring") => CodexCredentialsStore::Keyring,
    Some("auto") => CodexCredentialsStore::Auto,
    Some("ephemeral") => CodexCredentialsStore::Ephemeral,
    _ => CodexCredentialsStore::File,
  }
}

async fn read_keyring_auth(home: &Path, keyring: &Arc<dyn KeyringStore>) -> Option<Value> {
  let home = home.to_path_buf();
  let kr = keyring.clone();
  let raw = tokio::task::spawn_blocking(move || {
    let primary = compute_store_key(&home);
    match kr.get_external_keyring(KEYRING_SERVICE, &primary) {
      Ok(s) => Some(s),
      Err(KeyringError::NotFound) => {
        // Fallback when `home` was hashed without canonicalization (e.g. symlink or Windows non-verbatim path)
        let alt = store_key_for_raw_path(&home);
        (alt != primary).then(|| kr.get_external_keyring(KEYRING_SERVICE, &alt).ok()).flatten()
      }
      Err(_) => None,
    }
  })
  .await
  .ok()??;
  serde_json::from_str::<Value>(&raw).ok()
}

/// Read Codex auth JSON for `home`, honoring `cli_auth_credentials_store` in `config.toml` (`file`, `keyring`, `auto`,
/// `ephemeral`).
async fn read_auth(home: &Path, keyring: &Arc<dyn KeyringStore>) -> Option<Value> {
  match configured_store(home) {
    CodexCredentialsStore::Ephemeral => None,
    CodexCredentialsStore::Keyring => read_keyring_auth(home, keyring).await,
    CodexCredentialsStore::Auto => match read_keyring_auth(home, keyring).await {
      Some(v) => Some(v),
      None => json_file(&home.join("auth.json")).await,
    },
    // File mode reads auth.json only (matching upstream FileAuthStorage) so removed/signed-out logins never resurrect stale keyring items
    CodexCredentialsStore::File => json_file(&home.join("auth.json")).await,
  }
}

/// (email, plan label) of a ChatGPT login; None for an API-key login or a home without one
pub fn identity(auth: &Value) -> Option<(String, Option<String>)> {
  let claims = jwt_claims(auth.get("tokens")?.get("id_token")?.as_str()?)?;
  let email = claims.get("email").and_then(Value::as_str).filter(|e| !e.is_empty())?.to_owned();
  let plan = claims
    .get("https://api.openai.com/auth")
    .and_then(|a| a.get("chatgpt_plan_type"))
    .and_then(Value::as_str)
    .and_then(|p| plan_label("ChatGPT", p));
  Some((email, plan))
}

async fn draft_of(home: &Path, secret: String, meta: Option<BTreeMap<String, String>>, keyring: &Arc<dyn KeyringStore>) -> Option<AccountDraft> {
  let (label, detail) = identity(&read_auth(home, keyring).await?)?;
  Some(AccountDraft { label, detail, secret, meta })
}

impl CodexAccountProvider {
  pub fn new(homes: PathBuf, binary: BinaryFn) -> Self {
    CodexAccountProvider { homes, binary, keyring: OsKeyring::shared() }
  }

  /// Override the OS keyring backend (for tests).
  pub fn with_keyring(mut self, keyring: Arc<dyn KeyringStore>) -> Self {
    self.keyring = keyring;
    self
  }
}

impl AccountProvider for CodexAccountProvider {
  fn agent(&self) -> &str {
    "codex"
  }

  fn import_local(&self) -> BoxFuture<Option<AccountDraft>> {
    let keyring = self.keyring.clone();
    Box::pin(async move { draft_of(&default_home(), LOCAL_LOGIN.into(), None, &keyring).await })
  }

  fn auto_import(&self) -> bool {
    true
  }

  /// `codex-acp cli login` (the bundled Codex CLI) with CODEX_HOME pointing at a fresh account home
  fn login(&self) -> BoxFuture<Result<LoginFlow>> {
    let (homes, binary, keyring) = (self.homes.clone(), self.binary.clone(), self.keyring.clone());
    Box::pin(async move {
      if configured_store(&default_home()) == CodexCredentialsStore::Ephemeral {
        return Err(anyhow!(
          "Codex is configured with cli_auth_credentials_store = \"ephemeral\", which does not persist logins for Acpira to read"
        ));
      }
      let bin = binary().await.ok_or_else(|| anyhow!(tp("host.notFound", &[("command", "codex-acp"), ("agent", "Codex")])))?;
      let home = homes.join(random_uuid());
      create_private_dir(&home).await?;
      // The login reads the shared config.toml too (forced login method, custom issuer, credential store mode)
      link_shared(&home, &default_home(), &OWN);
      let env: BTreeMap<String, Option<String>> = [("CODEX_HOME".into(), Some(home.to_string_lossy().into_owned()))].into();
      Ok(LoginFlow {
        command: bin,
        args: vec!["cli".into(), "login".into()],
        env,
        collect: Box::new(move |cancel| {
          Box::pin(async move {
            let secret = home.to_string_lossy().into_owned();
            let draft = poll_until(&cancel, || draft_of(&home, secret.clone(), Some(home_meta(&home)), &keyring)).await;
            if draft.is_none() {
              remove_home(&homes, &home).await;
            }
            draft
          })
        }),
      })
    })
  }

  fn spawn_env(&self, cred: &AccountCredential) -> Option<BTreeMap<String, String>> {
    let home = account_home(cred)?;
    // Entries the regular home gained since the last spawn (a new skills dir, a fresh state db) join the account home
    link_shared(&home, &default_home(), &OWN);
    Some([("CODEX_HOME".to_owned(), home.to_string_lossy().into_owned())].into())
  }

  fn quota(&self, cred: AccountCredential) -> Option<BoxFuture<Result<QuotaRead>>> {
    let keyring = self.keyring.clone();
    Some(Box::pin(async move {
      let home = account_home(&cred).unwrap_or_else(default_home);
      let auth = read_auth(&home, &keyring).await.ok_or_else(|| anyhow!("no Codex credentials"))?;
      let tokens = auth.get("tokens").ok_or_else(|| anyhow!("not a ChatGPT login"))?;
      let token = tokens.get("access_token").and_then(Value::as_str).ok_or_else(|| anyhow!("no access token"))?;
      let mut headers = vec![("Authorization".to_owned(), format!("Bearer {token}")), ("User-Agent".to_owned(), "acpira".to_owned())];
      if let Some(id) = tokens.get("account_id").and_then(Value::as_str) {
        headers.push(("ChatGPT-Account-Id".to_owned(), id.to_owned()));
      }
      let usage = crate::http::get_json(USAGE_URL.into(), headers, Duration::from_secs(10)).await?;
      Ok(QuotaRead { quota: parse_codex_usage(&usage), plan: codex_plan(&usage) })
    }))
  }

  fn forget(&self, cred: AccountCredential) -> Option<BoxFuture<()>> {
    let homes = self.homes.clone();
    let home = account_home(&cred)?;
    let keyring = self.keyring.clone();
    Some(Box::pin(async move {
      // Verify `home` is a real Acpira-owned account directory before touching the OS keyring or disk
      if !is_owned_home(&homes, &home) {
        return;
      }
      // Compute canonical store key before removing the directory so symlinks resolve identically to Codex
      let primary = compute_store_key(&home);
      let alt = store_key_for_raw_path(&home);
      let _ = tokio::task::spawn_blocking(move || {
        let _ = keyring.delete_external_keyring(KEYRING_SERVICE, &primary);
        if alt != primary {
          let _ = keyring.delete_external_keyring(KEYRING_SERVICE, &alt);
        }
      })
      .await;
      remove_home(&homes, &home).await;
    }))
  }

  /// Report macOS keychain lock only when Codex is configured to use the OS keyring (`keyring` or `auto`).
  fn credentials_locked(&self) -> Option<BoxFuture<bool>> {
    if !cfg!(target_os = "macos") {
      return None;
    }
    let uses_keyring = matches!(configured_store(&default_home()), CodexCredentialsStore::Keyring | CodexCredentialsStore::Auto);
    uses_keyring.then(|| Box::pin(keychain::default_keychain_locked()) as BoxFuture<bool>)
  }

  fn unlock_command(&self) -> Option<(String, Vec<String>)> {
    if !cfg!(target_os = "macos") {
      return None;
    }
    let uses_keyring = matches!(configured_store(&default_home()), CodexCredentialsStore::Keyring | CodexCredentialsStore::Auto);
    uses_keyring.then(keychain::unlock_command)
  }
}

/// The window a length in seconds names; lengths without a label keep their hours
fn window_id(seconds: f64) -> String {
  let hours = seconds / 3600.0;
  match hours.round() as i64 {
    5 => "5h".into(),
    24 => "daily".into(),
    168 => "weekly".into(),
    h if (27 * 24..=31 * 24).contains(&h) => "monthly".into(),
    h => format!("{h}h"),
  }
}

/// wham/usage → the plan the login is on now ("pro" → "ChatGPT Pro", the label the id_token gives at login)
pub fn codex_plan(v: &Value) -> Option<String> {
  v.get("plan_type").and_then(Value::as_str).and_then(|p| plan_label("ChatGPT", p))
}

/// wham/usage → the primary / secondary rate-limit windows (used_percent 0..100, reset_at unix seconds)
pub fn parse_codex_usage(v: &Value) -> Option<AccountQuota> {
  let limits = v.get("rate_limit")?;
  let windows: Vec<QuotaWindow> = ["primary_window", "secondary_window"]
    .iter()
    .filter_map(|k| limits.get(*k).filter(|w| w.is_object()))
    .filter_map(|w| {
      let used = w.get("used_percent").and_then(Value::as_f64)?;
      let seconds = w.get("limit_window_seconds").and_then(Value::as_f64).unwrap_or(0.0);
      let reset = w.get("reset_at").and_then(Value::as_f64).filter(|r| *r > 0.0);
      Some(QuotaWindow {
        id: window_id(seconds),
        remaining: Num((1.0 - used / 100.0).clamp(0.0, 1.0)),
        resets_at: reset.map(|r| iso_of_ms((r * 1000.0) as i64)),
      })
    })
    .collect();
  (!windows.is_empty()).then(|| AccountQuota { windows, on_demand_balance_usd: None, fetched_at: now_iso() })
}

#[cfg(test)]
mod tests {
  use super::*;
  use base64::Engine;
  use serde_json::json;

  #[test]
  fn usage_windows_and_identity() {
    // Shape observed 2026-09-26 (Pro plan: one weekly window, no secondary)
    let q = parse_codex_usage(&json!({ "plan_type": "pro", "rate_limit": { "allowed": true, "limit_reached": false,
      "primary_window": { "used_percent": 99, "limit_window_seconds": 604800, "reset_after_seconds": 336584, "reset_at": 1790737082 },
      "secondary_window": null } }))
    .unwrap();
    assert_eq!(q.windows.len(), 1);
    assert_eq!(q.windows[0].id, "weekly");
    assert!((q.windows[0].remaining.0 - 0.01).abs() < 1e-9);
    assert_eq!(q.windows[0].resets_at.as_deref(), Some("2026-09-30T02:58:02.000Z"));
    assert_eq!(codex_plan(&json!({ "plan_type": "pro", "rate_limit": {} })).as_deref(), Some("ChatGPT Pro"));
    assert_eq!(codex_plan(&json!({ "rate_limit": {} })), None);
    let q = parse_codex_usage(&json!({ "rate_limit": { "primary_window": { "used_percent": 20, "limit_window_seconds": 18000 },
      "secondary_window": { "used_percent": 100, "limit_window_seconds": 604800, "reset_at": 1 } } }))
    .unwrap();
    assert_eq!(q.windows.iter().map(|w| (w.id.as_str(), w.remaining.0)).collect::<Vec<_>>(), [("5h", 0.8), ("weekly", 0.0)]);
    assert!(parse_codex_usage(&json!({ "rate_limit": {} })).is_none());
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
      .encode(br#"{"email":"s@x.io","https://api.openai.com/auth":{"chatgpt_plan_type":"plus"}}"#);
    let auth = json!({ "tokens": { "id_token": format!("h.{claims}.s") } });
    assert_eq!(identity(&auth), Some(("s@x.io".into(), Some("ChatGPT Plus".into()))));
    assert_eq!(identity(&json!({ "OPENAI_API_KEY": "sk" })), None);
  }

  #[tokio::test]
  async fn reads_and_forgets_codex_keyring_credentials_per_home() {
    use acpira_host_base::keyring::MemoryKeyring;

    let dir = tempfile::tempdir().unwrap();
    let homes = dir.path().join("homes");
    let home = homes.join("acct-1");
    std::fs::create_dir_all(&home).unwrap();

    let jwt = |email: &str, plan: &str| {
      let payload = json!({ "email": email, "https://api.openai.com/auth": { "chatgpt_plan_type": plan } }).to_string();
      format!("h.{}.s", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload))
    };

    let kr = Arc::new(MemoryKeyring::new());
    let key = compute_store_key(&home);
    assert!(key.starts_with("cli|") && key.len() == 20);
    kr.insert(KEYRING_SERVICE, &key, &json!({ "tokens": { "id_token": jwt("ring@x.io", "pro"), "access_token": "tok-ring" } }).to_string());
    // Stale file sits alongside keyring entry
    std::fs::write(home.join("auth.json"), json!({ "tokens": { "id_token": jwt("file@x.io", "plus"), "access_token": "tok-file" } }).to_string()).unwrap();

    // `keyring` mode reads keyring only, ignoring stale auth.json
    std::fs::write(home.join("config.toml"), "cli_auth_credentials_store = \"keyring\"\n").unwrap();
    let kr_dyn: Arc<dyn KeyringStore> = kr.clone();
    let d = draft_of(&home, home.to_string_lossy().into_owned(), Some(home_meta(&home)), &kr_dyn).await.unwrap();
    assert_eq!((d.label.as_str(), d.detail.as_deref()), ("ring@x.io", Some("ChatGPT Pro")));

    // `auto` prefers keyring and falls back to auth.json when keyring entry is absent
    std::fs::write(home.join("config.toml"), "cli_auth_credentials_store = \"auto\"\n").unwrap();
    assert_eq!(draft_of(&home, "s".into(), None, &kr_dyn).await.unwrap().label, "ring@x.io");
    kr.delete(KEYRING_SERVICE, &key).unwrap();
    assert_eq!(draft_of(&home, "s".into(), None, &kr_dyn).await.unwrap().label, "file@x.io");

    // `file` mode reads auth.json ONLY (never falls back to stale keyring credentials)
    std::fs::write(home.join("config.toml"), "cli_auth_credentials_store = \"file\"\n").unwrap();
    kr.insert(KEYRING_SERVICE, &key, &json!({ "tokens": { "id_token": jwt("ring@x.io", "pro"), "access_token": "tok-ring" } }).to_string());
    assert_eq!(draft_of(&home, "s".into(), None, &kr_dyn).await.unwrap().label, "file@x.io");
    std::fs::remove_file(home.join("auth.json")).unwrap();
    assert!(draft_of(&home, "s".into(), None, &kr_dyn).await.is_none());

    // `ephemeral` returns None even when keyring has an entry
    std::fs::write(home.join("config.toml"), "cli_auth_credentials_store = \"ephemeral\"\n").unwrap();
    assert!(draft_of(&home, "s".into(), None, &kr_dyn).await.is_none());

    // `forget` refuses to delete keyring entries or files for a symlinked or foreign home outside `homes`
    let outside = dir.path().join("real-codex-home");
    std::fs::create_dir_all(&outside).unwrap();
    let outside_key = compute_store_key(&outside);
    kr.insert(KEYRING_SERVICE, &outside_key, r#"{"tokens":{"id_token":"keep"}}"#);
    let spoof = homes.join("spoof-link");
    crate::platform::files::create_link(&spoof, &outside, &outside).unwrap();
    let provider = CodexAccountProvider::new(homes.clone(), Arc::new(|| Box::pin(async { None }))).with_keyring(kr.clone());
    provider
      .forget(AccountCredential { secret: spoof.to_string_lossy().into_owned(), meta: None })
      .unwrap()
      .await;
    assert!(kr.contains(KEYRING_SERVICE, &outside_key), "symlinked home must not delete real Codex keyring entry");
    assert!(outside.exists());

    // `forget` deletes BOTH the hashed keyring entry and the real owned private home dir
    let cred = AccountCredential { secret: home.to_string_lossy().into_owned(), meta: Some(home_meta(&home)) };
    provider.forget(cred).unwrap().await;
    assert!(!home.exists());
    assert!(!kr.contains(KEYRING_SERVICE, &key));
  }

  #[test]
  fn isolates_codex_secrets_dir_and_unlinks_legacy_secrets_link() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("default-codex");
    let acct = dir.path().join("acct-1");
    std::fs::create_dir_all(shared.join("secrets")).unwrap();
    std::fs::create_dir_all(&acct).unwrap();
    std::fs::write(shared.join("secrets/codex_auth.age"), "encrypted-default").unwrap();
    std::fs::write(shared.join("config.toml"), "model = \"o3\"\n").unwrap();

    // Simulate an older Acpira build that symlinked/junctioned `secrets/` into the private account home
    crate::platform::files::create_link(&acct.join("secrets"), &shared.join("secrets"), &shared.join("secrets")).unwrap();
    assert!(crate::platform::files::is_link(&acct.join("secrets")));

    link_shared(&acct, &shared, &OWN);
    assert!(std::fs::symlink_metadata(acct.join("secrets")).is_err(), "legacy secrets link must be removed");
    assert_eq!(std::fs::read_to_string(shared.join("secrets/codex_auth.age")).unwrap(), "encrypted-default");
    assert!(acct.join("config.toml").exists(), "non-login config.toml stays shared");
  }
}
