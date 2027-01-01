//! test/msgBatch.test.ts, the batching half of test/subagents.test.ts and the SettingsCenter half of test/settings.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use acpira_host::acp::agents::registry::AgentRegistry;
use acpira_host::bridge_core::{MsgBatch, Pushed};
use acpira_host::settings::{SettingsCenter, SettingsDeps};
use acpira_shared::protocol::{HostMsg, RawJson};

use crate::support::v;

fn session(running: bool, rev: i64, text: &str) -> HostMsg {
  let view = json!({ "id": "s", "agent": "kimi", "title": "t", "cwd": "/w", "status": "ready", "running": running, "rev": rev,
    "createdAt": "a", "updatedAt": "b", "commands": [], "controls": { "modes": [], "options": [] },
    "turns": [{ "role": "user", "id": "u1", "text": "hi" }, { "role": "agent", "blocks": [{ "type": "text", "markdown": text }] }] });
  HostMsg::Session { session: RawJson::new(&view).into(), evicted: Vec::new(), running, parts: None }
}

fn subagent(session: &str, id: &str, rev: i64) -> HostMsg {
  HostMsg::Subagent { session_id: session.into(), subagent_id: id.into(), rev, running: true, pending_blobs: false, turns: RawJson::new(&json!([])).into(), parts: None }
}

fn posted(p: Pushed) -> Vec<Value> {
  match p {
    Pushed::Flush(ms) => ms.iter().map(v).collect(),
    _ => vec![],
  }
}

#[test]
fn only_the_latest_session_view_survives_inside_the_window() {
  let mut b = MsgBatch::default();
  assert!(matches!(b.push(session(true, 1, "a")), Pushed::Arm));
  assert!(matches!(b.push(session(true, 2, "ab")), Pushed::Wait));
  let out: Vec<Value> = b.flush().iter().map(v).collect();
  assert_eq!(out.len(), 1);
  assert_eq!(out[0]["session"]["rev"], 2);
  assert_eq!(out[0]["session"]["running"], true);
}

#[test]
fn an_idle_session_flushes_at_once_and_replaces_the_coalesced_running_view() {
  let mut b = MsgBatch::default();
  b.push(session(true, 3, "hi"));
  let out = posted(b.push(session(false, 4, "hi")));
  assert_eq!(out.len(), 1);
  assert_eq!((out[0]["session"]["rev"].clone(), out[0]["session"]["running"].clone()), (json!(4), json!(false)));
  // The window timer that was armed finds nothing left
  assert!(b.flush().is_empty());
}

#[test]
fn idle_views_after_the_edge_coalesce_like_running_ones() {
  let mut b = MsgBatch::default();
  b.push(session(true, 1, "hi"));
  assert_eq!(posted(b.push(session(false, 2, "hi"))).len(), 1);
  // A summoned child streams into the idle session: its views wait for the window
  assert!(matches!(b.push(session(false, 3, "hi")), Pushed::Arm));
  assert!(matches!(b.push(session(false, 4, "hi")), Pushed::Wait));
  let out: Vec<Value> = b.flush().iter().map(v).collect();
  assert_eq!(out.len(), 1);
  assert_eq!(out[0]["session"]["rev"], 4);
}

#[test]
fn a_pending_sessions_list_goes_out_with_the_idle_edge() {
  let mut b = MsgBatch::default();
  b.push(HostMsg::Sessions { sessions: vec![] });
  let out = posted(b.push(session(false, 2, "hi")));
  assert_eq!(out.iter().map(|m| m["type"].clone()).collect::<Vec<_>>(), [json!("sessions"), json!("session")]);
}

#[test]
fn subagent_messages_coalesce_per_session_and_subagent_not_per_type() {
  let mut b = MsgBatch::default();
  b.push(subagent("s", "a", 1));
  b.push(subagent("s", "b", 1));
  b.push(subagent("s", "a", 2));
  b.push(subagent("other", "a", 1));
  let mut keys: Vec<String> = b.flush().iter().map(v).map(|m| format!("{}:{}:{}", m["sessionId"].as_str().unwrap(), m["subagentId"].as_str().unwrap(), m["rev"])).collect();
  keys.sort();
  assert_eq!(keys, ["other:a:1", "s:a:2", "s:b:1"]);
}

type Store = Arc<Mutex<HashMap<String, Value>>>;

fn center(store: Store) -> SettingsCenter {
  SettingsCenter::new(deps(store))
}

fn deps(store: Store) -> SettingsDeps {
  let (r, w) = (store.clone(), store);
  SettingsDeps {
    agent_config_path: std::env::temp_dir().join("acpira-bridge-agents.json"),
    agent_command_override: Arc::new(|_| None),
    set_agent_command: Arc::new(|_, _| Box::pin(async { Ok(()) })),
    read: Arc::new(move |_, k| r.lock().unwrap().get(k).cloned()),
    write: Arc::new(move |k, x| {
      w.lock().unwrap().insert(k, x);
      Box::pin(async { Ok(()) })
    }),
    host_language: Arc::new(|_| "en".into()),
    registry: Arc::new(|| Arc::new(AgentRegistry::new(&json!({})))),
    runtime_info: Arc::new(|_| None),
    health: Arc::new(|_| None),
    home: Arc::new(|| "/home".into()),
    // Nothing here runs a shared action, so the ledger is never written
    shared: acpira_host::shared_config::SharedConfig::new(std::env::temp_dir().join("acpira-bridge-shared"), Arc::new(|_: &str| {})),
    voice_pack: Arc::new(|| false),
    roster: Arc::new(acpira_host::relay::roster::Roster::new(&std::env::temp_dir().join("acpira-bridge-roster"))),
    // Nothing here edits a model source either
    providers: Arc::new(acpira_host::providers::ProviderStore::new(
      &std::env::temp_dir().join("acpira-bridge-providers"),
      Arc::new(acpira_host::accounts::account_store::FileVault::new(std::env::temp_dir().join("acpira-bridge-providers/secrets.json"), Arc::new(|_: &str| {}))),
    )),
    set_secrets_store: Arc::new(|_| Box::pin(async { Ok(()) })),
  }
}

#[cfg(unix)]
#[tokio::test]
async fn inventory_reports_the_resolved_cli_version_without_an_acp_session() {
  use std::os::unix::fs::PermissionsExt;

  let dir = tempfile::tempdir().unwrap();
  let droid = dir.path().join("droid");
  let custom = dir.path().join("custom");
  for (path, script) in [
    (&droid, "#!/bin/sh\n[ \"$#\" -eq 1 ] && [ \"$1\" = --version ] || exit 1\nprintf 'droid 1.14.0\\n' >&2\n"),
    (&custom, "#!/bin/sh\ntouch \"$0.ran\"\necho 9.9.9\n"),
  ] {
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
  }
  let registry = Arc::new(AgentRegistry::new(&json!({ "droid": { "command": droid }, "grok": { "command": custom } })));
  let center = SettingsCenter::new(SettingsDeps { registry: Arc::new(move || registry.clone()), ..deps(Default::default()) });
  let cwd = dir.path().to_str().unwrap();
  let inventory = center.inventory("droid", cwd).await;
  assert_eq!(inventory.binary.as_deref(), droid.to_str());
  assert_eq!(v(inventory)["cliVersion"], "1.14.0");
  let inventory = center.inventory("grok", cwd).await;
  assert_eq!(inventory.binary.as_deref(), custom.to_str());
  assert!(inventory.cli_version.is_none());
  assert!(!dir.path().join("custom.ran").exists());

  let link = dir.path().join("acpira-link");
  std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &link).unwrap();
  let registry = Arc::new(AgentRegistry::new(&json!({})).with_self_agent(link.to_str().unwrap(), dir.path()));
  let center = SettingsCenter::new(SettingsDeps { registry: Arc::new(move || registry.clone()), ..deps(Default::default()) });
  let inventory = center.inventory("acpira", cwd).await;
  assert_eq!(inventory.binary.as_deref(), link.to_str());
  assert_eq!(inventory.cli_version.as_deref(), Some(acpira_shared::version::VERSION));
}

// Two windows on one engine: each page hears its own window's shell keys, and a background window's change reaches only
// its own pages
#[test]
fn each_window_s_pages_get_their_own_shell_settings() {
  let scope = |wire: Option<u64>| json!(if wire == Some(2) { "all" } else { "workspace" });
  let c = SettingsCenter::new(SettingsDeps { read: Arc::new(move |wire, k| (k == "sessionScope").then(|| scope(wire))), ..deps(Default::default()) });
  let heard = Arc::new(Mutex::new(Vec::<(u64, Value)>::new()));
  for wire in [1, 2] {
    let h = heard.clone();
    c.subscribe(Some(wire), Arc::new(move |view, _| h.lock().unwrap().push((wire, v(view)["sessionScope"].clone()))));
  }
  c.emit();
  assert_eq!(*heard.lock().unwrap(), [(1, json!("workspace")), (2, json!("all"))]);
  heard.lock().unwrap().clear();
  c.emit_wire(2);
  assert_eq!(*heard.lock().unwrap(), [(2, json!("all"))]);
  assert_eq!(v(c.view_for(Some(1)))["sessionScope"], "workspace");
}

#[tokio::test]
async fn session_list_placement_round_trips_and_unknown_positions_are_rejected() {
  let store: Store = Default::default();
  let c = center(store.clone());
  let positions = Arc::new(Mutex::new(Vec::<Value>::new()));
  let p = positions.clone();
  c.subscribe(None, Arc::new(move |view, _| p.lock().unwrap().push(v(view)["sessionListPosition"].clone())));
  for value in ["left", "right", "hidden", "outside"] {
    c.set("sessionListPosition", &json!(value)).await.ok();
  }
  assert_eq!(*positions.lock().unwrap(), [json!("left"), json!("right"), json!("hidden"), json!("hidden")]);
  c.set("sessionListPosition", &json!("right")).await.unwrap();
  assert_eq!(v(center(store).view())["sessionListPosition"], "right");
}

#[test]
fn the_view_carries_appearance_defaults_when_nothing_is_configured() {
  let view = v(center(Default::default()).view());
  assert_eq!(view["theme"], "auto");
  assert_eq!(view["diffMarkers"], "color");
  assert_eq!(view["fontSmoothing"], false);
  assert!(view["uiFontSize"].is_number() && view["codeFontSize"].is_number());
}

#[tokio::test]
async fn set_appearance_writes_only_values_the_axis_declares() {
  let store: Store = Default::default();
  let c = center(store.clone());
  c.set_appearance("motion", "none").await.ok();
  c.set_appearance("motion", "hyper").await.ok();
  c.set_appearance("nonsense", "none").await.ok();
  let written: Vec<(String, Value)> = store.lock().unwrap().iter().map(|(k, x)| (k.clone(), x.clone())).collect();
  assert_eq!(written, [("appearance.motion".to_owned(), json!("none"))]);
}

#[tokio::test]
async fn failed_secrets_store_migration_keeps_previous_setting_and_reemits() {
  use std::sync::atomic::{AtomicBool, Ordering};

  let store: Store = Default::default();
  let seen = Arc::new(Mutex::new(Vec::<String>::new()));
  let s = seen.clone();
  let fail = Arc::new(AtomicBool::new(true));
  let f = fail.clone();
  let c = SettingsCenter::new(SettingsDeps {
    set_secrets_store: Arc::new(move |mode| {
      let should_fail = f.load(Ordering::SeqCst);
      Box::pin(async move {
        if mode == "keyring" && should_fail {
          anyhow::bail!("OS keyring unavailable");
        }
        Ok(())
      })
    }),
    ..deps(store.clone())
  });
  c.subscribe(None, Arc::new(move |view, _| s.lock().unwrap().push(view.secrets_store.clone())));

  assert!(c.set("secretsStore", &json!("keyring")).await.is_err());
  assert_eq!(c.view().secrets_store, "file");
  assert!(store.lock().unwrap().get("secretsStore").is_none());
  assert_eq!(*seen.lock().unwrap(), vec!["file".to_owned()]);

  fail.store(false, Ordering::SeqCst);
  c.set("secretsStore", &json!("keyring")).await.unwrap();
  assert_eq!(c.view().secrets_store, "keyring");
  assert_eq!(store.lock().unwrap().get("secretsStore"), Some(&json!("keyring")));
}

#[tokio::test]
async fn failed_settings_write_rolls_back_secrets_store_migration() {
  let store: Store = Default::default();
  let migrated = Arc::new(Mutex::new(Vec::<String>::new()));
  let m = migrated.clone();
  let c = SettingsCenter::new(SettingsDeps {
    set_secrets_store: Arc::new(move |mode| {
      m.lock().unwrap().push(mode);
      Box::pin(async { Ok(()) })
    }),
    write: Arc::new(|_, _| Box::pin(async { anyhow::bail!("settings.json lock timeout") })),
    ..deps(store.clone())
  });

  assert!(c.set("secretsStore", &json!("keyring")).await.is_err());
  assert_eq!(*migrated.lock().unwrap(), vec!["keyring".to_owned(), "file".to_owned()]);
  assert_eq!(c.view().secrets_store, "file");
}
