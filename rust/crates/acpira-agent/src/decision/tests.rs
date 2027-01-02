use super::*;
use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener, thread};
use std::sync::mpsc;

fn fixture(protocol: P, status: &str, extra: &str, delay: u64, body: &str) -> (Endpoint, mpsc::Receiver<(String,Value)>) {
  let listener = TcpListener::bind("127.0.0.1:0").unwrap();
  let origin = format!("http://{}",listener.local_addr().unwrap());
  let response = format!("HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
  let (tx,rx) = mpsc::channel();
  thread::spawn(move || {
    let (mut stream,_) = listener.accept().unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut headers = String::new(); let mut size = 0;
    loop { let mut s = String::new(); if reader.read_line(&mut s).unwrap()==0 || s=="\r\n" { break; }
      let lower=s.to_lowercase(); if let Some(n)=lower.strip_prefix("content-length:") {size=n.trim().parse().unwrap();} headers.push_str(&lower); }
    let mut buf=vec![0;size]; reader.read_exact(&mut buf).unwrap();
    let _ = tx.send((headers,serde_json::from_slice(&buf).unwrap()));
    thread::sleep(Duration::from_millis(delay)); let _=stream.write_all(response.as_bytes());
  });
  (Endpoint{origin, protocol, key:"fixture".into(), model:"m".into()},rx)
}
const GOOD:&str=r#"{"answers":{"a":{"noul":0.8}}}"#;
fn request()->DecisionRequest { DecisionRequest{state: format!("开头{}结尾界","x".repeat(MAX_STATE)),questions:[("a".into(),"question".into())].into(),timeout_ms:None} }
fn call(e:&Endpoint,f:Option<&Endpoint>,ms:u64)->Result<Scores,E>{decide(&request(),e,f,Instant::now()+Duration::from_millis(ms),|b| b.proxy(None))}
#[test]
fn protocols_have_distinct_wire_auth_and_utf8_state() {
  for p in [P::Systemone,P::GeminiDecisions] {
    let (e,rx)=fixture(p,"200 OK","",0,GOOD); assert_eq!(call(&e,None,2000).unwrap()["a"],0.8);
    let (h,v)=rx.recv().unwrap(); let q=json!({"a":{"type":"noul","instructions":"question"}});
    let sent = match p {
      P::Systemone=>{assert!(h.starts_with("post /v1/systemone ")); assert!(h.contains("authorization: bearer fixture")); assert_eq!(v["model"],"m"); assert_eq!(v["questions"],q); v["state"].as_str().unwrap().to_owned()},
      P::GeminiDecisions=>{assert!(h.starts_with("post /v1beta/decisions ")); assert!(h.contains("x-goog-api-key: fixture")); assert_eq!(v["model"],"m"); assert_eq!(v["questions"],q); v["input"][0]["text"].as_str().unwrap().to_owned()},
    };
    assert!(sent.len() <= MAX_STATE, "fitted state exceeded MAX_STATE: {}", sent.len());
    assert!(sent.starts_with("开头x") && sent.contains("\n…\n") && sent.ends_with("x结尾界"), "expected head and tail preserved, got len {}", sent.len());
  }
}
#[test]
fn only_transient_failure_retries_explicit_fallback() {
  for (status,delay) in [("503 Unavailable",0),("200 OK",800)] {
    let (a,_)=fixture(P::Systemone,status,"",delay,GOOD); let (b,rx)=fixture(P::GeminiDecisions,"200 OK","",0,GOOD);
    assert!(call(&a,Some(&b),600).is_ok()); assert!(rx.try_recv().is_ok());
  }
}
#[test]
fn rejects_bad_scores_auth_and_redirects_without_resending() {
  let guard=TcpListener::bind("127.0.0.1:0").unwrap(); guard.set_nonblocking(true).unwrap();
  let origin=format!("http://{}",guard.local_addr().unwrap()); let fallback=Endpoint{origin:origin.clone(),protocol:P::GeminiDecisions,model:"m".into(),key:"other".into()};
  for (status,body,err) in [("401 Denied","sensitive",E::Unauthorized),("403 Denied","sensitive",E::Unauthorized),("307 Redirect","",E::Protocol),("429 Busy","",E::Protocol),("200 OK","bad",E::Protocol),("200 OK",r#"{"answers":{}}"#,E::PartialResponse),("200 OK",r#"{"answers":{"a":{"noul":1.1}}}"#,E::Protocol),("200 OK",r#"{"answers":{"a":{"noul":"NaN"}}}"#,E::Protocol)] {
    let (e,_)=fixture(P::Systemone,status,&format!("Location: {origin}/other\r\n"),0,body);assert_eq!(call(&e,Some(&fallback),2000),Err(err));
  }
  assert_eq!(guard.accept().unwrap_err().kind(),std::io::ErrorKind::WouldBlock);
}
