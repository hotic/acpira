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

use acpira_shared::protocol::{SearchLocation, SearchSource, SessionHit};

use crate::db::SessionDb;
use crate::session_digest::TurnCounter;
use crate::transcript_store::{SearchSource as StoreSource, TranscriptStore};

mod disk;
mod index;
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

/// Record header alone, used when streaming root rows directly from SQLite.
#[derive(Deserialize)]
struct LiteHead {
  #[serde(default)]
  title: String,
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
pub(super) type Stamp = (Option<SystemTime>, u64);

pub(super) struct Entry {
  pub(super) stamp: Stamp,
  /// Folded title, for terms that only the title carries
  pub(super) title: String,
  /// Each message with its whitespace collapsed, and the same text folded; both have the same number of chars
  pub(super) messages: Vec<String>,
  pub(super) folded: Vec<String>,
  /// The turn each message belongs to, numbered as `read_session` numbers them
  pub(super) turns: Vec<u32>,
  pub(super) sources: Vec<SearchSource>,
  // Kept separate so tool targets cannot leak into the conversation-only APIs.
  pub(super) tools: Vec<(u32, String)>,
  pub(super) tools_folded: Vec<String>,
  /// Bitmask of present sources: bit 0 = User, bit 1 = Reply, bit 2 = Tool.
  pub(super) source_mask: u8,
  /// True when any text carries an exotic Unicode case-fold or UTF-8 byte-length drift on folding.
  pub(super) has_exotic_fold: bool,
  pub(crate) grams: index::DocGrams,
}

impl Entry {
  pub(super) fn from_parts(
    stamp: Stamp,
    title: String,
    messages: Vec<String>,
    folded: Vec<String>,
    turns: Vec<u32>,
    sources: Vec<SearchSource>,
    tools: Vec<(u32, String)>,
  ) -> Self {
    let mut source_mask = 0u8;
    for &src in &sources {
      source_mask |= match src {
        SearchSource::User => 1,
        SearchSource::Reply => 2,
        SearchSource::Tool => 4,
      };
    }
    if !tools.is_empty() {
      source_mask |= 4;
    }
    let tools_folded: Vec<String> = tools.iter().map(|(_, t)| fold(t)).collect();
    let has_exotic_fold = messages.iter().any(|m| !m.is_ascii() && m.chars().any(index::is_exotic_fold))
      || tools.iter().any(|(_, t)| !t.is_ascii() && t.chars().any(index::is_exotic_fold));
    let mut entry = Self {
      stamp,
      title,
      messages,
      folded,
      turns,
      sources,
      tools,
      tools_folded,
      source_mask,
      has_exotic_fold,
      grams: index::DocGrams::default(),
    };
    entry.grams = index::extract_doc_grams(&entry);
    entry
  }

  #[inline]
  pub(super) fn has_source(&self, source: SearchSource) -> bool {
    let bit = match source {
      SearchSource::User => 1u8,
      SearchSource::Reply => 2u8,
      SearchSource::Tool => 4u8,
    };
    (self.source_mask & bit) != 0
  }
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

#[derive(Default)]
struct EntryDraft {
  title: String,
  messages: Vec<String>,
  folded: Vec<String>,
  turns: Vec<u32>,
  sources: Vec<SearchSource>,
  tools: Vec<(u32, String)>,
}

impl EntryDraft {
  fn finish(self, stamp: Stamp) -> Entry {
    Entry::from_parts(stamp, self.title, self.messages, self.folded, self.turns, self.sources, self.tools)
  }
}

fn entry_of(stamp: Stamp, raw: &[u8]) -> Entry {
  let mut draft = EntryDraft::default();
  let Ok(r) = serde_json::from_slice::<LiteRecord>(raw) else {
    // Remember an unreadable record as empty until its stamp changes.
    return draft.finish(stamp);
  };
  draft.title = fold(&r.title);
  let mut counter = TurnCounter::default();
  for Indexed(turn) in r.turns {
    push_turn(&mut draft, &mut counter, turn);
  }
  draft.finish(stamp)
}

fn push_message(draft: &mut EntryDraft, turn: u32, source: SearchSource, text: &str) {
  let message = collapse(text);
  if !message.is_empty() {
    draft.folded.push(fold(&message));
    draft.messages.push(message);
    draft.turns.push(turn);
    draft.sources.push(source);
  }
}

fn push_block(draft: &mut EntryDraft, turn: u32, block: LiteBlock) {
  match block {
    LiteBlock::Text(reply) => push_message(draft, turn, SearchSource::Reply, &reply.markdown),
    LiteBlock::Steer(steer) => push_message(draft, turn, SearchSource::User, &steer.text),
    LiteBlock::ToolCall(tool) => {
      if let Some(text) = tool.search_text() {
        draft.tools.push((turn, text));
      }
    }
    LiteBlock::Other => {}
  }
}

fn push_turn(draft: &mut EntryDraft, counter: &mut TurnCounter, turn: LiteTurn) {
  match turn {
    LiteTurn::User(user) => push_message(draft, counter.user(user.auto == Some(true)), SearchSource::User, &user.text),
    LiteTurn::Agent(agent) => {
      let n = counter.agent();
      for Indexed(block) in agent.blocks {
        push_block(draft, n, block);
      }
    }
    // A role this build does not know is not numbered: read_session cannot read it either.
    LiteTurn::Other => {}
  }
}

/// Fast-path skip for standard serialized agent block types that never contribute searchable text.
fn is_skippable_block(raw: &[u8]) -> bool {
  const PREFIXES: &[&[u8]] = &[
    b"{\"type\":\"thought\"",
    b"{\"type\":\"plan\"",
    b"{\"type\":\"question\"",
    b"{\"type\":\"notice\"",
    b"{\"type\":\"compaction\"",
    b"{\"type\":\"plan_document\"",
  ];
  PREFIXES.iter().any(|p| raw.starts_with(p))
}

/// Stream a database-backed session's root rows directly into an `Entry`, bypassing full JSON splicing and ignored blocks.
/// Returns `None` to fall back to the whole-record loader when the body layout is non-standard or unreadable.
fn entry_of_db_rows(
  source: &StoreSource,
  connection: &rusqlite::Connection,
  decompressor: &mut Option<zstd::bulk::Decompressor<'static>>,
  scratch: &mut Vec<u8>,
) -> Option<Entry> {
  let mut draft = EntryDraft::default();
  let mut counter = TurnCounter::default();
  let mut current_agent: Option<u32> = None;
  let mut expected_turn: i64 = 0;

  let streamed = SessionDb::stream_root_rows_on(connection, &source.id, decompressor, scratch, |turn, block, raw| {
    if turn == -1 && block == -1 {
      let head: LiteHead = serde_json::from_slice(raw)?;
      draft.title = fold(&head.title);
      return Ok(());
    }
    if block == -1 {
      if turn != expected_turn {
        return Err(anyhow::anyhow!("turn {turn} out of order (expected {expected_turn})"));
      }
      expected_turn += 1;
      // Standard agent turn heads serialize `"role":"agent"` first and `"blocks":[]` empty.
      if raw.starts_with(b"{\"role\":\"agent\"") && memchr::memmem::find(raw, b"\"blocks\":[]").is_some() {
        current_agent = Some(counter.agent());
      } else if raw.starts_with(b"{\"role\":\"user\"") {
        let user: LiteUser = serde_json::from_slice(raw)?;
        push_message(&mut draft, counter.user(user.auto == Some(true)), SearchSource::User, &user.text);
        current_agent = None;
      } else {
        let Indexed(parsed) = serde_json::from_slice::<Indexed<LiteTurn>>(raw)?;
        match parsed {
          LiteTurn::User(user) => {
            push_message(&mut draft, counter.user(user.auto == Some(true)), SearchSource::User, &user.text);
            current_agent = None;
          }
          LiteTurn::Agent(agent) => {
            let n = counter.agent();
            for Indexed(b) in agent.blocks {
              push_block(&mut draft, n, b);
            }
            current_agent = Some(n);
          }
          LiteTurn::Other => current_agent = None,
        }
      }
      return Ok(());
    }
    let Some(n) = current_agent else { return Ok(()) };
    if is_skippable_block(raw) {
      return Ok(());
    }
    if raw.starts_with(b"{\"type\":\"text\"") {
      let reply: LiteReply = serde_json::from_slice(raw)?;
      push_message(&mut draft, n, SearchSource::Reply, &reply.markdown);
    } else if raw.starts_with(b"{\"type\":\"steer\"") {
      let steer: LiteSteer = serde_json::from_slice(raw)?;
      push_message(&mut draft, n, SearchSource::User, &steer.text);
    } else if raw.starts_with(b"{\"type\":\"tool_call\"") {
      push_block(&mut draft, n, LiteBlock::ToolCall(serde_json::from_slice(raw)?));
    } else {
      let Indexed(parsed) = serde_json::from_slice::<Indexed<LiteBlock>>(raw)?;
      push_block(&mut draft, n, parsed);
    }
    Ok(())
  });

  match streamed {
    Ok(true) => Some(draft.finish(source.stamp)),
    _ => None,
  }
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
#[cfg(test)]
fn hit_of(id: &str, e: &Entry, terms: &[String]) -> Option<SessionHit> {
  numbered_hit(id, e, terms).map(|(_, h)| h)
}

/// `hit_of` with the turn of the message the snippet comes from
#[cfg(test)]
fn numbered_hit(id: &str, e: &Entry, terms: &[String]) -> Option<(u32, SessionHit)> {
  let finders: Vec<memchr::memmem::Finder<'_>> = terms.iter().map(|t| memchr::memmem::Finder::new(t.as_bytes())).collect();
  numbered_hit_finders(id, e, terms, &finders)
}

fn numbered_hit_finders(id: &str, e: &Entry, terms: &[String], finders: &[memchr::memmem::Finder<'_>]) -> Option<(u32, SessionHit)> {
  if !finders.iter().all(|f| f.find(e.title.as_bytes()).is_some() || e.folded.iter().any(|m| f.find(m.as_bytes()).is_some())) {
    return None;
  }
  for (((message, folded), &turn), &source) in e.messages.iter().zip(&e.folded).zip(&e.turns).zip(&e.sources) {
    let first = terms
      .iter()
      .zip(finders)
      .filter_map(|(t, f)| f.find(folded.as_bytes()).map(|pos| (pos, t)))
      .min_by_key(|(pos, _)| *pos);
    if let Some((pos, term)) = first {
      return Some((
        turn,
        SessionHit {
          id: id.to_owned(),
          snippet: snippet(message, folded, pos, term),
          location: Some(SearchLocation { turn, source, text: term.clone() }),
          ..Default::default()
        },
      ));
    }
  }
  None
}

fn legacy_candidates<'a>(idx: &'a index::InvertedIndex, terms: &[String]) -> index::Candidates<'a> {
  let mut lists: Vec<&'a [u32]> = Vec::new();
  let mut owned: Vec<Vec<u32>> = Vec::new();
  for term in terms {
    match idx.candidates_for_literal(term) {
      index::Candidates::All => {}
      index::Candidates::Slice(&[]) => return index::Candidates::Slice(&[]),
      index::Candidates::Slice(s) => lists.push(s),
      index::Candidates::Owned(v) => {
        if v.is_empty() {
          return index::Candidates::Slice(&[]);
        }
        owned.push(v);
      }
    }
  }
  if lists.is_empty() && owned.is_empty() {
    return index::Candidates::All;
  }
  if owned.is_empty() {
    return index::intersect_lists(lists);
  }
  let mut all: Vec<&[u32]> = Vec::with_capacity(lists.len() + owned.len());
  all.extend(lists);
  for v in &owned {
    all.push(v.as_slice());
  }
  match index::intersect_lists(all) {
    index::Candidates::All => index::Candidates::All,
    index::Candidates::Slice(s) => index::Candidates::Owned(s.to_vec()),
    index::Candidates::Owned(v) => index::Candidates::Owned(v),
  }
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

#[derive(Default)]
struct CacheState {
  index: index::InvertedIndex,
  /// Last full source snapshot verified against `index`, paired with the set of source ids not yet warmed into
  /// `index` (empty after a full scan; typically just archived/excluded sessions after a scoped `find`).
  synced_sources: Option<(Arc<Vec<StoreSource>>, HashSet<String>)>,
}

/// Which session ids a refresh needs warmed in memory.
pub(super) enum RefreshScope {
  /// Every listed session in the store.
  All,
  /// Only one session id (uses O(1) single-file + PK lookup).
  One(String),
  /// A caller-supplied subset of session ids (never allocates a `HashSet` unless a slow refresh runs).
  Subset(HashSet<String>),
  /// Borrowed from a session summary list held by `find()`; avoids cloning 3,500+ ids on the warm fast path.
  Summaries(Vec<acpira_shared::transcript::SessionSummary>),
}

/// One per manager: the cache outlives single searches and is shared by every view of this sidecar.
pub struct SessionSearch {
  cache: Arc<Mutex<CacheState>>,
  activity: Arc<IndexActivity>,
  /// Tail handle of background `.search/index.db` writes, chained in FIFO order so persistence never stalls queries.
  disk_task: Arc<parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Default for SessionSearch {
  fn default() -> Self {
    Self {
      cache: Arc::new(Mutex::new(CacheState::default())),
      activity: Arc::new(IndexActivity::default()),
      disk_task: Arc::new(parking_lot::Mutex::new(None)),
    }
  }
}

impl SessionSearch {
  /// Wait for any in-flight background `.search/index.db` persistence to complete.
  pub async fn flush_disk_index(&self) {
    let handle = self.disk_task.lock().take();
    if let Some(handle) = handle {
      let _ = handle.await;
    }
  }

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
      .with_refreshed_scope(store, RefreshScope::All, move |idx, _| {
        let finders: Vec<memchr::memmem::Finder<'_>> = terms.iter().map(|t| memchr::memmem::Finder::new(t.as_bytes())).collect();
        let cands = legacy_candidates(idx, &terms);
        let mut hits: Vec<(Option<SystemTime>, SessionHit)> = match cands.as_slice() {
          Some(doc_ids) => doc_ids
            .iter()
            .filter_map(|&doc_id| idx.entry_at(doc_id))
            .filter_map(|(id, e)| numbered_hit_finders(id, e, &terms, &finders).map(|(_, h)| (e.stamp.0, h)))
            .collect(),
          None => idx
            .iter()
            .filter_map(|(id, e)| numbered_hit_finders(id, e, &terms, &finders).map(|(_, h)| (e.stamp.0, h)))
            .collect(),
        };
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
    let scope = match ids {
      None => RefreshScope::All,
      Some(set) if set.len() == 1 => RefreshScope::One(set.into_iter().next().unwrap_or_default()),
      Some(set) => RefreshScope::Subset(set),
    };
    self
      .with_refreshed_scope(store, scope, move |idx, scope| {
        let finders: Vec<memchr::memmem::Finder<'_>> = terms.iter().map(|t| memchr::memmem::Finder::new(t.as_bytes())).collect();
        let cands = legacy_candidates(idx, &terms);
        match (scope, cands.as_slice()) {
          (RefreshScope::One(only_id), _) => idx
            .get(&only_id)
            .and_then(|e| numbered_hit_finders(&only_id, e, &terms, &finders))
            .map(|(turn, h)| HashMap::from([(only_id, (turn, h.snippet))]))
            .unwrap_or_default(),
          (RefreshScope::Subset(ids), Some(doc_ids)) => {
            if doc_ids.is_empty() {
              return HashMap::new();
            }
            let bs = index::DocBitset::from_slice(idx.slot_count(), doc_ids);
            ids
              .iter()
              .filter_map(|id| {
                let doc_id = idx.doc_id(id)?;
                if !bs.contains(doc_id) {
                  return None;
                }
                let (key, e) = idx.entry_at(doc_id)?;
                numbered_hit_finders(key, e, &terms, &finders).map(|(turn, h)| (id.clone(), (turn, h.snippet)))
              })
              .collect()
          }
          (RefreshScope::Subset(ids), None) => ids
            .iter()
            .filter_map(|id| {
              let e = idx.get(id)?;
              numbered_hit_finders(id, e, &terms, &finders).map(|(turn, h)| (id.clone(), (turn, h.snippet)))
            })
            .collect(),
          (_, Some(doc_ids)) => doc_ids
            .iter()
            .filter_map(|&doc_id| idx.entry_at(doc_id))
            .filter_map(|(id, e)| numbered_hit_finders(id, e, &terms, &finders).map(|(turn, h)| (id.to_owned(), (turn, h.snippet))))
            .collect(),
          (_, None) => idx
            .iter()
            .filter_map(|(id, e)| numbered_hit_finders(id, e, &terms, &finders).map(|(turn, h)| (id.to_owned(), (turn, h.snippet))))
            .collect(),
        }
      })
      .await
  }

  #[cfg(test)]
  async fn with_refreshed<T: Default + Send + 'static>(
    &self,
    store: Arc<TranscriptStore>,
    ids: Option<HashSet<String>>,
    query: impl FnOnce(&index::InvertedIndex, Option<&HashSet<String>>) -> T + Send + 'static,
  ) -> T {
    let scope = match ids {
      None => RefreshScope::All,
      Some(set) => RefreshScope::Subset(set),
    };
    self
      .with_refreshed_scope(store, scope, move |idx, scope| match &scope {
        RefreshScope::Subset(set) => query(idx, Some(set)),
        _ => query(idx, None),
      })
      .await
  }

  async fn with_refreshed_scope<T: Default + Send + 'static>(
    &self,
    store: Arc<TranscriptStore>,
    scope: RefreshScope,
    query: impl FnOnce(&index::InvertedIndex, RefreshScope) -> T + Send + 'static,
  ) -> T {
    // Keep refreshes in order, including when a caller cancels a running blocking scan.
    let activity = self.activity.clone();
    let Ok(permit) = activity.refresh.clone().acquire_owned().await else { return T::default() };
    let cache = self.cache.clone();
    let disk_task = self.disk_task.clone();
    tokio::task::spawn_blocking(move || {
      let _permit = permit;
      let weak = Arc::downgrade(&cache);
      let store_dir = store.dir().to_path_buf();
      let disk = disk::DiskIndex::for_store_dir(&store_dir);

      // Single-session fast path: stat one file and look up one primary key instead of scanning the whole store.
      let single_id = match &scope {
        RefreshScope::One(id) => Some(id.as_str()),
        RefreshScope::Summaries(list) if list.len() == 1 => list.first().map(|s| s.id.as_str()),
        _ => None,
      };
      if let Some(only_id) = single_id {
        let one = store.search_source_one_blocking(only_id);
        let dirty = {
          let state = cache.lock().unwrap_or_else(|e| e.into_inner());
          match &one {
            Some(src) if state.index.get(&src.id).is_none_or(|e| e.stamp != src.stamp) => Some(src),
            _ => None,
          }
        };
        let loaded = dirty.and_then(|src| {
          let mut from_disk = disk.load_matching(&[(src.id.as_str(), src.stamp)]);
          if let Some(entry) = from_disk.remove(&src.id) {
            return Some((entry, false));
          }
          store
            .scan_search_sources(&[src], entry_of_db_rows, |s, raw| Some(entry_of(s.stamp, raw)))
            .into_iter()
            .next()
            .map(|(_, entry)| (entry, true))
        });
        let mut to_persist: Option<(String, Arc<Entry>)> = None;
        let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
        match (one, loaded) {
          (Some(src), Some((entry, from_extract))) => {
            state.index.upsert(src.id.clone(), entry);
            if from_extract && let Some(doc_id) = state.index.doc_id(&src.id)
              && let Some(Some((_, arc_entry))) = state.index.docs.get(doc_id as usize)
            {
              to_persist = Some((src.id.clone(), Arc::clone(arc_entry)));
            }
            if let Some((_, unwarmed)) = &mut state.synced_sources {
              unwarmed.remove(&src.id);
            }
          }
          (None, _) => {
            state.index.remove(only_id);
          }
          (Some(_), None) => {}
        }
        let result = query(&state.index, scope);
        drop(state);
        if let Some(item) = to_persist {
          spawn_disk_persist(&disk_task, store_dir, vec![item], None);
        }
        activity.after_read(move || weak.upgrade().map(|cache| std::mem::take(&mut *cache.lock().unwrap_or_else(|e| e.into_inner()))));
        return result;
      }

      let sources = store.search_sources_shared_blocking();

      // O(1) warm skip when the store snapshot pointer did not change and all requested ids are already warm.
      let fast_clean = {
        let state = cache.lock().unwrap_or_else(|e| e.into_inner());
        state.synced_sources.as_ref().is_some_and(|(prev, unwarmed)| {
          Arc::ptr_eq(prev, &sources)
            && (unwarmed.is_empty()
              || match &scope {
                RefreshScope::All => false,
                RefreshScope::One(id) => !unwarmed.contains(id),
                RefreshScope::Subset(req) => !unwarmed.iter().any(|id| req.contains(id)),
                RefreshScope::Summaries(list) => !list.iter().any(|s| unwarmed.contains(&s.id)),
              })
        })
      };

      if fast_clean {
        let state = cache.lock().unwrap_or_else(|e| e.into_inner());
        let result = query(&state.index, scope);
        drop(state);
        activity.after_read(move || weak.upgrade().map(|cache| std::mem::take(&mut *cache.lock().unwrap_or_else(|e| e.into_inner()))));
        return result;
      }

      let summary_ids: Option<HashSet<&str>> = match &scope {
        RefreshScope::Summaries(list) => Some(list.iter().map(|s| s.id.as_str()).collect()),
        _ => None,
      };
      let wants = |id: &str| match (&scope, &summary_ids) {
        (RefreshScope::All, _) => true,
        (RefreshScope::One(only), _) => only == id,
        (RefreshScope::Subset(req), _) => req.contains(id),
        (RefreshScope::Summaries(_), Some(set)) => set.contains(id),
        _ => true,
      };

      let (dirty, unwarmed): (Vec<&StoreSource>, HashSet<String>) = {
        let state = cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut dirty = Vec::new();
        let mut unwarmed = HashSet::new();
        for src in sources.iter() {
          let fresh = state.index.get(&src.id).is_some_and(|entry| entry.stamp == src.stamp);
          if fresh {
            continue;
          }
          if wants(&src.id) {
            dirty.push(src);
          } else {
            unwarmed.insert(src.id.clone());
          }
        }
        (dirty, unwarmed)
      };

      let mut from_disk = if dirty.is_empty() {
        HashMap::new()
      } else {
        let wanted: Vec<(&str, Stamp)> = dirty.iter().map(|s| (s.id.as_str(), s.stamp)).collect();
        disk.load_matching(&wanted)
      };
      let still_dirty: Vec<&StoreSource> = dirty.into_iter().filter(|s| !from_disk.contains_key(&s.id)).collect();
      let extracted: Vec<(&StoreSource, Entry)> = if still_dirty.is_empty() {
        Vec::new()
      } else {
        store.scan_search_sources(&still_dirty, entry_of_db_rows, |src, raw| Some(entry_of(src.stamp, raw)))
      };

      let extracted_ids: Vec<String> = extracted.iter().map(|(s, _)| s.id.clone()).collect();
      let present: HashSet<&str> = sources.iter().map(|src| src.id.as_str()).collect();
      let mut state = cache.lock().unwrap_or_else(|e| e.into_inner());
      let had_removed = state.index.len() > present.len() || state.index.id_to_doc.keys().any(|id| !present.contains(id.as_str()));

      let mut merged: Vec<(String, Entry)> = Vec::with_capacity(from_disk.len() + extracted.len());
      merged.extend(from_disk.drain());
      merged.extend(extracted.into_iter().map(|(src, entry)| (src.id.clone(), entry)));
      if !merged.is_empty() {
        state.index.bulk_insert(merged);
      }
      if had_removed {
        state.index.retain_present(&present);
      }
      state.synced_sources = Some((Arc::clone(&sources), unwarmed));

      let should_persist = !extracted_ids.is_empty() || had_removed;
      let persist_items: Vec<(String, Arc<Entry>)> = if should_persist {
        extracted_ids
          .into_iter()
          .filter_map(|id| {
            let doc_id = state.index.doc_id(&id)?;
            let arc = state.index.docs.get(doc_id as usize)?.as_ref().map(|(_, e)| Arc::clone(e))?;
            Some((id, arc))
          })
          .collect()
      } else {
        Vec::new()
      };
      let persist_prune: Option<HashSet<String>> = if should_persist && (matches!(scope, RefreshScope::All) || had_removed) {
        Some(sources.iter().map(|s| s.id.clone()).collect())
      } else {
        None
      };

      let result = query(&state.index, scope);
      drop(state);
      if should_persist {
        spawn_disk_persist(&disk_task, store_dir, persist_items, persist_prune);
      }
      activity.after_read(move || weak.upgrade().map(|cache| std::mem::take(&mut *cache.lock().unwrap_or_else(|e| e.into_inner()))));
      result
    })
    .await
    .unwrap_or_default()
  }
}

fn spawn_disk_persist(
  disk_task: &Arc<parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>>,
  store_dir: std::path::PathBuf,
  items: Vec<(String, Arc<Entry>)>,
  prune: Option<HashSet<String>>,
) {
  if items.is_empty() && prune.is_none() {
    return;
  }
  if let Ok(handle) = tokio::runtime::Handle::try_current() {
    let mut slot = disk_task.lock();
    let prev = slot.take();
    *slot = Some(handle.spawn(async move {
      if let Some(prev) = prev {
        let _ = prev.await;
      }
      let _ = tokio::task::spawn_blocking(move || {
        disk::DiskIndex::for_store_dir(&store_dir).upsert_and_prune(&items, prune.as_ref());
      })
      .await;
    }));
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
      assert_eq!(cache.index.len(), count);
      assert!(cache.index.get("first").is_some());
      assert!(cache.index.get("other").is_none());
    }
    std::fs::remove_file(root.path().join("first.json")).unwrap();
    assert_eq!(search.search(store, "needle").await.len(), 2);
    assert!(search.cache.lock().unwrap().index.get("first").is_none());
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
    assert_eq!(search.cache.lock().unwrap().index.len(), 1);
    drop(permit);
    search.clear_if_idle();
    assert_eq!(search.cache.lock().unwrap().index.capacity(), 0);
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
      while search.cache.lock().unwrap().index.capacity() != 0 {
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

  #[test]
  fn streamed_db_extraction_matches_full_json_parse_on_all_fixtures() {
    let root = tempfile::tempdir().unwrap();
    let db = SessionDb::open(root.path()).unwrap();
    let conn = db.open_readonly().unwrap();
    let fixtures: serde_json::Value = serde_json::from_str(include_str!("../../../../test/fixtures/engine-patches.json")).unwrap();
    let mut decompressor = None;
    let mut scratch = Vec::new();
    let mut checked = 0;
    for case in fixtures.as_array().unwrap() {
      for key in ["first", "second"] {
        let Ok(record) = serde_json::from_value::<crate::record::SessionRecord>(case[key].clone()) else { continue };
        db.save_record(&record).unwrap();
        let raw = db.load_raw(&record.id, true).unwrap().unwrap();
        let expected = entry_of((None, 1), &raw);
        let src = StoreSource { id: record.id.clone(), stamp: (None, 1), in_database: true };
        let got = entry_of_db_rows(&src, &conn, &mut decompressor, &mut scratch).unwrap();
        assert_eq!(got.title, expected.title, "{} / {key} title", case["name"]);
        assert_eq!(got.messages, expected.messages, "{} / {key} messages", case["name"]);
        assert_eq!(got.folded, expected.folded, "{} / {key} folded", case["name"]);
        assert_eq!(got.turns, expected.turns, "{} / {key} turns", case["name"]);
        assert_eq!(got.sources, expected.sources, "{} / {key} sources", case["name"]);
        assert_eq!(got.tools, expected.tools, "{} / {key} tools", case["name"]);
        checked += 1;
      }
    }
    assert!(checked >= 10, "verified {checked} fixture records");
  }

  #[tokio::test]
  async fn disk_index_reloads_across_restarts_and_tracks_updates_and_deletes() {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptStore::new(root.path().to_path_buf(), Arc::new(|_| {}), None);
    let make = |id: &str, text: &str| -> crate::record::SessionRecord {
      serde_json::from_value(serde_json::json!({
        "id": id, "agent": "claude", "cwd": "/w", "title": format!("Title {id}"), "updatedAt": "2026-10-01T00:00:00.000Z",
        "turns": [{ "role": "user", "text": text }]
      }))
      .unwrap()
    };
    store.flush(Arc::new(make("s1", "会话搜索测试 亚像素周期"))).await.unwrap();
    store.flush(Arc::new(make("s2", "another session with İstanbul and Kelvin and ſong"))).await.unwrap();

    let first = SessionSearch::default();
    let hits = first.search(store.clone(), "搜索").await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "s1");
    first.flush_disk_index().await;
    assert!(root.path().join(".search").join("index.db").is_file());

    // A fresh instance (simulating process restart or post-idle reload) reads from `.search/index.db`.
    let second = SessionSearch::default();
    let summaries = vec![make("s1", "").summary(), make("s2", "").summary()];
    let names = HashMap::from([("claude".into(), "Claude".into())]);
    // Verify CJK 1-char, 2-char, N-char, exotic Unicode case-folding, regex alternation and `(?x)` inline flags.
    for (q, opts, expected_ids) in [
      ("搜", acpira_shared::protocol::SessionFindOptions::default(), vec!["s1"]),
      ("搜索", acpira_shared::protocol::SessionFindOptions::default(), vec!["s1"]),
      ("亚像素周期", acpira_shared::protocol::SessionFindOptions::default(), vec!["s1"]),
      ("kelvin", acpira_shared::protocol::SessionFindOptions::default(), vec!["s2"]),
      ("song", acpira_shared::protocol::SessionFindOptions::default(), vec!["s2"]),
      ("搜索|kelvin", acpira_shared::protocol::SessionFindOptions { regex: true, ..Default::default() }, vec!["s1", "s2"]),
      ("(?x) 搜 索", acpira_shared::protocol::SessionFindOptions { regex: true, ..Default::default() }, vec!["s1"]),
    ] {
      let found = second.find(store.clone(), q, opts, summaries.clone(), names.clone(), false).await.unwrap();
      let ids: Vec<&str> = found.iter().map(|h| h.id.as_str()).collect();
      assert_eq!(ids, expected_ids, "query {q:?}");
    }
    // Legacy `search()` uses `fold()`, which maps `İ` -> `i`.
    assert_eq!(second.search(store.clone(), "istanbul").await.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["s2"]);

    // Mutate s1 and delete s2: a fresh instance must reflect both immediately.
    store.flush(Arc::new(make("s1", "全新的内容 updated_needle"))).await.unwrap();
    store.remove("s2").await;
    let third = SessionSearch::default();
    assert!(third.search(store.clone(), "搜索").await.is_empty());
    let updated = third.search(store.clone(), "updated_needle").await;
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].id, "s1");
    assert!(third.search(store, "kelvin").await.is_empty());
  }
}
