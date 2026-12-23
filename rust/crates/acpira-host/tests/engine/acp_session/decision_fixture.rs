use serde_json::{Value,json};
use std::{io::{BufRead,BufReader,Read,Write},net::TcpListener,sync::{Arc,Mutex},path::Path};

/// A loopback scorer. Record the complete wire body so tests can assert privacy and batching.
pub(crate) fn scorer(home:&Path,limit:usize)->Arc<Mutex<Vec<Value>>> {
  delayed_scorer(home,limit,0)
}
pub(crate) fn delayed_scorer(home:&Path,limit:usize,delay_ms:u64)->Arc<Mutex<Vec<Value>>> {
  let socket=TcpListener::bind("127.0.0.1:0").unwrap(); let url=format!("http://{}",socket.local_addr().unwrap());
  let config=json!({"enabled":true,"allowHooks":true,"primary":{"via":"fixture","model":"m","protocol":"systemone"},"skillRouting":{"enabled":true}});
  std::fs::write(home.join("providers.json"),json!({"providers":[{"id":"fixture","baseUrl":url}],"decisionModel":config}).to_string()).unwrap();
  std::fs::write(home.join("secrets.json"),r#"{"acpira.provider.fixture":"mock"}"#).unwrap();
  let seen=Arc::new(Mutex::new(Vec::new())); let calls=seen.clone();
  std::thread::spawn(move||for stream in socket.incoming().take(limit){let mut s=stream.unwrap();let mut r=BufReader::new(&mut s);let mut size=0;
    for line in r.by_ref().lines() {
      let l = line.unwrap().to_lowercase();
      if l.is_empty() {
        break;
      }
      if let Some(n) = l.strip_prefix("content-length:") {
        size = n.trim().parse().unwrap();
      }
    }
    let mut buf=vec![0;size];r.read_exact(&mut buf).unwrap();let req:Value=serde_json::from_slice(&buf).unwrap();
    let scores:serde_json::Map<_,_>=req["questions"].as_object().unwrap().keys().map(|k|(k.clone(),json!({"noul":0.95}))).collect();calls.lock().unwrap().push(req);
    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
    let b=json!({"answers":scores}).to_string();let _=write!(s,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",b.len());
  });seen
}
