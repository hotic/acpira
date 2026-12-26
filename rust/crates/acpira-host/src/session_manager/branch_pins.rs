//! Branch pins belong to the visible family. Keep the persisted pin on the root when possible;
//! older records can already carry pins on any number of its children.

use std::collections::{HashMap, HashSet};

use acpira_shared::transcript::{SessionCategories, SessionSummary};

/// Index of the topmost parent in the same project, category and archive. Missing parents and
/// malformed cycles stay independent, as in the list's branch renderer.
fn roots(rows: &[SessionSummary], cats: &SessionCategories) -> Vec<usize> {
  let ids: HashMap<_, _> = rows.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
  let mut roots = vec![None; rows.len()];
  let mut seen = vec![false; rows.len()];
  let mut path = Vec::new();
  for start in 0..rows.len() {
    if seen[start] { continue; }
    let mut at = start;
    let root = loop {
      // A completed path has a cached root; an unfinished or cyclic one has none.
      if seen[at] { break roots[at]; }
      seen[at] = true;
      path.push(at);
      let s = &rows[at];
      let Some(&parent) = s.branch_of.as_deref().and_then(|id| ids.get(id)) else { break Some(at) };
      let p = &rows[parent];
      if s.archived.unwrap_or(false) != p.archived.unwrap_or(false) || s.category != p.category || cats.project_of(&s.cwd) != cats.project_of(&p.cwd) {
        break Some(at);
      }
      at = parent;
    };
    for i in path.drain(..) { roots[i] = root; }
  }
  roots.into_iter().enumerate().map(|(i, root)| root.unwrap_or(i)).collect()
}

/// Apply inherited pins only to outgoing summaries. Reading the list never rewrites a record.
pub(super) fn apply(rows: &mut [SessionSummary], cats: &SessionCategories) {
  let roots = roots(rows, cats);
  let pins: HashSet<_> = rows.iter().zip(&roots).filter(|(s, _)| s.pinned == Some(true)).map(|(_, &root)| root).collect();
  for (s, root) in rows.iter_mut().zip(roots) {
    if pins.contains(&root) { s.pinned = Some(true); }
  }
}

/// Resolve once, before routing each actual record edit to its owner. Filing and pinning are
/// exclusive: a filed family leaves its category together. An unpin clears all legacy pins.
pub(super) fn targets(rows: &[SessionSummary], cats: &SessionCategories, id: &str, pin: bool) -> Vec<String> {
  let Some(i) = rows.iter().position(|s| s.id == id) else { return vec![id.to_owned()] };
  let roots = roots(rows, cats);
  let root = roots[i];
  if pin && rows[root].category.is_none() { return vec![rows[root].id.clone()]; }
  rows.iter().zip(roots).filter(|(s, r)| *r == root && s.pinned.unwrap_or(false) != pin).map(|(s, _)| s.id.clone()).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn legacy_branch_pins_lift_the_family_and_clear_only_its_stored_pins() {
    let row = |id: &str, parent: Option<&str>| -> SessionSummary {
      serde_json::from_value(serde_json::json!({ "id": id, "branchOf": parent, "title": id, "agent": "codex", "cwd": "/work", "updatedAt": "now" })).unwrap()
    };
    let cats = SessionCategories::default();
    let mut rows = vec![row("grandchild", Some("child")), row("child", Some("root")), row("root", None), row("archived", Some("root")), row("orphan", Some("removed"))];
    rows[1].pinned = Some(true);
    rows[3].archived = Some(true);
    let mut visible = rows.clone();
    apply(&mut visible, &cats);
    assert_eq!(visible.iter().filter(|s| s.pinned == Some(true)).map(|s| s.id.as_str()).collect::<Vec<_>>(), ["grandchild", "child", "root"]);
    assert_eq!(targets(&rows, &cats, "grandchild", true), ["root"]);
    assert_eq!(targets(&rows, &cats, "root", false), ["child"]);
    rows[2].pinned = Some(true);
    assert_eq!(targets(&rows, &cats, "grandchild", false), ["child", "root"]);
  }
}
