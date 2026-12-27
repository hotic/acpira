//! Chat windows: opening one (placement, title bar per platform, its webview's setup), its page's life (attached,
//! reloaded, its content process ended), closing, and the placements saved for the next launch

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use acpira_desktop::client::ShellView;
use acpira_desktop::window_state::{Bounds, Placement, WindowEntry, placeable};
use acpira_desktop::wire::Initial;
use serde_json::json;
use tauri::{WebviewWindow, WebviewWindowBuilder};

use super::platform::open_outside;
use super::{App, ChatWindowOpen, allowed_navigation, app, first_url, log, log_arc};
use crate::browser::BrowserPanelWindow;
use crate::chat_window::{ChatWindow, page_url};

const SIDE_HANDOFF_TIMEOUT: Duration = Duration::from_millis(2500);

#[derive(Default)]
pub struct SideRect {
  pub x: Option<f64>,
  pub y: Option<f64>,
  pub width: Option<f64>,
  pub height: Option<f64>,
  pub viewport_w: Option<f64>,
  pub viewport_h: Option<f64>,
}

#[derive(Default)]
pub struct HandoffReady {
  pub rect: Option<crate::os::DockTargetRect>,
  pub hidden: bool,
  pub animate: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DockHandoffStage {
  Preparing,
  Gliding,
  Revealing,
}

pub enum SideHandoffKind {
  Popout { host_label: String, side_label: String },
  Dock { side_label: String, main_label: String, stage: DockHandoffStage },
}

pub struct PendingSideHandoff {
  pub session_id: String,
  pub kind: SideHandoffKind,
}

/// Clamp `(x, y)` so a `w × h` window stays inside the monitor's work area when available.
fn clamp_to_monitor(host: &WebviewWindow, x: f64, y: f64, w: f64, h: f64) -> (f64, f64) {
  let Ok(Some(mon)) = host.current_monitor() else {
    return (x, y);
  };
  let scale = mon.scale_factor();
  let area = mon.work_area();
  let ax = area.position.x as f64 / scale;
  let ay = area.position.y as f64 / scale;
  let aw = area.size.width as f64 / scale;
  let ah = area.size.height as f64 / scale;
  let max_x = (ax + aw - w).max(ax);
  let max_y = (ay + ah - h).max(ay);
  (x.clamp(ax, max_x), y.clamp(ay, max_y))
}

impl App {
  pub fn windows(&self) -> Vec<Arc<ChatWindow>> {
    self.windows.lock().clone()
  }

  pub fn window_by_label(&self, label: &str) -> Option<Arc<ChatWindow>> {
    self.windows.lock().iter().find(|w| w.label == label).cloned()
  }

  pub fn browser_by_label(&self, label: &str) -> Option<Arc<BrowserPanelWindow>> {
    self.browsers.lock().iter().find(|w| w.label == label).cloned()
  }

  pub fn focused_window(&self) -> Option<Arc<ChatWindow>> {
    let last = self.last_focused.lock().clone();
    let windows = self.windows.lock();
    last.and_then(|l| windows.iter().find(|w| w.label == l).cloned()).or_else(|| windows.first().cloned())
  }

  pub fn on_focus(&self, w: &ChatWindow) {
    *self.last_focused.lock() = Some(w.label.clone());
    self.acknowledge_attention(w);
    self.client().event(json!({ "type": "windowFocus" }));
  }

  /// The page has its init state: the live context slots go after
  pub fn on_page_ready(&self, w: &ChatWindow) {
    if let Some(u) = self.updater() {
      w.post(json!({ "type": "updateState", "state": u.state() }));
    }
    if let Some(menus) = self.page_menu.lock().clone() {
      w.post(json!({ "type": "desktopMenu", "menus": menus }));
      w.post(json!({
        "type": "windowState",
        "maximized": w.window.is_maximized().unwrap_or(false),
        "pinned": w.pinned.load(Ordering::SeqCst),
      }));
    } else if w.is_side {
      w.post(json!({
        "type": "windowState",
        "maximized": w.window.is_maximized().unwrap_or(false),
        "pinned": w.pinned.load(Ordering::SeqCst),
      }));
    }
    if self.share_context() {
      for m in self.context.lock().replay() {
        w.post(m);
      }
    }
    // Once a recovery replacement window reaches `init`, permanently mark the crashed window it replaced as superseded
    // for the rest of its lifetime (so reloading and crashing again after the replacement closes cannot re-persist it).
    if let Some(old_label) = w.take_supersedes()
      && let Some(old) = self.window_by_label(&old_label)
      && (old.in_recovery() || !old.ready())
    {
      old.mark_superseded();
      let h = self.handle.clone();
      let _ = h.run_on_main_thread(|| app().save_windows());
    } else if !w.is_side && self.windows().iter().any(|x| !x.is_side && x.in_recovery()) {
      self.schedule_save();
    }
  }

  /// Where WebView2 keeps its profile: Tauri's default (%LOCALAPPDATA%\<identifier>) unless a smoke run gave the app a
  /// profile of its own; every webview of the process has to use the same one. WebKitGTK keeps its website data and its
  /// cache there too, under the cache folder: the page keeps nothing in web storage. WKWebView keeps its data in the
  /// system's store whatever this says (Tauri only keys the webviews' shared context by it)
  pub(super) fn webview_data(&self) -> PathBuf {
    self.paths.webview_data.clone().unwrap_or_else(|| {
      if cfg!(windows) {
        self.paths.logs.parent().map(Path::to_path_buf).unwrap_or_default()
      } else if cfg!(target_os = "linux") {
        self.paths.cache.join("webview")
      } else {
        self.paths.user_data.clone()
      }
    })
  }

  /// WebView2's browser arguments (the same for every webview of the process): wry's own (no mini menu, no SmartScreen
  /// check of the app's pages) and, in a background run, rendering that goes on while other windows cover the app's
  pub(super) fn browser_args(&self) -> String {
    let mut args = String::from("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection");
    if self.background {
      args.push_str(",CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows --disable-renderer-backgrounding");
      args.push_str(" --disable-background-timer-throttling");
    }
    args
  }

  pub(super) fn dark(&self) -> bool {
    crate::os::dark_mode()
  }

  pub(super) fn next_label(&self, prefix: &str) -> String {
    format!("{prefix}-{}", self.window_seq.fetch_add(1, Ordering::SeqCst) + 1)
  }

  /// A new chat window on a session, the most recent one, or none (a fresh view)
  pub fn open(self: &Arc<Self>, initial: Option<Initial>, how: ChatWindowOpen) -> Option<Arc<ChatWindow>> {
    let label = self.next_label("chat");
    let mut b = WebviewWindowBuilder::new(&self.handle, &label, first_url("editor"))
      .title("Acpira")
      .inner_size(1180.0, 820.0)
      .min_inner_size(420.0, 360.0)
      .visible(false)
      .background_color(if self.dark() {
        tauri::window::Color(0x18, 0x18, 0x18, 0xff)
      } else {
        tauri::window::Color(0xf8, 0xf8, 0xf8, 0xff)
      })
      .initialization_script(crate::INIT_SCRIPT.as_str())
      .data_directory(self.webview_data())
      .additional_browser_args(&self.browser_args())
      // The page's own drag and drop: Tauri's handler would take every drag (Finder files, the session list's reordering)
      // away from the DOM; the page reads a dropped file itself and asks for its path (acpira_drag_paths)
      .disable_drag_drop_handler()
      .on_navigation(allowed_navigation)
      .on_new_window(|url, _| {
        open_outside(url.as_str());
        tauri::webview::NewWindowResponse::Deny
      });
    match how.place {
      Some(Placement::At(r)) => b = b.position(r.x, r.y).inner_size(r.width, r.height),
      Some(Placement::Size { width, height }) => b = b.inner_size(width, height),
      None => {}
    }
    #[cfg(target_os = "macos")]
    {
      // No title bar: the page's column title row and sheet header are the title bar (data-drag-region) and leave the
      // traffic lights their room (desktop.css --lights-w). We own the traffic lights' placement in mac.rs
      // (install_lights / set_lights_x) instead of Tauri's traffic_light_position, which only runs in TaoView::drawRect:
      // and fights dynamic x changes
      b = b.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    }
    // No system title bar either: the page draws the caption's buttons and the menu (chat/DesktopFrame.tsx WindowCaption,
    // AppMenus). The system still gives the undecorated window its shadow, rounded corners and resize edges, and the
    // title row's drag and double click are the system's own (init.js)
    #[cfg(windows)]
    {
      b = b.decorations(false).shadow(true);
    }
    // Linux the same way: Tauri's runtime resizes an undecorated GTK window from its edges, the title row moves it
    // (init.js); there is no system shadow around it
    #[cfg(target_os = "linux")]
    {
      b = b.decorations(false);
    }
    let window = match b.build() {
      Ok(w) => w,
      Err(e) => {
        log(&format!("window failed: {e}"));
        return None;
      }
    };
    #[cfg(target_os = "macos")]
    crate::mac::install_lights(&window);
    self.prepare(&window);
    let w = Arc::new(ChatWindow::new(window.clone(), initial));
    self.windows.lock().push(w.clone());
    {
      let mut last = self.last_focused.lock();
      if last.is_none() {
        *last = Some(label.clone());
      }
    }
    if how.maximized {
      let _ = window.maximize();
    }
    // Attach before the page loads: its `ready` must find the view
    self.client().attach(w.clone() as Arc<dyn ShellView>);
    if cfg!(target_os = "macos") {
      w.load();
    }
    self.schedule_save();
    Some(w)
  }

  /// Open a detached native OS window for one side chat in place, or focus it if already popped out.
  pub fn open_side(
    self: &Arc<Self>,
    host_label: &str,
    session_id: String,
    parent_id: String,
    token: Option<String>,
    rect: SideRect,
  ) -> Option<Arc<ChatWindow>> {
    if let Some(existing) = self.windows().into_iter().find(|w| w.is_side && w.session_id().as_deref() == Some(session_id.as_str())) {
      existing.reveal();
      if let Some(tok) = token
        && let Some(host) = self.window_by_label(host_label)
      {
        host.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "commit", "role": "popout" }));
      }
      return Some(existing);
    }
    let label = self.next_label("side");
    let host = self
      .window_by_label(host_label)
      .or_else(|| self.windows().into_iter().find(|w| !w.is_side && w.session_id().as_deref() == Some(parent_id.as_str())))
      .or_else(|| self.focused_window());
    let (w_px, h_px, place) = if let Some(h) = &host
      && let (Ok(scale), Ok(pos), Ok(size)) = (h.window.scale_factor(), h.window.inner_position(), h.window.inner_size())
    {
      let p = pos.to_logical::<f64>(scale);
      let s = size.to_logical::<f64>(scale);
      let zx = rect.viewport_w.filter(|&v| v > 1.0).map(|v| s.width / v).unwrap_or(1.0);
      let zy = rect.viewport_h.filter(|&v| v > 1.0).map(|v| s.height / v).unwrap_or(1.0);
      let w = rect.width.map(|v| (v * zx).round()).unwrap_or(560.0).clamp(360.0, 1400.0);
      let ht = rect.height.map(|v| (v * zy).round()).unwrap_or(520.0).clamp(140.0, 1100.0);
      let raw_x = rect.x.map(|v| (p.x + v * zx).round()).unwrap_or_else(|| p.x + (s.width - w - 32.0).max(24.0));
      let raw_y = rect.y.map(|v| (p.y + v * zy).round()).unwrap_or_else(|| p.y + (s.height - ht - 48.0).max(32.0));
      let (cx, cy) = clamp_to_monitor(&h.window, raw_x, raw_y, w, ht);
      (w, ht, Some((cx, cy)))
    } else {
      (rect.width.unwrap_or(560.0).clamp(360.0, 1400.0), rect.height.unwrap_or(520.0).clamp(140.0, 1100.0), None)
    };
    let mut b = WebviewWindowBuilder::new(&self.handle, &label, first_url("side"))
      .title("Acpira")
      .inner_size(w_px, h_px)
      .min_inner_size(360.0, 140.0)
      .visible(false)
      .background_color(if self.dark() {
        tauri::window::Color(0x1e, 0x1e, 0x1e, 0xff)
      } else {
        tauri::window::Color(0xf8, 0xf8, 0xf8, 0xff)
      })
      .initialization_script(crate::INIT_SCRIPT.as_str())
      .data_directory(self.webview_data())
      .additional_browser_args(&self.browser_args())
      .disable_drag_drop_handler()
      .on_navigation(allowed_navigation)
      .on_new_window(|url, _| {
        open_outside(url.as_str());
        tauri::webview::NewWindowResponse::Deny
      });
    if let Some((x, y)) = place {
      b = b.position(x, y);
    }
    #[cfg(target_os = "macos")]
    {
      b = b.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    }
    #[cfg(windows)]
    {
      b = b.decorations(false).shadow(true);
    }
    #[cfg(target_os = "linux")]
    {
      b = b.decorations(false);
    }
    let window = match b.build() {
      Ok(w) => w,
      Err(e) => {
        log(&format!("side window failed: {e}"));
        if let Some(tok) = token
          && let Some(h) = self.window_by_label(host_label)
        {
          h.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "cancel", "role": "popout" }));
        }
        return None;
      }
    };
    #[cfg(target_os = "macos")]
    crate::mac::install_side_lights(&window);
    self.prepare(&window);
    let w = Arc::new(ChatWindow::new_side(window.clone(), session_id.clone(), parent_id));
    self.windows.lock().push(w.clone());
    if let Some(tok) = token {
      self.side_handoffs.lock().insert(
        tok.clone(),
        PendingSideHandoff {
          session_id: session_id.clone(),
          kind: SideHandoffKind::Popout { host_label: host_label.to_owned(), side_label: label.clone() },
        },
      );
      crate::os::keep_rendering_in_background(&window, log_arc());
      crate::os::prepare_hidden_handoff(&window, host.as_ref().map(|h| &h.window));
      w.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "prepare", "role": "popout" }));
      self.schedule_handoff_timeout(tok);
    }
    self.client().attach(w.clone() as Arc<dyn ShellView>);
    if cfg!(target_os = "macos") {
      w.load();
    }
    Some(w)
  }

  /// Return a popped-out side chat to its parent's main window overlay in place, keeping the standalone window visible
  /// until the host window confirms the floating pane is painted underneath.
  pub fn dock_side(self: &Arc<Self>, side_label: &str, session_id: String, parent_id: String, token: Option<String>) {
    let target = self
      .windows()
      .into_iter()
      .find(|w| !w.is_side && w.session_id().as_deref() == Some(parent_id.as_str()))
      .or_else(|| self.windows().into_iter().find(|w| !w.is_side));
    let Some(main) = target else {
      if let Some(tok) = token
        && let Some(side) = self.window_by_label(side_label)
      {
        side.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "cancel", "role": "dock" }));
      }
      return;
    };
    let mut msg = json!({ "type": "openSideChat", "sessionId": session_id, "parentId": parent_id });
    if let Some(side) = self.window_by_label(side_label)
      && let (Ok(ms), Ok(mp), Ok(msz), Ok(ss), Ok(sp), Ok(ssz)) = (
        main.window.scale_factor(),
        main.window.inner_position(),
        main.window.inner_size(),
        side.window.scale_factor(),
        side.window.inner_position(),
        side.window.inner_size(),
      )
    {
      let m_pos = mp.to_logical::<f64>(ms);
      let m_size = msz.to_logical::<f64>(ms);
      let s_pos = sp.to_logical::<f64>(ss);
      let s_size = ssz.to_logical::<f64>(ss);
      msg["x"] = json!((s_pos.x - m_pos.x).round());
      msg["y"] = json!((s_pos.y - m_pos.y).round());
      msg["width"] = json!(s_size.width.round());
      msg["height"] = json!(s_size.height.round());
      msg["hostW"] = json!(m_size.width.round());
      msg["hostH"] = json!(m_size.height.round());
    }
    if let Some(tok) = token {
      msg["token"] = json!(tok);
      self.side_handoffs.lock().insert(
        tok.clone(),
        PendingSideHandoff {
          session_id,
          kind: SideHandoffKind::Dock {
            side_label: side_label.to_owned(),
            main_label: main.label.clone(),
            stage: DockHandoffStage::Preparing,
          },
        },
      );
      main.post(msg);
      self.schedule_handoff_timeout(tok);
      return;
    }
    main.post(msg);
    main.reveal();
    if let Some(side) = self.window_by_label(side_label) {
      side.docking.store(true, Ordering::SeqCst);
      crate::os::hide_window_now(&side.window);
      let _ = side.window.close();
    }
  }

  /// Promote a popped-out side chat into an independent top-level session, close the standalone side window,
  /// and focus the host main window (or a fresh main window) on that session.
  pub fn detach_side(self: &Arc<Self>, side_label: &str, session_id: String, parent_id: String) {
    let existing = self
      .windows()
      .into_iter()
      .find(|w| !w.is_side && w.session_id().as_deref() == Some(parent_id.as_str()))
      .or_else(|| self.windows().into_iter().find(|w| !w.is_side));
    if let Some(main) = existing {
      main.post(json!({ "type": "showSession", "id": session_id, "detach": true }));
      main.reveal();
    } else {
      if let Some(side) = self.window_by_label(side_label)
        && let Ok(msg) = serde_json::value::to_raw_value(&acpira_shared::protocol::WebviewMsg::DetachBranch {
          id: session_id.clone(),
          select: None,
        })
      {
        self.client().send(&side.view_id, msg);
      }
      self.open(Some(Initial::Session(session_id)), self.place_of_last());
    }
    if let Some(side) = self.window_by_label(side_label) {
      side.docking.store(true, Ordering::SeqCst);
      crate::os::hide_window_now(&side.window);
      let _ = side.window.close();
    }
  }

  /// Bring the parent session's main window to the front after a standalone side window hands off a reply or excerpt,
  /// optionally staging a text attachment chip into the parent composer and focusing it.
  pub fn handoff_side(self: &Arc<Self>, parent_id: String, attachment: Option<serde_json::Value>) {
    let existing = self
      .windows()
      .into_iter()
      .find(|w| !w.is_side && w.session_id().as_deref() == Some(parent_id.as_str()))
      .or_else(|| self.windows().into_iter().find(|w| !w.is_side));
    let is_existing = existing.is_some();
    let target = existing.or_else(|| self.open(Some(Initial::Session(parent_id.clone())), self.place_of_last()));
    if let Some(main) = target {
      let has_draft = attachment.is_some();
      if let Some(draft) = attachment {
        main.post(json!({
          "type": "pluginComposer",
          "session": parent_id,
          "text": "",
          "replace": false,
          "attachments": [draft],
        }));
      }
      if is_existing {
        main.post(json!({ "type": "showSession", "id": parent_id }));
      }
      if has_draft {
        main.post(json!({ "type": "focusComposer", "session": parent_id }));
      }
      main.reveal();
    }
  }

  /// Grow a compact popped-out draft window upward on its first prompt while keeping its bottom edge anchored.
  pub fn grow_side(&self, label: &str, target_h: f64) {
    let Some(w) = self.window_by_label(label) else { return };
    if !w.is_side {
      return;
    }
    let Ok(scale) = w.window.scale_factor() else { return };
    let Ok(pos) = w.window.outer_position() else { return };
    let Ok(size) = w.window.inner_size() else { return };
    let p = pos.to_logical::<f64>(scale);
    let s = size.to_logical::<f64>(scale);
    let next_h = target_h.clamp(s.height, 920.0).round();
    if next_h - s.height < 16.0 {
      return;
    }
    let raw_y = (p.y - (next_h - s.height)).round();
    let (cx, cy) = clamp_to_monitor(&w.window, p.x, raw_y, s.width, next_h);
    let _ = w.window.set_position(tauri::LogicalPosition::new(cx, cy));
    let _ = w.window.set_size(tauri::LogicalSize::new(s.width, next_h));
  }

  fn has_pending_popout(&self, label: &str) -> bool {
    self.side_handoffs.lock().values().any(|h| matches!(&h.kind, SideHandoffKind::Popout { side_label, .. } if side_label == label))
  }

  fn schedule_handoff_timeout(&self, token: String) {
    let handle = self.handle.clone();
    tauri::async_runtime::spawn(async move {
      tokio::time::sleep(SIDE_HANDOFF_TIMEOUT).await;
      let _ = handle.run_on_main_thread(move || {
        if let Some(a) = crate::app::try_app() {
          a.finish_side_handoff(&token, true);
        }
      });
    });
  }

  pub fn side_handoff_ready(&self, label: &str, session_id: &str, token: &str, role: &str, ready: HandoffReady) {
    match role {
      "popout" => {
        let valid = self.side_handoffs.lock().get(token).is_some_and(|h| {
          h.session_id == session_id
            && matches!(&h.kind, SideHandoffKind::Popout { side_label, .. } if side_label == label)
        });
        if valid {
          self.finish_side_handoff(token, false);
        }
      }
      "dock-reveal" => {
        let valid = self.side_handoffs.lock().get(token).is_some_and(|h| {
          h.session_id == session_id
            && matches!(
              &h.kind,
              SideHandoffKind::Dock { main_label, stage: DockHandoffStage::Revealing, .. } if main_label == label
            )
        });
        if valid {
          self.finish_side_handoff(token, false);
        }
      }
      "dock" => {
        let pair = self.side_handoffs.lock().get(token).and_then(|h| {
          if h.session_id != session_id {
            return None;
          }
          match &h.kind {
            SideHandoffKind::Dock { side_label, main_label, stage: DockHandoffStage::Preparing } if main_label == label => {
              Some((side_label.clone(), main_label.clone()))
            }
            _ => None,
          }
        });
        let Some((side_label, main_label)) = pair else { return };
        if ready.animate
          && !self.background
          && let Some(target) = ready.rect
          && let (Some(side), Some(main)) = (self.window_by_label(&side_label), self.window_by_label(&main_label))
        {
          let tok_landed = token.to_owned();
          let hidden = ready.hidden;
          let outcome = crate::os::start_dock_glide(&side.window, &main.window, target, move || {
            if let Some(a) = crate::app::try_app() {
              a.on_dock_glide_landed(&tok_landed, hidden);
            }
          });
          if outcome == crate::os::DockGlideOutcome::Started {
            if let Some(h) = self.side_handoffs.lock().get_mut(token)
              && let SideHandoffKind::Dock { stage, .. } = &mut h.kind
            {
              *stage = DockHandoffStage::Gliding;
            }
            return;
          }
        }
        self.on_dock_glide_landed(token, ready.hidden);
      }
      _ => {}
    }
  }

  fn on_dock_glide_landed(&self, token: &str, hidden: bool) {
    if hidden {
      let reveal = {
        let mut map = self.side_handoffs.lock();
        map.get_mut(token).and_then(|h| match &mut h.kind {
          SideHandoffKind::Dock { main_label, stage, .. } => {
            *stage = DockHandoffStage::Revealing;
            Some((h.session_id.clone(), main_label.clone()))
          }
          SideHandoffKind::Popout { .. } => None,
        })
      };
      if let Some((session_id, main_label)) = reveal
        && let Some(main) = self.window_by_label(&main_label)
      {
        main.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": token, "phase": "reveal", "role": "dock" }));
      }
      return;
    }
    self.finish_side_handoff(token, false);
  }

  fn finish_side_handoff(&self, token: &str, timed_out: bool) {
    let Some(pending) = self.side_handoffs.lock().remove(token) else { return };
    let session_id = pending.session_id;
    let tok = token.to_owned();
    match pending.kind {
      SideHandoffKind::Popout { host_label, side_label } => {
        let Some(side) = self.window_by_label(&side_label) else {
          if let Some(host) = self.window_by_label(&host_label) {
            host.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "cancel", "role": "popout" }));
          }
          return;
        };
        if timed_out && !side.ready() {
          // Standalone page never reached init: roll back cleanly without discarding the host's session.
          side.docking.store(true, Ordering::SeqCst);
          crate::os::hide_window_now(&side.window);
          let _ = side.window.close();
          if let Some(host) = self.window_by_label(&host_label) {
            host.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "cancel", "role": "popout" }));
          }
          return;
        }
        let side_win = side.window.clone();
        let complete = move || {
          let Some(a) = crate::app::try_app() else { return };
          if let Some(s) = a.window_by_label(&side_label) {
            crate::os::reveal_handoff_window(&s.window);
            s.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "commit", "role": "popout" }));
          }
          if let Some(h) = a.window_by_label(&host_label) {
            h.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "commit", "role": "popout" }));
          }
        };
        if timed_out {
          complete();
        } else {
          crate::os::flush_webview_paint(&side_win, complete);
        }
      }
      SideHandoffKind::Dock { side_label, main_label, .. } => {
        if timed_out
          && let Some(s) = self.window_by_label(&side_label)
        {
          crate::os::cancel_dock_glide(&s.window);
        }
        let Some(main) = self.window_by_label(&main_label) else {
          if let Some(side) = self.window_by_label(&side_label) {
            crate::os::cancel_dock_glide(&side.window);
            side.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "cancel", "role": "dock" }));
          }
          return;
        };
        let main_win = main.window.clone();
        let complete = move || {
          let Some(a) = crate::app::try_app() else { return };
          if let Some(m) = a.window_by_label(&main_label) {
            m.post(json!({ "type": "sideChatHandoff", "sessionId": session_id, "token": tok, "phase": "commit", "role": "dock" }));
            m.reveal();
          }
          if let Some(s) = a.window_by_label(&side_label) {
            s.docking.store(true, Ordering::SeqCst);
            crate::os::hide_window_now(&s.window);
            let _ = s.window.close();
          }
        };
        if timed_out {
          complete();
        } else {
          crate::os::flush_webview_paint(&main_win, complete);
        }
      }
    }
  }

  fn cancel_handoffs_for_window(&self, label: &str) {
    let victims: Vec<(String, PendingSideHandoff)> = {
      let mut map = self.side_handoffs.lock();
      let keys: Vec<String> = map
        .iter()
        .filter(|(_, h)| match &h.kind {
          SideHandoffKind::Popout { host_label, side_label } => host_label == label || side_label == label,
          SideHandoffKind::Dock { side_label, main_label, .. } => side_label == label || main_label == label,
        })
        .map(|(k, _)| k.clone())
        .collect();
      keys.into_iter().filter_map(|k| map.remove(&k).map(|v| (k, v))).collect()
    };
    for (tok, h) in victims {
      match h.kind {
        SideHandoffKind::Popout { host_label, .. } if host_label != label => {
          if let Some(host) = self.window_by_label(&host_label) {
            host.post(json!({ "type": "sideChatHandoff", "sessionId": h.session_id, "token": tok, "phase": "cancel", "role": "popout" }));
          }
        }
        SideHandoffKind::Dock { side_label, main_label, .. } => {
          if let Some(side) = self.window_by_label(&side_label) {
            crate::os::cancel_dock_glide(&side.window);
            if side_label != label {
              side.post(json!({ "type": "sideChatHandoff", "sessionId": h.session_id, "token": tok, "phase": "cancel", "role": "dock" }));
            }
          }
          if main_label != label
            && let Some(main) = self.window_by_label(&main_label)
          {
            main.post(json!({ "type": "sideChatHandoff", "sessionId": h.session_id, "token": tok, "phase": "cancel", "role": "dock" }));
          }
        }
        _ => {}
      }
    }
  }

  /// What every page's webview gets before its first real page: the frame-rate switch, background rendering for a
  /// smoke run, on Windows the clipboard and dropped paths (win::hook_webview), on Linux a drag's paths
  /// (linux::hook_webview)
  pub(super) fn prepare(&self, window: &WebviewWindow) {
    crate::os::unlock_frame_rate(window, log_arc());
    #[cfg(windows)]
    crate::win::hook_webview(window, log_arc());
    #[cfg(target_os = "linux")]
    crate::linux::hook_webview(window, log_arc());
    #[cfg(target_os = "macos")]
    crate::touch::install(window, log_arc());
    if self.background {
      crate::os::keep_rendering_in_background(window, log_arc());
    }
  }

  /// The page listens: the window shows (the Electron app's ready-to-show), without the focus in a background run
  pub fn page_attached(&self, label: &str) {
    if self.has_pending_popout(label) {
      return;
    }
    let window = self.window_by_label(label).map(|w| w.window.clone()).or_else(|| self.browser_by_label(label).map(|b| b.window.clone()));
    let Some(window) = window else { return };
    if window.is_visible().unwrap_or(true) {
      return;
    }
    if self.background {
      crate::os::order_back(&window);
    } else if self.browser_by_label(label).is_some_and(|b| !b.focus_on_show()) {
      crate::os::order_front(&window);
    } else {
      let _ = window.show();
      let _ = window.set_focus();
    }
  }

  /// View › Reload: the page starts over on the app's own page
  pub fn reload(&self, label: &str) {
    if let Some(w) = self.window_by_label(label) {
      w.load();
    } else if let Some(b) = self.browser_by_label(label) {
      b.transport.detach();
      let _ = b.window.navigate(page_url("browser"));
    }
  }

  /// macOS: a page's WebContent process ended, which leaves the window blank. Besides a crash, WebKit's UI process
  /// kills it when a layer tree commit fails its checks: on macOS 27.0.1 a long session failed
  /// `RemoteScrollingCoordinatorProxy::establishLayerTreeScrollingRelations`, and since the reloaded page came back the
  /// same, every popover or settings page opened after it killed the process again. The first end reloads the page (what
  /// wry did by default); another within PAGE_END_REPEAT turns async overflow scrolling off for that webview first
  /// (mac.rs sync_overflow_scrolling), which takes the overflow nodes and that check out of the page, at the cost of
  /// overflow scrolling on the page's main thread until the window closes
  #[cfg(target_os = "macos")]
  pub fn page_process_ended(&self, label: &str) {
    const PAGE_END_REPEAT: Duration = Duration::from_secs(300);
    let now = Instant::now();
    let again = self.page_ended.lock().insert(label.to_owned(), now).is_some_and(|t| now.duration_since(t) < PAGE_END_REPEAT);
    let window = self.window_by_label(label).map(|w| w.window.clone()).or_else(|| self.browser_by_label(label).map(|b| b.window.clone()));
    let Some(window) = window else { return };
    if again {
      log(&format!("page {label}: WebContent process ended again; reloading with async overflow scrolling off"));
      crate::mac::sync_overflow_scrolling(&window, log_arc());
    } else {
      log(&format!("page {label}: WebContent process ended; reloading"));
    }
    self.reload(label);
  }

  /// Windows: WebView2 reported a child process failure (`ICoreWebView2::ProcessFailed`). Every failure goes to
  /// desktop.log with kind, reason, exit code and module. A top-level renderer exit (`render-process-exited`) replaces
  /// the frameless app document with Edge's sad-tab page (hiding caption buttons and drag regions), so the shell
  /// triggers a clean reload outside the COM callback, capped per window so a deterministic crash cannot loop forever
  #[cfg(windows)]
  pub fn page_process_failed(&self, label: &str, info: crate::win::ProcessFailed) {
    log(&format!("page {label}: webview2 process failed ({})", info.summary()));
    if info.reloadable {
      self.schedule_crash_reload(label);
    }
  }

  /// Linux: WebKitGTK reported that a window's WebKitWebProcess ended (`web-process-terminated`), leaving the window
  /// blank and unresponsive unless reloaded. Log the reason and trigger a bounded reload outside the GTK signal.
  #[cfg(target_os = "linux")]
  pub fn page_process_terminated(&self, label: &str, reason: &str, reloadable: bool) {
    log(&format!("page {label}: webkit web process terminated ({reason})"));
    if reloadable {
      self.schedule_crash_reload(label);
    }
  }

  #[cfg(any(windows, target_os = "linux"))]
  fn schedule_crash_reload(&self, label: &str) {
    const CRASH_WINDOW: Duration = Duration::from_secs(60);
    const MAX_AUTO_RELOADS: usize = 3;
    if self.quitting.load(Ordering::SeqCst) {
      return;
    }
    if self.window_by_label(label).is_none() && self.browser_by_label(label).is_none() {
      return;
    }
    let now = Instant::now();
    let count = {
      let mut crashes = self.page_crashes.lock();
      let times = crashes.entry(label.to_owned()).or_default();
      times.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
      times.push(now);
      times.len()
    };
    if count > MAX_AUTO_RELOADS {
      log(&format!(
        "page {label}: render process failed {count} times in {}s; skipping auto-reload",
        CRASH_WINDOW.as_secs()
      ));
      return;
    }
    let delay = match count {
      1 => Duration::from_millis(100),
      2 => Duration::from_secs(1),
      _ => Duration::from_secs(2),
    };
    log(&format!("page {label}: reloading after render process exit ({count}/{MAX_AUTO_RELOADS})"));
    let label = label.to_owned();
    let handle = self.handle.clone();
    // Queue from a worker thread so the reload never re-enters WebView2's COM callback or WebKitGTK's signal emission
    tauri::async_runtime::spawn(async move {
      tokio::time::sleep(delay).await;
      let _ = handle.run_on_main_thread(move || {
        if let Some(a) = crate::app::try_app()
          && !a.quitting.load(Ordering::SeqCst)
        {
          a.reload(&label);
        }
      });
    });
  }

  pub fn window_closed(&self, label: &str) {
    self.page_ended.lock().remove(label);
    #[cfg(any(windows, target_os = "linux"))]
    self.page_crashes.lock().remove(label);
    if let Some(b) = self.browser_by_label(label) {
      b.relay.dispose();
      self.browsers.lock().retain(|x| x.label != label);
      return;
    }
    let Some(w) = self.window_by_label(label) else { return };
    self.cancel_handoffs_for_window(label);
    if w.is_side
      && !w.docking.load(Ordering::SeqCst)
      && let Some(parent_id) = w.side_parent.lock().clone()
      && let Ok(msg) = serde_json::value::to_raw_value(&acpira_shared::protocol::WebviewMsg::SideChat {
        session_id: parent_id,
        request_id: "standalone".to_owned(),
        op: acpira_shared::protocol::SideChatOp::Close { discard_empty: true },
      })
    {
      self.client().send(&w.view_id, msg);
    }
    self.client().detach(&w.view_id);
    w.dispose();
    self.windows.lock().retain(|x| x.label != label);
    {
      let mut last = self.last_focused.lock();
      if last.as_deref() == Some(label) {
        *last = None;
      }
    }
    // A window closed by hand lends its place to the next new one; at quit every window stays in the list.
    // Standalone side-chat pop-outs never overwrite main window restore placements.
    let entry = self.known.lock().remove(label);
    if !w.is_side {
      if !self.quitting.load(Ordering::SeqCst)
        && !w.in_recovery()
        && !w.superseded()
        && let Some(e) = entry
      {
        self.windows_state.lock().last = Some(e);
      }
      self.save_windows();
    }
  }

  /// The freshest entry when a window is about to close (the close button, ⌘W)
  pub fn window_closing(&self, label: &str) {
    if self.quitting.load(Ordering::SeqCst) {
      return;
    }
    if let Some(w) = self.window_by_label(label)
      && !w.is_side
      && let Some(e) = self.entry_of(&w)
    {
      self.known.lock().insert(label.to_owned(), e);
    }
  }

  fn entry_of(&self, w: &ChatWindow) -> Option<WindowEntry> {
    let win = &w.window;
    let maximized = win.is_maximized().unwrap_or(false);
    let scale = win.scale_factor().ok()?;
    let bounds = if maximized || win.is_fullscreen().unwrap_or(false) || win.is_minimized().unwrap_or(false) {
      // Not the normal bounds: keep the ones saved before
      self.known.lock().get(&w.label).and_then(|e| e.bounds)
    } else {
      let pos = win.outer_position().ok()?.to_logical::<f64>(scale);
      let size = win.inner_size().ok()?.to_logical::<f64>(scale);
      Some(Bounds { x: pos.x, y: pos.y, width: size.width, height: size.height })
    };
    let session = w.session_id();
    Some(WindowEntry { bounds, maximized, empty: session.is_none() && w.explicit_empty(), session })
  }

  pub fn save_windows(&self) {
    if self.quitting.load(Ordering::SeqCst) {
      return;
    }
    let live = self.windows();
    let has_healthy_main = live.iter().any(|w| !w.is_side && w.ready() && !w.in_recovery() && !w.superseded());
    let entries: Vec<WindowEntry> = live
      .iter()
      .filter(|w| should_persist_window(w.is_side, w.in_recovery(), w.superseded(), has_healthy_main))
      .filter_map(|w| {
        let e = self.entry_of(w)?;
        self.known.lock().insert(w.label.clone(), e.clone());
        Some(e)
      })
      .collect();
    let mut state = self.windows_state.lock();
    state.windows = entries;
    self.window_store.write(&state);
  }

  /// Moved, resized or on another session: saved once things settle
  pub fn schedule_save(&self) {
    let seq = self.save_seq.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn(async move {
      tokio::time::sleep(Duration::from_millis(500)).await;
      let a = app();
      if a.save_seq.load(Ordering::SeqCst) == seq {
        let h = a.handle.clone();
        let _ = h.run_on_main_thread(|| app().save_windows());
      }
    });
  }

  pub fn place_of(&self, e: Option<&WindowEntry>) -> ChatWindowOpen {
    let Some(e) = e else { return ChatWindowOpen::default() };
    let areas: Vec<Bounds> = self
      .handle
      .available_monitors()
      .unwrap_or_default()
      .iter()
      .map(|m| {
        let s = m.scale_factor();
        let a = m.work_area();
        Bounds {
          x: f64::from(a.position.x) / s,
          y: f64::from(a.position.y) / s,
          width: f64::from(a.size.width) / s,
          height: f64::from(a.size.height) / s,
        }
      })
      .collect();
    ChatWindowOpen { place: e.bounds.map(|b| placeable(b, &areas)), maximized: e.maximized }
  }

  pub(super) fn place_of_last(&self) -> ChatWindowOpen {
    let last = self.windows_state.lock().last.clone();
    self.place_of(last.as_ref())
  }

  /// The windows open at the last quit come back; links that launched the app show their sessions after that
  pub fn restore(self: &Arc<Self>) {
    let state = self.windows_state.lock().clone();
    let restore = if state.windows.is_empty() { vec![state.last.clone().unwrap_or_default()] } else { state.windows.clone() };
    for e in &restore {
      let initial = Some(if e.empty {
        Initial::Empty
      } else {
        e.session.clone().map(Initial::Session).unwrap_or(Initial::MostRecent)
      });
      self.open(initial, self.place_of(Some(e)));
    }
    let links = self.pending_links.lock().take().unwrap_or_default();
    for l in links {
      self.take_link(&l);
    }
  }

  /// Opens a fresh main window attached with `Initial::Empty` so a broken remembered session can be bypassed
  /// without deleting saved sessions, drafts, or settings.
  pub fn open_empty_recovery(self: &Arc<Self>, from_label: &str) -> bool {
    let open = self
      .window_by_label(from_label)
      .and_then(|w| self.entry_of(&w))
      .map(|e| self.place_of(Some(&e)))
      .unwrap_or_else(|| self.place_of_last());
    let Some(created) = self.open(Some(Initial::Empty), open) else {
      return false;
    };
    created.set_supersedes(from_label.to_owned());
    true
  }

  /// A window was resized: its page shows the caption's maximize or restore glyph (Windows)
  pub fn window_resized(&self, label: &str) {
    if self.page_menu.lock().is_none() {
      return;
    }
    if let Some(w) = self.window_by_label(label) {
      let maximized = w.window.is_maximized().unwrap_or(false);
      if w.maximized.swap(maximized, std::sync::atomic::Ordering::SeqCst) != maximized {
        let msg = json!({
          "type": "windowState",
          "maximized": maximized,
          "pinned": w.pinned.load(Ordering::SeqCst),
        });
        if w.in_recovery() && !w.ready() {
          w.post_now(msg);
        } else {
          w.post(msg);
        }
      }
    }
  }
}

/// Main windows superseded by a healthy replacement window never re-enter restore state even if the replacement
/// window is closed first; active recovery windows are also excluded while any healthy main window is open.
fn should_persist_window(is_side: bool, in_recovery: bool, superseded: bool, has_healthy_main: bool) -> bool {
  !is_side && !superseded && (!has_healthy_main || !in_recovery)
}

#[cfg(test)]
mod tests {
  use super::should_persist_window;

  #[test]
  fn superseded_recovery_window_stays_excluded_after_healthy_replacement_closes() {
    use acpira_desktop::window_state::{WindowEntry, WindowsState};

    // Only crashed window open before any replacement succeeded: kept so bounds are not lost on a transient crash.
    assert!(should_persist_window(false, true, false, false));
    // Replacement window is open and ready: crashed window excluded even before superseding.
    assert!(!should_persist_window(false, true, false, true));
    // Replacement window closed first, leaving only the superseded crashed window: still excluded!
    assert!(!should_persist_window(false, true, true, false));
    // Old window reloads and receives engine `init` (`ready = true, in_recovery = false`), then crashes again in React:
    // because `superseded` is one-way for the window's lifetime, both states stay excluded from restore!
    assert!(!should_persist_window(false, false, true, true));
    assert!(!should_persist_window(false, false, true, false));
    assert!(!should_persist_window(false, true, true, false));
    // Verify the persisted WindowsState restores the closed healthy empty window instead of the bad session.
    let saved = WindowsState {
      windows: vec![],
      last: Some(WindowEntry { bounds: None, maximized: false, session: None, empty: true }),
    };
    let restored = if saved.windows.is_empty() { vec![saved.last.clone().unwrap_or_default()] } else { saved.windows.clone() };
    assert_eq!(restored.len(), 1);
    assert!(restored[0].empty);
    assert_eq!(restored[0].session, None);
    // Healthy replacement window is always persisted; side windows never are.
    assert!(should_persist_window(false, false, false, true));
    assert!(!should_persist_window(true, false, false, true));
  }
}
