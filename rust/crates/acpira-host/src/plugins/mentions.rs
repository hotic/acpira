//! Live `@` mention sources pushed by resident plugin processes (`mentions/set`).
//!
//! Memory-only and scoped to the publishing plugin's active snapshot hash, cleared automatically when that process
//! stops, is superseded, is disabled, or enters safe mode (exact same lifecycle as `rows/set` and `accounts/set`).

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use acpira_shared::plugins::{PluginMentionItem, PluginMentionSource, ROW_ICONS};
use acpira_shared::transcript::Draft;

const MAX_SOURCES_PER_PLUGIN: usize = 16;
const MAX_ITEMS_PER_SOURCE: usize = 64;
const MAX_ALIASES_PER_SOURCE: usize = 8;
const MAX_DRAFTS_TOTAL_BYTES: usize = 256 * 1024;

fn clamp_line(s: &str, max_chars: usize) -> String {
  s.trim().chars().filter(|c| !c.is_control()).take(max_chars).collect()
}

fn clamp_multiline(s: &str, max_chars: usize) -> String {
  s.trim()
    .chars()
    .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
    .take(max_chars)
    .collect()
}

fn valid_id(raw: &str) -> Option<String> {
  let s = clamp_line(raw, 64);
  if s.is_empty() || s.contains(':') || s.chars().any(char::is_whitespace) {
    return None;
  }
  Some(s)
}

fn valid_alias(raw: &str) -> Option<String> {
  let s = clamp_line(raw, 32).to_ascii_lowercase();
  if s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
    return None;
  }
  Some(s)
}

fn valid_icon(raw: Option<&Value>) -> Option<String> {
  let icon = raw?.as_str()?.trim();
  ROW_ICONS.contains(&icon).then(|| icon.to_owned())
}

fn draft_bytes(d: &Draft) -> usize {
  match d {
    Draft::Image { data, .. } => data.len(),
    Draft::Text { text, .. } => text.len(),
    Draft::File { data, .. } => data.as_ref().map_or(0, String::len),
    Draft::Selection { text, .. } => text.len(),
    Draft::Quote { text, comment } => text.len() + comment.as_ref().map_or(0, String::len),
  }
}

fn parse_item(raw: &Value, total_bytes: &mut usize) -> Result<Option<PluginMentionItem>, String> {
  let Some(obj) = raw.as_object() else { return Ok(None) };
  let Some(id) = obj.get("id").and_then(Value::as_str).map(|s| clamp_line(s, 128)).filter(|s| !s.is_empty()) else {
    return Ok(None);
  };
  let Some(label) = obj.get("label").and_then(Value::as_str).map(|s| clamp_line(s, 120)).filter(|s| !s.is_empty()) else {
    return Ok(None);
  };
  let detail = obj.get("detail").and_then(Value::as_str).map(|s| clamp_line(s, 160)).filter(|s| !s.is_empty());
  let preview = obj.get("preview").and_then(Value::as_str).map(|s| clamp_multiline(s, 1000)).filter(|s| !s.is_empty());
  let icon = valid_icon(obj.get("icon"));
  let draft = match obj.get("draft").filter(|v| !v.is_null()) {
    Some(v) => {
      let d: Draft = serde_json::from_value(v.clone()).map_err(|e| format!("item `{id}` draft: {e}"))?;
      *total_bytes += draft_bytes(&d);
      if *total_bytes > MAX_DRAFTS_TOTAL_BYTES {
        return Err("`mentions/set` embedded item drafts exceed 256 KB; use `resolveMethod` for large payloads".into());
      }
      Some(d)
    }
    None => None,
  };
  Ok(Some(PluginMentionItem { id, label, detail, preview, icon, draft }))
}

/// Validate and cap the sources supplied by a plugin's `mentions/set` request
pub(crate) fn parse_mention_sources(
  plugin: &str,
  plugin_name: &str,
  raw: &[Value],
  declared_methods: &[String],
) -> Result<Vec<PluginMentionSource>, String> {
  let has_method = |name: &str| declared_methods.iter().any(|m| m == name);
  let mut out = Vec::with_capacity(raw.len().min(MAX_SOURCES_PER_PLUGIN));
  let mut seen_ids = HashSet::new();
  let mut total_bytes = 0usize;

  for entry in raw.iter().take(MAX_SOURCES_PER_PLUGIN) {
    let obj = entry.as_object().ok_or("each mention source must be an object")?;
    let id = obj
      .get("id")
      .and_then(Value::as_str)
      .and_then(valid_id)
      .ok_or("each mention source needs a non-empty `id` without whitespace or `:`")?;
    if !seen_ids.insert(id.clone()) {
      return Err(format!("duplicate mention source id `{id}`"));
    }
    let label = obj
      .get("label")
      .and_then(Value::as_str)
      .map(|s| clamp_line(s, 48))
      .filter(|s| !s.is_empty())
      .ok_or_else(|| format!("mention source `{id}` needs a non-empty `label`"))?;
    let description = obj.get("description").and_then(Value::as_str).map(|s| clamp_line(s, 120)).filter(|s| !s.is_empty());
    let icon = valid_icon(obj.get("icon"));
    let mut aliases = Vec::new();
    if let Some(list) = obj.get("aliases").and_then(Value::as_array) {
      for a in list.iter().take(MAX_ALIASES_PER_SOURCE) {
        if let Some(alias) = a.as_str().and_then(valid_alias)
          && !aliases.contains(&alias)
        {
          aliases.push(alias);
        }
      }
    }
    let search_method = match obj.get("searchMethod").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
      Some(m) => {
        if !has_method(m) {
          return Err(format!("mention source `{id}`: `searchMethod` `{m}` is not declared in runtime.methods"));
        }
        Some(m.to_owned())
      }
      None => None,
    };
    let resolve_method = match obj.get("resolveMethod").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
      Some(m) => {
        if !has_method(m) {
          return Err(format!("mention source `{id}`: `resolveMethod` `{m}` is not declared in runtime.methods"));
        }
        Some(m.to_owned())
      }
      None => None,
    };
    let mut items = Vec::new();
    if let Some(list) = obj.get("items").and_then(Value::as_array) {
      for item in list.iter().take(MAX_ITEMS_PER_SOURCE) {
        if let Some(parsed) = parse_item(item, &mut total_bytes)? {
          items.push(parsed);
        }
      }
    }
    if items.is_empty() && search_method.is_none() {
      return Err(format!("mention source `{id}` needs `items` or `searchMethod`"));
    }
    out.push(PluginMentionSource {
      plugin: plugin.to_owned(),
      plugin_name: (!plugin_name.is_empty()).then(|| plugin_name.to_owned()),
      id,
      label,
      description,
      icon,
      aliases,
      items,
      search_method,
      resolve_method,
    });
  }
  Ok(out)
}

/// Memory-only store of active `@` mention sources across running plugins
#[derive(Default)]
pub struct PluginMentions {
  /// plugin id -> (snapshot hash, sanitized sources)
  sources: parking_lot::RwLock<BTreeMap<String, (String, Vec<PluginMentionSource>)>>,
}

impl PluginMentions {
  /// Replace a plugin's mention sources; returns how many sources were stored
  pub fn set_sources(&self, plugin: &str, hash: &str, list: Vec<PluginMentionSource>) -> usize {
    let count = list.len();
    let mut map = self.sources.write();
    if list.is_empty() {
      map.remove(plugin);
    } else {
      map.insert(plugin.to_owned(), (hash.to_owned(), list));
    }
    count
  }

  /// All active mention sources across plugins in plugin load order (unlisted plugins follow in id order)
  pub fn all_sources(&self, order: &[String]) -> Vec<PluginMentionSource> {
    let map = self.sources.read();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in order {
      if let Some((_, list)) = map.get(id)
        && seen.insert(id.as_str())
      {
        out.extend(list.iter().cloned());
      }
    }
    for (id, (_, list)) in map.iter() {
      if seen.insert(id.as_str()) {
        out.extend(list.iter().cloned());
      }
    }
    out
  }

  /// Drop mention sources published by `plugin` (unless replaced by `unless_from` hash); returns true when changed
  pub fn drop_plugin(&self, plugin: &str, unless_from: Option<&str>) -> bool {
    let mut map = self.sources.write();
    match map.get(plugin) {
      Some((h, _)) if unless_from.is_some_and(|keep| h == keep) => false,
      Some(_) => {
        map.remove(plugin);
        true
      }
      None => false,
    }
  }

  /// Retain only mention sources whose plugin is still in `keep`; returns true when changed
  pub fn retain_plugins(&self, keep: &impl Fn(&str) -> bool) -> bool {
    let mut map = self.sources.write();
    let before = map.len();
    map.retain(|id, _| keep(id));
    map.len() != before
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn parse_validates_methods_icons_aliases_and_payloads() {
    let methods = vec!["mentions.search".to_string(), "mentions.resolve".to_string()];
    let raw = vec![json!({
      "id": "issues",
      "label": "Issues",
      "description": "Open repository issues",
      "icon": "circle-dot",
      "aliases": ["Issue", "i", "bad alias!"],
      "searchMethod": "mentions.search",
      "resolveMethod": "mentions.resolve",
      "items": [
        {
          "id": "ISS-42",
          "label": "ISS-42",
          "detail": "Fix drag preview",
          "preview": "Line 1\nLine 2",
          "icon": "sparkles",
          "draft": {
            "kind": "text",
            "name": "ISS-42",
            "text": "Issue description",
            "context": { "sourceId": "plugin:tracker:issues", "sourceName": "Issues" }
          }
        },
        { "id": "ISS-43", "label": "ISS-43", "icon": "not-a-valid-icon" }
      ]
    })];
    let parsed = parse_mention_sources("tracker", "Issue Tracker", &raw, &methods).unwrap();
    assert_eq!(parsed.len(), 1);
    let src = &parsed[0];
    assert_eq!(src.plugin, "tracker");
    assert_eq!(src.plugin_name.as_deref(), Some("Issue Tracker"));
    assert_eq!(src.icon.as_deref(), Some("circle-dot"));
    assert_eq!(src.aliases, vec!["issue", "i"]);
    assert_eq!(src.items.len(), 2);
    assert_eq!(src.items[0].icon.as_deref(), Some("sparkles"));
    assert!(src.items[0].draft.is_some());
    assert_eq!(src.items[1].icon, None);

    // Undeclared searchMethod is rejected
    let bad = vec![json!({ "id": "x", "label": "X", "searchMethod": "secret" })];
    assert!(parse_mention_sources("tracker", "Issue Tracker", &bad, &methods).is_err());

    // Source without items or searchMethod is rejected
    let empty = vec![json!({ "id": "x", "label": "X" })];
    assert!(parse_mention_sources("tracker", "Issue Tracker", &empty, &methods).is_err());
  }

  #[test]
  fn store_respects_order_and_drops_by_snapshot_hash() {
    let store = PluginMentions::default();
    let mk = |plugin: &str, id: &str| {
      parse_mention_sources(plugin, plugin, &[json!({ "id": id, "label": id, "items": [{ "id": "1", "label": "One" }] })], &[]).unwrap()
    };
    assert_eq!(store.set_sources("a", "h1", mk("a", "issues")), 1);
    assert_eq!(store.set_sources("b", "h1", mk("b", "notes")), 1);
    let ordered: Vec<_> = store.all_sources(&["b".into(), "a".into()]).into_iter().map(|s| s.plugin).collect();
    assert_eq!(ordered, vec!["b", "a"]);

    // Dropping with matching hash preserves replaced sources
    assert!(!store.drop_plugin("a", Some("h1")));
    assert!(store.drop_plugin("a", Some("h2")));
    assert_eq!(store.all_sources(&[]).len(), 1);

    // Retain clears removed plugins
    assert!(store.retain_plugins(&|p| p != "b"));
    assert!(store.all_sources(&[]).is_empty());
  }
}
