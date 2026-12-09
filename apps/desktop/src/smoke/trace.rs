//! Native timing samples. The `kind` identifies the evidence: display ticks, compositor timings, or GTK frame timings.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Value, json};
use tauri::WebviewWindow;

use super::{env, on_main};

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use mac as platform;
#[cfg(windows)]
use win as platform;

pub(super) const KIND: &str = platform::KIND;
const LIMIT: usize = 40_000;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Frame {
  /// Native timestamp mapped to the process clock; see kind for what it actually measures.
  host_ms: f64,
  observed_host_ms: f64,
  refresh_interval_ms: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  frame_time_host_ms: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  presentation_host_ms: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  vblank_host_ms: Option<f64>,
  sequence: i64,
  #[cfg(windows)]
  dwm: Option<win::Counters>,
  #[cfg(target_os = "linux")]
  timings_complete: bool,
}

struct Capture {
  frames: Vec<Frame>,
  samples_omitted: u64,
  overhead_ms: f64,
  missed: Option<u64>,
  dropped: Option<u64>,
  error: Option<String>,
}

type Samples = Arc<Mutex<Capture>>;

impl Capture {
  fn new() -> Self {
    Self { frames: Vec::with_capacity(LIMIT), samples_omitted: 0, overhead_ms: 0.0, missed: None, dropped: None, error: None }
  }

  fn push(&mut self, frame: Frame) {
    if self.frames.len() < LIMIT {
      self.frames.push(frame);
    } else {
      self.samples_omitted += 1;
    }
  }

  fn charge(&mut self, entered: Instant) {
    self.overhead_ms += entered.elapsed().as_secs_f64() * 1000.0;
  }
}

struct Active {
  id: String,
  start_ms: f64,
  window: WebviewWindow,
  occluded: Option<bool>,
  refresh_hz: Option<f64>,
  samples: Samples,
  handle: platform::Handle,
}

thread_local! {
  static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

pub(super) fn refresh(window: &WebviewWindow) -> (Option<f64>, Option<&'static str>) {
  let hz = platform::refresh(window);
  (hz, hz.map(|_| platform::REFRESH_SOURCE))
}

pub(super) fn available(window: &WebviewWindow) -> bool {
  platform::available(window)
}

pub(super) async fn start(window: WebviewWindow, visual: bool) -> Result<Value, String> {
  if visual {
    return Err("sampleVisual is unavailable in the native timing collector; use screenshot separately".into());
  }
  on_main(move || {
    ACTIVE.with_borrow_mut(|active| {
      if active.is_some() {
        return Err("a native trace is already running".into());
      }
      let id = uuid::Uuid::new_v4().to_string();
      let samples = Arc::new(Mutex::new(Capture::new()));
      let refresh_hz = platform::refresh(&window);
      let occluded = env::occluded(&window);
      let start_ms = env::host_ms();
      let handle = platform::Handle::start(&window, samples.clone(), start_ms)?;
      let reply = json!({ "traceId": id, "kind": KIND, "startHostMs": start_ms });
      *active = Some(Active { id, start_ms, window, occluded, refresh_hz, samples, handle });
      Ok(reply)
    })
  })
  .await
  .ok_or("the app is quitting")?
}

pub(super) async fn stop(id: Option<String>) -> Result<Value, String> {
  let (active, end_ms, end_occluded) = on_main(move || {
    ACTIVE.with_borrow_mut(|slot| {
      let current = slot.as_ref().ok_or("there is no active native trace")?;
      if id.is_some_and(|id| current.id != id) {
        return Err("traceId does not match the active trace");
      }
      let end_ms = env::host_ms();
      let mut active = slot.take().ok_or("there is no active native trace")?;
      active.handle.stop();
      let end_occluded = env::occluded(&active.window);
      Ok((
        Report {
          id: active.id,
          start_ms: active.start_ms,
          occluded: active.occluded,
          refresh_hz: active.refresh_hz,
          samples: active.samples,
        },
        end_ms,
        end_occluded,
      ))
    })
  })
  .await
  .ok_or("the app is quitting")??;
  tokio::task::spawn_blocking(move || active.finish(end_ms, end_occluded)).await.map_err(|e| e.to_string())
}

struct Report {
  id: String,
  start_ms: f64,
  occluded: Option<bool>,
  refresh_hz: Option<f64>,
  samples: Samples,
}

impl Report {
  fn finish(self, end_ms: f64, end_occluded: Option<bool>) -> Value {
    let mut capture = self.samples.lock();
    let mut frames = std::mem::take(&mut capture.frames);
    #[cfg(target_os = "macos")]
    let basis = "displayTick";
    #[cfg(windows)]
    let basis = if frames.first().is_some_and(|f| f.presentation_host_ms == Some(f.host_ms)) { "dwmPresentation" } else { "dwmVblank" };
    #[cfg(target_os = "linux")]
    let basis = if !frames.is_empty() && frames.iter().all(|f| f.presentation_host_ms.is_some()) {
      "gdkPresentation"
    } else {
      // Do not mix paint and presentation timestamps in one interval distribution.
      for frame in &mut frames {
        if let Some(time) = frame.frame_time_host_ms {
          frame.host_ms = time;
        }
      }
      "gdkFrameTime"
    };
    // CoreVideo's output can be the upcoming tick. Exclude it if it lies past the recorded stop boundary.
    frames.retain(|frame| frame.host_ms >= self.start_ms && frame.host_ms <= end_ms);
    frames.sort_unstable_by(|a, b| a.host_ms.total_cmp(&b.host_ms));
    let mut intervals: Vec<f64> = frames.windows(2).map(|w| w[1].host_ms - w[0].host_ms).filter(|&ms| ms > 0.0).collect();
    intervals.sort_unstable_by(f64::total_cmp);
    let count = intervals.len();
    let mean = (count != 0).then(|| intervals.iter().sum::<f64>() / count as f64);
    let percentile = |q: usize| intervals.get((count * q).div_ceil(100).saturating_sub(1));
    let mut periods: Vec<_> = frames.iter().filter_map(|frame| frame.refresh_interval_ms).filter(|&ms| ms > 0.0).collect();
    periods.sort_unstable_by(f64::total_cmp);
    let hz = periods.get(periods.len() / 2).map(|period| 1000.0 / period).or(self.refresh_hz);
    json!({ "traceId": self.id, "kind": KIND, "startHostMs": self.start_ms, "endHostMs": end_ms, "refreshHz": hz,
      "frames": frames, "timeBasis": basis, "samplesOmitted": capture.samples_omitted, "error": capture.error,
      "windowOccludedStart": self.occluded, "windowOccludedEnd": end_occluded,
      "summary": { "count": frames.len(), "meanIntervalMs": mean, "p95IntervalMs": percentile(95),
        "p99IntervalMs": percentile(99), "maxIntervalMs": intervals.last(), "missedVsyncCount": capture.missed,
        "droppedFrames": capture.dropped, "overheadEstimateMs": capture.overhead_ms },
    })
  }
}

#[cfg(target_os = "macos")]
mod mac {
  use std::ffi::c_void;
  use std::ptr::null_mut;

  use objc2::msg_send;
  use objc2::runtime::AnyObject;
  use objc2_foundation::NSString;
  use parking_lot::Mutex;

  use super::{Frame, Samples, WebviewWindow, env};

  pub(super) const KIND: &str = "macos-cvdisplaylink";
  pub(super) const REFRESH_SOURCE: &str = "CVDisplayLink.nominalOutputVideoRefreshPeriod";
  type Link = *mut c_void;

  #[repr(C)]
  struct CvTime {
    value: i64,
    scale: i32,
    flags: i32,
  }

  #[repr(C)]
  struct Timestamp {
    version: u32,
    video_scale: i32,
    video_time: i64,
    host_time: u64,
    rate_scalar: f64,
    video_period: i64,
    // CVSMPTETime is 24 bytes, aligned to 4.
    smpte: [u32; 6],
    flags: u64,
    reserved: u64,
  }

  type Callback = extern "C" fn(Link, *const Timestamp, *const Timestamp, u64, *mut u64, *mut c_void) -> i32;

  #[link(name = "CoreVideo", kind = "framework")]
  unsafe extern "C" {
    fn CVDisplayLinkCreateWithCGDisplay(display: u32, link: *mut Link) -> i32;
    fn CVDisplayLinkSetOutputCallback(link: Link, callback: Callback, user: *mut c_void) -> i32;
    fn CVDisplayLinkStart(link: Link) -> i32;
    fn CVDisplayLinkStop(link: Link) -> i32;
    fn CVDisplayLinkRelease(link: Link);
    fn CVDisplayLinkGetNominalOutputVideoRefreshPeriod(link: Link) -> CvTime;
    fn CVGetCurrentHostTime() -> u64;
    fn CVGetHostClockFrequency() -> f64;
  }

  fn display_id(window: &WebviewWindow) -> Option<u32> {
    let win = window.ns_window().ok()? as *mut AnyObject;
    // SAFETY: live NSWindow on the main thread; NSScreenNumber is an NSNumber in deviceDescription.
    unsafe {
      let screen: *mut AnyObject = msg_send![win, screen];
      let desc: *mut AnyObject = msg_send![screen, deviceDescription];
      let number: *mut AnyObject = msg_send![desc, objectForKey: &*NSString::from_str("NSScreenNumber")];
      (!number.is_null()).then(|| msg_send![number, unsignedIntValue])
    }
  }

  struct OwnedLink(Link);

  impl OwnedLink {
    fn new(window: &WebviewWindow) -> Result<Self, String> {
      let id = display_id(window).ok_or("the window is not on a Quartz display")?;
      let mut raw = null_mut();
      // SAFETY: the display ID came from NSScreen and the output remains valid for this call.
      let status = unsafe { CVDisplayLinkCreateWithCGDisplay(id, &mut raw) };
      if status != 0 || raw.is_null() { Err(format!("CVDisplayLinkCreateWithCGDisplay: {status}")) } else { Ok(Self(raw)) }
    }
  }

  impl Drop for OwnedLink {
    fn drop(&mut self) {
      // SAFETY: the link is owned, and any configured callback has already been stopped.
      unsafe { CVDisplayLinkRelease(self.0) };
    }
  }

  pub(super) fn refresh(window: &WebviewWindow) -> Option<f64> {
    let link = OwnedLink::new(window).ok()?;
    // SAFETY: the link remains live for this call.
    let period = unsafe { CVDisplayLinkGetNominalOutputVideoRefreshPeriod(link.0) };
    (period.value > 0 && period.scale > 0 && period.flags & 1 == 0).then(|| f64::from(period.scale) / period.value as f64)
  }

  pub(super) fn available(window: &WebviewWindow) -> bool {
    OwnedLink::new(window).is_ok()
  }

  struct Context {
    samples: Samples,
    host_zero: u64,
    scale_ms: f64,
    process_ms: f64,
    previous_tick: Mutex<Option<(i64, i64)>>,
  }

  pub(super) struct Handle {
    link: OwnedLink,
    _context: Box<Context>,
    running: bool,
  }

  impl Handle {
    pub(super) fn start(window: &WebviewWindow, samples: Samples, _start_ms: f64) -> Result<Self, String> {
      let link = OwnedLink::new(window)?;
      let before = env::host_ms();
      // SAFETY: CoreVideo's clock queries take no arguments; output timestamps use the same timebase.
      let (host_zero, freq) = unsafe { (CVGetCurrentHostTime(), CVGetHostClockFrequency()) };
      let process_ms = (before + env::host_ms()) / 2.0;
      if !freq.is_finite() || freq <= 0.0 {
        return Err("CoreVideo host clock frequency unavailable".into());
      }
      let mut context = Box::new(Context { samples, host_zero, scale_ms: 1000.0 / freq, process_ms, previous_tick: Mutex::new(None) });
      // SAFETY: CVDisplayLink keeps this pointer only until stopped/released. The boxed context does not move.
      let set = unsafe { CVDisplayLinkSetOutputCallback(link.0, sample, (&raw mut *context).cast()) };
      if set != 0 {
        return Err(format!("CVDisplayLinkSetOutputCallback: {set}"));
      }
      // SAFETY: the live link's callback and context are installed, and the main thread owns the link.
      let status = unsafe { CVDisplayLinkStart(link.0) };
      if status != 0 {
        return Err(format!("CVDisplayLinkStart: {status}"));
      }
      Ok(Self { link, _context: context, running: true })
    }

    pub(super) fn stop(&mut self) {
      if self.running {
        // SAFETY: stop synchronizes with the display callback before the link and its context are released.
        let status = unsafe { CVDisplayLinkStop(self.link.0) };
        if status != 0 {
          self._context.samples.lock().error = Some(format!("CVDisplayLinkStop: {status}"));
        }
        self.running = false;
      }
    }
  }

  impl Drop for Handle {
    fn drop(&mut self) {
      self.stop();
    }
  }

  extern "C" fn sample(_link: Link, _now: *const Timestamp, output: *const Timestamp, _in: u64, _out: *mut u64, user: *mut c_void) -> i32 {
    let observed = std::time::Instant::now();
    if output.is_null() || user.is_null() {
      return 0;
    }
    // SAFETY: CoreVideo holds the output timestamp live for this callback; the owning link holds the boxed context live.
    let (output, context) = unsafe { (&*output, &*user.cast::<Context>()) };
    const HOST_VALID: u64 = 1 << 1;
    const PERIOD_VALID: u64 = 1 << 3;
    if output.flags & HOST_VALID != 0 {
      let host_ms = context.process_ms + (i128::from(output.host_time) - i128::from(context.host_zero)) as f64 * context.scale_ms;
      let period = (output.flags & PERIOD_VALID != 0 && output.video_scale > 0 && output.video_period > 0)
        .then(|| output.video_period as f64 * 1000.0 / f64::from(output.video_scale));
      let mut capture = context.samples.lock();
      // Only compare equal, valid video periods. A missing display callback is not a dropped WebKit frame.
      if period.is_some() && output.flags & 1 != 0 {
        let old = context.previous_tick.lock().replace((output.video_time, output.video_period));
        if let Some((previous, step)) = old
          && step == output.video_period
        {
          let gap = output.video_time.saturating_sub(previous);
          if gap >= step && gap % step == 0 {
            *capture.missed.get_or_insert(0) += (gap / step - 1) as u64;
          }
        }
      } else {
        *context.previous_tick.lock() = None;
      }
      capture.push(Frame {
        host_ms,
        observed_host_ms: env::ms_at(observed),
        refresh_interval_ms: period,
        vblank_host_ms: Some(host_ms),
        sequence: output.video_time,
        ..Frame::default()
      });
      capture.charge(observed);
    }
    0
  }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win;
