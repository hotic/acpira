//! Native modal surfaces on macOS: attached `AXSheet`s, nested popovers (such as `NSOpenPanel`'s "Go to Folder"), and
//! standalone `AXModal` dialog windows.
//!
//! Assistive clients must distinguish a modal surface from the blocked parent window behind it: an element inside an
//! `AXSheet` still reports the parent window as its `AXWindow`, while `AXTopLevelUIElement` names the sheet.

use super::ax::{self, Attrs, Elem, Value};
use crate::core::Window;
use crate::tree::{Refs, Row};
use core_foundation::string::CFString;
use std::time::{Duration, Instant};

/// Maximum direct children inspected at one container level when looking for sheets or popovers.
const DIRECT_LIMIT: usize = 32;
/// Maximum nested sheet/popover depth (`window -> sheet -> Go to Folder sheet/popover`).
const MAX_NESTING: usize = 4;
/// Per-element messaging timeout for modal probes, cleared before returning so stored refs keep normal action timeouts.
const PROBE_TIMEOUT: f32 = 0.2;
/// Wall-clock ceiling for one modal or focused-input probe.
const PROBE_BUDGET: Duration = Duration::from_millis(150);

fn timed<T>(elem: &Elem, run: impl FnOnce() -> T) -> T {
  elem.set_timeout(PROBE_TIMEOUT);
  let out = run();
  elem.set_timeout(0.0);
  out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
  /// Standalone `AXWindow` with `AXModal == true`.
  Dialog,
  /// Attached `AXSheet` (possibly nested inside another sheet or modal dialog).
  Sheet,
  /// Floating `AXPopover` inside a modal sheet or dialog (such as "Go to Folder").
  Popover,
}

impl SurfaceKind {
  pub fn label(self) -> &'static str {
    match self {
      SurfaceKind::Dialog => "modal dialog",
      SurfaceKind::Sheet => "modal sheet",
      SurfaceKind::Popover => "modal popover",
    }
  }
}

/// Active modal state discovered on a target window.
pub struct ModalSurface {
  /// Outermost modal container on this window: the attached `AXSheet`, or the `AXWindow` itself when `AXModal` is true.
  pub root: Elem,
  /// Deepest active `AXSheet` or `AXPopover` inside `root` (equals `root` when nothing nested is open).
  pub active: Elem,
  /// Deepest `AXSheet` blocking controls outside itself (`None` when the modal is a sheetless dialog window).
  pub blocking_sheet: Option<Elem>,
  pub kind: SurfaceKind,
  pub depth: usize,
  pub focused: Option<Elem>,
  pub default_button: Option<Elem>,
  pub cancel_button: Option<Elem>,
}

impl ModalSurface {
  /// Whether `elem` belongs to the active interactive scope of this modal surface (allowing the outer cancel button
  /// while a nested popover is open).
  pub fn allows(&self, elem: &Elem) -> bool {
    match self.kind {
      SurfaceKind::Dialog => timed(elem, || elem.within(&self.root)),
      SurfaceKind::Sheet => timed(elem, || elem.within(&self.active)),
      SurfaceKind::Popover => {
        timed(elem, || elem.within(&self.active)) || self.cancel_button.as_ref() == Some(elem)
      }
    }
  }
}

pub struct ModalInspector {
  role: CFString,
  modal: CFString,
  children: CFString,
  focused_elem: CFString,
  focused_window: CFString,
  buttons: Attrs,
}

impl ModalInspector {
  pub fn new() -> ModalInspector {
    ModalInspector {
      role: CFString::from_static_string("AXRole"),
      modal: CFString::from_static_string("AXModal"),
      children: CFString::from_static_string("AXChildren"),
      focused_elem: CFString::from_static_string("AXFocusedUIElement"),
      focused_window: CFString::from_static_string("AXFocusedWindow"),
      buttons: Attrs::new(&["AXDefaultButton", "AXCancelButton"]),
    }
  }

  pub fn role_of(&self, elem: &Elem) -> Option<String> {
    match timed(elem, || elem.get(&self.role)) {
      Some(Value::Text(role)) if !role.is_empty() => Some(role),
      _ => None,
    }
  }

  pub fn is_modal_window(&self, window: &Elem) -> bool {
    matches!(timed(window, || window.get(&self.modal)), Some(Value::Bool(true)))
  }

  /// Another window of the same app that has `AXModal == true` while the chosen window does not.
  pub fn blocking_window<'a>(&self, windows: &'a [Window<Elem>], chosen: Option<usize>) -> Option<&'a Window<Elem>> {
    let current = chosen.and_then(|index| windows.get(index))?;
    if self.is_modal_window(&current.elem) {
      return None;
    }
    let started = Instant::now();
    windows
      .iter()
      .enumerate()
      .find(|(index, candidate)| {
        started.elapsed() < PROBE_BUDGET
          && Some(*index) != chosen
          && !candidate.minimized
          && self.is_modal_window(&candidate.elem)
      })
      .map(|(_, window)| window)
  }

  /// Inspects `window` for an attached `AXSheet`, standalone `AXModal` state, and any nested sheet or popover.
  pub fn inspect(&self, app: &Elem, window: &Elem) -> Option<ModalSurface> {
    let started = Instant::now();
    let focused_raw = match timed(app, || app.get(&self.focused_elem)) {
      Some(Value::Elems(found)) => found.into_iter().next(),
      _ => None,
    };
    let focused_win = match timed(app, || app.get(&self.focused_window)) {
      Some(Value::Elems(found)) => found.into_iter().next(),
      _ => None,
    };
    let sheet_from_win = focused_win
      .as_ref()
      .filter(|fw| *fw != window && self.role_of(fw).as_deref() == Some("AXSheet") && timed(fw, || fw.in_window(window)))
      .cloned();
    let sheet_from_focus = focused_raw
      .as_ref()
      .and_then(|elem| timed(elem, || elem.top_level()))
      .filter(|top| top != window && self.role_of(top).as_deref() == Some("AXSheet") && timed(top, || top.in_window(window)));
    let top_sheet = self
      .latest_child_surface(window, false, focused_raw.as_ref().or(focused_win.as_ref()), started)
      .map(|(elem, _)| elem)
      .or(sheet_from_win)
      .or(sheet_from_focus);
    let dialog = self.is_modal_window(window);

    let (root, mut active, mut kind, mut blocking_sheet) = match (top_sheet, dialog) {
      (Some(sheet), _) => (sheet.clone(), sheet.clone(), SurfaceKind::Sheet, Some(sheet)),
      (None, true) => (window.clone(), window.clone(), SurfaceKind::Dialog, None),
      (None, false) => return None,
    };

    let mut depth = 1;
    for _ in 0..MAX_NESTING {
      if started.elapsed() >= PROBE_BUDGET {
        break;
      }
      let Some((nested, nested_kind)) =
        self.latest_child_surface(&active, true, focused_raw.as_ref().or(focused_win.as_ref()), started)
      else {
        break;
      };
      if nested == active {
        break;
      }
      if nested_kind == SurfaceKind::Sheet {
        blocking_sheet = Some(nested.clone());
      }
      active = nested;
      kind = nested_kind;
      depth += 1;
    }

    let focused = focused_raw.filter(|elem| timed(elem, || elem.within(&active)));
    let (mut default_button, mut cancel_button) = self.action_buttons(&active);
    let mut root_cancel = None;
    if active != root && started.elapsed() < PROBE_BUDGET {
      let (root_default, cancel) = self.action_buttons(&root);
      root_cancel = cancel;
      if default_button.is_none() {
        default_button = root_default.filter(|btn| timed(btn, || btn.within(&active)));
      }
      if cancel_button.is_none() {
        cancel_button = root_cancel.clone().filter(|btn| kind == SurfaceKind::Popover || timed(btn, || btn.within(&active)));
      }
    }
    if default_button.is_none() && cancel_button.is_none() && root != *window && started.elapsed() < PROBE_BUDGET {
      let (win_default, win_cancel) = self.action_buttons(window);
      default_button = win_default.filter(|btn| timed(btn, || btn.within(&active)));
      cancel_button = win_cancel
        .or(root_cancel)
        .filter(|btn| kind == SurfaceKind::Popover || timed(btn, || btn.within(&active)));
    }

    Some(ModalSurface { root, active, blocking_sheet, kind, depth, focused, default_button, cancel_button })
  }

  /// Whether `elem` is editable text (`AXTextField`, `AXSearchField`, `AXComboBox`, `AXTextArea`, `AXSecureTextField`).
  pub fn is_text_input(&self, elem: &Elem) -> bool {
    matches!(
      self.role_of(elem).as_deref(),
      Some("AXTextField" | "AXTextArea" | "AXSearchField" | "AXSecureTextField" | "AXComboBox")
    )
  }

  /// Finds the currently focused text input inside `surface.active`, checking both `AXFocusedUIElement` and a bounded
  /// walk of `surface.active` (remote views can mark a field `AXFocused` while leaving the host app's focus empty).
  pub fn focused_text_input(&self, app: &Elem, surface: &ModalSurface) -> Option<Elem> {
    if let Some(focused) = &surface.focused
      && self.is_text_input(focused)
    {
      return Some(focused.clone());
    }
    if let Some(Value::Elems(found)) = timed(app, || app.get(&self.focused_elem))
      && let Some(elem) = found.into_iter().next()
      && timed(&elem, || elem.within(&surface.active))
      && self.is_text_input(&elem)
    {
      return Some(elem);
    }
    let started = Instant::now();
    let focused_attr = CFString::from_static_string("AXFocused");
    let mut stack = vec![surface.active.clone()];
    let mut visited = 0usize;
    while let Some(elem) = stack.pop() {
      visited += 1;
      if visited > 40 || started.elapsed() >= PROBE_BUDGET {
        break;
      }
      if self.is_text_input(&elem) && matches!(timed(&elem, || elem.get(&focused_attr)), Some(Value::Bool(true))) {
        return Some(elem);
      }
      if let Ok(children) = timed(&elem, || elem.slice(&self.children, 0, 16)) {
        stack.extend(children.into_iter().rev());
      }
    }
    None
  }

  /// Selects an `AXRow` or collection list item inside an active modal surface when `elem` is that item or one of its
  /// cells. Never leaves `surface.active`.
  pub fn select_row(&self, elem: &Elem, surface: &ModalSurface) -> bool {
    if !timed(elem, || elem.within(&surface.active)) {
      return false;
    }
    let selected = CFString::from_static_string("AXSelected");
    let parent_attr = CFString::from_static_string("AXParent");
    let mut node = elem.clone();
    for _ in 0..4 {
      if node == surface.active {
        break;
      }
      let role = self.role_of(&node);
      let parent = match timed(&node, || node.get(&parent_attr)) {
        Some(Value::Elems(parents)) => parents.into_iter().next(),
        _ => None,
      };
      let is_collection_item = role.as_deref() == Some("AXRow")
        || (matches!(role.as_deref(), Some("AXCell" | "AXGroup" | "AXStaticText"))
          && parent
            .as_ref()
            .and_then(|parent| self.role_of(parent))
            .is_some_and(|parent_role| matches!(parent_role.as_str(), "AXList" | "AXOutline" | "AXTable" | "AXBrowser")));
      if is_collection_item
        && timed(&node, || node.set_bool(&selected, true)) == ax::AX_OK
        && matches!(timed(&node, || node.get(&selected)), Some(Value::Bool(true)))
      {
        return true;
      }
      let Some(next) = parent else { break };
      if !timed(&next, || next.within(&surface.active)) {
        break;
      }
      node = next;
    }
    false
  }

  fn latest_child_surface(
    &self,
    container: &Elem,
    include_popover: bool,
    preferred_focus: Option<&Elem>,
    started: Instant,
  ) -> Option<(Elem, SurfaceKind)> {
    let children = timed(container, || container.slice(&self.children, 0, DIRECT_LIMIT)).ok()?;
    let mut candidates = Vec::new();
    for child in children {
      if started.elapsed() >= PROBE_BUDGET {
        break;
      }
      match self.role_of(&child).as_deref() {
        Some("AXSheet") => candidates.push((child, SurfaceKind::Sheet)),
        Some("AXPopover") if include_popover => candidates.push((child, SurfaceKind::Popover)),
        _ => {}
      }
    }
    if let Some(focus) = preferred_focus
      && let Some(hit) = candidates.iter().rfind(|(child, _)| focus == child || timed(focus, || focus.within(child)))
    {
      return Some(hit.clone());
    }
    candidates.pop()
  }

  fn action_buttons(&self, elem: &Elem) -> (Option<Elem>, Option<Elem>) {
    let Ok(values) = timed(elem, || elem.read(&self.buttons)) else { return (None, None) };
    let first_elem = |index: usize| match values.get(index).and_then(Option::as_ref) {
      Some(Value::Elems(elems)) => elems.first().cloned(),
      _ => None,
    };
    (first_elem(0), first_elem(1))
  }
}

/// Formats the `! ` guidance line describing an active modal surface using the outline's refs.
pub fn format_modal_note(
  kind: SurfaceKind,
  active_ref: Option<&str>,
  focus_desc: Option<&str>,
  default_desc: Option<&str>,
  cancel_desc: Option<&str>,
) -> String {
  let mut details = Vec::new();
  if let Some(focus) = focus_desc {
    details.push(format!("focus: {focus}"));
  }
  if let Some(default) = default_desc {
    details.push(format!("default: {default}"));
  }
  if let Some(cancel) = cancel_desc {
    details.push(format!("cancel: {cancel}"));
  }
  let summary = if details.is_empty() { String::new() } else { format!(" ({})", details.join(", ")) };
  match (kind, active_ref) {
    (SurfaceKind::Sheet, Some(sheet)) => {
      format!("! modal sheet {sheet} blocks this window{summary}; act on controls inside {sheet} or read it with focus=\"{sheet}\"")
    }
    (SurfaceKind::Sheet, None) => {
      format!("! a modal sheet blocks this window{summary}; observe with full=true to inspect the sheet")
    }
    (SurfaceKind::Popover, Some(pop)) => {
      format!("! modal popover {pop} is open{summary}; act on controls inside {pop}")
    }
    (SurfaceKind::Popover, None) => format!("! a modal popover is open{summary}"),
    (SurfaceKind::Dialog, _) => format!("! modal dialog{summary}"),
  }
}

/// Names `elem` from the outline rows (`t2 textfield` or `b5 "Open"`), falling back to its bare ref.
pub fn describe_elem(elem: &Elem, refs: &Refs<Elem>, rows: Option<&[Row]>) -> Option<String> {
  let reference = refs.reference(elem)?;
  let Some(row) = rows.and_then(|rows| rows.iter().find(|row| row.reference == reference)) else {
    return Some(reference.to_string());
  };
  let (role, rest) = row.text.split_once(' ').unwrap_or((&row.text, ""));
  if let Some(quoted) = rest.strip_prefix('"') {
    let title = quoted.split_once('"').map_or(quoted, |(title, _)| title);
    if !title.is_empty() {
      return Some(format!("{reference} \"{title}\""));
    }
  }
  Some(if role.is_empty() { reference.to_string() } else { format!("{reference} {role}") })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn modal_notes_report_sheet_dialog_and_controls() {
    assert_eq!(
      format_modal_note(SurfaceKind::Sheet, Some("e3"), Some("t1 textfield"), Some("b8 \"Open\""), Some("b7 \"Cancel\"")),
      "! modal sheet e3 blocks this window (focus: t1 textfield, default: b8 \"Open\", cancel: b7 \"Cancel\"); act on controls inside e3 or read it with focus=\"e3\""
    );
    assert_eq!(
      format_modal_note(SurfaceKind::Popover, Some("e9"), Some("t2 textfield"), Some("b10 \"Go\""), None),
      "! modal popover e9 is open (focus: t2 textfield, default: b10 \"Go\"); act on controls inside e9"
    );
    assert_eq!(
      format_modal_note(SurfaceKind::Dialog, None, None, Some("b2 \"Open\""), Some("b1 \"Cancel\"")),
      "! modal dialog (default: b2 \"Open\", cancel: b1 \"Cancel\")"
    );
  }
}
