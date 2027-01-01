//! Simplified Chinese out of whatever the recognizer wrote: one pack serves both scripts and picks either, take by take

use std::collections::HashMap;
use std::sync::OnceLock;

/// From OpenCC's tables (THIRD_PARTY_NOTICES.md). First line: pairs of a Traditional character and its Simplified one.
/// Then the words that do not go character by character, `Traditional\tSimplified`
const TABLE: &str = include_str!("../data/hant-hans.txt");

struct Table {
  chars: HashMap<char, char>,
  /// By first character, the longest first
  words: HashMap<char, Vec<(&'static str, &'static str)>>,
}

fn table() -> &'static Table {
  static READ: OnceLock<Table> = OnceLock::new();
  READ.get_or_init(|| {
    let (pairs, rest) = TABLE.split_once('\n').unwrap_or((TABLE, ""));
    let pairs: Vec<char> = pairs.chars().collect();
    let chars = pairs.as_chunks::<2>().0.iter().map(|[from, to]| (*from, *to)).collect();
    let mut words: HashMap<char, Vec<_>> = HashMap::new();
    for (from, to) in rest.lines().filter_map(|l| l.split_once('\t')) {
      if let Some(first) = from.chars().next() {
        words.entry(first).or_default().push((from, to));
      }
    }
    for list in words.values_mut() {
      list.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    }
    Table { chars, words }
  })
}

pub(crate) fn simplified(text: &str) -> String {
  let t = table();
  let mut out = String::with_capacity(text.len());
  let mut rest = text;
  while let Some(c) = rest.chars().next() {
    let word = t.words.get(&c).and_then(|list| list.iter().find_map(|(from, to)| Some((rest.strip_prefix(from)?, to))));
    if let Some((after, to)) = word {
      out.push_str(to);
      rest = after;
    } else {
      out.push(t.chars.get(&c).copied().unwrap_or(c));
      rest = rest.strip_prefix(c).unwrap_or_default();
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn writes_simplified_and_leaves_the_rest() {
    assert_eq!(simplified("喂，測試一下怎麼說呢？"), "喂，测试一下怎么说呢？");
    assert_eq!(simplified("幫我把這個 React 組件改一下"), "帮我把这个 React 组件改一下");
    assert_eq!(simplified("已经是简体了 ok"), "已经是简体了 ok");
  }

  #[test]
  fn some_words_do_not_go_character_by_character() {
    assert_eq!(simplified("看著乾淨，我瞭解"), "看着干净，我了解");
    assert_eq!(simplified("扭轉乾坤的著名作品"), "扭转乾坤的著名作品");
  }
}
