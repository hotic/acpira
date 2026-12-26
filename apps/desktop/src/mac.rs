//! macOS pieces Tauri does not cover: WebKit's frame-rate switch, rendering while covered (smoke and bench runs), the
//! title bar's double-click setting, mouse-wheel notches eased like Chromium's, the pasteboard, responder-chain edit actions and native notifications. Private
//! WebKit API is looked up before every call and left at the default (with a log line) where it is missing

use std::ffi::{CStr, c_char};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ProtocolObject, Sel};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
  UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
  UNNotificationResponse, UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use crate::os::{Log, TitleDoubleClick, session_of_request};

/// WebKit keeps a page's rendering updates near 60 fps by default (on a 160 Hz display that lands at 80). The switch is
/// the private feature PreferPageRenderingUpdatesNear60FPSEnabled; WKPreferences is shared with the live page, so turning
/// it off applies to what loads next: call it before the real page loads. Private API: fine for a directly distributed
/// app, not for the App Store; checked again on every macOS release (docs/dev/desktop.md)
pub fn unlock_frame_rate(window: &tauri::WebviewWindow, log: Log) {
  set_webkit_feature(window, "frame rate", c"PreferPageRenderingUpdatesNear60FPSEnabled", false, log);
}

/// Overflow scrolling on the page's main thread from the next load on: WebKit's AsyncOverflowScrollingEnabled off, so the
/// page has no overflow nodes in the UI-side scrolling tree. The fallback for a window whose WebContent process WebKit
/// keeps killing over that tree (app/windows.rs page_process_ended)
pub fn sync_overflow_scrolling(window: &tauri::WebviewWindow, log: Log) {
  set_webkit_feature(window, "overflow scrolling", c"AsyncOverflowScrollingEnabled", false, log);
}

/// One private WKPreferences feature of the window's webview by key; WKPreferences is shared with the live page, so the
/// change applies to what loads next. Missing API or key: left at WebKit's default, with a log line naming `what`
fn set_webkit_feature(window: &tauri::WebviewWindow, what: &'static str, feature: &'static CStr, enabled: bool, log: Log) {
  // SAFETY: `wv.inner()` is the live WKWebView; each private selector is checked with respondsToSelector: before it is
  // sent, messages to nil return nil / 0, and the C string is null-checked before it is read
  let _ = window.with_webview(move |wv| unsafe {
    let wk = wv.inner() as *mut AnyObject;
    let config: *mut AnyObject = msg_send![wk, configuration];
    let prefs: *mut AnyObject = msg_send![config, preferences];
    let Some(cls) = AnyClass::get(c"WKPreferences") else {
      log(&format!("{what}: no WKPreferences, left at WebKit's default"));
      return;
    };
    let has_features: Bool = msg_send![cls, respondsToSelector: Sel::register(c"_features")];
    let has_set: Bool = msg_send![prefs, respondsToSelector: Sel::register(c"_setEnabled:forFeature:")];
    if !has_features.as_bool() || !has_set.as_bool() {
      log(&format!("{what}: WKPreferences _features / _setEnabled:forFeature: missing, left at WebKit's default"));
      return;
    }
    let features: *mut AnyObject = msg_send![cls, _features];
    let count: usize = msg_send![features, count];
    for i in 0..count {
      let f: *mut AnyObject = msg_send![features, objectAtIndex: i];
      let key: *mut AnyObject = msg_send![f, key];
      let utf8: *const c_char = msg_send![key, UTF8String];
      if !utf8.is_null() && CStr::from_ptr(utf8) == feature {
        let _: () = msg_send![prefs, _setEnabled: Bool::new(enabled), forFeature: f];
        return;
      }
    }
    log(&format!("{what}: {} is not among WebKit's features, left at the default", feature.to_string_lossy()));
  });
}

/// Smoke and bench runs: the window keeps rendering while other windows cover it and App Nap leaves the app's timers
/// alone, so a run in the background never needs the window in front of whoever uses the Mac
pub fn keep_rendering_in_background(window: &tauri::WebviewWindow, log: Log) {
  // SAFETY: `wv.inner()` is the live WKWebView and the private selector is sent only when it responds to it
  let _ = window.with_webview(move |wv| unsafe {
    let wk = wv.inner() as *mut AnyObject;
    let sel = Sel::register(c"_setWindowOcclusionDetectionEnabled:");
    let responds: Bool = msg_send![wk, respondsToSelector: sel];
    if responds.as_bool() {
      let _: () = msg_send![wk, _setWindowOcclusionDetectionEnabled: Bool::NO];
    } else {
      log("_setWindowOcclusionDetectionEnabled: missing, a covered window stops rendering");
    }
  });
  static ACTIVITY: std::sync::Once = std::sync::Once::new();
  // SAFETY: documented NSProcessInfo messages on the class looked up just before; retaining the token keeps it alive
  ACTIVITY.call_once(|| unsafe {
    let Some(info) = AnyClass::get(c"NSProcessInfo") else { return };
    let process: *mut AnyObject = msg_send![info, processInfo];
    let reason = NSString::from_str("background smoke run");
    // NSActivityUserInitiated | NSActivityLatencyCritical; the token is kept for the life of the process
    let token: *mut AnyObject = msg_send![process, beginActivityWithOptions: 0x00FF_FFFFu64 | 0xFF_0000_0000u64, reason: &*reason];
    let _: *mut AnyObject = msg_send![token, retain];
  });
}

/// What a double click on a title bar does, as System Settings › Desktop & Dock says: zoom (the default), minimize or
/// nothing
pub fn title_double_click() -> TitleDoubleClick {
  // SAFETY: documented NSUserDefaults / NSString messages; nil objects and a null C string are checked before use
  unsafe {
    let Some(cls) = AnyClass::get(c"NSUserDefaults") else { return TitleDoubleClick::Zoom };
    let defaults: *mut AnyObject = msg_send![cls, standardUserDefaults];
    let key = NSString::from_str("AppleActionOnDoubleClick");
    let value: *mut AnyObject = msg_send![defaults, stringForKey: &*key];
    if value.is_null() {
      return TitleDoubleClick::Zoom;
    }
    let utf8: *const c_char = msg_send![value, UTF8String];
    if utf8.is_null() {
      return TitleDoubleClick::Zoom;
    }
    match CStr::from_ptr(utf8).to_bytes() {
      b"Minimize" => TitleDoubleClick::Minimize,
      b"None" => TitleDoubleClick::Nothing,
      _ => TitleDoubleClick::Zoom,
    }
  }
}

/// The user's first preferred language as a BCP 47 tag ("zh-Hans-CN"), what the page and the engine resolve the UI
/// language from (resolve_locale)
pub fn preferred_language() -> Option<String> {
  // SAFETY: documented NSLocale / NSArray / NSString messages (nil answers 0); the index is below the count and the C
  // string is null-checked before it is read
  unsafe {
    let cls = AnyClass::get(c"NSLocale")?;
    let langs: *mut AnyObject = msg_send![cls, preferredLanguages];
    let count: usize = msg_send![langs, count];
    if count == 0 {
      return None;
    }
    let first: *mut AnyObject = msg_send![langs, objectAtIndex: 0usize];
    let utf8: *const c_char = msg_send![first, UTF8String];
    (!utf8.is_null()).then(|| CStr::from_ptr(utf8).to_string_lossy().into_owned())
  }
}

/// Whether the system appearance is dark (NSApp's effective appearance)
pub fn dark_mode() -> bool {
  // SAFETY: documented NSApplication / NSAppearance messages; nil objects and a null C string are checked before use
  unsafe {
    let Some(cls) = AnyClass::get(c"NSApplication") else { return false };
    let app: *mut AnyObject = msg_send![cls, sharedApplication];
    let appearance: *mut AnyObject = msg_send![app, effectiveAppearance];
    if appearance.is_null() {
      return false;
    }
    let name: *mut AnyObject = msg_send![appearance, name];
    if name.is_null() {
      return false;
    }
    let utf8: *const c_char = msg_send![name, UTF8String];
    !utf8.is_null() && CStr::from_ptr(utf8).to_string_lossy().contains("Dark")
  }
}

/// A mouse wheel's notch eased over a short stretch, as Chromium does, instead of WebKit's one-frame jump (WebKit moves a
/// classic, non-precise notch of 3 lines, 120 px, in a single frame whatever its ScrollAnimatorEnabled says; measured
/// 2026-10-26, docs/dev/desktop.md). A local monitor takes every notch, adds its distance (lines × WebKit's 40 px) to a
/// target and hands it to the window as precise pixel scrolls without a phase (copies of the notch's own event, so the
/// window and the point stay its), one per timer tick along an ease-out, so
/// WebKit scrolls them on its scrolling thread like a trackpad's and the page sees ordinary wheel events. Without a
/// phase there is no rubber band at the ends. Trackpads, Magic Mouse and smoothing tools that simulate a trackpad send
/// precise or phased events already and pass untouched, as does a notch with ⌘, ⌃ or ⌥ held (zoom and the like).
/// ACPIRA_WHEEL_SMOOTH=0 turns it off. Main thread
pub fn smooth_wheel(log: Log) {
  if std::env::var("ACPIRA_WHEEL_SMOOTH").is_ok_and(|v| v == "0") {
    log("wheel: smoothing off (ACPIRA_WHEEL_SMOOTH=0)");
    return;
  }
  let handler = block2::RcBlock::new(|event: *mut AnyObject| -> *mut AnyObject {
    // SAFETY: AppKit hands the monitor a live NSEvent on the main thread; returning nil drops it
    if unsafe { wheel::take(event) } { std::ptr::null_mut() } else { event }
  });
  let Some(cls) = AnyClass::get(c"NSEvent") else { return };
  // NSEventMaskScrollWheel
  let mask: u64 = 1 << 22;
  // SAFETY: a class method taking a mask and a block; the monitor it returns is retained for the life of the app
  unsafe {
    let monitor: *mut AnyObject = msg_send![cls, addLocalMonitorForEventsMatchingMask: mask, handler: &*handler];
    if monitor.is_null() {
      log("wheel: no event monitor, notches stay WebKit's");
      return;
    }
    let _: *mut AnyObject = msg_send![monitor, retain];
  }
}

/// A classic wheel notch (`lines`, positive scrolls up) at a point of the window's content (top-left origin), put into
/// the app's own event queue so it takes the path a mouse's notch takes, the monitor included (smoke and bench runs: a
/// notch posted to the process is routed by the window server to whatever window is in front at that point). Main thread
#[cfg(feature = "smoke")]
pub fn post_wheel_notch(window: &tauri::WebviewWindow, x: f64, y: f64, lines: i32) -> bool {
  let Ok(ns) = window.ns_window() else { return false };
  wheel::post_notch(ns as *mut AnyObject, x, y, lines)
}

mod wheel {
  use std::cell::RefCell;
  use std::ffi::c_void;
  use std::time::{Duration, Instant};

  use objc2::encode::{Encoding, RefEncode};
  use objc2::msg_send;
  use objc2::rc::Retained;
  use objc2::runtime::{AnyClass, AnyObject, Bool};

  /// How long one notch takes to land (Chromium's own ease was ~200 ms, 13 frames at 60 Hz)
  const DURATION: f64 = 0.2;
  /// WebKit's Scrollbar::pixelsPerLineStep: what one line of a non-precise wheel delta scrolls
  const LINE_PX: f64 = 40.0;
  /// Fallback refresh rate and CLOCK_UPTIME_RAW (matches CGEvent timestamps without dummy allocations)
  const FALLBACK_HZ: f64 = 60.0;
  const CLOCK_UPTIME_RAW: i32 = 8;
  // NSEventModifierFlagControl | Option | Command
  const MODIFIERS: u64 = (1 << 18) | (1 << 19) | (1 << 20);
  // kCGScrollWheelEventDeltaAxis1/2, …FixedPtDeltaAxis1/2, …PointDeltaAxis1/2, …IsContinuous
  const DELTA: [u32; 2] = [11, 12];
  const FIXED: [u32; 2] = [93, 94];
  const POINT: [u32; 2] = [96, 97];
  const CONTINUOUS: u32 = 88;

  #[repr(C)]
  pub struct CGEvent { _private: [u8; 0] }
  // SAFETY: CGEventRef is a pointer to the opaque struct __CGEvent, which is how AppKit's method signatures encode it
  unsafe impl RefEncode for CGEvent {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
  }

  #[link(name = "CoreGraphics", kind = "framework")]
  unsafe extern "C" {
    fn CGEventCreateCopy(event: *const CGEvent) -> *mut CGEvent;
    fn CGEventSetTimestamp(event: *mut CGEvent, timestamp: u64);
    fn CGEventSetIntegerValueField(event: *mut CGEvent, field: u32, value: i64);
    fn CGEventSetDoubleValueField(event: *mut CGEvent, field: u32, value: f64);
  }
  #[link(name = "CoreFoundation", kind = "framework")]
  unsafe extern "C" { fn CFRelease(cf: *const c_void); }
  unsafe extern "C" { fn clock_gettime_nsec_np(clock_id: i32) -> u64; }

  /// Target display refresh interval matching the window's screen without capping high-refresh displays.
  unsafe fn tick_interval_for(window: *mut AnyObject) -> f64 {
    // SAFETY: documented NSWindow/NSScreen selectors on main thread; screen is null-checked
    let hz = unsafe {
      let screen: *mut AnyObject = msg_send![window, screen];
      let fps: isize = if screen.is_null() { 0 } else { msg_send![screen, maximumFramesPerSecond] };
      if fps > 0 { (fps as f64).clamp(60.0, 480.0) } else { FALLBACK_HZ }
    };
    1.0 / hz
  }

  /// The pixels still on their way to one window, eased from where the last notch found them to the target
  struct Glide {
    window: Retained<AnyObject>,
    // A copy of the last notch: every scroll handed over is a copy of it turned precise, so it keeps the notch's window,
    // its point in the window and its modifier flags without composing them (an NSEvent made from a fresh CGEvent has
    // no window, and AppKit drops it or hit-tests the window's corner)
    template: *mut CGEvent,
    start: Instant,
    from: (f64, f64),
    to: (f64, f64),
    // Whole pixels handed over so far, per axis (the rounding remainder stays in the target)
    sent: (i64, i64),
    timer: Option<Retained<AnyObject>>,
  }

  impl Drop for Glide {
    fn drop(&mut self) {
      self.stop();
      // SAFETY: the copy this glide owns
      unsafe { CFRelease(self.template as *const c_void) };
    }
  }

  thread_local! {
    static GLIDE: RefCell<Option<Glide>> = const { RefCell::new(None) };
  }

  /// Takes a classic wheel notch into the glide (true: the monitor drops the original)
  ///
  /// # Safety
  /// `event` is a live NSEvent; main thread
  pub unsafe fn take(event: *mut AnyObject) -> bool {
    // SAFETY: plain NSEvent getters on the live event
    let (precise, phase, momentum, flags, window, dx, dy, cg) = unsafe {
      let precise: Bool = msg_send![event, hasPreciseScrollingDeltas];
      let phase: u64 = msg_send![event, phase];
      let momentum: u64 = msg_send![event, momentumPhase];
      let flags: u64 = msg_send![event, modifierFlags];
      let window: *mut AnyObject = msg_send![event, window];
      let dx: f64 = msg_send![event, scrollingDeltaX];
      let dy: f64 = msg_send![event, scrollingDeltaY];
      let cg: *mut CGEvent = msg_send![event, CGEvent];
      (precise.as_bool(), phase, momentum, flags, window, dx, dy, cg)
    };
    if precise || phase != 0 || momentum != 0 || flags & MODIFIERS != 0 || window.is_null() || cg.is_null() || (dx == 0.0 && dy == 0.0) {
      return false;
    }
    // SAFETY: the event's window, alive while the event is
    let Some(window) = (unsafe { Retained::retain(window) }) else { return false };
    // SAFETY: the event's own CGEvent, copied (the copy is owned by the glide from here on)
    let template = unsafe { CGEventCreateCopy(cg) };
    if template.is_null() {
      return false;
    }
    let now = Instant::now();
    GLIDE.with_borrow_mut(|glide| {
      // A notch over another window lands what the last one still owed first
      if glide.as_ref().is_some_and(|g| !std::ptr::eq(Retained::as_ptr(&g.window), Retained::as_ptr(&window)))
        && let Some(mut old) = glide.take()
      {
        old.finish(now);
      }
      match glide {
        Some(g) => {
          // Retarget from where the glide is now: a quick second notch speeds the scroll up instead of queueing behind it
          g.from = g.position(now);
          g.to = (g.to.0 + dx * LINE_PX, g.to.1 + dy * LINE_PX);
          g.start = now;
          // SAFETY: the previous copy, owned by the glide
          unsafe { CFRelease(g.template as *const c_void) };
          g.template = template;
        }
        None => {
          *glide = Some(Glide { window, template, start: now, from: (0.0, 0.0), to: (dx * LINE_PX, dy * LINE_PX), sent: (0, 0), timer: None });
        }
      }
      let Some(g) = glide.as_mut() else { return };
      if g.timer.is_none() {
        // SAFETY: `g.window` is the live retained NSWindow on the main thread
        let interval = unsafe { tick_interval_for(Retained::as_ptr(&g.window) as *mut AnyObject) };
        g.timer = start_timer(interval);
      }
      // No timer (the class went missing): everything lands at once rather than never
      if g.timer.is_none() {
        g.finish(now);
        *glide = None;
      }
    });
    true
  }

  impl Glide {
    fn position(&self, now: Instant) -> (f64, f64) {
      let t = (now.duration_since(self.start).as_secs_f64() / DURATION).min(1.0);
      // Ease-out cubic: fast at the notch, settling at the target
      let k = 1.0 - (1.0 - t).powi(3);
      (self.from.0 + (self.to.0 - self.from.0) * k, self.from.1 + (self.to.1 - self.from.1) * k)
    }

    /// Hands over the pixels due by `now`; false once the target is reached
    fn step(&mut self, now: Instant) -> bool {
      let (x, y) = self.position(now);
      let (x, y) = (x.round() as i64, y.round() as i64);
      let (dx, dy) = (x - self.sent.0, y - self.sent.1);
      if dx != 0 || dy != 0 {
        self.sent = (x, y);
        self.deliver([dy, dx]);
      }
      now.duration_since(self.start).as_secs_f64() < DURATION
    }

    /// Lands whatever is still owed in one go
    fn finish(&mut self, now: Instant) {
      self.start = now - Duration::from_secs_f64(DURATION);
      self.step(now);
      self.stop();
    }

    /// One precise scroll of `[vertical, horizontal]` pixels, to the window of the notch it came from
    fn deliver(&self, px: [i64; 2]) {
      let Some(cls) = AnyClass::get(c"NSEvent") else { return };
      // SAFETY: CGEvent copies owned here and released below; NSEvent copies what it needs; the window is retained
      unsafe {
        let cg = CGEventCreateCopy(self.template);
        if cg.is_null() {
          return;
        }
        // What a pixel scroll carries, as CoreGraphics fills it for one (line delta ±1, fixed-point delta a tenth),
        // stamped now so WebKit sees one ongoing scroll. The pixel delta goes last: setting the line delta recomputes
        // it (to 8 px a line), and it is what NSEvent's scrollingDelta reads
        CGEventSetIntegerValueField(cg, CONTINUOUS, 1);
        for axis in 0..2 {
          CGEventSetIntegerValueField(cg, DELTA[axis], px[axis].signum());
          CGEventSetDoubleValueField(cg, FIXED[axis], px[axis] as f64 / 10.0);
          CGEventSetIntegerValueField(cg, POINT[axis], px[axis]);
        }
        CGEventSetTimestamp(cg, clock_gettime_nsec_np(CLOCK_UPTIME_RAW));
        let event: *mut AnyObject = msg_send![cls, eventWithCGEvent: cg];
        if !event.is_null() {
          let _: () = msg_send![&*self.window, sendEvent: event];
        }
        CFRelease(cg as *const c_void);
      }
    }

    fn stop(&mut self) {
      if let Some(timer) = self.timer.take() {
        // SAFETY: the glide's own NSTimer
        let _: () = unsafe { msg_send![&*timer, invalidate] };
      }
    }
  }

  /// A repeating timer in the run loop's common modes, so the glide goes on during a menu or a window drag
  fn start_timer(interval: f64) -> Option<Retained<AnyObject>> {
    let tick = block2::RcBlock::new(|_timer: *mut AnyObject| {
      GLIDE.with_borrow_mut(|glide| {
        let Some(g) = glide.as_mut() else { return };
        if !g.step(Instant::now()) {
          *glide = None;
        }
      });
    });
    let timer_cls = AnyClass::get(c"NSTimer")?;
    let loop_cls = AnyClass::get(c"NSRunLoop")?;
    // NSRunLoopCommonModes
    let modes = objc2_foundation::NSString::from_str("kCFRunLoopCommonModes");
    // SAFETY: documented NSTimer / NSRunLoop calls on the main thread; the timer is returned +0 and retained here
    unsafe {
      let timer: *mut AnyObject = msg_send![timer_cls, timerWithTimeInterval: interval, repeats: Bool::YES, block: &*tick];
      let timer = Retained::retain(timer)?;
      let run_loop: *mut AnyObject = msg_send![loop_cls, mainRunLoop];
      let _: () = msg_send![run_loop, addTimer: &*timer, forMode: &*modes];
      Some(timer)
    }
  }

  /// A classic notch at a window-relative point (top-left origin), into the app's event queue: the window comes from
  /// field 51 and the point from CoreGraphics' private CGEventSetWindowLocation, looked up at run time (bench runs only)
  #[cfg(feature = "smoke")]
  pub fn post_notch(ns_window: *mut AnyObject, x: f64, y: f64, lines: i32) -> bool {
    #[repr(C)]
    struct CGPoint {
      x: f64,
      y: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
      fn CGEventCreateScrollWheelEvent2(source: *const c_void, units: u32, wheel_count: u32, wheel1: i32, wheel2: i32, wheel3: i32) -> *mut CGEvent;
    }
    unsafe extern "C" {
      fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
    }
    // SAFETY: dlsym with RTLD_DEFAULT (-2) and a NUL-terminated name only looks the symbol up
    let sym = unsafe { dlsym(-2isize as *mut c_void, c"CGEventSetWindowLocation".as_ptr()) };
    let (Some(event_cls), Some(app_cls)) = (AnyClass::get(c"NSEvent"), AnyClass::get(c"NSApplication")) else { return false };
    if sym.is_null() {
      return false;
    }
    // SAFETY: the symbol has this C signature (void CGEventSetWindowLocation(CGEventRef, CGPoint))
    let set_window_location: unsafe extern "C" fn(*mut CGEvent, CGPoint) = unsafe { std::mem::transmute(sym) };
    // SAFETY: the window's own NSWindow; a fresh CGEvent released below; postEvent:atStart: keeps its own reference
    unsafe {
      let number: isize = msg_send![ns_window, windowNumber];
      // kCGScrollEventUnitLine
      let cg = CGEventCreateScrollWheelEvent2(std::ptr::null(), 1, 1, lines, 0, 0);
      if cg.is_null() {
        return false;
      }
      CGEventSetIntegerValueField(cg, 51, number as i64);
      set_window_location(cg, CGPoint { x, y });
      let event: *mut AnyObject = msg_send![event_cls, eventWithCGEvent: cg];
      CFRelease(cg as *const c_void);
      if event.is_null() {
        return false;
      }
      let app: *mut AnyObject = msg_send![app_cls, sharedApplication];
      let _: () = msg_send![app, postEvent: event, atStart: Bool::NO];
    }
    true
  }

  #[cfg(test)]
  mod tests {
    // The ease lands exactly on the target and never overshoots on the way
    #[test]
    fn the_ease_ends_on_the_target() {
      let steps = 48;
      let mut last = 0.0;
      for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let k = 1.0 - (1.0 - t).powi(3);
        assert!(k >= last && k <= 1.0);
        last = k;
      }
      assert_eq!(last, 1.0);
    }
  }
}

/// The traffic lights' left edge as a window is built (app/windows.rs): a pixel inside the cards' line at the default
/// density, where the round lights read as on it (desktop.css --lights-x)
pub const LIGHTS_X: f64 = 23.0;
/// Their vertical centre from the window's top: desktop.css `--title-top` (8) + half `--hdr` (40) + half `--hdr-drop` (4)
pub const LIGHTS_CENTER_Y: f64 = 30.0;
/// Standalone side-chat window traffic lights: no outer `--sheet-inset` bezel, so lights align symmetrically at
/// `15 × 15 pt` from top-left and share `.st-standalone-bar`'s vertical centre (`half --hdr (40) + half --hdr-drop (4)`).
pub const SIDE_LIGHTS_X: f64 = 15.0;
pub const SIDE_LIGHTS_CENTER_Y: f64 = 22.0;

/// Owns a macOS chat window's traffic lights (both `x` and `LIGHTS_CENTER_Y`) instead of Tauri's `traffic_light_position`.
/// Tao only reapplies its inset in `TaoView::drawRect:` (which a layer-backed WKWebView suppresses on many re-tiles) and
/// fights dynamic `x`; AppKit also wraps `_updateButtonPositions` in `-[_NSThemeWidget setFrameOrigin:ignoreRentry:]`,
/// dropping synchronous `setFrameOrigin:` calls from `NSViewFrameDidChangeNotification`. Watching the titlebar container,
/// titlebar view and all three buttons, then flushing dirty windows in `kCFRunLoopBeforeWaiting` (after AppKit's layout
/// cycle, before CoreAnimation commits at order 2_000_000) keeps both axes and hover tracking areas locked without flicker.
pub fn install_lights(window: &tauri::WebviewWindow) {
  install_lights_at(window, LIGHTS_X, LIGHTS_CENTER_Y);
}

/// Installs traffic lights for a frameless standalone side-chat window at `(SIDE_LIGHTS_X, SIDE_LIGHTS_CENTER_Y)`.
pub fn install_side_lights(window: &tauri::WebviewWindow) {
  install_lights_at(window, SIDE_LIGHTS_X, SIDE_LIGHTS_CENTER_Y);
}

fn install_lights_at(window: &tauri::WebviewWindow, initial_x: f64, center_y: f64) {
  let w = window.clone();
  let _ = window.run_on_main_thread(move || {
    if let Ok(ns) = w.ns_window() {
      lights::install(ns as *mut AnyObject, initial_x, center_y);
    }
  });
}

/// Moves the traffic lights' left edge to `x` (the page's windowLights) while keeping `LIGHTS_CENTER_Y` locked.
pub fn set_lights_x(window: &tauri::WebviewWindow, x: f64) {
  let w = window.clone();
  let x = x.clamp(0.0, 3.0 * LIGHTS_X);
  let _ = window.run_on_main_thread(move || {
    if let Ok(ns) = w.ns_window() {
      lights::set_x(ns as *mut AnyObject, x);
    }
  });
}

mod lights {
  use std::cell::{Cell, RefCell};
  use std::collections::HashMap;
  use std::ffi::c_void;
  use std::ptr::{null, null_mut};

  use objc2::encode::{Encode, Encoding};
  use objc2::rc::Retained;
  use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
  use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
  use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

  // NSWindowStyleMaskFullScreen; kCFRunLoopBeforeWaiting; between AppKit layout (~600_000) and CA commit (2_000_000)
  const FULL_SCREEN: usize = 1 << 14;
  const BEFORE_WAITING: usize = 1 << 5;
  const COMMIT_ORDER: isize = 1_900_000;

  type CallBack = extern "C" fn(*mut c_void, usize, *mut c_void);

  #[link(name = "CoreFoundation", kind = "framework")]
  unsafe extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopObserverCreate(
      alloc: *const c_void,
      acts: usize,
      repeats: u8,
      order: isize,
      cb: CallBack,
      ctx: *const c_void,
    ) -> *mut c_void;
    fn CFRunLoopAddObserver(rl: *mut c_void, observer: *mut c_void, mode: *const c_void);
  }

  #[repr(C)]
  #[derive(Clone, Copy)]
  struct Point {
    x: f64,
    y: f64,
  }
  // SAFETY: CGPoint is two CGFloat (f64 on 64-bit macOS)
  unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
  }

  #[repr(C)]
  #[derive(Clone, Copy)]
  struct Rect {
    origin: Point,
    size: Point,
  }
  // SAFETY: CGRect is CGPoint + CGSize (each two CGFloat)
  unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])]);
  }

  struct Guard<'a>(&'a Cell<bool>);
  impl Drop for Guard<'_> {
    fn drop(&mut self) {
      self.0.set(false);
    }
  }

  struct Ivars {
    window: usize,
    observed: Cell<[usize; 5]>,
    x: Cell<f64>,
    center_y: f64,
    step: f64,
    bottom_pad: f64,
    applying: Cell<bool>,
    dirty: Cell<bool>,
    entering_fs: Cell<bool>,
    closed: Cell<bool>,
  }

  define_class!(
    #[unsafe(super(NSObject))]
    #[name = "AcpiraLights"]
    #[ivars = Ivars]
    struct Lights;

    unsafe impl NSObjectProtocol for Lights {}

    impl Lights {
      #[unsafe(method(viewMoved:))]
      fn view_moved(&self, _note: &AnyObject) {
        if !self.ivars().closed.get() && !self.ivars().applying.get() {
          self.kick();
        }
      }

      #[unsafe(method(willEnterFs:))]
      fn will_enter_fs(&self, _note: &AnyObject) {
        self.ivars().entering_fs.set(true);
      }

      #[unsafe(method(didEnterFs:))]
      fn did_enter_fs(&self, _note: &AnyObject) {
        self.ivars().entering_fs.set(false);
      }

      #[unsafe(method(didExitFs:))]
      fn did_exit_fs(&self, _note: &AnyObject) {
        if self.ivars().closed.get() {
          return;
        }
        self.ivars().entering_fs.set(false);
        self.kick();
        // SAFETY: selector of this class taking one ignored object argument on the main thread; cancelled on close
        unsafe {
          let _: () = msg_send![self, performSelector: sel!(settle:), withObject: null_mut::<AnyObject>(), afterDelay: 0.0f64];
        }
      }

      #[unsafe(method(settle:))]
      fn settle(&self, _note: *mut AnyObject) {
        if !self.ivars().closed.get() {
          self.ivars().entering_fs.set(false);
          self.kick();
        }
      }

      #[unsafe(method(closing:))]
      fn closing(&self, _note: &AnyObject) {
        let iv = self.ivars();
        iv.closed.set(true);
        iv.dirty.set(false);
        // SAFETY: documented NSObject / NSNotificationCenter teardown on the main thread
        unsafe {
          if let Some(cls) = AnyClass::get(c"NSObject") {
            let _: () = msg_send![cls, cancelPreviousPerformRequestsWithTarget: self];
          }
          if let Some(cls) = AnyClass::get(c"NSNotificationCenter") {
            let center: *mut AnyObject = msg_send![cls, defaultCenter];
            let _: () = msg_send![center, removeObserver: self];
          }
        }
        let _removed = WATCHED.with_borrow_mut(|w| w.remove(&iv.window));
      }
    }
  );

  thread_local! {
    static WATCHED: RefCell<HashMap<usize, Retained<Lights>>> = RefCell::new(HashMap::new());
    static ANY_DIRTY: Cell<bool> = const { Cell::new(false) };
    static OBSERVER: Cell<bool> = const { Cell::new(false) };
  }

  extern "C" fn before_waiting(_obs: *mut c_void, _act: usize, _info: *mut c_void) {
    if !ANY_DIRTY.replace(false) {
      return;
    }
    let dirty: Vec<Retained<Lights>> = WATCHED.with_borrow(|w| {
      w.values().filter(|l| l.ivars().dirty.replace(false) && !l.ivars().closed.get()).cloned().collect()
    });
    for lights in dirty {
      lights.enforce();
    }
  }

  /// `[container (NSTitlebarContainerView), parent (NSTitlebarView), [close, minimize, zoom]]`
  ///
  /// # Safety
  /// `window` is a live `NSWindow` on the main thread
  unsafe fn titlebar_views(window: *mut AnyObject) -> Option<(*mut AnyObject, *mut AnyObject, [*mut AnyObject; 3])> {
    // SAFETY: caller guarantees `window` is live on the main thread; standardWindowButton 0/1/2 are close/minimize/zoom
    unsafe {
      let btns: [*mut AnyObject; 3] = [
        msg_send![window, standardWindowButton: 0usize],
        msg_send![window, standardWindowButton: 1usize],
        msg_send![window, standardWindowButton: 2usize],
      ];
      if btns.iter().any(|b| b.is_null()) {
        return None;
      }
      let parent: *mut AnyObject = msg_send![btns[0], superview];
      let container: *mut AnyObject = if parent.is_null() { null_mut() } else { msg_send![parent, superview] };
      (!container.is_null()).then_some((container, parent, btns))
    }
  }

  impl Lights {
    fn kick(&self) {
      self.ivars().dirty.set(true);
      ANY_DIRTY.set(true);
      self.enforce();
    }

    fn attach(&self) {
      let iv = self.ivars();
      if iv.closed.get() {
        return;
      }
      let window = iv.window as *mut AnyObject;
      let Some(cls) = AnyClass::get(c"NSNotificationCenter") else { return };
      // SAFETY: `window` is live on the main thread while `closed` is false
      unsafe {
        let center: *mut AnyObject = msg_send![cls, defaultCenter];
        let _: () = msg_send![center, removeObserver: self];
        if let Some((container, parent, btns)) = titlebar_views(window) {
          let note = NSString::from_str("NSViewFrameDidChangeNotification");
          let views = [container, parent, btns[0], btns[1], btns[2]];
          for v in views {
            let _: () = msg_send![v, setPostsFrameChangedNotifications: Bool::YES];
            let _: () = msg_send![center, addObserver: self, selector: sel!(viewMoved:), name: &*note, object: v];
          }
          iv.observed.set(views.map(|v| v as usize));
        }
        let win_notes: [(&str, Sel); 11] = [
          ("NSWindowWillEnterFullScreenNotification", sel!(willEnterFs:)),
          ("NSWindowDidEnterFullScreenNotification", sel!(didEnterFs:)),
          ("NSWindowDidFailToEnterFullScreenNotification", sel!(settle:)),
          ("NSWindowDidExitFullScreenNotification", sel!(didExitFs:)),
          ("NSWindowDidResizeNotification", sel!(settle:)),
          ("NSWindowDidEndLiveResizeNotification", sel!(settle:)),
          ("NSWindowDidChangeScreenNotification", sel!(settle:)),
          ("NSWindowDidChangeBackingPropertiesNotification", sel!(settle:)),
          ("NSWindowDidDeminiaturizeNotification", sel!(settle:)),
          ("NSWindowDidBecomeKeyNotification", sel!(settle:)),
          ("NSWindowWillCloseNotification", sel!(closing:)),
        ];
        for (name, sel) in win_notes {
          let n = NSString::from_str(name);
          let _: () = msg_send![center, addObserver: self, selector: sel, name: &*n, object: window];
        }
      }
    }

    fn enforce(&self) {
      let iv = self.ivars();
      if iv.closed.get() || iv.applying.get() || iv.entering_fs.get() {
        return;
      }
      let window = iv.window as *mut AnyObject;
      // SAFETY: `window` is live on the main thread while `closed` is false; every view is checked before use
      unsafe {
        let mask: usize = msg_send![window, styleMask];
        if mask & FULL_SCREEN != 0 {
          return;
        }
        let Some((container, parent, btns)) = titlebar_views(window) else { return };
        let owner: *mut AnyObject = msg_send![container, window];
        if owner != window {
          return;
        }
        let ids = [container as usize, parent as usize, btns[0] as usize, btns[1] as usize, btns[2] as usize];
        if iv.observed.get() != ids {
          self.attach();
        }
        iv.applying.set(true);
        let _guard = Guard(&iv.applying);

        let (wf, close_f): (Rect, Rect) = (msg_send![window, frame], msg_send![btns[0], frame]);
        let bh = close_f.size.y;
        if bh <= 0.0 || wf.size.y <= 0.0 {
          return;
        }
        let want_h = (iv.center_y + bh / 2.0 + iv.bottom_pad).min(wf.size.y);
        let want_cy = wf.size.y - want_h;
        let mut cf: Rect = msg_send![container, frame];
        let mut moved = false;
        if (cf.size.y - want_h).abs() > 0.01 || (cf.origin.y - want_cy).abs() > 0.01 {
          cf.size.y = want_h;
          cf.origin.y = want_cy;
          let _: () = msg_send![container, setFrame: cf];
          moved = true;
        }
        let mut pf: Rect = msg_send![parent, frame];
        if (pf.size.y - want_h).abs() > 0.01 || pf.origin.y.abs() > 0.01 {
          pf.origin.y = 0.0;
          pf.size.y = want_h;
          let _: () = msg_send![parent, setFrame: pf];
          moved = true;
        }
        let want_by = pf.size.y - (iv.center_y + bh / 2.0);
        let x0 = iv.x.get();
        for (i, b) in btns.into_iter().enumerate() {
          let bf: Rect = msg_send![b, frame];
          let want_x = x0 + i as f64 * iv.step;
          if (bf.origin.x - want_x).abs() > 0.01 || (bf.origin.y - want_by).abs() > 0.01 {
            let _: () = msg_send![b, setFrameOrigin: Point { x: want_x, y: want_by }];
            moved = true;
          }
        }
        if moved {
          let _: () = msg_send![parent, updateTrackingAreas];
        }
      }
    }
  }

  /// Main thread only
  pub fn install(window: *mut AnyObject, initial_x: f64, center_y: f64) {
    if window.is_null() {
      return;
    }
    if !OBSERVER.replace(true) {
      // SAFETY: main-thread CoreFoundation call; the observer lives for the process and touches only main-thread statics
      unsafe {
        let obs = CFRunLoopObserverCreate(null(), BEFORE_WAITING, 1, COMMIT_ORDER, before_waiting, null());
        if !obs.is_null() {
          CFRunLoopAddObserver(CFRunLoopGetMain(), obs, kCFRunLoopCommonModes);
        }
      }
    }
    let lights = match WATCHED.with_borrow(|w| w.get(&(window as usize)).cloned()) {
      Some(l) => l,
      None => {
        // SAFETY: `window` is a live NSWindow on the main thread; buttons from `titlebar_views` are non-null
        let Some((close, mini)) = (unsafe {
          titlebar_views(window).map(|(_, _, b)| -> (Rect, Rect) { (msg_send![b[0], frame], msg_send![b[1], frame]) })
        }) else {
          return;
        };
        let step = mini.origin.x - close.origin.x;
        let this = Lights::alloc().set_ivars(Ivars {
          window: window as usize,
          observed: Cell::new([0; 5]),
          x: Cell::new(initial_x),
          center_y,
          step: if step > 0.0 { step } else { 20.0 },
          bottom_pad: close.origin.y.clamp(4.0, 12.0),
          applying: Cell::new(false),
          dirty: Cell::new(false),
          entering_fs: Cell::new(false),
          closed: Cell::new(false),
        });
        // SAFETY: NSObject's init on the freshly allocated object whose ivars were just set
        let this: Retained<Lights> = unsafe { msg_send![super(this), init] };
        WATCHED.with_borrow_mut(|w| {
          w.insert(window as usize, this.clone());
        });
        this.attach();
        this
      }
    };
    lights.kick();
  }

  /// Main thread only
  pub fn set_x(window: *mut AnyObject, x: f64) {
    if window.is_null() {
      return;
    }
    let Some(lights) = WATCHED.with_borrow(|w| w.get(&(window as usize)).cloned()) else {
      return;
    };
    if !lights.ivars().closed.get() {
      lights.ivars().x.set(x);
      lights.kick();
    }
  }
}

/// Shows a window in front of the others without making it key or activating the app (Electron's showInactive): an
/// agent's open_browser, and every window of a background run
pub fn order_front(window: &tauri::WebviewWindow) {
  order(window, false);
}

/// Shows a window behind every other one: a smoke or bench run in the background, where nothing may come up in front of
/// whoever uses the Mac (the window keeps rendering, see keep_rendering_in_background)
pub fn order_back(window: &tauri::WebviewWindow) {
  order(window, true);
}

/// Orders a freshly created side-chat window invisibly above its host (`alphaValue = 0`, no macOS pop-in animation)
/// so WKWebView renders its first frame off-screen at full speed before revealing in place.
pub fn prepare_hidden_handoff(window: &tauri::WebviewWindow, host: Option<&tauri::WebviewWindow>) {
  let Ok(ns) = window.ns_window() else { return };
  let ns = ns as usize;
  let host_ns = host.and_then(|h| h.ns_window().ok()).map(|p| p as usize);
  // SAFETY: live NSWindows messaged on the main thread; NSWindowAnimationBehaviorNone = 2, NSWindowAbove = 1
  let _ = window.run_on_main_thread(move || unsafe {
    let w = ns as *mut AnyObject;
    let _: () = msg_send![w, setAnimationBehavior: 2isize];
    let _: () = msg_send![w, setAlphaValue: 0.0f64];
    if let Some(h) = host_ns {
      let host_num: isize = msg_send![h as *mut AnyObject, windowNumber];
      let _: () = msg_send![w, orderWindow: 1isize, relativeTo: host_num];
    } else {
      let none: *mut AnyObject = std::ptr::null_mut();
      let _: () = msg_send![w, orderFrontRegardless];
      let _: () = msg_send![w, orderFront: none];
    }
  });
}

/// Waits until WKWebView commits its current rendered frame (via `takeSnapshotWithConfiguration:completionHandler:`),
/// then runs `done` on the main thread. Guarantees zero white-flash reveal during cross-window handoff.
pub fn flush_webview_paint(window: &tauri::WebviewWindow, done: impl FnOnce() + Send + 'static) {
  let cell = std::sync::Arc::new(parking_lot::Mutex::new(Some(done)));
  let cell_cb = cell.clone();
  let ok = window.with_webview(move |wv| {
    let cb = block2::RcBlock::new(move |_image: *mut AnyObject, _error: *mut AnyObject| {
      if let Some(f) = cell_cb.lock().take() {
        f();
      }
    });
    // SAFETY: `wv.inner()` is the live WKWebView on the main thread; nil configuration flushes after screen updates
    unsafe {
      let wk = wv.inner() as *mut AnyObject;
      let none: *const AnyObject = std::ptr::null();
      let _: () = msg_send![wk, takeSnapshotWithConfiguration: none, completionHandler: &*cb];
    }
  });
  if ok.is_err()
    && let Some(f) = cell.lock().take()
  {
    f();
  }
}

/// Reveals a hidden handoff window instantaneously at full opacity (`alphaValue = 1`, key & front, no macOS zoom).
/// Must be called on the main thread so alpha flips synchronously before the host hides its covered floating pane.
pub fn reveal_handoff_window(window: &tauri::WebviewWindow) {
  let Ok(ns) = window.ns_window() else { return };
  // SAFETY: live NSWindow messaged synchronously on the main thread with nil sender
  unsafe {
    let w = ns as *mut AnyObject;
    let none: *mut AnyObject = std::ptr::null_mut();
    let _: () = msg_send![w, setAlphaValue: 1.0f64];
    let _: () = msg_send![w, makeKeyAndOrderFront: none];
  }
}

/// Immediately hides a window without macOS's default close fade/zoom so dock-back leaves no ghost frame.
/// Must be called on the main thread so the standalone window disappears in the same turn the host pane commits.
pub fn hide_window_now(window: &tauri::WebviewWindow) {
  cancel_dock_glide(window);
  let Ok(ns) = window.ns_window() else { return };
  // SAFETY: live NSWindow messaged synchronously on the main thread with nil sender; NSWindowAnimationBehaviorNone = 2
  unsafe {
    let w = ns as *mut AnyObject;
    let none: *mut AnyObject = std::ptr::null_mut();
    let _: () = msg_send![w, setAnimationBehavior: 2isize];
    let _: () = msg_send![w, orderOut: none];
  }
}

/// Glides a standalone side-chat NSWindow smoothly into the host window's clamped landing rect when dragged outside.
/// Must be called on the main thread. Returns `Immediate` when already in place (<= 3 pt).
pub fn start_dock_glide(
  side: &tauri::WebviewWindow,
  main: &tauri::WebviewWindow,
  target: crate::os::DockTargetRect,
  on_landed: impl FnOnce() + Send + 'static,
) -> crate::os::DockGlideOutcome {
  let (Ok(side_ns), Ok(main_ns)) = (side.ns_window(), main.ns_window()) else {
    return crate::os::DockGlideOutcome::Immediate;
  };
  dock_glide::start(side_ns as *mut AnyObject, main_ns as *mut AnyObject, target, Box::new(on_landed))
}

/// Cancels any active dock-back flight on `side` and restores mouse events if the window stays open. Main thread only.
pub fn cancel_dock_glide(side: &tauri::WebviewWindow) {
  let Ok(ns) = side.ns_window() else { return };
  dock_glide::cancel(ns as usize);
}

mod dock_glide {
  use std::cell::RefCell;
  use std::time::Instant;

  use objc2::encode::{Encode, Encoding};
  use objc2::msg_send;
  use objc2::rc::Retained;
  use objc2::runtime::{AnyClass, AnyObject, Bool};

  use crate::os::{DockGlideOutcome, DockTargetRect, dock_glide_duration_secs, dock_glide_ease};

  const IN_PLACE_THRESHOLD_PT: f64 = 3.0;
  const FALLBACK_HZ: f64 = 60.0;

  #[repr(C)]
  #[derive(Clone, Copy)]
  struct Point {
    x: f64,
    y: f64,
  }
  // SAFETY: CGPoint is two CGFloat (f64 on 64-bit macOS)
  unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
  }

  #[repr(C)]
  #[derive(Clone, Copy)]
  struct Rect {
    origin: Point,
    size: Point,
  }
  // SAFETY: CGRect is CGPoint + CGSize (each two CGFloat)
  unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])]);
  }

  struct Glide {
    key: usize,
    window: Retained<AnyObject>,
    timer: Option<Retained<AnyObject>>,
    start: Instant,
    duration: f64,
    from: Rect,
    to: Rect,
    resize: bool,
    on_landed: Option<Box<dyn FnOnce() + Send>>,
  }

  impl Glide {
    fn step(&mut self, now: Instant) -> bool {
      let u = (now.duration_since(self.start).as_secs_f64() / self.duration).clamp(0.0, 1.0);
      let frame = if u >= 1.0 {
        self.to
      } else {
        let e = dock_glide_ease(u);
        Rect {
          origin: Point {
            x: (self.from.origin.x + (self.to.origin.x - self.from.origin.x) * e).round(),
            y: (self.from.origin.y + (self.to.origin.y - self.from.origin.y) * e).round(),
          },
          size: if self.resize {
            Point {
              x: (self.from.size.x + (self.to.size.x - self.from.size.x) * e).round().max(1.0),
              y: (self.from.size.y + (self.to.size.y - self.from.size.y) * e).round().max(1.0),
            }
          } else {
            self.from.size
          },
        }
      };
      // SAFETY: retained live NSWindow updated on the main thread; translate-only uses setFrameOrigin: to avoid reflow
      unsafe {
        if self.resize {
          let _: () = msg_send![&*self.window, setFrame: frame, display: Bool::YES];
        } else {
          let _: () = msg_send![&*self.window, setFrameOrigin: frame.origin];
        }
      }
      u < 1.0
    }

    fn stop_timer(&mut self) {
      if let Some(timer) = self.timer.take() {
        // SAFETY: the glide's own NSTimer invalidated on the main thread
        let _: () = unsafe { msg_send![&*timer, invalidate] };
      }
    }
  }

  impl Drop for Glide {
    fn drop(&mut self) {
      self.stop_timer();
    }
  }

  thread_local! {
    static GLIDES: RefCell<Vec<Glide>> = const { RefCell::new(Vec::new()) };
  }

  fn tick_interval(window: *mut AnyObject) -> f64 {
    // SAFETY: documented NSWindow/NSScreen selectors on the main thread; screen is null-checked
    let hz = unsafe {
      let screen: *mut AnyObject = msg_send![window, screen];
      let fps: isize = if screen.is_null() { 0 } else { msg_send![screen, maximumFramesPerSecond] };
      if fps > 0 { (fps as f64).clamp(60.0, 240.0) } else { FALLBACK_HZ }
    };
    1.0 / hz
  }

  fn start_timer(key: usize, interval: f64) -> Option<Retained<AnyObject>> {
    let tick = block2::RcBlock::new(move |_timer: *mut AnyObject| {
      let landed = GLIDES.with_borrow_mut(|list| {
        let idx = list.iter().position(|g| g.key == key)?;
        if let Some(g) = list.get_mut(idx)
          && g.step(Instant::now())
        {
          return None;
        }
        let mut finished = list.swap_remove(idx);
        finished.stop_timer();
        finished.on_landed.take()
      });
      if let Some(cb) = landed {
        cb();
      }
    });
    let timer_cls = AnyClass::get(c"NSTimer")?;
    let loop_cls = AnyClass::get(c"NSRunLoop")?;
    let modes = objc2_foundation::NSString::from_str("kCFRunLoopCommonModes");
    // SAFETY: documented NSTimer / NSRunLoop calls on the main thread; retained for the glide's lifetime
    unsafe {
      let timer: *mut AnyObject = msg_send![timer_cls, timerWithTimeInterval: interval, repeats: Bool::YES, block: &*tick];
      let timer = Retained::retain(timer)?;
      let run_loop: *mut AnyObject = msg_send![loop_cls, mainRunLoop];
      let _: () = msg_send![run_loop, addTimer: &*timer, forMode: &*modes];
      Some(timer)
    }
  }

  pub fn start(
    side_w: *mut AnyObject,
    main_w: *mut AnyObject,
    target: DockTargetRect,
    on_landed: Box<dyn FnOnce() + Send>,
  ) -> DockGlideOutcome {
    if side_w.is_null() || main_w.is_null() {
      return DockGlideOutcome::Immediate;
    }
    let key = side_w as usize;
    cancel(key);
    // SAFETY: live NSWindows queried on the main thread in AppKit's unified global screen coordinate space
    let (start_frame, target_frame) = unsafe {
      let main_frame: Rect = msg_send![main_w, frame];
      let main_content: Rect = msg_send![main_w, contentRectForFrameRect: main_frame];
      let zx = if target.viewport_w > 1.0 { main_content.size.x / target.viewport_w } else { 1.0 };
      let zy = if target.viewport_h > 1.0 { main_content.size.y / target.viewport_h } else { 1.0 };
      let tw = (target.width * zx).round().max(1.0);
      let th = (target.height * zy).round().max(1.0);
      let tx = (main_content.origin.x + target.x * zx).round();
      let ty = (main_content.origin.y + main_content.size.y - target.y * zy - th).round();
      let target_content = Rect { origin: Point { x: tx, y: ty }, size: Point { x: tw, y: th } };
      let target_frame: Rect = msg_send![side_w, frameRectForContentRect: target_content];
      let start_frame: Rect = msg_send![side_w, frame];
      (start_frame, target_frame)
    };
    let dx = target_frame.origin.x - start_frame.origin.x;
    let dy = target_frame.origin.y - start_frame.origin.y;
    let dw = target_frame.size.x - start_frame.size.x;
    let dh = target_frame.size.y - start_frame.size.y;
    let dist = dx.hypot(dy).max(dw.abs()).max(dh.abs());
    if !dist.is_finite() || dist <= IN_PLACE_THRESHOLD_PT {
      return DockGlideOutcome::Immediate;
    }
    // SAFETY: live NSWindow retained on the main thread for the duration of the glide
    let Some(retained) = (unsafe { Retained::retain(side_w) }) else {
      return DockGlideOutcome::Immediate;
    };
    // SAFETY: bring main above other apps behind the gliding side window so the landing area is visible
    unsafe {
      let none: *mut AnyObject = std::ptr::null_mut();
      let miniaturized: Bool = msg_send![main_w, isMiniaturized];
      if miniaturized.as_bool() {
        let _: () = msg_send![main_w, deminiaturize: none];
      }
      let _: () = msg_send![main_w, orderFrontRegardless];
      let _: () = msg_send![side_w, setAnimationBehavior: 2isize];
      let _: () = msg_send![side_w, setIgnoresMouseEvents: Bool::YES];
      let _: () = msg_send![side_w, makeKeyAndOrderFront: none];
    }
    let Some(timer) = start_timer(key, tick_interval(side_w)) else {
      // SAFETY: timer fallback resets mouse handling on the live NSWindow on the main thread
      unsafe {
        let _: () = msg_send![side_w, setIgnoresMouseEvents: Bool::NO];
      }
      return DockGlideOutcome::Immediate;
    };
    let glide = Glide {
      key,
      window: retained,
      timer: Some(timer),
      start: Instant::now(),
      duration: dock_glide_duration_secs(dist),
      from: start_frame,
      to: target_frame,
      resize: dw.abs() >= 1.0 || dh.abs() >= 1.0,
      on_landed: Some(on_landed),
    };
    GLIDES.with_borrow_mut(|list| list.push(glide));
    DockGlideOutcome::Started
  }

  pub fn cancel(key: usize) {
    let removed = GLIDES.with_borrow_mut(|list| {
      let idx = list.iter().position(|g| g.key == key)?;
      Some(list.swap_remove(idx))
    });
    if let Some(mut g) = removed {
      g.stop_timer();
      // SAFETY: restore pointer delivery on the retained NSWindow if the window remains open after cancellation
      let _: () = unsafe { msg_send![&*g.window, setIgnoresMouseEvents: Bool::NO] };
    }
  }
}

fn order(window: &tauri::WebviewWindow, back: bool) {
  let Ok(ns) = window.ns_window() else { return };
  let ns = ns as usize;
  // SAFETY: the window's own NSWindow, messaged on the main thread with nil as the sender
  let _ = window.run_on_main_thread(move || unsafe {
    let w = ns as *mut AnyObject;
    let none: *mut AnyObject = std::ptr::null_mut();
    if back {
      let _: () = msg_send![w, orderBack: none];
    } else {
      let _: () = msg_send![w, orderFront: none];
    }
  });
}

/// The window's webview rendered to a PNG (`WKWebView takeSnapshotWithConfiguration:completionHandler:`), in-process so
/// macOS never asks for Screen Recording permission and a covered background window still renders
#[cfg(feature = "smoke")]
pub async fn screenshot(window: &tauri::WebviewWindow, path: &str) -> Result<(), String> {
  let (tx, rx) = tokio::sync::oneshot::channel();
  window
    .with_webview(move |wv| {
      let tx = std::cell::Cell::new(Some(tx));
      let done = block2::RcBlock::new(move |image: *mut AnyObject, error: *mut AnyObject| {
        let Some(tx) = tx.take() else { return };
        // SAFETY: WebKit invokes the completion handler on the main thread with a live NSImage or NSError
        let _ = tx.send(unsafe { png_of_image(image, error) });
      });
      // SAFETY: `wv.inner()` is the live WKWebView on the main thread; a nil configuration snapshots its full viewport
      unsafe {
        let wk = wv.inner() as *mut AnyObject;
        let none: *const AnyObject = std::ptr::null();
        let _: () = msg_send![wk, takeSnapshotWithConfiguration: none, completionHandler: &*done];
      }
    })
    .map_err(|e| e.to_string())?;
  let png = rx.await.map_err(|_| "the window closed before the snapshot finished".to_owned())??;
  std::fs::write(path, png).map_err(|e| e.to_string())
}

#[cfg(feature = "smoke")]
unsafe fn png_of_image(image: *mut AnyObject, error: *mut AnyObject) -> Result<Vec<u8>, String> {
  if image.is_null() {
    // SAFETY: `error` is a live NSError when non-nil
    let desc: *mut AnyObject = if error.is_null() { std::ptr::null_mut() } else { unsafe { msg_send![error, localizedDescription] } };
    return Err(ns_string(desc).unwrap_or_else(|| "could not snapshot the webview".into()));
  }
  let (Some(rep_cls), Some(dict_cls)) = (AnyClass::get(c"NSBitmapImageRep"), AnyClass::get(c"NSDictionary")) else {
    return Err("AppKit classes missing".into());
  };
  // SAFETY: documented NSImage / NSBitmapImageRep / NSDictionary / NSData messages on the main thread; every pointer and
  // length is checked before reading the byte slice
  unsafe {
    let tiff: *mut AnyObject = msg_send![image, TIFFRepresentation];
    if tiff.is_null() {
      return Err("no TIFF representation".into());
    }
    let rep: *mut AnyObject = msg_send![rep_cls, imageRepWithData: tiff];
    let props: *mut AnyObject = msg_send![dict_cls, dictionary];
    if rep.is_null() || props.is_null() {
      return Err("no bitmap representation".into());
    }
    // NSBitmapImageFileTypePNG = 4
    let png: *mut AnyObject = msg_send![rep, representationUsingType: 4usize, properties: props];
    if png.is_null() {
      return Err("could not encode PNG".into());
    }
    let len: usize = msg_send![png, length];
    let bytes: *const u8 = msg_send![png, bytes];
    if len == 0 || bytes.is_null() {
      return Err("empty PNG".into());
    }
    Ok(std::slice::from_raw_parts(bytes, len).to_vec())
  }
}

fn pasteboard() -> Option<*mut AnyObject> {
  // SAFETY: a documented class message on the class looked up just before; a nil answer is checked
  unsafe {
    let cls = AnyClass::get(c"NSPasteboard")?;
    let pb: *mut AnyObject = msg_send![cls, generalPasteboard];
    (!pb.is_null()).then_some(pb)
  }
}

const PASTEBOARD_STRING: &str = "public.utf8-plain-text";

/// Main thread only
pub fn clipboard_read() -> String {
  let Some(pb) = pasteboard() else { return String::new() };
  // SAFETY: a documented NSPasteboard message on the non-nil general pasteboard; ns_string checks the answer for nil
  unsafe {
    let ty = NSString::from_str(PASTEBOARD_STRING);
    let s: *mut AnyObject = msg_send![pb, stringForType: &*ty];
    ns_string(s).unwrap_or_default()
  }
}

/// A file on the pasteboard as a Finder copy carries one (its file URL); a GIF also as GIF data, for apps that read images
/// rather than files. Main thread only
pub fn clipboard_write_file(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
  let pb = pasteboard().ok_or("no general pasteboard")?;
  let classes = (AnyClass::get(c"NSData"), AnyClass::get(c"NSURL"), AnyClass::get(c"NSPasteboardItem"), AnyClass::get(c"NSArray"));
  let (Some(data_cls), Some(url_cls), Some(item_cls), Some(array_cls)) = classes else { return Err("AppKit classes missing".into()) };
  // SAFETY: documented NSData / NSURL / NSPasteboardItem / NSArray / NSPasteboard messages on the classes looked up above;
  // every answer is checked for nil before it is used, dataWithBytes:length: copies `data` while it is borrowed, and the
  // item made with `new` is released by its Retained once the pasteboard holds it
  unsafe {
    let bytes: *mut AnyObject = msg_send![data_cls, dataWithBytes: data.as_ptr().cast::<std::ffi::c_void>(), length: data.len()];
    let file = NSString::from_str(&path.to_string_lossy());
    let url: *mut AnyObject = msg_send![url_cls, fileURLWithPath: &*file];
    if bytes.is_null() || url.is_null() {
      return Err("could not read the image file".into());
    }
    let url_string: *mut AnyObject = msg_send![url, absoluteString];
    let item: Option<Retained<AnyObject>> = msg_send![item_cls, new];
    let item = item.ok_or("no pasteboard item")?;
    let file_type = NSString::from_str("public.file-url");
    let gif_type = NSString::from_str("com.compuserve.gif");
    let _: Bool = msg_send![&*item, setString: url_string, forType: &*file_type];
    if crate::commands::is_gif(path) {
      let _: Bool = msg_send![&*item, setData: bytes, forType: &*gif_type];
    }
    let items: *mut AnyObject = msg_send![array_cls, arrayWithObject: &*item];
    if items.is_null() {
      return Err("no pasteboard item list".into());
    }
    let _: isize = msg_send![pb, clearContents];
    let written: Bool = msg_send![pb, writeObjects: items];
    if written.as_bool() { Ok(()) } else { Err("the pasteboard refused the image".into()) }
  }
}

fn ns_string(s: *mut AnyObject) -> Option<String> {
  if s.is_null() {
    return None;
  }
  // SAFETY: `s` is a non-nil NSString
  let utf8: *const c_char = unsafe { msg_send![s, UTF8String] };
  // SAFETY: a non-null UTF8String answer is a NUL-terminated C string that lives as long as `s`
  (!utf8.is_null()).then(|| unsafe { CStr::from_ptr(utf8) }.to_string_lossy().into_owned())
}

/// The file paths of the drag in progress (or the last one), from the system's drag pasteboard: WKWebView gives the page
/// a dropped file's name and bytes but not where it lives, which a folder dropped on the session column needs. Main
/// thread only
pub fn drag_paths() -> Vec<String> {
  // SAFETY: documented NSPasteboard / NSArray / NSURL messages; every object is checked for nil before it is messaged
  // further and the index stays below the count
  unsafe {
    let Some(cls) = AnyClass::get(c"NSPasteboard") else { return vec![] };
    let name = NSString::from_str("Apple CFPasteboard drag");
    let pb: *mut AnyObject = msg_send![cls, pasteboardWithName: &*name];
    if pb.is_null() {
      return vec![];
    }
    let items: *mut AnyObject = msg_send![pb, pasteboardItems];
    if items.is_null() {
      return vec![];
    }
    let count: usize = msg_send![items, count];
    let ty = NSString::from_str("public.file-url");
    let Some(url_cls) = AnyClass::get(c"NSURL") else { return vec![] };
    (0..count)
      .filter_map(|i| {
        let item: *mut AnyObject = msg_send![items, objectAtIndex: i];
        let s: *mut AnyObject = msg_send![item, stringForType: &*ty];
        if s.is_null() {
          return None;
        }
        // A file reference URL (file:///.file/id=…) resolves to the file's path through NSURL
        let url: *mut AnyObject = msg_send![url_cls, URLWithString: s];
        if url.is_null() {
          return None;
        }
        let file: *mut AnyObject = msg_send![url, filePathURL];
        let path: *mut AnyObject = msg_send![if file.is_null() { url } else { file }, path];
        ns_string(path)
      })
      .collect()
  }
}

/// An edit action through the responder chain (the focused page, its text field), for menu items with no stock
/// equivalent: pasteAsPlainText:, delete:, startSpeaking:, stopSpeaking:. Main thread only
pub fn send_action(selector: &CStr) {
  // SAFETY: a documented NSApplication message with nil target and sender, which sends the action down the responder chain
  unsafe {
    let Some(cls) = AnyClass::get(c"NSApplication") else { return };
    let app: *mut AnyObject = msg_send![cls, sharedApplication];
    let none: *mut AnyObject = std::ptr::null_mut();
    let _: Bool = msg_send![app, sendAction: Sel::register(selector), to: none, from: none];
  }
}

/// App-wide, so the badge still works after the last chat window closes. Main thread only.
pub fn set_dock_badge(count: usize) {
  // SAFETY: documented NSApplication / NSDockTile messages on the main thread; setBadgeLabel copies its string.
  unsafe {
    let Some(cls) = AnyClass::get(c"NSApplication") else { return };
    let app: *mut AnyObject = msg_send![cls, sharedApplication];
    let tile: *mut AnyObject = msg_send![app, dockTile];
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    let _: () = msg_send![tile, setBadgeLabel: label.as_deref()];
  }
}

/// One informational bounce, never a focus change; AppKit ignores it while the app is active. Main thread only.
pub fn request_attention() {
  // SAFETY: documented NSApplication message; NSInformationalRequest is 10 (NSInteger).
  unsafe {
    let Some(cls) = AnyClass::get(c"NSApplication") else { return };
    let app: *mut AnyObject = msg_send![cls, sharedApplication];
    let _: isize = msg_send![app, requestUserAttention: 10isize];
  }
}

/// Whether the process runs from an app bundle: UNUserNotificationCenter aborts the process without one (a `cargo run`)
pub fn bundled() -> bool {
  // SAFETY: documented NSBundle messages on the class looked up just before; nil answers 0 / nil
  unsafe {
    let Some(cls) = AnyClass::get(c"NSBundle") else { return false };
    let main: *mut AnyObject = msg_send![cls, mainBundle];
    let id: *mut AnyObject = msg_send![main, bundleIdentifier];
    !id.is_null()
  }
}

type OnClick = Box<dyn Fn(String) + Send + Sync>;

pub struct DelegateIvars {
  on_click: OnClick,
}

define_class!(
  // The notification center's delegate: a click brings the session up; a notification that arrives while the app is in
  // front still shows (the user is in another window or another session)
  #[unsafe(super(NSObject))]
  #[name = "AcpiraNotificationDelegate"]
  #[ivars = DelegateIvars]
  struct NotificationDelegate;

  unsafe impl NSObjectProtocol for NotificationDelegate {}

  unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
    #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
    fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, completion: &block2::DynBlock<dyn Fn()>) {
      let id = response.notification().request().identifier().to_string();
      if let Some(session) = session_of_request(&id) {
        (self.ivars().on_click)(session.to_owned());
      }
      completion.call(());
    }

    #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
    fn will_present(
      &self,
      _center: &UNUserNotificationCenter,
      _n: &UNNotification,
      completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
    ) {
      completion.call((UNNotificationPresentationOptions::Banner
        | UNNotificationPresentationOptions::List
        | UNNotificationPresentationOptions::Sound,));
    }
  }
);

pub struct Notifier {
  center: Retained<UNUserNotificationCenter>,
  _delegate: Retained<NotificationDelegate>,
}

// SAFETY: the center and the delegate are only touched on the main thread (the shell dispatches there)
unsafe impl Send for Notifier {}
// SAFETY: as for Send, every use is on the main thread
unsafe impl Sync for Notifier {}

impl Notifier {
  /// None outside an app bundle. Asks for permission once (the system remembers the answer). Main thread only
  pub fn new(on_click: impl Fn(String) + Send + Sync + 'static, log: Log) -> Option<Notifier> {
    if !bundled() {
      log("notifications: not running from an app bundle, system notifications are off");
      return None;
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let delegate = NotificationDelegate::alloc().set_ivars(DelegateIvars { on_click: Box::new(on_click) });
    // SAFETY: NSObject's init on the freshly allocated delegate whose ivars were just set
    let delegate: Retained<NotificationDelegate> = unsafe { msg_send![super(delegate), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let l = log.clone();
    let done = block2::RcBlock::new(move |granted: Bool, _err: *mut objc2_foundation::NSError| {
      if !granted.as_bool() {
        l("notifications: permission not granted");
      }
    });
    center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &done);
    Some(Notifier { center, _delegate: delegate })
  }

  /// `session`: clicking brings it up; None for a plain message (a toast with no window open). Main thread only
  pub fn show(&self, title: &str, body: &str, session: Option<&str>) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let id = match session {
      Some(s) => format!("session:{s}:{unique}"),
      None => format!("toast:{unique}"),
    };
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &content, None);
    self.center.addNotificationRequest_withCompletionHandler(&request, None);
  }
}
