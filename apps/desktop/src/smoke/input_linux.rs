//! X11 global input through xdotool's libxdo (XTEST); no process launch per sample.

use std::ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::null_mut;

use gtk::{glib::translate::ToGlibPtr, prelude::*};
use tauri::WebviewWindow;

use super::input::{ActionKind, Button, Modifier, key_name, modifiers};

#[link(name = "gdk-3")]
unsafe extern "C" {
  fn gdk_x11_window_get_xid(window: *mut gtk::gdk::ffi::GdkWindow) -> c_ulong;
}

#[link(name = "dl")]
unsafe extern "C" {
  fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
  fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
  fn dlclose(handle: *mut c_void) -> c_int;
}

struct Library(*mut c_void);

impl Drop for Library {
  fn drop(&mut self) {
    if !self.0.is_null() {
      // SAFETY: the handle belongs to this instance and has no remaining callers.
      unsafe { dlclose(self.0) };
    }
  }
}

macro_rules! load_api {
  ($api:ident, $library:literal; $($name:ident($($arg:ty),*) -> $ret:ty $(= $symbol:literal)?;)+) => {
    struct $api {
      $($name: unsafe extern "C" fn($($arg),*) -> $ret,)+
      _library: Library,
    }

    impl $api {
      fn load() -> Result<Self, String> {
        // SAFETY: the ABI-versioned library name is NUL-terminated; RTLD_NOW resolves dependencies up front.
        let library = Library(unsafe { dlopen(concat!($library, "\0").as_ptr().cast(), 2) });
        if library.0.is_null() {
          return Err(concat!("X11 input requires ", $library).into());
        }
        $(let $name = {
          let symbol = load_api!(@symbol $name $(= $symbol)?);
          // SAFETY: the library stays open and the symbol name is NUL-terminated.
          let p = unsafe { dlsym(library.0, symbol.as_ptr().cast()) };
          if p.is_null() {
            return Err(format!("{} does not export {}", $library, symbol.trim_end_matches('\0')));
          }
          // SAFETY: each symbol has the C signature listed in the ABI's headers; the handle is kept alive below.
          unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) -> $ret>(p) }
        };)+
        Ok(Self { $($name,)+ _library: library })
      }
    }
  };
  (@symbol $name:ident) => { concat!(stringify!($name), "\0") };
  (@symbol $name:ident = $symbol:literal) => { concat!($symbol, "\0") };
}

type Xdo = *mut c_void;
type Xid = c_ulong;

load_api! {
  Api, "libxdo.so.3";
  xdo_new(*const c_char) -> Xdo;
  xdo_free(Xdo) -> ();
  xdo_get_focused_window(Xdo, *mut Xid) -> c_int;
  xdo_get_focused_window_sane(Xdo, *mut Xid) -> c_int;
  xdo_get_window_location(Xdo, Xid, *mut c_int, *mut c_int, *mut *mut c_void) -> c_int;
  xdo_move_mouse(Xdo, c_int, c_int, c_int) -> c_int;
  xdo_mouse_down(Xdo, Xid, c_int) -> c_int;
  xdo_mouse_up(Xdo, Xid, c_int) -> c_int;
  xdo_send_keysequence_window(Xdo, Xid, *const c_char, c_uint) -> c_int;
}

type Display = *mut c_void;

load_api! {
  X11, "libX11.so.6";
  open_display(*const c_char) -> Display = "XOpenDisplay";
  close_display(Display) -> c_int = "XCloseDisplay";
}

load_api! {
  Xtst, "libXtst.so.6";
  query_extension(Display, *mut c_int, *mut c_int, *mut c_int, *mut c_int) -> c_int = "XTestQueryExtension";
}

fn probe_xtest(display_name: &std::ffi::CStr) -> Result<(), String> {
  let x11 = X11::load()?;
  let xtst = Xtst::load()?;
  // SAFETY: the display name is NUL-terminated and both library handles remain live across these calls.
  let display = unsafe { (x11.open_display)(display_name.as_ptr()) };
  if display.is_null() {
    return Err("Xlib could not connect to the test display".into());
  }
  let (mut event_base, mut error_base, mut major, mut minor) = (0, 0, 0, 0);
  // SAFETY: the private display connection and all four output pointers are live; close the connection exactly once.
  let available = unsafe {
    let available = (xtst.query_extension)(display, &mut event_base, &mut error_base, &mut major, &mut minor);
    (x11.close_display)(display);
    available != 0
  };
  if available { Ok(()) } else { Err("the X11 server does not expose XTEST".into()) }
}

pub(super) fn check(window: &WebviewWindow) -> Result<&'static str, String> {
  let target = target(window)?;
  // The environment check probes the extension, not just the presence of a binary on PATH.
  Driver::new(target)?;
  Ok("x11-xtest-libxdo")
}

pub(super) struct Target {
  display: CString,
  screen: i32,
  xid: Xid,
  scale: f64,
  offset: (f64, f64),
}

pub(super) fn target(window: &WebviewWindow) -> Result<Target, String> {
  let widget = window.gtk_window().map_err(|e| e.to_string())?;
  let gdk = widget.window().ok_or("the GTK window is not realized")?;
  let display = gdk.display();
  if display.type_().name() != "GdkX11Display" {
    return Err("Wayland does not expose XTEST global input; use a native X11 test session".into());
  }
  if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland") && !is_xvfb(&display.name()) {
    return Err("XWayland does not qualify for global input; use a native X11 test session".into());
  }
  let name = display.name();
  // SAFETY: the realized window belongs to GDK's X11 backend, as checked above.
  let xid = unsafe { gdk_x11_window_get_xid(gdk.to_glib_none().0) };
  if xid == 0 {
    return Err("could not resolve the GTK window's XID".into());
  }
  let screen = name.split_once(':').and_then(|(_, s)| s.split_once('.')).and_then(|(_, s)| s.parse().ok()).unwrap_or(0);
  let scale = f64::from(gdk.scale_factor());
  let (_, gx, gy) = gdk.origin();
  let (cx, cy) = super::env::screen_origin(window)?;
  let offset = (cx - f64::from(gx) * scale, cy - f64::from(gy) * scale);
  Ok(Target { display: CString::new(name.as_str()).map_err(|e| e.to_string())?, screen, xid, scale, offset })
}

pub(super) fn is_xvfb(display: &str) -> bool {
  let Some((host, number)) = display.rsplit_once(':') else { return false };
  if !matches!(host, "" | "unix" | "localhost") {
    return false;
  }
  let label = format!(":{}", number.split('.').next().unwrap_or(number));
  let Ok(processes) = std::fs::read_dir("/proc") else { return false };
  processes.flatten().filter(|entry| entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit)).any(|entry| {
    let Ok(cmd) = std::fs::read(entry.path().join("cmdline")) else { return false };
    let mut args = cmd.split(|b| *b == 0);
    let xvfb = args.next().and_then(|exe| exe.rsplit(|b| *b == b'/').next()) == Some(b"Xvfb");
    xvfb && args.any(|arg| arg == label.as_bytes())
  })
}

pub(super) struct Driver {
  api: Api,
  context: Xdo,
  target: Target,
}

impl Drop for Driver {
  fn drop(&mut self) {
    // SAFETY: releases the one Xlib connection this thread opened with xdo_new.
    unsafe { (self.api.xdo_free)(self.context) };
  }
}

// Passing XID zero to libxdo requests global XTEST events, rather than XSendEvent to a chosen window.
const CURRENT: Xid = 0;

impl Driver {
  pub(super) fn new(target: Target) -> Result<Self, String> {
    let api = Api::load()?;
    // Ubuntu 24.04's libxdo never sets its feature bit. The pointer and global key/button paths do not read it.
    probe_xtest(&target.display)?;
    // SAFETY: a live, NUL-terminated display name. The connection stays on this thread.
    let context = unsafe { (api.xdo_new)(target.display.as_ptr()) };
    if context.is_null() {
      return Err("libxdo could not connect to the test display".into());
    }
    Ok(Self { api, context, target })
  }

  pub(super) fn screen_point(&mut self, (x, y): (f64, f64)) -> Result<(f64, f64), String> {
    let (mut left, mut top) = (0, 0);
    // SAFETY: live connection with stack outputs; the optional screen output is unused.
    status(unsafe { (self.api.xdo_get_window_location)(self.context, self.target.xid, &mut left, &mut top, null_mut()) })?;
    let t = &self.target;
    Ok(((f64::from(left) + t.offset.0 + x * t.scale).round(), (f64::from(top) + t.offset.1 + y * t.scale).round()))
  }

  pub(super) fn dispatch(&mut self, action: &ActionKind, screen: Option<(f64, f64)>, held: Option<Button>) -> Result<(), String> {
    let mut focused = 0;
    // SAFETY: live connection and stack output. Look up the client ancestor only when focus is on a child.
    unsafe {
      status((self.api.xdo_get_focused_window)(self.context, &mut focused))?;
      if focused > 1 && focused != self.target.xid {
        status((self.api.xdo_get_focused_window_sane)(self.context, &mut focused))?;
      }
    }
    if focused != self.target.xid {
      return Err("the X11 test window is no longer focused".into());
    }
    if matches!(action, ActionKind::MouseDrag { .. }) && held.is_none() {
      return Err("no mouse button is held".into());
    }
    if matches!(action, ActionKind::MouseDown { .. }) && held.is_some() {
      return Err("the previous mouse button is still held".into());
    }
    if let Some((x, y)) = screen {
      // SAFETY: live connection, physical root-window pixel coordinates on the target's X screen.
      status(unsafe { (self.api.xdo_move_mouse)(self.context, x as i32, y as i32, self.target.screen) })?;
    }
    // SAFETY: all calls use the live connection on its owning thread. C strings are alive across each call.
    status(unsafe {
      match action {
        ActionKind::MouseMove { .. } | ActionKind::MouseDrag { .. } => 0,
        ActionKind::MouseDown { button, .. } => (self.api.xdo_mouse_down)(self.context, CURRENT, button_number(*button)),
        ActionKind::MouseUp { button, .. } => (self.api.xdo_mouse_up)(self.context, CURRENT, button_number(*button)),
        ActionKind::Wheel { lines, .. } => {
          let button = if *lines > 0 { 4 } else { 5 };
          // libxdo's click helper sleeps between press and release, even when repeat delay is zero.
          for _ in 0..lines.unsigned_abs() {
            status((self.api.xdo_mouse_down)(self.context, CURRENT, button))?;
            status((self.api.xdo_mouse_up)(self.context, CURRENT, button))?;
          }
          0
        }
        ActionKind::KeyText { text } => {
          // Use Unicode keysyms rather than xdo_enter_text_window, which changes the entire process's C locale.
          for c in text.chars() {
            let name = match c {
              '\n' | '\r' => CString::from(c"Return"),
              '\t' => CString::from(c"Tab"),
              _ => CString::new(format!("U{:04X}", u32::from(c))).map_err(|e| e.to_string())?,
            };
            status((self.api.xdo_send_keysequence_window)(self.context, CURRENT, name.as_ptr(), 0))?;
          }
          0
        }
        ActionKind::KeyPress { key, modifiers: mods } => {
          let key = key_sequence(key, mods)?;
          (self.api.xdo_send_keysequence_window)(self.context, CURRENT, key.as_ptr(), 0)
        }
      }
    })
  }

  pub(super) fn release(&mut self, button: Button, _point: (f64, f64)) -> Result<(), String> {
    // SAFETY: live connection; balances the successful XTEST press even if the test window has lost focus.
    status(unsafe { (self.api.xdo_mouse_up)(self.context, CURRENT, button_number(button)) })
  }
}

fn button_number(button: Button) -> c_int {
  if button == Button::Left { 1 } else { 3 }
}

fn key_sequence(key: &str, mods: &[String]) -> Result<CString, String> {
  let normalized = key_name(key);
  let name = match normalized.as_str() {
    "enter" => "Return",
    "tab" => "Tab",
    "space" => "space",
    "backspace" => "BackSpace",
    "escape" => "Escape",
    "delete" => "Delete",
    "insert" => "Insert",
    "home" => "Home",
    "end" => "End",
    "pageup" => "Page_Up",
    "pagedown" => "Page_Down",
    "left" => "Left",
    "right" => "Right",
    "up" => "Up",
    "down" => "Down",
    s if s.len() == 1 && s.bytes().all(|b| b.is_ascii_alphanumeric()) => s,
    s if s.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n)) => {
      return combo(&s.to_ascii_uppercase(), mods);
    }
    _ => return Err(format!("unknown key {key:?}")),
  };
  combo(name, mods)
}

fn combo(key: &str, mods: &[String]) -> Result<CString, String> {
  let mut names: Vec<_> = modifiers(mods)?
    .into_iter()
    .map(|m| match m {
      Modifier::Shift => "Shift_L",
      Modifier::Control => "Control_L",
      Modifier::Alt => "Alt_L",
      Modifier::Meta => "Super_L",
    })
    .collect();
  names.push(key);
  CString::new(names.join("+")).map_err(|e| e.to_string())
}

fn status(code: c_int) -> Result<(), String> {
  if code == 0 { Ok(()) } else { Err(format!("XTEST/libxdo request failed ({code})")) }
}
