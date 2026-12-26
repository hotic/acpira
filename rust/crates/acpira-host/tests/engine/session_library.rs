//! Agents reading other sessions (`session_library.rs`, `search_sessions` / `read_session`): a real manager with fake-agent
//! sessions in two projects, read through the loopback hub with a root session's grant and a summoned thread's

use std::sync::{Arc, Weak};

use serde_json::json;

use acpira_host::relay::hub::{RelayHub, call};
use acpira_host::relay::roster::Roster;
use acpira_host::relay::wire::{HubOp, HubReply, HubRequest, SessionReadArgs, SessionSearchArgs};
use acpira_host::session_library::{SELF_READ, SessionLibrary};

use crate::fake_or_skip;
use crate::session_manager::{Mgr, Opts};
use crate::support::until;

/// The final line of one hub call: Ok for Done, Err for Error, None when the hub did not answer
async fn op(addr: &str, token: &str, op: HubOp) -> Option<Result<String, String>> {
  let (addr, req) = (addr.to_owned(), HubRequest { token: token.into(), proto: None, op });
  tokio::task::spawn_blocking(move || {
    let mut end = None;
    call(&addr, &req, |r| {
      end = match r {
        HubReply::Done(t) => Some(Ok(t)),
        HubReply::Error(t) => Some(Err(t)),
        _ => return true,
      };
      false
    })
    .unwrap();
    end
  })
  .await
  .unwrap()
}

fn search(query: &str) -> HubOp {
  HubOp::SearchSessions(SessionSearchArgs { query: Some(query.into()), ..Default::default() })
}

fn read(session: &str) -> HubOp {
  HubOp::ReadSession(SessionReadArgs { session: session.into(), ..Default::default() })
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_search_and_read_sessions_through_the_hub_within_their_grant() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let (proj_a, proj_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
  let opts = Opts::fake(&fake).cwd(proj_a.path().to_str().unwrap());
  let cwd = opts.cwd.clone();
  let m = Mgr::new(dir.path(), opts);
  m.init().await;
  // A and B in project A, C in project B; B is the caller
  let mut ids = vec![];
  for (text, project) in [("zebracorn alpha question", &proj_a), ("beta question", &proj_a), ("zebracorn gamma question", &proj_b)] {
    *cwd.lock().unwrap() = project.path().to_str().unwrap().into();
    m.new_session(None).await;
    m.handle(json!({ "type": "send", "text": text })).await;
    ids.push(m.active_id().unwrap());
  }
  let (a, b, c) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
  // Add a second turn to session A so turn-anchored links can be tested against a multi-turn session
  m.handle(json!({ "type": "selectSession", "id": a })).await;
  m.handle(json!({ "type": "send", "text": "second turn needle" })).await;
  m.handle(json!({ "type": "selectSession", "id": b })).await;
  // The search reads stored bodies: wait until each one holds its prompt. The compatibility stub appears with the
  // session, before the turn is saved, so its presence proves nothing.
  until(|| ids.iter().all(|id| m.store.body_text(id, true).is_some_and(|b| String::from_utf8_lossy(&b).contains("question"))), 5000).await;
  until(|| m.store.body_text(&a, true).is_some_and(|b| String::from_utf8_lossy(&b).contains("second turn needle")), 5000).await;

  let hub = RelayHub::start(Arc::new(Roster::new(dir.path())), Arc::new(|_: &str| {})).await.unwrap();
  let library: Weak<dyn SessionLibrary> = Arc::downgrade(&m.m) as _;
  hub.set_library(library);
  let session_b = m.m.live_session(&b).expect("B is open");
  let token = |thread: Option<&str>| hub.env(&session_b, thread, 1)[1]["value"].as_str().unwrap().to_owned();
  let (root, child) = (token(None), token(Some("thr")));
  let addr = hub.addr().to_owned();
  let link = |id: &str| format!("acpira://session/{id}");

  // The caller's project by default, every project with scope all; the caller itself is never listed to its own agent
  let hits = op(&addr, &root, search("zebracorn")).await.unwrap().unwrap();
  assert!(hits.contains(&link(&a)) && !hits.contains(&link(&c)), "{hits}");
  assert!(hits.contains("turn 1: zebracorn alpha question"), "{hits}");
  let all = HubOp::SearchSessions(SessionSearchArgs { query: Some("zebracorn".into()), scope: Some("all".into()), ..Default::default() });
  let hits = op(&addr, &root, all).await.unwrap().unwrap();
  assert!(hits.contains(&link(&a)) && hits.contains(&link(&c)), "{hits}");
  let recent = op(&addr, &root, search("")).await.unwrap().unwrap();
  assert!(recent.contains(&link(&a)) && !recent.contains(&link(&b)), "{recent}");

  // Reading: the outline, a page, a search inside the session; a link from another shell resolves too
  let outline = op(&addr, &root, read(&format!("vscode://hotic.acpira/session/{a}"))).await.unwrap().unwrap();
  assert!(outline.contains(&format!("Link: {}", link(&a))) && outline.contains("Turns: 2") && outline.contains("1. User: zebracorn alpha question"), "{outline}");
  // A link carrying ?turn=2 reads only turn 2 on demand (skipping the outline and turn 1); ?text= adds a focus note
  let anchored = op(&addr, &root, read(&format!("acpira://session/{a}?turn=2&text=second%20turn"))).await.unwrap().unwrap();
  assert!(
    anchored.contains("## Turn 2")
      && anchored.contains("second turn needle")
      && anchored.contains("Focused excerpt: \"second turn\"")
      && anchored.contains("turns 1-1 precede")
      && !anchored.contains("## Turn 1")
      && !anchored.contains("zebracorn alpha question"),
    "{anchored}"
  );
  // Forged excerpt text that does not appear in the turn is explicitly marked unverified, and nonexistent turns omit it
  let forged = op(&addr, &root, read(&format!("acpira://session/{a}?turn=2&text=never%20said%20%22this%22"))).await.unwrap().unwrap();
  assert!(forged.contains("Link excerpt hint (not found in turn): \"never said \\\"this\\\"\""), "{forged}");
  let missing = op(&addr, &root, read(&format!("acpira://session/{a}?turn=99&text=bogus"))).await.unwrap().unwrap();
  assert!(missing.contains("No turns in 99-") && !missing.contains("excerpt") && !missing.contains("precede"), "{missing}");
  // Explicit from/to override the link's ?turn= so the agent can expand whenever it wants more turns
  let expanded = op(&addr, &root, HubOp::ReadSession(SessionReadArgs {
    session: format!("acpira://session/{a}?turn=2"),
    from: Some(1),
    to: Some(2),
    ..Default::default()
  })).await.unwrap().unwrap();
  assert!(expanded.contains("## Turn 1") && expanded.contains("## Turn 2"), "{expanded}");
  let page = HubOp::ReadSession(SessionReadArgs { session: a.clone(), from: Some(1), to: Some(1), ..Default::default() });
  assert!(op(&addr, &root, page).await.unwrap().unwrap().contains("## Turn 1"));
  let inside = HubOp::SearchSessions(SessionSearchArgs { query: Some("ALPHA".into()), session: Some(a.clone()), ..Default::default() });
  assert!(op(&addr, &root, inside).await.unwrap().unwrap().contains("- turn 1 (user): zebracorn alpha question"));

  // A root agent asking for its own session is told it has it; the summoned child reads its parent
  assert_eq!(op(&addr, &root, read(&b)).await.unwrap().unwrap(), SELF_READ);
  let parent = op(&addr, &child, read(&b)).await.unwrap().unwrap();
  assert!(parent.contains("beta question"), "{parent}");
  assert!(op(&addr, &child, search("")).await.unwrap().unwrap().contains(&link(&b)));

  // An unknown session is an error the model can read; an unknown grant gets no answer at all
  assert!(op(&addr, &root, read("no-such-session")).await.unwrap().is_err());
  assert!(op(&addr, &root, read("two words")).await.unwrap().is_err());
  assert_eq!(op(&addr, "nope", read(&a)).await, None);

  // A rebound root has the same grant and local identity, but no longer has its recorded conversation natively.
  session_b.start().await;
  assert!(session_b.to_record().history_pending);
  let own = op(&addr, &root, read(&b)).await.unwrap().unwrap();
  assert!(own.contains("beta question"), "{own}");
  session_b.prompt("after rebinding".into(), vec![], false, None, None).await;
  let record = session_b.to_record();
  assert!(!record.history_pending && record.history_context && record.forked_from.is_none());
  m.store.flush(session_b.clone()).await.unwrap();
  assert!(m.store.load(&b).await.unwrap().history_context);
  // Even after the handoff was delivered, self-read and in-session search can recover clipped or omitted turns.
  assert!(op(&addr, &root, read(&b)).await.unwrap().unwrap().contains("beta question"));
  let inside = HubOp::SearchSessions(SessionSearchArgs { query: Some("beta".into()), session: Some(b.clone()), ..Default::default() });
  assert!(op(&addr, &root, inside).await.unwrap().unwrap().contains("beta question"));
  assert!(!op(&addr, &root, search("")).await.unwrap().unwrap().contains(&link(&b)));

  // A fork's agent never had its copied turns as its own conversation: it reads them back in full, but its list still
  // leaves it out
  m.handle(json!({ "type": "forkSession", "sessionId": a, "turnIndex": 1 })).await;
  let f = m.active_id().unwrap();
  let session_f = m.m.live_session(&f).expect("the fork is open");
  let fork_root = hub.env(&session_f, None, 1)[1]["value"].as_str().unwrap().to_owned();
  let own = op(&addr, &fork_root, read(&f)).await.unwrap().unwrap();
  assert!(own.contains(&format!("Forked: turns 1-1 were copied from {}", link(&a))) && own.contains("1. User: zebracorn alpha question"), "{own}");
  let inside = HubOp::SearchSessions(SessionSearchArgs { query: Some("alpha".into()), session: Some(f.clone()), ..Default::default() });
  assert!(op(&addr, &fork_root, inside).await.unwrap().unwrap().contains("zebracorn alpha question"));
  let recent = op(&addr, &fork_root, search("")).await.unwrap().unwrap();
  assert!(!recent.contains(&link(&f)) && recent.contains(&link(&a)), "{recent}");
  m.dispose().await;
}
