//! A Mac's SSH login and desktop have separate keychain sessions. Keep Git and its credentials on that Mac.
//! Probe the already running engine on the very socket that will carry the operation, without starting or replacing it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use acpira_shared::protocol::ScmAsk;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::timeout;

use crate::machine_engine::ensure;

pub(super) async fn on_desktop(folders: &[PathBuf], ask: &ScmAsk) -> Option<Value> {
  let repo = match ask {
    ScmAsk::Pull { repo } | ScmAsk::Push { repo } | ScmAsk::Fetch { repo } => repo,
    _ => return None,
  };
  if !crate::platform::engine_layout::over_ssh() || !crate::accounts::keychain::default_keychain_locked().await {
    return None;
  }
  let root = match crate::scm::project_folder(folders, repo).await {
    Ok(root) => root,
    Err(error) => return Some(json!({ "error": error })),
  };
  let socket = ensure::socket_path(&crate::store::data_dir::acpira_home());
  request(&socket, root, ask).await
}

async fn request(socket: &Path, root: &Path, ask: &ScmAsk) -> Option<Value> {
  let mut stream = timeout(Duration::from_secs(5), connect(socket)).await.ok()??;
  // Once sent, a missing reply is ambiguous. Never replay a push or pull after a disconnect or a malformed reply.
  let msg = json!({ "type": "projectGit", "requestId": "git", "cwd": root, "ask": ask });
  let result = timeout(crate::scm::NET_WAIT + Duration::from_secs(120), exchange(&mut stream, msg)).await;
  match result {
    Ok(Some(v)) if v["type"] == "projectGitResult" && v["requestId"] == "git" => {
      if v["error"].is_string() {
        Some(json!({ "error": v["error"] }))
      } else if v["reply"]["status"].is_object() {
        Some(json!({ "reply": v["reply"] }))
      } else if v["declined"] == true {
        None
      } else {
        Some(json!({ "error": "invalid Git result from the host engine" }))
      }
    }
    _ => Some(json!({ "error": "lost the host engine's Git result; check the repository before retrying" })),
  }
}

async fn connect(socket: &Path) -> Option<BufReader<UnixStream>> {
  let mut stream = BufReader::new(ensure::connect(socket).await.ok()??);
  let v = exchange(&mut stream, json!({ "type": "probe", "requestId": "probe" })).await?;
  let ready = v["type"] == "probeOk" && v["requestId"] == "probe" && v["projectGit"] == true;
  (ready && v["draining"] == false && v["keychainLockedSsh"] != true).then_some(stream)
}

async fn exchange(stream: &mut BufReader<UnixStream>, msg: Value) -> Option<Value> {
  stream.write_all(format!("{msg}\n").as_bytes()).await.ok()?;
  let mut line = String::new();
  stream.read_line(&mut line).await.ok()?;
  serde_json::from_str(&line).ok()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn before_dispatch_an_old_engine_falls_back_but_a_lost_push_is_never_replayed() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("git.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
      for supported in [false, true] {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        let _probe = lines.next_line().await.unwrap().unwrap();
        let mut answer = json!({ "type": "probeOk", "requestId": "probe", "draining": false });
        if supported {
          answer["projectGit"] = json!(true);
        }
        write.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
        let line = lines.next_line().await.unwrap();
        if supported {
          assert_eq!(serde_json::from_str::<Value>(&line.unwrap()).unwrap()["ask"]["op"], "push");
          // Drop the connection before the answer: Git may already have succeeded.
        } else {
          assert!(line.is_none());
        }
      }
    });
    let ask = ScmAsk::Push { repo: tmp.path().to_string_lossy().into_owned() };
    assert!(request(&path, tmp.path(), &ask).await.is_none());
    assert!(request(&path, tmp.path(), &ask).await.unwrap()["error"].is_string());
    server.await.unwrap();
  }
}
