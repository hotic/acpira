//! The running apps, and what the driver needs to know about one before acting (hidden, frontmost, Chromium-based).

use crate::apps::App;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use std::ffi::{CStr, c_char, c_void};

/// # Safety
/// `object` is null or an NSString.
unsafe fn string(object: *mut AnyObject) -> String {
  if object.is_null() {
    return String::new();
  }
  // SAFETY: `object` is an NSString; UTF8String is valid until the pool drains, and is copied at once.
  unsafe {
    let bytes: *const c_char = msg_send![object, UTF8String];
    if bytes.is_null() { String::new() } else { CStr::from_ptr(bytes).to_string_lossy().into_owned() }
  }
}

/// Every app with a user interface (regular or accessory activation policy), front to back as the workspace lists them.
pub fn running() -> Vec<App> {
  let mut apps = Vec::new();
  // SAFETY: AppKit calls with their declared signatures; NSWorkspace is safe to query from any thread.
  unsafe {
    let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
    let list: *mut AnyObject = msg_send![workspace, runningApplications];
    let count: usize = msg_send![list, count];
    for index in 0..count {
      let app: *mut AnyObject = msg_send![list, objectAtIndex: index];
      // 0 regular, 1 accessory, 2 prohibited (no interface at all).
      let policy: isize = msg_send![app, activationPolicy];
      if policy == 2 {
        continue;
      }
      let url: *mut AnyObject = msg_send![app, bundleURL];
      let path: *mut AnyObject = if url.is_null() { std::ptr::null_mut() } else { msg_send![url, path] };
      apps.push(App {
        pid: msg_send![app, processIdentifier],
        name: string(msg_send![app, localizedName]),
        bundle: string(msg_send![app, bundleIdentifier]),
        hidden: msg_send![app, isHidden],
        frontmost: msg_send![app, isActive],
        regular: policy == 0,
        path: string(path),
      });
    }
  }
  apps
}

/// Asks the system to put the app in front again, with the windows it had in front before.
pub fn activate(pid: i32) {
  // SAFETY: AppKit calls with their declared signatures; a running application may be used from any thread.
  unsafe {
    let app: *mut AnyObject = msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid];
    if !app.is_null() {
      let _: bool = msg_send![app, activateWithOptions: 0usize];
    }
  }
}

/// Chromium and Electron apps insert typed text only into the window AppKit considers key, and publish their web
/// content to accessibility only when asked.
pub fn is_chromium(app: &App) -> bool {
  if is_chromium_browser(app) {
    return true;
  }
  let frameworks = std::path::Path::new(&app.path).join("Contents/Frameworks");
  frameworks.join("Electron Framework.framework").exists() || frameworks.join("Chromium Embedded Framework.framework").exists()
}

pub fn is_chromium_browser(app: &App) -> bool {
  const KNOWN: &[&str] = &["com.google.chrome", "org.chromium.", "com.microsoft.edgemac", "com.brave.browser", "company.thebrowser.browser", "com.vivaldi.", "com.operasoftware."];
  let bundle = app.bundle.to_lowercase();
  KNOWN.iter().any(|known| bundle.starts_with(known))
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
  fn CGSessionCopyCurrentDictionary() -> *const c_void;
  fn CGEventSourceCounterForEventType(state: i32, kind: u32) -> u32;
  fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut AnyObject;
  fn CGRectMakeWithDictionaryRepresentation(dict: *mut AnyObject, rect: *mut super::overlay::Rect) -> bool;
  static kCGWindowBounds: *mut AnyObject;
  static kCGWindowIsOnscreen: *mut AnyObject;
  static kCGWindowSharingState: *mut AnyObject;
  fn CGWindowListCreate(option: u32, relative_to: u32) -> *const c_void;
}

/// HID event counts only, never keys or positions. Input during a step may be the user intentionally switching apps.
pub fn input_stamp() -> [u32; 6] {
  // SAFETY: query kCGEventSourceStateHIDSystemState for left/right/other mouse down, key down, flags and scroll.
  [1, 3, 25, 10, 12, 22].map(|kind| unsafe { CGEventSourceCounterForEventType(1, kind) })
}

/// Read just this window's description while the owning array is alive.
fn window_info<T>(window: u32, read: impl FnOnce(&AnyObject) -> Option<T>) -> Option<T> {
  /// `kCGWindowListOptionIncludingWindow`.
  const INCLUDING_WINDOW: u32 = 1 << 3;
  // SAFETY: the copy call returns a +1 array of dictionaries or null; lookups borrow from it.
  unsafe {
    let list = Retained::from_raw(CGWindowListCopyWindowInfo(INCLUDING_WINDOW, window))?;
    let entry: *mut AnyObject = msg_send![&*list, firstObject];
    read(entry.as_ref()?)
  }
}

/// Only an explicit `kCGWindowSharingNone` counts. A missing key or a closed window tells us nothing.
pub fn sharing_disabled(window: u32) -> bool {
  // SAFETY: the sharing state is a signed 32-bit CFNumber in the window dictionary.
  window_info(window, |entry| unsafe {
    let value: *mut AnyObject = msg_send![entry, objectForKey: kCGWindowSharingState];
    let state: i32 = msg_send![value.as_ref()?, intValue];
    Some(state)
  }) == Some(0)
}

/// Live WindowServer bounds, including a covered window but excluding hidden, minimized and off-Space windows.
/// Accessibility move notifications can arrive only after the user lets go of the title bar.
pub fn visible_bounds(window: u32) -> Option<super::overlay::Rect> {
  // SAFETY: the window dictionary owns the visibility flag and bounds dictionary.
  window_info(window, |entry| unsafe {
    let value: *mut AnyObject = msg_send![entry, objectForKey: kCGWindowIsOnscreen];
    let visible: bool = !value.is_null() && msg_send![value, boolValue];
    if !visible {
      return None;
    }
    let dict: *mut AnyObject = msg_send![entry, objectForKey: kCGWindowBounds];
    let mut rect = super::overlay::Rect::default();
    (!dict.is_null() && CGRectMakeWithDictionaryRepresentation(dict, &mut rect) && rect.size.w > 0.0 && rect.size.h > 0.0).then_some(rect)
  })
}

/// `orderWindow:relativeTo:` places a window once; raising the target later can cover its own frame. Ask for ids
/// (no window descriptions); front to back, the last id above the target should be the overlay's.
pub fn directly_above(window: u32, overlay: u32) -> bool {
  use core_foundation_sys::{
    array::{CFArrayGetCount, CFArrayGetValueAtIndex},
    base::CFRelease,
  };
  // SAFETY: the list owns a series of raw CGWindowIDs (not CFNumbers), valid until it is released.
  unsafe {
    let list: core_foundation_sys::array::CFArrayRef = CGWindowListCreate(1 << 1, window).cast();
    if list.is_null() {
      return false;
    }
    let count = CFArrayGetCount(list);
    let adjacent = count > 0 && CFArrayGetValueAtIndex(list, count - 1) as usize == overlay as usize;
    CFRelease(list.cast());
    adjacent
  }
}

/// Whether the login session is locked. A locked session hides every window from accessibility: an app then lists
/// itself as its only window.
pub fn screen_locked() -> bool {
  // SAFETY: the copy call returns a +1 dictionary or null; the lookup borrows from it.
  unsafe {
    let session = CGSessionCopyCurrentDictionary();
    if session.is_null() {
      return false;
    }
    let dictionary: *mut AnyObject = session.cast_mut().cast();
    let key: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"CGSSessionScreenIsLocked".as_ptr()];
    let value: *mut AnyObject = msg_send![dictionary, objectForKey: key];
    let locked = if value.is_null() { false } else { msg_send![value, boolValue] };
    let _: () = msg_send![dictionary, release];
    locked
  }
}
