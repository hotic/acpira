//! What a plugin's resident process may ask of the engine beyond its store (docs/dev/plugins.md, Session API): read
//! sessions, act on them the way a page does, start one with its own picks, list the agents, show a toast, and make
//! one model call from the built-in agent's model sources. A process acts through a viewer of its own, so its actions
//! take the path a click takes. It may answer a question card; answering a permission card, plugin, account and
//! setting changes are not on its list, so a plugin cannot approve on the user's behalf

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use acpira_rpc::rpc::RpcError;
use serde_json::{Value, json};

use acpira_shared::model_shapes::is_model_control;
use acpira_shared::protocol::WebviewMsg;
use acpira_shared::transcript::{Draft, SessionStatus};

use crate::acp::session::errors::error_text;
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
  "archiveSession",
  "setSessionCategory",
  "forkSession",
  "detachBranch",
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
      "session/start" => self.start(params).await,
      // Who can run a session here, for a picker of the plugin's own
      "agents/list" => {
        let agents: Vec<Value> = self
          .manager()?
          .agents()
          .into_iter()
          .map(|a| json!({ "id": a.id, "name": a.name, "available": a.available != Some(false), "disabled": a.disabled == Some(true) }))
          .collect();
        Ok(json!({ "agents": agents }))
      }
      // What a new session of `agent` would offer (modes, models, their parameters), as far as the engine knows
      // without starting one: empty for an agent never run here
      "agents/controls" => {
        let m = self.manager()?;
        let agent = params.get("agent").and_then(Value::as_str).ok_or_else(|| bad("`agent` is needed"))?;
        if m.registry().try_get(agent).is_none() {
          return Err(bad(format!("no agent `{agent}`")));
        }
        let controls = serde_json::to_value(m.known_start_controls(agent, None).await).map_err(|e| RpcError::internal(e.to_string()))?;
        Ok(json!({ "controls": controls }))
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
      "model/decide" => {
        let req = serde_json::from_value(params).map_err(|_| bad("Invalid decision request"))?;
        let scores = crate::decision::run(&self.agent_home, req, None).await.map_err(|e| RpcError::new(-32000, e.to_string()))?;
        Ok(json!({ "scores": scores }))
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

impl Api {
  /// `session/start`: a new session with the plugin's own picks and, with `prompt`, its first turn under way. Unlike
  /// `newSession` through `session/act` it has a cursor of its own (two starts never share an empty session), says
  /// why it failed, and leaves what the user's next session starts with alone
  async fn start(&self, params: Value) -> Result<Value, RpcError> {
    let m = self.manager()?;
    if self.viewers.lock().is_none() {
      return Err(RpcError::new(-32000, "the engine is draining"));
    }
    let text = |key: &str| params.get(key).and_then(Value::as_str).filter(|t| !t.trim().is_empty()).map(str::to_owned);
    let agent = text("agent");
    if let Some(a) = agent.as_deref().filter(|a| m.registry().try_get(a).is_none()) {
      return Err(bad(format!("no agent `{a}`")));
    }
    let attachments: Vec<Draft> = match params.get("attachments").filter(|v| !v.is_null()) {
      Some(list) => serde_json::from_value(list.clone()).map_err(|e| bad(format!("attachments: {e}")))?,
      None => vec![],
    };
    let mut picks: Vec<(String, String)> = vec![];
    for (id, value) in params.get("config").and_then(Value::as_object).into_iter().flatten() {
      let value = value.as_str().ok_or_else(|| bad(format!("config `{id}` must be a string")))?;
      picks.push((id.clone(), value.to_owned()));
    }
    let v = Self::action_cursor(&m);
    m.new_session_for(&v, agent, None, text("category"), text("cwd")).await.map_err(|e| RpcError::new(-32000, error_text(&e)))?;
    let s = m.current(&v).ok_or_else(|| RpcError::new(-32000, "the session did not start"))?;
    // Whatever stops it from here on, an empty session is not left behind
    let picked: Result<(), RpcError> = async {
      if s.status() != SessionStatus::Ready {
        return Err(RpcError::new(-32000, format!("the session did not start: {:?}", s.status())));
      }
      let model_control = s.agent_controls().options.iter().find(|c| is_model_control(c)).map(|c| c.id.clone());
      if let Some(model) = text("model") {
        let id = model_control.clone().ok_or_else(|| bad("the agent offers no choice of model"))?;
        picks.retain(|(k, _)| *k != id);
        picks.push((id, model));
      }
      // The model first: the parameters on offer follow it
      picks.sort_by_key(|(k, _)| Some(k) != model_control.as_ref());
      let mode = text("mode");
      // Full access would answer its cards: that stays the user's, as in `session/act`
      let asked = picks.iter().map(|(k, v)| (Some(k.as_str()), v.as_str())).chain(mode.as_deref().map(|id| (None, id)));
      if let Some((_, value)) = asked.into_iter().find(|(config, value)| s.grants_full_access(*config, value)) {
        return Err(bad(format!("`{value}` gives the agent full access; only the user may pick it")));
      }
      for (id, value) in picks {
        s.select_config(id.clone(), value.clone()).await.map_err(|e| RpcError::new(-32000, format!("config `{id}` = `{value}`: {}", error_text(&e))))?;
      }
      if let Some(id) = mode {
        s.select_mode(id.clone()).await.map_err(|e| RpcError::new(-32000, format!("mode `{id}`: {}", error_text(&e))))?;
      }
      Ok(())
    }
    .await;
    if let Err(e) = picked {
      m.drop_empty_current(&v).await;
      return Err(e);
    }
    if let Some(prompt) = text("prompt") {
      m.turn_sent_by(&v, Some(&s.id));
      // The turn outlives the call: the process hears of its end through `turn.ended`
      let run = s.clone();
      tokio::spawn(async move { run.prompt(prompt, attachments, false, None, None).await });
    }
    Ok(json!({ "session": s.id }))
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
