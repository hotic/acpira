//! `acpira voice`: a shell's listening process. It relays the page's `voice` messages here and the answers back without
//! reading either (packages/shared/protocol.ts `VoiceOp` / `VoiceMsg`), one JSON object per line:
//!
//!   stdin   {"view": ID, "msg": {"type":"voice","op":…}}    from the page of that view
//!           {"view": ID, "gone": true}                      the page closed or reloaded
//!   stdout  {"view": ID, "msg": {"type":"voice","state":…}} for that page; without `view` for every page
//!           {"idle": N}                                     nothing to do for a while, after reading N lines
//!
//! The process ends with its stdin. A shell closes it on an `idle` whose N is every line it wrote, so a message on its
//! way never meets a closing worker, and starts another one with the next message.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::capture;
use crate::dictate::{self, Control, Request, Said};
use crate::install;
use crate::packs::{self, PACKS, Pack, Store, VAD};
use crate::take::Voice;

/// The next dictation within this time finds the models in memory
const IDLE: Duration = Duration::from_secs(180);
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
/// Names and terms past this many help no more and cost time (the page's own cap is lower)
const MAX_WORDS: usize = 200;

pub struct Opts {
  pub home: PathBuf,
  /// The proxy a download goes through, asked for each time
  pub proxy: Box<dyn Fn() -> Option<String> + Send + Sync>,
  /// `--wav FILE`: heard in the microphone's place
  pub wav: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Line {
  view: String,
  #[serde(default)]
  gone: bool,
  msg: Option<Op>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Op {
  Info,
  Start {
    id: u64,
    lang: String,
    /// `hans`: Simplified characters. Absent from an older page, which shows what the recognizer wrote
    script: Option<String>,
    device: Option<String>,
    #[serde(default)]
    words: Vec<String>,
  },
  Stop { id: u64 },
  Cancel { id: u64 },
  Download { pack: String },
  CancelDownload { pack: String },
  Remove { pack: String },
  // A newer page's operation
  #[serde(other)]
  Unknown,
}

enum Event {
  Line(String),
  End,
  /// The dictation with this number ended
  Over(u64),
  Progress(&'static str, u64, u64),
  Installed(&'static str, Result<(), String>),
}

struct Download {
  cancel: Arc<AtomicBool>,
  done: u64,
  total: u64,
}

struct Active {
  run: u64,
  view: String,
  id: u64,
  control: Control,
}

/// Lines for the shell. A closed pipe means the shell is gone, and the worker's own stdin ends with it
fn write(v: &Value) {
  let mut out = std::io::stdout().lock();
  let _ = writeln!(out, "{v}");
  let _ = out.flush();
}

fn to_view(view: &str, mut msg: Value) {
  msg["type"] = "voice".into();
  write(&json!({ "view": view, "msg": msg }));
}

fn to_all(mut msg: Value) {
  msg["type"] = "voice".into();
  write(&json!({ "msg": msg }));
}

pub fn run(opts: Opts) -> i32 {
  let (tx, rx) = channel();
  let lines = tx.clone();
  std::thread::spawn(move || {
    for line in std::io::stdin().lock().lines() {
      let Ok(line) = line else { break };
      if lines.send(Event::Line(line)).is_err() {
        return;
      }
    }
    let _ = lines.send(Event::End);
  });
  let mut w = Worker {
    store: Store::of_home(&opts.home),
    opts,
    tx,
    loaded: Arc::default(),
    active: None,
    runs: 0,
    downloads: BTreeMap::new(),
    failures: BTreeMap::new(),
  };
  let mut read = 0u64;
  let mut told = Instant::now();
  loop {
    match rx.recv_timeout(IDLE) {
      Ok(Event::Line(line)) => {
        read += 1;
        match serde_json::from_str::<Line>(&line) {
          Ok(l) => w.on_line(l),
          Err(e) => eprintln!("[voice] unreadable line: {e}"),
        }
      }
      Ok(Event::End) => {
        w.end();
        return 0;
      }
      Ok(Event::Over(run)) => {
        if w.active.as_ref().is_some_and(|a| a.run == run) {
          w.active = None;
        }
      }
      Ok(Event::Progress(id, done, total)) => {
        if let Some(d) = w.downloads.get_mut(id) {
          (d.done, d.total) = (done, total);
          if told.elapsed() >= PROGRESS_EVERY {
            told = Instant::now();
            w.tell_packs();
          }
        }
      }
      Ok(Event::Installed(id, result)) => {
        let cancelled = w.downloads.remove(id).is_some_and(|d| d.cancel.load(Ordering::Relaxed));
        if let Err(e) = result
          && !cancelled
        {
          eprintln!("[voice] {id}: {e}");
          w.failures.insert(id, e);
        }
        w.tell_packs();
      }
      Err(RecvTimeoutError::Timeout) if w.active.is_none() && w.downloads.is_empty() => write(&json!({ "idle": read })),
      Err(RecvTimeoutError::Timeout) => {}
      Err(RecvTimeoutError::Disconnected) => return 0,
    }
  }
}

struct Worker {
  opts: Opts,
  store: Store,
  tx: Sender<Event>,
  loaded: Arc<Mutex<Option<Arc<Voice>>>>,
  /// One microphone, one dictation: a new one ends the one before
  active: Option<Active>,
  runs: u64,
  downloads: BTreeMap<&'static str, Download>,
  failures: BTreeMap<&'static str, String>,
}

impl Worker {
  fn on_line(&mut self, line: Line) {
    if line.gone {
      if let Some(a) = self.active.take_if(|a| a.view == line.view) {
        a.control.cancel();
      }
      return;
    }
    match line.msg {
      Some(Op::Info) => {
        let devices = if self.opts.wav.is_some() { vec![] } else { capture::devices() };
        to_view(&line.view, json!({ "state": "info", "packs": self.packs(), "devices": devices }));
      }
      Some(Op::Start { id, lang, script, device, words }) => {
        let simplified = lang == "zh" && script.as_deref() == Some("hans");
        self.start(line.view, id, lang, simplified, device, words);
      }
      Some(Op::Stop { id }) => {
        if let Some(a) = self.active.as_ref().filter(|a| a.view == line.view && a.id == id) {
          a.control.stop();
        }
      }
      Some(Op::Cancel { id }) => {
        if let Some(a) = self.active.take_if(|a| a.view == line.view && a.id == id) {
          a.control.cancel();
        }
      }
      Some(Op::Download { pack }) => {
        if let Some(pack) = packs::by_id(&pack) {
          self.download(pack);
        }
      }
      Some(Op::CancelDownload { pack }) => {
        if let Some(d) = self.downloads.get(pack.as_str()) {
          d.cancel.store(true, Ordering::Relaxed);
        }
      }
      Some(Op::Remove { pack }) => {
        if let Some(pack) = packs::by_id(&pack) {
          self.remove(pack);
        }
      }
      Some(Op::Unknown) | None => {}
    }
  }

  fn start(&mut self, view: String, id: u64, lang: String, simplified: bool, device: Option<String>, mut words: Vec<String>) {
    if let Some(before) = self.active.take() {
      before.control.cancel();
      // Its page still shows it listening
      if before.view != view {
        to_view(&before.view, json!({ "state": "done", "id": before.id }));
      }
    }
    let Some(pack) = packs::for_lang(&lang).filter(|p| self.store.installed(p)) else {
      to_view(&view, json!({ "state": "failed", "id": id, "reason": "model" }));
      return;
    };
    words.truncate(MAX_WORDS);
    let req = Request {
      device: device.filter(|d| !d.is_empty()),
      lang,
      simplified,
      words,
      pack,
      store: self.store.clone(),
      loaded: self.loaded.clone(),
      wav: self.opts.wav.clone(),
    };
    self.runs += 1;
    let run = self.runs;
    let (page, tx) = (view.clone(), self.tx.clone());
    let control = dictate::start(
      req,
      move |said| {
        let msg = match said {
          Said::Listening => json!({ "state": "listening", "id": id }),
          Said::Levels(levels) => json!({ "state": "level", "id": id, "levels": levels }),
          Said::Text(text) => json!({ "state": "text", "id": id, "text": text }),
          Said::Done => json!({ "state": "done", "id": id }),
          Said::Failed { reason, detail } => {
            eprintln!("[voice] {reason}: {}", detail.as_deref().unwrap_or_default());
            json!({ "state": "failed", "id": id, "reason": reason, "detail": detail })
          }
        };
        to_view(&page, msg);
      },
      move || {
        let _ = tx.send(Event::Over(run));
      },
    );
    self.active = Some(Active { run, view, id, control });
  }

  fn download(&mut self, pack: &'static Pack) {
    if self.downloads.contains_key(pack.id) || self.store.installed(pack) {
      return self.tell_packs();
    }
    // Acpira's folder appears only once the user agreed to it (the first run's consent)
    if !self.opts.home.is_dir() {
      self.failures.insert(pack.id, format!("{} does not exist", self.opts.home.display()));
      return self.tell_packs();
    }
    self.failures.remove(pack.id);
    let cancel = Arc::new(AtomicBool::new(false));
    self.downloads.insert(pack.id, Download { cancel: cancel.clone(), done: 0, total: self.bytes(pack) });
    self.tell_packs();
    let (store, tx, proxy) = (self.store.clone(), self.tx.clone(), (self.opts.proxy)());
    std::thread::spawn(move || {
      let mut told = Instant::now();
      let mut progress = |done, total| {
        if told.elapsed() >= PROGRESS_EVERY {
          told = Instant::now();
          let _ = tx.send(Event::Progress(pack.id, done, total));
        }
      };
      let done = install::install(&store, pack, proxy.as_deref(), &mut progress, &cancel);
      let _ = tx.send(Event::Installed(pack.id, done));
    });
  }

  fn remove(&mut self, pack: &'static Pack) {
    if let Ok(mut kept) = self.loaded.lock()
      && kept.as_ref().is_some_and(|v| v.pack() == pack.id)
    {
      *kept = None;
    }
    if let Err(e) = self.store.remove(pack) {
      self.failures.insert(pack.id, e.to_string());
    }
    self.tell_packs();
  }

  /// What a download of this pack still transfers; for an installed one, its size as published
  fn bytes(&self, pack: &'static Pack) -> u64 {
    let missing: u64 = self.store.missing(pack).iter().map(|f| f.size).sum();
    if missing == 0 { pack.model.size + VAD.size } else { missing }
  }

  fn packs(&self) -> Value {
    PACKS
      .iter()
      .map(|p| {
        let mut v = json!({ "id": p.id, "langs": p.langs, "also": p.also, "bytes": self.bytes(p), "installed": self.store.installed(p) });
        if let Some(d) = self.downloads.get(p.id) {
          v["progress"] = json!(d.done as f64 / d.total.max(1) as f64);
        }
        if let Some(e) = self.failures.get(p.id) {
          v["error"] = json!(e);
        }
        v
      })
      .collect()
  }

  fn tell_packs(&self) {
    to_all(json!({ "state": "packs", "packs": self.packs() }));
  }

  /// The shell is gone. A download's part stays for the next time
  fn end(&mut self) {
    for d in self.downloads.values() {
      d.cancel.store(true, Ordering::Relaxed);
    }
    if let Some(a) = self.active.take() {
      a.control.cancel();
    }
  }
}
