//! One chat window: a WebviewWindow running the webview bundle with host 'editor', and its own view in the engine. The
//! relay mirrors the VS Code shell's WebviewBridge (apps/vscode/src/bridge.ts): page
//! messages go to the view, host messages to the page, and a page that already initialized starts over when the engine
//! comes back

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acpira_desktop::browser::{answering, normalize_preview_url, origin_of};
use acpira_desktop::client::{ShellView, SidecarState};
use acpira_desktop::page::APP_ORIGIN;
use acpira_desktop::wire::{HostMessage, Initial};
use acpira_shared::protocol::WebviewMsg;
use acpira_shared::transcript::SummaryState;
use parking_lot::Mutex;
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tauri::WebviewWindow;

use crate::browser::BrowserRelay;
use crate::page::Transport;

#[derive(Clone, Deserialize)]
struct ListedSession {
  #[serde(deserialize_with = "listed_id")]
  id: Arc<str>,
  state: Option<SummaryState>,
  unread: Option<bool>,
}

fn listed_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<str>, D::Error> {
  String::deserialize(deserializer).map(Arc::from)
}

#[derive(Deserialize)]
struct ListSnapshot {
  sessions: Vec<ListedSession>,
}

#[derive(Deserialize)]
struct InitList {
  state: ListSnapshot,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ListRun {
  Keep([usize; 2]),
  Entry(ListedSession),
}

#[derive(Deserialize)]
struct ListPatch {
  base: u64,
  rev: u64,
  size: usize,
  runs: Vec<ListRun>,
}

#[derive(Deserialize)]
struct ListPatchPush {
  patch: ListPatch,
}

struct ListAttention {
  settled: HashSet<Arc<str>>,
  cleared: HashSet<Arc<str>>,
}

#[derive(Default)]
struct ListedSessions {
  entries: Vec<ListedSession>,
  rev: u64,
}

enum ListUpdate {
  Applied(Option<ListAttention>),
  Mismatch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttentionTrack {
  Skip,
  Track,
}

impl ListedSessions {
  fn apply(&self, patch: ListPatch) -> Option<Vec<ListedSession>> {
    if self.rev != patch.base || self.entries.len() != patch.size {
      return None;
    }
    let mut entries = Vec::with_capacity(self.entries.len());
    for run in patch.runs {
      match run {
        ListRun::Keep([from, count]) => entries.extend_from_slice(self.entries.get(from..from.checked_add(count)?)?),
        ListRun::Entry(entry) => entries.push(entry),
      }
    }
    Some(entries)
  }

  fn apply_message(&mut self, m: &HostMessage, track: AttentionTrack) -> ListUpdate {
    let raw = m.raw.get();
    let (entries, rev) = match m.kind.as_str() {
      "init" => match serde_json::from_str::<InitList>(raw).ok() {
        Some(v) => (v.state.sessions, 0),
        None => return ListUpdate::Mismatch,
      },
      "sessions" => match serde_json::from_str::<ListSnapshot>(raw).ok() {
        Some(v) => (v.sessions, 0),
        None => return ListUpdate::Mismatch,
      },
      "sessionsPatch" => {
        let Some(patch) = serde_json::from_str::<ListPatchPush>(raw).ok().map(|p| p.patch) else {
          return ListUpdate::Mismatch;
        };
        let rev = patch.rev;
        let Some(entries) = self.apply(patch) else { return ListUpdate::Mismatch };
        (entries, rev)
      }
      _ => return ListUpdate::Applied(None),
    };
    if track == AttentionTrack::Skip {
      *self = Self { entries, rev };
      return ListUpdate::Applied(None);
    }
    // A fresh session can finish before it enters the list; only disappearance proves removal.
    let ids: HashSet<&str> = entries.iter().map(|s| s.id.as_ref()).collect();
    let settled: HashSet<_> = entries
      .iter()
      .filter(|s| !acpira_desktop::platform::still_wants_user(s.state, s.unread == Some(true)))
      .map(|s| s.id.clone())
      .collect();
    // A wait answered elsewhere clears the badge even while a window shows that session.
    let cleared = self
      .entries
      .iter()
      .filter(|s| !ids.contains(s.id.as_ref()) || (s.state == Some(SummaryState::Waiting) && settled.contains(s.id.as_ref())))
      .map(|s| s.id.clone())
      .collect();
    *self = Self { entries, rev };
    ListUpdate::Applied(Some(ListAttention { settled, cleared }))
  }

  #[cfg(test)]
  fn update(&mut self, m: &HostMessage) -> Option<ListAttention> {
    match self.apply_message(m, AttentionTrack::Track) {
      ListUpdate::Applied(a) => a,
      ListUpdate::Mismatch => None,
    }
  }
}

pub struct ChatWindow {
  pub view_id: String,
  pub label: String,
  pub window: WebviewWindow,
  pub transport: Transport,
  initial: Option<Initial>,
  initialized: AtomicBool,
  /// The page received init since it last loaded: shell messages before that would find no listener and wait instead
  page_ready: AtomicBool,
  shell_queue: Mutex<Vec<String>>,
  /// The session the page shows, as last pushed
  shown: Mutex<Option<String>>,
  /// The ordered list at the revision this window was sent, for attention reconciliation.
  listed: Mutex<ListedSessions>,
  /// The tool panel's browser tabs by tab id; their pages are frames of this window's page, so a reload ends them all
  tabs: Mutex<HashMap<String, Arc<BrowserRelay>>>,
  /// Maximized as the page's caption last heard (App::window_resized)
  pub maximized: AtomicBool,
}

#[expect(clippy::expect_used, reason = "APP_ORIGIN is a constant absolute URL and every host passed is one of the shell's own names")]
pub fn page_url(host: &str) -> tauri::Url {
  format!("{APP_ORIGIN}/index.html?host={host}").parse().expect("the app page URL parses")
}

impl ChatWindow {
  pub fn new(window: WebviewWindow, initial: Option<Initial>) -> ChatWindow {
    ChatWindow {
      view_id: uuid::Uuid::new_v4().to_string(),
      label: window.label().to_owned(),
      window,
      transport: Transport::default(),
      initial,
      initialized: AtomicBool::new(false),
      page_ready: AtomicBool::new(false),
      maximized: AtomicBool::new(false),
      shell_queue: Mutex::new(vec![]),
      shown: Mutex::new(None),
      listed: Mutex::new(ListedSessions::default()),
      tabs: Mutex::new(HashMap::new()),
    }
  }

  pub fn session_id(&self) -> Option<String> {
    self.shown.lock().clone()
  }

  /// True once the page has its init state (a chime or a toast can show now)
  pub fn ready(&self) -> bool {
    self.page_ready.load(Ordering::SeqCst)
  }

  /// A navigation of the window's page started: the old document, its shell queue and its browser tabs are gone
  pub fn on_load_started(&self) {
    self.page_ready.store(false, Ordering::SeqCst);
    self.transport.detach();
    self.close_tabs();
  }

  pub fn load(&self) {
    self.on_load_started();
    let _ = self.window.navigate(page_url("editor"));
  }

  /// From the page. viewFocus stays in the shell, like the VS Code bridge, and so do the folder dialog, the updater and
  /// the tool panel's browser tabs
  pub fn on_page_message(self: &Arc<Self>, message: Box<RawValue>) {
    let kind = acpira_desktop::wire::peek(message.get()).0;
    let app = crate::app::app();
    match kind.as_str() {
      "viewFocus" => app.on_focus(self),
      // Kept here so the entry lands beside the window's other lines, also while no engine is connected
      "pageError" => {
        let entry = serde_json::from_str::<WebviewMsg>(message.get()).ok().and_then(|m| m.page_error_entry(self.shown.lock().as_deref()));
        match entry {
          Some(entry) => crate::app::log(&format!("page {}: {entry}", self.label)),
          None => crate::app::log(&format!("page {}: an unreadable pageError", self.label)),
        }
      }
      // The first-run flow runs before any engine (acpira_desktop::first_run), so the shell answers it
      "detectAgents" => app.detect_agents(self),
      "createDataHome" => app.create_data_home(self),
      "tourDone" => app.tour_done(),
      "pickFolder" => crate::app::pick_folder(self.clone()),
      "pickFile" => crate::app::pick_file(self.clone()),
      // The updater stays in the shell too (About, the restart toast)
      "updateCheck" | "updateInstall" | "updateAuto" => {
        let v: Value = serde_json::from_str(message.get()).unwrap_or_default();
        match kind.as_str() {
          "updateCheck" => app.check_updates(v["download"].as_bool() == Some(true)),
          "updateAuto" => app.set_update_auto(v["on"].as_bool() != Some(false)),
          _ => app.restart_to_update(),
        }
      }
      // The menu and the caption the page draws where the window has no system title bar (Windows). This runs inside
      // WebView2's message callback on the main thread, where run_on_main_thread would run at once, and a window built
      // or closed there hangs the webview: queued from another thread, it runs once the callback has returned
      "menuCommand" | "windowControl" => {
        let v: Value = serde_json::from_str(message.get()).unwrap_or_default();
        let window = self.window.clone();
        let (kind, arg) = (kind.clone(), v[if kind == "menuCommand" { "id" } else { "op" }].as_str().unwrap_or_default().to_owned());
        std::thread::spawn(move || {
          let w = window.clone();
          let _ = window.run_on_main_thread(move || {
            if kind == "menuCommand" { crate::menu::on_page_command(&w, &arg) } else { crate::menu::window_control(&w, &arg) }
          });
        });
      }
      // macOS: where the traffic lights' left edge goes, the line of whatever the page has under them
      "windowLights" => {
        #[cfg(target_os = "macos")]
        if let Some(x) = serde_json::from_str::<Value>(message.get()).ok().and_then(|v| v["x"].as_f64()) {
          crate::mac::set_lights_x(&self.window, x);
        }
      }
      "panelBrowserOpen" | "panelBrowser" | "panelBrowserClose" | "panelHistory" => {
        if let Ok(v) = serde_json::from_str::<Value>(message.get()) {
          self.panel_message(&kind, v);
        }
      }
      _ => app.client().send(&self.view_id, message),
    }
  }

  fn panel_message(self: &Arc<Self>, kind: &str, m: Value) {
    let tab = m["tab"].as_str().unwrap_or_default().to_owned();
    match kind {
      "panelBrowserOpen" => {
        let folder = m["folder"].as_str().map(str::to_owned);
        let relay = self.tab(&tab);
        let url = m["url"].as_str().and_then(normalize_preview_url);
        // A tab moved to a session on another host shows the page there; switching folders on the same SSH host keeps its proxy
        let moved = acpira_desktop::browser::remote_host(relay.folder().as_deref()) != acpira_desktop::browser::remote_host(folder.as_deref());
        relay.set_folder(folder);
        let page = url.or_else(|| if moved { relay.target() } else { None });
        if let Some(page) = page
          && (Some(&page) != relay.target().as_ref() || moved)
        {
          relay.navigate(page);
        }
      }
      "panelBrowser" => {
        let relay = self.tabs.lock().get(&tab).cloned();
        if let Some(r) = relay {
          r.on_page_message(m["msg"].clone());
        }
      }
      "panelBrowserClose" => {
        let relay = self.tabs.lock().remove(&tab);
        if let Some(r) = relay {
          r.dispose();
        }
      }
      "panelHistory" => {
        let pages = crate::app::app().history.pages();
        let urls: Vec<String> = pages.iter().map(|p| p.url.clone()).filter(|u| normalize_preview_url(u).is_some()).collect();
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
          let running = answering(urls, std::time::Duration::from_millis(800)).await;
          me.post(json!({ "type": "panelHistory", "pages": pages, "running": running }));
        });
      }
      _ => {}
    }
  }

  fn tab(self: &Arc<Self>, tab: &str) -> Arc<BrowserRelay> {
    let mut tabs = self.tabs.lock();
    if let Some(r) = tabs.get(tab) {
      return r.clone();
    }
    let me = Arc::downgrade(self);
    let id = tab.to_owned();
    let relay = BrowserRelay::new(
      Box::new(move |msg| {
        if let Some(w) = me.upgrade() {
          w.post(json!({ "type": "panelBrowser", "tab": id, "msg": msg }));
        }
      }),
      None,
    );
    tabs.insert(tab.to_owned(), relay.clone());
    relay
  }

  fn close_tabs(&self) {
    let tabs: Vec<_> = self.tabs.lock().drain().map(|(_, r)| r).collect();
    for r in tabs {
      r.dispose();
    }
  }

  /// open_browser in this window's tool panel: the tab already on that site navigates (the page brings it forward), else
  /// the page opens a tab on it. What happened, as the engine reports it. The page files the tab under `session` (id and
  /// folder), which need not be the one on screen
  pub fn show_in_panel(&self, url: &str, folder: Option<&str>, session: Option<(&str, &str)>) -> Option<&'static str> {
    let (session_id, cwd) = session.unzip();
    let origin = origin_of(url);
    let target_host = acpira_desktop::browser::remote_host(folder);
    let at = self
      .tabs
      .lock()
      .iter()
      .find(|(_, r)| r.target().and_then(|t| origin_of(&t)) == origin && acpira_desktop::browser::remote_host(r.folder().as_deref()) == target_host)
      .map(|(k, r)| (k.clone(), r.clone()));
    let Some((tab, relay)) = at else {
      self.post(json!({ "type": "panelOpenBrowser", "url": url, "sessionId": session_id, "cwd": cwd }));
      return None;
    };
    let same = relay.target().as_deref() == Some(url);
    if !same {
      relay.navigate(url.to_owned());
    }
    self.post(json!({ "type": "panelOpenBrowser", "url": url, "tab": tab, "sessionId": session_id, "cwd": cwd }));
    Some(if same { "revealed" } else { "navigated" })
  }

  pub fn post_browser_look(&self) {
    for r in self.tabs.lock().values() {
      r.post_look();
    }
  }

  pub fn post_browser_history(&self) {
    for r in self.tabs.lock().values() {
      r.post_history();
    }
  }

  /// Shell-originated messages (showSession, chime, toasts, menu commands) take the same way in, once the page listens
  pub fn post(&self, m: Value) {
    let json = m.to_string();
    if self.ready() {
      self.transport.send(json);
    } else {
      self.shell_queue.lock().push(json);
    }
  }

  /// An answer to a request from the page itself, which listens already though no init has come (the first-run flow)
  pub fn post_now(&self, m: Value) {
    self.transport.send(m.to_string());
  }

  /// Focused and on this session: the user is looking at it
  pub fn watching(&self, session_id: &str) -> bool {
    self.window.is_focused().unwrap_or(false) && self.session_id().as_deref() == Some(session_id)
  }

  pub fn set_theme(&self, dark: bool) {
    let _ = self.window.eval(format!("window.__acpiraTheme && window.__acpiraTheme({dark})"));
  }

  /// Pushes OS window focus into the page so losing focus while focus sits inside a cross-origin browser iframe still
  /// triggers blurred-window throttling and browser tab sleep
  pub fn set_focused(&self, focused: bool) {
    let _ = self.window.eval(format!("window.__acpiraFocus && window.__acpiraFocus({focused})"));
  }

  /// Brought up with the keyboard; a background run only makes sure it shows, behind everything
  pub fn reveal(&self) {
    if crate::app::app().background {
      crate::os::order_back(&self.window);
      return;
    }
    let _ = self.window.unminimize();
    let _ = self.window.show();
    let _ = self.window.set_focus();
  }

  pub fn dispose(&self) {
    self.close_tabs();
    self.transport.detach();
  }
}

impl ShellView for ChatWindow {
  fn view_id(&self) -> &str {
    &self.view_id
  }

  fn host(&self) -> &str {
    "editor"
  }

  fn initial(&self) -> Option<Initial> {
    self.initial.clone()
  }

  fn blob_base(&self) -> Option<String> {
    Some(format!("{APP_ORIGIN}/blobs"))
  }

  fn on_host_message(&self, m: HostMessage) {
    let before = self.session_id();
    if let Some(id) = &m.session {
      *self.shown.lock() = Some(id.clone());
    }
    if m.kind == "noSession" {
      *self.shown.lock() = None;
    }
    let init = m.kind == "init";
    let app = crate::app::app();
    let list_attention = if matches!(m.kind.as_str(), "init" | "sessions" | "sessionsPatch") {
      let track = if app.attention.lock().is_empty() { AttentionTrack::Skip } else { AttentionTrack::Track };
      match self.listed.lock().apply_message(&m, track) {
        ListUpdate::Applied(attention) => attention,
        ListUpdate::Mismatch if m.kind == "sessionsPatch" => {
          // A full list resets the shell and page together if the shell lost its patch base.
          if let Ok(message) = serde_json::value::to_raw_value(&WebviewMsg::ResyncSessions) {
            app.client().send(&self.view_id, message);
          }
          return;
        }
        ListUpdate::Mismatch => None,
      }
    } else {
      None
    };
    self.transport.send(String::from(Box::<str>::from(m.raw)));
    if let Some(ListAttention { settled, cleared }) = list_attention {
      let _ = app.handle.run_on_main_thread(move || {
        let a = crate::app::app();
        // A session one of these windows shows reads as seen to the engine even with the app in the background; the
        // badge keeps it until a window is focused on it (acknowledge_attention)
        let shown: HashSet<String> = a.windows().iter().filter_map(|w| w.session_id()).collect();
        let changed = {
          let mut pending = a.attention.lock();
          let before = pending.len();
          pending.retain(|id, here| {
            *here |= shown.contains(id);
            !cleared.contains(id.as_str()) && (*here || !settled.contains(id.as_str()))
          });
          before != pending.len()
        };
        if changed {
          a.update_attention();
        }
      });
    }
    if self.session_id() != before {
      if let Some(left) = before {
        app.left_session(left);
      }
      app.schedule_save();
      // Engine pushes arrive off the main thread; AppKit and focus checks stay on the event loop.
      let label = self.label.clone();
      let _ = app.handle.run_on_main_thread(move || {
        let a = crate::app::app();
        if let Some(w) = a.window_by_label(&label) {
          a.acknowledge_attention(&w);
        }
      });
    }
    if !init {
      return;
    }
    self.page_ready.store(true, Ordering::SeqCst);
    for q in self.shell_queue.lock().drain(..) {
      self.transport.send(q);
    }
    app.on_page_ready(self);
  }

  fn on_state(&self, state: SidecarState, _detail: Option<&str>) {
    if state != SidecarState::Ready {
      return;
    }
    if self.initialized.swap(true, Ordering::SeqCst) {
      self.load();
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn list_patch_and_snapshot_clear_the_same_attention() {
    let mut patched = ListedSessions::default();
    let init = HostMessage::from_value(&json!({
      "type": "init",
      "state": { "sessions": [{ "id": "wait", "state": "waiting" }, { "id": "gone" }, { "id": "kept", "state": "background", "unread": true }] }
    }));
    patched.update(&init).unwrap();
    let kept = patched.entries[2].id.clone();

    let patch = |base| HostMessage::from_value(&json!({
      "type": "sessionsPatch",
      "patch": { "base": base, "rev": 1, "size": 3, "runs": [[2, 1], { "id": "wait", "unread": null }, { "id": "new" }] }
    }));
    assert!(patched.update(&patch(9)).is_none());
    let result = patched.update(&patch(0)).unwrap();
    assert_eq!(patched.rev, 1);
    assert!(Arc::ptr_eq(&patched.entries[0].id, &kept));
    assert!(result.cleared.contains("wait"));
    assert!(result.cleared.contains("gone"));
    assert!(!result.settled.contains("kept"));

    let full = HostMessage::from_value(&json!({
      "type": "sessions",
      "sessions": [{ "id": "kept", "state": "background", "unread": true }, { "id": "wait" }, { "id": "new" }]
    }));
    let mut whole = ListedSessions::default();
    whole.update(&init).unwrap();
    let result_whole = whole.update(&full).unwrap();
    assert_eq!(result.cleared, result_whole.cleared);
    assert_eq!(result.settled, result_whole.settled);
    patched.update(&full).unwrap();
    assert_eq!(patched.rev, 0);
  }
}
