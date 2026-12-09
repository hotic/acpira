//! What the pages call (src/init.js): attach a document's channel, post a batch of page messages, move the window from a
//! title bar region (by finger too), zoom it on a pinch, read the clipboard, put a GIF on it and read a Finder drag's paths

use serde_json::value::RawValue;
use tauri::ipc::{Channel, InvokeBody, InvokeResponseBody, Request};
use tauri::{Manager, Webview};

use crate::app::try_app;

#[tauri::command]
pub fn acpira_attach(webview: Webview, channel: Channel<InvokeResponseBody>) {
  let Some(a) = try_app() else { return };
  let label = webview.label();
  if let Some(w) = a.window_by_label(label) {
    w.transport.attach(channel);
  } else if let Some(b) = a.browser_by_label(label) {
    b.transport.attach(channel);
  } else {
    return;
  }
  a.page_attached(label);
}

/// A batch of page messages as one JSON array, in the order the page posted them; each message stays raw
#[tauri::command]
pub fn acpira_post(webview: Webview, request: Request<'_>) {
  let InvokeBody::Raw(body) = request.body() else { return };
  let Ok(batch) = serde_json::from_slice::<Vec<Box<RawValue>>>(body) else {
    crate::app::log("acpira_post: the page sent something other than a JSON array");
    return;
  };
  let Some(a) = try_app() else { return };
  let label = webview.label();
  #[cfg(feature = "smoke")]
  crate::smoke::bridge::record_up(&batch, body.len());
  if let Some(w) = a.window_by_label(label) {
    for m in batch {
      w.on_page_message(m);
    }
  } else if let Some(b) = a.browser_by_label(label) {
    for m in batch {
      if let Ok(v) = serde_json::from_str(m.get()) {
        b.relay.on_page_message(v);
      }
    }
  }
}

/// The title bar regions: a press moves the window, a double click does what the system setting says
#[tauri::command]
pub fn acpira_window(webview: Webview, op: String) {
  let Some(window) = webview.app_handle().get_webview_window(webview.label()) else { return };
  match op.as_str() {
    "drag" => {
      let _ = window.start_dragging();
    }
    "titleDoubleClick" => match crate::os::title_double_click() {
      crate::os::TitleDoubleClick::Zoom => {
        let _ = if window.is_maximized().unwrap_or(false) { window.unmaximize() } else { window.maximize() };
      }
      crate::os::TitleDoubleClick::Minimize => {
        let _ = window.minimize();
      }
      crate::os::TitleDoubleClick::Nothing => {}
    },
    // A pinch: one step of the View menu's zoom
    "zoomIn" => crate::menu::zoom_window(&window, 1),
    "zoomOut" => crate::menu::zoom_window(&window, -1),
    _ => {}
  }
}

/// The page's title-bar regions and the controls inside them, in CSS pixels of a viewport `width` wide: on macOS a
/// finger moves the window from them (touch.rs); elsewhere touch already reaches the page's own drag
#[tauri::command]
#[cfg_attr(not(target_os = "macos"), allow(unused_variables, reason = "only macOS needs the regions"))]
pub fn acpira_touch_regions(webview: Webview, width: f64, regions: Vec<[f64; 4]>, holes: Vec<[f64; 4]>) {
  #[cfg(target_os = "macos")]
  if let Some(window) = webview.app_handle().get_webview_window(webview.label()) {
    crate::touch::set_regions(&window, width, regions, holes);
  }
}

/// The system clipboard's text, for a terminal's paste: WebKit's own readText asks the user first. A sync command, so it
/// runs on the main thread where AppKit wants it
#[tauri::command]
pub fn acpira_clipboard() -> String {
  crate::os::clipboard_read()
}

/// A GIF or a recording on the system clipboard as a file (packages/ui copyImage, videoCopy): the web clipboard takes PNG
/// only, which keeps one frame of a GIF and nothing of a video. The page sends the bytes and the file's name (`x-acpira-name`, URI-encoded); the file goes in a temporary folder that
/// holds only the latest copy. A sync command, so it runs on the main thread where the pasteboard wants it
#[tauri::command]
pub fn acpira_copy_image(request: Request<'_>) -> Result<(), String> {
  let InvokeBody::Raw(data) = request.body() else { return Err("copyImage carried no image bytes".into()) };
  let name = request.headers().get("x-acpira-name").and_then(|v| v.to_str().ok()).and_then(acpira_desktop::confine::percent_decode);
  // Only a plain file name: anything path-like from the page is cut to its last part
  let name = name.as_deref().and_then(|n| n.rsplit(['/', '\\']).next()).map(str::trim).filter(|n| !n.is_empty() && *n != "." && *n != "..");
  let dir = std::env::temp_dir().join("acpira-clipboard");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
  let path = dir.join(name.unwrap_or("image.gif"));
  std::fs::write(&path, data).map_err(|e| e.to_string())?;
  crate::os::clipboard_write_file(&path, data)
}

/// Whether the clipboard file also goes there as GIF data (mac.rs, linux.rs)
#[cfg(not(windows))]
pub(crate) fn is_gif(path: &std::path::Path) -> bool {
  path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gif"))
}

fn clean_png_name(raw: Option<&str>) -> String {
  let base = raw.and_then(|n| n.rsplit(['/', '\\']).next()).map(str::trim).filter(|n| !n.is_empty() && *n != "." && *n != "..").unwrap_or("screenshot.png");
  if base.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("png")) { base.to_owned() } else { format!("{base}.png") }
}

/// Saves a PNG screenshot through the native file dialog; resolves `false` when dismissed
#[tauri::command]
pub async fn acpira_save_image(webview: Webview, name: String, data: Vec<u8>) -> Result<bool, String> {
  let Some(window) = webview.app_handle().get_webview_window(webview.label()) else {
    return Err("window closed".into());
  };
  let file_name = clean_png_name(Some(&name));
  let dialog = rfd::AsyncFileDialog::new().set_parent(&window).set_file_name(&file_name).add_filter("PNG", &["png"]);
  let Some(picked) = dialog.save_file().await else { return Ok(false) };
  tokio::fs::write(picked.path(), data).await.map_err(|e| e.to_string())?;
  Ok(true)
}

/// The paths of a drag from the OS, read when it enters the page: macOS's `pathForFile` matches them to the dropped files
/// by name, Linux's page takes them as they are (init.js's dragPaths, linux.rs). Main thread
#[tauri::command]
pub fn acpira_drag_paths() -> Vec<String> {
  crate::os::drag_paths()
}
