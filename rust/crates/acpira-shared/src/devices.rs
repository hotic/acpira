//! Paired devices (a phone, another computer) reach the engine through its gateway (acpira-gateway) as a `peer` wire.
//! The gateway is the only part facing the network, so it is where a device's messages are filtered: the engine socket
//! is the user's own (mode 600), and any local process could already talk to it as a window.

use serde::{Deserialize, Serialize};

use crate::protocol::WebviewMsg;
use crate::providers::ProviderAction;

/// The settings a paired device may write: how new sessions start and run, which agents are offered and in what order,
/// and which models their menus list. They steer sessions the device already drives; keys, model sources, MCP, the
/// proxy, appearance and the rest stay on the computer
pub const DEVICE_SETTINGS: &[&str] = &[
  "defaultAgent",
  "agentOrder",
  "disabledAgents",
  "steerQueued",
  "autoCompact",
  "compactAtTokens",
  "accountSwitch",
  "planAutoApprove",
  "hiddenOptions",
];

/// Whether a paired device may send this message. A device has one permission, control: it drives sessions the way the
/// user would at the computer (an agent it starts can run any command anyway). What stays on the computer is what
/// changes the machine rather than a session (settings outside `DEVICE_SETTINGS`, accounts, installs, plugins, storage,
/// SSH hosts; the built-in agent's model sources are the exception, so a model can be added from the phone), what puts
/// something on the computer's screen (every `open…`, exports), and reads of arbitrary local files (folder names for
/// the add-project picker are allowed). Device terminals use the same control grant; the gateway isolates their ids by authenticated device, and
/// their working directory is not a filesystem sandbox. Tunnel streams to a dev server (acpira-net `tunnel`) carry no
/// message and are granted in acpira-gateway `tunnel.rs`, loopback targets only. Exhaustive on purpose: a new message needs a decision here.
pub fn device_allowed(m: &WebviewMsg) -> bool {
  use WebviewMsg as W;
  match m {
    // The view itself
    W::Ready { .. } | W::Resync | W::ResyncSessions | W::LoadEarlier { .. } => true,
    // Driving a session. The ones that act on a session another engine runs are forwarded there over the push bus
    W::Send { .. }
    // A command button with `draft`: what sending `/name` runs, its text coming back instead of going out
    | W::PluginCommand { .. }
    | W::PluginMenu { .. }
    | W::Stop { .. }
    | W::Permission { .. }
    | W::Answer { .. }
    | W::BuildPlan { .. }
    | W::SetMode { .. }
    | W::SetConfig { .. }
    | W::SelectAccount { .. }
    | W::Compact { .. }
    | W::Retry { .. }
    | W::RetryTurn { .. }
    | W::Reconnect { .. }
    | W::TakeOverSession { .. }
    | W::EditTurn { .. }
    | W::Dequeue { .. }
    | W::SendQueued { .. }
    | W::SteerQueued { .. }
    | W::EditQueued { .. }
    | W::StopAsyncTask { .. }
    | W::StopCommand { .. }
    | W::Goal { .. }
    | W::ObserveSubagent { .. }
    | W::UnobserveSubagent { .. }
    | W::CancelSubagent { .. } => true,
    // The session list. Deleting is undoable (`restoreSession`)
    W::SelectSession { .. }
    | W::DeselectSession { .. }
    | W::NewSession { .. }
    | W::RenameSession { .. }
    | W::SuggestSessionTitle { .. }
    | W::PinSession { .. }
    | W::ArchiveSession { .. }
    | W::SetSessionUnread { .. }
    | W::DeleteSession { .. }
    | W::RestoreSession { .. }
    | W::SetSessionCategory { .. }
    | W::CategoryOp { .. }
    | W::MoveSession { .. }
    | W::SideChat { .. }
    | W::ForkSession { .. }
    | W::DetachBranch { .. }
    | W::MarkAllRead => true,
    // Reads scoped to a session or its project, and what the composer needs
    W::SearchSessions { .. }
    | W::FindInSessions { .. }
    | W::SearchFiles { .. }
    | W::DiffSource { .. }
    | W::SessionMarkdown { .. }
    | W::SessionChanges { .. }
    | W::SessionContext { .. }
    | W::SessionContextItem { .. }
    | W::SessionContextRaw { .. }
    | W::ProjectDir { .. }
    | W::ProjectStatus { .. }
    | W::ProjectFile { .. }
    | W::Controls { .. }
    | W::Inventory { .. }
    | W::RefreshQuota { .. } => true,
    // The add-project picker: folder names of the computer, no files and no contents. A device can already start an
    // agent or a terminal in any folder, so the names add nothing it could not reach
    W::LocalDir { .. } => true,
    // The built-in agent's model sources: the view never carries a key (only whether one is stored), probes ask an
    // endpoint for its models or a one-line test, and a device may add, edit or remove a source and its models. A key
    // typed on the device goes to the computer's secret store once and never comes back. The agent-wide switches
    // (approval, raw mode, search, compaction, side-job model) stay on the computer
    W::Providers => true,
    W::ProviderProbe { probe, .. } => matches!(probe, crate::providers::ProviderProbe::Models { .. } | crate::providers::ProviderProbe::Check { .. } | crate::providers::ProviderProbe::Test { .. } | crate::providers::ProviderProbe::Local),
    W::ProviderAction { action } => matches!(action, ProviderAction::Save { .. } | ProviderAction::Delete { .. }),
    // The SSH hosts' state, read only: the list draws each host folder's alias and status from it, and a new session in
    // a host folder picks its agent by the host's run mode. Adding, changing and browsing hosts stay on the computer
    W::Connections => true,
    // Read-only usage statistics across sessions: hour-bucketed totals for models, agents and projects already in the session list
    W::Usage => true,
    // The webview page's own error report: a device's native UI has no such page
    W::PageError { .. } => false,
    // Puts something on the computer's screen: the device opens links and files itself
    W::ViewFocus
    | W::OpenPlan { .. }
    | W::OpenInEditor { .. }
    | W::OpenExternal { .. }
    | W::OpenAgentConfig
    | W::OpenPath { .. }
    | W::OpenFile { .. }
    | W::OpenBlob { .. }
    | W::ExportSession { .. }
    | W::InstallInTerminal { .. } => false,
    // Changes the computer's files with no agent's permission flow in between
    W::ProjectEdit { .. } => false,
    // Source control: reading a repository is a project read, changing one (the index, a commit, a push) is not
    W::Scm { ask, .. } => ask.reads(),
    // Stages a path into the blob store: only one the session shows (the engine checks), never any path of the computer
    W::ImageBlob { shown, .. } => *shown,
    // Stages a file of the session's project for the device to download: no more than `projectFile` already reads (any
    // path the session can name), now whatever its type or size up to the link's blob limit
    W::StageFile { .. } => true,
    // A shell viewed on the device; the gateway namespaces its id, never trusting a client-supplied prefix
    W::TerminalOpen { .. }
    | W::TerminalInput { .. }
    | W::TerminalResize { .. }
    | W::TerminalAck { .. }
    | W::TerminalClose { .. }
    | W::TerminalKill { .. } => true,
    // The phone's settings page: session and agent preferences only
    W::SetSetting { key, .. } => DEVICE_SETTINGS.contains(&key.as_str()),
    // Changes the machine: credentials need its keychain or browser, the rest is its configuration
    W::AddAccount { .. }
    | W::AddAccountKey { .. }
    | W::RemoveAccount { .. }
    | W::UnlockCredentials { .. }
    | W::Login { .. }
    | W::InstallAgent { .. }
    | W::CancelInstall { .. }
    | W::SetAgentBinary { .. }
    | W::SetAppearance { .. }
    | W::Shared
    | W::SharedAction { .. }
    | W::Storage { .. }
    | W::StorageAction { .. }
    | W::Plugins
    | W::PluginAction { .. }
    | W::PluginCard { .. }
    | W::PluginBackdrop { .. }
    | W::PluginCall { .. }
    | W::PluginReload { .. }
    | W::ConnectionOp { .. }
    | W::SshHosts
    | W::RemoteDir { .. }
    | W::ListNativeSessions { .. }
    | W::ImportNativeSession { .. }
    | W::RemoteAccess
    | W::RemoteAccessOp { .. }
    | W::HandOverSession { .. } => false,
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceKind {
  Phone,
  Tablet,
  Computer,
}

/// The kind of path a connection uses right now (acpira-net `path::classify`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PathKind {
  /// A private or link-local address: the same network
  Lan,
  /// Tailscale's addresses (Tailscale may itself be relaying underneath; it is still "Tailscale")
  Tailscale,
  /// Any other address: a punched hole or an open port
  Direct,
  /// Through a relay server
  Relay,
}

/// Where traffic goes when no direct path works
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Relays {
  /// n0's public relays plus their lookup (which publishes the home relay, not IPs). n0 allows development and hobby
  /// use only: a public release needs another default
  #[default]
  N0,
  /// Own (or paid) relays; iroh homes on whichever of them answers fastest. With `fallback` n0's relays take their
  /// place while none of the own connects (and n0's lookup publishes the home relay). Without it no n0 service is
  /// touched at all
  Custom {
    urls: Vec<String>,
    /// The `shared_token` of every relay `tokens` does not name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    /// Tokens by relay, keyed as `urls` spells it
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    tokens: std::collections::BTreeMap<String, String>,
    #[serde(default = "on", skip_serializing_if = "is_on")]
    fallback: bool,
  },
  /// LAN, Tailscale and punched holes only: a connection that needs a relay fails instead
  Off,
}

fn on() -> bool {
  true
}

fn is_on(b: &bool) -> bool {
  *b
}

impl Relays {
  /// The token an own relay asks for: its entry in `tokens`, else the shared `token`
  pub fn token_for(&self, url: &str) -> Option<&str> {
    match self {
      Relays::Custom { token, tokens, .. } => tokens.get(url).or(token.as_ref()).map(String::as_str).filter(|t| !t.is_empty()),
      _ => None,
    }
  }

  /// The same relays with no n0 service beside them
  pub fn without_fallback(self) -> Self {
    match self {
      Relays::Custom { urls, token, tokens, .. } => Relays::Custom { urls, token, tokens, fallback: false },
      other => other,
    }
  }
}

/// A device the gateway admits. `id` is its EndpointId: the TLS handshake proves it, nothing else is checked
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
  pub id: String,
  pub name: String,
  pub kind: DeviceKind,
  /// Unix milliseconds
  pub paired_at: u64,
  #[serde(default)]
  pub version: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub last_seen: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStatus {
  #[serde(flatten)]
  pub device: DeviceInfo,
  pub online: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path: Option<PathKind>,
}

/// An open pairing window: the `acpira://pair/…` link and its QR code
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStatus {
  pub link: String,
  /// The 6 digits a device on the same network types instead of scanning
  #[serde(default)]
  pub code: String,
  pub expires_in_ms: u64,
  /// The link's QR code, one string per row, `1` a dark module, no quiet zone: drawn by the page, which has no encoder
  #[serde(default)]
  pub qr: Vec<String>,
}

/// One relay node contributed by a plugin (`relays/set`), kept in memory alongside `gateway.json`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRelay {
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub token: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub label: Option<String>,
}

/// One plugin's live relay contribution (`relays/set`), memory-only
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRelays {
  pub plugin: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub plugin_name: Option<String>,
  #[serde(default)]
  pub relays: Vec<PluginRelay>,
  #[serde(default = "on", skip_serializing_if = "is_on")]
  pub fallback: bool,
}

/// Public-safe view of a plugin-contributed relay node in `GatewayStatus` (tokens omitted)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRelayView {
  pub plugin: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub plugin_name: Option<String>,
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub label: Option<String>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub has_token: bool,
}

/// What the gateway reports on its control socket (`status`, `watch`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayStatus {
  /// Its EndpointId
  pub id: String,
  /// The name devices see
  pub name: String,
  pub version: String,
  pub relays: Relays,
  /// Live relays contributed by plugins (`relays/set`), kept in memory only (tokens omitted)
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub plugin_relays: Vec<PluginRelayView>,
  /// Its home relay right now
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub relay: Option<String>,
  pub relay_connected: bool,
  pub devices: Vec<DeviceStatus>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pairing: Option<PairingStatus>,
  /// Keeping the computer awake was asked for and could not be had: why (the system's refusal, a missing tool)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub awake_error: Option<String>,
  /// Windows Firewall turns away devices on the network this computer is on (gateway `firewall.rs`): only the relay
  /// reaches it until `AllowLan`
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub lan_blocked: bool,
  /// The engine process the gateway runs in; absent from the standalone `acpira-gateway` of builds up to 2.0.6, which a
  /// newer engine stops before it serves the data root itself
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub engine_pid: Option<u32>,
}

/// A request on the gateway's control socket (`<ACPIRA_HOME>/run/gateway.sock`): one JSON line each, answered by one
/// line (`watch`: a `GatewayStatus` line on every change until the client hangs up). Every engine on the data root
/// speaks it, whichever process runs the gateway
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum GatewayRequest {
  Status,
  Watch,
  Pair,
  CancelPair,
  Revoke { id: String },
  Rename { id: String, name: String },
  /// Read `gateway.json` again (keep-awake; relays need a restart)
  Reload,
  /// Let devices on this network in through Windows Firewall (a UAC prompt). Answered at once; the status follows
  AllowLan,
  /// The gateway stops; the engine it runs in keeps its sessions (on Windows it also lets the next engine of remote
  /// access's login task take over, and ends once idle)
  Stop,
  /// The gateway starts over in the same engine, its endpoint bound again (a relay change)
  Restart,
  /// Replace one plugin's live relay overlay (`relays/set`); hot-swaps when the endpoint preset matches
  SetPluginRelays(PluginRelays),
  /// A session wants the user: the gateway pushes it to the paired phones that registered for notifications. Sent by
  /// the engine that runs the session, whatever its shell; the gateway decides whether the user is at the computer
  Notify(PushNote),
  /// A session's running turn changed what its Live Activity shows, or ended: the gateway updates the phones that
  /// show one for it. Sent on every such change, whether or not a phone listens
  Live(LiveNote),
}

/// Why a session wants the user (the engine's `AttentionKind`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PushKind {
  /// A permission card or a question waits on the user
  Waiting,
  Done,
  Error,
}

/// One notification for the paired phones, already in the engine's language
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushNote {
  pub session_id: String,
  pub kind: PushKind,
  /// The session's title
  pub title: String,
  /// What happened, as the desktop notification says it ("Claude is waiting for you")
  pub subtitle: String,
  /// The card's request, the reply's opening or the error; may be empty
  #[serde(default)]
  pub body: String,
}

/// Where a device's notifications go: an APNs device token and what the gateway signs the request for. The device
/// sends it over its link (acpira-net `Control::Push`); the gateway keeps it beside `devices.json`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushTarget {
  /// The APNs device token, hex
  pub token: String,
  /// The app's bundle id (`apns-topic`)
  pub topic: String,
  /// The developer team the app is signed by: the key the gateway signs with must be this team's
  pub team: String,
  /// A development build: APNs' sandbox
  #[serde(default)]
  pub sandbox: bool,
}

/// What a session's Live Activity shows on a phone, already in the engine's language. The field names are the
/// activity's content state as the phone decodes it (apps/ios `LiveAttributes.ContentState`): a rename breaks the
/// phones in use
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveState {
  /// The session's title
  pub title: String,
  /// Why the turn waits on the user ("Awaiting approval"), in place of the card's second line; none while it runs
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub status: Option<String>,
  /// The third line: the to-do under way, or the waiting card's request
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<String>,
  /// The to-do list's count ("To-do 3/7"), at the end of that line
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub count: Option<String>,
  /// Completed to-dos, when the turn carries a to-do list
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub done: Option<u32>,
  /// Total to-dos, when the turn carries a to-do list
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub total: Option<u32>,
  /// When the turn started, in ms since the epoch: the card's clock counts up from it
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub since: Option<i64>,
}

/// One change of a session's Live Activity (`GatewayRequest::Live`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveNote {
  pub session_id: String,
  /// What the card shows; with `ended`, what it showed last
  pub state: LiveState,
  /// The turn is over: the activity leaves the phone
  #[serde(default)]
  pub ended: bool,
}

/// The settings page's remote access (HostMsg `remoteAccess`)
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAccessView {
  /// This engine can turn remote access on here; when not, `unavailable` says why (`component`: the engine does not know
  /// its own binary; `service`: no login service to run it from, such as a Linux user manager that ends with an SSH
  /// session; `platform`: a system the gateway does not run on)
  pub available: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub unavailable: Option<String>,
  /// The switch: the gateway starts at login
  pub enabled: bool,
  /// An install, uninstall or restart is under way
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub busy: bool,
  /// The gateway's own report, while it answers
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub gateway: Option<GatewayStatus>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub keep_awake: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

/// What the settings page asks (WebviewMsg `remoteAccessOp`); every op answers with a `remoteAccess` push
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RemoteAccessOp {
  /// Install the gateway to start at login and start it
  Enable,
  /// Stop it and remove it from login; the paired devices are kept for the next time
  Disable,
  /// Open a pairing window (a fresh code: the previous one stops working)
  Pair,
  CancelPair,
  /// Forget a device; its connection drops at once
  Revoke { id: String },
  Rename { id: String, name: String },
  SetRelays { relays: Relays },
  SetKeepAwake { on: bool },
  /// The name devices see for this computer; blank goes back to the computer's own name
  SetName { name: String },
  /// Let devices on this network in through Windows Firewall (`GatewayStatus::lan_blocked`)
  AllowLan,
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn allowed(v: serde_json::Value) -> bool {
    device_allowed(&serde_json::from_value(v).unwrap())
  }

  #[test]
  fn drives_sessions_but_leaves_the_machine_alone() {
    assert!(allowed(json!({ "type": "send", "sessionId": "s", "text": "hi", "clientId": "c" })));
    assert!(allowed(json!({ "type": "permission", "sessionId": "s", "blockId": "b", "optionId": "o" })));
    assert!(allowed(json!({ "type": "deleteSession", "id": "s" })));
    assert!(!allowed(json!({ "type": "setSetting", "key": "k", "value": 1 })));
    assert!(!allowed(json!({ "type": "setSetting", "key": "proxy", "value": "http://x" })));
    assert!(allowed(json!({ "type": "setSetting", "key": "disabledAgents", "value": ["kimi"] })));
    assert!(allowed(json!({ "type": "setSetting", "key": "agentOrder", "value": ["claude", "codex"] })));
    assert!(!allowed(json!({ "type": "openFile", "sessionId": "s", "path": "a" })));
    assert!(!allowed(json!({ "type": "imageBlob", "sessionId": "s", "path": "/etc/passwd", "seq": 1 })));
    // A file the session shows: let through, the engine checks the transcript names it
    assert!(allowed(json!({ "type": "imageBlob", "sessionId": "s", "path": "/srv/app/shot.png", "seq": 1, "shown": true })));
    assert!(allowed(json!({ "type": "stageFile", "sessionId": "s", "path": "promo/film.mp4", "seq": 1 })));
    assert!(!allowed(json!({ "type": "removeAccount", "id": "a" })));
    assert!(!allowed(json!({ "type": "addAccountKey", "agent": "droid", "key": "fk-x" })));
    assert!(allowed(json!({ "type": "connections" })));
    assert!(allowed(json!({ "type": "usage" })));
    assert!(allowed(json!({ "type": "findInSessions", "seq": 1, "query": "Cargo", "find": { "source": "tool" } })));
    assert!(!allowed(json!({ "type": "connectionOp", "op": { "op": "remove", "alias": "h" } })));
    assert!(!allowed(json!({ "type": "remoteDir", "alias": "h", "path": "/", "seq": 1 })));
  }

  #[test]
  fn device_settings_are_setting_keys() {
    for key in DEVICE_SETTINGS {
      assert!(crate::settings::SETTING_KEYS.contains(key), "{key}");
    }
  }

  #[test]
  fn paired_devices_can_drive_terminals_without_host_configuration_access() {
    for message in [
      json!({ "type": "terminalOpen", "id": "phone:/project", "cwd": "/project", "cols": 80, "rows": 24 }),
      json!({ "type": "terminalInput", "id": "phone:/project", "data": "pwd\r" }),
      json!({ "type": "terminalResize", "id": "phone:/project", "cols": 90, "rows": 30 }),
      json!({ "type": "terminalAck", "id": "phone:/project", "chars": 5000 }),
      json!({ "type": "terminalClose", "id": "phone:/project" }),
      json!({ "type": "terminalKill", "id": "phone:/project" }),
    ] {
      assert!(allowed(message.clone()), "{message}");
    }
    for message in [
      json!({ "type": "installInTerminal", "agent": "fake" }),
      json!({ "type": "connectionOp", "op": { "op": "connect", "alias": "h" } }),
      json!({ "type": "setSetting", "key": "proxy", "value": "http://x" }),
      json!({ "type": "plugins" }),
      json!({ "type": "storage" }),
    ] {
      assert!(!allowed(message.clone()), "{message}");
    }
  }

  #[test]
  fn paired_devices_can_add_projects_and_models_but_not_agent_wide_switches() {
    assert!(allowed(json!({ "type": "localDir", "seq": 1 })));
    assert!(allowed(json!({ "type": "localDir", "path": "~/code", "seq": 2 })));
    assert!(allowed(json!({ "type": "categoryOp", "op": "editProject", "cwd": "/a", "primary": "/b", "name": "Both", "extra": ["/a"] })));
    assert!(allowed(json!({ "type": "providers" })));
    assert!(!allowed(json!({"type":"providerProbe","id":"p","probe":{"kind":"decisionTest"}})));
    assert!(!allowed(json!({"type":"providerProbe","id":"p","probe":{"kind":"decisionModels"}})));
    assert!(!allowed(json!({"type":"providerAction","action":{"kind":"decisionModel","config":{}}})));
    assert!(allowed(json!({ "type": "providerProbe", "id": "p", "probe": { "kind": "local" } })));
    let source = json!({ "id": "", "name": "Gateway", "preset": "custom", "format": "openai-chat", "baseUrl": "https://x/v1",
      "fullUrl": false, "enabled": true, "models": [] });
    assert!(allowed(json!({ "type": "providerAction", "action": { "kind": "save", "provider": source, "key": "sk" } })));
    assert!(allowed(json!({ "type": "providerAction", "action": { "kind": "delete", "id": "gateway" } })));
    assert!(!allowed(json!({ "type": "providerAction", "action": { "kind": "approval", "level": "full" } })));
    assert!(!allowed(json!({ "type": "providerAction", "action": { "kind": "rawSystemPrompt", "text": "x" } })));
    assert!(!allowed(json!({ "type": "remoteDir", "alias": "h", "seq": 1 })));
  }
}
