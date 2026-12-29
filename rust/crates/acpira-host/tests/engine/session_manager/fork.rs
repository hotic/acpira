//! Forking and exporting sessions

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn forking_copies_the_prefix_records_its_origin_re_homes_blobs_and_hands_over_context() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let src = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "hi", "attachments": [{ "kind": "image", "mimeType": "image/png", "data": "aGVsbG8=", "name": "a.png" }] })).await;
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  assert_eq!(turns_len(m.active()), 4);
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1 })).await;
  let fork = m.active_id().unwrap();
  assert_ne!(fork, src);
  assert_eq!(turns_len(m.active()), 2);
  assert!(m.active().unwrap()["title"].as_str().unwrap().starts_with("Fork: "));
  assert_eq!(turns_len(m.view_of(&src)), 4);
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let record = v(store.load(&fork).await.unwrap());
  expect_match(&record, json!({ "historyPending": true, "forkedFrom": { "sessionId": src, "turnIndex": 1 } }));
  let blob = record["turns"][0]["attachments"].as_array().unwrap().iter().find_map(|a| a["blob"].as_str().map(str::to_owned)).expect("copied blob");
  assert!(dir.path().join(&fork).join(&blob).exists());
  m.handle(json!({ "type": "send", "text": "again" })).await;
  assert!(last_turn(&m.active().unwrap())["blocks"].to_string().contains("resource:acpira://history/"));
  m.m.refresh_index().await;
  let t0 = std::time::Instant::now();
  while store.load(&fork).await.is_some_and(|r| r.history_pending) {
    assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
  }
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forked_shared_context_keeps_its_source_and_blob_after_the_original_is_deleted() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let src = m.active_id().unwrap();
  let context = json!({ "sourceId": "asgard.questCanvas", "sourceName": "Quest canvas", "uri": "file:///w/a.canvas" });
  m.handle(json!({ "type": "send", "text": "hi", "attachments": [{ "kind": "text", "name": "2 nodes", "text": "node a\nnode b", "context": context }] })).await;
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1 })).await;
  let fork = m.active_id().unwrap();
  m.handle(json!({ "type": "deleteSession", "id": src })).await;
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let record = v(store.load(&fork).await.unwrap());
  let a = &record["turns"][0]["attachments"][0];
  assert_eq!(a["context"], context);
  let blob = a["blob"].as_str().expect("copied blob");
  assert_eq!(std::fs::read_to_string(dir.path().join(&fork).join(blob)).unwrap(), "node a\nnode b");
  // The fork's first prompt carries the copied turn, its shared context included
  m.handle(json!({ "type": "send", "text": "again" })).await;
  assert!(last_turn(&m.active().unwrap())["blocks"].to_string().contains("resource:acpira://history/"));
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_re_homes_the_blobs_of_a_steered_prompt_and_hands_them_over() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting(json!({ "env": { "FAKE_STEERING": "1" } })), "fake"));
  m.init().await;
  m.new_session(None).await;
  let src = m.active_id().unwrap();
  let running = m.spawn_handle(json!({ "type": "send", "text": "slow" }));
  let t0 = std::time::Instant::now();
  while turns_len(m.active()) < 2 {
    assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
  }
  m.handle(json!({ "type": "send", "text": "steer me", "attachments": [{ "kind": "image", "mimeType": "image/png", "data": "aGVsbG8=", "name": "s.png" }] })).await;
  let id = m.active().unwrap()["queued"][0]["id"].as_str().unwrap().to_owned();
  m.handle(json!({ "type": "steerQueued", "sessionId": src, "id": id })).await;
  running.await.unwrap();
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1 })).await;
  let fork = m.active_id().unwrap();
  assert_ne!(fork, src);
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let record = v(store.load(&fork).await.unwrap());
  let steer = record["turns"][1]["blocks"].as_array().unwrap().iter().find(|b| b["type"] == "steer").cloned().expect("steer block");
  let blob = steer["attachments"][0]["blob"].as_str().expect("copied blob").to_owned();
  assert!(dir.path().join(&fork).join(&blob).exists());
  // The image reaches the fork's first prompt next to the history (the fake echoes non-text blocks)
  m.handle(json!({ "type": "send", "text": "again" })).await;
  let reply = last_turn(&m.active().unwrap())["blocks"].to_string();
  assert!(reply.contains("resource:acpira://history/") && reply.contains("image"), "{reply}");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_re_homes_the_images_the_agent_produced() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let src = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "image" })).await;
  // The agent's image block and the tool's image item both point into the session blob store
  let blocks = last_turn(&m.active().unwrap())["blocks"].clone();
  let image = blocks.as_array().unwrap().iter().find(|b| b["type"] == "image").and_then(|b| b["blob"].as_str()).expect("image block").to_owned();
  let tool = blocks.as_array().unwrap().iter().find(|b| b["type"] == "tool_call").cloned().expect("tool row");
  let tool_image = tool["contents"].as_array().unwrap().iter().find(|c| c["type"] == "image").and_then(|c| c["blob"].as_str()).expect("tool image").to_owned();
  // Agent images are written in the background; wait until the source holds them
  let t0 = std::time::Instant::now();
  while !(dir.path().join(&src).join(&image).exists() && dir.path().join(&src).join(&tool_image).exists()) {
    assert!(t0.elapsed() < std::time::Duration::from_secs(5));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
  }
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1 })).await;
  let fork = m.active_id().unwrap();
  assert_ne!(fork, src);
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let record = v(store.load(&fork).await.unwrap());
  let text = record["turns"][1]["blocks"].to_string();
  assert!(text.contains(&image) && text.contains(&tool_image), "{text}");
  assert!(dir.path().join(&fork).join(&image).exists());
  assert!(dir.path().join(&fork).join(&tool_image).exists());
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_onto_another_agent_starts_it_like_a_new_session_and_records_where_it_came_from() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let agents = merged(&[
    ("fake", agent_setting(&fake, "fake", json!({}))),
    ("fake2", agent_setting(&fake, "fake2", json!({ "name": "Fake 2", "env": { "FAKE_MODELS": "only-two" } }))),
  ]);
  let m = Mgr::new(dir.path(), Opts::with_agents(agents, "fake"));
  m.init().await;
  m.new_session(None).await;
  let src = m.active_id().unwrap();
  m.handle(json!({ "type": "setConfig", "configId": "model", "value": "m2" })).await;
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1, "agent": "fake2" })).await;
  let fork = m.active_id().unwrap();
  assert_ne!(fork, src);
  let view = m.active().unwrap();
  assert_eq!(view["agent"], "fake2");
  assert_eq!(turns_len(Some(view.clone())), 2);
  expect_match(&view, json!({ "forkedFrom": { "sessionId": src, "turnIndex": 1, "agent": "fake" } }));
  // The target's own model list, its default model: the source's m2 is not replayed onto it
  let model = view["controls"]["options"].as_array().unwrap().iter().find(|c| c["id"] == "model").cloned().expect("model control");
  assert!(model["options"].to_string().contains("only-two"), "{model}");
  assert_eq!(model["value"], "m1");
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let record = v(store.load(&fork).await.unwrap());
  expect_match(&record, json!({ "agent": "fake2", "historyPending": true, "forkedFrom": { "sessionId": src, "turnIndex": 1, "agent": "fake", "model": "Model 2" } }));
  m.handle(json!({ "type": "send", "text": "again" })).await;
  let reply = last_turn(&m.active().unwrap())["blocks"].to_string();
  assert!(reply.contains("resource:acpira://history/") && reply.contains("All of it ran on another agent (fake, model Model 2)"), "{reply}");
  // Naming the source's own agent is a plain fork; an agent this engine cannot launch is refused
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1, "agent": "fake" })).await;
  let same = m.active_id().unwrap();
  let record = v(store.load(&same).await.unwrap());
  assert_eq!(record["agent"], "fake");
  assert!(record["forkedFrom"].get("agent").is_none(), "{record}");
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1, "agent": "nope" })).await;
  assert!(m.toasts().iter().any(|t| t.starts_with("nope is not an agent")), "{:?}", m.toasts());
  assert_eq!(m.active_id().as_deref(), Some(same.as_str()));
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_a_failed_reply_hands_its_request_over_and_says_how_far_it_got() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let agents = merged(&[("fake", agent_setting(&fake, "fake", json!({}))), ("fake2", agent_setting(&fake, "fake2", json!({ "name": "Fake 2" })))]);
  let m = Mgr::new(dir.path(), Opts::with_agents(agents, "fake"));
  m.init().await;
  // A refusal (a provider's safety filter) is handed over like a failure
  for (prompt, stop, note) in [
    ("please fail", "error", "Its last message got no reply, the agent failed before answering"),
    ("please fail-after-output", "error", "Its last reply failed partway through: check the actions it lists"),
    ("please refuse", "refusal", "Its last message got no reply, the agent failed before answering"),
  ] {
    m.new_session(Some("fake")).await;
    let src = m.active_id().unwrap();
    m.handle(json!({ "type": "send", "text": prompt })).await;
    assert_eq!(last_turn(&m.active().unwrap())["stop"], stop);
    m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 1, "agent": "fake2" })).await;
    assert_ne!(m.active_id().unwrap(), src);
    // Nothing goes out on its own: the first message is the user's to send
    assert_eq!(turns_len(m.active()), 2);
    m.handle(json!({ "type": "send", "text": "take it over" })).await;
    let reply = last_turn(&m.active().unwrap())["blocks"].to_string();
    assert!(reply.contains(note), "{reply}");
  }
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_a_non_agent_turn_or_the_running_last_turn_is_refused() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let src = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": 0 })).await;
  assert!(m.toasts().contains(&"That reply is no longer there to fork from.".to_owned()), "{:?}", m.toasts());
  assert_eq!(m.active_id().as_deref(), Some(src.as_str()));
  let sending = m.spawn_handle(json!({ "type": "send", "text": "slow" }));
  until(|| m.active().is_some_and(|a| a["running"] == true), 5000).await;
  let last = turns_len(m.active()) - 1;
  m.handle(json!({ "type": "forkSession", "sessionId": src, "turnIndex": last })).await;
  assert!(m.toasts().contains(&"Wait for this reply to finish before forking from it.".to_owned()), "{:?}", m.toasts());
  assert_eq!(m.active_id().as_deref(), Some(src.as_str()));
  m.handle(json!({ "type": "stop" })).await;
  sending.await.unwrap();
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_without_turn_index_picks_the_last_forkable_reply() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let empty = m.active_id().unwrap();
  // An empty session has no forkable reply yet.
  m.handle(json!({ "type": "forkSession", "sessionId": empty })).await;
  assert!(m.toasts().contains(&"This session has no reply to fork from yet.".to_owned()), "{:?}", m.toasts());
  assert_eq!(m.active_id().as_deref(), Some(empty.as_str()));

  // A finished session forks from its last settled agent reply, even when another session is active.
  m.handle(json!({ "type": "send", "text": "first" })).await;
  m.handle(json!({ "type": "send", "text": "second" })).await;
  assert_eq!(turns_len(m.active()), 4);
  m.new_session(None).await;
  let other = m.active_id().unwrap();
  assert_ne!(other, empty);
  m.handle(json!({ "type": "forkSession", "sessionId": empty })).await;
  let fork = m.active_id().unwrap();
  assert_ne!(fork, empty);
  assert_ne!(fork, other);
  assert_eq!(turns_len(m.active()), 4);
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let record = v(store.load(&fork).await.unwrap());
  expect_match(&record, json!({ "historyPending": true, "forkedFrom": { "sessionId": empty, "turnIndex": 3 } }));

  // While a newer turn is still running on the source, omitting turnIndex falls back to the earlier settled reply.
  m.handle(json!({ "type": "selectSession", "id": empty })).await;
  let sending = m.spawn_handle(json!({ "type": "send", "text": "slow" }));
  until(|| m.active().is_some_and(|a| a["running"] == true), 5000).await;
  m.handle(json!({ "type": "forkSession", "sessionId": empty })).await;
  let mid_fork = m.active_id().unwrap();
  assert_ne!(mid_fork, empty);
  assert_eq!(turns_len(m.active()), 4);
  let record = v(store.load(&mid_fork).await.unwrap());
  expect_match(&record, json!({ "forkedFrom": { "sessionId": empty, "turnIndex": 3 } }));
  m.handle(json!({ "type": "stop", "sessionId": empty })).await;
  sending.await.unwrap();
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_exports_as_markdown_json_and_text_under_the_sibling_exports_dir() {
  use acpira_shared::protocol::ExportFormat;
  let fake = fake_or_skip!();
  let parent = tempfile::tempdir().unwrap();
  let dir = parent.path().join("sessions");
  let m = Mgr::new(&dir, Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let id = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "hi" })).await;
  let title = m.active().unwrap()["title"].as_str().unwrap().to_owned();
  let md_path = m.m.export_session(&id, ExportFormat::Markdown).await.unwrap();
  // writeExport returns the realpath'd target in its ordinary spelling (no `\\?\` on Windows), so resolve the expectation the same way
  let exports = acpira_host::platform::paths::for_cli(parent.path().join("exports").canonicalize().unwrap());
  assert!(md_path.starts_with(&exports), "{}", md_path.display());
  assert!(!md_path.to_string_lossy().starts_with(r"\\?\"), "{}", md_path.display());
  let md = std::fs::read_to_string(&md_path).unwrap();
  assert!(md.contains(&format!("# {title}")) && md.contains("hello world"));
  // An unchanged transcript hands back the same file instead of writing another one
  assert_eq!(m.m.export_session(&id, ExportFormat::Markdown).await.unwrap(), md_path);
  let md_files = || std::fs::read_dir(parent.path().join("exports")).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "md")).count();
  assert_eq!(md_files(), 1);
  // A deleted export is written again
  std::fs::remove_file(&md_path).unwrap();
  let rewritten = m.m.export_session(&id, ExportFormat::Markdown).await.unwrap();
  assert!(rewritten.exists());
  // A new turn changes the transcript, so the next export carries it
  m.handle(json!({ "type": "send", "text": "second-question" })).await;
  let after = m.m.export_session(&id, ExportFormat::Markdown).await.unwrap();
  assert!(std::fs::read_to_string(&after).unwrap().contains("second-question"));
  let json_path = m.m.export_session(&id, ExportFormat::Json).await.unwrap();
  assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&json_path).unwrap()).unwrap()["id"], id.as_str());
  // Plain text: a .txt beside them holding the prompts and the replies, no Markdown export header
  let txt_path = m.m.export_session(&id, ExportFormat::Text).await.unwrap();
  assert_eq!(txt_path.extension().and_then(|x| x.to_str()), Some("txt"));
  let txt = std::fs::read_to_string(&txt_path).unwrap();
  assert!(txt.starts_with(&format!("{title}\n\n[")) && txt.contains("second-question") && txt.contains("hello world") && !txt.contains("---"), "{txt}");
  assert!(m.m.export_session("missing-id", ExportFormat::Json).await.is_err());
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_branch_flattens_to_single_root_and_sibling_stays_independent() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let root = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "root prompt" })).await;

  let latest_pushed_sessions = || -> Vec<Value> {
    m.events
      .lock()
      .unwrap()
      .iter()
      .rev()
      .find(|e| e["type"] == "sessions")
      .and_then(|e| e["sessions"].as_array())
      .cloned()
      .unwrap_or_default()
  };

  // Sub-branch from root attaches directly under root in both the stored record and pushed summaries
  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  let b1 = m.active_id().unwrap();
  assert_ne!(b1, root);
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let r1 = store.load(&b1).await.unwrap();
  assert_eq!(r1.forked_from.as_ref().and_then(|f| f.branch_of.as_deref()), Some(root.as_str()));
  assert_eq!(r1.summary().branch_of.as_deref(), Some(root.as_str()));
  let pushed_b1 = latest_pushed_sessions().into_iter().find(|s| s["id"] == b1.as_str()).expect("b1 in pushed sessions");
  assert_eq!(pushed_b1["branchOf"].as_str(), Some(root.as_str()));

  // Pinning a child pins its parent; a new child joins even when its record carries no pin.
  m.handle(json!({ "type": "pinSession", "id": b1, "pinned": true })).await;
  let pinned_ids = || m.sessions().into_iter().filter(|s| s["pinned"] == true).map(|s| s["id"].as_str().unwrap().to_owned()).collect::<std::collections::HashSet<_>>();
  assert_eq!(pinned_ids(), [root.clone(), b1.clone()].into_iter().collect());

  // Sub-branching again from a sub-branch keeps branch_of pinned to the single top-level root (at most 1 level deep)
  m.handle(json!({ "type": "forkSession", "sessionId": b1, "turnIndex": 1, "branch": true })).await;
  let b2 = m.active_id().unwrap();
  let r2 = store.load(&b2).await.unwrap();
  assert_eq!(r2.forked_from.as_ref().map(|f| f.session_id.as_str()), Some(b1.as_str()));
  assert_eq!(r2.forked_from.as_ref().and_then(|f| f.branch_of.as_deref()), Some(root.as_str()));
  assert_eq!(r2.title, r1.title, "nested sub-branch must not stack repeated Fork: prefixes");
  let pushed_b2 = latest_pushed_sessions().into_iter().find(|s| s["id"] == b2.as_str()).expect("b2 in pushed sessions");
  assert_eq!(pushed_b2["branchOf"].as_str(), Some(root.as_str()));

  // Choosing a parallel sibling session from inside a sub-branch detaches cleanly (branch_of is None) without stacking Fork: prefixes
  m.handle(json!({ "type": "forkSession", "sessionId": b2, "turnIndex": 1, "branch": false })).await;
  let sibling = m.active_id().unwrap();
  let rs = store.load(&sibling).await.unwrap();
  assert_eq!(rs.forked_from.as_ref().map(|f| f.session_id.as_str()), Some(b2.as_str()));
  assert_eq!(rs.forked_from.as_ref().and_then(|f| f.branch_of.as_deref()), None);
  assert_eq!(rs.summary().branch_of, None);
  assert_eq!(rs.title, r2.title, "forking a session that already carries a Fork: prefix must not stack another prefix");
  let pushed_sib = latest_pushed_sessions().into_iter().find(|s| s["id"] == sibling.as_str()).expect("sibling in pushed sessions");
  assert!(pushed_sib.get("branchOf").is_none());

  assert_eq!(pinned_ids(), [root.clone(), b1.clone(), b2.clone()].into_iter().collect());
  m.handle(json!({ "type": "pinSession", "id": b2, "pinned": false })).await;
  assert!(pinned_ids().is_empty());

  // Once the root is archived or deleted, an orphaned sub-branch stands on its own and becomes the new root for its sub-branches.
  m.handle(json!({ "type": "archiveSession", "id": root, "archived": true })).await;
  m.handle(json!({ "type": "forkSession", "sessionId": b1, "turnIndex": 1, "branch": true })).await;
  let b_own = m.active_id().unwrap();
  let r_own = store.load(&b_own).await.unwrap();
  assert_eq!(r_own.forked_from.as_ref().and_then(|f| f.branch_of.as_deref()), Some(b1.as_str()));
  assert_eq!(r_own.summary().branch_of.as_deref(), Some(b1.as_str()));

  // Reloading summaries via a fresh store index preserves branch_of accurately
  let fresh_store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let reloaded = fresh_store.load_index().await.unwrap();
  assert_eq!(reloaded.iter().find(|s| s.id == b1).and_then(|s| s.branch_of.as_deref()), Some(root.as_str()));
  assert_eq!(reloaded.iter().find(|s| s.id == b2).and_then(|s| s.branch_of.as_deref()), Some(root.as_str()));
  assert_eq!(reloaded.iter().find(|s| s.id == sibling).and_then(|s| s.branch_of.as_deref()), None);
  m.dispose().await;
}

async fn titled_root(m: &Mgr, title: &str) -> String {
  m.init().await;
  m.new_session(None).await;
  let root = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "parent question" })).await;
  m.handle(json!({ "type": "renameSession", "id": root, "title": title })).await;
  assert_eq!(m.active().unwrap()["title"], title);
  root
}

#[tokio::test(flavor = "multi_thread")]
async fn child_branch_titles_from_first_prompt_and_nested_branch_retitles_on_its_own_prompt() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let root = titled_root(&m, "Root topic").await;

  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  let b1 = m.active_id().unwrap();
  assert_eq!(m.active().unwrap()["title"], "Fork: Root topic");
  m.handle(json!({ "type": "send", "text": "investigate timeout" })).await;
  assert_eq!(m.active().unwrap()["title"], "investigate timeout");
  m.handle(json!({ "type": "send", "text": "follow up detail" })).await;
  assert_eq!(m.active().unwrap()["title"], "investigate timeout");

  m.handle(json!({ "type": "forkSession", "sessionId": b1, "turnIndex": 3, "branch": true })).await;
  let nested = m.active_id().unwrap();
  assert_ne!(nested, b1);
  assert_eq!(m.active().unwrap()["title"], "investigate timeout");
  m.handle(json!({ "type": "send", "text": "compare retry backoff" })).await;
  assert_eq!(m.active().unwrap()["title"], "compare retry backoff");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn child_branch_manual_rename_before_first_prompt_is_preserved() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let root = titled_root(&m, "Root topic").await;

  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  let b_renamed = m.active_id().unwrap();
  m.handle(json!({ "type": "renameSession", "id": b_renamed, "title": "Custom branch name" })).await;
  m.handle(json!({ "type": "send", "text": "prompt that must not overwrite" })).await;
  assert_eq!(m.active().unwrap()["title"], "Custom branch name");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn child_branch_skips_compact_before_first_user_prompt_title() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let root = titled_root(&m, "Root topic").await;

  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  assert_eq!(m.active().unwrap()["title"], "Fork: Root topic");
  m.handle(json!({ "type": "send", "text": "/compact" })).await;
  assert_eq!(m.active().unwrap()["title"], "Fork: Root topic");
  m.handle(json!({ "type": "send", "text": "real branch prompt" })).await;
  assert_eq!(m.active().unwrap()["title"], "real branch prompt");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sibling_fork_keeps_provenance_title_after_prompting() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let root = titled_root(&m, "Root topic").await;

  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": false })).await;
  assert_eq!(m.active().unwrap()["title"], "Fork: Root topic");
  m.handle(json!({ "type": "send", "text": "sibling follow up" })).await;
  assert_eq!(m.active().unwrap()["title"], "Fork: Root topic");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reopened_unprompted_child_branch_titles_on_first_prompt() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  let root = titled_root(&m, "Root topic").await;

  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  let b_reopen = m.active_id().unwrap();
  assert_eq!(m.active().unwrap()["title"], "Fork: Root topic");
  m.dispose().await;

  let m2 = Mgr::new(dir.path(), Opts::fake(&fake));
  m2.init().await;
  m2.handle(json!({ "type": "selectSession", "id": b_reopen })).await;
  assert_eq!(m2.active().unwrap()["title"], "Fork: Root topic");
  m2.handle(json!({ "type": "send", "text": "reopened branch topic" })).await;
  assert_eq!(m2.active().unwrap()["title"], "reopened branch topic");
  m2.handle(json!({ "type": "send", "text": "second reopened prompt" })).await;
  assert_eq!(m2.active().unwrap()["title"], "reopened branch topic");
  m2.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn suggest_session_title_scopes_child_branch_to_post_fork_turns_with_parent_fallback() {
  use acpira_agent::mock::{self, MockModel};
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let server = MockModel::start();
  let home = dir.path().join("lease-home");
  std::fs::create_dir_all(&home).unwrap();
  std::fs::write(
    home.join("providers.json"),
    json!({
      "version": 1,
      "fastModel": "mock/m1",
      "providers": [{
        "id": "mock",
        "name": "Mock",
        "format": "openai-chat",
        "baseUrl": server.base_url(),
        "models": [{ "id": "m1", "name": "Mock Fast", "context": 64000 }]
      }]
    })
    .to_string(),
  )
  .unwrap();
  std::fs::write(home.join("secrets.json"), json!({ "acpira.provider.mock": "sk-test" }).to_string()).unwrap();

  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let root = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "parent confidential topic" })).await;
  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  let branch = m.active_id().unwrap();

  server.push(mock::text("Parent fallback title"));
  let fallback = m.m.suggest_session_title(&branch).await.unwrap();
  assert_eq!(fallback, "Parent fallback title");
  let first_prompt = server.requests()[0].body["messages"][1]["content"].as_str().unwrap().to_owned();
  assert!(first_prompt.starts_with("User: parent confidential topic\n\n"), "{first_prompt}");

  m.handle(json!({ "type": "send", "text": "branch cache eviction" })).await;
  server.push(mock::text("Branch cache eviction"));
  let diverged = m.m.suggest_session_title(&branch).await.unwrap();
  assert_eq!(diverged, "Branch cache eviction");
  let second_prompt = server.requests()[1].body["messages"][1]["content"].as_str().unwrap().to_owned();
  assert!(second_prompt.starts_with("User: branch cache eviction\n\n"), "{second_prompt}");
  assert!(!second_prompt.contains("User: parent confidential topic"), "{second_prompt}");
  assert!(!second_prompt.contains("Assistant: hello world"), "{second_prompt}");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_steers_while_busy_or_waits_off_the_user_queue() {
  let fake = fake_or_skip!();
  for steering in [true, false] {
    let dir = tempfile::tempdir().unwrap();
    let settings = fake.setting(json!({"env":{"FAKE_STEERING": if steering {"1"} else {""}}}));
    let m = Mgr::new(dir.path(), Opts::with_agents(settings, "fake"));
    m.init().await;
    m.new_session(None).await;
    let parent = m.active_id().unwrap();
    m.handle(json!({"type":"send", "text":"previous topic"})).await;
    let side = |op: Value| json!({"type":"sideChat","requestId":"overlay","sessionId":parent,"op":op});
    m.handle(side(json!({"action":"create","agent":"fake","blank":true}))).await;
    let child = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent).unwrap()["id"].as_str().unwrap().to_owned();
    assert_eq!(turns_len(m.view_of(&child)), 0);
    m.handle(json!({"type":"send", "sessionId":child, "text":"isolated"})).await;
    let running = m.spawn_handle(json!({"type":"send","text":"slow"}));
    until(|| turns_len(m.active()) == 4, 5000).await;
    let result = side(json!({"action":"handoff","id":child,"turnIndex":1,"text":"isolated"}));
    m.handle(result.clone()).await;
    let during = m.active().unwrap();
    assert!(during["queued"].is_null());
    assert_eq!(during["running"], true);
    if steering {
      assert!(during["sideHandoffs"].is_null());
      assert!(last_turn(&during)["blocks"].as_array().unwrap().iter().any(|b| b["type"] == "steer" && b["text"].as_str().unwrap().contains("isolated")));
    } else {
      let queued = &during["sideHandoffs"][0];
      assert!(queued.as_str().unwrap().starts_with("side:"));
      m.handle(json!({"type":"dequeue","sessionId":parent,"id":queued})).await;
      assert!(m.active().unwrap()["sideHandoffs"].is_null());
      m.handle(result).await;
    }
    m.handle(side(json!({"action":"close"}))).await;
    running.await.unwrap();
    until(|| !m.active().unwrap()["running"].as_bool().unwrap_or(false), 5000).await;
    let settled = m.active().unwrap();
    assert!(settled["sideHandoffs"].is_null());
    assert_eq!(turns_len(Some(settled.clone())), if steering { 4 } else { 6 });
    if !steering {
      assert_eq!(settled["turns"][4]["auto"], true);
    }
    assert_eq!(m.active_id().as_ref(), Some(&parent));
    m.dispose().await;
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_streams_only_its_branch_but_keeps_the_parent_for_the_agent() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let parent = m.active_id().unwrap();
  m.handle(json!({"type":"send","text":"previous topic ".repeat(4096)})).await;
  m.handle(json!({"type":"sideChat","sessionId":parent,"requestId":"overlay","op":{"action":"create","agent":"fake"}})).await;
  let child = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent).unwrap()["id"].as_str().unwrap().to_owned();
  // The fake echoes the history resource on the first turn, then streams the second.
  m.handle(json!({"type":"send","sessionId":child,"text":"first"})).await;
  let run = m.spawn_handle(json!({"type":"send","sessionId":child,"text":"slow"}));
  until(|| m.events.lock().unwrap().iter().any(|f| f["type"] == "sideChat" && f["patch"]["textAppend"].is_string()), 5000).await;
  m.handle(json!({"type":"stop","sessionId":child})).await;
  run.await.unwrap();
  let frames: Vec<_> = m.events.lock().unwrap().iter().filter(|f| f["type"] == "sideChat").cloned().collect();
  let first = &frames[0]["session"];
  assert_eq!(first["earlier"], json!({"turns":2,"blocks":0,"rounds":1}));
  assert_eq!(first["turns"], json!([]));
  assert!(m.view_of(&child).unwrap()["turns"][3]["blocks"].to_string().contains("resource:acpira://history/"));
  assert!(frames.iter().any(|f| f["patch"]["keep"] == 0 && f["patch"]["turns"][0]["text"] == "first"));
  assert!(frames.iter().any(|f| f["patch"]["keep"] == 3 && f["patch"]["textAppend"].is_string()));
  assert_eq!(turns_len(m.view_of(&child)), 6);
  assert_eq!(m.active_id(), Some(parent));
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_holds_the_first_prompt_for_the_source_model() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::with_agents(fake.setting(json!({ "env": { "FAKE_CONFIG_DELAY_MS": "300" } })), "fake"));
  m.init().await;
  m.new_session(None).await;
  m.handle(json!({"type":"setConfig","configId":"model","value":"m2"})).await;
  m.handle(json!({"type":"send","text":"topic"})).await;
  let parent = m.active_id().unwrap();
  let opening = m.spawn_handle(json!({"type":"sideChat","sessionId":parent,"requestId":"overlay","op":{"action":"create","agent":"fake"}}));
  let ready = |f: &Value| f["type"] == "sideChat" && (f["session"]["status"] == "ready" || f["patch"]["view"]["status"] == "ready");
  until(|| m.events.lock().unwrap().iter().any(ready), 5000).await;
  let child = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent).unwrap()["id"].as_str().unwrap().to_owned();
  m.handle(json!({"type":"send","sessionId":child,"text":"first"})).await;
  opening.await.unwrap();
  until(|| m.view_of(&child).is_some_and(|v| v["running"] == false && v["turns"].as_array().unwrap().len() == 4), 5000).await;
  // Ready can precede the model switch. Both the displayed choice and the settings saved with the turn must agree.
  for frame in m.events.lock().unwrap().iter().filter(|f| ready(f)) {
    let head = if frame["session"].is_object() { &frame["session"] } else { &frame["patch"]["view"] };
    assert_eq!(head["controls"]["options"][0]["value"], "m2");
  }
  assert_eq!(m.view_of(&child).unwrap()["turns"][2]["settings"]["config"]["model"], "m2");
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_discard_empty_drops_unprompted_draft_but_preserves_prompted_chat() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let parent = m.active_id().unwrap();
  m.handle(json!({"type":"send","text":"root topic"})).await;
  let side = |req: &str, op: Value| json!({"type":"sideChat","requestId":req,"sessionId":parent,"op":op});

  // Closing an unprompted draft with discardEmpty removes it completely.
  m.handle(side("r1", json!({"action":"create","agent":"fake"}))).await;
  let draft_id = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent).unwrap()["id"].as_str().unwrap().to_owned();
  m.handle(side("r1", json!({"action":"close","discardEmpty":true}))).await;
  assert!(!m.sessions().iter().any(|s| s["id"] == draft_id));
  assert!(m.view_of(&draft_id).is_none());

  // Closing an unprompted draft with discardEmpty=false (e.g. pop-out) keeps it alive.
  m.handle(side("r2", json!({"action":"create","agent":"fake"}))).await;
  let kept_draft = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent).unwrap()["id"].as_str().unwrap().to_owned();
  m.handle(side("r2", json!({"action":"close","discardEmpty":false}))).await;
  assert!(m.sessions().iter().any(|s| s["id"] == kept_draft));

  // Closing a prompted side chat with discardEmpty=true still preserves it.
  m.handle(side("r3", json!({"action":"create","agent":"fake"}))).await;
  let prompted = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent && s["id"] != kept_draft).unwrap()["id"].as_str().unwrap().to_owned();
  m.handle(json!({"type":"send","sessionId":prompted,"text":"real question"})).await;
  m.handle(side("r3", json!({"action":"close","discardEmpty":true}))).await;
  assert!(m.sessions().iter().any(|s| s["id"] == prompted));
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_standalone_viewer_can_handoff_and_switch_agent() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let parent = m.active_id().unwrap();
  m.handle(json!({"type":"send","text":"parent topic"})).await;

  // Create a side chat, pop it out into a standalone viewer, and switch agent while empty.
  m.handle(json!({"type":"sideChat","requestId":"r1","sessionId":parent,"op":{"action":"create","agent":"fake"}})).await;
  let draft_a = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent).unwrap()["id"].as_str().unwrap().to_owned();
  m.handle(json!({"type":"sideChat","requestId":"r1","sessionId":parent,"op":{"action":"close","discardEmpty":false}})).await;
  let standalone = m.m.attach(None);
  m.m.select_session_for(&standalone, &draft_a).await;
  m.handle_on(&standalone, json!({"type":"sideChat","requestId":"sw","sessionId":parent,"op":{"action":"create","agent":"fake"}})).await;
  let draft_b = standalone.active_id().unwrap();
  assert_ne!(draft_a, draft_b);
  assert!(!m.sessions().iter().any(|s| s["id"] == draft_a), "old empty draft should be discarded on standalone agent switch");

  // Send a prompt in the standalone window, then hand off back to parent from the standalone viewer.
  m.handle_on(&standalone, json!({"type":"send","sessionId":draft_b,"text":"standalone finding"})).await;
  let handoff_turn = turns_len(m.view_of(&draft_b)) - 1;
  m.handle_on(&standalone, json!({
    "type":"sideChat",
    "requestId":"standalone",
    "sessionId":parent,
    "op":{"action":"handoff","id":draft_b,"turnIndex":handoff_turn,"text":"standalone finding"}
  })).await;
  until(|| turns_len(m.active()) == 4 && !m.active().unwrap()["running"].as_bool().unwrap_or(false), 5000).await;
  assert!(m.active().unwrap()["turns"][2]["text"].as_str().unwrap_or("").contains("standalone finding"));

  // Closing an empty standalone draft discards it cleanly; prompted `draft_b` stays intact.
  m.handle_on(&standalone, json!({"type":"sideChat","requestId":"standalone","sessionId":parent,"op":{"action":"close","discardEmpty":true}})).await;
  assert!(m.sessions().iter().any(|s| s["id"] == draft_b));
  m.m.detach(&standalone);
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn detach_branch_promotes_sub_branches_and_side_chats_into_independent_sessions() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let root = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "parent context" })).await;

  // Spawn two sub-branches under root and pin the family so both inherit the pin.
  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  let b1 = m.active_id().unwrap();
  m.handle(json!({ "type": "forkSession", "sessionId": root, "turnIndex": 1, "branch": true })).await;
  let b2 = m.active_id().unwrap();
  m.handle(json!({ "type": "pinSession", "id": root, "pinned": true })).await;
  assert!(m.sessions().iter().any(|s| s["id"] == b1 && s["branchOf"] == root && s["pinned"] == true));

  // Detach b1 in place (without switching active session away from b2): b1 becomes an unpinned independent session,
  // keeping its fork origin for boundary/usage tracking, while b2 remains nested under root.
  m.handle(json!({ "type": "detachBranch", "id": b1 })).await;
  assert_eq!(m.active_id().as_deref(), Some(b2.as_str()));
  let list = m.sessions();
  let b1_row = list.iter().find(|s| s["id"] == b1).expect("b1 listed");
  let b2_row = list.iter().find(|s| s["id"] == b2).expect("b2 listed");
  assert!(b1_row.get("branchOf").is_none(), "{b1_row}");
  assert!(b1_row.get("pinned").is_none(), "{b1_row}");
  assert_eq!(b2_row["branchOf"].as_str(), Some(root.as_str()));
  let store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let r1 = store.load(&b1).await.unwrap();
  assert_eq!(r1.forked_from.as_ref().map(|f| (f.session_id.as_str(), f.turn_index, f.branch_of.as_deref(), f.side_chat)), Some((root.as_str(), 1, None, false)));

  // Create a side chat on root, send a prompt, then detach with `select: true`: it leaves side-chat mode and becomes the active main session.
  m.m.select_session_for(&m.v, &root).await;
  m.handle(json!({"type":"sideChat","requestId":"s1","sessionId":root,"op":{"action":"create","agent":"fake"}})).await;
  let side = m.sessions().into_iter().find(|s| s["sideChatOf"] == root).unwrap()["id"].as_str().unwrap().to_owned();
  m.handle(json!({"type":"send","sessionId":side,"text":"side investigation"})).await;
  m.handle(json!({"type":"detachBranch","id":side,"select":true})).await;
  assert_eq!(m.active_id().as_deref(), Some(side.as_str()));
  let side_row = m.sessions().into_iter().find(|s| s["id"] == side).expect("side listed");
  assert!(side_row.get("sideChatOf").is_none() && side_row.get("branchOf").is_none(), "{side_row}");
  let r_side = store.load(&side).await.unwrap();
  assert_eq!(r_side.forked_from.as_ref().map(|f| (f.session_id.as_str(), f.branch_of.as_deref(), f.side_chat)), Some((root.as_str(), None, false)));

  // Fresh index reload preserves the detached state of both b1 and side.
  let fresh_store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let reloaded = fresh_store.load_index().await.unwrap();
  assert_eq!(reloaded.iter().find(|s| s.id == b1).and_then(|s| s.branch_of.as_deref()), None);
  assert_eq!(reloaded.iter().find(|s| s.id == side).and_then(|s| s.side_chat_of.as_deref()), None);
  assert_eq!(reloaded.iter().find(|s| s.id == side).and_then(|s| s.branch_of.as_deref()), None);
  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_create_and_open_work_when_parent_is_not_live_locally() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m1 = Mgr::new(dir.path(), Opts::fake(&fake));
  m1.init().await;
  m1.new_session(None).await;
  let parent = m1.active_id().unwrap();
  m1.handle(json!({ "type": "send", "text": "held on older engine" })).await;
  // Keep m1 alive holding the parent session's lease so m2 sees parent as held elsewhere (not live in m2).
  let m2 = Mgr::new(dir.path(), Opts::fake(&fake));
  m2.init().await;
  m2.handle(json!({ "type": "selectSession", "id": parent })).await;
  assert_eq!(m2.active_id().as_deref(), Some(parent.as_str()));

  // Creating a side chat on m2 must fork from the persisted parent record just like ordinary fork_session.
  m2.handle(json!({ "type": "sideChat", "requestId": "sc-elsewhere", "sessionId": parent, "op": { "action": "create", "agent": "fake" } })).await;
  let side_id = m2.sessions().into_iter().find(|s| s["sideChatOf"] == parent).map(|s| s["id"].as_str().unwrap().to_owned());
  let side_id = side_id.expect("side chat should be created even while another engine holds the parent lease");
  m2.handle(json!({ "type": "send", "sessionId": side_id, "text": "side question" })).await;
  m2.handle(json!({ "type": "sideChat", "requestId": "sc-elsewhere", "sessionId": parent, "op": { "action": "close" } })).await;
  m2.handle(json!({ "type": "sideChat", "requestId": "sc-reopen", "sessionId": parent, "op": { "action": "open", "id": side_id } })).await;
  until(|| m2.events.lock().unwrap().iter().any(|e| e["type"] == "sideChat" && e["requestId"] == "sc-reopen" && e["session"]["id"] == side_id), 3000).await;

  m2.dispose().await;
  m1.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn side_chat_respects_explicit_turn_index_and_unifies_sub_branch_open_and_handoff() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  let m = Mgr::new(dir.path(), Opts::fake(&fake));
  m.init().await;
  m.new_session(None).await;
  let parent = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "text": "turn one" })).await;
  m.handle(json!({ "type": "send", "text": "turn two" })).await;
  assert_eq!(turns_len(m.active()), 4);

  // Creating a side chat with an explicit earlier turnIndex cuts at turn 1, not the latest turn 3.
  m.handle(json!({
    "type": "sideChat",
    "requestId": "sc-turn1",
    "sessionId": parent,
    "op": { "action": "create", "agent": "fake", "turnIndex": 1 }
  })).await;
  let cut_side = m.sessions().into_iter().find(|s| s["sideChatOf"] == parent).unwrap()["id"].as_str().unwrap().to_owned();
  let cut_view = m.view_of(&cut_side).unwrap();
  assert_eq!(cut_view["forkedFrom"]["turnIndex"].as_i64(), Some(1));
  assert_eq!(turns_len(Some(cut_view)), 2);

  // A legacy sub-branch (forkSession with branch=true, side_chat=false) can open as a floating side chat
  // and hand off a reply back to its parent directly from main view.
  m.handle(json!({ "type": "forkSession", "sessionId": parent, "turnIndex": 1, "branch": true })).await;
  let branch_id = m.active_id().unwrap();
  m.handle(json!({ "type": "send", "sessionId": branch_id, "text": "branch discovery" })).await;
  let handoff_turn = turns_len(m.view_of(&branch_id)) - 1;

  // Hand off directly while viewing the sub-branch in main view (in_standalone path) and verify ack.
  m.handle(json!({
    "type": "sideChat",
    "requestId": "main:ack-check",
    "sessionId": parent,
    "op": { "action": "handoff", "id": branch_id, "turnIndex": handoff_turn, "text": "branch conclusion" }
  })).await;
  until(|| m.events.lock().unwrap().iter().any(|e| e["type"] == "sideChat" && e["requestId"] == "main:ack-check" && e.get("error").is_none()), 3000).await;

  // Nested sub-branch (parent -> branch_id -> grandchild): direct parent `branch_id` can open grandchild as a floating view.
  m.handle(json!({ "type": "forkSession", "sessionId": branch_id, "turnIndex": handoff_turn, "branch": true })).await;
  let grandchild_id = m.active_id().unwrap();
  m.handle(json!({ "type": "selectSession", "id": branch_id })).await;
  m.handle(json!({
    "type": "sideChat",
    "requestId": "open-grandchild",
    "sessionId": branch_id,
    "op": { "action": "open", "id": grandchild_id }
  })).await;
  until(|| m.events.lock().unwrap().iter().any(|e| e["type"] == "sideChat" && e["requestId"] == "open-grandchild" && e["session"]["id"] == grandchild_id), 3000).await;

  // Switch back to parent and open the legacy sub-branch as a floating side window.
  m.handle(json!({ "type": "selectSession", "id": parent })).await;
  until(|| turns_len(m.active()) >= 6 && !m.active().unwrap()["running"].as_bool().unwrap_or(false), 5000).await;
  assert!(m.active().unwrap()["turns"][4]["text"].as_str().unwrap_or("").contains("branch conclusion"));

  // Invalid turnIndex returns an error without leaking a side subscription.
  m.handle(json!({
    "type": "sideChat",
    "requestId": "bad-turn",
    "sessionId": parent,
    "op": { "action": "create", "agent": "fake", "turnIndex": 999 }
  })).await;
  until(|| m.events.lock().unwrap().iter().any(|e| e["type"] == "sideChat" && e["requestId"] == "bad-turn" && e["error"].is_string()), 3000).await;

  m.handle(json!({
    "type": "sideChat",
    "requestId": "open-branch",
    "sessionId": parent,
    "op": { "action": "open", "id": branch_id }
  })).await;
  until(|| m.events.lock().unwrap().iter().any(|e| e["type"] == "sideChat" && e["requestId"] == "open-branch" && e["session"]["id"] == branch_id), 3000).await;

  m.dispose().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_earlier_turn_of_cold_sqlite_session_succeeds_while_another_engine_runs_later_turn() {
  let fake = fake_or_skip!();
  let dir = tempfile::tempdir().unwrap();
  // Engine 1 creates a multi-turn session with 0 subagents and starts a slow streaming 3rd turn
  let m1 = Mgr::new(dir.path(), Opts::fake(&fake));
  m1.init().await;
  m1.new_session(None).await;
  let parent = m1.active_id().unwrap();
  m1.handle(json!({ "type": "send", "text": "first settled exchange" })).await;
  m1.handle(json!({ "type": "send", "text": "second settled exchange" })).await;
  assert_eq!(turns_len(m1.active()), 4);
  m1.store.flush(m1.m.live_session(&parent).unwrap()).await.unwrap();

  let slow_turn = m1.spawn_handle(json!({ "type": "send", "sessionId": parent, "text": "slow" }));
  until(|| m1.active().is_some_and(|v| v["running"] == true && turns_len(Some(v)) >= 5), 5000).await;
  m1.store.flush(m1.m.live_session(&parent).unwrap()).await.unwrap();

  // Engine 2 does NOT hold `parent` live (reads from SQLite while seeing `parent` busy elsewhere), and forks turn 1
  let m2 = Mgr::new(dir.path(), Opts::fake(&fake));
  m2.init().await;
  assert!(m2.m.live_session(&parent).is_none());
  m2.handle(json!({ "type": "forkSession", "sessionId": parent, "turnIndex": 1, "branch": true })).await;
  let forked_id = m2.active_id().expect("fork at turn 1 must succeed");
  assert_ne!(forked_id, parent);

  // Verify persistence through a freshly opened independent TranscriptStore (not pending_source)
  let verify_store = TranscriptStore::new(dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let persisted = verify_store.load(&forked_id).await.expect("fork persisted to SQLite");
  assert_eq!(persisted.turns.len(), 2);

  m1.handle(json!({ "type": "stop", "sessionId": parent })).await;
  let _ = slow_turn.await;
  m2.dispose().await;
  m1.dispose().await;
}
