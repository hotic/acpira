//! codex-acp's effort select comes from app-server model/list, which omits model_messages. Check the
//! same engine's native catalog for the turn budget too: 0.176.1 accepts the pick but drops the deadline.

use std::collections::BTreeSet;
use std::time::Duration;

use acpira_shared::transcript::ConfigControl;
use semver::Version;
use serde_json::Value;

use crate::acp::transport::process::CodexRuntime;
use crate::acp::vendors::Vendor;

pub(crate) const EFFORT: &str = "reasoning_effort";
pub(crate) const LEVEL: &str = "persistent";
const FIRST_VERIFIED: Version = Version::new(0, 177, 1);

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Catalog(BTreeSet<String>);

impl Catalog {
  /// Read after session/new or resume: model/list may just have refreshed a cold account's cache.
  /// A static model_catalog_json replaces discovery. Never send a second HTTP request with the login.
  pub async fn read(runtime: Option<&CodexRuntime>) -> Self {
    let Some(runtime) = runtime.filter(|r| r.version >= FIRST_VERIFIED).cloned() else { return Self::default() };
    crate::util::blocking_within(Duration::from_secs(2), move || {
      let config = std::fs::read_to_string(runtime.home.join("config.toml")).unwrap_or_default();
      let config = config.parse::<toml::Table>().ok()?;
      let file = config.get("model_catalog_json").and_then(toml::Value::as_str);
      let path = runtime.home.join(file.unwrap_or("models_cache.json"));
      let meta = std::fs::metadata(&path).ok()?;
      if !meta.is_file() || meta.len() > 64 * 1024 * 1024 {
        return None;
      }
      let raw = std::fs::read(path).ok()?;
      let catalog: Value = serde_json::from_slice(&raw).ok()?;
      if file.is_none() && catalog.get("client_version")?.as_str()? != runtime.version.to_string() {
        return None;
      }
      Some(Self::parse(&catalog))
    })
    .await.flatten().unwrap_or_default()
  }

  fn parse(catalog: &Value) -> Self {
    let models = catalog.get("models").and_then(Value::as_array).into_iter().flatten();
    Self(models.filter_map(|m| {
      let levels = m.get("supported_reasoning_levels")?.as_array()?;
      let messages = m.get("model_messages")?;
      let budget = messages.get("persistent_turn_budget")?;
      let seconds = u32::try_from(budget.get("budget_seconds")?.as_u64()?).ok()?;
      let valid = levels.iter().any(|l| l.get("effort").and_then(Value::as_str) == Some(LEVEL))
        && !messages.get("persistent_instructions")?.as_str()?.trim().is_empty()
        && !budget.get("instructions")?.as_str()?.trim().is_empty()
        && budget.get("deadline_template")?.as_str()?.contains("{{ deadline }}")
        && seconds > 0;
      if valid { Some(m.get("slug")?.as_str()?.to_owned()) } else { None }
    }).collect())
  }

  /// Intersect, never synthesize. A model name, another account's learned shape or the OpenAI `data` list
  /// cannot grant the option. Preserve currentValue for restore and for detecting an invalid native default.
  pub fn restrict(&self, options: &mut [ConfigControl]) {
    let model = options.iter().find(|c| c.id == "model");
    let supported = model.is_some_and(|m| m.value.as_ref().is_some_and(|id| {
      self.0.contains(id) && m.options.iter().any(|o| &o.id == id)
    }));
    if !supported {
      hide(options);
    }
  }
}

fn hide(options: &mut [ConfigControl]) {
  if let Some(c) = options.iter_mut().find(|c| c.id == EFFORT) {
    c.options.retain(|o| o.id != LEVEL);
  }
}

pub(crate) fn hide_cached(vendor: Vendor, options: &mut [ConfigControl]) {
  if vendor == Vendor::Codex {
    hide(options);
  }
}

pub(crate) fn requested(vendor: Vendor, id: &str, value: &str) -> bool {
  vendor == Vendor::Codex && id == EFFORT && value == LEVEL
}

pub(crate) fn confirmed(options: &[ConfigControl]) -> bool {
  options.iter().any(|c| c.id == EFFORT && c.value.as_deref() == Some(LEVEL) && c.options.iter().any(|o| o.id == LEVEL))
}

pub(crate) fn unavailable() -> String {
  crate::i18n::tp("history.optionUnavailable", &[("name", "Codex Persistent")])
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn model() -> Value {
    json!({
      "slug": "gpt-6.3-astra", "supported_reasoning_levels": [{ "effort": "persistent" }],
      "model_messages": {
        "persistent_instructions": "Long task",
        "persistent_turn_budget": { "instructions": "Work", "budget_seconds": 86400, "deadline_template": "Until {{ deadline }}" }
      }
    })
  }

  #[test]
  fn data_entries_or_incomplete_budgets_never_grant_the_mode() {
    assert!(Catalog::parse(&json!({ "data": [model()] })).0.is_empty());
    for (path, invalid) in [
      ("/supported_reasoning_levels", json!([{"effort":"max"}])),
      ("/model_messages/persistent_instructions", Value::Null),
      ("/model_messages/persistent_turn_budget/budget_seconds", json!(0)),
      ("/model_messages/persistent_turn_budget/deadline_template", json!("no deadline")),
    ] {
      let mut entry = model();
      *entry.pointer_mut(path).unwrap() = invalid;
      assert!(Catalog::parse(&json!({ "models": [entry] })).0.is_empty(), "{path}");
    }
  }

  #[tokio::test]
  async fn native_cache_must_belong_to_the_running_version_and_static_catalog_wins() {
    let home = tempfile::tempdir().unwrap();
    let mut runtime = CodexRuntime { home: home.path().to_owned(), version: FIRST_VERIFIED };
    let path = runtime.home.join("models_cache.json");
    let cache = |version| json!({ "client_version": version, "models": [model()] }).to_string();
    std::fs::write(&path, cache("0.177.1")).unwrap();
    assert!(Catalog::read(Some(&runtime)).await.0.contains("gpt-6.3-astra"));
    runtime.version = Version::new(0, 177, 2);
    assert!(Catalog::read(Some(&runtime)).await.0.is_empty());
    std::fs::write(runtime.home.join("config.toml"), "model_catalog_json = 'static.json'").unwrap();
    std::fs::write(runtime.home.join("static.json"), json!({ "models": [model()] }).to_string()).unwrap();
    assert!(Catalog::read(Some(&runtime)).await.0.contains("gpt-6.3-astra"));
    runtime.version = Version::new(0, 176, 1);
    assert!(Catalog::read(Some(&runtime)).await.0.is_empty());
    assert!(Catalog::read(None).await.0.is_empty());
  }
}
