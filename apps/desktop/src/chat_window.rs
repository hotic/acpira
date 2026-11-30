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
use parking_lot::Mutex;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tauri::WebviewWindow;

use crate::browser::BrowserRelay;
use crate::page::Transport;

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
  /// Last unscoped list: only an id disappearing from a known list proves it was removed.
  listed: Mutex<HashSet<String>>,
  /// The listed sessions that waited on the user at the last list push
  waiting: Mutex<HashSet<String>>,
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
      listed: Mutex::new(HashSet::new()),
      waiting: Mutex::new(HashSet::new()),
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
    self.transport.send(m.raw.get().to_owned());
    let app = crate::app::app();
    if m.kind == "sessions" {
      // A fresh session can finish before it enters the list; only disappearance proves removal.
      #[derive(serde::Deserialize)]
      struct Entry {
        id: String,
        #[serde(default)]
        state: Option<acpira_shared::transcript::SummaryState>,
        // Sent as null when unset
        #[serde(default)]
        unread: Option<bool>,
      }
      #[derive(serde::Deserialize)]
      struct List {
        sessions: Vec<Entry>,
      }
      if let Ok(list) = serde_json::from_str::<List>(m.raw.get()) {
        // Listed with nothing left for the user: read or answered somewhere else since it was counted
        let settled: HashSet<String> =
          list.sessions.iter().filter(|s| !acpira_desktop::platform::still_wants_user(s.state, s.unread == Some(true))).map(|s| s.id.clone()).collect();
        // A wait that ended: its card was answered somewhere (another device), which no showing here stands in for
        let now_waiting: HashSet<String> =
          list.sessions.iter().filter(|s| s.state == Some(acpira_shared::transcript::SummaryState::Waiting)).map(|s| s.id.clone()).collect();
        let answered: HashSet<String> = {
          let mut waiting = self.waiting.lock();
          let answered = waiting.iter().filter(|id| settled.contains(*id)).cloned().collect();
          *waiting = now_waiting;
          answered
        };
        let ids: HashSet<_> = list.sessions.into_iter().map(|s| s.id).collect();
        let removed: HashSet<_> = {
          let mut listed = self.listed.lock();
          let removed = listed.difference(&ids).cloned().collect();
          *listed = ids;
          removed
        };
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
              !removed.contains(id) && !answered.contains(id) && (*here || !settled.contains(id))
            });
            before != pending.len()
          };
          if changed {
            a.update_attention();
          }
        });
      }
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
