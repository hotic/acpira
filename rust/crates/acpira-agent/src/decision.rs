//! Bounded, non-streaming decision calls. The host resolves credentials and injects its proxy policy.
use std::borrow::Cow;
use std::time::{Instant, Duration};
use acpira_shared::decision::{DecisionError as E, DecisionProtocol as P, DecisionRequest, MAX_STATE, Scores};
use serde_json::{Value, json};

const STATE_OMITTED: &str = "\n…\n";

/// Keep both the start and the end of an oversized state within `MAX_STATE` bytes so a trailing user question after a
/// pasted log still reaches skill routing and prompt rules.
fn fit_state(state: &str) -> Cow<'_, str> {
  if state.len() <= MAX_STATE {
    return Cow::Borrowed(state);
  }
  let budget = MAX_STATE.saturating_sub(STATE_OMITTED.len());
  let head_end = state.floor_char_boundary(budget / 2);
  let tail_budget = budget.saturating_sub(head_end);
  let tail_start = state.ceil_char_boundary(state.len().saturating_sub(tail_budget)).max(head_end);
  let head = state.get(..head_end).unwrap_or_default();
  let tail = state.get(tail_start..).unwrap_or_default();
  Cow::Owned(format!("{head}{STATE_OMITTED}{tail}"))
}

// Do not derive Debug: a resolved endpoint contains a secret.
pub struct Endpoint { pub protocol: P, pub origin: String, pub model: String, pub key: String }
pub type HttpConfig = ureq::config::ConfigBuilder<ureq::typestate::AgentScope>;

pub fn decide(req: &DecisionRequest, primary: &Endpoint, fallback: Option<&Endpoint>, deadline: Instant, configure: impl Fn(HttpConfig) -> HttpConfig) -> Result<Scores, E> {
  req.validate()?;
  let left = deadline.saturating_duration_since(Instant::now());
  // Reserve part of a single logical budget for an explicitly configured second attempt.
  let first = if fallback.is_some() { Instant::now() + left / 2 } else { deadline };
  match (attempt(req, primary, first, &configure), fallback) {
    (Err(E::Transport | E::Timeout), Some(ep)) => attempt(req, ep, deadline, &configure),
    (result, _) => result,
  }
}

fn network(err: ureq::Error) -> E {
  match err {
    ureq::Error::Timeout(_) => E::Timeout,
    ureq::Error::Io(ref e) if e.kind() == std::io::ErrorKind::TimedOut => E::Timeout,
    ureq::Error::Io(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::ConnectProxyFailed(_) => E::Transport,
    _ => E::Protocol,
  }
}
fn attempt(req: &DecisionRequest, ep: &Endpoint, deadline: Instant, configure: &impl Fn(HttpConfig) -> HttpConfig) -> Result<Scores, E> {
  let state = fit_state(&req.state);
  let questions: serde_json::Map<_,_> = req.questions.iter().map(|(k,v)| (k.clone(),json!({"type":"noul","instructions":v}))).collect();
  let (path, header, auth, payload) = match ep.protocol {
    P::Systemone => ("/v1/systemone", "authorization", format!("Bearer {}", ep.key), json!({"model":ep.model,"state":state,"questions":questions})),
    P::GeminiDecisions => ("/v1beta/decisions", "x-goog-api-key", ep.key.clone(), json!({"model":ep.model,"input":[{"type":"text","text":state}],"questions":questions})),
  };
  let b = configure(ureq::Agent::config_builder());
  let t = deadline.checked_duration_since(Instant::now()).filter(|d| *d > Duration::ZERO).ok_or(E::Timeout)?;
  let http: ureq::Agent = b.max_redirects(0).http_status_as_error(false).timeout_global(Some(t)).timeout_connect(Some(t)).build().into();
  let mut r = http.post(format!("{}{path}", ep.origin)).header(header,auth).header("content-type","application/json").send(payload.to_string()).map_err(network)?;
  match r.status().as_u16() {
    200..=299 => {}, 401 | 403 => return Err(E::Unauthorized), 500..=599 => return Err(E::Transport), _ => return Err(E::Protocol),
  }
  let body = r.body_mut().with_config().limit(128 * 1024).read_to_vec().map_err(network)?;
  let value: Value = serde_json::from_slice(&body).map_err(|_| E::Protocol)?;
  let answers = value.get("answers").and_then(Value::as_object).ok_or(E::PartialResponse)?;
  req.questions.keys().map(|id| {
    let answer = answers.get(id).ok_or(E::PartialResponse)?;
    let score = ["noul", "probability", "score", "confidence"].iter().find_map(|k| answer.get(k)).and_then(Value::as_f64).filter(|n| (0.0..=1.0).contains(n)).ok_or(E::Protocol)?;
    Ok((id.clone(), score))
  }).collect()
}

#[cfg(test)]
mod tests;
