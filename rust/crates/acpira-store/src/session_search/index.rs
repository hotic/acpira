//! Compact in-memory inverted candidate index and bitset intersection for session search.
//!
//! Guarantees zero false negatives across CJK 1-char (`搜`), CJK 2-char (`搜索`), CJK N-char, ASCII/Latin literals,
//! quoted phrases, whole-word and regex queries with required literals:
//! - Every CJK codepoint is indexed as a unigram and adjacent CJK pairs as bigrams (solving FTS5 trigram's 0-recall
//!   blind spot on 1–2 char CJK queries).
//! - Every 3-byte lowercased ASCII window is indexed as a trigram.
//! - Queries with no indexable grams (e.g. pure 1–2 char ASCII, non-CJK non-ASCII, or alternation regexes) cleanly
//!   return `Candidates::All` so the exact matcher verifies every session with zero recall loss.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use super::Entry;

/// Fast non-cryptographic hasher for internal integer gram keys and session id lookups.
#[derive(Default)]
pub(super) struct FxHasher(u64);

impl Hasher for FxHasher {
  #[inline]
  fn write(&mut self, bytes: &[u8]) {
    let mut h = self.0;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
      h = (h.rotate_left(5) ^ u64::from_ne_bytes(*chunk)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    for &b in rem {
      h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    self.0 = h;
  }

  #[inline]
  fn write_u32(&mut self, i: u32) {
    self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
  }

  #[inline]
  fn write_u64(&mut self, i: u64) {
    self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
  }

  #[inline]
  fn finish(&self) -> u64 {
    self.0
  }
}

pub(super) type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;
type FxSet<K> = HashSet<K, BuildHasherDefault<FxHasher>>;

/// Whether `c` is a CJK / Hangul / Kana codepoint (Unicode case-invariant, safe for exact unigram/bigram indexing).
#[inline]
pub(super) fn is_cjk(c: char) -> bool {
  matches!(
    c as u32,
    0x2E80..=0x303F | 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x3FFFD
  )
}

/// Whether `c` is one of the rare non-ASCII characters that participates in Rust `regex`'s Unicode simple case-folding
/// with ASCII letters (`İ`, `ı`, `ſ`, `K`), OR whose lowercase fold changes UTF-8 byte length (breaking 1:1 byte-offset
/// equivalence between `message` and `folded`).
#[inline]
pub(super) fn is_exotic_fold(c: char) -> bool {
  if c.is_ascii() {
    return false;
  }
  matches!(c, '\u{0130}' | '\u{0131}' | '\u{017F}' | '\u{212A}')
    || c.to_lowercase().next().is_some_and(|low| low.len_utf8() != c.len_utf8())
}

/// Normalize an ASCII byte (or exotic Unicode partner) to lowercase ASCII for trigram indexing.
#[inline]
fn index_ascii_byte(c: char) -> Option<u8> {
  if c.is_ascii() {
    let b = c as u8;
    if b >= 0x20 { Some(b.to_ascii_lowercase()) } else { None }
  } else {
    match c {
      '\u{0130}' | '\u{0131}' => Some(b'i'),
      '\u{017F}' => Some(b's'),
      '\u{212A}' => Some(b'k'),
      _ => None,
    }
  }
}

/// Distinct indexable grams extracted once per session entry.
#[derive(Default)]
pub(crate) struct DocGrams {
  pub(super) cjk_uni: Box<[u32]>,
  pub(super) cjk_bi: Box<[u64]>,
  pub(super) ascii_tri: Box<[u32]>,
}

/// Extract distinct CJK unigrams/bigrams and ASCII trigrams across an entry's title, messages and tools.
pub(super) fn extract_doc_grams(entry: &Entry) -> DocGrams {
  let mut uni = FxSet::<u32>::default();
  let mut bi = FxSet::<u64>::default();
  let mut tri = FxSet::<u32>::default();

  let mut feed = |text: &str| {
    let mut prev_cjk: Option<u32> = None;
    let mut a0: u8 = 0;
    let mut a1: u8 = 0;
    let mut a_run: u8 = 0;
    for c in text.chars() {
      if is_cjk(c) {
        let code = c as u32;
        uni.insert(code);
        if let Some(p) = prev_cjk {
          bi.insert((u64::from(p) << 32) | u64::from(code));
        }
        prev_cjk = Some(code);
        a_run = 0;
      } else {
        prev_cjk = None;
        if let Some(b) = index_ascii_byte(c) {
          if a_run >= 2 {
            if !(a0 == b' ' && a1 == b' ' && b == b' ') {
              tri.insert((u32::from(a0) << 16) | (u32::from(a1) << 8) | u32::from(b));
            }
            a0 = a1;
            a1 = b;
          } else if a_run == 1 {
            a1 = b;
            a_run = 2;
          } else {
            a0 = b;
            a_run = 1;
          }
        } else {
          a_run = 0;
        }
      }
    }
  };

  if !entry.title.is_empty() {
    feed(&entry.title);
  }
  for msg in &entry.folded {
    feed(msg);
  }
  for tool in &entry.tools_folded {
    feed(tool);
  }

  let mut cjk_uni: Vec<u32> = uni.into_iter().collect();
  cjk_uni.sort_unstable();
  let mut cjk_bi: Vec<u64> = bi.into_iter().collect();
  cjk_bi.sort_unstable();
  let mut ascii_tri: Vec<u32> = tri.into_iter().collect();
  ascii_tri.sort_unstable();
  DocGrams {
    cjk_uni: cjk_uni.into_boxed_slice(),
    cjk_bi: cjk_bi.into_boxed_slice(),
    ascii_tri: ascii_tri.into_boxed_slice(),
  }
}

/// Candidate set of dense `DocId`s that may contain a term in their stored body (`title ∪ messages ∪ tools`).
pub(super) enum Candidates<'a> {
  /// No selective gram available: caller must scan all docs.
  All,
  /// Guaranteed superset as a sorted slice (borrowed straight from a single posting list — zero allocation!).
  Slice(&'a [u32]),
  /// Guaranteed superset from intersecting 2+ posting lists.
  Owned(Vec<u32>),
}

impl Candidates<'_> {
  pub(super) fn as_slice(&self) -> Option<&[u32]> {
    match self {
      Self::All => None,
      Self::Slice(s) => Some(s),
      Self::Owned(v) => Some(v.as_slice()),
    }
  }

  pub(super) fn len_hint(&self, total: usize) -> usize {
    match self {
      Self::All => total,
      Self::Slice(s) => s.len(),
      Self::Owned(v) => v.len(),
    }
  }
}

/// Mutable inverted posting index supporting both bulk builds and O(dirty) single-session incremental updates.
#[derive(Default)]
pub(crate) struct InvertedIndex {
  pub(super) docs: Vec<Option<(String, Arc<Entry>)>>,
  pub(super) id_to_doc: FxMap<String, u32>,
  free_ids: Vec<u32>,
  cjk_uni: FxMap<u32, Vec<u32>>,
  cjk_bi: FxMap<u64, Vec<u32>>,
  ascii_tri: FxMap<u32, Vec<u32>>,
}

fn insert_sorted(list: &mut Vec<u32>, doc_id: u32) {
  if let Err(pos) = list.binary_search(&doc_id) {
    list.insert(pos, doc_id);
  }
}

fn remove_sorted(list: &mut Vec<u32>, doc_id: u32) {
  if let Ok(pos) = list.binary_search(&doc_id) {
    list.remove(pos);
  }
}

impl InvertedIndex {
  pub(super) fn len(&self) -> usize {
    self.id_to_doc.len()
  }

  #[cfg(test)]
  pub(super) fn capacity(&self) -> usize {
    self.docs.capacity()
  }

  pub(super) fn slot_count(&self) -> usize {
    self.docs.len()
  }

  pub(super) fn get(&self, id: &str) -> Option<&Entry> {
    let &doc_id = self.id_to_doc.get(id)?;
    self.docs.get(doc_id as usize)?.as_ref().map(|(_, e)| e.as_ref())
  }

  pub(super) fn doc_id(&self, id: &str) -> Option<u32> {
    self.id_to_doc.get(id).copied()
  }

  pub(super) fn entry_at(&self, doc_id: u32) -> Option<(&str, &Entry)> {
    self.docs.get(doc_id as usize)?.as_ref().map(|(id, e)| (id.as_str(), e.as_ref()))
  }

  pub(super) fn iter(&self) -> impl Iterator<Item = (&str, &Entry)> {
    self.docs.iter().filter_map(|slot| slot.as_ref().map(|(id, e)| (id.as_str(), e.as_ref())))
  }

  /// Bulk-populate from a fresh map (cold start / post-idle reload), pushing sorted `doc_id`s in ascending order.
  pub(super) fn bulk_insert(&mut self, entries: Vec<(String, Entry)>) {
    if self.docs.is_empty() {
      self.docs.reserve(entries.len());
      self.id_to_doc.reserve(entries.len());
      for (id, entry) in entries {
        let doc_id = self.docs.len() as u32;
        let entry = Arc::new(entry);
        for &g in &entry.grams.cjk_uni {
          self.cjk_uni.entry(g).or_default().push(doc_id);
        }
        for &g in &entry.grams.cjk_bi {
          self.cjk_bi.entry(g).or_default().push(doc_id);
        }
        for &g in &entry.grams.ascii_tri {
          self.ascii_tri.entry(g).or_default().push(doc_id);
        }
        self.id_to_doc.insert(id.clone(), doc_id);
        self.docs.push(Some((id, entry)));
      }
      return;
    }
    for (id, entry) in entries {
      self.upsert(id, entry);
    }
  }

  /// Incrementally insert or update a single session, touching only its old and new posting lists.
  pub(super) fn upsert(&mut self, id: String, entry: Entry) {
    let entry = Arc::new(entry);
    if let Some(&doc_id) = self.id_to_doc.get(&id) {
      if let Some(Some((_, old))) = self.docs.get(doc_id as usize) {
        for &g in &old.grams.cjk_uni {
          if let Some(list) = self.cjk_uni.get_mut(&g) {
            remove_sorted(list, doc_id);
          }
        }
        for &g in &old.grams.cjk_bi {
          if let Some(list) = self.cjk_bi.get_mut(&g) {
            remove_sorted(list, doc_id);
          }
        }
        for &g in &old.grams.ascii_tri {
          if let Some(list) = self.ascii_tri.get_mut(&g) {
            remove_sorted(list, doc_id);
          }
        }
      }
      for &g in &entry.grams.cjk_uni {
        insert_sorted(self.cjk_uni.entry(g).or_default(), doc_id);
      }
      for &g in &entry.grams.cjk_bi {
        insert_sorted(self.cjk_bi.entry(g).or_default(), doc_id);
      }
      for &g in &entry.grams.ascii_tri {
        insert_sorted(self.ascii_tri.entry(g).or_default(), doc_id);
      }
      if let Some(slot) = self.docs.get_mut(doc_id as usize) {
        *slot = Some((id, entry));
      }
      return;
    }
    let doc_id = match self.free_ids.pop() {
      Some(reused) => {
        if let Some(slot) = self.docs.get_mut(reused as usize) {
          *slot = Some((id.clone(), Arc::clone(&entry)));
        }
        reused
      }
      None => {
        let next = self.docs.len() as u32;
        self.docs.push(Some((id.clone(), Arc::clone(&entry))));
        next
      }
    };
    self.id_to_doc.insert(id, doc_id);
    for &g in &entry.grams.cjk_uni {
      insert_sorted(self.cjk_uni.entry(g).or_default(), doc_id);
    }
    for &g in &entry.grams.cjk_bi {
      insert_sorted(self.cjk_bi.entry(g).or_default(), doc_id);
    }
    for &g in &entry.grams.ascii_tri {
      insert_sorted(self.ascii_tri.entry(g).or_default(), doc_id);
    }
  }

  /// Remove a session from the index and recycle its `doc_id` slot.
  pub(super) fn remove(&mut self, id: &str) {
    let Some(doc_id) = self.id_to_doc.remove(id) else { return };
    if let Some(Some((_, old))) = self.docs.get_mut(doc_id as usize).map(Option::take) {
      for &g in &old.grams.cjk_uni {
        if let Some(list) = self.cjk_uni.get_mut(&g) {
          remove_sorted(list, doc_id);
        }
      }
      for &g in &old.grams.cjk_bi {
        if let Some(list) = self.cjk_bi.get_mut(&g) {
          remove_sorted(list, doc_id);
        }
      }
      for &g in &old.grams.ascii_tri {
        if let Some(list) = self.ascii_tri.get_mut(&g) {
          remove_sorted(list, doc_id);
        }
      }
      self.free_ids.push(doc_id);
    }
  }

  /// Prune all sessions not in `present`.
  pub(super) fn retain_present(&mut self, present: &HashSet<&str>) {
    let gone: Vec<String> = self.id_to_doc.keys().filter(|id| !present.contains(id.as_str())).cloned().collect();
    for id in gone {
      self.remove(&id);
    }
  }

  /// Return a guaranteed superset of `DocId`s whose stored body contains literal `needle`.
  pub(super) fn candidates_for_literal(&self, needle: &str) -> Candidates<'_> {
    let mut lists: Vec<&[u32]> = Vec::new();
    let mut prev_cjk: Option<u32> = None;
    let mut has_cjk_bi = false;
    let mut first_cjk: Option<u32> = None;
    let mut a0: u8 = 0;
    let mut a1: u8 = 0;
    let mut a_run: u8 = 0;

    for c in needle.chars() {
      if is_cjk(c) {
        let code = c as u32;
        if first_cjk.is_none() {
          first_cjk = Some(code);
        }
        if let Some(p) = prev_cjk {
          has_cjk_bi = true;
          let key = (u64::from(p) << 32) | u64::from(code);
          match self.cjk_bi.get(&key) {
            Some(list) => lists.push(list.as_slice()),
            None => return Candidates::Slice(&[]),
          }
        }
        prev_cjk = Some(code);
        a_run = 0;
      } else {
        prev_cjk = None;
        if let Some(b) = index_ascii_byte(c) {
          if a_run >= 2 {
            if !(a0 == b' ' && a1 == b' ' && b == b' ') {
              let key = (u32::from(a0) << 16) | (u32::from(a1) << 8) | u32::from(b);
              match self.ascii_tri.get(&key) {
                Some(list) => lists.push(list.as_slice()),
                None => return Candidates::Slice(&[]),
              }
            }
            a0 = a1;
            a1 = b;
          } else if a_run == 1 {
            a1 = b;
            a_run = 2;
          } else {
            a0 = b;
            a_run = 1;
          }
        } else {
          a_run = 0;
        }
      }
    }

    // For a 1-char CJK term (no CJK bigrams), fall back to its exact unigram posting list.
    if !has_cjk_bi && let Some(code) = first_cjk {
      match self.cjk_uni.get(&code) {
        Some(list) => lists.push(list.as_slice()),
        None => return Candidates::Slice(&[]),
      }
    }

    intersect_lists(lists)
  }

  /// Return a guaranteed superset of `DocId`s matching a regex pattern by extracting required top-level literals.
  pub(super) fn candidates_for_regex(&self, pattern: &str) -> Candidates<'_> {
    let literals = required_regex_literals(pattern);
    if literals.is_empty() {
      return Candidates::All;
    }
    let mut lists: Vec<&[u32]> = Vec::new();
    let mut owned_lists: Vec<Vec<u32>> = Vec::new();
    for lit in &literals {
      match self.candidates_for_literal(lit) {
        Candidates::All => {}
        Candidates::Slice(&[]) => return Candidates::Slice(&[]),
        Candidates::Slice(s) => lists.push(s),
        Candidates::Owned(v) => {
          if v.is_empty() {
            return Candidates::Slice(&[]);
          }
          owned_lists.push(v);
        }
      }
    }
    if lists.is_empty() && owned_lists.is_empty() {
      return Candidates::All;
    }
    // Merge borrowed and owned slices into one intersection pass.
    let mut all: Vec<&[u32]> = Vec::with_capacity(lists.len() + owned_lists.len());
    all.extend(lists);
    for v in &owned_lists {
      all.push(v.as_slice());
    }
    match intersect_lists(all) {
      Candidates::All => Candidates::All,
      Candidates::Slice(s) => Candidates::Owned(s.to_vec()),
      Candidates::Owned(v) => Candidates::Owned(v),
    }
  }
}

/// Intersect sorted posting lists starting from the smallest list (galloping binary search for skewed sizes).
pub(super) fn intersect_lists<'a>(mut lists: Vec<&'a [u32]>) -> Candidates<'a> {
  if lists.is_empty() {
    return Candidates::All;
  }
  lists.sort_unstable_by_key(|l| l.len());
  if lists[0].is_empty() {
    return Candidates::Slice(&[]);
  }
  if lists.len() == 1 {
    return Candidates::Slice(lists[0]);
  }
  let mut acc: Vec<u32> = lists[0].to_vec();
  let mut next = Vec::with_capacity(acc.len());
  for list in &lists[1..] {
    next.clear();
    if list.len() > acc.len().saturating_mul(8) {
      // Binary-search each element of the smaller accumulator in the much larger posting list.
      let mut lo = 0usize;
      for &doc in &acc {
        match list.get(lo..).unwrap_or_default().binary_search(&doc) {
          Ok(off) => {
            next.push(doc);
            lo += off + 1;
          }
          Err(off) => {
            lo += off;
            if lo >= list.len() {
              break;
            }
          }
        }
      }
    } else {
      let (mut i, mut j) = (0usize, 0usize);
      while i < acc.len() && j < list.len() {
        match acc[i].cmp(&list[j]) {
          std::cmp::Ordering::Equal => {
            next.push(acc[i]);
            i += 1;
            j += 1;
          }
          std::cmp::Ordering::Less => i += 1,
          std::cmp::Ordering::Greater => j += 1,
        }
      }
    }
    std::mem::swap(&mut acc, &mut next);
    if acc.is_empty() {
      return Candidates::Slice(&[]);
    }
  }
  Candidates::Owned(acc)
}

/// Compact bitset over `0..len` dense `DocId`s (for N=3500, just 440 bytes in L1 cache).
pub(super) struct DocBitset {
  words: Vec<u64>,
}

impl DocBitset {
  pub(super) fn from_slice(len: usize, docs: &[u32]) -> Self {
    let mut words = vec![0u64; len.div_ceil(64)];
    for &doc in docs {
      let idx = (doc as usize) >> 6;
      if let Some(word) = words.get_mut(idx) {
        *word |= 1u64 << (doc & 63);
      }
    }
    Self { words }
  }

  #[inline]
  pub(super) fn contains(&self, doc: u32) -> bool {
    let idx = (doc as usize) >> 6;
    self.words.get(idx).is_some_and(|w| (*w & (1u64 << (doc & 63))) != 0)
  }
}

/// Conservative extractor of guaranteed literal substrings from a regex pattern.
/// Returns empty when top-level alternation (`|`) is present; drops any trailing character made optional by `?`/`*`/`{0`.
fn required_regex_literals(pattern: &str) -> Vec<String> {
  // Inline flags (e.g. `(?x)` extended whitespace mode) alter literal tokenization; fall back safely.
  if pattern.contains("(?") {
    return Vec::new();
  }
  let chars: Vec<char> = pattern.chars().collect();
  // Bail out if there is any unescaped top-level `|`.
  let (mut depth, mut in_class, mut i) = (0usize, false, 0usize);
  while i < chars.len() {
    match chars[i] {
      '\\' => i += 2,
      '[' if !in_class => {
        in_class = true;
        i += 1;
      }
      ']' if in_class => {
        in_class = false;
        i += 1;
      }
      '(' if !in_class => {
        depth += 1;
        i += 1;
      }
      ')' if !in_class => {
        depth = depth.saturating_sub(1);
        i += 1;
      }
      '|' if !in_class && depth == 0 => return Vec::new(),
      _ => i += 1,
    }
  }

  let mut out = Vec::new();
  let mut cur = String::new();
  let mut depth = 0usize;
  let mut in_class = false;
  let mut i = 0usize;
  let flush = |cur: &mut String, out: &mut Vec<String>| {
    if cur.chars().count() >= 3 || cur.chars().any(is_cjk) {
      out.push(std::mem::take(cur));
    } else {
      cur.clear();
    }
  };
  let is_optional_quantifier = |pos: usize| -> bool {
    match chars.get(pos) {
      Some('?' | '*') => true,
      Some('{') => chars.get(pos + 1) == Some(&'0'),
      _ => false,
    }
  };

  while i < chars.len() {
    let c = chars[i];
    if in_class {
      if c == '\\' {
        i += 2;
      } else {
        if c == ']' {
          in_class = false;
        }
        i += 1;
      }
      continue;
    }
    if depth > 0 {
      if c == '\\' {
        i += 2;
      } else {
        if c == '[' {
          in_class = true;
        } else if c == '(' {
          depth += 1;
        } else if c == ')' {
          depth -= 1;
        }
        i += 1;
      }
      continue;
    }
    match c {
      '\\' => {
        // Only treat escaped ASCII punctuation as a literal; bail on character classes (`\d`, `\w`, `\s`, `\b`, `\p`, etc.).
        if let Some(&next) = chars.get(i + 1)
          && next.is_ascii_punctuation()
        {
          if is_optional_quantifier(i + 2) {
            flush(&mut cur, &mut out);
          } else {
            cur.push(next);
          }
        } else {
          flush(&mut cur, &mut out);
        }
        i += 2;
      }
      '[' => {
        flush(&mut cur, &mut out);
        in_class = true;
        i += 1;
      }
      '(' => {
        flush(&mut cur, &mut out);
        depth += 1;
        i += 1;
      }
      '.' | '^' | '$' | '+' | '*' | '?' | '{' | '}' | ')' => {
        flush(&mut cur, &mut out);
        i += 1;
      }
      ch => {
        if is_optional_quantifier(i + 1) {
          flush(&mut cur, &mut out);
        } else {
          cur.push(ch);
        }
        i += 1;
      }
    }
  }
  flush(&mut cur, &mut out);
  out
}
