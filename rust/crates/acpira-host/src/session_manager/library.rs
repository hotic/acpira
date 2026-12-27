//! Sessions read from outside a session's own view: the session library agents call (`session_library.rs`),
//! conversation search, and the CLIs' native sessions listed and imported

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;
use serde_json::Value;

use acpira_shared::protocol::{SessionFindOptions, SessionHit};
use acpira_shared::transcript::*;

use super::fork::holds_unseen_turns;
use super::{SessionManager, Viewer};
use crate::acp::probe::native_sessions::list_native_sessions;
use crate::acp::session::AcpSession;
use crate::i18n::t;
use crate::limits::RENAME_MAX;
use crate::relay::wire::{SessionReadArgs, SessionSearchArgs};
use crate::session_library::{
  LIST_DEFAULT, LIST_MAX, LibraryCaller, LibraryFuture, SELF_READ, SessionLibrary, agent_ids, candidates, elsewhere_note, matches,
  render_list, resolve_ref, session_entry,
};
use crate::store::record::{ImportedFrom, SessionRecord};
use crate::store::session_digest::{self, DigestMeta};
use crate::util::{clip, now_iso, random_uuid};

fn merge_search_hits(mut local: Vec<SessionHit>, remote: Vec<SessionHit>) -> Vec<SessionHit> {
  let mut known: HashSet<_> = local.iter().map(|h| h.id.clone()).collect();
  local.extend(remote.into_iter().filter(|h| known.insert(h.id.clone())));
  local
}

async fn find_with_hosts(
  local: impl std::future::Future<Output = Option<Vec<SessionHit>>>,
  remote: impl std::future::Future<Output = Vec<SessionHit>>,
) -> Option<Vec<SessionHit>> {
  // The store validates the expression on its first poll. Invalid input never waits for (or contacts) a peer.
  let (hits, remote) = tokio::try_join!(biased; async { local.await.ok_or(()) }, async { Ok(remote.await) }).ok()?;
  Some(merge_search_hits(hits, remote))
}

// Agents reading other sessions (`session_library.rs`): this side supplies the summaries, snapshots and conversation hits
impl SessionLibrary for SessionManager {
  fn search_sessions<'a>(&'a self, caller: &'a LibraryCaller, args: SessionSearchArgs) -> LibraryFuture<'a> {
    Box::pin(async move {
      let sessions = self.sessions();
      let query = args.query.as_deref().unwrap_or("").trim().to_owned();
      let limit = args.limit.unwrap_or(LIST_DEFAULT).clamp(1, LIST_MAX);
      // Inside one session: a fixed-string search over its record
      if let Some(r) = args.session.as_deref().filter(|r| !r.trim().is_empty()) {
        let id = resolve_ref(r, &sessions).ok_or_else(|| format!("No Acpira session is called {r:?}; search_sessions without `session` lists them."))?;
        if query.is_empty() {
          return Err("Give a query to search inside a session; read_session reads it.".into());
        }
        let record = self.snapshot(&id).await.map_err(|e| e.to_string())?;
        if caller.is_self_session(&id) && !holds_unseen_turns(&record) {
          return Ok(SELF_READ.to_owned());
        }
        return Ok(session_digest::grep(&record, &query, args.limit.unwrap_or(session_digest::GREP_HITS)));
      }
      let all = args.scope.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("all"));
      let agents = self.agents();
      let filter = args.agent.as_deref().filter(|a| !a.trim().is_empty()).map(|a| agent_ids(a, &agents));
      let names: HashMap<String, String> = agents.iter().map(|a| (a.id.clone(), a.name.clone())).collect();
      let cands = candidates(&sessions, caller, all, filter.as_ref());
      let place = if all { "in all projects" } else { "in this project" };
      if query.is_empty() {
        let entries: Vec<String> = cands.iter().take(limit).map(|s| session_entry(s, None, &caller.cwd, &names)).collect();
        return Ok(render_list(&format!("Most recent sessions {place}:"), &entries, cands.len(), &format!("No sessions {place}.")));
      }
      // A query that is itself a reference (a pasted link, the agent's own session id) names that session
      if !query.contains(char::is_whitespace)
        && let Some(id) = resolve_ref(&query, &sessions)
        && let Some(s) = sessions.iter().find(|s| s.id == id && !caller.is_self_session(&s.id))
      {
        return Ok(render_list("That reference is this session:", &[session_entry(s, None, &caller.cwd, &names)], 1, ""));
      }
      let ids: HashSet<String> = cands.iter().map(|s| s.id.clone()).collect();
      let body = self.search.tool_hits(self.deps.store.clone(), &query, Some(ids)).await;
      let found = matches(&cands, &query, &body);
      let entries: Vec<String> = found.iter().take(limit).map(|s| session_entry(s, body.get(&s.id), &caller.cwd, &names)).collect();
      let empty = if all { "No sessions match.".to_owned() } else { "No sessions in this project match; scope: \"all\" searches every project.".to_owned() };
      Ok(render_list(&format!("Sessions {place} matching {query:?}:"), &entries, found.len(), &empty))
    })
  }

  fn read_session<'a>(&'a self, caller: &'a LibraryCaller, args: SessionReadArgs) -> LibraryFuture<'a> {
    Box::pin(async move {
      let sessions = self.sessions();
      let r = args.session.trim();
      if r.is_empty() {
        return Err("Name the session: its link, its id, or the agent's own session id. search_sessions finds them.".into());
      }
      let id = resolve_ref(r, &sessions).ok_or_else(|| format!("No Acpira session is called {r:?}; search_sessions lists them."))?;
      let parsed = acpira_shared::session_links::parse_session_ref(r);
      let record = self.snapshot(&id).await.map_err(|e| e.to_string())?;
      let agent_name = self.agent_name(&record.agent);
      if caller.is_self_session(&id) && !holds_unseen_turns(&record) {
        return Ok(SELF_READ.to_owned());
      }
      let fork_agent = record.forked_from.as_ref().and_then(|f| f.agent.as_ref()).map(|a| self.agent_name(a));
      let meta = DigestMeta { agent_name: &agent_name, live: self.live(&id).is_some_and(|s| s.is_running()), fork_agent: fork_agent.as_deref() };
      let full = args.detail.as_deref() == Some("full");
      let offset = args.offset.unwrap_or(0);
      let text = match (args.from, args.to) {
        (None, None) => match parsed.as_ref().and_then(|p| p.locator.turn_range()) {
          Some((from, to)) => {
            let mut body = session_digest::range(&record, &meta, from, Some(to), offset, full);
            let total = session_digest::round_numbers(&record.turns).last().copied().unwrap_or(0);
            if from <= total {
              if let Some(excerpt) = parsed.as_ref().and_then(|p| p.locator.text.as_deref()) {
                let end = parsed.as_ref().and_then(|p| p.locator.end.as_deref());
                let split = body.find("\n\n");
                let turn_text = split.and_then(|idx| body.get(idx + 2..)).unwrap_or("");
                let matched = excerpt_matches_body(turn_text, excerpt, end);
                let q_excerpt = quote_excerpt(excerpt);
                let label = if matched { "Focused excerpt" } else { "Link excerpt hint (not found in turn)" };
                let focus = match end {
                  Some(e) => format!("{label}: {q_excerpt} … {}\n", quote_excerpt(e)),
                  None => format!("{label}: {q_excerpt}\n"),
                };
                if let Some(idx) = split {
                  body.insert_str(idx + 1, &focus);
                } else {
                  body.push_str(&focus);
                }
              }
              if from > 1 {
                body.push_str(&format!("\n(turns 1-{} precede; pass explicit from/to to read more, or the bare link for the outline)\n", from - 1));
              }
            }
            body
          }
          None => session_digest::outline(&record, &meta),
        },
        (from, to) => session_digest::range(&record, &meta, from.unwrap_or(1), to, offset, full),
      };
      // A session from another machine (a local one read from an SSH folder): say its paths are not where the tools run
      Ok(match elsewhere_note(&record.cwd, &caller.cwd) {
        Some(note) => note + &text,
        None => text,
      })
    })
  }

  fn session_wires(&self, session_id: &str) -> Vec<u64> {
    SessionManager::session_wires(self, session_id)
  }
}

impl SessionManager {
  /// Which local record already holds a given native session id; summaries lacking the field are patched once
  async fn native_owners(&self, agent: &str) -> HashMap<String, String> {
    let mut local = HashMap::new();
    for s in self.live_sessions() {
      if s.agent == agent
        && let Some(acp) = s.acp_session_id()
      {
        local.insert(acp, s.id.clone());
      }
    }
    let index = self.state.lock().index.clone();
    let mut patched = false;
    for sum in index.iter().filter(|s| s.agent == agent) {
      let mut acp = sum.acp_session_id.clone();
      if acp.is_none()
        && let Some(rec) = self.deps.store.load(&sum.id).await
        && let Some(a) = rec.acp_session_id
      {
        let mut st = self.state.lock();
        if let Some(entry) = st.index.iter_mut().find(|x| x.id == sum.id) {
          entry.acp_session_id = Some(a.clone());
        }
        st.touched.insert(sum.id.clone());
        patched = true;
        acp = Some(a);
      }
      if let Some(a) = acp {
        local.insert(a, sum.id.clone());
      }
    }
    if patched {
      self.save_index();
    }
    local
  }

  /// The usage page's view: every saved session's turns by hour (`store/usage_index.rs`)
  pub async fn usage_view(&self) -> acpira_shared::usage::UsageView {
    self.usage.view(self.deps.store.clone()).await
  }

  /// Sessions whose saved conversation contains every term of `query`. Records reach the disk within the save debounce,
  /// so a reply still streaming is found a moment later
  pub async fn search_sessions(&self, query: &str) -> Vec<SessionHit> {
    self.search.search(self.deps.store.clone(), query).await
  }

  /// Peer searches stop at this machine. Their bounded results carry the summaries a narrowed list does not have.
  pub async fn search_sessions_for(&self, viewer: &Viewer, query: &str) -> Vec<SessionHit> {
    use crate::store::session_search::{HITS_MAX, fold, terms_of};
    let terms = terms_of(query);
    if terms.is_empty() {
      return vec![];
    }
    let local = self.search_sessions(query);
    if viewer.has_list_scope() {
      let hits = local.await;
      let mut snippets: HashMap<_, _> = hits.into_iter().map(|h| (h.id, h.snippet)).collect();
      let agents = self.agents();
      return self
        .sessions()
        .into_iter()
        .filter(|s| !acpira_shared::remote::is_remote_folder(&s.cwd))
        .filter_map(|s| {
          let name = agents.iter().find(|a| a.id == s.agent).map_or(s.agent.as_str(), |a| a.name.as_str());
          let title = fold(&format!("{}\n{name}", s.title));
          let snippet = snippets.remove(&s.id);
          (snippet.is_some() || terms.iter().all(|t| title.contains(t))).then(|| SessionHit {
            id: s.id.clone(),
            snippet: snippet.unwrap_or_default(),
            matched: None,
            scattered: None,
            summary: Some(s),
          })
        })
        .take(HITS_MAX)
        .collect();
    }
    let (hits, remote) = tokio::join!(local, self.search_hosts(query, None));
    merge_search_hits(hits, remote)
  }

  /// Only a peer's list view needs full summaries. Its query stops here, even when it has SSH connections of its own.
  pub async fn find_sessions_for(&self, viewer: &Viewer, query: &str, options: SessionFindOptions) -> Option<Vec<SessionHit>> {
    let peer = viewer.has_list_scope();
    let mut sessions = self.sessions();
    sessions.retain(|s| s.remote_run != Some(true) && (!peer || !acpira_shared::remote::is_remote_folder(&s.cwd)));
    let names = self.agents().into_iter().map(|a| (a.id, a.name)).collect();
    let local = self.search.find(self.deps.store.clone(), query, options.clone(), sessions, names, peer);
    if peer { return local.await; }
    find_with_hosts(local, self.search_hosts(query, Some(&options))).await
  }

  /// `cwd`: the folder to list for (`folder_for`); nothing to list without one
  pub async fn list_native_sessions(&self, agent: &str, cwd: Option<String>) -> Result<Vec<NativeSessionInfo>> {
    // A folder on an SSH host has no native sessions here
    let Some(cwd) = cwd.filter(|c| !crate::workspace::is_remote(c)) else { return Ok(vec![]) };
    let registry = self.registry();
    let def = registry.get(agent)?.clone();
    let bin = registry
      .resolve_binary(agent)
      .await
      .ok_or_else(|| crate::acp::agents::registry::not_found(&def))?;
    let acc = self.default_account(agent);
    let env = match (&acc, &self.deps.accounts) {
      (Some(a), Some(m)) => m.spawn_env_for(agent, a).await?,
      _ => None,
    };
    let hooks = self.deps.accounts.clone().map(crate::accounts::account_manager::AccountHooks);
    let auth = hooks.as_ref().zip(acc.as_deref()).map(|(h, a)| (h as &dyn crate::accounts::SessionAccountHooks, a));
    let listed = list_native_sessions(&def, &bin, &cwd, env.as_ref(), auth, self.deps.log.clone(), None).await?;
    let local = self.native_owners(agent).await;
    let mut sessions: Vec<NativeSessionInfo> = listed
      .iter()
      .map(|s| {
        let sid = s.get("sessionId").and_then(Value::as_str).unwrap_or("").to_owned();
        NativeSessionInfo {
          local_id: local.get(&sid).cloned(),
          session_id: sid,
          cwd: s.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned(),
          title: s.get("title").and_then(Value::as_str).map(str::to_owned),
          updated_at: s.get("updatedAt").and_then(Value::as_str).map(str::to_owned),
        }
      })
      .collect();
    sessions.sort_by(|a, b| b.updated_at.as_deref().unwrap_or("").cmp(a.updated_at.as_deref().unwrap_or("")));
    Ok(sessions)
  }

  /// A record whose transcript is filled by the session/load replay on first open
  pub async fn import_native_session(
    self: &Arc<Self>,
    v: &Arc<Viewer>,
    agent: &str,
    session_id: &str,
    cwd: &str,
    title: Option<&str>,
    updated_at: Option<&str>,
  ) {
    if let Some(existing) = self.native_owners(agent).await.get(session_id).cloned() {
      self.select_session_for(v, &existing).await;
      return;
    }
    let now = now_iso();
    let title = title.map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned).unwrap_or_else(|| t("session.importedTitle"));
    let record = SessionRecord {
      id: random_uuid(),
      agent: agent.to_owned(),
      account_id: self.default_account(agent),
      acp_session_id: Some(session_id.to_owned()),
      cwd: cwd.to_owned(),
      title: clip(&title, RENAME_MAX),
      created_at: now.clone(),
      updated_at: updated_at.map(str::to_owned).unwrap_or(now),
      turns: vec![],
      controls: SessionControls::default(),
      usage: None,
      commands: vec![],
      pinned: None,
      archived: None,
      category: None,
      renamed: false,
      history_pending: false,
      lineage_pending: false,
      history_context: false,
      forked_from: None,
      import_pending: true,
      imported_from: Some(ImportedFrom { session_id: session_id.to_owned() }),
      subagents: None,
      goal: None,
      copy_of: None,
      client_ids: Vec::new(),
      plugin_menus: Default::default(),
      agy_anchors: vec![],
      settings_from: None,
    };
    if let Err(e) = self.deps.store.flush(Arc::new(record.clone())).await {
      self.log(&format!("import flush failed: {e}"));
    }
    self.drop_empty_current(v).await;
    let s = AcpSession::new(record, self.session_deps());
    self.state.lock().live.insert(s.id.clone(), s.clone());
    self.set_active(v, Some(s.id.clone()));
    self.process_change(&s.id);
    s.emit("session.created", || serde_json::json!({ "how": "import" }));
    s.start().await;
    self.note_session_controls(&s);
    // The agent restored the native context but replayed nothing: say what happened
    if s.status() == SessionStatus::Ready && s.turn_count() == 0 {
      (self.deps.toast)("info", &t("host.importNoHistory"));
    }
  }
}

fn normalize_match_text(s: &str) -> String {
  s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn excerpt_matches_body(body: &str, excerpt: &str, end: Option<&str>) -> bool {
  let hay = normalize_match_text(body);
  let needle = normalize_match_text(excerpt);
  if needle.is_empty() {
    return false;
  }
  let Some(at) = hay.find(&needle) else {
    return false;
  };
  match end {
    Some(e) => {
      let end_needle = normalize_match_text(e);
      !end_needle.is_empty() && hay.get(at + needle.len()..).is_some_and(|rest| rest.contains(&end_needle))
    }
    None => true,
  }
}

fn quote_excerpt(s: &str) -> String {
  serde_json::to_string(s).unwrap_or_else(|_| format!("{s:?}"))
}

#[cfg(test)]
mod find_tests {
  use super::*;

  #[test]
  fn excerpt_verification_and_escaping_distinguish_real_and_forged_hints() {
    let body = "## Turn 2\n\n**User:**\nCheck C++ \"parser\"\n\n**Agent:**\nFixed the token stream and added tests.\n";
    assert!(excerpt_matches_body(body, "token   stream", Some("added tests")));
    assert!(!excerpt_matches_body(body, "added tests", Some("token stream")));
    assert!(!excerpt_matches_body(body, "never said", None));
    assert_eq!(quote_excerpt("say \"hi\"\nnow"), "\"say \\\"hi\\\"\\nnow\"");
  }

  #[tokio::test]
  async fn session_search_joins_both_sides_and_prefers_local_duplicates() {
    let hit = |id, snippet| serde_json::from_value::<SessionHit>(serde_json::json!({ "id": id, "snippet": snippet })).unwrap();
    let (a, wait_a) = tokio::sync::oneshot::channel();
    let (b, wait_b) = tokio::sync::oneshot::channel();
    let local = async { a.send(()).unwrap(); wait_b.await.unwrap(); Some(vec![hit("shared", "local")]) };
    let peer = async { b.send(()).unwrap(); wait_a.await.unwrap(); vec![hit("shared", "remote"), hit("only", "first"), hit("only", "second")] };
    let hits = tokio::time::timeout(std::time::Duration::from_secs(2), find_with_hosts(local, peer)).await.unwrap().unwrap();
    assert_eq!(hits.iter().map(|h| (h.id.as_str(), h.snippet.as_str())).collect::<Vec<_>>(), [("shared", "local"), ("only", "first")]);
  }

  #[tokio::test]
  async fn session_search_invalid_regex_returns_none_without_polling_peer() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::transcript_store::TranscriptStore::new(dir.path().to_owned(), Arc::new(|_| {}), None);
    let search = crate::store::session_search::SessionSearch::default();
    let local = search.find(store, "[", SessionFindOptions { regex: true, ..Default::default() }, vec![], HashMap::new(), false);
    assert!(find_with_hosts(local, async { panic!("invalid regex reached SSH") }).await.is_none());
  }
}
