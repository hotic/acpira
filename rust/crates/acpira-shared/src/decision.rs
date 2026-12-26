//! Decision settings contain no credentials. Each caller supplies only state and named questions.
use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};

pub const MAX_QUESTIONS: usize = 32;
pub const MAX_INSTRUCTIONS: usize = 2048;
pub const MAX_STATE: usize = 16 * 1024;
pub const MAX_TIMEOUT_MS: u64 = 15000;
pub const DEFAULT_TIMEOUT_MS: u64 = 3000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecisionProtocol { Systemone, GeminiDecisions }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionOption {
  pub provider: String,
  pub protocol: DecisionProtocol,
  pub id: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionEndpoint {
  pub protocol: DecisionProtocol,
  pub model: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub via: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub base_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SkillRoutingConfig {
  pub enabled: bool,
  pub threshold: f64,
  pub max_skills: usize,
  pub disabled_skills: Vec<String>,
}
impl Default for SkillRoutingConfig {
  // Workspace beforePrompt rules still reserve batch slots first; allow skills to fill remaining slots up to the
  // batch cap so alphabetically late skills (such as ui-craft / ui-pick) are not truncated prematurely.
  fn default() -> Self { Self { enabled: true, threshold: 0.55, max_skills: MAX_QUESTIONS, disabled_skills: vec![] } }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DecisionModelConfig {
  pub enabled: bool,
  pub primary: Option<DecisionEndpoint>,
  pub fallback: Option<DecisionEndpoint>,
  pub allow_hooks: bool,
  pub skill_routing: Option<SkillRoutingConfig>,
}
impl Default for DecisionModelConfig {
  fn default() -> Self {
    Self { enabled: false, primary: None, fallback: None, allow_hooks: true, skill_routing: None }
  }
}
impl DecisionModelConfig {
  pub fn validate(&self) -> Result<(), DecisionError> {
    for e in self.primary.iter().chain(&self.fallback) {
      if e.model.trim().is_empty() || !matches!((&e.via, &e.base_url), (Some(s), None) | (None, Some(s)) if !s.trim().is_empty()) { return Err(DecisionError::Misconfigured); }
    }
    if self.skill_routing.as_ref().is_some_and(|s| !(0.05..=0.99).contains(&s.threshold) || s.max_skills > MAX_QUESTIONS) { return Err(DecisionError::Misconfigured); }
    Ok(())
  }
}

pub type Scores = BTreeMap<String, f64>;
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionRequest {
  pub state: String,
  pub questions: BTreeMap<String, String>,
  #[serde(default)]
  pub timeout_ms: Option<u64>,
}
impl DecisionRequest {
  pub fn validate(&self) -> Result<(), DecisionError> {
    if self.questions.is_empty() || self.questions.len() > MAX_QUESTIONS || self.timeout_ms.is_some_and(|n| !(1..=MAX_TIMEOUT_MS).contains(&n))
      || self.questions.iter().any(|(k,v)| k.trim().is_empty() || k.len() > 128 || v.trim().is_empty() || v.len() > MAX_INSTRUCTIONS) { return Err(DecisionError::Misconfigured); }
    Ok(())
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionError { Disabled, Misconfigured, Unauthorized, Timeout, Transport, PartialResponse, Protocol }
impl std::fmt::Display for DecisionError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "decision: {self:?}") }
}
impl std::error::Error for DecisionError {}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::providers::ProvidersFile;
  use serde_json::json;
  #[test]
  fn decision_defaults_respect_explicit_opt_outs() {
    let off: DecisionModelConfig = serde_json::from_value(json!({})).unwrap();
    assert!(!off.enabled);
    let on: DecisionModelConfig = serde_json::from_value(json!({"enabled":true})).unwrap();
    assert!(on.allow_hooks && on.skill_routing.unwrap_or_default().enabled);
    let partial: DecisionModelConfig = serde_json::from_value(json!({"enabled":true,"skillRouting":{"maxSkills":3}})).unwrap();
    let routing = partial.skill_routing.unwrap();
    assert!(routing.enabled);
    assert_eq!(routing.max_skills, 3);
    let configured: DecisionModelConfig = serde_json::from_value(json!({"enabled":true,"allowHooks":false,"skillRouting":{"enabled":false,"threshold":0.8,"disabledSkills":["example"]}})).unwrap();
    assert!(!configured.allow_hooks);
    let routing = configured.skill_routing.unwrap();
    assert!(!routing.enabled);
    assert_eq!(routing.threshold, 0.8);
    assert_eq!(routing.disabled_skills, ["example"]);
  }

  #[test]
  fn decision_is_opt_in_and_sources_are_exclusive() {
    let old = ProvidersFile::parse("{}").unwrap();
    assert!(serde_json::to_value(old).unwrap().get("decisionModel").is_none());
    let mut c: DecisionModelConfig = serde_json::from_value(json!({"skillRouting":{},"primary":{"protocol":"systemone","model":"m","via":"gw","baseUrl":"https://example.com"}})).unwrap();
    assert!(!c.enabled && c.allow_hooks);
    assert_eq!(c.skill_routing, Some(SkillRoutingConfig::default()));
    assert_eq!(c.validate(), Err(DecisionError::Misconfigured));
    c.primary.as_mut().unwrap().base_url = None;
    assert!(c.validate().is_ok());
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(serde_json::from_value::<DecisionModelConfig>(v).unwrap(), c);
  }
}
