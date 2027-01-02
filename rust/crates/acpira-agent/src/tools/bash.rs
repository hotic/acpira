//! `bash`: one shell command in the session folder. The command runs in a process group of its own; a timeout, a
//! cancelled turn, or a dropped future kills the whole group. Output streams to the tool card as
//! `_meta.terminal_output_delta` while it runs; the model gets stdout and stderr interleaved, fitted to the budget

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use super::{Action, Ctx, Output, budgeted, num_arg, resolve, str_arg};
use crate::budget::Keep;
use crate::llm::ToolSpec;

pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub const MAX_TIMEOUT_MS: u64 = 600_000;
/// After the command exits, how long output still held by its background children is waited for
const DRAIN_GRACE: Duration = Duration::from_millis(200);
const FLUSH_EVERY: Duration = Duration::from_millis(50);
/// Bounded pipe channel between reader tasks and the command loop (64 * 16 KiB = 1 MiB in flight)
const PIPE_CHANNEL_CAP: usize = 64;
/// Maximum live terminal output streamed over ACP progress notifications; covers both the host's 20k UTF-16 display
/// cap (even for 4-byte UTF-8 chars) and `store::REPLAY_OUTPUT_MAX` without flooding IPC on runaway output
const STREAM_CAP_BYTES: usize = 128 * 1024;
/// Head + tail bytes retained in memory for a foreground command before omitting the middle.
/// Leaves room for the omission banner so `budget::spill` writes the captured text verbatim without re-truncating it.
const CAPTURE_HEAD_BYTES: usize = crate::budget::MAX_SPILL_BYTES / 2 - 4096;
const CAPTURE_TAIL_BYTES: usize = crate::budget::MAX_SPILL_BYTES / 2 - 4096;

pub use crate::defs::shell;

pub fn spec() -> ToolSpec {
  let (sh, _) = shell();
  let name = Path::new(&sh).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(sh);
  ToolSpec {
    name: super::BASH.into(),
    description: format!(
      "Run a shell command ({name}) in the session folder and return its output (stdout and stderr together) and exit code. \
       Commands get no input, so one that asks a question fails; for one that must be answered (a prompt, a REPL, an \
       installer that asks), pass interactive: true and type the answers with job and input. Default timeout {}s, at most {}s.",
      DEFAULT_TIMEOUT_MS / 1000,
      MAX_TIMEOUT_MS / 1000
    ),
    parameters: json!({
      "type": "object",
      "properties": {
        "command": { "type": "string", "description": "The command line" },
        "workdir": { "type": "string", "description": "Directory to run in (default: the session folder)" },
        "timeout": { "type": "integer", "description": "Timeout in milliseconds" },
        "background": { "type": "boolean", "description": "Start it in the background and return at once with a job id (dev servers, watchers, long builds); check it with job" },
        "interactive": { "type": "boolean", "description": "Run it in a terminal in the background, to answer what it asks: returns a job id; read and type with job (input)" },
      },
      "required": ["command"],
    }),
  }
}

pub fn prepare(args: &Value, cwd: &Path) -> Result<Action, String> {
  let command = str_arg(args, "command").or_else(|_| str_arg(args, "cmd"))?.trim().to_owned();
  if command.is_empty() {
    return Err("command is empty".into());
  }
  let workdir = args.get("workdir").or_else(|| args.get("cwd")).and_then(Value::as_str).map(|w| resolve(w, cwd)).unwrap_or_else(|| cwd.to_owned());
  if !workdir.is_dir() {
    return Err(format!("workdir {} is not a directory", workdir.display()));
  }
  let timeout_ms = num_arg(args, "timeout").filter(|t| *t > 0).unwrap_or(DEFAULT_TIMEOUT_MS).min(MAX_TIMEOUT_MS);
  let interactive = args.get("interactive").or_else(|| args.get("tty")).and_then(Value::as_bool).unwrap_or(false);
  // A command to talk to runs as a job: the model answers it between calls
  let background = interactive || args.get("background").or_else(|| args.get("run_in_background")).and_then(Value::as_bool).unwrap_or(false);
  Ok(Action::Bash { command, workdir, timeout_ms, background, interactive })
}

/// Kills the command's process group when dropped while armed
struct Group(Option<u32>);

impl Group {
  fn disarm(&mut self) {
    self.0 = None;
  }

  fn kill(&mut self) {
    if let Some(pid) = self.0.take() {
      kill_tree(pid);
    }
  }
}

impl Drop for Group {
  fn drop(&mut self) {
    self.kill();
  }
}

#[cfg(unix)]
pub(crate) fn kill_tree(pid: u32) {
  // SAFETY: kill has no memory preconditions; a negative pid addresses the group the child leads
  unsafe {
    libc::kill(-(pid as i32), libc::SIGKILL);
  }
}

#[cfg(windows)]
pub(crate) fn kill_tree(pid: u32) {
  use std::os::windows::process::CommandExt;
  const CREATE_NO_WINDOW: u32 = 0x0800_0000;
  let _ = std::process::Command::new("taskkill")
    .args(["/PID", &pid.to_string(), "/T", "/F"])
    .creation_flags(CREATE_NO_WINDOW)
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status();
}

/// Decodes a byte stream as UTF-8 without splitting a character across chunks
#[derive(Default)]
pub(crate) struct Utf8Tail(Vec<u8>);

impl Utf8Tail {
  pub(crate) fn push(&mut self, bytes: &[u8]) -> String {
    self.0.extend_from_slice(bytes);
    let valid = match std::str::from_utf8(&self.0) {
      Ok(_) => self.0.len(),
      // An incomplete character at the end waits for the next chunk; anything else is replaced
      Err(e) if e.error_len().is_none() => e.valid_up_to(),
      Err(_) => self.0.len(),
    };
    let out = String::from_utf8_lossy(&self.0[..valid]).into_owned();
    self.0.drain(..valid);
    out
  }

  pub(crate) fn finish(&mut self) -> String {
    let out = String::from_utf8_lossy(&self.0).into_owned();
    self.0.clear();
    out
  }
}

/// Windows PowerShell 5.1 writes piped output in the OEM code page (GBK on a Chinese system), which the UTF-8 decoder
/// below turns into mojibake. Switching the console's output code page first makes PowerShell and the native commands
/// it starts (they share its hidden console) write UTF-8; `$OutputEncoding` covers text piped into native commands
#[cfg(windows)]
pub(crate) const UTF8_PRELUDE: &str = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding; ";

/// The command line under the shell, in a process group of its own, output piped, no stdin, pagers off
/// Variables set in front of a command line, for the shell `command` runs it in: `export K='v'; ` (PowerShell
/// `$env:K='v'; ` on Windows), the value quoted so it is taken as it is
pub fn env_prefix(env: &[(String, String)]) -> String {
  let mut out = String::new();
  for (k, v) in env.iter().filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
    #[cfg(windows)]
    out.push_str(&format!("$env:{k}='{}'; ", v.replace('\'', "''")));
    #[cfg(not(windows))]
    out.push_str(&format!("export {k}='{}'; ", v.replace('\'', "'\\''")));
  }
  out
}

pub(crate) fn command(command: &str, workdir: &Path) -> tokio::process::Command {
  #[cfg(windows)]
  let full = format!("{UTF8_PRELUDE}{command}");
  #[cfg(windows)]
  let command = full.as_str();
  let (sh, flags) = shell();
  let mut cmd = tokio::process::Command::new(&sh);
  cmd.args(&flags).arg(command).current_dir(workdir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
  cmd.env("PAGER", "cat").env("GIT_PAGER", "cat").env("GIT_TERMINAL_PROMPT", "0");
  #[cfg(unix)]
  cmd.process_group(0);
  #[cfg(windows)]
  cmd.creation_flags(0x0800_0000 | 0x0000_0200);
  cmd
}

/// Bounded head + rolling tail capture buffer for a foreground command: exact when total output stays within
/// `head_cap + tail_cap`, and drops the middle once exceeded so runaway commands cannot exhaust RAM or spill gigabytes
struct CaptureBuf {
  head_cap: usize,
  tail_cap: usize,
  head_full: bool,
  head: String,
  tail: String,
  omitted: usize,
}

impl CaptureBuf {
  fn new(head_cap: usize, tail_cap: usize) -> Self {
    Self { head_cap, tail_cap, head_full: false, head: String::new(), tail: String::new(), omitted: 0 }
  }

  fn push(&mut self, text: &str) {
    if text.is_empty() {
      return;
    }
    if !self.head_full {
      if self.head.len() + text.len() <= self.head_cap {
        self.head.push_str(text);
        return;
      }
      let take = crate::budget::cut(text, self.head_cap.saturating_sub(self.head.len()));
      self.head.push_str(take);
      self.head_full = true;
      self.push_tail(text.get(take.len()..).unwrap_or_default());
      return;
    }
    self.push_tail(text);
  }

  fn push_tail(&mut self, rest: &str) {
    if rest.is_empty() {
      return;
    }
    if self.tail_cap == 0 {
      self.omitted += rest.len();
      return;
    }
    if rest.len() >= self.tail_cap {
      self.omitted += self.tail.len();
      self.tail.clear();
      let mut start = rest.len() - self.tail_cap;
      while start < rest.len() && !rest.is_char_boundary(start) {
        start += 1;
      }
      self.omitted += start;
      self.tail.push_str(rest.get(start..).unwrap_or_default());
      return;
    }
    self.tail.push_str(rest);
    // Amortize front drains: trim once 25% over the cap instead of shifting on every small chunk
    let slack = (self.tail_cap / 4).max(1);
    if self.tail.len() > self.tail_cap.saturating_add(slack) {
      self.trim_tail();
    }
  }

  fn trim_tail(&mut self) {
    if self.tail.len() <= self.tail_cap {
      return;
    }
    let mut cut = self.tail.len() - self.tail_cap;
    while cut < self.tail.len() && !self.tail.is_char_boundary(cut) {
      cut += 1;
    }
    self.tail.drain(..cut);
    self.omitted += cut;
  }

  fn into_string(mut self) -> String {
    self.trim_tail();
    if self.omitted == 0 {
      self.head.push_str(&self.tail);
      return self.head;
    }
    format!("{}\n[... {} bytes of command output omitted (capture cap reached) ...]\n{}", self.head, self.omitted, self.tail)
  }

  fn omitted_bytes(&mut self) -> usize {
    self.trim_tail();
    self.omitted
  }
}

fn push_stream_chunk(pending: &mut String, streamed: &mut usize, text: &str, cap: usize) {
  if *streamed >= cap || text.is_empty() {
    return;
  }
  let slice = crate::budget::cut(text, cap - *streamed);
  pending.push_str(slice);
  if slice.len() < text.len() {
    // This chunk hit the cap (or left fewer bytes than the leading UTF-8 char): seal so later chunks never skip across the cut
    *streamed = cap;
  } else {
    *streamed += slice.len();
  }
}

pub async fn run(command_line: &str, workdir: &Path, timeout_ms: u64, ctx: &Ctx) -> Output {
  let mut cmd = command(command_line, workdir);
  ctx.command_env(|k, v| {
    cmd.env(k, v);
  });
  let mut child = match cmd.spawn() {
    Ok(c) => c,
    Err(e) => return Output::error(format!("Cannot start {}: {e}", shell().0)),
  };
  let mut group = Group(child.id());
  let (tx, mut rx) = mpsc::channel::<Vec<u8>>(PIPE_CHANNEL_CAP);
  for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Unpin + Send>), child.stderr.take().map(|p| Box::new(p) as _)]
    .into_iter()
    .flatten()
  {
    let tx = tx.clone();
    tokio::spawn(async move {
      let mut pipe = pipe;
      let mut buf = vec![0u8; 16 * 1024];
      while let Ok(n) = pipe.read(&mut buf).await {
        if n == 0 || tx.send(buf[..n].to_vec()).await.is_err() {
          break;
        }
      }
    });
  }
  drop(tx);

  let mut all = CaptureBuf::new(CAPTURE_HEAD_BYTES, CAPTURE_TAIL_BYTES);
  let mut decode = Utf8Tail::default();
  let mut pending = String::new();
  let mut streamed = 0usize;
  let flush = |pending: &mut String| {
    if !pending.is_empty() {
      (ctx.progress)(json!({ "_meta": { "terminal_output_delta": { "data": std::mem::take(pending) } } }));
    }
  };
  let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
  tokio::pin!(deadline);
  let mut ticker = tokio::time::interval(FLUSH_EVERY);
  let mut status = None;
  let mut timed_out = false;
  let mut pipes_open = true;
  loop {
    tokio::select! {
      chunk = rx.recv(), if pipes_open => match chunk {
        Some(bytes) => {
          let text = decode.push(&bytes);
          all.push(&text);
          push_stream_chunk(&mut pending, &mut streamed, &text, STREAM_CAP_BYTES);
        }
        None => pipes_open = false,
      },
      s = child.wait(), if status.is_none() => {
        status = Some(s);
        break;
      }
      _ = &mut deadline => {
        timed_out = true;
        group.kill();
        status = Some(child.wait().await);
        break;
      }
      _ = ticker.tick() => flush(&mut pending),
    }
  }
  // Output still in the pipes; a background child holding them open is not waited for past the grace
  let grace = tokio::time::sleep(DRAIN_GRACE);
  tokio::pin!(grace);
  while pipes_open {
    tokio::select! {
      chunk = rx.recv() => match chunk {
        Some(bytes) => {
          let text = decode.push(&bytes);
          all.push(&text);
          push_stream_chunk(&mut pending, &mut streamed, &text, STREAM_CAP_BYTES);
        }
        None => pipes_open = false,
      },
      _ = &mut grace => break,
    }
  }
  let rest = decode.finish();
  all.push(&rest);
  push_stream_chunk(&mut pending, &mut streamed, &rest, STREAM_CAP_BYTES);
  flush(&mut pending);
  // A command that exited by itself keeps its background children (a dev server it started)
  if !timed_out {
    group.disarm();
  }

  let code = status.and_then(|s| s.ok()).and_then(|s| s.code());
  let omitted = all.omitted_bytes();
  let captured = all.into_string();
  let mut model = if captured.trim().is_empty() { "(no output)".to_owned() } else { format_model_output(command_line, captured.trim_end(), ctx) };
  if omitted > 0 {
    model.push_str(&format!("\n[command output exceeded capture cap; {omitted} bytes in the middle were omitted]"));
  }
  if timed_out {
    model.push_str(&format!("\n[timed out after {}s; the command was killed]", timeout_ms / 1000));
  } else {
    match code {
      Some(0) => {}
      Some(c) => model.push_str(&format!("\n[exit code {c}]")),
      None => model.push_str("\n[killed by a signal]"),
    }
  }
  Output {
    model,
    is_error: timed_out || code != Some(0),
    content: vec![],
    raw_output: Some(json!({ "exitCode": code, "timedOut": timed_out })),
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputClass {
  /// Verbatim commands (cat, git diff/show, text pipelines, or unknown commands): standard HeadTail budget only
  Raw,
  /// Recognized build/test/install commands eligible for spill-first repetitive progress folding
  BuildTest,
}

fn classify(command: &str) -> OutputClass {
  let low = command.to_ascii_lowercase();
  // Never fold commands whose output is source/diff/structured data
  let raw_prefixes = ["cat ", "git diff", "git show", "jq ", "awk ", "sed ", "head ", "tail ", "nl "];
  let trimmed = low.trim_start();
  if raw_prefixes.iter().any(|p| trimmed.starts_with(p)) || trimmed.contains("| jq") || trimmed.contains("| awk") || trimmed.contains("| sed") {
    return OutputClass::Raw;
  }
  let build_markers = [
    "cargo test",
    "cargo check",
    "cargo clippy",
    "cargo build",
    "pnpm ",
    "npm ",
    "yarn ",
    "pytest",
    "unittest",
    "go test",
    "gradle",
    "gradlew",
    "swift test",
    "swift build",
    "xcodebuild",
    "vitest",
    "jest",
    "pip install",
    "uv ",
  ];
  if build_markers.iter().any(|m| trimmed.contains(m)) {
    OutputClass::BuildTest
  } else {
    OutputClass::Raw
  }
}

fn is_diagnostic_line(line: &str) -> bool {
  let low = line.to_ascii_lowercase();
  line.contains("FAILED")
    || line.contains("FAIL ")
    || line.contains("FAIL\t")
    || low.contains("error:")
    || low.contains("error[")
    || low.contains("panic")
    || low.contains("warning:")
    || low.contains("assertionerror")
    || low.contains("traceback")
    || low.contains("exception")
    || low.contains("exit code")
    || low.contains("timed out")
    || low.starts_with("thread '")
}

fn is_repetitive_progress_line(line: &str) -> bool {
  let t = line.trim_start();
  let prefixes = [
    "Compiling ",
    "Downloading ",
    "Downloaded ",
    "Fetching ",
    "Fresh ",
    "Checking ",
    "Updating ",
    "Blocking waiting",
    "Locking ",
    "Packaging ",
    "Archiving ",
    "PASS ",
    "ok ",
    "✓ ",
    "✔ ",
    "Progress:",
    "> Task :",
  ];
  if prefixes.iter().any(|p| t.starts_with(p)) {
    return true;
  }
  if t.starts_with("test ") && t.ends_with(" ... ok") {
    return true;
  }
  // Progress counters like "[12/140] Building ..."
  if let Some(rest) = t.strip_prefix('[')
    && let Some((head, _)) = rest.split_once(']')
    && let Some((a, b)) = head.split_once('/')
    && !a.is_empty()
    && !b.is_empty()
    && a.chars().all(|c| c.is_ascii_digit())
    && b.chars().all(|c| c.is_ascii_digit())
  {
    return true;
  }
  false
}

/// Fold repetitive progress/passing lines from build/test output while preserving diagnostics, surrounding failure
/// context, and the trailing summary. Returns `(folded_text, folded_line_count)` only when savings are material
fn fold_build_test(text: &str) -> Option<(String, usize)> {
  let lines: Vec<&str> = text.lines().collect();
  if lines.len() < 24 {
    return None;
  }
  let tail_keep = 16usize;
  let cutoff = lines.len().saturating_sub(tail_keep);
  // Keep every diagnostic line plus 2 lines of context around it
  let mut keep_diag = vec![false; lines.len()];
  for (i, line) in lines.iter().enumerate() {
    if is_diagnostic_line(line) {
      let from = i.saturating_sub(2);
      let to = (i + 2).min(lines.len() - 1);
      for slot in &mut keep_diag[from..=to] {
        *slot = true;
      }
    }
  }
  let mut out: Vec<String> = Vec::with_capacity(lines.len());
  let mut folded_run = 0usize;
  let mut folded_total = 0usize;
  let flush = |out: &mut Vec<String>, run: &mut usize| {
    if *run > 0 {
      out.push(format!("[... {} repetitive build/test lines folded ...]", *run));
      *run = 0;
    }
  };
  for (i, &line) in lines.iter().enumerate() {
    if i < cutoff && !keep_diag[i] && is_repetitive_progress_line(line) {
      folded_run += 1;
      folded_total += 1;
    } else {
      flush(&mut out, &mut folded_run);
      out.push(line.to_owned());
    }
  }
  flush(&mut out, &mut folded_run);
  if folded_total < 12 {
    return None;
  }
  let folded = out.join("\n");
  if text.len().saturating_sub(folded.len()) < 400 {
    return None;
  }
  Some((folded, folded_total))
}

/// Three-class output formatter: spills raw output to disk BEFORE returning a folded summary so the model always has
/// a verified read escape hatch; falls back to standard HeadTail budget if spilling fails
fn format_model_output(command_line: &str, trimmed: &str, ctx: &Ctx) -> String {
  if classify(command_line) == OutputClass::BuildTest
    && let Some((folded, folded_count)) = fold_build_test(trimmed)
  {
    let fitted = if folded.lines().count() <= crate::budget::MAX_LINES && folded.len() <= crate::budget::MAX_BYTES {
      folded
    } else {
      let h = crate::budget::head(&folded, crate::budget::MAX_LINES / 2, crate::budget::MAX_BYTES / 2);
      let t = crate::budget::tail(&folded, crate::budget::MAX_LINES / 2, crate::budget::MAX_BYTES / 2);
      format!("{h}\n… folded output truncated …\n{t}")
    };
    if !ctx.companions.read {
      return format!("{fitted}\n\n[Folded {folded_count} repetitive build/test lines ({} bytes raw output).]", trimmed.len());
    }
    if let Ok(file) = crate::budget::spill(trimmed, &ctx.outputs, &ctx.call_id) {
      return format!(
        "{fitted}\n\n[Folded {folded_count} repetitive build/test lines. Full output ({} bytes) is in {}; read it with the read tool (offset / limit) if needed.]",
        trimmed.len(),
        file.display()
      );
    }
  }
  budgeted(trimmed, Keep::HeadTail, ctx)
}

#[cfg(all(test, unix))]
mod tests {
  use super::*;
  use std::sync::Arc;

  fn ctx(dir: &Path, seen: Arc<parking_lot::Mutex<String>>) -> Ctx {
    Ctx {
      cwd: dir.to_owned(),
      outputs: dir.join("outputs"),
      call_id: "b1".into(),
      progress: std::sync::Arc::new(move |u| seen.lock().push_str(u["_meta"]["terminal_output_delta"]["data"].as_str().unwrap_or(""))),
      jobs: Default::default(),
      search: Default::default(),
      mcp: Default::default(),
      history: Default::default(),
      scratch: None,
      path: None,
      companions: Default::default(),
    }
  }

  #[tokio::test]
  async fn output_exit_code_and_streaming() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(parking_lot::Mutex::new(String::new()));
    let out = run("echo out; echo err >&2; exit 3", dir.path(), 5_000, &ctx(dir.path(), seen.clone())).await;
    assert!(out.is_error);
    assert!(out.model.contains("out") && out.model.contains("err") && out.model.ends_with("[exit code 3]"), "{}", out.model);
    assert!(seen.lock().contains("out"));
    let quiet = run("true", dir.path(), 5_000, &ctx(dir.path(), seen)).await;
    assert_eq!(quiet.model, "(no output)");
  }

  #[tokio::test]
  async fn a_timeout_kills_the_whole_group() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("child-alive");
    let seen = Arc::new(parking_lot::Mutex::new(String::new()));
    // The grandchild would write the marker after the timeout if it survived the kill
    let cmd = format!("(sleep 1; touch {}) & sleep 30", marker.display());
    let started = std::time::Instant::now();
    let out = run(&cmd, dir.path(), 300, &ctx(dir.path(), seen)).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(out.model.contains("timed out"), "{}", out.model);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!marker.exists(), "the background child was killed with the group");
  }

  #[tokio::test]
  async fn a_skills_bin_command_runs_by_name() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let (home, work) = (dir.path().join("home"), dir.path().join("work"));
    std::fs::create_dir_all(work.join(".git")).unwrap();
    let skill = home.join(".agents/skills/greet");
    std::fs::create_dir_all(skill.join("bin")).unwrap();
    std::fs::write(skill.join("SKILL.md"), "---\nname: greet\n---\nRun `greet-cli`.\n").unwrap();
    let bin = skill.join("bin/greet-cli");
    std::fs::write(&bin, "#!/bin/sh\necho hello from the skill\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A skill without a bin folder adds nothing
    std::fs::create_dir_all(work.join(".agents/skills/plain")).unwrap();
    std::fs::write(work.join(".agents/skills/plain/SKILL.md"), "---\nname: plain\n---\n").unwrap();
    let dirs = crate::skills::bin_dirs(&crate::prompt::Places::new(&work, Some(&home)));
    assert_eq!(dirs, [skill.join("bin")]);
    let mut c = ctx(&work, Default::default());
    c.path = crate::skills::path_with(&dirs);
    let out = run("greet-cli && command -v ls", &work, 5_000, &c).await;
    assert!(!out.is_error && out.model.contains("hello from the skill"), "{}", out.model);
    // The inherited PATH comes first, so the system's commands still win
    let path = c.path.unwrap();
    let parts: Vec<_> = std::env::split_paths(&path).collect();
    assert_eq!(parts.last(), Some(&skill.join("bin")));
    assert_eq!(crate::skills::path_with(&[]), None);
  }

  #[test]
  fn selective_folding_spills_first_keeps_diagnostics_and_skips_raw_commands() {
    let dir = tempfile::tempdir().unwrap();
    let mut noisy = String::new();
    for i in 1..=40 {
      noisy.push_str(&format!("   Compiling crate_{i} v0.1.0 (/path/to/crate_{i})\n"));
    }
    noisy.push_str("error[E0308]: mismatched types in src/lib.rs:42\n");
    for i in 1..=20 {
      noisy.push_str(&format!("test suite::case_{i} ... ok\n"));
    }
    noisy.push_str("test result: FAILED. 20 passed; 1 failed;\n");

    let c = ctx(dir.path(), Default::default());
    // 1. Raw commands like `cat` and `git diff` stay verbatim with no spill file created
    let raw_out = format_model_output("git diff HEAD", &noisy, &c);
    assert_eq!(raw_out, noisy);
    assert!(!c.outputs.join("b1.txt").exists());

    // 2. Build/test commands spill raw text first, then return folded summary preserving diagnostics and tail
    let folded = format_model_output("cargo test -p acpira-agent", &noisy, &c);
    assert!(folded.contains("repetitive build/test lines folded"), "{folded}");
    assert!(folded.contains("error[E0308]: mismatched types"), "{folded}");
    assert!(folded.contains("test result: FAILED"), "{folded}");
    assert!(folded.contains("b1.txt"), "{folded}");
    assert_eq!(std::fs::read_to_string(c.outputs.join("b1.txt")).unwrap(), noisy);

    // Without `read`, folded build output omits the unusable spill pointer
    let mut no_read = ctx(dir.path(), Default::default());
    no_read.call_id = "b_noread".into();
    no_read.companions.read = false;
    let folded_no_read = format_model_output("cargo test -p acpira-agent", &noisy, &no_read);
    assert!(folded_no_read.contains("Folded ") && !folded_no_read.contains("read tool") && !c.outputs.join("b_noread.txt").exists(), "{folded_no_read}");

    // 3. When spill fails (outputs points to a regular file), fall back to uncompressed output
    let blocker = dir.path().join("blocked");
    std::fs::write(&blocker, "x").unwrap();
    let mut bad = ctx(dir.path(), Default::default());
    bad.outputs = blocker;
    let fallback = format_model_output("cargo test -p acpira-agent", &noisy, &bad);
    assert_eq!(fallback, noisy);
    assert!(!fallback.contains("Folded"));
  }

  #[test]
  fn utf8_is_never_split() {
    let mut d = Utf8Tail::default();
    let bytes = "中文".as_bytes();
    assert_eq!(d.push(&bytes[..2]), "");
    assert_eq!(d.push(&bytes[2..]), "中文");
  }

  #[test]
  fn capture_buf_keeps_exact_small_output_and_head_tail_when_oversized() {
    // Within head_cap + tail_cap: preserved verbatim
    let mut exact = CaptureBuf::new(16, 16);
    exact.push("head-part-");
    exact.push("and-tail-part");
    assert_eq!(exact.into_string(), "head-part-and-tail-part");

    // Exceeding the cap with multi-byte UTF-8 and both small and oversized chunks
    let mut capped = CaptureBuf::new(10, 10);
    capped.push("开始1234");
    for _ in 0..10 {
      capped.push("中间噪音payload");
    }
    capped.push("结尾ok");
    let out = capped.into_string();
    assert!(out.starts_with("开始1234"), "{out}");
    assert!(out.ends_with("结尾ok"), "{out}");
    assert!(out.contains("bytes of command output omitted (capture cap reached)"), "{out}");

    // Single chunk larger than tail_cap preserves UTF-8 boundaries at tail
    let mut huge_chunk = CaptureBuf::new(6, 6);
    huge_chunk.push("ab");
    huge_chunk.push(&"测".repeat(20));
    let out = huge_chunk.into_string();
    assert!(out.starts_with("ab测"), "{out}");
    assert!(out.ends_with("测测"), "{out}");
    assert!(out.contains("omitted"), "{out}");

    // Streaming progress cap stops forwarding past the limit without splitting UTF-8
    let mut pending = String::new();
    let mut streamed = 0;
    push_stream_chunk(&mut pending, &mut streamed, "日志日志日志", 10);
    push_stream_chunk(&mut pending, &mut streamed, "more", 10);
    assert_eq!(pending, "日志日");
    assert_eq!(streamed, 10);
  }
}

// Run on a Windows machine (cross-built test binary); PowerShell is the shell there
#[cfg(test)]
#[cfg(windows)]
mod windows_tests {
  use super::*;
  use std::sync::Arc;

  fn ctx(dir: &Path) -> Ctx {
    let seen = Arc::new(parking_lot::Mutex::new(String::new()));
    Ctx { cwd: dir.to_owned(), outputs: dir.join("outputs"), call_id: "b1".into(), progress: std::sync::Arc::new(move |u| seen.lock().push_str(u.to_string().as_str())), jobs: Default::default(), search: Default::default(), mcp: Default::default(), history: Default::default(), scratch: None, path: None, companions: Default::default() }
  }

  #[tokio::test]
  async fn chinese_output_is_decoded_from_powershell_and_native_commands() {
    let dir = tempfile::tempdir().unwrap();
    // A CI runner's first PowerShell start alone has outlasted 15 s; the call returns as soon as the command ends
    let out = run("Write-Output '中文输出'; cmd /c echo 原生命令", dir.path(), 60_000, &ctx(dir.path())).await;
    assert!(out.model.contains("中文输出") && out.model.contains("原生命令"), "{:?}", out.model);
  }

  #[tokio::test]
  async fn a_cancelled_command_takes_its_children_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("child-alive");
    // The child would create the marker after the cancel if it survived
    let cmd = format!(
      "Start-Process -NoNewWindow powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 3; New-Item -ItemType File \"{}\"'; Start-Sleep 30",
      marker.display()
    );
    let ctx = ctx(dir.path());
    let cut = tokio::time::timeout(Duration::from_millis(1500), run(&cmd, dir.path(), 60_000, &ctx)).await;
    assert!(cut.is_err(), "the command was still running when the turn was cancelled");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!marker.exists(), "the child process outlived the cancel");
  }
}
