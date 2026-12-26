//! Session links, mirroring packages/shared/sessionLinks.ts: `acpira://session/<id>` is the canonical form tool results write; the
//! VS Code page copies a clickable `vscode://hotic.acpira/session/<id>` instead. Optional query parameters locate a turn
//! (`?turn=5`, `?turn=5-7`) and an excerpt inside it (`?turn=5&text=…&end=…`). Both sides run test/fixtures/session-links.json

use serde::{Deserialize, Serialize};

pub const SESSION_LINK_PREFIX: &str = "acpira://session/";

const RESERVED: [&str; 4] = ["index", "prefs", "categories", "trash"];
/// Upper bound on a parsed excerpt anchor (`text` / `end`) in Unicode scalar values
pub const MAX_EXCERPT_CHARS: usize = 200;

/// Optional position inside a session link (`?turn=5`, `?turn=5-7`, `?turn=5&text=…&end=…`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLocator {
  /// 1-based turn number as `TurnCounter` / `read_session` counts it
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub turn: Option<u32>,
  /// Inclusive 1-based end turn when a range is named; always strictly greater than `turn`
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub to: Option<u32>,
  /// Whitespace-collapsed excerpt text (or its leading anchor when `end` is also present)
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
  /// Trailing anchor when a long excerpt was shortened to start + end
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub end: Option<String>,
}

impl SessionLocator {
  /// Whether no turn or excerpt is named
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.turn.is_none() && self.text.is_none()
  }

  /// Normalized copy: drops invalid values (`turn == 0`, `to <= turn`, empty text, `end` without `text`)
  #[must_use]
  pub fn normalized(&self) -> Self {
    let (turn, to) = match (self.turn.filter(|&n| n >= 1), self.to.filter(|&n| n >= 1)) {
      (Some(a), Some(b)) => {
        let (lo, hi) = (a.min(b), a.max(b));
        (Some(lo), (hi > lo).then_some(hi))
      }
      (Some(a), None) => (Some(a), None),
      (None, _) => (None, None),
    };
    let text = self.text.as_deref().and_then(clean_excerpt);
    let end = if text.is_some() { self.end.as_deref().and_then(clean_excerpt) } else { None };
    Self { turn, to, text, end }
  }

  /// Inclusive 1-based `(from, to)` turn range when a turn is named
  #[must_use]
  pub fn turn_range(&self) -> Option<(u32, u32)> {
    let norm = self.normalized();
    let from = norm.turn?;
    Some((from, norm.to.unwrap_or(from)))
  }

  /// Canonical query string without leading `?`, or empty when no locator fields survive normalization
  #[must_use]
  pub fn query_string(&self) -> String {
    let norm = self.normalized();
    let mut parts = Vec::with_capacity(3);
    if let Some(turn) = norm.turn {
      match norm.to {
        Some(to) => parts.push(format!("turn={turn}-{to}")),
        None => parts.push(format!("turn={turn}")),
      }
    }
    if let Some(text) = norm.text {
      parts.push(format!("t64={}", encode_b64url(&text)));
      if let Some(end) = norm.end {
        parts.push(format!("e64={}", encode_b64url(&end)));
      }
    }
    parts.join("&")
  }
}

/// A parsed session link: its session id and optional turn / excerpt locator
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLink {
  pub id: String,
  pub locator: SessionLocator,
}

/// A session id names files under the store root: ASCII letters, digits, `_` and `-` only
#[must_use]
pub fn is_session_id(id: &str) -> bool {
  !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !RESERVED.contains(&id)
}

/// The canonical link for a session
#[must_use]
pub fn session_link(id: &str) -> String {
  format!("{SESSION_LINK_PREFIX}{id}")
}

/// The canonical link for a session with an optional turn / excerpt locator
#[must_use]
pub fn session_link_at(id: &str, locator: &SessionLocator) -> String {
  let q = locator.query_string();
  if q.is_empty() { session_link(id) } else { format!("{SESSION_LINK_PREFIX}{id}?{q}") }
}

// Surrounding `<…>` or backticks are what models and chat clients wrap links in
fn unwrap(input: &str) -> &str {
  let s = input.trim();
  let inner = s.strip_prefix('<').and_then(|x| x.strip_suffix('>')).or_else(|| s.strip_prefix('`').and_then(|x| x.strip_suffix('`')));
  inner.map_or(s, str::trim)
}

fn clean_excerpt(raw: &str) -> Option<String> {
  let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
  if collapsed.is_empty() {
    return None;
  }
  let capped: String = collapsed.chars().take(MAX_EXCERPT_CHARS).collect();
  let trimmed = capped.trim();
  (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

const B64URL_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Unpadded RFC 4648 Base64URL encoding: strictly `[A-Za-z0-9-_]`, so excerpts survive VS Code's URI query pre-decoding
/// and Markdown links without colliding with `&`, `+`, `#`, `%`, `(` or `)`.
fn encode_b64url(s: &str) -> String {
  let bytes = s.as_bytes();
  let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
  for chunk in bytes.chunks(3) {
    let b0 = chunk[0];
    let b1 = *chunk.get(1).unwrap_or(&0);
    let b2 = *chunk.get(2).unwrap_or(&0);
    out.push(B64URL_ALPHABET[(b0 >> 2) as usize] as char);
    out.push(B64URL_ALPHABET[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
    if chunk.len() > 1 {
      out.push(B64URL_ALPHABET[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
    }
    if chunk.len() > 2 {
      out.push(B64URL_ALPHABET[(b2 & 0x3f) as usize] as char);
    }
  }
  out
}

fn b64url_val(b: u8) -> Option<u8> {
  match b {
    b'A'..=b'Z' => Some(b - b'A'),
    b'a'..=b'z' => Some(b - b'a' + 26),
    b'0'..=b'9' => Some(b - b'0' + 52),
    b'-' => Some(62),
    b'_' => Some(63),
    _ => None,
  }
}

fn decode_b64url(raw: &str) -> Option<String> {
  let bytes = raw.as_bytes();
  if bytes.is_empty() || bytes.len() % 4 == 1 {
    return None;
  }
  let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
  let mut i = 0;
  while i < bytes.len() {
    let rem = bytes.len() - i;
    let a = b64url_val(bytes[i])?;
    let b = b64url_val(bytes[i + 1])?;
    if rem == 2 {
      if (b & 0x0f) != 0 {
        return None;
      }
      out.push((a << 2) | (b >> 4));
      break;
    }
    let c = b64url_val(bytes[i + 2])?;
    if rem == 3 {
      if (c & 0x03) != 0 {
        return None;
      }
      out.push((a << 2) | (b >> 4));
      out.push((b << 4) | (c >> 2));
      break;
    }
    let d = b64url_val(bytes[i + 3])?;
    out.push((a << 2) | (b >> 4));
    out.push((b << 4) | (c >> 2));
    out.push((c << 6) | d);
    i += 4;
  }
  String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
  match b {
    b'0'..=b'9' => Some(b - b'0'),
    b'a'..=b'f' => Some(b - b'a' + 10),
    b'A'..=b'F' => Some(b - b'A' + 10),
    _ => None,
  }
}

fn decode_query_value(raw: &str) -> Option<String> {
  let bytes = raw.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      }
      b'%' => {
        let hi = hex_val(*bytes.get(i + 1)?)?;
        let lo = hex_val(*bytes.get(i + 2)?)?;
        out.push((hi << 4) | lo);
        i += 3;
      }
      b => {
        out.push(b);
        i += 1;
      }
    }
  }
  String::from_utf8(out).ok()
}

fn parse_turn_param(raw: &str) -> Option<(u32, Option<u32>)> {
  let (a, b) = match raw.split_once('-') {
    Some((a, b)) => (a, Some(b)),
    None => (raw, None),
  };
  let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
  if !digits(a) {
    return None;
  }
  let start = a.parse::<u32>().ok().filter(|&n| n >= 1)?;
  let Some(b) = b else {
    return Some((start, None));
  };
  if !digits(b) {
    return None;
  }
  let end = b.parse::<u32>().ok().filter(|&n| n >= 1)?;
  let (lo, hi) = (start.min(end), start.max(end));
  Some((lo, (hi > lo).then_some(hi)))
}

fn parse_query(query: &str) -> SessionLocator {
  let mut turn_raw: Option<&str> = None;
  let mut t64_raw: Option<&str> = None;
  let mut text_raw: Option<&str> = None;
  let mut e64_raw: Option<&str> = None;
  let mut end_raw: Option<&str> = None;
  for part in query.split('&') {
    if part.is_empty() {
      continue;
    }
    let (k, v) = part.split_once('=').unwrap_or((part, ""));
    match k {
      "turn" if turn_raw.is_none() => turn_raw = Some(v),
      "t64" if t64_raw.is_none() => t64_raw = Some(v),
      "text" if text_raw.is_none() => text_raw = Some(v),
      "e64" if e64_raw.is_none() => e64_raw = Some(v),
      "end" if end_raw.is_none() => end_raw = Some(v),
      _ => {}
    }
  }
  let (turn, to) = turn_raw.and_then(parse_turn_param).map_or((None, None), |(a, b)| (Some(a), b));
  let text = t64_raw
    .and_then(decode_b64url)
    .and_then(|v| clean_excerpt(&v))
    .or_else(|| text_raw.and_then(decode_query_value).and_then(|v| clean_excerpt(&v)));
  let end = if text.is_some() {
    e64_raw
      .and_then(decode_b64url)
      .and_then(|v| clean_excerpt(&v))
      .or_else(|| end_raw.and_then(decode_query_value).and_then(|v| clean_excerpt(&v)))
  } else {
    None
  };
  SessionLocator { turn, to, text, end }
}

/// Parse a session link into its session id and any optional turn / excerpt locator.
/// Accepts `acpira://session/<id>` or any `scheme://…/session/<id>` with "acpira" before the path's end; bare ids return `None`.
#[must_use]
pub fn parse_session_link(href: &str) -> Option<SessionLink> {
  let unwrapped = unwrap(href);
  let (before_hash, _) = unwrapped.split_once('#').unwrap_or((unwrapped, ""));
  let (base, query) = match before_hash.split_once('?') {
    Some((b, q)) => (b, Some(q)),
    None => (before_hash, None),
  };
  let s = base.strip_suffix('/').unwrap_or(base);
  let (scheme, rest) = s.split_once("://")?;
  let mut chars = scheme.chars();
  if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
    return None;
  }
  let scheme = scheme.to_ascii_lowercase();
  let (authority, path) = rest.find('/').and_then(|i| rest.split_at_checked(i)).unwrap_or((rest, ""));
  let id = if scheme == "acpira" && authority.eq_ignore_ascii_case("session") {
    let id = path.get(1..).unwrap_or("");
    is_session_id(id).then(|| id.to_string())?
  } else {
    // `/session/` must sit in the path, and "acpira" anywhere before it (scheme, authority or an earlier path segment)
    let at = path.rfind("/session/")?;
    let id = path.get(at + "/session/".len()..)?;
    let before = format!("{scheme}://{authority}{}", path.get(..at)?).to_lowercase();
    (is_session_id(id) && before.contains("acpira")).then(|| id.to_string())?
  };
  let locator = query.map(parse_query).unwrap_or_default();
  Some(SessionLink { id, locator })
}

/// The session a link points at: `acpira://session/<id>`, or any `scheme://…/session/<id>` with "acpira" before the path's
/// end; query, fragment and one trailing slash are ignored. Bare ids are not links
#[must_use]
pub fn session_id_of_link(href: &str) -> Option<String> {
  parse_session_link(href).map(|l| l.id)
}

/// A session reference as a tool takes it: a link (with optional locator), else a bare id
#[must_use]
pub fn parse_session_ref(input: &str) -> Option<SessionLink> {
  let s = unwrap(input);
  parse_session_link(s).or_else(|| is_session_id(s).then(|| SessionLink { id: s.to_string(), locator: SessionLocator::default() }))
}

/// A session reference as a tool takes it: a link, else a bare id
#[must_use]
pub fn session_ref_id(input: &str) -> Option<String> {
  parse_session_ref(input).map(|l| l.id)
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The cases `test/sessionLinks.test.ts` runs through the TypeScript mirror: both sides must agree on every one
  #[test]
  fn parses_exactly_like_the_typescript_mirror() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../test/fixtures/session-links.json")).unwrap();
    for case in fixture.as_array().unwrap() {
      let input = case["input"].as_str().unwrap();
      let parsed = parse_session_link(input);
      assert_eq!(session_id_of_link(input).as_deref(), case["link"].as_str(), "link {input:?}");
      assert_eq!(session_ref_id(input).as_deref(), case["ref"].as_str(), "ref {input:?}");
      let expected_loc: SessionLocator = case.get("locator").map_or_else(SessionLocator::default, |v| serde_json::from_value(v.clone()).unwrap());
      assert_eq!(parsed.as_ref().map(|p| &p.locator), case["link"].as_str().map(|_| &expected_loc), "locator {input:?}");
    }
  }

  #[test]
  fn round_trips_locators_and_normalizes_markdown_unsafe_characters() {
    let loc = SessionLocator { turn: Some(5), to: Some(7), text: Some("C++ A&B #include 100% fn(a) [b]".into()), end: Some("你好 (x)".into()) };
    let url = session_link_at("abc-1", &loc);
    assert!(!url.contains('%') && !url.contains('(') && !url.contains('+') && !url.contains('#'));
    assert!(url.starts_with("acpira://session/abc-1?turn=5-7&t64="));
    assert!(url.contains("&e64="));
    let back = parse_session_link(&url).unwrap();
    assert_eq!(back, SessionLink { id: "abc-1".into(), locator: loc });

    // Empty and degenerate locators normalize cleanly
    assert_eq!(session_link_at("abc", &SessionLocator::default()), "acpira://session/abc");
    assert_eq!(session_link_at("abc", &SessionLocator { turn: Some(3), to: Some(3), ..Default::default() }), "acpira://session/abc?turn=3");
    assert_eq!(session_link_at("abc", &SessionLocator { turn: Some(0), end: Some("orphan".into()), ..Default::default() }), "acpira://session/abc");
  }
}
