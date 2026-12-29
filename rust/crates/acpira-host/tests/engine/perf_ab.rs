//! A/B benchmark for large-conversation forking (parallel branch & sub-branch) and cross-machine SSH takeover.
//! Run with:
//! `cargo test --manifest-path rust/Cargo.toml -p acpira-host --test engine perf_ab::ab_benchmark_large_takeover_and_fork -- --ignored --exact --nocapture`

#![cfg(unix)]

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acpira_host::remote::host_store::HostMirror;
use acpira_host::store::record::SessionRecord;
use acpira_host::store::transcript_store::{TranscriptStore, blob_name};
use acpira_shared::protocol::{HostMsg, WebviewMsg};
use acpira_shared::remote::ConnectionOp;
use serde_json::{Value, json};

use crate::remote_connections::Lab;
use crate::remote_peer::{StopEngines, wait};
use crate::session_manager::{Mgr, Opts};

/// Deterministic varied text so zstd/deflate see realistic source-code entropy rather than a single repeated byte.
fn varied_code_text(seed: usize, target_bytes: usize) -> String {
  let mut out = String::with_capacity(target_bytes + 128);
  let mut state = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xBF58_476D_1CE4_E5B9;
  let mut line = 0usize;
  while out.len() < target_bytes {
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    let h = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
    out.push_str(&format!(
      "pub fn handler_{seed}_{line}(ctx: &mut Context) -> Result<u64> {{ let token = 0x{h:016x}; ctx.advance(token) }}\n"
    ));
    line += 1;
  }
  out.truncate(target_bytes);
  out
}

struct LargeFixture {
  record: SessionRecord,
  /// `(blob_name, raw_stored_bytes)` ready to be written into a session's blob folder
  blobs: Vec<(String, Vec<u8>)>,
  json_bytes: usize,
}

/// Build a ~11 MB coding conversation with 240 turns (120 exchanges), 8 multi-turn subagents,
/// 120 compressed diff-text blobs (`.zst`), and 30 image attachment blobs (`.png`) = 150 blobs total.
fn build_large_fixture(id: &str, cwd: &str) -> LargeFixture {
  let exchanges = 120usize;
  let mut turns: Vec<Value> = Vec::with_capacity(exchanges * 2);
  let mut blobs = Vec::with_capacity(150);
  let ts = "2026-12-28T12:00:00.000Z";

  for i in 0..exchanges {
    let mut user = json!({
      "role": "user",
      "id": format!("u-{i}"),
      "text": format!("Exchange {i}: inspect module_{i} and refactor the streaming pipeline.")
    });
    if i < 28 || i >= exchanges - 2 {
      // 28 historical images + 2 recent images in the tail window = 30 image blobs
      let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
      png.extend_from_slice(varied_code_text(10_000 + i, 4096).as_bytes());
      let name = blob_name(".png", &png);
      blobs.push((name.clone(), png));
      user["attachments"] = json!([{
        "kind": "image",
        "name": format!("shot-{i}.png"),
        "mimeType": "image/png",
        "blob": name
      }]);
    }
    turns.push(user);

    let mut blocks: Vec<Value> = Vec::with_capacity(3);
    blocks.push(json!({
      "type": "thought",
      "text": varied_code_text(20_000 + i, 8 * 1024),
      "streaming": false,
      "startedAt": 1_700_000_000_000i64 + i as i64 * 1000,
      "durationSec": 1.2
    }));

    if i < 60 {
      // 60 file edits * 2 blobs (old + new) = 120 diff-text `.zst` blobs
      let old_src = varied_code_text(30_000 + i * 2, 16 * 1024);
      let new_src = varied_code_text(30_000 + i * 2 + 1, 16 * 1024);
      let old_name = acpira_host::store::diff_texts::name_of(&old_src);
      let new_name = acpira_host::store::diff_texts::name_of(&new_src);
      let old_zst = zstd::bulk::compress(old_src.as_bytes(), 3).unwrap();
      let new_zst = zstd::bulk::compress(new_src.as_bytes(), 3).unwrap();
      blobs.push((old_name.clone(), old_zst));
      blobs.push((new_name.clone(), new_zst));
      blocks.push(json!({
        "type": "tool_call",
        "id": format!("tc-{i}"),
        "kind": "edit",
        "verb": format!("Edit src/module_{i}.rs"),
        "status": "completed",
        "content": {
          "type": "diff",
          "lines": [
            { "kind": "del", "oldLine": 1, "text": "old line" },
            { "kind": "add", "newLine": 1, "text": "new line" }
          ],
          "source": {
            "path": format!("src/module_{i}.rs"),
            "omitted": true,
            "oldBlob": old_name,
            "newBlob": new_name
          }
        }
      }));
    }

    blocks.push(json!({
      "type": "text",
      "id": format!("txt-{i}"),
      "markdown": varied_code_text(50_000 + i, 48 * 1024),
      "streaming": false,
      "endedAt": 1_700_000_000_500i64 + i as i64 * 1000
    }));

    turns.push(json!({
      "role": "agent",
      "blocks": blocks,
      "stop": "end_turn",
      "startedAt": 1_700_000_000_000i64 + i as i64 * 1000,
      "endedAt": 1_700_000_000_900i64 + i as i64 * 1000
    }));
  }

  let mut subagents: Vec<Value> = Vec::with_capacity(8);
  for s in 0..8usize {
    let mut sub_turns: Vec<Value> = Vec::with_capacity(12);
    for t in 0..6usize {
      sub_turns.push(json!({
        "role": "user",
        "id": format!("su-{s}-{t}"),
        "text": format!("Subagent {s} step {t}")
      }));
      sub_turns.push(json!({
        "role": "agent",
        "blocks": [{
          "type": "text",
          "id": format!("st-{s}-{t}"),
          "markdown": varied_code_text(80_000 + s * 100 + t, 24 * 1024),
          "streaming": false
        }],
        "stop": "end_turn"
      }));
    }
    subagents.push(json!({
      "id": format!("sub-{s}"),
      "turnIndex": (s * 30 + 1) as u64,
      "title": format!("Explore subsystem {s}"),
      "visibility": "session",
      "state": "completed",
      "stateSource": "agent",
      "announcedAt": 1_700_000_000_000i64,
      "endedAt": 1_700_000_010_000i64,
      "result": "Done",
      "turns": sub_turns,
      "rev": 12
    }));
  }

  let record: SessionRecord = serde_json::from_value(json!({
    "id": id,
    "agent": "fake",
    "cwd": cwd,
    "title": "Large Architecture Refactor",
    "createdAt": ts,
    "updatedAt": ts,
    "turns": turns,
    "subagents": subagents,
    "controls": {
      "modeId": "code",
      "modes": [{ "id": "code", "name": "Code" }],
      "options": []
    },
    "commands": []
  }))
  .unwrap();
  let json_bytes = serde_json::to_vec(&record).unwrap().len();
  LargeFixture { record, blobs, json_bytes }
}

async fn seed_store_with_fixture(store: &TranscriptStore, fixture: &LargeFixture) {
  for (name, bytes) in &fixture.blobs {
    store.put_blob(&fixture.record.id, name, bytes.clone()).await.unwrap();
  }
  store.flush(Arc::new(fixture.record.clone())).await.unwrap();
}

fn write_raw_host_fixture(host_sessions: &Path, fixture: &LargeFixture, copy_machine: Option<(&str, &str)>) {
  let blob_dir = host_sessions.join(&fixture.record.id);
  std::fs::create_dir_all(&blob_dir).unwrap();
  for (name, bytes) in &fixture.blobs {
    std::fs::write(blob_dir.join(name), bytes).unwrap();
  }
  let mut val = serde_json::to_value(&fixture.record).unwrap();
  if let Some((machine, name)) = copy_machine {
    val["copyOf"] = json!({ "machine": machine, "name": name });
  }
  std::fs::write(host_sessions.join(format!("{}.json", fixture.record.id)), serde_json::to_vec(&val).unwrap()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "A/B performance benchmark; run explicitly with --ignored --nocapture"]
async fn ab_benchmark_large_takeover_and_fork() {
  let fake = crate::fake_or_skip!();

  // --- Part 1: Local fork benchmarks (live early sub-branch, live tail parallel branch, SQLite cold tail parallel branch) ---
  let local_dir = tempfile::tempdir().unwrap();
  let local_mgr = Mgr::new(local_dir.path(), Opts::fake(&fake));
  local_mgr.init().await;

  // Warm up one dummy session so fake-agent startup / Node JIT cache is warm before timing
  local_mgr.new_session(None).await;
  let warm_id = local_mgr.active_id().unwrap();
  local_mgr.handle(json!({ "type": "send", "sessionId": warm_id, "text": "warmup" })).await;

  let src_id = "01940000-0000-7000-8000-000000000001";
  let fixture = build_large_fixture(src_id, "/tmp");
  eprintln!(
    "\n[A/B Fixture] turns={}, subagents={}, blobs={}, raw_json={:.2} MiB",
    fixture.record.turns.len(),
    fixture.record.subagents.as_ref().unwrap().len(),
    fixture.blobs.len(),
    fixture.json_bytes as f64 / (1024.0 * 1024.0)
  );
  seed_store_with_fixture(&local_mgr.store, &fixture).await;
  local_mgr.m.refresh_index().await;

  // Attach a clean viewer without test `record_events` full-JSON serialization overhead
  let clean_v = local_mgr.m.attach(None);
  local_mgr.m.select_session_for(&clean_v, src_id).await;
  assert!(local_mgr.m.live_session(src_id).is_some(), "source session must be live in memory");

  // Case 1: Live parent -> Sub-branch at early turn (turnIndex = 19, first 20 of 240 turns)
  let first_view_ns = Arc::new(AtomicU64::new(0));
  let t0_holder = Arc::new(Mutex::new(Instant::now()));
  {
    let (fv, t0h) = (first_view_ns.clone(), t0_holder.clone());
    let src_owned = src_id.to_owned();
    clean_v.subscribe(Arc::new(move |msg| {
      if let HostMsg::Session { parts: Some(p), .. } = msg
        && p.0.id != src_owned
      {
        let elapsed = t0h.lock().unwrap().elapsed().as_nanos() as u64;
        let _ = fv.compare_exchange(0, elapsed.max(1), Ordering::SeqCst, Ordering::SeqCst);
      }
    }));
  }

  *t0_holder.lock().unwrap() = Instant::now();
  let t0 = Instant::now();
  local_mgr
    .m
    .handle_for(
      &clean_v,
      serde_json::from_value::<WebviewMsg>(json!({
        "type": "forkSession",
        "sessionId": src_id,
        "turnIndex": 19,
        "branch": true
      }))
      .unwrap(),
    )
    .await;
  let live_early_total_ms = t0.elapsed().as_secs_f64() * 1000.0;
  let live_early_first_ms = first_view_ns.load(Ordering::SeqCst) as f64 / 1_000_000.0;
  assert!(live_early_first_ms > 0.0, "Case 1 first_view callback must fire");
  let fork1_id = clean_v.active_id().unwrap();
  assert_ne!(fork1_id, src_id);
  let verify_local = TranscriptStore::new(local_dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let loaded1 = verify_local.load(&fork1_id).await.expect("fork1 durably persisted");
  assert_eq!(loaded1.turns.len(), 20);

  // Case 2: Live parent -> Parallel branch at tail (all 240 turns + 8 subagents + 150 blobs)
  let prev_ignore = Arc::new(Mutex::new(vec![src_id.to_owned(), fork1_id.clone()]));
  let first_view_ns2 = Arc::new(AtomicU64::new(0));
  let clean_v2 = local_mgr.m.attach(None);
  local_mgr.m.select_session_for(&clean_v2, src_id).await;
  let t0_holder2 = Arc::new(Mutex::new(Instant::now()));
  {
    let (fv, t0h, ign) = (first_view_ns2.clone(), t0_holder2.clone(), prev_ignore.clone());
    clean_v2.subscribe(Arc::new(move |msg| {
      if let HostMsg::Session { parts: Some(p), .. } = msg
        && !ign.lock().unwrap().contains(&p.0.id)
      {
        let elapsed = t0h.lock().unwrap().elapsed().as_nanos() as u64;
        let _ = fv.compare_exchange(0, elapsed.max(1), Ordering::SeqCst, Ordering::SeqCst);
      }
    }));
  }
  *t0_holder2.lock().unwrap() = Instant::now();
  let t0 = Instant::now();
  local_mgr
    .m
    .handle_for(
      &clean_v2,
      serde_json::from_value::<WebviewMsg>(json!({
        "type": "forkSession",
        "sessionId": src_id
      }))
      .unwrap(),
    )
    .await;
  let live_tail_total_ms = t0.elapsed().as_secs_f64() * 1000.0;
  let live_tail_first_ms = first_view_ns2.load(Ordering::SeqCst) as f64 / 1_000_000.0;
  assert!(live_tail_first_ms > 0.0, "Case 2 first_view callback must fire");
  let fork2_id = clean_v2.active_id().unwrap();
  let loaded2 = verify_local.load(&fork2_id).await.expect("fork2 durably persisted");
  assert_eq!(loaded2.turns.len(), 240);
  local_mgr.dispose().await;

  // Case 3: Closed SQLite-backed parent -> Parallel branch at tail (tests SQLite read + row-copy vs full recompress)
  let cold_mgr = Mgr::new(local_dir.path(), Opts::fake(&fake));
  cold_mgr.init().await;
  cold_mgr.new_session(None).await; // warm agent pool
  let cold_warm = cold_mgr.active_id().unwrap();
  assert!(cold_mgr.m.live_session(src_id).is_none(), "source must be cold in SQLite");
  let clean_v3 = cold_mgr.m.attach(None);
  let first_view_ns3 = Arc::new(AtomicU64::new(0));
  let t0_holder3 = Arc::new(Mutex::new(Instant::now()));
  {
    let (fv, t0h) = (first_view_ns3.clone(), t0_holder3.clone());
    let skip: Vec<String> = vec![src_id.into(), fork1_id, fork2_id, warm_id, cold_warm];
    clean_v3.subscribe(Arc::new(move |msg| {
      if let HostMsg::Session { parts: Some(p), .. } = msg
        && !skip.contains(&p.0.id)
      {
        let elapsed = t0h.lock().unwrap().elapsed().as_nanos() as u64;
        let _ = fv.compare_exchange(0, elapsed.max(1), Ordering::SeqCst, Ordering::SeqCst);
      }
    }));
  }
  *t0_holder3.lock().unwrap() = Instant::now();
  let t0 = Instant::now();
  cold_mgr
    .m
    .handle_for(
      &clean_v3,
      serde_json::from_value::<WebviewMsg>(json!({
        "type": "forkSession",
        "sessionId": src_id
      }))
      .unwrap(),
    )
    .await;
  let sqlite_tail_total_ms = t0.elapsed().as_secs_f64() * 1000.0;
  let sqlite_tail_first_ms = first_view_ns3.load(Ordering::SeqCst) as f64 / 1_000_000.0;
  assert!(sqlite_tail_first_ms > 0.0, "Case 3 first_view callback must fire");
  let fork3_id = clean_v3.active_id().unwrap();
  let verify_cold = TranscriptStore::new(local_dir.path().to_path_buf(), Arc::new(|_: &str| {}), None);
  let loaded3 = verify_cold.load(&fork3_id).await.expect("fork3 durably persisted");
  assert_eq!(loaded3.turns.len(), 240);
  cold_mgr.dispose().await;

  // --- Part 2: Cross-machine SSH remote workspace benchmarks (Mac Mini -> SSH Server -> MacBook) ---
  let lab = Lab::new();
  let _stop = StopEngines::for_lab(&lab);
  let work = lab.path().join("hostfs/work");
  std::fs::create_dir_all(&work).unwrap();
  let host_home = lab.host_home().join(".acpira");
  let host_sessions = host_home.join("sessions");
  std::fs::create_dir_all(&host_sessions).unwrap();
  std::fs::write(host_home.join("agents.json"), fake.setting(json!({})).to_string()).unwrap();

  let alias = "example-host".to_owned();
  let folder = format!("ssh://{alias}{}", work.display());
  let opts = Opts::with_agents(fake.setting(json!({ "localRun": true })), "fake").projects();

  // Seed a host-owned large session for Case 4 (SSH fork onto MacBook)
  let ssh_fork_src = "01940000-0000-7000-8000-000000000002";
  let ssh_fork_fixture = build_large_fixture(ssh_fork_src, &work.display().to_string());
  write_raw_host_fixture(&host_sessions, &ssh_fork_fixture, None);

  // Set up Mac Mini (`mini`) owning a live large session in `ssh://example-host/...`, already synced once to host
  let mini_conn = lab.engine("mini");
  mini_conn.op(ConnectionOp::Add { alias: alias.clone() }).await.unwrap();
  let mini_root = lab.path().join("mini-home");
  let mini = Mgr::new(&mini_root.join("sessions"), Opts { remote: Some(mini_conn.clone()), ..opts.clone() });
  mini.init().await;
  let mirror = HostMirror::with_batch(mini_conn.clone(), mini.store.clone(), &mini_root, Arc::new(|_| {}), Duration::from_millis(50));
  mini.m.set_feed_mirror(Arc::downgrade(&mirror));
  let weak_mini = Arc::downgrade(&mini.m);
  mirror.set_retire_hook(Arc::new(move |id, record| {
    weak_mini
      .upgrade()
      .map(|m| Box::pin(async move { m.retire_host_copy(&id, &record).await }) as acpira_host::acp::transport::rpc::BoxFuture<anyhow::Result<()>>)
  }));

  let take_id = "01940000-0000-7000-8000-000000000003";
  let take_fixture = build_large_fixture(take_id, &folder);
  seed_store_with_fixture(&mini.store, &take_fixture).await;
  mini.m.refresh_index().await;
  mirror.start();
  // Wait for normal background sync to land the record and all 150 blobs on the SSH server
  let last_blob = take_fixture.blobs.last().unwrap().0.clone();
  wait(&mini, "mini mirror synced record and blobs to host", 30_000, || {
    host_sessions.join(format!("{take_id}.json")).is_file()
      && host_sessions.join(take_id).join(&last_blob).is_file()
  })
  .await;
  mini.handle(json!({ "type": "selectSession", "id": take_id })).await;
  wait(&mini, "mini owns live large session", 30_000, || {
    mini.m.live_session(take_id).is_some() && mini.active().is_some_and(|v| v["id"] == take_id && v["status"] == "ready")
  })
  .await;

  // Set up MacBook (`book`) connected to the same SSH server
  let book_conn = lab.engine("book");
  book_conn.op(ConnectionOp::Add { alias: alias.clone() }).await.unwrap();
  let book_root = lab.path().join("book-home");
  let book = Mgr::new(&book_root.join("sessions"), Opts { remote: Some(book_conn.clone()), ..opts });
  book.init().await;
  book.handle(json!({ "type": "categoryOp", "op": "addProject", "cwd": folder })).await;
  wait(&book, "book sees both remote sessions", 30_000, || {
    let ids = book.session_ids();
    ids.iter().any(|x| x == ssh_fork_src) && ids.iter().any(|x| x == take_id)
  })
  .await;

  // Case 4: SSH remote large session -> Sub-branch at early turn (turnIndex = 19) onto MacBook
  let book_v_fork = book.m.attach(None);
  let first_view_ns4 = Arc::new(AtomicU64::new(0));
  let t0_holder4 = Arc::new(Mutex::new(Instant::now()));
  {
    let (fv, t0h) = (first_view_ns4.clone(), t0_holder4.clone());
    book_v_fork.subscribe(Arc::new(move |msg| {
      if let HostMsg::Session { parts: Some(p), .. } = msg
        && p.0.id != ssh_fork_src
        && p.0.id != take_id
      {
        let elapsed = t0h.lock().unwrap().elapsed().as_nanos() as u64;
        let _ = fv.compare_exchange(0, elapsed.max(1), Ordering::SeqCst, Ordering::SeqCst);
      }
    }));
  }
  *t0_holder4.lock().unwrap() = Instant::now();
  let t0 = Instant::now();
  book
    .m
    .handle_for(
      &book_v_fork,
      serde_json::from_value::<WebviewMsg>(json!({
        "type": "forkSession",
        "sessionId": ssh_fork_src,
        "turnIndex": 19,
        "branch": true
      }))
      .unwrap(),
    )
    .await;
  let ssh_fork_early_total_ms = t0.elapsed().as_secs_f64() * 1000.0;
  let ssh_fork_early_first_ms = first_view_ns4.load(Ordering::SeqCst) as f64 / 1_000_000.0;
  assert!(ssh_fork_early_first_ms > 0.0, "Case 4 first_view callback must fire");
  let ssh_fork_id = book_v_fork.active_id().unwrap();
  let verify_book = TranscriptStore::new(book_root.join("sessions"), Arc::new(|_: &str| {}), None);
  assert_eq!(verify_book.load(&ssh_fork_id).await.unwrap().turns.len(), 20);

  // Case 5: MacBook watches Mac Mini's live session via `sessionFeed`, then clicks "Take over" (`takeOverSession { local: true }`)
  let book_v_take = book.m.attach(None);
  book.m.select_session_for(&book_v_take, take_id).await;
  wait(&book, "book receives live feed from mini", 15_000, || {
    book.active_of(&book_v_take).is_some_and(|v| v["id"] == take_id && v["runDevice"]["state"] == "live")
  })
  .await;
  // Pre-cache only the 2 tail images that the windowed viewer would have fetched while watching;
  // leave 28 older images + 120 `.zst` diff blobs uncached on MacBook.
  for (name, bytes) in take_fixture.blobs.iter().filter(|(n, _)| n.ends_with(".png")).rev().take(2) {
    book.store.put_blob(take_id, name, bytes.clone()).await.unwrap();
  }

  let first_local_ns5 = Arc::new(AtomicU64::new(0));
  let t0_holder5 = Arc::new(Mutex::new(Instant::now()));
  {
    let (fv, t0h) = (first_local_ns5.clone(), t0_holder5.clone());
    book_v_take.subscribe(Arc::new(move |msg| {
      // First local view after takeover: `runDevice` and `remoteAuth` are absent from the head JSON
      if let HostMsg::Session { parts: Some(p), .. } = msg
        && p.0.id == take_id
        && !p.0.head.get().contains("\"runDevice\"")
        && !p.0.head.get().contains("\"remoteAuth\"")
      {
        let elapsed = t0h.lock().unwrap().elapsed().as_nanos() as u64;
        let _ = fv.compare_exchange(0, elapsed.max(1), Ordering::SeqCst, Ordering::SeqCst);
      }
    }));
  }

  *t0_holder5.lock().unwrap() = Instant::now();
  let t0 = Instant::now();
  book
    .m
    .handle_for(
      &book_v_take,
      serde_json::from_value::<WebviewMsg>(json!({
        "type": "takeOverSession",
        "sessionId": take_id,
        "local": true
      }))
      .unwrap(),
    )
    .await;
  let takeover_total_ms = t0.elapsed().as_secs_f64() * 1000.0;
  let takeover_first_ms = first_local_ns5.load(Ordering::SeqCst) as f64 / 1_000_000.0;
  assert!(takeover_first_ms > 0.0, "Case 5 first_view callback must fire");
  assert!(book.m.live_session(take_id).is_some(), "book must own the taken-over session locally");
  assert_eq!(verify_book.load(take_id).await.unwrap().turns.len(), 240);

  eprintln!("--------------------------------------------------------------------------------");
  eprintln!("[A/B Benchmark Results]");
  eprintln!("1. Local Live -> Sub-branch (turn 19/240):     first_view = {:8.2} ms | total = {:8.2} ms", live_early_first_ms, live_early_total_ms);
  eprintln!("2. Local Live -> Parallel branch (tail 240):   first_view = {:8.2} ms | total = {:8.2} ms", live_tail_first_ms, live_tail_total_ms);
  eprintln!("3. Local SQLite -> Parallel branch (tail 240): first_view = {:8.2} ms | total = {:8.2} ms", sqlite_tail_first_ms, sqlite_tail_total_ms);
  eprintln!("4. SSH Remote -> Local Sub-branch (turn 19):   first_view = {:8.2} ms | total = {:8.2} ms", ssh_fork_early_first_ms, ssh_fork_early_total_ms);
  eprintln!("5. SSH Cross-Machine Takeover (Mini -> Book):  first_view = {:8.2} ms | total = {:8.2} ms", takeover_first_ms, takeover_total_ms);
  eprintln!("--------------------------------------------------------------------------------\n");

  mirror.stop();
  book.dispose().await;
  mini.dispose().await;
  book_conn.dispose();
  mini_conn.dispose();
}
