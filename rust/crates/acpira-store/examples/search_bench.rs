//! Reproducible A/B and ramp benchmark harness for `acpira_store::session_search`.
//!
//! Never touches `~/.acpira`; refuses any corpus directory inside an `.acpira` home.
//! Run in release mode from `rust/`:
//!   cargo run --release -p acpira-store --example search_bench -- --ramp 100,500,1000,3500 --cache-dir /tmp/acpira-search-bench

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use acpira_shared::protocol::{SearchSource, SessionFindOptions, SessionHit};
use acpira_shared::transcript::SessionSummary;
use acpira_store::db::SessionDb;
use acpira_store::record::SessionRecord;
use acpira_store::session_search::SessionSearch;
use acpira_store::transcript_store::TranscriptStore;

struct Rng(u64);

impl Rng {
  fn new(seed: u64) -> Self {
    Self(seed.max(1))
  }

  fn next_u64(&mut self) -> u64 {
    let mut x = self.0;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    self.0 = x;
    x
  }

  fn range(&mut self, max: usize) -> usize {
    if max == 0 { 0 } else { (self.next_u64() as usize) % max }
  }

  fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
    &items[self.range(items.len())]
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BenchReport {
  label: String,
  points: Vec<RampPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RampPoint {
  sessions: usize,
  db_sessions: usize,
  file_sessions: usize,
  db_bytes: u64,
  file_bytes: u64,
  search_sources_ms: f64,
  cold_find_ms: f64,
  #[serde(default)]
  restart_find_ms: f64,
  inc_1_dirty_ms: f64,
  inc_10_dirty_ms: f64,
  queries: Vec<QueryStat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QueryStat {
  name: String,
  iters: usize,
  hits: usize,
  p50_ms: f64,
  p95_ms: f64,
  max_ms: f64,
  digest: String,
}

struct QueryCase {
  name: &'static str,
  text: &'static str,
  options: SessionFindOptions,
  kind: CaseKind,
}

#[derive(Clone, Copy)]
enum CaseKind {
  Find,
  FindSingleSession,
  LegacySearch,
  ToolHits,
}

fn query_cases() -> Vec<QueryCase> {
  vec![
    QueryCase { name: "cjk_common", text: "搜索", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "cjk_single", text: "搜", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "cjk_multi", text: "搜索 缓存", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "cjk_rare", text: "亚像素周期搜索", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "cjk_zero", text: "绝无可能出现的冷门词条", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "en_common", text: "session_search", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "en_multi", text: "sqlite wal compaction", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "en_zero", text: "quantum_hyper_nonexistent_xyz", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase { name: "quoted", text: "\"exact phrase match\"", options: SessionFindOptions::default(), kind: CaseKind::Find },
    QueryCase {
      name: "match_case",
      text: "SessionSearch",
      options: SessionFindOptions { match_case: true, ..Default::default() },
      kind: CaseKind::Find,
    },
    QueryCase {
      name: "whole_word",
      text: "cache",
      options: SessionFindOptions { whole_word: true, ..Default::default() },
      kind: CaseKind::Find,
    },
    QueryCase {
      name: "regex",
      text: r"line \d+",
      options: SessionFindOptions { regex: true, ..Default::default() },
      kind: CaseKind::Find,
    },
    QueryCase {
      name: "regex_rare",
      text: r"anchor_[0-9]{4}_beta",
      options: SessionFindOptions { regex: true, ..Default::default() },
      kind: CaseKind::Find,
    },
    QueryCase {
      name: "source_tool",
      text: "cargo",
      options: SessionFindOptions { source: Some(SearchSource::Tool), ..Default::default() },
      kind: CaseKind::Find,
    },
    QueryCase {
      name: "source_user",
      text: "搜索",
      options: SessionFindOptions { source: Some(SearchSource::User), ..Default::default() },
      kind: CaseKind::Find,
    },
    QueryCase {
      name: "source_only_tool",
      text: "",
      options: SessionFindOptions { source: Some(SearchSource::Tool), ..Default::default() },
      kind: CaseKind::Find,
    },
    QueryCase { name: "single_session", text: "搜索", options: SessionFindOptions::default(), kind: CaseKind::FindSingleSession },
    QueryCase { name: "legacy_common", text: "搜索", options: SessionFindOptions::default(), kind: CaseKind::LegacySearch },
    QueryCase { name: "legacy_zero", text: "quantum_hyper_nonexistent_xyz", options: SessionFindOptions::default(), kind: CaseKind::LegacySearch },
    QueryCase { name: "tool_hits_10pct", text: "搜索", options: SessionFindOptions::default(), kind: CaseKind::ToolHits },
  ]
}

const CJK_SNIPPETS: &[&str] = &[
  "我们把主对话的增量保存放到后台线程，避免阻塞界面渲染和滚动。",
  "排查连接断开后的重连退避逻辑，需要确认心跳超时和队列排空顺序。",
  "整理这轮压测的指标数据，重点看冷启动延迟和内存峰值变化。",
  "修复编辑器侧栏折叠状态在窗口切换后偶尔重置的问题。",
  "检查不同平台下的快捷键冲突，确保输入法组合期间不会误触发。",
  "梳理权限弹窗在并行工具调用时的排队策略和取消语义。",
  "讨论多智能体协作时上下文窗口预算和自动摘要的触发阈值。",
  "对比多种存储压缩级别在读写延迟与磁盘体积之间的权衡。",
];

const EN_SNIPPETS: &[&str] = &[
  "Investigate layout shift when switching between pinned and archived entries.",
  "Ensure streaming patches reuse unchanged turn references across frames.",
  "Check SQLite WAL checkpoint behavior under concurrent reader workloads.",
  "Refactor protocol serialization to keep wire payloads backward compatible.",
  "Verify terminal resize handling on HiDPI displays and remote SSH tunnels.",
  "Benchmark parser throughput with large markdown tables and code fences.",
  "Audit blob cleanup rules so referenced attachments survive trash sweeps.",
  "Track token accounting per routed model without double counting retries.",
];

const TITLES: &[&str] = &[
  "Analyzing GitHub Issue And PR",
  "Atomic Agent 与 sidekick 借鉴",
  "消融 BGA 3 效果分析",
  "多智能体协作模式探讨",
  "SQLite WAL 压缩与读写优化",
  "Session palette filter UX",
  "Remote SSH peer sync hardening",
  "构建管线与发布脚本整理",
];

const AGENTS: &[&str] = &["claude", "codex", "acpira", "antigravity"];
const CWDS: &[&str] = &["/Users/dev/acpira", "/Users/dev/acpira-web", "/Users/dev/engine", "/Users/dev/notes"];

/// Generates a realistic session record with a high tool_call + thought payload ratio, mirroring production stores.
fn make_record(rng: &mut Rng, index: usize, total: usize) -> Result<SessionRecord> {
  let id = format!("sess-{index:05}");
  let agent = *rng.pick(AGENTS);
  let cwd = *rng.pick(CWDS);
  let base_title = *rng.pick(TITLES);
  let title = if index.is_multiple_of(17) {
    format!("{base_title} 搜索 #{index}")
  } else if index.is_multiple_of(23) {
    format!("{base_title} SessionSearch #{index}")
  } else {
    format!("{base_title} #{index}")
  };

  // Spread timestamps monotonically across ~30 days; older indices are older, newer are newer.
  let secs = 1_760_000_000_i64 + (index as i64) * 600;
  let updated_at = chrono::DateTime::from_timestamp(secs, 0).map_or_else(|| "2026-10-01T00:00:00.000Z".into(), |dt| dt.format("%Y-%m-%dT%H:%M:%S.000Z").to_string());

  let jumbo = index.is_multiple_of(37);
  let rounds = if jumbo { 14 } else { 3 + rng.range(5) };
  let mut turns = Vec::with_capacity(rounds * 2);

  // Deterministic signal injection so every query case has realistic hit frequency across ramp sizes.
  let inject_cjk_common = index.is_multiple_of(6);
  let inject_cjk_cache = index.is_multiple_of(11);
  let inject_cjk_rare = index == total / 3 || index == (total * 2) / 3;
  let inject_en_common = index.is_multiple_of(8);
  let inject_en_multi_a = index.is_multiple_of(9);
  let inject_en_multi_b = index.is_multiple_of(13);
  let inject_quoted = index.is_multiple_of(29);
  let inject_regex_rare = index % 197 == 5;

  for r in 0..rounds {
    let mut user_text = format!("{} {}", rng.pick(CJK_SNIPPETS), rng.pick(EN_SNIPPETS));
    if r == 0 && inject_cjk_common {
      user_text.push_str(" 请帮我分析一下搜索性能瓶颈。");
    }
    if r == 1 && inject_en_multi_a {
      user_text.push_str(" Need to check sqlite wal behavior.");
    }
    if r == 0 && inject_quoted {
      user_text.push_str(" Looking for exact phrase match in logs.");
    }
    turns.push(serde_json::json!({ "role": "user", "text": user_text }));

    let mut blocks = Vec::new();
    // Large thought block (ignored by search, dominates raw JSON size just like real stores).
    let thought_reps = if jumbo { 40 } else { 6 + rng.range(8) };
    let mut thought = String::with_capacity(thought_reps * 90);
    for k in 0..thought_reps {
      thought.push_str("Analyzing workspace symbols, checking lock ordering, reviewing AST nodes and cache invalidation step ");
      thought.push_str(&k.to_string());
      thought.push('\n');
    }
    blocks.push(serde_json::json!({ "type": "thought", "text": thought }));

    // 2–5 tool calls with large outputs (output is ignored by search, only target/mcpServer/locations indexed).
    let tool_count = if jumbo { 8 } else { 2 + rng.range(3) };
    for t in 0..tool_count {
      let out_reps = if jumbo || (r == 0 && t == 0) { 80 } else { 12 };
      let mut tool_out = String::with_capacity(out_reps * 72);
      for line_no in 0..out_reps {
        tool_out.push_str("src/module/file_");
        tool_out.push_str(&((index + t + line_no) % 200).to_string());
        tool_out.push_str(".rs:120: fn process_record(input: &[u8]) -> Result<usize>\n");
      }
      let target = if (index + t).is_multiple_of(5) {
        format!("cargo test -p acpira-store --test search_{t}\necho extra script line ignored")
      } else {
        format!("rg -n pattern src/file_{t}.rs")
      };
      blocks.push(serde_json::json!({
        "type": "tool_call",
        "id": format!("tc-{r}-{t}"),
        "kind": "execute",
        "verb": "Run",
        "target": target,
        "mcpServer": if t == 0 && index.is_multiple_of(10) { Some("acpira") } else { None::<&str> },
        "locations": [{ "path": format!("rust/crates/acpira-store/src/file_{t}.rs") }],
        "status": "completed",
        "content": { "type": "text", "text": tool_out }
      }));
    }

    if r == 1 && index.is_multiple_of(7) {
      blocks.push(serde_json::json!({ "type": "steer", "id": format!("st-{r}"), "text": "顺便也检查一下 cache 命中率" }));
    }

    let mut reply = format!("{} {} Found reference on line {}.", rng.pick(CJK_SNIPPETS), rng.pick(EN_SNIPPETS), 10 + (index + r) % 900);
    if r == rounds - 1 && inject_cjk_cache {
      reply.push_str(" 这里的缓存刷新策略可以改为按版本增量更新。");
    }
    if r == rounds - 1 && inject_cjk_rare {
      reply.push_str(" 实测亚像素周期搜索与相位拟合精度显著提升。");
    }
    if r == 0 && inject_en_common {
      reply.push_str(" Updated session_search and SessionSearch index cache path.");
    }
    if r == rounds - 1 && inject_en_multi_b {
      reply.push_str(" Confirmed compaction triggers cleanly after cache flush.");
    }
    if r == rounds - 1 && inject_regex_rare {
      reply.push_str(&format!(" Marker anchor_{:04}_beta verified.", index % 10000));
    }
    blocks.push(serde_json::json!({ "type": "text", "markdown": reply }));

    turns.push(serde_json::json!({ "role": "agent", "blocks": blocks }));
  }

  let value = serde_json::json!({
    "id": id,
    "agent": agent,
    "cwd": cwd,
    "title": title,
    "createdAt": updated_at,
    "updatedAt": updated_at,
    "pinned": index.is_multiple_of(97).then_some(true),
    "turns": turns,
  });
  serde_json::from_value(value).context("synthetic record json failed")
}

fn ensure_corpus(cache_root: &Path, count: usize) -> Result<(PathBuf, Vec<SessionSummary>, usize, usize, u64, u64)> {
  let dir = cache_root.join(format!("corpus-{count}"));
  let marker = dir.join(".ready-v2");
  let summaries_path = dir.join(".summaries.json");
  if !marker.is_file() || !summaries_path.is_file() {
    if dir.exists() {
      fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    let mut rng = Rng::new(0xA612_0000 + count as u64);
    let mut summaries = Vec::with_capacity(count);
    let mut db_records = Vec::new();
    // 50% DB-backed, 35% packed file-backed, 15% plain file-backed (matching real store mix).
    let mut packed_ids = Vec::new();
    for i in 0..count {
      let rec = make_record(&mut rng, i, count)?;
      summaries.push(rec.summary());
      if i % 2 == 0 {
        let raw = serde_json::to_vec(&rec)?;
        fs::write(dir.join(format!("{}.json", rec.id)), raw)?;
        if i % 20 < 14 {
          packed_ids.push(rec.id.clone());
        }
      } else {
        db_records.push(rec);
      }
    }
    let pack_now = std::time::SystemTime::now() + acpira_store::pack::PACK_AFTER + Duration::from_secs(60);
    for id in &packed_ids {
      let _ = acpira_store::pack::pack(&dir, id, pack_now);
    }
    // Open DB after file-backed records exist so it matches upgraded stubbed stores, and write compatibility stubs.
    let db = SessionDb::open(&dir)?;
    for rec in &db_records {
      db.save_record(rec)?;
      let stub = serde_json::json!({
        "id": rec.id,
        "agent": rec.agent,
        "cwd": rec.cwd,
        "title": rec.title,
        "updatedAt": rec.updated_at,
        "sqliteStub": true,
        "turns": []
      });
      fs::write(dir.join(format!("{}.json", rec.id)), serde_json::to_vec(&stub)?)?;
    }
    drop(db);
    acpira_store::transcript_store::sort_index(&mut summaries);
    fs::write(&summaries_path, serde_json::to_vec(&summaries)?)?;
    fs::write(&marker, b"ok\n")?;
  }
  let summaries: Vec<SessionSummary> = serde_json::from_slice(&fs::read(&summaries_path)?)?;
  let db_sessions = count / 2;
  let file_sessions = count - db_sessions;
  let db_bytes = fs::metadata(dir.join("sessions.db")).map_or(0, |m| m.len());
  let mut file_bytes = 0u64;
  for entry in fs::read_dir(&dir)? {
    let entry = entry?;
    let name = entry.file_name();
    if name.to_str().is_some_and(|n| n.ends_with(".json") && !n.starts_with('.')) {
      file_bytes += entry.metadata().map_or(0, |m| m.len());
    }
  }
  Ok((dir, summaries, db_sessions, file_sessions, db_bytes, file_bytes))
}

fn copy_dir_shallow(src: &Path, dst: &Path) -> Result<()> {
  fs::create_dir_all(dst)?;
  for entry in fs::read_dir(src)? {
    let entry = entry?;
    let name = entry.file_name();
    if name.to_str().is_some_and(|n| n.starts_with('.')) {
      continue;
    }
    let meta = entry.metadata()?;
    if meta.is_file() {
      fs::copy(entry.path(), dst.join(&name))?;
    } else if meta.is_dir() {
      copy_dir_shallow(&entry.path(), &dst.join(&name))?;
    }
  }
  Ok(())
}

fn digest_hits(hits: &[SessionHit]) -> String {
  let mut hasher = blake3::Hasher::new();
  for h in hits {
    hasher.update(h.id.as_bytes());
    hasher.update(b"\x1f");
    hasher.update(h.snippet.as_bytes());
    hasher.update(b"\x1f");
    if let Some(m) = &h.matched {
      hasher.update(m.as_bytes());
    }
    hasher.update(b"\x1f");
    hasher.update(&[u8::from(h.scattered == Some(true))]);
    hasher.update(b"\x1e");
  }
  hasher.finalize().to_hex().as_str().get(..16).unwrap_or_default().to_owned()
}

fn digest_tool_hits(hits: &HashMap<String, (u32, String)>) -> String {
  let mut items: Vec<_> = hits.iter().collect();
  items.sort_by(|a, b| a.0.cmp(b.0));
  let mut hasher = blake3::Hasher::new();
  for (id, (turn, snip)) in items {
    hasher.update(id.as_bytes());
    hasher.update(&turn.to_le_bytes());
    hasher.update(snip.as_bytes());
    hasher.update(b"\x1e");
  }
  hasher.finalize().to_hex().as_str().get(..16).unwrap_or_default().to_owned()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
  if sorted.is_empty() {
    return 0.0;
  }
  let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
  sorted[idx.min(sorted.len() - 1)]
}

fn ms(d: Duration) -> f64 {
  d.as_secs_f64() * 1000.0
}

fn agent_names() -> HashMap<String, String> {
  HashMap::from([
    ("claude".into(), "Claude".into()),
    ("codex".into(), "Codex".into()),
    ("acpira".into(), "Acpira".into()),
    ("antigravity".into(), "Antigravity".into()),
  ])
}

async fn bench_point(cache_root: &Path, count: usize, warm_iters: usize) -> Result<RampPoint> {
  let (base_dir, summaries, db_sessions, file_sessions, db_bytes, file_bytes) = ensure_corpus(cache_root, count)?;
  let work = tempfile::tempdir()?;
  copy_dir_shallow(&base_dir, work.path())?;

  let store = TranscriptStore::new(work.path().to_path_buf(), Arc::new(|_| {}), None);
  let names = agent_names();

  // Measure `search_sources()` cost alone.
  let t0 = Instant::now();
  let _ = store.search_sources().await;
  let search_sources_ms = ms(t0.elapsed());

  // Measure cold first search (fresh `SessionSearch`, no on-disk search index yet).
  let search = SessionSearch::default();
  let t0 = Instant::now();
  let _ = search.find(store.clone(), "搜索", SessionFindOptions::default(), summaries.clone(), names.clone(), false).await;
  let cold_find_ms = ms(t0.elapsed());
  search.flush_disk_index().await;

  // Measure restart / post-5-min-idle first search (fresh `SessionSearch`, on-disk `.search/index.db` already warm).
  let search = SessionSearch::default();
  let t0 = Instant::now();
  let _ = search.find(store.clone(), "搜索", SessionFindOptions::default(), summaries.clone(), names.clone(), false).await;
  let restart_find_ms = ms(t0.elapsed());
  // Wait for directory mtime settle window so warm queries measure steady-state typing.
  tokio::time::sleep(Duration::from_millis(60)).await;

  // Warm query basket.
  let cases = query_cases();
  let target_session = summaries.last().map(|s| s.id.clone()).unwrap_or_default();
  let subset_ids: HashSet<String> = summaries.iter().step_by(10).map(|s| s.id.clone()).collect();
  let mut queries = Vec::with_capacity(cases.len());

  for case in &cases {
    let mut times = Vec::with_capacity(warm_iters);
    let mut last_hits = 0usize;
    let mut last_digest = String::new();
    for _ in 0..warm_iters {
      let t = Instant::now();
      match case.kind {
        CaseKind::Find => {
          let hits = search
            .find(store.clone(), case.text, case.options.clone(), summaries.clone(), names.clone(), false)
            .await
            .unwrap_or_default();
          times.push(ms(t.elapsed()));
          last_hits = hits.len();
          last_digest = digest_hits(&hits);
        }
        CaseKind::FindSingleSession => {
          let mut opts = case.options.clone();
          opts.session = Some(target_session.clone());
          let hits = search
            .find(store.clone(), case.text, opts, summaries.clone(), names.clone(), false)
            .await
            .unwrap_or_default();
          times.push(ms(t.elapsed()));
          last_hits = hits.len();
          last_digest = digest_hits(&hits);
        }
        CaseKind::LegacySearch => {
          let hits = search.search(store.clone(), case.text).await;
          times.push(ms(t.elapsed()));
          last_hits = hits.len();
          last_digest = digest_hits(&hits);
        }
        CaseKind::ToolHits => {
          let hits = search.tool_hits(store.clone(), case.text, Some(subset_ids.clone())).await;
          times.push(ms(t.elapsed()));
          last_hits = hits.len();
          last_digest = digest_tool_hits(&hits);
        }
      }
    }
    times.sort_by(|a, b| a.total_cmp(b));
    queries.push(QueryStat {
      name: case.name.to_owned(),
      iters: warm_iters,
      hits: last_hits,
      p50_ms: percentile(&times, 0.50),
      p95_ms: percentile(&times, 0.95),
      max_ms: times.last().copied().unwrap_or(0.0),
      digest: last_digest,
    });
  }

  // Incremental refresh: mutate 1 DB session, then 10 mixed sessions.
  let mut rng = Rng::new(999_001 + count as u64);
  let dirty1 = make_record(&mut rng, 1, count)?;
  store.flush(Arc::new(dirty1)).await?;
  let t0 = Instant::now();
  let _ = search.find(store.clone(), "搜索", SessionFindOptions::default(), summaries.clone(), names.clone(), false).await;
  let inc_1_dirty_ms = ms(t0.elapsed());

  for idx in 2..12.min(count) {
    let rec = make_record(&mut rng, idx, count)?;
    if idx % 2 == 0 {
      let target = work.path().join(format!("{}.json", rec.id));
      let tmp = work.path().join(format!("{}.json.tmp", rec.id));
      fs::write(&tmp, serde_json::to_vec(&rec)?)?;
      fs::rename(&tmp, &target)?;
    } else {
      store.flush(Arc::new(rec)).await?;
    }
  }
  let t0 = Instant::now();
  let _ = search.find(store.clone(), "搜索", SessionFindOptions::default(), summaries.clone(), names.clone(), false).await;
  let inc_10_dirty_ms = ms(t0.elapsed());

  Ok(RampPoint {
    sessions: count,
    db_sessions,
    file_sessions,
    db_bytes,
    file_bytes,
    search_sources_ms,
    cold_find_ms,
    restart_find_ms,
    inc_1_dirty_ms,
    inc_10_dirty_ms,
    queries,
  })
}

fn assert_safe_path(path: &Path) -> Result<()> {
  let real_sessions = acpira_store::data_dir::acpira_home().join("sessions");
  if path == real_sessions || path.starts_with(&real_sessions) {
    bail!("refusing to touch real sessions store: {}", path.display());
  }
  Ok(())
}

fn print_report(report: &BenchReport, baseline: Option<&BenchReport>) {
  eprintln!("=== Search Benchmark ({}) ===", report.label);
  for p in &report.points {
    let base = baseline.and_then(|b| b.points.iter().find(|x| x.sessions == p.sessions));
    eprintln!(
      "\n[Ramp N={} | db={} ({:.1} MB) | file={} ({:.1} MB)]",
      p.sessions,
      p.db_sessions,
      p.db_bytes as f64 / 1e6,
      p.file_sessions,
      p.file_bytes as f64 / 1e6
    );
    let ratio = |a: f64, b: f64| if b > 0.0 { format!(" ({:.2}x)", a / b) } else { String::new() };
    eprintln!(
      "  search_sources: {:7.2} ms{} | cold_find: {:8.2} ms{} | restart_find: {:7.2} ms{} | inc_1: {:7.2} ms{} | inc_10: {:7.2} ms{}",
      p.search_sources_ms,
      base.map_or_else(String::new, |b| ratio(b.search_sources_ms, p.search_sources_ms)),
      p.cold_find_ms,
      base.map_or_else(String::new, |b| ratio(b.cold_find_ms, p.cold_find_ms)),
      p.restart_find_ms,
      base.map_or_else(String::new, |b| {
        let base_restart = if b.restart_find_ms > 0.0 { b.restart_find_ms } else { b.cold_find_ms };
        ratio(base_restart, p.restart_find_ms)
      }),
      p.inc_1_dirty_ms,
      base.map_or_else(String::new, |b| ratio(b.inc_1_dirty_ms, p.inc_1_dirty_ms)),
      p.inc_10_dirty_ms,
      base.map_or_else(String::new, |b| ratio(b.inc_10_dirty_ms, p.inc_10_dirty_ms)),
    );
    eprintln!("  {:<18} {:>5} {:>9} {:>9} {:>9}  {:<16}  {}", "query", "hits", "p50 ms", "p95 ms", "max ms", "digest", if base.is_some() { "vs A (p50 / diff)" } else { "" });
    for q in &p.queries {
      let cmp = base
        .and_then(|b| b.queries.iter().find(|x| x.name == q.name))
        .map_or_else(String::new, |bq| {
          let diff = if bq.digest == q.digest && bq.hits == q.hits { "EXACT" } else { "MISMATCH!" };
          format!("{:6.2}x  {diff}", bq.p50_ms / q.p50_ms.max(0.001))
        });
      eprintln!("  {:<18} {:>5} {:>9.2} {:>9.2} {:>9.2}  {:<16}  {}", q.name, q.hits, q.p50_ms, q.p95_ms, q.max_ms, q.digest, cmp);
    }
  }
}

#[tokio::main]
async fn main() -> Result<()> {
  let mut args = std::env::args().skip(1);
  let mut label = "baseline-A".to_owned();
  let mut ramp = vec![100usize, 500, 1000, 3500];
  let mut warm_iters = 20usize;
  let mut cache_dir = std::env::temp_dir().join("acpira-search-bench-corpora");
  let mut json_out: Option<PathBuf> = None;
  let mut verify_against: Option<PathBuf> = None;

  while let Some(arg) = args.next() {
    match arg.as_str() {
      "--label" => label = args.next().context("--label requires a value")?,
      "--ramp" => {
        let raw = args.next().context("--ramp requires comma-separated counts")?;
        ramp = raw.split(',').map(|s| s.trim().parse::<usize>()).collect::<std::result::Result<Vec<_>, _>>()?;
      }
      "--iters" => warm_iters = args.next().context("--iters requires a number")?.parse()?,
      "--cache-dir" => cache_dir = PathBuf::from(args.next().context("--cache-dir requires a path")?),
      "--json" => json_out = Some(PathBuf::from(args.next().context("--json requires a path")?)),
      "--verify-against" => verify_against = Some(PathBuf::from(args.next().context("--verify-against requires a path")?)),
      other => bail!("unknown argument: {other}"),
    }
  }
  assert_safe_path(&cache_dir)?;

  let baseline: Option<BenchReport> = match &verify_against {
    Some(path) => Some(serde_json::from_slice(&fs::read(path)?)?),
    None => None,
  };

  let mut points = Vec::with_capacity(ramp.len());
  for count in ramp {
    eprintln!("running ramp N={count} (iters={warm_iters})...");
    points.push(bench_point(&cache_dir, count, warm_iters).await?);
  }
  let report = BenchReport { label, points };
  print_report(&report, baseline.as_ref());

  if let Some(path) = json_out {
    assert_safe_path(&path)?;
    if let Some(parent) = path.parent() {
      fs::create_dir_all(parent)?;
    }
    fs::write(&path, serde_json::to_vec_pretty(&report)?)?;
    eprintln!("wrote report to {}", path.display());
  }

  if let Some(base) = &baseline {
    let mut mismatches = Vec::new();
    for p in &report.points {
      if let Some(bp) = base.points.iter().find(|x| x.sessions == p.sessions) {
        for q in &p.queries {
          if let Some(bq) = bp.queries.iter().find(|x| x.name == q.name)
            && (bq.digest != q.digest || bq.hits != q.hits)
          {
            mismatches.push(format!("N={} {} hits {}!={} digest {}!={}", p.sessions, q.name, q.hits, bq.hits, q.digest, bq.digest));
          }
        }
      }
    }
    if !mismatches.is_empty() {
      bail!("result mismatches vs baseline:\n{}", mismatches.join("\n"));
    }
  }
  Ok(())
}
