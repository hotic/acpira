use super::AcpSession;
use crate::hooks::{HooksConfig,decision::Event};
use acpira_shared::decision::{DecisionRequest, MAX_QUESTIONS};
use serde_json::{Value,json};
use std::path::Path;

use std::collections::{BTreeMap,BTreeSet};
use acpira_agent::skills::{self,Skill};
use super::prompt::Origin;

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
    skills::scan(&places).into_iter().filter(|s|builtin || layers.iter().any(|d|s.path.starts_with(d)) || ext.is_some_and(|e|e.reads_shared_skills(home.as_ref().is_some_and(|h|s.path.starts_with(h.join(".agents/skills")))))).collect()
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
    if auth.allow_hooks && let Some(cfg)=cfg { for src in cfg.sources(){for r in &src.decisions {
      let k=format!("{}:{}",src.plugin.as_ref().map(|p|p.id.as_str()).unwrap_or(""),r.id);
      if r.eligible(Event::BeforePrompt,&self.agent,&[],self.remote_folder().is_none()) && !(r.when.once && pending.once.contains(&k)){rules.push((k,r));}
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

  pub(super) async fn decision_after(&self,cfg:&HooksConfig,turn:&[String],tools:&[Value],reasons:&mut Vec<String>){
    let rel=|s:&str| Path::new(s).strip_prefix(&cfg.root).ok().map(|p|p.to_string_lossy().replace('\\',"/"));
    let files:Vec<_>=turn.iter().filter_map(|s|rel(s)).collect();
    let rules:Vec<_>=cfg.sources().flat_map(|s|&s.decisions).filter(|r|r.eligible(Event::AfterTurn,&self.agent,&files,self.remote_folder().is_none())).collect();
    if rules.is_empty(){return;}
    let Some(home)=&self.deps.data_home else{return};
    let Some(c)=crate::decision::config(home).await.filter(|c|c.allow_hooks) else{return};
    if rules.len()>MAX_QUESTIONS {self.notify("Too many afterTurn decision rules (maximum 32)");return;}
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
