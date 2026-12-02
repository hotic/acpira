//! `acpira engine` against a stand-in for the machine's running engine: an older one is asked to hand the endpoint over
//! and the real engine starts in its place; a newer one is left alone and named. `--attach` carries a wire to it

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use acpira_host::machine_engine::ensure::socket_path;
#[cfg(unix)]
use crate::fake_or_skip;

/// Answers probes as `version`; a drain is recorded, answered, and the socket given up like a real engine does
#[cfg(unix)]
fn stand_in(socket: &Path, version: &'static str) -> Arc<Mutex<Vec<Value>>> {
  stand_in_with(socket, version, false)
}

#[cfg(unix)]
fn stand_in_with(socket: &Path, version: &'static str, keychain_locked_ssh: bool) -> Arc<Mutex<Vec<Value>>> {
  std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
  let listener = tokio::net::UnixListener::bind(socket).unwrap();
  let drains = Arc::new(Mutex::new(vec![]));
  let (seen, path) = (drains.clone(), socket.to_path_buf());
  tokio::spawn(async move {
    loop {
      let Ok((stream, _)) = listener.accept().await else { return };
      let (read, mut write) = stream.into_split();
      let mut lines = BufReader::new(read).lines();
      let Ok(Some(line)) = lines.next_line().await else { continue };
      let msg: Value = serde_json::from_str(&line).unwrap();
      match msg["type"].as_str() {
        Some("probe") => {
          let ok = json!({
            "type": "probeOk",
            "requestId": msg["requestId"],
            "version": version,
            "pid": 1,
            "protocolVersion": 1,
            "protocolMin": 1,
            "draining": false,
            "keychainLockedSsh": keychain_locked_ssh,
          });
          write.write_all(format!("{ok}\n").as_bytes()).await.unwrap();
        }
        Some("drain") => {
          seen.lock().unwrap().push(msg.clone());
          write.write_all(format!("{}\n", json!({ "type": "drainOk", "requestId": msg["requestId"] })).as_bytes()).await.unwrap();
          let _ = std::fs::remove_file(&path);
          return;
        }
        _ => {}
      }
    }
  });
  drains
}

/// Windows: the pipe as an engine serves it. A drained one offers no instance from then on but keeps the one it was
/// asked on for a while, as an engine keeps its wires until the successor answers: the successor joins the pipe meanwhile
#[cfg(windows)]
fn stand_in(socket: &Path, version: &'static str) -> Arc<Mutex<Vec<Value>>> {
  stand_in_with(socket, version, false)
}

#[cfg(windows)]
fn stand_in_with(socket: &Path, version: &'static str, keychain_locked_ssh: bool) -> Arc<Mutex<Vec<Value>>> {
  use tokio::net::windows::named_pipe::ServerOptions;
  let name = socket.to_path_buf();
  let mut server = ServerOptions::new().first_pipe_instance(true).create(&name).unwrap();
  let drains = Arc::new(Mutex::new(vec![]));
  let seen = drains.clone();
  tokio::spawn(async move {
    loop {
      if server.connect().await.is_err() {
        return;
      }
      let mut conn = std::mem::replace(&mut server, ServerOptions::new().create(&name).unwrap());
      let mut line = String::new();
      if BufReader::new(&mut conn).read_line(&mut line).await.is_err() {
        continue;
      }
      let msg: Value = serde_json::from_str(&line).unwrap();
      match msg["type"].as_str() {
        Some("probe") => {
          let ok = json!({
            "type": "probeOk",
            "requestId": msg["requestId"],
            "version": version,
            "pid": 1,
            "protocolVersion": 1,
            "protocolMin": 1,
            "draining": false,
            "keychainLockedSsh": keychain_locked_ssh,
          });
          conn.write_all(format!("{ok}\n").as_bytes()).await.unwrap();
        }
        Some("drain") => {
          seen.lock().unwrap().push(msg.clone());
          conn.write_all(format!("{}\n", json!({ "type": "drainOk", "requestId": msg["requestId"] })).as_bytes()).await.unwrap();
          drop(server);
          tokio::time::sleep(std::time::Duration::from_secs(3)).await;
          return;
        }
        _ => {}
      }
    }
  });
  drains
}

async fn ensure(home: &Path) -> Value {
  let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_acpira"))
    .args(["engine", "--home"])
    .arg(home)
    .args(["--idle-grace", "1"])
    .env_remove("ACPIRA_HOME")
    .env("ACPIRA_CATALOG_REFRESH", "0")
    .env("ACPIRA_LOGIN_PATH", "0")
    .output()
    .await
    .unwrap();
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
  serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap()
}

/// A short data root: the socket must fit a Unix socket path
fn home() -> (tempfile::TempDir, PathBuf) {
  #[cfg(unix)]
  let dir = tempfile::Builder::new().prefix("me").tempdir_in("/tmp").unwrap();
  #[cfg(windows)]
  let dir = tempfile::tempdir().unwrap();
  let home = dir.path().join("h");
  (dir, home)
}

fn stop(pid: u64) {
  #[cfg(unix)]
  // SAFETY: kill has no memory effects; SIGTERM runs the engine's normal teardown
  unsafe {
    libc::kill(pid as i32, libc::SIGTERM);
  }
  #[cfg(windows)]
  let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output();
}

/// `acpira engine --attach`: a probe written to its stdin is answered on its stdout by the engine `pid`, and closing
/// stdin ends it cleanly
async fn attach_answers(home: &Path, pid: u64) {
  use std::process::Stdio;
  let mut relay = tokio::process::Command::new(env!("CARGO_BIN_EXE_acpira"))
    .args(["engine", "--home"])
    .arg(home)
    .arg("--attach")
    .env_remove("ACPIRA_HOME")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .spawn()
    .unwrap();
  let mut stdin = relay.stdin.take().unwrap();
  stdin.write_all(b"{\"type\":\"probe\",\"requestId\":\"r\"}\n").await.unwrap();
  let mut lines = BufReader::new(relay.stdout.take().unwrap()).lines();
  let answer = tokio::time::timeout(std::time::Duration::from_secs(20), lines.next_line()).await.unwrap().unwrap().unwrap();
  let answer: Value = serde_json::from_str(&answer).unwrap();
  assert_eq!((answer["type"].as_str(), answer["pid"].as_u64()), (Some("probeOk"), Some(pid)));
  drop(stdin);
  let status = tokio::time::timeout(std::time::Duration::from_secs(10), relay.wait()).await.unwrap().unwrap();
  assert!(status.success());
}

#[tokio::test]
async fn an_older_engine_hands_over_and_this_build_serves_from_its_landed_copy() {
  let (_dir, home) = home();
  let drains = stand_in(&socket_path(&home), "0.0.1");
  let reached = ensure(&home).await;
  assert_eq!(reached["version"], acpira_shared::version::VERSION);
  assert_eq!(reached["socket"].as_str().map(PathBuf::from), Some(socket_path(&home)));
  let asked = drains.lock().unwrap().clone();
  assert_eq!(asked.len(), 1);
  assert_eq!(asked[0]["version"], acpira_shared::version::VERSION);
  // The engine runs from its copy under the data root, and the next shell reaches the same one
  let pid = reached["pid"].as_u64().unwrap();
  let again = ensure(&home).await;
  assert_eq!(again["pid"].as_u64(), Some(pid));
  let landed: Vec<_> = std::fs::read_dir(home.join("engine")).unwrap().flatten().filter(|e| e.path().is_dir()).collect();
  assert_eq!(landed.len(), 1);
  attach_answers(&home, pid).await;
  stop(pid);
}

#[tokio::test]
async fn a_newer_engine_is_left_running() {
  let (_dir, home) = home();
  let drains = stand_in(&socket_path(&home), "999.0.0");
  let reached = ensure(&home).await;
  assert_eq!(reached["version"], "999.0.0");
  assert!(drains.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_local_shell_replaces_an_ssh_engine_stuck_on_a_locked_keychain() {
  let (_dir, home) = home();
  let drains = stand_in_with(&socket_path(&home), acpira_shared::version::VERSION, true);
  let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_acpira"))
    .args(["engine", "--home"])
    .arg(&home)
    .args(["--idle-grace", "1"])
    .env_remove("ACPIRA_HOME")
    .env_remove("SSH_CONNECTION")
    .env_remove("SSH_CLIENT")
    .env("ACPIRA_CATALOG_REFRESH", "0")
    .env("ACPIRA_LOGIN_PATH", "0")
    .output()
    .await
    .unwrap();
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
  let reached: Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
  let asked = drains.lock().unwrap().clone();
  assert_eq!(asked.len(), 1);
  assert_eq!(asked[0]["replaceLocked"], json!(true));
  let pid = reached["pid"].as_u64().unwrap();
  assert_ne!(pid, 1);
  stop(pid);
}

/// The macOS launcher (machine_engine/launcher.rs) exits as its child did, and a stop signal reaches the child, so
/// launchd and a drain see the engine end through it
#[cfg(unix)]
#[test]
fn the_launcher_passes_exit_codes_and_stop_signals_through() {
  use std::process::Command;
  let bin = env!("CARGO_BIN_EXE_acpira");
  let code = Command::new(bin).args(["launch", "/bin/sh", "-c", "exit 3"]).status().unwrap();
  assert_eq!(code.code(), Some(3));
  let dir = tempfile::tempdir().unwrap();
  let ready = dir.path().join("ready");
  let script = format!("trap 'exit 7' TERM; touch '{}'; while :; do sleep 0.05; done", ready.display());
  let mut launcher = Command::new(bin).args(["launch", "/bin/sh", "-c", &script]).spawn().unwrap();
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  while !ready.exists() {
    assert!(std::time::Instant::now() < deadline, "the child never started");
    std::thread::sleep(std::time::Duration::from_millis(20));
  }
  // SAFETY: a signal to the launcher this test started
  unsafe { libc::kill(launcher.id() as libc::pid_t, libc::SIGTERM) };
  assert_eq!(launcher.wait().unwrap().code(), Some(7));
}

/// A live turn crosses a real serve handover. The fake CLI can only finish after this
/// test releases it, so a fast machine cannot accidentally finish before drain.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn draining_serve_preserves_a_streaming_turn_until_native_close() {
  use std::time::Duration;
  use acpira_host::store::transcript_store::TranscriptStore;
  use acpira_shared::transcript::TurnStop;

  let fake = fake_or_skip!();
  let (dir, root) = home();
  let socket = dir.path().join("old.sock");
  let recover = dir.path().join("finish-turn");
  let closed = dir.path().join("closed");
  let log = dir.path().join("engine.log");
  std::fs::create_dir(&root).unwrap();
  let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_acpira"))
    .args(["serve", "--socket"]).arg(&socket).arg("--home").arg(&root)
    .args(["--idle-grace", "60"]).env("HOME", dir.path()).env("ACPIRA_HOME", &root)
    .env("ACPIRA_CATALOG_REFRESH", "0").env("ACPIRA_LOGIN_PATH", "0")
    .stderr(std::fs::File::create(&log).unwrap()).kill_on_drop(true).spawn().unwrap();
  crate::support::until(|| socket.exists(), 10_000).await;
  let stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
  let (read, mut write) = stream.into_split();
  let mut lines = BufReader::new(read).lines();
  let agents = fake.setting(json!({ "env": { "FAKE_DROID_RECOVER": recover, "FAKE_CLOSE_LOG": closed } }));
  for msg in [
    json!({ "type": "hello", "requestId": "h", "protocolVersion": acpira_shared::sidecar::SIDECAR_PROTOCOL_VERSION,
      "client": { "name": "drain-test" }, "env": { "cwd": dir.path() }, "settings": { "defaultAgent": "fake", "agents": agents } }),
    json!({ "type": "attachView", "viewId": "v", "host": "sidebar" }),
    json!({ "type": "webviewMessage", "viewId": "v", "message": { "type": "ready" } }),
  ] {
    write.write_all(format!("{msg}\n").as_bytes()).await.unwrap();
  }
  let id = tokio::time::timeout(Duration::from_secs(20), async {
    let mut sent = false;
    loop {
      let line = lines.next_line().await.unwrap().expect("engine wire closed");
      let m: Value = serde_json::from_str(&line).unwrap();
      let Some(view) = m.pointer("/message/session").or_else(|| m.pointer("/message/state/active")) else { continue };
      if !sent && view["status"] == "ready" {
        let send = json!({ "type": "webviewMessage", "viewId": "v", "message": {
          "type": "send", "sessionId": view["id"], "text": "droid thinking" } });
        write.write_all(format!("{send}\n").as_bytes()).await.unwrap();
        sent = true;
      }
      if view["running"] == true && view["turns"].to_string().contains("thinking") && view.pointer("/turns/1/blocks/0").is_some() {
        break view["id"].as_str().unwrap().to_owned();
      }
    }
  }).await.expect("a fake turn streamed");
  write.write_all(b"{\"type\":\"drain\",\"requestId\":\"d\",\"version\":\"999.0.0\"}\n").await.unwrap();
  crate::support::until(|| !socket.exists(), 5000).await;
  // Disconnect the client wire (as a shell moving to the successor does) so only the live turn holds drain open.
  drop((write, lines));
  crate::support::until(|| {
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    text.contains("drain blocker") && text.contains("phase=turn")
  }, 5000).await;
  assert!(child.try_wait().unwrap().is_none());
  std::fs::write(recover, "finish").unwrap();
  let status = tokio::time::timeout(Duration::from_secs(20), child.wait()).await.expect("drained engine exited").unwrap();
  assert!(status.success(), "{}", std::fs::read_to_string(log).unwrap());
  let store = TranscriptStore::new(root.join("sessions"), Arc::new(|_| {}), None);
  let record = store.load(&id).await.unwrap();
  assert_eq!(record.turns.last().and_then(|turn| turn.as_agent()).and_then(|a| a.stop), Some(TurnStop::EndTurn));
  assert_eq!(std::fs::read_to_string(closed).unwrap().trim(), record.acp_session_id.unwrap());
}
