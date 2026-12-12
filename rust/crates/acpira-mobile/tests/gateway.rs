//! acpira-mobile against an in-process gateway bridged to the real engine (acpira-host's persistent server, in process,
//! as the engine runs it), everything on loopback with relays off: pairing by link and by code, hello → helloOk through the
//! bridge, a blob, a probe, and how each way a link ends reaches Swift. No agent runs and nothing leaves the machine

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, reason = "test code")]

use std::path::PathBuf;
use std::sync::{Arc, Once};
use std::time::Duration;

use acpira_gateway::gateway::{Gateway, Opts};
use acpira_host::sidecar::server::{Engine, ServerOpts};
use acpira_mobile::{ComputerAddr, DeviceType, DialStep, Link, LinkEvent, LinkFailure, LinkPath, Node, PairFailure, RelayChoice, decode_link, generate_key, protocol_version};
use acpira_net::endpoint::Relays;
use serde_json::{Value, json};

const LOOPBACK: &str = "127.0.0.1:0";

/// Before any test reads the environment: every test calls this first, and `Once` holds the others until it is set
fn quiet_engine() {
  static ENV: Once = Once::new();
  // SAFETY: every test of this binary waits here before it starts a thread or reads the environment
  ENV.call_once(|| unsafe {
    std::env::set_var("ACPIRA_CATALOG_REFRESH", "0");
    std::env::set_var("ACPIRA_LOGIN_PATH", "0");
  });
}

/// A gateway on loopback and, when `with_engine`, the engine it bridges to; dropped in order by `stop`
struct Desk {
  g: Arc<Gateway>,
  engine: Option<Arc<Engine>>,
  _home: tempfile::TempDir,
}

impl Desk {
  async fn start(with_engine: bool) -> Desk {
    Desk::start_on(with_engine, Relays::Off).await
  }

  async fn start_on(with_engine: bool, relays: Relays) -> Desk {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("agents.json"), "{}").unwrap();
    let engine = with_engine
      .then(|| Engine::persistent(ServerOpts { version: "test".into(), home: home.path().to_path_buf(), log: Arc::new(|_: &str| {}), ignore_client_agents: false, bridge_exe: None }));
    let link: acpira_gateway::engine::Link = match &engine {
      Some(e) => {
        let e = e.clone();
        Arc::new(move |budget| e.link(budget))
      }
      None => acpira_gateway::engine::none(),
    };
    let g = Gateway::start(Opts {
      home: home.path().to_path_buf(),
      engine: link,
      relays: Some(relays),
      bind: Some(LOOPBACK.parse().unwrap()),
      ssh: None,
      plugin_relays: vec![],
      log: Arc::new(|l: &str| eprintln!("gateway: {l}")),
    })
    .await
    .unwrap();
    Desk { g, engine, _home: home }
  }

  /// Where the Bonjour record would say the computer is
  fn addr(&self) -> ComputerAddr {
    ComputerAddr { id: self.g.endpoint().id().to_string(), relay: None, addrs: self.g.endpoint().bound_sockets().iter().map(ToString::to_string).collect(), relay_tokens: vec![] }
  }

  async fn stop(self) {
    self.g.stop().await;
    if let Some(e) = self.engine {
      e.stop("test over").await;
    }
  }
}

async fn phone() -> Arc<Node> {
  Node::start_bound(generate_key().try_into().unwrap(), RelayChoice::Off, Some(LOOPBACK.parse().unwrap())).await.unwrap()
}

/// The next envelope whose `type` is `ty`, skipping everything else
async fn envelope(link: &Link, ty: &str) -> Value {
  let wait = async {
    loop {
      match link.recv().await {
        Ok(Some(LinkEvent::Envelope { line })) => {
          let v: Value = serde_json::from_str(&line).unwrap();
          if v["type"] == ty {
            return v;
          }
        }
        Ok(Some(_)) => {}
        other => panic!("link ended waiting for {ty}: {other:?}"),
      }
    }
  };
  tokio::time::timeout(Duration::from_secs(20), wait).await.unwrap_or_else(|_| panic!("no {ty}"))
}

/// How the link ends, skipping what is still queued before it
async fn end_of(link: &Link) -> Result<Option<LinkEvent>, LinkFailure> {
  let wait = async {
    loop {
      match link.recv().await {
        Ok(Some(_)) => {}
        end => return end,
      }
    }
  };
  tokio::time::timeout(Duration::from_secs(10), wait).await.expect("the link did not end")
}

fn hello() -> String {
  json!({
    "type": "hello", "protocolVersion": protocol_version(), "requestId": "h1",
    "client": { "name": "iPhone", "version": "1.0", "capabilities": ["toast", "notify"] },
    "env": { "hostLanguage": "zh-CN" }, "settings": {},
  })
  .to_string()
}

#[test]
fn pairs_by_link_reaches_the_engine_and_learns_it_was_revoked() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let desk = Desk::start(true).await;
    let link = desk.g.open_pairing().link;
    let named = decode_link(link.clone()).unwrap();
    assert_eq!((named.id.as_str(), named.name.as_str()), (desk.addr().id.as_str(), desk.g.name().as_str()));
    assert_eq!(decode_link("acpira://pair/nope".into()), Err(PairFailure::InvalidLink));

    let node = phone().await;
    let paired = node.pair_link(link.clone(), "Spark 的 iPhone".into(), DeviceType::Phone, "1.0".into(), 10_000).await.unwrap();
    assert_eq!(paired.id, desk.addr().id);
    assert!(!paired.addrs.is_empty(), "somewhere to dial next time");
    assert_eq!(desk.g.status().devices[0].device.id, node.id());
    // The window took one pairing
    assert_eq!(node.pair_link(link, "again".into(), DeviceType::Phone, "1.0".into(), 10_000).await, Err(PairFailure::Closed));

    let to = ComputerAddr { id: paired.id.clone(), relay: paired.relay.clone(), addrs: paired.addrs.clone(), relay_tokens: vec![] };
    // A protocol this gateway does not speak is told apart before any envelope
    match node.connect(to.clone(), protocol_version() + 1, 10_000).await {
      Err(LinkFailure::Incompatible { message }) => assert!(message.contains("update Acpira on the computer"), "{message}"),
      other => panic!("{:?}", other.map(|_| ())),
    }
    // The report carries the computer's version, and goes with the dial that opens a link
    let report = node.dial_report(to.id.clone()).unwrap();
    assert_eq!((report.step, report.protocol), (DialStep::Greeting, Some(protocol_version())));

    let l = node.connect(to.clone(), protocol_version(), 10_000).await.unwrap();
    assert_eq!(node.dial_report(to.id.clone()), None);
    assert_eq!(l.welcome().protocol_version, protocol_version());
    assert_eq!(l.welcome().name, desk.g.name());
    l.send(hello()).await.unwrap();
    let ok = envelope(&l, "helloOk").await;
    let sessions_dir = PathBuf::from(ok["sessionsDir"].as_str().unwrap());
    assert!(desk.g.status().devices[0].online);
    assert!(l.ping(3_000).await.unwrap() < 3_000);
    assert_eq!(l.path(), Some(LinkPath::Lan), "loopback counts as the LAN");

    // A session's image over the link; nothing outside the sessions directory
    std::fs::create_dir_all(sessions_dir.join("s1")).unwrap();
    std::fs::write(sessions_dir.join("s1/shot.png"), vec![9u8; 70_000]).unwrap();
    assert_eq!(l.fetch_blob("s1".into(), "shot.png".into(), 5_000).await.unwrap().len(), 70_000);
    assert!(l.fetch_blob("s1".into(), "../../agents.json".into(), 5_000).await.is_err());

    // What only the computer may send is turned back with its name
    l.send(json!({ "type": "webviewMessage", "viewId": "V", "message": { "type": "setSetting", "key": "proxy", "value": "http://x" } }).to_string()).await.unwrap();
    let denied = tokio::time::timeout(Duration::from_secs(10), async {
      loop {
        if let Ok(Some(LinkEvent::Denied { what })) = l.recv().await {
          return what;
        }
      }
    })
    .await
    .unwrap();
    assert_eq!(denied, "setSetting");

    // Removed on the computer: the live link ends as revoked, and so does the next dial
    assert!(desk.g.revoke(&node.id()).unwrap());
    assert_eq!(end_of(&l).await, Err(LinkFailure::Revoked));
    assert_eq!(l.recv().await, Err(LinkFailure::Revoked), "the end stays");
    assert!(matches!(l.send(hello()).await, Err(LinkFailure::Revoked)));
    // Path events end with the link, after the ones still queued
    tokio::time::timeout(Duration::from_secs(5), async { while l.next_path().await.is_some() {} }).await.expect("path events end with the link");
    match node.connect(to, protocol_version(), 10_000).await {
      Err(e) => assert_eq!(e, LinkFailure::Revoked),
      Ok(_) => panic!("admitted after revocation"),
    }

    node.close().await;
    desk.stop().await;
  });
}

#[test]
fn probes_pass_a_full_envelope_reader_without_losing_frames() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let desk = Desk::start(true).await;
    let node = phone().await;
    node.pair_link(desk.g.open_pairing().link, "phone".into(), DeviceType::Phone, "1".into(), 10_000).await.unwrap();
    let link = node.connect(desk.addr(), protocol_version(), 10_000).await.unwrap();
    link.send(hello()).await.unwrap();
    envelope(&link, "helloOk").await;

    // Each refusal gets one frame. Leave more than READ_AHEAD unread: an in-band Pong can never reach its waiter.
    let request = json!({ "type": "webviewMessage", "viewId": "V", "message": { "type": "setSetting", "key": "proxy", "value": "" } });
    let count = 300;
    link.send(format!("{request}\n").repeat(count)).await.unwrap();
    let (a, b) = tokio::join!(link.ping(3_000), link.ping(3_000));
    a.unwrap();
    b.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
      let mut received = 0;
      while received < count {
        if let LinkEvent::Denied { what } = link.recv().await.unwrap().unwrap() {
          assert_eq!(what, "setSetting");
          received += 1;
        }
      }
    })
    .await
    .unwrap();
    link.close();
    node.close().await;
    desk.stop().await;
  });
}

#[test]
fn pairs_by_code_and_ends_as_offline_when_the_gateway_stops() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let desk = Desk::start(false).await;
    let node = phone().await;
    let code = desk.g.open_pairing().code;
    let wrong = if code == "000000" { "111111" } else { "000000" };
    assert_eq!(node.pair_code(desk.addr(), wrong.into(), "iPad".into(), DeviceType::Tablet, "1.0".into(), 10_000).await, Err(PairFailure::Wrong));
    let spaced = format!("{} {}", code.get(..3).unwrap(), code.get(3..).unwrap());
    let paired = node.pair_code(desk.addr(), spaced, "iPad".into(), DeviceType::Tablet, "1.0".into(), 10_000).await.unwrap();
    assert_eq!(paired.id, desk.addr().id);
    assert_eq!(paired.name, desk.g.name());

    // Remote access turned off while connected
    let l = node.connect(desk.addr(), protocol_version(), 10_000).await.unwrap();
    desk.stop().await;
    assert_eq!(end_of(&l).await, Err(LinkFailure::Offline));

    // Closed from this side: a clean end
    node.close().await;
  });
}

#[test]
fn a_computer_nobody_answers_for_is_offline() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let node = phone().await;
    let stranger = Node::start_bound(generate_key().try_into().unwrap(), RelayChoice::Off, None).await.unwrap().id();
    // Nowhere to dial at all, and an address where nothing listens
    for addrs in [vec![], vec!["127.0.0.1:9".to_owned()]] {
      let t = std::time::Instant::now();
      match node.connect(ComputerAddr { id: stranger.clone(), relay: None, addrs, relay_tokens: vec![] }, protocol_version(), 1_500).await {
        Err(e) => assert_eq!(e, LinkFailure::Offline),
        Ok(_) => panic!("connected to nobody"),
      }
      // The report says the dial itself went unanswered
      assert_eq!(node.dial_report(stranger.clone()).map(|r| r.step), Some(DialStep::Dial));
      assert!(t.elapsed() < Duration::from_secs(5), "the deadline holds: {:?}", t.elapsed());
    }
    assert_eq!(
      node.pair_code(ComputerAddr { id: stranger, relay: None, addrs: vec!["127.0.0.1:9".into()], relay_tokens: vec![] }, "123456".into(), "x".into(), DeviceType::Phone, "1".into(), 1_500).await,
      Err(PairFailure::Unreachable)
    );
    assert!(matches!(node.connect(ComputerAddr { id: "nope".into(), relay: None, addrs: vec![], relay_tokens: vec![] }, 1, 1_000).await, Err(LinkFailure::Other { .. })));
    assert!(matches!(acpira_mobile::start_node(vec![1, 2, 3], RelayChoice::Off).await, Err(acpira_mobile::NodeFailure::BadKey)));
    node.close().await;
  });
}

#[test]
fn a_closed_link_ends_cleanly() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let desk = Desk::start(false).await;
    let node = phone().await;
    node.pair_link(desk.g.open_pairing().link, "p".into(), DeviceType::Phone, "1".into(), 10_000).await.unwrap();
    let l = node.connect(desk.addr(), protocol_version(), 10_000).await.unwrap();
    l.close();
    assert_eq!(end_of(&l).await, Ok(None));
    // And so do the links of a node closed under them (the app went to the background)
    let l = node.connect(desk.addr(), protocol_version(), 10_000).await.unwrap();
    node.close().await;
    assert_eq!(end_of(&l).await, Ok(None));
    desk.stop().await;
  });
}

#[test]
fn non_custom_gateway_sends_addresses_on_open_and_pushes_updates() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let desk = Desk::start(true).await;
    desk.g.endpoint().add_external_addr("192.168.50.10:42424".parse().unwrap()).await;
    // Wait until the endpoint actor publishes the external address before connecting
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while desk.g.addresses().is_none() && tokio::time::Instant::now() < deadline {
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let node = phone().await;
    node.pair_link(desk.g.open_pairing().link, "p".into(), DeviceType::Phone, "1".into(), 10_000).await.unwrap();
    let l = node.connect(desk.addr(), protocol_version(), 10_000).await.unwrap();

    // Initial Control::Addresses arrives immediately after Welcome even without Relays::Custom
    match tokio::time::timeout(Duration::from_secs(5), l.recv()).await.unwrap().unwrap() {
      Some(LinkEvent::Addresses { relay: None, addrs, relay_tokens }) => {
        assert_eq!(addrs, ["192.168.50.10:42424"]);
        assert!(relay_tokens.is_empty());
      }
      other => panic!("expected initial addresses event: {other:?}"),
    }

    // After hello, live address changes on the gateway are pushed after the debounce window
    l.send(hello()).await.unwrap();
    envelope(&l, "helloOk").await;
    desk.g.endpoint().add_external_addr("192.168.50.11:42424".parse().unwrap()).await;
    let pushed = tokio::time::timeout(Duration::from_secs(8), async {
      loop {
        if let Ok(Some(LinkEvent::Addresses { addrs, relay_tokens, .. })) = l.recv().await {
          return (addrs, relay_tokens);
        }
      }
    })
    .await
    .expect("live Control::Addresses push arrived");
    assert!(pushed.0.contains(&"192.168.50.11:42424".to_owned()), "got {:?}", pushed.0);
    assert!(pushed.1.is_empty());

    l.close();
    node.close().await;
    desk.stop().await;
  });
}

#[test]
fn link_open_bounds_dial_and_greeting_under_one_deadline() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    // A peer that accepts the QUIC connection and stream, then stays silent instead of sending Welcome
    let silent = acpira_net::endpoint::bind(acpira_net::endpoint::Options {
      secret: acpira_net::SecretKey::generate(),
      relays: Relays::Off,
      alpns: vec![acpira_net::endpoint::ALPN_LINK.to_vec()],
      bind: Some(LOOPBACK.parse().unwrap()),
      port: None,
      bypass: None,
    })
    .await
    .unwrap();
    let server = {
      let silent = silent.clone();
      tokio::spawn(async move {
        if let Some(incoming) = silent.accept().await
          && let Ok(conn) = incoming.await
          && let Ok((_send, _recv)) = conn.accept_bi().await
        {
          // Hold the stream open without sending codec/Welcome until the client gives up
          conn.closed().await;
        }
      })
    };

    let node = phone().await;
    let to = ComputerAddr {
      id: silent.id().to_string(),
      relay: None,
      addrs: silent.bound_sockets().iter().map(ToString::to_string).collect(),
      relay_tokens: vec![],
    };
    let t = std::time::Instant::now();
    match node.connect(to.clone(), protocol_version(), 1_500).await {
      Err(LinkFailure::Offline) => {}
      other => panic!("expected Offline, got {:?}", other.map(|_| ())),
    }
    let elapsed = t.elapsed();
    let report = node.dial_report(to.id).unwrap();
    assert_eq!(report.step, DialStep::Greeting, "elapsed={elapsed:?} report={report:?}");
    assert!(elapsed < Duration::from_secs(5), "the deadline holds: elapsed={elapsed:?} report={report:?}");

    server.abort();
    node.close().await;
    silent.close().await;
  });
}

#[test]
fn presence_probe_without_hello_does_not_evict_live_session() {
  quiet_engine();
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let desk = Desk::start(true).await;
    let node = phone().await;
    let paired = node.pair_link(desk.g.open_pairing().link, "iPhone".into(), DeviceType::Phone, "1.0".into(), 10_000).await.unwrap();
    let to = ComputerAddr { id: paired.id, relay: paired.relay, addrs: paired.addrs, relay_tokens: vec![] };

    // Session A connects: pre-hello it is admitted, not yet marked live
    let a = node.connect(to.clone(), protocol_version(), 10_000).await.unwrap();
    assert!(!desk.g.status().devices[0].online, "device must not be live before hello");
    a.send(hello()).await.unwrap();
    envelope(&a, "helloOk").await;
    assert!(desk.g.status().devices[0].online);
    assert!(desk.g.status().devices[0].path.is_some(), "path is populated immediately on hello");

    // Presence-style probe B connects, reads Welcome, pings, and closes without sending hello
    let b = node.connect(to.clone(), protocol_version(), 10_000).await.unwrap();
    assert!(b.ping(3_000).await.unwrap() < 3_000);
    b.close();
    assert_eq!(end_of(&b).await, Ok(None));

    // Session A must stay alive, answer pings, and still exchange envelopes with the engine
    assert!(desk.g.status().devices[0].online);
    assert!(a.ping(3_000).await.unwrap() < 3_000);
    a.send(
      [
        json!({ "type": "attachView", "viewId": "V", "host": "sidebar", "initial": { "empty": true } }).to_string(),
        json!({ "type": "webviewMessage", "viewId": "V", "message": { "type": "ready" } }).to_string(),
      ]
      .join("\n"),
    )
    .await
    .unwrap();
    let init = envelope(&a, "hostMessage").await;
    assert_eq!(init["message"]["type"], "init");

    // Session C connects: still pre-hello, so A remains alive until C sends hello
    let c = node.connect(to.clone(), protocol_version(), 10_000).await.unwrap();
    assert!(a.ping(3_000).await.unwrap() < 3_000);
    c.send(hello()).await.unwrap();
    envelope(&c, "helloOk").await;
    assert_eq!(end_of(&a).await, Err(LinkFailure::Offline), "Session C hello must replace Session A");
    assert!(c.ping(3_000).await.unwrap() < 3_000);
    c.close();
    assert_eq!(end_of(&c).await, Ok(None));

    // A pre-hello connection is still tracked in `admitted` and dropped immediately on revoke
    let d = node.connect(to, protocol_version(), 10_000).await.unwrap();
    assert!(desk.g.revoke(&node.id()).unwrap());
    assert_eq!(end_of(&d).await, Err(LinkFailure::Revoked));

    node.close().await;
    desk.stop().await;
  });
}

/// A relay that asks for a token as the only path between the two: the link carries the token, the pairing hands it
/// on, and a later dial with what the app kept gets in and is told again. Needs such a relay on this machine:
/// `iroh-relay --dev` with `access.shared_token = ["<token>"]` in its config, then
/// `ACPIRA_TEST_RELAY=http://127.0.0.1:3340/,<token> cargo test -p acpira-mobile --test gateway token_relay -- --ignored`
#[test]
#[ignore = "needs a local iroh-relay that asks for a token"]
fn a_token_relay_carries_the_pairing_and_the_link() {
  quiet_engine();
  let set = std::env::var("ACPIRA_TEST_RELAY").expect("ACPIRA_TEST_RELAY=<url>,<token>");
  let (url, token) = set.split_once(',').expect("<url>,<token>");
  let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
  rt.block_on(async {
    let desk = Desk::start_on(false, Relays::Custom { urls: vec![url.into()], token: None, tokens: [(url.to_owned(), token.to_owned())].into(), fallback: false }).await;
    assert!(acpira_net::endpoint::online(desk.g.endpoint(), Duration::from_secs(10)).await, "the gateway reaches its relay");
    // The link without its addresses: nothing but the relay joins the two
    let mut ticket = acpira_net::ticket::PairTicket::decode(&desk.g.open_pairing().link).unwrap();
    assert_eq!(ticket.relay_tokens.iter().map(|r| r.token.as_str()).collect::<Vec<_>>(), [token]);
    ticket.addrs.clear();
    // The device's own relays are another matter: an address nothing answers on, so its map lacks the computer's
    let elsewhere = || RelayChoice::Custom { urls: vec!["http://127.0.0.1:9/".into()], token: None };
    let on_relays = |key: Vec<u8>| async move { Node::start_bound(key.try_into().unwrap(), elsewhere(), Some(LOOPBACK.parse().unwrap())).await.unwrap() };

    let key = generate_key();
    let node = on_relays(key.clone()).await;
    let paired = node.pair_link(ticket.link(), "phone".into(), DeviceType::Phone, "1.0".into(), 15_000).await.unwrap();
    assert_eq!(paired.relay.as_deref().map(|r| r.trim_end_matches('/')), Some(url.trim_end_matches('/')));
    assert_eq!(paired.relay_tokens.iter().map(|r| r.token.as_str()).collect::<Vec<_>>(), [token]);
    node.close().await;

    // A later launch: a fresh endpoint and only what the app kept
    let node = on_relays(key).await;
    let to = ComputerAddr { id: paired.id.clone(), relay: paired.relay.clone(), addrs: vec![], relay_tokens: paired.relay_tokens.clone() };
    let l = node.connect(to, protocol_version(), 15_000).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(5), l.recv()).await.unwrap().unwrap() {
      Some(LinkEvent::Addresses { relay, relay_tokens, .. }) => assert_eq!((relay, relay_tokens), (paired.relay.clone(), paired.relay_tokens.clone())),
      other => panic!("{other:?}"),
    }
    l.close();
    desk.stop().await;
  });
}
