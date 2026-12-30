//! npm can exit successfully after losing an optional download. Install that exact platform
//! package as a required dependency in isolation, without upgrading or renaming a live adapter.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use parking_lot::Mutex;
use tokio::fs;

use super::{Cancel, Log, Outcome, Plan, find_npm, is_npm_global, run};
use crate::acp::agents::adapter_info::{OPENCODE_BIN, OPENCODE_NPM, addon_complete, addon_loader, engine_dir, native_candidates, node_target, opencode_needs_install};
use crate::acp::agents::registry::{AgentDef, AgentRegistry, NativeLayout, line_version, resolve_command};
use crate::acp::agents::{cli_latest, launch::ProcessEnv};
use crate::i18n::tp;
use crate::platform::command::Os;

pub(super) fn managed(def: &AgentDef, line: &str) -> bool {
  let package = match (def.native_layout(), &def.adapter) {
    (Some(NativeLayout::OpenCode), _) => OPENCODE_NPM,
    (Some(_), Some(adapter)) => &adapter.package,
    _ => return false,
  };
  is_npm_global(line) && line_version(line, package).is_some()
}

pub(super) async fn verify(
  registry: &AgentRegistry,
  def: &AgentDef,
  plan: &Plan,
  cancel: &Cancel,
  log: &Arc<Mutex<Log>>,
  push: &(impl Fn() + Send + Sync),
) -> Outcome {
  let Some(launcher) = registry.resolve_launcher(&def.id).await else {
    return Outcome::Incomplete(tp("host.installDoneNotFound", &[("agent", &def.name)]));
  };
  let Some(package) = launcher.native_missing() else { return Outcome::Success };
  if cancel.is_cancelled() {
    return Outcome::Cancelled;
  }
  let result = async {
    let dir = engine_dir(&launcher.binary, def).await.context("Cannot locate the bundled engine")?;
    let layout = def.native_layout().context("Unknown engine layout")?;
    let (platform, arch) = node_target();
    let spec = Package::read(&dir, layout, platform, arch).await?;
    let npm = find_npm(Os::current()).await.context("npm not found")?;
    spec.install(&dir, npm, plan, cancel, log, push).await
  }.await;
  if cancel.is_cancelled() {
    return Outcome::Cancelled;
  }
  if let Err(e) = result {
    log.lock().push(format!("{e:#}"));
  }
  // Check the launcher's actual resolution chain again, including overrides and hoisted packages.
  if registry.resolve_binary(&def.id).await.is_some() {
    Outcome::Success
  } else {
    Outcome::Incomplete(tp("host.nativeRepairFailed", &[("agent", &def.name), ("package", package)]))
  }
}

struct Package {
  layout: NativeLayout,
  alias: String,
  name: String,
  version: String,
  executable: String,
}

impl Package {
  async fn read(dir: &Path, layout: NativeLayout, platform: &str, arch: &str) -> Result<Self> {
    let candidates = native_candidates(layout, platform, arch).context("Unsupported npm target")?;
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("package.json")).await?)?;
    let version = semver::Version::parse(manifest["version"].as_str().context("Missing engine version")?)?;
    let mut alias = candidates.package;
    // Never pass arbitrary dependency specs (URLs, scripts or paths) from a local manifest to npm.
    let (name, version, executable) = match layout {
      NativeLayout::DshAddon | NativeLayout::OpenCode => {
        let file = candidates.in_node_modules.first().and_then(|path| path.split_once('/')).context("Missing platform binary path")?.1;
        (alias.clone(), version.to_string(), file.to_owned())
      }
      NativeLayout::CodexVendor => (
        "@openai/codex".to_owned(),
        format!("{version}-{platform}-{arch}"),
        candidates.in_engine.context("Missing Codex vendor path")?,
      ),
      NativeLayout::ClaudeSdk => {
        if platform == "linux" && cli_latest::is_linux_musl() {
          alias.push_str("-musl");
        }
        (alias.clone(), version.to_string(), if platform == "win32" { "claude.exe" } else { "claude" }.to_owned())
      }
    };
    let expected = if name == alias { version.clone() } else { format!("npm:{name}@{version}") };
    ensure!(manifest["optionalDependencies"][&alias] == expected, "Unexpected platform dependency for {alias}");
    Ok(Self { layout, alias, name, version, executable })
  }

  async fn install(
    &self,
    dir: &Path,
    npm: String,
    plan: &Plan,
    cancel: &Cancel,
    log: &Arc<Mutex<Log>>,
    push: &(impl Fn() + Send + Sync),
  ) -> Result<()> {
    // Stage on the same volume. npm must never prune the adapter's other node_modules entries.
    let scope = dir.parent().context("Missing npm scope")?;
    let stage = scope.join(format!(".acpira-{}", crate::util::random_hex(6)));
    fs::create_dir(&stage).await?;
    let result = async {
      let spec = format!("{}@{}", self.name, self.version);
      let mut fetch = plan.clone();
      fetch.program = npm;
      fetch.env.retain(|(key, _)| key != "npm_config_prefix");
      fetch.args = vec![
        "install".into(), "--global=false".into(), "--ignore-scripts".into(), "--no-save".into(), "--package-lock=false".into(), "--prefer-offline".into(),
        "--prefix".into(), stage.to_string_lossy().into_owned(), spec.clone(),
      ];
      log.lock().push(format!("$ npm install --prefix <temp> --ignore-scripts {spec}"));
      push();
      ensure!(!cancel.is_cancelled(), "Cancelled");
      let outcome = run(&fetch, cancel.clone(), log.clone(), push).await;
      ensure!(outcome == Outcome::Success, "npm install {spec}: {outcome:?}");
      let source = stage.join("node_modules").join(&self.name);
      self.validate(&source).await?;
      // Do not run the adapter's lifecycle script. Probe only the staged, version-matched
      // program or native binding before replacing the stub or publishing the package.
      if matches!(self.layout, NativeLayout::OpenCode | NativeLayout::DshAddon) {
        let mut probe = plan.clone();
        if self.layout == NativeLayout::OpenCode {
          probe.program = source.join(&self.executable).to_string_lossy().into_owned();
          probe.args = vec!["--version".into()];
        } else {
          probe.program = resolve_command("node", &[], Os::current(), &ProcessEnv).await.context("Node.js not found")?;
          probe.args = vec!["-e".into(), "require(process.argv[1])".into(), source.to_string_lossy().into_owned()];
        }
        ensure!(!cancel.is_cancelled(), "Cancelled");
        ensure!(run(&probe, cancel.clone(), log.clone(), push).await == Outcome::Success, "Cannot load {spec}");
      }
      self.publish(dir, &source, cancel).await
    }.await;
    let _ = fs::remove_dir_all(stage).await;
    result
  }

  async fn validate(&self, source: &Path) -> Result<()> {
    let pkg: serde_json::Value = serde_json::from_slice(&fs::read(source.join("package.json")).await?)?;
    ensure!(pkg["name"] == self.name && pkg["version"] == self.version, "Unexpected npm package for {}", self.alias);
    ensure!(fs::metadata(source.join(&self.executable)).await?.is_file(), "Missing {}", self.executable);
    if self.layout == NativeLayout::DshAddon {
      ensure!(addon_complete(source, &self.executable).await, "Incomplete native binding for {}", self.alias);
    }
    Ok(())
  }

  async fn publish(&self, dir: &Path, source: &Path, cancel: &Cancel) -> Result<()> {
    if self.layout == NativeLayout::OpenCode {
      ensure!(opencode_needs_install(dir).await, "OpenCode launcher changed during repair");
      let target = dir.join(OPENCODE_BIN);
      fs::create_dir_all(dir.join("bin")).await?;
      ensure!(!cancel.is_cancelled(), "Cancelled");
      return fs::rename(source.join(&self.executable), &target).await.with_context(|| format!("Cannot install {}", target.display()));
    }
    // Prefer npm's normal sibling location. An incomplete copy there can be shadowed by a
    // nearer, engine-private dependency without deleting files or disturbing another adapter.
    let (base, modules) = if self.layout == NativeLayout::DshAddon {
      let loader = addon_loader(dir).await;
      let modules = loader.parent().context("Missing loader directory")?.to_owned();
      (loader, modules)
    } else {
      (dir.to_owned(), dir.parent().and_then(Path::parent).context("Missing node_modules")?.to_owned())
    };
    let sibling = modules.join(&self.alias);
    let dest = if fs::try_exists(&sibling).await? { base.join("node_modules").join(&self.alias) } else { sibling };
    fs::create_dir_all(dest.parent().context("Missing npm scope")?).await?;
    ensure!(!cancel.is_cancelled(), "Cancelled");
    fs::rename(source, &dest).await.with_context(|| format!("Cannot install {}", dest.display()))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::agents::adapter_info::missing_native;
  use serde_json::json;

  #[tokio::test]
  async fn dsh_repairs_the_loaders_dependency_even_when_an_incomplete_copy_is_present() {
    let tmp = tempfile::tempdir().unwrap();
    let modules = tmp.path().join("node_modules/@deepseek-ai/dsh/node_modules");
    let engine = modules.join("node-addon-require-builtin");
    let loader = modules.join("node-addon-native-custom-loader");
    let alias = "node-addon-require-builtin-win32-x64-msvc";
    let file = "prebuilt/win32-x64-msvc-napi-v9.node";
    let layout = NativeLayout::DshAddon;
    let source = tmp.path().join("stage/node_modules").join(alias);
    for dir in [&engine, &loader, &modules.join(alias), &source.join("prebuilt")] {
      fs::create_dir_all(dir).await.unwrap();
    }
    let manifest = json!({"name":"node-addon-require-builtin","version":"0.1.10","optionalDependencies":{(alias):"0.1.10"}});
    fs::write(engine.join("package.json"), manifest.to_string()).await.unwrap();
    fs::write(loader.join("package.json"), r#"{"name":"node-addon-native-custom-loader","version":"0.1.10"}"#).await.unwrap();
    let pkg = json!({"name":alias,"version":"0.1.10"}).to_string();
    fs::write(modules.join(alias).join("package.json"), &pkg).await.unwrap();
    fs::write(source.join("package.json"), &pkg).await.unwrap();
    fs::write(source.join("index.js"), "require('node-addon-native-custom-loader')").await.unwrap();
    fs::write(source.join("prebuilds.json"), json!({"binaries":[{"path":file}]}).to_string()).await.unwrap();
    let spec = Package::read(&engine, layout, "win32", "x64").await.unwrap();
    assert!(spec.validate(&source).await.is_err());
    fs::write(source.join(file), "binding").await.unwrap();
    spec.validate(&source).await.unwrap();
    assert_eq!(missing_native(&engine, layout, "win32", "x64").await.as_deref(), Some(alias));
    spec.publish(&engine, &source, &Cancel::default()).await.unwrap();
    assert!(loader.join("node_modules").join(alias).join(file).is_file());
    assert_eq!(missing_native(&engine, layout, "win32", "x64").await, None);
  }

  #[tokio::test]
  async fn opencode_replaces_only_the_npm_stub_and_preserves_a_concurrent_install() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("node_modules/opencode-ai");
    let source = tmp.path().join("stage/node_modules/opencode-windows-arm64");
    let exe = root.join(OPENCODE_BIN);
    fs::create_dir_all(root.join("bin")).await.unwrap();
    fs::create_dir_all(source.join("bin")).await.unwrap();
    let layout = NativeLayout::OpenCode;
    let alias = "opencode-windows-arm64";
    let manifest = json!({"name":"opencode-ai","version":"1.19.6","optionalDependencies":{(alias):"1.19.6"}});
    fs::write(root.join("package.json"), manifest.to_string()).await.unwrap();
    fs::write(&exe, r#"echo "Error: opencode-ai's postinstall script was not run." >&2"#).await.unwrap();
    assert_eq!(missing_native(&root, layout, "win32", "arm64").await.as_deref(), Some(alias));
    let spec = Package::read(&root, layout, "win32", "arm64").await.unwrap();
    fs::write(source.join("package.json"), json!({"name":alias,"version":"1.19.6"}).to_string()).await.unwrap();
    fs::write(source.join("bin/opencode.exe"), "native").await.unwrap();
    spec.validate(&source).await.unwrap();
    spec.publish(&root, &source, &Cancel::default()).await.unwrap();
    assert_eq!(missing_native(&root, layout, "win32", "arm64").await, None);
    fs::write(source.join("bin/opencode.exe"), "other").await.unwrap();
    assert!(spec.publish(&root, &source, &Cancel::default()).await.is_err());
    assert_eq!(fs::read_to_string(&exe).await.unwrap(), "native");
  }

  #[tokio::test]
  async fn windows_repair_lands_the_exact_alias_without_renaming_the_adapter() {
    let tmp = tempfile::tempdir().unwrap();
    let adapter = tmp.path().join("node_modules/@agentclientprotocol/codex-acp");
    let engine = adapter.join("node_modules/@openai/codex");
    fs::create_dir_all(&engine).await.unwrap();
    let alias = "@openai/codex-win32-x64";
    let manifest = json!({
      "version":"0.180.0", "name":"@openai/codex",
      "optionalDependencies":{(alias):"npm:@openai/codex@0.180.0-win32-x64"}
    });
    fs::write(engine.join("package.json"), manifest.to_string()).await.unwrap();
    let layout = NativeLayout::CodexVendor;
    let spec = Package::read(&engine, layout, "win32", "x64").await.unwrap();
    let source = tmp.path().join("stage/node_modules/@openai/codex");
    let bin = source.join("vendor/x86_64-pc-windows-msvc/bin");
    fs::create_dir_all(&bin).await.unwrap();
    fs::write(source.join("package.json"), r#"{"name":"@openai/codex","version":"0.180.0-win32-x64"}"#).await.unwrap();
    let cancel = Cancel::default();
    assert!(spec.validate(&source).await.is_err(), "npm success without codex.exe is a failure");
    fs::write(bin.join("codex.exe"), "binary").await.unwrap();
    spec.validate(&source).await.unwrap();
    // A partial sibling with a manifest shadows the hoisted copy. Leave both untouched.
    for root in [adapter.as_path(), tmp.path()] {
      let package = root.join("node_modules").join(alias);
      fs::create_dir_all(&package).await.unwrap();
      fs::write(package.join("package.json"), "{}").await.unwrap();
    }
    let hoisted = tmp.path().join("node_modules").join(alias).join("vendor/x86_64-pc-windows-msvc/bin");
    fs::create_dir_all(&hoisted).await.unwrap();
    fs::write(hoisted.join("codex.exe"), "old").await.unwrap();
    assert_eq!(missing_native(&engine, layout, "win32", "x64").await.as_deref(), Some(alias));
    spec.publish(&engine, &source, &cancel).await.unwrap();
    assert_eq!(missing_native(&engine, layout, "win32", "x64").await, None);
    assert_eq!(fs::read_to_string(hoisted.join("codex.exe")).await.unwrap(), "old");
    assert_eq!(fs::read_to_string(adapter.join("node_modules").join(alias).join("package.json")).await.unwrap(), "{}");
  }

  #[tokio::test]
  async fn sdk_repair_accepts_only_the_matching_platform_package() {
    let tmp = tempfile::tempdir().unwrap();
    let alias = "@anthropic-ai/claude-agent-sdk-win32-arm64";
    for (dep, ok) in [("0.3.355", true), ("0.3.354", false), ("file:../other", false)] {
      let manifest = json!({"version":"0.3.355","optionalDependencies":{(alias):dep}});
      fs::write(tmp.path().join("package.json"), manifest.to_string()).await.unwrap();
      let spec = Package::read(tmp.path(), NativeLayout::ClaudeSdk, "win32", "arm64").await;
      assert_eq!(spec.is_ok(), ok);
      if let Ok(spec) = spec {
        assert_eq!((spec.name.as_str(), spec.executable.as_str()), (alias, "claude.exe"));
      }
    }
  }
}
