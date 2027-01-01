//! An exact, one-shot alternative to the pending JSON handoff. Never store a parent's native id as the child's:
//! a crash before the fork reply must reopen on the ordinary handoff path, not resume the parent.

use super::*;
use crate::store::record::SessionRecord;
use acpira_shared::model_shapes::is_model_control;

pub(super) struct NativeFork {
  agy_anchors: Vec<crate::store::record::AgyAnchor>,
  source: String,
  account: Option<String>,
  point: Point,
}

enum Point {
  Turn(String),
  Message(String),
}

impl NativeFork {
  fn from_record(record: &SessionRecord, index: usize, vendor: Vendor) -> Option<Self> {
    if record.history_pending || record.import_pending || record.copy_of.is_some() {
      return None;
    }
    let source = record.acp_session_id.as_ref().filter(|id| !id.trim().is_empty())?;
    let reply = record.turns.get(index)?.as_agent()?;
    if reply.stop != Some(TurnStop::EndTurn) {
      return None;
    }
    let user = record.turns.get(index.checked_sub(1)?)?.as_user()?;
    let model = record.controls.options.iter().find(|c| is_model_control(c));
    if let Some(control) = model
      && let Some(chosen) = user.settings.as_ref().and_then(|s| s.config.get(&control.id))
      && control.value.as_ref() != Some(chosen)
    {
      return None;
    }
    let point = match vendor {
      Vendor::Codex | Vendor::Claude | Vendor::Antigravity => {
        let point = reply.acp_fork_point.as_ref()?;
        if &point.session_id != source || point.message_id.trim().is_empty() {
          return None;
        }
        Point::Message(point.message_id.clone())
      }
      Vendor::Other => Point::Turn(user.id.clone()?),
      _ => return None,
    };
    let agy_anchors = if vendor == Vendor::Antigravity { record.agy_anchors.clone() } else { vec![] };
    Some(Self { source: source.clone(), account: record.account_id.clone(), point, agy_anchors })
  }

  fn request(&self, init: &Value, base: &Value) -> Option<Value> {
    if !crate::json::truthy(init.pointer("/agentCapabilities/sessionCapabilities/fork")) {
      return None;
    }
    let mut req = base.clone();
    req["sessionId"] = json!(self.source);
    match &self.point {
      Point::Turn(turn) if init.pointer("/_meta/acpira~1fork/version") == Some(&json!(1)) => {
        req["_meta"]["acpira/fork"] = json!({ "version": 1, "turnId": turn });
      }
      Point::Message(message) if supports_message_fork(init) => {
        req["_meta"]["jetbrains"]["air"]["fork"] = json!({ "version": 1, "messageId": message });
      }
      _ => return None,
    }
    Some(req)
  }
}

// Older whole-session forks silently ignore unknown metadata. Only use versions verified to cut at a
// message, even at the tail: another turn may have arrived between the snapshot and session/fork.
fn supports_message_fork(init: &Value) -> bool {
  let info = &init["agentInfo"];
  let min = match info["name"].as_str() {
    Some("@agentclientprotocol/codex-acp") => semver::Version::new(2, 16, 1),
    Some("@agentclientprotocol/claude-agent-acp") => semver::Version::new(0, 118, 1),
    Some("Antigravity ACP Server") => semver::Version::new(1, 6, 1),
    _ => return false,
  };
  info["version"].as_str().and_then(|v| semver::Version::parse(v).ok()).is_some_and(|v| v >= min)
}

impl AcpSession {
  // Claude can report the transcript's model while the SDK uses its default, both on fork and on reopen.
  pub(super) fn with_claude_fork_model(&self, init: &Value, req: &mut Value) {
    if self.vendor != Vendor::Claude || !supports_message_fork(init) {
      return;
    }
    let c = self.core.lock();
    if c.lineage.forked_from.as_ref().is_some_and(|f| f.turn_index >= 0 && f.agent.is_none())
      && let Some(model) = c.state.controls.options.iter().find(|o| is_model_control(o)).and_then(|o| o.value.as_deref())
    {
      req["configOptions"] = json!([{"configId":"model","value":model}]);
    }
  }

  pub(crate) fn start_fork(self: &Arc<Self>, source: &SessionRecord, index: usize) -> BoxFuture<()> {
    let fork = (self.agent == source.agent && self.cwd == source.cwd && self.remote_folder().is_none())
      .then(|| NativeFork::from_record(source, index, self.vendor))
      .flatten();
    self.start_inner(fork, None)
  }

  pub(super) async fn try_native_fork(&self, proc: &AgentProcess, base: &Value, fork: NativeFork) -> Result<Option<(Value, Handoff)>> {
    let Some(mut req) = fork.request(&proc.init, base) else { return Ok(None) };
    self.with_claude_fork_model(&proc.init, &mut req);
    {
      let mut c = self.core.lock();
      if c.account_id != fork.account || !c.lineage.history_pending || c.acp_session_id.is_some() {
        return Ok(None);
      }
      c.replaying = true;
    }
    let result = self.request_open(proc, "session/fork", req).await;
    self.core.lock().replaying = false;
    match result? {
      Ok((reply, handoff)) if reply["sessionId"].as_str().is_some_and(|id| !id.trim().is_empty() && id != fork.source) => {
        self.core.lock().lineage.agy_anchors = fork.agy_anchors;
        return Ok(Some((reply, handoff)));
      }
      Ok(_) => self.log("session/fork returned no distinct child id; using the retained transcript"),
      Err(e) if is_auth(&anyhow::Error::new(e.clone())) => return Err(e.into()),
      Err(e) => self.log(&format!("session/fork failed ({}); using the retained transcript", e.code)),
    }
    {
      let mut c = self.core.lock();
      c.state.commands.clear();
      c.command_skill_paths.clear();
    }
    Ok(None)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::session::test_support::{attach_duplex, make_session};
  use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

  fn child() -> (tempfile::TempDir, Arc<AcpSession>) {
    make_session(json!({
      "id":"branch", "agent":"codex", "cwd":"/tmp", "historyPending":true, "historyContext":true,
      "forkedFrom":{"sessionId":"src","turnIndex":1},
      "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z",
      "turns":[{"role":"user","id":"u","text":"question"},
        {"role":"agent","blocks":[{"type":"text","markdown":"reply"}],"stop":"end_turn"}],
      "controls":{"modes":[],"options":[]},"commands":[]
    }))
  }

  fn init() -> Value {
    json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"fork":{}}},
           "agentInfo":{"name":"@agentclientprotocol/codex-acp","version":"2.16.1"}})
  }

  #[tokio::test]
  async fn native_fork_requires_an_address_in_the_current_thread_and_a_capable_adapter() {
    let (_dir, s) = child();
    let mut source = s.to_record();
    source.history_pending = false;
    source.acp_session_id = Some("parent".into());
    assert!(NativeFork::from_record(&source, 1, Vendor::Codex).is_none());
    source.turns[1].as_agent_mut().unwrap().acp_fork_point = Some(AcpForkPoint { session_id: "parent".into(), message_id: "m".into() });
    let f = NativeFork::from_record(&source, 1, Vendor::Codex).unwrap();
    source.acp_session_id = Some("replacement".into());
    assert!(NativeFork::from_record(&source, 1, Vendor::Codex).is_none());
    let mut old = init();
    old["agentInfo"]["version"] = json!("2.15.0");
    assert!(f.request(&old, &json!({})).is_none());
    let mut missing = init();
    missing["agentCapabilities"] = json!({});
    assert!(f.request(&missing, &json!({})).is_none());
  }

  #[tokio::test]
  async fn native_fork_reasserts_claudes_model_on_reopen_even_if_the_peer_reports_it() {
    let (_dir, s) = make_session(json!({
      "id":"branch", "agent":"claude", "cwd":"/tmp", "acpSessionId":"child",
      "forkedFrom":{"sessionId":"source","turnIndex":1},
      "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z",
      "turns":[], "commands":[], "controls":{"modes":[],"options":[
        {"id":"model","name":"Model","category":"model","value":"haiku","options":[{"id":"haiku","name":"Haiku"}]}
      ]}
    }));
    let mut caps = init();
    caps["agentCapabilities"]["sessionCapabilities"]["resume"] = json!({});
    caps["agentInfo"] = json!({"name":"@agentclientprotocol/claude-agent-acp","version":"0.118.1"});
    let (_proc, peer) = attach_duplex(&s, caps);
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      let line = BufReader::new(r).lines().next_line().await.unwrap().unwrap();
      let req: Value = serde_json::from_str(&line).unwrap();
      let reply = json!({"jsonrpc":"2.0","id":req["id"],"result":{}});
      w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
      (req, w)
    });
    s.open_session(None, None).await.unwrap();
    let (req, _writer) = server.await.unwrap();
    assert_eq!(req["method"], "session/resume");
    assert_eq!(req["params"]["sessionId"], "child");
    assert_eq!(req["params"]["configOptions"], json!([{"configId":"model","value":"haiku"}]));
  }

  #[tokio::test]
  async fn native_fork_only_consumes_the_handoff_for_a_distinct_child() {
    for result in [
      json!({"result":{"sessionId":"child"}}),
      json!({"result":{"sessionId":"parent"}}),
      json!({"error":{"code":-32602,"message":"unknown message"}}),
    ] {
      let (_dir, s) = child();
      let (_proc, peer) = attach_duplex(&s, init());
      let success = result["result"]["sessionId"] == "child";
      let server = tokio::spawn(async move {
        let (r, mut w) = tokio::io::split(peer);
        let mut lines = BufReader::new(r).lines();
        for method in ["session/fork", "session/new"] {
          let req: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
          assert_eq!(req["method"], method);
          let mut reply = if method == "session/fork" {
            assert_eq!(req["params"]["sessionId"], "parent");
            assert_eq!(req["params"]["_meta"]["jetbrains"]["air"]["fork"], json!({"version":1,"messageId":"msg"}));
            result.clone()
          } else {
            assert!(req["params"].get("sessionId").is_none());
            assert!(req.pointer("/params/_meta/jetbrains/air/fork").is_none());
            json!({"result":{"sessionId":"fresh"}})
          };
          reply["id"] = req["id"].clone();
          reply["jsonrpc"] = json!("2.0");
          w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
          if success {
            break;
          }
        }
        w
      });
      let fork = NativeFork { source: "parent".into(), account: None, point: Point::Message("msg".into()), agy_anchors: vec![] };
      s.open_session(Some(fork), None).await.unwrap();
      let _writer = server.await.unwrap();
      let record = s.to_record();
      assert_eq!(record.acp_session_id.as_deref(), Some(if success { "child" } else { "fresh" }));
      assert_eq!(record.history_pending, !success);
      assert_eq!(record.lineage_pending, success);
      assert!(!s.core.lock().replaying);
    }
  }
}
