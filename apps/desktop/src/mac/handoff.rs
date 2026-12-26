use objc2::msg_send;
use objc2::runtime::AnyObject;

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
