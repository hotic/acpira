//! One claimed /compact turn, across two Droid transports. Never load the native session in two workers at once.

#[cfg(all(test, unix))]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use acpira_shared::transcript::{AgentBlock, CompactionBlock, CompactionStatus, SessionStatus, SlashCommand};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{Accepted, AcpSession, AgentProcess, Core, OpenTurn, RpcError, agent_turn_mut};
use crate::acp::transport::process::SpawnSpec;
use crate::acp::vendors::droid_compact;
use crate::i18n::t;

impl AcpSession {
  pub(crate) fn droid_compact_launch(c: &Core) -> Option<&SpawnSpec> {
    if c.state.commands.iter().any(|x| x.name == "compact") {
      return None;
    }
    droid_compact::launch(c.proc.as_ref()?)
  }

  /// Only the live view advertises the fallback: a different or downgraded CLI on restore must not inherit it.
  pub(crate) fn with_droid_compact(c: &Core, merged: Option<Vec<SlashCommand>>) -> Option<Vec<SlashCommand>> {
    if Self::droid_compact_launch(c).is_none() || merged.as_ref().is_some_and(|commands| commands.iter().any(|x| x.name == "compact")) {
      return merged;
    }
    let mut commands = merged.unwrap_or_else(|| c.state.commands.clone());
    commands.push(SlashCommand { name: "compact".into(), description: t("composer.action.compactHint"), ..Default::default() });
    Some(commands)
  }

  pub(super) async fn compact_droid(
    &self,
    proc: &Arc<AgentProcess>,
    turn: &OpenTurn,
    text: &str,
    accepted: &Accepted,
  ) -> Result<Value, RpcError> {
    let spec = droid_compact::launch(proc).ok_or_else(|| RpcError::internal(t("host.noCompact")))?;
    let sid = turn.acp_id.as_deref().ok_or_else(RpcError::connection_closed)?;
    if accepted.forked || !accepted.prepared.attachments.is_empty() {
      return Err(RpcError::internal("Droid compaction only accepts text instructions"));
    }
    let resume = self.session_request(proc, Some(sid)).await;
    let (stop, stopped) = oneshot::channel();
    let (exited, exit) = oneshot::channel();
    {
      let mut c = self.core.lock();
      if !turn.live(&c) {
        return Err(RpcError::connection_closed());
      }
      if c.phase.cancelling.is_some() || c.peer.idle {
        return Ok(json!({ "stopReason": "cancelled" }));
      }
      if c.tree.any_running() || crate::acp::transcript::normalize::has_live_async_task(&c.state) {
        return Err(RpcError::internal("Wait for Droid's background tasks to finish before compacting"));
      }
      let completion = c.compaction.completion.as_mut().ok_or_else(RpcError::cancelled)?;
      completion.native_stop = Some(stop);
      c.compaction.native_exit = Some(exit);
    }
    let reconnect = |why: &str| {
      let mut c = self.core.lock();
      if turn.live(&c) {
        c.status = SessionStatus::Error;
        c.error = Some(why.to_owned());
      }
      RpcError::internal(why)
    };
    let close = proc.request("session/close", json!({ "sessionId": sid }));
    tokio::time::timeout(Duration::from_secs(30), close).await.map_err(|_| reconnect("Droid session/close timed out"))??;
    let instructions = text.trim().strip_prefix("/compact").unwrap_or_default().trim();
    let result = droid_compact::run(spec, sid, instructions, stopped).await;
    drop(exited);
    {
      let mut c = self.core.lock();
      if !turn.live(&c) {
        return Err(RpcError::connection_closed());
      }
      c.compaction.native_exit = None;
      if matches!(result, Ok(true)) {
        if let Some(agent) = agent_turn_mut(&mut c, turn.agent_idx, turn.started_at) {
          agent.blocks.push(AgentBlock::Compaction(CompactionBlock {
            id: format!("droid-compact-{}", turn.started_at),
            status: CompactionStatus::Completed,
            error: None,
          }));
        }
        if let Some(u) = c.state.usage.as_mut() {
          u.compacted_from = Some(u.used);
        }
      }
    }
    // Resume even after a failed summary or Stop. Rebinding to an empty session would lose the original context.
    let (r, _ordered) = tokio::time::timeout(Duration::from_secs(120), proc.request_ordered("session/resume", resume))
      .await
      .map_err(|_| reconnect("Droid session/resume timed out"))?
      .map_err(|e| reconnect(&format!("Droid session/resume: {e}")))?;
    let mut c = self.core.lock();
    if !turn.live(&c) {
      return Err(RpcError::connection_closed());
    }
    self.apply_controls(&mut c, r.get("modes"), r.get("configOptions"));
    result.map(|done| json!({ "stopReason": if done { "end_turn" } else { "cancelled" } })).map_err(|e| RpcError::internal(e.to_string()))
  }
}
