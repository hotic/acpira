//! The shell's side of voice input: the page's `voice` messages go to a listening process of the shell's own, `acpira
//! voice`, and its answers to the page they name (acpira-voice worker.rs has the protocol). It is a child of the app the
//! user talks into because macOS grants the microphone to that app; the first message starts it, and it goes when it has
//! been idle. Mirror of packages/engine-client/voice.ts

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;

/// A message for the page of one view, or for every page
pub type Deliver = Box<dyn Fn(Option<&str>, &RawValue) + Send + Sync>;

pub struct VoiceWorker {
  /// The engine binary, looked up at each start: an update may have moved it
  binary: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
  /// After `voice`
  args: Vec<String>,
  deliver: Deliver,
  log: Box<dyn Fn(&str) + Send + Sync>,
  running: Mutex<Option<Running>>,
}

struct Running {
  stdin: ChildStdin,
  pid: u32,
  /// Lines written, to tell an `idle` that has seen them all
  wrote: u64,
}

#[derive(Deserialize)]
struct Line<'a> {
  view: Option<String>,
  #[serde(borrow)]
  msg: Option<&'a RawValue>,
  idle: Option<u64>,
}

impl VoiceWorker {
  pub fn new(
    binary: impl Fn() -> Option<PathBuf> + Send + Sync + 'static,
    args: Vec<String>,
    deliver: impl Fn(Option<&str>, &RawValue) + Send + Sync + 'static,
    log: impl Fn(&str) + Send + Sync + 'static,
  ) -> Arc<VoiceWorker> {
    Arc::new(VoiceWorker { binary: Box::new(binary), args, deliver: Box::new(deliver), log: Box::new(log), running: Mutex::new(None) })
  }

  /// A page's `voice` message as it came
  pub fn send(self: &Arc<Self>, view: &str, msg: &RawValue) {
    let mut running = self.running.lock();
    let line = json!({ "view": view, "msg": msg }).to_string();
    if running.as_mut().is_some_and(|r| r.write(&line)) {
      return;
    }
    // None yet, or one that just died: this message starts the next
    *running = match self.start() {
      Ok(r) => Some(r),
      Err(e) => {
        (self.log)(&format!("voice: {e}"));
        drop(running);
        return self.gone_without_a_word();
      }
    };
    if let Some(r) = running.as_mut() {
      r.write(&line);
    }
  }

  /// The page of `view` closed or reloads: what it was recording ends
  pub fn page_gone(&self, view: &str) {
    if let Some(r) = self.running.lock().as_mut() {
      r.write(&json!({ "view": view, "gone": true }).to_string());
    }
  }

  fn start(self: &Arc<Self>) -> Result<Running, String> {
    let binary = (self.binary)().ok_or("the engine binary is missing")?;
    let mut cmd = Command::new(&binary);
    cmd.arg("voice").args(&self.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
      use std::os::windows::process::CommandExt;
      cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", binary.display()))?;
    let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
      return Err("the listening process has no pipes".into());
    };
    let pid = child.id();
    let me = Arc::downgrade(self);
    std::thread::spawn(move || read(&me, pid, BufReader::new(stdout), child));
    let me = Arc::downgrade(self);
    std::thread::spawn(move || {
      for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        let Some(me) = me.upgrade() else { return };
        (me.log)(&line);
      }
    });
    Ok(Running { stdin, pid, wrote: 0 })
  }

  fn on_line(&self, pid: u32, line: &str) {
    let Ok(l) = serde_json::from_str::<Line>(line) else { return (self.log)(&format!("voice: unreadable answer: {line}")) };
    if let Some(msg) = l.msg {
      (self.deliver)(l.view.as_deref(), msg);
    }
    if let Some(read) = l.idle {
      // Dropping its stdin ends it. With a line still on its way the count differs, and it stays for that one
      self.running.lock().take_if(|r| r.pid == pid && r.wrote == read);
    }
  }

  fn ended(&self, pid: u32) {
    // Not closed by us: it crashed, and a page may still be showing a recording
    if self.running.lock().take_if(|r| r.pid == pid).is_some() {
      (self.log)("voice: the listening process ended");
      self.gone_without_a_word();
    }
  }

  fn gone_without_a_word(&self) {
    if let Ok(msg) = serde_json::value::to_raw_value(&json!({ "type": "voice", "state": "gone" })) {
      (self.deliver)(None, &msg);
    }
  }
}

fn read(me: &Weak<VoiceWorker>, pid: u32, out: impl BufRead, mut child: Child) {
  for line in out.lines().map_while(Result::ok) {
    let Some(me) = me.upgrade() else { break };
    me.on_line(pid, &line);
  }
  if let Some(me) = me.upgrade() {
    me.ended(pid);
  }
  let _ = child.wait();
}

impl Running {
  fn write(&mut self, line: &str) -> bool {
    let ok = writeln!(self.stdin, "{line}").and_then(|()| self.stdin.flush()).is_ok();
    self.wrote += u64::from(ok);
    ok
  }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
  use super::*;
  use std::os::unix::fs::PermissionsExt;
  use std::sync::mpsc::{Receiver, channel};
  use std::time::Duration;

  /// A worker whose process is a shell script; what reaches the pages arrives as `view msg`
  fn scripted(script: &str) -> (tempfile::TempDir, Arc<VoiceWorker>, Receiver<String>) {
    let d = tempfile::tempdir().unwrap();
    let bin = d.path().join("acpira");
    std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let w = VoiceWorker::new(
      move || Some(bin.clone()),
      vec![],
      move |view, msg| {
        let _ = tx.lock().send(format!("{} {}", view.unwrap_or("*"), msg.get()));
      },
      |_| {},
    );
    (d, w, rx)
  }

  fn info() -> Box<RawValue> {
    RawValue::from_string(r#"{"type":"voice","op":"info"}"#.into()).unwrap()
  }

  #[test]
  fn an_idle_worker_closes_only_when_it_has_read_everything() {
    // Claims idle after its first line, having read one, and names each process it is
    let (_d, w, rx) = scripted(r#"while read -r l; do echo "{\"view\":\"v\",\"msg\":$$}"; echo '{"idle":1}'; done"#);
    let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    w.send("v", &info());
    let first = next();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while w.running.lock().is_some() {
      assert!(std::time::Instant::now() < until, "the idle worker was not closed");
      std::thread::sleep(Duration::from_millis(5));
    }
    w.send("v", &info());
    assert_ne!(next(), first, "the next message starts a new process");
  }

  #[test]
  fn a_crash_reaches_every_page_and_the_next_message_starts_over() {
    let (_d, w, rx) = scripted("read -r l; exit 134");
    for _ in 0..2 {
      w.send("v", &info());
      assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), r#"* {"type":"voice","state":"gone"}"#);
    }
  }
}
