//! Hooks for a single delegation. Commands and decision rules use the round's original project config.
//! Resident handlers are independent of that config and can also run in a project without a hooks file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use acpira_agent::budget::cut;
use acpira_shared::decision::{DecisionRequest, MAX_QUESTIONS, Scores};
use acpira_shared::subagents::{RelayMode, SIDEKICK_ID, SubagentDuty, SubagentPersona};
use acpira_shared::transcript::FailureCategory;
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::{Relays, Round};
use crate::acp::session::AcpSession;
use crate::acp::session::hooks::path_text;
use crate::hooks::decision::{Action, Eligibility, Event, Rule};
use crate::hooks::host::HookHost;
use crate::hooks::run::PromptVerdict;
use crate::hooks::{CONTEXT_MAX_BYTES, HookPoint, HooksConfig};
use crate::store::data_dir::normalize;

pub(super) struct BeforeRelay<'a> {
  pub caller: Option<&'a str>,
  pub depth: u32,
  pub round: u32,
  pub persona: &'a SubagentPersona,
  pub mode: RelayMode,
  pub prompt: &'a str,
  pub changes: bool,
  pub user_request_explicit: Option<bool>,
  pub user_request_preview: Option<&'a str>,
}

#[derive(Default)]
pub(super) struct RelayBrief {
  pub prompt: String,
  pub user_request: bool,
  pub review_frame: bool,
  pub hooks: Option<Arc<HooksConfig>>,
  pub extra_context: Vec<String>,
  // Hold scored contexts separately until the plugin chain passes and the round wins admission.
  decisions: Vec<(Option<String>, String)>,
  decision_index: usize,
}

impl RelayBrief {
  pub(super) fn commit_context(&mut self, relays: &mut Relays) {
    let mut body = String::new();
    for (once, message) in self.decisions.drain(..) {
      // Concurrent delegations can have scored the same rule before either one opened its node.
      if body.len() + message.len() >= 8000 || once.is_some_and(|k| !relays.hook_once.insert(k)) {
        continue;
      }
      body.push_str(&message);
      body.push('\n');
    }
    if !body.is_empty() {
      self.extra_context.insert(self.decision_index, format!("<workspace-decision-context>\n{body}</workspace-decision-context>"));
    }
  }
}

#[derive(Default)]
pub(super) struct RelayGate {
  pub reasons: Vec<String>,
  pub notes: Vec<String>,
}

fn persona(p: &SubagentPersona) -> Value {
  let mut value = json!({ "id": p.id, "name": p.name, "agent": p.agent, "duty": p.duty });
  if let Some(model) = &p.model {
    value["model"] = json!(model);
  }
  value
}

fn plugin_text<'a>(answer: &'a Value, field: &str) -> Option<&'a str> {
  answer.get(field)?.as_str().filter(|s| !s.trim().is_empty()).map(|s| cut(s, CONTEXT_MAX_BYTES))
}

fn questions<'a>(rules: impl Iterator<Item = &'a Rule>) -> BTreeMap<String, String> {
  rules.enumerate().map(|(i, rule)| (format!("r{i}"), rule.question.clone())).collect()
}

fn hit(scores: &Scores, id: &str, threshold: f64) -> bool {
  scores.get(id).is_some_and(|score| *score >= threshold)
}

impl BeforeRelay<'_> {
  /// Explicit choices take precedence over routing. Workspace rules get first claim on the batch slots.
  fn add_probes(&self, q: &mut BTreeMap<String, String>) {
    if self.round != 1 || self.persona.id == SIDEKICK_ID {
      return;
    }
    if self.user_request_explicit.is_none() && !self.persona.user_request && self.user_request_preview.is_some() && q.len() < MAX_QUESTIONS
    {
      q.insert(
        "_ur".into(),
        "Does this subagent task directly forward the user's request, require visual/aesthetic/product judgment, or depend on the user's exact wording rather than being a narrow self-contained engineering subtask?".into(),
      );
    }
    if self.persona.duty == SubagentDuty::Peer && q.len() < MAX_QUESTIONS {
      q.insert(
        "_rev".into(),
        "Is the caller asking this agent to perform an independent code, design, or diff review or audit (finding bugs, regressions, or edge cases) rather than implementing changes?".into(),
      );
      if self.prompt.chars().count() >= 180 && q.len() < MAX_QUESTIONS {
        q.insert(
          "_mm".into(),
          "Does the caller's handoff prescribe rigid unverified implementation details (exact coordinates, invented function/file names, frozen constants, or step-by-step SOP) beyond stating the goal and real external constraints?".into(),
        );
      }
    }
  }
}

impl AcpSession {
  async fn relay_commands(
    &self,
    host: &HookHost,
    cfg: &HooksConfig,
    point: HookPoint,
    mut payload: Value,
    context: &mut Vec<String>,
  ) -> Result<(), String> {
    payload["hook_event_name"] = json!(point.claude_event_name());
    payload["session_id"] = json!(self.id);
    payload["agent"] = json!(self.agent);
    payload["cwd"] = json!(path_text(&cfg.root));
    for src in cfg.sources() {
      let Some(hook) = src.hook_for(point) else { continue };
      match self.run_prompt_source(host, cfg, src, hook, &payload).await {
        PromptVerdict::Block(reason) => return Err(reason),
        PromptVerdict::Pass(Some(text)) if point == HookPoint::RelayBefore => {
          let from = src.plugin.as_ref().map(|p| format!(" plugin=\"{}\"", p.id)).unwrap_or_default();
          context.push(format!("<workspace-hook-context hook=\"beforeRelay\"{from}>\n{text}\n</workspace-hook-context>"));
        }
        PromptVerdict::Pass(Some(text)) => context.push(text),
        PromptVerdict::Pass(None) => {}
        PromptVerdict::Broken(e) => self.hook_broken(hook, &e, FailureCategory::Request),
      }
    }
    Ok(())
  }

  async fn relay_scores(&self, point: HookPoint, questions: BTreeMap<String, String>, state: impl FnOnce() -> Value) -> Option<Scores> {
    if questions.is_empty() {
      return None;
    }
    let home = self.deps.data_home.as_deref()?;
    let auth = crate::decision::config(home).await.filter(|c| c.allow_hooks)?;
    if questions.len() > MAX_QUESTIONS {
      self.notify(&format!("Too many {} decision rules (maximum {MAX_QUESTIONS})", point.config_key()));
      return None;
    }
    let request = DecisionRequest { state: state().to_string(), questions, timeout_ms: None };
    match crate::decision::run(home, request, Some(&auth)).await {
      Ok(scores) => Some(scores),
      Err(e) => {
        self.log(&format!("hooks: {} not evaluated: {e}", point.config_key()));
        None
      }
    }
  }

  pub(super) async fn relay_before(&self, input: BeforeRelay<'_>) -> Result<RelayBrief> {
    let host = self.hook_host().await;
    let cached = self.core.lock().hooks.config.clone();
    let hooks = match (&host, cached) {
      (Some(h), None) => self.load_hooks(h).await,
      (_, cfg) => cfg,
    };
    let point = HookPoint::RelayBefore;
    let subagent = persona(input.persona);
    let mut brief = RelayBrief {
      prompt: input.prompt.to_owned(),
      user_request: input.round == 1 && input.user_request_explicit.unwrap_or(input.persona.user_request),
      hooks,
      ..Default::default()
    };
    if let (Some(h), Some(cfg)) = (&host, brief.hooks.as_deref())
      && cfg.sources().any(|s| s.hook_for(point).is_some())
    {
      let payload = json!({
        "caller": input.caller, "depth": input.depth, "round": input.round, "subagent": subagent, "mode": input.mode,
        "prompt": input.prompt, "changes": input.changes, "user_request": brief.user_request,
      });
      self.relay_commands(h, cfg, point, payload, &mut brief.extra_context).await.map_err(|e| anyhow!(e))?;
    }

    let elig = Eligibility {
      event: Event::BeforeRelay,
      agent: &self.agent,
      files: &[],
      duty: subagent["duty"].as_str(),
      tools: &[],
      local: matches!(host, Some(HookHost::Local)),
    };
    let mut rules = vec![];
    if let Some(cfg) = &brief.hooks {
      let c = self.core.lock();
      for src in cfg.sources() {
        for rule in src.decisions.iter().filter(|r| r.eligible(&elig)) {
          let key = rule.when.once.then(|| format!("{}:{}", src.plugin.as_ref().map_or("", |p| &p.id), rule.id));
          if key.as_ref().is_none_or(|key| !c.relays.hook_once.contains(key)) {
            rules.push((key, rule));
          }
        }
      }
    }
    if rules.len() > MAX_QUESTIONS {
      self.notify(&format!("Too many {} decision rules (maximum {MAX_QUESTIONS}); evaluating first {MAX_QUESTIONS}", point.config_key()));
      rules.truncate(MAX_QUESTIONS);
    }
    let mut batch = questions(rules.iter().map(|(_, rule)| *rule));
    input.add_probes(&mut batch);
    if let Some(scores) = self
      .relay_scores(point, batch, || {
        json!({
          "caller_agent": self.agent, "caller_thread": input.caller, "depth": input.depth, "round": input.round,
          "persona": subagent, "mode": input.mode, "changes": input.changes,
          "user_request_preview": input.user_request_preview.map(|u| cut(u, 2000)), "prompt": cut(input.prompt, 8000),
        })
      })
      .await
    {
      brief.decision_index = brief.extra_context.len();
      for (i, (key, rule)) in rules.into_iter().enumerate() {
        if hit(&scores, &format!("r{i}"), rule.threshold) {
          match rule.action {
            Action::Block => bail!("{}", rule.message),
            Action::Context => brief.decisions.push((key, rule.message.clone())),
          }
        }
      }
      brief.user_request |= hit(&scores, "_ur", 0.65);
      brief.review_frame = hit(&scores, "_rev", 0.70);
      if hit(&scores, "_mm", 0.65) {
        brief.extra_context.push(concat!(
          "<relay-guidance>\nHost check: the caller's handoff contains detailed implementation prescriptions that may be unverified caller ",
          "assumptions rather than explicit user requirements. Verify them against the code and reality, and override with evidence if they ",
          "conflict or a better design exists—while still respecting explicit scope, ownership, and access boundaries.\n</relay-guidance>"
        ).into());
      }
    }

    let name = point.runtime_names()[0];
    if let Some(rt) = self.deps.plugin_runtime.as_ref().filter(|rt| rt.has_hook(name)) {
      let mut payload = self.plugin_payload(json!({
        "depth": input.depth, "round": input.round, "persona": subagent, "mode": input.mode,
        "prompt": brief.prompt, "changes": input.changes, "userRequest": brief.user_request,
      }));
      if let Some(caller) = input.caller {
        payload["caller"] = json!(caller);
      }
      let mut blocked = None;
      rt.chain(name, payload, &mut |plugin, answer, p| {
        if let Some(reason) = plugin_text(&answer, "block") {
          blocked = Some(format!("{plugin}: {reason}"));
          return false;
        }
        if let Some(text) = plugin_text(&answer, "prompt") {
          brief.prompt = text.trim().to_owned();
          p["prompt"] = json!(brief.prompt);
        }
        if let Some(text) = plugin_text(&answer, "context") {
          brief.extra_context.push(format!("<plugin-context plugin=\"{plugin}\">\n{text}\n</plugin-context>"));
        }
        if let Some(want) = answer["userRequest"].as_bool() {
          brief.user_request = want && input.user_request_preview.is_some();
          p["userRequest"] = json!(brief.user_request);
        }
        if let Some(review) = answer["reviewFrame"].as_bool() {
          brief.review_frame = review;
        }
        true
      })
      .await;
      if let Some(reason) = blocked {
        bail!(reason);
      }
    }
    Ok(brief)
  }

  /// Assess the latest reply against the entire delegation's changes, including work from rejected attempts.
  pub(super) async fn relay_after(
    &self,
    r: &Round,
    host: Option<&HookHost>,
    gate_round: u32,
    stop: &str,
    edits: &[(String, u64, u64)],
    changed: &[PathBuf],
  ) -> RelayGate {
    let point = HookPoint::RelayAfter;
    let name = point.runtime_names()[0];
    let cfg = r.hooks.as_deref();
    let runtime = self.deps.plugin_runtime.as_ref().filter(|rt| rt.has_hook(name));
    let mut gate = RelayGate::default();
    let has_commands = cfg.is_some_and(|c| c.sources().any(|s| s.hook_for(point).is_some()));
    let has_rules = cfg.is_some_and(|c| c.sources().any(|s| s.decisions.iter().any(|rule| rule.on == Event::AfterRelay)));
    if !has_commands && !has_rules && runtime.is_none() {
      return gate;
    }

    let reply = self.core.lock().tree.relay_reply(&r.node).unwrap_or_default();
    let subagent = persona(&r.persona);
    let posix = cfg!(windows) && self.remote_folder().is_some();
    let clean = |p: &Path| {
      let text = path_text(&normalize(p));
      if posix { text.replace('\\', "/") } else { text }
    };
    let edits: BTreeSet<_> = edits.iter().map(|(p, ..)| clean(&self.absolute(p))).collect();
    let files: BTreeSet<_> = changed.iter().map(|p| clean(p)).chain(edits.iter().cloned()).collect();
    if has_commands && let (Some(h), Some(cfg)) = (host, cfg) {
      let payload = json!({
        "caller": r.caller, "thread": r.thread, "depth": r.depth, "round": r.round, "gate_round": gate_round,
        "stop_hook_active": gate_round > 0, "subagent": subagent, "mode": r.mode, "stop": stop, "reply": reply,
        "changed_files": files, "edits": edits,
      });
      if let Err(reason) = self.relay_commands(h, cfg, point, payload, &mut gate.notes).await {
        gate.reasons.push(reason);
        return gate;
      }
    }

    if has_rules && let Some(cfg) = cfg {
      let relative = |s: &String| Path::new(s).strip_prefix(&cfg.root).ok().map(|p| path_text(p).replace('\\', "/"));
      let rel_files: Vec<_> = files.iter().filter_map(relative).collect();
      // The child performed the work being checked. Its agent ID and duty select the result rules.
      let elig = Eligibility {
        event: Event::AfterRelay,
        agent: &r.persona.agent,
        files: &rel_files,
        duty: subagent["duty"].as_str(),
        tools: &[],
        local: matches!(host, Some(HookHost::Local)),
      };
      let mut rules: Vec<_> = cfg.sources().flat_map(|s| &s.decisions).filter(|rule| rule.eligible(&elig)).collect();
      if rules.len() > MAX_QUESTIONS {
        self.notify(&format!("Too many {} decision rules (maximum {MAX_QUESTIONS}); evaluating first {MAX_QUESTIONS}", point.config_key()));
        rules.truncate(MAX_QUESTIONS);
      }
      let batch = questions(rules.iter().copied());
      if let Some(scores) = self
        .relay_scores(point, batch, || {
          json!({
            "caller_agent": self.agent, "caller_thread": r.caller, "thread": r.thread, "depth": r.depth,
            "round": r.round, "gate_round": gate_round, "persona": subagent, "mode": r.mode, "stop": stop,
            "prompt": cut(&r.prompt, 4000), "reply": cut(&reply, 8000), "changed_files": rel_files,
            "edits": edits.iter().filter_map(relative).collect::<Vec<_>>(),
          })
        })
        .await
      {
        for (i, rule) in rules.iter().enumerate() {
          if hit(&scores, &format!("r{i}"), rule.threshold) {
            match rule.action {
              Action::Block => gate.reasons.push(rule.message.clone()),
              Action::Context => gate.notes.push(rule.message.clone()),
            }
          }
        }
        if !gate.reasons.is_empty() {
          return gate;
        }
      }
    }

    if let Some(rt) = runtime {
      let mut payload = self.plugin_payload(json!({
        "thread": r.thread, "depth": r.depth, "round": r.round, "gateRound": gate_round, "persona": subagent, "mode": r.mode,
        "stop": stop, "reply": reply, "changedFiles": files, "edits": edits,
      }));
      if let Some(caller) = &r.caller {
        payload["caller"] = json!(caller);
      }
      rt.chain(name, payload, &mut |plugin, answer, _| {
        if let Some(reason) = plugin_text(&answer, "block") {
          gate.reasons.push(format!("{plugin}: {reason}"));
          return false;
        }
        if let Some(context) = plugin_text(&answer, "context") {
          gate.notes.push(context.to_owned());
        }
        true
      })
      .await;
    }
    gate
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn stub_persona(duty: SubagentDuty, user_request: bool) -> SubagentPersona {
    SubagentPersona {
      id: "astra".into(),
      name: "Astra".into(),
      agent: "codex".into(),
      model: Some("gpt-6.3-astra".into()),
      effort: Some("xhigh".into()),
      fast: None,
      mode: RelayMode::Bypass,
      when: String::new(),
      brief: None,
      enabled: true,
      duty,
      changes: false,
      user_request,
    }
  }

  fn probes_for(input: &BeforeRelay<'_>) -> BTreeMap<String, String> {
    let mut q = BTreeMap::new();
    input.add_probes(&mut q);
    q
  }

  #[test]
  fn relay_probes_gate_by_duty_round_sidekick_and_length() {
    let peer = stub_persona(SubagentDuty::Peer, false);
    let long = "x".repeat(180);
    let input = BeforeRelay {
      caller: None,
      depth: 0,
      round: 1,
      persona: &peer,
      mode: RelayMode::Bypass,
      prompt: &long,
      changes: false,
      user_request_explicit: None,
      user_request_preview: Some("make the cave look like the art"),
    };
    let q = probes_for(&input);
    assert!(q.contains_key("_ur") && q.contains_key("_rev") && q.contains_key("_mm"), "{q:?}");

    let short_explicit = BeforeRelay { prompt: "review auth", user_request_explicit: Some(false), ..input };
    let q2 = probes_for(&short_explicit);
    assert!(!q2.contains_key("_ur") && q2.contains_key("_rev") && !q2.contains_key("_mm"), "{q2:?}");

    let guided = stub_persona(SubagentDuty::Guided, false);
    let q3 = probes_for(&BeforeRelay { persona: &guided, ..input });
    assert!(q3.contains_key("_ur") && !q3.contains_key("_rev") && !q3.contains_key("_mm"), "{q3:?}");
    assert!(probes_for(&BeforeRelay { round: 2, ..input }).is_empty());

    let sidekick = SubagentPersona { id: SIDEKICK_ID.into(), ..stub_persona(SubagentDuty::Peer, false) };
    assert!(probes_for(&BeforeRelay { persona: &sidekick, ..input }).is_empty());
  }
}
