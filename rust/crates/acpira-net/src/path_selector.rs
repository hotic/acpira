//! Flap-dampening QUIC multipath selector (`iroh::endpoint::transports::PathSelector`).
//!
//! Improves on iroh's default `BiasedRttPathSelector` in four ways:
//! - Wider same-tier hysteresis (`max(15ms, current_rtt / 5)`) while keeping the 3ms IPv6 bias, avoiding v4/v6/LAN/Tailscale
//!   jitter ping-pong.
//! - Multi-IP abandonment penalty so a recently abandoned direct candidate loses to healthy alternate IP candidates.
//! - Degraded-direct guard: a severely degraded direct IP path (high RTT relative to relay, or >20% non-probe packet loss)
//!   yields to an available relay path.
//! - Direct-vs-relay flap dampening: a single transient abandonment still recovers straight back to direct, while repeated
//!   abandonments (`>= 2` within 120s) on the same remote IP:port put that candidate into a 60s cooldown so an available
//!   relay path stays steady instead of flapping. When no relay exists (`Relays::Off`), direct paths are always still chosen.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use iroh::endpoint::PathStats;
use iroh::endpoint::transports::{AddrKind, FourTuple, PathSelection, PathSelectionContext, PathSelector};
use parking_lot::Mutex;

/// Prefer IPv6 over IPv4 within this margin (matches iroh's default selector)
const IPV6_RTT_ADVANTAGE: Duration = Duration::from_millis(3);
/// Minimum biased-RTT improvement required before switching between two paths in the same tier
const RTT_SWITCHING_MIN: Duration = Duration::from_millis(15);
/// Rolling window for counting direct-IP abandonments per remote socket address
const ABANDON_WINDOW: Duration = Duration::from_secs(120);
/// Number of abandonments within `ABANDON_WINDOW` before dampening a flapping direct IP behind relay
const FLAP_THRESHOLD: usize = 2;
/// How long a flapping direct IP stays demoted behind an available relay path
const FLAP_COOLDOWN: Duration = Duration::from_secs(60);
/// Per-abandonment RTT penalty applied when comparing multiple direct IP candidates
const MULTI_IP_PENALTY: Duration = Duration::from_millis(200);
/// Direct IP RTT floor above which a much faster relay (`relay * 3 < direct`) wins
const DEGRADED_DIRECT_MIN_RTT: Duration = Duration::from_millis(500);
/// Minimum non-probe packets sent before packet-loss ratio can demote a direct IP path
const DEGRADED_LOSS_MIN_PACKETS: u64 = 20;
/// Cap on tracked remote socket addresses so long-lived gateways bound memory
const MAX_TRACKED_ADDRS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
  /// Healthy direct (IP or custom) path
  Primary = 0,
  /// Relay path: backup for healthy direct, preferred over dampened or severely degraded direct
  Relay = 1,
  /// Dampened or severely degraded direct IP: avoided when a relay is open, still selected when no relay exists
  DemotedDirect = 2,
}

#[derive(Debug)]
struct AddrHistory {
  abandons: VecDeque<Instant>,
  cooldown_until: Option<Instant>,
  last_seen: Instant,
}

impl AddrHistory {
  fn new(now: Instant) -> Self {
    Self { abandons: VecDeque::new(), cooldown_until: None, last_seen: now }
  }

  fn prune(&mut self, now: Instant) {
    while let Some(&ts) = self.abandons.front() {
      if now.saturating_duration_since(ts) > ABANDON_WINDOW {
        self.abandons.pop_front();
      } else {
        break;
      }
    }
    if self.cooldown_until.is_some_and(|until| now >= until) {
      self.cooldown_until = None;
    }
  }

  fn is_expired(&self, now: Instant) -> bool {
    self.abandons.is_empty() && self.cooldown_until.is_none_or(|until| now >= until)
  }

  fn record_abandon(&mut self, now: Instant) {
    self.prune(now);
    self.abandons.push_back(now);
    self.last_seen = now;
    if self.abandons.len() >= FLAP_THRESHOLD {
      self.cooldown_until = Some(now + FLAP_COOLDOWN);
    }
  }

  fn in_cooldown(&self, now: Instant) -> bool {
    self.cooldown_until.is_some_and(|until| now < until)
  }
}

#[derive(Debug, Default)]
struct FlapState {
  addrs: HashMap<SocketAddr, AddrHistory>,
  loss: HashMap<FourTuple, LossSample>,
}

/// QUIC exports counters since path creation. Score recent non-MTU traffic so a long clean history cannot
/// hide a new outage. A quiet backup gets a chance to recover even if it never sends another full sample.
#[derive(Debug)]
struct LossSample {
  sent: u64,
  lost: u64,
  sampled: Instant,
  degraded: bool,
}

impl LossSample {
  fn update(&mut self, sent: u64, lost: u64, now: Instant) -> bool {
    let reset = sent < self.sent || lost < self.lost;
    let delta_sent = if reset { sent } else { sent - self.sent };
    let delta_lost = if reset { lost } else { lost - self.lost };
    if delta_sent >= DEGRADED_LOSS_MIN_PACKETS || reset || now.saturating_duration_since(self.sampled) >= Duration::from_secs(10) {
      self.degraded = delta_sent >= DEGRADED_LOSS_MIN_PACKETS && delta_lost.saturating_mul(5) > delta_sent;
      self.sent = sent;
      self.lost = lost;
      self.sampled = now;
    }
    self.degraded
  }
}

impl FlapState {
  fn lossy(&mut self, path: &FourTuple, stats: &PathStats, now: Instant) -> bool {
    if self.loss.len() >= MAX_TRACKED_ADDRS && !self.loss.contains_key(path)
      && let Some(oldest) = self.loss.iter().min_by_key(|(_, s)| s.sampled).map(|(k, _)| k.clone())
    {
      self.loss.remove(&oldest);
    }
    let sample = self.loss.entry(path.clone()).or_insert(LossSample { sent: 0, lost: 0, sampled: now, degraded: false });
    sample.update(
      stats.sent_packets.saturating_sub(stats.sent_plpmtud_probes),
      stats.lost_packets.saturating_sub(stats.lost_plpmtud_probes),
      now,
    )
  }

  fn record_abandon(&mut self, addr: SocketAddr, now: Instant) {
    self.prune_if_needed(now);
    let entry = self.addrs.entry(addr).or_insert_with(|| AddrHistory::new(now));
    entry.record_abandon(now);
  }

  /// Returns `(recent_abandon_count, in_cooldown)` for `addr` at `now`
  fn status(&mut self, addr: SocketAddr, now: Instant) -> (usize, bool) {
    let Some(entry) = self.addrs.get_mut(&addr) else {
      return (0, false);
    };
    entry.prune(now);
    if entry.is_expired(now) {
      self.addrs.remove(&addr);
      return (0, false);
    }
    entry.last_seen = now;
    (entry.abandons.len(), entry.in_cooldown(now))
  }

  fn prune_if_needed(&mut self, now: Instant) {
    if self.addrs.len() < MAX_TRACKED_ADDRS {
      return;
    }
    self.addrs.retain(|_, h| {
      h.prune(now);
      !h.is_expired(now)
    });
    while self.addrs.len() >= MAX_TRACKED_ADDRS {
      let oldest = self.addrs.iter().min_by_key(|(_, h)| h.last_seen).map(|(k, _)| *k);
      let Some(key) = oldest else { break };
      self.addrs.remove(&key);
    }
  }
}

/// Flap-dampening path selector shared across an endpoint's remote peers
#[derive(Debug, Default)]
pub struct StablePathSelector {
  state: Mutex<FlapState>,
}

impl StablePathSelector {
  pub fn new() -> Self {
    Self::default()
  }

  /// Pure selection core: returns the index in `candidates` to switch to, or `None` to keep `current` unchanged.
  fn pick(&self, now: Instant, current: Option<&FourTuple>, candidates: &[(&FourTuple, &PathStats)]) -> Option<usize> {
    if candidates.is_empty() {
      return None;
    }

    let best_relay_rtt = candidates.iter().filter(|(p, _)| p.is_relay()).map(|(_, s)| s.rtt).min();

    let mut state = self.state.lock();
    // In iroh's `RemoteStateActor::handle_path_event`, `NoqPathEvent::Abandoned` removes the path from the open set
    // before invoking `select_path()` while `ctx.current()` still names the abandoned path.
    if let Some(cur @ FourTuple::Ip { remote, .. }) = current
      && !candidates.iter().any(|(p, _)| *p == cur)
    {
      state.loss.remove(cur);
      state.record_abandon(*remote, now);
    }

    let mut best: Option<(usize, Tier, i128)> = None;
    let mut current_best: Option<(Tier, i128, Duration)> = None;

    for (idx, (path, stats)) in candidates.iter().enumerate() {
      let (tier, biased) = score_candidate(&mut state, now, path, stats, best_relay_rtt);
      if Some(*path) == current && current_best.is_none_or(|(ct, cb, _)| (tier, biased) < (ct, cb)) {
        current_best = Some((tier, biased, stats.rtt));
      }
      if best.is_none_or(|(_, bt, bb)| (tier, biased) < (bt, bb)) {
        best = Some((idx, tier, biased));
      }
    }
    drop(state);

    let (best_idx, best_tier, best_biased) = best?;
    let Some((current_tier, current_biased, current_rtt)) = current_best else {
      return Some(best_idx);
    };

    if best_tier != current_tier {
      // Cross-tier change (e.g. relay -> primary, or degraded/dampened direct -> relay) switches immediately
      return Some(best_idx);
    }

    // Same-tier switch requires beating both the 15ms floor and 20% of the current path's RTT
    let threshold = RTT_SWITCHING_MIN.max(current_rtt / 5);
    if best_biased.saturating_add(threshold.as_nanos() as i128) <= current_biased {
      Some(best_idx)
    } else {
      None
    }
  }
}

fn score_candidate(state: &mut FlapState, now: Instant, path: &FourTuple, stats: &PathStats, best_relay_rtt: Option<Duration>) -> (Tier, i128) {
  let mut biased = stats.rtt.as_nanos() as i128;
  match path {
    FourTuple::Relay { .. } => (Tier::Relay, biased),
    FourTuple::Custom { .. } => (Tier::Primary, biased),
    FourTuple::Ip { remote, .. } => {
      if path.addr_kind() == AddrKind::IpV6 {
        biased = biased.saturating_sub(IPV6_RTT_ADVANTAGE.as_nanos() as i128);
      }
      let (recent_abandons, in_cooldown) = state.status(*remote, now);
      if recent_abandons > 0 {
        let penalty = MULTI_IP_PENALTY.as_nanos() as i128 * (recent_abandons as i128);
        biased = biased.saturating_add(penalty);
      }
      let slow = stats.rtt > DEGRADED_DIRECT_MIN_RTT && best_relay_rtt.is_some_and(|rtt| rtt.saturating_mul(3) < stats.rtt);
      let tier = if state.lossy(path, stats, now) || in_cooldown || slow { Tier::DemotedDirect } else { Tier::Primary };
      (tier, biased)
    }
  }
}

impl PathSelector for StablePathSelector {
  fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
    let items: Vec<_> = ctx.paths().filter_map(|psd| psd.stats().map(|stats| (psd, stats))).collect();
    let views: Vec<_> = items.iter().map(|(psd, stats)| (psd.network_path(), stats)).collect();
    let mut selection = PathSelection::none();
    if let Some(idx) = self.pick(Instant::now(), ctx.current(), &views)
      && let Some((psd, _)) = items.get(idx)
    {
      selection.set(psd);
    }
    selection
  }
}

#[cfg(test)]
mod tests {
  use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6};

  use iroh::{RelayUrl, SecretKey};

  use super::*;

  fn v4(port: u16) -> FourTuple {
    FourTuple::Ip { remote: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 50, 10), port)), local: None }
  }

  fn v6(port: u16) -> FourTuple {
    FourTuple::Ip { remote: SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), port, 0, 0)), local: None }
  }

  fn relay(port: u16) -> FourTuple {
    let url: RelayUrl = format!("https://relay{port}.example.com/").parse().unwrap();
    let endpoint_id = SecretKey::from_bytes(&[7u8; 32]).public();
    FourTuple::Relay { url, endpoint_id }
  }

  fn stats(rtt_ms: u64) -> PathStats {
    let mut s = PathStats::default();
    s.rtt = Duration::from_millis(rtt_ms);
    s
  }

  fn stats_loss(rtt_ms: u64, sent: u64, lost: u64) -> PathStats {
    let mut s = stats(rtt_ms);
    s.sent_packets = sent;
    s.lost_packets = lost;
    s
  }

  fn pick<'a>(sel: &StablePathSelector, now: Instant, current: Option<&FourTuple>, items: &'a [(FourTuple, PathStats)]) -> Option<&'a FourTuple> {
    let views: Vec<_> = items.iter().map(|(p, s)| (p, s)).collect();
    sel.pick(now, current, &views).map(|i| &items[i].0)
  }

  #[test]
  fn ipv6_bias_and_same_tier_hysteresis_hold_steady() {
    let sel = StablePathSelector::new();
    let t0 = Instant::now();
    let a = v4(1);
    let b = v6(1);

    // IPv6 wins within the 3ms bias when there is no current path
    let items = vec![(a.clone(), stats(20)), (b.clone(), stats(22))];
    assert_eq!(pick(&sel, t0, None, &items), Some(&b));

    // Same-tier hysteresis: 14ms improvement (< 15ms floor) keeps current
    let c = v4(2);
    let items = vec![(a.clone(), stats(40)), (c.clone(), stats(26))];
    assert_eq!(pick(&sel, t0, Some(&a), &items), None);

    // 15ms improvement (>= 15ms floor AND >= 20% of 40ms = 8ms) switches
    let items = vec![(a.clone(), stats(40)), (c.clone(), stats(25))];
    assert_eq!(pick(&sel, t0, Some(&a), &items), Some(&c));

    // Higher RTT: 20% of 150ms = 30ms; 25ms better keeps current, 30ms better switches
    let items = vec![(a.clone(), stats(150)), (c.clone(), stats(125))];
    assert_eq!(pick(&sel, t0, Some(&a), &items), None);
    let items = vec![(a.clone(), stats(150)), (c.clone(), stats(120))];
    assert_eq!(pick(&sel, t0, Some(&a), &items), Some(&c));
  }

  #[test]
  fn single_abandonment_recovers_to_direct_while_penalizing_against_healthy_peer_ip() {
    let sel = StablePathSelector::new();
    let t0 = Instant::now();
    let a = v4(1);
    let b = v4(2);
    let r = relay(1);

    // 1st abandonment of `a` falls back to relay
    let relay_only = vec![(r.clone(), stats(50))];
    assert_eq!(pick(&sel, t0, Some(&a), &relay_only), Some(&r));

    // `a` returns shortly after: single hiccup does NOT dampen behind relay
    let with_a = vec![(a.clone(), stats(20)), (r.clone(), stats(50))];
    assert_eq!(pick(&sel, t0 + Duration::from_secs(5), Some(&r), &with_a), Some(&a));

    // Between two direct IPs, recently abandoned `a` carries +200ms penalty so healthy `b` wins
    let two_ips = vec![(a.clone(), stats(20)), (b.clone(), stats(40))];
    assert_eq!(pick(&sel, t0 + Duration::from_secs(6), None, &two_ips), Some(&b));
  }

  #[test]
  fn repeated_abandonments_dampen_flapping_ip_until_cooldown_expires() {
    let sel = StablePathSelector::new();
    let t0 = Instant::now();
    let a = v4(1);
    let r = relay(1);
    let relay_only = vec![(r.clone(), stats(40))];
    let both = vec![(a.clone(), stats(10)), (r.clone(), stats(40))];

    // 1st abandonment
    assert_eq!(pick(&sel, t0, Some(&a), &relay_only), Some(&r));
    // Re-selected after 1st abandonment
    assert_eq!(pick(&sel, t0 + Duration::from_secs(10), Some(&r), &both), Some(&a));
    // 2nd abandonment within 120s -> triggers 60s cooldown
    let t2 = t0 + Duration::from_secs(20);
    assert_eq!(pick(&sel, t2, Some(&a), &relay_only), Some(&r));

    // During cooldown, `a` re-establishes -> stays on relay instead of flapping back
    assert_eq!(pick(&sel, t2 + Duration::from_secs(10), Some(&r), &both), None);
    assert_eq!(pick(&sel, t2 + Duration::from_secs(59), Some(&r), &both), None);

    // Once cooldown expires, `a` can be promoted back to direct
    assert_eq!(pick(&sel, t2 + FLAP_COOLDOWN, Some(&r), &both), Some(&a));
  }

  #[test]
  fn degraded_direct_rtt_or_loss_yields_to_relay() {
    let sel = StablePathSelector::new();
    let t0 = Instant::now();
    let a = v4(1);
    let r = relay(1);

    // Direct RTT 600ms (>500ms) while relay is 40ms (3*40 < 600) -> relay wins
    let high_rtt = vec![(a.clone(), stats(600)), (r.clone(), stats(40))];
    assert_eq!(pick(&sel, t0, Some(&a), &high_rtt), Some(&r));

    // Direct RTT 450ms (<=500ms) still prefers direct
    let ok_rtt = vec![(a.clone(), stats(450)), (r.clone(), stats(40))];
    assert_eq!(pick(&sel, t0, Some(&r), &ok_rtt), Some(&a));

    // Direct packet loss >20% over >=20 non-probe packets (5/20 = 25%) -> relay wins
    let lossy = vec![(a.clone(), stats_loss(15, 20, 5)), (r.clone(), stats(40))];
    assert_eq!(pick(&sel, t0, Some(&a), &lossy), Some(&r));

    // PLPMTUD probe loss alone does not mark direct as degraded
    let mut probe_loss = stats_loss(15, 25, 6);
    probe_loss.sent_plpmtud_probes = 6;
    probe_loss.lost_plpmtud_probes = 6;
    let healthy_with_probes = vec![(a.clone(), probe_loss), (r.clone(), stats(40))];
    assert_eq!(pick(&sel, t0, Some(&r), &healthy_with_probes), Some(&a));
  }

  #[test]
  fn fresh_loss_after_a_long_clean_run_demotes_then_recovers() {
    let sel = StablePathSelector::new();
    let now = Instant::now();
    let (direct, relay) = (v4(1), relay(1));
    let routes = |sent, lost| [(direct.clone(), stats_loss(12, sent, lost)), (relay.clone(), stats(75))];
    assert_eq!(pick(&sel, now, Some(&direct), &routes(50_000, 0)), None);
    let loss = routes(50_020, 7);
    assert_eq!(pick(&sel, now + Duration::from_secs(2), Some(&direct), &loss), Some(&relay));
    assert_eq!(pick(&sel, now + Duration::from_secs(4), Some(&relay), &loss), None);
    assert_eq!(pick(&sel, now + Duration::from_secs(12), Some(&relay), &loss), Some(&direct));
  }

  #[test]
  fn relays_off_still_picks_direct_even_in_cooldown_or_degraded() {
    let sel = StablePathSelector::new();
    let t0 = Instant::now();
    let a = v4(1);
    let r = relay(1);

    // Put `a` into cooldown with two abandonments
    assert_eq!(pick(&sel, t0, Some(&a), &[(r.clone(), stats(40))]), Some(&r));
    assert_eq!(pick(&sel, t0 + Duration::from_secs(5), Some(&a), &[(r.clone(), stats(40))]), Some(&r));

    // Without any relay candidate (e.g. Relays::Off or relay disconnected), `a` is still picked
    let direct_only = vec![(a.clone(), stats_loss(800, 30, 10))];
    assert_eq!(pick(&sel, t0 + Duration::from_secs(10), None, &direct_only), Some(&a));
  }

  #[test]
  fn flap_state_stays_bounded_under_address_churn() {
    let sel = StablePathSelector::new();
    let t0 = Instant::now();
    let r = relay(1);
    let relay_only = vec![(r.clone(), stats(40))];

    for i in 0..(MAX_TRACKED_ADDRS + 32) {
      let ip = v4(1000 + i as u16);
      let _ = pick(&sel, t0 + Duration::from_millis(i as u64), Some(&ip), &relay_only);
    }
    assert!(sel.state.lock().addrs.len() <= MAX_TRACKED_ADDRS);

    // After the rolling window passes, expired entries are pruned cleanly
    let probe = v4(9999);
    let _ = pick(&sel, t0 + ABANDON_WINDOW + Duration::from_secs(5), Some(&probe), &relay_only);
    assert_eq!(sel.state.lock().addrs.len(), 1);
  }
}
