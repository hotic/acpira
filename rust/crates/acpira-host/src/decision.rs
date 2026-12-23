//! Decision traffic belongs to the engine's own data root. Sender-specific SSH settings are never consulted.
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};
use acpira_agent::decision::{Endpoint,decide};
use acpira_shared::{decision::{DecisionEndpoint, DecisionError as E, DecisionModelConfig as Config, DecisionRequest, Scores, DEFAULT_TIMEOUT_MS}, providers::{ProvidersFile, PROVIDERS_FILE, SYNCED_FROM_FIELD, provider_secret_key}};
use crate::accounts::account_store::FileVault;
use tokio::sync::Semaphore;
use serde::{Deserialize,Serialize};

static SLOTS: Semaphore = Semaphore::const_new(4);
const SLOTS_NAMES: [&str;2] = ["primary","fallback"];
fn slot_key(slot:&str)->String { format!("acpira.decision.{slot}") }
#[derive(Serialize,Deserialize)]
struct Bound { origin:String, key:String }

fn origin(raw:&str)->Result<String,E>{
  let u=reqwest::Url::parse(raw).map_err(|_|E::Misconfigured)?;
  if !matches!(u.scheme(),"http"|"https") || u.host().is_none() || !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some(){return Err(E::Misconfigured)}
  Ok(u.origin().ascii_serialization())
}
fn pick<'a>(c:&'a Config,slot:&str)->Option<&'a DecisionEndpoint>{ if slot=="primary"{c.primary.as_ref()}else{c.fallback.as_ref()} }
async fn bound(v:&FileVault,slot:&str)->Result<Option<Bound>,E>{
  v.get(&slot_key(slot)).await.map_err(|_|E::Unauthorized)?.map(|s|serde_json::from_str(&s).map_err(|_|E::Unauthorized)).transpose()
}

pub async fn saved_keys(c:Option<&Config>,v:&FileVault)->Vec<String>{
  let mut saved=vec![];
  for slot in SLOTS_NAMES { if let Some(o)=c.and_then(|c|pick(c,slot)).and_then(|e|e.base_url.as_deref()).and_then(|u|origin(u).ok())
    && bound(v,slot).await.ok().flatten().is_some_and(|b|b.origin==o && !b.key.is_empty()){saved.push(slot.to_owned());} }
  saved
}
/// Called under providers.json's lock; the saved key is self-describing even between the two atomic writes.
pub async fn update(file:&ProvidersFile, c:&Config, v:&FileVault, keys:&BTreeMap<String,String>)->anyhow::Result<()> {
  c.validate()?;
  if keys.keys().any(|k|!SLOTS_NAMES.contains(&k.as_str())){return Err(E::Misconfigured.into());}
  let mut bindings=vec![];
  for slot in SLOTS_NAMES {
    let ep=pick(c,slot);
    if let Some(id)=ep.and_then(|e|e.via.as_deref()) && !file.providers.iter().any(|p| p.id==id && !p.extra.contains_key(SYNCED_FROM_FIELD)){return Err(E::Misconfigured.into());}
    let o=ep.and_then(|e|e.base_url.as_deref()).map(origin).transpose()?;
    let key=keys.get(slot).map(|s|s.trim());
    if key.is_some_and(|s|!s.is_empty()) && o.is_none(){return Err(E::Misconfigured.into());}
    bindings.push((slot,o,key));
  }
  for (slot,o,key) in bindings {
    let name=slot_key(slot);
    match (o.as_ref(),key){
      (Some(o),Some(k)) if !k.is_empty()=>v.store(&name,&serde_json::to_string(&Bound{origin:o.clone(),key:k.into()})?).await?,
      _ if v.get(&name).await?.is_some() && (key.is_some() || bound(v,slot).await?.is_none_or(|b|Some(&b.origin)!=o.as_ref()))=>v.delete(&name).await?,
      _=>{}
    }
  }
  Ok(())
}
async fn resolve(ep:&DecisionEndpoint,slot:&str,f:&ProvidersFile,v:&FileVault)->Result<Endpoint,E>{
  let (o,k)=match (&ep.via,&ep.base_url){
    (Some(id),None)=>{let p=f.providers.iter().find(|p|p.id==*id && p.enabled && !p.extra.contains_key(SYNCED_FROM_FIELD)).ok_or(E::Misconfigured)?;
      (origin(&p.base_url)?,v.get(&provider_secret_key(id)).await.map_err(|_|E::Unauthorized)?.filter(|k|!k.is_empty()).ok_or(E::Unauthorized)?)},
    (None,Some(raw))=>{let o=origin(raw)?; let b=bound(v,slot).await?.filter(|b|b.origin==o && !b.key.is_empty()).ok_or(E::Unauthorized)?; (o,b.key)},
    _=>return Err(E::Misconfigured),
  };
  Ok(Endpoint{origin:o,key:k,model:ep.model.clone(),protocol:ep.protocol})
}
async fn settings(home:&Path)->Result<ProvidersFile,E>{
  match tokio::fs::read(home.join(PROVIDERS_FILE)).await {Ok(b)=>serde_json::from_slice(&b).map_err(|_|E::Misconfigured),Err(e) if e.kind()==std::io::ErrorKind::NotFound=>Err(E::Disabled),Err(_)=>Err(E::Misconfigured)}
}
pub async fn config(home:&Path)->Option<Config>{settings(home).await.ok()?.decision_model.filter(|c| c.enabled && c.primary.is_some() && c.validate().is_ok())}

pub async fn run(home:&Path,req:DecisionRequest,expected:Option<&Config>)->Result<Scores,E>{
  req.validate()?; let timeout=Duration::from_millis(req.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS));
  let deadline=tokio::time::Instant::now()+timeout;
  tokio::time::timeout_at(deadline,async {
    let permit=SLOTS.acquire().await.map_err(|_|E::Transport)?;
    let f=settings(home).await?; let c=f.decision_model.as_ref().filter(|c|c.enabled).ok_or(E::Disabled)?;
    if expected.is_some_and(|before|before!=c){return Err(E::Disabled);}
    c.validate()?;
    let v=FileVault::new(home.join("secrets.json"),Arc::new(|_|{}));
    let primary=resolve(c.primary.as_ref().ok_or(E::Misconfigured)?,"primary",&f,&v).await?;
    let fallback=match &c.fallback {Some(e)=>Some(resolve(e,"fallback",&f,&v).await?),None=>None};
    // The blocking worker owns its permit until the underlying socket deadline, even if the caller cancels.
    tokio::task::spawn_blocking(move || { let _permit=permit; decide(&req,&primary,fallback.as_ref(),deadline.into_std(),crate::net_proxy::ureq_config) }).await.map_err(|_|E::Transport)?
  }).await.map_err(|_|E::Timeout)?
}
