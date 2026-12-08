//! Notifications for paired phones. A phone in the background has no link (iOS suspends it), so the only way onto its
//! lock screen is Apple's push service: the device sends its APNs registration over its link (`Control::Push`), the
//! engines send what wants the user (`GatewayRequest::Notify`), and the gateway signs the request with the developer's
//! APNs key and posts it. The key is the user's own file under `<ACPIRA_HOME>/apns/` (`AuthKey_<KEY ID>.p8`, as Apple's
//! portal names it) and never leaves this computer; without it nothing is sent.
//!
//! A Live Activity (the running turn on the lock screen and in the Dynamic Island) is updated the same way: the phone
//! starts it and sends that activity's own token (`Control::Live`), the engines send what it shows on every change
//! (`GatewayRequest::Live`), and the gateway posts each as a `liveactivity` push, whoever sits at the computer.
//!
//! APNs speaks HTTP/2 only, which Windows' own curl lacks: the request goes through reqwest with its HTTP/2 enabled, on
//! the rustls and ring the network stack links already, trusting the bundled Mozilla roots as the stack's relay client
//! does (a static Linux build finds no system store it could rely on).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use acpira_host_base::json_file::{read_json, write_json_strict};
use acpira_shared::devices::{LiveNote, LiveState, PushKind, PushNote, PushTarget};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use crate::engine::Log;

/// A provider token stays valid for an hour, and APNs refuses one refreshed more often than every 20 minutes
const TOKEN_LIFE: Duration = Duration::from_secs(40 * 60);
/// The same session and kind again within this is the same news (two engines, a repeated edge)
const REPEAT: Duration = Duration::from_secs(5);
const SEND_WAIT: Duration = Duration::from_secs(20);
/// What the alert carries: APNs takes 4 KB in all, and a lock screen shows a few lines
const MAX_TITLE: usize = 120;
const MAX_BODY: usize = 400;

pub struct Push {
  targets_path: PathBuf,
  targets: parking_lot::Mutex<BTreeMap<String, PushTarget>>,
  key_dir: PathBuf,
  /// The signed provider token and the team it is for
  token: parking_lot::Mutex<Option<ProviderToken>>,
  recent: parking_lot::Mutex<HashMap<(String, PushKind), Instant>>,
  /// The Live Activities the devices show, by device and session. In memory only: an activity does not outlive its turn
  lives: parking_lot::Mutex<HashMap<(String, String), LiveSlot>>,
  /// Live updates in the order the engine sent them: one worker posts them one after another, since an update that
  /// overtook the turn's end would leave the activity on the phone
  live_queue: OnceLock<tokio::sync::mpsc::UnboundedSender<LiveNote>>,
  log: Log,
}

struct LiveSlot {
  /// The activity's own token, with the device's topic, team and environment
  target: PushTarget,
  /// The activity shows a waiting card: the update that takes it away is as urgent as the one that put it there
  waiting: bool,
}

struct ProviderToken {
  team: String,
  made: Instant,
  jwt: String,
}

impl Push {
  /// `devices/push.json` beside `devices.json`, and the key directory `apns/` under the data root
  pub fn load(home: &Path, log: Log) -> Arc<Push> {
    let targets_path = home.join("devices").join("push.json");
    let targets = read_json(&targets_path).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    Arc::new(Push {
      targets_path,
      targets: parking_lot::Mutex::new(targets),
      key_dir: home.join("apns"),
      token: Default::default(),
      recent: Default::default(),
      lives: Default::default(),
      live_queue: OnceLock::new(),
      log,
    })
  }

  /// Whether an APNs key is here, so anything can be sent at all
  pub fn has_key(&self) -> bool {
    find_key(&self.key_dir).is_ok()
  }

  /// A device's registration, or none to stop its notifications
  pub fn set(&self, device: &str, target: Option<PushTarget>) {
    let mut targets = self.targets.lock();
    let changed = match target {
      Some(t) if valid(&t.token) => targets.insert(device.to_owned(), t.clone()).as_ref() != Some(&t),
      Some(_) => return,
      None => targets.remove(device).is_some(),
    };
    if changed {
      self.save(&targets);
    }
  }

  /// A device's Live Activity for a session: where its updates go, or none once the device ended it
  pub fn set_live(&self, device: &str, session: &str, target: Option<PushTarget>) {
    let key = (device.to_owned(), session.to_owned());
    match target {
      Some(target) if valid(&target.token) => drop(self.lives.lock().insert(key, LiveSlot { target, waiting: false })),
      Some(_) => {}
      None => drop(self.lives.lock().remove(&key)),
    }
  }

  /// What a session's Live Activity shows now, or that its turn ended: posted to every device that shows one for it,
  /// in the order the notes arrive
  pub fn live(self: &Arc<Self>, note: LiveNote) {
    if !self.lives.lock().keys().any(|(_, session)| *session == note.session_id) {
      return;
    }
    let queue = self.live_queue.get_or_init(|| {
      let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LiveNote>();
      let me = Arc::downgrade(self);
      tokio::spawn(async move {
        while let Some(note) = rx.recv().await {
          let Some(me) = me.upgrade() else { return };
          me.post_live(&note).await;
        }
      });
      tx
    });
    let _ = queue.send(note);
  }

  async fn post_live(&self, note: &LiveNote) {
    let waiting = note.state.status.is_some();
    let targets: Vec<(String, PushTarget, bool)> = self
      .lives
      .lock()
      .iter_mut()
      .filter(|((_, session), _)| *session == note.session_id)
      .map(|((device, _), slot)| {
        let was_waiting = std::mem::replace(&mut slot.waiting, waiting);
        (device.clone(), slot.target.clone(), note.ended || waiting || was_waiting)
      })
      .collect();
    let payload = live_payload(note, crate::store::now_ms() / 1000);
    for (device, target, urgent) in targets {
      if let Err(e) = self.post_live_to(&device, &note.session_id, &target, urgent, &payload).await {
        (self.log)(&format!("live activity of {}: {e:#}", short(&device)));
      }
    }
    if note.ended {
      self.lives.lock().retain(|(_, session), _| *session != note.session_id);
    }
  }

  /// `urgent`: a waiting card comes or goes, or the turn ends. APNs budgets priority 10 for an activity, so a to-do
  /// moving on goes at 5, which it may hold back a little
  async fn post_live_to(&self, device: &str, session: &str, target: &PushTarget, urgent: bool, payload: &Value) -> Result<()> {
    let jwt = self.provider_token(&target.team)?;
    let req = client()?
      .post(format!("https://{}/3/device/{}", host(target.sandbox), target.token))
      .header("authorization", format!("bearer {jwt}"))
      .header("apns-topic", format!("{}.push-type.liveactivity", target.topic))
      .header("apns-push-type", "liveactivity")
      .header("apns-priority", if urgent { "10" } else { "5" })
      .body(payload.to_string());
    let (status, body) = send(req).await?;
    match status {
      200 => Ok(()),
      // The activity is over on the phone (ended there, or dismissed by the user)
      400 | 410 if ["BadDeviceToken", "Unregistered", "ExpiredToken", "DeviceTokenNotForTopic"].contains(&reason(&body).as_str()) => {
        self.lives.lock().remove(&(device.to_owned(), session.to_owned()));
        bail!("dropped it ({})", reason(&body))
      }
      403 => {
        self.token.lock().take();
        bail!("APNs refused the key ({}): is it an APNs key of team {}?", reason(&body), target.team)
      }
      _ => bail!("APNs answered {status} {}", reason(&body)),
    }
  }

  /// A removed device gets nothing more
  pub fn forget(&self, device: &str) {
    self.lives.lock().retain(|(d, _), _| d != device);
    let mut targets = self.targets.lock();
    if targets.remove(device).is_some() {
      self.save(&targets);
    }
  }

  fn save(&self, targets: &BTreeMap<String, PushTarget>) {
    let saved = serde_json::to_value(targets).map_err(anyhow::Error::from).and_then(|v| write_json_strict(&self.targets_path, &v).map_err(Into::into));
    if let Err(e) = saved {
      (self.log)(&format!("could not save the push registrations: {e:#}"));
    }
  }

  /// Push a note to every registered device, unless the user is at this computer. `computer` is the gateway's id,
  /// which the phone uses to follow the right computer when the notification is opened
  pub fn send(self: &Arc<Self>, note: PushNote, computer: String) {
    let targets: Vec<(String, PushTarget)> = self.targets.lock().iter().map(|(d, t)| (d.clone(), t.clone())).collect();
    if targets.is_empty() {
      return;
    }
    {
      let mut recent = self.recent.lock();
      let now = Instant::now();
      recent.retain(|_, at| now.duration_since(*at) < REPEAT);
      if recent.insert((note.session_id.clone(), note.kind), now).is_some() {
        return;
      }
    }
    let me = self.clone();
    tokio::spawn(async move {
      if crate::presence::at_computer().await {
        return;
      }
      let payload = payload(&note, &computer);
      for (device, target) in targets {
        if let Err(e) = me.post(&device, &target, &note, &payload).await {
          (me.log)(&format!("push to {}: {e:#}", short(&device)));
        }
      }
    });
  }

  async fn post(&self, device: &str, target: &PushTarget, note: &PushNote, payload: &Value) -> Result<()> {
    let jwt = self.provider_token(&target.team)?;
    let req = client()?
      .post(format!("https://{}/3/device/{}", host(target.sandbox), target.token))
      .header("authorization", format!("bearer {jwt}"))
      .header("apns-topic", &target.topic)
      .header("apns-push-type", "alert")
      // At once: priority 5 lets APNs hold an alert back to save the phone's power
      .header("apns-priority", "10")
      // A session's later news replaces its earlier one in the notification list
      .header("apns-collapse-id", clip(&note.session_id, 64))
      .body(payload.to_string());
    let (status, body) = send(req).await?;
    match status {
      200 => Ok(()),
      // The app was removed or the token belongs to another environment: it never works again
      400 | 410 if ["BadDeviceToken", "Unregistered", "DeviceTokenNotForTopic"].contains(&reason(&body).as_str()) => {
        self.forget(device);
        bail!("dropped its registration ({})", reason(&body))
      }
      403 => {
        self.token.lock().take();
        bail!("APNs refused the key ({}): is it an APNs key of team {}?", reason(&body), target.team)
      }
      _ => bail!("APNs answered {status} {}", reason(&body)),
    }
  }

  /// The signed provider token for the team, made again once it ages
  fn provider_token(&self, team: &str) -> Result<String> {
    let mut slot = self.token.lock();
    if let Some(t) = slot.as_ref().filter(|t| t.team == team && t.made.elapsed() < TOKEN_LIFE) {
      return Ok(t.jwt.clone());
    }
    let (key_id, pem) = find_key(&self.key_dir)?;
    let jwt = sign_jwt(&pem, &key_id, team, crate::store::now_ms() / 1000)?;
    *slot = Some(ProviderToken { team: team.to_owned(), made: Instant::now(), jwt: jwt.clone() });
    Ok(jwt)
  }
}

/// Whether APNs accepts the key for `team`: a request for a token that cannot exist, which APNs answers with
/// `BadDeviceToken` once the provider token checks out, and with 403 when it does not. Sends no notification
pub async fn check(home: &Path, team: &str, topic: &str, sandbox: bool) -> Result<String> {
  let (key_id, pem) = find_key(&home.join("apns"))?;
  let jwt = sign_jwt(&pem, &key_id, team, crate::store::now_ms() / 1000)?;
  let host = host(sandbox);
  let req = client()?
    .post(format!("https://{host}/3/device/{}", "0".repeat(64)))
    .header("authorization", format!("bearer {jwt}"))
    .header("apns-topic", topic)
    .header("apns-push-type", "alert")
    .body(json!({ "aps": { "alert": "check" } }).to_string());
  let (status, body) = send(req).await?;
  match (status, reason(&body).as_str()) {
    (400, "BadDeviceToken") => Ok(format!("APNs accepts key {key_id} for team {team} ({host})")),
    (_, why) => bail!("APNs answered {status} {why} for key {key_id}, team {team}, topic {topic}"),
  }
}

/// APNs' host: a development build's tokens belong to the sandbox
fn host(sandbox: bool) -> &'static str {
  if sandbox { "api.sandbox.push.apple.com" } else { "api.push.apple.com" }
}

/// An APNs token as a device sends it: hex, a device's or an activity's
fn valid(token: &str) -> bool {
  token.len() >= 32 && token.chars().all(|c| c.is_ascii_hexdigit())
}

/// The APNs key in `dir`: the first `AuthKey_<KEY ID>.p8`
fn find_key(dir: &Path) -> Result<(String, String)> {
  let mut names: Vec<_> = std::fs::read_dir(dir)
    .with_context(|| format!("no APNs key: put AuthKey_<KEY ID>.p8 in {}", dir.display()))?
    .filter_map(|e| e.ok()?.file_name().into_string().ok())
    .filter(|n| n.starts_with("AuthKey_") && n.ends_with(".p8"))
    .collect();
  names.sort();
  let name = names.into_iter().next().ok_or_else(|| anyhow!("no APNs key: put AuthKey_<KEY ID>.p8 in {}", dir.display()))?;
  let id = name.trim_start_matches("AuthKey_").trim_end_matches(".p8").to_owned();
  let pem = std::fs::read_to_string(dir.join(&name)).with_context(|| format!("read {name}"))?;
  Ok((id, pem))
}

/// An ES256 provider token (RFC 7519) for APNs: `kid` the key id, `iss` the team, `iat` now
fn sign_jwt(pem: &str, key_id: &str, team: &str, now_s: u64) -> Result<String> {
  use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
  let der: String = pem.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
  let der = STANDARD.decode(der).context("the APNs key is not PEM")?;
  let rng = ring::rand::SystemRandom::new();
  let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng).map_err(|e| anyhow!("the APNs key is not a P-256 key: {e}"))?;
  let head = URL_SAFE_NO_PAD.encode(json!({ "alg": "ES256", "kid": key_id }).to_string());
  let claims = URL_SAFE_NO_PAD.encode(json!({ "iss": team, "iat": now_s }).to_string());
  let signed = format!("{head}.{claims}");
  let sig = key.sign(&rng, signed.as_bytes()).map_err(|_| anyhow!("signing failed"))?;
  Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref())))
}

/// The notification: the session's title over the card's request or the reply. No subtitle: the agent and its state
/// ("Claude Code finished") only stand in as the body when there is nothing else to say. A card is time-sensitive
/// (an agent waits on it, so it may break through a Focus); the rest is ordinary
fn payload(note: &PushNote, computer: &str) -> Value {
  let mut alert = json!({ "title": clip(&note.title, MAX_TITLE) });
  let body = if note.body.trim().is_empty() { note.subtitle.trim() } else { note.body.trim() };
  if !body.is_empty() {
    alert["body"] = clip(body, MAX_BODY).into();
  }
  let level = if note.kind == PushKind::Waiting { "time-sensitive" } else { "active" };
  json!({
    "aps": { "alert": alert, "sound": "default", "thread-id": note.session_id, "interruption-level": level },
    "acpira": { "session": note.session_id, "computer": computer, "kind": note.kind },
  })
}

/// A Live Activity push: the content state the phone's widget decodes, replacing what the activity shows. The end
/// carries the last state and dismisses the activity at once: the turn's own notification says how it ended.
/// `now_s` orders the updates on the phone, which keeps the newest
fn live_payload(note: &LiveNote, now_s: u64) -> Value {
  let s = &note.state;
  let state = LiveState {
    title: clip(&s.title, MAX_TITLE),
    line: s.line.as_deref().map(|l| clip(l, MAX_BODY)),
    ..s.clone()
  };
  let mut aps = json!({ "timestamp": now_s, "event": if note.ended { "end" } else { "update" }, "content-state": state });
  if note.ended {
    aps["dismissal-date"] = now_s.into();
  }
  json!({ "aps": aps })
}

/// The HTTP/2 client, made once: TLS through rustls on ring with the bundled roots, HTTP/2 from the first byte (APNs
/// offers nothing else)
fn client() -> Result<&'static reqwest::Client> {
  static CLIENT: OnceLock<std::result::Result<reqwest::Client, String>> = OnceLock::new();
  CLIENT
    .get_or_init(|| {
      let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
      let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
      tls.alpn_protocols = vec![b"h2".to_vec()];
      reqwest::Client::builder().use_preconfigured_tls(tls).http2_prior_knowledge().timeout(SEND_WAIT).build().map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| anyhow!("no HTTP/2 client: {e}"))
}

/// Sends the request: the status and the response body
async fn send(req: reqwest::RequestBuilder) -> Result<(u16, String)> {
  let res = req.send().await.map_err(|e| anyhow!("{}", error_chain(&e)))?;
  let status = res.status().as_u16();
  Ok((status, res.text().await.unwrap_or_default()))
}

/// reqwest's error with its causes ("error sending request: … : connection refused")
fn error_chain(e: &dyn std::error::Error) -> String {
  let mut out = e.to_string();
  let mut cur = e.source();
  while let Some(c) = cur {
    out.push_str(": ");
    out.push_str(&c.to_string());
    cur = c.source();
  }
  out
}

/// APNs' `reason` from an error body
fn reason(body: &str) -> String {
  serde_json::from_str::<Value>(body).ok().and_then(|v| v["reason"].as_str().map(str::to_owned)).unwrap_or_default()
}

fn clip(s: &str, max: usize) -> String {
  if s.chars().count() <= max {
    return s.to_owned();
  }
  let mut out: String = s.chars().take(max - 1).collect();
  out.push('…');
  out
}

fn short(id: &str) -> String {
  id.chars().take(10).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn note(kind: PushKind, body: &str) -> PushNote {
    PushNote { session_id: "s1".into(), kind, title: "Fix the build".into(), subtitle: "Claude is waiting for you".into(), body: body.into() }
  }

  #[test]
  fn a_card_breaks_through_and_a_reply_does_not() {
    let p = payload(&note(PushKind::Waiting, "Run cargo test"), "gw");
    assert_eq!(p["aps"]["interruption-level"], "time-sensitive");
    assert_eq!(p["aps"]["alert"]["body"], "Run cargo test");
    assert_eq!(p["acpira"], json!({ "session": "s1", "computer": "gw", "kind": "waiting" }));
    assert!(p["aps"]["alert"].get("subtitle").is_none());
    let p = payload(&note(PushKind::Done, "  "), "gw");
    assert_eq!(p["aps"]["interruption-level"], "active");
    assert_eq!(p["aps"]["alert"]["body"], "Claude is waiting for you");
    let long = "x".repeat(5000);
    let p = payload(&note(PushKind::Done, &long), "gw");
    assert_eq!(p["aps"]["alert"]["body"].as_str().unwrap().chars().count(), MAX_BODY);
  }

  #[test]
  fn a_live_update_carries_the_content_state_and_the_end_dismisses() {
    let state = LiveState {
      title: "Fix the build".into(),
      status: None,
      line: Some("Add a test".into()),
      count: Some("To-do 1/3".into()),
      done: Some(1),
      total: Some(3),
      since: Some(1_700_000_000_000),
    };
    let p = live_payload(&LiveNote { session_id: "s1".into(), state: state.clone(), ended: false }, 1_700_000_100);
    assert_eq!(
      p,
      json!({ "aps": {
        "timestamp": 1_700_000_100u64,
        "event": "update",
        "content-state": { "title": "Fix the build", "line": "Add a test", "count": "To-do 1/3", "done": 1, "total": 3, "since": 1_700_000_000_000i64 },
      } })
    );
    let p = live_payload(&LiveNote { session_id: "s1".into(), state, ended: true }, 1_700_000_100);
    assert_eq!(p["aps"]["event"], "end");
    assert_eq!(p["aps"]["dismissal-date"], 1_700_000_100u64);
    assert_eq!(p["aps"]["content-state"]["title"], "Fix the build");
  }

  #[test]
  fn live_activities_are_kept_per_device_and_session() {
    let dir = tempfile::tempdir().unwrap();
    let p = Push::load(dir.path(), Arc::new(|_| {}));
    let t = PushTarget { token: "cd".repeat(40), topic: "cc.hotic.acpira".into(), team: "T".into(), sandbox: true };
    p.set_live("dev1", "s1", Some(t.clone()));
    p.set_live("dev1", "s2", Some(PushTarget { token: "not hex".into(), ..t.clone() }));
    p.set_live("dev2", "s1", Some(t.clone()));
    assert_eq!(p.lives.lock().len(), 2);
    p.set_live("dev2", "s1", None);
    assert_eq!(p.lives.lock().keys().cloned().collect::<Vec<_>>(), vec![("dev1".to_owned(), "s1".to_owned())]);
    p.forget("dev1");
    assert!(p.lives.lock().is_empty());
    // Nothing on disk: an activity's token dies with it
    assert!(Push::load(dir.path(), Arc::new(|_| {})).lives.lock().is_empty());
  }

  #[test]
  fn the_token_is_an_es256_jwt_the_key_verifies() {
    use ring::signature::{ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, UnparsedPublicKey};
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(pkcs8.as_ref()));
    let jwt = sign_jwt(&pem, "KEY1234567", "TEAM123456", 1_700_000_000).unwrap();
    let parts: Vec<_> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let head: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(head, json!({ "alg": "ES256", "kid": "KEY1234567" }));
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims, json!({ "iss": "TEAM123456", "iat": 1_700_000_000 }));
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let public = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key.public_key().as_ref().to_vec());
    public.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).unwrap();
  }

  #[test]
  fn the_key_is_found_by_apples_file_name() {
    let dir = tempfile::tempdir().unwrap();
    assert!(find_key(dir.path()).is_err());
    std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
    std::fs::write(dir.path().join("AuthKey_ABCDE12345.p8"), "pem").unwrap();
    assert_eq!(find_key(dir.path()).unwrap(), ("ABCDE12345".to_owned(), "pem".to_owned()));
  }

  #[test]
  fn registrations_persist_and_bad_tokens_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let log: Log = Arc::new(|_| {});
    let t = PushTarget { token: "ab".repeat(32), topic: "cc.hotic.acpira".into(), team: "T".into(), sandbox: true };
    let p = Push::load(dir.path(), log.clone());
    p.set("dev1", Some(t.clone()));
    p.set("dev2", Some(PushTarget { token: "not hex".into(), ..t.clone() }));
    let again = Push::load(dir.path(), log.clone());
    assert_eq!(again.targets.lock().clone(), BTreeMap::from([("dev1".to_owned(), t)]));
    again.forget("dev1");
    assert!(Push::load(dir.path(), log).targets.lock().is_empty());
  }
}
