//! Modes and config options of a session: wire requests,
//! the optimistic pick overlay, effort preservation across model switches, and replaying remembered choices

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use acpira_shared::composer_controls::{is_model_config_control, is_reasoning_control, thought_correction};
use acpira_shared::models::parse_fusion_name;
use acpira_shared::model_shapes::{ModelShapes, is_model_control, offered_model, shape_for};
use acpira_shared::turn_settings::{capture_turn_settings, controls_for_turn};
use acpira_shared::transcript::*;

use crate::acp::probe::model_sources::refine_controls;
use crate::acp::transcript::normalize::{apply_config_options, config_option_set_value, init_controls};
use crate::acp::transport::rpc::BoxFuture;
use crate::acp::session::ultracode::UltraPick;
use crate::acp::session::{AcpSession, Core};
use crate::acp::transport::process::AgentProcess;
use crate::acp::vendors::{Vendor, claude_ultracode, codex_persistent};
use crate::i18n::{t, t_or, tp};

/// Bound control switches (`session/set_config_option`, `session/set_model`, `session/set_mode`): agents like Hermes
/// run synchronous network probes inside model switches, and an unanswered switch would hold `pick_lock` / `picks.values`
/// / `adopt_pending` forever and park every subsequent prompt in Working.
const CONTROL_WAIT: Duration = Duration::from_secs(45);

/// Retry delays for refreshing Antigravity controls after a transient startup model-catalog failure (`agy acp` 1.5.30
/// caches a failed `loadCodeAssist` / `fetchAvailableModels` for ~10 s and never pushes `config_option_update` once it
/// recovers).
const MISSING_CONTROLS_RETRY: [Duration; 4] = [
  Duration::from_secs(12),
  Duration::from_secs(20),
  Duration::from_secs(30),
  Duration::from_secs(60),
];

/// Whether `options` holds a model select with at least one model choice.
pub(crate) fn has_model_control(options: &[ConfigControl]) -> bool {
  options.iter().any(|c| is_model_control(c) && !c.options.is_empty())
}

/// Whether raw ACP `configOptions` carries a non-empty model select (`category == "model"` or uncategorized `id == "model"`).
pub(crate) fn wire_has_model_option(config_options: Option<&Value>) -> bool {
  config_options.and_then(Value::as_array).is_some_and(|opts| {
    opts.iter().any(|o| {
      let select = o.get("type").and_then(Value::as_str) == Some("select");
      let cat = o.get("category").and_then(Value::as_str);
      let is_model = cat == Some("model") || (cat.is_none() && o.get("id").and_then(Value::as_str) == Some("model"));
      let has_choices = o.get("options").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
      select && is_model && has_choices
    })
  })
}

/// A foreign copy's promotion that stopped before Ready (sign-in, a missing CLI): what its standby keeps showing, and
/// the prompts the next promotion sends (`SessionManager::promote_copy_with`)
#[derive(Clone)]
pub(crate) struct StalledStart {
  pub status: SessionStatus,
  pub error: Option<String>,
  pub auth_methods: Option<Vec<AuthMethodInfo>>,
  pub queue: Vec<crate::acp::session::queue::QueuedEntry>,
}

/// pi-acp 0.0.33 advertises its thinking levels twice, as modes and as the thought_level select: such modes select nothing
/// of their own, whichever agent definition launched the adapter
pub(crate) fn modes_mirror_reasoning(controls: &SessionControls) -> bool {
  fn ids(options: &[SessionOption]) -> HashSet<&str> {
    options.iter().map(|o| o.id.as_str()).collect()
  }
  !controls.modes.is_empty() && controls.options.iter().any(|c| is_reasoning_control(c) && ids(&c.options) == ids(&controls.modes))
}

/// Whether mode `id` grants full access: a known bypass mode id (`relay::BYPASS_MODES`) or one the agent marks
/// `full_access` (in `modes` or the mode select)
pub(crate) fn is_full_access(controls: &SessionControls, id: &str) -> bool {
  let select = controls.mode_config_id.as_deref().and_then(|cid| controls.options.iter().find(|o| o.id == cid)).map(|o| o.options.as_slice()).unwrap_or(&[]);
  crate::acp::session::relay::BYPASS_MODES.contains(&id) || controls.modes.iter().chain(select).any(|m| m.id == id && m.kind.as_deref() == Some("full_access"))
}

/// Whether the session is currently in a full-access mode
pub(crate) fn in_full_access(controls: &SessionControls) -> bool {
  controls.mode_id.as_deref().is_some_and(|id| is_full_access(controls, id))
}

impl AcpSession {
  /// A standby mirror has no peer yet; selections stay local until promotion.
  pub fn standby_pick(&self, config: Option<&str>, value: &str) -> Result<()> {
    let mut c = self.core.lock();
    if c.proc.is_some() {
      return Err(anyhow!(t("history.unavailable")));
    }
    match config {
      Some(id) => {
        let ctl = c.state.controls.options.iter_mut().find(|c| c.id == id).ok_or_else(|| anyhow!(t("history.unavailable")))?;
        ctl.value = Some(value.to_owned());
      }
      None => c.state.controls.mode_id = Some(value.to_owned()),
    }
    self.touch(&mut c);
    Ok(())
  }

  /// Commit ownership without inventing a user turn or unarchiving the session.
  pub fn mark_owned(&self) {
    self.core.lock().updated_at = crate::util::now_iso();
  }

  /// What a copy promotion that stopped before Ready hands back to its standby: the failure its view showed and the
  /// prompts it queued (taken out, so closing the session cannot drop them)
  pub(crate) fn take_stall(&self) -> StalledStart {
    let mut c = self.core.lock();
    StalledStart { status: c.status, error: c.error.clone(), auth_methods: c.auth_methods.clone(), queue: std::mem::take(&mut c.queue.entries) }
  }

  /// A standby copy standing in for a stalled promotion: shows its failure and queued prompts until the next promotion
  pub(crate) fn show_stall(&self, stall: &StalledStart) {
    let mut c = self.core.lock();
    c.status = stall.status;
    c.error = stall.error.clone();
    c.auth_methods = stall.auth_methods.clone();
    c.queue.entries = stall.queue.clone();
  }

  /// Prompts a stalled promotion left queued go back ahead of anything queued since, before the agent starts
  pub(crate) fn restore_queue(&self, entries: Vec<crate::acp::session::queue::QueuedEntry>) {
    if entries.is_empty() {
      return;
    }
    let mut c = self.core.lock();
    let later = std::mem::replace(&mut c.queue.entries, entries);
    c.queue.entries.extend(later);
    self.bump(&mut c);
  }

  /// Whether picking `value` grants full access: a mode when `config_id` is None or names the mode select, yolo, a
  /// known bypass mode or one the agent marks `full_access`; for another select, an option the agent marks so (the
  /// built-in agent's approval level). A plugin may not pick one (`plugins/host_api.rs`)
  pub fn grants_full_access(&self, config_id: Option<&str>, value: &str) -> bool {
    let c = self.core.lock();
    let controls = &c.state.controls;
    match config_id {
      Some(id) if controls.mode_config_id.as_deref() != Some(id) => controls
        .options
        .iter()
        .find(|o| o.id == id)
        .is_some_and(|o| o.options.iter().any(|m| m.id == value && m.kind.as_deref() == Some("full_access"))),
      _ => is_full_access(controls, value),
    }
  }

  /// Controls from a start response (session/new / resume / load, an edit's fresh peer). Protocol modes are dropped for an
  /// `ignoreModes` agent and when they only mirror the reasoning select; true when they were
  pub(crate) fn protocol_controls(&self, controls: &mut SessionControls, modes: Option<&Value>, config_options: Option<&Value>) -> bool {
    init_controls(controls, modes, config_options);
    if !self.def().ignore_modes && !modes_mirror_reasoning(controls) {
      return false;
    }
    controls.modes = vec![];
    controls.mode_id = None;
    controls.mode_config_id = None;
    true
  }

  /// A set_config_option answer is the full configOptions set; it is narrowed at once, so the effort restore and
  /// `sync_thought` below only ever pick values the view will offer. On Antigravity, an answer missing the model select
  /// means `agy`'s model catalog failed transiently and must not wipe existing model controls.
  fn adopt_config_response(&self, r: &Value) {
    let mut c = self.core.lock();
    let opts = r.get("configOptions");
    let has_model = wire_has_model_option(opts);
    if self.vendor == Vendor::Antigravity && !has_model {
      c.picks.controls_missing = true;
      if has_model_control(&c.state.controls.options) {
        return;
      }
    } else if has_model {
      c.picks.controls_missing = false;
    }
    apply_config_options(&mut c.state.controls, opts.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]));
    self.refine_controls(&mut c);
    c.controls_rev += 1;
    c.head_meta_rev += 1;
    c.cached_view = None;
  }

  pub(crate) async fn request_control(&self, proc: &AgentProcess, method: &str, params: Value) -> Result<Value> {
    match tokio::time::timeout(CONTROL_WAIT, proc.request(method, params)).await {
      Ok(answer) => answer.map_err(anyhow::Error::new),
      Err(_) => {
        let seconds = CONTROL_WAIT.as_secs();
        self.log(&format!("{method}: no answer within {seconds} s"));
        Err(anyhow!(tp("host.controlTimeout", &[("seconds", &seconds.to_string())])))
      }
    }
  }

  fn editing_guard(&self) -> Result<()> {
    if self.core.lock().phase.editing { Err(anyhow!(t("history.unavailable"))) } else { Ok(()) }
  }

  pub fn set_mode(self: &Arc<Self>, id: String) -> BoxFuture<Result<()>> {
    let me = self.clone();
    Box::pin(async move {
      me.editing_guard()?;
      let (proc, sid, mode_config, current) = {
        let c = me.core.lock();
        let Some(proc) = c.proc.clone() else { return Ok(()) };
        if c.status != SessionStatus::Ready {
          return Ok(());
        }
        (proc, c.acp_session_id.clone(), c.state.controls.mode_config_id.clone(), c.state.controls.mode_id.clone())
      };
      if me.remote_stand().is_some_and(|s| s.profile.gates.is_empty()) {
        let mut c = me.core.lock();
        let full = is_full_access(&c.state.controls, &id);
        c.perms.auto_approve = full;
        if full {
          c.state.controls.mode_id = Some(id);
          me.flush_permissions(&mut c);
          me.touch(&mut c);
          return Ok(());
        }
      }
      let levels = me.access_levels().filter(|_| !me.core.lock().access.offered.is_empty());
      if let Some(levels) = levels {
        // A split agent: the resting mode runs at the picked level, a working mode as itself (`access.rs`)
        let shown = crate::acp::session::access::shown_mode(&levels, &mut me.core.lock().access, &id);
        me.apply_access(&levels, shown).await?;
      } else if let Some(config_id) = mode_config {
        let r = me.request_control(&proc, "session/set_config_option", json!({ "sessionId": sid, "configId": config_id, "value": id })).await?;
        me.adopt_config_response(&r);
        me.sync_thought().await?;
      } else if me.synthetic_modes().is_some() {
        // yolo is host-side auto-approval: the CLI stays in default (pulled back first when coming from plan)
        let wire = if id == "yolo" { (current.as_deref() == Some("plan")).then(|| "default".to_owned()) } else { Some(id.clone()) };
        me.core.lock().perms.auto_approve = id == "yolo";
        if let Some(w) = wire {
          me.request_control(&proc, "session/set_mode", json!({ "sessionId": sid, "modeId": w })).await?;
        }
        me.core.lock().state.controls.mode_id = Some(id.clone());
      } else {
        me.request_control(&proc, "session/set_mode", json!({ "sessionId": sid, "modeId": id })).await?;
        me.core.lock().state.controls.mode_id = Some(id.clone());
      }
      let mut c = me.core.lock();
      if c.perms.auto_approve || in_full_access(&c.state.controls) || Self::access_native_full(&c) {
        me.flush_permissions(&mut c);
      }
      me.touch(&mut c);
      drop(c);
      // A running sidekick follows the root's access at once
      me.sync_sidekick_access();
      Ok(())
    })
  }

  /// Any configOption (model / reasoning level / boolean toggles); the response is the full configOptions set. On
  /// Claude, picking the host's Ultra level or leaving it switches ultracode instead (`session/ultracode.rs`): Ultra
  /// never reaches the wire as an effort value
  pub fn set_config(self: &Arc<Self>, config_id: String, value: String) -> BoxFuture<Result<()>> {
    let me = self.clone();
    Box::pin(async move {
      me.editing_guard()?;
      let pick = {
        let mut c = me.core.lock();
        me.ultracode_pick(&mut c, &config_id, &value)
      };
      // The approval level is part of the root's access, which a running sidekick follows at once
      let access = config_id == acpira_agent::acp::APPROVAL;
      let done = match pick {
        UltraPick::Wire => me.set_config_wire(config_id, value).await,
        UltraPick::Done => Ok(()),
        UltraPick::Target(wire) => me.set_config_wire(config_id, wire).await,
        UltraPick::Switch(on, level) => me.set_ultracode(on, level).await,
      };
      if access && done.is_ok() {
        me.sync_sidekick_access();
      }
      done
    })
  }

  /// set_config_option itself, with a value the agent offers. A model switch keeps the effort (Ultra too, as its wire
  /// target) when the new model has it, and leaves Ultra when the new model has no effort to map it to
  pub(crate) fn set_config_wire(self: &Arc<Self>, config_id: String, value: String) -> BoxFuture<Result<()>> {
    let me = self.clone();
    Box::pin(async move {
      me.editing_guard()?;
      // The host's own sidekick select (`host_sidekick.rs`) is not the agent's to set
      if me.host_sidekick_pick(&config_id, &value) {
        return Ok(());
      }
      // A split agent's approval select is the host's: the CLI hears of it as a mode (`access.rs`)
      if me.access_pick(&config_id, &value).await? {
        let mut c = me.core.lock();
        if c.perms.auto_approve || Self::access_native_full(&c) {
          me.flush_permissions(&mut c);
        }
        me.touch(&mut c);
        return Ok(());
      }
      let persistent = codex_persistent::requested(me.vendor, &config_id, &value);
      let (proc, sid, control, reasoning) = {
        let mut c = me.core.lock();
        if persistent {
          c.picks.persistent_required = true;
          if !c.state.controls.options.iter().any(|o| o.id == config_id && o.options.iter().any(|o| o.id == value)) {
            return Err(anyhow!(codex_persistent::unavailable()));
          }
        }
        let opts = &c.state.controls.options;
        let Some(control) = opts.iter().find(|o| o.id == config_id).cloned() else { return Ok(()) };
        // A queued click may name a level from the previous model's menu. Validate at execution, after the model's
        // response reshaped the controls, not only when the click first arrived.
        if !control.options.iter().any(|o| o.id == value) {
          return Ok(());
        }
        let Some(proc) = c.proc.clone() else { return Ok(()) };
        if c.status != SessionStatus::Ready {
          return Ok(());
        }
        let model = opts.iter().find(|o| o.id == config_id && o.category.as_deref() == Some("model"));
        let name_of =
          |v: Option<&String>| model.and_then(|m| m.options.iter().find(|o| Some(&o.id) == v)).map(|o| o.name.clone()).unwrap_or_default();
        let before = parse_fusion_name(&name_of(model.and_then(|m| m.value.as_ref())));
        let after = parse_fusion_name(&name_of(Some(&value)));
        // A user's model switch keeps the chosen effort when the new model offers it; while replaying remembered
        // controls only a sidekick-only Fusion change is preserved (adopt sets effort itself right after)
        let sidekick_only = match (&before, &after) {
          (Some(b), Some(a)) => {
            b.lead == a.lead && b.effort == a.effort && b.fast == a.fast && b.long == a.long && b.sidekick != a.sidekick
          }
          _ => false,
        };
        let keep = model.is_some() && (sidekick_only || !c.picks.adopting);
        let reasoning: Vec<(String, Option<String>)> =
          if keep { opts.iter().filter(|o| is_reasoning_control(o)).map(|o| (o.id.clone(), o.value.clone())).collect() } else { vec![] };
        (proc, c.acp_session_id.clone(), control, reasoning)
      };
      let mut params = json!({ "sessionId": sid, "configId": config_id });
      for (k, v) in config_option_set_value(Some(&control), &value) {
        params[k] = v;
      }
      // The model this request sets is the user's (or the host's) own: its echo is no swap of the agent's
      // (`droid_core.rs`). The answer's controls land before the count drops, so a late echo matches them
      let model_pick = control.category.as_deref() == Some("model");
      if model_pick {
        me.core.lock().droid_core.own_picks += 1;
      }
      let answer = me.request_control(&proc, "session/set_config_option", params).await;
      if let Ok(r) = &answer {
        me.adopt_config_response(r);
        if model_pick {
          let mut c = me.core.lock();
          if !c.picks.adopting && !c.picks.controls_missing {
            c.picks.pending_adopt = None;
          }
        }
      }
      if model_pick {
        let mut c = me.core.lock();
        c.droid_core.own_picks = c.droid_core.own_picks.saturating_sub(1);
      }
      answer?;
      if me.vendor == Vendor::Codex && (model_pick || config_id == codex_persistent::EFFORT) {
        let mut c = me.core.lock();
        let confirmed = codex_persistent::confirmed(&c.state.controls.options);
        if persistent && !confirmed {
          return Err(anyhow!(codex_persistent::unavailable()));
        }
        if !c.picks.adopting && c.state.controls.options.iter().any(|o| o.id == config_id && o.value.as_ref() == Some(&value)) {
          c.picks.persistent_required = confirmed;
        }
      }
      for (id, prev) in reasoning {
        let Some(prev) = prev else { continue };
        let restore = {
          let mut c = me.core.lock();
          me.wire_pick(&mut c, &id, &prev).filter(|(wire, current)| {
            current.as_ref() != Some(wire)
              && c.state.controls.options.iter().find(|o| o.id == id).is_some_and(|cur| cur.options.iter().any(|o| &o.id == wire))
          })
        };
        if let Some((wire, _)) = restore {
          me.set_config_wire(id, wire).await?;
        }
      }
      // A model without an effort to map Ultra to: ultracode goes off, the effort falls back like any narrowed-away value
      let leave_ultra = {
        let mut c = me.core.lock();
        control.category.as_deref() == Some("model")
          && c.ultracode.on
          && me.ultracode_available(&mut c)
          && claude_ultracode::effort_index(&c.state.controls.options).is_none()
      };
      if leave_ultra {
        me.set_ultracode(false, None).await?;
      }
      if !me.core.lock().picks.syncing_thought {
        me.sync_thought().await?;
      }
      let polled_model = {
        let c = me.core.lock();
        me.vendor.usage_poll().filter(|_| {
          !c.usage.notifications
            && c.state.controls.options.iter().find(|o| o.id == config_id).and_then(|o| o.category.as_deref()) == Some("model")
        })
      };
      if let Some(poll) = polled_model {
        if poll.per_model() {
          me.core.lock().state.usage = None;
        }
        me.refresh_context_usage().await;
      }
      let mut c = me.core.lock();
      me.touch(&mut c);
      Ok(())
    })
  }

  /// The composer's click path: same validation as set_config, then an optimistic overlay in front of the request
  pub async fn select_config(self: &Arc<Self>, config_id: String, value: String) -> Result<()> {
    self.editing_guard()?;
    if self.defer_pick(&config_id, &value) {
      return Ok(());
    }
    let mut refused = None;
    let held = {
      let mut c = self.core.lock();
      let control = c.state.controls.options.iter().find(|o| o.id == config_id).cloned();
      // The pending model may introduce this control or value. The serialized wire path validates against its answer.
      let ok = c.proc.is_some() && c.status == SessionStatus::Ready;
      if !ok {
        // set_config below does nothing for a session that is not ready: the log is all that tells why the chip stayed put
        if c.proc.is_none() || c.status != SessionStatus::Ready {
          refused = Some(format!("setConfig {config_id}={value} ignored: session {:?}, process {}", c.status, c.proc.is_some()));
        }
        None
      } else {
        // A model switch keeps the chosen effort: hold it on screen so the agent's interim reset never flashes
        let mut held = vec![];
        if control.is_some_and(|x| x.category.as_deref() == Some("model")) {
          let reasoning: Vec<(String, String)> = c
            .state
            .controls
            .options
            .iter()
            .filter(|o| is_reasoning_control(o) && !c.picks.values.contains_key(&o.id))
            .filter_map(|o| Some((o.id.clone(), o.value.clone()?)))
            .collect();
          for (id, v) in reasoning {
            c.picks.seq += 1;
            let token = c.picks.seq;
            c.picks.values.insert(id.clone(), (v, token));
            held.push((id, token));
          }
        }
        Some(held)
      }
    };
    if let Some(line) = refused {
      self.log(&line);
    }
    let Some(held) = held else { return self.set_config(config_id, value).await };
    let me = self.clone();
    let (cid, v) = (config_id.clone(), value.clone());
    let result = self.pick(config_id, value, move || me.set_config(cid, v)).await;
    {
      let mut c = self.core.lock();
      for (id, token) in &held {
        if c.picks.values.get(id).is_some_and(|(_, t)| t == token) {
          c.picks.values.remove(id);
        }
      }
      if !held.is_empty() {
        self.touch(&mut c);
      }
    }
    self.flush_queue();
    result
  }

  pub async fn select_mode(self: &Arc<Self>, id: String) -> Result<()> {
    self.editing_guard()?;
    if self.defer_pick(MODE_PICK, &id) {
      return Ok(());
    }
    let ok = {
      let c = self.core.lock();
      c.proc.is_some() && c.status == SessionStatus::Ready && c.state.controls.modes.iter().any(|m| m.id == id)
    };
    if !ok {
      return self.set_mode(id).await;
    }
    let me = self.clone();
    let id2 = id.clone();
    let result = self.pick(MODE_PICK.to_owned(), id, move || me.set_mode(id2)).await;
    self.flush_queue();
    result
  }

  /// Show the pick at once, then serialize the wire requests: a superseded pick never reaches the wire, a failed
  /// request drops the overlay so the view reverts to agent truth
  async fn pick(self: &Arc<Self>, key: String, value: String, run: impl FnOnce() -> BoxFuture<Result<()>>) -> Result<()> {
    let token = {
      let mut c = self.core.lock();
      c.picks.seq += 1;
      let token = c.picks.seq;
      c.picks.values.insert(key.clone(), (value, token));
      self.touch(&mut c);
      token
    };
    let _serial = self.pick_lock.lock().await;
    if self.core.lock().picks.values.get(&key).is_none_or(|(_, t)| *t != token) {
      return Ok(());
    }
    let result = run().await;
    let mut c = self.core.lock();
    if c.picks.values.get(&key).is_some_and(|(_, t)| *t == token) {
      c.picks.values.remove(&key);
      self.touch(&mut c);
    }
    result
  }

  /// Kimi appends the previous thinking value when the new model does not offer it, and the catalogue may narrow the
  /// current one away: push a native value instead
  pub(crate) async fn sync_thought(self: &Arc<Self>) -> Result<()> {
    self.core.lock().picks.syncing_thought = true;
    let ids: Vec<String> = self.core.lock().state.controls.options.iter().map(|o| o.id.clone()).collect();
    let mut result = Ok(());
    for id in ids {
      let next = self.core.lock().state.controls.options.iter().find(|o| o.id == id)
        .filter(|o| !codex_persistent::requested(self.vendor, &id, o.value.as_deref().unwrap_or_default()))
        .and_then(thought_correction);
      if let Some(next) = next
        && let Err(e) = self.set_config_wire(id, next).await
      {
        result = Err(e);
        break;
      }
    }
    self.core.lock().picks.syncing_thought = false;
    result
  }

  /// Keep a new session's remembered choices on screen from the preview until `adopt_controls` has replayed them, and
  /// queue prompts meanwhile: session/new's defaults never flash, and a first prompt never runs under them
  pub fn hold_settings(&self, settings: &TurnSettings) {
    let mut c = self.core.lock();
    c.head_meta_rev += 1;
    c.cached_view = None;
    let config = settings.config.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.clone(), v.clone()));
    let mode = settings.mode_id.clone().filter(|m| !m.is_empty()).map(|m| (MODE_PICK.to_owned(), m));
    let entries: Vec<(String, String)> = config.chain(mode).collect();
    // The first session request already carries a remembered Ultra, so the replay only has to set its wire effort
    self.seed_ultracode(&mut c, Some(settings));
    c.picks.adopt_pending = true;
    for (key, value) in entries {
      c.picks.seq += 1;
      let token = c.picks.seq;
      c.picks.values.insert(key.clone(), (value, token));
      c.picks.holds.push((key, token));
    }
  }

  /// A pick made while a session whose remembered choices await their replay is still starting: no request can go out
  /// yet, so the pick takes the held value's place and `adopt_controls` replays it once the agent is up. Without this a
  /// new-session screen's picks, sent right after the session appears, were dropped and the first turn ran on the
  /// remembered values. False when no replay is pending (or it already runs) and the pick takes the usual path
  fn defer_pick(&self, key: &str, value: &str) -> bool {
    let mut c = self.core.lock();
    let up = c.proc.is_some() && c.status == SessionStatus::Ready;
    if up || !c.picks.adopt_pending || c.picks.adopting {
      return false;
    }
    c.picks.seq += 1;
    let token = c.picks.seq;
    c.picks.values.insert(key.to_owned(), (value.to_owned(), token));
    c.picks.holds.retain(|(k, _)| k != key);
    c.picks.holds.push((key.to_owned(), token));
    self.touch(&mut c);
    true
  }

  /// The settings to replay with the holds' current values laid over them, and the values among those that
  /// `defer_pick` put in place of the remembered ones
  fn held_settings(&self, mut settings: TurnSettings) -> (TurnSettings, TurnSettings) {
    let c = self.core.lock();
    let mut picked = TurnSettings::default();
    for (key, token) in &c.picks.holds {
      let Some((value, _)) = c.picks.values.get(key).filter(|(_, t)| t == token) else { continue };
      if key == MODE_PICK {
        if settings.mode_id.as_ref() != Some(value) {
          settings.mode_id = Some(value.clone());
          picked.mode_id = Some(value.clone());
        }
      } else if settings.config.get(key) != Some(value) {
        settings.config.insert(key.clone(), value.clone());
        picked.config.insert(key.clone(), value.clone());
      }
    }
    (settings, picked)
  }

  /// A held key the user has picked over since: the replay leaves it to that pick
  fn superseded(&self, key: &str) -> bool {
    let c = self.core.lock();
    c.picks.holds.iter().any(|(k, t)| k == key && c.picks.values.get(k).is_none_or(|(_, cur)| cur != t))
  }

  /// Drop the holds still in place (agent truth or the user's own picks show from here) and let queued prompts go
  fn release_holds(self: &Arc<Self>) {
    {
      let mut c = self.core.lock();
      if !c.picks.adopt_pending && c.picks.holds.is_empty() {
        return;
      }
      for (key, token) in std::mem::take(&mut c.picks.holds) {
        if c.picks.values.get(&key).is_some_and(|(_, t)| *t == token) {
          c.picks.values.remove(&key);
        }
      }
      c.picks.adopt_pending = false;
      self.touch(&mut c);
    }
    self.flush_queue();
  }

  /// Drop any held settings and, when ready and `take_id` is still at the head of the queue, pop it so the caller can
  /// await the turn directly instead of flushing it onto a detached task. Any other queued prompts flush normally.
  pub(crate) fn release_holds_and_take(self: &Arc<Self>, take_id: Option<&str>) -> Option<crate::acp::session::queue::QueuedEntry> {
    let (taken, flush) = {
      let mut c = self.core.lock();
      let mut changed = false;
      if c.picks.adopt_pending || !c.picks.holds.is_empty() {
        for (key, token) in std::mem::take(&mut c.picks.holds) {
          if c.picks.values.get(&key).is_some_and(|(_, t)| *t == token) {
            c.picks.values.remove(&key);
          }
        }
        c.picks.adopt_pending = false;
        changed = true;
      }
      let taken = if c.status == SessionStatus::Ready
        && let Some(id) = take_id
        && c.queue.entries.first().is_some_and(|q| q.id == id)
        && !c.queue.in_flight(id)
      {
        Some(c.queue.entries.remove(0))
      } else {
        None
      };
      let flush = taken.is_none() && c.status == SessionStatus::Ready;
      if changed && taken.is_none() {
        self.touch(&mut c);
      }
      (taken, flush)
    };
    if flush {
      self.flush_queue();
    }
    taken
  }

  /// Replay what was chosen last time in this agent, one request per difference in control order; choices the agent
  /// no longer offers are skipped, a refused one is logged and the rest go on. Runs under the pick lock, so a composer
  /// pick made meanwhile lands after the replay and wins. Picks made while the session started replace the values they
  /// held and are returned, for the caller to remember like any other pick
  pub async fn adopt_controls(self: &Arc<Self>, settings: TurnSettings) -> TurnSettings {
    self.adopt_controls_inner(settings, true).await
  }

  /// Like `adopt_controls`, but leaves `adopt_pending` set so the caller can commit ownership before releasing the
  /// queued prompt via `release_holds_and_take` (`SessionManager::promote_copy_with`)
  pub(crate) async fn adopt_controls_held(self: &Arc<Self>, settings: TurnSettings) -> TurnSettings {
    self.adopt_controls_inner(settings, false).await
  }

  async fn adopt_controls_inner(self: &Arc<Self>, settings: TurnSettings, release: bool) -> TurnSettings {
    {
      let mut c = self.core.lock();
      if c.status != SessionStatus::Ready || c.proc.is_none() {
        drop(c);
        if release {
          self.release_holds();
        }
        return TurnSettings::default();
      }
      c.picks.adopting = true;
    }
    let serial = self.pick_lock.lock().await;
    let (settings, picked) = self.held_settings(settings);
    if self.core.lock().picks.controls_missing {
      self.core.lock().picks.pending_adopt = Some(settings.clone());
    }
    let effort = self.core.lock().state.controls.options.iter().find(|o| acpira_shared::composer_controls::is_reasoning_control(o)).map(|o| o.id.clone());
    if !effort.is_some_and(|id| self.superseded(&id)) {
      self.adopt_ultracode(&settings).await;
    }
    self.replay_settings(&settings, |key| self.superseded(key)).await;
    if self.vendor == Vendor::Codex && !self.superseded(codex_persistent::EFFORT) {
      let mut c = self.core.lock();
      c.picks.persistent_required = settings.config.get(codex_persistent::EFFORT).is_some_and(|v| v == codex_persistent::LEVEL);
      if c.picks.persistent_required && !codex_persistent::confirmed(&c.state.controls.options) {
        drop(c);
        self.notify(&codex_persistent::unavailable());
      }
    }
    self.core.lock().picks.adopting = false;
    drop(serial);
    if release {
      self.release_holds();
    }
    picked
  }

  /// Set the given values again, one request per difference in control order (model before effort), then the mode;
  /// values the agent no longer offers are skipped, a refused one is logged and the rest go on. A control an earlier
  /// answer brought (the built-in agent's sidekick level after its sidekick, a model's Fast after the model) gets its
  /// turn in a later pass. Claude's Ultra goes out as its wire target and is compared with the agent's own effort.
  /// `skip` leaves a key (a config id or `MODE_PICK`) alone. The caller holds the pick lock
  pub(crate) async fn replay_settings(self: &Arc<Self>, settings: &TurnSettings, skip: impl Fn(&str) -> bool) {
    let adopting = std::mem::replace(&mut self.core.lock().picks.adopting, true);
    let mut seen = std::collections::HashSet::new();
    loop {
      let ids: Vec<String> = self.core.lock().state.controls.options.iter().map(|o| o.id.clone()).filter(|id| !seen.contains(id)).collect();
      if ids.is_empty() {
        break;
      }
      seen.extend(ids.iter().cloned());
      for id in ids {
        let Some(value) = settings.config.get(&id).filter(|v| !v.is_empty()).cloned() else { continue };
        if skip(&id) {
          continue;
        }
        let differs = {
          let mut c = self.core.lock();
          // A remembered model goes out under the id this native session spells it with
          let model = c.state.controls.options.iter().find(|o| o.id == id).filter(|o| is_model_control(o));
          let value = model.and_then(|m| offered_model(m, &value)).map(str::to_owned).unwrap_or(value);
          self.wire_pick(&mut c, &id, &value).filter(|(wire, current)| {
            current.as_ref() != Some(wire) && c.state.controls.options.iter().find(|o| o.id == id).is_some_and(|ctl| ctl.options.iter().any(|o| &o.id == wire))
          })
        };
        let Some((value, _)) = differs else { continue };
        if let Err(e) = self.set_config_wire(id.clone(), value.clone()).await {
          self.log(&format!("adopt {id}={value} refused: {e}"));
        }
      }
    }
    self.core.lock().picks.adopting = adopting;
    if let Some(mode) = settings.mode_id.clone().filter(|m| !m.is_empty() && !skip(MODE_PICK)) {
      // `skip` may lock `core` (`superseded`), so check it before locking
      let has_approval = settings.config.get(crate::acp::session::access::APPROVAL).is_some_and(|v| !v.is_empty())
        || skip(crate::acp::session::access::APPROVAL);
      let differs = {
        let c = self.core.lock();
        // A split agent's level remembered as its mode before the split (`access.rs`) is a level pick,
        // unless the settings already name an approval level (the post-split pick wins over a stale modeId)
        let level = !has_approval
          && !c.access.offered.is_empty()
          && self.access_levels().is_some_and(|l| crate::acp::session::access::is_level_mode(&l, &mode));
        level || (c.state.controls.mode_id.as_ref() != Some(&mode) && c.state.controls.modes.iter().any(|m| m.id == mode))
      };
      if differs && let Err(e) = self.set_mode(mode.clone()).await {
        self.log(&format!("adopt mode {mode} refused: {e}"));
      }
    }
  }
}

pub(crate) const MODE_PICK: &str = "\0mode";

/// The optimistic overlay over the agent's controls: picks in flight, remembered choices held on screen while they are
/// replayed, and the flags of the replays themselves
#[derive(Default)]
pub(crate) struct ControlPicks {
  /// key (a config id or `MODE_PICK`) → (value, token); a request that finds its token replaced was superseded
  pub values: HashMap<String, (String, u64)>,
  pub seq: u64,
  /// The pick overlay entries (key, token) that hold remembered choices on screen while they are replayed
  pub holds: Vec<(String, u64)>,
  /// `adopt_controls` is replaying remembered config values: a model switch does not carry the old effort over
  pub adopting: bool,
  /// A new session's remembered choices are on screen and still to be replayed: prompts queue until `adopt_controls` ends
  pub adopt_pending: bool,
  /// `sync_thought` is correcting the effort: the set_config calls it makes do not start another correction
  pub syncing_thought: bool,
  /// A stale menu, a rejected set or a resume without this level must never send a turn at ordinary effort.
  pub persistent_required: bool,
  /// The controls a rebuild found on screen (`rebuild_ultracode`). The recreated query reports the adapter's defaults
  /// until the replay sets them again, and a control only the shown model has (Claude's Fast on Opus) is missing
  /// meanwhile; while its hold lasts it stays in place instead of blinking out
  pub shapes: Vec<ConfigControl>,
  /// Antigravity opened or updated this session without a model select (`loadCodeAssist` / `fetchAvailableModels` failed
  /// transiently); cleared once a full `configOptions` arrives or `refresh_missing_controls` succeeds
  pub controls_missing: bool,
  /// Settings `adopt_controls` could not apply while `controls_missing` was true; replayed on an unprompted session
  /// once model controls recover
  pub pending_adopt: Option<TurnSettings>,
}

impl AcpSession {
  /// Model sources and catalogue-narrowed efforts over whatever the agent last sent, plus Claude's Ultra level and the
  /// host's sidekick select
  pub(crate) fn refine_controls(&self, c: &mut Core) {
    self.vendor.tidy_modes(&mut c.state.controls.modes);
    refine_controls(self.deps.registry.protocol_id(&self.agent), &mut c.state.controls.options, &c.model_facts);
    self.place_ultracode(c);
    self.place_host_sidekick(c);
    self.place_access(c);
  }

  pub(crate) fn synthetic_modes(&self) -> Option<Vec<SessionOption>> {
    self.def().modes.map(|modes| {
      modes
        .into_iter()
        .map(|mut m| {
          m.description = m.description.map(|d| t_or(&d));
          m
        })
        .collect()
    })
  }

  /// Every session/new / resume / load response: synthetic modes fill in, a resumed session keeps its persisted mode.
  /// On Antigravity, an answer missing the model select preserves any existing model options so a transient startup
  /// catalog outage never wipes the session's controls.
  pub(crate) fn apply_controls(&self, c: &mut Core, modes: Option<&Value>, config_options: Option<&Value>) {
    let wanted = c.state.controls.mode_id.clone();
    let missing_model = self.vendor == Vendor::Antigravity && !wire_has_model_option(config_options);
    if self.vendor == Vendor::Antigravity {
      c.picks.controls_missing = missing_model;
      if !missing_model {
        c.picks.pending_adopt = None;
      }
    }
    let effective_config = if missing_model && has_model_control(&c.state.controls.options) { None } else { config_options };
    if self.protocol_controls(&mut c.state.controls, modes, effective_config) {
      return;
    }
    {
      let Core { access, state, .. } = c;
      self.split_access(&mut state.controls, access);
    }
    if !c.access.offered.is_empty() {
      c.perms.auto_approve = self.access_host_full(c);
    }
    let Some(syn) = self.synthetic_modes() else { return };
    if !c.state.controls.modes.is_empty() {
      return;
    }
    c.state.controls.mode_id = Some(match wanted {
      Some(w) if syn.iter().any(|m| m.id == w) => w,
      _ => "default".into(),
    });
    c.state.controls.modes = syn;
    c.perms.auto_approve = c.state.controls.mode_id.as_deref() == Some("yolo");
  }

  /// Paint last-known chips before session/new returns so the composer isn't empty during start: the remembered values
  /// over the options and modes an earlier session of this agent showed
  pub fn preview_controls(&self, known: &SessionControls, settings: Option<&TurnSettings>) {
    let mut c = self.core.lock();
    c.controls_rev += 1;
    c.head_meta_rev += 1;
    c.cached_view = None;
    self.seed_ultracode(&mut c, settings);
    let remembered_mode = settings.and_then(|s| s.mode_id.clone());
    if let Some(syn) = self.synthetic_modes().filter(|s| !s.is_empty()) {
      c.state.controls.mode_id = Some(match remembered_mode {
        Some(m) if syn.iter().any(|x| x.id == m) => m,
        _ => syn[0].id.clone(),
      });
      c.state.controls.modes = syn;
      c.perms.auto_approve = c.state.controls.mode_id.as_deref() == Some("yolo");
    } else if let Some(m) = remembered_mode.filter(|m| known.modes.iter().any(|x| &x.id == m)) {
      // Protocol modes only arrive with session/new; without a remembered one the chip stays empty rather than guess
      c.state.controls.modes = known.modes.clone();
      c.state.controls.mode_id = Some(m);
      c.state.controls.mode_config_id = known.mode_config_id.clone();
    }
    if known.options.is_empty() {
      return;
    }
    let mut next = known.options.clone();
    self.vendor.tidy_controls(&mut next);
    codex_persistent::hide_cached(self.vendor, &mut next);
    for ctl in &mut next {
      if let Some(v) = settings.and_then(|s| s.config.get(&ctl.id))
        && ctl.options.iter().any(|o| &o.id == v)
      {
        ctl.value = Some(v.clone());
      }
    }
    c.state.controls.options = next;
  }

  /// Background backoff refresh for an Antigravity session that opened without a model select (`controls_missing`).
  pub(crate) fn schedule_controls_refresh(&self, gen_id: u64) {
    let weak = self.me.clone();
    tokio::spawn(async move {
      for delay in MISSING_CONTROLS_RETRY {
        tokio::time::sleep(delay).await;
        let Some(me) = weak.upgrade() else { return };
        if me.refresh_missing_controls(gen_id).await {
          return;
        }
      }
    });
  }

  /// Ask `agy acp` to rebuild and re-send `configOptions` (plus commands and usage) via an idempotent
  /// `session/set_config_option` for `"mode"` with the current wire mode. Returns `true` when retrying should stop
  /// (controls recovered, process changed, or session closed).
  pub(crate) async fn refresh_missing_controls(self: &Arc<Self>, gen_id: u64) -> bool {
    if self.vendor != Vendor::Antigravity {
      return true;
    }
    {
      let c = self.core.lock();
      if !c.picks.controls_missing || c.proc_gen != gen_id || c.status == SessionStatus::Closed || c.proc.is_none() {
        return true;
      }
      if c.status != SessionStatus::Ready || c.phase.editing {
        return false;
      }
    }
    let _serial = self.pick_lock.lock().await;
    let (proc, sid, wire_mode) = {
      let c = self.core.lock();
      if !c.picks.controls_missing || c.proc_gen != gen_id || c.status == SessionStatus::Closed {
        return true;
      }
      if c.status != SessionStatus::Ready || c.phase.editing {
        return false;
      }
      let (Some(proc), Some(sid)) = (c.proc.clone(), c.acp_session_id.clone()) else { return true };
      let mode = c
        .access
        .wire
        .clone()
        .or_else(|| c.state.controls.mode_id.clone())
        .unwrap_or_else(|| crate::acp::session::access::REST.to_owned());
      (proc, sid, mode)
    };
    let params = json!({ "sessionId": sid, "configId": "mode", "value": wire_mode });
    let r = match self.request_control(&proc, "session/set_config_option", params).await {
      Ok(r) => r,
      Err(e) => {
        self.log(&format!("controls refresh failed: {e}"));
        return false;
      }
    };
    if !wire_has_model_option(r.get("configOptions")) {
      return false;
    }
    {
      let c = self.core.lock();
      if c.proc_gen != gen_id || c.status != SessionStatus::Ready {
        return true;
      }
    }
    self.adopt_config_response(&r);
    let deferred = {
      let mut c = self.core.lock();
      let pending = c.picks.pending_adopt.take();
      pending.filter(|_| c.unprompted && !c.phase.running)
    };
    if let Some(settings) = deferred {
      self.replay_settings(&settings, |key| self.superseded(key)).await;
    }
    if let Err(e) = self.sync_thought().await {
      self.log(&format!("effort correction refused: {e}"));
    }
    {
      let mut c = self.core.lock();
      if c.proc_gen == gen_id {
        self.touch(&mut c);
      }
    }
    self.log("recovered missing model controls");
    true
  }
}

/// Controls with in-flight picks overlaid; a pick the controls do not offer (a held remembered value the agent dropped)
/// leaves agent truth showing
pub(crate) fn picked_controls(c: &Core, shapes: Option<&ModelShapes>) -> SessionControls {
  let mut out = c.state.controls.clone();
  if let Some(model) = c.state.controls.options.iter().find(|o| is_model_control(o))
    && let Some((value, _)) = c.picks.values.get(&model.id)
    && model.value.as_ref() != Some(value)
    && model.options.iter().any(|o| &o.id == value)
  {
    if let Some(params) = c.state.controls.model_params.get(value) {
      out.options.retain(|o| !is_reasoning_control(o) && !is_model_config_control(o));
      out.options.extend(params.iter().cloned());
    } else if let Some(shape) = shape_for(shapes, model, value) {
      out.options.retain(is_model_control);
      out.options.extend(shape.iter().cloned());
      // The host's sidekick selects are the session's, in no model's shape
      out.options.extend(c.sidekick.controls.iter().cloned());
      out = controls_for_turn(&out, Some(&capture_turn_settings(&c.state.controls)));
    } else {
      // An unseen model's scale is not known yet. Do not advertise the previous model's effort or Fast meanwhile.
      out.options.retain(|o| !is_reasoning_control(o) && !is_model_config_control(o));
    }
  }
  for (i, shape) in c.picks.shapes.iter().enumerate() {
    if c.picks.values.contains_key(&shape.id) && !out.options.iter().any(|o| o.id == shape.id) {
      out.options.insert(i.min(out.options.len()), shape.clone());
    }
  }
  if let Some((v, _)) = c.picks.values.get(MODE_PICK)
    && out.modes.iter().any(|m| &m.id == v)
  {
    out.mode_id = Some(v.clone());
  }
  for o in &mut out.options {
    if let Some((v, _)) = c.picks.values.get(&o.id)
      && o.options.iter().any(|x| &x.id == v)
    {
      o.value = Some(v.clone());
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::session::test_support::{attach_duplex, make_session};

  #[tokio::test(start_paused = true)]
  async fn timed_out_model_switch_reverts_pick_overlay_and_unblocks() {
    let (_dir, s) = make_session(json!({
      "id": "s-ctl", "agent": "hermes", "acpSessionId": "sid-1", "cwd": "/tmp", "title": "t",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "controls": { "modes": [], "options": [] }, "commands": []
    }));
    let (_proc, _peer) = attach_duplex(&s, json!({ "protocolVersion": 1 }));
    {
      let mut c = s.core.lock();
      c.status = SessionStatus::Ready;
      c.state.controls.options = vec![ConfigControl {
        id: "model".into(),
        name: "Model".into(),
        category: Some("model".into()),
        kind: None,
        value: Some("m1".into()),
        options: vec![
          SessionOption { id: "m1".into(), name: "M1".into(), ..Default::default() },
          SessionOption { id: "m2".into(), name: "M2".into(), ..Default::default() },
        ],
      }];
    }
    let err = s.select_config("model".into(), "m2".into()).await.unwrap_err();
    assert!(err.to_string().contains("45"), "{err}");
    let c = s.core.lock();
    assert!(c.picks.values.is_empty(), "optimistic pick must clear after timeout");
    assert_eq!(c.state.controls.options[0].value.as_deref(), Some("m1"));
  }

  fn agy_modes() -> Value {
    json!({
      "availableModes": [
        { "id": "default", "name": "Default" },
        { "id": "accept-edits", "name": "Accept edits" },
        { "id": "auto", "name": "Auto" },
        { "id": "plan", "name": "Plan" }
      ],
      "currentModeId": "default"
    })
  }

  fn agy_mode_only_config() -> Value {
    json!([{
      "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": "default",
      "options": [{ "value": "default", "name": "Default" }, { "value": "accept-edits", "name": "Accept edits" }]
    }])
  }

  fn agy_full_config(model: &str, effort: &str) -> Value {
    json!([
      {
        "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": model,
        "options": [
          { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
          { "value": "claude-opus-5-5", "name": "Claude Opus 5.5" }
        ]
      },
      {
        "id": "thought_level", "name": "Effort", "category": "thought_level", "type": "select", "currentValue": effort,
        "options": [
          { "value": "medium", "name": "Medium" },
          { "value": "high", "name": "High" }
        ]
      },
      {
        "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": "accept-edits",
        "options": [{ "value": "default", "name": "Default" }, { "value": "accept-edits", "name": "Accept edits" }]
      }
    ])
  }

  fn agy_record(options: Value) -> Value {
    json!({
      "id": "s-agy", "agent": "antigravity", "acpSessionId": "sid-agy", "cwd": "/tmp", "title": "t",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "controls": { "modes": [], "options": options }, "commands": []
    })
  }

  #[test]
  fn antigravity_preserves_saved_models_across_model_less_resume_and_update() {
    let saved = json!([
      { "id": "approval", "name": "Approval", "category": "_permission_mode", "value": "full",
        "options": [{ "id": "ask", "name": "Default" }, { "id": "full", "name": "Full access" }] },
      { "id": "model", "name": "Model", "category": "model", "value": "gemini-4-neon",
        "options": [{ "id": "gemini-4-neon", "name": "Gemini 4 Neon" }] },
      { "id": "thought_level", "name": "Effort", "category": "thought_level", "value": "high",
        "options": [{ "id": "high", "name": "High" }] }
    ]);
    let (_dir, s) = make_session(agy_record(saved));
    {
      let mut c = s.core.lock();
      s.apply_controls(&mut c, Some(&agy_modes()), Some(&agy_mode_only_config()));
      assert!(c.picks.controls_missing);
      assert!(has_model_control(&c.state.controls.options));
      assert!(c.state.controls.options.iter().any(|o| o.id == "approval"));
      assert!(c.state.controls.options.iter().any(|o| o.id == "thought_level"));
    }
    // A model-less config_option_update (as agy emits after session/set_mode) must not wipe them either.
    s.on_update(json!({
      "sessionId": "sid-agy",
      "update": { "sessionUpdate": "config_option_update", "configOptions": agy_mode_only_config() }
    }));
    let c = s.core.lock();
    assert!(c.picks.controls_missing);
    assert!(has_model_control(&c.state.controls.options));
    assert_eq!(
      c.state.controls.options.iter().find(|o| o.id == "model").and_then(|o| o.value.as_deref()),
      Some("gemini-4-neon")
    );
  }

  #[tokio::test]
  async fn antigravity_recovers_missing_model_controls_via_mode_config_option() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let (_dir, s) = make_session(agy_record(json!([])));
    let (_proc, peer) = attach_duplex(&s, json!({ "protocolVersion": 1 }));
    let gen_id = {
      let mut c = s.core.lock();
      s.apply_controls(&mut c, Some(&agy_modes()), Some(&agy_mode_only_config()));
      c.access.wire = Some("accept-edits".into());
      c.access.level = Some("full".into());
      c.status = SessionStatus::Ready;
      assert!(c.picks.controls_missing);
      assert!(!has_model_control(&c.state.controls.options));
      c.proc_gen
    };
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      let mut lines = BufReader::new(r).lines();
      let mut seen = vec![];
      let mut calls = 0usize;
      while let Ok(Some(line)) = lines.next_line().await {
        let req: Value = serde_json::from_str(&line).unwrap();
        let id = req["id"].clone();
        seen.push(req["params"].clone());
        calls += 1;
        let opts = if calls == 1 { agy_mode_only_config() } else { agy_full_config("gemini-4-neon", "high") };
        let resp = json!({ "jsonrpc": "2.0", "id": id, "result": { "configOptions": opts } });
        w.write_all(format!("{resp}\n").as_bytes()).await.unwrap();
        w.flush().await.unwrap();
        if calls == 2 {
          break;
        }
      }
      seen
    });
    // First refresh still sees a degraded response -> keeps retrying.
    assert!(!s.refresh_missing_controls(gen_id).await);
    assert!(s.core.lock().picks.controls_missing);
    // Second refresh gets the full catalog -> restores model + effort and stops retrying.
    assert!(s.refresh_missing_controls(gen_id).await);
    let seen = server.await.unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], json!({ "sessionId": "sid-agy", "configId": "mode", "value": "accept-edits" }));
    let c = s.core.lock();
    assert!(!c.picks.controls_missing);
    assert_eq!(
      c.state.controls.options.iter().find(|o| o.id == "model").and_then(|o| o.value.as_deref()),
      Some("gemini-4-neon")
    );
    assert_eq!(
      c.state.controls.options.iter().find(|o| o.id == "thought_level").and_then(|o| o.value.as_deref()),
      Some("high")
    );
  }

  #[tokio::test]
  async fn antigravity_replays_pending_adopt_on_unprompted_session_once_controls_recover() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let (_dir, s) = make_session(agy_record(json!([])));
    let (_proc, peer) = attach_duplex(&s, json!({ "protocolVersion": 1 }));
    let gen_id = {
      let mut c = s.core.lock();
      s.apply_controls(&mut c, Some(&agy_modes()), Some(&agy_mode_only_config()));
      c.unprompted = true;
      c.status = SessionStatus::Ready;
      let mut wanted = TurnSettings::default();
      wanted.config.insert("model".into(), "claude-opus-5-5".into());
      wanted.config.insert("thought_level".into(), "medium".into());
      c.picks.pending_adopt = Some(wanted);
      c.proc_gen
    };
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      let mut lines = BufReader::new(r).lines();
      let mut model = "gemini-4-neon".to_owned();
      let mut effort = "high".to_owned();
      let mut picked = vec![];
      while let Ok(Some(line)) = lines.next_line().await {
        let req: Value = serde_json::from_str(&line).unwrap();
        let id = req["id"].clone();
        let cid = req["params"]["configId"].as_str().unwrap_or("");
        let val = req["params"]["value"].as_str().unwrap_or("");
        picked.push((cid.to_owned(), val.to_owned()));
        if cid == "model" {
          model = val.to_owned();
        } else if cid == "thought_level" {
          effort = val.to_owned();
        }
        let resp = json!({ "jsonrpc": "2.0", "id": id, "result": { "configOptions": agy_full_config(&model, &effort) } });
        w.write_all(format!("{resp}\n").as_bytes()).await.unwrap();
        w.flush().await.unwrap();
        if picked.len() == 3 {
          break;
        }
      }
      picked
    });
    assert!(s.refresh_missing_controls(gen_id).await);
    let picked = server.await.unwrap();
    assert_eq!(
      picked,
      vec![
        ("mode".into(), "default".into()),
        ("model".into(), "claude-opus-5-5".into()),
        ("thought_level".into(), "medium".into()),
      ]
    );
    let c = s.core.lock();
    assert!(!c.picks.controls_missing);
    assert!(c.picks.pending_adopt.is_none());
    assert_eq!(
      c.state.controls.options.iter().find(|o| o.id == "model").and_then(|o| o.value.as_deref()),
      Some("claude-opus-5-5")
    );
    assert_eq!(
      c.state.controls.options.iter().find(|o| o.id == "thought_level").and_then(|o| o.value.as_deref()),
      Some("medium")
    );
  }
}
