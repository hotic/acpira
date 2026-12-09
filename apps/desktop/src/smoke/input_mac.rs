//! Quartz global input in display points, with no event targeted to an app or document.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use tauri::{EventId, Listener, WebviewWindow};

use super::input::{ActionKind, Button, Modifier, key_name, modifiers};

const NO_ACCESS: &str = "macOS Accessibility permission not granted for CGEventPost";
const HID_EVENT_TAP: u32 = 0;
const CLICK_STATE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
  x: f64,
  y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
  fn AXIsProcessTrusted() -> bool;
  fn CGEventSourceCreate(state: i32) -> *mut c_void;
  fn CGEventCreateMouseEvent(source: *mut c_void, kind: u32, at: Point, button: u32) -> *mut c_void;
  fn CGEventCreateKeyboardEvent(source: *mut c_void, key: u16, down: bool) -> *mut c_void;
  #[expect(clashing_extern_declarations, reason = "mac.rs has a private opaque CGEvent type; both pointer declarations have the same ABI")]
  fn CGEventCreateScrollWheelEvent2(source: *const c_void, units: u32, wheels: u32, wheel1: i32, wheel2: i32, wheel3: i32) -> *mut c_void;
  #[expect(clashing_extern_declarations, reason = "mac.rs has a private opaque CGEvent type; both pointer declarations have the same ABI")]
  fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
  fn CGEventSetFlags(event: *mut c_void, flags: u64);
  fn CGEventSetLocation(event: *mut c_void, at: Point);
  fn CGEventKeyboardSetUnicodeString(event: *mut c_void, length: usize, text: *const u16);
  fn CGEventPost(tap: u32, event: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
  fn CFRelease(object: *const c_void);
}

struct Owned(*mut c_void);

impl Drop for Owned {
  fn drop(&mut self) {
    if !self.0.is_null() {
      // SAFETY: the create-rule object has not been released yet.
      unsafe { CFRelease(self.0) };
    }
  }
}

pub(super) fn trusted() -> bool {
  // SAFETY: this non-prompting query takes no arguments.
  unsafe { AXIsProcessTrusted() }
}

pub(super) fn check(_window: &WebviewWindow) -> Result<&'static str, String> {
  if trusted() { Ok("quartz-cgeventpost") } else { Err(NO_ACCESS.into()) }
}

pub(super) struct Target {
  window: WebviewWindow,
  events: Vec<EventId>,
  origin: Arc<Mutex<(f64, f64)>>,
  lost_focus: Arc<AtomicBool>,
}

impl Drop for Target {
  fn drop(&mut self) {
    for id in &self.events {
      self.window.unlisten(*id);
    }
  }
}

pub(super) fn target(window: &WebviewWindow) -> Result<Target, String> {
  let origin = Arc::new(Mutex::new(super::env::screen_origin(window)?));
  let lost_focus = Arc::new(AtomicBool::new(false));
  let mut events = Vec::with_capacity(4);
  for name in ["tauri://move", "tauri://scale-change"] {
    let (origin, window_copy) = (origin.clone(), window.clone());
    events.push(window.listen(name, move |_| {
      // Window events run on the main thread. Never ask AppKit from the scheduler, even when the page stalls.
      if let Ok(pt) = super::env::screen_origin(&window_copy) {
        *origin.lock() = pt;
      }
    }));
  }
  for name in ["tauri://blur", "tauri://destroyed"] {
    let lost = lost_focus.clone();
    events.push(window.listen(name, move |_| lost.store(true, Ordering::Relaxed)));
  }
  Ok(Target { window: window.clone(), events, origin, lost_focus })
}

pub(super) struct Driver {
  target: Target,
  source: Owned,
}

impl Driver {
  pub(super) fn new(target: Target) -> Result<Self, String> {
    if !trusted() {
      return Err(NO_ACCESS.into());
    }
    // SAFETY: plain create call; a private source isolates modifier state from the human keyboard.
    let source = Owned(unsafe { CGEventSourceCreate(-1) });
    if source.0.is_null() {
      return Err("could not create a Quartz event source".into());
    }
    Ok(Self { target, source })
  }

  pub(super) fn screen_point(&mut self, (x, y): (f64, f64)) -> Result<(f64, f64), String> {
    let (left, top) = *self.target.origin.lock();
    Ok((left + x, top + y))
  }

  pub(super) fn dispatch(&mut self, action: &ActionKind, screen: Option<(f64, f64)>, held: Option<Button>) -> Result<(), String> {
    if self.target.lost_focus.load(Ordering::Relaxed) {
      return Err("the test window lost focus".into());
    }
    let point = || screen.ok_or_else(|| "missing screen coordinates".to_owned());
    match action {
      ActionKind::MouseMove { .. } if held.is_none() => self.mouse(5, Button::Left, point()?),
      ActionKind::MouseMove { .. } | ActionKind::MouseDrag { .. } => match held {
        Some(button) => self.mouse(if button == Button::Left { 6 } else { 7 }, button, point()?),
        None => Err("no mouse button is held".into()),
      },
      ActionKind::MouseDown { button, .. } if held.is_none() => self.mouse(if *button == Button::Left { 1 } else { 3 }, *button, point()?),
      ActionKind::MouseDown { .. } => Err("the previous mouse button is still held".into()),
      ActionKind::MouseUp { button, .. } => self.release(*button, point()?),
      ActionKind::Wheel { lines, .. } => {
        let (x, y) = point()?;
        let (kind, button) = match held {
          Some(Button::Left) => (6, Button::Left),
          Some(Button::Right) => (7, Button::Right),
          None => (5, Button::Left),
        };
        self.mouse(kind, button, (x, y))?;
        // SAFETY: line-unit wheel with one axis on the live source, or a null event on allocation failure.
        let scroll = Owned(unsafe { CGEventCreateScrollWheelEvent2(self.source.0, 1, 1, *lines, 0, 0) });
        if scroll.0.is_null() {
          return Err("could not create a Quartz wheel event".into());
        }
        // SAFETY: live event. Set the location so AppKit sees the pointer over the scroll target.
        unsafe { CGEventSetLocation(scroll.0, Point { x, y }) };
        post(&scroll)
      }
      ActionKind::KeyText { text } => {
        for c in text.chars() {
          let mut units = [0u16; 2];
          match c {
            '\n' | '\r' => self.key(0x24, 0, &[])?,
            '\t' => self.key(0x30, 0, &[])?,
            _ => self.key(0, 0, c.encode_utf16(&mut units))?,
          }
        }
        Ok(())
      }
      ActionKind::KeyPress { key, modifiers: mods } => {
        let flags = modifiers(mods)?.into_iter().fold(0, |flags, m| {
          flags
            | match m {
              Modifier::Shift => 1 << 17,
              Modifier::Control => 1 << 18,
              Modifier::Alt => 1 << 19,
              Modifier::Meta => 1 << 20,
            }
        });
        let code = key_code(&key_name(key)).ok_or_else(|| format!("unknown key {key:?}"))?;
        self.key(code, flags, &[])
      }
    }
  }

  pub(super) fn release(&mut self, button: Button, point: (f64, f64)) -> Result<(), String> {
    self.mouse(if button == Button::Left { 2 } else { 4 }, button, point)
  }

  fn mouse(&self, kind: u32, button: Button, (x, y): (f64, f64)) -> Result<(), String> {
    // SAFETY: create-rule event on the live source, in Quartz top-left display coordinates.
    let event = Owned(unsafe { CGEventCreateMouseEvent(self.source.0, kind, Point { x, y }, u32::from(button == Button::Right)) });
    if !event.0.is_null() && kind != 5 {
      // SAFETY: the event is live and CLICK_STATE is the documented integer field.
      unsafe { CGEventSetIntegerValueField(event.0, CLICK_STATE, 1) };
    }
    post(&event)
  }

  fn key(&self, key: u16, flags: u64, text: &[u16]) -> Result<(), String> {
    let event = |down| -> Result<Owned, String> {
      // SAFETY: the source is live; any UTF-16 payload remains valid for the call and is copied by Quartz.
      unsafe {
        let event = Owned(CGEventCreateKeyboardEvent(self.source.0, key, down));
        if event.0.is_null() {
          return Err("could not create a Quartz keyboard event".into());
        }
        CGEventSetFlags(event.0, flags);
        if !text.is_empty() {
          CGEventKeyboardSetUnicodeString(event.0, text.len(), text.as_ptr());
        }
        Ok(event)
      }
    };
    let (down, up) = (event(true)?, event(false)?);
    post(&down)?;
    post(&up)
  }
}

fn post(event: &Owned) -> Result<(), String> {
  if event.0.is_null() {
    return Err("could not create a Quartz input event".into());
  }
  // SAFETY: the event stays alive across the synchronous enqueue at the global HID event tap.
  unsafe { CGEventPost(HID_EVENT_TAP, event.0) };
  Ok(())
}

fn key_code(key: &str) -> Option<u16> {
  Some(match key {
    "enter" => 0x24,
    "tab" => 0x30,
    "space" => 0x31,
    "backspace" => 0x33,
    "escape" => 0x35,
    "delete" => 0x75,
    "home" => 0x73,
    "end" => 0x77,
    "pageup" => 0x74,
    "pagedown" => 0x79,
    "left" => 0x7b,
    "right" => 0x7c,
    "down" => 0x7d,
    "up" => 0x7e,
    _ => {
      const F: [u16; 12] = [0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f];
      if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<usize>().ok()) {
        return F.get(n.checked_sub(1)?).copied();
      }
      const ANSI: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
      let mut chars = key.chars();
      let (Some(c), None) = (chars.next(), chars.next()) else { return None };
      u16::try_from(ANSI.chars().position(|k| k == c && k != '\0')?).ok()?
    }
  })
}
