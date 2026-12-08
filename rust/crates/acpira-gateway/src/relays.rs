//! In-memory plugin relay overlays (`relays/set`) merged with the user's `gateway.json` relay setting.
//! User `Relays::Off` always wins so plugins never force relays on a direct-only computer.

use std::collections::{BTreeMap, HashSet};

use acpira_shared::devices::{PluginRelay, PluginRelayView, PluginRelays, Relays};
use anyhow::{Result, anyhow, ensure};

/// Cap on relay URLs a single plugin may contribute at once
pub const MAX_PLUGIN_RELAYS: usize = 16;

/// Maximum characters kept for a plugin relay label
const MAX_LABEL_CHARS: usize = 64;

/// Validates and normalizes one plugin's relay contribution (`relays/set`).
/// Empty `relays` is valid and clears the plugin's overlay
pub fn normalize_plugin_relays(mut pr: PluginRelays) -> Result<PluginRelays> {
  pr.plugin = pr.plugin.trim().to_owned();
  ensure!(!pr.plugin.is_empty(), "plugin id is required");
  ensure!(pr.relays.len() <= MAX_PLUGIN_RELAYS, "at most {MAX_PLUGIN_RELAYS} relays per plugin");
  pr.plugin_name = pr.plugin_name.map(|s| clip(&s)).filter(|s| !s.is_empty());
  let mut seen = HashSet::with_capacity(pr.relays.len());
  let mut out = Vec::with_capacity(pr.relays.len());
  for r in pr.relays {
    let raw = r.url.trim();
    let parsed = raw.parse::<acpira_net::RelayUrl>().map_err(|e| anyhow!("relay address {raw}: {e}"))?;
    ensure!(matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(), "relay address {raw}: not an http(s) address");
    ensure!(parsed.username().is_empty() && parsed.password().is_none() && parsed.query().is_none(), "relay address {raw}: holds credentials");
    ensure!(parsed.fragment().is_none(), "relay address {raw}: holds fragment");
    ensure!(parsed.as_str().len() <= 255, "relay address {raw}: too long");
    let token = r.token.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    ensure!(token.as_ref().is_none_or(|t| t.len() <= 255), "relay address {raw}: its token is too long");
    ensure!(seen.insert(parsed.to_string()), "relay address {raw}: listed twice");
    let label = r.label.map(|s| clip(&s)).filter(|s| !s.is_empty());
    out.push(PluginRelay { url: raw.to_owned(), token, label });
  }
  pr.relays = out;
  Ok(pr)
}

/// Computes the effective relays for the gateway endpoint from the user's `gateway.json` choice and active plugin overlays.
/// - `Relays::Off` always stays off (respecting the user's direct-only choice).
/// - User custom URLs precede plugin URLs and win URL collisions.
/// - `fallback` follows the user's custom setting when set, else stays true unless a contributing plugin opts out
pub fn effective_relays(user: &Relays, plugins: &BTreeMap<String, PluginRelays>) -> Relays {
  if *user == Relays::Off {
    return Relays::Off;
  }
  let active: Vec<&PluginRelays> = plugins.values().filter(|p| !p.relays.is_empty()).collect();
  if active.is_empty() {
    return user.clone();
  }
  let mut urls = Vec::new();
  let mut tokens = BTreeMap::new();
  let mut seen = HashSet::new();

  if let Relays::Custom { urls: user_urls, .. } = user {
    for u in user_urls {
      let key = canonical_key(u);
      if seen.insert(key) {
        if let Some(t) = user.token_for(u) {
          tokens.insert(u.clone(), t.to_owned());
        }
        urls.push(u.clone());
      }
    }
  }

  for pr in &active {
    for r in &pr.relays {
      let key = canonical_key(&r.url);
      if seen.insert(key) {
        if let Some(t) = r.token.as_deref().filter(|t| !t.is_empty()) {
          tokens.insert(r.url.clone(), t.to_owned());
        }
        urls.push(r.url.clone());
      }
    }
  }

  let fallback = match user {
    Relays::Custom { fallback, .. } => *fallback,
    Relays::N0 => active.iter().all(|p| p.fallback),
    Relays::Off => return Relays::Off,
  };

  Relays::Custom { urls, token: None, tokens, fallback }
}

/// Projects active plugin relay contributions into public-safe views (tokens stripped)
pub fn plugin_relay_views(plugins: &BTreeMap<String, PluginRelays>) -> Vec<PluginRelayView> {
  plugins
    .values()
    .flat_map(|pr| {
      pr.relays.iter().map(move |r| PluginRelayView {
        plugin: pr.plugin.clone(),
        plugin_name: pr.plugin_name.clone(),
        url: r.url.clone(),
        label: r.label.clone(),
        has_token: r.token.as_deref().is_some_and(|t| !t.is_empty()),
      })
    })
    .collect()
}

fn canonical_key(url: &str) -> String {
  url.parse::<acpira_net::RelayUrl>().map(|u| u.to_string()).unwrap_or_else(|_| url.trim().to_owned())
}

fn clip(s: &str) -> String {
  s.trim().chars().take(MAX_LABEL_CHARS).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn pr(plugin: &str, urls: &[(&str, Option<&str>, Option<&str>)], fallback: bool) -> PluginRelays {
    PluginRelays {
      plugin: plugin.into(),
      plugin_name: Some("Team Relay".into()),
      relays: urls.iter().map(|(u, t, l)| PluginRelay { url: (*u).into(), token: t.map(str::to_owned), label: l.map(str::to_owned) }).collect(),
      fallback,
    }
  }

  #[test]
  fn validates_plugin_relays_and_rejects_bad_urls_or_duplicates() {
    let ok = normalize_plugin_relays(pr("team-relay", &[("https://relay.example.com", Some("sk-1"), Some("east"))], true)).unwrap();
    assert_eq!(ok.relays.len(), 1);
    assert!(normalize_plugin_relays(pr("team-relay", &[], true)).is_ok());
    assert!(normalize_plugin_relays(pr("team-relay", &[("wss://relay.example.com", None, None)], true)).is_err());
    assert!(normalize_plugin_relays(pr("team-relay", &[("https://u:p@relay.example.com", None, None)], true)).is_err());
    assert!(normalize_plugin_relays(pr("team-relay", &[("https://relay.example.com/?token=x", None, None)], true)).is_err());
    assert!(normalize_plugin_relays(pr("team-relay", &[("https://relay.example.com", Some(&"k".repeat(256)), None)], true)).is_err());
    assert!(
      normalize_plugin_relays(pr("team-relay", &[("https://relay.example.com", None, None), ("https://relay.example.com/", None, None)], true)).is_err()
    );
  }

  #[test]
  fn merges_user_and_plugin_relays_while_respecting_off() {
    let mut plugins = BTreeMap::new();
    plugins.insert("team-relay".into(), pr("team-relay", &[("https://node1.example.com", Some("sk-team"), Some("east"))], true));

    // Direct-only user setting stays off
    assert_eq!(effective_relays(&Relays::Off, &plugins), Relays::Off);

    // Default N0 layers plugin relays on top with fallback
    assert_eq!(
      effective_relays(&Relays::N0, &plugins),
      Relays::Custom {
        urls: vec!["https://node1.example.com".into()],
        token: None,
        tokens: [("https://node1.example.com".into(), "sk-team".into())].into(),
        fallback: true,
      }
    );

    // User custom relays precede plugin relays and win collisions
    let user = Relays::Custom {
      urls: vec!["https://node1.example.com/".into(), "https://mine.example.com".into()],
      token: None,
      tokens: [("https://node1.example.com/".into(), "user-key".into())].into(),
      fallback: false,
    };
    let merged = effective_relays(&user, &plugins);
    assert_eq!(
      merged,
      Relays::Custom {
        urls: vec!["https://node1.example.com/".into(), "https://mine.example.com".into()],
        token: None,
        tokens: [("https://node1.example.com/".into(), "user-key".into())].into(),
        fallback: false,
      }
    );

    // Public view strips tokens
    let views = plugin_relay_views(&plugins);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].plugin, "team-relay");
    assert_eq!(views[0].label.as_deref(), Some("east"));
    assert!(views[0].has_token);
  }
}
