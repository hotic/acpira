//! One device's envelope stream, bridged to the engine as a `peer` wire. The device speaks the sidecar protocol like any
//! shell; the gateway writes its hello (role peer, `toast` as its only capability, no settings), passes on only the
//! webview messages a device may send (`devices::device_allowed`), answers every platform request but a toast itself,
//! and never lets a slow reader grow its queue without bound.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use acpira_net::frame::FrameKind;
use acpira_net::link::{self, Control, EnvelopeRx, EnvelopeTx};
use acpira_net::pair::DeviceKind;
use acpira_shared::devices::{PushTarget, device_allowed};
use acpira_shared::protocol::WebviewMsg;
use acpira_shared::sidecar::SIDECAR_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::engine::{Link, Log};
use crate::wire_stats::WireStats;

/// What a device may leave unread before the gateway drops it: it reconnects and gets whole views again, where a queue
/// with no bound would grow with every patch of every running session. One message past it alone is left out instead
/// (`oversized`): the reconnect would only bring it again
const MAX_BEHIND: usize = 32 << 20;

#[derive(Clone)]
pub struct Who {
  /// The authenticated EndpointId, never a name or an id supplied in an envelope
  pub id: String,
  /// The device, as the engine's log names the wire
  pub device: String,
  pub kind: DeviceKind,
  /// The computer, as the device shows it
  pub computer: String,
  pub version: String,
  /// An APNs key is here: `link::FEATURE_LIVE` goes into the welcome
  pub live: bool,
  /// Where the device finds this computer next time (`Gateway::addresses`), sent right after the welcome
  pub addresses: Option<Control>,
  /// Live updates to `addresses` while the link stays open, pushed as `Control::Addresses` frames
  pub addrs_rx: Option<tokio::sync::watch::Receiver<Option<Control>>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
  /// The device closed its stream or went away
  Device,
  Engine(String),
  Behind,
  /// The device sent something else before its hello
  NoHello,
}

/// Where a device's notifications go, or none to stop them (`Control::Push`, read before and after its hello); with a
/// session, where the updates of the Live Activity it shows for that session go (`Control::Live`)
pub type OnPush = Arc<dyn Fn(Option<String>, Option<PushTarget>) + Send + Sync>;

/// Runs until either side ends. `on_hello` fires once the device sends its `hello` envelope (before connecting it to
/// the engine); `sessions_dir` receives the engine's (from `helloOk`) for the blob streams; `stats` counts what passes
/// each way (`wire_stats`)
#[expect(clippy::too_many_arguments, reason = "one stream's wiring, called from one place")]
pub async fn run(
  engine: &Link,
  log: &Log,
  who: &Who,
  mut tx: EnvelopeTx,
  mut rx: EnvelopeRx,
  sessions_dir: Arc<parking_lot::Mutex<Option<PathBuf>>>,
  on_push: OnPush,
  on_hello: impl FnOnce() + Send,
  stats: Arc<WireStats>,
) -> Ended {
  let welcome = Control::Welcome {
    name: who.computer.clone(),
    version: who.version.clone(),
    protocol: SIDECAR_PROTOCOL_VERSION,
    features: std::iter::once(acpira_net::tunnel::FEATURE).chain(who.live.then_some(link::FEATURE_LIVE)).map(str::to_owned).collect(),
  };
  if tx.send(FrameKind::Control, &link::control(&welcome)).await.is_err() {
    return Ended::Device;
  }
  if let Some(a) = &who.addresses
    && tx.send(FrameKind::Control, &link::control(a)).await.is_err()
  {
    return Ended::Device;
  }
  // The device's hello, answering its pings meanwhile
  let hello = loop {
    match next_frame(&mut rx, &stats).await {
      Ok(Some((FrameKind::Control, body))) => match serde_json::from_slice(&body) {
        Ok(Control::Ping { n }) => {
          if tx.send(FrameKind::Control, &link::control(&Control::Pong { n })).await.is_err() {
            return Ended::Device;
          }
        }
        Ok(Control::Push { target }) => on_push(None, target),
        Ok(Control::Live { session, target }) => on_push(Some(session), target),
        _ => {}
      },
      Ok(Some((FrameKind::Envelope, body))) => match serde_json::from_slice::<Value>(&body) {
        Ok(v) if v["type"] == "hello" => break v,
        _ => return Ended::NoHello,
      },
      _ => return Ended::Device,
    }
  };
  on_hello();
  // What the gateway itself tells the device is in the device's language
  let locale = acpira_shared::i18n::resolve_locale(None, hello["env"]["hostLanguage"].as_str().unwrap_or("en"));
  let hello = peer_hello(&hello, who);
  // Stable across reconnects, disjoint from desktop tabs and other devices even when their client ids coincide.
  let terminal_prefix = format!("device:{}:", who.id);

  // To the engine: fed by the device loop and by the refusals of platform requests; the wire ends once every sender
  // is gone
  let (to_engine, mut from_engine) = engine();
  let _ = to_engine.send(hello.to_string());
  // Replacing an envelope stream aborts this future; its children must not retain the old engine wire and viewers.
  let mut tasks = tokio::task::JoinSet::new();

  // To the device: one writer owning the stream's send half; `queued` counts what it has not written yet
  let queued = Arc::new(AtomicUsize::new(0));
  let (to_device, mut device_frames) = mpsc::unbounded_channel::<(FrameKind, Vec<u8>)>();
  let (behind_tx, behind) = oneshot::channel::<()>();
  {
    let (queued, stats) = (queued.clone(), stats.clone());
    tasks.spawn(async move {
      while let Some((kind, body)) = device_frames.recv().await {
        let n = body.len();
        let ok = tx.send(kind, &body).await.is_ok();
        // Counted once the stream took it, with the wire bytes it cost: both land in the same periodic line
        if ok {
          stats.to_device(kind, &body, tx.written());
        }
        queued.fetch_sub(n, Ordering::Relaxed);
        if !ok {
          break;
        }
      }
    });
  }
  let push = {
    let queued = queued.clone();
    let to_device = to_device.clone();
    let behind_tx = parking_lot::Mutex::new(Some(behind_tx));
    move |kind: FrameKind, body: Vec<u8>| {
      if queued.fetch_add(body.len(), Ordering::Relaxed) + body.len() > MAX_BEHIND {
        if let Some(t) = behind_tx.lock().take() {
          let _ = t.send(());
        }
        return;
      }
      let _ = to_device.send((kind, body));
    }
  };
  let push = Arc::new(push);

  // Push updated reachable addresses / home relay to the device whenever the gateway sees them move
  if let Some(mut addrs_rx) = who.addrs_rx.clone() {
    let push = push.clone();
    tasks.spawn(async move {
      while addrs_rx.changed().await.is_ok() {
        if let Some(a) = addrs_rx.borrow_and_update().clone() {
          push(FrameKind::Control, link::control(&a));
        }
      }
    });
  }

  // From the engine
  let (engine_end_tx, engine_end) = oneshot::channel::<String>();
  let engine_reader = {
    let push = push.clone();
    let to_engine = to_engine.clone();
    let terminal_prefix = terminal_prefix.clone();
    let (log, device) = (log.clone(), who.device.clone());
    tasks.spawn(async move {
      // The empty line: the engine let the wire go
      while let Some(line) = from_engine.recv().await.filter(|l| !l.is_empty()) {
        if line.len() > MAX_BEHIND {
          log(&format!("{device}: left out one message of {} MB, past what a device can be sent", line.len() >> 20));
          if let Some(told) = oversized(&line, locale) {
            push(FrameKind::Envelope, told);
          }
          continue;
        }
        engine_line(line, &*push, &to_engine, &sessions_dir, &terminal_prefix);
      }
      let _ = engine_end_tx.send("the engine closed the connection".to_owned());
    })
  };

  // From the device
  let device_loop = async {
    loop {
      match next_frame(&mut rx, &stats).await {
        Ok(Some((FrameKind::Control, body))) => match serde_json::from_slice(&body) {
          Ok(Control::Ping { n }) => push(FrameKind::Control, link::control(&Control::Pong { n })),
          Ok(Control::Push { target }) => on_push(None, target),
        Ok(Control::Live { session, target }) => on_push(Some(session), target),
          _ => {}
        },
        Ok(Some((FrameKind::Envelope, body))) => from_device(&body, &*push, &to_engine, log, &terminal_prefix),
        _ => return,
      }
    }
  };

  let ended = tokio::select! {
    () = device_loop => Ended::Device,
    why = engine_end => Ended::Engine(why.unwrap_or_default()),
    _ = behind => Ended::Behind,
  };
  engine_reader.abort();
  // The engine's wire ends with the last sender, not after the wait below
  drop(to_engine);
  drop(push);
  drop(to_device);
  // Let what is queued reach a device that is still there (an engine error it should read), within reason
  // The set also aborts a writer that cannot finish draining before the timeout.
  let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async { while tasks.join_next().await.is_some() {} }).await;
  ended
}

/// The device's next frame, counted
async fn next_frame(rx: &mut EnvelopeRx, stats: &WireStats) -> std::io::Result<Option<(FrameKind, Vec<u8>)>> {
  let next = rx.next().await;
  if let Ok(Some((kind, body))) = &next {
    stats.to_engine(*kind, body, rx.read_bytes());
  }
  next
}

/// The hello the engine gets: the device's protocol version, request id, language and version; everything that grants
/// something is the gateway's
fn peer_hello(device: &Value, who: &Who) -> Value {
  let kind = match who.kind {
    DeviceKind::Phone => "phone",
    DeviceKind::Tablet => "tablet",
    DeviceKind::Computer => "computer",
  };
  json!({
    "type": "hello",
    "protocolVersion": device["protocolVersion"],
    "requestId": device["requestId"],
    "client": {
      "name": format!("{} ({kind}, paired)", who.device),
      "version": device["client"]["version"].as_str().unwrap_or(""),
      "capabilities": ["toast"],
      "role": "peer",
    },
    "env": {
      "hostLanguage": device["env"]["hostLanguage"].as_str().unwrap_or("en"),
      "projects": true,
    },
    "settings": {},
  })
}

/// What a device gets in place of a session view too large to send it: why the session does not open. Only an app
/// from before windowed views (`ready` without `window`) is ever sent one; any other message that large has no stand-in
fn oversized(line: &str, locale: acpira_shared::i18n::Locale) -> Option<Vec<u8>> {
  // SidecarMsg and HostMsg serialize their tag first, and a view its id
  let (envelope, message) = line.split_once(",\"message\":{\"type\":\"")?;
  let id = message.strip_prefix("session\",\"session\":{\"id\":\"")?.split_once('"')?.0;
  let reason = acpira_shared::i18n::translate(locale, "devices.sessionTooLong", &[]);
  let message = json!({ "type": "sessionUnavailable", "id": id, "reason": reason });
  Some(format!("{envelope},\"message\":{message}}}").into_bytes())
}

fn engine_line(
  line: String,
  push: &dyn Fn(FrameKind, Vec<u8>),
  to_engine: &mpsc::UnboundedSender<String>,
  sessions_dir: &parking_lot::Mutex<Option<PathBuf>>,
  terminal_prefix: &str,
) {
  // Views and patches are nearly all of it, and can be megabytes: passed on without parsing
  // SidecarMsg serializes the message's tag first. Only terminal pushes need their ids translated back.
  let terminal = line.split_once(",\"message\":{\"type\":\"").is_some_and(|(_, message)| message.starts_with("terminal"));
  if line.starts_with(r#"{"type":"hostMessage""#) && !terminal {
    push(FrameKind::Envelope, line.into_bytes());
    return;
  }
  let Ok(mut v) = serde_json::from_str::<Value>(&line) else { return };
  match v["type"].as_str().unwrap_or("") {
    "hostMessage" if matches!(v["message"]["type"].as_str(), Some("terminalOutput" | "terminalState")) => {
      let Some(id) = v["message"]["id"].as_str().and_then(|id| id.strip_prefix(terminal_prefix)) else { return };
      v["message"]["id"] = json!(id);
      push(FrameKind::Envelope, v.to_string().into_bytes());
    }
    "helloOk" => {
      if let Some(dir) = v["sessionsDir"].as_str() {
        *sessions_dir.lock() = Some(PathBuf::from(dir));
      }
      push(FrameKind::Envelope, line.into_bytes());
    }
    "platformRequest" => {
      if v["request"]["method"] == "toast" {
        push(FrameKind::Envelope, line.into_bytes());
      } else if let Some(id) = v["requestId"].as_str() {
        let _ = to_engine.send(json!({ "type": "platformResponse", "requestId": id, "error": "not available on a paired device" }).to_string());
      }
    }
    // Answers to what a device never sends
    "previewOpened" | "shutdownOk" => {}
    _ => push(FrameKind::Envelope, line.into_bytes()),
  }
}

fn from_device(
  body: &[u8],
  push: &dyn Fn(FrameKind, Vec<u8>),
  to_engine: &mpsc::UnboundedSender<String>,
  log: &Log,
  terminal_prefix: &str,
) {
  let Ok(mut v) = serde_json::from_slice::<Value>(body) else { return };
  let ty = v["type"].as_str().unwrap_or("");
  match ty {
    "attachView" | "detachView" | "platformResponse" => {
      // Re-serialized: one line per envelope, whatever whitespace the device sent
      let _ = to_engine.send(v.to_string());
    }
    "webviewMessage" => {
      let what = v["message"]["type"].as_str().unwrap_or("?").to_owned();
      match serde_json::from_value::<WebviewMsg>(v["message"].clone()) {
        Ok(m) if device_allowed(&m) => {
          use WebviewMsg as W;
          // A paired terminal must name its starting folder; never silently open a shell in the engine's home.
          if let W::TerminalOpen { id, cwd, .. } = &m
            && (id.is_empty() || cwd.as_deref().is_none_or(str::is_empty))
          {
            denied(&v, &what, "a paired terminal needs an id and a working directory", push);
            return;
          }
          let id = match &m {
            W::TerminalOpen { id, .. }
            | W::TerminalInput { id, .. }
            | W::TerminalResize { id, .. }
            | W::TerminalAck { id, .. }
            | W::TerminalClose { id }
            | W::TerminalKill { id } => Some(id),
            _ => None,
          };
          if let Some(id) = id {
            v["message"]["id"] = json!(format!("{terminal_prefix}{id}"));
          }
          let _ = to_engine.send(v.to_string());
        }
        _ => denied(&v, &what, "not available on a paired device", push),
      }
    }
    // A second hello, settings and focus events, preview panels, shutting the engine down: not a device's to send
    _ => log(&format!("dropped a device's {ty}")),
  }
}

fn denied(v: &Value, what: &str, error: &str, push: &dyn Fn(FrameKind, Vec<u8>)) {
  push(FrameKind::Control, link::control(&Control::Denied { what: what.to_owned() }));
  // Clients already render terminalState errors; a control denial alone can leave a terminal blank indefinitely.
  if what.starts_with("terminal")
    && let Some(id) = v["message"]["id"].as_str()
  {
    push(
      FrameKind::Envelope,
      json!({ "type": "hostMessage", "viewId": v["viewId"], "message": { "type": "terminalState", "id": id, "error": error } })
        .to_string()
        .into_bytes(),
    );
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_shared::protocol::HostMsg;
  use acpira_shared::sidecar::SidecarMsg;

  fn device(message: Value, prefix: &str) -> (Option<Value>, Vec<(FrameKind, Value)>) {
    let frames = parking_lot::Mutex::new(Vec::new());
    let push = |kind, body: Vec<u8>| frames.lock().push((kind, serde_json::from_slice(&body).unwrap()));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let log: Log = Arc::new(|_: &str| {});
    let envelope = json!({ "type": "webviewMessage", "viewId": "V", "message": message });
    from_device(&serde_json::to_vec(&envelope).unwrap(), &push, &tx, &log, prefix);
    (rx.try_recv().ok().map(|s| serde_json::from_str(&s).unwrap()), frames.into_inner())
  }

  #[test]
  fn a_session_view_too_large_to_send_is_answered_with_why() {
    let view = json!({ "id": "abc-1", "agent": "claude", "turns": [{ "role": "user", "id": "u", "text": "x" }] });
    let line = json!({ "type": "hostMessage", "viewId": "V", "message": { "type": "session", "session": view } }).to_string();
    let told: Value = serde_json::from_slice(&oversized(&line, acpira_shared::i18n::Locale::En).unwrap()).unwrap();
    assert_eq!((told["type"].clone(), told["viewId"].clone()), (json!("hostMessage"), json!("V")));
    assert_eq!((told["message"]["type"].clone(), told["message"]["id"].clone()), (json!("sessionUnavailable"), json!("abc-1")));
    assert!(told["message"]["reason"].as_str().unwrap().contains("Update Acpira"));
    // anything else that large has no stand-in
    let other = json!({ "type": "hostMessage", "viewId": "V", "message": { "type": "sessionMarkdown", "seq": 1, "markdown": "x" } }).to_string();
    assert!(oversized(&other, acpira_shared::i18n::Locale::En).is_none());
  }

  #[test]
  fn every_terminal_operation_uses_the_authenticated_devices_namespace() {
    for message in [
      json!({ "type": "terminalOpen", "cwd": "/project", "cols": 80, "rows": 24 }),
      json!({ "type": "terminalInput", "data": "pwd\r", "binary": false }),
      json!({ "type": "terminalResize", "cols": 90, "rows": 30 }),
      json!({ "type": "terminalAck", "chars": 5000 }),
      json!({ "type": "terminalClose" }),
      json!({ "type": "terminalKill" }),
    ] {
      for id in ["phone:/project", "terminal-desktop", "device:b:phone:/project"] {
        let mut message = message.clone();
        message["id"] = json!(id);
        for prefix in ["device:a:", "device:b:"] {
          let (forwarded, frames) = device(message.clone(), prefix);
          let forwarded = forwarded.expect("a terminal operation must reach the engine");
          let mut expected = message.clone();
          expected["id"] = json!(format!("{prefix}{id}"));
          assert_eq!(forwarded, json!({ "type": "webviewMessage", "viewId": "V", "message": expected }));
          assert!(frames.is_empty(), "an allowed operation must not be denied");
        }
      }
    }
  }

  #[test]
  fn terminal_pushes_restore_client_ids_and_do_not_cross_device_namespaces() {
    for id in ["device:a:phone:/project", "device:b:phone:/project", "terminal-desktop"] {
      for message in [
        HostMsg::TerminalOutput { id: id.into(), data: "output".into() },
        HostMsg::TerminalState {
          id: id.into(),
          title: Some("sh".into()),
          cols: Some(80),
          rows: Some(24),
          replay: Some("replay".into()),
          exit: None,
          error: None,
        },
      ] {
        let frames = parking_lot::Mutex::new(Vec::new());
        let push = |kind, body: Vec<u8>| frames.lock().push((kind, serde_json::from_slice::<Value>(&body).unwrap()));
        let (tx, _rx) = mpsc::unbounded_channel();
        let line = serde_json::to_string(&SidecarMsg::HostMessage { view_id: "V".into(), message }).unwrap();
        engine_line(line.clone(), &push, &tx, &Default::default(), "device:a:");
        let frames = frames.into_inner();
        if id.starts_with("device:a:") {
          let mut expected: Value = serde_json::from_str(&line).unwrap();
          expected["message"]["id"] = json!("phone:/project");
          assert_eq!(frames, [(FrameKind::Envelope, expected)]);
        } else {
          assert!(frames.is_empty(), "a device must not see another client's terminal");
        }
      }
    }
  }

  #[test]
  fn refused_terminal_requests_also_return_a_renderable_error() {
    for message in [
      json!({ "type": "terminalOpen", "id": "phone:/project" }),
      json!({ "type": "terminalOpen", "id": "phone:/project", "cwd": "" }),
      json!({ "type": "terminalOpen", "id": "phone:/project", "cwd": "/project", "cols": -1 }),
      json!({ "type": "terminalResize", "id": "phone:/project", "cols": -1, "rows": 20 }),
    ] {
      let (forwarded, frames) = device(message.clone(), "device:a:");
      assert!(forwarded.is_none(), "{message}");
      assert_eq!(frames[0], (FrameKind::Control, json!({ "type": "denied", "what": message["type"] })));
      assert_eq!(frames[1].0, FrameKind::Envelope);
      assert_eq!(frames[1].1["viewId"], "V");
      assert_eq!(frames[1].1["message"]["type"], "terminalState");
      assert_eq!(frames[1].1["message"]["id"], "phone:/project");
      assert!(frames[1].1["message"]["error"].as_str().is_some_and(|s| !s.is_empty()));
    }
    let (forwarded, frames) = device(json!({ "type": "setSetting", "key": "proxy", "value": "http://x" }), "device:a:");
    assert!(forwarded.is_none());
    assert_eq!(frames, [(FrameKind::Control, json!({ "type": "denied", "what": "setSetting" }))]);
  }
}
