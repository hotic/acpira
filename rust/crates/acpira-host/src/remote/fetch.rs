//! A helper build for a host's platform that this machine does not carry, taken from the platform's VSIX of the engine's
//! own version (`acpira-<version>-<target>.vsix`, which holds the bare binary at `extension/bin/acpira`). The VSIX
//! sits on the shared `packages` Release and the version's Release lists its digest in `SHA256SUMS`, signed in
//! `SHA256SUMS.sig` (`acpira_shared::release::SIGNING_KEYS`). Each is tried on GitHub, then on the mirror; the VSIX
//! last on Open VSX, which publishes the same bytes. No source is trusted: the listing must verify against a signing
//! key and the VSIX against the listing. Builds land in `<builds>/<version>/<platform>/acpira`; a fetch for one version
//! removes the other versions' folders. The host itself still never downloads anything (docs/dev/remote.md)

use std::path::{Path, PathBuf};

use acpira_shared::release;
use anyhow::{Context, Result, anyhow, bail};

use crate::http::archive::{download_progress, extract_zip};

/// The prerelease holding every version's files nobody downloads by hand (`scripts/release/packages-release.mjs`)
pub const PACKAGES_TAG: &str = "packages";

/// Where a build is fetched from and what vouches for it
#[derive(Debug, Clone)]
pub struct Sources {
  /// Release download roots (`<root>/<tag>/<asset>`), tried in order for both the listing and the VSIX
  pub releases: Vec<String>,
  /// Open VSX's API for the extension (`<api>/<target>/<version>/file/…`), the last place a VSIX comes from
  pub open_vsx: Option<String>,
  /// The Ed25519 keys one of which must sign a version's `SHA256SUMS`
  pub keys: Vec<[u8; 32]>,
}

impl Default for Sources {
  fn default() -> Sources {
    Sources {
      releases: release::SOURCES.iter().map(|root| format!("{root}releases/download")).collect(),
      open_vsx: Some(release::OPEN_VSX.to_owned()),
      keys: release::signing_keys(),
    }
  }
}

/// The VS Code target a `dist/sidecar` platform name maps to (`mac-arm64` → `darwin-arm64`, `linux-x86_64` →
/// `linux-x64`), as in `scripts/release/sidecar-targets.mjs`
fn vscode_target(platform: &str) -> String {
  platform.replacen("mac-", "darwin-", 1).replacen("windows-", "win32-", 1).replace("x86_64", "x64")
}

/// The VSIX that carries `platform`'s binary
pub fn asset_name(version: &str, platform: &str) -> String {
  format!("acpira-{version}-{}.vsix", vscode_target(platform))
}

/// The same VSIX on Open VSX (`hotic.acpira-<version>@<target>.vsix`)
fn open_vsx_url(api: &str, version: &str, platform: &str) -> String {
  let target = vscode_target(platform);
  format!("{}/{target}/{version}/file/hotic.acpira-{version}@{target}.vsix", api.trim_end_matches('/'))
}

/// A fetched build of `version` for `platform`, when one is in place
pub fn installed(builds: &Path, version: &str, platform: &str) -> Option<PathBuf> {
  let p = builds.join(version).join(platform).join("acpira");
  p.is_file().then_some(p)
}

/// The digest a `sha256sum` listing gives `name` (`<hex>  <name>`, a `*` before binary-mode names)
pub fn digest_in_sums(sums: &str, name: &str) -> Option<String> {
  sums.lines().find_map(|line| {
    let (hex, file) = line.trim().split_once(char::is_whitespace)?;
    (file.trim().trim_start_matches('*') == name && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
  })
}

/// Serialize concurrent fetches of the same `(builds, version, platform)` so two hosts of one platform connecting at
/// once share the downloaded build instead of racing on its `.part` file
fn fetch_lock(builds: &Path, version: &str, platform: &str) -> std::sync::Arc<parking_lot::Mutex<()>> {
  type TargetLock = std::sync::Arc<parking_lot::Mutex<()>>;
  static LOCKS: std::sync::LazyLock<parking_lot::Mutex<Vec<(PathBuf, TargetLock)>>> = std::sync::LazyLock::new(Default::default);
  let key = builds.join(version).join(platform);
  let mut list = LOCKS.lock();
  if let Some((_, lock)) = list.iter().find(|(k, _)| *k == key) {
    return lock.clone();
  }
  let lock = TargetLock::default();
  list.push((key, lock.clone()));
  lock
}

/// Download, check and unpack the build; blocking. `progress` gets (bytes so far, archive size)
pub fn fetch(sources: &Sources, builds: &Path, version: &str, platform: &str, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<PathBuf> {
  if !valid_part(version) || !valid_part(platform) {
    bail!("not a release name: {version} / {platform}");
  }
  let lock = fetch_lock(builds, version, platform);
  let _guard = lock.lock();
  if let Some(p) = installed(builds, version, platform) {
    return Ok(p);
  }
  std::fs::create_dir_all(builds).with_context(|| format!("create {}", builds.display()))?;
  let stage = builds.join(format!(".stage-{}-{}", std::process::id(), nanos()));
  std::fs::create_dir(&stage).with_context(|| format!("create {}", stage.display()))?;
  let out = fetch_into(sources, builds, &stage, version, platform, progress);
  let _ = std::fs::remove_dir_all(&stage);
  let path = out?;
  prune(builds, version);
  Ok(path)
}

/// The version's `SHA256SUMS` from the first release root whose copy verifies against `keys`; the error names every
/// root's failure
fn signed_sums(sources: &Sources, stage: &Path, version: &str) -> Result<String> {
  let mut failures = vec![];
  for (i, root) in sources.releases.iter().enumerate() {
    let release = format!("{}/v{version}", root.trim_end_matches('/'));
    let (sums_path, sig_path) = (stage.join(format!("SHA256SUMS.{i}")), stage.join(format!("SHA256SUMS.{i}.sig")));
    let got = download_progress(&format!("{release}/SHA256SUMS"), &sums_path, &mut |_, _| {})
      .and_then(|_| download_progress(&format!("{release}/SHA256SUMS.sig"), &sig_path, &mut |_, _| {}))
      .and_then(|_| {
        let (sums, sig) = (std::fs::read(&sums_path)?, std::fs::read(&sig_path)?);
        acpira_desktop::update::manifest::verify_signature(&sums, &sig, &sources.keys).map_err(|e| anyhow!("SHA256SUMS {e}"))?;
        String::from_utf8(sums).context("SHA256SUMS is not text")
      });
    match got {
      Ok(sums) => return Ok(sums),
      Err(e) => failures.push(format!("{e:#}")),
    }
  }
  bail!("no signed listing of Acpira {version} ({})", failures.join("; then "))
}

fn fetch_into(sources: &Sources, builds: &Path, stage: &Path, version: &str, platform: &str, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<PathBuf> {
  let name = asset_name(version, platform);
  let sums = signed_sums(sources, stage, version)?;
  // A listing came: the Release exists, so not finding the VSIX means it has no build for this platform
  let Some(expected) = digest_in_sums(&sums, &name) else {
    bail!("the Acpira {version} release has no {platform} build ({name})");
  };
  // Keep the archive path under `<builds>/<version>/` so `<name>.part` survives across manual retries too
  let version_dir = builds.join(version);
  std::fs::create_dir_all(&version_dir).with_context(|| format!("create {}", version_dir.display()))?;
  let archive = version_dir.join(&name);
  let have = std::fs::read(&archive).ok().map(|b| crate::util::sha256_hex(&b));
  if !have.is_some_and(|d| d.eq_ignore_ascii_case(&expected)) {
    let _ = std::fs::remove_file(&archive);
    let mut urls: Vec<String> = sources.releases.iter().map(|root| format!("{}/{PACKAGES_TAG}/{name}", root.trim_end_matches('/'))).collect();
    urls.extend(sources.open_vsx.as_deref().map(|api| open_vsx_url(api, version, platform)));
    let mut failures = vec![];
    for url in &urls {
      match download_progress(url, &archive, progress) {
        Ok(got) if got.eq_ignore_ascii_case(&expected) => {
          failures.clear();
          break;
        }
        Ok(got) => {
          // A source serving other bytes is skipped, never trusted
          let _ = std::fs::remove_file(&archive);
          failures.push(format!("{url}: SHA-256 {got}, SHA256SUMS lists {expected}"));
        }
        Err(e) => failures.push(format!("{e:#}")),
      }
    }
    if !failures.is_empty() {
      bail!("could not download {name} ({})", failures.join("; then "));
    }
  }
  let pkg = stage.join("pkg");
  let unpacked = extract_zip(&archive, &pkg);
  let _ = std::fs::remove_file(&archive);
  unpacked?;
  let inner = pkg.join("extension").join("bin").join("acpira");
  if !inner.is_file() {
    bail!("{name} holds no extension/bin/acpira");
  }
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o755))?;
  }
  let dir = builds.join(version).join(platform);
  std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
  let target = dir.join("acpira");
  std::fs::rename(&inner, &target).with_context(|| format!("move into {}", target.display()))?;
  Ok(target)
}

/// Remove the folders of every other version and any stage a crashed fetch left
fn prune(builds: &Path, keep: &str) {
  let Ok(rd) = std::fs::read_dir(builds) else { return };
  for e in rd.flatten() {
    let name = e.file_name().to_string_lossy().into_owned();
    if name != keep && (name.starts_with(".stage-") || valid_part(&name)) {
      let _ = std::fs::remove_dir_all(e.path());
    }
  }
}

/// A version or platform name as a path segment: letters, digits, `.`, `-`, `_`, `+`, not starting with `.`
fn valid_part(s: &str) -> bool {
  !s.is_empty() && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
}

fn nanos() -> u128 {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sums_lines_name_their_asset() {
    let sums = "935fb453c15315d0245af00c33f55c3150f2885b16b0ba1c225c9812e0399958  acpira-1.11.0-linux-arm64.zip\n\
                A0DFBD61092180C9813EFF72E410F37CE549AC983C5F0D2458B2C541DCA69D22 *acpira-1.11.0-linux-x86_64.zip\n";
    assert_eq!(digest_in_sums(sums, "acpira-1.11.0-linux-arm64.zip").as_deref(), Some("935fb453c15315d0245af00c33f55c3150f2885b16b0ba1c225c9812e0399958"));
    assert_eq!(digest_in_sums(sums, "acpira-1.11.0-linux-x86_64.zip").as_deref(), Some("a0dfbd61092180c9813eff72e410f37ce549ac983c5f0d2458b2c541dca69d22"));
    assert_eq!(digest_in_sums(sums, "acpira-1.11.0-linux-x86.zip"), None);
    assert_eq!(digest_in_sums("nothex  acpira-1.11.0-linux-arm64.zip", "acpira-1.11.0-linux-arm64.zip"), None);
  }

  #[test]
  fn names_stay_one_path_segment() {
    assert_eq!(asset_name("1.11.0", "linux-x86_64"), "acpira-1.11.0-linux-x64.vsix");
    assert_eq!(asset_name("1.11.0", "mac-arm64"), "acpira-1.11.0-darwin-arm64.vsix");
    assert_eq!(asset_name("1.11.0", "linux-arm64"), "acpira-1.11.0-linux-arm64.vsix");
    for bad in ["", ".", "..", "../x", "a/b", ".stage-1"] {
      assert!(!valid_part(bad), "{bad}");
    }
    assert!(valid_part("1.11.0-beta+3"));
  }

  #[test]
  fn a_fetch_keeps_only_its_own_version() {
    let dir = tempfile::tempdir().unwrap();
    for v in ["1.10.0", "1.11.0", ".stage-1-2"] {
      std::fs::create_dir_all(dir.path().join(v).join("linux-x86_64")).unwrap();
    }
    std::fs::write(dir.path().join("1.11.0/linux-x86_64/acpira"), b"x").unwrap();
    prune(dir.path(), "1.11.0");
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, ["1.11.0"]);
    assert!(installed(dir.path(), "1.11.0", "linux-x86_64").is_some());
    assert!(installed(dir.path(), "1.11.0", "linux-arm64").is_none());
  }

  /// A release server on loopback: `GET <path>` answers the matching file, `/busy…` 503, anything else 404; the paths
  /// asked are kept
  fn serve(files: Vec<(String, Vec<u8>)>) -> (String, std::sync::Arc<parking_lot::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
      for mut stream in listener.incoming().flatten() {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let mut h = String::new();
        while reader.read_line(&mut h).is_ok_and(|n| n > 2) {
          h.clear();
        }
        let path = line.split_whitespace().nth(1).unwrap_or_default().to_owned();
        log.lock().push(path.clone());
        match files.iter().find(|(p, _)| *p == path) {
          Some((_, body)) => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(body);
          }
          None if path.starts_with("/busy") => _ = write!(stream, "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
          None => _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        }
      }
    });
    (base, asked)
  }

  const SEED: [u8; 32] = [7; 32];

  fn sign(bytes: &[u8], seed: &[u8; 32]) -> Vec<u8> {
    acpira_desktop::update::manifest::sign(bytes, seed).unwrap().into_bytes()
  }

  /// A VSIX for linux-x86_64 holding `binary`, and a listing with its digest
  fn release(version: &str, binary: &[u8]) -> (String, Vec<u8>, Vec<u8>) {
    let name = asset_name(version, "linux-x86_64");
    let zip = crate::http::archive::tests::zip(&[("extension/bin/acpira", binary, 0o100755, true)]);
    let sums = format!("{}  {name}\n", crate::util::sha256_hex(&zip)).into_bytes();
    (name, zip, sums)
  }

  fn sources(releases: Vec<String>, open_vsx: Option<String>) -> Sources {
    Sources { releases, open_vsx, keys: vec![acpira_desktop::update::manifest::public_key(&SEED).unwrap()] }
  }

  #[test]
  fn a_build_falls_back_from_release_to_mirror_to_open_vsx() {
    let v = "9.9.1";
    let (name, zip, sums) = release(v, b"\x7fELF the engine");
    let sig = sign(&sums, &SEED);
    // GitHub is down; the mirror has the signed listing but lost the VSIX; Open VSX serves it
    let (mirror, mirror_asked) = serve(vec![(format!("/v{v}/SHA256SUMS"), sums.clone()), (format!("/v{v}/SHA256SUMS.sig"), sig.clone())]);
    let ovsx_path = format!("/linux-x64/{v}/file/hotic.acpira-{v}@linux-x64.vsix");
    let (ovsx, _) = serve(vec![(ovsx_path, zip.clone())]);
    let (down, down_asked) = serve(vec![]);
    let s = sources(vec![format!("{down}/busy"), mirror.clone()], Some(ovsx));
    let dir = tempfile::tempdir().unwrap();
    let path = fetch(&s, dir.path(), v, "linux-x86_64", &mut |_, _| {}).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"\x7fELF the engine");
    // 503 is retried three times before the mirror is asked
    assert_eq!(down_asked.lock().iter().filter(|p| p.ends_with("/SHA256SUMS")).count(), 4);
    assert!(mirror_asked.lock().contains(&format!("/packages/{name}")));

    // A VSIX whose bytes differ from the listing is skipped, whoever serves it
    let (bad, _) = serve(vec![
      (format!("/v{v}/SHA256SUMS"), sums.clone()),
      (format!("/v{v}/SHA256SUMS.sig"), sig.clone()),
      (format!("/packages/{name}"), b"PK not the release".to_vec()),
    ]);
    let (good, _) = serve(vec![(format!("/packages/{name}"), zip)]);
    let dir = tempfile::tempdir().unwrap();
    fetch(&sources(vec![bad.clone(), good], None), dir.path(), v, "linux-x86_64", &mut |_, _| {}).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let e = fetch(&sources(vec![bad], None), dir.path(), v, "linux-x86_64", &mut |_, _| {}).unwrap_err();
    assert!(format!("{e:#}").contains("SHA-256"), "{e:#}");
  }

  #[test]
  fn a_listing_without_a_valid_signature_is_never_used() {
    let v = "9.9.2";
    let (name, zip, sums) = release(v, b"\x7fELF the engine");
    let other = sign(&sums, &[9; 32]);
    let mut tampered = sums.clone();
    tampered.extend_from_slice(b"0000000000000000000000000000000000000000000000000000000000000000  extra\n");
    for (label, files) in [
      ("unsigned", vec![(format!("/v{v}/SHA256SUMS"), sums.clone())]),
      ("another key", vec![(format!("/v{v}/SHA256SUMS"), sums.clone()), (format!("/v{v}/SHA256SUMS.sig"), other.clone())]),
      ("tampered", vec![(format!("/v{v}/SHA256SUMS"), tampered.clone()), (format!("/v{v}/SHA256SUMS.sig"), sign(&sums, &SEED))]),
    ] {
      let mut files = files;
      files.push((format!("/packages/{name}"), zip.clone()));
      let (root, asked) = serve(files);
      let dir = tempfile::tempdir().unwrap();
      let e = fetch(&sources(vec![root], None), dir.path(), v, "linux-x86_64", &mut |_, _| {}).unwrap_err();
      assert!(format!("{e:#}").contains("no signed listing"), "{label}: {e:#}");
      assert!(!asked.lock().iter().any(|p| p.starts_with("/packages/")), "{label}: the VSIX is not even asked for");
    }
    // A signed listing without this platform: the release has no such build
    let (root, _) = serve(vec![(format!("/v{v}/SHA256SUMS"), b"".to_vec()), (format!("/v{v}/SHA256SUMS.sig"), sign(b"", &SEED))]);
    let dir = tempfile::tempdir().unwrap();
    let e = fetch(&sources(vec![root], None), dir.path(), v, "linux-x86_64", &mut |_, _| {}).unwrap_err();
    assert!(format!("{e:#}").contains(&name), "{e:#}");
  }

  /// A real signed Release (network, about 40 MB):
  /// `ACPIRA_FETCH_VERSION=<x.y.z> cargo test -p acpira-host --lib remote::fetch -- --ignored`
  #[test]
  #[ignore]
  fn fetches_a_published_release() {
    let version = std::env::var("ACPIRA_FETCH_VERSION").expect("ACPIRA_FETCH_VERSION names a release with SHA256SUMS.sig");
    let dir = tempfile::tempdir().unwrap();
    let path = fetch(&Sources::default(), dir.path(), &version, "linux-x86_64", &mut |_, _| {}).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 1_000_000);
    assert_eq!(std::fs::read(&path).unwrap()[..4], *b"\x7fELF");
  }
}
