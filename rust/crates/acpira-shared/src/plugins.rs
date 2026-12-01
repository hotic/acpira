//! The plugin page's view and actions (mirror of packages/shared/plugins.ts; the contract is docs/dev/plugins.md): the
//! user's plugins with their state, the built-in tool groups, recent changes and safe mode

use serde::{Deserialize, Serialize};

/// Who made a change: `user` (a page), `session` (a card in a session, with its agent and model) or `cli`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginProvenance {
  pub by: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub session: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub agent: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub model: Option<String>,
}

/// A frozen version waiting for the user to confirm it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginProposal {
  pub snapshot: String,
  pub provenance: PluginProvenance,
  pub at: i64,
}

/// What the static check of the source folder found
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginFindings {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub errors: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub notes: Vec<String>,
}

/// One user plugin: a source folder, an entry of the state, or both
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
  pub id: String,
  pub name: String,
  pub description: String,
  pub version: String,
  /// `agents`, `tools`, `interface` or `automation`
  pub layer: String,
  /// The contribution kinds: `tools`, `mcp`, `hooks`, `theme`, `prompts`, `agent`
  pub contributes: Vec<String>,
  /// The names its script tools are served under
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tools: Vec<String>,
  pub enabled: bool,
  /// Enabled and in effect: not under safe mode, its frozen copy intact
  pub loaded: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub snapshot: Option<String>,
  pub can_rollback: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub provenance: Option<PluginProvenance>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub committed_at: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proposal: Option<PluginProposal>,
  /// The source folder differs from the version in use ("changes not enabled")
  #[serde(default)]
  pub changed: bool,
  /// Why an enabled plugin is not in effect, or why its source cannot be read
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub findings: Option<PluginFindings>,
  /// The source folder
  pub path: String,
  /// `contributes.schedules` with when they ran and run next
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub schedules: Vec<PluginScheduleInfo>,
  /// The plugins it depends on and whether each is in effect at a version its range accepts
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub dependencies: Vec<PluginDependencyInfo>,
  /// Other loaded plugins whose contributions overlap this one, where tile order decides load precedence
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub overlaps: Vec<PluginOverlap>,
}

/// An overlap with another loaded plugin where tile order decides which loads or wins first
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginOverlap {
  pub plugin: String,
  /// `command`, `provider`, `mcp`, `hook`, `style`, `prompt`, or `skill`
  pub kind: String,
  /// Colliding names when known (e.g. `/review`, `prompt`, `[data-session]`)
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub items: Vec<String>,
}

/// One schedule of a plugin, as the plugin page shows it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginScheduleInfo {
  pub id: String,
  pub cron: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub description: Option<String>,
  /// Milliseconds since the epoch
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub next: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub last: Option<i64>,
  #[serde(default)]
  pub running: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
  /// Stopped after failing runs in a row, until the plugin changes
  #[serde(default)]
  pub paused: bool,
}

/// One plugin another depends on (`dependencies`, `optionalDependencies`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDependencyInfo {
  pub id: String,
  pub range: String,
  #[serde(default)]
  pub optional: bool,
  /// In effect at a version the range accepts
  pub met: bool,
}

/// Prefix for built-in tool groups inside `PluginsView::order` so they never collide with user plugin ids
pub const BUILTIN_ORDER_PREFIX: &str = "builtin:";

/// A built-in tool group of Acpira's MCP server
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolGroupInfo {
  /// `summon`, `sessions`, `display`, `browser`
  pub id: String,
  pub on: bool,
  pub tools: Vec<String>,
}

/// One committed change (`changes.jsonl`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginChange {
  pub generation: u64,
  pub at: i64,
  pub id: String,
  /// `enable`, `disable`, `rollback`, `remove`, `propose`, `dismiss`, `safeMode`, `toolGroup`
  pub action: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub snapshot: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub on: Option<bool>,
  pub provenance: PluginProvenance,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginsView {
  /// The plugins folder (`~/.acpira/plugins`)
  pub root: String,
  pub generation: u64,
  /// User plugins are unloaded
  pub safe_mode: bool,
  /// Safe mode comes from the engine's launch (`--safe-mode`, `ACPIRA_SAFE_MODE`), not the switch
  #[serde(default)]
  pub safe_mode_forced: bool,
  pub plugins: Vec<PluginInfo>,
  pub tool_groups: Vec<ToolGroupInfo>,
  /// The newest first
  pub changes: Vec<PluginChange>,
  /// The plugin whose theme is the skin in effect, if any (one at a time)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub skin: Option<String>,
  /// Plugin load and display order on Settings → Plugins (plugin ids and `builtin:<group>` entries)
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub order: Vec<String>,
}

/// The plugin page's actions. Its switch is the user's confirmation: `enable` freezes the source folder, checks it and
/// commits it, like a card in a session
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum PluginAction {
  Enable { id: String },
  /// Enable the version a proposal froze
  Confirm { id: String, snapshot: String },
  Dismiss { id: String },
  Disable { id: String },
  Rollback { id: String },
  Remove { id: String },
  /// Show the source folder in the OS file manager
  Reveal { id: String },
  SafeMode { on: bool },
  /// Make a theme in effect the skin, or show none (`id` absent)
  Skin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
  },
  ToolGroup { id: String, on: bool },
  /// Save the plugin load and display order on Settings → Plugins (plugin ids and `builtin:<group>` entries)
  Reorder { ids: Vec<String> },
}

/// The places of the page a plugin's interface may take (`contributes.ui`, docs/dev/plugins.md, Interface): above
/// the composer, in its toolbar, the session's side panel, the session list's side, the status bar, the start page,
/// the actions of a reply, the actions of a sent prompt, the actions of a text selection in the transcript, a tool panel tab and a page of its own
pub const UI_SLOTS: &[&str] =
  &["composer.above", "composer.toolbar", "session.panel", "sidebar", "statusbar", "start", "message.actions", "prompt.actions", "selection.actions", "panel.tab", "page"];

/// The slots drawn as native buttons calling a runtime `method` instead of a framed document: one frame per message
/// would cost a document per turn, and a frame cannot read the page's text selection
pub const BUTTON_SLOTS: &[&str] = &["message.actions", "prompt.actions", "selection.actions"];

/// The selectors a theme's `css` may style the page through, kept stable across releases (the guide lists them; a
/// contract test in `test/` checks the page still carries each). Anything else in the page's markup may change.
/// Each control hook sits on the box that is its row's flex child, so a sheet can move it within that row with `order`
pub const STYLE_HOOKS: &[&str] = &[
  ".acp-shell[data-skin]",
  "[data-sheet]",
  "[data-part=\"header\"]",
  "[data-session-panel]",
  "[data-thread]",
  "[data-exchange]",
  "[data-part=\"user-message\"]",
  "[data-part=\"agent-message\"]",
  "[data-turn-actions]",
  "[data-plan-dock]",
  "[data-part=\"composer\"]",
  "[data-tool-panel-wrap]",
  "[data-part=\"tab\"]",
  "[data-part=\"tab-close\"]",
  "[data-part=\"tab-new\"]",
  "[data-part=\"composer-mode\"]",
  "[data-part=\"composer-model\"]",
  "[data-part=\"composer-send\"]",
  "[data-part=\"composer-beam\"]",
  "[data-part=\"orb\"]",
  "[data-part=\"header-new\"]",
  "[data-part=\"header-history\"]",
  "[data-part=\"header-account\"]",
  "[data-part=\"header-more\"]",
  "[data-part=\"header-settings\"]",
  "[data-part=\"session-new\"]",
  "[data-part=\"session-search\"]",
  "[data-part=\"turn-copy\"]",
  "[data-part=\"turn-fork\"]",
  "[data-part=\"turn-stats\"]",
  "[data-plugin-slot]",
  "[data-session]",
  "[data-session][data-state]",
  "[data-session][data-done]",
];

/// One interface piece of a plugin in effect, as the page renders it: the HTML runs in a sandboxed frame of its own,
/// never in the page, and talks to its plugin through the page (`pluginCall`, `pluginPost`)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSlot {
  pub plugin: String,
  /// Unique within the plugin
  pub id: String,
  /// One of `UI_SLOTS`
  pub slot: String,
  pub title: String,
  /// The active snapshot that supplied this piece.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub snapshot: Option<String>,
  /// The document, read from the frozen copy
  pub html: String,
  /// The piece's box in CSS pixels, along the sides its slot does not size
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub width: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub height: Option<u32>,
  /// `BUTTON_SLOTS`: a native button calling this runtime method with `{ session, turn, text }` (the reply's Markdown,
  /// the prompt's text, or the selected text); `html` is empty
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub method: Option<String>,
  /// A frame piece: the runtime method a session row dropped on it calls with `{ session }`
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub drop: Option<String>,
}

/// The skin in effect (`HostMsg::PluginTheme`): a theme plugin, its look and, on hosts that frame plugin documents,
/// the backdrop it runs behind the page
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSkin {
  pub plugin: String,
  pub name: String,
  /// The frozen version in effect
  pub snapshot: String,
  /// `dark` / `light`: the skin fixes the page's scheme; absent: it follows the host's
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub base: Option<String>,
  /// How much of the backdrop the surfaces let through: `veil` (default), `calm`, `frost`
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub glass: Option<String>,
  /// The `--brand` token, the colour of the reveal's edge
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub brand: Option<String>,
  /// The backdrop document, read from the frozen copy
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub backdrop: Option<String>,
}

/// What a plugin card does (`WebviewMsg::PluginCard`): enable the version it offers (and make it the skin), or put
/// back what applying it changed
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginCardOp {
  Apply,
  Undo,
}
