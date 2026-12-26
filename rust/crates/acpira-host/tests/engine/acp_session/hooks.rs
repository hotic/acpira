//! Workspace hooks (`.agents/hooks.json`): context on the first prompt, `beforePrompt` on every user prompt,
//! `beforeEdit` on permission requests and on the
//! turn's own edits, `afterTurn` sending its findings back as automatic follow-ups

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// A git work tree with a hooks file and two node hook scripts that log every payload next to themselves:
/// - before.cjs denies edits of `guarded.txt` until a tool has looked at RULES.md;
/// - after.cjs blocks while a file the turn changed holds "bad\n", naming it with `hook-fix:` (the fake agent's cue);
/// - always.cjs blocks every time, through exit code 2;
/// - every-other.cjs blocks on its 1st, 3rd, 5th … run and passes on the others;
/// - prompt.cjs adds context to a prompt naming `wish:` and blocks one naming `forbidden`
struct Project {
  _dir: tempfile::TempDir,
  root: PathBuf,
}

const BEFORE: &str = r#"
const fs = require('fs'), path = require('path');
const input = JSON.parse(fs.readFileSync(0, 'utf8'));
fs.appendFileSync(path.join(__dirname, 'before.log'), JSON.stringify(input) + '\n');
const guarded = (input.files || []).some(f => f.endsWith('guarded.txt'));
const read = (input.read_files || []).some(r => r.includes('RULES.md'));
if (guarded && !read) {
  process.stdout.write(JSON.stringify({ hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny', permissionDecisionReason: 'read RULES.md first' } }));
}
"#;

const AFTER: &str = r#"
const fs = require('fs'), path = require('path');
const input = JSON.parse(fs.readFileSync(0, 'utf8'));
fs.appendFileSync(path.join(__dirname, 'after.log'), JSON.stringify(input) + '\n');
const bad = (input.turn_files || []).filter(f => fs.existsSync(f) && fs.readFileSync(f, 'utf8') === 'bad\n');
if (bad.length) process.stdout.write(JSON.stringify({ decision: 'block', reason: bad.map(f => `${path.basename(f)} is bad; hook-fix:${f}`).join('\n') }));
"#;

const ALWAYS: &str = r#"
require('fs').readFileSync(0);
process.stderr.write('nope');
process.exit(2);
"#;

const EVERY_OTHER: &str = r#"
const fs = require('fs'), path = require('path');
require('fs').readFileSync(0);
const file = path.join(__dirname, 'every-other.count');
const n = (fs.existsSync(file) ? Number(fs.readFileSync(file, 'utf8')) : 0) + 1;
fs.writeFileSync(file, String(n));
if (n % 2 === 1) { process.stderr.write('odd run'); process.exit(2); }
"#;

const PROMPT: &str = r#"
const fs = require('fs'), path = require('path');
const input = JSON.parse(fs.readFileSync(0, 'utf8'));
fs.appendFileSync(path.join(__dirname, 'prompt.log'), JSON.stringify(input) + '\n');
if (input.prompt.includes('forbidden')) process.stdout.write(JSON.stringify({ decision: 'block', reason: 'not allowed here' }));
else if (input.prompt.includes('wish:')) process.stdout.write(JSON.stringify({ hookSpecificOutput: { hookEventName: 'UserPromptSubmit', additionalContext: 'read wish-to-blocks first' } }));
"#;

fn git(root: &Path, args: &[&str]) {
  let ok = std::process::Command::new("git").arg("-C").arg(root).args(args).output().map(|o| o.status.success());
  assert_eq!(ok.ok(), Some(true), "git {args:?}");
}

impl Project {
  /// `hooks` names scripts by file name; they become `node "<abs path>"` commands
  fn new(hooks: Value) -> Project {
    let dir = tempfile::tempdir().unwrap();
    let root = acpira_host::platform::paths::canonical_for_cli(dir.path()).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "t@t"]);
    git(&root, &["config", "user.name", "t"]);
    std::fs::write(root.join("RULES.md"), "Rule one: never write bad files.\n").unwrap();
    std::fs::write(root.join("guarded.txt"), "ok\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "base"]);
    let hooks_dir = root.join(".agents");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    for (name, body) in [("before.cjs", BEFORE), ("after.cjs", AFTER), ("always.cjs", ALWAYS), ("every-other.cjs", EVERY_OTHER), ("prompt.cjs", PROMPT)] {
      std::fs::write(hooks_dir.join(name), body).unwrap();
    }
    let command = |v: &Value| -> Value {
      match v {
        Value::String(name) => json!(format!("node \"{}\"", hooks_dir.join(name).display())),
        Value::Object(o) => {
          let mut o = o.clone();
          let name = o["run"].as_str().unwrap().to_owned();
          o.insert("run".into(), json!(format!("node \"{}\"", hooks_dir.join(name).display())));
          Value::Object(o)
        }
        other => other.clone(),
      }
    };
    let mut cfg = hooks.as_object().unwrap().clone();
    for key in ["beforePrompt", "beforeEdit", "afterTurn"] {
      if let Some(v) = cfg.get(key).cloned() {
        cfg.insert(key.into(), command(&v));
      }
    }
    std::fs::write(hooks_dir.join("hooks.json"), serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
    // The hook scripts and their logs are not the agent's work
    std::fs::write(root.join(".git/info/exclude"), ".agents/\n").unwrap();
    Project { _dir: dir, root }
  }

  fn cwd(&self) -> String {
    self.root.to_string_lossy().into_owned()
  }

  fn file(&self, name: &str) -> String {
    self.root.join(name).to_string_lossy().into_owned()
  }

  fn payloads(&self, log: &str) -> Vec<Value> {
    std::fs::read_to_string(self.root.join(".agents").join(log))
      .unwrap_or_default()
      .lines()
      .map(|l| serde_json::from_str(l).unwrap())
      .collect()
  }
}

use super::decision_fixture;

#[tokio::test(flavor = "multi_thread")]
async fn decision_only_gate_releases_after_one_correction() {
  let fake = crate::support::FakeAgent::locate().expect("fake agent installed");
  let p = Project::new(json!({"decisionRounds":1,"decisions":[{"id":"check","on":"afterTurn","question":"Is verification missing?","action":"block","message":"Please verify"}]}));
  let mut h = Harness::new(&fake, json!({}));
  let seen = decision_fixture::scorer(h.dir.path(), 2);
  h.deps.data_home = Some(h.dir.path().into());
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "private original text").await;
  until(|| count(&h, "hooks: gate gave up") == 1, 20000).await;
  assert_eq!(turns_in(&view(&s)), 4);
  assert!(!s.is_running());
  let calls = seen.lock().unwrap();
  assert_eq!(calls.len(), 2);
  for req in calls.iter() {
    assert!(!req.to_string().contains("private original text"));
    assert!(req["state"].as_str().unwrap().contains("turn_tools"));
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn decision_batch_dispatches_once_after_script_passes() {
  let fake=crate::support::FakeAgent::locate().expect("fake agent installed");
  let p=Project::new(json!({"beforePrompt":"prompt.cjs","decisions":[{"id":"context","on":"beforePrompt","question":"Include reminder?","action":"context","message":"REVIEW-ONCE","when":{"once":true}}]}));
  let skill=p.root.join(".agents/skills/fixture-folder"); std::fs::create_dir_all(&skill).unwrap();
  std::fs::write(skill.join("SKILL.md"),"---\nname: alpha-fixture\ndescription: >-\n  Check fixture inputs\n  across folded lines\n---\nUse the project fixture.").unwrap();
  let mut h=Harness::for_agent(&fake,"codex",json!({})); h.deps.data_home=Some(h.dir.path().into());
  let calls=decision_fixture::scorer(h.dir.path(),3); let s=started(&h,&p.cwd()).await;
  prompt(&s,"forbidden").await; assert!(calls.lock().unwrap().is_empty());
  prompt(&s,"echo-text first").await; let first=view(&s).to_string();
  assert!(first.contains("REVIEW-ONCE") && first.contains("Read skill alpha-fixture"),"{first}");
  assert_eq!(calls.lock().unwrap().len(),1);
  assert!(calls.lock().unwrap()[0]["questions"].get("r0").is_some());
  assert!(calls.lock().unwrap()[0]["questions"].to_string().contains("Check fixture inputs across folded lines"));
  prompt(&s,"echo-text next").await; let calls=calls.lock().unwrap();
  assert!(calls.iter().skip(1).all(|r|r["questions"].get("r0").is_none() && !r["questions"].to_string().contains("Check fixture inputs")));
}

#[tokio::test(flavor = "multi_thread")]
async fn decision_cancel_preserves_once_for_next_delivery() {
  let fake=crate::support::FakeAgent::locate().expect("fake agent installed");
  let p=Project::new(json!({"decisions":[{"id":"once","on":"beforePrompt","question":"Add context?","action":"context","message":"ACCEPTED-ONCE","when":{"once":true}}]}));
  let mut h=Harness::new(&fake,json!({})); h.deps.data_home=Some(h.dir.path().into());
  let calls=decision_fixture::delayed_scorer(h.dir.path(),2,250); let s=started(&h,&p.cwd()).await;
  let sending=spawn_prompt(&s,"echo-text cancelled");
  until(||calls.lock().unwrap().len()==1,5000).await; s.cancel().await; sending.await.unwrap();
  prompt(&s,"echo-text accepted").await;
  assert_eq!(calls.lock().unwrap().len(),2);assert!(view(&s).to_string().contains("ACCEPTED-ONCE"));
}

#[tokio::test(flavor = "multi_thread")]
async fn decision_rules_reserve_capacity_before_skills() {
  let fake=crate::support::FakeAgent::locate().expect("fake agent installed");
  let rules:Vec<_>=(0..33).map(|i|json!({"id":format!("r{i}"),"on":"beforePrompt","question":"Add reminder?","action":"context","message":"Review fixture"})).collect();
  let p=Project::new(json!({"decisions":rules}));
  let mut h=Harness::for_agent(&fake,"codex",json!({})); h.deps.data_home=Some(h.dir.path().into());
  let skills=p.root.join(".agents/skills/example");std::fs::create_dir_all(&skills).unwrap();
  std::fs::write(skills.join("SKILL.md"),"---\ndescription: inspect a fixture\n---\nReview inputs").unwrap();
  let notices=std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
  let out=notices.clone(); h.deps.notify=Some(std::sync::Arc::new(move |text|out.lock().unwrap().push(text.to_owned())));
  let calls=decision_fixture::scorer(h.dir.path(),1); let s=started(&h,&p.cwd()).await;
  prompt(&s,"echo-text overflow").await; assert!(calls.lock().unwrap().is_empty());
  assert!(notices.lock().unwrap().iter().any(|n|n.contains("maximum 32")));
  std::fs::write(p.root.join(".agents/hooks.json"),json!({"decisions":&rules[..32]}).to_string()).unwrap();
  prompt(&s,"echo-text full").await;let calls=calls.lock().unwrap();assert_eq!(calls.len(),1);
  let q=calls[0]["questions"].as_object().unwrap(); assert_eq!(q.len(),32);assert!(q.keys().all(|k|k.starts_with('r')));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn decision_plugin_outcomes_preserve_once() {
  let fake=crate::support::FakeAgent::locate().expect("fake agent installed");
  let p=Project::new(json!({"decisions":[{"id":"once","on":"beforePrompt","question":"Include?","action":"context","message":"COMMITTED-ONCE","when":{"once":true}}]}));
  let script=r#"import{createInterface}from'node:readline';createInterface({input:process.stdin}).on('line',l=>{const m=JSON.parse(l);if(m.id===undefined)return;const t=m.params?.text;const result=m.method==='initialize'?{protocolVersion:1}:t==='blocked'?{block:'blocked'}:t==='moved'?{redirect:'other'}:t==='rewritten'?{text:'/help'}:null;process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:m.id,result})+'\n');});"#;
  let mut h=Harness::new(&fake,json!({}));let rt=super::plugin_runtime::plugin(h.dir.path(),"router",script,&[],&["prompt"]).await;
  h.deps.plugin_runtime=Some(rt.clone()); h.deps.data_home=Some(h.dir.path().into());
  let calls=decision_fixture::scorer(h.dir.path(),4);let s=started(&h,&p.cwd()).await;
  for t in ["blocked","moved","rewritten"]{prompt(&s,t).await;}
  assert!(!view(&s).to_string().contains("COMMITTED-ONCE"));
  prompt(&s,"echo-text delivered").await;assert_eq!(calls.lock().unwrap().len(),4);
  assert!(view(&s).to_string().contains("COMMITTED-ONCE"));rt.stop_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn decision_failure_preserves_script_block() {
  let fake = crate::support::FakeAgent::locate().expect("fake agent installed");
  let p = Project::new(json!({"afterTurn":{"run":"always.cjs","rounds":1},"decisions":[{"id":"check","on":"afterTurn","action":"block","question":"Is verification missing?","message":"scorer finding"}]}));
  let mut h = Harness::new(&fake, json!({}));
  // Missing credentials make scoring fail locally, before any request can leave.
  let home = h.dir.path();
  std::fs::write(home.join("providers.json"), json!({"decisionModel":{"enabled":true,"allowHooks":true,"primary":{"baseUrl":"https://example.com","model":"fixture","protocol":"systemone"}}}).to_string()).unwrap();
  h.deps.data_home = Some(home.to_path_buf());
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "echo-text original").await;
  until(|| count(&h, "hooks: gate gave up") == 1, 20000).await;
  assert_eq!(count(&h, "afterTurn not evaluated"), 2);
  let v = view(&s);
  assert_eq!(v["turns"][2]["autoReason"], "gate");
  assert!(v["turns"][2]["text"].as_str().unwrap().contains("nope"));
}

#[tokio::test(flavor = "multi_thread")]
async fn decision_calls_stay_with_the_owner_across_senders() {
  use acpira_host::acp::session::SentFrom;
  let fake = crate::support::FakeAgent::locate().expect("fake agent installed");
  let p = Project::new(json!({"decisions":[{"id":"owner","on":"beforePrompt","action":"context","question":"Include reminder?","message":"owner-context"}]}));
  let mut h = Harness::new(&fake, json!({}));
  let home = h.dir.path().to_owned();
  h.deps.data_home = Some(home.clone());
  let owner = decision_fixture::scorer(&home, 3);
  let senders = ["sender-a", "sender-b"].map(|id| {
    let dir = acpira_shared::providers::client_settings_dir(&home, id).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    decision_fixture::scorer(&dir, 1)
  });
  let s = started(&h, &p.cwd()).await;
  for (i, id) in ["sender-a", "sender-b", "sender-a"].into_iter().enumerate() {
    s.sent_by(&SentFrom::Machine(id.into()));
    prompt(&s, &format!("request {i}")).await;
    assert_eq!(s.to_record().settings_from.as_deref(), Some(id));
  }
  let requests = owner.lock().unwrap();
  assert_eq!(requests.iter().map(|r| r["state"].as_str().unwrap()).collect::<Vec<_>>(), ["request 0", "request 1", "request 2"]);
  assert!(senders.iter().all(|calls| calls.lock().unwrap().is_empty()));
}

#[tokio::test(flavor = "multi_thread")]
async fn decision_master_and_json_overrides_control_outbound_questions() {
  let fake = crate::support::FakeAgent::locate().expect("fake agent installed");
  let p = Project::new(json!({"decisions":[{"id":"rule","on":"beforePrompt","question":"Add context?","action":"context","message":"context"}]}));
  let dir = p.root.join(".agents/skills/fixture");
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("SKILL.md"), "---\ndescription: Validate a fixture\n---\nInspect inputs").unwrap();
  let mut h = Harness::for_agent(&fake, "codex", json!({}));
  let home = h.dir.path().to_owned(); h.deps.data_home = Some(home.clone());
  let seen = decision_fixture::scorer(&home, 3);
  let path = home.join("providers.json");
  let base: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
  for (enabled, hooks, skills) in [(false, None, None), (true, Some(false), Some(false)), (true, Some(false), None), (true, None, Some(false)), (true, None, None)] {
    let mut f = base.clone(); let d = &mut f["decisionModel"]; d["enabled"] = json!(enabled);
    let o = d.as_object_mut().unwrap(); o.remove("allowHooks"); o.remove("skillRouting");
    if let Some(b) = hooks {o.insert("allowHooks".into(), json!(b));}
    if let Some(b) = skills {o.insert("skillRouting".into(), json!({"enabled":b}));}
    std::fs::write(&path, f.to_string()).unwrap();
    let s = started(&h, &p.cwd()).await;
    let before = seen.lock().unwrap().len();
    prompt(&s, "echo-text validate fixture").await;
    let requests = seen.lock().unwrap();
    let rules_on = enabled && hooks.unwrap_or(true);
    let skills_on = enabled && skills.unwrap_or(true);
    assert_eq!(requests.len() - before, usize::from(rules_on || skills_on));
    if rules_on || skills_on {
      let questions = requests[before]["questions"].as_object().unwrap();
      assert_eq!(questions.contains_key("r0"), rules_on);
      assert_eq!(questions.keys().any(|q| q.starts_with('s')), skills_on);
    }
  }
}

fn git_or_skip() -> bool {
  std::process::Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn count(h: &Harness, line: &str) -> usize {
  h.logs().iter().filter(|l| l.contains(line)).count()
}

/// Wait until the gate has decided `n` times in total (passed, gave up, or sent findings back). Generous: every
/// decision starts a node script, and the full suite runs hundreds of agents at once
async fn decisions(h: &Harness, n: usize) {
  let decided = || count(h, "hooks: gate passed") + count(h, "hooks: gate gave up") + count(h, "hooks: gate blocked");
  let t0 = std::time::Instant::now();
  while decided() < n {
    // The session log is what tells a slow gate from one that never ran
    assert!(t0.elapsed() < std::time::Duration::from_secs(60), "{} of {n} gate decisions after 60 s; log:\n{}", decided(), h.logs().join("\n"));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
  }
}

fn notices(view: &Value) -> Vec<Value> {
  agent_blocks(view).into_iter().filter(|b| b["type"] == "notice").collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_prompt_carries_the_context_files_and_later_prompts_do_not() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "context": ["RULES.md"] }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "echo-blocks").await;
  prompt(&s, "echo-blocks").await;
  let texts: Vec<Value> = view(&s)["turns"].as_array().unwrap().iter().filter(|t| t["role"] == "agent").map(|t| t["blocks"][0]["markdown"].clone()).collect();
  assert_eq!(texts, [json!("resource,text"), json!("text")]);
  // The user's bubble is the message alone: the context rides on the wire only
  expect_absent(&view(&s)["turns"][0], "attachments");
  assert!(h.logs().iter().any(|l| l.contains("hooks: context") && l.contains("RULES.md")), "{:?}", h.logs());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_never_saw_the_context_files_gets_them_after_a_fork_or_an_edit_rebuild() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "context": ["RULES.md"], "beforePrompt": "prompt.cjs" }));
  let h = Harness::new(&fake, json!({}));
  // A fork: the copied turns are already in the transcript, yet its native session has seen none of them
  let mut record = Disposing(h.session(&p.cwd())).to_record();
  record.turns = turns(json!([
    { "role": "user", "text": "earlier" },
    { "role": "agent", "blocks": [{ "type": "text", "markdown": "before" }], "stop": "end_turn" },
  ]));
  record.history_pending = true;
  record.acp_session_id = None;
  let s = reopened(&h, record).await;
  prompt(&s, "echo-blocks").await;
  assert!(h.logs().iter().any(|l| l.contains("hooks: context") && l.contains("RULES.md")), "{:?}", h.logs());
  assert_eq!(p.payloads("prompt.log").last().unwrap()["first"], true);
  prompt(&s, "echo-blocks").await;
  assert_eq!(p.payloads("prompt.log").last().unwrap()["first"], false);
  // An edit rebuilds the native session from scratch: its first prompt is that peer's first too
  let before = count(&h, "hooks: context");
  s.edit_turn(history_edit(&s, 2, "echo-blocks again")).await.unwrap();
  until(|| !s.is_running() && turn_count(&s) == 4 && !last_turn(&view(&s))["stop"].is_null(), 5000).await;
  assert_eq!(count(&h, "hooks: context"), before + 1, "{:?}", h.logs());
  assert_eq!(p.payloads("prompt.log").last().unwrap()["first"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn before_prompt_context_rides_behind_the_prompt_on_the_wire_only() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforePrompt": "prompt.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "echo-text wish:a bigger chest").await;
  prompt(&s, "echo-text plain").await;
  let vw = view(&s);
  let reply = vw["turns"][1]["blocks"][0]["markdown"].as_str().unwrap().to_owned();
  assert!(reply.starts_with("echo-text wish:a bigger chest"), "{reply}");
  assert!(reply.contains("<workspace-hook-context hook=\"beforePrompt\">\nread wish-to-blocks first\n</workspace-hook-context>"), "{reply}");
  assert_eq!(vw["turns"][0]["text"], "echo-text wish:a bigger chest");
  assert_eq!(vw["turns"][3]["blocks"][0]["markdown"], "echo-text plain");
  let payloads = p.payloads("prompt.log");
  assert_eq!(payloads.len(), 2);
  assert_eq!(payloads[0]["hook_event_name"], "UserPromptSubmit");
  assert_eq!(payloads[0]["prompt"], "echo-text wish:a bigger chest");
  assert_eq!(payloads[0]["origin"], "user");
  assert_eq!((payloads[0]["first"].clone(), payloads[1]["first"].clone()), (json!(true), json!(false)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_before_prompt_blocks_is_not_sent_and_its_text_is_kept_in_the_notice() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforePrompt": "prompt.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  // A first prompt blocked: no turn appears, the session takes the next one
  prompt(&s, "say:forbidden first").await;
  assert_eq!(turns_in(&view(&s)), 0);
  assert!(!s.is_running());
  prompt(&s, "say:fine").await;
  prompt(&s, "say:forbidden again").await;
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 2, "the blocked prompt never became a turn");
  let n = notices(&vw);
  assert_eq!(n.len(), 1, "{n:?}");
  assert_eq!(n[0]["details"], "not allowed here\n\nsay:forbidden again");
  assert_eq!(count(&h, "hooks: prompt blocked: not allowed here"), 2);
  prompt(&s, "say:after").await;
  assert_eq!(turns_in(&view(&s)), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_the_hook_denies_is_rejected_and_its_reason_goes_back_to_the_agent() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforeEdit": "before.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let guarded = p.file("guarded.txt");
  // No card: the gate answers the request with the agent's own reject before a person is asked
  prompt(&s, &format!("hook-perm-write:{guarded}")).await;
  decisions(&h, 2).await;
  assert_eq!(std::fs::read_to_string(&guarded).unwrap(), "ok\n");
  let vw = view(&s);
  let reply = vw["turns"][1]["blocks"].as_array().unwrap().iter().find(|b| b["type"] == "text").cloned();
  assert_eq!(reply.unwrap()["markdown"], "rejected", "{vw}");
  let n = notices(&vw);
  assert_eq!(n.len(), 2, "{n:?}");
  expect_match(&n[0], json!({ "severity": "warning", "details": "read RULES.md first" }));
  assert!(n[0]["title"].as_str().unwrap().contains("guarded.txt"));
  // The rejected edit becomes the gate's finding: one automatic follow-up carries it to the agent
  expect_match(&vw["turns"][2], json!({ "role": "user", "auto": true, "autoReason": "gate" }));
  let follow_up = vw["turns"][2]["text"].as_str().unwrap();
  assert!(follow_up.contains("read RULES.md first") && follow_up.contains("guarded.txt"), "{follow_up}");
  assert_eq!(turns_in(&vw), 4);
  let first = &p.payloads("before.log")[0];
  expect_match(first, json!({ "hook_event_name": "PreToolUse", "tool_name": "Edit", "phase": "permission", "tool_input": { "file_path": guarded } }));
  assert_eq!(first["files"], json!([guarded]));

  // Once a tool has looked at RULES.md the same edit reaches the person as an ordinary card
  prompt(&s, &format!("hook-read:{}", p.file("RULES.md"))).await;
  let pending = spawn_prompt(&s, &format!("hook-perm-write:{guarded}"));
  // The card only appears once beforeEdit (a node process) has answered, which takes longer than wait_block's 5 s when
  // the whole suite runs in parallel
  until(|| has_block(&s, "permission"), 20_000).await;
  let perm = find_block(&view(&s), "permission").unwrap();
  s.resolve_permission(perm["id"].as_str().unwrap(), "allow");
  pending.await.unwrap();
  decisions(&h, 4).await;
  assert_eq!(std::fs::read_to_string(&guarded).unwrap(), "bad\n");
  assert_eq!(view(&s)["turns"].as_array().unwrap().iter().filter(|t| t["autoReason"] == "gate").count(), 1);
  // The edit beforeEdit passed in its permission request is not audited a second time when the turn ends
  let audits: Vec<Value> = p.payloads("before.log").into_iter().filter(|x| x["phase"] == "audit").collect();
  assert!(audits.is_empty(), "{audits:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_edit_hook_warns_inline_before_the_edit_and_at_the_end_during_audit() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforeEdit": "broken.cjs" }));
  std::fs::write(p.root.join(".agents/broken.cjs"), "require('fs').readFileSync(0); process.exit(1);").unwrap();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let guarded = p.file("guarded.txt");
  let pending = spawn_prompt(&s, &format!("hook-perm-write:{guarded}"));
  until(|| has_block(&s, "permission"), 20_000).await;
  let vw = view(&s);
  let n = notices(&vw);
  assert_eq!(n.len(), 1, "{n:?}");
  expect_match(&n[0], json!({ "category": "unknown", "severity": "warning", "actions": [] }));

  let perm = find_block(&vw, "permission").unwrap();
  s.resolve_permission(perm["id"].as_str().unwrap(), "allow");
  pending.await.unwrap();
  decisions(&h, 1).await;
  assert_eq!(std::fs::read_to_string(&guarded).unwrap(), "bad\n");
  let vw = view(&s);
  let blocks = agent_blocks(&vw);
  let categories: Vec<_> = blocks.iter().filter(|b| b["type"] == "notice").map(|b| b["category"].as_str().unwrap()).collect();
  assert_eq!(categories, ["unknown", "request"], "{blocks:?}");
  assert_eq!(blocks.last().unwrap()["category"], "request", "{blocks:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_made_without_asking_is_checked_when_the_turn_ends() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforeEdit": "before.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let guarded = p.file("guarded.txt");
  prompt(&s, &format!("hook-write:{guarded}")).await;
  decisions(&h, 2).await;
  let audits: Vec<Value> = p.payloads("before.log").into_iter().filter(|x| x["phase"] == "audit").collect();
  assert!(!audits.is_empty());
  let files: Vec<String> = audits[0]["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().replace('\\', "/")).collect();
  assert_eq!(files.len(), 1, "the snapshot and the edit row name one file once: {files:?}");
  assert!(files[0].ends_with("guarded.txt"));
  let vw = view(&s);
  expect_match(&vw["turns"][2], json!({ "role": "user", "auto": true, "autoReason": "gate" }));
  assert!(vw["turns"][2]["text"].as_str().unwrap().contains("read RULES.md first"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gate_sends_its_findings_back_until_the_agent_fixes_them() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": "after.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let file = p.file("a.txt");
  prompt(&s, &format!("hook-write:{file}")).await;
  decisions(&h, 2).await;
  assert_eq!(std::fs::read_to_string(&file).unwrap(), "fixed\n");
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 4, "{vw}");
  expect_match(&vw["turns"][2], json!({ "role": "user", "auto": true, "autoReason": "gate" }));
  assert_eq!(vw["turns"][3]["blocks"].as_array().unwrap().iter().find(|b| b["type"] == "text").unwrap()["markdown"], "fixed");
  let n = notices(&vw);
  assert_eq!(n.len(), 1);
  assert!(n[0]["details"].as_str().unwrap().contains("a.txt is bad"));
  let stops = p.payloads("after.log");
  assert_eq!(stops.len(), 2);
  expect_match(&stops[0], json!({ "hook_event_name": "Stop", "stop_hook_active": false, "round": 0 }));
  expect_match(&stops[1], json!({ "stop_hook_active": true, "round": 1 }));
  for stop in &stops {
    let turn: Vec<String> = stop["turn_files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().replace('\\', "/")).collect();
    assert_eq!(turn.len(), 1, "{turn:?}");
    assert!(turn[0].ends_with("/a.txt"));
  }
  assert_eq!(stops[1]["changed_files"].as_array().unwrap().len(), 1);
  // A new user prompt starts the rounds over
  prompt(&s, &format!("hook-write:{file}")).await;
  decisions(&h, 4).await;
  expect_match(&p.payloads("after.log")[2], json!({ "stop_hook_active": false, "round": 0 }));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gate_gives_up_after_its_rounds_and_says_so() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": { "run": "always.cjs", "rounds": 1 } }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "hello").await;
  until(|| count(&h, "hooks: gate gave up") == 1, 20_000).await;
  let vw = view(&s);
  assert_eq!(turns_in(&vw), 4, "{vw}");
  let n = notices(&vw);
  expect_match(&n[0], json!({ "severity": "warning", "details": "nope" }));
  expect_match(&n[1], json!({ "severity": "error", "details": "nope" }));
  assert!(!s.is_running());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_goal_the_engine_continues_stops_and_is_paused_when_the_gate_gives_up() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": { "run": "always.cjs", "rounds": 1 } }));
  let log = p.root.join(".agents/goal.log");
  let env = json!({ "FAKE_GOAL": "acpira", "FAKE_GOAL_ROUNDS": "10", "FAKE_GOAL_LOG": log });
  let h = Harness::new(&fake, json!({ "env": env }));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "/goal port it").await;
  until(|| count(&h, "hooks: gate gave up") == 1, 20_000).await;
  until(|| !s.is_running() && view(&s)["goal"]["status"] == "paused", 5000).await;
  tokio::time::sleep(std::time::Duration::from_millis(300)).await;
  // The goal turn and the gate's one follow-up, then nothing: no continuation went past the gate's round limit
  assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), "pause\n");
  assert_eq!((turns_in(&view(&s)), count(&h, "hooks: gate gave up")), (4, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_of_the_goals_next_turns_gets_the_gates_rounds_afresh() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  // One round: every goal turn is blocked once and passes on its follow-up
  let p = Project::new(json!({ "afterTurn": { "run": "every-other.cjs", "rounds": 1 } }));
  let log = p.root.join(".agents/goal.log");
  let env = json!({ "FAKE_GOAL": "acpira", "FAKE_GOAL_ROUNDS": "2", "FAKE_GOAL_LOG": log });
  let h = Harness::new(&fake, json!({ "env": env }));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "/goal port it").await;
  until(|| !s.is_running() && view(&s)["goal"].is_null() && count(&h, "hooks: gate passed") == 3, 20_000).await;
  // The set turn and both continuations each used their one round and passed: none ran out of rounds
  assert_eq!(std::fs::read_to_string(&log).unwrap_or_default(), "continue\ncontinue\n");
  assert_eq!((count(&h, "hooks: gate gave up"), turns_in(&view(&s))), (0, 12));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_sent_while_the_gate_decides_waits_behind_its_follow_up() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": "after.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let file = p.file("a.txt");
  prompt(&s, &format!("hook-write:{file}")).await;
  // The first turn has ended and the gate is still running its script: this one queues
  prompt(&s, "say:queued").await;
  decisions(&h, 3).await;
  until(|| !s.is_running() && turns_in(&view(&s)) == 6, 20_000).await;
  let vw = view(&s);
  let users: Vec<Value> = vw["turns"].as_array().unwrap().iter().filter(|t| t["role"] == "user").map(|t| t["autoReason"].clone()).collect();
  assert_eq!(users, [Value::Null, json!("gate"), Value::Null], "{vw}");
  assert_eq!(vw["turns"][5]["blocks"][0]["markdown"], "queued");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_hooks_file_leaves_the_session_working_and_is_logged() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({}));
  std::fs::write(p.root.join(".agents/hooks.json"), r#"{ "afterturn": "x" }"#).unwrap();
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "say:fine").await;
  prompt(&s, "say:still").await;
  assert_eq!(turns_in(&view(&s)), 4);
  assert_eq!(count(&h, "afterturn"), 2, "logged each turn: {:?}", h.logs());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_ends_without_finishing_is_gated_with_the_next_one() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": "after.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let file = p.file("a.txt");
  // max_tokens: no gate after this turn, but its edit stays in the open span
  prompt(&s, &format!("hook-write-stop:{file}")).await;
  assert!(p.payloads("after.log").is_empty());
  prompt(&s, "say:next").await;
  decisions(&h, 2).await;
  assert_eq!(std::fs::read_to_string(&file).unwrap(), "fixed\n");
  let stops = p.payloads("after.log");
  let turn: Vec<String> = stops[0]["turn_files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().replace('\\', "/")).collect();
  assert_eq!(turn.len(), 1, "{turn:?}");
  assert!(turn[0].ends_with("/a.txt"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_turn_keeps_its_lease_while_the_gate_decides() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": { "run": "always.cjs", "rounds": 1 } }));
  let mut h = Harness::new(&fake, json!({}));
  let claims = Arc::new(AtomicUsize::new(0));
  let n = claims.clone();
  h.deps.policy = Arc::new(TestPolicy {
    claim: Some(Arc::new(move |_| {
      n.fetch_add(1, Ordering::SeqCst);
      Ok(7)
    })),
    ..TestPolicy::default()
  });
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "hello").await;
  // The turn has ended and the gate runs its script: the lease is not given back yet
  assert_eq!(s.take_ended_lease(), None);
  until(|| count(&h, "hooks: gate gave up") == 1, 20_000).await;
  // The follow-up ran on the same pin, and the pin is free once the gate let go
  assert_eq!(claims.load(Ordering::SeqCst), 1);
  assert_eq!(s.take_ended_lease(), Some(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gate_follow_up_that_cannot_take_the_lease_lets_the_queue_go() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": { "run": "always.cjs", "rounds": 1 } }));
  let mut h = Harness::new(&fake, json!({}));
  let claims = Arc::new(AtomicUsize::new(0));
  let n = claims.clone();
  h.deps.policy = Arc::new(TestPolicy {
    claim: Some(Arc::new(move |_| if n.fetch_add(1, Ordering::SeqCst) == 0 { Ok(7) } else { Err("held elsewhere".into()) })),
    ..TestPolicy::default()
  });
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "hello").await;
  // The session closes its lease meanwhile: the follow-up has to claim again, and is refused
  assert_eq!(s.drop_lease(), Some(7));
  until(|| count(&h, "turn refused") == 1, 20_000).await;
  // The gate's reservation went with it: the next prompt is refused too rather than parked behind a gate that never ends
  prompt(&s, "say:x").await;
  assert_eq!(count(&h, "turn refused"), 2);
  assert!(view(&s)["queued"].is_null(), "{}", view(&s));
  assert_eq!(turns_in(&view(&s)), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_autonomous_cycle_s_edits_go_through_the_gate() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": "after.cjs" }));
  let file = p.file("a.txt");
  // The cycle starts well after the prompt's own gate began, so normally only the cycle's end can catch the write (a gate
  // still deciding by then runs again over the cycle instead)
  let env = json!({ "FAKE_AUTONOMOUS_WRITE": file, "FAKE_AUTONOMOUS_DELAY": "3000" });
  let h = Harness::for_agent(&fake, "claude", json!({ "env": env }));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "autonomous").await;
  // Its result hands the cycle to the gate, whose follow-up fixes the file
  until(|| std::fs::read_to_string(&file).is_ok_and(|t| t == "fixed\n"), 30_000).await;
  until(|| !s.is_running(), 20_000).await;
  let vw = view(&s);
  let gates = vw["turns"].as_array().unwrap().iter().filter(|t| t["autoReason"] == "gate").count();
  assert_eq!(gates, 1, "{vw}");
}

fn paths(v: &Value) -> Vec<String> {
  v.as_array().unwrap().iter().map(|f| f.as_str().unwrap().replace('\\', "/")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_turn_leaves_what_others_changed_meanwhile_out_of_the_gate() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforeEdit": "before.cjs", "afterTurn": "after.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let rules = p.file("RULES.md");
  // Someone sharing the work tree writes a bad file while the agent only reads
  prompt(&s, &format!("hook-turn:read={rules}|outside={}", p.file("theirs.txt"))).await;
  decisions(&h, 1).await;
  let audits: Vec<Value> = p.payloads("before.log").into_iter().filter(|x| x["phase"] == "audit").collect();
  assert!(audits.is_empty(), "{audits:?}");
  let stops = p.payloads("after.log");
  assert_eq!(stops.len(), 1);
  expect_match(&stops[0], json!({ "turn_files": [], "changed_files": [], "file_sources": {} }));
  expect_match(&stops[0]["turn_tools"], json!([{ "kind": "read", "status": "completed", "locations": [rules] }]));
  assert_eq!(turns_in(&view(&s)), 2, "no follow-up about a file the agent never touched");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_only_turn_is_gated_over_the_files_its_edits_name() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforeEdit": "before.cjs", "afterTurn": "after.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let (mine, theirs) = (p.file("mine.txt"), p.file("theirs.txt"));
  prompt(&s, &format!("hook-turn:edit={mine}|outside={theirs}")).await;
  // after.cjs blocks on the agent's own bad file, and the follow-up fixes it
  decisions(&h, 2).await;
  let audits: Vec<Value> = p.payloads("before.log").into_iter().filter(|x| x["phase"] == "audit").collect();
  assert_eq!(paths(&audits[0]["files"]), [mine.replace('\\', "/")]);
  assert_eq!(audits[0]["file_sources"], json!({ mine.clone(): "tool" }));
  let stops = p.payloads("after.log");
  assert_eq!(stops.len(), 2);
  for stop in &stops {
    assert_eq!(paths(&stop["turn_files"]), [mine.replace('\\', "/")], "{stop}");
    assert_eq!(paths(&stop["changed_files"]), [mine.replace('\\', "/")], "{stop}");
    assert_eq!(stop["file_sources"], json!({ mine.clone(): "tool" }));
  }
  let follow_up = view(&s)["turns"][2]["text"].as_str().unwrap().to_owned();
  assert!(follow_up.contains("mine.txt") && !follow_up.contains("theirs.txt"), "{follow_up}");
  assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "bad\n", "nobody was asked to fix someone else's file");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_a_shell_command_changed_is_still_audited_and_marked_snapshot() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforeEdit": "before.cjs", "afterTurn": "after.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let s = started(&h, &p.cwd()).await;
  let file = p.file("built.txt");
  prompt(&s, &format!("hook-turn:shell={file}")).await;
  decisions(&h, 2).await;
  assert_eq!(std::fs::read_to_string(&file).unwrap(), "fixed\n");
  let audits: Vec<Value> = p.payloads("before.log").into_iter().filter(|x| x["phase"] == "audit").collect();
  let audited = paths(&audits[0]["files"]);
  assert!(audited.len() == 1 && audited[0].ends_with("/built.txt"), "{audited:?}");
  assert_eq!(audits[0]["file_sources"].as_object().unwrap().values().collect::<Vec<_>>(), [&json!("snapshot")]);
  let stops = p.payloads("after.log");
  let turn = paths(&stops[0]["turn_files"]);
  assert!(turn.len() == 1 && turn[0].ends_with("/built.txt"), "{turn:?}");
  expect_match(&stops[0]["turn_tools"], json!([{ "kind": "execute", "locations": [] }]));
  assert_eq!(stops[0]["file_sources"].as_object().unwrap().values().collect::<Vec<_>>(), [&json!("snapshot")]);
  // The follow-up fixed it through an edit row: from then on the session counts it as the agent's own
  assert_eq!(stops[1]["file_sources"].as_object().unwrap().values().collect::<Vec<_>>(), [&json!("tool")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gate_waits_for_summoned_children_and_covers_what_they_wrote_meanwhile() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "afterTurn": "after.cjs" }));
  let h = Harness::new(&fake, json!({}));
  let roster = std::sync::Arc::new(acpira_host::relay::roster::Roster::new(h.dir.path()));
  roster.save(&json!([{ "name": "Fake Worker", "agent": "fake", "mode": "work", "when": "edits" }])).await.unwrap();
  let s = started(&h, &p.cwd()).await;
  let target = p.file("child.txt");
  // The child is summoned and keeps working after the call answered; it writes once the root turn is over
  let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
  let args = acpira_host::relay::wire::AskArgs { agent: "fake-worker".into(), prompt: format!("relay: slow write={target}"), ..Default::default() };
  tokio::spawn(s.clone().relay_ask(roster.clone(), None, 0, args, tx));
  while rx.recv().await.is_some() {}
  // The root turn that holds the call ends while the child still runs: no gate yet
  prompt(&s, "relay-call:relay: slow write").await;
  assert_eq!(count(&h, "hooks: gate deferred"), 1, "{:?}", h.logs());
  assert!(p.payloads("after.log").is_empty());
  // The child finishes with the session idle: the gate runs then, over the file it wrote
  decisions(&h, 1).await;
  // The first gate is the deferred one (its follow-ups and the delivery of the reply may gate again later)
  let after = p.payloads("after.log");
  assert!(after[0]["turn_files"].as_array().unwrap().iter().any(|f| f.as_str().unwrap().replace('\\', "/").ends_with("child.txt")), "{after:?}");
}

/// A plugin's hooks as `plugins::host` hands them over: parsed in its folder, run there with its folders in the env.
/// `p.cjs` adds context naming where it ran; `no.cjs` blocks every turn
fn plugin_hooks(dir: &Path) -> acpira_host::hooks::HooksConfig {
  std::fs::write(
    dir.join("p.cjs"),
    r#"
const fs = require('fs'), path = require('path');
const input = JSON.parse(fs.readFileSync(0, 'utf8'));
if (input.prompt.includes('wish:')) process.stdout.write(`plugin ran in ${path.basename(process.cwd())} for ${path.basename(process.env.ACPIRA_PROJECT_DIR)} with ${path.basename(process.env.ACPIRA_PLUGIN_DIR)}`);
"#,
  )
  .unwrap();
  std::fs::write(dir.join("no.cjs"), "require('fs').readFileSync(0); process.stderr.write('plugin says no'); process.exit(2);").unwrap();
  let mut cfg = acpira_host::hooks::parse(dir, r#"{ "beforePrompt": "node p.cjs", "afterTurn": "node no.cjs" }"#).unwrap();
  cfg.plugin = Some(acpira_host::hooks::PluginSource { id: "demo".into(), dir: dir.to_path_buf(), env: vec![("ACPIRA_PLUGIN_DIR".into(), dir.to_string_lossy().into_owned())] });
  cfg
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_s_hooks_run_after_the_project_s_in_its_own_folder() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({ "beforePrompt": "prompt.cjs" }));
  let plugin = tempfile::tempdir().unwrap();
  let plugin_dir = acpira_host::platform::paths::canonical_for_cli(plugin.path()).unwrap();
  let cfg = plugin_hooks(&plugin_dir);
  let mut h = Harness::new(&fake, json!({}));
  h.deps.plugin_hooks = Some(Arc::new(move || vec![cfg.clone()]));
  let s = started(&h, &p.cwd()).await;
  prompt(&s, "echo-text wish:a bigger chest").await;
  // Both contexts ride along, the project's first; the plugin's ran in its folder for the project
  let reply = view(&s)["turns"][1]["blocks"][0]["markdown"].as_str().unwrap().to_owned();
  let (project_at, plugin_at) = (reply.find("read wish-to-blocks first"), reply.find("<workspace-hook-context hook=\"beforePrompt\" plugin=\"demo\">"));
  assert!(project_at.is_some() && plugin_at.is_some() && project_at < plugin_at, "{reply}");
  let name = |d: &Path| d.file_name().unwrap().to_string_lossy().into_owned();
  assert!(reply.contains(&format!("plugin ran in {} for {} with {}", name(&plugin_dir), name(&p.root), name(&plugin_dir))), "{reply}");
  // The project gates nothing after a turn, the plugin does: its block goes back to the agent and the gate gives up
  until(|| count(&h, "hooks: gate gave up") == 1, 30_000).await;
  let n = notices(&view(&s));
  assert!(n.iter().all(|x| x["details"] == "plugin says no"), "{n:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_s_hooks_run_where_the_project_declares_none() {
  let fake = fake_or_skip!();
  let folder = tempfile::tempdir().unwrap();
  let plugin = tempfile::tempdir().unwrap();
  let cfg = plugin_hooks(plugin.path());
  let mut h = Harness::new(&fake, json!({}));
  h.deps.plugin_hooks = Some(Arc::new(move || vec![cfg.clone()]));
  let s = started(&h, &folder.path().to_string_lossy()).await;
  prompt(&s, "echo-text wish:x").await;
  let reply = view(&s)["turns"][1]["blocks"][0]["markdown"].as_str().unwrap().to_owned();
  assert!(reply.contains("plugin ran in"), "{reply}");
}

#[tokio::test(flavor = "multi_thread")]
async fn before_edit_decision_rules_deny_permission_without_a_script_hook() {
  let fake = fake_or_skip!();
  if !git_or_skip() {
    return;
  }
  let p = Project::new(json!({
    "decisions": [{
      "id": "guard-secrets",
      "on": "beforeEdit",
      "question": "Does this edit touch a guarded file without review?",
      "action": "block",
      "message": "decision guard: review guarded.txt first",
      "when": { "paths": ["guarded.txt"] }
    }]
  }));
  let mut h = Harness::new(&fake, json!({}));
  h.deps.data_home = Some(h.dir.path().to_path_buf());
  let calls = decision_fixture::scorer(h.dir.path(), 8);
  let s = started(&h, &p.cwd()).await;
  let guarded = p.file("guarded.txt");
  prompt(&s, &format!("hook-perm-write:{guarded}")).await;
  decisions(&h, 1).await;
  let vw = view(&s);
  let n = notices(&vw);
  assert!(n.iter().any(|x| x["details"].as_str().is_some_and(|d| d.contains("decision guard: review guarded.txt first"))), "{n:?}");
  let recorded = calls.lock().unwrap();
  assert!(!recorded.is_empty(), "beforeEdit decision scorer should have been called");
  let state: Value = serde_json::from_str(recorded[0]["state"].as_str().unwrap()).unwrap();
  assert_eq!(state["phase"], "permission");
  assert_eq!(state["files"], json!(["guarded.txt"]));
}
