//! Antigravity's global `skills.json` manifest (`~/.gemini/config/skills.json`): declares external skill folders
//! (`{ "entries": [{ "path": "~/.agents/skills" }] }`) without placing symlinks inside `~/.gemini/config/skills/`.
//!
//! `agy` 1.5.16 also scans `<parent of .gemini>/.agents/skills`, which misses `~/.agents/skills` under a saved
//! account's private `--gemini-dir`; `agy` 1.5.29's hardcoded `<gemini_dir>` deny rejects symlinks under
//! `~/.gemini/config/skills/` that escape into `~/.agents/skills/`. `skills.json` resolves `~/` via the user's home
//! directory and works for local logins, saved accounts and plugin stores alike

use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use super::links::{self, Spot};
use crate::inventory::expand_manifest_path;

/// The home-relative path Acpira writes into `skills.json`
pub const SHARED_SKILLS_ENTRY: &str = "~/.agents/skills";

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestState {
  /// The manifest does not exist yet or is valid JSON without an unrestricted entry for the shared skills folder
  Missing,
  /// The manifest already declares the shared skills folder without `include_only` / `exclude` filters
  Present,
  /// The file is unreadable, not a JSON object, or has a non-array `entries` field
  Conflict,
}

/// Derive the user home directory from `~/.agents/skills` (`target`)
pub fn home_of_skills_dir(target: &Path) -> Option<&Path> {
  target.parent().and_then(Path::parent)
}

fn same_dir(a: &Path, b: &Path) -> bool {
  if a == b {
    return true;
  }
  if same_file::is_same_file(a, b).unwrap_or(false) {
    return true;
  }
  match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
    (Ok(ca), Ok(cb)) => ca == cb,
    _ => false,
  }
}

fn matches_target(raw: &str, target: &Path, home: Option<&Path>) -> bool {
  let trimmed = raw.trim().trim_end_matches(['/', '\\']);
  if trimmed.replace('\\', "/") == SHARED_SKILLS_ENTRY {
    return true;
  }
  let Some(home) = home else { return false };
  expand_manifest_path(trimmed, home, None).is_some_and(|p| same_dir(&p, target))
}

fn string_list(obj: &Map<String, Value>, key: &str) -> Vec<String> {
  obj
    .get(key)
    .and_then(Value::as_array)
    .map(|arr| arr.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect())
    .unwrap_or_default()
}

fn is_unrestricted(entry: &Map<String, Value>) -> bool {
  string_list(entry, "include_only").is_empty() && string_list(entry, "exclude").is_empty()
}

fn read_object(file: &Path) -> std::result::Result<Option<Map<String, Value>>, ()> {
  let text = match std::fs::read_to_string(file) {
    Ok(t) => t,
    Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
    Err(_) => return Err(()),
  };
  let trimmed = text.trim_start_matches('\u{feff}').trim();
  if trimmed.is_empty() {
    return Ok(Some(Map::new()));
  }
  match serde_json::from_str::<Value>(trimmed) {
    Ok(Value::Object(obj)) => match obj.get("entries") {
      None | Some(Value::Null) | Some(Value::Array(_)) => Ok(Some(obj)),
      Some(_) => Err(()),
    },
    _ => Err(()),
  }
}

/// Inspect `file` (`~/.gemini/config/skills.json`) for an unrestricted entry covering `target` (`~/.agents/skills`)
pub fn inspect(file: &Path, target: &Path) -> ManifestState {
  let obj = match read_object(file) {
    Ok(Some(o)) => o,
    Ok(None) => return ManifestState::Missing,
    Err(()) => return ManifestState::Conflict,
  };
  let home = home_of_skills_dir(target);
  let has = obj.get("entries").and_then(Value::as_array).is_some_and(|arr| {
    arr
      .iter()
      .filter_map(Value::as_object)
      .any(|e| e.get("path").and_then(Value::as_str).is_some_and(|p| matches_target(p, target, home)) && is_unrestricted(e))
  });
  if has { ManifestState::Present } else { ManifestState::Missing }
}

fn write_json(file: &Path, obj: &Map<String, Value>) -> Result<()> {
  if let Some(dir) = file.parent() {
    std::fs::create_dir_all(dir)?;
  }
  let text = format!("{}\n", serde_json::to_string_pretty(&Value::Object(obj.clone()))?);
  // Preserve a user-managed symlink in place; write regular files atomically via tmp + rename
  if links::is_link(file) {
    std::fs::write(file, text)?;
    return Ok(());
  }
  let parent = file.parent().unwrap_or_else(|| Path::new("."));
  let name = file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
  let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
  let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
  std::fs::write(&tmp, text)?;
  if let Err(e) = std::fs::rename(&tmp, file) {
    let _ = std::fs::remove_file(&tmp);
    return Err(e.into());
  }
  Ok(())
}

/// Add `{ "path": "~/.agents/skills" }` to `file`, preserving any other fields and entries
pub fn add(file: &Path, target: &Path) -> Result<()> {
  let mut obj = match read_object(file) {
    Ok(o) => o.unwrap_or_default(),
    Err(()) => bail!("{} is not a valid skills.json manifest", file.display()),
  };
  let home = home_of_skills_dir(target);
  let already = obj.get("entries").and_then(Value::as_array).is_some_and(|arr| {
    arr
      .iter()
      .filter_map(Value::as_object)
      .any(|e| e.get("path").and_then(Value::as_str).is_some_and(|p| matches_target(p, target, home)) && is_unrestricted(e))
  });
  if already {
    return Ok(());
  }
  let mut entries = match obj.remove("entries") {
    Some(Value::Array(arr)) => arr,
    _ => vec![],
  };
  entries.push(json!({ "path": SHARED_SKILLS_ENTRY }));
  obj.insert("entries".into(), Value::Array(entries));
  write_json(file, &obj).with_context(|| format!("writing {}", file.display()))
}

/// Remove the unrestricted `~/.agents/skills` entry from `file`; remove the file when nothing else remains in it
pub fn remove(file: &Path, target: &Path) -> Result<()> {
  let Some(mut obj) = read_object(file).ok().flatten() else { return Ok(()) };
  let Some(Value::Array(mut entries)) = obj.remove("entries") else { return Ok(()) };
  let home = home_of_skills_dir(target);
  let before = entries.len();
  entries.retain(|v| {
    !v.as_object()
      .is_some_and(|e| e.get("path").and_then(Value::as_str).is_some_and(|p| matches_target(p, target, home)) && is_unrestricted(e))
  });
  if entries.len() == before {
    return Ok(());
  }
  if !entries.is_empty() {
    obj.insert("entries".into(), Value::Array(entries));
  }
  if obj.is_empty() {
    match std::fs::remove_file(file) {
      Ok(()) => Ok(()),
      Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
      Err(e) => Err(e).with_context(|| format!("removing {}", file.display())),
    }
  } else {
    write_json(file, &obj).with_context(|| format!("writing {}", file.display()))
  }
}

/// Remove symlinks directly inside `own_dir` (`~/.gemini/config/skills`) that point into `shared_dir`
/// (`~/.agents/skills`), so they cannot shadow `skills.json` and hit `agy` 1.5.29's hardcoded `<gemini_dir>` deny.
/// Real skill directories and symlinks pointing elsewhere are left untouched
pub fn clean_shadowing_links(own_dir: &Path, shared_dir: &Path) {
  let Ok(rd) = std::fs::read_dir(own_dir) else { return };
  let shared_real = std::fs::canonicalize(shared_dir).ok();
  for item in rd.flatten() {
    let path = item.path();
    if !links::is_link(&path) {
      continue;
    }
    let name = item.file_name();
    let expected = shared_dir.join(&name);
    let points_shared = links::inspect(&path, &expected) == Spot::Linked
      || (std::fs::metadata(&path).is_err()
        && std::fs::read_link(&path).ok().is_some_and(|dest| {
          let abs = if dest.is_absolute() { dest } else { own_dir.join(dest) };
          abs == expected
            || abs.parent() == Some(shared_dir)
            || shared_real.as_ref().is_some_and(|sr| abs.parent() == Some(sr.as_path()))
        }));
    if points_shared {
      let _ = links::remove_link(&path);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn adds_preserves_other_entries_and_cleans_up_when_empty() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let shared = home.join(".agents/skills");
    let manifest = home.join(".gemini/config/skills.json");
    std::fs::create_dir_all(&shared).unwrap();

    assert_eq!(inspect(&manifest, &shared), ManifestState::Missing);
    add(&manifest, &shared).unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Present);
    assert_eq!(
      crate::inventory::parse_skills_manifest(&std::fs::read_to_string(&manifest).unwrap(), manifest.parent(), home),
      vec![crate::inventory::SkillsManifestEntry { dir: shared.clone(), include_only: vec![], exclude: vec![] }]
    );
    // Idempotent
    add(&manifest, &shared).unwrap();
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    assert_eq!(v["entries"].as_array().unwrap().len(), 1);

    // Removing the only entry deletes the file
    remove(&manifest, &shared).unwrap();
    assert!(!manifest.exists());

    // User's other entries and top-level keys survive add + remove
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, r#"{ "inherits": [{ "path": "~/team/skills.json" }], "entries": [{ "path": "~/extra" }] }"#).unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Missing);
    add(&manifest, &shared).unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Present);
    remove(&manifest, &shared).unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Missing);
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    assert_eq!(kept["entries"], json!([{ "path": "~/extra" }]));
    assert_eq!(kept["inherits"], json!([{ "path": "~/team/skills.json" }]));
  }

  #[test]
  fn flags_corrupt_or_wrong_type_manifest_as_conflict_and_ignores_filtered_entry() {
    let t = tempfile::tempdir().unwrap();
    let shared = t.path().join(".agents/skills");
    let manifest = t.path().join(".gemini/config/skills.json");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();

    std::fs::write(&manifest, "{ not json").unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Conflict);
    assert!(add(&manifest, &shared).is_err());

    std::fs::write(&manifest, r#"{ "entries": "nope" }"#).unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Conflict);

    // A filtered entry does not cover every shared skill
    std::fs::write(&manifest, r#"{ "entries": [{ "path": "~/.agents/skills", "include_only": ["one"] }] }"#).unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Missing);
    add(&manifest, &shared).unwrap();
    assert_eq!(inspect(&manifest, &shared), ManifestState::Present);
    // Removing leaves the user's filtered entry intact
    remove(&manifest, &shared).unwrap();
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    assert_eq!(v["entries"], json!([{ "path": "~/.agents/skills", "include_only": ["one"] }]));
  }

  #[test]
  fn cleans_only_symlinks_pointing_into_shared_skills() {
    let t = tempfile::tempdir().unwrap();
    let shared = t.path().join(".agents/skills");
    let own = t.path().join(".gemini/config/skills");
    let external = t.path().join("other/custom");
    std::fs::create_dir_all(shared.join("dig")).unwrap();
    std::fs::create_dir_all(own.join("real-private")).unwrap();
    std::fs::create_dir_all(&external).unwrap();

    links::make_link(&own.join("dig"), &shared.join("dig"), false).unwrap();
    links::make_link(&own.join("custom"), &external, false).unwrap();
    // Dangling link whose target was a deleted shared skill
    #[cfg(unix)]
    std::os::unix::fs::symlink(shared.join("gone"), own.join("gone")).unwrap();

    clean_shadowing_links(&own, &shared);

    assert!(std::fs::symlink_metadata(own.join("dig")).is_err());
    #[cfg(unix)]
    assert!(std::fs::symlink_metadata(own.join("gone")).is_err());
    assert!(own.join("real-private").is_dir());
    assert_eq!(links::inspect(&own.join("custom"), &external), Spot::Linked);
  }
}
