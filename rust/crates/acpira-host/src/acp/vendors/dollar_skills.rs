//! codex-acp names a skill's command `$dig` (2.18.0), the way Codex itself calls one up, and hands `/$dig` to the model as
//! typed. The session and its record keep that name; pages list and insert `dig`, and a prompt gets the `$` back on its
//! way out. Text from before this, or typed by hand, may still say `/$dig` and goes out as it is

use acpira_agent::skills::{ends_token, sigil_lead};
use acpira_shared::slash_commands::command_name;
use acpira_shared::transcript::SlashCommand;

/// The commands as a page lists them, or None when they already read that way. A skill another command shares its bare name
/// with keeps its `$` (`$review` beside codex-acp's own `review`), or the two could not be told apart
pub fn shown(commands: &[SlashCommand]) -> Option<Vec<SlashCommand>> {
  let bare = |c: &SlashCommand| c.name.strip_prefix('$').filter(|n| !n.is_empty() && !commands.iter().any(|o| o.name == *n)).map(str::to_owned);
  if !commands.iter().any(|c| bare(c).is_some()) {
    return None;
  }
  Some(commands.iter().map(|c| SlashCommand { name: bare(c).unwrap_or_else(|| c.name.clone()), ..c.clone() }).collect())
}

/// The name a leading `/name` uses for one of `commands`, the agent's own: as advertised, or without its `$`
pub fn named(commands: &[SlashCommand], text: &str) -> Option<String> {
  let name = command_name(text)?;
  commands.iter().any(|c| c.name == name || c.name.strip_prefix('$') == Some(name)).then(|| name.to_owned())
}

/// `text` as the agent reads it: every `/dig` naming a `$dig` of `commands` becomes `/$dig`, wherever a composer would
/// paint it. None when nothing changes
pub fn wire_text(text: &str, commands: &[SlashCommand]) -> Option<String> {
  let skills: Vec<&str> = commands
    .iter()
    .filter_map(|c| c.name.strip_prefix('$'))
    .filter(|n| !n.is_empty() && !commands.iter().any(|o| o.name == *n))
    .collect();
  if skills.is_empty() || !text.contains('/') {
    return None;
  }
  let mut out = String::with_capacity(text.len() + 1);
  let mut prev: Option<char> = None;
  for (i, c) in text.char_indices() {
    out.push(c);
    if c == '/' && prev.is_none_or(sigil_lead) {
      let rest = text.get(i + 1..).unwrap_or_default();
      if skills.iter().any(|n| rest.strip_prefix(n).is_some_and(ends_token)) {
        out.push('$');
      }
    }
    prev = Some(c);
  }
  (out.len() != text.len()).then_some(out)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn commands(names: &[&str]) -> Vec<SlashCommand> {
    names.iter().map(|n| SlashCommand { name: (*n).into(), ..Default::default() }).collect()
  }

  #[test]
  fn a_page_lists_skills_bare_unless_the_name_is_taken() {
    let names = |c: Vec<SlashCommand>| c.into_iter().map(|c| c.name).collect::<Vec<_>>();
    assert_eq!(names(shown(&commands(&["review", "$review", "$git-commit", "$browser:use"])).unwrap()), ["review", "$review", "git-commit", "browser:use"]);
    assert!(shown(&commands(&["review", "$review"])).is_none());
    assert!(shown(&commands(&["review", "skill:dig", "$"])).is_none());
  }

  #[test]
  fn a_prompt_gets_the_sigil_back_where_a_skill_is_named() {
    let own = commands(&["review", "$review", "$git", "$git-commit", "$browser:use"]);
    let wire = |t: &str| wire_text(t, &own);
    assert_eq!(wire("/git-commit 分批").as_deref(), Some("/$git-commit 分批"));
    assert_eq!(wire("拆分吧 /git-commit").as_deref(), Some("拆分吧 /$git-commit"));
    assert_eq!(wire("然后/git，再 /browser:use.").as_deref(), Some("然后/$git，再 /$browser:use."));
    // The command of that name, what already has its `$`, longer names, paths and plain prose stay
    for t in ["/review now", "/$git-commit x", "/git-commits", "/git/config", "a/git", "https://git", "no slash"] {
      assert_eq!(wire(t), None, "{t}");
    }
    assert_eq!(wire_text("/git", &commands(&["git"])), None);
  }

  #[test]
  fn a_leading_command_is_named_as_typed() {
    let own = commands(&["review", "$dig"]);
    assert_eq!(named(&own, "/dig x").as_deref(), Some("dig"));
    assert_eq!(named(&own, "/$dig x").as_deref(), Some("$dig"));
    assert_eq!(named(&own, "/review").as_deref(), Some("review"));
    assert_eq!(named(&own, "/other"), None);
  }

  /// A first prompt sent before Codex's command list landed still calls the skill up; bubble and menu stay bare
  #[tokio::test]
  async fn a_codex_prompt_waits_for_the_list_and_carries_the_sigil() {
    use crate::acp::session::test_support::{attach_duplex, make_session};
    use acpira_shared::transcript::{SessionStatus, Turn};
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let work = tempfile::tempdir().unwrap();
    let (_data, s) = make_session(json!({
      "id": "s-dollar", "agent": "codex", "cwd": work.path().to_string_lossy(), "acpSessionId": "acp-1",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "commands": [], "controls": { "modes": [], "options": [] }
    }));
    let (_proc, peer) = attach_duplex(&s, json!({ "protocolVersion": 1, "agentCapabilities": {} }));
    s.core.lock().status = SessionStatus::Ready;
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      tokio::time::sleep(std::time::Duration::from_millis(150)).await;
      let commands = json!([{ "name": "review", "description": "" }, { "name": "$git-commit", "description": "" }]);
      let note = json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "acp-1",
        "update": { "sessionUpdate": "available_commands_update", "availableCommands": commands } } });
      w.write_all(format!("{note}\n").as_bytes()).await.unwrap();
      let req: Value = serde_json::from_str(&BufReader::new(r).lines().next_line().await.unwrap().unwrap()).unwrap();
      let reply = json!({ "jsonrpc": "2.0", "id": req["id"], "result": { "stopReason": "end_turn" } });
      w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
      req
    });
    s.prompt("拆分吧 /git-commit".into(), vec![], false, None, None).await;
    let req = server.await.unwrap();
    assert_eq!(req["params"]["prompt"][0]["text"], "拆分吧 /$git-commit", "{req}");
    let bubble = s.to_record().turns.into_iter().find_map(|t| match t { Turn::User(u) => Some(u.text), _ => None });
    assert_eq!(bubble.as_deref(), Some("拆分吧 /git-commit"));
    assert_eq!(s.agent_commands()[1].name, "$git-commit");
    assert_eq!(shown(&s.agent_commands()).unwrap()[1].name, "git-commit");
  }
}
