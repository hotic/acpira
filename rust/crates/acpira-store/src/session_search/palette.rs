//! Session palette queries share the history refresh, with a separate matcher for the opt-in filters.
use super::{Entry, HITS_MAX, LiteTool, QUERY_MAX, SessionSearch, collapse, snippet};
use crate::transcript_store::TranscriptStore;
use acpira_shared::protocol::{SearchSource, SessionFindOptions, SessionHit};
use acpira_shared::transcript::SessionSummary;
use regex::{Regex, RegexBuilder};
use std::collections::{HashMap, HashSet};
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

struct Query {
  options: SessionFindOptions,
  terms: Vec<Regex>,
}

impl Query {
  fn new(text: &str, options: SessionFindOptions) -> Option<Self> {
    let text = text.trim();
    if text.chars().count() > QUERY_MAX {
      return None;
    }
    let mut terms = Vec::new();
    let mut compile = |pattern: String| {
      let pattern = if options.whole_word { format!(r"\b(?:{pattern})\b") } else { pattern };
      // Untrusted expressions run only in the engine's bounded, non-backtracking regex implementation.
      terms.push(RegexBuilder::new(&pattern).case_insensitive(!options.match_case).size_limit(2 << 20).build().ok()?);
      Some(())
    };
    if options.regex && !text.is_empty() {
      compile(text.to_owned())?;
    } else {
      for (n, part) in text.split('"').enumerate() {
        if n % 2 == 0 {
          for term in part.split_whitespace() {
            compile(regex::escape(term))?;
          }
        } else if !part.trim().is_empty() {
          compile(regex::escape(&collapse(part)))?;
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

  fn hit(&self, session: &SessionSummary, agent: &str, entry: Option<&Entry>) -> Option<SessionHit> {
    let source = self.options.source;
    let mut messages = entry.into_iter().flat_map(|e| {
      let body = e.messages.iter().zip(&e.sources).filter(move |(_, kind)| source.is_none_or(|s| s == **kind)).map(|(s, _)| s);
      let tools = e.tools.iter().filter(move |_| source.is_none_or(|s| s == SearchSource::Tool));
      body.chain(tools)
    });
    let mut hit = SessionHit { id: session.id.clone(), snippet: String::new(), matched: None, scattered: None, summary: None };
    if self.terms.is_empty() {
      return (source.is_some() && messages.next().is_some()).then_some(hit);
    }
    let mut seen = vec![false; self.terms.len()];
    let mut title = false;
    if source.is_none() {
      for (re, found) in self.terms.iter().zip(&mut seen) {
        if let Some(m) = re.find(&session.title) {
          if self.options.regex {
            hit.matched = Some(m.as_str().to_owned());
          }
          *found = true;
        } else {
          *found = re.is_match(agent);
        }
      }
      title = seen.iter().all(|&v| v);
    }
    // Prefer a complete match in one message. Retain the first partial hit only as a fallback.
    let mut partial = None;
    for message in messages {
      let mut first = None;
      let mut complete = true;
      for (re, found) in self.terms.iter().zip(&mut seen) {
        if let Some(m) = re.find(message) {
          *found = true;
          if first.is_none_or(|prev: regex::Match<'_>| m.start() < prev.start()) {
            first = Some(m);
          }
        } else {
          complete = false;
        }
      }
      if let Some(m) = first {
        if complete {
          let term = m.as_str().chars().take(QUERY_MAX).collect::<String>();
          hit.snippet = snippet(message, message, m.start(), &term);
          if self.options.regex {
            hit.matched = Some(term);
          }
          return Some(hit);
        }
        partial.get_or_insert((message, m));
      }
    }
    if title {
      return Some(hit);
    }
    if !seen.iter().all(|&v| v) {
      return None;
    }
    let (message, m) = partial?;
    hit.snippet = snippet(message, message, m.start(), m.as_str());
    hit.scattered = Some(true);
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
    let query = Query::new(text, options)?;
    sessions.retain(|s| query.includes(s));
    if sessions.is_empty() {
      return Some(Vec::new());
    }
    let ids: HashSet<_> = sessions.iter().map(|s| s.id.clone()).collect();
    let hits = self
      .with_refreshed(store, Some(ids), move |cache, _| {
        let mut hits = Vec::new();
        let mut partial = Vec::new();
        for s in sessions {
          let name = names.get(&s.agent).unwrap_or(&s.agent);
          if let Some(mut hit) = query.hit(&s, name, cache.get(&s.id)) {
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
      Query::new(text, SessionFindOptions { source, ..Default::default() }).unwrap().hit(&session, "Codex", Some(&entry))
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
  fn palette_patterns_and_scope() {
    let (session, entry) = example();
    let opts = SessionFindOptions { match_case: true, whole_word: true, ..Default::default() };
    let find = |text, opts| Query::new(text, opts).unwrap().hit(&session, "Codex", Some(&entry));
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
