//! Encrypted-or-plaintext `secrets.json` format shared by `acpira-host` and `acpira-agent`.
//!
//! Plaintext mode (`file`, the default) stores a flat JSON string table. Keyring modes (`keyring` and `auto`) store a
//! self-describing AES-256-GCM envelope (`{ "$acpiraVault": { version, alg, keyId, nonce, ciphertext } }`) whose random
//! 256-bit master key lives in the OS keyring under `Acpira Vault` / `vault|<keyId>`.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::keyring::{KeyringError, KeyringStore};

/// Top-level JSON field that marks an encrypted vault envelope (an object, so older builds filtering string values skip it).
pub const VAULT_ENVELOPE_KEY: &str = "$acpiraVault";
/// OS keyring service name for Acpira's per-data-dir vault master keys.
pub const VAULT_KEYRING_SERVICE: &str = "Acpira Vault";

const VAULT_VERSION: u8 = 1;
const VAULT_ALG: &str = "aes-256-gcm";
const MASTER_KEY_LEN: usize = 32;

/// How `secrets.json` is stored at rest (`acpira.secretsStore`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretsStoreMode {
  /// Plaintext JSON table (`0o600` on Unix).
  #[default]
  File,
  /// Encrypted with an OS keyring master key; fails rather than falling back to plaintext.
  Keyring,
  /// Encrypted with an OS keyring master key when available; falls back to plaintext in headless / SSH sessions.
  Auto,
}

impl SecretsStoreMode {
  pub fn parse(raw: &str) -> Self {
    match raw {
      "keyring" => Self::Keyring,
      "auto" => Self::Auto,
      _ => Self::File,
    }
  }

  pub fn as_str(self) -> &'static str {
    match self {
      Self::File => "file",
      Self::Keyring => "keyring",
      Self::Auto => "auto",
    }
  }
}

/// Errors returned while reading, encrypting, decrypting, or migrating a vault.
#[derive(Debug)]
pub enum VaultError {
  Keyring(KeyringError),
  Crypto(String),
  Corrupt(String),
  Io(std::io::Error),
  Json(serde_json::Error),
}

impl fmt::Display for VaultError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Keyring(e) => write!(f, "{e}"),
      Self::Crypto(msg) => write!(f, "vault encryption error: {msg}"),
      Self::Corrupt(msg) => write!(f, "secrets.json is corrupt: {msg}"),
      Self::Io(e) => write!(f, "{e}"),
      Self::Json(e) => write!(f, "{e}"),
    }
  }
}

impl std::error::Error for VaultError {}

impl From<KeyringError> for VaultError {
  fn from(e: KeyringError) -> Self {
    Self::Keyring(e)
  }
}

impl From<std::io::Error> for VaultError {
  fn from(e: std::io::Error) -> Self {
    Self::Io(e)
  }
}

impl From<serde_json::Error> for VaultError {
  fn from(e: serde_json::Error) -> Self {
    Self::Json(e)
  }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct VaultEnvelope {
  version: u8,
  alg: String,
  key_id: String,
  nonce: String,
  ciphertext: String,
}

/// Result of reading `secrets.json` from disk. `Locked` means a valid encrypted envelope could not be opened right now
/// and MUST NOT be treated as corrupt or overwritten.
#[derive(Debug)]
pub enum VaultReadOutcome {
  Missing,
  Plain(Map<String, Value>),
  Encrypted { data: Map<String, Value>, key_id: String },
  Locked(String),
  Corrupt(String),
  Io(std::io::Error),
}

/// In-memory cache of 256-bit master keys per `keyId`, avoiding repeated OS keyring calls on every read/write.
#[derive(Debug, Default)]
pub struct KeyCache {
  keys: parking_lot::Mutex<HashMap<String, [u8; MASTER_KEY_LEN]>>,
}

impl KeyCache {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn get(&self, key_id: &str) -> Option<[u8; MASTER_KEY_LEN]> {
    self.keys.lock().get(key_id).copied()
  }

  pub fn put(&self, key_id: &str, key: [u8; MASTER_KEY_LEN]) {
    self.keys.lock().insert(key_id.to_owned(), key);
  }

  pub fn evict(&self, key_id: &str) {
    self.keys.lock().remove(key_id);
  }

  pub fn clear(&self) {
    self.keys.lock().clear();
  }
}

/// Stable 16-hex-char identifier derived from the vault's canonical parent directory (`ACPIRA_HOME`).
pub fn key_id_for_path(vault_file: &Path) -> String {
  let dir = vault_file.parent().unwrap_or(vault_file);
  let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
  let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
  use std::fmt::Write;
  let mut hex = String::with_capacity(16);
  for b in digest.iter().take(8) {
    let _ = write!(&mut hex, "{b:02x}");
  }
  hex
}

pub fn keyring_account(key_id: &str) -> String {
  format!("vault|{key_id}")
}

fn aad(key_id: &str) -> Vec<u8> {
  format!("acpira-vault:v{VAULT_VERSION}:{key_id}").into_bytes()
}

fn decode_master_key(raw: &str) -> Result<[u8; MASTER_KEY_LEN], VaultError> {
  let bytes = BASE64.decode(raw.trim()).map_err(|e| VaultError::Crypto(format!("invalid master key encoding: {e}")))?;
  let len = bytes.len();
  bytes.try_into().map_err(|_| VaultError::Crypto(format!("master key has {len} bytes, expected {MASTER_KEY_LEN}")))
}

fn generate_master_key() -> Result<[u8; MASTER_KEY_LEN], VaultError> {
  let rng = SystemRandom::new();
  let mut key = [0u8; MASTER_KEY_LEN];
  rng.fill(&mut key).map_err(|_| VaultError::Crypto("system RNG failed".into()))?;
  Ok(key)
}

fn encrypt_table(table: &Map<String, Value>, key_id: &str, key_bytes: &[u8; MASTER_KEY_LEN]) -> Result<Vec<u8>, VaultError> {
  let rng = SystemRandom::new();
  let mut nonce_bytes = [0u8; NONCE_LEN];
  rng.fill(&mut nonce_bytes).map_err(|_| VaultError::Crypto("system RNG failed".into()))?;

  let unbound = UnboundKey::new(&AES_256_GCM, key_bytes).map_err(|_| VaultError::Crypto("invalid AES-256-GCM key".into()))?;
  let key = LessSafeKey::new(unbound);
  let mut buf = serde_json::to_vec(table)?;
  key
    .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(aad(key_id)), &mut buf)
    .map_err(|_| VaultError::Crypto("AES-256-GCM seal failed".into()))?;

  let env = VaultEnvelope {
    version: VAULT_VERSION,
    alg: VAULT_ALG.to_owned(),
    key_id: key_id.to_owned(),
    nonce: BASE64.encode(nonce_bytes),
    ciphertext: BASE64.encode(buf),
  };
  let mut root = Map::new();
  root.insert(VAULT_ENVELOPE_KEY.to_owned(), serde_json::to_value(env)?);
  Ok(serde_json::to_vec_pretty(&Value::Object(root))?)
}

fn decrypt_envelope(env: &VaultEnvelope, key_bytes: &[u8; MASTER_KEY_LEN]) -> Result<Map<String, Value>, VaultError> {
  if env.version != VAULT_VERSION || env.alg != VAULT_ALG {
    return Err(VaultError::Crypto(format!("unsupported vault format v{} ({})", env.version, env.alg)));
  }
  let nonce_vec = BASE64.decode(env.nonce.trim()).map_err(|e| VaultError::Crypto(format!("invalid nonce: {e}")))?;
  let nonce_arr: [u8; NONCE_LEN] = nonce_vec.try_into().map_err(|_| VaultError::Crypto("invalid nonce length".into()))?;
  let mut buf = BASE64.decode(env.ciphertext.trim()).map_err(|e| VaultError::Crypto(format!("invalid ciphertext: {e}")))?;

  let unbound = UnboundKey::new(&AES_256_GCM, key_bytes).map_err(|_| VaultError::Crypto("invalid AES-256-GCM key".into()))?;
  let key = LessSafeKey::new(unbound);
  let plain = key
    .open_in_place(Nonce::assume_unique_for_key(nonce_arr), Aad::from(aad(&env.key_id)), &mut buf)
    .map_err(|_| VaultError::Crypto("decryption failed (wrong keyring master key or modified ciphertext)".into()))?;

  match serde_json::from_slice::<Value>(plain)? {
    Value::Object(m) => Ok(m.into_iter().filter(|(_, v)| v.is_string()).collect()),
    _ => Err(VaultError::Corrupt("decrypted vault payload is not an object".into())),
  }
}

fn load_key(key_id: &str, keyring: &dyn KeyringStore, cache: &KeyCache) -> Result<[u8; MASTER_KEY_LEN], VaultError> {
  if let Some(k) = cache.get(key_id) {
    return Ok(k);
  }
  let raw = keyring.get(VAULT_KEYRING_SERVICE, &keyring_account(key_id))?;
  let key = decode_master_key(&raw)?;
  cache.put(key_id, key);
  Ok(key)
}

/// Load the existing master key for `key_id`, or create one in the OS keyring and verify a round-trip read.
pub fn ensure_master_key(key_id: &str, keyring: &dyn KeyringStore, cache: &KeyCache) -> Result<[u8; MASTER_KEY_LEN], VaultError> {
  if let Some(k) = cache.get(key_id) {
    return Ok(k);
  }
  let acct = keyring_account(key_id);
  match keyring.get(VAULT_KEYRING_SERVICE, &acct) {
    Ok(raw) => {
      let key = decode_master_key(&raw)?;
      cache.put(key_id, key);
      Ok(key)
    }
    Err(KeyringError::NotFound) => {
      let key = generate_master_key()?;
      let encoded = BASE64.encode(key);
      keyring.set(VAULT_KEYRING_SERVICE, &acct, &encoded)?;
      // Verify the keyring actually persisted and returns the key before any file is encrypted with it
      let read_back = keyring.get(VAULT_KEYRING_SERVICE, &acct)?;
      if decode_master_key(&read_back)? != key {
        return Err(VaultError::Crypto("OS keyring round-trip verification mismatch".into()));
      }
      cache.put(key_id, key);
      Ok(key)
    }
    Err(e) => Err(VaultError::Keyring(e)),
  }
}

/// Parse raw `secrets.json` bytes, decrypting via `keyring` when an `$acpiraVault` envelope is present.
pub fn decode_vault_bytes(raw: &[u8], keyring: &dyn KeyringStore, cache: &KeyCache) -> VaultReadOutcome {
  let value = match serde_json::from_slice::<Value>(raw) {
    Ok(v) => v,
    Err(e) => return VaultReadOutcome::Corrupt(e.to_string()),
  };
  let Value::Object(map) = value else {
    return VaultReadOutcome::Corrupt("not an object".into());
  };
  let Some(env_val) = map.get(VAULT_ENVELOPE_KEY) else {
    return VaultReadOutcome::Plain(map.into_iter().filter(|(_, v)| v.is_string()).collect());
  };
  let env: VaultEnvelope = match serde_json::from_value(env_val.clone()) {
    Ok(e) => e,
    Err(e) => return VaultReadOutcome::Corrupt(format!("invalid vault envelope: {e}")),
  };
  let cached = cache.get(&env.key_id).is_some();
  let key = match load_key(&env.key_id, keyring, cache) {
    Ok(k) => k,
    Err(e) => return VaultReadOutcome::Locked(e.to_string()),
  };
  match decrypt_envelope(&env, &key) {
    Ok(data) => VaultReadOutcome::Encrypted { data, key_id: env.key_id },
    Err(first_err) if cached => {
      // Another host may have replaced the key in the keyring; evict cache and try once more
      cache.evict(&env.key_id);
      match load_key(&env.key_id, keyring, cache).and_then(|fresh| decrypt_envelope(&env, &fresh)) {
        Ok(data) => VaultReadOutcome::Encrypted { data, key_id: env.key_id },
        Err(e) => VaultReadOutcome::Locked(format!("{first_err}; retry failed: {e}")),
      }
    }
    Err(e) => VaultReadOutcome::Locked(e.to_string()),
  }
}

/// Read `secrets.json` synchronously (used by `acpira-agent` and blocking helpers).
pub fn read_vault_sync(file: &Path, keyring: &dyn KeyringStore, cache: &KeyCache) -> VaultReadOutcome {
  match std::fs::read(file) {
    Ok(raw) => decode_vault_bytes(&raw, keyring, cache),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => VaultReadOutcome::Missing,
    Err(e) => VaultReadOutcome::Io(e),
  }
}

/// Encode `table` according to `mode`. `existing_key_id` is `Some(id)` when the existing file on disk was already
/// encrypted (prevents `auto` mode from silently downgrading an encrypted vault to plaintext if the keyring locks).
pub fn encode_vault_bytes(
  table: &Map<String, Value>,
  file: &Path,
  mode: SecretsStoreMode,
  existing_key_id: Option<&str>,
  keyring: &dyn KeyringStore,
  cache: &KeyCache,
) -> Result<Vec<u8>, VaultError> {
  match mode {
    SecretsStoreMode::File => Ok(serde_json::to_vec_pretty(table)?),
    SecretsStoreMode::Keyring => {
      let key_id = existing_key_id.map(str::to_owned).unwrap_or_else(|| key_id_for_path(file));
      let key = ensure_master_key(&key_id, keyring, cache)?;
      encrypt_table(table, &key_id, &key)
    }
    SecretsStoreMode::Auto => {
      let key_id = existing_key_id.map(str::to_owned).unwrap_or_else(|| key_id_for_path(file));
      match ensure_master_key(&key_id, keyring, cache) {
        Ok(key) => encrypt_table(table, &key_id, &key),
        Err(e) if existing_key_id.is_some() => Err(e),
        Err(_) => Ok(serde_json::to_vec_pretty(table)?),
      }
    }
  }
}

/// Prepare the bytes to write when switching `secretsStore` to `target`, plus an optional keyring `keyId` to remove
/// after the file write succeeds (when migrating back to plaintext `File`).
pub enum MigrationPlan {
  /// No file rewrite needed (already in the desired format, or file absent); optional key_id to delete if switching to File.
  NoFileChange { delete_key_id: Option<String> },
  /// Rewrite `secrets.json` atomically with `bytes`; if `delete_key_id` is set, remove it from keyring after the rewrite.
  Rewrite { bytes: Vec<u8>, delete_key_id: Option<String> },
}

pub fn plan_migration(
  file: &Path,
  raw: Option<&[u8]>,
  target: SecretsStoreMode,
  keyring: &dyn KeyringStore,
  cache: &KeyCache,
) -> Result<MigrationPlan, VaultError> {
  let state = match raw {
    Some(b) => decode_vault_bytes(b, keyring, cache),
    None => VaultReadOutcome::Missing,
  };
  match target {
    SecretsStoreMode::Keyring => {
      keyring.probe()?;
      let key_id = match &state {
        VaultReadOutcome::Encrypted { key_id, .. } => key_id.clone(),
        _ => key_id_for_path(file),
      };
      let key = ensure_master_key(&key_id, keyring, cache)?;
      match state {
        VaultReadOutcome::Missing => Ok(MigrationPlan::NoFileChange { delete_key_id: None }),
        VaultReadOutcome::Encrypted { .. } => Ok(MigrationPlan::NoFileChange { delete_key_id: None }),
        VaultReadOutcome::Plain(map) => Ok(MigrationPlan::Rewrite { bytes: encrypt_table(&map, &key_id, &key)?, delete_key_id: None }),
        VaultReadOutcome::Locked(why) => Err(VaultError::Crypto(why)),
        VaultReadOutcome::Corrupt(why) => Err(VaultError::Corrupt(why)),
        VaultReadOutcome::Io(e) => Err(VaultError::Io(e)),
      }
    }
    SecretsStoreMode::Auto => match state {
      VaultReadOutcome::Locked(why) => Err(VaultError::Crypto(why)),
      VaultReadOutcome::Corrupt(why) => Err(VaultError::Corrupt(why)),
      VaultReadOutcome::Io(e) => Err(VaultError::Io(e)),
      VaultReadOutcome::Missing | VaultReadOutcome::Encrypted { .. } => Ok(MigrationPlan::NoFileChange { delete_key_id: None }),
      VaultReadOutcome::Plain(map) => {
        if keyring.probe().is_err() {
          return Ok(MigrationPlan::NoFileChange { delete_key_id: None });
        }
        let key_id = key_id_for_path(file);
        match ensure_master_key(&key_id, keyring, cache) {
          Ok(key) => Ok(MigrationPlan::Rewrite { bytes: encrypt_table(&map, &key_id, &key)?, delete_key_id: None }),
          Err(_) => Ok(MigrationPlan::NoFileChange { delete_key_id: None }),
        }
      }
    },
    SecretsStoreMode::File => match state {
      VaultReadOutcome::Locked(why) => Err(VaultError::Crypto(why)),
      VaultReadOutcome::Corrupt(why) => Err(VaultError::Corrupt(why)),
      VaultReadOutcome::Io(e) => Err(VaultError::Io(e)),
      VaultReadOutcome::Missing | VaultReadOutcome::Plain(_) => {
        Ok(MigrationPlan::NoFileChange { delete_key_id: Some(key_id_for_path(file)) })
      }
      VaultReadOutcome::Encrypted { data, key_id } => {
        Ok(MigrationPlan::Rewrite { bytes: serde_json::to_vec_pretty(&data)?, delete_key_id: Some(key_id) })
      }
    },
  }
}

/// Remove a vault master key from both the in-memory cache and the OS keyring (best-effort after decrypting to `File`).
pub fn cleanup_master_key(key_id: &str, keyring: &dyn KeyringStore, cache: &KeyCache) {
  cache.evict(key_id);
  let _ = keyring.delete(VAULT_KEYRING_SERVICE, &keyring_account(key_id));
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::keyring::MemoryKeyring;

  fn table(pairs: &[(&str, &str)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), Value::from(*v))).collect()
  }

  #[test]
  fn keyring_mode_encrypts_and_decrypts_without_plaintext_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets.json");
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("acpira.provider.openai", "sk-secret-123"), ("acpira.web.jina", "jina-456")]);

    let bytes = encode_vault_bytes(&data, &file, SecretsStoreMode::Keyring, None, &kr, &cache).unwrap();
    let raw_text = String::from_utf8(bytes.clone()).unwrap();
    assert!(!raw_text.contains("sk-secret-123"), "ciphertext must not leak plaintext key");
    assert!(!raw_text.contains("jina-456"));
    assert!(raw_text.contains(VAULT_ENVELOPE_KEY));

    // Fresh cache still decrypts through the OS keyring
    let fresh_cache = KeyCache::new();
    match decode_vault_bytes(&bytes, &kr, &fresh_cache) {
      VaultReadOutcome::Encrypted { data: out, key_id } => {
        assert_eq!(out, data);
        assert_eq!(key_id, key_id_for_path(&file));
      }
      other => panic!("expected Encrypted, got {other:?}"),
    }

    // Tampered ciphertext or locked keyring reports Locked, never Corrupt
    kr.set_fault(Some(KeyringError::Locked));
    let locked_cache = KeyCache::new();
    assert!(matches!(decode_vault_bytes(&bytes, &kr, &locked_cache), VaultReadOutcome::Locked(_)));
  }

  #[test]
  fn keyring_mode_refuses_plaintext_fallback_while_auto_falls_back_only_when_unencrypted() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets.json");
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("acpira.provider.a", "sk-a")]);

    kr.set_fault(Some(KeyringError::Unavailable("headless".into())));
    assert!(encode_vault_bytes(&data, &file, SecretsStoreMode::Keyring, None, &kr, &cache).is_err());

    // Auto falls back to plaintext when no encrypted vault exists yet
    let plain = encode_vault_bytes(&data, &file, SecretsStoreMode::Auto, None, &kr, &cache).unwrap();
    assert!(String::from_utf8(plain).unwrap().contains("sk-a"));

    // Once encrypted, Auto refuses to silently downgrade to plaintext when the keyring becomes unavailable
    assert!(encode_vault_bytes(&data, &file, SecretsStoreMode::Auto, Some("existing-id"), &kr, &cache).is_err());
  }

  #[test]
  fn migration_round_trips_between_file_and_keyring() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets.json");
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("acpira.provider.ds", "sk-ds")]);
    let plain = serde_json::to_vec_pretty(&data).unwrap();

    // file -> keyring encrypts
    let enc_bytes = match plan_migration(&file, Some(&plain), SecretsStoreMode::Keyring, &kr, &cache).unwrap() {
      MigrationPlan::Rewrite { bytes, delete_key_id } => {
        assert_eq!(delete_key_id, None);
        bytes
      }
      MigrationPlan::NoFileChange { .. } => panic!("expected rewrite"),
    };
    assert!(!String::from_utf8_lossy(&enc_bytes).contains("sk-ds"));
    let kid = key_id_for_path(&file);
    assert!(kr.contains(VAULT_KEYRING_SERVICE, &keyring_account(&kid)));

    // keyring -> file fails while locked
    kr.set_fault(Some(KeyringError::Locked));
    let locked_cache = KeyCache::new();
    assert!(plan_migration(&file, Some(&enc_bytes), SecretsStoreMode::File, &kr, &locked_cache).is_err());

    // keyring -> file succeeds once unlocked and schedules master key cleanup
    kr.set_fault(None);
    let (plain_again, del_id) = match plan_migration(&file, Some(&enc_bytes), SecretsStoreMode::File, &kr, &locked_cache).unwrap() {
      MigrationPlan::Rewrite { bytes, delete_key_id } => (bytes, delete_key_id),
      MigrationPlan::NoFileChange { .. } => panic!("expected rewrite"),
    };
    assert_eq!(serde_json::from_slice::<Map<String, Value>>(&plain_again).unwrap(), data);
    let del_id = del_id.unwrap();
    cleanup_master_key(&del_id, &kr, &locked_cache);
    assert!(!kr.contains(VAULT_KEYRING_SERVICE, &keyring_account(&del_id)));
  }

  #[test]
  fn aad_binds_ciphertext_to_key_id() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets.json");
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("k", "v")]);
    let bytes = encode_vault_bytes(&data, &file, SecretsStoreMode::Keyring, None, &kr, &cache).unwrap();
    let key = kr.get(VAULT_KEYRING_SERVICE, &keyring_account(&key_id_for_path(&file))).unwrap();
    // Put the same key under a different keyId and rewrite keyId in the envelope: AAD mismatch must fail decryption
    kr.insert(VAULT_KEYRING_SERVICE, &keyring_account("0000000000000000"), &key);
    let mut v: Value = serde_json::from_slice(&bytes).unwrap();
    v[VAULT_ENVELOPE_KEY]["keyId"] = Value::from("0000000000000000");
    let tampered = serde_json::to_vec(&v).unwrap();
    assert!(matches!(decode_vault_bytes(&tampered, &kr, &KeyCache::new()), VaultReadOutcome::Locked(_)));
  }
}
