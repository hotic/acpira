//! Advisory per-turn detector for consecutive identical tool calls: canonicalizes JSON arguments by recursively
//! sorting object keys, ignores bookkeeping updates (`todo`, `get_goal`, `create_goal`, `update_goal`), resets on
//! state-observing waits (`job`, `question`, `exit_plan`) or user steering, and appends an escalating notice to the
//! model's tool result at 3, 5 and 8 consecutive identical calls so a looping model changes strategy instead of burning
//! steps

use serde_json::{Map, Value};

use crate::{goal, tools};

const THRESHOLDS: [usize; 3] = [3, 5, 8];
const PREVIEW_BYTES: usize = 500;

#[derive(Default)]
pub(super) struct RepeatGuard {
  last_key: Option<String>,
  count: usize,
}

impl RepeatGuard {
  pub(super) fn reset(&mut self) {
    self.last_key = None;
    self.count = 0;
  }

  /// Observe one settled tool call and return an advisory notice when consecutive repeats hit a threshold
  pub(super) fn observe(&mut self, tool_name: &str, arguments: &Value, is_error: bool) -> Option<String> {
    if !is_error && matches!(tool_name, tools::JOB | tools::QUESTION | tools::EXIT_PLAN) {
      self.reset();
      return None;
    }
    if tool_name == tools::TODO || goal::is_tool(tool_name) {
      return None;
    }
    let canonical = canonical_json(arguments);
    let key = format!("{tool_name}\0{canonical}");
    if self.last_key.as_deref() == Some(key.as_str()) {
      self.count += 1;
    } else {
      self.last_key = Some(key);
      self.count = 1;
    }
    if !THRESHOLDS.contains(&self.count) {
      return None;
    }
    if self.count == THRESHOLDS[0] {
      Some(
        "[Notice: You have repeated the exact same tool call with identical arguments. \
         Carefully inspect the previous result before calling again: if the task is not complete, \
         try a different approach or different arguments instead of repeating the call.]"
          .to_owned(),
      )
    } else {
      let preview = preview_args(&canonical, PREVIEW_BYTES);
      Some(format!(
        "[Notice: Repeated tool call detected (tool: {tool_name}, consecutive calls: {}, arguments: {preview}). \
         The repeated calls are not making progress. Do not call this tool with these exact arguments again: \
         inspect the latest result and choose a different action, different arguments, or finish the task.]",
        self.count
      ))
    }
  }
}

/// Deep key-sorted JSON serialization so objects differing only in key order match identically
fn canonical_json(value: &Value) -> String {
  sort_value(value).to_string()
}

fn sort_value(value: &Value) -> Value {
  match value {
    Value::Array(items) => Value::Array(items.iter().map(sort_value).collect()),
    Value::Object(map) => {
      // `serde_json::Map` preserves insertion order when `preserve_order` is active, so sort keys explicitly
      let mut keys: Vec<&String> = map.keys().collect();
      keys.sort();
      let mut sorted = Map::with_capacity(map.len());
      for k in keys {
        if let Some(v) = map.get(k) {
          sorted.insert(k.clone(), sort_value(v));
        }
      }
      Value::Object(sorted)
    }
    other => other.clone(),
  }
}

fn preview_args(canonical: &str, max_bytes: usize) -> String {
  if canonical.len() <= max_bytes {
    return canonical.to_owned();
  }
  let head = crate::budget::cut(canonical, max_bytes);
  format!("{head}… (+{} more bytes)", canonical.len().saturating_sub(head.len()))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn detects_repeated_calls_across_key_orders_and_ignores_bookkeeping() {
    let mut g = RepeatGuard::default();
    assert!(g.observe("read", &json!({ "path": "a.rs", "offset": 1 }), false).is_none());
    assert!(g.observe("read", &json!({ "offset": 1, "path": "a.rs" }), false).is_none());
    // Bookkeeping updates between repeated calls must not hide a loop
    assert!(g.observe("todo", &json!({ "todos": [] }), false).is_none());
    assert!(g.observe("update_goal", &json!({ "status": "active" }), false).is_none());
    let third = g.observe("read", &json!({ "path": "a.rs", "offset": 1 }), false).unwrap();
    assert!(third.contains("repeated the exact same tool call"), "{third}");
    assert!(g.observe("read", &json!({ "path": "a.rs", "offset": 1 }), false).is_none());
    let fifth = g.observe("read", &json!({ "path": "a.rs", "offset": 1 }), false).unwrap();
    assert!(fifth.contains("consecutive calls: 5") && fifth.contains("tool: read"), "{fifth}");
  }

  #[test]
  fn resets_after_state_observing_waits_and_caps_argument_preview() {
    let mut g = RepeatGuard::default();
    assert!(g.observe("bash", &json!({ "command": "ls" }), false).is_none());
    assert!(g.observe("bash", &json!({ "command": "ls" }), false).is_none());
    // A successful job poll observes changing external state and restarts the chain
    assert!(g.observe("job", &json!({ "id": "j1" }), false).is_none());
    assert!(g.observe("bash", &json!({ "command": "ls" }), false).is_none());
    assert!(g.observe("bash", &json!({ "command": "ls" }), false).is_none());
    assert!(g.observe("bash", &json!({ "command": "ls" }), false).is_some());

    // A failed wait call does not reset a loop
    let mut g2 = RepeatGuard::default();
    let big = json!({ "content": "x".repeat(1200) });
    for _ in 0..4 {
      let _ = g2.observe("write", &big, true);
    }
    let fifth = g2.observe("write", &big, true).unwrap();
    assert!(fifth.contains("more bytes)") && fifth.len() < 900, "{fifth}");
  }
}
