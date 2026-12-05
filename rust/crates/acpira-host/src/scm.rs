//! Source control of a session's project as the tool panel's tab shows it (`scm`): the repositories of the project's
//! folders, one repository's staged and unstaged work, its branches and its log, and the changes the tab makes (the
//! index, a commit, a pull or a push). Everything is the user's own `git`, run in the repository's top folder: the same
//! code answers on this machine and inside the helper on an SSH host (`Workspace::scm`)

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use acpira_shared::protocol::{ScmAsk, ScmBranch, ScmChange, ScmCommit, ScmReply, ScmRepo, ScmStatus};

use crate::project_files::{self, ProjectError};

/// A read of a repository; a large tree's first status can take a while
const READ_WAIT: Duration = Duration::from_secs(30);
/// A change of the index or a commit, whose hooks may lint and test
const WRITE_WAIT: Duration = Duration::from_secs(300);
/// A pull, push or fetch over a slow link
const NET_WAIT: Duration = Duration::from_secs(300);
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
const MAX_BRANCHES: usize = 300;
/// Paths handed to one `git` run, under every system's argument limit
const PATHS_PER_RUN: usize = 200;
/// How much of git's own words an error carries
const ERROR_CHARS: usize = 600;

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
  let mut args = vec!["log", "--topo-order", "-n", &n, "--format=%H%x1f%h%x1f%P%x1f%an%x1f%at%x1f%D%x1f%s%x1e", "HEAD"];
  // What the upstream holds beyond HEAD shows too: that is what a pull would bring
  let upstream = read(dir, &["rev-parse", "--verify", "-q", "@{upstream}"]).await.is_some();
  if upstream {
    args.push("@{upstream}");
  }
  let Some(out) = read(dir, &args).await else { return vec![] };
  let mut commits = vec![];
  for record in String::from_utf8_lossy(&out).split('\x1e') {
    let f: Vec<&str> = record.trim_start_matches(['\r', '\n']).split('\x1f').collect();
    let [hash, short, parents, author, time, refs, subject] = f[..] else { continue };
    commits.push(ScmCommit {
      hash: hash.to_owned(),
      short: short.to_owned(),
      parents: parents.split_whitespace().map(str::to_owned).collect(),
      author: author.to_owned(),
      time: time.parse().unwrap_or(0),
      refs: refs.split(", ").filter(|r| !r.is_empty() && !r.ends_with("/HEAD")).map(|r| r.replace("HEAD -> ", "").replace("tag: ", "")).collect(),
      subject: subject.to_owned(),
    });
  }
  commits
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

async fn push(dir: &Path) -> Result<(), String> {
  if read(dir, &["rev-parse", "--verify", "-q", "@{upstream}"]).await.is_some() {
    return git(dir, &["push"], NET_WAIT).await.map(drop);
  }
  let remotes = text(read(dir, &["remote"]).await.unwrap_or_default());
  let remote = remotes.lines().find(|r| *r == "origin").or_else(|| remotes.lines().next()).ok_or("no remote to push to")?.to_owned();
  git(dir, &["push", "-u", &remote, "HEAD"], NET_WAIT).await.map(drop)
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

/// The repository an ask names: one of the project's own (a folder's, one inside a folder, a work tree of a folder's)
async fn resolve(folders: &[PathBuf], repo: &str) -> Result<PathBuf, String> {
  let dir = PathBuf::from(repo);
  if !dir.is_absolute() || !dir.is_dir() {
    return Err(ProjectError::Missing.code());
  }
  let real = std::fs::canonicalize(&dir).map_err(|_| ProjectError::Missing.code())?;
  for folder in folders {
    if std::fs::canonicalize(folder).is_ok_and(|f| real.starts_with(f)) {
      return Ok(dir);
    }
    let Some(top) = toplevel(folder).await else { continue };
    if same(&top, &dir) || worktrees(&top).await.iter().any(|t| same(t, &dir)) {
      return Ok(dir);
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
      git(&dir, &["pull", "--ff-only", "-q"], NET_WAIT).await?;
      changed(dir).await
    }
    ScmAsk::Push { repo } => {
      let dir = resolve(folders, &repo).await?;
      push(&dir).await?;
      changed(dir).await
    }
    ScmAsk::Fetch { repo } => {
      let dir = resolve(folders, &repo).await?;
      git(&dir, &["fetch", "-q", "--prune"], NET_WAIT).await?;
      changed(dir).await
    }
    ScmAsk::Checkout { repo, branch, create } => {
      let dir = resolve(folders, &repo).await?;
      checkout(&dir, &branch, create).await?;
      changed(dir).await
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
    let commits = run(&[root.clone()], ScmAsk::Log { repo: dir.clone(), limit: None }, false).await.unwrap().commits.unwrap();
    assert_eq!(commits.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["second", "base"]);
    assert_eq!((commits[0].refs.as_slice(), commits[0].parents.len(), commits[1].parents.len()), (&["main".to_owned()][..], 1, 0));

    let failed = run(&[root.clone()], ScmAsk::Commit { repo: dir.clone(), message: "nothing".into(), all: false, amend: false }, false).await;
    assert!(failed.is_err());
    assert_eq!(run(&[root.clone()], ScmAsk::Stage { repo: dir.clone(), paths: vec!["../x".into()] }, false).await, Err("outside".into()));
  }

  #[tokio::test]
  async fn switches_branches_and_unstages_before_the_first_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("work");
    repo(root, &["a.txt"]);
    let dir = root.to_string_lossy().into_owned();
    let s = ask(root, ScmAsk::Checkout { repo: dir.clone(), branch: "topic".into(), create: true }).await;
    assert_eq!(s.repo.branch.as_deref(), Some("topic"));
    let found = run(&[root.clone()], ScmAsk::Branches { repo: dir.clone() }, false).await.unwrap().branches.unwrap();
    assert_eq!(found.iter().filter(|b| b.current).map(|b| b.name.as_str()).collect::<Vec<_>>(), ["topic"]);
    assert_eq!(found.len(), 2);
    let s = ask(root, ScmAsk::Checkout { repo: dir.clone(), branch: "main".into(), create: false }).await;
    assert_eq!(s.repo.branch.as_deref(), Some("main"));
    assert!(run(&[root.clone()], ScmAsk::Checkout { repo: dir, branch: "--orphan".into(), create: false }, false).await.is_err());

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

    let found = repos(&[root.clone()]).await;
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
}
