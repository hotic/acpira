//! Virtual session views supplied by plugins (`view/set`, `view/delete`): selection, live patch fan-out, lifecycle
//! callbacks (`view.open`, `view.close`), and interactive composer routing (`view.send`, `view.stop`).
//!
//! Virtual ids take the form `plugin:<plugin>:<id>`, which `is_session_id` refuses, so they never collide with
//! persisted sessions or touch disk / `sessions.db`.

use std::sync::Arc;

use anyhow::Result;
use serde_json::json;

use acpira_shared::plugins::{is_plugin_view_id, parse_plugin_view_id};
use acpira_shared::protocol::{HostMsg, WebviewMsg};

use super::dispatch::is_execution;
use super::{SessionManager, Viewer};
use crate::plugins::surfaces::{PluginViewEvent, StoredPluginView};

/// Runtime method names a plugin may declare in `contributes.runtime.methods` for hosted session views
pub const VIEW_OPEN: &str = "view.open";
pub const VIEW_CLOSE: &str = "view.close";
pub const VIEW_SEND: &str = "view.send";
pub const VIEW_STOP: &str = "view.stop";

impl SessionManager {
  pub(super) fn plugin_view(&self, id: &str) -> Option<StoredPluginView> {
    if !is_plugin_view_id(id) {
      return None;
    }
    self.deps.plugin_runtime.as_ref()?.surfaces().get_view(id)
  }

  pub(super) fn plugin_view_msg(&self, id: &str) -> Option<HostMsg> {
    self.plugin_view(id).map(|v| v.msg())
  }

  pub(super) fn plugin_view_cwd(&self, id: &str) -> Option<String> {
    self.plugin_view(id).map(|v| v.cwd().to_owned()).filter(|c| !c.is_empty())
  }

  /// Wire view updates and removals from `PluginSurfaces` into active viewers
  pub(super) fn on_plugin_view_event(self: &Arc<Self>, ev: PluginViewEvent) {
    match ev {
      PluginViewEvent::Updated { full_id, msg } => {
        for v in self.viewers_on(&full_id, None) {
          v.emit((*msg).clone());
        }
      }
      PluginViewEvent::Removed { full_ids } => {
        for full_id in full_ids {
          for v in self.viewers_on(&full_id, None) {
            let next = self.most_recent_except(v.shell.as_ref(), Some(&full_id));
            match next {
              Some(fallback) => {
                let me = self.clone();
                let viewer = v.clone();
                tokio::spawn(async move {
                  me.select_session_for(&viewer, &fallback).await;
                });
              }
              None => {
                self.set_active(&v, None);
                v.emit(HostMsg::NoSession);
              }
            }
          }
        }
      }
    }
  }

  /// Select a virtual session view `plugin:<plugin>:<id>`, lazily calling `view.open` when declared
  pub(super) async fn select_plugin_view(self: &Arc<Self>, v: &Arc<Viewer>, id: &str, previous: Option<String>) {
    let Some((plugin, view_id)) = parse_plugin_view_id(id) else {
      return;
    };
    let (plugin, view_id) = (plugin.to_owned(), view_id.to_owned());
    let Some(rt) = self.deps.plugin_runtime.clone() else {
      v.emit(HostMsg::SessionUnavailable { id: id.to_owned(), reason: "plugins are not enabled".into() });
      return;
    };
    let was_empty = self.viewers_on(id, None).is_empty();
    self.set_active(v, Some(id.to_owned()));
    if let Some(stored) = rt.surfaces().get_view(id) {
      v.emit(stored.msg());
      if was_empty && rt.has_method(&plugin, VIEW_OPEN) {
        let log = self.deps.log.clone();
        tokio::spawn(async move {
          if let Err(e) = rt.rpc(&plugin, VIEW_OPEN, json!({ "id": view_id }), "page").await {
            log(&format!("plugin {plugin}: {VIEW_OPEN} failed: {e}"));
          }
        });
      }
      return;
    }
    // View not yet in memory: let the plugin populate it via `view.open` -> `view/set`
    if rt.has_method(&plugin, VIEW_OPEN) {
      match rt.rpc(&plugin, VIEW_OPEN, json!({ "id": view_id }), "page").await {
        Ok(_) => {
          if v.active_id().as_deref() != Some(id) {
            return;
          }
          if let Some(stored) = rt.surfaces().get_view(id) {
            v.emit(stored.msg());
            return;
          }
        }
        Err(e) => {
          if v.active_id().as_deref() == Some(id) {
            v.emit(HostMsg::SessionUnavailable { id: id.to_owned(), reason: e.clone() });
            self.set_active(v, previous.filter(|old| old != id));
            (self.deps.toast)("error", &e);
          }
          return;
        }
      }
    }
    if v.active_id().as_deref() == Some(id) {
      v.emit(HostMsg::SessionUnavailable { id: id.to_owned(), reason: format!("view `{id}` is not available") });
      self.set_active(v, previous.filter(|old| old != id));
    }
  }

  /// Notify the plugin's `view.close` when the last viewer leaves a virtual view
  pub(super) fn maybe_close_plugin_view(&self, previous: Option<&str>) {
    let Some(prev) = previous else { return };
    let Some((plugin, view_id)) = parse_plugin_view_id(prev) else { return };
    if !self.viewers_on(prev, None).is_empty() {
      return;
    }
    let Some(rt) = self.deps.plugin_runtime.clone() else { return };
    if !rt.has_method(plugin, VIEW_CLOSE) {
      return;
    }
    let (plugin, view_id) = (plugin.to_owned(), view_id.to_owned());
    let log = self.deps.log.clone();
    tokio::spawn(async move {
      if let Err(e) = rt.rpc(&plugin, VIEW_CLOSE, json!({ "id": view_id }), "page").await {
        log(&format!("plugin {plugin}: {VIEW_CLOSE} failed: {e}"));
      }
    });
  }

  /// Intercept session-scoped chat actions targeting a plugin virtual view so they route to the plugin runtime
  /// (`view.send`, `view.stop`) and never reach local CLIs or disk persistence
  pub(super) fn dispatch_plugin_view(&self, target_id: &str, m: &WebviewMsg) -> Option<Result<()>> {
    let (plugin, view_id) = parse_plugin_view_id(target_id)?;
    let session_scoped = is_execution(m)
      || matches!(
        m,
        WebviewMsg::CancelSubagent { .. }
          | WebviewMsg::ObserveSubagent { .. }
          | WebviewMsg::UnobserveSubagent { .. }
          | WebviewMsg::ForkSession { .. }
      );
    if !session_scoped {
      return None;
    }
    let Some(rt) = self.deps.plugin_runtime.clone() else {
      return Some(Ok(()));
    };
    let Some(stored) = rt.surfaces().get_view(target_id) else {
      return Some(Ok(()));
    };
    let (plugin, view_id) = (plugin.to_owned(), view_id.to_owned());
    match m {
      WebviewMsg::Send { text, attachments, steer, .. } => {
        let Some(comp) = stored.meta().and_then(|meta| meta.composer.as_ref()).filter(|c| c.enabled) else {
          return Some(Ok(()));
        };
        if !rt.has_method(&plugin, VIEW_SEND) {
          (self.deps.toast)("error", &format!("plugin {plugin} offers no method `{VIEW_SEND}`"));
          return Some(Ok(()));
        }
        let sent_attachments = if comp.attachments { attachments.clone() } else { Vec::new() };
        let payload = json!({
          "id": view_id,
          "text": text,
          "attachments": sent_attachments,
          "steer": steer.unwrap_or(false),
        });
        let toast = self.deps.toast.clone();
        let log = self.deps.log.clone();
        tokio::spawn(async move {
          if let Err(e) = rt.rpc(&plugin, VIEW_SEND, payload, "page").await {
            log(&format!("plugin {plugin}: {VIEW_SEND} failed: {e}"));
            toast("error", &e);
          }
        });
        Some(Ok(()))
      }
      WebviewMsg::Stop { .. } => {
        let can_stop = stored.meta().and_then(|meta| meta.composer.as_ref()).is_some_and(|c| c.enabled && c.can_stop);
        if !can_stop || !rt.has_method(&plugin, VIEW_STOP) {
          return Some(Ok(()));
        }
        let payload = json!({ "id": view_id });
        let toast = self.deps.toast.clone();
        let log = self.deps.log.clone();
        tokio::spawn(async move {
          if let Err(e) = rt.rpc(&plugin, VIEW_STOP, payload, "page").await {
            log(&format!("plugin {plugin}: {VIEW_STOP} failed: {e}"));
            toast("error", &e);
          }
        });
        Some(Ok(()))
      }
      // All other execution / session mutations are unsupported on virtual views: quietly ignore
      _ => Some(Ok(())),
    }
  }
}
