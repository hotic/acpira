//! Computer use: an agent reads and operates the windows of other apps on the user's machine.
//!
//! The driver runs as a child process of the engine (`acpira computer-use serve`), never as an app of its own, so the
//! permissions it needs are the ones of the app that owns the engine. It reads one JSON request per line on stdin and
//! answers one JSON line on stdout; `core.rs` lists the requests. A process of its own because the overlay needs a
//! thread that belongs to the window system, and a hung target app must not hang the engine.
//!
//! `core.rs` is the driver's behaviour, the same everywhere; `mac/`, `win/` and `android/` are what each system does
//! for it. On other systems `run` says so and `SUPPORTED` is false (`docs/dev/computer-use.md`).

// A system without a driver still builds the shared parts for their tests, with nothing that uses them.
#![cfg_attr(not(any(target_os = "macos", windows, target_os = "android")), allow(dead_code, reason = "no driver on this system"))]

// Built for the tests of every Unix too: what it turns the service's answers into needs no phone.
#[cfg(any(target_os = "android", all(test, unix)))]
#[cfg_attr(not(target_os = "android"), allow(dead_code, reason = "only its tests run off a phone"))]
mod android;
#[cfg(any(target_os = "macos", windows, target_os = "android", test))]
mod apps;
#[cfg(any(target_os = "macos", windows, target_os = "android", test))]
mod core;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(target_os = "macos", windows, test))]
mod motion;
// macOS draws the frame and the ripple with layers and takes only the pointer from here.
#[cfg(any(target_os = "macos", windows, test))]
#[cfg_attr(all(target_os = "macos", not(test)), allow(dead_code, reason = "macOS uses the pointer's bitmap only"))]
mod paint;
#[cfg(any(target_os = "macos", windows, target_os = "android", test))]
mod picture;
#[cfg(any(target_os = "macos", windows, target_os = "android", test))]
#[cfg_attr(all(target_os = "android", not(test)), allow(dead_code, reason = "the app's service does the waiting on a phone"))]
mod settle;
#[cfg(any(target_os = "macos", windows, target_os = "android", test))]
mod steps;
#[cfg(any(target_os = "macos", windows, target_os = "android", test))]
mod tree;
#[cfg(windows)]
mod win;

/// Whether this build can drive apps at all.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", windows, target_os = "android"));

/// The subcommand's arguments after its name: `serve [--no-overlay]`, `check`, and on macOS `prompt`, `prompt-screen`.
/// Returns the exit code; `serve` with the overlay never returns (the process ends with its input).
pub fn run(args: &[String]) -> i32 {
  #[cfg(target_os = "macos")]
  {
    mac::run(args)
  }
  #[cfg(windows)]
  {
    win::run(args)
  }
  #[cfg(target_os = "android")]
  {
    android::run(args)
  }
  #[cfg(not(any(target_os = "macos", windows, target_os = "android")))]
  {
    let _ = args;
    eprintln!("computer use works on macOS, Windows and Android only");
    2
  }
}
