//! Claude (Claude.ai subscription) accounts. Claude Code 2.1.x keeps its OAuth login in the secure store named by
//! `CLAUDE_SECURESTORAGE_CONFIG_DIR`, independently of `CLAUDE_CONFIG_DIR` (read off the 2.1.224 binary): on macOS the
//! keychain item `Claude Code-credentials-<sha256(dir)[..8]>` (the unsuffixed item when the variable is unset or empty),
//! elsewhere `<dir>/.credentials.json`. A saved account is a private directory under ~/.acpira/accounts/claude/ used as
//! that secure-store namespace, so the config dir — projects, sessions, settings, trust — stays the user's one store and
//! a switched session resumes its own history. The login runs `claude auth login --claudeai` with both variables pointing
//! at the account directory, which also keeps the new identity (`.claude.json` oauthAccount) out of the user's config.
//! Claude refreshes its tokens in place; Acpira only reads them. Quota: `GET api.anthropic.com/api/oauth/usage` with the
//! `oauth-2025-04-20` beta (shape checked against a live Pro reply on 2026-09-27; the endpoint rate-limits hard and
//! often answers 429 `rate_limit_error` in between). Plan: the credentials' `subscriptionType` is written at login and
//! kept through token refreshes (Claude Code 2.1.292 only re-fetches the profile while a field is missing), so a Pro → Max
//! upgrade never reaches it; every quota read also asks `GET api/oauth/profile`, the call Claude Code makes for it
//! (`organization.organization_type` `claude_max` + `rate_limit_tier` `default_claude_max_20x` for a token issued on Pro
//! before the upgrade, checked live on 2026-10-07)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;

use acpira_shared::num::Num;
use acpira_shared::transcript::{AccountQuota, QuotaWindow};

use super::account_store::{AccountCredential, AccountDraft};
use super::cli_home::{LOCAL_LOGIN, account_home, create_private_dir, home_meta, json_file, plan_label, poll_until, remove_home, sha8};
use super::devin::BinaryFn;
use super::keychain;
use super::provider::{AccountProvider, LoginFlow, QuotaRead};
use crate::acp::transport::rpc::BoxFuture;
use crate::i18n::tp;
use crate::store::data_dir::home_dir;
use crate::util::{iso_of_ms, ms_of_iso, now_iso, now_ms, random_uuid};

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const PROFILE_URL: &str = "https://api.anthropic.com/api/oauth/profile";
const SECURE_STORE_ENV: &str = "CLAUDE_SECURESTORAGE_CONFIG_DIR";

pub struct ClaudeAccountProvider {
  homes: PathBuf,
  binary: BinaryFn,
}

/// The user's config dir: CLAUDE_CONFIG_DIR when set, otherwise ~/.claude
fn config_dir() -> PathBuf {
  match std::env::var("CLAUDE_CONFIG_DIR") {
    Ok(v) if !v.is_empty() => PathBuf::from(v),
    _ => home_dir().join(".claude"),
  }
}

/// Where the global config (with oauthAccount) of a config dir lives: ~/.claude.json for the default, inside otherwise
fn global_config(dir: Option<&Path>) -> PathBuf {
  match dir {
    Some(d) => d.join(".claude.json"),
    None if std::env::var("CLAUDE_CONFIG_DIR").is_ok_and(|v| !v.is_empty()) => config_dir().join(".claude.json"),
    None => home_dir().join(".claude.json"),
  }
}

/// The keychain item of a secure-store namespace; `None` is the default namespace
pub fn keychain_service(dir: Option<&str>) -> String {
  match dir {
    Some(d) => format!("Claude Code-credentials-{}", sha8(d)),
    None => "Claude Code-credentials".into(),
  }
}

#[cfg(target_os = "macos")]
fn keychain_account() -> String {
  std::env::var("USER").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| "claude-code-user".into())
}

/// The stored credential blob of a namespace (`{ claudeAiOauth: { accessToken, expiresAt, subscriptionType, … } }`)
async fn read_credentials(dir: Option<&Path>) -> Option<Value> {
  #[cfg(target_os = "macos")]
  {
    let service = keychain_service(dir.map(|d| d.to_string_lossy()).as_deref());
    let out = tokio::process::Command::new("/usr/bin/security")
      .args(["find-generic-password", "-a", &keychain_account(), "-w", "-s", &service])
      .stdin(std::process::Stdio::null())
      .kill_on_drop(true)
      .output();
    if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(10), out).await
      && out.status.success()
      && let Ok(v) = serde_json::from_slice::<Value>(&out.stdout)
      && v.get("claudeAiOauth").is_some()
    {
      return Some(v);
    }
  }
  let file = dir.map(Path::to_path_buf).unwrap_or_else(config_dir).join(".credentials.json");
  json_file(&file).await.filter(|v| v.get("claudeAiOauth").is_some())
}

async fn draft_of(dir: Option<&Path>, secret: String, meta: Option<BTreeMap<String, String>>) -> Option<AccountDraft> {
  let creds = read_credentials(dir).await?;
  let oauth = creds.get("claudeAiOauth")?;
  oauth.get("accessToken").and_then(Value::as_str).filter(|t| !t.is_empty())?;
  let account = json_file(&global_config(dir)).await.and_then(|c| c.get("oauthAccount").cloned());
  let label = account.as_ref().and_then(|a| a.get("emailAddress")).and_then(Value::as_str).filter(|e| !e.is_empty())?.to_owned();
  let tier = oauth.get("rateLimitTier").and_then(Value::as_str);
  let detail = oauth.get("subscriptionType").and_then(Value::as_str).and_then(|p| claude_plan(p, tier));
  Some(AccountDraft { label, detail, secret, meta })
}

impl ClaudeAccountProvider {
  pub fn new(homes: PathBuf, binary: BinaryFn) -> Self {
    ClaudeAccountProvider { homes, binary }
  }
}

impl AccountProvider for ClaudeAccountProvider {
  fn agent(&self) -> &str {
    "claude"
  }

  fn import_local(&self) -> BoxFuture<Option<AccountDraft>> {
    Box::pin(async move { draft_of(None, LOCAL_LOGIN.into(), None).await })
  }

  fn auto_import(&self) -> bool {
    true
  }

  /// `claude-agent-acp --cli auth login --claudeai` (the bundled Claude Code) with the config dir and the secure store
  /// both in a fresh account directory
  fn login(&self) -> BoxFuture<Result<LoginFlow>> {
    let (homes, binary) = (self.homes.clone(), self.binary.clone());
    Box::pin(async move {
      let bin = binary().await.ok_or_else(|| anyhow!(tp("host.notFound", &[("command", "claude-agent-acp"), ("agent", "Claude")])))?;
      let home = homes.join(random_uuid());
      create_private_dir(&home).await?;
      let dir = home.to_string_lossy().into_owned();
      let env: BTreeMap<String, Option<String>> =
        [("CLAUDE_CONFIG_DIR".into(), Some(dir.clone())), (SECURE_STORE_ENV.into(), Some(dir.clone()))].into();
      Ok(LoginFlow {
        command: bin,
        args: ["--cli", "auth", "login", "--claudeai"].map(str::to_owned).to_vec(),
        env,
        collect: Box::new(move |cancel| {
          Box::pin(async move {
            let draft = poll_until(&cancel, || draft_of(Some(&home), dir.clone(), Some(home_meta(&home)))).await;
            if draft.is_none() {
              remove_home(&homes, &home).await;
            }
            draft
          })
        }),
      })
    })
  }

  fn spawn_env(&self, cred: &AccountCredential) -> Option<BTreeMap<String, String>> {
    let home = account_home(cred)?;
    Some([(SECURE_STORE_ENV.to_owned(), home.to_string_lossy().into_owned())].into())
  }

  /// api/oauth/usage answers 429 after a handful of calls per token and stays there under steady polling, so it is read
  /// only on an explicit user refresh. Live sessions already send quota/status_update.
  fn manual_quota(&self) -> bool {
    true
  }

  fn quota_min_interval(&self) -> Duration {
    Duration::from_secs(3 * 60)
  }

  fn quota(&self, cred: AccountCredential) -> Option<BoxFuture<Result<QuotaRead>>> {
    Some(Box::pin(async move {
      let home = account_home(&cred);
      let creds = read_credentials(home.as_deref()).await.ok_or_else(|| anyhow!("no Claude login"))?;
      let oauth = &creds["claudeAiOauth"];
      let token = oauth.get("accessToken").and_then(Value::as_str).ok_or_else(|| anyhow!("no access token"))?;
      // Claude refreshes on its next run; an expired token is not refreshed here (the refresh token rotates)
      if oauth.get("expiresAt").and_then(Value::as_f64).is_some_and(|at| at > 0.0 && at <= now_ms() as f64) {
        return Err(anyhow::Error::new(super::provider::QuotaTokenExpired));
      }
      let profile_headers = vec![("Authorization".to_owned(), format!("Bearer {token}")), ("User-Agent".to_owned(), "acpira".to_owned())];
      let mut usage_headers = profile_headers.clone();
      usage_headers.push(("anthropic-beta".to_owned(), "oauth-2025-04-20".to_owned()));
      let (usage, profile) = tokio::join!(
        crate::http::get_json(USAGE_URL.into(), usage_headers, Duration::from_secs(10)),
        crate::http::get_json(PROFILE_URL.into(), profile_headers, Duration::from_secs(10))
      );
      // The plan is decoration: a failed profile read keeps the detail, the usage answer decides the read
      let quota = parse_claude_usage(&usage?).ok_or_else(|| anyhow!("Claude returned no quota windows"))?;
      Ok(QuotaRead { quota: Some(quota), plan: profile.ok().as_ref().and_then(parse_claude_profile) })
    }))
  }

  fn forget(&self, cred: AccountCredential) -> Option<BoxFuture<()>> {
    let homes = self.homes.clone();
    let home = account_home(&cred)?;
    Some(Box::pin(async move {
      #[cfg(target_os = "macos")]
      {
        let service = keychain_service(Some(&home.to_string_lossy()));
        let _ = tokio::process::Command::new("/usr/bin/security")
          .args(["delete-generic-password", "-a", &keychain_account(), "-s", &service])
          .stdin(std::process::Stdio::null())
          .output()
          .await;
      }
      remove_home(&homes, &home).await;
    }))
  }

  /// Every Claude login on macOS sits in the default keychain, which a remote (SSH) session sees locked
  fn credentials_locked(&self) -> Option<BoxFuture<bool>> {
    cfg!(target_os = "macos").then(|| Box::pin(keychain::default_keychain_locked()) as BoxFuture<bool>)
  }

  fn unlock_command(&self) -> Option<(String, Vec<String>)> {
    cfg!(target_os = "macos").then(keychain::unlock_command)
  }
}

/// Credentials' subscriptionType / profile's organization_type → the current public plan name.
/// The service still calls Ultra `claude_max` with tier `default_claude_max_20x`; Max no longer has a multiplier suffix.
pub fn claude_plan(kind: &str, tier: Option<&str>) -> Option<String> {
  let kind = kind.trim();
  let kind = kind.strip_prefix("claude_").unwrap_or(kind);
  let kind = if kind == "max" && tier == Some("default_claude_max_20x") { "ultra" } else { kind };
  plan_label("Claude", kind)
}

/// api/oauth/profile → the plan label; None when the organization has no type (the detail stays)
pub fn parse_claude_profile(v: &Value) -> Option<String> {
  let org = v.get("organization")?;
  claude_plan(org.get("organization_type")?.as_str()?, org.get("rate_limit_tier").and_then(Value::as_str))
}

/// ISO timestamps with a numeric UTC offset (`+00:00`, the shape the usage service sends) as well as `Z`
fn ms_of_offset_iso(s: &str) -> Option<i64> {
  if s.ends_with('Z') {
    return ms_of_iso(s);
  }
  let (base, offset) = s.split_at_checked(s.len().checked_sub(6)?)?;
  let (sign, hm) = offset.split_at_checked(1)?;
  let sign = match sign {
    "+" => 1,
    "-" => -1,
    _ => return None,
  };
  let (h, m) = hm.split_once(':')?;
  let minutes = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?;
  Some(ms_of_iso(&format!("{base}Z"))? - sign * minutes * 60_000)
}

/// claude-agent-acp 0.120.1: a connection snapshot, sometimes only a status without a percentage.
/// Extra spend and the separate overage allowance do not measure the subscription's remaining share.
pub(super) fn pushed_quota(params: &Value) -> Option<AccountQuota> {
  let mut windows = Vec::<QuotaWindow>::new();
  let now = now_ms();
  for pool in params.get("pools")?.as_array()? {
    let Some(pool_id) = pool.get("poolId").and_then(Value::as_str) else { continue };
    for meter in pool.get("meters").and_then(Value::as_array).into_iter().flatten() {
      let id = match (pool_id, meter.get("meterId").and_then(Value::as_str)) {
        ("plan", Some("five_hour")) => "5h".to_owned(),
        ("plan", Some("seven_day")) => "weekly".to_owned(),
        (model, Some("seven_day")) if model.starts_with("seven_day_") => {
          let Some(name) = pool.get("label").and_then(Value::as_str).and_then(|s| s.strip_suffix(" weekly")) else { continue };
          if name.is_empty() {
            continue;
          }
          format!("weekly{name}")
        }
        _ => continue,
      };
      let Some(used) = meter.get("usedPercent").and_then(Value::as_f64).filter(|n| (0.0..=100.0).contains(n)) else { continue };
      let reset = match meter.get("resetsAt") {
        Some(value) if !value.is_null() => {
          let Some(at) = value.as_str().and_then(ms_of_offset_iso).filter(|at| *at > now) else { continue };
          Some(iso_of_ms(at))
        }
        _ => None,
      };
      if windows.iter().any(|w| w.id == id) {
        continue;
      }
      windows.push(QuotaWindow { id, remaining: Num(1.0 - used / 100.0), resets_at: reset });
    }
  }
  (!windows.is_empty()).then(|| AccountQuota { windows, on_demand_balance_usd: None, fetched_at: iso_of_ms(now) })
}

/// oauth/usage → windows: `five_hour`, `seven_day` and the model-specific weekly ones, each `{ utilization: 0..100,
/// resets_at: ISO }` or null when the plan has no such window. A per-model allowance without a key of its own (Fable)
/// only appears in `limits` as a `weekly_scoped` row; its window id is `weekly<Model>`
pub fn parse_claude_usage(v: &Value) -> Option<AccountQuota> {
  let window = |id: String, used: f64, resets_at: Option<&Value>| QuotaWindow {
    id,
    remaining: Num((1.0 - used / 100.0).clamp(0.0, 1.0)),
    resets_at: resets_at.and_then(Value::as_str).and_then(ms_of_offset_iso).map(iso_of_ms),
  };
  let mut windows: Vec<QuotaWindow> = [("five_hour", "5h"), ("seven_day", "weekly"), ("seven_day_opus", "weeklyOpus"), ("seven_day_sonnet", "weeklySonnet")]
    .iter()
    .filter_map(|(key, id)| {
      let w = v.get(*key).filter(|w| w.is_object())?;
      Some(window((*id).into(), w.get("utilization").and_then(Value::as_f64)?, w.get("resets_at")))
    })
    .collect();
  for limit in v.get("limits").and_then(Value::as_array).into_iter().flatten() {
    if limit.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
      continue;
    }
    let model = limit.pointer("/scope/model/display_name").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty());
    let (Some(model), Some(used)) = (model, limit.get("percent").and_then(Value::as_f64)) else { continue };
    let id = format!("weekly{model}");
    if !windows.iter().any(|w| w.id == id) {
      // Above the weekly window it is carved out of, the order Claude Code lists them in
      let at = windows.iter().position(|w| w.id == "weekly").unwrap_or(windows.len());
      windows.insert(at, window(id, used, limit.get("resets_at")));
    }
  }
  (!windows.is_empty()).then(|| AccountQuota { windows, on_demand_balance_usd: None, fetched_at: now_iso() })
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn pushed_windows_need_a_percentage_and_must_not_have_reset() {
    let at = iso_of_ms(now_ms() + 60_000);
    let q = pushed_quota(&json!({"pools":[{"poolId":"plan","meters":[
      {"meterId":"five_hour","usedPercent":99,"resetsAt":"2020-01-01T00:00:00Z"},
      {"meterId":"five_hour","usedPercent":75,"resetsAt":"invalid"},
      {"meterId":"five_hour","usedPercent":105},
      {"meterId":"five_hour","status":"available"},
      {"meterId":"seven_day","usedPercent":21,"resetsAt":at}
    ]}]}))
    .unwrap();
    assert_eq!(q.windows.len(), 1);
    assert_eq!(q.windows[0].id, "weekly");
    assert_eq!(q.windows[0].resets_at, Some(at));
  }

  #[test]
  fn usage_windows_and_keychain_names() {
    let q = parse_claude_usage(&json!({
      "five_hour": { "utilization": 37.0, "resets_at": "2026-09-26T18:00:00+00:00" },
      "seven_day": { "utilization": 100, "resets_at": "2026-09-30T10:00:00Z" },
      "seven_day_opus": null
    }))
    .unwrap();
    assert_eq!(q.windows.iter().map(|w| (w.id.as_str(), w.remaining.0)).collect::<Vec<_>>(), [("5h", 0.63), ("weekly", 0.0)]);
    assert_eq!(q.windows[0].resets_at.as_deref(), Some("2026-09-26T18:00:00.000Z"));
    assert!(parse_claude_usage(&json!({ "error": { "type": "rate_limit_error" } })).is_none());
    // A live Pro reply (2026-09-27): microsecond timestamps, a window without a reset, many null windows beside them
    let live = parse_claude_usage(&json!({
      "five_hour": { "utilization": 24.0, "resets_at": "2026-09-27T13:00:00.424000+00:00" },
      "seven_day": { "utilization": 29.0, "resets_at": "2026-09-30T21:00:00.424022+00:00" },
      "seven_day_opus": null, "seven_day_sonnet": null, "nimbus_quill": { "utilization": 0.0, "resets_at": null },
      "limits": [{ "kind": "session", "percent": 24, "resets_at": "2026-09-27T13:00:00.424000+00:00" }]
    }))
    .unwrap();
    assert_eq!(live.windows.iter().map(|w| (w.id.as_str(), w.remaining.0)).collect::<Vec<_>>(), [("5h", 0.76), ("weekly", 0.71)]);
    assert_eq!(live.windows[0].resets_at.as_deref(), Some("2026-09-27T13:00:00.424Z"));
    assert_eq!(live.windows[1].resets_at.as_deref(), Some("2026-09-30T21:00:00.424Z"));
    // The shape of a live Ultra reply (Claude Code 2.1.299): no session window, the Fable allowance only as a scoped limit
    let scoped = parse_claude_usage(&json!({
      "five_hour": null,
      "seven_day": { "utilization": 73.0, "resets_at": "2026-11-11T21:00:00.100965+00:00" },
      "seven_day_opus": null, "seven_day_sonnet": null,
      "limits": [
        { "kind": "weekly_all", "group": "weekly", "percent": 73, "resets_at": "2026-11-11T21:00:00.100965+00:00", "scope": null, "is_active": true },
        { "kind": "weekly_scoped", "group": "weekly", "percent": 25, "resets_at": "2026-11-11T21:00:00.101108+00:00",
          "scope": { "model": { "id": null, "display_name": "Fable" }, "surface": null }, "is_active": false }
      ]
    }))
    .unwrap();
    assert_eq!(scoped.windows.iter().map(|w| (w.id.as_str(), w.remaining.0)).collect::<Vec<_>>(), [("weeklyFable", 0.75), ("weekly", 0.27)]);
    assert_eq!(scoped.windows[0].resets_at.as_deref(), Some("2026-11-11T21:00:00.101Z"));
    assert_eq!(ms_of_offset_iso("2026-09-26T20:00:00.5+02:00"), ms_of_iso("2026-09-26T18:00:00.500Z"));
    assert_eq!(keychain_service(None), "Claude Code-credentials");
    assert_eq!(keychain_service(Some("abc")), "Claude Code-credentials-ba7816bf");
  }

  #[test]
  fn plan_labels() {
    assert_eq!(claude_plan("free", None).as_deref(), Some("Claude Free"));
    assert_eq!(claude_plan("claude_free", None).as_deref(), Some("Claude Free"));
    assert_eq!(claude_plan("pro", Some("default_claude_ai")).as_deref(), Some("Claude Pro"));
    assert_eq!(claude_plan("claude_pro", None).as_deref(), Some("Claude Pro"));
    assert_eq!(claude_plan("max", Some("default_claude_max_5x")).as_deref(), Some("Claude Max"));
    assert_eq!(claude_plan("max", Some("default_claude_max_20x")).as_deref(), Some("Claude Ultra"));
    assert_eq!(claude_plan("max", None).as_deref(), Some("Claude Max"));
    assert_eq!(claude_plan("ultra", None).as_deref(), Some("Claude Ultra"));
    assert_eq!(claude_plan("claude_ultra", Some("default_claude_max_20x")).as_deref(), Some("Claude Ultra"));
    assert_eq!(claude_plan("team", None).as_deref(), Some("Claude Team"));
    assert_eq!(claude_plan("", None), None);
    // A live profile (2026-10-07) of a token issued on Pro, read after the upgrade to Max
    let live = json!({ "account": { "has_claude_max": true, "has_claude_pro": false },
      "organization": { "organization_type": "claude_max", "rate_limit_tier": "default_claude_max_20x", "billing_type": "apple_subscription" } });
    assert_eq!(parse_claude_profile(&live).as_deref(), Some("Claude Ultra"));
    assert_eq!(parse_claude_profile(&json!({ "organization": { "organization_type": null } })), None);
    assert_eq!(parse_claude_profile(&json!({ "error": { "type": "rate_limit_error" } })), None);
  }
}
