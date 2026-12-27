//! What a host's engine pushes: its list, auth state, subagents and session views, rebuilt into this engine's own views

use std::sync::Arc;

use serde_json::value::RawValue;
use serde_json::{Value, json};

use acpira_shared::protocol::{HostMsg, RawJson};
use acpira_shared::session_patch::{LastTurnParts, ViewParts};
use acpira_shared::transcript::{SessionSummary, SummaryState};

use super::blobs::blob_refs;
use super::{HostRun, LIST_VIEW, Leaving, SessionManager, Shown, host_folder_selected, local_folder};
use crate::session_manager::{ATTENTION_SETTLE, Attention, AttentionKind};

impl SessionManager {
  /// One envelope from a host's engine
  pub(super) fn on_host_envelope(self: &Arc<Self>, run: &Arc<HostRun>, env: Value) {
    match env.get("type").and_then(Value::as_str) {
      Some("sessionFollow") if run.has_feature(super::FEED_FEATURE) => self.on_follow(run, env),
      Some("hostMessage") => {
        let view_id = env.get("viewId").and_then(Value::as_str).unwrap_or("").to_owned();
        let msg = env.get("message").cloned().unwrap_or(Value::Null);
        if msg["type"] == "sideChat" {
          self.on_host_side(run, &view_id, &msg);
          return;
        }
        let key = match msg.get("type").and_then(Value::as_str) {
          Some("init") if view_id.starts_with("lookup-") => Some(view_id.clone()),
          Some("sessionHits" | "sessionMatches") => msg.get("seq").and_then(Value::as_u64).map(|seq| format!("search-{seq}")),
          Some("controls") if view_id == LIST_VIEW => msg.get("agent").and_then(Value::as_str).map(|a| format!("controls-{a}")),
          Some("sessionMarkdown") if view_id == LIST_VIEW => msg.get("seq").and_then(Value::as_u64).map(|seq| format!("record-{seq}")),
          Some("sessionHandOver") if view_id == LIST_VIEW => msg.get("seq").and_then(Value::as_u64).map(|seq| format!("handover-{seq}")),
          Some("sessionContext") if view_id == LIST_VIEW => msg.get("seq").and_then(Value::as_u64).map(|seq| format!("context-{seq}")),
          Some("sessionContextItem") if view_id == LIST_VIEW => msg.get("seq").and_then(Value::as_u64).map(|seq| format!("context-item-{seq}")),
          Some("sessionContextRaw") if view_id == LIST_VIEW => msg.get("seq").and_then(Value::as_u64).map(|seq| format!("context-raw-{seq}")),
          Some("editTurnResult") if view_id == LIST_VIEW => msg.get("requestId").and_then(Value::as_str).map(str::to_owned),
          _ => None,
        };
        if let Some(key) = key {
          run.resolve_request(&key, msg);
          return;
        }
        if view_id == LIST_VIEW && let Some(c) = &self.deps.remote {
          let agents = match msg["type"].as_str() {
            Some("init") => msg.pointer("/state/agents"),
            Some("agents") => msg.get("agents"),
            _ => None,
          };
          if let Some(list) = agents.and_then(Value::as_array) {
            let offered = list.iter().filter(|a| a["disabled"] != true && a["available"] == true)
              .filter_map(|a| a["id"].as_str().map(str::to_owned)).collect();
            c.set_launchable_agents(&run.alias, offered);
          }
        }
        self.on_host_auth(run, &msg);
        if msg.get("type").and_then(Value::as_str) == Some("deleteSessionResult") {
          let Some(request_id) = msg.get("requestId").and_then(Value::as_str) else { return };
          let Some(undo) = msg.get("undo").and_then(Value::as_bool) else { return };
          let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
          let waiting = run.deletions.lock().remove(request_id);
          if let Some((id, viewer)) = waiting {
            if undo && error.is_none() {
              run.deleted.lock().insert(id, tokio::time::Instant::now() + crate::session_manager::TRASH_TTL);
            }
            if let Some(v) = viewer.upgrade() {
              v.emit(HostMsg::DeleteSessionResult { request_id: request_id.to_owned(), undo, error });
            }
          }
        } else if view_id == LIST_VIEW {
          self.on_host_list(run, &msg);
        } else {
          self.on_host_view(run, &view_id, &msg);
        }
      }
      Some("platformRequest") => {
        let request = env.get("request").cloned().unwrap_or(Value::Null);
        match request.get("method").and_then(Value::as_str) {
          Some("toast") => {
            let text = request.get("text").and_then(Value::as_str).unwrap_or("");
            let level = request.get("level").and_then(Value::as_str).unwrap_or("info");
            (self.deps.toast)(level, &format!("{}: {text}", run.alias));
          }
          Some("runInTerminal") => {
            if let (Some(remote), Some(command)) = (&self.deps.remote, request.get("command").and_then(Value::as_str)) {
              let title = request.get("title").and_then(Value::as_str).unwrap_or(command);
              let args: Vec<String> = request
                .get("args")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
              let (prog, ssh_args) = remote.terminal_command(&run.alias, command, &args, request.get("env").and_then(Value::as_object));
              (self.deps.run_in_terminal)(format!("{title} ({})", run.alias), prog, ssh_args, None);
            }
          }
          Some("openBrowser") => {
            let request_id = env.get("requestId").and_then(Value::as_str).map(str::to_owned);
            let Some(url) = request.get("url").and_then(Value::as_str).map(str::to_owned) else {
              if let Some(id) = request_id {
                run.send(json!({ "type": "platformResponse", "requestId": id, "error": "missing url" }));
              }
              return;
            };
            let Some(browser) = self.deps.browser.clone() else {
              if let Some(id) = request_id {
                run.send(json!({ "type": "platformResponse", "requestId": id, "error": "this editor cannot show web pages inside it" }));
              }
              return;
            };
            let session_id = request.get("sessionId").and_then(Value::as_str).map(str::to_owned);
            let cwd = request.get("cwd").and_then(Value::as_str).map(|c| local_folder(&run.alias, c));
            // Always tag the host (`ssh://<alias>/...`) so the local preview proxy tunnels loopback URLs to this host
            let folder = cwd.clone().or_else(|| Some(local_folder(&run.alias, "/")));
            let wires = session_id.as_deref().map(|id| self.session_wires(id)).unwrap_or_default();
            let run = run.clone();
            tokio::spawn(async move {
              let session = session_id.as_deref().zip(cwd.as_deref());
              let reply = match browser.open_for(&url, folder.as_deref(), session, &wires).await {
                Ok(opened) => match serde_json::to_value(opened) {
                  Ok(result) => Ok(result),
                  Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(format!("{e:#}")),
              };
              if let Some(id) = request_id {
                match reply {
                  Ok(result) => {
                    run.send(json!({ "type": "platformResponse", "requestId": id, "result": result }));
                  }
                  Err(error) => {
                    run.send(json!({ "type": "platformResponse", "requestId": id, "error": error }));
                  }
                }
              }
            });
            return;
          }
          _ => {}
        }
        if let Some(id) = env.get("requestId").and_then(Value::as_str) {
          run.send(json!({ "type": "platformResponse", "requestId": id, "error": "not available to a peer" }));
        }
      }
      _ => {}
    }
  }

  /// Account pushes belong to the host, not the local settings. Reissue each shown view's head when they change so
  /// login progress and keychain locks update even while the transcript stands still.
  fn on_host_auth(self: &Arc<Self>, run: &Arc<HostRun>, msg: &Value) {
    let changed = {
      let mut auth = run.auth.lock();
      let before = auth.clone();
      match msg.get("type").and_then(Value::as_str) {
        Some("init") => {
          if let Some(state) = msg.get("state") {
            for (key, source) in [
              ("agents", "agents"),
              ("accounts", "accounts"),
              ("actions", "accountActions"),
              ("installs", "agentInstalls"),
            ] {
              if let Some(v) = state.get(source) {
                auth[key] = v.clone();
              }
            }
          }
        }
        Some("agents") => auth["agents"] = msg.get("agents").cloned().unwrap_or_else(|| json!([])),
        Some("accounts") => auth["accounts"] = msg.get("accounts").cloned().unwrap_or_else(|| json!([])),
        Some("accountActions") => auth["actions"] = msg.get("actions").cloned().unwrap_or_else(|| json!([])),
        Some("agentInstalls") => auth["installs"] = msg.get("installs").cloned().unwrap_or_else(|| json!([])),
        _ => return,
      }
      *auth != before
    };
    if !changed {
      return;
    }
    self.refresh_side_auth(run);
    let messages: Vec<_> = run.shown.lock().iter_mut().filter_map(|(id, s)| {
      s.host_rev?;
      s.refresh(run, self.next_mirror_rev()).map(|msg| (id.clone(), msg))
    }).collect();
    for (id, msg) in messages {
      for v in self.viewers_on(&id, None) {
        v.emit(msg.clone());
      }
    }
  }

  fn on_host_list(self: &Arc<Self>, run: &Arc<HostRun>, msg: &Value) {
    let list = match msg.get("type").and_then(Value::as_str) {
      Some("init") => msg.pointer("/state/sessions"),
      Some("sessions") => msg.get("sessions"),
      _ => None,
    };
    let Some(list) = list.and_then(|l| serde_json::from_value::<Vec<SessionSummary>>(l.clone()).ok()) else { return };
    let leaving: std::collections::HashSet<String> = {
      // Only a whole list is read from the host's directory, after the removals it was asked again for
      let whole = msg.get("type").and_then(Value::as_str) == Some("init");
      let now = tokio::time::Instant::now();
      let mut leaving = run.leaving.lock();
      leaving.retain(|id, why| match why {
        Leaving::Copy(removed) => !(whole && *removed),
        Leaving::Own(until) => *until > now && list.iter().any(|s| &s.id == id),
      });
      leaving.keys().cloned().collect()
    };
    // Sessions the host's engine lists from hosts of its own are theirs, not this host's
    let scope = run.folders.lock();
    let items: Vec<SessionSummary> = list
      .into_iter()
      .filter(|s| !acpira_shared::remote::is_remote_folder(&s.cwd) && !leaving.contains(&s.id))
      .map(|mut s| {
        s.cwd = local_folder(&run.alias, &s.cwd);
        s.category = None;
        s
      })
      .filter(|s| host_folder_selected(&run.alias, &s.cwd, scope.as_deref()))
      .collect();
    if *run.items.lock() == items {
      return;
    }
    let edges = attention_edges(&run.items.lock(), &items);
    self.emit_host_turns_ended(run, &items);
    self.emit_host_attention(run, &edges);
    run.deleted.lock().retain(|id, until| *until > tokio::time::Instant::now() && !items.iter().any(|s| &s.id == id));
    self.save_host_list(&run.alias, &items);
    *run.items.lock() = items;
    drop(scope);
    self.emit_sessions();
    self.announce_host_attention(run, edges);
    // If a viewer was showing a stale copy on another host while this host was reconnecting, switch to this higher-ranked
    // host now so the viewer sees the authoritative transcript and clears its unread mark there
    let reclaim: Vec<(String, Arc<crate::session_manager::Viewer>)> = self
      .viewers()
      .into_iter()
      .filter_map(|v| {
        let id = v.active_id()?;
        if run.shown.lock().contains_key(&id) || !run.items.lock().iter().any(|s| s.id == id) {
          return None;
        }
        self.host_of(&id).is_some_and(|owner| owner.alias == run.alias).then_some((id, v))
      })
      .collect();
    if !reclaim.is_empty() {
      for (id, v) in reclaim {
        self.show_host_session(run, &id, &v);
      }
      self.prune_host_views();
    }
  }

  /// `turn.ended` for this engine's plugins when a host-run session's list entry says another turn ended there
  /// (`completedAt` moved on): the host's engine owns the session, so no live session here carries its events, yet a
  /// plugin installed here sees every session this machine drives. `host` names where it ran; no usage rides along,
  /// `session/get` reads it from the host. A session first seen (a fresh connection's whole list) tells nothing
  fn emit_host_turns_ended(&self, run: &Arc<HostRun>, items: &[SessionSummary]) {
    let Some(rt) = self.deps.plugin_runtime.as_ref().filter(|rt| rt.hears("turn.ended")) else { return };
    let ended = turns_ended(&run.items.lock(), items);
    for s in ended {
      rt.emit("turn.ended", || json!({ "session": s.id, "agent": s.agent, "cwd": s.cwd, "host": run.alias }));
    }
  }

  /// `session.attention` for this engine's plugins from a host-run session's list entry, as `emit_host_turns_ended` tells
  /// them `turn.ended`: the host's engine watches the session, so nothing here would say that it waits on the user,
  /// finished or failed (a copy whose promotion stopped there on sign-in included). `host` names where it ran; the
  /// entry holds no `detail`, `session/get` reads the view from the host
  fn emit_host_attention(&self, run: &Arc<HostRun>, edges: &[AttentionEdge]) {
    let Some(rt) = self.deps.plugin_runtime.as_ref().filter(|rt| rt.hears("session.attention")) else { return };
    for (s, kind, reason) in edges {
      rt.emit("session.attention", || {
        json!({ "session": s.id, "agent": s.agent, "cwd": s.cwd, "host": run.alias, "kind": kind, "reason": reason, "title": s.title, "detail": "" })
      });
    }
  }

  /// This machine's chime, notification and paired phones for the same edges: the host's engine announces only to a
  /// shell of its own, so its sessions shown here are told from here, under this machine's settings and language. A
  /// stop waits out `ATTENTION_SETTLE` as `watch_attention` does, and is dropped when the entry went back to work or
  /// stopped again meanwhile (that stop tells itself). Called with the new list in place
  fn announce_host_attention(&self, run: &Arc<HostRun>, edges: Vec<AttentionEdge>) {
    let Some(announce) = self.deps.attention.clone() else { return };
    for (s, kind, _) in edges {
      // An id this engine resolves elsewhere (its own record, another host's newer copy) would bring that one up
      if !self.host_of(&s.id).is_some_and(|owner| owner.alias == run.alias) {
        continue;
      }
      let kind = match kind {
        "waiting" => AttentionKind::Waiting,
        "error" => AttentionKind::Error,
        _ => AttentionKind::Done,
      };
      let agent = self.registry().try_get(&s.agent).map(|d| d.name.clone()).unwrap_or_else(|| s.agent.clone());
      // The list entry carries no detail
      let note = Attention { session_id: s.id.clone(), title: s.title.clone(), agent, kind, detail: String::new() };
      if kind == AttentionKind::Waiting {
        announce(note);
        continue;
      }
      let (announce, run) = (announce.clone(), run.clone());
      tokio::spawn(async move {
        tokio::time::sleep(ATTENTION_SETTLE).await;
        if still_stopped(&run.items.lock(), &s) {
          announce(note);
        }
      });
    }
  }

  /// A subagent transcript the host pushed through a session's view (a page here observes it: `observeSubagent` went to that
  /// view like the session's other actions). The host's rev is the session's own counter, so it passes through
  fn on_host_subagent(&self, run: &Arc<HostRun>, view_id: &str, msg: &Value) {
    let Some(id) = run.shown.lock().iter().find(|(_, s)| s.view_id == view_id).map(|(id, _)| id.clone()) else { return };
    let (Some(sub), Some(rev), Some(turns)) = (msg.get("subagentId").and_then(Value::as_str), msg.get("rev").and_then(Value::as_i64), msg.get("turns")) else {
      return;
    };
    let Ok(turns) = serde_json::value::to_raw_value(turns) else { return };
    let running = msg.get("running").and_then(Value::as_bool).unwrap_or(false);
    let m = HostMsg::Subagent { session_id: id.clone(), subagent_id: sub.to_owned(), rev, running, turns: RawJson(Arc::from(turns)).into(), parts: None };
    for v in self.viewers_on(&id, None) {
      v.emit(m.clone());
    }
  }

  fn on_host_view(self: &Arc<Self>, run: &Arc<HostRun>, view_id: &str, msg: &Value) {
    if msg.get("type").and_then(Value::as_str) == Some("subagent") {
      self.on_host_subagent(run, view_id, msg);
      return;
    }
    if msg.get("type").and_then(Value::as_str) == Some("sessionUnavailable") {
      let id = msg
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| run.shown.lock().iter().find(|(_, s)| s.view_id == view_id).map(|(id, _)| id.clone()));
      let Some(id) = id else { return };
      let reason = msg
        .get("reason")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| crate::i18n::tp("host.remoteUnreachable", &[("host", &run.alias)]));
      // Drop an empty shown slot so a subsequent retry opens a fresh view on the host.
      let cleared = {
        let mut shown = run.shown.lock();
        if shown.get(&id).is_some_and(|s| s.view_id == view_id && s.msg.is_none()) {
          shown.remove(&id);
          true
        } else {
          false
        }
      };
      if cleared {
        run.send(json!({ "type": "detachView", "viewId": view_id }));
      }
      for v in self.viewers_on(&id, None) {
        v.emit(HostMsg::SessionUnavailable { id: id.clone(), reason: reason.clone() });
      }
      return;
    }
    let (whole, patch) = match msg.get("type").and_then(Value::as_str) {
      Some("init") => (msg.pointer("/state/active").filter(|a| !a.is_null()), None),
      Some("session") => (msg.get("session"), None),
      Some("sessionPatch") => (None, msg.get("patch")),
      _ => return,
    };
    // Whether this view showed this session already: a reused view's push of the session it is leaving is no answer
    let again = whole
      .and_then(|w| w.get("id"))
      .and_then(Value::as_str)
      .is_some_and(|id| run.shown.lock().get(id).is_some_and(|s| s.view_id == view_id));
    // A reused host viewer has moved to its new session. Move the local pages with it and retire the old patch base.
    let abandoned_view = run.asked.lock().get(view_id).is_some_and(|a| a.abandoned);
    if !abandoned_view && let Some(id) = whole.and_then(|w| w.get("id")).and_then(Value::as_str) {
      let previous = {
        let mut shown = run.shown.lock();
        let previous = shown.iter().find(|(old, s)| old.as_str() != id && s.view_id == view_id).map(|(old, _)| old.clone());
        if let Some(old) = &previous {
          shown.remove(old);
          shown.insert(id.to_owned(), Shown::new(view_id.to_owned(), run.view_epoch));
        }
        previous
      };
      if let Some(old) = previous {
        let asker = run.asked.lock().get(view_id).and_then(|a| a.viewer.upgrade());
        for v in self.viewers_on(&old, None) {
          match &asker {
            // Another page on the old session keeps it, through a view of its own on the host
            Some(a) if !Arc::ptr_eq(a, &v) => self.show_host_session(run, &old, &v),
            _ => self.set_active(&v, Some(id.to_owned())),
          }
        }
      }
    }
    // A view that asked for a new session: the first one it shows is that session, and its viewer goes there.
    // Abandoned requests (viewer switched elsewhere before the host answered) discard any empty session they created.
    if let Some(id) = whole.and_then(|w| w.get("id")).and_then(Value::as_str)
      && !again
    {
      let outcome = {
        let mut asked = run.asked.lock();
        if let Some(entry) = asked.get_mut(view_id) {
          entry.pending = entry.pending.saturating_sub(1);
          let done = entry.pending == 0;
          if entry.abandoned {
            if done {
              asked.remove(view_id);
            }
            Some((true, done, None, None, String::new()))
          } else if done {
            asked.remove(view_id).map(|taken| (false, true, Some(taken.viewer), taken.category, taken.cwd))
          } else {
            Some((false, false, Some(entry.viewer.clone()), None, String::new()))
          }
        } else {
          None
        }
      };
      if let Some((abandoned, done, viewer, category, cwd)) = outcome {
        if abandoned {
          let empty = whole.is_some_and(is_empty_view_json);
          run.shown.lock().remove(id);
          if done {
            run.send(json!({ "type": "detachView", "viewId": view_id }));
          }
          if empty {
            run.send_to_view(LIST_VIEW, json!({ "type": "deleteSession", "id": id }));
            self.host_session_dropped(run, id);
          }
          return;
        }
        run.shown.lock().insert(id.to_owned(), Shown::new(view_id.to_owned(), run.view_epoch));
        if let Some(v) = viewer.and_then(|w| w.upgrade()) {
          self.set_active(&v, Some(id.to_owned()));
        }
        if let Some(category) = category {
          let me = self.clone();
          let sid = id.to_owned();
          tokio::spawn(async move {
            let _ = me.file_host_session(&sid, &cwd, Some(category)).await;
          });
        }
      }
    }
    let Some(id) = run.shown.lock().iter().find(|(_, s)| s.view_id == view_id).map(|(id, _)| id.clone()) else { return };
    let refs = self.missing_host_blobs(&id, whole.or(patch));
    let built = {
      let mut shown = run.shown.lock();
      let Some(s) = shown.get_mut(&id).filter(|s| s.view_id == view_id) else { return };
      s.receive(run, &id, whole, patch, &refs, self.next_mirror_rev())
    };
    match built {
      Some(msg) => {
        self.fetch_host_blobs(run, &id, refs);
        for v in self.viewers_on(&id, None) {
          v.emit(msg.clone());
        }
      }
      // Out of step with the host's view: it sends the whole view again
      None => {
        self.log(&format!("remote run: {id} on {} out of step, asking for the whole view", run.alias));
        run.send_to_view(view_id, json!({ "type": "resync" }));
      }
    }
  }

  pub(super) fn missing_host_blobs(&self, id: &str, step: Option<&Value>) -> Vec<String> {
    let mut refs = vec![];
    if let Some(step) = step {
      blob_refs(step, id, &mut refs);
    }
    refs.sort_unstable();
    refs.dedup();
    refs.retain(|name| self.deps.store.blob_path(id, name).is_some_and(|p| !p.exists()));
    refs
  }
}

impl Shown {
  /// Full sessions and branch windows have different patch bases, but the same host metadata and blob rules.
  pub(super) fn receive(
    &mut self, run: &HostRun, id: &str, whole: Option<&Value>, patch: Option<&Value>, refs: &[String], rev: i64,
  ) -> Option<HostMsg> {
    let (mut head, turns, last) = if let Some(w) = whole {
      split_view(w)?
    } else {
      let p = patch?;
      if p["id"] != id || p["base"].as_i64()? != self.host_rev? { return None; }
      let prev = self.parts.as_ref()?;
      let (turns, last) = apply_patch(prev, p)?;
      let mut head = p.get("view")?.clone();
      // A window patch only carries its coordinates. A local re-diff can turn it back into
      // a snapshot, which must still have the lead prompt and round count of the initial window.
      if let Some(at) = head.get("earlier") {
        let old: Value = serde_json::from_str(prev.0.head.get()).ok()?;
        let earlier = old.get("earlier")?;
        if at["turns"] != earlier["turns"] || at["blocks"] != earlier["blocks"] { return None; }
        head["earlier"] = earlier.clone();
      }
      (head, turns, last)
    };
    if head["id"] != id { return None; }
    self.host_rev = head.get("rev").and_then(Value::as_i64);
    if let Some(cwd) = head.get("cwd").and_then(Value::as_str) {
      head["cwd"] = json!(local_folder(&run.alias, cwd));
    }
    if let Some(agent) = head.get("agent").and_then(Value::as_str) {
      head["remoteAuth"] = run.remote_auth(agent);
    }
    self.absent.extend(refs.iter().cloned());
    let head = serde_json::value::to_raw_value(&head).ok()?;
    self.publish(id, &head, rev, turns, last)
  }

  pub(super) fn refresh(&mut self, run: &HostRun, rev: i64) -> Option<HostMsg> {
    let prev = self.parts.clone()?;
    let mut head: Value = serde_json::from_str(prev.0.head.get()).ok()?;
    head["remoteAuth"] = run.remote_auth(head.get("agent")?.as_str()?);
    let head = serde_json::value::to_raw_value(&head).ok()?;
    let last = prev.0.last.as_ref().map(|l| LastTurnParts { head: l.head.clone(), blocks: l.blocks.clone() });
    self.publish(&prev.0.id, &head, rev, prev.0.turns.clone(), last)
  }
}

/// True when a whole `session` view JSON has no turns, no queued prompts and is not running
fn is_empty_view_json(view: &Value) -> bool {
  view.get("turns").and_then(Value::as_array).is_some_and(Vec::is_empty)
    && view.get("running").and_then(Value::as_bool) != Some(true)
    && view.get("queued").and_then(Value::as_array).is_none_or(Vec::is_empty)
}

/// The sessions of a new host list whose turn ended since the list before it: `completedAt` set or moved on
pub(super) fn turns_ended(before: &[SessionSummary], items: &[SessionSummary]) -> Vec<SessionSummary> {
  items
    .iter()
    .filter(|s| {
      let Some(done) = s.completed_at else { return false };
      before.iter().find(|b| b.id == s.id).is_some_and(|b| b.completed_at.is_none_or(|was| done > was))
    })
    .cloned()
    .collect()
}

/// One edge of `attention_edges`: the entry, its kind and, for a waiting card, the reason
pub(super) type AttentionEdge = (SessionSummary, &'static str, Option<&'static str>);

/// The edges of a new host list a user away from those sessions wants to hear about, as `watch_attention` finds them
/// for a session run here: `(entry, kind, reason)`. A card now waiting (`waiting`, on a `question` or a `permission`),
/// and work that stopped: on a failure (`error`) or with a finished turn (`done`; a turn the user stopped leaves no
/// `completedAt` and is silent). Only an entry that was busy tells of a stop, so an old failed session merely opened
/// there says nothing, and a session first seen tells nothing at all
pub(super) fn attention_edges(before: &[SessionSummary], items: &[SessionSummary]) -> Vec<AttentionEdge> {
  use SummaryState::{Background, Error, Unread, Waiting, Working};
  items
    .iter()
    .filter_map(|s| {
      let was = before.iter().find(|b| b.id == s.id)?;
      let was_busy = matches!(was.state, Some(Working | Waiting | Background));
      let (kind, reason) = match s.state {
        Some(Waiting) if was.state != Some(Waiting) => ("waiting", Some(if s.question == Some(true) { "question" } else { "permission" })),
        Some(Error) if was_busy => ("error", None),
        Some(Unread) | None if was_busy && s.completed_at.is_some() => ("done", None),
        _ => return None,
      };
      Some((s.clone(), kind, reason))
    })
    .collect()
}

/// Whether a stop `attention_edges` found still stands in the list as it is now: the entry is there, not busy again,
/// and no later turn has finished since
fn still_stopped(items: &[SessionSummary], edge: &SessionSummary) -> bool {
  use SummaryState::{Background, Waiting, Working};
  items.iter().any(|now| now.id == edge.id && !matches!(now.state, Some(Working | Waiting | Background)) && now.completed_at == edge.completed_at)
}

/// A whole view as parts: its head without turns, every turn, and the live agent turn split into its head and blocks
pub(super) fn split_view(view: &Value) -> Option<(Value, Vec<Box<RawValue>>, Option<LastTurnParts>)> {
  let mut head = view.clone();
  let turns = std::mem::replace(head.get_mut("turns")?, json!([]));
  let turns = turns.as_array()?;
  let mut encoded: Vec<Box<RawValue>> = turns.iter().map(|t| serde_json::value::to_raw_value(t).ok()).collect::<Option<_>>()?;
  let last = turns.last().and_then(split_last);
  if let (Some(l), Some(slot)) = (&last, encoded.last_mut()) {
    *slot = crate::bus::splice(&l.head, "blocks", &l.blocks)?;
  }
  Some((head, encoded, last))
}

/// The live agent turn's head (its `blocks` emptied) and blocks; None for any other turn
fn split_last(turn: &Value) -> Option<LastTurnParts> {
  if turn.get("role").and_then(Value::as_str) != Some("agent") {
    return None;
  }
  let mut head = turn.clone();
  let blocks = std::mem::replace(head.get_mut("blocks")?, json!([]));
  let blocks = blocks.as_array()?.iter().map(|b| serde_json::value::to_raw_value(b).ok()).collect::<Option<Vec<_>>>()?;
  Some(LastTurnParts { head: serde_json::value::to_raw_value(&head).ok()?, blocks })
}

/// The host's `sessionPatch` on top of what this engine holds of that view: the new turns and live turn, or None when
/// it does not fit (another base), which asks the host for the whole view
pub(super) fn apply_patch(prev: &ViewParts, patch: &Value) -> Option<(Vec<Box<RawValue>>, Option<LastTurnParts>)> {
  let keep = patch.get("keep")?.as_u64()? as usize;
  let held = &prev.0.turns;
  if keep > held.len() {
    return None;
  }
  let raw = |v: &Value| serde_json::value::to_raw_value(v).ok();
  let sent: Vec<Value> = patch.get("turns")?.as_array()?.clone();
  let mut turns: Vec<Box<RawValue>> = held[..keep].to_vec();
  if let Some(kb) = patch.get("keepBlocks").and_then(Value::as_u64) {
    // The same live turn: its new head, the blocks it kept and the ones that changed
    let pl = prev.0.last.as_ref()?;
    let head = raw(sent.first()?)?;
    let mut blocks = pl.blocks.get(..kb as usize)?.to_vec();
    // SideChat always streams text suffixes, independently of the main view's ready flags.
    if patch.get("textAppend").or(patch.get("textStreaming")).or(patch.get("textEndedAt")).is_some() {
      let slot = blocks.last_mut()?;
      let mut text: Value = serde_json::from_str(slot.get()).ok()?;
      if text["type"] != "text" { return None; }
      if let Some(suffix) = patch.get("textAppend") {
        let Value::String(markdown) = text.get_mut("markdown")? else { return None };
        markdown.push_str(suffix.as_str()?);
      }
      if let Some(streaming) = patch.get("textStreaming") {
        match streaming {
          Value::Bool(false) => { text.as_object_mut()?.remove("streaming"); }
          Value::Bool(true) => text["streaming"] = json!(true),
          v if v == "sealed" => text["streaming"] = json!(false),
          _ => return None,
        }
      }
      if let Some(end) = patch.get("textEndedAt") { text["endedAt"] = json!(end.as_i64()?); }
      *slot = raw(&text)?;
    }
    if let Some(extra) = patch.get("blocks") {
      for b in extra.as_array()? { blocks.push(raw(b)?); }
    }
    turns.push(crate::bus::splice(&head, "blocks", &blocks)?);
    if sent.len() == 1 { return Some((turns, Some(LastTurnParts { head, blocks }))); }
    for t in sent.iter().skip(1) { turns.push(raw(t)?); }
    return Some((turns, sent.last().and_then(split_last)));
  }
  for t in &sent {
    turns.push(raw(t)?);
  }
  // The live turn's parts come from the last turn as it now reads; one kept from before has no parts here
  let last = match sent.last() {
    Some(t) => split_last(t),
    None if keep == held.len() => prev.0.last.as_ref().map(|l| LastTurnParts { head: l.head.clone(), blocks: l.blocks.clone() }),
    None => None,
  };
  Some((turns, last))
}

impl HostRun {
  /// Select public metadata for the session's agent. No local account may appear in a host session's menu.
  pub(super) fn remote_auth(&self, agent: &str) -> Value {
    let auth = self.auth.lock();
    let info = auth.get("agents").and_then(Value::as_array).and_then(|a| a.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(agent)))
      .cloned().unwrap_or_else(|| json!({ "id": agent, "name": agent }));
    let accounts: Vec<Value> = auth.get("accounts").and_then(Value::as_array).into_iter().flatten()
      .filter(|a| a.get("agent").and_then(Value::as_str) == Some(agent)).cloned().collect();
    let action = auth.get("actions").and_then(Value::as_array).into_iter().flatten()
      .find(|a| a.get("agent").and_then(Value::as_str) == Some(agent));
    let install = auth.get("installs").and_then(Value::as_array).into_iter().flatten()
      .find(|a| a.get("agent").and_then(Value::as_str) == Some(agent));
    let mut out = json!({ "agent": info, "accounts": accounts });
    if self.supports_side_chat() {
      out["sideChat"] = json!(true);
    }
    // The start picker needs this host's CLI availability, not the viewing machine's installation state.
    if let Some(agents) = auth.get("agents").filter(|a| a.is_array()) {
      out["agents"] = agents.clone();
    }
    if let Some(action) = action {
      out["action"] = action.clone();
    }
    if let Some(install) = install {
      out["install"] = install.clone();
    }
    out
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use serde_json::json;

  use super::super::HostRun;

  fn dummy_run() -> HostRun {
    HostRun {
      alias: "example-host".into(),
      view_epoch: crate::acp::session::next_view_epoch(),
      publisher: Default::default(),
      out: Default::default(),
      up: tokio::sync::watch::Sender::new(true),
      items: Default::default(),
      folders: Default::default(),
      requests: Default::default(),
      shown: Default::default(),
      sides: Default::default(),
      asked: Default::default(),
      deletions: Default::default(),
      deleted: Default::default(),
      leaving: Default::default(),
      pid: Default::default(),
      seq: Default::default(),
      task: Default::default(),
      blobs: Default::default(),
      slots: Arc::new(tokio::sync::Semaphore::new(1)),
      settling: Default::default(),
      auth: Default::default(),
      controls: Default::default(),
      features: Default::default(),
    }
  }

  #[test]
  fn side_chat_is_opt_in_and_lasts_only_for_the_negotiated_link() {
    let run = dummy_run();
    assert!(run.remote_auth("fake").get("sideChat").is_none());
    run.features.lock().insert(super::super::SIDE_CHAT_FEATURE.into());
    assert_eq!(run.remote_auth("fake")["sideChat"], true);
    run.up.send_replace(false);
    assert!(run.remote_auth("fake").get("sideChat").is_none());
  }

  #[tokio::test]
  async fn concurrent_host_requests_with_same_key_coalesce_and_cancel_independently() {
    let run = dummy_run();
    let (tx1, rx1) = tokio::sync::oneshot::channel();
    let (tx2, rx2) = tokio::sync::oneshot::channel();
    let (tx3, rx3) = tokio::sync::oneshot::channel();
    let t1 = run.register_request("controls-acpira", tx1);
    let t2 = run.register_request("controls-acpira", tx2);
    let _t3 = run.register_request("controls-acpira", tx3);

    // Cancelling the first waiter must not evict the remaining waiters sharing the same key.
    assert!(!run.remove_request("controls-acpira", t1));
    assert!(rx1.await.is_err());

    let reply = json!({ "type": "controls", "agent": "acpira", "controls": [{ "id": "model", "value": "m1" }] });
    run.resolve_request("controls-acpira", reply.clone());
    assert_eq!(rx2.await.unwrap(), reply);
    assert_eq!(rx3.await.unwrap(), reply);
    // Dropping a resolved waiter afterwards is a harmless no-op.
    assert!(!run.remove_request("controls-acpira", t2));
  }
}
