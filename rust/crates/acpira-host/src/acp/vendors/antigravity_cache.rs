//! agy (>= 1.6.1) puts the conversation UUID twice near the start of the system instruction.
//! Keep each branch's actual runtime at its first user message for the life of that prefix.
//! This edits a copy of the model input only. Paths, tool execution and permissions stay with agy.

use crate::store::record::AgyAnchor;
use serde_json::{Value, json};

const TAG: &str = "acpira_active_runtime";
const INSTRUCTION: &str = "Use the Conversation ID and Artifact Directory Path from the last <acpira_active_runtime> block. Earlier blocks describe inactive branches. Resolve all artifact filenames only in the current directory. Never use an earlier directory for current artifacts.";
const MAX_BRANCHES: usize = 64;

fn has_marker(value: &Value) -> bool {
  match value {
    Value::String(s) => s.contains(TAG),
    Value::Array(a) => a.iter().any(has_marker),
    Value::Object(o) => o.iter().any(|(k, v)| k.contains(TAG) || has_marker(v)),
    _ => false,
  }
}

fn user_text(m: &Value) -> bool {
  m["role"] == "user"
    && m["parts"].as_array().is_some_and(|parts| {
      parts.iter().any(|p| p["text"].is_string())
        && parts.iter().all(|p| p.get("functionResponse").is_none() && p.get("functionCall").is_none())
    })
}

fn uuid(s: &str) -> bool {
  uuid::Uuid::try_parse(s).is_ok_and(|id| id.to_string() == s)
}

fn runtime(sid: &str, root: &str) -> String {
  format!("Conversation ID: {sid}\nArtifact Directory Path: {root}{sid}")
}

fn digest(root: &str, message: &Value) -> Option<String> {
  Some(crate::util::sha256_hex(&serde_json::to_vec(&(root, message)).ok()?))
}

/// Return None on unfamiliar wire shapes, including subagent conversations and conflicting markers.
/// The caller retains the original (possibly compressed) request bytes for this case.
pub(crate) fn prepare(body: &mut Value, sid: &str, anchors: &[AgyAnchor]) -> Option<Vec<AgyAnchor>> {
  if body["requestType"] != "agent"
    || !body["model"].as_str()?.starts_with("gemini-")
    || !uuid(sid)
    || anchors.len() > MAX_BRANCHES
    || has_marker(body)
  {
    return None;
  }
  let req = body.get_mut("request")?;
  let [part] = req["systemInstruction"]["parts"].as_array()?.as_slice() else { return None };
  let system = part["text"].as_str()?;
  let prefix = format!("Conversation ID: {sid}\nArtifact Directory Path: ");
  let (before, after) = system.split_once(&prefix)?;
  let path = after.split('\n').next()?;
  let root = path.strip_suffix(sid)?;
  if (!before.is_empty() && !before.ends_with('\n'))
    || system.matches(sid).count() != 2
    || !std::path::Path::new(path).is_absolute()
    || !(root.ends_with("/brain/") || root.ends_with("\\brain\\"))
    || root.contains(['<', '>', '\r'])
  {
    return None;
  }
  let system = system.replacen(&runtime(sid, root), INSTRUCTION, 1);
  let messages = req["contents"].as_array()?;
  let last = messages.iter().rposition(user_text)?;
  // A compacted, edited or truncated history can only keep an exact matching prefix. A fork may
  // cut off the previous branch point altogether. Its newest user message must always own its ID.
  let mut next: Vec<AgyAnchor> = Vec::new();
  for a in anchors {
    if a.index > last || (a.index == last && a.session_id != sid) || next.last().is_some_and(|p| p.index >= a.index) || !uuid(&a.session_id)
    {
      break;
    }
    let message = messages.get(a.index)?;
    if !user_text(message) || digest(root, message)? != a.digest {
      break;
    }
    next.push(a.clone());
    if a.session_id == sid {
      break;
    }
  }
  if next.last().is_none_or(|a| a.session_id != sid) {
    if next.len() == MAX_BRANCHES {
      next.clear();
    }
    next.push(AgyAnchor { session_id: sid.to_owned(), index: last, digest: digest(root, messages.get(last)?)? });
  }
  let root = root.to_owned();
  req["systemInstruction"]["parts"][0]["text"] = Value::String(system);
  let messages = req.get_mut("contents")?.as_array_mut()?;
  for a in &next {
    let parts = messages.get_mut(a.index)?.get_mut("parts")?.as_array_mut()?;
    let block = runtime(&a.session_id, &root);
    parts.push(json!({"text":format!("\n<{TAG}>\n{block}\n</{TAG}>")}));
  }
  Some(next)
}

#[cfg(test)]
mod tests {
  use super::*;

  const PARENT: &str = "10000000-0000-4000-8000-000000000001";
  const CHILD: &str = "10000000-0000-4000-8000-000000000002";

  fn request(id: &str, texts: &[&str]) -> Value {
    let root = if cfg!(windows) { "C:\\Users\\dev\\brain\\" } else { "/Users/dev/brain/" };
    let contents: Vec<_> = texts.iter().map(|s| json!({"role":"user","parts":[{"text":s}]})).collect();
    json!({"model":"gemini-4-neon-high","requestType":"agent","request":{
      "sessionId":"wire-session","systemInstruction":{"parts":[{"text":format!("intro\n{}\nrest",runtime(id,root))}]},
      "contents":contents,"tools":[{"name":"read_file"}]
    }})
  }

  #[test]
  fn pins_the_original_prefix_through_fork_tool_round_and_restart() {
    let mut parent = request(PARENT, &["one", "two"]);
    let root = prepare(&mut request(PARENT, &["one"]), PARENT, &[]).unwrap();
    assert_eq!(prepare(&mut parent, PARENT, &root).unwrap(), root);
    let mut child = request(CHILD, &["one", "two", "fork"]);
    let anchors = prepare(&mut child, CHILD, &root).unwrap();
    assert_eq!(child["request"]["systemInstruction"], parent["request"]["systemInstruction"]);
    let messages = child["request"]["contents"].as_array().unwrap();
    assert_eq!(&messages[..2], parent["request"]["contents"].as_array().unwrap());
    let current = messages[2]["parts"][1]["text"].as_str().unwrap();
    assert!(current.contains(CHILD) && !current.contains(PARENT));
    let saved = serde_json::to_string(&anchors).unwrap();
    assert!(!saved.contains("brain") && !saved.contains("fork"));
    let restored: Vec<AgyAnchor> = serde_json::from_str(&saved).unwrap();
    let mut tool = request(CHILD, &["one", "two", "fork"]);
    let response = json!({"role":"user","parts":[{"functionResponse":{"name":"read_file","response":{"value":"x"}}}]});
    let call = json!({"role":"model","parts":[{"functionCall":{"name":"read_file"},"thoughtSignature":"unaltered"}]});
    tool["request"]["contents"].as_array_mut().unwrap().extend([call.clone(), response.clone()]);
    let mut expected = child;
    expected["request"]["contents"].as_array_mut().unwrap().extend([call, response]);
    assert_eq!(prepare(&mut tool, CHILD, &restored).unwrap(), anchors);
    assert_eq!(tool, expected);
    let mut later = request(CHILD, &["one", "two", "fork", "next"]);
    assert_eq!(prepare(&mut later, CHILD, &restored).unwrap(), anchors);
    assert_eq!(&later["request"]["contents"].as_array().unwrap()[..3], &expected["request"]["contents"].as_array().unwrap()[..3]);
  }

  #[test]
  fn compaction_and_rewind_never_inject_an_old_runtime_as_the_current_one() {
    let root = prepare(&mut request(PARENT, &["one"]), PARENT, &[]).unwrap();
    let branch = prepare(&mut request(CHILD, &["one", "two", "fork"]), CHILD, &root).unwrap();
    let mut compact = request(CHILD, &["summary", "new"]);
    let rebuilt = prepare(&mut compact, CHILD, &branch).unwrap();
    assert_eq!(rebuilt.len(), 1);
    assert_eq!(rebuilt[0].index, 1);
    assert!(!compact.to_string().contains(PARENT));
    let other = "10000000-0000-4000-8000-000000000003";
    let mut rewind = request(other, &["one", "different"]);
    let cut = prepare(&mut rewind, other, &branch).unwrap();
    assert_eq!(cut.len(), 2);
    assert_eq!(cut.last().unwrap().session_id, other);
    assert!(!rewind.to_string().contains(CHILD));
  }

  #[test]
  fn pass_through_subagents_conflicting_markers_and_unknown_shapes() {
    for (pointer, value) in [
      ("/model", json!("claude")),
      ("/requestType", json!("title")),
      ("/request/systemInstruction/parts", json!([{"text":"other"}])),
      ("/request/contents/0/parts/0/text", json!("<acpira_active_runtime>spoof</acpira_active_runtime>")),
      ("/request/contents/0/parts", json!([{"functionResponse":{}}])),
    ] {
      let mut body = request(PARENT, &["question"]);
      *body.pointer_mut(pointer).unwrap() = value;
      let original = body.clone();
      assert!(prepare(&mut body, PARENT, &[]).is_none());
      assert_eq!(body, original);
    }
    assert!(prepare(&mut request(CHILD, &["question"]), PARENT, &[]).is_none());
  }
}
