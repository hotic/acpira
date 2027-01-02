//! Android as a `Platform`.
//!
//! A phone shows one app at a time, and only what is on screen can be read or touched: a request for an app that is
//! not there opens it first, in front of whatever the user was looking at. An app is a package, a window one of the
//! windows the system lists for the screen (each activity and each dialog is one), an element an accessibility node
//! as the service numbered it. Every coordinate is a screen pixel.

use super::link::Link;
use crate::apps::App;
use crate::core::{Platform, Scene, Window};
use crate::picture::{self, Shot};
use crate::settle::Settled;
use crate::steps::{Button, Place, Step};
use crate::tree::{self, Budget, Node, Reader, Rect, Refs, Snapshot};
use base64::Engine as _;
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::thread::sleep;
use std::time::Duration;

/// The screen must be quiet this long before a step counts as settled. Android hands a service an app's content
/// changes at most every 100 ms, so anything shorter ends between two of them.
const QUIET: Duration = Duration::from_millis(220);
/// How long to wait for a first reaction before deciding there is none.
const FIRST: Duration = Duration::from_millis(450);
/// A screen that slides in while its content still loads.
const MAX: Duration = Duration::from_millis(4000);

// What the service packs into a node's `f` (local/ScreenReader.kt).
const CLICKABLE: u64 = 1;
const EDITABLE: u64 = 1 << 2;
const CHECKABLE: u64 = 1 << 3;
const CHECKED: u64 = 1 << 4;
const FOCUSED: u64 = 1 << 5;
const SELECTED: u64 = 1 << 6;
const ENABLED: u64 = 1 << 7;
const SCROLLABLE: u64 = 1 << 8;
const EXPANDED: u64 = 1 << 9;
/// The text is the field's hint, shown because it holds nothing.
const HINTING: u64 = 1 << 10;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Elem {
  /// A window, by the system's id for it: stands for its root node in a read.
  Window(i64),
  Node(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
  /// An activity or a dialog of an app.
  App,
  Keyboard,
  /// The system's own surfaces: bars, the notification shade.
  System,
  /// The Acpira app itself: never read or touched, only named when it is what the screen shows.
  Own,
}

/// A window on screen.
struct Shown {
  id: i64,
  package: String,
  title: String,
  frame: Rect,
  kind: Kind,
  /// The one that takes the keys.
  focused: bool,
}

pub struct Phone {
  link: Mutex<Link>,
  /// The windows on screen as last listed, front to back.
  shown: Vec<Shown>,
  /// The apps that can be opened, as (package, name), in the order the service lists them.
  installed: Vec<(String, String)>,
  /// Names of packages seen on screen that cannot be opened (a share sheet, a file picker).
  names: HashMap<String, String>,
}

/// What an app is told apart by where the shared driver wants a pid, which Android gives no service: a number made
/// from the package name, the same in every run.
fn pid_of(package: &str) -> i32 {
  let hash = package.bytes().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
  let pid = (hash & 0x7fff_ffff).max(1) as i32;
  // The shared driver refuses its own pid.
  if pid == std::process::id() as i32 { pid ^ 1 } else { pid }
}

fn rect_of(value: &Json) -> Option<Rect> {
  match value.as_array().map(Vec::as_slice) {
    Some([x, y, w, h]) => Some(Rect { x: x.as_f64()?, y: y.as_f64()?, w: w.as_f64()?, h: h.as_f64()? }),
    _ => None,
  }
}

/// A node's class as the outline names it, the letter its refs start with, and whether it only adds a level. Widgets
/// that say what they are keep it; the rest (layouts, Compose's plain `View`) are named by what they do.
fn role(class: &str, flags: u64, named: bool) -> (&'static str, char, bool) {
  let on = |flag: u64| flags & flag != 0;
  match class {
    "EditText" | "AutoCompleteTextView" | "MultiAutoCompleteTextView" => ("textfield", 't', false),
    "CheckBox" | "CheckedTextView" => ("checkbox", 'c', false),
    "RadioButton" => ("radiobutton", 'c', false),
    "Switch" | "ToggleButton" => ("switch", 'c', false),
    "Spinner" => ("combobox", 'p', false),
    "SeekBar" => ("slider", 'e', false),
    "ProgressBar" => ("progress", 'e', false),
    "WebView" => ("web", 'e', false),
    "Button" | "ImageButton" => ("button", 'b', false),
    _ if on(EDITABLE) => ("textfield", 't', false),
    _ if on(CHECKABLE) => ("checkbox", 'c', false),
    _ if on(CLICKABLE) => ("button", 'b', false),
    "TextView" => ("text", 'e', false),
    // A picture nobody described says nothing in an outline.
    "ImageView" | "Image" => ("image", 'e', !named),
    "RecyclerView" | "ListView" | "GridView" => ("list", 'e', false),
    _ if on(SCROLLABLE) => ("scroll", 'e', false),
    _ if named => ("text", 'e', false),
    _ => ("group", 'e', true),
  }
}

/// One node of a read as the walk takes it.
fn node_of(raw: &Json) -> Node<Elem> {
  let text = |key: &str| raw[key].as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_string);
  let flags = raw["f"].as_u64().unwrap_or(0);
  let on = |flag: u64| flags & flag != 0;
  let class = raw["c"].as_str().unwrap_or("");
  let class = class.rsplit('.').next().unwrap_or(class);
  let (shown, described, hint, state) = (text("t"), text("d"), text("h"), text("s"));
  let (label, kind, plain) = role(class, flags, shown.is_some() || described.is_some());
  let mut node = Node::new(&class.to_lowercase(), label.to_string(), kind);
  node.plain = plain;
  if kind == 't' {
    node.value = shown.filter(|_| !on(HINTING));
    // A field that holds something no longer shows its hint, which is the only name most fields have.
    node.title = described.or_else(|| hint.clone().filter(|_| node.value.is_some()));
    node.placeholder = hint;
  } else {
    node.title = shown.or(described);
    node.value = state.or_else(|| on(CHECKABLE).then(|| if on(CHECKED) { "on" } else { "off" }.to_string())).or_else(|| raw["r"].as_f64().map(|value| if value.fract() == 0.0 { format!("{value:.0}") } else { format!("{value:.2}") }));
  }
  node.focused = on(FOCUSED);
  node.selected = on(SELECTED);
  node.expanded = on(EXPANDED);
  node.disabled = !on(ENABLED);
  node.frame = rect_of(&raw["b"]);
  node.clips = on(SCROLLABLE);
  node.children = raw["k"].as_array().map(|children| children.iter().filter_map(Json::as_u64).map(Elem::Node).collect()).unwrap_or_default();
  node.off_screen = raw["o"].as_u64().unwrap_or(0) as usize;
  node
}

/// One answer of the service's `read`: every node under the root, each taken once.
struct Dump {
  root: Elem,
  first: Option<u64>,
  nodes: HashMap<u64, Json>,
}

impl Reader<Elem> for Dump {
  fn node(&mut self, elem: &Elem) -> Option<Node<Elem>> {
    let id = match elem {
      Elem::Node(id) => *id,
      Elem::Window(_) if *elem == self.root => self.first?,
      Elem::Window(_) => return None,
    };
    self.nodes.remove(&id).map(|raw| node_of(&raw))
  }
}

/// The service's number for an element; a window's own row has none.
fn node(elem: &Elem, reference: &str) -> Result<u64, String> {
  match elem {
    Elem::Node(id) => Ok(*id),
    Elem::Window(_) => Err(format!("{reference} is the whole window: name an element inside it")),
  }
}

impl Phone {
  pub fn new() -> Phone {
    Phone { link: Mutex::new(Link::new()), shown: Vec::new(), installed: Vec::new(), names: HashMap::new() }
  }

  fn ask(&self, request: Json) -> Result<Json, String> {
    self.link.lock().unwrap_or_else(PoisonError::into_inner).ask(&request)
  }

  /// Lists the screen's windows again, and with `apps` what is installed too.
  fn look(&mut self, apps: bool) {
    let Ok(reply) = self.ask(json!({"op": "screen", "apps": apps})) else {
      self.shown.clear();
      return;
    };
    let text = |value: &Json| value.as_str().unwrap_or("").to_string();
    if let Some(listed) = reply["apps"].as_array() {
      self.installed = listed.iter().map(|app| (text(&app["package"]), text(&app["name"]))).filter(|(package, _)| !package.is_empty()).collect();
    }
    self.shown.clear();
    for window in reply["windows"].as_array().map(Vec::as_slice).unwrap_or_default() {
      let (Some(id), Some(frame)) = (window["id"].as_i64(), rect_of(&window["frame"])) else { continue };
      let package = text(&window["package"]);
      if let Some(name) = window["name"].as_str().filter(|name| !name.is_empty()) {
        self.names.insert(package.clone(), name.to_string());
      }
      let kind = match window["type"].as_str() {
        Some("app") => Kind::App,
        Some("keyboard") => Kind::Keyboard,
        Some("self") => Kind::Own,
        _ => Kind::System,
      };
      self.shown.push(Shown { id, package, title: text(&window["title"]), frame, kind, focused: window["focused"] == true });
    }
  }

  fn name_of(&self, package: &str) -> String {
    self.installed.iter().find(|(known, _)| known == package).map(|(_, name)| name).or_else(|| self.names.get(package)).filter(|name| !name.is_empty()).cloned().unwrap_or_else(|| package.to_string())
  }

  /// The window that takes the keys, or the frontmost one: what the user is looking at. Never the keyboard.
  fn in_front(&self) -> Option<&Shown> {
    let windows = || self.shown.iter().filter(|window| window.kind != Kind::Keyboard);
    windows().find(|window| window.focused).or_else(|| windows().find(|window| window.kind == Kind::App)).or_else(|| windows().next())
  }

  /// The app's windows on screen, front to back: its activities and dialogs, or the system surfaces of a package
  /// that has nothing else.
  fn of<'a>(&'a self, app: &'a App) -> impl Iterator<Item = &'a Shown> {
    let has_app = self.shown.iter().any(|window| window.package == app.bundle && window.kind == Kind::App);
    self.shown.iter().filter(move |window| window.package == app.bundle && (if has_app { window.kind == Kind::App } else { window.kind == Kind::System }))
  }

  /// Whether a touch, a key or a picture would reach the app: only while it is the one in front. A coordinate or a key
  /// goes to whatever the screen shows, which may be an app on the never-list (a permission prompt over this one).
  fn reachable(&mut self, package: &str) -> Result<(), String> {
    self.look(false);
    let name = self.name_of(package);
    match self.in_front() {
      Some(front) if front.package == package => Ok(()),
      Some(front) => Err(format!("{} ({}) is in front now, with \"{}\", so {name} was left alone. What is in front is that app's to be asked about", self.name_of(&front.package), front.package, front.title)),
      None => Err(format!("{name} is not on screen")),
    }
  }
}

impl Platform for Phone {
  type Elem = Elem;
  const ELSEWHERE: &'static str = " on screen";

  fn status(&self) -> Json {
    let pid = json!(std::process::id());
    match self.ask(json!({"op": "status"})) {
      Ok(mut reply) => {
        if let Some(fields) = reply.as_object_mut() {
          fields.insert("pid".into(), pid);
        }
        reply
      }
      Err(why) => json!({"ok": true, "service": false, "text": why, "pid": pid}),
    }
  }

  fn ready(&self) -> Result<(), String> {
    let status = self.ask(json!({"op": "status"}))?;
    if status["service"] != true {
      return Err("Acpira's accessibility service is off, so the screen cannot be read or touched. Ask the user to turn it on: Acpira's settings, Local mode".into());
    }
    if status["locked"] == true {
      return Err("the phone is locked: apps cannot be reached until the user unlocks it".into());
    }
    Ok(())
  }

  /// What is on screen first, front to back, then everything else that can be opened.
  fn running(&mut self) -> Vec<App> {
    self.look(true);
    let front = self.in_front().map(|window| window.package.clone());
    let mut apps: Vec<App> = Vec::new();
    let app = |package: &str, name: String, regular: bool| App { pid: pid_of(package), name, bundle: package.to_string(), hidden: false, frontmost: front.as_deref() == Some(package), regular, path: String::new() };
    for window in self.shown.iter().filter(|window| !matches!(window.kind, Kind::Keyboard | Kind::Own)) {
      if apps.iter().any(|app| app.bundle == window.package) {
        continue;
      }
      let opens = self.installed.iter().any(|(package, _)| *package == window.package);
      let regular = opens || self.shown.iter().any(|other| other.package == window.package && other.kind == Kind::App);
      apps.push(app(&window.package, self.name_of(&window.package), regular));
    }
    for (package, name) in &self.installed {
      if !apps.iter().any(|app| app.bundle == *package) {
        apps.push(app(package, name.clone(), true));
      }
    }
    apps
  }

  fn titles(&mut self, app: &App) -> Vec<String> {
    self.of(app).map(|window| window.title.clone()).collect()
  }

  fn windows(&mut self, app: &App) -> Vec<Window<Elem>> {
    self.look(false);
    self.of(app).map(|window| Window { elem: Elem::Window(window.id), key: window.id as u64, handle: Some(window.id as u64), title: window.title.clone(), frame: window.frame, minimized: false }).collect()
  }

  fn front(&mut self, _app: &App, windows: &[Window<Elem>]) -> Option<usize> {
    let focused = self.shown.iter().find(|window| window.focused).map(|window| window.id as u64)?;
    windows.iter().position(|window| window.key == focused)
  }

  fn summon(&mut self, app: &App) {
    if self.shown.iter().any(|window| window.package == app.bundle && window.kind == Kind::App) {
      return;
    }
    // Refused for a package with no screen of its own to start: the request then answers that it has no window.
    let _ = self.ask(json!({"op": "open", "package": app.bundle}));
  }

  fn over(&mut self, app: &App) -> Option<String> {
    let front = self.in_front().filter(|window| window.package != app.bundle)?;
    let name = self.name_of(&front.package);
    let own = self.shown.iter().any(|window| window.package == app.bundle && window.kind == Kind::App);
    Some(if own {
      format!("! {name} ({}) is in front of {} now, with \"{}\": what is under it cannot be touched until it is gone", front.package, app.name, front.title)
    } else {
      format!("! {name} ({}) is on screen now, with \"{}\"", front.package, front.title)
    })
  }

  fn read(&mut self, _app: &App, root: &Elem, refs: &mut Refs<Elem>, budget: Budget) -> Snapshot {
    let within = budget.time.as_millis() as u64;
    let request = match root {
      Elem::Window(id) => json!({"op": "read", "window": id, "ms": within}),
      Elem::Node(id) => json!({"op": "read", "node": id, "ms": within}),
    };
    let reply = match self.ask(request) {
      Ok(reply) => reply,
      Err(why) => return Snapshot { rows: Vec::new(), cut: Some(why) },
    };
    let nodes = reply["nodes"].as_array().map(|nodes| nodes.iter().filter_map(|raw| Some((raw["i"].as_u64()?, raw.clone()))).collect()).unwrap_or_default();
    let mut dump = Dump { root: root.clone(), first: reply["root"].as_u64(), nodes };
    let mut snapshot = tree::read(&mut dump, root, refs, budget);
    if reply["cut"] == true && snapshot.cut.is_none() {
      snapshot.cut = Some("the app answered slowly, or shows more than one read takes".into());
    }
    snapshot
  }

  /// Nothing is drawn: the app being used is the one on screen.
  fn show(&mut self, _scene: &Scene<Elem>) {}

  fn mark(&self, _app: &App) -> u64 {
    self.ask(json!({"op": "mark"})).ok().and_then(|reply| reply["count"].as_u64()).unwrap_or(0)
  }

  /// The service does the waiting, next to where the screen's change events arrive.
  fn settle(&self, _app: &App, mark: u64, _step: &Step) -> Settled {
    let millis = |duration: Duration| duration.as_millis() as u64;
    let reply = self.ask(json!({"op": "settle", "mark": mark, "quiet": millis(QUIET), "first": millis(FIRST), "max": millis(MAX)})).unwrap_or(Json::Null);
    Settled { events: reply["events"].as_u64().unwrap_or(0), waited: Duration::from_millis(reply["waited"].as_u64().unwrap_or(0)), timed_out: reply["timedOut"] == true }
  }

  fn step(&mut self, scene: &Scene<Elem>, step: &Step) -> Result<(), String> {
    self.reachable(&scene.target.app.bundle)?;
    let request = match step {
      Step::Click { place, button, count } => {
        // A phone's second button is a long press.
        let long = *button == Button::Right;
        match place {
          Place::Ref(reference) => json!({"op": "click", "node": node(scene.elem(reference)?, reference)?, "long": long, "count": count}),
          Place::At(x, y) => {
            let (x, y) = scene.point(*x, *y)?;
            json!({"op": "tap", "x": x, "y": y, "long": long, "count": count})
          }
        }
      }
      Step::Type { on, text } => {
        let field = on.as_deref().map(|reference| node(scene.elem(reference)?, reference)).transpose()?;
        json!({"op": "type", "node": field, "text": text})
      }
      Step::Set { on, value } => json!({"op": "set", "node": node(scene.elem(on)?, on)?, "value": value}),
      Step::Key { keys, repeat } => json!({"op": "key", "keys": keys, "repeat": repeat}),
      Step::Scroll { place, down, right } => {
        let middle = || scene.target.window().map(|window| window.frame.center()).ok_or("scrolling needs a window");
        // The window's own row scrolls whatever is in its middle.
        let (inside, at) = match place {
          Some(Place::Ref(reference)) => match scene.elem(reference)? {
            Elem::Node(id) => (Some(*id), None),
            Elem::Window(_) => (None, Some(middle()?)),
          },
          Some(Place::At(x, y)) => (None, Some(scene.point(*x, *y)?)),
          None => (None, Some(middle()?)),
        };
        json!({"op": "scroll", "node": inside, "x": at.map(|at| at.0), "y": at.map(|at| at.1), "down": down, "right": right})
      }
      Step::Menu { .. } => return Err("a phone has no menu bar: an app's menus are elements of its outline. Click the menu there, and what it opens comes back as new rows".into()),
      Step::Wait { ms } => {
        sleep(Duration::from_millis(*ms));
        return Ok(());
      }
    };
    self.ask(request).map(|_| ())
  }

  fn picture(&mut self, window: &Window<Elem>, _limit: Option<usize>) -> Result<Shot, String> {
    // A picture is of the screen: with something else in front it would be a picture of that
    let owner = self.shown.iter().find(|shown| shown.id as u64 == window.key).map(|shown| shown.package.clone()).ok_or("that window is gone from the screen: observe the app again")?;
    self.reachable(&owner)?;
    let frame = window.frame;
    let (width, height, scale) = picture::fit((frame.w, frame.h), (frame.w as usize, frame.h as usize));
    let reply = self.ask(json!({"op": "shot", "x": frame.x, "y": frame.y, "w": frame.w, "h": frame.h, "width": width, "height": height, "quality": (picture::QUALITY * 100.0).round() as u32}))?;
    let jpeg = base64::engine::general_purpose::STANDARD.decode(reply["jpeg"].as_str().unwrap_or("")).map_err(|error| format!("the picture did not arrive whole: {error}"))?;
    if jpeg.is_empty() {
      return Err("the screen gave no picture".into());
    }
    Ok(Shot { bytes: jpeg, mime: "image/jpeg", width, height, scale, reduced: false })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn nodes_read_as_rows() {
    let row = |raw: Json| {
      let mut dump = Dump { root: Elem::Node(1), first: Some(1), nodes: HashMap::from([(1, raw)]) };
      tree::outline(&tree::read(&mut dump, &Elem::Node(1), &mut Refs::default(), Budget::default()))
    };
    let enabled = ENABLED;
    assert_eq!(row(json!({"i": 1, "c": "android.widget.Button", "t": "Save", "f": enabled | CLICKABLE})), "b1 button \"Save\"\n");
    // A layout that takes a press is a button; one that does nothing is left out.
    assert_eq!(row(json!({"i": 1, "c": "android.widget.LinearLayout", "d": "Wi-Fi", "f": enabled | CLICKABLE})), "b1 button \"Wi-Fi\"\n");
    assert_eq!(row(json!({"i": 1, "c": "android.widget.FrameLayout", "f": enabled})), "");
    assert_eq!(row(json!({"i": 1, "c": "android.widget.EditText", "t": "Search", "h": "Search", "f": enabled | EDITABLE | HINTING | FOCUSED})), "t1 textfield (placeholder \"Search\") (focused)\n");
    assert_eq!(row(json!({"i": 1, "c": "android.widget.EditText", "t": "ada", "h": "Name", "f": enabled | EDITABLE})), "t1 textfield \"Name\" = \"ada\"\n");
    assert_eq!(row(json!({"i": 1, "c": "android.widget.Switch", "t": "Bluetooth", "f": CHECKABLE | CHECKED})), "c1 switch \"Bluetooth\" = \"on\" (disabled)\n");
    assert_eq!(row(json!({"i": 1, "c": "android.view.View", "t": "Battery", "s": "80%", "f": enabled})), "e1 text \"Battery\" = \"80%\"\n");
  }

  #[test]
  fn packages_stand_in_for_pids() {
    assert_eq!(pid_of("com.android.settings"), pid_of("com.android.settings"));
    assert_ne!(pid_of("com.android.settings"), pid_of("com.android.chrome"));
    assert!(pid_of("") > 0);
  }
}
