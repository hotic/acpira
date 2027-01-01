//! Voice input. Speech becomes text on this machine with TinyASR: `packs` are its language models, downloaded on first
//! use, `take` turns one recording into text as it is spoken, `resample` and `level` prepare what a microphone delivers.
//!
//! On computers a process of its own does the listening (`worker`, run as `acpira voice` by the shell the user talks
//! into, never by the engine): macOS grants the microphone to the app responsible for a process, and the machine's
//! engine may belong to none; a panic inside the recognizer (release builds abort) ends only that process, and its
//! ~80 MB go when it does. `docs/dev/voice.md`

pub mod packs;
pub mod resample;
mod script;
pub mod take;
mod transcript;

#[cfg(feature = "worker")]
mod capture;
#[cfg(feature = "worker")]
mod dictate;
#[cfg(feature = "worker")]
mod install;
#[cfg(feature = "worker")]
pub mod worker;
