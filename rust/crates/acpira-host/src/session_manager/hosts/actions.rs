//! Requests on host sessions from this engine's pages: lookups, searches and edits, page and list actions, and the host views a page opens

use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use acpira_shared::context::{ContextContent, ContextRaw, ContextReport};
use acpira_shared::protocol::{EditTurnRequest, HostMsg, SessionFindOptions, SessionHit, WebviewMsg};
use acpira_shared::remote::parse_remote_folder;
use acpira_shared::transcript::SessionSummary;

use super::takeover::CopyView;
use super::{Asked, HostControls, HostRun, LIST_VIEW, NEW_WAIT, OPEN_WAIT, SessionManager, Shown, local_folder};
use crate::session_manager::fork::ForkOptions;
use crate::session_manager::{Viewer, is_forwarded, session_id_of};
use crate::store::record::SessionRecord;

impl SessionManager {
  /// None means the session belongs here; otherwise the host's actual edit result is returned to the page.
  pub(crate) async fn edit_on_host(&self, edit: &EditTurnRequest) -> Option<Result<()>> {
    let run = self.host_of(&edit.session_id)?;
    Some(run.edit(edit.clone()).await)
  }

  /// A host session's context split, asked of the host engine that owns it; None when the session is not a host's
  pub(crate) async fn host_context(&self, id: &str, detail: bool) -> Option<Option<ContextReport>> {
    let run = self.host_of(id)?;
    Some(run.context(id, detail).await)
  }

  /// One leaf's content in a host session's context report; None when the session is not a host's
  pub(crate) async fn host_context_item(&self, id: &str, rev: &str, item_id: &str) -> Option<Option<ContextContent>> {
    let run = self.host_of(id)?;
    Some(run.context_item(id, rev, item_id).await)
  }

  /// A host session's raw request payload; None when the session is not a host's
  pub(crate) async fn host_context_raw(&self, id: &str) -> Option<Result<Option<ContextRaw>, String>> {
    let run = self.host_of(id)?;
    Some(run.context_raw(id).await)
  }

  pub(super) fn host_of(&self, id: &str) -> Option<Arc<HostRun>> {
    if self.locally_owned(id) {
      return None;
    }
    let runs: Vec<Arc<HostRun>> = self.hosts.runs.lock().values().cloned().collect();
    let mut best_listed: Option<(SummaryRank, Arc<HostRun>)> = None;
    let mut best_other: Option<(SummaryRank, Arc<HostRun>)> = None;
    for r in runs {
      let up = *r.up.borrow();
      let item = r.items.lock().iter().find(|s| s.id == id).cloned();
      if let Some(item) = item {
        let rank = summary_rank(&item, up, &r.alias);
        if best_listed.as_ref().is_none_or(|(best, _)| rank > *best) {
          best_listed = Some((rank, r));
        }
        continue;
      }
      if r.owns_unlisted(id) {
        let rank = fallback_rank(up, &r.alias);
        if best_other.as_ref().is_none_or(|(best, _)| rank > *best) {
          best_other = Some((rank, r));
        }
      }
    }
    best_listed.map(|(_, r)| r).or_else(|| best_other.map(|(_, r)| r))
  }

  /// Search only on demand; the owning host supplies summaries outside the project subscription.
  /// Deduplicated by session id with the same ranking `host_of` uses so two hosts holding the same id never double-list.
  pub(crate) async fn search_hosts(&self, query: &str, find: Option<&SessionFindOptions>) -> Vec<SessionHit> {
    let runs: Vec<_> = match find.and_then(|f| f.session.as_deref()) {
      Some(id) => self.host_of(id).into_iter().collect(),
      None => self.hosts.runs.lock().values().cloned().collect(),
    };
    let mut tasks = tokio::task::JoinSet::new();
    for run in runs {
      let mut find = find.cloned();
      if let Some(folders) = find.as_mut().and_then(|f| f.folders.as_mut()) {
        *folders = folders.iter().filter_map(|cwd| parse_remote_folder(cwd))
          .filter(|f| f.alias == run.alias).map(|f| f.path).collect();
        if folders.is_empty() { continue; }
      }
      // Older peers only answer plain history searches. Never broaden a content or matching constraint.
      if let Some(options) = &find && !run.has_feature(super::FIND_FEATURE) {
        if options.in_chat || options.source.is_some() || options.regex || options.match_case || options.whole_word || query.contains('"') {
          continue;
        }
        find = None;
      }
      let query = query.to_owned();
      tasks.spawn(async move {
        let alias = run.alias.clone();
        let up = *run.up.borrow();
        let hits = run.search(&query, find).await;
        (alias, up, run.supports_side_chat(), hits)
      });
    }
    let mut best: std::collections::HashMap<String, (SummaryRank, SessionHit)> = std::collections::HashMap::new();
    while let Some(Ok((alias, up, side_chat, found))) = tasks.join_next().await {
      for mut hit in found.into_iter().filter(|h| !self.locally_owned(&h.id)) {
        if let Some(s) = &mut hit.summary {
          s.remote_run = Some(true);
          s.remote_side_chat = side_chat.then_some(true);
        }
        let rank = hit.summary.as_ref().map_or_else(|| fallback_rank(up, &alias), |s| summary_rank(s, up, &alias));
        match best.entry(hit.id.clone()) {
          std::collections::hash_map::Entry::Vacant(e) => {
            e.insert((rank, hit));
          }
          std::collections::hash_map::Entry::Occupied(mut e) => {
            if rank > e.get().0 {
              e.insert((rank, hit));
            }
          }
        }
      }
    }
    best.into_values().map(|(_, hit)| hit).collect()
  }

  async fn find_host(&self, id: &str) -> Option<Arc<HostRun>> {
    if !crate::store::transcript_store::is_session_id(id) || self.locally_owned(id) {
      return None;
    }
    // A record here that the index has not caught up with yet (another window's) is this machine's too
    if self.deps.store.has_record(id).await {
      return None;
    }
    let run = match self.host_of(id) {
      Some(run) => run,
      None => {
        let runs: Vec<_> = self.hosts.runs.lock().values().cloned().collect();
        let mut tasks = tokio::task::JoinSet::new();
        for run in runs {
          let id = id.to_owned();
          tasks.spawn(async move { run.lookup(&id).await.map(|summary| (run, summary)) });
        }
        let mut best: Option<(SummaryRank, Arc<HostRun>)> = None;
        while let Some(reply) = tasks.join_next().await {
          if let Ok(Some((run, summary))) = reply {
            let rank = summary_rank(&summary, *run.up.borrow(), &run.alias);
            if best.as_ref().is_none_or(|(b, _)| rank > *b) {
              best = Some((rank, run));
            }
          }
        }
        let run = best?.1;
        // A local record may have arrived while the host was queried.
        if self.locally_owned(id) {
          return None;
        }
        run
      }
    };
    Some(run)
  }

  /// A host session's record fetched from its host (export, copy and read_session); None when the session is not a host's
  pub(crate) async fn host_record(&self, id: &str) -> Option<Result<SessionRecord>> {
    let run = self.find_host(id).await?;
    Some(run.record(id).await)
  }

  /// Whether a session is a host's own (not this machine's, though the host may hold a copy of it)
  pub(crate) fn is_host_session(&self, id: &str) -> bool {
    self.host_of(id).is_some()
  }

  /// The host sessions for the list; ids this engine has itself win, and duplicate ids across SSH hosts resolve with
  /// the exact same ranking as `host_of` so the listed row (and its unread dot) always belongs to the host clicked into.
  pub(crate) fn host_summaries(&self, local: &[SessionSummary]) -> Vec<SessionSummary> {
    let runs: Vec<Arc<HostRun>> = self.hosts.runs.lock().values().cloned().collect();
    let local_ids: std::collections::HashSet<&str> = local.iter().map(|l| l.id.as_str()).collect();
    let mut best: std::collections::HashMap<String, (SummaryRank, SessionSummary)> = std::collections::HashMap::new();
    for r in runs {
      let up = *r.up.borrow();
      let items = r.items.lock().clone();
      let side_chat = r.supports_side_chat().then_some(true);
      for mut s in items {
        s.remote_side_chat = side_chat;
        if local_ids.contains(s.id.as_str()) {
          continue;
        }
        let rank = summary_rank(&s, up, &r.alias);
        match best.entry(s.id.clone()) {
          std::collections::hash_map::Entry::Vacant(e) => {
            e.insert((rank, s));
          }
          std::collections::hash_map::Entry::Occupied(mut e) => {
            if rank > e.get().0 {
              e.insert((rank, s));
            }
          }
        }
      }
    }
    let cats = self.categories();
    best
      .into_values()
      .map(|(_, mut s)| {
        s.remote_run = Some(true);
        if s.pinned != Some(true)
          && let Some(cid) = cats.host_filed.get(&s.id)
          && cats.categories.iter().any(|c| &c.id == cid && c.cwd == cats.project_of(&s.cwd))
        {
          s.category = Some(cid.clone());
        }
        s
      })
      .collect()
  }

  /// File or unfile a host-owned session in this machine's `categories.json`; returns `None` when the session is local.
  /// Filing a pinned host session unpins it on the host so pin and category stay exclusive.
  pub(crate) async fn set_host_session_category(&self, id: &str, category: Option<String>) -> Option<Result<()>> {
    let run = self.host_of(id)?;
    let listed = run.items.lock().iter().find(|s| s.id == id).map(|s| (s.cwd.clone(), s.pinned == Some(true)));
    let (cwd, pinned) = match listed {
      Some(found) => found,
      None => (self.host_cwd(id)?, false),
    };
    if category.is_some() && self.category_for(category.clone(), &cwd).is_none() {
      return Some(Ok(()));
    }
    if category.is_some() && pinned && !run.send_to_view(LIST_VIEW, json!({ "type": "pinSession", "id": id, "pinned": false })) {
      return Some(Err(anyhow!(crate::i18n::tp("host.remoteUnreachable", &[("host", &run.alias)]))));
    }
    Some(self.file_host_session(id, &cwd, category).await)
  }

  /// A message to every connected host's list view (a list action that is not about one session, such as "mark all as read")
  pub(crate) fn hosts_send_list(&self, message: Value) {
    let runs: Vec<Arc<HostRun>> = self.hosts.runs.lock().values().cloned().collect();
    for run in runs {
      run.send_to_view(LIST_VIEW, message.clone());
    }
  }

  /// A shown host session's current push
  pub(crate) fn host_msg(&self, id: &str) -> Option<HostMsg> {
    let run = self.host_of(id)?;
    run.shown.lock().get(id).and_then(|s| s.msg.clone())
  }

  /// A host session whose view was asked of its host and has not come back yet
  pub fn awaits_host_view(&self, id: &str) -> bool {
    self.host_of(id).is_some_and(|run| run.shown.lock().get(id).is_some_and(|s| s.msg.is_none()))
  }

  pub(crate) fn host_cwd(&self, id: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Head { cwd: String }
    let run = self.host_of(id)?;
    let parts = run.host_parts(id)?;
    let head = &parts.0.head;
    serde_json::from_str::<Head>(head.get()).ok().map(|h| h.cwd)
  }

  /// Whether a host session's view as this engine holds it shows the file at `path` (`turn_shows_file`). Pages stage
  /// a row's file with `shown` (`imageBlob`), and a host session is neither open nor mirrored here, so without this
  /// every shown host file stayed a bare chip. Only turns whose JSON names the file's base name are parsed
  pub(crate) fn host_shows_file(&self, id: &str, path: &str) -> bool {
    let Some(run) = self.host_of(id) else { return false };
    let Some(parts) = run.host_parts(id) else { return false };
    let base = |p: &str| p.rsplit(['/', '\\']).next().unwrap_or(p).to_owned();
    let decoded = crate::platform::file_url::percent_decode(path, false).unwrap_or_else(|| path.to_owned());
    let names = [base(path), base(&decoded)];
    let shows = crate::acp::session::view::turn_shows_file(path);
    parts.0.turns.iter().filter(|t| names.iter().any(|n| !n.is_empty() && t.get().contains(n.as_str()))).any(|t| {
      serde_json::from_str::<acpira_shared::transcript::Turn>(t.get()).is_ok_and(|t| shows(&t))
    })
  }

  /// A page's action that belongs to a host session (or starts one in a host folder): sent there. None for the rest
  /// What a new session of `agent` in `cwd` offers when it would start in a host's engine (the same choice as
  /// `host_action`): that engine's answer to `controls`, read from the host's own CLI config, or its last one while the
  /// host is away. None when the session would start here, so the caller answers from this machine
  pub async fn host_controls(&self, agent: &str, cwd: &str, fresh: bool) -> Option<HostControls> {
    let folder = parse_remote_folder(cwd)?;
    if self.runs_here_on_ssh(agent, &folder.alias).await {
      return None;
    }
    // The built-in agent on a host that keeps this machine's settings (as the last push found, not merely offered): a
    // session this machine starts there reads them, so this machine answers
    if agent == crate::acp::agents::registry::SELF_AGENT_ID
      && self.deps.remote.as_ref().is_some_and(|c| c.models_on(&folder.alias) && c.settings_apart(&folder.alias) == Some(true))
    {
      return None;
    }
    let run = self.hosts.runs.lock().get(&folder.alias).cloned()?;
    let reply = if *run.up.borrow() {
      // Keyed by agent: concurrent asks for the same agent share the reply without evicting each other's waiters
      let message = json!({ "type": "controls", "agent": agent, "fresh": fresh.then_some(true) });
      run
        .request(format!("controls-{agent}"), || {
          run.send_to_view(LIST_VIEW, message);
        })
        .await
    } else {
      None
    };
    let msg = match reply {
      Some(msg) => {
        run.controls.lock().insert(agent.to_owned(), msg.clone());
        msg
      }
      None => run.controls.lock().get(agent).cloned().unwrap_or(Value::Null),
    };
    let field = |k: &str| msg.get(k).cloned().unwrap_or(Value::Null);
    Some(HostControls {
      controls: serde_json::from_value(field("controls")).unwrap_or_default(),
      mode_state: serde_json::from_value(field("modeState")).unwrap_or_default(),
      shapes: serde_json::from_value(field("shapes")).unwrap_or_default(),
      commands: serde_json::from_value(field("commands")).unwrap_or_default(),
    })
  }

  /// A new session of `agent` in a folder on the host `alias` runs on this machine: its definition supports local run
  /// (`AgentDef::local_run`), and the host says so for this agent (`Connections::local_agent`), else `sshLocalAgents`
  /// sets it explicitly, else it is an external CLI installed here (the built-in agent defaults to the host's engine)
  pub(crate) async fn runs_here_on_ssh(&self, agent: &str, alias: &str) -> bool {
    let reg = self.registry();
    if !reg.try_get(agent).is_some_and(|d| d.local_run.is_some()) {
      return false;
    }
    if let Some(on) = self.deps.remote.as_ref().and_then(|c| c.local_agent(alias, agent)) {
      return on;
    }
    let setting = (self.deps.ssh_local_agents)();
    if let Some(&on) = setting.get(agent) {
      return on;
    }
    if agent == crate::acp::agents::registry::SELF_AGENT_ID {
      return false;
    }
    match reg.available(agent) {
      Some(found) => found,
      None => reg.resolve_binary(agent).await.is_some(),
    }
  }

  pub(crate) async fn host_action(self: &Arc<Self>, v: &Arc<Viewer>, m: &WebviewMsg) -> Option<Result<()>> {
    use WebviewMsg as W;
    // Side chats use the requesting page's subscription, even when the target is a different parent.
    if matches!(m, W::SideChat { .. }) || self.hosts.runs.lock().is_empty() {
      return None;
    }
    // A new session in a host folder starts on the host, unless its agent runs here (`runs_here_on_ssh`,
    // `acp/session/remote.rs`)
    let asked_on = match m {
      // The folder resolves as `new_session_for` resolves it: a page may name only a category, or nothing (the
      // current session's folder), and either may be a host's
      W::NewSession { cwd, agent, category, chat, .. } if *chat != Some(true) => {
        if let Some(f) = self.new_session_folder(v, cwd.clone(), category.as_ref()).as_deref().and_then(parse_remote_folder) {
          let agent = agent.clone().unwrap_or_else(|| self.default_agent());
          if self.runs_here_on_ssh(&agent, &f.alias).await {
            None
          } else {
            self.hosts.runs.lock().get(&f.alias).cloned().map(|r| (f, r))
          }
        } else {
          None
        }
      }
      _ => None,
    };
    if let (W::NewSession { agent, category, settings, .. }, Some((f, run))) = (m, asked_on) {
      let mut request = json!({ "type": "newSession", "agent": agent, "cwd": f.path });
      if let Some(settings) = settings {
        request["settings"] = json!(settings);
      }
      let folder = local_folder(&f.alias, &f.path);
      self.register_project(Some(v), &folder).await;
      let category = category.clone().filter(|c| self.category_for(Some(c.clone()), &folder).is_some());
      // A host still being reached (the first connection deploys the helper) is waited for
      let mut up = run.up.subscribe();
      let _ = tokio::time::timeout(NEW_WAIT, up.wait_for(|u| *u)).await;
      // Keep the host's current viewer so its normal empty-session replacement runs. A shared view stays on the old
      // session for the other pages; this page then needs a separate view on the host. Also reuse an in-flight
      // `newSession` view on the same host so rapid agent switches queue on one host viewer instead of spawning extras.
      let current = v.active_id().filter(|id| self.viewers_on(id, Some(v)).is_empty());
      let reuse = current
        .and_then(|id| run.shown.lock().get(&id).map(|s| s.view_id.clone()))
        .or_else(|| {
          run
            .asked
            .lock()
            .iter()
            .find(|(_, a)| !a.abandoned && a.viewer.upgrade().is_some_and(|u| Arc::ptr_eq(&u, v)))
            .map(|(vid, _)| vid.clone())
        });
      // Any empty session or in-flight request this viewer left on another host goes
      self.drop_empty_host_current(v, Some(&run.alias));
      if let Some(view_id) = reuse {
        // Only this page follows the view to its new session; a page that opens the old one meanwhile stays there
        {
          let mut asked = run.asked.lock();
          match asked.get_mut(&view_id) {
            Some(prev) if !prev.abandoned => {
              if settings.is_some() || prev.agent != *agent || prev.cwd != folder {
                prev.pending += 1;
              }
              prev.viewer = Arc::downgrade(v);
              prev.category = category;
              prev.cwd = folder;
              prev.agent = agent.clone();
            }
            _ => {
              asked.insert(
                view_id.clone(),
                Asked { viewer: Arc::downgrade(v), category, cwd: folder, agent: agent.clone(), pending: 1, abandoned: false },
              );
            }
          }
        }
        let sent = run.send_to_view(&view_id, request);
        return Some(if sent { Ok(()) } else { Err(anyhow!(crate::i18n::tp("host.remoteUnreachable", &[("host", &f.alias)]))) });
      }
      let view_id = run.next_view_id();
      run.asked.lock().insert(
        view_id.clone(),
        Asked { viewer: Arc::downgrade(v), category, cwd: folder, agent: agent.clone(), pending: 1, abandoned: false },
      );
      run.open_view(&view_id, json!({ "sessionList": { "folders": [] } }));
      // The host's categories are its own: the new session starts unfiled there and is filed locally once its id lands
      let sent = run.send_to_view(&view_id, request);
      // An empty session this page left here (an agent run here, then one run on the host) goes, as `new_session_for`
      // drops it when the next one starts here
      if sent {
        self.drop_empty_local_current(v).await;
      }
      return Some(if sent { Ok(()) } else { Err(anyhow!(crate::i18n::tp("host.remoteUnreachable", &[("host", &f.alias)]))) });
    }
    // A fork is a new session of the machine it is asked on, wherever its source runs: started here whenever a new
    // session of its agent in that folder would be (`runs_here_on_ssh`), on this machine's login. Only an agent that
    // runs on the host alone is forked there
    if let W::ForkSession { session_id, turn_index, agent, branch } = m {
      let run = match self.host_of(session_id) {
        Some(run) => Some(run),
        None if !v.has_list_scope() => self.find_host(session_id).await,
        None => None,
      };
      if let Some(run) = run {
        let target = match agent.clone() {
          Some(a) => Some(a),
          None => self.host_agent(&run, session_id).await,
        };
        let options = ForkOptions { turn_index: *turn_index, agent: agent.clone(), branch: *branch, side_chat: false };
        if let Some(target) = target.as_deref()
          && self.runs_here_on_ssh(target, &run.alias).await
        {
          return Some(self.fork_host_session(v, &run, session_id, options).await);
        }
        return Some(self.fork_on_host(v, &run, session_id, options, target).await);
      }
    }
    // Same-id local takeover:
    // - Explicit (`local: true`): move this host session onto this machine with the same id (falling back to a local
    //   fork / new session only for older host engines without `sessionHandOver`).
    // - The watch card's ordinary takeover means this connected computer on a live feed. An idle disk copy
    //   follows its agent's routing preference; `local: false` explicitly targets the SSH host.
    if let W::TakeOverSession { session_id, local } = m
      && let Some(target) = session_id.clone().or_else(|| v.active_id())
    {
      let run = match self.host_of(&target) {
        Some(run) => Some(run),
        None if *local == Some(true) && !v.has_list_scope() => self.find_host(&target).await,
        None => None,
      };
      if let Some(run) = run {
        if *local == Some(true) {
          return Some(self.take_over_host_session(v, &run, &target, None, true, false).await.map(|_| ()));
        }
        if local.is_none() && run.has_feature(super::HANDOVER_FEATURE) && match self.host_copy_view(&run, &target) {
          Some(CopyView::Feed) => true,
          Some(CopyView::Standby) => match self.host_agent(&run, &target).await {
            Some(agent) => self.runs_here_on_ssh(&agent, &run.alias).await,
            None => false,
          },
          None => false,
        } {
          match self.take_over_host_session(v, &run, &target, None, true, true).await {
            Ok(super::TakeOverOutcome::Skipped) => {}
            Ok(_) => return Some(Ok(())),
            Err(e) => return Some(Err(e)),
          }
        }
      }
    }
    // Sending on a standby copy (`copyOf` from another machine) whose agent runs locally on this computer: take it over
    // here with the same id instead of asking the SSH host to promote and sign in for that CLI. Host-owned sessions stay
    // on the host so their native session and login keep running there.
    if let W::Send { session_id, text, attachments, client_id, .. } = m
      && let Some(target) = session_id.clone().or_else(|| v.active_id())
      && let Some(run) = self.host_of(&target)
      && self.host_copy_view(&run, &target) == Some(CopyView::Standby)
      && run.has_feature(super::HANDOVER_FEATURE)
      && let Some(agent) = self.host_agent(&run, &target).await
      && self.runs_here_on_ssh(&agent, &run.alias).await
    {
      let initial = super::super::open::PromotePrompt {
        text: text.clone(),
        attachments: attachments.clone(),
        client_id: client_id.clone(),
        from: v.sent_from(),
        wire: v.wire(),
      };
      match self.take_over_host_session(v, &run, &target, Some(initial), false, true).await {
        Ok(super::TakeOverOutcome::RunPrompt(s, entry)) => {
          s.prompt(
            entry.text,
            vec![],
            false,
            Some(crate::acp::session::prompt::Staged { prepared: entry.prepared, edited: false, id: Some(entry.id), from_edit: false }),
            None,
          )
          .await;
          return Some(Ok(()));
        }
        Ok(super::TakeOverOutcome::Done) => return Some(Ok(())),
        Ok(super::TakeOverOutcome::Skipped) => {}
        Err(e) => return Some(Err(e)),
      }
    }
    let explicit = session_id_of(m).or_else(|| list_target(m));
    let target = explicit.clone().or_else(|| v.active_id().filter(|_| is_forwarded(m)))?;
    let run = match self.host_of(&target) {
      Some(run) => run,
      None if list_target(m).is_some() && !v.has_list_scope() => self.find_host(&target).await?,
      None => return None,
    };
    if matches!(m, W::DetachBranch { .. }) && !run.has_feature(super::DETACH_BRANCH_FEATURE) {
      return Some(Err(anyhow!(crate::i18n::tp("host.forkBranchUnsupported", &[("host", &run.alias)]))));
    }
    if let W::RenameSession { id, title, seq: Some(seq) } = m && run.has_feature(super::RENAME_RESULT_FEATURE) {
      // A list action can outlive the selected view. Remap the page-local sequence on the shared link.
      let wire_seq = run.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
      let msg = json!({ "type": "renameSession", "id": id, "title": title, "seq": wire_seq });
      let Some(reply) = run.request_list(format!("rename-{wire_seq}"), msg).await else {
        return Some(Err(anyhow!(crate::i18n::tp("host.remoteUnreachable", &[("host", &run.alias)]))));
      };
      let error = reply["error"].as_str().map(str::to_owned);
      v.emit(HostMsg::RenameSessionResult { seq: *seq, error });
      return Some(Ok(()));
    }
    let msg = match m {
      W::DetachBranch { id, select: Some(true) } => serde_json::to_value(W::DetachBranch { id: id.clone(), select: None }).ok()?,
      _ => serde_json::to_value(m).ok()?,
    };
    let delete_request = match m {
      W::DeleteSession { request_id, .. } => request_id.as_ref(),
      _ => None,
    };
    if let Some(request_id) = delete_request {
      run.deletions.lock().insert(request_id.clone(), (target.clone(), Arc::downgrade(v)));
    }
    // Deletion must outlive its shown view: that view can be detached while the host closes and saves the session.
    let view_id = if matches!(m, W::DeleteSession { .. }) {
      LIST_VIEW.to_owned()
    } else {
      run.shown.lock().get(&target).map(|s| s.view_id.clone()).unwrap_or_else(|| LIST_VIEW.to_owned())
    };
    Some(if run.send_to_view(&view_id, msg) {
      if let W::UnobserveSubagent { subagent_id, .. } = m && let Some(s) = run.shown.lock().get_mut(&target) {
        s.children.remove(subagent_id);
      }
      if let W::Send { attachments, .. } | W::EditQueued { attachments, .. } = m {
        self.cache_sent_images(&run, &target, attachments).await;
      }
      if matches!(m, W::PinSession { pinned: true, .. }) && self.categories().host_filed.contains_key(&target) {
        let _ = self.file_host_session(&target, "", None).await;
      }
      if matches!(m, W::DetachBranch { select: Some(true), .. }) {
        self.select_session_for(v, &target).await;
      }
      Ok(())
    } else {
      if let Some(request_id) = delete_request {
        run.deletions.lock().remove(request_id);
      }
      Err(anyhow!(crate::i18n::tp("host.remoteUnreachable", &[("host", &run.alias)])))
    })
  }

  /// Whether a session owned by `run` is currently running a turn (from its live view or its latest list summary).
  fn host_running(&self, run: &Arc<HostRun>, id: &str) -> bool {
    matches!(self.host_msg(id), Some(HostMsg::Session { running: true, .. }))
      || run
        .items
        .lock()
        .iter()
        .find(|s| s.id == id)
        .is_some_and(|s| matches!(s.state, Some(acpira_shared::transcript::SummaryState::Working | acpira_shared::transcript::SummaryState::Waiting)))
  }

  /// Fork a host session onto this machine (`host_action`): the host's engine is asked for the required prefix only, and
  /// the fork is this machine's own session in the host's folder
  async fn fork_host_session(self: &Arc<Self>, v: &Arc<Viewer>, run: &Arc<HostRun>, id: &str, options: ForkOptions) -> Result<()> {
    let source = run.record_for_fork(id, options.turn_index).await?;
    // A host advertising `FORK_PREFIX_FEATURE` already validated `resolve_fork_turn` against its authoritative running
    // state and truncated `source.turns` to the cut; older hosts return the full transcript and validate `running` here.
    let host_running = !run.has_feature(super::FORK_PREFIX_FEATURE) && self.host_running(run, id);
    self.fork_record(v, source, host_running, Some(run), options).await
  }

  /// Fork a host session on its own SSH host (for an agent that does not run locally). Opens a dedicated host view
  /// tracked in `run.asked` so forking an unopened session from the list lands on `v` without disturbing any existing
  /// viewers of the source, resolves `turn_index` locally when talking to an older host engine without `forkLatest`,
  /// and rejects `branch: true` rather than silently downgrading to a sibling when the host lacks `forkBranch`.
  async fn fork_on_host(
    self: &Arc<Self>,
    v: &Arc<Viewer>,
    run: &Arc<HostRun>,
    id: &str,
    options: ForkOptions,
    target_agent: Option<String>,
  ) -> Result<()> {
    let ForkOptions { turn_index, agent, branch, .. } = options;
    let supports_branch = run.has_feature(super::FORK_BRANCH_FEATURE);
    if branch == Some(true) && !supports_branch {
      return Err(anyhow!(crate::i18n::tp("host.forkBranchUnsupported", &[("host", &run.alias)])));
    }
    let resolved_turn = match turn_index {
      Some(t) => Some(t),
      None if run.has_feature(super::FORK_LATEST_FEATURE) => None,
      None => {
        let source = run.record(id).await?;
        let running = self.host_running(run, id);
        Some(super::super::fork::resolve_fork_turn(&source.turns, running, None)? as i64)
      }
    };
    let request = serde_json::to_value(WebviewMsg::ForkSession {
      session_id: id.to_owned(),
      turn_index: resolved_turn,
      agent,
      branch: if supports_branch { branch } else { None },
    })?;
    let category = self.categories().host_filed.get(id).cloned();
    let cwd = run.items.lock().iter().find(|s| s.id == id).map(|s| s.cwd.clone()).unwrap_or_default();
    let view_id = run.next_view_id();
    run.asked.lock().insert(
      view_id.clone(),
      Asked { viewer: Arc::downgrade(v), category, cwd, agent: target_agent, pending: 1, abandoned: false },
    );
    run.open_view(&view_id, json!({ "sessionList": { "folders": [] } }));
    let sent = run.send_to_view(&view_id, request);
    if sent {
      self.drop_empty_local_current(v).await;
      Ok(())
    } else {
      run.asked.lock().remove(&view_id);
      Err(anyhow!(crate::i18n::tp("host.remoteUnreachable", &[("host", &run.alias)])))
    }
  }

  /// A viewer lands on a session: a host's own is shown through the host's engine. False when it is not a host's
  pub(crate) async fn open_on_host(self: &Arc<Self>, v: &Arc<Viewer>, id: &str) -> bool {
    if self.locally_owned(id) || v.has_list_scope() {
      return false;
    }
    let Some(run) = self.find_host(id).await else { return false };
    if v.active_id().as_deref() != Some(id) {
      return true;
    }
    self.set_active(v, Some(id.to_owned()));
    self.show_host_session(&run, id, v);
    self.emit_sessions();
    if !*run.up.borrow() {
      self.reach_for_view(run, id, v);
    }
    true
  }

  /// A host that is not connected brings no view, and the page would wait for one forever. The host is reached now, as
  /// opening a folder does (the background driver never retries a host the user disconnected, nor a failure only the
  /// user can settle), and a page still waiting when that fails is told why; once connected, the driver reopens the view
  fn reach_for_view(&self, run: Arc<HostRun>, id: &str, v: &Arc<Viewer>) {
    let Some(connections) = self.deps.remote.clone() else { return };
    let (id, viewer) = (id.to_owned(), Arc::downgrade(v));
    tokio::spawn(async move {
      let mut up = run.up.subscribe();
      let reached = tokio::time::timeout(OPEN_WAIT, async {
        connections.ensure(&run.alias, OPEN_WAIT).await?;
        // The helper channel is up: the driver links to the host's engine next
        let _ = up.wait_for(|u| *u).await;
        anyhow::Ok(())
      })
      .await;
      let detail = match reached {
        Ok(Ok(())) => return,
        Ok(Err(e)) => Some(format!("{e:#}")),
        Err(_) => None,
      };
      let Some(v) = viewer.upgrade() else { return };
      let waiting = v.active_id().as_deref() == Some(id.as_str()) && run.shown.lock().get(&id).is_some_and(|s| s.msg.is_none());
      if !waiting || *run.up.borrow() {
        return;
      }
      let unreachable = crate::i18n::tp("host.remoteUnreachable", &[("host", &run.alias)]);
      let reason = detail.map_or_else(|| unreachable.clone(), |d| format!("{unreachable}\n{d}"));
      v.emit(HostMsg::SessionUnavailable { id, reason });
    });
  }

  /// A viewer lands on a host session: its view there is opened once, and a view already pushed goes out at once
  pub(super) fn show_host_session(&self, run: &Arc<HostRun>, id: &str, v: &Viewer) {
    let current = {
      let mut shown = run.shown.lock();
      match shown.get(id) {
        Some(s) => {
          let (view_id, current) = (s.view_id.clone(), s.msg.clone());
          drop(shown);
          // A shared view can carry an explicitly kept unread mark. Landing on its cached transcript must still
          // select it on the owning host, where the mark lives.
          run.send_to_view(&view_id, json!({ "type": "selectSession", "id": id }));
          current
        }
        None => {
          let view_id = run.next_view_id();
          shown.insert(id.to_owned(), Shown::new(view_id.clone(), run.view_epoch));
          drop(shown);
          run.open_view(&view_id, json!({ "sessionList": { "folders": [] }, "session": id }));
          None
        }
      }
    };
    if let Some(msg) = current {
      v.emit(msg);
    }
  }

  /// Host views no viewer shows any more, or superseded by a higher-ranked host for the same id, are closed there
  pub(crate) fn prune_host_views(&self) {
    let runs: Vec<Arc<HostRun>> = self.hosts.runs.lock().values().cloned().collect();
    if runs.is_empty() {
      return;
    }
    let active: Vec<String> = self.viewers().iter().filter_map(|v| v.active_id()).collect();
    for run in runs {
      let keys: Vec<String> = run.shown.lock().keys().cloned().collect();
      let drop_ids: Vec<String> = keys
        .into_iter()
        .filter(|id| !active.contains(id) || self.host_of(id).is_some_and(|owner| owner.alias != run.alias))
        .collect();
      if drop_ids.is_empty() {
        continue;
      }
      let gone: Vec<String> = {
        let mut shown = run.shown.lock();
        drop_ids.into_iter().filter_map(|id| shown.remove(&id).map(|s| s.view_id)).collect()
      };
      for view_id in gone {
        run.send(json!({ "type": "detachView", "viewId": view_id }));
      }
    }
  }

  /// Drop any empty host session (or abandon any in-flight `newSession` request) owned exclusively by `v` on SSH hosts
  /// other than `except_alias`. Mirrors `drop_empty_local_current` when switching from a host-run agent to a local-run
  /// agent, a local project, or another host.
  pub(crate) fn drop_empty_host_current(&self, v: &Viewer, except_alias: Option<&str>) {
    let runs: Vec<Arc<HostRun>> = self.hosts.runs.lock().values().cloned().collect();
    if runs.is_empty() {
      return;
    }
    let current = v.active_id().filter(|id| self.viewers_on(id, Some(v)).is_empty());
    for run in runs {
      if except_alias == Some(run.alias.as_str()) {
        continue;
      }
      // Mark any pending `newSession` from this viewer on `run` as abandoned so it discards its empty session on arrival
      for entry in run.asked.lock().values_mut() {
        if !entry.abandoned && entry.viewer.upgrade().is_some_and(|u| u.id == v.id) {
          entry.abandoned = true;
        }
      }
      if let Some(id) = &current {
        let drop_view = {
          let mut shown = run.shown.lock();
          if shown.get(id).is_some_and(is_empty_shown) {
            shown.remove(id).map(|s| s.view_id)
          } else {
            None
          }
        };
        if let Some(view_id) = drop_view {
          // Detach the host view first so `delete_record` -> `rehome` sees no viewers on that session
          run.send(json!({ "type": "detachView", "viewId": view_id }));
          if run.send_to_view(LIST_VIEW, json!({ "type": "deleteSession", "id": id })) {
            self.host_session_dropped(&run, id);
          }
        }
      }
    }
  }
}

/// True when a shown host session has no turns, no queued prompts and is not running
fn is_empty_shown(s: &Shown) -> bool {
  let Some(parts) = &s.parts else { return false };
  if !parts.0.turns.is_empty() {
    return false;
  }
  serde_json::from_str::<Value>(parts.0.head.get()).ok().is_some_and(|h| {
    h.get("running").and_then(Value::as_bool) != Some(true)
      && h.get("queued").and_then(Value::as_array).is_none_or(Vec::is_empty)
  })
}

/// Deterministic preference when two SSH hosts both hold a record for the same session id (for example an orphaned
/// standby copy left behind after a move). Higher wins: live activity > newer updatedAt > newer completedAt >
/// any list state > connected host > lexicographically earlier alias.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SummaryRank {
  active: bool,
  updated_at: String,
  completed_at: i64,
  marked: bool,
  up: bool,
  alias: std::cmp::Reverse<String>,
}

pub(super) fn summary_rank(s: &SessionSummary, up: bool, alias: &str) -> SummaryRank {
  SummaryRank {
    active: matches!(
      s.state,
      Some(
        acpira_shared::transcript::SummaryState::Working
          | acpira_shared::transcript::SummaryState::Waiting
          | acpira_shared::transcript::SummaryState::Background
      )
    ),
    updated_at: s.updated_at.clone(),
    completed_at: s.completed_at.unwrap_or(0),
    marked: s.state.is_some(),
    up,
    alias: std::cmp::Reverse(alias.to_owned()),
  }
}

fn fallback_rank(up: bool, alias: &str) -> SummaryRank {
  SummaryRank {
    active: false,
    updated_at: String::new(),
    completed_at: 0,
    marked: false,
    up,
    alias: std::cmp::Reverse(alias.to_owned()),
  }
}

/// List actions the host's engine runs on its own sessions. Categories and moves are this machine's list and folders,
/// so they are not among them
fn list_target(m: &WebviewMsg) -> Option<String> {
  use WebviewMsg as W;
  match m {
    W::RenameSession { id, .. }
    | W::DeleteSession { id, .. }
    | W::RestoreSession { id }
    | W::PinSession { id, .. }
    | W::ArchiveSession { id, .. }
    | W::DetachBranch { id, .. }
    | W::SetSessionUnread { id, .. } => Some(id.clone()),
    _ => None,
  }
}
