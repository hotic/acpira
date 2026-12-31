//! Session palette queries share the history refresh, with a separate matcher for the opt-in filters.
use super::index::{Candidates, DocBitset, is_exotic_fold};
use super::{Entry, HITS_MAX, LiteTool, QUERY_MAX, RefreshScope, SessionSearch, collapse, snippet};
use crate::transcript_store::TranscriptStore;
use acpira_shared::protocol::{SearchLocation, SearchSource, SessionFindOptions, SessionHit};
use acpira_shared::transcript::SessionSummary;
use memchr::memmem::Finder;
use regex::{Regex, RegexBuilder};
use std::collections::HashMap;
use std::sync::Arc;

impl LiteTool {
  pub(super) fn search_text(self) -> Option<String> {
    // A shell command may embed a whole script. Index its command line, not the script body.
    let mut text = self.target.as_deref().and_then(|s| s.lines().next()).unwrap_or_default().chars().take(4096).collect::<String>();
    for label in self.mcp_server.into_iter().chain(self.locations.into_iter().flatten().map(|l| l.path)) {
      if text.len() >= 4096 {
        break;
      }
      if !label.is_empty() && label != text {
        text.push(' ');
        text.extend(label.chars().take(4096));
      }
    }
    let text = collapse(&text);
    (!text.is_empty()).then_some(text)
  }
}

impl Entry {
  // Keep the preview's original preference for conversation text over tools.
  fn searchable(&self) -> impl Iterator<Item = (&str, &str, u32, SearchSource)> {
    let body = self.messages.iter().zip(&self.folded).zip(&self.turns).zip(&self.sources)
      .map(|(((m, f), &turn), &source)| (m.as_str(), f.as_str(), turn, source));
    let tools = self.tools.iter().zip(&self.tools_folded)
      .map(|((turn, m), f)| (m.as_str(), f.as_str(), *turn, SearchSource::Tool));
    body.chain(tools)
  }

  // One bounded reply for the whole thread, even for a single character in a very large paste.
  fn occurrences(&self, literal: &Regex) -> Vec<(u32, SearchSource, usize)> {
    const MAX_GROUPS: usize = 4096;
    let mut counts = std::collections::BTreeMap::<_, usize>::new();
    for (message, _, turn, source) in self.searchable() {
      let n = literal.find_iter(message).count();
      if n != 0 {
        *counts.entry((turn, source)).or_default() += n;
      }
    }
    counts.into_iter().take(MAX_GROUPS).map(|((turn, source), n)| (turn, source, n)).collect()
  }
}

/// Whether every char in `s` has no case-folding partner in Unicode (e.g. CJK, digits, ASCII punctuation).
fn is_case_invariant(s: &str) -> bool {
  s.chars().all(|c| !is_exotic_fold(c) && c.to_lowercase().next() == Some(c) && c.to_uppercase().next() == Some(c))
}

enum TermMatcher {
  /// Exact byte search via SIMD `memchr::memmem`: bit-identical to escaped literal regex for `match_case` and
  /// case-invariant strings (all CJK terms, numbers, punctuation).
  Exact { finder: Finder<'static>, len: usize },
  /// Case-insensitive ASCII literal matched against pre-folded text when `!entry.has_exotic_fold`, with `Regex`
  /// fallback for rare entries carrying exotic Unicode fold characters (`İ`, `ı`, `ſ`, `K`) or byte-length drift.
  AsciiFolded { finder: Finder<'static>, len: usize, fallback: Regex },
  /// Full bounded non-backtracking regex engine (`options.regex`, `options.whole_word`, or cased non-ASCII literals).
  Regex(Regex),
}

impl TermMatcher {
  fn find_in_message<'a>(&self, message: &'a str, folded: &str, exotic_doc: bool) -> Option<(usize, &'a str)> {
    match self {
      Self::Exact { finder, len } => {
        let pos = finder.find(message.as_bytes())?;
        Some((pos, message.get(pos..pos + *len).unwrap_or_default()))
      }
      Self::AsciiFolded { finder, len, fallback } => {
        if !exotic_doc {
          let pos = finder.find(folded.as_bytes())?;
          return Some((pos, message.get(pos..pos + *len).unwrap_or_default()));
        }
        fallback.find(message).map(|m| (m.start(), m.as_str()))
      }
      Self::Regex(re) => re.find(message).map(|m| (m.start(), m.as_str())),
    }
  }

  /// Zero-allocation check for exotic Unicode ASCII case-fold partners (`İ` C4 B0, `ı` C4 B1, `ſ` C5 BF, `K` E2 84 AA).
  #[inline]
  fn has_exotic_bytes(bytes: &[u8]) -> bool {
    bytes.iter().any(|&b| matches!(b, 0xC4 | 0xC5 | 0xE2))
  }

  fn find_in_short<'a>(&self, text: &'a str, scratch: &mut Vec<u8>) -> Option<&'a str> {
    match self {
      Self::Exact { finder, len } => {
        let pos = finder.find(text.as_bytes())?;
        text.get(pos..pos + *len)
      }
      Self::AsciiFolded { finder, len, fallback } => {
        let bytes = text.as_bytes();
        if !Self::has_exotic_bytes(bytes) || !text.chars().any(is_exotic_fold) {
          scratch.clear();
          scratch.extend(bytes.iter().map(|b| b.to_ascii_lowercase()));
          let pos = finder.find(scratch)?;
          return text.get(pos..pos + *len);
        }
        fallback.find(text).map(|m| m.as_str())
      }
      Self::Regex(re) => re.find(text).map(|m| m.as_str()),
    }
  }

  #[inline]
  fn is_match_short(&self, text: &str, scratch: &mut Vec<u8>) -> bool {
    self.find_in_short(text, scratch).is_some()
  }
}

struct TermPlan {
  raw: String,
  matcher: TermMatcher,
}

struct Query {
  options: SessionFindOptions,
  terms: Vec<TermPlan>,
}

enum TermBodyCand {
  All,
  Empty,
  Bits(DocBitset),
}

impl TermBodyCand {
  #[inline]
  fn may_contain(&self, doc_id: Option<u32>) -> bool {
    match self {
      Self::All => doc_id.is_some(),
      Self::Empty => false,
      Self::Bits(bs) => doc_id.is_some_and(|id| bs.contains(id)),
    }
  }
}

impl Query {
  fn new(text: &str, options: SessionFindOptions) -> Option<Self> {
    let text = text.trim();
    if text.chars().count() > QUERY_MAX {
      return None;
    }
    let mut terms = Vec::new();
    let build_regex = |pattern: &str| -> Option<Regex> {
      let pat = if options.whole_word { format!(r"\b(?:{pattern})\b") } else { pattern.to_owned() };
      // Untrusted expressions run only in the engine's bounded, non-backtracking regex implementation.
      RegexBuilder::new(&pat).case_insensitive(!options.match_case).size_limit(2 << 20).build().ok()
    };
    let mut push_literal = |literal: String| -> Option<()> {
      let matcher = if options.whole_word {
        TermMatcher::Regex(build_regex(&regex::escape(&literal))?)
      } else if options.match_case || is_case_invariant(&literal) {
        let len = literal.len();
        TermMatcher::Exact { finder: Finder::new(literal.as_bytes()).into_owned(), len }
      } else if literal.is_ascii() {
        let lower = literal.to_ascii_lowercase();
        let len = lower.len();
        let fallback = build_regex(&regex::escape(&literal))?;
        TermMatcher::AsciiFolded { finder: Finder::new(lower.as_bytes()).into_owned(), len, fallback }
      } else {
        TermMatcher::Regex(build_regex(&regex::escape(&literal))?)
      };
      terms.push(TermPlan { raw: literal, matcher });
      Some(())
    };

    if options.regex && !text.is_empty() {
      let re = build_regex(text)?;
      terms.push(TermPlan { raw: text.to_owned(), matcher: TermMatcher::Regex(re) });
    } else {
      for (n, part) in text.split('"').enumerate() {
        if n % 2 == 0 {
          for term in part.split_whitespace() {
            push_literal(term.to_owned())?;
          }
        } else if !part.trim().is_empty() {
          push_literal(collapse(part))?;
        }
      }
    }
    Some(Self { options, terms })
  }

  fn includes(&self, s: &SessionSummary) -> bool {
    let opt = &self.options;
    opt.session.as_ref().is_none_or(|id| id == &s.id)
      && opt.agent.as_ref().is_none_or(|agent| agent == &s.agent)
      && opt.folders.as_ref().is_none_or(|folders| folders.contains(&s.cwd))
      && (s.archived != Some(true) || opt.session.is_some())
  }

  fn hit(&self, session: &SessionSummary, agent: &str, entry: Option<&Entry>, scratch: &mut Vec<u8>) -> Option<SessionHit> {
    let source = self.options.source;
    let mut hit = SessionHit { id: session.id.clone(), ..Default::default() };
    if self.terms.is_empty() {
      let has_any = match (source, entry) {
        (Some(s), Some(e)) => e.has_source(s),
        _ => false,
      };
      return has_any.then_some(hit);
    }
    let mut seen = vec![false; self.terms.len()];
    let mut title = false;
    if source.is_none() {
      for (plan, found) in self.terms.iter().zip(&mut seen) {
        if let Some(m) = plan.matcher.find_in_short(&session.title, scratch) {
          if self.options.regex {
            hit.matched = Some(m.to_owned());
          }
          *found = true;
        } else {
          *found = plan.matcher.is_match_short(agent, scratch);
        }
      }
      title = seen.iter().all(|&v| v);
    }

    if let Some(e) = entry {
      let exotic = e.has_exotic_fold;
      // Prefer a complete match in one message. Keep the locator paired with the exact preview, even for scattered terms.
      let mut partial = None;
      for (message, folded, turn, kind) in e.searchable().filter(|&(_, _, _, kind)| source.is_none_or(|s| s == kind)) {
        let mut first: Option<(usize, &str)> = None;
        let mut complete = true;
        for (plan, found) in self.terms.iter().zip(&mut seen) {
          if let Some((pos, matched_str)) = plan.matcher.find_in_message(message, folded, exotic) {
            *found = true;
            if first.is_none_or(|(prev_pos, _)| pos < prev_pos) {
              first = Some((pos, matched_str));
            }
          } else {
            complete = false;
          }
        }
        if let Some((pos, matched_str)) = first {
          if complete {
            let text = matched_str.chars().take(QUERY_MAX).collect::<String>();
            hit.snippet = snippet(message, message, pos, &text);
            if self.options.regex {
              hit.matched = Some(text.clone());
            }
            hit.location = Some(SearchLocation { turn, source: kind, text });
            return Some(hit);
          }
          partial.get_or_insert((message, pos, matched_str, turn, kind));
        }
      }
      if title {
        return Some(hit);
      }
      if !seen.iter().all(|&v| v) {
        return None;
      }
      let (message, pos, matched_str, turn, source) = partial?;
      hit.snippet = snippet(message, message, pos, matched_str);
      hit.location = Some(SearchLocation { turn, source, text: matched_str.to_owned() });
      hit.scattered = Some(true);
      return Some(hit);
    }

    title.then_some(hit)
  }

  /// Fast title-only match when the inverted index proved none of the terms exist in the session's body.
  fn title_only_hit(&self, session: &SessionSummary, agent: &str, scratch: &mut Vec<u8>) -> Option<SessionHit> {
    let mut hit = SessionHit { id: session.id.clone(), ..Default::default() };
    for plan in &self.terms {
      if let Some(m) = plan.matcher.find_in_short(&session.title, scratch) {
        if self.options.regex {
          hit.matched = Some(m.to_owned());
        }
      } else if !plan.matcher.is_match_short(agent, scratch) {
        return None;
      }
    }
    Some(hit)
  }
}

impl SessionSearch {
  // The caller supplies visible session metadata in recency order. Apply scope before the result cap and disk scan.
  pub async fn find(
    &self,
    store: Arc<TranscriptStore>,
    text: &str,
    options: SessionFindOptions,
    mut sessions: Vec<SessionSummary>,
    names: HashMap<String, String>,
    include_summary: bool,
  ) -> Option<Vec<SessionHit>> {
    // In-chat find treats quotes, spaces and regex metacharacters as literal text, never as palette syntax.
    if options.in_chat {
      let id = options.session?;
      let text = collapse(text);
      if text.is_empty() || text.chars().count() > QUERY_MAX || !sessions.iter().any(|s| s.id == id) {
        return Some(Vec::new());
      }
      let literal = RegexBuilder::new(&regex::escape(&text)).case_insensitive(true).build().ok()?;
      let hits = self.with_refreshed_scope(store, RefreshScope::One(id.clone()), move |idx, _| {
        let Some(entry) = idx.get(&id) else { return Vec::new() };
        let occurrences = entry.occurrences(&literal);
        if occurrences.is_empty() { return Vec::new(); }
        let summary = if include_summary { sessions.into_iter().find(|s| s.id == id) } else { None };
        vec![SessionHit { id, occurrences, summary, ..Default::default() }]
      }).await;
      return Some(hits);
    }
    let query = Query::new(text, options)?;
    sessions.retain(|s| query.includes(s));
    if sessions.is_empty() {
      return Some(Vec::new());
    }
    let hits = self
      .with_refreshed_scope(store, RefreshScope::Summaries(sessions), move |idx, scope| {
        let RefreshScope::Summaries(sessions) = scope else { return Vec::new() };
        let mut hits = Vec::new();
        let mut partial = Vec::new();
        let mut scratch = Vec::with_capacity(128);
        let slot_count = idx.slot_count();

        if query.terms.is_empty() {
          let Some(source) = query.options.source else { return Vec::new() };
          for s in sessions {
            if idx.get(&s.id).is_some_and(|e| e.has_source(source)) {
              let mut hit = SessionHit { id: s.id.clone(), ..Default::default() };
              if include_summary {
                hit.summary = Some(s);
              }
              hits.push(hit);
              if hits.len() == HITS_MAX {
                break;
              }
            }
          }
          return hits;
        }

        // Compute per-term body candidate sets from the inverted index.
        let mut term_cands: Vec<TermBodyCand> = Vec::with_capacity(query.terms.len());
        let mut rarest_idx = 0usize;
        let mut rarest_len = usize::MAX;
        for (i, plan) in query.terms.iter().enumerate() {
          let cands = if query.options.regex {
            idx.candidates_for_regex(&plan.raw)
          } else {
            idx.candidates_for_literal(&plan.raw)
          };
          let hint = cands.len_hint(slot_count);
          if hint < rarest_len {
            rarest_len = hint;
            rarest_idx = i;
          }
          let body_cand = match cands {
            Candidates::All => TermBodyCand::All,
            Candidates::Slice(&[]) => TermBodyCand::Empty,
            Candidates::Slice(s) => TermBodyCand::Bits(DocBitset::from_slice(slot_count, s)),
            Candidates::Owned(v) if v.is_empty() => TermBodyCand::Empty,
            Candidates::Owned(v) => TermBodyCand::Bits(DocBitset::from_slice(slot_count, &v)),
          };
          term_cands.push(body_cand);
        }

        if let Some(source) = query.options.source {
          // Source-filtered queries never match titles/agents: every term must exist in the body candidate sets.
          if term_cands.iter().any(|c| matches!(c, TermBodyCand::Empty)) {
            return Vec::new();
          }
          for s in sessions {
            let Some(doc_id) = idx.doc_id(&s.id) else { continue };
            if !term_cands[rarest_idx].may_contain(Some(doc_id)) {
              continue;
            }
            if term_cands.iter().enumerate().any(|(i, c)| i != rarest_idx && !c.may_contain(Some(doc_id))) {
              continue;
            }
            let Some((_, entry)) = idx.entry_at(doc_id) else { continue };
            if !entry.has_source(source) {
              continue;
            }
            let name = names.get(&s.agent).unwrap_or(&s.agent);
            if let Some(mut hit) = query.hit(&s, name, Some(entry), &mut scratch) {
              if include_summary {
                hit.summary = Some(s);
              }
              if hit.scattered == Some(true) {
                if partial.len() < HITS_MAX {
                  partial.push(hit);
                }
              } else {
                hits.push(hit);
                if hits.len() == HITS_MAX {
                  break;
                }
              }
            }
          }
          hits.extend(partial.into_iter().take(HITS_MAX - hits.len()));
          return hits;
        }

        // Unfiltered queries (`source == None`): each term can be satisfied by either the body or `(title, agent)`.
        let all_body_empty = term_cands.iter().all(|c| matches!(c, TermBodyCand::Empty));
        if all_body_empty {
          for s in sessions {
            let name = names.get(&s.agent).unwrap_or(&s.agent);
            if let Some(mut hit) = query.title_only_hit(&s, name, &mut scratch) {
              if include_summary {
                hit.summary = Some(s);
              }
              hits.push(hit);
              if hits.len() == HITS_MAX {
                break;
              }
            }
          }
          return hits;
        }

        for s in sessions {
          let doc_id = idx.doc_id(&s.id);
          let name = names.get(&s.agent).unwrap_or(&s.agent);

          // Fast reject on the rarest term first.
          let rarest_in_body = term_cands[rarest_idx].may_contain(doc_id);
          if !rarest_in_body
            && !query.terms[rarest_idx].matcher.is_match_short(&s.title, &mut scratch)
            && !query.terms[rarest_idx].matcher.is_match_short(name, &mut scratch)
          {
            continue;
          }

          let mut any_in_body = rarest_in_body;
          let mut possible = true;
          for (i, (plan, cand)) in query.terms.iter().zip(&term_cands).enumerate() {
            if i == rarest_idx {
              continue;
            }
            if cand.may_contain(doc_id) {
              any_in_body = true;
            } else if !plan.matcher.is_match_short(&s.title, &mut scratch) && !plan.matcher.is_match_short(name, &mut scratch) {
              possible = false;
              break;
            }
          }
          if !possible {
            continue;
          }

          let found = if !any_in_body {
            // Proved no term occurs in the body: avoid scanning the body completely.
            query.title_only_hit(&s, name, &mut scratch)
          } else {
            let entry = doc_id.and_then(|id| idx.entry_at(id)).map(|(_, e)| e);
            query.hit(&s, name, entry, &mut scratch)
          };
          if let Some(mut hit) = found {
            if include_summary {
              hit.summary = Some(s);
            }
            if hit.scattered == Some(true) {
              if partial.len() < HITS_MAX {
                partial.push(hit);
              }
            } else {
              hits.push(hit);
              if hits.len() == HITS_MAX {
                break;
              }
            }
          }
        }
        hits.extend(partial.into_iter().take(HITS_MAX - hits.len()));
        hits
      })
      .await;
    Some(hits)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::session_search::{entry_of, hit_of, terms_of};

  fn example() -> (SessionSummary, Entry) {
    let s = serde_json::from_str(r#"{"id":"s","title":"Window","agent":"codex","cwd":"/Users/dev/app"}"#).unwrap();
    let e = entry_of(
      (None, 0),
      br#"{"turns":[
      {"role":"user","text":"Look for Foobar"},
      {"role":"agent","blocks":[
        {"type":"steer","text":"try Foo instead"},
        {"type":"text","markdown":"Found Foo on line 12"},
        {"type":"tool_call","target":"rg Foo\nscriptBody","mcpServer":"helper","locations":[{"path":"lib/window.ts"}],
          "toolInput":"secretInput","output":"secretOutput"}
      ]}
    ]}"#,
    );
    (s, e)
  }

  #[test]
  fn fields_and_legacy_conversations_stay_separate() {
    let (session, entry) = example();
    let find = |text: &str, source| {
      let mut scratch = Vec::new();
      Query::new(text, SessionFindOptions { source, ..Default::default() }).unwrap().hit(&session, "Codex", Some(&entry), &mut scratch)
    };
    assert!(find("Found", Some(SearchSource::User)).is_none());
    assert!(find("instead", Some(SearchSource::User)).is_some());
    assert!(find("instead", Some(SearchSource::Reply)).is_none());
    assert!(find("helper window.ts", Some(SearchSource::Tool)).is_some());
    assert!(find("Window", Some(SearchSource::Reply)).is_none());
    assert!(find("secretInput", None).is_none());
    assert!(find("secretOutput", None).is_none());
    assert!(find("scriptBody", None).is_none());
    assert!(hit_of("s", &entry, &terms_of("helper")).is_none());
    assert_eq!(find("look line", None).unwrap().scattered, Some(true));
    assert_eq!(find("Foo line", None).unwrap().snippet, "Found Foo on line 12");
  }

  #[test]
  fn palette_locates_the_message_that_produced_the_snippet() {
    let (session, _) = example();
    let e = entry_of((None, 0), r#"{"turns":[
      {"role":"user","text":"rare"}, {"role":"agent","blocks":[]},
      {"role":"user","text":"check"}, {"role":"agent","blocks":[
        {"type":"text","markdown":"**深渊结晶** / Rare relic"},
        {"type":"tool_call","target":"rg drop_rate"}]}]}"#.as_bytes());
    let find = |text: &str| {
      let hit = Query::new(text, SessionFindOptions::default()).unwrap().hit(&session, "Codex", Some(&e), &mut Vec::new()).unwrap();
      serde_json::to_value(hit).unwrap()
    };
    assert_eq!(find("rare 深渊结晶")["location"], serde_json::json!({"turn":2,"source":"reply","text":"深渊结晶"}));
    assert_eq!(find("check rare")["location"]["turn"], 1);
    assert_eq!(find("drop_rate")["location"], serde_json::json!({"turn":2,"source":"tool","text":"drop_rate"}));
    assert!(find("window").get("location").is_none());
  }

  #[tokio::test]
  async fn literal_chat_find_counts_repeated_matches_and_persists_tool_rounds() {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptStore::new(root.path().into(), Arc::new(|_| {}), None);
    let (session, _) = example();
    let raw = r#"{"turns":[
      {"role":"user","text":"a.b a.b"},{"role":"agent","blocks":[{"type":"text","markdown":"axb"}]},
      {"role":"user","text":"check"},{"role":"agent","blocks":[{"type":"tool_call","target":"rg A.B"}]}
    ]}"#;
    std::fs::write(root.path().join("s.json"), raw).unwrap();
    for _ in 0..2 {
      let search = SessionSearch::default();
      let opts = SessionFindOptions { session: Some(session.id.clone()), in_chat: true, ..Default::default() };
      let hits = search.find(store.clone(), "a.b", opts, vec![session.clone()], HashMap::new(), false).await.unwrap();
      assert_eq!(hits[0].occurrences, [(1, SearchSource::User, 2), (2, SearchSource::Tool, 1)]);
      search.flush_disk_index().await;
    }
  }

  #[test]
  fn palette_patterns_and_scope() {
    let (session, entry) = example();
    let opts = SessionFindOptions { match_case: true, whole_word: true, ..Default::default() };
    let find = |text, opts| {
      let mut scratch = Vec::new();
      Query::new(text, opts).unwrap().hit(&session, "Codex", Some(&entry), &mut scratch)
    };
    assert_eq!(find("Foo", opts.clone()).unwrap().snippet, "try Foo instead");
    assert!(find("foo", opts.clone()).is_none());
    assert!(find("\"Foo on\"", opts.clone()).is_some());
    assert!(find("\"Foo line\"", opts.clone()).is_none());
    let pattern = SessionFindOptions { regex: true, ..opts };
    assert!(Query::new("[", pattern.clone()).is_none());
    assert_eq!(find(r"line \d+", pattern).unwrap().matched.as_deref(), Some("line 12"));
    let mut filters = SessionFindOptions { folders: Some(vec![session.cwd.clone()]), ..Default::default() };
    assert!(Query::new("Foo", filters.clone()).unwrap().includes(&session));
    filters.session = Some("other".into());
    assert!(!Query::new("Foo", filters).unwrap().includes(&session));
  }
}
