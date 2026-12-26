//! Menu and page actions: the page-drawn menu, the log, safe mode, page commands, menu and theme refreshes, and
//! quitting

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use acpira_desktop::locator::{LocateOpts, sidecar_commands};
use acpira_desktop::platform::system;
use acpira_desktop::wire::Initial;
use serde_json::{Value, json};

use super::{App, app, log};
use crate::chat_window::ChatWindow;

const RELEASES_URL: &str = "https://github.com/hotic/acpira/releases";

impl App {
  /// The menu the pages draw changed (menu.rs install, Windows)
  pub fn set_page_menu(&self, menus: Value) {
    *self.page_menu.lock() = Some(menus.clone());
    self.broadcast(json!({ "type": "desktopMenu", "menus": menus }));
  }

  /// The page menu's top-level titles (the smoke's menuBar outside macOS)
  #[cfg(feature = "smoke")]
  pub fn page_menu_titles(&self) -> Option<Vec<String>> {
    let menus = self.page_menu.lock().clone()?;
    Some(menus.as_array()?.iter().filter_map(|m| m["label"].as_str().map(str::to_owned)).collect())
  }

  pub fn show_log(&self) {
    let _ = system::open_path(&self.log_file.to_string_lossy());
  }

  fn recovery_snapshot(&self, w: &ChatWindow) -> Value {
    let can_safe_mode = !self.first_run.load(Ordering::SeqCst);
    let safe_mode = can_safe_mode && acpira_desktop::safe_mode::is_on(&self.paths.data_home);
    let update = self.updater().map(|u| u.state());
    json!({
      "update": update,
      "safeMode": safe_mode,
      "canSafeMode": can_safe_mode,
      "canSkipSession": !w.is_side,
      "maximized": w.window.is_maximized().unwrap_or(false),
      "releasesUrl": RELEASES_URL,
    })
  }

  /// Handles RootBoundary crash-recovery requests directly through `post_now`, without relying on engine `init`.
  pub fn on_recovery(self: &Arc<Self>, w: &Arc<ChatWindow>, action: &str, url: Option<String>, request_id: Option<String>) {
    match action {
      "init" => {
        w.set_recovery(true);
        w.post_now(json!({ "type": "recoveryState", "state": self.recovery_snapshot(w) }));
      }
      "showLog" => self.show_log(),
      "openReleases" => {
        let allowed_updater = self.updater().map(|u| u.state().release_url);
        let target = url
          .filter(|u| u.starts_with("https://github.com/hotic/acpira/") || allowed_updater.as_deref() == Some(u.as_str()))
          .unwrap_or_else(|| RELEASES_URL.to_owned());
        let _ = system::open_external(&target);
      }
      "enableSafeMode" => {
        let a = self.clone();
        let win = w.clone();
        let load_gen = w.load_gen();
        if a.first_run.load(Ordering::SeqCst) {
          let mut state = a.recovery_snapshot(&win);
          state["action"] = json!("enableSafeMode");
          if let Some(id) = request_id {
            state["requestId"] = json!(id);
          }
          state["ok"] = json!(false);
          state["error"] = json!("First-run setup is not complete yet.");
          win.post_now(json!({ "type": "recoveryState", "state": state }));
          return;
        }
        std::thread::spawn(move || {
          let home = a.paths.data_home.clone();
          let over = std::env::var("ACPIRA_SIDECAR_BIN").ok();
          let binary = sidecar_commands(&LocateOpts { candidates: &a.paths.engines, override_bin: over.as_deref() })
            .into_iter()
            .next()
            .map(|c| c.command);
          let outcome = match binary {
            Some(binary) => acpira_desktop::safe_mode::set(&binary, &home, true),
            None => Err("Engine binary not found.".into()),
          };
          if win.load_gen() != load_gen {
            return;
          }
          let mut state = a.recovery_snapshot(&win);
          state["action"] = json!("enableSafeMode");
          if let Some(id) = request_id {
            state["requestId"] = json!(id);
          }
          match outcome {
            Ok(()) => {
              log("safe mode on (recovery)");
              a.client().retry();
              state["safeMode"] = json!(true);
              state["ok"] = json!(true);
            }
            Err(e) => {
              log(&format!("safe mode (recovery) failed: {e}"));
              state["ok"] = json!(false);
              state["error"] = json!(e);
            }
          }
          win.post_now(json!({ "type": "recoveryState", "state": state }));
        });
      }
      "openEmpty" => {
        if w.is_side {
          return;
        }
        let label = w.label.clone();
        let win = w.clone();
        let load_gen = w.load_gen();
        let window = w.window.clone();
        // Queue off the webview callback thread so WebView2 never re-enters COM while building a window.
        std::thread::spawn(move || {
          let _ = window.run_on_main_thread(move || {
            let a = app();
            let ok = a.open_empty_recovery(&label);
            if win.load_gen() != load_gen {
              return;
            }
            let mut state = a.recovery_snapshot(&win);
            state["action"] = json!("openEmpty");
            if let Some(id) = request_id {
              state["requestId"] = json!(id);
            }
            state["ok"] = json!(ok);
            win.post_now(json!({ "type": "recoveryState", "state": state }));
          });
        });
      }
      _ => {}
    }
  }

  /// Help › Safe Mode: switched with the engine binary (so it works while the engine is stuck), told in a toast; on the
  /// way in an engine that had failed is started again
  pub fn toggle_safe_mode(self: &Arc<Self>) {
    let a = self.clone();
    // Safe mode is a file in the data folder, which a first run has not been allowed to create yet
    if a.first_run.load(Ordering::SeqCst) {
      return;
    }
    std::thread::spawn(move || {
      let home = a.paths.data_home.clone();
      let on = !acpira_desktop::safe_mode::is_on(&home);
      let over = std::env::var("ACPIRA_SIDECAR_BIN").ok();
      let binary = sidecar_commands(&LocateOpts { candidates: &a.paths.engines, override_bin: over.as_deref() }).into_iter().next().map(|c| c.command);
      let Some(binary) = binary else { return };
      match acpira_desktop::safe_mode::set(&binary, &home, on) {
        Ok(()) => {
          log(&format!("safe mode {}", if on { "on" } else { "off" }));
          a.toast("info", &a.t(if on { "host.safeModeOn" } else { "host.safeModeOff" }, &[]), None);
          // A no-op while the engine runs
          if on {
            a.client().retry();
          }
        }
        Err(e) => a.toast("error", &a.t("host.safeModeFailed", &[("error", &e)]), None),
      }
    });
  }

  /// The menu bar's page commands go to the chat used last (a new window when none is open)
  pub fn command(self: &Arc<Self>, c: &str) {
    let Some(w) = self.focused_window().or_else(|| self.open(Some(Initial::MostRecent), self.place_of_last())) else { return };
    w.reveal();
    w.post(json!({ "type": "shellCommand", "command": c }));
  }

  pub fn refresh_menu(&self) {
    let h = self.handle.clone();
    let _ = h.run_on_main_thread(|| crate::menu::install(&app().handle));
  }

  pub fn theme_changed(&self) {
    let dark = self.dark();
    for w in self.windows() {
      w.set_theme(dark);
    }
    for b in self.browsers.lock().iter() {
      b.set_theme(dark);
    }
  }

  /// Quitting saves where every window was, then only disconnects: the engine keeps running turns and ends on its own
  /// once idle
  pub fn before_quit(&self) {
    if self.quitting.load(Ordering::SeqCst) {
      return;
    }
    self.save_windows();
    self.quitting.store(true, Ordering::SeqCst);
    let client = self.client().clone();
    let _ = tauri::async_runtime::block_on(async move { tokio::time::timeout(Duration::from_secs(2), client.dispose()).await });
    // A staged update goes in as the app quits (it starts the next time the app does); a download stops and resumes then
    if let Some(u) = self.updater() {
      u.stop();
      if u.staged().is_some()
        && let Err(e) = u.apply()
      {
        log(&format!("update: not installed at quit: {e}"));
      }
    }
  }
}
