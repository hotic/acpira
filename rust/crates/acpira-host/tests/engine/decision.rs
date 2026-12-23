use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener, path::Path, process::{Command, Output, Stdio}, sync::Arc};
use acpira_host::{accounts::account_store::FileVault, providers::ProviderStore};
use serde_json::{Value,json};

fn cli(home:&Path,input:&[u8])->Output {
  let mut child=Command::new(env!("CARGO_BIN_EXE_acpira")).arg("decide").arg("--home").arg(home).args(["--timeout-ms","1500"]).env("ACPIRA_PROXY","off").env("NO_PROXY","*").env("no_proxy","*").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
  let mut pipe=child.stdin.take().unwrap(); let _=pipe.write_all(input); drop(pipe); child.wait_with_output().unwrap()
}
#[tokio::test]
async fn decision_cli_and_origin_bound_vault() {
  let tmp=tempfile::tempdir().unwrap(); let home=tmp.path(); let vault=Arc::new(FileVault::new(home.join("secrets.json"),Arc::new(|_|{})));
  let store=ProviderStore::new(home,vault.clone()); let req=br#"{"state":"private-state","questions":{"q":"A question?"}}"#;
  assert_eq!(cli(home,req).status.code(),Some(2)); assert_eq!(cli(home,&vec![b'x';65537]).status.code(),Some(1));
  let server=TcpListener::bind("127.0.0.1:0").unwrap(); let url=format!("http://{}",server.local_addr().unwrap());
  let action=|url:&str, keys:Value|serde_json::from_value(json!({"kind":"decisionModel","config":{"enabled":true,"primary":{"protocol":"systemone","model":"m","baseUrl":url}},"keys":keys})).unwrap();
  store.apply(action(&url,json!({"primary":"fixture-secret"}))).await.unwrap(); assert_eq!(store.view().await.decision_keys,["primary"]);
  assert!(!std::fs::read_to_string(home.join("providers.json")).unwrap().contains("fixture-secret"));
  let serve=std::thread::spawn(move ||{for (status,body) in [("200 OK",r#"{"answers":{"q":{"noul":1}}}"#),("401 Denied","fixture-secret private-state")] {let(mut s,_)=server.accept().unwrap(); let mut input = BufReader::new(&mut s);
    let mut size = 0;
    for line in input.by_ref().lines() {
      let line = line.unwrap();
      if line.is_empty() { break; }
      if let Some((name, value)) = line.split_once(':') && name.eq_ignore_ascii_case("content-length") { size = value.trim().parse().unwrap(); }
    }
    input.read_exact(&mut vec![0; size]).unwrap(); write!(s,"HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();}});
  let ok=cli(home,req); assert_eq!(ok.status.code(),Some(0),"{}",String::from_utf8_lossy(&ok.stderr)); assert_eq!(serde_json::from_slice::<Value>(&ok.stdout).unwrap()["scores"]["q"],1.0);
  let failed=cli(home,req); assert_eq!(failed.status.code(),Some(1)); assert!(failed.stdout.is_empty()); assert_eq!(String::from_utf8_lossy(&failed.stderr).trim(),"decision: Unauthorized"); serve.join().unwrap();
  store.apply(action("https://other.example.com",json!({}))).await.unwrap();assert!(store.view().await.decision_keys.is_empty());assert!(vault.get("acpira.decision.primary").await.unwrap().is_none());
}
