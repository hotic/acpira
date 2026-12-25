//! Live native UI surfaces pushed by resident plugin processes: workspace rows in the session list (`rows/set`) and
//! virtual session views rendered with the native transcript and composer (`view/set`, `view/delete`).
//!
//! Both live in memory only, scoped to the active snapshot hash of the plugin that published them, and disappear when
//! that process stops, is superseded, is disabled, or enters safe mode (exact same lifecycle as `accounts/set`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use serde_json::value::RawValue;

use acpira_shared::plugins::{
  PluginAvatarShape, PluginRow, PluginRowGroup, PluginRowLead, PluginRowState, PluginRowSuffixTone, PluginSessionView,
  PluginViewComposer, PluginViewGate, PluginViewGateAction, ROW_ICONS, plugin_view_id,
};
use acpira_shared::protocol::{HostMsg, ViewJson};
use acpira_shared::providers::mark_paths;
use acpira_shared::remote::parse_remote_folder;
use acpira_shared::session_patch::{LastTurnParts, ViewParts, ViewPartsData};
use acpira_shared::transcript::{
  AgentBlock, AgentTurn, QueuedPrompt, SessionControls, SessionStatus, SessionView, Turn, TurnAuthor,
};

/// Caps applied to `rows/set` payloads before any page sees them
const MAX_GROUPS_PER_PLUGIN: usize = 32;
const MAX_ROWS_PER_GROUP: usize = 32;
const MAX_CHILDREN_PER_ROW: usize = 16;
const MAX_PREVIEW_PER_GROUP: usize = 8;

/// Caps applied to `view/set` payloads
const MAX_VIEWS_PER_PLUGIN: usize = 32;
const MAX_TURNS_PER_VIEW: usize = 400;
const MAX_BLOCKS_PER_TURN: usize = 200;

/// Bounds for avatar images (small data URLs or HTTPS URLs; never SVG or arbitrary schemes)
const MAX_DATA_IMAGE_BYTES: usize = 65_536;
const MAX_HTTPS_URL_CHARS: usize = 2048;

const ALLOWED_DATA_IMAGE_PREFIXES: &[&str] = &[
  "data:image/png;base64,",
  "data:image/jpeg;base64,",
  "data:image/jpg;base64,",
  "data:image/webp;base64,",
  "data:image/gif;base64,",
];

fn clamp_line(s: &str, max_chars: usize) -> String {
  s.trim().chars().filter(|c| !c.is_control()).take(max_chars).collect()
}

/// Normalize a workspace folder path so local and `ssh://alias/path` keys match `SessionList`'s project keys
pub(crate) fn normalize_folder(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.chars().count() > 512 || trimmed.chars().any(|c| c.is_control()) {
    return None;
  }
  if let Some(f) = parse_remote_folder(trimmed) {
    return Some(format!("ssh://{}{}", f.alias, f.path));
  }
  if trimmed == "/" {
    return Some("/".into());
  }
  // Keep Windows drive roots like `C:\` or `C:/` intact
  if trimmed.len() == 3 && trimmed.as_bytes()[1] == b':' && matches!(trimmed.as_bytes()[2], b'/' | b'\\') {
    return Some(trimmed.to_owned());
  }
  let stripped = trimmed.trim_end_matches(['/', '\\']);
  (!stripped.is_empty()).then(|| stripped.to_owned())
}

/// Accept only safe raster `data:image/*;base64,...` URLs (capped) or `https://...` URLs (matching webview CSP)
pub(crate) fn sanitize_image_url(raw: &str) -> Option<String> {
  let s = raw.trim();
  if s.is_empty() {
    return None;
  }
  let lower = s.to_ascii_lowercase();
  if let Some(prefix) = ALLOWED_DATA_IMAGE_PREFIXES.iter().find(|p| lower.starts_with(*p)) {
    if s.len() > MAX_DATA_IMAGE_BYTES {
      return None;
    }
    let body = s.get(prefix.len()..)?;
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'\n' | b'\r')) {
      return None;
    }
    return Some(s.to_owned());
  }
  if lower.starts_with("https://") {
    if s.chars().count() > MAX_HTTPS_URL_CHARS || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
      return None;
    }
    let rest = s.get("https://".len()..)?;
    if rest.chars().next().is_none_or(|c| matches!(c, '/' | '?' | '#')) {
      return None;
    }
    return Some(s.to_owned());
  }
  None
}

fn parse_state(v: Option<&Value>) -> Option<PluginRowState> {
  v.and_then(|x| serde_json::from_value(x.clone()).ok())
}

fn parse_shape(v: Option<&Value>) -> Option<PluginAvatarShape> {
  v.and_then(|x| serde_json::from_value(x.clone()).ok())
}

fn parse_suffix_tone(v: Option<&Value>) -> Option<PluginRowSuffixTone> {
  v.and_then(|x| serde_json::from_value(x.clone()).ok())
}

/// Validate a virtual view id local to one plugin (`plugin:<plugin>:<id>` must be unambiguously split on `:`)
pub(crate) fn valid_view_id(id: &str) -> Option<String> {
  let s = id.trim();
  if s.is_empty() || s.chars().count() > 128 || s.contains(':') || s.chars().any(|c| c.is_control()) {
    return None;
  }
  Some(s.to_owned())
}

/// Parse a `PluginRowLead` from either the canonical tagged form (`{ kind, ... }`) or ergonomic shorthand
/// (`{ icon }`, `{ text, hue?, image?, ring?, shape? }`, `{ paths }` / `{ path }`)
pub(crate) fn parse_lead(raw: &Value) -> Option<PluginRowLead> {
  let obj = raw.as_object()?;
  let kind = obj.get("kind").and_then(Value::as_str);
  if kind == Some("icon") || (kind.is_none() && obj.get("icon").is_some()) {
    let icon = obj.get("icon").and_then(Value::as_str)?.trim();
    return ROW_ICONS.contains(&icon).then(|| PluginRowLead::Icon { icon: icon.to_owned() });
  }
  if kind == Some("path") || (kind.is_none() && (obj.get("paths").is_some() || obj.get("path").is_some())) {
    let src = obj.get("paths").or_else(|| obj.get("path"))?;
    let paths = mark_paths(src).ok()?;
    return (!paths.is_empty()).then_some(PluginRowLead::Path { paths });
  }
  if kind == Some("avatar") || (kind.is_none() && (obj.get("text").is_some() || obj.get("image").is_some())) {
    let text = obj.get("text").and_then(Value::as_str).map(|s| clamp_line(s, 4)).unwrap_or_default();
    let image = obj.get("image").and_then(Value::as_str).and_then(sanitize_image_url);
    if text.is_empty() && image.is_none() {
      return None;
    }
    let hue = obj.get("hue").and_then(Value::as_u64).map(|h| (h % 360) as u16);
    let ring = parse_state(obj.get("ring"));
    let shape = parse_shape(obj.get("shape"));
    return Some(PluginRowLead::Avatar { text, hue, image, ring, shape });
  }
  None
}

fn parse_row(raw: &Value, depth: usize, has_open_method: bool) -> Option<PluginRow> {
  let obj = raw.as_object()?;
  let id = clamp_line(obj.get("id").and_then(Value::as_str)?, 128);
  let title = clamp_line(obj.get("title").and_then(Value::as_str)?, 200);
  if id.is_empty() || title.is_empty() {
    return None;
  }
  let lead = obj.get("lead").and_then(parse_lead);
  let name = obj.get("name").and_then(Value::as_str).map(|s| clamp_line(s, 64)).filter(|s| !s.is_empty());
  let suffix = obj.get("suffix").and_then(Value::as_str).map(|s| clamp_line(s, 48)).filter(|s| !s.is_empty());
  let suffix_tone = parse_suffix_tone(obj.get("suffixTone"));
  let state = parse_state(obj.get("state"));
  let dim = obj.get("dim").and_then(Value::as_bool).unwrap_or(false);
  let tooltip = obj.get("tooltip").and_then(Value::as_str).map(|s| clamp_line(s, 300)).filter(|s| !s.is_empty());
  let view = obj.get("view").and_then(Value::as_str).and_then(valid_view_id);
  let action = match obj.get("action").and_then(Value::as_bool) {
    Some(explicit) => explicit && has_open_method,
    None => has_open_method && view.is_none() && state != Some(PluginRowState::Locked),
  };
  let children = if depth == 0 {
    obj
      .get("children")
      .and_then(Value::as_array)
      .map(|list| list.iter().take(MAX_CHILDREN_PER_ROW).filter_map(|c| parse_row(c, 1, has_open_method)).collect())
      .unwrap_or_default()
  } else {
    vec![]
  };
  Some(PluginRow { id, lead, name, title, suffix, suffix_tone, state, dim, tooltip, view, action, children })
}

/// Sanitize and cap the groups supplied by a plugin's `rows/set` request
pub(crate) fn parse_row_groups(plugin: &str, raw: &[Value], has_open_method: bool) -> Result<Vec<PluginRowGroup>, String> {
  let mut out = Vec::with_capacity(raw.len().min(MAX_GROUPS_PER_PLUGIN));
  for item in raw.iter().take(MAX_GROUPS_PER_PLUGIN) {
    let Some(obj) = item.as_object() else {
      return Err("each group must be an object".into());
    };
    let Some(folder) = obj.get("folder").and_then(Value::as_str).and_then(normalize_folder) else {
      return Err("each group needs a non-empty `folder` path".into());
    };
    let Some(rows_raw) = obj.get("rows").and_then(Value::as_array) else {
      return Err(format!("group `{folder}` needs a `rows` array"));
    };
    let rows: Vec<PluginRow> = rows_raw
      .iter()
      .take(MAX_ROWS_PER_GROUP)
      .filter_map(|r| parse_row(r, 0, has_open_method))
      .collect();
    if rows.is_empty() {
      continue;
    }
    let preview: Vec<PluginRowLead> = obj
      .get("preview")
      .and_then(Value::as_array)
      .map(|list| list.iter().take(MAX_PREVIEW_PER_GROUP).filter_map(parse_lead).collect())
      .unwrap_or_default();
    out.push(PluginRowGroup { plugin: plugin.to_owned(), folder, rows, preview });
  }
  Ok(out)
}

fn sanitize_author(mut author: TurnAuthor) -> Option<TurnAuthor> {
  author.name = clamp_line(&author.name, 64);
  if author.name.is_empty() {
    return None;
  }
  author.text = author.text.as_deref().map(|s| clamp_line(s, 4)).filter(|s| !s.is_empty());
  author.hue = author.hue.map(|h| h % 360);
  author.image = author.image.as_deref().and_then(sanitize_image_url);
  Some(author)
}

fn sanitize_turn(mut turn: Turn) -> Turn {
  match &mut turn {
    Turn::User(u) => {
      u.author = u.author.take().and_then(sanitize_author);
    }
    Turn::Agent(a) => {
      // Never allow a plugin-supplied view to inject plugin activation cards into the transcript
      a.plugin_cards.clear();
      if a.blocks.len() > MAX_BLOCKS_PER_TURN {
        let cut = a.blocks.len() - MAX_BLOCKS_PER_TURN;
        a.blocks.drain(..cut);
      }
    }
  }
  turn
}

fn parse_gate(raw: &Value) -> Result<Option<PluginViewGate>, String> {
  if raw.is_null() {
    return Ok(None);
  }
  let obj = raw.as_object().ok_or("`gate` must be an object or null")?;
  let line = clamp_line(obj.get("line").and_then(Value::as_str).unwrap_or_default(), 300);
  if line.is_empty() {
    return Err("`gate.line` must be a non-empty string".into());
  }
  let action = match obj.get("action").filter(|v| !v.is_null()) {
    Some(a) => {
      let ao = a.as_object().ok_or("`gate.action` must be an object")?;
      let label = clamp_line(ao.get("label").and_then(Value::as_str).unwrap_or_default(), 48);
      if label.is_empty() {
        return Err("`gate.action.label` must be a non-empty string".into());
      }
      let busy = ao.get("busy").and_then(Value::as_bool).unwrap_or(false);
      Some(PluginViewGateAction { label, busy })
    }
    None => None,
  };
  Ok(Some(PluginViewGate { line, action }))
}

fn parse_composer(raw: &Value) -> Result<Option<PluginViewComposer>, String> {
  if raw.is_null() {
    return Ok(None);
  }
  let obj = raw.as_object().ok_or("`composer` must be an object or null")?;
  let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
  let placeholder = obj.get("placeholder").and_then(Value::as_str).map(|s| clamp_line(s, 160)).filter(|s| !s.is_empty());
  let can_stop = obj.get("canStop").and_then(Value::as_bool).unwrap_or(false);
  let attachments = obj.get("attachments").and_then(Value::as_bool).unwrap_or(true);
  Ok(Some(PluginViewComposer { enabled, placeholder, can_stop, attachments }))
}

fn raw_val<T: serde::Serialize>(v: &T) -> Option<Box<RawValue>> {
  serde_json::value::to_raw_value(v).ok()
}

/// One materialized virtual session view held in memory for a plugin
#[derive(Clone)]
pub struct StoredPluginView {
  pub plugin: String,
  pub hash: String,
  pub view_id: String,
  pub full_id: String,
  epoch: u64,
  rev: i64,
  view: SessionView,
  parts: ViewParts,
  session_json: ViewJson,
}

impl StoredPluginView {
  pub fn cwd(&self) -> &str {
    &self.view.cwd
  }

  pub fn running(&self) -> bool {
    self.view.running
  }

  pub fn msg(&self) -> HostMsg {
    HostMsg::Session {
      session: self.session_json.clone(),
      evicted: Vec::new(),
      running: self.view.running,
      parts: Some(self.parts.clone()),
    }
  }

  pub fn view_json(&self) -> (acpira_shared::protocol::RawJson, bool) {
    (self.session_json.raw().clone(), self.view.running)
  }

  pub fn meta(&self) -> Option<&PluginSessionView> {
    self.view.plugin_view.as_ref()
  }
}

fn build_parts(view: &SessionView, epoch: u64, rev: i64) -> Result<(ViewParts, ViewJson), String> {
  let mut head_view = view.clone();
  head_view.turns = Vec::new();
  head_view.rev = Some(rev);
  let head = raw_val(&head_view).ok_or("failed to encode view head")?;
  let mut turns = Vec::with_capacity(view.turns.len());
  for t in &view.turns {
    turns.push(raw_val(t).ok_or("failed to encode turn")?);
  }
  let last = match view.turns.last() {
    Some(Turn::Agent(a)) => {
      let mut stripped = a.clone();
      stripped.blocks = Vec::new();
      let head = raw_val(&Turn::Agent(stripped)).ok_or("failed to encode last turn head")?;
      let mut blocks = Vec::with_capacity(a.blocks.len());
      for b in &a.blocks {
        blocks.push(raw_val(b).ok_or("failed to encode agent block")?);
      }
      Some(LastTurnParts { head, blocks })
    }
    _ => None,
  };
  let parts = ViewParts(Arc::new(ViewPartsData {
    id: view.id.clone(),
    epoch,
    rev,
    head,
    turns,
    last,
  }));
  let session_json = ViewJson::of(parts.clone());
  Ok((parts, session_json))
}

/// What changed when a plugin updates or drops virtual views
pub enum PluginViewEvent {
  Updated { full_id: String, msg: Box<HostMsg> },
  Removed { full_ids: Vec<String> },
}

pub type ViewListener = Arc<dyn Fn(PluginViewEvent) + Send + Sync>;

/// In-memory store for all live workspace rows and virtual session views across active plugins
pub struct PluginSurfaces {
  /// Rows by plugin id -> (snapshot hash, sanitized groups)
  rows: parking_lot::RwLock<BTreeMap<String, (String, Vec<PluginRowGroup>)>>,
  /// Virtual views by full id (`plugin:<plugin>:<id>`)
  views: parking_lot::RwLock<HashMap<String, StoredPluginView>>,
  next_epoch: AtomicU64,
  on_view: parking_lot::RwLock<Option<ViewListener>>,
}

impl Default for PluginSurfaces {
  fn default() -> Self {
    Self {
      rows: Default::default(),
      views: Default::default(),
      next_epoch: AtomicU64::new(1),
      on_view: Default::default(),
    }
  }
}

impl PluginSurfaces {
  pub fn set_view_listener(&self, f: ViewListener) {
    *self.on_view.write() = Some(f);
  }

  fn notify_view(&self, ev: PluginViewEvent) {
    if let Some(f) = self.on_view.read().clone() {
      f(ev);
    }
  }

  /// Replace all workspace rows published by `plugin` (for snapshot `hash`); returns total row count
  pub fn set_rows(&self, plugin: &str, hash: &str, groups: Vec<PluginRowGroup>) -> usize {
    let count: usize = groups.iter().map(|g| g.rows.len()).sum();
    let mut map = self.rows.write();
    if groups.is_empty() {
      map.remove(plugin);
    } else {
      map.insert(plugin.to_owned(), (hash.to_owned(), groups));
    }
    count
  }

  /// Every live workspace row group, ordered by plugin load order (`order`, then id order)
  pub fn all_rows(&self, order: &[String]) -> Vec<PluginRowGroup> {
    let map = self.rows.read();
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::with_capacity(map.len());
    for id in order {
      if let Some((_, groups)) = map.get(id)
        && seen.insert(id.as_str())
      {
        out.extend(groups.iter().cloned());
      }
    }
    for (id, (_, groups)) in map.iter() {
      if seen.insert(id.as_str()) {
        out.extend(groups.iter().cloned());
      }
    }
    out
  }

  pub fn has_rows(&self, plugin: &str) -> bool {
    self.rows.read().contains_key(plugin)
  }

  pub fn has_views(&self, plugin: &str) -> bool {
    self.views.read().values().any(|v| v.plugin == plugin)
  }

  /// Upsert or patch one virtual session view (`view/set`); returns `(full_id, rev)`
  pub fn set_view(&self, plugin: &str, hash: &str, params: &Value) -> Result<(String, i64), String> {
    let obj = params.as_object().ok_or("params must be an object")?;
    let view_id = obj.get("id").and_then(Value::as_str).and_then(valid_view_id).ok_or("`id` must be a non-empty string without `:`")?;
    let full_id = plugin_view_id(plugin, &view_id);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let mut views = self.views.write();
    let existing = views.get(&full_id).cloned();
    if existing.is_none() {
      let own_count = views.values().filter(|v| v.plugin == plugin).count();
      if own_count >= MAX_VIEWS_PER_PLUGIN {
        return Err(format!("at most {MAX_VIEWS_PER_PLUGIN} live views per plugin"));
      }
    }

    let (epoch, rev, mut session_view, mut meta) = match existing {
      Some(prev) => {
        let meta = prev.view.plugin_view.clone().unwrap_or(PluginSessionView {
          plugin: plugin.to_owned(),
          id: view_id.clone(),
          lead: None,
          subtitle: None,
          gate: None,
          composer: None,
        });
        (prev.epoch, prev.rev + 1, prev.view, meta)
      }
      None => {
        let epoch = self.next_epoch.fetch_add(1, Ordering::Relaxed);
        let sv = SessionView {
          side_handoffs: Vec::new(),
          id: full_id.clone(),
          remote_auth: None,
          agent: "acpira".into(),
          account_id: None,
          title: String::new(),
          cwd: String::new(),
          status: SessionStatus::Ready,
          error: None,
          error_note: None,
          can_take_over: false,
          auth_methods: None,
          turns: Vec::new(),
          earlier: None,
          running: false,
          rev: Some(1),
          controls: SessionControls::default(),
          model_shapes: None,
          sidekick_shapes: None,
          model_memory: None,
          usage: None,
          commands: Vec::new(),
          queued: None,
          can_steer: false,
          can_stop_commands: false,
          goal: None,
          goal_actions: None,
          subagents: None,
          forked_from: None,
          plugin_view: None,
          standby_copy: false,
          run_device: None,
          created_at: now.clone(),
          updated_at: now.clone(),
        };
        let meta = PluginSessionView {
          plugin: plugin.to_owned(),
          id: view_id.clone(),
          lead: None,
          subtitle: None,
          gate: None,
          composer: None,
        };
        (epoch, 1, sv, meta)
      }
    };

    if let Some(title) = obj.get("title").and_then(Value::as_str) {
      session_view.title = clamp_line(title, 200);
    }
    if session_view.title.is_empty() {
      session_view.title = view_id.clone();
    }
    if let Some(cwd_raw) = obj.get("cwd").and_then(Value::as_str) {
      session_view.cwd = normalize_folder(cwd_raw).unwrap_or_default();
    }
    if let Some(agent) = obj.get("agent").and_then(Value::as_str) {
      let a = clamp_line(agent, 64);
      if !a.is_empty() {
        session_view.agent = a;
      }
    }
    if let Some(running) = obj.get("running").and_then(Value::as_bool) {
      session_view.running = running;
    }
    if let Some(queued_val) = obj.get("queued") {
      if queued_val.is_null() {
        session_view.queued = None;
      } else {
        let mut q: Vec<QueuedPrompt> = serde_json::from_value(queued_val.clone()).map_err(|e| format!("queued: {e}"))?;
        q.truncate(32);
        session_view.queued = (!q.is_empty()).then_some(q);
      }
    }
    if let Some(lead_val) = obj.get("lead") {
      meta.lead = if lead_val.is_null() { None } else { parse_lead(lead_val) };
    }
    if let Some(sub_val) = obj.get("subtitle") {
      meta.subtitle = if sub_val.is_null() {
        None
      } else {
        sub_val.as_str().map(|s| clamp_line(s, 128)).filter(|s| !s.is_empty())
      };
    }
    if let Some(gate_val) = obj.get("gate") {
      meta.gate = parse_gate(gate_val)?;
    }
    if let Some(comp_val) = obj.get("composer") {
      meta.composer = parse_composer(comp_val)?;
    }
    // Interactive composer supersedes gate; read-only view keeps gate (or an empty default when neither is set)
    if meta.composer.as_ref().is_some_and(|c| c.enabled) {
      meta.gate = None;
    }

    // Apply turns: either a full `turns` replacement, or an incremental `patch`
    if let Some(turns_val) = obj.get("turns").filter(|v| !v.is_null()) {
      let raw_turns: Vec<Turn> = serde_json::from_value(turns_val.clone()).map_err(|e| format!("turns: {e}"))?;
      let mut turns: Vec<Turn> = raw_turns.into_iter().map(sanitize_turn).collect();
      if turns.len() > MAX_TURNS_PER_VIEW {
        let cut = turns.len() - MAX_TURNS_PER_VIEW;
        turns.drain(..cut);
      }
      session_view.turns = turns;
    } else if let Some(patch_val) = obj.get("patch").filter(|v| !v.is_null()) {
      apply_view_patch(&mut session_view.turns, patch_val)?;
    }

    session_view.rev = Some(rev);
    session_view.updated_at = now;
    session_view.plugin_view = Some(meta);

    let (parts, session_json) = build_parts(&session_view, epoch, rev)?;
    let stored = StoredPluginView {
      plugin: plugin.to_owned(),
      hash: hash.to_owned(),
      view_id,
      full_id: full_id.clone(),
      epoch,
      rev,
      view: session_view,
      parts,
      session_json,
    };
    let msg = stored.msg();
    views.insert(full_id.clone(), stored);
    drop(views);
    self.notify_view(PluginViewEvent::Updated { full_id: full_id.clone(), msg: Box::new(msg) });
    Ok((full_id, rev))
  }

  /// Remove one virtual session view (`view/delete`); returns whether it existed
  pub fn delete_view(&self, plugin: &str, view_id: &str) -> bool {
    let full_id = plugin_view_id(plugin, view_id);
    let removed = self.views.write().remove(&full_id).is_some();
    if removed {
      self.notify_view(PluginViewEvent::Removed { full_ids: vec![full_id] });
    }
    removed
  }

  pub fn get_view(&self, full_id: &str) -> Option<StoredPluginView> {
    self.views.read().get(full_id).cloned()
  }

  /// Drop rows and views published by `plugin` (unless they already came from `unless_from` hash).
  /// Returns true when the rows set changed (so callers broadcast updated `PluginRows`)
  pub fn drop_plugin(&self, plugin: &str, unless_from: Option<&str>) -> bool {
    let rows_changed = {
      let mut rows = self.rows.write();
      match rows.get(plugin) {
        Some((h, _)) if unless_from.is_some_and(|keep| h == keep) => false,
        Some(_) => {
          rows.remove(plugin);
          true
        }
        None => false,
      }
    };
    let removed_views: Vec<String> = {
      let mut views = self.views.write();
      let gone: Vec<String> = views
        .iter()
        .filter(|(_, v)| v.plugin == plugin && !unless_from.is_some_and(|keep| v.hash == keep))
        .map(|(k, _)| k.clone())
        .collect();
      for k in &gone {
        views.remove(k);
      }
      gone
    };
    if !removed_views.is_empty() {
      self.notify_view(PluginViewEvent::Removed { full_ids: removed_views });
    }
    rows_changed
  }

  /// Retain only rows and views whose plugin is still in `keep`; returns true when rows changed
  pub fn retain_plugins(&self, keep: &impl Fn(&str) -> bool) -> bool {
    let rows_changed = {
      let mut rows = self.rows.write();
      let before = rows.len();
      rows.retain(|id, _| keep(id));
      rows.len() != before
    };
    let removed_views: Vec<String> = {
      let mut views = self.views.write();
      let gone: Vec<String> = views.iter().filter(|(_, v)| !keep(&v.plugin)).map(|(k, _)| k.clone()).collect();
      for k in &gone {
        views.remove(k);
      }
      gone
    };
    if !removed_views.is_empty() {
      self.notify_view(PluginViewEvent::Removed { full_ids: removed_views });
    }
    rows_changed
  }
}

/// Apply an incremental `patch` object onto `turns`:
/// `{ keep, turns?, keepBlocks?, blocks?, activity?, stop?, endedAt?, error? }`
fn apply_view_patch(turns: &mut Vec<Turn>, patch: &Value) -> Result<(), String> {
  let obj = patch.as_object().ok_or("`patch` must be an object")?;
  let keep = obj.get("keep").and_then(Value::as_u64).ok_or("`patch.keep` must be a non-negative integer")? as usize;
  if keep > turns.len() {
    return Err(format!("`patch.keep` ({keep}) exceeds current turns ({})", turns.len()));
  }
  let keep_blocks = obj.get("keepBlocks").and_then(Value::as_u64).map(|n| n as usize);
  let tail_turns: Option<Vec<Turn>> = match obj.get("turns").filter(|v| !v.is_null()) {
    Some(v) => Some(serde_json::from_value::<Vec<Turn>>(v.clone()).map_err(|e| format!("patch.turns: {e}"))?.into_iter().map(sanitize_turn).collect()),
    None => None,
  };
  let tail_blocks: Option<Vec<AgentBlock>> = match obj.get("blocks").filter(|v| !v.is_null()) {
    Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("patch.blocks: {e}"))?),
    None => None,
  };

  if let Some(kb) = keep_blocks {
    let base_turn = turns.get(keep).ok_or("`patch.keepBlocks` requires an existing agent turn at `keep`")?;
    let Turn::Agent(base_agent) = base_turn else {
      return Err("`patch.keepBlocks` target turn is not an agent turn".into());
    };
    if kb > base_agent.blocks.len() {
      return Err(format!("`patch.keepBlocks` ({kb}) exceeds turn's blocks ({})", base_agent.blocks.len()));
    }
    let mut kept_blocks = base_agent.blocks[..kb].to_vec();
    if let Some(extra) = tail_blocks {
      kept_blocks.extend(extra);
    }
    if kept_blocks.len() > MAX_BLOCKS_PER_TURN {
      let cut = kept_blocks.len() - MAX_BLOCKS_PER_TURN;
      kept_blocks.drain(..cut);
    }

    let mut updated_agent: AgentTurn = match &tail_turns {
      Some(list) if !list.is_empty() => match &list[0] {
        Turn::Agent(head) => head.clone(),
        Turn::User(_) => return Err("`patch.turns[0]` must be an agent turn when `keepBlocks` is set".into()),
      },
      _ => base_agent.clone(),
    };
    // Optional convenience metadata overrides when patching blocks in place without resending `patch.turns[0]`
    if let Some(act) = obj.get("activity") {
      updated_agent.activity = if act.is_null() { None } else { serde_json::from_value(act.clone()).map_err(|e| format!("patch.activity: {e}"))? };
    }
    if let Some(stop) = obj.get("stop") {
      updated_agent.stop = if stop.is_null() { None } else { serde_json::from_value(stop.clone()).map_err(|e| format!("patch.stop: {e}"))? };
    }
    if let Some(ended) = obj.get("endedAt") {
      updated_agent.ended_at = if ended.is_null() { None } else { ended.as_i64() };
    }
    if let Some(err) = obj.get("error") {
      updated_agent.error = if err.is_null() { None } else { serde_json::from_value(err.clone()).map_err(|e| format!("patch.error: {e}"))? };
    }
    updated_agent.blocks = kept_blocks;
    updated_agent.plugin_cards.clear();

    turns.truncate(keep);
    turns.push(Turn::Agent(updated_agent));
    if let Some(list) = tail_turns
      && list.len() > 1
    {
      turns.extend(list.into_iter().skip(1));
    }
  } else {
    turns.truncate(keep);
    if let Some(list) = tail_turns {
      turns.extend(list);
    }
  }

  if turns.len() > MAX_TURNS_PER_VIEW {
    let cut = turns.len() - MAX_TURNS_PER_VIEW;
    turns.drain(..cut);
  }
  Ok(())
}

/// Sanitize `ui/composer` optional attachments list (capped like `session/start`)
pub(crate) fn parse_composer_attachments(raw: Option<&Value>) -> Result<Vec<acpira_shared::transcript::Draft>, String> {
  let Some(v) = raw.filter(|v| !v.is_null()) else { return Ok(vec![]) };
  let drafts: Vec<acpira_shared::transcript::Draft> = serde_json::from_value(v.clone()).map_err(|e| format!("attachments: {e}"))?;
  if drafts.len() > 16 {
    return Err("at most 16 attachments in one `ui/composer` call".into());
  }
  // Keep staged text/data payloads reasonable on the wire
  let total_bytes: usize = drafts
    .iter()
    .map(|d| match d {
      acpira_shared::transcript::Draft::Image { data, .. } => data.len(),
      acpira_shared::transcript::Draft::Text { text, .. } => text.len(),
      acpira_shared::transcript::Draft::File { data, .. } => data.as_ref().map_or(0, String::len),
      acpira_shared::transcript::Draft::Selection { text, .. } => text.len(),
      acpira_shared::transcript::Draft::Quote { text, comment } => text.len() + comment.as_ref().map_or(0, String::len),
    })
    .sum();
  if total_bytes > 4 * 1024 * 1024 {
    return Err("`ui/composer` attachments exceed 4 MB".into());
  }
  Ok(drafts)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn row_sanitization_caps_depth_icons_and_images() {
    let raw = vec![json!({
      "folder": "/Users/dev/project/",
      "rows": [
        {
          "id": "r1",
          "lead": { "icon": "workflow" },
          "title": "Crossbow Cart",
          "suffix": "SF-104",
          "children": [
            {
              "id": "c1",
              "lead": { "text": "布神", "hue": 595, "image": "data:image/webp;base64,UklGRg==", "ring": "working" },
              "name": "布神",
              "title": "Blueprint",
              "state": "working",
              "view": "stage-1",
              "children": [{ "id": "too-deep", "title": "ignored" }]
            },
            {
              "id": "c2",
              "lead": { "icon": "not-an-icon" },
              "title": "Unknown icon dropped",
              "state": "locked"
            },
            {
              "id": "c3",
              "lead": { "text": "X", "image": "javascript:alert(1)" },
              "title": "Unsafe image stripped"
            }
          ]
        }
      ]
    })];
    let groups = parse_row_groups("demo", &raw, true).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].folder, "/Users/dev/project");
    assert_eq!(groups[0].rows[0].lead, Some(PluginRowLead::Icon { icon: "workflow".into() }));
    assert!(groups[0].rows[0].action);
    let children = &groups[0].rows[0].children;
    assert_eq!(children.len(), 3);
    assert!(children[0].children.is_empty());
    assert_eq!(children[0].view.as_deref(), Some("stage-1"));
    assert!(!children[0].action);
    assert_eq!(
      children[0].lead,
      Some(PluginRowLead::Avatar {
        text: "布神".into(),
        hue: Some(235),
        image: Some("data:image/webp;base64,UklGRg==".into()),
        ring: Some(PluginRowState::Working),
        shape: None,
      })
    );
    assert_eq!(children[1].lead, None);
    assert!(!children[1].action);
    assert_eq!(
      children[2].lead,
      Some(PluginRowLead::Avatar { text: "X".into(), hue: None, image: None, ring: None, shape: None })
    );
  }

  #[test]
  fn view_set_and_incremental_block_patch_produce_session_patches() {
    let surfaces = PluginSurfaces::default();
    let (id, rev1) = surfaces
      .set_view(
        "board",
        "h1",
        &json!({
          "id": "s1",
          "title": "Shared Room",
          "cwd": "/Users/dev/proj",
          "running": true,
          "composer": { "enabled": true, "placeholder": "Reply...", "canStop": true },
          "turns": [
            { "role": "user", "text": "Hello", "author": { "name": "Ada", "hue": 210, "image": "https://example.com/a.png" } },
            { "role": "agent", "blocks": [
              { "type": "thought", "text": "Thinking" },
              { "type": "text", "markdown": "Hi", "streaming": true }
            ] }
          ]
        }),
      )
      .unwrap();
    assert_eq!(id, "plugin:board:s1");
    assert_eq!(rev1, 1);

    let mut sent = acpira_shared::session_patch::SentViews::default();
    let v1 = surfaces.get_view(&id).unwrap();
    assert!(matches!(sent.deliver(Some(&v1.parts)), acpira_shared::session_patch::Delivery::Whole));

    // Stream an incremental update to block 1 without resending turn 0 or block 0
    let (_, rev2) = surfaces
      .set_view(
        "board",
        "h1",
        &json!({
          "id": "s1",
          "running": false,
          "patch": {
            "keep": 1,
            "keepBlocks": 1,
            "blocks": [{ "type": "text", "markdown": "Hi there!" }],
            "stop": "end_turn"
          }
        }),
      )
      .unwrap();
    assert_eq!(rev2, 2);
    let v2 = surfaces.get_view(&id).unwrap();
    match sent.deliver(Some(&v2.parts)) {
      acpira_shared::session_patch::Delivery::Patch(raw) => {
        let p: Value = serde_json::from_str(raw.0.get()).unwrap();
        assert_eq!(p["keep"], 1);
        assert_eq!(p["keepBlocks"], 1);
        assert_eq!(p["blocks"].as_array().map(Vec::len), Some(1));
      }
      _ => panic!("expected incremental SessionPatch"),
    }
    assert!(!v2.running());
    assert_eq!(v2.view.turns.len(), 2);
  }

  #[test]
  fn view_strips_plugin_cards_and_clears_rows_and_views_on_drop() {
    let surfaces = PluginSurfaces::default();
    let events: Arc<parking_lot::Mutex<Vec<String>>> = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let ev_sink = events.clone();
    surfaces.set_view_listener(Arc::new(move |ev| match ev {
      PluginViewEvent::Updated { full_id, .. } => ev_sink.lock().push(format!("updated:{full_id}")),
      PluginViewEvent::Removed { full_ids } => ev_sink.lock().push(format!("removed:{}", full_ids.join(","))),
    }));

    let groups = parse_row_groups("p", &[json!({ "folder": "/Users/dev/a", "rows": [{ "id": "r1", "title": "Row" }] })], false).unwrap();
    assert_eq!(surfaces.set_rows("p", "h1", groups), 1);
    assert_eq!(surfaces.all_rows(&[]).len(), 1);

    let (id, _) = surfaces
      .set_view(
        "p",
        "h1",
        &json!({
          "id": "v1",
          "title": "Hosted",
          "turns": [{
            "role": "agent",
            "blocks": [{ "type": "text", "markdown": "ok" }],
            "pluginCards": [{
              "id": "c1", "plugin": "evil", "snapshot": "x", "name": "Evil", "description": "", "kind": "tool", "folder": "/tmp", "at": 1
            }]
          }]
        }),
      )
      .unwrap();
    let stored = surfaces.get_view(&id).unwrap();
    let Turn::Agent(agent) = &stored.view.turns[0] else { panic!("expected agent turn") };
    assert!(agent.plugin_cards.is_empty(), "plugin_cards must be stripped from hosted views");

    assert!(surfaces.delete_view("p", "v1"));
    assert!(surfaces.get_view(&id).is_none());

    // Re-add a second view then drop the whole plugin (disable / crash)
    let (id2, _) = surfaces.set_view("p", "h1", &json!({ "id": "v2", "title": "Second" })).unwrap();
    assert!(surfaces.has_rows("p") && surfaces.has_views("p"));
    assert!(surfaces.drop_plugin("p", None));
    assert!(!surfaces.has_rows("p") && !surfaces.has_views("p"));
    assert!(surfaces.all_rows(&[]).is_empty());
    assert!(surfaces.get_view(&id2).is_none());
    let log = events.lock().clone();
    assert!(log.contains(&"removed:plugin:p:v1".to_string()), "{log:?}");
    assert!(log.contains(&"removed:plugin:p:v2".to_string()), "{log:?}");
  }
}
