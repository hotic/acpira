//! Warm agent processes: one idle initialized CLI per agent + cwd + account;
//! new sessions take it and only run session/new

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::acp::agents::registry::AgentRegistry;
use crate::acp::agents::spawn::spawn_agent;
use crate::acp::transport::cancel::Cancel;
use crate::acp::transport::process::{AgentProcess, ClientHandlers};
use crate::acp::transport::rpc::{BoxFuture, RpcError};
use crate::acp::vendors::dispatch::{self, CustomRequest};
use crate::acp::vendors::grok;
use crate::store::transcript_store::LogFn;

const WARM_TTL: Duration = Duration::from_secs(5 * 60);

/// Handlers for a process that only answers initialize / session metadata: updates ignored, anything interactive declined
pub struct IdleHandlers {
  log: LogFn,
  on_exit: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl IdleHandlers {
  pub fn new(log: LogFn, on_exit: Option<Arc<dyn Fn() + Send + Sync>>) -> Arc<Self> {
    Arc::new(IdleHandlers { log, on_exit })
  }
}

impl ClientHandlers for IdleHandlers {
  fn on_update(&self, _: Value) {}
  fn on_permission(&self, _: Value, _: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    Box::pin(async { Ok(json!({ "outcome": { "outcome": "cancelled" } })) })
  }
  fn on_elicitation(&self, _: Value, _: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    Box::pin(async { Ok(json!({ "action": "cancel" })) })
  }
  fn on_custom_request(&self, method: String, params: Value, cancel: Cancel) -> BoxFuture<Result<Value, RpcError>> {
    match dispatch::decode_request(&method, params) {
      Ok(CustomRequest::PluginHooks) => Box::pin(async { Ok(json!({ "hooks": [] })) }),
      Ok(CustomRequest::GrokQuestion(_)) => Box::pin(async { Ok(json!({ "outcome": "skip_interview" })) }),
      Ok(CustomRequest::GrokExitPlan(req)) => {
        let perm = grok::exit_plan_permission(&req);
        Box::pin(grok::approve_plan_answer(self.on_permission(perm, cancel)))
      }
      Ok(CustomRequest::RemoteTool(_)) => Box::pin(async { Err(RpcError::method_not_found(acpira_shared::remote::TOOL)) }),
      Ok(CustomRequest::PluginHook(_)) => Box::pin(async { Err(RpcError::method_not_found(acpira_agent::plugin_hooks::HOOK)) }),
      Err(e) => Box::pin(async move { Err(e) }),
    }
  }
  fn on_stderr(&self, line: &str) {
    (self.log)(line);
  }
  fn on_exit(&self, _: Option<i32>, _: Option<String>) {
    if let Some(f) = &self.on_exit {
      f();
    }
  }
}

/// The processes a dispose found, for a hard kill once waiting runs out
pub type DisposedProcs = Arc<parking_lot::Mutex<Vec<Arc<AgentProcess>>>>;
/// The variables a warm process of (agent, account) starts with; Err when the account cannot start one now
pub type SpawnEnv = Arc<dyn Fn(String, String) -> BoxFuture<Result<Option<acpira_shared::transcript::StrMap>, String>> + Send + Sync>;

enum Slot {
  Warming(u64, tokio::sync::watch::Receiver<Option<Option<Arc<AgentProcess>>>>),
  Ready(u64, Arc<AgentProcess>),
}

pub struct AgentPool {
  registry: Arc<dyn Fn() -> Arc<AgentRegistry> + Send + Sync>,
  log: LogFn,
  spawn_env: Option<SpawnEnv>,
  slots: Arc<parking_lot::Mutex<HashMap<String, Slot>>>,
  seq: std::sync::atomic::AtomicU64,
  stopped: std::sync::atomic::AtomicBool,
  closing: std::sync::OnceLock<(DisposedProcs, tokio::sync::watch::Receiver<bool>)>,
}

pub fn pool_key(agent: &str, cwd: &str, account: Option<&str>) -> String {
  format!("{agent}\0{cwd}\0{}", account.unwrap_or(""))
}

impl AgentPool {
  pub fn new(registry: Arc<dyn Fn() -> Arc<AgentRegistry> + Send + Sync>, log: LogFn, spawn_env: Option<SpawnEnv>) -> Arc<Self> {
    Arc::new(AgentPool { registry, log, spawn_env, slots: Default::default(), seq: Default::default(), stopped: Default::default(), closing: Default::default() })
  }

  pub fn ensure(self: &Arc<Self>, agent: &str, cwd: &str, account: Option<&str>) {
    let key = pool_key(agent, cwd, account);
    let mut slots = self.slots.lock();
    if self.stopped.load(std::sync::atomic::Ordering::Acquire) || slots.contains_key(&key) {
      return;
    }
    let gen_id = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = tokio::sync::watch::channel(None);
    slots.insert(key.clone(), Slot::Warming(gen_id, rx));
    drop(slots);
    let me = self.clone();
    let (agent, cwd, account) = (agent.to_owned(), cwd.to_owned(), account.map(str::to_owned));
    tokio::spawn(async move {
      let proc = me.spawn_warm(&agent, &cwd, account.as_deref(), &key, gen_id).await;
      let _ = tx.send(Some(proc));
    });
  }

  async fn spawn_warm(
    self: &Arc<Self>,
    agent: &str,
    cwd: &str,
    account: Option<&str>,
    key: &str,
    gen_id: u64,
  ) -> Option<Arc<AgentProcess>> {
    let registry = (self.registry)();
    let result: anyhow::Result<Arc<AgentProcess>> = async {
      let def = registry.get(agent)?.clone();
      let bin = registry.resolve_binary(agent).await.ok_or_else(|| anyhow::anyhow!("no binary for {agent}"))?;
      let env = match (account, &self.spawn_env) {
        (Some(a), Some(f)) => f(agent.to_owned(), a.to_owned()).await.map_err(anyhow::Error::msg)?,
        _ => None,
      };
      spawn_agent(&def, &bin, cwd, self.warm_handlers(key, gen_id), env.as_ref(), None).await
    }
    .await;
    match result {
      Ok(proc) => {
        (self.log)(&format!("warm {agent}: initialize ok"));
        let mut slots = self.slots.lock();
        if matches!(slots.get(key), Some(Slot::Warming(g, _)) if *g == gen_id) {
          slots.insert(key.to_owned(), Slot::Ready(gen_id, proc.clone()));
          drop(slots);
          self.arm(key.to_owned(), gen_id);
        }
        Some(proc)
      }
      Err(e) => {
        let mut slots = self.slots.lock();
        if matches!(slots.get(key), Some(Slot::Warming(g, _)) if *g == gen_id) {
          slots.remove(key);
        }
        drop(slots);
        (self.log)(&format!("warm {agent} failed: {e}"));
        None
      }
    }
  }

  fn arm(self: &Arc<Self>, key: String, gen_id: u64) {
    let slots = self.slots.clone();
    let log = self.log.clone();
    tokio::spawn(async move {
      tokio::time::sleep(WARM_TTL).await;
      let proc = {
        let mut s = slots.lock();
        match s.get(&key) {
          Some(Slot::Ready(g, _)) if *g == gen_id => match s.remove(&key) {
            Some(Slot::Ready(_, p)) => Some(p),
            _ => None,
          },
          _ => None,
        }
      };
      if let Some(p) = proc {
        p.kill().await;
        log(&format!("warm {} expired", key.split('\0').next().unwrap_or("")));
      }
    });
  }

  fn warm_handlers(self: &Arc<Self>, key: &str, gen_id: u64) -> Arc<IdleHandlers> {
    let log = self.log.clone();
    let slots = self.slots.clone();
    let key = key.to_owned();
    IdleHandlers::new(
      Arc::new(move |line: &str| log(&format!("warm stderr: {line}"))),
      Some(Arc::new(move || {
        let mut s = slots.lock();
        if matches!(s.get(&key), Some(Slot::Ready(g, _) | Slot::Warming(g, _)) if *g == gen_id) {
          s.remove(&key);
        }
      })),
    )
  }

  /// A warm process for these coordinates, rebound to the session's handlers; None when there is none (or it died)
  pub async fn take(&self, agent: &str, cwd: &str, account: Option<&str>, handlers: Arc<dyn ClientHandlers>) -> Option<Arc<AgentProcess>> {
    let key = pool_key(agent, cwd, account);
    // A warming slot stays in the map while its spawn settles, so invalidate() / dispose() still own (and kill) it; the claim
    // below only succeeds if the same generation is still there afterwards
    let (gen_id, rx) = match self.slots.lock().get(&key)? {
      Slot::Ready(g, _) => (*g, None),
      Slot::Warming(g, rx) => (*g, Some(rx.clone())),
    };
    if let Some(mut rx) = rx {
      let _ = rx.wait_for(Option::is_some).await;
    }
    let proc = {
      let mut slots = self.slots.lock();
      match slots.get(&key) {
        Some(Slot::Ready(g, _) | Slot::Warming(g, _)) if *g == gen_id => {}
        _ => return None,
      }
      match slots.remove(&key)? {
        Slot::Ready(_, p) => p,
        // The spawn task went away without settling
        Slot::Warming(..) => return None,
      }
    };
    if !proc.alive() {
      return None;
    }
    proc.bind(handlers);
    Some(proc)
  }

  /// Drop idle / still-warming processes so a registry or credential change cannot hand out a stale spawn
  pub fn invalidate(&self, agent: Option<&str>) {
    for slot in self.remove(agent) {
      tokio::spawn(kill_slot(slot));
    }
  }

  fn remove(&self, agent: Option<&str>) -> Vec<Slot> {
    let prefix = agent.map(|a| format!("{a}\0"));
    let mut slots = self.slots.lock();
    let keys: Vec<String> = slots.keys().filter(|k| prefix.as_ref().is_none_or(|p| k.starts_with(p))).cloned().collect();
    keys.into_iter().filter_map(|k| slots.remove(&k)).collect()
  }

  /// Every pooled process, ended before the host exits: SIGTERM now, and the returned future resolves once they are gone (a warming
  /// one is killed as soon as its spawn settles). The list holds each process as soon as it exists, for a hard kill if waiting runs out
  pub fn dispose(&self) -> (DisposedProcs, BoxFuture<()>) {
    self.stopped.store(true, std::sync::atomic::Ordering::Release);
    let (seen, closed) = self.closing.get_or_init(|| {
      let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
      let mut exits = tokio::task::JoinSet::new();
      for slot in self.remove(None) {
        let seen = seen.clone();
        exits.spawn(async move {
          let proc = match slot {
            Slot::Ready(_, p) => Some(p),
            Slot::Warming(_, mut rx) => rx.wait_for(Option::is_some).await.ok().and_then(|v| v.clone()).flatten(),
          };
          if let Some(p) = proc {
            seen.lock().push(p.clone());
            p.kill().await;
          }
        });
      }
      let (tx, rx) = tokio::sync::watch::channel(false);
      tokio::spawn(async move {
        while exits.join_next().await.is_some() {}
        tx.send_replace(true);
      });
      (seen, rx)
    });
    let mut closed = closed.clone();
    (seen.clone(), Box::pin(async move { let _ = closed.wait_for(|done| *done).await; }))
  }
}

async fn kill_slot(slot: Slot) {
  let proc = match slot {
    Slot::Ready(_, p) => Some(p),
    Slot::Warming(_, mut rx) => rx.wait_for(Option::is_some).await.ok().and_then(|v| v.clone()).flatten(),
  };
  if let Some(p) = proc {
    p.kill().await;
  }
}
