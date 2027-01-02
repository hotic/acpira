//! A group board belongs to one calling session and one task, never to a persona or a workspace.
//! Membership follows the thread from the hub grant. Status comes from the same tree the user sees.

use std::collections::VecDeque;
use std::sync::Arc;

use anyhow::{Result, anyhow, ensure};
use serde_json::json;

use acpira_shared::subagents::{SubagentGroup, SubagentPersona};

use super::texts::{UserRequestContext, clip};
use crate::acp::session::Core;
use crate::acp::session::updates::current_turn_index;
use crate::handoff::Pack;
use crate::relay_wire::{Assignment, MAX_RUNNING};

pub(super) struct Via {
  pub group: String,
  pub board: String,
  pub task: String,
  pub role: String,
  pub limit: usize,
  pub pack: Option<Arc<Option<Pack>>>,
  pub user_request: Option<Arc<Option<UserRequestContext>>>,
}

pub(super) struct Board {
  id: String,
  group: String,
  owner: Option<String>,
  jobs: Vec<Job>,
  notes: VecDeque<(usize, String, String)>,
}

struct Job {
  turn: usize,
  thread: String,
  member: String,
  task: String,
}

pub(super) fn check_limit(c: &Core, group: &str, member: &str, limit: usize, requested: usize) -> Result<()> {
  let running = c
    .tree
    .relay_running()
    .iter()
    .filter_map(|node| c.tree.relay_harness(node))
    .filter(|(h, _)| h.group.as_deref() == Some(group) && h.persona.as_deref() == Some(member))
    .count();
  ensure!(
    running + requested <= limit,
    "{member} has a limit of {limit} concurrent tasks in {group} ({running} running, {requested} requested)."
  );
  Ok(())
}

/// Validate the whole batch before starting any process. The last seat is checked again under the node admission lock.
pub(super) fn plan(
  c: &Core,
  group: &SubagentGroup,
  members: &[SubagentPersona],
  assignments: Option<&[Assignment]>,
  caller: Option<&str>,
  board: Option<&str>,
) -> Result<Vec<Assignment>> {
  if let Some(id) = board {
    ensure!(
      c.relays.boards.iter().any(|b| b.id == id && b.owner.as_deref() == caller && b.group == group.id),
      "Only the initiating caller can add assignments to its own group board."
    );
  }
  let jobs = match assignments {
    Some(list) => {
      ensure!(!list.is_empty() && list.len() <= MAX_RUNNING, "Provide between 1 and {MAX_RUNNING} assignments.");
      list
        .iter()
        .map(|a| {
          let id = a.member.trim();
          let p = members.iter().find(|p| p.id == id).ok_or_else(|| anyhow!("{id} is not an available member of {}.", group.name))?;
          ensure!(!a.task.trim().is_empty(), "Give {} a task.", p.name);
          Ok(Assignment { member: p.id.clone(), task: a.task.trim().into() })
        })
        .collect::<Result<Vec<_>>>()?
    }
    // A group with one available member needs no decomposition. Never fan out an ambiguous request to everyone.
    None if members.len() == 1 => members.iter().map(|p| Assignment { member: p.id.clone(), task: String::new() }).collect(),
    None => return Err(anyhow!("Choose the workers for {}. Pass assignments as a list of {{member, task}}, one per worker.", group.name)),
  };
  for member in members {
    let n = jobs.iter().filter(|j| j.member == member.id).count();
    if n > 0 {
      check_limit(c, &group.id, &member.id, group.member_settings.get(&member.id).map_or(1, |s| s.limit), n)?;
    }
  }
  Ok(jobs)
}

impl Board {
  /// Registration occurs at the same time as opening the node, before the child can use its grant.
  pub(super) fn join(c: &mut Core, via: &Via, owner: Option<&str>, thread: &str, member: &str, prompt: &str) {
    let job = Job {
      turn: current_turn_index(c),
      thread: thread.into(),
      member: member.into(),
      task: clip(if via.task.is_empty() { prompt } else { &via.task }, 320),
    };
    if let Some(board) = c.relays.boards.iter_mut().find(|b| b.id == via.board) {
      board.jobs.push(job);
    } else {
      c.relays.boards.push(Self {
        id: via.board.clone(),
        group: via.group.clone(),
        owner: owner.map(str::to_owned),
        jobs: vec![job],
        notes: VecDeque::new(),
      });
    }
  }

  pub(super) fn for_thread(c: &Core, thread: &str, caller: Option<&str>) -> Result<Option<String>> {
    let Some(board) = c.relays.boards.iter().find(|b| b.jobs.iter().any(|j| j.thread == thread)) else { return Ok(None) };
    ensure!(board.owner.as_deref() == caller, "Only the caller may direct a group worker. Use the shared board for coordination.");
    Ok(Some(board.id.clone()))
  }

  /// No client-provided author, thread credentials or shared filesystem. Messages remain bounded for long tasks.
  pub(super) fn access(c: &mut Core, id: &str, caller: Option<&str>, note: Option<&str>) -> Result<String> {
    let turn = current_turn_index(c);
    let denied = || anyhow!("No such board for this caller.");
    let board = c.relays.boards.iter_mut().find(|b| b.id == id).ok_or_else(denied)?;
    let author = if caller == board.owner.as_deref() {
      "lead".to_owned()
    } else {
      let (i, j) = board.jobs.iter().enumerate().find(|(_, j)| Some(j.thread.as_str()) == caller).ok_or_else(denied)?;
      format!("{} #{}", j.member, i + 1)
    };
    if let Some(body) = note.map(str::trim).filter(|s| !s.is_empty()) {
      ensure!(body.chars().count() <= 1200, "Use at most 1200 characters per board update.");
      if board.notes.len() == 32 {
        board.notes.pop_front();
      }
      board.notes.push_back((turn, author.clone(), body.to_owned()));
    }
    let tasks = board
      .jobs
      .iter()
      .enumerate()
      .map(|(i, j)| {
        let state = c.tree.relay_latest(&j.thread).map(|r| r.state);
        json!({"worker": format!("{} #{}", j.member, i + 1), "task": j.task, "state": state})
      })
      .collect::<Vec<_>>();
    let notes = board.notes.iter().map(|(_, from, body)| json!({"from":from, "note":body})).collect::<Vec<_>>();
    Ok(json!({"board":id, "group":board.group, "you":author, "tasks":tasks, "notes":notes}).to_string())
  }

  pub(super) fn truncate(&mut self, turn: usize) -> bool {
    self.jobs.retain(|j| j.turn < turn);
    self.notes.retain(|(t, _, _)| *t < turn);
    !self.jobs.is_empty()
  }
}
