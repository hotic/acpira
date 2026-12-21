//! Fast filesystem walks, multi-needle byte matching and per-session blob-reference caching for Storage scans.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::thread;
use std::time::SystemTime;

/// Size and newest file mtime of a path (a folder's own mtime is left out: it moves whenever an entry is added or
/// removed). Symlinks count as themselves and are never followed.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Du {
  pub bytes: u64,
  pub newest: Option<SystemTime>,
}

impl Du {
  pub(super) fn add(&mut self, o: Du) {
    self.bytes += o.bytes;
    self.newest = self.newest.max(o.newest);
  }
}

/// Recursive `du` using a single non-following metadata call per child entry (`DirEntry::metadata` does not follow
/// symlinks on Unix or Windows) and an explicit stack to avoid deep recursion overhead.
pub(super) fn du(path: &Path) -> Du {
  du_excluding(path, &HashSet::new())
}

/// Like `du`, skipping any descendant whose exact path is in `excluded` (avoids walking residue targets twice).
pub(super) fn du_excluding(path: &Path, excluded: &HashSet<PathBuf>) -> Du {
  if excluded.contains(path) {
    return Du::default();
  }
  let Ok(meta) = std::fs::symlink_metadata(path) else { return Du::default() };
  if !meta.is_dir() {
    return Du { bytes: meta.len(), newest: meta.modified().ok() };
  }
  let mut out = Du::default();
  let mut stack = vec![path.to_path_buf()];
  while let Some(dir) = stack.pop() {
    let Ok(rd) = std::fs::read_dir(&dir) else { continue };
    for entry in rd.flatten() {
      let child = entry.path();
      if !excluded.is_empty() && excluded.contains(&child) {
        continue;
      }
      // `DirEntry::metadata` uses `lstat` on Unix and FindNextFile data on Windows (never follows symlinks).
      let Ok(m) = entry.metadata() else { continue };
      if m.is_dir() {
        stack.push(child);
      } else {
        out.bytes += m.len();
        out.newest = out.newest.max(m.modified().ok());
      }
    }
  }
  out
}

/// Parallel `du_excluding` across a bounded worker pool for large directory trees (for example `tmp/` or `plugins/`).
pub(super) fn du_parallel(path: &Path, excluded: &HashSet<PathBuf>) -> Du {
  if excluded.contains(path) {
    return Du::default();
  }
  let Ok(meta) = std::fs::symlink_metadata(path) else { return Du::default() };
  if !meta.is_dir() {
    return Du { bytes: meta.len(), newest: meta.modified().ok() };
  }
  let Ok(rd) = std::fs::read_dir(path) else { return Du::default() };
  let mut out = Du::default();
  let mut subdirs = Vec::new();
  for entry in rd.flatten() {
    let child = entry.path();
    if !excluded.is_empty() && excluded.contains(&child) {
      continue;
    }
    let Ok(m) = entry.metadata() else { continue };
    if m.is_dir() {
      subdirs.push(child);
    } else {
      out.bytes += m.len();
      out.newest = out.newest.max(m.modified().ok());
    }
  }
  if subdirs.len() <= 1 {
    for sub in subdirs {
      out.add(du_excluding(&sub, excluded));
    }
    return out;
  }
  let workers = subdirs.len().min(8).min(thread::available_parallelism().map_or(1, |n| n.get()));
  if workers <= 1 {
    for sub in subdirs {
      out.add(du_excluding(&sub, excluded));
    }
    return out;
  }
  let queue = Mutex::new(subdirs);
  let partials: Vec<Du> = thread::scope(|scope| {
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
      handles.push(scope.spawn(|| {
        let mut local = Du::default();
        loop {
          let next = {
            let Ok(mut q) = queue.lock() else { break };
            q.pop()
          };
          let Some(dir) = next else { break };
          local.add(du_excluding(&dir, excluded));
        }
        local
      }));
    }
    handles.into_iter().filter_map(|h| h.join().ok()).collect()
  });
  for d in partials {
    out.add(d);
  }
  out
}

/// Run `f` over `items` in parallel across up to `max_workers` scoped threads, preserving item order.
pub(super) fn par_map<T: Sync, R: Send>(items: &[T], max_workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
  let workers = items.len().min(max_workers).min(thread::available_parallelism().map_or(1, |n| n.get()));
  if workers <= 1 || items.len() <= 1 {
    return items.iter().map(f).collect();
  }
  let next = std::sync::atomic::AtomicUsize::new(0);
  let mut indexed: Vec<(usize, R)> = thread::scope(|scope| {
    let f = &f;
    let next = &next;
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
      handles.push(scope.spawn(move || {
        let mut local = Vec::new();
        loop {
          let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
          let Some(item) = items.get(i) else { break };
          local.push((i, f(item)));
        }
        local
      }));
    }
    let mut all = Vec::with_capacity(items.len());
    for h in handles {
      if let Ok(part) = h.join() {
        all.extend(part);
      }
    }
    all
  });
  indexed.sort_unstable_by_key(|(i, _)| *i);
  indexed.into_iter().map(|(_, r)| r).collect()
}

/// 12-bit hash of a 2-byte window; keeps the Wu-Manber shift table inside L1 cache (4 KiB).
#[inline]
fn hash2(a: u8, b: u8) -> usize {
  (((a as usize) << 4) ^ (b as usize)) & 0x0FFF
}

/// Multi-pattern byte substring matcher (Wu-Manber 2-byte block shift for >=5 needles, direct scan for tiny sets).
/// Scans each haystack slice in a single pass and stops immediately once every needle has been matched.
pub(crate) struct MultiNeedle<'a> {
  needles: &'a [&'a [u8]],
  found: Vec<bool>,
  remaining: usize,
  /// Prebuilt Wu-Manber tables when `needles.len() > 4` and every active needle has len >= 2.
  wm: Option<WuManber>,
}

struct WuManber {
  /// Prefix length common to all needles, capped at 255 so shifts fit in `u8`.
  min_len: usize,
  shift: [u8; 4096],
  /// Bucket of needle indices whose `min_len`-byte prefix ends with a 2-byte pair hashing to that slot.
  buckets: Vec<Vec<usize>>,
}

impl<'a> MultiNeedle<'a> {
  pub(crate) fn new(needles: &'a [&'a [u8]]) -> Self {
    let mut found = vec![false; needles.len()];
    let mut remaining = 0usize;
    let mut min_len = usize::MAX;
    for (i, &n) in needles.iter().enumerate() {
      if n.is_empty() {
        found[i] = true;
      } else {
        remaining += 1;
        min_len = min_len.min(n.len());
      }
    }
    let wm = if remaining > 4 && min_len >= 2 {
      let m = min_len.min(255);
      let mut shift = [(m - 1) as u8; 4096];
      let mut buckets = vec![Vec::new(); 4096];
      for (idx, &p) in needles.iter().enumerate() {
        if found[idx] {
          continue;
        }
        for j in 0..(m - 1) {
          let h = hash2(p[j], p[j + 1]);
          let d = (m - 2 - j) as u8;
          if d < shift[h] {
            shift[h] = d;
          }
        }
        buckets[hash2(p[m - 2], p[m - 1])].push(idx);
      }
      Some(WuManber { min_len: m, shift, buckets })
    } else {
      None
    };
    Self { needles, found, remaining, wm }
  }

  /// True once every needle has been seen in at least one scanned slice.
  #[inline]
  pub(crate) fn done(&self) -> bool {
    self.remaining == 0
  }

  /// Scan `haystack` for any not-yet-matched needles. Returns `true` when all needles are now matched.
  pub(crate) fn scan(&mut self, haystack: &[u8]) -> bool {
    if self.remaining == 0 {
      return true;
    }
    if let Some(wm) = &self.wm {
      let m = wm.min_len;
      if haystack.len() < m {
        return false;
      }
      let mut i = m - 1;
      while i < haystack.len() && self.remaining > 0 {
        let h = hash2(haystack[i - 1], haystack[i]);
        let s = wm.shift[h] as usize;
        if s > 0 {
          i += s;
          continue;
        }
        let start = i + 1 - m;
        for &idx in &wm.buckets[h] {
          if !self.found[idx] {
            let p = self.needles[idx];
            if haystack.get(start..start + p.len()) == Some(p) {
              self.found[idx] = true;
              self.remaining -= 1;
            }
          }
        }
        i += 1;
      }
    } else {
      for (idx, &p) in self.needles.iter().enumerate() {
        if self.found[idx] {
          continue;
        }
        if contains_bytes(haystack, p) {
          self.found[idx] = true;
          self.remaining -= 1;
          if self.remaining == 0 {
            break;
          }
        }
      }
    }
    self.remaining == 0
  }

  pub(crate) fn into_found(self) -> Vec<bool> {
    self.found
  }
}

/// Fast single-needle byte search using first-byte scan.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
  let Some((&first, rest)) = needle.split_first() else { return true };
  if needle.len() > haystack.len() {
    return false;
  }
  let mut pos = 0;
  let last_start = haystack.len() - needle.len();
  while pos <= last_start {
    let Some(off) = haystack[pos..=last_start].iter().position(|&b| b == first) else { return false };
    let at = pos + off;
    if haystack.get(at + 1..at + 1 + rest.len()) == Some(rest) {
      return true;
    }
    pos = at + 1;
  }
  false
}

/// Cache stamp for a session's blob reference scan: its record stamp plus a blake3 fingerprint of candidate names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BlobScanKey {
  /// Database body revision, or file length for file-backed sessions.
  pub size_or_rev: u64,
  /// File modification time for file-backed sessions; `None` for database bodies.
  pub modified: Option<SystemTime>,
  /// Digest of the sorted candidate blob names that were checked.
  pub candidates_hash: [u8; 16],
}

impl BlobScanKey {
  pub(super) fn new(size_or_rev: u64, modified: Option<SystemTime>, candidates: &[&str]) -> Self {
    let mut hasher = blake3::Hasher::new();
    for name in candidates {
      hasher.update(name.as_bytes());
      hasher.update(&[0]);
    }
    let mut candidates_hash = [0u8; 16];
    candidates_hash.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
    Self { size_or_rev, modified, candidates_hash }
  }
}

type BlobScanCacheMap = HashMap<PathBuf, (BlobScanKey, Vec<bool>)>;

static BLOB_SCAN_CACHE: LazyLock<parking_lot::Mutex<BlobScanCacheMap>> = LazyLock::new(Default::default);

pub(super) fn blob_cache_get(dir: &Path, key: BlobScanKey) -> Option<Vec<bool>> {
  BLOB_SCAN_CACHE.lock().get(dir).filter(|(k, _)| *k == key).map(|(_, v)| v.clone())
}

pub(super) fn blob_cache_put(dir: PathBuf, key: BlobScanKey, found: Vec<bool>) {
  BLOB_SCAN_CACHE.lock().insert(dir, (key, found));
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn multi_needle_matches_naive_across_sizes_and_edge_cases() {
    let needles_owned: Vec<String> = vec![
      "0194ea6986a5b63c.zst".into(),
      "b5cd841ccf6026d4.zst".into(),
      "0710abe25a2df81a.png".into(),
      "ab".into(),
      "abcde".into(),
      "missing_blob.png".into(),
      "z9z9z9z9z9z9z9z9.mp4".into(),
      "x".into(),
    ];
    let refs: Vec<&[u8]> = needles_owned.iter().map(String::as_bytes).collect();
    let chunks: &[&[u8]] = &[
      b"hello world 0194ea6986a5b63c.zst trailing",
      b"short",
      b"prefix abcde suffix and z9z9z9z9z9z9z9z9.mp4 end",
    ];
    // Test with min_len == 1 (falls back to direct scan) and min_len >= 2 (Wu-Manber path)
    for slice in [&refs[..], &refs[..7]] {
      let mut matcher = MultiNeedle::new(slice);
      for chunk in chunks {
        matcher.scan(chunk);
      }
      let got = matcher.into_found();
      let want: Vec<bool> = slice
        .iter()
        .map(|n| chunks.iter().any(|c| c.windows(n.len()).any(|w| w == *n)))
        .collect();
      assert_eq!(got, want, "slice len {}", slice.len());
    }
  }

  #[test]
  fn multi_needle_handles_many_long_patterns_and_boundary_matches() {
    let patterns: Vec<String> = (0..64).map(|i| format!("{i:016x}.png")).collect();
    let refs: Vec<&[u8]> = patterns.iter().map(String::as_bytes).collect();
    // Place one pattern at index 0, one at the very end, and one in the middle
    let hay = format!("{}---{}---{}", patterns[0], patterns[31], patterns[63]);
    let mut matcher = MultiNeedle::new(&refs);
    matcher.scan(hay.as_bytes());
    let got = matcher.into_found();
    for (i, hit) in got.iter().enumerate() {
      assert_eq!(*hit, matches!(i, 0 | 31 | 63), "pattern {i}");
    }
  }
}
