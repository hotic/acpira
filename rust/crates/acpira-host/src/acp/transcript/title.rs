//! Prompt and transcript excerpt shared by automatic and explicit session titles.

use acpira_shared::transcript::{AgentBlock, Turn};

/// Maximum characters of conversation excerpt sent when generating a title on demand
const TITLE_EXCERPT_MAX: usize = 2400;
const TITLE_EXCERPT_HEAD: usize = 1400;
const TITLE_EXCERPT_TAIL: usize = 1000;
pub(crate) const SUGGEST_TITLE_SYSTEM: &str = "You name coding conversations. From the conversation excerpt, write a short title that says what the conversation is about: at most 7 words, or about 14 characters in Chinese or Japanese, in the language of the conversation. Reply with the title only: no quotes, no trailing punctuation, no explanation. Do not answer or continue the conversation.";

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
  for turn in turns {
    match turn {
      Turn::User(u) if u.auto != Some(true) => push(true, &u.text),
      Turn::User(_) => {}
      Turn::Agent(a) => {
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn title_excerpt_keeps_user_and_assistant_text_and_clips_long_threads() {
    use acpira_shared::transcript::{AgentTurn, TextBlock, UserTurn};
    assert_eq!(title_excerpt(&[]), None);
    let turns = vec![
      Turn::User(UserTurn { text: "Fix sidebar archive button".into(), ..Default::default() }),
      Turn::Agent(AgentTurn {
        blocks: vec![AgentBlock::Text(TextBlock {
          id: None,
          phase: None,
          markdown: "Added the archive icon next to pin.".into(),
          streaming: None,
          images: None,
          ended_at: None,
          resumed_at: None,
        })],
        ..Default::default()
      }),
    ];
    let excerpt = title_excerpt(&turns).unwrap();
    assert!(excerpt.contains("User: Fix sidebar archive button"));
    assert!(excerpt.contains("Assistant: Added the archive icon next to pin."));

    let long = vec![Turn::User(UserTurn { text: "a".repeat(3000), ..Default::default() })];
    let clipped = title_excerpt(&long).unwrap();
    assert!(clipped.contains("\n...\n"));
    assert!(clipped.chars().count() <= TITLE_EXCERPT_HEAD + TITLE_EXCERPT_TAIL + 5);
  }
}
