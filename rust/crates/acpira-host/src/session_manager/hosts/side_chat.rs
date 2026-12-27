//! A peer shares one shown view across pages. Each floating pane still needs its own subscription,
//! branch-relative patch base and request namespace. A standalone window already shows the child.

use std::sync::{Arc, Weak};

use acpira_shared::protocol::{HostMsg, SideChatOp};
use acpira_shared::session_patch::{Delivery, DiffOptions, SentViews, ViewParts};
use anyhow::{Result, anyhow, ensure};
use serde_json::{Value, json};

use super::{HostRun, SIDE_CHAT_FEATURE, SessionManager, Shown, Viewer};
use crate::i18n::{t, tp};

pub(super) struct Route {
  owner: Weak<Viewer>,
  key: String,
  active: String,
  view_id: String,
  // None for one-shot handoffs from the main view or a standalone window.
  branch: Option<Box<Branch>>,
}

struct Branch {
  child: Option<String>,
  shown: Shown,
  sent: SentViews,
}

impl Route {
  fn matches(&self, owner: &Viewer, key: &str) -> bool {
    self.key == key && self.owner.as_ptr() == std::ptr::from_ref(owner)
  }

  fn viewer(&self) -> Option<Arc<Viewer>> {
    self.owner.upgrade().filter(|v| v.active_id().as_deref() == Some(&self.active))
  }

  fn reply(&self, error: Option<String>) {
    if let Some(v) = self.viewer() {
      v.emit(HostMsg::SideChat { request_id: self.key.clone(), session: None, patch: None, error });
    }
  }

  fn deliver(&mut self, msg: HostMsg) {
    let Some(v) = self.viewer() else { return };
    let Some(b) = self.branch.as_mut() else { return };
    let HostMsg::Session { session, parts, .. } = msg else { return };
    // The peer already cut the inherited prefix. Delivering a second branch window would cut it twice.
    let (session, patch) = match b.sent.deliver_with_options(parts.as_ref(), DiffOptions { text_appends: true }) {
      Delivery::Stale => return,
      Delivery::Whole => (Some(session), None),
      Delivery::Patch(patch) => (None, Some(patch)),
      Delivery::Window(window) => (Some(window.into()), None),
    };
    v.emit(HostMsg::SideChat { request_id: self.key.clone(), session, patch, error: None });
  }
}

impl HostRun {
  pub(super) fn supports_side_chat(&self) -> bool {
    *self.up.borrow() && self.has_feature(SIDE_CHAT_FEATURE)
  }

  pub(super) fn side_parts(&self, id: &str) -> Option<ViewParts> {
    self.sides.lock().values().find_map(|r| {
      let b = r.branch.as_ref()?;
      b.shown.parts.as_ref().filter(|p| p.0.id == id).cloned()
    })
  }

  pub(super) fn host_parts(&self, id: &str) -> Option<ViewParts> {
    let whole = self.shown.lock().get(id).and_then(|s| s.parts.clone());
    whole.or_else(|| self.side_parts(id))
  }

  fn close_route(&self, token: &str, route: &Route, discard: bool) {
    if route.branch.is_some() {
      self.send_to_view(&route.view_id, json!({
        "type": "sideChat", "sessionId": route.active, "requestId": token,
        "op": { "action": "close", "discardEmpty": discard },
      }));
    }
  }

  pub(super) fn disconnect_sides(&self) {
    let gone = std::mem::take(&mut *self.sides.lock());
    for route in gone.into_values() {
      route.reply(Some(tp("host.remoteUnreachable", &[("host", &self.alias)])));
    }
  }
}

impl SessionManager {
  pub(in crate::session_manager) fn close_host_sides(&self, owner: &Viewer) {
    let runs: Vec<_> = self.hosts.runs.lock().values().cloned().collect();
    for run in runs {
      let gone: Vec<_> = run.sides.lock().extract_if(|_, r| std::ptr::eq(r.owner.as_ptr(), owner)).collect();
      for (token, route) in gone {
        run.close_route(&token, &route, true);
        // The page may still be holding a first prompt until the id arrives. Settle it on a switch.
        if route.branch.as_ref().is_some_and(|b| b.shown.parts.is_none()) && !owner.state.lock().detached {
          owner.emit(HostMsg::SideChat {
            request_id: route.key, session: None, patch: None, error: Some(t("host.forkStale").to_string()),
          });
        }
      }
    }
  }

  pub(in crate::session_manager) fn host_side_chat(
    &self, owner: &Arc<Viewer>, parent: &str, key: &str, op: &SideChatOp,
  ) -> Option<Result<()>> {
    let active = owner.active_id()?;
    let run = self.host_of(&active)?;
    Some(self.send_host_side(&run, owner, &active, parent, key, op))
  }

  fn send_host_side(
    &self, run: &HostRun, owner: &Arc<Viewer>, active: &str, parent: &str, key: &str, op: &SideChatOp,
  ) -> Result<()> {
    let stale = || anyhow!(t("host.forkStale"));
    let unreachable = || anyhow!(tp("host.remoteUnreachable", &[("host", &run.alias)]));
    let standalone = active != parent;
    let closing = matches!(op, SideChatOp::Close { .. });
    // A late overlay close can arrive after selection moved to another child of the same parent.
    if closing && (!run.supports_side_chat() || (standalone && key != "standalone")) { return Ok(()); }
    ensure!(*run.up.borrow(), "{}", unreachable());
    ensure!(run.has_feature(SIDE_CHAT_FEATURE), "{}", tp("host.forkBranchUnsupported", &[("host", &run.alias)]));
    if let SideChatOp::Create { agent, .. } = op {
      ensure!(!(self.deps.agent_prefs)().disabled.contains(agent), "{}", t("settings.mcp.disabled"));
    }
    // A shared child on the peer represents every local reader. Never let one window discard or replace it for others.
    if standalone && !matches!(op, SideChatOp::Handoff { .. }) {
      if closing && !self.viewers_on(active, Some(owner)).is_empty() { return Ok(()); }
      ensure!(!matches!(op, SideChatOp::Open { .. }) && self.viewers_on(active, Some(owner)).is_empty(), "{}", stale());
    }
    let view_id = run.shown.lock().get(active).filter(|s| s.host_rev.is_some()).map(|s| s.view_id.clone()).ok_or_else(unreachable)?;
    let mut sides = run.sides.lock();
    {
      let state = owner.state.lock();
      ensure!(!state.detached && state.active_id.as_deref() == Some(active), "{}", stale());
    }
    let existing = sides.iter().find(|(_, r)| r.matches(owner, key) && r.active == active).map(|(k, _)| k.clone());
    let mut register = false;
    let token = match op {
      SideChatOp::Close { .. } => {
        if let Some(token) = existing {
          sides.remove(&token);
          token
        } else if standalone {
          run.next_view_id()
        } else {
          return Ok(());
        }
      }
      SideChatOp::Handoff { id, .. } if id != active => {
        let token = existing.ok_or_else(stale)?;
        let branch = sides.get(&token).filter(|r| r.view_id == view_id).and_then(|r| r.branch.as_ref()).ok_or_else(stale)?;
        ensure!(branch.child.as_deref() == Some(id), "{}", stale());
        token
      }
      _ => {
        ensure!(standalone || !matches!(op, SideChatOp::Handoff { .. }), "{}", stale());
        if let Some(old) = existing && let Some(route) = sides.remove(&old) {
          run.close_route(&old, &route, false);
        }
        let token = run.next_view_id();
        let branch = (!standalone).then(|| Box::new(Branch {
          child: match op { SideChatOp::Open { id } => Some(id.clone()), _ => None },
          shown: Shown::new(view_id.clone(), run.view_epoch),
          sent: SentViews::default(),
        }));
        sides.insert(token.clone(), Route {
          owner: Arc::downgrade(owner), active: active.to_owned(), key: key.to_owned(), view_id: view_id.clone(), branch,
        });
        register = true;
        token
      }
    };
    let msg = json!({ "type": "sideChat", "sessionId": parent, "requestId": token, "op": op });
    if !run.send_to_view(&view_id, msg) {
      if register { sides.remove(&token); }
      return Err(unreachable());
    }
    Ok(())
  }

  pub(super) fn on_host_side(self: &Arc<Self>, run: &Arc<HostRun>, view_id: &str, msg: &Value) {
    let Some(token) = msg["requestId"].as_str() else { return };
    let mut sides = run.sides.lock();
    let Some(route) = sides.get_mut(token).filter(|r| r.view_id == view_id) else { return };
    let (whole, patch) = (msg.get("session"), msg.get("patch"));
    let Some(step) = whole.or(patch) else {
      let error = msg["error"].as_str().map(str::to_owned);
      let finished = route.branch.as_ref().is_none_or(|b| b.shown.parts.is_none());
      route.reply(error);
      if finished && let Some(done) = sides.remove(token) {
        run.close_route(token, &done, false);
      }
      return;
    };
    let Some(b) = route.branch.as_mut() else { return };
    let Some(id) = step["id"].as_str() else { return };
    if b.child.as_ref().is_some_and(|child| child != id) || id == route.active { return; }
    let refs = self.missing_host_blobs(id, Some(step));
    if whole.is_some() {
      b.sent.clear();
    } else if b.shown.host_rev.is_none() && b.child.is_some() {
      return;
    }
    let Some(view) = b.shown.receive(run, id, whole, patch, &refs, self.next_mirror_rev()) else {
      b.shown.host_rev = None;
      // Re-open only the subscription. Creating or handing off again would duplicate work.
      run.send_to_view(view_id, json!({
        "type": "sideChat", "sessionId": route.active, "requestId": token, "op": { "action": "open", "id": id },
      }));
      return;
    };
    b.child = Some(id.to_owned());
    route.deliver(view);
    drop(sides);
    self.fetch_host_blobs(run, id, refs);
  }

  pub(super) fn refresh_side_auth(&self, run: &HostRun) {
    self.refresh_side_views(run, |_, _| true);
  }

  pub(super) fn refresh_side_views(&self, run: &HostRun, mut update: impl FnMut(&str, &mut Shown) -> bool) {
    for route in run.sides.lock().values_mut() {
      let Some(branch) = &mut route.branch else { continue };
      if let Some(id) = &branch.child && update(id, &mut branch.shown)
        && let Some(msg) = branch.shown.refresh(run, self.next_mirror_rev())
      {
        route.deliver(msg);
      }
    }
  }
}
