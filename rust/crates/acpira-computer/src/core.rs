//! Requests in, replies out: the driver's whole behaviour, one request at a time, the same on every system.
//!
//! - `apps`: the running apps and their windows.
//! - `observe`: a window as an outline the first time, then only what changed.
//! - `act`: steps run in order, each followed by a wait for the app to go quiet; the reply is what changed, so no
//!   second read is needed. `screenshot: true` also pictures the window at the end of the batch.
//! - `see`: a picture of a window.
//!
//! What a system needs for that is its `Platform`: how it lists apps and windows, reads an element, carries out a
//! step, pictures a window. Everything a model sees (the texts, the refs, the diff) is decided here.

use crate::apps::{self, App, identity};
use crate::picture::Shot;
use crate::settle::Settled;
use crate::steps::{self, Step, integer};
use crate::tree::{self, Budget, Rect, Refs, Row, Snapshot};
use base64::Engine as _;
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::hash::Hash;
use std::io::{BufRead, Write};
use std::thread::sleep;
use std::time::{Duration, Instant};

const MAX_ROWS: usize = 1500;
/// Maximum historical rows kept for partial diffs across truncated reads.
const MAX_BASELINE_ROWS: usize = MAX_ROWS * 2;

#[derive(Clone)]
pub struct Window<E> {
  pub elem: E,
  /// What the window is remembered by: its handle, or a hash of the element when it has none.
  pub key: u64,
  /// The system's handle for the window (a window server id, an HWND), when it has one.
  #[cfg_attr(all(target_os = "android", not(test)), allow(dead_code, reason = "a phone's windows are known by their key"))]
  pub handle: Option<u64>,
  pub title: String,
  /// Screen coordinates, top-left origin.
  pub frame: Rect,
  pub minimized: bool,
}

pub struct Target<E> {
  pub app: App,
  pub windows: Vec<Window<E>>,
  /// Index into `windows` of the one asked for or in front.
  pub chosen: Option<usize>,
  /// The caller named the window.
  pub wanted: String,
}

impl<E> Target<E> {
  pub fn window(&self) -> Option<&Window<E>> {
    self.chosen.and_then(|index| self.windows.get(index))
  }
}

/// What a step works with: the target, and what the caller has been shown of it.
pub struct Scene<'a, E> {
  pub target: &'a Target<E>,
  refs: Option<&'a Refs<E>>,
  /// The rows last sent for the target window.
  pub rows: Option<&'a [Row]>,
  /// Pixels per point of the last picture of the target window, which a click `at` is measured in. 1 before any.
  pub scale: f64,
  /// The step lands somewhere and is not the last such step of its batch: a clone shows it (`motion.rs`), and the
  /// agent's own pointer waits for the batch's last.
  pub crowd: bool,
}

impl<E: Clone + Eq + Hash> Scene<'_, E> {
  pub fn elem(&self, reference: &str) -> Result<&E, String> {
    self.refs.and_then(|refs| refs.elem(reference)).ok_or_else(|| format!("there is no element {reference} in this app; observe it again"))
  }

  /// Where a point of the last picture is on screen.
  pub fn point(&self, x: f64, y: f64) -> Result<(f64, f64), String> {
    let window = self.target.window().ok_or("a point needs a window")?;
    let (x, y) = (x / self.scale, y / self.scale);
    if x < 0.0 || y < 0.0 || x > window.frame.w || y > window.frame.h {
      return Err(format!("the point is outside the window, which is {:.0} x {:.0} in its last picture", window.frame.w * self.scale, window.frame.h * self.scale));
    }
    Ok((window.frame.x + x, window.frame.y + y))
  }
}

/// One system's way of doing what the requests need.
pub trait Platform {
  type Elem: Clone + Eq + Hash;
  /// Where a window that is not listed may be, for the messages: `" on this Space"` on macOS.
  const ELSEWHERE: &'static str;

  /// The reply to `status`.
  fn status(&self) -> Json;
  /// Why nothing can be read or driven right now, if so.
  fn ready(&self) -> Result<(), String>;
  /// Every app with a user interface. Also the moment to drop what is kept for apps that are gone.
  fn running(&mut self) -> Vec<App>;
  /// The window titles of an app that is only being listed.
  fn titles(&mut self, app: &App) -> Vec<String>;
  fn windows(&mut self, app: &App) -> Vec<Window<Self::Elem>>;
  /// The window the app itself acts on: where a request that names none goes.
  fn front(&mut self, app: &App, windows: &[Window<Self::Elem>]) -> Option<usize>;
  /// Brings the app a request names on screen before its windows are read, where only the app on screen can be read
  /// or touched (a phone). Not called again while the request runs: a step may well lead to another app.
  fn summon(&mut self, _app: &App) {}
  /// A line for the reply about what stands in front of the app's window, where a screen shows one app at a time.
  fn over(&mut self, _app: &App) -> Option<String> {
    None
  }
  /// `root` (a window or an element of one) as rows.
  fn read(&mut self, app: &App, root: &Self::Elem, refs: &mut Refs<Self::Elem>, budget: Budget) -> Snapshot;
  /// A line to add under a window's outline, about what the outline cannot show.
  fn remark(&self, _app: &App, _window: &Window<Self::Elem>, _rows: &[Row]) -> Option<&'static str> {
    None
  }
  /// Extra context for the selected target (such as an active modal sheet or blocking dialog), using the latest refs.
  fn note(&mut self, _target: &Target<Self::Elem>, _refs: Option<&Refs<Self::Elem>>, _rows: Option<&[Row]>) -> Option<String> {
    None
  }
  /// What an app without a window still offers, as text.
  fn windowless(&mut self, _app: &App) -> String {
    String::new()
  }
  /// Tells the user which window the agent is looking at.
  fn show(&mut self, scene: &Scene<Self::Elem>);
  /// The count of the app's change notifications so far.
  fn mark(&self, app: &App) -> u64;
  /// Waits for the app to finish reacting to `step`; `mark` was taken before it.
  fn settle(&self, app: &App, mark: u64, step: &Step) -> Settled;
  /// Carries out one step. Never a `Wait`.
  fn step(&mut self, scene: &Scene<Self::Elem>, step: &Step) -> Result<(), String>;
  /// If the target became frontmost, end the batch and say how the driver handled the switch.
  fn keep_front(&mut self, _app: &App) -> Option<&'static str> {
    None
  }
  /// `limit`: the bytes the caller can take in its result. A system that cannot make a readable picture that small
  /// answers with the normal one.
  fn picture(&mut self, window: &Window<Self::Elem>, limit: Option<usize>) -> Result<Shot, String>;
  /// Requests beyond the four, for test benches. `scene` is there when the request names an app. `None` for a request
  /// the system does not know.
  fn debug(&mut self, _request: &Json, _scene: Option<&Scene<Self::Elem>>) -> Option<Result<Json, String>> {
    None
  }
}

/// Why a request was not carried out, as the reply's text.
type Failure = String;

#[derive(Default)]
struct Seen {
  /// The rows actually observed in the latest read (exposed via `Scene.rows` for hit checks and labels).
  rows: Option<Vec<Row>>,
  /// Historical rows retained only for incremental diffs across budget-truncated reads.
  baseline: Option<Vec<Row>>,
  /// Pixels per point of the last picture sent. 0 before any picture.
  scale: f64,
}

/// What is remembered about an app between requests.
struct Known<E> {
  /// What it was built for: a pid that now belongs to another app starts over.
  identity: String,
  refs: Refs<E>,
  windows: HashMap<u64, Seen>,
}

fn ms(duration: Duration) -> f64 {
  (duration.as_secs_f64() * 10_000.0).round() / 10.0
}

fn quoted(titles: &[&str]) -> String {
  titles.iter().map(|title| format!("\"{title}\"")).collect::<Vec<_>>().join(", ")
}

fn scene<'a, E>(known: &'a HashMap<i32, Known<E>>, target: &'a Target<E>) -> Scene<'a, E> {
  let known = known.get(&target.app.pid);
  let seen = known.zip(target.window()).and_then(|(known, window)| known.windows.get(&window.key));
  Scene {
    target,
    refs: known.map(|known| &known.refs),
    rows: seen.and_then(|seen| seen.rows.as_deref()),
    scale: seen.map(|seen| seen.scale).filter(|scale| *scale > 0.0).unwrap_or(1.0),
    crowd: false,
  }
}

pub struct Driver<P: Platform> {
  platform: P,
  known: HashMap<i32, Known<P::Elem>>,
}

impl<P: Platform> Driver<P> {
  pub fn new(platform: P) -> Driver<P> {
    Driver { platform, known: HashMap::new() }
  }

  /// Answers one request. Never fails: a failure is a reply with `ok: false`.
  pub fn handle(&mut self, request: &Json) -> Json {
    let result = match request["op"].as_str() {
      Some("status") => Ok(self.platform.status()),
      Some("apps") => self.list_apps(request),
      Some("observe") => self.observe(request),
      Some("act") => self.act(request),
      Some("see") => self.see(request),
      Some(_) => self.debug(request),
      None => Err("op is required: apps, observe, act or see".into()),
    };
    match result {
      Ok(reply) => reply,
      Err(text) => json!({"ok": false, "text": text}),
    }
  }

  /// The running apps with their window titles, leaving out the apps on the caller's deny list.
  fn list_apps(&mut self, request: &Json) -> Result<Json, Failure> {
    self.platform.ready()?;
    let mut text = String::new();
    for app in self.platform.running().into_iter().filter(|app| app.regular) {
      if denied(request, &app) {
        continue;
      }
      let mut line = format!("{} ({})", app.name, identity(&app));
      for (on, word) in [(app.frontmost, "in front"), (app.hidden, "hidden")] {
        if on {
          line.push_str(&format!(", {word}"));
        }
      }
      let titles = self.platform.titles(&app);
      let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
      line.push_str(&if titles.is_empty() { format!(": no window{}", P::ELSEWHERE) } else { format!(": {}", quoted(&titles)) });
      text.push_str(&line);
      text.push('\n');
    }
    Ok(json!({"ok": true, "text": text}))
  }

  /// Which window a request means: the one it names (exact title first, then a part of it), else the one the app
  /// acts on, or its first.
  fn pick(&mut self, target: &Target<P::Elem>) -> Option<usize> {
    let windows = &target.windows;
    if !target.wanted.is_empty() {
      let wanted = target.wanted.to_lowercase();
      return windows.iter().position(|window| window.title.to_lowercase() == wanted).or_else(|| windows.iter().position(|window| window.title.to_lowercase().contains(&wanted)));
    }
    self.platform.front(&target.app, windows).filter(|index| *index < windows.len()).or((!windows.is_empty()).then_some(0))
  }

  fn target(&mut self, request: &Json) -> Result<Target<P::Elem>, Failure> {
    self.platform.ready()?;
    let running = self.platform.running();
    self.known.retain(|pid, _| running.iter().any(|app| app.pid == *pid));
    let app = app_of(request, &running)?;
    let identity = identity(&app);
    if self.known.get(&app.pid).is_some_and(|known| known.identity != identity) {
      self.known.remove(&app.pid);
    }
    self.known.entry(app.pid).or_insert_with(|| Known { identity, refs: Refs::default(), windows: HashMap::new() });
    let wanted = request["window"].as_str().unwrap_or("").trim().to_string();
    let mut target = Target { app, windows: Vec::new(), chosen: None, wanted };
    self.platform.summon(&target.app);
    self.refresh(&mut target);
    if !target.wanted.is_empty() && target.chosen.is_none() {
      let titles: Vec<&str> = target.windows.iter().map(|window| window.title.as_str()).collect();
      let offered = if titles.is_empty() { format!("it has no window{}", P::ELSEWHERE) } else { format!("its windows: {}", quoted(&titles)) };
      return Err(format!("{} has no window titled \"{}\"; {offered}", target.app.name, target.wanted));
    }
    Ok(target)
  }

  /// Re-reads the app's windows and which one the request means.
  fn refresh(&mut self, target: &mut Target<P::Elem>) {
    target.windows = self.platform.windows(&target.app);
    target.chosen = self.pick(target);
  }

  fn header(target: &Target<P::Elem>) -> String {
    let mut text = format!("# {}", target.app.name);
    if let Some(window) = target.window() {
      text.push_str(&format!(", window \"{}\"", window.title));
      if window.minimized {
        text.push_str(" (minimized)");
      }
    }
    if target.app.hidden {
      text.push_str(" (hidden)");
    }
    text.push('\n');
    let others: Vec<&str> = target.windows.iter().enumerate().filter(|(index, _)| Some(*index) != target.chosen).map(|(_, window)| window.title.as_str()).collect();
    if !others.is_empty() {
      text.push_str(&format!("# other windows: {}\n", quoted(&others)));
    }
    text
  }

  fn note_target(&mut self, target: &Target<P::Elem>, text: &mut String) {
    let current = scene(&self.known, target);
    if let Some(line) = self.platform.note(target, current.refs, current.rows) {
      text.push_str(&line);
      if !line.ends_with('\n') {
        text.push('\n');
      }
    }
    if let Some(line) = self.platform.over(&target.app) {
      text.push_str(&line);
      text.push('\n');
    }
  }

  fn budget(request: &Json) -> Budget {
    let mut budget = Budget::default();
    if let Some(rows) = integer(&request["rows"]) {
      budget.rows = rows.clamp(20, MAX_ROWS as i64) as usize;
    }
    budget
  }

  /// The outline of `window` when the caller has not seen it, else what changed since. Remembers what was sent.
  fn report(&mut self, app: &App, window: &Window<P::Elem>, budget: Budget, full: bool) -> String {
    let Some(known) = self.known.get_mut(&app.pid) else { return String::new() };
    let snapshot = self.platform.read(app, &window.elem, &mut known.refs, budget);
    let seen = known.windows.entry(window.key).or_default();
    record_snapshot(seen, snapshot, full)
  }

  fn observe(&mut self, request: &Json) -> Result<Json, Failure> {
    let started = Instant::now();
    let target = self.target(request)?;
    let budget = Self::budget(request);
    let mut text = Self::header(&target);
    // The frame tells the user which window the agent is looking at.
    self.platform.show(&scene(&self.known, &target));
    if let Some(reference) = request["focus"].as_str().filter(|reference| !reference.is_empty()) {
      let elem = scene(&self.known, &target).elem(reference)?.clone();
      if let Some(known) = self.known.get_mut(&target.app.pid) {
        text.push_str(&tree::outline(&self.platform.read(&target.app, &elem, &mut known.refs, budget)));
      }
    } else if let Some(window) = target.window() {
      let full = request["full"].as_bool().unwrap_or(false);
      text.push_str(&self.report(&target.app, window, budget, full));
      if let Some(remark) = scene(&self.known, &target).rows.and_then(|rows| self.platform.remark(&target.app, window, rows)) {
        text.push_str(remark);
        text.push('\n');
      }
    } else {
      text.push_str(&format!("{} has no window{}.\n", target.app.name, P::ELSEWHERE));
      text.push_str(&self.platform.windowless(&target.app));
    }
    self.note_target(&target, &mut text);
    Ok(json!({"ok": true, "text": text, "ms": {"read": ms(started.elapsed())}}))
  }

  fn act(&mut self, request: &Json) -> Result<Json, Failure> {
    let started = Instant::now();
    let steps = steps::parse_steps(&request["steps"])?;
    let mut target = self.target(request)?;
    let pid = target.app.pid;
    let budget = Self::budget(request);
    let before = target.window().cloned();
    // A caller that acts without reading first still gets a diff against the state before it.
    if let Some(window) = &before
      && scene(&self.known, &target).rows.is_none()
    {
      self.report(&target.app, window, budget, true);
    }
    let (mut acting, mut settling, mut events, mut done) = (Duration::ZERO, Duration::ZERO, 0, 0);
    let (mut failure, mut restless) = (None, false);
    // The first step on which the app came to the front by itself
    let mut forward = None;
    let mut attempted = 0;
    // The batch's last step that lands somewhere is the agent's own pointer's; the ones before it are clones'.
    let last_placed = steps.iter().rposition(placed);
    for (index, step) in steps.iter().enumerate() {
      attempted = index + 1;
      let at = Instant::now();
      if let Step::Wait { ms } = step {
        sleep(Duration::from_millis(*ms));
        acting += at.elapsed();
        done += 1;
        continue;
      }
      let mark = self.platform.mark(&target.app);
      let mut shown = scene(&self.known, &target);
      shown.crowd = placed(step) && Some(index) != last_placed;
      let result = self.platform.step(&shown, step);
      acting += at.elapsed();
      if let Err(error) = result {
        failure = Some(format!("step {} failed: {error}", index + 1));
      } else {
        done += 1;
        let settled = self.platform.settle(&target.app, mark, step);
        settling += settled.waited;
        events += settled.events;
        restless |= settled.timed_out;
      }
      if let Some(note) = self.platform.keep_front(&target.app) {
        forward = Some((index + 1, note));
        if attempted < steps.len() {
          failure.get_or_insert_with(|| "remaining steps skipped to avoid taking the front again".into());
        }
        break;
      }
      if failure.is_some() {
        break;
      }
    }

    let at = Instant::now();
    let did = did_line(scene(&self.known, &target).rows, &steps[..attempted]);
    self.refresh(&mut target);
    let mut text = format!("# {done}/{} steps, {:.0} ms\n{did}", steps.len(), ms(started.elapsed()));
    if let Some(error) = &failure {
      text.push_str(&format!("! {error}\n"));
    }
    if let Some((step, note)) = forward {
      text.push_str(&format!("! {} came to the front on step {step}; {note}. Do not repeat that step; use a background action instead\n", target.app.name));
    }
    if restless {
      text.push_str("! the app was still changing when this was read; observe again for the final state\n");
    }
    let same = before.as_ref().and_then(|before| target.windows.iter().find(|window| window.key == before.key)).cloned();
    match (&before, &same) {
      (Some(_), Some(window)) => text.push_str(&self.report(&target.app, window, budget, false)),
      (Some(before), None) => {
        text.push_str(&format!("- window \"{}\" closed\n", before.title));
        if let Some(known) = self.known.get_mut(&pid) {
          known.windows.remove(&before.key);
        }
      }
      (None, _) => {}
    }
    // Something else came to the front of the app (a dialog, a new document): show it right away.
    if let Some(front) = target.window().cloned()
      && same.as_ref().is_none_or(|same| same.key != front.key)
    {
      text.push_str(&format!("# window \"{}\" is now in front\n", front.title));
      text.push_str(&self.report(&target.app, &front, budget, false));
    } else if before.is_none() && target.window().is_none() {
      text.push_str(&format!("(the app still has no window{})\n", P::ELSEWHERE));
    }
    self.note_target(&target, &mut text);
    let reading = at.elapsed();
    let image = if request["screenshot"] == true {
      match self.capture(request, &target, &mut text) {
        Ok(image) => Some(image),
        Err(error) => {
          // A missing picture must not turn completed steps into a batch to retry.
          text.push_str(&format!("! screenshot unavailable: {error}\n"));
          None
        }
      }
    } else {
      None
    };
    let mut reply = json!({
      "ok": failure.is_none(),
      "text": text,
      "ms": {"act": ms(acting), "settle": ms(settling), "read": ms(reading), "total": ms(started.elapsed())},
      "events": events,
    });
    if let Some(image) = image {
      reply["image"] = image;
    }
    Ok(reply)
  }

  fn see(&mut self, request: &Json) -> Result<Json, Failure> {
    let started = Instant::now();
    let target = self.target(request)?;
    let mut text = String::new();
    let image = self.capture(request, &target, &mut text)?;
    Ok(json!({"ok": true, "text": text, "image": image, "ms": {"total": ms(started.elapsed())}}))
  }

  /// Both tools picture the selected window without summoning the app again; a step may have opened a dialog.
  fn capture(&mut self, request: &Json, target: &Target<P::Elem>, text: &mut String) -> Result<Json, Failure> {
    let window = target.window().ok_or_else(|| format!("{} has no window{} to picture", target.app.name, P::ELSEWHERE))?;
    self.platform.show(&scene(&self.known, target));
    let limit = request["picture_bytes"].as_u64().filter(|_| request["full"] != true).and_then(|limit| usize::try_from(limit).ok());
    let shot = self.platform.picture(window, limit)?;
    if let Some(known) = self.known.get_mut(&target.app.pid) {
      known.windows.entry(window.key).or_default().scale = shot.scale;
    }
    text.push_str(&Self::header(target));
    text.push_str(&format!("The picture is {} x {}; a click `at` takes a point in it.\n", shot.width, shot.height));
    if shot.reduced {
      text.push_str("It is reduced; where a detail is not clear, computer_see with full:true takes the sharp one.\n");
    }
    Ok(json!({"mime": shot.mime, "data": base64::engine::general_purpose::STANDARD.encode(&shot.bytes)}))
  }

  fn debug(&mut self, request: &Json) -> Result<Json, Failure> {
    let named = request["app"].is_string() || request["app"].is_number() || request["pid"].is_number();
    let target = if named { Some(self.target(request)?) } else { None };
    let scene = target.as_ref().map(|target| scene(&self.known, target));
    match self.platform.debug(request, scene.as_ref()) {
      Some(reply) => reply,
      None => Err("unknown op: use apps, observe, act or see".into()),
    }
  }
}

/// Formats a window snapshot against `seen` without turning budget-truncated reads into bogus element removals or
/// polluting `seen.rows` (`Scene.rows`) with stale unvisited controls.
fn record_snapshot(seen: &mut Seen, snapshot: Snapshot, full: bool) -> String {
  let text = match (&mut seen.baseline, full, &snapshot.cut) {
    (Some(baseline), false, Some(cut)) => {
      let mut text = tree::diff_partial(baseline, &snapshot.rows);
      if text.is_empty() {
        text.push_str("(no change in the rows read)\n");
      }
      text.push_str(&format!("! {cut}; read one part with focus\n"));
      let mut index_by_ref: HashMap<String, usize> = baseline
        .iter()
        .enumerate()
        .map(|(index, row)| (row.reference.clone(), index))
        .collect();
      for row in &snapshot.rows {
        if let Some(&index) = index_by_ref.get(&row.reference) {
          baseline[index] = row.clone();
        } else if baseline.len() < MAX_BASELINE_ROWS {
          index_by_ref.insert(row.reference.clone(), baseline.len());
          baseline.push(row.clone());
        }
      }
      text
    }
    (Some(baseline), false, None) => {
      let changes = tree::diff(baseline, &snapshot.rows);
      *baseline = snapshot.rows.clone();
      if changes.is_empty() { "(no change)\n".to_string() } else { changes }
    }
    _ => {
      let text = tree::outline(&snapshot);
      seen.baseline = Some(snapshot.rows.clone());
      text
    }
  };
  seen.rows = Some(snapshot.rows);
  text
}

/// Whether the caller's never-list names the app, by its system id or by its path.
fn denied(request: &Json, app: &App) -> bool {
  // An entry is a system id, a whole path, or a file name (how Windows programs without an id are told apart)
  let file = std::path::Path::new(&app.path).file_name().map(|file| file.to_string_lossy().into_owned()).unwrap_or_default();
  request["deny"]
    .as_array()
    .is_some_and(|denied| denied.iter().filter_map(Json::as_str).any(|entry| !entry.is_empty() && (entry.eq_ignore_ascii_case(&app.bundle) || same_path(entry, &app.path) || entry.eq_ignore_ascii_case(&file))))
}

/// Paths name the same file whatever their case on Windows, where the system does not tell them apart either.
fn same_path(one: &str, other: &str) -> bool {
  if cfg!(windows) { one.eq_ignore_ascii_case(other) } else { one == other }
}

/// Whether a step lands on a place in the window, where a pointer goes to show it.
/// What the steps did, one line for the agent and for the transcript row (the engine reads it back): each step's verb with
/// what it acted on, the element's title for a ref, the text, the keys or the menu path as a JSON string.
/// `> click "Select", type "hello", key "ctrl+a"`
fn did_line(rows: Option<&[Row]>, steps: &[Step]) -> String {
  const MAX: usize = 40;
  let quoted = |text: &str| {
    let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let clipped = if flat.chars().count() > MAX { format!("{}…", flat.chars().take(MAX).collect::<String>()) } else { flat };
    Json::from(clipped).to_string()
  };
  let named = |reference: &str| rows.and_then(|rows| rows.iter().find(|row| row.reference == reference)).and_then(|row| row_title(&row.text)).map(|title| quoted(&title));
  let parts: Vec<String> = steps
    .iter()
    .map(|step| {
      let (verb, what) = match step {
        Step::Click { place, button, count } => {
          let verb = match (button, count) {
            (steps::Button::Right, _) => "right_click",
            (_, 2..) => "double_click",
            _ => "click",
          };
          (verb, if let steps::Place::Ref(reference) = place { named(reference) } else { None })
        }
        Step::Type { text, .. } => ("type", Some(quoted(text))),
        Step::Set { value, .. } => ("set", Some(quoted(value))),
        Step::Key { keys, .. } => ("key", Some(quoted(keys))),
        Step::Scroll { .. } => ("scroll", None),
        Step::Menu { path } => ("menu", Some(quoted(path))),
        Step::Wait { .. } => ("wait", None),
      };
      what.map_or_else(|| verb.to_string(), |what| format!("{verb} {what}"))
    })
    .collect();
  format!("> {}\n", parts.join(", "))
}

/// The title of an outline row (`button "Save" (focused)` → `Save`), or its role when it has none.
fn row_title(text: &str) -> Option<String> {
  let (role, rest) = text.split_once(' ').unwrap_or((text, ""));
  let title = rest.strip_prefix('"').map(|rest| rest.split_once("\" ").map_or_else(|| rest.strip_suffix('"').unwrap_or(rest), |(title, _)| title).to_string());
  title.filter(|title| !title.is_empty()).or_else(|| (!role.is_empty()).then(|| role.to_string()))
}

fn placed(step: &Step) -> bool {
  match step {
    Step::Click { .. } | Step::Set { .. } => true,
    Step::Type { on, .. } => on.is_some(),
    Step::Scroll { place, .. } => place.is_some(),
    Step::Key { .. } | Step::Menu { .. } | Step::Wait { .. } => false,
  }
}

/// The app a request names, checked against the request's deny list.
fn app_of(request: &Json, running: &[App]) -> Result<App, Failure> {
  let query = match (&request["app"], &request["pid"]) {
    (Json::String(name), _) if !name.trim().is_empty() => name.trim().to_string(),
    (Json::Number(pid), _) | (_, Json::Number(pid)) => pid.to_string(),
    _ => return Err("app is required: a name from the app list, its id or a pid".into()),
  };
  let app = apps::find(running, &query)?;
  if app.pid == std::process::id() as i32 {
    return Err("the driver cannot drive itself".into());
  }
  if denied(request, &app) {
    return Err(format!("{} cannot be used through computer use: it holds passwords or system prompts, or it is the app the agent itself runs in", app.name));
  }
  Ok(app)
}

/// Answers the requests on stdin, one JSON line each, until it closes.
pub fn serve<P: Platform>(platform: P) {
  let mut driver = Driver::new(platform);
  let mut stdout = std::io::stdout().lock();
  for line in std::io::stdin().lock().lines() {
    let Ok(line) = line else { break };
    if line.trim().is_empty() {
      continue;
    }
    let reply = match serde_json::from_str::<Json>(&line) {
      Ok(request) => {
        let mut reply = driver.handle(&request);
        // The caller pairs replies with requests by this.
        if let (Some(id), Some(reply)) = (request.get("id"), reply.as_object_mut()) {
          reply.insert("id".to_string(), id.clone());
        }
        reply
      }
      Err(error) => json!({"ok": false, "text": format!("bad request: {error}")}),
    };
    if writeln!(stdout, "{reply}").is_err() || stdout.flush().is_err() {
      break;
    }
  }
}

/// Answers every request with the same refusal: for a system whose driver could not start.
#[cfg_attr(not(windows), allow(dead_code, reason = "only Windows can fail to start"))]
pub fn refuse(why: &str) {
  let mut stdout = std::io::stdout().lock();
  for line in std::io::stdin().lock().lines() {
    let Ok(line) = line else { break };
    let mut reply = json!({"ok": false, "text": why});
    if let Some(id) = serde_json::from_str::<Json>(&line).ok().and_then(|request| request.get("id").cloned()) {
      reply["id"] = id;
    }
    if writeln!(stdout, "{reply}").is_err() || stdout.flush().is_err() {
      break;
    }
  }
}

#[cfg(test)]
mod tests {
  #[test]
  fn the_did_line_names_what_each_step_acted_on() {
    let row = |reference: &str, text: &str| Row { reference: reference.into(), depth: 0, text: text.into(), frame: Rect::default(), role: String::new() };
    let rows = [row("b1", "button \"Select\" (focused)"), row("e2", "statictext = \"1\""), row("t1", "textfield \"Say \"hi\"\"")];
    let steps = steps::parse_steps(&json!([["click", "b1"], ["click", "e2"], {"do": "double_click", "at": [1, 2]}, ["click", "t1"], ["type", "a\nb"], {"do": "key", "keys": "ctrl+a"}, ["menu", "File > Save"], ["click", "gone"]])).unwrap();
    assert_eq!(
      did_line(Some(&rows), &steps),
      "> click \"Select\", click \"statictext\", double_click, click \"Say \\\"hi\\\"\", type \"a b\", key \"ctrl+a\", menu \"File > Save\", click\n"
    );
  }

  use super::*;

  fn app(bundle: &str, path: &str) -> App {
    App { pid: 7, name: "Tool".into(), bundle: bundle.into(), hidden: false, frontmost: false, regular: true, path: path.into() }
  }

  #[test]
  fn apps_on_the_deny_list_stay_out_of_reach() {
    let running = [app("com.example.tool", "/Applications/Tool.app")];
    let ask = |request: Json| app_of(&request, &running);
    assert!(ask(json!({"app": "Tool"})).is_ok());
    assert!(ask(json!({"app": "Tool", "deny": ["com.example.Tool"]})).is_err());
    assert!(ask(json!({"app": "Tool", "deny": ["/Applications/Tool.app"]})).is_err());
    // A file name alone, the way a program without a system id is named
    assert!(ask(json!({"app": "Tool", "deny": ["tool.APP"]})).is_err());
    assert!(ask(json!({"app": "Tool", "deny": ["Tool"]})).is_ok());
    assert!(ask(json!({"pid": 7, "deny": [""]})).is_ok());
    assert!(ask(json!({})).is_err());
  }

  #[test]
  fn truncated_follow_up_reads_preserve_the_cut_warning_and_skip_false_removals() {
    let row = |reference: &str, text: &str| Row { reference: reference.into(), depth: 0, text: text.into(), frame: Rect::default(), role: String::new() };
    let mut seen = Seen::default();
    let initial = Snapshot { rows: vec![row("e1", "window \"Open\""), row("t1", "textfield = \"\""), row("b1", "button \"Open\"")], cut: None };
    assert!(record_snapshot(&mut seen, initial, false).contains("b1 button \"Open\""));

    let cut = Snapshot { rows: vec![row("e1", "window \"Open\""), row("t1", "textfield = \"a\"")], cut: Some("the app answered slowly: stopped after 1200 ms".into()) };
    let report = record_snapshot(&mut seen, cut, false);
    assert!(report.contains("~ t1 textfield = \"\" → textfield = \"a\""), "{report}");
    assert!(report.contains("! the app answered slowly: stopped after 1200 ms; read one part with focus"), "{report}");
    assert!(!report.contains("- b1"), "truncated tail must not look deleted: {report}");
    assert_eq!(seen.rows.as_ref().map(Vec::len), Some(2), "live Scene.rows must hold only what the truncated read actually saw");

    let recovered = Snapshot { rows: vec![row("e1", "window \"Open\""), row("t1", "textfield = \"a\""), row("b1", "button \"Open\"")], cut: None };
    assert_eq!(record_snapshot(&mut seen, recovered, false), "(no change)\n");
  }
}
