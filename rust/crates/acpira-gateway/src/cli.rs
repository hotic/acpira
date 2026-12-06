//! acpira gateway pair [--home DIR]                                     open a pairing window; QR code and link
//! acpira gateway devices | status [--json] [--home DIR]                paired devices, who is online on which path
//! acpira gateway revoke ID [--home DIR]                                forget a device (an id prefix will do)
//! acpira gateway stop [--home DIR]                                     stop the gateway (its engine keeps running)
//! acpira gateway try LINK [--home DIR]                                 act as a device: pair, connect, list sessions
//! acpira gateway push-check TEAM [--topic ID] [--sandbox] [--home DIR]  whether APNs takes the key in <home>/apns/
//! acpira gateway allow-lan                                             Windows, elevated: the firewall rule (firewall.rs)
//!
//! The gateway itself runs inside the engine (acpira-host `devices/host.rs`); these talk to it over its control channel.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::control::{self, Request};
use crate::gateway::VERSION;
use crate::store::Paths;
use acpira_net::endpoint::{self, ALPN_LINK, Options, Relays};
use acpira_net::frame::FrameKind;
use acpira_net::link::{self, Control};
use acpira_net::pair::{self, DeviceKind, PairReply};
use acpira_net::ticket::PairTicket;
use acpira_net::identity;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

fn flag(args: &[String], name: &str) -> Option<String> {
  args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// The data root as the engine resolves it: `--home`, else ACPIRA_HOME, else `.acpira` in the user's home
/// (USERPROFILE on Windows)
fn home(args: &[String]) -> PathBuf {
  if let Some(h) = flag(args, "--home") {
    return std::path::absolute(&h).unwrap_or_else(|_| PathBuf::from(h));
  }
  let user = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
  std::env::var("ACPIRA_HOME")
    .ok()
    .filter(|s| !s.trim().is_empty())
    .map(PathBuf::from)
    .unwrap_or_else(|| PathBuf::from(user).join(".acpira"))
}

/// Runs the command line `args` (what follows `acpira gateway`) to its end; the exit code
pub fn main(args: Vec<String>) -> i32 {
  let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
    Ok(rt) => rt,
    Err(e) => {
      eprintln!("acpira gateway: {e}");
      return 1;
    }
  };
  rt.block_on(dispatch(args))
}

async fn dispatch(args: Vec<String>) -> i32 {
  let r = match args.first().map(String::as_str) {
    Some("pair") => pair_cmd(&args).await,
    Some("devices") | Some("status") => status_cmd(&args).await,
    Some("revoke") => revoke_cmd(&args).await,
    Some("stop") => control::request(&Paths::new(&home(&args)).socket, &Request::Stop).await.map(|_| ()),
    Some("try") => try_cmd(&args).await,
    Some("push-check") => push_check(&args).await,
    // Not for the command line: the gateway starts this copy elevated (firewall.rs `allow`)
    Some("allow-lan") => crate::firewall::write_rules(),
    // The login service of builds up to 2.0.6 ran `gateway run`: the engine runs the gateway now
    Some("run") => Err(anyhow!("the gateway runs inside the engine now (`acpira serve`); turn remote access on in the settings")),
    _ => {
      eprintln!("usage: acpira gateway pair | devices | status [--json] | revoke ID | stop | try LINK | push-check TEAM   [--home DIR]");
      return 2;
    }
  };
  match r {
    Ok(()) => 0,
    Err(e) => {
      eprintln!("acpira gateway: {e:#}");
      1
    }
  }
}

async fn push_check(args: &[String]) -> Result<()> {
  let team = args.get(1).filter(|t| !t.starts_with("--")).ok_or_else(|| anyhow!("usage: acpira gateway push-check TEAM [--topic ID] [--sandbox]"))?;
  let topic = flag(args, "--topic").unwrap_or_else(|| "cc.hotic.acpira".into());
  println!("{}", crate::push::check(&home(args), team, &topic, args.iter().any(|a| a == "--sandbox")).await?);
  Ok(())
}

async fn pair_cmd(args: &[String]) -> Result<()> {
  let socket = Paths::new(&home(args)).socket;
  let before = paired_ids(&control::request(&socket, &Request::Status).await?);
  let p = control::request(&socket, &Request::Pair).await?;
  let link = p["link"].as_str().context("no link")?.to_owned();
  print_qr(&link)?;
  println!("{link}\n");
  let code = p["code"].as_str().unwrap_or("");
  if code.len() == 6 {
    println!("Code for a phone on this network: {} {}", code.get(..3).unwrap_or(""), code.get(3..).unwrap_or(""));
  }
  println!("Scan with the Acpira app, or open the link on the other device. Valid for 5 minutes, once.");
  let deadline = Instant::now() + pair::WINDOW;
  while Instant::now() < deadline {
    tokio::time::sleep(Duration::from_millis(500)).await;
    let st = control::request(&socket, &Request::Status).await?;
    if let Some(d) = st["devices"].as_array().into_iter().flatten().find(|d| !before.contains(&d["id"].as_str().unwrap_or("").to_owned())) {
      println!("Paired: {}", d["name"].as_str().unwrap_or("?"));
      return Ok(());
    }
    if st["pairing"].is_null() {
      bail!("the pairing window closed");
    }
  }
  bail!("nothing paired within 5 minutes")
}

fn paired_ids(st: &Value) -> Vec<String> {
  st["devices"].as_array().into_iter().flatten().filter_map(|d| d["id"].as_str().map(str::to_owned)).collect()
}

fn print_qr(text: &str) -> Result<()> {
  use qrcode::render::unicode::Dense1x2;
  let code = qrcode::QrCode::new(text.as_bytes()).map_err(|e| anyhow!("{e}"))?;
  // Light modules drawn dark: a terminal's dark background reads as the code's light quiet zone
  println!("{}", code.render::<Dense1x2>().dark_color(Dense1x2::Light).light_color(Dense1x2::Dark).quiet_zone(true).build());
  Ok(())
}

async fn status_cmd(args: &[String]) -> Result<()> {
  let mut st = control::request(&Paths::new(&home(args)).socket, &Request::Status).await?;
  if args.iter().any(|a| a == "--json") {
    // A printed status ends up in bug reports: the relay tokens are named as set, not shown
    if let Some(relays) = st.get_mut("relays").and_then(Value::as_object_mut) {
      if relays.get("token").is_some_and(|t| !t.is_null()) {
        relays.insert("token".into(), "(set)".into());
      }
      for t in relays.get_mut("tokens").and_then(Value::as_object_mut).into_iter().flat_map(|ts| ts.values_mut()) {
        *t = "(set)".into();
      }
    }
    println!("{}", serde_json::to_string_pretty(&st)?);
    return Ok(());
  }
  println!("{}  {}  relay {} ({})", st["name"].as_str().unwrap_or(""), short(st["id"].as_str().unwrap_or("")), st["relay"].as_str().unwrap_or("none"), if st["relayConnected"] == true { "up" } else { "down" });
  if let Some(p) = st["pairing"].as_object() {
    println!("pairing open, {} s left", p.get("expiresInMs").and_then(Value::as_u64).unwrap_or(0) / 1000);
  }
  let devices = st["devices"].as_array().cloned().unwrap_or_default();
  if devices.is_empty() {
    println!("no paired devices");
  }
  for d in devices {
    let state = if d["online"] == true { format!("online via {}", d["path"].as_str().unwrap_or("?")) } else { "offline".to_owned() };
    println!("  {}  {:<24} {:<8} {}", short(d["id"].as_str().unwrap_or("")), d["name"].as_str().unwrap_or(""), d["kind"].as_str().unwrap_or(""), state);
  }
  Ok(())
}

fn short(id: &str) -> &str {
  id.get(..10).unwrap_or(id)
}

async fn revoke_cmd(args: &[String]) -> Result<()> {
  let prefix = args.get(1).filter(|a| !a.starts_with("--")).context("revoke which device? (an id from `acpira gateway devices`)")?;
  let socket = Paths::new(&home(args)).socket;
  let ids = paired_ids(&control::request(&socket, &Request::Status).await?);
  let hits: Vec<&String> = ids.iter().filter(|id| id.starts_with(prefix.as_str())).collect();
  let [id] = hits.as_slice() else { bail!("{} devices match {prefix}", hits.len()) };
  control::request(&socket, &Request::Revoke { id: (*id).clone() }).await?;
  println!("revoked {}", short(id));
  Ok(())
}

/// A device's side, for trying a gateway from another machine (or another home on this one): pair with a link once,
/// then connect, list the sessions and measure the path
async fn try_cmd(args: &[String]) -> Result<()> {
  let link = args.get(1).filter(|a| !a.starts_with("--")).context("try which link?")?;
  let ticket = PairTicket::decode(link)?;
  let home = home(args);
  let dir = Paths::new(&home).dir;
  let me = identity::load_or_create(&dir.join("client.key"))?;
  let t0 = Instant::now();
  let ep = endpoint::bind(Options { secret: me, relays: Relays::N0, alpns: vec![], bind: None, port: None, bypass: None }).await?;
  // The computer's own relays ask for tokens only the link carries
  for r in &ticket.relay_tokens {
    endpoint::admit_relay(&ep, &r.url, &r.token).await;
  }
  let known = dir.join("computers.json");
  let mut computers: Vec<Value> = acpira_host_base::json_file::read_json(&known).and_then(|v| v.as_array().cloned()).unwrap_or_default();
  let id = ticket.id.to_string();
  if !computers.iter().any(|c| c["id"] == id.as_str()) {
    let name = crate::gateway::computer_name();
    match pair::pair_with(&ep, &ticket, &name, DeviceKind::Computer, VERSION, Duration::from_secs(20)).await? {
      PairReply::Paired { name, .. } => {
        println!("paired with {name} in {:.2} s", t0.elapsed().as_secs_f64());
        computers.push(json!({ "id": id, "name": name }));
        acpira_host_base::json_file::write_json_strict(&known, &Value::Array(computers))?;
      }
      PairReply::Refused { reason } => bail!("{reason}"),
    }
  }
  let t1 = Instant::now();
  let conn = endpoint::dial(&ep, ticket.endpoint_addr(), ALPN_LINK, Duration::from_secs(20)).await?;
  println!("connected in {:.2} s via {:?}", t1.elapsed().as_secs_f64(), endpoint::selected_path(&conn));
  let (mut tx, mut rx) = link::open_envelopes(&conn).await?;
  let hello = json!({
    "type": "hello", "protocolVersion": acpira_shared::sidecar::SIDECAR_PROTOCOL_VERSION, "requestId": "try",
    "client": { "name": "acpira gateway try", "version": VERSION, "capabilities": [] },
    "env": { "hostLanguage": "en" }, "settings": {},
  });
  tx.send(FrameKind::Envelope, hello.to_string().as_bytes()).await?;
  let mut sessions: Option<Vec<Value>> = None;
  let deadline = Instant::now() + Duration::from_secs(20);
  while sessions.is_none() && Instant::now() < deadline {
    let Some((kind, body)) = tokio::time::timeout(Duration::from_secs(20), rx.next()).await.map_err(|_| anyhow!("no answer"))?? else { bail!("closed: {:?}", conn.close_reason()) };
    let v: Value = serde_json::from_slice(&body)?;
    match (kind, v["type"].as_str().unwrap_or("")) {
      (FrameKind::Control, _) => println!("control: {}", format_control_for_log(&v)),
      (_, "helloOk") => {
        println!("engine {} ready in {:.2} s", v["sidecar"]["version"].as_str().unwrap_or("?"), t1.elapsed().as_secs_f64());
        for e in [
          json!({ "type": "attachView", "viewId": "list", "host": "sidebar", "initial": { "empty": true } }),
          json!({ "type": "webviewMessage", "viewId": "list", "message": { "type": "ready" } }),
        ] {
          tx.send(FrameKind::Envelope, e.to_string().as_bytes()).await?;
        }
      }
      (_, "helloReject") => bail!("engine refused: {}", v["reason"]),
      (_, "hostMessage") if v["message"]["type"] == "init" => sessions = v["message"]["state"]["sessions"].as_array().cloned(),
      _ => {}
    }
  }
  let sessions = sessions.context("no session list within 20 s")?;
  println!("{} sessions; newest:", sessions.len());
  for s in sessions.iter().take(5) {
    println!("  {}  {}", s["agent"].as_str().unwrap_or(""), s["title"].as_str().unwrap_or(""));
  }
  let mut rtts = Vec::new();
  for n in 0..5 {
    let t = Instant::now();
    tx.send(FrameKind::Control, &link::control(&Control::Ping { n })).await?;
    loop {
      let Some((kind, body)) = rx.next().await? else { bail!("closed") };
      if kind == FrameKind::Control && serde_json::from_slice::<Control>(&body).ok() == Some(Control::Pong { n }) {
        break;
      }
    }
    rtts.push(t.elapsed().as_secs_f64() * 1000.0);
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
  println!("ping {:?} ms; path now {:?}", rtts.iter().map(|r| r.round()).collect::<Vec<_>>(), endpoint::selected_path(&conn));
  conn.close(0u32.into(), b"done");
  ep.close().await;
  Ok(())
}

/// Formats a control frame for diagnostic CLI output without leaking relay or push tokens
fn format_control_for_log(v: &Value) -> String {
  match serde_json::from_value::<Control>(v.clone()) {
    Ok(Control::Addresses { relay, relay_tokens, addrs }) => {
      format!("addresses(relay={}, addrs={}, relayTokens={})", relay.as_deref().unwrap_or("none"), addrs.len(), relay_tokens.len())
    }
    Ok(Control::Welcome { name, version, protocol, features }) => {
      format!("welcome(name={name:?}, version={version:?}, protocol={protocol}, features={features:?})")
    }
    Ok(Control::Ping { n }) => format!("ping(n={n})"),
    Ok(Control::Pong { n }) => format!("pong(n={n})"),
    Ok(Control::Denied { what }) => format!("denied(what={what:?})"),
    Ok(Control::Push { target }) => format!("push(registered={})", target.is_some()),
    Ok(Control::Live { session, target }) => format!("live(session={session:?}, registered={})", target.is_some()),
    Err(_) => format!("control(type={:?})", v["type"].as_str().unwrap_or("unknown")),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_net::link::RelayToken;

  #[test]
  fn format_control_for_log_redacts_relay_tokens_and_secrets() {
    let secret = "super-secret-relay-token-xyz";
    let addrs = serde_json::to_value(Control::Addresses {
      relay: Some("https://relay.example.com/".into()),
      relay_tokens: vec![RelayToken { url: "https://relay.example.com/".into(), token: secret.into() }],
      addrs: vec!["203.0.113.10:42424".into(), "203.0.113.11:42424".into()],
    })
    .unwrap();
    let out = format_control_for_log(&addrs);
    assert!(!out.contains(secret), "relay token must never appear in diagnostic output: {out}");
    assert!(out.contains("relay=https://relay.example.com/"), "{out}");
    assert!(out.contains("addrs=2"), "{out}");
    assert!(out.contains("relayTokens=1"), "{out}");

    // Push registrations and unknown control frames also omit secret payloads
    let push = json!({ "type": "push", "target": { "token": secret, "topic": "cc.hotic.acpira", "team": "TEAM", "sandbox": false } });
    let push_out = format_control_for_log(&push);
    assert!(!push_out.contains(secret), "push token must never appear: {push_out}");
    assert!(push_out.contains("registered=true"), "{push_out}");

    let unknown = json!({ "type": "futureFrame", "relayTokens": [{ "url": "https://relay.example.com/", "token": secret }] });
    let unknown_out = format_control_for_log(&unknown);
    assert!(!unknown_out.contains(secret), "unknown frame must not dump raw payload: {unknown_out}");
    assert!(unknown_out.contains("futureFrame"), "{unknown_out}");
  }
}
