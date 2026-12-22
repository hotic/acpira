//! Copy a settled native prefix without re-encoding model items. The new log owns its history,
//! including the compaction / prune events and item ordinals used by rewind and history tools.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use serde_json::{Value, json};

pub(crate) fn fork(src: &Path, source: &str, dest: &Path, id: &str, cwd: &str, turn: Option<&str>) -> io::Result<()> {
  let file = File::open(src)?;
  let tmp = dest.with_extension("jsonl.tmp");
  let out = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
  let write = || {
    let mut writer = BufWriter::new(out);
    let mut header = false;
    let mut marked = false;
    let mut ready = false;
    let mut has_item = false;
    for line in BufReader::new(file).lines() {
      let line = line?;
      let mut ev: Value = serde_json::from_str(&line)?;
      let invalid = |reason| io::Error::new(io::ErrorKind::InvalidData, reason);
      match ev["type"].as_str() {
        Some("session") => {
          if header || ev["id"] != source || ev["cwd"] != cwd || ev["format"] != super::FORMAT {
            return Err(invalid("source identity, folder or format changed"));
          }
          header = true;
          let key = ev["cacheKey"].as_str().unwrap_or(source);
          let first = json!({"type":"session", "id":id, "cwd":cwd, "format":super::FORMAT, "cacheKey":key, "t":super::now_ms()});
          writeln!(writer, "{first}")?;
          continue;
        }
        _ if !header => return Err(invalid("missing session header")),
        Some("mark") => {
          marked = turn.is_none_or(|t| ev["turn"] == t);
          ready = false;
          // Historical rewinds of a branch must never reinstate the parent's goal.
          ev["goal"] = Value::Null;
        }
        Some("forkPoint") => {
          ready = turn.is_none_or(|t| marked && ev["turn"] == t);
          writeln!(writer, "{line}")?;
          if ready && turn.is_some() {
            break;
          }
          continue;
        }
        Some("state") => {
          if let Some(state) = ev.as_object_mut() {
            // Permissions come from the new session's configuration and the host's current picks.
            state.remove("approval");
            state.remove("announced");
          }
        }
        Some("compaction") => {
          if let Some(compaction) = ev.as_object_mut() {
            compaction.remove("usage");
            compaction.remove("cost");
          }
        }
        Some("update") if ev["update"]["sessionUpdate"] == "session_info_update" => continue,
        Some("item" | "call" | "prompt" | "prune" | "update") => {
          if ev["type"] == "item" {
            has_item = true;
            ready = false;
          }
          writeln!(writer, "{line}")?;
          continue;
        }
        // No title, goal, view or model-call accounting belongs to this new session.
        _ => continue,
      }
      writeln!(writer, "{ev}")?;
    }
    if !ready || !has_item {
      return Err(io::Error::new(io::ErrorKind::InvalidData, "no complete turn at the requested fork point"));
    }
    writer.flush()?;
    drop(writer);
    std::fs::rename(&tmp, dest)
  };
  write().inspect_err(|_| {
    let _ = std::fs::remove_file(tmp);
  })
}
