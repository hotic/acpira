//! Cargo's adapter to the repository source-unit gate. Each package checks its own sources, not its dependencies.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn check() {
  let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo supplies the package directory"));
  let Some(repo) = manifest.ancestors().find(|dir| dir.join("scripts/check-source-units.mjs").is_file()) else {
    println!("cargo::error=Source-unit checker not found; build from the Acpira source checkout");
    return;
  };
  check_at(&manifest, repo);
}

fn check_at(manifest: &Path, repo: &Path) {
  let scripts = repo.join("scripts/check-source-units.mjs");
  println!("cargo::rerun-if-changed={}", scripts.display());
  println!("cargo::rerun-if-changed={}", repo.join("pnpm-lock.yaml").display());
  println!("cargo::rerun-if-env-changed=PATH");
  let mut command = Command::new("node");
  command.current_dir(manifest).arg(&scripts);
  // Explicit watches replace Cargo's default package-file tracking. Watch the package, including newly created
  // target directories (examples/ is a build target even if it was absent on the previous run).
  println!("cargo::rerun-if-changed=.");
  command.arg(manifest);
  match command.output() {
    Ok(output) if output.status.success() => {}
    Ok(output) => {
      // Cargo hides a build script's stderr unless run with -vv; surface each definition at normal verbosity.
      let diagnostics = String::from_utf8_lossy(&output.stderr);
      if diagnostics.trim().is_empty() {
        println!("cargo::error=Source-unit check exited with {}", output.status);
      } else {
        for line in diagnostics.lines() {
          println!("cargo::error={line}");
        }
      }
    }
    Err(error) => println!("cargo::error=Cannot run source-unit check: {error}. Install Node.js and run `pnpm install`."),
  }
}
