//! Prompt and transcript excerpt shared by automatic and explicit session titles.

use acpira_shared::slash_commands::command_name;
use acpira_shared::transcript::{AgentBlock, Turn};

use crate::store::record::ForkedFrom;

/// Maximum characters of conversation excerpt sent when generating a title on demand
const TITLE_EXCERPT_MAX: usize = 2400;
const TITLE_EXCERPT_HEAD: usize = 1400;
const TITLE_EXCERPT_TAIL: usize = 1000;
pub(crate) const SUGGEST_TITLE_SYSTEM: &str = "You name coding conversations. From the conversation excerpt, write a short title that says what the conversation is about: at most 7 words, or about 14 characters in Chinese or Japanese, in the language of the conversation. Reply with the title only: no quotes, no trailing punctuation, no explanation. Do not answer or continue the conversation.";

pub(crate) fn title_turns<'a>(turns: &'a [Turn], forked_from: Option<&ForkedFrom>) -> &'a [Turn] {
  match forked_from.filter(|f| f.branch_of.is_some()) {
    Some(f) => {
      let start = f.turn_index.saturating_add(1).max(0) as usize;
      &turns[start.min(turns.len())..]
    }
    None => turns,
  }
}

fn is_compact_user_turn(turn: &Turn) -> bool {
  matches!(turn, Turn::User(u) if command_name(u.text.trim()) == Some("compact"))
}

pub(crate) fn is_title_user_turn(turn: &Turn) -> bool {
  matches!(
    turn,
    Turn::User(u) if u.auto != Some(true) && u.plan_id.is_none() && command_name(u.text.trim()) != Some("compact")
  )
}

/// Conversation excerpt for model-generated session renaming: user prompts and assistant replies only (no tool output or
/// thinking), preserving the opening intent and the latest direction when the transcript is long
pub(crate) fn title_excerpt(turns: &[Turn]) -> Option<String> {
  let mut said: Vec<(bool, String)> = vec![];
  let mut push = |user: bool, raw: &str| {
    let body = raw.trim();
    if body.is_empty() {
      return;
    }
    match said.last_mut() {
      Some((u, b)) if *u == user => {
        b.push_str("\n\n");
        b.push_str(body);
      }
      _ => said.push((user, body.to_owned())),
    }
  };
  let mut skip_compact_reply = false;
  for turn in turns {
    match turn {
      Turn::User(u) => {
        skip_compact_reply = is_compact_user_turn(turn);
        if is_title_user_turn(turn) {
          push(true, &u.text);
        }
      }
      Turn::Agent(a) => {
        let compact_reply = std::mem::take(&mut skip_compact_reply)
          || a.command.as_ref().is_some_and(|c| c.name == "compact");
        if compact_reply {
          continue;
        }
        for b in &a.blocks {
          match b {
            AgentBlock::Steer(s) => push(true, &s.text),
            AgentBlock::Text(t) => push(false, &t.markdown),
            _ => {}
          }
        }
      }
    }
  }
  if said.is_empty() {
    return None;
  }
  let joined = said
    .into_iter()
    .map(|(user, body)| format!("{}: {body}", if user { "User" } else { "Assistant" }))
    .collect::<Vec<_>>()
    .join("\n\n");
  if joined.chars().count() <= TITLE_EXCERPT_MAX {
    return Some(joined);
  }
  let head: String = joined.chars().take(TITLE_EXCERPT_HEAD).collect();
  let total = joined.chars().count();
  let tail: String = joined.chars().skip(total.saturating_sub(TITLE_EXCERPT_TAIL)).collect();
  Some(format!("{head}\n...\n{tail}"))
}

pub(crate) fn suggest_title_excerpt(turns: &[Turn], forked_from: Option<&ForkedFrom>) -> Option<String> {
  let scoped = title_turns(turns, forked_from);
  if scoped.len() < turns.len() {
    if scoped.iter().any(is_title_user_turn) {
      title_excerpt(scoped)
    } else {
      title_excerpt(turns)
    }
  } else {
    title_excerpt(turns)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_shared::transcript::{AgentTurn, CompactionBlock, CompactionStatus, TextBlock, UserTurn};

  fn user(text: &str) -> Turn {
    Turn::User(UserTurn { text: text.into(), ..Default::default() })
  }

  fn auto_user(text: &str) -> Turn {
    Turn::User(UserTurn { text: text.into(), auto: Some(true), ..Default::default() })
  }

  fn plan_user(text: &str) -> Turn {
    Turn::User(UserTurn { text: text.into(), plan_id: Some("plan-1".into()), ..Default::default() })
  }

  fn agent(markdown: &str) -> Turn {
    Turn::Agent(AgentTurn {
      blocks: vec![AgentBlock::Text(TextBlock {
        id: None,
        phase: None,
        markdown: markdown.into(),
        streaming: None,
        images: None,
        ended_at: None,
        resumed_at: None,
      })],
      ..Default::default()
    })
  }

  fn compact_agent() -> Turn {
    Turn::Agent(AgentTurn {
      blocks: vec![AgentBlock::Compaction(CompactionBlock { id: "c1".into(), status: CompactionStatus::Completed, error: None })],
      ..Default::default()
    })
  }

  fn forked(turn_index: i64, branch_of: Option<&str>) -> ForkedFrom {
    ForkedFrom {
      session_id: "parent".into(),
      turn_index,
      agent: None,
      model: None,
      side_chat: false,
      branch_of: branch_of.map(str::to_owned),
    }
  }

  #[test]
  fn title_excerpt_keeps_user_and_assistant_text_and_clips_long_threads() {
    assert_eq!(title_excerpt(&[]), None);
    let turns = vec![user("Fix sidebar archive button"), agent("Added the archive icon next to pin.")];
    let excerpt = title_excerpt(&turns).unwrap();
    assert!(excerpt.contains("User: Fix sidebar archive button"));
    assert!(excerpt.contains("Assistant: Added the archive icon next to pin."));

    let long = vec![user(&"a".repeat(3000))];
    let clipped = title_excerpt(&long).unwrap();
    assert!(clipped.contains("\n...\n"));
    assert!(clipped.chars().count() <= TITLE_EXCERPT_HEAD + TITLE_EXCERPT_TAIL + 5);
  }

  #[test]
  fn title_turns_scopes_only_child_branches_and_clamps_bounds() {
    let turns = vec![user("parent ask"), agent("parent reply"), user("branch ask"), agent("branch reply")];

    assert_eq!(title_turns(&turns, None).len(), 4);
    assert_eq!(title_turns(&turns, Some(&forked(1, None))).len(), 4);

    let scoped = title_turns(&turns, Some(&forked(1, Some("root"))));
    assert_eq!(scoped.len(), 2);
    assert_eq!(scoped[0].as_user().map(|u| u.text.as_str()), Some("branch ask"));

    assert_eq!(title_turns(&turns, Some(&forked(-1, Some("root")))).len(), 4);
    assert_eq!(title_turns(&turns, Some(&forked(-5, Some("root")))).len(), 4);
    assert!(title_turns(&turns, Some(&forked(3, Some("root")))).is_empty());
    assert!(title_turns(&turns, Some(&forked(99, Some("root")))).is_empty());
    assert!(title_turns(&turns, Some(&forked(i64::MAX, Some("root")))).is_empty());
  }

  #[test]
  fn suggest_title_excerpt_prefers_branch_turns_falls_back_when_unprompted_and_skips_compact() {
    let parent_only = vec![user("parent task"), agent("parent answer")];
    let branch_origin = forked(1, Some("root"));
    let sibling_origin = forked(1, None);

    let fallback = suggest_title_excerpt(&parent_only, Some(&branch_origin)).unwrap();
    assert!(fallback.contains("User: parent task"));

    let compact_only = vec![user("parent task"), agent("parent answer"), user("/compact focus"), compact_agent()];
    let after_compact = suggest_title_excerpt(&compact_only, Some(&branch_origin)).unwrap();
    assert!(after_compact.contains("User: parent task") && !after_compact.contains("/compact"));

    let diverged = vec![
      user("parent task"),
      agent("parent answer"),
      user("/compact"),
      compact_agent(),
      auto_user("hidden continuation"),
      user("debug retry timeout"),
      agent("Found the backoff bug."),
    ];
    let branch_excerpt = suggest_title_excerpt(&diverged, Some(&branch_origin)).unwrap();
    assert!(branch_excerpt.contains("User: debug retry timeout"));
    assert!(branch_excerpt.contains("Assistant: Found the backoff bug."));
    assert!(!branch_excerpt.contains("parent task"));
    assert!(!branch_excerpt.contains("/compact"));
    assert!(!branch_excerpt.contains("hidden continuation"));

    let sibling_excerpt = suggest_title_excerpt(&diverged, Some(&sibling_origin)).unwrap();
    assert!(sibling_excerpt.contains("User: parent task"));
    assert!(sibling_excerpt.contains("User: debug retry timeout"));
    assert!(!sibling_excerpt.contains("/compact"));
  }

  #[test]
  fn title_helpers_skip_plan_execution_compact_text_replies_and_blank_branch_fallback() {
    let branch_origin = forked(1, Some("root"));

    assert!(!is_title_user_turn(&plan_user("Implement the approved plan")));

    let compact_with_text_reply = vec![
      user("parent task"),
      agent("parent answer"),
      user("/compact"),
      agent("Compacted conversation into a shorter summary."),
    ];
    let after_compact_text = suggest_title_excerpt(&compact_with_text_reply, Some(&branch_origin)).unwrap();
    assert!(after_compact_text.contains("User: parent task"));
    assert!(!after_compact_text.contains("Compacted conversation"));

    let after_compact_then_real = vec![
      user("parent task"),
      agent("parent answer"),
      user("/compact"),
      agent("Compacted conversation into a shorter summary."),
      user("fix reconnect loop"),
      agent("Guarded stale process generation."),
    ];
    let diverged = suggest_title_excerpt(&after_compact_then_real, Some(&branch_origin)).unwrap();
    assert!(diverged.contains("User: fix reconnect loop"));
    assert!(diverged.contains("Assistant: Guarded stale process generation."));
    assert!(!diverged.contains("Compacted conversation"));

    // Once the user has sent a real branch turn (e.g. attachment-only cancelled before any reply text),
    // suggest_title_excerpt must not leak the parent transcript as a fallback.
    let attachment_only_cancelled = vec![
      user("parent confidential topic"),
      agent("parent answer"),
      user(""),
      Turn::Agent(AgentTurn::default()),
    ];
    assert_eq!(suggest_title_excerpt(&attachment_only_cancelled, Some(&branch_origin)), None);

    let attachment_with_reply = vec![
      user("parent confidential topic"),
      agent("parent answer"),
      user(""),
      agent("The screenshot shows a layout overflow in the header."),
    ];
    let from_reply = suggest_title_excerpt(&attachment_with_reply, Some(&branch_origin)).unwrap();
    assert!(from_reply.contains("layout overflow"));
    assert!(!from_reply.contains("parent confidential topic"));
  }
}
