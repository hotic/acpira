//! A side chat is an ordinary durable session viewed alongside its parent. Only the subscription
//! belongs to the page. Closing the window never closes a running turn or selects the child there.

use std::sync::Arc;

use acpira_shared::protocol::{HostMsg, SideChatOp};
use acpira_shared::session_patch::{Delivery, SentViews};
use acpira_shared::sidecar::InitialView;
use anyhow::{Result, anyhow, ensure};

use super::{SessionManager, Viewer};
use crate::i18n::t;

impl SessionManager {
  pub(super) fn close_side_views(&self, owner: &Viewer) {
    let views = std::mem::take(&mut owner.state.lock().side_views);
    for view in views.into_values() {
      self.detach(&view);
    }
  }

  fn close_side(&self, owner: &Viewer, key: &str) {
    let view = owner.state.lock().side_views.remove(key);
    if let Some(view) = view {
      self.detach(&view);
    }
  }

  pub(super) async fn side_chat(self: &Arc<Self>, owner: &Arc<Viewer>, parent: &str, key: &str, op: SideChatOp) -> Result<()> {
    if op == SideChatOp::Close {
      self.close_side(owner, key);
      return Ok(());
    }
    ensure!(owner.active_id().as_deref() == Some(parent) && !owner.state.lock().is_side, "{}", t("host.forkStale"));
    let main = self.live(parent).ok_or_else(|| anyhow!(t("host.sessionBusyElsewhere")))?;
    if let SideChatOp::Handoff { id, turn_index, text } = op {
      let child = self.live(&id).ok_or_else(|| anyhow!(t("host.forkStale")))?;
      ensure!(owner.state.lock().side_views.get(key).and_then(|v| v.active_id()).as_ref() == Some(&id), "{}", t("host.forkStale"));
      let started = {
        let c = child.core.lock();
        let from = c.lineage.forked_from.as_ref().filter(|f| f.side_chat && f.session_id == parent);
        ensure!(from.is_some_and(|f| turn_index as i64 > f.turn_index), "{}", t("host.forkStale"));
        let reply = c.state.turns.get(turn_index).and_then(|t| t.as_agent()).ok_or_else(|| anyhow!(t("host.forkStale")))?;
        ensure!(reply.stop.is_some() && !text.trim().is_empty(), "{}", t("host.forkRunning"));
        reply.started_at.unwrap_or_default()
      };
      main.sent_by(&owner.sent_from());
      return main.accept_side_result(&id, turn_index, started, text).await;
    }
    if let SideChatOp::Open { id } = &op {
      ensure!(self.sessions().iter().any(|s| s.id == *id && s.side_chat_of.as_deref() == Some(parent)), "{}", t("host.forkStale"));
    }
    if let SideChatOp::Create { agent, .. } = &op {
      ensure!(!(self.deps.agent_prefs)().disabled.contains(agent), "{}", t("settings.mcp.disabled"));
    }
    self.close_side(owner, key);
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
        HostMsg::Session { session, parts, .. } => match sent.deliver(parts.as_ref()) {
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
      if state.active_id.as_deref() != Some(parent) {
        drop(state);
        self.detach(&side);
        return Err(anyhow!(t("host.forkStale")));
      }
      state.side_views.insert(key.to_owned(), side.clone());
    }
    let result = match op {
      SideChatOp::Create { agent, blank } => {
        let running = main.is_running();
        let source = main.to_record();
        let at = if blank { None } else { super::fork::last_forkable_turn(&source.turns, running) };
        let options = super::fork::ForkOptions { turn_index: Some(at.map_or(-1, |i| i as i64)), agent: Some(agent), branch: Some(true) };
        self.fork_record(&side, source, running, None, options).await
      }
      SideChatOp::Open { id } => {
        self.select_session_for(&side, &id).await;
        Ok(())
      }
      SideChatOp::Close | SideChatOp::Handoff { .. } => Err(anyhow!(t("host.forkStale"))),
    };
    if result.is_err() {
      self.close_side(owner, key);
    }
    result
  }
}
