//! OS keyring access for Acpira's vault master key and CLI logins (macOS Keychain via `/usr/bin/security`, Windows
//! Credential Manager via `windows-sys`, Linux desktop Secret Service via `secret-tool`). Built with zero C/D-Bus link
//! dependencies so static musl Linux and static CRT Windows release binaries keep building unchanged.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", target_os = "linux"))]
const CMD_TIMEOUT: Duration = Duration::from_secs(10);

/// Why an OS keyring operation did not return a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringError {
  /// The entry does not exist in the keyring.
  NotFound,
  /// The keyring is locked and cannot prompt in this session (e.g. macOS over SSH).
  Locked,
  /// The user denied access or cancelled the OS prompt.
  Denied,
  /// No usable OS keyring is available in this environment (headless Linux, Windows SSH without logon session, etc.).
  Unavailable(String),
}

impl KeyringError {
  pub fn is_unavailable(&self) -> bool {
    matches!(self, Self::Unavailable(_))
  }

  pub fn is_locked_or_denied(&self) -> bool {
    matches!(self, Self::Locked | Self::Denied)
  }
}

impl fmt::Display for KeyringError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::NotFound => f.write_str("keyring item not found"),
      Self::Locked => f.write_str("OS keyring is locked for this session"),
      Self::Denied => f.write_str("OS keyring access was denied"),
      Self::Unavailable(msg) => write!(f, "OS keyring unavailable: {msg}"),
    }
  }
}

impl std::error::Error for KeyringError {}

/// Synchronous OS keyring seam; tests substitute [`MemoryKeyring`] so no test touches the host's real keychain.
pub trait KeyringStore: fmt::Debug + Send + Sync {
  /// Read an entry written by Acpira.
  fn get(&self, service: &str, account: &str) -> Result<String, KeyringError>;
  /// Create or replace an entry written by Acpira.
  fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), KeyringError>;
  /// Remove an entry written by Acpira (succeeds if already absent).
  fn delete(&self, service: &str, account: &str) -> Result<(), KeyringError>;
  /// Check non-interactively whether the OS keyring is usable in this session.
  fn probe(&self) -> Result<(), KeyringError>;

  /// Read an entry written by an external Rust `keyring`-crate CLI (e.g. Codex). On Windows `keyring` names its generic
  /// credential `{account}.{service}` and stores passwords as UTF-16LE; macOS and Linux match [`Self::get`].
  fn get_external_keyring(&self, service: &str, account: &str) -> Result<String, KeyringError> {
    self.get(service, account)
  }

  /// Delete an entry written by an external Rust `keyring`-crate CLI (succeeds if already absent).
  fn delete_external_keyring(&self, service: &str, account: &str) -> Result<(), KeyringError> {
    self.delete(service, account)
  }
}

/// Process-wide default OS keyring handle.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsKeyring;

impl OsKeyring {
  pub fn shared() -> Arc<dyn KeyringStore> {
    static INSTANCE: OnceLock<Arc<dyn KeyringStore>> = OnceLock::new();
    INSTANCE.get_or_init(|| Arc::new(OsKeyring)).clone()
  }
}

impl KeyringStore for OsKeyring {
  fn get(&self, service: &str, account: &str) -> Result<String, KeyringError> {
    platform::get(service, account)
  }

  fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), KeyringError> {
    platform::set(service, account, secret)
  }

  fn delete(&self, service: &str, account: &str) -> Result<(), KeyringError> {
    platform::delete(service, account)
  }

  fn probe(&self) -> Result<(), KeyringError> {
    platform::probe()
  }

  fn get_external_keyring(&self, service: &str, account: &str) -> Result<String, KeyringError> {
    platform::get_external_keyring(service, account)
  }

  fn delete_external_keyring(&self, service: &str, account: &str) -> Result<(), KeyringError> {
    platform::delete_external_keyring(service, account)
  }
}

/// In-memory keyring for unit and integration tests, with injectable fault modes (`Locked`, `Denied`, `Unavailable`).
#[derive(Debug, Default)]
pub struct MemoryKeyring {
  items: parking_lot::Mutex<HashMap<(String, String), String>>,
  fault: parking_lot::Mutex<Option<KeyringError>>,
}

impl MemoryKeyring {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn set_fault(&self, fault: Option<KeyringError>) {
    *self.fault.lock() = fault;
  }

  pub fn insert(&self, service: &str, account: &str, secret: &str) {
    self.items.lock().insert((service.to_owned(), account.to_owned()), secret.to_owned());
  }

  pub fn contains(&self, service: &str, account: &str) -> bool {
    self.items.lock().contains_key(&(service.to_owned(), account.to_owned()))
  }

  fn check_fault(&self) -> Result<(), KeyringError> {
    if let Some(err) = self.fault.lock().clone() {
      return Err(err);
    }
    Ok(())
  }
}

impl KeyringStore for MemoryKeyring {
  fn get(&self, service: &str, account: &str) -> Result<String, KeyringError> {
    self.check_fault()?;
    self.items.lock().get(&(service.to_owned(), account.to_owned())).cloned().ok_or(KeyringError::NotFound)
  }

  fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), KeyringError> {
    self.check_fault()?;
    self.items.lock().insert((service.to_owned(), account.to_owned()), secret.to_owned());
    Ok(())
  }

  fn delete(&self, service: &str, account: &str) -> Result<(), KeyringError> {
    self.check_fault()?;
    self.items.lock().remove(&(service.to_owned(), account.to_owned()));
    Ok(())
  }

  fn probe(&self) -> Result<(), KeyringError> {
    self.check_fault()
  }
}

/// Decode a Windows `CREDENTIALW` blob: `keyring::Entry::set_password` encodes UTF-16LE, whereas `set_secret` and
/// Acpira's own vault entries store UTF-8 bytes directly.
pub fn decode_windows_credential_blob(bytes: &[u8]) -> Option<String> {
  if bytes.is_empty() {
    return Some(String::new());
  }
  if !bytes.contains(&0)
    && let Ok(s) = std::str::from_utf8(bytes)
  {
    return Some(s.to_owned());
  }
  if bytes.len().is_multiple_of(2) {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let trimmed = units.strip_suffix(&[0]).unwrap_or(&units);
    if let Ok(s) = String::from_utf16(trimmed) {
      return Some(s);
    }
  }
  std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/// Decode `/usr/bin/security find-generic-password -w` stdout: macOS prints multi-line or non-ASCII passwords as
/// lowercase hex instead of raw bytes.
pub fn decode_macos_security_password(raw: &str) -> String {
  let trimmed = raw.trim_end_matches(['\r', '\n']);
  if trimmed.len() >= 2 && trimmed.len().is_multiple_of(2) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
    let decoded: Option<Vec<u8>> = trimmed
      .as_bytes()
      .as_chunks::<2>()
      .0
      .iter()
      .map(|pair| {
        let s = std::str::from_utf8(pair).ok()?;
        u8::from_str_radix(s, 16).ok()
      })
      .collect();
    if let Some(bytes) = decoded
      && let Ok(text) = String::from_utf8(bytes)
      && (text.contains('\n') || text.starts_with('{') || !text.is_ascii())
    {
      return text;
    }
  }
  trimmed.to_owned()
}

/// Hex-encode bytes as lowercase ASCII for `/usr/bin/security -i` (`-X <hex>`).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn hex_encode(bytes: &[u8]) -> String {
  use std::fmt::Write;
  let mut out = String::with_capacity(bytes.len() * 2);
  for b in bytes {
    let _ = write!(&mut out, "{b:02x}");
  }
  out
}

/// Spawn a subprocess with optional stdin bytes and a hard timeout, reading stdout and stderr concurrently so large
/// payloads cannot deadlock on full OS pipes.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run_with_timeout(mut cmd: std::process::Command, stdin_bytes: Option<&[u8]>, timeout: Duration) -> Result<std::process::Output, KeyringError> {
  use std::io::{Read, Write};
  use std::process::Stdio;

  cmd.stdin(if stdin_bytes.is_some() { Stdio::piped() } else { Stdio::null() });
  cmd.stdout(Stdio::piped());
  cmd.stderr(Stdio::piped());
  let mut child = cmd.spawn().map_err(|e| KeyringError::Unavailable(e.to_string()))?;

  if let Some(bytes) = stdin_bytes
    && let Some(mut stdin) = child.stdin.take()
  {
    let _ = stdin.write_all(bytes);
    let _ = stdin.flush();
  }

  let stdout_pipe = child.stdout.take();
  let stderr_pipe = child.stderr.take();
  let out_thread = std::thread::spawn(move || {
    let mut buf = Vec::new();
    if let Some(mut r) = stdout_pipe {
      let _ = r.read_to_end(&mut buf);
    }
    buf
  });
  let err_thread = std::thread::spawn(move || {
    let mut buf = Vec::new();
    if let Some(mut r) = stderr_pipe {
      let _ = r.read_to_end(&mut buf);
    }
    buf
  });

  let deadline = Instant::now() + timeout;
  let status = loop {
    match child.try_wait() {
      Ok(Some(status)) => break status,
      Ok(None) => {
        if Instant::now() >= deadline {
          let _ = child.kill();
          let _ = child.wait();
          let _ = out_thread.join();
          let _ = err_thread.join();
          return Err(KeyringError::Unavailable("keyring command timed out".into()));
        }
        std::thread::sleep(Duration::from_millis(10));
      }
      Err(e) => {
        let _ = child.kill();
        let _ = child.wait();
        let _ = out_thread.join();
        let _ = err_thread.join();
        return Err(KeyringError::Unavailable(e.to_string()));
      }
    }
  };
  let stdout = out_thread.join().unwrap_or_default();
  let stderr = err_thread.join().unwrap_or_default();
  Ok(std::process::Output { status, stdout, stderr })
}

#[cfg(target_os = "macos")]
mod platform {
  use super::{CMD_TIMEOUT, KeyringError, decode_macos_security_password, hex_encode, run_with_timeout};
  use std::process::Command;

  const SECURITY: &str = "/usr/bin/security";
  /// errSecInteractionNotAllowed: the login keychain is locked in this security session (e.g. SSH)
  const INTERACTION_NOT_ALLOWED: i32 = 36;
  /// errSecItemNotFound
  const ITEM_NOT_FOUND: i32 = 44;
  /// errSecUserCanceled
  const USER_CANCELED: i32 = 128;

  fn safe_label(s: &str) -> Result<(), KeyringError> {
    if s.is_empty() || s.bytes().any(|b| b < 0x20 || b == b'"' || b == b'\\') {
      return Err(KeyringError::Unavailable("invalid keyring service or account label".into()));
    }
    Ok(())
  }

  fn map_error(out: &std::process::Output) -> KeyringError {
    match out.status.code() {
      Some(ITEM_NOT_FOUND) => KeyringError::NotFound,
      Some(INTERACTION_NOT_ALLOWED) => KeyringError::Locked,
      Some(USER_CANCELED) => KeyringError::Denied,
      code => {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if err.contains("-25308") || err.contains("interaction is not allowed") {
          KeyringError::Locked
        } else if err.contains("-128") || err.contains("User interaction is not allowed") {
          KeyringError::Denied
        } else if err.contains("-25300") || err.contains("could not be found") {
          KeyringError::NotFound
        } else if !err.is_empty() {
          KeyringError::Unavailable(err)
        } else {
          KeyringError::Unavailable(format!("security exited with {code:?}"))
        }
      }
    }
  }

  pub(super) fn get(service: &str, account: &str) -> Result<String, KeyringError> {
    let mut cmd = Command::new(SECURITY);
    cmd.args(["find-generic-password", "-s", service, "-a", account, "-w"]);
    let out = run_with_timeout(cmd, None, CMD_TIMEOUT)?;
    if !out.status.success() {
      return Err(map_error(&out));
    }
    Ok(decode_macos_security_password(&String::from_utf8_lossy(&out.stdout)))
  }

  /// Writes via `/usr/bin/security -i` over stdin (`-X <hex>`) so the secret never appears on process argv.
  pub(super) fn set(service: &str, account: &str, secret: &str) -> Result<(), KeyringError> {
    safe_label(service)?;
    safe_label(account)?;
    let hex = hex_encode(secret.as_bytes());
    let line = format!("add-generic-password -U -s \"{service}\" -a \"{account}\" -X {hex}\n");
    let mut cmd = Command::new(SECURITY);
    cmd.arg("-i");
    let out = run_with_timeout(cmd, Some(line.as_bytes()), CMD_TIMEOUT)?;
    if !out.status.success() {
      return Err(map_error(&out));
    }
    Ok(())
  }

  pub(super) fn delete(service: &str, account: &str) -> Result<(), KeyringError> {
    let mut cmd = Command::new(SECURITY);
    cmd.args(["delete-generic-password", "-s", service, "-a", account]);
    let out = run_with_timeout(cmd, None, CMD_TIMEOUT)?;
    if out.status.success() {
      return Ok(());
    }
    match map_error(&out) {
      KeyringError::NotFound => Ok(()),
      other => Err(other),
    }
  }

  pub(super) fn probe() -> Result<(), KeyringError> {
    let mut def_cmd = Command::new(SECURITY);
    def_cmd.arg("default-keychain");
    let def = run_with_timeout(def_cmd, None, CMD_TIMEOUT)?;
    if !def.status.success() {
      return Err(map_error(&def));
    }
    let path = String::from_utf8_lossy(&def.stdout).trim().trim_matches('"').to_owned();
    if path.is_empty() {
      return Err(KeyringError::Unavailable("no default keychain".into()));
    }
    let mut info_cmd = Command::new(SECURITY);
    info_cmd.args(["show-keychain-info", &path]);
    let info = run_with_timeout(info_cmd, None, CMD_TIMEOUT)?;
    if !info.status.success() {
      return Err(map_error(&info));
    }
    Ok(())
  }

  pub(super) fn get_external_keyring(service: &str, account: &str) -> Result<String, KeyringError> {
    get(service, account)
  }

  pub(super) fn delete_external_keyring(service: &str, account: &str) -> Result<(), KeyringError> {
    delete(service, account)
  }
}

#[cfg(windows)]
mod platform {
  use super::{KeyringError, decode_windows_credential_blob};
  use windows_sys::Win32::Foundation::{ERROR_NO_SUCH_LOGON_SESSION, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED, GetLastError};
  use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
  };

  fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
  }

  fn last_error() -> KeyringError {
    // SAFETY: `GetLastError` reads thread-local Win32 error state and has no memory preconditions.
    let code = unsafe { GetLastError() };
    match code {
      ERROR_NOT_FOUND => KeyringError::NotFound,
      ERROR_NO_SUCH_LOGON_SESSION => KeyringError::Unavailable("no Windows logon session for Credential Manager".into()),
      ERROR_NOT_SUPPORTED => KeyringError::Unavailable("Windows Credential Manager not supported in this session".into()),
      other => KeyringError::Unavailable(format!("Windows Credential Manager error {other}")),
    }
  }

  fn read_target(target: &str) -> Result<Vec<u8>, KeyringError> {
    let name = wide(target);
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated and outlives `CredReadW`; on non-zero return `cred` is allocated by Windows and
    // freed with `CredFree` after copying `CredentialBlobSize` bytes.
    unsafe {
      if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) == 0 || cred.is_null() {
        return Err(last_error());
      }
      let c = &*cred;
      let blob = if c.CredentialBlob.is_null() {
        Vec::new()
      } else {
        std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
      };
      CredFree(cred.cast());
      Ok(blob)
    }
  }

  fn write_target(target: &str, user: &str, bytes: &[u8]) -> Result<(), KeyringError> {
    let Ok(blob_len) = u32::try_from(bytes.len()) else {
      return Err(KeyringError::Unavailable("credential payload too large".into()));
    };
    let mut target_w = wide(target);
    let mut user_w = wide(user);
    let mut blob = bytes.to_vec();
    let cred = CREDENTIALW {
      Flags: 0,
      Type: CRED_TYPE_GENERIC,
      TargetName: target_w.as_mut_ptr(),
      Comment: std::ptr::null_mut(),
      LastWritten: windows_sys::Win32::Foundation::FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
      CredentialBlobSize: blob_len,
      CredentialBlob: blob.as_mut_ptr(),
      Persist: CRED_PERSIST_LOCAL_MACHINE,
      AttributeCount: 0,
      Attributes: std::ptr::null_mut(),
      TargetAlias: std::ptr::null_mut(),
      UserName: user_w.as_mut_ptr(),
    };
    // SAFETY: `target_w`, `user_w`, and `blob` remain valid for the duration of `CredWriteW`.
    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok == 0 { Err(last_error()) } else { Ok(()) }
  }

  fn delete_target(target: &str) -> Result<(), KeyringError> {
    let name = wide(target);
    // SAFETY: `name` is NUL-terminated and outlives `CredDeleteW`.
    let ok = unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok != 0 {
      return Ok(());
    }
    match last_error() {
      KeyringError::NotFound => Ok(()),
      other => Err(other),
    }
  }

  pub(super) fn get(service: &str, account: &str) -> Result<String, KeyringError> {
    let blob = read_target(&format!("{service}:{account}"))?;
    decode_windows_credential_blob(&blob).ok_or_else(|| KeyringError::Unavailable("invalid credential encoding".into()))
  }

  pub(super) fn set(service: &str, account: &str, secret: &str) -> Result<(), KeyringError> {
    write_target(&format!("{service}:{account}"), account, secret.as_bytes())
  }

  pub(super) fn delete(service: &str, account: &str) -> Result<(), KeyringError> {
    delete_target(&format!("{service}:{account}"))
  }

  pub(super) fn probe() -> Result<(), KeyringError> {
    match read_target("acpira:probe:availability") {
      Ok(_) | Err(KeyringError::NotFound) => Ok(()),
      Err(e) => Err(e),
    }
  }

  pub(super) fn get_external_keyring(service: &str, account: &str) -> Result<String, KeyringError> {
    let blob = match read_target(&format!("{account}.{service}")) {
      Ok(b) => b,
      Err(KeyringError::NotFound) => read_target(&format!("{service}:{account}"))?,
      Err(e) => return Err(e),
    };
    decode_windows_credential_blob(&blob).ok_or_else(|| KeyringError::Unavailable("invalid credential encoding".into()))
  }

  pub(super) fn delete_external_keyring(service: &str, account: &str) -> Result<(), KeyringError> {
    delete_target(&format!("{account}.{service}"))?;
    delete_target(&format!("{service}:{account}"))
  }
}

/// Count matched Secret Service items in `secret-tool search --all` output (`[/org/freedesktop/secrets/...]`).
#[cfg(any(target_os = "linux", test))]
fn count_secret_tool_items(stdout: &str) -> usize {
  stdout.lines().filter(|line| line.starts_with("[/") && line.ends_with(']')).count()
}

#[cfg(target_os = "linux")]
mod platform {
  use super::{CMD_TIMEOUT, KeyringError, count_secret_tool_items, run_with_timeout};
  use std::process::Command;

  fn desktop_session_ready() -> Result<(), KeyringError> {
    let has_dbus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());
    let has_display = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
    if !has_dbus || !has_display {
      return Err(KeyringError::Unavailable("no desktop Secret Service session".into()));
    }
    Ok(())
  }

  fn map_stderr(stderr: &str, fallback: &str) -> KeyringError {
    let low = stderr.to_ascii_lowercase();
    if low.contains("locked") {
      KeyringError::Locked
    } else if low.contains("dismissed") || low.contains("denied") || low.contains("cancel") {
      KeyringError::Denied
    } else if !stderr.trim().is_empty() {
      KeyringError::Unavailable(stderr.trim().to_owned())
    } else {
      KeyringError::Unavailable(fallback.to_owned())
    }
  }

  fn lookup_args(args: &[&str]) -> Result<String, KeyringError> {
    desktop_session_ready()?;
    let mut cmd = Command::new("secret-tool");
    cmd.arg("lookup").args(args);
    let out = run_with_timeout(cmd, None, CMD_TIMEOUT)?;
    if out.status.success() {
      return Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']).to_owned());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.status.code() == Some(1) && stderr.trim().is_empty() {
      return Err(KeyringError::NotFound);
    }
    Err(map_stderr(&stderr, "secret-tool lookup failed"))
  }

  fn clear_args(args: &[&str]) -> Result<(), KeyringError> {
    desktop_session_ready()?;
    let mut cmd = Command::new("secret-tool");
    cmd.arg("clear").args(args);
    let out = run_with_timeout(cmd, None, CMD_TIMEOUT)?;
    if out.status.success() {
      return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.status.code() == Some(1) && stderr.trim().is_empty() {
      return Ok(());
    }
    Err(map_stderr(&stderr, "secret-tool clear failed"))
  }

  pub(super) fn get(service: &str, account: &str) -> Result<String, KeyringError> {
    match lookup_args(&["service", service, "username", account, "target", "default"]) {
      Ok(v) => Ok(v),
      Err(KeyringError::NotFound) => lookup_args(&["service", service, "username", account]),
      Err(e) => Err(e),
    }
  }

  pub(super) fn set(service: &str, account: &str, secret: &str) -> Result<(), KeyringError> {
    desktop_session_ready()?;
    let mut cmd = Command::new("secret-tool");
    cmd.args(["store", "--label", service, "service", service, "username", account, "target", "default"]);
    let out = run_with_timeout(cmd, Some(secret.as_bytes()), CMD_TIMEOUT)?;
    if out.status.success() {
      return Ok(());
    }
    Err(map_stderr(&String::from_utf8_lossy(&out.stderr), "secret-tool store failed"))
  }

  pub(super) fn delete(service: &str, account: &str) -> Result<(), KeyringError> {
    clear_args(&["service", service, "username", account, "target", "default"])?;
    // Only clear legacy untargeted entries if at most one item matches
    let mut cmd = Command::new("secret-tool");
    cmd.args(["search", "--all", "service", service, "username", account]);
    let out = run_with_timeout(cmd, None, CMD_TIMEOUT)?;
    let matches = count_secret_tool_items(&String::from_utf8_lossy(&out.stdout));
    if matches == 1 {
      clear_args(&["service", service, "username", account])?;
    } else if matches > 1 {
      return Err(KeyringError::Unavailable("multiple keyring entries match; refusing broad clear".into()));
    }
    Ok(())
  }

  pub(super) fn probe() -> Result<(), KeyringError> {
    desktop_session_ready()?;
    match lookup_args(&["service", "acpira.probe", "username", "availability", "target", "default"]) {
      Ok(_) | Err(KeyringError::NotFound) => Ok(()),
      Err(e) => Err(e),
    }
  }

  pub(super) fn get_external_keyring(service: &str, account: &str) -> Result<String, KeyringError> {
    // keyring-rs v3 stores target=default; match that first before falling back to older untargeted entries
    match lookup_args(&["service", service, "username", account, "target", "default"]) {
      Ok(v) => Ok(v),
      Err(KeyringError::NotFound) => lookup_args(&["service", service, "username", account]),
      Err(e) => Err(e),
    }
  }

  pub(super) fn delete_external_keyring(service: &str, account: &str) -> Result<(), KeyringError> {
    match lookup_args(&["service", service, "username", account, "target", "default"]) {
      Ok(_) => clear_args(&["service", service, "username", account, "target", "default"]),
      Err(KeyringError::NotFound) => {
        // Refuse broad clear when multiple targets match `service + username`
        let mut cmd = Command::new("secret-tool");
        cmd.args(["search", "--all", "service", service, "username", account]);
        let out = run_with_timeout(cmd, None, CMD_TIMEOUT)?;
        let matches = count_secret_tool_items(&String::from_utf8_lossy(&out.stdout));
        match matches {
          0 => Ok(()),
          1 => clear_args(&["service", service, "username", account]),
          _ => Err(KeyringError::Unavailable("multiple keyring entries match without target=default; refusing to clear".into())),
        }
      }
      Err(e) => Err(e),
    }
  }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod platform {
  use super::KeyringError;

  fn unsupported() -> KeyringError {
    KeyringError::Unavailable("unsupported platform".into())
  }

  pub(super) fn get(_service: &str, _account: &str) -> Result<String, KeyringError> {
    Err(unsupported())
  }

  pub(super) fn set(_service: &str, _account: &str, _secret: &str) -> Result<(), KeyringError> {
    Err(unsupported())
  }

  pub(super) fn delete(_service: &str, _account: &str) -> Result<(), KeyringError> {
    Err(unsupported())
  }

  pub(super) fn probe() -> Result<(), KeyringError> {
    Err(unsupported())
  }

  pub(super) fn get_external_keyring(_service: &str, _account: &str) -> Result<String, KeyringError> {
    Err(unsupported())
  }

  pub(super) fn delete_external_keyring(_service: &str, _account: &str) -> Result<(), KeyringError> {
    Err(unsupported())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn decodes_windows_utf16le_and_utf8_blobs() {
    let json = r#"{"tokens":{"id_token":"abc"}}"#;
    let utf16: Vec<u8> = json.encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert_eq!(decode_windows_credential_blob(&utf16).as_deref(), Some(json));
    let mut utf16_nul = utf16.clone();
    utf16_nul.extend_from_slice(&[0, 0]);
    assert_eq!(decode_windows_credential_blob(&utf16_nul).as_deref(), Some(json));
    assert_eq!(decode_windows_credential_blob(json.as_bytes()).as_deref(), Some(json));
    assert_eq!(decode_windows_credential_blob(b"").as_deref(), Some(""));
  }

  #[test]
  fn decodes_macos_security_plain_and_hex_passwords() {
    let b64 = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
    assert_eq!(decode_macos_security_password(&format!("{b64}\n")), b64);
    let json = "{\"tokens\":{\"id_token\":\"a\"},\"name\":\"测试\"}\n";
    let hex = hex_encode(json.as_bytes());
    assert_eq!(decode_macos_security_password(&format!("{hex}\n")), json);
    // Short pure-hex ASCII tokens that do not decode to JSON/multiline/non-ASCII stay intact
    assert_eq!(decode_macos_security_password("deadbeef\n"), "deadbeef");
  }

  #[test]
  fn memory_keyring_round_trip_and_faults() {
    let kr = MemoryKeyring::new();
    assert_eq!(kr.get("s", "a"), Err(KeyringError::NotFound));
    kr.set("s", "a", "val").unwrap();
    assert_eq!(kr.get("s", "a").unwrap(), "val");
    kr.set_fault(Some(KeyringError::Locked));
    assert_eq!(kr.get("s", "a"), Err(KeyringError::Locked));
    assert_eq!(kr.probe(), Err(KeyringError::Locked));
    kr.set_fault(None);
    kr.delete("s", "a").unwrap();
    assert_eq!(kr.get("s", "a"), Err(KeyringError::NotFound));
  }

  #[test]
  fn counts_secret_tool_search_items() {
    assert_eq!(count_secret_tool_items(""), 0);
    let single = "[/org/freedesktop/secrets/collection/login/1]\nlabel = Codex Auth\nattribute.service = Codex Auth\n";
    assert_eq!(count_secret_tool_items(single), 1);
    let multi = "[/org/freedesktop/secrets/collection/login/1]\nlabel = a\n[/org/freedesktop/secrets/collection/login/2]\nlabel = b\n";
    assert_eq!(count_secret_tool_items(multi), 2);
  }
}
