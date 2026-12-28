//! Speech to text for the prompt field: the default microphone into the system's speech recognizer, whose words go to the
//! page as they come (WebviewMsg `dictation`, HostMsg `dictation`). Recognition runs on this Mac wherever the language
//! has a model here; otherwise Apple's servers do it, a minute at most. Everything below runs on the main thread: the
//! recognizer answers there, the permission prompts are brought back to it

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use acpira_desktop::dictation::{Transcript, languages};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_avf_audio::{AVAudioApplication, AVAudioEngine, AVAudioPCMBuffer, AVAudioTime};
use objc2_foundation::{NSError, NSLocale, NSString};
use objc2_speech::{
  SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask, SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
};

/// How long the last words may take after the microphone is off
const LAST_WORDS: Duration = Duration::from_millis(1500);

pub enum Update {
  /// The microphone is on, in this language
  Listening(String),
  /// Everything said so far
  Text(String),
  Done,
  /// `microphone` / `speech`: the permission is missing; `off`: Siri and Dictation are off; `unavailable`: anything else
  Failed(&'static str),
}

/// Reaches the page; called on the main thread
pub type Sink = Arc<dyn Fn(Update) + Send + Sync>;
/// Runs a piece of work on the main thread, after `delay`
pub type Later = Arc<dyn Fn(Duration, Box<dyn FnOnce() + Send>) + Send + Sync>;

struct Session {
  id: u64,
  sink: Sink,
  engine: Retained<AVAudioEngine>,
  request: Retained<SFSpeechAudioBufferRecognitionRequest>,
  task: Option<Retained<SFSpeechRecognitionTask>>,
  _recognizer: Retained<SFSpeechRecognizer>,
  transcript: Transcript,
}

thread_local! {
  static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
  // The newest start: an answer to a permission prompt counts only for it
  static LAST: Cell<u64> = const { Cell::new(0) };
}

fn next_id() -> u64 {
  LAST.with(|l| {
    l.set(l.get() + 1);
    l.get()
  })
}

/// The user's languages the recognizer knows, the system's first one leading. Main thread only
pub fn user_languages() -> Vec<String> {
  // SAFETY: class methods without preconditions; both collections hold what their types say
  let (preferred, supported) = unsafe { (NSLocale::preferredLanguages(), SFSpeechRecognizer::supportedLocales()) };
  let preferred: Vec<String> = preferred.iter().map(|l| l.to_string()).collect();
  let supported: Vec<String> = supported.iter().map(|l| l.localeIdentifier().to_string()).collect();
  languages(&preferred, &supported)
}

/// Listens in `lang`, or in the user's first language; the first time the system asks for both permissions. A dictation
/// already running ends first. Main thread only, inside an app bundle that says what it wants the microphone for
pub fn start(lang: Option<String>, sink: Sink, later: Later) {
  abandon();
  let id = next_id();
  let ask_microphone = {
    let (sink, later) = (sink.clone(), later.clone());
    move || {
      let handler = RcBlock::new(move |granted: objc2::runtime::Bool| {
        let (sink, lang) = (sink.clone(), lang.clone());
        later(Duration::ZERO, Box::new(move || {
          if LAST.with(Cell::get) != id {
            return;
          }
          if granted.as_bool() { listen(id, lang, sink) } else { sink(Update::Failed("microphone")) }
        }));
      });
      // SAFETY: the block takes the BOOL the method hands it and is kept by the system until it has answered
      unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&handler) };
    }
  };
  let handler = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
    let (sink, ask) = (sink.clone(), ask_microphone.clone());
    later(Duration::ZERO, Box::new(move || {
      if LAST.with(Cell::get) != id {
        return;
      }
      if status == SFSpeechRecognizerAuthorizationStatus::Authorized { ask() } else { sink(Update::Failed("speech")) }
    }));
  });
  // SAFETY: as above
  unsafe { SFSpeechRecognizer::requestAuthorization(&handler) };
}

fn listen(id: u64, lang: Option<String>, sink: Sink) {
  let known = user_languages();
  let Some(lang) = lang.filter(|l| known.contains(l)).or_else(|| known.first().cloned()) else { return sink(Update::Failed("unavailable")) };
  // SAFETY: plain calls on objects made here. The tap runs on an audio thread and only appends to the request, which
  // takes buffers from any thread; a format without channels (no input device) would raise, so it is checked first
  let started = unsafe {
    let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(&lang));
    let Some(recognizer) = SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale).filter(|r| r.isAvailable()) else {
      return sink(Update::Failed("unavailable"));
    };
    let request = SFSpeechAudioBufferRecognitionRequest::new();
    request.setShouldReportPartialResults(true);
    request.setAddsPunctuation(true);
    request.setRequiresOnDeviceRecognition(recognizer.supportsOnDeviceRecognition());
    let engine = AVAudioEngine::new();
    let input = engine.inputNode();
    let format = input.outputFormatForBus(0);
    if format.channelCount() == 0 || format.sampleRate() <= 0.0 {
      return sink(Update::Failed("unavailable"));
    }
    let heard = request.clone();
    let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| heard.appendAudioPCMBuffer(buffer.as_ref()));
    input.installTapOnBus_bufferSize_format_block(0, 1024, Some(&format), RcBlock::as_ptr(&tap));
    engine.prepare();
    let on = engine.startAndReturnError();
    if on.is_err() {
      input.removeTapOnBus(0);
    }
    on.map(|()| Session { id, sink: sink.clone(), engine, request, task: None, _recognizer: recognizer, transcript: Transcript::default() })
  };
  let session = match started {
    Ok(s) => s,
    Err(e) => {
      crate::app::log(&format!("dictation: the microphone did not start: {}", e.localizedDescription()));
      return sink(Update::Failed("unavailable"));
    }
  };
  let (recognizer, request) = (session._recognizer.clone(), session.request.clone());
  SESSION.with(|s| *s.borrow_mut() = Some(session));
  let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
    // SAFETY: each is nil or a live object for the length of the call
    unsafe { heard(id, result.as_ref(), error.as_ref()) }
  });
  // SAFETY: the recognizer calls the block on its queue, the main one, until the final result or an error
  let task = unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler) };
  SESSION.with(|s| {
    if let Some(s) = s.borrow_mut().as_mut().filter(|s| s.id == id) {
      s.task = Some(task);
    }
  });
  sink(Update::Listening(lang));
}

fn heard(id: u64, result: Option<&SFSpeechRecognitionResult>, error: Option<&NSError>) {
  // SAFETY: getters on a live result
  let result = result.map(|r| unsafe { (r.bestTranscription().formattedString().to_string(), r.speechRecognitionMetadata().is_some(), r.isFinal()) });
  let last = error.is_some() || result.as_ref().is_some_and(|r| r.2);
  let told = SESSION.with(|s| {
    let mut s = s.borrow_mut();
    let s = s.as_mut().filter(|s| s.id == id)?;
    if let Some((text, end, last)) = &result {
      s.transcript.update(text, *end, *last);
    }
    Some((s.sink.clone(), s.transcript.text()))
  });
  let Some((sink, text)) = told else { return };
  let silent = text.is_empty();
  if !silent {
    sink(Update::Text(text));
  }
  if last {
    abandon();
    match error {
      // Nothing heard is no failure (kAFAssistantErrorDomain 1110), nor is an error after words or a stop (216, 301)
      Some(e) if silent && ![1110, 216, 301].contains(&e.code()) => {
        crate::app::log(&format!("dictation: {} {}: {}", e.domain(), e.code(), e.localizedDescription()));
        sink(Update::Failed(if e.domain().to_string() == "kLSRErrorDomain" && e.code() == 201 { "off" } else { "unavailable" }));
      }
      _ => sink(Update::Done),
    }
  }
}

fn microphone_off(s: &Session) {
  // SAFETY: the engine and its tap were set up in `listen`; stopping twice does nothing
  unsafe {
    s.engine.stop();
    s.engine.inputNode().removeTapOnBus(0);
    s.request.endAudio();
  }
}

/// The microphone goes off at once; the last words follow, then `Done`. Main thread only
pub fn stop(later: &Later) {
  let Some((id, sink)) = SESSION.with(|s| s.borrow().as_ref().map(|s| {
    microphone_off(s);
    (s.id, s.sink.clone())
  })) else {
    // Still at a permission prompt: its answer starts nothing
    next_id();
    return;
  };
  later(LAST_WORDS, Box::new(move || {
    if SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.id == id)) {
      abandon();
      sink(Update::Done);
    }
  }));
}

/// Ends without another word to the page. Main thread only
pub fn abandon() {
  next_id();
  // Taken out before it is torn down: cancelling may call the result handler back at once
  if let Some(s) = SESSION.with(|s| s.borrow_mut().take()) {
    microphone_off(&s);
    if let Some(task) = &s.task {
      // SAFETY: a plain call on the live task
      unsafe { task.cancel() };
    }
  }
}
