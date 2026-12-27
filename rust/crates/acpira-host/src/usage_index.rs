//! The usage page's index: one entry per agent turn ever seen, per session, kept in `<root>/usage-index.json`. The first
//! read after an update scans every saved record once (the backfill); later reads re-read only the records whose stamp
//! moved, the way history search revalidates its cache (`session_search.rs`). A turn stays in the index when its record
//! drops it (an edit or a retry replaced it, the session was deleted): its tokens were spent all the same.
//!
//! What counts: the turns a session ran itself. A fork's copied prefix is its source's (`forkedFrom.turnIndex`), so it
//! is left out. Subagent transcripts add their tokens, tool calls and edits under the parent session. Kimi Code and pi
//! report no per-turn tokens over ACP but log them locally, so their sessions take tokens from those logs instead
//! (Kimi's `wire.jsonl` `usage.record` lines of scope `turn`, pi's assistant `usage`).

mod model_names;

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use acpira_shared::model_shapes::is_model_control;
use acpira_shared::models::{FUSION, parse_model_name};
use acpira_shared::time::ms_of_iso;
use acpira_shared::transcript::{SessionControls, TurnUsage};
use acpira_shared::usage::{UsageModel, UsageRow, UsageSession, UsageView};

use crate::acp::vendors::{claude_workflow_log, kimi_failure, pi_usage};
use model_names::{ClaudeLog, claude_alias, gemini_name, without_source_tag};
use crate::store::data_dir::home_dir;
use crate::store::session_search::{IndexActivity, Indexed, IndexedVariant};
use crate::store::transcript_store::TranscriptStore;

pub const INDEX_FILE: &str = "usage-index.json";
/// Bumped when a digest would come out different for the same record: every session is read again
const VERSION: u32 = 1;
/// A turn clock running longer than this was never stopped (the engine went away mid-turn): not working time
const TURN_MAX_MS: i64 = 12 * 3600 * 1000;
const HOUR_MS: i64 = 3600 * 1000;

#[derive(Default, Serialize, Deserialize)]
struct IndexFile {
  version: u32,
  sessions: HashMap<String, SessionEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SessionEntry {
  /// The record's stamp when last read: modification time in ns, and the file's size or the database body's revision
  stamp: (Option<i64>, u64),
  agent: String,
  cwd: String,
  /// Revisit v1's bare Claude names once, without discarding facts no transcript holds any more.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  claude_aliases_checked: bool,
  /// Every turn seen, by a key stable across reads (`turn_key`)
  turns: BTreeMap<String, TurnFact>,
}

impl SessionEntry {
  fn needs_alias_check(&self) -> bool {
    !self.claude_aliases_checked && self.agent == "claude" && self.turns.values().any(|t| t.name.as_deref().is_some_and(claude_alias))
  }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnFact {
  at: i64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  model: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  name: Option<String>,
  #[serde(default)]
  tokens: u64,
  #[serde(default)]
  input: u64,
  #[serde(default)]
  output: u64,
  #[serde(default)]
  cached_read: u64,
  /// An agent turn (vendor log lines and subagent turns carry tokens only)
  #[serde(default)]
  turn: bool,
  #[serde(default)]
  prompt: bool,
  #[serde(default)]
  work_ms: u64,
  #[serde(default)]
  tools: u64,
  #[serde(default)]
  added: u64,
  #[serde(default)]
  removed: u64,
}

/// A record reduced to what the index reads; unknown roles and block types deserialize as `Other`
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiteRecord {
  #[serde(default)]
  agent: String,
  #[serde(default)]
  cwd: String,
  #[serde(default)]
  acp_session_id: Option<String>,
  #[serde(default)]
  created_at: String,
  #[serde(default)]
  updated_at: String,
  #[serde(default)]
  turns: Vec<Indexed<LiteTurn>>,
  #[serde(default)]
  controls: SessionControls,
  #[serde(default)]
  forked_from: Option<LiteFork>,
  #[serde(default)]
  subagents: Option<Vec<LiteSubagent>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiteFork {
  #[serde(default, deserialize_with = "acpira_shared::num::lenient_i64")]
  turn_index: i64,
}

#[derive(Deserialize)]
struct LiteSubagent {
  #[serde(default)]
  id: String,
  #[serde(default)]
  model: Option<String>,
  #[serde(default)]
  turns: Vec<Indexed<LiteTurn>>,
}

#[derive(Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
enum LiteTurn {
  User(LiteUserTurn),
  Agent(Box<LiteAgentTurn>),
  #[serde(other)]
  Other,
}

impl IndexedVariant for LiteTurn {
  const TAG: &'static str = "role";

  fn from_tag<'de, D: Deserializer<'de>>(tag: &str, fields: D) -> Result<Self, D::Error> {
    match tag {
      "user" => LiteUserTurn::deserialize(fields).map(Self::User),
      "agent" => Box::<LiteAgentTurn>::deserialize(fields).map(Self::Agent),
      _ => IgnoredAny::deserialize(fields).map(|_| Self::Other),
    }
  }
}

#[derive(Deserialize)]
struct LiteUserTurn {
  #[serde(default)]
  auto: Option<bool>,
  #[serde(default)]
  settings: Option<LiteSettings>,
}

#[derive(Deserialize)]
struct LiteSettings {
  #[serde(default)]
  config: HashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiteAgentTurn {
  #[serde(default)]
  blocks: Vec<Indexed<LiteBlock>>,
  #[serde(default)]
  usage: Option<TurnUsage>,
  #[serde(default)]
  started_at: Option<i64>,
  #[serde(default)]
  responded_at: Option<i64>,
  #[serde(default)]
  ended_at: Option<i64>,
  #[serde(default)]
  idle_ms: Option<i64>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum LiteBlock {
  ToolCall(LiteTool),
  #[serde(other)]
  Other,
}

impl IndexedVariant for LiteBlock {
  const TAG: &'static str = "type";

  fn from_tag<'de, D: Deserializer<'de>>(tag: &str, fields: D) -> Result<Self, D::Error> {
    match tag {
      "tool_call" => LiteTool::deserialize(fields).map(Self::ToolCall),
      _ => IgnoredAny::deserialize(fields).map(|_| Self::Other),
    }
  }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiteTool {
  #[serde(default)]
  diff_stat: Option<DiffStat>,
}

#[derive(Deserialize)]
struct DiffStat {
  #[serde(default)]
  add: u64,
  #[serde(default)]
  del: u64,
}

/// Where the vendor logs live: Kimi Code's home and pi's agent directory (a test points them at a temp folder)
#[derive(Clone)]
pub struct VendorDirs {
  pub claude: PathBuf,
  pub kimi: PathBuf,
  pub pi_home: PathBuf,
  pub pi_agent: PathBuf,
}

impl VendorDirs {
  pub fn from_env() -> Self {
    Self {
      claude: claude_workflow_log::config_dir_of(std::env::var(claude_workflow_log::CONFIG_DIR_ENV).ok()),
      kimi: kimi_failure::home_of(std::env::var(kimi_failure::HOME_ENV).ok()), pi_home: home_dir(), pi_agent: pi_usage::agent_dir(),
    }
  }
}

/// A session's turns as read now, before they join what the index already holds
struct Digest {
  agent: String,
  cwd: String,
  turns: Vec<(String, TurnFact)>,
}

/// The model a turn ran: the id the agent reported, else the one the user turn was sent with, else the session's current
/// pick; named like the picker names it (the family, without effort or speed), the id's last segment when no option does
fn model_of(controls: &SessionControls, reported: Option<&str>, sent: Option<&str>) -> (Option<String>, Option<String>) {
  let control = controls.options.iter().find(|c| is_model_control(c));
  let id = reported.filter(|id| !id.is_empty()).or(sent).or_else(|| control?.value.as_deref()).filter(|id| !id.is_empty()).map(str::to_owned);
  let Some(id) = id else { return (None, None) };
  let option = control.and_then(|c| acpira_shared::model_shapes::offered_model(c, &id).and_then(|o| c.options.iter().find(|x| x.id == o)));
  let name = match option {
    Some(o) => {
      let parsed = parse_model_name(&o.name);
      if parsed.family == FUSION || parsed.family.is_empty() { o.name.clone() } else { parsed.family }
    }
    None => id.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&id).to_owned(),
  };
  (Some(id), Some(name))
}

fn num(n: Option<acpira_shared::num::Num>) -> u64 {
  n.map_or(0.0, |n| n.get()).max(0.0) as u64
}

/// The turn's tokens the way its own card counts them: the whole prompt plus the output (`total` when it says more)
fn tokens_of(u: &TurnUsage) -> (u64, u64, u64, u64) {
  let mut u = u.clone();
  u.fold_cache_into_input();
  let (input, output) = (num(u.input), num(u.output));
  ((input + output).max(num(u.total)), input, output, num(u.cached_read))
}

fn tool_facts(blocks: &[Indexed<LiteBlock>]) -> (u64, u64, u64) {
  let (mut tools, mut added, mut removed) = (0, 0, 0);
  for Indexed(block) in blocks {
    if let LiteBlock::ToolCall(tool) = block {
      tools += 1;
      if let Some(d) = &tool.diff_stat {
        added += d.add;
        removed += d.del;
      }
    }
  }
  (tools, added, removed)
}

/// Read one record. `vendor` fills Kimi's and pi's tokens from their own logs
fn digest(raw: &[u8], vendor: Option<&VendorDirs>) -> Option<Digest> {
  let r: LiteRecord = serde_json::from_slice(raw).ok()?;
  // A turn without a clock (records before `startedAt`) lands on the session's own time
  let fallback = ms_of_iso(&r.created_at).or_else(|| ms_of_iso(&r.updated_at)).unwrap_or(0);
  let copied = r.forked_from.as_ref().map_or(-1, |f| f.turn_index);
  let vendor_tokens = vendor.and_then(|dirs| vendor_facts(&r, dirs));
  let mut turns = vec![];
  let control_id = r.controls.options.iter().find(|c| is_model_control(c)).map_or("model", |c| c.id.as_str());
  let native = OnceCell::new();
  let mut sent = None;
  let mut prompt = false;
  for (i, Indexed(turn)) in r.turns.iter().enumerate() {
    match turn {
      LiteTurn::User(user) => {
        sent = user.settings.as_ref().and_then(|s| s.config.get(control_id)).map(String::as_str).filter(|id| !id.is_empty());
        prompt = user.auto != Some(true);
      }
      LiteTurn::Agent(a) => {
        let was_prompt = std::mem::take(&mut prompt);
        if (i as i64) <= copied {
          continue;
        }
        let at = a.started_at.or(a.ended_at).unwrap_or(fallback);
        let mut reported = a.usage.as_ref().and_then(|u| u.model.as_deref()).filter(|id| !id.is_empty());
        if r.agent == "claude" && let Some(alias) = reported.or(sent).filter(|id| claude_alias(id)) {
          let logged = a.started_at.zip(a.ended_at).and_then(|(start, end)| {
            native.get_or_init(|| ClaudeLog::load(&vendor?.claude, &r.cwd, r.acp_session_id.as_deref()?)).as_ref()?.during(start, end)
          });
          reported = logged.or_else(|| sent.filter(|pick| model_names::concrete_pick(alias, pick))).or(reported);
        }
        let (model, name) = model_of(&r.controls, reported, sent);
        let (mut tokens, mut input, mut output, mut cached_read) = a.usage.as_ref().map(tokens_of).unwrap_or_default();
        // The vendor log is the tokens' source for these agents: a turn's own tally would count them twice
        if vendor_tokens.is_some() {
          (tokens, input, output, cached_read) = (0, 0, 0, 0);
        }
        let work_ms = match (a.responded_at.or(a.started_at), a.ended_at) {
          (Some(from), Some(to)) => {
            let ms = to - from - a.idle_ms.unwrap_or(0).max(0);
            if (0..=TURN_MAX_MS).contains(&ms) { ms as u64 } else { 0 }
          }
          _ => 0,
        };
        let (tools, added, removed) = tool_facts(&a.blocks);
        let key = a.started_at.map_or_else(|| format!("i{i}"), |t| format!("t{t}"));
        turns.push((key, TurnFact { at, model, name, tokens, input, output, cached_read, turn: true, prompt: was_prompt, work_ms, tools, added, removed }));
      }
      LiteTurn::Other => {}
    }
  }
  for sub in r.subagents.iter().flatten() {
    for (i, Indexed(turn)) in sub.turns.iter().enumerate() {
      let LiteTurn::Agent(a) = turn else { continue };
      let reported = a.usage.as_ref().and_then(|u| u.model.as_deref()).or(sub.model.as_deref());
      let (model, name) = match reported {
        Some(m) => model_of(&r.controls, Some(m), None),
        None => (None, None),
      };
      let (tokens, input, output, cached_read) = a.usage.as_ref().map(tokens_of).unwrap_or_default();
      let (tools, added, removed) = tool_facts(&a.blocks);
      if tokens == 0 && tools == 0 {
        continue;
      }
      let at = a.started_at.or(a.ended_at).unwrap_or(fallback);
      let key = format!("s{}:{}", sub.id, a.started_at.map_or_else(|| format!("i{i}"), |t| t.to_string()));
      turns.push((key, TurnFact { at, model, name, tokens, input, output, cached_read, tools, added, removed, ..Default::default() }));
    }
  }
  turns.extend(vendor_tokens.unwrap_or_default());
  Some(Digest { agent: r.agent, cwd: r.cwd, turns })
}

/// Kimi's and pi's tokens from their own session logs; None for other agents, or when the log is not there
fn vendor_facts(r: &LiteRecord, dirs: &VendorDirs) -> Option<Vec<(String, TurnFact)>> {
  let id = r.acp_session_id.as_deref().filter(|s| !s.is_empty())?;
  let (path, kind) = match r.agent.as_str() {
    "kimi" => (kimi_failure::wire_file(&dirs.kimi, id)?, Vendor::Kimi),
    "pi" => (pi_usage::session_file(&dirs.pi_home, &dirs.pi_agent, &r.cwd, id)?, Vendor::Pi),
    _ => return None,
  };
  let text = std::fs::read_to_string(path).ok()?;
  Some(vendor_lines(&text, kind, &r.controls))
}

#[derive(Clone, Copy)]
enum Vendor {
  Kimi,
  Pi,
}

fn vendor_lines(text: &str, kind: Vendor, controls: &SessionControls) -> Vec<(String, TurnFact)> {
  let u = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64;
  let mut out = vec![];
  for (n, line) in text.lines().enumerate() {
    // Cheap filter before parsing: most lines are messages and tool output
    if !line.contains("\"usage") {
      continue;
    }
    let Ok(e) = serde_json::from_str::<Value>(line) else { continue };
    let fact = match kind {
      // Kimi logs a `turn` record per model call and `session` running totals; a subagent's calls (their own agentId)
      // are the user's spend too and count alike
      Vendor::Kimi => {
        if e.get("type").and_then(Value::as_str) != Some("usage.record") || e.get("usageScope").and_then(Value::as_str) != Some("turn") {
          continue;
        }
        let Some(usage) = e.get("usage") else { continue };
        let at = e.get("time").and_then(Value::as_i64).unwrap_or(0);
        let cached_read = u(usage, "inputCacheRead");
        let input = u(usage, "inputOther") + cached_read + u(usage, "inputCacheCreation");
        let output = u(usage, "output");
        let (model, name) = model_of(controls, e.get("model").and_then(Value::as_str), None);
        TurnFact { at, model, name, tokens: input + output, input, output, cached_read, ..Default::default() }
      }
      Vendor::Pi => {
        let Some(m) = e.get("message").filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant")) else { continue };
        let Some(usage) = m.get("usage") else { continue };
        let at = m.get("timestamp").and_then(Value::as_i64).or_else(|| e.get("timestamp").and_then(Value::as_str).and_then(ms_of_iso)).unwrap_or(0);
        let cached_read = u(usage, "cacheRead");
        let input = u(usage, "input") + cached_read + u(usage, "cacheWrite");
        let output = u(usage, "output");
        let tokens = (input + output).max(u(usage, "totalTokens"));
        let reported = match (m.get("provider").and_then(Value::as_str), m.get("model").and_then(Value::as_str)) {
          (Some(p), Some(model)) => Some(format!("{p}/{model}")),
          (None, Some(model)) => Some(model.to_owned()),
          _ => None,
        };
        let (model, name) = model_of(controls, reported.as_deref(), None);
        TurnFact { at, model, name, tokens, input, output, cached_read, ..Default::default() }
      }
    };
    if fact.tokens > 0 {
      out.push((format!("v{}:{n}", fact.at), fact));
    }
  }
  out
}

fn stamp_of((time, size): (Option<SystemTime>, u64)) -> (Option<i64>, u64) {
  (time.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i64), size)
}

/// Fold what the index holds into the page's view: one row per session, model and clock hour
fn view_of(index: &IndexFile) -> UsageView {
  let mut view = UsageView::default();
  let mut models: HashMap<(String, String), u32> = HashMap::new();
  let mut source_labels = HashMap::new();
  let mut rows: BTreeMap<(i64, u32, Option<u32>), UsageRow> = BTreeMap::new();
  let mut ids: Vec<&String> = index.sessions.keys().collect();
  ids.sort();
  for id in ids {
    let entry = &index.sessions[id];
    if entry.turns.is_empty() {
      continue;
    }
    let session = view.sessions.len() as u32;
    view.sessions.push(UsageSession { agent: entry.agent.clone(), cwd: entry.cwd.clone() });
    for fact in entry.turns.values() {
      let model = fact.model.as_ref().map(|m| {
        let raw = fact.name.as_deref().unwrap_or(m);
        let base = without_source_tag(m, raw).unwrap_or(raw);
        let name = gemini_name(m, base).unwrap_or_else(|| base.to_owned());
        if base != raw {
          source_labels.entry(raw).or_insert_with(|| name.clone());
        }
        let next = models.len() as u32;
        *models.entry((m.clone(), name.clone())).or_insert_with(|| {
          view.models.push(UsageModel { id: m.clone(), name });
          next
        })
      });
      let at = fact.at.div_euclid(HOUR_MS) * HOUR_MS;
      let row = rows.entry((at, session, model)).or_insert_with(|| UsageRow { at, session, model, ..Default::default() });
      row.tokens += fact.tokens;
      row.input += fact.input;
      row.output += fact.output;
      row.cached_read += fact.cached_read;
      row.turns += u64::from(fact.turn);
      row.prompts += u64::from(fact.prompt);
      row.work_ms += fact.work_ms;
      row.longest_ms = row.longest_ms.max(fact.work_ms);
      row.tools += fact.tools;
      row.added += fact.added;
      row.removed += fact.removed;
    }
  }
  // Some agents report the display name as the id. Only reuse a label proved by a qualified id above.
  for model in &mut view.models {
    if model.id == model.name && let Some(name) = source_labels.get(model.name.as_str()) {
      model.name.clone_from(name);
    }
  }
  let mut rows: Vec<UsageRow> = rows.into_values().collect();
  rows.sort_by_key(|r| r.at);
  view.rows = rows;
  view
}

struct ResidentIndex {
  file: IndexFile,
  dirty: bool,
}

/// Folded view kept alongside the session stamps that produced it, so unchanged reads avoid reloading `usage-index.json`
/// and recomputing `view_of` even after idle eviction drops the raw turn index.
struct ViewCache {
  stamps: HashMap<String, (Option<i64>, u64)>,
  view: UsageView,
}

struct PendingSave {
  permit: tokio::sync::OwnedSemaphorePermit,
  file: IndexFile,
  path: PathBuf,
  index: Arc<Mutex<Option<ResidentIndex>>>,
  activity: Arc<IndexActivity>,
}

impl PendingSave {
  fn run(self) {
    let Self { permit, file, path, index, activity } = self;
    let failed = save(&path, &file).is_err();
    *index.lock().unwrap_or_else(|e| e.into_inner()) = Some(ResidentIndex { file, dirty: failed });
    let weak = Arc::downgrade(&index);
    activity.after_read(move || weak.upgrade().and_then(|index| take_saved(&index)));
    drop(permit);
  }
}

/// Only a clean index can be recreated from disk after a session or turn disappears.
fn take_saved(index: &Mutex<Option<ResidentIndex>>) -> Option<ResidentIndex> {
  index.lock().unwrap_or_else(|e| e.into_inner()).take_if(|resident| !resident.dirty)
}

/// One per manager. Dirty facts survive a failed write and retry on the next read.
pub struct UsageIndex {
  path: PathBuf,
  vendor: VendorDirs,
  index: Arc<Mutex<Option<ResidentIndex>>>,
  view_cache: Arc<Mutex<Option<ViewCache>>>,
  activity: Arc<IndexActivity>,
}

impl UsageIndex {
  pub fn new(root: &Path, vendor: VendorDirs) -> Self {
    Self { path: root.join(INDEX_FILE), vendor, index: Default::default(), view_cache: Default::default(), activity: Default::default() }
  }

  /// Release persisted facts on drain without waiting for an active read or save.
  pub fn unload_if_saved(&self) {
    let Ok(permit) = self.activity.refresh.try_acquire() else { return };
    let old = take_saved(&self.index);
    let old_view = if old.is_some() || self.index.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
      self.view_cache.lock().unwrap_or_else(|e| e.into_inner()).take()
    } else {
      None
    };
    drop(permit);
    drop(old);
    drop(old_view);
  }

  /// Wait for any in-flight refresh or background disk save to finish.
  pub async fn flush(&self) {
    let _ = self.activity.refresh.acquire().await;
  }

  /// Bring the index in line with the store and fold it for the page. Concurrent reads share the backfill,
  /// unchanged reads return the cached folded view directly, and disk persistence runs in the background.
  pub async fn view(&self, store: Arc<TranscriptStore>) -> UsageView {
    let activity = self.activity.clone();
    let Ok(permit) = activity.refresh.clone().acquire_owned().await else { return UsageView::default() };
    let sources = store.search_sources().await;
    // Fast path: when nothing is dirty or unsaved, return the cached folded view without reading `usage-index.json`.
    let has_dirty = self.index.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|r| r.dirty);
    if !has_dirty {
      let cached = self.view_cache.lock().unwrap_or_else(|e| e.into_inner());
      if let Some(vc) = cached.as_ref()
        && sources.iter().all(|src| vc.stamps.get(&src.id) == Some(&stamp_of(src.stamp)))
      {
        return vc.view.clone();
      }
    }
    let (index, view_cache, path, vendor) = (self.index.clone(), self.view_cache.clone(), self.path.clone(), self.vendor.clone());
    let result = tokio::task::spawn_blocking(move || {
      let cached = index.lock().unwrap_or_else(|e| e.into_inner()).take();
      let (mut current, mut unsaved) = match cached {
        Some(resident) => (resident.file, resident.dirty),
        None => match load(&path) {
          Ok(file) => (file, false),
          // A transient read failure must not replace historical facts with a fresh backfill.
          Err(_) => return (UsageView::default(), None),
        },
      };
      let dirty: Vec<_> =
        sources.iter().filter(|src| current.sessions.get(&src.id).is_none_or(|e| e.stamp != stamp_of(src.stamp) || e.needs_alias_check())).collect();
      let updates = store.scan_sources(&dirty, false, |_, raw| digest(raw, Some(&vendor)));
      unsaved |= !updates.is_empty();
      for (source, d) in updates {
        let stamp = stamp_of(source.stamp);
        let entry = current.sessions.entry(source.id.clone()).or_insert_with(|| SessionEntry {
          stamp,
          agent: String::new(),
          cwd: String::new(),
          turns: BTreeMap::new(),
          claude_aliases_checked: false,
        });
        entry.stamp = stamp;
        entry.claude_aliases_checked = d.agent == "claude";
        entry.agent = d.agent;
        entry.cwd = d.cwd;
        // A live turn grows; the index keeps the facts from turns the record dropped.
        for (key, mut fact) in d.turns {
          // The CLI may prune its log later. Keep a clocked turn's stronger identity if only its selector remains.
          if entry.agent == "claude" && key.starts_with('t') && let Some(alias) = fact.name.as_deref().filter(|id| claude_alias(id))
            && let Some(old) = entry.turns.get(&key) && old.model.as_deref().is_some_and(|id| model_names::concrete_pick(alias, id))
          {
            fact.model.clone_from(&old.model);
            fact.name.clone_from(&old.name);
          }
          entry.turns.insert(key, fact);
        }
      }
      let view = view_of(&current);
      let stamps: HashMap<String, (Option<i64>, u64)> = current.sessions.iter().filter(|(_, e)| !e.needs_alias_check()).map(|(id, e)| (id.clone(), e.stamp)).collect();
      *view_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(ViewCache { stamps, view: view.clone() });
      if unsaved {
        (view, Some(PendingSave { permit, file: current, path, index, activity }))
      } else {
        *index.lock().unwrap_or_else(|e| e.into_inner()) = Some(ResidentIndex { file: current, dirty: false });
        let weak = Arc::downgrade(&index);
        activity.after_read(move || weak.upgrade().and_then(|index| take_saved(&index)));
        drop(permit);
        (view, None)
      }
    })
    .await
    .unwrap_or_else(|_| (UsageView::default(), None));
    let (view, pending) = result;
    if let Some(pending) = pending {
      tokio::task::spawn_blocking(move || pending.run());
    }
    view
  }
}

/// A missing, invalid or obsolete index starts a backfill. Other I/O errors leave the file alone.
fn load(path: &Path) -> io::Result<IndexFile> {
  let raw = match std::fs::read(path) {
    Ok(raw) => raw,
    Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
    Err(e) => return Err(e),
  };
  Ok(serde_json::from_slice::<IndexFile>(&raw).ok().filter(|f| f.version == VERSION)
    .unwrap_or(IndexFile { version: VERSION, sessions: HashMap::new() }))
}

/// tmp + rename, like every file under the shared data root
fn save(path: &Path, index: &IndexFile) -> io::Result<()> {
  let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
  let mut writer = BufWriter::new(std::fs::File::create(&tmp)?);
  let written = serde_json::to_writer(&mut writer, index).map_err(io::Error::from).and_then(|()| writer.flush());
  drop(writer);
  written.and_then(|()| std::fs::rename(&tmp, path)).inspect_err(|_| { let _ = std::fs::remove_file(&tmp); })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn read(raw: &str) -> Digest {
    digest(raw.as_bytes(), None).unwrap()
  }

  const CONTROLS: &str = r#"{"options":[{"id":"model","name":"Model","category":"model","value":"opus",
    "options":[{"id":"opus","name":"Opus 5.5 (High)"},{"id":"sonnet","name":"Sonnet 5.5"}]}]}"#;

  #[test]
  fn turns_carry_tokens_work_tools_and_the_model_they_were_sent_with() {
    let d = read(&format!(
      r#"{{"agent":"claude","cwd":"/p","createdAt":"2026-11-01T00:00:00.000Z","controls":{CONTROLS},"turns":[
        {{"role":"user","text":"hi","settings":{{"config":{{"model":"sonnet"}}}}}},
        {{"role":"agent","startedAt":1000,"respondedAt":3000,"endedAt":63000,"idleMs":10000,
          "usage":{{"input":100,"cachedRead":900,"output":50}},
          "blocks":[{{"type":"tool_call","id":"1","kind":"edit","verb":"Edit","status":"completed","diffStat":{{"add":5,"del":2}}}},
                    {{"type":"text","markdown":"done"}}]}},
        {{"role":"user","text":"/compact","auto":true}},
        {{"role":"agent","blocks":[]}}]}}"#
    ));
    assert_eq!(d.turns.len(), 2);
    let (key, t) = &d.turns[0];
    assert_eq!(key, "t1000");
    // claude-agent-acp reports the uncached remainder: the cache folds into the prompt
    assert_eq!((t.tokens, t.input, t.output, t.cached_read), (1050, 1000, 50, 900));
    assert_eq!((t.model.as_deref(), t.name.as_deref()), (Some("sonnet"), Some("Sonnet 5.5")));
    assert!(t.prompt && t.turn);
    assert_eq!(t.work_ms, 50_000);
    assert_eq!((t.tools, t.added, t.removed), (1, 5, 2));
    // No clock: the session's own time and an index key; the session's current pick names its model, family only
    let (key, t) = &d.turns[1];
    assert_eq!(key, "i3");
    assert_eq!(t.at, ms_of_iso("2026-11-01T00:00:00.000Z").unwrap());
    assert_eq!(t.name.as_deref(), Some("Opus 5.5"));
    assert!(!t.prompt);
  }

  #[test]
  fn claude_family_reports_follow_the_turns_version_not_a_later_pick() {
    let d = read(r#"{"agent":"claude","controls":{"options":[{"id":"model","name":"Model","category":"model","value":"claude-opus-5-5",
      "options":[{"id":"opus","name":"Claude Opus 5.5"}]}]},"turns":[
      {"role":"user","settings":{"config":{"model":"claude-opus-4-6"}}},{"role":"agent","usage":{"model":"opus"}},
      {"role":"user","settings":{"config":{"model":"opus"}}},{"role":"agent","usage":{"output":20}},
      {"role":"user","settings":{"config":{"model":"claude-opus-5-5"}}},{"role":"agent","usage":{"model":"claude-sonnet-4-6"}}]}"#);
    assert_eq!(d.turns[0].1.model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(d.turns[1].1.name.as_deref(), Some("Claude Opus 5.5"));
    assert_eq!(d.turns[2].1.model.as_deref(), Some("claude-sonnet-4-6"));
  }

  #[test]
  fn provider_tags_share_the_usage_label_but_keep_source_ids() {
    let mut turns = BTreeMap::new();
    for (id, name, tokens) in [
      ("cloud/demo-2-pro", "Demo 2 Pro", 10),
      ("lab-local/demo-2-pro", "Demo 2 Pro (LAB)", 7),
      ("Demo 2 Pro (LAB)", "Demo 2 Pro (LAB)", 3),
      ("other/demo-2-pro", "Demo 2 Pro (LAB)", 5),
      ("lab/demo-2-pro-latest", "Demo 2 Pro (LAB)", 4),
      ("lab/demo-2-pro", "Demo 2 Pro (Fast)", 6),
    ] {
      turns.insert(id.into(), TurnFact { model: Some(id.into()), name: Some(name.into()), tokens, ..Default::default() });
    }
    let entry = SessionEntry { stamp: (None, 0), claude_aliases_checked: false, agent: "acpira".into(), cwd: "/p".into(), turns };
    let v = view_of(&IndexFile { version: VERSION, sessions: HashMap::from([("s".into(), entry)]) });
    let spend = |name: &str| v.rows.iter().filter(|r| v.models[r.model.unwrap() as usize].name == name).map(|r| r.tokens).sum::<u64>();
    assert_eq!(spend("Demo 2 Pro"), 20);
    assert_eq!(spend("Demo 2 Pro (LAB)"), 9);
    assert_eq!(spend("Demo 2 Pro (Fast)"), 6);
    assert!(v.models.iter().any(|m| m.id == "lab-local/demo-2-pro" && m.name == "Demo 2 Pro"));
    assert_eq!(v.rows.iter().map(|r| r.tokens).sum::<u64>(), 35);
  }

  #[test]
  fn gemini_rename_merges_root_and_child_spend_without_merging_generations() {
    let d = read(r#"{"agent":"antigravity","controls":{"options":[{"id":"model","name":"Model","value":"gemini-4-neon",
      "options":[{"id":"gemini-4-neon","name":"Gemini Neon"}]}]},"turns":[
      {"role":"agent","usage":{"model":"gemini-4-neon","output":10}},
      {"role":"agent","usage":{"model":"gemini-5-neon","output":7}}],
      "subagents":[{"id":"child","model":"Gemini 4 Neon","turns":[{"role":"agent","usage":{"output":4}}]}]}"#);
    let mut turns: BTreeMap<String, TurnFact> = d.turns.into_iter().collect();
    turns.insert("old".into(), TurnFact { at: 1, model: Some("gemini-4-neon".into()), name: Some("Gemini 4 Neon".into()), tokens: 5, ..Default::default() });
    turns.insert("gen5_short".into(), TurnFact { at: 2, model: Some("gemini-5-neon".into()), name: Some("Gemini Neon".into()), tokens: 3, ..Default::default() });
    let entry = SessionEntry { stamp: (None, 0), claude_aliases_checked: false, agent: d.agent, cwd: d.cwd, turns };
    let v = view_of(&IndexFile { version: VERSION, sessions: HashMap::from([("s".into(), entry)]) });
    let neon = v.rows.iter().filter(|r| v.models[r.model.unwrap() as usize].name == "Gemini Neon");
    assert_eq!(neon.map(|r| r.tokens).sum::<u64>(), 19);
    let gen5_short = v.rows.iter().filter(|r| v.models[r.model.unwrap() as usize].name == "Gemini 5 Neon");
    assert_eq!(gen5_short.map(|r| r.tokens).sum::<u64>(), 3);
    let gen5_bare = v.rows.iter().filter(|r| v.models[r.model.unwrap() as usize].name == "gemini-5-neon");
    assert_eq!(gen5_bare.map(|r| r.tokens).sum::<u64>(), 7);
    assert_eq!(v.rows.iter().map(|r| r.tokens).sum::<u64>(), 29);
  }

  #[test]
  fn a_fork_leaves_its_copied_prefix_to_the_source() {
    let d = read(
      r#"{"agent":"claude","cwd":"/p","forkedFrom":{"sessionId":"s","turnIndex":1},"turns":[
        {"role":"user","text":"a"},{"role":"agent","startedAt":1,"blocks":[]},
        {"role":"user","text":"b"},{"role":"agent","startedAt":2,"blocks":[]}]}"#,
    );
    assert_eq!(d.turns.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), vec!["t2"]);
  }

  #[test]
  fn subagent_tokens_count_under_the_parent_without_a_turn() {
    let d = read(
      r#"{"agent":"claude","cwd":"/p","turns":[],"subagents":[{"id":"c1","model":"haiku","turns":[
        {"role":"agent","startedAt":5,"usage":{"input":10,"output":5},"blocks":[]}]}]}"#,
    );
    let (key, t) = &d.turns[0];
    assert_eq!(key, "sc1:5");
    assert_eq!((t.tokens, t.turn, t.name.as_deref()), (15, false, Some("haiku")));
  }

  #[test]
  fn reordered_tags_preserve_legacy_usage_facts() {
    let d = read(
      r#"{"agent":"claude","turns":[
        {"text":"prompt","role":"user"},
        {"startedAt":6,"blocks":[{"rawInput":{"diffStat":{"add":300}},"diffStat":{"add":8,"del":2},"type":"tool_call"},
          {"diffStat":{"add":300},"type":"future_block"}],"role":"agent","usage":{"input":7,"output":3}}]}"#,
    );
    assert_eq!(d.turns, vec![("t6".into(), TurnFact {
      at: 6, tokens: 10, input: 7, output: 3, turn: true, prompt: true, tools: 1, added: 8, removed: 2, ..Default::default()
    })]);
  }

  #[tokio::test]
  async fn legacy_alias_backfill_uses_only_the_turns_root_model_and_keeps_spend() {
    let root = tempfile::tempdir().unwrap();
    let sessions = root.path().join("sessions");
    std::fs::create_dir(&sessions).unwrap();
    let path = sessions.join("s.json");
    let raw = r#"{"agent":"claude","cwd":"/w","acpSessionId":"native","turns":[
      {"role":"user","settings":{"config":{"model":"opus"}}},
      {"role":"agent","startedAt":1000,"endedAt":2000,"usage":{"output":9}}]}"#;
    std::fs::write(&path, raw).unwrap();
    let store = TranscriptStore::new(sessions, Arc::new(|_| {}), None);
    let dirs = VendorDirs { claude: root.path().into(), kimi: root.path().into(), pi_home: root.path().into(), pi_agent: root.path().into() };
    let first = UsageIndex::new(root.path(), dirs.clone());
    assert_eq!(first.view(store.clone()).await.models[0].name, "opus");
    first.flush().await;
    let mut old = load(&first.path).unwrap();
    let entry = old.sessions.get_mut("s").unwrap();
    entry.claude_aliases_checked = false; // old file, unchanged transcript stamp
    entry.turns.insert("removed".into(), TurnFact { tokens: 3, ..Default::default() });
    save(&first.path, &old).unwrap();
    let project = root.path().join("projects/-w");
    std::fs::create_dir_all(&project).unwrap();
    let log = project.join("native.jsonl");
    let line = |at, model, side| serde_json::json!({"type":"assistant", "timestamp":format!("1970-01-01T00:00:0{at}.000Z"),
      "isSidechain":side, "message":{"model":model}}).to_string();
    std::fs::write(&log, [line(1, "ollama/qwen3.5", false), line(1, "other", true), line(2, "<synthetic>", false),
      line(3, "claude-opus-5-5", false)].join("\n")).unwrap();
    let index = UsageIndex::new(root.path(), dirs);
    let v = index.view(store.clone()).await;
    assert_eq!(v.models[0].id, "ollama/qwen3.5");
    assert_eq!(v.rows.iter().map(|r| r.tokens).sum::<u64>(), 12);
    index.flush().await;
    std::fs::remove_file(log).unwrap();
    std::fs::write(path, format!("{raw} ")).unwrap();
    assert_eq!(index.view(store).await, v);
    index.flush().await;
  }

  #[tokio::test]
  async fn cold_backfill_preserves_rows_and_the_facts_of_removed_turns() {
    use crate::store::{pack, record::SessionRecord};
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    std::fs::create_dir(&dir).unwrap();
    let record = |id: &str| -> SessionRecord {
      serde_json::from_value(json!({
        "id": id, "agent": "claude", "cwd": "/example", "updatedAt": "2026-01-01T00:00:00.000Z",
        "turns": [
          {"role":"user","text":"long prompt ".repeat(6_000)},
          {"role":"agent","startedAt":HOUR_MS + 5,"respondedAt":HOUR_MS + 25,"endedAt":HOUR_MS + 525,"idleMs":100,
            "usage":{"input":100,"cachedRead":900,"output":50,"model":"provider/model"},
            "blocks":[
              {"type":"thought","text":"not tokens".repeat(10_000)},
              {"type":"tool_call","id":"1","kind":"edit","verb":"Edit","status":"completed","diffStat":{"add":5,"del":2},
                "contents":[{"type":"text","text":"tool output".repeat(10_000)},
                  {"type":"diff","lines":[],"source":{"path":"file.txt","oldText":"old".repeat(25_000),"newText":"new".repeat(25_000)}}]}
            ]}
        ],
        "subagents": [{"id":"child","turnIndex":0,"visibility":"session","state":"completed","stateSource":"agent","announcedAt":1,
          "model":"provider/model","turns":[{"role":"agent","startedAt":HOUR_MS + 9,"usage":{"input":10,"output":5}}]}]
      }))
      .unwrap()
    };
    let packed = dir.join("a-packed.json");
    std::fs::write(&packed, serde_json::to_vec(&record("a-packed")).unwrap()).unwrap();
    pack::pack(&dir, "a-packed", SystemTime::now() + pack::PACK_AFTER).unwrap().unwrap();
    for i in 0..9 {
      std::fs::write(dir.join(format!("empty{i}.json")), br#"{"agent":"claude","cwd":"/example","turns":[]}"#).unwrap();
    }
    let store = TranscriptStore::new(dir, Arc::new(|_| {}), None);
    let db_record = record("b-sqlite");
    store.flush(Arc::new(db_record.clone())).await.unwrap();

    let vendor = VendorDirs { claude: root.path().into(), kimi: root.path().into(), pi_home: root.path().into(), pi_agent: root.path().into() };
    let index = UsageIndex::new(root.path(), vendor.clone());
    let row = |session| UsageRow {
      at: HOUR_MS, session, model: Some(0), tokens: 1065, input: 1010, output: 55, cached_read: 900,
      turns: 1, prompts: 1, work_ms: 400, longest_ms: 400, tools: 1, added: 5, removed: 2,
    };
    let expected = UsageView {
      sessions: vec![UsageSession { agent: "claude".into(), cwd: "/example".into() }; 2],
      models: vec![UsageModel { id: "provider/model".into(), name: "model".into() }],
      rows: vec![row(0), row(1)],
    };
    let (first, also) = tokio::join!(index.view(store.clone()), index.view(store.clone()));
    assert_eq!(first, expected);
    assert_eq!(also, expected);

    std::fs::remove_file(packed).unwrap();
    store.flush(Arc::new(SessionRecord { turns: vec![], subagents: None, ..db_record })).await.unwrap();
    assert_eq!(index.view(store.clone()).await, expected);
    index.flush().await;
    index.unload_if_saved();
    assert!(index.index.lock().unwrap().is_none());
    assert_eq!(index.view(store.clone()).await, expected);
    let persisted = load(&root.path().join(INDEX_FILE)).unwrap();
    assert_eq!(persisted.version, VERSION);
    assert_eq!(view_of(&persisted), expected);
    assert_eq!(UsageIndex::new(root.path(), vendor).view(store).await, expected);
  }

  #[tokio::test]
  async fn failed_save_keeps_deleted_session_facts_until_an_unchanged_scan_saves_them() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("old.json");
    std::fs::write(&path, br#"{"agent":"claude","cwd":"/w","turns":[{"role":"agent","startedAt":10,"usage":{"output":9},"blocks":[]}]}"#).unwrap();
    let store = TranscriptStore::new(dir, Arc::new(|_| {}), None);
    let vendor = VendorDirs { claude: root.path().into(), kimi: root.path().into(), pi_home: root.path().into(), pi_agent: root.path().into() };
    let index = UsageIndex::new(root.path(), vendor);
    let tmp = index.path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::create_dir(&tmp).unwrap();
    let first = index.view(store.clone()).await;
    index.flush().await;
    assert_eq!(first.rows[0].output, 9);
    index.unload_if_saved();
    assert!(index.index.lock().unwrap().as_ref().unwrap().dirty);
    assert!(!index.path.exists());
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(tmp).unwrap();
    assert_eq!(index.view(store.clone()).await, first);
    index.flush().await;
    assert_eq!(view_of(&load(&index.path).unwrap()), first);
    let permit = index.activity.refresh.try_acquire().unwrap();
    index.unload_if_saved();
    assert!(index.index.lock().unwrap().is_some());
    drop(permit);
    index.unload_if_saved();
    assert!(index.index.lock().unwrap().is_none());
    assert_eq!(index.view(store).await, first);
  }

  #[tokio::test]
  async fn unchanged_read_serves_cached_view_without_reloading_index_file() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sessions");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("s.json"), br#"{"agent":"claude","cwd":"/w","turns":[{"role":"agent","startedAt":10,"usage":{"output":12},"blocks":[]}]}"#).unwrap();
    let store = TranscriptStore::new(dir, Arc::new(|_| {}), None);
    let vendor = VendorDirs { claude: root.path().into(), kimi: root.path().into(), pi_home: root.path().into(), pi_agent: root.path().into() };
    let index = UsageIndex::new(root.path(), vendor);
    let first = index.view(store.clone()).await;
    index.flush().await;
    assert_eq!(first.rows[0].output, 12);
    // Drop the heavy raw index (simulating idle eviction) while keeping the lightweight folded view cache
    take_saved(&index.index);
    assert!(index.index.lock().unwrap().is_none());
    // Replace the file with invalid JSON to prove the fast path serves the cached view without reloading disk
    std::fs::write(&index.path, b"{corrupt").unwrap();
    assert_eq!(index.view(store).await, first);
    assert!(index.index.lock().unwrap().is_none(), "fast path should not reload raw index");
  }

  #[test]
  fn kimi_and_pi_logs_give_their_tokens() {
    let controls: SessionControls = serde_json::from_str(
      r#"{"options":[{"id":"model","name":"Model","category":"model","value":"kimi-code/k3",
        "options":[{"id":"kimi-code/k3","name":"K3"},{"id":"asgard/gpt-6-astra","name":"6 Astra"}]}]}"#,
    )
    .unwrap();
    let kimi = [
      r#"{"type":"usage.record","agentId":"main","model":"kimi-code/k3","usage":{"inputOther":100,"output":20,"inputCacheRead":900,"inputCacheCreation":0},"usageScope":"turn","time":7000}"#,
      r#"{"type":"usage.record","agentId":"main","model":"kimi-code/k3","usage":{"inputOther":100,"output":20,"inputCacheRead":900,"inputCacheCreation":0},"usageScope":"session","time":7001}"#,
      r#"{"type":"message","text":"no usage here"}"#,
    ]
    .join("\n");
    let facts = vendor_lines(&kimi, Vendor::Kimi, &controls);
    assert_eq!(facts.len(), 1);
    assert_eq!((facts[0].1.tokens, facts[0].1.cached_read, facts[0].1.name.as_deref()), (1020, 900, Some("K3")));
    let pi = r#"{"type":"message","timestamp":"2026-11-20T07:37:36.886Z","message":{"role":"assistant","provider":"asgard","model":"gpt-6-astra","usage":{"input":4004,"output":10,"cacheRead":0,"cacheWrite":0,"totalTokens":4014},"timestamp":1795160253230}}"#;
    let facts = vendor_lines(pi, Vendor::Pi, &controls);
    assert_eq!((facts[0].1.tokens, facts[0].1.at, facts[0].1.name.as_deref()), (4014, 1795160253230, Some("6 Astra")));
  }

  #[test]
  fn the_view_folds_hours_per_session_and_model() {
    let mut index = IndexFile { version: VERSION, sessions: HashMap::new() };
    let fact = |at: i64, tokens: u64, work_ms: u64| TurnFact { at, model: Some("m".into()), name: Some("M".into()), tokens, turn: true, work_ms, ..Default::default() };
    let turns = BTreeMap::from([("a".to_owned(), fact(HOUR_MS + 5, 10, 100)), ("b".to_owned(), fact(HOUR_MS + 9, 5, 300)), ("c".to_owned(), fact(3 * HOUR_MS, 1, 0))]);
    index.sessions.insert("s".into(), SessionEntry { stamp: (None, 0), claude_aliases_checked: false, agent: "claude".into(), cwd: "/p".into(), turns });
    let view = view_of(&index);
    assert_eq!(view.models, vec![UsageModel { id: "m".into(), name: "M".into() }]);
    assert_eq!(view.rows.len(), 2);
    assert_eq!((view.rows[0].at, view.rows[0].tokens, view.rows[0].turns, view.rows[0].work_ms, view.rows[0].longest_ms), (HOUR_MS, 15, 2, 400, 300));
  }
}
