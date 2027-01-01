//! One dictation of the worker: the permission, the microphone, the recognizer, and what the page hears about them

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acpira_desktop::speech::Meter;

use crate::capture::{self, Fault, permission};
use crate::packs::{Pack, Store};
use crate::take::{Heard, Take, TakeOpts, Voice};

/// The waveform moves at 10 Hz with two values each: more messages would show nothing more
const LEVELS_EVERY: Duration = Duration::from_millis(100);
/// A microphone someone forgot is switched off, with what was said kept
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// The final pass over a long last sentence on a slow machine
const LAST_WORDS: Duration = Duration::from_secs(20);

#[derive(Debug, PartialEq)]
pub enum Said {
  /// The microphone is on
  Listening,
  Levels(Vec<f32>),
  Text(String),
  Done,
  Failed { reason: &'static str, detail: Option<String> },
}

pub struct Request {
  pub device: Option<String>,
  pub lang: String,
  pub simplified: bool,
  pub words: Vec<String>,
  pub pack: &'static Pack,
  pub store: Store,
  /// The pack read last, kept for the next dictation
  pub loaded: Arc<Mutex<Option<Arc<Voice>>>>,
  /// A WAV file in the microphone's place
  pub wav: Option<PathBuf>,
}

enum Signal {
  Audio(Vec<f32>),
  Fault(Fault),
  Heard(Heard),
  Stop,
  Cancel,
}

#[derive(Clone)]
pub struct Control(Sender<Signal>);

impl Control {
  /// The microphone goes off at once; the last words follow, then `Said::Done`
  pub fn stop(&self) {
    let _ = self.0.send(Signal::Stop);
  }

  /// Ends without another word
  pub fn cancel(&self) {
    let _ = self.0.send(Signal::Cancel);
  }
}

/// Runs on a thread of its own; `say` ends with `Done` or `Failed` unless it was cancelled, and `over` follows always
pub fn start(req: Request, say: impl Fn(Said) + Send + 'static, over: impl FnOnce() + Send + 'static) -> Control {
  let (tx, rx) = channel();
  let control = Control(tx.clone());
  std::thread::spawn(move || {
    if let Some(end) = run(req, &tx, &rx, &say) {
      say(end);
    }
    over();
  });
  control
}

fn failed(fault: Fault) -> Said {
  let (reason, detail) = match fault {
    Fault::Denied => ("microphone", None),
    Fault::NoDevice => ("noDevice", None),
    Fault::NoRecorder => ("noRecorder", None),
    Fault::Other(e) => ("unavailable", Some(e)),
  };
  Said::Failed { reason, detail }
}

/// How it ended; None when cancelled
fn run(req: Request, tx: &Sender<Signal>, rx: &Receiver<Signal>, say: &impl Fn(Said)) -> Option<Said> {
  if req.wav.is_none() && !permission::microphone() {
    return Some(failed(Fault::Denied));
  }
  // Stopped while the system was still asking
  match rx.try_recv() {
    Ok(Signal::Cancel) => return None,
    Ok(Signal::Stop) => return Some(Said::Done),
    _ => {}
  }
  let audio = tx.clone();
  let sink: capture::Sink = Box::new(move |heard| {
    let _ = audio.send(heard.map_or_else(Signal::Fault, Signal::Audio));
  });
  // Before the models are read: what is said in that moment is not lost
  let opened = match &req.wav {
    Some(file) => capture::play(file, sink),
    None => capture::open(req.device.as_deref(), sink),
  };
  let stream = match opened {
    Ok(s) => s,
    Err(fault) => return Some(failed(fault)),
  };
  let mut meter = Meter::new(stream.rate);
  let heard = tx.clone();
  let (store, pack, loaded) = (req.store, req.pack, req.loaded);
  let take = Take::start(
    TakeOpts { rate: stream.rate, lang: req.lang, simplified: req.simplified, words: req.words, low_cpu: false },
    move || {
      let mut kept = loaded.lock().map_err(|_| "the models are not readable")?;
      if let Some(v) = kept.as_ref().filter(|v| v.pack() == pack.id) {
        return Ok(v.clone());
      }
      // One pack in memory at a time
      *kept = None;
      let v = Arc::new(Voice::load(&store, pack)?);
      *kept = Some(v.clone());
      Ok(v)
    },
    move |h| {
      let _ = heard.send(Signal::Heard(h));
    },
  );
  say(Said::Listening);

  let began = Instant::now();
  let mut stream = Some(stream);
  let mut levels = vec![];
  let mut shown = Instant::now();
  let mut fault = None;
  let mut spoke = false;
  let mut give_up = began + LONGEST;
  loop {
    let signal = rx.recv_timeout(give_up.saturating_duration_since(Instant::now())).unwrap_or(Signal::Stop);
    match signal {
      Signal::Audio(samples) if stream.is_some() => {
        levels.extend(meter.push(&samples));
        take.push(samples);
        if shown.elapsed() >= LEVELS_EVERY && !levels.is_empty() {
          say(Said::Levels(std::mem::take(&mut levels)));
          shown = Instant::now();
        }
      }
      // Already switched off
      Signal::Audio(_) => {}
      Signal::Cancel => return None,
      Signal::Heard(Heard::Text(text)) => {
        spoke |= !text.is_empty();
        say(Said::Text(text));
      }
      // The microphone went away: what was said counts, and only a take without a word reads as a failure
      Signal::Heard(Heard::Done) => return Some(fault.filter(|_| !spoke).map_or(Said::Done, failed)),
      Signal::Heard(Heard::Failed(e)) => return Some(Said::Failed { reason: "unavailable", detail: Some(e) }),
      Signal::Fault(_) | Signal::Stop => {
        if let Signal::Fault(f) = signal {
          fault = fault.or(Some(f));
        }
        if stream.take().is_some() {
          take.stop();
          give_up = Instant::now() + LAST_WORDS;
        } else if Instant::now() >= give_up {
          return Some(Said::Done);
        }
      }
    }
  }
}
