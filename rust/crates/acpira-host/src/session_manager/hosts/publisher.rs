//! Local run: offer only this host's sessions on its existing peer link. A subscription never loads a record,
//! starts an agent or follows a session this engine is itself following.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use acpira_shared::protocol::{HostMsg, WebviewMsg};
use acpira_shared::remote::parse_remote_folder;
use acpira_shared::session_patch::{ViewParts, session_patch};
use acpira_shared::sidecar::PeerRequest;
use serde_json::{Value, json};

use super::{FEED_FEATURE, HostRun, SessionManager, YIELD_SETTLE};
use crate::acp::session::AcpSession;
use crate::i18n::t;
use crate::remote::host_store::HostMirror;

#[derive(Default)]
pub(super) struct Publisher {
  control: bool,
  offered: Option<Vec<Value>>,
  watches: HashMap<String, Watch>,
}

struct Watch {
  token: u64,
  epoch: u64,
  sent: Option<ViewParts>,
  waiting: bool,
  nodes: HashMap<String, Option<i64>>,
}

impl Publisher {
  pub(super) fn new(control: bool) -> Self {
    Self { control, ..Default::default() }
  }

  pub(super) fn clear(&mut self) {
    self.offered = None;
    self.watches.clear();
  }

  pub(super) fn set_control(&mut self, control: bool) -> bool {
    if control == self.control { return false; }
    self.control = control;
    self.clear();
    true
  }
}

impl HostRun {
  fn feed(&self, update: Value) {
    self.send(json!({ "type": "sessionFeed", "update": update }));
  }

  fn publish(&self, s: &AcpSession) {
    let nodes = {
      let publisher = self.publisher.lock();
      let Some(w) = publisher.watches.get(&s.id).filter(|w| w.epoch == s.epoch && !w.waiting) else { return };
      w.nodes.clone()
    };
    // Never take a session lock under the publisher lock. The ack re-reads the latest view, so a slow link
    // coalesces all intervening changes without retaining a queue of growing text blocks.
    let msg = s.view_msg();
    let HostMsg::Session { parts: Some(next), .. } = &msg else { return };
    let children: Vec<_> = nodes.into_iter().filter_map(|(id, rev)| Some((id.clone(), s.subagent_transcript_if_newer(&id, rev)?))).collect();
    let mut publisher = self.publisher.lock();
    let Some(w) = publisher.watches.get_mut(&s.id).filter(|w| w.epoch == s.epoch && !w.waiting) else { return };
    let token = w.token;
    for (node, (turns, rev, running)) in children {
      let Some(last) = w.nodes.get_mut(&node) else { continue };
      if last.is_some_and(|old| old >= rev) { continue; }
      *last = Some(rev);
      let body = HostMsg::Subagent { session_id: s.id.clone(), subagent_id: node, rev, running, pending_blobs: false, turns: turns.into(), parts: None };
      self.feed(json!({ "kind": "view", "id": s.id, "token": token, "body": body }));
    }
    if w.sent.as_ref().is_some_and(|p| p.0.rev >= next.0.rev) { return; }
    let patch = w.sent.as_ref().and_then(|p| session_patch(&p.0, &next.0));
    let mut body = match patch {
      Some(patch) => json!({ "type": "sessionPatch", "patch": patch }),
      None => json!(msg),
    };
    let Some(folder) = s.remote_folder() else { return };
    let head = if body.get("patch").is_some() { &mut body["patch"]["view"] } else { &mut body["session"] };
    head["cwd"] = json!(folder.path);
    w.sent = Some(next.clone());
    w.waiting = true;
    self.feed(json!({ "kind": "view", "id": s.id, "token": token, "body": body }));
  }
}

impl SessionManager {
  pub fn set_feed_mirror(&self, mirror: Weak<HostMirror>) {
    *self.hosts.mirror.write() = mirror;
  }

  pub(in crate::session_manager) fn offer_sessions(&self, live: &[Value]) {
    let runs: Vec<_> = self.hosts.runs.lock().values().cloned().collect();
    for run in runs {
      if !*run.up.borrow() || !run.has_feature(FEED_FEATURE) { continue; }
      let sessions: Vec<_> = live.iter().filter_map(|s| {
        let folder = parse_remote_folder(s.get("cwd")?.as_str()?)?;
        if folder.alias != run.alias { return None; }
        let mut row = s.clone();
        row["cwd"] = json!(folder.path);
        Some(row)
      }).collect();
      let mut publisher = run.publisher.lock();
      if publisher.offered.as_ref() == Some(&sessions) { continue; }
      publisher.watches.retain(|id, _| sessions.iter().any(|s| s["id"].as_str() == Some(id)));
      run.feed(json!({ "kind": "offer", "sessions": sessions, "control": publisher.control }));
      publisher.offered = Some(sessions);
    }
  }

  fn publisher_for(&self, s: &AcpSession) -> Option<Arc<HostRun>> {
    let folder = s.remote_folder()?;
    self.hosts.runs.lock().get(&folder.alias).cloned()
  }

  pub(in crate::session_manager) fn ssh_watching(&self, s: &AcpSession) -> bool {
    self.publisher_for(s).is_some_and(|run| run.publisher.lock().watches.contains_key(&s.id))
  }

  pub(in crate::session_manager) fn publish_ssh_view(&self, s: &AcpSession) {
    if let Some(run) = self.publisher_for(s) { run.publish(s); }
  }

  pub(super) fn on_follow(self: &Arc<Self>, run: &Arc<HostRun>, env: Value) {
    let (Some(id), Some(token), Ok(req)) = (env["id"].as_str(), env["token"].as_u64(), serde_json::from_value::<PeerRequest>(env["request"].clone())) else { return };
    // Bind asynchronous replies to this connection, never to its successor, even if it reuses a request number.
    let Some(out) = run.out.lock().clone() else { return };
    let reply = move |seq: u64, error: Option<String>, queued: Vec<acpira_shared::transcript::QueuedPrompt>| {
      let _ = out.send(json!({ "type": "sessionFeed", "update": { "kind": "result", "seq": seq, "error": error, "queued": queued } }));
    };
    let s = self.live(id).filter(|s| s.remote_folder().is_some_and(|f| f.alias == run.alias));
    let Some(s) = s else {
      if let PeerRequest::Action { seq, .. } | PeerRequest::Release { seq } = req { reply(seq, Some(t("history.unavailable")), vec![]); }
      return;
    };
    let mut publisher = run.publisher.lock();
    let offered = publisher.offered.as_ref().is_some_and(|rows| rows.iter().any(|r| r["id"] == id));
    let current = publisher.watches.get_mut(id).filter(|w| w.token == token && w.epoch == s.epoch);
    match req {
      PeerRequest::Watch => {
        if !offered { return; }
        publisher.watches.insert(id.to_owned(), Watch { token, epoch: s.epoch, sent: None, waiting: false, nodes: HashMap::new() });
      }
      PeerRequest::Ack => {
        let Some(w) = current else { return };
        w.waiting = false;
      }
      PeerRequest::Unwatch => {
        if current.is_some() { publisher.watches.remove(id); }
        return;
      }
      PeerRequest::Nodes { ids } => {
        let Some(w) = current else { return };
        w.nodes = ids.into_iter().map(|n| (n, None)).collect();
      }
      PeerRequest::Action { seq, message } => {
        let watched = current.is_some();
        if !publisher.control || self.yielding.lock().contains(id) {
          reply(seq, Some(t("history.unavailable")), vec![]);
          return;
        }
        let Ok(m) = serde_json::from_value::<WebviewMsg>(message) else {
          reply(seq, Some(t("history.unavailable")), vec![]);
          return;
        };
        // Only a rename may target a listed session without an open view. It must name the offered id
        // explicitly. Execution still needs the current watch token and the same session.
        let allowed = match &m {
          WebviewMsg::RenameSession { id: target, .. } => token == 0 && offered && target == id,
          _ => watched && super::feed::controllable(&m) && super::super::session_id_of(&m).is_none_or(|sid| sid == id),
        };
        if !allowed {
          reply(seq, Some(t("history.unavailable")), vec![]);
          return;
        }
        drop(publisher);
        let me = self.clone();
        crate::util::run_prefix(async move {
          let result = me.run_forwarded(s.id.clone(), json!(m)).await;
          reply(seq, result.err(), vec![]);
        });
        return;
      }
      PeerRequest::Release { seq } => {
        // Existing explicit takeovers can stop a copy even without remote control. Settle and save first.
        if !offered || (token != 0 && current.is_none()) {
          reply(seq, Some(t("history.unavailable")), vec![]);
          return;
        }
        drop(publisher);
        let me = self.clone();
        let alias = run.alias.clone();
        tokio::spawn(async move {
          match me.release_to_host(&s, &alias).await {
            Ok(queued) => reply(seq, None, queued),
            Err(e) => reply(seq, Some(e.to_string()), vec![]),
          }
        });
        return;
      }
    }
    drop(publisher);
    run.publish(&s);
  }

  async fn release_to_host(self: &Arc<Self>, s: &Arc<AcpSession>, alias: &str) -> anyhow::Result<Vec<acpira_shared::transcript::QueuedPrompt>> {
    let mirror = self.hosts.mirror.read().upgrade().ok_or_else(|| anyhow::anyhow!(t("history.unavailable")))?;
    let id = &s.id;
    if !self.yielding.lock().insert(id.clone()) { anyhow::bail!(t("host.sessionBusyElsewhere")); }
    s.handing_off.store(true, Ordering::Release);
    let outcome = async {
      if self.live(id).is_none_or(|l| !Arc::ptr_eq(&l, s)) { anyhow::bail!(t("history.unavailable")); }
      if s.in_flight() {
        s.cancel_for_handover().await;
        let start = tokio::time::Instant::now();
        while s.is_running() && start.elapsed() < YIELD_SETTLE { tokio::time::sleep(Duration::from_millis(50)).await; }
        if s.is_running() { anyhow::bail!(t("host.sessionBusyElsewhere")); }
      }
      self.deps.store.flush(s.clone()).await?;
      mirror.upload_for_handover(alias, id).await?;
      let taken_entries = s.take_stall().queue;
      let wire_queued: Vec<acpira_shared::transcript::QueuedPrompt> = taken_entries
        .iter()
        .map(|q| acpira_shared::transcript::QueuedPrompt {
          id: q.id.clone(),
          text: q.text.clone(),
          attachments: q.prepared.attachments.clone(),
          sending: None,
        })
        .collect();
      Ok::<_, anyhow::Error>((wire_queued, taken_entries))
    }.await;
    match outcome {
      Err(e) => {
        self.yielding.lock().remove(id);
        s.handing_off.store(false, Ordering::Release);
        s.flush_queue();
        Err(e)
      }
      Ok((wire_queued, taken_entries)) => {
        // Fence new turns through the ownership write; restore `taken_entries` only if the handover genuinely aborted
        // before the host committed ownership or parked the queue there.
        let (me, session, alias) = (self.clone(), s.clone(), alias.to_owned());
        tokio::spawn(async move {
          let id = &session.id;
          let changed = mirror.await_handover(&alias, id).await;
          me.yielding.lock().remove(id);
          if changed {
            mirror.finish_handover(&alias, id).await;
          } else {
            if !taken_entries.is_empty() {
              session.restore_queue(taken_entries);
            }
            session.handing_off.store(false, Ordering::Release);
            session.flush_queue();
          }
        });
        Ok(wire_queued)
      }
    }
  }
}
