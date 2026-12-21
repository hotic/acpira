//! Evidence for usage labels only; picker ids and saved transcripts keep their original spelling.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use acpira_shared::model_catalog::model_key;
use acpira_shared::time::ms_of_iso;
use serde::Deserialize;

use crate::acp::vendors::claude_retry::session_log;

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

/// Antigravity dropped the generation from these display names; a relay child sometimes keeps only the display name.
pub(super) fn gemini_name(id: &str, name: &str) -> Option<String> {
  if !name.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("gemini")) { return None; }
  let alias = model_key(name);
  let code = match alias.as_str() {
    "gemini-neon" => "Neon",
    "gemini-carbon" => "Carbon",
    "gemini-argon" => "Argon",
    _ => return None,
  };
  let key = model_key(id);
  let generation = if key == alias {
    "4"
  } else {
    let (generation, tail) = key.strip_prefix("gemini-")?.split_once('-')?;
    let (variant, effort) = tail.split_once('-').unwrap_or((tail, ""));
    if generation.is_empty() || !generation.bytes().all(|b| b.is_ascii_digit()) || Some(variant) != alias.strip_prefix("gemini-")
      || !matches!(effort, "" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max")
    { return None; }
    generation
  };
  Some(format!("Gemini {generation} {code}"))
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
