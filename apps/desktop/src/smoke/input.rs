//! The timeline runs on a native thread. A deadline never waits for the page, an animation frame, or a previous paint.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::WebviewWindow;

#[cfg(target_os = "linux")]
use super::input_linux as platform;
#[cfg(target_os = "macos")]
use super::input_mac as platform;
#[cfg(windows)]
use super::input_win as platform;

use super::{env, on_main};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Button {
  #[default]
  Left,
  Right,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Action {
  at_ms: f64,
  #[serde(flatten)]
  kind: ActionKind,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum ActionKind {
  MouseMove {
    x: f64,
    y: f64,
  },
  MouseDown {
    x: f64,
    y: f64,
    #[serde(default)]
    button: Button,
  },
  MouseUp {
    x: f64,
    y: f64,
    #[serde(default)]
    button: Button,
  },
  MouseDrag {
    x: f64,
    y: f64,
  },
  KeyText {
    text: String,
  },
  KeyPress {
    key: String,
    #[serde(default)]
    modifiers: Vec<String>,
  },
  Wheel {
    x: f64,
    y: f64,
    lines: i32,
  },
}

impl ActionKind {
  fn name(&self) -> &'static str {
    match self {
      Self::MouseMove { .. } => "mouseMove",
      Self::MouseDown { .. } => "mouseDown",
      Self::MouseUp { .. } => "mouseUp",
      Self::MouseDrag { .. } => "mouseDrag",
      Self::KeyText { .. } => "keyText",
      Self::KeyPress { .. } => "keyPress",
      Self::Wheel { .. } => "wheel",
    }
  }

  fn point(&self) -> Option<(f64, f64)> {
    match *self {
      Self::MouseMove { x, y }
      | Self::MouseDrag { x, y }
      | Self::MouseDown { x, y, .. }
      | Self::MouseUp { x, y, .. }
      | Self::Wheel { x, y, .. } => Some((x, y)),
      _ => None,
    }
  }
}

#[derive(Clone, Copy)]
pub(super) enum Modifier {
  Shift,
  Control,
  Alt,
  Meta,
}

pub(super) fn modifiers(names: &[String]) -> Result<Vec<Modifier>, String> {
  names
    .iter()
    .map(|name| {
      Ok(match name.to_ascii_lowercase().as_str() {
        "shift" => Modifier::Shift,
        "ctrl" | "control" => Modifier::Control,
        "alt" | "option" => Modifier::Alt,
        "command" | "cmd" | "meta" | "super" | "win" => Modifier::Meta,
        _ => return Err(format!("unknown modifier {name:?}")),
      })
    })
    .collect()
}

pub(super) fn key_name(key: &str) -> String {
  let key = key.to_ascii_lowercase();
  match key.as_str() {
    " " => "space",
    "return" => "enter",
    "esc" => "escape",
    "arrowleft" => "left",
    "arrowright" => "right",
    "arrowup" => "up",
    "arrowdown" => "down",
    "forwarddelete" | "del" => "delete",
    _ => return key,
  }
  .to_owned()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Event {
  index: usize,
  kind: &'static str,
  scheduled_ms: f64,
  dispatched_ms: f64,
  jitter_ms: f64,
  completed_host_ms: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  screen_x: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  screen_y: Option<f64>,
  ok: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
}

pub(super) async fn schedule(window: WebviewWindow, cmd: &Value) -> Result<Value, String> {
  match cmd.get("mode") {
    None => {}
    Some(mode) if mode == "global" => {}
    Some(mode) if mode == "window" => return Err("inputSchedule window mode is unavailable; use global on a focused test desktop".into()),
    _ => return Err("mode must be global or window".into()),
  }
  let actions = Vec::<Action>::deserialize(&cmd["actions"]).map_err(|e| format!("invalid actions: {e}"))?;
  run(window, actions).await
}

#[cfg(not(target_os = "macos"))]
pub(super) async fn wheel(window: WebviewWindow, x: f64, y: f64, lines: i32) -> Result<(), String> {
  let result = run(window, vec![Action { at_ms: 0.0, kind: ActionKind::Wheel { x, y, lines } }]).await?;
  if let Some(error) = result["events"][0]["error"].as_str() {
    return Err(error.into());
  }
  Ok(())
}

async fn run(window: WebviewWindow, actions: Vec<Action>) -> Result<Value, String> {
  let mut timeline = validate(actions)?;
  // One driver owns the OS pointer during a schedule, even across multiple hook connections.
  static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
  let permit = RUNNING.try_lock().map_err(|_| "an input schedule is already running")?;
  let target = on_main(move || {
    platform::check(&window)?;
    if !window.is_visible().unwrap_or(false) || !window.is_focused().unwrap_or(false) || env::occluded(&window) == Some(true) {
      return Err("global input requires a visible, focused test window; use foreground first".into());
    }
    platform::target(&window)
  })
  .await
  .ok_or("the app is quitting")??;
  let (tx, rx) = tokio::sync::oneshot::channel();
  std::thread::Builder::new()
    .name("smoke-global-input".into())
    .spawn(move || {
      let _permit = permit;
      let answer = platform::Driver::new(target).map(|mut driver| {
      let mut events = Vec::with_capacity(timeline.len());
      let mut held = None;
      let start = Instant::now();
      let start_ms = env::ms_at(start);
      let mut last_point = None;
      for (index, action) in timeline.drain(..) {
        let offset = Duration::from_secs_f64(action.at_ms / 1000.0);
        wait_until(start + offset);
        let place = action.kind.point().map(|point| driver.screen_point(point)).transpose();
        let screen = place.as_ref().ok().copied().flatten();
        let dispatched_ms = env::host_ms();
        let result = place.and_then(|point| driver.dispatch(&action.kind, point, held));
        let completed_host_ms = env::host_ms();
        if let Some(point) = screen {
          last_point = Some(point);
        }
        if result.is_ok() {
          match action.kind {
            ActionKind::MouseDown { button, .. } => held = Some(button),
            ActionKind::MouseUp { .. } => held = None,
            _ => {},
          }
        }
        let scheduled_ms = start_ms + action.at_ms;
        events.push(Event { index, kind: action.kind.name(), scheduled_ms, dispatched_ms, jitter_ms: dispatched_ms - scheduled_ms,
          completed_host_ms, screen_x: screen.map(|p| p.0), screen_y: screen.map(|p| p.1), ok: result.is_ok(), error: result.err() });
      }
      let cleanup_error = held.zip(last_point).and_then(|(button, point)| driver.release(button, point).err());
      json!({ "startHostMs": start_ms, "endHostMs": env::host_ms(), "modeUsed": "global", "events": events, "cleanupError": cleanup_error })
    });
      let _ = tx.send(answer);
    })
    .map_err(|e| e.to_string())?;
  rx.await.map_err(|_| "input scheduler stopped without a result".to_owned())?
}

fn validate(actions: Vec<Action>) -> Result<Vec<(usize, Action)>, String> {
  if actions.len() > 50_000 {
    return Err("an input schedule can contain at most 50000 actions".into());
  }
  let mut timeline: Vec<_> = actions.into_iter().enumerate().collect();
  for (index, action) in &timeline {
    if !(0.0..=300_000.0).contains(&action.at_ms) {
      return Err(format!("action {index}: atMs must be between 0 and 300000"));
    }
    if action.kind.point().is_some_and(|(x, y)| !(-100_000.0..=100_000.0).contains(&x) || !(-100_000.0..=100_000.0).contains(&y)) {
      return Err(format!("action {index}: screen offset is out of range"));
    }
    match &action.kind {
      ActionKind::Wheel { lines, .. } if lines.unsigned_abs() > 100 => return Err(format!("action {index}: at most 100 wheel notches")),
      ActionKind::KeyText { text } if text.len() > 4096 || text.contains('\0') => return Err(format!("action {index}: invalid keyText")),
      _ => {}
    }
  }
  timeline.sort_by(|a, b| a.1.at_ms.total_cmp(&b.1.at_ms));
  let mut held = None;
  for (index, action) in &timeline {
    match action.kind {
      ActionKind::MouseDown { button, .. } if held.is_none() => held = Some(button),
      ActionKind::MouseUp { button, .. } if held == Some(button) => held = None,
      ActionKind::MouseDrag { .. } if held.is_some() => {}
      ActionKind::MouseDown { .. } | ActionKind::MouseUp { .. } | ActionKind::MouseDrag { .. } => {
        return Err(format!("action {index}: invalid mouse button sequence"));
      }
      _ => {}
    }
  }
  if held.is_some() {
    return Err("schedule must release every mouse button it presses".into());
  }
  Ok(timeline)
}

fn wait_until(deadline: Instant) {
  const SPIN: Duration = Duration::from_micros(400);
  loop {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
      return;
    }
    if remaining > SPIN {
      std::thread::sleep(remaining - SPIN);
    } else {
      std::hint::spin_loop();
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn schedule_keeps_indices_and_order_at_equal_deadlines() -> Result<(), String> {
    let actions = Vec::<Action>::deserialize(json!([
      { "kind": "mouseUp", "atMs": 20, "x": 4, "y": 5 },
      { "kind": "mouseDown", "atMs": 0, "x": 2, "y": 3 },
      { "kind": "mouseDrag", "atMs": 0, "x": 4, "y": 5 },
      { "kind": "keyPress", "atMs": 21, "key": "Escape" },
    ]))
    .map_err(|e| e.to_string())?;
    let sorted = validate(actions)?;
    assert_eq!(sorted.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [1, 2, 0, 3]);
    Ok(())
  }

  #[test]
  fn missing_release_is_rejected_before_injection() -> Result<(), String> {
    let actions = Vec::<Action>::deserialize(json!([{ "kind": "mouseDown", "atMs": 0, "x": 2, "y": 3 }])).map_err(|e| e.to_string())?;
    assert!(validate(actions).is_err(), "an unfinished gesture must not leave the OS button held");
    Ok(())
  }
}
