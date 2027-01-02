//! macOS (Core Audio) and Windows (WASAPI) through cpal

use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, StreamConfig};

use super::{Device, Fault, Sink, Stream};

const OPEN_WITHIN: Duration = Duration::from_secs(5);

pub fn devices() -> Vec<Device> {
  let host = cpal::default_host();
  let usual = host.default_input_device().and_then(|d| d.id().ok());
  let Ok(all) = host.input_devices() else { return vec![] };
  all
    .filter_map(|d| {
      let id = d.id().ok()?;
      Some(Device { default: usual.as_ref() == Some(&id), id: id.to_string(), name: d.description().ok()?.name().to_owned() })
    })
    .collect()
}

pub fn open(id: Option<&str>, sink: Sink) -> Result<Stream, Fault> {
  let host = cpal::default_host();
  let chosen = id.and_then(|i| DeviceId::from_str(i).ok()).and_then(|i| host.device_by_id(&i));
  let device = chosen.or_else(|| host.default_input_device()).ok_or(Fault::NoDevice)?;
  let config = device.default_input_config().map_err(fault)?;
  let format = config.sample_format();
  let config: StreamConfig = config.into();
  let rate = config.sample_rate;
  let stream = match format {
    SampleFormat::F32 => build::<f32>(&device, config, sink),
    SampleFormat::I16 => build::<i16>(&device, config, sink),
    SampleFormat::U16 => build::<u16>(&device, config, sink),
    SampleFormat::I32 => build::<i32>(&device, config, sink),
    SampleFormat::I24 => build::<cpal::I24>(&device, config, sink),
    SampleFormat::I8 => build::<i8>(&device, config, sink),
    SampleFormat::U8 => build::<u8>(&device, config, sink),
    SampleFormat::F64 => build::<f64>(&device, config, sink),
    other => return Err(Fault::Other(format!("the microphone's sample format {other} is not supported"))),
  }
  .map_err(fault)?;
  stream.play().map_err(fault)?;
  Ok(Stream { rate, _open: Box::new(stream) })
}

fn build<T>(device: &cpal::Device, config: StreamConfig, sink: Sink) -> Result<cpal::Stream, cpal::Error>
where
  T: SizedSample,
  f32: FromSample<T>,
{
  // An interface with many inputs carries the microphone on its first ones
  let channels = usize::from(config.channels).max(1);
  let used = channels.min(2);
  let sink = Arc::new(Mutex::new(sink));
  let faults = sink.clone();
  device.build_input_stream::<T, _, _>(
    config,
    move |data, _| {
      let mono = data.chunks_exact(channels).map(|f| f.iter().take(used).map(|s| f32::from_sample(*s)).sum::<f32>() / used as f32).collect();
      if let Ok(mut to) = sink.lock() {
        to(Ok(mono));
      }
    },
    move |e| {
      // The recording goes on after these
      if keeps_going(e.kind()) {
        return;
      }
      if let Ok(mut to) = faults.lock() {
        to(Err(fault(e)));
      }
    },
    Some(OPEN_WITHIN),
  )
}

/// Stream errors cpal reports without stopping capture: WASAPI emits `Xrun` on `DATA_DISCONTINUITY` packets (including
/// the first packet on Windows when `device_position` is already non-zero), and Core Audio emits `Xrun` on overloads
fn keeps_going(kind: ErrorKind) -> bool {
  matches!(kind, ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun)
}

fn fault(e: cpal::Error) -> Fault {
  match e.kind() {
    ErrorKind::PermissionDenied => Fault::Denied,
    ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable => Fault::NoDevice,
    _ => Fault::Other(e.to_string()),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn nonfatal_stream_errors_keep_recording() {
    for kind in [ErrorKind::DeviceChanged, ErrorKind::RealtimeDenied, ErrorKind::Xrun] {
      assert!(keeps_going(kind), "{kind:?} should not stop recording");
    }
    for kind in [
      ErrorKind::DeviceNotAvailable,
      ErrorKind::HostUnavailable,
      ErrorKind::PermissionDenied,
      ErrorKind::StreamInvalidated,
      ErrorKind::BackendError,
    ] {
      assert!(!keeps_going(kind), "{kind:?} should stop recording");
    }
  }
}
