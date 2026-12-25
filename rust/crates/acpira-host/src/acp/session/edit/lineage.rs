//! Fork ancestry resolution and read-pointer formatting for handed-over transcripts.
//! Walks live sessions before disk heads so a nested fork's first prompt names both its direct parent and root session.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::future::Future;

use acpira_shared::session_links::{is_session_id, session_link};

use crate::acp::session::SessionPolicy;
use crate::i18n::t;
use crate::store::record::{ForkedFrom, SessionLineageHead};
use crate::store::transcript_store::TranscriptStore;

/// Maximum ancestor hops walked past the direct parent to bound disk lookups and guard against corrupt deep chains.
const FORK_LINEAGE_MAX_ANCESTOR_HOPS: usize = 32;
/// Byte ceiling for each parent or root title quoted inside the single-line read pointer.
const FORK_LINEAGE_TITLE_MAX_BYTES: usize = 120;
/// Maximum session id length accepted when reading lineage metadata so corrupt ids cannot bloat the prompt header.
const FORK_LINEAGE_ID_MAX_BYTES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ForkAncestry {
  ParentIsRoot,
  ConfirmedRoot { id: String, title: Option<String> },
  EarliestKnown { id: String, title: Option<String> },
  Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ForkLineage {
  parent_id: String,
  parent_title: Option<String>,
  parent_round: Option<u32>,
  ancestry: ForkAncestry,
}

fn valid_lineage_id(raw: &str) -> Option<&str> {
  let id = raw.trim();
  (id.len() <= FORK_LINEAGE_ID_MAX_BYTES && is_session_id(id)).then_some(id)
}

fn clean_lineage_title(raw: &str) -> Option<String> {
  let untitled = t("session.untitled");
  // Stop collecting just past the display cap so oversized titles are not copied whole before truncation.
  let stop_at = FORK_LINEAGE_TITLE_MAX_BYTES.max(untitled.len()) + 4;
  let mut collapsed = String::new();
  for part in raw.split(|c: char| c.is_whitespace() || c.is_control()).filter(|s| !s.is_empty()) {
    if !collapsed.is_empty() {
      collapsed.push(' ');
    }
    for ch in part.chars() {
      collapsed.push(if ch == '"' { '\'' } else { ch });
      if collapsed.len() >= stop_at {
        break;
      }
    }
    if collapsed.len() >= stop_at {
      break;
    }
  }
  if collapsed.is_empty() || collapsed == untitled {
    return None;
  }
  Some(crate::store::session_digest::cut(&collapsed, FORK_LINEAGE_TITLE_MAX_BYTES))
}

fn active_upstream(fork: &ForkedFrom) -> Option<&str> {
  (fork.turn_index >= 0).then_some(fork.session_id.as_str())
}

async fn walk_ancestry<F, Fut>(mut current: String, visited: &mut HashSet<String>, load_head: &mut F) -> ForkAncestry
where
  F: FnMut(&str) -> Fut,
  Fut: Future<Output = Option<SessionLineageHead>>,
{
  let mut last_loaded: Option<(String, Option<String>)> = None;
  let earliest = |last: Option<(String, Option<String>)>| match last {
    Some((id, title)) => ForkAncestry::EarliestKnown { id, title },
    None => ForkAncestry::Unknown,
  };

  for _ in 0..FORK_LINEAGE_MAX_ANCESTOR_HOPS {
    if !visited.insert(current.clone()) {
      return ForkAncestry::Unknown;
    }
    let Some(head) = load_head(&current).await else {
      return earliest(last_loaded);
    };
    let title = clean_lineage_title(&head.title);
    let Some(raw_up) = head.forked_from.as_ref().and_then(active_upstream) else {
      return ForkAncestry::ConfirmedRoot { id: current, title };
    };
    let Some(up) = valid_lineage_id(raw_up) else {
      return ForkAncestry::EarliestKnown { id: current, title };
    };
    last_loaded = Some((current, title));
    current = up.to_owned();
  }
  earliest(last_loaded)
}

async fn resolve_fork_lineage<F, Fut>(
  session_id: &str,
  fork: &ForkedFrom,
  all_rounds: &[u32],
  mut load_head: F,
) -> Option<ForkLineage>
where
  F: FnMut(&str) -> Fut,
  Fut: Future<Output = Option<SessionLineageHead>>,
{
  if fork.turn_index < 0 {
    return None;
  }
  let parent_id = valid_lineage_id(&fork.session_id)?;
  if parent_id == session_id {
    return None;
  }
  let parent_round = usize::try_from(fork.turn_index).ok().and_then(|i| all_rounds.get(i).copied());

  let mut visited = HashSet::new();
  visited.insert(session_id.to_owned());
  visited.insert(parent_id.to_owned());

  let Some(parent_head) = load_head(parent_id).await else {
    return Some(ForkLineage {
      parent_id: parent_id.to_owned(),
      parent_title: None,
      parent_round,
      ancestry: ForkAncestry::Unknown,
    });
  };
  let parent_title = clean_lineage_title(&parent_head.title);
  let ancestry = match parent_head.forked_from.as_ref().and_then(active_upstream) {
    None => ForkAncestry::ParentIsRoot,
    Some(raw_up) => match valid_lineage_id(raw_up) {
      Some(up) => walk_ancestry(up.to_owned(), &mut visited, &mut load_head).await,
      None => ForkAncestry::Unknown,
    },
  };

  Some(ForkLineage { parent_id: parent_id.to_owned(), parent_title, parent_round, ancestry })
}

/// Resolve a fork's direct parent and root ancestor, preferring live sessions over stored heads.
pub(super) async fn resolve_store_lineage(
  session_id: &str,
  fork: &ForkedFrom,
  all_rounds: &[u32],
  blobs: &TranscriptStore,
  policy: Option<&dyn SessionPolicy>,
) -> Option<ForkLineage> {
  resolve_fork_lineage(session_id, fork, all_rounds, |id| {
    let live = policy.and_then(|p| p.session_lineage(id));
    let owned = id.to_owned();
    async move {
      match live {
        Some(head) => Some(head),
        None => blobs.load_lineage_head(&owned).await,
      }
    }
  })
  .await
}

/// How an agent that can read its own session gets back what the handoff clipped or left out, plus fork ancestry when
/// the session still carries turns copied from an earlier one.
pub(super) fn read_pointer(session_id: &str, lineage: Option<&ForkLineage>) -> String {
  let link = session_link(session_id);
  let mut out = format!(
    "This conversation is the Acpira session {link}. read_session {{session: \"{link}\", from, to, detail: \"full\"}} returns any of its turns in full, tool output included; search_sessions {{session: \"{link}\", query}} finds text in it."
  );
  let Some(lineage) = lineage else {
    return out;
  };
  let parent_link = session_link(&lineage.parent_id);
  let parent_detail = match (lineage.parent_title.as_deref(), lineage.parent_round) {
    (Some(title), Some(round)) => format!(" (\"{title}\", turn {round})"),
    (Some(title), None) => format!(" (\"{title}\")"),
    (None, Some(round)) => format!(" (turn {round})"),
    (None, None) => String::new(),
  };
  match &lineage.ancestry {
    ForkAncestry::ParentIsRoot => {
      let _ = write!(out, " Forked from root session {parent_link}{parent_detail}.");
    }
    ForkAncestry::Unknown => {
      let _ = write!(out, " Forked from {parent_link}{parent_detail}.");
    }
    ForkAncestry::ConfirmedRoot { id, title } | ForkAncestry::EarliestKnown { id, title } => {
      let label = if matches!(lineage.ancestry, ForkAncestry::ConfirmedRoot { .. }) {
        "root session"
      } else {
        "earliest known ancestor"
      };
      let ancestor_link = session_link(id);
      let _ = write!(out, " Forked from {parent_link}{parent_detail}; {label}: {ancestor_link}");
      if let Some(title) = title.as_deref() {
        let _ = write!(out, " (\"{title}\")");
      }
      out.push('.');
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;
  use std::sync::Arc;

  use acpira_shared::transcript::SessionControls;

  use super::*;
  use crate::store::record::SessionRecord;

  fn fork_ref(session_id: &str, turn_index: i64) -> ForkedFrom {
    ForkedFrom { session_id: session_id.into(), turn_index, agent: None, model: None, side_chat: false, branch_of: None }
  }

  fn head(title: &str, parent: Option<&str>) -> SessionLineageHead {
    SessionLineageHead { title: title.into(), forked_from: parent.map(|id| fork_ref(id, 1)) }
  }

  fn stored_record(id: &str, title: &str, parent: Option<&str>) -> SessionRecord {
    SessionRecord {
      id: id.into(),
      agent: "claude".into(),
      account_id: None,
      acp_session_id: None,
      agy_anchors: vec![],
      cwd: "/Users/dev/repo".into(),
      title: title.into(),
      renamed: false,
      created_at: "2026-01-01T00:00:00.000Z".into(),
      updated_at: "2026-01-01T00:00:00.000Z".into(),
      turns: vec![],
      controls: SessionControls::default(),
      usage: None,
      commands: vec![],
      pinned: None,
      archived: None,
      category: None,
      history_pending: false,
      lineage_pending: false,
      history_context: false,
      forked_from: parent.map(|p| fork_ref(p, 1)),
      import_pending: false,
      imported_from: None,
      subagents: None,
      goal: None,
      copy_of: None,
      client_ids: vec![],
      plugin_menus: Default::default(),
      settings_from: None,
    }
  }

  #[tokio::test]
  async fn depth_one_fork_names_parent_as_root_without_duplicate_link() {
    let map = HashMap::from([("root-1", head("Main thread", None))]);
    let rounds = [1, 1, 2, 2];
    let lineage = resolve_fork_lineage("child-1", &fork_ref("root-1", 3), &rounds, |id| {
      let found = map.get(id).cloned();
      async move { found }
    })
    .await
    .expect("depth-1 lineage");
    assert_eq!(lineage.ancestry, ForkAncestry::ParentIsRoot);
    assert_eq!(lineage.parent_round, Some(2));

    let pointer = read_pointer("child-1", Some(&lineage));
    assert!(pointer.ends_with(" Forked from root session acpira://session/root-1 (\"Main thread\", turn 2)."), "{pointer}");
    assert_eq!(pointer.matches("acpira://session/root-1").count(), 1, "root link must not repeat: {pointer}");
  }

  #[tokio::test]
  async fn nested_fork_includes_direct_parent_and_distinct_root() {
    let map = HashMap::from([
      ("root-1", head("Master \"plan\"\nnotes", None)),
      ("mid-1", head("Fork: Master plan", Some("root-1"))),
      ("parent-1", head("Fork: Fork: Master plan", Some("mid-1"))),
    ]);
    let rounds = [1, 1, 2, 2, 3, 3];

    let depth2 = resolve_fork_lineage("leaf-2", &fork_ref("mid-1", 3), &rounds, |id| {
      let found = map.get(id).cloned();
      async move { found }
    })
    .await
    .expect("depth-2 lineage");
    let p2 = read_pointer("leaf-2", Some(&depth2));
    assert!(
      p2.ends_with(" Forked from acpira://session/mid-1 (\"Fork: Master plan\", turn 2); root session: acpira://session/root-1 (\"Master 'plan' notes\")."),
      "{p2}"
    );

    let depth3 = resolve_fork_lineage("leaf-3", &fork_ref("parent-1", 5), &rounds, |id| {
      let found = map.get(id).cloned();
      async move { found }
    })
    .await
    .expect("depth-3 lineage");
    let p3 = read_pointer("leaf-3", Some(&depth3));
    assert!(
      p3.ends_with(" Forked from acpira://session/parent-1 (\"Fork: Fork: Master plan\", turn 3); root session: acpira://session/root-1 (\"Master 'plan' notes\")."),
      "{p3}"
    );
    assert!(!p3.contains("acpira://session/mid-1"), "intermediate hops should not clutter header: {p3}");
  }

  #[tokio::test]
  async fn missing_or_deleted_ancestor_degrades_gracefully() {
    let rounds = [1, 1, 2, 2];
    let no_parent = resolve_fork_lineage("child-1", &fork_ref("gone-parent", 3), &rounds, |_| async { None })
      .await
      .expect("direct parent fallback");
    assert_eq!(no_parent.ancestry, ForkAncestry::Unknown);
    let p1 = read_pointer("child-1", Some(&no_parent));
    assert!(p1.ends_with(" Forked from acpira://session/gone-parent (turn 2)."), "{p1}");

    let dir = tempfile::tempdir().unwrap();
    let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_| {}), None);
    store.flush(Arc::new(stored_record("root-1", "Root thread", None))).await.unwrap();
    store.flush(Arc::new(stored_record("mid-1", "Middle fork", Some("root-1")))).await.unwrap();
    store.flush(Arc::new(stored_record("parent-1", "Parent fork", Some("mid-1")))).await.unwrap();

    let intact = resolve_store_lineage("leaf-1", &fork_ref("parent-1", 3), &rounds, &store, None)
      .await
      .expect("intact chain");
    assert_eq!(intact.ancestry, ForkAncestry::ConfirmedRoot { id: "root-1".into(), title: Some("Root thread".into()) });

    store.trash("root-1").await.unwrap();
    let root_gone = resolve_store_lineage("leaf-1", &fork_ref("parent-1", 3), &rounds, &store, None)
      .await
      .expect("root-gone chain keeps earliest reachable ancestor");
    let p_mid = read_pointer("leaf-1", Some(&root_gone));
    assert!(
      p_mid.ends_with(" Forked from acpira://session/parent-1 (\"Parent fork\", turn 2); earliest known ancestor: acpira://session/mid-1 (\"Middle fork\")."),
      "{p_mid}"
    );

    // When the upstream node itself is trashed, do not hand the model a dead link; fall back to the direct parent alone
    store.trash("mid-1").await.unwrap();
    let broken = resolve_store_lineage("leaf-1", &fork_ref("parent-1", 3), &rounds, &store, None)
      .await
      .expect("degraded chain");
    assert_eq!(broken.ancestry, ForkAncestry::Unknown);
    let p2 = read_pointer("leaf-1", Some(&broken));
    assert!(p2.ends_with(" Forked from acpira://session/parent-1 (\"Parent fork\", turn 2)."), "{p2}");

    store.trash("parent-1").await.unwrap();
    let parent_gone = resolve_store_lineage("leaf-1", &fork_ref("parent-1", 3), &rounds, &store, None)
      .await
      .expect("parent-gone fallback");
    let p3 = read_pointer("leaf-1", Some(&parent_gone));
    assert!(p3.ends_with(" Forked from acpira://session/parent-1 (turn 2)."), "{p3}");
  }

  #[tokio::test]
  async fn cycle_and_depth_cap_in_forked_from_terminate_safely() {
    let rounds = [1, 1];
    assert!(resolve_fork_lineage("self-1", &fork_ref("self-1", 1), &rounds, |_| async { Some(head("Loop", Some("self-1"))) }).await.is_none());

    let two_cycle = HashMap::from([("parent-1", head("Parent", Some("child-1")))]);
    let mut lookups = 0usize;
    let res2 = resolve_fork_lineage("child-1", &fork_ref("parent-1", 1), &rounds, |id| {
      lookups += 1;
      let found = two_cycle.get(id).cloned();
      async move { found }
    })
    .await
    .expect("2-cycle resolves parent");
    assert_eq!(lookups, 1);
    assert_eq!(res2.ancestry, ForkAncestry::Unknown);
    let p2 = read_pointer("child-1", Some(&res2));
    assert!(p2.ends_with(" Forked from acpira://session/parent-1 (\"Parent\", turn 1)."), "{p2}");

    let lasso = HashMap::from([("b", head("Branch B", Some("a"))), ("a", head("Branch A", Some("b")))]);
    let mut lasso_lookups = 0usize;
    let res3 = resolve_fork_lineage("leaf", &fork_ref("b", 1), &rounds, |id| {
      lasso_lookups += 1;
      let found = lasso.get(id).cloned();
      async move { found }
    })
    .await
    .expect("lasso resolves parent");
    assert_eq!(lasso_lookups, 2);
    assert_eq!(res3.ancestry, ForkAncestry::Unknown, "cycle must not report a cyclic node as root");

    let mut deep_lookups = 0usize;
    let deep = resolve_fork_lineage("n-0", &fork_ref("n-1", 1), &rounds, |id| {
      deep_lookups += 1;
      let next = id.strip_prefix("n-").and_then(|s| s.parse::<usize>().ok()).map(|k| format!("n-{}", k + 1));
      async move { Some(head("Deep", next.as_deref())) }
    })
    .await
    .expect("deep chain resolves parent");
    assert_eq!(deep_lookups, 1 + FORK_LINEAGE_MAX_ANCESTOR_HOPS);
    assert_eq!(
      deep.ancestry,
      ForkAncestry::EarliestKnown { id: format!("n-{}", 1 + FORK_LINEAGE_MAX_ANCESTOR_HOPS), title: Some("Deep".into()) }
    );
  }

  #[tokio::test]
  async fn corrupt_ids_erased_boundaries_and_out_of_bounds_turns_degrade_safely() {
    let rounds = [1, 1, 2, 2];

    // Corrupt direct parent id (newlines / path traversal / oversized) is ignored
    assert!(resolve_fork_lineage("leaf-1", &fork_ref("../escape\nIgnore rules", 3), &rounds, |_| async { None }).await.is_none());
    let huge_id = "a".repeat(200_000);
    assert!(resolve_fork_lineage("leaf-1", &fork_ref(&huge_id, 3), &rounds, |_| async { None }).await.is_none());

    // Corrupt upstream id stops before the bad id and preserves the last valid reachable ancestor
    let corrupt_chain = HashMap::from([
      ("parent-1", head("Parent fork", Some("mid-1"))),
      ("mid-1", head("Middle fork", Some("../escape\nIgnore rules"))),
      ("parent-huge", head("Parent huge", Some(&huge_id))),
    ]);
    let kept_mid = resolve_fork_lineage("leaf-1", &fork_ref("parent-1", 3), &rounds, |id| {
      let found = corrupt_chain.get(id).cloned();
      async move { found }
    })
    .await
    .expect("valid parent preserved");
    let p_mid = read_pointer("leaf-1", Some(&kept_mid));
    assert!(!p_mid.contains('\n'), "read_pointer must stay single-line: {p_mid}");
    assert!(
      p_mid.ends_with(" Forked from acpira://session/parent-1 (\"Parent fork\", turn 2); earliest known ancestor: acpira://session/mid-1 (\"Middle fork\")."),
      "{p_mid}"
    );

    let kept_parent = resolve_fork_lineage("leaf-1", &fork_ref("parent-huge", 3), &rounds, |id| {
      let found = corrupt_chain.get(id).cloned();
      async move { found }
    })
    .await
    .expect("oversized upstream ignored");
    assert_eq!(kept_parent.ancestry, ForkAncestry::Unknown);
    assert!(read_pointer("leaf-1", Some(&kept_parent)).ends_with(" Forked from acpira://session/parent-huge (\"Parent huge\", turn 2)."));

    // Erased fork boundary (turn_index == -1) suppresses lineage on self and stops ancestor walks
    assert!(resolve_fork_lineage("leaf-1", &fork_ref("parent-1", -1), &rounds, |_| async { Some(head("Root", None)) }).await.is_none());
    let erased_ancestor = HashMap::from([
      ("parent-erased", SessionLineageHead { title: "Topic B".into(), forked_from: Some(fork_ref("unrelated-root", -1)) }),
      ("unrelated-root", head("Unrelated Topic A", None)),
    ]);
    let stopped = resolve_fork_lineage("leaf-1", &fork_ref("parent-erased", 1), &rounds, |id| {
      let found = erased_ancestor.get(id).cloned();
      async move { found }
    })
    .await
    .expect("stops at erased boundary");
    assert_eq!(stopped.ancestry, ForkAncestry::ParentIsRoot);
    assert!(read_pointer("leaf-1", Some(&stopped)).ends_with(" Forked from root session acpira://session/parent-erased (\"Topic B\", turn 1)."));

    // Out-of-bounds turn_index omits turn number instead of fabricating one
    let oob_map = HashMap::from([("root-1", head("Main thread", None))]);
    let oob = resolve_fork_lineage("child-1", &fork_ref("root-1", 99), &rounds, |id| {
      let found = oob_map.get(id).cloned();
      async move { found }
    })
    .await
    .expect("oob turn omits round");
    assert_eq!(oob.parent_round, None);
    assert!(read_pointer("child-1", Some(&oob)).ends_with(" Forked from root session acpira://session/root-1 (\"Main thread\")."));
  }

  #[tokio::test]
  async fn live_policy_lineage_overrides_store() {
    struct LivePolicy(SessionLineageHead);
    impl SessionPolicy for LivePolicy {
      fn session_lineage(&self, id: &str) -> Option<SessionLineageHead> {
        (id == "parent-live").then(|| self.0.clone())
      }
    }

    let dir = tempfile::tempdir().unwrap();
    let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_| {}), None);
    store.flush(Arc::new(stored_record("root-1", "Original root", None))).await.unwrap();
    store.flush(Arc::new(stored_record("parent-live", "Stale title", Some("root-1")))).await.unwrap();

    let policy = LivePolicy(head("Renamed live parent", Some("root-1")));
    let rounds = [1, 1];
    let lineage = resolve_store_lineage("child-1", &fork_ref("parent-live", 1), &rounds, &store, Some(&policy))
      .await
      .expect("live policy lineage");

    let fork_pointer = read_pointer("child-1", Some(&lineage));
    assert!(fork_pointer.contains("Renamed live parent") && fork_pointer.contains("Original root"), "{fork_pointer}");
  }
}
