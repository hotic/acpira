//! Version diagnostics for npm-packaged ACP adapters: read off package.json
//! files, the CLIs are never invoked, nothing throws

use std::path::{Path, PathBuf};

use serde_json::Value;
use tokio::io::AsyncReadExt;

use acpira_shared::inventory::{AdapterInfo, AdapterPart, EnginePart};

use crate::acp::agents::registry::{AgentDef, NativeLayout};

const MAX_UP: usize = 8;
pub(super) const OPENCODE_NPM: &str = "opencode-ai";
pub(super) const OPENCODE_BIN: &str = "bin/opencode.exe";

async fn read_package(dir: &Path, name: &str) -> Option<Option<String>> {
  let raw = tokio::fs::read(dir.join("package.json")).await.ok()?;
  let pkg: Value = serde_json::from_slice(&raw).ok()?;
  if pkg.get("name").and_then(Value::as_str) != Some(name) {
    return None;
  }
  Some(pkg.get("version").and_then(Value::as_str).map(str::to_owned))
}

async fn adapter_root(binary: &str, pkg: &str) -> Option<PathBuf> {
  let lower = binary.to_lowercase();
  if lower.ends_with(".cmd") || lower.ends_with(".ps1") || lower.ends_with(".bat") {
    // Global npm shims sit above node_modules; project shims sit inside node_modules/.bin.
    // Follow Node's ancestor lookup so local installs and linked package directories work as well.
    let mut dir = Path::new(binary).parent()?;
    for _ in 0..MAX_UP {
      let candidate = dir.join("node_modules").join(pkg);
      if read_package(&candidate, pkg).await.is_some() {
        return Some(candidate);
      }
      dir = dir.parent()?;
    }
    return None;
  }
  let mut dir = match tokio::fs::canonicalize(binary).await {
    Ok(p) => p.parent()?.to_path_buf(),
    Err(_) => Path::new(binary).parent()?.to_path_buf(),
  };
  for _ in 0..MAX_UP {
    if read_package(&dir, pkg).await.is_some() {
      return Some(dir);
    }
    let up = dir.parent()?.to_path_buf();
    if up == dir {
      return None;
    }
    dir = up;
  }
  None
}

/// The engine package's directory and version, searched from the adapter root up the way node resolves it
async fn find_engine(from: &Path, pkg: &str) -> Option<(PathBuf, Option<String>)> {
  let mut dir = from.to_path_buf();
  for _ in 0..MAX_UP {
    let candidate = dir.join("node_modules").join(pkg);
    if let Some(v) = read_package(&candidate, pkg).await {
      return Some((candidate, v));
    }
    let up = dir.parent()?.to_path_buf();
    if up == dir {
      return None;
    }
    dir = up;
  }
  None
}

/// Where a layout's native binary may live for one platform (node's `process.platform` / `process.arch` names)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCandidates {
  /// The platform package to report as missing
  pub package: String,
  /// Paths relative to a `node_modules` directory on the engine's resolution chain
  pub in_node_modules: Vec<String>,
  /// A path relative to the engine package itself
  pub in_engine: Option<String>,
}

/// None for a platform the layout has no binary for (the engine then fails on its own terms, nothing to check)
pub fn native_candidates(layout: NativeLayout, platform: &str, arch: &str) -> Option<NativeCandidates> {
  if !matches!(arch, "x64" | "arm64") {
    return None;
  }
  let exe = if platform == "win32" { ".exe" } else { "" };
  match layout {
    NativeLayout::DshAddon => {
      let suffix = match platform {
        "win32" => format!("win32-{arch}-msvc"),
        "darwin" => format!("darwin-{arch}"),
        "linux" => format!("linux-{arch}-{}", if super::cli_latest::is_linux_musl() { "musl" } else { "gnu" }),
        _ => return None,
      };
      let package = format!("node-addon-require-builtin-{suffix}");
      let file = format!("{package}/prebuilt/{suffix}-napi-v9.node");
      Some(NativeCandidates { package, in_node_modules: vec![file], in_engine: None })
    }
    NativeLayout::OpenCode => {
      let os = match platform {
        "win32" => "windows",
        "linux" | "darwin" => platform,
        _ => return None,
      };
      let mut package = format!("opencode-{os}-{arch}");
      #[cfg(target_arch = "x86_64")]
      if arch == "x64" && !std::is_x86_feature_detected!("avx2") {
        package.push_str("-baseline");
      }
      if platform == "linux" && super::cli_latest::is_linux_musl() {
        package.push_str("-musl");
      }
      let file = format!("{package}/bin/opencode{exe}");
      Some(NativeCandidates { package, in_node_modules: vec![file], in_engine: None })
    }
    NativeLayout::ClaudeSdk => {
      let base = format!("@anthropic-ai/claude-agent-sdk-{platform}-{arch}");
      let paths = match platform {
        // claude-agent-acp tries glibc first and musl second (the other way round on musl); either one works
        "linux" => vec![format!("{base}/claude"), format!("{base}-musl/claude")],
        "darwin" | "win32" => vec![format!("{base}/claude{exe}")],
        _ => return None,
      };
      Some(NativeCandidates { package: base, in_node_modules: paths, in_engine: None })
    }
    NativeLayout::CodexVendor => {
      let cpu = if arch == "x64" { "x86_64" } else { "aarch64" };
      let triple = match platform {
        "linux" => format!("{cpu}-unknown-linux-musl"),
        "darwin" => format!("{cpu}-apple-darwin"),
        "win32" => format!("{cpu}-pc-windows-msvc"),
        _ => return None,
      };
      let package = format!("@openai/codex-{platform}-{arch}");
      let rel = format!("vendor/{triple}/bin/codex{exe}");
      Some(NativeCandidates { in_node_modules: vec![format!("{package}/{rel}")], in_engine: Some(rel), package })
    }
  }
}

/// This machine in node's terms
pub(super) fn node_target() -> (&'static str, &'static str) {
  let platform = match std::env::consts::OS {
    "macos" => "darwin",
    "windows" => "win32",
    other => other,
  };
  let arch = match std::env::consts::ARCH {
    "x86_64" => "x64",
    "aarch64" => "arm64",
    other => other,
  };
  (platform, arch)
}

async fn is_file(p: &Path) -> bool {
  tokio::fs::metadata(p).await.is_ok_and(|m| m.is_file())
}

/// OpenCode 1.19.6 ships this shell script even on Windows. A successful postinstall
/// leaves a standalone executable, so the optional package itself need not remain.
pub(super) async fn opencode_needs_install(root: &Path) -> bool {
  const STUB: &[u8] = b"echo \"Error: opencode-ai's postinstall script was not run.";
  let mut file = match tokio::fs::File::open(root.join(OPENCODE_BIN)).await {
    Ok(file) => file,
    Err(err) => return err.kind() == std::io::ErrorKind::NotFound,
  };
  let mut start = [0; STUB.len()];
  file.read_exact(&mut start).await.is_ok() && start == STUB
}

/// The require() for the platform package is inside the loader, not its caller.
pub(super) async fn addon_loader(dir: &Path) -> PathBuf {
  find_engine(dir, "node-addon-native-custom-loader").await.map_or_else(|| dir.to_owned(), |(p, _)| p)
}

pub(super) async fn addon_complete(dir: &Path, file: &str) -> bool {
  if !is_file(&dir.join("index.js")).await || !is_file(&dir.join(file)).await {
    return false;
  }
  let Ok(raw) = tokio::fs::read(dir.join("prebuilds.json")).await else { return false };
  let Ok(value) = serde_json::from_slice::<Value>(&raw) else { return false };
  value["binaries"].as_array().is_some_and(|bins| bins.iter().any(|b| b["path"] == file))
}

/// The missing platform package, or None when a binary is there (or the platform has none to look for)
pub async fn missing_native(engine_dir: &Path, layout: NativeLayout, platform: &str, arch: &str) -> Option<String> {
  let c = native_candidates(layout, platform, arch)?;
  if layout == NativeLayout::OpenCode {
    return opencode_needs_install(engine_dir).await.then_some(c.package);
  }
  if layout == NativeLayout::DshAddon {
    let suffix = c.package.strip_prefix("node-addon-require-builtin-")?;
    if is_file(&engine_dir.join(format!("build/napi/napi-v9-{suffix}/require_builtin.node"))).await {
      return None;
    }
    let loader = addon_loader(engine_dir).await;
    let file = c.in_node_modules.first()?.split_once('/')?.1;
    if let Some((dir, _)) = find_engine(&loader, &c.package).await
      && addon_complete(&dir, file).await
    {
      return None;
    }
    return Some(c.package);
  }
  // Node's lookup from inside the engine package: every ancestor's node_modules
  let mut dir = engine_dir.to_path_buf();
  for _ in 0..MAX_UP + 4 {
    let modules = dir.join("node_modules");
    // codex.js resolves the nearest package.json first. A partial install there masks
    // any hoisted copy, even when the latter still contains the executable.
    if let Some(rel) = &c.in_engine {
      let package = modules.join(&c.package);
      if is_file(&package.join("package.json")).await {
        return (!is_file(&package.join(rel)).await).then_some(c.package);
      }
    } else {
      for rel in &c.in_node_modules {
        if is_file(&modules.join(rel)).await {
          return None;
        }
      }
    }
    let Some(up) = dir.parent().map(Path::to_path_buf) else { break };
    if up == dir {
      break;
    }
    dir = up;
  }
  if let Some(rel) = &c.in_engine
    && is_file(&engine_dir.join(rel)).await
  {
    return None;
  }
  Some(c.package)
}

/// The installed engine package's directory (the Agent SDK claude-agent-acp runs on), found as `read_adapter_info` does
pub async fn engine_dir(binary: &str, def: &AgentDef) -> Option<PathBuf> {
  if def.native_layout() == Some(NativeLayout::OpenCode) {
    return adapter_root(binary, OPENCODE_NPM).await;
  }
  let spec = def.adapter.as_ref()?;
  let root = adapter_root(binary, &spec.package).await?;
  find_engine(&root, &spec.engine.as_ref()?.package).await.map(|(dir, _)| dir)
}

pub async fn read_adapter_info(binary: &str, def: &AgentDef) -> Option<AdapterInfo> {
  if def.native_layout() == Some(NativeLayout::OpenCode) {
    let root = engine_dir(binary, def).await?;
    let raw = tokio::fs::read(root.join("package.json")).await.ok()?;
    let manifest: Value = serde_json::from_slice(&raw).ok()?;
    // Older releases have a working JS launcher and standalone installs have no npm manifest.
    if manifest["bin"]["opencode"].as_str()?.trim_start_matches("./") != OPENCODE_BIN {
      return None;
    }
    let (platform, arch) = node_target();
    let native_missing = missing_native(&root, NativeLayout::OpenCode, platform, arch).await;
    return Some(AdapterInfo {
      adapter: None,
      engine: Some(EnginePart {
        name: def.name.clone(), version: manifest["version"].as_str().map(str::to_owned),
        native_missing, r#override: None, override_env: None,
      }),
    });
  }
  let spec = def.adapter.as_ref()?;
  let mut out = AdapterInfo::default();
  let root = adapter_root(binary, &spec.package).await;
  if let Some(root) = &root {
    out.adapter = Some(AdapterPart {
      name: spec.package.clone(),
      version: read_package(root, &spec.package).await.flatten(),
      root: Some(root.to_string_lossy().into_owned()),
    });
  }
  if let Some(engine) = &spec.engine {
    // The agent's own env may also set the override
    let over = if engine.override_env.is_empty() {
      None
    } else {
      def.env.as_ref().and_then(|e| e.get(&engine.override_env).cloned())
        .or_else(|| std::env::var(&engine.override_env).ok()).filter(|v| !v.is_empty())
    };
    let blank = EnginePart { name: engine.name.clone(), version: None, r#override: None, override_env: None, native_missing: None };
    out.engine = Some(match (over, &root) {
      (Some(o), _) => EnginePart { r#override: Some(o), override_env: Some(engine.override_env.clone()), ..blank },
      (None, Some(root)) => match find_engine(root, &engine.package).await {
        Some((dir, version)) => {
          let (platform, arch) = node_target();
          let native_missing = match engine.native {
            Some(layout) => missing_native(&dir, layout, platform, arch).await,
            None => None,
          };
          EnginePart { version, native_missing, ..blank }
        }
        None if engine.native == Some(NativeLayout::DshAddon) => return Some(out),
        None => blank,
      },
      (None, None) => blank,
    });
  }
  Some(out)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn cmd_shims_find_both_global_and_project_local_packages() {
    let t = tempfile::tempdir().unwrap();
    for local in [false, true] {
      let prefix = t.path().join(if local { "project" } else { "global" });
      let package = prefix.join("node_modules/@example/acp");
      let bin = if local { prefix.join("node_modules/.bin") } else { prefix.clone() };
      std::fs::create_dir_all(&package).unwrap();
      std::fs::create_dir_all(&bin).unwrap();
      std::fs::write(package.join("package.json"), r#"{"name":"@example/acp","version":"1.0.0"}"#).unwrap();
      let shim = bin.join("agent.cmd");
      std::fs::write(&shim, "@echo off\r\n").unwrap();
      assert_eq!(adapter_root(shim.to_str().unwrap(), "@example/acp").await, Some(package));
    }
  }
}
