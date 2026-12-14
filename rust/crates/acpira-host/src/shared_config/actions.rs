//! What the Shared tab's buttons do. Every change that puts something where an agent looks is recorded in the ledger,
//! and anything in the way is moved into `~/.acpira/backups/shared/<time>/`, never deleted. Real files with content of
//! their own are only touched on an explicit decision (the link panel, a resolve button, the overwrite switch).
//!
//! Two levels behave differently. User level (`~/.agents` into the agents' home folders) is linked only through the
//! link panel, item by item, and kept up to date afterwards when the panel's "auto" was on. Project level needs work for
//! Claude alone (every other agent reads `.agents/skills` and `AGENTS.md` itself), so its links are made on their own,
//! relative and kept out of git status, unless turned off

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};

use acpira_shared::inventory::McpCaps;
use acpira_shared::shared_config::{Choice, Keep, Pick, ReachState, SharedAction, SharedScope, SharedTarget, SharedView};

use super::ledger::{Entry, EntryKind, Ledger, LedgerFile};
use super::links::{self, Spot};
use super::skills_json::{self, ManifestState};
use super::view::{self, CLAUDE_GLOBAL_IMPORT, CLAUDE_PROJECT_IMPORT, Wire, WireKind};
use super::{AGENTS, Places, mcp, pi_trust, scope_of_template};
use crate::agent_ext::{RuleWire, agent_ext};
use crate::store::file_lock::with_file_lock;
use crate::store::transcript_store::LogFn;

/// What a finished action asks the shell to do next
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
  /// A file to open in the editor, or a directory to reveal
  pub open: Option<PathBuf>,
}

pub struct SharedConfig {
  data_root: PathBuf,
  ledger: LedgerFile,
  log: LogFn,
}

impl SharedConfig {
  pub fn new(data_root: PathBuf, log: LogFn) -> Arc<Self> {
    Arc::new(SharedConfig { ledger: LedgerFile::new(&data_root), data_root, log })
  }

  fn backups(&self) -> PathBuf {
    let stamp: String = crate::util::now_iso().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    self.data_root.join("backups").join("shared").join(stamp)
  }

  pub async fn view(&self, places: Places, agents: Vec<String>, caps: crate::util::Lookup<McpCaps>) -> SharedView {
    if let Err(e) = self.maintain(&places, &agents).await {
      (self.log)(&format!("shared config: keeping links failed: {e:#}"));
    }
    let ledger = self.ledger.read().await;
    blocking(move || Ok(view::build(&places, &agents, &*caps, &ledger))).await.unwrap_or_else(|_| empty_view())
  }

  /// Create links that are simply missing (nothing at the link point) and drop the ones whose shared source is gone:
  /// user level when "auto" is on, skipped points excepted; project level for the given project and every project
  /// that got links before, unless project linking is off. Nothing that exists is replaced here
  pub async fn maintain(&self, places: &Places, agents: &[String]) -> Result<()> {
    self.migrate_manifest_links(places, agents).await?;
    let ledger = self.ledger.read().await;
    if ledger.overwrite {
      self.force_global(places, agents).await?;
    } else {
      // Overwrite is off but some of what it did could not be undone when it was turned off: try again
      if ledger.entries.iter().any(|e| e.overwrite)
        && let Err(e) = self.undo(|e| e.overwrite).await
      {
        (self.log)(&format!("shared config: {e:#}"));
      }
      if ledger.auto {
        self.link_missing(places, agents, SharedScope::Global, &ledger).await?;
      }
    }
    if !ledger.project_manual {
      let mut roots: Vec<PathBuf> = places.root.iter().cloned().collect();
      for p in &ledger.projects {
        if Path::new(p).is_dir() && !roots.iter().any(|r| r.to_string_lossy() == *p) {
          roots.push(PathBuf::from(p));
        }
      }
      for r in roots {
        self.link_missing(&Places { root: Some(r), ..places.clone() }, agents, SharedScope::Project, &ledger).await?;
      }
    }
    self.prune().await
  }

  /// Migrate agents that switched from per-skill symlinks to a global `skills.json` manifest (Antigravity, `agy` 1.5.29+):
  /// remove legacy symlinks under `~/.gemini/config/skills/` so they cannot shadow `skills.json` and hit the hardcoded
  /// `<gemini_dir>` deny, keep any backed-up private skill as `Aside` so undo still restores it, and wire `skills.json`
  /// when legacy links were active
  async fn migrate_manifest_links(&self, places: &Places, agents: &[String]) -> Result<()> {
    let Some(shared_dir) = places.skills_dir(SharedScope::Global) else { return Ok(()) };
    let ledger = self.ledger.read().await;
    for id in AGENTS {
      let Some(ext) = agent_ext(id) else { continue };
      let Some(manifest_tpl) = ext.shared.global_skills_manifest else { continue };
      let Some(manifest_path) = places.expand(manifest_tpl) else { continue };
      let own_dirs: Vec<PathBuf> = ext
        .shared
        .own_skills
        .iter()
        .filter(|t| scope_of_template(t) == SharedScope::Global)
        .filter_map(|t| places.expand(t))
        .collect();
      let legacy: Vec<Entry> = ledger
        .entries
        .iter()
        .filter(|e| {
          e.kind == EntryKind::Link
            && e.project_root().is_none()
            && e.agent.as_deref().is_none_or(|a| a == id)
            && own_dirs.iter().any(|d| Path::new(&e.path).parent() == Some(d.as_path()))
            && Path::new(&e.target).parent() == Some(shared_dir.as_path())
        })
        .cloned()
        .collect();
      let any_overwrite = ledger.overwrite || legacy.iter().any(|e| e.overwrite);
      let active = agents.iter().any(|a| a == id);
      let (p, sd, mp, ods, leg, b, log) =
        (places.clone(), shared_dir.clone(), manifest_path.clone(), own_dirs, legacy.clone(), self.backups(), self.log.clone());
      let added: Option<Entry> = blocking(move || {
        if leg.is_empty() {
          if skills_json::inspect(&mp, &sd) == ManifestState::Present {
            for d in &ods {
              skills_json::clean_shadowing_links(d, &sd);
            }
          }
          return Ok(None);
        }
        for e in &leg {
          let path = Path::new(&e.path);
          if links::inspect(path, Path::new(&e.target)) == Spot::Linked
            || (links::is_link(path) && std::fs::metadata(path).is_err())
          {
            let _ = links::remove_link(path);
          }
        }
        for d in &ods {
          skills_json::clean_shadowing_links(d, &sd);
        }
        if !active || !sd.exists() {
          return Ok(None);
        }
        let state = skills_json::inspect(&mp, &sd);
        if state == ManifestState::Missing || (state == ManifestState::Conflict && any_overwrite) {
          let w = Wire { agent: id, scope: SharedScope::Global, target: sd, at: mp, kind: WireKind::SkillsManifest, skill: None };
          match wire(&w, &p, None, &b, false) {
            Ok(mut e) => {
              e.overwrite = any_overwrite;
              return Ok(Some(e));
            }
            Err(e) => log(&format!("shared config: migrating {id} to skills.json failed: {e:#}")),
          }
        }
        Ok(None)
      })
      .await?;
      if !legacy.is_empty() || added.is_some() {
        self
          .ledger
          .update(move |l| {
            for e in &legacy {
              if e.backup.is_some() {
                if let Some(slot) = l.entries.iter_mut().find(|x| Path::new(&x.path) == Path::new(&e.path)) {
                  slot.kind = EntryKind::Aside;
                }
              } else {
                l.drop_path(Path::new(&e.path));
              }
            }
            if let Some(e) = added {
              l.put(e);
            }
          })
          .await?;
      }
    }
    Ok(())
  }

  /// Agents turned off in the settings lose the links / imports made for them (backups go back in place); turned on
  /// again, the automatic levels link them anew
  pub async fn retire(&self, off: &[String]) {
    let off = off.to_vec();
    let of_off = move |e: &Entry| e.agent.as_ref().is_some_and(|a| off.contains(a));
    if !self.ledger.read().await.entries.iter().any(&of_off) {
      return;
    }
    if let Err(e) = self.undo(of_off).await {
      (self.log)(&format!("shared config: taking back a turned-off agent's links failed: {e:#}"));
    }
  }

  /// Links whose shared source was deleted point at nothing now
  async fn prune(&self) -> Result<()> {
    let ledger = self.ledger.read().await;
    let dead: Vec<Entry> = ledger
      .entries
      .iter()
      .filter(|e| e.kind == EntryKind::Link && !Path::new(&e.target).exists() && links::is_link(Path::new(&e.path)))
      .cloned()
      .collect();
    if dead.is_empty() {
      return Ok(());
    }
    for e in &dead {
      let _ = links::remove_link(Path::new(&e.path));
      if let Some(repo) = &e.repo {
        let _ = links::git_unexclude(Path::new(repo), &rel(Path::new(&e.path), Path::new(repo)));
      }
    }
    // An entry holding a backup stays: undoing it later (unlink, overwrite off) still puts the agent's own copy back
    self.ledger.update(move |l| dead.iter().filter(|e| e.backup.is_none()).for_each(|e| l.drop_path(Path::new(&e.path)))).await
  }

  /// Wire every point of one scope that has nothing at it yet. At user level an exact copy of the shared skill or
  /// prompt is replaced too (moved to the backups), which is what brings a turned-off agent back without a decision;
  /// inside a project a copy may be committed, so it stays
  async fn link_missing(&self, places: &Places, agents: &[String], scope: SharedScope, ledger: &Ledger) -> Result<()> {
    let (p, a) = (places.clone(), agents.to_vec());
    let skipped = ledger.skipped.clone();
    let free = move |w: &Wire| match w.kind {
      WireKind::SkillsManifest => w.state() == ReachState::Missing,
      _ => {
        std::fs::symlink_metadata(&w.at).is_err()
          || (scope == SharedScope::Global && w.kind == WireKind::Link && links::inspect(&w.at, &w.target) == Spot::Same)
      }
    };
    let todo: Vec<Wire> = blocking(move || {
      Ok(
        view::wires(&p, &a)
          .into_iter()
          .filter(|w| w.scope == scope && w.target.exists() && free(w))
          .filter(|w| !skipped.iter().any(|x| Path::new(x) == w.at))
          .collect(),
      )
    })
    .await?;
    if todo.is_empty() {
      return Ok(());
    }
    let exclude = places.root.as_ref().is_none_or(|r| !ledger.is_shared_project(r));
    let (p, root, b, log) = (places.clone(), places.root.clone(), self.backups(), self.log.clone());
    let made: Vec<Entry> = blocking(move || {
      Ok(
        todo
          .iter()
          .filter_map(|w| wire(w, &p, root.as_deref(), &b, exclude).map_err(|e| log(&format!("shared config: {e:#}"))).ok())
          .collect(),
      )
    })
    .await?;
    if made.is_empty() {
      return Ok(());
    }
    let root = places.root.clone().filter(|_| scope == SharedScope::Project);
    self
      .ledger
      .update(move |l| {
        if let Some(r) = &root {
          l.add_project(r);
        }
        made.into_iter().for_each(|e| l.put(e));
      })
      .await
  }

  /// Overwrite's half of `maintain`. First the agents' own user-level skills join `~/.agents/skills` (see
  /// `adopt_private_skills`); then every user-level link point whose shared source exists ends up wired, skipped ones
  /// and conflicts included (an import file with instructions of its own besides the import line too), whatever stood
  /// there going to the backups. A point wired already is left alone. Every entry made here is overwrite's: one that
  /// overwrite wired before and that changed since keeps its first backup, the state before overwrite, which is what
  /// turning it off brings back; a link panel entry re-wired here becomes overwrite's, with what stood there as backup
  async fn force_global(&self, places: &Places, agents: &[String]) -> Result<()> {
    let (p, a, b, log) = (places.clone(), agents.to_vec(), self.backups(), self.log.clone());
    let made: Vec<Entry> = blocking(move || {
      let mut made = adopt_private_skills(&p, &a, &b, &log);
      for w in view::wires(&p, &a) {
        if w.scope != SharedScope::Global || !w.target.exists() || !matches!(w.overwrite_state(), ReachState::Missing | ReachState::Conflict) {
          continue;
        }
        let r = (|| -> Result<Entry> {
          // A mixed import file goes aside whole; the import line is then written on its own
          let aside = if w.mixed_import() { Some(links::move_aside(&w.at, &b)?) } else { None };
          let mut e = wire(&w, &p, None, &b, false).inspect_err(|_| {
            if let Some(a) = &aside {
              let _ = links::move_to(a, &w.at);
            }
          })?;
          if let Some(a) = aside {
            e.backup = Some(s(&a));
          }
          Ok(e)
        })();
        match r {
          Ok(e) => made.push(e),
          Err(e) => log(&format!("shared config: overwrite: {e:#}")),
        }
      }
      Ok(made)
    })
    .await?;
    if made.is_empty() {
      return Ok(());
    }
    self
      .ledger
      .update(move |l| {
        for mut e in made {
          // What drifted in meanwhile stays in the backups folder; the ledger keeps the state from before overwrite
          if let Some(old) = l.find(Path::new(&e.path))
            && old.overwrite
          {
            e.backup = old.backup.clone();
          }
          e.overwrite = true;
          l.put(e);
        }
      })
      .await
  }

  /// The link panel's decisions. Conflicts that make an agent's own version the shared one go first, so the links
  /// made after them point at the chosen content
  async fn link(&self, picks: Vec<Pick>, auto: bool, places: &Places, agents: &[String]) -> Result<()> {
    let (p, a, b, log) = (places.clone(), agents.to_vec(), self.backups(), self.log.clone());
    let mut ordered = picks.clone();
    ordered.sort_by_key(|x| x.choice != Choice::KeepPrivate);
    let (made, errors) = blocking(move || {
      let (mut made, mut errors) = (vec![], vec![]);
      for pick in ordered {
        let at = PathBuf::from(&pick.at);
        let r = (|| -> Result<Option<Entry>> {
          let Some(w) = view::wires(&p, &a).into_iter().find(|w| w.scope == SharedScope::Global && w.at == at) else {
            bail!("{} is not a link point any more", at.display())
          };
          match (pick.choice, w.kind, &w.skill) {
            (Choice::Skip, _, _) => Ok(None),
            (Choice::Link, _, _) => {
              if w.state() == ReachState::Conflict {
                bail!("{} holds content of its own; pick which version to keep", at.display());
              }
              if !w.target.exists() {
                bail!("{} does not exist yet", w.target.display());
              }
              wire(&w, &p, None, &b, false).map(Some)
            }
            (Choice::KeepShared, WireKind::SkillsManifest, _) => {
              if !w.target.exists() {
                bail!("{} does not exist yet", w.target.display());
              }
              wire(&w, &p, None, &b, false).map(Some)
            }
            (Choice::KeepPrivate, WireKind::SkillsManifest, _) => {
              bail!("{} cannot become the shared skills folder", at.display())
            }
            (choice, _, Some(_)) => resolve_skill(&p, &a, &at, keep_of(choice), &b, false),
            (choice, _, None) => resolve_prompt(&p, &a, &at, keep_of(choice), &b).map(Some),
          }
        })();
        match r {
          Ok(Some(e)) => made.push(e),
          Ok(None) => {}
          Err(e) => {
            log(&format!("shared config: {e:#}"));
            errors.push(format!("{e:#}"));
          }
        }
      }
      Ok((made, errors))
    })
    .await?;
    self
      .ledger
      .update(move |l| {
        l.auto = auto;
        for pick in &picks {
          l.skipped.retain(|x| Path::new(x) != Path::new(&pick.at));
          if pick.choice == Choice::Skip {
            l.skipped.push(pick.at.clone());
          }
        }
        made.into_iter().for_each(|e| l.put(e));
      })
      .await?;
    if !errors.is_empty() {
      bail!("{}", errors.join("; "));
    }
    Ok(())
  }

  /// Undo the recorded entries `which` selects and forget them
  async fn undo(&self, which: impl Fn(&Entry) -> bool + Send + 'static) -> Result<()> {
    let ledger = self.ledger.read().await;
    let chosen: Vec<Entry> = ledger.entries.iter().filter(|e| which(e)).cloned().collect();
    let log = self.log.clone();
    let c = chosen.clone();
    let failed = blocking(move || Ok(unlink(&c, &log))).await?;
    // Only what was undone is forgotten; a failed entry keeps its backup on record for the next try
    let done: Vec<Entry> = chosen.into_iter().filter(|e| !failed.contains(e)).collect();
    self.ledger.update(move |l| done.iter().for_each(|e| l.drop_path(Path::new(&e.path)))).await?;
    if !failed.is_empty() {
      bail!("could not undo {}", failed.iter().map(|e| e.path.as_str()).collect::<Vec<_>>().join(", "));
    }
    Ok(())
  }

  pub async fn apply(&self, action: SharedAction, places: &Places, agents: &[String]) -> Result<Outcome> {
    match action {
      SharedAction::Link { picks, auto } => {
        self.link(picks, auto, places, agents).await?;
        Ok(Outcome::default())
      }
      SharedAction::Unlink => {
        self.undo(|e| e.project_root().is_none()).await?;
        self.ledger.update(|l| l.auto = false).await?;
        Ok(Outcome::default())
      }
      SharedAction::Overwrite { on: true, merge } => {
        let file = places.prompt_file(SharedScope::Global).ok_or_else(|| anyhow!("no home"))?;
        let (p, a, b) = (places.clone(), agents.to_vec(), self.backups());
        locked_edit(file, move |f| merge_prompts(&p, &a, f, &merge, &b)).await?;
        self.ledger.update(|l| l.overwrite = true).await?;
        self.maintain(places, agents).await?;
        Ok(Outcome::default())
      }
      SharedAction::Overwrite { on: false, .. } => {
        self.ledger.update(|l| l.overwrite = false).await?;
        self.undo(|e| e.overwrite).await?;
        Ok(Outcome::default())
      }
      SharedAction::SavePrompt { scope, text, base } => {
        let file = places.prompt_file(scope).ok_or_else(|| anyhow!("no project"))?;
        locked_edit(file, move |f| {
          let now = read_text(f)?.unwrap_or_default();
          if now != base {
            bail!("{} changed on disk after editing began; reload it before saving", f.display());
          }
          if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir)?;
          }
          // In place rather than tmp + rename: the agents' links (hard links on Windows) keep pointing at this file
          Ok(std::fs::write(f, text)?)
        })
        .await?;
        // A first save creates the shared prompt, which the waiting link points now have a source for
        self.maintain(places, agents).await?;
        Ok(Outcome::default())
      }
      SharedAction::ProjectAuto { on } => {
        self.ledger.update(move |l| l.project_manual = !on).await?;
        if on {
          self.maintain(places, agents).await?;
        } else {
          // The CLAUDE.md import is an explicit edit of its own and stays
          self.undo(|e| e.project_root().is_some() && e.kind == EntryKind::Link).await?;
        }
        Ok(Outcome::default())
      }
      SharedAction::ShareProject { share } => {
        let root = places.root.clone().ok_or_else(|| anyhow!("no project"))?;
        let ledger = self.ledger.read().await;
        let key = s(&root);
        let mine: Vec<Entry> = ledger.entries.iter().filter(|e| e.project_root() == Some(&key) && e.repo.is_some()).cloned().collect();
        blocking(move || {
          for e in &mine {
            let repo = Path::new(e.repo.as_deref().unwrap_or_default());
            let line = rel(Path::new(&e.path), repo);
            if share { links::git_unexclude(repo, &line)? } else { links::git_exclude(repo, &line)? }
          }
          Ok(())
        })
        .await?;
        self
          .ledger
          .update(move |l| {
            l.shared_projects.retain(|x| *x != key);
            if share {
              l.shared_projects.push(key);
            }
          })
          .await?;
        Ok(Outcome::default())
      }
      SharedAction::TrustPi => {
        let (p, root) = (places.clone(), places.root.clone().ok_or_else(|| anyhow!("no project"))?);
        blocking(move || pi_trust::trust(&p, &root)).await?;
        Ok(Outcome::default())
      }
      SharedAction::ResolveSkill { path, keep } => {
        let ledger = self.ledger.read().await;
        let exclude = places.root.as_ref().is_none_or(|r| !ledger.is_shared_project(r));
        let (p, a, b) = (places.clone(), agents.to_vec(), self.backups());
        let entry = blocking(move || resolve_skill(&p, &a, Path::new(&path), keep, &b, exclude)).await?;
        self.record(entry, places).await
      }
      SharedAction::ClaudeImport => {
        let root = places.root.clone().ok_or_else(|| anyhow!("no project"))?;
        let file = root.join("CLAUDE.md");
        let f = file.clone();
        blocking(move || Ok(links::add_import(&f, CLAUDE_PROJECT_IMPORT)?)).await?;
        let e = Entry {
          path: s(&file),
          target: s(&root.join("AGENTS.md")),
          kind: EntryKind::Import,
          backup: None,
          repo: None,
          project: Some(s(&root)),
          agent: Some("claude".into()),
          overwrite: false,
        };
        self.record(Some(e), places).await
      }
      SharedAction::CreateSkill { scope, name } => {
        let name = name.trim().to_owned();
        if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':']) {
          bail!("invalid skill name");
        }
        let dir = places.skills_dir(scope).ok_or_else(|| anyhow!("no project"))?.join(&name);
        let d = dir.clone();
        blocking(move || {
          if d.exists() {
            bail!("{} already exists", d.display());
          }
          std::fs::create_dir_all(&d)?;
          let body = format!("---\nname: {name}\ndescription: What this skill does and when to use it.\n---\n\n# {name}\n\n");
          Ok(std::fs::write(d.join("SKILL.md"), body)?)
        })
        .await?;
        self.maintain(places, agents).await?;
        Ok(Outcome { open: Some(dir.join("SKILL.md")) })
      }
      SharedAction::RemoveSkill { path } => {
        let (p, a, b) = (places.clone(), agents.to_vec(), self.backups());
        blocking(move || remove_skill(&p, &a, Path::new(&path), &b)).await?;
        // Links that pointed at a deleted shared skill dangle now and are dropped here
        self.prune().await?;
        Ok(Outcome::default())
      }
      SharedAction::Open { scope, target } => {
        let path = match target {
          SharedTarget::Skills => places.skills_dir(scope),
          SharedTarget::Mcp => places.mcp_file(scope),
          SharedTarget::Prompt => places.prompt_file(scope),
        }
        .ok_or_else(|| anyhow!("no project"))?;
        let p = path.clone();
        blocking(move || {
          if p.exists() {
            return Ok(());
          }
          if target == SharedTarget::Skills {
            return Ok(std::fs::create_dir_all(&p)?);
          }
          if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
          }
          let body = if target == SharedTarget::Mcp { "{\n  \"mcpServers\": {}\n}\n" } else { "" };
          Ok(std::fs::write(&p, body)?)
        })
        .await?;
        Ok(Outcome { open: Some(path) })
      }
      SharedAction::AddMcp { scope, json, name } => {
        let file = places.mcp_file(scope).ok_or_else(|| anyhow!("no project"))?;
        locked_edit(file, move |f| mcp::add(f, &json, name.as_deref()).map(|_| ())).await?;
        Ok(Outcome::default())
      }
      SharedAction::ToggleMcp { scope, name, enabled } => {
        let file = mcp_file_of(places, scope, &name)?;
        locked_edit(file, move |f| mcp::toggle(f, &name, enabled)).await?;
        Ok(Outcome::default())
      }
      SharedAction::RemoveMcp { scope, name } => {
        let file = mcp_file_of(places, scope, &name)?;
        locked_edit(file, move |f| mcp::remove(f, &name)).await?;
        Ok(Outcome::default())
      }
    }
  }

  async fn record(&self, entry: Option<Entry>, places: &Places) -> Result<Outcome> {
    let root = places.root.clone();
    self
      .ledger
      .update(move |l| {
        if let Some(e) = entry {
          if let (Some(r), Some(_)) = (&root, e.project_root()) {
            l.add_project(r);
          }
          l.put(e);
        }
      })
      .await?;
    Ok(Outcome::default())
  }
}

fn empty_view() -> SharedView {
  SharedView {
    root: None,
    home: String::new(),
    auto: false,
    user_linked: false,
    project_auto: true,
    project_shared: false,
    project_linked: false,
    pi_untrusted: false,
    shared_prompt: false,
    overwrite: false,
    takeover: vec![],
    skills: vec![],
    mcp: vec![],
    no_mcp: vec![],
    prompts: vec![],
    private_skills: vec![],
    plan: vec![],
  }
}

fn keep_of(choice: Choice) -> Keep {
  if choice == Choice::KeepPrivate { Keep::Private } else { Keep::Shared }
}

fn s(p: &Path) -> String {
  p.to_string_lossy().into_owned()
}

fn rel(path: &Path, root: &Path) -> String {
  path.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
  tokio::task::spawn_blocking(f).await.map_err(|e| anyhow!("{e}"))?
}

/// A read-modify-write of a shared config file, under the cross-process file lock: every window's sidecar edits the
/// same file, and two unlocked edits would each write back a copy missing the other's change
async fn locked_edit<T: Send + 'static>(file: PathBuf, f: impl FnOnce(&Path) -> Result<T> + Send + 'static) -> Result<T> {
  if let Some(dir) = file.parent() {
    tokio::fs::create_dir_all(dir).await?;
  }
  let at = file.clone();
  with_file_lock(&at, move || blocking(move || f(&file))).await
}

/// Put one wire in place; whatever sits there (an identical copy, or on an explicit resolve anything) is moved aside first.
/// `exclude`: a project link also goes into the repository's `info/exclude` (not for a project shared with the team)
fn wire(w: &Wire, places: &Places, root: Option<&Path>, backups: &Path, exclude: bool) -> Result<Entry> {
  let mut backup = None;
  // Whatever was moved aside goes back in place when the link / import line cannot be written after all
  let undo_aside = |backup: &Option<PathBuf>| {
    if let Some(b) = backup {
      let _ = links::move_to(b, &w.at);
    }
  };
  match w.kind {
    WireKind::Link => {
      if std::fs::symlink_metadata(&w.at).is_ok() {
        if links::inspect(&w.at, &w.target) == Spot::Linked {
          return Ok(entry(w, None, root));
        }
        backup = Some(links::move_aside(&w.at, backups).with_context(|| format!("moving {} aside", w.at.display()))?);
      }
      links::make_link(&w.at, &w.target, w.relative())
        .with_context(|| format!("linking {}", w.at.display()))
        .inspect_err(|_| undo_aside(&backup))?;
    }
    WireKind::Import => {
      // An import file that holds a copy of the shared prompt starts over as just the import line. One that exists but
      // cannot be read as text (another encoding) is content of its own and goes aside, never overwritten
      if std::fs::symlink_metadata(&w.at).is_ok() {
        let keep = std::fs::read_to_string(&w.at).is_ok_and(|t| t.trim().is_empty() || links::has_import(&t, &view::import_forms(&w.target)));
        if !keep {
          backup = Some(links::move_aside(&w.at, backups)?);
        }
      }
      links::add_import(&w.at, CLAUDE_GLOBAL_IMPORT).inspect_err(|_| undo_aside(&backup))?;
    }
    WireKind::SkillsManifest => {
      if std::fs::symlink_metadata(&w.at).is_ok() && skills_json::inspect(&w.at, &w.target) == ManifestState::Conflict {
        backup = Some(links::move_aside(&w.at, backups).with_context(|| format!("moving {} aside", w.at.display()))?);
      }
      skills_json::add(&w.at, &w.target)
        .with_context(|| format!("updating {}", w.at.display()))
        .inspect_err(|_| undo_aside(&backup))?;
      if let Some(ext) = agent_ext(w.agent) {
        for tpl in ext.shared.own_skills.iter().filter(|t| scope_of_template(t) == SharedScope::Global) {
          if let Some(own) = places.expand(tpl) {
            skills_json::clean_shadowing_links(&own, &w.target);
          }
        }
      }
    }
  }
  let e = entry(w, backup.as_deref(), root);
  if let Some(repo) = &e.repo
    && exclude
  {
    links::git_exclude(Path::new(repo), &rel(&w.at, Path::new(repo)))?;
  }
  Ok(e)
}

/// The file an edit of one server goes to (a project server may still live in the legacy file)
fn mcp_file_of(places: &Places, scope: SharedScope, name: &str) -> Result<PathBuf> {
  match scope {
    SharedScope::Global => places.mcp_file(scope),
    SharedScope::Project => mcp::project_file_of(places, name),
  }
  .ok_or_else(|| anyhow!("no project"))
}

fn entry(w: &Wire, backup: Option<&Path>, root: Option<&Path>) -> Entry {
  let project = root.filter(|r| w.relative() && w.at.starts_with(r)).map(s);
  Entry {
    path: s(&w.at),
    target: s(&w.target),
    kind: match w.kind {
      WireKind::Link => EntryKind::Link,
      WireKind::Import => EntryKind::Import,
      WireKind::SkillsManifest => EntryKind::SkillsManifest,
    },
    backup: backup.map(s),
    repo: project.clone(),
    project,
    agent: Some(w.agent.to_owned()),
    overwrite: false,
  }
}

/// Overwrite's first step: `~/.agents/AGENTS.md` exists (created empty when missing) and ends with the unique lines
/// of each chosen agent file, each compared with the text so far, so a line two files share lands once. A changed
/// prompt is copied to the backups first and written in place, so links to it keep working
fn merge_prompts(places: &Places, agents: &[String], file: &Path, merge: &[String], backups: &Path) -> Result<()> {
  let before = read_text(file)?;
  let mut text = before.clone().unwrap_or_default();
  let forms = view::import_forms(file);
  let points: Vec<Wire> = view::wires(places, agents).into_iter().filter(|w| w.is_prompt()).collect();
  for path in merge {
    let Some(w) = points.iter().find(|w| w.at == Path::new(path)) else { bail!("{path} is not an agent's global instruction file") };
    let Ok(own) = std::fs::read_to_string(&w.at) else { continue };
    let add = view::unique_lines(&own, &text, &forms);
    if add.is_empty() {
      continue;
    }
    if !text.trim().is_empty() {
      text = format!("{}\n\n", text.trim_end());
    }
    text.push_str(&add);
    text.push('\n');
  }
  if before.as_deref() == Some(text.as_str()) {
    return Ok(());
  }
  if before.is_some() {
    links::copy_aside(file, backups)?;
  }
  if let Some(dir) = file.parent() {
    std::fs::create_dir_all(dir)?;
  }
  Ok(std::fs::write(file, text)?)
}

/// A prompt file's text; None when it does not exist. Any other read failure (another encoding, no permission) is an
/// error, so content that cannot be read is never taken for an empty file and written over
fn read_text(file: &Path) -> Result<Option<String>> {
  match std::fs::read_to_string(file) {
    Ok(t) => Ok(Some(t)),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
    Err(e) => Err(anyhow!("reading {}: {e}", file.display())),
  }
}

/// Overwrite's skill step: every user-level skill folder in an agent's own skills folder joins `~/.agents/skills`.
/// One the shared folder lacks is moved there (`Adopted`, moved back on off), so every agent reads it from then on;
/// one the shared folder already has, same or not, is moved into the backups (`Aside`), the shared one winning.
/// Link points (Claude's, Antigravity's) are left to the wires, and links of any kind are left alone
fn adopt_private_skills(places: &Places, agents: &[String], backups: &Path, log: &LogFn) -> Vec<Entry> {
  let Some(shared_dir) = places.skills_dir(SharedScope::Global) else { return vec![] };
  let points: Vec<PathBuf> = view::wires(places, agents).into_iter().filter(|w| w.scope == SharedScope::Global && w.skill.is_some()).map(|w| w.at).collect();
  let shared_real = std::fs::canonicalize(&shared_dir).ok();
  let mut out = vec![];
  for id in AGENTS.iter().filter(|id| agents.iter().any(|a| a == *id)) {
    let Some(ext) = agent_ext(id) else { continue };
    for tpl in ext.shared.own_skills.iter().filter(|t| scope_of_template(t) == SharedScope::Global) {
      let Some(dir) = places.expand(tpl) else { continue };
      if shared_real.is_some() && std::fs::canonicalize(&dir).ok() == shared_real {
        continue;
      }
      for (name, path, _) in view::skill_dirs(&dir) {
        if links::is_link(&path) || points.contains(&path) {
          continue;
        }
        let shared = shared_dir.join(&name);
        let r = (|| -> Result<Entry> {
          let (kind, at, target, backup) = if std::fs::symlink_metadata(&shared).is_ok() {
            (EntryKind::Aside, &path, &shared, Some(links::move_aside(&path, backups)?))
          } else {
            links::move_to(&path, &shared)?;
            (EntryKind::Adopted, &shared, &path, None)
          };
          Ok(Entry { path: s(at), target: s(target), kind, backup: backup.as_deref().map(s), repo: None, project: None, agent: Some((*id).to_owned()), overwrite: true })
        })();
        match r {
          Ok(e) => out.push(e),
          Err(e) => log(&format!("shared config: overwrite: taking in {}: {e:#}", path.display())),
        }
      }
    }
  }
  out
}

/// Undo recorded changes, newest first (a link made to an adopted skill goes before the skill moves back); a link that
/// was replaced by something else meanwhile is left alone. Returns the entries that could not be undone, which stay
/// recorded
fn unlink(entries: &[Entry], log: &LogFn) -> Vec<Entry> {
  let mut failed = vec![];
  for e in entries.iter().rev() {
    let path = Path::new(&e.path);
    let r = (|| -> Result<()> {
      match e.kind {
        // The shared copy goes back to the agent's own folder, unless something took that place since
        EntryKind::Adopted => {
          let own = Path::new(&e.target);
          if path.exists() && std::fs::symlink_metadata(own).is_err() {
            links::move_to(path, own)?;
          }
        }
        EntryKind::Aside => {}
        EntryKind::Link => {
          // Only a link that still resolves to the recorded target; one pointed elsewhere since is the user's
          if links::inspect(path, Path::new(&e.target)) == Spot::Linked {
            links::remove_link(path)?;
          }
        }
        EntryKind::Import => {
          let line = if e.target.ends_with("AGENTS.md") && path.file_name().is_some_and(|n| n == "CLAUDE.md") && path.parent() == Path::new(&e.target).parent() {
            CLAUDE_PROJECT_IMPORT
          } else {
            CLAUDE_GLOBAL_IMPORT
          };
          links::remove_import(path, line)?;
        }
        EntryKind::SkillsManifest => {
          skills_json::remove(path, Path::new(&e.target))?;
        }
      }
      if let Some(b) = &e.backup
        && Path::new(b).exists()
        && std::fs::symlink_metadata(path).is_err()
      {
        links::move_to(Path::new(b), path)?;
      }
      if let Some(repo) = &e.repo {
        links::git_unexclude(Path::new(repo), &rel(path, Path::new(repo)))?;
      }
      Ok(())
    })();
    if let Err(err) = r {
      log(&format!("shared config: undoing {} failed: {err:#}", e.path));
      failed.push(e.clone());
    }
  }
  failed
}

/// Which agent's own skills folder holds `path`, and in which scope
fn owner_of(places: &Places, agents: &[String], path: &Path) -> Option<(&'static str, SharedScope)> {
  let parent = path.parent()?;
  for id in AGENTS {
    if !agents.iter().any(|a| a == id) {
      continue;
    }
    let ext = agent_ext(id)?;
    for tpl in ext.shared.own_skills {
      if places.expand(tpl).is_some_and(|d| d == parent) {
        return Some((id, scope_of_template(tpl)));
      }
    }
  }
  None
}

fn resolve_skill(places: &Places, agents: &[String], path: &Path, keep: Keep, backups: &Path, exclude: bool) -> Result<Option<Entry>> {
  let (agent, scope) = owner_of(places, agents, path).ok_or_else(|| anyhow!("{} is not in an agent's skills folder", path.display()))?;
  let name = path.file_name().ok_or_else(|| anyhow!("no name"))?.to_owned();
  let shared = places.skills_dir(scope).ok_or_else(|| anyhow!("no project"))?.join(&name);
  let mut private_backup = None;
  match keep {
    Keep::Private => {
      if shared.exists() {
        links::move_aside(&shared, backups)?;
      }
      links::move_to(path, &shared)?;
    }
    Keep::Shared => {
      if !shared.exists() {
        bail!("no shared skill named {}", name.to_string_lossy());
      }
      private_backup = Some(links::move_aside(path, backups)?);
    }
  }
  // An agent that cannot read .agents gets its skill back via its manifest or a link; one reading this scope itself
  // (Antigravity in a project) needs none, and a link would show it the skill twice
  let ext = agent_ext(agent);
  if ext.is_some_and(|e| e.reads_shared_skills(scope == SharedScope::Global)) {
    return Ok(None);
  }
  if scope == SharedScope::Global
    && let Some(manifest) = ext.and_then(|e| e.shared.global_skills_manifest)
  {
    let at = places.expand(manifest).ok_or_else(|| anyhow!("no home"))?;
    let target = places.skills_dir(SharedScope::Global).ok_or_else(|| anyhow!("no home"))?;
    let w = Wire { agent, scope, target, at, kind: WireKind::SkillsManifest, skill: None };
    if w.state() == ReachState::Linked {
      return Ok(None);
    }
    return wire(&w, places, None, backups, false).map(Some);
  }
  let Some((user, project)) = ext.and_then(|e| e.shared.skill_links) else { return Ok(None) };
  let base = places.expand(if scope == SharedScope::Global { user } else { project }).ok_or_else(|| anyhow!("no project"))?;
  let w = Wire { agent, scope, target: shared, at: base.join(&name), kind: WireKind::Link, skill: Some(name.to_string_lossy().into_owned()) };
  let mut e = wire(&w, places, places.root.as_deref(), backups, exclude)?;
  // The private copy set aside for the shared one comes back when this link is undone
  if e.backup.is_none()
    && w.at == path
  {
    e.backup = private_backup.as_deref().map(s);
  }
  Ok(Some(e))
}

/// Move one skill folder into the backups. Only a direct child of a shared skills folder or of an agent's own skills
/// folder is accepted, so a stray path from the page can never take anything else with it
fn remove_skill(places: &Places, agents: &[String], path: &Path, backups: &Path) -> Result<()> {
  let parent = path.parent().ok_or_else(|| anyhow!("no parent"))?;
  let shared = [SharedScope::Global, SharedScope::Project].into_iter().filter_map(|sc| places.skills_dir(sc)).any(|d| d == parent);
  if !shared && owner_of(places, agents, path).is_none() {
    bail!("{} is not in a skills folder", path.display());
  }
  if std::fs::symlink_metadata(path).is_err() {
    bail!("{} no longer exists", path.display());
  }
  links::move_aside(path, backups)?;
  Ok(())
}

fn resolve_prompt(places: &Places, agents: &[String], path: &Path, keep: Keep, backups: &Path) -> Result<Entry> {
  let shared = places.prompt_file(SharedScope::Global).ok_or_else(|| anyhow!("no home"))?;
  let w = view::wires(places, agents)
    .into_iter()
    .find(|w| w.is_prompt() && w.at == path)
    .ok_or_else(|| anyhow!("{} is not an agent's global instruction file", path.display()))?;
  match keep {
    Keep::Private => {
      let mut text = std::fs::read_to_string(path)?;
      if agent_ext(w.agent).and_then(|e| e.shared.global_rules).is_some_and(|(_, k)| k == RuleWire::Import) {
        text = text.lines().filter(|l| !view::import_forms(&shared).iter().any(|f| l.trim() == f)).collect::<Vec<_>>().join("\n");
      }
      if shared.exists() {
        links::move_aside(&shared, backups)?;
      }
      if let Some(dir) = shared.parent() {
        std::fs::create_dir_all(dir)?;
      }
      std::fs::write(&shared, format!("{}\n", text.trim_end()))?;
    }
    Keep::Shared => {
      if !shared.exists() {
        bail!("no shared prompt yet");
      }
    }
  }
  // The file itself: out of the way, then wired
  if std::fs::symlink_metadata(path).is_ok() && links::inspect(path, &shared) != Spot::Linked {
    let b = links::move_aside(path, backups)?;
    let mut e = wire(&w, places, None, backups, false)?;
    e.backup = Some(s(&b));
    return Ok(e);
  }
  wire(&w, places, None, backups, false)
}

#[cfg(test)]
mod tests;
