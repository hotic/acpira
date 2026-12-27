//! Encrypted-or-plaintext `secrets.json` format shared by `acpira-host` and `acpira-agent`.
//!
//! Plaintext mode (`file`, the default) stores a flat JSON string table. Keyring mode (`keyring`) stores a
//! self-describing AES-256-GCM envelope (`["$acpiraVault", { version, alg, keyId, nonce, ciphertext }]`) whose random
//! 256-bit master key lives in the OS keyring under `Acpira Vault` / `vault|<keyId>`. Top-level array framing ensures
//! older Acpira builds treat an encrypted vault as unreadable rather than an empty object and never silently overwrite it.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::keyring::{KeyringError, KeyringStore};

/// Sentinel tag marking an encrypted vault envelope (in `["$acpiraVault", { ... }]` or legacy `{ "$acpiraVault": { ... } }`).
pub const VAULT_ENVELOPE_KEY: &str = "$acpiraVault";
/// OS keyring service name for Acpira's per-vault master keys.
pub const VAULT_KEYRING_SERVICE: &str = "Acpira Vault";

const VAULT_VERSION: u8 = 1;
const VAULT_ALG: &str = "aes-256-gcm";
const MASTER_KEY_LEN: usize = 32;
const KEY_ID_BYTES: usize = 16;

/// How `secrets.json` is stored at rest (`acpira.secretsStore`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretsStoreMode {
  /// Plaintext JSON table (`0o600` on Unix).
  #[default]
  File,
  /// Encrypted with an OS keyring master key; fails rather than falling back to plaintext.
  Keyring,
}

impl SecretsStoreMode {
  pub fn parse(raw: &str) -> Self {
    match raw {
      "keyring" => Self::Keyring,
      _ => Self::File,
    }
  }

  pub fn as_str(self) -> &'static str {
    match self {
      Self::File => "file",
      Self::Keyring => "keyring",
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

/// Fast pre-check for whether raw `secrets.json` bytes appear to contain an encrypted vault envelope.
pub fn looks_like_vault_bytes(raw: &[u8]) -> bool {
  raw.windows(VAULT_ENVELOPE_KEY.len()).any(|w| w == VAULT_ENVELOPE_KEY.as_bytes())
}

/// Generate a fresh random 32-hex-char identifier for a newly created encrypted vault so separate migrations or copied
/// data directories never collide on the same OS keyring slot.
fn generate_key_id() -> Result<String, VaultError> {
  let rng = SystemRandom::new();
  let mut bytes = [0u8; KEY_ID_BYTES];
  rng.fill(&mut bytes).map_err(|_| VaultError::Crypto("system RNG failed".into()))?;
  use std::fmt::Write;
  let mut hex = String::with_capacity(KEY_ID_BYTES * 2);
  for b in bytes {
    let _ = write!(&mut hex, "{b:02x}");
  }
  Ok(hex)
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
  let root = Value::Array(vec![Value::String(VAULT_ENVELOPE_KEY.to_owned()), serde_json::to_value(env)?]);
  Ok(serde_json::to_vec_pretty(&root)?)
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
  load_key_uncached(key_id, keyring, cache)
}

/// Read `key_id` directly from the OS keyring (bypassing in-memory cache) to prove the key is actually persisted.
fn load_key_uncached(key_id: &str, keyring: &dyn KeyringStore, cache: &KeyCache) -> Result<[u8; MASTER_KEY_LEN], VaultError> {
  let raw = keyring.get(VAULT_KEYRING_SERVICE, &keyring_account(key_id))?;
  let key = decode_master_key(&raw)?;
  cache.put(key_id, key);
  Ok(key)
}

/// Create a fresh random master key under a fresh random `keyId`, store it in the OS keyring, and verify a round-trip
/// read directly from the keyring before any file is encrypted with it.
fn create_verified_master_key(keyring: &dyn KeyringStore, cache: &KeyCache) -> Result<(String, [u8; MASTER_KEY_LEN]), VaultError> {
  let key_id = generate_key_id()?;
  let acct = keyring_account(&key_id);
  let key = generate_master_key()?;
  let encoded = BASE64.encode(key);
  keyring.set(VAULT_KEYRING_SERVICE, &acct, &encoded)?;
  let read_back = keyring.get(VAULT_KEYRING_SERVICE, &acct)?;
  if decode_master_key(&read_back)? != key {
    return Err(VaultError::Crypto("OS keyring round-trip verification mismatch".into()));
  }
  cache.put(&key_id, key);
  Ok((key_id, key))
}

fn extract_envelope(value: Value) -> Result<Option<VaultEnvelope>, String> {
  match value {
    Value::Array(items) => {
      if items.len() == 2 && items.first().and_then(Value::as_str) == Some(VAULT_ENVELOPE_KEY) {
        let env: VaultEnvelope = serde_json::from_value(items[1].clone()).map_err(|e| format!("invalid vault envelope: {e}"))?;
        Ok(Some(env))
      } else {
        Err("not an object".into())
      }
    }
    Value::Object(map) => match map.get(VAULT_ENVELOPE_KEY) {
      Some(env_val) => {
        let env: VaultEnvelope = serde_json::from_value(env_val.clone()).map_err(|e| format!("invalid vault envelope: {e}"))?;
        Ok(Some(env))
      }
      None => Ok(None),
    },
    _ => Err("not an object".into()),
  }
}

/// Parse raw `secrets.json` bytes, decrypting via `keyring` when an `$acpiraVault` envelope is present.
pub fn decode_vault_bytes(raw: &[u8], keyring: &dyn KeyringStore, cache: &KeyCache) -> VaultReadOutcome {
  let value = match serde_json::from_slice::<Value>(raw) {
    Ok(v) => v,
    Err(e) => return VaultReadOutcome::Corrupt(e.to_string()),
  };
  let env = match extract_envelope(value.clone()) {
    Ok(Some(env)) => env,
    Ok(None) => match value {
      Value::Object(map) => return VaultReadOutcome::Plain(map.into_iter().filter(|(_, v)| v.is_string()).collect()),
      _ => return VaultReadOutcome::Corrupt("not an object".into()),
    },
    Err(why) => return VaultReadOutcome::Corrupt(why),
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

/// Encode `table` according to `mode`.
///
/// Security invariant: when `existing_key_id` is `Some(id)` (the file on disk was already encrypted), ordinary writes
/// ALWAYS keep it encrypted regardless of `mode` (even `SecretsStoreMode::File`); only an explicit [`plan_migration`]
/// to `File` may decrypt back to plaintext.
pub fn encode_vault_bytes(
  table: &Map<String, Value>,
  mode: SecretsStoreMode,
  existing_key_id: Option<&str>,
  keyring: &dyn KeyringStore,
  cache: &KeyCache,
) -> Result<Vec<u8>, VaultError> {
  if let Some(key_id) = existing_key_id {
    let key = load_key(key_id, keyring, cache)?;
    return encrypt_table(table, key_id, &key);
  }
  match mode {
    SecretsStoreMode::File => Ok(serde_json::to_vec_pretty(table)?),
    SecretsStoreMode::Keyring => {
      keyring.probe()?;
      let (key_id, key) = create_verified_master_key(keyring, cache)?;
      encrypt_table(table, &key_id, &key)
    }
  }
}

/// Prepare the bytes to write when explicitly switching `secretsStore` to `target`.
///
/// Old OS keyring master keys are intentionally retained when migrating back to plaintext `File` so concurrent engines,
/// rollbacks, or copied data directories can never be stranded with an unrecoverable ciphertext.
pub enum MigrationPlan {
  /// No file rewrite needed (already in the desired format).
  NoFileChange,
  /// Rewrite `secrets.json` atomically with these bytes.
  Rewrite(Vec<u8>),
}

pub fn plan_migration(
  raw: Option<&[u8]>,
  target: SecretsStoreMode,
  keyring: &dyn KeyringStore,
  cache: &KeyCache,
) -> Result<MigrationPlan, VaultError> {
  // Always inspect existing file state before creating or modifying any OS keyring entries
  let state = match raw {
    Some(b) => decode_vault_bytes(b, keyring, cache),
    None => VaultReadOutcome::Missing,
  };
  match state {
    VaultReadOutcome::Locked(why) => return Err(VaultError::Crypto(why)),
    VaultReadOutcome::Corrupt(why) => return Err(VaultError::Corrupt(why)),
    VaultReadOutcome::Io(e) => return Err(VaultError::Io(e)),
    VaultReadOutcome::Missing | VaultReadOutcome::Plain(_) | VaultReadOutcome::Encrypted { .. } => {}
  }

  match target {
    SecretsStoreMode::Keyring => {
      keyring.probe()?;
      match state {
        VaultReadOutcome::Encrypted { key_id, .. } => {
          // Prove the key is still persisted in the OS keyring rather than only in our process-local cache
          load_key_uncached(&key_id, keyring, cache)?;
          Ok(MigrationPlan::NoFileChange)
        }
        VaultReadOutcome::Missing => {
          let (key_id, key) = create_verified_master_key(keyring, cache)?;
          Ok(MigrationPlan::Rewrite(encrypt_table(&Map::new(), &key_id, &key)?))
        }
        VaultReadOutcome::Plain(map) => {
          let (key_id, key) = create_verified_master_key(keyring, cache)?;
          Ok(MigrationPlan::Rewrite(encrypt_table(&map, &key_id, &key)?))
        }
        VaultReadOutcome::Locked(_) | VaultReadOutcome::Corrupt(_) | VaultReadOutcome::Io(_) => {
          Err(VaultError::Crypto("unexpected unreadable vault state".into()))
        }
      }
    }
    SecretsStoreMode::File => match state {
      VaultReadOutcome::Missing | VaultReadOutcome::Plain(_) => Ok(MigrationPlan::NoFileChange),
      VaultReadOutcome::Encrypted { data, .. } => Ok(MigrationPlan::Rewrite(serde_json::to_vec_pretty(&data)?)),
      VaultReadOutcome::Locked(_) | VaultReadOutcome::Corrupt(_) | VaultReadOutcome::Io(_) => {
        Err(VaultError::Crypto("unexpected unreadable vault state".into()))
      }
    },
  }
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
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("acpira.provider.openai", "sk-secret-123"), ("acpira.web.jina", "jina-456")]);

    let bytes = encode_vault_bytes(&data, SecretsStoreMode::Keyring, None, &kr, &cache).unwrap();
    let raw_text = String::from_utf8(bytes.clone()).unwrap();
    assert!(!raw_text.contains("sk-secret-123"), "ciphertext must not leak plaintext key");
    assert!(!raw_text.contains("jina-456"));
    assert!(raw_text.contains(VAULT_ENVELOPE_KEY));
    // Top-level array ensures older Acpira builds cannot mistake the vault for an empty JSON object
    let parsed: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(parsed.is_array(), "envelope must be a JSON array");

    // Fresh cache still decrypts through the OS keyring
    let fresh_cache = KeyCache::new();
    let key_id = match decode_vault_bytes(&bytes, &kr, &fresh_cache) {
      VaultReadOutcome::Encrypted { data: out, key_id } => {
        assert_eq!(out, data);
        assert_eq!(key_id.len(), 32);
        key_id
      }
      other => panic!("expected Encrypted, got {other:?}"),
    };

    // Legacy object envelope `{ "$acpiraVault": { ... } }` also decodes seamlessly
    let legacy_obj = serde_json::json!({ VAULT_ENVELOPE_KEY: parsed[1] });
    let legacy_bytes = serde_json::to_vec(&legacy_obj).unwrap();
    match decode_vault_bytes(&legacy_bytes, &kr, &KeyCache::new()) {
      VaultReadOutcome::Encrypted { data: out, key_id: got_id } => {
        assert_eq!(out, data);
        assert_eq!(got_id, key_id);
      }
      other => panic!("expected legacy envelope to decrypt, got {other:?}"),
    }

    // Tampered ciphertext or locked keyring reports Locked, never Corrupt
    kr.set_fault(Some(KeyringError::Locked));
    let locked_cache = KeyCache::new();
    assert!(matches!(decode_vault_bytes(&bytes, &kr, &locked_cache), VaultReadOutcome::Locked(_)));
  }

  #[test]
  fn ordinary_writes_never_downgrade_encrypted_vault_even_in_file_mode() {
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("acpira.provider.a", "sk-a")]);
    let enc = encode_vault_bytes(&data, SecretsStoreMode::Keyring, None, &kr, &cache).unwrap();
    let key_id = match decode_vault_bytes(&enc, &kr, &KeyCache::new()) {
      VaultReadOutcome::Encrypted { key_id, .. } => key_id,
      other => panic!("expected Encrypted, got {other:?}"),
    };

    // Another vault instance still in File mode updates a key: existing_key_id preserves encryption
    let updated = table(&[("acpira.provider.a", "sk-a"), ("acpira.provider.b", "sk-b")]);
    let written = encode_vault_bytes(&updated, SecretsStoreMode::File, Some(&key_id), &kr, &KeyCache::new()).unwrap();
    assert!(!String::from_utf8_lossy(&written).contains("sk-b"));
    match decode_vault_bytes(&written, &kr, &KeyCache::new()) {
      VaultReadOutcome::Encrypted { data: out, key_id: got } => {
        assert_eq!(out, updated);
        assert_eq!(got, key_id);
      }
      other => panic!("expected Encrypted, got {other:?}"),
    }
  }

  #[test]
  fn keyring_mode_refuses_plaintext_fallback_on_any_keyring_error() {
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("acpira.provider.a", "sk-a")]);

    for fault in [KeyringError::Unavailable("headless".into()), KeyringError::Locked, KeyringError::Denied] {
      kr.set_fault(Some(fault));
      assert!(encode_vault_bytes(&data, SecretsStoreMode::Keyring, None, &kr, &cache).is_err());
      assert!(encode_vault_bytes(&data, SecretsStoreMode::Keyring, Some("existing-id"), &kr, &cache).is_err());
    }
  }

  #[test]
  fn migration_uses_fresh_key_ids_retains_old_keys_and_checks_state_before_creating_keys() {
    let kr = MemoryKeyring::new();
    let cache_a = KeyCache::new();
    let cache_b = KeyCache::new();
    let data = table(&[("acpira.provider.ds", "sk-ds")]);
    let plain = serde_json::to_vec_pretty(&data).unwrap();

    // file -> keyring encrypts with fresh random keyId #1
    let enc1 = match plan_migration(Some(&plain), SecretsStoreMode::Keyring, &kr, &cache_a).unwrap() {
      MigrationPlan::Rewrite(bytes) => bytes,
      MigrationPlan::NoFileChange => panic!("expected rewrite"),
    };
    let kid1 = match decode_vault_bytes(&enc1, &kr, &cache_b) {
      VaultReadOutcome::Encrypted { key_id, .. } => key_id,
      other => panic!("expected Encrypted, got {other:?}"),
    };
    assert!(kr.contains(VAULT_KEYRING_SERVICE, &keyring_account(&kid1)));

    // keyring -> file fails while locked; attempting -> keyring while locked does NOT create a new key
    kr.set_fault(Some(KeyringError::Locked));
    let locked_cache = KeyCache::new();
    assert!(plan_migration(Some(&enc1), SecretsStoreMode::File, &kr, &locked_cache).is_err());
    assert!(plan_migration(Some(&enc1), SecretsStoreMode::Keyring, &kr, &locked_cache).is_err());

    // Corrupt file fails before creating any master key
    kr.set_fault(None);
    assert!(plan_migration(Some(b"{corrupt"), SecretsStoreMode::Keyring, &kr, &KeyCache::new()).is_err());

    // keyring -> file restores plaintext and keeps kid1 in OS keyring so copies/rollbacks still decrypt
    let plain_again = match plan_migration(Some(&enc1), SecretsStoreMode::File, &kr, &cache_a).unwrap() {
      MigrationPlan::Rewrite(bytes) => bytes,
      MigrationPlan::NoFileChange => panic!("expected rewrite"),
    };
    assert_eq!(serde_json::from_slice::<Map<String, Value>>(&plain_again).unwrap(), data);
    assert!(kr.contains(VAULT_KEYRING_SERVICE, &keyring_account(&kid1)));
    assert!(matches!(decode_vault_bytes(&enc1, &kr, &KeyCache::new()), VaultReadOutcome::Encrypted { .. }));

    // Re-encrypting from engine B allocates a brand-new keyId #2 persisted in OS keyring (never stale cache)
    let enc2 = match plan_migration(Some(&plain_again), SecretsStoreMode::Keyring, &kr, &cache_b).unwrap() {
      MigrationPlan::Rewrite(bytes) => bytes,
      MigrationPlan::NoFileChange => panic!("expected rewrite"),
    };
    let kid2 = match decode_vault_bytes(&enc2, &kr, &KeyCache::new()) {
      VaultReadOutcome::Encrypted { data: out, key_id } => {
        assert_eq!(out, data);
        key_id
      }
      other => panic!("expected Encrypted, got {other:?}"),
    };
    assert_ne!(kid1, kid2);

    // Switching empty directory (Missing) to Keyring writes an encrypted empty vault immediately
    let empty_enc = match plan_migration(None, SecretsStoreMode::Keyring, &kr, &KeyCache::new()).unwrap() {
      MigrationPlan::Rewrite(bytes) => bytes,
      MigrationPlan::NoFileChange => panic!("expected encrypted empty vault"),
    };
    assert!(matches!(decode_vault_bytes(&empty_enc, &kr, &KeyCache::new()), VaultReadOutcome::Encrypted { data, .. } if data.is_empty()));
  }

  #[test]
  fn aad_binds_ciphertext_to_key_id() {
    let kr = MemoryKeyring::new();
    let cache = KeyCache::new();
    let data = table(&[("k", "v")]);
    let bytes = encode_vault_bytes(&data, SecretsStoreMode::Keyring, None, &kr, &cache).unwrap();
    let mut v: Value = serde_json::from_slice(&bytes).unwrap();
    let orig_id = v[1]["keyId"].as_str().unwrap().to_owned();
    let key = kr.get(VAULT_KEYRING_SERVICE, &keyring_account(&orig_id)).unwrap();
    // Put the same key under a different keyId and rewrite keyId in the envelope: AAD mismatch must fail decryption
    kr.insert(VAULT_KEYRING_SERVICE, &keyring_account("0000000000000000"), &key);
    v[1]["keyId"] = Value::from("0000000000000000");
    let tampered = serde_json::to_vec(&v).unwrap();
    assert!(matches!(decode_vault_bytes(&tampered, &kr, &KeyCache::new()), VaultReadOutcome::Locked(_)));
  }
}
