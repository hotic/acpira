//! What a plugin's resident process may ask of the engine beyond its store (docs/dev/plugins.md, Session API): read
//! sessions, act on them the way a page does, show a toast, and make one model call from the built-in agent's model
//! sources. A process acts through a viewer of its own, so its actions take the path a click takes. It may answer a
//! question card; answering a permission card, plugin, account and setting changes are not on its list, so a plugin
//! cannot approve on the user's behalf

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use acpira_rpc::rpc::RpcError;
use serde_json::{Value, json};

use acpira_shared::protocol::WebviewMsg;

use crate::plugins::runtime::HostCall;
use crate::session_manager::{SessionManager, Viewer};

/// The page messages a process may send through `session/act`
pub const ACTIONS: &[&str] = &[
  "send",
  "stop",
  "answer",
  "setMode",
  "setConfig",
  "selectSession",
  "newSession",
  "renameSession",
  "deleteSession",
  "pinSession",
  "setSessionCategory",
  "forkSession",
  "compact",
  "retry",
  "retryTurn",
  "goal",
  "dequeue",
  "sendQueued",
  "steerQueued",
  "editQueued",
  "cancelSubagent",
  "stopAsyncTask",
  "stopCommand",
  "reconnect",
];

/// Turns a `session/get` keeps when the caller names none
const TURNS_SHOWN: usize = 20;

pub type Toast = Arc<dyn Fn(&str, &str) + Send + Sync>;

pub(crate) struct Api {
  manager: Weak<SessionManager>,
  /// Action cursors are private to each plugin. None once drain stops accepting actions.
  viewers: parking_lot::Mutex<Option<HashMap<String, Arc<Viewer>>>>,
  toast: Toast,
  /// The built-in agent's home, where its model sources live
  agent_home: PathBuf,
}

/// The engine's answer to everything a process asks beyond its store
pub fn host_call(manager: &Arc<SessionManager>, toast: Toast, agent_home: PathBuf) -> HostCall {
  Api::new(manager, toast, agent_home).handler()
}

fn bad(message: impl Into<String>) -> RpcError {
  RpcError::new(-32602, message)
}

impl Api {
  pub(crate) fn new(manager: &Arc<SessionManager>, toast: Toast, agent_home: PathBuf) -> Arc<Self> {
    Arc::new(Self { manager: Arc::downgrade(manager), viewers: parking_lot::Mutex::new(Some(HashMap::new())), toast, agent_home })
  }

  pub(crate) fn handler(self: Arc<Self>) -> HostCall {
    Arc::new(move |plugin, method, params| {
      let api = self.clone();
      Box::pin(async move { api.call(&plugin, &method, params).await })
    })
  }

  pub(crate) fn begin_drain(&self) {
    self.viewers.lock().take();
  }

  fn manager(&self) -> Result<Arc<SessionManager>, RpcError> {
    self.manager.upgrade().ok_or_else(|| RpcError::new(-32000, "the engine is closing"))
  }

  fn action_cursor(m: &SessionManager) -> Arc<Viewer> {
    let v = m.attach(None);
    // A private cursor retains its selection without advertising it as an open window.
    m.detach(&v);
    v
  }

  fn viewer(&self, m: &SessionManager, plugin: &str, msg: &WebviewMsg) -> Result<Arc<Viewer>, RpcError> {
    let mut viewers = self.viewers.lock();
    if let Some(cursors) = viewers.as_mut() {
      return Ok(cursors.entry(plugin.to_owned()).or_insert_with(|| Self::action_cursor(m)).clone());
    }
    // An installed hook may still be waiting for its question. An explicit answer needs no
    // saved selection and cannot start a new session on the retiring engine.
    if matches!(msg, WebviewMsg::Answer { .. }) {
      return Ok(Self::action_cursor(m));
    }
    Err(RpcError::new(-32000, "the engine is draining"))
  }

  async fn call(&self, plugin: &str, method: &str, params: Value) -> Result<Value, RpcError> {
    match method {
      "session/list" => {
        let m = self.manager()?;
        let cwd = params.get("cwd").and_then(Value::as_str);
        let sessions: Vec<Value> = m
          .sessions()
          .into_iter()
          .filter_map(|s| serde_json::to_value(s).ok())
          .filter(|s| cwd.is_none_or(|c| s.get("cwd").and_then(Value::as_str) == Some(c)))
          .collect();
        Ok(json!({ "sessions": sessions }))
      }
      "session/get" => {
        let m = self.manager()?;
        let id = params.get("session").and_then(Value::as_str).ok_or_else(|| bad("`session` is needed"))?;
        let mut view = match m.live_session(id) {
          Some(s) => serde_json::to_value(s.view()),
          // A session a remote host's engine runs: its record from there, which carries the turns, controls and ids a
          // view has (`turn.ended` reaches the plugins here for it too, session_manager/hosts/events.rs)
          None => match m.host_record(id).await {
            Some(Ok(record)) => serde_json::to_value(record),
            Some(Err(e)) => return Err(RpcError::new(-32000, e.to_string())),
            None => return Ok(json!({ "session": null })),
          },
        }
        .map_err(|e| RpcError::internal(e.to_string()))?;
        // The newest turns only: a long session would flood the process
        let keep = params.get("turns").and_then(Value::as_u64).map_or(TURNS_SHOWN, |n| n as usize);
        if let Some(turns) = view.get_mut("turns").and_then(Value::as_array_mut)
          && turns.len() > keep
        {
          let cut = turns.len() - keep;
          turns.drain(..cut);
          view["turnsLeftOut"] = json!(cut);
        }
        Ok(json!({ "session": view }))
      }
      "session/act" => {
        let m = self.manager()?;
        let message = params.get("message").cloned().ok_or_else(|| bad("`message` is needed"))?;
        let kind = message.get("type").and_then(Value::as_str).unwrap_or_default();
        if !ACTIONS.contains(&kind) {
          return Err(bad(format!("`{kind}` is not an action a plugin may take; it may: {}", ACTIONS.join(", "))));
        }
        let msg: WebviewMsg = serde_json::from_value(message).map_err(|e| bad(format!("message: {e}")))?;
        let v = self.viewer(&m, plugin, &msg)?;
        // Switching a session to full access would answer its cards: that stays the user's
        let (sid, picks) = match &msg {
          WebviewMsg::SetMode { session_id, id } => (session_id.clone(), vec![(None, id.as_str())]),
          // The parameters that ride along are picks like the first
          WebviewMsg::SetConfig { session_id, config_id, value, also } => {
            let first = (Some(config_id.as_str()), value.as_str());
            (session_id.clone(), std::iter::once(first).chain(also.iter().flatten().map(|(k, v)| (Some(k.as_str()), v.as_str()))).collect())
          }
          _ => (None, vec![]),
        };
        if !picks.is_empty()
          && let Some(s) = sid.or_else(|| v.active_id()).and_then(|id| m.live_session(&id))
          && let Some((_, value)) = picks.iter().find(|(config, value)| s.grants_full_access(*config, value))
        {
          return Err(bad(format!("`{value}` gives the agent full access; only the user may pick it")));
        }
        // An answer to a card already settled would be dropped in silence: the process is told instead
        if let WebviewMsg::Answer { session_id, block_id, .. } = &msg
          && !m.live_session(session_id).is_some_and(|s| s.question_open(block_id))
        {
          return Err(bad(format!("no question card `{block_id}` is open in session {session_id}")));
        }
        m.handle_for(&v, msg).await;
        Ok(json!({ "active": v.active_id() }))
      }
      "ui/toast" => {
        let text = params.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()).ok_or_else(|| bad("`text` is needed"))?;
        let level = params.get("level").and_then(Value::as_str).filter(|l| matches!(*l, "info" | "warning" | "error")).unwrap_or("info");
        let text: String = text.chars().take(500).collect();
        (self.toast)(level, &text);
        Ok(json!({}))
      }
      "ui/ask" => {
        let m = self.manager()?;
        let id = params.get("session").and_then(Value::as_str).ok_or_else(|| bad("`session` is needed"))?;
        let s = m.live_session(id).ok_or_else(|| bad(format!("session {id} is not open in this engine")))?;
        let questions: Vec<acpira_shared::transcript::Question> =
          serde_json::from_value(params.get("questions").cloned().unwrap_or(Value::Null)).map_err(|e| bad(format!("questions: {e}")))?;
        if questions.is_empty() {
          return Err(bad("`questions` is empty"));
        }
        let message = params.get("message").and_then(Value::as_str).map(str::to_owned);
        let wait = std::time::Duration::from_secs(params.get("waitSecs").and_then(Value::as_u64).unwrap_or(300));
        Ok(match s.plugin_ask(plugin, questions, message, wait).await {
          Some(answer) => answer,
          None => json!({ "timedOut": true }),
        })
      }
      "model/generate" => {
        let prompt = params.get("prompt").and_then(Value::as_str).ok_or_else(|| bad("`prompt` is needed"))?;
        let system = params.get("system").and_then(Value::as_str).unwrap_or_default();
        let model = params.get("model").and_then(Value::as_str);
        let max = params.get("maxTokens").and_then(Value::as_u64);
        let images = generate_images(&params)?;
        let g = acpira_agent::generate::generate(&self.agent_home, model, system, prompt, images, max).await.map_err(|e| RpcError::new(-32000, e))?;
        Ok(json!({ "text": g.text, "model": g.model, "usage": { "input": g.input_tokens, "output": g.output_tokens } }))
      }
      _ => Err(RpcError::method_not_found(method)),
    }
  }
}

/// Images a call sends with its prompt
const GENERATE_IMAGES_MAX: usize = 8;

/// `model/generate`'s `images`: `[{ mimeType, data }]`, `data` base64 or a `data:` URL, the shape of a draft's image
fn generate_images(params: &Value) -> Result<Vec<acpira_agent::generate::Image>, RpcError> {
  let Some(list) = params.get("images").filter(|v| !v.is_null()) else { return Ok(vec![]) };
  let list = list.as_array().ok_or_else(|| bad("`images` is a list of { mimeType, data }"))?;
  if list.len() > GENERATE_IMAGES_MAX {
    return Err(bad(format!("at most {GENERATE_IMAGES_MAX} images go with one call")));
  }
  list
    .iter()
    .map(|i| {
      let data = i.get("data").and_then(Value::as_str).filter(|d| !d.is_empty()).ok_or_else(|| bad("an image needs its base64 `data`"))?;
      // A data URL carries its own type: `data:image/png;base64,....`
      let (url_mime, data) = match data.strip_prefix("data:").and_then(|r| r.split_once(',')) {
        Some((head, body)) => (head.strip_suffix(";base64").map(str::to_owned), body),
        None => (None, data),
      };
      let mime = i.get("mimeType").and_then(Value::as_str).map(str::to_owned).or(url_mime).ok_or_else(|| bad("an image needs its `mimeType`"))?;
      if !mime.starts_with("image/") {
        return Err(bad(format!("`{mime}` is not an image type")));
      }
      Ok(acpira_agent::generate::Image { mime, data: data.to_owned() })
    })
    .collect()
}
