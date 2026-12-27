//! The agents: the registry and its probes, warm processes, remembered settings and model shapes, health, hidden
//! agents and the controls a new session paints before session/new

use std::collections::BTreeMap;
use std::sync::Arc;

use acpira_shared::agent_order::arrange_agents;
use acpira_shared::inventory::{AgentHealth, AgentHealthStage, AgentRuntimeInfo, HealthSource};
use acpira_shared::model_shapes::{ModelMemory, ModelShapes, is_model_control, learn_shape, model_params};
use acpira_shared::protocol::HostMsg;
use acpira_shared::settings::HiddenMap;
use acpira_shared::transcript::*;

use super::{LOGIN_PATH_REFRESH, PROBE_INTERVAL, SessionManager, SessionPrefs};
use crate::acp::agents::login_path;
use crate::acp::probe::probe_controls::probe_agent_controls;
use crate::acp::agents::registry::{AgentRegistry, SELF_AGENT_ID};
use crate::acp::session::AcpSession;
use crate::acp::transport::rpc::BoxFuture;
use crate::acp::vendors::Vendor;
use crate::util::now_iso;

/// Applied immediately in memory and in the same order to the shared copy under its file lock.
pub(super) type PrefsEdit = Box<dyn Fn(&mut SessionPrefs) + Send + Sync>;

impl SessionManager {
  /// Resolves once the first probe pass has run: `init` may return before it (see there)
  pub async fn agents_probed(&self) {
    let _ = self.first_probe.subscribe().wait_for(|done| *done).await;
  }

  /// Same rule as `pickDefaultAgent` (packages/shared/agentOrder.ts): the configured agent unless it is switched off or its
  /// CLI is missing, then the first enabled installed agent (the built-in one leads the registry). A missing default
  /// with nothing installed to take over stays, so the error names it; an unknown id stays (a custom agent not probed yet)
  pub(super) fn default_agent(&self) -> String {
    let preferred = (self.deps.default_agent)();
    let agents = self.agents();
    let Some(own) = agents.iter().find(|a| a.id == preferred) else { return preferred };
    let disabled = own.disabled == Some(true);
    if !disabled && own.available != Some(false) {
      return preferred;
    }
    let open: Vec<&AgentInfo> = agents.iter().filter(|a| a.disabled != Some(true)).collect();
    let installed = open.iter().find(|a| a.available != Some(false));
    installed.or(if disabled { open.first() } else { None }).map(|a| a.id.clone()).unwrap_or(preferred)
  }

  pub fn emit_agents(&self) {
    self.emit(HostMsg::Agents { agents: self.agents() });
  }

  pub(super) fn watch_registry(self: &Arc<Self>, r: &Arc<AgentRegistry>) {
    let old = {
      let st = self.state.lock();
      (st.registry.clone(), st.registry_watch)
    };
    old.0.unsubscribe(old.1);
    let me = self.me.clone();
    let id = r.subscribe(Arc::new(move || {
      if let Some(m) = me.upgrade() {
        m.emit_agents();
        m.schedule_probe();
      }
    }));
    self.state.lock().registry_watch = id;
  }

  pub fn reprobe(self: &Arc<Self>) -> BoxFuture<()> {
    let me = self.clone();
    Box::pin(async move {
      // Back from a terminal with something still missing: the rc files may have just gained its directory
      if me.registry().missing() && login_path::refresh(LOGIN_PATH_REFRESH).await {
        me.log_login_path();
      }
      me.registry().probe_all().await;
      me.schedule_probe();
    })
  }

  /// Poll only while something is missing
  pub(super) fn schedule_probe(self: &Arc<Self>) {
    let mut st = self.state.lock();
    if let Some(h) = st.probe_timer.take() {
      h.abort();
    }
    if st.disposed || !st.registry.missing() {
      return;
    }
    let weak = self.me.clone();
    let h = tokio::spawn(async move {
      tokio::time::sleep(PROBE_INTERVAL).await;
      if let Some(m) = weak.upgrade() {
        m.state.lock().probe_timer = None;
        m.reprobe().await;
      }
    });
    st.probe_timer = Some(h.abort_handle());
  }

  pub(super) fn warm(&self, agent: &str, account: Option<String>) {
    let Some(cwd) = self.folder_for(None, None) else { return };
    // A session in a folder on an SSH host starts its agent in this machine's home (`AcpSession::process_cwd`)
    let cwd = crate::workspace::process_folder(cwd);
    let acc = account.or_else(|| self.default_account(agent));
    self.pool.ensure(agent, &cwd, acc.as_deref());
  }

  pub(super) fn default_account(&self, agent: &str) -> Option<String> {
    self.deps.accounts.as_ref().filter(|a| a.supports(agent)).and_then(|a| a.default_for(agent)).map(|a| a.id)
  }

  pub fn last_settings(&self, agent: &str) -> Option<TurnSettings> {
    self.state.lock().prefs.last_settings.get(agent).cloned()
  }

  /// Only a confirmed model pick changes the model inherited by new sessions. An older session may still be
  /// on a different model when its approval, sidekick or reasoning level is changed.
  fn remember(&self, s: &AcpSession, picked: &BTreeMap<String, String>) {
    let mut controls = s.agent_controls();
    let mut config: BTreeMap<_, _> = controls.options.iter().filter_map(|c| {
      let value = c.value.as_ref()?;
      (picked.get(&c.id) == Some(value)).then(|| (c.id.clone(), value.clone()))
    }).collect();
    if config.is_empty() {
      return;
    }
    let params = model_params(&controls);
    let model = controls.options.iter().find(|c| is_model_control(c)).and_then(|c| Some((c.id.clone(), c.value.clone()?)));
    let model = model.filter(|(id, _)| config.contains_key(id) || params.keys().any(|key| config.contains_key(key)));
    // The queued edit needs only the model and parameter values, never the menu of every available model.
    controls.options.retain(|c| is_model_control(c) || params.contains_key(&c.id));
    controls.model_params.clear();
    for c in &mut controls.options { c.options.clear(); }
    // Once a split-access agent remembers its approval select, drop any stale pre-split level mode (`auto`, `bypassPermissions`, …)
    let levels = config.contains_key(crate::acp::session::access::APPROVAL)
      .then(|| self.registry().get(&s.agent).ok().and_then(|d| d.access.clone())).flatten();
    // Some agents offer a reasoning control without a model select. Keep such a pick as an ordinary setting.
    let picked_model = model.as_ref().is_some_and(|(id, _)| config.contains_key(id));
    if let Some((id, _)) = &model {
      config.remove(id);
      config.retain(|key, _| !params.contains_key(key));
    }
    let agent = s.agent.clone();
    let edit: PrefsEdit = Box::new(move |prefs| {
      let cur = prefs.last_settings.entry(agent.clone()).or_default();
      if let Some((id, value)) = &model {
        let memory = prefs.model_memory.entry(agent.clone()).or_default();
        let previous = cur.config.get(id);
        if picked_model || previous.is_none_or(|prev| prev == value) {
          // A model's parameters travel with it, including when the new one has fewer controls.
          if let Some(old) = previous.and_then(|prev| memory.picks.get(prev)) {
            cur.config.retain(|key, _| !old.contains_key(key));
          }
          cur.config.insert(id.clone(), value.clone());
          cur.config.extend(params.clone());
        }
        memory.note(&controls);
      }
      cur.config.extend(config.clone());
      if let Some(levels) = levels.as_deref()
        && cur.mode_id.as_deref().is_some_and(|m| crate::acp::session::access::is_level_mode(levels, m))
      {
        cur.mode_id = None;
      }
    });
    let changed = {
      let mut st = self.state.lock();
      let before = st.prefs.model_memory.get(&s.agent).cloned();
      edit(&mut st.prefs);
      st.prefs_edits.push(edit);
      let changed = before.as_ref() != st.prefs.model_memory.get(&s.agent);
      if changed { st.memory_cache.remove(&s.agent); }
      changed
    };
    self.save_prefs();
    if changed {
      for other in self.live_sessions().into_iter().filter(|other| other.agent == s.agent) {
        other.republish();
      }
    }
  }

  /// A user's pick on a live session, then the parameters that belong with it: `also` when the page sent them (a model
  /// picked together with its level), else what a newly picked model last ran with. The model's own switch has ended
  /// by then, carried-over effort included (`set_config_wire`), so nothing here races it. A parameter is set only when
  /// the session offers that value and holds another; one that fails is logged and the rest still apply
  pub(super) async fn pick_config(&self, s: &Arc<AcpSession>, config_id: String, value: String, also: Option<BTreeMap<String, String>>) -> anyhow::Result<()> {
    let model = s.agent_controls().options.iter().any(|c| c.id == config_id && is_model_control(c));
    s.select_config(config_id.clone(), value.clone()).await?;
    let controls = s.agent_controls();
    let landed = controls.options.iter().any(|c| c.id == config_id && c.value.as_deref() == Some(value.as_str()));
    let params = match also {
      Some(also) => Some(also),
      None if model && landed => self.state.lock().prefs.model_memory.get(&s.agent).and_then(|m| m.picks.get(&value).cloned()),
      None => None,
    };
    let mut picked = params.unwrap_or_default();
    for (id, wanted) in &picked {
      // A session still starting defers its picks (`defer_pick`): the parameter joins them, checked when they replay
      let apply = s.status() != SessionStatus::Ready
        || s.agent_controls().options.iter().any(|c| &c.id == id && c.value.as_deref() != Some(wanted.as_str()) && c.options.iter().any(|o| &o.id == wanted));
      if crate::acp::vendors::codex_persistent::requested(crate::acp::vendors::Vendor::of(self.registry().protocol_id(&s.agent)), id, wanted) {
        s.select_config(id.clone(), wanted.clone()).await?;
      } else if apply && let Err(e) = s.select_config(id.clone(), wanted.clone()).await {
        self.log(&format!("setConfig {id}={wanted} after {config_id} failed: {e}"));
      }
    }
    picked.insert(config_id, value);
    if s.status() == SessionStatus::Ready {
      self.remember(s, &picked);
    }
    Ok(())
  }

  /// What a session took over its remembered values while it started (`adopt_controls`) is remembered like a pick
  pub(super) fn remember_picked(&self, s: &AcpSession, picked: &TurnSettings) {
    if !picked.config.is_empty() {
      self.remember(s, &picked.config);
    }
    if let Some(mode) = picked.mode_id.as_deref().filter(|m| s.agent_controls().mode_id.as_deref() == Some(*m)) {
      self.remember_mode(&s.agent, mode);
    }
  }

  pub(super) fn remember_mode(&self, agent: &str, mode: &str) {
    {
      let mut st = self.state.lock();
      if st.prefs.last_settings.get(agent).and_then(|s| s.mode_id.as_deref()) == Some(mode) {
        return;
      }
      let (agent, mode) = (agent.to_owned(), mode.to_owned());
      let edit: PrefsEdit = Box::new(move |prefs| prefs.last_settings.entry(agent.clone()).or_default().mode_id = Some(mode.clone()));
      edit(&mut st.prefs);
      st.prefs_edits.push(edit);
    }
    self.save_prefs();
  }

  /// A ready session's agent truth tells which parameters its current model comes with
  pub(super) fn learn_shape_of(&self, s: &AcpSession) {
    if s.status() != SessionStatus::Ready {
      return;
    }
    let mut controls = s.agent_controls();
    // The host's sidekick selects list other CLIs' models: the session's, not a parameter this model came with
    controls.options.retain(|o| !crate::acp::session::host_sidekick::ours(o));
    let Some(model) = controls.options.iter().find(|c| is_model_control(c)).and_then(|c| c.value.clone()) else { return };
    {
      let mut st = self.state.lock();
      let Some(mut next) = learn_shape(st.prefs.model_shapes.as_ref().and_then(|m| m.get(&s.agent)), &controls) else { return };
      let Some(shape) = next.remove(&model) else { return };
      // Learning a shape is never a pick. Writing the whole agent here could put another window's old model back.
      let agent = s.agent.clone();
      let edit: PrefsEdit = Box::new(move |prefs| {
        prefs.model_shapes.get_or_insert_with(Default::default).entry(agent.clone()).or_default().insert(model.clone(), shape.clone());
      });
      edit(&mut st.prefs);
      st.prefs_edits.push(edit);
      st.shapes_cache.remove(&s.agent);
    }
    self.save_prefs();
  }

  fn save_prefs(&self) {
    let Some(me) = self.me.upgrade() else { return };
    let mut saves = self.prefs_saves.lock();
    saves.retain(|h| !h.is_finished());
    saves.push(tokio::spawn(async move {
      let _turn = me.prefs_writer.lock().await;
      let mut edits = std::mem::take(&mut me.state.lock().prefs_edits);
      if edits.is_empty() { return; }
      match me.deps.store.update_prefs(|prefs| edits.iter().for_each(|edit| edit(prefs))).await {
        Ok(prefs) => {
          me.adopt_prefs(prefs);
          me.bus.touch("prefs");
        }
        Err(e) => {
          // Retry with the next edit, ahead of anything picked while this write was in flight.
          let mut st = me.state.lock();
          edits.append(&mut st.prefs_edits);
          st.prefs_edits = edits;
          drop(st);
          me.log(&format!("prefs save failed: {e}"));
        }
      }
    }));
  }

  /// A refresh or another engine's completed write. Never race a local write with a read of the previous file.
  pub(super) async fn sync_prefs(&self) {
    let _turn = self.prefs_writer.lock().await;
    self.adopt_prefs(self.deps.store.load_prefs().await);
  }

  fn adopt_prefs(&self, mut prefs: SessionPrefs) {
    let changed: Vec<String> = {
      let mut st = self.state.lock();
      // Local clicks are visible immediately, even when their disk write is still queued.
      for edit in &st.prefs_edits { edit(&mut prefs); }
      st.prefs.last_settings.extend(prefs.last_settings);
      let mut changed = Vec::new();
      for (agent, shapes) in prefs.model_shapes.unwrap_or_default() {
        let mine = st.prefs.model_shapes.get_or_insert_with(Default::default).entry(agent.clone()).or_default();
        if shapes.iter().any(|(id, shape)| mine.get(id) != Some(shape)) {
          mine.extend(shapes);
          st.shapes_cache.remove(&agent);
          changed.push(agent);
        }
      }
      for (agent, memory) in prefs.model_memory {
        if st.prefs.model_memory.get(&agent) != Some(&memory) {
          st.prefs.model_memory.insert(agent.clone(), memory);
          st.memory_cache.remove(&agent);
          if !changed.contains(&agent) {
            changed.push(agent);
          }
        }
      }
      if changed.is_empty() {
        return;
      }
      changed
    };
    for s in self.live_sessions() {
      if changed.contains(&s.agent) {
        s.republish();
      }
    }
  }

  /// Swap the registry (acpira.agents changed): drop warm processes started with the old command, re-probe, re-push
  pub fn set_registry(self: &Arc<Self>, r: Arc<AgentRegistry>) {
    self.watch_registry(&r);
    self.state.lock().registry = r;
    self.pool.invalidate(None);
    let me = self.clone();
    tokio::spawn(async move {
      me.reprobe().await;
      me.emit_agents();
    });
  }

  /// Agents started from now on get a fresh process (the network route changed); running sessions keep theirs
  pub fn invalidate_warm_pool(&self) {
    self.pool.invalidate(None);
  }

  /// Every agent's latest in-app install, for the init state
  pub fn agent_installs(&self) -> Vec<acpira_shared::protocol::AgentInstallProgress> {
    self.installs.list()
  }

  pub fn agents(&self) -> Vec<AgentInfo> {
    let registry = self.registry();
    let all: Vec<AgentInfo> = registry
      .list()
      .into_iter()
      .map(|mut a| {
        if let Some(m) = self.deps.accounts.as_ref().filter(|m| m.supports(&a.id)) {
          a.accounts = Some(true);
          a.account_keys = m.accepts_keys(&a.id).then_some(true);
          a.manual_quota = m.manual_quota(&a.id).then_some(true);
          a.quota_cooldown = Some(m.manual_quota_cooldown_secs(&a.id));
          a.credentials_locked = m.credentials_locked(&a.id).then_some(true);
        } else {
          a.local_account = self.deps.local_accounts.as_ref().and_then(|l| l.get(&a.id));
          if a.local_account.is_some() {
            a.quota_cooldown = Some(crate::accounts::local::MANUAL_QUOTA_COOLDOWN_SECS);
          }
        }
        a
      })
      .collect();
    arrange_agents(all, &(self.deps.agent_prefs)())
  }

  pub fn runtime_info(&self, agent: &str) -> Option<AgentRuntimeInfo> {
    for s in self.live_sessions() {
      if s.agent == agent
        && let Some(info) = s.runtime_info()
      {
        return Some(info);
      }
    }
    self.state.lock().probed.get(agent).map(|p| p.runtime.clone())
  }

  pub fn agent_health(&self, agent: &str) -> Option<AgentHealth> {
    self.state.lock().health.get(agent).cloned()
  }

  pub fn hidden(&self) -> HiddenMap {
    (self.deps.hidden)()
  }

  pub fn emit_hidden(&self) {
    let hidden = self.hidden();
    for s in self.live_sessions() {
      s.update_host_sidekick_hidden(hidden.clone());
    }
    self.emit(HostMsg::Hidden { hidden });
  }

  /// The built-in agent's settings were saved here: its processes push their sessions' changed controls at once
  /// (`acpira_agent::acp::SETTINGS_CHANGED`), each process told once, and every page holding its model list (the
  /// persona page, the agent page, the summon menu) gets the new one
  pub fn builtin_settings_saved(&self) {
    let live: Vec<_> = self.state.lock().live.values().filter(|s| s.agent == SELF_AGENT_ID).cloned().collect();
    let mut told: Vec<Arc<crate::acp::transport::process::AgentProcess>> = vec![];
    for s in live {
      let proc = s.core.lock().proc.clone();
      if let Some(p) = proc.filter(|p| !told.iter().any(|t| Arc::ptr_eq(t, p))) {
        p.notify(acpira_agent::acp::SETTINGS_CHANGED, serde_json::json!({}));
        told.push(p);
      }
    }
    let Some(me) = self.me.upgrade() else { return };
    tokio::spawn(async move {
      me.emit(me.page_controls(SELF_AGENT_ID, false, None).await);
      for s in me.live_sessions() {
        if s.agent != SELF_AGENT_ID {
          s.refresh_host_sidekick().await;
        }
      }
    });
  }

  /// Push an account-catalog agent's updated model list to open pages and host-sidekick menus after its default
  /// account changed or a manual quota check refreshed its catalog.
  pub(super) fn notify_account_catalog(&self, agent: &str) {
    if !Vendor::of(self.registry().protocol_id(agent)).account_catalog() {
      return;
    }
    let Some(me) = self.me.upgrade() else { return };
    let agent = agent.to_owned();
    tokio::spawn(async move {
      me.emit(me.page_controls(&agent, false, None).await);
      for s in me.live_sessions() {
        if s.agent != SELF_AGENT_ID {
          s.refresh_host_sidekick().await;
        }
      }
    });
  }

  /// The built-in agent's configOptions as a new session of it gets them. They follow from its settings
  /// (`providers.json`), so they are worked out from the file rather than remembered from a session or probe that read
  /// an older one: a model added or switched off shows everywhere at once
  fn builtin_controls(&self, settings: Option<&TurnSettings>, from: Option<&str>) -> SessionControls {
    use acpira_agent::acp::{Offers, SessionState, config_options};
    use acpira_agent::config::ConfigCache;
    let root = self.data_root();
    let config = from.and_then(|m| ConfigCache::of_client(root.clone(), m)).unwrap_or_else(|| ConfigCache::new(root)).get();
    // Preview the picked model's speed control: the provider default can offer boolean Fast or no speed at all.
    let st = SessionState { model: settings.and_then(|s| s.config.get("model")).cloned(), approval: config.approval(), ..Default::default() };
    // The capabilities the engine's initialize declares (`transport/process.rs`), so the preview has the live shape
    let options = config_options(&config, &crate::model_catalog::current(), &st, Offers { booleans: true, sidekick: true });
    let mut controls = SessionControls::default();
    let modes = serde_json::json!({ "currentModeId": acpira_agent::modes::AGENT, "availableModes": acpira_agent::acp::mode_options(&config, &st, |_| true) });
    crate::acp::transcript::normalize::init_controls(&mut controls, Some(&modes), Some(&serde_json::Value::Array(options)));
    acpira_shared::model_sources::apply_model_sources(SELF_AGENT_ID, &mut controls.options, &Default::default());
    controls
  }

  /// A settings read and a provider-save push must give the persona picker the same model list and parameters.
  pub(crate) async fn page_controls(self: &Arc<Self>, agent: &str, fresh: bool, cwd: Option<String>) -> HostMsg {
    // A manual refresh also probes the CLI for the inventory's version and health.
    if fresh { self.probe_controls(agent).await; }
    let commands = self.known_commands(agent).await;
    let saved = self.last_settings(agent).unwrap_or_default();
    let mut snapshot = self.known_start_controls(agent, Some(&saved)).await;
    let mut controls = std::mem::take(&mut snapshot.options);
    let mut shapes = if agent == SELF_AGENT_ID { Some(std::mem::take(&mut snapshot.model_params)) } else { self.model_shapes(agent) };
    snapshot.model_params.clear();
    if let Some(id) = saved.mode_id.as_ref().filter(|id| snapshot.modes.iter().any(|m| &m.id == *id)) {
      snapshot.mode_id = Some(id.clone());
    }
    let mode_state = (!snapshot.modes.is_empty() || !controls.is_empty()).then_some(snapshot);
    use acpira_shared::composer_controls::{is_model_config_control, is_reasoning_control};
    use acpira_shared::model_shapes::{offered_model, shape_for};
    let parameter = |c: &ConfigControl| is_reasoning_control(c) || is_model_config_control(c);
    let restore = |c: &mut ConfigControl, picks: &BTreeMap<String, String>| {
      if let Some(v) = picks.get(&c.id).filter(|v| c.options.iter().any(|o| &o.id == *v)) { c.value = Some(v.clone()); }
    };
    // Learned shapes describe the menu, not necessarily the last level picked on it.
    if let (Some(shapes), Some(memory)) = (&mut shapes, self.model_memory_arc(agent)) {
      for (model, shape) in shapes {
        if let Some(picks) = memory.picks.get(model) {
          for c in shape.iter_mut().filter(|c| parameter(c)) { restore(c, picks); }
        }
      }
    }
    let mut use_saved_params = true;
    if let Some(model) = controls.iter_mut().find(|c| is_model_control(c)) && let Some(pick) = saved.config.get(&model.id) {
      if let Some(id) = offered_model(model, pick).map(str::to_owned) {
        if model.value.as_ref() != Some(&id) {
          model.value = Some(id.clone());
          let shape = shape_for(shapes.as_ref(), model, &id);
          controls.retain(|c| !parameter(c));
          controls.extend(shape.into_iter().flatten().filter(|c| parameter(c)).cloned());
        }
      } else { use_saved_params = false; }
    }
    for c in &mut controls {
      if c.id == crate::acp::session::access::APPROVAL || (use_saved_params && parameter(c)) { restore(c, &saved.config); }
    }
    HostMsg::Controls { agent: agent.to_owned(), controls, mode_state, shapes, commands, cwd }
  }

  /// This agent's sessions newest-first, ignoring pins (`sort_index` puts pinned sessions first for the list UI).
  fn recent_agent_sessions(&self, agent: &str) -> Vec<String> {
    self.recent_sessions_matching(agent, None)
  }

  /// Sessions eligible to supply `agent`'s default model catalog: for per-account catalog CLIs (Antigravity, Devin),
  /// another account's stored session (e.g. a 2-model Devin Free chat) must not stand in for the default account.
  fn recent_catalog_sessions(&self, agent: &str) -> Vec<String> {
    let filter = Vendor::of(self.registry().protocol_id(agent)).account_catalog().then(|| self.default_account(agent));
    self.recent_sessions_matching(agent, filter)
  }

  fn recent_sessions_matching(&self, agent: &str, account: Option<Option<String>>) -> Vec<String> {
    let st = self.state.lock();
    let mut entries: Vec<(&str, &str)> = st
      .index
      .iter()
      .filter(|s| s.agent == agent && account.as_ref().is_none_or(|want| s.account_id == *want))
      .map(|s| (s.id.as_str(), s.updated_at.as_str()))
      .collect();
    entries.sort_by(|a, b| b.1.cmp(a.1));
    entries.into_iter().map(|(id, _)| id.to_owned()).collect()
  }

  /// Probed controls matching the agent's current default account (when its catalog is account-scoped).
  fn current_probed_controls(&self, agent: &str) -> Option<SessionControls> {
    let scoped = Vendor::of(self.registry().protocol_id(agent)).account_catalog();
    let default_acc = scoped.then(|| self.default_account(agent)).flatten();
    let st = self.state.lock();
    let p = st.probed.get(agent)?;
    if scoped && p.account_id != default_acc {
      return None;
    }
    Some(p.controls.clone())
  }

  /// Record a ready session's freshly-fetched controls as the latest observation for its agent, superseding any older
  /// probe snapshot. Kept even if an unprompted session is later dropped empty, and skipped on failed or degraded
  /// starts so an earlier valid snapshot survives.
  pub(super) fn note_session_controls(&self, s: &AcpSession) {
    if s.agent == SELF_AGENT_ID {
      return;
    }
    let (mut controls, runtime, account_id) = {
      let c = s.core.lock();
      if c.status != SessionStatus::Ready || c.picks.controls_missing {
        return;
      }
      // A chat on a non-default account must not overwrite the settings / new-session catalog of the default one.
      if s.vendor.account_catalog() && c.account_id != self.default_account(&s.agent) {
        return;
      }
      let Some(runtime) = c.proc.as_ref().map(|p| crate::acp::transcript::normalize::runtime_info_of(&p.init)) else {
        return;
      };
      (c.state.controls.clone(), runtime, c.account_id.clone())
    };
    let options = &mut controls.options;
    options.retain(|o| !crate::acp::session::host_sidekick::ours(o));
    let vendor = Vendor::of(self.registry().protocol_id(&s.agent));
    vendor.tidy_controls(options);
    crate::acp::vendors::codex_persistent::hide_cached(vendor, options);
    if options.is_empty() && controls.modes.is_empty() {
      return;
    }
    let mut st = self.state.lock();
    let had_model = st.probed.get(&s.agent).is_some_and(|p| crate::acp::session::controls::has_model_control(&p.controls.options));
    if had_model && !crate::acp::session::controls::has_model_control(options) {
      return;
    }
    st.probed.insert(s.agent.clone(), crate::acp::probe::probe_controls::ProbeResult { controls, runtime, account_id });
  }

  /// The configOptions an agent offered most recently. Prefer a session that actually carries a model select over a
  /// newer degraded one (e.g. an Antigravity restore whose model catalog failed transiently) that only has `approval`.
  pub async fn known_controls(&self, agent: &str) -> Vec<ConfigControl> {
    self.known_start_controls(agent, None).await.options
  }

  /// The CLIs a host-owned sidekick can run in (`acp/session/host_sidekick.rs`): every agent that is on and found, with
  /// the model select its probe, a live session or one of its newest records showed
  pub async fn sidekick_sources(&self, from: Option<&str>) -> Vec<crate::acp::session::host_sidekick::SidekickSource> {
    // Records to open per agent before giving up on it: older ones are not worth the reads
    const RECORDS: usize = 3;
    let mut index = self.state.lock().index.clone();
    index.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let mut out = vec![];
    for a in self.agents() {
      if a.disabled == Some(true) || a.available == Some(false) {
        continue;
      }
      // The built-in agent's models and parameters come from the sender's settings, not from a previous session.
      if a.id == SELF_AGENT_ID {
        let controls = self.builtin_controls(None, from);
        if let Some(model) = controls.options.into_iter().find(|o| is_model_control(o) && !o.options.is_empty()) {
          out.push(crate::acp::session::host_sidekick::SidekickSource { shapes: Some(controls.model_params), agent: a.id, name: a.name, model });
        }
        continue;
      }
      let mut options = self.current_probed_controls(&a.id).map(|c| c.options).unwrap_or_default();
      let scoped = Vendor::of(self.registry().protocol_id(&a.id)).account_catalog();
      let default_acc = scoped.then(|| self.default_account(&a.id)).flatten();
      for s in index.iter().filter(|s| s.agent == a.id && (!scoped || s.account_id == default_acc)).take(RECORDS) {
        if crate::acp::session::controls::has_model_control(&options) {
          break;
        }
        options = match self.live(&s.id) {
          Some(l) => l.agent_controls().options,
          None => self.deps.store.load_controls(&s.id).await.map(|c| c.options).unwrap_or_default(),
        };
      }
      let Some(model) = options.into_iter().find(|o| is_model_control(o) && !o.options.is_empty()) else { continue };
      out.push(crate::acp::session::host_sidekick::SidekickSource { shapes: self.model_shapes(&a.id), agent: a.id, name: a.name, model });
    }
    out
  }

  /// The slash commands this agent's newest session advertised, for a page with no session of its own yet
  pub async fn known_commands(&self, agent: &str) -> Vec<SlashCommand> {
    for id in self.recent_agent_sessions(agent) {
      let commands = match self.live(&id) {
        Some(l) => l.agent_commands(),
        None => self.deps.store.load_commands(&id).await.unwrap_or_default(),
      };
      if !commands.is_empty() {
        return commands;
      }
    }
    vec![]
  }

  /// The parameters each of this agent's models came with, as remembered from its sessions (`model_shapes.rs`)
  pub fn model_shapes(&self, agent: &str) -> Option<ModelShapes> {
    self.model_shapes_arc(agent).map(|s| (*s).clone())
  }

  /// Cached, already-tidied `Arc<ModelShapes>` for `agent` (O(1) clone on every 16 ms view push).
  pub fn model_shapes_arc(&self, agent: &str) -> Option<Arc<ModelShapes>> {
    let mut st = self.state.lock();
    if let Some(cached) = st.shapes_cache.get(agent) {
      return Some(cached.clone());
    }
    let mut shapes = st.prefs.model_shapes.as_ref().and_then(|s| s.get(agent).cloned())?;
    let vendor = crate::acp::vendors::Vendor::of(st.registry.protocol_id(agent));
    for opts in shapes.values_mut() {
      vendor.tidy_controls(opts);
      crate::acp::vendors::codex_persistent::hide_cached(vendor, opts);
    }
    let arc = Arc::new(shapes);
    st.shapes_cache.insert(agent.to_owned(), arc.clone());
    Some(arc)
  }

  /// What the user last ran each of this agent's models with
  pub fn model_memory(&self, agent: &str) -> Option<ModelMemory> {
    self.model_memory_arc(agent).map(|m| (*m).clone())
  }

  /// Cached `Arc<ModelMemory>` for `agent` (O(1) clone on every 16 ms view push).
  pub fn model_memory_arc(&self, agent: &str) -> Option<Arc<ModelMemory>> {
    let mut st = self.state.lock();
    if let Some(cached) = st.memory_cache.get(agent) {
      return Some(cached.clone());
    }
    let arc = Arc::new(st.prefs.model_memory.get(agent).cloned()?);
    st.memory_cache.insert(agent.to_owned(), arc.clone());
    Some(arc)
  }

  /// What a new session of this agent paints before session/new: the probe's or a stored session's options (the built-in
  /// agent's from its settings), and the mode state from the same source
  pub(super) async fn known_start_controls(&self, agent: &str, settings: Option<&TurnSettings>) -> SessionControls {
    if agent == SELF_AGENT_ID { return self.builtin_controls(settings, None); }
    let mut out = SessionControls::default();
    let probed = self.current_probed_controls(agent);
    if let Some(c) = probed {
      out = c;
    } else {
      let mut without_model = 0;
      for id in self.recent_catalog_sessions(agent) {
        let c = match self.live(&id) {
          Some(l) => l.agent_controls(),
          None => self.deps.store.load_controls(&id).await.unwrap_or_default(),
        };
        if crate::acp::session::controls::has_model_control(&c.options) { out = c; break; }
        if !c.options.is_empty() || !c.modes.is_empty() {
          if without_model == 0 { out = c; }
          without_model += 1;
          if without_model == 5 { break; }
        }
      }
    }
    // Grok supplies no native modes; use the same registry fallback as a live session.
    if out.modes.is_empty() && let Some(def) = self.registry().try_get(agent) && !def.ignore_modes && let Some(syn) = &def.modes {
      out.modes = syn.clone();
      for mode in &mut out.modes { mode.description = mode.description.as_deref().map(crate::i18n::t_or); }
      out.mode_id = out.modes.first().map(|m| m.id.clone());
    }
    let vendor = crate::acp::vendors::Vendor::of(self.registry().protocol_id(agent));
    vendor.tidy_modes(&mut out.modes);
    vendor.tidy_controls(&mut out.options);
    crate::acp::vendors::codex_persistent::hide_cached(vendor, &mut out.options);
    out
  }

  /// A new or resumed session is also a fresh observation of this login's catalog. Never use
  /// preview controls left over from another account when the CLI opened without a model list.
  pub(super) fn check_session_models(&self, s: &AcpSession) {
    if s.vendor != Vendor::Antigravity {
      return;
    }
    let (account, model) = {
      let c = s.core.lock();
      if c.status != SessionStatus::Ready || c.picks.controls_missing {
        return;
      }
      let Some(model) = c.state.controls.options.iter().find(|o| is_model_control(o)) else { return };
      (c.account_id.clone(), model.clone())
    };
    self.refresh_older_catalogs(&s.agent, account.as_deref(), &model);
  }

  fn refresh_older_catalogs(&self, agent: &str, account: Option<&str>, model: &ConfigControl) {
    for s in self.live_sessions().into_iter().filter(|s| s.agent == agent) {
      s.refresh_if_models_added(account, model);
    }
  }

  /// The settings page's refresh button: re-read PATH / registry and run a throwaway spawn for the CLI's configOptions
  pub async fn probe_controls(self: &Arc<Self>, agent: &str) -> Vec<ConfigControl> {
    self.probe_controls_for(agent, self.default_account(agent)).await
  }

  pub(super) async fn probe_controls_for(self: &Arc<Self>, agent: &str, acc: Option<String>) -> Vec<ConfigControl> {
    self.pool.invalidate(Some(agent));
    if login_path::refresh(std::time::Duration::ZERO).await {
      self.log_login_path();
    }
    let registry = self.registry();
    registry.forget_resolved(agent);
    let Ok(def) = registry.get(agent).cloned() else { return self.known_controls(agent).await };
    let Some(bin) = registry.resolve_binary(agent).await else {
      // Even when availability stayed false, refreshed PATH directories should reach the searched hint
      self.emit_agents();
      self.log(&format!("probe {agent}: no binary"));
      return self.known_controls(agent).await;
    };
    let agy = Vendor::of(def.protocol_id()) == Vendor::Antigravity;
    if let (Some(a), Some(m)) = (&acc, &self.deps.accounts)
      && m.unavailable(agent, a).is_some()
    {
      return self.known_controls(agent).await;
    }
    let env = match (&acc, &self.deps.accounts) {
      (Some(a), Some(m)) => match m.spawn_env_for(agent, a).await {
        Ok(env) => env,
        Err(e) => {
          self.log(&format!("probe {agent}: account credentials unavailable: {e}"));
          return self.known_controls(agent).await;
        }
      },
      _ => None,
    };
    // Without its private home a saved account's probe would read the Antigravity app's login instead.
    if agy && acc.is_some() && env.is_none() {
      return self.known_controls(agent).await;
    }
    let hooks = self.deps.accounts.clone().map(crate::accounts::account_manager::AccountHooks);
    let auth = hooks.as_ref().zip(acc.as_deref()).map(|(h, a)| (h as &dyn crate::accounts::SessionAccountHooks, a));
    // A project shell without any project probes in the home directory, like a shell without a workspace always did
    let cwd = crate::workspace::process_folder(self.folder_for(None, None).unwrap_or_else(|| (self.deps.cwd)()));
    match probe_agent_controls(&def, &bin, &cwd, env.as_ref(), auth, self.deps.log.clone(), None).await {
      Ok((mut controls, runtime)) => {
        if def.ignore_modes || crate::acp::session::controls::modes_mirror_reasoning(&controls) {
          controls.modes.clear();
          controls.mode_id = None;
          controls.mode_config_id = None;
        } else if let Some(levels) = &def.access {
          crate::acp::session::access::split(levels, &mut controls, &mut Default::default());
        }
        let r = crate::acp::probe::probe_controls::ProbeResult { controls, runtime, account_id: acc.clone() };
        if agy {
          let Some(model) = r.controls.options.iter().find(|c| is_model_control(c) && !c.options.is_empty()) else {
            self.log(&format!("probe {agent}: session/new returned no model options; keeping known controls"));
            self.warm(agent, acc);
            return self.known_controls(agent).await;
          };
          self.refresh_older_catalogs(agent, acc.as_deref(), model);
        }
        // A chat's account need not be the one used by settings and new sessions.
        if acc != self.default_account(agent) {
          return r.controls.options;
        }
        let options = r.controls.options.clone();
        {
          let mut st = self.state.lock();
          st.probed.insert(agent.to_owned(), r);
          st.health.insert(
            agent.to_owned(),
            AgentHealth { stage: AgentHealthStage::Ready, at: now_iso(), error: None, source: HealthSource::Probe },
          );
        }
        self.warm(agent, acc);
        options
      }
      Err(e) => {
        self.state.lock().health.insert(
          agent.to_owned(),
          AgentHealth { stage: e.stage, at: now_iso(), error: Some(e.message.clone()), source: HealthSource::Probe },
        );
        self.log(&format!("probe {agent} failed: {}", e.message));
        self.known_controls(agent).await
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use acpira_shared::agent_order::AgentPrefs;
  use serde_json::json;

  use super::*;
  use crate::acp::session::CompactionPolicy;
  use crate::session_manager::ManagerDeps;
  use crate::store::record::SessionRecord;
  use crate::store::transcript_store::TranscriptStore;

  fn test_manager(dir: &std::path::Path) -> Arc<SessionManager> {
    let store = TranscriptStore::new(dir.join("sessions"), Arc::new(|_| {}), None);
    let registry = Arc::new(AgentRegistry::new(&serde_json::Value::Null));
    SessionManager::new(
      registry,
      ManagerDeps {
        store,
        log: Arc::new(|_| {}),
        cwd: Arc::new(|| "/w".into()),
        projects: Arc::new(|| false),
        default_agent: Arc::new(|| "antigravity".into()),
        agent_prefs: Arc::new(AgentPrefs::default),
        run_in_terminal: Arc::new(|_, _, _, _| {}),
        toast: Arc::new(|_, _| {}),
        accounts: None,
        local_accounts: None,
        compaction: Arc::new(|| CompactionPolicy { at_tokens: 0.0, auto: false }),
        auto_title: Arc::new(|| false),
        plan_auto_approve: Arc::new(Vec::new),
        ssh_local_agents: Arc::new(Default::default),
        hidden: Arc::new(Default::default),
        scope: Arc::new(|| "all".into()),
        shared_mcp: None,
        plugin_hooks: None,
        plugin_prompts: None,
        plugin_runtime: None,
        host_mcp: None,
        lease_root: dir.to_path_buf(),
        bus: false,
        attention: None,
        live: None,
        remote: None,
        browser: None,
      },
    )
  }

  fn record(id: &str, updated_at: &str, options: serde_json::Value) -> SessionRecord {
    serde_json::from_value(json!({
      "id": id, "agent": "antigravity", "cwd": "/w", "title": id,
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": updated_at,
      "turns": [], "controls": { "modes": [{ "id": "default", "name": "Default" }], "modeId": "default", "options": options },
      "commands": []
    }))
    .unwrap()
  }

  #[tokio::test]
  async fn cold_draft_publishes_offered_modes_without_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let m = test_manager(dir.path());
    let controls = serde_json::from_value(json!({"modes":[{"id":"build","name":"Build"},{"id":"plan","name":"Plan"}],
      "modeId":"build","modeConfigId":"workflow"})).unwrap();
    m.state.lock().probed.insert("opencode".into(), crate::acp::probe::probe_controls::ProbeResult { controls, runtime: Default::default(), account_id: None });
    for (pick, expected) in [(None, "build"), (Some("plan"), "plan"), (Some("gone"), "build")] {
      m.state.lock().prefs.last_settings.entry("opencode".into()).or_default().mode_id = pick.map(str::to_owned);
      let HostMsg::Controls { mode_state: Some(state), .. } = m.page_controls("opencode", false, None).await else { panic!("missing mode state") };
      assert_eq!(state.modes.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["build", "plan"]);
      assert_eq!((state.mode_id.as_deref(), state.mode_config_id.as_deref()), (Some(expected), Some("workflow")));
    }
    let HostMsg::Controls { mode_state: Some(grok), .. } = m.page_controls("grok", false, None).await else { panic!("missing registry fallback") };
    assert_eq!(grok.mode_id.as_deref(), Some("default"));
    assert!(grok.modes.iter().any(|m| m.id == "yolo"));
  }

  #[tokio::test]
  async fn draft_model_and_effort_follow_the_saved_pick_not_the_probe() {
    let dir = tempfile::tempdir().unwrap();
    let m = test_manager(dir.path());
    let options = serde_json::from_value(json!([
      {"id":"model","name":"Model","value":"a","options":[{"id":"a","name":"A"},{"id":"b","name":"B"}]},
      {"id":"effort","name":"Effort","category":"thought_level","value":"low","options":[{"id":"low","name":"Low"}]}
    ])).unwrap();
    {
      let mut st = m.state.lock();
      st.probed.insert("fake".into(), crate::acp::probe::probe_controls::ProbeResult { controls: SessionControls { options, ..Default::default() }, runtime: Default::default(), account_id: None });
      st.prefs.model_shapes = Some(serde_json::from_value(json!({"fake":{"b":[
        {"id":"effort","name":"Effort","category":"thought_level","value":"low","options":[{"id":"low","name":"Low"},{"id":"high","name":"High"}]}
      ]}})).unwrap());
      st.prefs.last_settings.insert("fake".into(), serde_json::from_value(json!({"config":{"model":"b","effort":"high"}})).unwrap());
    }
    let HostMsg::Controls { controls, .. } = m.page_controls("fake", false, None).await else { panic!("expected controls") };
    assert_eq!(controls[0].value.as_deref(), Some("b"));
    assert_eq!(controls[1].value.as_deref(), Some("high"));
  }

  #[tokio::test]
  async fn draft_approval_follows_the_user_pick_instead_of_the_catalog_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let m = test_manager(dir.path());
    let options = serde_json::from_value(json!([{
      "id": "approval", "name": "Approval", "category": "_permission_mode", "value": "ask",
      "options": [{ "id": "ask", "name": "Ask" }, { "id": "full", "name": "Full access" }]
    }])).unwrap();
    m.state.lock().probed.insert("antigravity".into(), crate::acp::probe::probe_controls::ProbeResult { controls: SessionControls { options, ..Default::default() }, runtime: Default::default(), account_id: None });
    for (pick, expected) in [(None, "ask"), (Some("full"), "full"), (Some("ask"), "ask"), (Some("retired"), "ask")] {
      if let Some(value) = pick {
        m.state.lock().prefs.last_settings.entry("antigravity".into()).or_default().config.insert("approval".into(), value.into());
      }
      let HostMsg::Controls { controls, .. } = m.page_controls("antigravity", false, Some("ssh://dev/work".into())).await else { panic!("expected controls") };
      assert_eq!(controls[0].value.as_deref(), Some(expected), "draft with remembered {pick:?}");
    }
  }

  #[tokio::test]
  async fn known_controls_skips_degraded_model_less_session_for_healthy_record() {
    let dir = tempfile::tempdir().unwrap();
    let m = test_manager(dir.path());
    let approval_only = json!([{
      "id": "approval", "name": "Approval", "category": "_permission_mode", "value": "full",
      "options": [{ "id": "ask", "name": "Default" }, { "id": "full", "name": "Full access" }]
    }]);
    let healthy = json!([
      { "id": "approval", "name": "Approval", "category": "_permission_mode", "value": "full",
        "options": [{ "id": "ask", "name": "Default" }, { "id": "full", "name": "Full access" }] },
      { "id": "model", "name": "Model", "category": "model", "value": "gemini-4-neon",
        "options": [{ "id": "gemini-4-neon", "name": "Gemini 4 Neon" }] }
    ]);
    let newer = record("s-degraded", "2026-01-02T00:00:00.000Z", approval_only);
    let older = record("s-healthy", "2026-01-01T00:00:00.000Z", healthy);
    std::fs::create_dir_all(dir.path().join("sessions")).unwrap();
    std::fs::write(dir.path().join("sessions/s-degraded.json"), serde_json::to_vec(&newer).unwrap()).unwrap();
    std::fs::write(dir.path().join("sessions/s-healthy.json"), serde_json::to_vec(&older).unwrap()).unwrap();
    {
      let mut st = m.state.lock();
      st.index = vec![newer.summary(), older.summary()];
    }
    let known = m.known_controls("antigravity").await;
    assert!(crate::acp::session::controls::has_model_control(&known), "known_controls must skip the approval-only record: {known:?}");
    let start = m.known_start_controls("antigravity", None).await;
    assert!(crate::acp::session::controls::has_model_control(&start.options), "known_start_controls must skip the approval-only record: {:?}", start.options);
  }

  #[tokio::test]
  async fn known_controls_and_related_lookups_ignore_pinned_order() {
    let dir = tempfile::tempdir().unwrap();
    let m = test_manager(dir.path());
    let mut pinned: SessionRecord = serde_json::from_value(json!({
      "id": "s-pinned", "agent": "codex", "cwd": "/w", "title": "old", "pinned": true,
      "createdAt": "2026-11-23T00:00:00.000Z", "updatedAt": "2026-11-23T00:00:00.000Z",
      "turns": [], "controls": {
        "modes": [{ "id": "old-mode", "name": "Old" }], "modeId": "old-mode",
        "options": [{ "id": "model", "name": "Model", "category": "model", "value": "old-model",
          "options": [{ "id": "old-model", "name": "Old Model" }] }]
      },
      "commands": [{ "name": "old", "description": "Old cmd" }]
    }))
    .unwrap();
    let newer: SessionRecord = serde_json::from_value(json!({
      "id": "s-newer", "agent": "codex", "cwd": "/w", "title": "new",
      "createdAt": "2026-12-19T00:00:00.000Z", "updatedAt": "2026-12-19T00:00:00.000Z",
      "turns": [], "controls": {
        "modes": [{ "id": "new-mode", "name": "New" }], "modeId": "new-mode",
        "options": [{ "id": "model", "name": "Model", "category": "model", "value": "new-model",
          "options": [{ "id": "new-model", "name": "New Model" }] }]
      },
      "commands": [{ "name": "new", "description": "New cmd" }]
    }))
    .unwrap();
    std::fs::create_dir_all(dir.path().join("sessions")).unwrap();
    std::fs::write(dir.path().join("sessions/s-pinned.json"), serde_json::to_vec(&pinned).unwrap()).unwrap();
    std::fs::write(dir.path().join("sessions/s-newer.json"), serde_json::to_vec(&newer).unwrap()).unwrap();
    pinned.pinned = Some(true);
    {
      let mut st = m.state.lock();
      st.index = vec![newer.summary(), pinned.summary()];
      crate::store::transcript_store::sort_index(&mut st.index);
      // Confirm sort_index places the pinned older session ahead of the newer unpinned one
      assert_eq!(st.index[0].id, "s-pinned");
    }
    let known = m.known_controls("codex").await;
    assert_eq!(known[0].options[0].id, "new-model", "known_controls must ignore pinned-first order: {known:?}");
    let start = m.known_start_controls("codex", None).await;
    assert_eq!(start.options[0].options[0].id, "new-model");
    assert_eq!(start.modes[0].id, "new-mode");
    let cmds = m.known_commands("codex").await;
    assert_eq!(cmds.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["new"]);
    let sources = m.sidekick_sources(None).await;
    let codex = sources.iter().find(|s| s.agent == "codex").expect("codex sidekick source");
    assert_eq!(codex.model.options[0].id, "new-model");
  }
}
