//! Windows desktop input and the WebView2 PNG capture path.

use std::ffi::c_void;
use std::time::Duration;

use tauri::WebviewWindow;
use windows::Win32::Foundation::{HANDLE, HWND, POINT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::StationsAndDesktops::{GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
  INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
  MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_MOVE_NOCOALESCE,
  MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
  GetForegroundWindow, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WSF_VISIBLE,
};

use super::input::{ActionKind, Button, Modifier, key_name, modifiers};

#[derive(Clone, Copy)]
pub(super) struct Target(isize);

impl Target {
  fn hwnd(self) -> HWND {
    HWND(self.0 as *mut c_void)
  }
}

pub(super) fn target(window: &WebviewWindow) -> Result<Target, String> {
  window.hwnd().map(|h| Target(h.0 as isize)).map_err(|e| e.to_string())
}

pub(super) fn session_id() -> Option<u32> {
  let mut id = 0;
  // SAFETY: the out-parameter is a live DWORD; the process id is our own.
  unsafe { ProcessIdToSessionId(std::process::id(), &mut id) }.ok().map(|()| id)
}

pub(super) fn interactive() -> Option<bool> {
  if session_id()? == 0 {
    return Some(false);
  }
  let mut flags = USEROBJECTFLAGS::default();
  // SAFETY: a borrowed window-station handle for this process; the output has the documented UOI_FLAGS size.
  unsafe {
    let station = GetProcessWindowStation().ok()?;
    GetUserObjectInformationW(HANDLE(station.0), UOI_FLAGS, Some((&raw mut flags).cast()), size_of::<USEROBJECTFLAGS>() as u32, None)
      .ok()?;
  }
  Some(flags.dwFlags & WSF_VISIBLE as u32 != 0)
}

pub(super) fn check(_window: &WebviewWindow) -> Result<&'static str, String> {
  if interactive() == Some(true) {
    Ok("win32-sendinput")
  } else {
    Err("Win32 SendInput requires a visible interactive desktop session".into())
  }
}

pub(super) struct Driver(Target);

impl Driver {
  pub(super) fn new(target: Target) -> Result<Self, String> {
    Ok(Self(target))
  }

  pub(super) fn screen_point(&mut self, (x, y): (f64, f64)) -> Result<(f64, f64), String> {
    let hwnd = self.0.hwnd();
    let mut origin = POINT::default();
    // SAFETY: plain window and DPI queries with a live output; a closed window yields failure.
    let (ok, dpi) = unsafe { (ClientToScreen(hwnd, &mut origin).as_bool(), GetDpiForWindow(hwnd)) };
    if !ok || dpi == 0 {
      return Err("could not resolve the Win32 content origin and DPI".into());
    }
    let scale = f64::from(dpi) / 96.0;
    Ok(((f64::from(origin.x) + x * scale).round(), (f64::from(origin.y) + y * scale).round()))
  }

  pub(super) fn dispatch(&mut self, action: &ActionKind, screen: Option<(f64, f64)>, held: Option<Button>) -> Result<(), String> {
    // SAFETY: plain query, independent of the target's message loop.
    if unsafe { GetForegroundWindow() } != self.0.hwnd() {
      return Err("the test window is no longer foreground on the Win32 input desktop".into());
    }
    let movement = || movement(screen.ok_or("missing screen coordinates")?);
    match action {
      ActionKind::MouseDrag { .. } if held.is_none() => Err("no mouse button is held".into()),
      ActionKind::MouseDown { .. } if held.is_some() => Err("the previous mouse button is still held".into()),
      ActionKind::MouseMove { .. } | ActionKind::MouseDrag { .. } => send(&[movement()?]),
      ActionKind::MouseDown { button, .. } => send(&[movement()?, mouse(button_flags(*button, true), 0, 0, 0)]),
      ActionKind::MouseUp { button, .. } => send(&[movement()?, mouse(button_flags(*button, false), 0, 0, 0)]),
      ActionKind::Wheel { lines, .. } => send(&[movement()?, mouse(MOUSEEVENTF_WHEEL, 0, 0, (*lines * 120) as u32)]),
      ActionKind::KeyText { text } => {
        let mut inputs = Vec::with_capacity(text.len() * 2);
        for c in text.chars() {
          match c {
            '\n' | '\r' => key_pair(&mut inputs, 0x0d, 0, KEYBD_EVENT_FLAGS(0)),
            '\t' => key_pair(&mut inputs, 0x09, 0, KEYBD_EVENT_FLAGS(0)),
            _ => {
              let mut units = [0u16; 2];
              for &mut unit in c.encode_utf16(&mut units) {
                key_pair(&mut inputs, 0, unit, KEYEVENTF_UNICODE);
              }
            }
          }
        }
        send(&inputs)
      }
      ActionKind::KeyPress { key, modifiers: mods } => {
        let (vk, extended) = key_code(&key_name(key)).ok_or_else(|| format!("unknown key {key:?}"))?;
        let held: Vec<_> = modifiers(mods)?
          .into_iter()
          .map(|m| match m {
            Modifier::Shift => (0x10, KEYBD_EVENT_FLAGS(0)),
            Modifier::Control => (0x11, KEYBD_EVENT_FLAGS(0)),
            Modifier::Alt => (0x12, KEYBD_EVENT_FLAGS(0)),
            Modifier::Meta => (0x5b, KEYEVENTF_EXTENDEDKEY),
          })
          .collect();
        let mut inputs = Vec::with_capacity(held.len() * 2 + 2);
        inputs.extend(held.iter().map(|&(key, flags)| key_input(key, 0, flags)));
        key_pair(&mut inputs, vk, 0, if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) });
        inputs.extend(held.iter().rev().map(|&(key, flags)| key_input(key, 0, flags | KEYEVENTF_KEYUP)));
        send(&inputs)
      }
    }
  }

  pub(super) fn release(&mut self, button: Button, _point: (f64, f64)) -> Result<(), String> {
    send(&[mouse(button_flags(button, false), 0, 0, 0)])
  }
}

fn movement((x, y): (f64, f64)) -> Result<INPUT, String> {
  // SAFETY: plain queries for the virtual desktop rectangle, which may include negative monitor coordinates.
  let (left, top, width, height) = unsafe {
    (
      GetSystemMetrics(SM_XVIRTUALSCREEN),
      GetSystemMetrics(SM_YVIRTUALSCREEN),
      GetSystemMetrics(SM_CXVIRTUALSCREEN),
      GetSystemMetrics(SM_CYVIRTUALSCREEN),
    )
  };
  if width <= 0 || height <= 0 {
    return Err("no Win32 virtual screen".into());
  }
  let normalize = |v: f64, origin, size| -> Option<i32> {
    let offset = v - f64::from(origin);
    (offset >= 0.0 && offset < f64::from(size)).then(|| ((offset + 0.5) * 65_536.0 / f64::from(size)) as i32)
  };
  let x = normalize(x, left, width).ok_or("screenX lies outside the virtual screen")?;
  let y = normalize(y, top, height).ok_or("screenY lies outside the virtual screen")?;
  Ok(mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE_NOCOALESCE, x, y, 0))
}

fn send(inputs: &[INPUT]) -> Result<(), String> {
  for batch in inputs.chunks(256) {
    // SAFETY: the slice is live for the synchronous call, with precisely the native size per input.
    let n = unsafe { SendInput(batch, size_of::<INPUT>() as i32) };
    if n as usize != batch.len() {
      return Err(format!("Win32 SendInput accepted {n}/{} events; check desktop focus and integrity level", batch.len()));
    }
  }
  Ok(())
}

fn mouse(flags: MOUSE_EVENT_FLAGS, x: i32, y: i32, data: u32) -> INPUT {
  INPUT {
    r#type: INPUT_MOUSE,
    Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: x, dy: y, mouseData: data, dwFlags: flags, ..Default::default() } },
  }
}

fn button_flags(button: Button, down: bool) -> MOUSE_EVENT_FLAGS {
  match (button, down) {
    (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
    (Button::Left, false) => MOUSEEVENTF_LEFTUP,
    (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
    (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
  }
}

fn key_input(key: u16, unit: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
  INPUT {
    r#type: INPUT_KEYBOARD,
    Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(key), wScan: unit, dwFlags: flags, ..Default::default() } },
  }
}

fn key_pair(inputs: &mut Vec<INPUT>, key: u16, unit: u16, flags: KEYBD_EVENT_FLAGS) {
  inputs.push(key_input(key, unit, flags));
  inputs.push(key_input(key, unit, flags | KEYEVENTF_KEYUP));
}

fn key_code(key: &str) -> Option<(u16, bool)> {
  Some(match key {
    "enter" => (0x0d, false),
    "tab" => (0x09, false),
    "space" => (0x20, false),
    "backspace" => (0x08, false),
    "escape" => (0x1b, false),
    "delete" => (0x2e, true),
    "insert" => (0x2d, true),
    "home" => (0x24, true),
    "end" => (0x23, true),
    "pageup" => (0x21, true),
    "pagedown" => (0x22, true),
    "left" => (0x25, true),
    "up" => (0x26, true),
    "right" => (0x27, true),
    "down" => (0x28, true),
    _ => {
      if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=24).contains(&n).then(|| (0x70 + n - 1, false));
      }
      let mut chars = key.chars();
      let (Some(c @ ('a'..='z' | '0'..='9')), None) = (chars.next(), chars.next()) else { return None };
      (c.to_ascii_uppercase() as u16, false)
    }
  })
}

pub(super) async fn screenshot(window: &WebviewWindow, path: &str) -> Result<(), String> {
  use webview2_com::CapturePreviewCompletedHandler;
  use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
  use windows::Win32::UI::Shell::SHCreateMemStream;

  let (tx, rx) = tokio::sync::oneshot::channel();
  window
    .with_webview(move |wv| {
      use std::cell::RefCell;
      use std::rc::Rc;
      let tx = Rc::new(RefCell::new(Some(tx)));
      let result = (|| -> Result<(), String> {
        // SAFETY: Tauri passes the living controller on its STA. The memory stream starts empty.
        let (core, stream) = unsafe {
          (wv.controller().CoreWebView2().map_err(|e| e.to_string())?, SHCreateMemStream(None).ok_or("could not open a PNG stream")?)
        };
        let captured = stream.clone();
        let reply = tx.clone();
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |hr| {
          if let Some(reply) = reply.borrow_mut().take() {
            let _ = reply.send(hr.map_err(|e| e.to_string()).and_then(|()| read_stream(&captured)));
          }
          Ok(())
        }));
        // SAFETY: this STA owns the WebView2 interfaces; the completion closure keeps the stream alive.
        unsafe { core.CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler) }.map_err(|e| e.to_string())
      })();
      if let Err(e) = result
        && let Some(tx) = tx.borrow_mut().take()
      {
        let _ = tx.send(Err(e));
      }
    })
    .map_err(|e| e.to_string())?;
  let png = tokio::time::timeout(Duration::from_secs(30), rx)
    .await
    .map_err(|_| "WebView2 CapturePreview timed out")?
    .map_err(|_| "the window closed before CapturePreview finished")??;
  tokio::fs::write(path, png).await.map_err(|e| e.to_string())
}

fn read_stream(stream: &windows::Win32::System::Com::IStream) -> Result<Vec<u8>, String> {
  use windows::Win32::System::Com::{STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
  let mut stat = STATSTG::default();
  // SAFETY: WebView2 completed the stream on this STA; STATFLAG_NONAME requests no allocated name.
  unsafe { stream.Stat(&mut stat, STATFLAG_NONAME) }.map_err(|e| e.to_string())?;
  if !(1..=64 * 1024 * 1024).contains(&stat.cbSize) {
    return Err("invalid WebView2 PNG stream size".into());
  }
  let mut bytes = vec![0; stat.cbSize as usize];
  let mut read = 0;
  // SAFETY: the stream is live and the writable byte buffer has exactly the advertised size.
  unsafe {
    stream.Seek(0, STREAM_SEEK_SET, None).map_err(|e| e.to_string())?;
    stream.Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut read)).ok().map_err(|e| e.to_string())?;
  }
  if read as usize != bytes.len() || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
    return Err("WebView2 returned an incomplete PNG".into());
  }
  Ok(bytes)
}
