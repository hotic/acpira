//! The settings page's host-side counterpart: builds the SettingsView from acpira.*,
//! writes edits back, and scans agent inventories on demand

use std::sync::Arc;

use anyhow::Result;
use serde_json::Value;

use acpira_shared::appearance::AXES;
use acpira_shared::i18n::{Language, Locale, resolve_locale};
use acpira_shared::inventory::{AgentHealth, AgentInventory, AgentRuntimeInfo};
use acpira_shared::settings::{SettingsView, sanitize_setting};

use crate::acp::agents::registry::AgentRegistry;
use crate::acp::agents::version;
use crate::acp::transport::rpc::BoxFuture;
use crate::agent_ext::agent_ext;
use crate::inventory::{ScanEnv, ScanInput, scan_inventory};
use crate::shared_config::{AGENTS, Outcome, Places, SharedConfig};
use acpira_shared::providers::{ProviderAction, ProvidersView};
use acpira_shared::shared_config::{SharedAction, SharedView};

/// A setting as one window's shell sees it (None: the current window)
pub type WireRead = Arc<dyn Fn(Option<u64>, &str) -> Option<Value> + Send + Sync>;
/// Read / update a built-in agent's executable override in agents.json (`None` resets to automatic discovery)
pub type AgentCommandRead = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type AgentCommandWrite = Arc<dyn Fn(String, Option<String>) -> BoxFuture<Result<()>> + Send + Sync>;

pub struct SettingsDeps {
  pub agent_config_path: std::path::PathBuf,
  pub agent_command_override: AgentCommandRead,
  pub set_agent_command: AgentCommandWrite,
  /// A setting as one window's shell sees it (its own snapshot for shell keys; None: the current window)
  pub read: WireRead,
  pub write: Arc<dyn Fn(String, Value) -> BoxFuture<Result<()>> + Send + Sync>,
  /// One window's IDE language (None: the current window's)
  pub host_language: Arc<dyn Fn(Option<u64>) -> String + Send + Sync>,
  pub registry: Arc<dyn Fn() -> Arc<AgentRegistry> + Send + Sync>,
  pub runtime_info: crate::util::Lookup<AgentRuntimeInfo>,
  pub health: crate::util::Lookup<AgentHealth>,
  pub home: Arc<dyn Fn() -> String + Send + Sync>,
  pub shared: Arc<SharedConfig>,
  /// Whether a language pack of voice input is on disk
  pub voice_pack: Arc<dyn Fn() -> bool + Send + Sync>,
  /// The persona file behind the `subagents` key (`relay/roster.rs`)
  pub roster: Arc<crate::relay::roster::Roster>,
  /// The built-in agent's model sources (providers.json + their keys)
  pub providers: Arc<crate::providers::ProviderStore>,
  /// Migrate `secrets.json` when `secretsStore` changes (`file` / `keyring`); fails before persisting the setting
  pub set_secrets_store: Arc<dyn Fn(String) -> BoxFuture<Result<()>> + Send + Sync>,
}

pub type SettingsListener = Arc<dyn Fn(&SettingsView, Locale) + Send + Sync>;

pub struct SettingsCenter {
  deps: SettingsDeps,
  /// Each listener with the window wire whose view it hears (None: the current window's)
  listeners: parking_lot::Mutex<Vec<(u64, Option<u64>, SettingsListener)>>,
  seq: std::sync::atomic::AtomicU64,
}

impl SettingsCenter {
  pub fn agent_config_path(&self) -> &std::path::Path {
    &self.deps.agent_config_path
  }

  pub fn new(deps: SettingsDeps) -> Self {
    SettingsCenter { deps, listeners: Default::default(), seq: Default::default() }
  }

  fn read_on(&self, wire: Option<u64>, key: &str) -> Value {
    sanitize_setting(key, &(self.deps.read)(wire, key).unwrap_or(Value::Null))
  }

  pub fn view(&self) -> SettingsView {
    self.view_for(None)
  }

  /// The view one window's pages get: shared keys are everyone's, shell keys (`SHELL_SETTING_KEYS`) its own
  pub fn view_for(&self, wire: Option<u64>) -> SettingsView {
    let read = |k: &str| self.read_on(wire, k);
    let str_of = |k: &str| read(k).as_str().unwrap_or("").to_owned();
    let list = |k: &str| serde_json::from_value(read(k)).unwrap_or_default();
    let (subagents, subagent_groups, unavailable_subagents) = self.deps.roster.view();
    SettingsView {
      language: Language::parse(&str_of("language")).unwrap_or(Language::Auto),
      locale: self.locale_for(wire),
      default_agent: str_of("defaultAgent"),
      agent_order: list("agentOrder"),
      disabled_agents: list("disabledAgents"),
      session_scope: str_of("sessionScope"),
      session_list_position: str_of("sessionListPosition"),
      auto_title: read("autoTitle").as_bool().unwrap_or(false),
      auto_compact: read("autoCompact").as_bool().unwrap_or(true),
      compact_at_tokens: read("compactAtTokens").as_i64().unwrap_or(300_000),
      hidden_options: serde_json::from_value(read("hiddenOptions")).unwrap_or_default(),
      account_switch: str_of("accountSwitch"),
      theme: str_of("theme"),
      ui_font_size: read("uiFontSize").as_i64().unwrap_or(13),
      code_font_size: read("codeFontSize").as_i64().unwrap_or(12),
      diff_markers: str_of("diffMarkers"),
      image_rendering: str_of("imageRendering"),
      font_smoothing: read("fontSmoothing").as_bool().unwrap_or(false),
      share_editor_selection: read("shareEditorSelection").as_bool().unwrap_or(true),
      steer_queued: read("steerQueued").as_bool().unwrap_or(false),
      side_handoff_mode: str_of("sideHandoffMode"),
      notify_sound: read("notifySound").as_bool().unwrap_or(true),
      notify_system: read("notifySystem").as_bool().unwrap_or(false),
      plan_auto_approve: list("planAutoApprove"),
      antigravity_fork_cache: read("antigravityForkCache").as_bool().unwrap_or(false),
      ssh_local_agents: serde_json::from_value(read("sshLocalAgents")).unwrap_or_default(),
      subagents,
      subagent_groups,
      unavailable_subagents,
      agent_cpu_cap: read("agentCpuCap").as_i64().unwrap_or(acpira_shared::settings::AGENT_CPU_CAP.2),
      agent_priority: str_of("agentPriority"),
      proxy: str_of("proxy"),
      secrets_store: str_of("secretsStore"),
      open_files_with: str_of("openFilesWith"),
      desktop_layout: str_of("desktopLayout"),
      panel_scope: str_of("panelScope"),
      panel_files: read("panelFiles").as_bool().unwrap_or(true),
      panel_terminal: read("panelTerminal").as_bool().unwrap_or(true),
      panel_browser: read("panelBrowser").as_bool().unwrap_or(true),
      voice_input: read("voiceInput").as_bool().unwrap_or(true),
      voice_engine: str_of("voiceEngine"),
      voice_device: str_of("voiceDevice"),
      voice_language: str_of("voiceLanguage"),
      voice_words: list("voiceWords"),
      voice_auto_words: read("voiceAutoWords").as_bool().unwrap_or(true),
      voice_pack: (self.deps.voice_pack)(),
      keybindings: serde_json::from_value(read("keybindings")).unwrap_or_default(),
    }
  }

  pub fn locale(&self) -> Locale {
    self.locale_for(None)
  }

  /// The locale of one window's pages: the shared language setting over that window's IDE language
  pub fn locale_for(&self, wire: Option<u64>) -> Locale {
    let lang = Language::parse(self.read_on(wire, "language").as_str().unwrap_or("auto"));
    resolve_locale(lang, &(self.deps.host_language)(wire))
  }

  /// Write, then push; the value is checked like a hand edit of the settings file
  pub async fn set(&self, key: &str, value: &Value) -> Result<()> {
    if key == "subagents" {
      self.deps.roster.save(value).await?;
    } else if key == "secretsStore" {
      let sanitized = sanitize_setting(key, value);
      let mode = sanitized.as_str().unwrap_or(acpira_shared::settings::DEFAULT_SECRETS_STORE).to_owned();
      let previous = self.view().secrets_store;
      if let Err(e) = (self.deps.set_secrets_store)(mode).await {
        // Re-emit the unchanged setting so the UI picker snaps back cleanly
        self.emit();
        return Err(e);
      }
      if let Err(e) = (self.deps.write)(key.to_owned(), sanitized).await {
        // Roll back the vault file and mode if persisting settings.json failed so file and setting stay consistent
        let _ = (self.deps.set_secrets_store)(previous).await;
        self.emit();
        return Err(e);
      }
    } else {
      (self.deps.write)(key.to_owned(), sanitize_setting(key, value)).await?;
    }
    self.emit();
    Ok(())
  }

  /// An appearance axis from the page: only values the axis declares are written
  pub async fn set_appearance(&self, axis: &str, value: &str) -> Result<()> {
    let Some((_, opts)) = AXES.iter().find(|(k, _)| *k == axis) else { return Ok(()) };
    if !opts.contains(&value) {
      return Ok(());
    }
    (self.deps.write)(format!("appearance.{axis}"), Value::from(value)).await
  }

  /// Save or clear a custom executable path for `agent` in agents.json and rebuild the registry immediately
  pub async fn set_agent_binary(&self, agent: &str, path: Option<&str>) -> Result<()> {
    (self.deps.set_agent_command)(agent.to_owned(), path.map(str::to_owned)).await
  }

  /// Scan one agent's extension points fresh; `cwd` is the project whose files count (the view's)
  pub async fn inventory(&self, agent: &str, cwd: &str) -> AgentInventory {
    let registry = (self.deps.registry)();
    let launcher = registry.resolve_launcher(agent).await;
    let custom_binary = (self.deps.agent_command_override)(agent);
    let cli_version = match (&launcher, registry.try_get(agent)) {
      (Some(l), Some(def)) if l.native_missing().is_none() => version::installed_version(&l.binary, def).await,
      _ => None,
    };
    let (binary, adapter) = match launcher {
      Some(l) => (Some(l.binary), l.adapter),
      None => (None, None),
    };
    let env = ScanEnv::new((self.deps.home)(), cwd.to_owned());
    scan_inventory(
      ScanInput {
        agent: agent.to_owned(),
        ext: agent_ext(registry.protocol_id(agent)),
        binary,
        custom_binary,
        cli_version,
        runtime: (self.deps.runtime_info)(agent),
        adapter,
        health: (self.deps.health)(agent),
      },
      &env,
    )
    .await
  }

  /// Built-in agents whose CLI resolves on this machine: only they get links or show up on the Shared tab
  /// Agents turned off in the settings (`disabledAgents`): the Shared tab leaves them out and takes their links back
  fn disabled_agents(&self) -> Vec<String> {
    serde_json::from_value(self.read_on(None, "disabledAgents")).unwrap_or_default()
  }

  async fn installed_agents(&self) -> Vec<String> {
    let registry = (self.deps.registry)();
    let off = self.disabled_agents();
    let mut out = vec![];
    for a in AGENTS {
      if !off.iter().any(|o| o == a) && registry.resolve_binary(a).await.is_some() {
        out.push(a.to_owned());
      }
    }
    out
  }

  fn places(&self, cwd: &str) -> Places {
    Places::new(&(self.deps.home)(), cwd)
  }

  /// The Shared tab for the project `cwd` (keeping links up to date first when "link all" is on)
  pub async fn shared_view(&self, cwd: &str) -> SharedView {
    let runtime_info = self.deps.runtime_info.clone();
    let caps = Arc::new(move |a: &str| runtime_info(a).and_then(|r| r.mcp));
    self.deps.shared.retire(&self.disabled_agents()).await;
    self.deps.shared.view(self.places(cwd), self.installed_agents().await, caps).await
  }

  pub async fn shared_action(&self, action: SharedAction, cwd: &str) -> Result<Outcome> {
    let agents = self.installed_agents().await;
    self.deps.shared.apply(action, &self.places(cwd), &agents).await
  }

  /// Startup and window focus: new shared skills get their links without opening the page
  pub async fn shared_maintain(&self, cwd: &str) -> Result<()> {
    self.deps.shared.retire(&self.disabled_agents()).await;
    let agents = self.installed_agents().await;
    self.deps.shared.maintain(&self.places(cwd), &agents).await
  }

  pub async fn providers_view(&self) -> ProvidersView {
    self.deps.providers.view().await
  }

  /// The sources that carry a logo of their own, for every page's model marks (`HostMsg::ProviderMarks`): the user's
  /// `providers.json` and then `plugin_sources`, merged the way the built-in agent merges them (a plugin's source
  /// whose id the user's file already holds is not used, mark or not). A switched-off source draws no mark
  pub async fn provider_marks(&self, plugin_sources: Vec<acpira_shared::providers::Provider>) -> Vec<acpira_shared::providers::ProviderMark> {
    let own: Vec<_> = self.providers_view().await.providers.into_iter().map(|pv| pv.provider).collect();
    let plugins: Vec<_> = plugin_sources.into_iter().filter(|p| !own.iter().any(|o| o.id == p.id)).collect();
    own
      .into_iter()
      .chain(plugins)
      .filter(|p| p.enabled)
      .filter_map(|p| p.mark.map(|mark| acpira_shared::providers::ProviderMark { id: p.id, mark }))
      .collect()
  }

  pub async fn provider_action(&self, action: ProviderAction) -> Result<()> {
    let sources_changed = matches!(action, ProviderAction::Save { .. } | ProviderAction::Delete { .. });
    let result = self.deps.providers.apply(action).await;
    // A provider can have been written even if saving its key failed. Refresh @ menus in every connected view.
    if sources_changed {
      self.emit();
    }
    result
  }

  pub async fn provider_probe(&self, probe: acpira_shared::providers::ProviderProbe) -> acpira_shared::providers::ProbeOutcome {
    self.deps.providers.probe(probe).await
  }

  /// `wire`: the window whose view the listener hears (None: the current window's)
  pub fn subscribe(&self, wire: Option<u64>, f: SettingsListener) -> u64 {
    let id = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    self.listeners.lock().push((id, wire, f));
    id
  }

  pub fn unsubscribe(&self, id: u64) {
    self.listeners.lock().retain(|(i, _, _)| *i != id);
  }

  /// Re-read everything and push, each listener its own window's view
  pub fn emit(&self) {
    self.emit_where(|_| true);
  }

  /// Push to the listeners of one window only: its own shell settings or language changed while another was active
  pub fn emit_wire(&self, wire: u64) {
    self.emit_where(|w| w == Some(wire));
  }

  fn emit_where(&self, pick: impl Fn(Option<u64>) -> bool) {
    let ls: Vec<(Option<u64>, SettingsListener)> =
      self.listeners.lock().iter().filter(|(_, w, _)| pick(*w)).map(|(_, w, f)| (*w, f.clone())).collect();
    // One view per window, however many pages it has
    let mut views: std::collections::HashMap<Option<u64>, (SettingsView, Locale)> = Default::default();
    for (wire, f) in ls {
      let (view, locale) = views.entry(wire).or_insert_with(|| (self.view_for(wire), self.locale_for(wire)));
      f(view, *locale);
    }
  }
}
