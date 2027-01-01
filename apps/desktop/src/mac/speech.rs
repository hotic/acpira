//! The system's own speech recognizer for the page's prompt fields, beside the offline model of `acpira voice`
//! (docs/dev/voice.md): it answers the page's `voice` messages that name the engine `system`. Recognition runs on this
//! Mac wherever the language has a model here; otherwise Apple's servers do it, a minute at most. One dictation in the
//! whole app. It lives on the main thread: the recognizer answers there, and the permission prompts are brought back to it

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use acpira_desktop::speech::{Meter, Transcript, languages};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, msg_send};
use objc2_avf_audio::{AVAudioApplication, AVAudioEngine, AVAudioInputNode, AVAudioPCMBuffer, AVAudioTime};
use objc2_foundation::{NSArray, NSError, NSLocale, NSString};
use objc2_speech::{
  SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask, SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
};
use parking_lot::Mutex;
use serde_json::{Value, json};

/// How long the last words may take after the microphone is off
const LAST_WORDS: Duration = Duration::from_millis(1500);
/// What Apple asks to stay under
const MAX_WORDS: usize = 100;

/// To the page that asked; from any thread
type Sink = Arc<dyn Fn(Value) + Send + Sync>;

/// The dictation of the moment, known on every thread: which of a page's messages are for it
struct Active {
  view: String,
  id: u64,
  run: u64,
}
static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);
static RUNS: AtomicU64 = AtomicU64::new(0);

/// Without a microphone while a permission prompt is still up
struct Take {
  run: u64,
  sink: Sink,
  microphone: Option<Microphone>,
}

struct Microphone {
  engine: Retained<AVAudioEngine>,
  request: Retained<SFSpeechAudioBufferRecognitionRequest>,
  task: Option<Retained<SFSpeechRecognitionTask>>,
  recognizer: Retained<SFSpeechRecognizer>,
  transcript: Transcript,
}

thread_local! {
  static TAKE: RefCell<Option<Take>> = const { RefCell::new(None) };
}

fn main_thread(work: impl FnOnce() + Send + 'static) {
  let _ = crate::app::app().handle.run_on_main_thread(work);
}

/// A page's `voice` message. False for one that is not, or not only, for this recognizer
pub fn on_message(view: &str, m: &Value, post: impl Fn(Value) + Send + Sync + 'static) -> bool {
  let id = m["id"].as_u64().unwrap_or_default();
  let mine = || ACTIVE.lock().as_ref().filter(|a| a.view == view && a.id == id).map(|a| a.run);
  match m["op"].as_str() {
    Some("info") => {
      main_thread(move || post(json!({ "type": "voice", "state": "system", "langs": user_languages() })));
      false
    }
    Some("start") if m["engine"] == "system" => {
      let run = RUNS.fetch_add(1, Ordering::Relaxed) + 1;
      *ACTIVE.lock() = Some(Active { view: view.to_owned(), id, run });
      let sink: Sink = Arc::new(move |mut m| {
        m["type"] = "voice".into();
        m["id"] = id.into();
        post(m);
      });
      let want = Want {
        lang: m["lang"].as_str().unwrap_or_default().to_owned(),
        device: m["device"].as_str().map(str::to_owned),
        words: m["words"].as_array().into_iter().flatten().filter_map(Value::as_str).take(MAX_WORDS).map(str::to_owned).collect(),
      };
      main_thread(move || start(run, sink, want));
      true
    }
    Some("stop") => mine().map(|run| main_thread(move || stop(run))).is_some(),
    Some("cancel") => mine().map(|run| main_thread(move || drop(take(run)))).is_some(),
    _ => false,
  }
}

/// The page of `view` closed or reloads
pub fn page_gone(view: &str) {
  if let Some(run) = ACTIVE.lock().as_ref().filter(|a| a.view == view).map(|a| a.run) {
    main_thread(move || drop(take(run)));
  }
}

struct Want {
  lang: String,
  device: Option<String>,
  words: Vec<String>,
}

/// Takes the dictation `run` out, which ends it; None when it has ended already
fn take(run: u64) -> Option<Take> {
  let t = TAKE.with(|t| t.borrow_mut().take_if(|t| t.run == run))?;
  ACTIVE.lock().take_if(|a| a.run == run);
  Some(t)
}

impl Drop for Take {
  fn drop(&mut self) {
    if let Some(m) = &self.microphone {
      m.off();
      if let Some(task) = &m.task {
        // SAFETY: a plain call on the live task. It may call the result handler back at once, which finds no take
        unsafe { task.cancel() };
      }
    }
  }
}

impl Microphone {
  fn off(&self) {
    // SAFETY: the engine and its tap were set up in `listen`; stopping twice does nothing
    unsafe {
      self.engine.stop();
      self.engine.inputNode().removeTapOnBus(0);
      self.request.endAudio();
    }
  }
}

fn finish(run: u64, last: Value) {
  if let Some(t) = take(run) {
    (t.sink)(last);
  }
}

fn failed(reason: &str) -> Value {
  json!({ "state": "failed", "reason": reason })
}

/// The user's languages the recognizer knows, the system's first one leading. Main thread only
fn user_languages() -> Vec<String> {
  // SAFETY: class methods without preconditions; both collections hold what their types say
  let (preferred, supported) = unsafe { (NSLocale::preferredLanguages(), SFSpeechRecognizer::supportedLocales()) };
  let preferred: Vec<String> = preferred.iter().map(|l| l.to_string()).collect();
  let supported: Vec<String> = supported.iter().map(|l| l.localeIdentifier().to_string()).collect();
  languages(&preferred, &supported)
}

/// The first time the system asks for both permissions, one after the other
fn start(run: u64, sink: Sink, want: Want) {
  // Another window's dictation ends with this one, and its page hears so
  if let Some(before) = TAKE.with(|t| t.borrow_mut().replace(Take { run, sink, microphone: None })) {
    (before.sink)(json!({ "state": "done" }));
  }
  let want = Arc::new(want);
  let ask_microphone = move || {
    let handler = RcBlock::new(move |granted: objc2::runtime::Bool| {
      let want = want.clone();
      main_thread(move || if granted.as_bool() { listen(run, &want) } else { finish(run, failed("microphone")) });
    });
    // SAFETY: the block takes the BOOL the method hands it and is kept by the system until it has answered
    unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&handler) };
  };
  let handler = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
    let ask = ask_microphone.clone();
    main_thread(move || if status == SFSpeechRecognizerAuthorizationStatus::Authorized { ask() } else { finish(run, failed("speech")) });
  });
  // SAFETY: as above
  unsafe { SFSpeechRecognizer::requestAuthorization(&handler) };
}

fn listen(run: u64, want: &Want) {
  // Cancelled while a prompt was up
  let Some(sink) = TAKE.with(|t| t.borrow().as_ref().filter(|t| t.run == run).map(|t| t.sink.clone())) else { return };
  let microphone = match open(want, sink.clone()) {
    Ok(m) => m,
    Err(e) => {
      crate::app::log(&format!("speech: {e}"));
      return finish(run, failed("unavailable"));
    }
  };
  let (recognizer, request) = (microphone.recognizer.clone(), microphone.request.clone());
  TAKE.with(|t| {
    if let Some(t) = t.borrow_mut().as_mut() {
      t.microphone = Some(microphone);
    }
  });
  let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
    // SAFETY: each is nil or a live object for the length of the call
    unsafe { heard(run, result.as_ref(), error.as_ref()) }
  });
  // SAFETY: the recognizer calls the block on its queue, the main one, until the final result or an error
  let task = unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler) };
  TAKE.with(|t| {
    if let Some(m) = t.borrow_mut().as_mut().filter(|t| t.run == run).and_then(|t| t.microphone.as_mut()) {
      m.task = Some(task);
    }
  });
  sink(json!({ "state": "listening" }));
}

fn open(want: &Want, sink: Sink) -> Result<Microphone, String> {
  // SAFETY: plain calls on objects made here. The tap runs on an audio thread and only reads the buffer it is given and
  // appends it to the request, which takes buffers from any thread. A tap whose format has no channels (no input
  // device) or another rate than the hardware raises, so both are checked first
  unsafe {
    let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(&want.lang));
    let recognizer = SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale)
      .filter(|r| r.isAvailable())
      .ok_or_else(|| format!("no recognizer for {}", want.lang))?;
    let request = SFSpeechAudioBufferRecognitionRequest::new();
    request.setShouldReportPartialResults(true);
    request.setAddsPunctuation(true);
    request.setRequiresOnDeviceRecognition(recognizer.supportsOnDeviceRecognition());
    let words: Vec<_> = want.words.iter().map(|w| NSString::from_str(w)).collect();
    request.setContextualStrings(&NSArray::from_retained_slice(&words));
    let engine = AVAudioEngine::new();
    let input = engine.inputNode();
    // Before anything reads the node's format, which is the chosen device's from then on
    if let Some(device) = &want.device {
      choose(&input, device);
    }
    let format = input.outputFormatForBus(0);
    let rate = format.sampleRate();
    if format.channelCount() == 0 || rate <= 0.0 || rate != input.inputFormatForBus(0).sampleRate() {
      return Err(format!("the microphone's format is {rate} Hz, {} channels", format.channelCount()));
    }
    let heard = request.clone();
    let meter = Mutex::new(Meter::new(rate as u32));
    let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
      let buffer = buffer.as_ref();
      heard.appendAudioPCMBuffer(buffer);
      let channels = buffer.floatChannelData();
      if !channels.is_null() {
        let levels = meter.lock().push(std::slice::from_raw_parts((*channels).as_ptr(), buffer.frameLength() as usize));
        if !levels.is_empty() {
          sink(json!({ "state": "level", "levels": levels }));
        }
      }
    });
    input.installTapOnBus_bufferSize_format_block(0, 1024, Some(&format), RcBlock::as_ptr(&tap));
    engine.prepare();
    if let Err(e) = engine.startAndReturnError() {
      input.removeTapOnBus(0);
      return Err(format!("the microphone did not start: {}", e.localizedDescription()));
    }
    Ok(Microphone { engine, request, task: None, recognizer, transcript: Transcript::default() })
  }
}

fn heard(run: u64, result: Option<&SFSpeechRecognitionResult>, error: Option<&NSError>) {
  // SAFETY: getters on a live result
  let result = result.map(|r| unsafe { (r.bestTranscription().formattedString().to_string(), r.speechRecognitionMetadata().is_some(), r.isFinal()) });
  let last = error.is_some() || result.as_ref().is_some_and(|r| r.2);
  let told = TAKE.with(|t| {
    let mut t = t.borrow_mut();
    let t = t.as_mut().filter(|t| t.run == run)?;
    let m = t.microphone.as_mut()?;
    if let Some((text, end, last)) = &result {
      m.transcript.update(text, *end, *last);
    }
    Some((t.sink.clone(), m.transcript.text()))
  });
  let Some((sink, text)) = told else { return };
  let silent = text.is_empty();
  if !silent {
    sink(json!({ "state": "text", "text": text }));
  }
  if last {
    finish(run, match error {
      // Nothing heard is no failure (kAFAssistantErrorDomain 1110), nor is an error after words or a stop (216, 301)
      Some(e) if silent && ![1110, 216, 301].contains(&e.code()) => {
        crate::app::log(&format!("speech: {} {}: {}", e.domain(), e.code(), e.localizedDescription()));
        // Siri and Dictation are both switched off
        failed(if e.domain().to_string() == "kLSRErrorDomain" && e.code() == 201 { "off" } else { "unavailable" })
      }
      _ => json!({ "state": "done" }),
    });
  }
}

/// The microphone goes off at once; the last words follow, then `done`
fn stop(run: u64) {
  let on = TAKE.with(|t| t.borrow().as_ref().filter(|t| t.run == run).and_then(|t| t.microphone.as_ref()).map(Microphone::off).is_some());
  if !on {
    // Still at a permission prompt: its answer starts nothing
    return finish(run, json!({ "state": "done" }));
  }
  std::thread::spawn(move || {
    std::thread::sleep(LAST_WORDS);
    main_thread(move || finish(run, json!({ "state": "done" })));
  });
}

#[repr(C)]
struct PropertyAddress {
  selector: u32,
  scope: u32,
  element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
  fn AudioObjectGetPropertyData(object: u32, address: *const PropertyAddress, in_size: u32, input: *const c_void, size: *mut u32, out: *mut c_void) -> i32;
}

/// Records from the device the settings name (`coreaudio:<uid>`, acpira-voice capture); an unplugged one leaves the
/// system's default in place
fn choose(input: &AVAudioInputNode, device: &str) {
  const SYSTEM: u32 = 1;
  let uid = NSString::from_str(device.strip_prefix("coreaudio:").unwrap_or(device));
  let uid: *const NSString = &raw const *uid;
  let address = PropertyAddress { selector: u32::from_be_bytes(*b"uidd"), scope: u32::from_be_bytes(*b"glob"), element: 0 };
  let (mut id, mut size) = (0u32, size_of::<u32>() as u32);
  // SAFETY: kAudioHardwarePropertyTranslateUIDToDevice reads a CFStringRef (toll-free bridged to NSString) and writes an
  // AudioDeviceID, both given with their sizes and alive for the call
  let status = unsafe {
    AudioObjectGetPropertyData(SYSTEM, &address, size_of::<*const NSString>() as u32, (&raw const uid).cast(), &mut size, (&raw mut id).cast())
  };
  if status != 0 || id == 0 {
    return;
  }
  // SAFETY: AVAudioIONode's AUAudioUnit is the unit bridged to AUHAL, whose setDeviceID:error: takes an AudioDeviceID
  let set: Result<(), Retained<NSError>> = unsafe {
    let unit: Option<Retained<AnyObject>> = msg_send![input, AUAudioUnit];
    let Some(unit) = unit else { return };
    msg_send![&*unit, setDeviceID: id, error: _]
  };
  if let Err(e) = set {
    crate::app::log(&format!("speech: the chosen microphone was refused: {}", e.localizedDescription()));
  }
}
