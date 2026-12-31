//! The microphone permission. macOS asks in the name of the app responsible for this process (the desktop app, VS Code,
//! the IDE), and without it a microphone opens but stays silent, so it is settled first

/// Whether this process may record; the first time it waits for the user's answer
#[cfg(target_os = "macos")]
pub fn microphone() -> bool {
  use block2::RcBlock;
  use objc2::msg_send;
  use objc2::runtime::{AnyClass, AnyObject, Bool};

  #[link(name = "AVFoundation", kind = "framework")]
  unsafe extern "C" {
    static AVMediaTypeAudio: Option<&'static AnyObject>;
  }

  let Some(device) = AnyClass::get(c"AVCaptureDevice") else { return true };
  // SAFETY: a constant string of the framework linked above, set before any code of this program runs
  let Some(audio) = (unsafe { AVMediaTypeAudio }) else { return true };
  // SAFETY: a class method taking an NSString and returning an NSInteger
  let status: isize = unsafe { msg_send![device, authorizationStatusForMediaType: audio] };
  match status {
    3 => true,
    0 => {
      let (tx, rx) = std::sync::mpsc::channel();
      let answered = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
      });
      // SAFETY: the block takes the BOOL the method hands it and is copied by the system until it has answered
      let _: () = unsafe { msg_send![device, requestAccessForMediaType: audio, completionHandler: &*answered] };
      rx.recv().unwrap_or(false)
    }
    _ => false,
  }
}

#[cfg(not(target_os = "macos"))]
pub fn microphone() -> bool {
  true
}
