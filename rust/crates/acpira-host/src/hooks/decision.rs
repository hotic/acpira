//! Declarative questions across all workspace hook points. Local predicates narrow what may leave the engine; an
//! unknown predicate never widens a rule.

use std::collections::HashSet;

use acpira_shared::decision::MAX_INSTRUCTIONS;
use serde::Deserialize;
use serde_json::Value;

use super::HookPoint;

/// Rule-facing names retained for session callers. All wire spellings are parsed by `HookPoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(from = "HookPoint")]
pub enum Event {
  BeforePrompt,
  BeforeEdit,
  BeforePermission,
  BeforeRelay,
  AfterRelay,
  AfterTurn,
  BeforeCompact,
}

impl From<HookPoint> for Event {
  fn from(point: HookPoint) -> Self {
    match point {
      HookPoint::Prompt => Self::BeforePrompt,
      HookPoint::Edit => Self::BeforeEdit,
      HookPoint::Permission => Self::BeforePermission,
      HookPoint::RelayBefore => Self::BeforeRelay,
      HookPoint::RelayAfter => Self::AfterRelay,
      HookPoint::TurnAfter => Self::AfterTurn,
      HookPoint::CompactBefore => Self::BeforeCompact,
    }
  }
}

impl Event {
  pub const fn point(self) -> HookPoint {
    match self {
      Self::BeforePrompt => HookPoint::Prompt,
      Self::BeforeEdit => HookPoint::Edit,
      Self::BeforePermission => HookPoint::Permission,
      Self::BeforeRelay => HookPoint::RelayBefore,
      Self::AfterRelay => HookPoint::RelayAfter,
      Self::AfterTurn => HookPoint::TurnAfter,
      Self::BeforeCompact => HookPoint::CompactBefore,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
  Context,
  Block,
}

#[derive(Default, Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct When {
  pub paths: Vec<String>,
  pub agents: Vec<String>,
  pub duties: Vec<String>,
  pub tools: Vec<String>,
  #[serde(alias = "env_present")]
  pub env_present: Vec<String>,
  pub once: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rule {
  pub id: String,
  pub on: Event,
  pub question: String,
  #[serde(default = "threshold")]
  pub threshold: f64,
  pub action: Action,
  pub message: String,
  #[serde(default)]
  pub when: When,
}

fn threshold() -> f64 {
  0.55
}

/// Local context evaluated against a rule's `when` predicates before sending any question to the decision model
pub struct Eligibility<'a> {
  pub event: Event,
  pub agent: &'a str,
  pub files: &'a [String],
  pub duty: Option<&'a str>,
  /// Tool names or kinds reported by the host (e.g. both concrete MCP tool name and coarse kind). Empty cannot match `when.tools`.
  pub tools: &'a [&'a str],
  pub local: bool,
}

fn path_pattern(p: &str) -> Result<regex::Regex, String> {
  if p.is_empty() || p.len() > 256 || p.starts_with('/') || p.contains(['\\', ':']) || p.split('/').any(|s| s == "..") {
    return Err("invalid project-relative paths glob".into());
  }
  let mut out = String::from("^");
  let mut it = p.chars().peekable();
  while let Some(ch) = it.next() {
    match ch {
      '*' if it.next_if_eq(&'*').is_some() => {
        if it.next_if_eq(&'/').is_some() {
          out.push_str("(?:.*/)?")
        } else {
          out.push_str(".*")
        }
      }
      '*' => out.push_str("[^/]*"),
      '?' => out.push_str("[^/]"),
      c => out.push_str(&regex::escape(&c.to_string())),
    }
  }
  out.push('$');
  regex::Regex::new(&out).map_err(|_| "invalid paths glob".into())
}

impl Rule {
  pub fn eligible(&self, ctx: &Eligibility<'_>) -> bool {
    self.on == ctx.event
      && (self.when.agents.is_empty() || self.when.agents.iter().any(|a| a == ctx.agent))
      && (self.when.duties.is_empty() || ctx.duty.is_some_and(|d| self.when.duties.iter().any(|w| w == d)))
      && (self.when.tools.is_empty()
        || ctx.tools.iter().any(|tool| self.when.tools.iter().any(|w| w.eq_ignore_ascii_case(tool))))
      && self.when.env_present.iter().all(|k| ctx.local && std::env::var_os(k).is_some())
      && (self.when.paths.is_empty()
        || self.when.paths.iter().any(|p| path_pattern(p).is_ok_and(|re| ctx.files.iter().any(|f| re.is_match(f)))))
  }

  fn validate(&self, when_fields: &Value) -> Result<(), String> {
    let point = self.on.point();
    let when = &self.when;
    if self.action == Action::Context && !point.allows_context() {
      return Err(format!("{} only supports action `block`", point.config_key()));
    }
    // Check presence before defaults can disguise a misplaced predicate as an empty list or false.
    for (key, supported) in [
      ("paths", matches!(point, HookPoint::Edit | HookPoint::Permission | HookPoint::RelayAfter | HookPoint::TurnAfter)),
      ("duties", matches!(point, HookPoint::RelayBefore | HookPoint::RelayAfter)),
      ("tools", matches!(point, HookPoint::Edit | HookPoint::Permission)),
      ("once", matches!(point, HookPoint::Prompt | HookPoint::RelayBefore | HookPoint::CompactBefore)),
    ] {
      if !supported && when_fields.get(key).is_some() {
        return Err(format!("when.{key} is not supported on {}", point.config_key()));
      }
    }
    if when.tools.len() > 16 || when.tools.iter().any(|name| name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic())) {
      return Err("when.tools expects at most 16 non-empty ASCII tool names without whitespace".into());
    }
    if self.id.is_empty()
      || self.id.len() > 64
      || !self.id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
      || self.question.trim().is_empty()
      || self.question.len() > MAX_INSTRUCTIONS
      || self.message.trim().is_empty()
      || self.message.len() > 4096
      || !(0.05..=0.99).contains(&self.threshold)
      || when.paths.len() > 32
      || when.duties.len() > 16
      || when.duties.iter().any(|d| !matches!(d.as_str(), "general" | "peer" | "guided" | "scout" | "executor" | "reviewer"))
      || when.env_present.iter().any(|k| !matches!(k.as_str(), "CI" | "ACPIRA_DECISION_HOOKS"))
    {
      return Err("invalid rule".into());
    }
    for glob in &when.paths {
      path_pattern(glob)?;
    }
    Ok(())
  }
}

pub(super) fn parse(values: Vec<Value>, unknown: &mut Vec<String>) -> Result<Vec<Rule>, String> {
  let mut rules = vec![];
  let mut ids = HashSet::new();
  for (i, v) in values.into_iter().enumerate() {
    let before = unknown.len();
    for (obj, allowed, section) in [
      (&v, &["id", "on", "question", "threshold", "action", "message", "when"][..], ""),
      (&v["when"], &["paths", "agents", "duties", "tools", "envPresent", "env_present", "once"][..], ".when"),
    ] {
      if let Some(obj) = obj.as_object() {
        unknown.extend(obj.keys().filter(|k| !allowed.contains(&k.as_str())).map(|k| format!("decisions[{i}]{section}.{k}")));
      }
    }
    if before != unknown.len() {
      continue;
    }
    let r = Rule::deserialize(&v).map_err(|e| format!("decisions[{i}]: {e}"))?;
    r.validate(&v["when"]).map_err(|e| format!("decisions[{i}]: {e}"))?;
    if !ids.insert(r.id.clone()) {
      return Err(format!("decisions[{i}]: duplicate rule id `{}`", r.id));
    }
    rules.push(r);
  }
  Ok(rules)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn rule(on: &str, action: &str, when: Value) -> Result<Rule, String> {
    let value = json!({"id":"test", "on":on, "question":"q", "action":action, "message":"m", "when":when});
    let mut unknown = vec![];
    let mut rules = parse(vec![value], &mut unknown)?;
    assert!(unknown.is_empty(), "{unknown:?}");
    Ok(rules.remove(0))
  }

  #[test]
  fn each_point_accepts_only_its_actions_and_filters() {
    for (on, context, filters) in [
      ("beforePrompt", true, &["once"][..]),
      ("beforeEdit", false, &["paths", "tools"][..]),
      ("beforePermission", false, &["paths", "tools"][..]),
      ("beforeRelay", true, &["duties", "once"][..]),
      ("afterRelay", true, &["paths", "duties"][..]),
      ("afterTurn", false, &["paths"][..]),
      ("beforeCompact", true, &["once"][..]),
    ] {
      assert!(rule(on, "block", json!({"agents":["codex"], "envPresent":["CI"]})).is_ok(), "{on}");
      assert_eq!(rule(on, "context", json!({})).is_ok(), context, "{on}");
      for (key, value) in [("paths", json!(["src/**"])), ("tools", json!(["Edit"])), ("duties", json!(["reviewer"])), ("once", json!(true))]
      {
        let result = rule(on, "block", json!({(key):value}));
        assert_eq!(result.is_ok(), filters.contains(&key), "{on}.{key}: {result:?}");
      }
    }
    assert!(rule("prompt", "block", json!({"tools":[]})).is_err());
    assert!(rule("relay.after", "context", json!({"once":false})).is_err());
  }

  #[test]
  fn tools_are_bounded_ascii_names_and_filter_edits_and_permissions_locally() {
    for on in ["edit.before", "permission"] {
      let r = rule(on, "block", json!({"tools":["MOVE", "mcp__Demo.tool-1"], "paths":["src/**"], "agents":["codex"]})).unwrap();
      let ctx = Eligibility { event: r.on, agent: "codex", files: &["src/lib.rs".into()], duty: None, tools: &["Move"], local: true };
      assert!(r.eligible(&ctx));
      assert!(r.eligible(&Eligibility { tools: &["Other", "mcp__demo.TOOL-1"], ..ctx }));
      assert!(!r.eligible(&Eligibility { tools: &["MoveFile"], ..ctx }));
      assert!(!r.eligible(&Eligibility { tools: &[], ..ctx }));
      assert!(!r.eligible(&Eligibility { files: &["README.md".into()], ..ctx }));
      assert!(!r.eligible(&Eligibility { agent: "claude", ..ctx }));
      assert!(!r.eligible(&Eligibility { event: Event::AfterTurn, ..ctx }));
    }
    assert!(rule("edit", "block", json!({"tools":vec!["edit"; 16]})).is_ok());
    for tools in [json!(vec!["edit"; 17]), json!([""]), json!(["move file"]), json!(["x\n"]), json!(["édit"])] {
      let err = rule("permission.before", "block", json!({"tools":tools})).unwrap_err();
      assert!(err.contains("decisions[0]") && err.contains("when.tools"), "{err}");
    }
  }

  #[test]
  fn relay_results_filter_duty_and_files_and_never_use_local_env_for_remote_projects() {
    let ctx =
      Eligibility { event: Event::AfterRelay, agent: "codex", files: &["lib.rs".into()], duty: Some("reviewer"), tools: &[], local: false };
    let r = rule("relay.after", "context", json!({"duties":["reviewer"], "paths":["**/*.rs"]})).unwrap();
    assert!(r.eligible(&ctx));
    assert!(!r.eligible(&Eligibility { files: &[], ..ctx }));
    assert!(!r.eligible(&Eligibility { duty: Some("executor"), ..ctx }));
    let local = rule("afterRelay", "block", json!({"env_present":["ACPIRA_DECISION_HOOKS"]})).unwrap();
    assert!(!local.eligible(&ctx));
    assert!(rule("compact.before", "context", json!({"envPresent":["PATH"]})).is_err());
  }

  #[test]
  fn unknown_predicates_skip_the_whole_rule() {
    let mut unknown = vec![];
    let values = vec![json!({"id":"p", "on":"permission", "question":"q", "action":"block", "message":"m", "when":{"tool":["Read"]}})];
    assert!(parse(values, &mut unknown).unwrap().is_empty());
    assert_eq!(unknown, ["decisions[0].when.tool"]);
  }

  #[test]
  fn parses_and_filters_legacy_hook_events() {
    let mut unknown = vec![];
    let rules = parse(
      vec![
        json!({"id":"p1","on":"beforePrompt","question":"needs design?","action":"context","message":"check docs","when":{"once":true}}),
        json!({"id":"e1","on":"beforeEdit","question":"unsafe migration?","action":"block","message":"stop migration","when":{"paths":["migrations/**"]}}),
        json!({"id":"r1","on":"beforeRelay","question":"micromanaging?","action":"context","message":"loosen brief","when":{"duties":["peer"],"once":true}}),
        json!({"id":"a1","on":"afterTurn","question":"skipped tests?","action":"block","message":"run tests","when":{"paths":["src/**"]}}),
      ],
      &mut unknown,
    )
    .unwrap();
    assert!(unknown.is_empty(), "{unknown:?}");
    assert_eq!(rules.len(), 4);
    let edit =
      Eligibility { event: Event::BeforeEdit, agent: "codex", files: &["migrations/001.sql".into()], duty: None, tools: &[], local: true };
    assert!(rules[1].eligible(&edit));
    assert!(!rules[1].eligible(&Eligibility { files: &["src/lib.rs".into()], ..edit }));
    let relay = Eligibility { event: Event::BeforeRelay, agent: "antigravity", files: &[], duty: Some("peer"), tools: &[], local: true };
    assert!(rules[2].eligible(&relay));
    assert!(!rules[2].eligible(&Eligibility { duty: Some("guided"), ..relay }));
  }

  #[test]
  fn rejects_mismatched_predicates_and_actions_per_event() {
    let mut unknown = vec![];
    // beforeEdit cannot inject context or set once or duties
    assert!(parse(vec![json!({"id":"e","on":"beforeEdit","question":"q","action":"context","message":"m"})], &mut unknown).is_err());
    assert!(
      parse(vec![json!({"id":"e","on":"beforeEdit","question":"q","action":"block","message":"m","when":{"once":true}})], &mut unknown)
        .is_err()
    );
    // beforeRelay cannot take paths or unknown duty names
    assert!(
      parse(
        vec![json!({"id":"r","on":"beforeRelay","question":"q","action":"context","message":"m","when":{"paths":["src/**"]}})],
        &mut unknown
      )
      .is_err()
    );
    assert!(
      parse(
        vec![json!({"id":"r","on":"beforeRelay","question":"q","action":"context","message":"m","when":{"duties":["wizard"]}})],
        &mut unknown
      )
      .is_err()
    );
    // beforePrompt cannot take duties
    assert!(
      parse(
        vec![json!({"id":"p","on":"beforePrompt","question":"q","action":"context","message":"m","when":{"duties":["peer"]}})],
        &mut unknown
      )
      .is_err()
    );
  }
}
