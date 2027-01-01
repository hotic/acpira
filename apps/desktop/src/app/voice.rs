//! Voice input: a page's `voice` messages go to the app's listening process (acpira_desktop::voice), or on macOS to the
//! system's recognizer where they name it. docs/dev/voice.md

use std::sync::Arc;

use acpira_desktop::client::ShellView;
use acpira_desktop::locator::{LocateOpts, sidecar_commands};
use acpira_desktop::voice::VoiceWorker;
use serde_json::value::RawValue;

use super::{App, app, log};
use crate::chat_window::ChatWindow;

impl App {
  pub fn on_voice(&self, w: &Arc<ChatWindow>, message: &RawValue) {
    #[cfg(target_os = "macos")]
    {
      let me = Arc::downgrade(w);
      let post = move |m| {
        if let Some(w) = me.upgrade() {
          w.post_now(m);
        }
      };
      if crate::mac::speech::on_message(w.view_id(), &serde_json::from_str(message.get()).unwrap_or_default(), post) {
        return;
      }
    }
    self.voice_worker().send(w.view_id(), message);
  }

  /// The page of this view closed or reloads: nobody hears the rest
  pub fn voice_page_gone(&self, view: &str) {
    #[cfg(target_os = "macos")]
    crate::mac::speech::page_gone(view);
    if let Some(worker) = self.voice.get() {
      worker.page_gone(view);
    }
  }

  fn voice_worker(&self) -> &Arc<VoiceWorker> {
    self.voice.get_or_init(|| {
      VoiceWorker::new(
        || {
          let over = std::env::var("ACPIRA_SIDECAR_BIN").ok();
          sidecar_commands(&LocateOpts { candidates: &app().paths.engines, override_bin: over.as_deref() }).into_iter().next().map(|c| c.command)
        },
        vec!["--home".into(), self.paths.data_home.to_string_lossy().into_owned()],
        |view, msg| {
          for w in app().windows() {
            if view.is_none_or(|v| v == w.view_id()) {
              w.post_raw(msg.get().to_owned());
            }
          }
        },
        log,
      )
    })
  }
}
