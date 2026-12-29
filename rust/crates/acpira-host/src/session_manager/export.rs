//! Exports: a session as Markdown or JSON under exports/, and the same Markdown copied as text

use anyhow::{Result, anyhow};

use acpira_shared::export_transcript::{ExportInput, ExportLabels, export_file_name, export_markdown, export_text};
use acpira_shared::protocol::ExportFormat;
use acpira_shared::transcript::*;

use super::SessionManager;
use crate::store::record::SessionRecord;
use crate::i18n::t;
use crate::util::{local_stamp, now_iso};

impl SessionManager {
  /// Write the session as Markdown or JSON under exports/. Exporting a transcript that has not changed since the last export
  /// in the same format returns that file again (as long as it still exists) instead of writing a second copy
  /// A session's content as export, copy and read_session see it: the live session first, else its record. A record
  /// that cannot be read answers the same message the viewer would show. A host's own session (remote run) is asked of
  /// its host's engine, so an export still lands on this machine's disk
  pub async fn snapshot(&self, id: &str) -> Result<SessionRecord> {
    if let Some(l) = self.live(id) {
      return Ok(l.to_record());
    }
    if let Some(record) = self.host_record(id).await {
      return record;
    }
    self.deps.store.load_detailed(id).await.map_err(|error| anyhow!(self.record_load_message(id, &error)))
  }

  pub(super) fn agent_name(&self, agent: &AgentId) -> String {
    self.agents().into_iter().find(|a| &a.id == agent).map(|a| a.name).unwrap_or_else(|| agent.clone())
  }

  /// The Markdown both "Export as Markdown" and "Copy as Markdown" produce, labels in the display language, blobs as paths
  fn snapshot_markdown(&self, id: &str, snap: &SessionRecord, agent_name: &str) -> String {
    let labels = ExportLabels {
      user: t("export.label.user"),
      agent: t("export.label.agent"),
      project: t("export.label.project"),
      exported: t("export.label.exported"),
      attachments: t("export.label.attachments"),
      thinking: t("export.label.thinking"),
      compacted: t("export.label.compacted"),
      auto_compact: t("export.label.autoCompact"),
      auto_continue: t("export.label.autoContinue"),
      auto_retry: t("export.label.autoRetry"),
      auto_gate: t("export.label.autoGate"),
      auto_subagents: t("export.label.autoSubagents"),
      error: t("export.label.error"),
    };
    let store = self.deps.store.clone();
    let sid = id.to_owned();
    export_markdown(
      &ExportInput { title: &snap.title, agent_name, cwd: &snap.cwd, exported_at: &now_iso(), turns: &snap.turns },
      &labels,
      &move |name| store.blob_path(&sid, name).map(|p| p.to_string_lossy().into_owned()),
    )
  }

  /// An export's content in `format`: the record as JSON, the Markdown, or the plain text of what was said
  fn snapshot_content(&self, id: &str, snap: &SessionRecord, agent_name: &str, format: ExportFormat) -> Result<String> {
    Ok(match format {
      ExportFormat::Json => serde_json::to_string_pretty(snap)?,
      ExportFormat::Markdown => self.snapshot_markdown(id, snap, agent_name),
      ExportFormat::Text => export_text(
        &ExportInput { title: &snap.title, agent_name, cwd: &snap.cwd, exported_at: "", turns: &snap.turns },
        &t("export.label.user"),
      ),
    })
  }

  /// "Copy as Markdown", or a device's export: the content as text, nothing written
  pub async fn session_markdown(&self, id: &str, format: ExportFormat) -> Result<String> {
    let snap = self.snapshot(id).await?;
    self.snapshot_content(id, &snap, &self.agent_name(&snap.agent), format)
  }

  /// Internal peer variant of `session_markdown`: supports compact (non-pretty) JSON and fork-prefix truncation on the
  /// host so forking an early turn of a large SSH session avoids serializing and transmitting discarded trailing turns.
  pub async fn session_markdown_for_peer(
    &self,
    id: &str,
    format: ExportFormat,
    compact: bool,
    fork_prefix: bool,
    turn_index: Option<i64>,
  ) -> Result<String> {
    if matches!(format, ExportFormat::Json) && fork_prefix && !self.is_host_session(id) {
      let (mut prepared, _) = self.prepare_fork_source(id, turn_index, false).await?;
      if let Some(cut) = prepared.cut {
        prepared.record.turns.truncate(cut + 1);
        if let Some(ref mut subs) = prepared.record.subagents {
          subs.retain(|n| n.core.turn_index as usize <= cut);
        }
      }
      return Ok(if compact { serde_json::to_string(&prepared.record)? } else { serde_json::to_string_pretty(&prepared.record)? });
    }
    let snap = self.snapshot(id).await?;
    if matches!(format, ExportFormat::Json) && compact {
      return Ok(serde_json::to_string(&snap)?);
    }
    self.snapshot_content(id, &snap, &self.agent_name(&snap.agent), format)
  }

  pub async fn export_session(&self, id: &str, format: ExportFormat) -> Result<std::path::PathBuf> {
    let mut exports = self.exports.lock().await;
    let snap = self.snapshot(id).await?;
    let json = serde_json::to_string_pretty(&snap)?;
    let agent_name = self.agent_name(&snap.agent);
    // The fingerprint leaves out the export time stamped into the Markdown; the agent name and the label language are in it,
    // so a renamed agent or a switched display language still writes a fresh file
    let fingerprint = {
      use std::hash::{Hash, Hasher};
      let mut h = std::collections::hash_map::DefaultHasher::new();
      (&json, &agent_name, t("export.label.user")).hash(&mut h);
      h.finish()
    };
    let key = (id.to_owned(), format);
    if let Some((hash, path)) = exports.get(&key)
      && *hash == fingerprint
      && tokio::fs::try_exists(path).await.unwrap_or(false)
    {
      return Ok(path.clone());
    }
    // The JSON is already serialized for the fingerprint
    let content = match format {
      ExportFormat::Json => json,
      _ => self.snapshot_content(id, &snap, &agent_name, format)?,
    };
    let path = self.deps.store.write_export(&export_file_name(&snap.title, format.extension(), &local_stamp()), &content).await?;
    exports.insert(key, (fingerprint, path.clone()));
    Ok(path)
  }
}
