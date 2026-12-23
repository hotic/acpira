//! `acpira decide [--home DIR] [--timeout-ms N]` reads one bounded request, emitting only scores or a fixed error.
use acpira_shared::decision::{DecisionError, DecisionRequest};
use std::{io::Read,path::PathBuf};

pub(super) async fn run(args:&[String])->i32 {
  let mut home=None; let mut timeout=None; let mut iter=args.iter();
  while let Some(arg)=iter.next(){
    let Some(v)=iter.next().filter(|s| !s.is_empty() && !s.starts_with("--")) else {return 1};
    match arg.as_str(){"--home" if home.is_none()=>home=Some(PathBuf::from(v)),
      "--timeout-ms" if timeout.is_none()=>match v.parse::<u64>(){Ok(n)=>timeout=Some(n),Err(_)=>return 1},_=>return 1}
  }
  let mut buf=vec![];
  if std::io::stdin().take(65537).read_to_end(&mut buf).is_err() || buf.len()>65536 {eprintln!("Invalid decision input");return 1;}
  let Ok(mut req)=serde_json::from_slice::<DecisionRequest>(&buf) else {eprintln!("Invalid decision input");return 1};
  if timeout.is_some(){req.timeout_ms=timeout;}
  if req.validate().is_err(){eprintln!("Invalid decision input");return 1;}
  let home=home.unwrap_or_else(super::acpira_home);
  match crate::decision::run(&home,req,None).await {
    Ok(scores)=>{println!("{}",serde_json::json!({"scores":scores}));0},
    Err(e)=>{eprintln!("{e}");if matches!(e,DecisionError::Disabled|DecisionError::Misconfigured){2}else{1}}
  }
}
