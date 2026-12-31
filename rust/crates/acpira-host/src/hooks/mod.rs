//! Workspace hooks in `<root>/.agents/hooks.json` apply across CLIs at host-controlled [`HookPoint`]s.
//! Commands speak the Claude Code hook protocol. Decision rules use the same names and aliases as commands.

pub mod decision;
pub mod host;
mod point;
pub mod run;
pub mod snapshot;

pub use point::HookPoint;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::inventory::parse_json_loose;
use crate::platform::paths::wire_path;
use crate::shared_config::project_root;

/// Where a project declares its hooks, relative to its root
pub const HOOKS_FILE: &str = ".agents/hooks.json";

/// The longest timeout a hooks file may ask for; a larger one is cut to this (`Duration::from_secs_f64` panics past its
/// range, and a gate that waits longer holds the queue for good anyway)
pub const MAX_TIMEOUT: Duration = Duration::from_secs(3600);
/// Automatic follow-ups one user prompt may trigger before the gate gives up and leaves the rest to the user
const DEFAULT_ROUNDS: u32 = 2;
/// A context file larger than this is cut (the agent can still read the rest itself)
pub const CONTEXT_MAX_BYTES: usize = 256 * 1024;

/// One hook command, run through the platform shell in the project root
#[derive(Debug, Clone, PartialEq)]
pub struct Hook {
  pub run: String,
  pub timeout: Duration,
}

/// A project's parsed hooks file
#[derive(Debug, Clone, PartialEq)]
pub struct HooksConfig {
  pub root: PathBuf,
  pub context: Vec<PathBuf>,
  pub before_prompt: Option<Hook>,
  pub before_edit: Option<Hook>,
  pub before_permission: Option<Hook>,
  pub before_relay: Option<Hook>,
  pub after_relay: Option<Hook>,
  pub after_turn: Option<Hook>,
  pub before_compact: Option<Hook>,
  pub rounds: u32,
  /// Corrective rounds per delegation, defaulting to the turn limit.
  pub relay_rounds: u32,
  pub decisions: Vec<decision::Rule>,
  /// Git work trees whose changes count as the turn's edits (nested repositories the root's own status cannot see)
  pub watch: Vec<PathBuf>,
  /// Keys this version does not know (a newer Acpira's, or a typo): reported, while the known ones still apply
  pub unknown: Vec<String>,
  /// Set on a plugin's hooks: where they run and what their environment adds. None for the project's own
  pub plugin: Option<PluginSource>,
  /// The hooks of the plugins in effect, run after the project's own in this order (`sources`); only the project's
  /// `watch` and round limits count
  pub chained: Vec<HooksConfig>,
}

/// Where a plugin's hooks run: its frozen copy, with its folders in the environment
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSource {
  pub id: String,
  pub dir: PathBuf,
  pub env: Vec<(String, String)>,
}

/// The hooks of the plugins in effect, for a session on this machine (`plugins::host`)
pub type PluginHooks = std::sync::Arc<dyn Fn() -> Vec<HooksConfig> + Send + Sync>;

/// The prompt folders of the plugins in effect, for the built-in agent's sessions (`plugins::host`)
pub type PluginPrompts = std::sync::Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

impl HooksConfig {
  /// Command for this source only. Iterate `sources()` for the whole chain.
  pub fn hook_for(&self, point: HookPoint) -> Option<&Hook> {
    match point {
      HookPoint::Prompt => self.before_prompt.as_ref(),
      HookPoint::Edit => self.before_edit.as_ref(),
      HookPoint::Permission => self.before_permission.as_ref(),
      HookPoint::RelayBefore => self.before_relay.as_ref(),
      HookPoint::RelayAfter => self.after_relay.as_ref(),
      HookPoint::TurnAfter => self.after_turn.as_ref(),
      HookPoint::CompactBefore => self.before_compact.as_ref(),
    }
  }

  /// Edit audits need unannounced writes. A pathless turn rule can use tool metadata alone.
  /// Relay rounds take their own snapshots.
  pub fn needs_snapshot(&self) -> bool {
    self.sources().any(|s| {
      s.before_edit.is_some()
        || s.after_turn.is_some()
        || s.decisions.iter().any(|r| match r.on.point() {
          HookPoint::Edit => true,
          HookPoint::TurnAfter => !r.when.paths.is_empty(),
          _ => false,
        })
    })
  }

  pub fn needs_gate(&self) -> bool {
    self.needs_snapshot() || self.sources().any(|s| s.decisions.iter().any(|r| r.on.point() == HookPoint::TurnAfter))
  }

  /// The project's own hooks, then each plugin's: every event runs them in this order, and the first block decides
  pub fn sources(&self) -> impl Iterator<Item = &HooksConfig> {
    std::iter::once(self).chain(self.chained.iter())
  }

  /// No hooks of its own, for the project at `root`: what plugin hooks chain onto where the project declares none
  pub fn empty(root: &Path) -> HooksConfig {
    HooksConfig {
      root: root.to_path_buf(),
      context: vec![],
      before_prompt: None,
      before_edit: None,
      before_permission: None,
      before_relay: None,
      after_relay: None,
      after_turn: None,
      before_compact: None,
      rounds: DEFAULT_ROUNDS,
      relay_rounds: DEFAULT_ROUNDS,
      decisions: vec![],
      watch: vec![root.to_path_buf()],
      unknown: vec![],
      plugin: None,
      chained: vec![],
    }
  }
}

/// A hook written as a bare command or as `{ run, timeout?, rounds? }` (timeout in seconds)
#[derive(Deserialize)]
#[serde(untagged)]
enum RawHook {
  Command(String),
  Full {
    run: String,
    #[serde(default)]
    timeout: Option<f64>,
    #[serde(default)]
    rounds: Option<u32>,
  },
}

// Unknown keys are collected rather than rejected: a file written for a newer Acpira must not switch every gate off
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawConfig {
  #[serde(default)]
  decisions: Vec<Value>,
  decision_rounds: Option<u32>,
  #[serde(default, rename = "$schema")]
  _schema: Option<String>,
  #[serde(default)]
  context: Vec<String>,
  #[serde(default)]
  watch: Option<Vec<String>>,
  #[serde(flatten)]
  commands: std::collections::BTreeMap<String, Value>,
}

impl RawConfig {
  /// Check spellings before decoding the command, even if one is null or blank.
  fn take_hook(&mut self, point: HookPoint) -> Result<(Option<Hook>, Option<u32>), String> {
    let mut entries = std::iter::once(point.config_key())
      .chain(point.aliases().iter().copied())
      .filter_map(|key| self.commands.remove(key).map(|value| (key, value)));
    let Some((key, value)) = entries.next() else { return Ok((None, None)) };
    if let Some((other, _)) = entries.next() {
      return Err(format!("duplicate hook `{}`: specify only one of `{key}` and `{other}`", point.config_key()));
    }
    let raw = serde_json::from_value(value).map_err(|e| format!("{key}: {e}"))?;
    Ok(hook_of(raw, point.default_timeout()))
  }
}

fn hook_of(raw: Option<RawHook>, default_timeout: Duration) -> (Option<Hook>, Option<u32>) {
  match raw {
    None => (None, None),
    Some(RawHook::Command(run)) => (Some(Hook { run, timeout: default_timeout }).filter(|h| !h.run.trim().is_empty()), None),
    Some(RawHook::Full { run, timeout, rounds }) => {
      let timeout = timeout
        .filter(|t| t.is_finite() && *t > 0.0)
        .map(|t| Duration::from_secs_f64(t.min(MAX_TIMEOUT.as_secs_f64())))
        .unwrap_or(default_timeout);
      (Some(Hook { run, timeout }).filter(|h| !h.run.trim().is_empty()), rounds)
    }
  }
}

/// Join a POSIX path onto `root` using `/`, regardless of this machine's native separator.
/// An absolute `rel` (starting with `/`) replaces `root`; a leading `./` or bare `.` resolves to `root`.
pub(crate) fn join_posix(root: &str, rel: &str) -> String {
  if rel.starts_with('/') {
    return rel.to_owned();
  }
  let trimmed = rel.trim_start_matches("./");
  let base = match root.trim_end_matches('/') {
    "" if root.starts_with('/') => "/",
    other => other,
  };
  if trimmed.is_empty() || trimmed == "." {
    return if base.is_empty() { ".".to_owned() } else { base.to_owned() };
  }
  if base.is_empty() {
    trimmed.to_owned()
  } else if base == "/" {
    format!("/{trimmed}")
  } else {
    format!("{base}/{trimmed}")
  }
}

/// Parse a hooks file's text for the project at `root`
pub fn parse(root: &Path, text: &str) -> Result<HooksConfig, String> {
  parse_with(root.to_path_buf(), text, |p| root.join(p.trim_start_matches("./")))
}

/// Parse a hooks file's text for a project on a POSIX host (such as over SSH), keeping `/` separators even on Windows
pub fn parse_posix(root: &str, text: &str) -> Result<HooksConfig, String> {
  parse_with(PathBuf::from(root), text, |p| PathBuf::from(join_posix(root, p)))
}

fn parse_with(root: PathBuf, text: &str, join: impl Fn(&str) -> PathBuf) -> Result<HooksConfig, String> {
  let value: Value = parse_json_loose(text).ok_or_else(|| "not valid JSON".to_owned())?;
  let mut raw: RawConfig = serde_json::from_value(value).map_err(|e| e.to_string())?;
  let (before_prompt, _) = raw.take_hook(HookPoint::Prompt)?;
  let (before_edit, _) = raw.take_hook(HookPoint::Edit)?;
  let (before_permission, _) = raw.take_hook(HookPoint::Permission)?;
  let (before_relay, _) = raw.take_hook(HookPoint::RelayBefore)?;
  let (after_relay, relay_rounds) = raw.take_hook(HookPoint::RelayAfter)?;
  let (after_turn, rounds) = raw.take_hook(HookPoint::TurnAfter)?;
  let (before_compact, _) = raw.take_hook(HookPoint::CompactBefore)?;
  let rounds = rounds.or(raw.decision_rounds).unwrap_or(DEFAULT_ROUNDS);
  let watch = match raw.watch {
    Some(list) if !list.is_empty() => list.iter().map(|p| join(p)).collect(),
    _ => vec![root.clone()],
  };
  let mut unknown = raw.commands.into_keys().collect();
  let decisions = decision::parse(raw.decisions, &mut unknown)?;
  Ok(HooksConfig {
    root,
    decisions,
    context: raw.context.iter().filter(|p| !p.trim().is_empty()).map(|p| join(p)).collect(),
    before_prompt,
    before_edit,
    before_permission,
    before_relay,
    after_relay,
    after_turn,
    before_compact,
    rounds,
    relay_rounds: relay_rounds.unwrap_or(rounds),
    watch,
    unknown,
    plugin: None,
    chained: vec![],
  })
}

/// The hooks of the project `cwd` belongs to. None: the project declares none; Err: the file is there but unusable
/// (unreadable or not UTF-8 included: a gate the project asked for is never dropped without a word)
pub fn load(cwd: &str) -> Option<Result<HooksConfig, String>> {
  let root = project_root(cwd)?;
  let path = root.join(HOOKS_FILE);
  let text = match std::fs::read_to_string(&path) {
    Ok(text) => text,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
    Err(e) => return Some(Err(format!("{}: {e}", path.display()))),
  };
  Some(parse(&root, &text).map_err(|e| format!("{}: {e}", path.display())))
}

/// The file format as the `workspace_hooks` MCP tool explains it to a model asked to add or change a gate. Kept next
/// to the parser so the two are edited together
pub const GUIDE: &str = r#"# Acpira workspace hooks

Acpira reads `<project root>/.agents/hooks.json` before each prompt for every CLI. The root is the nearest ancestor
holding `.git`, or the working directory if none exists. JSON comments and trailing commas are allowed. Unknown keys
are reported and skipped. An unknown rule field skips that entire rule. Malformed JSON, invalid known fields or two
spellings of the same command invalidate the file.

```jsonc
{
  "context": ["AGENTS.md"],  // Files to send with the first prompt
  "beforePrompt": "python3 tools/hooks/route_prompt.py",
  "beforeEdit": "python3 tools/hooks/check_edit.py",
  "beforePermission": "python3 tools/hooks/check_permission.py",
  "beforeRelay": "python3 tools/hooks/check_brief.py",
  "afterRelay": { "run": "python3 tools/hooks/check_result.py", "rounds": 1 },
  "afterTurn": { "run": "python3 tools/hooks/stop_gate.py", "timeout": 90, "rounds": 2 },
  "beforeCompact": "python3 tools/hooks/save_context.py",
  "watch": [".", "vendor/server"],  // Git trees to audit, including nested repositories (default ["."])
  "decisions": [
    { "id": "protect-schema", "on": "beforeEdit", "when": { "tools": ["Edit"], "paths": ["db/**"] },
      "question": "Does the edit affect a production schema?", "action": "block", "message": "Request a schema review." }
  ]
}
```

## Hook points

Use the primary key or any alias for a command or a rule's `on`. Every point supports `block`.
The last column lists additional `when` filters. All points accept `agents` and `envPresent`.
Omit unsupported filters even when empty or false. Permission hooks can deny a request but cannot grant it.

| Key | Aliases | Trigger | hook_event_name | Timeout | Allows context | Filters |
| --- | --- | --- | --- | --- | --- | --- |
| beforePrompt | prompt, prompt.before | User or goal prompt | UserPromptSubmit | 10 s | yes | once |
| beforeEdit | edit, edit.before | Requested edit or turn audit | PreToolUse | 30 s | no | paths, tools |
| beforePermission | permission, permission.before | Tool permission request | PermissionRequest | 10 s | no | paths, tools |
| beforeRelay | relay.before | Before an `ask_agent` round | SubagentStart | 10 s | yes | duties, once |
| afterRelay | relay.after | After an `ask_agent` round | SubagentStop | 60 s | yes | paths, duties |
| afterTurn | turn.after | Completed turn | Stop | 120 s | no | paths |
| beforeCompact | compact.before | Host-initiated compaction | PreCompact | 10 s | yes | once |

## Decision rules

With explicit local authorization, `decisions` asks the decision model each eligible rule's `question`. Use a unique
`id` and an `action` of `block` or `context`. A score at or above `threshold` (default 0.55, range 0.05–0.99) applies
`message` as the reason or extra context. Scoring failures leave command verdicts intact.

Optional `when` filters must all match. Use arrays of agent IDs (`agents`), project-relative globs (`paths`, e.g.
`src/**/*.rs`), relay roles (`duties`, e.g. `peer` or `reviewer`), or up to 16 ASCII tool names or kinds (`tools`,
case-insensitive exact match, no whitespace). `envPresent` (alias `env_present`) checks local presence of every listed
variable, limited to `CI` and `ACPIRA_DECISION_HOOKS`. `once: true` limits repeated context injection.

## Commands

Supply a command string or `{ "run": "...", "timeout": seconds }` (maximum 3600 s). A block at the end of a turn or
relay can request a correction. `afterTurn.rounds` limits follow-ups per user prompt, falling back to `decisionRounds`
then 2. `afterRelay.rounds` limits relay corrections separately and defaults to the resolved turn limit.

Commands run via `/bin/sh -c` (`cmd /c` on Windows) in the project root with `ACPIRA_PROJECT_DIR` and
`CLAUDE_PROJECT_DIR` set to that root, plus `ACPIRA_SESSION_ID` and `ACPIRA_AGENT`. A crash or timeout warns
the user and lets the operation proceed.

## Input (JSON on stdin)

The payload includes `hook_event_name` from the table, `session_id`, `agent` and `cwd`.

- `beforePrompt` includes `prompt`, `origin` (`user` or `goal`), `attachments` and `first`. Slash commands stay bare.
  Automatic follow-ups and steered messages skip this point.
- `beforeEdit` includes `tool_name` (`Edit`, `Delete` or `Move`), `tool_input`, absolute `files`, `read_files` and
  `phase` (`permission` or `audit`). The audit checks writes that did not all pass an edit permission check.
  Stopped or failed turns carry their changes to the next completed turn.
- `afterTurn` includes `round`, `stop_hook_active`, `turn_files`, session-wide `changed_files` and `read_files`.
  Both the turn and edit audit include `turn_tools` (kind, status, locations) and `file_sources` (`tool` or `snapshot`).
  Edits with named targets count directly. Commands, subagents and tools with unknown write targets can also pick
  up concurrent changes in watched trees. A read-only turn claims no files.

## Answer (Claude Code hook protocol)

- Exit 0 with no output or `{}` to pass.
- Where context is allowed, exit 0 with plain text or `{"hookSpecificOutput": {"additionalContext": "..."}}`.
- To block, exit 2 with a reason on stderr, or exit 0 with `{"decision": "block", "reason": "..."}`.
  A denial can also use `{"hookSpecificOutput": {"permissionDecision": "deny", "permissionDecisionReason": "..."}}`.

A prompt block shows the reason to the user. For edits and corrective rounds, tell the agent what to fix.
A `beforePermission` denial logs and shows its reason to the user only and answers the CLI with a plain ACP reject
(`reject_once`, `reject_always` or cancel): the reason never reaches the model and no corrective follow-up is
scheduled as one is for `beforeEdit`, and the CLI may treat it as a user rejection and stop the turn, so keep it for
hard access blocks rather than model-facing guidance.
After changing the file, call `workspace_hooks` again to check that it parses."#;

/// What `workspace_hooks` reports about the project `cwd` belongs to, after the guide
pub fn describe(cwd: &str) -> String {
  let Some(root) = project_root(cwd) else {
    return format!("{cwd} is not inside a git repository, so it has no project root for `{HOOKS_FILE}`.");
  };
  let path = root.join(HOOKS_FILE);
  match load(cwd) {
    None => format!("This project ({}) has no `{HOOKS_FILE}` yet; create it at {}.", wire_path(&root), wire_path(&path)),
    Some(Err(e)) => format!("`{}` is invalid, so no gate runs until it is fixed: {e}", wire_path(&path)),
    Some(Ok(c)) => {
      let missing: Vec<String> = c.context.iter().filter(|p| !p.is_file()).map(|p| wire_path(p)).collect();
      let mut text = format!(
        "`{}` is valid. context: {} file(s), watch: {}. {} decision rule(s).",
        wire_path(&path),
        c.context.len(),
        c.watch.iter().map(|p| wire_path(p)).collect::<Vec<_>>().join(", "),
        c.decisions.len(),
      );
      for point in HookPoint::ALL {
        let command = c.hook_for(point).map_or_else(|| "none".to_owned(), |h| format!("`{}` ({} s)", h.run, h.timeout.as_secs_f64()));
        text.push_str(&format!("\n- {}: {command}", point.config_key()));
        match point {
          HookPoint::RelayAfter => text.push_str(&format!(", rounds {}", c.relay_rounds)),
          HookPoint::TurnAfter => text.push_str(&format!(", rounds {}", c.rounds)),
          _ => {}
        }
        text.push_str(&format!(" (aliases: {})", point.aliases().join(", ")));
        for rule in c.decisions.iter().filter(|r| r.on.point() == point) {
          let action = match rule.action {
            decision::Action::Context => "context",
            decision::Action::Block => "block",
          };
          text.push_str(&format!(", `{}` ({action} at {})", rule.id, rule.threshold));
        }
      }
      if !missing.is_empty() {
        text.push_str(&format!("\n\nContext files that do not exist: {}.", missing.join(", ")));
      }
      if !c.unknown.is_empty() {
        text.push_str(&format!("\n\nUnknown keys, skipped: {}.", c.unknown.join(", ")));
      }
      text
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use decision::Event;
  use serde_json::json;

  #[test]
  fn commands_and_rules_share_all_lifecycle_spellings() {
    let cases = [
      (HookPoint::Prompt, Event::BeforePrompt, "beforePrompt", &["prompt", "prompt.before"][..], "UserPromptSubmit", 10),
      (HookPoint::Edit, Event::BeforeEdit, "beforeEdit", &["edit", "edit.before"][..], "PreToolUse", 30),
      (
        HookPoint::Permission,
        Event::BeforePermission,
        "beforePermission",
        &["permission", "permission.before"][..],
        "PermissionRequest",
        10,
      ),
      (HookPoint::RelayBefore, Event::BeforeRelay, "beforeRelay", &["relay.before"][..], "SubagentStart", 10),
      (HookPoint::RelayAfter, Event::AfterRelay, "afterRelay", &["relay.after"][..], "SubagentStop", 60),
      (HookPoint::TurnAfter, Event::AfterTurn, "afterTurn", &["turn.after"][..], "Stop", 120),
      (HookPoint::CompactBefore, Event::BeforeCompact, "beforeCompact", &["compact.before"][..], "PreCompact", 10),
    ];
    assert_eq!(HookPoint::ALL, cases.map(|c| c.0));
    for (point, event, primary, aliases, claude, seconds) in cases {
      assert_eq!(point.config_key(), primary);
      assert_eq!(point.aliases(), aliases);
      assert_eq!(point.runtime_names(), if point == HookPoint::Edit { &[][..] } else { aliases });
      assert_eq!(point.claude_event_name(), claude);
      assert_eq!(event.point(), point);
      for key in std::iter::once(primary).chain(aliases.iter().copied()) {
        let text = json!({
          (key): "check",
          "decisions": [{"id":"check", "on":key, "question":"q", "action":"block", "message":"m"}]
        });
        let c = parse(Path::new("/w"), &text.to_string()).unwrap();
        assert!(c.unknown.is_empty(), "{key}");
        assert_eq!(c.hook_for(point), Some(&Hook { run: "check".into(), timeout: Duration::from_secs(seconds) }), "{key}");
        assert_eq!(c.decisions[0].on, event, "{key}");
      }
    }
    assert!(HookPoint::parse("beforeprompt").is_none());
    assert!(serde_json::from_str::<Event>(r#""tool.before""#).is_err());
  }

  #[test]
  fn command_collisions_name_both_keys_even_for_empty_commands() {
    for point in HookPoint::ALL {
      for &alias in point.aliases() {
        let primary = point.config_key();
        let text = json!({(primary): "one", (alias): "two"}).to_string();
        let err = parse(Path::new("/w"), &text).unwrap_err();
        assert!(err.contains("duplicate") && err.contains(primary) && err.contains(alias), "{err}");
      }
    }
    let err = parse_posix("/w", r#"{"prompt.before":"", "prompt":null}"#).unwrap_err();
    assert!(err.contains("`prompt`") && err.contains("`prompt.before`"), "{err}");
    assert!(parse_posix("/w", r#"{"permission.before":42}"#).unwrap_err().contains("permission.before"));
  }

  #[test]
  fn relay_rounds_inherit_the_resolved_turn_limit_unless_overridden() {
    for (text, turn, relay) in [
      ("{}", 2, 2),
      (r#"{"decisionRounds":3,"afterRelay":"run"}"#, 3, 3),
      (r#"{"decisionRounds":3,"turn.after":{"run":"gate","rounds":1}}"#, 1, 1),
      (r#"{"afterTurn":{"run":"gate","rounds":1},"relay.after":{"run":"check","rounds":0}}"#, 1, 0),
      (r#"{"afterRelay":{"run":"check","rounds":5}}"#, 2, 5),
    ] {
      let c = parse_posix("/w", text).unwrap();
      assert_eq!((c.rounds, c.relay_rounds), (turn, relay), "{text}");
    }
  }

  #[test]
  fn only_edit_audits_and_turn_checks_gate_the_session_across_sources() {
    let root = Path::new("/w");
    let mut cfg = HooksConfig::empty(root);
    for point in HookPoint::ALL {
      let text = json!({(point.config_key()): "check"}).to_string();
      cfg.chained = vec![parse(root, &text).unwrap()];
      let gate = matches!(point, HookPoint::Edit | HookPoint::TurnAfter);
      assert_eq!((cfg.needs_gate(), cfg.needs_snapshot()), (gate, gate), "{point:?}");
    }
    for (on, when, gate, snapshot) in [
      ("edit", json!({"tools":["Move"]}), true, true),
      ("turn.after", json!({}), true, false),
      ("afterTurn", json!({"paths":["src/**"]}), true, true),
      ("permission", json!({"paths":["src/**"]}), false, false),
      ("relay.after", json!({"paths":["src/**"], "duties":["peer"]}), false, false),
      ("relay.before", json!({}), false, false),
      ("prompt", json!({}), false, false),
      ("compact.before", json!({}), false, false),
    ] {
      let text = json!({"decisions":[{"id":"gate", "on":on, "when":when, "question":"q", "action":"block", "message":"m"}]}).to_string();
      cfg.chained = vec![parse(root, &text).unwrap()];
      assert_eq!((cfg.needs_gate(), cfg.needs_snapshot()), (gate, snapshot), "{on}");
    }
  }

  #[test]
  fn guide_example_parses_and_describe_groups_rules_by_canonical_key() {
    let dir = tempfile::tempdir().unwrap();
    let example = GUIDE.split_once("```jsonc").unwrap().1.split_once("```").unwrap().0;
    let config = parse(dir.path(), example).unwrap();
    assert!(config.unknown.is_empty());
    assert_eq!(config.decisions.len(), 1);
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::create_dir_all(dir.path().join(".agents")).unwrap();
    let text = json!({
      "relay.after":{"run":"review","rounds":4}, "decisionRounds":3,
      "decisions":[{"id":"hint","on":"relay.after","action":"context","question":"q","message":"m"}]
    });
    std::fs::write(dir.path().join(HOOKS_FILE), text.to_string()).unwrap();
    let report = describe(&dir.path().to_string_lossy());
    for point in HookPoint::ALL {
      assert!(config.hook_for(point).is_some());
      assert!(report.contains(&format!("{}:", point.config_key())), "{report}");
      for alias in point.aliases() {
        assert!(GUIDE.contains(alias) && report.contains(alias), "{alias}");
      }
    }
    let relay = report.lines().find(|l| l.contains("afterRelay:")).unwrap();
    assert!(relay.contains("`review` (60 s), rounds 4") && relay.contains("`hint` (context at 0.55)"), "{report}");
    assert!(report.contains("afterTurn: none, rounds 3"), "{report}");
  }

  #[test]
  fn bare_commands_take_the_default_timeouts_and_rounds() {
    let c = parse(Path::new("/w"), r#"{ "beforeEdit": "python3 a.py", "afterTurn": "python3 b.py" }"#).unwrap();
    assert_eq!(c.before_edit, Some(Hook { run: "python3 a.py".into(), timeout: Duration::from_secs(30) }));
    assert_eq!(c.after_turn, Some(Hook { run: "python3 b.py".into(), timeout: Duration::from_secs(120) }));
    assert_eq!(c.rounds, DEFAULT_ROUNDS);
    assert_eq!(c.watch, [PathBuf::from("/w")]);
    assert!(c.needs_snapshot());
  }

  #[test]
  fn the_full_form_and_comments_are_read() {
    let text = r#"{
      // injected once per session
      "context": ["Sources/Server/AGENTS.md", ""],
      "afterTurn": { "run": "python3 gate.py", "timeout": 5, "rounds": 3 },
      "watch": [".", "./Sources/Server"],
    }"#;
    let c = parse(Path::new("/w"), text).unwrap();
    assert_eq!(c.context, [Path::new("/w").join("Sources/Server/AGENTS.md")]);
    assert_eq!(c.after_turn.as_ref().unwrap().timeout, Duration::from_secs(5));
    assert_eq!(c.rounds, 3);
    assert_eq!(c.watch, [Path::new("/w").join("."), Path::new("/w").join("Sources/Server")]);
    assert!(c.before_edit.is_none());
  }

  #[test]
  fn an_unknown_key_is_reported_while_the_known_ones_still_apply() {
    let c = parse(Path::new("/w"), r#"{ "afterturn": "x", "beforeEdit": "y", "$schema": "s" }"#).unwrap();
    assert_eq!(c.unknown, ["afterturn"]);
    assert_eq!(c.before_edit.unwrap().run, "y");
    assert!(c.after_turn.is_none());
    assert!(describe_unknown_mentions_it());
    // Broken JSON and a known key of the wrong type still invalidate the file
    assert!(parse(Path::new("/w"), "{").is_err());
    assert!(parse(Path::new("/w"), r#"{ "beforeEdit": 3 }"#).is_err());
  }

  fn describe_unknown_mentions_it() -> bool {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::create_dir_all(dir.path().join(".agents")).unwrap();
    std::fs::write(dir.path().join(HOOKS_FILE), r#"{ "afterturn": "x" }"#).unwrap();
    describe(&dir.path().to_string_lossy()).contains("Unknown keys, skipped: afterturn")
  }

  #[test]
  fn before_prompt_takes_its_short_default_and_tracks_nothing() {
    let c = parse(Path::new("/w"), r#"{ "beforePrompt": "python3 p.py", "beforeRelay": "python3 r.py" }"#).unwrap();
    assert_eq!(c.before_prompt, Some(Hook { run: "python3 p.py".into(), timeout: Duration::from_secs(10) }));
    assert_eq!(c.before_relay, Some(Hook { run: "python3 r.py".into(), timeout: Duration::from_secs(10) }));
    assert!(!c.needs_snapshot());
    assert!(c.unknown.is_empty());
  }

  #[test]
  fn before_edit_decision_rules_enable_turn_snapshots_and_gates() {
    let c = parse(
      Path::new("/w"),
      r#"{ "decisions": [{ "id": "guard-env", "on": "beforeEdit", "question": "touches prod secrets?", "action": "block", "message": "do not edit secrets", "when": { "paths": [".env*"] } }] }"#,
    )
    .unwrap();
    assert!(c.needs_snapshot() && c.needs_gate());
  }

  // The shape a real project writes (Dev-Workspace, 2026-10-08): comments in another language, a bare beforeEdit, nested
  // repositories listed for the snapshot
  #[test]
  fn a_commented_project_file_parses() {
    let text = r#"{
      // 会话第一条消息附带 Server 规范全文
      "context": ["Sources/Server/AGENTS.md"],
      "beforeEdit": "python3 tools/hooks/route_docs.py",
      "afterTurn": { "run": "python3 tools/hooks/stop_gate.py", "timeout": 90, "rounds": 1 },
      "watch": [".", "Sources/Server", "Runtime/Dev/plugins"]
    }"#;
    let c = parse(Path::new("/w"), text).unwrap();
    assert_eq!(c.rounds, 1);
    assert_eq!(c.after_turn.unwrap().timeout, Duration::from_secs(90));
    assert_eq!(c.watch.len(), 3);
  }

  #[test]
  fn a_huge_timeout_is_capped_rather_than_a_panic() {
    for t in ["1e20", "1e308", "4000"] {
      let c = parse(Path::new("/w"), &format!(r#"{{ "afterTurn": {{ "run": "x", "timeout": {t} }} }}"#)).unwrap();
      assert_eq!(c.after_turn.unwrap().timeout, MAX_TIMEOUT, "{t}");
    }
    let c = parse(Path::new("/w"), r#"{ "beforeEdit": { "run": "x", "timeout": 0.25 } }"#).unwrap();
    assert_eq!(c.before_edit.unwrap().timeout, Duration::from_millis(250));
  }

  #[test]
  fn an_unreadable_hooks_file_is_an_error_not_an_open_gate() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let cwd = root.to_string_lossy().into_owned();
    assert!(load(&cwd).is_none(), "no file: no hooks");
    std::fs::create_dir_all(root.join(".agents")).unwrap();
    std::fs::write(root.join(HOOKS_FILE), [&b"{ \"afterTurn\": \""[..], &[0xff], &b"\" }"[..]].concat()).unwrap();
    assert!(matches!(load(&cwd), Some(Err(e)) if e.contains("hooks.json")), "not UTF-8");
    // A directory where the file should be cannot be read either
    std::fs::remove_file(root.join(HOOKS_FILE)).unwrap();
    std::fs::create_dir(root.join(HOOKS_FILE)).unwrap();
    assert!(matches!(load(&cwd), Some(Err(_))));
  }

  #[test]
  fn context_alone_tracks_nothing() {
    let c = parse(Path::new("/w"), r#"{ "context": ["AGENTS.md"] }"#).unwrap();
    assert!(!c.needs_snapshot());
  }

  #[test]
  fn parse_posix_always_uses_forward_slashes() {
    let text = r#"{
      "context": ["AGENTS.md", "./docs/mobs/production-gate.md", "/etc/shared/rules.md"],
      "watch": [".", "./", "./vendor/server", "/opt/other"]
    }"#;
    let c = parse_posix("/mnt/server/Mobius", text).unwrap();
    let strs = |ps: &[PathBuf]| ps.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>();
    assert_eq!(
      strs(&c.context),
      ["/mnt/server/Mobius/AGENTS.md", "/mnt/server/Mobius/docs/mobs/production-gate.md", "/etc/shared/rules.md"]
    );
    assert_eq!(strs(&c.watch), ["/mnt/server/Mobius", "/mnt/server/Mobius", "/mnt/server/Mobius/vendor/server", "/opt/other"]);
    assert_eq!(join_posix("/mnt/server/Mobius/", ".agents/hooks.json"), "/mnt/server/Mobius/.agents/hooks.json");
    assert_eq!(join_posix("/", "AGENTS.md"), "/AGENTS.md");
    assert_eq!(join_posix("/", "."), "/");
    assert_eq!(join_posix("///", "a/b"), "/a/b");
  }
}
