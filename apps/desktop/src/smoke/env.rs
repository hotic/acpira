//! Environment facts and the steady host clock shared by input, bridge and presentation capture.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tauri::WebviewWindow;

use super::{on_main, trace};

#[cfg(target_os = "linux")]
use super::input_linux as input;
#[cfg(target_os = "macos")]
use super::input_mac as input;
#[cfg(windows)]
use super::input_win as input;

static EPOCH: OnceLock<Instant> = OnceLock::new();

pub(super) fn init_clock() {
  EPOCH.get_or_init(Instant::now);
}

pub(super) fn host_ms() -> f64 {
  ms_at(Instant::now())
}

pub(super) fn ms_at(time: Instant) -> f64 {
  time.saturating_duration_since(*EPOCH.get_or_init(|| time)).as_secs_f64() * 1000.0
}

/// Points on Quartz, physical desktop pixels on Win32 and X11. Wayland withholds global positions.
pub(super) fn screen_origin(window: &WebviewWindow) -> Result<(f64, f64), String> {
  #[cfg(target_os = "linux")]
  if linux::native_wayland(window) {
    return Err("Wayland has no global content origin".into());
  }
  let p = window.inner_position().map_err(|e| e.to_string())?;
  #[cfg(target_os = "macos")]
  {
    // Tao multiplies AppKit's global content origin by the *window's* backing scale, even on mixed-DPI desktops.
    // Reverse that conversion before handing Quartz a top-left display point. Local logical coordinates are already points.
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    Ok((f64::from(p.x) / scale, f64::from(p.y) / scale))
  }
  #[cfg(not(target_os = "macos"))]
  Ok((f64::from(p.x), f64::from(p.y)))
}

pub(super) fn occluded(window: &WebviewWindow) -> Option<bool> {
  if !window.is_visible().ok()? || window.is_minimized().ok()? {
    return Some(true);
  }
  #[cfg(target_os = "macos")]
  return mac::occluded(window);
  #[cfg(windows)]
  return win::occluded(window);
  #[cfg(target_os = "linux")]
  return linux::occluded(window);
}

fn bounds(window: &WebviewWindow) -> Value {
  let physical = window.inner_size().ok();
  let scale = window.scale_factor().ok();
  let logical = physical.zip(scale).map(|(p, s)| p.to_logical::<f64>(s));
  json!({
    "label": window.label(), "visible": window.is_visible().unwrap_or(false), "focused": window.is_focused().unwrap_or(false),
    "occluded": occluded(window), "scaleFactor": scale,
    "innerLogical": logical.map(|s| json!({ "width": s.width, "height": s.height })),
    "innerPhysical": physical.map(|s| json!({ "width": s.width, "height": s.height })),
    "contentScreenOrigin": screen_origin(window).ok().map(|(x,y)| json!({ "x": x, "y": y })),
  })
}

pub(super) async fn foreground(window: WebviewWindow) -> Result<Value, String> {
  let w = window.clone();
  on_main(move || {
    w.show().map_err(|e| e.to_string())?;
    w.unminimize().map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    mac::activate(&w)?;
    #[cfg(windows)]
    win::activate(&w)?;
    #[cfg(target_os = "linux")]
    linux::activate(&w)?;
    w.set_focus().map_err(|e| e.to_string())
  })
  .await
  .ok_or("the app is quitting")??;
  let until = Instant::now() + Duration::from_millis(600);
  // The window manager may acknowledge the activation in a later event-loop turn.
  loop {
    let w = window.clone();
    let state = on_main(move || bounds(&w)).await.ok_or("the app is quitting")?;
    if state["focused"] == true && state["visible"] == true || Instant::now() >= until {
      return Ok(json!({ "focused": state["focused"], "visible": state["visible"], "screenOrigin": state["contentScreenOrigin"],
        "innerSize": state["innerLogical"], "scaleFactor": state["scaleFactor"] }));
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

pub(super) async fn info(window: WebviewWindow) -> Result<Value, String> {
  #[cfg(target_os = "linux")]
  use linux as platform;
  #[cfg(target_os = "macos")]
  use mac as platform;
  #[cfg(windows)]
  use win as platform;

  let w = window.clone();
  let main = on_main(move || {
    let (refresh, source) = trace::refresh(&w);
    let (input, detail) = match input::check(&w) {
      Ok(detail) => (true, detail.to_owned()),
      Err(detail) => (false, detail),
    };
    let native_trace = trace::available(&w);
    let (display_server, composited) = platform::display_server(&w);
    #[cfg(target_os = "macos")]
    let trusted = Some(input::trusted());
    #[cfg(not(target_os = "macos"))]
    let trusted: Option<bool> = None;
    json!({ "platform": std::env::consts::OS, "arch": std::env::consts::ARCH,
      "cpuCount": std::thread::available_parallelism().ok().map(usize::from), "webviewEngine": platform::ENGINE,
      "displayServer": display_server, "composited": composited, "background": crate::app::app().background,
      "window": bounds(&w), "display": { "refreshHz": refresh, "actualHzSource": source },
      "capabilities": { "globalInput": input, "globalInputDetail": detail, "accessibilityTrusted": trusted,
        "screenshot": platform::can_capture(&w), "nativeTrace": native_trace, "nativeTraceKind": trace::KIND,
      },
    })
  })
  .await
  .ok_or("the app is quitting")?;
  let (os, gpu, power) =
    tokio::task::spawn_blocking(|| (platform::os_version(), platform::gpu(), platform::power())).await.map_err(|e| e.to_string())?;
  let version = platform::webview_version(window).await;
  let mut out = main;
  out["osVersion"] = json!(os);
  out["gpu"] = json!(gpu);
  out["power"] = power;
  out["webviewVersion"] = json!(version);
  out["hostMonotonicMs"] = json!(host_ms());
  Ok(out)
}

#[cfg(unix)]
fn output(cmd: &str, args: &[&str]) -> Option<String> {
  let out = std::process::Command::new(cmd).args(args).output().ok()?;
  let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
  (out.status.success() && !text.is_empty()).then_some(text)
}

#[cfg(target_os = "macos")]
mod mac {
  use objc2::msg_send;
  use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
  use objc2_foundation::{NSProcessInfo, NSString};
  use serde_json::{Value, json};
  use tauri::WebviewWindow;

  pub(super) const ENGINE: &str = "wkwebview";

  pub(super) fn activate(window: &WebviewWindow) -> Result<(), String> {
    let ns = window.ns_window().map_err(|e| e.to_string())? as *mut AnyObject;
    let class = AnyClass::get(c"NSApplication").ok_or("NSApplication is unavailable")?;
    // SAFETY: documented AppKit calls on the main thread; ns is the live target NSWindow.
    unsafe {
      let app: *mut AnyObject = msg_send![class, sharedApplication];
      let _: () = msg_send![app, unhide: std::ptr::null::<AnyObject>()];
      let _: () = msg_send![app, activate];
      let _: () = msg_send![ns, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
    }
    Ok(())
  }

  pub(super) fn occluded(window: &WebviewWindow) -> Option<bool> {
    let ns = window.ns_window().ok()? as *mut AnyObject;
    // SAFETY: NSWindowOcclusionState is an NSUInteger on the main thread's live window.
    let state: usize = unsafe { msg_send![ns, occlusionState] };
    Some(state & (1 << 1) == 0)
  }

  pub(super) fn display_server(_window: &WebviewWindow) -> (&'static str, Option<bool>) {
    ("quartz", Some(true))
  }

  pub(super) fn can_capture(window: &WebviewWindow) -> bool {
    window.ns_window().is_ok()
  }

  pub(super) async fn webview_version(_window: WebviewWindow) -> Option<String> {
    super::on_main(|| {
      let class = AnyClass::get(c"NSBundle")?;
      // SAFETY: normal NSBundle access on the main thread; WebKit defines CFBundleVersion as an NSString.
      unsafe {
        let bundle: *mut AnyObject = msg_send![class, bundleWithIdentifier: &*NSString::from_str("com.apple.WebKit")];
        let version: Option<objc2::rc::Retained<NSString>> =
          msg_send![bundle, objectForInfoDictionaryKey: &*NSString::from_str("CFBundleVersion")];
        version.map(|s| s.to_string())
      }
    })
    .await
    .flatten()
  }

  pub(super) fn os_version() -> Option<String> {
    super::output("sw_vers", &["-productVersion"])
  }

  pub(super) fn gpu() -> Option<String> {
    let raw = super::output("system_profiler", &["-timeout", "3", "-json", "SPDisplaysDataType"])?;
    let data: Value = serde_json::from_str(&raw).ok()?;
    let cards: Vec<_> =
      data["SPDisplaysDataType"].as_array()?.iter().filter_map(|card| card["sppci_model"].as_str().or(card["_name"].as_str())).collect();
    (!cards.is_empty()).then(|| cards.join(", "))
  }

  pub(super) fn power() -> Value {
    let source = super::output("pmset", &["-g", "batt"]).map(|text| {
      let line = text.lines().next().unwrap_or_default();
      if line.contains("AC Power") {
        "ac"
      } else if line.contains("Battery Power") {
        "battery"
      } else {
        "unknown"
      }
    });
    let info = NSProcessInfo::processInfo();
    // SAFETY: query the selector before requesting the documented BOOL on NSProcessInfo.
    let low = unsafe {
      let has: Bool = msg_send![&*info, respondsToSelector: Sel::register(c"isLowPowerModeEnabled")];
      has.as_bool().then(|| {
        let enabled: Bool = msg_send![&*info, isLowPowerModeEnabled];
        enabled.as_bool()
      })
    };
    json!({ "source": source.unwrap_or("unknown"), "lowPowerMode": low })
  }
}

#[cfg(windows)]
mod win {
  use serde_json::{Value, json};
  use tauri::WebviewWindow;
  use windows::Win32::Foundation::{POINT, RECT};
  use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
  use windows::Win32::Graphics::Gdi::{ClientToScreen, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW};
  use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
  use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetClientRect, SetForegroundWindow, WindowFromPoint};
  use windows::core::{PCWSTR, PWSTR};

  pub(super) const ENGINE: &str = "webview2";

  pub(super) fn activate(window: &WebviewWindow) -> Result<(), String> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    // SAFETY: a live window handle. Windows may refuse activation; the caller reads the actual focus afterwards.
    let _ = unsafe { SetForegroundWindow(hwnd) };
    Ok(())
  }

  pub(super) fn occluded(window: &WebviewWindow) -> Option<bool> {
    let hwnd = window.hwnd().ok()?;
    let mut mask = 0u32;
    // SAFETY: the cloak attribute writes a DWORD to a live output buffer.
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut mask).cast(), size_of::<u32>() as u32) }.ok()?;
    if mask != 0 {
      return Some(true);
    }
    let (mut rect, mut origin) = (RECT::default(), POINT::default());
    // SAFETY: the living HWND and output structs remain valid for the geometry queries.
    unsafe {
      GetClientRect(hwnd, &mut rect).ok()?;
      if !ClientToScreen(hwnd, &mut origin).as_bool() {
        return None;
      }
    }
    // A sparse input hit test at the center and four inset corners detects overlap by ordinary windows.
    let hits = [(5, 5), (1, 1), (9, 1), (1, 9), (9, 9)].into_iter().all(|(x, y)| {
      let p = POINT { x: origin.x + rect.right * x / 10, y: origin.y + rect.bottom * y / 10 };
      // SAFETY: point and handle are passed by value. GetAncestor resolves WebView2's child HWND to its top-level owner.
      unsafe {
        let under = WindowFromPoint(p);
        under == hwnd || (!under.0.is_null() && GetAncestor(under, GA_ROOT) == hwnd)
      }
    });
    Some(!hits)
  }

  pub(super) fn display_server(_window: &WebviewWindow) -> (&'static str, Option<bool>) {
    if super::input::session_id().is_some_and(|id| id != 0) {
      ("win32-interactive", super::input::interactive())
    } else {
      ("win32-session0", None)
    }
  }

  pub(super) fn can_capture(window: &WebviewWindow) -> bool {
    window.hwnd().is_ok()
  }

  pub(super) async fn webview_version(window: WebviewWindow) -> Option<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
      .with_webview(move |wv| {
        let mut version = PWSTR::null();
        // SAFETY: COM on the webview's STA; BrowserVersionString returns a CoTaskMemAlloc string.
        let found = unsafe { wv.environment().BrowserVersionString(&mut version) }.is_ok() && !version.is_null();
        let _ = tx.send(found.then(|| webview2_com::take_pwstr(version)));
      })
      .ok()?;
    rx.await.ok().flatten()
  }

  pub(super) fn os_version() -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("cmd.exe").args(["/D", "/C", "ver"]).creation_flags(0x0800_0000).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
  }

  pub(super) fn gpu() -> Option<String> {
    let mut devices = Vec::new();
    for i in 0..16 {
      let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
      // SAFETY: a null name enumerates adapters; the initialized struct outlives the call.
      if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut device, 0) }.as_bool() {
        break;
      }
      if device.StateFlags.contains(DISPLAY_DEVICE_ACTIVE) {
        let name = String::from_utf16_lossy(device.DeviceString.split(|&c| c == 0).next().unwrap_or_default());
        if !name.is_empty() && !devices.contains(&name) {
          devices.push(name);
        }
      }
    }
    (!devices.is_empty()).then(|| devices.join(", "))
  }

  pub(super) fn power() -> Value {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: a live output struct of the documented type.
    let ok = unsafe { GetSystemPowerStatus(&mut status) }.is_ok();
    let source = if ok {
      match status.ACLineStatus {
        1 => "ac",
        0 => "battery",
        _ => "unknown",
      }
    } else {
      "unknown"
    };
    json!({ "source": source, "lowPowerMode": ok.then_some(status.SystemStatusFlag == 1) })
  }
}

#[cfg(target_os = "linux")]
mod linux {
  use gtk::prelude::*;
  use serde_json::{Value, json};
  use tauri::WebviewWindow;

  pub(super) const ENGINE: &str = "webkitgtk";

  pub(super) fn activate(window: &WebviewWindow) -> Result<(), String> {
    let w = window.gtk_window().map_err(|e| e.to_string())?;
    w.set_focus_on_map(true);
    w.deiconify();
    w.present();
    Ok(())
  }

  pub(super) fn occluded(window: &WebviewWindow) -> Option<bool> {
    let gdk = window.gtk_window().ok()?.window()?;
    // GDK's visible region can detect total clipping, but cannot certify overlap in a compositor.
    if !gdk.is_viewable() || gdk.visible_region().is_some_and(|r| r.is_empty()) { Some(true) } else { None }
  }

  fn display(window: &WebviewWindow) -> Option<gtk::gdk::Display> {
    window.gtk_window().ok().map(|w| WidgetExt::display(&w)).or_else(gtk::gdk::Display::default)
  }

  pub(super) fn native_wayland(window: &WebviewWindow) -> bool {
    display(window).is_some_and(|d| d.type_().name() == "GdkWaylandDisplay")
  }

  fn server(window: &WebviewWindow) -> &'static str {
    let display = display(window);
    if let Some(display) = display {
      if display.type_().name() == "GdkWaylandDisplay" {
        return "wayland";
      }
      if super::input::is_xvfb(&display.name()) {
        return "xvfb";
      }
    }
    if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland") { "wayland" } else { "x11" }
  }

  pub(super) fn display_server(window: &WebviewWindow) -> (&'static str, Option<bool>) {
    let server = server(window);
    let composited = match server {
      "wayland" => Some(true),
      "xvfb" => Some(false),
      _ => window.gtk_window().ok().and_then(|w| w.window()).map(|w| w.screen().is_composited()),
    };
    (server, composited)
  }

  pub(super) fn can_capture(window: &WebviewWindow) -> bool {
    window.gtk_window().ok().and_then(|w| w.window()).is_some()
  }

  pub(super) async fn webview_version(_window: WebviewWindow) -> Option<String> {
    use webkit2gtk::ffi::{webkit_get_major_version, webkit_get_micro_version, webkit_get_minor_version};
    // SAFETY: these version accessors take no arguments and return immutable library version numbers.
    let (a, b, c) = unsafe { (webkit_get_major_version(), webkit_get_minor_version(), webkit_get_micro_version()) };
    Some(format!("{a}.{b}.{c}"))
  }

  pub(super) fn os_version() -> Option<String> {
    let release = std::fs::read_to_string("/etc/os-release").ok();
    let distro = release.as_deref().and_then(|s| s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))).map(|s| s.trim_matches('"'));
    let kernel = super::output("uname", &["-r"]);
    match (distro, kernel) {
      (Some(distro), Some(kernel)) => Some(format!("{distro} ({kernel})")),
      (Some(distro), None) => Some(distro.to_owned()),
      (None, kernel) => kernel,
    }
  }

  pub(super) fn gpu() -> Option<String> {
    let mut adapters = Vec::new();
    for card in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
      if !card
        .file_name()
        .to_str()
        .is_some_and(|s| s.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
      {
        continue;
      }
      let device = card.path().join("device");
      if let (Ok(vendor), Ok(id)) = (std::fs::read_to_string(device.join("vendor")), std::fs::read_to_string(device.join("device"))) {
        adapters.push(format!("{}:{}", vendor.trim(), id.trim()));
      }
    }
    adapters.sort_unstable();
    adapters.dedup();
    (!adapters.is_empty()).then(|| adapters.join(", "))
  }

  pub(super) fn power() -> Value {
    let mut offline = false;
    let mut ac = false;
    let mut battery = false;
    if let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") {
      for entry in entries.flatten() {
        let path = entry.path();
        match std::fs::read_to_string(path.join("type")).ok().as_deref().map(str::trim) {
          Some("Battery") => battery = true,
          Some(_) => match std::fs::read_to_string(path.join("online")).ok().as_deref().map(str::trim) {
            Some("1") => ac = true,
            Some("0") => offline = true,
            _ => {}
          },
          None => {}
        }
      }
    }
    let source = if ac {
      "ac"
    } else if battery && offline {
      "battery"
    } else {
      "unknown"
    };
    let low = super::output("powerprofilesctl", &["get"]).map(|s| s == "power-saver");
    json!({ "source": source, "lowPowerMode": low })
  }
}
