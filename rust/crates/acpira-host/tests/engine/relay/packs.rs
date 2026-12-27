//! The caller's changes handed to a thread: the changed files of a round, packs, scouts, executors and reviewers

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_round_reply_ends_with_the_files_it_changed_and_what_its_commands_changed_besides() {
  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let h = Harness::new(&fake, json!({}));
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  // The edit row is counted from its diff; the command wrote gen.txt, which only the work tree snapshot shows
  let task = format!("relay: edit={} run={}", root.join("a.txt").display(), root.join("gen.txt").display());
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("fake-worker", &task)).await);
  assert!(ok, "{text}");
  assert!(
    text.contains("(Acpira: files it edited: a.txt (+1 -0); these also changed while its commands ran: gen.txt.)"),
    "{text}"
  );
  // A work round that only read says so
  let (_, text) = last_text(&run(&s, &roster, 0, ask("fake-worker", "relay: just look")).await);
  assert!(text.contains("(Acpira: it changed no files.)"), "{text}");
  // A read-only round gets a note only when it changed something anyway
  let (_, text) = last_text(&run(&s, &roster, 0, ask("fake-review", "relay: look")).await);
  assert!(!text.contains("(Acpira:"), "{text}");
  let task = format!("relay: run={}", root.join("other.txt").display());
  let (_, text) = last_text(&run(&s, &roster, 0, ask("fake-review", &task)).await);
  assert!(text.contains("(Acpira: it edited no file itself, but these changed while its commands ran: other.txt.)"), "{text}");
  // A round that failed after changing files still reports them with its failure
  let task = format!("relay: fail edit={}", root.join("a.txt").display());
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("fake-worker", &task)).await);
  assert!(!ok && text.contains("model overloaded") && text.contains("(Acpira: files it edited: a.txt"), "{text}");
}

fn git(root: &std::path::Path, args: &[&str]) {
  let out = std::process::Command::new("git").arg("-C").arg(root).args(args).output().unwrap();
  assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

async fn handing_roster(dir: &std::path::Path) -> Arc<Roster> {
  let r = Arc::new(Roster::new(dir));
  r.save(&json!([
    { "name": "Fake Review", "agent": "fake", "mode": "consult" },
    { "name": "Handed", "agent": "fake", "mode": "consult", "changes": true },
  ]))
  .await
  .unwrap();
  r
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_is_handed_the_callers_changes_once_and_then_hears_what_moved_since() {
  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let h = Harness::new(&fake, json!({}));
  let roster = handing_roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();

  // The first round: the brief says a pack is attached, and the pack is an embedded resource (the fake CLI takes them)
  let (ok, first) = last_text(&run(&s, &roster, 0, AskArgs { changes: Some(true), ..ask("fake-review", "relay: echo") }).await);
  assert!(ok, "{first}");
  assert!(first.contains("Attached is the handoff pack of the caller's uncommitted changes"), "{first}");
  assert!(first.contains("[resource file://") && first.contains("# Handoff: uncommitted changes") && first.contains("+two"), "{first}");
  assert!(!first.contains("(Acpira:"), "{first}");
  let thread = thread_of(&first);

  // A later round of the thread is told in one line what moved, without asking again; an untracked file counts
  std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
  std::fs::write(root.join("b.txt"), "new\n").unwrap();
  let (_, second) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..ask("", "relay: echo again") }).await);
  assert!(second.contains("Changed since your last round: a.txt (+2 -0 now), b.txt (newly changed, +1 -0)."), "{second}");
  assert!(!second.contains("[resource") && !second.contains("Attached is the handoff pack"), "{second}");
  // Nothing moved: no line at all
  let (_, third) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread.clone()), ..ask("", "relay: echo once more") }).await);
  assert!(!third.contains("Changed since") && !third.contains("[resource"), "{third}");
  // Unless the call opts out
  std::fs::write(root.join("b.txt"), "new\nmore\n").unwrap();
  let (_, quiet) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), changes: Some(false), ..ask("", "relay: echo quiet") }).await);
  assert!(!quiet.contains("Changed since"), "{quiet}");

  // A persona whose user switched handover on gets the pack without asking, and a call can switch it off
  let (_, handed) = last_text(&run(&s, &roster, 0, ask("handed", "relay: echo")).await);
  assert!(handed.contains("[resource file://") && handed.contains("b.txt"), "{handed}");
  let (_, off) = last_text(&run(&s, &roster, 0, AskArgs { changes: Some(false), ..ask("handed", "relay: echo") }).await);
  assert!(!off.contains("[resource") && !off.contains("Attached is the handoff pack"), "{off}");
  // A plain call hands nothing over
  let (_, plain) = last_text(&run(&s, &roster, 0, ask("fake-review", "relay: echo")).await);
  assert!(!plain.contains("[resource") && !plain.contains("handoff"), "{plain}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pack_goes_inline_where_the_cli_takes_no_embedded_context_and_a_clean_tree_gets_a_note() {
  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_CAPS": "strict" } }));
  let roster = handing_roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("handed", "relay: echo")).await);
  assert!(ok, "{text}");
  assert!(text.contains("[Attachment: handoff-pack.md]\n# Handoff: uncommitted changes") && text.contains("[End of attachment: handoff-pack.md]"), "{text}");
  assert!(!text.contains("[resource"), "{text}");
  // Nothing uncommitted: the round runs on its brief alone and the caller is told why no pack came along
  git(&root, &["checkout", "--", "a.txt"]);
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("handed", "relay: echo")).await);
  assert!(ok && !text.contains("Attachment:"), "{text}");
  assert!(text.contains("(Acpira: there were no uncommitted changes to hand over.)"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pack_covers_the_files_the_caller_edited_until_a_round_it_summoned_could_write_anywhere() {
  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let h = Harness::new(&fake, json!({}));
  // `relay-call:` names fake-review, here a persona that may edit
  let roster = Arc::new(Roster::new(h.dir.path()));
  roster
    .save(&json!([
      { "name": "Handed", "agent": "fake", "mode": "consult", "changes": true },
      { "name": "Fake Review", "agent": "fake", "mode": "work" },
    ]))
    .await
    .unwrap();
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  // Someone else's change in the work tree, then the caller's own edit row
  std::fs::write(root.join("theirs.txt"), "not mine\n").unwrap();
  prompt(&s, &format!("hook-fix:{}", root.join("a.txt").display())).await;
  let (_, text) = last_text(&run(&s, &roster, 0, ask("handed", "relay: echo")).await);
  assert!(text.contains("a.txt") && text.contains("+fixed"), "{text}");
  assert!(!text.contains("theirs.txt"), "only the caller's own edits: {text}");
  // A round the caller summoned in work mode (its row tied to the node) may have written anywhere: from then on the
  // whole work tree goes along
  let task = format!("relay: run={}", root.join("gen.txt").display());
  prompt(&s, &format!("relay-call:{task}")).await;
  let (ok, ran) = last_text(&run(&s, &roster, 0, ask("fake-review", &task)).await);
  assert!(ok && ran.contains("gen.txt"), "{ran}");
  let (_, text) = last_text(&run(&s, &roster, 0, ask("handed", "relay: echo")).await);
  assert!(text.contains("theirs.txt") && text.contains("gen.txt") && text.contains("a.txt"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scout_or_an_executor_continues_its_idle_thread_and_a_reviewer_starts_fresh() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let roster = Arc::new(Roster::new(h.dir.path()));
  roster
    .save(&json!([
      { "name": "Scout", "agent": "fake", "mode": "consult", "duty": "scout" },
      { "name": "Doer", "agent": "fake", "mode": "work", "duty": "executor" },
      { "name": "Checker", "agent": "fake", "mode": "consult", "duty": "reviewer" },
      { "name": "Plain", "agent": "fake", "mode": "consult" },
    ]))
    .await
    .unwrap();
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  let call = |agent: &str, prompt: &str| ask(agent, prompt);

  // A scout called again without a thread continues the same native session
  let (_, first) = last_text(&run(&s, &roster, 0, call("scout", "relay: where is x")).await);
  let (_, second) = last_text(&run(&s, &roster, 0, call("scout", "relay: and y")).await);
  assert!(second.starts_with("reply to relay: and y (round 2, mode plan)"), "{second}");
  assert_eq!(thread_of(&first), thread_of(&second));
  // Unless the call asks for a fresh start
  let (_, fresh) = last_text(&run(&s, &roster, 0, AskArgs { new_thread: Some(true), ..call("scout", "relay: start over") }).await);
  assert!(fresh.starts_with("reply to relay: start over (round 1,"), "{fresh}");
  assert_ne!(thread_of(&fresh), thread_of(&first));
  // An executor too; the newest idle thread is the one continued
  let (_, a) = last_text(&run(&s, &roster, 0, call("doer", "relay: step one")).await);
  let (_, b) = last_text(&run(&s, &roster, 0, call("doer", "relay: step two")).await);
  assert!(b.starts_with("reply to relay: step two (round 2, mode agent)"), "{b}");
  assert_eq!(thread_of(&a), thread_of(&b));
  let (_, c) = last_text(&run(&s, &roster, 0, call("scout", "relay: once more")).await);
  assert_eq!(thread_of(&c), thread_of(&fresh), "{c}");
  // A reviewer and a general persona start fresh every time
  for agent in ["checker", "plain"] {
    let (_, one) = last_text(&run(&s, &roster, 0, call(agent, "relay: review")).await);
    let (_, two) = last_text(&run(&s, &roster, 0, call(agent, "relay: review again")).await);
    assert!(two.starts_with("reply to relay: review again (round 1,"), "{two}");
    assert_ne!(thread_of(&one), thread_of(&two));
  }

  // A busy thread is not continued: the new task gets a conversation of its own
  let (_, busy) = last_text(&run(&s, &roster, 0, AskArgs { wait_secs: Some(0), ..call("doer", "relay: slow job") }).await);
  assert!(busy.contains("is still working"), "{busy}");
  let (_, other) = last_text(&run(&s, &roster, 0, call("doer", "relay: meanwhile")).await);
  assert!(other.starts_with("reply to relay: meanwhile (round 1,"), "{other}");
  assert_ne!(thread_of(&busy), thread_of(&other));
  until(|| !s.background_running(), 8000).await;

  // Nor one whose process is gone (reopening it is not what the call asked for), and the call does not fall back to the
  // scout's older conversation either
  let (_, gone) = last_text(&run(&s, &roster, 0, call("scout", "relay: exit after this")).await);
  until(|| !s.background_running(), 4000).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  let (_, next) = last_text(&run(&s, &roster, 0, call("scout", "relay: after the exit")).await);
  assert!(next.starts_with("reply to relay: after the exit (round 1,"), "{next}");
  assert_ne!(thread_of(&gone), thread_of(&next));
}

#[tokio::test(flavor = "multi_thread")]
async fn user_request_passthrough_attaches_only_on_round_one_and_respects_call_override() {
  let fake = fake_or_skip!();
  let h = Harness::new(&fake, json!({}));
  let roster = Arc::new(Roster::new(h.dir.path()));
  roster
    .save(&json!([
      { "name": "Peer", "agent": "fake", "mode": "work", "duty": "peer", "userRequest": true },
      { "name": "Guided", "agent": "fake", "mode": "work", "duty": "guided" },
    ]))
    .await
    .unwrap();
  let s = Disposing(h.session("/tmp"));
  s.start().await;
  prompt(&s, "Build the underwater cavern to match the concept art.").await;

  // Persona with userRequest switched on gets <user-request> + <caller-handoff> + peer frame on round 1
  let (ok, r1) = last_text(&run(&s, &roster, 0, ask("peer", "relay: echo")).await);
  assert!(ok, "{r1}");
  assert!(r1.contains("<user-request session=\"acpira://session/"), "{r1}");
  assert!(r1.contains("Build the underwater cavern to match the concept art."), "{r1}");
  assert!(r1.contains("<caller-handoff from=") && r1.contains("relay: echo"), "{r1}");
  assert!(r1.contains("as an autonomous peer"), "{r1}");
  let thread = thread_of(&r1);

  // Round 2 of the same thread does not repeat the raw user request
  let (ok, r2) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "relay: echo") }).await);
  assert!(ok, "{r2}");
  assert!(!r2.contains("<user-request"), "{r2}");

  // Caller can explicitly suppress user_request on a peer persona that has it switched on
  let (ok, suppressed) = last_text(&run(&s, &roster, 0, AskArgs { user_request: Some(false), ..ask("peer", "relay: echo") }).await);
  assert!(ok, "{suppressed}");
  assert!(!suppressed.contains("<user-request"), "{suppressed}");

  // Guided persona omits user_request by default, gets guided frame, keeps its idle thread, and opens a fresh round-1
  // thread automatically when the caller explicitly passes user_request: true without naming a thread
  let (ok, g1) = last_text(&run(&s, &roster, 0, ask("guided", "relay: echo")).await);
  assert!(ok, "{g1}");
  assert!(!g1.contains("<user-request") && g1.contains("Stay strictly within the requested scope"), "{g1}");
  let g_thread = thread_of(&g1);
  let (ok, g2) = last_text(&run(&s, &roster, 0, ask("guided", "relay: echo")).await);
  assert!(ok && thread_of(&g2) == g_thread, "{g2}");
  let (ok, opted_in) = last_text(&run(&s, &roster, 0, AskArgs { user_request: Some(true), ..ask("guided", "relay: echo") }).await);
  assert!(ok, "{opted_in}");
  assert_ne!(thread_of(&opted_in), g_thread, "explicit user_request: true should open a fresh round-1 thread: {opted_in}");
  assert!(opted_in.contains("<user-request") && opted_in.contains("turn=\"1\"") && opted_in.contains("Build the underwater cavern"), "{opted_in}");

  // Nested calls never re-read newer or omitted root user turns:
  // 1) A caller started with user_request suppressed cannot pass root intent to its own child
  let suppressed_thread = thread_of(&suppressed);
  let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
  s.0.clone().relay_ask(roster.clone(), Some(suppressed_thread), 1, ask("peer", "relay: echo"), tx).await;
  let mut lines = vec![];
  while let Some(r) = rx.recv().await {
    lines.push(r);
  }
  let (ok, nested_omitted) = last_text(&lines);
  assert!(ok, "{nested_omitted}");
  assert!(!nested_omitted.contains("<user-request"), "nested call from suppressed caller must not fetch root intent: {nested_omitted}");

  // 2) After a newer unrelated user turn B arrives on root, a nested call from the original peer forwards its frozen
  // snapshot from turn 1 rather than leaking turn 2
  prompt(&s, "Unrelated secret project B.").await;
  let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
  s.0.clone().relay_ask(roster.clone(), Some(thread_of(&r1)), 1, ask("peer", "relay: echo"), tx).await;
  let mut lines = vec![];
  while let Some(r) = rx.recv().await {
    lines.push(r);
  }
  let (ok, nested_frozen) = last_text(&lines);
  assert!(ok, "{nested_frozen}");
  assert!(nested_frozen.contains("Build the underwater cavern") && !nested_frozen.contains("Unrelated secret project B"), "{nested_frozen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn before_relay_hooks_and_decision_model_route_context_block_and_semantic_flags() {
  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let hooks_dir = root.join(".agents");
  std::fs::create_dir_all(&hooks_dir).unwrap();
  std::fs::write(
    hooks_dir.join("relay.cjs"),
    r#"
const input = JSON.parse(require('fs').readFileSync(0, 'utf8'));
if (input.prompt.includes('FORBIDDEN')) { process.stderr.write('script blocked relay'); process.exit(2); }
process.stdout.write(`script saw ${input.hook_event_name} ${input.subagent.duty} ${input.mode} round ${input.round}`);
"#,
  )
  .unwrap();
  std::fs::write(
    hooks_dir.join("hooks.json"),
    json!({
      "beforeRelay": "node .agents/relay.cjs",
      "decisions": [{
        "id": "peer-check",
        "on": "beforeRelay",
        "question": "Should this peer relay include workspace architecture notes?",
        "action": "context",
        "message": "DECISION-RELAY-NOTE",
        "when": { "duties": ["peer"] }
      }]
    })
    .to_string(),
  )
  .unwrap();

  let mut h = Harness::new(&fake, json!({}));
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  let calls = crate::acp_session::decision_fixture::scorer(h.dir.path(), 8);
  let roster = Arc::new(Roster::new(h.dir.path()));
  roster.save(&json!([{ "name": "Peer", "agent": "fake", "mode": "work", "duty": "peer" }])).await.unwrap();
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  prompt(&s, "Review the authentication design carefully.").await;

  // 1) beforeRelay script can block a delegation cleanly back to the caller
  let (ok, blocked) = last_text(&run(&s, &roster, 0, ask("peer", "relay: echo FORBIDDEN")).await);
  assert!(!ok && blocked.contains("script blocked relay"), "{blocked}");

  // 2) On round 1 with a long peer prompt and no explicit user_request, the loopback scorer batches the workspace rule
  //    plus built-in _ur, _rev, and _mm probes in one request, injecting all four signals into the child brief
  let long_prompt = format!("relay: echo {}", "verify every line and coordinate carefully ".repeat(6));
  let (ok, routed) = last_text(&run(&s, &roster, 0, ask("peer", &long_prompt)).await);
  assert!(ok, "{routed}");
  assert!(routed.contains("script saw SubagentStart peer work round 1"), "{routed}");
  assert!(routed.contains("DECISION-RELAY-NOTE"), "{routed}");
  assert!(routed.contains("<user-request session=\"acpira://session/") && routed.contains("Review the authentication design carefully."), "{routed}");
  assert!(routed.contains("<relay-guidance>"), "{routed}");
  assert!(routed.contains("asked you for an independent review"), "{routed}");

  let reqs = calls.lock().unwrap();
  let relay_req = reqs.iter().find(|r| r["questions"].get("_rev").is_some()).expect("batched beforeRelay scorer request");
  let qs = relay_req["questions"].as_object().unwrap();
  assert!(qs.contains_key("r0") && qs.contains_key("_ur") && qs.contains_key("_rev") && qs.contains_key("_mm"), "{qs:?}");
}

/// The resident fixture logs the wire payload before returning its verdict.
const RELAY_PLUGIN: &str = r#"
import { createInterface } from 'node:readline';
import { appendFileSync, mkdirSync } from 'node:fs';
let data;
const rl = createInterface({ input: process.stdin });
rl.on('close', () => process.exit(0));
rl.on('line', line => {
  const { id, method, params: p } = JSON.parse(line);
  const answer = result => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n');
  if (method === 'initialize') {
    data = p.plugin.data;
    mkdirSync(data, { recursive: true });
    return answer({ protocolVersion: 1 });
  }
  if (!method.startsWith('hook/')) return;
  appendFileSync(data + '/events.ndjson', JSON.stringify(p) + '\n');
  if (method === 'hook/relay.before') {
    if (p.prompt === 'denied') return answer({ block: 'resident refused task' });
    return answer({ prompt: 'relay: echo rewritten', context: 'resident brief', userRequest: p.prompt !== 'omit', reviewFrame: true });
  }
  if (p.reply.includes('steer on retry')) return answer({ block: 'check a slow tool' });
  if (p.gateRound === 0) return answer({ block: 'Please correct hook-fix:' + p.cwd + '/fixed.txt' });
  answer({ context: 'resident accepted ' + p.reply });
});
"#;

#[tokio::test(flavor = "multi_thread")]
async fn resident_before_relay_rewrites_the_task_and_only_an_admitted_round_consumes_once() {
  use crate::acp_session::plugin_runtime::{heard, plugin};

  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  std::fs::create_dir_all(root.join(".agents")).unwrap();
  std::fs::write(
    root.join(".agents/hooks.json"),
    json!({
      "beforeRelay": "node -e \"console.log('command brief')\"",
      "decisions": [{
        "id": "once", "on": "relay.before", "question": "Include the first hint?", "action": "context",
        "message": "one-time hint", "when": { "once": true }
      }]
    }).to_string(),
  ).unwrap();
  let mut h = Harness::new(&fake, json!({}));
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  let calls = crate::acp_session::decision_fixture::scorer(h.dir.path(), 8);
  let rt = plugin(h.dir.path(), "rec", RELAY_PLUGIN, &[], &["relay.before"]).await;
  h.deps.plugin_runtime = Some(rt.clone());
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  prompt(&s, "relay-call:original").await;
  let (ok, blocked) = last_text(&run(&s, &roster, 0, ask("fake-review", "denied")).await);
  assert!(!ok && blocked.contains("rec: resident refused task") && nodes(&s).is_empty(), "{blocked}");

  let (ok, text) = last_text(&run(&s, &roster, 0, ask("fake-review", "original")).await);
  assert!(ok && text.starts_with("reply to relay: echo rewritten"), "{text}");
  assert!(text.contains("asked you for an independent review") && text.contains("<user-request "), "{text}");
  let command = text.find("command brief").unwrap();
  let rule = text.find("one-time hint").unwrap();
  let resident = text.find("<plugin-context plugin=\"rec\">\nresident brief").unwrap();
  assert!(command < rule && rule < resident, "{text}");
  expect_match(&nodes(&s)[0], json!({ "task": "relay: echo rewritten", "peer": { "toolCallId": "ak1" } }));
  expect_match(&heard(h.dir.path())[1], json!({
    "session": s.id, "agent": "fake", "depth": 0, "round": 1, "mode": "consult", "prompt": "original",
    "persona": { "id": "fake-review", "agent": "fake", "duty": "general", "name": "Fake Review" },
    "changes": false, "userRequest": true,
  }));
  for (request, task) in [(true, "omit"), (false, "no forwarding")] {
    let args = AskArgs { user_request: Some(request), ..ask("fake-review", task) };
    let (ok, text) = last_text(&run(&s, &roster, 0, args).await);
    assert!(ok && !text.contains("<user-request ") && !text.contains("one-time hint"), "{text}");
  }
  let scored = calls.lock().unwrap().iter().filter(|r| r["questions"]["r0"]["instructions"] == "Include the first hint?").count();
  assert_eq!(scored, 2);
  // An unconfigured workspace has no decision model to turn on request forwarding.
  let plain = tempfile::tempdir().unwrap();
  h.deps.data_home = None;
  let other = Disposing(h.session(&plain.path().to_string_lossy()));
  other.start().await;
  prompt(&other, "Forward these words.").await;
  let (ok, text) = last_text(&run(&other, &roster, 0, ask("fake-review", "forward")).await);
  assert!(ok && text.contains("Forward these words.") && text.contains("<user-request "), "{text}");
  assert_eq!(heard(h.dir.path()).last().unwrap()["userRequest"], false);
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resident_after_relay_alone_reworks_in_the_same_native_session_and_returns_only_the_final_reply() {
  use crate::acp_session::plugin_runtime::{heard, plugin};

  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let logs = tempfile::tempdir().unwrap();
  let log = logs.path().join("prompts.jsonl");
  let mut h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_LOG": log } }));
  let rt = plugin(h.dir.path(), "rec", RELAY_PLUGIN, &[], &["relay.after"]).await;
  h.deps.plugin_runtime = Some(rt.clone());
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  let task = format!("relay: edit={} run={}", root.join("a.txt").display(), root.join("gen.txt").display());
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("fake-worker", &task)).await);
  assert!(ok && text.starts_with("fixed") && text.contains("resident accepted fixed") && !text.contains("reply to relay:"), "{text}");
  let thread = thread_of(&text);
  let gates = heard(h.dir.path());
  assert_eq!(gates.len(), 2);
  expect_match(&gates[0], json!({
    "session": s.id, "agent": "fake", "round": 1, "depth": 0, "gateRound": 0, "mode": "work", "thread": thread,
    "persona": { "id": "fake-worker", "agent": "fake" }, "stop": "end_turn",
    "changedFiles": [root.join("a.txt"), root.join("gen.txt")], "edits": [root.join("a.txt")],
  }));
  assert!(gates[0]["reply"].as_str().unwrap().starts_with("reply to relay: edit="));
  expect_match(&gates[1], json!({
    "round": 1, "gateRound": 1, "thread": thread, "reply": "fixed",
    "changedFiles": [root.join("a.txt"), root.join("fixed.txt"), root.join("gen.txt")], "edits": [root.join("a.txt"), root.join("fixed.txt")],
  }));
  let list = nodes(&s);
  assert_eq!(list.len(), 1);
  let prompts: Vec<Value> = std::fs::read_to_string(log).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
  assert_eq!(prompts.len(), 2);
  for p in &prompts {
    assert_eq!(p["sessionId"], list[0]["harness"]["sessionId"]);
  }
  assert!(prompts[1]["text"].as_str().unwrap().contains("rec: Please correct hook-fix:"));
  let (turns, ..) = s.subagent_transcript(list[0]["id"].as_str().unwrap()).unwrap();
  let turns: Value = serde_json::from_str(turns.get()).unwrap();
  assert_eq!(turns.as_array().unwrap().len(), 4, "{turns}");
  expect_match(&turns[2], json!({ "role": "user", "auto": true, "text": prompts[1]["text"] }));
  let (ok, again) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), ..ask("", "") }).await);
  assert!(ok && again == text, "{again}");
  assert_eq!(heard(h.dir.path()).len(), 2);
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_relay_commands_gate_the_batch_and_resident_checks_only_see_the_corrected_reply() {
  use crate::acp_session::plugin_runtime::{heard, plugin};

  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  std::fs::create_dir_all(root.join(".agents")).unwrap();
  std::fs::write(
    root.join(".agents/stop.cjs"),
    r#"
const fs = require('fs');
const p = JSON.parse(fs.readFileSync(0, 'utf8'));
fs.appendFileSync('.git/gates.jsonl', JSON.stringify(p) + '\n');
if (!p.stop_hook_active) {
  console.log(JSON.stringify({ decision: 'block', reason: 'hook-fix:' + p.cwd + '/fixed.txt' }));
} else {
  console.log(JSON.stringify({ hookSpecificOutput: { additionalContext: 'script accepted ' + p.reply } }));
}
"#,
  ).unwrap();
  std::fs::write(
    root.join(".agents/hooks.json"),
    json!({
      "relay.after": { "run": "node .agents/stop.cjs", "rounds": 1 },
      "decisions": [
        { "id": "command", "on": "afterRelay", "question": "Inspect generated files?", "action": "context", "message": "checked command",
          "when": { "paths": ["gen.txt"], "agents": ["helper"], "duties": ["guided"] } },
        { "id": "edit", "on": "relay.after", "question": "Inspect edits?", "action": "context", "message": "checked edit",
          "when": { "paths": ["fixed.txt"] } },
        { "id": "other", "on": "afterRelay", "question": "Unrelated?", "action": "block", "message": "unrelated",
          "when": { "paths": ["other/**"] } }
      ],
    }).to_string(),
  ).unwrap();
  let mut h = Harness::new(&fake, json!({}));
  let mut settings = fake.setting(json!({}));
  settings["helper"] = fake.setting_as("helper", json!({}))["helper"].clone();
  h.deps.registry = Arc::new(acpira_host::acp::agents::registry::AgentRegistry::new(&settings));
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  let calls = crate::acp_session::decision_fixture::scorer(h.dir.path(), 3);
  let rt = plugin(h.dir.path(), "rec", RELAY_PLUGIN, &[], &["relay.after"]).await;
  h.deps.plugin_runtime = Some(rt.clone());
  let roster = Arc::new(Roster::new(h.dir.path()));
  roster.save(&json!([{ "name": "Doer", "agent": "helper", "mode": "work", "duty": "guided" }])).await.unwrap();
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  let task = format!("relay: run={}", root.join("gen.txt").display());
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("doer", &task)).await);
  assert!(ok && text.starts_with("fixed"), "{text}");
  assert!(text.contains("script accepted fixed; checked command; checked edit; resident accepted fixed"), "{text}");
  let scripts: Vec<Value> = std::fs::read_to_string(root.join(".git/gates.jsonl")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
  assert_eq!(scripts.len(), 2);
  expect_match(&scripts[0], json!({
    "hook_event_name": "SubagentStop", "session_id": s.id, "thread": thread_of(&text), "depth": 0, "round": 1,
    "gate_round": 0, "stop_hook_active": false, "subagent": { "agent": "helper", "duty": "guided" },
    "changed_files": [root.join("gen.txt")], "edits": [],
  }));
  expect_match(&scripts[1], json!({
    "gate_round": 1, "stop_hook_active": true, "reply": "fixed", "changed_files": [root.join("fixed.txt"), root.join("gen.txt")],
    "edits": [root.join("fixed.txt")],
  }));
  let scored = calls.lock().unwrap().clone();
  assert_eq!(scored.len(), 1, "{scored:?}");
  assert_eq!(scored[0]["questions"].as_object().unwrap().len(), 2);
  let state: Value = serde_json::from_str(scored[0]["state"].as_str().unwrap()).unwrap();
  expect_match(&state, json!({ "changed_files": ["fixed.txt", "gen.txt"], "edits": ["fixed.txt"], "gate_round": 1, "reply": "fixed" }));
  let resident = heard(h.dir.path());
  assert_eq!(resident.len(), 1);
  assert_eq!(resident[0]["gateRound"], 1);
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_relay_combines_reasons_and_warns_at_the_limit_without_leaking_rejected_context() {
  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  std::fs::create_dir_all(root.join(".agents")).unwrap();
  std::fs::write(
    root.join(".agents/hooks.json"),
    json!({
      "afterRelay": { "run": "node -e \"console.log('unaccepted note')\"", "rounds": 1 },
      "decisions": [
        { "id": "a", "on": "afterRelay", "question": "Recheck A?", "action": "block", "message": "first reason" },
        { "id": "b", "on": "afterRelay", "question": "Recheck B?", "action": "block", "message": "second reason" }
      ],
    }).to_string(),
  ).unwrap();
  let mut h = Harness::new(&fake, json!({}));
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  let calls = crate::acp_session::decision_fixture::scorer(h.dir.path(), 4);
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("fake-review", "relay: look")).await);
  assert!(ok && text.contains("Warning: afterRelay") && text.contains("first reason") && text.contains("second reason"), "{text}");
  assert!(!text.contains("unaccepted note"), "{text}");
  let (turns, ..) = s.subagent_transcript(nodes(&s)[0]["id"].as_str().unwrap()).unwrap();
  let turns: Value = serde_json::from_str(turns.get()).unwrap();
  assert_eq!(turns.as_array().unwrap().len(), 4);
  assert!(turns[2]["text"].as_str().unwrap().contains("first reason\n\nsecond reason"));
  assert_eq!(calls.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_relay_skips_errored_interrupted_and_cancelled_children() {
  use crate::acp_session::plugin_runtime::{heard, plugin};

  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let mut h = Harness::new(&fake, json!({}));
  let rt = plugin(h.dir.path(), "rec", RELAY_PLUGIN, &[], &["relay.after"]).await;
  h.deps.plugin_runtime = Some(rt.clone());
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("fake-worker", "relay: fail")).await);
  assert!(!ok && text.contains("model overloaded"), "{text}");
  let (_, text) = last_text(&run(&s, &roster, 0, ask("fake-worker", "truncate")).await);
  assert!(text.starts_with("once upon a"), "{text}");
  let (_, started) = last_text(&run(&s, &roster, 0, send_off("fake-worker", "relay: slow")).await);
  let thread = thread_of(&started);
  until(|| nodes(&s).last().is_some_and(|n| n["harness"]["sessionId"].is_string()), 8000).await;
  let (ok, text) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), stop: Some(true), ..ask("", "") }).await);
  assert!(ok && text.contains("was cancelled"), "{text}");
  assert!(heard(h.dir.path()).is_empty());
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_after_relay_correction_takes_guidance_and_stop_on_the_original_node() {
  use crate::acp_session::plugin_runtime::{heard, plugin};

  let fake = fake_or_skip!();
  let root = tempfile::tempdir().unwrap();
  let mut h = Harness::new(&fake, json!({ "env": { "FAKE_STEERING": "codex" } }));
  let rt = plugin(h.dir.path(), "rec", RELAY_PLUGIN, &[], &["relay.after"]).await;
  h.deps.plugin_runtime = Some(rt.clone());
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.path().to_string_lossy()));
  s.start().await;
  let (_, sent) = last_text(&run(&s, &roster, 0, send_off("fake-worker", "relay: steer on retry")).await);
  let thread = thread_of(&sent);
  let transcript = || s.subagent_transcript(&thread).unwrap().0;
  until(|| transcript().get().contains("slow-tool"), 8000).await;
  let guidance = AskArgs { thread: Some(thread.clone()), ..send_off("", "check the second file too") };
  let (ok, receipt) = last_text(&run(&s, &roster, 0, guidance).await);
  assert!(ok && receipt.contains("Guidance sent"), "{receipt}");
  assert!(transcript().get().contains("check the second file too"));
  let (ok, stopped) = last_text(&run(&s, &roster, 0, AskArgs { thread: Some(thread), stop: Some(true), ..ask("", "") }).await);
  assert!(ok && stopped.contains("was cancelled"), "{stopped}");
  assert_eq!(heard(h.dir.path()).len(), 1);
  assert_eq!(nodes(&s).len(), 1);
  rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_parent_relay_while_child_before_relay_waits_never_starts_the_child() {
  let fake = fake_or_skip!();
  let Some((_keep, root)) = repo() else { return };
  let log = root.join(".git/child-prompts.jsonl");
  std::fs::create_dir_all(root.join(".agents")).unwrap();
  std::fs::write(
    root.join(".agents/slow-nested.cjs"),
    r#"const p = JSON.parse(require('fs').readFileSync(0, 'utf8'));
if (p.depth > 0) setTimeout(() => process.exit(0), 2000);"#,
  ).unwrap();
  std::fs::write(root.join(".agents/hooks.json"), json!({ "beforeRelay": "node .agents/slow-nested.cjs" }).to_string()).unwrap();

  let h = Harness::new(&fake, json!({ "env": { "FAKE_PROMPT_LOG": log } }));
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.to_string_lossy()));
  s.start().await;

  // Start a slow parent relay on depth 0
  let (_, sent) = last_text(&run(&s, &roster, 0, send_off("fake-worker", "relay: slow")).await);
  let parent_thread = thread_of(&sent);
  until(|| nodes(&s).iter().any(|n| n["harness"]["thread"] == parent_thread && n["harness"]["sessionId"].is_string()), 8000).await;
  let parent_node = nodes(&s).into_iter().find(|n| n["harness"]["thread"] == parent_thread).unwrap()["id"].as_str().unwrap().to_owned();

  // Launch a nested child delegation whose `beforeRelay` blocks for 2 s, then cancel the parent immediately
  let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
  tokio::spawn(s.0.clone().relay_ask(roster.clone(), Some(parent_thread.clone()), 1, send_off("fake-review", "relay: echo never-runs"), tx));
  tokio::time::sleep(std::time::Duration::from_millis(120)).await;
  s.cancel_subagent(&parent_node).await;

  let mut replies = vec![];
  while let Some(r) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("cancelled nested reply") {
    replies.push(r);
  }
  let (ok, reply) = last_text(&replies);
  assert!(!ok && reply.contains("stopped"), "{reply}");
  assert_eq!(nodes(&s).len(), 1, "cancelled parent must not admit a nested child node");
  let prompts = std::fs::read_to_string(&log).unwrap_or_default();
  assert!(!prompts.contains("never-runs"), "child CLI must never receive a prompt: {prompts}");
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_ask_verdict_cannot_relax_a_consult_child_mode_switch_denial() {
  use crate::acp_session::plugin_runtime::plugin;

  let fake = fake_or_skip!();
  let root = tempfile::tempdir().unwrap();
  let ask_plugin = r#"
import { createInterface } from 'node:readline';
createInterface({ input: process.stdin }).on('line', line => {
  const { id, method } = JSON.parse(line);
  if (id === undefined) return;
  const result = method === 'initialize' ? { protocolVersion: 1 } : { decision: 'ask' };
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n');
});
"#;
  let mut h = Harness::new(&fake, json!({}));
  let rt = plugin(h.dir.path(), "asker", ask_plugin, &[], &["permission.before"]).await;
  h.deps.plugin_runtime = Some(rt.clone());
  let roster = roster(h.dir.path()).await;
  let s = Disposing(h.session(&root.path().to_string_lossy()));
  s.start().await;

  // `fake-review` runs in `consult` (read-only) mode: even with a plugin answering `{ decision: "ask" }`,
  // ExitPlanMode (`relay: leaveplan`) must still be rejected without opening a permission card
  let (ok, text) = last_text(&run(&s, &roster, 0, ask("fake-review", "relay: leaveplan")).await);
  assert!(ok && text.contains("leave=no"), "{text}");
  assert!(nodes(&s)[0]["permissions"].as_array().is_none_or(Vec::is_empty), "{:?}", nodes(&s)[0]);
  rt.stop_all().await;
}
