//! GTK frame timings for the GdkWindow. Do not request redraws: idle GTK frames are not presentation evidence.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gtk::{gdk, glib, prelude::*};

use super::{Frame, Samples, WebviewWindow, env};

pub(super) const KIND: &str = "linux-gdk-frame-clock";
pub(super) const REFRESH_SOURCE: &str = "GdkMonitor.refreshRate";

fn gdk_window(window: &WebviewWindow) -> Option<gdk::Window> {
  window.gtk_window().ok()?.window()
}

pub(super) fn available(window: &WebviewWindow) -> bool {
  gdk_window(window).and_then(|w| w.frame_clock()).is_some()
}

pub(super) fn refresh(window: &WebviewWindow) -> Option<f64> {
  let gdk = gdk_window(window)?;
  let rate = gdk.display().monitor_at_window(&gdk)?.refresh_rate();
  (rate > 0).then_some(f64::from(rate) / 1000.0)
}

struct Sampler {
  samples: Samples,
  next: Cell<i64>,
  clock_offset_ms: f64,
}

impl Sampler {
  fn collect(&self, clock: &gdk::FrameClock, finish: bool) {
    let entered = Instant::now();
    let now = env::ms_at(entered);
    let current = clock.frame_counter();
    let next = self.next.get();
    let first = next.max(clock.history_start());
    let mut capture = self.samples.lock();
    capture.samples_omitted += first.saturating_sub(next) as u64;
    // Wayland feedback may complete an older frame after the signal. Keep a short pending tail; older incomplete
    // timings are recorded as such, never promoted to a compositor presentation time.
    let ms = |micros: f64| self.clock_offset_ms + micros / 1000.0;
    for number in first..=current {
      if let Some(t) = clock.timings(number) {
        let complete = t.is_complete();
        if !finish && !complete && number > current - 8 {
          break;
        }
        let frame_time = ms(t.frame_time() as f64);
        let presentation = t.presentation_time().map(|us| ms(us.get() as f64));
        capture.push(Frame {
          host_ms: presentation.unwrap_or(frame_time),
          observed_host_ms: now,
          sequence: number,
          refresh_interval_ms: t.refresh_interval().map(|us| us.get() as f64 / 1000.0),
          frame_time_host_ms: Some(frame_time),
          presentation_host_ms: presentation,
          timings_complete: complete,
          ..Frame::default()
        });
      } else if !finish && number == current {
        break;
      } else {
        capture.samples_omitted += 1;
      }
      self.next.set(number + 1);
    }
    capture.charge(entered);
  }
}

pub(super) struct Handle {
  clock: gdk::FrameClock,
  signal: Option<glib::SignalHandlerId>,
  sampler: Rc<Sampler>,
}

impl Handle {
  pub(super) fn start(window: &WebviewWindow, samples: Samples, _start_ms: f64) -> Result<Self, String> {
    let clock = gdk_window(window).and_then(|w| w.frame_clock()).ok_or("the GTK window has no GdkFrameClock")?;
    let before = env::host_ms();
    let glib_ms = glib::monotonic_time() as f64 / 1000.0;
    let clock_offset_ms = (before + env::host_ms()) / 2.0 - glib_ms;
    let sampler = Rc::new(Sampler { samples, next: Cell::new(clock.frame_counter() + 1), clock_offset_ms });
    let reader = sampler.clone();
    let signal = clock.connect_after_paint(move |clock| reader.collect(clock, false));
    Ok(Self { clock, signal: Some(signal), sampler })
  }

  pub(super) fn stop(&mut self) {
    if let Some(signal) = self.signal.take() {
      self.clock.disconnect(signal);
      self.sampler.collect(&self.clock, true);
    }
  }
}

impl Drop for Handle {
  fn drop(&mut self) {
    self.stop();
  }
}
