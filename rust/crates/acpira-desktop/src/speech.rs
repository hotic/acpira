//! What listening needs beside a recognizer: how loud the microphone is, and for the system's recognizer
//! (apps/desktop/src/mac/speech.rs) the text spoken so far, pieced together from its results, and which of its languages
//! the user speaks

/// The text of one dictation. On-device recognition starts its text over after a pause, so a finished utterance is kept
/// here and the next result continues it; a recognizer that repeats everything so far is taken at its word
#[derive(Default)]
pub struct Transcript {
  done: String,
  live: String,
}

impl Transcript {
  /// `utterance_end`: the recognizer closed this stretch of speech. `last`: its final result, which may repeat the
  /// utterance that just ended or carry nothing at all
  pub fn update(&mut self, text: &str, utterance_end: bool, last: bool) {
    let text = text.trim();
    if text.is_empty() || (last && self.live.is_empty() && self.done.ends_with(text)) {
      return;
    }
    if text.starts_with(self.done.as_str()) {
      self.done.clear();
    }
    self.live = text.to_owned();
    if utterance_end {
      self.done = self.text();
      self.live.clear();
    }
  }

  pub fn text(&self) -> String {
    join(&self.done, &self.live)
  }
}

/// Written without spaces between words, punctuation included
fn unspaced(c: char) -> bool {
  matches!(c as u32, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

fn join(a: &str, b: &str) -> String {
  let space = match (a.chars().last(), b.chars().next()) {
    (Some(x), Some(y)) => !unspaced(x) && !unspaced(y),
    _ => false,
  };
  format!("{a}{}{b}", if space { " " } else { "" })
}

/// The user's languages the recognizer knows, in the system's order, one per language: `preferred` are the system's
/// (`en-US`, `zh-Hans-US`), `supported` the recognizer's (`en-US`, `zh-CN`)
pub fn languages(preferred: &[String], supported: &[String]) -> Vec<String> {
  let mut out: Vec<String> = vec![];
  for p in preferred {
    let p = p.replace('_', "-");
    let parts: Vec<&str> = p.split('-').collect();
    let lang = parts.first().copied().unwrap_or_default();
    let find = |id: &str| supported.iter().find(|s| s.replace('_', "-").eq_ignore_ascii_case(id)).cloned();
    let of_language = |s: &&String| s.replace('_', "-").split('-').next().is_some_and(|l| l.eq_ignore_ascii_case(lang));
    // Chinese is told apart by script in the system's list and by region in the recognizer's
    let chinese = if !lang.eq_ignore_ascii_case("zh") {
      None
    } else if !parts.contains(&"Hant") && !p.ends_with("TW") && !p.ends_with("HK") {
      Some("zh-CN")
    } else if p.ends_with("HK") {
      Some("zh-HK")
    } else {
      Some("zh-TW")
    };
    let usual = match lang {
      "en" => "en-US",
      "es" => "es-ES",
      "fr" => "fr-FR",
      "de" => "de-DE",
      "pt" => "pt-BR",
      _ => "",
    };
    let region = parts.last().filter(|_| parts.len() > 1).map(|r| format!("{lang}-{r}"));
    let hit = chinese
      .and_then(find)
      .or_else(|| find(&p))
      .or_else(|| region.as_deref().and_then(find))
      .or_else(|| find(usual))
      .or_else(|| supported.iter().filter(of_language).min().cloned());
    if let Some(hit) = hit.map(|h| h.replace('_', "-")).filter(|h| !out.contains(h)) {
      out.push(hit);
    }
  }
  out
}

/// The room's noise floor and a voice close to the microphone, in dB below full scale
const QUIET: f32 = -52.0;
const LOUD: f32 = -14.0;

/// How loud the microphone is, for the waveform: one value from 0 to 1 per 50 ms
pub struct Meter {
  window: usize,
  sum: f32,
  n: usize,
}

impl Meter {
  pub fn new(rate: u32) -> Meter {
    Meter { window: (rate as usize / 20).max(1), sum: 0.0, n: 0 }
  }

  pub fn push(&mut self, samples: &[f32]) -> Vec<f32> {
    let mut out = vec![];
    for s in samples {
      self.sum += s * s;
      self.n += 1;
      if self.n == self.window {
        let db = 10.0 * (self.sum / self.n as f32).max(1e-10).log10();
        let level = ((db - QUIET) / (LOUD - QUIET)).clamp(0.0, 1.0);
        // Two decimals are more than the bars show
        out.push((level * 100.0).round() / 100.0);
        (self.sum, self.n) = (0.0, 0);
      }
    }
    out
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn said(results: &[(&str, bool, bool)]) -> String {
    let mut t = Transcript::default();
    for (text, end, last) in results {
      t.update(text, *end, *last);
    }
    t.text()
  }

  #[test]
  fn a_partial_result_replaces_the_one_before() {
    assert_eq!(said(&[("fix", false, false), ("fix the", false, false), ("Fix the bug", false, true)]), "Fix the bug");
  }

  #[test]
  fn speech_after_a_pause_continues_the_text() {
    assert_eq!(said(&[("Fix the bug.", true, false), ("Then", false, false), ("Then run tests", false, true)]), "Fix the bug. Then run tests");
    assert_eq!(said(&[("修复这个问题。", true, false), ("然后运行测试", false, true)]), "修复这个问题。然后运行测试");
  }

  #[test]
  fn a_recognizer_that_repeats_everything_is_not_doubled() {
    assert_eq!(said(&[("Fix it", true, false), ("Fix it then test", false, true)]), "Fix it then test");
    assert_eq!(said(&[("One.", true, false), ("Two.", true, false), ("Two.", false, true)]), "One. Two.");
    assert_eq!(said(&[("One.", true, false), ("", false, true)]), "One.");
  }

  #[test]
  fn the_same_word_said_twice_stays_twice() {
    assert_eq!(said(&[("Go.", true, false), ("Yes.", true, false), ("Yes.", true, false)]), "Go. Yes. Yes.");
  }

  #[test]
  fn the_users_languages_map_to_the_recognizers() {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let supported = s(&["de-DE", "en-CA", "en-GB", "en-US", "fr-CA", "fr-FR", "zh-CN", "zh-HK", "zh-TW", "ja-JP"]);
    assert_eq!(languages(&s(&["en-US", "zh-Hans-US"]), &supported), ["en-US", "zh-CN"]);
    assert_eq!(languages(&s(&["zh-Hant-HK", "zh-Hant-TW", "fr-CA", "en-SG"]), &supported), ["zh-HK", "zh-TW", "fr-CA", "en-US"]);
    assert_eq!(languages(&s(&["ja", "xx-YY", "ja-JP"]), &s(&["ja_JP"])), ["ja-JP"]);
  }

  #[test]
  fn silence_is_flat_and_a_voice_fills_the_bar() {
    let mut m = Meter::new(1000);
    assert_eq!(m.push(&[0.0; 60]), [0.0]);
    assert_eq!(m.push(&[0.5; 90]), [m_level(0.5, 40), 1.0]);
  }

  // The first window of the second push still holds 10 silent samples
  fn m_level(amp: f32, n: usize) -> f32 {
    let db = 10.0 * (amp * amp * n as f32 / 50.0).log10();
    (((db - QUIET) / (LOUD - QUIET)).clamp(0.0, 1.0) * 100.0).round() / 100.0
  }
}
