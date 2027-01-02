//! A call of an MCP server's tool (`crate::mcp`). The arguments go to the server as the model wrote them (the server
//! validates them against its own schema); the result's text goes through the output budget, its images go on the tool
//! card and, for a model that takes images, into the tool result (`turn::finish` takes them off the card's content)

use serde_json::{Value, json};

use super::{Action, Ctx, Output, budgeted, text_content};
use crate::budget::Keep;

/// Images per result that reach the model; more are named only
pub(crate) const MAX_IMAGES: usize = 8;
/// An image larger than this (base64) is named, not sent: Anthropic refuses images over 5 MB
pub(crate) const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// `images`: the turn's model takes images
pub fn prepare(tool: &crate::mcp::Tool, args: &Value, images: bool) -> Action {
  Action::Mcp { server: tool.server.clone(), tool: tool.tool.clone(), name: tool.name.clone(), args: args.clone(), read_only: tool.read_only, images }
}

pub async fn run(server: &str, tool: &str, args: Value, images: bool, ctx: &Ctx) -> Output {
  // Progress (`ask_agent` streams a summoned agent's steps) shows on the card until the result replaces it
  let progress: crate::mcp::Progress = {
    let send = ctx.progress.clone();
    std::sync::Arc::new(move |line: String| send(json!({ "content": [text_content(&line)] })))
  };
  let result = match ctx.mcp.call(server, tool, args, Some(progress)).await {
    Ok(r) => r,
    Err(e) => return Output::error(format!("The MCP server {server} failed to run {tool}: {e}")),
  };
  // `ask_agent` places stop notes and the continuation thread id at the end of a summoned reply
  let keep = if server == acpira_shared::host_tools::SERVER && tool == acpira_shared::host_tools::ASK_AGENT { Keep::HeadTail } else { Keep::Head };
  output(&crate::mcp::read_result(&result), images, keep, ctx)
}

/// The result as the model's copy and the card's content
fn output(r: &crate::mcp::CallResult, images: bool, keep: Keep, ctx: &Ctx) -> Output {
  let mut content = vec![];
  if !r.text.trim().is_empty() {
    content.push(text_content(&r.text));
  }
  let mut model = if r.text.trim().is_empty() { String::new() } else { budgeted(&r.text, keep, ctx) };
  let mut omitted = 0usize;
  for (i, (mime, data)) in r.images.iter().enumerate() {
    // The card shows every image; the model gets the first few that fit
    let mut block = json!({ "type": "content", "content": { "type": "image", "data": data, "mimeType": mime } });
    if !images || i >= MAX_IMAGES || data.len() > MAX_IMAGE_BYTES {
      omitted += 1;
      block["_meta"] = json!({ "acpira/notForModel": true });
    }
    content.push(block);
  }
  if omitted > 0 {
    let why = if images { "too many or too large to send" } else { "this model does not accept images" };
    model.push_str(&format!("{}[{omitted} image(s) not shown to you: {why}. The user sees them on the tool card.]", if model.is_empty() { "" } else { "\n" }));
  }
  if model.is_empty() {
    model = if r.images.is_empty() { "(no output)".to_owned() } else { "(images only)".to_owned() };
  }
  Output { model, is_error: r.is_error, content, raw_output: None }
}

/// The images of a finished call's card content that go to the model (`output` marks the others)
pub fn model_images(content: &[Value]) -> Vec<crate::llm::Image> {
  content
    .iter()
    .filter(|c| c.pointer("/content/type").and_then(Value::as_str) == Some("image") && c.pointer("/_meta/acpira~1notForModel").is_none())
    .filter_map(|c| Some(crate::llm::Image { mime: c.pointer("/content/mimeType")?.as_str()?.to_owned(), data: c.pointer("/content/data")?.as_str()?.to_owned() }))
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ctx(dir: &std::path::Path) -> Ctx {
    Ctx {
      cwd: dir.to_owned(),
      outputs: dir.join("outputs"),
      call_id: "m1".into(),
      progress: std::sync::Arc::new(|_| {}),
      jobs: Default::default(),
      search: Default::default(),
      mcp: Default::default(),
      history: Default::default(),
      scratch: None,
      path: None,
      companions: Default::default(),
    }
  }

  #[test]
  fn images_reach_the_model_only_when_it_takes_them() {
    let dir = tempfile::tempdir().unwrap();
    let r = crate::mcp::CallResult { text: "shot taken".into(), images: vec![("image/png".into(), "AAA".into())], is_error: false };
    let with = output(&r, true, Keep::Head, &ctx(dir.path()));
    assert_eq!(with.model, "shot taken");
    assert_eq!(model_images(&with.content), vec![crate::llm::Image { mime: "image/png".into(), data: "AAA".into() }]);
    let without = output(&r, false, Keep::Head, &ctx(dir.path()));
    assert!(without.model.contains("does not accept images"), "{}", without.model);
    assert!(model_images(&without.content).is_empty());
    // The card shows it either way
    assert_eq!(without.content.len(), 2);
    let empty = output(&crate::mcp::CallResult { text: String::new(), images: vec![], is_error: true }, true, Keep::Head, &ctx(dir.path()));
    assert!(empty.is_error && empty.model == "(no output)");
    // HeadTail preserves trailing stop notes and thread handles on oversized summoned replies
    let body: String = (1..=3000).map(|n| format!("line {n}\n")).collect::<String>() + "(Acpira: stopped at the output token limit.)\n\n---\nthread: t-123";
    let tail_kept = output(&crate::mcp::CallResult { text: body, images: vec![], is_error: false }, false, Keep::HeadTail, &ctx(dir.path()));
    assert!(tail_kept.model.contains("stopped at the output token limit") && tail_kept.model.contains("thread: t-123"), "{}", tail_kept.model);
  }
}
