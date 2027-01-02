//! Antigravity background task metadata and `manage_task` outputs read from the native transcript log.
//!
//! `agy acp` emits `manage_task` calls with only `Action` and `<session_id>/task-<step>` (omitting the original task
//! description and the tool's output on the wire). Both live in the session's native transcript log:
//! `<gemini_dir>/antigravity-cli/brain/<session_id>/.system_generated/logs/transcript.jsonl`.
//!
//! Reads advance incrementally by byte offset and pre-filter lines before JSON parsing so long transcripts cost
//! negligible CPU and memory.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

use crate::acp::vendors::antigravity_subagents::{ROOT_LOG_TAIL_BYTES, first_plain_line, read_tail};

/// Maximum bytes read from `transcript.jsonl` across the session's lifetime
const TASK_LOG_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum recent `manage_task` results retained for enrichment
const MAX_TASK_RESULTS: usize = 256;
/// Maximum characters kept in a one-line shell command target
const MAX_COMMAND_TARGET_CHARS: usize = 1000;
/// Tolerance for second-precision `created_at` timestamps in `transcript.jsonl`
const CLOCK_SKEW_MS: i64 = 2_000;

/// Whether the `/compact` sent at `since` has finished: agy writes one `SYSTEM / CHECKPOINT` row once it has compacted,
/// behind the command's own input. The newest input must be that command, so an earlier checkpoint never counts
pub(crate) fn compact_checkpointed(brain: &Path, sid: &str, since: i64) -> bool {
  if !safe_id(sid) {
    return false;
  }
  let path = brain.join(sid).join(".system_generated/logs/transcript.jsonl");
  let Some(log) = read_tail(&path, ROOT_LOG_TAIL_BYTES) else { return false };
  let mut done = false;
  for row in log.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
    match row["type"].as_str() {
      Some("CHECKPOINT") => done |= row["source"] == "SYSTEM" && row["status"] == "DONE",
      Some("USER_INPUT") => {
        let sent = row["created_at"].as_str().and_then(acpira_shared::time::ms_of_iso);
        return done
          && sent.is_some_and(|ms| ms + CLOCK_SKEW_MS >= since)
          && row["content"].as_str().is_some_and(|t| t.starts_with("<USER_REQUEST>\n/compact"));
      }
      _ => {}
    }
  }
  false
}

/// Human-readable label for a background task created in an Antigravity session
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTarget {
  /// Raw command line (collapsed to one line) or the prompt summary of a timer / cron task
  pub text: String,
  /// True for shell commands (monospace), false for schedule timers / crons (prose)
  pub mono: bool,
}

/// The `Action` field of Antigravity's `manage_task` tool
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManageTaskAction {
  Status,
  Kill,
  List,
  SendInput,
}

impl ManageTaskAction {
  pub fn parse(raw: &str) -> Option<Self> {
    match raw {
      "status" => Some(Self::Status),
      "kill" => Some(Self::Kill),
      "list" => Some(Self::List),
      "send_input" => Some(Self::SendInput),
      _ => None,
    }
  }
}

#[derive(Debug, Clone)]
struct TaskResultEntry {
  created_at_ms: Option<i64>,
  action: ManageTaskAction,
  task_id: Option<String>,
  body: String,
  claimed: bool,
}

/// Incremental reader for one Antigravity session's native `transcript.jsonl`, indexing background task descriptions
/// (`task-<step>`) and recent `manage_task` receipts
#[derive(Debug, Default)]
pub struct AntigravityTaskCursor {
  offset: u64,
  last_result_step: Option<u64>,
  tasks: HashMap<String, TaskTarget>,
  results: Vec<TaskResultEntry>,
}

impl AntigravityTaskCursor {
  /// Returns the cached human-readable target for a short task id (`"task-548"`)
  pub fn target(&self, short_id: &str) -> Option<&TaskTarget> {
    self.tasks.get(short_id)
  }

  /// Claims the earliest unclaimed `manage_task` output matching `action` and `short_id` created at or after
  /// `started_at_ms` (within second-precision skew)
  pub fn take_result(&mut self, action: ManageTaskAction, short_id: Option<&str>, started_at_ms: i64) -> Option<String> {
    let entry = self.results.iter_mut().find(|r| {
      !r.claimed
        && r.action == action
        && r.task_id.as_deref() == short_id
        && r.created_at_ms.is_none_or(|ms| ms + CLOCK_SKEW_MS >= started_at_ms)
    })?;
    entry.claimed = true;
    Some(entry.body.clone())
  }

  /// Advances the cursor over newly appended complete lines of `<brain_root>/<session_id>/.system_generated/logs/transcript.jsonl`.
  /// Returns true when any task description or `manage_task` receipt was learned
  pub fn poll(&mut self, brain_root: &Path, session_id: &str) -> bool {
    if !safe_id(session_id) {
      return false;
    }
    let path = brain_root.join(session_id).join(".system_generated").join("logs").join("transcript.jsonl");
    let Ok(meta) = std::fs::metadata(&path) else {
      return false;
    };
    if !meta.is_file() || meta.len() == 0 {
      return false;
    }
    if meta.len() < self.offset {
      self.offset = 0;
      self.last_result_step = None;
    }
    if meta.len() <= self.offset || self.offset >= TASK_LOG_MAX_BYTES {
      return false;
    }
    let Ok(mut file) = File::open(&path) else {
      return false;
    };
    if file.seek(SeekFrom::Start(self.offset)).is_err() {
      return false;
    }
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut changed = false;
    loop {
      line.clear();
      let Ok(n) = reader.read_line(&mut line) else {
        break;
      };
      if n == 0 {
        break;
      }
      // Leave a partial trailing line unread until the writer flushes its newline
      if !line.ends_with('\n') {
        break;
      }
      self.offset = self.offset.saturating_add(n as u64);
      if may_hold_task_data(&line) {
        changed |= self.ingest_line(line.trim());
      }
      if self.offset >= TASK_LOG_MAX_BYTES {
        break;
      }
    }
    changed
  }

  fn ingest_line(&mut self, line: &str) -> bool {
    let Ok(row) = serde_json::from_str::<Value>(line) else {
      return false;
    };
    if row.get("source").and_then(Value::as_str) != Some("MODEL")
      || row.get("type").and_then(Value::as_str) != Some("GENERIC")
    {
      return false;
    }
    let Some(content) = row.get("content").and_then(Value::as_str) else {
      return false;
    };
    if let Some((short_id, target)) = parse_background_receipt(content) {
      let updated = self.tasks.get(&short_id) != Some(&target);
      self.tasks.insert(short_id, target);
      return updated;
    }
    if row.get("status").and_then(Value::as_str) != Some("DONE") {
      return false;
    }
    let step_index = row.get("step_index").and_then(Value::as_u64).unwrap_or(0);
    if self.last_result_step.is_some_and(|prev| step_index != 0 && step_index <= prev) {
      return false;
    }
    let Some((action, task_id, body)) = parse_manage_task_output(content) else {
      return false;
    };
    if step_index != 0 {
      self.last_result_step = Some(step_index);
    }
    let created_at_ms = row.get("created_at").and_then(Value::as_str).and_then(acpira_shared::time::ms_of_iso);
    self.results.push(TaskResultEntry { created_at_ms, action, task_id, body, claimed: false });
    if self.results.len() > MAX_TASK_RESULTS {
      let drop = self.results.len() - MAX_TASK_RESULTS;
      self.results.drain(..drop);
    }
    true
  }
}

/// Short task id from `<conversation_id>/task-<n>` (or the trimmed input when no `/` is present)
pub fn short_task_id(raw: &str) -> Option<&str> {
  let id = raw.trim().rsplit('/').next()?.trim();
  (!id.is_empty()).then_some(id)
}

fn safe_id(id: &str) -> bool {
  !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Cheap substring gate so non-task `transcript.jsonl` entries skip JSON deserialization
fn may_hold_task_data(line: &str) -> bool {
  if !line.contains("GENERIC") {
    return false;
  }
  line.contains("Tool is running as a background task")
    || line.contains("Task: ")
    || line.contains("Task \\\"")
    || line.contains("Input sent to task ")
    || line.contains("background task")
    || line.contains("No active tasks")
}

/// Parses a `GENERIC / RUNNING` background-launch receipt into `(short_task_id, TaskTarget)`.
///
/// Shape emitted by `agy`:
/// ```text
/// Created At: ...
/// Tool is running as a background task with task id: <sid>/task-<n>
/// Task Description: <command or Timer/Cron description>
/// Task logs are available at: file:///...
/// ```
fn parse_background_receipt(content: &str) -> Option<(String, TaskTarget)> {
  const PREFIX: &str = "Tool is running as a background task with task id: ";
  const DESC_HEADER: &str = "\nTask Description: ";
  let (_, after_prefix) = content.split_once(PREFIX)?;
  let (raw_id, rest) = after_prefix.split_once('\n')?;
  let short_id = short_task_id(raw_id)?.to_owned();
  let after_desc = if let Some(stripped) = rest.strip_prefix("Task Description: ") {
    stripped
  } else {
    let (_, tail) = after_prefix.split_once(DESC_HEADER)?;
    tail
  };
  let desc = after_desc
    .rsplit_once("\nTask logs are available at: ")
    .map_or(after_desc, |(d, _)| d)
    .trim();
  if desc.is_empty() {
    return None;
  }
  Some((short_id, classify_task_description(desc)))
}

/// Turns a native `Task Description:` into either a prose timer/cron summary or a single-line monospace command
fn classify_task_description(desc: &str) -> TaskTarget {
  if desc.starts_with("Timer: ") || desc.starts_with("Cron: ") {
    let prose = desc
      .split_once(", Prompt: ")
      .and_then(|(_, prompt)| first_plain_line(prompt))
      .or_else(|| first_plain_line(desc))
      .unwrap_or_else(|| collapse_line(desc));
    return TaskTarget { text: prose, mono: false };
  }
  TaskTarget { text: collapse_line(desc), mono: true }
}

/// Collapses multi-line shell commands to a single line capped for display
fn collapse_line(text: &str) -> String {
  let mut out = String::with_capacity(text.len().min(MAX_COMMAND_TARGET_CHARS));
  let mut prev_space = true;
  let mut count = 0usize;
  for ch in text.chars() {
    let mapped = if ch == '\r' || ch == '\n' || ch == '\t' { ' ' } else { ch };
    if mapped == ' ' {
      if prev_space {
        continue;
      }
      prev_space = true;
    } else {
      prev_space = false;
    }
    if count >= MAX_COMMAND_TARGET_CHARS {
      out.push('…');
      return out;
    }
    out.push(mapped);
    count += 1;
  }
  if out.ends_with(' ') {
    out.pop();
  }
  out
}

/// Strips repeated `Created At:` / `Completed At:` headers and parses a `GENERIC / DONE` `manage_task` output
fn parse_manage_task_output(content: &str) -> Option<(ManageTaskAction, Option<String>, String)> {
  let mut rest = content.trim_start();
  while let Some((first, tail)) = rest.split_once('\n') {
    let line = first.trim();
    if line.starts_with("Created At:") || line.starts_with("Completed At:") {
      rest = tail.trim_start_matches(['\r', '\n']);
    } else {
      break;
    }
  }
  let rest = rest.trim();
  if rest.is_empty() {
    return None;
  }
  if let Some(after_task) = rest.strip_prefix("Task: ") {
    let (raw_id, tail) = after_task.split_once('\n').unwrap_or((after_task, ""));
    let short_id = short_task_id(raw_id)?.to_owned();
    let body = tidy_status_output(tail);
    let body = if body.is_empty() { rest.to_owned() } else { body };
    return Some((ManageTaskAction::Status, Some(short_id), body));
  }
  if let Some(after_quote) = rest.strip_prefix("Task \"")
    && let Some((raw_id, suffix)) = after_quote.split_once('"')
    && (suffix.contains("cancelled") || suffix.contains("canceled"))
  {
    let short_id = short_task_id(raw_id)?.to_owned();
    return Some((ManageTaskAction::Kill, Some(short_id), rest.to_owned()));
  }
  if let Some(after_quote) = rest.strip_prefix("Input sent to task \"")
    && let Some((raw_id, _)) = after_quote.split_once('"')
  {
    let short_id = short_task_id(raw_id)?.to_owned();
    return Some((ManageTaskAction::SendInput, Some(short_id), rest.to_owned()));
  }
  if rest.starts_with("No background tasks")
    || rest == "No active tasks."
    || (rest.starts_with("You have ") && rest.contains("background task"))
  {
    return Some((ManageTaskAction::List, None, rest.to_owned()));
  }
  None
}

/// Removes internal `Log: file:///...` noise and empty `Log output:` headers from `manage_task(status)` receipts so
/// the expandable card surfaces the status line and actual log tail cleanly
fn tidy_status_output(tail: &str) -> String {
  let mut lines = Vec::new();
  for line in tail.lines() {
    let trimmed = line.trim();
    if trimmed.starts_with("Log: file://") {
      continue;
    }
    if trimmed == "Log output:" {
      continue;
    }
    lines.push(line.trim_end_matches('\r'));
  }
  // Drop leading and trailing blank lines introduced by stripped headers
  let start = lines.iter().position(|l| !l.trim().is_empty()).unwrap_or(lines.len());
  let end = lines.iter().rposition(|l| !l.trim().is_empty()).map_or(start, |i| i + 1);
  lines[start..end].join("\n")
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn parses_shell_and_timer_background_receipts_and_manage_task_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let sid = "d6572d7c-de54-488c-8217-d41a3f497ac5";
    let logs = dir.path().join(sid).join(".system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = logs.join("transcript.jsonl");

    let t1 = "2026-12-27T10:30:52Z";
    let t2 = "2026-12-27T10:36:10Z";
    let t3 = "2026-12-27T10:38:00Z";
    let lines = [
      json!({
        "step_index": 548, "source": "MODEL", "type": "GENERIC", "status": "RUNNING", "created_at": t1,
        "content": format!("Created At: 2026-12-27T18:30:52+08:00\nTool is running as a background task with task id: {sid}/task-548\nTask Description: cargo test -p acpira-host-base &&\ncargo clippy -- -D warnings\nTask logs are available at: file:///tmp/task-548.log\nLog output:\n   Compiling acpira-host-base")
      }),
      json!({
        "step_index": 550, "source": "MODEL", "type": "GENERIC", "status": "RUNNING", "created_at": t1,
        "content": format!("Created At: 2026-12-27T18:31:00+08:00\nTool is running as a background task with task id: {sid}/task-550\nTask Description: Timer: 20m, Prompt: Check G4 eval progress\nDetails line\nTask logs are available at: file:///tmp/task-550.log")
      }),
      json!({
        "step_index": 553, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": t2,
        "content": format!("Created At: 2026-12-27T18:36:10+08:00\nCompleted At: 2026-12-27T18:36:11+08:00\nTask: {sid}/task-548\nStatus: RUNNING\nLog: file:///tmp/task-548.log\nLog output:\ntest result: ok. 20 passed\nLast progress: 2m37s ago\n")
      }),
      json!({
        "step_index": 556, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": t3,
        "content": format!("Created At: 2026-12-27T18:38:00+08:00\nCompleted At: 2026-12-27T18:38:00+08:00\nCreated At: 2026-12-27T18:38:00+08:00\nCompleted At: 2026-12-27T18:38:00+08:00\nTask \"{sid}/task-548\" cancelled.")
      }),
      json!({
        "step_index": 557, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": t3,
        "content": "Created At: 2026-12-27T18:38:01+08:00\nCompleted At: 2026-12-27T18:38:01+08:00\nYou have 1 background task(s) currently running:\n| task-550 | Timer |"
      }),
    ];
    let payload = lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n";
    std::fs::write(&path, payload).unwrap();

    let mut cur = AntigravityTaskCursor::default();
    assert!(cur.poll(dir.path(), sid));
    assert!(!cur.poll(dir.path(), sid));

    assert_eq!(
      cur.target("task-548"),
      Some(&TaskTarget { text: "cargo test -p acpira-host-base && cargo clippy -- -D warnings".into(), mono: true })
    );
    assert_eq!(
      cur.target("task-550"),
      Some(&TaskTarget { text: "Check G4 eval progress".into(), mono: false })
    );

    let t2_ms = acpira_shared::time::ms_of_iso(t2).unwrap();
    let t3_ms = acpira_shared::time::ms_of_iso(t3).unwrap();
    // Stale call window after t2 must not claim the earlier status receipt
    assert_eq!(cur.take_result(ManageTaskAction::Status, Some("task-548"), t3_ms), None);
    let status = cur.take_result(ManageTaskAction::Status, Some("task-548"), t2_ms).unwrap();
    assert!(status.contains("Status: RUNNING"));
    assert!(status.contains("test result: ok. 20 passed"));
    assert!(!status.contains("Log: file://"));
    // Once claimed, the same receipt is not handed out a second time
    assert_eq!(cur.take_result(ManageTaskAction::Status, Some("task-548"), t2_ms), None);

    let killed = cur.take_result(ManageTaskAction::Kill, Some("task-548"), t3_ms).unwrap();
    assert!(killed.contains("cancelled."));

    let listed = cur.take_result(ManageTaskAction::List, None, t3_ms).unwrap();
    assert!(listed.contains("You have 1 background task(s)"));
  }

  #[test]
  fn incremental_poll_waits_for_complete_trailing_line() {
    let dir = tempfile::tempdir().unwrap();
    let sid = "10000000-0000-4000-8000-000000000002";
    let logs = dir.path().join(sid).join(".system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = logs.join("transcript.jsonl");

    let entry = json!({
      "step_index": 9, "source": "MODEL", "type": "GENERIC", "status": "DONE", "created_at": "2026-12-27T10:40:00Z",
      "content": format!("Created At: now\nInput sent to task \"{sid}/task-4\".")
    })
    .to_string();
    let (head, tail) = entry.split_at(entry.len() / 2);
    std::fs::write(&path, head).unwrap();

    let mut cur = AntigravityTaskCursor::default();
    assert!(!cur.poll(dir.path(), sid));

    std::fs::write(&path, format!("{head}{tail}\n")).unwrap();
    assert!(cur.poll(dir.path(), sid));
    let ms = acpira_shared::time::ms_of_iso("2026-12-27T10:40:00Z").unwrap();
    assert_eq!(
      cur.take_result(ManageTaskAction::SendInput, Some("task-4"), ms).as_deref(),
      Some(format!("Input sent to task \"{sid}/task-4\".").as_str())
    );
  }
}
