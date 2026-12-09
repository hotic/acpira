//! The line to the app's accessibility service: one JSON request per line, one JSON reply per line, over a socket in
//! the app's own files, which only the app's user can open. The app names the socket in `ACPIRA_PHONE_LINK` when it
//! starts the engine, and the driver inherits it.
//!
//! The requests are the service's (`apps/android`, `local/ScreenLink.kt`): `status`, `screen`, `open`, `read`,
//! `click`, `tap`, `type`, `set`, `key`, `scroll`, `mark`, `settle`, `shot`. A reply carries `ok`, and `text` when it is
//! a refusal.

use serde_json::Value as Json;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

pub const LINK_ENV: &str = "ACPIRA_PHONE_LINK";
/// The service's longest answer: an app's cold start, then its screen going quiet.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

struct Wire {
  lines: BufReader<UnixStream>,
  out: UnixStream,
}

pub struct Link {
  path: Option<PathBuf>,
  wire: Option<Wire>,
}

impl Link {
  pub fn new() -> Link {
    Link { path: std::env::var_os(LINK_ENV).filter(|path| !path.is_empty()).map(PathBuf::from), wire: None }
  }

  fn connect(&mut self) -> Result<&mut Wire, String> {
    if self.wire.is_none() {
      let path = self.path.as_ref().ok_or("this engine was not started by the Acpira app, so it has no way to the phone's screen")?;
      let out = UnixStream::connect(path).map_err(|error| format!("the Acpira app is not answering ({error}): open it once"))?;
      let _ = out.set_read_timeout(Some(ANSWER_WITHIN));
      let lines = out.try_clone().map(BufReader::new).map_err(|error| format!("the Acpira app is not answering ({error})"))?;
      self.wire = Some(Wire { lines, out });
    }
    self.wire.as_mut().ok_or_else(|| "the Acpira app is not answering".to_string())
  }

  fn send(&mut self, line: &str) -> std::io::Result<()> {
    let Some(wire) = self.wire.as_mut() else { return Err(std::io::ErrorKind::NotConnected.into()) };
    wire.out.write_all(line.as_bytes())?;
    wire.out.flush()
  }

  /// One request and its reply; a refusal (`ok: false`) is the error, in the service's words.
  pub fn ask(&mut self, request: &Json) -> Result<Json, String> {
    let line = format!("{request}\n");
    self.connect()?;
    // A socket left over from an app that has restarted fails here, before anything was asked: one more try on a new
    // one. A request that did go out is never sent twice, since its steps may have run.
    if self.send(&line).is_err() {
      self.wire = None;
      self.connect()?;
      if let Err(error) = self.send(&line) {
        self.wire = None;
        return Err(format!("the Acpira app stopped answering ({error})"));
      }
    }
    let mut reply = String::new();
    let read = self.wire.as_mut().map(|wire| wire.lines.read_line(&mut reply));
    match read {
      Some(Ok(count)) if count > 0 => {}
      Some(Ok(_)) | None => {
        self.wire = None;
        return Err("the Acpira app stopped before it answered".into());
      }
      Some(Err(error)) => {
        self.wire = None;
        return Err(format!("the Acpira app did not answer ({error})"));
      }
    }
    let reply: Json = serde_json::from_str(&reply).map_err(|error| format!("the Acpira app answered something unreadable: {error}"))?;
    if reply["ok"] == true { Ok(reply) } else { Err(reply["text"].as_str().unwrap_or("the Acpira app refused").to_string()) }
  }
}
