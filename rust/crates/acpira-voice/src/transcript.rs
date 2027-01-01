//! The text of one recording from what the recognizer reports: words that are final, and the ones it may still change

use tinyasr::{Event, Word};

#[derive(Default)]
pub(crate) struct Transcript {
  done: Vec<Word>,
  open: Vec<Word>,
  tail: Vec<Word>,
}

impl Transcript {
  /// Whether the text may have changed
  pub fn apply(&mut self, events: Vec<Event>) -> bool {
    let mut changed = false;
    for e in events {
      match e {
        Event::Commit(words) => {
          self.done.extend(words);
          self.open.clear();
          self.tail.clear();
        }
        Event::Replace(words) => {
          self.done = words;
          self.open.clear();
          self.tail.clear();
        }
        Event::Partial { open, tail } => {
          self.open = open;
          self.tail = tail;
        }
        Event::Eou { .. } => continue,
      }
      changed = true;
    }
    changed
  }

  /// The text while more is being said. The mark that ends a guess comes and goes with every pause, so it waits until
  /// the words before it are final
  pub fn so_far(&self) -> String {
    let mut text = self.text();
    if !self.open.is_empty() || !self.tail.is_empty() {
      text.truncate(text.trim_end_matches(['。', '，', '、', '？', '！', '；', '：', '.', ',', '?', '!', ';', ':']).len());
    }
    text
  }

  pub fn text(&self) -> String {
    let mut out = String::new();
    for w in self.done.iter().chain(&self.open).chain(&self.tail) {
      if !out.is_empty() && !w.join {
        out.push(' ');
      }
      out.push_str(&w.text);
    }
    out
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn word(text: &str, join: bool) -> Word {
    Word { text: text.into(), start: 0.0, end: 0.0, join }
  }

  #[test]
  fn guesses_give_way_to_final_words() {
    let mut t = Transcript::default();
    assert!(t.apply(vec![Event::Partial { open: vec![word("用", true)], tail: vec![word("Cloud", false)] }]));
    assert_eq!(t.text(), "用 Cloud");
    assert!(t.apply(vec![Event::Commit(vec![word("用", true), word("Claude", false)])]));
    assert!(t.apply(vec![Event::Partial { open: vec![], tail: vec![word("Code", false)] }]));
    assert_eq!(t.text(), "用 Claude Code");
    assert!(!t.apply(vec![Event::Eou { at: 1.0, p: 0.5 }]));
  }

  #[test]
  fn the_mark_ending_a_guess_waits() {
    let mut t = Transcript::default();
    t.apply(vec![Event::Commit(vec![word("好。", true)]), Event::Partial { open: vec![], tail: vec![word("测试，", true), word("喂。", true)] }]);
    assert_eq!(t.so_far(), "好。测试，喂");
    assert_eq!(t.text(), "好。测试，喂。");
    t.apply(vec![Event::Commit(vec![word("测试，喂。", true)])]);
    assert_eq!(t.so_far(), "好。测试，喂。");
  }
}
