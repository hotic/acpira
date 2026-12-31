//! The CLI's options as a round sets them: the persona's model, effort and speed, and the mode a consult, a work
//! or a bypass round runs in

use serde_json::{Value, json};

use acpira_shared::composer_controls::{is_model_config_control, is_reasoning_select};
use acpira_shared::model_catalog::parse_level;
use acpira_shared::subagents::{RelayMode, SIDEKICK_ID, SubagentPersona};
use acpira_shared::transcript::{ConfigControl, ControlType, SessionControls};

use super::{BYPASS_MODES, MODE_KEYS, MODEL_KEYS, READ_ONLY_MODES};
use crate::acp::session::Core;
use crate::acp::transcript::normalize::{apply_config_options, config_option_set_value};
use crate::acp::transport::process::AgentProcess;

/// The config option whose id is one of `keys`, else the first whose category is: fx 0.0.18 files its `provider` select
/// under the `model` category ahead of `model` itself
fn find_option<'a>(options: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
  let list = options?.as_array()?;
  let by = |field: &str| list.iter().find(|o| o.get(field).and_then(Value::as_str).is_some_and(|v| keys.contains(&v)));
  by("id").or_else(|| by("category"))
}

/// A select's `(value, name)` pairs; grouped selects nest their values one level down
fn option_values(o: &Value) -> Vec<(String, String)> {
  let mut values = vec![];
  for v in o.get("options").and_then(Value::as_array).into_iter().flatten() {
    let inner = v.get("options").and_then(Value::as_array);
    for x in inner.map(|l| l.iter().collect::<Vec<_>>()).unwrap_or_else(|| vec![v]) {
      if let Some(val) = x.get("value").and_then(Value::as_str) {
        values.push((val.to_owned(), x.get("name").and_then(Value::as_str).unwrap_or(val).to_owned()));
      }
    }
  }
  values
}

/// `(config id, chosen value)` for a select whose category or id is one of `keys`, matching `want` by value or name
pub(super) fn pick_option(options: Option<&Value>, keys: &[&str], want: &str) -> Option<(String, String)> {
  let o = find_option(options, keys)?;
  let id = o.get("id").and_then(Value::as_str).unwrap_or("");
  let want = want.trim().to_lowercase();
  let values = option_values(o);
  let exact = values.iter().find(|(v, n)| v.to_lowercase() == want || n.to_lowercase() == want);
  let loose = || values.iter().find(|(v, n)| v.to_lowercase().contains(&want) || n.to_lowercase().contains(&want));
  exact.or_else(loose).map(|(v, _)| (id.to_owned(), v.clone()))
}

/// The CLI's reasoning-effort select, recognised the way the composer recognises it (`is_reasoning_select`)
fn find_effort(options: Option<&Value>) -> Option<&Value> {
  options?.as_array()?.iter().find(|o| {
    is_reasoning_select(o.get("id").and_then(Value::as_str).unwrap_or(""), o.get("category").and_then(Value::as_str))
  })
}

/// `(config id, chosen value)` for the persona's effort: its value or name as stored, else the option on the same level
/// (`Thinking: high` for `high`). Never one whose name merely contains it: a stored `high` on a model offering low /
/// medium / xhigh is not offered, so the CLI's default applies and the round says so, rather than running at xhigh
pub(super) fn pick_effort(options: Option<&Value>, want: &str) -> Option<(String, String)> {
  let o = find_effort(options)?;
  let id = o.get("id").and_then(Value::as_str).unwrap_or("");
  let values = option_values(o);
  let lower = want.trim().to_lowercase();
  let exact = values.iter().find(|(v, n)| v.to_lowercase() == lower || n.to_lowercase() == lower);
  let same_level = || {
    let level = parse_level(want)?;
    values.iter().find(|(v, n)| parse_level(v).or_else(|| parse_level(n)) == Some(level))
  };
  exact.or_else(same_level).map(|(v, _)| (id.to_owned(), v.clone()))
}

/// The display name of a select's current value
pub(super) fn current_name(options: Option<&Value>, keys: &[&str]) -> Option<String> {
  value_name(find_option(options, keys)?)
}

fn value_name(o: &Value) -> Option<String> {
  let cur = o.get("currentValue").and_then(Value::as_str)?;
  Some(option_values(o).into_iter().find(|(v, _)| v == cur).map(|(_, n)| n).unwrap_or_else(|| cur.to_owned()))
}

/// The session's mode ids: the `modes` list, else the values of a `mode` select
pub(super) fn mode_ids(opened: &Value) -> Vec<String> {
  let listed: Vec<String> = opened
    .pointer("/modes/availableModes")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned))
    .collect();
  if !listed.is_empty() {
    return listed;
  }
  find_option(opened.get("configOptions"), &MODE_KEYS).map(|o| option_values(o).into_iter().map(|(v, _)| v).collect()).unwrap_or_default()
}

pub(super) fn current_mode(opened: &Value) -> Option<String> {
  opened
    .pointer("/modes/currentModeId")
    .and_then(Value::as_str)
    .map(str::to_owned)
    .or_else(|| find_option(opened.get("configOptions"), &MODE_KEYS).and_then(|o| o.get("currentValue")).and_then(Value::as_str).map(str::to_owned))
}

fn is_read_only(agent: &str, mode: &str) -> bool {
  super::is_read_only_mode(agent, mode)
}

/// The session's full-access mode ids: a known id, or one whose `_meta.kind` is `full_access` (in the `modes` list or
/// among the values of a `mode` select)
/// Whether the CLI is still in a full-access mode although the round asked for less
pub(super) fn stuck_in_bypass(opened: &Value, mode: RelayMode) -> bool {
  mode != RelayMode::Bypass && current_mode(opened).is_some_and(|c| bypass_modes(opened).contains(&c))
}

/// A sidekick round that may only read, in a CLI without a read-only mode. The sidekick takes the root's access as it
/// is (`host-agents.md`), so where another persona's consult goes on with a note, this round is not sent: it would hold
/// more than the root does
pub(super) fn sidekick_unbound(opened: &Value, persona: &SubagentPersona, protocol: &str, mode: RelayMode) -> Option<anyhow::Error> {
  let unbound = persona.id == acpira_shared::subagents::SIDEKICK_ID && mode == RelayMode::Consult && !mode_ids(opened).iter().any(|m| is_read_only(protocol, m));
  unbound.then(|| {
    anyhow::anyhow!(
      "This session is in a read-only mode, and the sidekick's CLI ({}) has no read-only mode to follow it in, so the round was not sent. Do this step yourself, or ask the user to leave the read-only mode.",
      persona.agent
    )
  })
}

pub(super) fn bypass_modes(opened: &Value) -> Vec<String> {
  let full = |m: &Value| {
    m.pointer("/_meta/kind").or_else(|| m.pointer("/_meta/jetbrains/air/kind")).and_then(Value::as_str) == Some("full_access")
  };
  let mut marked: Vec<String> = vec![];
  for m in opened.pointer("/modes/availableModes").and_then(Value::as_array).into_iter().flatten() {
    if full(m)
      && let Some(id) = m.get("id").and_then(Value::as_str)
    {
      marked.push(id.to_owned());
    }
  }
  if let Some(o) = find_option(opened.get("configOptions"), &MODE_KEYS) {
    for v in o.get("options").and_then(Value::as_array).into_iter().flatten() {
      for x in v.get("options").and_then(Value::as_array).map(|l| l.iter().collect::<Vec<_>>()).unwrap_or_else(|| vec![v]) {
        if full(x)
          && let Some(val) = x.get("value").and_then(Value::as_str)
        {
          marked.push(val.to_owned());
        }
      }
    }
  }
  mode_ids(opened).into_iter().filter(|m| BYPASS_MODES.contains(&m.as_str()) || marked.contains(m)).collect()
}

/// One `session/set_config_option`; the answer's option list (model-dependent effort values) replaces the known one
async fn set_config(proc: &AgentProcess, sid: &str, opened: &mut Value, id: &str, value: &str) -> std::result::Result<(), String> {
  set_config_fields(proc, sid, opened, id, config_option_set_value(None, value)).await
}

async fn set_config_fields(proc: &AgentProcess, sid: &str, opened: &mut Value, id: &str, fields: serde_json::Map<String, Value>) -> std::result::Result<(), String> {
  let mut params = json!({ "sessionId": sid, "configId": id });
  for (key, value) in fields {
    params[key] = value;
  }
  let value = params["value"].clone();
  let r = proc.request("session/set_config_option", params).await.map_err(|e| e.to_string())?;
  if !opened.is_object() {
    *opened = json!({});
  }
  match r.get("configOptions") {
    Some(list) if list.is_array() => opened["configOptions"] = list.clone(),
    _ => {
      if let Some(o) = opened.get_mut("configOptions").and_then(Value::as_array_mut).and_then(|l| l.iter_mut().find(|o| o.get("id").and_then(Value::as_str) == Some(id))) {
        o["currentValue"] = value;
      }
    }
  }
  Ok(())
}

/// The mode a round runs in. A persona with a fixed access (consult, work, bypass) runs in it whatever the call asks:
/// the setting is the user's, and a caller asking for a consult must not bring approval cards back to a bypass persona.
/// Only an inherit persona leaves it to the caller: the call's mode overrides it either way (a caller in plan mode may
/// hand out work, one in work mode may ask for bypass), and without one it takes the caller's own access this round
pub(super) fn round_mode(persona: RelayMode, asked: Option<&str>, caller: impl FnOnce() -> RelayMode) -> RelayMode {
  if persona != RelayMode::Inherit {
    return persona;
  }
  match asked {
    Some("consult") => RelayMode::Consult,
    Some("work") => RelayMode::Work,
    Some("bypass") => RelayMode::Bypass,
    _ => caller(),
  }
}

/// The caller's current access, for an inherit persona: a summoned caller's own round mode; the root's mode by id (a
/// read-only one of `agent`, the root's CLI, a full-access one by id or `_meta.kind`, yolo included) — anything else, or
/// no mode at all, is work
pub(super) fn caller_access(c: &Core, agent: &str, caller: Option<&str>) -> RelayMode {
  if let Some(th) = caller {
    return c.tree.relay_latest(th).map(|r| r.harness.mode).filter(|m| *m != RelayMode::Inherit).unwrap_or(RelayMode::Consult);
  }
  let controls = &c.state.controls;
  if c.perms.auto_approve || crate::acp::session::controls::in_full_access(controls) || crate::acp::session::AcpSession::access_native_full(c) {
    RelayMode::Bypass
  } else if controls.mode_id.as_deref().is_some_and(|m| is_read_only(agent, m)) {
    RelayMode::Consult
  } else {
    RelayMode::Work
  }
}

/// The model and reasoning effort the session runs, by their option names
pub(super) fn running_controls(opened: &Value) -> (Option<String>, Option<String>) {
  (current_name(opened.get("configOptions"), &MODEL_KEYS), find_effort(opened.get("configOptions")).and_then(value_name))
}

/// A pinned built-in model or sidekick pick includes its source. A matching name cannot stand in.
async fn set_required_model(proc: &AgentProcess, sid: &str, opened: &mut Value, persona: &SubagentPersona, pick: &str, from: Option<&str>) -> anyhow::Result<()> {
  let context = || format!("{} could not use model {pick:?} in {}. No replacement model was run. Pick a model from this session's sources.", persona.name, persona.agent);
  let model = find_option(opened.get("configOptions"), &MODEL_KEYS).ok_or_else(|| anyhow::anyhow!("{} The CLI did not offer a model picker.", context()))?;
  let builtin = persona.agent == crate::acp::agents::registry::SELF_AGENT_ID;
  // An external CLI can echo an unknown config value without using it. Require an exact advertised option.
  if !builtin && !option_values(model).iter().any(|(id, _)| id == pick) {
    anyhow::bail!("{} The CLI does not offer this model.", context());
  }
  // A reused built-in child can still hold the previous sender's settings. Its setter validates the exact id.
  if builtin || model["currentValue"].as_str() != Some(pick) {
    let mut params = json!({ "sessionId": sid, "configId": model["id"], "value": pick });
    if builtin {
      params["_meta"][acpira_agent::acp::CLIENT_SETTINGS_META] = json!(from);
    }
    let result = proc.request("session/set_config_option", params).await.map_err(|e| anyhow::anyhow!("{} {e}", context()))?;
    let confirmed = find_option(result.get("configOptions"), &MODEL_KEYS).and_then(|o| o["currentValue"].as_str());
    if confirmed != Some(pick) {
      anyhow::bail!("{} The CLI did not confirm the requested model.", context());
    }
    opened["configOptions"] = result["configOptions"].clone();
  }
  Ok(())
}

/// Set the model first, then effort and speed against its options.
pub(super) async fn relay_controls(proc: &AgentProcess, sid: &str, opened: &mut Value, round: &super::Round, notes: &mut Vec<String>) -> anyhow::Result<()> {
  let persona = &round.persona;
  // Persistent budgets are per root turn. Never reinterpret a stale persona pick as ordinary effort.
  if persona.agent == "codex" && persona.effort.as_deref().is_some_and(|e| e.trim().eq_ignore_ascii_case("persistent")) {
    anyhow::bail!(crate::acp::vendors::codex_persistent::unavailable());
  }
  if let Some(m) = &persona.model {
    if persona.id == SIDEKICK_ID || persona.agent == crate::acp::agents::registry::SELF_AGENT_ID {
      set_required_model(proc, sid, opened, persona, m, round.settings_from.as_deref()).await?;
    } else {
      match pick_option(opened.get("configOptions"), &MODEL_KEYS, m) {
        Some((id, value)) => {
          if let Err(e) = set_config(proc, sid, opened, &id, &value).await {
            notes.push(format!("model {m:?} was refused ({e}); the CLI's default model runs"));
          }
        }
        // A model added while the thread lives may be absent from the last list; try its stored value directly.
        None => {
          let select = find_option(opened.get("configOptions"), &MODEL_KEYS).and_then(|o| o.get("id").and_then(Value::as_str)).map(str::to_owned);
          let set = match select {
            Some(id) => set_config(proc, sid, opened, &id, m).await.is_ok(),
            None => false,
          };
          if !set {
            notes.push(format!("{} offers no model matching {m:?}; the model it was on runs", persona.agent));
          }
        }
      }
    }
  }
  if let Some(e) = &persona.effort {
    match pick_effort(opened.get("configOptions"), e) {
      Some((id, value)) => {
        if let Err(err) = set_config(proc, sid, opened, &id, &value).await {
          notes.push(format!("reasoning effort {e:?} was refused ({err})"));
        }
      }
      None => notes.push(format!("{} offers no reasoning effort {e:?} for this model; its default applies", persona.agent)),
    }
  }
  // A roster persona with no speed saved uses Off. An implicit sidekick with no tier still leaves the CLI alone.
  let default = (persona.id != acpira_shared::subagents::SIDEKICK_ID).then_some("standard");
  if let Some(tier) = persona.fast.as_deref().or(default) {
    let options = opened.get("configOptions");
    match fast_pick(options, tier) {
      Some((id, fields)) => {
        let current = find_option(options, &[&id]).and_then(|o| o.get("currentValue"));
        if current != fields.get("value")
          && let Err(e) = set_config_fields(proc, sid, opened, &id, fields).await
        {
          notes.push(format!("Fast was refused ({e})"));
        }
      }
      None if tier != "standard" => notes.push(format!("{} offers no {tier:?} speed setting for this model; its current speed applies", persona.agent)),
      None => {}
    }
  }
  Ok(())
}

/// A sidekick round's approval level: the caller's, set on the child's own `approval` select (both are the built-in
/// agent) before every round, so it asks exactly where its caller would
pub(super) async fn relay_approval(proc: &AgentProcess, sid: &str, opened: &mut Value, level: Option<&str>, notes: &mut Vec<String>) {
  let Some(level) = level else { return };
  let id = acpira_agent::acp::APPROVAL;
  let current = opened.get("configOptions").and_then(Value::as_array).and_then(|l| l.iter().find(|o| o.get("id").and_then(Value::as_str) == Some(id)));
  let Some(current) = current.map(|o| o.get("currentValue").and_then(Value::as_str).unwrap_or_default()) else { return };
  if current != level
    && let Err(e) = set_config(proc, sid, opened, id, level).await
  {
    notes.push(format!("approval level {level:?} was refused ({e})"));
  }
}

/// Resolve speed against the controls the CLI actually offers, with the same Fast shapes as the composer.
fn fast_pick(options: Option<&Value>, tier: &str) -> Option<(String, serde_json::Map<String, Value>)> {
  let mut controls = SessionControls::default();
  apply_config_options(&mut controls, options?.as_array()?);
  let (control, speed) = controls.options.iter().filter(|c| is_model_config_control(c))
    .filter_map(|c| fast_options(c).map(|speed| (c, speed)))
    // Prefer the boolean or two-tier toggle, as FamilyParams does when both shapes are present.
    .min_by_key(|(_, speed)| speed.ultra.is_some())?;
  let value = match tier {
    "standard" => speed.standard,
    "fast" => speed.fast?,
    "ultrafast" => speed.ultra?,
    _ => return None,
  };
  Some((control.id.clone(), config_option_set_value(Some(control), value)))
}

struct FastOptions<'a> {
  standard: &'a str,
  fast: Option<&'a str>,
  ultra: Option<&'a str>,
}

fn fast_options(control: &ConfigControl) -> Option<FastOptions<'_>> {
  if control.kind == Some(ControlType::Boolean) {
    let named = control.id.split(|ch: char| ch.is_whitespace() || ch == '-' || ch == '_').any(|part| part.eq_ignore_ascii_case("fast"))
      || control.name.eq_ignore_ascii_case("fast") || control.name.eq_ignore_ascii_case("fast mode");
    return named.then_some(FastOptions { standard: "false", fast: Some("true"), ultra: None });
  }
  let mut standard = None;
  let mut fast = None;
  let mut ultra = None;
  for option in &control.options {
    let id = option.id.as_str();
    match id {
      "standard" | "default" | "off" => { standard.get_or_insert(id); }
      "fast" | "priority" => { fast.get_or_insert(id); }
      "ultrafast" => ultra = Some(id),
      _ => return None,
    }
  }
  (fast.is_some() || ultra.is_some()).then_some(FastOptions { standard: standard?, fast, ultra })
}

/// The round's mode: a consult switches to the CLI's read-only mode where it has one; a bypass round to its full-access
/// mode where it has one (without one the host still answers its permission requests); a work round in a read-only or
/// full-access mode switches to the one the session opened in (or the first ordinary one), as does a consult in a
/// full-access mode on a CLI without a read-only one. Answers false when the CLI refused the switch, so the next round
/// tries again instead of taking the mode as set
pub(super) async fn relay_mode(proc: &AgentProcess, sid: &str, opened: &mut Value, start: Option<&str>, mode: RelayMode, agent: &str, notes: &mut Vec<String>) -> bool {
  let ids = mode_ids(opened);
  let bypass = bypass_modes(opened);
  let current = current_mode(opened);
  let ordinary = |m: &str| !is_read_only(agent, m) && !bypass.iter().any(|b| b == m);
  // The mode to leave a read-only or full-access one for
  let back = || start.filter(|s| ordinary(s)).map(str::to_owned).or_else(|| ids.iter().find(|m| ordinary(m)).cloned());
  let in_bypass = current.as_deref().is_some_and(|c| bypass.iter().any(|b| b == c));
  let want = match mode {
    RelayMode::Consult => match READ_ONLY_MODES.iter().find(|r| is_read_only(agent, r) && ids.iter().any(|m| m == *r)) {
      Some(m) => (*m).to_owned(),
      None => {
        notes.push(format!("{agent} has no read-only mode; it follows its own permission settings, so nothing stops a write"));
        match back().filter(|_| in_bypass) {
          Some(m) => m,
          None => return true,
        }
      }
    },
    RelayMode::Bypass => match bypass.first() {
      Some(m) if !in_bypass => m.clone(),
      _ => return true,
    },
    // Resolved before a round starts (`round_mode`); taken as work should one ever get here
    RelayMode::Work | RelayMode::Inherit => match current.as_deref() {
      Some(c) if !ordinary(c) => match back() {
        Some(m) => m,
        None => return true,
      },
      _ => return true,
    },
  };
  if current.as_deref() == Some(want.as_str()) {
    return true;
  }
  let listed = opened.pointer("/modes/availableModes").and_then(Value::as_array).is_some_and(|l| l.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(want.as_str())));
  let r = if listed {
    match proc.request("session/set_mode", json!({ "sessionId": sid, "modeId": want })).await {
      Ok(_) => {
        if let Some(m) = opened.get_mut("modes").filter(|m| m.is_object()) {
          m["currentModeId"] = Value::from(want.as_str());
        }
        Ok(())
      }
      Err(e) => Err(e.to_string()),
    }
  } else {
    let id = find_option(opened.get("configOptions"), &MODE_KEYS).and_then(|o| o.get("id")).and_then(Value::as_str).map(str::to_owned);
    match id {
      Some(id) => set_config(proc, sid, opened, &id, &want).await,
      None => return true,
    }
  };
  match r {
    Ok(()) => true,
    Err(e) => {
      notes.push(format!("switching {agent} to its {want} mode was refused ({e})"));
      false
    }
  }
}
