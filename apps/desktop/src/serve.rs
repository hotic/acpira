//! acpira-app://localhost/…: the page, the bundle, the theme sheet, attachment blobs (files only from their own roots) and
//! the tool panel's local media in byte ranges (acpira_desktop::page::route). `/blank` is the empty document a new webview
//! starts on, so WebKit's frame-rate switch is set before the real page loads

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use acpira_desktop::page::{ByteRange, PLUGIN_FRAME_HTML, PageConfig, PageHost, Route, THEME_CSS, byte_range, mime, page_html, route, unpack, unpack_bytes};
use parking_lot::Mutex;
use tauri::http::header::{CACHE_CONTROL, HeaderValue};
use tauri::http::{Request, Response, StatusCode};

/// The most a media response carries: a player asking for the rest of a long video gets this much and asks on
const MEDIA_CHUNK: u64 = 4 * 1024 * 1024;

/// Session blobs are named by their content hash (`blob_name`), so a blob URL never changes bytes. Chromium (WebView2)
/// refetches a `no-store` image for every new `<img>`, so a fold moving a shown image in or out of its panel drew an
/// empty frame; cached, the remounted image paints in the same frame
const BLOB_CACHE: &str = "private, max-age=31536000, immutable";

const PACKED_CACHE_BYTES: usize = 64 * 1024 * 1024;
const PACKED_CACHE_ENTRIES: usize = 256;

#[derive(PartialEq, Eq)]
enum PackedAsset {
  Embedded(String),
  File(PathBuf, FileStamp),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
  modified: SystemTime,
  len: u64,
}

impl FileStamp {
  fn read(file: &Path) -> Option<Self> {
    let meta = std::fs::metadata(file).ok()?;
    Some(Self { modified: meta.modified().ok()?, len: meta.len() })
  }
}

#[derive(Default)]
struct PackedCache {
  items: VecDeque<(PackedAsset, Arc<[u8]>)>,
  bytes: usize,
}

impl PackedCache {
  fn get(&mut self, key: &PackedAsset) -> Option<Arc<[u8]>> {
    let index = self.items.iter().position(|(asset, _)| asset == key)?;
    let item = self.items.remove(index)?;
    let body = Arc::clone(&item.1);
    self.items.push_back(item);
    Some(body)
  }

  fn insert(&mut self, key: PackedAsset, body: Arc<[u8]>) {
    if self.get(&key).is_some() {
      return;
    }
    while self.items.len() >= PACKED_CACHE_ENTRIES || self.bytes + body.len() > PACKED_CACHE_BYTES {
      let Some((_, old)) = self.items.pop_front() else { return };
      self.bytes -= old.len();
    }
    self.bytes += body.len();
    self.items.push_back((key, body));
  }
}

static PACKED_CACHE: LazyLock<Mutex<PackedCache>> = LazyLock::new(Mutex::default);

fn cached_asset(key: PackedAsset, decode: impl FnOnce() -> std::io::Result<Vec<u8>>) -> std::io::Result<Vec<u8>> {
  let cached = PACKED_CACHE.lock().get(&key);
  if let Some(body) = cached {
    return Ok(body.to_vec());
  }
  let body = decode()?;
  // A reload can race an update to a disk bundle. Only cache a read under a stable stamp.
  let current = match &key {
    PackedAsset::Embedded(_) => true,
    PackedAsset::File(path, stamp) => FileStamp::read(path) == Some(*stamp),
  };
  if current && body.len() <= PACKED_CACHE_BYTES {
    let cached = Arc::from(body.as_slice());
    PACKED_CACHE.lock().insert(key, cached);
  }
  Ok(body)
}

fn respond(status: StatusCode, mime: &str, body: Vec<u8>) -> Response<Vec<u8>> {
  // The status and headers are the shell's own constants; a builder error leaves an empty 200 rather than a panic
  Response::builder().status(status).header("content-type", mime).header("cache-control", "no-store").body(body).unwrap_or_default()
}

fn packed_response(bytes: std::io::Result<Vec<u8>>, file: &Path, mime: &str) -> Response<Vec<u8>> {
  match bytes {
    Ok(body) => respond(StatusCode::OK, mime, body),
    Err(e) => {
      crate::app::log(&format!("serve: unpacking {}: {e}", file.display()));
      respond(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", Vec::new())
    }
  }
}

/// A media file, or the asked range of it (206). Players ask in ranges, a chunk at most each, so a long video is never read
/// whole; a request without one (an image, a PDF) gets the whole file
fn media(file: &Path, mime: &str, range: Option<&str>) -> Response<Vec<u8>> {
  let read = || -> std::io::Result<Response<Vec<u8>>> {
    let mut f = std::fs::File::open(file)?;
    let len = f.metadata()?.len();
    let span = match byte_range(range, len, MEDIA_CHUNK) {
      ByteRange::Unsatisfiable => {
        let r = Response::builder()
          .status(StatusCode::RANGE_NOT_SATISFIABLE)
          .header("content-range", format!("bytes */{len}"))
          .body(Vec::new());
        return Ok(r.unwrap_or_default());
      }
      ByteRange::Span(start, end) => Some((start, end)),
      ByteRange::Whole => None,
    };
    let (start, end) = span.unwrap_or((0, len.saturating_sub(1)));
    let mut body = Vec::new();
    if len > 0 {
      f.seek(SeekFrom::Start(start))?;
      f.take(end - start + 1).read_to_end(&mut body)?;
    }
    let mut r = Response::builder()
      .header("content-type", mime)
      .header("accept-ranges", "bytes")
      .header("cache-control", "no-store")
      .header("x-content-type-options", "nosniff");
    r = match span {
      Some(_) => r.status(StatusCode::PARTIAL_CONTENT).header("content-range", format!("bytes {start}-{}/{len}", (start + body.len() as u64).saturating_sub(1))),
      None => r.status(StatusCode::OK),
    };
    Ok(r.body(body).unwrap_or_default())
  };
  read().unwrap_or_else(|_| respond(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec()))
}

/// Answers a request from a worker thread. WebKit stops a task (a session switch drops the old page's images and video)
/// on the main thread, and answering a stopped task throws an NSException; wry checks the task first, but from another
/// thread the check races the stop, and with `panic = "abort"` objc2's `catch` cannot stop the exception unwinding
/// through Rust, so the app aborts. On the main thread the check and the answer cannot be split by a stop
fn reply(main: &tauri::AppHandle, responder: tauri::UriSchemeResponder, response: Response<Vec<u8>>) {
  #[cfg(target_os = "macos")]
  {
    // Fails only once the event loop has gone, when nothing is left to answer
    let _ = main.run_on_main_thread(move || responder.respond(response));
  }
  #[cfg(not(target_os = "macos"))]
  {
    let _ = main;
    responder.respond(response);
  }
}

pub fn handle(request: Request<Vec<u8>>, responder: tauri::UriSchemeResponder) {
  let uri = request.uri();
  if uri.host() != Some("localhost") {
    responder.respond(respond(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec()));
    return;
  }
  let path = uri.path().to_owned();
  if path == "/blank" {
    responder.respond(respond(
      StatusCode::OK,
      "text/html; charset=utf-8",
      b"<!doctype html><meta charset=\"utf-8\"><title>Acpira</title>".to_vec(),
    ));
    return;
  }
  let Some(app) = crate::app::try_app() else {
    responder.respond(respond(StatusCode::SERVICE_UNAVAILABLE, "text/plain", Vec::new()));
    return;
  };
  let main = app.handle.clone();
  // The Windows exe carries the bundle itself (build.rs)
  if let Some(rest) = path.strip_prefix("/webview/")
    && let Some((body, packed)) = crate::embedded::file(rest)
  {
    let mime = mime(std::path::Path::new(rest));
    if packed {
      let name = rest.to_owned();
      tauri::async_runtime::spawn_blocking(move || {
        let bytes = cached_asset(PackedAsset::Embedded(name.clone()), || unpack_bytes(body));
        reply(&main, responder, packed_response(bytes, Path::new(&name), mime));
      });
    } else {
      responder.respond(respond(StatusCode::OK, mime, body.to_vec()));
    }
    return;
  }
  let range = request.headers().get("range").and_then(|v| v.to_str().ok()).map(str::to_owned);
  let blobs = app.client().sessions_dir().map(std::path::PathBuf::from);
  match route(&path, uri.query(), &app.paths.webview, blobs.as_deref()) {
    Route::Page { host, tab } => {
      // Only a chat window gets the welcome flow; browser pages never show the intro or ask folder consent
      let first_run = if host == PageHost::Editor && tab.is_none() { app.first_run_page() } else { None };
      let html = page_html(&PageConfig {
        host,
        locale: app.host_language(),
        dark: crate::os::dark_mode(),
        font: crate::app::page_font(),
        tab,
        first_run,
      });
      responder.respond(respond(StatusCode::OK, "text/html; charset=utf-8", html.into_bytes()));
    }
    Route::Theme => responder.respond(respond(StatusCode::OK, "text/css; charset=utf-8", THEME_CSS.as_bytes().to_vec())),
    Route::PluginFrame => responder.respond(respond(StatusCode::OK, "text/html; charset=utf-8", PLUGIN_FRAME_HTML.as_bytes().to_vec())),
    Route::File(file) => {
      let blob = path.starts_with("/blobs/");
      // Off the main thread: the bundle is megabytes, a blob can be more
      tauri::async_runtime::spawn_blocking(move || match std::fs::read(&file) {
        Ok(body) => {
          let mut response = respond(StatusCode::OK, mime(&file), body);
          if blob {
            response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static(BLOB_CACHE));
          }
          reply(&main, responder, response)
        }
        Err(_) => reply(&main, responder, respond(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec())),
      });
    }
    Route::Media { file, mime } => {
      tauri::async_runtime::spawn_blocking(move || reply(&main, responder, media(&file, mime, range.as_deref())));
    }
    Route::Packed { file, mime } => {
      tauri::async_runtime::spawn_blocking(move || {
        let bytes = if let Some(stamp) = FileStamp::read(&file) {
          cached_asset(PackedAsset::File(file.clone(), stamp), || unpack(&file))
        } else {
          unpack(&file)
        };
        reply(&main, responder, packed_response(bytes, &file, mime));
      });
    }
    Route::NotFound => responder.respond(respond(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec())),
  }
}
