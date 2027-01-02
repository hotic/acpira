//! Linux through the system's own recording command, raw 16 kHz mono on its stdout: the engine is a static binary, which
//! cannot load ALSA or PipeWire. PulseAudio's commands also serve a PipeWire desktop, and alone name the microphones

use std::io::Read;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use super::{Device, Fault, Sink, Stream};

const RATE: u32 = 16_000;
/// 50 ms of 16 kHz mono s16le audio
const CHUNK_BYTES: usize = 1600;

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
  // PipeWire 1.6+ defaults `pw-record -` to Sun `.au` (big-endian) without `--raw`; older PipeWire (< 1.4) rejects
  // `--raw` and exits with no output, so the entry without it catches those versions
  let mut pipewire_raw = Command::new("pw-record");
  pipewire_raw.args(["--raw", "--rate=16000", "--channels=1", "--format=s16", "-"]);
  let mut pipewire = Command::new("pw-record");
  pipewire.args(["--rate=16000", "--channels=1", "--format=s16", "-"]);
  let mut alsa = Command::new("arecord");
  alsa.args(["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"]);
  vec![pulse, pipewire_raw, pipewire, alsa]
}

struct State {
  stopped: bool,
  child: Option<Child>,
}

/// Ends the active recorder with the take
struct Running(Arc<Mutex<State>>);

impl Drop for Running {
  fn drop(&mut self) {
    let active = {
      let Ok(mut state) = self.0.lock() else { return };
      state.stopped = true;
      state.child.take()
    };
    if let Some(mut c) = active {
      let _ = c.kill();
      let _ = c.wait();
    }
  }
}

pub fn open(id: Option<&str>, sink: Sink) -> Result<Stream, Fault> {
  let chosen = id.filter(|id| devices().iter().any(|d| d.id == *id));
  open_with(commands(chosen), sink)
}

fn open_with(cmds: Vec<Command>, mut sink: Sink) -> Result<Stream, Fault> {
  let mut rest = cmds.into_iter();
  let (first, first_out) = loop {
    let Some(mut cmd) = rest.next() else { return Err(Fault::NoRecorder) };
    if let Some(started) = spawn(&mut cmd)? {
      break started;
    }
  };
  let state = Arc::new(Mutex::new(State { stopped: false, child: Some(first) }));
  let reader = state.clone();
  let remaining: Vec<Command> = rest.collect();
  std::thread::spawn(move || {
    let mut out = first_out;
    let mut next = remaining.into_iter();
    loop {
      let mut buf = [0u8; CHUNK_BYTES];
      let mut heard_any = false;
      while out.read_exact(&mut buf).is_ok() {
        heard_any = true;
        sink(Ok(buf.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect()));
      }
      let (stopped, done) = {
        let Ok(mut s) = reader.lock() else { return };
        (s.stopped, s.child.take())
      };
      if let Some(mut c) = done {
        let _ = c.wait();
      }
      if stopped {
        return;
      }
      // Exited before delivering any audio (e.g. parec without a PulseAudio daemon, or pw-record < 1.4 rejecting --raw):
      // try the next installed recorder before giving up
      if !heard_any && let Some(next_out) = start_next(&mut next, &reader) {
        out = next_out;
        continue;
      }
      sink(Err(Fault::NoDevice));
      return;
    }
  });
  Ok(Stream { rate: RATE, _open: Box::new(Running(state)) })
}

fn spawn(cmd: &mut Command) -> Result<Option<(Child, ChildStdout)>, Fault> {
  match cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
    Ok(mut child) => match child.stdout.take() {
      Some(out) => Ok(Some((child, out))),
      None => {
        let _ = child.kill();
        let _ = child.wait();
        Ok(None)
      }
    },
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(e) => Err(Fault::Other(e.to_string())),
  }
}

fn start_next(cmds: &mut std::vec::IntoIter<Command>, state: &Arc<Mutex<State>>) -> Option<ChildStdout> {
  for mut cmd in cmds.by_ref() {
    {
      let Ok(s) = state.lock() else { return None };
      if s.stopped {
        return None;
      }
    }
    let Ok(Some((child, out))) = spawn(&mut cmd) else { continue };
    let rejected = {
      let Ok(mut s) = state.lock() else { return stop_child(child) };
      if s.stopped {
        Some(child)
      } else {
        s.child = Some(child);
        None
      }
    };
    if let Some(c) = rejected {
      return stop_child(c);
    }
    return Some(out);
  }
  None
}

fn stop_child(mut child: Child) -> Option<ChildStdout> {
  let _ = child.kill();
  let _ = child.wait();
  None
}

#[cfg(test)]
mod tests {
  use std::sync::mpsc::channel;
  use std::time::Duration;

  use super::*;

  #[test]
  fn microphones_are_listed_without_the_outputs_monitors() {
    let listing = "Source #52\n\tState: SUSPENDED\n\tName: alsa_output.pci.monitor\n\tDescription: Monitor of Speakers\n\
      Source #53\n\tName: alsa_input.usb-Razer\n\tDescription: Razer Seiren V3 Chroma\n\tDriver: PipeWire\n";
    assert_eq!(sources(listing), [Device { id: "alsa_input.usb-Razer".into(), name: "Razer Seiren V3 Chroma".into(), default: false }]);
  }

  #[test]
  fn pipewire_tries_raw_before_legacy_stdout() {
    let cmds = commands(Some("alsa_input.usb"));
    let names: Vec<_> = cmds.iter().map(|c| c.get_program().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["parec", "pw-record", "pw-record", "arecord"]);
    let pw_raw: Vec<_> = cmds[1].get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    let pw_legacy: Vec<_> = cmds[2].get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    assert!(pw_raw.iter().any(|a| a == "--raw"));
    assert!(!pw_legacy.iter().any(|a| a == "--raw"));
  }

  #[test]
  fn falls_back_when_first_recorder_exits_without_audio_and_stops_quietly_on_drop() {
    let mut failing = Command::new("sh");
    failing.args(["-c", "exit 1"]);
    let mut working = Command::new("sh");
    working.args(["-c", "head -c 3200 /dev/zero; sleep 10"]);
    let (tx, rx) = channel();
    let stream = open_with(
      vec![failing, working],
      Box::new(move |msg| {
        let _ = tx.send(msg);
      }),
    )
    .unwrap();
    let first = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(first.len(), CHUNK_BYTES / 2);
    drop(stream);
    // Dropping the stream must not emit a spurious NoDevice fault
    while let Ok(msg) = rx.recv_timeout(Duration::from_millis(200)) {
      assert!(msg.is_ok(), "unexpected fault after drop: {msg:?}");
    }
  }
}
