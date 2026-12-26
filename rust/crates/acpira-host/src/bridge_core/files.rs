//! Files a page opens, stages or searches: paths resolved against the session's folders, SSH host files copied in first

use std::path::Path;
use std::sync::Arc;

use acpira_shared::protocol::{FileHit, HostMsg, ProjectBase};
use acpira_shared::remote::normalize_remote_path;
use acpira_shared::sidecar::ToastOpen;

use super::{BridgeCore, REMOTE_OPEN_MAX, spawn_on};
use crate::acp::transcript::normalize::file_url_to_path;
use crate::i18n::{t, tp};
use crate::project_files;
use crate::store::data_dir::{home_dir, normalize};

impl BridgeCore {
  pub(super) async fn on_open_file(self: &Arc<Self>, session_id: String, path: String, line: Option<i64>, reveal: bool, download: bool, default_app: bool) -> anyhow::Result<()> {
    let (manager, platform) = (&self.manager, &self.platform);
    // Tool references are relative to the session they came from; a view showing another session ignores them
    let Some(active) = self.viewer.active_id().filter(|a| *a == session_id) else { return Ok(()) };
    let Some(cwd) = manager.session_cwd(&active) else { return Ok(()) };
    // A file on an SSH host opens as a read-only copy fetched here, so the editor of choice works with the file the
    // agent names; the copy has no folder worth revealing. A local-run CLI's own file (plans, step media under
    // ~/.gemini or <data_root>) lives on this machine and opens here directly. Download copies the host's file into
    // this machine's Downloads folder; a file already here is shown where it is
    let reveal = reveal || (download && !crate::workspace::is_remote(&cwd));
    if let Some(f) = acpira_shared::remote::parse_remote_folder(&cwd) {
      if default_app {
        platform.toast("info", &tp("host.remoteFile", &[("path", &path), ("host", &f.alias)]));
        return Ok(());
      }
      let named = if crate::platform::file_url::is_file_url(&path) { file_url_to_path(&path) } else { Some(path.clone()) };
      if let Some(local) = named.as_deref().and_then(|p| manager.local_cli_path(&active, &cwd, p)) {
        self.open_local_file(&local.to_string_lossy(), line, reveal || download, false).await;
        return Ok(());
      }
      let root = manager.data_root();
      let host_path = named
        .filter(|p| !reveal && *p != "~" && !p.starts_with("~/"))
        .and_then(|p| normalize_remote_path(&crate::acp::local_run::stand::resolve_host_path(&f.alias, &f.path, &root, &p)));
      let Some(host_path) = host_path else {
        platform.toast("info", &tp("host.remoteFile", &[("path", &path), ("host", &f.alias)]));
        return Ok(());
      };
      let core = self.clone();
      if download {
        spawn_on(self.wire, async move { core.download_remote_file(cwd, f.alias, host_path).await });
        return Ok(());
      }
      let copy = remote_copy_path(&manager.data_root(), &f.alias, &host_path);
      spawn_on(self.wire, async move { core.open_remote_file(cwd, f.alias, host_path, copy, line.filter(|l| *l > 0)).await });
      return Ok(());
    }
    let resolved = if crate::platform::file_url::is_file_url(&path) {
      file_url_to_path(&path).ok_or_else(|| anyhow::anyhow!("File URL must be absolute"))
    } else {
      Ok(normalize(&resolve_open_path(&cwd, &path)).to_string_lossy().into_owned())
    };
    match resolved {
      Ok(mut p) => {
        let missing = |p: &str| {
          let p = p.to_owned();
          async move { tokio::fs::metadata(&p).await.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) }
        };
        // The session folder wins. A name missing there may be relative to another folder of the project, or lead
        // with a folder further up (`acpira-web/out/x.mp4` said from `acpira/rust`): the first that exists opens
        if missing(&p).await {
          let roots: Vec<String> = std::iter::once(cwd.clone())
            .chain(manager.categories().other_folders(&cwd).into_iter().filter(|f| !crate::workspace::is_remote(f)).map(|f| crate::workspace::folder_path(&f).to_string_lossy().into_owned()))
            .collect();
          for cand in fallback_open_paths(&roots, &path) {
            if !missing(&cand).await {
              p = cand;
              break;
            }
          }
        }
        self.open_local_file(&p, line, reveal, default_app).await;
      }
      Err(e) => platform.toast("error", &e.to_string()),
    }
    Ok(())
  }

  async fn open_local_file(&self, p: &str, line: Option<i64>, reveal: bool, default_app: bool) {
    // Localize a missing link before the OS opener returns its own untranslated error.
    if tokio::fs::metadata(p).await.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
      self.platform.toast("error", &tp("host.fileMissing", &[("path", p)]));
      return;
    }
    let res = if reveal {
      self.platform.reveal_in_os(p).await
    } else if default_app {
      self.platform.open_default_app(p).await
    } else {
      self.platform.open_resolved_file(p, line.filter(|l| *l > 0)).await
    };
    if let Err(e) = res {
      self.platform.toast("error", &e.to_string());
    }
  }

  pub(super) async fn on_search_files(self: &Arc<Self>, query: String, seq: i64) -> anyhow::Result<()> {
    let (manager, platform) = (&self.manager, &self.platform);
    // Always answer, even on failure: the webview holds a promise per seq
    let root = manager.folder_for(Some(&self.viewer), None);
    // A folder on an SSH host is searched there; the shell's own search only knows this machine
    if let Some(root) = root.clone().filter(|r| crate::workspace::is_remote(r)) {
      let core = self.clone();
      spawn_on(self.wire, async move {
        let files = match core.workspace(Some(root)).await {
          Ok(ws) => ws.search_files(&query).await,
          Err(_) => vec![],
        };
        core.post_now(HostMsg::Files { seq, files });
      });
      return Ok(());
    }
    let files: Vec<FileHit> = match platform.search_files(root.as_deref(), &query).await {
      Ok(f) => f,
      Err(e) => {
        platform.log(&format!("searchFiles failed: {e}"));
        vec![]
      }
    };
    self.post_now(HostMsg::Files { seq, files });
    Ok(())
  }

  pub(super) async fn on_image_blob(self: &Arc<Self>, session_id: String, path: String, seq: i64, shown: bool) -> anyhow::Result<()> {
    let manager = &self.manager;
    let (core, cwd) = (self.clone(), manager.session_cwd(&session_id));
    spawn_on(self.wire, async move {
      let blob = async {
        // A paired device may stage only what the session shows, never any path of this machine
        if shown && !core.manager.shows_file(&session_id, &path) {
          return None;
        }
        let cwd = cwd?;
        let (ws, resolved) = core.stage_target(&session_id, &cwd, &path).await.ok()?;
        core.manager.stage_file(&session_id, &ws, &resolved).await
      }
      .await;
      core.post_now(HostMsg::ImageBlob { seq, blob });
    });
    Ok(())
  }

  pub(super) async fn on_stage_file(self: &Arc<Self>, session_id: String, path: String, seq: i64) -> anyhow::Result<()> {
    let manager = &self.manager;
    let (core, cwd) = (self.clone(), manager.session_cwd(&session_id));
    spawn_on(self.wire, async move {
      let staged = async {
        let cwd = cwd.ok_or_else(|| project_files::ProjectError::Other("noProject".into()))?;
        let (ws, resolved) = core.stage_target(&session_id, &cwd, &path).await?;
        core.manager.stage_any_file(&session_id, &ws, &resolved).await
      }
      .await;
      let msg = match staged {
        Ok((blob, size)) => HostMsg::StagedFile { seq, blob: Some(blob), size: Some(size), error: None },
        Err(e) => HostMsg::StagedFile { seq, blob: None, size: None, error: Some(e.code()) },
      };
      core.post_now(msg);
    });
    Ok(())
  }

  pub(super) async fn on_project_file(self: &Arc<Self>, session_id: String, path: String, base: Option<ProjectBase>, seq: i64) -> anyhow::Result<()> {
    let manager = &self.manager;
    let (core, mut root) = (self.clone(), manager.session_cwd(&session_id));
    let mut local_cli = false;
    // Resolve file URLs, `~` and relative `..` segments against the session's folder so a file outside the project
    // reaches `resolve_read` as a clean absolute path, while a path inside `root` (or another project folder) shortens
    // to its relative path so git marks and HEAD lookups apply. A local-run CLI's own file in an SSH session reads
    // from this machine rather than the host
    let path = match root.clone() {
      Some(r) if crate::workspace::is_remote(&r) => {
        let named = if crate::platform::file_url::is_file_url(&path) {
          match file_url_to_path(&path) {
            Some(p) => p,
            None => {
              core.post_now(HostMsg::ProjectFile { seq, text: None, hunks: vec![], error: Some(project_files::ProjectError::Outside.code()) });
              return Ok(());
            }
          }
        } else {
          path
        };
        if let Some(local) = manager.local_cli_path(&session_id, &r, &named) {
          local_cli = true;
          local.to_string_lossy().into_owned()
        } else if let Some(f) = acpira_shared::remote::parse_remote_folder(&r) {
          let resolved = resolve_remote_project_path(&f.alias, &f.path, &manager.data_root(), &named);
          // SCM opens a sibling repository's files by absolute path. HEAD reads need that folder and a relative path.
          if resolved.starts_with('/') && let Some((folder, rel)) = remote_sibling_file(&f.alias, manager.categories().other_folders(&r), &resolved) {
            root = Some(folder);
            rel.to_owned()
          } else {
            resolved
          }
        } else {
          named
        }
      }
      Some(r) => {
        let named = if crate::platform::file_url::is_file_url(&path) {
          match file_url_to_path(&path) {
            Some(p) => p,
            None => {
              core.post_now(HostMsg::ProjectFile { seq, text: None, hunks: vec![], error: Some(project_files::ProjectError::Outside.code()) });
              return Ok(());
            }
          }
        } else {
          path
        };
        let others = manager.categories().other_folders(&r);
        let (other_root, resolved) = resolve_local_project_path(&r, &others, &named);
        if let Some(f) = other_root {
          root = Some(f);
        }
        resolved
      }
      None => path,
    };
    // The session's base is looked up now, while its view is at hand
    let session_base = match root.as_ref().filter(|_| !local_cli) {
      Some(r) => {
        let abs = crate::workspace::folder_path(r).join(&path);
        manager.edit_bases(&session_id).await.into_iter().find(|(p, _)| Path::new(p) == abs).and_then(|(_, b)| b)
      }
      None => None,
    };
    spawn_on(self.wire, async move {
      let ws = if local_cli {
        crate::workspace::Workspace::Local(core.manager.data_root())
      } else {
        match core.workspace(root).await {
          Ok(ws) => ws,
          Err(e) => {
            core.post_now(HostMsg::ProjectFile { seq, text: None, hunks: vec![], error: Some(e.code()) });
            return;
          }
        }
      };
      let text = match ws.read_text(&path).await {
        Ok(text) => text,
        Err(e) => {
          core.post_now(HostMsg::ProjectFile { seq, text: None, hunks: vec![], error: Some(e.code()) });
          return;
        }
      };
      let base_text = if local_cli {
        None
      } else {
        match base {
          Some(ProjectBase::Session) => session_base,
          Some(ProjectBase::Head) => ws.head_text(&path).await.or(session_base),
          None => None,
        }
      };
      let (text, hunks) = match base_text {
        Some(b) => tokio::task::spawn_blocking(move || {
          let h = project_files::hunks(&b, &text);
          (text, h)
        })
        .await
        .unwrap_or_default(),
        None => (text, vec![]),
      };
      core.post_now(HostMsg::ProjectFile { seq, text: Some(text), hunks, error: None });
    });
    Ok(())
  }

  /// Where a staging request reads from: a local-run CLI's own file on this machine stays on a local workspace even
  /// when the session folder is on an SSH host
  async fn stage_target(&self, session_id: &str, cwd: &str, path: &str) -> Result<(crate::workspace::Workspace, std::path::PathBuf), project_files::ProjectError> {
    let named = if crate::platform::file_url::is_file_url(path) {
      file_url_to_path(path).ok_or(project_files::ProjectError::Outside)?
    } else {
      path.to_owned()
    };
    if let Some(local) = self.manager.local_cli_path(session_id, cwd, &named) {
      return Ok((crate::workspace::Workspace::Local(self.manager.data_root()), local));
    }
    let resolved = self.staged_path(cwd, &named).ok_or(project_files::ProjectError::Outside)?;
    let ws = self.workspace(Some(cwd.to_owned())).await?;
    Ok((ws, resolved))
  }

  /// A session folder's files (`workspace.rs`); "noProject" without one
  /// The file a staging request names, read against the session's folder: a file URL or a path, `~` for this machine's
  /// home. On an SSH host the host's own path (the Claude stand-in moved back, a relative one read against the host
  /// folder, `/` joins even on a Windows engine); `~` would name this machine's home there, so it is refused
  fn staged_path(&self, cwd: &str, path: &str) -> Option<std::path::PathBuf> {
    let named = if crate::platform::file_url::is_file_url(path) { file_url_to_path(path)? } else { path.to_owned() };
    match acpira_shared::remote::parse_remote_folder(cwd) {
      Some(f) => {
        if named == "~" || named.starts_with("~/") {
          return None;
        }
        let resolved = crate::acp::local_run::stand::resolve_host_path(&f.alias, &f.path, &self.manager.data_root(), &named);
        Some(std::path::PathBuf::from(normalize_remote_path(&resolved)?))
      }
      None => Some(normalize(&resolve_open_path(cwd, &named))),
    }
  }

  pub(super) async fn workspace(&self, root: Option<String>) -> Result<crate::workspace::Workspace, project_files::ProjectError> {
    let root = root.ok_or_else(|| project_files::ProjectError::Other("noProject".into()))?;
    crate::workspace::Workspace::open(&root, Some(&self.connections)).await
  }

  /// A file on an SSH host fetched into its read-only copy here (`remote_copy_path`), then opened as a local file is. Every
  /// open fetches again, so the copy shows the host's file as it is now
  async fn open_remote_file(&self, folder: String, alias: String, host_path: String, copy: std::path::PathBuf, line: Option<i64>) {
    let ws = match self.workspace(Some(folder)).await {
      Ok(ws) => ws,
      Err(e) => {
        self.platform.log(&format!("openFile {alias}:{host_path}: {e:?}"));
        self.platform.toast("error", &tp("host.remoteFileFailed", &[("path", &host_path), ("host", &alias)]));
        return;
      }
    };
    let Some(bytes) = ws.read_file(Path::new(&host_path), REMOTE_OPEN_MAX).await else {
      self.remote_file_failed(&ws, &alias, &host_path).await;
      return;
    };
    let res = match write_read_only(&copy, &bytes).await {
      Ok(()) => self.platform.open_resolved_file(&copy.to_string_lossy(), line).await,
      Err(e) => Err(e.into()),
    };
    if let Err(e) = res {
      self.platform.toast("error", &e.to_string());
    }
  }

  /// Why a host file did not come: the host answers but has no such file (a name the agent got wrong), or anything else
  async fn remote_file_failed(&self, ws: &crate::workspace::Workspace, alias: &str, host_path: &str) {
    let missing = ws.file_stamp(Path::new(host_path)).await.is_none() && ws.reachable().await;
    let key = if missing { "host.remoteFileMissing" } else { "host.remoteFileFailed" };
    self.platform.toast("error", &tp(key, &[("path", host_path), ("host", alias)]));
  }

  /// A file on an SSH host copied into this machine's Downloads folder, under a name no file there has. Not opened on
  /// its own: the toast names it and offers Open and a reveal, as an export's does
  async fn download_remote_file(&self, folder: String, alias: String, host_path: String) {
    let failed = || self.platform.toast("error", &tp("host.remoteFileFailed", &[("path", &host_path), ("host", &alias)]));
    let ws = match self.workspace(Some(folder)).await {
      Ok(ws) => ws,
      Err(e) => {
        self.platform.log(&format!("download {alias}:{host_path}: {e:?}"));
        return failed();
      }
    };
    let Some((size, _)) = ws.file_stamp(Path::new(&host_path)).await else {
      return self.remote_file_failed(&ws, &alias, &host_path).await;
    };
    let name = safe_name(host_path.rsplit('/').next().unwrap_or_default());
    // A copy that takes a while says so at its start; a small one is there before the toast would be read
    if size > REMOTE_OPEN_MAX {
      self.platform.toast("info", &tp("host.downloading", &[("name", &name), ("host", &alias)]));
    }
    let dir = downloads_dir();
    let part = dir.join(format!(".{}.part", uuid::Uuid::new_v4().simple()));
    let copied = async {
      tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
      ws.copy_file_to(Path::new(&host_path), size, &part).await?;
      let dest = free_name(&dir, &name).await;
      tokio::fs::rename(&part, &dest).await.map_err(|e| e.to_string())?;
      Ok::<_, String>(dest)
    }
    .await;
    match copied {
      Ok(dest) => {
        let p = dest.to_string_lossy().into_owned();
        let open = ToastOpen { label: t("host.exportOpen"), path: p.clone(), reveal: Some(t("session.project.revealFolder")) };
        self.platform.toast_with("info", &tp("host.downloaded", &[("path", &p)]), Some(open));
      }
      Err(e) => {
        let _ = tokio::fs::remove_file(&part).await;
        self.platform.log(&format!("download {alias}:{host_path}: {e}"));
        failed();
      }
    }
  }
}

/// One path segment of a host as a local file name: a control character or one Windows refuses becomes `_`, and a name
/// of dots alone (`..`) is no way out of the folder
fn safe_name(seg: &str) -> String {
  let s: String = seg.chars().map(|c| if c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\\') { '_' } else { c }).collect();
  if s.chars().all(|c| c == '.') { s.replace('.', "_") } else { s }
}

/// This machine's Downloads folder: where `user-dirs.dirs` puts it on Linux (a localized desktop names it otherwise),
/// else `Downloads` in the home folder
fn downloads_dir() -> std::path::PathBuf {
  let home = home_dir();
  #[cfg(target_os = "linux")]
  if let Some(dir) = std::fs::read_to_string(home.join(".config/user-dirs.dirs")).ok().and_then(|text| xdg_download_dir(&text, &home)) {
    return dir;
  }
  home.join("Downloads")
}

/// `XDG_DOWNLOAD_DIR="$HOME/…"` (or an absolute path) of a `user-dirs.dirs`
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "only Linux keeps the folder in user-dirs.dirs"))]
pub(super) fn xdg_download_dir(text: &str, home: &Path) -> Option<std::path::PathBuf> {
  let value = text.lines().find_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?.trim().trim_matches('"');
  match value.strip_prefix("$HOME/") {
    Some(rest) => Some(home.join(rest)),
    None => Path::new(value).is_absolute().then(|| value.into()),
  }
}

/// `name` in `dir`, or `name (1)`, `name (2)`, … ahead of its extension: the first no file there has
pub(super) async fn free_name(dir: &Path, name: &str) -> std::path::PathBuf {
  let name = if name.is_empty() { "download" } else { name };
  let (stem, ext) = match name.rsplit_once('.') {
    Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
    _ => (name, String::new()),
  };
  let mut dest = dir.join(name);
  let mut n = 1;
  while tokio::fs::try_exists(&dest).await.unwrap_or(false) {
    dest = dir.join(format!("{stem} ({n}){ext}"));
    n += 1;
  }
  dest
}

/// Where a file on an SSH host is copied to open here: `<data root>/run/remote/files/<alias>/<host path>`, a cache apart
/// from the Claude stand-in folders, which must stay empty. `host_path` is normalized (no `..`); each segment is made a
/// safe local name, so neither an alias like `..` nor a character Windows refuses leaves the cache or fails the write
pub(super) fn remote_copy_path(data_root: &Path, alias: &str, host_path: &str) -> std::path::PathBuf {
  let mut p = data_root.join("run").join("remote").join("files").join(safe_name(alias));
  for seg in host_path.split('/').filter(|s| !s.is_empty()) {
    p.push(safe_name(seg));
  }
  p
}

/// The copy written tmp + rename and left read-only, so an edit there is not mistaken for one on the host. The old copy
/// goes first: Windows refuses to rename over a read-only file
async fn write_read_only(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
  let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent folder"))?;
  tokio::fs::create_dir_all(dir).await?;
  let tmp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
  tokio::fs::write(&tmp, bytes).await?;
  let mut perms = tokio::fs::metadata(&tmp).await?.permissions();
  perms.set_readonly(true);
  tokio::fs::set_permissions(&tmp, perms).await?;
  let _ = tokio::fs::remove_file(path).await;
  tokio::fs::rename(&tmp, path).await
}

fn resolve_open_path(cwd: &str, path: &str) -> std::path::PathBuf {
  let path = crate::acp::local_run::stand::located_path(path);
  if path == "~" {
    return home_dir();
  }
  if let Some(rest) = path.strip_prefix("~/").or_else(|| if cfg!(windows) { path.strip_prefix("~\\") } else { None }) {
    return home_dir().join(rest);
  }
  Path::new(cwd).join(path)
}

/// Resolves a viewer path for a local session: `~` and relative `..` segments fold against `root` so a path inside
/// `root` (or another local folder of the project) shortens to a relative path for git marks and HEAD diffs, while a
/// path outside stays an explicit normalized absolute path for `project_files::resolve_read`
pub(super) fn resolve_local_project_path(root: &str, others: &[String], path: &str) -> (Option<String>, String) {
  let root_path = normalize(&crate::workspace::folder_path(root));
  let resolved = normalize(&resolve_open_path(&root_path.to_string_lossy(), path));
  let expanded = resolved.to_string_lossy().into_owned();
  match resolved.strip_prefix(&root_path) {
    Ok(rel) if !rel.as_os_str().is_empty() => (None, project_files::relative(&root_path, &expanded)),
    _ => {
      let other = others.iter().find_map(|f| {
        if crate::workspace::is_remote(f) {
          return None;
        }
        let fp = normalize(&crate::workspace::folder_path(f));
        resolved.strip_prefix(&fp).ok().filter(|rel| !rel.as_os_str().is_empty()).map(|_| (f.clone(), fp))
      });
      match other {
        Some((f, fp)) => (Some(f), project_files::relative(&fp, &expanded)),
        None => (None, expanded),
      }
    }
  }
}

/// Folds `.` and `..` segments in an absolute POSIX path without rejecting `..` (unlike `normalize_remote_path`,
/// which guards SSH folder identifiers). Control characters and relative paths are refused
fn fold_posix_path(path: &str) -> Option<String> {
  if !path.starts_with('/') || path.chars().any(char::is_control) {
    return None;
  }
  let mut parts = Vec::new();
  for seg in path.split('/') {
    match seg {
      "" | "." => {}
      ".." => {
        parts.pop();
      }
      s => parts.push(s),
    }
  }
  Some(format!("/{}", parts.join("/")))
}

/// Resolves a viewer path for an SSH session: stand-in paths and relative `..` segments fold against the host folder,
/// shortening back to a relative path when inside it (for `HEAD` diffs) and staying absolute when outside
pub(super) fn resolve_remote_project_path(alias: &str, host_folder: &str, data_root: &Path, path: &str) -> String {
  if path == "~" || path.starts_with("~/") {
    return path.to_owned();
  }
  let joined = crate::acp::local_run::stand::resolve_host_path(alias, host_folder, data_root, path);
  let Some(folded) = fold_posix_path(&joined) else { return path.to_owned() };
  remote_relative(host_folder, &folded).map(str::to_owned).unwrap_or(folded)
}

fn remote_relative<'a>(folder: &str, path: &'a str) -> Option<&'a str> {
  path.strip_prefix(folder.trim_end_matches('/'))?.strip_prefix('/').filter(|rel| !rel.is_empty())
}

pub(super) fn remote_sibling_file<'a>(alias: &str, others: Vec<String>, path: &'a str) -> Option<(String, &'a str)> {
  others.into_iter().find_map(|folder| {
    let f = acpira_shared::remote::parse_remote_folder(&folder)?;
    if f.alias != alias {
      return None;
    }
    remote_relative(&f.path, path).map(|rel| (folder, rel))
  })
}

/// Where else a relative name may live, in order: under each other folder of the project, then under each folder above
/// the roots (nearest first, never the filesystem root). Only a plain relative name qualifies: absolute, `~` and
/// explicitly anchored (`./`, `../`) paths mean exactly what they say. `roots[0]` is the session folder, already tried
pub(super) fn fallback_open_paths(roots: &[String], path: &str) -> Vec<String> {
  let rel = Path::new(path);
  let plain = matches!(rel.components().next(), Some(std::path::Component::Normal(_)));
  // Path::components drops a leading `./`, so check the text itself
  if !plain || path.starts_with('~') || path.starts_with("./") || (cfg!(windows) && path.starts_with(".\\")) {
    return vec![];
  }
  let under_roots = roots.iter().skip(1).map(|r| Path::new(r).to_path_buf());
  let above_roots = roots.iter().flat_map(|r| Path::new(r).ancestors().skip(1).filter(|a| a.parent().is_some()).map(Path::to_path_buf));
  let mut out: Vec<String> = Vec::new();
  for base in under_roots.chain(above_roots) {
    let cand = normalize(&base.join(rel)).to_string_lossy().into_owned();
    if !out.contains(&cand) {
      out.push(cand);
    }
  }
  out
}

/// Mirror a commit media file materialized by a remote SSH helper (`<remote_data_root>/run/scm-media/<oid>.<ext>`)
/// into this machine's `run/scm-media/` cache so the desktop `/file` route can serve it locally
pub(super) async fn cache_remote_scm_media(data_root: &Path, ws: &crate::workspace::Workspace, remote_path: &str) -> Option<String> {
  let name = remote_path.rsplit('/').next().filter(|n| {
    !n.is_empty() && !n.starts_with('.') && !n.contains('\\') && n.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
  })?;
  let dir = data_root.join("run").join("scm-media");
  let out = dir.join(name);
  if tokio::fs::metadata(&out).await.is_ok_and(|m| m.is_file()) {
    return Some(out.to_string_lossy().into_owned());
  }
  let bytes = ws.read_file(Path::new(remote_path), crate::limits::MAX_STAGED_FILE_BYTES).await?;
  tokio::fs::create_dir_all(&dir).await.ok()?;
  let tmp = dir.join(format!(".{name}.{}.tmp", crate::util::random_uuid()));
  if tokio::fs::write(&tmp, &bytes).await.is_err() {
    let _ = tokio::fs::remove_file(&tmp).await;
    return None;
  }
  if tokio::fs::metadata(&out).await.is_err() {
    if tokio::fs::rename(&tmp, &out).await.is_err() {
      let _ = tokio::fs::remove_file(&tmp).await;
      return None;
    }
  } else {
    let _ = tokio::fs::remove_file(&tmp).await;
  }
  Some(out.to_string_lossy().into_owned())
}
