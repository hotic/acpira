//! A side chat is an ordinary durable session viewed alongside its parent. Only the subscription
//! belongs to the page. Closing the window never closes a running turn or selects the child there.

use std::sync::Arc;

use acpira_shared::protocol::{HostMsg, SideChatOp, WebviewMsg};
use acpira_shared::session_patch::{Delivery, DiffOptions, SentViews};
use acpira_shared::sidecar::InitialView;
use acpira_shared::transcript::SummaryState;
use anyhow::{Result, anyhow, ensure};

use super::{SessionManager, Viewer};
use crate::i18n::t;
use crate::store::record::SessionRecord;

impl SessionManager {
  pub(super) fn close_side_views(&self, owner: &Viewer) {
    if owner.state.lock().is_side { return; }
    self.close_host_sides(owner);
    let views = std::mem::take(&mut owner.state.lock().side_views);
    for view in views.into_values() {
      // A peer may disappear without sending a final close. Explicit pop-outs already removed
      // their subscription with discard_empty=false and are left alone.
      view.state.lock().discard_on_detach = true;
      let id = view.active_id();
      self.detach(&view);
      if let Some(id) = id && let Some(m) = self.me.upgrade() {
        tokio::spawn(async move { m.discard_empty_side_chat(&id, None).await; });
      }
    }
  }

  /// Close any floating side-chat subscriptions targeting `session_id` when it is promoted to a standalone main session.
  pub(super) fn detach_side_views_of(&self, session_id: &str) {
    let viewers = self.state.lock().viewers.clone();
    let mut removed = Vec::new();
    for owner in viewers {
      let mut st = owner.state.lock();
      let keys: Vec<String> = st
        .side_views
        .iter()
        .filter(|(_, v)| v.active_id().as_deref() == Some(session_id))
        .map(|(k, _)| k.clone())
        .collect();
      for key in keys {
        if let Some(view) = st.side_views.remove(&key) {
          removed.push(view);
        }
      }
    }
    for view in removed {
      self.detach(&view);
    }
  }

  fn close_side(&self, owner: &Viewer, key: &str, discard: bool) -> Option<String> {
    let view = owner.state.lock().side_views.remove(key)?;
    if discard {
      view.state.lock().discard_on_detach = true;
    }
    let id = view.active_id();
    self.detach(&view);
    id
  }

  /// Drop an unprompted side-chat draft once nobody views it (e.g. switching agents in StartPicker
  /// or closing an empty draft before sending any message).
  async fn discard_empty_side_chat(&self, id: &str, except: Option<&Viewer>) {
    let Some(cur) = self.live(id) else { return };
    if cur.is_running() || !self.viewers_on(id, except).is_empty() {
      return;
    }
    let empty_side = {
      let c = cur.core.lock();
      let Some(from) = c.lineage.forked_from.as_ref().filter(|f| f.side_chat) else { return };
      let start = (from.turn_index + 1).max(0) as usize;
      c.state.turns.len() <= start && c.queue.entries.is_empty()
    };
    if !empty_side {
      return;
    }
    self.forget(id);
    self.state.lock().index.retain(|x| x.id != id);
    self.deps.store.remove(id).await;
    self.save_index();
    self.emit_sessions();
  }

  /// Load the parent session's record and running flag for side-chat forking, matching `fork_session`:
  /// works even when the parent session is currently owned by another local engine (e.g. a draining older engine).
  async fn load_side_parent(&self, parent: &str) -> Result<(SessionRecord, bool)> {
    let live = self.live(parent);
    let source = match &live {
      Some(l) => l.to_record(),
      None => self.deps.store.load_detailed(parent).await.map_err(|e| anyhow!(self.record_load_message(parent, &e)))?,
    };
    let running = live.as_ref().is_some_and(|l| l.is_running())
      || self
        .state
        .lock()
        .elsewhere
        .values()
        .flatten()
        .any(|s| s.id == parent && matches!(s.state, Some(SummaryState::Working | SummaryState::Waiting)));
    Ok((source, running))
  }

  pub(super) async fn side_chat(self: &Arc<Self>, owner: &Arc<Viewer>, parent: &str, key: &str, op: SideChatOp) -> Result<()> {
    if !owner.has_list_scope() && let Some(result) = self.host_side_chat(owner, parent, key, &op) {
      return result;
    }
    if let SideChatOp::Close { discard_empty } = op {
      let closed = self.close_side(owner, key, discard_empty);
      if discard_empty {
        if let Some(id) = closed {
          self.discard_empty_side_chat(&id, None).await;
        } else if let Some(id) = owner.active_id()
          && id != parent
          && self.live(&id).is_some_and(|s| s.core.lock().lineage.forked_from.as_ref().is_some_and(|f| f.session_id == parent))
        {
          // A late close for the previous page must never discard an unrelated active draft.
          self.discard_empty_side_chat(&id, Some(owner)).await;
        }
      }
      return Ok(());
    }
    ensure!(!owner.state.lock().is_side, "{}", t("host.forkStale"));
    let owner_active = owner.active_id();
    if let SideChatOp::Handoff { id, turn_index, text } = op {
      let in_overlay = owner.state.lock().side_views.get(key).and_then(|v| v.active_id()).as_deref() == Some(id.as_str());
      let in_standalone = owner_active.as_deref() == Some(id.as_str());
      ensure!(in_overlay || in_standalone, "{}", t("host.forkStale"));
      let child = self.live(&id).ok_or_else(|| anyhow!(t("host.forkStale")))?;
      let started = {
        let c = child.core.lock();
        let from = c.lineage.forked_from.as_ref().filter(|f| {
          (f.side_chat || f.branch_of.is_some())
            && (f.session_id == parent || f.branch_of.as_deref() == Some(parent))
        });
        ensure!(from.is_some_and(|f| turn_index as i64 > f.turn_index), "{}", t("host.forkStale"));
        let reply = c.state.turns.get(turn_index).and_then(|t| t.as_agent()).ok_or_else(|| anyhow!(t("host.forkStale")))?;
        ensure!(reply.stop.is_some() && !text.trim().is_empty(), "{}", t("host.forkRunning"));
        reply.started_at.unwrap_or_default()
      };
      let ack = || {
        owner.emit(HostMsg::SideChat { request_id: key.to_owned(), session: None, patch: None, error: None });
      };
      if let Some(main) = self.live(parent) {
        main.sent_by(&owner.sent_from());
        main.accept_side_result(&id, turn_index, started, text).await?;
        ack();
        return Ok(());
      }
      if self.state.lock().remote.contains_key(parent) {
        let forwarded = WebviewMsg::Send {
          session_id: Some(parent.to_owned()),
          text: format!("<side_chat_result>\n{text}\n</side_chat_result>"),
          attachments: vec![],
          steer: Some(true),
          client_id: None,
        };
        self.forward(parent, &forwarded, &owner.sent_from()).await?;
        ack();
        return Ok(());
      }
      // Wake a closed local parent session when handing off from a child opened directly in the main view.
      if self.sessions().iter().any(|s| s.id == parent) {
        let tmp = self.attach_in(Some(InitialView::Empty { empty: true }), owner.shell.clone());
        tmp.set_sent_from(owner.sent_from());
        tmp.set_wire(owner.wire());
        self.select_session_for(&tmp, parent).await;
        self.detach(&tmp);
        if let Some(main) = self.live(parent) {
          main.sent_by(&owner.sent_from());
          main.accept_side_result(&id, turn_index, started, text).await?;
          ack();
          return Ok(());
        }
        if self.state.lock().remote.contains_key(parent) {
          let forwarded = WebviewMsg::Send {
            session_id: Some(parent.to_owned()),
            text: format!("<side_chat_result>\n{text}\n</side_chat_result>"),
            attachments: vec![],
            steer: Some(true),
            client_id: None,
          };
          self.forward(parent, &forwarded, &owner.sent_from()).await?;
          ack();
          return Ok(());
        }
      }
      return Err(anyhow!(t("host.sessionBusyElsewhere")));
    }

    // A standalone popped-out side window viewing an empty draft of `parent` can switch agents in place.
    if let SideChatOp::Create { ref agent, blank, turn_index } = op
      && owner_active.as_deref() != Some(parent)
      && let Some(old_id) = owner_active.clone()
      && self.sessions().iter().any(|s| s.id == old_id && s.side_chat_of.as_deref() == Some(parent))
    {
      ensure!(!(self.deps.agent_prefs)().disabled.contains(agent), "{}", t("settings.mcp.disabled"));
      let (source, running) = self.load_side_parent(parent).await?;
      let at = if blank || turn_index == Some(-1) {
        None
      } else if let Some(idx) = turn_index {
        Some(super::fork::resolve_fork_turn(&source.turns, running, Some(idx))?)
      } else {
        super::fork::last_forkable_turn(&source.turns, running)
      };
      let options = super::fork::ForkOptions {
        turn_index: Some(at.map_or(-1, |i| i as i64)),
        agent: Some(agent.clone()),
        branch: Some(true),
        side_chat: true,
      };
      let res = self.fork_record(owner, source, running, None, options).await;
      if res.is_ok() {
        self.discard_empty_side_chat(&old_id, None).await;
        // If another rapid agent switch superseded this fork while `start()` was still running,
        // clean up any unprompted draft left behind on `parent` that no viewer holds.
        let active_now = owner.active_id();
        for s in self.sessions() {
          if s.side_chat_of.as_deref() == Some(parent) && active_now.as_deref() != Some(s.id.as_str()) {
            self.discard_empty_side_chat(&s.id, None).await;
          }
        }
      }
      return res;
    }

    ensure!(owner_active.as_deref() == Some(parent), "{}", t("host.forkStale"));
    if let SideChatOp::Open { id } = &op {
      let summary_match = self
        .sessions()
        .iter()
        .any(|s| s.id == *id && (s.side_chat_of.as_deref() == Some(parent) || s.branch_of.as_deref() == Some(parent)));
      let direct_match = if summary_match {
        true
      } else if let Some(live) = self.live(id) {
        live.core.lock().lineage.forked_from.as_ref().is_some_and(|f| f.session_id == parent)
      } else {
        self.deps.store.load(id).await.and_then(|r| r.forked_from).is_some_and(|f| f.session_id == parent)
      };
      ensure!(direct_match, "{}", t("host.forkStale"));
    }
    if let SideChatOp::Create { agent, .. } = &op {
      ensure!(!(self.deps.agent_prefs)().disabled.contains(agent), "{}", t("settings.mcp.disabled"));
    }
    // Validate the fork turn before registering a new side view so an invalid turn_index cannot leak a subscription.
    let prepared_create = if let SideChatOp::Create { ref agent, blank, turn_index } = op {
      let (source, running) = self.load_side_parent(parent).await?;
      let at = if blank || turn_index == Some(-1) {
        None
      } else if let Some(idx) = turn_index {
        Some(super::fork::resolve_fork_turn(&source.turns, running, Some(idx))?)
      } else {
        super::fork::last_forkable_turn(&source.turns, running)
      };
      Some((source, running, at, agent.clone()))
    } else {
      None
    };
    self.close_side(owner, key, false);
    let side = self.attach_in(Some(InitialView::Empty { empty: true }), owner.shell.clone());
    side.state.lock().is_side = true;
    side.set_sent_from(owner.sent_from());
    side.set_wire(owner.wire());
    let weak = Arc::downgrade(owner);
    let request_id = key.to_owned();
    let sent = parking_lot::Mutex::new(SentViews::default());
    side.subscribe(Arc::new(move |msg| {
      let Some(owner) = weak.upgrade() else { return };
      let mut sent = sent.lock();
      let (session, patch, error) = match msg {
        HostMsg::Session { session, parts, .. } => match sent.deliver_branch(parts.as_ref(), DiffOptions { text_appends: true }) {
          Delivery::Stale => return,
          Delivery::Whole => (Some(session), None, None),
          Delivery::Patch(patch) => (None, Some(patch), None),
          Delivery::Window(window) => (Some(window.into()), None, None),
        },
        HostMsg::NoSession => (None, None, Some(t("host.forkStale").to_string())),
        HostMsg::SessionUnavailable { reason, .. } => (None, None, Some(reason)),
        _ => return,
      };
      owner.emit(HostMsg::SideChat { request_id: request_id.clone(), session, patch, error });
    }));
    {
      let mut state = owner.state.lock();
      if state.detached || state.active_id.as_deref() != Some(parent) {
        drop(state);
        self.detach(&side);
        return Err(anyhow!(t("host.forkStale")));
      }
      state.side_views.insert(key.to_owned(), side.clone());
    }
    let result = match op {
      SideChatOp::Create { .. } => {
        let Some((source, running, at, agent)) = prepared_create else {
          return Err(anyhow!(t("host.forkStale")));
        };
        let options = super::fork::ForkOptions {
          turn_index: Some(at.map_or(-1, |i| i as i64)),
          agent: Some(agent),
          branch: Some(true),
          side_chat: true,
        };
        let res = self.fork_record(&side, source, running, None, options).await;
        // If the overlay closed with `discard_empty` (or switched agents) while `start()` / `start_fork()`
        // was still running, clean up the stale unprompted draft so no ghost session or process lingers.
        // Pop-out closes with `discard_empty = false` and must not race with the new OS window attaching.
        let still_attached = owner.state.lock().side_views.get(key).is_some_and(|v| Arc::ptr_eq(v, &side));
        if !still_attached {
          let discard = side.state.lock().discard_on_detach;
          let created_id = side.active_id();
          self.detach(&side);
          if discard && let Some(id) = created_id {
            self.discard_empty_side_chat(&id, None).await;
          }
        }
        res
      }
      SideChatOp::Open { id } => {
        self.select_session_for(&side, &id).await;
        Ok(())
      }
      SideChatOp::Close { .. } | SideChatOp::Handoff { .. } => Err(anyhow!(t("host.forkStale"))),
    };
    if result.is_err() {
      self.close_side(owner, key, false);
    }
    result
  }
}
