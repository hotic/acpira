use std::env;
use std::process::Stdio;
use std::sync::Arc;

use super::{AgentPriority, PRIORITY_ENV, set_agent_priority, spawn};

const FIXTURE: &str = "platform::agent_process::tests::priority_fixture";
const ROLE: &str = "ACPIRA_PRIORITY_TEST_ROLE";
const RECEIPT: &str = "ACPIRA_PRIORITY_TEST_RECEIPT";

fn scheduling() -> (i32, Option<i32>) {
  // SAFETY: PRIO_PROCESS/0 observes only the calling process.
  let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
  #[cfg(target_os = "macos")]
  // SAFETY: read-only query for this process's disk policy (<sys/resource.h>).
  let io = Some(unsafe { super::darwin::getiopolicy_np(super::darwin::DISK, super::darwin::PROCESS) });
  #[cfg(not(target_os = "macos"))]
  let io = None;
  (nice, io)
}

fn fixture(role: &str) -> std::io::Result<tokio::process::Command> {
  let mut cmd = tokio::process::Command::new(env::current_exe()?);
  cmd.args(["--ignored", "--exact", FIXTURE, "--nocapture"]).env(ROLE, role).stdout(Stdio::piped()).stderr(Stdio::piped());
  Ok(cmd)
}

#[tokio::test]
#[ignore = "subprocess fixture for the process tree test"]
async fn priority_fixture() {
  match env::var(ROLE).as_deref() {
    Ok(role @ ("leaf" | "agent")) => {
      assert_eq!(format!("{:?}", scheduling()), env::var("ACPIRA_PRIORITY_TEST_EXPECTED").unwrap(), "{role}");
      if role == "leaf" {
        std::fs::write(env::var_os(RECEIPT).unwrap(), []).unwrap();
        return;
      }
      let dir = tempfile::tempdir().unwrap();
      let ctx = acpira_agent::tools::Ctx {
        cwd: dir.path().into(), outputs: dir.path().into(), call_id: "nice".into(), progress: Arc::new(|_| {}),
        jobs: Default::default(), search: Default::default(), mcp: Default::default(), history: Default::default(), scratch: None, path: None, companions: Default::default(),
      };
      let command = format!(r#"{ROLE}=leaf "$ACPIRA_PRIORITY_TEST_EXE" --ignored --exact {FIXTURE} --nocapture"#);
      let result = acpira_agent::tools::bash::run(&command, dir.path(), 10000, &ctx).await;
      assert!(!result.is_error, "{}", result.model);
    }
    Ok("host") => {
      let inherited = scheduling();
      #[cfg(target_os = "macos")]
      let low = (10, Some(super::darwin::UTILITY));
      #[cfg(not(target_os = "macos"))]
      let low = (10, None);
      for setting in [AgentPriority::BelowNormal, AgentPriority::Normal, AgentPriority::BelowNormal] {
        set_agent_priority(setting);
        let expected = match env::var(PRIORITY_ENV).as_deref() {
          Ok("normal") => inherited,
          Ok("belowNormal") => low,
          _ if setting == AgentPriority::Normal => inherited,
          _ => low,
        };
        let mut cmd = fixture("agent").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let receipt = dir.path().join("leaf");
        cmd.env(RECEIPT, &receipt).env("ACPIRA_PRIORITY_TEST_EXPECTED", format!("{expected:?}")).env("ACPIRA_PRIORITY_TEST_EXE", env::current_exe().unwrap());
        let (child, ()) = spawn(cmd).await.unwrap();
        let out = child.wait_with_output().await.unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success(), "{text} {}", String::from_utf8_lossy(&out.stderr));
        assert!(receipt.exists(), "{setting:?}: shell did not run the leaf");
        assert_eq!(scheduling(), inherited, "changing the child policy changed its host");
      }
      std::fs::write(env::var_os(RECEIPT).unwrap(), []).unwrap();
    }
    _ => {} // A normal libtest invocation, not a fixture process.
  }
}

#[tokio::test]
async fn agent_and_builtin_shell_inherit_priority_and_honor_overrides() {
  // Separate hosts: never mutate the test runner's environment or its shared scheduling setting.
  for value in [None, Some("normal"), Some("belowNormal"), Some("invalid")] {
    let mut cmd = fixture("host").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let receipt = dir.path().join("host");
    cmd.env_remove(PRIORITY_ENV).env(RECEIPT, &receipt);
    if let Some(v) = value { cmd.env(PRIORITY_ENV, v); }
    let out = cmd.output().await.unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && receipt.exists(), "{value:?}: {text} {}", String::from_utf8_lossy(&out.stderr));
  }
}
