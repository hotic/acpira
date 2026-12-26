//! Session links and notifications: `acpira://` links from the launch, a second launch or the system, the Dock
//! icon, and toasts that become system notifications with no window open

use std::path::PathBuf;
use std::sync::Arc;

use acpira_desktop::wire::Initial;
use acpira_shared::sidecar::ToastOpen;
use serde_json::json;

use super::{App, app, log, log_arc};

/// Clicking a system notification brings its session up
pub fn session_clicked(id: String) {
  let h = app().handle.clone();
  let _ = h.run_on_main_thread(move || app().show_session(&id));
}

impl App {
  /// Only reading the corresponding session clears its icon mark; activating another window leaves the others alone.
  pub fn acknowledge_attention(&self, w: &crate::chat_window::ChatWindow) {
    let Some(id) = w.session_id() else { return };
    if !w.watching(&id) {
      // On screen but not looked at: the engine counts it seen from now on, so the list can no longer clear it
      if let Some(here) = self.attention.lock().get_mut(&id) {
        *here = true;
      }
      return;
    }
    if self.attention.lock().remove(&id).is_some() {
      self.update_attention();
    }
  }

  /// Longer than the engine's settle delay before it announces a finished turn
  const LEFT_RECENTLY: std::time::Duration = std::time::Duration::from_secs(10);

  pub(crate) fn left_session(&self, id: String) {
    let mut left = self.left.lock();
    left.retain(|_, at| at.elapsed() < Self::LEFT_RECENTLY);
    left.insert(id, std::time::Instant::now());
  }

  /// Whether a window of this app shows the session now or did a moment ago, i.e. was an engine viewer at its last edge
  pub(crate) fn shown_here(&self, id: &str) -> bool {
    self.windows().iter().any(|w| w.session_id().as_deref() == Some(id))
      || self.left.lock().get(id).is_some_and(|at| at.elapsed() < Self::LEFT_RECENTLY)
  }

  pub(crate) fn update_attention(&self) {
    // Only macOS has a Dock badge; background (bench) runs leave the Dock alone
    #[cfg(target_os = "macos")]
    if !self.background {
      crate::mac::set_dock_badge(self.attention.lock().len());
    }
  }

  /// A notification or a session link: the window already showing it, else the focused one switches, else a new one
  pub fn show_session(self: &Arc<Self>, id: &str) {
    self.show_session_at(id, &acpira_shared::session_links::SessionLocator::default());
  }

  /// Bring a session up, optionally scrolling to and highlighting a linked turn / excerpt
  pub fn show_session_at(self: &Arc<Self>, id: &str, locator: &acpira_shared::session_links::SessionLocator) {
    let show_msg = || {
      let mut obj = serde_json::Map::new();
      obj.insert("type".into(), json!("showSession"));
      obj.insert("id".into(), json!(id));
      let norm = locator.normalized();
      if let Some(turn) = norm.turn {
        obj.insert("turn".into(), json!(turn));
      }
      if let Some(to) = norm.to {
        obj.insert("to".into(), json!(to));
      }
      if let Some(text) = norm.text {
        obj.insert("text".into(), json!(text));
      }
      if let Some(end) = norm.end {
        obj.insert("end".into(), json!(end));
      }
      serde_json::Value::Object(obj)
    };
    if let Some(on) = self.windows().into_iter().find(|w| w.session_id().as_deref() == Some(id)) {
      on.reveal();
      if !locator.is_empty() {
        on.post(show_msg());
      }
      return;
    }
    if let Some(w) = self.focused_window() {
      w.reveal();
      w.post(show_msg());
      return;
    }
    if let Some(w) = self.open(Some(Initial::Session(id.to_owned())), self.place_of_last())
      && !locator.is_empty()
    {
      w.post(show_msg());
    }
  }

  /// Session links (acpira://session/<id>[?turn=…]), from the launch arguments, a second launch or the system. A link
  /// names a session this machine's store has (or a window shows), else the page says the link came from elsewhere
  pub fn take_link(self: &Arc<Self>, url: &str) {
    {
      let mut pending = self.pending_links.lock();
      if let Some(p) = pending.as_mut() {
        p.push(url.to_owned());
        return;
      }
    }
    let Some(parsed) = acpira_shared::session_links::parse_session_link(url) else {
      // Any other acpira:// link (a plain notification's click on Windows, `acpira://open`) brings the app forward
      log(&format!("link without a session: {url}"));
      self.second_instance(vec![]);
      return;
    };
    let id = &parsed.id;
    let sessions = self.client().sessions_dir().map(PathBuf::from).unwrap_or_else(|| self.paths.data_home.join("sessions"));
    // A store with sessions.db may keep a session in the database alone, with no record file to look for: the engine
    // answers for it when the session is shown, with the same not-here toast for a session it does not list
    let known = self.windows().iter().any(|w| w.session_id().as_deref() == Some(id.as_str()))
      || sessions.join(format!("{id}.json")).exists()
      || sessions.join("sessions.db").exists();
    if known {
      self.show_session_at(id, &parsed.locator);
      return;
    }
    let Some(w) = self.focused_window().or_else(|| self.open(Some(Initial::MostRecent), self.place_of_last())) else { return };
    w.reveal();
    w.post(json!({ "type": "toast", "level": "error", "text": self.t("sessionLink.notHere", &[]) }));
  }

  /// Another launch's arguments: its links, else the app comes forward (a new window when none is open)
  pub fn second_instance(self: &Arc<Self>, args: Vec<String>) {
    let links = acpira_desktop::single_instance::links_in(&args);
    if !links.is_empty() {
      for l in links {
        self.take_link(&l);
      }
      return;
    }
    match self.focused_window() {
      Some(w) => w.reveal(),
      None => {
        self.open(Some(Initial::MostRecent), self.place_of_last());
      }
    }
  }

  /// The Dock icon clicked with no window open
  #[cfg(target_os = "macos")]
  pub fn reopen(self: &Arc<Self>) {
    if self.windows().is_empty() {
      self.open(Some(Initial::MostRecent), self.place_of_last());
    }
  }

  /// A toast lands in the page used last; with no window open it becomes a system notification
  pub fn toast(&self, level: &str, text: &str, open: Option<ToastOpen>) {
    log(&format!("toast {level}: {text}"));
    if let Some(w) = self.focused_window() {
      let mut m = json!({ "type": "toast", "level": level, "text": text });
      if let Some(o) = open {
        m["open"] = json!(o);
      }
      w.post(m);
      return;
    }
    self.system_notification("Acpira", text, None);
  }

  pub(crate) fn system_notification(&self, title: &str, body: &str, session: Option<&str>) {
    // A background run (smoke) shows nothing on the screen: no banner, and no permission prompt for the first one
    if self.background {
      log(&format!("notification (background run, not shown): {title}: {body}"));
      return;
    }
    let notifier = self.notifier.get_or_init(|| crate::os::Notifier::new(crate::app::session_clicked, log_arc()));
    if let Some(n) = notifier {
      n.show(title, body, session);
    }
  }
}
