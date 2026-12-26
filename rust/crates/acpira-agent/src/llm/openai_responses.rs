//! OpenAI Responses, streamed: the format Codex speaks, and the one that carries a reasoning model's thinking from one
//! step to the next. Requests are stateless (`store: false`); each step's output items (encrypted reasoning, messages,
//! function calls) are kept as `Native` blocks and replayed unchanged to the same endpoint and model, so the model
//! does not reason its way back to where it was. For GPT-6.2+ models, the system prompt goes in a leading `developer`
//! message inside `input` rather than top-level `instructions` (OpenAI appends top-level `instructions` after `input`,
//! outside the prompt cache boundary, billing it uncached on every call); older models and third-party Responses
//! gateways keep top-level `instructions` for compatibility. Function tools go out with `strict: false` (Responses
//! defaults to strict schemas, which refuse optional parameters) and parallel calls on. Wire shapes checked against a
//! gateway serving gpt-6.1-sol, swe-2 and gemini-3.8-flash on 2026-10-11

use std::collections::BTreeMap;
use std::io::BufReader;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use acpira_shared::providers::Thinking;

use super::fast;
use super::sse::SseReader;
use super::{Endpoint, Event, Item, LlmError, Native, Part, Reply, Request, StopReason, ToolCall, Usage, error_message, retry_after};

/// What a replayed item must have come from: encrypted reasoning is only valid for the model that wrote it
pub fn origin(url: &str, model: &str) -> String {
  format!("{url} {model}")
}

/// Whether this model puts top-level `instructions` outside the prompt cache on Responses (GPT-6.2+), so reusable
/// system instructions must go in a leading `developer` message inside `input`. Older models and third-party Responses
/// gateways keep top-level `instructions` so endpoints that reject `developer` or require `instructions` stay working
fn uses_developer_system(model: &str) -> bool {
  fn digits(s: &str) -> Option<(u32, &str)> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    (n > 0).then(|| s.get(..n)?.parse::<u32>().ok().zip(s.get(n..))).flatten()
  }
  let bare = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
  let Some((_, rest)) = bare.split_once("gpt-") else { return false };
  let Some((major, after)) = digits(rest) else { return false };
  if major > 6 {
    return true;
  }
  if major < 6 {
    return false;
  }
  // Match `gpt-6.2`, `gpt-6-2`, `gpt-6.3-astra`, `gpt-6-3-sol`, etc. (not date stamps like `gpt-6-2026-10-01`)
  let Some(tail) = after.strip_prefix('.').or_else(|| after.strip_prefix('-')) else { return false };
  matches!(digits(tail), Some((minor, _)) if (2..100).contains(&minor))
}

/// The request body for the endpoint at `origin`
pub fn body(req: &Request, origin: &str) -> Value {
  let developer_system = uses_developer_system(&req.model);
  let mut input: Vec<Value> = vec![];
  if developer_system && !req.system.is_empty() {
    input.push(json!({ "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": req.system }] }));
  }
  let mut pending: Vec<Value> = vec![];
  for (i, item) in req.items.iter().enumerate() {
    match item {
      Item::User(parts) => input.push(json!({ "type": "message", "role": "user", "content": user_content(parts) })),
      Item::Assistant { text, tool_calls, native, .. } => match native.as_ref().filter(|n| n.origin == origin) {
        Some(n) => input.extend(n.blocks.iter().filter_map(replayable)),
        // Another endpoint's (or format's) message: its text and calls, without reasoning that cannot be verified
        None => {
          if !text.is_empty() {
            input.push(json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": text }] }));
          }
          for c in tool_calls {
            input.push(json!({ "type": "function_call", "call_id": c.id, "name": c.name, "arguments": c.arguments }));
          }
        }
      },
      Item::ToolResult { call_id, content, images, .. } => {
        input.push(json!({ "type": "function_call_output", "call_id": call_id, "output": if content.is_empty() { "(no output)" } else { content } }));
        if !images.is_empty() {
          pending.push(json!({ "type": "input_text", "text": super::images_label(call_id, images.len()) }));
          pending.extend(images.iter().map(|im| json!({ "type": "input_image", "image_url": format!("data:{};base64,{}", im.mime, im.data) })));
        }
        // Images go in a user message after the round's last output, as on Chat (gateways differ on images inside one)
        if !pending.is_empty() && !matches!(req.items.get(i + 1), Some(Item::ToolResult { .. })) {
          input.push(json!({ "type": "message", "role": "user", "content": std::mem::take(&mut pending) }));
        }
      }
    }
  }
  let mut body = Map::new();
  body.insert("model".into(), Value::from(req.model.as_str()));
  if !developer_system && !req.system.is_empty() {
    body.insert("instructions".into(), Value::from(req.system.as_str()));
  }
  body.insert("input".into(), Value::Array(input));
  if !req.tools.is_empty() {
    body.insert(
      "tools".into(),
      req
        .tools
        .iter()
        .map(|t| json!({ "type": "function", "name": t.name, "description": t.description, "parameters": t.parameters, "strict": false }))
        .collect(),
    );
    body.insert("tool_choice".into(), Value::from("auto"));
    body.insert("parallel_tool_calls".into(), Value::Bool(true));
  }
  match (req.thinking, req.effort.as_deref()) {
    (Thinking::Off, _) => {}
    (_, Some(e)) => {
      body.insert("reasoning".into(), json!({ "effort": e, "summary": "auto" }));
    }
    (Thinking::On, None) => {
      body.insert("reasoning".into(), json!({ "summary": "auto" }));
    }
    (Thinking::Auto, None) => {}
  }
  body.insert("store".into(), Value::Bool(false));
  body.insert("include".into(), json!(["reasoning.encrypted_content"]));
  if let Some(key) = &req.cache_key {
    body.insert("prompt_cache_key".into(), Value::from(key.as_str()));
  }
  body.insert("stream".into(), Value::Bool(true));
  if let Some(n) = req.max_tokens {
    body.insert("max_output_tokens".into(), Value::from(n));
  }
  if let Some(t) = req.sampling.temperature {
    body.insert("temperature".into(), Value::from(t));
  }
  if let Some(p) = req.sampling.top_p {
    body.insert("top_p".into(), Value::from(p));
  }
  match req.fast {
    fast::SpeedTier::Standard => {}
    fast::SpeedTier::Fast => {
      body.insert("service_tier".into(), Value::from(fast::OPENAI_TIER));
    }
    fast::SpeedTier::Ultrafast => {
      body.insert("service_tier".into(), Value::from(fast::OPENAI_ULTRAFAST_TIER));
    }
  }
  Value::Object(body)
}

fn user_content(parts: &[Part]) -> Value {
  parts
    .iter()
    .map(|p| match p {
      Part::Text(t) => json!({ "type": "input_text", "text": t }),
      Part::Image { mime, data } => json!({ "type": "input_image", "image_url": format!("data:{mime};base64,{data}") }),
    })
    .collect()
}

/// An output item as it may go back in `input`: stream bookkeeping (`status`, a gateway's `sequence_number`) is
/// dropped, and reasoning without its encrypted content is left out, since a stateless request cannot refer to it
fn replayable(item: &Value) -> Option<Value> {
  let mut item = item.as_object()?.clone();
  item.remove("status");
  item.remove("sequence_number");
  match item.get("type").and_then(Value::as_str)? {
    "reasoning" => item.get("encrypted_content").and_then(Value::as_str).filter(|c| !c.is_empty()).map(|_| ())?,
    "message" => {
      // Ids of earlier messages are only resolvable when the server stored them
      item.remove("id");
    }
    "function_call" => {
      item.remove("id");
    }
    _ => {}
  }
  Some(Value::Object(item))
}

/// Usage of a finished response; standard Responses `input_tokens` already counts cached tokens (read and written)
pub fn parse_usage(u: &Value) -> Usage {
  let n = |p: &str| u.pointer(p).and_then(Value::as_u64);
  let raw_input = n("/input_tokens").unwrap_or(0);
  let output = n("/output_tokens").unwrap_or(0);
  let details_read = n("/input_tokens_details/cached_tokens");
  let details_write = n("/input_tokens_details/cache_write_tokens").or_else(|| n("/input_tokens_details/cache_creation_tokens"));
  let anthropic_read = n("/cache_read_input_tokens");
  let anthropic_write = n("/cache_creation_input_tokens");
  let cache_read = details_read.or(anthropic_read).unwrap_or(0);
  let cache_write = details_write.or(anthropic_write).unwrap_or(0);
  // Gateways forwarding raw Anthropic usage on Responses leave cache counts out of `input_tokens`; fold them back in
  // only when Anthropic top-level keys are used and the numbers prove `input_tokens` excluded cache
  let cached = cache_read.saturating_add(cache_write);
  let from_anthropic = details_read.is_none() && details_write.is_none() && (anthropic_read.is_some() || anthropic_write.is_some());
  let total = n("/total_tokens");
  let input = if from_anthropic && cached > 0 && (raw_input < cached || total.is_some_and(|t| t == raw_input.saturating_add(cached).saturating_add(output))) {
    raw_input.saturating_add(cached)
  } else {
    raw_input
  };
  Usage { input, output, cache_read, cache_write, reasoning: n("/output_tokens_details/reasoning_tokens").unwrap_or(0) }
}

#[derive(Default)]
struct Call {
  call_id: String,
  name: String,
  arguments: String,
  announced: bool,
}

/// Folds stream events into events and the final reply
pub struct Assembler {
  origin: String,
  reply: Reply,
  /// Finished output items by output_index
  items: BTreeMap<u64, Value>,
  /// Function calls still streaming, by output_index
  calls: BTreeMap<u64, Call>,
  /// The summary part being streamed, so parts are separated by a blank line
  summary_part: Option<(u64, u64)>,
  usage: Option<Usage>,
  stop: Option<StopReason>,
}

impl Assembler {
  pub fn new(origin: String) -> Assembler {
    Assembler { origin, reply: Reply::default(), items: BTreeMap::new(), calls: BTreeMap::new(), summary_part: None, usage: None, stop: None }
  }

  pub fn event(&mut self, v: &Value, emit: &mut dyn FnMut(Event)) -> Result<(), LlmError> {
    let index = v.get("output_index").and_then(Value::as_u64).unwrap_or(0);
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
      "response.output_item.added" => {
        let item = &v["item"];
        if item["type"] == "function_call" {
          let call = self.calls.entry(index).or_default();
          call.call_id = item["call_id"].as_str().unwrap_or_default().to_owned();
          call.name = item["name"].as_str().unwrap_or_default().to_owned();
          if let Some(a) = item["arguments"].as_str() {
            call.arguments = a.to_owned();
          }
          if !call.name.is_empty() {
            call.announced = true;
            emit(Event::ToolCallStart { id: call.call_id.clone(), name: call.name.clone() });
            if !call.arguments.is_empty() {
              emit(Event::ToolCallArgs { id: call.call_id.clone(), piece: call.arguments.clone() });
            }
          }
        } else if item["type"] == "reasoning" {
          emit(Event::ReasoningStart);
        }
      }
      "response.function_call_arguments.delta" => {
        if let Some(d) = v["delta"].as_str() {
          let call = self.calls.entry(index).or_default();
          call.arguments.push_str(d);
          if call.announced && !d.is_empty() {
            emit(Event::ToolCallArgs { id: call.call_id.clone(), piece: d.to_owned() });
          }
        }
      }
      "response.function_call_arguments.done" => {
        if let Some(a) = v["arguments"].as_str() {
          self.calls.entry(index).or_default().arguments = a.to_owned();
        }
      }
      "response.output_text.delta" => {
        if let Some(d) = v["delta"].as_str().filter(|d| !d.is_empty()) {
          self.reply.text.push_str(d);
          emit(Event::Text(d.to_owned()));
        }
      }
      // Reasoning summaries (OpenAI) and raw reasoning text (open-weight models behind the same API)
      kind @ ("response.reasoning_summary_text.delta" | "response.reasoning_text.delta") => {
        if let Some(d) = v["delta"].as_str().filter(|d| !d.is_empty()) {
          let part = (index, v.get("summary_index").or_else(|| v.get("content_index")).and_then(Value::as_u64).unwrap_or(0));
          let sep = match self.summary_part {
            Some(p) if p != part && !self.reply.reasoning.is_empty() => "\n\n",
            _ => "",
          };
          self.summary_part = Some(part);
          let chunk = format!("{sep}{d}");
          self.reply.reasoning.push_str(&chunk);
          emit(if kind == "response.reasoning_text.delta" { Event::Reasoning(chunk) } else { Event::ReasoningSummary(chunk) });
        }
      }
      "response.output_item.done" => {
        self.finish_item(index, v["item"].clone(), emit);
      }
      kind @ ("response.completed" | "response.incomplete") => {
        let resp = &v["response"];
        // Items a server reported only here (no output_item.done), or a completed reasoning item that adds encrypted
        // content absent from its earlier done event
        for (i, item) in resp["output"].as_array().into_iter().flatten().enumerate() {
          let idx = i as u64;
          let upgrade_reasoning = self.items.get(&idx).is_some_and(|prev| {
            prev["type"] == "reasoning"
              && item["type"] == "reasoning"
              && prev.get("encrypted_content").and_then(Value::as_str).is_none_or(str::is_empty)
              && item.get("encrypted_content").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
          });
          if !self.items.contains_key(&idx) || upgrade_reasoning {
            self.finish_item(idx, item.clone(), emit);
          }
        }
        if let Some(u) = resp.get("usage").filter(|u| u.is_object()) {
          self.usage = Some(parse_usage(u));
        }
        // The tier the call was served at: `default` when a rate limit downgraded a fast request
        if let Some(tier) = resp.get("service_tier").and_then(Value::as_str) {
          self.reply.served = Some(tier.to_owned());
        }
        self.stop = Some(match resp.pointer("/incomplete_details/reason").and_then(Value::as_str) {
          Some("max_output_tokens") => StopReason::MaxTokens,
          Some("content_filter") => StopReason::Refusal,
          Some(other) => StopReason::Other(other.to_owned()),
          // An incomplete response that gives no reason did not end its turn either
          None if kind == "response.incomplete" => StopReason::Other("incomplete".into()),
          None => StopReason::EndTurn,
        });
      }
      "response.failed" => {
        let err = &v["response"]["error"];
        let message = err["message"].as_str().map(str::to_owned).unwrap_or_else(|| err.to_string());
        return Err(super::stream_error(message, err["type"].as_str(), err["code"].as_str()));
      }
      // OpenAI's shape carries `code` and `message` on the event, a gateway's Claude route an Anthropic `error` object
      "error" => {
        let message = v["message"].as_str().or_else(|| v.pointer("/error/message").and_then(Value::as_str)).map(str::to_owned).unwrap_or_else(|| v.to_string());
        let kind = v.pointer("/error/type").and_then(Value::as_str);
        let code = v["code"].as_str().or_else(|| v.pointer("/error/code").and_then(Value::as_str));
        return Err(super::stream_error(message, kind, code));
      }
      _ => {}
    }
    Ok(())
  }

  fn finish_item(&mut self, index: u64, item: Value, emit: &mut dyn FnMut(Event)) {
    if item["type"] == "function_call" {
      let call = self.calls.entry(index).or_default();
      if let Some(id) = item["call_id"].as_str() {
        call.call_id = id.to_owned();
      }
      if let Some(name) = item["name"].as_str() {
        call.name = name.to_owned();
      }
      if let Some(a) = item["arguments"].as_str() {
        call.arguments = a.to_owned();
      }
      if !call.announced && !call.name.is_empty() {
        call.announced = true;
        emit(Event::ToolCallStart { id: call.call_id.clone(), name: call.name.clone() });
      }
    }
    // Text a server sent only in the finished item
    if item["type"] == "message" && self.reply.text.is_empty() {
      let text: String = item["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
      if !text.is_empty() {
        self.reply.text.push_str(&text);
        emit(Event::Text(text));
      }
    }
    self.items.insert(index, item);
  }

  /// The stream ended; a response that never completed is a broken stream
  pub fn finish(mut self, emit: &mut dyn FnMut(Event)) -> Result<(), LlmError> {
    let Some(stop) = self.stop.take() else {
      return Err(LlmError::Protocol("the stream ended before the model finished".into()));
    };
    self.reply.tool_calls = self
      .calls
      .into_values()
      .filter(|c| !c.name.is_empty())
      .enumerate()
      .map(|(n, c)| ToolCall {
        id: if c.call_id.is_empty() { format!("call_{n}") } else { c.call_id },
        name: c.name,
        arguments: if c.arguments.trim().is_empty() { "{}".into() } else { c.arguments },
      })
      .collect();
    let stop = if !self.reply.tool_calls.is_empty() && stop == StopReason::EndTurn { StopReason::ToolUse } else { stop };
    let blocks: Vec<Value> = self.items.into_values().collect();
    // Only record native blocks when they cover the streamed reply; an empty `output` after text or tool deltas falls
    // back to rebuilding the assistant turn from `text` and `tool_calls` instead of dropping it on the next step
    let has_text_or_calls = !self.reply.text.is_empty() || !self.reply.tool_calls.is_empty();
    let covers_reply = !blocks.is_empty()
      && (self.reply.text.is_empty() || blocks.iter().any(|b| b["type"] == "message"))
      && self.reply.tool_calls.iter().all(|c| blocks.iter().any(|b| b["type"] == "function_call" && b["call_id"].as_str() == Some(c.id.as_str())));
    self.reply.native = if covers_reply || !has_text_or_calls { Some(Native { origin: self.origin, blocks }) } else { None };
    emit(Event::Done { reply: self.reply, stop, usage: self.usage });
    Ok(())
  }
}

/// One streamed call on the calling (blocking) thread
pub fn stream(http: &ureq::Agent, endpoint: &Endpoint, req: &Request, tx: &mpsc::UnboundedSender<Result<Event, LlmError>>) -> Result<(), LlmError> {
  let origin = origin(&endpoint.url, &req.model);
  let payload = body(req, &origin);
  let mut call = http.post(&endpoint.url).header("content-type", "application/json").header("accept", "text/event-stream");
  if let Some(key) = &endpoint.api_key {
    call = call.header("authorization", format!("Bearer {key}"));
  }
  for (k, v) in &endpoint.headers {
    call = call.header(k.as_str(), v.as_str());
  }
  let res = call.send(payload.to_string()).map_err(|e| LlmError::Network(e.to_string()))?;
  let status = res.status().as_u16();
  if !(200..300).contains(&status) {
    let wait = retry_after(res.headers());
    let mut body = res.into_body();
    let text = body.with_config().limit(64 * 1024).read_to_string().unwrap_or_default();
    return Err(LlmError::Http { status, message: error_message(&text), retry_after: wait });
  }
  let mut events = SseReader::new(BufReader::new(res.into_body().into_reader()));
  let mut asm = Assembler::new(origin);
  let mut pulse = super::Pulse::new();
  loop {
    let ev = match events.next_event() {
      Ok(Some(ev)) => ev,
      Ok(None) => break,
      Err(e) => return Err(LlmError::Network(e.to_string())),
    };
    let data = ev.data.trim();
    if data.is_empty() || data == "[DONE]" {
      continue;
    }
    let v: Value = serde_json::from_str(data).map_err(|e| LlmError::Protocol(format!("{e}: {}", data.chars().take(200).collect::<String>())))?;
    let mut emitted = false;
    asm.event(&v, &mut |e| {
      emitted = true;
      let _ = tx.send(Ok(e));
    })?;
    if emitted {
      pulse.note_activity();
    } else {
      pulse.beat(&v, tx);
    }
    // A closed receiver means the turn is gone: stop reading, which drops the connection
    if tx.is_closed() {
      return Ok(());
    }
  }
  asm.finish(&mut |e| {
    let _ = tx.send(Ok(e));
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::llm::ToolSpec;
  use acpira_shared::providers::Sampling;

  const ORIGIN: &str = "https://api.example.com/v1/responses m";

  fn req(items: Vec<Item>) -> Request {
    Request {
      model: "m".into(),
      system: "sys".into(),
      items,
      tools: vec![ToolSpec { name: "read".into(), description: "Read".into(), parameters: json!({ "type": "object" }) }],
      max_tokens: None,
      output_limit: None,
      sampling: Sampling::default(),
      thinking: Thinking::Auto,
      effort: Some("high".into()),
      cache_key: Some("session-1".into()),
      fast: fast::SpeedTier::Standard,
    }
  }

  fn run(events: &[Value]) -> (Vec<Event>, Result<(), LlmError>) {
    let mut asm = Assembler::new(ORIGIN.into());
    let mut out = vec![];
    for e in events {
      if let Err(err) = asm.event(e, &mut |ev| out.push(ev)) {
        return (out, Err(err));
      }
    }
    let r = asm.finish(&mut |ev| out.push(ev));
    (out, r)
  }

  #[test]
  fn a_streamed_step_keeps_its_items_and_replays_them_to_the_same_model() {
    let reasoning = json!({ "type": "reasoning", "id": "rs_1", "summary": [{ "type": "summary_text", "text": "Look." }], "encrypted_content": "enc", "status": "completed" });
    let call = json!({ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a\"}", "status": "completed" });
    let (events, r) = run(&[
      json!({ "type": "response.output_item.added", "output_index": 0, "item": { "type": "reasoning", "id": "rs_1" } }),
      json!({ "type": "response.reasoning_summary_text.delta", "output_index": 0, "summary_index": 0, "delta": "Look." }),
      json!({ "type": "response.output_item.done", "output_index": 0, "item": reasoning }),
      json!({ "type": "response.output_item.added", "output_index": 1, "item": { "type": "function_call", "call_id": "call_1", "name": "read", "arguments": "" } }),
      json!({ "type": "response.function_call_arguments.delta", "output_index": 1, "delta": "{\"path\":" }),
      json!({ "type": "response.function_call_arguments.delta", "output_index": 1, "delta": "\"a\"}" }),
      json!({ "type": "response.output_item.done", "output_index": 1, "item": call }),
      json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 100, "output_tokens": 20, "input_tokens_details": { "cached_tokens": 80 }, "output_tokens_details": { "reasoning_tokens": 12 } } } }),
    ]);
    r.unwrap();
    assert_eq!(events[0], Event::ReasoningStart);
    assert_eq!(events[1], Event::ReasoningSummary("Look.".into()));
    assert_eq!(events[2], Event::ToolCallStart { id: "call_1".into(), name: "read".into() });
    let Some(Event::Done { reply, stop, usage }) = events.last() else { panic!("{events:?}") };
    assert_eq!(*stop, StopReason::ToolUse);
    assert_eq!(*usage, Some(Usage { input: 100, output: 20, cache_read: 80, cache_write: 0, reasoning: 12 }));
    assert_eq!(reply.tool_calls, vec![ToolCall { id: "call_1".into(), name: "read".into(), arguments: "{\"path\":\"a\"}".into() }]);

    let item = Item::Assistant { text: String::new(), reasoning: reply.reasoning.clone(), tool_calls: reply.tool_calls.clone(), native: reply.native.clone() };
    let result = Item::ToolResult { call_id: "call_1".into(), name: "read".into(), content: "x".into(), is_error: false, images: vec![] };
    let b = body(&req(vec![Item::User(vec![Part::Text("hi".into())]), item.clone(), result.clone()]), ORIGIN);
    let input = b["input"].as_array().unwrap();
    // Non-GPT-6.2 models keep top-level `instructions` for gateway compatibility
    assert_eq!((b["instructions"].as_str(), b["store"].as_bool(), b["prompt_cache_key"].as_str()), (Some("sys"), Some(false), Some("session-1")));
    // Encrypted reasoning goes back with its id, the call without the item id or status
    assert_eq!(input[1], json!({ "type": "reasoning", "id": "rs_1", "summary": [{ "type": "summary_text", "text": "Look." }], "encrypted_content": "enc" }));
    assert_eq!(input[2], json!({ "type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a\"}" }));
    assert_eq!(input[3], json!({ "type": "function_call_output", "call_id": "call_1", "output": "x" }));
    assert_eq!((b["tools"][0]["strict"].as_bool(), b["parallel_tool_calls"].as_bool()), (Some(false), Some(true)));
    assert_eq!(b["reasoning"], json!({ "effort": "high", "summary": "auto" }));

    // Another model gets the call without the reasoning it cannot decrypt
    let other = body(&req(vec![Item::User(vec![Part::Text("hi".into())]), item, result]), "https://api.example.com/v1/responses other");
    assert_eq!(other["input"].as_array().unwrap().len(), 3);
    assert_eq!(other["input"][1]["type"], "function_call");
  }

  #[test]
  fn gpt62_and_newer_put_system_in_leading_developer_message() {
    for id in ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6.3-astra", "openai/gpt-6.3-astra", "gw/gpt-6-2-astra", "gpt-6-3-sol", "gpt-7", "gpt-7.0-pro"] {
      assert!(uses_developer_system(id), "{id} should use developer system message");
    }
    for id in ["m", "gpt-6.1-sol", "gpt-6.1-terra", "gpt-6-astra", "gpt-6-2026-10-01", "gpt-5.6-sol", "deepseek-v4.1-flash", "claude-opus-5.5", "o3"] {
      assert!(!uses_developer_system(id), "{id} should keep top-level instructions");
    }

    let mut astra = req(vec![Item::User(vec![Part::Text("hi".into())])]);
    astra.model = "gpt-6.3-astra".into();
    let b = body(&astra, ORIGIN);
    assert!(b.get("instructions").is_none());
    assert_eq!(
      b["input"],
      json!([
        { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "sys" }] },
        { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] },
      ])
    );

    // Empty system emits neither developer message nor instructions on any model
    astra.system.clear();
    let empty_astra = body(&astra, ORIGIN);
    assert!(empty_astra.get("instructions").is_none());
    assert_eq!(empty_astra["input"], json!([{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]));
    let mut legacy = req(vec![Item::User(vec![Part::Text("hi".into())])]);
    legacy.system.clear();
    let empty_legacy = body(&legacy, ORIGIN);
    assert!(empty_legacy.get("instructions").is_none());
    assert_eq!(empty_legacy["input"], json!([{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }]));
  }

  #[test]
  fn usage_parses_cache_write_tokens_and_anthropic_passthrough() {
    let gpt6 = parse_usage(&json!({
      "input_tokens": 1000,
      "output_tokens": 50,
      "input_tokens_details": { "cached_tokens": 600, "cache_write_tokens": 300 },
      "output_tokens_details": { "reasoning_tokens": 20 },
    }));
    assert_eq!(gpt6, Usage { input: 1000, output: 50, cache_read: 600, cache_write: 300, reasoning: 20 });
    // Gateway that already folded cached tokens into `input_tokens`
    let normalized = parse_usage(&json!({
      "input_tokens": 500,
      "output_tokens": 10,
      "total_tokens": 510,
      "cache_read_input_tokens": 200,
      "cache_creation_input_tokens": 150,
    }));
    assert_eq!(normalized, Usage { input: 500, output: 10, cache_read: 200, cache_write: 150, reasoning: 0 });
    // Raw Anthropic passthrough where `input_tokens` excludes cached tokens (`input_tokens < cached`)
    let anthropic_small = parse_usage(&json!({
      "input_tokens": 50,
      "output_tokens": 10,
      "cache_read_input_tokens": 1000,
      "cache_creation_input_tokens": 200,
    }));
    assert_eq!(anthropic_small, Usage { input: 1250, output: 10, cache_read: 1000, cache_write: 200, reasoning: 0 });
    // Raw Anthropic passthrough where `input_tokens >= cached` and `total_tokens` proves exclusivity
    let anthropic_total = parse_usage(&json!({
      "input_tokens": 500,
      "output_tokens": 10,
      "total_tokens": 810,
      "cache_read_input_tokens": 200,
      "cache_creation_input_tokens": 100,
    }));
    assert_eq!(anthropic_total, Usage { input: 800, output: 10, cache_read: 200, cache_write: 100, reasoning: 0 });
  }

  #[test]
  fn delta_only_completed_replays_reply_and_completed_upgrades_reasoning() {
    // Delta-only text with empty `response.completed.output` must still replay on the next turn
    let (events, r) = run(&[
      json!({ "type": "response.output_text.delta", "output_index": 0, "delta": "ok" }),
      json!({ "type": "response.completed", "response": { "output": [] } }),
    ]);
    r.unwrap();
    let Some(Event::Done { reply, .. }) = events.last() else { panic!() };
    assert!(reply.native.is_none());
    let item = Item::Assistant { text: reply.text.clone(), reasoning: String::new(), tool_calls: vec![], native: reply.native.clone() };
    let b = body(&req(vec![item]), ORIGIN);
    assert_eq!(b["input"], json!([{ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "ok" }] }]));

    // Completed `output` carrying `encrypted_content` upgrades an earlier reasoning item that lacked it
    let (events, r) = run(&[
      json!({ "type": "response.output_item.done", "output_index": 0, "item": { "type": "reasoning", "id": "rs_1", "summary": [] } }),
      json!({ "type": "response.output_item.done", "output_index": 1, "item": { "type": "message", "id": "msg_1", "role": "assistant", "content": [{ "type": "output_text", "text": "Hi." }] } }),
      json!({ "type": "response.completed", "response": { "output": [
        { "type": "reasoning", "id": "rs_1", "summary": [{ "type": "summary_text", "text": "Thought." }], "encrypted_content": "enc2" },
        { "type": "message", "id": "msg_1", "role": "assistant", "content": [{ "type": "output_text", "text": "Hi." }] },
      ] } }),
    ]);
    r.unwrap();
    let Some(Event::Done { reply, .. }) = events.last() else { panic!() };
    let item = Item::Assistant { text: reply.text.clone(), reasoning: String::new(), tool_calls: vec![], native: reply.native.clone() };
    let b = body(&req(vec![item]), ORIGIN);
    assert_eq!(b["input"][0]["type"], "reasoning");
    assert_eq!(b["input"][0]["encrypted_content"], "enc2");
  }

  #[test]
  fn images_follow_the_rounds_last_output() {
    let call = |id: &str| ToolCall { id: id.into(), name: "bench_shot".into(), arguments: "{}".into() };
    let calls = Item::Assistant { text: String::new(), reasoning: String::new(), tool_calls: vec![call("a"), call("b")], native: None };
    let out = |id: &str, images: Vec<crate::llm::Image>| Item::ToolResult { call_id: id.into(), name: "bench_shot".into(), content: "ok".into(), is_error: false, images };
    let png = crate::llm::Image { mime: "image/png".into(), data: "AA".into() };
    let b = body(&req(vec![Item::User(vec![Part::Text("hi".into())]), calls, out("a", vec![png]), out("b", vec![])]), ORIGIN);
    let input = b["input"].as_array().unwrap();
    assert_eq!(input.iter().map(|i| i["type"].as_str().unwrap()).collect::<Vec<_>>(), ["message", "function_call", "function_call", "function_call_output", "function_call_output", "message"]);
    assert_eq!(input[5]["content"], json!([
      { "type": "input_text", "text": "[An image returned by the tool call a]" },
      { "type": "input_image", "image_url": "data:image/png;base64,AA" },
    ]));
  }

  /// Fast mode asks for the priority tier; `response.completed` names the tier that served the call
  #[test]
  fn a_fast_call_asks_for_the_priority_tier() {
    let mut r = req(vec![Item::User(vec![Part::Text("hi".into())])]);
    assert!(body(&r, ORIGIN).get("service_tier").is_none());
    r.fast = fast::SpeedTier::Fast;
    assert_eq!(body(&r, ORIGIN)["service_tier"], "priority");
    r.fast = fast::SpeedTier::Ultrafast;
    assert_eq!(body(&r, ORIGIN)["service_tier"], "ultrafast");
    let (events, r) = run(&[
      json!({ "type": "response.output_text.delta", "output_index": 0, "delta": "ok" }),
      json!({ "type": "response.completed", "response": { "output": [], "service_tier": "priority" } }),
    ]);
    r.unwrap();
    let Some(Event::Done { reply, .. }) = events.last() else { panic!() };
    assert_eq!(reply.served.as_deref(), Some("priority"));
  }

  #[test]
  fn reasoning_without_encrypted_content_text_only_in_the_final_item_and_failures() {
    // A gateway that sends neither encrypted reasoning nor text deltas (seen with gemini-3.8-flash on 2026-10-11)
    let (events, r) = run(&[
      json!({ "type": "response.output_item.done", "output_index": 0, "item": { "type": "reasoning", "id": "rs_x", "summary": [] } }),
      json!({ "type": "response.output_item.done", "output_index": 1, "item": { "type": "message", "id": "msg_1", "role": "assistant", "content": [{ "type": "output_text", "text": "Done." }] } }),
      json!({ "type": "response.completed", "response": { "output": [] } }),
    ]);
    r.unwrap();
    let Some(Event::Done { reply, stop, .. }) = events.last() else { panic!() };
    assert_eq!((reply.text.as_str(), stop), ("Done.", &StopReason::EndTurn));
    let item = Item::Assistant { text: reply.text.clone(), reasoning: String::new(), tool_calls: vec![], native: reply.native.clone() };
    let b = body(&req(vec![item]), ORIGIN);
    assert_eq!(b["input"], json!([{ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Done." }] }]));

    let (_, r) = run(&[json!({ "type": "response.failed", "response": { "error": { "message": "upstream overloaded" } } })]);
    assert_eq!(r, Err(LlmError::Api("upstream overloaded".into())));
    let (_, r) = run(&[json!({ "type": "response.failed", "response": { "error": { "code": "context_length_exceeded", "message": "too big" } } })]);
    assert_eq!(r, Err(LlmError::Rejected("too big".into())));
    // A gateway's Claude route on the Responses path sends an Anthropic error object (2026-10-13)
    let (_, r) = run(&[json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "There is an issue with this request" } })]);
    assert_eq!(r, Err(LlmError::Rejected("There is an issue with this request".into())));
    let (_, r) = run(&[json!({ "type": "response.output_text.delta", "delta": "par" })]);
    assert!(matches!(r, Err(LlmError::Protocol(_))), "a stream without response.completed is broken");
    let (events, r) = run(&[json!({ "type": "response.incomplete", "response": { "incomplete_details": { "reason": "max_output_tokens" } } })]);
    r.unwrap();
    assert!(matches!(events.last(), Some(Event::Done { stop: StopReason::MaxTokens, .. })));
    // Without a reason an incomplete response is not a finished turn
    let (events, r) = run(&[json!({ "type": "response.incomplete", "response": {} })]);
    r.unwrap();
    assert!(matches!(events.last(), Some(Event::Done { stop: StopReason::Other(s), .. }) if s == "incomplete"));
  }
}
