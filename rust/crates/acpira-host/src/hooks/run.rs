//! Running one hook command: the payload on stdin, the verdict read the way Claude Code reads its hooks

use std::path::Path;
use std::process::Stdio;

use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::hooks::Hook;

/// What a hook decided
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
  Pass,
  /// `permissionDecision: deny` (before an edit) or `decision: block` (after a turn), with the reason the agent is given
  Block(String),
  /// The hook could not give an answer (spawn failure, timeout, an exit code other than 0 / 2): reported, never blocking
  Broken(String),
}

/// What `beforePrompt` decided: a pass may carry context for the agent
#[derive(Debug, Clone, PartialEq)]
pub enum PromptVerdict {
  Pass(Option<String>),
  Block(String),
  Broken(String),
}

/// Stdout / stderr kept for the reason and the log; a hook printing more is cut
const OUTPUT_MAX_BYTES: usize = 64 * 1024;

/// The verdict of a finished hook process, Claude Code's rules: exit 2 blocks with stderr as the reason, exit 0 is read
/// as JSON (`hookSpecificOutput.permissionDecision`, then `decision`), anything else is a broken hook
pub fn verdict_of(code: Option<i32>, stdout: &str, stderr: &str) -> Verdict {
  let reason_or = |text: &str, fallback: &str| {
    let t = text.trim();
    if t.is_empty() { fallback.to_owned() } else { t.to_owned() }
  };
  match code {
    Some(2) => Verdict::Block(reason_or(stderr, "blocked by hook (exit 2)")),
    Some(0) => {
      let Ok(out) = serde_json::from_str::<Value>(stdout.trim()) else { return Verdict::Pass };
      let specific = out.get("hookSpecificOutput");
      if specific.and_then(|s| s.get("permissionDecision")).and_then(Value::as_str) == Some("deny") {
        let reason = specific.and_then(|s| s.get("permissionDecisionReason")).and_then(Value::as_str).unwrap_or("");
        return Verdict::Block(reason_or(reason, "denied by hook"));
      }
      if out.get("decision").and_then(Value::as_str) == Some("block") {
        return Verdict::Block(reason_or(out.get("reason").and_then(Value::as_str).unwrap_or(""), "blocked by hook"));
      }
      Verdict::Pass
    }
    Some(n) => Verdict::Broken(format!("exit {n}: {}", reason_or(stderr, "no output"))),
    None => Verdict::Broken(format!("killed: {}", reason_or(stderr, "no output"))),
  }
}

/// `beforePrompt`'s verdict, Claude Code's UserPromptSubmit rules: blocks and failures as for any hook; a pass sends
/// `hookSpecificOutput.additionalContext`, or stdout that is not JSON, along as context
pub fn prompt_verdict_of(code: Option<i32>, stdout: &str, stderr: &str) -> PromptVerdict {
  match verdict_of(code, stdout, stderr) {
    Verdict::Block(r) => PromptVerdict::Block(r),
    Verdict::Broken(e) => PromptVerdict::Broken(e),
    Verdict::Pass => {
      let text = stdout.trim();
      let context = match serde_json::from_str::<Value>(text) {
        Ok(out) => out.pointer("/hookSpecificOutput/additionalContext").and_then(Value::as_str).map(|s| s.trim().to_owned()),
        Err(_) => Some(text.to_owned()),
      };
      PromptVerdict::Pass(context.filter(|c| !c.is_empty()))
    }
  }
}

fn clip(bytes: &[u8]) -> String {
  let end = bytes.len().min(OUTPUT_MAX_BYTES);
  String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// The platform shell running `command` (hooks are shell source, like Claude Code's `command` hooks)
fn shell(command: &str) -> tokio::process::Command {
  #[cfg(windows)]
  {
    let mut c = tokio::process::Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
    // Shell source, not argv: CRT escaping would corrupt its quotes
    c.args(["/d", "/s", "/c"]).raw_arg(format!("\"{command}\""));
    crate::platform::command::no_window(&mut c);
    c
  }
  #[cfg(not(windows))]
  {
    let mut c = tokio::process::Command::new("/bin/sh");
    c.args(["-c", command]);
    c
  }
}

/// Run `hook` in `root` with `payload` on stdin. `env` adds variables (the session and agent ids)
pub async fn run(hook: &Hook, root: &Path, payload: &Value, env: &[(&str, String)]) -> Verdict {
  run_in(hook, root, root, payload, env).await
}

/// `run` in `dir` for the project at `root` (a plugin's hook runs in its frozen copy)
pub async fn run_in(hook: &Hook, dir: &Path, root: &Path, payload: &Value, env: &[(&str, String)]) -> Verdict {
  match output_in(hook, dir, root, payload, env).await {
    Ok((code, stdout, stderr)) => verdict_of(code, &stdout, &stderr),
    Err(e) => Verdict::Broken(e),
  }
}

/// `run` for `beforePrompt`, whose pass may carry context
pub async fn run_prompt(hook: &Hook, root: &Path, payload: &Value, env: &[(&str, String)]) -> PromptVerdict {
  run_prompt_in(hook, root, root, payload, env).await
}

/// `run_prompt` in `dir` for the project at `root`
pub async fn run_prompt_in(hook: &Hook, dir: &Path, root: &Path, payload: &Value, env: &[(&str, String)]) -> PromptVerdict {
  match output_in(hook, dir, root, payload, env).await {
    Ok((code, stdout, stderr)) => prompt_verdict_of(code, &stdout, &stderr),
    Err(e) => PromptVerdict::Broken(e),
  }
}

/// The finished hook's exit code, stdout and stderr; Err: it could not start, failed to run or timed out
pub(crate) async fn output(hook: &Hook, root: &Path, payload: &Value, env: &[(&str, String)]) -> Result<(Option<i32>, String, String), String> {
  output_in(hook, root, root, payload, env).await
}

async fn output_in(hook: &Hook, dir: &Path, root: &Path, payload: &Value, env: &[(&str, String)]) -> Result<(Option<i32>, String, String), String> {
  let mut cmd = shell(&hook.run);
  cmd
    .current_dir(dir)
    .env("ACPIRA_PROJECT_DIR", root)
    // Scripts written for Claude Code find the project the same way
    .env("CLAUDE_PROJECT_DIR", root);
  // Same PATH the agents run with: an engine started from the Dock or launchd inherits a bare PATH without node,
  // python or anything Homebrew / a version manager installed
  if let Some(path) = crate::acp::agents::login_path::merged() {
    cmd.env("PATH", path);
  }
  for (k, v) in env {
    cmd.env(k, v);
  }
  let out = run_child(cmd, &hook.run, hook.timeout, payload.to_string().into_bytes(), OUTPUT_MAX_BYTES).await?;
  Ok((out.code, clip(&out.stdout), clip(&out.stderr)))
}

/// A process that ran to its end
pub(crate) struct Finished {
  pub code: Option<i32>,
  pub stdout: Vec<u8>,
  pub stderr: Vec<u8>,
  /// Stdout or stderr went past the cap; the rest was read and dropped
  pub cut: bool,
}

/// Kills the child's whole Unix process group when dropped before normal completion (covers both timeout and cancel).
#[cfg(unix)]
struct ProcessGroupGuard(Option<u32>);

#[cfg(unix)]
impl ProcessGroupGuard {
  fn disarm(&mut self) {
    self.0 = None;
  }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
  fn drop(&mut self) {
    if let Some(pid) = self.0.take() {
      // SAFETY: signalling a process group this command created via `process_group(0)`
      unsafe {
        libc::killpg(pid as i32, libc::SIGKILL);
      }
    }
  }
}

/// Run `cmd` with `input` on stdin, in a process group of its own (a job object on Windows), and collect at most `cap`
/// bytes of each output stream; past `timeout` or on cancellation drop, the whole group is killed. `label` names it in
/// errors. Shared by the hooks and the plugins' script tools (`plugins/run.rs`)
pub(crate) async fn run_child(mut cmd: tokio::process::Command, label: &str, timeout: std::time::Duration, input: Vec<u8>, cap: usize) -> Result<Finished, String> {
  cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
  // A process group of its own: a timed-out or cancelled command's children go with it
  #[cfg(unix)]
  cmd.process_group(0);
  let spawned = crate::platform::agent_process::spawn(cmd).await;
  let (mut child, _job) = match spawned {
    Ok(c) => c,
    Err(e) => return Err(format!("could not start `{label}`: {e}")),
  };
  // The input goes in while the output is read, both under the timeout: a command that never reads an input larger
  // than the pipe buffer (or fills its stdout before reading) must not stall the write past it
  let stdin = child.stdin.take();
  let feed = async move {
    if let Some(mut stdin) = stdin {
      // A command that never reads its stdin closes the pipe early: that is not a failure
      let _ = stdin.write_all(&input).await;
      let _ = stdin.shutdown().await;
    }
  };
  let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
  #[cfg(unix)]
  let mut group = ProcessGroupGuard(child.id());
  let finished = async move {
    let (_, out, err, status) = tokio::join!(feed, read_capped(stdout, cap), read_capped(stderr, cap), child.wait());
    status.map(|s| Finished { code: s.code(), stdout: out.0, stderr: err.0, cut: out.1 || err.1 })
  };
  match tokio::time::timeout(timeout, finished).await {
    Ok(Ok(out)) => {
      #[cfg(unix)]
      group.disarm();
      Ok(out)
    }
    Ok(Err(e)) => {
      #[cfg(unix)]
      group.disarm();
      Err(format!("`{label}` failed: {e}"))
    }
    Err(_) => Err(format!("`{label}` timed out after {}s", timeout.as_secs_f64())),
  }
}

/// All of a stream, keeping the first `cap` bytes (true: there was more)
async fn read_capped<R: tokio::io::AsyncRead + Unpin>(stream: Option<R>, cap: usize) -> (Vec<u8>, bool) {
  use tokio::io::AsyncReadExt;
  let Some(mut stream) = stream else { return (vec![], false) };
  let (mut kept, mut cut, mut buf) = (Vec::new(), false, vec![0u8; 16 * 1024]);
  loop {
    match stream.read(&mut buf).await {
      Ok(0) | Err(_) => break,
      Ok(n) => {
        let room = cap.saturating_sub(kept.len());
        kept.extend_from_slice(&buf[..n.min(room)]);
        cut |= n > room;
      }
    }
  }
  (kept, cut)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn claude_code_hook_answers_are_understood() {
    let deny = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"read README first"}}"#;
    assert_eq!(verdict_of(Some(0), deny, ""), Verdict::Block("read README first".into()));
    let block = r#"{"decision":"block","reason":"gate failed"}"#;
    assert_eq!(verdict_of(Some(0), block, ""), Verdict::Block("gate failed".into()));
    assert_eq!(verdict_of(Some(2), "", " no tests \n"), Verdict::Block("no tests".into()));
    // An allow with extra context, an empty object and plain text are all passes
    let context = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"note"}}"#;
    for out in [context, "{}", "", "all good"] {
      assert_eq!(verdict_of(Some(0), out, ""), Verdict::Pass, "{out}");
    }
    assert!(matches!(verdict_of(Some(1), "", "Traceback"), Verdict::Broken(m) if m.contains("Traceback")));
    assert!(matches!(verdict_of(None, "", ""), Verdict::Broken(_)));
  }

  #[test]
  fn a_prompt_hook_passes_context_or_blocks() {
    let ctx = r#"{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":" read wish-to-blocks first "}}"#;
    assert_eq!(prompt_verdict_of(Some(0), ctx, ""), PromptVerdict::Pass(Some("read wish-to-blocks first".into())));
    assert_eq!(prompt_verdict_of(Some(0), "plain note\n", ""), PromptVerdict::Pass(Some("plain note".into())));
    for out in ["", "{}", "  "] {
      assert_eq!(prompt_verdict_of(Some(0), out, ""), PromptVerdict::Pass(None), "{out}");
    }
    let block = r#"{"decision":"block","reason":"not a wish"}"#;
    assert_eq!(prompt_verdict_of(Some(0), block, ""), PromptVerdict::Block("not a wish".into()));
    assert_eq!(prompt_verdict_of(Some(2), "", "no"), PromptVerdict::Block("no".into()));
    assert!(matches!(prompt_verdict_of(Some(1), "", "x"), PromptVerdict::Broken(_)));
  }

  // A hook that never reads stdin while a payload larger than any pipe buffer waits there: the timeout still ends it
  #[tokio::test]
  async fn the_timeout_covers_a_payload_the_hook_never_reads() {
    #[cfg(windows)]
    let command = "ping -n 30 127.0.0.1 >nul".to_owned();
    #[cfg(not(windows))]
    let command = "sleep 30".to_owned();
    let hook = Hook { run: command, timeout: std::time::Duration::from_millis(500) };
    let payload = serde_json::json!({ "blob": "x".repeat(4 << 20) });
    let dir = std::env::temp_dir();
    let t0 = std::time::Instant::now();
    let verdict = tokio::time::timeout(std::time::Duration::from_secs(20), run(&hook, &dir, &payload, &[])).await.expect("the hook's own timeout");
    assert!(matches!(&verdict, Verdict::Broken(m) if m.contains("timed out")), "{verdict:?}");
    assert!(t0.elapsed() < std::time::Duration::from_secs(10), "{:?}", t0.elapsed());
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn dropping_a_cancelled_hook_kills_its_descendant_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("child.pid");
    let hook = Hook {
      run: format!("sleep 60 & echo $! > \"{}\"; wait", pid_file.display()),
      timeout: std::time::Duration::from_secs(30),
    };
    let payload = serde_json::json!({});
    // Scope the pinned future so leaving the block actually drops it (dropping a `tokio::pin!` ref alone does not)
    let pid = {
      let fut = run(&hook, dir.path(), &payload, &[]);
      tokio::pin!(fut);
      let cancel = async {
        for _ in 0..100 {
          if let Ok(s) = std::fs::read_to_string(&pid_file) && let Ok(pid) = s.trim().parse::<i32>() {
            return pid;
          }
          tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("grandchild pid file was not written");
      };
      tokio::select! {
        _ = &mut fut => panic!("hook finished unexpectedly"),
        pid = cancel => pid,
      }
    };
    let mut gone = false;
    for _ in 0..50 {
      // SAFETY: signal 0 only checks process existence
      if unsafe { libc::kill(pid, 0) } != 0 {
        gone = true;
        break;
      }
      tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(gone, "grandchild pid {pid} survived cancellation drop");
  }
}
