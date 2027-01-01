//! A WAV file in a microphone's place

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{Fault, Sink, Stream};

struct Playing(Arc<AtomicBool>);

impl Drop for Playing {
  fn drop(&mut self) {
    self.0.store(true, Ordering::Relaxed);
  }
}

pub fn play(file: &Path, mut sink: Sink) -> Result<Stream, Fault> {
  let bytes = std::fs::read(file).map_err(|e| Fault::Other(format!("{}: {e}", file.display())))?;
  let (rate, samples) = parse(&bytes).ok_or_else(|| Fault::Other(format!("{}: not a 16-bit mono WAV", file.display())))?;
  let off = Arc::new(AtomicBool::new(false));
  let ended = off.clone();
  std::thread::spawn(move || {
    let step = (rate as usize / 20).max(1);
    // Silence once the file is over, as a microphone goes on
    let pieces = samples.chunks(step).map(<[f32]>::to_vec).chain(std::iter::repeat_with(|| vec![0.0; step]));
    for piece in pieces {
      if ended.load(Ordering::Relaxed) {
        return;
      }
      sink(Ok(piece));
      std::thread::sleep(Duration::from_millis(50));
    }
  });
  Ok(Stream { rate, _open: Box::new(Playing(off)) })
}

fn parse(bytes: &[u8]) -> Option<(u32, Vec<f32>)> {
  let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
  let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
  if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
    return None;
  }
  let (mut at, mut rate) = (12, None);
  loop {
    let size = u32_at(at + 4)? as usize;
    match bytes.get(at..at + 4)? {
      b"fmt " if u16_at(at + 10) == Some(1) && u16_at(at + 22) == Some(16) => rate = u32_at(at + 12),
      b"data" => {
        let data = bytes.get(at + 8..(at + 8 + size).min(bytes.len()))?;
        return Some((rate?, data.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect()));
      }
      _ => {}
    }
    at += 8 + size + (size & 1);
  }
}
