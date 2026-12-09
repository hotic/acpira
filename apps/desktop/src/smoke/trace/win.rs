//! Desktop-wide DWM counters; Windows 8.1 and newer require a null window handle for this API.

use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
use windows::Win32::Graphics::Gdi::{
  DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::PCWSTR;

use super::{Frame, Samples, WebviewWindow, env};

pub(super) const KIND: &str = "windows-dwm";
pub(super) const REFRESH_SOURCE: &str = "EnumDisplaySettingsW.dmDisplayFrequency";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Counters {
  frame_displayed: u64,
  frames_displayed: u64,
  frames_missed: u64,
  frames_dropped: u64,
  frame_complete: u64,
  qpc_vblank: u64,
  refresh_numerator: u32,
  refresh_denominator: u32,
}

impl From<DWM_TIMING_INFO> for Counters {
  fn from(t: DWM_TIMING_INFO) -> Self {
    Self {
      frame_displayed: t.cFrameDisplayed,
      frames_displayed: t.cFramesDisplayed,
      frames_missed: t.cFramesMissed,
      frames_dropped: t.cFramesDropped,
      frame_complete: t.cFrameComplete,
      qpc_vblank: t.qpcVBlank,
      refresh_numerator: t.rateRefresh.uiNumerator,
      refresh_denominator: t.rateRefresh.uiDenominator,
    }
  }
}

fn timing() -> windows::core::Result<DWM_TIMING_INFO> {
  let mut t = DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
  // SAFETY: the sized output is live and a null HWND requests global composition information.
  unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut t) }?;
  Ok(t)
}

pub(super) fn available(_window: &WebviewWindow) -> bool {
  timing().is_ok()
}

pub(super) fn refresh(window: &WebviewWindow) -> Option<f64> {
  let hwnd = window.hwnd().ok()?;
  let mut info = MONITORINFOEXW::default();
  info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
  let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
  // SAFETY: MonitorFromWindow is a query; the sized MonitorInfoEx contains the base struct followed by a NUL-terminated device name.
  let read = unsafe {
    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool()
      && EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool()
  };
  (read && mode.dmDisplayFrequency > 1).then_some(f64::from(mode.dmDisplayFrequency))
}

struct Qpc {
  zero: i64,
  ms_per_tick: f64,
  host_ms: f64,
}

impl Qpc {
  fn calibrate() -> Result<Self, String> {
    let (mut freq, mut zero) = (0, 0);
    // SAFETY: the output pointer is valid for the call.
    unsafe { QueryPerformanceFrequency(&mut freq) }.map_err(|e| e.to_string())?;
    let before = env::host_ms();
    // SAFETY: the output pointer is valid for the call.
    unsafe { QueryPerformanceCounter(&mut zero) }.map_err(|e| e.to_string())?;
    let host_ms = (before + env::host_ms()) / 2.0;
    if freq <= 0 {
      return Err("QPC frequency unavailable".into());
    }
    Ok(Self { zero, ms_per_tick: 1000.0 / freq as f64, host_ms })
  }

  fn to_ms(&self, ticks: u64) -> Option<f64> {
    (ticks != 0).then(|| self.host_ms + (i128::from(ticks) - i128::from(self.zero)) as f64 * self.ms_per_tick)
  }
}

pub(super) struct Handle(Option<JoinHandle<()>>, std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Handle {
  pub(super) fn start(_window: &WebviewWindow, samples: Samples, _start_ms: f64) -> Result<Self, String> {
    let qpc = Qpc::calibrate()?;
    let baseline = timing().map_err(|e| e.to_string())?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    let thread = thread::Builder::new()
      .name("smoke-dwm-sampling".into())
      .spawn(move || {
        use std::sync::atomic::Ordering;
        // Some systems expose only the VBlank counter for a global query. Keep one timestamp basis per run.
        let presentation = baseline.qpcFrameDisplayed > 0;
        let mut last = if presentation { baseline.qpcFrameDisplayed } else { baseline.qpcVBlank };
        while !flag.load(Ordering::Acquire) {
          let now = Instant::now();
          let t = match timing() {
            Ok(t) => t,
            Err(e) => {
              samples.lock().error = Some(e.to_string());
              break;
            }
          };
          let mut capture = samples.lock();
          if t.cFramesDisplayed > 0 {
            capture.missed = t.cFramesMissed.checked_sub(baseline.cFramesMissed);
            capture.dropped = t.cFramesDropped.checked_sub(baseline.cFramesDropped);
          }
          let ticks = if presentation { t.qpcFrameDisplayed } else { t.qpcVBlank };
          if ticks != last
            && let Some(host_ms) = qpc.to_ms(ticks)
          {
            last = ticks;
            let rate = t.rateRefresh;
            capture.push(Frame {
              host_ms,
              observed_host_ms: env::ms_at(now),
              presentation_host_ms: presentation.then_some(host_ms),
              vblank_host_ms: qpc.to_ms(t.qpcVBlank),
              refresh_interval_ms: (rate.uiNumerator > 0 && rate.uiDenominator > 0)
                .then(|| 1000.0 * f64::from(rate.uiDenominator) / f64::from(rate.uiNumerator)),
              sequence: if presentation { t.cFrameDisplayed } else { t.cRefresh } as i64,
              dwm: Some(t.into()),
              ..Frame::default()
            });
          }
          capture.charge(now);
          drop(capture);
          // std uses a high-resolution waitable timer on current Windows, unlike the ordinary park timeout.
          thread::sleep(Duration::from_millis(2));
        }
      })
      .map_err(|e| e.to_string())?;
    Ok(Self(Some(thread), stop))
  }

  pub(super) fn stop(&mut self) {
    self.1.store(true, std::sync::atomic::Ordering::Release);
    if let Some(thread) = self.0.take() {
      let _ = thread.join();
    }
  }
}

impl Drop for Handle {
  fn drop(&mut self) {
    self.stop();
  }
}
