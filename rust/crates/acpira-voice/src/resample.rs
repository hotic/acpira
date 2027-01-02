//! Microphones deliver 44.1 or 48 kHz, the recognizer takes 16: a windowed-sinc filter, fed as the audio comes

const OUT: u32 = 16_000;
/// Zero crossings of the kernel on each side: ~60 dB of stop band, well past what the features need
const CROSSINGS: f64 = 12.0;

pub struct Resampler {
  num: u64,
  den: u64,
  half: usize,
  /// `den` kernels of `2 * half` taps, one per phase between two input samples
  taps: Vec<f32>,
  buf: Vec<f32>,
  /// The next output sample, counted in 1/den input samples from `buf[0]`
  at: u64,
}

impl Resampler {
  pub fn new(rate: u32) -> Resampler {
    let rate = rate.max(1);
    let g = gcd(rate, OUT);
    let (num, den) = (u64::from(rate / g), u64::from(OUT / g));
    if num == den {
      return Resampler { num, den, half: 0, taps: vec![], buf: vec![], at: 0 };
    }
    let step = num as f64 / den as f64;
    // Below the lower of the two rates' limits; upsampling keeps the whole input
    let cut = 0.94 / step.max(1.0);
    let half = (CROSSINGS / cut).ceil() as usize;
    let mut taps = Vec::with_capacity(den as usize * 2 * half);
    for phase in 0..den {
      let frac = phase as f64 / den as f64;
      let kernel: Vec<f64> = (0..2 * half)
        .map(|k| {
          let x = k as f64 - (half as f64 - 1.0) - frac;
          let sinc = if x == 0.0 { 1.0 } else { (std::f64::consts::PI * cut * x).sin() / (std::f64::consts::PI * cut * x) };
          let w = (std::f64::consts::PI * x / (2.0 * half as f64)).cos();
          sinc * w * w
        })
        .collect();
      let sum: f64 = kernel.iter().sum();
      taps.extend(kernel.iter().map(|k| (k / sum) as f32));
    }
    // Silence before the first sample, so it has a full kernel under it
    Resampler { num, den, half, taps, buf: vec![0.0; half.saturating_sub(1)], at: (half as u64 - 1) * den }
  }

  /// Mono samples in, 16 kHz out; the few still waiting for what follows them come with the next call
  pub fn push(&mut self, samples: &[f32]) -> Vec<f32> {
    if self.half == 0 {
      return samples.to_vec();
    }
    self.buf.extend_from_slice(samples);
    let mut out = Vec::with_capacity(samples.len() * self.den as usize / self.num as usize + 1);
    loop {
      let i = (self.at / self.den) as usize;
      let from = i + 1 - self.half;
      let Some(input) = self.buf.get(from..from + 2 * self.half) else { break };
      let p = (self.at % self.den) as usize * 2 * self.half;
      let Some(taps) = self.taps.get(p..p + 2 * self.half) else { break };
      out.push(input.iter().zip(taps).map(|(a, b)| a * b).sum());
      self.at += self.num;
    }
    let spent = ((self.at / self.den) as usize + 1).saturating_sub(self.half).min(self.buf.len());
    self.buf.drain(..spent);
    self.at -= spent as u64 * self.den;
    out
  }
}

fn gcd(a: u32, b: u32) -> u32 {
  if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn tone(rate: u32, hz: f64) -> Vec<f32> {
    (0..rate).map(|n| (std::f64::consts::TAU * hz * f64::from(n) / f64::from(rate)).sin() as f32).collect()
  }

  fn loudness(x: &[f32]) -> f32 {
    let mid = &x[x.len() / 4..x.len() * 3 / 4];
    (mid.iter().map(|s| s * s).sum::<f32>() / mid.len() as f32).sqrt()
  }

  #[test]
  fn speech_passes_and_what_would_fold_back_does_not() {
    for rate in [8_000, 24_000, 44_100, 48_000, 96_000] {
      let mut r = Resampler::new(rate);
      // In the pieces a sound card delivers
      let out: Vec<f32> = tone(rate, 1000.0).chunks(480).flat_map(|c| r.push(c)).collect();
      assert!((out.len() as i64 - 16_000).abs() < 40, "{rate}: {}", out.len());
      assert!((loudness(&out) - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01, "{rate}: {}", loudness(&out));
    }
    // 11 kHz would come back as 5 kHz
    assert!(loudness(&Resampler::new(48_000).push(&tone(48_000, 11_000.0))) < 0.003);
    assert_eq!(Resampler::new(16_000).push(&[0.1, 0.2]), [0.1, 0.2]);
  }
}
