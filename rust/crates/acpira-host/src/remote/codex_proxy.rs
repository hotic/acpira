//! Stdio JSON-RPC proxy preserving a POSIX SSH workspace between `codex-acp` and `codex app-server`.
//! On macOS, codex-acp 2.17.0 can resolve the remote cwd against this machine's symlinks and select `local`.
//!
//! `codex-acp` forwards only the legacy top-level `cwd` to `codex app-server` (`thread/start`,
//! `turn/start`, etc.) without `environments`. On Windows, `codex app-server` treats a POSIX
//! path such as `/mnt/server/Mobius` as non-absolute (`Path::is_absolute` is false without a
//! drive letter), resolves it against the local working directory (`C:\mnt\server\Mobius`), and
//! builds `file:///C:/mnt/server/Mobius` for the remote exec-server, which Linux rejects.
//!
//! OpenAI's `codex app-server` natively preserves target-OS paths when `environments` carries
//! `{ environmentId: "remote", cwd: "<posix-path>" }` (`TurnEnvironmentParams`). When local OS
//! is Windows and the SSH folder is POSIX, Acpira sets `CODEX_PATH` to its own executable plus
//! `ACPIRA_CODEX_PROXY_*` env vars so `codex-acp` launches this proxy, which injects the remote
//! `environments` entry on `thread/start`, `turn/start`, and path-updating settings calls while
//! passing `stdout`/`stderr` and non-`app-server` subcommands (`--version`, `debug`) straight
//! through to the real `codex` binary.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Stdio;

use acpira_shared::transcript::StrMap;
use serde_json::{Map, Value, json};

use crate::acp::agents::registry::AgentDef;
use crate::platform::command::Os;

/// Target `codex` executable (or `bin/codex.js` when `ENV_RUNNER` is also set).
pub const ENV_TARGET: &str = "ACPIRA_CODEX_PROXY_TARGET";
/// Optional runtime executable (e.g. `node`) used to launch `ENV_TARGET` when it is a JS entry.
pub const ENV_RUNNER: &str = "ACPIRA_CODEX_PROXY_RUNNER";
/// Default POSIX working directory on the remote SSH host for this session.
pub const ENV_CWD: &str = "ACPIRA_CODEX_PROXY_CWD";
/// User's original `CODEX_PATH`, restored for the spawned `codex` child (removed when absent).
pub const ENV_ORIG_PATH: &str = "ACPIRA_CODEX_PROXY_ORIG_PATH";
/// `@openai/codex` package root forwarded as `CODEX_MANAGED_PACKAGE_ROOT` when bypassing `codex.js`.
pub const ENV_PACKAGE_ROOT: &str = "ACPIRA_CODEX_PROXY_PACKAGE_ROOT";

const ALL_PROXY_ENVS: [&str; 5] = [ENV_TARGET, ENV_RUNNER, ENV_CWD, ENV_ORIG_PATH, ENV_PACKAGE_ROOT];
const REMOTE_ENVIRONMENT_ID: &str = "remote";

/// Target executable the proxy spawns once `CODEX_PATH` points at this binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalTarget {
  pub target: String,
  pub runner: Option<String>,
  pub orig_codex_path: Option<String>,
  pub package_root: Option<String>,
}

/// Interpose only when Windows interprets the path as a drive path or macOS resolves a local alias.
pub fn needs_proxy(local_os: Os, remote_cwd: &str) -> bool {
  is_posix_abs(remote_cwd) && (local_os == Os::Windows || macos_alias(remote_cwd).is_some())
}

fn macos_alias(remote_cwd: &str) -> Option<String> {
  if !cfg!(target_os = "macos") {
    return None;
  }
  // Match the adapter's realpath comparison; this path is never used as a remote execution target.
  let local = std::fs::canonicalize(remote_cwd).ok()?.into_os_string().into_string().ok()?;
  (local != remote_cwd).then_some(local)
}

/// Whether this process was launched by `codex-acp` through `CODEX_PATH` as a Codex proxy.
pub fn is_active() -> bool {
  std::env::var_os(ENV_TARGET).is_some_and(|v| !v.is_empty())
}

fn is_posix_abs(path: &str) -> bool {
  path.starts_with('/') && !path.contains('\0')
}

/// Resolve the real local `codex` executable (or `node` + `bin/codex.js`) behind `codex-acp`.
pub async fn resolve_local_target(codex: &super::codex_exec::LocalCodex, def: &AgentDef) -> Option<LocalTarget> {
  if let Some(over) = super::codex_exec::override_path(def) {
    let resolved = crate::acp::agents::registry::resolve_command(&over, &[], Os::current(), &crate::acp::agents::launch::ProcessEnv)
      .await
      .unwrap_or_else(|| over.clone());
    return Some(LocalTarget { target: resolved, runner: None, orig_codex_path: Some(over), package_root: None });
  }
  let pkg = codex.package.as_deref()?;
  let (platform, arch) = local_node_target()?;
  if let Some(vendor) = super::codex_exec::installed_vendor(pkg, platform, arch).await {
    let exe = if platform == "win32" { "codex.exe" } else { "codex" };
    let bin = vendor.join("bin").join(exe);
    if tokio::fs::metadata(&bin).await.is_ok_and(|m| m.is_file()) {
      return Some(LocalTarget {
        target: crate::platform::paths::for_cli(bin).to_string_lossy().into_owned(),
        runner: None,
        orig_codex_path: None,
        package_root: Some(crate::platform::paths::for_cli(pkg.to_path_buf()).to_string_lossy().into_owned()),
      });
    }
  }
  let js = pkg.join("bin").join("codex.js");
  if tokio::fs::metadata(&js).await.is_ok_and(|m| m.is_file()) {
    let node = crate::acp::agents::registry::resolve_command("node", &[], Os::current(), &crate::acp::agents::launch::ProcessEnv).await?;
    return Some(LocalTarget {
      target: crate::platform::paths::for_cli(js).to_string_lossy().into_owned(),
      runner: Some(node),
      orig_codex_path: None,
      package_root: None,
    });
  }
  None
}

fn local_node_target() -> Option<(&'static str, &'static str)> {
  let platform = match std::env::consts::OS {
    "windows" => "win32",
    "macos" => "darwin",
    "linux" => "linux",
    _ => return None,
  };
  let arch = match std::env::consts::ARCH {
    "x86_64" => "x64",
    "aarch64" => "arm64",
    _ => return None,
  };
  Some((platform, arch))
}

/// Build the env overrides that interpose `exe` as `CODEX_PATH` for a cross-OS remote session.
pub fn proxy_env(exe: &Path, target: &LocalTarget, remote_cwd: &str) -> StrMap {
  let mut env = StrMap::new();
  let exe = crate::platform::paths::for_cli(exe.to_path_buf());
  env.insert(super::codex_exec::OVERRIDE_ENV.to_owned(), exe.to_string_lossy().into_owned());
  env.insert(ENV_TARGET.to_owned(), target.target.clone());
  env.insert(ENV_CWD.to_owned(), remote_cwd.to_owned());
  if let Some(runner) = &target.runner {
    env.insert(ENV_RUNNER.to_owned(), runner.clone());
  }
  if let Some(orig) = &target.orig_codex_path {
    env.insert(ENV_ORIG_PATH.to_owned(), orig.clone());
  }
  if let Some(root) = &target.package_root {
    env.insert(ENV_PACKAGE_ROOT.to_owned(), root.clone());
  }
  env
}

/// Run the proxy process for `args` (argv without program name) and return the child's exit code.
pub fn run(args: &[String]) -> i32 {
  let Some(target) = std::env::var(ENV_TARGET).ok().filter(|v| !v.is_empty()) else {
    eprintln!("[acpira] codex proxy: missing {ENV_TARGET}");
    return 1;
  };
  let runner = std::env::var(ENV_RUNNER).ok().filter(|v| !v.is_empty());
  let default_cwd = std::env::var(ENV_CWD).ok().filter(|v| is_posix_abs(v));

  let mut cmd = build_command(&target, runner.as_deref(), args);
  if !is_app_server(args) || default_cwd.is_none() {
    cmd.stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    return match cmd.status() {
      Ok(status) => exit_code(status),
      Err(err) => {
        eprintln!("[acpira] codex proxy: failed to spawn {target}: {err}");
        1
      }
    };
  }

  let default_cwd = default_cwd.unwrap_or_default();
  cmd.stdin(Stdio::piped()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
  let mut child = match cmd.spawn() {
    Ok(child) => child,
    Err(err) => {
      eprintln!("[acpira] codex proxy: failed to spawn {target}: {err}");
      return 1;
    }
  };
  let Some(mut child_stdin) = child.stdin.take() else {
    let _ = child.kill();
    return 1;
  };

  // Forward stdin on a worker thread so the main thread waits on the child directly: if the child
  // exits on its own, we exit promptly and close inherited stdout/stderr instead of deadlocking
  // on a blocked stdin read.
  std::thread::spawn(move || {
    let mut reader = BufReader::new(std::io::stdin().lock());
    let mut state = RewriteState::new(default_cwd);
    let mut buf = Vec::new();
    loop {
      buf.clear();
      match reader.read_until(b'\n', &mut buf) {
        Ok(0) => break,
        Ok(_) => {
          let line = std::str::from_utf8(&buf).ok().map(|s| s.trim_end_matches(['\r', '\n']));
          let wrote = match line.and_then(|s| state.rewrite_line(s)) {
            Some(rewritten) => child_stdin.write_all(rewritten.as_bytes()).and_then(|()| child_stdin.write_all(b"\n")),
            None => child_stdin.write_all(&buf),
          };
          if wrote.and_then(|()| child_stdin.flush()).is_err() {
            break;
          }
        }
        Err(_) => break,
      }
    }
    drop(child_stdin);
  });

  match child.wait() {
    Ok(status) => exit_code(status),
    Err(err) => {
      eprintln!("[acpira] codex proxy: wait failed: {err}");
      1
    }
  }
}

fn build_command(target: &str, runner: Option<&str>, args: &[String]) -> std::process::Command {
  let (program, forwarded): (&str, Vec<String>) = match runner {
    Some(r) => (r, std::iter::once(target.to_owned()).chain(args.iter().cloned()).collect()),
    None => (target, args.to_vec()),
  };
  let spec = crate::platform::command::spawn_spec(program, &forwarded, Os::current(), std::env::var("ComSpec").ok().as_deref());
  let mut cmd = std::process::Command::new(&spec.command);
  crate::platform::command::no_window_std(&mut cmd);
  #[cfg(windows)]
  if spec.verbatim {
    use std::os::windows::process::CommandExt;
    for arg in &spec.args {
      cmd.raw_arg(arg);
    }
  } else {
    cmd.args(&spec.args);
  }
  #[cfg(not(windows))]
  cmd.args(&spec.args);

  for key in ALL_PROXY_ENVS {
    cmd.env_remove(key);
  }
  match std::env::var(ENV_ORIG_PATH).ok().filter(|v| !v.is_empty()) {
    Some(orig) => {
      cmd.env(super::codex_exec::OVERRIDE_ENV, orig);
    }
    None => {
      cmd.env_remove(super::codex_exec::OVERRIDE_ENV);
    }
  }
  if let Some(root) = std::env::var(ENV_PACKAGE_ROOT).ok().filter(|v| !v.is_empty()) {
    cmd.env("CODEX_MANAGED_PACKAGE_ROOT", root);
  }
  cmd
}

fn is_app_server(args: &[String]) -> bool {
  let mut i = 0;
  while let Some(arg) = args.get(i) {
    if arg == "app-server" {
      return true;
    }
    if matches!(arg.as_str(), "-c" | "--config" | "-p" | "--profile" | "-C" | "--cd") {
      i += 2;
    } else if arg.starts_with('-') {
      i += 1;
    } else {
      return false;
    }
  }
  false
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
  if let Some(code) = status.code() {
    return code;
  }
  #[cfg(unix)]
  {
    use std::os::unix::process::ExitStatusExt;
    if let Some(sig) = status.signal() {
      return 128 + sig;
    }
  }
  1
}

/// Stateful per-connection JSON-RPC request rewriter (tracks per-thread POSIX cwds seen on
/// `thread/resume` / `thread/fork` so subsequent `turn/start` calls inherit them).
pub struct RewriteState {
  default_cwd: String,
  macos_alias: Option<String>,
  thread_cwds: HashMap<String, String>,
}

impl RewriteState {
  pub fn new(default_cwd: String) -> Self {
    Self { macos_alias: macos_alias(&default_cwd), default_cwd, thread_cwds: HashMap::new() }
  }

  /// Rewrite one newline-delimited JSON-RPC message when it needs `environments` (or
  /// `experimentalApi` opt-in). Returns `None` when the original bytes should pass through as-is.
  pub fn rewrite_line(&mut self, line: &str) -> Option<String> {
    if !line.contains("method") {
      return None;
    }
    let mut msg: Value = serde_json::from_str(line).ok()?;
    let method = msg.get("method").and_then(Value::as_str)?.to_owned();
    if let Some(alias) = &self.macos_alias {
      let changed = restore_remote_cwd(&method, msg.get_mut("params")?, alias, &self.default_cwd);
      return changed.then(|| msg.to_string());
    }
    let changed = match method.as_str() {
      "initialize" => ensure_experimental_api(&mut msg),
      "thread/start" => self.rewrite_thread_start(&mut msg),
      "thread/resume" | "thread/fork" => {
        self.record_thread_cwd(&msg);
        false
      }
      "turn/start" => self.rewrite_turn_start(&mut msg),
      "thread/settings/update" | "turn/settings/update" => self.rewrite_settings_update(&mut msg),
      _ => false,
    };
    if changed { serde_json::to_string(&msg).ok() } else { None }
  }

  fn record_thread_cwd(&mut self, msg: &Value) {
    let Some(params) = msg.get("params").and_then(Value::as_object) else { return };
    let Some(tid) = params.get("threadId").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return };
    let Some(cwd) = params.get("cwd").and_then(Value::as_str).filter(|s| is_posix_abs(s)) else { return };
    self.thread_cwds.insert(tid.to_owned(), cwd.to_owned());
  }

  fn cwd_for_thread<'a>(&'a self, params: &Map<String, Value>) -> &'a str {
    params
      .get("threadId")
      .and_then(Value::as_str)
      .and_then(|tid| self.thread_cwds.get(tid))
      .map(String::as_str)
      .unwrap_or(&self.default_cwd)
  }

  fn rewrite_thread_start(&self, msg: &mut Value) -> bool {
    let Some(params) = msg.get_mut("params").and_then(Value::as_object_mut) else { return false };
    if has_environments(params) {
      return false;
    }
    let cwd = params.get("cwd").and_then(Value::as_str).filter(|s| is_posix_abs(s)).unwrap_or(&self.default_cwd).to_owned();
    let roots = take_posix_roots(params);
    params.insert("environments".to_owned(), json!([env_entry(&cwd, roots)]));
    true
  }

  fn rewrite_turn_start(&self, msg: &mut Value) -> bool {
    let Some(params) = msg.get_mut("params").and_then(Value::as_object_mut) else { return false };
    if has_environments(params) {
      return false;
    }
    let cwd = take_posix_cwd(params).unwrap_or_else(|| self.cwd_for_thread(params).to_owned());
    let roots = take_posix_roots(params);
    params.insert("environments".to_owned(), json!([env_entry(&cwd, roots)]));
    true
  }

  fn rewrite_settings_update(&self, msg: &mut Value) -> bool {
    let Some(params) = msg.get_mut("params").and_then(Value::as_object_mut) else { return false };
    if has_environments(params) {
      return false;
    }
    let has_posix_cwd = params.get("cwd").and_then(Value::as_str).is_some_and(is_posix_abs);
    let has_posix_roots = has_posix_workspace_roots(params);
    if !has_posix_cwd && !has_posix_roots {
      return false;
    }
    let cwd = take_posix_cwd(params).unwrap_or_else(|| self.cwd_for_thread(params).to_owned());
    let roots = take_posix_roots(params);
    params.insert("environments".to_owned(), json!([env_entry(&cwd, roots)]));
    true
  }
}

/// codex-acp 2.17.0 resolves only the primary workspace. Extra roots and permission profiles are independent.
fn restore_remote_cwd(method: &str, params: &mut Value, alias: &str, remote: &str) -> bool {
  let target = match method {
    "turn/start" => {
      let Some([env]) = params.get_mut("environments").and_then(Value::as_array_mut).map(Vec::as_mut_slice) else { return false };
      if env["environmentId"] != "local" || env["cwd"] != alias {
        return false;
      }
      env["environmentId"] = REMOTE_ENVIRONMENT_ID.into();
      env["cwd"] = remote.into();
      env
    }
    "thread/start" | "thread/resume" | "thread/fork" if params["cwd"] == remote && params["environments"].is_null() => params,
    "thread/settings/update" if params["cwd"] == alias && params["environments"].is_null() => {
      // Goal turns get their cwd here rather than from turn/start.
      params["cwd"] = remote.into();
      return true;
    }
    _ => return false,
  };
  if let Some(primary) = target.get_mut("runtimeWorkspaceRoots").and_then(|roots| roots.get_mut(0))
    && primary.as_str() == Some(alias)
  {
    *primary = remote.into();
    return true;
  }
  method == "turn/start"
}

fn ensure_experimental_api(msg: &mut Value) -> bool {
  let Some(params) = msg.get_mut("params").and_then(Value::as_object_mut) else { return false };
  if params.get("capabilities").and_then(|c| c.get("experimentalApi")) == Some(&Value::Bool(true)) {
    return false;
  }
  if !params.get("capabilities").is_some_and(Value::is_object) {
    params.insert("capabilities".to_owned(), json!({}));
  }
  if let Some(caps) = params.get_mut("capabilities").and_then(Value::as_object_mut) {
    caps.insert("experimentalApi".to_owned(), Value::Bool(true));
    return true;
  }
  false
}

fn has_environments(params: &Map<String, Value>) -> bool {
  params.get("environments").is_some_and(|v| !v.is_null())
}

fn take_posix_cwd(params: &mut Map<String, Value>) -> Option<String> {
  let posix = params.get("cwd").and_then(Value::as_str).filter(|s| is_posix_abs(s))?.to_owned();
  params.remove("cwd");
  Some(posix)
}

fn has_posix_workspace_roots(params: &Map<String, Value>) -> bool {
  params
    .get("runtimeWorkspaceRoots")
    .and_then(Value::as_array)
    .is_some_and(|roots| roots.iter().any(|r| r.as_str().is_some_and(is_posix_abs)))
}

/// Move top-level `runtimeWorkspaceRoots` containing POSIX paths into `environments[0]`.
/// Top-level `runtimeWorkspaceRoots` deserializes as host `AbsolutePathBuf` in `codex app-server`,
/// which rejects or drive-prefixes POSIX paths on Windows; `TurnEnvironmentParams` preserves them
/// as `LegacyAppPathString`.
fn take_posix_roots(params: &mut Map<String, Value>) -> Option<Vec<String>> {
  if !has_posix_workspace_roots(params) {
    return None;
  }
  let raw = params.remove("runtimeWorkspaceRoots")?;
  let roots: Vec<String> = raw.as_array()?.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
  (!roots.is_empty()).then_some(roots)
}

fn env_entry(cwd: &str, roots: Option<Vec<String>>) -> Value {
  let mut obj = Map::new();
  obj.insert("environmentId".to_owned(), Value::String(REMOTE_ENVIRONMENT_ID.to_owned()));
  obj.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
  if let Some(roots) = roots {
    obj.insert("runtimeWorkspaceRoots".to_owned(), json!(roots));
  }
  Value::Object(obj)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn windows_proxy_requires_a_posix_path() {
    assert!(needs_proxy(Os::Windows, "/mnt/server/Mobius"));
    assert!(needs_proxy(Os::Windows, "/"));
    assert!(!needs_proxy(Os::Windows, r"C:\work\Mobius"));
    assert!(!needs_proxy(Os::Windows, "relative/path"));
    assert!(!needs_proxy(Os::Posix, "/mnt/server/Mobius"));
  }

  #[cfg(target_os = "macos")]
  #[test]
  fn macos_proxy_only_opens_for_a_local_alias() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap();
    let alias = real.join("link");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    assert!(needs_proxy(Os::Posix, alias.to_str().unwrap()));
    assert!(!needs_proxy(Os::Posix, real.to_str().unwrap()));
    assert!(!needs_proxy(Os::Posix, real.join("remote-only").to_str().unwrap()));
  }

  #[test]
  fn macos_alias_restores_only_the_remote_primary_workspace() {
    let mut state = RewriteState { macos_alias: Some("/private/tmp".into()), ..RewriteState::new("/tmp".into()) };
    let roots = json!(["/private/tmp", "/shared", "/private/tmp/extra"]);
    let remote_roots = json!(["/tmp", "/shared", "/private/tmp/extra"]);
    let mut rewrite = |method: &str, params: Value| {
      let req = json!({"method":method, "params":params});
      state.rewrite_line(&req.to_string()).map(|s| serde_json::from_str::<Value>(&s).unwrap()["params"].clone())
    };
    for method in ["thread/start", "thread/resume", "thread/fork"] {
      let setup = json!({"cwd":"/tmp","runtimeWorkspaceRoots":roots});
      assert_eq!(rewrite(method, setup), Some(json!({"cwd":"/tmp","runtimeWorkspaceRoots":remote_roots})));
    }
    let env = json!({"environmentId":"local","cwd":"/private/tmp","runtimeWorkspaceRoots":roots});
    let turn = json!({"environments":[env],"permissions":"team-profile","cwd":"/tmp"});
    let mut expected = turn.clone();
    expected["environments"][0] = json!({"environmentId":"remote","cwd":"/tmp","runtimeWorkspaceRoots":remote_roots});
    assert_eq!(rewrite("turn/start", turn), Some(expected.clone()));
    assert_eq!(rewrite("turn/start", expected), None);
    assert_eq!(rewrite("turn/start", json!({"environments":[{"environmentId":"custom","cwd":"/private/tmp"}]})), None);
    assert_eq!(rewrite("thread/settings/update", json!({"cwd":"/private/tmp"})), Some(json!({"cwd":"/tmp"})));
    assert_eq!(rewrite("thread/settings/update", json!({"cwd":"/shared"})), None);
  }

  #[test]
  fn app_server_arg_detection_handles_leading_flags_and_other_subcommands() {
    let args = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert!(is_app_server(&args(&["app-server"])));
    assert!(is_app_server(&args(&["app-server", "-c", "hooks={}"])));
    assert!(is_app_server(&args(&["-c", "foo=bar", "app-server"])));
    assert!(!is_app_server(&args(&["--version"])));
    assert!(!is_app_server(&args(&["debug", "models", "--bundled"])));
    assert!(!is_app_server(&args(&["exec", "app-server"])));
  }

  #[test]
  fn initialize_enables_experimental_api_only_when_missing() {
    let mut state = RewriteState::new("/mnt/server/Mobius".into());
    let already = r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"codex-acp"},"capabilities":{"experimentalApi":true}}}"#;
    assert_eq!(state.rewrite_line(already), None);

    let missing = r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"codex-acp"},"capabilities":null}}"#;
    let out: Value = serde_json::from_str(&state.rewrite_line(missing).unwrap()).unwrap();
    assert_eq!(out["params"]["capabilities"]["experimentalApi"], true);
    assert_eq!(out["params"]["clientInfo"]["name"], "codex-acp");
  }

  #[test]
  fn thread_start_injects_remote_environment_with_posix_cwd() {
    let mut state = RewriteState::new("/mnt/server/Mobius".into());
    let req = json!({
      "id": 2,
      "method": "thread/start",
      "params": {
        "cwd": "/mnt/server/Mobius",
        "modelProvider": "openai"
      }
    });
    let out: Value = serde_json::from_str(&state.rewrite_line(&req.to_string()).unwrap()).unwrap();
    assert_eq!(out["params"]["cwd"], "/mnt/server/Mobius");
    assert_eq!(out["params"]["environments"], json!([{ "environmentId": "remote", "cwd": "/mnt/server/Mobius" }]));

    // Explicit environments are left alone
    let explicit = json!({
      "id": 3,
      "method": "thread/start",
      "params": {
        "cwd": "/mnt/server/Mobius",
        "environments": [{ "environmentId": "custom", "cwd": "/opt/app" }]
      }
    });
    assert_eq!(state.rewrite_line(&explicit.to_string()), None);
  }

  #[test]
  fn turn_start_injects_remote_environment_and_moves_posix_workspace_roots() {
    let mut state = RewriteState::new("/mnt/server/Mobius".into());
    let req = json!({
      "id": 4,
      "method": "turn/start",
      "params": {
        "threadId": "t-1",
        "input": [{ "type": "text", "text": "ls" }],
        "permissions": "custom-profile",
        "runtimeWorkspaceRoots": ["/mnt/server/Mobius", "/mnt/server/shared"]
      }
    });
    let out: Value = serde_json::from_str(&state.rewrite_line(&req.to_string()).unwrap()).unwrap();
    assert!(out["params"].get("runtimeWorkspaceRoots").is_none());
    assert_eq!(
      out["params"]["environments"],
      json!([{
        "environmentId": "remote",
        "cwd": "/mnt/server/Mobius",
        "runtimeWorkspaceRoots": ["/mnt/server/Mobius", "/mnt/server/shared"]
      }])
    );
  }

  #[test]
  fn resume_records_thread_cwd_for_subsequent_turn_start() {
    let mut state = RewriteState::new("/mnt/server/default".into());
    let resume = json!({
      "id": 5,
      "method": "thread/resume",
      "params": { "threadId": "t-resumed", "cwd": "/mnt/server/Mobius" }
    });
    assert_eq!(state.rewrite_line(&resume.to_string()), None);

    let turn = json!({
      "id": 6,
      "method": "turn/start",
      "params": { "threadId": "t-resumed", "input": [] }
    });
    let out: Value = serde_json::from_str(&state.rewrite_line(&turn.to_string()).unwrap()).unwrap();
    assert_eq!(out["params"]["environments"], json!([{ "environmentId": "remote", "cwd": "/mnt/server/Mobius" }]));
  }

  #[test]
  fn settings_update_rewrites_only_when_carrying_posix_paths() {
    let mut state = RewriteState::new("/mnt/server/Mobius".into());
    let mode_only = json!({
      "id": 7,
      "method": "thread/settings/update",
      "params": { "threadId": "t-1", "collaborationMode": { "mode": "plan" } }
    });
    assert_eq!(state.rewrite_line(&mode_only.to_string()), None);

    let with_cwd = json!({
      "id": 8,
      "method": "thread/settings/update",
      "params": { "threadId": "t-1", "cwd": "/mnt/server/other" }
    });
    let out: Value = serde_json::from_str(&state.rewrite_line(&with_cwd.to_string()).unwrap()).unwrap();
    assert!(out["params"].get("cwd").is_none());
    assert_eq!(out["params"]["environments"], json!([{ "environmentId": "remote", "cwd": "/mnt/server/other" }]));
  }

  #[test]
  fn unrelated_messages_and_non_json_pass_through() {
    let mut state = RewriteState::new("/mnt/server/Mobius".into());
    assert_eq!(state.rewrite_line(r#"{"id":9,"result":{"ok":true}}"#), None);
    assert_eq!(state.rewrite_line(r#"{"id":10,"method":"model/list","params":{}}"#), None);
    assert_eq!(state.rewrite_line("not json"), None);
  }
}
