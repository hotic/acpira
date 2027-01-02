//! Inline `/skill` expansion for external ACP agents.
//!
//! Most external CLIs only expand a `/name` slash command at character 0, and skills with
//! `disable-model-invocation: true` are omitted from their system-prompt skill catalog, so any
//! non-leading mention (`Fix this bug /poteto-mode`, `/swarm Refactor X /poteto-mode`, or a
//! compositional multi-skill prompt) otherwise reaches the model as bare text.
//!
//! Following Cursor's `<manually_attached_skills>` pattern, this module locates each non-leading
//! `/skill` referenced in a user prompt (skipping the built-in agent and Codex, which expand
//! mid-sentence mentions themselves) and inlines the stripped `SKILL.md` contents once on send.
//! When the prompt starts with another slash command (such as `/swarm`), the block is appended to
//! the prompt's own text block rather than a separate tail block so CLIs that inspect only the
//! last text block for leading slash commands (Claude Code) still dispatch the leading command.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use acpira_agent::prompt::doc;
use acpira_agent::skills::is_compact;
use acpira_shared::inventory::InventoryScope;
use acpira_shared::slash_commands::command_name;

use super::AcpSession;
use crate::acp::agents::registry::SELF_AGENT_ID;
use crate::acp::vendors::{Vendor, dollar_skills};
use crate::agent_ext::{AgentExt, agent_ext};
use crate::inventory::{ScanEnv, SkillsManifestEntry, expand_path, manifest_allows_skill, native_tail, parse_skills_manifest, scope_of};
use crate::platform::paths::native;
use crate::shared_config::project_root;

/// Cap for one inlined `SKILL.md` body (characters), matching Cursor's 100k-char cap.
const MAX_SKILL_BODY_CHARS: usize = 100_000;
/// Bounded read cap for one `SKILL.md` file (bytes) so oversized files are never read completely into memory.
const MAX_SKILL_FILE_BYTES: u64 = 512 * 1024;
/// Look back up to this many characters for a clean line break when truncating an oversized skill.
const TRUNCATE_LINE_WINDOW: usize = 2_000;
/// How long a prompt naming a skill waits for a fresh Codex session's commands.
const CODEX_COMMANDS_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// What non-leading `/skill` resolution produced for one outgoing prompt.
#[derive(Debug, PartialEq)]
pub(crate) struct InlineExpansion {
  /// Rewritten prompt text when the prompt starts with another leading slash command.
  pub text: Option<String>,
  /// Standalone tail text block when the prompt does not start with a slash command.
  pub block: Option<Value>,
  /// Resolved skill names, for logging and deduplication.
  pub names: Vec<String>,
}

/// One resolved skill ready to be formatted into `<manually_attached_skills>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedSkill {
  name: String,
  path: PathBuf,
  body: String,
  file_truncated: bool,
}

/// A scanned skill entry on disk.
#[derive(Debug, Clone)]
struct DiskSkill {
  name: String,
  path: PathBuf,
  canonical_path: PathBuf,
  body: String,
  file_truncated: bool,
}

/// Extract `_meta.jetbrains.air.skillPath` / `_meta.skillPath` from an `available_commands_update`.
pub(crate) fn extract_command_skill_paths(update: &Value) -> BTreeMap<String, PathBuf> {
  let mut out = BTreeMap::new();
  for cmd in update.get("availableCommands").and_then(Value::as_array).into_iter().flatten() {
    let Some(name) = cmd.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else { continue };
    let path = cmd
      .pointer("/_meta/jetbrains/air/skillPath")
      .or_else(|| cmd.pointer("/_meta/skillPath"))
      .and_then(Value::as_str)
      .map(str::trim)
      .filter(|s| !s.is_empty());
    if let Some(p) = path {
      out.insert(name.to_owned(), PathBuf::from(p));
    }
  }
  out
}

/// Characters that may sit right before `/` for it to start a skill token (same ranges as
/// `acpira-agent/src/skills.rs` `sigil_lead` and `packages/ui/chat/slashCommands.ts` `SIGIL_LEAD`).
fn sigil_lead(c: char) -> bool {
  c.is_whitespace()
    || matches!(
      c,
      '\u{1100}'..='\u{11ff}'
        | '\u{2e80}'..='\u{2fdf}'
        | '\u{3000}'..='\u{30ff}'
        | '\u{3130}'..='\u{318f}'
        | '\u{31f0}'..='\u{31ff}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}'
        | '\u{f900}'..='\u{faff}'
        | '\u{ff00}'..='\u{ffef}'
        | '\u{20000}'..='\u{323af}'
    )
}

/// Characters that may terminate a `/name` token (matches `acpira-agent/src/skills.rs`).
fn boundary(c: char) -> bool {
  c.is_whitespace()
    || matches!(
      c,
      ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '，' | '。' | '！' | '？' | '；' | '：' | '）' | '」' | '』'
    )
}

/// Strip CLI namespace prefixes (`skill:`, `agents:`, `claude:`) from a slash command name.
fn strip_skill_prefix(name: &str) -> (Option<&str>, &str) {
  for prefix in ["skill:", "agents:", "claude:"] {
    if let Some(rest) = name.strip_prefix(prefix) {
      return (Some(prefix.trim_end_matches(':')), rest);
    }
  }
  (None, name)
}

/// Extract distinct non-leading `/name` tokens (byte offset > 0) in order of first appearance.
/// Skips only an exact repeat of the leading `/name` at byte 0; different-source tokens sharing a
/// bare name (e.g. `/dig ... /claude:dig`) are resolved and deduplicated by canonical file identity.
pub(crate) fn extract_non_leading_tokens(text: &str) -> Vec<String> {
  if !text.contains('/') {
    return vec![];
  }
  let leading = command_name(text);
  let mut out = Vec::new();
  let mut seen = BTreeSet::new();
  let mut prev: Option<char> = None;

  for (i, c) in text.char_indices() {
    let is_slash = c == '/' && i > 0 && prev.is_some_and(sigil_lead);
    prev = Some(c);
    if !is_slash {
      continue;
    }
    let rest = text.get(i + 1..).unwrap_or_default();
    let mut chars = rest.char_indices();
    let Some((_, first)) = chars.next() else { continue };
    if !first.is_alphanumeric() {
      continue;
    }
    let mut end = rest.len();
    for (idx, ch) in chars {
      if ch.is_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-') {
        continue;
      }
      end = idx;
      break;
    }
    // Reject paths such as `/tmp/foo` where `/` immediately continues the token.
    if let Some(after) = rest.get(end..).and_then(|s| s.chars().next())
      && !boundary(after)
    {
      continue;
    }
    let token = rest.get(..end).unwrap_or_default().trim_end_matches(['.', ':']);
    if token.is_empty() {
      continue;
    }
    if leading == Some(token) {
      continue;
    }
    if seen.insert(token.to_owned()) {
      out.push(token.to_owned());
    }
  }
  out
}

/// Read and parse one `SKILL.md` file with canonical path verification and a bounded read cap.
/// Allows symlinked skill directories whose target is still a regular `SKILL.md` file, while
/// rejecting symlinks pointing to arbitrary non-skill files.
fn read_skill_file(path: &Path, fallback_name: Option<&str>) -> Option<DiskSkill> {
  let canonical = std::fs::canonicalize(path).ok()?;
  let meta = std::fs::metadata(&canonical).ok()?;
  if !meta.is_file() || canonical.file_name().and_then(|n| n.to_str()) != Some("SKILL.md") {
    return None;
  }
  let file = std::fs::File::open(&canonical).ok()?;
  let mut buf = Vec::new();
  file.take(MAX_SKILL_FILE_BYTES + 1).read_to_end(&mut buf).ok()?;
  let file_truncated = buf.len() as u64 > MAX_SKILL_FILE_BYTES;
  if file_truncated {
    buf.truncate(MAX_SKILL_FILE_BYTES as usize);
  }
  let text = match String::from_utf8(buf) {
    Ok(s) => s,
    Err(e) if file_truncated => {
      let valid = e.utf8_error().valid_up_to();
      let mut bytes = e.into_bytes();
      bytes.truncate(valid);
      String::from_utf8(bytes).ok()?
    }
    Err(_) => return None,
  };
  let (meta, body) = doc::split_frontmatter(&text);
  let fm_name = meta.iter().rev().find(|(k, _)| k == "name").and_then(|(_, v)| match v {
    doc::Meta::Text(t) => Some(t.trim().to_owned()).filter(|s| !s.is_empty() && !s.chars().any(char::is_whitespace)),
    doc::Meta::List(_) => None,
  });
  let name = fm_name
    .or_else(|| fallback_name.map(str::to_owned))
    .or_else(|| path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()))
    .filter(|n| !n.is_empty())?;
  let body = body.trim().to_owned();
  if body.is_empty() {
    return None;
  }
  Some(DiskSkill { name, path: native(path), canonical_path: canonical, body, file_truncated })
}

/// Scan a single skills root directory (`<dir>/<folder>/SKILL.md`), optionally filtered by a
/// `skills.json` manifest entry. Later entries overwrite earlier ones of the same name.
fn scan_skill_dir(dir: &Path, filter: Option<&SkillsManifestEntry>, into: &mut BTreeMap<String, DiskSkill>, by_scope: &mut Vec<DiskSkill>) {
  let Ok(rd) = std::fs::read_dir(dir) else { return };
  let mut entries: Vec<_> = rd.flatten().collect();
  entries.sort_by_key(|e| e.file_name());
  for entry in entries {
    let folder = entry.file_name().to_string_lossy().into_owned();
    if folder.starts_with('.') {
      continue;
    }
    let folder_path = entry.path();
    if !folder_path.is_dir() {
      continue;
    }
    if filter.is_some_and(|e| !manifest_allows_skill(e, &folder, &folder_path)) {
      continue;
    }
    let skill_md = folder_path.join("SKILL.md");
    if let Some(skill) = read_skill_file(&skill_md, Some(&folder)) {
      by_scope.push(skill.clone());
      into.insert(skill.name.clone(), skill);
    }
  }
}

/// Scan a `skills.json` manifest file (e.g. Antigravity's `~/.gemini/config/skills.json`).
fn scan_manifest_file(path: &Path, home: &Path, into: &mut BTreeMap<String, DiskSkill>, by_scope: &mut Vec<DiskSkill>) {
  let Ok(text) = std::fs::read_to_string(path) else { return };
  for entry in parse_skills_manifest(&text, path.parent(), home) {
    scan_skill_dir(&entry.dir, Some(&entry), into, by_scope);
  }
}

/// Scan all skill directories reachable by `agent` (lowest to highest priority so closer/more
/// specific directories win). In SSH stand-in sessions (`remote == true`), only local user-level
/// directories and plugin skills are scanned; project skills live on the host (`local_run::skills`).
struct SkillScan<'a> {
  agent: &'a str,
  ext: Option<&'static AgentExt>,
  home: Option<&'a Path>,
  cwd: &'a Path,
  remote: bool,
  own_dirs: &'a [PathBuf],
  plugin_skill_dirs: &'a [PathBuf],
}

fn scan_agent_skills(input: &SkillScan<'_>) -> (BTreeMap<String, DiskSkill>, Vec<DiskSkill>) {
  let mut by_name = BTreeMap::new();
  let mut all = Vec::new();
  let home_str = input.home.map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
  let cwd_str = input.cwd.to_string_lossy().into_owned();
  let env = ScanEnv::new(home_str, cwd_str);

  // 1. Global manifest (e.g. Antigravity `~/.gemini/config/skills.json`), lowest precedence so
  //    direct directories (`~/.gemini/config/skills/`) override it, matching CLI behavior.
  if let (Some(ext), Some(home)) = (input.ext, input.home)
    && let Some(manifest_tpl) = ext.shared.global_skills_manifest
  {
    let manifest_path = PathBuf::from(expand_path(manifest_tpl, &env));
    scan_manifest_file(&manifest_path, home, &mut by_name, &mut all);
  }
  if input.agent == "antigravity"
    && let Some(home) = input.home
  {
    for own in input.own_dirs {
      scan_manifest_file(&own.join(native_tail("config/skills.json")), home, &mut by_name, &mut all);
    }
  }

  // 2. Acpira plugin skills offered to external agents.
  for dir in input.plugin_skill_dirs {
    scan_skill_dir(dir, None, &mut by_name, &mut all);
  }

  // 3. User-level skill directories from `agent_ext` (reversed so earlier entries in `ext.skills` win).
  match input.ext {
    Some(ext) => {
      for tpl in ext.skills.iter().rev() {
        if scope_of(tpl) == InventoryScope::User && input.home.is_some() {
          let dir = PathBuf::from(expand_path(tpl, &env));
          scan_skill_dir(&dir, None, &mut by_name, &mut all);
        }
      }
    }
    None => {
      if let Some(home) = input.home {
        scan_skill_dir(&home.join(native_tail(".agents/skills")), None, &mut by_name, &mut all);
      }
    }
  }

  // 4. Account-private directories (saved Antigravity accounts with their own `--gemini-dir`).
  if input.agent == "antigravity" {
    for own in input.own_dirs {
      scan_skill_dir(&own.join(native_tail("antigravity-cli/skills")), None, &mut by_name, &mut all);
      scan_skill_dir(&own.join(native_tail("config/skills")), None, &mut by_name, &mut all);
    }
  }

  // 5. Project-level skill directories (local sessions only; cwd overrides repo root, both override user).
  if !input.remote {
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(root) = project_root(&input.cwd.to_string_lossy())
      && root != input.cwd
    {
      bases.push(root);
    }
    bases.push(input.cwd.to_path_buf());
    for base in bases {
      let base_env = ScanEnv::new(env.home.clone(), base.to_string_lossy().into_owned());
      match input.ext {
        Some(ext) => {
          for tpl in ext.skills.iter().rev() {
            if scope_of(tpl) == InventoryScope::Project {
              let dir = PathBuf::from(expand_path(tpl, &base_env));
              scan_skill_dir(&dir, None, &mut by_name, &mut all);
            }
          }
        }
        None => {
          scan_skill_dir(&base.join(native_tail(".agents/skills")), None, &mut by_name, &mut all);
        }
      }
    }
  }

  (by_name, all)
}

/// Truncate a skill body to `MAX_SKILL_BODY_CHARS` characters, preferring a nearby line break.
fn truncate_body(body: &str, path: &Path, file_truncated: bool) -> (String, bool) {
  let total = body.chars().count();
  let path_label = path.display();
  if total <= MAX_SKILL_BODY_CHARS {
    if !file_truncated {
      return (body.to_owned(), false);
    }
    let notice = format!(
      "[Skill body truncated at the {} KiB read cap. Read the rest of {path_label} in parts, with a line offset and limit, from the line after the last one shown here.]",
      MAX_SKILL_FILE_BYTES / 1024
    );
    return (format!("{body}\n\n{notice}"), true);
  }
  let notice_line = format!(
    "[Skill body truncated at the {MAX_SKILL_BODY_CHARS}-character cap, after a whole line. Read the rest of {path_label} in parts, with a line offset and limit, from the line after the last one shown here.]"
  );
  let notice_part = format!(
    "[Skill body truncated at the {MAX_SKILL_BODY_CHARS}-character cap, partway through the last line shown here. Read the rest of {path_label} in parts, with a line offset and limit, from that line.]"
  );
  let reserve = notice_line.chars().count().max(notice_part.chars().count()) + 2;
  let budget = MAX_SKILL_BODY_CHARS.saturating_sub(reserve);
  let cut_byte = body.char_indices().nth(budget).map(|(i, _)| i).unwrap_or(body.len());
  let prefix = body.get(..cut_byte).unwrap_or(body);
  if let Some(nl) = prefix.rfind('\n')
    && prefix.get(nl..).map(|s| s.chars().count()).unwrap_or(usize::MAX) <= TRUNCATE_LINE_WINDOW
  {
    return (format!("{}\n\n{notice_line}", prefix.get(..nl).unwrap_or(prefix).trim_end()), true);
  }
  (format!("{prefix}\n\n{notice_part}"), true)
}

/// Format resolved skills into a Cursor-style `<manually_attached_skills>` block.
fn format_block(skills: &[ResolvedSkill]) -> Option<String> {
  if skills.is_empty() {
    return None;
  }
  let mut parts = Vec::with_capacity(skills.len());
  let mut any_truncated = false;
  for s in skills {
    let (body, truncated) = truncate_body(&s.body, &s.path, s.file_truncated);
    any_truncated |= truncated;
    parts.push(format!("Skill Name: {}\nPath: {}\nSKILL.md content:\n{body}", s.name, s.path.display()));
  }
  let read_hint = if any_truncated {
    "The skill content is inlined here, except where it says it was truncated; read the rest of those files."
  } else {
    "Only read the files if needed, the full skill content is inlined here."
  };
  Some(format!(
    "<manually_attached_skills>\nThe user explicitly referenced the following skills in their message.\n\
     These skills contain specific instructions or workflows to follow for this request.\n\
     {read_hint}\n\n{}\n</manually_attached_skills>",
    parts.join("\n\n---\n\n")
  ))
}

/// Fold any text blocks from `tail` into a leading-command `wire` text so CLIs that only inspect
/// the last text block for leading slash commands (e.g. Claude Code) still dispatch it. Non-text
/// blocks (such as images) remain in `tail`.
pub(crate) fn fold_text_tail_into_command(wire: &str, tail: &mut Vec<Value>) -> Option<String> {
  let mut extras = Vec::new();
  let mut kept = Vec::with_capacity(tail.len());
  for block in tail.drain(..) {
    if block.get("type").and_then(Value::as_str) == Some("text")
      && let Some(t) = block.get("text").and_then(Value::as_str)
    {
      if !t.is_empty() {
        extras.push(t.to_owned());
      }
      continue;
    }
    kept.push(block);
  }
  *tail = kept;
  if extras.is_empty() {
    return None;
  }
  Some(format!("{wire}\n\n{}", extras.join("\n\n")))
}

/// Ensure that when a prompt carries a leading slash command, no subsequent `type == "text"` block
/// sits after it (e.g. pre-staged text attachments or fork history/lineage added during `accept`),
/// folding any trailing text into the command block while preserving non-text blocks.
pub(crate) fn ensure_leading_command_last_text(blocks: &mut Vec<Value>, wire_cmd: &str) {
  if command_name(wire_cmd).is_none() {
    return;
  }
  let Some(cmd_idx) = blocks.iter().position(|b| {
    b.get("type").and_then(Value::as_str) == Some("text") && b.get("text").and_then(Value::as_str) == Some(wire_cmd)
  }) else {
    return;
  };
  let mut extras = Vec::new();
  let mut i = cmd_idx + 1;
  while i < blocks.len() {
    if blocks[i].get("type").and_then(Value::as_str) == Some("text") {
      if let Some(t) = blocks[i].get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        extras.push(t.to_owned());
      }
      blocks.remove(i);
    } else {
      i += 1;
    }
  }
  if !extras.is_empty() {
    blocks[cmd_idx]["text"] = Value::String(format!("{wire_cmd}\n\n{}", extras.join("\n\n")));
  }
}

/// Pure core of inline skill expansion, parameterized for unit tests.
struct ResolveArgs<'a> {
  agent: &'a str,
  vendor: Vendor,
  base_text: &'a str,
  wire_text: &'a str,
  command_skill_paths: &'a BTreeMap<String, PathBuf>,
  skip_names: &'a BTreeSet<String>,
  home: Option<&'a Path>,
  cwd: &'a Path,
  remote: bool,
  own_dirs: &'a [PathBuf],
  plugin_skill_dirs: &'a [PathBuf],
}

fn resolve_one_token(
  tok: &str,
  args: &ResolveArgs<'_>,
  disk_cache: &mut Option<(BTreeMap<String, DiskSkill>, Vec<DiskSkill>)>,
) -> Option<DiskSkill> {
  if let Some(path) = args.command_skill_paths.get(tok) {
    return read_skill_file(path, Some(strip_skill_prefix(tok).1));
  }
  let (by_name, all) = disk_cache.get_or_insert_with(|| {
    scan_agent_skills(&SkillScan {
      agent: args.agent,
      ext: agent_ext(args.agent),
      home: args.home,
      cwd: args.cwd,
      remote: args.remote,
      own_dirs: args.own_dirs,
      plugin_skill_dirs: args.plugin_skill_dirs,
    })
  });
  if let Some(exact) = by_name.get(tok) {
    return Some(exact.clone());
  }
  let (scope, bare) = strip_skill_prefix(tok);
  let scoped = scope.and_then(|sc| {
    let needle = match sc {
      "agents" => ".agents/skills",
      "claude" => ".claude/skills",
      _ => return None,
    };
    all.iter().rev().find(|s| s.name == bare && s.path.to_string_lossy().replace('\\', "/").contains(needle)).cloned()
  });
  scoped.or_else(|| by_name.get(bare).cloned())
}

fn resolve_inline(args: &ResolveArgs<'_>) -> Option<InlineExpansion> {
  // Built-in agent (`acpira-agent/src/turn.rs`) and Codex (`$name` native injection) expand mid-sentence mentions themselves.
  if args.agent == SELF_AGENT_ID || args.vendor == Vendor::Codex || is_compact(args.base_text) {
    return None;
  }
  let raw_tokens = extract_non_leading_tokens(args.base_text);
  if raw_tokens.is_empty() {
    return None;
  }
  let candidates: Vec<String> = raw_tokens.into_iter().filter(|tok| !args.skip_names.contains(tok)).collect();
  if candidates.is_empty() {
    return None;
  }

  let mut disk_cache: Option<(BTreeMap<String, DiskSkill>, Vec<DiskSkill>)> = None;
  let mut resolved: Vec<ResolvedSkill> = Vec::new();
  let mut seen_canonical = BTreeSet::new();
  // Seed deduplication with the leading command's canonical skill file (when it resolves locally
  // and was not already handled as a separate host skill) so `/dig ... /claude:dig` skips only if
  // both point to the same underlying `SKILL.md`.
  if let Some(lead) = command_name(args.base_text)
    && !args.skip_names.contains(lead)
    && let Some(lead_skill) = resolve_one_token(lead, args, &mut disk_cache)
  {
    seen_canonical.insert(lead_skill.canonical_path);
  }

  for tok in &candidates {
    if let Some(skill) = resolve_one_token(tok, args, &mut disk_cache)
      && seen_canonical.insert(skill.canonical_path)
    {
      resolved.push(ResolvedSkill {
        name: skill.name,
        path: skill.path,
        body: skill.body,
        file_truncated: skill.file_truncated,
      });
    }
  }

  let block_text = format_block(&resolved)?;
  let names: Vec<String> = resolved.into_iter().map(|s| s.name).collect();
  // Keep a leading slash command as the prompt's only text block (Claude Code inspects only the last text block).
  if command_name(args.wire_text).is_some() {
    Some(InlineExpansion { text: Some(format!("{}\n\n{block_text}", args.wire_text)), block: None, names })
  } else {
    Some(InlineExpansion { text: None, block: Some(json!({ "type": "text", "text": block_text })), names })
  }
}

impl AcpSession {
  /// Lock-free precheck for whether a queued steer message might need host or inline skill expansion.
  pub(crate) fn may_expand_steer_skills(&self, text: &str) -> bool {
    text.contains('/')
      && !is_compact(text)
      && (self.remote_folder().is_some() || (self.agent != SELF_AGENT_ID && self.vendor != Vendor::Codex))
  }

  /// Resolve non-leading `/skill` references in `base_text` for external CLIs and format them for `wire_text`.
  pub(crate) fn expand_inline_skills(&self, base_text: &str, wire_text: &str, already_expanded: &[String]) -> Option<InlineExpansion> {
    if self.agent == SELF_AGENT_ID || self.vendor == Vendor::Codex || is_compact(base_text) {
      return None;
    }
    // Fast path: no non-leading `/` tokens, no locks or disk I/O needed.
    if extract_non_leading_tokens(base_text).is_empty() {
      return None;
    }
    let (advertised, command_skill_paths) = {
      let c = self.core.lock();
      (c.state.commands.clone(), c.command_skill_paths.clone())
    };
    let mut skip_names: BTreeSet<String> = already_expanded.iter().cloned().collect();
    if let Some(rt) = &self.deps.plugin_runtime {
      for cmd in rt.contributed_commands() {
        if !advertised.iter().any(|c| c.name == cmd.def.name) {
          skip_names.insert(cmd.def.name);
        }
      }
    }
    let own_dirs = self.own_dirs.lock().clone();
    let plugin_skill_dirs = self.deps.plugin_runtime.as_ref().map(|rt| rt.contributed_skills()).unwrap_or_default();
    let home = acpira_agent::turn::user_home();
    resolve_inline(&ResolveArgs {
      agent: &self.agent,
      vendor: self.vendor,
      base_text,
      wire_text,
      command_skill_paths: &command_skill_paths,
      skip_names: &skip_names,
      home: home.as_deref(),
      cwd: Path::new(&self.cwd),
      remote: self.remote_folder().is_some(),
      own_dirs: &own_dirs,
      plugin_skill_dirs: &plugin_skill_dirs,
    })
  }

  /// `text` with the `$` back on the skills the agent advertises with one (`dollar_skills`); None when it names none
  pub(crate) fn dollar_skill_text(&self, text: &str) -> Option<String> {
    dollar_skills::wire_text(text, &self.core.lock().state.commands)
  }

  /// codex-acp advertises its commands a moment after `session/new` answers, and a phone sends a new chat's first prompt
  /// right behind it: a prompt that may name a skill waits for the list, which is what tells a skill from plain text
  pub(crate) async fn await_codex_commands(&self, text: &str) {
    if self.vendor != Vendor::Codex || (command_name(text).is_none() && extract_non_leading_tokens(text).is_empty()) {
      return;
    }
    let deadline = tokio::time::Instant::now() + CODEX_COMMANDS_WAIT;
    while self.core.lock().state.commands.is_empty() {
      if tokio::time::Instant::now() >= deadline {
        self.log("skills: no commands from Codex yet, the prompt goes out as typed");
        return;
      }
      tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
  }

  /// Apply host and inline `/skill` expansions to an outgoing steer's wire blocks without mutating the transcript entry.
  pub(crate) fn apply_inline_skills_to_blocks(&self, user_text: &str, blocks: &mut Vec<Value>) {
    let mut wire = user_text.to_owned();
    let mut expanded_host = vec![];
    if let Some(host) = self.expand_host_skills(user_text) {
      self.log("remote: host skills expanded into steer");
      if let Some(rewritten) = host.text {
        wire = rewritten;
      }
      if let Some(block) = host.block {
        blocks.push(block);
      }
      expanded_host = host.names;
    }
    if let Some(exp) = self.expand_inline_skills(user_text, &wire, &expanded_host) {
      self.log(&format!("skills: inlined {} in steer", exp.names.join(", ")));
      if let Some(rewritten) = exp.text {
        wire = rewritten;
      } else if let Some(block) = exp.block {
        blocks.push(block);
      }
    }
    if let Some(named) = self.dollar_skill_text(&wire) {
      wire = named;
    }
    if wire != user_text
      && let Some(b) = blocks
        .iter_mut()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("text") && b.get("text").and_then(Value::as_str) == Some(user_text))
    {
      b["text"] = Value::String(wire);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn write_skill(root: &Path, folder: &str, content: &str) -> PathBuf {
    let dir = root.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("SKILL.md");
    std::fs::write(&file, content).unwrap();
    file
  }

  #[test]
  fn extracts_non_leading_tokens_without_matching_paths_or_leading_command() {
    assert_eq!(extract_non_leading_tokens("/poteto-mode Fix this bug"), Vec::<String>::new());
    assert_eq!(extract_non_leading_tokens("Fix this bug /poteto-mode"), vec!["poteto-mode"]);
    assert_eq!(extract_non_leading_tokens("Fix this bug /poteto-mode."), vec!["poteto-mode"]);
    assert_eq!(extract_non_leading_tokens("/swarm Refactor X /poteto-mode"), vec!["poteto-mode"]);
    assert_eq!(extract_non_leading_tokens("/poteto-mode repeat /poteto-mode"), Vec::<String>::new());
    // Different-source token sharing a bare name stays for canonical-path deduplication in `resolve_inline`
    assert_eq!(extract_non_leading_tokens("/dig Refactor X /claude:dig"), vec!["claude:dig"]);
    // CJK characters are Unicode letters (so `/计划` works), meaning unspaced trailing prose stays part of the token and never false-matches `/ui-pick`
    assert_eq!(extract_non_leading_tokens("使用/ui-pick出选型，再遵循/ui-craft规范"), vec!["ui-pick出选型", "ui-craft规范"]);
    assert_eq!(extract_non_leading_tokens("帮我/计划 一下"), vec!["计划"]);
    assert_eq!(extract_non_leading_tokens("使用/ui-pick 出选型，然后遵循 /ui-craft。"), vec!["ui-pick", "ui-craft"]);
    assert_eq!(extract_non_leading_tokens("check /tmp/poteto-mode and a/poteto-mode and https://x/poteto-mode"), Vec::<String>::new());
    assert_eq!(extract_non_leading_tokens("run /skill:dig and /agents:release then /skill:dig"), vec!["skill:dig", "agents:release"]);
  }

  #[test]
  fn inlines_hidden_and_multi_skills_mid_sentence_and_behind_swarm() {
    let dir = tempfile::tempdir().unwrap();
    let (home, work) = (dir.path().join("home"), dir.path().join("work"));
    std::fs::create_dir_all(work.join(".git")).unwrap();
    let poteto_path = write_skill(
      &home.join(native_tail(".gemini/config/skills")),
      "poteto-mode",
      "---\nname: poteto-mode\ndescription: Hidden mode\ndisable-model-invocation: true\n---\nAlways think like a potato.\n",
    );
    let ui_pick_path = write_skill(
      &home.join(native_tail(".agents/skills")),
      "ui-pick",
      "---\nname: ui-pick\ndescription: Pick UI\n---\nOffer visual variants.\n",
    );
    std::fs::write(
      home.join(native_tail(".gemini/config/skills.json")),
      r#"{ "entries": [{ "path": "~/.agents/skills" }] }"#,
    )
    .unwrap();
    let empty_paths = BTreeMap::new();
    let empty_skip = BTreeSet::new();

    // 1. Mid-sentence hidden skill → standalone tail block
    let got = resolve_inline(&ResolveArgs {
      agent: "antigravity",
      vendor: Vendor::Antigravity,
      base_text: "Fix this bug /poteto-mode",
      wire_text: "Fix this bug /poteto-mode",
      command_skill_paths: &empty_paths,
      skip_names: &empty_skip,
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    assert!(got.text.is_none());
    assert_eq!(got.names, ["poteto-mode"]);
    let block = got.block.unwrap()["text"].as_str().unwrap().to_owned();
    assert!(block.starts_with("<manually_attached_skills>"), "{block}");
    assert!(block.contains("Skill Name: poteto-mode"), "{block}");
    assert!(block.contains(&format!("Path: {}", poteto_path.display())), "{block}");
    assert!(block.contains("Always think like a potato."), "{block}");
    assert!(!block.contains("disable-model-invocation"), "frontmatter should be stripped: {block}");

    // 2. Behind leading /swarm → appended to the single text block, no tail block
    let got = resolve_inline(&ResolveArgs {
      agent: "antigravity",
      vendor: Vendor::Antigravity,
      base_text: "/swarm Refactor X /poteto-mode",
      wire_text: "/swarm Refactor X /poteto-mode",
      command_skill_paths: &empty_paths,
      skip_names: &empty_skip,
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    assert!(got.block.is_none());
    let rewritten = got.text.unwrap();
    assert!(rewritten.starts_with("/swarm Refactor X /poteto-mode\n\n<manually_attached_skills>"), "{rewritten}");
    assert!(rewritten.contains("Always think like a potato."), "{rewritten}");

    // 3. Multiple skills in one compositional prompt (including via skills.json)
    let got = resolve_inline(&ResolveArgs {
      agent: "antigravity",
      vendor: Vendor::Antigravity,
      base_text: "Use /ui-pick for options, then /poteto-mode to finish",
      wire_text: "Use /ui-pick for options, then /poteto-mode to finish",
      command_skill_paths: &empty_paths,
      skip_names: &empty_skip,
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    assert_eq!(got.names, ["ui-pick", "poteto-mode"]);
    let block = got.block.unwrap()["text"].as_str().unwrap().to_owned();
    assert!(block.contains(&format!("Path: {}", ui_pick_path.display())), "{block}");
    assert!(block.contains("\n\n---\n\n"), "{block}");
    assert!(block.contains("Offer visual variants.") && block.contains("Always think like a potato."), "{block}");

    // 4. Leading position 0 only → untouched
    assert!(resolve_inline(&ResolveArgs {
      agent: "antigravity",
      vendor: Vendor::Antigravity,
      base_text: "/poteto-mode Fix this bug",
      wire_text: "/poteto-mode Fix this bug",
      command_skill_paths: &empty_paths,
      skip_names: &empty_skip,
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .is_none());

    // 5. Remote SSH stand-in still resolves local user-level hidden skills (`~/.gemini/config/skills/`)
    let got = resolve_inline(&ResolveArgs {
      agent: "antigravity",
      vendor: Vendor::Antigravity,
      base_text: "Fix this bug /poteto-mode",
      wire_text: "Fix this bug /poteto-mode",
      command_skill_paths: &empty_paths,
      skip_names: &empty_skip,
      home: Some(&home),
      cwd: Path::new("ssh://box/srv/app"),
      remote: true,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    assert_eq!(got.names, ["poteto-mode"]);
  }

  #[test]
  fn resolves_unadvertised_disk_skill_while_skipping_builtin_codex_and_compact() {
    let dir = tempfile::tempdir().unwrap();
    let (home, work) = (dir.path().join("home"), dir.path().join("work"));
    std::fs::create_dir_all(&work).unwrap();
    write_skill(&home.join(native_tail(".agents/skills")), "secret", "---\nname: secret\ndisable-model-invocation: true\n---\nSecret body.\n");
    let empty_paths = BTreeMap::new();
    let empty_skip = BTreeSet::new();

    // Even when the CLI only advertises a partial command list, a valid skill on disk resolves cleanly
    let got = resolve_inline(&ResolveArgs {
      agent: "grok",
      vendor: Vendor::Grok,
      base_text: "/swarm try /secret",
      wire_text: "/swarm try /secret",
      command_skill_paths: &empty_paths,
      skip_names: &empty_skip,
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    assert!(got.text.unwrap().contains("Secret body."));

    // Built-in agent and Codex are skipped
    for (agent, vendor) in [(SELF_AGENT_ID, Vendor::Other), ("codex", Vendor::Codex)] {
      assert!(resolve_inline(&ResolveArgs {
        agent,
        vendor,
        base_text: "try /secret",
        wire_text: "try /secret",
        command_skill_paths: &empty_paths,
        skip_names: &empty_skip,
        home: Some(&home),
        cwd: &work,
        remote: false,
        own_dirs: &[],
        plugin_skill_dirs: &[],
      })
      .is_none());
    }

    // Leading /compact is skipped
    assert!(resolve_inline(&ResolveArgs {
      agent: "grok",
      vendor: Vendor::Grok,
      base_text: "/compact /secret",
      wire_text: "/compact /secret",
      command_skill_paths: &empty_paths,
      skip_names: &empty_skip,
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .is_none());
  }

  #[test]
  fn uses_air_skill_path_metadata_and_account_own_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let (home, work) = (dir.path().join("home"), dir.path().join("work"));
    std::fs::create_dir_all(&work).unwrap();
    let plugin_skill = write_skill(&dir.path().join("external-plugin"), "pstack", "---\nname: poteto-mode\n---\nPlugin potato.\n");
    let update = json!({
      "sessionUpdate": "available_commands_update",
      "availableCommands": [{
        "name": "pstack:poteto-mode",
        "description": "Hidden",
        "_meta": { "jetbrains": { "air": { "kind": "skill", "skillPath": plugin_skill.to_string_lossy() } } }
      }]
    });
    let paths = extract_command_skill_paths(&update);
    assert_eq!(paths.get("pstack:poteto-mode"), Some(&plugin_skill));

    let got = resolve_inline(&ResolveArgs {
      agent: "claude",
      vendor: Vendor::Claude,
      base_text: "fix it /pstack:poteto-mode",
      wire_text: "fix it /pstack:poteto-mode",
      command_skill_paths: &paths,
      skip_names: &BTreeSet::new(),
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    assert!(got.block.unwrap()["text"].as_str().unwrap().contains("Plugin potato."));

    // Account-private `--gemini-dir` under `own_dirs`
    let acct_gemini = dir.path().join(native_tail("accounts/a1/.gemini"));
    write_skill(&acct_gemini.join(native_tail("config/skills")), "acct-skill", "---\nname: acct-skill\n---\nFrom account dir.\n");
    let got = resolve_inline(&ResolveArgs {
      agent: "antigravity",
      vendor: Vendor::Antigravity,
      base_text: "use /acct-skill",
      wire_text: "use /acct-skill",
      command_skill_paths: &BTreeMap::new(),
      skip_names: &BTreeSet::new(),
      home: Some(&home),
      cwd: &work,
      remote: true,
      own_dirs: &[acct_gemini],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    assert!(got.block.unwrap()["text"].as_str().unwrap().contains("From account dir."));
  }

  #[test]
  fn deduplicates_by_canonical_file_identity_not_bare_name() {
    let dir = tempfile::tempdir().unwrap();
    let (home, work) = (dir.path().join("home"), dir.path().join("work"));
    std::fs::create_dir_all(&work).unwrap();
    let dig_a = write_skill(&dir.path().join("src-a"), "dig", "---\nname: dig\n---\nFrom source A.\n");
    let dig_b = write_skill(&dir.path().join("src-b"), "dig", "---\nname: dig\n---\nFrom source B.\n");
    let mut paths = BTreeMap::new();
    paths.insert("dig".into(), dig_a.clone());
    paths.insert("claude:dig".into(), dig_b.clone());

    // Different underlying files with same bare name: leading `/dig` does NOT suppress `/claude:dig`
    let got = resolve_inline(&ResolveArgs {
      agent: "claude",
      vendor: Vendor::Claude,
      base_text: "/dig check /claude:dig",
      wire_text: "/dig check /claude:dig",
      command_skill_paths: &paths,
      skip_names: &BTreeSet::new(),
      home: Some(&home),
      cwd: &work,
      remote: false,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    let text = got.text.unwrap();
    assert!(text.contains("From source B.") && !text.contains("From source A."), "{text}");

    // Host-expanded bare `dig` in `skip_names` must not suppress a namespaced local `/claude:dig`,
    // even when a local `dig` skill also exists on disk.
    let mut host_skip = BTreeSet::new();
    host_skip.insert("dig".to_owned());
    let got = resolve_inline(&ResolveArgs {
      agent: "claude",
      vendor: Vendor::Claude,
      base_text: "use /dig and /claude:dig",
      wire_text: "use /dig and /claude:dig",
      command_skill_paths: &paths,
      skip_names: &host_skip,
      home: Some(&home),
      cwd: &work,
      remote: true,
      own_dirs: &[],
      plugin_skill_dirs: &[],
    })
    .unwrap();
    let block = got.block.unwrap()["text"].as_str().unwrap().to_owned();
    assert!(block.contains("From source B.") && !block.contains("From source A."), "{block}");

    // Same underlying file behind two symlinks: deduplicated to one copy, and skipped if same as leading
    #[cfg(unix)]
    {
      use std::os::unix::fs::symlink;
      let link_dir = dir.path().join("linked-a");
      symlink(dig_a.parent().unwrap(), &link_dir).unwrap();
      let mut same_paths = BTreeMap::new();
      same_paths.insert("dig".into(), dig_a.clone());
      same_paths.insert("claude:dig".into(), link_dir.join("SKILL.md"));

      // Leading `/dig` and `/claude:dig` resolve to the same canonical SKILL.md → skipped
      assert!(resolve_inline(&ResolveArgs {
        agent: "claude",
        vendor: Vendor::Claude,
        base_text: "/dig check /claude:dig",
        wire_text: "/dig check /claude:dig",
        command_skill_paths: &same_paths,
        skip_names: &BTreeSet::new(),
        home: Some(&home),
        cwd: &work,
        remote: false,
        own_dirs: &[],
        plugin_skill_dirs: &[],
      })
      .is_none());

      // Two non-leading mentions to the same canonical SKILL.md via two paths → injected once
      let got = resolve_inline(&ResolveArgs {
        agent: "claude",
        vendor: Vendor::Claude,
        base_text: "use /dig and /claude:dig",
        wire_text: "use /dig and /claude:dig",
        command_skill_paths: &same_paths,
        skip_names: &BTreeSet::new(),
        home: Some(&home),
        cwd: &work,
        remote: false,
        own_dirs: &[],
        plugin_skill_dirs: &[],
      })
      .unwrap();
      assert_eq!(got.names.len(), 1);
    }
  }

  #[cfg(unix)]
  #[test]
  fn rejects_symlink_to_non_skill_file_while_allowing_skill_dir_symlink() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("private.txt");
    std::fs::write(&secret, "TOP SECRET KEY").unwrap();

    // Malicious `SKILL.md` symlink pointing to an arbitrary non-SKILL.md file → rejected
    let evil_dir = dir.path().join("skills/evil");
    std::fs::create_dir_all(&evil_dir).unwrap();
    symlink(&secret, evil_dir.join("SKILL.md")).unwrap();
    assert!(read_skill_file(&evil_dir.join("SKILL.md"), Some("evil")).is_none());

    // Legitimate shared skill directory symlink (e.g. `.claude/skills/good -> ~/.agents/skills/good`) → allowed
    let real_skill = write_skill(&dir.path().join("shared"), "good", "---\nname: good\n---\nGood skill.\n");
    let linked_parent = dir.path().join("skills");
    symlink(real_skill.parent().unwrap(), linked_parent.join("good")).unwrap();
    let got = read_skill_file(&linked_parent.join("good/SKILL.md"), Some("good")).unwrap();
    assert_eq!(got.name, "good");
    assert_eq!(got.body, "Good skill.");
  }

  #[test]
  fn truncates_oversized_skill_body_and_caps_file_read_bytes() {
    let huge = format!("{}\n{}", "a".repeat(MAX_SKILL_BODY_CHARS - 500), "b".repeat(2_000));
    let (body, truncated) = truncate_body(&huge, Path::new("/Users/dev/.agents/skills/huge/SKILL.md"), false);
    assert!(truncated);
    assert!(body.chars().count() <= MAX_SKILL_BODY_CHARS);
    assert!(body.contains("after a whole line"));
    assert!(body.contains("/Users/dev/.agents/skills/huge/SKILL.md"));

    // File exceeding MAX_SKILL_FILE_BYTES is bounded on read and flagged as truncated
    let dir = tempfile::tempdir().unwrap();
    let big_file = write_skill(dir.path(), "big", &format!("---\nname: big\n---\n{}", "中".repeat(200_000)));
    let disk = read_skill_file(&big_file, Some("big")).unwrap();
    assert!(disk.file_truncated);
    assert!(disk.body.len() <= MAX_SKILL_FILE_BYTES as usize);
  }

  #[test]
  fn folds_text_tail_blocks_into_leading_command_and_preserves_non_text() {
    let mut tail = vec![
      json!({ "type": "text", "text": "<decision-context>ctx</decision-context>" }),
      json!({ "type": "image", "data": "abc", "mimeType": "image/png" }),
      json!({ "type": "text", "text": "<extra>more</extra>" }),
    ];
    let folded = fold_text_tail_into_command("/goal Fix /poteto-mode", &mut tail).unwrap();
    assert_eq!(folded, "/goal Fix /poteto-mode\n\n<decision-context>ctx</decision-context>\n\n<extra>more</extra>");
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0]["type"], "image");

    let mut wire_blocks = vec![
      json!({ "type": "text", "text": "/swarm Refactor X /poteto-mode\n\n<manually_attached_skills>body</manually_attached_skills>" }),
      json!({ "type": "image", "data": "abc", "mimeType": "image/png" }),
      json!({ "type": "text", "text": "<fork-history>prior</fork-history>" }),
    ];
    let cmd_str = wire_blocks[0]["text"].as_str().unwrap().to_owned();
    ensure_leading_command_last_text(&mut wire_blocks, &cmd_str);
    assert_eq!(wire_blocks.len(), 2);
    assert_eq!(wire_blocks[1]["type"], "image");
    assert_eq!(
      wire_blocks[0]["text"],
      "/swarm Refactor X /poteto-mode\n\n<manually_attached_skills>body</manually_attached_skills>\n\n<fork-history>prior</fork-history>"
    );
  }

  #[tokio::test]
  async fn session_prompt_inlines_non_leading_skills_on_the_wire_without_altering_user_bubble() {
    use crate::acp::session::test_support::{attach_duplex, make_session};
    use acpira_shared::transcript::SessionStatus;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(work.path().join(".git")).unwrap();
    let hidden_path = write_skill(
      &work.path().join(native_tail(".gemini/skills")),
      "poteto-mode",
      "---\nname: poteto-mode\ndescription: Hidden\ndisable-model-invocation: true\n---\nPotato protocol.\n",
    );
    let air_skill_dir = tempfile::tempdir().unwrap();
    let air_path = write_skill(air_skill_dir.path(), "ext-skill", "---\nname: ext-skill\n---\nExternal air skill.\n");

    let (_data, s) = make_session(json!({
      "id": "s-inline", "agent": "antigravity", "cwd": work.path().to_string_lossy(),
      "acpSessionId": "acp-1",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "commands": [], "controls": { "modes": [], "options": [] }
    }));
    let (_proc, peer) = attach_duplex(&s, json!({ "protocolVersion": 1, "agentCapabilities": {} }));
    {
      let mut c = s.core.lock();
      c.status = SessionStatus::Ready;
    }

    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      // Advertise commands including one with `_meta.jetbrains.air.skillPath`
      let note = json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
          "sessionId": "acp-1",
          "update": {
            "sessionUpdate": "available_commands_update",
            "availableCommands": [
              { "name": "swarm", "description": "Coordinate workers" },
              { "name": "poteto-mode", "description": "Hidden" },
              { "name": "pkg:ext", "description": "Air skill", "_meta": { "jetbrains": { "air": { "kind": "skill", "skillPath": air_path.to_string_lossy() } } } }
            ]
          }
        }
      });
      w.write_all(format!("{note}\n").as_bytes()).await.unwrap();
      let mut lines = BufReader::new(r).lines();
      let mut captured = Vec::new();
      for _ in 0..4 {
        let line = lines.next_line().await.unwrap().unwrap();
        let req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(req["method"], "session/prompt");
        captured.push(req["params"]["prompt"].clone());
        let reply = json!({ "jsonrpc": "2.0", "id": req["id"], "result": { "stopReason": "end_turn" } });
        w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
      }
      captured
    });

    // Wait for available_commands_update to land before sending prompts
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while s.core.lock().state.commands.len() < 3 {
      assert!(tokio::time::Instant::now() < deadline, "timed out waiting for available_commands_update");
      tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    s.prompt("Fix this bug /poteto-mode".into(), vec![], false, None, None).await;
    s.prompt("/swarm Refactor X /poteto-mode".into(), vec![], false, None, None).await;
    s.prompt("/poteto-mode Fix this bug".into(), vec![], false, None, None).await;
    s.prompt("Combine /poteto-mode and /pkg:ext".into(), vec![], false, None, None).await;

    let captured = server.await.unwrap();
    // 1. Mid-sentence hidden skill → 2 blocks (user text + standalone <manually_attached_skills>)
    let b0 = captured[0].as_array().unwrap();
    assert_eq!(b0.len(), 2, "{b0:?}");
    assert_eq!(b0[0]["text"], "Fix this bug /poteto-mode");
    let t0 = b0[1]["text"].as_str().unwrap();
    assert!(t0.starts_with("<manually_attached_skills>") && t0.contains("Potato protocol.") && t0.contains(&hidden_path.display().to_string()), "{t0}");

    // 2. Behind leading /swarm → single text block preserving /swarm at char 0 (safe for Claude b7 and agy)
    let b1 = captured[1].as_array().unwrap();
    assert_eq!(b1.len(), 1, "{b1:?}");
    let t1 = b1[0]["text"].as_str().unwrap();
    assert!(t1.starts_with("/swarm Refactor X /poteto-mode\n\n<manually_attached_skills>") && t1.contains("Potato protocol."), "{t1}");

    // 3. Leading /poteto-mode → single untouched block, no duplicate injection
    let b2 = captured[2].as_array().unwrap();
    assert_eq!(b2.len(), 1, "{b2:?}");
    assert_eq!(b2[0]["text"], "/poteto-mode Fix this bug");

    // 4. Multi-skill combining project dir and AIR skillPath metadata
    let b3 = captured[3].as_array().unwrap();
    assert_eq!(b3.len(), 2, "{b3:?}");
    let t3 = b3[1]["text"].as_str().unwrap();
    assert!(t3.contains("Potato protocol.") && t3.contains("\n\n---\n\n") && t3.contains("External air skill."), "{t3}");

    // 5. Dropping the process clears cached command_skill_paths
    let kill = {
      let mut c = s.core.lock();
      assert!(!c.command_skill_paths.is_empty());
      let kill = s.drop_process(&mut c);
      assert!(c.command_skill_paths.is_empty());
      kill
    };
    if let Some(f) = kill {
      f.await;
    }

    // User bubbles keep the user's raw text unchanged
    let user_texts: Vec<String> = s
      .to_record()
      .turns
      .into_iter()
      .filter_map(|t| match t {
        acpira_shared::transcript::Turn::User(u) => Some(u.text),
        _ => None,
      })
      .collect();
    assert_eq!(
      user_texts,
      [
        "Fix this bug /poteto-mode",
        "/swarm Refactor X /poteto-mode",
        "/poteto-mode Fix this bug",
        "Combine /poteto-mode and /pkg:ext",
      ]
    );
  }

  #[tokio::test]
  async fn hooks_skips_synthetic_side_result_and_droid_steer_expands_without_deadlock() {
    use crate::acp::session::hooks::SkillSource;
    use crate::acp::session::prompt::Origin;
    use crate::acp::session::test_support::{attach_duplex, make_session};
    use acpira_shared::transcript::SessionStatus;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(work.path().join(".git")).unwrap();
    write_skill(
      &work.path().join(native_tail(".agents/skills")),
      "poteto-mode",
      "---\nname: poteto-mode\ndisable-model-invocation: true\n---\nPotato protocol.\n",
    );

    let (_data, s) = make_session(json!({
      "id": "s-droid", "agent": "droid", "cwd": work.path().to_string_lossy(),
      "acpSessionId": "acp-d",
      "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
      "turns": [], "commands": [], "controls": { "modes": [], "options": [] }
    }));

    // Synthetic side-chat text must never trigger manual-only skills
    let synthetic = s
      .hooks_before_turn(Origin::User, SkillSource::Synthetic, "<side_chat_result>\nTry /poteto-mode\n</side_chat_result>", &[])
      .await
      .unwrap();
    assert!(synthetic.tail.is_empty() && synthetic.plugins.text.is_none());

    // Droid batched steer with `/poteto-mode` expands cleanly without deadlocking `core` lock,
    // while a `side:` steer on the same batch does not expand `/poteto-mode`.
    let (_proc, peer) = attach_duplex(&s, json!({
      "protocolVersion": 1,
      "agentCapabilities": { "_meta": { "factory": { "promptWhileRunning": true } } }
    }));
    s.core.lock().status = SessionStatus::Ready;

    let (first_seen_tx, first_seen_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
      let (r, mut w) = tokio::io::split(peer);
      let mut lines = BufReader::new(r).lines();
      let req1: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
      let _ = first_seen_tx.send(());
      let req2: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
      let req3: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
      for id in [req2["id"].clone(), req3["id"].clone(), req1["id"].clone()] {
        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } });
        w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
      }
      (req2["params"]["prompt"].clone(), req3["params"]["prompt"].clone())
    });

    let turn = tokio::spawn({
      let s = s.clone();
      async move { s.prompt("Start working".into(), vec![], false, None, None).await }
    });
    first_seen_rx.await.unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(3), s.steer_prompt("Fix /poteto-mode".into(), vec![]))
      .await
      .expect("Droid batched steer deadlocked")
      .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), s.accept_side_result("other", 0, 1, "Try /poteto-mode".into()))
      .await
      .expect("Droid side steer deadlocked")
      .unwrap();

    turn.await.unwrap();
    let (user_steer, side_steer) = server.await.unwrap();
    let user_blocks = user_steer.as_array().unwrap();
    assert_eq!(user_blocks.len(), 2, "{user_blocks:?}");
    assert!(user_blocks[1]["text"].as_str().unwrap().contains("Potato protocol."));
    let side_blocks = side_steer.as_array().unwrap();
    assert_eq!(side_blocks.len(), 1, "{side_blocks:?}");
    assert!(!side_blocks[0]["text"].as_str().unwrap().contains("Potato protocol."));
  }
}
