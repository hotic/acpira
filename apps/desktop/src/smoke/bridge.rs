//! Logical JSON at the Tauri transport boundary, before any IPC encoding or framing.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};

const SAMPLE_LIMIT: usize = 2048;
static ENABLED: AtomicBool = AtomicBool::new(false);
static STATS: Mutex<Stats> = Mutex::new(Stats::new());

#[derive(Clone, Copy, Default, Serialize)]
struct Count {
  count: usize,
  bytes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
  host_ms: f64,
  dir: &'static str,
  msg_type: &'static str,
  bytes: usize,
}

struct Stats {
  down: [Count; 4],
  up: Count,
  tracing: bool,
  samples: VecDeque<Sample>,
  samples_dropped: usize,
}

impl Stats {
  const fn new() -> Self {
    const EMPTY: Count = Count { count: 0, bytes: 0 };
    Self { down: [EMPTY; 4], up: EMPTY, tracing: false, samples: VecDeque::new(), samples_dropped: 0 }
  }

  fn sample(&mut self, dir: &'static str, kind: usize, bytes: usize) {
    if self.samples.len() == SAMPLE_LIMIT {
      self.samples.pop_front();
      self.samples_dropped += 1;
    }
    self.samples.push_back(Sample { host_ms: super::env::host_ms(), dir, msg_type: NAMES[kind], bytes });
  }
}

const NAMES: [&str; 4] = ["session", "sessionPatch", "sessionEarlier", "other"];

fn kind(json: &str) -> usize {
  // The tagged host protocol writes `type` first. The fallback skips fields as borrowed JSON without decoding them.
  #[derive(serde::Deserialize)]
  struct Header<'a> {
    #[serde(rename = "type", borrow)]
    kind: std::borrow::Cow<'a, str>,
  }
  if let Some((tag, rest)) = json.strip_prefix("{\"type\":\"").and_then(|s| s.split_once('"'))
    && !tag.contains('\\')
    && matches!(rest.as_bytes().first(), Some(b',' | b'}'))
  {
    return NAMES.iter().position(|&name| name == tag).unwrap_or(3);
  }
  serde_json::from_str::<Header<'_>>(json).ok().and_then(|h| NAMES.iter().position(|&name| name == h.kind)).unwrap_or(3)
}

pub fn enable() {
  ENABLED.store(true, Ordering::Relaxed);
}

pub fn record_down(json: &str) {
  if !ENABLED.load(Ordering::Relaxed) {
    return;
  }
  let kind = kind(json);
  // One short critical section pairs count and bytes across an exact snapshot/reset. No allocations unless sampling.
  let mut s = STATS.lock();
  s.down[kind].count += 1;
  s.down[kind].bytes += json.len();
  if s.tracing {
    s.sample("down", kind, json.len());
  }
}

pub fn record_up(batch: &[Box<RawValue>], bytes: usize) {
  if !ENABLED.load(Ordering::Relaxed) {
    return;
  }
  let mut s = STATS.lock();
  s.up.count += batch.len();
  s.up.bytes += bytes;
  if s.tracing {
    for msg in batch {
      s.sample("up", kind(msg.get()), msg.get().len());
    }
  }
}

pub fn stats(reset: bool, tracing: Option<bool>) -> Value {
  let (down, up, samples, trace, dropped) = {
    let mut s = STATS.lock();
    if let Some(value) = tracing {
      s.tracing = value;
    }
    let samples = if reset { std::mem::take(&mut s.samples) } else { s.samples.iter().map(|x| Sample { ..*x }).collect() };
    let result = (s.down, s.up, samples, s.tracing, s.samples_dropped);
    if reset {
      *s = Stats { tracing: s.tracing, ..Stats::new() };
    }
    result
  };
  json!({
    "downMessages": down.iter().map(|x| x.count).sum::<usize>(), "downBytes": down.iter().map(|x| x.bytes).sum::<usize>(),
    "upMessages": up.count, "upBytes": up.bytes,
    "byType": { "session": down[0], "sessionPatch": down[1], "sessionEarlier": down[2], "other": down[3] },
    "samples": samples, "bridgeTrace": trace, "samplesDropped": dropped,
  })
}
