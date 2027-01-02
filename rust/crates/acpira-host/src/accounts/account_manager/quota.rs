//! Quota reading, caching, backoff and cross-window sharing for `AccountManager`.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use acpira_shared::transcript::{AccountInfo, AccountQuotaIssue};

use super::AccountManager;
use super::super::provider::{QuotaRead, QuotaTokenExpired};
use super::super::quota_cache::{QuotaEntry, QuotaFailure};
use crate::acp::transport::rpc::BoxFuture;
use crate::util::{iso_of_ms, ms_of_iso, now_ms};

/// How long an unforced read (the open account view, focus) reuses the last answer
pub(super) const QUOTA_MAX_AGE_MS: i64 = 30_000;
/// Minimum cooldown between explicit manual quota refreshes, so repeated clicks cannot hammer vendor endpoints
pub(super) const MANUAL_QUOTA_COOLDOWN_SECS: u32 = 15;
const MANUAL_QUOTA_COOLDOWN_MS: i64 = MANUAL_QUOTA_COOLDOWN_SECS as i64 * 1000;
/// Pause after a 429 without a usable Retry-After, as Claude Code does for the same endpoint (2.1.284: 5 min, capped at
/// 1 h); doubles per consecutive 429 because the endpoint has been seen answering 429 for hours to steady polling
const QUOTA_RATE_LIMIT_BASE_MS: i64 = 5 * 60_000;
const QUOTA_RATE_LIMIT_MAX_MS: i64 = 60 * 60_000;

/// Classify a failed quota read. A 429 pauses reads for the vendor's Retry-After, else 5, 10, 20 … 60 min; every other
/// failure only for the usual cache age. Reading again inside a 429 pause would keep the vendor's bucket drained
pub fn quota_failure(err: &anyhow::Error, prev: Option<&QuotaFailure>, now: i64) -> QuotaFailure {
  let status = err.downcast_ref::<crate::http::HttpStatus>();
  if let Some(s) = status.filter(|s| s.status == 429) {
    let rate_limits = prev.filter(|p| p.issue == AccountQuotaIssue::RateLimited).map_or(0, |p| p.rate_limits) + 1;
    let backoff = QUOTA_RATE_LIMIT_BASE_MS.saturating_mul(1 << (rate_limits - 1).min(8)).min(QUOTA_RATE_LIMIT_MAX_MS);
    // `Retry-After: 0` has been reported on this endpoint alongside persistent 429s; it is no hint at all
    let wait = s
      .retry_after
      .filter(|d| !d.is_zero())
      .map_or(backoff, |d| (d.as_millis() as i64).clamp(QUOTA_MAX_AGE_MS, QUOTA_RATE_LIMIT_MAX_MS));
    return QuotaFailure { issue: AccountQuotaIssue::RateLimited, at_ms: now, until_ms: now + wait, rate_limits };
  }
  let expired = err.downcast_ref::<QuotaTokenExpired>().is_some() || status.is_some_and(|s| s.status == 401 || s.status == 403);
  let issue = if expired { AccountQuotaIssue::Expired } else { AccountQuotaIssue::Unavailable };
  QuotaFailure { issue, at_ms: now, until_ms: now + QUOTA_MAX_AGE_MS, rate_limits: 0 }
}

impl AccountManager {
  pub(super) fn with_quota(&self, mut a: AccountInfo) -> AccountInfo {
    if let Some(q) = self.quotas.lock().get(&a.id) {
      a.quota = Some(q.clone());
    }
    // Claude's HTTP cooldown says nothing about the allowance sent by a live connection.
    let failure = self.quota_failures.lock().get(&a.id).copied();
    if let Some(f) = failure.filter(|f| !self.pause_lapsed(&a.agent, f)) {
      if a.agent == "claude" && f.issue == AccountQuotaIssue::RateLimited {
        a.quota_retry_at = Some(iso_of_ms(f.until_ms));
        if a.quota.is_some() {
          return a;
        }
      }
      a.quota_issue = Some(f.issue);
    }
    a
  }

  /// A manual-only provider's 429 pause is over. Nothing re-reads by itself then, and clients disable their refresh button
  /// while an account is rate limited, so the issue must end with the pause (the failure stays for the backoff)
  fn pause_lapsed(&self, agent: &str, f: &QuotaFailure) -> bool {
    f.issue == AccountQuotaIssue::RateLimited && now_ms() >= f.until_ms && self.manual_quota(agent)
  }

  /// Drop an account's quota here and in the shared cache (the account was removed or is now someone else)
  pub(super) async fn forget_quota(&self, id: &str) {
    self.quotas.lock().remove(id);
    self.quota_failures.lock().remove(id);
    if let Err(e) = self.quota_cache.set(id, |_| None).await {
      (self.log)(&format!("quota cache: {e}"));
    }
  }

  /// Take what another host learned if it is newer than what this one knows; true when anything changed
  pub(super) fn adopt_quota(&self, id: &str, entry: &QuotaEntry) -> bool {
    let mut quotas = self.quotas.lock();
    let mut failures = self.quota_failures.lock();
    let mut changed = false;
    if let Some(q) = &entry.quota
      && quotas.get(id).is_none_or(|have| ms_of_iso(&q.fetched_at) > ms_of_iso(&have.fetched_at))
    {
      quotas.insert(id.to_owned(), q.clone());
      changed = true;
    }
    if let Some(f) = entry.failure
      && failures.get(id).is_none_or(|have| f.at_ms > have.at_ms)
    {
      failures.insert(id.to_owned(), f);
      changed = true;
    }
    // A live snapshot can be newer than a 429 in the very same entry. Only a successful vendor read ends that pause.
    if let (Some(q), Some(f)) = (quotas.get(id), failures.get(id))
      && ms_of_iso(&q.fetched_at).unwrap_or(0) > f.at_ms
      && (f.issue != AccountQuotaIssue::RateLimited || entry.failure.is_none() && now_ms() >= f.until_ms)
    {
      failures.remove(id);
      changed = true;
    }
    changed
  }

  pub(super) async fn share_quota(&self, id: &str) {
    let current = |disk: Option<&QuotaEntry>| {
      let mut quota = self.quotas.lock().get(id).cloned();
      let mut failure = self.quota_failures.lock().get(id).copied();
      if quota.is_none() && failure.is_none() {
        return None;
      }
      // A different window can have received a push or a 429 while this one waited for the file lock.
      if let Some(q) = disk.and_then(|e| e.quota.as_ref())
        && quota.as_ref().is_none_or(|have| ms_of_iso(&q.fetched_at) > ms_of_iso(&have.fetched_at))
      {
        quota = Some(q.clone());
      }
      if let Some(f) = disk.and_then(|e| e.failure)
        && f.issue == AccountQuotaIssue::RateLimited
        && f.until_ms > now_ms()
        && failure.is_none_or(|have| have.at_ms < f.at_ms)
      {
        failure = Some(f);
      }
      Some(QuotaEntry { quota, failure })
    };
    if let Err(e) = self.quota_cache.set(id, current).await {
      (self.log)(&format!("quota cache: {e}"));
    }
  }

  // A menu can stay open through the entire pause. Wake it once, without issuing another request.
  pub(super) fn wake_after_pause(self: &Arc<Self>, id: &str, failure: QuotaFailure) {
    if failure.issue != AccountQuotaIssue::RateLimited || failure.until_ms <= now_ms() {
      return;
    }
    let (weak, id) = (Arc::downgrade(self), id.to_owned());
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis((failure.until_ms - now_ms()).max(0) as u64)).await;
      if let Some(m) = weak.upgrade() {
        let same = m.quota_failures.lock().get(&id) == Some(&failure);
        if same {
          m.emit();
        }
      }
    });
  }

  /// Refresh one account's quota; concurrent callers share the in-flight request. A recent answer — this host's or one
  /// another host left in the shared cache — is reused: for 30 s (at least the provider's floor) on unforced reads, for
  /// the provider's floor on forced ones; a 429 pause holds against both
  pub fn refresh_quota(self: &Arc<Self>, id: &str, force: bool) -> BoxFuture<()> {
    self.refresh_quota_inner(id, force, false)
  }

  fn refresh_quota_inner(self: &Arc<Self>, id: &str, force: bool, manual: bool) -> BoxFuture<()> {
    let me = self.clone();
    let id = id.to_owned();
    Box::pin(async move {
      let (tx, rx) = tokio::sync::watch::channel(false);
      let inflight = {
        let mut fetching = me.fetching.lock();
        let inflight = fetching.get(&id).cloned();
        if inflight.is_none() {
          fetching.insert(id.clone(), rx);
        }
        inflight
      };
      if let Some(mut rx) = inflight {
        let _ = rx.wait_for(|done| *done).await;
        return;
      }
      me.read_quota(&id, force, manual).await;
      me.fetching.lock().remove(&id);
      let _ = tx.send(true);
    })
  }

  async fn read_quota(self: &Arc<Self>, id: &str, force: bool, manual: bool) {
    let Some(a) = self.store.get(id) else { return };
    let Some(p) = self.providers.get(&a.agent).cloned() else { return };
    // A locked store cannot hand out the token; the last known quota stays until it is unlocked
    if self.credentials_locked(&a.agent) {
      return;
    }
    // Another window may have read the same account (or been refused) moments ago
    if let Some(entry) = self.quota_cache.get(id).await
      && self.adopt_quota(id, &entry)
    {
      if p.manual_quota()
        && let Some(f) = entry.failure
      {
        self.wake_after_pause(id, f);
      }
      self.emit();
    }
    // Manual-only providers (e.g. `agy -p /usage`) still adopt cached reads above, but never hit the CLI automatically
    if p.manual_quota() && !manual {
      // The account view just opened: tell it when a 429 pause has ended since the last push
      let failure = self.quota_failures.lock().get(id).copied();
      if failure.is_some_and(|f| self.pause_lapsed(&a.agent, &f)) {
        self.emit();
      }
      return;
    }
    // A 429 pause holds even against forced reads (turn ends, focus); other failures wait only for unforced ones
    if let Some(f) = self.quota_failures.lock().get(id)
      && now_ms() < f.until_ms
      && (!force || f.issue == AccountQuotaIssue::RateLimited)
    {
      return;
    }
    let floor = p.quota_min_interval().as_millis() as i64;
    let fresh_for = if manual {
      floor.max(MANUAL_QUOTA_COOLDOWN_MS)
    } else if force {
      floor
    } else {
      floor.max(QUOTA_MAX_AGE_MS)
    };
    let previous = self.quotas.lock().get(id).map(|q| q.fetched_at.clone());
    if let Some(at) = previous.as_deref().and_then(ms_of_iso)
      && now_ms() - at < fresh_for
    {
      return;
    }
    let result: Result<Option<QuotaRead>> = async {
      let Some(cred) = self.store.credential(id).await? else { return Ok(None) };
      let Some(fut) = p.quota(cred) else { return Ok(None) };
      Ok(Some(fut.await?))
    }
    .await;
    if !self.store.get(id).is_some_and(|current| current.label == a.label) {
      return;
    }
    match result {
      Ok(None) => return,
      Ok(Some(read)) => {
        self.quota_failures.lock().remove(id);
        {
          // The profile request can finish after a newer quota push has already arrived.
          let mut quotas = self.quotas.lock();
          if quotas.get(id).map(|q| &q.fetched_at) == previous.as_ref() {
            match read.quota {
              Some(q) => quotas.insert(id.to_owned(), q),
              None => quotas.remove(id),
            };
          }
        }
        // The vendor names the plan the login is on now: an upgrade shows without logging in again
        if let Some(plan) = read.plan
          && self.store.get(id).is_some_and(|cur| cur.detail.as_deref() != Some(plan.as_str()))
        {
          (self.log)(&format!("account plan changed: {} {} → {plan}", a.agent, a.label));
          if let Err(e) = self.store.set_detail(id, Some(plan)).await {
            (self.log)(&format!("account plan {}: {e}", a.label));
          }
        }
        self.emit();
      }
      Err(e) => {
        let now = now_ms();
        let (failure, changed) = {
          let mut failures = self.quota_failures.lock();
          let prev = failures.get(id).copied();
          let failure = quota_failure(&e, prev.as_ref(), now);
          failures.insert(id.to_owned(), failure);
          (failure, prev.map(|p| p.issue) != Some(failure.issue))
        };
        (self.log)(&format!("quota {}: {e}; next read in {}s", a.label, (failure.until_ms - now) / 1000));
        if p.manual_quota() {
          self.wake_after_pause(id, failure);
        }
        if changed || p.manual_quota() {
          self.emit();
        }
      }
    }
    self.share_quota(id).await;
  }

  pub async fn refresh_quotas(self: &Arc<Self>, agent: Option<&str>, force: bool) {
    let ids: Vec<String> = self.store.list(agent).into_iter().map(|a| a.id).collect();
    let tasks: Vec<_> = ids.iter().map(|id| tokio::spawn(self.refresh_quota(id, force))).collect();
    for t in tasks {
      let _ = t.await;
    }
  }

  /// Explicit user refresh: reaches providers that opt out of automatic reads (`AccountProvider::manual_quota`)
  pub async fn refresh_quotas_manual(self: &Arc<Self>, agent: Option<&str>) {
    let ids: Vec<String> = self.store.list(agent).into_iter().map(|a| a.id).collect();
    let tasks: Vec<_> = ids.iter().map(|id| tokio::spawn(self.refresh_quota_inner(id, true, true))).collect();
    for t in tasks {
      let _ = t.await;
    }
  }
}
