//! The microphones of this machine and the audio of one of them

#[cfg(any(target_os = "macos", windows))]
mod card;
#[cfg(any(not(any(target_os = "macos", windows)), all(test, unix)))]
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "compiled in macOS unit tests to exercise Linux recorder fallback"))]
mod recorder;
pub mod permission;
mod wav;

use std::path::Path;

#[cfg(any(target_os = "macos", windows))]
use card as system;
#[cfg(not(any(target_os = "macos", windows)))]
use recorder as system;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Device {
  /// Survives a restart and a replug
  pub id: String,
  pub name: String,
  /// What the system records from without a choice
  pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
  /// The system keeps the microphone from this app
  Denied,
  /// No microphone is connected
  NoDevice,
  /// Linux without any recording command
  #[cfg_attr(any(target_os = "macos", windows), allow(dead_code, reason = "these record through the system's API"))]
  NoRecorder,
  Other(String),
}

/// What an open microphone hands over, from a thread of the sound system
pub type Sink = Box<dyn FnMut(Result<Vec<f32>, Fault>) + Send>;

/// An open microphone; dropping it switches it off
pub struct Stream {
  pub rate: u32,
  _open: Box<dyn std::any::Any>,
}

pub fn devices() -> Vec<Device> {
  let mut all = system::devices();
  let mut seen = std::collections::HashSet::new();
  all.retain(|d| seen.insert(d.id.clone()));
  all
}

/// Mono audio of the device `id`, or of the system's default one: without a choice, and when the chosen one is unplugged
pub fn open(id: Option<&str>, sink: Sink) -> Result<Stream, Fault> {
  system::open(id, sink)
}

/// A WAV file (16-bit) played in real time in a microphone's place, for tests and `pnpm harness`
pub fn play(file: &Path, sink: Sink) -> Result<Stream, Fault> {
  wav::play(file, sink)
}
