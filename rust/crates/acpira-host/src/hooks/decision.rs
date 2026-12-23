//! Declarative questions. Local predicates narrow what may leave the engine; an unknown predicate never widens a rule.
use std::collections::HashSet;
use acpira_shared::decision::MAX_INSTRUCTIONS;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Event { BeforePrompt, AfterTurn }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action { Context, Block }
#[derive(Default, Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct When {
  pub paths: Vec<String>, pub agents: Vec<String>, #[serde(alias = "env_present")] pub env_present: Vec<String>, pub once: bool,
}
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rule {
  pub id: String, pub on: Event, pub question: String, #[serde(default = "threshold")] pub threshold: f64,
  pub action: Action, pub message: String, #[serde(default)] pub when: When,
}
fn threshold() -> f64 { 0.55 }

fn path_pattern(p: &str) -> Result<regex::Regex, String> {
  if p.is_empty() || p.len()>256 || p.starts_with('/') || p.contains(['\\', ':']) || p.split('/').any(|s| s=="..") { return Err("invalid project-relative paths glob".into()); }
  let mut out=String::from("^"); let mut it=p.chars().peekable();
  while let Some(ch)=it.next() { match ch {
    '*' if it.next_if_eq(&'*').is_some() => if it.next_if_eq(&'/').is_some() {out.push_str("(?:.*/)?")} else {out.push_str(".*")},
    '*' => out.push_str("[^/]*"), '?' => out.push_str("[^/]"), c=>out.push_str(&regex::escape(&c.to_string())),
  }}
  out.push('$'); regex::Regex::new(&out).map_err(|_|"invalid paths glob".into())
}

impl Rule {
  pub fn eligible(&self, event: Event, agent: &str, files: &[String], local: bool)->bool {
    self.on==event && (self.when.agents.is_empty() || self.when.agents.iter().any(|a|a==agent))
      && self.when.env_present.iter().all(|k|local && std::env::var_os(k).is_some())
      && (self.when.paths.is_empty() || self.when.paths.iter().any(|p|path_pattern(p).is_ok_and(|re|files.iter().any(|f|re.is_match(f)))))
  }
}

pub(super) fn parse(values: Vec<Value>, unknown: &mut Vec<String>) -> Result<Vec<Rule>,String> {
  let mut rules=vec![]; let mut ids=HashSet::new();
  for (i,v) in values.into_iter().enumerate() {
    let before=unknown.len();
    for (obj,allowed,section) in [(&v, &["id","on","question","threshold","action","message","when"][..], ""),(&v["when"], &["paths","agents","envPresent","env_present","once"][..], ".when")] {
      if let Some(obj)=obj.as_object(){unknown.extend(obj.keys().filter(|k|!allowed.contains(&k.as_str())).map(|k|format!("decisions[{i}]{section}.{k}")));}
    }
    if before!=unknown.len(){continue;}
    let r:Rule=serde_json::from_value(v).map_err(|e|format!("decisions[{i}]: {e}"))?;
    if r.id.is_empty() || r.id.len()>64 || !r.id.bytes().all(|b|b.is_ascii_alphanumeric() || b"._-".contains(&b)) || !ids.insert(r.id.clone())
      || r.question.trim().is_empty() || r.question.len()>MAX_INSTRUCTIONS || r.message.trim().is_empty() || r.message.len()>4096
      || !(0.05..=0.99).contains(&r.threshold) || (r.on==Event::AfterTurn && (r.action==Action::Context || r.when.once))
      || (r.on==Event::BeforePrompt && !r.when.paths.is_empty()) || r.when.paths.len()>32
      || r.when.env_present.iter().any(|k|!matches!(k.as_str(),"CI"|"ACPIRA_DECISION_HOOKS")) {return Err(format!("decisions[{i}]: invalid rule"));}
    for glob in &r.when.paths { path_pattern(glob)?; }
    rules.push(r);
  }
  Ok(rules)
}
