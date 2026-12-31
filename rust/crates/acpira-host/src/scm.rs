//! Source control of a session's project as the tool panel's tab shows it (`scm`): the repositories of the project's
//! folders, one repository's staged and unstaged work, its branches and its log, and the changes the tab makes (the
//! index, a commit, a pull or a push). Everything is the user's own `git`, run in the repository's top folder: the same
//! code answers on this machine and inside the helper on an SSH host (`Workspace::scm`)

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use acpira_shared::attachments::{ext_of_name, sniff_image_mime};
use acpira_shared::media::{MediaKind, media_kind};
use acpira_shared::protocol::{ScmAsk, ScmBranch, ScmChange, ScmCommit, ScmFile, ScmReply, ScmRepo, ScmStatus};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};

use crate::project_files::{self, ProjectError};

/// A read of a repository; a large tree's first status can take a while
const READ_WAIT: Duration = Duration::from_secs(30);
/// A change of the index or a commit, whose hooks may lint and test
const WRITE_WAIT: Duration = Duration::from_secs(300);
/// A pull, push or fetch over a slow link
pub(crate) const NET_WAIT: Duration = Duration::from_secs(300);
/// How deep under a project folder a nested repository is looked for, and how many folders the search opens
const SCAN_DEPTH: usize = 3;
const SCAN_DIRS: usize = 3000;
/// Folders never searched for nested repositories: dependencies and build output
const SCAN_SKIP: &[&str] = &["node_modules", "target", "dist", "build", "out"];
const MAX_REPOS: usize = 40;
/// Changes listed per group; a tree with more (an unignored build folder) is cut there
const MAX_CHANGES: usize = 5000;
const LOG_DEFAULT: u32 = 100;
const LOG_MAX: u32 = 500;
const LOG_BODY_CHARS: usize = 1000;
const MAX_BRANCHES: usize = 300;
/// Paths handed to one `git` run, under every system's argument limit
const PATHS_PER_RUN: usize = 200;
/// How much of git's own words an error carries
const ERROR_CHARS: usize = 600;
/// Budget for diff and untracked previews sent to the commit message model
const COMMIT_DIFF_CHARS: usize = 16_000;
const UNTRACKED_PREVIEW_FILES: usize = 5;
const UNTRACKED_PREVIEW_BYTES: u64 = 64 * 1024;
const UNTRACKED_PREVIEW_CHARS: usize = 2_000;
const RECENT_COMMITS: &str = "-20";

fn command(dir: &Path, args: &[&str]) -> tokio::process::Command {
  let mut cmd = tokio::process::Command::new("git");
  cmd.arg("-C").arg(dir).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
  // Nothing here can answer a prompt: a missing credential or an editor fails the run instead of hanging it
  cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true").env("GIT_MERGE_AUTOEDIT", "no");
  #[cfg(windows)]
  {
    // No console window flashing up for every run
    cmd.creation_flags(0x0800_0000);
  }
  cmd
}

/// One `git` run in `dir`: its output, or what it said when it failed
async fn git(dir: &Path, args: &[&str], wait: Duration) -> Result<Vec<u8>, String> {
  let out = match tokio::time::timeout(wait, command(dir, args).output()).await {
    Err(_) => return Err(format!("git {} timed out", args.first().copied().unwrap_or_default())),
    Ok(Err(e)) => return Err(format!("git: {e}")),
    Ok(Ok(out)) => out,
  };
  if out.status.success() {
    return Ok(out.stdout);
  }
  let said = String::from_utf8_lossy(if out.stderr.iter().any(|b| !b.is_ascii_whitespace()) { &out.stderr } else { &out.stdout });
  let said = said.trim();
  // The end of a long complaint is where git says what to do about it
  let skip = said.chars().count().saturating_sub(ERROR_CHARS);
  Err(if said.is_empty() { format!("git {} failed", args.first().copied().unwrap_or_default()) } else { said.chars().skip(skip).collect() })
}

/// A read: no index refresh is written back, so a status never contends for the index lock with an agent's own git
async fn read(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
  let mut all = vec!["--no-optional-locks"];
  all.extend_from_slice(args);
  git(dir, &all, READ_WAIT).await.ok()
}

fn text(out: Vec<u8>) -> String {
  String::from_utf8_lossy(&out).trim_end_matches(['\r', '\n']).to_owned()
}

fn same(a: &Path, b: &Path) -> bool {
  a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(a, b)| a == b)
}

async fn toplevel(dir: &Path) -> Option<PathBuf> {
  let top = text(read(dir, &["rev-parse", "--show-toplevel"]).await?);
  (!top.is_empty()).then(|| PathBuf::from(top))
}

/// The work trees of the repository `top` is in, `top`'s own left out
async fn worktrees(top: &Path) -> Vec<PathBuf> {
  let Some(out) = read(top, &["worktree", "list", "--porcelain", "-z"]).await else { return vec![] };
  let mut found = vec![];
  for field in out.split(|b| *b == 0) {
    let Some(path) = field.strip_prefix(b"worktree ") else { continue };
    let path = PathBuf::from(String::from_utf8_lossy(path).into_owned());
    if !same(&path, top) && path.is_dir() {
      found.push(path);
    }
  }
  found
}

/// Folders under `root` that hold a `.git` of their own, nearest first; `root` itself is not one of them
fn nested(root: &Path) -> Vec<PathBuf> {
  let mut found = vec![];
  let mut level = vec![root.to_path_buf()];
  let mut opened = 0;
  for _ in 0..SCAN_DEPTH {
    let mut next = vec![];
    for dir in level {
      let Ok(entries) = std::fs::read_dir(&dir) else { continue };
      let mut names: Vec<_> = entries.flatten().collect();
      names.sort_by_key(|e| e.file_name());
      for e in names {
        let name = e.file_name();
        let name = name.to_string_lossy();
        // A link is not followed: its target is listed where it lives
        if name.starts_with('.') || SCAN_SKIP.contains(&name.as_ref()) || !e.file_type().is_ok_and(|t| t.is_dir()) {
          continue;
        }
        opened += 1;
        if opened > SCAN_DIRS {
          return found;
        }
        let path = e.path();
        if path.join(".git").exists() {
          found.push(path.clone());
        }
        next.push(path);
      }
    }
    level = next;
  }
  found
}

fn name_of(dir: &Path) -> String {
  dir.file_name().map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// The repositories of the project's folders, each folder's own first with its work trees and the ones nested in it
/// under it
pub async fn repos(folders: &[PathBuf]) -> Vec<ScmRepo> {
  let mut seen = BTreeSet::new();
  let mut dirs: Vec<(PathBuf, bool, Option<PathBuf>)> = vec![];
  let mut add = |dirs: &mut Vec<(PathBuf, bool, Option<PathBuf>)>, dir: PathBuf, worktree: bool, parent: Option<PathBuf>| {
    let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
    if dirs.len() < MAX_REPOS && seen.insert(key) {
      dirs.push((dir, worktree, parent));
    }
  };
  for folder in folders {
    // Named as the project names it where the two are one folder: git answers with links resolved, and the page joins
    // a change's path onto this to open the file
    let top = toplevel(folder).await.map(|top| if same(&top, folder) { folder.clone() } else { top });
    if let Some(top) = &top {
      add(&mut dirs, top.clone(), false, None);
      for tree in worktrees(top).await {
        add(&mut dirs, tree, true, Some(top.clone()));
      }
    }
    let scan = folder.clone();
    for dir in tokio::task::spawn_blocking(move || nested(&scan)).await.unwrap_or_default() {
      // Listed under the nearest repository whose folder holds it
      let real = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
      let holds = |d: &&PathBuf| dir.starts_with(d) || std::fs::canonicalize(d).is_ok_and(|d| real.starts_with(d));
      let parent = dirs.iter().map(|(d, ..)| d).filter(holds).max_by_key(|d| d.components().count()).cloned();
      add(&mut dirs, dir, false, parent);
    }
  }
  let mut found = Vec::with_capacity(dirs.len());
  for (dir, worktree, parent) in dirs {
    let Some(out) = read(&dir, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal"]).await else { continue };
    let mut repo = parse_status(&out, 1).repo;
    repo.dir = dir.to_string_lossy().into_owned();
    repo.name = name_of(&dir);
    repo.worktree = worktree;
    repo.parent = parent.map(|p| p.to_string_lossy().into_owned());
    found.push(repo);
  }
  found
}

fn mark_of(code: u8) -> Option<&'static str> {
  Some(match code {
    b'M' | b'T' => "M",
    b'A' => "A",
    b'D' => "D",
    b'R' | b'C' => "R",
    _ => return None,
  })
}

/// `git status --porcelain=v2 --branch -z`: the branch headers, then one entry per changed path. `cap` bounds each list
fn parse_status(out: &[u8], cap: usize) -> ScmStatus {
  let mut status = ScmStatus::default();
  let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
  let push = |list: &mut Vec<ScmChange>, cut: &mut bool, path: &str, mark: &str, from: Option<&str>| {
    if list.len() < cap {
      list.push(ScmChange { path: path.to_owned(), mark: mark.to_owned(), from: from.map(str::to_owned) });
    } else {
      *cut = true;
    }
  };
  while let Some(field) = fields.next() {
    let line = String::from_utf8_lossy(field);
    if let Some(header) = line.strip_prefix("# ") {
      let (key, value) = header.split_once(' ').unwrap_or((header, ""));
      match key {
        "branch.oid" if value != "(initial)" => status.repo.head = Some(value.chars().take(7).collect()),
        "branch.head" if value != "(detached)" => status.repo.branch = Some(value.to_owned()),
        "branch.upstream" => status.repo.upstream = Some(value.to_owned()),
        "branch.ab" => {
          for part in value.split(' ') {
            match part.split_at_checked(1) {
              Some(("+", n)) => status.repo.ahead = n.parse().unwrap_or(0),
              Some(("-", n)) => status.repo.behind = n.parse().unwrap_or(0),
              _ => {}
            }
          }
        }
        _ => {}
      }
      continue;
    }
    status.repo.dirty = true;
    let (kind, rest) = line.split_once(' ').unwrap_or((&line, ""));
    match kind {
      "?" => push(&mut status.changes, &mut status.cut, rest, "U", None),
      "u" => {
        if let Some(path) = rest.splitn(10, ' ').nth(9) {
          push(&mut status.changes, &mut status.cut, path, "C", None);
        }
      }
      "1" | "2" => {
        let renamed = kind == "2";
        let mut parts = rest.splitn(if renamed { 9 } else { 8 }, ' ');
        let xy = parts.next().unwrap_or("..").as_bytes().to_vec();
        let Some(path) = parts.last() else { continue };
        // A rename's source follows as a field of its own
        let from = if renamed { fields.next().map(|f| String::from_utf8_lossy(f).into_owned()) } else { None };
        if let Some(mark) = xy.first().copied().and_then(mark_of) {
          push(&mut status.staged, &mut status.cut, path, mark, from.as_deref().filter(|_| mark == "R"));
        }
        if let Some(mark) = xy.get(1).copied().and_then(mark_of) {
          push(&mut status.changes, &mut status.cut, path, mark, from.as_deref().filter(|_| mark == "R"));
        }
      }
      _ => {}
    }
  }
  // A detached HEAD is named by its hash alone
  if status.repo.branch.is_some() {
    status.repo.head = None;
  }
  status
}

async fn status(dir: &Path) -> Result<ScmStatus, String> {
  let args = ["--no-optional-locks", "-c", "core.quotepath=off", "status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"];
  let out = git(dir, &args, READ_WAIT).await?;
  let mut status = parse_status(&out, MAX_CHANGES);
  status.repo.dir = dir.to_string_lossy().into_owned();
  status.repo.name = name_of(dir);
  Ok(status)
}

async fn log(dir: &Path, limit: Option<u32>) -> Vec<ScmCommit> {
  let n = limit.unwrap_or(LOG_DEFAULT).clamp(1, LOG_MAX).to_string();
  // Include local branches and the current upstream alongside HEAD so branch forks and merges appear in the history graph
  let mut args = vec!["log", "--topo-order", "-n", &n, "-z", "--format=%H%x1f%h%x1f%P%x1f%an%x1f%at%x1f%D%x1f%ae%x1f%B", "HEAD", "--branches"];
  let upstream = read(dir, &["rev-parse", "--verify", "-q", "@{upstream}"]).await.is_some();
  if upstream {
    args.push("@{upstream}");
  }
  let Some(out) = read(dir, &args).await else { return vec![] };
  let mut commits = vec![];
  for record in String::from_utf8_lossy(&out).split_terminator('\0') {
    let f: Vec<&str> = record.splitn(8, '\x1f').collect();
    let [hash, short, parents, author, time, refs, email, message] = f[..] else { continue };
    // Git's %s folds the whole first paragraph, swallowing lists that start right below the title.
    let message = message.trim_start();
    let (subject, body) = message.split_once('\n').unwrap_or((message, ""));
    commits.push(ScmCommit {
      hash: hash.to_owned(),
      short: short.to_owned(),
      parents: parents.split_whitespace().map(str::to_owned).collect(),
      author: author.to_owned(),
      time: time.parse().unwrap_or(0),
      refs: refs.split(", ").filter(|r| !r.is_empty() && !r.ends_with("/HEAD")).map(|r| r.replace("HEAD -> ", "").replace("tag: ", "")).collect(),
      subject: subject.trim_end().to_owned(),
      email: email.to_owned(),
      body: cap_body(body.trim()),
    });
  }
  commits
}

// Keep each polled log page small: the card shows a commit's message, not a changelog
fn cap_body(body: &str) -> String {
  match body.char_indices().nth(LOG_BODY_CHARS) {
    Some((at, _)) => format!("{}…", body.get(..at).unwrap_or(body).trim_end()),
    None => body.to_owned(),
  }
}

async fn branches(dir: &Path) -> Vec<ScmBranch> {
  let args = ["for-each-ref", "--sort=-committerdate", "--format=%(refname)%1f%(HEAD)", "refs/heads", "refs/remotes"];
  let Some(out) = read(dir, &args).await else { return vec![] };
  let mut found = vec![];
  for line in String::from_utf8_lossy(&out).lines() {
    let (full, head) = line.split_once('\x1f').unwrap_or((line, ""));
    let (name, remote) = match full.strip_prefix("refs/heads/") {
      Some(name) => (name, false),
      None => match full.strip_prefix("refs/remotes/") {
        Some(name) if !name.ends_with("/HEAD") => (name, true),
        _ => continue,
      },
    };
    found.push(ScmBranch { name: name.to_owned(), remote, current: head == "*" });
    if found.len() >= MAX_BRANCHES {
      break;
    }
  }
  found
}

fn valid_hash(hash: &str) -> Result<(), String> {
  if (4..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
    Ok(())
  } else {
    Err("invalid commit hash".into())
  }
}

/// `git diff-tree --name-status -z` entries: `<status>\0<path>\0`, or `<R|C><score>\0<from>\0<path>\0`
fn parse_diff_tree(out: &[u8], cap: usize) -> Vec<ScmChange> {
  let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
  let mut files = vec![];
  while let Some(status) = fields.next() {
    let code = status.first().copied().unwrap_or(0);
    let mark = mark_of(code).unwrap_or("M");
    let (from, path) = if matches!(code, b'R' | b'C') {
      let Some(old) = fields.next() else { break };
      let Some(new) = fields.next() else { break };
      (Some(String::from_utf8_lossy(old).into_owned()), String::from_utf8_lossy(new).into_owned())
    } else {
      let Some(p) = fields.next() else { break };
      (None, String::from_utf8_lossy(p).into_owned())
    };
    files.push(ScmChange { path, mark: mark.to_owned(), from });
    if files.len() >= cap {
      break;
    }
  }
  files
}

/// Changed paths of `hash` against its first parent (merge commits diff against first parent, root commits against the
/// empty tree)
async fn commit_files(dir: &Path, hash: &str) -> Result<Vec<ScmChange>, String> {
  valid_hash(hash)?;
  let args = [
    "--no-optional-locks",
    "-c",
    "core.quotepath=off",
    "diff-tree",
    "--no-commit-id",
    "--name-status",
    "-r",
    "-M",
    "-z",
    "-m",
    "--first-parent",
    "--root",
    hash,
  ];
  let out = git(dir, &args, READ_WAIT).await?;
  Ok(parse_diff_tree(&out, MAX_CHANGES))
}

/// Media larger than this is not previewed from a commit (a whole blob is read and cached once, then /file ranges it)
const MAX_MEDIA_BYTES: u64 = 50 * 1024 * 1024;
/// Images also carry base64 for shells without the desktop /file route; audio / video / PDF stay on the file route
const INLINE_IMAGE_BYTES: u64 = 1024 * 1024;

enum CommitBlob {
  Text(String),
  Media { kind: MediaKind, bytes: Vec<u8> },
}

/// One blob at `rev:path`, checked for size before returning text or media; None when absent or not a blob
async fn read_blob(dir: &Path, rev: &str, path: &str) -> Result<Option<CommitBlob>, ProjectError> {
  let spec = format!("{rev}:{path}");
  let Some(size) = read(dir, &["cat-file", "-s", &spec]).await else { return Ok(None) };
  let size = text(size).parse::<u64>().unwrap_or(0);
  let media = media_kind(path);
  if size > if media.is_some() { MAX_MEDIA_BYTES } else { project_files::MAX_FILE_BYTES } {
    return Err(ProjectError::TooLarge);
  }
  let Some(bytes) = read(dir, &["cat-file", "blob", &spec]).await else { return Ok(None) };
  // Media needs the extension (the /file route serves by it); an image must also prove its magic bytes
  if let Some(kind) = media
    && (kind != MediaKind::Image || sniff_image_mime(&bytes).is_some())
  {
    return Ok(Some(CommitBlob::Media { kind, bytes }));
  }
  if bytes[..bytes.len().min(8192)].contains(&0) {
    return Err(ProjectError::Binary);
  }
  Ok(Some(CommitBlob::Text(String::from_utf8_lossy(&bytes).into_owned())))
}

/// A commit media blob materialized under the engine's cache (`run/` is volatile), named by its blob id so one view
/// never rewrites another and a repeated open reuses the file. Written tmp + rename, like the other shared caches
async fn cache_media(data_root: &Path, dir: &Path, hash: &str, path: &str, bytes: Vec<u8>) -> Result<String, String> {
  let Some(id) = read(dir, &["rev-parse", &format!("{hash}:{path}")]).await.map(text) else {
    return Err(ProjectError::Missing.code());
  };
  if !(1..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
    return Err(ProjectError::Missing.code());
  }
  let root = data_root.join("run").join("scm-media");
  let out = root.join(format!("{id}{}", ext_of_name(path)));
  if tokio::fs::metadata(&out).await.is_err() {
    tokio::fs::create_dir_all(&root).await.map_err(|e| e.to_string())?;
    let tmp = root.join(format!(".{id}.{}.tmp", crate::util::random_uuid()));
    tokio::fs::write(&tmp, &bytes).await.map_err(|e| e.to_string())?;
    // A concurrent view may have landed the same blob: its file is just as good
    if tokio::fs::metadata(&out).await.is_err() {
      tokio::fs::rename(&tmp, &out).await.map_err(|e| e.to_string())?;
    } else {
      let _ = tokio::fs::remove_file(&tmp).await;
    }
  }
  Ok(out.to_string_lossy().into_owned())
}

/// A file at `hash` with its diff hunks against its first parent (`from` when renamed); media comes back as a cached
/// file under `data_root` for the shell's /file route, with small images also inlined for shells without that route
async fn commit_file(data_root: &Path, dir: &Path, hash: &str, path: &str, from: Option<&str>) -> Result<ScmFile, String> {
  valid_hash(hash)?;
  if path.is_empty() {
    return Err(ProjectError::Outside.code());
  }
  inside(&[path.to_owned()])?;
  if let Some(f) = from {
    if f.is_empty() {
      return Err(ProjectError::Outside.code());
    }
    inside(&[f.to_owned()])?;
  }
  let parent = format!("{hash}^1");
  let has_parent = read(dir, &["rev-parse", "--verify", "-q", &parent]).await.is_some();
  let before = if has_parent { read_blob(dir, &parent, from.unwrap_or(path)).await } else { Ok(None) };
  let after = read_blob(dir, hash, path).await;
  match (before, after) {
    (_, Err(e)) | (Err(e), Ok(None)) => Ok(ScmFile { error: Some(e.code()), ..Default::default() }),
    (Ok(None), Ok(None)) => Ok(ScmFile { error: Some(ProjectError::Missing.code()), ..Default::default() }),
    (_, Ok(Some(CommitBlob::Media { kind, bytes }))) => {
      let inline = (kind == MediaKind::Image && bytes.len() as u64 <= INLINE_IMAGE_BYTES).then(|| bytes.clone());
      let cached = cache_media(data_root, dir, hash, path, bytes).await?;
      let image = inline.map(|bytes| (sniff_image_mime(&bytes).unwrap_or("image/png").to_owned(), B64.encode(bytes)));
      Ok(ScmFile {
        kind: Some(kind),
        path: Some(cached),
        image: image.as_ref().map(|(_, data)| data.clone()),
        mime: image.map(|(mime, _)| mime),
        ..Default::default()
      })
    }
    (before, Ok(after)) => {
      let text_of = |blob: Option<CommitBlob>| match blob {
        Some(CommitBlob::Text(text)) => text,
        _ => String::new(),
      };
      let before_text = text_of(before.ok().flatten());
      let after_text = text_of(after);
      let (text, hunks) = tokio::task::spawn_blocking(move || {
        let h = project_files::hunks(&before_text, &after_text);
        (after_text, h)
      })
      .await
      .unwrap_or_default();
      Ok(ScmFile { text: Some(text), hunks, ..Default::default() })
    }
  }
}

/// Paths as the page names them, refused when one could leave the repository
fn inside(paths: &[String]) -> Result<(), String> {
  let out = |p: &String| Path::new(p).components().any(|c| !matches!(c, Component::Normal(_)));
  if paths.iter().any(out) { Err(ProjectError::Outside.code()) } else { Ok(()) }
}

/// `git <args> -- <paths>` over every path a few at a time, each taken literally (a name with `*` or `[` is a name)
async fn each(dir: &Path, args: &[&str], paths: &[String]) -> Result<(), String> {
  for chunk in paths.chunks(PATHS_PER_RUN) {
    let mut all = vec!["--literal-pathspecs"];
    all.extend_from_slice(args);
    all.push("--");
    all.extend(chunk.iter().map(String::as_str));
    git(dir, &all, WRITE_WAIT).await?;
  }
  Ok(())
}

async fn has_head(dir: &Path) -> bool {
  read(dir, &["rev-parse", "--verify", "-q", "HEAD"]).await.is_some()
}

async fn unstage(dir: &Path, paths: &[String]) -> Result<(), String> {
  // Before the first commit there is no HEAD to reset to: the paths leave the index instead
  match (has_head(dir).await, paths.is_empty()) {
    (true, true) => git(dir, &["reset", "-q"], WRITE_WAIT).await.map(drop),
    (true, false) => each(dir, &["reset", "-q", "HEAD"], paths).await,
    (false, true) => git(dir, &["rm", "--cached", "-r", "-q", "--", "."], WRITE_WAIT).await.map(drop),
    (false, false) => each(dir, &["rm", "--cached", "-r", "-q"], paths).await,
  }
}

async fn discard(dir: &Path, paths: &[String], trash: bool) -> Result<(), String> {
  let now = status(dir).await?;
  let asked = |c: &&ScmChange| paths.is_empty() || paths.contains(&c.path);
  let (untracked, tracked): (Vec<&ScmChange>, Vec<&ScmChange>) = now.changes.iter().filter(asked).partition(|c| c.mark == "U");
  let tracked: Vec<String> = tracked.into_iter().filter(|c| c.mark != "C").map(|c| c.path.clone()).collect();
  if !tracked.is_empty() {
    each(dir, &["checkout", "-q"], &tracked).await?;
  }
  for change in untracked {
    let file = dir.join(&change.path);
    let gone = if trash { project_files::to_trash(&file).map_err(|e| e.code()) } else { tokio::fs::remove_file(&file).await.map_err(|e| e.to_string()) };
    gone?;
  }
  Ok(())
}

async fn commit(dir: &Path, message: &str, all: bool, amend: bool) -> Result<(), String> {
  if all {
    git(dir, &["add", "-A"], WRITE_WAIT).await?;
  }
  let mut args = vec!["commit", "-q"];
  if amend {
    args.push("--amend");
  }
  if message.trim().is_empty() {
    if !amend {
      return Err("empty commit message".into());
    }
    args.push("--no-edit");
  } else {
    args.extend(["-m", message]);
  }
  git(dir, &args, WRITE_WAIT).await.map(drop)
}

/// Only split a pull for a single tracked remote branch. Git's @{upstream} alone hides additional merge targets.
async fn single_upstream(dir: &Path, head: &str) -> Option<(String, String, String)> {
  let branch = head.strip_prefix("refs/heads/")?;
  let source = text(read(dir, &["config", "--get-all", &format!("branch.{branch}.merge")]).await?);
  if !source.starts_with("refs/heads/") || source.contains('\n') {
    return None;
  }
  let info = text(read(dir, &["for-each-ref", "--format=%(upstream:remotename)%09%(upstream)", head]).await?);
  let (remote, tracking) = info.split_once('\t')?;
  if remote.is_empty() || !tracking.starts_with("refs/remotes/") {
    return None;
  }
  Some((remote.to_owned(), source, tracking.to_owned()))
}

async fn pull(dir: &Path) -> Result<(), String> {
  let head = text(read(dir, &["symbolic-ref", "-q", "HEAD"]).await.unwrap_or_default());
  let Some((remote, source, tracking)) = single_upstream(dir, &head).await else {
    return git(dir, &["pull", "--ff-only", "-q"], NET_WAIT).await.map(drop);
  };
  // Concurrent fetches can leave even the same branch twice in FETCH_HEAD. Use the tracking ref instead,
  // naming the source explicitly so a deleted remote branch fails rather than merging a stale local ref.
  let refspec = format!("{source}:{tracking}");
  git(dir, &["fetch", "-q", "--no-write-fetch-head", "--", &remote, &refspec], NET_WAIT).await?;
  if text(git(dir, &["symbolic-ref", "-q", "HEAD"], READ_WAIT).await?) != head {
    return Err("branch changed during fetch".into());
  }
  git(dir, &["merge", "--ff-only", "-q", "--", &tracking], WRITE_WAIT).await.map(drop)
}

async fn push(dir: &Path) -> Result<(), String> {
  if read(dir, &["rev-parse", "--verify", "-q", "@{upstream}"]).await.is_some() {
    return git(dir, &["push"], NET_WAIT).await.map(drop);
  }
  let remote = first_push_remote(dir).await.ok_or("no remote to push to")?;
  git(dir, &["push", "-u", &remote, "HEAD"], NET_WAIT).await.map(drop)
}

async fn first_push_remote(dir: &Path) -> Option<String> {
  let remotes = text(read(dir, &["remote"]).await?);
  remotes.lines().find(|r| *r == "origin").or_else(|| remotes.lines().next()).map(str::to_owned)
}

/// Ask Git for the effective URLs without contacting a remote. A separate push URL can use a forwarded SSH agent
/// even when the fetch URL uses the login keychain. Never send these URLs (which may include a token) over the wire.
async fn http_remote(dir: &Path, push: bool) -> Option<bool> {
  let urls = if push {
    let remote = if read(dir, &["rev-parse", "--verify", "-q", "@{upstream}"]).await.is_some() {
      let head = text(read(dir, &["symbolic-ref", "-q", "HEAD"]).await?);
      text(read(dir, &["for-each-ref", "--format=%(push:remotename)", &head]).await?)
    } else {
      first_push_remote(dir).await?
    };
    read(dir, &["remote", "get-url", "--push", "--all", "--", &remote]).await?
  } else {
    read(dir, &["ls-remote", "--get-url"]).await?
  };
  let urls = text(urls);
  Some(!urls.is_empty() && urls.lines().all(|u| u.starts_with("https://") || u.starts_with("http://")))
}

/// The machine engine accepts only these three operations from a local SSH helper. Validate the folder before
/// inspecting any repository configuration. None declines the request before any network operation has started.
pub(crate) async fn project_git(root: &Path, ask: ScmAsk) -> Result<Option<ScmReply>, String> {
  let repo = match &ask {
    ScmAsk::Pull { repo } | ScmAsk::Push { repo } | ScmAsk::Fetch { repo } if root.is_absolute() => repo,
    _ => return Err(ProjectError::Outside.code()),
  };
  let folders = &[root.to_path_buf()];
  let dir = resolve(folders, repo).await?;
  if http_remote(&dir, matches!(ask, ScmAsk::Push { .. })).await != Some(true) {
    return Ok(None);
  }
  run(folders, ask, false).await.map(Some)
}

async fn checkout(dir: &Path, branch: &str, create: bool) -> Result<(), String> {
  if branch.is_empty() || branch.starts_with('-') {
    return Err("invalid branch name".into());
  }
  if create {
    return git(dir, &["switch", "-q", "-c", branch], WRITE_WAIT).await.map(drop);
  }
  let exists = |name: String| async move { read(dir, &["show-ref", "--verify", "-q", &name]).await.is_some() };
  // A remote branch is switched to by its local name, made to track it when there is none yet
  if !exists(format!("refs/heads/{branch}")).await && exists(format!("refs/remotes/{branch}")).await {
    let local = branch.split_once('/').map_or(branch, |(_, name)| name);
    let args: &[&str] = if exists(format!("refs/heads/{local}")).await { &["switch", "-q", local] } else { &["switch", "-q", "--track", branch] };
    return git(dir, args, WRITE_WAIT).await.map(drop);
  }
  git(dir, &["switch", "-q", branch], WRITE_WAIT).await.map(drop)
}

fn clip_chars(s: &str, max: usize) -> (String, bool) {
  let mut iter = s.chars();
  let taken: String = iter.by_ref().take(max).collect();
  (taken, iter.next().is_some())
}

/// Collect recent commit subjects and the current diff (staged only when anything is staged, else the whole working
/// tree plus small untracked file previews) as input for the commit message model
async fn commit_context(dir: &Path) -> Result<String, String> {
  let staged_names = text(read(dir, &["diff", "--cached", "--name-only"]).await.unwrap_or_default());
  let staged_only = !staged_names.trim().is_empty();
  let mut parts = Vec::new();

  let recent = text(read(dir, &["log", "--format=%s", RECENT_COMMITS]).await.unwrap_or_default());
  if recent.trim().is_empty() {
    parts.push("Recent commit subjects:\n(none)".to_owned());
  } else {
    parts.push(format!("Recent commit subjects (newest first):\n{recent}"));
  }

  let (scope, stat, diff, untracked_section) = if staged_only {
    let stat = text(read(dir, &["diff", "--cached", "--stat"]).await.unwrap_or_default());
    let diff = text(read(dir, &["diff", "--cached", "--no-color"]).await.unwrap_or_default());
    ("staged changes", stat, diff, None)
  } else {
    let short = text(read(dir, &["status", "--short", "--untracked-files=normal"]).await.unwrap_or_default());
    if short.trim().is_empty() {
      return Err("no changes".into());
    }
    let stat = text(read(dir, &["diff", "--stat"]).await.unwrap_or_default());
    let diff = text(read(dir, &["diff", "--no-color"]).await.unwrap_or_default());
    let untracked = text(read(dir, &["ls-files", "--others", "--exclude-standard"]).await.unwrap_or_default());
    let mut extra = String::new();
    if !short.trim().is_empty() {
      extra.push_str(&format!("Status:\n{short}"));
    }
    if !untracked.trim().is_empty() {
      let mut previews = Vec::new();
      for rel in untracked.lines().map(str::trim).filter(|l| !l.is_empty()).take(UNTRACKED_PREVIEW_FILES) {
        let path = dir.join(rel);
        let Ok(meta) = tokio::fs::metadata(&path).await else { continue };
        if !meta.is_file() || meta.len() > UNTRACKED_PREVIEW_BYTES {
          continue;
        }
        let Ok(bytes) = tokio::fs::read(&path).await else { continue };
        if bytes.contains(&0) {
          continue;
        }
        let Ok(content) = String::from_utf8(bytes) else { continue };
        let (snippet, cut) = clip_chars(content.trim_end(), UNTRACKED_PREVIEW_CHARS);
        let suffix = if cut { "\n[truncated]" } else { "" };
        previews.push(format!("--- {rel} (new file) ---\n{snippet}{suffix}"));
      }
      if !previews.is_empty() {
        if !extra.is_empty() {
          extra.push_str("\n\n");
        }
        extra.push_str("Untracked files:\n");
        extra.push_str(&previews.join("\n\n"));
      }
    }
    ("working tree changes", stat, diff, (!extra.is_empty()).then_some(extra))
  };

  parts.push(format!("Scope: {scope}"));
  if !stat.trim().is_empty() {
    parts.push(format!("Summary:\n{stat}"));
  }
  if !diff.trim().is_empty() {
    let (clipped, cut) = clip_chars(&diff, COMMIT_DIFF_CHARS);
    let suffix = if cut { "\n[diff truncated]" } else { "" };
    parts.push(format!("Diff:\n{clipped}{suffix}"));
  }
  if let Some(extra) = untracked_section {
    parts.push(extra);
  }
  Ok(parts.join("\n\n"))
}

/// Strip inline reasoning blocks, markdown code fences, and outer quotes from a model-generated commit message
pub fn clean_commit_message(raw: &str) -> Option<String> {
  let raw = raw.rsplit_once("</think>").map_or(raw, |(_, after)| after);
  let mut s = raw.trim();
  if let Some(rest) = s.strip_prefix("```") {
    let after_fence = rest.split_once('\n').map_or("", |(_, tail)| tail);
    if let Some(inner) = after_fence.trim_end().strip_suffix("```") {
      s = inner.trim();
    }
  }
  if !s.contains('\n') {
    for (open, close) in [('"', '"'), ('\'', '\''), ('`', '`')] {
      if let Some(inner) = s.strip_prefix(open).and_then(|t| t.strip_suffix(close)) {
        s = inner.trim();
      }
    }
  }
  let cleaned = s.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
  let cleaned = cleaned.trim().to_owned();
  (!cleaned.is_empty()).then_some(cleaned)
}

/// The repository an ask names: one of the project's own (a folder's, one inside a folder, a work tree of a folder's)
async fn resolve(folders: &[PathBuf], repo: &str) -> Result<PathBuf, String> {
  project_folder(folders, repo).await.map(|_| PathBuf::from(repo))
}

/// The SSH helper passes only the folder that authorizes this repository to the machine engine.
pub(crate) async fn project_folder<'a>(folders: &'a [PathBuf], repo: &str) -> Result<&'a Path, String> {
  let dir = Path::new(repo);
  if !dir.is_absolute() || !dir.is_dir() {
    return Err(ProjectError::Missing.code());
  }
  let real = std::fs::canonicalize(dir).map_err(|_| ProjectError::Missing.code())?;
  for folder in folders {
    if std::fs::canonicalize(folder).is_ok_and(|f| real.starts_with(f)) {
      return Ok(folder);
    }
    let Some(top) = toplevel(folder).await else { continue };
    if same(&top, dir) || worktrees(&top).await.iter().any(|t| same(t, dir)) {
      return Ok(folder);
    }
  }
  Err(ProjectError::Outside.code())
}

/// One ask over the project's `folders` (the session's own first). `trash`: a discarded untracked file goes to this
/// computer's trash rather than away for good
pub async fn run(folders: &[PathBuf], ask: ScmAsk, trash: bool) -> Result<ScmReply, String> {
  let changed = |dir: PathBuf| async move { Ok(ScmReply { status: Some(status(&dir).await?), ..Default::default() }) };
  match ask {
    ScmAsk::Repos => Ok(ScmReply { repos: Some(repos(folders).await), ..Default::default() }),
    ScmAsk::Status { repo } => changed(resolve(folders, &repo).await?).await,
    ScmAsk::Log { repo, limit } => Ok(ScmReply { commits: Some(log(&resolve(folders, &repo).await?, limit).await), ..Default::default() }),
    ScmAsk::Branches { repo } => Ok(ScmReply { branches: Some(branches(&resolve(folders, &repo).await?).await), ..Default::default() }),
    ScmAsk::Stage { repo, paths } => {
      let dir = resolve(folders, &repo).await?;
      inside(&paths)?;
      if paths.is_empty() { git(&dir, &["add", "-A"], WRITE_WAIT).await.map(drop)? } else { each(&dir, &["add", "-A"], &paths).await? }
      changed(dir).await
    }
    ScmAsk::Unstage { repo, paths } => {
      let dir = resolve(folders, &repo).await?;
      inside(&paths)?;
      unstage(&dir, &paths).await?;
      changed(dir).await
    }
    ScmAsk::Discard { repo, paths } => {
      let dir = resolve(folders, &repo).await?;
      inside(&paths)?;
      discard(&dir, &paths, trash).await?;
      changed(dir).await
    }
    ScmAsk::Commit { repo, message, all, amend } => {
      let dir = resolve(folders, &repo).await?;
      commit(&dir, &message, all, amend).await?;
      changed(dir).await
    }
    ScmAsk::Pull { repo } => {
      let dir = resolve(folders, &repo).await?;
      pull(&dir).await?;
      changed(dir).await
    }
    ScmAsk::Push { repo } => {
      let dir = resolve(folders, &repo).await?;
      push(&dir).await?;
      changed(dir).await
    }
    ScmAsk::Fetch { repo } => {
      let dir = resolve(folders, &repo).await?;
      git(&dir, &["fetch", "-q", "--prune", "--no-write-fetch-head"], NET_WAIT).await?;
      changed(dir).await
    }
    ScmAsk::Checkout { repo, branch, create } => {
      let dir = resolve(folders, &repo).await?;
      checkout(&dir, &branch, create).await?;
      changed(dir).await
    }
    ScmAsk::CommitMessage { repo } => {
      let dir = resolve(folders, &repo).await?;
      Ok(ScmReply { message: Some(commit_context(&dir).await?), ..Default::default() })
    }
    ScmAsk::CommitFiles { repo, hash } => {
      let dir = resolve(folders, &repo).await?;
      Ok(ScmReply { files: Some(commit_files(&dir, &hash).await?), ..Default::default() })
    }
    ScmAsk::CommitFile { repo, hash, path, from } => {
      let dir = resolve(folders, &repo).await?;
      Ok(ScmReply { file: Some(commit_file(&crate::store::data_dir::acpira_home(), &dir, &hash, &path, from.as_deref()).await?), ..Default::default() })
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sh(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
  }

  fn repo(root: &Path, files: &[&str]) {
    std::fs::create_dir_all(root).unwrap();
    sh(root, &["init", "-q", "-b", "main"]);
    sh(root, &["config", "user.email", "t@t"]);
    sh(root, &["config", "user.name", "t"]);
    sh(root, &["config", "commit.gpgsign", "false"]);
    for f in files {
      std::fs::write(root.join(f), "base\n").unwrap();
    }
    sh(root, &["add", "."]);
    sh(root, &["commit", "-q", "-m", "base"]);
  }

  fn paths(list: &[ScmChange]) -> Vec<(&str, &str)> {
    list.iter().map(|c| (c.path.as_str(), c.mark.as_str())).collect()
  }

  async fn ask(root: &Path, ask: ScmAsk) -> ScmStatus {
    run(&[root.to_path_buf()], ask, false).await.unwrap().status.unwrap()
  }



  #[test]
  fn status_splits_the_index_from_the_work_tree() {
    let out = b"# branch.oid 1234567890abcdef\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 M. N... 100644 100644 100644 a b staged only.txt\0\
1 MM N... 100644 100644 100644 a b both.txt\0\
1 .D N... 100644 100644 000000 a a gone.txt\0\
2 R. N... 100644 100644 100644 a b R100 new name.txt\0old name.txt\0\
u UU N... 100644 100644 100644 100644 a b c fight.txt\0\
? fresh.txt\0";
    let s = parse_status(out, 10);
    assert_eq!((s.repo.branch.as_deref(), s.repo.head.as_deref(), s.repo.upstream.as_deref()), (Some("main"), None, Some("origin/main")));
    assert_eq!((s.repo.ahead, s.repo.behind, s.repo.dirty), (2, 1, true));
    assert_eq!(paths(&s.staged), [("staged only.txt", "M"), ("both.txt", "M"), ("new name.txt", "R")]);
    assert_eq!(s.staged[2].from.as_deref(), Some("old name.txt"));
    assert_eq!(paths(&s.changes), [("both.txt", "M"), ("gone.txt", "D"), ("fight.txt", "C"), ("fresh.txt", "U")]);

    let detached = parse_status(b"# branch.oid 1234567890abcdef\0# branch.head (detached)\0", 10);
    assert_eq!((detached.repo.branch, detached.repo.head.as_deref(), detached.repo.dirty), (None, Some("1234567"), false));
    assert!(parse_status(out, 1).cut);
  }

  #[tokio::test]
  async fn desktop_git_keeps_the_project_boundary_and_leaves_ssh_pushes_to_the_helper() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("work");
    repo(&root, &["file"]);
    let dir = root.to_string_lossy().into_owned();
    let outside = tmp.path().to_string_lossy().into_owned();
    let folders = [tmp.path().join("unrelated"), root.clone()];
    assert_eq!(project_folder(&folders, &dir).await.unwrap(), root);
    assert_eq!(project_git(&root, ScmAsk::Fetch { repo: outside }).await, Err("outside".into()));
    assert_eq!(project_git(&root, ScmAsk::Stage { repo: dir, paths: vec![] }).await, Err("outside".into()));

    sh(&root, &["remote", "add", "origin", "https://example.com/project.git"]);
    assert_eq!(http_remote(&root, false).await, Some(true));
    assert_eq!(http_remote(&root, true).await, Some(true));
    sh(&root, &["remote", "set-url", "--push", "origin", "git@example.com:project.git"]);
    assert_eq!(http_remote(&root, false).await, Some(true));
    assert_eq!(http_remote(&root, true).await, Some(false));
    sh(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    sh(&root, &["branch", "--set-upstream-to=origin/main"]);
    assert_eq!(http_remote(&root, true).await, Some(false));
    sh(&root, &["remote", "add", "publish", "https://example.com/fork.git"]);
    sh(&root, &["config", "branch.main.pushRemote", "publish"]);
    assert_eq!(http_remote(&root, true).await, Some(true));
  }

  #[tokio::test]
  async fn fetch_and_pull_leave_another_fetch_head_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote");
    repo(&remote, &["file"]);
    sh(&remote, &["branch", "other"]);
    sh(tmp.path(), &["clone", "-q", "-o", "source", "remote", "work"]);
    let root = &tmp.path().join("work");
    let dir = root.to_string_lossy().into_owned();
    sh(root, &["branch", "-m", "local"]);
    sh(root, &["fetch", "-q", "source", "other"]);
    let fetch_head = root.join(".git/FETCH_HEAD");
    let previous = std::fs::read_to_string(&fetch_head).unwrap();

    std::fs::write(remote.join("file"), "incoming\n").unwrap();
    sh(&remote, &["commit", "-qam", "incoming"]);
    let pulled = ask(root, ScmAsk::Pull { repo: dir.clone() }).await;
    assert_eq!(pulled.repo.upstream.as_deref(), Some("source/main"));
    // Git for Windows checks text out with CRLF by default
    assert_eq!(std::fs::read_to_string(root.join("file")).unwrap().trim_end(), "incoming");
    assert_eq!(std::fs::read_to_string(&fetch_head).unwrap(), previous);

    sh(&remote, &["commit", "-q", "--allow-empty", "-m", "newer"]);
    let fetched = ask(root, ScmAsk::Fetch { repo: dir }).await;
    assert_eq!(fetched.repo.behind, 1);
    assert_eq!(std::fs::read_to_string(fetch_head).unwrap(), previous);
  }

  #[tokio::test]
  async fn pull_refuses_multiple_targets_a_missing_branch_and_divergence() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote");
    repo(&remote, &["file"]);
    sh(tmp.path(), &["clone", "-q", "remote", "work"]);
    let root = &tmp.path().join("work");
    let before = read(root, &["rev-parse", "HEAD"]).await.unwrap();
    sh(&remote, &["branch", "other"]);
    sh(&remote, &["commit", "-q", "--allow-empty", "-m", "incoming"]);
    sh(root, &["config", "--add", "branch.main.merge", "refs/heads/other"]);
    assert!(pull(root).await.is_err());
    sh(root, &["config", "--unset", "branch.main.merge", "refs/heads/other"]);
    sh(&remote, &["branch", "-m", "retired"]);
    assert!(pull(root).await.is_err());
    assert_eq!(read(root, &["rev-parse", "HEAD"]).await.unwrap(), before);

    sh(&remote, &["branch", "-m", "main"]);
    sh(root, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "local"]);
    assert!(pull(root).await.is_err());
    let repo = status(root).await.unwrap().repo;
    assert_eq!((repo.ahead, repo.behind), (1, 1));
  }

  #[tokio::test]
  async fn stages_commits_and_discards() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("work");
    repo(root, &["a.txt", "b.txt", "odd [name].txt"]);
    let dir = root.to_string_lossy().into_owned();
    std::fs::write(root.join("a.txt"), "changed\n").unwrap();
    std::fs::write(root.join("odd [name].txt"), "changed\n").unwrap();
    std::fs::write(root.join("new.txt"), "new\n").unwrap();
    std::fs::remove_file(root.join("b.txt")).unwrap();

    let s = ask(root, ScmAsk::Status { repo: dir.clone() }).await;
    assert_eq!(s.repo.branch.as_deref(), Some("main"));
    assert!(s.staged.is_empty());
    assert_eq!(paths(&s.changes), [("a.txt", "M"), ("b.txt", "D"), ("odd [name].txt", "M"), ("new.txt", "U")]);

    let s = ask(root, ScmAsk::Stage { repo: dir.clone(), paths: vec!["a.txt".into(), "b.txt".into(), "odd [name].txt".into()] }).await;
    assert_eq!(paths(&s.staged), [("a.txt", "M"), ("b.txt", "D"), ("odd [name].txt", "M")]);
    let s = ask(root, ScmAsk::Unstage { repo: dir.clone(), paths: vec!["b.txt".into()] }).await;
    assert_eq!(paths(&s.staged), [("a.txt", "M"), ("odd [name].txt", "M")]);

    // A deleted file comes back, an untracked one goes
    let s = ask(root, ScmAsk::Discard { repo: dir.clone(), paths: vec!["b.txt".into(), "new.txt".into()] }).await;
    assert!(s.changes.is_empty() && root.join("b.txt").exists() && !root.join("new.txt").exists());

    let s = ask(root, ScmAsk::Commit { repo: dir.clone(), message: "second".into(), all: false, amend: false }).await;
    assert!(s.staged.is_empty() && !s.repo.dirty);
    let commits = run(std::slice::from_ref(root), ScmAsk::Log { repo: dir.clone(), limit: None }, false).await.unwrap().commits.unwrap();
    assert_eq!(commits.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["second", "base"]);
    assert_eq!((commits[0].refs.as_slice(), commits[0].parents.len(), commits[1].parents.len()), (&["main".to_owned()][..], 1, 0));

    let failed = run(std::slice::from_ref(root), ScmAsk::Commit { repo: dir.clone(), message: "nothing".into(), all: false, amend: false }, false).await;
    assert!(failed.is_err());
    assert_eq!(run(std::slice::from_ref(root), ScmAsk::Stage { repo: dir.clone(), paths: vec!["../x".into()] }, false).await, Err("outside".into()));
  }

  #[tokio::test]
  async fn switches_branches_and_unstages_before_the_first_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("work");
    repo(root, &["a.txt"]);
    let dir = root.to_string_lossy().into_owned();
    let s = ask(root, ScmAsk::Checkout { repo: dir.clone(), branch: "topic".into(), create: true }).await;
    assert_eq!(s.repo.branch.as_deref(), Some("topic"));
    let found = run(std::slice::from_ref(root), ScmAsk::Branches { repo: dir.clone() }, false).await.unwrap().branches.unwrap();
    assert_eq!(found.iter().filter(|b| b.current).map(|b| b.name.as_str()).collect::<Vec<_>>(), ["topic"]);
    assert_eq!(found.len(), 2);
    let s = ask(root, ScmAsk::Checkout { repo: dir.clone(), branch: "main".into(), create: false }).await;
    assert_eq!(s.repo.branch.as_deref(), Some("main"));
    assert!(run(std::slice::from_ref(root), ScmAsk::Checkout { repo: dir, branch: "--orphan".into(), create: false }, false).await.is_err());

    let fresh = &tmp.path().join("fresh");
    std::fs::create_dir_all(fresh).unwrap();
    sh(fresh, &["init", "-q", "-b", "main"]);
    std::fs::write(fresh.join("a.txt"), "a\n").unwrap();
    let dir = fresh.to_string_lossy().into_owned();
    let s = ask(fresh, ScmAsk::Stage { repo: dir.clone(), paths: vec![] }).await;
    assert_eq!((paths(&s.staged), s.repo.head.clone()), (vec![("a.txt", "A")], None));
    let s = ask(fresh, ScmAsk::Unstage { repo: dir, paths: vec![] }).await;
    assert_eq!((s.staged.len(), paths(&s.changes)), (0, vec![("a.txt", "U")]));
  }

  #[tokio::test]
  async fn lists_nested_repositories_and_work_trees_and_refuses_others() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("work");
    repo(root, &["a.txt"]);
    repo(&root.join("tools/inner"), &["b.txt"]);
    repo(&root.join("node_modules/dep"), &["c.txt"]);
    let tree = tmp.path().join("work-topic");
    sh(root, &["worktree", "add", "-q", "-b", "topic", &tree.to_string_lossy()]);
    let other = &tmp.path().join("other");
    repo(other, &["d.txt"]);

    let found = repos(std::slice::from_ref(root)).await;
    let rows: Vec<_> = found.iter().map(|r| (r.name.as_str(), r.worktree, r.branch.as_deref(), r.parent.is_some())).collect();
    assert_eq!(rows, [("work", false, Some("main"), false), ("work-topic", true, Some("topic"), true), ("inner", false, Some("main"), true)]);
    // The nested repository is untracked content of the outer one, which reads as dirty
    assert!(found[0].dirty && !found[1].dirty);

    let folders = [root.clone()];
    assert!(resolve(&folders, &found[1].dir).await.is_ok());
    assert!(resolve(&folders, &found[2].dir).await.is_ok());
    assert_eq!(resolve(&folders, &other.to_string_lossy()).await, Err("outside".into()));
    assert_eq!(resolve(&folders, "relative").await, Err("missing".into()));
  }

  #[tokio::test]
  async fn commit_context_prefers_staged_and_includes_recent_subjects() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("work");
    repo(root, &["a.txt", "b.txt"]);
    let dir = root.to_string_lossy().into_owned();

    // Clean repo returns "no changes"
    assert_eq!(run(std::slice::from_ref(root), ScmAsk::CommitMessage { repo: dir.clone() }, false).await, Err("no changes".into()));

    // Unstaged + untracked changes appear when nothing is staged
    std::fs::write(root.join("a.txt"), "edited a\n").unwrap();
    std::fs::write(root.join("fresh.txt"), "hello world\n").unwrap();
    let ctx = run(std::slice::from_ref(root), ScmAsk::CommitMessage { repo: dir.clone() }, false).await.unwrap().message.unwrap();
    assert!(ctx.contains("Recent commit subjects (newest first):\nbase"));
    assert!(ctx.contains("Scope: working tree changes"));
    assert!(ctx.contains("edited a"));
    assert!(ctx.contains("fresh.txt"));
    assert!(ctx.contains("hello world"));

    // Once a file is staged, only staged changes are included
    std::fs::write(root.join("b.txt"), "edited b\n").unwrap();
    let _ = ask(root, ScmAsk::Stage { repo: dir.clone(), paths: vec!["b.txt".into()] }).await;
    let staged_ctx = run(std::slice::from_ref(root), ScmAsk::CommitMessage { repo: dir, }, false).await.unwrap().message.unwrap();
    assert!(staged_ctx.contains("Scope: staged changes"));
    assert!(staged_ctx.contains("edited b"));
    assert!(!staged_ctx.contains("edited a"));
    assert!(!staged_ctx.contains("fresh.txt"));
  }

  #[test]
  fn cleans_model_commit_message_output() {
    assert_eq!(clean_commit_message("feat(scm): add commit message generator").as_deref(), Some("feat(scm): add commit message generator"));
    assert_eq!(clean_commit_message("<think>plan</think>\n```\nfix(ui): 修复对齐问题\n\n- 对齐文件图标与分组标题\n```").as_deref(), Some("fix(ui): 修复对齐问题\n\n- 对齐文件图标与分组标题"));
    assert_eq!(clean_commit_message("`chore: bump deps`").as_deref(), Some("chore: bump deps"));
    assert_eq!(clean_commit_message("  \n  "), None);
  }

  #[tokio::test]
  async fn reads_commit_files_and_diffs_including_root_rename_delete_and_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("work");
    repo(root, &["a.txt", "gone.txt"]);
    // Give old.txt enough lines so git -M detects rename + edit above the 50% similarity threshold
    std::fs::write(root.join("old.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    sh(root, &["add", "old.txt"]);
    sh(root, &["commit", "-q", "--amend", "--no-edit"]);
    let dir = root.to_string_lossy().into_owned();

    // Second commit: modify a.txt, delete gone.txt, rename+edit old.txt -> moved.txt, add new.txt and bin.dat
    std::fs::write(root.join("a.txt"), "base\nadded line\n").unwrap();
    std::fs::remove_file(root.join("gone.txt")).unwrap();
    std::fs::remove_file(root.join("old.txt")).unwrap();
    std::fs::write(root.join("moved.txt"), "one\ntwo\nthree\nfour\nrenamed\n").unwrap();
    std::fs::write(root.join("new.txt"), "fresh\n").unwrap();
    std::fs::write(root.join("bin.dat"), [1u8, 0, 2, 3]).unwrap();
    std::fs::write(root.join("pixel.png"), [b"\x89PNG\r\n\x1a\n".as_slice(), &[0, 1, 2]].concat()).unwrap();
    std::fs::write(root.join("clip.mp4"), [0u8, 0, 0, 24, b'f', b't', b'y', b'p', 0, 1, 2]).unwrap();
    sh(root, &["add", "-A"]);
    sh(root, &["commit", "-q", "-m", "second"]);

    let commits = run(std::slice::from_ref(root), ScmAsk::Log { repo: dir.clone(), limit: None }, false).await.unwrap().commits.unwrap();
    assert_eq!(commits.len(), 2);
    let head = &commits[0].hash;
    let initial = &commits[1].hash;

    // Root commit lists its initial files and diffs against empty
    let root_files = run(std::slice::from_ref(root), ScmAsk::CommitFiles { repo: dir.clone(), hash: initial.clone() }, false).await.unwrap().files.unwrap();
    assert_eq!(paths(&root_files), [("a.txt", "A"), ("gone.txt", "A"), ("old.txt", "A")]);
    let root_a = run(std::slice::from_ref(root), ScmAsk::CommitFile { repo: dir.clone(), hash: initial.clone(), path: "a.txt".into(), from: None }, false).await.unwrap().file.unwrap();
    assert_eq!(root_a.text.as_deref(), Some("base\n"));
    assert_eq!(root_a.hunks.len(), 1);
    assert_eq!(root_a.hunks[0].add, 1);

    // Second commit lists A/M/D/R
    let files = run(std::slice::from_ref(root), ScmAsk::CommitFiles { repo: dir.clone(), hash: head.clone() }, false).await.unwrap().files.unwrap();
    assert!(files.iter().any(|f| f.path == "a.txt" && f.mark == "M"));
    assert!(files.iter().any(|f| f.path == "gone.txt" && f.mark == "D"));
    assert!(files.iter().any(|f| f.path == "new.txt" && f.mark == "A"));
    assert!(files.iter().any(|f| f.path == "bin.dat" && f.mark == "A"));
    let moved = files.iter().find(|f| f.path == "moved.txt").unwrap();
    assert_eq!((moved.mark.as_str(), moved.from.as_deref()), ("R", Some("old.txt")));

    // Modified file diff
    let a = run(std::slice::from_ref(root), ScmAsk::CommitFile { repo: dir.clone(), hash: head.clone(), path: "a.txt".into(), from: None }, false).await.unwrap().file.unwrap();
    assert_eq!(a.text.as_deref(), Some("base\nadded line\n"));
    assert_eq!(a.hunks, vec![acpira_shared::protocol::ProjectHunk { at: 2, add: 1, del: vec![] }]);

    // Deleted file returns empty text and a delete hunk
    let gone = run(std::slice::from_ref(root), ScmAsk::CommitFile { repo: dir.clone(), hash: head.clone(), path: "gone.txt".into(), from: None }, false).await.unwrap().file.unwrap();
    assert_eq!(gone.text.as_deref(), Some(""));
    assert_eq!(gone.hunks, vec![acpira_shared::protocol::ProjectHunk { at: 1, add: 0, del: vec!["base".into()] }]);

    // Renamed file diffs against `from` in parent
    let renamed = run(std::slice::from_ref(root), ScmAsk::CommitFile { repo: dir.clone(), hash: head.clone(), path: "moved.txt".into(), from: Some("old.txt".into()) }, false).await.unwrap().file.unwrap();
    assert_eq!(renamed.text.as_deref(), Some("one\ntwo\nthree\nfour\nrenamed\n"));
    assert_eq!(renamed.hunks, vec![acpira_shared::protocol::ProjectHunk { at: 5, add: 1, del: vec![] }]);

    // A committed image returns its bytes plus a cached file for the shell's /file route
    let data_root = tmp.path().join("data");
    let png = commit_file(&data_root, root, head, "pixel.png", None).await.unwrap();
    assert_eq!(png.mime.as_deref(), Some("image/png"));
    assert_eq!(png.image.as_deref(), Some("iVBORw0KGgoAAQI="));
    assert_eq!(png.kind, Some(MediaKind::Image));
    let cached = png.path.unwrap();
    assert_eq!(Path::new(&cached).parent().unwrap(), data_root.join("run").join("scm-media"));
    assert!(cached.ends_with(".png"), "{cached}");
    assert_eq!(std::fs::read(&cached).unwrap(), [b"\x89PNG\r\n\x1a\n".as_slice(), &[0, 1, 2]].concat());
    assert!(png.text.is_none() && png.error.is_none() && png.hunks.is_empty());
    // A second open reuses the cached blob rather than rewriting it
    let again = commit_file(&data_root, root, head, "pixel.png", None).await.unwrap();
    assert_eq!(again.path.as_deref(), Some(cached.as_str()));

    // Video comes back as a cached file only: no base64, the player ranges it from disk
    let clip = commit_file(&data_root, root, head, "clip.mp4", None).await.unwrap();
    assert_eq!(clip.kind, Some(MediaKind::Video));
    assert!(clip.image.is_none() && clip.mime.is_none());
    let clip_path = clip.path.unwrap();
    assert!(clip_path.ends_with(".mp4"));
    assert_eq!(std::fs::read(&clip_path).unwrap().len(), 11);

    // Other binary files still report a binary error
    let bin = run(std::slice::from_ref(root), ScmAsk::CommitFile { repo: dir.clone(), hash: head.clone(), path: "bin.dat".into(), from: None }, false).await.unwrap().file.unwrap();
    assert_eq!(bin.error.as_deref(), Some("binary"));

    // Invalid hash or outside path is rejected
    assert!(run(std::slice::from_ref(root), ScmAsk::CommitFiles { repo: dir.clone(), hash: "--all".into() }, false).await.is_err());
    assert_eq!(run(std::slice::from_ref(root), ScmAsk::CommitFile { repo: dir, hash: head.clone(), path: "../x".into(), from: None }, false).await, Err("outside".into()));
  }

  #[tokio::test]
  async fn log_keeps_list_items_in_the_body_with_or_without_a_blank_line() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    repo(root, &["a.txt"]);
    let body = "- first\n- second\n\nMore details";
    sh(root, &["commit", "-q", "--allow-empty", "-m", "spaced", "-m", body]);
    sh(root, &["commit", "-q", "--allow-empty", "-m", &format!("compact\n{body}")]);

    let commits = log(root, None).await;
    let messages: Vec<_> = commits.iter().map(|c| (c.subject.as_str(), c.body.as_str())).collect();
    assert_eq!(messages, [("compact", body), ("spaced", body), ("base", "")]);
  }

  #[tokio::test]
  async fn log_includes_other_local_branches_and_merge_parents() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("work");
    repo(root, &["a.txt"]);
    let dir = root.to_string_lossy().into_owned();

    // Branch off to create a merged topic and an unmerged side branch
    sh(root, &["switch", "-q", "-c", "feat/merged"]);
    std::fs::write(root.join("m.txt"), "merged\n").unwrap();
    sh(root, &["add", "m.txt"]);
    sh(root, &["commit", "-q", "-m", "feat work"]);

    sh(root, &["switch", "-q", "main"]);
    std::fs::write(root.join("a.txt"), "main change\n").unwrap();
    sh(root, &["add", "a.txt"]);
    sh(root, &["commit", "-q", "-m", "main work"]);
    sh(root, &["merge", "-q", "--no-ff", "feat/merged", "-m", "merge feat"]);

    sh(root, &["switch", "-q", "-c", "feat/open"]);
    std::fs::write(root.join("o.txt"), "open\n").unwrap();
    sh(root, &["add", "o.txt"]);
    sh(root, &["commit", "-q", "-m", "open branch"]);

    sh(root, &["switch", "-q", "main"]);
    let commits = run(std::slice::from_ref(root), ScmAsk::Log { repo: dir, limit: None }, false).await.unwrap().commits.unwrap();
    let subjects: Vec<&str> = commits.iter().map(|c| c.subject.as_str()).collect();
    assert!(subjects.contains(&"open branch"), "expected unmerged local branch in {subjects:?}");
    let merge = commits.iter().find(|c| c.subject == "merge feat").expect("merge commit present");
    assert_eq!(merge.parents.len(), 2);
    let open = commits.iter().find(|c| c.subject == "open branch").expect("open branch commit present");
    assert!(open.refs.iter().any(|r| r == "feat/open"));
    assert!(!open.email.is_empty());
  }

  #[test]
  fn commit_body_is_capped_on_a_char_boundary() {
    assert_eq!(cap_body("short"), "short");
    let long = "改".repeat(LOG_BODY_CHARS + 10);
    let capped = cap_body(&long);
    assert_eq!(capped.chars().count(), LOG_BODY_CHARS + 1);
    assert!(capped.ends_with('…'));
  }
}
