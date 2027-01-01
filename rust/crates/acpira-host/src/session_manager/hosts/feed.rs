//! Workspace side of local-run subscriptions. The on-disk copy identifies its owner; a peer offer alone never
//! grants a route. One subscription per visible copy, shared by all windows and peers watching this host.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use acpira_shared::protocol::{HostMsg, WebviewMsg};
use acpira_shared::sidecar::{PeerRequest, PeerUpdate, SidecarMsg};
use acpira_shared::transcript::{QueuedPrompt, SessionSummary};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{HostRun, SessionManager, Shown, Viewer, events};
use crate::acp::session::AcpSession;
use crate::i18n::{t, tp};
use crate::store::record::SessionRecord;

pub(super) type Reply = Result<Vec<QueuedPrompt>, String>;
type Sender = Arc<dyn Fn(SidecarMsg) + Send + Sync>;

#[derive(Default)]
pub(super) struct Feeds {
  peers: HashMap<u64, Peer>,
  watching: HashMap<String, Follow>,
  pending: HashMap<(u64, u64), oneshot::Sender<Reply>>,
  seq: u64,
}

struct Peer {
  machine: String,
  send: Sender,
  control: bool,
  rows: HashMap<String, SessionSummary>,
}

struct Follow {
  wire: u64,
  token: u64,
  machine: String,
  control: bool,
  view: Shown,
  nodes: HashSet<String>,
}

impl Feeds {
  fn next(&mut self) -> u64 {
    self.seq += 1;
    self.seq
  }

  fn owner(&self, machine: &str, id: &str, cwd: &str, agent: &str) -> Option<u64> {
    self.peers.iter().filter(|(_, p)| p.machine == machine && p.rows.get(id).is_some_and(|s| s.cwd == cwd && s.agent == agent)).map(|(&wire, _)| wire).max()
  }

  fn send(&self, id: &str, request: PeerRequest) {
    if let Some(w) = self.watching.get(id) && let Some(p) = self.peers.get(&w.wire) {
      (p.send)(SidecarMsg::SessionFollow { id: id.into(), token: w.token, request });
    }
  }

  fn remove(&mut self, id: &str) -> Option<Follow> {
    self.send(id, PeerRequest::Unwatch);
    self.watching.remove(id)
  }

  fn request(&mut self, wire: u64, id: &str, token: u64, message: Option<Value>) -> Option<(u64, oneshot::Receiver<Reply>)> {
    let seq = self.next();
    let (tx, rx) = oneshot::channel();
    let p = self.peers.get(&wire)?;
    self.pending.insert((wire, seq), tx);
    let request = match message {
      Some(message) => PeerRequest::Action { seq, message },
      None => PeerRequest::Release { seq },
    };
    (p.send)(SidecarMsg::SessionFollow { id: id.into(), token, request });
    Some((seq, rx))
  }
}

pub(super) fn controllable(m: &WebviewMsg) -> bool {
  use WebviewMsg as W;
  matches!(m, W::Send { .. } | W::Stop { .. } | W::Permission { .. } | W::Answer { .. } | W::BuildPlan { .. }
    | W::Dequeue { .. } | W::SendQueued { .. } | W::SteerQueued { .. } | W::EditQueued { .. }
    | W::CancelSubagent { .. } | W::StopCommand { .. } | W::StopAsyncTask { .. })
}

impl SessionManager {
  pub(crate) fn peer_update(&self, wire: u64, machine: String, send: Sender, update: PeerUpdate) {
    match update {
      PeerUpdate::Offer { sessions, control } => {
        let rows = sessions.into_iter().map(|s| (s.id.clone(), s)).collect();
        self.hosts.feeds.lock().peers.insert(wire, Peer { machine, send, rows, control });
        self.refresh_feeds();
      }
      PeerUpdate::View { id, token, body } => self.receive_view(wire, &id, token, body),
      PeerUpdate::Result { seq, error, queued } => {
        if let Some(tx) = self.hosts.feeds.lock().pending.remove(&(wire, seq)) {
          let _ = tx.send(match error { Some(e) => Err(e), None => Ok(queued) });
        }
      }
    }
  }

  pub(crate) fn feed_left(&self, wire: u64) {
    {
      let mut feeds = self.hosts.feeds.lock();
      if feeds.peers.remove(&wire).is_none() { return; }
      feeds.pending.retain(|(w, _), _| *w != wire);
    }
    self.refresh_feeds();
  }

  fn refresh_feeds(&self) {
    let ids = self.state.lock().copies.clone();
    for id in ids { self.sync_feed(&id); }
    self.emit_sessions();
  }

  pub(in crate::session_manager) fn feed_summaries(&self) -> HashMap<String, SessionSummary> {
    let feeds = self.hosts.feeds.lock();
    feeds.peers.iter().flat_map(|(&wire, p)| {
      let watching = &feeds.watching;
      p.rows.iter().filter_map(move |(id, row)| {
        if watching.get(id).is_some_and(|w| w.wire != wire) { return None; }
        Some((id.clone(), row.clone()))
      })
    }).collect()
  }

  pub(in crate::session_manager) fn feed_msg(&self, id: &str) -> Option<HostMsg> {
    self.hosts.feeds.lock().watching.get(id)?.view.msg.clone()
  }

  pub(in crate::session_manager) fn sync_feed(&self, id: &str) -> bool {
    let mirror = self.mirror_of(id);
    let Some((copy, owner)) = mirror.as_ref().and_then(|m| Some((m, m.copy_owner.as_ref()?))) else {
      self.hosts.feeds.lock().remove(id);
      return false;
    };
    let mut feeds = self.hosts.feeds.lock();
    let wire = feeds.owner(&owner.machine, id, &copy.cwd, &copy.agent);
    if let Some(wire) = wire {
      let control = feeds.peers[&wire].control;
      if feeds.watching.get(id).is_some_and(|w| w.wire == wire && w.control == control) { return true; }
      feeds.remove(id);
      let token = feeds.next();
      feeds.watching.insert(id.into(), Follow {
        wire, token, machine: owner.machine.clone(), control, view: Shown::new(String::new(), self.mirror_epoch), nodes: HashSet::new(),
      });
      feeds.send(id, PeerRequest::Watch);
      drop(feeds);
      self.sync_feed_nodes();
      return true;
    }
    let Some(w) = feeds.watching.get(id) else { return false };
    if w.machine != owner.machine || feeds.peers.contains_key(&w.wire)
      || (w.wire == 0 && feeds.peers.values().any(|p| p.machine == w.machine))
    {
      feeds.remove(id);
      drop(feeds);
      self.emit_session(copy);
      return false;
    }
    // Losing the owner during a turn must not replace the latest output with an older disk copy.
    if w.wire == 0 { return false; }
    let Some(mut w) = feeds.remove(id) else { return false };
    let msg = disconnected(&mut w.view, id, self.next_mirror_rev());
    if msg.is_some() {
      w.wire = 0;
      w.control = false;
      feeds.watching.insert(id.into(), w);
    }
    drop(feeds);
    if let Some(msg) = msg { self.emit_feed(id, msg); }
    false
  }

  pub(in crate::session_manager) fn sync_feed_nodes(&self) {
    let observed = self.wanted_nodes();
    let mut feeds = self.hosts.feeds.lock();
    let mut changes = vec![];
    for (id, w) in &mut feeds.watching {
      let ids: HashSet<_> = observed.iter().filter(|(sid, _)| sid == id).map(|(_, n)| n.clone()).collect();
      if w.nodes != ids {
        changes.push((id.clone(), PeerRequest::Nodes { ids: ids.iter().cloned().collect() }));
        w.view.children.retain(|node, _| ids.contains(node));
        w.nodes = ids;
      }
    }
    for (id, req) in changes { feeds.send(&id, req); }
  }

  fn receive_view(&self, wire: u64, id: &str, token: u64, body: Value) {
    let Some(copy) = self.mirror_of(id) else { return };
    let Some(owner) = copy.copy_owner.as_ref() else { return };
    let mut feeds = self.hosts.feeds.lock();
    let Some(w) = feeds.watching.get_mut(id).filter(|w| w.wire == wire && w.token == token && w.machine == owner.machine) else { return };
    if body["type"] == "subagent" {
      let Some(node) = body["subagentId"].as_str() else { return };
      if !w.nodes.contains(node) { return; }
      let refs = self.missing_host_blobs(id, body.get("turns"));
      let Some(msg) = w.view.receive_child(id, &body, &refs, self.next_mirror_rev()) else { return };
      drop(feeds);
      self.emit_feed(id, msg);
      return;
    }
    let refs = self.missing_host_blobs(id, body.get("session").or_else(|| body.get("patch")));
    w.view.absent.extend(refs);
    let Some(msg) = w.rebuild(&copy, &body, self.next_mirror_rev()) else {
      // A bad patch base starts a fresh subscription. Never acknowledge it as applied.
      if body.get("patch").is_some() {
        feeds.remove(id);
        drop(feeds);
        self.sync_feed(id);
      }
      return;
    };
    feeds.send(id, PeerRequest::Ack);
    drop(feeds);
    if let Some(tx) = self.state.lock().first_push.get(id) { tx.send_replace(true); }
    self.emit_feed(id, msg);
  }

  /// The helper writes the record before its blobs. Check on the existing mirror poll even when the
  /// record stamp hasn't changed: a settled child won't send another view when its upload completes.
  pub(in crate::session_manager) fn refresh_feed_blobs(&self, id: &str) {
    let landed = |name: &str| self.deps.store.blob_path(id, name).is_some_and(|p| p.is_file());
    let mut feeds = self.hosts.feeds.lock();
    let Some(w) = feeds.watching.get_mut(id) else { return };
    let mut messages = w.view.refresh_children(id, self, landed);
    let before = w.view.absent.len();
    w.view.absent.retain(|name| !landed(name));
    if w.view.absent.len() != before && let Some(msg) = w.view.republish(id, self.next_mirror_rev()) {
      messages.push(msg);
    }
    drop(feeds);
    for msg in messages { self.emit_feed(id, msg); }
  }

  fn emit_feed(&self, id: &str, msg: HostMsg) {
    for v in self.viewers_on(id, None) { v.emit(msg.clone()); }
  }

  pub(super) fn host_views_disconnected(&self, run: &HostRun) {
    run.disconnect_sides();
    let messages: Vec<_> = run.shown.lock().iter_mut().filter_map(|(id, s)| {
      s.host_rev = None;
      let rev = self.next_mirror_rev();
      disconnected(s, id, rev).or_else(|| s.refresh(run, rev)).map(|msg| (id.clone(), msg))
    }).collect();
    for (id, msg) in messages { self.emit_feed(&id, msg); }
    self.emit_sessions();
  }

  pub(in crate::session_manager) async fn feed_action(&self, v: &Viewer, id: &str, m: &WebviewMsg) -> Option<Result<()>> {
    let active = v.active_id();
    let (wire, seq, rx) = {
      let mut feeds = self.hosts.feeds.lock();
      let w = feeds.watching.get(id)?;
      if active.as_deref() != Some(id) || !w.control || !controllable(m) || w.view.msg.is_none() {
        return Some(Err(anyhow!(t("history.unavailable"))));
      }
      let (wire, token) = (w.wire, w.token);
      let (seq, rx) = feeds.request(wire, id, token, Some(json!(m)))?;
      (wire, seq, rx)
    };
    // A send may last the entire turn. Its link owns the waiter; nothing retries on a disconnect.
    let result = rx.await;
    self.hosts.feeds.lock().pending.remove(&(wire, seq));
    Some(result.map_err(|_| anyhow!(t("history.unavailable"))).and_then(|r| r.map(|_| ()).map_err(|e| anyhow!(e))))
  }

  /// A list rename targets its own id, even from a phone that deselects the chat when opening the list.
  /// Match the saved owner before sending. Never take its lease or retry locally after a lost reply.
  pub(in crate::session_manager) async fn rename_on_feed(&self, id: &str, title: &str) -> Option<Result<()>> {
    let (owner, cwd, agent) = if let Some(copy) = self.mirror_of(id) {
      (copy.copy_owner.clone()?, copy.cwd.clone(), copy.agent.clone())
    } else {
      let stamp = self.deps.store.copy_header(id).await?;
      (stamp.copy_of?, stamp.cwd, stamp.agent)
    };
    let unavailable = || {
      let name = if owner.name.trim().is_empty() { t("host.sessionCopyAnother") } else { owner.name.clone() };
      anyhow!(tp("host.renameOnOwner", &[("machine", &name)]))
    };
    let (wire, seq, rx) = {
      let mut feeds = self.hosts.feeds.lock();
      let Some(wire) = feeds.owner(&owner.machine, id, &cwd, &agent) else {
        // As in copy_running_note, a stale flag from this machine is not a remote lock.
        let running_elsewhere = owner.running && owner.machine != crate::remote::host_store::this_machine().0;
        return (running_elsewhere || feeds.watching.contains_key(id)).then(|| Err(unavailable()));
      };
      if !feeds.peers[&wire].control { return Some(Err(unavailable())); }
      let msg = json!({ "type": "renameSession", "id": id, "title": title });
      let (seq, rx) = feeds.request(wire, id, 0, Some(msg))?;
      (wire, seq, rx)
    };
    let result = tokio::time::timeout(super::QUERY_WAIT, rx).await;
    self.hosts.feeds.lock().pending.remove(&(wire, seq));
    Some(match result {
      Ok(Ok(Ok(_))) => Ok(()),
      Ok(Ok(Err(e))) => Err(anyhow!(e)),
      _ => Err(unavailable()),
    })
  }

  /// Report `(turn_count, is_running, is_connected)` for an active unwindowed `sessionFeed` subscription (`watching`),
  /// without replacing persisted transcript records (which retain omitted `DiffSource` blob references).
  pub(in crate::session_manager) fn feed_state(&self, id: &str) -> Option<(usize, bool, bool)> {
    let feeds = self.hosts.feeds.lock();
    let parts = feeds.watching.get(id)?.view.parts.as_ref()?.clone();
    drop(feeds);
    let head: Value = serde_json::from_str(parts.0.head.get()).ok()?;
    if head.get("earlier").is_some() {
      return None;
    }
    let connected = head["runDevice"]["state"].as_str() != Some("disconnected");
    let running = head.get("running").and_then(Value::as_bool) == Some(true);
    Some((parts.0.turns.len(), running, connected))
  }

  /// Called under session_op but before acquiring the store lease: the source must be able to upload its final save.
  pub(in crate::session_manager) async fn release_feed(&self, record: &SessionRecord, force: bool) -> Result<Option<Vec<QueuedPrompt>>> {
    self
      .release_feed_header(&record.id, record.copy_of.as_ref(), &record.cwd, &record.agent, force)
      .await
  }

  /// Header-only variant of `release_feed` so takeover/promotion never deserializes megabytes of turns before releasing.
  pub(in crate::session_manager) async fn release_feed_header(
    &self,
    id: &str,
    copy_of: Option<&crate::store::record::CopyOf>,
    cwd: &str,
    agent: &str,
    force: bool,
  ) -> Result<Option<Vec<QueuedPrompt>>> {
    let Some(owner) = copy_of else { return Ok(None) };
    let (wire, seq, rx) = {
      let mut feeds = self.hosts.feeds.lock();
      let Some(wire) = feeds.owner(&owner.machine, id, cwd, agent) else {
        if feeds.watching.contains_key(id) { bail!(t("host.sessionBusyElsewhere")); }
        return Ok(None);
      };
      if !force { bail!(t("host.sessionBusyElsewhere")); }
      let token = feeds.watching.get(id).filter(|w| w.wire == wire).map_or(0, |w| w.token);
      let (seq, rx) = feeds.request(wire, id, token, None).ok_or_else(|| anyhow!(t("host.sessionBusyElsewhere")))?;
      (wire, seq, rx)
    };
    let result = tokio::time::timeout(super::super::TAKEOVER_WAIT, rx).await;
    self.hosts.feeds.lock().pending.remove(&(wire, seq));
    match result {
      Ok(Ok(Ok(queued))) => Ok(Some(queued)),
      Ok(Ok(Err(e))) => Err(anyhow!(e)),
      _ => Err(anyhow!(t("host.takeOverTimeout"))),
    }
  }
}

impl Follow {
  fn rebuild(&mut self, copy: &AcpSession, body: &Value, rev: i64) -> Option<HostMsg> {
    let owner = copy.copy_owner.as_ref()?;
    let (mut head, turns, last) = if let Some(patch) = body.get("patch") {
      if patch["id"] != copy.id || patch["base"].as_i64()? != self.view.host_rev? { return None; }
      let (turns, last) = events::apply_patch(self.view.parts.as_ref()?, patch)?;
      (patch.get("view")?.clone(), turns, last)
    } else {
      events::split_view(body.get("session")?)?
    };
    if head["id"] != copy.id || head["agent"] != copy.agent || head["cwd"] != copy.cwd { return None; }
    self.view.host_rev = Some(head["rev"].as_i64()?);
    head["runDevice"] = json!({ "name": owner.name, "state": if self.control { "control" } else { "live" } });
    head["canTakeOver"] = json!(true);
    // Omit standbyCopy: even a client predating feeds must send to this owner, not auto-promote on send.
    let obj = head.as_object_mut()?;
    for key in ["standbyCopy", "remoteAuth", "accountId", "authMethods", "goalActions"] { obj.remove(key); }
    if !self.control || head["status"] != "ready" {
      head["status"] = json!("readonly");
      head["canStopCommands"] = json!(false);
    }
    let head = serde_json::value::to_raw_value(&head).ok()?;
    self.view.publish(&copy.id, &head, rev, turns, last)
  }
}

fn disconnected(s: &mut Shown, id: &str, rev: i64) -> Option<HostMsg> {
  let prev = s.parts.as_ref()?;
  let mut head: Value = serde_json::from_str(prev.0.head.get()).ok()?;
  if let Some(auth) = head.get_mut("remoteAuth").and_then(Value::as_object_mut) { auth.remove("sideChat"); }
  let device = head.get_mut("runDevice")?.as_object_mut()?;
  device.insert("state".into(), json!("disconnected"));
  head["status"] = json!("readonly");
  head["running"] = json!(false);
  head["canTakeOver"] = json!(false);
  head["canStopCommands"] = json!(false);
  s.host_rev = None;
  let head = serde_json::value::to_raw_value(&head).ok()?;
  let last = prev.0.last.as_ref().map(|l| super::LastTurnParts { head: l.head.clone(), blocks: l.blocks.clone() });
  s.publish(id, &head, rev, prev.0.turns.clone(), last)
}
