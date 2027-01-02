use super::AcpSession;
use super::hooks::{read_inputs, tool_name};
use super::prompt::Origin;
use crate::agent_ext::AgentExt;
use crate::hooks::decision::{Action, Eligibility, Event, Rule};
use crate::hooks::HooksConfig;
use crate::inventory::{SkillsManifestEntry, manifest_allows_skill, parse_skills_manifest};
use crate::shared_config::{Places as SharedPlaces, links::{self, Spot}};
use acpira_agent::skills::{self, Skill};
use acpira_shared::decision::{DecisionRequest, MAX_QUESTIONS};
use acpira_shared::transcript::ToolKind;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn same_dir(a: &Path, b: &Path) -> bool {
  a == b || same_file::is_same_file(a, b).unwrap_or(false)
}

fn load_manifest_entries(ext: &AgentExt, shared: Option<&SharedPlaces>, home: Option<&Path>) -> Vec<SkillsManifestEntry> {
  let (Some(tpl), Some(shared), Some(home)) = (ext.shared.global_skills_manifest, shared, home) else {
    return vec![];
  };
  let Some(path) = shared.expand(tpl) else { return vec![] };
  let Ok(text) = std::fs::read_to_string(&path) else { return vec![] };
  parse_skills_manifest(&text, path.parent(), home)
}

/// Whether a shared skill under `~/.agents/skills` or `<project>/.agents/skills` reaches `ext`—either natively,
/// through its global `skills.json` manifest (Antigravity), or through a per-skill symlink (Claude, Hermes).
fn shared_skill_reaches_agent(
  ext: &AgentExt,
  home: Option<&Path>,
  shared: Option<&SharedPlaces>,
  manifest_entries: &[SkillsManifestEntry],
  skill: &Skill,
) -> bool {
  let global = home.is_some_and(|h| skill.path.starts_with(h.join(".agents/skills")));
  if ext.reads_shared_skills(global) {
    return true;
  }
  let skill_dir = skill.dir();
  let Some(folder) = skill_dir.file_name().and_then(|n| n.to_str()) else { return false };
  if global {
    if let Some(parent) = skill_dir.parent()
      && manifest_entries.iter().any(|e| same_dir(&e.dir, parent) && manifest_allows_skill(e, folder, skill_dir))
    {
      return true;
    }
    if let (Some((user_tpl, _)), Some(shared)) = (ext.shared.skill_links, shared)
      && let Some(base) = shared.expand(user_tpl)
      && links::inspect(&base.join(folder), skill_dir) == Spot::Linked
    {
      return true;
    }
    return false;
  }
  if let Some((_, proj_tpl)) = ext.shared.skill_links
    && let Some(root) = skill_dir.parent().and_then(Path::parent).and_then(Path::parent)
  {
    let base = proj_tpl.split('/').fold(root.to_path_buf(), |p, seg| p.join(seg));
    return links::inspect(&base.join(folder), skill_dir) == Spot::Linked;
  }
  false
}

#[derive(Clone,Default)]
pub(super) struct Routing {
  peer: Option<String>, skills:BTreeMap<String,u64>, once:BTreeSet<String>,
}

impl AcpSession {
  pub(super) fn commit_routing(&self, pending:Routing) {
    if pending.peer.is_none(){return;}
    let mut c=self.core.lock();
    if c.acp_session_id==pending.peer { c.hooks.routed=pending; }
  }

  pub(super) fn remember_skill_sources(&self, req:&Value) {
    let layers=req["_meta"][acpira_agent::acp::SKILLS_META].as_array().into_iter().flatten().filter_map(Value::as_str).map(std::path::PathBuf::from).collect();
    let remote=req["_meta"][super::remote::META].get("places").cloned().and_then(|v|serde_json::from_value(v).ok()).map(std::sync::Arc::new);
    self.core.lock().hooks.skill_sources=(layers,remote);
  }
  fn routing_catalog(&self)->Vec<Skill>{
    use acpira_agent::prompt::Places;
    let builtin=self.agent==crate::acp::agents::registry::SELF_AGENT_ID;
    let (layers,remote)=self.core.lock().hooks.skill_sources.clone();
    if let Some(f)=self.remote_folder(){
      if !builtin {return self.core.lock().host_skills.clone();}
      return remote.map(|files|skills::scan(&Places::on_host(Path::new(&f.path),files).with_skill_layers(layers))).unwrap_or_default();
    }
    let home=acpira_agent::turn::user_home();
    let ext=crate::agent_ext::agent_ext(&self.agent);
    let layers=if builtin {layers} else {self.deps.plugin_runtime.as_ref().map(|rt|rt.contributed_skills()).unwrap_or_default()};
    let places=Places::new(Path::new(&self.cwd),home.as_deref()).with_skill_layers(layers.clone());
    let shared=home.as_deref().map(|h|SharedPlaces::new(&h.to_string_lossy(),&self.cwd));
    let manifest_entries=ext.map(|e|load_manifest_entries(e,shared.as_ref(),home.as_deref())).unwrap_or_default();
    skills::scan(&places)
      .into_iter()
      .filter(|s| builtin || layers.iter().any(|d| s.path.starts_with(d)) || ext.is_some_and(|e| shared_skill_reaches_agent(e, home.as_deref(), shared.as_ref(), &manifest_entries, s)))
      .collect()
  }

  pub(super) async fn decision_before(&self, origin:Origin, text:&str, cfg:Option<&HooksConfig>)->Result<(Routing,Vec<Value>),String>{
    let skip=||Ok((Routing::default(),vec![]));
    if !matches!(origin,Origin::User|Origin::Goal){return skip();}
    let text=if origin==Origin::Goal {text.strip_prefix("/goal " ).unwrap_or(text).trim()}else{text};
    if text.is_empty() || acpira_shared::slash_commands::command_name(text).is_some(){return skip();}
    let Some(home)=self.deps.data_home.as_deref() else{return skip()};
    let Some(auth)=crate::decision::config(home).await else{return skip()};
    let mut pending={let c=self.core.lock(); if !c.unprompted && !c.lineage.history_pending && c.hooks.routed.peer==c.acp_session_id {c.hooks.routed.clone()}else{Routing{peer:c.acp_session_id.clone(),..Default::default()}}};
    let mut rules=vec![];
    let elig = Eligibility { event: Event::BeforePrompt, agent: &self.agent, files: &[], duty: None, tools: &[], local: self.remote_folder().is_none() };
    if auth.allow_hooks && let Some(cfg)=cfg { for src in cfg.sources(){for r in &src.decisions {
      let k=format!("{}:{}",src.plugin.as_ref().map(|p|p.id.as_str()).unwrap_or(""),r.id);
      if r.eligible(&elig) && !(r.when.once && pending.once.contains(&k)){rules.push((k,r));}
    }}}
    if rules.len()>MAX_QUESTIONS{return Err("Too many eligible beforePrompt rules (maximum 32)".into());}
    let mut q:BTreeMap<_,_>=rules.iter().enumerate().map(|(i,(_,r))|(format!("r{i}"),r.question.clone())).collect();
    let mut candidates=vec![];
    let defaults = acpira_shared::decision::SkillRoutingConfig::default();
    let s = auth.skill_routing.as_ref().unwrap_or(&defaults);
    if s.enabled {
      let all=self.routing_catalog();
      let explicit:BTreeSet<_>=skills::mentioned(text,&all).iter().map(|(s,_)|s.name.clone()).collect();
      for skill in all {
        if candidates.len()>=s.max_skills || q.len()>=MAX_QUESTIONS {break;}
        let d=skill.description.trim(); let lower=d.to_lowercase();
        if !skill.routing || matches!(d,""|">-"|"..."|"TODO"|"|") || ["only when explicitly","only when the user explicitly","only on explicit","仅在用户明确","仅在明确"].iter().any(|p|lower.contains(p)) || explicit.contains(&skill.name) || s.disabled_skills.contains(&skill.name){continue;}
        use std::hash::{DefaultHasher,Hash,Hasher};
        let mut h=DefaultHasher::new(); (&skill.path,&skill.description,&skill.body).hash(&mut h); let revision=h.finish();
        if pending.skills.get(&skill.name)==Some(&revision){continue;}
        q.insert(format!("s{}",candidates.len()),format!("Does this request call for the following skill? {}",acpira_agent::budget::cut(d,1800)));
        candidates.push((skill,revision));
      }
    }
    if q.is_empty(){return skip();}
    let req=DecisionRequest{state:text.into(),questions:q,timeout_ms:None};
    let scores=match crate::decision::run(home,req,Some(&auth)).await {Ok(v)=>v,Err(e)=>{self.log(&format!("hooks: beforePrompt not evaluated: {e}"));return skip();}};
    let hit=|id:&str,t:f64| scores.get(id).is_some_and(|v|*v>=t);
    let mut contexts=String::new(); let mut suggestions=String::new();
    for (i,(k,r)) in rules.iter().enumerate(){ if hit(&format!("r{i}"),r.threshold){
      if r.action==crate::hooks::decision::Action::Block{return Err(r.message.clone());}
      if contexts.len() + r.message.len() < 8000 {contexts.push_str(&r.message);contexts.push('\n');if r.when.once{pending.once.insert(k.clone());}}
    }}
    if s.enabled {
      let mut ranked:Vec<_>=candidates.into_iter().enumerate().filter_map(|(i,entry)|scores.get(&format!("s{i}")).filter(|v|**v>=s.threshold).map(|v|(*v,entry))).collect();
      ranked.sort_by(|a,b|b.0.total_cmp(&a.0));
      for (_, (skill,revision)) in ranked.into_iter().take(3){ let line=format!("Read skill {} at {} before using it.\n",skill.name,skill.path.display());
        if suggestions.len()+line.len()<=8000 {suggestions.push_str(&line);pending.skills.insert(skill.name,revision);}
      }
    }
    let mut tail=vec![];for (tag,body) in [("workspace-decision-context",contexts),("skill-routing",suggestions)]{if !body.is_empty(){tail.push(json!({"type":"text","text":format!("<{tag}>\n{body}</{tag}>")}));}}
    Ok((pending,tail))
  }

  /// Score one permission or compaction event. Only the caller knows when all later handlers accepted its once marks.
  pub(super) async fn lifecycle_decisions(&self, cfg: &HooksConfig, elig: &Eligibility<'_>, state: Value, seen: &BTreeSet<String>) -> Result<(Vec<String>, BTreeSet<String>), String> {
    let hook = elig.event.point().config_key();
    let mut rules = vec![];
    for src in cfg.sources() {
      for rule in src.decisions.iter().filter(|r| r.eligible(elig)) {
        let key = format!("{}:{}", src.plugin.as_ref().map(|p| p.id.as_str()).unwrap_or_default(), rule.id);
        if !rule.when.once || !seen.contains(&key) {
          rules.push((key, rule));
        }
      }
    }
    if rules.is_empty() { return Ok(Default::default()); }
    let Some(home) = &self.deps.data_home else { return Ok(Default::default()) };
    let Some(auth) = crate::decision::config(home).await.filter(|c| c.allow_hooks) else { return Ok(Default::default()) };
    if rules.len() > MAX_QUESTIONS {
      self.notify(&format!("Too many {hook} decision rules (maximum {MAX_QUESTIONS}); evaluating first {MAX_QUESTIONS}"));
      rules.truncate(MAX_QUESTIONS);
    }
    let questions = rules.iter().enumerate().map(|(i, (_, r))| (i.to_string(), r.question.clone())).collect();
    let req = DecisionRequest { state: state.to_string(), questions, timeout_ms: None };
    let scores = match crate::decision::run(home, req, Some(&auth)).await {
      Ok(scores) => scores,
      Err(e) => {
        self.log(&format!("hooks: {hook} not evaluated: {e}"));
        return Ok(Default::default());
      }
    };
    let mut context = vec![];
    let mut once = BTreeSet::new();
    for (i, (key, rule)) in rules.into_iter().enumerate() {
      if scores.get(&i.to_string()).is_some_and(|v| *v >= rule.threshold) {
        if rule.action == Action::Block { return Err(rule.message.clone()); }
        context.push(rule.message.clone());
        if rule.when.once { once.insert(key); }
      }
    }
    Ok((context, once))
  }

  pub(super) async fn decision_before_edit(&self, cfg: &HooksConfig, kind: ToolKind, files: &[String]) -> Option<String> {
    let tool = tool_name(kind);
    self.eval_before_edit_decisions(cfg, tool, &[tool], files, "permission").await.into_iter().next()
  }

  pub(super) async fn decision_before_edit_audit(&self, cfg: &HooksConfig, audit: &[String], tools: &[&str], reasons: &mut Vec<String>) {
    let label = match tools {
      [single] => *single,
      [] => "Unknown",
      _ => "Edit",
    };
    reasons.extend(self.eval_before_edit_decisions(cfg, label, tools, audit, "audit").await);
  }

  async fn eval_before_edit_decisions(&self, cfg: &HooksConfig, label: &str, tools: &[&str], abs_files: &[String], phase: &str) -> Vec<String> {
    let rel = |s: &str| Path::new(s).strip_prefix(&cfg.root).ok().map(|p| p.to_string_lossy().replace('\\', "/"));
    let files: Vec<String> = abs_files.iter().filter_map(|s| rel(s)).collect();
    let elig = Eligibility { event: Event::BeforeEdit, agent: &self.agent, files: &files, duty: None, tools, local: self.remote_folder().is_none() };
    let mut rules: Vec<&Rule> = cfg.sources().flat_map(|s| &s.decisions).filter(|r| r.eligible(&elig)).collect();
    if rules.is_empty() {
      return vec![];
    }
    let Some(home) = &self.deps.data_home else { return vec![] };
    let Some(auth) = crate::decision::config(home).await.filter(|c| c.allow_hooks) else { return vec![] };
    if rules.len() > MAX_QUESTIONS {
      self.notify(&format!("Too many beforeEdit decision rules (maximum {MAX_QUESTIONS}); evaluating first {MAX_QUESTIONS}"));
      rules.truncate(MAX_QUESTIONS);
    }
    let read: Vec<String> = read_inputs(&self.core.lock().state.turns).into_iter().filter_map(|s| rel(&s)).collect();
    let state = json!({ "cwd": cfg.root, "agent": self.agent, "phase": phase, "tool_name": label, "tools": tools, "files": files, "read_files": read }).to_string();
    let questions = rules.iter().enumerate().map(|(i, r)| (i.to_string(), r.question.clone())).collect();
    match crate::decision::run(home, DecisionRequest { state, questions, timeout_ms: None }, Some(&auth)).await {
      Ok(scores) => rules
        .iter()
        .enumerate()
        .filter(|(i, r)| scores.get(&i.to_string()).is_some_and(|v| *v >= r.threshold))
        .map(|(_, r)| r.message.clone())
        .collect(),
      Err(e) => {
        self.log(&format!("hooks: beforeEdit not evaluated: {e}"));
        vec![]
      }
    }
  }

  pub(super) async fn decision_after(&self,cfg:&HooksConfig,turn:&[String],tools:&[Value],reasons:&mut Vec<String>){
    let rel=|s:&str| Path::new(s).strip_prefix(&cfg.root).ok().map(|p|p.to_string_lossy().replace('\\',"/"));
    let files:Vec<_>=turn.iter().filter_map(|s|rel(s)).collect();
    let elig = Eligibility { event: Event::AfterTurn, agent: &self.agent, files: &files, duty: None, tools: &[], local: self.remote_folder().is_none() };
    let mut rules:Vec<_>=cfg.sources().flat_map(|s|&s.decisions).filter(|r|r.eligible(&elig)).collect();
    if rules.is_empty(){return;}
    let Some(home)=&self.deps.data_home else{return};
    let Some(c)=crate::decision::config(home).await.filter(|c|c.allow_hooks) else{return};
    if rules.len()>MAX_QUESTIONS {
      self.notify(&format!("Too many afterTurn decision rules (maximum {MAX_QUESTIONS}); evaluating first {MAX_QUESTIONS}"));
      rules.truncate(MAX_QUESTIONS);
    }
    let read:Vec<_>=tools.iter().filter(|t|t["kind"]=="read").flat_map(|t|t["locations"].as_array().into_iter().flatten()).filter_map(|v|rel(v.as_str()?)).collect();
    let meta:Vec<_>=tools.iter().map(|t|json!({"kind":t["kind"],"status":t["status"]})).collect();
    let state=json!({"cwd":cfg.root,"agent":self.agent,"turn_files":files,"read_files":read,"turn_tools":meta}).to_string();
    let questions=rules.iter().enumerate().map(|(i,r)|(i.to_string(),r.question.clone())).collect();
    match crate::decision::run(home,DecisionRequest{state,questions,timeout_ms:None},Some(&c)).await {
      Ok(s)=>for (i,r) in rules.iter().enumerate(){if s.get(&i.to_string()).is_some_and(|v|*v>=r.threshold){reasons.push(r.message.clone());}},
      Err(e)=>self.log(&format!("hooks: afterTurn not evaluated: {e}")),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::agent_ext::agent_ext;

  fn mk_skill(dir: &Path, name: &str) -> Skill {
    let folder = dir.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("SKILL.md");
    std::fs::write(&path, format!("---\nname: {name}\ndescription: test {name}\n---\nbody\n")).unwrap();
    Skill { name: name.into(), description: format!("test {name}"), routing: true, disable_model_invocation: false, hint: None, path, body: "body".into() }
  }

  #[test]
  fn antigravity_reaches_global_shared_skills_via_skills_json_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("work");
    std::fs::create_dir_all(cwd.join(".git")).unwrap();
    let ui_craft = mk_skill(&home.join(".agents/skills"), "ui-craft");
    let excluded = mk_skill(&home.join(".agents/skills"), "debug");
    let proj = mk_skill(&cwd.join(".agents/skills"), "lab-shot");

    let ext = agent_ext("antigravity").unwrap();
    let shared = SharedPlaces::new(&home.to_string_lossy(), &cwd.to_string_lossy());

    // Without skills.json, project skills reach Antigravity natively while global shared skills do not.
    let entries = load_manifest_entries(ext, Some(&shared), Some(&home));
    assert!(shared_skill_reaches_agent(ext, Some(&home), Some(&shared), &entries, &proj));
    assert!(!shared_skill_reaches_agent(ext, Some(&home), Some(&shared), &entries, &ui_craft));

    // With ~/.gemini/config/skills.json declaring ~/.agents/skills (excluding debug), ui-craft is routed and debug is not.
    let manifest = home.join(".gemini/config/skills.json");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, r#"{"entries":[{"path":"~/.agents/skills","exclude":["debug"]}]}"#).unwrap();
    let entries = load_manifest_entries(ext, Some(&shared), Some(&home));
    assert!(shared_skill_reaches_agent(ext, Some(&home), Some(&shared), &entries, &ui_craft));
    assert!(!shared_skill_reaches_agent(ext, Some(&home), Some(&shared), &entries, &excluded));
  }

  #[cfg(unix)]
  #[test]
  fn claude_and_hermes_reach_shared_skills_when_linked() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let cwd = tmp.path().join("work");
    std::fs::create_dir_all(cwd.join(".git")).unwrap();
    let ui_craft = mk_skill(&home.join(".agents/skills"), "ui-craft");
    let unlinked = mk_skill(&home.join(".agents/skills"), "dig");
    let proj = mk_skill(&cwd.join(".agents/skills"), "lab-shot");

    let shared = SharedPlaces::new(&home.to_string_lossy(), &cwd.to_string_lossy());
    let claude = agent_ext("claude").unwrap();
    let hermes = agent_ext("hermes").unwrap();

    // Unlinked shared skills stay hidden for Claude (global + project) and Hermes (global).
    assert!(!shared_skill_reaches_agent(claude, Some(&home), Some(&shared), &[], &ui_craft));
    assert!(!shared_skill_reaches_agent(claude, Some(&home), Some(&shared), &[], &proj));
    assert!(!shared_skill_reaches_agent(hermes, Some(&home), Some(&shared), &[], &ui_craft));
    assert!(shared_skill_reaches_agent(hermes, Some(&home), Some(&shared), &[], &proj));

    // Linking ~/.claude/skills/ui-craft, .claude/skills/lab-shot, and ~/.hermes/skills/ui-craft enables routing.
    std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
    std::fs::create_dir_all(cwd.join(".claude/skills")).unwrap();
    std::fs::create_dir_all(home.join(".hermes/skills")).unwrap();
    std::os::unix::fs::symlink(ui_craft.dir(), home.join(".claude/skills/ui-craft")).unwrap();
    std::os::unix::fs::symlink(proj.dir(), cwd.join(".claude/skills/lab-shot")).unwrap();
    std::os::unix::fs::symlink(ui_craft.dir(), home.join(".hermes/skills/ui-craft")).unwrap();

    assert!(shared_skill_reaches_agent(claude, Some(&home), Some(&shared), &[], &ui_craft));
    assert!(!shared_skill_reaches_agent(claude, Some(&home), Some(&shared), &[], &unlinked));
    assert!(shared_skill_reaches_agent(claude, Some(&home), Some(&shared), &[], &proj));
    assert!(shared_skill_reaches_agent(hermes, Some(&home), Some(&shared), &[], &ui_craft));
  }
}
