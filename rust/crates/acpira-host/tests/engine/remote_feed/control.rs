//! Explore histories, not just final states. Revoking while disconnected and revoking after reconnect
//! have the same expected permission, but exercise different caches and subscriptions.

use super::*;

#[derive(Clone, Copy, Debug)]
enum Step {
  Grant,
  Revoke,
  Disconnect,
  Reconnect,
}

// Expectations come from the user's operations alone, never from a client permission or route.
#[derive(Clone, Copy)]
struct Model {
  online: bool,
  granted: bool,
}

impl Model {
  fn successors(self) -> [(Step, Self); 2] {
    [
      (if self.granted { Step::Revoke } else { Step::Grant }, Self { granted: !self.granted, ..self }),
      (if self.online { Step::Disconnect } else { Step::Reconnect }, Self { online: !self.online, ..self }),
    ]
  }

  fn device(self) -> &'static str {
    if !self.online { "disconnected" } else if self.granted { "control" } else { "live" }
  }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "pnpm check:session-control runs the bounded exploration with the scripted agent installed"]
async fn rename_respects_session_control() {
  let fake = FakeAgent::locate().expect("session control requires pnpm install");
  // Breadth first: the first violation gives a shortest reproducer within this action alphabet.
  let initial = Model { online: true, granted: false };
  let mut paths: Vec<Vec<(Step, Model)>> = vec![vec![]];
  let mut tested = 0;
  let mut allowed = 0;
  for depth in 1..=5 {
    eprintln!("[session-control] {depth} steps: {} histories", paths.len());
    let mut next = vec![];
    for path in paths {
      let state = path.last().map_or(initial, |&(_, state)| state);
      let permit = state.online && state.granted;
      replay(&fake, &path, permit).await;
      tested += 1;
      if permit { allowed += 1; }
      for transition in state.successors() {
        let mut longer = path.clone();
        longer.push(transition);
        next.push(longer);
      }
    }
    paths = next;
  }
  assert_eq!((tested, allowed), (31, 5), "missing rename coverage");
  eprintln!("[session-control] {tested} paths passed, {allowed} saved, {} rejected", tested - allowed);
}

async fn replay(fake: &FakeAgent, path: &[(Step, Model)], permit: bool) {
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let feed = Arc::new(live_feed(&lab, fake).await);
  let trace = path.iter().map(|(step, _)| format!("{step:?}")).chain(["Rename".into()]).collect::<Vec<_>>().join(" -> ");
  // Also close the scripted agent on assertion failures, before dropping the fake SSH home.
  let result = tokio::spawn(check(feed.clone(), path.to_vec(), trace, permit)).await;
  feed.other.dispose().await;
  feed.owner.dispose().await;
  feed.observer.dispose();
  feed.source.dispose();
  if let Err(error) = result {
    std::panic::resume_unwind(error.into_panic());
  }
}

async fn check(feed: Arc<LiveFeed>, path: Vec<(Step, Model)>, trace: String, permit: bool) {
  let LiveFeed { owner, other, id, source, .. } = &*feed;
  // This tool waits for cancellation. A finished turn cannot masquerade as a successful live rename.
  let turn = owner.spawn_handle(json!({ "type": "send", "sessionId": id, "text": "slow tool" }));
  wait(other, "live tool", 8_000, || other.active().is_some_and(|v| v["turns"].to_string().contains("sleep 60"))).await;
  let original = owner.store.load(id).await.unwrap().title.clone();
  for (step, state) in &path {
    let alias = feed.alias.clone();
    let op = match step {
      Step::Grant | Step::Revoke => ConnectionOp::SetSessionControl { alias, on: matches!(step, Step::Grant) },
      Step::Disconnect => ConnectionOp::Disconnect { alias },
      Step::Reconnect => ConnectionOp::Connect { alias, accept_new_machine: false },
    };
    source.op(op).await.unwrap();
    wait(other, &format!("{trace}: after {step:?}"), 20_000, || other.active().is_some_and(|v| v["runDevice"]["state"] == state.device())).await;
  }

  let requested = "Title from the observer";
  let expected = if permit { requested } else { &original };
  other.handle(json!({ "type": "renameSession", "id": id, "title": requested, "seq": 7 })).await;
  let replies: Vec<_> = other.events.lock().unwrap().iter().filter(|e| e["type"] == "renameSessionResult").cloned().collect();
  assert_eq!(replies.len(), 1, "{trace}: expected one result, got {replies:?}");
  assert_eq!(replies[0]["seq"], 7, "{trace}: reply routed to the wrong request");
  assert_eq!(replies[0]["error"].is_null(), permit, "{trace}: incorrect authorization, got {replies:?}");
  assert!(other.toasts().is_empty(), "{trace}: unexpected host toast: {:?}", other.toasts());
  let record = owner.store.load(id).await.unwrap();
  assert_eq!(record.title, expected, "{trace}: owner storage");
  assert_eq!(owner.active().unwrap()["title"], expected, "{trace}: owner view");
  assert!(record.copy_of.is_none() && owner.m.live_session(id).is_some() && other.m.live_session(id).is_none(), "{trace}: ownership changed");
  assert_eq!(owner.active().unwrap()["running"], true, "{trace}: turn interrupted");
  if path.last().is_none_or(|(_, state)| state.online) {
    wait(other, &format!("{trace}: observer list"), 5_000, || other.sessions().iter().any(|s| s["id"] == *id && s["title"] == expected)).await;
  }
  owner.handle(json!({ "type": "stop", "sessionId": id })).await;
  tokio::time::timeout(Duration::from_secs(5), turn).await.unwrap().unwrap();
}
