//! Agent definitions and executable discovery

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, anyhow};
use serde::Deserialize;
use serde_json::Value;

use acpira_shared::inventory::AdapterInfo;
use acpira_shared::providers::mark_paths;
use acpira_shared::transcript::{AgentId, AgentInfo, AgentInstall, SessionOption, StrMap};

use crate::acp::agents::launch::{Env, ProcessEnv, resolve_executable};
use crate::platform::command::Os;
use crate::i18n::tp;
use crate::store::data_dir::home_dir;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct InstallDef {
  pub posix: Option<String>,
  pub windows: Option<String>,
  /// Command used to update an already-installed CLI when re-running the bootstrap installer is a no-op or unsafe
  pub update_posix: Option<String>,
  pub update_windows: Option<String>,
  pub docs: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdapterEngine {
  pub package: String,
  pub name: String,
  pub override_env: String,
  /// Where the engine keeps its per-platform native binary, when it ships one as an npm optional dependency
  pub native: Option<NativeLayout>,
}

/// Per-platform native binaries delivered as npm optional dependencies: an install run with `omit=optional` in its npm
/// config, or one whose optional download failed quietly (a proxy), leaves the engine without it and the agent fails
/// its first session with "Internal error"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeLayout {
  /// `@anthropic-ai/claude-agent-sdk-<platform>-<arch>[-musl]/claude[.exe]`, resolved from the SDK (claude-agent-acp 0.83)
  ClaudeSdk,
  /// `@openai/codex-<platform>-<arch>/vendor/<triple>/bin/codex[.exe]`, else the engine's own `vendor/` (codex 0.155 `bin/codex.js`)
  CodexVendor,
  /// DSH loads the native addon when booting a profile, after the CLI's version check.
  DshAddon,
  /// The npm postinstall replaces a text stub with the platform package's executable.
  OpenCode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdapterDef {
  pub package: String,
  pub engine: Option<AdapterEngine>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoginDef {
  pub command: String,
  pub args: Vec<String>,
}

/// How an ACP agent is launched and which protocol quirks the host papers over
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentDef {
  pub id: AgentId,
  pub name: String,
  pub command: String,
  pub args: Vec<String>,
  pub candidates: Vec<String>,
  pub login: Option<LoginDef>,
  pub install: Option<InstallDef>,
  pub adapter: Option<AdapterDef>,
  /// Where a built-in non-npm CLI publishes its latest release version
  pub release: Option<super::cli_latest::ReleaseSource>,
  /// A known CLI's label on `--version`; absent for adapters and arbitrary commands
  pub version_prefix: Option<&'static str>,
  pub env: Option<StrMap>,
  /// Modes the protocol doesn't advertise but the CLI supports; descriptions may be i18n keys
  pub modes: Option<Vec<SessionOption>>,
  /// Permission levels the CLI's modes mix with its working modes, shown as an approval select (`session/access.rs`)
  pub access: Option<Vec<AccessLevel>>,
  pub images_regardless: bool,
  pub requires: Vec<String>,
  pub ignore_modes: bool,
  /// false opts out of the subagent capability advertisement (default on)
  pub subagents: bool,
  /// false opts out of the terminal-auth capability (default on)
  pub terminal_auth: bool,
  /// Who makes the CLI and its mark (SVG path data, 24 x 24), for an agent the page knows neither of
  pub vendor: Option<String>,
  pub mark: Option<Vec<String>>,
  /// How it runs on this machine for a folder on an SSH host (`acp::local_run`); None runs it in the host's engine
  pub local_run: Option<crate::acp::local_run::LocalRun>,
}

impl AgentDef {
  pub(super) fn native_layout(&self) -> Option<NativeLayout> {
    // OpenCode is also distributed as a standalone CLI. Keep its vendor update source.
    if self.release == Some(super::cli_latest::ReleaseSource::OpenCode) {
      return Some(NativeLayout::OpenCode);
    }
    self.adapter.as_ref()?.engine.as_ref()?.native
  }

  /// FX's ACP launcher used to be configured under arbitrary ids. Keep the id for storage and settings.
  pub fn protocol_id(&self) -> &str {
    if self.is_fx_launcher() { "fx" } else { &self.id }
  }

  pub(super) fn is_fx_launcher(&self) -> bool {
    self.release == Some(super::cli_latest::ReleaseSource::Fx)
      || (self.args.first().is_some_and(|arg| arg == "acp") && same_launcher("fx", self.command.trim()))
  }
}

/// One permission level of a CLI whose modes mix levels and working modes: the CLI mode it runs on, and whether the host
/// approves every request there because the CLI has no mode of its own for it
#[derive(Debug, Clone, PartialEq)]
pub struct AccessLevel {
  pub id: String,
  pub wire: String,
  pub host: bool,
}

/// Levels in order, as (id, CLI mode, host-approved). Ids are the built-in agent's (`APPROVAL_LEVELS`) plus `auto`, the
/// CLI's own judgement of what is safe
fn access(levels: &[(&str, &str, bool)]) -> Option<Vec<AccessLevel>> {
  Some(levels.iter().map(|(id, wire, host)| AccessLevel { id: s(id), wire: s(wire), host: *host }).collect())
}

fn s(v: &str) -> String {
  v.to_owned()
}

fn list(v: &[&str]) -> Vec<String> {
  v.iter().map(|x| s(x)).collect()
}

fn install(posix: &str, windows: &str, docs: &str) -> Option<InstallDef> {
  Some(InstallDef { posix: Some(s(posix)), windows: Some(s(windows)), docs: Some(s(docs)), ..Default::default() })
}

fn install_with_update(posix: &str, windows: &str, update: &str, docs: &str) -> Option<InstallDef> {
  Some(InstallDef {
    posix: Some(s(posix)),
    windows: Some(s(windows)),
    update_posix: Some(s(update)),
    update_windows: Some(s(update)),
    docs: Some(s(docs)),
  })
}

fn login(command: &str, args: &[&str]) -> Option<LoginDef> {
  Some(LoginDef { command: s(command), args: list(args) })
}

fn base(id: &str, name: &str, command: &str, args: &[&str], candidates: &[&str]) -> AgentDef {
  AgentDef {
    id: s(id),
    name: s(name),
    command: s(command),
    args: list(args),
    candidates: list(candidates),
    subagents: true,
    terminal_auth: true,
    local_run: crate::acp::local_run::builtin(id),
    ..Default::default()
  }
}

fn mode(id: &str, name: &str, description: &str) -> SessionOption {
  SessionOption { id: s(id), name: s(name), description: Some(s(description)), ..Default::default() }
}

/// The built-in agents, verified on real machines (per-version notes in docs/dev/agent-quirks.md). Listed in the order
/// every agent list shows before the user saves one (arrange_agents), after the built-in Acpira agent
pub fn builtin_agents() -> Vec<AgentDef> {
  vec![
    AgentDef {
      requires: list(&["node"]),
      install: install(
        "npm install -g --include=optional @agentclientprotocol/codex-acp@2.7.0",
        "npm install -g --include=optional @agentclientprotocol/codex-acp@2.7.0",
        "https://github.com/agentclientprotocol/codex-acp",
      ),
      login: login("codex-acp", &["cli", "login"]),
      adapter: Some(AdapterDef {
        package: s("@agentclientprotocol/codex-acp"),
        engine: Some(AdapterEngine {
          package: s("@openai/codex"),
          name: s("Codex"),
          override_env: s("CODEX_PATH"),
          native: Some(NativeLayout::CodexVendor),
        }),
      }),
      ..base("codex", "Codex", "codex-acp", &[], &["~/.local/bin/codex-acp", "/opt/homebrew/bin/codex-acp", "/usr/local/bin/codex-acp"])
    },
    AgentDef {
      // ACP is a subcommand of the binary (a codex-rs fork), not a separate adapter. `astracode --version` prints
      // `astracode-cli <semver>` (0.7.2-nolicense on the machine this was added from). No public install line: the
      // binary is placed on PATH by hand. Its exec-server listens for ASTRACODE_EXEC_SERVER_URL, so local run is the
      // generic stand-in, not Codex's Exec path (`local_run::builtin`)
      version_prefix: Some("astracode-cli"),
      ..base(
        "astracode",
        "AstraCode",
        "astracode",
        &["acp"],
        &["~/.local/bin/astracode", "/usr/local/bin/astracode", "/usr/bin/astracode", "/opt/homebrew/bin/astracode"],
      )
    },
    AgentDef {
      requires: list(&["node"]),
      login: login("claude-agent-acp", &["--cli", "auth", "login"]),
      install: install(
        "npm install -g --include=optional @agentclientprotocol/claude-agent-acp@0.108.0",
        "npm install -g --include=optional @agentclientprotocol/claude-agent-acp@0.108.0",
        "https://github.com/agentclientprotocol/claude-agent-acp",
      ),
      access: access(&[("ask", "default", false), ("auto-edit", "acceptEdits", false), ("auto", "auto", false), ("full", "bypassPermissions", false)]),
      adapter: Some(AdapterDef {
        package: s("@agentclientprotocol/claude-agent-acp"),
        engine: Some(AdapterEngine {
          package: s("@anthropic-ai/claude-agent-sdk"),
          name: s("Claude Agent SDK"),
          override_env: s("CLAUDE_CODE_EXECUTABLE"),
          native: Some(NativeLayout::ClaudeSdk),
        }),
      }),
      ..base(
        "claude",
        "Claude Code",
        "claude-agent-acp",
        &[],
        &["~/.local/bin/claude-agent-acp", "/opt/homebrew/bin/claude-agent-acp", "/usr/local/bin/claude-agent-acp"],
      )
    },
    AgentDef {
      login: login("grok", &["login"]),
      release: Some(super::cli_latest::ReleaseSource::Grok),
      version_prefix: Some("grok"),
      install: install(
        "curl -fsSL https://x.ai/cli/install.sh | bash",
        "irm https://x.ai/cli/install.ps1 | iex",
        "https://docs.x.ai/build/overview",
      ),
      // Grok advertises promptCapabilities.image: false yet the model sees inline images
      images_regardless: true,
      // Grok gives no modes in session/new but accepts session/set_mode; yolo is host-side auto-approval
      modes: Some(vec![
        mode("default", "Agent", "mode.grok.default"),
        mode("plan", "Plan", "mode.grok.plan"),
        mode("yolo", "Auto accept", "mode.grok.yolo"),
      ]),
      ..base(
        "grok",
        "Grok Build",
        "grok",
        &["agent", "stdio"],
        &["~/.grok/bin/grok", "~/.local/bin/grok", "/opt/homebrew/bin/grok", "/usr/local/bin/grok"],
      )
    },
    AgentDef {
      login: login("devin", &["auth", "login"]),
      release: Some(super::cli_latest::ReleaseSource::Devin),
      version_prefix: Some("devin"),
      install: install(
        "curl -fsSL https://cli.devin.ai/install.sh | bash",
        // Keep the displayed/copied command identical to the terminal action. Strip full-line comments before joining:
        // PowerShell's line comments would otherwise swallow the rest of the one-line command.
        &include_str!("install-devin.ps1")
          .lines()
          .map(str::trim)
          .filter(|line| !line.is_empty() && !line.starts_with('#'))
          .collect::<Vec<_>>()
          .join(" "),
        "https://docs.devin.ai/cli",
      ),
      // ACP_BACKEND makes the account layer the sole source of credentials
      env: Some([(s("ACP_BACKEND"), s("windsurf"))].into_iter().collect()),
      // ...so a terminal login method must never be offered
      terminal_auth: false,
      ..base(
        "devin",
        "Devin",
        "devin",
        &["acp"],
        &[
          "~/.local/bin/devin",
          "/opt/homebrew/bin/devin",
          "/usr/local/bin/devin",
          "/Applications/Devin.app/Contents/Resources/app/extensions/windsurf/devin/bin/devin",
        ],
      )
    },
    AgentDef {
      // Kimi Code 2.2.0 `kimi login` runs the device-code flow its ACP terminal-auth method names
      login: login("kimi", &["login"]),
      release: Some(super::cli_latest::ReleaseSource::Kimi),
      version_prefix: Some("kimi"),
      install: install(
        "curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash",
        "irm https://code.kimi.com/kimi-code/install.ps1 | iex",
        "https://www.kimi.com/code/docs/en/kimi-code-cli/guides/getting-started.html",
      ),
      ..base(
        "kimi",
        "Kimi Code",
        "kimi",
        &["acp"],
        &["~/.local/bin/kimi", "~/.kimi-code/bin/kimi", "/opt/homebrew/bin/kimi", "/usr/local/bin/kimi"],
      )
    },
    AgentDef {
      login: login("opencode", &["auth", "login"]),
      release: Some(super::cli_latest::ReleaseSource::OpenCode),
      version_prefix: Some("opencode"),
      install: install("curl -fsSL https://opencode.ai/install | bash", "npm install -g --include=optional opencode-ai", "https://opencode.ai/docs/acp/"),
      ..base(
        "opencode",
        "OpenCode",
        "opencode",
        &["acp"],
        &["/opt/homebrew/bin/opencode", "/usr/local/bin/opencode", "~/.opencode/bin/opencode", "~/.local/bin/opencode"],
      )
    },
    AgentDef {
      // No login command: credentials are saved through the Web UI
      login: login("dsh", &["web"]),
      install: install(
        "npm install -g --include=optional @deepseek-ai/dsh",
        "npm install -g --include=optional @deepseek-ai/dsh",
        "https://deepseekdocs.com/en/docs/guides/acp-automation-server",
      ),
      adapter: Some(AdapterDef {
        package: s("@deepseek-ai/dsh"),
        engine: Some(AdapterEngine {
          package: s("node-addon-require-builtin"),
          name: s("node-addon-require-builtin"),
          override_env: String::new(),
          native: Some(NativeLayout::DshAddon),
        }),
      }),
      ..base("dsh", "DSH", "dsh", &["--profile", "acp"], &["~/.local/bin/dsh", "/opt/homebrew/bin/dsh", "/usr/local/bin/dsh"])
    },
    antigravity(),
    AgentDef {
      requires: list(&["pi"]),
      login: login("pi", &[]),
      install: install(
        "npm install -g --ignore-scripts @earendil-works/pi-coding-agent pi-acp",
        "npm install -g --ignore-scripts @earendil-works/pi-coding-agent pi-acp",
        "https://github.com/svkozak/pi-acp",
      ),
      // pi-acp runs the global `pi` the same line installs; its models come from that package, so both are tracked
      adapter: Some(AdapterDef {
        package: s("pi-acp"),
        engine: Some(AdapterEngine {
          package: s("@earendil-works/pi-coding-agent"),
          name: s("Pi"),
          override_env: s("PI_ACP_PI_COMMAND"),
          native: None,
        }),
      }),
      // pi-acp duplicates its thinking levels as modes and as the thought_level option
      ignore_modes: true,
      ..base("pi", "Pi", "pi-acp", &[], &["~/.local/bin/pi-acp", "/opt/homebrew/bin/pi-acp", "/usr/local/bin/pi-acp"])
    },
    AgentDef {
      // No login subcommand: the interactive `droid` signs in on first run (ACP also offers a device-pairing method)
      login: login("droid", &[]),
      release: Some(super::cli_latest::ReleaseSource::Droid),
      version_prefix: Some("droid"),
      install: install(
        "curl -fsSL https://app.factory.ai/cli | sh",
        "irm https://app.factory.ai/cli/windows | iex",
        "https://docs.factory.com/ide-integrations",
      ),
      // `--output-format acp` as Factory's docs give it; the ACP Registry's `acp-daemon` variant lingers after its parent
      // exits (droid 1.6.0). The Factory desktop app bundles its own copy
      access: access(&[("ask", "normal", false), ("auto-edit", "auto-low", false), ("auto", "auto-medium", false), ("full", "auto-high", false)]),
      ..base(
        "droid",
        "Droid",
        "droid",
        &["exec", "--output-format", "acp"],
        &[
          "~/.local/bin/droid",
          "/opt/homebrew/bin/droid",
          "/usr/local/bin/droid",
          "/Applications/Factory.app/Contents/Resources/bin/droid",
        ],
      )
    },
    AgentDef {
      // Provider and model setup; ACP also offers it as a terminal auth method (`hermes acp --setup`)
      login: login("hermes", &["model"]),
      release: Some(super::cli_latest::ReleaseSource::Hermes),
      version_prefix: Some("Hermes Agent"),
      // `install.sh` is a first-time bootstrap; updating an existing install runs `hermes update --yes`
      install: install_with_update(
        "curl -fsSL https://hermes-agent.nousresearch.com/install.sh | bash",
        "iex (irm https://hermes-agent.nousresearch.com/install.ps1)",
        "hermes update --yes",
        "https://hermes-agent.nousresearch.com/docs/user-guide/features/acp",
      ),
      ..base("hermes", "Hermes Agent", "hermes", &["acp"], &["~/.local/bin/hermes", "/opt/homebrew/bin/hermes", "/usr/local/bin/hermes"])
    },
    AgentDef {
      // omp 19.4.4 has its own ACP server (no pi-acp). Its only ACP auth method reuses what `omp login` (or
      // ~/.omp/agent/models.yml) configured. The install script drops a standalone binary; the npm package needs bun
      login: login("omp", &["login"]),
      release: Some(super::cli_latest::ReleaseSource::Omp),
      version_prefix: Some("omp"),
      install: install("curl -fsSL https://omp.sh/install | sh", "irm https://omp.sh/install.ps1 | iex", "https://github.com/can1357/oh-my-pi"),
      ..base("omp", "Oh My Pi", "omp", &["acp"], &["~/.local/bin/omp", "/opt/homebrew/bin/omp", "/usr/local/bin/omp", "~/.bun/bin/omp"])
    },
    AgentDef {
      // fx 0.0.18: `fx acp` refuses `initialize` until a provider is signed in (`fx login`, or AI_GATEWAY_API_KEY) and
      // offers no ACP auth method. setup.sh builds for macOS and Linux only; an installed fx updates itself with `fx upgrade`
      login: login("fx", &["login"]),
      release: Some(super::cli_latest::ReleaseSource::Fx),
      version_prefix: Some("fx"),
      install: Some(InstallDef {
        posix: Some(s("curl -fsSL https://fx.sh/setup.sh | bash")),
        update_posix: Some(s("fx upgrade")),
        docs: Some(s("https://fx.sh/docs/using-fx/acp")),
        ..Default::default()
      }),
      ..base("fx", "FX", "fx", &["acp"], &["~/.local/bin/fx", "/opt/homebrew/bin/fx", "/usr/local/bin/fx"])
    },
  ]
}

/// Google's Antigravity CLI in its ACP mode (`agy acp`, agy 1.5.9), the server the Antigravity docs give for ACP
/// clients. It offers the Claude and GPT models the separate `agy_acp_server` package only gives a client allowlist, and
/// shares the CLI's own login and conversations. Sign-in is its `terminal-login` method (`agy acp --login`)
pub fn antigravity() -> AgentDef {
  AgentDef {
    login: login("agy", &["acp", "--login"]),
    release: Some(super::cli_latest::ReleaseSource::Antigravity),
    version_prefix: Some("agy"),
    // agy 1.5.9 has no full-access mode over ACP (`--dangerously-skip-permissions` is a process flag): full access runs
    // in `accept-edits` with the host approving every command. Not `auto`: that mode never asks, runs commands in agy's
    // own sandbox (a repository's `.git` is read-only, so `git pull` / `commit` fail) and refuses a sandbox bypass itself
    access: access(&[("ask", "default", false), ("auto-edit", "accept-edits", false), ("auto", "auto", false), ("full", "accept-edits", true)]),
    // Both install.sh and install.ps1 exit 0 without upgrading when agy is already present; `agy update` upgrades in place
    install: install_with_update(
      "curl -fsSL https://antigravity.google/cli/install.sh | bash",
      "irm https://antigravity.google/cli/install.ps1 | iex",
      "agy update",
      "https://antigravity.google/docs/ide/extensions/acp",
    ),
    ..base("antigravity", "Antigravity", "agy", &["acp"], &["~/.local/bin/agy", "/opt/homebrew/bin/agy", "/usr/local/bin/agy"])
  }
}

pub use acpira_shared::host_tools::SELF_AGENT_ID;

/// The built-in agent: no install, no login, launched as `<engine> agent --home <root>`
pub fn self_agent(exe: &str, root: &std::path::Path) -> AgentDef {
  AgentDef {
    // The agent has no subagents and no login of its own
    subagents: false,
    terminal_auth: false,
    ..base(SELF_AGENT_ID, "Acpira", exe, &["agent", "--home", &root.to_string_lossy()], &[])
  }
}

/// The error for an agent whose binary cannot be found. When that binary is the engine's own (the built-in agent, a
/// plugin's specialised agent), an IDE replaced the install under this running engine, and the cure is reloading the
/// window onto the new engine, not installing a CLI
pub fn not_found(def: &AgentDef) -> anyhow::Error {
  let own = std::env::current_exe().ok().is_some_and(|exe| is_own_binary(&def.command, &exe.to_string_lossy()));
  if own {
    anyhow!(crate::i18n::t("host.engineReplaced"))
  } else {
    anyhow!(tp("host.notFound", &[("command", &def.command), ("agent", &def.name)]))
  }
}

/// Linux reports a deleted executable as `<path> (deleted)`
pub(super) fn is_own_binary(command: &str, exe: &str) -> bool {
  command == exe || exe.strip_suffix(" (deleted)") == Some(command)
}

/// Custom agents from the machine-local agents.json (id → definition fragment)
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomAgentSetting {
  pub name: Option<String>,
  #[serde(default)]
  pub command: String,
  pub args: Option<Vec<String>>,
  pub login: Option<String>,
  pub install: Option<CustomInstall>,
  pub env: Option<StrMap>,
  pub modes: Option<Vec<SessionOption>>,
  pub prompt: Option<CustomPrompt>,
  pub requires: Option<Vec<String>>,
  pub ignore_modes: Option<bool>,
  pub subagents: Option<bool>,
  pub terminal_auth: Option<bool>,
  pub vendor: Option<String>,
  /// Checked by `mark_paths`; an invalid mark is dropped, the agent kept
  pub mark: Option<Value>,
  /// Whether and how it runs on this machine for a folder on an SSH host (`local_run::from_setting`)
  pub local_run: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CustomInstall {
  pub command: Option<String>,
  pub docs: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomPrompt {
  pub images_regardless: Option<bool>,
}

pub type Listener = Arc<dyn Fn() + Send + Sync>;

/// Keep a broken launcher's path for diagnostics and repair, but never hand it to a process.
#[derive(Clone)]
pub(crate) struct Launcher {
  pub binary: String,
  pub adapter: Option<AdapterInfo>,
}

impl Launcher {
  pub(crate) fn native_missing(&self) -> Option<&str> {
    self.adapter.as_ref()?.engine.as_ref()?.native_missing.as_deref()
  }
}

pub struct AgentRegistry {
  order: Vec<AgentId>,
  defs: HashMap<AgentId, AgentDef>,
  os: Os,
  resolved: parking_lot::Mutex<HashMap<AgentId, Launcher>>,
  missing_cmds: parking_lot::Mutex<HashMap<AgentId, Vec<String>>>,
  searched: parking_lot::Mutex<HashMap<AgentId, Vec<String>>>,
  /// Agents whose installed adapter is older than the version their install line pins: that version
  updates: parking_lot::Mutex<HashMap<AgentId, String>>,
  probed: AtomicBool,
  listeners: parking_lot::Mutex<Vec<(u64, Listener)>>,
  next_listener: std::sync::atomic::AtomicU64,
}

/// Look up a built-in agent definition by id
pub fn builtin_def(id: &str) -> Option<AgentDef> {
  builtin_agents().into_iter().find(|d| d.id == id)
}

/// `command` starts the built-in's `builtin` launcher: the same name, or a path to it (an npm shim's absolute path, its
/// `.cmd` on Windows). A path read as a different command dropped the adapter and with it the update offer
pub(crate) fn same_launcher(builtin: &str, command: &str) -> bool {
  let file = command.rsplit(['/', '\\']).next().unwrap_or(command);
  let stem = match file.rsplit_once('.') {
    Some((stem, ext)) if ["cmd", "exe", "bat", "ps1"].iter().any(|e| ext.eq_ignore_ascii_case(e)) => stem,
    _ => file,
  };
  stem == builtin
}

/// A built-in definition with an agents.json entry for the same launcher laid over it: fields the entry sets win, env
/// merges key by key. An install line naming the built-in's own adapter package is a stale copy of the pin (IDE settings
/// seeded agents.json with it, then the pin moved on), so the built-in line wins over it
fn overlay(mut b: AgentDef, c: CustomAgentSetting, login: Vec<String>, install: Option<String>, docs: Option<String>) -> AgentDef {
  // A path to the launcher runs that very file, as the entry asked
  b.command = c.command.trim().to_owned();
  if let Some(name) = c.name {
    b.name = name;
  }
  if let Some(args) = c.args {
    b.args = args;
  }
  if let Some((cmd, rest)) = login.split_first() {
    b.login = Some(LoginDef { command: cmd.clone(), args: rest.to_vec() });
  }
  let own_package = |line: &str| b.adapter.as_ref().is_some_and(|a| line.contains(a.package.as_str()));
  if let Some(line) = install.filter(|l| !own_package(l)) {
    let docs = docs.or_else(|| b.install.as_ref().and_then(|i| i.docs.clone()));
    b.install = Some(InstallDef { posix: Some(line.clone()), windows: Some(line), docs, ..Default::default() });
  }
  if let Some(env) = c.env {
    b.env.get_or_insert_with(Default::default).extend(env);
  }
  if c.modes.is_some() {
    b.modes = c.modes;
  }
  if let Some(v) = c.prompt.and_then(|p| p.images_regardless) {
    b.images_regardless = v;
  }
  if let Some(r) = c.requires {
    b.requires = r;
  }
  if let Some(v) = c.ignore_modes {
    b.ignore_modes = v;
  }
  if let Some(v) = c.subagents {
    b.subagents = v;
  }
  if let Some(v) = c.terminal_auth {
    b.terminal_auth = v;
  }
  if let Some(v) = c.vendor.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
    b.vendor = Some(v);
  }
  if let Some(m) = c.mark.as_ref().and_then(|m| mark_paths(m).ok()) {
    b.mark = Some(m);
  }
  if c.local_run.is_some() {
    b.local_run = crate::acp::local_run::from_setting(&b.id, &b.name, c.local_run.as_ref(), b.local_run.take());
  }
  b
}

impl AgentRegistry {
  /// `custom` is the agents.json object; entries without a command are skipped
  pub fn new(custom: &Value) -> Self {
    Self::with_os(custom, Os::current())
  }

  pub fn with_os(custom: &Value, os: Os) -> Self {
    let mut order = vec![];
    let mut defs = HashMap::new();
    for d in builtin_agents() {
      order.push(d.id.clone());
      defs.insert(d.id.clone(), d);
    }
    for (id, raw) in custom.as_object().into_iter().flatten() {
      let Ok(c) = serde_json::from_value::<CustomAgentSetting>(raw.clone()) else { continue };
      if c.command.is_empty() {
        continue;
      }
      let login: Vec<String> = c.login.as_deref().map(|l| l.split_whitespace().map(str::to_owned).collect()).unwrap_or_default();
      let command = c.install.as_ref().and_then(|i| i.command.as_deref()).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
      let docs = c.install.as_ref().and_then(|i| i.docs.as_deref()).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
      // Same id and launcher as a built-in: the entry only tunes it (env, args, flags), so the built-in's adapter,
      // lookup paths and pinned install line survive and an update stays offered
      if let Some(b) = defs.get(id).filter(|b| same_launcher(&b.command, c.command.trim())).cloned() {
        let def = overlay(b, c, login, command, docs);
        defs.insert(id.clone(), def);
        continue;
      }
      let name = c.name.unwrap_or_else(|| id.clone());
      // A custom entry under a built-in id runs that CLI: its way to an SSH host stays unless the entry says otherwise
      let local_run = crate::acp::local_run::from_setting(id, &name, c.local_run.as_ref(), defs.get(id).and_then(|b| b.local_run.clone()));
      let mut def = AgentDef {
        id: id.clone(),
        name,
        command: c.command,
        args: c.args.unwrap_or_default(),
        candidates: vec![],
        env: c.env,
        modes: c.modes,
        // A custom entry under a built-in id runs that CLI: its mode split stays
        access: defs.get(id).and_then(|b| b.access.clone()),
        images_regardless: c.prompt.and_then(|p| p.images_regardless).unwrap_or(false),
        requires: c.requires.unwrap_or_default(),
        subagents: c.subagents != Some(false),
        terminal_auth: c.terminal_auth != Some(false),
        ignore_modes: c.ignore_modes == Some(true),
        login: login.split_first().map(|(cmd, rest)| LoginDef { command: cmd.clone(), args: rest.to_vec() }),
        install: (command.is_some() || docs.is_some())
          .then(|| InstallDef { posix: command.clone(), windows: command, docs, ..Default::default() }),
        adapter: None,
        release: None,
        version_prefix: None,
        vendor: c.vendor.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()),
        mark: c.mark.as_ref().and_then(|m| mark_paths(m).ok()),
        local_run,
      };
      if def.is_fx_launcher() {
        def.version_prefix = Some("fx");
        def.login.get_or_insert_with(|| LoginDef { command: def.command.clone(), args: vec!["login".into()] });
      }
      if !defs.contains_key(id) {
        order.push(id.clone());
      }
      defs.insert(id.clone(), def);
    }
    AgentRegistry {
      order,
      defs,
      os,
      resolved: Default::default(),
      missing_cmds: Default::default(),
      searched: Default::default(),
      updates: Default::default(),
      probed: AtomicBool::new(false),
      listeners: Default::default(),
      next_listener: Default::default(),
    }
  }

  /// Put the built-in agent (`acpira agent`, served by this very executable) first, unless agents.json defines that id
  /// itself. `exe` is the engine binary, `root` the data root it serves (passed as `--home`, so every launch path —
  /// warm pool, cold start, controls probe — reads the same definition)
  pub fn with_self_agent(mut self, exe: &str, root: &std::path::Path) -> Self {
    if self.defs.contains_key(SELF_AGENT_ID) {
      return self;
    }
    let def = self_agent(exe, root);
    self.order.insert(0, def.id.clone());
    self.defs.insert(def.id.clone(), def);
    self
  }

  /// Override how an agent runs locally in SSH folders (used for specialised plugin agents running the built-in loop)
  pub(crate) fn set_local_run(&mut self, id: &str, local_run: crate::acp::local_run::LocalRun) {
    if let Some(def) = self.defs.get_mut(id) {
      def.local_run = Some(local_run);
    }
  }

  pub fn ids(&self) -> &[AgentId] {
    &self.order
  }

  /// Only after a probe pass can `available` be claimed
  pub fn list(&self) -> Vec<AgentInfo> {
    let probed = self.probed.load(Ordering::Acquire);
    let resolved = self.resolved.lock();
    let missing = self.missing_cmds.lock();
    let searched = self.searched.lock();
    let updates = self.updates.lock();
    self
      .order
      .iter()
      .map(|id| {
        let d = &self.defs[id];
        let native_missing = resolved.get(id).and_then(Launcher::native_missing).map(str::to_owned);
        let found = resolved.contains_key(id) && native_missing.is_none();
        AgentInfo {
          id: d.id.clone(),
          name: d.name.clone(),
          available: (probed || native_missing.is_some()).then_some(found),
          native_missing,
          missing: if probed && !found { missing.get(id).filter(|m| !m.is_empty()).cloned() } else { None },
          searched: if probed && !resolved.contains_key(id) { searched.get(id).filter(|m| !m.is_empty()).cloned() } else { None },
          install: self.install_for(id, resolved.get(id)),
          update: if found { updates.get(id).cloned() } else { None },
          vendor: d.vendor.clone(),
          mark: d.mark.clone(),
          ssh_local: Some(d.local_run.is_some()),
          ..Default::default()
        }
      })
      .collect()
  }

  /// The install (or in-place update, when already installed and the vendor separates them) line for this platform plus docs
  pub fn install(&self, id: &str) -> Option<AgentInstall> {
    self.install_for(id, self.resolved.lock().get(id))
  }

  fn install_for(&self, id: &str, launcher: Option<&Launcher>) -> Option<AgentInstall> {
    let agent = self.defs.get(id)?;
    let def = agent.install.as_ref()?;
    let repair = launcher.and_then(Launcher::native_missing).is_some();
    let update = (launcher.is_some() && !repair)
      .then(|| match self.os {
        Os::Windows => def.update_windows.clone(),
        Os::Posix => def.update_posix.clone(),
      })
      .flatten();
    let command = if let Some(cmd) = update {
      Some(cmd)
    } else if self.os == Os::Windows || (repair && agent.native_layout() == Some(NativeLayout::OpenCode)) {
      // Only npm OpenCode can have a missing platform package, even on a POSIX host.
      def.windows.clone()
    } else if super::installer::npm_prefix_blocked() {
      // npm's global prefix is not writable here (a system Node on a shared server): the copyable line goes to ~/.local,
      // where the in-app install puts it too
      def.posix.as_deref().map(|l| if super::installer::is_npm_global(l) { super::installer::with_user_prefix(l) } else { l.to_owned() })
    } else {
      def.posix.clone()
    };
    // A newer adapter on npm than the pin: install (and update to) that one
    let targets: Vec<(&str, semver::Version)> = tracked(agent).into_iter().filter_map(|p| Some((p, target_for(agent, p)?))).collect();
    let command = command.map(|l| retarget(&l, &targets));
    if command.is_none() && def.docs.is_none() {
      return None;
    }
    Some(AgentInstall { command, docs: def.docs.clone() })
  }

  pub fn subscribe(&self, f: Listener) -> u64 {
    let id = self.next_listener.fetch_add(1, Ordering::Relaxed);
    self.listeners.lock().push((id, f));
    id
  }

  pub fn unsubscribe(&self, id: u64) {
    self.listeners.lock().retain(|(i, _)| *i != id);
  }

  /// Some agent still has no executable
  pub fn missing(&self) -> bool {
    let r = self.resolved.lock();
    self.order.iter().any(|id| r.get(id).is_none_or(|l| l.native_missing().is_some()))
  }

  /// Locate every agent's executable; resolves to whether the available set changed since the previous pass
  pub async fn probe_all(&self) -> bool {
    let first = !self.probed.load(Ordering::Acquire);
    let before = self.snapshot();
    // Ask npm in the background what each adapter's latest is; this pass offers what earlier lookups found
    for package in self.order.iter().filter_map(|id| self.defs.get(id)).flat_map(tracked) {
      super::npm_latest::kick(package, self.os);
    }
    let futs: Vec<_> = self.order.iter().map(|id| self.locate(id)).collect();
    for f in futs {
      f.await;
    }
    self.probed.store(true, Ordering::Release);
    if first { false } else { self.settle(&before) }
  }

  pub fn get(&self, id: &str) -> Result<&AgentDef> {
    self.defs.get(id).ok_or_else(|| anyhow!(tp("host.unknownAgent", &[("id", id)])))
  }

  pub fn protocol_id<'a>(&'a self, id: &'a str) -> &'a str {
    self.defs.get(id).map_or(id, AgentDef::protocol_id)
  }

  pub fn try_get(&self, id: &str) -> Option<&AgentDef> {
    self.defs.get(id)
  }

  /// Whether `id`'s executable was found on the last probe (`None` before the first probe finishes)
  pub fn available(&self, id: &str) -> Option<bool> {
    self.probed.load(Ordering::Acquire).then(|| self.resolved.lock().get(id).is_some_and(|l| l.native_missing().is_none()))
  }

  pub(crate) fn native_missing(&self, id: &str) -> Option<String> {
    self.resolved.lock().get(id)?.native_missing().map(str::to_owned)
  }

  pub(crate) fn missing_error(&self, def: &AgentDef) -> anyhow::Error {
    match self.native_missing(&def.id) {
      Some(package) => anyhow!(tp("host.nativeMissing", &[("agent", &def.name), ("package", &package)])),
      None => not_found(def),
    }
  }

  /// Drop the path `id` was last found at and its cached CLI version, so the next lookup searches anew: an install may
  /// have put a newer copy earlier in the search order or updated a wrapper script in place
  pub fn forget_resolved(&self, id: &str) {
    self.resolved.lock().remove(id);
    super::version::invalidate(id);
  }

  pub async fn resolve_binary(&self, id: &str) -> Option<String> {
    self.resolve_launcher(id).await.filter(|l| l.native_missing().is_none()).map(|l| l.binary)
  }

  pub(crate) async fn resolve_launcher(&self, id: &str) -> Option<Launcher> {
    let before = self.snapshot();
    let found = self.locate(id).await;
    if self.probed.load(Ordering::Acquire) {
      self.settle(&before);
    }
    found
  }

  async fn locate(&self, id: &str) -> Option<Launcher> {
    let def = self.defs.get(id)?;
    // CLIs installed through rc files (an npm prefix, nvm, mise …) are only on the login shell's PATH: every lookup
    // waits for its first run (bounded), so the engine's startup does not have to
    super::login_path::ready_within_first_wait().await;
    let cached = self.resolved.lock().get(id).map(|l| l.binary.clone());
    // A cached hit avoids rebuilding the login PATH and fallback list on every session start.
    let paths = std::iter::once_with(|| search_paths(&def.command, &def.candidates, self.os, &ProcessEnv)).flatten();
    let mut found = None;
    for path in cached.into_iter().chain(paths) {
      if let Some(hit) = resolve_executable(&path, self.os, &ProcessEnv).await
        && (!def.is_fx_launcher() || super::version::installed_version(&hit, def).await.is_some())
      {
        found = Some(hit);
        break;
      }
    }
    let mut missing = vec![];
    if found.is_none() {
      missing.push(def.command.clone());
      let dirs = search_dirs(&def.command, &def.candidates, self.os, &ProcessEnv);
      self.searched.lock().insert(id.to_owned(), dirs);
    }
    for req in &def.requires {
      if resolve_command(req, &[], self.os, &ProcessEnv).await.is_none() {
        missing.push(req.clone());
      }
    }
    match found {
      Some(f) if missing.is_empty() => {
        // Only query vendor release feeds for CLIs actually installed on this machine
        if let Some(source) = def.release {
          super::cli_latest::kick(source, self.os);
        }
        let adapter = super::adapter_info::read_adapter_info(&f, def).await;
        let launcher = Launcher { binary: f, adapter };
        let update = if launcher.native_missing().is_none() {
          update_for(def, &launcher.binary, launcher.adapter.as_ref()).await
        } else {
          None
        };
        match update {
          Some(v) => self.updates.lock().insert(id.to_owned(), v),
          None => self.updates.lock().remove(id),
        };
        self.resolved.lock().insert(id.to_owned(), launcher.clone());
        self.missing_cmds.lock().remove(id);
        Some(launcher)
      }
      _ => {
        self.resolved.lock().remove(id);
        self.missing_cmds.lock().insert(id.to_owned(), missing);
        None
      }
    }
  }

  /// The available set plus pending updates: either changing notifies subscribers
  fn snapshot(&self) -> String {
    let r = self.resolved.lock();
    let u = self.updates.lock();
    let mut out = String::new();
    for id in &self.order {
      if let Some(launcher) = r.get(id) {
        out.push_str(&format!("\0{id}:{}", launcher.native_missing().unwrap_or_default()));
      }
      if let Some(v) = u.get(id) {
        out.push_str(&format!("\n{id}@{v}"));
      }
    }
    out
  }

  fn settle(&self, before: &str) -> bool {
    let changed = before != self.snapshot();
    if changed {
      let ls: Vec<Listener> = self.listeners.lock().iter().map(|(_, f)| f.clone()).collect();
      for f in ls {
        f();
      }
    }
    changed
  }
}

/// How `line` names `package`: None when it does not install it, Some(None) unpinned (`pkg` installs npm's latest),
/// Some(Some(v)) pinned at `pkg@v`
pub(super) fn line_version(line: &str, package: &str) -> Option<Option<semver::Version>> {
  let prefix = format!("{package}@");
  line.split_whitespace().find_map(|w| {
    if w == package {
      Some(None)
    } else {
      w.strip_prefix(&prefix).map(|v| semver::Version::parse(v).ok())
    }
  })
}

/// The npm packages an update covers: the adapter, plus its engine when the install line installs that too (Pi)
fn tracked(def: &AgentDef) -> Vec<&str> {
  let Some(a) = def.adapter.as_ref() else { return vec![] };
  let line = def.install.as_ref().and_then(|i| i.posix.as_deref()).unwrap_or_default();
  let mut out = vec![a.package.as_str()];
  out.extend(a.engine.as_ref().map(|e| e.package.as_str()).filter(|p| line_version(line, p).is_some()));
  out
}

/// The version an install or update of `package` goes to: npm's latest when newer than the pin, else the pin. An
/// unpinned line has only npm's latest; None until it is known, or when the line does not install `package`
fn target_for(def: &AgentDef, package: &str) -> Option<semver::Version> {
  let pinned = line_version(def.install.as_ref()?.posix.as_deref()?, package)?;
  let latest = super::npm_latest::cached(package);
  match (pinned, latest) {
    (Some(p), Some(l)) => Some(if l > p { l } else { p }),
    (p, l) => p.or(l),
  }
}

/// `line` with each of `targets` (package, version) pinned at that version, whether it named a version before or not
fn retarget(line: &str, targets: &[(&str, semver::Version)]) -> String {
  let word = |w: &str| {
    for (package, version) in targets {
      if w == *package || w.strip_prefix(*package).is_some_and(|r| r.starts_with('@')) {
        return format!("{package}@{version}");
      }
    }
    w.to_owned()
  };
  line.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

/// The version to offer when a tracked npm adapter or a built-in native CLI is older than its latest target;
/// a version that cannot be read offers nothing
async fn update_for(def: &AgentDef, binary: &str, info: Option<&AdapterInfo>) -> Option<String> {
  if let Some(adapter) = def.adapter.as_ref() {
    for package in tracked(def) {
      let Some(target) = target_for(def, package) else { continue };
      let installed = if package == adapter.package {
        info?.adapter.as_ref().and_then(|a| a.version.as_deref())
      } else {
        info?.engine.as_ref().and_then(|e| e.version.as_deref())
      };
      let Some(installed) = installed.and_then(|v| semver::Version::parse(v).ok()) else { continue };
      if installed < target {
        return Some(target.to_string());
      }
    }
    return None;
  }
  let source = def.release?;
  // Wait until the background HTTP lookup has populated the cache before spawning `--version`
  let target = super::cli_latest::cached(source)?;
  let installed = super::version::installed_version(binary, def).await.and_then(|v| semver::Version::parse(&v).ok())?;
  (installed < target).then(|| target.to_string())
}

/// Global bin directories package managers use outside the usual PATH entries, tried last: an npm prefix set up to avoid
/// sudo, pnpm / bun / volta / yarn homes. They cover a CLI installed where no rc file (or an unread one) adds the directory
const FALLBACK_DIRS: &[&str] = &[
  "~/.npm-global/bin",
  // npm's user prefix of the in-app install when the global one is not writable (`installer::USER_PREFIX`)
  "~/.local/bin",
  "~/.local/share/pnpm",
  "~/Library/pnpm",
  "~/.bun/bin",
  "~/.volta/bin",
  "~/.yarn/bin",
];

fn is_absolute_for(path: &str, os: Os) -> bool {
  if os == Os::Windows {
    let b = path.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    drive || path.starts_with(r"\\")
  } else {
    path.starts_with('/')
  }
}

fn uses_win_sep(dir: &str, os: Os) -> bool {
  os == Os::Windows && (cfg!(windows) || dir.contains('\\') || dir.as_bytes().get(1) == Some(&b':'))
}

fn join_for(dir: &str, leaf: &str, os: Os) -> String {
  if uses_win_sep(dir, os) {
    let base = dir.replace('/', "\\").trim_end_matches('\\').to_owned();
    let tail = leaf.replace('/', "\\").trim_start_matches('\\').to_owned();
    if base.is_empty() { tail } else { format!("{base}\\{tail}") }
  } else {
    let tail = if os == Os::Windows { leaf.replace('\\', "/") } else { leaf.to_owned() };
    std::path::Path::new(dir).join(tail).to_string_lossy().into_owned()
  }
}

fn parent_for(path: &str, os: Os) -> Option<String> {
  if uses_win_sep(path, os) {
    let norm = path.replace('/', "\\");
    let (dir, _) = norm.rsplit_once('\\')?;
    (!dir.is_empty()).then(|| dir.to_owned())
  } else {
    std::path::Path::new(path).parent().map(|d| d.to_string_lossy().into_owned())
  }
}

fn dedup_key(path: &str, os: Os) -> String {
  if os == Os::Windows {
    path.trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
  } else {
    path.trim_end_matches('/').to_owned()
  }
}

fn expand_home_for(p: &str, os: Os, env: &dyn Env) -> String {
  let Some(rest) = p.strip_prefix("~/") else { return p.to_owned() };
  if os == Os::Windows {
    let home = env.get("USERPROFILE").filter(|d| !d.is_empty()).unwrap_or_else(|| home_dir().to_string_lossy().into_owned());
    join_for(&home, rest, Os::Windows)
  } else {
    home_dir().join(rest).to_string_lossy().into_owned()
  }
}

/// Every path tried for `command`, in order: the definition's candidates, PATH (which includes what the login shell
/// adds), then platform-specific install directories; duplicates dropped
pub fn search_paths(command: &str, candidates: &[String], os: Os, env: &dyn Env) -> Vec<String> {
  if is_absolute_for(command, os) || std::path::Path::new(command).is_absolute() {
    return vec![command.to_owned()];
  }
  let mut out: Vec<String> = candidates
    .iter()
    // POSIX-only absolute candidates (/opt/homebrew/..., /usr/local/..., /Applications/...) never apply on Windows
    .filter(|c| os != Os::Windows || !c.starts_with('/'))
    .map(|c| expand_home_for(c, os, env))
    .collect();
  let sep = if os == Os::Windows { ';' } else { ':' };
  let path = env.get("PATH").unwrap_or_default();
  let mut dirs: Vec<String> = path.split(sep).filter(|d| !d.is_empty()).map(str::to_owned).collect();
  if os == Os::Posix {
    dirs.extend(FALLBACK_DIRS.iter().map(|d| expand_home(d)));
  } else {
    // Windows installers update User PATH and their child shell, not the running IDE's environment. Probe the official
    // install directories directly so a refresh finds a new install without restarting the IDE (Devin 3000.11.3;
    // Antigravity's install.ps1 uses %LOCALAPPDATA%\agy\bin; Hermes's directory is from its install docs; omp's
    // install.ps1 uses %LOCALAPPDATA%\omp)
    let cmd_lower = command.to_ascii_lowercase();
    let local = env.get("LOCALAPPDATA").filter(|d| !d.is_empty());
    let appdata = env.get("APPDATA").filter(|d| !d.is_empty());
    let profile = env.get("USERPROFILE").filter(|d| !d.is_empty());
    let sub: &[&str] = match cmd_lower.as_str() {
      "devin" => &["devin", "cli", "bin"],
      "hermes" => &["hermes", "bin"],
      "agy" => &["agy", "bin"],
      "omp" => &["omp"],
      _ => &[],
    };
    if let Some(local) = local.as_deref()
      && !sub.is_empty()
    {
      dirs.push(sub.iter().fold(local.to_owned(), |p, s| join_for(&p, s, Os::Windows)));
    }
    if matches!(cmd_lower.as_str(), "node" | "npm") {
      if let Some(pf) = env.get("ProgramFiles").filter(|d| !d.is_empty()) {
        dirs.push(join_for(&pf, "nodejs", Os::Windows));
      }
      if let Some(local) = local.as_deref() {
        dirs.push(join_for(local, r"Programs\nodejs", Os::Windows));
      }
    }
    // Common Windows global bin folders for npm (including Acpira's private Node.js global prefix), pnpm, scoop, bun, volta, winget
    if let Some(appdata) = appdata.as_deref() {
      dirs.push(join_for(appdata, "npm", Os::Windows));
    }
    if let Some(local) = local.as_deref() {
      dirs.push(join_for(local, "pnpm", Os::Windows));
      dirs.push(join_for(local, r"Microsoft\WinGet\Links", Os::Windows));
    }
    if let Some(profile) = profile.as_deref() {
      dirs.push(join_for(profile, r"scoop\shims", Os::Windows));
      dirs.push(join_for(profile, r".bun\bin", Os::Windows));
      dirs.push(join_for(profile, r".volta\bin", Os::Windows));
    }
  }
  out.extend(dirs.iter().map(|d| join_for(d, command, os)));
  let mut seen = std::collections::HashSet::new();
  out.retain(|p| seen.insert(dedup_key(p, os)));
  out
}

/// The directories `search_paths` covers, for the not-found hint
pub fn search_dirs(command: &str, candidates: &[String], os: Os, env: &dyn Env) -> Vec<String> {
  let mut seen = std::collections::HashSet::new();
  search_paths(command, candidates, os, env)
    .iter()
    .filter_map(|p| parent_for(p, os))
    .filter(|d| seen.insert(dedup_key(d, os)))
    .collect()
}

pub async fn resolve_command(command: &str, candidates: &[String], os: Os, env: &dyn Env) -> Option<String> {
  for p in search_paths(command, candidates, os, env) {
    if let Some(hit) = resolve_executable(&p, os, env).await {
      return Some(hit);
    }
  }
  None
}

pub fn expand_home(p: &str) -> String {
  match p.strip_prefix("~/") {
    Some(rest) => home_dir().join(rest).to_string_lossy().into_owned(),
    None => p.to_owned(),
  }
}

#[cfg(test)]
mod tests;
