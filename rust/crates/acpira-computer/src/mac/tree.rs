//! Batch scalar attributes and fetch only a bounded set of children for the outline.

use super::ax::{self, Attrs, CGPoint, CGSize, Elem, Value};
use crate::tree::{Node, Reader, Rect};
use core_foundation::string::CFString;
use std::time::{Duration, Instant};

// Most containers fit in one preview. Even a broken provider reporting every row as visible stays bounded.
const PREVIEW_CAP: usize = 64;
const VISIBLE_CAP: usize = 256;
const WINDOW_CHILD_LIMIT: usize = 32;
const READ_TIMEOUT: Duration = Duration::from_millis(250);

/// Attribute order matters: `node` indexes into it by these constants.
const ATTRIBUTES: &[&str] = &[
  "AXRole",
  "AXSubrole",
  "AXTitle",
  "AXDescription",
  "AXValue",
  "AXEnabled",
  "AXPosition",
  "AXSize",
  "AXPlaceholderValue",
  "AXFocused",
  "AXSelected",
  "AXExpanded",
];
const ROLE: usize = 0;
const SUBROLE: usize = 1;
const TITLE: usize = 2;
const DESCRIPTION: usize = 3;
const VALUE: usize = 4;
const ENABLED: usize = 5;
const POSITION: usize = 6;
const SIZE: usize = 7;
const PLACEHOLDER: usize = 8;
const FOCUSED: usize = 9;
const SELECTED: usize = 10;
const EXPANDED: usize = 11;

pub struct Ax {
  attributes: Attrs,
  children: CFString,
  role: CFString,
  root_preview_cap: Option<usize>,
  timed_out: bool,
}

fn kind(role: &str) -> char {
  match role {
    "AXButton" | "AXMenuButton" | "AXDisclosureTriangle" => 'b',
    "AXTextField" | "AXTextArea" | "AXSearchField" | "AXSecureTextField" | "AXComboBox" => 't',
    "AXCheckBox" | "AXRadioButton" | "AXSwitch" => 'c',
    "AXPopUpButton" => 'p',
    "AXLink" => 'l',
    "AXMenuItem" | "AXMenuBarItem" => 'm',
    _ => 'e',
  }
}

/// Containers that only add a level when they carry no name or value of their own.
fn plain_container(role: &str) -> bool {
  matches!(role, "AXGroup" | "AXUnknown" | "AXSplitGroup" | "AXLayoutArea" | "AXScrollArea" | "AXGenericElement")
}

fn short(role: &str) -> String {
  role.strip_prefix("AX").unwrap_or(role).to_lowercase()
}

fn new_node<E>(role: &str, subrole: Option<&str>) -> Node<E> {
  let label = match (role, subrole) {
    ("AXWindow", Some(dialog @ ("AXDialog" | "AXSystemDialog"))) => short(dialog),
    _ => short(role),
  };
  let mut node = Node::new(role, label, kind(role));
  node.plain = plain_container(role);
  node.clips = role == "AXScrollArea";
  node.floats = matches!(role, "AXSheet" | "AXPopover" | "AXMenu");
  node
}

fn frame(position: Option<&Value>, size: Option<&Value>) -> Option<Rect> {
  match (position, size) {
    (Some(Value::Point(CGPoint { x, y })), Some(Value::Size(CGSize { w, h }))) => Some(Rect { x: *x, y: *y, w: *w, h: *h }),
    _ => None,
  }
}

impl Ax {
  pub fn new() -> Ax {
    Ax {
      attributes: Attrs::new(ATTRIBUTES),
      children: CFString::from_static_string("AXChildren"),
      role: CFString::from_static_string("AXRole"),
      root_preview_cap: None,
      timed_out: false,
    }
  }

  /// Resets per-read state and optionally raises the preview cap for the root container of a `focus` read.
  pub fn begin(&mut self, root_cap: Option<usize>) {
    self.timed_out = false;
    self.root_preview_cap = root_cap.map(|rows| rows.clamp(PREVIEW_CAP, VISIBLE_CAP));
  }

  /// Whether any element timed out (`AX_CANNOT_COMPLETE`) during the read that just finished.
  pub fn take_timed_out(&mut self) -> bool {
    self.root_preview_cap = None;
    std::mem::take(&mut self.timed_out)
  }
}

// The application element's timeout does not apply to its descendants. Release the override before acting on a ref.
fn timed<T>(elem: &Elem, read: impl FnOnce() -> T) -> T {
  elem.set_timeout(READ_TIMEOUT.as_secs_f32());
  let result = read();
  elem.set_timeout(0.0);
  result
}

trait Source {
  type Item: Eq;

  fn slice(&mut self, elem: &Self::Item, name: &'static str, max: usize) -> Result<Vec<Self::Item>, ax::AXError>;
  fn count(&mut self, elem: &Self::Item, name: &'static str) -> Option<usize>;
  fn header(&self, elem: &Self::Item) -> Option<Self::Item>;
  fn role(&mut self, elem: &Self::Item) -> Option<String>;
  fn preview_cap(&mut self) -> usize {
    PREVIEW_CAP
  }
  fn note_timeout(&mut self) {}
}

impl Source for Ax {
  type Item = Elem;

  fn slice(&mut self, elem: &Elem, name: &'static str, max: usize) -> Result<Vec<Elem>, ax::AXError> {
    // Reuse the common attribute on the hot path through small containers and leaves.
    let attr = if name == "AXChildren" { &self.children } else { &CFString::from_static_string(name) };
    let result = elem.slice(attr, 0, max);
    if result == Err(ax::AX_CANNOT_COMPLETE) {
      self.timed_out = true;
    }
    result
  }

  fn count(&mut self, elem: &Elem, name: &'static str) -> Option<usize> {
    elem.count(&CFString::from_static_string(name))
  }

  fn header(&self, elem: &Elem) -> Option<Elem> {
    match elem.get(&CFString::from_static_string("AXHeader")) {
      Some(Value::Elems(found)) => found.into_iter().next(),
      _ => None,
    }
  }

  fn role(&mut self, elem: &Elem) -> Option<String> {
    match timed(elem, || elem.get(&self.role)) {
      Some(Value::Text(role)) => Some(role),
      _ => None,
    }
  }

  fn preview_cap(&mut self) -> usize {
    self.root_preview_cap.take().unwrap_or(PREVIEW_CAP)
  }

  fn note_timeout(&mut self) {
    self.timed_out = true;
  }
}

fn read_children<S: Source>(src: &mut S, elem: &S::Item, node: &mut Node<S::Item>) {
  let cap = src.preview_cap();
  let (visible, all) = match node.role.as_str() {
    "AXTable" | "AXOutline" => ("AXVisibleRows", "AXRows"),
    "AXBrowser" => ("AXVisibleColumns", "AXColumns"),
    "AXList" => ("AXVisibleChildren", "AXChildren"),
    _ => {
      let preview = match src.slice(elem, "AXChildren", cap) {
        Ok(preview) => preview,
        Err(ax::AX_CANNOT_COMPLETE) => {
          src.note_timeout();
          node.unread = src.count(elem, "AXChildren").unwrap_or_default();
          return;
        }
        Err(_) => return,
      };
      node.children = preview;
      if node.children.len() < cap {
        if matches!(node.role.as_str(), "AXWindow" | "AXSheet") && (2..=WINDOW_CHILD_LIMIT).contains(&node.children.len()) {
          // Visit an attached panel before a large web page consumes the whole walk budget.
          let started = Instant::now();
          node.children.sort_by_cached_key(|child| {
            started.elapsed() >= READ_TIMEOUT || !matches!(src.role(child).as_deref(), Some("AXSheet" | "AXPopover"))
          });
        }
        return;
      }
      ("AXVisibleChildren", "AXChildren")
    }
  };

  match src.slice(elem, visible, VISIBLE_CAP) {
    Ok(items) => {
      // An empty viewport is authoritative. Without a count for a capped viewport, mark the rest unread.
      let total = src.count(elem, all).unwrap_or_default();
      let shown = if items.len() == VISIBLE_CAP { src.count(elem, visible).unwrap_or(total).max(items.len()) } else { items.len() };
      node.off_screen = total.saturating_sub(shown);
      node.unread = shown - items.len();
      node.children = items;
    }
    Err(ax::AX_ATTRIBUTE_UNSUPPORTED | ax::AX_ILLEGAL_ARGUMENT) => preview(src, elem, node, all, cap),
    // Keep any preview and report a known remainder without fetching a different set of elements.
    Err(ax::AX_CANNOT_COMPLETE) => {
      src.note_timeout();
      node.unread = src.count(elem, all).unwrap_or_default().saturating_sub(node.children.len());
    }
    Err(_) => return,
  }
  if all == "AXRows"
    && let Some(header) = src.header(elem)
  {
    node.children.retain(|child| *child != header);
    node.children.insert(0, header);
  }
}

fn preview<S: Source>(src: &mut S, elem: &S::Item, node: &mut Node<S::Item>, mut all: &'static str, cap: usize) {
  // Large generic containers already have a preview.
  if node.children.is_empty() {
    node.children = match src.slice(elem, all, cap) {
      Ok(page) => page,
      Err(ax::AX_ATTRIBUTE_UNSUPPORTED | ax::AX_ILLEGAL_ARGUMENT) if all != "AXChildren" => {
        all = "AXChildren";
        match src.slice(elem, all, cap) {
          Ok(page) => page,
          Err(ax::AX_CANNOT_COMPLETE) => {
            src.note_timeout();
            return;
          }
          Err(_) => return,
        }
      }
      Err(ax::AX_CANNOT_COMPLETE) => {
        src.note_timeout();
        return;
      }
      Err(_) => return,
    };
  }
  if node.children.len() == cap {
    node.unread = src.count(elem, all).unwrap_or_default().saturating_sub(node.children.len());
  }
  if all == "AXChildren" && matches!(node.role.as_str(), "AXOutline" | "AXTable") {
    // Some tables expose only mixed children. A column would walk the same cells again, including hidden rows.
    let started = Instant::now();
    node.children.retain(|child| {
      if started.elapsed() < READ_TIMEOUT
        && let Some(role) = src.role(child)
      {
        return role != "AXColumn";
      }
      node.unread += 1;
      false
    });
  }
}

impl Reader<Elem> for Ax {
  fn node(&mut self, elem: &Elem) -> Option<Node<Elem>> {
    timed(elem, || self.read_node(elem))
  }
}

impl Ax {
  fn read_node(&mut self, elem: &Elem) -> Option<Node<Elem>> {
    let values = match elem.read(&self.attributes) {
      Ok(values) => values,
      Err(ax::AX_CANNOT_COMPLETE) => {
        self.timed_out = true;
        return None;
      }
      Err(_) => return None,
    };
    let value_at = |index: usize| values.get(index).and_then(Option::as_ref);
    let on = |index: usize| matches!(value_at(index), Some(Value::Bool(true)));
    let role = ax::text(value_at(ROLE)).unwrap_or("AXUnknown");
    let subrole = ax::text(value_at(SUBROLE));
    let mut node = new_node(role, subrole);
    // The window's own buttons carry no title: their subrole names them.
    node.title = ax::text(value_at(TITLE))
      .or(ax::text(value_at(DESCRIPTION)))
      .or(match subrole {
        Some("AXCloseButton") => Some("close"),
        Some("AXMinimizeButton") => Some("minimize"),
        Some("AXZoomButton") => Some("zoom"),
        Some("AXFullScreenButton") => Some("full screen"),
        _ => None,
      })
      .map(str::to_string);
    node.value = match value_at(VALUE) {
      Some(Value::Text(text)) => Some(text.clone()),
      Some(Value::Number(number)) if number.fract() == 0.0 => Some(format!("{}", *number as i64)),
      Some(Value::Number(number)) => Some(format!("{number}")),
      Some(Value::Bool(on)) => Some(on.to_string()),
      _ => None,
    };
    node.placeholder = ax::text(value_at(PLACEHOLDER)).map(str::to_string);
    node.focused = on(FOCUSED);
    node.selected = on(SELECTED);
    node.expanded = on(EXPANDED);
    node.disabled = matches!(value_at(ENABLED), Some(Value::Bool(false)));
    node.frame = frame(value_at(POSITION), value_at(SIZE));

    // A window's title bar buttons hold only glyphs, which AppKit rebuilds without a notification whenever the
    // window's key state changes: listing them would report elements that come and go.
    let glyphs_only = matches!(subrole, Some("AXCloseButton" | "AXMinimizeButton" | "AXZoomButton" | "AXFullScreenButton"));
    if !glyphs_only {
      read_children(self, elem, &mut node);
    }
    Some(node)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::tree::{self, Budget, Refs};
  use std::collections::HashMap;

  #[derive(Default)]
  struct Fake {
    arrays: HashMap<(usize, &'static str), Vec<usize>>,
    roles: HashMap<usize, &'static str>,
    header: Option<usize>,
    reads: Vec<(&'static str, usize)>,
    counts: Vec<&'static str>,
    role_reads: Vec<usize>,
    error: Option<ax::AXError>,
    root_cap: Option<usize>,
    timed_out: bool,
  }

  impl Source for Fake {
    type Item = usize;

    fn slice(&mut self, elem: &usize, name: &'static str, max: usize) -> Result<Vec<usize>, ax::AXError> {
      self.reads.push((name, max));
      let values = self.arrays.get(&(*elem, name)).ok_or(self.error.unwrap_or(ax::AX_ATTRIBUTE_UNSUPPORTED))?;
      Ok(values.iter().take(max).copied().collect())
    }

    fn count(&mut self, elem: &usize, name: &'static str) -> Option<usize> {
      self.counts.push(name);
      self.arrays.get(&(*elem, name)).map(Vec::len)
    }

    fn header(&self, _: &usize) -> Option<usize> {
      self.header
    }

    fn role(&mut self, elem: &usize) -> Option<String> {
      self.role_reads.push(*elem);
      self.roles.get(elem).map(|role| role.to_string())
    }

    fn preview_cap(&mut self) -> usize {
      self.root_cap.take().unwrap_or(PREVIEW_CAP)
    }

    fn note_timeout(&mut self) {
      self.timed_out = true;
    }
  }

  impl Fake {
    fn root(&mut self, role: &str) -> Node<usize> {
      let mut node = new_node(role, None);
      read_children(self, &0, &mut node);
      node
    }
  }

  impl Reader<usize> for Fake {
    fn node(&mut self, elem: &usize) -> Option<Node<usize>> {
      let mut node = new_node(self.roles.get(elem)?, None);
      node.frame = Some(match node.role.as_str() {
        "AXSheet" => Rect { x: 0.0, y: 0.0, w: 200.0, h: 240.0 },
        "AXButton" => Rect { x: 10.0, y: 180.0, w: 80.0, h: 20.0 },
        _ => Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 },
      });
      read_children(self, elem, &mut node);
      Some(node)
    }
  }

  #[test]
  fn outlines_read_the_header_and_visible_rows_even_when_none_are_visible() {
    for visible in [vec![102, 103], vec![]] {
      let mut source = Fake { header: Some(1), ..Fake::default() };
      source.arrays.insert((0, "AXRows"), (100..2600).collect());
      source.arrays.insert((0, "AXVisibleRows"), visible.clone());
      source.arrays.insert((0, "AXChildren"), vec![1, 2, 102, 103]);
      source.roles.insert(2, "AXColumn");
      let node = source.root("AXOutline");
      assert_eq!(node.children, [1].into_iter().chain(visible.iter().copied()).collect::<Vec<_>>());
      assert_eq!((node.off_screen, node.unread), (2500 - visible.len(), 0));
      assert_eq!(source.reads, [("AXVisibleRows", VISIBLE_CAP)]);
      assert_eq!(source.counts, ["AXRows"]);
    }
  }

  #[test]
  fn table_fallback_never_walks_columns_or_duplicates_the_header() {
    let mut source = Fake { header: Some(1), ..Fake::default() };
    source.arrays.insert((0, "AXChildren"), vec![1, 2, 3, 4]);
    source.roles.extend([(1, "AXGroup"), (2, "AXColumn"), (3, "AXRow"), (4, "AXColumn")]);
    assert_eq!(source.root("AXTable").children, [1, 3]);
    source.arrays.insert((0, "AXRows"), (100..2600).collect());
    let node = source.root("AXOutline");
    assert_eq!(node.children.len(), 1 + PREVIEW_CAP);
    assert_eq!((node.unread, node.off_screen), (2500 - PREVIEW_CAP, 0));
  }

  #[test]
  fn visible_lists_and_browser_columns_skip_the_full_collection() {
    for (role, visible, all) in [("AXList", "AXVisibleChildren", "AXChildren"), ("AXBrowser", "AXVisibleColumns", "AXColumns")] {
      let mut source = Fake::default();
      source.arrays.insert((0, all), (0..2500).collect());
      source.arrays.insert((0, visible), vec![1820, 1821]);
      let node = source.root(role);
      assert_eq!(node.children, [1820, 1821]);
      assert_eq!((node.off_screen, node.unread), (2498, 0));
      assert_eq!(source.reads, [(visible, VISIBLE_CAP)]);
      assert_eq!(source.counts, [all]);
    }
  }

  #[test]
  fn unsupported_list_and_browser_views_use_bounded_previews() {
    for role in ["AXList", "AXBrowser"] {
      let mut source = Fake::default();
      source.arrays.insert((0, "AXChildren"), (1..=2500).collect());
      let node = source.root(role);
      assert_eq!(node.children.len(), PREVIEW_CAP);
      assert_eq!((node.unread, node.off_screen), (2500 - PREVIEW_CAP, 0));
      assert_eq!(source.counts, ["AXChildren"]);
    }
  }

  #[test]
  fn groups_read_one_small_page_then_prefer_the_actual_viewport() {
    let mut source = Fake::default();
    source.arrays.insert((0, "AXChildren"), vec![1, 2, 3]);
    assert_eq!(source.root("AXGroup").children, [1, 2, 3]);
    assert_eq!(source.reads, [("AXChildren", PREVIEW_CAP)]);
    assert!(source.counts.is_empty());

    source.reads.clear();
    source.arrays.insert((0, "AXChildren"), (1..=2500).collect());
    let node = source.root("AXGroup");
    assert_eq!(node.children, (1..=PREVIEW_CAP).collect::<Vec<_>>());
    assert_eq!((node.unread, node.off_screen), (2500 - PREVIEW_CAP, 0));
    assert_eq!(source.reads, [("AXChildren", PREVIEW_CAP), ("AXVisibleChildren", VISIBLE_CAP)]);
    source.arrays.insert((0, "AXVisibleChildren"), vec![2050, 2051]);
    let node = source.root("AXGroup");
    assert_eq!(node.children, [2050, 2051]);
    assert_eq!((node.unread, node.off_screen), (0, 2498));
  }

  #[test]
  fn a_capped_viewport_distinguishes_unread_and_off_screen_items() {
    let mut source = Fake::default();
    source.arrays.insert((0, "AXChildren"), (1..=2500).collect());
    source.arrays.insert((0, "AXVisibleChildren"), (1..=2400).collect());
    let node = source.root("AXList");
    assert_eq!(node.children.len(), VISIBLE_CAP);
    assert_eq!((node.unread, node.off_screen), (2400 - VISIBLE_CAP, 100));
  }

  #[test]
  fn a_timeout_does_not_trigger_a_second_row_fetch() {
    let mut source = Fake { error: Some(ax::AX_CANNOT_COMPLETE), ..Fake::default() };
    source.arrays.insert((0, "AXRows"), (1..=2500).collect());
    let node = source.root("AXTable");
    assert!(node.children.is_empty());
    assert_eq!((node.unread, node.off_screen), (2500, 0));
    assert_eq!(source.reads, [("AXVisibleRows", VISIBLE_CAP)]);
    assert!(source.timed_out);
  }

  #[test]
  fn focused_root_can_expand_beyond_default_preview_cap_once() {
    let mut source = Fake { root_cap: Some(150), ..Fake::default() };
    source.arrays.insert((0, "AXChildren"), (1..=2500).collect());
    let node = source.root("AXGroup");
    assert_eq!(node.children.len(), 150);
    assert_eq!((node.unread, node.off_screen), (2500 - 150, 0));
    assert_eq!(source.root_cap, None);
  }

  #[test]
  fn an_empty_viewport_replaces_an_already_fetched_preview() {
    let mut source = Fake::default();
    source.arrays.insert((0, "AXChildren"), (1..=PREVIEW_CAP).collect());
    source.arrays.insert((0, "AXVisibleChildren"), vec![]);
    let node = source.root("AXGroup");
    assert!(node.children.is_empty());
    assert_eq!((node.unread, node.off_screen), (0, PREVIEW_CAP));
  }

  #[test]
  fn window_reads_floating_children_first_and_keeps_sibling_order() {
    let mut source = Fake::default();
    source.arrays.insert((0, "AXChildren"), vec![1, 2, 3, 4]);
    source.roles.extend([(1, "AXWebArea"), (2, "AXSheet"), (3, "AXToolbar"), (4, "AXPopover")]);
    assert_eq!(source.root("AXWindow").children, [2, 4, 1, 3]);
    assert_eq!(source.role_reads.len(), 4);
    assert_eq!(source.root("AXSheet").children, [2, 4, 1, 3]);
    source.role_reads.clear();
    source.arrays.insert((0, "AXChildren"), (1..=WINDOW_CHILD_LIMIT + 1).collect());
    assert_eq!(source.root("AXWindow").children.first(), Some(&1));
    assert!(source.role_reads.is_empty());
    for role in ["AXSheet", "AXPopover", "AXMenu"] {
      assert!(new_node::<usize>(role, None).floats, "{role}");
    }
    assert!(!new_node::<usize>("AXScrollArea", None).floats);
  }

  #[test]
  fn buttons_beyond_the_parent_window_survive_a_tight_row_budget() {
    let mut source = Fake::default();
    source.roles.extend([(0, "AXWindow"), (1, "AXWebArea"), (2, "AXSheet"), (3, "AXButton"), (4, "AXButton")]);
    source.arrays.insert((0, "AXChildren"), vec![1, 2]);
    source.arrays.insert((2, "AXChildren"), vec![3, 4]);
    let snapshot = tree::read(&mut source, &0, &mut Refs::default(), Budget { rows: 4, ..Budget::default() });
    assert_eq!(snapshot.rows.iter().map(|row| row.role.as_str()).collect::<Vec<_>>(), ["AXWindow", "AXSheet", "AXButton", "AXButton"]);
    assert!(snapshot.cut.is_some());
  }
}
