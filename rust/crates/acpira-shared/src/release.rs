//! Where releases are published and how the apps reach them: GitHub Releases first, then the mirror on
//! `dl.acpira.com` (Cloudflare R2), which keeps GitHub's paths under the repository root
//! (`releases/download/<tag>/<asset>`, `releases/latest/download/<asset>`). Nothing fetched from either is trusted on
//! its own: the desktop update manifest and each version's `SHA256SUMS` carry an Ed25519 signature by one of
//! `SIGNING_KEYS`, and every other file is checked against a digest one of them lists (docs/releasing.md "Mirror")

/// The repository root every release URL starts with
pub const GITHUB: &str = "https://github.com/hotic/acpira/";
/// The mirror's root, standing in for `GITHUB` in any release URL
pub const MIRROR: &str = "https://dl.acpira.com/";
/// The roots a release URL is tried from, in order
pub const SOURCES: &[&str] = &[GITHUB, MIRROR];
/// Open VSX's API for the extension: the last place a platform VSIX comes from (it carries no `SHA256SUMS`)
pub const OPEN_VSX: &str = "https://open-vsx.org/api/hotic/acpira";

/// The Ed25519 public keys (hex) that may sign the update manifest and `SHA256SUMS`; two can be listed while one is
/// rotated out. The seed (`acpira-update-pack keygen`) is the `DESKTOP_UPDATE_KEY` secret
pub const SIGNING_KEYS: &[&str] = &["c9893c9f2fc9ad1dde40dcc1d527e6547fc56f96ffe2aff46f9c9b1b8d179f8f"];

/// Waits before each retry of one download from one source: exponential, three retries. A dropped or timed-out
/// connection, 408 / 429 / 5xx and a body cut short are retried; anything else moves on to the next source
pub const RETRY_BACKOFF_MS: [u64; 3] = [500, 1000, 2000];

/// `url` under each of `sources` in their order when it lies under one of them (the one it names stays first only if
/// it is first in `sources`); any other URL alone
pub fn alternates<S: AsRef<str>>(url: &str, sources: &[S]) -> Vec<String> {
  let Some(rest) = sources.iter().find_map(|s| url.strip_prefix(s.as_ref())) else {
    return vec![url.to_owned()];
  };
  let mut out: Vec<String> = sources.iter().map(|s| format!("{}{rest}", s.as_ref())).collect();
  out.dedup();
  out
}

/// A 32-byte key from 64 hex digits
pub fn key_of_hex(s: &str) -> Option<[u8; 32]> {
  unhex(s.trim())?.try_into().ok()
}

/// Bytes from an even number of hex digits
pub fn unhex(s: &str) -> Option<Vec<u8>> {
  if !s.len().is_multiple_of(2) {
    return None;
  }
  (0..s.len()).step_by(2).map(|i| s.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok())).collect()
}

/// `SIGNING_KEYS` parsed
pub fn signing_keys() -> Vec<[u8; 32]> {
  SIGNING_KEYS.iter().filter_map(|k| key_of_hex(k)).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_release_url_has_one_alternate_per_source() {
    let gh = "https://github.com/hotic/acpira/releases/download/packages/acpira-2.0.10-linux-x64.vsix";
    let mirror = "https://dl.acpira.com/releases/download/packages/acpira-2.0.10-linux-x64.vsix";
    assert_eq!(alternates(gh, SOURCES), [gh, mirror]);
    // A mirror URL still tries GitHub first
    assert_eq!(alternates(mirror, SOURCES), [gh, mirror]);
    let latest = "https://github.com/hotic/acpira/releases/latest/download/desktop-update.json";
    assert_eq!(alternates(latest, SOURCES)[1], "https://dl.acpira.com/releases/latest/download/desktop-update.json");
    // Anything else is left alone, a look-alike host included
    for other in ["https://github.com/other/repo/x", "https://github.com/hotic/acpira-web/x", "http://127.0.0.1:9/x"] {
      assert_eq!(alternates(other, SOURCES), [other]);
    }
    assert_eq!(alternates::<&str>(gh, &[]), [gh]);
  }

  #[test]
  fn the_signing_keys_parse() {
    assert_eq!(signing_keys().len(), SIGNING_KEYS.len());
    assert_eq!(unhex("0aFf"), Some(vec![0x0a, 0xff]));
    assert_eq!(unhex("abc"), None);
    assert_eq!(unhex("zz"), None);
    assert_eq!(key_of_hex("00"), None);
  }
}
