//! A session folder's files as the pages read them (the desktop tool panel, @ search, attached images): this
//! machine's disk, or the SSH host the folder is on (`ssh://<alias>/<path>`, docs/dev/remote.md). On a host the
//! helper's `project` op runs the same `project_files` / `node_files` code there, so an `ssh://` folder is never taken
//! for a local path. Reads of a session folder outside the agent go through here (`tests::no_direct_folder_io`)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use acpira_shared::protocol::{FileHit, ProjectChange, ProjectEditOp, ProjectEntry, ScmAsk, ScmReply};
use acpira_shared::remote::parse_remote_folder;
use serde_json::{Value, json};

use crate::project_files::{self, ProjectError};
use crate::remote_seam::{RemoteClientPort, RemoteConnector};

/// How long a page's read waits for the host's connection to come (back) up
const CONNECT_WAIT: Duration = Duration::from_secs(20);

/// One window of a host file copied here (`Workspace::copy_file_to`); the helper caps a window at its own `MAX_READ`
const COPY_WINDOW: u64 = if cfg!(test) { 64 * 1024 } else { 8 * 1024 * 1024 };

pub enum Workspace {
  Local(PathBuf),
  Remote { client: Arc<dyn RemoteClientPort>, path: PathBuf },
}

/// The folder's own path: the host's for a folder on an SSH host (what the agent's edits name)
pub fn folder_path(folder: &str) -> PathBuf {
  match parse_remote_folder(folder) {
    Some(f) => PathBuf::from(f.path),
    None => PathBuf::from(folder),
  }
}

pub fn is_remote(folder: &str) -> bool {
  parse_remote_folder(folder).is_some()
}

/// SCM identifies a repository by path alone. Strip SSH aliases only after matching the session's host.
pub(crate) fn scm_folders(root: &str, others: Vec<String>) -> Vec<PathBuf> {
  match parse_remote_folder(root) {
    Some(host) => others.iter().filter_map(|f| parse_remote_folder(f)).filter(|f| f.alias == host.alias).map(|f| PathBuf::from(f.path)).collect(),
    None => others.into_iter().filter(|f| !acpira_shared::remote::is_remote_folder(f)).map(PathBuf::from).collect(),
  }
}

/// Where a process for a session folder starts: the folder, or this machine's home for one on an SSH host
pub fn process_folder(folder: String) -> String {
  if is_remote(&folder) { crate::store::data_dir::home_dir().to_string_lossy().into_owned() } else { folder }
}

impl Workspace {
  /// The workspace of a session folder; one on an SSH host connects first when it is not connected
  pub async fn open<C: RemoteConnector + ?Sized>(folder: &str, connections: Option<&C>) -> Result<Workspace, ProjectError> {
    let Some(f) = parse_remote_folder(folder) else { return Ok(Workspace::Local(PathBuf::from(folder))) };
    let connections = connections.ok_or_else(|| ProjectError::Other("this engine has no SSH connections".into()))?;
    let client = connections.ensure(f.alias, CONNECT_WAIT).await.map_err(|e| ProjectError::Other(format!("{e:#}")))?;
    Ok(Workspace::Remote { client, path: PathBuf::from(f.path) })
  }

  pub fn path(&self) -> &Path {
    match self {
      Workspace::Local(p) | Workspace::Remote { path: p, .. } => p,
    }
  }

  /// One `project` op on the host; its `error` comes back as the local one would
  async fn call(client: &dyn RemoteClientPort, root: &Path, op: &str, mut a: Value) -> Result<Value, ProjectError> {
    a["op"] = json!(op);
    a["cwd"] = json!(root);
    let r = client.call("project".into(), a).await.map_err(ProjectError::Other)?;
    match r.value.get("error").and_then(Value::as_str) {
      Some(code) => Err(ProjectError::from_code(code)),
      None => Ok(r.value),
    }
  }

  fn field<T: serde::de::DeserializeOwned + Default>(v: &Value, key: &str) -> T {
    v.get(key).and_then(|x| serde_json::from_value(x.clone()).ok()).unwrap_or_default()
  }

  pub async fn list_dir(&self, rel: &str) -> Result<Vec<ProjectEntry>, ProjectError> {
    match self {
      Workspace::Local(root) => project_files::list_dir(root, rel).await,
      Workspace::Remote { client, path } => Self::call(client.as_ref(), path, "listDir", json!({ "rel": rel })).await.map(|v| Self::field(&v, "entries")),
    }
  }

  /// A change from the tool panel's tree (`project_files::edit`): a delete goes to this computer's trash, and is final
  /// on a host
  pub async fn edit(&self, edit: &ProjectEditOp) -> Result<(), ProjectError> {
    match self {
      Workspace::Local(root) => project_files::edit(root, edit, true).await,
      Workspace::Remote { client, path } => Self::call(client.as_ref(), path, "edit", json!({ "edit": edit })).await.map(drop),
    }
  }

  pub async fn git_marks(&self) -> BTreeMap<String, String> {
    match self {
      Workspace::Local(root) => project_files::git_marks(root).await,
      Workspace::Remote { client, path } => Self::call(client.as_ref(), path, "gitMarks", json!({})).await.map(|v| Self::field(&v, "marks")).unwrap_or_default(),
    }
  }

  /// A file of the folder by its relative path, or an explicit local path (a plan or session-edited file outside the project),
  /// as the viewer shows it (`project_files::read_text`)
  pub async fn read_text(&self, rel: &str) -> Result<String, ProjectError> {
    match self {
      Workspace::Local(root) => project_files::read_text(&project_files::resolve_read(root, rel)?).await,
      Workspace::Remote { client, path } => Self::call(client.as_ref(), path, "readText", json!({ "rel": rel })).await.map(|v| Self::field(&v, "text")),
    }
  }

  pub async fn head_text(&self, rel: &str) -> Option<String> {
    if Path::new(rel).is_absolute() {
      return None;
    }
    match self {
      Workspace::Local(root) => project_files::head_text(root, rel).await,
      Workspace::Remote { client, path } => Self::call(client.as_ref(), path, "headText", json!({ "rel": rel })).await.ok().and_then(|v| Self::field(&v, "text")),
    }
  }

  /// One ask of the source control tab (`scm::run`) over the session folder and its siblings on the same host.
  pub async fn scm(&self, others: &[PathBuf], ask: ScmAsk) -> Result<ScmReply, String> {
    match self {
      Workspace::Local(root) => {
        let folders: Vec<PathBuf> = std::iter::once(root.clone()).chain(others.iter().cloned()).collect();
        crate::scm::run(&folders, ask, true).await
      }
      Workspace::Remote { client, path } => {
        let v = Self::call(client.as_ref(), path, "scm", json!({ "ask": ask, "others": others })).await.map_err(|e| e.code())?;
        Ok(Self::field(&v, "reply"))
      }
    }
  }

  pub async fn session_changes(&self, bases: Vec<(String, Option<String>)>) -> Vec<ProjectChange> {
    match self {
      Workspace::Local(root) => project_files::session_changes(root, bases).await,
      Workspace::Remote { client, path } => {
        let mut files = Vec::new();
        for batch in batch_session_bases(bases, SESSION_CHANGES_BATCH_BYTES) {
          if let Ok(v) = Self::call(client.as_ref(), path, "sessionChanges", json!({ "bases": batch })).await {
            files.extend(Self::field::<Vec<ProjectChange>>(&v, "files"));
          }
        }
        files
      }
    }
  }

  /// @ search over a folder on an SSH host (`node_files` there). A local folder is the shell's to search
  pub async fn search_files(&self, query: &str) -> Vec<FileHit> {
    match self {
      Workspace::Local(_) => vec![],
      Workspace::Remote { client, path } => {
        Self::call(client.as_ref(), path, "searchFiles", json!({ "query": query })).await.map(|v| Self::field(&v, "files")).unwrap_or_default()
      }
    }
  }

  /// A regular file's size and modification time in ms, to tell whether a copy read earlier is still current; None when
  /// it is missing or no file
  pub async fn file_stamp(&self, path: &Path) -> Option<(u64, u64)> {
    match self {
      Workspace::Local(_) => {
        let meta = tokio::fs::metadata(path).await.ok().filter(|m| m.is_file())?;
        let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
        Some((meta.len(), mtime))
      }
      Workspace::Remote { client, .. } => {
        let st = client.call("stat".into(), json!({ "path": path })).await.ok()?;
        if st.value.get("kind").and_then(Value::as_str) != Some("file") {
          return None;
        }
        Some((st.value.get("size").and_then(Value::as_u64)?, st.value.get("mtimeMs").and_then(Value::as_u64).unwrap_or(0)))
      }
    }
  }

  /// Whether the folder itself answers: tells a file missing on the host from a host that cannot be asked
  pub async fn reachable(&self) -> bool {
    match self {
      Workspace::Local(_) => true,
      Workspace::Remote { client, path } => client.call("stat".into(), json!({ "path": path })).await.is_ok(),
    }
  }

  /// A regular file of `size` bytes copied whole to `dest` on this machine; a host's comes in windows, so its size
  /// never sits in memory. `dest` is left as far as it got on a failure
  pub async fn copy_file_to(&self, path: &Path, size: u64, dest: &Path) -> Result<(), String> {
    match self {
      Workspace::Local(_) => tokio::fs::copy(path, dest).await.map(|_| ()).map_err(|e| e.to_string()),
      Workspace::Remote { client, .. } => {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::File::create(dest).await.map_err(|e| e.to_string())?;
        let mut offset = 0u64;
        while offset < size {
          let r = client.call("read".into(), json!({ "path": path, "offset": offset, "len": COPY_WINDOW })).await?;
          // The file shrank under the copy: an empty window would loop forever
          if r.data.is_empty() {
            return Err(format!("{} ended at {offset} of {size} bytes", path.display()));
          }
          file.write_all(&r.data).await.map_err(|e| e.to_string())?;
          offset += r.data.len() as u64;
        }
        file.flush().await.map_err(|e| e.to_string())
      }
    }
  }

  /// An image file the user attached by its path, at most `max` bytes; None when it is missing, larger or unreadable
  pub async fn read_file(&self, path: &Path, max: u64) -> Option<Vec<u8>> {
    match self {
      Workspace::Local(_) => {
        let meta = tokio::fs::metadata(path).await.ok()?;
        if meta.len() > max {
          return None;
        }
        tokio::fs::read(path).await.ok()
      }
      Workspace::Remote { client, .. } => {
        let st = client.call("stat".into(), json!({ "path": path })).await.ok()?;
        if st.value.get("size").and_then(Value::as_u64)? > max {
          return None;
        }
        client.call("read".into(), json!({ "path": path })).await.ok().map(|r| r.data)
      }
    }
  }
}

/// Target serialized JSON size per remote `sessionChanges` batch: stays well under `wire::MAX_LINE` (4 MiB)
const SESSION_CHANGES_BATCH_BYTES: usize = 1024 * 1024;

/// Split `sessionChanges` `(path, base)` pairs into batches whose serialized JSON fits comfortably inside `max_batch_bytes`.
/// A single base exceeding the batch cap drops its base text (matching `project_files::session_changes` fallback for oversized bases)
fn batch_session_bases(bases: Vec<(String, Option<String>)>, max_batch_bytes: usize) -> Vec<Vec<(String, Option<String>)>> {
  let mut batches: Vec<Vec<(String, Option<String>)>> = Vec::new();
  let mut cur: Vec<(String, Option<String>)> = Vec::new();
  let mut cur_bytes = 0usize;
  for (path, base) in bases {
    let mut item = (path, base);
    let mut item_bytes = serde_json::to_string(&item).map(|s| s.len()).unwrap_or(usize::MAX);
    if item_bytes > max_batch_bytes && item.1.is_some() {
      item.1 = None;
      item_bytes = serde_json::to_string(&item).map(|s| s.len()).unwrap_or(0);
    }
    if !cur.is_empty() && cur_bytes.saturating_add(item_bytes) > max_batch_bytes {
      batches.push(std::mem::take(&mut cur));
      cur_bytes = 0;
    }
    cur_bytes = cur_bytes.saturating_add(item_bytes);
    cur.push(item);
  }
  if !cur.is_empty() {
    batches.push(cur);
  }
  batches
}

#[cfg(test)]
mod tests {
  use std::path::Path;

  /// Calls that hand out a session's folder, and the files allowed to make them: every use there was checked to go
  /// through `Workspace` (or `process_folder`, `is_remote`) or to treat the folder only as a name. A new file on this
  /// list is a decision: read the folder through `Workspace` first
  const FOLDER_CALLERS: &[(&str, &[&str])] = &[
    (".session_cwd(", &["bridge_core.rs", "bridge_core/files.rs", "session_manager/projects.rs"]),
    (
      "folder_for(",
      &[
        "bridge_core.rs",
        "bridge_core/files.rs",
        "bridge_core/ready.rs",
        "runtime.rs",
        "session_manager/agents.rs",
        "session_manager/open.rs",
        "session_manager/projects.rs",
        "session_manager/records.rs",
      ],
    ),
  ];

  #[test]
  fn no_direct_folder_io() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found: Vec<(String, String)> = vec![];
    let mut stack = vec![src.clone()];
    while let Some(dir) = stack.pop() {
      for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
          stack.push(p);
        } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("workspace.rs") {
          let text = std::fs::read_to_string(&p).unwrap();
          let name = p.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
          for (needle, _) in FOLDER_CALLERS {
            if text.contains(needle) {
              found.push(((*needle).to_owned(), name.clone()));
            }
          }
        }
      }
    }
    let unexpected: Vec<&(String, String)> =
      found.iter().filter(|(needle, file)| !FOLDER_CALLERS.iter().any(|(n, files)| n == needle && files.contains(&file.as_str()))).collect();
    assert!(unexpected.is_empty(), "a session folder is used here outside `Workspace`: {unexpected:?}");
  }

  // A host file larger than one window arrives whole; one shorter than its stat said fails instead of looping.
  // The helper takes POSIX absolute paths (it runs on the SSH host); a Windows temp dir is not one
  #[cfg(unix)]
  #[tokio::test]
  async fn a_host_file_is_copied_here_in_windows() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("big.bin");
    let bytes: Vec<u8> = (0..super::COPY_WINDOW * 2 + 5).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &bytes).unwrap();
    let (client, _) = crate::remote::client::test_channel(64 * 1024, std::time::Duration::ZERO).await;
    let ws = super::Workspace::Remote { client: std::sync::Arc::new(client), path: dir.path().to_path_buf() };
    let dest = dir.path().join("copy.bin");
    ws.copy_file_to(&src, bytes.len() as u64, &dest).await.unwrap();
    assert!(std::fs::read(&dest).unwrap() == bytes);
    assert!(ws.reachable().await);
    assert!(ws.file_stamp(&dir.path().join("gone.bin")).await.is_none());
    assert!(ws.copy_file_to(&src, bytes.len() as u64 + 1, &dest).await.is_err());
  }

  #[test]
  fn session_change_bases_batch_under_budget_and_drop_single_oversized_base() {
    assert!(super::batch_session_bases(vec![], 1024).is_empty());
    let small_a = ("a.txt".to_owned(), Some("a".repeat(400)));
    let small_b = ("b.txt".to_owned(), Some("b".repeat(400)));
    let huge = ("huge.txt".to_owned(), Some("h".repeat(1500)));
    let small_c = ("c.txt".to_owned(), Some("c".repeat(400)));
    let batches = super::batch_session_bases(vec![small_a, small_b, huge, small_c], 1000);
    assert_eq!(batches.len(), 2);
    // `huge`'s base is dropped to None (~17 bytes), so it fits alongside `small_a` and `small_b` in batch 0
    assert_eq!(batches[0].len(), 3);
    assert_eq!(batches[0][2], ("huge.txt".to_owned(), None));
    assert_eq!(batches[1].len(), 1);
    assert_eq!(batches[1][0].0, "c.txt");
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn remote_scm_follows_project_folder_edits() {
    use acpira_shared::protocol::ScmAsk;

    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    let web = dir.path().join("web");
    for repo in [&main, &web] {
      assert!(std::process::Command::new("git").args(["init", "-q"]).arg(repo).status().unwrap().success());
    }
    std::fs::write(web.join("site.txt"), "new").unwrap();
    let (client, _) = crate::remote::client::test_channel(64 * 1024, std::time::Duration::ZERO).await;
    let ws = super::Workspace::Remote { client: std::sync::Arc::new(client), path: main };
    assert_eq!(ws.scm(&[], ScmAsk::Repos).await.unwrap().repos.unwrap().len(), 1);
    let repo = web.to_string_lossy().into_owned();
    let mixed = vec!["/local".to_owned(), "ssh://other/unrelated".to_owned(), format!("ssh://example-host{repo}")];
    assert_eq!(super::scm_folders("/work", mixed.clone()), [Path::new("/local")]);
    let others = super::scm_folders("ssh://example-host/work", mixed);
    assert_eq!(others, [web]);
    let repos = ws.scm(&others, ScmAsk::Repos).await.unwrap().repos.unwrap();
    assert_eq!(repos.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["main", "web"]);
    let stage = ScmAsk::Stage { repo: repo.clone(), paths: vec!["site.txt".into()] };
    let status = ws.scm(&others, stage).await.unwrap().status.unwrap();
    assert_eq!(status.staged[0].path, "site.txt");
    assert_eq!(ws.scm(&[], ScmAsk::Status { repo }).await.unwrap_err(), "outside");
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn remote_session_changes_handles_large_combined_bases_without_dropping_the_channel() {
    let dir = tempfile::tempdir().unwrap();
    let mut bases = Vec::new();
    // 6 files x 900 KiB each (~5.4 MiB total, exceeding wire::MAX_LINE if sent in one request)
    for i in 0..6 {
      let file = dir.path().join(format!("f{i}.txt"));
      let base = format!("{}\n", "a".repeat(900 * 1024));
      let now = format!("{}\nextra\n", "a".repeat(900 * 1024));
      std::fs::write(&file, &now).unwrap();
      bases.push((file.to_string_lossy().into_owned(), Some(base)));
    }
    let (client, _) = crate::remote::client::test_channel(64 * 1024, std::time::Duration::ZERO).await;
    let ws = super::Workspace::Remote { client: std::sync::Arc::new(client), path: dir.path().to_path_buf() };
    let changes = ws.session_changes(bases).await;
    assert_eq!(changes.len(), 6);
    assert!(changes.iter().all(|c| c.add == 1 && c.del == 0), "{changes:?}");
    assert!(ws.reachable().await, "channel stayed healthy across batched sessionChanges");
  }
}
