//! Downloading a pack into the shared folder. Two apps asked at once download once: a lock file per pack holds the
//! second back, and it reports the first one's progress

use std::fs::{self, File, TryLockError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use acpira_desktop::update::fetch::{self, Policy, RELEASE_HOSTS};
use acpira_desktop::update::manifest::Asset;

use crate::packs::{Pack, Packed, Store, sources};

/// `progress(done, total)` in bytes over everything the pack still needs
pub fn install(store: &Store, pack: &'static Pack, proxy: Option<&str>, progress: &mut dyn FnMut(u64, u64), cancel: &AtomicBool) -> Result<(), String> {
  let mut policy = Policy::release();
  policy.hosts = RELEASE_HOSTS.iter().map(|h| (*h).to_owned()).chain(["raw.githubusercontent.com".to_owned()]).collect();
  policy.sources = sources().into();
  install_with(store, pack, proxy, &policy, progress, cancel)
}

fn install_with(
  store: &Store,
  pack: &'static Pack,
  proxy: Option<&str>,
  policy: &Policy,
  progress: &mut dyn FnMut(u64, u64),
  cancel: &AtomicBool,
) -> Result<(), String> {
  fs::create_dir_all(store.dir()).map_err(|e| format!("{}: {e}", store.dir().display()))?;
  let files = store.missing(pack);
  let total: u64 = files.iter().map(|f| f.size).sum();
  let mut before = 0;
  for file in files {
    one(store, file, proxy, policy, &mut |done, _| progress(before + done, total), cancel)?;
    before += file.size;
  }
  Ok(())
}

fn one(
  store: &Store,
  file: &'static Packed,
  proxy: Option<&str>,
  policy: &Policy,
  progress: &mut dyn FnMut(u64, u64),
  cancel: &AtomicBool,
) -> Result<(), String> {
  let to = store.download_path(file);
  let beside = |ext: &str| {
    let mut p = to.as_os_str().to_owned();
    p.push(ext);
    std::path::PathBuf::from(p)
  };
  let lock = beside(".lock");
  let held = File::create(&lock).map_err(|e| format!("{}: {e}", lock.display()))?;
  loop {
    match held.try_lock() {
      Ok(()) => break,
      Err(TryLockError::WouldBlock) => {
        if cancel.load(Ordering::Relaxed) {
          return Err("cancelled".into());
        }
        progress(fs::metadata(beside(".part")).map_or(0, |m| m.len()), file.size);
        std::thread::sleep(Duration::from_millis(200));
      }
      // A file system without locks: both download, and the digest still decides
      Err(TryLockError::Error(_)) => break,
    }
  }
  if store.has(file) {
    return Ok(());
  }
  let url = policy.sources.first().map(|root| format!("{root}{}", file.name)).ok_or("no source")?;
  let asset = Asset { url, size: file.size, sha256: file.sha256.into() };
  fetch::download(&fetch::agent(proxy), policy, &asset, &to, progress, cancel)?;
  store.accept(&to, file)?;
  drop(held);
  let _ = fs::remove_file(lock);
  Ok(())
}
