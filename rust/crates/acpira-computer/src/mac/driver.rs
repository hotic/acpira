//! macOS as a `Platform`.
//!
//! Reading and most acting go through the accessibility API addressed to the target app; clicks by position, scrolls
//! and keys are events posted to the target process. None of it moves the user's pointer or changes the front app.

use super::ax::{self, Attrs, Elem, Value};
use super::input;
use super::menu::{self, Menus};
use super::modal::{self, ModalInspector, ModalSurface};
use super::private::{self, SyntheticFocus};
use super::settle::Watch;
use super::tree::Ax;
use super::{apps, capture, overlay, safari};
use crate::apps::{App, identity};
use crate::core::{Platform, Scene, Target, Window};
use crate::picture::Shot;
use crate::settle::Settled;
use crate::steps::{Button, Place, Step};
use crate::tree::{self, Budget, Rect, Refs, Row, Snapshot};
use core_foundation::string::CFString;
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The app must be quiet this long before an action counts as settled.
const QUIET: Duration = Duration::from_millis(12);
/// How long to wait for a first reaction before deciding there is none.
const FIRST: Duration = Duration::from_millis(40);
/// The same for web content and for posted events, which the app takes on a later pass of its event loop.
const FIRST_ASYNC: Duration = Duration::from_millis(150);
const MAX: Duration = Duration::from_millis(1500);
/// How long a web tree that was just switched on may take to appear.
const WAKE: Duration = Duration::from_millis(2500);
/// The role a page's content hangs under.
const WEB_AREA: &str = "AXWebArea";
/// How long an app may take to believe it has the key window.
const KEY_PROOF: Duration = Duration::from_millis(250);
/// The messaging timeout for an app that is only being listed.
const LIST_TIMEOUT: f32 = 0.3;
/// How long the system may take to put the user's app back in front.
const HAND_BACK: Duration = Duration::from_millis(400);

/// How long `cmd+shift+g` in a modal file panel may take to open its path input field.
const MODAL_PROMPT_WAIT: Duration = Duration::from_millis(350);

struct Names {
  windows: CFString,
  focused_window: CFString,
  main_window: CFString,
  focused: CFString,
  value: CFString,
  selected_text: CFString,
  press: CFString,
  show_menu: CFString,
  hidden: CFString,
  manual_accessibility: CFString,
  enhanced_interface: CFString,
}

struct AppState {
  /// What the state was built for: a pid that now belongs to another app gets a fresh state.
  identity: String,
  elem: Elem,
  watch: Watch,
  chromium: bool,
  /// Until when a freshly woken web tree may still be filling in.
  waking: Option<Instant>,
}

type MacScene<'a> = Scene<'a, Elem>;
type MacTarget = Target<Elem>;

/// The window server's id of a window, which posted events and pictures are addressed by.
fn window_id(window: &Window<Elem>) -> Option<u32> {
  window.handle.and_then(|handle| u32::try_from(handle).ok())
}

pub struct Mac {
  /// Draw the frame and the agent pointer while acting.
  overlay: bool,
  reader: Ax,
  window_attributes: Attrs,
  frame_attributes: Attrs,
  names: Names,
  menus: Menus,
  modal: ModalInspector,
  apps: HashMap<i32, AppState>,
  /// The app in front when the step under way began, when that is not the target: who gets the front back.
  user_front: Option<(i32, [u32; 6])>,
}

/// AppKit's isActive snapshot at request start is not authority to post input after a wait or window switch.
fn check_front(app: &App, front: Option<i32>) -> Result<(), String> {
  match front {
    Some(pid) if (pid == app.pid) == app.frontmost => Ok(()),
    _ => Err("the foreground changed or could not be verified; observe the target before continuing".into()),
  }
}

fn background_browser(app: &App) -> bool {
  !app.frontmost && (safari::is_safari(app) || apps::is_chromium_browser(app))
}

fn is_go_to_folder(combo: &input::Combo) -> bool {
  (combo.flags & !input::FUNCTION) == (input::CMD | input::SHIFT)
    && (combo.character.is_some_and(|c| c.eq_ignore_ascii_case(&'g')) || combo.code == 0x05)
}

impl Mac {
  pub fn new(overlay: bool) -> Mac {
    let name = CFString::from_static_string;
    Mac {
      overlay,
      reader: Ax::new(),
      window_attributes: Attrs::new(&["AXTitle", "AXPosition", "AXSize", "AXMinimized"]),
      frame_attributes: Attrs::new(&["AXPosition", "AXSize"]),
      names: Names {
        windows: name("AXWindows"),
        focused_window: name("AXFocusedWindow"),
        main_window: name("AXMainWindow"),
        focused: name("AXFocused"),
        value: name("AXValue"),
        selected_text: name("AXSelectedText"),
        press: name("AXPress"),
        show_menu: name("AXShowMenu"),
        hidden: name("AXHidden"),
        manual_accessibility: name("AXManualAccessibility"),
        enhanced_interface: name("AXEnhancedUserInterface"),
      },
      menus: Menus::new(),
      modal: ModalInspector::new(),
      apps: HashMap::new(),
      user_front: None,
    }
  }

  /// The state kept for an app, built on first use.
  fn state(&mut self, app: &App) -> &mut AppState {
    let identity = identity(app);
    if self.apps.get(&app.pid).is_some_and(|state| state.identity != identity) {
      self.apps.remove(&app.pid);
    }
    let names = &self.names;
    self.apps.entry(app.pid).or_insert_with(|| {
      let elem = Elem::application(app.pid);
      let watch = Watch::start(app.pid, &elem);
      let chromium = apps::is_chromium(app);
      let mut waking = None;
      if chromium {
        // Chromium builds its web content's tree only for a client that asks. Electron has its own switch; plain
        // Chromium takes the one assistive apps set.
        if elem.set_bool(&names.manual_accessibility, true) != ax::AX_OK {
          elem.set_bool(&names.enhanced_interface, true);
        }
        waking = Some(Instant::now() + WAKE);
      }
      AppState { identity, elem, watch, chromium, waking }
    })
  }

  fn app_elem(&self, pid: i32) -> Result<Elem, String> {
    self.apps.get(&pid).map(|state| state.elem.clone()).ok_or_else(|| "the app is gone".to_string())
  }

  fn chromium(&self, pid: i32) -> bool {
    self.apps.get(&pid).is_some_and(|state| state.chromium)
  }

  fn window_elems(&self, app: &Elem) -> Vec<Elem> {
    match app.get(&self.names.windows) {
      // A locked session makes an app list itself as its window.
      Some(Value::Elems(windows)) => windows.into_iter().filter(|window| window != app).collect(),
      _ => Vec::new(),
    }
  }

  fn describe(&self, window: &Elem) -> Window<Elem> {
    let values = window.read(&self.window_attributes).unwrap_or_default();
    let at = |index: usize| values.get(index).and_then(Option::as_ref);
    let frame = match (at(1), at(2)) {
      (Some(Value::Point(point)), Some(Value::Size(size))) => Rect { x: point.x, y: point.y, w: size.w, h: size.h },
      _ => Rect::default(),
    };
    let handle = window.window_id().map(u64::from);
    let key = handle.unwrap_or_else(|| {
      let mut hasher = std::collections::hash_map::DefaultHasher::new();
      window.hash(&mut hasher);
      hasher.finish() | (1 << 63)
    });
    Window { elem: window.clone(), key, handle, title: ax::text(at(0)).unwrap_or("").to_string(), frame, minimized: matches!(at(3), Some(Value::Bool(true))) }
  }

  /// Shows where a step lands, when the user can see the window. Never blocks: the overlay animates on the main
  /// thread while the step runs.
  fn point_out(&self, scene: &MacScene, at: Option<(f64, f64)>, click: bool) {
    if !self.overlay {
      return;
    }
    let Some(window_id) = scene.target.window().filter(|w| !w.minimized && !scene.target.app.hidden).and_then(window_id) else {
      overlay::send(overlay::Command::Hide);
      return;
    };
    // Windows have had larger corners since macOS 26, larger still under a toolbar.
    let toolbar = scene.rows.is_some_and(|rows| rows.iter().any(|row| row.role == "AXToolbar"));
    let radius = match (private::macos_major() >= 26, toolbar) {
      (true, true) => 26.0,
      (true, false) => 16.0,
      (false, _) => 10.0,
    };
    overlay::send(overlay::Command::Frame { window_id, radius });
    if let Some((x, y)) = at {
      let at = overlay::Point { x, y };
      overlay::send(if scene.crowd { overlay::Command::Clone { at, click } } else { overlay::Command::Pointer { at, click } });
    }
  }

  fn frame_of(&self, elem: &Elem) -> Option<Rect> {
    let values = elem.read(&self.frame_attributes).ok()?;
    match (values.first().and_then(Option::as_ref), values.get(1).and_then(Option::as_ref)) {
      (Some(Value::Point(point)), Some(Value::Size(size))) => Some(Rect { x: point.x, y: point.y, w: size.w, h: size.h }),
      _ => None,
    }
  }

  /// Where a place is on screen.
  fn screen_point(&self, scene: &MacScene, place: &Place) -> Result<(f64, f64), String> {
    match place {
      Place::Ref(reference) => {
        let frame = self.frame_of(scene.elem(reference)?).filter(|frame| frame.w > 0.0 && frame.h > 0.0).ok_or_else(|| format!("{reference} has no place on screen"))?;
        Ok(frame.center())
      }
      Place::At(x, y) => scene.point(*x, *y),
    }
  }

  /// What posted pointer events need: a window the window server is drawing.
  fn pointer_target(&self, target: &MacTarget, what: &str) -> Result<(input::Target, Rect), String> {
    let window = target.window().ok_or_else(|| format!("{what} needs a window"))?;
    let id = window_id(window).ok_or_else(|| format!("{what} by position is not possible in this window"))?;
    if target.app.hidden {
      return Err(format!("{} is hidden, so {what} by position cannot reach it: only elements with their own actions work while it is hidden", target.app.name));
    }
    if window.minimized {
      return Err(format!("the window is minimized, so {what} by position cannot reach it"));
    }
    Ok((input::Target { pid: target.app.pid, window: id, origin: (window.frame.x, window.frame.y), frontmost: target.app.frontmost }, window.frame))
  }

  /// Rejects actions targeting an element outside the window's active modal scope, and returns the live modal state.
  fn ensure_unblocked(&self, app: &Elem, window: &Elem, elem: &Elem) -> Result<Option<ModalSurface>, String> {
    let surface = self.modal.inspect(app, window);
    if let Some(ref active) = surface
      && !active.allows(elem)
    {
      return Err(format!(
        "this element lies outside the active {}; observe the window and act on controls inside that {} instead",
        active.kind.label(),
        active.kind.label()
      ));
    }
    Ok(surface)
  }

  /// Background browser clicks by position require a live hit in the page. Native buttons such as New Tab can
  /// activate the browser even via AXPress. Verified controls inside the active modal sheet or dialog keep their AX
  /// actions without raw pointer events.
  fn browser_click(&self, scene: &MacScene, place: &Place, point: Option<(f64, f64)>, surface: Option<&ModalSurface>) -> Result<bool, String> {
    if !background_browser(&scene.target.app) {
      return Ok(true);
    }
    let window = scene.target.window().ok_or("a browser click needs a window")?;
    let app = self.app_elem(scene.target.app.pid)?;
    let elem = match place {
      Place::Ref(reference) => scene.elem(reference)?.clone(),
      Place::At(..) => {
        let (x, y) = point.ok_or("no point in the browser window")?;
        if self.frame_of(&window.elem) != Some(window.frame) {
          return Err("the browser window moved; take another picture before clicking".into());
        }
        app.at(x, y).ok_or("cannot identify the target under this point; use a page element's ref")?
      }
    };
    if !elem.in_window(&window.elem) {
      return Err("the browser element could not be located in the requested window".into());
    }
    if let Some(active) = surface
      && !active.allows(&elem)
    {
      return Err(format!(
        "this element lies outside the active {}; act on controls inside that {} instead",
        active.kind.label(),
        active.kind.label()
      ));
    }
    if matches!(place, Place::Ref(_)) && surface.is_some_and(|active| active.allows(&elem)) {
      return Ok(false); // Native modal sheet/dialog control: allow semantic AX actions, never raw pointer events.
    }
    let role = CFString::from_static_string("AXRole");
    let parent = CFString::from_static_string("AXParent");
    let mut node = elem;
    let mut button = false;
    for _ in 0..64 {
      let Some(Value::Text(name)) = node.get(&role) else { break };
      if name == WEB_AREA {
        return Ok(true);
      }
      button |= matches!(name.as_str(), "AXButton" | "AXMenuButton" | "AXPopUpButton");
      if node == window.elem {
        if !button && matches!(place, Place::Ref(_)) {
          return Ok(false); // Semantic action only; no raw event on the browser frame.
        }
        break;
      }
      let Some(Value::Elems(parents)) = node.get(&parent) else { break };
      let Some(next) = parents.into_iter().next() else { break };
      node = next;
    }
    Err("a background browser click must not press an unidentified target or native browser button; use a page element instead".into())
  }

  fn click(&mut self, scene: &MacScene, place: &Place, button: Button, count: u8) -> Result<(), String> {
    let app = self.app_elem(scene.target.app.pid)?;
    let surface = match (place, scene.target.window()) {
      (Place::Ref(reference), Some(window)) => {
        let elem = scene.elem(reference)?;
        if !elem.in_window(&window.elem) {
          return Err(format!("{reference} is not in the requested window; observe it again"));
        }
        self.ensure_unblocked(&app, &window.elem, elem)?
      }
      (Place::At(..), Some(window)) => {
        let surface = self.modal.inspect(&app, &window.elem);
        if let Some(ref active) = surface
          && active.kind != modal::SurfaceKind::Dialog
        {
          return Err(format!(
            "a {} blocks this window; click controls inside it by ref rather than window coordinates",
            active.kind.label()
          ));
        }
        surface
      }
      _ => None,
    };
    let point = self.screen_point(scene, place);
    let may_post = self.browser_click(scene, place, point.as_ref().ok().copied(), surface.as_ref())?;
    self.point_out(scene, point.as_ref().ok().copied(), true);
    if let Place::Ref(reference) = place
      && count <= 1
    {
      // The element's own action first: it works while the window is covered, hidden or on another Space.
      let elem = scene.elem(reference)?;
      let action = if button == Button::Left { &self.names.press } else { &self.names.show_menu };
      match elem.perform(action) {
        // An action that opens something modal answers only when that closes: the action has happened.
        ax::AX_OK | ax::AX_CANNOT_COMPLETE => return Ok(()),
        ax::AX_INVALID_ELEMENT => return Err(format!("{reference} no longer exists; observe the window again")),
        _ => {}
      }
      // A text field takes a click as focus.
      if button == Button::Left && reference.starts_with('t') && elem.set_bool(&self.names.focused, true) == ax::AX_OK {
        return Ok(());
      }
      // Table/outline/list rows in active modal panels select via AXSelected rather than AXPress.
      if button == Button::Left
        && let Some(ref active) = surface
        && self.modal.select_row(elem, active)
      {
        return Ok(());
      }
    }
    if !may_post {
      return Err("this browser control has no suitable background action; no pointer event posted".into());
    }
    let (x, y) = point?;
    let (pointer, frame) = self.pointer_target(scene.target, "a click")?;
    input::click(&pointer, (x - frame.x, y - frame.y), button, count)
  }

  /// Whether `focused_win` (`AXFocusedWindow`) is `window` itself or an attached sheet/popover belonging to `window`.
  fn matches_target_window(focused_win: &Elem, window: &Elem) -> bool {
    focused_win == window || focused_win.in_window(window)
  }

  /// Whether `focused_win` (`AXFocusedWindow`) proves keyboard delivery will reach `window`'s active surface (requiring
  /// the sheet itself when an attached `AXSheet` has its own WindowServer key window).
  fn matches_key_surface(&self, app: &Elem, window: &Window<Elem>, focused_win: &Elem) -> bool {
    if let Some(surface) = self.modal.inspect(app, &window.elem)
      && let Some(ref sheet) = surface.blocking_sheet
      && sheet.window_id().is_some_and(|sheet_id| Some(sheet_id) != window_id(window))
    {
      return focused_win == sheet || focused_win.within(sheet);
    }
    Self::matches_target_window(focused_win, &window.elem)
  }

  /// The WindowServer id that should receive synthetic key focus: an active attached sheet's own window id when it has
  /// one, else the target window's id.
  fn key_window_id(&self, app_pid: i32, window: &Window<Elem>) -> Option<u32> {
    let sheet_id = self
      .app_elem(app_pid)
      .ok()
      .and_then(|app| self.modal.inspect(&app, &window.elem))
      .and_then(|surface| surface.active.window_id().or_else(|| surface.root.window_id()));
    sheet_id.or_else(|| window_id(window))
  }

  /// Whether the app's own focused window (or sheet) is the target's: where its keys go.
  fn is_key(&self, target: &MacTarget) -> bool {
    let (Some(state), Some(window)) = (self.apps.get(&target.app.pid), target.window()) else { return false };
    matches!(
      state.elem.get(&self.names.focused_window),
      Some(Value::Elems(found)) if found.first().is_some_and(|focused| self.matches_key_surface(&state.elem, window, focused))
    )
  }

  /// Runs `run` while the target app believes it is active and the target window (or its active sheet) is its key
  /// window. The user's own front app keeps the real focus.
  fn focused<T>(&self, target: &MacTarget, what: &str, run: impl FnOnce() -> T) -> Result<T, String> {
    let window = target.window().ok_or_else(|| format!("{what} needs a window"))?;
    let id = self.key_window_id(target.app.pid, window).ok_or_else(|| format!("{what} is not possible in this window"))?;
    if target.app.hidden {
      return Err(format!("{} is hidden, so {what} cannot reach it: show it first", target.app.name));
    }
    check_front(&target.app, private::front_pid())?;
    let focus = SyntheticFocus::begin(target.app.pid, id)?;
    focus.make_key()?;
    // The app takes the records on a later pass of its event loop; its own focused window is the proof. A key that
    // lands in another window is worse than a refused step.
    let started = Instant::now();
    while !self.is_key(target) {
      if started.elapsed() >= KEY_PROOF {
        return Err(format!("the window could not be made the one {} acts on without bringing it to the front", target.app.name));
      }
      sleep(Duration::from_millis(4));
    }
    check_front(&target.app, private::front_pid())?;
    let out = run();
    // Keys are taken asynchronously: the app must still believe it has focus when it reads them.
    sleep(Duration::from_millis(30));
    drop(focus);
    Ok(out)
  }

  /// Whether the app's menu commands may only be pressed while it believes the target window is its key window.
  /// Chromium gives a command chosen with no key window to its app delegate, which brings the browser window used
  /// last to the front and acts there (`ActivateBrowser` in its `app_controller_mac.mm`): New Tab, Open Location,
  /// History and more. With a key window the same item goes to that window and nothing comes forward.
  fn commands_need_key(&self, target: &MacTarget) -> bool {
    !target.app.frontmost && target.window().is_some() && self.chromium(target.app.pid)
  }

  /// Runs `send`, which posts key events to the app, so that the events are used and land in the target window.
  /// AppKit takes posted keys in the background as it is, in its key window. Chromium and Electron insert typed text
  /// only while they believe they are active, and so do the commands a shortcut stands for (`active`).
  fn with_keys(&self, target: &MacTarget, active: bool, field: Option<&Elem>, post: impl FnOnce()) -> Result<(), String> {
    let window = target.window().ok_or("cannot post keys without a target window")?;
    let app = self.app_elem(target.app.pid)?;
    let lands = || match app.get(&self.names.focused_window) {
      Some(Value::Elems(found)) if !found.is_empty() => found.first().is_some_and(|focused| self.matches_key_surface(&app, window, focused)),
      // In the background some apps name no key window. Check the live list, not the one from the start of the batch.
      _ => !target.app.frontmost && self.window_elems(&app).as_slice() == std::slice::from_ref(&window.elem),
    };
    let send = || {
      if !lands() || field.is_some_and(|elem| !matches!(elem.get(&self.names.focused), Some(Value::Bool(true)))) {
        return Err("the requested window or field does not have the app's keyboard focus; no keys posted".into());
      }
      check_front(&target.app, private::front_pid())?;
      post();
      Ok(())
    };
    let lands = lands();
    if target.app.frontmost {
      if !lands {
        return Err(format!("{} is the app the user is working in, in another window: keys would land there. Ask the user, or use elements' own actions", target.app.name));
      }
      return send();
    }
    if lands && !self.chromium(target.app.pid) && !active {
      return send();
    }
    self.focused(target, "typing", send)?
  }

  fn value_text(&self, elem: &Elem) -> Option<String> {
    match elem.get(&self.names.value) {
      Some(Value::Text(text)) => Some(text),
      _ => None,
    }
  }

  fn type_text(&mut self, scene: &MacScene, on: Option<&str>, text: &str) -> Result<(), String> {
    let target = scene.target;
    let app = self.app_elem(target.app.pid)?;
    let modal_surface = target.window().and_then(|window| self.modal.inspect(&app, &window.elem));
    let resolved_field: Option<Elem> = match on {
      Some(reference) => Some(scene.elem(reference)?.clone()),
      None => match &modal_surface {
        Some(surface) => Some(self.modal.focused_text_input(&app, surface).ok_or(
          "no text field has keyboard focus in this modal dialog; pass `on` with a text field ref, or observe the dialog first",
        )?),
        None => None,
      },
    };
    if let Some(ref elem) = resolved_field {
      let Some(window) = target.window().filter(|window| elem.in_window(&window.elem)) else {
        return Err("the field is not in the requested window; observe it again".into());
      };
      let surface = self.ensure_unblocked(&app, &window.elem, elem)?;
      let in_native_modal = surface.as_ref().is_some_and(|surface| surface.allows(elem));
      self.point_out(scene, self.frame_of(elem).map(|frame| frame.center()), false);
      if !matches!(elem.get(&self.names.focused), Some(Value::Bool(true))) && elem.set_bool(&self.names.focused, true) != ax::AX_OK {
        return Err("the requested field did not take focus; use its set action instead".into());
      }
      // Inserting at the caret through accessibility needs no focus at all. Chromium web fields accept the write and
      // ignore it, whereas native modal sheets/dialogs attached to Chromium are real AppKit/remote controls.
      if !self.chromium(target.app.pid) || in_native_modal {
        let before = self.value_text(elem);
        if elem.set_text(&self.names.selected_text, text) == ax::AX_OK {
          // An unchanged echo can also mean an asynchronous edit, or replacement by identical text: never replay it.
          match (before, self.value_text(elem)) {
            (Some(before), Some(after)) if before == after && !text.is_empty() => return Err("the field accepted the edit but its value did not change; observe before typing again".into()),
            _ => return Ok(()),
          }
        }
        if !target.app.frontmost && safari::is_safari(&target.app) {
          return safari::edit(elem, text, false).map_err(|_| {
            "Safari in the background could not edit this modal field without posting keys (which would raise Safari); use `set` with the field's ref instead".to_string()
          });
        }
      }
    } else {
      self.point_out(scene, None, false);
    }
    if !target.app.frontmost && safari::is_safari(&target.app) {
      return Err("Safari in the background cannot take posted keystrokes without coming forward; pass the field's ref to `set` or `type`".into());
    }
    let pid = target.app.pid;
    self.with_keys(target, false, resolved_field.as_ref(), || input::type_text(pid, text))
  }

  fn key(&mut self, scene: &MacScene, keys: &str, repeat: u16) -> Result<(), String> {
    let target = scene.target;
    let combo = input::parse_combo(keys)?;
    if let Some(reason) = menu::refused_key(&combo, background_browser(&target.app)) {
      return Err(reason.into());
    }
    self.point_out(scene, None, false);
    let pid = target.app.pid;
    let app = self.app_elem(pid)?;
    let modal_before = target.window().and_then(|window| self.modal.inspect(&app, &window.elem));
    let go_to_folder = modal_before.is_some() && is_go_to_folder(&combo);
    let before_prompt = if go_to_folder {
      modal_before.as_ref().map(|surface| (surface.depth, self.modal.focused_text_input(&app, surface)))
    } else {
      None
    };

    // A command shortcut reaches the menus only of the front app, except while a modal sheet/dialog owns the window:
    // host menu equivalents (such as Chrome's Edit > Find Previous on cmd+shift+g) must not hijack panel shortcuts.
    let result = if combo.flags & input::CMD != 0 && !target.app.frontmost && modal_before.is_none() {
      // An item that is disabled, or missing, leaves the shortcut to the keys
      let press = || {
        let mut pressed = 0;
        while pressed < repeat && self.menus.press_shortcut(&app, &combo) == Ok(true) {
          pressed += 1;
        }
        pressed
      };
      if self.commands_need_key(target) {
        self.focused(target, "this shortcut", || {
          let pressed = press();
          if pressed < repeat {
            input::press(pid, combo, repeat - pressed);
          }
        })
      } else {
        let pressed = press();
        if pressed == repeat {
          Ok(())
        } else {
          self.with_keys(target, true, None, || input::press(pid, combo, repeat - pressed))
        }
      }
    } else {
      let active = combo.flags & input::CMD != 0 || modal_before.is_some();
      self.with_keys(target, active, None, || input::press(pid, combo, if go_to_folder { 1 } else { repeat }))
    };
    result?;

    if go_to_folder
      && let (Some(window), Some((prev_depth, prev_input))) = (target.window(), before_prompt)
    {
      let started = Instant::now();
      let mut opened = false;
      while started.elapsed() < MODAL_PROMPT_WAIT {
        if let Some(after) = self.modal.inspect(&app, &window.elem) {
          let now_input = self.modal.focused_text_input(&app, &after);
          if now_input.is_some() && (after.depth > prev_depth || now_input != prev_input) {
            opened = true;
            break;
          }
        }
        if started.elapsed() >= MODAL_PROMPT_WAIT {
          break;
        }
        sleep(Duration::from_millis(25));
      }
      if !opened {
        return Err("cmd+shift+g was sent, but no path input field opened in this modal panel; do not retry cmd+shift+g — observe the dialog and drive its search field, sidebar or folder controls by ref instead".into());
      }
    }
    Ok(())
  }

  fn scroll(&mut self, scene: &MacScene, place: Option<&Place>, down: i32, right: i32) -> Result<(), String> {
    if place.is_none()
      && let Some(window) = scene.target.window()
      && let Ok(app) = self.app_elem(scene.target.app.pid)
      && let Some(surface) = self.modal.inspect(&app, &window.elem)
      && surface.kind != modal::SurfaceKind::Dialog
    {
      return Err(format!(
        "a {} is open on this window; pass `on` with the list or container ref inside it to scroll",
        surface.kind.label()
      ));
    }
    let (pointer, frame) = self.pointer_target(scene.target, "scrolling")?;
    let (x, y) = match place {
      Some(place) => self.screen_point(scene, place)?,
      None => frame.center(),
    };
    self.point_out(scene, Some((x, y)), false);
    input::scroll(&pointer, (x - frame.x, y - frame.y), right, down)
  }

  /// Raw overlay commands, for checking the drawing without acting.
  fn overlay_op(request: &Json) -> Json {
    let number = |key: &str| request[key].as_f64().unwrap_or(0.0);
    match request["op"].as_str() {
      Some("frame") => overlay::send(overlay::Command::Frame { window_id: number("window_id") as u32, radius: request["radius"].as_f64().unwrap_or(16.0) }),
      Some("pointer") => overlay::send(overlay::Command::Pointer { at: overlay::Point { x: number("x"), y: number("y") }, click: request["click"].as_bool().unwrap_or(false) }),
      Some("clone") => overlay::send(overlay::Command::Clone { at: overlay::Point { x: number("x"), y: number("y") }, click: request["click"].as_bool().unwrap_or(false) }),
      _ => overlay::send(overlay::Command::Hide),
    }
    json!({"ok": true})
  }
}

impl Platform for Mac {
  type Elem = Elem;
  const ELSEWHERE: &'static str = " on this Space";

  fn status(&self) -> Json {
    json!({
      "ok": true,
      "accessibility": ax::trusted(),
      "screen_recording": capture::allowed(false),
      "locked": apps::screen_locked(),
      "macos": private::macos_major(),
      "pid": std::process::id(),
    })
  }

  fn ready(&self) -> Result<(), String> {
    if !ax::trusted() {
      return Err("Accessibility is not granted to the app that runs the agent. Ask the user to allow it in System Settings > Privacy & Security > Accessibility, then call again".into());
    }
    if apps::screen_locked() {
      return Err("the screen is locked: apps show no windows until it is unlocked".into());
    }
    Ok(())
  }

  fn running(&mut self) -> Vec<App> {
    let running = apps::running();
    self.apps.retain(|pid, _| running.iter().any(|app| app.pid == *pid));
    running
  }

  fn titles(&mut self, app: &App) -> Vec<String> {
    let elem = Elem::application(app.pid);
    elem.set_timeout(LIST_TIMEOUT);
    self.window_elems(&elem).iter().map(|window| self.describe(window).title).collect()
  }

  fn windows(&mut self, app: &App) -> Vec<Window<Elem>> {
    let elem = self.state(app).elem.clone();
    self.window_elems(&elem).iter().map(|window| self.describe(window)).collect()
  }

  /// The app's active modal dialog when one is up, else its focused window, else its main window.
  fn front(&mut self, app: &App, windows: &[Window<Elem>]) -> Option<usize> {
    let elem = self.app_elem(app.pid).ok()?;
    let index_of = |name: &CFString| match elem.get(name) {
      Some(Value::Elems(found)) => found
        .first()
        .and_then(|found| windows.iter().position(|window| Self::matches_target_window(found, &window.elem))),
      _ => None,
    };
    let focused = index_of(&self.names.focused_window);
    let modal = windows.iter().position(|window| !window.minimized && self.modal.is_modal_window(&window.elem));
    if let Some(index) = focused
      && (modal.is_none() || self.modal.is_modal_window(&windows[index].elem))
    {
      return Some(index);
    }
    modal.or(focused).or_else(|| index_of(&self.names.main_window))
  }

  fn read(&mut self, app: &App, root: &Elem, refs: &mut Refs<Elem>, budget: Budget) -> Snapshot {
    let is_window = self.modal.role_of(root).as_deref() == Some("AXWindow");
    let root_cap = (!is_window).then_some(budget.rows);
    self.reader.begin(root_cap);
    let mut snapshot = tree::read(&mut self.reader, root, refs, budget);
    if self.reader.take_timed_out() && snapshot.cut.is_none() {
      snapshot.cut = Some("an accessibility element timed out during the read".into());
    }
    let waits_for_web = is_window
      && !self.modal.is_modal_window(root)
      && self.app_elem(app.pid).ok().and_then(|app_elem| self.modal.inspect(&app_elem, root)).is_none();
    let Some(state) = self.apps.get_mut(&app.pid) else { return snapshot };
    // A web tree that was just switched on appears a moment later, all at once. Native modal dialogs and focused
    // subtree reads hold no web area and must not stall for 2.5 s waiting for one.
    while waits_for_web
      && let Some(until) = state.waking
      && !snapshot.rows.iter().any(|row| row.role == WEB_AREA)
      && Instant::now() < until
    {
      sleep(Duration::from_millis(100));
      self.reader.begin(None);
      snapshot = tree::read(&mut self.reader, root, refs, budget);
      if self.reader.take_timed_out() && snapshot.cut.is_none() {
        snapshot.cut = Some("an accessibility element timed out during the read".into());
      }
    }
    if waits_for_web {
      state.waking = None;
    }
    snapshot
  }

  /// Chromium gives no page for a window that is fully covered (it stops rendering it), and some Electron apps give
  /// none at all.
  fn remark(&self, app: &App, window: &Window<Elem>, rows: &[Row]) -> Option<&'static str> {
    if !self.chromium(app.pid)
      || self.modal.is_modal_window(&window.elem)
      || rows.iter().any(|row| row.role == WEB_AREA || row.role == "AXSheet")
      || rows.first().is_some_and(|first| first.role != "AXWindow")
    {
      return None;
    }
    Some(if capture::allowed(false) {
      "! the app publishes no page here, or its window is fully covered and not being drawn. Use a picture (see); a background browser click by position requires an identifiable page target"
    } else {
      "! the app publishes no page here (its window may be fully covered), and Screen Recording is not granted so computer_see cannot picture it either. Uncover the window or operate native controls by ref"
    })
  }

  fn note(&mut self, target: &MacTarget, refs: Option<&Refs<Elem>>, rows: Option<&[Row]>) -> Option<String> {
    let window = target.window()?;
    if let Some(blocker) = self.modal.blocking_window(&target.windows, target.chosen) {
      return Some(format!(
        "! modal dialog \"{}\" blocks this window; omit window or set window=\"{}\" to operate it",
        blocker.title, blocker.title
      ));
    }
    let app = self.app_elem(target.app.pid).ok()?;
    let surface = self.modal.inspect(&app, &window.elem)?;
    let Some(refs) = refs else {
      return Some(format!("! {} is active on this window", surface.kind.label()));
    };
    let active_ref = (surface.active != window.elem).then(|| refs.reference(&surface.active)).flatten();
    let focus_desc = surface.focused.as_ref().and_then(|elem| modal::describe_elem(elem, refs, rows));
    let default_desc = surface.default_button.as_ref().and_then(|elem| modal::describe_elem(elem, refs, rows));
    let cancel_desc = surface.cancel_button.as_ref().and_then(|elem| modal::describe_elem(elem, refs, rows));
    Some(modal::format_modal_note(surface.kind, active_ref, focus_desc.as_deref(), default_desc.as_deref(), cancel_desc.as_deref()))
  }

  fn windowless(&mut self, app: &App) -> String {
    let Ok(elem) = self.app_elem(app.pid) else { return String::new() };
    let menus = self.menus.titles(&elem);
    if menus.is_empty() { String::new() } else { format!("Its menus: {}\n", menus.join(", ")) }
  }

  fn show(&mut self, scene: &MacScene) {
    self.point_out(scene, None, false);
  }

  fn mark(&self, app: &App) -> u64 {
    self.apps.get(&app.pid).map(|state| state.watch.stamp.mark()).unwrap_or(0)
  }

  fn settle(&self, app: &App, mark: u64, step: &Step) -> Settled {
    let Some(state) = self.apps.get(&app.pid) else { return Settled { events: 0, waited: Duration::ZERO, timed_out: false } };
    let posted = matches!(step, Step::Key { .. } | Step::Scroll { .. });
    let first = if state.chromium || posted { FIRST_ASYNC } else { FIRST };
    state.watch.stamp.settle(mark, QUIET, first, MAX)
  }

  /// Some commands bring their app forward whatever delivers them: Chromium's New Tab asks to show its window. The
  /// driver cannot stop that, only undo it.
  fn keep_front(&mut self, app: &App) -> Option<&'static str> {
    let (user, stamp) = self.user_front.take()?;
    if private::front_pid() != Some(app.pid) {
      return None;
    }
    if stamp != apps::input_stamp() {
      return Some("input occurred during the step, so the foreground was left alone");
    }
    apps::activate(user);
    // The next step must not start while the target still is in front
    let started = Instant::now();
    while private::front_pid() == Some(app.pid) && started.elapsed() < HAND_BACK {
      sleep(Duration::from_millis(2));
    }
    Some("asked the system to restore the previous app")
  }

  fn step(&mut self, scene: &MacScene, step: &Step) -> Result<(), String> {
    let target = scene.target;
    let stamp = apps::input_stamp();
    let front = private::front_pid();
    self.user_front = None;
    check_front(&target.app, front)?;
    if target.window().is_none() && background_browser(&target.app) && matches!(step, Step::Key { .. } | Step::Menu { .. }) {
      return Err("this background browser has no target window; a menu or shortcut could open one in front".into());
    }
    let app_elem = self.app_elem(target.app.pid)?;
    if let Some(window) = target.window()
      && !self.modal.is_modal_window(&window.elem)
      && let Some(blocker) = self
        .window_elems(&app_elem)
        .into_iter()
        .find(|candidate| *candidate != window.elem && self.modal.is_modal_window(candidate) && !self.describe(candidate).minimized)
    {
      let title = self.describe(&blocker).title;
      return Err(format!(
        "modal dialog \"{title}\" blocks {}; omit window or set window=\"{title}\" to handle it first",
        target.app.name
      ));
    }
    let native_modal = target.window().and_then(|window| self.modal.inspect(&app_elem, &window.elem)).is_some();
    // Re-verify foreground and HID counts after modal pre-check IPCs before arming `user_front`.
    let front_after = private::front_pid();
    check_front(&target.app, front_after)?;
    if front_after != front || (front != Some(target.app.pid) && stamp != apps::input_stamp()) {
      return Err("user input or a foreground switch occurred before the step ran; observe the target before continuing".into());
    }
    self.user_front = front.filter(|front| *front != target.app.pid).map(|pid| (pid, stamp));
    if !target.app.frontmost && safari::is_safari(&target.app) && !native_modal {
      let edit = match step {
        Step::Type { on, text } => Some((on.as_deref(), text, false)),
        Step::Set { on, value } if on.starts_with('t') => Some((Some(on.as_str()), value, true)),
        _ => None,
      };
      if let Some((on, text, whole)) = edit {
        let field = safari::field(scene, &app_elem, on)?;
        self.point_out(scene, self.frame_of(&field).map(|frame| frame.center()), false);
        return safari::edit(&field, text, whole);
      }
    }
    match step {
      Step::Click { place, button, count } => self.click(scene, place, *button, *count),
      Step::Type { on, text } => self.type_text(scene, on.as_deref(), text),
      Step::Set { on, value } => {
        let elem = scene.elem(on)?;
        if let Some(window) = target.window() {
          if !elem.in_window(&window.elem) {
            return Err(format!("{on} is not in the requested window; observe it again"));
          }
          self.ensure_unblocked(&app_elem, &window.elem, elem)?;
        }
        self.point_out(scene, self.frame_of(elem).map(|frame| frame.center()), false);
        let before = self.value_text(elem);
        match elem.set_text(&self.names.value, value) {
          ax::AX_OK => match (before.as_deref(), self.value_text(elem).as_deref()) {
            (Some(prev), Some(after)) if after == prev && prev != value => {
              Err(format!("{on} accepted set but its value stayed unchanged; click it and type instead"))
            }
            _ => Ok(()),
          },
          ax::AX_INVALID_ELEMENT => Err(format!("{on} no longer exists; observe the window again")),
          status => Err(format!("{on} does not take a value (AX error {status}); click it and type instead")),
        }
      }
      Step::Key { keys, repeat } => self.key(scene, keys, *repeat),
      Step::Scroll { place, down, right } => self.scroll(scene, place.as_ref(), *down, *right),
      Step::Menu { path } => {
        self.point_out(scene, None, false);
        let app = self.app_elem(target.app.pid)?;
        if self.commands_need_key(target) {
          return self.focused(target, "this menu item", || self.menus.press_path(&app, path, background_browser(&target.app)))?.map_err(|refusal| refusal.text);
        }
        match self.menus.press_path(&app, path, background_browser(&target.app)) {
          Err(refusal) if refusal.disabled && !target.app.frontmost && target.window().is_some() => {
            self.focused(target, "this menu item", || self.menus.press_path(&app, path, background_browser(&target.app)))?.map_err(|refusal| refusal.text)
          }
          other => other.map_err(|refusal| refusal.text),
        }
      }
      Step::Wait { ms } => {
        sleep(Duration::from_millis(*ms));
        Ok(())
      }
    }
  }

  fn picture(&mut self, window: &Window<Elem>, limit: Option<usize>) -> Result<Shot, String> {
    let id = window_id(window).ok_or("this window cannot be pictured")?;
    capture::window(id, (window.frame.w, window.frame.h), limit)
  }

  /// Test helpers: `hidden` hides or shows the whole app, as cmd+H would; `actions` lists the accessibility actions an
  /// element offers and where it and its window are on screen; `frame`, `pointer` and `hide` draw the overlay.
  fn debug(&mut self, request: &Json, scene: Option<&MacScene>) -> Option<Result<Json, String>> {
    match (request["op"].as_str()?, scene) {
      ("hidden", Some(scene)) => {
        let status = self.app_elem(scene.target.app.pid).map(|app| app.set_bool(&self.names.hidden, request["on"].as_bool().unwrap_or(true)));
        Some(status.map(|status| json!({"ok": status == ax::AX_OK, "text": format!("AXHidden status {status}")})))
      }
      ("actions", Some(scene)) => {
        let rect = |frame: Rect| json!({"x": frame.x, "y": frame.y, "w": frame.w, "h": frame.h});
        Some(scene.elem(request["ref"].as_str().unwrap_or("")).map(|elem| {
          json!({
            "ok": true,
            "pid": elem.pid(),
            "actions": elem.actions(),
            "frame": self.frame_of(elem).map(rect),
            "window": scene.target.window().map(|window| rect(window.frame)),
          })
        }))
      }
      ("frame" | "pointer" | "clone" | "hide", _) => Some(Ok(Self::overlay_op(request))),
      _ => None,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_batch_must_not_reuse_its_old_foreground_route_after_a_switch() {
    let mut app = App { pid: 10, name: "Test".into(), bundle: "example.test".into(), path: String::new(), frontmost: false, hidden: false, regular: true };
    assert!(check_front(&app, Some(20)).is_ok());
    assert!(check_front(&app, Some(10)).is_err());
    app.frontmost = true;
    assert!(check_front(&app, Some(20)).is_err());
    assert!(check_front(&app, None).is_err());
  }

  #[test]
  fn go_to_folder_shortcut_is_recognized_case_insensitively() {
    assert!(is_go_to_folder(&input::parse_combo("cmd+shift+g").unwrap()));
    assert!(is_go_to_folder(&input::parse_combo("Shift+Cmd+G").unwrap()));
    assert!(!is_go_to_folder(&input::parse_combo("cmd+g").unwrap()));
    assert!(!is_go_to_folder(&input::parse_combo("cmd+shift+f").unwrap()));
  }
}
