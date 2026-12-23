//! The built-in agent's model sources as the settings page edits them: `<root>/providers.json` (contract in
//! `acpira_shared::providers`) plus each source's API key in the vault. Every edit re-reads the file under its lock, so
//! another window's change made meanwhile survives; a file that does not parse is reported and never overwritten. The
//! page's network questions (list a source's models, check it, test a model, find local servers) are answered here by
//! the agent crate's discovery code, so paths, headers and field names exist once

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use tokio::fs;

use acpira_agent::llm::discover;
use acpira_shared::providers::{
  APPROVAL_LEVELS, LocalSource, PROVIDERS_FILE, PROVIDERS_VERSION, ProbeOutcome, Provider, ProviderAction, ProviderProbe, ProviderView, ProvidersFile,
  COMPACTION_STRATEGIES, FAST_MODEL_OFF, ProvidersView, SCRATCH_PLACES, WEB_SEARCH_BACKENDS, model_pick, provider_secret_key, web_secret_key,
  SYNCED_FROM_FIELD,
};

use crate::accounts::account_store::FileVault;
use crate::store::file_lock::{with_file_lock, write_atomic};

/// Told after every edit made through the store
pub type ProvidersChanged = Arc<dyn Fn() + Send + Sync>;

pub struct ProviderStore {
  file: PathBuf,
  vault: Arc<FileVault>,
  /// Everyone told of an edit: the hosts' copies (`remote/host_models.rs`), the built-in agent processes
  on_change: parking_lot::RwLock<Vec<ProvidersChanged>>,
}

impl ProviderStore {
  pub fn new(root: &Path, vault: Arc<FileVault>) -> Self {
    ProviderStore { file: root.join(PROVIDERS_FILE), vault, on_change: Default::default() }
  }

  pub fn on_change(&self, hook: ProvidersChanged) {
    self.on_change.write().push(hook);
  }

  /// Expose the vault for remote model mirroring (`remote/host_models.rs`).
  pub(crate) fn vault(&self) -> &Arc<FileVault> {
    &self.vault
  }

  /// An absent file reads as no sources; Err carries why an existing one cannot be used
  pub(crate) async fn read(&self) -> Result<ProvidersFile, String> {
    match fs::read_to_string(&self.file).await {
      Ok(text) => ProvidersFile::parse(&text).map_err(|e| format!("{} cannot be read: {e}", self.file.display())),
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ProvidersFile::default()),
      Err(e) => Err(format!("{} cannot be read: {e}", self.file.display())),
    }
  }

  pub async fn view(&self) -> ProvidersView {
    let file = match self.read().await {
      Ok(f) => f,
      Err(error) => return ProvidersView { providers: vec![], error: Some(error), ..tables() },
    };
    let catalog = crate::model_catalog::current();
    let mut providers = Vec::with_capacity(file.providers.len());
    for mut provider in file.providers.iter().cloned() {
      // Resolve against the same catalogue as the composer without rewriting the stored source.
      for m in &mut provider.models {
        m.refresh_efforts(&catalog);
        if let Some(images) = m.catalogue_images(&catalog) {
          m.set_takes_images(images);
        }
      }
      let has_key = self.vault.get(&provider_secret_key(&provider.id)).await.ok().flatten().is_some_and(|k| !k.is_empty());
      providers.push(ProviderView { provider, has_key });
    }
    // What "automatic" resolves to, from the same rule the agent applies (keyed sources only)
    let fast_model_auto = {
      let keyed: Vec<&str> = providers.iter().filter(|p| p.has_key).map(|p| p.provider.id.as_str()).collect();
      file.auto_fast_model(&catalog, |p| keyed.contains(&p.id.as_str())).map(|(p, m)| model_pick(&p.id, &m.id))
    };
    // Which search backends hold a key; the page shows "saved" without ever receiving one
    let mut web_keys = vec![];
    for backend in WEB_SEARCH_BACKENDS.into_iter().skip(1) {
      if self.vault.get(&web_secret_key(backend)).await.ok().flatten().is_some_and(|k| !k.is_empty()) {
        web_keys.push(backend.to_owned());
      }
    }
    let scratch_place = file.scratch_place_of().to_owned();
    let decision_keys = crate::decision::saved_keys(file.decision_model.as_ref(), &self.vault).await;
    ProvidersView { providers, decision_model: file.decision_model, decision_keys, error: self.vault.error(), approval: file.approval, raw_mode: file.raw_mode == Some(true), scratch_folder_off: file.scratch_folder == Some(false), scratch_place, fast_model: file.fast_model, fast_model_auto, web_search: file.web_search, web_search_via: file.web_search_via, web_keys, compaction: file.compaction, raw_system_prompt: file.raw_system_prompt, ..tables() }
  }

  /// The key a probe uses: one typed into the form, else the stored key of the source with that id
  async fn key_for(&self, provider: &Provider, typed: Option<String>) -> Option<String> {
    if let Some(k) = typed.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()) {
      return Some(k);
    }
    if provider.id.is_empty() {
      return None;
    }
    self.vault.get(&provider_secret_key(&provider.id)).await.ok().flatten().filter(|k| !k.is_empty())
  }

  /// Answer one of the settings page's network questions; nothing is written
  pub async fn probe(&self, probe: ProviderProbe) -> ProbeOutcome {
    let catalog = crate::model_catalog::current();
    let failed = |e: String| ProbeOutcome::Failed { error: e };
    let blocking = |f: Box<dyn FnOnce() -> ProbeOutcome + Send>| async move { tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| failed(e.to_string())) };
    match probe {
      ProviderProbe::DecisionTest => {
        let Some(home) = self.file.parent() else { return failed("decision: Misconfigured".into()) };
        let req = acpira_shared::decision::DecisionRequest {state: "Connectivity test".into(), questions: [("test".into(), "Is this a connectivity test?".into())].into(), timeout_ms: None};
        let at = std::time::Instant::now();
        match crate::decision::run(home, req, None).await {
          Ok(_) => ProbeOutcome::Test { ms: at.elapsed().as_millis() as u64, text: "OK".into() }, Err(e) => failed(e.to_string()),
        }
      }
      ProviderProbe::DecisionModels => {
        let Ok(file) = self.read().await else { return ProbeOutcome::DecisionModels { models: vec![] } };
        let mut tasks = vec![];
        for p in file.providers.into_iter().filter(|p| p.enabled && !p.extra.contains_key(SYNCED_FROM_FIELD)) {
          let key = self.key_for(&p, None).await;
          if key.is_none() && !is_loopback_url(&p.base_url) {
            continue;
          }
          tasks.push(tokio::task::spawn_blocking(move || discover::decision_models(&decision_probe_http(), &normalized(p), key.as_deref()).unwrap_or_default()));
        }
        let mut models = vec![];
        for task in tasks {
          if let Ok(found) = task.await {
            models.extend(found);
          }
        }
        ProbeOutcome::DecisionModels { models }
      }
      ProviderProbe::Models { provider, key } => {
        let key = self.key_for(&provider, key).await;
        blocking(Box::new(move || match discover::discover(&http(), &normalized(provider), key.as_deref(), &catalog) {
          Ok(models) => ProbeOutcome::Models { models },
          Err(e) => failed(e.to_string()),
        }))
        .await
      }
      ProviderProbe::Check { provider, key } => {
        let key = self.key_for(&provider, key).await;
        blocking(Box::new(move || match discover::check(&http(), &normalized(provider), key.as_deref()) {
          Ok(count) => ProbeOutcome::Check { count },
          Err(e) => failed(e.to_string()),
        }))
        .await
      }
      ProviderProbe::Test { provider, model, key } => {
        let key = self.key_for(&provider, key).await;
        match discover::test(http(), &normalized(provider), &model, key.as_deref()).await {
          Ok(t) => ProbeOutcome::Test { ms: t.ms, text: t.text },
          Err(e) => failed(e.to_string()),
        }
      }
      ProviderProbe::Local => {
        blocking(Box::new(move || ProbeOutcome::Local {
          servers: discover::probe_local(&catalog)
            .into_iter()
            .map(|s| LocalSource { preset: s.preset.into(), name: s.name.into(), base_url: s.base_url, models: s.models })
            .collect(),
        }))
        .await
      }
    }
  }

  pub async fn apply(&self, action: ProviderAction) -> Result<()> {
    let done = self.apply_action(action).await;
    // Told even after a failure: a save may have written the entry before its key was refused
    let hooks = self.on_change.read().clone();
    for f in hooks {
      f();
    }
    done
  }

  async fn apply_action(&self, action: ProviderAction) -> Result<()> {
    match action {
      ProviderAction::DecisionModel {config,keys} => with_file_lock(&self.file, || async {
        let mut file=self.read().await.map_err(|_| acpira_shared::decision::DecisionError::Misconfigured)?;
        crate::decision::update(&file, &config, &self.vault, &keys).await?;
        file.decision_model=Some(config);
        file.version=file.version.max(PROVIDERS_VERSION);
        write_atomic(&self.file,serde_json::to_string_pretty(&file)?.as_bytes(),None).await
      }).await,
      ProviderAction::Save { provider, key } => {
        let id = self.edit(|file| save(file, provider)).await?;
        // The host's own entry an older helper kept aside is replaced by this save, and its key with it
        let kept = acpira_shared::providers::kept_secret_key(&id);
        if self.vault.get(&kept).await?.is_some() {
          self.vault.delete(&kept).await?;
        }
        // The key follows the entry: a turn that already sees the new source finds its key a moment later at worst
        match key.as_deref().map(str::trim) {
          Some("") => self.vault.delete(&provider_secret_key(&id)).await?,
          Some(k) => self.vault.store(&provider_secret_key(&id), k).await?,
          None => {}
        }
        Ok(())
      }
      ProviderAction::Delete { id } => {
        self
          .edit(|file| {
            file.providers.retain(|p| p.id != id);
            unlink_decision_source(file, &id);
            // Search that went through this source goes back to DeepSeek's own API
            if file.web_search_via.as_deref() == Some(id.as_str()) {
              file.web_search_via = None;
            }
            Ok(())
          })
          .await?;
        self.vault.delete(&provider_secret_key(&id)).await
      }
      ProviderAction::Approval { level } => {
        if !APPROVAL_LEVELS.contains(&level.as_str()) {
          bail!("Unknown approval level: {level}");
        }
        self
          .edit(|file| {
            file.approval = Some(level);
            Ok(())
          })
          .await
      }
      ProviderAction::RawMode { on } => {
        self
          .edit(|file| {
            // Off is written as no entry, like the other defaults
            file.raw_mode = on.then_some(true);
            Ok(())
          })
          .await
      }
      ProviderAction::ScratchFolder { on } => {
        self
          .edit(|file| {
            // On is the default, written as no entry
            file.scratch_folder = (!on).then_some(false);
            Ok(())
          })
          .await
      }
      ProviderAction::ScratchPlace { place } => {
        if !SCRATCH_PLACES.contains(&place.as_str()) {
          bail!("Unknown scratch place: {place}");
        }
        self
          .edit(|file| {
            // Defaults (on, under the data root) are written as no entry
            file.scratch_folder = (place == "off").then_some(false);
            file.scratch_place = (place == "project").then(|| place.clone());
            Ok(())
          })
          .await
      }
      ProviderAction::FastModel { pick } => {
        let pick = pick.map(|p| p.trim().to_owned()).filter(|p| !p.is_empty());
        self
          .edit(|file| {
            // Only a model the agent could call, or off; a source edited away later falls back to the automatic pick
            if let Some(p) = pick.as_deref().filter(|p| *p != FAST_MODEL_OFF)
              && file.find(p).is_none()
            {
              bail!("Unknown model: {p}");
            }
            file.fast_model = pick;
            Ok(())
          })
          .await
      }
      ProviderAction::WebSearch { backend, key, via } => {
        if !WEB_SEARCH_BACKENDS.contains(&backend.as_str()) {
          bail!("Unknown search backend: {backend}");
        }
        let via = via.map(|v| v.trim().to_owned());
        let default = backend == WEB_SEARCH_BACKENDS[0];
        // The key first: a turn that already sees the new backend finds its key with it
        match key.as_deref().map(str::trim) {
          Some(_) if default => bail!("The default search backend takes no key"),
          Some("") => self.vault.delete(&web_secret_key(&backend)).await?,
          Some(k) => self.vault.store(&web_secret_key(&backend), k).await?,
          None => {}
        }
        self
          .edit(|file| {
            if let Some(via) = via {
              if !via.is_empty() && !file.providers.iter().any(|p| p.id == via) {
                bail!("No model source with id {via}");
              }
              file.web_search_via = (!via.is_empty()).then_some(via);
            }
            // The default is written as no entry, like an unset approval level
            file.web_search = (!default).then_some(backend);
            Ok(())
          })
          .await
      }
      ProviderAction::Compaction { strategy } => {
        if !COMPACTION_STRATEGIES.contains(&strategy.as_str()) {
          bail!("Unknown compaction strategy: {strategy}");
        }
        self
          .edit(|file| {
            // The default is written as no entry, like the search backend
            file.compaction = (strategy != COMPACTION_STRATEGIES[0]).then_some(strategy);
            Ok(())
          })
          .await
      }
      ProviderAction::RawSystemPrompt { text } => {
        // Kept as typed (a prompt may start or end with a deliberate line), but blank is no prompt at all
        let text = text.filter(|t| !t.trim().is_empty());
        self
          .edit(|file| {
            file.raw_system_prompt = text;
            Ok(())
          })
          .await
      }
    }
  }

  /// Read → change → write under the file's lock
  async fn edit<T>(&self, f: impl FnOnce(&mut ProvidersFile) -> Result<T>) -> Result<T> {
    with_file_lock(&self.file, || async {
      let mut file = self.read().await.map_err(|e| anyhow!(e))?;
      let out = f(&mut file)?;
      file.version = file.version.max(PROVIDERS_VERSION);
      if let Some(dir) = self.file.parent() {
        fs::create_dir_all(dir).await?;
      }
      write_atomic(&self.file, serde_json::to_string_pretty(&file)?.as_bytes(), None).await?;
      Ok(out)
    })
    .await
  }
}

/// The agent's table the page builds its model editor from
fn tables() -> ProvidersView {
  ProvidersView {
    families: acpira_agent::llm::family::names().into_iter().map(str::to_owned).collect(),
    ..Default::default()
  }
}

/// The engine's HTTP client for discovery: its proxy, a bounded wait (a test call answers in seconds)
fn http() -> ureq::Agent {
  crate::net_proxy::ureq_config(
    ureq::Agent::config_builder()
      .http_status_as_error(false)
      .timeout_connect(Some(std::time::Duration::from_secs(15)))
      .timeout_global(Some(std::time::Duration::from_secs(90)))
      .user_agent(format!("acpira/{}", acpira_shared::version::VERSION)),
  )
  .build()
  .into()
}

/// Short-timeout client for listing decision models across sources without stalling the Behavior tab
fn decision_probe_http() -> ureq::Agent {
  crate::net_proxy::ureq_config(
    ureq::Agent::config_builder()
      .http_status_as_error(false)
      .timeout_connect(Some(std::time::Duration::from_secs(3)))
      .timeout_global(Some(std::time::Duration::from_secs(5)))
      .user_agent(format!("acpira/{}", acpira_shared::version::VERSION)),
  )
  .build()
  .into()
}

fn is_loopback_url(raw: &str) -> bool {
  reqwest::Url::parse(raw).ok().and_then(|u| u.host_str().map(str::to_owned)).is_some_and(|h| matches!(h.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]"))
}

/// A form draft as the file would hold it (trimmed URL)
fn normalized(mut p: Provider) -> Provider {
  p.base_url = p.base_url.trim().trim_end_matches('/').to_owned();
  p
}

fn unlink_decision_source(file: &mut ProvidersFile, id: &str) {
  if let Some(c) = &mut file.decision_model {
    for slot in [&mut c.primary, &mut c.fallback] {
      if slot.as_ref().and_then(|e| e.via.as_deref()) == Some(id) { *slot = None; }
    }
  }
}

/// Validate and insert / replace one entry; returns its id
fn save(file: &mut ProvidersFile, mut p: Provider) -> Result<String> {
  // The page sends back what it was shown, `hasKey` included; that is not part of the file
  p.extra.remove("hasKey");
  // A source editable by a paired device must not silently retarget an authorized decision.
  if file.providers.iter().any(|old| old.id == p.id && old.base_url != p.base_url) { unlink_decision_source(file, &p.id); }
  // A source another machine brought here becomes this machine's own once edited here, so that machine's next push
  // leaves it alone (`remote/host_models.rs`)
  p.extra.remove(SYNCED_FROM_FIELD);
  p.id = p.id.trim().to_owned();
  p.name = p.name.trim().to_owned();
  p.base_url = p.base_url.trim().trim_end_matches('/').to_owned();
  if p.id.contains('/') {
    bail!("A source id cannot contain \"/\"");
  }
  if !(p.base_url.starts_with("http://") || p.base_url.starts_with("https://")) {
    bail!("The base URL must start with http:// or https://");
  }
  let mut seen = std::collections::HashSet::new();
  p.models.retain_mut(|m| {
    m.id = m.id.trim().to_owned();
    !m.id.is_empty() && seen.insert(m.id.clone())
  });
  if p.id.is_empty() {
    p.id = unique_id(file, &p);
  }
  let id = p.id.clone();
  match file.providers.iter_mut().find(|e| e.id == id) {
    Some(slot) => *slot = p,
    None => file.providers.push(p),
  }
  Ok(id)
}

/// A readable id from the name (else the URL's host), made unique among the file's sources
fn unique_id(file: &ProvidersFile, p: &Provider) -> String {
  let host = p.base_url.split("://").nth(1).and_then(|r| r.split(['/', ':']).next()).unwrap_or("");
  let from = if p.name.is_empty() { host } else { &p.name };
  let mut base = String::new();
  for c in from.chars().flat_map(char::to_lowercase) {
    if c.is_ascii_alphanumeric() {
      base.push(c);
    } else if !base.ends_with('-') {
      base.push('-');
    }
  }
  let base = base.trim_matches('-');
  let base = if base.is_empty() { "source" } else { base };
  let taken = |id: &str| file.providers.iter().any(|e| e.id == id);
  if !taken(base) {
    return base.to_owned();
  }
  // The list is finite, so some suffix is free
  let mut n = 2;
  loop {
    let id = format!("{base}-{n}");
    if !taken(&id) {
      return id;
    }
    n += 1;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_shared::providers::ProviderModel;
  use serde_json::json;

  fn store(dir: &Path) -> ProviderStore {
    ProviderStore::new(dir, Arc::new(FileVault::new(dir.join("secrets.json"), Arc::new(|_| {}))))
  }

  fn draft(name: &str, url: &str, models: &[&str]) -> Provider {
    let mut p: Provider = serde_json::from_value(json!({ "id": "", "name": name, "baseUrl": url })).unwrap();
    p.models = models.iter().map(|m| ProviderModel::new(*m)).collect();
    p
  }

  /// The settings dialog lights what the composer offers: a guessed or empty scale shows the catalogue's (kimi-k3 is in
  /// the built-in snapshot as low / high / max) marked as a guess, a saved one is shown as saved
  #[tokio::test]
  async fn the_view_shows_the_scale_the_agent_offers() {
    let dir = tempfile::tempdir().unwrap();
    let file = json!({ "providers": [{ "id": "gw", "baseUrl": "https://gw.test/v1", "models": [
      { "id": "k3-gw", "name": "Kimi K3", "efforts": ["low", "medium", "high"], "estimated": ["efforts"] },
      { "id": "kimi-k3" },
      { "id": "kimi-k3-saved", "name": "Kimi K3", "efforts": ["low", "medium", "high"], "effortsManual": true },
      { "id": "deepseek-v4.1-flash", "efforts": ["low", "medium", "high", "xhigh", "max"] },
      { "id": "kimi-k3-off", "name": "Kimi K3", "thinking": "off" },
      { "id": "claude-opus-5-5", "thinking": "off", "efforts": ["high", "ultra"] },
    ] }] });
    std::fs::write(dir.path().join(PROVIDERS_FILE), file.to_string()).unwrap();
    let v = store(dir.path()).view().await;
    let shown: Vec<_> = v.providers[0].provider.models.iter().map(|m| (m.efforts.join(" "), m.efforts_guessed())).collect();
    assert_eq!(shown, [
      ("low high max".to_owned(), true),
      ("low high max".to_owned(), true),
      ("low medium high".to_owned(), false),
      ("low high max".to_owned(), false),
      (String::new(), false),
      ("high".to_owned(), false),
    ]);
  }

  /// Guessed image input follows the current catalogue in the settings view too, while an explicit text-only choice stays
  #[tokio::test]
  async fn the_view_fills_guessed_image_input_from_the_catalogue() {
    let dir = tempfile::tempdir().unwrap();
    let file = json!({ "providers": [{ "id": "gw", "baseUrl": "https://gw.test/v1", "models": [
      { "id": "kimi-k3", "input": ["text"], "estimated": ["input"] },
      { "id": "kimi-k3-saved", "name": "Kimi K3", "input": ["text"] },
      { "id": "o3-mini", "input": ["text", "image"], "estimated": ["input"] },
    ] }] });
    std::fs::write(dir.path().join(PROVIDERS_FILE), file.to_string()).unwrap();
    let v = store(dir.path()).view().await;
    let shown: Vec<_> = v.providers[0].provider.models.iter().map(|m| (m.takes_images(), m.input_guessed())).collect();
    assert_eq!(shown, [(true, true), (false, false), (false, true)]);
  }

  #[tokio::test]
  async fn save_makes_an_id_stores_the_key_apart_and_delete_removes_both() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(dir.path());
    let save = |p, key: Option<&str>| s.apply(ProviderAction::Save { provider: p, key: key.map(str::to_owned) });
    save(draft("DeepSeek", "https://api.deepseek.com/v1/", &[" deepseek-chat ", "", "deepseek-chat"]), Some("sk-1")).await.unwrap();
    save(draft("DeepSeek", "https://x.test", &["m"]), None).await.unwrap();
    let v = s.view().await;
    let ids: Vec<_> = v.providers.iter().map(|p| (p.provider.id.as_str(), p.has_key)).collect();
    assert_eq!(ids, [("deepseek", true), ("deepseek-2", false)]);
    let first = &v.providers[0].provider;
    assert_eq!(first.base_url, "https://api.deepseek.com/v1");
    assert_eq!(first.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["deepseek-chat"]);
    let raw = std::fs::read_to_string(dir.path().join(PROVIDERS_FILE)).unwrap();
    assert!(!raw.contains("sk-1") && !raw.contains("hasKey"), "{raw}");

    // Saving what the page was shown (hasKey included) replaces the entry and keeps the key
    let mut shown = serde_json::to_value(&v.providers[0]).unwrap();
    shown["name"] = json!("DS");
    // One another machine brought becomes this machine's own once edited here
    shown["syncedFrom"] = json!({ "machine": "mac", "name": "Mac" });
    save(serde_json::from_value(shown).unwrap(), None).await.unwrap();
    let v = s.view().await;
    assert_eq!((v.providers[0].provider.name.as_str(), v.providers[0].has_key, v.providers.len()), ("DS", true, 2));
    assert!(!v.providers[0].provider.extra.contains_key(SYNCED_FROM_FIELD));

    s.apply(ProviderAction::Delete { id: "deepseek".into() }).await.unwrap();
    assert_eq!(s.view().await.providers.len(), 1);
    let secrets = std::fs::read_to_string(dir.path().join("secrets.json")).unwrap();
    assert!(!secrets.contains("sk-1"));

    // The approval level is the agent's own setting in the same file; an unknown level is refused
    assert_eq!(s.view().await.approval, None);
    s.apply(ProviderAction::Approval { level: "full".into() }).await.unwrap();
    assert!(s.apply(ProviderAction::Approval { level: "yolo".into() }).await.is_err());
    let v = s.view().await;
    assert_eq!((v.approval.as_deref(), v.providers.len()), (Some("full"), 1));

    // So is the fast model: only a usable pick is taken, and none turns it off
    assert!(s.apply(ProviderAction::FastModel { pick: Some("deepseek-2/gone".into()) }).await.is_err());
    s.apply(ProviderAction::FastModel { pick: Some("deepseek-2/m".into()) }).await.unwrap();
    assert_eq!(s.view().await.fast_model.as_deref(), Some("deepseek-2/m"));
    s.apply(ProviderAction::FastModel { pick: None }).await.unwrap();
    assert_eq!(s.view().await.fast_model, None);

    // The compaction strategy: chunk is written, the default summary is no entry, anything else is refused
    let compaction = |strategy: &str| s.apply(ProviderAction::Compaction { strategy: strategy.into() });
    assert!(compaction("slices").await.is_err());
    compaction("chunk").await.unwrap();
    assert_eq!(s.view().await.compaction.as_deref(), Some("chunk"));
    compaction("summary").await.unwrap();
    assert_eq!(s.view().await.compaction, None);

    // Where temp files go: the data root by default, written as no entry; off wins over a place
    assert_eq!(s.view().await.scratch_place, "data");
    let scratch = |place: &str| s.apply(ProviderAction::ScratchPlace { place: place.into() });
    assert!(scratch("desktop").await.is_err());
    scratch("project").await.unwrap();
    assert_eq!(s.view().await.scratch_place, "project");
    scratch("off").await.unwrap();
    let v = s.view().await;
    assert!(v.scratch_folder_off && v.scratch_place == "off");
    scratch("data").await.unwrap();
    assert!(!std::fs::read_to_string(dir.path().join(PROVIDERS_FILE)).unwrap().contains("scratch"));
    assert!(!std::fs::read_to_string(dir.path().join(PROVIDERS_FILE)).unwrap().contains("compaction"));

    // The search backend: its key goes to the vault under its own prefix, the view only says one is stored, and
    // switching back to the default keeps the key for the next switch
    let web = |backend: &str, key: Option<&str>| s.apply(ProviderAction::WebSearch { backend: backend.into(), key: key.map(str::to_owned), via: None });
    assert!(web("google", None).await.is_err());
    assert!(web("default", Some("k")).await.is_err());
    web("jina", Some(" jina_123 ")).await.unwrap();
    let v = s.view().await;
    assert_eq!((v.web_search.as_deref(), v.web_keys.as_slice()), (Some("jina"), ["jina".to_owned()].as_slice()));
    let secrets: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("secrets.json")).unwrap()).unwrap();
    assert_eq!(secrets["acpira.web.jina"], "jina_123");
    assert!(!serde_json::to_string(&v).unwrap().contains("jina_123"));
    web("default", None).await.unwrap();
    let v = s.view().await;
    assert_eq!((v.web_search, v.web_keys.len()), (None, 1));
    assert!(!std::fs::read_to_string(dir.path().join(PROVIDERS_FILE)).unwrap().contains("webSearch"));
    web("jina", Some("")).await.unwrap();
    assert!(s.view().await.web_keys.is_empty());

    // DeepSeek through a model source: the source must exist, picking another backend keeps it, and deleting the
    // source drops it
    let via = |v: &str| s.apply(ProviderAction::WebSearch { backend: "deepseek".into(), key: None, via: Some(v.into()) });
    assert!(via("nowhere").await.is_err());
    s.apply(ProviderAction::Save { provider: draft("gw", "https://gw.test/v1", &["m"]), key: Some("sk-gw".into()) }).await.unwrap();
    via("gw").await.unwrap();
    let v = s.view().await;
    assert_eq!((v.web_search.as_deref(), v.web_search_via.as_deref()), (Some("deepseek"), Some("gw")));
    web("jina", None).await.unwrap();
    assert_eq!(s.view().await.web_search_via.as_deref(), Some("gw"));
    s.apply(ProviderAction::Delete { id: "gw".into() }).await.unwrap();
    assert_eq!(s.view().await.web_search_via, None);
    via("").await.unwrap();
    assert_eq!(s.view().await.web_search_via, None);
  }

  #[tokio::test]
  async fn a_bad_url_is_refused_and_a_broken_file_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(dir.path());
    let e = s.apply(ProviderAction::Save { provider: draft("x", "api.test", &[]), key: None }).await.unwrap_err();
    assert!(e.to_string().contains("http"));
    std::fs::write(dir.path().join(PROVIDERS_FILE), "{ not json").unwrap();
    assert!(s.view().await.error.is_some());
    assert!(s.apply(ProviderAction::Delete { id: "x".into() }).await.is_err());
    assert_eq!(std::fs::read_to_string(dir.path().join(PROVIDERS_FILE)).unwrap(), "{ not json");
  }

  #[tokio::test]
  async fn corrupt_secrets_surfaces_in_view_and_recovers_on_key_save() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(dir.path());
    s.apply(ProviderAction::Save { provider: draft("Asgard", "https://gw.test/v1", &["m"]), key: Some("sk-old".into()) }).await.unwrap();
    // Simulate a crash leaving zeroed / truncated bytes in secrets.json
    std::fs::write(dir.path().join("secrets.json"), "\0\0\0").unwrap();
    let broken = s.view().await;
    assert_eq!(broken.providers.len(), 1);
    assert!(!broken.providers[0].has_key);
    assert!(broken.error.as_deref().is_some_and(|e| e.contains("secrets.json")));

    // Saving a new key archives the corrupt file and restores the source
    let saved = broken.providers[0].provider.clone();
    s.apply(ProviderAction::Save { provider: saved, key: Some("sk-new".into()) }).await.unwrap();
    let fixed = s.view().await;
    assert_eq!(fixed.error, None);
    assert!(fixed.providers[0].has_key);
    assert_eq!(s.vault.get(&provider_secret_key("asgard")).await.unwrap().as_deref(), Some("sk-new"));
    let archived = std::fs::read_dir(dir.path())
      .unwrap()
      .filter_map(Result::ok)
      .any(|e| e.file_name().to_string_lossy().starts_with("secrets.json.corrupt-"));
    assert!(archived);
  }
}
