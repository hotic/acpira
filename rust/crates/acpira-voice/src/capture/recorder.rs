//! Linux through the system's own recording command, raw 16 kHz mono on its stdout: the engine is a static binary, which
//! cannot load ALSA or PipeWire. PulseAudio's commands also serve a PipeWire desktop, and alone name the microphones

use std::io::Read;
use std::process::{Child, Command, Stdio};

use super::{Device, Fault, Sink, Stream};

const RATE: u32 = 16_000;

pub fn devices() -> Vec<Device> {
  let mut all = sources(&pactl(&["list", "sources"]));
  let usual = pactl(&["get-default-source"]);
  for d in &mut all {
    d.default = d.id == usual.trim();
  }
  all
}

fn pactl(args: &[&str]) -> String {
  let ran = Command::new("pactl").args(args).env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).output();
  ran.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// `Name:` and `Description:` of each source; an output's monitor is no microphone
fn sources(listing: &str) -> Vec<Device> {
  let mut out = vec![];
  let mut id = None;
  for line in listing.lines().map(str::trim) {
    if let Some(name) = line.strip_prefix("Name: ") {
      id = Some(name.to_owned()).filter(|n| !n.ends_with(".monitor"));
    } else if let Some(name) = line.strip_prefix("Description: ")
      && let Some(id) = id.take()
    {
      out.push(Device { id, name: name.to_owned(), default: false });
    }
  }
  out
}

fn commands(device: Option<&str>) -> Vec<Command> {
  let mut pulse = Command::new("parec");
  pulse.args(["--raw", "--format=s16le", "--rate=16000", "--channels=1", "--latency-msec=50"]);
  if let Some(d) = device {
    pulse.arg(format!("--device={d}"));
  }
  let mut pipewire = Command::new("pw-record");
  pipewire.args(["--rate=16000", "--channels=1", "--format=s16", "-"]);
  let mut alsa = Command::new("arecord");
  alsa.args(["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"]);
  vec![pulse, pipewire, alsa]
}

/// Ends the recorder with the take
struct Running(Child);

impl Drop for Running {
  fn drop(&mut self) {
    let _ = self.0.kill();
    let _ = self.0.wait();
  }
}

pub fn open(id: Option<&str>, mut sink: Sink) -> Result<Stream, Fault> {
  let chosen = id.filter(|id| devices().iter().any(|d| d.id == *id));
  for mut cmd in commands(chosen) {
    let mut child = match cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
      Ok(c) => c,
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
      Err(e) => return Err(Fault::Other(e.to_string())),
    };
    let Some(mut out) = child.stdout.take() else { continue };
    std::thread::spawn(move || {
      let mut buf = [0u8; 1600];
      while out.read_exact(&mut buf).is_ok() {
        sink(Ok(buf.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect()));
      }
      // Ended on its own: no source, or the sound server went away. After a stop nobody listens any more
      sink(Err(Fault::NoDevice));
    });
    return Ok(Stream { rate: RATE, _open: Box::new(Running(child)) });
  }
  Err(Fault::NoRecorder)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn microphones_are_listed_without_the_outputs_monitors() {
    let listing = "Source #52\n\tState: SUSPENDED\n\tName: alsa_output.pci.monitor\n\tDescription: Monitor of Speakers\n\
      Source #53\n\tName: alsa_input.usb-Razer\n\tDescription: Razer Seiren V3 Chroma\n\tDriver: PipeWire\n";
    assert_eq!(sources(listing), [Device { id: "alsa_input.usb-Razer".into(), name: "Razer Seiren V3 Chroma".into(), default: false }]);
  }
}
