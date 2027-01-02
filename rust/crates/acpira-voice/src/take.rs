//! One recording becoming text. A thread owns the models and the session (which borrows them); whoever records pushes
//! audio into it and hears the text back, whole each time

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Instant;

use tinyasr::{Models, Options, Session};

use crate::packs::{Pack, Store, VAD};
use crate::resample::Resampler;
use crate::script;
use crate::transcript::Transcript;

/// How much each piece of a word of `TakeOpts::words` adds to its odds. At 2.0 names turn up that nobody said, and at
/// tinyasr's own 1.3 Chinese words are missed more often (docs/dev/voice.md)
const WORDS_SCORE: f32 = 1.6;

/// A pack read into memory; one serves any number of takes
pub struct Voice {
  pack: &'static str,
  models: Models,
}

impl Voice {
  /// ~0.1 s on a computer
  pub fn load(store: &Store, pack: &Pack) -> Result<Voice, String> {
    let mut models = Models::load_file(store.path(&pack.model), store.path(&VAD)).map_err(str::to_owned)?;
    // The bigger steps gain little past a few cores, and the rest of the machine is running agents
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    models.set_threads((cores / 2).clamp(1, 4));
    Ok(Voice { pack: pack.id, models })
  }

  pub fn pack(&self) -> &'static str {
    self.pack
  }
}

pub struct TakeOpts {
  /// The microphone's sample rate
  pub rate: u32,
  /// One of the pack's languages
  pub lang: String,
  /// Chinese comes out in Simplified characters, whichever script the recognizer wrote
  pub simplified: bool,
  /// Names and terms to lean towards
  pub words: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
  /// Everything said so far
  Text(String),
  /// After `stop`: the final text came before this
  Done,
  Failed(String),
}

enum Msg {
  Audio(Vec<f32>),
  Stop,
}

/// Dropping it ends the take without another word
pub struct Take {
  tx: Sender<Msg>,
}

impl Take {
  /// `voice` runs on the take's thread: audio pushed while the models are still being read waits for them
  pub fn start(
    opts: TakeOpts,
    voice: impl FnOnce() -> Result<Arc<Voice>, String> + Send + 'static,
    on: impl Fn(Heard) + Send + 'static,
  ) -> Take {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
      let run = voice().and_then(|v| listen(&v.models, opts, &rx, &on));
      match run {
        Ok(true) => on(Heard::Done),
        Ok(false) => {}
        Err(e) => on(Heard::Failed(e)),
      }
    });
    Take { tx }
  }

  /// Mono samples at the rate the take started with
  pub fn push(&self, samples: Vec<f32>) {
    let _ = self.tx.send(Msg::Audio(samples));
  }

  /// No more audio: the last words follow, then `Heard::Done`
  pub fn stop(&self) {
    let _ = self.tx.send(Msg::Stop);
  }
}

/// True after `stop`, false once the take was dropped
fn listen(models: &Models, opts: TakeOpts, rx: &Receiver<Msg>, on: &impl Fn(Heard)) -> Result<bool, String> {
  // Without a real clock the session estimates its own cost and, in a long sentence, re-decodes without pause
  let began = Instant::now();
  let clock: Box<dyn Fn() -> f64> = Box::new(move || began.elapsed().as_secs_f64());
  // `low_cpu` rewrites the words already shown less often, and the final text is the same
  let mut session = Session::new(models, &opts.lang, Options { clock: Some(clock), low_cpu: true, ..Options::default() })?;
  let words: Vec<&str> = opts.words.iter().map(String::as_str).collect();
  session.set_context_phrases(&words, WORDS_SCORE);
  let mut resampler = Resampler::new(opts.rate);
  let mut transcript = Transcript::default();
  let mut shown = String::new();
  let mut say = |text: String| {
    let text = if opts.simplified { script::simplified(&text) } else { text };
    if text != shown {
      on(Heard::Text(text.clone()));
      shown = text;
    }
  };
  loop {
    let Ok(first) = rx.recv() else { return Ok(false) };
    // Everything that queued up meanwhile goes in at once, so a slow pass is caught up with rather than trailed
    let (mut audio, mut stop) = (vec![], false);
    let mut next = Some(first);
    while let Some(m) = next {
      match m {
        Msg::Audio(samples) => audio.extend(samples),
        Msg::Stop => {
          stop = true;
          break;
        }
      }
      next = match rx.try_recv() {
        Ok(m) => Some(m),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => return Ok(false),
      };
    }
    if transcript.apply(session.push(&resampler.push(&audio))) {
      say(transcript.so_far());
    }
    if stop {
      transcript.apply(session.finish());
      say(transcript.text());
      return Ok(true);
    }
  }
}
