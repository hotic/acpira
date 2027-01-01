//! The one composition root: registry, vault, account layer, session manager and
//! settings center built from a platform, reacting to its settings / focus events. Views attach as BridgeCores

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use serde_json::Value;

use acpira_shared::agent_order::AgentPrefs;
use acpira_shared::appearance::{Appearance, appearance_from_settings};
use acpira_shared::protocol::WebviewHost;
use acpira_shared::settings::{SETTING_KEYS, id_list, sanitize_setting, ssh_local_agents};
use acpira_shared::sidecar::InitialView;

use crate::accounts::account_manager::AccountManager;
use crate::accounts::account_store::{AccountStore, FileVault};
use crate::accounts::antigravity::AntigravityAccountProvider;
use crate::accounts::claude::ClaudeAccountProvider;
use crate::accounts::codex::CodexAccountProvider;
use crate::accounts::devin::{BinaryFn, DevinAccountProvider};
use crate::accounts::droid::DroidAccountProvider;
use crate::accounts::local::LocalAccounts;
use crate::accounts::switch::SwitchStrategy;
use crate::acp::agents::registry::{AgentRegistry, SELF_AGENT_ID};
use crate::acp::session::CompactionPolicy;
use crate::bridge_core::{BridgeCore, Post};
use crate::i18n::{set_host_locale, set_wire_locale, tp};
use acpira_shared::devices::{PushKind, PushNote};
use crate::session_manager::{Attention, AttentionKind, ManagerDeps, SessionManager, ViewerShell};
use crate::settings::{SettingsCenter, SettingsDeps};
use crate::sidecar_platform::{Affects, SidecarPlatform};
use crate::acp::agents::config::AgentConfig;
use crate::store::transcript_store::{LogFn, TranscriptStore};

pub struct HostRuntime {
  pub manager: Arc<SessionManager>,
  pub settings: Arc<SettingsCenter>,
  pub sessions_dir: PathBuf,
  platform: Arc<SidecarPlatform>,
  accounts: Arc<AccountManager>,
  agent_config: Arc<AgentConfig>,
  /// The engine binary and data root the built-in agent is launched with; None when the binary path is unknown
  self_agent: Option<(String, PathBuf)>,
  config_watch: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
  bridges: parking_lot::Mutex<Vec<Arc<BridgeCore>>>,
  /// The pages' terminals (the desktop tool panel's terminal tabs), shared so one survives its page's reload
  terminals: Arc<crate::terminal::TerminalHub>,
  /// SSH hosts and their helper channels (docs/dev/remote.md)
  pub connections: Arc<crate::remote::connections::Connections>,
  /// Copies of this engine's records in host folders, in the hosts' stores (`remote::host_store`)
  host_mirror: Arc<crate::remote::host_store::HostMirror>,
  model_mirror: Arc<crate::remote::host_models::ModelMirror>,
  /// The user's plugins (docs/dev/plugins.md)
  pub plugins: Arc<crate::plugins::host::PluginHost>,
  plugin_api: Arc<crate::session_manager::plugin_api::Api>,
  draining: std::sync::atomic::AtomicBool,
  /// Remote access: the paired-devices gateway (docs/dev/host-architecture.md, Remote access gateway)
  pub remote_access: Arc<crate::devices::RemoteAccess>,
  /// The plugins' agents the registry was last built with (`registry_of`)
  plugin_agents: parking_lot::Mutex<serde_json::Map<String, Value>>,
  /// Shared secret vault (`secrets.json`), updated when `secretsStore` changes
  vault: Arc<FileVault>,
}

impl HostRuntime {
  /// `root`: ACPIRA_HOME / ~/.acpira; `bridge_exe`: this binary, which the built-in agent and the MCP server handed to agents run as
  pub async fn create(platform: Arc<SidecarPlatform>, root: PathBuf, bridge_exe: Option<String>) -> Result<Arc<HostRuntime>> {
    // Shared settings first: everything below reads settings through the platform
    platform.use_shared(Arc::new(crate::store::shared_settings::SharedSettings::open(&root))).await;
    Self::apply_agent_priority(&platform);
    let p = platform.clone();
    let log: LogFn = Arc::new(move |line: &str| p.log(line));
    let vault = Arc::new(FileVault::new(root.join("secrets.json"), log.clone()));
    let initial_vault_mode = platform
      .read_setting("secretsStore")
      .and_then(|v| v.as_str().map(acpira_host_base::vault::SecretsStoreMode::parse))
      .unwrap_or_default();
    vault.set_mode(initial_vault_mode);
    let providers = Arc::new(crate::providers::ProviderStore::new(&root, vault.clone()));
    let account_store = Arc::new(AccountStore::new(root.join("accounts.json"), vault.clone(), log.clone()));
    account_store.load().await?;

    let agent_config = Arc::new(AgentConfig::new(&root));
    if let Err(e) = agent_config.initialize(platform.read_setting("agents")).await {
      platform.log(&format!("{}: {e}", agent_config.path().display()));
      platform.toast("error", &format!("{}: {e}", agent_config.path().display()));
    }
    // Plugins: what state.json enables, loaded before the registry takes their agents and any session lists Acpira's
    // MCP tools
    let plugins = crate::plugins::host::PluginHost::new(
      root.join(crate::plugins::DIR),
      crate::plugins::host::PluginHost::safe_mode_from_env(),
      log.clone(),
    );
    // Resident plugin processes run in the engine only (not in `acpira plugin …`); each engine runs its own, for the
    // sessions it owns
    plugins.runtimes().enable_before_host();
    plugins.start().await;
    let plugin_agents = plugins.agent_entries();
    let self_agent = bridge_exe.clone().map(|exe| (exe, root.clone()));
    let registry = Arc::new(registry_of(&agent_config.snapshot(), self_agent.as_ref(), &plugin_agents));

    // The manager is created below; the providers resolve their binaries through whatever registry is current then
    let mgr_slot: Arc<parking_lot::Mutex<Option<std::sync::Weak<SessionManager>>>> = Default::default();
    let binary_of = |agent: &'static str| -> BinaryFn {
      let (slot, fallback) = (mgr_slot.clone(), registry.clone());
      Arc::new(move || {
        let reg = slot.lock().as_ref().and_then(|w| w.upgrade()).map(|m| m.registry()).unwrap_or_else(|| fallback.clone());
        Box::pin(async move { reg.resolve_binary(agent).await })
      })
    };
    let devin = DevinAccountProvider::new(root.join("scratch"), binary_of("devin"));
    let codex = CodexAccountProvider::new(root.join("accounts").join("codex"), binary_of("codex"));
    let claude = ClaudeAccountProvider::new(root.join("accounts").join("claude"), binary_of("claude"));
    let terminal = {
      let p = platform.clone();
      // Login and install terminals take the same network route as the agents; the caller's own variables win
      Arc::new(move |title, command, args, env: Option<std::collections::BTreeMap<String, Option<String>>>| {
        let mut merged = crate::net_proxy::terminal_env();
        merged.extend(env.unwrap_or_default());
        p.run_in_terminal(title, command, args, (!merged.is_empty()).then_some(merged))
      })
    };
    let toast = {
      let p = platform.clone();
      Arc::new(move |level: &str, text: &str| p.toast(level, text))
    };
    // `ssh <alias>` for a host key or a locked key runs in a plain terminal: no proxy variables, ssh has its own config
    let ssh_terminal: crate::accounts::account_manager::RunInTerminal = {
      let p = platform.clone();
      Arc::new(move |title, command, args, env| p.run_in_terminal(title, command, args, env))
    };
    let connections = crate::remote::connections::Connections::new(
      &root,
      std::path::Path::new(&platform.home()),
      log.clone(),
      Some(ssh_terminal),
      Default::default(),
    );
    let remote_access = crate::devices::RemoteAccess::new(
      &root,
      std::path::Path::new(&platform.home()),
      bridge_exe.as_deref().map(PathBuf::from),
      log.clone(),
    );
    let account_providers: Vec<Arc<dyn crate::accounts::provider::AccountProvider>> = vec![
      Arc::new(devin),
      Arc::new(codex),
      Arc::new(claude),
      Arc::new(AntigravityAccountProvider::new(root.join("accounts").join("antigravity"), binary_of("antigravity"))),
      Arc::new(DroidAccountProvider::new(root.join("accounts").join("droid"), binary_of("droid"))),
    ];
    let accounts = AccountManager::new(
      account_store,
      account_providers,
      log.clone(),
      terminal.clone(),
      toast.clone(),
    );
    // Plugins list accounts of their own beside the saved ones (`accounts/set`)
    plugins.runtimes().set_accounts(accounts.clone());
    // Plugins overlay remote-access relays in memory beside `gateway.json` (`relays/set`)
    plugins.runtimes().set_relay_host(remote_access.clone());
    let policy = platform.clone();
    // One strategy for every agent; the setting is read at each switch, so an edit applies to the next exhausted turn
    accounts.set_switch_policy(Arc::new(move |_agent: &str| {
      SwitchStrategy::parse(policy.read_setting("accountSwitch").as_ref().and_then(Value::as_str))
    }));
    // Isolated login terminals inherit the agent's `agents.json` env, with provider isolation winning
    let login_env_slot = mgr_slot.clone();
    let login_env_fallback = registry.clone();
    accounts.set_agent_env(Arc::new(move |agent: &str| {
      let reg = login_env_slot
        .lock()
        .as_ref()
        .and_then(|w| w.upgrade())
        .map(|m| m.registry())
        .unwrap_or_else(|| login_env_fallback.clone());
      reg.try_get(agent).and_then(|def| def.env.clone()).unwrap_or_default().into_iter().collect()
    }));

    let sessions_dir = root.join("sessions");
    let save_toast = toast.clone();
    let store = TranscriptStore::new(
      sessions_dir.clone(),
      log.clone(),
      Some(Arc::new(move |_id: &str, error: &str| save_toast("error", &tp("host.saveFailed", &[("error", error)])))),
    );
    // The built-in agent runs with this root as its home: a session deleted for good takes the agent's log along
    store.set_purge_hook(builtin_purge_hook(root.clone(), log.clone()));
    // One session history per host: this engine's records in host folders get a copy in the host's own store
    let host_mirror = crate::remote::host_store::HostMirror::new(connections.clone(), store.clone(), &root, log.clone());
    // The model sources follow the user: a session a host runs reads the host's own providers.json
    let model_mirror = crate::remote::host_models::ModelMirror::new(connections.clone(), providers.clone(), log.clone());
    // Cross-harness subagents: the persona file and the loopback hub `ask_agent` calls come back through
    let roster = Arc::new(crate::relay::roster::Roster::new(&root));
    let hub = match crate::relay::hub::RelayHub::start(roster.clone(), log.clone()).await {
      Ok(h) => {
        // `open_browser` comes back through the same hub and is carried out by the serving shell
        h.set_browser(platform.clone());
        Some(h)
      }
      Err(e) => {
        log(&format!("relay: listener failed, ask_agent and open_browser unavailable: {e}"));
        None
      }
    };
    if let Some(h) = &hub {
      h.set_plugins(Arc::downgrade(&plugins));
      // Computer use: this binary is also the driver (`acpira computer-use`)
      if let Some(exe) = bridge_exe.as_deref().filter(|_| acpira_computer::SUPPORTED) {
        h.set_computer(crate::computer::ComputerHost::new(exe, log.clone()));
      }
    }
    let host_mcp = bridge_exe.as_deref().map(|exe| {
      let m = crate::host_mcp::HostMcp::new(exe);
      match &hub {
        Some(h) => m.with_hub(h.clone()),
        None => m,
      }
    });

    let local_env_slot = mgr_slot.clone();
    let local_accounts = LocalAccounts::new(Arc::new(move |agent: &str| {
      let mut env: HashMap<String, String> = std::env::vars().collect();
      if let Some(m) = local_env_slot.lock().as_ref().and_then(|w| w.upgrade())
        && let Some(def) = m.registry().try_get(agent)
      {
        env.extend(def.env.clone().unwrap_or_default());
      }
      env
    }));

    let r = |p: &Arc<SidecarPlatform>| {
      let p = p.clone();
      move |k: &str| p.read_setting(k)
    };
    let (r1, r2, r3, r4, r5, r6, r7, r8) = (r(&platform), r(&platform), r(&platform), r(&platform), r(&platform), r(&platform), r(&platform), r(&platform));
    let cwd_p = platform.clone();
    let projects_p = platform.clone();
    let mcp_home = platform.clone();
    let plugin_servers: crate::shared_config::PluginServers = {
      let p = plugins.clone();
      Arc::new(move || p.mcp_servers())
    };
    let plugin_hooks: crate::hooks::PluginHooks = {
      let p = plugins.clone();
      Arc::new(move || p.hook_configs())
    };
    let plugin_prompts: crate::hooks::PluginPrompts = {
      let p = plugins.clone();
      Arc::new(move || p.prompt_layers())
    };
    let notify_p = platform.clone();
    let notify_ra = remote_access.clone();
    let live_ra = remote_access.clone();
    let scope_p = platform.clone();
    let manager = SessionManager::new(
      registry,
      ManagerDeps {
        store,
        log: log.clone(),
        cwd: Arc::new(move || cwd_p.cwd()),
        projects: Arc::new(move || projects_p.projects()),
        default_agent: Arc::new(move || r1("defaultAgent").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_else(|| SELF_AGENT_ID.into())),
        agent_prefs: Arc::new(move || AgentPrefs {
          order: id_list(&r2("agentOrder").unwrap_or(Value::Null)),
          disabled: id_list(&r2("disabledAgents").unwrap_or(Value::Null)),
        }),
        run_in_terminal: terminal,
        toast,
        accounts: Some(accounts.clone()),
        local_accounts: Some(local_accounts.clone()),
        compaction: Arc::new(move || CompactionPolicy {
          at_tokens: r3("compactAtTokens").and_then(|v| v.as_f64()).unwrap_or(300_000.0),
          auto: r3("autoCompact").and_then(|v| v.as_bool()).unwrap_or(true),
        }),
        auto_title: Arc::new(move || r8("autoTitle").and_then(|v| v.as_bool()).unwrap_or(false)),
        plan_auto_approve: Arc::new(move || id_list(&r6("planAutoApprove").unwrap_or(Value::Null))),
        ssh_local_agents: Arc::new(move || ssh_local_agents(&r7("sshLocalAgents").unwrap_or(Value::Null))),
        hidden: Arc::new(move || {
          serde_json::from_value(sanitize_setting("hiddenOptions", &r4("hiddenOptions").unwrap_or(Value::Null))).unwrap_or_default()
        }),
        scope: Arc::new(move || session_scope(scope_p.projects(), r5("sessionScope"))),
        lease_root: root.clone(),
        bus: true,
        remote: Some(connections.clone()),
        browser: Some(platform.clone()),
        shared_mcp: Some(crate::shared_config::mcp_provider(Arc::new(move || mcp_home.home()), Some(plugin_servers))),
        plugin_hooks: Some(plugin_hooks),
        plugin_prompts: Some(plugin_prompts),
        plugin_runtime: Some(plugins.runtimes().clone()),
        host_mcp,
        // The paired phones hear of every edge (the gateway skips them while the user is at this computer); this
        // computer's own chime and notification follow their switches, the chime on and the banner off by default
        // (`notifySound` / `notifySystem`) and read at each edge, so a change applies to the next one
        attention: Some(Arc::new(move |a: Attention| {
          let (key, kind) = match a.kind {
            AttentionKind::Waiting => ("host.attention.waiting", PushKind::Waiting),
            AttentionKind::Done => ("host.attention.done", PushKind::Done),
            AttentionKind::Error => ("host.attention.error", PushKind::Error),
          };
          let said = tp(key, &[("agent", &a.agent)]);
          notify_ra.notify(PushNote { session_id: a.session_id.clone(), kind, title: a.title.clone(), subtitle: said.clone(), body: a.detail });
          let on = |k: &str, default: bool| notify_p.read_setting(k).and_then(|v| v.as_bool()).unwrap_or(default);
          let (sound, system) = (on("notifySound", true), on("notifySystem", false));
          // The desktop app also keeps a quiet icon badge when both optional alerts are off; other shells ignore it.
          notify_p.attention(&a.session_id, &a.title, &said, sound, system);
        })),
        live: Some(Arc::new(move |note| live_ra.live(note))),
      },
    );
    *mgr_slot.lock() = Some(Arc::downgrade(&manager));
    // A settings save reaches the built-in agent's open sessions at once
    let saved = Arc::downgrade(&manager);
    providers.on_change(Arc::new(move || {
      if let Some(m) = saved.upgrade() {
        m.builtin_settings_saved();
      }
    }));
    // What a plugin's process may ask: sessions, page actions, toasts and one-off model calls (`session_manager/plugin_api.rs`)
    let toast_p = platform.clone();
    let plugin_toast: crate::plugins::host::ToastFn = Arc::new(move |level: &str, text: &str| toast_p.toast(level, text));
    plugins.set_toast(plugin_toast.clone());
    let plugin_api = crate::session_manager::plugin_api::Api::new(&manager, plugin_toast, root.clone());
    plugins.runtimes().enable(Some(plugin_api.clone().handler()));
    // A commit here tells the other engines at once; theirs reach this one the same way (the poll below otherwise)
    let bus = Arc::downgrade(&manager);
    plugins.set_touch(Arc::new(move || {
      if let Some(m) = bus.upgrade() {
        m.touch_others("plugins");
      }
    }));
    let reload = Arc::downgrade(&plugins);
    manager.on_bus_touch(
      "plugins",
      Arc::new(move || {
        if let Some(p) = reload.upgrade() {
          p.reload();
        }
      }),
    );
    // `search_sessions` / `read_session` read through the manager; weak like the slot above, since its sessions hold grants
    if let Some(h) = &hub {
      let library: std::sync::Weak<dyn crate::session_library::SessionLibrary> = Arc::downgrade(&manager) as _;
      h.set_library(library);
    }

    let (m1, m2, m3, m4) = (manager.clone(), manager.clone(), manager.clone(), manager.clone());
    let (pr, pw, ph, phome) = (platform.clone(), platform.clone(), platform.clone(), platform.clone());
    let (ac_read, ac_write) = (agent_config.clone(), agent_config.clone());
    let (sa_write, pl_write) = (self_agent.clone(), plugins.clone());
    let settings = Arc::new(SettingsCenter::new(SettingsDeps {
      read: Arc::new(move |wire, k| pr.read_setting_of(wire, k)),
      write: Arc::new(move |k, v| {
        let p = pw.clone();
        Box::pin(async move { p.write_setting(&k, v).await })
      }),
      host_language: Arc::new(move |wire| ph.host_language_of(wire)),
      registry: Arc::new(move || m1.registry()),
      runtime_info: Arc::new(move |a| m2.runtime_info(a)),
      health: Arc::new(move |a| m3.agent_health(a)),
      home: Arc::new(move || phome.home()),
      shared: crate::shared_config::SharedConfig::new(root.clone(), log.clone()),
      voice_pack: {
        let packs = acpira_voice::packs::Store::of_home(&root);
        Arc::new(move || packs.any())
      },
      agent_config_path: agent_config.path().to_owned(),
      agent_command_override: Arc::new(move |agent| ac_read.command_override(agent)),
      set_agent_command: Arc::new(move |agent, path| {
        let (ac, mgr, sa, pl) = (ac_write.clone(), m4.clone(), sa_write.clone(), pl_write.clone());
        Box::pin(async move {
          ac.set_command(&agent, path.as_deref()).await?;
          let plugin_agents = pl.agent_entries();
          mgr.set_registry(Arc::new(registry_of(&ac.snapshot(), sa.as_ref(), &plugin_agents)));
          Ok(())
        })
      }),
      roster,
      providers,
      set_secrets_store: {
        let v = vault.clone();
        Arc::new(move |mode| {
          let v = v.clone();
          Box::pin(async move { v.migrate_mode(acpira_host_base::vault::SecretsStoreMode::parse(&mode)).await })
        })
      },
    }));

    let runtime = Arc::new(HostRuntime {
      manager,
      settings,
      sessions_dir,
      platform: platform.clone(),
      accounts,
      agent_config,
      self_agent,
      plugin_agents: parking_lot::Mutex::new(plugin_agents),
      vault,
      config_watch: Default::default(),
      bridges: Default::default(),
      terminals: crate::terminal::TerminalHub::new(),
      connections,
      host_mirror,
      model_mirror,
      plugin_api,
      draining: Default::default(),
      plugins,
      remote_access,
    });
    runtime.terminals.set_remote(runtime.connections.clone());
    let weak = Arc::downgrade(&runtime.manager);
    runtime.host_mirror.set_gone_hook(Arc::new(move |alias: &str, id: Option<&str>| {
      if let Some(m) = weak.upgrade() {
        m.host_copy_gone(alias, id);
      }
    }));
    let weak = Arc::downgrade(&runtime.manager);
    runtime.host_mirror.set_retire_hook(Arc::new(move |id: String, host| {
      weak.upgrade().map(|m| {
        Box::pin(async move { m.retire_host_copy(&id, &host).await }) as crate::acp::transport::rpc::BoxFuture<Result<()>>
      })
    }));
    let weak = Arc::downgrade(&runtime.manager);
    runtime.host_mirror.set_busy_hook(Arc::new(move |id: &str| weak.upgrade().is_some_and(|m| m.live_session(id).is_some_and(|s| s.in_flight()))));
    let mirror = Arc::downgrade(&runtime.host_mirror);
    runtime.manager.set_reclaim_copy_hook(Arc::new(move |id: &str| {
      if let Some(m) = mirror.upgrade() {
        m.reclaim(id);
      }
    }));
    runtime.manager.set_feed_mirror(Arc::downgrade(&runtime.host_mirror));
    runtime.host_mirror.start();
    runtime.model_mirror.start();
    let ra = runtime.remote_access.clone();
    tokio::spawn(async move { ra.refresh_installed().await });
    // A host's folders are the `ssh://` entries of the project list
    let weak = Arc::downgrade(&runtime.manager);
    runtime.connections.set_projects(Arc::new(move || weak.upgrade().and_then(|m| m.categories().projects).unwrap_or_default()));
    let weak = Arc::downgrade(&runtime);
    platform.on_settings_changed(Arc::new(move |affects| {
      if let Some(rt) = weak.upgrade() {
        rt.settings_changed(affects);
      }
    }));
    // A background window's own shell settings or language: only its pages get a new view
    let weak = Arc::downgrade(&runtime);
    platform.on_wire_settings_changed(Arc::new(move |wire| {
      if let Some(rt) = weak.upgrade() {
        rt.settings.emit_wire(wire);
      }
    }));
    let weak = Arc::downgrade(&runtime);
    platform.on_window_focus(Arc::new(move || {
      let Some(rt) = weak.upgrade() else { return };
      // Back from a terminal where a host key was confirmed, or from sleep: hosts waiting out a backoff retry now
      rt.connections.kick();
      // Back from a terminal where a CLI was installed, or from another window sharing ~/.acpira
      tokio::spawn(async move {
        let _ = rt.reload_agent_config(false).await;
        rt.manager.reprobe().await;
        rt.manager.refresh_index().await;
        rt.accounts.reload().await;
        rt.accounts.sync_local(None).await;
        rt.maintain_shared().await;
      });
    }));
    tokio::spawn(crate::model_catalog::refresh(root.clone(), log.clone()));
    // Half-written files a killed or failed write left (`<file>.<pid>.tmp`); never user content, so no review needed
    let sweep_log = log.clone();
    let temp_dirs = vec![root.clone(), root.join("sessions")];
    tokio::spawn(async move {
      let removed = crate::store::file_lock::sweep_temp_files(&temp_dirs, crate::store::file_lock::STALE_TEMP_AGE).await;
      if removed > 0 {
        sweep_log(&format!("removed {removed} temp files left by interrupted writes"));
      }
    });
    runtime.manager.init().await;
    // Files may be edited from any IDE or terminal, including on volumes without reliable native watch events.
    // Keep only a weak owner between ticks and stop the task explicitly before session teardown.
    let weak = Arc::downgrade(&runtime);
    let watch_config = async move {
      let mut last_error = None;
      let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
      tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
      loop {
        tick.tick().await;
        let Some(rt) = weak.upgrade() else { break };
        // Another engine (another window, the desktop app) or a hand edit changed the shared settings
        rt.platform.reload_shared();
        match rt.reload_agent_config(true).await {
          Ok(()) => last_error = None,
          Err(e) => {
            let error = format!("{}: {e}", rt.agent_config.path().display());
            if last_error.as_ref() != Some(&error) {
              rt.platform.log(&error);
              rt.platform.toast("error", &error);
              last_error = Some(error);
            }
          }
        }
      }
    };
    // Quota requests after a CLI sign-in may take seconds; keep watching settings while they run. Both watches
    // end on drain/dispose or when the config watch loses its runtime.
    *runtime.config_watch.lock() = Some(tokio::spawn(async move {
      tokio::select! { _ = watch_config => {}, _ = local_accounts.watch_logins() => {} }
    }));
    set_host_locale(runtime.settings.locale());
    // Weak: the process-wide hook must not keep a disposed runtime's settings alive
    let settings = Arc::downgrade(&runtime.settings);
    set_wire_locale(Arc::new(move |wire| settings.upgrade().map(|s| s.locale_for(Some(wire)))));
    runtime.apply_cpu_cap();
    crate::net_proxy::set_setting(&runtime.settings.view().proxy);
    crate::acp::agents::agy_endpoint::set_setting(runtime.settings.view().antigravity_fork_cache);
    // Whether npm's global prefix is writable decides the copyable install line of the npm agents (installer.rs)
    let rt = runtime.clone();
    tokio::spawn(async move {
      if crate::acp::agents::installer::probe_npm_prefix(crate::platform::command::Os::current()).await == Some(true) {
        rt.manager.emit_agents();
      }
    });
    let rt = runtime.clone();
    tokio::spawn(async move { rt.maintain_shared().await });
    Ok(runtime)
  }

  /// The `agentCpuCap` setting onto the job every agent process runs in (Windows only; elsewhere the setting is inert)
  fn apply_cpu_cap(&self) {
    #[cfg(windows)]
    crate::platform::windows_process::set_cpu_cap(self.settings.view().agent_cpu_cap as u32);
  }

  /// Apply before resident plugins start as well as when the setting changes.
  fn apply_agent_priority(platform: &SidecarPlatform) {
    use crate::platform::agent_process::{AgentPriority, set_agent_priority};
    let setting = platform.read_setting("agentPriority");
    set_agent_priority(AgentPriority::from_setting(setting.as_ref().and_then(Value::as_str).unwrap_or_default()));
  }

  async fn reload_agent_config(&self, polling: bool) -> Result<()> {
    // Plugin changes also reach their listeners while agents.json is missing or being edited.
    self.plugins.reload();
    let changed = if polling { self.agent_config.poll().await? } else { self.agent_config.reload().await? };
    // The plugins' agents follow the same path: a plugin enabled or switched off rebuilds the registry
    let plugin_agents = self.plugins.loaded_agent_entries();
    let plugins_changed = *self.plugin_agents.lock() != plugin_agents;
    if changed || plugins_changed {
      self.manager.set_registry(Arc::new(registry_of(&self.agent_config.snapshot(), self.self_agent.as_ref(), &plugin_agents)));
      *self.plugin_agents.lock() = plugin_agents;
    }
    Ok(())
  }

  /// Claude's project skill links, and user-level links once the link panel turned `auto` on (see `shared_config`)
  async fn maintain_shared(&self) {
    // A folder on an SSH host gets no links written here: only the user's own
    let cwd = self.manager.folder_for(None, None).filter(|f| !crate::workspace::is_remote(f)).unwrap_or_else(|| self.platform.home());
    if let Err(e) = self.settings.shared_maintain(&cwd).await {
      self.platform.log(&format!("shared config: {e:#}"));
    }
  }

  /// Whether some agent's credential store or Acpira's encrypted vault is locked for this engine right now, checked afresh
  pub async fn credentials_locked(&self) -> bool {
    self.accounts.check_locks(None).await;
    self.accounts.any_credentials_locked() || self.vault.is_locked().await
  }

  pub fn appearance(&self) -> Appearance {
    appearance_from_settings(|k| self.platform.read_setting(&format!("appearance.{k}")))
  }

  /// `wire`: the shell connection the view belongs to, whose own facts (workspace, project mode, session scope) it reads;
  /// None: the engine-wide ones
  pub fn attach_view(
    self: &Arc<Self>,
    host: WebviewHost,
    initial: Option<InitialView>,
    blob_base: Option<String>,
    post: Post,
    wire: Option<u64>,
  ) -> Arc<BridgeCore> {
    let rt = Arc::downgrade(self);
    let appearance = Arc::new(move || rt.upgrade().map(|r| r.appearance()).unwrap_or_default());
    let core = BridgeCore::new(
      self.manager.clone(),
      self.settings.clone(),
      self.platform.clone(),
      appearance,
      post,
      host,
      blob_base,
      initial,
      wire,
      wire.map(|w| self.viewer_shell(w)),
      self.terminals.clone(),
      self.connections.clone(),
      self.plugins.clone(),
      self.remote_access.clone(),
    );
    self.bridges.lock().push(core.clone());
    core
  }

  /// One window's facts as its viewers read them, live: a later envChanged / settingsChanged from it applies
  fn viewer_shell(&self, wire: u64) -> ViewerShell {
    let (p1, p2, p3) = (self.platform.clone(), self.platform.clone(), self.platform.clone());
    ViewerShell {
      cwd: Arc::new(move || p1.cwd_of(Some(wire))),
      projects: Arc::new(move || p2.projects_of(Some(wire))),
      scope: Arc::new(move || session_scope(p3.projects_of(Some(wire)), p3.read_setting_of(Some(wire), "sessionScope"))),
    }
  }

  pub fn detach_view(&self, core: &Arc<BridgeCore>) {
    let mut bridges = self.bridges.lock();
    if let Some(i) = bridges.iter().position(|b| Arc::ptr_eq(b, core)) {
      bridges.remove(i);
      drop(bridges);
      core.dispose();
    }
  }

  fn settings_changed(self: &Arc<Self>, affects: Affects) {
    if affects(Some("appearance")) {
      for b in self.bridges.lock().clone() {
        b.push_appearance();
      }
    }
    // Agent definitions belong to agents.json. IDE settings changes must never replace this registry.
    if affects(Some("hiddenOptions")) {
      self.manager.emit_hidden();
    }
    if affects(Some("agentOrder")) || affects(Some("disabledAgents")) {
      self.manager.emit_agents();
    }
    if affects(Some("agentCpuCap")) {
      self.apply_cpu_cap();
    }
    if affects(Some("agentPriority")) {
      // Warm processes keep the priority class they were spawned with; drop them so the next session gets the new one
      Self::apply_agent_priority(&self.platform);
      self.manager.invalidate_warm_pool();
    }
    if affects(Some("proxy")) {
      // Agents started from now on take the new route; running ones keep the environment they were spawned with
      crate::net_proxy::set_setting(&self.settings.view().proxy);
      self.manager.invalidate_warm_pool();
    }
    if affects(Some("secretsStore")) {
      self.vault.set_mode(acpira_host_base::vault::SecretsStoreMode::parse(&self.settings.view().secrets_store));
    }
    if affects(Some("antigravityForkCache")) {
      // Running sessions keep the endpoint they were spawned with; drop warm processes so new sessions follow the switch.
      crate::acp::agents::agy_endpoint::set_setting(self.settings.view().antigravity_fork_cache);
      self.manager.invalidate_warm_pool();
    }
    if affects(Some("disabledAgents")) {
      // A turned-off agent's links go away, a turned-on one's come back
      let rt = self.clone();
      tokio::spawn(async move { rt.maintain_shared().await });
    }
    // Checked per key: one event may carry an appearance axis and a language change together
    if SETTING_KEYS.iter().any(|k| affects(Some(k))) {
      self.settings.emit();
      set_host_locale(self.settings.locale());
    }
  }

  pub(crate) fn begin_drain(&self) {
    if self.draining.swap(true, std::sync::atomic::Ordering::AcqRel) {
      return;
    }
    self.plugins.begin_drain();
    self.plugin_api.begin_drain();
    self.connections.begin_drain();
    self.manager.begin_drain();
    if let Some(task) = self.config_watch.lock().take() {
      task.abort();
    }
  }

  pub(crate) fn drain_tick(&self) {
    // Static contributions can still be revoked after the ordinary config poll stops.
    self.plugins.reload();
    if let Some(keep) = self.manager.drain_remote_aliases() {
      self.connections.retire_idle(&keep);
    }
  }

  pub(crate) fn in_flight(&self) -> bool {
    self.manager.in_flight() || !self.connections.foreground_aliases().is_empty()
  }

  pub async fn dispose(&self) {
    if let Some(task) = self.config_watch.lock().take() {
      task.abort();
    }
    let bridges: Vec<_> = self.bridges.lock().drain(..).collect();
    for b in bridges {
      b.dispose();
    }
    self.terminals.dispose();
    self.host_mirror.stop();
    self.model_mirror.stop();
    self.remote_access.dispose();
    self.manager.dispose().await;
    self.connections.dispose();
    self.plugins.runtimes().stop_all().await;
  }
}

/// The registry for an agents.json snapshot plus the plugins' agents (an agents.json entry of the same id wins), with
/// the built-in agent first when the engine binary is known
fn registry_of(custom: &Value, self_agent: Option<&(String, PathBuf)>, plugin_agents: &serde_json::Map<String, Value>) -> AgentRegistry {
  let mut native_plugins = Vec::new();
  let merged = if plugin_agents.is_empty() {
    custom.clone()
  } else {
    let mut all = serde_json::Map::new();
    for (id, entry) in plugin_agents {
      match entry.get(crate::plugins::host::PROFILE_KEY).and_then(Value::as_str) {
        // A specialised agent is this binary's own loop with the plugin's profile; without the binary there is none
        Some(dir) => {
          let Some((exe, root)) = self_agent else { continue };
          if custom.get(id).is_none() {
            native_plugins.push(id.clone());
          }
          all.insert(id.clone(), serde_json::json!({
            "name": entry.get("name").cloned().unwrap_or_else(|| serde_json::json!(id)),
            "command": exe,
            "args": ["agent", "--home", root.to_string_lossy(), "--profile", dir],
            "subagents": false,
            "terminalAuth": false,
          }));
        }
        None => {
          all.insert(id.clone(), entry.clone());
        }
      }
    }
    for (id, v) in custom.as_object().into_iter().flatten() {
      all.insert(id.clone(), v.clone());
    }
    Value::Object(all)
  };
  let mut registry = AgentRegistry::new(&merged);
  for id in native_plugins {
    registry.set_local_run(&id, crate::acp::local_run::LocalRun::Native);
  }
  match self_agent {
    Some((exe, root)) => registry.with_self_agent(exe, root),
    None => registry,
  }
}


/// `ManagerDeps.scope` from a shell's facts: a project shell has no workspace to scope to
fn session_scope(projects: bool, setting: Option<Value>) -> String {
  match setting.as_ref().and_then(Value::as_str) {
    _ if projects => "all".into(),
    Some("all") => "all".into(),
    _ => "workspace".into(),
  }
}
pub use crate::acp::agents::builtin_purge_hook;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_plugin_agent_joins_the_registry_and_agents_json_wins_its_id() {
    let plugins = serde_json::json!({ "pal": { "command": "/p/run.sh", "name": "Pal" }, "mate": { "command": "/p/mate" } });
    let plugins = plugins.as_object().cloned().unwrap_or_default();
    let custom = serde_json::json!({ "pal": { "command": "/mine/pal", "name": "My Pal" } });
    let r = registry_of(&custom, None, &plugins);
    assert_eq!(r.try_get("pal").map(|d| d.command.as_str()), Some("/mine/pal"));
    assert_eq!(r.try_get("mate").map(|d| d.command.as_str()), Some("/p/mate"));
    assert!(registry_of(&custom, None, &serde_json::Map::new()).try_get("mate").is_none());
  }

  #[test]
  fn a_specialised_agent_is_the_engine_s_own_loop_with_its_profile_and_needs_the_engine_binary() {
    let plugins = serde_json::json!({ "ledger": { "name": "Ledger", crate::plugins::host::PROFILE_KEY: "/v/ledger/abc" } });
    let plugins = plugins.as_object().cloned().unwrap_or_default();
    let engine = ("/x/acpira".to_owned(), PathBuf::from("/data"));
    let r = registry_of(&serde_json::json!({}), Some(&engine), &plugins);
    let d = r.try_get("ledger").expect("the profile agent");
    assert_eq!((d.name.as_str(), d.command.as_str()), ("Ledger", "/x/acpira"));
    assert_eq!(d.args, ["agent", "--home", "/data", "--profile", "/v/ledger/abc"]);
    assert_eq!(d.local_run, Some(crate::acp::local_run::LocalRun::Native));
    assert!(!d.subagents && !d.terminal_auth);
    assert!(registry_of(&serde_json::json!({}), None, &plugins).try_get("ledger").is_none());
  }

  #[tokio::test]
  async fn builtin_purge_hook_removes_agent_log_and_scratch_only_with_last_record() {
    let root = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let s = TranscriptStore::new(root.path().join("sessions"), Arc::new(|_| {}), None);
    s.set_purge_hook(builtin_purge_hook(root.path().to_path_buf(), Arc::new(|_| {})));

    let acp = "abcdef12-0000-0000-0000-000000000001";
    let [file, dir] = acpira_agent::acp::session_paths(root.path(), acp);
    std::fs::create_dir_all(dir.join("outputs")).unwrap();
    std::fs::write(dir.join("plan.md"), b"plan").unwrap();
    std::fs::write(&file, format!("{}\n", serde_json::json!({ "type": "session", "id": acp, "cwd": project.path() }))).unwrap();
    let folder = project.path().join(".acpira/tmp/abcdef12");
    acpira_agent::scratch::Scratch::new(Some(folder.clone()), acp, root.path()).ensure().unwrap();

    let mk = |id: &str| {
      let mut r: crate::store::record::SessionRecord = serde_json::from_value(serde_json::json!({
        "id": id, "agent": acpira_shared::host_tools::SELF_AGENT_ID, "cwd": "/w", "title": id,
        "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
        "turns": [], "controls": { "modes": [], "options": [] }, "commands": []
      }))
      .unwrap();
      r.acp_session_id = Some(acp.into());
      Arc::new(r)
    };
    s.flush(mk("a")).await.unwrap();
    s.flush(mk("b")).await.unwrap();
    s.load_index().await.unwrap();
    s.trash("a").await.unwrap();
    s.load_index().await.unwrap();
    s.remove("a").await;
    assert!(file.exists() && dir.exists() && folder.exists(), "b still drives the session");

    s.trash("b").await.unwrap();
    s.load_index().await.unwrap();
    s.remove("b").await;
    assert!(!file.exists() && !dir.exists());
    assert!(!project.path().join(".acpira").exists(), "no empty shell is left in the project");
  }
}
