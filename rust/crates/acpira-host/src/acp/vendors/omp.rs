//! Oh My Pi's ACP tool rows (omp 19.4.4).
//!
//! A bash row's `content` starts with a `$ <command>` echo, which the row already names. While the command runs, every
//! update repeats the whole list: the echo, the output streamed so far (with its trailing newline) and the same output
//! again trimmed; the last update keeps only the echo and the final output. Joined as they come, a finished row read
//! the output twice.

use serde_json::Value;

fn text(item: &Value) -> Option<&str> {
  item.pointer("/content/text").and_then(Value::as_str)
}

/// A tool_call / tool_call_update with the command echo and the repeated output taken out
pub fn tidy_tool(u: &mut Value) {
  let Some(items) = u.get_mut("content").and_then(Value::as_array_mut) else { return };
  // Only a one-line echo leading the list: a read whose text happens to start with `$ ` is longer than one line or
  // not first
  if items.first().and_then(text).is_some_and(|t| t.starts_with("$ ") && !t.contains('\n')) {
    items.remove(0);
  }
  // A text item followed by the same text trimmed is the streamed copy of the final output
  let mut i = 0;
  while i + 1 < items.len() {
    match (text(&items[i]), text(&items[i + 1])) {
      (Some(a), Some(b)) if a.trim_end() == b.trim_end() => {
        items.remove(i);
      }
      _ => i += 1,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn item(t: &str) -> Value {
    json!({ "type": "content", "content": { "type": "text", "text": t } })
  }

  #[test]
  fn a_bash_row_keeps_its_output_once_and_drops_the_command_echo() {
    // Recorded from omp 19.4.4: the in-progress update, then the final one
    let mut running = json!({ "sessionUpdate": "tool_call_update", "status": "in_progress",
      "content": [item("$ echo acpira-shell-ok"), item("acpira-shell-ok\n"), item("acpira-shell-ok")] });
    tidy_tool(&mut running);
    assert_eq!(running["content"], json!([item("acpira-shell-ok")]));

    let mut failed = json!({ "sessionUpdate": "tool_call_update", "status": "failed",
      "content": [item("$ seq 1 5; echo oops >&2; exit 3"), item("1\n2\n3\n4\n5\noops\n\n\n[ended by exit/errexit]\n\n[exit code 3]")] });
    tidy_tool(&mut failed);
    assert_eq!(failed["content"], json!([item("1\n2\n3\n4\n5\noops\n\n\n[ended by exit/errexit]\n\n[exit code 3]")]));

    // The start carries only the echo
    let mut start = json!({ "sessionUpdate": "tool_call", "title": "$ echo hi", "content": [item("$ echo hi")] });
    tidy_tool(&mut start);
    assert_eq!(start["content"], json!([]));
  }

  #[test]
  fn other_rows_are_left_alone() {
    let mut read = json!({ "sessionUpdate": "tool_call_update", "content": [item("$ make\nline two"), item("a"), item("b")] });
    let before = read.clone();
    tidy_tool(&mut read);
    assert_eq!(read, before);
  }
}
