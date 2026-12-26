//! The system pieces Tauri does not cover, one module per platform behind the same functions: the appearance and the
//! preferred language, the clipboard, a drag's file paths, showing a window without activating it, the title bar's
//! double click, the frame-rate and background-rendering switches, and native notifications. Call sites use `crate::os`
//! only; mac.rs, win.rs and linux.rs each implement the whole set

#[cfg(target_os = "linux")]
pub use crate::linux::*;
#[cfg(target_os = "macos")]
pub use crate::mac::*;
#[cfg(windows)]
pub use crate::win::*;

/// What a double click on a title bar does: zoom (maximize), minimize or nothing. macOS reads System Settings and Linux
/// GNOME's setting; Windows always maximizes or restores
pub enum TitleDoubleClick {
  Zoom,
  #[cfg_attr(windows, allow(dead_code, reason = "Windows always zooms"))]
  Minimize,
  #[cfg_attr(windows, allow(dead_code, reason = "Windows always zooms"))]
  Nothing,
}

pub type Log = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// Target rect of the host window's clamped floating side-chat pane, in host viewport CSS pixels.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS reads viewport geometry for native glides"))]
#[derive(Clone, Copy, Debug)]
pub struct DockTargetRect {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
  pub viewport_w: f64,
  pub viewport_h: f64,
}

/// Whether native dock-back glide started asynchronously or can hand off immediately in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockGlideOutcome {
  Started,
  Immediate,
}

/// Ease-out curve matching CSS `cubic-bezier(0.22, 1.0, 0.36, 1.0)` for native dock-back flight.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS glides top-level windows natively"))]
pub fn dock_glide_ease(u: f64) -> f64 {
  let u = u.clamp(0.0, 1.0);
  if u <= 0.0 || u >= 1.0 {
    return u;
  }
  const X1: f64 = 0.22;
  const X2: f64 = 0.36;
  // B_x(t) is strictly monotonic on [0, 1] for 0 < X1, X2 < 1; six Newton iterations converge to < 1e-6.
  let mut t = u;
  for _ in 0..6 {
    let mt = 1.0 - t;
    let bx = 3.0 * mt * mt * t * X1 + 3.0 * mt * t * t * X2 + t * t * t;
    let dbx = 3.0 * mt * mt * X1 + 6.0 * mt * t * (X2 - X1) + 3.0 * t * t * (1.0 - X2);
    if dbx.abs() < 1e-6 {
      break;
    }
    t = (t - (bx - u) / dbx).clamp(0.0, 1.0);
  }
  let mt = 1.0 - t;
  // With Y1 = Y2 = 1.0, 3(1-t)^2 t + 3(1-t) t^2 + t^3 simplifies to 1 - (1-t)^3.
  (1.0 - mt * mt * mt).clamp(0.0, 1.0)
}

/// Adaptive native dock-back flight duration in seconds for a logical point distance.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS glides top-level windows natively"))]
pub fn dock_glide_duration_secs(dist: f64) -> f64 {
  (165.0 + dist.max(0.0) * 0.28).clamp(175.0, 255.0) / 1000.0
}

/// A request id carries its session: `session:<id>:<unique>`
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS reads it"))]
pub fn session_of_request(id: &str) -> Option<&str> {
  id.strip_prefix("session:")?.rsplit_once(':').map(|(s, _)| s).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
  #[test]
  fn a_request_id_names_its_session() {
    assert_eq!(super::session_of_request("session:abc-1:ff00"), Some("abc-1"));
    assert_eq!(super::session_of_request("toast:ff00"), None);
    assert_eq!(super::session_of_request("session::ff"), None);
  }

  #[test]
  fn dock_glide_curve_is_monotonic_without_overshoot() {
    assert_eq!(super::dock_glide_ease(0.0), 0.0);
    assert_eq!(super::dock_glide_ease(1.0), 1.0);
    let mut prev = 0.0;
    for i in 1..=20 {
      let y = super::dock_glide_ease(f64::from(i) / 20.0);
      assert!(y >= prev && y <= 1.0, "step {i}: {prev} -> {y}");
      prev = y;
    }
    // Fast ease-out takeoff: half-way through time should already cover > 85% of the distance.
    assert!(super::dock_glide_ease(0.5) > 0.85);
  }

  #[test]
  fn dock_glide_duration_clamps_to_snappy_bounds() {
    assert!((super::dock_glide_duration_secs(10.0) - 0.175).abs() < 1e-6);
    assert!((super::dock_glide_duration_secs(200.0) - 0.221).abs() < 1e-6);
    assert!((super::dock_glide_duration_secs(1800.0) - 0.255).abs() < 1e-6);
  }
}
