//! Interrupted-turn repair when a record is opened: a disk snapshot carries
//! display history, never ownership of a live request or background shell

use acpira_shared::num::Num;
use acpira_shared::transcript::{AgentBlock, AsyncTaskState, CompactionStatus, Observation, QuestionOutcome, ToolStatus, Turn, TurnStop};

use crate::util::ms_of_iso;

fn unfinished(b: &AgentBlock) -> bool {
  match b {
    AgentBlock::Text(x) => x.streaming == Some(true),
    AgentBlock::Thought(x) => x.streaming == Some(true),
    AgentBlock::ToolCall(x) => x.status.is_open(),
    AgentBlock::Compaction(x) => x.status == CompactionStatus::InProgress,
    AgentBlock::Permission(_) => true,
    AgentBlock::Question(x) => x.outcome.is_none(),
    AgentBlock::Notice(x) => x.retry.as_ref().is_some_and(|r| r.status == ToolStatus::InProgress),
    _ => false,
  }
}

pub fn restore_interrupted_turns(mut turns: Vec<Turn>, updated_at: &str) -> Vec<Turn> {
  let mut observed = ms_of_iso(updated_at).unwrap_or(0);
  for t in turns.iter().filter_map(Turn::as_agent) {
    observed = observed.max(t.started_at.unwrap_or(0)).max(t.ended_at.unwrap_or(0));
    for b in &t.blocks {
      match b {
        AgentBlock::ToolCall(x) => observed = observed.max(x.started_at.unwrap_or(0)).max(x.ended_at.unwrap_or(0)),
        AgentBlock::Thought(x) => observed = observed.max(x.started_at.unwrap_or(0)),
        AgentBlock::Text(x) => observed = observed.max(x.ended_at.unwrap_or(0)).max(x.resumed_at.unwrap_or(0)),
        AgentBlock::PlanDocument(x) => observed = observed.max(x.ended_at.unwrap_or(0)).max(x.resumed_at.unwrap_or(0)),
        _ => {}
      }
    }
  }
  for turn in &mut turns {
    let Turn::Agent(t) = turn else { continue };
    let active = t.blocks.iter().any(unfinished);
    if !active && (t.stop.is_some() || t.started_at.is_none()) {
      continue;
    }
    let ended = t.ended_at.or((observed != 0).then_some(observed));
    t.blocks.retain(|b| !matches!(b, AgentBlock::Permission(_)));
    for b in &mut t.blocks {
      if !unfinished(b) {
        continue;
      }
      match b {
        AgentBlock::Text(x) => x.streaming = Some(false),
        AgentBlock::Thought(x) => {
          x.streaming = Some(false);
          if let (Some(s), Some(e)) = (x.started_at, ended) {
            x.duration_sec = Some(Num((((e - s) as f64) / 1000.0).round().max(0.0)));
          }
        }
        AgentBlock::ToolCall(x) => {
          x.status = ToolStatus::Cancelled;
          if let Some(task) = x.async_task.as_mut()
            && matches!(task.state, AsyncTaskState::Running | AsyncTaskState::Paused)
          {
            task.stop_requested = false;
            task.can_stop = false;
            x.observation = Some(Observation::Unknown);
          }
          if let (Some(s), Some(e)) = (x.started_at, ended) {
            x.ended_at = Some(s.max(e));
          }
        }
        AgentBlock::Compaction(x) => x.status = CompactionStatus::Cancelled,
        AgentBlock::Question(x) => x.outcome = Some(QuestionOutcome::Cancelled),
        AgentBlock::Notice(x) => {
          if let Some(r) = x.retry.as_mut() {
            r.status = ToolStatus::Cancelled;
            r.next_at = None;
          }
        }
        _ => {}
      }
    }
    t.activity = None;
    if t.stop.is_none() {
      t.stop = Some(TurnStop::Cancelled);
    }
    if t.started_at.is_some() {
      t.ended_at = ended;
    }
  }
  turns
}

#[cfg(test)]
mod tests {
  use super::*;
  use acpira_shared::transcript::{AgentTurn, QuestionBlock, TextBlock, TextPhase};

  fn final_text(md: &str, ended_at: Option<i64>) -> AgentBlock {
    AgentBlock::Text(TextBlock {
      id: None,
      phase: Some(TextPhase::Final),
      markdown: md.into(),
      streaming: Some(false),
      images: None,
      ended_at,
      resumed_at: None,
    })
  }

  fn question(id: &str, tool_call_id: Option<&str>, outcome: Option<QuestionOutcome>) -> AgentBlock {
    AgentBlock::Question(QuestionBlock {
      id: id.into(),
      tool_call_id: tool_call_id.map(str::to_owned),
      message: None,
      questions: vec![],
      outcome,
      answers: None,
      images: None,
      answer_images: None,
    })
  }

  #[test]
  fn cancelling_a_pending_question_on_restore_keeps_persisted_reply_end_and_leaves_legacy_records_blank() {
    let mut ask_tool = crate::acp::transcript::normalize::empty_tool("ask-1".into());
    ask_tool.status = ToolStatus::InProgress;
    ask_tool.started_at = Some(1_700_000_005_000);
    // updated_at sits 5 minutes past the reply end (e.g. a later subagent write before crash)
    let updated = "2023-11-14T22:18:25.000Z";
    let with_persisted_end = Turn::Agent(AgentTurn {
      started_at: Some(1_700_000_000_000),
      responded_at: Some(1_700_000_001_000),
      blocks: vec![
        final_text("Which spot?", Some(1_700_000_005_000)),
        AgentBlock::ToolCall(ask_tool),
        question("q-1", Some("ask-1"), None),
      ],
      ..Default::default()
    });
    let legacy_without_end = Turn::Agent(AgentTurn {
      started_at: Some(1_700_000_000_000),
      responded_at: Some(1_700_000_001_000),
      blocks: vec![final_text("Legacy pending.", None), question("q-old", None, None)],
      ..Default::default()
    });

    let out = restore_interrupted_turns(vec![with_persisted_end, legacy_without_end], updated);
    let Turn::Agent(t0) = &out[0] else { panic!("timed") };
    assert!(matches!(&t0.blocks[0], AgentBlock::Text(tx) if tx.ended_at == Some(1_700_000_005_000)));
    assert!(matches!(&t0.blocks[2], AgentBlock::Question(q) if q.outcome == Some(QuestionOutcome::Cancelled)));
    // Legacy snapshots that never persisted `ended_at` stay blank rather than fabricating a duration from `updated_at`
    let Turn::Agent(t1) = &out[1] else { panic!("legacy") };
    assert!(matches!(&t1.blocks[0], AgentBlock::Text(tx) if tx.ended_at.is_none()));
    assert!(matches!(&t1.blocks[1], AgentBlock::Question(q) if q.outcome == Some(QuestionOutcome::Cancelled)));
  }
}
