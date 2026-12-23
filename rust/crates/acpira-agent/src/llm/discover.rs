//! Model discovery for the settings page, called by the host: list a source's models, check that its address and key
//! work, test one model with a real call, and find local servers. Metadata is filled in three tiers: what the endpoint
//! reports, else the built-in catalogue (matched by normalized id), else conservative defaults. Every value not
//! reported by the endpoint is named in `estimated`, which the page shows as "unconfirmed" and the turn loop never
//! sends as a limit. All calls block; the host runs them on its blocking pool with its own proxy-aware agent

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use acpira_shared::model_catalog::Catalog;
use acpira_shared::providers::{ApiFormat, EFFORTS_FIELD, INPUT_FIELD, Provider, ProviderModel, Thinking};

use super::family::ThinkingParam;
use super::{Endpoint, Event, Item, LlmError, Part, Request, StopReason, Usage, error_message};

/// The context window assumed when neither the endpoint nor the catalogue knows one: small enough that a real window
/// is rarely overstated (an overstated one overflows before anything trims the history)
pub const DEFAULT_CONTEXT: u64 = 128_000;

/// Anthropic lists models in pages
const MAX_PAGES: usize = 20;

/// What the endpoint said about one model; None where it said nothing
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listed {
  pub id: String,
  pub name: Option<String>,
  pub context: Option<u64>,
  pub output: Option<u64>,
  pub images: Option<bool>,
  pub tools: Option<bool>,
  pub reasoning: Option<bool>,
  /// The effort levels the endpoint lists for the model, in its order and spelling
  pub efforts: Option<Vec<String>>,
  /// Whether `service_tiers` on the entry named a fast / priority tier; None when the entry had no `service_tiers` list
  pub fast: Option<bool>,
  /// Whether `service_tiers` on the entry named an `ultrafast` tier; None when the entry had no `service_tiers` list
  pub ultrafast: Option<bool>,
  /// An embedding / speech / image model: no use as a chat model
  pub not_chat: bool,
}

/// The `/models` URL of a source; None for a full endpoint URL it cannot be derived from
pub fn models_url(provider: &Provider) -> Option<String> {
  let url = provider.base_url.trim().trim_end_matches('/');
  if url.is_empty() {
    return None;
  }
  if !provider.full_url {
    return Some(format!("{url}/models"));
  }
  ["/chat/completions", "/responses", "/messages"].iter().find_map(|s| url.strip_suffix(s)).map(|root| format!("{root}/models"))
}

/// Request headers for a GET in the source's format: its auth, its version header, its own extra headers last
fn headers(provider: &Provider, url: &str, api_key: Option<&str>) -> Vec<(String, String)> {
  let mut out: Vec<(String, String)> = vec![("accept".into(), "application/json".into())];
  if provider.api_format() == Some(ApiFormat::Anthropic) {
    out.push(("anthropic-version".into(), super::anthropic::VERSION.into()));
    if let Some(key) = api_key {
      out.push(("x-api-key".into(), key.into()));
      if !url.contains("api.anthropic.com") {
        out.push(("authorization".into(), format!("Bearer {key}")));
      }
    }
  } else if let Some(key) = api_key {
    out.push(("authorization".into(), format!("Bearer {key}")));
  }
  for (k, v) in &provider.headers {
    out.retain(|(name, _)| !name.eq_ignore_ascii_case(k));
    out.push((k.clone(), v.clone()));
  }
  out
}

fn get(http: &ureq::Agent, url: &str, headers: &[(String, String)]) -> Result<Value, LlmError> {
  let mut call = http.get(url);
  for (k, v) in headers {
    call = call.header(k.as_str(), v.as_str());
  }
  read_json(call.call())
}

fn read_json(res: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, LlmError> {
  let mut res = res.map_err(|e| LlmError::Network(e.to_string()))?;
  let status = res.status().as_u16();
  let retry_after = super::retry_after(res.headers());
  let text = res.body_mut().with_config().limit(32 * 1024 * 1024).read_to_string().map_err(|e| LlmError::Network(e.to_string()))?;
  if !(200..300).contains(&status) {
    return Err(LlmError::Http { status, message: error_message(&text), retry_after });
  }
  serde_json::from_str(&text).map_err(|e| LlmError::Protocol(format!("the model list is not JSON: {e}")))
}

/// Every entry of the source's model list, following Anthropic's pages
pub fn list_raw(http: &ureq::Agent, provider: &Provider, api_key: Option<&str>) -> Result<Vec<Value>, LlmError> {
  let url = models_url(provider).ok_or_else(|| LlmError::Protocol("no model list URL can be derived from this endpoint URL".into()))?;
  let headers = headers(provider, &url, api_key);
  let anthropic = provider.api_format() == Some(ApiFormat::Anthropic);
  let mut out = vec![];
  let mut after: Option<String> = None;
  for _ in 0..MAX_PAGES {
    let page_url = match (&after, anthropic) {
      (Some(id), _) => format!("{url}?limit=1000&after_id={id}"),
      (None, true) => format!("{url}?limit=1000"),
      (None, false) => url.clone(),
    };
    let body = get(http, &page_url, &headers)?;
    let entries = entries(&body).ok_or_else(|| LlmError::Protocol("the answer has no model list (`data` or `models`)".into()))?;
    out.extend(entries.iter().cloned());
    after = body.get("last_id").and_then(Value::as_str).filter(|_| body.get("has_more") == Some(&Value::Bool(true))).map(str::to_owned);
    if after.is_none() {
      break;
    }
  }
  Ok(out)
}

/// `data` (OpenAI, Anthropic, LM Studio) or `models` (Gemini, Ollama's tags)
fn entries(body: &Value) -> Option<&Vec<Value>> {
  body.get("data").or_else(|| body.get("models")).and_then(Value::as_array)
}

fn uint(v: Option<&Value>) -> Option<u64> {
  let v = v?;
  v.as_u64().or_else(|| v.as_f64().filter(|f| *f >= 1.0).map(|f| f as u64)).or_else(|| v.as_str()?.trim().parse().ok()).filter(|n| *n > 0)
}

fn strings(v: Option<&Value>) -> Vec<String> {
  v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_lowercase).collect()
}

/// The endpoint tier: every field a known server reports about one model
pub fn parse_entry(e: &Value) -> Option<Listed> {
  // Gemini's native list names models `models/<id>`; Ollama's tags call the id `model` / `name`
  let id = e
    .get("id")
    .or_else(|| e.get("model"))
    .or_else(|| e.get("name"))
    .and_then(Value::as_str)
    .map(|s| s.strip_prefix("models/").unwrap_or(s).trim().to_owned())
    .filter(|s| !s.is_empty())?;
  let first = |paths: &[&str]| paths.iter().find_map(|p| uint(e.pointer(p)));
  let context = first(&[
    "/context_length",
    "/context_window",
    "/max_context_length",
    "/max_model_len",
    "/max_input_tokens",
    "/inputTokenLimit",
    "/top_provider/context_length",
    // OpenAI-compatible gateways that spell the listing their own way (camelCase, `limit`, a `capabilities` object)
    "/contextLength",
    "/contextWindowTokens",
    "/limit/context",
    "/capabilities/context_length",
  ]);
  // LM Studio reports what the loaded instance was given, which is the real window, ahead of the model's maximum
  let context = uint(e.get("loaded_context_length")).or(context);
  let output = first(&[
    "/top_provider/max_completion_tokens",
    "/max_completion_tokens",
    "/max_output_tokens",
    "/outputTokenLimit",
    "/max_tokens",
    "/maxOutputTokens",
    "/limit/output",
    "/capabilities/max_output_tokens",
  ]);
  let modalities: Vec<String> = [
    strings(e.pointer("/architecture/input_modalities")),
    strings(e.pointer("/modalities/input")),
    strings(e.pointer("/capabilities/input_modalities")),
    strings(e.get("input_modalities")),
  ]
  .concat();
  let params = strings(e.get("supported_parameters"));
  let caps = strings(e.get("capabilities"));
  let kind = e.get("type").and_then(Value::as_str).unwrap_or("");
  let vision_flagged = [
    "/vision",
    "/supportsVision",
    "/supports_vision",
    "/supportsImageInput",
    "/supports_image_input",
    "/capabilities/vision",
    "/capabilities/supports_vision",
    "/capabilities/supportsVision",
    "/capabilities/vision/supported",
    "/capabilities/supports/vision",
    "/capabilities/image_input",
  ]
  .iter()
  .any(|p| e.pointer(p) == Some(&Value::Bool(true)));
  let images = if !modalities.is_empty() {
    Some(modalities.iter().any(|m| m == "image"))
  } else if kind == "vlm" || vision_flagged || caps.iter().any(|c| c == "vision") {
    Some(true)
  } else {
    None
  };
  let tools = if !params.is_empty() {
    Some(params.iter().any(|p| p == "tools"))
  } else if caps.iter().any(|c| c == "tool_use" || c == "tools") {
    Some(true)
  } else {
    None
  };
  // Besides OpenRouter's parameters and Ollama's capabilities, gateways flag a reasoning model with a boolean: `reasoning`
  // (models.dev's name), `supportsReasoning` / `supportsThinking`, `capabilities.supports_reasoning`, or New API's
  // `settings.extendParams`
  let extend = strings(e.pointer("/settings/extendParams"));
  let flagged = ["/reasoning", "/supportsReasoning", "/supportsThinking", "/capabilities/supports_reasoning", "/capabilities/reasoning/supported"]
    .iter()
    .any(|p| e.pointer(p) == Some(&Value::Bool(true)))
    || extend
      .iter()
      .any(|p| matches!(p.as_str(), "enablereasoning" | "enableadaptivethinking" | "reasoningbudgettoken" | "opus47effort" | "thinkinglevel"));
  let efforts = listed_efforts(e);
  // OpenAI's `service_tier` naming, as gateways list it: each element is a string ("priority", "fast", "ultrafast") or
  // an object ({ "id": "priority", "name": "Fast" })
  let tier = |v: &Value| v.as_str().or_else(|| v.get("id").and_then(Value::as_str)).map(|s| s.trim().to_lowercase());
  let tiers: Option<Vec<String>> = e.get("service_tiers").and_then(Value::as_array).map(|a| a.iter().filter_map(tier).collect());
  let fast = tiers.as_ref().map(|t| t.iter().any(|s| matches!(s.as_str(), "priority" | "fast")));
  let ultrafast = tiers.as_ref().map(|t| t.iter().any(|s| s == "ultrafast"));
  let reasoning = if flagged || efforts.is_some() || params.iter().any(|p| p == "reasoning" || p == "include_reasoning") || caps.iter().any(|c| c == "thinking") {
    Some(true)
  } else {
    None
  };
  let methods = strings(e.get("supportedGenerationMethods"));
  let api_types = strings(e.get("api_types"));
  let decision_only = !api_types.is_empty() && api_types.iter().all(|t| matches!(t.as_str(), "systemone" | "decisions" | "gemini-decisions"));
  let lower = id.to_lowercase();
  let not_chat = kind == "embeddings"
    || kind == "embedding"
    || decision_only
    || (!methods.is_empty() && !methods.iter().any(|m| m == "generatecontent"))
    || (caps.iter().any(|c| c == "embedding") && !caps.iter().any(|c| c == "completion"))
    || ["embed", "whisper", "tts", "dall-e", "moderation", "rerank"].iter().any(|w| lower.contains(w));
  let name = ["/display_name", "/displayName", "/name"]
    .iter()
    .filter_map(|p| e.pointer(p).and_then(Value::as_str))
    .map(|n| n.strip_prefix("models/").unwrap_or(n).trim())
    .find(|n| !n.is_empty() && *n != id)
    .map(str::to_owned);
  Some(Listed { id, name, context, output, images, tools, reasoning, efforts, fast, ultrafast, not_chat })
}

/// The effort levels a listing reports, where gateways put them: `capabilities.reasoning.effort` (a list of levels),
/// Codex's `supported_reasoning_levels` (`{ effort, description }` objects, or plain levels), or New API's
/// `settings.extendParams` (`opus47Effort` expands the 5-level Claude scale). None when none lists one
fn listed_efforts(e: &Value) -> Option<Vec<String>> {
  let level = |v: &Value| v.as_str().or_else(|| v.get("effort").and_then(Value::as_str)).map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
  let mut out = ["/capabilities/reasoning/effort", "/supported_reasoning_levels"]
    .iter()
    .find_map(|p| {
      let mut list: Vec<String> = vec![];
      for l in e.pointer(p)?.as_array()?.iter().filter_map(level) {
        if !list.contains(&l) {
          list.push(l);
        }
      }
      (!list.is_empty()).then_some(list)
    })
    .unwrap_or_default();
  if strings(e.pointer("/settings/extendParams")).iter().any(|p| p == "opus47effort") {
    for l in CLAUDE_EFFORTS {
      if !out.iter().any(|x| x == l) {
        out.push(l.to_owned());
      }
    }
  }
  (!out.is_empty()).then_some(out)
}

/// The catalogue and default tiers over what the endpoint said
pub fn complete(listed: &Listed, catalog: &Catalog) -> ProviderModel {
  let mut m = ProviderModel::new(listed.id.clone());
  m.name = listed.name.clone();
  // By id, then by the listed name: a gateway's own id (`k3.1-pro`) still finds the vendor's entry
  let entry = catalog.lookup(&listed.id, listed.name.as_deref());
  let mut estimated: Vec<&str> = vec![];
  m.context = listed.context.or_else(|| {
    estimated.push("context");
    Some(entry.and_then(|c| c.context).unwrap_or(DEFAULT_CONTEXT))
  });
  m.output = listed.output.or_else(|| {
    let o = entry.and_then(|c| c.output);
    if o.is_some() {
      estimated.push("output");
    }
    o
  });
  let images = listed.images.unwrap_or_else(|| {
    estimated.push(INPUT_FIELD);
    entry.is_some_and(|c| c.images)
  });
  if images {
    m.input.push("image".into());
  }
  if let Some(levels) = &listed.efforts {
    m.efforts.clone_from(levels);
    // Some gateways fill the generic three levels even on adaptive Claude routes.
    if levels.as_slice() == DEFAULT_EFFORTS && entry.is_some_and(|c| c.provider == "anthropic" && c.reasoning && c.efforts.len() > levels.len()) {
      estimated.push(EFFORTS_FIELD);
    }
  }
  if m.name.is_none() {
    m.name = entry.map(|c| c.name.clone()).filter(|n| n != &listed.id);
  }
  m.fast_listed = listed.fast;
  m.ultrafast_listed = listed.ultrafast;
  m.estimated = estimated.into_iter().map(str::to_owned).collect();
  m.refresh_efforts(catalog);
  m
}

/// The levels a reasoning model gets when the endpoint says it reasons but the catalogue has none for it (a model newer
/// than the catalogue): the three every `reasoning.effort` / `reasoning_effort` takes, or the five adaptive Claude takes
pub const DEFAULT_EFFORTS: [&str; 3] = ["low", "medium", "high"];
pub const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// `complete`, then the default levels for a model the endpoint flags as reasoning and nothing gives levels for, where
/// the family documents a level: always on Responses and Anthropic Messages, on Chat only for a family whose own
/// thinking switch takes one (a guessed scale is not offered to Kimi, MiniMax and Qwen on Chat, whose older models
/// take none). Without levels a model's thinking stays `auto` and no request turns it on, so a new reasoning model
/// would never think
pub fn complete_for(provider: &Provider, listed: &Listed, catalog: &Catalog) -> ProviderModel {
  let mut m = complete(listed, catalog);
  if listed.reasoning == Some(true) && listed.efforts.is_none() && m.efforts.is_empty()
    && !catalog.lookup(&m.id, m.name.as_deref()).is_some_and(|c| c.toggle)
  {
    let family = super::family::resolve(provider, &m);
    let takes_level = matches!(provider.api_format(), Some(ApiFormat::OpenaiResponses | ApiFormat::Anthropic))
      || matches!(family.thinking, ThinkingParam::ReasoningEffort | ThinkingParam::ThinkingType | ThinkingParam::OpenRouter);
    if takes_level {
      m.efforts = if family.name == "claude" {
        CLAUDE_EFFORTS.map(str::to_owned).to_vec()
      } else {
        DEFAULT_EFFORTS.map(str::to_owned).to_vec()
      };
      m.estimated.push(EFFORTS_FIELD.into());
    }
  }
  m
}

/// The source's chat models with their metadata, sorted by id
pub fn discover(http: &ureq::Agent, provider: &Provider, api_key: Option<&str>, catalog: &Catalog) -> Result<Vec<ProviderModel>, LlmError> {
  let local = local_kind(provider);
  // LM Studio's own list carries context lengths and model types; its OpenAI one only ids
  let raw = match local {
    Some(Local::LmStudio) => get(http, &format!("{}/api/v0/models", server_root(provider)), &[])
      .ok()
      .and_then(|b| entries(&b).cloned())
      .map(Ok)
      .unwrap_or_else(|| list_raw(http, provider, api_key))?,
    _ => list_raw(http, provider, api_key)?,
  };
  let mut listed: Vec<Listed> = raw.iter().filter_map(parse_entry).filter(|l| !l.not_chat).collect();
  if local == Some(Local::Ollama) {
    for l in &mut listed {
      ollama_show(http, &server_root(provider), l);
    }
    listed.retain(|l| !l.not_chat);
  }
  listed.sort_by(|a, b| a.id.cmp(&b.id));
  // Fast / Ultra Fast are capabilities, not settings: a duplicate listing keeps the claim
  let merge_cap = |a: Option<bool>, b: Option<bool>| match (a, b) {
    (Some(true), _) | (_, Some(true)) => Some(true),
    (f, None) => f,
    (None, f) => f,
    _ => Some(false),
  };
  listed.dedup_by(|a, b| {
    if a.id == b.id {
      b.fast = merge_cap(a.fast, b.fast);
      b.ultrafast = merge_cap(a.ultrafast, b.ultrafast);
    }
    a.id == b.id
  });
  // Codex-style gateways list `service_tiers` only on the models they serve with a fast tier (plain OpenAI never lists
  // it at all), so an entry without the list means "not offered" once another entry in the same listing carries it
  if listed.iter().any(|l| l.fast.is_some() || l.ultrafast.is_some()) {
    for l in &mut listed {
      l.fast = Some(l.fast == Some(true));
      l.ultrafast = Some(l.ultrafast == Some(true));
    }
  }
  let mut models: Vec<ProviderModel> = listed.iter().map(|l| complete_for(provider, l, catalog)).collect();
  // Ollama reports the model's trained window, not the `num_ctx` it serves with: still an estimate
  if local == Some(Local::Ollama) {
    for m in &mut models {
      if !m.estimated.iter().any(|e| e == "context") {
        m.estimated.push("context".into());
      }
    }
  }
  Ok(models)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Local {
  Ollama,
  LmStudio,
}

fn local_kind(provider: &Provider) -> Option<Local> {
  match provider.preset.as_str() {
    "ollama" => return Some(Local::Ollama),
    "lmstudio" => return Some(Local::LmStudio),
    _ => {}
  }
  let url = provider.base_url.as_str();
  if url.contains(":11434") {
    Some(Local::Ollama)
  } else if url.contains(":1234") {
    Some(Local::LmStudio)
  } else {
    None
  }
}

/// The server root of an OpenAI-compatible local base URL (`http://127.0.0.1:11434/v1` → `http://127.0.0.1:11434`)
fn server_root(provider: &Provider) -> String {
  let url = provider.base_url.trim().trim_end_matches('/');
  url.strip_suffix("/v1").unwrap_or(url).to_owned()
}

/// Ollama's per-model details: the trained context length and the capability list
fn ollama_show(http: &ureq::Agent, root: &str, l: &mut Listed) {
  let res = http.post(&format!("{root}/api/show")).header("content-type", "application/json").send(json!({ "model": l.id }).to_string());
  let Ok(info) = read_json(res) else { return };
  apply_ollama_show(&info, l);
}

pub fn apply_ollama_show(info: &Value, l: &mut Listed) {
  if l.context.is_none() {
    l.context = info.get("model_info").and_then(Value::as_object).and_then(|m| m.iter().find(|(k, _)| k.ends_with(".context_length")).and_then(|(_, v)| uint(Some(v))));
  }
  let caps = strings(info.get("capabilities"));
  if !caps.is_empty() {
    l.images = Some(caps.iter().any(|c| c == "vision"));
    l.tools = Some(caps.iter().any(|c| c == "tools"));
    if caps.iter().any(|c| c == "thinking") {
      l.reasoning = Some(true);
    }
    if !caps.iter().any(|c| c == "completion") {
      l.not_chat = true;
    }
  }
}

/// A free check of the address and key: the model list answers. Returns how many models it lists
pub fn check(http: &ureq::Agent, provider: &Provider, api_key: Option<&str>) -> Result<usize, LlmError> {
  list_raw(http, provider, api_key).map(|l| l.len())
}

/// What a test call returned
#[derive(Debug, Clone, PartialEq)]
pub struct Tested {
  pub ms: u64,
  pub text: String,
  pub usage: Option<Usage>,
  pub stop: StopReason,
}

/// One real, tiny call to a model (it spends a few tokens): proves the model id, the format and the key together
pub async fn test(http: ureq::Agent, provider: &Provider, model: &ProviderModel, api_key: Option<&str>) -> Result<Tested, LlmError> {
  let endpoint = Endpoint::of(provider, model, api_key).ok_or_else(|| LlmError::Protocol(format!("the API format \"{}\" is not supported", provider.format)))?;
  let request = Request {
    model: model.id.clone(),
    system: String::new(),
    items: vec![Item::User(vec![Part::Text("Reply with the single word OK.".into())])],
    tools: vec![],
    // A few tokens rather than one: some servers refuse a limit below their minimum
    max_tokens: Some(16),
    output_limit: Some(16),
    sampling: Default::default(),
    thinking: Thinking::Off,
    effort: None,
    cache_key: None,
    fast: super::fast::SpeedTier::Standard,
  };
  let started = Instant::now();
  let mut rx = super::stream(http, endpoint, request);
  while let Some(ev) = rx.recv().await {
    if let Event::Done { reply, stop, usage } = ev? {
      return Ok(Tested { ms: started.elapsed().as_millis() as u64, text: reply.text, usage, stop });
    }
  }
  Err(LlmError::Protocol("the stream ended without a result".into()))
}

/// A model server running on this machine
#[derive(Debug, Clone, PartialEq)]
pub struct LocalServer {
  /// The preset id (`ollama`, `lmstudio`)
  pub preset: &'static str,
  pub name: &'static str,
  /// The OpenAI-compatible base URL to save
  pub base_url: String,
  pub models: Vec<ProviderModel>,
}

/// Look for Ollama (11434) and LM Studio (1234) on the loopback address. Direct connections with short timeouts: a
/// proxy must not see loopback traffic, and a closed port answers at once
pub fn probe_local(catalog: &Catalog) -> Vec<LocalServer> {
  let http: ureq::Agent = ureq::Agent::config_builder()
    .http_status_as_error(false)
    .proxy(None)
    .timeout_connect(Some(Duration::from_millis(500)))
    .timeout_global(Some(Duration::from_secs(10)))
    .build()
    .into();
  probe_at(&http, catalog, &[("ollama", "Ollama", "http://127.0.0.1:11434"), ("lmstudio", "LM Studio", "http://127.0.0.1:1234")])
}

/// `probe_local` against given roots (tests point it at a mock server)
pub fn probe_at(http: &ureq::Agent, catalog: &Catalog, servers: &[(&'static str, &'static str, &str)]) -> Vec<LocalServer> {
  let mut out = vec![];
  for &(preset, name, root) in servers {
    let base_url = format!("{root}/v1");
    let Ok(provider) = serde_json::from_value::<Provider>(json!({ "id": preset, "preset": preset, "baseUrl": base_url })) else { continue };
    if let Ok(models) = discover(http, &provider, None, catalog) {
      out.push(LocalServer { preset, name, base_url, models });
    }
  }
  out
}

/// Decision-capable entries declared in `api_types` (`systemone`, `decisions`, `gemini-decisions`).
/// Returns `(protocol, id, display_name, dedicated)` where `dedicated` means the model only serves decision APIs.
pub fn parse_decision_entry(e: &Value) -> Vec<(acpira_shared::decision::DecisionProtocol, String, Option<String>, bool)> {
  use acpira_shared::decision::DecisionProtocol as P;
  let api_types = strings(e.get("api_types"));
  if api_types.is_empty() {
    return vec![];
  }
  let mut protocols = vec![];
  if api_types.iter().any(|t| t == "systemone") {
    protocols.push(P::Systemone);
  }
  if api_types.iter().any(|t| matches!(t.as_str(), "decisions" | "gemini-decisions")) {
    protocols.push(P::GeminiDecisions);
  }
  if protocols.is_empty() {
    return vec![];
  }
  let Some(id) = e
    .get("id")
    .or_else(|| e.get("model"))
    .or_else(|| e.get("name"))
    .and_then(Value::as_str)
    .map(|s| s.strip_prefix("models/").unwrap_or(s).trim().to_owned())
    .filter(|s| !s.is_empty())
  else {
    return vec![];
  };
  let name = ["/display_name", "/displayName", "/name"]
    .iter()
    .filter_map(|p| e.pointer(p).and_then(Value::as_str))
    .map(|n| n.strip_prefix("models/").unwrap_or(n).trim())
    .find(|n| !n.is_empty() && *n != id)
    .map(str::to_owned);
  let dedicated = api_types.iter().all(|t| matches!(t.as_str(), "systemone" | "decisions" | "gemini-decisions"));
  protocols.into_iter().map(|p| (p, id.clone(), name.clone(), dedicated)).collect()
}

/// Decision-capable models advertised by one source's model list, dedicated decision models first
pub fn decision_models(http: &ureq::Agent, provider: &Provider, api_key: Option<&str>) -> Result<Vec<acpira_shared::decision::DecisionOption>, LlmError> {
  let raw = list_raw(http, provider, api_key)?;
  let mut found: Vec<_> = raw.iter().flat_map(parse_decision_entry).collect();
  found.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.1.cmp(&b.1)));
  found.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
  Ok(found
    .into_iter()
    .map(|(protocol, id, name, _)| acpira_shared::decision::DecisionOption { provider: provider.id.clone(), protocol, id, name })
    .collect())
}

#[cfg(test)]
mod decision_tests {
  use super::*;
  use acpira_shared::decision::DecisionProtocol as P;

  #[test]
  fn detects_decision_api_types_and_keeps_dedicated_models_out_of_chat() {
    let clef = json!({ "id": "clef-2", "name": "Clef 2", "api_types": ["systemone"] });
    let luna = json!({ "id": "gpt-6-luna", "displayName": "GPT-6 Luna", "api_types": ["chat_completions", "responses", "decisions"] });
    let plain = json!({ "id": "plain-chat", "api_types": ["chat_completions"] });

    assert!(parse_entry(&clef).unwrap().not_chat);
    assert!(!parse_entry(&luna).unwrap().not_chat);
    assert!(!parse_entry(&plain).unwrap().not_chat);

    assert_eq!(parse_decision_entry(&clef), vec![(P::Systemone, "clef-2".into(), Some("Clef 2".into()), true)]);
    assert_eq!(parse_decision_entry(&luna), vec![(P::GeminiDecisions, "gpt-6-luna".into(), Some("GPT-6 Luna".into()), false)]);
    assert!(parse_decision_entry(&plain).is_empty());
  }
}
