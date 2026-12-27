//! Evidence for usage labels only; picker ids and saved transcripts keep their original spelling.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use acpira_shared::model_catalog::model_key;
use acpira_shared::time::ms_of_iso;
use serde::Deserialize;

use crate::acp::vendors::claude_retry::session_log;

/// A trailing tag can name a provider or a model variant. Strip it only when both the provider
/// (full id or first component) and the complete model id agree. model_key would drop dates and -latest.
pub(super) fn without_source_tag<'a>(id: &str, name: &'a str) -> Option<&'a str> {
  let (base, tag) = name.strip_suffix(')')?.rsplit_once(" (")?;
  let (provider, model) = id.split_once('/')?;
  if tag.is_empty() || base.is_empty() || model.contains('/') {
    return None;
  }
  let matches_source = provider.eq_ignore_ascii_case(tag)
    || provider.split_once(['-', '_']).is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case(tag));
  (matches_source && model.eq_ignore_ascii_case(&base.replace(' ', "-"))).then_some(base)
}

/// These Claude Code selectors can change their target. A versioned report is already authoritative.
pub(super) fn claude_alias(id: &str) -> bool {
  matches!(id.trim_end_matches("[1m]").to_ascii_lowercase().as_str(), "opus" | "sonnet" | "haiku" | "fable")
}

/// A bare report can stand for the concrete pick on this turn, including a routed provider's model.
/// Another Claude family or an automatic selector is not evidence of the alias target.
pub(super) fn concrete_pick(alias: &str, pick: &str) -> bool {
  let key = model_key(pick);
  let family = key.strip_prefix("claude-").unwrap_or(&key).split('-').next().unwrap_or_default();
  if claude_alias(family) {
    return family.eq_ignore_ascii_case(alias.trim_end_matches("[1m]")) && key.bytes().any(|b| b.is_ascii_digit()) && !claude_alias(pick);
  }
  pick.contains('/') && !key.is_empty() && !matches!(key.as_str(), "auto" | "default")
}

fn gemini_codename(token: &str) -> Option<&'static str> {
  match token {
    "neon" => Some("Neon"),
    "carbon" => Some("Carbon"),
    "hydrogen" => Some("Hydrogen"),
    "argon" => Some("Argon"),
    _ => None,
  }
}

/// Parses a known Gemini codename label or wire id (`Gemini 4 Neon`, `Gemini Neon`, `asgard/gemini-4-carbon`,
/// `gemini-4-argon-medium`, `gemini-5-neon`) without stripping dates, `-latest`, custom tags or Fusion names.
fn parse_gemini_codename(raw: &str) -> Option<(Option<String>, &'static str)> {
  if raw.contains('(') || raw.contains(')') {
    return None;
  }
  let leaf = raw.rsplit('/').next().unwrap_or(raw).trim();
  if leaf.is_empty() || leaf.contains(':') {
    return None;
  }
  let lower = leaf.to_ascii_lowercase();
  let has_space = lower.chars().any(char::is_whitespace);
  let parts: Vec<&str> = if has_space {
    lower.split_whitespace().collect()
  } else {
    lower.split(['-', '_']).filter(|s| !s.is_empty()).collect()
  };
  match parts.as_slice() {
    ["gemini", code] => Some((None, gemini_codename(code)?)),
    ["gemini", generation, code] if !generation.is_empty() && generation.bytes().all(|b| b.is_ascii_digit()) => {
      Some((Some((*generation).to_owned()), gemini_codename(code)?))
    }
    ["gemini", generation, code, effort]
      if !has_space
        && !generation.is_empty()
        && generation.bytes().all(|b| b.is_ascii_digit())
        && matches!(*effort, "minimal" | "low" | "medium" | "high" | "xhigh" | "max") =>
    {
      Some((Some((*generation).to_owned()), gemini_codename(code)?))
    }
    _ => None,
  }
}

/// Antigravity dropped the `4` from these Gemini 4 display names (`Gemini 4 Neon` -> `Gemini Neon`, …). Unify
/// confirmed 4th-gen codenames to the generation-free spelling while preserving explicit non-4 generations on the
/// wire id so e.g. `(gemini-5-neon, "Gemini Neon")` stays separate as `Gemini 5 Neon`.
pub(super) fn gemini_name(id: &str, name: &str) -> Option<String> {
  let (name_gen, name_code) = parse_gemini_codename(name)?;
  let (id_gen, id_code) = parse_gemini_codename(id)?;
  if id_code != name_code {
    return None;
  }
  match (id_gen.as_deref(), name_gen.as_deref()) {
    (Some(generation), None) if generation != "4" => Some(format!("Gemini {generation} {name_code}")),
    (Some("4"), Some("4")) | (Some("4"), None) | (None, Some("4")) => Some(format!("Gemini {name_code}")),
    _ => None,
  }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogLine<'a> {
  #[serde(rename = "type")]
  kind: &'a str,
  timestamp: &'a str,
  #[serde(default)]
  is_sidechain: bool,
  #[serde(borrow)]
  message: Message<'a>,
}

#[derive(Deserialize)]
struct Message<'a> { model: &'a str }

/// Only root assistant timestamps and model ids survive the scan, never messages or token counts.
#[derive(Default)]
pub(super) struct ClaudeLog(Vec<(i64, String)>);

impl ClaudeLog {
  pub(super) fn load(config: &Path, cwd: &str, session: &str) -> Option<Self> {
    let mut reader = BufReader::new(File::open(session_log(config, cwd, session)?).ok()?);
    let mut buf = Vec::new();
    let mut models = Vec::new();
    // An oversized tool result should not allocate its entire line just to skip it.
    const LINE_LIMIT: u64 = 8 * 1024 * 1024;
    loop {
      buf.clear();
      let n = reader.by_ref().take(LINE_LIMIT).read_until(b'\n', &mut buf).ok()?;
      if n == 0 { break; }
      if n as u64 == LINE_LIMIT && !buf.ends_with(b"\n") { reader.skip_until(b'\n').ok()?; continue; }
      let Ok(line) = serde_json::from_slice::<LogLine>(&buf) else { continue };
      let model = line.message.model;
      if line.kind == "assistant" && !line.is_sidechain && !model.is_empty() && !model.starts_with('<')
        && let Some(at) = ms_of_iso(line.timestamp)
      { models.push((at, model.to_owned())); }
    }
    models.sort_unstable_by_key(|(at, _)| *at);
    Some(Self(models))
  }

  /// No guess across a missing clock, a switch within the turn, or a neighbouring turn.
  pub(super) fn during(&self, start: i64, end: i64) -> Option<&str> {
    let from = self.0.partition_point(|(at, _)| *at < start);
    let to = self.0.partition_point(|(at, _)| *at <= end);
    let span = self.0.get(from..to)?;
    let (_, first) = span.first()?;
    span.iter().all(|(_, id)| id == first).then_some(first.as_str()).filter(|id| !claude_alias(id))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn gemini_4_codenames_drop_generation_while_preserving_other_generations_and_custom_labels() {
    assert_eq!(gemini_name("gemini-4-neon", "Gemini 4 Neon").as_deref(), Some("Gemini Neon"));
    assert_eq!(gemini_name("gemini-4-neon", "Gemini Neon").as_deref(), Some("Gemini Neon"));
    assert_eq!(gemini_name("gemini-4-neon-xhigh", "gemini-4-neon-xhigh").as_deref(), Some("Gemini Neon"));
    assert_eq!(gemini_name("asgard/gemini-4-carbon", "Gemini 4 Carbon").as_deref(), Some("Gemini Carbon"));
    assert_eq!(gemini_name("asgard/gemini-4-carbon", "gemini-4-carbon").as_deref(), Some("Gemini Carbon"));
    assert_eq!(gemini_name("gemini-4-hydrogen", "Gemini 4 Hydrogen").as_deref(), Some("Gemini Hydrogen"));
    assert_eq!(gemini_name("asgard/gemini-4-hydrogen", "gemini-4-hydrogen").as_deref(), Some("Gemini Hydrogen"));
    assert_eq!(gemini_name("asgard/gemini-4-argon", "Gemini 4 Argon").as_deref(), Some("Gemini Argon"));
    assert_eq!(gemini_name("gemini-4-argon-medium", "gemini-4-argon-medium").as_deref(), Some("Gemini Argon"));
    assert_eq!(gemini_name("Gemini 4 Neon", "Gemini 4 Neon").as_deref(), Some("Gemini Neon"));
    assert_eq!(gemini_name("Gemini 4 Hydrogen", "Gemini 4 Hydrogen").as_deref(), Some("Gemini Hydrogen"));

    // Explicit non-4 wire generation reporting a short label keeps its generation so it never merges into gen 4.
    assert_eq!(gemini_name("gemini-5-neon", "Gemini Neon").as_deref(), Some("Gemini 5 Neon"));
    assert_eq!(gemini_name("gemini-5-neon-high", "Gemini Neon").as_deref(), Some("Gemini 5 Neon"));
    assert_eq!(gemini_name("gemini-5-neon", "gemini-5-neon"), None);
    assert_eq!(gemini_name("gemini-5-neon", "Gemini 5 Neon"), None);

    // Unconfirmed codenames, unrelated ids, dated/rolling ids, tags and Fusion names stay untouched.
    assert_eq!(gemini_name("lab/demo", "Gemini 4 Pro"), None);
    assert_eq!(gemini_name("lab/demo", "Gemini 4 Neon"), None);
    assert_eq!(gemini_name("gemini-4-pro", "Gemini 4 Pro"), None);
    assert_eq!(gemini_name("bps-local/gemini-4-neon", "Gemini 4 Neon (BPS)"), None);
    assert_eq!(gemini_name("gemini-4-neon-20261201", "Gemini 4 Neon"), None);
    assert_eq!(gemini_name("gemini-4-neon-latest", "Gemini 4 Neon"), None);
    assert_eq!(gemini_name("ollama/gemini-4-neon:latest", "Gemini 4 Neon"), None);
    assert_eq!(gemini_name("asgard/gemini-3.8-flash", "Gemini 3.8 Flash"), None);
    assert_eq!(gemini_name("fusion-gemini-4-neon", "Fusion (asgard/gemini-4-neon + SWE-2)"), None);
  }
}
