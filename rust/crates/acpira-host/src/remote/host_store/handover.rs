//! An explicit handover waits for the last record and blobs. A periodic copy is allowed to defer a busy
//! store, but a handover cannot acknowledge that as a save.

use super::{CopyStamp, Duration, HostMirror, Result, anyhow, json, owned_elsewhere};

impl HostMirror {
  pub(crate) async fn upload_for_handover(&self, alias: &str, id: &str) -> Result<()> {
    let _sync = self.sync_lock.lock().await;
    let client = self.connections.client(alias).ok_or_else(|| anyhow!("host disconnected"))?;
    let key = (alias.to_owned(), id.to_owned());
    self.state.lock().synced.remove(&key);
    self.push(&client, alias, id).await?;
    if !self.state.lock().synced.contains_key(&key) {
      return Err(anyhow!("the final session copy did not reach the host"));
    }
    Ok(())
  }

  /// A dropped channel gives no answer about ownership. Keep the fence until the host can answer again.
  pub(crate) async fn await_handover(&self, alias: &str, id: &str) -> bool {
    let started = tokio::time::Instant::now();
    loop {
      tokio::time::sleep(Duration::from_millis(300)).await;
      if self.state.lock().stopped { return false; }
      if let Some(client) = self.connections.client(alias)
        && let Ok(reply) = client.call("storeStat", json!({ "ids": [id] })).await
        && let Some(value) = reply.value["records"].get(id)
        && let Ok(stamp) = serde_json::from_value::<CopyStamp>(value.clone())
      {
        if owned_elsewhere(&stamp) { return true; }
        if started.elapsed() >= Duration::from_secs(15) { return false; }
      }
    }
  }

  pub(crate) async fn finish_handover(&self, alias: &str, id: &str) {
    let _sync = self.sync_lock.lock().await;
    if let Some(client) = self.connections.client(alias) && let Err(e) = self.reconcile(&client, alias, id).await {
      (self.log)(&format!("host store: {alias}: {id} reconciliation deferred: {e:#}"));
      self.requeue(alias, [id.to_owned()].into());
      self.schedule();
    }
  }
}
