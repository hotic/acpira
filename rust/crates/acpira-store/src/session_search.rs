//! Full-text search over saved session records. For legacy history and agent queries only the conversation is
//! indexed: user prompts, steered messages and the agent's reply text; tool output, thoughts, plans and attachments stay
//! out, so a hit reads like a line of the chat. Titles are matched by the webview itself and only join here so a
//! multi-word query may split its terms between the title and the conversation.
//!
//! The extracted text is cached per record file and re-read only when the file's modification time or size changes,
//! so a query typed one key at a time parses each record once. The records directory is shared by every window, which
//! is why the cache revalidates against the disk on every search instead of listening to this host's own writes.
//!
//! Each cached message also carries its turn number (`session_digest::TurnCounter`), which agents' `search_sessions`
//! answers with (`tool_hits`); the history list ignores it.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Deserializer};
use serde::de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::de::value::{BorrowedStrDeserializer, MapAccessDeserializer, SeqAccessDeserializer, StringDeserializer};
use tokio::sync::Semaphore;
use tokio::time::Instant;

use acpira_shared::protocol::{SearchSource, SessionHit};

use crate::session_digest::TurnCounter;
use crate::transcript_store::TranscriptStore;

mod palette;

/// Context kept before the first match, in display columns (a CJK character counts two), and the whole snippet's length
/// in characters. The history row shows about forty columns and truncates the rest, so the lead stays short enough for
/// the match itself to land on screen
const SNIPPET_BEFORE: usize = 12;
const SNIPPET_LEN: usize = 160;
/// Replies stay bounded however broad the query; the most recently written records win
pub const HITS_MAX: usize = 200;
/// Longer queries are cut here: nothing useful is typed past it and the terms are matched against every record
pub const QUERY_MAX: usize = 200;

/// Deserializes a variant directly from the fields after its tag.
#[doc(hidden)]
pub trait IndexedVariant: Sized {
  const TAG: &'static str;

  fn from_tag<'de, D: Deserializer<'de>>(tag: &str, fields: D) -> Result<Self, D::Error>;
}

/// Reads the serializer's first-field tags without buffering a whole turn or block as Serde content.
#[doc(hidden)]
#[derive(Debug)]
pub struct Indexed<T>(pub T);

#[derive(Deserialize)]
#[serde(transparent)]
struct FieldName<'a>(#[serde(borrow)] Cow<'a, str>);

struct VariantFields<'a, M> {
  map: M,
  first: Option<Cow<'a, str>>,
  consumed_tag: Option<&'static str>,
}

impl<'de, M: MapAccess<'de>> MapAccess<'de> for VariantFields<'de, M> {
  type Error = M::Error;

  fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error> {
    let field = match self.first.take() {
      Some(name) => name,
      None => {
        let Some(FieldName(name)) = self.map.next_key()? else { return Ok(None) };
        name
      }
    };
    if let Some(tag) = self.consumed_tag
      && field == tag
    {
      return Err(Self::Error::duplicate_field(tag));
    }
    match field {
      Cow::Borrowed(name) => seed.deserialize(BorrowedStrDeserializer::new(name)),
      Cow::Owned(name) => seed.deserialize(StringDeserializer::new(name)),
    }
    .map(Some)
  }

  fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Self::Error> {
    self.map.next_value_seed(seed)
  }
}

impl<'de, T: Deserialize<'de> + IndexedVariant> Deserialize<'de> for Indexed<T> {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    struct TaggedVisitor<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de> + IndexedVariant> Visitor<'de> for TaggedVisitor<T> {
      type Value = Indexed<T>;

      fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a value tagged with {}", T::TAG)
      }

      fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let Some(FieldName(first)) = map.next_key()? else { return Err(M::Error::missing_field(T::TAG)) };
        if first == T::TAG {
          let FieldName(tag) = map.next_value()?;
          let fields = MapAccessDeserializer::new(VariantFields { map, first: None, consumed_tag: Some(T::TAG) });
          T::from_tag(&tag, fields).map(Indexed)
        } else {
          // Imported or hand-written JSON can put the tag anywhere.
          let fields = MapAccessDeserializer::new(VariantFields { map, first: Some(first), consumed_tag: None });
          T::deserialize(fields).map(Indexed)
        }
      }

      fn visit_seq<S: SeqAccess<'de>>(self, seq: S) -> Result<Self::Value, S::Error> {
        T::deserialize(SeqAccessDeserializer::new(seq)).map(Indexed)
      }
    }

    deserializer.deserialize_any(TaggedVisitor(PhantomData))
  }
}

/// Unknown roles and block types still let a record contribute its known parts.
#[derive(Deserialize)]
struct LiteRecord {
  #[serde(default)]
  title: String,
  #[serde(default)]
  turns: Vec<Indexed<LiteTurn>>,
}

#[derive(Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
enum LiteTurn {
  User(LiteUser),
  Agent(LiteAgent),
  #[serde(other)]
  Other,
}

impl IndexedVariant for LiteTurn {
  const TAG: &'static str = "role";

  fn from_tag<'de, D: Deserializer<'de>>(tag: &str, fields: D) -> Result<Self, D::Error> {
    match tag {
      "user" => LiteUser::deserialize(fields).map(Self::User),
      "agent" => LiteAgent::deserialize(fields).map(Self::Agent),
      _ => IgnoredAny::deserialize(fields).map(|_| Self::Other),
    }
  }
}

#[derive(Deserialize)]
struct LiteUser {
  #[serde(default)]
  text: String,
  #[serde(default)]
  auto: Option<bool>,
}

#[derive(Deserialize)]
struct LiteAgent {
  #[serde(default)]
  blocks: Vec<Indexed<LiteBlock>>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum LiteBlock {
  Text(LiteReply),
  Steer(LiteSteer),
  ToolCall(LiteTool),
  #[serde(other)]
  Other,
}

impl IndexedVariant for LiteBlock {
  const TAG: &'static str = "type";

  fn from_tag<'de, D: Deserializer<'de>>(tag: &str, fields: D) -> Result<Self, D::Error> {
    match tag {
      "text" => LiteReply::deserialize(fields).map(Self::Text),
      "steer" => LiteSteer::deserialize(fields).map(Self::Steer),
      "tool_call" => LiteTool::deserialize(fields).map(Self::ToolCall),
      _ => IgnoredAny::deserialize(fields).map(|_| Self::Other),
    }
  }
}

#[derive(Deserialize)]
struct LiteReply {
  #[serde(default)]
  markdown: String,
}

#[derive(Deserialize)]
struct LiteSteer {
  #[serde(default)]
  text: String,
}

// Only the identifying parts of a tool call, never its input, output, metadata or localized verb.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiteTool {
  target: Option<String>,
  mcp_server: Option<String>,
  locations: Option<Vec<acpira_shared::transcript::Location>>,
}

/// What a record file looked like when it was read: a changed stamp means read it again
type Stamp = (Option<SystemTime>, u64);

struct Entry {
  stamp: Stamp,
  /// Folded title, for terms that only the title carries
  title: String,
  /// Each message with its whitespace collapsed, and the same text folded; both have the same number of chars
  messages: Vec<String>,
  folded: Vec<String>,
  /// The turn each message belongs to, numbered as `read_session` numbers them
  turns: Vec<u32>,
  sources: Vec<SearchSource>,
  // Kept separate so tool targets cannot leak into the conversation-only APIs.
  tools: Vec<String>,
}

/// Lower-cases one char to one char, so a match position in folded text is the same char position in the original
pub fn fold(s: &str) -> String {
  if s.is_ascii() {
    s.to_ascii_lowercase()
  } else {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
  }
}

fn collapse(s: &str) -> String {
  fn join_words<'a>(mut words: impl Iterator<Item = &'a str>, capacity: usize) -> String {
    let Some(first) = words.next() else { return String::new() };
    let mut out = String::with_capacity(capacity);
    out.push_str(first);
    for word in words {
      out.push(' ');
      out.push_str(word);
    }
    out
  }
  // Rust's ASCII whitespace excludes vertical tab; the Unicode definition used here includes it.
  if s.is_ascii() && !s.as_bytes().contains(&b'\x0b') {
    join_words(s.split_ascii_whitespace(), s.len())
  } else {
    join_words(s.split_whitespace(), s.len())
  }
}

fn entry_of(stamp: Stamp, raw: &[u8]) -> Entry {
  let mut entry = Entry { stamp, title: String::new(), messages: vec![], folded: vec![], turns: vec![], sources: vec![], tools: vec![] };
  let Ok(r) = serde_json::from_slice::<LiteRecord>(raw) else {
    // Remember an unreadable record as empty until its stamp changes.
    return entry;
  };
  entry.title = fold(&r.title);
  let mut push = |turn, source, text: &str| {
    let message = collapse(text);
    if !message.is_empty() {
      entry.folded.push(fold(&message));
      entry.messages.push(message);
      entry.turns.push(turn);
      entry.sources.push(source);
    }
  };
  let mut counter = TurnCounter::default();
  for Indexed(turn) in r.turns {
    match turn {
      LiteTurn::User(user) => push(counter.user(user.auto == Some(true)), SearchSource::User, &user.text),
      LiteTurn::Agent(agent) => {
        let n = counter.agent();
        for Indexed(block) in agent.blocks {
          match block {
            LiteBlock::Text(reply) => push(n, SearchSource::Reply, &reply.markdown),
            LiteBlock::Steer(steer) => push(n, SearchSource::User, &steer.text),
            LiteBlock::ToolCall(tool) => {
              if let Some(text) = tool.search_text() {
                entry.tools.push(text);
              }
            }
            LiteBlock::Other => {}
          }
        }
      }
      // A role this build does not know is not numbered: read_session cannot read it either.
      LiteTurn::Other => {}
    }
  }
  entry
}

/// The text from a short lead before the first occurrence of `term` in `message`, `pos` being its byte offset in the
/// folded copy. The match always sits near the start, even at the end of a long message, since the row cuts the tail
fn snippet(message: &str, folded: &str, pos: usize, term: &str) -> String {
  let ascii = message.is_ascii();
  let at = if ascii {
    pos
  } else {
    let chars = folded.get(..pos).unwrap_or_default().chars().count();
    message.char_indices().nth(chars).map_or(message.len(), |(at, _)| at)
  };
  let lead = message.get(..at).unwrap_or_default();
  let mut start = at;
  let mut width = 0;
  for (index, c) in lead.char_indices().rev() {
    let columns = if ascii { 1 } else { col_width(c) };
    if width + columns > SNIPPET_BEFORE {
      break;
    }
    start = index;
    width += columns;
  }
  // A cut through a word moves to the next word start if it comes before the match.
  if start > 0
    && lead.get(..start).and_then(|s| s.chars().next_back()).is_some_and(|c| !c.is_whitespace())
    && let Some(prefix) = lead.get(start..)
    && prefix.chars().next().is_some_and(|c| !c.is_whitespace())
    && let Some(space) = prefix.find(char::is_whitespace)
    && let Some(c) = prefix.get(space..).and_then(|s| s.chars().next())
  {
    start += space + c.len_utf8();
  }

  let tail = message.get(start..).unwrap_or_default();
  let match_end = if ascii {
    at - start + term.len()
  } else {
    lead.get(start..).unwrap_or_default().chars().count() + term.chars().count()
  };
  let limit = SNIPPET_LEN.max(match_end);
  let end = if ascii { limit.min(tail.len()) } else { tail.char_indices().nth(limit).map_or(tail.len(), |(at, _)| at) };
  let mut out = String::with_capacity(end + 2 * '…'.len_utf8());
  if start > 0 {
    out.push('…');
  }
  out.push_str(tail.get(..end).unwrap_or_default());
  if end < tail.len() {
    out.push('…');
  }
  out
}

/// Display columns of a character: two for East Asian wide and fullwidth forms and emoji, one otherwise
fn col_width(c: char) -> usize {
  match c as u32 {
    0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F
    | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD => 2,
    _ => 1,
  }
}

/// Every term must occur in the title or the conversation; the snippet comes from the first message holding any term.
/// A session whose terms all sit in its title is left to the webview's own title match
fn hit_of(id: &str, e: &Entry, terms: &[String]) -> Option<SessionHit> {
  numbered_hit(id, e, terms).map(|(_, h)| h)
}

/// `hit_of` with the turn of the message the snippet comes from
fn numbered_hit(id: &str, e: &Entry, terms: &[String]) -> Option<(u32, SessionHit)> {
  if !terms.iter().all(|t| e.title.contains(t.as_str()) || e.folded.iter().any(|m| m.contains(t.as_str()))) {
    return None;
  }
  for ((message, folded), turn) in e.messages.iter().zip(&e.folded).zip(&e.turns) {
    let first = terms.iter().filter_map(|t| folded.find(t.as_str()).map(|pos| (pos, t))).min_by_key(|(pos, _)| *pos);
    if let Some((pos, term)) = first {
      return Some((*turn, SessionHit {
        id: id.to_owned(), snippet: snippet(message, folded, pos, term), matched: None, scattered: None, summary: None,
      }));
    }
  }
  None
}

/// The distinct folded terms of a query, cut to `QUERY_MAX` chars
pub fn terms_of(query: &str) -> Vec<String> {
  let cut: String = query.chars().take(QUERY_MAX).collect();
  let mut seen = HashSet::new();
  fold(&cut).split_whitespace().filter(|t| seen.insert(t.to_string())).map(str::to_owned).collect()
}

const INDEX_IDLE: Duration = Duration::from_secs(5 * 60);

/// Search and usage scans serialize refreshes, and keep their index warm for a burst of reads.
pub struct IndexActivity {
  pub refresh: Arc<Semaphore>,
  last_read: parking_lot::Mutex<Option<Instant>>,
  idle_for: Duration,
}

impl Default for IndexActivity {
  fn default() -> Self {
    Self { refresh: Arc::new(Semaphore::new(1)), last_read: Default::default(), idle_for: INDEX_IDLE }
  }
}

impl IndexActivity {
  /// Called under the refresh permit, including when a scan's caller has gone away. Only one
  /// timer runs per burst. Its callback holds a weak cache reference and returns the data to drop.
  pub fn after_read<T: Send + 'static>(self: &Arc<Self>, take: impl FnOnce() -> T + Send + 'static) {
    let now = Instant::now();
    if self.last_read.lock().replace(now).is_some() {
      return;
    }
    let weak = Arc::downgrade(self);
    let idle_for = self.idle_for;
    tokio::spawn(async move {
      let mut due = now + idle_for;
      loop {
        tokio::time::sleep_until(due).await;
        let Some(activity) = weak.upgrade() else { return };
        let Ok(permit) = activity.refresh.acquire().await else { return };
        let mut last = activity.last_read.lock();
        if let Some(at) = *last {
          due = at + idle_for;
          if due > Instant::now() {
            continue;
          }
        }
        *last = None;
        drop(last);
        let old = take();
        drop(permit);
        tokio::task::spawn_blocking(move || drop(old));
        return;
      }
    });
  }
}

/// One per manager: the cache outlives single searches and is shared by every view of this sidecar.
#[derive(Default)]
pub struct SessionSearch {
  cache: Arc<Mutex<HashMap<String, Entry>>>,
  activity: Arc<IndexActivity>,
}

impl SessionSearch {
  /// Reclaim the index on drain if no refresh is in flight, even inside the normal quiet period.
  pub fn clear_if_idle(&self) {
    let Ok(permit) = self.activity.refresh.try_acquire() else { return };
    let old = std::mem::take(&mut *self.cache.lock().unwrap_or_else(|e| e.into_inner()));
    drop(permit);
    drop(old);
  }

  /// Search through the store's unified read path.
  pub async fn search(&self, store: Arc<TranscriptStore>, query: &str) -> Vec<SessionHit> {
    let terms = terms_of(query);
    if terms.is_empty() {
      return vec![];
    }
    self
      .with_refreshed(store, None, move |cache, _| {
        let mut hits: Vec<(Option<SystemTime>, SessionHit)> =
          cache.iter().filter_map(|(id, e)| hit_of(id, e, &terms).map(|h| (e.stamp.0, h))).collect();
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        hits.truncate(HITS_MAX);
        hits.into_iter().map(|(_, h)| h).collect()
      })
      .await
  }

  /// The conversation hits among `ids` for an agent's `search_sessions`: id → (turn, snippet).
  pub async fn tool_hits(&self, store: Arc<TranscriptStore>, query: &str, ids: Option<HashSet<String>>) -> HashMap<String, (u32, String)> {
    let terms = terms_of(query);
    if terms.is_empty() {
      return HashMap::new();
    }
    self
      .with_refreshed(store, ids, move |cache, ids| {
        let hit = |(id, e): (&String, &Entry)| numbered_hit(id, e, &terms).map(|(turn, h)| (id.clone(), (turn, h.snippet)));
        match ids {
          Some(ids) => ids.iter().filter_map(|id| cache.get_key_value(id)).filter_map(hit).collect(),
          None => cache.iter().filter_map(hit).collect(),
        }
      })
      .await
  }

  async fn with_refreshed<T: Default + Send + 'static>(
    &self,
    store: Arc<TranscriptStore>,
    ids: Option<HashSet<String>>,
    query: impl FnOnce(&HashMap<String, Entry>, Option<&HashSet<String>>) -> T + Send + 'static,
  ) -> T {
    // Keep refreshes in order, including when a caller cancels a running blocking scan.
    let activity = self.activity.clone();
    let Ok(permit) = activity.refresh.clone().acquire_owned().await else { return T::default() };
    let sources = store.search_sources().await;
    let cache = self.cache.clone();
    tokio::task::spawn_blocking(move || {
      let _permit = permit;
      let dirty: Vec<_> = {
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        sources.iter()
          .filter(|src| ids.as_ref().is_none_or(|ids| ids.contains(&src.id)))
          .filter(|src| cache.get(&src.id).is_none_or(|entry| entry.stamp != src.stamp))
          .collect()
      };
      let entries = store.scan_sources(&dirty, true, |src, raw| Some(entry_of(src.stamp, raw)));
      let present: HashSet<_> = sources.iter().map(|src| src.id.as_str()).collect();
      let weak = Arc::downgrade(&cache);
      let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
      for (src, entry) in entries {
        cache.insert(src.id.clone(), entry);
      }
      cache.retain(|id, _| present.contains(id.as_str()));
      let result = query(&cache, ids.as_ref());
      drop(cache);
      activity.after_read(move || weak.upgrade().map(|cache| std::mem::take(&mut *cache.lock().unwrap_or_else(|e| e.into_inner()))));
      result
    })
    .await
    .unwrap_or_default()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn entry(title: &str, raw: &str) -> Entry {
    entry_of((None, 0), format!(r#"{{"title":{},"turns":{raw}}}"#, serde_json::to_string(title).unwrap()).as_bytes())
  }

  #[test]
  fn only_the_conversation_is_indexed() {
    let e = entry(
      "t",
      r#"[{"role":"user","text":"hello\n\n  world"},{"role":"agent","blocks":[
        {"type":"thought","text":"secret thinking"},
        {"type":"tool_call","id":"1","title":"grep needle"},
        {"type":"text","markdown":"The **answer**"},
        {"type":"steer","id":"s","text":"steer me"},
        {"type":"future_block","x":1}]},{"role":"narrator"}]"#,
    );
    assert_eq!(e.messages, vec!["hello world", "The **answer**", "steer me"]);
    assert_eq!(e.turns, vec![1, 1, 1]);
    assert!(hit_of("a", &e, &terms_of("secret")).is_none());
    assert!(hit_of("a", &e, &terms_of("needle")).is_none());
    assert_eq!(hit_of("a", &e, &terms_of("ANSWER")).unwrap().snippet, "The **answer**");
  }

  #[test]
  fn tag_order_and_legacy_whitespace_keep_the_same_turn_and_first_hit() {
    let e = entry(
      "Parser",
      r#"[{"text":"\u000b Setup \t","role":"user"},{"role":"agent","blocks":[
        {"text":{"nested":["needle",{"fake":"needle"}]},"type":"future_block"},
        {"type":"thought","text":"needle"},
        {"markdown":"First needle","type":"text","text":false}]},
        {"text":"go on","auto":true,"role":"user"},
        {"role":"agent","blocks":[{"text":"follow\u000bup","type":"steer"}]}]"#,
    );
    assert_eq!(e.messages, ["Setup", "First needle", "go on", "follow up"]);
    assert_eq!(e.turns, [1, 1, 1, 1]);
    let (turn, hit) = numbered_hit("s", &e, &terms_of("parser needle follow")).unwrap();
    assert_eq!((turn, hit.snippet.as_str()), (1, "First needle"));

    let invalid = entry("Bad", r#"[{"role":"agent","blocks":[{"type":"thought","type":"text","markdown":"needle"}]}]"#);
    assert!(invalid.messages.is_empty());
  }

  #[test]
  fn every_term_must_match_across_title_and_messages() {
    let e = entry("Refactor parser", r#"[{"role":"user","text":"make the lexer faster"}]"#);
    assert_eq!(hit_of("a", &e, &terms_of("parser lexer")).unwrap().snippet, "make the lexer faster");
    assert!(hit_of("a", &e, &terms_of("lexer missing")).is_none());
    // Title-only matches belong to the webview's title filter
    assert!(hit_of("a", &e, &terms_of("refactor")).is_none());
  }

  #[test]
  fn snippets_keep_context_and_mark_cuts() {
    let long = format!("{}needle{}", "a".repeat(100), "b".repeat(300));
    let e = entry("t", &format!(r#"[{{"role":"user","text":"{long}"}}]"#));
    let s = hit_of("a", &e, &terms_of("NEEDLE")).unwrap().snippet;
    assert!(s.starts_with('…') && s.ends_with('…'));
    assert_eq!(s.chars().count(), SNIPPET_LEN + 2);
    assert_eq!(s.split_once("needle").unwrap().0.trim_start_matches('…').chars().count(), SNIPPET_BEFORE);
  }

  #[test]
  fn snippets_lead_with_the_match_however_late_it_comes() {
    // Wide characters spend two columns of the lead, and a match at the end of a long message is not pulled back
    let e = entry("t", &format!(r#"[{{"role":"user","text":"{}标题"}}]"#, "会话".repeat(100)));
    assert_eq!(hit_of("a", &e, &terms_of("标题")).unwrap().snippet, "…会话会话会话标题");
    // A lead that starts inside a word skips to the next word
    let e = entry("t", r#"[{"role":"user","text":"the quick brownish fox needle"}]"#);
    assert_eq!(hit_of("a", &e, &terms_of("needle")).unwrap().snippet, "…fox needle");
  }

  #[test]
  fn folding_keeps_char_positions_for_wide_text() {
    let e = entry("t", r#"[{"role":"agent","blocks":[{"type":"text","markdown":"İstanbul 会话搜索 ÄBC"}]}]"#);
    assert_eq!(hit_of("a", &e, &terms_of("会话")).unwrap().snippet, "İstanbul 会话搜索 ÄBC");
    assert_eq!(hit_of("a", &e, &terms_of("äbc")).unwrap().snippet, "…会话搜索 ÄBC");
  }

  #[test]
  fn snippets_equal_the_character_based_baseline() {
    fn reference(message: &str, folded: &str, pos: usize, term: &str) -> String {
      let chars: Vec<char> = message.chars().collect();
      let at = folded.get(..pos).unwrap_or_default().chars().count();
      let mut start = at;
      let mut width = 0;
      while start > 0 && width + col_width(chars[start - 1]) <= SNIPPET_BEFORE {
        start -= 1;
        width += col_width(chars[start]);
      }
      if start > 0
        && !chars[start - 1].is_whitespace()
        && !chars[start].is_whitespace()
        && let Some(space) = chars[start..at].iter().position(|c| c.is_whitespace())
      {
        start += space + 1;
      }
      let end = (start + SNIPPET_LEN).max(at + term.chars().count()).min(chars.len());
      let mut out = String::new();
      if start > 0 {
        out.push('…');
      }
      out.extend(&chars[start..end]);
      if end < chars.len() {
        out.push('…');
      }
      out
    }

    for message in [
      "word ".repeat(10_000) + "Needle",
      "İ Ⱥ Ä 中 👀 Needle ".repeat(40),
      "xx\u{000b}aaaaa\u{2003}needle Longword".into(),
    ] {
      let message = collapse(&message);
      let folded = fold(&message);
      for term in [fold("Needle"), fold("İ"), fold("Ⱥ"), "中".into(), "👀".into(), folded.chars().take(190).collect()] {
        for (pos, _) in folded.match_indices(term.as_str()) {
          assert_eq!(snippet(&message, &folded, pos, &term), reference(&message, &folded, pos, &term));
        }
      }
    }
  }

  // The numbers must be read_session's: session_digest::rounds over the same record
  #[test]
  fn messages_carry_the_turn_numbers_read_session_uses() {
    let raw = r#"[{"role":"agent","blocks":[{"type":"text","markdown":"hi"}]},{"role":"user","text":"one"},
      {"role":"agent","blocks":[{"type":"text","markdown":"first"}]},{"role":"user","text":"go on","auto":true,"autoReason":"retry"},
      {"role":"agent","blocks":[{"type":"text","markdown":"more"}]},{"role":"user","text":"two"},{"role":"agent","blocks":[{"type":"steer","id":"s","text":"wait"}]}]"#;
    let e = entry("t", raw);
    assert_eq!(e.turns, vec![1, 2, 2, 2, 2, 3, 3]);
    assert_eq!(numbered_hit("a", &e, &terms_of("more")).unwrap().0, 2);
    assert_eq!(numbered_hit("a", &e, &terms_of("wait")).unwrap().0, 3);
  }

  #[tokio::test]
  async fn scoped_tool_hits_only_warm_requested_bodies_and_full_scans_prune_missing_sessions() {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptStore::new(root.path().into(), Arc::new(|_| {}), None);
    for id in ["first", "second", "other"] {
      std::fs::write(root.path().join(format!("{id}.json")), br#"{"turns":[{"role":"user","text":"needle"}]}"#).unwrap();
    }
    let search = SessionSearch::default();
    for (id, count) in [("first", 1), ("second", 2)] {
      let hits = search.tool_hits(store.clone(), "needle", Some(HashSet::from([id.to_owned()]))).await;
      assert_eq!(hits, HashMap::from([(id.to_owned(), (1, "needle".to_owned()))]));
      let cache = search.cache.lock().unwrap();
      assert_eq!(cache.len(), count);
      assert!(cache.contains_key("first"));
      assert!(!cache.contains_key("other"));
    }
    std::fs::remove_file(root.path().join("first.json")).unwrap();
    assert_eq!(search.search(store, "needle").await.len(), 2);
    assert!(!search.cache.lock().unwrap().contains_key("first"));
  }

  #[tokio::test]
  async fn drain_skips_a_cancelled_call_until_its_blocking_refresh_finishes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("s.json"), br#"{"turns":[{"role":"user","text":"needle"}]}"#).unwrap();
    let store = TranscriptStore::new(root.path().into(), Arc::new(|_| {}), None);
    let search = Arc::new(SessionSearch::default());
    assert_eq!(search.search(store.clone(), "needle").await.len(), 1);
    let last = *search.activity.last_read.lock();
    assert!(search.search(store.clone(), "   ").await.is_empty());
    assert_eq!(*search.activity.last_read.lock(), last);
    let (started, ready) = tokio::sync::oneshot::channel();
    let (finish, waiting) = std::sync::mpsc::channel();
    let (worker, records) = (search.clone(), store.clone());
    let request = tokio::spawn(async move {
      worker.with_refreshed(records, None, move |_, _| {
        started.send(()).unwrap();
        waiting.recv().unwrap();
      }).await;
    });
    ready.await.unwrap();
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    search.clear_if_idle();
    assert!(search.activity.refresh.try_acquire().is_err());
    finish.send(()).unwrap();
    let permit = search.activity.refresh.acquire().await.unwrap();
    assert_eq!(search.cache.lock().unwrap().len(), 1);
    drop(permit);
    search.clear_if_idle();
    assert_eq!(search.cache.lock().unwrap().capacity(), 0);
    assert_eq!(search.search(store, "needle").await.len(), 1);
  }

  #[tokio::test]
  async fn quiet_search_releases_the_map_without_another_query() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("s.json"), br#"{"turns":[{"role":"user","text":"needle"}]}"#).unwrap();
    let store = TranscriptStore::new(root.path().into(), Arc::new(|_| {}), None);
    let search = SessionSearch {
      activity: Arc::new(IndexActivity { idle_for: Duration::from_millis(10), ..Default::default() }),
      ..Default::default()
    };
    assert_eq!(search.search(store, "needle").await.len(), 1);
    tokio::time::timeout(Duration::from_secs(3), async {
      while search.cache.lock().unwrap().capacity() != 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
      }
    }).await.unwrap();
  }

  #[tokio::test]
  async fn sqlite_backed_records_are_searched_whole() {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptStore::new(root.path().to_path_buf(), Arc::new(|_| {}), None);
    let record: crate::record::SessionRecord = serde_json::from_value(serde_json::json!({
      "id": "searchable", "agent": "claude", "cwd": "/w", "title": "SQLite", "updatedAt": "1",
      "turns": [{ "role": "user", "text": "needle in the database" }]
    }))
    .unwrap();
    store.flush(Arc::new(record)).await.unwrap();
    let hits = SessionSearch::default().search(store, "needle").await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].snippet, "needle in the database");
  }

  #[tokio::test]
  async fn hits_are_ordered_by_time_whichever_backend_holds_the_session() {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptStore::new(root.path().to_path_buf(), Arc::new(|_| {}), None);
    // A record from before the database, last written long ago
    let old = root.path().join("legacy.json");
    std::fs::write(&old, r#"{"id":"legacy","agent":"claude","cwd":"/w","updatedAt":"1","turns":[{"role":"user","text":"needle in a file"}]}"#).unwrap();
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86_400)).unwrap();
    let packed: crate::record::SessionRecord = serde_json::from_value(serde_json::json!({
      "id": "packed", "agent": "claude", "cwd": "/w", "updatedAt": "1",
      "turns": [{ "role": "user", "text": "x".repeat(crate::pack::PACK_MIN as usize) },
                { "role": "agent", "blocks": [{ "type": "text", "markdown": "needle in the archive" }] }]
    }))
    .unwrap();
    let packed_path = root.path().join("packed.json");
    std::fs::write(&packed_path, serde_json::to_vec(&packed).unwrap()).unwrap();
    crate::pack::pack(root.path(), "packed", SystemTime::now() + crate::pack::PACK_AFTER).unwrap().unwrap();
    std::fs::File::options().write(true).open(&packed_path).unwrap().set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(172_800)).unwrap();
    for i in 0..9 {
      std::fs::write(root.path().join(format!("other{i}.json")), r#"{"title":"Other","turns":[{"role":"user","text":"elsewhere"}]}"#).unwrap();
    }

    let record: crate::record::SessionRecord = serde_json::from_value(serde_json::json!({
      "id": "recent", "agent": "claude", "cwd": "/w", "updatedAt": "2", "turns": [{ "role": "user", "text": "needle in the database" }]
    }))
    .unwrap();
    store.flush(Arc::new(record)).await.unwrap();
    let search = SessionSearch::default();
    let hits = search.search(store.clone(), "needle").await;
    assert_eq!(
      hits.iter().map(|hit| (hit.id.as_str(), hit.snippet.as_str())).collect::<Vec<_>>(),
      [("recent", "needle in the database"), ("packed", "needle in the archive"), ("legacy", "needle in a file")]
    );
    let tool = search.tool_hits(store, "needle", Some(HashSet::from(["packed".into(), "legacy".into()]))).await;
    assert_eq!(tool, HashMap::from([("packed".into(), (1, "needle in the archive".into())), ("legacy".into(), (1, "needle in a file".into()))]));
  }

  #[test]
  fn unreadable_records_are_skipped() {
    let e = entry_of((None, 0), b"{not json");
    assert!(e.messages.is_empty());
  }
}
